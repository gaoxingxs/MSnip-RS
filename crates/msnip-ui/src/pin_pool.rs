//! Floating Desktop Pin Window Pool (dynamic on-demand `WindowKind::Panel` windows).
//!
//! Live pins are NEVER silently overwritten or evicted (a 9th/20th pin appends a new
//! slot). Closed pins move to a bounded recoverable LIFO stack (`restore_last_closed`
//! / `restore_all_closed`) while `Alt+T` (`pins_hidden`) merely hides them in place.
//! `ghost_mode` is true input click-through (`WindowPointerEvents::None` -> empty
//! Wayland input region) with global hotkeys and one-click restore-all.
//! Supports 8-direction frameless edge/corner drag resize, multiplicative scroll-wheel
//! zoom (`0.1..=12.0`) that resizes the window proportionally (and keeps zooming the
//! image inside the window when the window itself reaches screen/box bounds),
//! `Ctrl+Scroll` opacity, ghost click-through, luminous glow rim, lossless 90° rotation
//! & horizontal flip, drag-anywhere movement, double-click close, Copy, and Quick Save.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use crate::capture_session::ToolbarUiState;
use crate::pin_edit::PinEditStore;
use crate::toolbar::pin_edit_toolbar;
use msnip_core::{AppConfig, Rgba as CoreRgba};
use msnip_render::RgbaImage;
use nsh_core::desktop::{
    ResizeEdge, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
    WindowCloseCause, WindowFrame, WindowFrameStyle, WindowKind, WindowLevel, WindowPointerEvents,
};
use nsh_core::element::desktop::{current_window, window as app_window};
use nsh_core::prelude::*;

use crate::theme_bridge::{ThemeSignals, geek_card, runtime_capabilities, to_hsla};
use crate::ui::{ButtonSize, ButtonVariant, Icon, icon_button};

/// Historical default slot hint retained for callers/imports; the pool itself is
/// a dynamic `Vec` and grows past this with zero silent eviction.
pub const PIN_POOL_SLOTS: usize = 8;
/// Maximum number of closed pins kept for recovery via `restore_last_closed`.
pub const MAX_CLOSED_PIN_STACK: usize = 32;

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
    let min_factor = (PIN_MIN_IMG_W / tw).max(PIN_MIN_IMG_H / th).max(1.0);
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
    (avail_w / base_w)
        .min(avail_h / base_h)
        .clamp(PIN_MIN_ZOOM, 1.0)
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
    /// Pin group name (Snipaste image groups).
    pub group: String,
    pub thumbnail_mode: bool,
    pub pre_thumb_zoom: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PinSlotSummary {
    pub open: bool,
    pub id: u64,
    pub revision: u64,
    pub size_rev: u64,
    /// Outer window target size (expanded below/right while annotation-editing).
    pub width_pt: f32,
    pub height_pt: f32,
    /// Unexpanded image canvas size (identical to `width_pt`/`height_pt` outside edit mode).
    pub canvas_w_pt: f32,
    pub canvas_h_pt: f32,
    pub editing: bool,
    pub toolbar_below: bool,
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
            canvas_w_pt: 280.0,
            canvas_h_pt: 200.0,
            editing: false,
            toolbar_below: true,
            zoom: 1.0,
            opacity: 1.0,
            ghost_mode: false,
        }
    }
}

/// Identifies a currently active pin row for keyed window mounting (`each` by pin id).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinSlotEntry {
    pub slot: usize,
    pub id: u64,
}

pub struct PinPoolStore {
    slots: RwLock<Vec<Option<PinItem>>>,
    closed_stack: RwLock<Vec<PinItem>>,
    pool_rev: AtomicU64,
    bar_hovered: RwLock<Vec<bool>>,
    groups: RwLock<Vec<String>>,
    active_group: RwLock<String>,
    prev_group: RwLock<String>,
}

impl PinPoolStore {
    fn empty() -> Self {
        Self {
            slots: RwLock::new(Vec::new()),
            closed_stack: RwLock::new(Vec::new()),
            pool_rev: AtomicU64::new(1),
            bar_hovered: RwLock::new(Vec::new()),
            groups: RwLock::new(vec!["默认分组".to_owned()]),
            active_group: RwLock::new("默认分组".to_owned()),
            prev_group: RwLock::new("默认分组".to_owned()),
        }
    }

    fn load_groups_from_config(&self) {
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        let groups = if cfg.pin_groups.is_empty() {
            vec!["默认分组".to_owned()]
        } else {
            cfg.pin_groups
        };
        let active = if groups.contains(&cfg.active_pin_group) {
            cfg.active_pin_group
        } else {
            groups[0].clone()
        };
        *self.groups.write().unwrap_or_else(|e| e.into_inner()) = groups;
        *self.active_group.write().unwrap_or_else(|e| e.into_inner()) = active.clone();
        *self.prev_group.write().unwrap_or_else(|e| e.into_inner()) = active;
    }

    fn persist_groups(&self) {
        let groups = self.groups();
        let active = self.active_group_name();
        let _ = msnip_platform::ConfigStore::global().update(|c| {
            c.pin_groups = groups;
            c.active_pin_group = active;
        });
    }

    #[cfg(test)]
    pub(crate) fn test_pool() -> Self {
        Self::empty()
    }

    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<PinPoolStore> = OnceLock::new();
        INSTANCE.get_or_init(|| {
            let p = Self::empty();
            p.load_groups_from_config();
            p
        })
    }

    pub fn set_bar_hovered(&self, slot: usize, hovered: bool) {
        let mut guard = self.bar_hovered.write().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = guard.get_mut(slot) {
            *h = hovered;
        }
    }

    pub fn is_bar_hovered(&self, slot: usize) -> bool {
        self.bar_hovered
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(slot)
            .copied()
            .unwrap_or(false)
    }

    fn sync_bar_hovered_len(&self, len: usize) {
        let mut guard = self.bar_hovered.write().unwrap_or_else(|e| e.into_inner());
        if guard.len() < len {
            guard.resize(len, false);
        } else if guard.len() > len {
            guard.truncate(len);
        }
    }

    /// Inserts an item into a free hole or appends a brand-new slot (never evicts).
    fn insert_item(&self, item: PinItem) -> usize {
        let (slot, len) = {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            if let Some(idx) = guard.iter().position(|s| s.is_none()) {
                guard[idx] = Some(item);
                (idx, guard.len())
            } else {
                guard.push(Some(item));
                (guard.len() - 1, guard.len())
            }
        };
        self.sync_bar_hovered_len(len);
        self.set_bar_hovered(slot, false);
        slot
    }

    pub fn active_pin_entries(&self) -> Vec<PinSlotEntry> {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .enumerate()
            .filter_map(|(slot, s)| {
                s.as_ref().map(|p| PinSlotEntry { slot, id: p.id })
            })
            .collect()
    }

    pub fn revision(&self) -> u64 {
        self.pool_rev.load(Ordering::Relaxed)
    }

    pub fn bump(&self) -> u64 {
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

    pub fn closed_count(&self) -> usize {
        self.closed_stack
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn passthrough_count(&self) -> usize {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .flatten()
            .filter(|p| p.ghost_mode)
            .count()
    }

    pub fn slot_summary(&self, slot: usize) -> PinSlotSummary {
        let active_g = self.active_group_name();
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
        let canvas_w = w + pad;
        let canvas_h = h + pad;
        // `PinEditStore::global()` manages pins by unique pin id, so local pool
        // slots never alias global edit state.
        let editing = crate::pin_edit::PinEditStore::global().is_editing_pin(item.id);
        let (width_pt, height_pt, toolbar_below) = if editing {
            let edit_ui = crate::pin_edit::PinEditStore::global().ui_snapshot();
            let (tw, th) = crate::toolbar::pin_toolbar_card_size(&edit_ui);
            let below = toolbar_fits_below_window(item.position, canvas_h as f64, th as f64);
            edit_window_size(canvas_w, canvas_h, tw, th, below)
        } else {
            (canvas_w, canvas_h, true)
        };
        PinSlotSummary {
            open: item.group == active_g,
            id: item.id,
            revision: item.revision,
            size_rev: item.size_rev,
            width_pt,
            height_pt,
            canvas_w_pt: canvas_w,
            canvas_h_pt: canvas_h,
            editing,
            toolbar_below,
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

    /// Test-only slot removal that bypasses editor cancellation, to exercise
    /// `PinEditStore::commit_on` when its target pin vanishes concurrently.
    #[cfg(test)]
    pub(crate) fn drop_slot_without_editor_notify(&self, slot: usize) {
        if let Ok(mut guard) = self.slots.write()
            && let Some(s) = guard.get_mut(slot)
        {
            *s = None;
        }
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
        // Dynamic pool: reuse a closed/empty slot hole or append a new slot.
        // NEVER overwrite or evict an existing pin (the old 8-slot pool silently
        // replaced the oldest pin on the 9th capture).
        let item = PinItem {
            id: NEXT_PIN_ID.fetch_add(1, Ordering::Relaxed),
            revision: 1,
            size_rev: 1,
            image: Arc::new(image),
            zoom: initial_zoom.clamp(PIN_MIN_ZOOM, PIN_MAX_ZOOM),
            opacity: 1.0,
            glow_strength: glow_strength.clamp(0.0, 1.0),
            ghost_mode: false,
            title,
            position,
            group: self.active_group_name(),
            thumbnail_mode: false,
            pre_thumb_zoom: initial_zoom.clamp(PIN_MIN_ZOOM, PIN_MAX_ZOOM),
        };
        let slot = self.insert_item(item);
        (slot, self.bump())
    }

    /// Renders HTML markup into a rich-text pin card and mounts it as a new pin.
    pub fn add_pin_from_html(&self, html: &str, glow: f64) -> Option<(usize, u64, String)> {
        let card = msnip_render::render_html_pin_card(html, 2.0)?;
        let (slot, rev) = self.add_pin(card, "HTML 富文本贴图".into(), glow);
        Some((slot, rev, "已生成 HTML 富文本贴图".into()))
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

    fn push_closed_items(&self, mut items: Vec<PinItem>) {
        if items.is_empty() {
            return;
        }
        let mut guard = self
            .closed_stack
            .write()
            .unwrap_or_else(|e| e.into_inner());
        for mut item in items.drain(..) {
            // Restore a closed pin in normal interactive state, never click-through.
            item.ghost_mode = false;
            guard.push(item);
        }
        if guard.len() > MAX_CLOSED_PIN_STACK {
            let excess = guard.len() - MAX_CLOSED_PIN_STACK;
            guard.drain(..excess);
        }
    }

    /// Closes a pin window into the recoverable closed stack (LIFO). Use
    /// `restore_last_closed` to bring it back with its image, position and zoom.
    pub fn close_slot(&self, slot: usize) -> u64 {
        crate::pin_edit::PinEditStore::global().cancel_for_slot_in(self, slot);
        self.set_bar_hovered(slot, false);
        let removed = {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            guard.get_mut(slot).and_then(Option::take)
        };
        if let Some(item) = removed {
            self.push_closed_items(vec![item]);
        }
        self.bump()
    }

    /// Closes all visible pins into the recoverable closed stack (unlike `Alt+T`
    /// visibility toggle which only hides them in place). Recoverable with
    /// `restore_all_closed` or `restore_last_closed`.
    pub fn close_all(&self) -> u64 {
        if std::ptr::eq(self, PinPoolStore::global()) {
            crate::pin_edit::PinEditStore::global().cancel();
        }
        let removed: Vec<PinItem> = {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for s in guard.iter_mut() {
                if let Some(item) = s.take() {
                    out.push(item);
                }
            }
            out
        };
        if let Ok(mut h) = self.bar_hovered.write() {
            h.fill(false);
        }
        self.push_closed_items(removed);
        self.bump()
    }

    /// Restores the most recently closed pin (LIFO). Returns `(slot, rev, msg)`.
    pub fn restore_last_closed(&self) -> Option<(usize, u64, String)> {
        let item = self
            .closed_stack
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .pop()?;
        let title = item.title.clone();
        let target_group = item.group.clone();
        // Switch to the pin's group so the restored window is immediately visible.
        if self.groups().contains(&target_group) {
            self.set_active_group_internal(&target_group);
        }
        let slot = self.insert_item(item);
        let rev = self.bump();
        Some((slot, rev, format!("已恢复贴图「{title}」")))
    }

    /// Restores every pin in the closed stack back onto the desktop.
    pub fn restore_all_closed(&self) -> (usize, u64) {
        let items: Vec<PinItem> = {
            let mut guard = self
                .closed_stack
                .write()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        let count = items.len();
        for item in items {
            self.insert_item(item);
        }
        (count, self.bump())
    }

    pub fn replace_slot_image(&self, slot: usize, image: RgbaImage, expected_id: u64) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        let mut changed = false;
        if let Some(Some(item)) = guard.get_mut(slot)
            && item.id == expected_id
        {
            let dim_changed = item.image.width != image.width || item.image.height != image.height;
            item.image = Arc::new(image);
            item.revision = item.revision.wrapping_add(1);
            if dim_changed {
                item.size_rev = item.size_rev.wrapping_add(1);
            }
            changed = true;
        }
        drop(guard);
        if changed { self.bump() } else { 0 }
    }

    pub fn rotate_cw90(&self, slot: usize) -> u64 {
        if crate::pin_edit::PinEditStore::global().is_editing_slot_in(self, slot) {
            return self.revision();
        }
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
        if crate::pin_edit::PinEditStore::global().is_editing_slot_in(self, slot) {
            return self.revision();
        }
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
        if let Some(Some(item)) = guard.get_mut(slot)
            && factor.is_finite()
            && factor > 0.0
        {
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

    /// Destroys a pin permanently (Shift+Esc / context menu 销毁): neither shown
    /// nor pushed into the recoverable `closed_stack` (also purges same-id items
    /// from `closed_stack`). Pasting clipboard content later still makes a fresh pin.
    pub fn destroy_slot(&self, slot: usize) -> u64 {
        crate::pin_edit::PinEditStore::global().cancel_for_slot_in(self, slot);
        self.set_bar_hovered(slot, false);
        let removed_id = {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            guard
                .get_mut(slot)
                .and_then(Option::take)
                .map(|item| item.id)
        };
        if let Some(id) = removed_id {
            let mut closed = self.closed_stack.write().unwrap_or_else(|e| e.into_inner());
            closed.retain(|item| item.id != id);
        }
        self.bump()
    }

    /// Permanently destroys all pins in the closed recovery stack (`清空已关闭贴图`).
    pub fn purge_closed_stack(&self) -> u64 {
        self.closed_stack
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.bump()
    }

    pub fn rotate_ccw90(&self, slot: usize) -> u64 {
        if crate::pin_edit::PinEditStore::global().is_editing_slot_in(self, slot) {
            return self.revision();
        }
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.image = Arc::new(item.image.rotate_ccw90());
            item.revision = item.revision.wrapping_add(1);
            item.size_rev = item.size_rev.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn flip_vertical(&self, slot: usize) -> u64 {
        if crate::pin_edit::PinEditStore::global().is_editing_slot_in(self, slot) {
            return self.revision();
        }
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.image = Arc::new(item.image.flip_vertical());
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    /// Snipaste Shift+Double-click thumbnail mode toggle.
    pub fn toggle_thumbnail(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            if item.thumbnail_mode {
                item.zoom = item.pre_thumb_zoom.clamp(PIN_MIN_ZOOM, PIN_MAX_ZOOM);
                item.thumbnail_mode = false;
            } else {
                item.pre_thumb_zoom = item.zoom;
                let s = item.image.scale_factor.max(1.0);
                let longest_pt = (item.image.width.max(1) as f64 / s)
                    .max(item.image.height.max(1) as f64 / s);
                let thumb_zoom = (150.0 / longest_pt.max(1.0)).clamp(PIN_MIN_ZOOM, 1.0);
                item.zoom = thumb_zoom;
                item.thumbnail_mode = true;
            }
            item.revision = item.revision.wrapping_add(1);
            item.size_rev = item.size_rev.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    /// Snipaste middle-click on pin: reset to 100% size and 100% opacity.
    pub fn reset_size_and_opacity(&self, slot: usize) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.zoom = 1.0;
            item.opacity = 1.0;
            item.thumbnail_mode = false;
            item.revision = item.revision.wrapping_add(1);
            item.size_rev = item.size_rev.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    pub fn set_opacity(&self, slot: usize, opacity: f64) -> u64 {
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.opacity = opacity.clamp(0.20, 1.0);
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    // ------------------------------------------------------------------
    // Image groups (Snipaste `create-group`, `switch-group`, `toggle-images` per group).
    // ------------------------------------------------------------------

    pub fn groups(&self) -> Vec<String> {
        self.groups
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn active_group_name(&self) -> String {
        self.active_group
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_active_group_internal(&self, name: &str) {
        let cur = self.active_group_name();
        if cur == name {
            return;
        }
        *self.prev_group.write().unwrap_or_else(|e| e.into_inner()) = cur;
        *self.active_group.write().unwrap_or_else(|e| e.into_inner()) = name.to_owned();
        self.persist_groups();
    }

    pub fn is_slot_in_active_group(&self, slot: usize) -> bool {
        let active_g = self.active_group_name();
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(slot)
            .and_then(|s| s.as_ref())
            .is_some_and(|item| item.group == active_g)
    }

    pub fn create_group(&self, name: Option<String>) -> (u64, String) {
        let mut groups = self.groups();
        let group_name = match name.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
            Some(n) => n,
            None => {
                let mut idx = groups.len() + 1;
                while groups.contains(&format!("分组 {idx}")) {
                    idx += 1;
                }
                format!("分组 {idx}")
            }
        };
        if !groups.contains(&group_name) {
            groups.push(group_name.clone());
            *self.groups.write().unwrap_or_else(|e| e.into_inner()) = groups;
        }
        self.set_active_group_internal(&group_name);
        self.persist_groups();
        let rev = self.bump();
        (rev, format!("已切换到贴图分组「{group_name}」"))
    }

    pub fn switch_group(&self, name: Option<&str>) -> (u64, String) {
        let groups = self.groups();
        if groups.is_empty() {
            return (self.bump(), "暂无贴图分组".to_owned());
        }
        let target = match name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(n) => match groups.iter().find(|g| g.as_str() == n).cloned() {
                Some(g) => g,
                None => {
                    return (self.bump(), format!("分组「{n}」不存在（现有：{}）", groups.join("、")));
                }
            },
            None => {
                let cur = self.active_group_name();
                let pos = groups.iter().position(|g| g == &cur).unwrap_or(0);
                groups[(pos + 1) % groups.len()].clone()
            }
        };
        self.set_active_group_internal(&target);
        self.persist_groups();
        let rev = self.bump();
        (rev, format!("已切换到贴图分组「{target}」"))
    }

    pub fn switch_group_prev(&self) -> (u64, String) {
        let prev = self
            .prev_group
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let groups = self.groups();
        if prev.is_empty() || !groups.contains(&prev) {
            return self.switch_group(None);
        }
        self.set_active_group_internal(&prev);
        self.persist_groups();
        let rev = self.bump();
        (rev, format!("已切换到贴图分组「{prev}」"))
    }

    pub fn switch_group_to(&self, name: &str) -> (u64, String) {
        self.switch_group(Some(name))
    }

    pub fn assign_slot_group(&self, slot: usize, group: &str) -> u64 {
        let group = group.trim();
        if group.is_empty() {
            return self.revision();
        }
        let mut groups = self.groups();
        if !groups.contains(&group.to_owned()) {
            groups.push(group.to_owned());
            *self.groups.write().unwrap_or_else(|e| e.into_inner()) = groups;
        }
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.group = group.to_owned();
        }
        drop(guard);
        self.persist_groups();
        self.bump()
    }

    /// Clears (closes, recoverably) every open pin belonging to the current group.
    pub fn empty_current_group(&self) -> u64 {
        let active_g = self.active_group_name();
        crate::pin_edit::PinEditStore::global().cancel();
        let removed: Vec<PinItem> = {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for s in guard.iter_mut() {
                let matches = s.as_ref().is_some_and(|item| item.group == active_g);
                if matches {
                    if let Some(item) = s.take() {
                        out.push(item);
                    }
                }
            }
            out
        };
        self.push_closed_items(removed);
        self.bump()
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

    /// Toggles true mouse input pass-through (`ghost_mode`) without touching the
    /// pin's image opacity (ghost styling is a blue rim, not fake translucency).
    pub fn toggle_ghost(&self, slot: usize) -> u64 {
        // Pass-through pins cannot be clicked to edit; exit edit mode before enabling.
        let turning_on = self
            .slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(slot)
            .and_then(|s| s.as_ref())
            .is_some_and(|p| !p.ghost_mode);
        if turning_on && crate::pin_edit::PinEditStore::global().is_editing_slot_in(self, slot) {
            crate::pin_edit::PinEditStore::global().cancel_for_slot_in(self, slot);
        }
        let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
        if let Some(Some(item)) = guard.get_mut(slot) {
            item.ghost_mode = !item.ghost_mode;
            item.revision = item.revision.wrapping_add(1);
        }
        drop(guard);
        self.bump()
    }

    /// One-click release of pass-through across ALL pins.
    pub fn restore_all_passthrough(&self) -> (usize, u64) {
        let mut count = 0usize;
        {
            let mut guard = self.slots.write().unwrap_or_else(|e| e.into_inner());
            for item in guard.iter_mut().flatten() {
                if item.ghost_mode {
                    item.ghost_mode = false;
                    item.revision = item.revision.wrapping_add(1);
                    count += 1;
                }
            }
        }
        (count, self.bump())
    }

    /// Most recently pinned slot currently in pass-through mode (fallback target
    /// when pointer position is not over an interactive pin, e.g. on Wayland).
    pub fn most_recent_passthrough_slot(&self) -> Option<usize> {
        self.slots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                s.as_ref().filter(|p| p.ghost_mode).map(|p| (idx, p.id))
            })
            .max_by_key(|(_, id)| *id)
            .map(|(idx, _)| idx)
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
    cfg: Signal<AppConfig>,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    edit_ui: Signal<ToolbarUiState>,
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
    // Linux handles Esc in a window-level GTK controller so it cancels annotation
    // edits while active and closes the pin otherwise (regardless of focus).
    // Other platforms have no custom Esc handler yet, so keep NSH's closeOnEscape.
    attrs.close_on_escape = Some(!cfg!(target_os = "linux"));
    attrs.close_on_blur = Some(false);

    let win_id = format!("pin-slot-{slot}");
    let summary = move || {
        let _ = pin_rev.get();
        let _ = edit_ui.get();
        PinPoolStore::global().slot_summary(slot)
    };

    app_window()
        .id(win_id)
        .kind(WindowKind::Panel)
        .title("MSnip Pin")
        .default_size(size(px(360.0), px(260.0)))
        // Reactive `pointer_events`: `WindowPointerEvents::None` sets an empty
        // input region on Wayland (and X11 shape) so clicks pass straight through.
        .attributes(move || {
            let mut a = attrs.clone();
            a.pointer_events = Some(if summary().ghost_mode {
                WindowPointerEvents::None
            } else {
                WindowPointerEvents::Auto
            });
            a
        })
        .open(move || !pins_hidden.get() && summary().open)
        .on_open_change(move |e| {
            if e.open || pins_hidden.get() {
                return;
            }
            // Group-switch / group-hide unmounts windows via `.open` without closing
            // them in the pool: never push group-hidden pins into `closed_stack`.
            if !PinPoolStore::global().is_slot_in_active_group(slot)
                || PinPoolStore::global().slot_item(slot).is_none()
            {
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
            let last_sized = stored((0u64, 0u64, 0i32, 0i32));
            let size_key = |s: &crate::pin_pool::PinSlotSummary| {
                (
                    s.id,
                    s.size_rev,
                    s.width_pt.round() as i32,
                    s.height_pt.round() as i32,
                )
            };

            // Apply the pin's real bounds during the first render so the window does
            // not flash at the placeholder default size before the effect resizes it.
            let initial = summary();
            if initial.open {
                let key = size_key(&initial);
                last_sized.replace(key);
                win.set_bounds(WindowFrame {
                    width: Some(px(initial.width_pt)),
                    height: Some(px(initial.height_pt)),
                    ..Default::default()
                });
            }

            // Resize pin window automatically on initial open, scroll-zoom, 1:1 reset,
            // 90° rotation, or entering/exiting annotation edit mode (incl. subbar toggles).
            effect(move || {
                let s = summary();
                if s.open {
                    let key = size_key(&s);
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
                .flex_col()
                .items_start()
                .relative()
                .group()
                .bg(move || to_hsla(theme.geek().clear))
                .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                .on_mouse_leave(move |_: &MouseEvent| {
                    hovered.set(false);
                    PinPoolStore::global().set_bar_hovered(slot, false);
                })
                // Image pixel canvas (anchored at window top-left in both normal and edit mode
                // so the image never shifts on screen when the edit toolbar appears below it).
                .child(
                    native("msnip.pin")
                        .cursor(Cursor::Grab)
                        .prop("slot", serde_json::json!(slot))
                        .prop("rev", move || serde_json::json!(summary().revision))
                        .prop("editing", move || serde_json::json!(summary().editing))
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
                            "sync" => {
                                edit_ui.set(PinEditStore::global().ui_snapshot());
                                pin_rev.set(PinPoolStore::global().bump());
                            }
                            "startEdit" => {
                                if PinEditStore::global().start(slot).is_some() {
                                    edit_ui.set(PinEditStore::global().ui_snapshot());
                                    pin_rev.set(PinPoolStore::global().bump());
                                }
                            }
                            "close" => pin_rev.set(PinPoolStore::global().close_slot(slot)),
                            "toast" => {
                                if let Some(t) = ev.data.get("text").and_then(|v| v.as_str()) {
                                    toast_msg.set(Some(SharedString::from(t.to_owned())));
                                }
                            }
                            _ => {}
                        })
                        // In normal mode fill the REAL allocated window size so
                        // compositor-clamped / manually resized windows keep the
                        // image centered. Only fix to the canvas box while editing
                        // (when the outer window widens to host the toolbar).
                        .w(move || {
                            let s = summary();
                            if s.editing {
                                DefiniteLength::from(px(s.canvas_w_pt))
                            } else {
                                relative(1.0)
                            }
                        })
                        .h(move || {
                            let s = summary();
                            if s.editing {
                                DefiniteLength::from(px(s.canvas_h_pt))
                            } else {
                                relative(1.0)
                            }
                        }),
                )
                // Screenshot dual toolbar docked below the image while editing
                // (interactive pin canvas and editor are Linux-only for now).
                .child(when(
                    move || cfg!(target_os = "linux") && summary().editing,
                    move || {
                        view()
                            .absolute()
                            .top(move || {
                                let s = summary();
                                if s.toolbar_below {
                                    px(s.canvas_h_pt + 6.0)
                                } else {
                                    let (_, th) =
                                        crate::toolbar::pin_toolbar_card_size(&edit_ui.get());
                                    px((s.canvas_h_pt - th - 12.0).max(14.0))
                                }
                            })
                            .left(px(0.0))
                            .right(px(14.0))
                            .flex_col()
                            .items_end()
                            .child(pin_edit_toolbar(theme, cfg, edit_ui, pin_rev, toast_msg))
                    },
                ))
                // Hover-revealed floating micro action pill driven by the native
                // hover state of the pin group (hidden during annotation editing).
                .child(when(
                    move || !summary().editing,
                    move || {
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
                                            .child(when(
                                                move || cfg!(target_os = "linux"),
                                                move || {
                                                    pin_btn(
                                                        theme,
                                                        Icon::Pen,
                                                        "编辑标注 (E)",
                                                        move || {
                                                            if PinEditStore::global()
                                                                .start(slot)
                                                                .is_some()
                                                            {
                                                                edit_ui.set(
                                                                    PinEditStore::global()
                                                                        .ui_snapshot(),
                                                                );
                                                                pin_rev.set(
                                                                    PinPoolStore::global().bump(),
                                                                );
                                                            }
                                                        },
                                                    )
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::Copy,
                                                "复制贴图",
                                                move || {
                                                    spawn(async move {
                                                        let res = blocking(move || {
                                                            PinPoolStore::global().copy_slot(slot)
                                                        })
                                                        .await
                                                        .unwrap_or_else(|e| {
                                                            Err(format!("复制任务失败: {e}"))
                                                        });
                                                        match res {
                                                            Ok(m) => toast_msg
                                                                .set(Some(SharedString::from(m))),
                                                            Err(e) => toast_msg
                                                                .set(Some(SharedString::from(e))),
                                                        }
                                                    });
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::Download,
                                                "保存贴图",
                                                move || {
                                                    spawn(async move {
                                                        let res = blocking(move || {
                                                            PinPoolStore::global().save_slot(slot)
                                                        })
                                                        .await
                                                        .unwrap_or_else(|e| {
                                                            Err(format!("保存任务失败: {e}"))
                                                        });
                                                        match res {
                                                            Ok(m) => toast_msg
                                                                .set(Some(SharedString::from(m))),
                                                            Err(e) => toast_msg
                                                                .set(Some(SharedString::from(e))),
                                                        }
                                                    });
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::RotateCw,
                                                "旋转 90 度",
                                                move || {
                                                    pin_rev.set(
                                                        PinPoolStore::global().rotate_cw90(slot),
                                                    );
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::FlipHorizontal,
                                                "水平翻转",
                                                move || {
                                                    pin_rev.set(
                                                        PinPoolStore::global()
                                                            .flip_horizontal(slot),
                                                    );
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::Ghost,
                                                "切换鼠标穿透（点击穿透至下层；Alt+P 切换 / Alt+Shift+P 全部恢复）",
                                                move || {
                                                    let was_on = PinPoolStore::global()
                                                        .slot_item(slot)
                                                        .is_some_and(|p| p.ghost_mode);
                                                    pin_rev.set(
                                                        PinPoolStore::global().toggle_ghost(slot),
                                                    );
                                                    toast_msg.set(Some(SharedString::from(
                                                        if was_on {
                                                            "已恢复贴图鼠标交互"
                                                        } else {
                                                            "已开启鼠标穿透 · 按 Alt+Shift+P 或托盘菜单可一键恢复全部穿透"
                                                        },
                                                    )));
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::Ratio,
                                                "恢复 1:1 缩放",
                                                move || {
                                                    pin_rev.set(
                                                        PinPoolStore::global().reset_zoom(slot),
                                                    );
                                                },
                                            ))
                                            .child(pin_btn(
                                                theme,
                                                Icon::X,
                                                "关闭贴图",
                                                move || {
                                                    pin_rev.set(
                                                        PinPoolStore::global().close_slot(slot),
                                                    );
                                                },
                                            )),
                                    ),
                            )
                    },
                ))
                // On layer-shell Wayland pins (KDE Wayland) the native component owns edge
                // resizing because xdg_toplevel begin_resize is unavailable there. On other
                // backends keep NSH's 8-direction invisible frameless resize handles.
                .child(when(
                    move || !runtime_capabilities().layer_shell_supported && !summary().editing,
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

/// Window outer `(width_pt, height_pt, toolbar_below)` for an active pin edit.
/// The image canvas box itself never changes; only the window around it grows
/// (below the canvas normally, or floats the toolbar over the image's bottom
/// edge when near the bottom of the monitor).
fn edit_window_size(
    canvas_w: f32,
    canvas_h: f32,
    tw: f32,
    th: f32,
    below: bool,
) -> (f32, f32, bool) {
    let width = canvas_w.max(tw + PIN_GLOW_PADDING * 2.0 + 8.0);
    if below {
        (width, canvas_h + th + 14.0, true)
    } else {
        (width, canvas_h.max(th + 28.0), false)
    }
}

fn toolbar_fits_below_window(pos: Option<(f64, f64)>, canvas_h: f64, th: f64) -> bool {
    let Some((px, py)) = pos else {
        return true;
    };
    let displays = nsh_core::element::desktop::displays();
    let mon_bottom = displays
        .iter()
        .find(|d| {
            let x0 = d.visible_bounds.origin.x.0 as f64;
            let y0 = d.visible_bounds.origin.y.0 as f64;
            px >= x0 - 1.0
                && px <= x0 + d.visible_bounds.size.width.0 as f64 + 1.0
                && py >= y0 - 1.0
                && py <= y0 + d.visible_bounds.size.height.0 as f64 + 1.0
        })
        .or_else(|| displays.first())
        .map(|d| d.visible_bounds.origin.y.0 as f64 + d.visible_bounds.size.height.0 as f64)
        .unwrap_or(py + canvas_h + 1000.0);
    py + canvas_h + 6.0 + th + 8.0 + 12.0 <= mon_bottom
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
        let store = PinPoolStore::test_pool();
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
        let store = PinPoolStore::test_pool();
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
        let (max_draw_w, max_draw_h) =
            pin_rendered_image_size(1900, 1100, 1.0, store.slot_item(slot).unwrap().zoom);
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

    #[test]
    fn edit_window_size_handles_toolbar_below_and_floating_above() {
        let (cw, ch, tw, th) = (428.0_f32, 228.0_f32, 900.0_f32, 76.0_f32);
        let (w_below, h_below, below_flag) = edit_window_size(cw, ch, tw, th, true);
        assert!(below_flag);
        assert_eq!((w_below, h_below), (936.0, 318.0));

        let (w_float, h_float, float_flag) = edit_window_size(cw, ch, tw, th, false);
        assert!(
            !float_flag,
            "near screen bottom must float toolbar over image"
        );
        assert_eq!(w_float, w_below);
        assert_eq!(h_float, ch.max(th + 28.0));
        assert!(
            h_float < h_below,
            "floating toolbar must not extend below image"
        );
        // Small pin where toolbar is taller than the canvas image box still fits.
        let (_, h_tall_toolbar, _) = edit_window_size(cw, 60.0, tw, th, false);
        assert_eq!(h_tall_toolbar, th + 28.0);
    }

    #[test]
    fn ninth_and_twenty_first_pins_never_evict_existing_or_active_edits() {
        let pool = PinPoolStore::test_pool();
        let editor = crate::pin_edit::PinEditStore::new();
        let mut first_ids = Vec::new();
        for i in 0..8usize {
            let (slot, _) = pool.add_pin(
                RgbaImage {
                    width: 40,
                    height: 30,
                    scale_factor: 1.0,
                    rgba: vec![(20 + i * 10) as u8; 40 * 30 * 4],
                },
                format!("pin-{i}"),
                0.4,
            );
            first_ids.push(pool.slot_item(slot).unwrap().id);
        }
        editor.start_on(&pool, 0).expect("start editing first pin");

        // 9th through 21st pins must append without touching any existing pin.
        for i in 8..21usize {
            pool.add_pin(
                RgbaImage {
                    width: 40,
                    height: 30,
                    scale_factor: 1.0,
                    rgba: vec![200u8; 40 * 30 * 4],
                },
                format!("pin-{i}"),
                0.4,
            );
        }
        assert_eq!(pool.active_count(), 21);
        for (slot, expected_id) in first_ids.into_iter().enumerate() {
            assert_eq!(
                pool.slot_item(slot).map(|p| p.id),
                Some(expected_id),
                "slot {slot} was silently overwritten"
            );
        }
        assert!(editor.is_editing_slot_in(&pool, 0), "active edit must survive 9th pin");
        assert_eq!(pool.active_pin_entries().len(), 21);
    }

    #[test]
    fn closed_pins_go_to_recoverable_stack_and_close_all_is_recoverable() {
        let pool = PinPoolStore::test_pool();
        for i in 0..3usize {
            pool.add_pin(
                RgbaImage {
                    width: 60,
                    height: 40,
                    scale_factor: 1.0,
                    rgba: vec![(50 + i * 20) as u8; 60 * 40 * 4],
                },
                format!("close-{i}"),
                0.4,
            );
        }
        let third_id = pool.slot_item(2).unwrap().id;
        pool.close_slot(2);
        assert!(pool.slot_item(2).is_none());
        assert_eq!(pool.closed_count(), 1);

        let (slot, _, msg) = pool.restore_last_closed().expect("restore last closed pin");
        assert!(msg.contains("close-2"));
        assert_eq!(pool.slot_item(slot).unwrap().id, third_id);
        assert_eq!(pool.closed_count(), 0);

        pool.close_all();
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.closed_count(), 3);
        let (restored, _) = pool.restore_all_closed();
        assert_eq!(restored, 3);
        assert_eq!(pool.active_count(), 3);
        assert_eq!(pool.closed_count(), 0);
    }

    #[test]
    fn passthrough_keeps_opacity_and_restore_all_clears_every_ghost() {
        let pool = PinPoolStore::test_pool();
        let (a, _) = pool.add_pin(
            RgbaImage { width: 50, height: 50, scale_factor: 1.0, rgba: vec![10u8; 50 * 50 * 4] },
            "a".into(),
            0.4,
        );
        let (b, _) = pool.add_pin(
            RgbaImage { width: 50, height: 50, scale_factor: 1.0, rgba: vec![20u8; 50 * 50 * 4] },
            "b".into(),
            0.4,
        );
        pool.adjust_opacity(a, -0.3);
        let alpha_before = pool.slot_item(a).unwrap().opacity;
        pool.toggle_ghost(a);
        pool.toggle_ghost(b);
        assert!(pool.slot_item(a).unwrap().ghost_mode);
        assert!((pool.slot_item(a).unwrap().opacity - alpha_before).abs() < 1e-6);
        assert_eq!(pool.passthrough_count(), 2);

        let (count, _) = pool.restore_all_passthrough();
        assert_eq!(count, 2);
        assert_eq!(pool.passthrough_count(), 0);
        assert!(!pool.slot_item(b).unwrap().ghost_mode);
    }

    #[test]
    fn destroy_bypasses_recovery_and_thumbnail_toggles_and_flip_vertical_works() {
        let pool = PinPoolStore::test_pool();
        let (iw, ih) = (4usize, 2usize);
        let mut rgba = Vec::with_capacity(iw * ih * 4);
        for y in 0..ih {
            for x in 0..iw {
                rgba.extend_from_slice(&[if y == 0 { 255 } else { 0 }, 0, x as u8 * 10, 255]);
            }
        }
        let img = RgbaImage { width: iw, height: ih, scale_factor: 1.0, rgba };
        let (slot, _) = pool.add_pin(img, "t".into(), 0.4);

        pool.close_slot(slot);
        assert_eq!(pool.closed_count(), 1);
        let (restored, _, _) = pool.restore_last_closed().unwrap();
        assert_eq!(pool.closed_count(), 0);
        assert!(pool.slot_item(restored).is_some());

        // Flip vertical swaps top/bottom rows.
        pool.flip_vertical(restored);
        let flipped = pool.slot_item(restored).unwrap();
        assert_eq!(flipped.image.rgba[0], 0, "top-left became original bottom-left");

        // Thumbnail mode on a 400x300 image shrinks zoom and restores it.
        let big = RgbaImage {
            width: 400,
            height: 300,
            scale_factor: 1.0,
            rgba: vec![80u8; 400 * 300 * 4],
        };
        let (bslot, _) = pool.add_pin(big, "big".into(), 0.4);
        let z0 = pool.slot_item(bslot).unwrap().zoom;
        pool.toggle_thumbnail(bslot);
        let z_thumb = pool.slot_item(bslot).unwrap().zoom;
        assert!(z_thumb < z0, "thumbnail zoom {z_thumb} must be smaller than {z0}");
        pool.toggle_thumbnail(bslot);
        assert!((pool.slot_item(bslot).unwrap().zoom - z0).abs() < 1e-6);

        // Destroy removes pin AND does NOT add to recoverable closed stack.
        pool.close_slot(restored);
        assert_eq!(pool.closed_count(), 1);
        let (back, _, _) = pool.restore_last_closed().unwrap();
        pool.destroy_slot(back);
        assert!(pool.slot_item(back).is_none());
        assert_eq!(pool.closed_count(), 0, "destroyed pin must NOT be recoverable");
    }
}
