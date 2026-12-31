//! Color swatch pin card renderer, text/code sticky-note pin card renderer,
//! Lanczos thumbnail generator, and PNG decoder for `CaptureHistoryRing`.
//!
//! 1:1 port of `ColorSampling.renderColorPinCard` and `TextPinCardRenderer.swift`.

use image::imageops::FilterType;
use image::RgbaImage as DynRgbaImage;
use msnip_core::{ColorCopyFormat, Point, Rect, Rgba};
use tiny_skia::{Color, FillRule, Paint, Pixmap, Stroke, Transform};

use crate::RgbaImage;
use crate::annotations::{rounded_rect_path, to_skia_color};
use crate::text::{draw_text_pixmap, measure_text};

/// Renders a PixPin-style 224×92pt high-DPI color swatch pin card
/// (left 68×68 rounded swatch + right HEX / RGB / HSL reference).
pub fn render_color_pin_card(color: Rgba, scale: f64) -> Option<RgbaImage> {
    let s = scale.max(1.0);
    let w_pt = 224.0;
    let h_pt = 92.0;
    let out_w = (w_pt * s).round() as u32;
    let out_h = (h_pt * s).round() as u32;
    let mut pm = Pixmap::new(out_w, out_h)?;
    let xform = Transform::from_scale(s as f32, s as f32);

    // Card dark background with 8pt corners
    if let Some(bg) = rounded_rect_path(Rect::new(0.0, 0.0, w_pt, h_pt), 8.0) {
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba(0.12, 0.125, 0.145, 0.96).unwrap());
        paint.anti_alias = true;
        pm.fill_path(&bg, &paint, FillRule::Winding, xform, None);
    }

    // Swatch square (12, 12, 68, 68)
    let swatch = Rect::new(12.0, 12.0, 68.0, 68.0);
    crate::html_card::draw_checkerboard(&mut pm, swatch, s, 8.0);
    if let Some(sp) = rounded_rect_path(swatch, 8.0) {
        let mut fill = Paint::default();
        fill.set_color(to_skia_color(color));
        fill.anti_alias = true;
        pm.fill_path(&sp, &fill, FillRule::Winding, xform, None);

        let mut rim = Paint::default();
        rim.set_color(Color::from_rgba(1.0, 1.0, 1.0, 0.22).unwrap());
        rim.anti_alias = true;
        pm.stroke_path(
            &sp,
            &rim,
            &Stroke {
                width: 1.0,
                ..Stroke::default()
            },
            xform,
            None,
        );
    }

    let hex_str = color.formatted(ColorCopyFormat::Hex);
    let rgb_str = format!("RGB: {}, {}, {}", color.r(), color.g(), color.b());
    let (h, sat, lig) = ColorCopyFormat::rgb_to_hsl(color.r() as i32, color.g() as i32, color.b() as i32);
    let hsl_str = format!("HSL: {h}°, {sat}%, {lig}%");

    draw_text_pixmap(
        &mut pm.as_mut(),
        &hex_str,
        Point::new(92.0, 14.0),
        15.0,
        s,
        Rgba::new(255, 255, 255, 255),
        true,
        false,
    );
    let sub_fg = Rgba::new(200, 204, 214, 255);
    draw_text_pixmap(&mut pm.as_mut(), &rgb_str, Point::new(92.0, 41.0), 11.5, s, sub_fg, false, false);
    draw_text_pixmap(&mut pm.as_mut(), &hsl_str, Point::new(92.0, 61.0), 11.5, s, sub_fg, false, false);

    Some(RgbaImage::from_pixmap(&pm, s))
}

/// Detects whether clipboard text looks like source code or JSON.
pub fn looks_like_code(raw: &str) -> bool {
    let trimmed = raw.trim();
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        return true;
    }
    const TOKENS: &[&str] = &[
        "fn ", "func ", "def ", "const ", "let ", "import ", "class ", "struct ", "=>", "->",
        "http://", "https://", "Error:", "Exception",
    ];
    if TOKENS.iter().any(|t| trimmed.contains(t)) {
        return true;
    }
    let sym = trimmed
        .chars()
        .filter(|c| "{}[]();=<>`".contains(*c))
        .count();
    sym >= 6 && (sym as f64 / trimmed.chars().count().max(1) as f64) >= 0.045
}

/// Renders clipboard text or code into a crisp high-DPI sticky-note pin card.
pub fn render_text_pin_card(raw: &str, scale: f64) -> Option<RgbaImage> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }
    let all_lines: Vec<&str> = trimmed.split('\n').collect();
    let max_lines = 24usize;
    let truncated = all_lines.len() > max_lines;
    let mut shown_lines: Vec<String> = all_lines
        .iter()
        .take(max_lines)
        .map(|l| {
            if l.chars().count() > 72 {
                let mut s: String = l.chars().take(71).collect();
                s.push('…');
                s
            } else {
                (*l).to_owned()
            }
        })
        .collect();
    if truncated {
        shown_lines.push(format!("… (共 {} 行)", all_lines.len()));
    }

    let is_code = looks_like_code(trimmed);
    let font_pt = if is_code { 13.0 } else { 14.0 };
    let line_h = font_pt * 1.45;
    let pad_x = 18.0;
    let pad_top = 16.0;
    let footer_h = 26.0;

    let max_line_w = shown_lines
        .iter()
        .map(|l| measure_text(l, font_pt, false).width)
        .fold(0.0_f64, f64::max);
    let card_w = (max_line_w + pad_x * 2.0 + 8.0).clamp(240.0, 520.0).ceil();
    let body_h = (shown_lines.len() as f64 * line_h).clamp(26.0, 520.0).ceil();
    let card_h = pad_top + body_h + 14.0 + footer_h;

    let s = scale.max(1.0);
    let out_w = (card_w * s).round() as u32;
    let out_h = (card_h * s).round() as u32;
    let mut pm = Pixmap::new(out_w, out_h)?;
    let xform = Transform::from_scale(s as f32, s as f32);

    // Background + 3pt Cobalt top accent bar + subtle inner hairline
    if let Some(bg) = tiny_skia::Rect::from_xywh(0.0, 0.0, card_w as f32, card_h as f32) {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba(0.11, 0.12, 0.145, 0.98).unwrap());
        pm.fill_rect(bg, &p, xform, None);
    }
    if let Some(bar) = tiny_skia::Rect::from_xywh(0.0, 0.0, card_w as f32, 3.0) {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba(0.25, 0.56, 0.98, 0.90).unwrap());
        pm.fill_rect(bar, &p, xform, None);
    }
    if let Some(rim) = rounded_rect_path(Rect::new(0.5, 0.5, card_w - 1.0, card_h - 1.0), 2.0) {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba(1.0, 1.0, 1.0, 0.11).unwrap());
        pm.stroke_path(
            &rim,
            &p,
            &Stroke {
                width: 1.0,
                ..Stroke::default()
            },
            xform,
            None,
        );
    }

    let fg = Rgba::new(240, 243, 248, 255);
    for (idx, line) in shown_lines.iter().enumerate() {
        let y = pad_top + idx as f64 * line_h;
        if y + line_h > pad_top + body_h + 2.0 {
            break;
        }
        draw_text_pixmap(&mut pm.as_mut(), line, Point::new(pad_x, y), font_pt, s, fg, false, false);
    }

    // Footer divider & metadata
    let div_y = card_h - footer_h;
    if let Some(div) =
        tiny_skia::Rect::from_xywh(pad_x as f32, div_y as f32, (card_w - pad_x * 2.0) as f32, 1.0)
    {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba(1.0, 1.0, 1.0, 0.08).unwrap());
        pm.fill_rect(div, &p, xform, None);
    }
    let tag = if is_code { "代码便签" } else { "文本便签" };
    let meta = format!("{tag}  ·  {} 行 · {} 字", all_lines.len(), trimmed.chars().count());
    draw_text_pixmap(
        &mut pm.as_mut(),
        &meta,
        Point::new(pad_x, div_y + 6.0),
        10.5,
        s,
        Rgba::new(150, 156, 170, 255),
        false,
        false,
    );

    Some(RgbaImage::from_pixmap(&pm, s))
}

/// Generates a crisp aspect-preserving thumbnail (e.g. `212×124 px` for the Top Shelf).
pub fn make_thumbnail(img: &RgbaImage, max_w: u32, max_h: u32) -> RgbaImage {
    if img.width == 0 || img.height == 0 {
        return img.clone();
    }
    let sx = max_w as f64 / img.width as f64;
    let sy = max_h as f64 / img.height as f64;
    let ratio = sx.min(sy).min(1.0);
    let out_w = ((img.width as f64 * ratio).round() as u32).max(1);
    let out_h = ((img.height as f64 * ratio).round() as u32).max(1);
    if out_w as usize == img.width && out_h as usize == img.height {
        return img.clone();
    }
    let Some(src) = DynRgbaImage::from_raw(img.width as u32, img.height as u32, img.rgba.clone())
    else {
        return img.clone();
    };
    let resized = image::imageops::resize(&src, out_w, out_h, FilterType::Lanczos3);
    RgbaImage {
        width: out_w as usize,
        height: out_h as usize,
        scale_factor: 2.0,
        rgba: resized.into_raw(),
    }
}

/// Decodes PNG bytes into an `RgbaImage` (for on-demand loading from `CaptureHistoryRing`).
pub fn decode_png_rgba_bytes(bytes: &[u8]) -> Option<RgbaImage> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let w = info.width as usize;
    let h = info.height as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(w * h * 4);
            for c in raw.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(w * h * 4);
            for c in raw.chunks_exact(2) {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(w * h * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    Some(RgbaImage {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba,
    })
}
