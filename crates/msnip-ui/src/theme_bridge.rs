//! Bridges `msnip_core::theme` exact RGBA tokens onto `nsh_core` colors,
//! GlassEffect, and WGSL shaders.

use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::{AppConfig, AppearanceMode, GeekPalette, Rgba as CoreRgba, SurfaceStyle, UiPalette};
use msnip_platform::CapturedFrame;
use nsh_core::{BoxShadow, Color as NshColor, GlassEffect};
use nsh_core::prelude::*;
use nsh_core::shader::Shader;

use crate::shaders::{FROSTED_ACRYLIC_WGSL, LIQUID_GLASS_WGSL};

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
            let initial = Arc::new(msnip_platform::synthetic_demo_frame(1440, 900));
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

pub fn compiled_frosted_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER
        .get_or_init(|| match Shader::compile(FROSTED_ACRYLIC_WGSL) {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!("Frosted WGSL shader compile failed: {e}");
                None
            }
        })
        .clone()
}

pub fn compiled_liquid_shader() -> Option<Shader> {
    static SHADER: OnceLock<Option<Shader>> = OnceLock::new();
    SHADER
        .get_or_init(|| match Shader::compile(LIQUID_GLASS_WGSL) {
            Ok(s) => Some(s),
            Err(e) => {
                log::warn!("Liquid Glass WGSL shader compile failed: {e}");
                None
            }
        })
        .clone()
}

/// Renders an MSnip-style card container adapting live across Classic / Frosted / LiquidGlass.
///
/// Uses native GSK gradients, continuous corner curves, specular rim inset shadows, and
/// platform `backdrop_blur` / `GlassEffect` rather than multi-UBO WGSL shaders — avoiding
/// zero-frame GPU readback stalls and the `wgpu-hal` GLES 3.30 `SHADER_BINDING_LAYOUT` bug
/// on NVIDIA Linux drivers where `@binding(1)` aliases `@binding(0)`.
pub fn geek_card(theme: ThemeSignals, radius: f32) -> View {
    view()
        .relative()
        .overflow_hidden()
        .rounded(px(radius))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .border_color(move || to_hsla(theme.geek().card_border))
        .bg(move || to_hsla(theme.geek().surface_fill))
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
                let g = theme.geek();
                s.backdrop_blur(px(20.0))
                    .bg_linear_to_b()
                    .gradient_from(to_hsla(g.card_grad_from))
                    .gradient_to(to_hsla(g.card_grad_to))
                    .shadow([
                        token_shadow(g.card_shadow_rim, 1.0, 0.0, 0.0, true),
                        token_shadow(g.card_shadow_drop, 4.0, 14.0, -2.0, false),
                    ])
            },
        )
        .style_when(
            move || theme.surface() == SurfaceStyle::LiquidGlass,
            |s| {
                let g = theme.geek();
                s.backdrop_blur(px(24.0))
                    .glass_effect(GlassEffect::Regular)
                    .bg_linear_to_br()
                    .gradient_from(to_hsla(g.card_grad_from))
                    .gradient_via(to_hsla(g.card_grad_via))
                    .gradient_to(to_hsla(g.card_grad_to))
                    .shadow([
                        token_shadow(g.card_shadow_rim, 1.5, 0.0, 0.0, true),
                        token_shadow(g.card_shadow_accent_rim, -1.0, 0.0, 0.0, true),
                        token_shadow(g.card_shadow_drop, 9.0, 23.0, -4.0, false),
                    ])
            },
        )
        // Top 42% specular optical sheen band for Liquid Glass
        .child(when(
            move || theme.surface() == SurfaceStyle::LiquidGlass,
            move || {
                let g = theme.geek();
                view()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .h(relative(0.42))
                    .bg_linear_to_b()
                    .gradient_from(to_hsla(g.card_sheen_top))
                    .gradient_to(to_hsla(g.card_sheen_bottom))
                    .pointer_events(PointerEvents::None)
            },
        ))
}
