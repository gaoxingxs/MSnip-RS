//! Bidirectional page-coordinate strip canvas with shared immutable strips,
//! bounded undo checkpoints, floating-overlay seam avoidance, scrollbar repair,
//! blank-gap error correction, and trackpad rebound settlement.
//!
//! Ported from `ScrollPageCanvas.swift`.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::floating_overlays::ScrollFloatingOverlays;
use super::frame_digest::{
    ScrollFrameDigest, ScrollStrip, ScrollStripCanvas, rgb_distance, sample_pixel,
};
use super::image::{RgbaFrame, ScrollPixelRect};
use super::landmarks::{LandmarkLocation, ScrollLandmarks};
use super::overlap_verifier::ScrollOverlapVerifier;
use super::static_mask::ScrollStaticMask;
use super::view_tracker::{RecoveryCanvasContext, RecoveryChangeRecord, TrackedFrame};

static NEXT_CANVAS_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_CHANGE_ID: AtomicU64 = AtomicU64::new(1);

/// One outer edge (top/`low` or bottom/`high`) of a stitched page canvas.
#[derive(Debug, Clone)]
pub struct CanvasEdge {
    pub key: Arc<TrackedFrame>,
    pub view: Arc<TrackedFrame>,
    pub cap: Option<Arc<RgbaFrame>>,
    /// Verified uniform-background overlap ranges that may absorb blank-step rounding error.
    pub blanks: Vec<Range<i32>>,
    pub reached: bool,
    pub extra: Option<Arc<RgbaFrame>>,
    /// Late-appearing sticky footer height confirmed at this edge.
    pub late_footer: usize,
}

impl CanvasEdge {
    fn new(frame: Arc<TrackedFrame>) -> Self {
        Self {
            key: Arc::clone(&frame),
            view: frame,
            cap: None,
            blanks: Vec::new(),
            reached: false,
            extra: None,
            late_footer: 0,
        }
    }

    /// Update `reached`, automatically clearing any `extra` edge supplement when unset.
    #[inline]
    pub fn set_reached(&mut self, reached: bool) {
        self.reached = reached;
        if !reached {
            self.extra = None;
        }
    }
}

/// CoW-friendly undo / rebound checkpoint capturing edge, strip list, mask, and scroller state.
#[derive(Debug, Clone)]
pub struct CanvasChange {
    pub id: u64,
    pub above: bool,
    pub edge: CanvasEdge,
    pub corrected_edge: Option<CanvasEdge>,
    pub middle: ScrollStripCanvas,
    pub mask: ScrollStaticMask,
    pub polarity: i32,
    pub thumb_height: usize,
}

/// Bidirectional page canvas using first-frame top = `0` coordinates (upward is negative).
#[derive(Debug, Clone)]
pub struct ScrollPageCanvas {
    pub id: u64,
    /// User-selected rows within each captured frame (when alignment borrows extra context).
    pub selected_rows: Option<Range<usize>>,
    pub first: Arc<TrackedFrame>,
    pub low: CanvasEdge,
    pub high: CanvasEdge,
    refresh_revision: usize,
    pub mask: ScrollStaticMask,
    pub seam: usize,
    started: bool,
    middle: ScrollStripCanvas,
    changes: Vec<CanvasChange>,
    scrollbar_polarity: i32,
    thumb_height: usize,
    pub undo_capacity: usize,
    clipped_head: usize,
    clipped_tail: usize,
}

impl ScrollPageCanvas {
    pub fn new(first: Arc<TrackedFrame>, undo_budget: usize) -> Self {
        let h = first.digest.height();
        let bytes = first.digest.storage_bytes();
        let undo_capacity = (undo_budget / 1.max(2 * bytes)).clamp(1, 12);
        let low = CanvasEdge::new(Arc::clone(&first));
        let high = low.clone();
        Self {
            id: NEXT_CANVAS_ID.fetch_add(1, Ordering::Relaxed),
            selected_rows: None,
            first,
            low,
            high,
            refresh_revision: 0,
            mask: ScrollStaticMask::default(),
            seam: h / 2,
            started: false,
            middle: ScrollStripCanvas::default(),
            changes: Vec::new(),
            scrollbar_polarity: 0,
            thumb_height: 0,
            undo_capacity,
            clipped_head: 0,
            clipped_tail: 0,
        }
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.first.digest.width()
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.first.digest.height()
    }

    #[inline]
    pub fn refresh_revision(&self) -> usize {
        self.refresh_revision
    }

    #[inline]
    pub fn changes(&self) -> &[CanvasChange] {
        &self.changes
    }

    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Full page coordinate range covered by this canvas (after any output-limit clipping).
    #[inline]
    pub fn range(&self) -> Range<i32> {
        (self.low.view.top + self.clipped_head as i32)
            ..(self.high.view.top + self.height() as i32 - self.clipped_tail as i32)
    }

    #[inline]
    pub fn length(&self) -> usize {
        let r = self.range();
        (r.end - r.start).max(0) as usize
    }

    /// Visible output row range after applying selection trim or confirmed page-end supplements.
    pub fn active_rows(&self) -> Range<i32> {
        let h = self.height();
        let selected = self.selected_rows.clone().unwrap_or(0..h);
        let top = if self.low.reached {
            -(self.low.extra.as_ref().map(|e| e.height as i32).unwrap_or(0))
        } else {
            selected.start as i32
        };
        let bottom = if self.high.reached {
            -(self.high.extra.as_ref().map(|e| e.height as i32).unwrap_or(0))
        } else {
            (h - selected.end) as i32
        };
        let r = self.range();
        (r.start + top)..(r.end - bottom)
    }

    /// Build a read-only [`RecoveryCanvasContext`] for [`crate::scroll::ScrollViewTracker::recovery`].
    pub fn recovery_context<'a>(
        &'a self,
        tracker_last: &TrackedFrame,
        shares_ink: &'a dyn Fn(&HashSet<u64>) -> bool,
    ) -> RecoveryCanvasContext<'a> {
        let last_change = self.changes.last().map(|c| RecoveryChangeRecord {
            above: c.above,
            edge_top: c.edge.view.top,
        });
        let last_change_matches_tracker = self.changes.last().is_some_and(|c| {
            let edge_view = if c.above { &self.low.view } else { &self.high.view };
            std::ptr::eq(edge_view.as_ref(), tracker_last)
        });
        let prev_change = if self.changes.len() >= 2 {
            let c = &self.changes[self.changes.len() - 2];
            Some(RecoveryChangeRecord {
                above: c.above,
                edge_top: c.edge.view.top,
            })
        } else {
            None
        };
        RecoveryCanvasContext {
            is_single_frame: self.length() == self.height(),
            width: self.width(),
            has_overlays: !self.mask.overlays.is_empty(),
            last_change,
            last_change_matches_tracker,
            prev_change,
            shares_ink,
        }
    }

    pub fn checkpoint(&self, above: bool) -> CanvasChange {
        CanvasChange {
            id: NEXT_CHANGE_ID.fetch_add(1, Ordering::Relaxed),
            above,
            edge: if above {
                self.low.clone()
            } else {
                self.high.clone()
            },
            corrected_edge: None,
            middle: self.middle.clone(),
            mask: self.mask.clone(),
            polarity: self.scrollbar_polarity,
            thumb_height: self.thumb_height,
        }
    }

    /// Extend the canvas upward (`above = true`) or downward (`above = false`) to `new_frame`.
    pub fn extend(&mut self, new_frame: Arc<TrackedFrame>, above: bool) -> bool {
        let h = self.height();
        let w = self.width();
        let prior = self.checkpoint(above);
        let old_edge = prior.edge.clone();
        let other = Arc::clone(&old_edge.view);
        let (earlier, later) = if above {
            (&new_frame, &other)
        } else {
            (&other, &new_frame)
        };
        let initial =
            ScrollFrameDigest::detect_static_margins(&earlier.digest.rows, &later.digest.rows, h);
        let margins = ScrollFrameDigest::refine_static_margins(
            initial,
            &earlier.digest,
            &later.digest,
            h,
        );
        if !self.started {
            self.mask.top = margins.sticky_top;
            self.mask.bottom = margins.sticky_bottom;
        } else if margins.match_top < self.mask.top {
            self.mask.top = margins.sticky_top;
        }
        let body_end = h.saturating_sub(self.mask.bottom);
        let body_top = self.mask.top;
        if body_top >= body_end {
            self.restore(&prior);
            return false;
        }
        let step = (new_frame.top - other.top).unsigned_abs() as usize;
        if step == 0 || step > body_end - body_top {
            self.restore(&prior);
            return false;
        }
        let footer = if margins.sticky_bottom > self.mask.bottom {
            ScrollStaticMask::confirmed_footer_height(
                &earlier.digest,
                &later.digest,
                step as i32,
                margins.sticky_bottom,
                margins.sticky_top,
            )
        } else {
            0
        };
        let vis_lo = body_top.max(margins.sticky_top);
        let vis_hi = body_end.min(h.saturating_sub(footer)).max(vis_lo);
        self.mask
            .panels
            .observe(&earlier.digest, &later.digest, step as i32, vis_lo..vis_hi);

        let key = Arc::clone(&old_edge.key);
        let key_span = (new_frame.top - key.top).unsigned_abs() as usize;
        let span = body_end - body_top;
        let threshold = 24
            .max((span * 22 / 100).min(160))
            .max((self.thumb_height + 8).min(span / 2));

        let cols = self.mask.columns(w);
        let detect_overlays = |a: &TrackedFrame, b: &TrackedFrame| -> Vec<ScrollPixelRect> {
            ScrollFloatingOverlays::detect(
                &a.digest,
                &b.digest,
                b.top - a.top,
                body_top..body_end,
                cols.clone(),
                true,
            )
        };
        let mut detected = detect_overlays(earlier, later);
        if other.top != key.top && key_span < h && key_span >= threshold {
            let extra = if above {
                detect_overlays(&new_frame, &key)
            } else {
                detect_overlays(&key, &new_frame)
            };
            detected.extend(extra);
        }
        self.mask.overlays = ScrollFloatingOverlays::merged(detected);

        if !self.started {
            self.seam = body_top
                + if self.mask.overlays.is_empty() {
                    span * 43 / 100
                } else {
                    span / 2
                };
            if span >= 64 && span > step + 4 {
                let mut first = body_end;
                let mut last = body_top;
                let mut count = 0usize;
                for y in (body_top + step + 2)..(body_end - 2) {
                    if (earlier.digest.rows[y].changed_bands_default(&later.digest.rows[y - step])
                        & 0x0ff0)
                        == 0
                    {
                        continue;
                    }
                    first = first.min(y - step);
                    last = y + 1;
                    count += 1;
                }
                if count >= span / 12 {
                    let head = first.saturating_sub(body_top);
                    let tail = body_end.saturating_sub(last);
                    if head.max(tail) >= span / 6 {
                        self.seam = if head >= tail {
                            body_top + 8
                        } else {
                            body_end - span / 12
                        };
                    }
                }
            }
        }

        let mut edge = old_edge;
        let room = self
            .seam
            .saturating_sub(body_top)
            .min(body_end.saturating_sub(self.seam));
        if key_span > room && other.top != key.top {
            if !self.commit(&key, &other, above, None) {
                self.restore(&prior);
                return false;
            }
            edge.key = Arc::clone(&other);
        }
        let usable = self.usable_rows(earlier, later, 0);
        let advance = (new_frame.top - edge.key.top).unsigned_abs() as usize;
        if advance >= threshold || advance > room {
            let shared = if Arc::ptr_eq(&edge.key, &other) && self.mask.overlays.is_empty() {
                Some(usable.clone())
            } else {
                None
            };
            if !self.commit(&edge.key, &new_frame, above, shared) {
                self.restore(&prior);
                return false;
            }
            edge.key = Arc::clone(&new_frame);
        }
        edge.view = Arc::clone(&new_frame);
        edge.set_reached(false);
        let cut = edge.key.top + self.seam as i32 - new_frame.top;
        let cap_rows = if above {
            if cut <= 0 || cut as usize > h {
                self.restore(&prior);
                return false;
            }
            0..(cut as usize)
        } else {
            if cut < 0 || cut as usize >= h {
                self.restore(&prior);
                return false;
            }
            (cut as usize)..h
        };
        let Some(cap) = self.strip(&new_frame, cap_rows, &other, usable) else {
            self.restore(&prior);
            return false;
        };
        edge.late_footer = footer;
        edge.cap = Some(Arc::new(cap));
        if above {
            self.low = edge;
        } else {
            self.high = edge;
        }
        self.started = true;
        self.changes.push(prior);
        if self.changes.len() > self.undo_capacity {
            self.changes.remove(0);
        }
        true
    }

    fn commit(
        &mut self,
        old: &TrackedFrame,
        new_frame: &TrackedFrame,
        above: bool,
        known_rows: Option<Range<usize>>,
    ) -> bool {
        let (a, b) = if above {
            (new_frame, old)
        } else {
            (old, new_frame)
        };
        let h = self.height();
        let w = self.width();
        let start = a.top + self.seam as i32;
        let end = b.top + self.seam as i32;
        let body_end = h.saturating_sub(self.mask.bottom);
        let excluded = self.mask.overlays.iter().fold(0u16, |acc, r| {
            acc | ScrollStaticMask::sampled_bands(w, r.x.clone())
        });
        let usable = known_rows.unwrap_or_else(|| self.usable_rows(a, b, excluded));
        let body_span = body_end.saturating_sub(self.mask.top);
        let padding = if body_span >= 220 {
            48.min(body_span / 12)
        } else {
            0
        };
        let safe_top = self.seam.saturating_sub(8).min(usable.start + padding);
        let mut preferred = b.top + safe_top as i32;
        if let Some(ref rows) = self.selected_rows
            && self.seam > self.mask.top + 8
        {
            let visible_end = (a.top + rows.end as i32).min(b.top + rows.start as i32);
            if start.max(a.top + rows.start as i32) < end.min(visible_end) {
                preferred = preferred.max(visible_end);
            }
        }
        let last = end.min(a.top + body_end as i32);
        let mut join = if self.seam > (body_end + self.mask.top) / 2 {
            last
        } else {
            start.max(last.min(preferred))
        };
        if join < last {
            let stop = last.min(join + padding as i32);
            let active_mask = !self.mask.ignored_bands();
            if let Some(clean) = (join..stop).find(|&y| {
                let ay = (y - a.top) as usize;
                let by = (y - b.top) as usize;
                (a.digest.rows[ay].changed_bands_default(&b.digest.rows[by]) & active_mask) == 0
            }) {
                join = clean;
            }
        }

        let overlays = self.mask.overlays.clone();
        let columns = self.mask.verification_columns(w);
        let mask_top = self.mask.top;
        let use_upper = |y: i32| -> bool {
            let upper = y < join;
            let ay_i = y - a.top;
            let by_i = y - b.top;
            if ay_i < 0 || by_i < 0 || ay_i as usize >= body_end || (by_i as usize) < mask_top {
                return upper;
            }
            let ay = ay_i as usize;
            let by = by_i as usize;
            let check_y = if upper { ay } else { by };
            let other_y = if upper { by } else { ay };
            let Some(area) = overlays.iter().find(|o| o.y.contains(&check_y)) else {
                return upper;
            };
            let size = area.width() * area.height();
            if overlays
                .iter()
                .any(|o| o.y.contains(&other_y) && o.width() * o.height() >= size)
            {
                return upper;
            }
            if by + 2 < usable.start {
                return upper;
            }
            let step_x = 2.max(columns.len() / 128);
            let mut matched = 0usize;
            let mut total = 0usize;
            let mut x = columns.start;
            while x < columns.end {
                if !area.x.contains(&x) {
                    if rgb_distance(
                        sample_pixel(&a.digest.image, x, ay),
                        sample_pixel(&b.digest.image, x, by),
                    ) <= 24
                    {
                        matched += 1;
                    }
                    total += 1;
                }
                x += step_x;
            }
            if total < 8
                || matched * 10 < total * 9
                || (!(by >= usable.start && ay < usable.end) && matched != total)
            {
                return upper;
            }
            !upper
        };

        let mut parts: Vec<ScrollStrip> = Vec::new();
        let mut y = start;
        while y < end {
            let pick_a = if overlays.is_empty() {
                y < join
            } else {
                use_upper(y)
            };
            let (frame, other) = if pick_a { (a, b) } else { (b, a) };
            let mut limit = if pick_a { join } else { end };
            if !overlays.is_empty() {
                limit = y + 1;
                while limit < end && use_upper(limit) == pick_a {
                    limit += 1;
                }
            }
            let r_lo = y - frame.top;
            let r_hi = limit - frame.top;
            if r_lo < 0 || r_hi <= r_lo || r_hi as usize > h {
                return false;
            }
            let rows = (r_lo as usize)..(r_hi as usize);
            let Some(image) = self.strip(frame, rows.clone(), other, usable.clone()) else {
                return false;
            };
            let ink = rows.map(|r| frame.marks.ink_key(r, 0)).collect();
            parts.push(ScrollStrip {
                image: Arc::new(image),
                ink,
            });
            y = limit;
        }

        if above {
            self.middle.strips.splice(0..0, parts);
        } else {
            self.middle.strips.extend(parts);
        }
        self.middle.body_height_px += (end - start).max(0) as usize;
        true
    }

    /// Returns `true` if at least 2 distinct non-zero ink keys from `keys` appear in committed strips.
    pub fn shares_ink(&self, keys: &HashSet<u64>) -> bool {
        let mut first = 0u64;
        for strip in &self.middle.strips {
            for &key in &strip.ink {
                if key != 0 && keys.contains(&key) {
                    if first != 0 && key != first {
                        return true;
                    }
                    first = key;
                }
            }
        }
        false
    }

    /// Recall an interior coordinate from committed strip ink keys + pixel-exact verification.
    pub fn recall(&self, digest: &ScrollFrameDigest, marks: &ScrollLandmarks) -> LandmarkLocation {
        let h = self.height();
        if self.middle.body_height_px < h {
            return LandmarkLocation::Missing;
        }
        let body = self.mask.top..h.saturating_sub(self.mask.bottom);
        if body.len() <= 1 {
            return LandmarkLocation::Missing;
        }
        let mut indices: HashMap<u64, i32> = HashMap::new();
        for y in body.start..(body.end - 1) {
            let key = marks.ink_key(y, 0);
            if key != 0 {
                indices
                    .entry(key)
                    .and_modify(|v| *v = -1)
                    .or_insert(y as i32);
            }
        }
        let origin = self.low.key.top + self.seam as i32;
        let mut votes: HashMap<i32, usize> = HashMap::new();
        let mut cursor = origin;
        let mut shared: HashSet<u64> = HashSet::new();
        for strip in &self.middle.strips {
            for (i, &key) in strip.ink.iter().enumerate() {
                if key == 0 {
                    continue;
                }
                let Some(&y) = indices.get(&key) else {
                    continue;
                };
                shared.insert(key);
                if y >= 0 {
                    *votes.entry(cursor + i as i32 - y).or_insert(0) += 1;
                }
            }
            cursor += strip.image.height as i32;
        }
        if shared.len() < 2 || shared.len() * 4 < indices.len() {
            return LandmarkLocation::Missing;
        }
        let unique_count = indices.values().filter(|&&y| y >= 0).count();
        let minimum = 12.max(unique_count * 3 / 4);
        let mut position: Option<i32> = None;
        for (&y, &count) in &votes {
            if count < minimum {
                continue;
            }
            if position.is_some() {
                return LandmarkLocation::Ambiguous;
            }
            position = Some(y);
        }
        let Some(top) = position else {
            return LandmarkLocation::Ambiguous;
        };
        if top <= self.low.view.top
            || top >= self.high.view.top
            || (top + body.start as i32) < origin
            || (top + body.end as i32) > cursor
        {
            return LandmarkLocation::Ambiguous;
        }
        let columns = self.mask.verification_columns(self.width());
        let mut cur = origin - top;
        for strip in &self.middle.strips {
            if cur >= body.end as i32 {
                break;
            }
            let lo = cur.max(body.start as i32);
            let hi = (cur + strip.image.height as i32).min(body.end as i32);
            if lo < hi {
                let rows = (lo as usize)..(hi as usize);
                if !digest.matches_pixels(&strip.image, -cur, rows, columns.clone()) {
                    return LandmarkLocation::Ambiguous;
                }
            }
            cur += strip.image.height as i32;
        }
        LandmarkLocation::Found(top)
    }

    fn usable_rows(&self, a: &TrackedFrame, b: &TrackedFrame, excluding: u16) -> Range<usize> {
        let h = self.height();
        let body_end = h.saturating_sub(self.mask.bottom);
        let bands = ScrollFrameDigest::detect_active_bands(
            &a.digest.rows,
            &b.digest.rows,
            self.mask.top,
            body_end,
        )
        .mask
            & !self.mask.ignored_bands();
        let pair = ScrollOverlapVerifier::new(&a.digest, &b.digest, true);
        let body = self.mask.top..body_end;
        let dy = b.top - a.top;
        let head = pair.unfollowed_rows(
            dy,
            body.clone(),
            bands & !excluding,
            (self.mask.ignored_bands() | excluding) != 0,
            false,
        );
        let start = self.mask.top.max(head).min(body_end);
        let separator =
            self.mask
                .fixed_separator_bottom(&a.digest, &b.digest, dy, start..body_end);
        let foot = pair.unfollowed_rows(
            dy,
            body,
            bands,
            self.mask.ignored_bands() != 0,
            true,
        );
        let lo = separator.max(start);
        let hi = lo.max(body_end.min(h.saturating_sub(foot)));
        lo..hi
    }

    fn strip(
        &mut self,
        frame: &TrackedFrame,
        rows: Range<usize>,
        other: &TrackedFrame,
        usable: Range<usize>,
    ) -> Option<RgbaFrame> {
        let w = self.width();
        if self.mask.panels.covers_scroll_bar() {
            return ScrollStripCanvas::detach_copy(&frame.digest.image, 0, rows.start, w, rows.len());
        }
        ScrollStripCanvas::detach_strip(
            &frame.digest,
            rows.start,
            rows.len(),
            w,
            &other.digest,
            frame.top - other.top,
            usable,
            &mut self.scrollbar_polarity,
            &mut self.thumb_height,
        )
    }

    /// Keep lock when only sticky-bar cursor blinks or a known floating button fades back to background.
    pub fn stationary_refresh(
        &mut self,
        digest: &ScrollFrameDigest,
        at_top: i32,
        previous: &TrackedFrame,
    ) -> bool {
        let h = self.height();
        let footer = self.mask.bottom.max(if at_top == self.high.view.top {
            self.high.late_footer
        } else {
            self.low.late_footer
        });
        let body_end = self.mask.top.max(h.saturating_sub(footer));
        let body = self.mask.top..body_end;
        if body.len() < 16 {
            return false;
        }
        let stationary_tex = body.clone().filter(|&y| digest.rows[y].grad >= 3).count();
        if stationary_tex < 4 {
            return false;
        }
        if (self.mask.top > 0 || footer > 0)
            && body.clone().all(|y| {
                digest.rows[y].bands == previous.digest.rows[y].bands
                    && digest.rows[y].chroma == previous.digest.rows[y].chroma
                    && digest.rows[y].energy == previous.digest.rows[y].energy
            })
        {
            if ScrollFrameDigest::scroller_zone_differs(digest, &previous.digest)
                && let Some(copy) = digest.detached_copy()
            {
                let frame = Arc::new(TrackedFrame::new(
                    at_top,
                    Arc::new(copy),
                    Arc::clone(&previous.marks),
                ));
                self.refresh(frame);
            }
            return true;
        }
        if self.mask.overlays.is_empty()
            || (at_top != self.low.view.top && at_top != self.high.view.top)
            || !self
                .mask
                .overlays
                .iter()
                .any(|o| Self::overlay_faded_out(o, &previous.digest, digest))
            || !self.body_unchanged_outside_overlays(&previous.digest, digest, footer)
        {
            return false;
        }
        let Some(copy) = digest.detached_copy() else {
            return false;
        };
        let frame = Arc::new(TrackedFrame::new(
            at_top,
            Arc::new(copy),
            Arc::clone(&previous.marks),
        ));
        self.refresh(frame);
        true
    }

    pub fn refresh(&mut self, frame: Arc<TrackedFrame>) {
        if !self.started {
            if frame.top == self.low.view.top
                && ScrollFrameDigest::scroller_zone_differs(&frame.digest, &self.low.view.digest)
            {
                self.low.key = Arc::clone(&frame);
                self.low.view = Arc::clone(&frame);
                self.high.key = Arc::clone(&frame);
                self.high.view = frame;
                self.refresh_revision += 1;
            }
            return;
        }
        let h = self.height();
        for above in [true, false] {
            let e = if above { &self.low } else { &self.high };
            if frame.top != e.view.top {
                continue;
            }
            let faded: Vec<ScrollPixelRect> = self
                .mask
                .overlays
                .iter()
                .filter(|r| Self::overlay_faded_out(r, &e.view.digest, &frame.digest))
                .cloned()
                .collect();
            let overlay_vanished = !faded.is_empty()
                && self.body_unchanged_outside_overlays(
                    &e.view.digest,
                    &frame.digest,
                    self.mask.bottom.max(e.late_footer),
                );
            if !overlay_vanished
                && !ScrollFrameDigest::scroller_zone_differs(&frame.digest, &e.view.digest)
            {
                continue;
            }
            if overlay_vanished {
                self.mask.overlays.retain(|r| !faded.contains(r));
            }
            let e = if above { &self.low } else { &self.high };
            let cut = e.key.top + self.seam as i32 - frame.top;
            let rows = if above {
                if cut <= 0 || cut as usize > h {
                    continue;
                }
                0..(cut as usize)
            } else {
                if cut < 0 || cut as usize >= h {
                    continue;
                }
                (cut as usize)..h
            };
            let Some(image) = frame.digest.image.copy_rows(rows) else {
                continue;
            };
            let e = if above {
                &mut self.low
            } else {
                &mut self.high
            };
            e.view = Arc::clone(&frame);
            e.cap = Some(Arc::new(image));
            self.refresh_revision += 1;
        }
    }

    fn overlay_faded_out(r: &ScrollPixelRect, a: &ScrollFrameDigest, b: &ScrollFrameDigest) -> bool {
        let w = a.width().min(b.width());
        let h = a.height().min(b.height());
        if w == 0 || h == 0 {
            return false;
        }
        let lx = r.x.start.saturating_sub(2);
        let rx = (w - 1).min(r.x.end + 1);
        let mut bg_before = 0usize;
        let mut bg_after = 0usize;
        let mut changed = 0usize;
        let y_end = h.min(r.y.end);
        let x_end = w.min(r.x.end);
        for y in (r.y.start.min(y_end)..y_end).step_by(2) {
            let bg_l = sample_pixel(&b.image, lx, y);
            let bg_r = sample_pixel(&b.image, rx, y);
            for x in (r.x.start.min(x_end)..x_end).step_by(2) {
                let pa = sample_pixel(&a.image, x, y);
                let pb = sample_pixel(&b.image, x, y);
                if rgb_distance(pa, pb) > 36 {
                    changed += 1;
                }
                if rgb_distance(pa, bg_l).min(rgb_distance(pa, bg_r)) <= 15 {
                    bg_before += 1;
                }
                if rgb_distance(pb, bg_l).min(rgb_distance(pb, bg_r)) <= 15 {
                    bg_after += 1;
                }
            }
        }
        changed >= 24 && bg_after >= bg_before + 20
    }

    fn body_unchanged_outside_overlays(
        &self,
        a: &ScrollFrameDigest,
        b: &ScrollFrameDigest,
        footer: usize,
    ) -> bool {
        let h = self.height();
        let w = self.width();
        let body_end = h.saturating_sub(footer);
        let text_right = w.saturating_sub(ScrollFrameDigest::scroller_zone_width(w));
        if self.mask.top >= body_end || text_right == 0 {
            return false;
        }
        let mut total = 0usize;
        let mut off = 0usize;
        for y in (self.mask.top..body_end).step_by(2) {
            for x in (0..text_right).step_by(4) {
                if self
                    .mask
                    .overlays
                    .iter()
                    .any(|o| o.x.contains(&x) && o.y.contains(&y))
                {
                    continue;
                }
                total += 1;
                if rgb_distance(sample_pixel(&a.image, x, y), sample_pixel(&b.image, x, y)) > 12 {
                    off += 1;
                    if off * 200 > 200.max(total) {
                        return false;
                    }
                }
            }
        }
        total >= 32 && off * 200 <= total
    }

    /// Correct a small cumulative blank-interpolation error on the opposite edge once real ink aligns.
    pub fn correct_blank(&mut self, above: bool, shift: i32) -> bool {
        let mut edge = if above {
            self.low.clone()
        } else {
            self.high.clone()
        };
        let other_blanks_empty = if above {
            self.high.blanks.is_empty()
        } else {
            self.low.blanks.is_empty()
        };
        let Some(last_change) = self.changes.last() else {
            return false;
        };
        if last_change.above == above || edge.blanks.len() != 1 || !other_blanks_empty {
            return false;
        }
        let delta = if above { -shift } else { shift };
        let abs_delta = delta.unsigned_abs() as usize;
        let w = self.width();
        let mut y = self.low.key.top + self.seam as i32;
        for i in 0..self.middle.strips.len() {
            let strip = &self.middle.strips[i];
            let h = strip.image.height;
            let strip_range = y..(y + h as i32);
            let blank_lo = edge.blanks[0].start.clamp(strip_range.start, strip_range.end);
            let blank_hi = edge.blanks[0].end.clamp(blank_lo, strip_range.end);
            let blank_len = (blank_hi - blank_lo) as usize;
            let cut = (blank_lo - y) as usize + blank_len / 2;
            y += h as i32;
            if blank_len < 2 * (abs_delta + 1) || cut < abs_delta || cut + abs_delta >= h {
                continue;
            }
            let paper = sample_pixel(&strip.image, 0, cut);
            for row in (cut - abs_delta)..=(cut + abs_delta) {
                for x in 0..w {
                    if sample_pixel(&strip.image, x, row) != paper {
                        return false;
                    }
                }
            }
            let head_end = (cut as i32 + delta) as usize;
            let Some(head_img) = strip.image.copy_rows(0..head_end) else {
                return false;
            };
            let Some(tail_img) = strip.image.copy_rows(cut..h) else {
                return false;
            };
            let head = ScrollStrip {
                image: Arc::new(head_img),
                ink: strip.ink[0..head_end.min(strip.ink.len())].to_vec(),
            };
            let tail = ScrollStrip {
                image: Arc::new(tail_img),
                ink: strip.ink[cut.min(strip.ink.len())..].to_vec(),
            };
            self.middle.strips.splice(i..=i, [head, tail]);
            self.middle.body_height_px = (self.middle.body_height_px as i32 + delta).max(0) as usize;
            if let Some(ch) = self.changes.last_mut() {
                ch.corrected_edge = Some(edge.clone());
            }
            edge.blanks.clear();
            edge.key = Arc::new(TrackedFrame::new(
                edge.key.top + shift,
                Arc::clone(&edge.key.digest),
                Arc::clone(&edge.key.marks),
            ));
            edge.view = Arc::new(TrackedFrame::new(
                edge.view.top + shift,
                Arc::clone(&edge.view.digest),
                Arc::clone(&edge.view.marks),
            ));
            if above {
                self.low = edge;
            } else {
                self.high = edge;
            }
            return true;
        }
        false
    }

    fn restore(&mut self, change: &CanvasChange) {
        self.middle = change.middle.clone();
        self.mask = change.mask.clone();
        self.scrollbar_polarity = change.polarity;
        self.thumb_height = change.thumb_height;
        if change.above {
            self.low = change.edge.clone();
        } else {
            self.high = change.edge.clone();
        }
        if let Some(ref other) = change.corrected_edge {
            if change.above {
                self.high = other.clone();
            } else {
                self.low = other.clone();
            }
        }
        self.started = self.low.view.top != self.high.view.top;
    }

    pub fn clip_at_limit(&mut self, excess: usize, above: bool) {
        if above {
            self.clipped_head = excess;
        } else {
            self.clipped_tail = excess;
        }
    }

    fn thumb(&self, frame: &TrackedFrame, above: bool, scale: usize) -> Option<Range<usize>> {
        let w = self.width();
        let h = self.height();
        let half = h / 2;
        if w <= 14 * scale {
            return None;
        }
        let x = w - 8 * scale;
        let flank = 6 * scale;
        let mut first: Option<usize> = None;
        let mut end = 0usize;
        for row in 0..half {
            let y = if above { row } else { h - 1 - row };
            let a = sample_pixel(&frame.digest.image, x - flank, y);
            let b = sample_pixel(&frame.digest.image, x + flank, y);
            let p = sample_pixel(&frame.digest.image, x, y);
            if rgb_distance(a, b) > 12
                || rgb_distance(p, a) <= 90
                || rgb_distance(p, sample_pixel(&frame.digest.image, x - scale, y)) > 12
                || rgb_distance(p, sample_pixel(&frame.digest.image, x + scale, y)) > 12
            {
                continue;
            }
            if first.is_none() {
                first = Some(row);
            } else if row != end {
                return None;
            }
            end = row + 1;
        }
        let first = first?;
        if first > 0 && end < half && end - first >= 16 * scale {
            Some(first..end)
        } else {
            None
        }
    }

    /// Detect visual rubber-band rebound without wheel events using right-edge scrollbar thumb proof.
    pub fn rebound_start(&self, above: bool, at_view: &TrackedFrame) -> Option<CanvasChange> {
        let w = self.width();
        let h = self.height();
        let peak = if above {
            &self.low.view
        } else {
            &self.high.view
        };
        let sign: i32 = if above { -1 } else { 1 };
        let back = sign * (peak.top - at_view.top);
        if w < 40 || h < 128 || back <= 0 || back as usize > h / 8 {
            return None;
        }
        let prior = self.changes.last()?;
        if prior.above != above {
            return None;
        }
        let delta = sign * (at_view.top - prior.edge.view.top);
        if delta <= 0 {
            return None;
        }
        let back_u = back as usize;
        for scale in 1..=2usize {
            let Some(edge) = self.thumb(peak, above, scale) else {
                continue;
            };
            if edge.start > 5 * scale || self.thumb(at_view, above, scale).as_ref() != Some(&edge) {
                continue;
            }
            let Some(previous) = self.thumb(&prior.edge.view, above, scale) else {
                continue;
            };
            if previous.len().abs_diff(edge.len()) > 1 {
                continue;
            }
            let moved = previous.start as i32 - edge.start as i32;
            if moved < 2 || (moved - delta * edge.len() as i32 / h as i32).abs() > 2 + moved / 5 {
                continue;
            }
            let pixels = &peak.digest.image;
            let settled = &at_view.digest.image;
            for i in 0..back_u {
                let y = if above { i } else { h - i - 1 };
                let base = sample_pixel(pixels, w / 2, y);
                let now = sample_pixel(settled, w / 2, y);
                let next_y = (y as isize - sign as isize).clamp(0, (h - 1) as isize) as usize;
                if rgb_distance(base, sample_pixel(pixels, w / 2, next_y)) > 48
                    && rgb_distance(base, now) > 12
                {
                    return None;
                }
                let mut border = rgb_distance(now, sample_pixel(settled, 0, y)) > 6;
                for x in 0..w.saturating_sub(16 * scale) {
                    if rgb_distance(base, sample_pixel(pixels, x, y)) <= 6 {
                        border = false;
                    } else if !border || x >= w / 16 {
                        return None;
                    }
                }
            }
            return Some(prior.clone());
        }
        None
    }

    /// Rewind a rubber-band overshoot to the nearest pre-bounce checkpoint and re-extend to `view`.
    pub fn settle_bounce(&mut self, start: &CanvasChange, to_view: Arc<TrackedFrame>) -> bool {
        let above = start.above;
        let sign: i32 = if above { -1 } else { 1 };
        let prior = self
            .changes
            .iter()
            .rev()
            .find(|change| {
                change.above == above
                    && sign * (change.edge.view.top - start.edge.view.top) >= 0
                    && sign * (to_view.top - change.edge.view.top) >= 0
            })
            .cloned()
            .unwrap_or_else(|| start.clone());
        let overshoot = self.checkpoint(above);
        self.restore(&prior);
        let undo_history = self.changes.clone();
        while let Some(last) = self.changes.last() {
            if last.above == above && sign * (last.edge.view.top - prior.edge.view.top) >= 0 {
                self.changes.pop();
            } else {
                break;
            }
        }
        if to_view.top == prior.edge.view.top {
            if above {
                self.low.view = to_view;
            } else {
                self.high.view = to_view;
            }
        } else if !self.extend(to_view, above) {
            self.restore(&overshoot);
            self.changes = undo_history;
            return false;
        }
        true
    }

    pub fn release_history(&mut self) {
        self.changes.clear();
        for strip in &mut self.middle.strips {
            strip.ink.clear();
        }
    }

    /// Undo the latest extension, returning the restored edge frame.
    pub fn undo(&mut self) -> Option<Arc<TrackedFrame>> {
        let c = self.changes.pop()?;
        self.clipped_head = 0;
        self.clipped_tail = 0;
        self.restore(&c);
        if c.above {
            self.low.set_reached(false);
        } else {
            self.high.set_reached(false);
        }
        Some(c.edge.view)
    }

    /// Emit visible image strips in painter's order with their page-top `y` coordinates.
    pub fn visit<F>(&self, rows: Range<i32>, mut draw: F)
    where
        F: FnMut(Arc<RgbaFrame>, i32),
    {
        let h = self.height();
        let overlaps = |a: &Range<i32>, b: &Range<i32>| {
            !a.is_empty() && !b.is_empty() && a.start < b.end && b.start < a.end
        };
        let add = |draw: &mut F, image: Arc<RgbaFrame>, y: i32| {
            let r = y..(y + image.height as i32);
            if overlaps(&rows, &r) {
                draw(image, y);
            }
        };
        let fixed = |draw: &mut F, frame: &TrackedFrame, from_y: usize, count: usize, dest: i32| {
            if count == 0 {
                return;
            }
            let dest_range = dest..(dest + count as i32);
            if !overlaps(&rows, &dest_range) {
                return;
            }
            if let Some(img) = frame.digest.image.copy_rows(from_y..(from_y + count)) {
                draw(Arc::new(img), dest);
            }
        };

        if !self.started {
            add(&mut draw, Arc::clone(&self.low.view.digest.image), self.low.view.top);
        } else {
            let a = (self.low.key.top + self.seam as i32 - self.low.view.top).max(0) as usize;
            let b = (self.high.key.top + self.seam as i32 - self.high.view.top).clamp(0, h as i32)
                as usize;
            if let Some(ref head) = self.low.cap {
                add(&mut draw, Arc::clone(head), self.low.view.top);
            } else {
                fixed(&mut draw, &self.low.view, 0, a, self.low.view.top);
            }
            let mut y = self.low.key.top + self.seam as i32;
            for strip in &self.middle.strips {
                add(&mut draw, Arc::clone(&strip.image), y);
                y += strip.image.height as i32;
            }
            if let Some(ref tail) = self.high.cap {
                add(&mut draw, Arc::clone(tail), y);
            } else {
                fixed(&mut draw, &self.high.view, b, h.saturating_sub(b), y);
            }
        }

        let r = self.range();
        if self.low.reached || self.clipped_head > 0 {
            fixed(&mut draw, &self.low.view, 0, self.mask.top, r.start);
        }
        if self.high.reached || self.clipped_tail > 0 || self.high.late_footer > 0 {
            let footer = self.mask.bottom.max(self.high.late_footer);
            fixed(
                &mut draw,
                &self.high.view,
                h.saturating_sub(footer),
                footer,
                r.end - footer as i32,
            );
        }
        if let Some(ref head) = self.low.extra {
            add(&mut draw, Arc::clone(head), r.start - head.height as i32);
        }
        if let Some(ref tail) = self.high.extra {
            add(&mut draw, Arc::clone(tail), r.end);
        }
    }
}
