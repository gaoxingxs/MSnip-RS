//! Narrow-selection context geometry (`ScrollContextGeometry`), axis-normalized capture
//! planning (`ScrollCapturePlan`), row-following classification (`classify_context_rows`),
//! and out-of-band page-edge pixel supplementation (`ScrollEndCoverage`).
//!
//! Ported from `ScrollCapturePlan.swift` and `ScrollContextGeometry` / `classifyRows` in
//! `ScrollContextBand.swift`.

use std::ops::Range;
use std::sync::Arc;

use crate::geometry::Rect;

use super::frame_digest::{FrameStorage, ScrollFrameDigest, ScrollRowSig};
use super::image::{RgbaFrame, ScrollStitchAxis};
use super::static_mask::ScrollStaticMask;

/// Result of [`ScrollContextGeometry::plan`].
#[derive(Debug, Clone, PartialEq)]
pub struct ContextGeometryPlan {
    pub capture_rect: Rect,
    /// Selection row range within the captured frame (in physical pixels), or `None`
    /// when capture was not expanded beyond the selection.
    pub selection_rows: Option<Range<usize>>,
}

/// Narrow-selection capture geometry shared between live capture and replay.
///
/// Both `selection` and `bounds` use top-left logical points; returned row ranges are
/// physical pixels measured from the top of the captured frame.
pub struct ScrollContextGeometry;

impl ScrollContextGeometry {
    /// Returns `true` when `selection` fits inside `bounds` allowing up to `min(16, dim / 10)`
    /// points of overshoot per edge (common when dragging from a screen or window edge).
    pub fn fits(selection: Rect, bounds: Rect) -> bool {
        if bounds.is_empty()
            || selection.is_empty()
            || !bounds.x.is_finite()
            || !bounds.y.is_finite()
            || !bounds.width.is_finite()
            || !bounds.height.is_finite()
            || !selection.x.is_finite()
            || !selection.y.is_finite()
            || !selection.width.is_finite()
            || !selection.height.is_finite()
        {
            return false;
        }
        let dx = 16.0_f64.min(selection.width / 10.0);
        let dy = 16.0_f64.min(selection.height / 10.0);
        let expanded = Rect::new(
            bounds.x - dx,
            bounds.y - dy,
            bounds.width + 2.0 * dx,
            bounds.height + 2.0 * dy,
        );
        expanded.contains_rect(selection)
    }

    /// Expand a short selection (`height < 400pt`) within `bounds` to acquire alignment context
    /// following MSnip's `400..=1000pt` context rules.
    pub fn plan(selection: Rect, within_bounds: Rect, scale: f64) -> ContextGeometryPlan {
        let unchanged = ContextGeometryPlan {
            capture_rect: selection,
            selection_rows: None,
        };
        if !scale.is_finite()
            || scale <= 0.0
            || selection.height >= 400.0
            || !Self::fits(selection, within_bounds)
        {
            return unchanged;
        }
        let top = (selection.min_y() * scale).round();
        let height = (selection.height * scale).round();
        let up = (top - (within_bounds.min_y() * scale).ceil()).max(0.0);
        let down = ((within_bounds.max_y() * scale).floor() - (top + height)).max(0.0);
        if height < 32.0 {
            return unchanged;
        }
        let regular = (400.0_f64.max(0.8 * within_bounds.height) * scale).floor();
        let mut target = (1000.0 * scale).floor().min(regular + (height / 2.0).floor());
        if up.min(down) < (within_bounds.height * scale / 10.0).floor() {
            target = (1000.0 * scale)
                .floor()
                .min(target.max((within_bounds.height * scale).floor()));
        }
        let extra = (up + down).min(target - height);
        if extra < 8.0 * scale {
            return unchanged;
        }
        let before = up.min((extra / 2.0).floor().max(extra - down));
        let rect = Rect::new(
            selection.min_x(),
            (top - before) / scale,
            selection.width,
            (height + extra) / scale,
        );
        let sel_start = before.max(0.0) as usize;
        let sel_end = (before + height).max(before) as usize;
        ContextGeometryPlan {
            capture_rect: rect,
            selection_rows: Some(sel_start..sel_end),
        }
    }

    /// Reserve up to half a selection height of candidate edge margin inside an actual frame;
    /// frames shorter than 400 px are verified in full.
    pub fn core_rows(height: usize, selection: Range<usize>) -> Range<usize> {
        let sel_len = selection.len();
        let count = height.min(400.max(sel_len).max(height.saturating_sub(sel_len / 2)));
        let top = (height - count).min(selection.start.saturating_sub(count.saturating_sub(sel_len) / 2));
        top..(top + count)
    }
}

/// Axis-normalized capture plan extending only along the active scroll axis.
///
/// For horizontal scrolling, coordinates are transposed into vertical orientation so `selection`
/// and `alignment` are always physical rows (columns before rotation) from the capture origin.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollCapturePlan {
    pub axis: ScrollStitchAxis,
    pub capture_rect: Rect,
    pub length: usize,
    pub selection: Range<usize>,
    pub alignment: Range<usize>,
}

impl ScrollCapturePlan {
    pub fn new(selection_rect: Rect, within_window: Rect, scale: f64, axis: ScrollStitchAxis) -> Self {
        let orient = |r: Rect| -> Rect {
            if axis == ScrollStitchAxis::Vertical {
                r
            } else {
                Rect::new(r.min_y(), r.min_x(), r.height, r.width)
            }
        };
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let s = orient(selection_rect);
        let bounds = orient(within_window);
        let regular = ScrollContextGeometry::plan(s, bounds, scale).capture_rect;
        let y = (s.min_y() * scale).round() as i64;
        let h = (s.height * scale).round().max(0.0) as i64;
        let mut start = y;
        let mut end = y + h;
        if h >= 32 && ScrollContextGeometry::fits(s, bounds) {
            start = start.min((bounds.min_y() * scale).ceil() as i64);
            end = end.max((bounds.max_y() * scale).floor() as i64);
        }
        let length = (end - start).max(0) as usize;
        let sel_lo = (y - start).clamp(0, length as i64) as usize;
        let sel_hi = (y - start + h).clamp(sel_lo as i64, length as i64) as usize;
        let reg_lo = ((regular.min_y() * scale).round() as i64 - start).clamp(0, length as i64) as usize;
        let reg_h = (regular.height * scale).round().max(0.0) as usize;
        let reg_hi = (reg_lo + reg_h).min(length);
        let capture_rect = orient(Rect::new(
            s.min_x(),
            start as f64 / scale,
            s.width,
            length as f64 / scale,
        ));
        Self {
            axis,
            capture_rect,
            length,
            selection: sel_lo..sel_hi,
            alignment: reg_lo..reg_hi,
        }
    }

    /// Map a row range inside the alignment band back to capture-frame rows.
    #[inline]
    pub fn in_capture(&self, rows: Range<usize>) -> Range<usize> {
        let start = self.alignment.start + rows.start;
        start..(start + rows.len())
    }
}

/// Per-row motion classification used by context-band verification and end-coverage supplementation.
///
/// Ordered by merge precedence (`Contrary` > `Follows` > `Unverified` > `Neutral`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum ContextRowKind {
    Neutral = 0,
    Unverified = 1,
    Follows = 2,
    Contrary = 3,
}

/// Result of classifying rows between two frames at candidate displacement `dy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextRowObservation {
    pub kinds: Vec<ContextRowKind>,
    pub dy: i32,
    pub bridged: bool,
}

/// Classify each row in `a` vs `b` at displacement `dy` given per-row active band `masks`.
///
/// Ported from `ScrollContextBand.classifyRows` so both [`ScrollEndCoverage`] (Phase 1) and
/// `ScrollContextBand` (Phase 2) share the exact same classification logic.
pub fn classify_context_rows(
    a: &[ScrollRowSig],
    b: &[ScrollRowSig],
    selection: Range<usize>,
    masks: &[u16],
    displacement: i32,
) -> Option<ContextRowObservation> {
    let h = masks.len().min(a.len()).min(b.len());
    if h == 0 || selection.is_empty() || selection.end > h {
        return None;
    }
    let dy = displacement;
    let same = |x: &ScrollRowSig, y: &ScrollRowSig, mask: u16| -> bool {
        if mask == u16::MAX {
            x.full_diff(y) <= 6
        } else {
            mask != 0 && x.masked_diff(y, mask, mask.count_ones() as i32, false, false) <= 6
        }
    };
    let textured: Vec<bool> = (0..h)
        .map(|y| {
            if masks[y] == u16::MAX {
                b[y].grad >= 3
            } else {
                b[y].has_texture(masks[y])
            }
        })
        .collect();
    let stationary: Vec<bool> = (0..h)
        .map(|y| (a[y].changed_bands(&b[y], 6) & masks[y]) == 0)
        .collect();
    let clear_ink = |y: usize| -> bool {
        if masks[y] == u16::MAX {
            return b[y].grad >= 40;
        }
        for (i, &energy) in b[y].energy.iter().enumerate() {
            if (masks[y] & (1u16 << i)) != 0 && energy >= 100 {
                return true;
            }
        }
        false
    };

    let mut is_static = vec![false; h];
    let mut run = 0usize;
    while run < h {
        let mut end = run;
        let mut ink = 0usize;
        while end < h && stationary[end] {
            if clear_ink(end) {
                ink += 1;
            }
            end += 1;
        }
        if ink >= 4 {
            is_static[run..end].copy_from_slice(&textured[run..end]);
        }
        run = end.max(run + 1);
    }

    let classify_one = |y: usize| -> ContextRowKind {
        if masks[y] == 0 {
            return ContextRowKind::Contrary;
        }
        let compare = |source: &[ScrollRowSig], target: &[ScrollRowSig], other: isize| -> ContextRowKind {
            if y == 0 || y + 1 >= h || other <= 0 || (other as usize) + 1 >= h {
                return ContextRowKind::Unverified;
            }
            let other_u = other as usize;
            let m = masks[y] & masks[other_u];
            if m == 0 {
                return ContextRowKind::Unverified;
            }
            if same(&source[y], &target[other_u], m) {
                let ink = if m == u16::MAX {
                    source[y].grad >= 3
                } else {
                    source[y].has_texture(m)
                };
                if ink && !is_static[y] {
                    ContextRowKind::Follows
                } else {
                    ContextRowKind::Neutral
                }
            } else if !is_static[y] && stationary[other_u] {
                ContextRowKind::Unverified
            } else {
                ContextRowKind::Contrary
            }
        };
        let forward = compare(b, a, y as isize + dy as isize);
        let reverse = compare(a, b, y as isize - dy as isize);
        if forward == ContextRowKind::Follows || reverse == ContextRowKind::Follows {
            return ContextRowKind::Follows;
        }
        if forward == ContextRowKind::Neutral || reverse == ContextRowKind::Neutral {
            return ContextRowKind::Neutral;
        }
        if forward == ContextRowKind::Contrary || reverse == ContextRowKind::Contrary || is_static[y]
        {
            return ContextRowKind::Contrary;
        }
        if textured[y] {
            ContextRowKind::Unverified
        } else {
            ContextRowKind::Neutral
        }
    };

    let mut kinds: Vec<ContextRowKind> = (0..h).map(classify_one).collect();
    let shift = dy.unsigned_abs() as usize;
    if shift >= selection.len() && shift * 2 > h {
        let mut start = 0usize;
        for end in 0..h {
            if kinds[end] == ContextRowKind::Contrary {
                continue;
            }
            if start > 0
                && end - start <= 6
                && !(start..end).any(|y| is_static[y] || masks[y] == 0)
            {
                for kind in &mut kinds[start..end] {
                    *kind = ContextRowKind::Neutral;
                }
            }
            start = end + 1;
        }
    }

    let mut own = 0usize;
    let mut conflict = 0usize;
    let mut checked = 0usize;
    for y in selection.clone() {
        if kinds[y] == ContextRowKind::Follows {
            own += 1;
            checked += 1;
        }
        if kinds[y] == ContextRowKind::Contrary {
            conflict += 1;
            if textured[y] {
                checked += 1;
            }
        }
    }
    if conflict * 4 > 4.max(checked) || (checked >= 4 && own * 10 < checked * 3) {
        return None;
    }

    let mut lo = selection.start;
    let mut hi = selection.end;
    while lo > 0 && kinds[lo - 1] != ContextRowKind::Contrary {
        lo -= 1;
    }
    while hi < h && kinds[hi] != ContextRowKind::Contrary {
        hi += 1;
    }
    let has_enough_ink = |slice: &[ContextRowKind], minimum: Option<usize>| -> bool {
        let needed = minimum.unwrap_or_else(|| 12.max(slice.len() / 4));
        let mut ink = 0usize;
        for &row in slice {
            if row == ContextRowKind::Follows {
                ink += 1;
                if ink >= needed {
                    return true;
                }
            }
        }
        false
    };
    if !has_enough_ink(&kinds[lo..hi], Some(if checked < 4 { 24 } else { 12 })) {
        return None;
    }

    let span = hi - lo;
    let mut bridged = false;
    if span >= h.min(400) && (shift >= selection.len() || shift > span / 2) && span > shift + 1 {
        let overlap = span - shift - 1;
        if overlap >= 24 && lo + shift + 1 < hi.saturating_sub(1) {
            let first = &kinds[(lo + 1)..(lo + overlap)];
            let last = &kinds[(lo + shift + 1)..(hi - 1)];
            bridged = [first, last].iter().all(|part| {
                !part.contains(&ContextRowKind::Unverified) && has_enough_ink(part, None)
            });
        }
    }
    Some(ContextRowObservation { kinds, dy, bridged })
}

/// Stitcher viewport coordinate within a canvas segment (`origin` identifies segment identity
/// across page breaks so coordinates from distinct segments are never mixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPosition {
    pub top: i32,
    pub origin: Option<u64>,
}

#[derive(Debug, Clone)]
struct ObservedRows {
    top: i32,
    rows: Vec<ScrollRowSig>,
}

/// Retains only out-of-band endpoint pixels for the latest locked frame and row signatures
/// for the prior position, supplying verified edge supplements when a scroll reaches a page end.
#[derive(Debug, Clone)]
pub struct ScrollEndCoverage {
    plan: ScrollCapturePlan,
    last: Option<ObservedRows>,
    prior: Option<ObservedRows>,
    before: Option<RgbaFrame>,
    after: Option<RgbaFrame>,
    initial: Option<RgbaFrame>,
    band: Range<usize>,
    initial_end: Option<bool>,
    origin: Option<u64>,
}

impl ScrollEndCoverage {
    pub fn new(plan: ScrollCapturePlan) -> Self {
        Self {
            plan,
            last: None,
            prior: None,
            before: None,
            after: None,
            initial: None,
            band: 0..0,
            initial_end: None,
            origin: None,
        }
    }

    #[inline]
    pub fn plan(&self) -> &ScrollCapturePlan {
        &self.plan
    }

    /// Expand alignment band to the full captured window when narrow startup alignment failed,
    /// returning an owned digest of the preserved initial frame if available.
    pub fn retry_window(&mut self) -> Option<ScrollFrameDigest> {
        let initial = self.initial.as_ref()?.clone();
        if self.plan.alignment.len() >= self.plan.length {
            return None;
        }
        self.plan.alignment = 0..self.plan.length;
        Some(ScrollFrameDigest::build(
            Arc::new(initial),
            FrameStorage::Owned,
            None,
        ))
    }

    /// Observe a locked capture frame and its alignment band.
    ///
    /// Returns `Some((extra_strip, at_end))` if an initial-frame page-end confirmation can now
    /// be completed retrospectively after the first real movement (for the caller to pass to
    /// `BidirectionalScrollStitcher::complete_first_edge`).
    pub fn observe(
        &mut self,
        image: &RgbaFrame,
        position: ViewPosition,
        aligned: Range<usize>,
    ) -> Option<(RgbaFrame, bool)> {
        if position.origin != self.origin {
            self.origin = position.origin;
            self.last = None;
            self.prior = None;
            self.initial_end = None;
        }
        let top = position.top;
        let range = self.plan.in_capture(aligned);
        if self.last.as_ref().is_some_and(|l| l.top == top) && range == self.band {
            return None;
        }
        let full_range = 0..image.height;
        let rows = if range == full_range {
            Vec::new()
        } else {
            ScrollFrameDigest::row_signatures(image, false)
        };

        let mut completed_first_edge = None;
        if let Some(end) = self.initial_end
            && top != 0
        {
            self.initial_end = None;
            if (top < 0) == end && !rows.is_empty() {
                self.prior = Some(ObservedRows {
                    top,
                    rows: rows.clone(),
                });
                if let Some(extra) = self.supplement(end, 0) {
                    completed_first_edge = Some((extra, end));
                }
                self.prior = None;
            }
        }

        self.band = range.clone();
        self.initial = None;
        if range == full_range {
            self.last = None;
            self.prior = None;
            self.before = None;
            self.after = None;
            return completed_first_edge;
        }

        if let Some(last) = self.last.take()
            && last.top != top
        {
            let enough_delta = (top - last.top).abs() >= 12;
            let far_from_prior = self.prior.as_ref().is_none_or(|p| {
                (top - p.top).unsigned_abs() as usize > image.height / 3
            });
            if enough_delta || far_from_prior {
                self.prior = Some(last);
            }
        }
        self.last = Some(ObservedRows { top, rows });

        let length = if self.plan.axis == ScrollStitchAxis::Vertical {
            self.plan.capture_rect.height
        } else {
            self.plan.capture_rect.width
        };
        if self.prior.is_none()
            && top == 0
            && range == self.plan.selection
            && range != self.plan.alignment
            && self.plan.alignment.len() < image.height
            && length <= 1000.0
            && let Some(copy) = image.crop(0, 0, image.width, image.height)
        {
            self.initial = Some(copy);
            self.before = None;
            self.after = None;
            return completed_first_edge;
        }

        self.before = if range.start > 0 {
            image.copy_rows(0..range.start)
        } else {
            None
        };
        self.after = if range.end < image.height {
            image.copy_rows(range.end..image.height)
        } else {
            None
        };
        completed_first_edge
    }

    /// Return verified extra body rows beyond the alignment band at the confirmed page end
    /// (`at_end = true` for bottom/right, `false` for top/left).
    pub fn supplement(&mut self, at_end: bool, top: i32) -> Option<RgbaFrame> {
        if self.prior.is_none() && top == 0 {
            self.initial_end = Some(at_end);
        }
        let last = self.last.as_ref()?;
        if last.top != top {
            return None;
        }
        let prior = self.prior.as_ref()?;
        let strip = self
            .initial
            .as_ref()
            .or(if at_end {
                self.after.as_ref()
            } else {
                self.before.as_ref()
            })?;
        let dy = top - prior.top;
        let a = &prior.rows;
        let b = &last.rows;
        let h = b.len();
        if dy.abs() < 3 || (dy.unsigned_abs() as usize) >= h / 2 || a.len() != h {
            return None;
        }
        let moving = ScrollStaticMask::moving_bands(a, b, self.band.clone());
        if moving == 0 {
            return None;
        }
        let inward: isize = if at_end {
            -(dy.abs() as isize)
        } else {
            dy.abs() as isize
        };
        let target = if at_end == (dy > 0) { b } else { a };
        let mut masks = vec![moving; h];
        for y in 0..h {
            if self.band.contains(&y) {
                continue;
            }
            let ty = y as isize + inward;
            if ty < 0 || (ty as usize) >= target.len() {
                continue;
            }
            if a[y].changed_bands_default(&b[y]) == 0
                && a[y]
                    .changed_bands_default(&target[ty as usize])
                    .count_ones()
                    >= 8
            {
                masks[y] = 0;
            }
        }
        let evidence = classify_context_rows(a, b, self.plan.selection.clone(), &masks, dy)?;
        let anchor = if at_end {
            self.band.end
        } else {
            self.band.start
        };
        let mut ink = 0usize;
        let mut count: isize = 0;
        let mut witnessed: isize = 0;
        let extent = if at_end { h - anchor } else { anchor };
        let start_i = -(64.min(self.band.len()) as isize);
        for i in start_i..(extent as isize) {
            let y_signed = if at_end {
                anchor as isize + i
            } else {
                anchor as isize - 1 - i
            };
            if y_signed < 0 || (y_signed as usize) >= h {
                continue;
            }
            let y = y_signed as usize;
            let k = evidence.kinds[y];
            if k == ContextRowKind::Contrary {
                if masks[y] != 0 {
                    count = count.min(witnessed);
                }
                break;
            }
            if k == ContextRowKind::Follows {
                ink += 1;
                witnessed = i + 1;
            }
            if i >= 0 && ink >= 4 {
                count = i + 1;
            }
        }
        if count <= 0 || (witnessed <= 0 && (count as usize) > 1.max(h / 64)) {
            return None;
        }
        let count_u = count as usize;
        if strip.height < extent || extent < count_u {
            return None;
        }
        let start = if at_end {
            strip.height - extent
        } else {
            extent - count_u
        };
        strip.copy_rows(start..(start + count_u))
    }
}
