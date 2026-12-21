//! Stationary floating-overlay detection (back-to-top FABs, chat bubbles, floating toolbars,
//! toast cards) and bounding-box merging.
//!
//! Ported from `ScrollFloatingOverlays.swift`.

use std::ops::Range;

use super::frame_digest::{ScrollFrameDigest, rgb_distance, sample_pixel};
use super::image::ScrollPixelRect;

/// Detects compact stationary floating elements covering scrolling body content.
pub struct ScrollFloatingOverlays;

impl ScrollFloatingOverlays {
    /// Detect floating overlays given `anchor[y + dy] == current[y]` within body `rows` and `columns`.
    ///
    /// When `for_seam` is `true`, requires edges in both frames and a stationary vertical neighbor
    /// so accidental single-row coincidences in animations do not trigger whole-row replacement.
    pub fn detect(
        anchor: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        rows: Range<usize>,
        columns: Range<usize>,
        for_seam: bool,
    ) -> Vec<ScrollPixelRect> {
        let w = current.width();
        let h = current
            .height()
            .min(anchor.height())
            .min(current.rows.len())
            .min(anchor.rows.len());
        let x0 = columns.start;
        let x1 = columns
            .end
            .min(w.saturating_sub(ScrollFrameDigest::scroller_zone_width(w)));
        let top = rows.start.min(h);
        let bottom = rows.end.min(h);
        if dy == 0
            || anchor.width() != w
            || x1 <= x0
            || x1 - x0 < 32
            || bottom <= top
            || bottom - top < 32
        {
            return Vec::new();
        }

        let cell = 4usize.max(w / 128);
        let cols = (x1 - x0).div_ceil(cell);
        let cell_rows = h.div_ceil(cell);
        let mut seeds = vec![0u8; cols * cell_rows];
        let mut found = false;

        let sx0 = 4.min(w / 16);
        let span = 16.max(
            (sx0 + 16)
                .max(w.saturating_sub(ScrollFrameDigest::scroller_zone_width(w)))
                .saturating_sub(sx0),
        );
        let mut probes: [Vec<(usize, usize)>; 16] = std::array::from_fn(|_| Vec::new());
        let mut x = x0 + 2;
        while x + 2 < x1 {
            let band = if x >= sx0 {
                ((x - sx0) * 16 / span).min(15)
            } else {
                0
            };
            probes[band].push((x, (x - x0) / cell));
            x += 2;
        }

        for y in top..bottom {
            let y_down = y as isize + dy as isize;
            let y_up = y as isize - dy as isize;
            let down = y_down >= top as isize && (y_down as usize) < bottom;
            let up = y_up >= top as isize && (y_up as usize) < bottom;
            if !down && !up {
                continue;
            }
            let mut changed: u16 = 0;
            if down {
                changed |= current.rows[y].changed_bands(&anchor.rows[y_down as usize], 6);
            }
            if up {
                changed |= anchor.rows[y].changed_bands(&current.rows[y_up as usize], 6);
            }
            if changed == 0 {
                continue;
            }
            changed |= (changed << 1) | (changed >> 1);
            let base = (y / cell) * cols;

            for (band, band_probes) in probes.iter().enumerate() {
                if (changed & (1u16 << band)) == 0 {
                    continue;
                }
                for &(px, column) in band_probes {
                    if seeds[base + column] >= 2 {
                        continue;
                    }
                    let c = sample_pixel(&current.image, px, y);
                    if rgb_distance(c, sample_pixel(&anchor.image, px, y)) > 12 {
                        continue;
                    }
                    if down
                        && rgb_distance(c, sample_pixel(&anchor.image, px, y_down as usize)) <= 36
                    {
                        continue;
                    }
                    if up
                        && rgb_distance(c, sample_pixel(&current.image, px, y_up as usize)) <= 36
                    {
                        continue;
                    }
                    let edge = |nx: usize, ny: usize| -> bool {
                        let neighbor = sample_pixel(&current.image, nx, ny);
                        rgb_distance(c, neighbor) > 60
                            && (!for_seam
                                || rgb_distance(c, sample_pixel(&anchor.image, nx, ny)) > 60)
                    };
                    let has_edge = edge(px + 2, y)
                        || edge(px - 2, y)
                        || (y + 2 < h && edge(px, y + 2))
                        || (y >= 2 && edge(px, y - 2));
                    if !has_edge {
                        continue;
                    }
                    if for_seam {
                        let still = |row: usize| -> bool {
                            row >= top
                                && row < bottom
                                && rgb_distance(
                                    sample_pixel(&current.image, px, row),
                                    sample_pixel(&anchor.image, px, row),
                                ) <= 12
                        };
                        let prev_still = y > 0 && still(y - 1);
                        let next_still = still(y + 1);
                        if !prev_still && !next_still {
                            continue;
                        }
                    }
                    seeds[base + column] += 1;
                    found = true;
                }
            }
        }
        if !found {
            return Vec::new();
        }

        let mut visited = vec![false; seeds.len()];
        struct Part {
            c0: usize,
            c1: usize,
            r0: usize,
            r1: usize,
            cells: usize,
        }
        let mut parts: Vec<Part> = Vec::new();
        for start in 0..seeds.len() {
            if seeds[start] < 2 || visited[start] {
                continue;
            }
            let mut part = Part {
                c0: usize::MAX,
                c1: 0,
                r0: usize::MAX,
                r1: 0,
                cells: 0,
            };
            let mut stack = vec![start];
            visited[start] = true;
            while let Some(i) = stack.pop() {
                let r = i / cols;
                let c = i % cols;
                part.c0 = part.c0.min(c);
                part.c1 = part.c1.max(c);
                part.r0 = part.r0.min(r);
                part.r1 = part.r1.max(r);
                part.cells += 1;
                let nr_lo = r.saturating_sub(2);
                let nr_hi = (cell_rows - 1).min(r + 2);
                let nc_lo = c.saturating_sub(2);
                let nc_hi = (cols - 1).min(c + 2);
                for nr in nr_lo..=nr_hi {
                    for nc in nc_lo..=nc_hi {
                        let idx = nr * cols + nc;
                        if seeds[idx] >= 2 && !visited[idx] {
                            visited[idx] = true;
                            stack.push(idx);
                        }
                    }
                }
            }
            parts.push(part);
        }

        let max_h = (bottom - top) * 35 / 100;
        let max_w = (x1 - x0) / 2;
        let trusted = top.max(h / 5);
        parts
            .iter()
            .filter_map(|p| {
                if p.cells < 3
                    || (p.r0 + 1) * cell < trusted
                    || (p.r0 + p.r1 + 1) * cell < 2 * trusted
                    || (p.r1 - p.r0 + 1) * cell > max_h
                    || (p.c1 - p.c0 + 1) * cell > max_w
                {
                    return None;
                }
                let mut stacked = 0usize;
                for other in &parts {
                    if other.cells >= 3 && other.c0 <= p.c1 && other.c1 >= p.c0 {
                        stacked += (other.r1 - other.r0 + 1) * cell;
                    }
                }
                if stacked > max_h {
                    return None;
                }
                let clipped = p.c0 == 0 || p.c1 == cols - 1;
                let margin = if clipped { cell * 3 } else { 4.max(w / 64) };
                let right = x0 + (p.c1 + 1) * cell + margin;
                let rx_lo = x0.max((x0 + p.c0 * cell).saturating_sub(margin));
                let rx_hi = if right >= x1 {
                    w.min(columns.end)
                } else {
                    right
                };
                let ry_lo = top.max((p.r0 * cell).saturating_sub(margin));
                let ry_hi = bottom.min((p.r1 + 1) * cell + margin);
                if rx_lo >= rx_hi || ry_lo >= ry_hi {
                    None
                } else {
                    Some(ScrollPixelRect::new(rx_lo..rx_hi, ry_lo..ry_hi))
                }
            })
            .collect()
    }

    /// Merge overlapping floating-overlay bounding boxes.
    pub fn merged(rects: Vec<ScrollPixelRect>) -> Vec<ScrollPixelRect> {
        let mut out: Vec<ScrollPixelRect> = Vec::new();
        for mut r in rects {
            while let Some(i) = out.iter().position(|o| o.overlaps(&r)) {
                let o = out.remove(i);
                r = ScrollPixelRect::new(
                    o.x.start.min(r.x.start)..o.x.end.max(r.x.end),
                    o.y.start.min(r.y.start)..o.y.end.max(r.y.end),
                );
            }
            out.push(r);
        }
        out
    }
}
