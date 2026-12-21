//! Write-edge colored stroke motion verification: corrects phase offsets when broad body
//! ink disagrees with a localized candidate, detects sticky-on-scroll panels, tracks weak
//! per-edge conflict tiles without retaining pixel buffers, and verifies remote writes.
//!
//! Ported from `ScrollMotionEvidence.swift`.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Weak};

use super::floating_overlays::ScrollFloatingOverlays;
use super::frame_digest::{ScrollFrameDigest, rgb_distance, sample_pixel, sample_pixel_i32};
use super::image::{RgbaFrame, ScrollPixelRect};
use super::overlap_verifier::ScrollOverlapVerifier;
use super::static_mask::ScrollStaticMask;

#[derive(Debug, Clone)]
struct Conflict {
    edge: Weak<RgbaFrame>,
    cells: u64,
    stuck: Option<(usize, usize)>,
}

impl Conflict {
    fn matches_frame(&self, frame: &Arc<RgbaFrame>) -> bool {
        self.edge.strong_count() > 0 && std::ptr::eq(self.edge.as_ptr(), Arc::as_ptr(frame))
    }
}

#[derive(Debug, Clone, Copy)]
struct Stroke {
    top: (i32, i32, i32),
    middle: (i32, i32, i32),
    bottom: (i32, i32, i32),
}

impl Stroke {
    const REACH: usize = 3;

    #[inline]
    fn sample(frame: &RgbaFrame, x: usize, y: usize) -> Self {
        let xi = x as i32;
        let yi = y as i32;
        let r = Self::REACH as i32;
        Self {
            top: sample_pixel_i32(frame, xi, yi - r),
            middle: sample_pixel_i32(frame, xi, yi),
            bottom: sample_pixel_i32(frame, xi, yi + r),
        }
    }

    #[inline]
    fn textured(&self) -> bool {
        rgb_distance(self.top, self.middle).max(rgb_distance(self.middle, self.bottom)) >= 35
    }

    #[inline]
    fn matches(&self, frame: &RgbaFrame, x: usize, y: usize) -> bool {
        let xi = x as i32;
        let yi = y as i32;
        let r = Self::REACH as i32;
        rgb_distance(self.middle, sample_pixel_i32(frame, xi, yi)) <= 12
            && rgb_distance(self.top, sample_pixel_i32(frame, xi, yi - r)) <= 12
            && rgb_distance(self.bottom, sample_pixel_i32(frame, xi, yi + r)) <= 12
    }
}

#[derive(Debug, Clone, Copy)]
struct TileCoverage {
    tiles: usize,
    samples: usize,
    rows: u64,
    columns: u64,
}

impl TileCoverage {
    fn from_counts(hits: &[usize; 64], totals: &[usize; 64], competing: Option<&[usize; 64]>) -> Self {
        let mut tiles = 0usize;
        let mut samples = 0usize;
        let mut rows = 0u64;
        let mut columns = 0u64;
        for i in 0..64 {
            let rival = competing.map(|c| c[i]).unwrap_or(0);
            if hits[i] >= 3 && hits[i] * 2 >= totals[i] && hits[i] >= 3 * rival {
                tiles += 1;
                samples += hits[i];
                rows |= 1u64 << (i / 8);
                columns |= 1u64 << (i % 8);
            }
        }
        Self {
            tiles,
            samples,
            rows,
            columns,
        }
    }

    #[inline]
    fn broad(&self) -> bool {
        self.tiles >= 5
            && self.samples >= 24
            && self.rows.count_ones() >= 2
            && self.columns.count_ones() >= 4
    }

    fn flanks(&self, other: &Self) -> bool {
        let extends_both = |outer: u64, inner: u64| -> bool {
            outer.trailing_zeros() < inner.trailing_zeros()
                && outer.leading_zeros() < inner.leading_zeros()
        };
        self.broad()
            && (((self.rows & other.rows) != 0 && extends_both(self.columns, other.columns))
                || ((self.columns & other.columns) != 0 && extends_both(self.rows, other.rows)))
    }

    #[inline]
    fn spans_body_width(&self) -> bool {
        self.columns.count_ones() >= 6 && (self.columns & 0b1000_0001) != 0
    }

    #[inline]
    fn separated(&self) -> bool {
        let has_gap = |mask: u64| -> bool {
            mask != 0 && mask.count_ones() < u64::BITS - mask.leading_zeros() - mask.trailing_zeros()
        };
        has_gap(self.rows) || has_gap(self.columns)
    }
}

#[derive(Debug, Clone, Copy)]
struct Miss {
    column: usize,
    y: usize,
    tile: usize,
    stroke: Stroke,
}

/// Stateful per-edge conflict tracker and write-edge displacement verifier.
/// Holds only weak references (`Weak<RgbaFrame>`) to conflict frames so no pixel buffers leak.
#[derive(Debug, Clone, Default)]
pub struct ScrollMotionEvidence {
    upper_conflicts: Vec<Conflict>,
    lower_conflicts: Vec<Conflict>,
}

impl ScrollMotionEvidence {
    pub fn new() -> Self {
        Self::default()
    }

    fn remember(
        &mut self,
        cells: u64,
        on_frame: &Arc<RgbaFrame>,
        keeping_edge: &Arc<RgbaFrame>,
        down: bool,
        stuck: Option<(usize, usize)>,
    ) {
        let list = if down {
            &mut self.lower_conflicts
        } else {
            &mut self.upper_conflicts
        };
        list.retain(|c| c.matches_frame(keeping_edge) && !c.matches_frame(on_frame));
        list.push(Conflict {
            edge: Arc::downgrade(on_frame),
            cells,
            stuck,
        });
    }

    pub fn has_conflict(&self, frame: &Arc<RgbaFrame>, down: bool) -> bool {
        let list = if down {
            &self.lower_conflicts
        } else {
            &self.upper_conflicts
        };
        list.iter().any(|c| c.matches_frame(frame))
    }

    /// High-level digest wrapper automatically wiring `ScrollFloatingOverlays::detect` and
    /// `ScrollOverlapVerifier::distinct_row_displacement` as recheck/fallback hooks.
    pub fn checked_displacement_digest(
        &mut self,
        edge: &ScrollFrameDigest,
        next: &ScrollFrameDigest,
        dy: i32,
        mask: &ScrollStaticMask,
        support_row: Option<usize>,
    ) -> Option<i32> {
        let h = edge.height();
        let w = edge.width();
        let rows_end = h.saturating_sub(mask.bottom);
        let rows = mask.top.min(rows_end)..rows_end;
        let columns = mask.columns(w);
        let recheck = |shift: i32| -> Vec<ScrollPixelRect> {
            let (a, b) = if shift > 0 { (edge, next) } else { (next, edge) };
            ScrollFloatingOverlays::detect(
                a,
                b,
                shift.abs(),
                rows.clone(),
                columns.clone(),
                false,
            )
        };
        let fallback = || ScrollOverlapVerifier::distinct_row_displacement(edge, next, mask, dy);
        self.checked_displacement(
            &edge.image,
            &next.image,
            dy,
            rows.clone(),
            columns.clone(),
            &mask.overlays,
            support_row,
            Some(&recheck),
            Some(&fallback),
        )
    }

    /// Verify a remote write across a large gap after losing overlap, preventing single
    /// monochromatic entrance headings from masquerading as full-page motion.
    pub fn permits_remote_write(
        edge: &RgbaFrame,
        next: &RgbaFrame,
        dy: i32,
        rows: Range<usize>,
        columns: Range<usize>,
        overlays: &[ScrollPixelRect],
    ) -> bool {
        let w = edge.width;
        let h = edge.height;
        if next.width != w
            || next.height != h
            || dy == 0
            || dy <= -(h as i32)
            || dy >= h as i32
        {
            return false;
        }
        let body = clamp_range(rows, &(0..h));
        let step = dy.unsigned_abs() as usize;
        let reach = Stroke::REACH;
        let xs_bound = 0..w.saturating_sub(ScrollFrameDigest::scroller_zone_width(w));
        let xs = clamp_range(columns, &xs_bound);
        let low = body.start + reach;
        let Some(overlap) = body.len().checked_sub(2 * reach + step) else {
            return false;
        };
        if xs.len() < 8 || overlap < 8 {
            return false;
        }
        let (earlier, later) = if dy > 0 { (edge, next) } else { (next, edge) };
        let centers = ScrollFrameDigest::sample_centers(xs.clone(), 64.min(xs.len()));
        let stride_y = 1.max(overlap.div_ceil(96));
        let mut totals = [0usize; 64];
        let mut hits = [0usize; 64];
        let mut color_votes: HashMap<i32, usize> = HashMap::new();
        let mut matched = 0usize;
        let mut occupied_columns = 0u64;
        let mut occupied_rows = 0u64;

        let color_key = |rgb: (i32, i32, i32)| ((rgb.0 >> 1) << 14) | ((rgb.1 >> 1) << 7) | (rgb.2 >> 1);

        for (col, &x) in centers.iter().enumerate() {
            let column = 8 * col / centers.len();
            let hidden: Vec<Range<usize>> = overlays
                .iter()
                .filter_map(|rect| {
                    if !rect.x.contains(&x) || rect.y.is_empty() {
                        return None;
                    }
                    Some(rect.y.start.saturating_sub(reach)..(rect.y.end + reach))
                })
                .collect();
            let mut y = low + col % stride_y;
            while y < low + overlap {
                let source = y + step;
                let row = 8 * (y - low) / overlap;
                let masked = hidden.iter().any(|r| r.contains(&y) || r.contains(&source));
                let stroke = Stroke::sample(later, x, y);
                if masked || stroke.textured() || Stroke::sample(earlier, x, source).textured() {
                    occupied_columns |= 1u64 << column;
                    occupied_rows |= 1u64 << row;
                }
                if !masked && stroke.textured() && !stroke.matches(earlier, x, y) {
                    let cell = 8 * row + column;
                    totals[cell] += 1;
                    if stroke.matches(earlier, x, source) && !stroke.matches(later, x, source) {
                        hits[cell] += 1;
                        matched += 1;
                        let a = color_key(stroke.top);
                        let b = color_key(stroke.middle);
                        let c = color_key(stroke.bottom);
                        *color_votes.entry(a).or_insert(0) += 1;
                        if b != a {
                            *color_votes.entry(b).or_insert(0) += 1;
                        }
                        if c != a && c != b {
                            *color_votes.entry(c).or_insert(0) += 1;
                        }
                    }
                }
                y += stride_y;
            }
        }

        let cover = TileCoverage::from_counts(&hits, &totals, None);
        if cover.samples < 24 || cover.tiles < 2 {
            return false;
        }
        if color_votes.values().copied().max().unwrap_or(0) * 3 < matched * 2 {
            return true;
        }
        let separated = |supported: u64, gap: usize, occupied: u64| -> bool {
            if gap > 6 {
                return false;
            }
            for first in 1..(8 - gap) {
                let empty = ((1u64 << gap) - 1) << first;
                if (occupied & empty) == 0
                    && (supported & ((1u64 << first) - 1)) != 0
                    && (supported >> (first + gap)) != 0
                {
                    return true;
                }
            }
            false
        };
        let row_gap = body.len().div_ceil(overlap);
        if separated(cover.rows, row_gap, occupied_rows)
            || separated(cover.columns, 2, occupied_columns)
        {
            return true;
        }
        let between = (u64::BITS as i32
            - cover.rows.leading_zeros() as i32
            - cover.rows.trailing_zeros() as i32
            - 2)
        .max(0) as usize;
        if cover.spans_body_width()
            && cover.rows.count_ones() >= 4
            && between * overlap >= 2 * body.len()
        {
            return true;
        }
        if !overlays.is_empty() || (occupied_columns & 255).count_ones() > 4 || overlap < 24 {
            return false;
        }
        Self::confirms_background(
            earlier,
            later,
            step,
            body,
            xs,
            low..(low + overlap),
            occupied_columns,
        )
    }

    fn confirms_background(
        earlier: &RgbaFrame,
        later: &RgbaFrame,
        step: usize,
        body: Range<usize>,
        columns: Range<usize>,
        overlap: Range<usize>,
        occupied: u64,
    ) -> bool {
        let ys = ScrollFrameDigest::sample_centers(overlap.clone(), 48.min(overlap.len()));
        for x in ScrollFrameDigest::sample_centers(columns.clone(), 64.min(columns.len())) {
            for &y in &ys {
                if sample_pixel(earlier, x, y + step) != sample_pixel(later, x, y) {
                    return false;
                }
            }
        }
        let offsets: Vec<usize> = ys.iter().map(|&y| y - ys[0]).collect();
        let max_off = *offsets.last().unwrap_or(&0);
        let start = ys[0] - body.start;
        let packed = |p: (i32, i32, i32)| (p.0 << 16) | (p.1 << 8) | p.2;
        let column = |image: &RgbaFrame, x: usize| -> Vec<i32> {
            body.clone().map(|y| packed(sample_pixel(image, x, y))).collect()
        };
        let is_unique = |values: &[i32], expected: usize, pattern: &[i32]| -> bool {
            let margin = 3.max(pattern.len() / 8);
            if values.len() <= max_off {
                return false;
            }
            for pos in 0..(values.len() - max_off) {
                if pos == expected {
                    continue;
                }
                let mut different = 0usize;
                for (i, &off) in offsets.iter().enumerate() {
                    if values[pos + off] != pattern[i] {
                        different += 1;
                        if different >= margin {
                            break;
                        }
                    }
                }
                if different < margin {
                    return false;
                }
            }
            true
        };

        let mut witnesses = 0u8;
        for (lane, x) in ScrollFrameDigest::sample_centers(columns, 8)
            .into_iter()
            .enumerate()
        {
            if (occupied & (1u64 << lane)) != 0 {
                continue;
            }
            let first = sample_pixel(later, x, ys[0]);
            let colors: Vec<(i32, i32, i32)> = ys.iter().map(|&y| sample_pixel(later, x, y)).collect();
            if !colors.iter().all(|&c| rgb_distance(c, first) <= 24) {
                continue;
            }
            let pattern: Vec<i32> = colors.into_iter().map(packed).collect();
            let changes = pattern.windows(2).filter(|w| w[0] != w[1]).count();
            if changes < pattern.len() / 4 {
                continue;
            }
            let a = column(earlier, x);
            if !offsets
                .iter()
                .enumerate()
                .all(|(i, &off)| start + step + off < a.len() && a[start + step + off] == pattern[i])
                || !is_unique(&a, start + step, &pattern)
            {
                continue;
            }
            let b = column(later, x);
            if !is_unique(&b, start, &pattern) {
                continue;
            }
            witnesses |= 1u8 << lane;
            if witnesses.count_ones() >= 4 && lane - witnesses.trailing_zeros() as usize >= 4 {
                return true;
            }
        }
        false
    }

    fn confirms_distant_shift(
        earlier: &RgbaFrame,
        later: &RgbaFrame,
        proposed: usize,
        alternative: usize,
        rows: Range<usize>,
        centers: &[usize],
        blocked: &[Vec<Range<usize>>],
    ) -> bool {
        let Some(shared) = rows.len().checked_sub(proposed.max(alternative)) else {
            return false;
        };
        if shared < 24 {
            return false;
        }
        let mut tested = 0usize;
        let mut matched = 0usize;
        let mut outside = 0usize;
        let mut stationary = 0usize;
        let mut row_bits = 0u8;
        let mut column_bits = 0u8;
        for row in 0..32 {
            let y = rows.start + (2 * row + 1) * shared / 64;
            for (i, &x) in centers.iter().enumerate() {
                let exposed = !blocked[i]
                    .iter()
                    .any(|r| r.contains(&y) || r.contains(&(y + alternative)));
                if exposed {
                    let stroke = Stroke::sample(later, x, y);
                    if stroke.textured()
                        && stroke.matches(earlier, x, y)
                        && !stroke.matches(earlier, x, y + alternative)
                    {
                        stationary += 1;
                    }
                }
                let old = sample_pixel(earlier, x, y + proposed);
                let alt = sample_pixel(earlier, x, y + alternative);
                if rgb_distance(old, alt) <= 24 {
                    continue;
                }
                let current = sample_pixel(later, x, y);
                if rgb_distance(current, sample_pixel(earlier, x, y)) <= 12
                    || rgb_distance(alt, sample_pixel(later, x, y + alternative)) <= 12
                {
                    continue;
                }
                tested += 1;
                if rgb_distance(current, alt) <= 3 {
                    if exposed {
                        outside += 1;
                    }
                    matched += 1;
                    row_bits |= 1u8 << (row / 4);
                    column_bits |= 1u8 << (8 * i / centers.len());
                }
            }
        }
        outside >= 32
            && stationary * 4 <= outside
            && matched >= 64
            && matched * 100 >= tested * 97
            && row_bits.count_ones() >= 4
            && column_bits.count_ones() >= 6
    }

    /// Core write-edge motion check operating directly on `Arc<RgbaFrame>` pairs.
    #[allow(clippy::too_many_arguments)]
    pub fn checked_displacement(
        &mut self,
        edge: &Arc<RgbaFrame>,
        next: &Arc<RgbaFrame>,
        dy: i32,
        rows: Range<usize>,
        columns: Range<usize>,
        overlays: &[ScrollPixelRect],
        support_row: Option<usize>,
        recheck_occlusion: Option<&dyn Fn(i32) -> Vec<ScrollPixelRect>>,
        fallback: Option<&dyn Fn() -> Option<i32>>,
    ) -> Option<i32> {
        let w = edge.width;
        let h = edge.height;
        if next.width != w || next.height != h || dy == 0 || dy <= -(h as i32) || dy >= h as i32 {
            return None;
        }
        let down = dy > 0;
        let step = dy.unsigned_abs() as usize;
        let conflict = (if down {
            &self.lower_conflicts
        } else {
            &self.upper_conflicts
        })
        .iter()
        .find(|c| c.matches_frame(edge))
        .cloned();
        let disputed = conflict.as_ref().map(|c| c.cells);

        let (earlier, later) = if down {
            (edge.as_ref(), next.as_ref())
        } else {
            (next.as_ref(), edge.as_ref())
        };
        let xs_bound = 0..w.saturating_sub(ScrollFrameDigest::scroller_zone_width(w));
        let xs = clamp_range(columns.clone(), &xs_bound);
        let body = clamp_range(rows, &(0..h));
        let low = body.start + Stroke::REACH;
        let high = body.end.saturating_sub(Stroke::REACH);
        let overlap = high.saturating_sub(step + low);
        if xs.len() < 10 || overlap < 10 {
            return if disputed.is_none() { Some(dy) } else { None };
        }

        let nx = 80.min(xs.len());
        let stride_y = 1.max(overlap / 160);
        let centers = ScrollFrameDigest::sample_centers(xs, nx);
        let blocked_rows = |rects: &[ScrollPixelRect]| -> Vec<Vec<Range<usize>>> {
            centers
                .iter()
                .map(|&x| {
                    rects
                        .iter()
                        .filter_map(|rect| {
                            if !rect.x.contains(&x) {
                                return None;
                            }
                            let ys = clamp_range(rect.y.clone(), &(0..h));
                            if ys.is_empty() {
                                None
                            } else {
                                Some(ys.start.saturating_sub(Stroke::REACH)..(ys.end + Stroke::REACH))
                            }
                        })
                        .collect()
                })
                .collect()
        };
        let blocked = blocked_rows(overlays);
        let visible = |col: usize, y: usize| -> bool { !blocked[col].iter().any(|r| r.contains(&y)) };
        let edge_cell = |x: usize, y: usize, shift: usize| -> usize {
            let ey = if down { y + shift } else { y };
            ((ey * 8 / h).min(7)) * 8 + (x * 8 / w).min(7)
        };
        let independent = |outside: usize, matches: usize| -> bool {
            disputed.is_none() || (outside >= 5 && outside * 10 >= matches)
        };

        let mut totals = [0usize; 64];
        let mut aligned = [0usize; 64];
        let mut edge_matches = [0usize; 64];
        let mut edge_totals = [0usize; 64];
        let mut misses: Vec<Miss> = Vec::new();
        let mut matched = 0usize;
        let mut outside = 0usize;

        for (col, &x) in centers.iter().enumerate() {
            let mut y = low + (col * 7) % stride_y;
            while y < low + overlap {
                let stroke = Stroke::sample(later, x, y);
                if stroke.textured()
                    && !stroke.matches(earlier, x, y)
                    && visible(col, y)
                    && visible(col, y + step)
                {
                    let tile = ((y - low) * 8 / overlap) * 8 + col * 8 / nx;
                    let cell = edge_cell(x, y, step);
                    totals[tile] += 1;
                    edge_totals[cell] += 1;
                    if stroke.matches(earlier, x, y + step) {
                        aligned[tile] += 1;
                        matched += 1;
                        edge_matches[cell] += 1;
                        if let Some(disp) = disputed
                            && (disp & (1u64 << cell)) == 0
                        {
                            outside += 1;
                        }
                    } else {
                        misses.push(Miss {
                            column: col,
                            y,
                            tile,
                            stroke,
                        });
                    }
                }
                y += stride_y;
            }
        }

        let outside_conflict = support_row.is_some_and(|y| {
            let cell = edge_cell(0, y, step);
            cell < 64 && ((disputed.unwrap_or(0) >> cell) & 255) == 0
        });
        let original = if independent(outside, matched) || outside_conflict {
            Some(dy)
        } else {
            None
        };

        if original.is_none()
            && let Some((stuck_step, stuck_rival)) = conflict.as_ref().and_then(|c| c.stuck)
            && step >= stuck_step + 16
            && TileCoverage::from_counts(&aligned, &totals, None).broad()
        {
            let mut hits = [0usize; 64];
            let mut held = 0usize;
            for p in &misses {
                let y = p.y + stuck_rival;
                if y >= low
                    && y < high
                    && visible(p.column, y)
                    && p.stroke.matches(earlier, centers[p.column], y)
                {
                    hits[p.tile] += 1;
                    held += 1;
                }
            }
            if 2 * held >= misses.len() && TileCoverage::from_counts(&hits, &totals, None).broad() {
                return Some(dy);
            }
        }

        let can_recheck = !overlays.is_empty() && recheck_occlusion.is_some();
        let obscured = can_recheck && matched == 0 && misses.is_empty();
        let weak = misses.len() >= 48 && matched * if can_recheck { 2 } else { 4 } < misses.len();
        if disputed.is_none()
            && (obscured || weak)
            && let Some(other) = fallback.and_then(|f| f())
            && other.signum() == dy.signum()
            && other > -(h as i32)
            && other < h as i32
            && (other - dy).abs() > 32
        {
            let rechecked = recheck_occlusion.map(|f| blocked_rows(&f(other)));
            let excluded = rechecked.as_deref().unwrap_or(&blocked);
            if Self::confirms_distant_shift(
                earlier,
                later,
                step,
                other.unsigned_abs() as usize,
                low..high,
                &centers,
                excluded,
            ) {
                return Some(other);
            }
            if obscured {
                return None;
            }
        }

        let mut unaligned = totals;
        for i in 0..64 {
            unaligned[i] = unaligned[i].saturating_sub(aligned[i]);
        }
        if !TileCoverage::from_counts(&unaligned, &totals, Some(&aligned)).broad() {
            return original;
        }

        let confirmed_y = |p: &Miss, x: usize, shift: usize| -> Option<usize> {
            let y = p.y + shift;
            if y >= low && y < high && visible(p.column, y) && p.stroke.matches(earlier, x, y) {
                Some(y)
            } else {
                None
            }
        };

        let radius = 32.min(overlap / 3);
        let original_coverage = TileCoverage::from_counts(&aligned, &totals, None);
        let mut best_step = step;
        let mut best = 0usize;
        let mut runner_up = 0usize;
        let mut best_outside = 0usize;
        let mut best_coverage: Option<TileCoverage> = None;

        for trial in 1.max(step.saturating_sub(radius))..=(step + radius) {
            if trial == step {
                continue;
            }
            let mut hits = [0usize; 64];
            let mut gained = 0usize;
            let mut gained_outside = 0usize;
            for p in &misses {
                let x = centers[p.column];
                if confirmed_y(p, x, trial).is_none() {
                    continue;
                }
                hits[p.tile] += 1;
                gained += 1;
                if let Some(disp) = disputed
                    && (disp & (1u64 << edge_cell(x, p.y, trial))) == 0
                {
                    gained_outside += 1;
                }
            }
            if gained > best {
                runner_up = best;
                best = gained;
                best_step = trial;
                best_outside = gained_outside;
                best_coverage = Some(TileCoverage::from_counts(&hits, &totals, Some(&aligned)));
            } else {
                runner_up = runner_up.max(gained);
            }
        }

        let Some(rival) = best_coverage.filter(|r| r.broad()) else {
            if matched == 0 && misses.len() >= 24 {
                let mut incompatible_ink = 0usize;
                for p in &misses {
                    let x = centers[p.column];
                    let ay = p.y + step;
                    if rgb_distance(
                        p.stroke.top,
                        sample_pixel_i32(earlier, x as i32, ay as i32 - Stroke::REACH as i32),
                    ) <= 6
                        && rgb_distance(
                            p.stroke.bottom,
                            sample_pixel_i32(earlier, x as i32, ay as i32 + Stroke::REACH as i32),
                        ) <= 6
                        && rgb_distance(p.stroke.middle, sample_pixel(earlier, x, ay)) > 48
                    {
                        incompatible_ink += 1;
                        if incompatible_ink >= 16 {
                            return None;
                        }
                    }
                }
            }
            return original;
        };

        if rival.spans_body_width()
            && !original_coverage.broad()
            && best >= 2 * matched
            && 2 * best >= matched + misses.len()
            && 3 * best >= 4 * runner_up
        {
            return if independent(best_outside, best) {
                Some(if down {
                    best_step as i32
                } else {
                    -(best_step as i32)
                })
            } else {
                None
            };
        }

        if best * 5 < matched || best * 4 < runner_up * 5 {
            return original;
        }

        let separate_strip = support_row.is_some_and(|y| {
            let row = (y.saturating_sub(low)) * 8 / overlap;
            matched >= 12 && (rival.rows & (1u64 << row.min(7))) == 0
        });
        if original_coverage.flanks(&rival)
            || (!rival.separated() && (original_coverage.separated() || separate_strip))
            || (!rival.spans_body_width()
                && original_coverage.broad()
                && columns == (0..w)
                && ScrollOverlapVerifier::matches_columns(edge, next, body, dy, overlays, false))
        {
            if original.is_some() {
                let mut local_hits = [0usize; 64];
                for p in &misses {
                    if (rival.rows & (1u64 << (p.tile / 8))) == 0 {
                        continue;
                    }
                    let x = centers[p.column];
                    let Some(y) = confirmed_y(p, x, best_step) else {
                        continue;
                    };
                    let next_y = if down { p.y } else { y };
                    let idx = ((next_y * 8 / h).min(7)) * 8 + (x * 8 / w).min(7);
                    local_hits[idx] += 1;
                }
                let mut cells = 0u64;
                for (i, &count) in local_hits.iter().enumerate() {
                    if count >= 2 {
                        cells |= 1u64 << i;
                    }
                }
                self.remember(cells, next, edge, down, None);
            }
            return original;
        }

        let mut cells = disputed.unwrap_or(0);
        for i in 0..64 {
            if edge_matches[i] >= 2 && edge_matches[i] * 2 >= edge_totals[i] {
                cells |= 1u64 << i;
            }
        }
        let held = conflict
            .as_ref()
            .and_then(|c| c.stuck)
            .and_then(|(s, r)| (r == best_step).then_some(s.min(step)))
            .unwrap_or(step);
        let stuck = (best_step < step).then_some((held, best_step));
        self.remember(cells, edge, edge, down, stuck);
        None
    }
}

#[inline]
fn clamp_range(r: Range<usize>, bounds: &Range<usize>) -> Range<usize> {
    let start = r.start.clamp(bounds.start, bounds.end);
    let end = r.end.clamp(start, bounds.end);
    start..end
}
