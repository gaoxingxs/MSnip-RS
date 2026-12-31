//! WYSIWYG 2D annotation rendering, blur/mosaic effects, backdrop beautification,
//! quick watermarks, lossless pixel transforms, and multi-format export encoding.

pub mod annotations;
pub mod cards;
pub mod effects;
pub mod export;
pub mod html_card;
pub mod redaction;
pub mod text;

use std::sync::Arc;

use msnip_core::{
    Annotation, BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    Point, Rect, RgbSampler, WatermarkStyle,
};
use tiny_skia::{Pixmap, PremultipliedColorU8};

pub use annotations::{draw_annotations, draw_single};
pub use cards::{
    decode_png_rgba_bytes, looks_like_code, make_thumbnail, render_color_pin_card,
    render_text_pin_card,
};
pub use effects::{apply_backdrop, apply_corner_radius, draw_watermark};
pub use export::{encode_png_bytes, encode_with_fallback};
pub use html_card::{decode_image_bytes_rgba, decode_image_file_rgba, render_html_pin_card};
pub use redaction::{
    NormalizedOrigin, RedactionMask, RedactionOptions, RedactionStyle, apply_redaction_annotations,
    build_redaction_annotations, build_vision_redaction_annotations, normalized_to_logical_rect,
    normalized_to_pixel_rect, redact_image, redact_normalized_rects_in_place,
    redact_pixel_rects_in_place, redact_rgba_in_place, redact_vision_boxes, resolve_mask_rect,
    sample_surrounding_fill_color,
};
pub use text::{measure_text, purge_text_caches};

/// Owned straight-alpha RGBA8 image with display scale factor.
#[derive(Debug, Clone, PartialEq)]
pub struct RgbaImage {
    pub width: usize,
    pub height: usize,
    pub scale_factor: f64,
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    pub fn from_pixmap(pixmap: &Pixmap, scale_factor: f64) -> Self {
        let width = pixmap.width() as usize;
        let height = pixmap.height() as usize;
        let mut rgba = Vec::with_capacity(width * height * 4);
        for px in pixmap.pixels() {
            let c = px.demultiply();
            rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
        Self {
            width,
            height,
            scale_factor: scale_factor.max(1.0),
            rgba,
        }
    }

    pub fn to_pixmap(&self) -> Option<Pixmap> {
        let mut pm = Pixmap::new(self.width as u32, self.height as u32)?;
        for (src, dst) in self.rgba.chunks_exact(4).zip(pm.pixels_mut().iter_mut()) {
            let a = src[3] as u32;
            let r = (src[0] as u32 * a + 127) / 255;
            let g = (src[1] as u32 * a + 127) / 255;
            let b = (src[2] as u32 * a + 127) / 255;
            if let Some(p) = PremultipliedColorU8::from_rgba(r as u8, g as u8, b as u8, src[3]) {
                *dst = p;
            }
        }
        Some(pm)
    }

    /// Lossless 90° clockwise rotation.
    pub fn rotate_cw90(&self) -> Self {
        let (sw, sh) = (self.width, self.height);
        let (dw, dh) = (sh, sw);
        let mut out = vec![0u8; dw * dh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let src = (y * sw + x) * 4;
                let nx = sh - 1 - y;
                let ny = x;
                let dst = (ny * dw + nx) * 4;
                out[dst..dst + 4].copy_from_slice(&self.rgba[src..src + 4]);
            }
        }
        Self {
            width: dw,
            height: dh,
            scale_factor: self.scale_factor,
            rgba: out,
        }
    }

    /// Lossless vertical flip (top-bottom mirror).
    pub fn flip_vertical(&self) -> Self {
        if self.width == 0 || self.height == 0 {
            return self.clone();
        }
        let mut out = vec![0u8; self.rgba.len()];
        let row_bytes = self.width * 4;
        for y in 0..self.height {
            let src = &self.rgba[y * row_bytes..(y + 1) * row_bytes];
            let dst = &mut out[(self.height - 1 - y) * row_bytes..(self.height - y) * row_bytes];
            dst.copy_from_slice(src);
        }
        Self {
            width: self.width,
            height: self.height,
            scale_factor: self.scale_factor,
            rgba: out,
        }
    }

    /// Lossless 90° counter-clockwise rotation (exact inverse of `rotate_cw90`).
    pub fn rotate_ccw90(&self) -> Self {
        let (sw, sh) = (self.width, self.height);
        let (dw, dh) = (sh, sw);
        let mut out = vec![0u8; dw * dh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let src = (y * sw + x) * 4;
                let nx = y;
                let ny = sw - 1 - x;
                let dst = (ny * dw + nx) * 4;
                out[dst..dst + 4].copy_from_slice(&self.rgba[src..src + 4]);
            }
        }
        Self {
            width: dw,
            height: dh,
            scale_factor: self.scale_factor,
            rgba: out,
        }
    }

    /// Lossless horizontal flip.
    pub fn flip_horizontal(&self) -> Self {
        let (w, h) = (self.width, self.height);
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let src = (y * w + x) * 4;
                let dst = (y * w + (w - 1 - x)) * 4;
                out[dst..dst + 4].copy_from_slice(&self.rgba[src..src + 4]);
            }
        }
        Self {
            width: w,
            height: h,
            scale_factor: self.scale_factor,
            rgba: out,
        }
    }
}

/// Complete specification for baking a selection + annotations + effects into an export image.
#[derive(Debug, Clone)]
pub struct ExportRequest<'a> {
    pub sampler: &'a dyn RgbSampler,
    pub selection: Rect,
    pub image_scale: f64,
    pub annotations: &'a [Arc<Annotation>],
    pub corner_radius_pt: f64,
    pub backdrop_style: BackdropStyle,
    pub backdrop_aspect_ratio: BackdropAspectRatio,
    pub watermark_style: WatermarkStyle,
    pub watermark_text: &'a str,
    pub watermark_opacity: f64,
    pub watermark_size_scale: f64,
}

impl<'a> ExportRequest<'a> {
    pub fn simple(
        sampler: &'a dyn RgbSampler,
        selection: Rect,
        image_scale: f64,
        annotations: &'a [Arc<Annotation>],
    ) -> Self {
        Self {
            sampler,
            selection,
            image_scale,
            annotations,
            corner_radius_pt: 0.0,
            backdrop_style: BackdropStyle::None,
            backdrop_aspect_ratio: BackdropAspectRatio::Auto,
            watermark_style: WatermarkStyle::None,
            watermark_text: "",
            watermark_opacity: CaptureWatermarkConfig::DEFAULT_OPACITY,
            watermark_size_scale: CaptureWatermarkConfig::DEFAULT_SIZE_SCALE,
        }
    }
}

/// Bakes a logical-coordinate selection + vector annotations + corner radius +
/// quick watermark + gradient backdrop into a crisp `RgbaImage`.
///
/// `selection` and annotation coordinates are in virtual-desktop logical points.
/// `image_scale` is output pixels per logical point (for mixed-DPI desktops the
/// caller picks it from the screens the selection intersects). `sampler` is
/// expected to expose scaled coordinates: `logical * image_scale`.
pub fn bake_export_image(req: &ExportRequest<'_>) -> Option<RgbaImage> {
    let s = req.image_scale.max(1.0);
    let sw = req.sampler.width() as f64;
    let sh = req.sampler.height() as f64;
    let x0 = (req.selection.min_x() * s).round().clamp(0.0, sw) as usize;
    let y0 = (req.selection.min_y() * s).round().clamp(0.0, sh) as usize;
    let x1 = (req.selection.max_x() * s).round().clamp(0.0, sw) as usize;
    let y1 = (req.selection.max_y() * s).round().clamp(0.0, sh) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let out_w = x1 - x0;
    let out_h = y1 - y0;

    // Fast zero-redraw path when there are no annotations/effects
    if req.annotations.is_empty()
        && req.corner_radius_pt <= 0.5
        && req.backdrop_style == BackdropStyle::None
        && req.watermark_style == WatermarkStyle::None
    {
        let mut rgba = Vec::with_capacity(out_w * out_h * 4);
        for py in y0..y1 {
            for px in x0..x1 {
                let (r, g, b) = req.sampler.sample_rgb(px as i32, py as i32);
                rgba.extend_from_slice(&[r as u8, g as u8, b as u8, 255]);
            }
        }
        return Some(RgbaImage {
            width: out_w,
            height: out_h,
            scale_factor: s,
            rgba,
        });
    }

    let mut pixmap = Pixmap::new(out_w as u32, out_h as u32)?;
    let pixels = pixmap.pixels_mut();
    for y in 0..out_h {
        let row = y * out_w;
        for x in 0..out_w {
            let (r, g, b) = req.sampler.sample_rgb((x0 + x) as i32, (y0 + y) as i32);
            if let Some(pm) = PremultipliedColorU8::from_rgba(r as u8, g as u8, b as u8, 255) {
                pixels[row + x] = pm;
            }
        }
    }

    // 1) Vector annotations in logical coordinates, scaled into output pixels
    let viewport_origin = Point::new(x0 as f64 / s, y0 as f64 / s);
    draw_annotations(
        &mut pixmap.as_mut(),
        req.annotations,
        None,
        None,
        Some(req.sampler),
        viewport_origin,
        s,
    );

    // 2) Quick watermark above annotations, inside corner radius
    if req.watermark_style != WatermarkStyle::None {
        let scaled_sel = Rect::new(x0 as f64, y0 as f64, out_w as f64, out_h as f64);
        let is_dark = CaptureWatermarkConfig::estimate_is_dark(req.sampler, scaled_sel);
        let eff_corner = if req.backdrop_style == BackdropStyle::None {
            req.corner_radius_pt
        } else if req.corner_radius_pt > 0.5 {
            req.corner_radius_pt
        } else {
            12.0
        };
        draw_watermark(
            &mut pixmap.as_mut(),
            req.watermark_text,
            req.watermark_style,
            s,
            is_dark,
            req.watermark_opacity,
            req.watermark_size_scale,
            eff_corner,
        );
    }

    // 3) Corner radius clip (when no backdrop; backdrop clips internally)
    if req.backdrop_style == BackdropStyle::None && req.corner_radius_pt > 0.5 {
        apply_corner_radius(&mut pixmap.as_mut(), req.corner_radius_pt * s);
    }

    // 4) Optional gradient backdrop beautifier
    let final_pm = if req.backdrop_style != BackdropStyle::None {
        apply_backdrop(
            &pixmap,
            req.backdrop_style,
            s,
            req.corner_radius_pt,
            req.backdrop_aspect_ratio,
            if req.watermark_style == WatermarkStyle::None {
                req.watermark_text
            } else {
                ""
            },
        )
        .unwrap_or(pixmap)
    } else {
        pixmap
    };

    Some(RgbaImage::from_pixmap(&final_pm, s))
}

/// Convenience helper: bake and encode directly into target format bytes.
pub fn bake_and_encode(
    req: &ExportRequest<'_>,
    format: CaptureExportFormat,
    export_at_1x: bool,
) -> Option<(Vec<u8>, CaptureExportFormat, usize, usize)> {
    let img = bake_export_image(req)?;
    let (bytes, actual) = encode_with_fallback(&img, format, export_at_1x)?;
    Some((bytes, actual, img.width, img.height))
}
