//! Bridges `msnip_core::theme` exact RGBA tokens onto `nsh_core` colors,
//! GlassEffect, and WGSL shaders.

use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::{GeekPalette, Rgba as CoreRgba, SurfaceStyle, UiPalette};
use msnip_platform::CapturedFrame;
use nsh_core::GlassEffect;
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
pub fn geek_card(theme: ThemeSignals, radius: f32) -> View {
    let mut base = view()
        .relative()
        .rounded(px(radius))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || {
            let g = theme.geek();
            to_hsla(g.card_bg)
        })
        .style_when(
            move || theme.surface.get() == SurfaceStyle::Frosted,
            |s| s.backdrop_blur(px(20.0)),
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass,
            |s| s.backdrop_blur(px(24.0)).glass_effect(GlassEffect::Regular),
        );

    if let Some(frosted) = compiled_frosted_shader() {
        base = base.child(when(
            move || theme.surface.get() == SurfaceStyle::Frosted,
            move || {
                shader()
                    .source(frosted.clone())
                    .uniform("tint", move || {
                        let dark = theme.dark.get();
                        let c = if dark {
                            CoreRgba(0x15182042)
                        } else {
                            CoreRgba(0xFBFCFE52)
                        };
                        c.to_rgba_f32()
                    })
                    .uniform("rim_color", move || {
                        let c = if theme.dark.get() {
                            CoreRgba(0xFFFFFF29)
                        } else {
                            CoreRgba(0xFFFFFFB2)
                        };
                        c.to_rgba_f32()
                    })
                    .uniform("noise_opacity", move || {
                        if theme.dark.get() { 0.56_f32 } else { 0.46_f32 }
                    })
                    .uniform("corner_radius", radius)
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .pointer_events(PointerEvents::None)
            },
        ));
    }

    if let Some(liquid) = compiled_liquid_shader() {
        base = base.child(when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass,
            move || {
                shader()
                    .source(liquid.clone())
                    .uniform("tint", move || {
                        let c = if theme.dark.get() {
                            CoreRgba(0x0E111824)
                        } else {
                            CoreRgba(0xFEFEFF20)
                        };
                        c.to_rgba_f32()
                    })
                    .uniform("rim_color", move || {
                        let c = if theme.dark.get() {
                            CoreRgba(0xFFFFFF5C)
                        } else {
                            CoreRgba(0xFFFFFFE8)
                        };
                        c.to_rgba_f32()
                    })
                    .uniform("accent", move || theme.geek().accent.to_rgba_f32())
                    .uniform("corner_radius", radius)
                    .uniform("is_dark", move || if theme.dark.get() { 1.0_f32 } else { 0.0_f32 })
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .pointer_events(PointerEvents::None)
            },
        ));
    }

    base
}
