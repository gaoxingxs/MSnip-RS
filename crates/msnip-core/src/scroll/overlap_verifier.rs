//! Row-level overlap verification, distinct-displacement row search (`RowSearch` /
//! `distinct_row_displacement`), image-boundary verification, column-wise verification,
//! multi-motion resolution, and `unfollowed_rows` margin scanning.
//!
//! Ported from `ScrollOverlapVerifier.swift`.

use std::ops::Range;

use super::frame_digest::{ScrollFrameDigest, ScrollRowSig, rgb_distance, sample_pixel};
use super::image::{RgbaFrame, ScrollPixelRect};
use super::landmark_evidence::LandmarkVotes;
use super::landmarks::LandmarkLocation;
use super::static_mask::ScrollStaticMask;

/// Result of band-level alignment comparison for one row pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlignedBands {
    pub matching: usize,
    pub moving: usize,
}

/// Per-row and per-column overlap verifier between two adjacent frames or commit endpoints.
pub struct ScrollOverlapVerifier<'a> {
    previous: &'a ScrollFrameDigest,
    current: &'a ScrollFrameDigest,
    extending: bool,
}

impl<'a> ScrollOverlapVerifier<'a> {
    pub fn new(
        previous: &'a ScrollFrameDigest,
        current: &'a ScrollFrameDigest,
        extending: bool,
    ) -> Self {
        Self {
            previous,
            current,
            extending,
        }
    }

    #[inline]
    fn a(&self) -> &[ScrollRowSig] {
        &self.previous.rows
    }

    #[inline]
    fn b(&self) -> &[ScrollRowSig] {
        &self.current.rows
    }

    /// Scrollable body row range exposed by both frames (excluding sticky top/bottom bars).
    pub fn body(&self) -> Range<usize> {
        let h = self.a().len().min(self.b().len());
        let margin = ScrollFrameDigest::detect_static_margins(self.a(), self.b(), h);
        margin.sticky_top..h.saturating_sub(margin.sticky_bottom)
    }

    /// Subset of `rows` where both `y` (current frame) and `y + dy` (reference frame) lie in `rows`.
    pub fn overlapping_rows(rows: Range<usize>, dy: i32) -> Range<usize> {
        if dy >= 0 {
            let d = dy as usize;
            let end = rows.end.saturating_sub(d).max(rows.start);
            rows.start..end
        } else {
            let d = dy.unsigned_abs() as usize;
            let start = rows.start.saturating_add(d).min(rows.end);
            start..rows.end
        }
    }

    /// Coarse-to-fine row-signature search returning a displacement only when the best valley
    /// is sharp (`best <= 8`) and well separated from the runner-up (`runner >= best * 1.5 + 1`).
    pub fn distinct_row_displacement(
        anchor: &ScrollFrameDigest,
        curr: &ScrollFrameDigest,
        mask: &ScrollStaticMask,
        direction: i32,
    ) -> Option<i32> {
        let search = RowSearch::new(anchor, curr, mask)?;
        let height = search.rows.len();
        let min_overlap = 20.max(height * 12 / 100);
        if height <= min_overlap {
            return None;
        }
        let limit = (height - min_overlap) as i32;
        let shift_start = if direction > 0 { 0 } else { -limit };
        let shift_end = if direction > 0 { limit } else { 0 };
        let count = (shift_end - shift_start + 1) as usize;
        let mut scores: Vec<f64> = (shift_start..=shift_end)
            .map(|dy| search.score(dy, 3))
            .collect();

        let mut refined: Vec<i32> = Vec::with_capacity(5);
        let mut best = f64::INFINITY;
        let mut runner = f64::INFINITY;
        let mut selected = 0i32;

        for _ in 0..5 {
            let mut min_idx: Option<usize> = None;
            let mut min_val = f64::INFINITY;
            for (idx, &val) in scores.iter().enumerate() {
                if val < min_val {
                    min_val = val;
                    min_idx = Some(idx);
                }
            }
            let Some(i) = min_idx else {
                break;
            };
            if !min_val.is_finite() {
                break;
            }
            let suppress_lo = i.saturating_sub(7);
            let suppress_hi = (count - 1).min(i + 7);
            for score in &mut scores[suppress_lo..=suppress_hi] {
                *score = f64::INFINITY;
            }

            let center = shift_start + i as i32;
            let mut local = f64::INFINITY;
            let mut step = center;
            let lo_dy = shift_start.max(center - 3);
            let hi_dy = shift_end.min(center + 3);
            for dy in lo_dy..=hi_dy {
                let s = search.score(dy, 1);
                if s < local {
                    local = s;
                    step = dy;
                }
            }
            if !local.is_finite() || refined.iter().any(|&r| (r - step).abs() <= 2) {
                continue;
            }
            refined.push(step);
            if local < best {
                runner = best;
                best = local;
                selected = step;
            } else {
                runner = runner.min(local);
            }
        }

        if best <= 8.0 && runner >= best * 1.5 + 1.0 {
            Some(selected)
        } else {
            None
        }
    }

    /// Count active bands matching between `b[row]` and `a[old]`, and how many of those bands
    /// actually moved (changed in place in both frames) with visible texture.
    pub fn aligned_bands(
        &self,
        old: usize,
        row: usize,
        active: u16,
        tolerance: i32,
        motion: i32,
    ) -> AlignedBands {
        let a = self.a();
        let b = self.b();
        let same = active & !b[row].changed_bands(&a[old], tolerance);
        let moved = same
            & b[row].changed_bands(&a[row], motion)
            & a[old].changed_bands(&b[old], motion);
        AlignedBands {
            matching: same.count_ones() as usize,
            moving: if b[row].has_texture(moved) {
                moved.count_ones() as usize
            } else {
                0
            },
        }
    }

    /// Corroborate displacement when images repainted completely by matching contiguous
    /// horizontal image-frame boundaries (3 uniform exterior rows + interior contour) separated
    /// by at least 1/3 of the overlap height across at least half the width.
    pub fn matches_boundaries(&self, dy: i32, rows: Range<usize>) -> bool {
        let overlap = Self::overlapping_rows(rows.clone(), dy);
        if overlap.len() < 96 || (dy.unsigned_abs() as usize) > rows.len() / 3 {
            return false;
        }
        let a = &self.previous.image;
        let b = &self.current.image;
        let third = overlap.len() / 3;
        let xs = ScrollFrameDigest::sample_centers(0..a.width, 32);

        let connected = |mask: u64| -> u64 {
            let adjacent = mask & (mask >> 1);
            let runs = adjacent & (adjacent >> 2) & (adjacent >> 4);
            let pairs = runs | (runs << 1);
            pairs | (pairs << 2) | (pairs << 4)
        };

        let mut first = overlap.end;
        let mut last = overlap.start;
        let mut columns: u64 = 0;
        let mut repainted = 0usize;

        for y in (overlap.start + 2)..(overlap.end - 2) {
            let j = (y as isize + dy as isize) as usize;
            let mut upper: u64 = 0;
            let mut lower: u64 = 0;
            let mut different = 0usize;
            'column: for (i, &x) in xs.iter().enumerate() {
                let p = sample_pixel(b, x, y);
                if p != sample_pixel(a, x, j) {
                    different += 1;
                    continue;
                }
                if dy != 0 && p == sample_pixel(a, x, y) && p == sample_pixel(b, x, j) {
                    continue;
                }
                let d: isize = if p == sample_pixel(b, x, y + 1) {
                    -1
                } else {
                    1
                };
                for k in 1..=2isize {
                    let offset = k * d;
                    let a_in = (j as isize + offset) as usize;
                    let b_in = (y as isize + offset) as usize;
                    let a_out = (j as isize - offset) as usize;
                    let b_out = (y as isize - offset) as usize;
                    if p == sample_pixel(a, x, a_in)
                        || p == sample_pixel(b, x, b_in)
                        || p != sample_pixel(a, x, a_out)
                        || p != sample_pixel(b, x, b_out)
                    {
                        continue 'column;
                    }
                }
                if d > 0 {
                    upper |= 1u64 << i;
                } else {
                    lower |= 1u64 << i;
                }
            }
            if different >= xs.len() / 4 {
                repainted += 1;
            }
            let edges = connected(upper) | connected(lower);
            if edges != 0 {
                columns |= edges;
                first = first.min(y);
                last = y;
            }
        }
        (dy == 0 || repainted * 2 >= overlap.len())
            && last >= first
            && last - first >= third
            && columns.count_ones() >= 16
    }

    /// Column-by-column exact RGB check across 128 sampled columns.
    ///
    /// Requires at least half the width to match cleanly with moving ink distributed across
    /// both flanks (or denser ink on one side when `allow_one_side` is `true`).
    pub fn matches_columns(
        a: &RgbaFrame,
        b: &RgbaFrame,
        rows: Range<usize>,
        dy: i32,
        overlays: &[ScrollPixelRect],
        allow_one_side: bool,
    ) -> bool {
        let end = a.width;
        let overlap = Self::overlapping_rows(rows, dy);
        if overlap.len() < 64 || end < 128 {
            return false;
        }
        let mut lanes: u64 = 0;
        let mut matched = 0usize;
        let stride_y = 1.max(overlap.len() / 96);
        let xs = ScrollFrameDigest::sample_centers(0..end, 128);

        'column: for (i, &x) in xs.iter().enumerate() {
            if overlays.iter().any(|o| o.x.contains(&x)) {
                continue;
            }
            let mut changes = 0usize;
            let mut prior = (-1i32, -1i32, -1i32);
            let mut y = overlap.start;
            while y < overlap.end {
                let p = sample_pixel(b, x, y);
                let ay = (y as isize + dy as isize) as usize;
                if p != sample_pixel(a, x, ay) {
                    continue 'column;
                }
                if p != prior && rgb_distance(p, sample_pixel(a, x, y)) > 32 {
                    changes += 1;
                }
                prior = p;
                y += stride_y;
            }
            matched += 1;
            if changes >= 5 {
                lanes |= 1u64 << (i / 2);
            }
        }

        matched >= 64
            && lanes.count_ones() >= 16
            && (lanes & 0x0000_ffff_ffff_0000).count_ones() >= 6
            && ((allow_one_side && lanes.count_ones() >= 24)
                || ((lanes & 255).count_ones() >= 2 && (lanes >> 56).count_ones() >= 2))
    }

    /// Resolve competing column-wise motions (e.g. body scrolling while an embedded card or
    /// split pane moves independently).
    pub fn resolve_motion<F>(
        &self,
        votes: &[LandmarkVotes],
        rows: Range<usize>,
        ignoring_bands: u16,
        has_ink: F,
    ) -> Option<LandmarkLocation>
    where
        F: Fn(i32, u16) -> bool,
    {
        if rows.is_empty() {
            return None;
        }
        let zero = (rows.len() - 1) as i32;
        let mut first = 0i32;
        let mut last = 0i32;
        let mut candidates = 0usize;
        let mut spanning = 0usize;
        let mut dy = 0i32;
        let mut broad = 0usize;
        let mut local = true;

        for (i, v) in votes.iter().enumerate() {
            let step = i as i32 - zero;
            if !v.is_motion(step, rows.len()) {
                continue;
            }
            if first == 0 {
                first = step;
            }
            last = step;
            candidates += 1;
            let overlap_len = rows.len() as i32 - step.abs();
            if v.span() * 3 >= overlap_len * 2 {
                spanning += 1;
                if v.lanes.count_ones() >= 8 {
                    broad += 1;
                    dy = step;
                } else if dy == 0 {
                    dy = step;
                }
            } else if v.lanes.count_ones() >= 8 {
                local = false;
            }
        }

        if candidates < 2 {
            return None;
        }
        let opposed = first < 0 && last > 0;
        local = local && spanning == 1;
        if ignoring_bands == 0
            && broad == 1
            && (local || !opposed)
            && Self::matches_columns(
                &self.previous.image,
                &self.current.image,
                rows.clone(),
                dy,
                &[],
                local,
            )
        {
            return Some(LandmarkLocation::Found(dy));
        }
        if !self.extending || candidates != 2 {
            return None;
        }
        if spanning == 2 && opposed {
            let x = votes[(zero + first) as usize].lanes;
            let y = votes[(zero + last) as usize].lanes;
            if (x & !y).count_ones().min((y & !x).count_ones()) < 4 {
                return None;
            }
            let other = if dy == first { last } else { first };
            let lanes = votes[(zero + other) as usize].lanes;
            if broad == 1 && lanes.count_ones() <= 6 && !has_ink(other, lanes) {
                return None;
            }
            return Some(LandmarkLocation::Ambiguous);
        }
        if spanning != 1 {
            return None;
        }
        let overlap = Self::overlapping_rows(rows, dy);
        let active = !ignoring_bands;
        let active_bits = active.count_ones() as usize;
        let mut count = 0usize;
        let mut run = 0usize;
        let mut longest = 0usize;
        for y in overlap.clone() {
            let old = (y as isize + dy as isize) as usize;
            let m = self.aligned_bands(old, y, active, 12, 10);
            if m.matching * 8 >= active_bits * 7 && m.moving >= 2 {
                count += 1;
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
        if count >= overlap.len() / 10 && longest >= 12 {
            Some(LandmarkLocation::Found(dy))
        } else {
            None
        }
    }

    /// Scan from the top or bottom edge to find how many rows did NOT follow the body
    /// displacement `dy`, stopping once 4 consecutive textured rows agree in both frames.
    pub fn unfollowed_rows(
        &self,
        dy: i32,
        body: Range<usize>,
        mask: u16,
        side_panel_text: bool,
        from_bottom: bool,
    ) -> usize {
        let a = self.a();
        let b = self.b();
        if a.len() != b.len() || dy <= 0 {
            return 0;
        }
        let dy_u = dy as usize;
        let limit = if from_bottom {
            b.len().saturating_sub(body.start)
        } else {
            body.end.min(b.len())
        };
        if limit <= dy_u {
            return 0;
        }
        let max_scan = (limit - dy_u).min(b.len() * 32 / 100);
        let active_count = mask.count_ones() as i32;
        let mut band = 0usize;
        let mut agreeing = 0usize;
        for y in 0..max_scan {
            let row = if from_bottom {
                b.len() - y - dy_u - 1
            } else {
                y
            };
            let rc = &b[row];
            let ra = &a[row + dy_u];
            let same = rc.masked_diff(ra, mask, active_count, true, false) <= 6;
            let tc = if side_panel_text {
                rc.has_texture(mask)
            } else {
                rc.grad >= 3
            };
            let ta = if side_panel_text {
                ra.has_texture(mask)
            } else {
                ra.grad >= 3
            };
            if !tc && !ta {
                if !same {
                    band = y + 1;
                }
            } else if same {
                if tc && ta {
                    agreeing += 1;
                    if agreeing >= 4 {
                        break;
                    }
                }
            } else {
                agreeing = 0;
                band = y + 1;
            }
        }
        band
    }
}

/// Internal coarse-to-fine row-signature scorer used by [`ScrollOverlapVerifier::distinct_row_displacement`].
struct RowSearch<'a> {
    anchor: &'a ScrollFrameDigest,
    curr: &'a ScrollFrameDigest,
    rows: Range<usize>,
    active: u16,
    side_panel_text: bool,
}

impl<'a> RowSearch<'a> {
    fn new(
        anchor: &'a ScrollFrameDigest,
        curr: &'a ScrollFrameDigest,
        mask: &ScrollStaticMask,
    ) -> Option<Self> {
        let h = curr.rows.len().min(anchor.rows.len());
        let margins = ScrollFrameDigest::refine_static_margins(
            ScrollFrameDigest::detect_static_margins(&anchor.rows, &curr.rows, h),
            anchor,
            curr,
            h,
        );
        let top = (h * 32 / 100).min(mask.top.max(margins.match_top));
        let bottom = h.saturating_sub((h * 32 / 100).min(mask.bottom.max(margins.match_bottom)));
        if bottom <= top || bottom - top < 32 {
            return None;
        }
        let rows = top..bottom;
        let detected =
            ScrollFrameDigest::detect_active_bands(&anchor.rows, &curr.rows, top, bottom).mask;
        let kept = detected & !mask.ignored_bands();
        let active = if kept == 0 { detected } else { kept };

        let mut static_textured = 0usize;
        if active != u16::MAX {
            let inactive = !active;
            for y in rows.clone() {
                if anchor.rows[y].has_texture(inactive) || curr.rows[y].has_texture(inactive) {
                    static_textured += 1;
                }
            }
        }
        let side_panel_text = static_textured * 25 >= rows.len();

        Some(Self {
            anchor,
            curr,
            rows,
            active,
            side_panel_text,
        })
    }

    #[inline]
    fn textured(&self, r: &ScrollRowSig) -> bool {
        if self.side_panel_text {
            r.has_texture(self.active)
        } else {
            r.grad >= 3
        }
    }

    fn score(&self, dy: i32, row_step: usize) -> f64 {
        let overlap = ScrollOverlapVerifier::overlapping_rows(self.rows.clone(), dy);
        let count = self.active.count_ones() as i32;
        let mut sum = 0.0f64;
        let mut weight = 0.0f64;
        let mut ink = 0usize;
        let mut y = overlap.start;
        while y < overlap.end {
            let old_y = (y as isize + dy as isize) as usize;
            let a = &self.anchor.rows[old_y];
            let b = &self.curr.rows[y];
            let diff = a.masked_diff(b, self.active, count, true, !self.side_panel_text);
            let has_ink = self.textured(a) || self.textured(b);
            let w = if has_ink { 4.0 } else { 0.18 };
            if has_ink {
                ink += 1;
            }
            sum += diff as f64 * w;
            weight += w;
            y += row_step;
        }
        let min_ink = if row_step >= 3 { 2 } else { 3 };
        if ink < min_ink {
            return f64::INFINITY;
        }
        (sum / weight) * (1.0 + dy.unsigned_abs() as f64 / (self.rows.len() * 10) as f64)
    }
}
