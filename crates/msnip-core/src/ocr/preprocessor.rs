//! Pure-Rust OCR image preprocessing (adaptive upscaling, same-color border
//! padding with vertical-only padding for unscaled tall images, gentle 3x3
//! Laplacian sharpening, and contrast/sharpen enhancement) plus `OCRStripPlanner`
//! for slicing ultra-tall/wide images (aspect ratio > 6) into overlapping strips.
//!
//! 1:1 port of `OCRImagePreprocessor.swift`.

use std::ops::Range;
use std::sync::Arc;

use crate::geometry::{PixelSampler, Rect};
use crate::ocr::formatter::OCRLineObservation;

/// Owned tightly-packed 8-bit sRGB RGBA pixel buffer (top-left origin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    /// Creates an RGBA image filled with a uniform color.
    pub fn new_solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let px = (width as usize).saturating_mul(height as usize);
        let mut data = Vec::with_capacity(px.saturating_mul(4));
        for _ in 0..px {
            data.extend_from_slice(&rgba);
        }
        Self {
            width,
            height,
            data,
        }
    }

    /// Creates an RGBA image from tightly-packed RGBA8 bytes.
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        if data.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            data,
        })
    }

    /// Extracts tightly-packed RGBA8 bytes from a `PixelSampler`.
    pub fn from_pixel_sampler(sampler: &PixelSampler) -> Option<Self> {
        let w = sampler.width();
        let h = sampler.height();
        if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
            return None;
        }
        let total = w.checked_mul(h)?.checked_mul(4)?;
        let mut data = vec![255u8; total];
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = sampler.sample_rgb(x as i32, y as i32);
                let off = (y * w + x) * 4;
                data[off] = r.clamp(0, 255) as u8;
                data[off + 1] = g.clamp(0, 255) as u8;
                data[off + 2] = b.clamp(0, 255) as u8;
                data[off + 3] = 255;
            }
        }
        Some(Self {
            width: w as u32,
            height: h as u32,
            data,
        })
    }

    pub fn to_pixel_sampler(&self) -> PixelSampler {
        PixelSampler::from_rgba(
            self.width as usize,
            self.height as usize,
            self.width as usize * 4,
            Arc::from(self.data.as_slice()),
        )
    }

    #[inline]
    pub fn sample_rgb(&self, px: i32, py: i32) -> (u8, u8, u8) {
        if self.width == 0 || self.height == 0 {
            return (128, 128, 128);
        }
        let cx = px.clamp(0, self.width as i32 - 1) as usize;
        let cy = py.clamp(0, self.height as i32 - 1) as usize;
        let off = (cy * self.width as usize + cx) * 4;
        (self.data[off], self.data[off + 1], self.data[off + 2])
    }

    #[inline]
    pub fn sample_rgba(&self, px: i32, py: i32) -> [u8; 4] {
        if self.width == 0 || self.height == 0 {
            return [128, 128, 128, 255];
        }
        let cx = px.clamp(0, self.width as i32 - 1) as usize;
        let cy = py.clamp(0, self.height as i32 - 1) as usize;
        let off = (cy * self.width as usize + cx) * 4;
        [
            self.data[off],
            self.data[off + 1],
            self.data[off + 2],
            self.data[off + 3],
        ]
    }

    /// Fills a top-left origin pixel rectangle with `rgba` (clamped to image bounds).
    pub fn fill_rect(&mut self, rect: Rect, rgba: [u8; 4]) {
        if self.width == 0 || self.height == 0 || rect.is_empty() {
            return;
        }
        let x0 = (rect.min_x().floor() as i64).clamp(0, self.width as i64) as usize;
        let y0 = (rect.min_y().floor() as i64).clamp(0, self.height as i64) as usize;
        let x1 = (rect.max_x().ceil() as i64).clamp(0, self.width as i64) as usize;
        let y1 = (rect.max_y().ceil() as i64).clamp(0, self.height as i64) as usize;
        let w = self.width as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                let off = (y * w + x) * 4;
                self.data[off..off + 4].copy_from_slice(&rgba);
            }
        }
    }

    /// Crops a top-left origin pixel rectangle from the image.
    pub fn crop(&self, rect: Rect) -> Option<Self> {
        if self.width == 0 || self.height == 0 || rect.is_empty() {
            return None;
        }
        let x0 = (rect.min_x().floor() as i64).clamp(0, self.width as i64) as usize;
        let y0 = (rect.min_y().floor() as i64).clamp(0, self.height as i64) as usize;
        let x1 = (rect.max_x().ceil() as i64).clamp(0, self.width as i64) as usize;
        let y1 = (rect.max_y().ceil() as i64).clamp(0, self.height as i64) as usize;
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let cw = x1 - x0;
        let ch = y1 - y0;
        let src_stride = self.width as usize * 4;
        let dst_stride = cw * 4;
        let mut out = vec![0u8; dst_stride * ch];
        for row in 0..ch {
            let src_off = (y0 + row) * src_stride + x0 * 4;
            let dst_off = row * dst_stride;
            out[dst_off..dst_off + dst_stride]
                .copy_from_slice(&self.data[src_off..src_off + dst_stride]);
        }
        Some(Self {
            width: cw as u32,
            height: ch as u32,
            data: out,
        })
    }
}

/// Result of OCR image preprocessing: enhanced buffer, applied upscale factor,
/// and the original content's normalized rect (Vision bottom-left `0..1`) for
/// mapping OCR boxes back to the unpadded source image.
#[derive(Debug, Clone, PartialEq)]
pub struct OCRPreprocessedImage {
    pub image: RgbaImage,
    pub upscale_factor: f64,
    /// Original content rectangle inside the preprocessed image (Vision bottom-left `0..1`).
    pub content_normalized_rect: Rect,
}

impl OCRPreprocessedImage {
    /// Maps a normalized Vision bounding box (bottom-left `0..1`) from the
    /// preprocessed image back into original source normalized coordinates.
    pub fn map_box_back(&self, rect: Rect) -> Rect {
        let cw = self.content_normalized_rect.width.max(0.0001);
        let ch = self.content_normalized_rect.height.max(0.0001);
        let x0 = (rect.min_x() - self.content_normalized_rect.min_x()) / cw;
        let y0 = (rect.min_y() - self.content_normalized_rect.min_y()) / ch;
        let x1 = (rect.max_x() - self.content_normalized_rect.min_x()) / cw;
        let y1 = (rect.max_y() - self.content_normalized_rect.min_y()) / ch;
        let cx0 = x0.clamp(0.0, 1.0);
        let cy0 = y0.clamp(0.0, 1.0);
        let cx1 = x1.clamp(cx0, 1.0);
        let cy1 = y1.clamp(cy0, 1.0);
        Rect::new(cx0, cy0, (cx1 - cx0).max(0.001), (cy1 - cy0).max(0.001))
    }
}

/// Pure-Rust OCR image enhancement pipeline:
/// 1. Adaptive 1.5x~2.5x high-quality bicubic upscaling (capped at 2400px long side).
/// 2. Median border background sampling + 16~32px same-color padding (vertical-only
///    padding for unscaled tall images where `height >= 2 * width`, avoiding OCR line drops).
/// 3. Gentle 3x3 Laplacian edge sharpening when upscaled (`scale > 1.05`).
pub struct OCRImagePreprocessor;

impl OCRImagePreprocessor {
    pub const MAX_OUT_DIM: f64 = 2400.0;

    pub fn prepare(source: &RgbaImage) -> OCRPreprocessedImage {
        let src_w = source.width as usize;
        let src_h = source.height as usize;
        if src_w < 4 || src_h < 4 {
            return OCRPreprocessedImage {
                image: source.clone(),
                upscale_factor: 1.0,
                content_normalized_rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            };
        }

        let long_side = src_w.max(src_h);
        let short_side = src_w.min(src_h);
        let raw_scale: f64 = if short_side < 90 || long_side < 420 {
            2.5
        } else if short_side < 280 || long_side < 1100 {
            2.0
        } else if long_side < 1700 {
            1.5
        } else {
            1.0
        };
        let capped_scale = raw_scale.min((Self::MAX_OUT_DIM / long_side as f64).max(1.0));
        let scaled_w = src_w.max((src_w as f64 * capped_scale).round() as usize);
        let scaled_h = src_h.max((src_h as f64 * capped_scale).round() as usize);
        let pad = ((scaled_w.min(scaled_h) as f64 * 0.08).round() as usize).clamp(16, 32);

        // Unscaled tall images only pad top & bottom: adding horizontal padding
        // causes Vision/OCR to drop over half of the lines on tall narrow captures.
        let pad_x = if capped_scale <= 1.05 && src_h >= src_w * 2 {
            0
        } else {
            pad
        };
        let pad_y = pad;

        let out_w = scaled_w + pad_x * 2;
        let out_h = scaled_h + pad_y * 2;
        let bg = Self::sample_border_background(source);

        let mut canvas = RgbaImage::new_solid(out_w as u32, out_h as u32, [bg[0], bg[1], bg[2], 255]);
        blit_resampled(source, &mut canvas, pad_x, pad_y, scaled_w, scaled_h);

        let norm_rect = Rect::new(
            pad_x as f64 / out_w as f64,
            pad_y as f64 / out_h as f64,
            scaled_w as f64 / out_w as f64,
            scaled_h as f64 / out_h as f64,
        );

        let final_img = if capped_scale > 1.05 {
            Self::apply_gentle_sharpen(&canvas)
        } else {
            canvas
        };

        OCRPreprocessedImage {
            image: final_img,
            upscale_factor: capped_scale,
            content_normalized_rect: norm_rect,
        }
    }

    /// Samples 32 evenly spaced border points and returns the median RGB color.
    pub fn sample_border_background(source: &RgbaImage) -> [u8; 3] {
        let w = source.width as i32;
        let h = source.height as i32;
        if w <= 1 || h <= 1 {
            return [255, 255, 255];
        }
        let mut rs = Vec::with_capacity(32);
        let mut gs = Vec::with_capacity(32);
        let mut bs = Vec::with_capacity(32);
        let steps = 8;
        for i in 0..steps {
            let x = (w - 1) * i / (steps - 1);
            let y = (h - 1) * i / (steps - 1);
            for (px, py) in [(x, 0), (x, h - 1), (0, y), (w - 1, y)] {
                let (r, g, b) = source.sample_rgb(px, py);
                rs.push(r);
                gs.push(g);
                bs.push(b);
            }
        }
        rs.sort_unstable();
        gs.sort_unstable();
        bs.sort_unstable();
        let mid = rs.len() / 2;
        [rs[mid], gs[mid], bs[mid]]
    }

    /// Gentle 3x3 Laplacian sharpening (`[0, -1, 0; -1, 12, -1; 0, -1, 0] / 8`)
    /// with edge extension and opaque alpha lock (`255`).
    pub fn apply_gentle_sharpen(image: &RgbaImage) -> RgbaImage {
        let w = image.width as usize;
        let h = image.height as usize;
        if w == 0 || h == 0 {
            return image.clone();
        }
        let mut out = vec![255u8; w * h * 4];
        let src = &image.data;
        for y in 0..h {
            let ym1 = y.saturating_sub(1);
            let yp1 = (y + 1).min(h - 1);
            for x in 0..w {
                let xm1 = x.saturating_sub(1);
                let xp1 = (x + 1).min(w - 1);
                let c = (y * w + x) * 4;
                let up = (ym1 * w + x) * 4;
                let dn = (yp1 * w + x) * 4;
                let lt = (y * w + xm1) * 4;
                let rt = (y * w + xp1) * 4;
                for ch in 0..3 {
                    let sum = 12 * (src[c + ch] as i32)
                        - (src[up + ch] as i32)
                        - (src[dn + ch] as i32)
                        - (src[lt + ch] as i32)
                        - (src[rt + ch] as i32);
                    // Matches integer division rounding toward nearest / vImage floor behavior
                    let v = (sum + 4) >> 3;
                    out[c + ch] = v.clamp(0, 255) as u8;
                }
                out[c + 3] = 255;
            }
        }
        RgbaImage {
            width: image.width,
            height: image.height,
            data: out,
        }
    }

    /// Applies linear contrast enhancement around mid-gray followed by gentle
    /// Laplacian sharpening — intended for the enhanced pass of dual-pass
    /// sensitive-field OCR detection.
    pub fn apply_contrast_sharpen(image: &RgbaImage, contrast: f64) -> RgbaImage {
        let factor = contrast.clamp(0.5, 3.0);
        let mut boosted = image.clone();
        for px in boosted.data.as_chunks_mut::<4>().0 {
            for c in &mut px[0..3] {
                let v = ((*c as f64 - 128.0) * factor + 128.0).round();
                *c = v.clamp(0.0, 255.0) as u8;
            }
            px[3] = 255;
        }
        Self::apply_gentle_sharpen(&boosted)
    }

    /// Prepares a contrast-and-sharpen enhanced buffer suitable for dual-pass
    /// sensitive field redaction OCR.
    pub fn prepare_for_sensitive_pass(source: &RgbaImage) -> OCRPreprocessedImage {
        let mut prep = Self::prepare(source);
        prep.image = Self::apply_contrast_sharpen(&prep.image, 1.25);
        prep
    }
}

fn blit_resampled(
    src: &RgbaImage,
    dst: &mut RgbaImage,
    dst_x: usize,
    dst_y: usize,
    scaled_w: usize,
    scaled_h: usize,
) {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst.width as usize;

    if sw == scaled_w && sh == scaled_h {
        let row_bytes = sw * 4;
        for y in 0..sh {
            let s_off = y * row_bytes;
            let d_off = ((dst_y + y) * dw + dst_x) * 4;
            dst.data[d_off..d_off + row_bytes].copy_from_slice(&src.data[s_off..s_off + row_bytes]);
        }
        return;
    }

    // High-quality bilinear / Catmull-Rom cubic resampling
    let scale_x = sw as f64 / scaled_w as f64;
    let scale_y = sh as f64 / scaled_h as f64;

    let cubic_weight = |t: f64| -> f64 {
        let a = t.abs();
        if a < 1.0 {
            (1.5 * a - 2.5) * a * a + 1.0
        } else if a < 2.0 {
            ((-0.5 * a + 2.5) * a - 4.0) * a + 2.0
        } else {
            0.0
        }
    };

    for y in 0..scaled_h {
        let sy = (y as f64 + 0.5) * scale_y - 0.5;
        let iy = sy.floor() as i32;
        let fy = sy - iy as f64;
        let wy = [
            cubic_weight(fy + 1.0),
            cubic_weight(fy),
            cubic_weight(fy - 1.0),
            cubic_weight(fy - 2.0),
        ];

        for x in 0..scaled_w {
            let sx = (x as f64 + 0.5) * scale_x - 0.5;
            let ix = sx.floor() as i32;
            let fx = sx - ix as f64;
            let wx = [
                cubic_weight(fx + 1.0),
                cubic_weight(fx),
                cubic_weight(fx - 1.0),
                cubic_weight(fx - 2.0),
            ];

            let mut acc = [0.0f64; 3];
            for (ky, &w_y) in wy.iter().enumerate() {
                let py = (iy + ky as i32 - 1).clamp(0, sh as i32 - 1) as usize;
                for (kx, &w_x) in wx.iter().enumerate() {
                    let px = (ix + kx as i32 - 1).clamp(0, sw as i32 - 1) as usize;
                    let w = w_x * w_y;
                    let s_off = (py * sw + px) * 4;
                    acc[0] += src.data[s_off] as f64 * w;
                    acc[1] += src.data[s_off + 1] as f64 * w;
                    acc[2] += src.data[s_off + 2] as f64 * w;
                }
            }
            let d_off = ((dst_y + y) * dw + (dst_x + x)) * 4;
            dst.data[d_off] = acc[0].round().clamp(0.0, 255.0) as u8;
            dst.data[d_off + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            dst.data[d_off + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            dst.data[d_off + 3] = 255;
        }
    }
}

/// One slice of an ultra-long image along its long axis (`range` is the cropped
/// pixel range, `owned` is the non-overlapping ownership band so duplicate lines
/// in the overlap region are kept exactly once).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OCRStrip {
    pub range: Range<usize>,
    pub owned: Range<usize>,
}

impl OCRStrip {
    pub const fn new(range: Range<usize>, owned: Range<usize>) -> Self {
        Self { range, owned }
    }
}

/// Slices ultra-long images (`long_length > cross_length * MAX_ASPECT`) into
/// overlapping strips of aspect `STRIP_ASPECT` and maps/deduplicates observations
/// across strip boundaries.
pub struct OCRStripPlanner;

impl OCRStripPlanner {
    pub const MAX_ASPECT: usize = 6;
    pub const STRIP_ASPECT: usize = 4;
    pub const DEFAULT_OVERLAP: usize = 200;

    pub fn strips_default(long_length: usize, cross_length: usize) -> Vec<OCRStrip> {
        Self::strips(long_length, cross_length, Self::DEFAULT_OVERLAP)
    }

    pub fn strips(long_length: usize, cross_length: usize, overlap: usize) -> Vec<OCRStrip> {
        if long_length == 0 || cross_length == 0 || long_length <= cross_length.saturating_mul(Self::MAX_ASPECT) {
            return vec![OCRStrip::new(0..long_length, 0..long_length)];
        }
        let strip_length = (cross_length * Self::STRIP_ASPECT).max(overlap * 4);
        let step = strip_length.saturating_sub(overlap).max(1);
        let mut ranges: Vec<Range<usize>> = Vec::new();
        let mut start = 0usize;
        loop {
            let end = long_length.min(start + strip_length);
            ranges.push(end.saturating_sub(strip_length)..end);
            if end >= long_length {
                break;
            }
            start += step;
        }
        let n = ranges.len();
        ranges
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let lower = if i == 0 {
                    0
                } else {
                    (ranges[i - 1].end + r.start) / 2
                };
                let upper = if i + 1 == n {
                    long_length
                } else {
                    (r.end + ranges[i + 1].start) / 2
                };
                OCRStrip::new(r.clone(), lower..upper)
            })
            .collect()
    }

    /// Maps a strip-local Vision normalized rect (bottom-left `0..1`) back to
    /// full-image Vision normalized coordinates.
    pub fn map_box(rect: Rect, strip: Range<usize>, long_length: usize, vertical: bool) -> Rect {
        let total = long_length.max(1) as f64;
        let span = strip.len() as f64;
        if vertical {
            let bottom = total - strip.end as f64;
            Rect::new(
                rect.min_x(),
                (bottom + rect.min_y() * span) / total,
                rect.width,
                rect.height * span / total,
            )
        } else {
            Rect::new(
                (strip.start as f64 + rect.min_x() * span) / total,
                rect.min_y(),
                rect.width * span / total,
                rect.height,
            )
        }
    }

    /// Returns the pixel coordinate along the long axis (top-to-bottom for
    /// vertical images) of `rect`'s center.
    pub fn center_position(rect: Rect, long_length: usize, vertical: bool) -> isize {
        let total = long_length as f64;
        let coord = if vertical {
            (1.0 - rect.mid_y()) * total
        } else {
            rect.mid_x() * total
        };
        coord.floor() as isize
    }

    /// Maps observations from each strip back to full-image normalized coordinates
    /// and retains only observations whose center falls inside `strip.owned`,
    /// eliminating duplicate lines across overlapping strip boundaries.
    pub fn merge_strip_observations(
        strip_results: &[(OCRStrip, Vec<OCRLineObservation>)],
        long_length: usize,
        vertical: bool,
    ) -> Vec<OCRLineObservation> {
        let mut merged = Vec::new();
        for (strip, observations) in strip_results {
            for obs in observations {
                let full_box = Self::map_box(obs.rect, strip.range.clone(), long_length, vertical);
                let pos = Self::center_position(full_box, long_length, vertical);
                if pos >= 0 && strip.owned.contains(&(pos as usize)) {
                    merged.push(OCRLineObservation::new(full_box, obs.text.clone()));
                }
            }
        }
        merged
    }
}
