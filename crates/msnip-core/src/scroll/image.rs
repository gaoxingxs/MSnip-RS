//! Pure-Rust RGBA8 image abstraction and core scroll geometry primitives.
//!
//! All coordinates use a top-left origin (`x` right, `y` down), matching
//! [`crate::geometry`] and the CoreGraphics pixel layout after top-left normalization.

use std::ops::Range;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::geometry::PixelSampler;

/// Scroll stitching orientation (vertical or horizontal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollStitchAxis {
    #[default]
    Vertical,
    Horizontal,
}

impl ScrollStitchAxis {
    pub const ALL: [Self; 2] = [Self::Vertical, Self::Horizontal];
}

/// Axis-aligned pixel rectangle within a frame or stitched canvas (top-left origin).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ScrollPixelRect {
    pub x: Range<usize>,
    pub y: Range<usize>,
}

impl ScrollPixelRect {
    #[inline]
    pub const fn new(x: Range<usize>, y: Range<usize>) -> Self {
        Self { x, y }
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.x.len()
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.y.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.x.is_empty() || self.y.is_empty()
    }

    #[inline]
    pub fn overlaps_x(&self, cols: &Range<usize>) -> bool {
        !self.x.is_empty()
            && !cols.is_empty()
            && self.x.start < cols.end
            && cols.start < self.x.end
    }

    #[inline]
    pub fn overlaps_y(&self, rows: &Range<usize>) -> bool {
        !self.y.is_empty()
            && !rows.is_empty()
            && self.y.start < rows.end
            && rows.start < self.y.end
    }

    #[inline]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.overlaps_x(&other.x) && self.overlaps_y(&other.y)
    }
}

/// Pure-Rust tightly packed 8-bit-per-channel RGBA image buffer.
///
/// Mirrors the `CGImage` operations required across all 18 MSnip scroll modules
/// (`crop`, `rotate_90_cw`, `rotate_90_ccw`, `paste`, `fill_rect`, `copy_rows`,
/// `row_slice`, and nearest/bilinear scaling for preview rendering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    /// `true` if RGB channels are premultiplied by alpha (`premultipliedLast`),
    /// `false` for straight RGBA8.
    pub premultiplied: bool,
}

impl RgbaFrame {
    /// Construct a straight RGBA8 frame, validating non-zero dimensions and exact byte length.
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Option<Self> {
        Self::with_alpha_mode(width, height, pixels, false)
    }

    /// Construct a premultiplied RGBA8 frame, validating non-zero dimensions and exact byte length.
    pub fn new_premultiplied(width: usize, height: usize, pixels: Vec<u8>) -> Option<Self> {
        Self::with_alpha_mode(width, height, pixels, true)
    }

    /// Construct a frame with explicit premultiplied-alpha metadata.
    pub fn with_alpha_mode(
        width: usize,
        height: usize,
        pixels: Vec<u8>,
        premultiplied: bool,
    ) -> Option<Self> {
        let expected = width.checked_mul(height)?.checked_mul(4)?;
        if width == 0 || height == 0 || pixels.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels,
            premultiplied,
        })
    }

    /// Allocate a frame filled with a uniform RGBA color.
    pub fn filled(width: usize, height: usize, rgba: [u8; 4]) -> Option<Self> {
        let pixel_count = width.checked_mul(height)?;
        if width == 0 || height == 0 {
            return None;
        }
        let mut pixels = Vec::with_capacity(pixel_count.checked_mul(4)?);
        for _ in 0..pixel_count {
            pixels.extend_from_slice(&rgba);
        }
        Some(Self {
            width,
            height,
            pixels,
            premultiplied: false,
        })
    }

    /// Allocate a zero-filled (transparent black) frame.
    pub fn blank(width: usize, height: usize) -> Option<Self> {
        let byte_len = width.checked_mul(height)?.checked_mul(4)?;
        if width == 0 || height == 0 {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels: vec![0; byte_len],
            premultiplied: false,
        })
    }

    /// Convert a strided BGRA8 buffer (e.g. from ScreenCaptureKit / DXGI / Wayland shm)
    /// into a tightly packed RGBA8 `RgbaFrame`.
    pub fn from_bgra(
        width: usize,
        height: usize,
        bytes_per_row: usize,
        data: &[u8],
        premultiplied: bool,
    ) -> Option<Self> {
        let row_bytes = width.checked_mul(4)?;
        if width == 0 || height == 0 || bytes_per_row < row_bytes {
            return None;
        }
        let min_len = (height - 1).checked_mul(bytes_per_row)?.checked_add(row_bytes)?;
        if data.len() < min_len {
            return None;
        }
        let mut pixels = vec![0u8; row_bytes.checked_mul(height)?];
        for y in 0..height {
            let src_row = &data[y * bytes_per_row..y * bytes_per_row + row_bytes];
            let dst_row = &mut pixels[y * row_bytes..(y + 1) * row_bytes];
            for (src_px, dst_px) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = src_px[3];
            }
        }
        Some(Self {
            width,
            height,
            pixels,
            premultiplied,
        })
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.width
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.height
    }

    #[inline]
    pub fn bytes_per_row(&self) -> usize {
        self.width * 4
    }

    #[inline]
    pub fn storage_bytes(&self) -> usize {
        self.pixels.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Immutable byte slice for row `y` (`width * 4` bytes).
    #[inline]
    pub fn row_slice(&self, y: usize) -> &[u8] {
        let rb = self.bytes_per_row();
        let start = y * rb;
        &self.pixels[start..start + rb]
    }

    /// Mutable byte slice for row `y` (`width * 4` bytes).
    #[inline]
    pub fn row_slice_mut(&mut self, y: usize) -> &mut [u8] {
        let rb = self.bytes_per_row();
        let start = y * rb;
        &mut self.pixels[start..start + rb]
    }

    /// Read RGB channels at `(x, y)` with coordinates clamped to image bounds,
    /// matching [`PixelSampler::sample_rgb`].
    #[inline]
    pub fn sample_rgb(&self, x: i32, y: i32) -> (i32, i32, i32) {
        if self.width == 0 || self.height == 0 {
            return (128, 128, 128);
        }
        let cx = x.clamp(0, self.width as i32 - 1) as usize;
        let cy = y.clamp(0, self.height as i32 - 1) as usize;
        let offset = (cy * self.width + cx) * 4;
        (
            self.pixels[offset] as i32,
            self.pixels[offset + 1] as i32,
            self.pixels[offset + 2] as i32,
        )
    }

    /// Read RGBA pixel at `(x, y)` (in bounds).
    #[inline]
    pub fn pixel_rgba(&self, x: usize, y: usize) -> [u8; 4] {
        let offset = (y * self.width + x) * 4;
        [
            self.pixels[offset],
            self.pixels[offset + 1],
            self.pixels[offset + 2],
            self.pixels[offset + 3],
        ]
    }

    /// Write RGBA pixel at `(x, y)` if in bounds.
    #[inline]
    pub fn set_pixel(&mut self, x: usize, y: usize, rgba: [u8; 4]) {
        if x < self.width && y < self.height {
            let offset = (y * self.width + x) * 4;
            self.pixels[offset..offset + 4].copy_from_slice(&rgba);
        }
    }

    /// Create a [`PixelSampler`] backed by a copy of this frame's pixels.
    pub fn to_pixel_sampler(&self) -> PixelSampler {
        PixelSampler::from_rgba(
            self.width,
            self.height,
            self.bytes_per_row(),
            Arc::from(self.pixels.as_slice()),
        )
    }

    /// Copy full-width horizontal row range `rows` into a new detached `RgbaFrame`.
    /// Uses a single contiguous slice copy.
    pub fn copy_rows(&self, rows: Range<usize>) -> Option<Self> {
        let start = rows.start.min(self.height);
        let end = rows.end.min(self.height);
        if start >= end || self.width == 0 {
            return None;
        }
        let rb = self.bytes_per_row();
        let pixels = self.pixels[start * rb..end * rb].to_vec();
        Some(Self {
            width: self.width,
            height: end - start,
            pixels,
            premultiplied: self.premultiplied,
        })
    }

    /// Crop sub-rectangle `(x, y, width, height)` (clamped to frame bounds, like `CGImage.cropping(to:)`).
    pub fn crop(&self, x: usize, y: usize, width: usize, height: usize) -> Option<Self> {
        if width == 0 || height == 0 || x >= self.width || y >= self.height {
            return None;
        }
        let cw = width.min(self.width - x);
        let ch = height.min(self.height - y);
        if cw == 0 || ch == 0 {
            return None;
        }
        if x == 0 && cw == self.width {
            return self.copy_rows(y..y + ch);
        }
        let src_rb = self.bytes_per_row();
        let dst_rb = cw * 4;
        let mut pixels = vec![0u8; dst_rb * ch];
        for row in 0..ch {
            let src_start = (y + row) * src_rb + x * 4;
            let dst_start = row * dst_rb;
            pixels[dst_start..dst_start + dst_rb]
                .copy_from_slice(&self.pixels[src_start..src_start + dst_rb]);
        }
        Some(Self {
            width: cw,
            height: ch,
            pixels,
            premultiplied: self.premultiplied,
        })
    }

    /// Crop a [`ScrollPixelRect`].
    pub fn crop_rect(&self, rect: &ScrollPixelRect) -> Option<Self> {
        self.crop(rect.x.start, rect.y.start, rect.width(), rect.height())
    }

    /// Lossless 90° clockwise rotation (`dst_w = src_h`, `dst_h = src_w`).
    ///
    /// Maps top-left pixel `(x, y)` to `(src_h - 1 - y, x)`, matching
    /// `ImageTransform.rotateClockwise90` in MSnip Swift.
    pub fn rotate_90_cw(&self) -> Option<Self> {
        if self.is_empty() {
            return None;
        }
        let dst_w = self.height;
        let dst_h = self.width;
        let mut pixels = vec![0u8; self.pixels.len()];
        for sy in 0..self.height {
            let dx = self.height - 1 - sy;
            let src_row = self.row_slice(sy);
            for sx in 0..self.width {
                let dy = sx;
                let src_off = sx * 4;
                let dst_off = (dy * dst_w + dx) * 4;
                pixels[dst_off..dst_off + 4].copy_from_slice(&src_row[src_off..src_off + 4]);
            }
        }
        Some(Self {
            width: dst_w,
            height: dst_h,
            pixels,
            premultiplied: self.premultiplied,
        })
    }

    /// Lossless 90° counter-clockwise rotation (`dst_w = src_h`, `dst_h = src_w`).
    ///
    /// Exact pixel inverse of [`Self::rotate_90_cw`]: maps `(x, y)` to `(y, src_w - 1 - x)`.
    pub fn rotate_90_ccw(&self) -> Option<Self> {
        if self.is_empty() {
            return None;
        }
        let dst_w = self.height;
        let dst_h = self.width;
        let mut pixels = vec![0u8; self.pixels.len()];
        for sy in 0..self.height {
            let dx = sy;
            let src_row = self.row_slice(sy);
            for sx in 0..self.width {
                let dy = self.width - 1 - sx;
                let src_off = sx * 4;
                let dst_off = (dy * dst_w + dx) * 4;
                pixels[dst_off..dst_off + 4].copy_from_slice(&src_row[src_off..src_off + 4]);
            }
        }
        Some(Self {
            width: dst_w,
            height: dst_h,
            pixels,
            premultiplied: self.premultiplied,
        })
    }

    /// Blit the entirety of `src` into `self` at top-left `(dst_x, dst_y)`, clipping safely to bounds.
    pub fn paste(&mut self, src: &Self, dst_x: usize, dst_y: usize) {
        self.paste_region(src, 0, 0, src.width, src.height, dst_x, dst_y);
    }

    /// Blit a sub-rectangle `(src_x, src_y, width, height)` of `src` into `self` at `(dst_x, dst_y)`
    /// without allocating an intermediate cropped image.
    #[allow(clippy::too_many_arguments)]
    pub fn paste_region(
        &mut self,
        src: &Self,
        src_x: usize,
        src_y: usize,
        width: usize,
        height: usize,
        dst_x: usize,
        dst_y: usize,
    ) {
        if src_x >= src.width
            || src_y >= src.height
            || dst_x >= self.width
            || dst_y >= self.height
            || width == 0
            || height == 0
        {
            return;
        }
        let copy_w = width.min(src.width - src_x).min(self.width - dst_x);
        let copy_h = height.min(src.height - src_y).min(self.height - dst_y);
        if copy_w == 0 || copy_h == 0 {
            return;
        }
        let src_rb = src.bytes_per_row();
        let dst_rb = self.bytes_per_row();
        let copy_bytes = copy_w * 4;
        for row in 0..copy_h {
            let s = (src_y + row) * src_rb + src_x * 4;
            let d = (dst_y + row) * dst_rb + dst_x * 4;
            self.pixels[d..d + copy_bytes].copy_from_slice(&src.pixels[s..s + copy_bytes]);
        }
    }

    /// Fill rectangle `(x, y, width, height)` with a solid RGBA color (clipped to bounds).
    pub fn fill_rect(&mut self, x: usize, y: usize, width: usize, height: usize, rgba: [u8; 4]) {
        if x >= self.width || y >= self.height || width == 0 || height == 0 {
            return;
        }
        let fill_w = width.min(self.width - x);
        let fill_h = height.min(self.height - y);
        let rb = self.bytes_per_row();
        for row in 0..fill_h {
            let start = (y + row) * rb + x * 4;
            let slice = &mut self.pixels[start..start + fill_w * 4];
            for px in slice.as_chunks_mut::<4>().0 {
                *px = rgba;
            }
        }
    }

    /// Resize the frame to `(dst_w, dst_h)` using exact copy when unchanged or bilinear resampling.
    pub fn scale_to(&self, dst_w: usize, dst_h: usize) -> Option<Self> {
        if self.is_empty() || dst_w == 0 || dst_h == 0 {
            return None;
        }
        if dst_w == self.width && dst_h == self.height {
            return Some(self.clone());
        }
        let mut pixels = vec![0u8; dst_w.checked_mul(dst_h)?.checked_mul(4)?];
        let x_scale = self.width as f64 / dst_w as f64;
        let y_scale = self.height as f64 / dst_h as f64;
        let max_x = self.width - 1;
        let max_y = self.height - 1;

        for dy in 0..dst_h {
            let fy = ((dy as f64 + 0.5) * y_scale - 0.5).clamp(0.0, max_y as f64);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(max_y);
            let wy = fy - y0 as f64;
            let wy0 = 1.0 - wy;

            let row0 = self.row_slice(y0);
            let row1 = self.row_slice(y1);
            let dst_row = &mut pixels[dy * dst_w * 4..(dy + 1) * dst_w * 4];

            for dx in 0..dst_w {
                let fx = ((dx as f64 + 0.5) * x_scale - 0.5).clamp(0.0, max_x as f64);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(max_x);
                let wx = fx - x0 as f64;
                let wx0 = 1.0 - wx;

                let w00 = wx0 * wy0;
                let w10 = wx * wy0;
                let w01 = wx0 * wy;
                let w11 = wx * wy;

                let o0 = x0 * 4;
                let o1 = x1 * 4;
                let dst = &mut dst_row[dx * 4..dx * 4 + 4];
                for c in 0..4 {
                    let v = row0[o0 + c] as f64 * w00
                        + row0[o1 + c] as f64 * w10
                        + row1[o0 + c] as f64 * w01
                        + row1[o1 + c] as f64 * w11;
                    dst[c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        Some(Self {
            width: dst_w,
            height: dst_h,
            pixels,
            premultiplied: self.premultiplied,
        })
    }
}
