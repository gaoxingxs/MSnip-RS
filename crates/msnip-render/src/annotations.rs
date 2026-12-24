//! WYSIWYG 2D annotation renderer on `tiny-skia` (`PixmapMut`), shared identically
//! between live capture preview and full-resolution export baking.
//!
//! 1:1 port of `AnnotationRenderer.swift`.

use std::sync::Arc;

use msnip_core::{
    Annotation, AnnotationPayload, AnnotationStyle, Geometry, Point, Rect, RgbSampler, Rgba, Size,
};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut,
    PixmapPaint, PremultipliedColorU8, Stroke, Transform,
};

use crate::text::{draw_text_pixmap, measure_text};

/// Renders all annotations (and optional live draft) into `pixmap` where `(0, 0)` in the
/// pixmap corresponds to `viewport_origin` in logical coordinates, scaled by `scale`.
pub fn draw_annotations(
    pixmap: &mut PixmapMut<'_>,
    annotations: &[Arc<Annotation>],
    draft: Option<&Annotation>,
    skip_index: Option<usize>,
    sampler: Option<&dyn RgbSampler>,
    viewport_origin: Point,
    scale: f64,
) {
    let s = scale.max(0.5);
    let logical_area = Rect::new(
        viewport_origin.x,
        viewport_origin.y,
        pixmap.width() as f64 / s,
        pixmap.height() as f64 / s,
    );

    // 1) Spotlight dim mask (even-odd cutouts so all spotlights illuminate cleanly underneath other annotations)
    let mut spotlights = Vec::new();
    for (idx, item) in annotations.iter().enumerate() {
        if skip_index == Some(idx) {
            continue;
        }
        if let AnnotationPayload::Spotlight(r) = item.payload
            && r.width >= 3.0
            && r.height >= 3.0
        {
            spotlights.push(r);
        }
    }
    if let Some(d) = draft
        && let AnnotationPayload::Spotlight(r) = d.payload
        && r.width >= 3.0
        && r.height >= 3.0
    {
        spotlights.push(r);
    }
    if !spotlights.is_empty() {
        draw_spotlight_mask(pixmap, logical_area, &spotlights, viewport_origin, s);
    }

    // 2) Draw committed annotations + optional draft
    for (idx, item) in annotations.iter().enumerate() {
        if skip_index == Some(idx) {
            continue;
        }
        draw_single(pixmap, item, sampler, viewport_origin, s);
    }
    if let Some(d) = draft {
        draw_single(pixmap, d, sampler, viewport_origin, s);
    }
}

pub fn draw_single(
    pixmap: &mut PixmapMut<'_>,
    item: &Annotation,
    sampler: Option<&dyn RgbSampler>,
    origin: Point,
    scale: f64,
) {
    let s = scale.max(0.5);
    let xform = Transform::from_translate(-origin.x as f32, -origin.y as f32)
        .post_scale(s as f32, s as f32);
    let color = to_skia_color(item.style.color);

    match &item.payload {
        AnnotationPayload::Rect(rect) => {
            if let Some(path) = rounded_rect_path(*rect, 3.0) {
                let mut paint = Paint::default();
                paint.set_color(color);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: item.style.line_width as f32,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }
        }
        AnnotationPayload::Ellipse(rect) => {
            if let Some(path) = ellipse_path(*rect) {
                let mut paint = Paint::default();
                paint.set_color(color);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: item.style.line_width as f32,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }
        }
        AnnotationPayload::Line { from, to } => {
            let mut pb = PathBuilder::new();
            pb.move_to(from.x as f32, from.y as f32);
            pb.line_to(to.x as f32, to.y as f32);
            if let Some(path) = pb.finish() {
                let mut paint = Paint::default();
                paint.set_color(color);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: item.style.line_width as f32,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }
        }
        AnnotationPayload::Arrow { from, to } => {
            draw_arrow(pixmap, *from, *to, item.style.line_width, color, xform);
        }
        AnnotationPayload::Pen { points } => {
            if let Some(path) = smooth_polyline_path(points) {
                let mut paint = Paint::default();
                paint.set_color(color);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: item.style.line_width as f32,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }
        }
        AnnotationPayload::Highlighter { points } => {
            draw_highlighter(pixmap, points, item.style, sampler, origin, s);
        }
        AnnotationPayload::Step {
            center,
            tail,
            number,
        } => {
            draw_step_badge(
                pixmap, *center, *tail, *number, item.style, origin, s, xform,
            );
        }
        AnnotationPayload::Mosaic(rect) => {
            if let Some(sampler) = sampler {
                draw_mosaic(
                    pixmap,
                    *rect,
                    item.style.mosaic_block_size,
                    sampler,
                    origin,
                    s,
                );
            }
        }
        AnnotationPayload::GaussianBlur(rect) => {
            if let Some(sampler) = sampler {
                draw_gaussian_blur(
                    pixmap,
                    *rect,
                    item.style.mosaic_block_size,
                    sampler,
                    origin,
                    s,
                );
            }
        }
        AnnotationPayload::Spotlight(rect) => {
            let cr = (rect.width.min(rect.height) * 0.2).min(6.0);
            if let Some(path) = rounded_rect_path(*rect, cr) {
                let mut paint = Paint::default();
                paint.set_color(Color::from_rgba(1.0, 1.0, 1.0, 0.85).unwrap());
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: 1.5,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }
        }
        AnnotationPayload::Text {
            origin: text_origin,
            content,
            measured_size,
        } => {
            if item.style.text_capsule {
                draw_capsule_text(
                    pixmap,
                    content,
                    *text_origin,
                    *measured_size,
                    item.style,
                    origin,
                    s,
                    xform,
                );
            } else {
                draw_text_pixmap(
                    pixmap,
                    content,
                    Point::new(text_origin.x - origin.x, text_origin.y - origin.y),
                    item.style.font_size,
                    s,
                    item.style.color,
                    false,
                    true,
                );
            }
        }
    }
}

fn draw_spotlight_mask(
    pixmap: &mut PixmapMut<'_>,
    area: Rect,
    cutouts: &[Rect],
    origin: Point,
    scale: f64,
) {
    let mut pb = PathBuilder::new();
    let outer = area.inset_by(-2.0, -2.0);
    if let Some(r) = tiny_skia::Rect::from_xywh(
        outer.x as f32,
        outer.y as f32,
        outer.width as f32,
        outer.height as f32,
    ) {
        pb.push_rect(r);
    }
    for &c in cutouts {
        let cr = (c.width.min(c.height) * 0.2).min(6.0);
        push_rounded_rect(&mut pb, c, cr);
    }
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba(0.0, 0.0, 0.0, 0.48).unwrap());
        paint.anti_alias = true;
        let xform = Transform::from_translate(-origin.x as f32, -origin.y as f32)
            .post_scale(scale as f32, scale as f32);
        pixmap.fill_path(&path, &paint, FillRule::EvenOdd, xform, None);
    }
}

fn draw_arrow(
    pixmap: &mut PixmapMut<'_>,
    from: Point,
    to: Point,
    line_width: f64,
    color: Color,
    xform: Transform,
) {
    let Some((shaft_end, head)) = Geometry::arrow_geometry(from, to, line_width) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;

    let mut pb = PathBuilder::new();
    pb.move_to(from.x as f32, from.y as f32);
    pb.line_to(shaft_end.x as f32, shaft_end.y as f32);
    if let Some(shaft) = pb.finish() {
        let stroke = Stroke {
            width: line_width as f32,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&shaft, &paint, &stroke, xform, None);
    }

    let mut hb = PathBuilder::new();
    hb.move_to(head[0].x as f32, head[0].y as f32);
    hb.line_to(head[1].x as f32, head[1].y as f32);
    hb.line_to(head[2].x as f32, head[2].y as f32);
    hb.close();
    if let Some(tri) = hb.finish() {
        pixmap.fill_path(&tri, &paint, FillRule::Winding, xform, None);
    }
}

fn draw_highlighter(
    pixmap: &mut PixmapMut<'_>,
    points: &[Point],
    style: AnnotationStyle,
    sampler: Option<&dyn RgbSampler>,
    origin: Point,
    scale: f64,
) {
    let Some(path) = smooth_polyline_path(points) else {
        return;
    };
    let mut is_light_bg = true;
    if let Some(sampler) = sampler
        && let Some(&mid) = points.get(points.len() / 2)
    {
        let (r, g, b) = sampler.sample_rgb(
            (mid.x * scale).round() as i32,
            (mid.y * scale).round() as i32,
        );
        let luma = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
        is_light_bg = luma > 135.0;
    }

    // Render opaque stroke into a tight transparency layer, then composite once at 0.42/0.38 alpha
    let pad = style.highlighter_width() * 0.6 + 4.0;
    let (mut min_x, mut max_x) = (points[0].x, points[0].x);
    let (mut min_y, mut max_y) = (points[0].y, points[0].y);
    for p in points {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let layer_x = ((min_x - pad - origin.x) * scale).floor().max(0.0) as i32;
    let layer_y = ((min_y - pad - origin.y) * scale).floor().max(0.0) as i32;
    let layer_r = ((max_x + pad - origin.x) * scale)
        .ceil()
        .min(pixmap.width() as f64) as i32;
    let layer_b = ((max_y + pad - origin.y) * scale)
        .ceil()
        .min(pixmap.height() as f64) as i32;
    let lw = (layer_r - layer_x).max(0) as u32;
    let lh = (layer_b - layer_y).max(0) as u32;
    let Some(mut layer) = Pixmap::new(lw.max(1), lh.max(1)) else {
        return;
    };

    let local_xform = Transform::from_translate(
        -(origin.x as f32) - (layer_x as f32 / scale as f32),
        -(origin.y as f32) - (layer_y as f32 / scale as f32),
    )
    .post_scale(scale as f32, scale as f32);

    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(
        style.color.r(),
        style.color.g(),
        style.color.b(),
        255,
    ));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: style.highlighter_width() as f32,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    layer.stroke_path(&path, &paint, &stroke, local_xform, None);

    pixmap.draw_pixmap(
        layer_x,
        layer_y,
        layer.as_ref(),
        &PixmapPaint {
            opacity: if is_light_bg { 0.42 } else { 0.38 },
            blend_mode: if is_light_bg {
                BlendMode::Multiply
            } else {
                BlendMode::SourceOver
            },
            quality: tiny_skia::FilterQuality::Nearest,
        },
        Transform::identity(),
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_step_badge(
    pixmap: &mut PixmapMut<'_>,
    center: Point,
    tail: Option<Point>,
    number: usize,
    style: AnnotationStyle,
    origin: Point,
    scale: f64,
    xform: Transform,
) {
    let r = style.step_badge_radius();
    let badge_rect = Rect::new(center.x - r, center.y - r, r * 2.0, r * 2.0);
    let luma = 0.299 * style.color.r() as f64
        + 0.587 * style.color.g() as f64
        + 0.114 * style.color.b() as f64;
    let is_light_badge = luma > 200.0;
    let color = to_skia_color(style.color);

    // Optional tail arrow from circle rim to target point
    if let Some(t) = tail {
        let dx = t.x - center.x;
        let dy = t.y - center.y;
        let dist = dx.hypot(dy);
        if dist > r + 5.0 {
            let start = Point::new(
                center.x + (dx / dist) * (r - 1.0),
                center.y + (dy / dist) * (r - 1.0),
            );
            draw_arrow(pixmap, start, t, style.line_width.max(2.5), color, xform);
        }
    }

    // Soft drop shadow ellipse
    if let Some(sh_path) = ellipse_path(badge_rect.offset_by(0.0, 1.5)) {
        let mut sh_paint = Paint::default();
        sh_paint.set_color(Color::from_rgba(0.0, 0.0, 0.0, 0.28).unwrap());
        sh_paint.anti_alias = true;
        pixmap.fill_path(&sh_path, &sh_paint, FillRule::Winding, xform, None);
    }

    // Main filled badge circle
    if let Some(path) = ellipse_path(badge_rect) {
        let mut fill_paint = Paint::default();
        fill_paint.set_color(color);
        fill_paint.anti_alias = true;
        pixmap.fill_path(&path, &fill_paint, FillRule::Winding, xform, None);
    }

    // Outer contrast ring
    if let Some(ring_path) = ellipse_path(badge_rect.inset_by(0.5, 0.5)) {
        let mut ring_paint = Paint::default();
        ring_paint.set_color(if is_light_badge {
            Color::from_rgba(0.12, 0.14, 0.18, 0.35).unwrap()
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.94).unwrap()
        });
        ring_paint.anti_alias = true;
        let stroke = Stroke {
            width: 1.8,
            ..Stroke::default()
        };
        pixmap.stroke_path(&ring_path, &ring_paint, &stroke, xform, None);
    }

    // Centered step number
    let label = number.max(1).to_string();
    let digit_scale = if number >= 100 {
        0.82
    } else if number >= 10 {
        0.94
    } else {
        1.08
    };
    let font_pt = (r * digit_scale).max(11.0);
    let sz = measure_text(&label, font_pt, false);
    let fg = if is_light_badge {
        Rgba::new(28, 31, 38, 255)
    } else {
        Rgba::new(255, 255, 255, 255)
    };
    draw_text_pixmap(
        pixmap,
        &label,
        Point::new(
            center.x - origin.x - (sz.width - 4.0) * 0.5,
            center.y - origin.y - (sz.height - 2.0) * 0.5,
        ),
        font_pt,
        scale,
        fg,
        true,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_capsule_text(
    pixmap: &mut PixmapMut<'_>,
    text: &str,
    text_origin: Point,
    measured: Size,
    style: AnnotationStyle,
    viewport_origin: Point,
    scale: f64,
    xform: Transform,
) {
    let raw_sz = measure_text(text, style.font_size, false);
    let pad_x = (style.font_size * 0.52).round().max(9.0);
    let pad_y = (style.font_size * 0.28).round().max(5.0);
    let pill_w = measured.width.max((raw_sz.width + pad_x * 2.0).ceil());
    let pill_h = measured.height.max((raw_sz.height + pad_y * 2.0).ceil());
    let pill_rect = Rect::new(text_origin.x, text_origin.y, pill_w, pill_h);
    let radius = (pill_h * 0.42).min(12.0);

    let luma = 0.299 * style.color.r() as f64
        + 0.587 * style.color.g() as f64
        + 0.114 * style.color.b() as f64;
    let is_light_fill = luma > 195.0;

    if let Some(sh) = rounded_rect_path(pill_rect.offset_by(0.0, 2.0), radius) {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba(0.0, 0.0, 0.0, 0.28).unwrap());
        p.anti_alias = true;
        pixmap.fill_path(&sh, &p, FillRule::Winding, xform, None);
    }
    if let Some(path) = rounded_rect_path(pill_rect, radius) {
        let mut fill = Paint::default();
        fill.set_color(to_skia_color(style.color));
        fill.anti_alias = true;
        pixmap.fill_path(&path, &fill, FillRule::Winding, xform, None);

        let mut border = Paint::default();
        border.set_color(if is_light_fill {
            Color::from_rgba(0.10, 0.12, 0.16, 0.22).unwrap()
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.32).unwrap()
        });
        border.anti_alias = true;
        pixmap.stroke_path(
            &path,
            &border,
            &Stroke {
                width: 1.2,
                ..Stroke::default()
            },
            xform,
            None,
        );
    }

    let fg = if is_light_fill {
        Rgba::new(26, 28, 36, 255)
    } else {
        Rgba::new(255, 255, 255, 255)
    };
    draw_text_pixmap(
        pixmap,
        text,
        Point::new(
            pill_rect.min_x() - viewport_origin.x + (pill_w - raw_sz.width) * 0.5 + 2.0,
            pill_rect.min_y() - viewport_origin.y + (pill_h - raw_sz.height) * 0.5 + 1.0,
        ),
        style.font_size,
        scale,
        fg,
        false,
        false,
    );
}

/// Crisp nearest-neighbor mosaic blocks directly sampled from `sampler`.
pub fn draw_mosaic(
    pixmap: &mut PixmapMut<'_>,
    rect: Rect,
    block_size: f64,
    sampler: &dyn RgbSampler,
    origin: Point,
    scale: f64,
) {
    if rect.width <= 0.5 || rect.height <= 0.5 {
        return;
    }
    let step = block_size.max(4.0);
    let cols = ((rect.width / step).ceil() as usize).max(1);
    let rows = ((rect.height / step).ceil() as usize).max(1);
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let pixels = pixmap.pixels_mut();
    let stride = pw as usize;

    let clip_x0 = ((rect.min_x() - origin.x) * scale).floor().max(0.0) as i32;
    let clip_y0 = ((rect.min_y() - origin.y) * scale).floor().max(0.0) as i32;
    let clip_x1 = ((rect.max_x() - origin.x) * scale).ceil().min(pw as f64) as i32;
    let clip_y1 = ((rect.max_y() - origin.y) * scale).ceil().min(ph as f64) as i32;
    if clip_x1 <= clip_x0 || clip_y1 <= clip_y0 {
        return;
    }

    for r in 0..rows {
        let ly = rect.min_y() + r as f64 * step;
        let bh = step.min(rect.max_y() - ly);
        let sy = ((ly + bh * 0.5) * scale).round() as i32;
        let py0 = (((ly - origin.y) * scale).floor() as i32).max(clip_y0);
        let py1 = (((ly + bh - origin.y) * scale).ceil() as i32).min(clip_y1);
        if py1 <= py0 {
            continue;
        }
        for c in 0..cols {
            let lx = rect.min_x() + c as f64 * step;
            let bw = step.min(rect.max_x() - lx);
            let sx = ((lx + bw * 0.5) * scale).round() as i32;
            let px0 = (((lx - origin.x) * scale).floor() as i32).max(clip_x0);
            let px1 = (((lx + bw - origin.x) * scale).ceil() as i32).min(clip_x1);
            if px1 <= px0 {
                continue;
            }
            let (cr, cg, cb) = sampler.sample_rgb(sx, sy);
            let Some(pm) = PremultipliedColorU8::from_rgba(cr as u8, cg as u8, cb as u8, 255)
            else {
                continue;
            };
            for py in py0..py1 {
                let row = py as usize * stride;
                for px in px0..px1 {
                    pixels[row + px as usize] = pm;
                }
            }
        }
    }
}

/// Fast O(1)-radius 3-pass separable box blur (Gaussian approximation) with pyramid downsampling.
pub fn draw_gaussian_blur(
    pixmap: &mut PixmapMut<'_>,
    rect: Rect,
    block_size: f64,
    sampler: &dyn RgbSampler,
    origin: Point,
    scale: f64,
) {
    if rect.width <= 1.0 || rect.height <= 1.0 || scale <= 0.0 {
        return;
    }
    let sx0 = (rect.min_x() * scale).floor().max(0.0) as usize;
    let sy0 = (rect.min_y() * scale).floor().max(0.0) as usize;
    let sx1 = (rect.max_x() * scale).ceil().min(sampler.width() as f64) as usize;
    let sy1 = (rect.max_y() * scale).ceil().min(sampler.height() as f64) as usize;
    if sx1 <= sx0 + 1 || sy1 <= sy0 + 1 {
        return;
    }
    let full_w = sx1 - sx0;
    let full_h = sy1 - sy0;
    let blur_radius_px = (block_size * 1.45 * scale).max(6.0);
    let max_ds = (full_w / 4).min(full_h / 4).max(1);
    let ds = ((blur_radius_px / 5.0).floor() as usize)
        .clamp(1, 4)
        .min(max_ds);
    let sw = full_w.div_ceil(ds).max(2);
    let sh = full_h.div_ceil(ds).max(2);

    let mut buf_a = vec![0u8; sw * sh * 4];
    let step_x = full_w as f64 / sw as f64;
    let step_y = full_h as f64 / sh as f64;
    for y in 0..sh {
        let sy = sy0 + (((y as f64 + 0.5) * step_y) as usize).min(full_h - 1);
        for x in 0..sw {
            let sx = sx0 + (((x as f64 + 0.5) * step_x) as usize).min(full_w - 1);
            let (r, g, b) = sampler.sample_rgb(sx as i32, sy as i32);
            let o = (y * sw + x) * 4;
            buf_a[o] = r as u8;
            buf_a[o + 1] = g as u8;
            buf_a[o + 2] = b as u8;
            buf_a[o + 3] = 255;
        }
    }

    let radius = ((blur_radius_px / ds as f64) * 0.6)
        .round()
        .clamp(1.0, 48.0) as usize;
    box_blur_rgba_3pass(&mut buf_a, sw, sh, radius);

    // Build small Pixmap and bilinearly draw clipped to destination rect
    let Some(mut patch) = Pixmap::new(sw as u32, sh as u32) else {
        return;
    };
    for (src, dst) in buf_a.chunks_exact(4).zip(patch.pixels_mut().iter_mut()) {
        if let Some(pm) = PremultipliedColorU8::from_rgba(src[0], src[1], src[2], 255) {
            *dst = pm;
        }
    }

    let dst_x = (sx0 as f64 - origin.x * scale) as f32;
    let dst_y = (sy0 as f64 - origin.y * scale) as f32;
    let transform = Transform::from_scale(full_w as f32 / sw as f32, full_h as f32 / sh as f32)
        .post_translate(dst_x, dst_y);
    pixmap.draw_pixmap(
        0,
        0,
        patch.as_ref(),
        &PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: tiny_skia::FilterQuality::Bilinear,
        },
        transform,
        None,
    );
}

/// Sliding-window O(W*H) 3-pass separable box blur with edge clamping.
pub(crate) fn box_blur_rgba_3pass(data: &mut [u8], w: usize, h: usize, radius: usize) {
    if radius == 0 || w < 2 || h < 2 {
        return;
    }
    let mut tmp = vec![0u8; data.len()];
    let denom = (radius * 2 + 1) as u32;
    for _ in 0..3 {
        // Horizontal pass: data -> tmp
        for y in 0..h {
            let row = y * w * 4;
            let mut sum = [0u32; 4];
            for dx in -(radius as isize)..=(radius as isize) {
                let x = dx.clamp(0, w as isize - 1) as usize;
                let o = row + x * 4;
                for c in 0..4 {
                    sum[c] += data[o + c] as u32;
                }
            }
            for x in 0..w {
                let out = row + x * 4;
                for c in 0..4 {
                    tmp[out + c] = (sum[c] / denom) as u8;
                }
                let sub_x = (x as isize - radius as isize).clamp(0, w as isize - 1) as usize;
                let add_x = (x as isize + radius as isize + 1).clamp(0, w as isize - 1) as usize;
                let so = row + sub_x * 4;
                let ao = row + add_x * 4;
                for c in 0..4 {
                    sum[c] = sum[c] + data[ao + c] as u32 - data[so + c] as u32;
                }
            }
        }
        // Vertical pass: tmp -> data
        for x in 0..w {
            let mut sum = [0u32; 4];
            for dy in -(radius as isize)..=(radius as isize) {
                let y = dy.clamp(0, h as isize - 1) as usize;
                let o = (y * w + x) * 4;
                for c in 0..4 {
                    sum[c] += tmp[o + c] as u32;
                }
            }
            for y in 0..h {
                let out = (y * w + x) * 4;
                for c in 0..4 {
                    data[out + c] = (sum[c] / denom) as u8;
                }
                let sub_y = (y as isize - radius as isize).clamp(0, h as isize - 1) as usize;
                let add_y = (y as isize + radius as isize + 1).clamp(0, h as isize - 1) as usize;
                let so = (sub_y * w + x) * 4;
                let ao = (add_y * w + x) * 4;
                for c in 0..4 {
                    sum[c] = sum[c] + tmp[ao + c] as u32 - tmp[so + c] as u32;
                }
            }
        }
    }
}

pub(crate) fn to_skia_color(c: Rgba) -> Color {
    Color::from_rgba8(c.r(), c.g(), c.b(), c.a())
}

pub(crate) fn rounded_rect_path(rect: Rect, radius: f64) -> Option<Path> {
    let mut pb = PathBuilder::new();
    push_rounded_rect(&mut pb, rect, radius);
    pb.finish()
}

pub(crate) fn push_rounded_rect(pb: &mut PathBuilder, rect: Rect, radius: f64) {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    let r = radius.clamp(0.0, rect.width.min(rect.height) * 0.5) as f32;
    let x0 = rect.min_x() as f32;
    let y0 = rect.min_y() as f32;
    let x1 = rect.max_x() as f32;
    let y1 = rect.max_y() as f32;
    if r <= 0.25 {
        if let Some(rr) = tiny_skia::Rect::from_ltrb(x0, y0, x1, y1) {
            pb.push_rect(rr);
        }
        return;
    }
    const K: f32 = 0.552_284_8;
    let kr = r * K;
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + kr, y0, x1, y0 + r - kr, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + kr, x1 - r + kr, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - kr, y1, x0, y1 - r + kr, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - kr, x0 + r - kr, y0, x0 + r, y0);
    pb.close();
}

fn ellipse_path(rect: Rect) -> Option<Path> {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    let mut pb = PathBuilder::new();
    if let Some(r) = tiny_skia::Rect::from_xywh(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    ) {
        pb.push_oval(r);
    }
    pb.finish()
}

fn smooth_polyline_path(points: &[Point]) -> Option<Path> {
    if points.len() < 2 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(points[0].x as f32, points[0].y as f32);
    if points.len() == 2 {
        pb.line_to(points[1].x as f32, points[1].y as f32);
    } else {
        for i in 1..(points.len() - 1) {
            let mid_x = (points[i].x + points[i + 1].x) * 0.5;
            let mid_y = (points[i].y + points[i + 1].y) * 0.5;
            pb.quad_to(
                points[i].x as f32,
                points[i].y as f32,
                mid_x as f32,
                mid_y as f32,
            );
        }
        if let Some(&last) = points.last() {
            pb.line_to(last.x as f32, last.y as f32);
        }
    }
    pb.finish()
}
