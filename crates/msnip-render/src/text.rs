//! Cross-platform text measurement and crisp alpha-blended glyph rasterizer
//! powered by `cosmic-text` (with explicit `purge_caches()` for zero idle RAM).

use std::sync::Mutex;

use cosmic_text::{
    Attrs, Buffer, Color as CtColor, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use msnip_core::{Point, Rgba, Size};
use tiny_skia::{PixmapMut, PremultipliedColorU8};

struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
}

static TEXT_ENGINE: Mutex<Option<TextEngine>> = Mutex::new(None);

fn with_engine<R>(f: impl FnOnce(&mut TextEngine) -> R) -> R {
    let mut guard = TEXT_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    let eng = guard.get_or_insert_with(|| TextEngine {
        font_system: FontSystem::new(),
        swash_cache: SwashCache::new(),
    });
    f(eng)
}

/// Drops cached font system & glyph atlas so resident memory returns to baseline when idle.
pub fn purge_text_caches() {
    if let Ok(mut guard) = TEXT_ENGINE.lock() {
        *guard = None;
    }
}

/// Measures text bounding box in logical points (matches `AnnotationRenderer.measureText`).
pub fn measure_text(text: &str, font_size: f64, capsule: bool) -> Size {
    let fs = font_size.clamp(6.0, 200.0) as f32;
    let raw = with_engine(|eng| {
        let metrics = Metrics::new(fs, fs * 1.25);
        let mut buf = Buffer::new(&mut eng.font_system, metrics);
        buf.set_size(&mut eng.font_system, Some(2000.0), Some(2000.0));
        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(Weight::SEMIBOLD);
        buf.set_text(&mut eng.font_system, text, attrs, Shaping::Advanced);
        buf.shape_until_scroll(&mut eng.font_system, false);

        let mut max_w = 0.0_f32;
        let mut line_count = 0usize;
        for run in buf.layout_runs() {
            max_w = max_w.max(run.line_w);
            line_count += 1;
        }
        let w = if max_w > 0.5 {
            max_w as f64
        } else {
            text.chars().count() as f64 * font_size * 0.6
        };
        let h = (line_count.max(1) as f64) * (font_size * 1.25);
        Size::new(w, h)
    });

    if capsule {
        let pad_x = (font_size * 0.52).round().max(9.0);
        let pad_y = (font_size * 0.28).round().max(5.0);
        Size::new(
            (raw.width + pad_x * 2.0).max(24.0).ceil(),
            (raw.height + pad_y * 2.0).max(font_size * 1.5).ceil(),
        )
    } else {
        Size::new(
            (raw.width + 4.0).max(12.0).ceil(),
            (raw.height + 2.0).max(font_size * 1.25).ceil(),
        )
    }
}

/// Draws text directly onto a `PixmapMut` (physical pixels) at logical `origin` scaled by `scale`.
pub fn draw_text_pixmap(
    pixmap: &mut PixmapMut<'_>,
    text: &str,
    origin: Point,
    font_size: f64,
    scale: f64,
    color: Rgba,
    bold: bool,
    shadow: bool,
) {
    if text.is_empty() || scale <= 0.0 {
        return;
    }
    let fs_px = (font_size * scale).clamp(6.0, 400.0) as f32;
    let ox = (origin.x * scale).round() as i32;
    let oy = (origin.y * scale).round() as i32;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;

    with_engine(|eng| {
        let metrics = Metrics::new(fs_px, fs_px * 1.25);
        let mut buf = Buffer::new(&mut eng.font_system, metrics);
        buf.set_size(&mut eng.font_system, Some(4096.0), Some(4096.0));
        let attrs = Attrs::new().family(Family::SansSerif).weight(if bold {
            Weight::BOLD
        } else {
            Weight::SEMIBOLD
        });
        buf.set_text(&mut eng.font_system, text, attrs, Shaping::Advanced);
        buf.shape_until_scroll(&mut eng.font_system, false);

        if shadow {
            let shadow_off = (1.0 * scale).round().max(1.0) as i32;
            let sh_color = CtColor::rgba(0, 0, 0, ((color.a() as f32 * 0.55) as u8).max(1));
            blit_buffer(
                &mut eng.font_system,
                &mut eng.swash_cache,
                &buf,
                pixmap,
                ox,
                oy + shadow_off,
                pw,
                ph,
                sh_color,
            );
        }

        let fg = CtColor::rgba(color.r(), color.g(), color.b(), color.a());
        blit_buffer(
            &mut eng.font_system,
            &mut eng.swash_cache,
            &buf,
            pixmap,
            ox,
            oy,
            pw,
            ph,
            fg,
        );
    });
}

/// Draws rotated text (e.g., -24° tiled watermark) by rasterizing into a small scratch pixmap first.
pub fn draw_rotated_text_pixmap(
    pixmap: &mut PixmapMut<'_>,
    text: &str,
    center: Point,
    angle_deg: f64,
    font_size: f64,
    scale: f64,
    color: Rgba,
) {
    let sz = measure_text(text, font_size, false);
    let tw = ((sz.width + 8.0) * scale).ceil() as u32;
    let th = ((sz.height + 6.0) * scale).ceil() as u32;
    let Some(mut tmp) = tiny_skia::Pixmap::new(tw.max(2), th.max(2)) else {
        return;
    };
    draw_text_pixmap(
        &mut tmp.as_mut(),
        text,
        Point::new(2.0, 2.0),
        font_size,
        scale,
        color,
        true,
        false,
    );
    let cx = (center.x * scale) as f32;
    let cy = (center.y * scale) as f32;
    let transform = tiny_skia::Transform::from_translate(-(tw as f32) * 0.5, -(th as f32) * 0.5)
        .post_rotate(angle_deg as f32)
        .post_translate(cx, cy);
    pixmap.draw_pixmap(
        0,
        0,
        tmp.as_ref(),
        &tiny_skia::PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: tiny_skia::FilterQuality::Bilinear,
        },
        transform,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn blit_buffer(
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    buf: &Buffer,
    pixmap: &mut PixmapMut<'_>,
    ox: i32,
    oy: i32,
    pw: i32,
    ph: i32,
    color: CtColor,
) {
    let pixels = pixmap.pixels_mut();
    let stride = pw as usize;
    buf.draw(font_system, swash_cache, color, |x, y, w, h, c| {
        let a = c.a();
        if a == 0 {
            return;
        }
        let r = c.r() as u32;
        let g = c.g() as u32;
        let b = c.b() as u32;
        let src_a = a as u32;
        let inv_a = 255 - src_a;
        let sr = (r * src_a + 127) / 255;
        let sg = (g * src_a + 127) / 255;
        let sb = (b * src_a + 127) / 255;

        for dy in 0..h as i32 {
            let py = oy + y + dy;
            if py < 0 || py >= ph {
                continue;
            }
            let row = py as usize * stride;
            for dx in 0..w as i32 {
                let px = ox + x + dx;
                if px < 0 || px >= pw {
                    continue;
                }
                let dst = pixels[row + px as usize];
                let out_r = (sr + (dst.red() as u32 * inv_a + 127) / 255).min(255) as u8;
                let out_g = (sg + (dst.green() as u32 * inv_a + 127) / 255).min(255) as u8;
                let out_b = (sb + (dst.blue() as u32 * inv_a + 127) / 255).min(255) as u8;
                let out_a = (src_a + (dst.alpha() as u32 * inv_a + 127) / 255).min(255) as u8;
                if let Some(pm) = PremultipliedColorU8::from_rgba(out_r, out_g, out_b, out_a) {
                    pixels[row + px as usize] = pm;
                }
            }
        }
    });
}
