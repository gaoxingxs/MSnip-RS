//! Per-row 16-band luma/chroma/edge frame digests, static margin detection,
//! active band detection, and lossless strip slicing with right-edge scroller repair.
//!
//! Ported from `ScrollFrameDigest.swift`.

use std::ops::Range;
use std::sync::Arc;

use super::image::{RgbaFrame, ScrollPixelRect};

/// Sample one RGB pixel from `frame` at `(x, y)` (clamped to bounds).
#[inline]
pub fn sample_pixel(frame: &RgbaFrame, x: usize, y: usize) -> (i32, i32, i32) {
    frame.sample_rgb(x as i32, y as i32)
}

/// Sample one RGB pixel from `frame` using signed coordinates (clamped to bounds).
#[inline]
pub fn sample_pixel_i32(frame: &RgbaFrame, x: i32, y: i32) -> (i32, i32, i32) {
    frame.sample_rgb(x, y)
}

/// Manhattan RGB distance `|r1 - r2| + |g1 - g2| + |b1 - b2|`.
#[inline]
pub fn rgb_distance(a: (i32, i32, i32), b: (i32, i32, i32)) -> i32 {
    (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs()
}

/// Single-row 16-band anti-subpixel-jitter feature signature.
///
/// - Samples 64 horizontal pixels across the body area and aggregates them into 16 bands.
/// - Vertical `[1, 2, 1] / 4` smoothing suppresses `@1x` subpixel flicker; clamped Huber
///   differences resist localized floating buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollRowSig {
    pub luma: i32,
    pub grad: i32,
    /// 16 horizontal bands of smoothed luma `(0..=1020)`.
    pub bands: [i16; 16],
    /// 16 horizontal bands of smoothed chroma difference `(r - b) + (g - b)`.
    pub chroma: [i16; 16],
    /// 16 horizontal bands of intra-band horizontal edge energy.
    pub energy: [i16; 16],
}

impl ScrollRowSig {
    /// Whole-row unclamped difference across all 16 bands plus whole-row gradient delta.
    pub fn full_diff(&self, other: &Self) -> i32 {
        self.masked_diff(other, 0xFFFF, 16, false, true)
    }

    /// Masked difference across active horizontal bands.
    ///
    /// When `whole_row_grad` is `false`, whole-row gradient is omitted so static textured
    /// sidebars outside `active_mask` do not bias body comparisons.
    pub fn masked_diff(
        &self,
        other: &Self,
        active_mask: u16,
        active_count: i32,
        huber_clamp: bool,
        whole_row_grad: bool,
    ) -> i32 {
        let mut sum: i32 = 0;
        for i in 0..16 {
            if (active_mask & (1u16 << i)) == 0 {
                continue;
            }
            let db = (self.bands[i] as i32 - other.bands[i] as i32).abs();
            let dc = (self.chroma[i] as i32 - other.chroma[i] as i32).abs();
            let band_err = (db + dc) / 3;
            sum += if huber_clamp { band_err.min(48) } else { band_err };
        }
        let denom = active_count.max(1);
        let dg = if whole_row_grad {
            ((self.grad - other.grad).abs() >> 1).min(if huber_clamp { 24 } else { 255 })
        } else {
            0
        };
        (sum / denom) + dg
    }

    /// Returns `true` if any band in `mask` has intra-band luma edge energy `>= 8`.
    pub fn has_texture(&self, mask: u16) -> bool {
        for (i, &energy) in self.energy.iter().enumerate() {
            if (mask & (1u16 << i)) != 0 && energy >= 8 {
                return true;
            }
        }
        false
    }

    /// Bitmask of bands whose luma or chroma differs by strictly more than `threshold`
    /// (default threshold in Swift is `10`).
    pub fn changed_bands(&self, other: &Self, threshold: i32) -> u16 {
        let mut changed: u16 = 0;
        for i in 0..16 {
            let db = (self.bands[i] as i32 - other.bands[i] as i32).abs();
            let dc = (self.chroma[i] as i32 - other.chroma[i] as i32).abs();
            if db > threshold || dc > threshold {
                changed |= 1u16 << i;
            }
        }
        changed
    }

    /// Convenience wrapper using the default threshold (`10`).
    #[inline]
    pub fn changed_bands_default(&self, other: &Self) -> u16 {
        self.changed_bands(other, 10)
    }
}

/// Ownership tag matching Swift `ScrollFrameDigest.Storage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStorage {
    /// Pixel buffer is borrowed from a capture queue and must be detached before caching.
    Borrowed,
    /// Pixel buffer is an independent owned copy safe to share across frames.
    Owned,
}

/// Top/bottom unchanged spans and confirmed sticky header/footer heights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollStaticMargins {
    pub match_top: usize,
    pub match_bottom: usize,
    pub sticky_top: usize,
    pub sticky_bottom: usize,
}

/// Active horizontal bands that changed between two frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveBands {
    pub mask: u16,
    pub count: i32,
}

/// Immutable frame digest holding the frame image and per-row signatures.
///
/// Cheap to share via `Arc<ScrollFrameDigest>` across tracker history, canvas, and queues.
#[derive(Debug, Clone)]
pub struct ScrollFrameDigest {
    owns_pixels: bool,
    pub image: Arc<RgbaFrame>,
    pub rows: Vec<ScrollRowSig>,
    pub context_panel: Option<ScrollPixelRect>,
}

impl ScrollFrameDigest {
    /// Build a digest with smoothed per-row signatures.
    pub fn build(
        image: Arc<RgbaFrame>,
        storage: FrameStorage,
        context_panel: Option<ScrollPixelRect>,
    ) -> Self {
        let rows = Self::row_signatures(&image, true);
        Self {
            owns_pixels: storage == FrameStorage::Owned,
            image,
            rows,
            context_panel,
        }
    }

    /// Convenience constructor for an owned frame without a context panel.
    pub fn from_owned(image: Arc<RgbaFrame>) -> Self {
        Self::build(image, FrameStorage::Owned, None)
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.image.width
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.image.height
    }

    #[inline]
    pub fn owns_pixels(&self) -> bool {
        self.owns_pixels
    }

    #[inline]
    pub fn storage_bytes(&self) -> usize {
        self.image.storage_bytes() + self.rows.len() * std::mem::size_of::<ScrollRowSig>()
    }

    /// Detach a borrowed frame into an owned pixel copy while preserving already-computed row signatures.
    pub fn detached_copy(&self) -> Option<Self> {
        if self.owns_pixels {
            return Some(self.clone());
        }
        let det = ScrollStripCanvas::detach_copy(&self.image, 0, 0, self.image.width, self.image.height)?;
        Some(Self {
            owns_pixels: true,
            image: Arc::new(det),
            rows: self.rows.clone(),
            context_panel: self.context_panel.clone(),
        })
    }

    /// Count rows in `range` whose `full_diff` against `previous` exceeds `6`, stopping at `up_to`.
    pub fn changed_rows(&self, previous: &Self, range: Range<usize>, up_to: usize) -> usize {
        if self.image.width != previous.image.width || self.rows.len() != previous.rows.len() {
            return up_to;
        }
        let mut count = 0;
        let end = range.end.min(self.rows.len());
        for y in range.start.min(end)..end {
            if self.rows[y].full_diff(&previous.rows[y]) > 6 {
                count += 1;
                if count >= up_to {
                    break;
                }
            }
        }
        count
    }

    /// Exact pixel-for-pixel RGB match across `rows` and `columns` against `reference` shifted by `dy`.
    pub fn matches_pixels(
        &self,
        reference: &RgbaFrame,
        dy: i32,
        rows: Range<usize>,
        columns: Range<usize>,
    ) -> bool {
        if rows.is_empty() || columns.is_empty() {
            return false;
        }
        for y in rows {
            let old_y = y as i32 + dy;
            for x in columns.clone() {
                if sample_pixel(&self.image, x, y) != sample_pixel_i32(reference, x as i32, old_y) {
                    return false;
                }
            }
        }
        true
    }

    /// Center column indices of `count` equal-width partitions across `columns`.
    pub fn sample_centers(columns: Range<usize>, count: usize) -> Vec<usize> {
        if count == 0 {
            return Vec::new();
        }
        let len = columns.len();
        (0..count)
            .map(|i| columns.start + (2 * i + 1) * len / (2 * count))
            .collect()
    }

    /// Width of the right-edge scrollbar zone excluded from row signatures and pixel verification.
    #[inline]
    pub fn scroller_zone_width(width: usize) -> usize {
        (width / 18).clamp(10, 42)
    }

    /// Returns `true` if any sampled pixel in the right-edge scroller zone differs by RGB distance `> 12`.
    pub fn scroller_zone_differs(a: &Self, b: &Self) -> bool {
        let w = a.image.width.min(b.image.width);
        let h = a.image.height.min(b.image.height);
        let x0 = w.saturating_sub(Self::scroller_zone_width(w));
        let mut y = 0;
        while y < h {
            let mut x = x0;
            while x < w {
                let p = sample_pixel(&a.image, x, y);
                let q = sample_pixel(&b.image, x, y);
                if rgb_distance(p, q) > 12 {
                    return true;
                }
                x += 2;
            }
            y += 2;
        }
        false
    }

    /// Detects whole-track scrollbar appearance/disappearance along the right edge (`x = w - 4`).
    pub fn track_changed(&self, prior: &Self) -> bool {
        if self.image.width == 0 || self.image.height == 0 {
            return false;
        }
        let x = self.image.width.saturating_sub(4);
        let mut same = 0;
        for i in 0..8 {
            let y = (2 * i + 1) * self.image.height / 16;
            if rgb_distance(
                sample_pixel(&self.image, x, y),
                sample_pixel(&prior.image, x, y),
            ) <= 24
            {
                same += 1;
                if same > 1 {
                    return false;
                }
            }
        }
        true
    }

    /// Compute per-row 16-band signatures for `frame`, optionally applying vertical `[1, 2, 1]/4` smoothing.
    pub fn row_signatures(frame: &RgbaFrame, smooth: bool) -> Vec<ScrollRowSig> {
        let w = frame.width;
        let h = frame.height;
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let x0 = 4.min(w / 16);
        let x1 = (x0 + 16).max(w.saturating_sub(Self::scroller_zone_width(w)));
        let sample_x = Self::sample_centers(x0..x1, 64);

        let mut rows = Vec::with_capacity(h);
        for y in 0..h {
            let mut b_vec = [0i16; 16];
            let mut c_vec = [0i16; 16];
            let mut e_vec = [0i16; 16];
            let mut grad_sum: i32 = 0;
            let mut luma_sum: i32 = 0;
            let mut prev_l: i32 = -1;

            for b in 0..16 {
                let mut b_sum: i32 = 0;
                let mut c_sum: i32 = 0;
                let mut b_min: i32 = 1024;
                let mut b_max: i32 = 0;
                let base = b << 2;
                for s in 0..4 {
                    let sx = (w - 1).min(sample_x[base + s]);
                    let (r, g, bl) = sample_pixel(frame, sx, y);
                    let l = r + (g << 1) + bl;
                    b_sum += l;
                    c_sum += (r - bl) + (g - bl);
                    luma_sum += l;
                    if l < b_min {
                        b_min = l;
                    }
                    if l > b_max {
                        b_max = l;
                    }
                    if prev_l >= 0 {
                        grad_sum += (l - prev_l).abs();
                    }
                    prev_l = l;
                }
                b_vec[b] = (b_sum >> 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                c_vec[b] = (c_sum >> 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                e_vec[b] = ((b_max - b_min) >> 2).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
            rows.push(ScrollRowSig {
                luma: luma_sum >> 6,
                grad: grad_sum / 63,
                bands: b_vec,
                chroma: c_vec,
                energy: e_vec,
            });
        }

        if !smooth || rows.is_empty() {
            return rows;
        }
        let mut previous = rows[0];
        for y in 0..h {
            let current = rows[y];
            let next = rows[(h - 1).min(y + 1)];
            let mut result = current;
            for k in 0..16 {
                result.bands[k] =
                    ((previous.bands[k] as i32 + 2 * current.bands[k] as i32 + next.bands[k] as i32)
                        >> 2) as i16;
                result.chroma[k] = ((previous.chroma[k] as i32
                    + 2 * current.chroma[k] as i32
                    + next.chroma[k] as i32)
                    >> 2) as i16;
                result.energy[k] = current.energy[k].max(previous.energy[k]).max(next.energy[k]);
            }
            result.luma = (previous.luma + 2 * current.luma + next.luma) >> 2;
            result.grad = (previous.grad + 2 * current.grad + next.grad) >> 2;
            rows[y] = result;
            previous = current;
        }
        rows
    }

    /// Identify the bitmask of 16 horizontal bands that actually changed between `a` and `b`
    /// over `work_top..work_bottom`.
    pub fn detect_active_bands(
        a: &[ScrollRowSig],
        b: &[ScrollRowSig],
        work_top: usize,
        work_bottom: usize,
    ) -> ActiveBands {
        let end = work_bottom.min(a.len()).min(b.len());
        let start = work_top.min(end);
        let span_h = (end - start).max(1);
        let min_changed = 4.max(span_h * 4 / 100);
        let mut mask: u16 = 0;
        let mut count: i32 = 0;
        for i in 0..16 {
            let mut changed_rows = 0;
            for y in start..end {
                let db = (a[y].bands[i] as i32 - b[y].bands[i] as i32).abs();
                let dc = (a[y].chroma[i] as i32 - b[y].chroma[i] as i32).abs();
                if db > 9 || dc > 9 {
                    changed_rows += 1;
                }
            }
            if changed_rows >= min_changed {
                mask |= 1u16 << i;
                count += 1;
            }
        }
        if count == 0 {
            return ActiveBands {
                mask: 0xFFFF,
                count: 16,
            };
        }
        ActiveBands { mask, count }
    }

    /// Detect unchanged top/bottom spans and distinguish real sticky bars from blank paragraph margins.
    pub fn detect_static_margins(
        a: &[ScrollRowSig],
        b: &[ScrollRowSig],
        height: usize,
    ) -> ScrollStaticMargins {
        let h = height.min(a.len()).min(b.len());
        if h == 0 {
            return ScrollStaticMargins::default();
        }
        let limit = h * 30 / 100;

        let scan_edge = |from_bottom: bool| -> (usize, usize) {
            let mut strict_span = 0usize;
            let mut strict_textured = 0usize;
            let mut total_textured = 0usize;
            let mut flicker_run = 0usize;
            let mut unconfirmed = false;

            for offset in 0..limit {
                let y = if from_bottom { h - 1 - offset } else { offset };
                let changed = a[y].changed_bands_default(&b[y]).count_ones();
                let is_tex = a[y].grad >= 3;
                if changed == 0 && a[y].full_diff(&b[y]) <= 6 {
                    flicker_run = 0;
                    if is_tex {
                        total_textured += 1;
                    }
                    if unconfirmed {
                        let next_y = if from_bottom {
                            y.checked_sub(1)
                        } else {
                            (y + 1 < h).then_some(y + 1)
                        };
                        let fixed_edge = next_y.is_some_and(|ny| {
                            a[y].full_diff(&a[ny]) > 6 && b[y].full_diff(&b[ny]) > 6
                        });
                        if !is_tex && !fixed_edge {
                            continue;
                        }
                        unconfirmed = false;
                    }
                    strict_span = offset + 1;
                    strict_textured = total_textured;
                } else if changed <= 1 && flicker_run < 36 {
                    flicker_run += 1;
                    if is_tex {
                        total_textured += 1;
                    }
                    unconfirmed = true;
                } else {
                    break;
                }
            }

            let mut sticky_span = 0usize;
            let mut sticky_textured = 0usize;
            let mut textured = 0usize;
            for offset in 0..strict_span {
                let y = if from_bottom { h - 1 - offset } else { offset };
                let next_y = if from_bottom {
                    y.checked_sub(1)
                } else {
                    (y + 1 < h).then_some(y + 1)
                };
                let is_tex = a[y].grad >= 3;
                if is_tex {
                    textured += 1;
                }
                let fixed_edge = next_y.is_some_and(|ny| {
                    a[y].full_diff(&a[ny]) > 6 && b[y].full_diff(&b[ny]) > 6
                });
                if is_tex || fixed_edge {
                    sticky_span = offset + 1;
                    sticky_textured = textured;
                }
            }

            if sticky_span + 1 < strict_span {
                let mid = (sticky_span + strict_span) / 2;
                let ref_off = strict_span + 2;
                let mid_y = if from_bottom { h - 1 - mid } else { mid };
                let ref_y = if from_bottom {
                    (ref_off < h).then(|| h - 1 - ref_off)
                } else {
                    (ref_off < h).then_some(ref_off)
                };
                let blank_is_content = ref_y.is_some_and(|ry| {
                    a[mid_y].full_diff(&a[ry]) <= 3 || b[mid_y].full_diff(&b[ry]) <= 3
                });
                if !blank_is_content {
                    sticky_span = strict_span;
                    sticky_textured = strict_textured;
                }
            } else {
                sticky_span = strict_span;
                sticky_textured = strict_textured;
            }

            let is_sticky = sticky_span >= 10 && sticky_textured >= 3.max(sticky_span / 14);
            (strict_span, if is_sticky { sticky_span } else { 0 })
        };

        let top = scan_edge(false);
        let bot = scan_edge(true);
        ScrollStaticMargins {
            match_top: top.0,
            match_bottom: bot.0,
            sticky_top: top.1,
            sticky_bottom: bot.1,
        }
    }

    /// Recover 1–2 unchanged boundary rows adjacent to sticky bars that vertical `[1, 2, 1]`
    /// smoothing may have bled into scrolling content.
    pub fn refine_static_margins(
        m: ScrollStaticMargins,
        a: &Self,
        b: &Self,
        height: usize,
    ) -> ScrollStaticMargins {
        let w = a.image.width.min(b.image.width);
        let h = height.min(a.image.height).min(b.image.height);
        let row_unchanged = |y: usize| -> bool {
            if y >= h || w == 0 {
                return false;
            }
            let mut x = 0;
            while x < w {
                let p = sample_pixel(&a.image, x, y);
                let q = sample_pixel(&b.image, x, y);
                if rgb_distance(p, q) > 3 {
                    return false;
                }
                x += 2;
            }
            true
        };
        let extend = |span: usize, from_bottom: bool| -> usize {
            if span == 0 {
                return 0;
            }
            let mut s = span;
            while s < span + 2 && s < h / 2 {
                let y = if from_bottom { h - 1 - s } else { s };
                if !row_unchanged(y) {
                    break;
                }
                s += 1;
            }
            s
        };
        let top = extend(m.match_top, false);
        let bottom = extend(m.match_bottom, true);
        ScrollStaticMargins {
            match_top: top,
            match_bottom: bottom,
            sticky_top: if m.sticky_top > 0 && m.sticky_top == m.match_top {
                top
            } else {
                m.sticky_top
            },
            sticky_bottom: if m.sticky_bottom > 0 && m.sticky_bottom == m.match_bottom {
                bottom
            } else {
                m.sticky_bottom
            },
        }
    }
}

/// A committed stitched strip along with its per-row ink hashes.
#[derive(Debug, Clone)]
pub struct ScrollStrip {
    pub image: Arc<RgbaFrame>,
    pub ink: Vec<u64>,
}

/// Lossless strip canvas and right-edge overlay scroller / edge-button repair helpers.
#[derive(Debug, Clone, Default)]
pub struct ScrollStripCanvas {
    pub strips: Vec<ScrollStrip>,
    pub body_height_px: usize,
}

#[derive(Debug, Clone, Copy)]
struct ScrollerRow {
    differs: bool,
    covered: Option<bool>,
    brighter: bool,
    sharper: bool,
    left: usize,
    support: usize,
}

impl ScrollStripCanvas {
    /// Produce an independent cropped copy of `src`.
    pub fn detach_copy(
        src: &RgbaFrame,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Option<RgbaFrame> {
        src.crop(x, y, width, height)
    }

    /// Copy body strip `[y..y+height)` from `frame` and patch right-edge rows covered by an
    /// overlay scrollbar thumb or edge-hugging stationary button from `alternate`.
    #[allow(clippy::too_many_arguments)]
    pub fn detach_strip(
        frame: &ScrollFrameDigest,
        y: usize,
        height: usize,
        width: usize,
        alternate: &ScrollFrameDigest,
        shift: i32,
        alternate_body: Range<usize>,
        polarity: &mut i32,
        thumb_height: &mut usize,
    ) -> Option<RgbaFrame> {
        let mut out = frame.image.crop(0, y, width, height)?;
        if alternate.image.width != frame.image.width || alternate_body.is_empty() {
            return Some(out);
        }
        let w = out.width;
        let h = out.height;
        let zone_w = ScrollFrameDigest::scroller_zone_width(w);
        let x0 = w.saturating_sub(zone_w);
        let mut checks = vec![
            ScrollerRow {
                differs: false,
                covered: None,
                brighter: false,
                sharper: false,
                left: x0,
                support: 0,
            };
            h
        ];

        for (r, slot) in checks.iter_mut().enumerate().take(h) {
            let ay = y as isize + r as isize + shift as isize;
            if ay < 0 {
                continue;
            }
            let ay_u = ay as usize;
            if !alternate_body.contains(&ay_u) || ay_u >= alternate.image.height {
                continue;
            }
            let check = Self::scroller_row(&frame.image, y + r, &alternate.image, ay_u, x0, w);
            *slot = check;
            if let Some(sure) = check.covered {
                *polarity += if check.brighter == sure { 1 } else { -1 };
            }
        }
        *polarity = (*polarity).clamp(-64, 64);

        let mut r = 0;
        while r < h {
            if !checks[r].differs || checks[r].covered.is_some() {
                r += 1;
                continue;
            }
            let start = r;
            r += 1;
            while r < h && checks[r].differs && checks[r].covered.is_none() {
                r += 1;
            }
            let upper = if start > 0 {
                checks[start - 1].covered
            } else {
                None
            };
            let lower = if r < h { checks[r].covered } else { None };
            for (row, check) in checks.iter_mut().enumerate().take(r).skip(start) {
                let near = if row - start < r - row {
                    upper.or(lower)
                } else {
                    lower.or(upper)
                };
                let fallback = if *polarity == 0 {
                    check.sharper
                } else {
                    check.brighter == (*polarity > 0)
                };
                check.covered = Some(near.unwrap_or(fallback));
            }
        }

        Self::mark_edge_buttons(
            &frame.image,
            &alternate.image,
            y as isize,
            shift,
            x0,
            true,
            &mut checks,
        );
        Self::mark_edge_buttons(
            &alternate.image,
            &frame.image,
            y as isize + shift as isize,
            -shift,
            x0,
            false,
            &mut checks,
        );

        r = 0;
        while r < h {
            let Some(replace) = checks[r].covered else {
                r += 1;
                continue;
            };
            let start = r;
            r += 1;
            while r < h && checks[r].covered == Some(replace) && checks[r].left == checks[start].left
            {
                r += 1;
            }
            let n = r - start;
            *thumb_height = (*thumb_height).max(n.min(frame.image.height / 2));
            if !replace {
                continue;
            }
            let mut lo = start;
            let mut hi = r;
            let a = &frame.image;
            let b = &alternate.image;
            let left = if checks[start].left < x0 {
                checks[start].left
            } else {
                Self::repair_start(a, b, (y + lo)..(y + hi), shift, x0)
            };
            if left < x0 {
                if y == 0 || y + h == a.height {
                    continue;
                }
                let crosses = |row: usize| -> bool {
                    let v = row + y;
                    let alt_v = v as isize + shift as isize;
                    if alt_v < 0 || !alternate_body.contains(&(alt_v as usize)) {
                        return false;
                    }
                    let p = sample_pixel(a, x0, v);
                    rgb_distance(p, sample_pixel(b, x0, v)) <= 12
                        && rgb_distance(p, sample_pixel(b, x0, alt_v as usize)) > 4
                };
                let lo_limit = start.saturating_sub(8);
                while lo > lo_limit && crosses(lo - 1) {
                    lo -= 1;
                }
                let hi_limit = h.min(r + 8);
                while hi < hi_limit && crosses(hi) {
                    hi += 1;
                }
            }
            let src_y = y as isize + lo as isize + shift as isize;
            if src_y >= 0 {
                out.paste_region(
                    &alternate.image,
                    left,
                    src_y as usize,
                    w - left,
                    hi - lo,
                    left,
                    lo,
                );
            }
        }
        Some(out)
    }

    /// Returns `true` if row `y` at scroller boundary `x0` has a stationary button contour
    /// present in both frames that disagrees with the shifted body row.
    pub fn stationary_button(
        a: &RgbaFrame,
        b: &RgbaFrame,
        row: usize,
        shift: i32,
        x0: usize,
    ) -> bool {
        if x0 < 3 || x0 + 2 >= a.width || a.width != b.width || a.height != b.height || row >= a.height
        {
            return false;
        }
        let x_ref = x0.saturating_sub((a.width - x0) / 2);
        if rgb_distance(sample_pixel(a, x0, row), sample_pixel(a, x_ref, row)) <= 84
            || rgb_distance(sample_pixel(b, x0, row), sample_pixel(b, x_ref, row)) <= 84
        {
            return false;
        }
        let paired_y = row as isize + shift as isize;
        let paired = paired_y >= 0 && (paired_y as usize) < b.height;
        let mut same = 0;
        for x in (x0 - 2)..=(x0 + 2) {
            let p = sample_pixel(a, x, row);
            if rgb_distance(p, sample_pixel(b, x, row)) <= 12
                && (!paired || rgb_distance(p, sample_pixel(b, x, paired_y as usize)) > 24)
            {
                same += 1;
            }
        }
        same >= 4
    }

    fn mark_edge_buttons(
        a: &RgbaFrame,
        b: &RgbaFrame,
        start: isize,
        shift: i32,
        x0: usize,
        primary: bool,
        checks: &mut [ScrollerRow],
    ) {
        if x0 < 3 || shift.abs() < 8 {
            return;
        }
        let lower = 0isize.max(-(shift as isize)).max(start - 8);
        let upper = (a.height as isize)
            .min(b.height as isize - shift as isize)
            .min(start + checks.len() as isize + 8);
        if lower >= upper {
            return;
        }
        let mut lo: isize = -1;
        let mut end: isize = 0;
        let mut hits: usize = 0;

        let flush = |lo: &mut isize, end: isize, hits: &mut usize, checks: &mut [ScrollerRow]| {
            let cur_lo = *lo;
            let cur_hits = *hits;
            *lo = -1;
            *hits = 0;
            if cur_lo < 0 {
                return;
            }
            let max_span = (shift.unsigned_abs() as usize).min(a.height / 4);
            if cur_hits < 6 || (end - cur_lo) as usize > max_span {
                return;
            }
            let left = Self::repair_start(a, b, (cur_lo as usize)..(end as usize), shift, x0);
            if left > x0.saturating_sub(2) {
                return;
            }
            let band_lo = (cur_lo - start - 4).max(0) as usize;
            let band_hi = (end - start + 4).clamp(0, checks.len() as isize) as usize;
            for check in &mut checks[band_lo..band_hi] {
                if check.differs && cur_hits > check.support {
                    check.covered = Some(primary);
                    check.left = left;
                    check.support = cur_hits;
                }
            }
        };

        for i in lower..upper {
            let idx = i - start;
            if idx >= 0 && (idx as usize) < checks.len() && !checks[idx as usize].differs {
                continue;
            }
            if lo >= 0 && i - end > 5 {
                flush(&mut lo, end, &mut hits, checks);
            }
            if Self::stationary_button(a, b, i as usize, shift, x0) {
                if lo < 0 {
                    lo = i;
                }
                end = i + 1;
                hits += 1;
            }
        }
        flush(&mut lo, end, &mut hits, checks);
    }

    fn repair_start(
        a: &RgbaFrame,
        b: &RgbaFrame,
        rows: Range<usize>,
        shift: i32,
        x0: usize,
    ) -> usize {
        if rows.end > b.height || rows.len() > a.height / 4 {
            return x0;
        }
        let min_x = x0.saturating_sub(a.width - x0);
        for x in (min_x..=x0).rev() {
            let mut stationary = 0usize;
            let mut conflict = 0usize;
            let mut previous: isize = -1;
            let mut aborted = false;
            for y in rows.clone() {
                let p = sample_pixel(a, x, y);
                if rgb_distance(p, sample_pixel_i32(b, x as i32, y as i32 + shift)) <= 4 {
                    continue;
                }
                if rgb_distance(p, sample_pixel(b, x, y)) <= 12 {
                    stationary += 1;
                } else {
                    if conflict != 0 && y as isize != previous + 1 {
                        aborted = true;
                        break;
                    }
                    previous = y as isize;
                    conflict += 1;
                }
            }
            if aborted {
                return x0;
            }
            if stationary == 0 && conflict <= 1 {
                return x0.min(x + 1);
            }
            if conflict > 2 || conflict * 8 > stationary {
                return x0;
            }
        }
        x0
    }

    fn scroller_row(
        a: &RgbaFrame,
        ay: usize,
        b: &RgbaFrame,
        by: usize,
        x0: usize,
        width: usize,
    ) -> ScrollerRow {
        let mut pa = sample_pixel(a, x0.saturating_sub(2), ay);
        let mut pb = sample_pixel(b, x0.saturating_sub(2), by);
        let mut differs = false;
        let mut edges_a = 0;
        let mut edges_b = 0;
        let mut brighter = 0;
        for x in x0..width {
            let qa = sample_pixel(a, x, ay);
            let qb = sample_pixel(b, x, by);
            let d = (qa.0 - qb.0) + (qa.1 - qb.1) + (qa.2 - qb.2);
            if rgb_distance(qa, qb) > 12 {
                differs = true;
                brighter += d;
            }
            edges_a += rgb_distance(qa, pa);
            edges_b += rgb_distance(qb, pb);
            pa = qa;
            pb = qb;
        }
        let covered = if !differs {
            None
        } else if edges_b <= 24 && edges_a > edges_b + 48 {
            Some(true)
        } else if edges_a <= 24 && edges_b > edges_a + 48 {
            Some(false)
        } else {
            None
        };
        ScrollerRow {
            differs,
            covered,
            brighter: brighter > 0,
            sharper: edges_b + 24 < edges_a,
            left: x0,
            support: 0,
        }
    }
}
