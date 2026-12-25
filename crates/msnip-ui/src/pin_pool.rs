//! Floating Desktop Pin Window Pool (up to 8 on-demand `WindowKind::Panel` slots).
//!
//! Closed slots drop their `Arc<RgbaImage>` immediately for zero idle RAM.
//! Supports 8-direction frameless edge/corner drag resize, multiplicative scroll-wheel
//! zoom (`0.1..=12.0`) that resizes the window proportionally (and keeps zooming the
//! image inside the window when the window itself reaches screen/box bounds),
//! `Ctrl+Scroll` opacity, ghost click-through, luminous glow rim, lossless 90° rotation
//! & horizontal flip, drag-anywhere movement, double-click close, Copy, and Quick Save.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::Rgba as CoreRgba;
use msnip_render::RgbaImage;
use nsh_core::desktop::{
    ResizeEdge, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowCloseCause,
    WindowFrame, WindowFrameStyle, WindowKind, WindowLevel, WindowPointerEvents,
};
use nsh_core::element::desktop::{current_window, window as app_window};
use nsh_core::prelude::*;

use crate::theme_bridge::{ThemeSignals, geek_card, runtime_capabilities, to_hsla};
use crate::ui::{ButtonSize, ButtonVariant, Icon, icon_button};

pub const PIN_POOL_SLOTS: usize = 8;

/// Transparent margin around a pin image for its soft ambient shadow/glow
/// (matches the original MSnip `PinGlowContainerView.glowPadding = 14`).
pub const PIN_GLOW_PADDING: f32 = 14.0;

pub const PIN_MIN_ZOOM: f64 = 0.1;
pub const PIN_MAX_ZOOM: f64 = 12.0;
/// Smallest inner image box (outer window min is 120×80 including glow padding).
const PIN_MIN_IMG_W: f64 = 92.0;
const PIN_MIN_IMG_H: f64 = 52.0;
/// Largest inner image box used for the pin window target (image may still zoom
/// inside the window when the compositor caps the window to a smaller screen).
const PIN_MAX_IMG_W: f64 = 2400.0;
const PIN_MAX_IMG_H: f64 = 1400.0;

/// Computes the exact rendered image size in logical points for `zoom`, with
/// uniform (aspect-preserving) min/max bounds so the pin window and the drawn
/// image always share the same dimensions and aspect ratio.
pub fn pin_image_display_size(
    image_w: usize,
    image_h: usize,
    scale_factor: f64,
    zoom: f64,
) -> (f64, f64) {
    let s = scale_factor.max(1.0);
    let base_w = (image_w as f64 / s).max(1.0);
    let base_h = (image_h as f64 / s).max(1.0);
    let tw = base_w * zoom.max(0.01);
    let th = base_h * zoom.max(0.01);
    let min_factor = (PIN_MIN_IMG_W / tw)
        .max(PIN_MIN_IMG_H / th)
        .max(1.0);
    let mw = tw * min_factor;
    let mh = th * min_factor;
    let max_factor = (PIN_MAX_IMG_W / mw).min(PIN_MAX_IMG_H / mh).min(1.0);
    (mw * max_factor, mh * max_factor)
}

/// Actual rendered image size on the pin canvas (`base logical size × zoom`).
/// Unbounded by the window box so content keeps magnifying even when the pin
/// window itself can no longer grow (e.g. screen-limited by the compositor).
pub fn pin_rendered_image_size(
    image_w: usize,
    image_h: usize,
    scale_factor: f64,
    zoom: f64,
) -> (f64, f64) {
    let s = scale_factor.max(1.0);
    let base_w = (image_w as f64 / s).max(1.0);
    let base_h = (image_h as f64 / s).max(1.0);
    (base_w * zoom.max(0.01), base_h * zoom.max(0.01))
}

/// Initial fit factor for a newly pinned capture: 1:1 whenever the capture fits
/// comfortably on its monitor, otherwise scaled down to fit the work area.
pub fn pin_initial_fit_zoom(
    image_w: usize,
    image_h: usize,
    scale_factor: f64,
    monitor_w: f64,
    monitor_h: f64,
) -> f64 {
    let s = scale_factor.max(1.0);
    let base_w = (image_w as f64 / s).max(1.0);
    let base_h = (image_h as f64 / s).max(1.0);
    let avail_w = (monitor_w - 96.0).max(200.0);
    let avail_h = (monitor_h - 120.0).max(160.0);
    (avail_w / base_w).min(avail_h / base_h).clamp(PIN_MIN_ZOOM, 1.0)
}

static NEXT_PIN_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct PinItem {
    pub id: u64,
    pub revision: u64,
    pub size_rev: u64,
    pub image: Arc<RgbaImage>,
    pub zoom: f64,
    pub opacity: f64,
    pub glow_strength: f64,
    pub ghost_mode: bool,
    pub title: String,
    /// Optional global logical position (top-left of the pin image) where the
    /// pin should open. `None`: cascade near the primary monitor's top-left.
    pub position: Option<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PinSlotSummary {
    pub open: bool,
    pub id: u64,
    pub revision: u64,
    pub size_rev: u64,
    pub width_pt: f32,
    pub height_pt: f32,
    pub zoom: f64,
    pub opacity: f64,
    pub ghost_mode: bool,
}

impl Default for PinSlotSummary {
    fn default() -> Self {
        Self {
            open: false,
            id: 0,
            revision: 0,
            size_rev: 0,
            width_pt: 280.0,
            height_pt: 200.0,
            zoom: 1.0,
            opacity: 1.0,
            ghost_mode: false,
        }
    }
}

pub struct PinPoolStore {
    slots: RwLock<[Option<PinItem>; PIN_POOL_SLOTS]>,
    pool_rev: AtomicU64,
    bar_hovered: [AtomicBool; PIN_POOL_SLOTS],
}

impl PinPoolStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<PinPoolStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self {
            slots: RwLock::new(std::array::from_fn(|_| None)),
            pool_rev: AtomicU64::new(1),
            bar_hovered: std::array::from_fn(|_| AtomicBool::new(false)),
        })
    }

    pub fn set_bar_hovered(&self, slot: usize, hovered: bool) {
        if let Some(flag) = self.bar_hovered.get(slot) {
            flag.store(hovered, Ordering::Relaxed);
        }
    }

    pub fn is_bar_hovered(&self, slot: usize) -> bool {
        self.bar_hovered
            .get(slot)
            .is_some_and(|f| f.load(Ordering::Relaxed))
    }

    pub fn revision(&self) -> u64 {
        self.pool_rev.load(Ordering::Relaxed)
    }

    fn bump(&self) -> u64 {
        self.pool_rev.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn active_count(&self) -> usize {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|s| s.is_some())
            .count()
    }

    pub fn slot_summary(&self, slot: usize) -> PinSlotSummary {
        let guard = self.slots.read().unwrap_or_else(|e| e.into_inner());
        let Some(Some(item)) = guard.get(slot) else {
            return PinSlotSummary::default();
        };
        let (dw, dh) = pin_image_display_size(
            item.image.width,
            item.image.height,
            item.image.scale_factor,
            item.zoom,
        );
        let w = dw.round().max(92.0) as f32;
        let h = dh.round().max(52.0) as f32;
        let pad = PIN_GLOW_PADDING * 2.0;
        PinSlotSummary {
            open: true,
            id: item.id,
            revision: item.revision,
            size_rev: item.size_rev,
            width_pt: w + pad,
            height_pt: h + pad,
            zoom: item.zoom,
            opacity: item.opacity,
            ghost_mode: item.ghost_mode,
        }
    }

    pub fn slot_item(&self, slot: usize) -> Option<PinItem> {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(slot)
            .cloned()
            .flatten()
    }

    pub fn add_pin(&self, image: RgbaImage, title: String, glow_strength: f64) -> (usize, u64) {
        self.add_pin_at(image, title, glow_strength, None, 1.0)
    }

    pub fn add_pin_at(
        &self,
        image: RgbaImage,
        title: String,
        glow_strength: f64,
        position: Option<(f64, f64)>,
        initial_zoom: f64,
    ) -> (usize, u64) {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let slot = guard.iter().position(|s| s.is_none()).unwrap_or_else(|| {
            guard
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.as_ref().map(|p| p.id).unwrap_or(0))
                .map(|(i, _)| i)
                .unwrap_or(0)
        });
        let id = NEXT_PIN_ID.fetch_add(1, Ordering::Relaxed);
        guard[slot] = Some(PinItem {
            id,
            revision: 1,
            size_rev: 1,
            image: Arc::new(image),
            zoom: initial_zoom.clamp(PIN_MIN_ZOOM, PIN_MAX_ZOOM),
            opacity: 1.0,
            glow_strength: glow_strength.clamp(0.0, 1.0),
            ghost_mode: false,
            title,
            position,
        });
        drop(guard);
        (slot, self.bump())
    }

    /// Creates a color swatch pin (`#RRGGBB` / `rgb(...)`) or sticky-note text pin.
    pub fn add_pin_from_text(&self, raw: &str, glow: f64) -> Option<(usize, u64, String)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(color) = CoreRgba::parse_color_string(trimmed) {
            let card = msnip_render::render_color_pin_card(color, 2.0)?;
            let label = format!("色卡 {}", color.formatted(msnip_core::ColorCopyFormat::Hex));
            let (slot, rev) = self.add_pin(card, label.clone(), glow);
            return Some((slot, rev, label));
        }
        let card = msnip_render::render_text_pin_card(trimmed, 2.0)?;
        let (slot, rev) = self.add_pin(card, "便签贴图".into(), glow);
        Some((slot, rev, "已生成文本便签贴图".into()))
    }

    pub fn slot_position(&self, slot: usize) -> Option<(f64, f64)> {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(slot)
            .and_then(|s| s.as_ref())
            .and_then(|item| item.position)
    }

    pub fn set_slot_position(&self, slot: usize, x: f64, y: f64) {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.position = Some((x, y));
        }
    }

    pub fn close_slot(&self, slot: usize) -> u64 {
        self.set_bar_hovered(slot, false);
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = guard.get_mut(slot) {
            *s = None;
        }
        drop(guard);
        self.bump()
    }

    pub fn close_all(&self) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        for s in guard.iter_mut() {
            *s = None;
        }
        drop(guard);
        self.bump()
    }

    pub fn rotate_cw90(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.image = Arc::new(item.image.rotate_cw90());
            item.revision = item.revision.wrapping_add(1);
            item.size_rev = item.size_rev.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn flip_horizontal(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.image = Arc::new(item.image.flip_horizontal());
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    /// Multiplicative zoom step (e.g. `1.12` to zoom in, `1.0 / 1.12` to zoom out)
    /// so every scroll notch scales by a constant percentage across `0.1..=12.0`.
    pub fn adjust_zoom_factor(&self, slot: usize, factor: f64) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) && factor.is_finite() && factor > 0.0 {
            let next = (item.zoom * factor).clamp(PIN_MIN_ZOOM, PIN_MAX_ZOOM);
            if (next - item.zoom).abs() > 1e-4 {
                item.zoom = next;
                item.revision = item.revision.wrapping_add(1);
                item.size_rev = item.size_rev.wrapping_add(1);
            }
        }
        drop(guard);
        self.bump()
    }

    /// Syncs `zoom` from a manual edge/corner resize without bumping `size_rev`
    /// (so programmatic `set_bounds` does not fight the user's drag).
    pub fn sync_zoom_from_window(&self, slot: usize, width_pt: f64, height_pt: f64) {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            let s = item.image.scale_factor.max(1.0);
            let base_w = (item.image.width as f64 / s).max(1.0);
            let base_h = (item.image.height as f64 / s).max(1.0);
            let pad = (PIN_GLOW_PADDING * 2.0) as f64;
            let z = ((width_pt - pad).max(1.0) / base_w)
                .min((height_pt - pad).max(1.0) / base_h)
                .clamp(PIN_MIN_ZOOM, PIN_MAX_ZOOM);
            if (z - item.zoom).abs() > 0.005 {
                item.zoom = z;
                item.revision = item.revision.wrapping_add(1);
            }
        }
    }

    pub fn reset_zoom(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.zoom = 1.0;
            item.revision = item.revision.wrapping_add(1);
            item.size_rev = item.size_rev.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn adjust_opacity(&self, slot: usize, delta: f64) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.opacity = (item.opacity + delta).clamp(0.20, 1.0);
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn toggle_ghost(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.ghost_mode = !item.ghost_mode;
            item.opacity = if item.ghost_mode { 0.45 } else { 1.0 };
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn copy_slot(&self, slot: usize) -> Result<String, String> {
        let item = self
            .slot_item(slot)
            .ok_or_else(|| "贴图已关闭".to_owned())?;
        let png =
            msnip_render::encode_png_bytes(&item.image).ok_or_else(|| "PNG 编码失败".to_owned())?;
        msnip_platform::write_image_smart(png, None, true, false)?;
        Ok(format!(
            "已复制贴图 {}×{}",
            item.image.width, item.image.height
        ))
    }

    pub fn save_slot(&self, slot: usize) -> Result<String, String> {
        let item = self
            .slot_item(slot)
            .ok_or_else(|| "贴图已关闭".to_owned())?;
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        let (bytes, actual) = msnip_render::encode_with_fallback(
            &item.image,
            cfg.export_image_format,
            cfg.export_at_1x,
        )
        .ok_or_else(|| "贴图编码失败".to_owned())?;
        let dir = msnip_platform::resolved_save_directory(&cfg);
        let path = msnip_platform::quick_save_image(
            &bytes,
            &dir,
            actual,
            item.image.width,
            item.image.height,
            &cfg.filename_template,
        )?;
        Ok(format!("已保存 {}", path.display()))
    }
}

/// Renders one on-demand floating Pin window slot (`WindowKind::Panel`, `WindowLevel::Floating`).
pub fn pin_window_slot(
    slot: usize,
    theme: ThemeSignals,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.controls = TitleBarControls::App;
    tb.height = Some(px(0.0));

    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.title_bar = Some(tb);
    attrs.level = Some(WindowLevel::Floating);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.resizable = Some(true);
    attrs.min_size = Some(Some(size(px(120.0), px(80.0))));
    attrs.activate = Some(true);
    attrs.focusable = Some(true);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);
    attrs.close_on_escape = Some(true);
    attrs.close_on_blur = Some(false);

    let win_id = format!("pin-slot-{slot}");
    let summary = move || {
        let _ = pin_rev.get();
        PinPoolStore::global().slot_summary(slot)
    };

    app_window()
        .id(win_id)
        .kind(WindowKind::Panel)
        .title("MSnip Pin")
        .default_size(size(px(360.0), px(260.0)))
        .attributes(attrs)
        .open(move || !pins_hidden.get() && summary().open)
        .on_open_change(move |e| {
            if e.open || pins_hidden.get() {
                return;
            }
            // A pin is a persistent floating document, never an ephemeral panel:
            // losing focus must only drop its active glow, not its state.
            if matches!(
                e.reason,
                WindowCloseCause::Blur | WindowCloseCause::ParentClose
            ) {
                return;
            }
            pin_rev.set(PinPoolStore::global().close_slot(slot));
        })
        .content(move || {
            let win = current_window();
            let hovered = signal(false);
            let last_sized = stored((0u64, 0u64));

            // Apply the pin's real bounds during the first render so the window does
            // not flash at the placeholder default size before the effect resizes it.
            let initial = summary();
            if initial.open && last_sized.get() != (initial.id, initial.size_rev) {
                last_sized.replace((initial.id, initial.size_rev));
                win.set_bounds(WindowFrame {
                    width: Some(px(initial.width_pt)),
                    height: Some(px(initial.height_pt)),
                    ..Default::default()
                });
            }

            // Resize pin window automatically on initial open, scroll-zoom, 1:1 reset, or 90° rotation.
            effect(move || {
                let s = summary();
                if s.open {
                    let key = (s.id, s.size_rev);
                    if last_sized.get() != key {
                        last_sized.replace(key);
                        win.set_bounds(WindowFrame {
                            width: Some(px(s.width_pt)),
                            height: Some(px(s.height_pt)),
                            ..Default::default()
                        });
                    }
                }
            });

            view()
                .flex_1()
                .relative()
                .group()
                .bg(move || to_hsla(theme.geek().clear))
                .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                .on_mouse_leave(move |_: &MouseEvent| {
                    hovered.set(false);
                    PinPoolStore::global().set_bar_hovered(slot, false);
                })
                // Edge-to-edge zero-copy NativeComponent pixel canvas (drag anywhere to move, scroll to zoom)
                .child(
                    native("msnip.pin")
                        .cursor(Cursor::Grab)
                        .prop("slot", serde_json::json!(slot))
                        .prop("rev", move || serde_json::json!(summary().revision))
                        .prop("sizeRev", move || {
                            let s = summary();
                            serde_json::json!({
                                "id": s.id,
                                "sizeRev": s.size_rev,
                                "w": s.width_pt,
                                "h": s.height_pt,
                            })
                        })
                        // Drive the blue glow from the same hover state as the action pill,
                        // so moving onto the pill never drops the glow and there is no lag.
                        .prop("hovered", move || serde_json::json!(hovered.get()))
                        .on_native_event(move |ev: &NativeEvent| match ev.name.as_ref() {
                            "sync" => pin_rev.set(PinPoolStore::global().revision()),
                            "close" => pin_rev.set(PinPoolStore::global().close_slot(slot)),
                            "toast" => {
                                if let Some(t) = ev.data.get("text").and_then(|v| v.as_str()) {
                                    toast_msg.set(Some(SharedString::from(t.to_owned())));
                                }
                            }
                            _ => {}
                        })
                        .flex_1()
                        .w_full()
                        .h_full(),
                )
                // Hover-revealed floating micro action pill driven by the native
                // hover state of the pin group (no per-hover signal rebuild).
                .child(
                        view()
                            .absolute()
                            .top(px(8.0))
                            .left(px(8.0))
                            .right(px(8.0))
                            .items_center()
                            .pointer_events(PointerEvents::BoxNone)
                            .opacity(0.0)
                            .group_hover(move |s| s.opacity(1.0))
                            .transition_opacity()
                            .duration(crate::ui::motion::INSTANT_MS)
                            .ease_out()
                            .child(
                                geek_card(theme, 7.5)
                                    .h(px(28.0))
                                    .px_2()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .window_drag(true)
                                    .pointer_events(PointerEvents::Auto)
                                    .on_mouse_enter(move |_: &MouseEvent| {
                                        PinPoolStore::global().set_bar_hovered(slot, true);
                                    })
                                    .on_mouse_leave(move |_: &MouseEvent| {
                                        PinPoolStore::global().set_bar_hovered(slot, false);
                                    })
                                    .child(
                                        text(move || {
                                            let s = summary();
                                            format!("{:.0}%", s.zoom * 100.0)
                                        })
                                        .text_size(px(10.5))
                                        .text_color(move || to_hsla(theme.geek().ink_secondary)),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(2.0))
                                            .window_drag(false)
                                            .child(pin_btn(theme, Icon::Copy, "复制贴图", move || {
                                                spawn(async move {
                                                    let res = blocking(move || {
                                                        PinPoolStore::global().copy_slot(slot)
                                                    })
                                                    .await
                                                    .unwrap_or_else(|e| {
                                                        Err(format!("复制任务失败: {e}"))
                                                    });
                                                    match res {
                                                        Ok(m) => toast_msg.set(Some(SharedString::from(m))),
                                                        Err(e) => toast_msg.set(Some(SharedString::from(e))),
                                                    }
                                                });
                                            }))
                                            .child(pin_btn(theme, Icon::Download, "保存贴图", move || {
                                                spawn(async move {
                                                    let res = blocking(move || {
                                                        PinPoolStore::global().save_slot(slot)
                                                    })
                                                    .await
                                                    .unwrap_or_else(|e| {
                                                        Err(format!("保存任务失败: {e}"))
                                                    });
                                                    match res {
                                                        Ok(m) => toast_msg.set(Some(SharedString::from(m))),
                                                        Err(e) => toast_msg.set(Some(SharedString::from(e))),
                                                    }
                                                });
                                            }))
                                            .child(pin_btn(theme, Icon::RotateCw, "旋转 90 度", move || {
                                                pin_rev
                                                    .set(PinPoolStore::global().rotate_cw90(slot));
                                            }))
                                            .child(pin_btn(theme, Icon::FlipHorizontal, "水平翻转", move || {
                                                pin_rev.set(
                                                    PinPoolStore::global().flip_horizontal(slot),
                                                );
                                            }))
                                            .child(pin_btn(theme, Icon::Ghost, "切换穿透模式", move || {
                                                pin_rev
                                                    .set(PinPoolStore::global().toggle_ghost(slot));
                                            }))
                                            .child(pin_btn(theme, Icon::Ratio, "恢复 1:1 缩放", move || {
                                                pin_rev
                                                    .set(PinPoolStore::global().reset_zoom(slot));
                                            }))
                                            .child(pin_btn(theme, Icon::X, "关闭贴图", move || {
                                                pin_rev
                                                    .set(PinPoolStore::global().close_slot(slot));
                                            })),
                                    ),
                            )
                )
                // On layer-shell Wayland pins (KDE Wayland) the native component owns edge
                // resizing because xdg_toplevel begin_resize is unavailable there. On other
                // backends keep NSH's 8-direction invisible frameless resize handles.
                .child(when(
                    move || !runtime_capabilities().layer_shell_supported,
                    move || {
                        view()
                            .child(resize_edge_top())
                            .child(resize_edge_bottom())
                            .child(resize_edge_left())
                            .child(resize_edge_right())
                            .child(resize_corner(
                                ResizeEdge::TopLeft,
                                Cursor::NwseResize,
                                true,
                                true,
                            ))
                            .child(resize_corner(
                                ResizeEdge::TopRight,
                                Cursor::NeswResize,
                                true,
                                false,
                            ))
                            .child(resize_corner(
                                ResizeEdge::BottomLeft,
                                Cursor::NeswResize,
                                false,
                                true,
                            ))
                            .child(resize_corner(
                                ResizeEdge::BottomRight,
                                Cursor::NwseResize,
                                false,
                                false,
                            ))
                    },
                ))
        })
}

fn resize_edge_top() -> impl IntoElement {
    view()
        .absolute()
        .top(px(0.0))
        .left(px(12.0))
        .right(px(12.0))
        .h(px(6.0))
        .cursor(Cursor::NsResize)
        .window_resize(ResizeEdge::Top)
}

fn resize_edge_bottom() -> impl IntoElement {
    view()
        .absolute()
        .bottom(px(0.0))
        .left(px(12.0))
        .right(px(12.0))
        .h(px(6.0))
        .cursor(Cursor::NsResize)
        .window_resize(ResizeEdge::Bottom)
}

fn resize_edge_left() -> impl IntoElement {
    view()
        .absolute()
        .left(px(0.0))
        .top(px(12.0))
        .bottom(px(12.0))
        .w(px(6.0))
        .cursor(Cursor::EwResize)
        .window_resize(ResizeEdge::Left)
}

fn resize_edge_right() -> impl IntoElement {
    view()
        .absolute()
        .right(px(0.0))
        .top(px(12.0))
        .bottom(px(12.0))
        .w(px(6.0))
        .cursor(Cursor::EwResize)
        .window_resize(ResizeEdge::Right)
}

fn resize_corner(edge: ResizeEdge, cursor: Cursor, top: bool, left: bool) -> impl IntoElement {
    let v = view()
        .absolute()
        .size(px(12.0))
        .cursor(cursor)
        .window_resize(edge);
    let v = if top {
        v.top(px(0.0))
    } else {
        v.bottom(px(0.0))
    };
    if left {
        v.left(px(0.0))
    } else {
        v.right(px(0.0))
    }
}

fn pin_btn(
    theme: ThemeSignals,
    glyph: Icon,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    icon_button(
        theme,
        ButtonVariant::Ghost,
        ButtonSize::IconMicro,
        glyph,
        move || label.to_owned(),
        on_press,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_zoom_and_rotate_update_window_size_and_size_rev() {
        let store = PinPoolStore {
            slots: RwLock::new(std::array::from_fn(|_| None)),
            pool_rev: AtomicU64::new(1),
            bar_hovered: std::array::from_fn(|_| AtomicBool::new(false)),
        };
        let img = RgbaImage {
            width: 400,
            height: 200,
            scale_factor: 1.0,
            rgba: vec![255u8; 400 * 200 * 4],
        };
        let (slot, _) = store.add_pin(img, "test".into(), 0.5);
        let s0 = store.slot_summary(slot);
        assert!(s0.open);
        assert_eq!(s0.size_rev, 1);
        assert!((s0.width_pt - 428.0).abs() < 1.0);
        assert!((s0.height_pt - 228.0).abs() < 1.0);

        store.adjust_zoom_factor(slot, 1.5);
        let s1 = store.slot_summary(slot);
        assert_eq!(s1.size_rev, 2);
        assert!((s1.width_pt - 628.0).abs() < 1.0);
        assert!((s1.height_pt - 328.0).abs() < 1.0);

        // Opacity change must NOT bump size_rev (avoids fighting manual edge-drag resize)
        store.adjust_opacity(slot, -0.2);
        let s2 = store.slot_summary(slot);
        assert_eq!(s2.size_rev, 2);

        // 90° rotate swaps width/height and bumps size_rev
        store.rotate_cw90(slot);
        let s3 = store.slot_summary(slot);
        assert_eq!(s3.size_rev, 3);
        assert!((s3.width_pt - 328.0).abs() < 1.0);
        assert!((s3.height_pt - 628.0).abs() < 1.0);

        // Reset zoom returns to 1:1
        store.reset_zoom(slot);
        let s4 = store.slot_summary(slot);
        assert_eq!(s4.size_rev, 4);
        assert!((s4.width_pt - 228.0).abs() < 1.0);
        assert!((s4.height_pt - 428.0).abs() < 1.0);
    }

    #[test]
    fn large_capture_opens_unshrunk_and_zooms_past_legacy_cap() {
        let store = PinPoolStore {
            slots: RwLock::new(std::array::from_fn(|_| None)),
            pool_rev: AtomicU64::new(1),
            bar_hovered: std::array::from_fn(|_| AtomicBool::new(false)),
        };
        // 1900×1100 on a 2560×1440 monitor fits comfortably -> must stay 1:1.
        let z_fit = pin_initial_fit_zoom(1900, 1100, 1.0, 2560.0, 1440.0);
        assert!((z_fit - 1.0).abs() < 1e-9);

        let img = RgbaImage {
            width: 1900,
            height: 1100,
            scale_factor: 1.0,
            rgba: vec![255u8; 1900 * 1100 * 4],
        };
        let (slot, _) = store.add_pin_at(img, "large".into(), 0.5, None, z_fit);
        let s0 = store.slot_summary(slot);
        assert!((s0.width_pt - 1928.0).abs() < 1.0);
        assert!((s0.height_pt - 1128.0).abs() < 1.0);
        assert!((s0.width_pt / s0.height_pt - 1900.0 / 1100.0).abs() < 0.02);

        // Scroll-zoom past legacy 1600/1000 window cap and legacy 4.0 max:
        // drawn image size grows monotonically on every step and window target
        // also grows past 1600 before settling at its max box, aspect intact.
        let mut prev_img_w = pin_rendered_image_size(1900, 1100, 1.0, z_fit).0;
        for _ in 0..16 {
            store.adjust_zoom_factor(slot, 1.12);
            let z = store.slot_item(slot).unwrap().zoom;
            let (img_w, img_h) = pin_rendered_image_size(1900, 1100, 1.0, z);
            assert!(img_w > prev_img_w + 1.0, "image zoom plateaued at {img_w}");
            assert!((img_w / img_h - 1900.0 / 1100.0).abs() < 1e-3);
            let s = store.slot_summary(slot);
            assert!(s.width_pt - PIN_GLOW_PADDING as f32 * 2.0 <= PIN_MAX_IMG_W as f32 + 1.0);
            if z * 1900.0 < PIN_MAX_IMG_W {
                assert!((s.width_pt - PIN_GLOW_PADDING as f32 * 2.0 - img_w as f32).abs() < 1.0);
            }
            prev_img_w = img_w;
        }
        assert!(store.slot_item(slot).unwrap().zoom > 4.0);
        let s_mid = store.slot_summary(slot);
        assert!(s_mid.width_pt > 2000.0);

        // At maximum zoom the image itself is magnified far beyond the window box,
        // never capped at legacy 1600/1000 or 2400.
        for _ in 0..200 {
            store.adjust_zoom_factor(slot, 1.12);
        }
        let (max_draw_w, max_draw_h) = pin_rendered_image_size(1900, 1100, 1.0, store.slot_item(slot).unwrap().zoom);
        assert!(max_draw_w > 10000.0 && max_draw_h > 5000.0);
        assert!((max_draw_w / max_draw_h - 1900.0 / 1100.0).abs() < 1e-3);
        let s_max = store.slot_summary(slot);
        assert!((store.slot_item(slot).unwrap().zoom - PIN_MAX_ZOOM).abs() < 1e-6);
        assert!((s_max.width_pt / s_max.height_pt - 1900.0 / 1100.0).abs() < 0.02);
        assert!(s_max.width_pt <= 2428.5 && s_max.height_pt <= 1428.5);

        // Retina (scale_factor = 2) pin at 1:1 renders at logical point size.
        let retina = RgbaImage {
            width: 800,
            height: 600,
            scale_factor: 2.0,
            rgba: vec![255u8; 800 * 600 * 4],
        };
        let (slot2, _) = store.add_pin_at(retina, "retina".into(), 0.5, None, 1.0);
        let rs = store.slot_summary(slot2);
        assert!((rs.width_pt - 428.0).abs() < 1.0);
        assert!((rs.height_pt - 328.0).abs() < 1.0);

        // Full-screen capture larger than monitor work area fits once and reports
        // its real initial zoom (badge and 1:1 reset stay truthful).
        let fz = pin_initial_fit_zoom(2560, 1440, 1.0, 2560.0, 1440.0);
        assert!(fz > 0.85 && fz < 0.96);
    }
}
