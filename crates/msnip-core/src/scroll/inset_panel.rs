//! Large inset card/panel detection and outside-panel write verification.
//!
//! Ported from `ScrollInsetPanel.swift`.

use std::ops::Range;

use super::frame_digest::{ScrollFrameDigest, rgb_distance, sample_pixel};
use super::image::{RgbaFrame, ScrollPixelRect};
use super::landmarks::ScrollLandmarks;
use super::static_mask::ScrollStaticMask;
use super::view_tracker::TrackedFrame;

/// Detects large inset panels (e.g. centered interactive demos or scrollable cards) from
/// uncropped framing and verifies page displacement using unique strokes outside the panel.
pub struct ScrollInsetPanel;

impl ScrollInsetPanel {
    /// Detect an inset panel in the full `image` and project its coordinates into a cropped row band.
    pub fn projected(
        image: &RgbaFrame,
        into_crop: Range<usize>,
        source: Option<Range<usize>>,
    ) -> Option<ScrollPixelRect> {
        let columns = 0..image
            .width
            .saturating_sub(ScrollFrameDigest::scroller_zone_width(image.width));
        let panel = Self::visible(image, source.unwrap_or(0..image.height), columns)?;
        if !panel.overlaps_y(&into_crop) {
            return None;
        }
        let lo = panel.y.start.clamp(into_crop.start, into_crop.end);
        let hi = panel.y.end.clamp(lo, into_crop.end);
        Some(ScrollPixelRect::new(
            panel.x,
            (lo - into_crop.start)..(hi - into_crop.start),
        ))
    }

    /// Gate canvas writes when either frame exposes an inset panel: requires unique full-color
    /// strokes outside the panel (and on flanking columns when exposed) to corroborate `dy`.
    pub fn permits_write(
        edge: &TrackedFrame,
        next: &ScrollFrameDigest,
        marks: &ScrollLandmarks,
        dy: i32,
        mask: &ScrollStaticMask,
    ) -> bool {
        let width = next.width();
        let body = mask.top..next.height().saturating_sub(mask.bottom);
        let viewport = 0..width.saturating_sub(ScrollFrameDigest::scroller_zone_width(width));
        let mask_cols = mask.columns(width);
        let columns = mask_cols.start.clamp(viewport.start, viewport.end)
            ..mask_cols.end.clamp(viewport.start, viewport.end);

        let overlapping_panel = |frame: &ScrollFrameDigest, shift: i32| -> Option<ScrollPixelRect> {
            let panel = frame
                .context_panel
                .clone()
                .or_else(|| Self::visible(&frame.image, body.clone(), viewport.clone()))?;
            let shifted_lo = (body.start as isize + shift.max(0) as isize)
                .clamp(body.start as isize, body.end as isize) as usize;
            let shifted_hi = (body.end as isize + shift.min(0) as isize)
                .clamp(shifted_lo as isize, body.end as isize) as usize;
            let shifted = shifted_lo..shifted_hi;
            if panel.overlaps_x(&columns) && panel.overlaps_y(&shifted) {
                Some(panel)
            } else {
                None
            }
        };

        let previous = overlapping_panel(&edge.digest, dy);
        let current = overlapping_panel(next, -dy);
        if previous.is_none() && current.is_none() {
            return true;
        }
        marks.confirms_outside_panel(
            &edge.marks,
            dy,
            body,
            columns,
            previous.as_ref(),
            current.as_ref(),
            &mask.overlays,
        )
    }

    /// Detect a single large solid-bordered inset panel within `rows` and `columns`.
    pub fn visible(
        frame: &RgbaFrame,
        rows: Range<usize>,
        columns: Range<usize>,
    ) -> Option<ScrollPixelRect> {
        if rows.len() < 64 || columns.len() < 64 {
            return None;
        }
        let xs = ScrollFrameDigest::sample_centers(columns.clone(), 48);
        for y in ScrollFrameDigest::sample_centers(rows.clone(), 24) {
            let paper = sample_pixel(frame, xs[0], y);
            if sample_pixel(frame, xs[47], y) != paper {
                continue;
            }
            let Some(left) = (1..=16).find(|&i| sample_pixel(frame, xs[i], y) != paper) else {
                continue;
            };
            let Some(right) = (31..=46)
                .rev()
                .find(|&i| sample_pixel(frame, xs[i], y) != paper)
            else {
                continue;
            };
            let fill = sample_pixel(frame, xs[left], y);
            if rgb_distance(fill, paper) < 18 || sample_pixel(frame, xs[right], y) != fill {
                continue;
            }
            let matches = |row: usize, inner: usize, outer: usize| -> bool {
                sample_pixel(frame, xs[inner], row) == fill
                    && sample_pixel(frame, xs[outer], row) == paper
            };
            let side = |inner: usize, outer: usize| -> Range<usize> {
                let mut lo = y;
                let mut hi = y + 1;
                while lo > rows.start && matches(lo - 1, inner, outer) {
                    lo -= 1;
                }
                while hi < rows.end && matches(hi, inner, outer) {
                    hi += 1;
                }
                lo..hi
            };
            let l = side(left, left - 1);
            let r = side(right, right + 1);
            let lo = l.start.min(r.start);
            let hi = l.end.max(r.end);
            if l.len().min(r.len()) < rows.len() / 8 || hi - lo < rows.len() / 3 {
                continue;
            }
            let cap = |inside: isize, outside: isize| -> bool {
                if outside < rows.start as isize || (outside as usize) >= rows.end {
                    return false;
                }
                let inside_u = inside as usize;
                let outside_u = outside as usize;
                let mut hits = 0usize;
                for &x in &xs[left..=right] {
                    if sample_pixel(frame, x, inside_u) == fill
                        && sample_pixel(frame, x, outside_u) == paper
                    {
                        hits += 1;
                    }
                }
                if hits * 4 < (right - left + 1) * 3 {
                    return false;
                }
                let inset = (xs[right] - xs[left]) / 8;
                let depth = (hi - lo) / 4;
                let direction = inside - outside;
                let col_step = 1.max(columns.len() / 512);
                let mut col = xs[left] + inset;
                let col_end = xs[right].saturating_sub(inset);
                while col <= col_end {
                    if sample_pixel(frame, col, inside_u) == paper
                        && (1..=8isize).all(|k| {
                            let sy = inside + direction * (k * depth as isize / 8);
                            sy >= 0
                                && (sy as usize) < frame.height
                                && sample_pixel(frame, col, sy as usize) == paper
                        })
                    {
                        return false;
                    }
                    col += col_step;
                }
                true
            };

            if cap(lo as isize, lo as isize - 1) || cap(hi as isize - 1, hi as isize) {
                // Reject a repeating column of uniform cards of the same color & width.
                let mut run = 0usize;
                for row in rows.clone() {
                    if (row < lo || row >= hi)
                        && matches(row, left, left - 1)
                        && matches(row, right, right + 1)
                    {
                        run += 1;
                        if run >= rows.len() / 8 {
                            return None;
                        }
                    } else {
                        run = 0;
                    }
                }
                return Some(ScrollPixelRect::new(
                    xs[left - 1]..(xs[right + 1] + 1),
                    lo..hi,
                ));
            }
        }
        None
    }
}
