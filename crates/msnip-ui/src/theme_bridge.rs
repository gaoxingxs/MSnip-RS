//! Bridges `msnip_core::theme` exact RGBA tokens onto `nsh_core` colors,
//! GlassEffect, and WGSL shaders.

use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::{GeekPalette, Rgba as CoreRgba, SurfaceStyle, UiPalette};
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
    pub dark: Signal<bool>,
    pub surface: Signal<SurfaceStyle>,
}

impl ThemeSignals {
    pub fn geek(self) -> GeekPalette {
        GeekPalette::resolve(self.dark.get(), self.surface.get())
    }

    pub fn ui(self) -> UiPalette {
        UiPalette::resolve(self.dark.get())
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
        .border_color(move || {
            let g = theme.geek();
            let c = match (theme.surface.get(), theme.dark.get()) {
                (SurfaceStyle::Classic, _) => g.border,
                (SurfaceStyle::Frosted, true) => CoreRgba(0xFFFFFF2A),
                (SurfaceStyle::Frosted, false) => CoreRgba(0xFFFFFFCC),
                (SurfaceStyle::LiquidGlass, true) => CoreRgba(0xFFFFFF44),
                (SurfaceStyle::LiquidGlass, false) => CoreRgba(0xFFFFFFEA),
            };
            to_hsla(c)
        })
        .bg(move || {
            let c = match (theme.surface.get(), theme.dark.get()) {
                (SurfaceStyle::Classic, _) => theme.geek().card_bg,
                (SurfaceStyle::Frosted, true) => CoreRgba(0x1E2430CC),
                (SurfaceStyle::Frosted, false) => CoreRgba(0xFFFFFFC8),
                (SurfaceStyle::LiquidGlass, true) => CoreRgba(0x1B2334B2),
                (SurfaceStyle::LiquidGlass, false) => CoreRgba(0xFFFFFFAC),
            };
            to_hsla(c)
        })
        .style_when(
            move || theme.surface.get() == SurfaceStyle::Classic && !theme.dark.get(),
            |s| {
                s.shadow([BoxShadow {
                    offset_x: px(0.0),
                    offset_y: px(1.0),
                    blur: px(4.0),
                    spread: px(0.0),
                    color: NshColor(0x0F1A2E0F),
                    inset: false,
                }])
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::Frosted && theme.dark.get(),
            |s| {
                s.backdrop_blur(px(20.0))
                    .bg_linear_to_b()
                    .gradient_from(to_hsla(CoreRgba(0x283142CC)))
                    .gradient_to(to_hsla(CoreRgba(0x181D27D9)))
                    .shadow([
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(1.0),
                            blur: px(0.0),
                            spread: px(0.0),
                            color: NshColor(0xFFFFFF22),
                            inset: true,
                        },
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(6.0),
                            blur: px(18.0),
                            spread: px(-2.0),
                            color: NshColor(0x00000048),
                            inset: false,
                        },
                    ])
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::Frosted && !theme.dark.get(),
            |s| {
                s.backdrop_blur(px(20.0))
                    .bg_linear_to_b()
                    .gradient_from(to_hsla(CoreRgba(0xFFFFFFE2)))
                    .gradient_to(to_hsla(CoreRgba(0xF1F5FCCC)))
                    .shadow([
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(1.0),
                            blur: px(0.0),
                            spread: px(0.0),
                            color: NshColor(0xFFFFFFFF),
                            inset: true,
                        },
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(4.0),
                            blur: px(14.0),
                            spread: px(-2.0),
                            color: NshColor(0x1E2D4A18),
                            inset: false,
                        },
                    ])
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass && theme.dark.get(),
            |s| {
                s.backdrop_blur(px(24.0))
                    .glass_effect(GlassEffect::Regular)
                    .bg_linear_to_br()
                    .gradient_from(to_hsla(CoreRgba(0x32415BC2)))
                    .gradient_via(to_hsla(CoreRgba(0x19202EC8)))
                    .gradient_to(to_hsla(CoreRgba(0x1A2842D0)))
                    .shadow([
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(1.5),
                            blur: px(0.0),
                            spread: px(0.0),
                            color: NshColor(0xFFFFFF4A),
                            inset: true,
                        },
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(-1.0),
                            blur: px(0.0),
                            spread: px(0.0),
                            color: NshColor(0x4F90FF26),
                            inset: true,
                        },
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(10.0),
                            blur: px(24.0),
                            spread: px(-4.0),
                            color: NshColor(0x0000005C),
                            inset: false,
                        },
                    ])
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass && !theme.dark.get(),
            |s| {
                s.backdrop_blur(px(24.0))
                    .glass_effect(GlassEffect::Regular)
                    .bg_linear_to_br()
                    .gradient_from(to_hsla(CoreRgba(0xFFFFFFF0)))
                    .gradient_via(to_hsla(CoreRgba(0xF3F7FFD4)))
                    .gradient_to(to_hsla(CoreRgba(0xE8F0FFCC)))
                    .shadow([
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(1.5),
                            blur: px(0.0),
                            spread: px(0.0),
                            color: NshColor(0xFFFFFFFF),
                            inset: true,
                        },
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(-1.0),
                            blur: px(0.0),
                            spread: px(0.0),
                            color: NshColor(0x0C6EF318),
                            inset: true,
                        },
                        BoxShadow {
                            offset_x: px(0.0),
                            offset_y: px(8.0),
                            blur: px(22.0),
                            spread: px(-4.0),
                            color: NshColor(0x162A5020),
                            inset: false,
                        },
                    ])
            },
        )
        // Top 42% specular optical sheen band for Liquid Glass
        .child(when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass,
            move || {
                view()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .h(relative(0.42))
                    .bg_linear_to_b()
                    .gradient_from(move || {
                        if theme.dark.get() {
                            to_hsla(CoreRgba(0xFFFFFF1C))
                        } else {
                            to_hsla(CoreRgba(0xFFFFFFB8))
                        }
                    })
                    .gradient_to(to_hsla(CoreRgba(0xFFFFFF00)))
                    .pointer_events(PointerEvents::None)
            },
        ))
}
