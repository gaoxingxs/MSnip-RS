//! WYSIWYG Cairo + `msnip_render` drawing pipeline for `LinuxCaptureSurface`.
//!
//! Renders the frozen desktop screenshot, dim mask (with rounded-corner cutout),
//! cached WYSIWYG annotations + live draft via `msnip_render::draw_annotations`
//! (100% pixel-identical to export), live watermark preview, secondary handles,
//! 8 selection resize handles, clean 4-way HUD dimension pill, 4-way `PixelCaliper`,
//! and crisp 15×7 nearest-neighbor Magnifier Loupe.

#![cfg(target_os = "linux")]

use msnip_core::{
    CaptureWatermarkConfig, Geometry, PixelCaliper, Point, Rect, ResizeHandle, Size,
    WatermarkStyle,
};
use msnip_ui::CaptureSession;
use nsh_platform_linux::gtk4::cairo;
use tiny_skia::Pixmap;

#[derive(Debug, Clone, PartialEq, Eq)]
struct AnnotationCacheKey {
    session_rev: u64,
    draft_seq: u64,
    sel_x: i32,
    sel_y: i32,
    sel_w: u32,
    sel_h: u32,
    watermark: u8,
    corner_radius_10x: i32,
}

#[derive(Default)]
pub struct AnnotationLayerCache {
    key: Option<AnnotationCacheKey>,
    surface: Option<cairo::ImageSurface>,
}

impl AnnotationLayerCache {
    pub fn clear(&mut self) {
        self.key = None;
        self.surface = None;
    }
}

pub struct DrawContext<'a> {
    pub session: &'a CaptureSession,
    pub cached_surface: Option<&'a cairo::ImageSurface>,
    pub mouse_pos: Option<Point>,
    pub spring_rect: Option<Rect>,
    pub draft_seq: u64,
    pub ann_cache: &'a mut AnnotationLayerCache,
}

pub fn draw_capture_surface(cr: &cairo::Context, dc: &mut DrawContext<'_>, w: f64, h: f64) {
    let fw = dc.session.frame.width.max(1) as f64;
    let fh = dc.session.frame.height.max(1) as f64;
    let sx = w / fw;
    let sy = h / fh;

    // 1) Frozen screenshot background
    if let Some(surf) = dc.cached_surface {
        let _ = cr.save();
        cr.scale(sx, sy);
        let _ = cr.set_source_surface(surf, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
    }

    let active_frame_rect = dc.session.selection.or(dc.spring_rect);

    if let Some(fr) = active_frame_rect {
        let wr = Rect::new(fr.x * sx, fr.y * sy, fr.width * sx, fr.height * sy);
        let cr_pt = dc.session.corner_radius_pt;
        let cr_w = (cr_pt * sx).min(wr.width.min(wr.height) * 0.5);

        // 2) Dim mask outside selection (even-odd rounded cutout so corner radius previews live)
        let _ = cr.save();
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.rectangle(0.0, 0.0, w, h);
        cairo_rounded_rect(cr, wr, cr_w);
        cr.set_source_rgba(0.04, 0.06, 0.10, 0.44);
        let _ = cr.fill();
        let _ = cr.restore();

        // 3) Cached WYSIWYG annotations + live draft + live watermark inside selection
        if dc.session.selection.is_some()
            && (!dc.session.doc.is_empty()
                || dc.session.draft.is_some()
                || dc.session.watermark_style != WatermarkStyle::None)
        {
            draw_wysiwyg_annotations_overlay(cr, dc.session, fr, wr, cr_w, dc.draft_seq, dc.ann_cache);
        }

        // 4) Crisp MSnip Cobalt border (#4F90FF)
        let _ = cr.save();
        cairo_rounded_rect(cr, wr.inset_by(1.0, 1.0), (cr_w - 1.0).max(0.0));
        cr.set_source_rgba(0.31, 0.565, 1.0, 0.96);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        let _ = cr.restore();

        // 5) Selected annotation outline + secondary edit handles
        if let Some(sel_idx) = dc.session.selected_annotation
            && let Some(ann) = dc.session.doc.objects().get(sel_idx)
        {
            if let Some(outline) = ann.selection_outline_rect() {
                let ow = Rect::new(
                    outline.x * sx,
                    outline.y * sy,
                    outline.width * sx,
                    outline.height * sy,
                );
                let _ = cr.save();
                cr.set_dash(&[4.0, 3.0], 0.0);
                cr.set_source_rgba(0.31, 0.565, 1.0, 0.95);
                cr.set_line_width(1.2);
                cr.rectangle(ow.x, ow.y, ow.width, ow.height);
                let _ = cr.stroke();
                let _ = cr.restore();
            }
            for hp in ann.editable_handles() {
                let px = hp.point.x * sx;
                let py = hp.point.y * sy;
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                cr.arc(px, py, 4.5, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                cr.set_source_rgba(0.31, 0.565, 1.0, 1.0);
                cr.set_line_width(1.5);
                cr.arc(px, py, 4.5, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
            }
        }

        // 6) 8 selection resize handles (track 45° rounded-corner arc when corner_radius > 0)
        if dc.session.selection.is_some() {
            for handle in ResizeHandle::ALL {
                let hp = handle.point(wr, cr_w);
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                cr.arc(hp.x, hp.y, 4.0, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                cr.set_source_rgba(0.31, 0.565, 1.0, 1.0);
                cr.set_line_width(1.4);
                cr.arc(hp.x, hp.y, 4.0, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
            }
        }

        // 7) Clean 4-way HUD dimension pill
        let label = format!("{} × {}", fr.width.round() as i32, fr.height.round() as i32);
        let pill_w = (label.len() as f64 * 6.8 + 16.0).max(74.0);
        let pill_sz = Size::new(pill_w, 22.0);
        let pill_origin = Geometry::hud_pill_origin(
            pill_sz,
            wr,
            Rect::new(0.0, 0.0, w, h),
            &[],
            8.0,
            8.0,
            7.0,
        );
        let _ = cr.save();
        cairo_rounded_rect(cr, Rect::from_origin_size(pill_origin, pill_sz), 6.0);
        cr.set_source_rgba(0.08, 0.10, 0.14, 0.88);
        let _ = cr.fill();
        cr.set_source_rgba(0.95, 0.96, 0.99, 1.0);
        cr.set_font_size(11.5);
        cr.move_to(pill_origin.x + 8.0, pill_origin.y + 15.0);
        let _ = cr.show_text(&label);
        let _ = cr.restore();
    } else {
        cr.set_source_rgba(0.04, 0.06, 0.10, 0.25);
        cr.rectangle(0.0, 0.0, w, h);
        let _ = cr.fill();
    }

    // 8) 4-way PixelCaliper (#F64160 coral rays)
    if dc.session.caliper_enabled
        && let Some(mp) = dc.mouse_pos
        && let Some(m) = PixelCaliper::measure(mp.x as i32, mp.y as i32, &dc.session.sampler, 26, 22)
    {
        let cx = (m.origin_x as f64 + 0.5) * sx;
        let cy = (m.origin_y as f64 + 0.5) * sy;
        let lx = m.left_px as f64 * sx;
        let rx = (m.right_px + 1) as f64 * sx;
        let ty = m.top_px as f64 * sy;
        let by = (m.bottom_px + 1) as f64 * sy;

        cr.set_source_rgba(0.965, 0.255, 0.376, 0.95);
        cr.set_line_width(1.4);
        cr.move_to(lx, cy);
        cr.line_to(rx, cy);
        cr.move_to(cx, ty);
        cr.line_to(cx, by);
        let _ = cr.stroke();
    }

    // 9) 15×7 crisp pixel Magnifier Loupe (shown before locking selection or in eyedropper mode)
    let show_loupe = dc.session.magnifier_enabled
        && (dc.session.selection.is_none() || dc.session.eyedropper_active);
    if show_loupe && let Some(mp) = dc.mouse_pos {
        draw_magnifier_loupe(cr, dc.session, mp, w, h, sx, sy);
    }
}

fn draw_wysiwyg_annotations_overlay(
    cr: &cairo::Context,
    session: &CaptureSession,
    fr: Rect,
    wr: Rect,
    cr_w: f64,
    draft_seq: u64,
    cache: &mut AnnotationLayerCache,
) {
    let pw = (fr.width.round() as u32).clamp(1, 8192);
    let ph = (fr.height.round() as u32).clamp(1, 8192);
    let key = AnnotationCacheKey {
        session_rev: session.revision,
        draft_seq,
        sel_x: fr.x.round() as i32,
        sel_y: fr.y.round() as i32,
        sel_w: pw,
        sel_h: ph,
        watermark: match session.watermark_style {
            WatermarkStyle::None => 0,
            WatermarkStyle::Corner => 1,
            WatermarkStyle::Tiled => 2,
        },
        corner_radius_10x: (session.corner_radius_pt * 10.0).round() as i32,
    };

    if cache.key.as_ref() != Some(&key) || cache.surface.is_none() {
        let Some(mut pm) = Pixmap::new(pw, ph) else {
            return;
        };

        msnip_render::draw_annotations(
            &mut pm.as_mut(),
            session.doc.objects(),
            session.draft.as_ref(),
            None,
            Some(&session.sampler),
            Point::new(fr.x, fr.y),
            1.0,
        );

        if session.watermark_style != WatermarkStyle::None {
            let is_dark = CaptureWatermarkConfig::estimate_is_dark(&session.sampler, fr, 1.0);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = session
                .watermark_config
                .resolved_text(Some((ts.year, ts.month, ts.day)));
            msnip_render::draw_watermark(
                &mut pm.as_mut(),
                &wm_text,
                session.watermark_style,
                1.0,
                is_dark,
                session.watermark_config.opacity,
                session.watermark_config.size_scale,
                session.corner_radius_pt,
            );
        }

        // Convert premultiplied RGBA -> little-endian Cairo ARGB32 (BGRA premultiplied)
        let Ok(mut surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, pw as i32, ph as i32)
        else {
            return;
        };
        let stride = surf.stride() as usize;
        {
            let Ok(mut data) = surf.data() else { return };
            let src = pm.data();
            let row_bytes = pw as usize * 4;
            for y in 0..ph as usize {
                let srow = &src[y * row_bytes..(y + 1) * row_bytes];
                let drow = &mut data[y * stride..y * stride + row_bytes];
                for (s, d) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
        }
        cache.key = Some(key);
        cache.surface = Some(surf);
    }

    let Some(ref surf) = cache.surface else {
        return;
    };

    let _ = cr.save();
    cairo_rounded_rect(cr, wr, cr_w);
    cr.clip();
    cr.translate(wr.x, wr.y);
    cr.scale(wr.width / pw as f64, wr.height / ph as f64);
    let _ = cr.set_source_surface(surf, 0.0, 0.0);
    let _ = cr.paint();
    let _ = cr.restore();
}

fn draw_magnifier_loupe(
    cr: &cairo::Context,
    session: &CaptureSession,
    mp: Point,
    w: f64,
    h: f64,
    sx: f64,
    sy: f64,
) {
    let mx = mp.x * sx;
    let my = mp.y * sy;
    let cell = 10.0;
    let cols = 15i32;
    let rows = 7i32;
    let lw = cols as f64 * cell;
    let lh = rows as f64 * cell + 28.0;
    let lx = if mx + 20.0 + lw <= w - 8.0 {
        mx + 20.0
    } else {
        (mx - 20.0 - lw).max(8.0)
    };
    let ly = if my + 20.0 + lh <= h - 92.0 {
        my + 20.0
    } else {
        (my - 20.0 - lh).max(8.0)
    };

    let _ = cr.save();
    cairo_rounded_rect(cr, Rect::new(lx - 1.0, ly - 1.0, lw + 2.0, lh + 2.0), 6.0);
    cr.set_source_rgba(0.08, 0.10, 0.14, 0.94);
    let _ = cr.fill();
    let _ = cr.restore();

    let cx = mp.x.round() as i32;
    let cy = mp.y.round() as i32;
    for dy in -3..=3 {
        for dx in -7..=7 {
            let (r, g, b) = session.sampler.sample_rgb(cx + dx, cy + dy);
            cr.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
            cr.rectangle(
                lx + (dx + 7) as f64 * cell,
                ly + (dy + 3) as f64 * cell,
                cell,
                cell,
            );
            let _ = cr.fill();
        }
    }
    cr.set_source_rgba(0.31, 0.565, 1.0, 1.0);
    cr.set_line_width(1.6);
    cr.rectangle(lx + 7.0 * cell, ly + 3.0 * cell, cell, cell);
    let _ = cr.stroke();

    let (r, g, b) = session.sampler.sample_rgb(cx, cy);
    let color_str = session.color_format.format(r, g, b);
    cr.set_source_rgba(0.95, 0.96, 0.99, 1.0);
    cr.set_font_size(10.5);
    cr.move_to(lx + 6.0, ly + rows as f64 * cell + 18.0);
    let _ = cr.show_text(&format!("{color_str}  ({cx},{cy})"));
}

fn cairo_rounded_rect(cr: &cairo::Context, rect: Rect, radius: f64) {
    let r = radius.clamp(0.0, rect.width.min(rect.height) * 0.5);
    if r <= 0.5 {
        cr.rectangle(rect.x, rect.y, rect.width, rect.height);
        return;
    }
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(rect.max_x() - r, rect.min_y() + r, r, -pi * 0.5, 0.0);
    cr.arc(rect.max_x() - r, rect.max_y() - r, r, 0.0, pi * 0.5);
    cr.arc(rect.min_x() + r, rect.max_y() - r, r, pi * 0.5, pi);
    cr.arc(rect.min_x() + r, rect.min_y() + r, r, pi, pi * 1.5);
    cr.close_path();
}
