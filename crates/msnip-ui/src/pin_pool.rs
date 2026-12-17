//! Floating Desktop Pin Window Pool (up to 8 on-demand `WindowKind::Panel` slots).
//!
//! Closed slots drop their `Arc<RgbaImage>` immediately for zero idle RAM.
//! Supports scroll zoom (`0.2..=4.0`), opacity (`0.2..=1.0`), ghost click-through,
//! luminous glow border, lossless 90° rotation & horizontal flip, Copy, and Quick Save.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::Rgba as CoreRgba;
use msnip_render::RgbaImage;
use nsh_core::desktop::{WindowAttributes, WindowKind, WindowLevel, WindowPointerEvents};
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;

use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};

pub const PIN_POOL_SLOTS: usize = 8;

static NEXT_PIN_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct PinItem {
    pub id: u64,
    pub revision: u64,
    pub image: Arc<RgbaImage>,
    pub zoom: f64,
    pub opacity: f64,
    pub glow_strength: f64,
    pub ghost_mode: bool,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PinSlotSummary {
    pub open: bool,
    pub id: u64,
    pub revision: u64,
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
}

impl PinPoolStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<PinPoolStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self {
            slots: RwLock::new(std::array::from_fn(|_| None)),
            pool_rev: AtomicU64::new(1),
        })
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
        let s = item.image.scale_factor.max(1.0);
        let w = ((item.image.width as f64 / s) * item.zoom).clamp(160.0, 1280.0) as f32;
        let h = ((item.image.height as f64 / s) * item.zoom).clamp(90.0, 860.0) as f32;
        PinSlotSummary {
            open: true,
            id: item.id,
            revision: item.revision,
            width_pt: w + 16.0,
            height_pt: h + 46.0,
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
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let slot = guard
            .iter()
            .position(|s| s.is_none())
            .unwrap_or_else(|| {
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
            image: Arc::new(image),
            zoom: 1.0,
            opacity: 1.0,
            glow_strength: glow_strength.clamp(0.0, 1.0),
            ghost_mode: false,
            title,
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

    pub fn close_slot(&self, slot: usize) -> u64 {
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

    pub fn adjust_zoom(&self, slot: usize, delta: f64) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.zoom = (item.zoom + delta).clamp(0.25, 4.0);
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn reset_zoom(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.zoom = 1.0;
            item.revision = item.revision.wrapping_add(1);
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
        let item = self.slot_item(slot).ok_or_else(|| "贴图已关闭".to_owned())?;
        let png = msnip_render::encode_png_bytes(&item.image)
            .ok_or_else(|| "PNG 编码失败".to_owned())?;
        msnip_platform::write_image_smart(png, None, true, false)?;
        Ok(format!("已复制贴图 {}×{}", item.image.width, item.image.height))
    }

    pub fn save_slot(&self, slot: usize) -> Result<String, String> {
        let item = self.slot_item(slot).ok_or_else(|| "贴图已关闭".to_owned())?;
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        let (bytes, actual) =
            msnip_render::encode_with_fallback(&item.image, cfg.export_image_format, cfg.export_at_1x)
                .ok_or_else(|| "贴图编码失败".to_owned())?;
        let dir = msnip_platform::default_save_directory();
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
    toast_msg: Signal<Option<String>>,
) -> impl IntoElement {
    let mut attrs = WindowAttributes::default();
    attrs.level = Some(WindowLevel::Floating);
    attrs.transparent = Some(true);
    attrs.shadow = Some(true);
    attrs.activate = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);
    attrs.close_on_escape = Some(true);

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
            if !e.open && !pins_hidden.get() {
                pin_rev.set(PinPoolStore::global().close_slot(slot));
            }
        })
        .content(move || {
            view()
                .flex_1()
                .flex_col()
                .p_1()
                .gap_1()
                .bg(to_hsla(CoreRgba(0x00000000)))
                // Micro hover/action bar (draggable + Copy / Save / Rotate / Flip / Ghost / 1:1 / Close)
                .child(
                    geek_card(theme, 7.5)
                        .h(px(30.0))
                        .px_2()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .window_drag(true)
                        .child(
                            text(move || {
                                let s = summary();
                                format!("✥ {:.0}%", s.zoom * 100.0)
                            })
                            .text_size(px(11.0))
                            .text_color(move || to_hsla(theme.geek().ink_secondary)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .window_drag(false)
                                .child(pin_btn(theme, "复制", move || {
                                    match PinPoolStore::global().copy_slot(slot) {
                                        Ok(m) => toast_msg.set(Some(m)),
                                        Err(e) => toast_msg.set(Some(e)),
                                    }
                                }))
                                .child(pin_btn(theme, "存", move || {
                                    match PinPoolStore::global().save_slot(slot) {
                                        Ok(m) => toast_msg.set(Some(m)),
                                        Err(e) => toast_msg.set(Some(e)),
                                    }
                                }))
                                .child(pin_btn(theme, "↻", move || {
                                    pin_rev.set(PinPoolStore::global().rotate_cw90(slot));
                                }))
                                .child(pin_btn(theme, "⇄", move || {
                                    pin_rev.set(PinPoolStore::global().flip_horizontal(slot));
                                }))
                                .child(pin_btn(theme, "透", move || {
                                    pin_rev.set(PinPoolStore::global().toggle_ghost(slot));
                                }))
                                .child(pin_btn(theme, "1:1", move || {
                                    pin_rev.set(PinPoolStore::global().reset_zoom(slot));
                                }))
                                .child(pin_btn(theme, "✕", move || {
                                    pin_rev.set(PinPoolStore::global().close_slot(slot));
                                })),
                        ),
                )
                // Zero-copy NativeComponent pixel canvas
                .child(
                    native("msnip.pin")
                        .prop("slot", serde_json::json!(slot))
                        .prop("rev", move || serde_json::json!(summary().revision))
                        .on_native_event(move |ev: &NativeEvent| match ev.name.as_ref() {
                            "sync" => pin_rev.set(PinPoolStore::global().revision()),
                            "close" => pin_rev.set(PinPoolStore::global().close_slot(slot)),
                            "toast" => {
                                if let Some(t) = ev.data.get("text").and_then(|v| v.as_str()) {
                                    toast_msg.set(Some(t.to_owned()));
                                }
                            }
                            _ => {}
                        })
                        .flex_1()
                        .w_full()
                        .h_full(),
                )
        })
}

fn pin_btn(
    theme: ThemeSignals,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(22.0))
        .px_2()
        .rounded(px(5.0))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(to_hsla(theme.geek().control_hover)))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(11.0))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}
