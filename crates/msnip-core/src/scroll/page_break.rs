//! Disconnected scroll segment (`ScrollPageBreak`), multi-segment chain (`ScrollPageChain`),
//! gap reconciliation / backfill closing, and multi-segment output layout & renderer
//! (`ScrollOutputLayout`) with 2px gray dividers.
//!
//! Ported from `ScrollPageBreak.swift`.

use std::ops::Range;
use std::sync::Arc;

use super::frame_digest::{ScrollFrameDigest, rgb_distance, sample_pixel};
use super::image::{RgbaFrame, ScrollStitchAxis};
use super::inset_panel::ScrollInsetPanel;
use super::landmarks::{JointOptions, LandmarkLocation, ScrollLandmarks};
use super::motion_evidence::ScrollMotionEvidence;
use super::overlap_verifier::ScrollOverlapVerifier;
use super::page_canvas::ScrollPageCanvas;
use super::static_mask::ScrollStaticMask;
use super::view_tracker::{PendingFrame, ScrollStitchStepResult, TrackedFrame};

/// Telemetry record describing one page-break divider in output coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageBreakRecord {
    pub row_start: usize,
    pub row_end: usize,
    pub above: bool,
    pub joined: bool,
}

/// Verified connection from an inner segment edge to a backfill frame (optionally closing the gap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageBreakConnection {
    pub dy: i32,
    pub closes: bool,
}

/// Outcome of checking how far `main` covers an adjacent page-break segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageBreakCoverage {
    Partial,
    Complete,
    Conflict,
}

/// Outcome of reconciling `ScrollPageChain` against an extended `main` canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconciliation {
    Accepted,
    Conflict,
    Limit,
}

/// Independent scroll segment created across an unbridgeable screen jump.
#[derive(Debug, Clone)]
pub struct ScrollPageBreak {
    pub above: bool,
    pub page: ScrollPageCanvas,
    steps: usize,
    motion: ScrollMotionEvidence,
    /// Measured origin relative to the immediately inner segment once joined (`None` = disconnected).
    pub joined_at: Option<i32>,
}

impl ScrollPageBreak {
    pub fn try_new(
        last: &TrackedFrame,
        main: &ScrollPageCanvas,
        first: &PendingFrame,
    ) -> Option<Self> {
        if main.low.view.top == main.high.view.top
            || (last.top != main.low.view.top && last.top != main.high.view.top)
        {
            return None;
        }
        let mask = &main.mask;
        let rows = mask.top..main.height().saturating_sub(mask.bottom);
        let bands = first.marks.excluded_bands(mask.columns(main.width()));
        match first.marks.displacement(&last.marks, rows.clone(), bands) {
            LandmarkLocation::Missing | LandmarkLocation::Unverified => {}
            LandmarkLocation::Found(_) | LandmarkLocation::Ambiguous => return None,
        }
        if first.marks.may_overlap(&last.marks, rows, bands) {
            return None;
        }
        let copy = Arc::new(first.digest.detached_copy()?);
        let above = last.top == main.low.view.top;
        let mut page = ScrollPageCanvas::new(
            Arc::new(TrackedFrame::new(0, copy, Arc::clone(&first.marks))),
            0,
        );
        page.selected_rows = main.selected_rows.clone();
        Some(Self {
            above,
            page,
            steps: 0,
            motion: ScrollMotionEvidence::new(),
            joined_at: None,
        })
    }

    #[inline]
    pub fn visible(&self) -> bool {
        self.steps >= 2
            && self.page.length().saturating_sub(self.page.height()) >= self.page.height() / 3
    }

    #[inline]
    pub fn tip(&self) -> &Arc<TrackedFrame> {
        if self.above {
            &self.page.low.view
        } else {
            &self.page.high.view
        }
    }

    /// Advance this segment strictly outward in its original scroll direction.
    pub fn advance(&mut self, next: &PendingFrame, main: &ScrollPageCanvas) -> bool {
        let mask = if self.steps == 0 {
            main.mask.clone()
        } else {
            self.page.mask.clone()
        };
        let rows = mask.top..self.page.height().saturating_sub(mask.bottom);
        let bands = next.marks.excluded_bands(mask.columns(self.page.width()));
        let ref_marks = Arc::clone(&self.tip().marks);
        let LandmarkLocation::Found(dy) = next.marks.displacement(&ref_marks, rows.clone(), bands)
        else {
            return false;
        };
        let same_dir = if self.above { dy < 0 } else { dy > 0 };
        if !same_dir
            || (dy.unsigned_abs() as usize) * 4 > rows.len() * 3
            || !next.marks.coherent_motion(&ref_marks, dy, rows, bands)
        {
            return false;
        }
        self.append(next, dy, &mask)
    }

    fn append(&mut self, next: &PendingFrame, dy: i32, mask: &ScrollStaticMask) -> bool {
        let ref_frame = Arc::clone(self.tip());
        if mask.animation_lanes(&ref_frame.digest, &next.digest, dy) != 0
            || self
                .motion
                .checked_displacement_digest(&ref_frame.digest, &next.digest, dy, mask, None)
                != Some(dy)
            || !ScrollInsetPanel::permits_write(&ref_frame, &next.digest, &next.marks, dy, mask)
        {
            return false;
        }
        let Some(copy) = next.digest.detached_copy() else {
            return false;
        };
        let copy = Arc::new(copy);
        let frame = Arc::new(TrackedFrame::new(
            ref_frame.top + dy,
            Arc::clone(&copy),
            Arc::clone(&next.marks),
        ));
        if !self.page.extend(frame, self.above) {
            return false;
        }
        if self.steps == 0 && self.page.mask.bottom > 0 {
            let (upper, lower) = if self.above {
                (&next.digest, &ref_frame.digest)
            } else {
                (&ref_frame.digest, &next.digest)
            };
            let measured = ScrollStaticMask::confirmed_footer_height(
                upper,
                lower,
                dy.abs(),
                self.page.mask.bottom,
                self.page.mask.top,
            );
            if measured > 0 {
                self.page.mask.bottom = self.page.mask.bottom.min(measured);
            }
        }
        self.steps += 1;
        true
    }

    pub fn overlaps(&self, marks: &ScrollLandmarks) -> bool {
        let mask = &self.page.mask;
        let rows = mask.top..self.page.height().saturating_sub(mask.bottom);
        let bands = marks.excluded_bands(mask.columns(self.page.width()));
        marks.may_overlap(&self.tip().marks, rows.clone(), bands)
            || marks.may_overlap(&self.page.first.marks, rows.clone(), bands)
            || self.page.shares_ink(&marks.ink_keys(rows, 0))
    }

    /// Check whether a backfill frame extends `edge` and/or closes the gap to `self.page.first`.
    pub fn connection(
        &self,
        edge: &TrackedFrame,
        marks: &ScrollLandmarks,
        image: &ScrollFrameDigest,
        mask: &ScrollStaticMask,
    ) -> Option<PageBreakConnection> {
        if !self.visible() || self.joined_at.is_some() {
            return None;
        }
        let rows = mask.top..self.page.height().saturating_sub(mask.bottom);
        let bands = marks.excluded_bands(mask.columns(self.page.width()));
        let LandmarkLocation::Found(dy) = marks.displacement(&edge.marks, rows.clone(), bands)
        else {
            return None;
        };
        if dy == 0 || self.above != (dy < 0) {
            return None;
        }
        let exact = (dy.unsigned_abs() as usize) * 4 <= rows.len() * 3
            && marks.coherent_motion(&edge.marks, dy, rows.clone(), bands)
            && marks.matches_colors(&edge.marks, dy, rows.clone(), bands);
        let fixed_corner = |d: i32| self.fixed_corner(image, d, rows.clone());
        let joint = self.page.first.marks.joint_with(
            marks,
            self.above,
            rows.clone(),
            bands,
            &JointOptions {
                exact: true,
                paired_step: None,
                fixed_corner: Some(&fixed_corner),
            },
        );
        let LandmarkLocation::Found(other) = joint else {
            return exact.then_some(PageBreakConnection { dy, closes: false });
        };
        if other.signum() != dy.signum() || ((dy + other).unsigned_abs() as usize) < rows.len() {
            return exact.then_some(PageBreakConnection { dy, closes: false });
        }
        if exact {
            return Some(PageBreakConnection { dy, closes: true });
        }
        if (other.unsigned_abs() as usize) * 3 > rows.len() * 2
            || ((dy + other).unsigned_abs() as usize) * 2 > rows.len() * 3
            || marks.joint_with(
                &edge.marks,
                self.above,
                rows.clone(),
                bands,
                &JointOptions {
                    exact: true,
                    paired_step: Some(dy),
                    fixed_corner: None,
                },
            ) != LandmarkLocation::Found(dy)
        {
            return None;
        }
        let columns = mask.verification_columns(self.page.width());
        let matches = |ref_frame: &TrackedFrame, offset: i32| -> bool {
            let overlap = ScrollOverlapVerifier::overlapping_rows(rows.clone(), offset);
            image.matches_pixels(&ref_frame.digest.image, offset, overlap, columns.clone())
        };
        if matches(edge, dy) && matches(&self.page.first, -other) {
            Some(PageBreakConnection { dy, closes: true })
        } else {
            None
        }
    }

    fn fixed_corner(&self, image: &ScrollFrameDigest, dy: i32, rows: Range<usize>) -> bool {
        if self.above != (dy < 0) || self.tip().top == 0 {
            return false;
        }
        let a = &self.page.first.digest.image;
        let b = &self.tip().digest.image;
        let clean = &image.image;
        let w = a.width;
        let h = a.height;
        let margin = w.min(h) / 8;
        let mut left = w;
        let mut right: isize = -1;
        let mut top = h;
        let mut bottom: isize = -1;
        let mut same = 0usize;
        let mut changed = 0usize;

        for y in ScrollOverlapVerifier::overlapping_rows(rows.clone(), dy) {
            let cy = (y as isize + dy as isize) as usize;
            for x in 0..w {
                let pixel = sample_pixel(a, x, y);
                let base = sample_pixel(clean, x, cy);
                if pixel == base {
                    continue;
                }
                let near_x = x.min(w - 1 - x) < margin;
                let near_y = if self.above { h - 1 - y } else { y } < margin;
                if !near_x || !near_y {
                    return false;
                }
                let other = sample_pixel(b, x, y);
                if pixel == other {
                    same += 1;
                } else {
                    let contrast = rgb_distance(pixel, base).min(rgb_distance(other, base));
                    if rgb_distance(pixel, other) >= contrast * 2 {
                        return false;
                    }
                    changed += 1;
                }
                left = left.min(x);
                right = right.max(x as isize);
                top = top.min(y);
                bottom = bottom.max(y as isize);
            }
        }
        if right <= left as isize
            || (right - left as isize) as usize >= margin
            || bottom <= top as isize
            || same < changed * 3
        {
            return false;
        }
        let bg_y = (top as isize + dy as isize) as usize;
        let background = sample_pixel(clean, left, bg_y);
        let y_lo = rows.start.max((top as isize + dy as isize - 1).max(0) as usize);
        let y_hi = (rows.end - 1).min((bottom + dy as isize + 1).max(0) as usize);
        let x_lo = left.saturating_sub(1);
        let x_hi = (w - 1).min(right as usize + 1);
        for y in y_lo..=y_hi {
            for x in x_lo..=x_hi {
                if sample_pixel(clean, x, y) != background {
                    return false;
                }
            }
        }
        true
    }

    /// Reconcile this segment against `main`'s outer edge, clearing the divider once aligned.
    pub fn coverage(&mut self, main: &ScrollPageCanvas) -> PageBreakCoverage {
        let edge = if self.above {
            &main.low.view
        } else {
            &main.high.view
        };
        if self.joined_at.is_none() {
            let mask = &main.mask;
            let rows = mask.top..main.height().saturating_sub(mask.bottom);
            let candidates = [Arc::clone(&self.page.first), Arc::clone(self.tip())];
            for (idx, frame) in candidates.iter().enumerate() {
                let bands = frame.marks.excluded_bands(mask.columns(main.width()));
                let fixed_corner = |dy: i32| idx == 0 && self.fixed_corner(&edge.digest, dy, rows.clone());
                let joint = frame.marks.joint_with(
                    &edge.marks,
                    self.above,
                    rows.clone(),
                    bands,
                    &JointOptions {
                        exact: false,
                        paired_step: None,
                        fixed_corner: Some(&fixed_corner),
                    },
                );
                if joint == LandmarkLocation::Ambiguous {
                    return PageBreakCoverage::Conflict;
                }
                let LandmarkLocation::Found(dy) = joint else {
                    continue;
                };
                if mask.animation_lanes(&edge.digest, &frame.digest, dy) != 0 {
                    continue;
                }
                self.joined_at = Some(edge.top + dy - frame.top);
                break;
            }
        }
        let Some(joined_at) = self.joined_at else {
            return PageBreakCoverage::Partial;
        };
        let tip_top = self.tip().top;
        let covered = if self.above {
            edge.top <= joined_at + tip_top
        } else {
            edge.top >= joined_at + tip_top
        };
        if covered {
            PageBreakCoverage::Complete
        } else {
            PageBreakCoverage::Partial
        }
    }
}

/// Ordered chain of confirmed page-break segments on either or both ends of `main`.
#[derive(Debug, Clone, Default)]
pub struct ScrollPageChain {
    parts: Vec<ScrollPageBreak>,
    candidate: Option<ScrollPageBreak>,
    pub focus: Option<usize>,
}

impl ScrollPageChain {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn parts(&self) -> &[ScrollPageBreak] {
        &self.parts
    }

    #[inline]
    pub fn parts_mut(&mut self) -> &mut [ScrollPageBreak] {
        &mut self.parts
    }

    #[inline]
    pub fn visible(&self) -> bool {
        !self.parts.is_empty()
    }

    pub fn outer(&self, above: bool) -> Option<usize> {
        self.parts.iter().rposition(|p| p.above == above)
    }

    fn inner_index(&self, i: usize) -> Option<usize> {
        let above = self.parts[i].above;
        self.parts[..i].iter().rposition(|p| p.above == above)
    }

    pub fn tracked_outer(&self) -> Option<&ScrollPageBreak> {
        let focus = self.focus?;
        if self.outer(self.parts[focus].above) == Some(focus) {
            Some(&self.parts[focus])
        } else {
            None
        }
    }

    pub fn tracked_outer_mut(&mut self) -> Option<&mut ScrollPageBreak> {
        let focus = self.focus?;
        if self.outer(self.parts[focus].above) == Some(focus) {
            Some(&mut self.parts[focus])
        } else {
            None
        }
    }

    pub fn observed(&self) -> Option<&ScrollPageBreak> {
        self.candidate.as_ref().or_else(|| self.tracked_outer())
    }

    pub fn discard_candidate(&mut self) {
        self.candidate = None;
        self.focus = None;
    }

    pub fn undo(&mut self) {
        self.discard_candidate();
        self.parts.pop();
    }

    pub fn receive(
        &mut self,
        next: &PendingFrame,
        main: &ScrollPageCanvas,
        start: Option<&TrackedFrame>,
        following: Option<usize>,
        limit: usize,
    ) -> ScrollStitchStepResult {
        let prior = ScrollOutputLayout::new(main, &self.parts).rows_len();
        if let Some(mut proposed) = self.candidate.take() {
            let inner = self
                .outer(proposed.above)
                .map(|idx| &self.parts[idx].page)
                .unwrap_or(main);
            if !proposed.advance(next, inner) {
                return ScrollStitchStepResult::MismatchLostOverlap;
            }
            if !proposed.visible() {
                self.candidate = Some(proposed);
                return ScrollStitchStepResult::MismatchLostOverlap;
            }
            self.parts.push(proposed);
            let total = ScrollOutputLayout::new(main, &self.parts).rows_len();
            if total > limit {
                self.parts.pop();
                return ScrollStitchStepResult::ReachedHeightLimit;
            }
            self.focus = Some(self.parts.len() - 1);
            return Self::step_result(total, prior, limit);
        }

        let low = self.outer(true);
        let high = self.outer(false);
        for (index, opposite) in [(low, high), (high, low)] {
            let Some(i) = index else { continue };
            if let Some(opp) = opposite
                && self.parts[opp].overlaps(&next.marks)
            {
                continue;
            }
            if self.parts[i].tip().marks.identical_samples(&next.marks) {
                self.focus = Some(i);
                return ScrollStitchStepResult::ScrolledBackward;
            }
            let page_copy = self.parts[i].page.clone();
            if self.parts[i].advance(next, &page_copy) {
                let total = ScrollOutputLayout::new(main, &self.parts).rows_len();
                if total > limit {
                    let _ = self.parts[i].page.undo();
                    return ScrollStitchStepResult::ReachedHeightLimit;
                }
                self.focus = Some(i);
                return Self::step_result(total, prior, limit);
            }
        }

        if let Some(bridge) = self.connect(next, main, prior, limit) {
            return bridge;
        }
        if !self.parts.is_empty() && !self.can_start(next) {
            return ScrollStitchStepResult::MismatchLostOverlap;
        }
        if let Some(start) = start
            && self.outer(start.top == main.low.view.top).is_none()
        {
            self.candidate = ScrollPageBreak::try_new(start, main, next);
        } else if let Some(i) = following
            && (Some(i) == low || Some(i) == high)
        {
            let tip = Arc::clone(self.parts[i].tip());
            self.candidate = ScrollPageBreak::try_new(&tip, &self.parts[i].page, next);
        }
        ScrollStitchStepResult::MismatchLostOverlap
    }

    fn step_result(total: usize, prior: usize, limit: usize) -> ScrollStitchStepResult {
        if total == limit {
            ScrollStitchStepResult::ReachedHeightLimit
        } else {
            ScrollStitchStepResult::Appended {
                added_px: total.saturating_sub(prior),
                total_height_px: total,
            }
        }
    }

    fn can_start(&self, next: &PendingFrame) -> bool {
        let est = (self.parts.len() + 1) * 3 * (next.digest.storage_bytes() + next.marks.storage_bytes());
        est <= 128 * 1024 * 1024 && !self.parts.iter().any(|p| p.overlaps(&next.marks))
    }

    fn connect(
        &mut self,
        next: &PendingFrame,
        main: &ScrollPageCanvas,
        prior: usize,
        limit: usize,
    ) -> Option<ScrollStitchStepResult> {
        let mut matched: Option<(usize, usize, PageBreakConnection)> = None;
        for i in 1..self.parts.len() {
            if self.parts[i].joined_at.is_some() {
                continue;
            }
            let Some(j) = self.inner_index(i) else {
                continue;
            };
            let Some(link) = self.parts[i].connection(
                self.parts[j].tip(),
                &next.marks,
                &next.digest,
                &self.parts[j].page.mask,
            ) else {
                continue;
            };
            if matched.is_some() {
                return Some(ScrollStitchStepResult::MismatchLostOverlap);
            }
            if !link.closes && self.parts[i..].iter().any(|p| p.overlaps(&next.marks)) {
                return Some(ScrollStitchStepResult::MismatchLostOverlap);
            }
            matched = Some((j, i, link));
        }
        let (j, i, link) = matched?;
        let mask_copy = self.parts[j].page.mask.clone();
        if !self.parts[j].append(next, link.dy, &mask_copy) {
            return Some(ScrollStitchStepResult::MismatchLostOverlap);
        }
        if link.closes {
            let inner_page = self.parts[j].page.clone();
            let _ = self.parts[i].coverage(&inner_page);
        }
        let total = ScrollOutputLayout::new(main, &self.parts).rows_len();
        if (link.closes && self.parts[i].joined_at.is_none()) || total > limit {
            let _ = self.parts[j].page.undo();
            self.parts[i].joined_at = None;
            return Some(if total > limit {
                ScrollStitchStepResult::ReachedHeightLimit
            } else {
                ScrollStitchStepResult::MismatchLostOverlap
            });
        }
        self.focus = Some(j);
        Some(Self::step_result(total, prior, limit))
    }

    pub fn reconcile(&mut self, main: &ScrollPageCanvas, above: bool, limit: usize) -> Reconciliation {
        let saved = self.parts.clone();
        while let Some(i) = self.parts.iter().position(|p| p.above == above) {
            match self.parts[i].coverage(main) {
                PageBreakCoverage::Conflict => {
                    self.parts = saved;
                    return Reconciliation::Conflict;
                }
                PageBreakCoverage::Partial => break,
                PageBreakCoverage::Complete => {
                    let removed = self.parts.remove(i);
                    if let Some(j) = self.parts.iter().position(|p| p.above == above)
                        && let (Some(origin), Some(offset)) =
                            (self.parts[j].joined_at, removed.joined_at)
                    {
                        self.parts[j].joined_at = Some(origin + offset);
                    }
                }
            }
        }
        if !self.parts.is_empty() && ScrollOutputLayout::new(main, &self.parts).rows_len() > limit {
            self.parts = saved;
            return Reconciliation::Limit;
        }
        Reconciliation::Accepted
    }
}

#[derive(Debug, Clone)]
struct JoinEntry {
    page: ScrollPageCanvas,
    shift: i32,
    separator: Range<i32>,
    above: bool,
    joined: bool,
}

/// Snapshot of immutable draw layers collected under lock for lock-free rendering.
#[derive(Debug, Clone)]
pub struct RenderPlan {
    width: usize,
    window: Range<i32>,
    scale: f64,
    axis: ScrollStitchAxis,
    layers: Vec<RenderLayer>,
}

#[derive(Debug, Clone)]
struct RenderLayer {
    image: Option<Arc<RgbaFrame>>,
    range: Range<i32>,
    clip: Option<Range<i32>>,
}

impl RenderPlan {
    /// Execute pixel composition outside any lock.
    pub fn render(self) -> Option<RgbaFrame> {
        let win_h = (self.window.end - self.window.start).max(0) as usize;
        if win_h == 0 || self.width == 0 {
            return None;
        }
        let mut canvas = RgbaFrame::filled(self.width, win_h, [0, 0, 0, 255])?;
        for layer in self.layers {
            let clip = layer.clip.unwrap_or_else(|| self.window.clone());
            let vis_lo = layer.range.start.max(clip.start).max(self.window.start);
            let vis_hi = layer.range.end.min(clip.end).min(self.window.end);
            if vis_lo >= vis_hi {
                continue;
            }
            let dst_y = (vis_lo - self.window.start) as usize;
            let copy_h = (vis_hi - vis_lo) as usize;
            if let Some(img) = layer.image {
                let src_y = (vis_lo - layer.range.start) as usize;
                canvas.paste_region(&img, 0, src_y, self.width.min(img.width), copy_h, 0, dst_y);
            } else {
                canvas.fill_rect(0, dst_y, self.width, copy_h, [128, 128, 128, 255]);
            }
        }
        let out_w = 1usize.max((self.width as f64 * self.scale).round() as usize);
        let out_h = 1usize.max((win_h as f64 * self.scale).round() as usize);
        let scaled = if out_w == self.width && out_h == win_h {
            canvas
        } else {
            canvas.scale_to(out_w, out_h)?
        };
        if self.axis == ScrollStitchAxis::Horizontal {
            scaled.rotate_90_ccw()
        } else {
            Some(scaled)
        }
    }
}

/// Composes `main` and all confirmed `ScrollPageBreak` segments into one unified coordinate layout.
#[derive(Debug, Clone)]
pub struct ScrollOutputLayout {
    pub main: ScrollPageCanvas,
    pub rows: Range<i32>,
    joins: Vec<JoinEntry>,
}

impl ScrollOutputLayout {
    pub fn new(main: &ScrollPageCanvas, parts: &[ScrollPageBreak]) -> Self {
        if parts.is_empty() {
            return Self {
                main: main.clone(),
                rows: main.active_rows(),
                joins: Vec::new(),
            };
        }
        let body_start = |c: &ScrollPageCanvas| c.range().start + c.mask.top as i32;
        let body_end =
            |c: &ScrollPageCanvas| c.range().end - c.mask.bottom.max(c.high.late_footer) as i32;
        let mut low = (main.clone(), 0i32);
        let mut high = (main.clone(), 0i32);
        let mut joins = Vec::with_capacity(parts.len());

        for part in parts {
            let above = part.above;
            let page = part.page.clone();
            let line = if part.joined_at.is_none() { 2i32 } else { 0 };
            let (prior, shift) = if above { &low } else { &high };
            let cut = *shift + if above { body_start(prior) } else { body_end(prior) };
            let separator = if above {
                (cut - line)..cut
            } else {
                cut..(cut + line)
            };
            let offset = if let Some(joined) = part.joined_at {
                *shift + joined
            } else if above {
                cut - line - body_end(&page)
            } else {
                cut + line - body_start(&page)
            };
            joins.push(JoinEntry {
                page: page.clone(),
                shift: offset,
                separator,
                above,
                joined: part.joined_at.is_some(),
            });
            if above {
                low = (page, offset);
            } else {
                high = (page, offset);
            }
        }
        let rows = (low.0.active_rows().start + low.1)..(high.0.active_rows().end + high.1);
        Self {
            main: main.clone(),
            rows,
            joins,
        }
    }

    #[inline]
    pub fn rows_len(&self) -> usize {
        (self.rows.end - self.rows.start).max(0) as usize
    }

    pub fn tip(&self, index: usize) -> Option<i32> {
        let join = self.joins.get(index)?;
        let edge = if join.above {
            &join.page.low
        } else {
            &join.page.high
        };
        Some(join.shift + edge.view.top)
    }

    /// Return all visible (or joined) page-break divider coordinates relative to `self.rows.start`.
    pub fn page_breaks(&self) -> Vec<PageBreakRecord> {
        self.joins
            .iter()
            .filter_map(|j| {
                let cut_lo = j.separator.start.clamp(self.rows.start, self.rows.end);
                let cut_hi = j.separator.end.clamp(cut_lo, self.rows.end);
                if cut_lo == cut_hi && !j.joined {
                    return None;
                }
                Some(PageBreakRecord {
                    row_start: (cut_lo - self.rows.start) as usize,
                    row_end: (cut_hi - self.rows.start) as usize,
                    above: j.above,
                    joined: j.joined,
                })
            })
            .collect()
    }

    pub fn release_history(&mut self) {
        self.main.release_history();
        for join in &mut self.joins {
            join.page.release_history();
        }
    }

    /// Collect immutable draw layers under lock so pixel composition can run lock-free.
    pub fn render_plan(
        &self,
        window: Range<i32>,
        scale: f64,
        axis: ScrollStitchAxis,
    ) -> RenderPlan {
        let mut layers = Vec::new();
        let collect = |layers: &mut Vec<RenderLayer>,
                       page: &ScrollPageCanvas,
                       offset: i32,
                       visible: Range<i32>| {
            let clip_lo = visible.start.clamp(window.start, window.end);
            let clip_hi = visible.end.clamp(clip_lo, window.end);
            if clip_lo >= clip_hi {
                return;
            }
            let clipped = clip_lo..clip_hi;
            let clip = if clipped == window {
                None
            } else {
                Some(clipped.clone())
            };
            page.visit(
                (clipped.start - offset)..(clipped.end - offset),
                |image, top| {
                    let y = top + offset;
                    let h = image.height as i32;
                    layers.push(RenderLayer {
                        image: Some(image),
                        range: y..(y + h),
                        clip: clip.clone(),
                    });
                },
            );
        };

        let mut remaining = self.rows.clone();
        for join in self.joins.iter().rev() {
            let cut_lo = join.separator.start.clamp(remaining.start, remaining.end);
            let cut_hi = join.separator.end.clamp(cut_lo, remaining.end);
            let cut = cut_lo..cut_hi;
            let head = remaining.start..cut.start;
            let tail = cut.end..remaining.end;
            collect(
                &mut layers,
                &join.page,
                join.shift,
                if join.above { head.clone() } else { tail.clone() },
            );
            if !cut.is_empty() && cut.start < window.end && window.start < cut.end {
                layers.push(RenderLayer {
                    image: None,
                    range: cut,
                    clip: None,
                });
            }
            remaining = if join.above { tail } else { head };
        }
        collect(&mut layers, &self.main, 0, remaining);

        RenderPlan {
            width: self.main.width(),
            window,
            scale,
            axis,
            layers,
        }
    }
}
