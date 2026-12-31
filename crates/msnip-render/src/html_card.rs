//! Pure-Rust HTML -> rich-text pin card renderer and image-file/bytes decoders
//! for Snipaste F3 clipboard paste (HTML text, image files, clipboard images).

use std::path::Path;

use msnip_core::{Point, Rect, Rgba};
use tiny_skia::{Color, FillRule, Paint, Pixmap, Stroke, Transform};

use crate::annotations::{rounded_rect_path, to_skia_color};
use crate::text::{draw_text_pixmap, measure_text};
use crate::RgbaImage;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Span {
    pub(crate) text: String,
    pub(crate) bold: bool,
    pub(crate) color: Option<Rgba>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct StyleState {
    bold: bool,
    color: Option<Rgba>,
}

/// Decodes image bytes (PNG/JPEG/BMP/WebP/TIFF/GIF/TGA/ICO) into straight RGBA8.
/// TGA and ICO are decoded by compact built-in pure-Rust decoders below so we
/// do not alter the unified `image` crate feature set of upstream UI crates.
pub fn decode_image_bytes_rgba(bytes: &[u8]) -> Option<RgbaImage> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() >= 4 && bytes[0..4] == [0, 0, 1, 0] {
        if let Some(img) = decode_ico_bytes(bytes) {
            return Some(img);
        }
    }
    if let Some(img) = decode_tga_bytes(bytes) {
        return Some(img);
    }
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    if w == 0 || h == 0 {
        return None;
    }
    Some(RgbaImage {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba: rgba.into_raw(),
    })
}

/// Loads an image file from disk (PNG, JPG, BMP, TGA, ICO, TIFF, GIF, WebP).
pub fn decode_image_file_rgba(path: &Path) -> Option<RgbaImage> {
    let bytes = std::fs::read(path).ok()?;
    decode_image_bytes_rgba(&bytes)
}

fn le_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Minimal TGA decoder (type 2/3 uncompressed, 10/11 RLE; 24/32 bpp true-color
/// and 8-bit grayscale; origin orientation bit honored).
fn decode_tga_bytes(b: &[u8]) -> Option<RgbaImage> {
    if b.len() < 18 {
        return None;
    }
    let id_len = b[0] as usize;
    let cmap_type = b[1];
    let img_type = b[2];
    if cmap_type != 0 {
        return None;
    }
    let w = le_u16(b, 12) as usize;
    let h = le_u16(b, 14) as usize;
    let bpp = b[16];
    let desc = b[17];
    if w == 0 || h == 0 || w > 32768 || h > 32768 || id_len > 255 {
        return None;
    }
    let bytes_pp = (bpp as usize) / 8;
    if !(bytes_pp == 3 || bytes_pp == 4 || (bytes_pp == 1 && (img_type == 3 || img_type == 11))) {
        return None;
    }
    if !matches!(img_type, 2 | 3 | 10 | 11) {
        return None;
    }
    let total_px = w.checked_mul(h)?;
    let mut raw_px: Vec<u8> = Vec::with_capacity(total_px * bytes_pp);
    let mut pos = 18 + id_len;
    if matches!(img_type, 10 | 11) {
        while raw_px.len() < total_px * bytes_pp && pos < b.len() {
            let hdr = b[pos];
            pos += 1;
            let count = ((hdr & 0x7F) as usize) + 1;
            if hdr & 0x80 != 0 {
                if pos + bytes_pp > b.len() {
                    return None;
                }
                for _ in 0..count {
                    raw_px.extend_from_slice(&b[pos..pos + bytes_pp]);
                }
                pos += bytes_pp;
            } else {
                let bytes_n = count * bytes_pp;
                if pos + bytes_n > b.len() {
                    return None;
                }
                raw_px.extend_from_slice(&b[pos..pos + bytes_n]);
                pos += bytes_n;
            }
        }
    } else {
        let bytes_n = total_px * bytes_pp;
        if pos + bytes_n > b.len() {
            return None;
        }
        raw_px.extend_from_slice(&b[pos..pos + bytes_n]);
    }
    if raw_px.len() < total_px * bytes_pp {
        return None;
    }
    let top_origin = desc & 0x20 != 0;
    let right_origin = desc & 0x10 != 0;
    let mut rgba = vec![255u8; total_px * 4];
    for y in 0..h {
        for x in 0..w {
            let sy = if top_origin { y } else { h - 1 - y };
            let sx = if right_origin { w - 1 - x } else { x };
            let so = (sy * w + sx) * bytes_pp;
            let doff = (y * w + x) * 4;
            if bytes_pp == 1 {
                let g = raw_px[so];
                rgba[doff] = g;
                rgba[doff + 1] = g;
                rgba[doff + 2] = g;
            } else {
                rgba[doff] = raw_px[so + 2];
                rgba[doff + 1] = raw_px[so + 1];
                rgba[doff + 2] = raw_px[so];
                rgba[doff + 3] = if bytes_pp == 4 { raw_px[so + 3] } else { 255 };
            }
        }
    }
    Some(RgbaImage {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba,
    })
}

/// Minimal ICO decoder: picks largest/best entry; supports embedded PNG
/// (standard since Windows Vista) and uncompressed 32/24bpp BMP DIB frames.
fn decode_ico_bytes(b: &[u8]) -> Option<RgbaImage> {
    if b.len() < 6 {
        return None;
    }
    let count = le_u16(b, 4) as usize;
    if count == 0 || count > 256 || b.len() < 6 + count * 16 {
        return None;
    }
    let mut best: Option<(u32, usize, usize)> = None; // (score, offset, size)
    for i in 0..count {
        let e = 6 + i * 16;
        let wb = if b[e] == 0 { 256 } else { b[e] as usize };
        let hb = if b[e + 1] == 0 { 256 } else { b[e + 1] as usize };
        let bpp = le_u16(b, e + 6) as u32;
        let size = le_u32(b, e + 8) as usize;
        let off = le_u32(b, e + 12) as usize;
        if size == 0 || off + size > b.len() {
            continue;
        }
        let score = (wb * hb) as u32 * 64 + bpp;
        if best.map_or(true, |(bs, _, _)| score > bs) {
            best = Some((score, off, size));
        }
    }
    let (_, off, size) = best?;
    let entry = &b[off..off + size];
    if entry.len() >= 8 && entry[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return image::load_from_memory(entry).ok().map(|d| {
            let rgba = d.to_rgba8();
            RgbaImage {
                width: rgba.width() as usize,
                height: rgba.height() as usize,
                scale_factor: 1.0,
                rgba: rgba.into_raw(),
            }
        });
    }
    decode_ico_dib(entry)
}

fn decode_ico_dib(dib: &[u8]) -> Option<RgbaImage> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = le_u32(dib, 0) as usize;
    if header_size < 40 {
        return None;
    }
    let w = le_u32(dib, 4) as i32 as usize;
    let full_h = le_u32(dib, 8) as i32 as usize;
    if w == 0 || w > 1024 || full_h < 2 {
        return None;
    }
    let h = full_h / 2;
    let planes = le_u16(dib, 12);
    let bpp = le_u16(dib, 14) as usize;
    let compression = le_u32(dib, 16);
    let _ = planes;
    if compression != 0 || (bpp != 32 && bpp != 24) {
        return None;
    }
    let bpp_bytes = bpp / 8;
    let stride = (w * bpp_bytes + 3) & !3;
    let xor_off = header_size;
    let xor_len = stride.checked_mul(h)?;
    let mask_off = xor_off + xor_len;
    if mask_off > dib.len() {
        return None;
    }
    let mask_stride = (w + 31) / 32 * 4;
    let has_and_mask = mask_off + mask_stride * h <= dib.len();
    let mut rgba = vec![255u8; w * h * 4];
    let mut any_nonzero_alpha = false;
    for y in 0..h {
        let sy = h - 1 - y;
        let row = xor_off + sy * stride;
        for x in 0..w {
            let so = row + x * bpp_bytes;
            if so + bpp_bytes > dib.len() {
                return None;
            }
            let a = if bpp_bytes == 4 { dib[so + 3] } else { 255 };
            if a != 0 {
                any_nonzero_alpha = true;
            }
            let doff = (y * w + x) * 4;
            rgba[doff] = dib[so + 2];
            rgba[doff + 1] = dib[so + 1];
            rgba[doff + 2] = dib[so];
            rgba[doff + 3] = a;
        }
    }
    if has_and_mask {
        let full_mask_alpha = bpp_bytes == 3 || !any_nonzero_alpha;
        // 24bpp ICO has no alpha channel, so transparency comes entirely from the
        // AND mask. 32bpp with an all-zero alpha channel also uses the AND mask;
        // 32bpp with real alpha only applies set AND-mask bits as transparency.
        for y in 0..h {
            let mrow = mask_off + (h - 1 - y) * mask_stride;
            for x in 0..w {
                let byte = dib[mrow + x / 8];
                let bit = (byte >> (7 - (x % 8))) & 1;
                if full_mask_alpha {
                    rgba[(y * w + x) * 4 + 3] = if bit == 1 { 0 } else { 255 };
                } else if bit == 1 {
                    rgba[(y * w + x) * 4 + 3] = 0;
                }
            }
        }
    }
    Some(RgbaImage {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba,
    })
}

/// Renders HTML text into a clean light-background rich card pin (preserving
/// line breaks, bold, inline colors, lists and paragraphs).
pub fn render_html_pin_card(html: &str, scale: f64) -> Option<RgbaImage> {
    let lines = html_to_styled_lines(html);
    if lines.iter().all(|l| l.iter().all(|s| s.text.trim().is_empty())) {
        return None;
    }

    let font_pt = 14.0_f64;
    let line_h = 21.0_f64;
    let pad_x = 20.0_f64;
    let pad_top = 18.0_f64;
    let pad_bottom = 18.0_f64;
    let max_text_w = 560.0_f64;

    let wrapped = wrap_styled_lines(&lines, font_pt, max_text_w, 40);
    let mut actual_max_w: f64 = 0.0;
    for line in &wrapped {
        let w: f64 = line
            .iter()
            .map(|s| measure_text(&s.text, font_pt, false).width)
            .sum();
        actual_max_w = actual_max_w.max(w);
    }
    let card_w = (actual_max_w + pad_x * 2.0).clamp(220.0, max_text_w + pad_x * 2.0).ceil();
    let card_h = (pad_top + wrapped.len() as f64 * line_h + pad_bottom).ceil();

    let s = scale.max(1.0);
    let out_w = (card_w * s).round().max(1.0) as u32;
    let out_h = (card_h * s).round().max(1.0) as u32;
    let mut pm = Pixmap::new(out_w, out_h)?;
    let xform = Transform::from_scale(s as f32, s as f32);

    if let Some(bg) = rounded_rect_path(Rect::new(0.0, 0.0, card_w, card_h), 8.0) {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba8(0xFC, 0xFC, 0xFE, 255));
        pm.fill_path(&bg, &p, FillRule::Winding, xform, None);
    }
    if let Some(rim) = rounded_rect_path(Rect::new(0.5, 0.5, card_w - 1.0, card_h - 1.0), 8.0) {
        let mut p = Paint::default();
        p.set_color(Color::from_rgba8(0, 0, 0, 40));
        pm.stroke_path(&rim, &p, &Stroke { width: 1.0, ..Stroke::default() }, xform, None);
    }

    let default_fg = Rgba::new(0x1E, 0x22, 0x2A, 255);
    for (row, line) in wrapped.iter().enumerate() {
        let mut x = pad_x;
        let y = pad_top + row as f64 * line_h;
        for span in line {
            let fg = span.color.unwrap_or(default_fg);
            draw_text_pixmap(&mut pm.as_mut(), &span.text, Point::new(x, y), font_pt, s, fg, span.bold, false);
            x += measure_text(&span.text, font_pt, false).width;
        }
    }

    Some(RgbaImage::from_pixmap(&pm, s))
}

fn wrap_styled_lines(lines: &[Vec<Span>], font_pt: f64, max_w: f64, max_rows: usize) -> Vec<Vec<Span>> {
    let mut out: Vec<Vec<Span>> = Vec::new();
    for line in lines {
        let mut cur: Vec<Span> = Vec::new();
        let mut cur_w = 0.0_f64;
        for span in line {
            // Split span into character clusters (keeps CJK & words reasonably wrapped).
            for ch in span.text.chars() {
                let ch_s = ch.to_string();
                let ch_w = measure_text(&ch_s, font_pt, false).width;
                if cur_w + ch_w > max_w && !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0.0;
                    if out.len() >= max_rows {
                        push_ellipsis(&mut out, font_pt);
                        return out;
                    }
                    if ch == ' ' {
                        continue;
                    }
                }
                if let Some(last) = cur.last_mut()
                    && last.bold == span.bold
                    && last.color == span.color
                {
                    last.text.push(ch);
                } else {
                    cur.push(Span {
                        text: ch_s,
                        bold: span.bold,
                        color: span.color,
                    });
                }
                cur_w += ch_w;
            }
        }
        if !cur.is_empty() || line.is_empty() {
            out.push(cur);
        }
        if out.len() > max_rows {
            out.truncate(max_rows);
            push_ellipsis(&mut out, font_pt);
            return out;
        }
    }
    out
}

fn push_ellipsis(rows: &mut Vec<Vec<Span>>, _font_pt: f64) {
    if let Some(last) = rows.last_mut() {
        last.push(Span {
            text: " …".into(),
            bold: false,
            color: Some(Rgba::new(0x88, 0x90, 0xA0, 255)),
        });
    }
}

/// Converts HTML markup into styled lines (pure Rust, zero OS deps).
pub(crate) fn html_to_styled_lines(html: &str) -> Vec<Vec<Span>> {
    let cleaned = strip_script_style(html);
    let mut lines = vec![Vec::new()];
    html_lines_interleaved(&cleaned, &mut lines);
    while lines.first().is_some_and(|l| l.iter().all(|s| s.text.trim().is_empty())) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.iter().all(|s| s.text.trim().is_empty())) {
        lines.pop();
    }
    for l in &mut lines {
        l.retain(|s| !s.text.is_empty());
    }
    lines
}

fn html_lines_interleaved(html: &str, out: &mut Vec<Vec<Span>>) {
    out.clear();
    out.push(Vec::new());
    let mut stack: Vec<(String, StyleState)> = Vec::new();
    let mut style = StyleState { bold: false, color: None };
    let mut i = 0;
    while i < html.len() {
        if html[i..].starts_with("<!--") {
            if let Some(end) = html[i + 4..].find("-->") {
                i += 4 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if html.as_bytes()[i] == b'<' {
            if let Some(close_rel) = html[i..].find('>') {
                let inside = html[i + 1..i + close_rel].trim();
                let lower = inside.to_ascii_lowercase();
                let closing = lower.starts_with('/');
                let tag_body = if closing { inside[1..].trim_start() } else { inside };
                let name_end = tag_body
                    .find(|c: char| !c.is_ascii_alphanumeric())
                    .unwrap_or(tag_body.len());
                let name = tag_body[..name_end].to_ascii_lowercase();
                let attrs = tag_body[name_end..].to_owned();
                if name == "br" || (!closing && matches!(
                    name.as_str(),
                    "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                        | "pre" | "blockquote" | "section" | "article"
                )) || (closing && matches!(
                    name.as_str(),
                    "p" | "div" | "li" | "tr" | "ul" | "ol" | "table" | "h1" | "h2" | "h3"
                        | "h4" | "h5" | "h6" | "pre" | "blockquote"
                )) {
                    push_break(out);
                }
                if closing {
                    if name == "b" || name == "strong" {
                        if let Some(pos) = stack.iter().rposition(|(t, _)| t == "b") {
                            stack.truncate(pos);
                        }
                    } else if name == "font" || name == "span" {
                        if let Some(pos) = stack
                            .iter()
                            .rposition(|(t, _)| t == &name || (name == "span" && t == "font"))
                        {
                            stack.truncate(pos);
                        }
                    }
                    style = stack
                        .last()
                        .map(|(_, s)| *s)
                        .unwrap_or(StyleState { bold: false, color: None });
                } else if !inside.ends_with('/') {
                    if name == "b" || name == "strong" {
                        stack.push(("b".into(), style));
                        style.bold = true;
                    } else if name == "font" || name == "span" {
                        let col = extract_color_attr(&attrs);
                        stack.push((name.clone(), style));
                        if col.is_some() {
                            style.color = col;
                        }
                    }
                }
                i += close_rel + 1;
                continue;
            }
        }
        let next = html[i..].find('<').map(|r| i + r).unwrap_or(html.len());
        append_styled_text(&html[i..next], &style, out);
        i = next;
    }
}

fn push_break(lines: &mut Vec<Vec<Span>>) {
    if let Some(line) = lines.last_mut() {
        if let Some(last) = line.last_mut() {
            while last.text.ends_with(' ') {
                last.text.pop();
            }
            if last.text.is_empty() {
                line.pop();
            }
        }
    }
    let trailing_empty = lines.iter().rev().take_while(|l| l.is_empty()).count();
    if trailing_empty < 1 {
        lines.push(Vec::new());
    }
}

fn append_styled_text(raw: &str, style: &StyleState, lines: &mut Vec<Vec<Span>>) {
    let decoded = decode_entities(raw);
    let mut collapsed = String::with_capacity(decoded.len());
    let mut prev_ws = false;
    for c in decoded.chars() {
        if c == '\n' || c == '\r' {
            if !prev_ws {
                collapsed.push(' ');
            }
            prev_ws = true;
            continue;
        }
        if c.is_whitespace() {
            if !prev_ws {
                collapsed.push(' ');
            }
            prev_ws = true;
        } else {
            collapsed.push(c);
            prev_ws = false;
        }
    }
    if lines.last().is_none_or(|l| l.is_empty()) {
        collapsed = collapsed.trim_start().to_owned();
    }
    if collapsed.is_empty() {
        return;
    }
    let line = lines.last_mut().unwrap();
    if let Some(last) = line.last_mut()
        && last.bold == style.bold
        && last.color == style.color
    {
        last.text.push_str(&collapsed);
    } else {
        line.push(Span {
            text: collapsed,
            bold: style.bold,
            color: style.color,
        });
    }
}

fn strip_script_style(html: &str) -> String {
    let mut s = html.to_owned();
    for tag in ["script", "style"] {
        loop {
            let lower = s.to_ascii_lowercase();
            let Some(open) = lower.find(&format!("<{tag}")) else {
                break;
            };
            let Some(close_rel) = lower[open..].find(&format!("</{tag}>")) else {
                s.truncate(open);
                break;
            };
            let end = open + close_rel + tag.len() + 3;
            s.replace_range(open..end, " ");
        }
    }
    s
}

fn decode_entities(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(semi) = after.find(';').filter(|&s| s <= 12) {
            let ent = &after[..semi];
            let decoded: Option<char> = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                "hellip" => Some('…'),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => {
                    ent[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn extract_color_attr(attrs: &str) -> Option<Rgba> {
    let lower = attrs.to_ascii_lowercase();
    // Parse `style` attribute as `property: value;` declarations so
    // `background-color` / `border-color` never masquerade as text `color`.
    for (style_pos, _) in lower.match_indices("style") {
        let prev_ok = style_pos == 0
            || attrs[..style_pos]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if !prev_ok {
            continue;
        }
        let after = attrs[style_pos + 5..].trim_start();
        let Some(after_eq) = after.strip_prefix('=') else {
            continue;
        };
        let after_eq = after_eq.trim_start();
        let quote = after_eq.chars().next().filter(|c| *c == '"' || *c == '\'');
        let inner = if let Some(q) = quote {
            let body = &after_eq[1..];
            let end = body.find(q).unwrap_or(body.len());
            &body[..end]
        } else {
            after_eq.split_whitespace().next().unwrap_or(after_eq)
        };
        for decl in inner.split(';') {
            let Some((prop, val)) = decl.split_once(':') else {
                continue;
            };
            if !prop.trim().eq_ignore_ascii_case("color") {
                continue;
            }
            let clean = val.trim();
            let clean = clean.strip_suffix("!important").unwrap_or(clean).trim();
            if let Some(c) = Rgba::parse_color_string(clean) {
                return Some(c);
            }
        }
        break;
    }
    // `color="..."` / `color='...'` / `color=red` attribute (not `bgcolor=`).
    for (p, _) in lower.match_indices("color=") {
        let prev_ok = p == 0
            || attrs[..p]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '<');
        if !prev_ok {
            continue;
        }
        let rest = &attrs[p + 6..];
        let val = if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
            let body = &rest[1..];
            &body[..body.find(q).unwrap_or(body.len())]
        } else {
            &rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())]
        };
        if let Some(c) = Rgba::parse_color_string(val.trim()) {
            return Some(c);
        }
    }
    None
}

/// Draws a checkerboard under translucent color swatches so Alpha is visible.
pub(crate) fn draw_checkerboard(pm: &mut Pixmap, rect: Rect, s: f64, _radius: f64) {
    let rect = rect.inset_by(-5.0, -5.0);
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    if let Some(bg) = rounded_rect_path(rect, 2.0) {
        let mut p = Paint::default();
        p.set_color(to_skia_color(Rgba::new(235, 237, 242, 255)));
        pm.fill_path(&bg, &p, FillRule::Winding, Transform::from_scale(s as f32, s as f32), None);
    }
    let cell = 8.5_f64;
    let xform = Transform::from_scale(s as f32, s as f32);
    let nx = (rect.width / cell).ceil() as usize;
    let ny = (rect.height / cell).ceil() as usize;
    for gy in 0..ny {
        for gx in 0..nx {
            if (gx + gy) % 2 != 0 {
                continue;
            }
            let cx = rect.x + gx as f64 * cell;
            let cy = rect.y + gy as f64 * cell;
            let cw = cell.min(rect.max_x() - cx);
            let ch = cell.min(rect.max_y() - cy);
            if cw <= 0.0 || ch <= 0.0 {
                continue;
            }
            let sk_rect = tiny_skia::Rect::from_xywh(cx as f32, cy as f32, cw as f32, ch as f32);
            if let Some(r) = sk_rect {
                // Mask via clip would be ideal; keep checker inside rounded swatch by shrinking edge cells.
                if cx < rect.x + 2.0 || cy < rect.y + 2.0 || cx + cw > rect.max_x() - 2.0 || cy + ch > rect.max_y() - 2.0 {
                    continue;
                }
                let mut p = Paint::default();
                p.set_color(Color::from_rgba8(190, 195, 205, 255));
                pm.fill_rect(r, &p, xform, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_parser_preserves_lines_bold_and_colors() {
        let html = r#"<div>你好 <b>世界</b><br><span style="color: #FF0000;">红字 &amp; A</span><script>alert(1)</script></div>"#;
        let lines = html_to_styled_lines(html);
        assert_eq!(lines.len(), 2, "expected 2 lines: {lines:?}");
        assert!(lines[0].iter().any(|s| s.text.contains("世界") && s.bold));
        assert!(lines[1].iter().any(|s| s.text.contains("红字 & A") && s.color.is_some()));
        let card = render_html_pin_card(html, 2.0).unwrap();
        assert!(card.width > 100 && card.height > 40);
    }

    #[test]
    fn html_entity_and_color_attr_parsing() {
        let lines = html_to_styled_lines("<p><font color='#00FF00'>A&nbsp;B</font></p>");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0][0].text, "A B");
        assert_eq!(lines[0][0].color, Some(Rgba::new(0, 255, 0, 255)));
    }

    #[test]
    fn decode_png_bytes_roundtrip() {
        let img = RgbaImage {
            width: 4,
            height: 3,
            scale_factor: 1.0,
            rgba: vec![120u8; 4 * 3 * 4],
        };
        let png = crate::encode_png_bytes(&img).unwrap();
        let back = decode_image_bytes_rgba(&png).unwrap();
        assert_eq!(back.width, 4);
        assert_eq!(back.height, 3);
    }

    #[test]
    fn tga_uncompressed_and_rle_decode_with_origin_flip() {
        // 2x2 uncompressed 24bpp bottom-left origin: rows in file = bottom row, top row.
        let mut tga = vec![0u8; 18];
        tga[2] = 2;
        tga[12..14].copy_from_slice(&2u16.to_le_bytes());
        tga[14..16].copy_from_slice(&2u16.to_le_bytes());
        tga[16] = 24;
        tga[17] = 0x00; // bottom-left origin
        // bottom row: blue(BGR), green(BGR)
        tga.extend_from_slice(&[255, 0, 0, 0, 255, 0]);
        // top row: red(BGR), white(BGR)
        tga.extend_from_slice(&[0, 0, 255, 255, 255, 255]);
        let img = decode_tga_bytes(&tga).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(&img.rgba[0..4], &[255, 0, 0, 255], "top-left must be red");
        assert_eq!(&img.rgba[4..8], &[255, 255, 255, 255], "top-right white");
        assert_eq!(&img.rgba[8..12], &[0, 0, 255, 255], "bottom-left blue");

        // RLE 1x2 type 10: packet 0x80|1 (2 repeats) of BGR red.
        let mut rle = vec![0u8; 18];
        rle[2] = 10;
        rle[12..14].copy_from_slice(&1u16.to_le_bytes());
        rle[14..16].copy_from_slice(&2u16.to_le_bytes());
        rle[16] = 32;
        rle.push(0x81);
        rle.extend_from_slice(&[10, 20, 200, 255]);
        let rimg = decode_tga_bytes(&rle).unwrap();
        assert_eq!(&rimg.rgba[0..4], &[200, 20, 10, 255]);
        assert_eq!(&rimg.rgba[4..8], &[200, 20, 10, 255]);
    }

    #[test]
    fn ico_with_embedded_png_decodes() {
        let img = RgbaImage { width: 8, height: 6, scale_factor: 1.0, rgba: vec![99u8; 8 * 6 * 4] };
        let png = crate::encode_png_bytes(&img).unwrap();
        let mut ico = vec![0, 0, 1, 0, 1, 0];
        ico.extend_from_slice(&[8, 6, 0, 0, 1, 0, 32, 0]);
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png);
        let out = decode_ico_bytes(&ico).unwrap();
        assert_eq!((out.width, out.height), (8, 6));
    }

    #[test]
    fn html_color_attr_ignores_background_and_bgcolor() {
        // Only background-color present -> no text color.
        assert_eq!(
            extract_color_attr("style=\"background-color: #ff0000;\""),
            None
        );
        // Explicit color wins even after background-color.
        assert_eq!(
            extract_color_attr("style=\"background-color: #ff0000; color: #00ff00\""),
            Some(Rgba::new(0, 255, 0, 255))
        );
        // bgcolor must not match `color=`.
        assert_eq!(extract_color_attr("bgcolor=\"#ff0000\""), None);
        assert_eq!(
            extract_color_attr("bgcolor=\"#ff0000\" color=\"#00ff00\""),
            Some(Rgba::new(0, 255, 0, 255))
        );
    }

    #[test]
    fn ico_24bpp_applies_and_mask_transparency() {
        // Build a 2x2 24bpp DIB icon with 4-byte-aligned AND mask (2 rows of 4 bytes).
        // Width 2 -> XOR stride = 8 bytes, mask stride = 4 bytes.
        let header_size = 40u32;
        let w = 2u32;
        let h = 2u32;
        let xor_bytes = vec![
            // bottom row (BGR): black, black
            0, 0, 0, 0, 0, 0, 0, 0,
            // top row (BGR): red (0,0,255), green (0,255,0)
            0, 0, 255, 0, 255, 0, 0, 0,
        ];
        let mask_bytes = vec![
            0b0100_0000, 0, 0, 0, // bottom row: pixel x=1 transparent
            0b1000_0000, 0, 0, 0, // top row: pixel x=0 transparent
        ];
        let mut dib = Vec::new();
        dib.extend_from_slice(&header_size.to_le_bytes());
        dib.extend_from_slice(&w.to_le_bytes());
        dib.extend_from_slice(&(h * 2).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes()); // planes
        dib.extend_from_slice(&24u16.to_le_bytes()); // bpp
        dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib.extend_from_slice(&0u32.to_le_bytes()); // image size
        dib.extend_from_slice(&0i32.to_le_bytes()); // x ppm
        dib.extend_from_slice(&0i32.to_le_bytes()); // y ppm
        dib.extend_from_slice(&0u32.to_le_bytes()); // clr used
        dib.extend_from_slice(&0u32.to_le_bytes()); // clr important
        dib.extend_from_slice(&xor_bytes);
        dib.extend_from_slice(&mask_bytes);

        let mut ico = vec![0, 0, 1, 0, 1, 0];
        ico.extend_from_slice(&[2, 2, 0, 0, 1, 0, 24, 0]);
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&dib);

        let out = decode_ico_bytes(&ico).unwrap();
        assert_eq!((out.width, out.height), (2, 2));
        // Top-left was masked -> alpha 0; top-right green -> opaque.
        assert_eq!(out.rgba[3], 0, "top-left must be transparent via AND mask");
        assert_eq!(&out.rgba[4..8], &[0, 255, 0, 255]);
        // Bottom-left opaque; bottom-right masked -> alpha 0.
        assert_eq!(out.rgba[11], 255);
        assert_eq!(out.rgba[15], 0, "bottom-right must be transparent via AND mask");
    }
}
