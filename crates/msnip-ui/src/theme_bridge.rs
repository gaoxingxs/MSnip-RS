//! Bridges `msnip_core::theme` exact RGBA tokens onto `nsh_core` colors,
//! GlassEffect, and WGSL shaders.

use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::{AppConfig, AppearanceMode, GeekPalette, Rgba as CoreRgba, SurfaceStyle, UiPalette};
use msnip_platform::CapturedFrame;
use nsh_core::element::ImageSrc;
use nsh_core::{BoxShadow, Color as NshColor};
use nsh_core::prelude::*;
use nsh_core::shader::Shader;

use crate::shaders::glass_shader_source;

/// Shared zero-copy frame slot between `msnip-ui` and the platform `NativeComponent`
/// surface (`msnip.surface`). Updating the frame increments `generation` so the
/// native widget uploads the new RGBA buffer once without any PNG serialization.
pub struct CaptureFrameStore {
    inner: RwLock<(u64, Arc<CapturedFrame>)>,
}

impl CaptureFrameStore {
    pub fn global() -> &'static Self {
        static STORE: OnceLock<CaptureFrameStore> = OnceLock::new();
        STORE.get_or_init(|| {
            let initial = Arc::new(CapturedFrame {
                width: 1,
                height: 1,
                scale_factor: 1.0,
                rgba: Arc::from(vec![0u8; 4]),
                source_label: "MSnip Idle".to_owned(),
            });
            CaptureFrameStore {
                inner: RwLock::new((1, initial)),
            }
        })
    }

    pub fn set_frame(&self, frame: CapturedFrame) -> u64 {
        let mut guard = self.inner.write().expect("frame store poisoned");
        guard.0 += 1;
        guard.1 = Arc::new(frame);
        guard.0
    }

    pub fn current(&self) -> (u64, Arc<CapturedFrame>) {
        let guard = self.inner.read().expect("frame store poisoned");
        (guard.0, Arc::clone(&guard.1))
    }
}

/// Runtime probe flags injected by `msnip-app` before `run_app`.
#[derive(Debug, Clone, Default)]
pub struct RuntimeCapabilities {
    pub layer_shell_loaded: bool,
    pub layer_shell_supported: bool,
    pub surface_registered: bool,
}

static RUNTIME_CAPS: OnceLock<RuntimeCapabilities> = OnceLock::new();

pub fn set_runtime_capabilities(caps: RuntimeCapabilities) {
    let _ = RUNTIME_CAPS.set(caps);
}

pub fn runtime_capabilities() -> RuntimeCapabilities {
    RUNTIME_CAPS.get().cloned().unwrap_or_default()
}

/// Convert `msnip_core::Rgba` (`0xRRGGBBAA`) into `nsh_core::Rgba`.
#[inline]
pub fn to_nsh_rgba(c: CoreRgba) -> nsh_core::Rgba {
    nsh_core::Rgba {
        r: c.r() as f32 / 255.0,
        g: c.g() as f32 / 255.0,
        b: c.b() as f32 / 255.0,
        a: c.a() as f32 / 255.0,
    }
}

/// Convert `msnip_core::Rgba` into `Hsla` for NSH style builders.
#[inline]
pub fn to_hsla(c: CoreRgba) -> Hsla {
    Hsla::from(to_nsh_rgba(c))
}

#[derive(Debug, Clone, Copy)]
pub struct ThemeSignals {
    /// The single owner of appearance and surface selection. `dark` resolves
    /// `AppearanceMode::System` against the live system appearance.
    pub cfg: Signal<AppConfig>,
}

impl ThemeSignals {
    pub fn new(cfg: Signal<AppConfig>) -> Self {
        Self { cfg }
    }

    pub fn dark(self) -> bool {
        match self.cfg.get().appearance_mode {
            AppearanceMode::Dark => true,
            AppearanceMode::Light => false,
            AppearanceMode::System => nsh_core::element::dark(),
        }
    }

    pub fn surface(self) -> SurfaceStyle {
        self.cfg.get().surface_style
    }

    pub fn geek(self) -> GeekPalette {
        GeekPalette::resolve(self.dark(), self.surface())
    }

    pub fn ui(self) -> UiPalette {
        UiPalette::resolve(self.dark())
    }
}

#[inline]
fn token_shadow(color: CoreRgba, offset_y: f32, blur: f32, spread: f32, inset: bool) -> BoxShadow {
    BoxShadow {
        offset_x: px(0.0),
        offset_y: px(offset_y),
        blur: px(blur),
        spread: px(spread),
        color: NshColor(color.0),
        inset,
    }
}

fn glass_card_shader(style: SurfaceStyle, dark: bool) -> Shader {
    static FROSTED_LIGHT: OnceLock<Shader> = OnceLock::new();
    static FROSTED_DARK: OnceLock<Shader> = OnceLock::new();
    static LIQUID_LIGHT: OnceLock<Shader> = OnceLock::new();
    static LIQUID_DARK: OnceLock<Shader> = OnceLock::new();
    let cell = match (style, dark) {
        (SurfaceStyle::LiquidGlass, false) => &LIQUID_LIGHT,
        (SurfaceStyle::LiquidGlass, true) => &LIQUID_DARK,
        (_, false) => &FROSTED_LIGHT,
        (_, true) => &FROSTED_DARK,
    };
    cell.get_or_init(|| {
        let src = glass_shader_source(style, dark);
        Shader::compile(&src).expect("glass WGSL pre-validated in shaders tests")
    })
    .clone()
}

/// Renders an MSnip-style card container adapting live across Classic / Frosted / LiquidGlass.
///
/// Classic keeps the porcelain / carbon solid card. Frosted and LiquidGlass mount a
/// zero-custom-uniform WGSL `Shader` layer (`sample_backdrop`) that blurs or refracts
/// real background pixels with matte acrylic grain or optical lens sheen.
pub fn geek_card(theme: ThemeSignals, radius: f32) -> View {
    view()
        .relative()
        .rounded(px(radius))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .border_color(move || {
            to_hsla(if theme.surface() == SurfaceStyle::Classic {
                theme.geek().card_border
            } else {
                theme.geek().border
            })
        })
        .bg(move || {
            to_hsla(if theme.surface() == SurfaceStyle::Classic {
                theme.geek().surface_fill
            } else {
                theme.geek().clear
            })
        })
        .style_when(
            move || theme.surface() == SurfaceStyle::Classic,
            |s| s.overflow_hidden(),
        )
        .style_when(
            move || theme.surface() == SurfaceStyle::Classic && !theme.dark(),
            |s| {
                let c = theme.geek().card_shadow_drop;
                s.shadow([token_shadow(c, 1.0, 4.0, 0.0, false)])
            },
        )
        .style_when(
            move || theme.surface() == SurfaceStyle::Frosted,
            |s| {
                let c = theme.geek().card_shadow_drop;
                s.shadow([token_shadow(c, 8.0, 24.0, -4.0, false)])
            },
        )
        .style_when(
            move || theme.surface() == SurfaceStyle::LiquidGlass,
            |s| {
                let c = theme.geek().card_shadow_drop;
                s.shadow([token_shadow(c, 10.0, 28.0, -4.0, false)])
            },
        )
        .child(when(
            move || theme.surface() != SurfaceStyle::Classic,
            move || {
                shader()
                    .source(move || glass_card_shader(theme.surface(), theme.dark()))
                    .on_error(|e: &ShaderErrorEvent| {
                        log::warn!("glass shader pipeline refused: {}", e.message);
                    })
                    .max_sample_offset(px(26.0))
                    .render_scale(move || {
                        if theme.surface() == SurfaceStyle::LiquidGlass {
                            0.9_f32
                        } else {
                            0.85_f32
                        }
                    })
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .rounded(px(radius))
                    .pointer_events(PointerEvents::None)
            },
        ))
}

struct BlurredDesktop {
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
}

fn blurred_desktop_store() -> &'static RwLock<Option<Arc<BlurredDesktop>>> {
    static STORE: OnceLock<RwLock<Option<Arc<BlurredDesktop>>>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(None))
}

pub fn has_blurred_desktop() -> bool {
    blurred_desktop_store()
        .read()
        .map(|g| g.is_some())
        .unwrap_or(false)
}

pub fn blurred_desktop_src() -> Option<ImageSrc> {
    blurred_desktop_store()
        .read()
        .ok()
        .and_then(|g| g.clone())
        .map(|b| ImageSrc::rgba(b.width, b.height, b.pixels.clone()))
}

/// Captures the primary screen once and stores a heavily blurred, downscaled
/// copy used behind non-Classic settings window glass cards.
pub fn refresh_blurred_desktop() {
    let Ok(frame) = msnip_platform::capture_primary_screen() else {
        // Never paint a synthetic desktop behind glass cards when capture fails.
        log::warn!("blurred desktop backdrop unavailable: live capture failed");
        return;
    };
    let (w, h, pixels) = downsample_blur_rgba(frame.width, frame.height, &frame.rgba, 480, 11);
    if let Ok(mut guard) = blurred_desktop_store().write() {
        *guard = Some(Arc::new(BlurredDesktop {
            width: w,
            height: h,
            pixels: pixels.into(),
        }));
    }
}

/// Box-downsamples to at most `out_max_w` wide and applies 3 horizontal/vertical
/// box-blur passes (a smooth Gaussian approximation) for backdrop ambience.
pub fn downsample_blur_rgba(
    width: usize,
    height: usize,
    rgba: &[u8],
    out_max_w: usize,
    blur_radius: usize,
) -> (u32, u32, Vec<u8>) {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return (1, 1, vec![240, 244, 250, 255]);
    }
    let factor = (width / out_max_w.max(1)).max(1);
    let tw = (width / factor).max(1);
    let th = (height / factor).max(1);
    let mut cur = vec![0u8; tw * th * 4];
    for y in 0..th {
        for x in 0..tw {
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in (y * factor)..((y + 1) * factor).min(height) {
                for sx in (x * factor)..((x + 1) * factor).min(width) {
                    let i = (sy * width + sx) * 4;
                    r += rgba[i] as u32;
                    g += rgba[i + 1] as u32;
                    b += rgba[i + 2] as u32;
                    n += 1;
                }
            }
            let o = (y * tw + x) * 4;
            cur[o] = (r / n.max(1)) as u8;
            cur[o + 1] = (g / n.max(1)) as u8;
            cur[o + 2] = (b / n.max(1)) as u8;
            cur[o + 3] = 255;
        }
    }
    let r = blur_radius.min(tw.min(th) / 3).max(1);
    let mut tmp = vec![0u8; cur.len()];
    for _ in 0..3 {
        box_blur_1d(&cur, &mut tmp, tw, th, r, true);
        box_blur_1d(&tmp, &mut cur, tw, th, r, false);
    }
    (tw as u32, th as u32, cur)
}

fn box_blur_1d(
    src: &[u8],
    dst: &mut [u8],
    w: usize,
    h: usize,
    radius: usize,
    horizontal: bool,
) {
    let outer = if horizontal { h } else { w };
    let inner = if horizontal { w } else { h };
    let step = if horizontal { 4 } else { w * 4 };
    for o in 0..outer {
        let base = if horizontal { o * w * 4 } else { o * 4 };
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        // Initial window [-r, r] clamped to edges.
        for k in 0..=(2 * radius).min(2 * inner) {
            let idx = k.saturating_sub(radius).min(inner - 1);
            let i = base + idx * step;
            sr += src[i] as u64;
            sg += src[i + 1] as u64;
            sb += src[i + 2] as u64;
        }
        for i_pos in 0..inner {
            let count = (2 * radius + 1) as u64;
            let o_idx = base + i_pos * step;
            dst[o_idx] = (sr / count) as u8;
            dst[o_idx + 1] = (sg / count) as u8;
            dst[o_idx + 2] = (sb / count) as u8;
            let add_idx = (i_pos + radius + 1).min(inner - 1);
            let sub_idx = i_pos.saturating_sub(radius);
            let ai = base + add_idx * step;
            let si = base + sub_idx * step;
            sr = sr + src[ai] as u64 - src[si] as u64;
            sg = sg + src[ai + 1] as u64 - src[si + 1] as u64;
            sb = sb + src[ai + 2] as u64 - src[si + 2] as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsample_blur_produces_expected_size_and_constant_color() {
        let (w, h) = (64usize, 48usize);
        let mut px = vec![0u8; w * h * 4];
        for i in (0..px.len()).step_by(4) {
            px[i] = 200;
            px[i + 1] = 100;
            px[i + 2] = 50;
            px[i + 3] = 255;
        }
        let (ow, oh, out) = downsample_blur_rgba(w, h, &px, 16, 4);
        assert!(ow <= 16 && ow >= 8 && oh >= 1);
        for p in out.chunks_exact(4) {
            assert!((p[0] as i32 - 200).abs() <= 1, "blur must preserve flat color");
            assert_eq!(p[3], 255);
        }
    }
}
