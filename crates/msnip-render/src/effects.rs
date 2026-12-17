//! Corner-radius clipping, quick watermark (corner pill & -24° tiled), and
//! gradient backdrop beautifier (6 presets + 16:9 / 4:3 / 1:1 framing + shadow).
//!
//! 1:1 port of `BackdropBeautifier.swift` and `CollageOverlaysRenderer.drawWatermark`.

use msnip_core::{
    BackdropAspectRatio, BackdropStyle, CaptureWatermarkConfig, Point, Rect, Rgba, Size,
    WatermarkStyle,
};
use tiny_skia::{
    BlendMode, Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Pixmap, PixmapMut,
    PixmapPaint, Point as SkPoint, SpreadMode, Stroke, Transform,
};

use crate::annotations::{box_blur_rgba_3pass, rounded_rect_path, to_skia_color};
use crate::text::{draw_rotated_text_pixmap, draw_text_pixmap, measure_text};

/// Applies anti-aliased rounded-corner clipping to `pixmap` in-place.
pub fn apply_corner_radius(pixmap: &mut PixmapMut<'_>, radius_px: f64) {
    let w = pixmap.width() as f64;
    let h = pixmap.height() as f64;
    let r = radius_px.min(w.min(h) * 0.5);
    if r <= 0.5 {
        return;
    }
    let Some(mut mask) = Mask::new(pixmap.width(), pixmap.height()) else {
        return;
    };
    if let Some(path) = rounded_rect_path(Rect::new(0.0, 0.0, w, h), r) {
        mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    }
    let mask_data = mask.data();
    for (px, &m) in pixmap.pixels_mut().iter_mut().zip(mask_data.iter()) {
        if m == 255 {
            continue;
        }
        if m == 0 {
            *px = tiny_skia::PremultipliedColorU8::TRANSPARENT;
        } else {
            let mf = m as u32;
            let nr = (px.red() as u32 * mf + 127) / 255;
            let ng = (px.green() as u32 * mf + 127) / 255;
            let nb = (px.blue() as u32 * mf + 127) / 255;
            let na = (px.alpha() as u32 * mf + 127) / 255;
            if let Some(pm) =
                tiny_skia::PremultipliedColorU8::from_rgba(nr as u8, ng as u8, nb as u8, na as u8)
            {
                *px = pm;
            }
        }
    }
}

/// Draws quick watermark (Corner badge avoiding rounded corners, or Tiled -24°).
#[allow(clippy::too_many_arguments)]
pub fn draw_watermark(
    pixmap: &mut PixmapMut<'_>,
    raw_text: &str,
    style: WatermarkStyle,
    scale: f64,
    is_dark_bg: bool,
    opacity: f64,
    size_scale: f64,
    corner_radius_pt: f64,
) {
    if style == WatermarkStyle::None {
        return;
    }
    let s = scale.max(1.0);
    let lw = pixmap.width() as f64 / s;
    let lh = pixmap.height() as f64 / s;
    if lw < 1.0 || lh < 1.0 {
        return;
    }
    let trimmed = raw_text.trim();
    let text = if trimmed.is_empty() { "MSnip" } else { trimmed };
    let alpha_scale = opacity.clamp(0.10, 1.0);
    let scale_mul = CaptureWatermarkConfig::clamped_size_scale(size_scale);
    let min_side = lw.min(lh);
    let margin = (min_side * 0.032).clamp(8.0, 22.0).round();

    match style {
        WatermarkStyle::None => {}
        WatermarkStyle::Corner => {
            let base_font = (min_side * 0.036).clamp(10.0, 24.0);
            let mut font_sz = (base_font * scale_mul).clamp(6.0, 96.0);
            let max_pill_w = (lw - margin * 2.0).max(20.0);
            let mut sz = measure_text(text, font_sz, false);
            let mut pad_x = (font_sz * 0.54).round().max(4.0);
            for _ in 0..3 {
                if sz.width + pad_x * 2.0 <= max_pill_w || font_sz <= 6.0 {
                    break;
                }
                let ratio = (max_pill_w - 2.0) / (sz.width + pad_x * 2.0).max(1.0);
                font_sz = (font_sz * ratio).max(6.0);
                sz = measure_text(text, font_sz, false);
                pad_x = (font_sz * 0.54).round().max(4.0);
            }
            let pill_w = (sz.width + pad_x * 2.0).round().clamp(16.0, max_pill_w);
            let pill_h = (sz.height + font_sz * 0.42)
                .round()
                .clamp(14.0, (lh - margin * 2.0).max(14.0));

            // Avoid rounded-corner clipping in bottom-right
            let r_eff = corner_radius_pt.min(min_side * 0.5);
            let diag_inset = (r_eff - margin - pill_h * 0.45).max(0.0)
                * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
            let inset_x = (margin + diag_inset).min((lw - pill_w) * 0.5).max(margin);
            let inset_y = (margin + diag_inset).min((lh - pill_h) * 0.5).max(margin);
            let pill = Rect::new(lw - inset_x - pill_w, lh - inset_y - pill_h, pill_w, pill_h);
            let cr = (pill_h * 0.48).min(pill_w * 0.5);

            let xform = Transform::from_scale(s as f32, s as f32);
            if let Some(path) = rounded_rect_path(pill, cr) {
                let mut fill = Paint::default();
                fill.set_color(
                    Color::from_rgba(
                        0.06,
                        0.08,
                        0.12,
                        ((if is_dark_bg { 0.58 } else { 0.48 }) * alpha_scale) as f32,
                    )
                    .unwrap(),
                );
                fill.anti_alias = true;
                pixmap.fill_path(&path, &fill, FillRule::Winding, xform, None);

                let mut stroke_paint = Paint::default();
                stroke_paint.set_color(
                    Color::from_rgba(1.0, 1.0, 1.0, (0.22 * alpha_scale) as f32).unwrap(),
                );
                stroke_paint.anti_alias = true;
                pixmap.stroke_path(
                    &path,
                    &stroke_paint,
                    &Stroke {
                        width: 0.8,
                        ..Stroke::default()
                    },
                    xform,
                    None,
                );
            }
            let fg = Rgba::new(255, 255, 255, (0.92 * alpha_scale * 255.0).round() as u8);
            draw_text_pixmap(
                pixmap,
                text,
                Point::new(
                    pill.min_x() + (pill_w - sz.width) * 0.5 + 2.0,
                    pill.min_y() + (pill_h - sz.height) * 0.5 + 1.0,
                ),
                font_sz,
                s,
                fg,
                true,
                false,
            );
        }
        WatermarkStyle::Tiled => {
            let diag = lw.hypot(lh);
            let base_font = (min_side * 0.045).clamp(11.0, 30.0);
            let font_sz = (base_font * scale_mul).clamp(7.0, 120.0);
            let sz = measure_text(text, font_sz, false);
            let step_x = (sz.width + font_sz * 2.0).max(font_sz * 5.0);
            let step_y = (font_sz * 3.4).max(26.0);
            let half_span = diag * 0.65;
            let max_rows = (half_span / step_y).ceil() as i32 + 1;
            let max_cols = ((half_span + sz.width) / step_x).ceil() as i32 + 1;

            let fg = if is_dark_bg {
                Rgba::new(255, 255, 255, (0.24 * alpha_scale * 255.0).round() as u8)
            } else {
                Rgba::new(26, 31, 46, (0.20 * alpha_scale * 255.0).round() as u8)
            };

            let angle = -24.0_f64.to_radians();
            let (sin_a, cos_a) = angle.sin_cos();
            let mid_x = lw * 0.5;
            let mid_y = lh * 0.5;
            for row in -max_rows..=max_rows {
                let ry = row as f64 * step_y;
                let shift = if (row & 1) == 0 { 0.0 } else { step_x * 0.5 };
                for col in -max_cols..=max_cols {
                    let rx = col as f64 * step_x + shift;
                    let cx = mid_x + rx * cos_a - ry * sin_a;
                    let cy = mid_y + rx * sin_a + ry * cos_a;
                    if cx < -sz.width || cx > lw + sz.width || cy < -sz.height || cy > lh + sz.height
                    {
                        continue;
                    }
                    draw_rotated_text_pixmap(pixmap, text, Point::new(cx, cy), -24.0, font_sz, s, fg);
                }
            }
        }
    }
}

/// Wraps a rendered card `Pixmap` in a gradient backdrop with aspect framing,
/// blurred drop shadow, inner rounded corner clip, and glass highlight rim.
pub fn apply_backdrop(
    card: &Pixmap,
    style: BackdropStyle,
    image_scale: f64,
    inner_corner_radius_pt: f64,
    aspect_ratio: BackdropAspectRatio,
    watermark_text: &str,
) -> Option<Pixmap> {
    if style == BackdropStyle::None {
        return None;
    }
    let stops = style.gradient_stops();
    if stops.len() < 2 {
        return None;
    }
    let s = image_scale.max(1.0);
    let logical_sz = Size::new(card.width() as f64 / s, card.height() as f64 / s);
    let pad_px = ((BackdropStyle::padding_points(logical_sz) * s).round() as u32).max(16);
    let mut canvas_w = card.width() + pad_px * 2;
    let mut canvas_h = card.height() + pad_px * 2;

    if let Some(target_ratio) = aspect_ratio.numeric_ratio() {
        let cur = canvas_w as f64 / canvas_h.max(1) as f64;
        if cur < target_ratio {
            canvas_w = (canvas_h as f64 * target_ratio).round() as u32;
        } else if cur > target_ratio {
            canvas_h = (canvas_w as f64 / target_ratio).round() as u32;
        }
    }

    let mut out = Pixmap::new(canvas_w, canvas_h)?;

    // 1) Diagonal linear gradient
    let sk_stops: Vec<GradientStop> = stops
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            GradientStop::new(i as f32 / (stops.len() - 1).max(1) as f32, to_skia_color(c))
        })
        .collect();
    if let Some(shader) = LinearGradient::new(
        SkPoint::from_xy(0.0, 0.0),
        SkPoint::from_xy(canvas_w as f32, canvas_h as f32),
        sk_stops,
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: false,
            ..Paint::default()
        };
        if let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, canvas_w as f32, canvas_h as f32) {
            out.fill_rect(r, &paint, Transform::identity(), None);
        }
    }

    let card_x = (canvas_w - card.width()) / 2;
    let card_y = (canvas_h - card.height()) / 2;
    let card_rect = Rect::new(
        card_x as f64,
        card_y as f64,
        card.width() as f64,
        card.height() as f64,
    );
    let eff_corner_pt = if inner_corner_radius_pt > 0.5 {
        inner_corner_radius_pt
    } else {
        12.0
    };
    let r_px = (eff_corner_pt * s).min(card.width().min(card.height()) as f64 * 0.5);

    // 2) Soft blurred window drop shadow (computed at 1/4 resolution for speed)
    let ds = 4usize;
    let sw = (canvas_w as usize / ds).max(4);
    let sh = (canvas_h as usize / ds).max(4);
    if let Some(mut shadow_pm) = Pixmap::new(sw as u32, sh as u32) {
        let sh_rect = Rect::new(
            card_rect.x / ds as f64,
            (card_rect.y + 10.0 * s) / ds as f64,
            card_rect.width / ds as f64,
            card_rect.height / ds as f64,
        );
        if let Some(sp) = rounded_rect_path(sh_rect, r_px / ds as f64) {
            let mut p = Paint::default();
            p.set_color(Color::from_rgba(0.0, 0.0, 0.0, 0.42).unwrap());
            p.anti_alias = true;
            shadow_pm.fill_path(&sp, &p, FillRule::Winding, Transform::identity(), None);
        }
        let blur_r = ((14.0 * s / ds as f64).round() as usize).clamp(2, 24);
        box_blur_rgba_3pass(shadow_pm.data_mut(), sw, sh, blur_r);
        out.draw_pixmap(
            0,
            0,
            shadow_pm.as_ref(),
            &PixmapPaint {
                opacity: 1.0,
                blend_mode: BlendMode::SourceOver,
                quality: tiny_skia::FilterQuality::Bilinear,
            },
            Transform::from_scale(canvas_w as f32 / sw as f32, canvas_h as f32 / sh as f32),
            None,
        );
    }

    // 3) Rounded-corner clipped card
    let mut clipped_card = card.clone();
    apply_corner_radius(&mut clipped_card.as_mut(), r_px);
    out.draw_pixmap(
        card_x as i32,
        card_y as i32,
        clipped_card.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );

    // 4) Subtle 1px highlight glass rim
    if let Some(rim_path) = rounded_rect_path(card_rect, r_px) {
        let mut rim_paint = Paint::default();
        rim_paint.set_color(Color::from_rgba(1.0, 1.0, 1.0, 0.24).unwrap());
        rim_paint.anti_alias = true;
        out.stroke_path(
            &rim_path,
            &rim_paint,
            &Stroke {
                width: (0.85 * s).max(1.0) as f32,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }

    // 5) Optional footer watermark
    let wm = watermark_text.trim();
    if !wm.is_empty() {
        let font_pt = 11.5;
        let sz = measure_text(wm, font_pt, false);
        let fg = if style.is_light_backdrop() {
            Rgba::new(31, 41, 61, 143)
        } else {
            Rgba::new(255, 255, 255, 173)
        };
        draw_text_pixmap(
            &mut out.as_mut(),
            wm,
            Point::new(
                (canvas_w as f64 / s - sz.width - 14.0).max(14.0),
                (canvas_h as f64 / s - sz.height - 10.0).max(8.0),
            ),
            font_pt,
            s,
            fg,
            false,
            false,
        );
    }

    Some(out)
}
