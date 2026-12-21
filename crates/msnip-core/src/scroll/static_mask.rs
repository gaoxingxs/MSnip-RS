//! Static mask tracking fixed top/bottom bars, side-panel exclusions, floating overlays,
//! moving-band estimation, animation-lane detection, and context-band masking.
//!
//! Ported from `ScrollStaticMask.swift`.

use std::ops::Range;

use super::floating_overlays::ScrollFloatingOverlays;
use super::frame_digest::{ScrollFrameDigest, ScrollRowSig, rgb_distance, sample_pixel};
use super::image::ScrollPixelRect;
use super::side_panels::ScrollSidePanels;

/// Viewport-coordinate mask excluding sticky headers/footers, side panels, right-edge scrollers,
/// and floating overlays from body displacement evidence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrollStaticMask {
    pub top: usize,
    pub bottom: usize,
    /// Confirmed fixed side-panel state.
    pub panels: ScrollSidePanels,
    /// Detected floating overlay rectangles in viewport coordinates.
    pub overlays: Vec<ScrollPixelRect>,
}

impl ScrollStaticMask {
    /// Horizontal bands ignored due to confirmed fixed side panels.
    #[inline]
    pub fn ignored_bands(&self) -> u16 {
        self.panels.ignored_bands()
    }

    /// Update confirmed fixed side-panel columns and ignored band mask.
    pub fn set_panels(&mut self, columns: Option<Range<usize>>, ignored_bands: u16) {
        self.panels.set_confirmed(columns, ignored_bands);
    }

    /// Body column range excluding confirmed side panels (still includes right-edge scroller zone).
    pub fn columns(&self, width: usize) -> Range<usize> {
        self.panels.columns().cloned().unwrap_or(0..width)
    }

    /// Strict body column range excluding both fixed side panels and the right-edge scroller zone.
    pub fn verification_columns(&self, width: usize) -> Range<usize> {
        let end = width.saturating_sub(ScrollFrameDigest::scroller_zone_width(width));
        let cols = self.columns(width);
        let lo = cols.start.min(end);
        let hi = cols.end.min(end).max(lo);
        lo..hi
    }

    /// Locate a fixed horizontal separator line spanning the top of the body (e.g., bottom edge
    /// of a translucent header bar) where pixels stay fixed in place yet disagree at `+dy`.
    pub fn fixed_separator_bottom(
        &self,
        anchor: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        body: Range<usize>,
    ) -> usize {
        let w = current.width();
        let h = current.height();
        let sample_count = 32usize;
        if dy <= 0 || w < sample_count {
            return body.start;
        }
        let dy_u = dy as usize;
        let end = (h / 5).min(body.end.saturating_sub(dy_u));
        if end <= body.start + 1 {
            return body.start;
        }
        let columns = self.verification_columns(w);
        if columns.len() < sample_count {
            return body.start;
        }
        let xs = ScrollFrameDigest::sample_centers(columns, sample_count);

        let fixed_edge = |x: usize, y: usize| -> bool {
            let p = sample_pixel(&current.image, x, y);
            let q = sample_pixel(&current.image, x, y + 1);
            if rgb_distance(p, q) <= 40 {
                return false;
            }
            let matches = |row: usize| -> bool {
                rgb_distance(p, sample_pixel(&anchor.image, x, row)) <= 24
                    && rgb_distance(q, sample_pixel(&anchor.image, x, row + 1)) <= 24
            };
            matches(y) && !matches(y + dy_u)
        };

        for y in (body.start..=(end - 2)).rev() {
            let mut misses = 0;
            for &x in &xs {
                if !fixed_edge(x, y) {
                    misses += 1;
                    if misses > sample_count / 4 {
                        break;
                    }
                }
            }
            if misses <= sample_count / 4 {
                return y + 1;
            }
        }
        body.start
    }

    /// Confirm the height of a late-appearing bottom sticky bar (including contiguous shadow
    /// steps above its hard border) across all 4 horizontal quarters.
    pub fn confirmed_footer_height(
        upper: &ScrollFrameDigest,
        lower: &ScrollFrameDigest,
        dy: i32,
        sticky_bottom: usize,
        sticky_top: usize,
    ) -> usize {
        let height = upper.height();
        let width = upper.width();
        let span = width.saturating_sub(ScrollFrameDigest::scroller_zone_width(width));
        if sticky_bottom == 0 || dy <= 0 || span < 32 {
            return 0;
        }
        let dy_u = dy as usize;
        let columns = ScrollFrameDigest::sample_centers(0..span, 32);
        let first = (sticky_top + dy_u + 1).max(height.saturating_sub(sticky_bottom + 2));
        if first >= height {
            return 0;
        }

        let fixed_step = |y: usize, contrast: i32| -> bool {
            if y <= sticky_top + dy_u {
                return false;
            }
            let mut votes = 0;
            for quarter in 0..4 {
                let mut hits = 0;
                for &x in &columns[(quarter * 8)..(quarter * 8 + 8)] {
                    let p = sample_pixel(&upper.image, x, y);
                    let q = sample_pixel(&upper.image, x, y - 1);
                    if rgb_distance(p, q) >= contrast
                        && p == sample_pixel(&lower.image, x, y)
                        && q == sample_pixel(&lower.image, x, y - 1)
                        && rgb_distance(p, sample_pixel(&lower.image, x, y - dy_u)) >= contrast
                    {
                        hits += 1;
                    }
                }
                if hits < 2 {
                    return false;
                }
                votes += hits;
            }
            votes >= 16
        };

        let end = height.min(height.saturating_sub(sticky_bottom) + 5);
        if first >= end {
            return 0;
        }
        let Some(mut edge) = (first..end).find(|&y| fixed_step(y, 40)) else {
            return 0;
        };
        while edge > 1 && fixed_step(edge - 1, 1) {
            edge -= 1;
        }
        height - edge
    }

    /// Bitmask of the 16 horizontal digest bands whose 64 sample points fall inside `columns`.
    pub fn sampled_bands(width: usize, columns: Range<usize>) -> u16 {
        if columns.is_empty() || width == 0 {
            return 0;
        }
        let x0 = 4.min(width / 16);
        let span = 16.max(
            width
                .saturating_sub(ScrollFrameDigest::scroller_zone_width(width))
                .saturating_sub(x0),
        );
        let mut mask: u16 = 0;
        for i in 0..64 {
            let x = (width - 1).min(x0 + span * (2 * i + 1) / 128);
            if columns.contains(&x) {
                mask |= 1u16 << (i / 4);
            }
        }
        mask
    }

    /// Identify horizontal bands that are NOT stationary textured columns over `rows`.
    pub fn moving_bands(a: &[ScrollRowSig], b: &[ScrollRowSig], rows: Range<usize>) -> u16 {
        let end = rows.end.min(a.len()).min(b.len());
        let start = rows.start.min(end);
        let mut mask = u16::MAX;
        for i in 0..16 {
            let mut textured = 0usize;
            let mut changing = 0usize;
            for y in start..end {
                let prev = start.max(y.saturating_sub(1));
                let has_tex = a[y].energy[i] >= 8
                    || b[y].energy[i] >= 8
                    || (a[y].bands[i] as i32 - a[prev].bands[i] as i32).abs() > 12;
                if !has_tex {
                    continue;
                }
                textured += 1;
                if (a[y].bands[i] as i32 - b[y].bands[i] as i32).abs()
                    + (a[y].chroma[i] as i32 - b[y].chroma[i] as i32).abs()
                    > 12
                {
                    changing += 1;
                }
            }
            if textured >= 8 && changing * 12 < textured {
                mask &= !(1u16 << i);
            }
        }
        mask
    }

    /// Detect localized self-playing embedded animation lanes surrounded laterally and
    /// vertically by stationary body ink.
    pub fn animation_lanes(&self, a: &ScrollFrameDigest, b: &ScrollFrameDigest, dy: i32) -> u16 {
        let h = a.rows.len().min(b.rows.len());
        let margin = h / 10;
        let start = self.top.max(margin);
        let end = h.saturating_sub(self.bottom).min(h - margin);
        if end <= start || end - start < 60 || (dy.unsigned_abs() as usize) >= (end - start) / 2 {
            return 0;
        }
        let buckets = 12usize;
        let count = end - start;
        let ignored = self.ignored_bands();
        let mut changed_tiles = [0u16; 12];
        let mut still_tiles = [0u16; 12];

        let differs = |p: &ScrollRowSig, q: &ScrollRowSig, lane: usize| -> bool {
            (p.bands[lane] as i32 - q.bands[lane] as i32).abs()
                + (p.energy[lane] as i32 - q.energy[lane] as i32).abs()
                + (p.chroma[lane] as i32 - q.chroma[lane] as i32).abs()
                > 16
        };

        for row in 0..buckets {
            let lo = start + row * count / buckets;
            let hi = start + (row + 1) * count / buckets;
            if hi <= lo + 1 {
                continue;
            }
            let step = 1.max((hi - lo) / 12);
            for lane in 0..16 {
                if (ignored & (1u16 << lane)) != 0 {
                    continue;
                }
                let mut changes = 0;
                let mut still = 0;
                let mut y = lo;
                while y < hi - 1 {
                    let r = &a.rows[y];
                    let cur = &b.rows[y];
                    if differs(r, cur, lane) {
                        changes += 1;
                    } else {
                        let oy = y as isize + dy as isize;
                        if oy >= start as isize
                            && (oy as usize) < end
                            && r.energy[lane] >= 8
                            && differs(r, &a.rows[y + 1], lane)
                            && differs(cur, &a.rows[oy as usize], lane)
                        {
                            still += 1;
                        }
                    }
                    y += step;
                }
                if changes >= 2 {
                    changed_tiles[row] |= 1u16 << lane;
                } else if still >= 1 {
                    still_tiles[row] |= 1u16 << lane;
                }
            }
        }

        let Some(first) = changed_tiles.iter().position(|&m| m != 0) else {
            return 0;
        };
        let Some(last) = changed_tiles.iter().rposition(|&m| m != 0) else {
            return 0;
        };
        if last - first + 1 > buckets * 2 / 3 {
            return 0;
        }
        let lanes = changed_tiles.iter().fold(0u16, |acc, &m| acc | m);
        let mut cross = 0u32;
        let mut before = 0u32;
        let mut after = 0u32;
        for (y, &tile) in still_tiles.iter().enumerate() {
            if y < first {
                before += (tile & lanes).count_ones();
            } else if y > last {
                after += (tile & lanes).count_ones();
            } else {
                cross += (tile & !lanes).count_ones();
            }
        }
        if before + after < 5 || (cross < 4 && before.min(after) < 3) {
            return 0;
        }
        lanes
    }

    /// Compute per-row usable band masks for context-band classification, delegating side-panel
    /// boundary detection and floating-overlay detection to caller-supplied detectors
    /// (wired to `ScrollSidePanels::detect` and `ScrollFloatingOverlays::detect` in Phase 2).
    pub fn context_bands_with_detectors<FPanel, FOverlay>(
        previous: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        moving: u16,
        detect_panel_edges: FPanel,
        detect_overlays: FOverlay,
    ) -> Vec<u16>
    where
        FPanel: FnOnce(
            &ScrollFrameDigest,
            &ScrollFrameDigest,
            usize,
            Range<usize>,
        ) -> Option<(usize, usize)>,
        FOverlay: FnOnce(
            &ScrollFrameDigest,
            &ScrollFrameDigest,
            usize,
            Range<usize>,
            Range<usize>,
        ) -> Vec<ScrollPixelRect>,
    {
        let (a, b) = if dy > 0 {
            (previous, current)
        } else {
            (current, previous)
        };
        let w = b.width();
        let h = b.height();
        let margins = ScrollFrameDigest::refine_static_margins(
            ScrollFrameDigest::detect_static_margins(&a.rows, &b.rows, h),
            a,
            b,
            h,
        );
        let body = margins.sticky_top..h.saturating_sub(margins.sticky_bottom);
        let abs_dy = dy.unsigned_abs() as usize;
        let edges = detect_panel_edges(a, b, abs_dy, body.clone());
        let left = edges.map(|e| e.0).unwrap_or(0).min(w);
        let right = edges.map(|e| e.1).unwrap_or(w).min(w).max(left);
        let active = moving
            & !Self::sampled_bands(w, 0..left)
            & !Self::sampled_bands(w, right..w);
        let mut masks = vec![0u16; h];

        let visible = |rows: Range<usize>| -> u16 {
            if moving & 0x8001 == 0x8001 {
                return active;
            }
            let local = Self::moving_bands(&a.rows, &b.rows, rows);
            let mut mask = active;
            if moving & 1 == 0 {
                let tz = local.trailing_zeros();
                mask &= if tz >= 16 { 0 } else { u16::MAX << tz };
            }
            if moving & 0x8000 == 0 {
                let lz = local.leading_zeros();
                mask &= if lz >= 16 { 0 } else { u16::MAX >> lz };
            }
            mask
        };

        let upper = visible(0..(h / 4));
        let lower = visible((3 * h / 4)..h);
        for y in body.clone() {
            masks[y] = if y < h / 2 { upper } else { lower };
        }
        for rect in detect_overlays(a, b, abs_dy, body, left..right) {
            let keep = !Self::sampled_bands(w, rect.x);
            let y_end = rect.y.end.min(h);
            for mask in &mut masks[rect.y.start.min(y_end)..y_end] {
                *mask &= keep;
            }
        }
        masks
    }

    /// Compute per-row usable band masks using [`ScrollSidePanels::detect`] and
    /// [`ScrollFloatingOverlays::detect`], matching Swift `ScrollStaticMask.contextBands`.
    pub fn context_bands(
        previous: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        moving: u16,
    ) -> Vec<u16> {
        Self::context_bands_with_detectors(
            previous,
            current,
            dy,
            moving,
            |a, b, abs_dy, body| {
                ScrollSidePanels::detect(a, b, abs_dy as i32, body.start, body.end)
                    .and_then(|g| g.boundaries(b.width()))
            },
            |a, b, abs_dy, body, cols| {
                ScrollFloatingOverlays::detect(a, b, abs_dy as i32, body, cols, false)
            },
        )
    }
}
