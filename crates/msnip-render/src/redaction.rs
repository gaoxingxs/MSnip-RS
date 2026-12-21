//! One-click sensitive redaction ("一键打码") pixel renderer and `AnnotationDocument` bridge.
//!
//! Operates directly on straight-alpha RGBA8 pixel buffers with zero temporary files,
//! supporting:
//! - [`RedactionStyle::Mosaic`]: block-averaged pixelation
//! - [`RedactionStyle::Solid`]: opaque or alpha-blended solid color fill
//! - [`RedactionStyle::Blur`]: 3-pass separable box blur (Gaussian approximation)
//! - [`RedactionStyle::AutoFill`]: robust histogram-median border color sampling for seamless masking
//!
//! Also provides helpers to convert detected sensitive boxes (normalized or pixel-space)
//! into [`msnip_core::Annotation`] objects and commit them into an [`AnnotationDocument`]
//! as a single atomic undoable transaction.

use std::sync::Arc;

use msnip_core::{
    Annotation, AnnotationDocument, AnnotationPayload, AnnotationStyle, Point, Rect, Rgba,
};

use crate::RgbaImage;
use crate::annotations::box_blur_rgba_3pass;

/// Coordinate origin for normalized `[0.0..=1.0]` bounding boxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NormalizedOrigin {
    /// `y = 0.0` is the top edge of the image (standard `msnip-core`, Tesseract, ZBar).
    #[default]
    TopLeft,
    /// `y = 0.0` is the bottom edge of the image (Apple Vision compatibility).
    BottomLeft,
}

/// Mask geometry supplied to the redaction renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RedactionMask {
    /// Pixel-space rectangle in top-left origin (`0..width`, `0..height`).
    Pixels(Rect),
    /// Normalized `[0..1]` rectangle in top-left origin (`y = 0` at top).
    NormalizedTopLeft(Rect),
    /// Normalized `[0..1]` rectangle in bottom-left origin (`y = 0` at bottom).
    NormalizedBottomLeft(Rect),
}

impl RedactionMask {
    #[inline]
    pub const fn normalized(rect: Rect, origin: NormalizedOrigin) -> Self {
        match origin {
            NormalizedOrigin::TopLeft => Self::NormalizedTopLeft(rect),
            NormalizedOrigin::BottomLeft => Self::NormalizedBottomLeft(rect),
        }
    }
}

/// Visual style used to redact sensitive regions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RedactionStyle {
    /// Block-averaged pixelation (`block_size` in pixels, clamped to `>= 2`).
    Mosaic { block_size: usize },
    /// Solid (or translucent) color mask.
    Solid { color: Rgba },
    /// Smooth 3-pass separable box blur (`radius` in pixels, clamped to `>= 1`).
    Blur { radius: usize },
    /// Samples the surrounding perimeter outside each mask and fills with the robust
    /// median background color so masked secrets blend seamlessly into the page.
    AutoFill,
}

impl Default for RedactionStyle {
    fn default() -> Self {
        Self::Mosaic { block_size: 10 }
    }
}

/// Complete rendering parameters for one-click redaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RedactionOptions {
    pub style: RedactionStyle,
    /// Extra padding in pixels expanded on all four sides before clamping to image bounds.
    pub padding_px: f64,
    /// Rounded corner radius in pixels (clamped to `min(w, h) * 0.5`).
    pub corner_radius_px: f64,
}

impl Default for RedactionOptions {
    fn default() -> Self {
        Self {
            style: RedactionStyle::default(),
            padding_px: 2.0,
            corner_radius_px: 3.0,
        }
    }
}

/// Converts a normalized `[0..1]` rectangle to pixel coordinates in top-left origin.
pub fn normalized_to_pixel_rect(
    norm: Rect,
    img_width: usize,
    img_height: usize,
    origin: NormalizedOrigin,
) -> Rect {
    let w = img_width as f64;
    let h = img_height as f64;
    let nx = norm.x.clamp(0.0, 1.0);
    let nw = norm.width.max(0.0).min(1.0 - nx);
    let ny_top = match origin {
        NormalizedOrigin::TopLeft => norm.y.clamp(0.0, 1.0),
        NormalizedOrigin::BottomLeft => (1.0 - (norm.y + norm.height)).clamp(0.0, 1.0),
    };
    let nh = norm.height.max(0.0).min(1.0 - ny_top);
    Rect::new(nx * w, ny_top * h, nw * w, nh * h)
}

/// Converts a normalized `[0..1]` rectangle into logical canvas coordinates inside `selection`.
pub fn normalized_to_logical_rect(
    norm: Rect,
    selection: Rect,
    origin: NormalizedOrigin,
) -> Rect {
    let nx = norm.x.clamp(0.0, 1.0);
    let nw = norm.width.max(0.0).min(1.0 - nx);
    let ny_top = match origin {
        NormalizedOrigin::TopLeft => norm.y.clamp(0.0, 1.0),
        NormalizedOrigin::BottomLeft => (1.0 - (norm.y + norm.height)).clamp(0.0, 1.0),
    };
    let nh = norm.height.max(0.0).min(1.0 - ny_top);
    Rect::new(
        selection.x + nx * selection.width,
        selection.y + ny_top * selection.height,
        nw * selection.width,
        nh * selection.height,
    )
}

/// Resolves a [`RedactionMask`] to integer-aligned, padded, clamped pixel coordinates.
/// Returns `None` if the resulting rectangle is empty or outside the image.
pub fn resolve_mask_rect(
    mask: RedactionMask,
    img_width: usize,
    img_height: usize,
    padding_px: f64,
) -> Option<Rect> {
    if img_width == 0 || img_height == 0 {
        return None;
    }
    let raw = match mask {
        RedactionMask::Pixels(r) => r,
        RedactionMask::NormalizedTopLeft(r) => {
            normalized_to_pixel_rect(r, img_width, img_height, NormalizedOrigin::TopLeft)
        }
        RedactionMask::NormalizedBottomLeft(r) => {
            normalized_to_pixel_rect(r, img_width, img_height, NormalizedOrigin::BottomLeft)
        }
    };
    if raw.width <= 0.0 || raw.height <= 0.0 {
        return None;
    }
    let pad = padding_px.max(0.0);
    let x0 = (raw.min_x() - pad).floor().clamp(0.0, img_width as f64);
    let y0 = (raw.min_y() - pad).floor().clamp(0.0, img_height as f64);
    let x1 = (raw.max_x() + pad).ceil().clamp(0.0, img_width as f64);
    let y1 = (raw.max_y() + pad).ceil().clamp(0.0, img_height as f64);
    if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
        return None;
    }
    Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// Samples a 2-pixel ring immediately surrounding `rect` and computes the per-channel
/// histogram median color (immune to outlier text strokes or borders touching one side).
pub fn sample_surrounding_fill_color(
    rgba: &[u8],
    width: usize,
    height: usize,
    rect: Rect,
) -> Rgba {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return Rgba::new(24, 28, 36, 255);
    }

    let x0 = (rect.min_x().floor() as isize).clamp(0, width as isize);
    let y0 = (rect.min_y().floor() as isize).clamp(0, height as isize);
    let x1 = (rect.max_x().ceil() as isize).clamp(0, width as isize);
    let y1 = (rect.max_y().ceil() as isize).clamp(0, height as isize);

    let mut hist_r = [0u32; 256];
    let mut hist_g = [0u32; 256];
    let mut hist_b = [0u32; 256];
    let mut count = 0u32;

    let accumulate = |px: isize,
                      py: isize,
                      hr: &mut [u32; 256],
                      hg: &mut [u32; 256],
                      hb: &mut [u32; 256],
                      cnt: &mut u32| {
        if px >= 0 && px < width as isize && py >= 0 && py < height as isize {
            let o = (py as usize * width + px as usize) * 4;
            if rgba[o + 3] > 16 {
                hr[rgba[o] as usize] += 1;
                hg[rgba[o + 1] as usize] += 1;
                hb[rgba[o + 2] as usize] += 1;
                *cnt += 1;
            }
        }
    };

    // Sample 2px ring outside top, bottom, left, right edges
    let rx0 = (x0 - 2).max(0);
    let rx1 = (x1 + 2).min(width as isize);
    for dy in 1..=2 {
        let ty = y0 - dy;
        let by = y1 - 1 + dy;
        for px in rx0..rx1 {
            accumulate(px, ty, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
            accumulate(px, by, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
        }
    }
    for dx in 1..=2 {
        let lx = x0 - dx;
        let rx = x1 - 1 + dx;
        for py in y0..y1 {
            accumulate(lx, py, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
            accumulate(rx, py, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
        }
    }

    // If mask covers the full image (no outside ring), sample the inner perimeter instead.
    if count == 0 && x1 > x0 && y1 > y0 {
        for px in x0..x1 {
            accumulate(px, y0, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
            accumulate(px, y1 - 1, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
        }
        for py in (y0 + 1)..(y1 - 1) {
            accumulate(x0, py, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
            accumulate(x1 - 1, py, &mut hist_r, &mut hist_g, &mut hist_b, &mut count);
        }
    }

    if count == 0 {
        return Rgba::new(24, 28, 36, 255);
    }

    let target = count / 2;
    let median = |hist: &[u32; 256]| -> u8 {
        let mut acc = 0u32;
        for (val, &c) in hist.iter().enumerate() {
            acc += c;
            if acc > target {
                return val as u8;
            }
        }
        255
    };

    Rgba::new(median(&hist_r), median(&hist_g), median(&hist_b), 255)
}

/// Applies all redaction masks in-place onto a tightly packed straight-alpha RGBA8 buffer.
///
/// Returns the number of valid non-empty masks applied.
/// Reads source pixels from an immutable snapshot when needed so adjacent masks do not
/// contaminate each other's `AutoFill` border sampling or blur/mosaic blocks.
pub fn redact_rgba_in_place(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    masks: &[RedactionMask],
    options: RedactionOptions,
) -> usize {
    let expected = match width.checked_mul(height).and_then(|n| n.checked_mul(4)) {
        Some(n) if n > 0 && rgba.len() >= n => n,
        _ => return 0,
    };

    let resolved: Vec<Rect> = masks
        .iter()
        .filter_map(|&m| resolve_mask_rect(m, width, height, options.padding_px))
        .collect();
    if resolved.is_empty() {
        return 0;
    }

    // Snapshot original pixels when source-dependent styles need clean uncontaminated reads.
    let source_snapshot: Option<Vec<u8>> = match options.style {
        RedactionStyle::Solid { .. } => None,
        RedactionStyle::Mosaic { .. }
        | RedactionStyle::Blur { .. }
        | RedactionStyle::AutoFill => Some(rgba[..expected].to_vec()),
    };

    for &rect in &resolved {
        let x0 = rect.min_x() as usize;
        let y0 = rect.min_y() as usize;
        let x1 = rect.max_x() as usize;
        let y1 = rect.max_y() as usize;
        let rw = x1 - x0;
        let rh = y1 - y0;
        let cr = options
            .corner_radius_px
            .max(0.0)
            .min((rw.min(rh) as f64) * 0.5);

        match options.style {
            RedactionStyle::Mosaic { block_size } => {
                if let Some(src) = source_snapshot.as_deref() {
                    apply_mosaic_rect(rgba, src, width, x0, y0, x1, y1, block_size.max(2), cr);
                }
            }
            RedactionStyle::Solid { color } => {
                apply_solid_rect(rgba, width, x0, y0, x1, y1, color, cr);
            }
            RedactionStyle::Blur { radius } => {
                if let Some(src) = source_snapshot.as_deref() {
                    apply_blur_rect(rgba, src, width, height, x0, y0, x1, y1, radius.max(1), cr);
                }
            }
            RedactionStyle::AutoFill => {
                if let Some(src) = source_snapshot.as_deref() {
                    let fill = sample_surrounding_fill_color(src, width, height, rect);
                    apply_solid_rect(rgba, width, x0, y0, x1, y1, fill, cr);
                }
            }
        }
    }

    resolved.len()
}

/// Convenience helper returning a newly redacted clone of `image`.
pub fn redact_image(
    image: &RgbaImage,
    masks: &[RedactionMask],
    options: RedactionOptions,
) -> RgbaImage {
    let mut out = image.clone();
    redact_rgba_in_place(&mut out.rgba, out.width, out.height, masks, options);
    out
}

/// Convenience helper for pixel-space rectangles.
pub fn redact_pixel_rects_in_place(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    rects: &[Rect],
    options: RedactionOptions,
) -> usize {
    let masks: Vec<RedactionMask> = rects.iter().copied().map(RedactionMask::Pixels).collect();
    redact_rgba_in_place(rgba, width, height, &masks, options)
}

/// Convenience helper for normalized `[0..1]` rectangles.
pub fn redact_normalized_rects_in_place(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    rects: &[Rect],
    origin: NormalizedOrigin,
    options: RedactionOptions,
) -> usize {
    let masks: Vec<RedactionMask> = rects
        .iter()
        .copied()
        .map(|r| RedactionMask::normalized(r, origin))
        .collect();
    redact_rgba_in_place(rgba, width, height, &masks, options)
}

/// Convenience one-click redaction bridge for `VisionWorkerResponse::sensitive_boxes`
/// (which use Vision bottom-left `[0..1]` normalized coordinates).
pub fn redact_vision_boxes(
    image: &RgbaImage,
    sensitive_boxes: &[Rect],
    options: RedactionOptions,
) -> RgbaImage {
    let masks: Vec<RedactionMask> = sensitive_boxes
        .iter()
        .copied()
        .map(RedactionMask::NormalizedBottomLeft)
        .collect();
    redact_image(image, &masks, options)
}

/// Converts `VisionWorkerResponse::sensitive_boxes` (Vision bottom-left `[0..1]`) directly
/// into undoable [`msnip_core::Annotation`] items.
pub fn build_vision_redaction_annotations(
    sensitive_boxes: &[Rect],
    image_size: (usize, usize),
    canvas_origin: Point,
    scale_factor: f64,
    options: RedactionOptions,
    source_image: Option<&RgbaImage>,
) -> Vec<Annotation> {
    let masks: Vec<RedactionMask> = sensitive_boxes
        .iter()
        .copied()
        .map(RedactionMask::NormalizedBottomLeft)
        .collect();
    build_redaction_annotations(
        &masks,
        image_size,
        canvas_origin,
        scale_factor,
        options,
        source_image,
    )
}

/// Converts detected sensitive masks into undoable [`msnip_core::Annotation`] items.
///
/// Mapping:
/// - [`RedactionStyle::Mosaic`] -> [`AnnotationPayload::Mosaic`] (`ToolKind::Mosaic`)
/// - [`RedactionStyle::Blur`] -> [`AnnotationPayload::GaussianBlur`] (`ToolKind::GaussianBlur`)
/// - [`RedactionStyle::Solid`] / [`RedactionStyle::AutoFill`] -> solid-filled
///   [`AnnotationPayload::Rect`] (`ToolKind::Rect`) whose stroke fills the entire box seamlessly.
pub fn build_redaction_annotations(
    masks: &[RedactionMask],
    image_size: (usize, usize),
    canvas_origin: Point,
    scale_factor: f64,
    options: RedactionOptions,
    source_image: Option<&RgbaImage>,
) -> Vec<Annotation> {
    let (img_w, img_h) = image_size;
    let scale = scale_factor.max(0.5);
    let mut out = Vec::with_capacity(masks.len());

    for &mask in masks {
        let Some(px_rect) = resolve_mask_rect(mask, img_w, img_h, options.padding_px) else {
            continue;
        };
        let logical = Rect::new(
            canvas_origin.x + px_rect.x / scale,
            canvas_origin.y + px_rect.y / scale,
            px_rect.width / scale,
            px_rect.height / scale,
        );
        if logical.width < 3.0 || logical.height < 3.0 {
            continue;
        }

        let ann = match options.style {
            RedactionStyle::Mosaic { block_size } => Annotation::new(
                AnnotationPayload::Mosaic(logical),
                AnnotationStyle {
                    mosaic_block_size: (block_size.max(4) as f64 / scale).max(4.0),
                    ..AnnotationStyle::default()
                },
            ),
            RedactionStyle::Blur { radius } => Annotation::new(
                AnnotationPayload::GaussianBlur(logical),
                AnnotationStyle {
                    // Invert draw_gaussian_blur's `blur_radius_px = (block_size * 1.45 * scale).max(6.0)`
                    mosaic_block_size: (radius.max(1) as f64 / (1.45 * scale)).max(4.0),
                    ..AnnotationStyle::default()
                },
            ),
            RedactionStyle::Solid { color } => make_filled_rect_annotation(logical, color),
            RedactionStyle::AutoFill => {
                let fill = source_image
                    .map(|img| {
                        sample_surrounding_fill_color(&img.rgba, img.width, img.height, px_rect)
                    })
                    .unwrap_or_else(|| Rgba::new(24, 28, 36, 255));
                make_filled_rect_annotation(logical, fill)
            }
        };

        if !ann.is_trivial() {
            out.push(ann);
        }
    }

    out
}

/// Appends a batch of redaction annotations into `doc` as ONE single atomic undo transaction,
/// so pressing Undo once cleanly reverts the entire one-click redaction pass.
///
/// Returns the number of annotations added.
pub fn apply_redaction_annotations(
    doc: &mut AnnotationDocument,
    annotations: Vec<Annotation>,
) -> usize {
    let valid: Vec<Annotation> = annotations
        .into_iter()
        .filter(|a| !a.is_trivial())
        .collect();
    if valid.is_empty() {
        return 0;
    }

    doc.begin_transaction();
    let mut updated = doc.objects().to_vec();
    let added = valid.len();
    for ann in valid {
        updated.push(Arc::new(ann));
    }
    doc.replace_objects_without_history(updated);
    doc.commit_transaction(true);
    added
}

fn make_filled_rect_annotation(logical: Rect, color: Rgba) -> Annotation {
    // `AnnotationPayload::Rect` is stroked centered on the perimeter.
    // Inset by `half_stroke` so outer boundary matches `logical` while inner stroke fills the box.
    let min_dim = logical.width.min(logical.height);
    let max_inset = ((min_dim - 3.0) * 0.5).max(0.0);
    let stroke_w = (min_dim * 0.5).max(3.0);
    let inset = (stroke_w * 0.5).min(max_inset);
    let target = logical.inset_by(inset, inset);
    Annotation::new(
        AnnotationPayload::Rect(target),
        AnnotationStyle {
            color,
            line_width: stroke_w.max(min_dim - inset * 2.0),
            ..AnnotationStyle::default()
        },
    )
}

#[inline]
fn rounded_rect_coverage(
    px: usize,
    py: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    cr: f64,
) -> f64 {
    if cr <= 0.5 {
        return 1.0;
    }
    let fx = px as f64 + 0.5;
    let fy = py as f64 + 0.5;
    let left = x0 as f64 + cr;
    let right = x1 as f64 - cr;
    let top = y0 as f64 + cr;
    let bottom = y1 as f64 - cr;

    let dx = if fx < left {
        left - fx
    } else if fx > right {
        fx - right
    } else {
        0.0
    };
    let dy = if fy < top {
        top - fy
    } else if fy > bottom {
        fy - bottom
    } else {
        0.0
    };
    if dx == 0.0 || dy == 0.0 {
        return 1.0;
    }
    let dist = dx.hypot(dy);
    (cr + 0.5 - dist).clamp(0.0, 1.0)
}

#[inline]
fn blend_pixel(dst: &mut [u8], src: [u8; 4], alpha: f64) {
    if alpha <= 0.0 {
        return;
    }
    if alpha >= 0.999 {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
        dst[3] = src[3].max(dst[3]);
        return;
    }
    let inv = 1.0 - alpha;
    dst[0] = (src[0] as f64 * alpha + dst[0] as f64 * inv).round() as u8;
    dst[1] = (src[1] as f64 * alpha + dst[1] as f64 * inv).round() as u8;
    dst[2] = (src[2] as f64 * alpha + dst[2] as f64 * inv).round() as u8;
    dst[3] = (src[3] as f64 * alpha + dst[3] as f64 * inv).round() as u8;
}

#[allow(clippy::too_many_arguments)]
fn apply_mosaic_rect(
    dst: &mut [u8],
    src: &[u8],
    width: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    block_size: usize,
    cr: f64,
) {
    let mut by = y0;
    while by < y1 {
        let by_end = (by + block_size).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bx_end = (bx + block_size).min(x1);
            let mut sum = [0u64; 4];
            let mut n = 0u64;
            for py in by..by_end {
                let row = py * width * 4;
                for px in bx..bx_end {
                    let o = row + px * 4;
                    sum[0] += src[o] as u64;
                    sum[1] += src[o + 1] as u64;
                    sum[2] += src[o + 2] as u64;
                    sum[3] += src[o + 3] as u64;
                    n += 1;
                }
            }
            let avg = [
                sum[0].checked_div(n).unwrap_or(0) as u8,
                sum[1].checked_div(n).unwrap_or(0) as u8,
                sum[2].checked_div(n).unwrap_or(0) as u8,
                sum[3].checked_div(n).unwrap_or(255) as u8,
            ];

            for py in by..by_end {
                let row = py * width * 4;
                for px in bx..bx_end {
                    let cov = rounded_rect_coverage(px, py, x0, y0, x1, y1, cr);
                    if cov > 0.0 {
                        let o = row + px * 4;
                        blend_pixel(&mut dst[o..o + 4], avg, cov);
                    }
                }
            }
            bx = bx_end;
        }
        by = by_end;
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_solid_rect(
    dst: &mut [u8],
    width: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    color: Rgba,
    cr: f64,
) {
    let color_alpha = color.a() as f64 / 255.0;
    let src = [color.r(), color.g(), color.b(), 255];
    for py in y0..y1 {
        let row = py * width * 4;
        for px in x0..x1 {
            let cov = rounded_rect_coverage(px, py, x0, y0, x1, y1, cr);
            let alpha = cov * color_alpha;
            if alpha > 0.0 {
                let o = row + px * 4;
                blend_pixel(&mut dst[o..o + 4], src, alpha);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_blur_rect(
    dst: &mut [u8],
    src: &[u8],
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    radius: usize,
    cr: f64,
) {
    let pad = radius.min(48);
    let bx0 = x0.saturating_sub(pad);
    let by0 = y0.saturating_sub(pad);
    let bx1 = (x1 + pad).min(width);
    let by1 = (y1 + pad).min(height);
    let bw = bx1 - bx0;
    let bh = by1 - by0;
    if bw < 2 || bh < 2 {
        return;
    }

    let mut patch = vec![0u8; bw * bh * 4];
    for py in 0..bh {
        let s_off = ((by0 + py) * width + bx0) * 4;
        let d_off = py * bw * 4;
        patch[d_off..d_off + bw * 4].copy_from_slice(&src[s_off..s_off + bw * 4]);
    }

    box_blur_rgba_3pass(&mut patch, bw, bh, radius.min(48));

    for py in y0..y1 {
        let row = py * width * 4;
        let p_row = (py - by0) * bw * 4;
        for px in x0..x1 {
            let cov = rounded_rect_coverage(px, py, x0, y0, x1, y1, cr);
            if cov > 0.0 {
                let po = p_row + (px - bx0) * 4;
                let o = row + px * 4;
                blend_pixel(
                    &mut dst[o..o + 4],
                    [patch[po], patch[po + 1], patch[po + 2], patch[po + 3]],
                    cov,
                );
            }
        }
    }
}
