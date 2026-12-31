//! WYSIWYG Cairo + `msnip_render` drawing pipeline for `LinuxCaptureSurface`.
//!
//! One GTK surface per display renders that display's native frozen frame and
//! clips the shared virtual-desktop selection/annotations to its own logical
//! rect. All session coordinates are virtual-desktop logical points; each
//! window translates them by its screen origin.

#![cfg(target_os = "linux")]

use msnip_core::{
    CaptureWatermarkConfig, Geometry, PixelCaliper, Point, Rect, ResizeHandle, RgbSampler, Size,
    WatermarkStyle,
};
use msnip_core::Rgba as CoreRgba;
use msnip_core::theme::{GeekPalette, SurfaceStyle};
use msnip_ui::CaptureSession;
use nsh_platform_linux::gtk4::cairo;
use tiny_skia::Pixmap;

#[derive(Debug, Clone, PartialEq, Eq)]
struct AnnotationCacheKey {
    session_rev: u64,
    draft_seq: u64,
    screen_index: usize,
    vis_x: i32,
    vis_y: i32,
    vis_w: u32,
    vis_h: u32,
    render_scale_100: i32,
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
    pub screen_index: usize,
    pub cached_surface: Option<&'a cairo::ImageSurface>,
    pub mouse_pos: Option<Point>,
    pub spring_rect: Option<Rect>,
    pub draft_seq: u64,
    pub ann_cache: &'a mut AnnotationLayerCache,
}


#[inline]
fn set_source_token(cr: &cairo::Context, c: CoreRgba) {
    let [r, g, b, a] = c.to_rgba_f32();
    cr.set_source_rgba(r as f64, g as f64, b as f64, a as f64);
}

pub fn draw_capture_surface(cr: &cairo::Context, dc: &mut DrawContext<'_>, w: f64, h: f64) {
    let pal = GeekPalette::resolve(true, SurfaceStyle::Classic);
    let desktop = &dc.session.desktop;
    let Some(screen) = desktop
        .screens
        .get(dc.screen_index)
        .or_else(|| desktop.screens.first())
    else {
        return;
    };
    let win_rect = screen.geometry.logical_rect();
    let sx = w / win_rect.width.max(1.0);
    let sy = h / win_rect.height.max(1.0);
    let to_widget = |p: Point| Point::new((p.x - win_rect.x) * sx, (p.y - win_rect.y) * sy);
    let to_widget_rect = |r: Rect| {
        Rect::new(
            (r.x - win_rect.x) * sx,
            (r.y - win_rect.y) * sy,
            r.width * sx,
            r.height * sy,
        )
    };

    // 1) Frozen screenshot background for this screen (native pixels scaled to widget)
    if let Some(surf) = dc.cached_surface {
        let _ = cr.save();
        let fbw = surf.width().max(1) as f64;
        let fbh = surf.height().max(1) as f64;
        cr.scale(w / fbw, h / fbh);
        let _ = cr.set_source_surface(surf, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
    }

    let active_frame_rect = dc.session.selection.or(dc.spring_rect);

    if let Some(fr) = active_frame_rect {
        let wr = to_widget_rect(fr);
        let cr_pt = dc.session.corner_radius_pt;
        let cr_w = (cr_pt * sx).min(wr.width.min(wr.height) * 0.5);

        // 2) Dim mask outside selection (even-odd rounded cutout in widget space)
        let _ = cr.save();
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.rectangle(0.0, 0.0, w, h);
        cairo_rounded_rect(cr, wr, cr_w);
        set_source_token(cr, pal.overlay_dim);
        let _ = cr.fill();
        let _ = cr.restore();

        // 3) Cached WYSIWYG annotations + live draft + live watermark inside selection,
        //    clipped to this screen's visible portion of the selection.
        if dc.session.selection.is_some()
            && (!dc.session.doc.is_empty()
                || dc.session.draft.is_some()
                || dc.session.watermark_style != WatermarkStyle::None)
            && let Some(vis) = fr.intersection(win_rect)
            && vis.width > 0.5
            && vis.height > 0.5
        {
            draw_wysiwyg_annotations_overlay(
                cr,
                dc,
                screen.geometry.scale_factor.max(1.0),
                fr,
                vis,
                win_rect,
                wr,
                sx,
                sy,
            );
        }

        // 4) Crisp MSnip Cobalt border (#4F90FF)
        let _ = cr.save();
        cairo_rounded_rect(cr, wr.inset_by(1.0, 1.0), (cr_w - 1.0).max(0.0));
        set_source_token(cr, pal.selection_border);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        let _ = cr.restore();

        // 5) Selected annotation outline + secondary edit handles
        if let Some(sel_idx) = dc.session.selected_annotation
            && let Some(ann) = dc.session.doc.objects().get(sel_idx)
        {
            if let Some(outline) = ann.selection_outline_rect() {
                let ow = to_widget_rect(outline);
                let _ = cr.save();
                cr.set_dash(&[4.0, 3.0], 0.0);
                set_source_token(cr, pal.selection_dash);
                cr.set_line_width(1.2);
                cr.rectangle(ow.x, ow.y, ow.width, ow.height);
                let _ = cr.stroke();
                let _ = cr.restore();
            }
            if dc.session.inline_text.as_ref().map(|i| i.index) != Some(sel_idx) {
            for hp in ann.editable_handles() {
                let p = to_widget(hp.point);
                set_source_token(cr, pal.handle_fill);
                cr.arc(p.x, p.y, 4.5, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                set_source_token(cr, pal.selection_dash);
                cr.set_line_width(1.5);
                cr.arc(p.x, p.y, 4.5, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
            }
            }
        }

        // 6) 8 selection resize handles (track 45° rounded-corner arc when corner_radius > 0)
        if dc.session.selection.is_some() {
            for handle in ResizeHandle::ALL {
                let hp = handle.point(wr, cr_w);
                set_source_token(cr, pal.handle_fill);
                cr.arc(hp.x, hp.y, 4.0, 0.0, std::f64::consts::TAU);
                let _ = cr.fill();
                set_source_token(cr, pal.selection_dash);
                cr.set_line_width(1.4);
                cr.arc(hp.x, hp.y, 4.0, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
            }
        }

        // 7) Clean 4-way HUD dimension pill (drawn by the screen owning the selection origin)
        if win_rect.contains_point(Point::new(fr.min_x(), fr.min_y())) {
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
            set_source_token(cr, pal.hud_bg);
            let _ = cr.fill();
            set_source_token(cr, pal.hud_fg);
            cr.set_font_size(11.5);
            cr.move_to(pill_origin.x + 8.0, pill_origin.y + 15.0);
            let _ = cr.show_text(&label);
            let _ = cr.restore();
        }
    } else {
        set_source_token(cr, pal.overlay_dim_strong);
        cr.rectangle(0.0, 0.0, w, h);
        let _ = cr.fill();
    }

    // 8) 4-way PixelCaliper (#F64160 coral rays)
    if dc.session.caliper_enabled
        && let Some(mp) = dc.mouse_pos
    {
        let cs = desktop.max_scale();
        let sampler = desktop.sampler(cs);
        let px = (mp.x * cs).round() as i32;
        let py = (mp.y * cs).round() as i32;
        if let Some(m) = PixelCaliper::measure(px, py, &sampler, 26, 22) {
            let cx = (m.origin_x as f64 / cs - win_rect.x) * sx;
            let cy = (m.origin_y as f64 / cs - win_rect.y) * sy;
            let lx = (m.left_px as f64 / cs - win_rect.x) * sx;
            let rx = ((m.right_px + 1) as f64 / cs - win_rect.x) * sx;
            let ty = (m.top_px as f64 / cs - win_rect.y) * sy;
            let by = ((m.bottom_px + 1) as f64 / cs - win_rect.y) * sy;

            set_source_token(cr, pal.caliper);
            cr.set_line_width(1.4);
            cr.move_to(lx, cy);
            cr.line_to(rx, cy);
            cr.move_to(cx, ty);
            cr.line_to(cx, by);
            let _ = cr.stroke();
        }
    }

    // 9) Magnifier Loupe: before selection (default on), eyedropper mode, or whenever
    //    Alt is held (Snipaste: hold Alt to summon magnifier at any moment).
    let show_loupe = dc.session.alt_held
        || dc.session.eyedropper_active
        || (dc.session.magnifier_enabled && dc.session.selection.is_none());
    if show_loupe && let Some(mp) = dc.mouse_pos {
        draw_magnifier_loupe(cr, dc.session, screen, mp, w, h, win_rect, sx, sy);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wysiwyg_annotations_overlay(
    cr: &cairo::Context,
    dc: &mut DrawContext<'_>,
    render_scale: f64,
    fr: Rect,
    vis: Rect,
    win_rect: Rect,
    wr: Rect,
    sx: f64,
    sy: f64,
) {
    let session = dc.session;
    let pw = (vis.width * render_scale).round().max(1.0).min(8192.0) as u32;
    let ph = (vis.height * render_scale).round().max(1.0).min(8192.0) as u32;
    let key = AnnotationCacheKey {
        session_rev: session.visual_seq,
        draft_seq: dc.draft_seq,
        screen_index: dc.screen_index,
        vis_x: vis.x.round() as i32,
        vis_y: vis.y.round() as i32,
        vis_w: pw,
        vis_h: ph,
        render_scale_100: (render_scale * 100.0).round() as i32,
        watermark: match session.watermark_style {
            WatermarkStyle::None => 0,
            WatermarkStyle::Corner => 1,
            WatermarkStyle::Tiled => 2,
        },
        corner_radius_10x: (session.corner_radius_pt * 10.0).round() as i32,
    };

    if dc.ann_cache.key.as_ref() != Some(&key) || dc.ann_cache.surface.is_none() {
        let Some(mut pm) = Pixmap::new(pw, ph) else {
            return;
        };
        let sampler = session.desktop.sampler(render_scale);
        let skip_inline = session.inline_text.as_ref().map(|i| i.index);
        msnip_render::draw_annotations(
            &mut pm.as_mut(),
            session.doc.objects(),
            session.draft.as_ref(),
            skip_inline,
            Some(&sampler),
            Point::new(vis.x, vis.y),
            render_scale,
        );

        if session.watermark_style != WatermarkStyle::None {
            let scaled_vis = Rect::new(
                vis.x * render_scale,
                vis.y * render_scale,
                vis.width * render_scale,
                vis.height * render_scale,
            );
            let is_dark = CaptureWatermarkConfig::estimate_is_dark(&sampler, scaled_vis);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = session
                .watermark_config
                .resolved_text(Some((ts.year, ts.month, ts.day)));
            msnip_render::draw_watermark(
                &mut pm.as_mut(),
                &wm_text,
                session.watermark_style,
                render_scale,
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
        dc.ann_cache.key = Some(key);
        dc.ann_cache.surface = Some(surf);
    }

    let Some(ref surf) = dc.ann_cache.surface else {
        return;
    };

    let total_cr_w = (session.corner_radius_pt * sx).min(wr.width.min(wr.height) * 0.5);
    let wx = (vis.x - win_rect.x) * sx;
    let wy = (vis.y - win_rect.y) * sy;
    let _ = cr.save();
    cairo_rounded_rect(cr, wr, total_cr_w);
    cr.clip();
    cr.translate(wx, wy);
    cr.scale(sx / render_scale, sy / render_scale);
    let _ = cr.set_source_surface(surf, 0.0, 0.0);
    let _ = cr.paint();
    let _ = cr.restore();
    let _ = fr;
}

#[allow(clippy::too_many_arguments)]
fn draw_magnifier_loupe(
    cr: &cairo::Context,
    session: &CaptureSession,
    screen: &msnip_platform::ScreenCapture,
    mp: Point,
    w: f64,
    h: f64,
    win_rect: Rect,
    sx: f64,
    sy: f64,
) {
    let pal = GeekPalette::resolve(true, SurfaceStyle::Classic);
    let mx = (mp.x - win_rect.x) * sx;
    let my = (mp.y - win_rect.y) * sy;
    let cell = 10.0;
    let cols = 15i32;
    let rows = 7i32;
    let lw = cols as f64 * cell;
    let lh = rows as f64 * cell + 42.0;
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
    set_source_token(cr, pal.loupe_bg);
    let _ = cr.fill();
    let _ = cr.restore();

    let sc = screen.geometry.scale_factor.max(1.0);
    let sampler = session.desktop.sampler(sc);
    let cx = mp.x.round() as i32;
    let cy = mp.y.round() as i32;
    for dy in -3..=3 {
        for dx in -7..=7 {
            let (r, g, b) = sampler.sample_rgb(
                ((cx + dx) as f64 * sc).round() as i32,
                ((cy + dy) as f64 * sc).round() as i32,
            );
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
    set_source_token(cr, pal.selection_dash);
    cr.set_line_width(1.6);
    cr.rectangle(lx + 7.0 * cell, ly + 3.0 * cell, cell, cell);
    let _ = cr.stroke();

    let (r, g, b) = sampler.sample_rgb(
        (cx as f64 * sc).round() as i32,
        (cy as f64 * sc).round() as i32,
    );
    let color_str = session.color_format.format(r, g, b);
    set_source_token(cr, pal.hud_fg);
    cr.set_font_size(10.5);
    cr.move_to(lx + 6.0, ly + rows as f64 * cell + 17.0);
    let _ = cr.show_text(&format!("{color_str}  ({cx},{cy})"));
    cr.set_font_size(8.5);
    cr.move_to(lx + 5.0, ly + rows as f64 * cell + 31.0);
    let _ = cr.show_text("Shift 切格式 · C 复制色值");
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
