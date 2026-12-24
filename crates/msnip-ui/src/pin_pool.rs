//! Floating Desktop Pin Window Pool (up to 8 on-demand `WindowKind::Panel` slots).
//!
//! Closed slots drop their `Arc<RgbaImage>` immediately for zero idle RAM.
//! Supports 8-direction frameless edge/corner drag resize, scroll-wheel zoom
//! (`0.25..=4.0`) that resizes the window proportionally, `Ctrl+Scroll` opacity,
//! ghost click-through, luminous glow rim, lossless 90° rotation & horizontal flip,
//! drag-anywhere movement, double-click close, Copy, and Quick Save.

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
        let s = item.image.scale_factor.max(1.0);
        let base_w = (item.image.width as f64 / s).max(1.0);
        let base_h = (item.image.height as f64 / s).max(1.0);
        let target_w = base_w * item.zoom;
        let target_h = base_h * item.zoom;
        // Preserve aspect ratio when clamping to screen-friendly bounds.
        let scale_max = (1600.0 / target_w).min(1000.0 / target_h).min(1.0);
        let scale_min = (120.0 / (target_w * scale_max))
            .max(80.0 / (target_h * scale_max))
            .max(1.0);
        let factor = scale_max * scale_min;
        let w = (target_w * factor).round().clamp(120.0, 1600.0) as f32;
        let h = (target_h * factor).round().clamp(80.0, 1000.0) as f32;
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
        self.add_pin_at(image, title, glow_strength, None)
    }

    pub fn add_pin_at(
        &self,
        image: RgbaImage,
        title: String,
        glow_strength: f64,
        position: Option<(f64, f64)>,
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
            zoom: 1.0,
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

    pub fn adjust_zoom(&self, slot: usize, delta: f64) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            let next = (item.zoom + delta).clamp(0.25, 4.0);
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
                .clamp(0.25, 4.0);
            if (z - item.zoom).abs() > 0.015 {
                item.zoom = z;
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

        store.adjust_zoom(slot, 0.5);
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
}
