//! Linux GTK 4 `NativeComponent`s for Desktop Pin (`"msnip.pin"`) and Top Shelf
//! thumbnail (`"msnip.thumb"`), rendering directly from RGBA buffers onto Cairo
//! with drag-anywhere window move, live scroll-wheel window resize zoom,
//! `Ctrl+Scroll` opacity, double-click close, `R` rotate, `H` flip, and `Esc` close.

#![cfg(target_os = "linux")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use msnip_platform::CaptureHistoryRing;
use msnip_render::RgbaImage;
use msnip_ui::{PinEditStore, PinPoolStore};
use nsh_core::JsonValue;
use nsh_platform_linux::{
    ComponentContext, NativeComponent,
    gtk4::{
        self as gtk, cairo, gdk,
        gdk::prelude::{DeviceExt, SeatExt},
        glib, prelude::*,
    },
};

use crate::layer_shell_linux;
use msnip_core::Rgba as CoreRgba;
use msnip_core::theme::{GeekPalette, SurfaceStyle};

thread_local! {
    /// Maps pin slot -> enclosing GTK pin window so the global hotkey can find
    /// which pin window is directly under the mouse pointer. Main-thread only.
    static PIN_GTK_WINDOWS: RefCell<HashMap<usize, glib::WeakRef<gtk::Window>>> =
        RefCell::new(HashMap::new());
}

fn apply_pin_passthrough_region(win: &gtk::Window, passthrough: bool) {
    let Some(surface) = win.surface() else {
        return;
    };
    if passthrough {
        // Empty input region: Wayland compositor / X11 delivers pointer events
        // directly to the windows underneath this pin.
        surface.set_input_region(Some(&cairo::Region::create()));
    } else {
        // Restore normal GTK input region handling (re-applied on next resize/map).
        surface.set_input_region(None);
        win.queue_resize();
    }
}

/// Returns the slot index of a visible pin window directly underneath the
/// mouse pointer (exact surface match, so overlapping pins work too).
pub fn pin_slot_under_cursor() -> Option<usize> {
    let display = gdk::Display::default()?;
    let seat = display.default_seat()?;
    let pointer = seat.pointer()?;
    let (under, _, _) = pointer.surface_at_position();
    let under = under?;

    let candidates: Vec<(usize, glib::WeakRef<gtk::Window>)> = PIN_GTK_WINDOWS.with(|reg| {
        let mut guard = reg.borrow_mut();
        guard.retain(|_, w| w.upgrade().is_some());
        guard.iter().map(|(&s, w)| (s, w.clone())).collect()
    });
    for (slot, weak) in candidates {
        let Some(win) = weak.upgrade() else {
            continue;
        };
        if !win.is_visible() {
            continue;
        }
        if win.surface().as_ref() == Some(&under)
            && PinPoolStore::global().slot_item(slot).is_some()
        {
            return Some(slot);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PinGlowKey {
    w: i32,
    h: i32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    radius: i32,
    glow: i32,
}

/// Cached low-resolution glow layers for the current pin geometry.
/// Both the resting halo and the active blue glow are prebuilt so hovering
/// only swaps a texture and repaints, with no per-hover blur work.
struct PinGlowCache {
    key: PinGlowKey,
    scale: f64,
    rest: Option<cairo::ImageSurface>,
    hover: Option<cairo::ImageSurface>,
    ghost: Option<cairo::ImageSurface>,
}

pub(crate) struct PinSurfaceState {
    pub(crate) slot: usize,
    slot_set: bool,
    layer_shell: bool,
    layer_configured: bool,
    win_weak: Option<glib::WeakRef<gtk::Window>>,
    mon_origin: (f64, f64),
    /// Global logical coordinates of the pin window's top-left corner.
    win_pos: (f64, f64),
    cached_rev: u64,
    last_size_key: (u64, u64),
    pending_size: Option<(i32, i32)>,
    cached_surface: Option<cairo::ImageSurface>,
    glow_cache: Option<PinGlowCache>,
    pending_target_size: Option<(i32, i32)>,
    size_ready: bool,
    focus_watch_bound: bool,
    opacity: f64,
    glow: f64,
    zoom: f64,
    image_scale: f64,
    ghost_mode: bool,
    applied_passthrough: bool,
    hovered: bool,
    focused: bool,
    cursor_name: &'static str,
    pointer_widget: Option<(f64, f64)>,
    alt_held: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct ResizeEdges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

impl ResizeEdges {
    fn any(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

struct PressDrag {
    event: gdk::Event,
    start_x: f64,
    start_y: f64,
    start_win_pos: (f64, f64),
    start_size: (f64, f64),
    edge: Option<ResizeEdges>,
}

#[inline]
fn set_source_token(cr: &cairo::Context, c: CoreRgba) {
    let [r, g, b, a] = c.to_rgba_f32();
    cr.set_source_rgba(r as f64, g as f64, b as f64, a as f64);
}

pub struct LinuxPinSurface {
    area: gtk::DrawingArea,
    state: Rc<RefCell<PinSurfaceState>>,
    edit_tick_running: Rc<Cell<bool>>,
}

impl LinuxPinSurface {
    pub fn new(ctx: ComponentContext) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_focusable(true);
        // Leave GTK widget cursor unset so NSH's 8-direction resize edges and hover pill
        // cursors (`nwse-resize`, `ew-resize`, `ns-resize`, `pointer`, `grab`) shine through cleanly.

        let state = Rc::new(RefCell::new(PinSurfaceState {
            slot: 0,
            slot_set: false,
            layer_shell: false,
            layer_configured: false,
            win_weak: None,
            mon_origin: (0.0, 0.0),
            win_pos: (0.0, 0.0),
            cached_rev: 0,
            last_size_key: (0, 0),
            pending_size: None,
            cached_surface: None,
            glow_cache: None,
            pending_target_size: None,
            size_ready: false,
            focus_watch_bound: false,
            opacity: 1.0,
            glow: 0.45,
            zoom: 1.0,
            image_scale: 1.0,
            ghost_mode: false,
            applied_passthrough: false,
            hovered: false,
            focused: false,
            cursor_name: "grab",
            pointer_widget: None,
            alt_held: false,
        }));

        // Ensure enclosing pin window is frameless, resizable, and sized to its image immediately
        {
            let state = Rc::clone(&state);
            let area_weak = area.downgrade();
            area.connect_root_notify(move |w| {
                let Some(root) = w.root() else {
                    state.borrow_mut().win_weak = None;
                    return;
                };
                if let Ok(win) = root.downcast::<gtk::Window>() {
                    win.set_decorated(false);
                    win.set_resizable(true);
                    let bind = {
                        let mut st = state.borrow_mut();
                        st.win_weak = Some(win.downgrade());
                        st.focused = win.is_active();
                        if st.slot_set && win.title().as_deref() == Some("MSnip Pin") {
                            PIN_GTK_WINDOWS.with(|reg| {
                                reg.borrow_mut().insert(st.slot, win.downgrade());
                            });
                        }
                        if !st.focus_watch_bound {
                            st.focus_watch_bound = true;
                            true
                        } else {
                            false
                        }
                    };
                    if let Some((pw, ph)) = state.borrow().pending_size {
                        win.set_default_size(pw.max(120), ph.max(80));
                    }
                    if bind {
                        let state = Rc::clone(&state);
                        let area_weak = area_weak.clone();
                        win.connect_is_active_notify(move |win| {
                            let active = win.is_active();
                            {
                                let mut st = state.borrow_mut();
                                st.focused = active;
                                if !active {
                                    st.alt_held = false;
                                }
                            }
                            if let Some(a) = area_weak.upgrade() {
                                a.queue_draw();
                            }
                        });
                    }
                    maybe_setup_pin_layer(w, &state);
                }
            });
        }

        // After GTK maps the window (and sets its default input region), re-apply
        // empty input region for pins already in pass-through mode.
        {
            let state = Rc::clone(&state);
            let area_weak = area.downgrade();
            area.connect_map(move |_| {
                let state = Rc::clone(&state);
                let area_weak = area_weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(area) = area_weak.upgrade()
                        && let Some(win) = resolve_pin_window(&area, &state)
                    {
                        apply_pin_passthrough_region(&win, state.borrow().ghost_mode);
                    }
                });
            });
        }

        // Track manual edge/corner resizing so zoom % badge stays accurate
        {
            let state = Rc::clone(&state);
            area.connect_resize(move |_w, width, height| {
                {
                    let mut st = state.borrow_mut();
                    match st.pending_target_size.take() {
                        Some(_) => {
                            // Programmatic (or compositor-clamped programmatic) resize:
                            // never feed it back into user zoom.
                            st.size_ready = true;
                            return;
                        }
                        None if !st.size_ready => return,
                        None => {}
                    }
                }
                if width > 0 && height > 0 {
                    let slot = state.borrow().slot;
                    if !msnip_ui::PinEditStore::global().is_editing_slot(slot) {
                        PinPoolStore::global().sync_zoom_from_window(
                            slot,
                            width as f64,
                            height as f64,
                        );
                    }
                }
            });
        }

        // Pending press used for drag-to-move: keep the original button-press GDK
        // event because Wayland's xdg_toplevel.move needs that press serial/timestamp.
        let press_drag: Rc<RefCell<Option<PressDrag>>> = Rc::new(RefCell::new(None));

        // Single-click focus + double-click close (ignoring hover action bar buttons)
        let click = gtk::GestureClick::new();
        click.set_button(1);
        {
            let state = Rc::clone(&state);
            let ctx_c = ctx.clone();
            let press_drag = Rc::clone(&press_drag);
            let area_weak = area.downgrade();
            click.connect_pressed(move |gesture, n_press, x, y| {
                let slot = state.borrow().slot;
                if msnip_ui::PinEditStore::global().is_editing_slot(slot) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                if PinPoolStore::global().is_bar_hovered(slot) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                area.grab_focus();
                if n_press == 2 {
                    press_drag.borrow_mut().take();
                    let shift = gesture
                        .current_event_state()
                        .contains(gdk::ModifierType::SHIFT_MASK);
                    if shift {
                        // Snipaste: Shift + Double click toggles thumbnail mode.
                        PinPoolStore::global().toggle_thumbnail(slot);
                        let s = PinPoolStore::global().slot_summary(slot);
                        apply_pin_window_size(&area, &state, s.width_pt, s.height_pt);
                        ctx_c.emit("sync", serde_json::json!({}));
                    } else {
                        ctx_c.emit("close", serde_json::json!({}));
                    }
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    return;
                }
                let w = area.width() as f64;
                let h = area.height() as f64;
                let layer_shell = state.borrow().layer_shell;
                let edge = pin_edge_at(x, y, w, h);
                let can_start = if layer_shell {
                    true
                } else {
                    let pad = msnip_ui::pin_pool::PIN_GLOW_PADDING as f64;
                    let near_pad = x < pad || y < pad || x > (w - pad) || y > (h - pad);
                    !near_pad && edge.is_none()
                };
                if can_start && let Some(ev) = gesture.current_event() {
                    let (win_pos, start_size) = {
                        let st = state.borrow();
                        (st.win_pos, (w, h))
                    };
                    *press_drag.borrow_mut() = Some(PressDrag {
                        event: ev,
                        start_x: x,
                        start_y: y,
                        start_win_pos: win_pos,
                        start_size,
                        edge: if layer_shell { edge } else { None },
                    });
                }
                if layer_shell {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            });
        }
        {
            let press_drag = Rc::clone(&press_drag);
            click.connect_released(move |_, _, _, _| {
                press_drag.borrow_mut().take();
            });
        }
        area.add_controller(click);

        // Middle-click on pin: reset to 100% size & 100% opacity (Snipaste default).
        let mclick = gtk::GestureClick::new();
        mclick.set_button(2);
        {
            let state = Rc::clone(&state);
            let ctx_mc = ctx.clone();
            let area_weak = area.downgrade();
            mclick.connect_pressed(move |gesture, _, _, _| {
                let slot = state.borrow().slot;
                if msnip_ui::PinEditStore::global().is_editing_slot(slot) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                if PinPoolStore::global().is_bar_hovered(slot) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                PinPoolStore::global().reset_size_and_opacity(slot);
                if let Some(area) = area_weak.upgrade() {
                    let s = PinPoolStore::global().slot_summary(slot);
                    apply_pin_window_size(&area, &state, s.width_pt, s.height_pt);
                    area.queue_draw();
                }
                ctx_mc.emit("sync", serde_json::json!({}));
                ctx_mc.emit("toast", serde_json::json!({ "text": "已重置为 100% 大小与 100% 不透明度" }));
                gesture.set_state(gtk::EventSequenceState::Claimed);
            });
        }
        area.add_controller(mclick);

        // Right-click context menu (native GTK popover): edit, copy, groups, close/destroy.
        let rclick_pin = gtk::GestureClick::new();
        rclick_pin.set_button(3);
        {
            let state = Rc::clone(&state);
            let ctx_rc = ctx.clone();
            let area_weak = area.downgrade();
            rclick_pin.connect_pressed(move |gesture, _, x, y| {
                let slot = state.borrow().slot;
                if PinPoolStore::global().is_bar_hovered(slot) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let Some(area) = area_weak.upgrade() else { return };
                show_pin_context_menu(&area, slot, x, y, &state, &ctx_rc);
            });
        }
        area.add_controller(rclick_pin);

        // Scroll zoom (immediately resizes pin window!) + Ctrl+Scroll opacity
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        {
            let state = Rc::clone(&state);
            let ctx_s = ctx.clone();
            let area_weak = area.downgrade();
            scroll.connect_scroll(move |ctrl, _dx, dy| {
                let slot = state.borrow().slot;
                if msnip_ui::PinEditStore::global().is_editing_slot(slot) {
                    return glib::Propagation::Stop;
                }
                let mods = ctrl.current_event_state();
                if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                    let delta = if dy < 0.0 { 0.08 } else { -0.08 };
                    PinPoolStore::global().adjust_opacity(slot, delta);
                } else {
                    let factor = if dy < 0.0 { 1.12 } else { 1.0 / 1.12 };
                    PinPoolStore::global().adjust_zoom_factor(slot, factor);
                    if let Some(area) = area_weak.upgrade() {
                        let summary = PinPoolStore::global().slot_summary(slot);
                        if summary.open {
                            apply_pin_window_size(
                                &area,
                                &state,
                                summary.width_pt,
                                summary.height_pt,
                            );
                        }
                    }
                }
                ctx_s.emit("sync", serde_json::json!({}));
                if let Some(a) = area_weak.upgrade() {
                    a.queue_draw();
                }
                glib::Propagation::Stop
            });
        }
        area.add_controller(scroll);

        // Pin keyboard shortcuts (window Capture phase so hover pill never breaks keys).
        let key_ctrl = gtk::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let state = Rc::clone(&state);
            let ctx_k = ctx.clone();
            let area_weak = area.downgrade();
            key_ctrl.connect_key_pressed(move |_, key, keycode, mods| {
                let slot = state.borrow().slot;
                if msnip_ui::PinEditStore::global().is_editing_slot(slot) {
                    if let Some(area) = area_weak.upgrade() {
                        return crate::pin_edit_linux::handle_edit_key(key, mods, &area, &ctx_k);
                    }
                    return glib::Propagation::Stop;
                }
                let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                let alt = mods.contains(gdk::ModifierType::ALT_MASK);
                let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                let super_key = mods.contains(gdk::ModifierType::SUPER_MASK);

                if key == gdk::Key::Alt_L || key == gdk::Key::Alt_R || keycode == 64 || keycode == 108 {
                    state.borrow_mut().alt_held = true;
                    if let Some(a) = area_weak.upgrade() {
                        a.queue_draw();
                    }
                    return glib::Propagation::Stop;
                }
                if super_key {
                    return glib::Propagation::Proceed;
                }
                if key == gdk::Key::Escape || keycode == 9 {
                    if ctrl {
                        return glib::Propagation::Proceed;
                    }
                    if shift {
                        PinPoolStore::global().destroy_slot(slot);
                        ctx_k.emit("toast", serde_json::json!({ "text": "已销毁该贴图（不可通过粘贴恢复）" }));
                    }
                    ctx_k.emit("close", serde_json::json!({}));
                    return glib::Propagation::Stop;
                }

                let phys = msnip_core::global_hotkeys::physical_char_from_keycode(keycode)
                    .or_else(|| key.to_unicode().map(|c| c.to_ascii_lowercase()));

                if ctrl {
                    match phys {
                        Some('w') => ctx_k.emit("close", serde_json::json!({})),
                        Some('c') => match PinPoolStore::global().copy_slot(slot) {
                            Ok(m) => ctx_k.emit("toast", serde_json::json!({ "text": m })),
                            Err(e) => ctx_k.emit("toast", serde_json::json!({ "text": e })),
                        },
                        Some('s') => match PinPoolStore::global().save_slot(slot) {
                            Ok(m) => ctx_k.emit("toast", serde_json::json!({ "text": m })),
                            Err(e) => ctx_k.emit("toast", serde_json::json!({ "text": e })),
                        },
                        Some('=') => {
                            PinPoolStore::global().adjust_opacity(slot, 0.06);
                            ctx_k.emit("sync", serde_json::json!({}));
                            if let Some(a) = area_weak.upgrade() { a.queue_draw(); }
                        }
                        Some('-') => {
                            PinPoolStore::global().adjust_opacity(slot, -0.06);
                            ctx_k.emit("sync", serde_json::json!({}));
                            if let Some(a) = area_weak.upgrade() { a.queue_draw(); }
                        }
                        Some('v') => {
                            replace_pin_image_from_clipboard(slot, &ctx_k);
                        }
                        _ => return glib::Propagation::Proceed,
                    }
                    return glib::Propagation::Stop;
                }

                if phys == Some('c') {
                    if let Some(area) = area_weak.upgrade() {
                        copy_pin_color_at_pointer(&area, slot, &state, &ctx_k);
                    }
                    return glib::Propagation::Stop;
                }

                // Plain arrow keys nudge the image window by 1 pixel (Snipaste).
                if !ctrl && !alt && !super_key {
                    let delta: Option<(f64, f64)> = match key {
                        k if k == gdk::Key::Left || k == gdk::Key::KP_Left || keycode == 113 => Some((-1.0, 0.0)),
                        k if k == gdk::Key::Right || k == gdk::Key::KP_Right || keycode == 114 => Some((1.0, 0.0)),
                        k if k == gdk::Key::Up || k == gdk::Key::KP_Up || keycode == 111 => Some((0.0, -1.0)),
                        k if k == gdk::Key::Down || k == gdk::Key::KP_Down || keycode == 116 => Some((0.0, 1.0)),
                        _ => None,
                    };
                    if let Some((dx, dy)) = delta {
                        if let Some(area) = area_weak.upgrade() {
                            let pos = state.borrow().win_pos;
                            let s = PinPoolStore::global().slot_summary(slot);
                            let (w, h) = (s.width_pt as f64, s.height_pt as f64);
                            apply_layer_pin_geometry(
                                &area,
                                &state,
                                (pos.0 + dx, pos.1 + dy),
                                (w, h),
                            );
                            area.queue_draw();
                        }
                        return glib::Propagation::Stop;
                    }
                }

                if alt {
                    return glib::Propagation::Proceed;
                }

                let mut size_changed = false;
                match phys {
                    Some('1') => {
                        PinPoolStore::global().rotate_cw90(slot);
                        size_changed = true;
                    }
                    Some('2') => {
                        PinPoolStore::global().rotate_ccw90(slot);
                        size_changed = true;
                    }
                    Some('3') => {
                        PinPoolStore::global().flip_horizontal(slot);
                    }
                    Some('4') => {
                        PinPoolStore::global().flip_vertical(slot);
                    }
                    Some('=') => {
                        PinPoolStore::global().adjust_zoom_factor(slot, 1.12);
                        size_changed = true;
                    }
                    Some('-') => {
                        PinPoolStore::global().adjust_zoom_factor(slot, 1.0 / 1.12);
                        size_changed = true;
                    }
                    Some('0') => {
                        PinPoolStore::global().reset_zoom(slot);
                        size_changed = true;
                    }
                    Some('e') => {
                        ctx_k.emit("startEdit", serde_json::json!({}));
                        return glib::Propagation::Stop;
                    }
                    Some('r') => {
                        if shift {
                            PinPoolStore::global().rotate_ccw90(slot);
                        } else {
                            PinPoolStore::global().rotate_cw90(slot);
                        }
                        size_changed = true;
                    }
                    Some('h') => {
                        PinPoolStore::global().flip_horizontal(slot);
                    }
                    Some('p') => {
                        let now_on = PinPoolStore::global()
                            .slot_item(slot)
                            .is_some_and(|p| p.ghost_mode);
                        PinPoolStore::global().toggle_ghost(slot);
                        ctx_k.emit("sync", serde_json::json!({}));
                        ctx_k.emit(
                            "toast",
                            serde_json::json!({
                                "text": if now_on {
                                    "已恢复贴图鼠标交互"
                                } else {
                                    "已开启鼠标穿透 · Alt+Shift+P 或托盘菜单一键恢复全部穿透"
                                }
                            }),
                        );
                        return glib::Propagation::Stop;
                    }
                    _ => {}
                }
                if phys == Some(' ') || key == gdk::Key::space {
                    // Space toggles paint bar (start edit / exit edit).
                    if PinEditStore::global().is_editing_slot(slot) {
                        PinEditStore::global().cancel();
                        ctx_k.emit("sync", serde_json::json!({}));
                    } else {
                        ctx_k.emit("startEdit", serde_json::json!({}));
                    }
                    return glib::Propagation::Stop;
                }
                if matches!(phys, Some('1' | '2' | '3' | '4' | '=' | '-' | '0' | 'r' | 'h')) {
                    if size_changed {
                        if let Some(area) = area_weak.upgrade() {
                            let s = PinPoolStore::global().slot_summary(slot);
                            apply_pin_window_size(&area, &state, s.width_pt, s.height_pt);
                            area.queue_draw();
                        }
                    }
                    ctx_k.emit("sync", serde_json::json!({}));
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        {
            let state = Rc::clone(&state);
            let area_weak = area.downgrade();
            key_ctrl.connect_key_released(move |_, key, keycode, _mods| {
                if key == gdk::Key::Alt_L || key == gdk::Key::Alt_R || keycode == 64 || keycode == 108 {
                    state.borrow_mut().alt_held = false;
                    if let Some(a) = area_weak.upgrade() {
                        a.queue_draw();
                    }
                }
            });
        }
        // Attach directly to `area` (not root GtkWindow) so NSH re-rooting from its
        // temporary host window into the real pin GtkWindow never strands the controller.
        area.set_focusable(true);
        area.add_controller(key_ctrl);

        // Drag-anywhere window move once the pointer crosses GTK's 4px threshold.
        // Hover/focus blue glow state is driven by the `hovered` prop from the NSH
        // shell view (matching the action pill) plus the GTK window's active state,
        // so entering/leaving the pill never flickers the glow.
        let motion = gtk::EventControllerMotion::new();
        {
            let state = Rc::clone(&state);
            let press_drag = Rc::clone(&press_drag);
            let area_weak = area.downgrade();
            motion.connect_motion(move |_, x, y| {
                state.borrow_mut().pointer_widget = Some((x, y));
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                if msnip_ui::PinEditStore::global().is_editing_slot(state.borrow().slot) {
                    let cur = crate::pin_edit_linux::edit_cursor_name();
                    let changed = {
                        let mut st = state.borrow_mut();
                        if st.cursor_name != cur {
                            st.cursor_name = cur;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        area.set_cursor_from_name(Some(cur));
                    }
                    return;
                }
                let layer_shell = state.borrow().layer_shell;
                // Update cursor feedback for native layer-shell edges.
                let cursor = if layer_shell && press_drag.borrow().is_none() {
                    pin_cursor_for_edge(pin_edge_at(
                        x,
                        y,
                        area.width() as f64,
                        area.height() as f64,
                    ))
                } else {
                    state.borrow().cursor_name
                };
                let changed = {
                    let mut st = state.borrow_mut();
                    if st.cursor_name != cursor {
                        st.cursor_name = cursor;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    area.set_cursor_from_name(Some(cursor));
                }
                if layer_shell {
                    let (should_start, win_pos, start_size, edge, start_x, start_y, start_win_pos) = {
                        let drag = press_drag.borrow();
                        let Some(p) = drag.as_ref() else {
                            return;
                        };
                        let started = p.edge.is_some()
                            || (x - p.start_x).hypot(y - p.start_y) >= 4.0;
                        (
                            started,
                            state.borrow().win_pos,
                            p.start_size,
                            p.edge,
                            p.start_x,
                            p.start_y,
                            p.start_win_pos,
                        )
                    };
                    if !should_start {
                        return;
                    }
                    let (gx, gy) = (x + win_pos.0, y + win_pos.1);
                    let (sx, sy) = (start_x + start_win_pos.0, start_y + start_win_pos.1);
                    let dx = gx - sx;
                    let dy = gy - sy;
                    let (mut nx, mut ny) = start_win_pos;
                    let (mut nw, mut nh) = start_size;
                    if let Some(edge) = edge {
                        let min_w = 120.0_f64;
                        let min_h = 80.0_f64;
                        if edge.left {
                            nx = start_win_pos.0 + dx;
                            nw = start_size.0 - dx;
                            if nw < min_w {
                                nw = min_w;
                                nx = start_win_pos.0 + start_size.0 - min_w;
                            }
                        }
                        if edge.right {
                            nw = (start_size.0 + dx).max(min_w);
                        }
                        if edge.top {
                            ny = start_win_pos.1 + dy;
                            nh = start_size.1 - dy;
                            if nh < min_h {
                                nh = min_h;
                                ny = start_win_pos.1 + start_size.1 - min_h;
                            }
                        }
                        if edge.bottom {
                            nh = (start_size.1 + dy).max(min_h);
                        }
                    } else {
                        nx = start_win_pos.0 + dx;
                        ny = start_win_pos.1 + dy;
                    }
                    apply_layer_pin_geometry(&area, &state, (nx, ny), (nw, nh));
                    return;
                }
                let ready = press_drag
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| (x - p.start_x).hypot(y - p.start_y) >= 4.0);
                if !ready {
                    return;
                }
                let Some(press) = press_drag.borrow_mut().take() else {
                    return;
                };
                let Some(native) = area.native() else {
                    return;
                };
                let Some(surface) = native.surface() else {
                    return;
                };
                let Ok(toplevel) = surface.downcast::<gdk::Toplevel>() else {
                    return;
                };
                let Some(device) = press.event.device() else {
                    return;
                };
                let Some((sx, sy)) = press.event.position() else {
                    return;
                };
                toplevel.begin_move(
                    &device,
                    gdk::BUTTON_PRIMARY as i32,
                    sx as f64,
                    sy as f64,
                    press.event.time(),
                );
            });
        }
        area.add_controller(motion);

        // Install annotation-edit canvas handlers (active only when this slot is editing).
        crate::pin_edit_linux::install(&area, &state, &ctx);

        // Draw crisp rounded pin image with soft ambient shadow/glow and luminous rim
        {
            let state = Rc::clone(&state);
            let mut edit_overlay_cache = crate::pin_edit_linux::PinEditOverlayCache::default();
            area.set_draw_func(move |_area, cr, width, height| {
                let w = width as f64;
                let h = height as f64;
                let pal = GeekPalette::resolve(true, SurfaceStyle::Classic);
                let mut st = state.borrow_mut();

                // Always start from a fully transparent frame so a previous state's
                // glow (e.g. the resting white halo) can never remain under the blue one.
                let _ = cr.save();
                cr.set_operator(cairo::Operator::Source);
                set_source_token(cr, pal.clear);
                let _ = cr.paint();
                cr.set_operator(cairo::Operator::Over);
                let _ = cr.restore();

                if let Some((tw, th)) = st.pending_target_size
                    && (width - tw).abs() <= 2
                    && (height - th).abs() <= 2
                {
                    st.pending_target_size = None;
                    st.size_ready = true;
                }

                let Some(mut surf) = st.cached_surface.clone() else {
                    return;
                };
                let pad = msnip_ui::pin_pool::PIN_GLOW_PADDING as f64;
                let sw = surf.width().max(1) as f64;
                let sh = surf.height().max(1) as f64;
                // Render the image at its true logical size × zoom instead of fitting
                // it into the window, so zooming keeps enlarging details even after
                // the window reaches screen or max-box bounds.
                let (dw, dh) = msnip_ui::pin_pool::pin_rendered_image_size(
                    sw as usize,
                    sh as usize,
                    st.image_scale,
                    st.zoom,
                );
                let dx = (w - dw) * 0.5;
                let dy = (h - dh) * 0.5;
                // Keep the glow rim and border on the visible pin box.
                let gx0 = dx.max(pad);
                let gy0 = dy.max(pad);
                let gx1 = (dx + dw).min(w - pad).max(gx0 + 1.0);
                let gy1 = (dy + dh).min(h - pad).max(gy0 + 1.0);
                let (gdx, gdy, gdw, gdh) = (gx0, gy0, gx1 - gx0, gy1 - gy0);
                let radius = 6.0_f64.min(gdw.min(gdh) * 0.15);
                let s = st.glow.clamp(0.0, 1.0);
                let active_blue = st.hovered || st.focused;

                let key = PinGlowKey {
                    w: width,
                    h: height,
                    dx: (gdx * 10.0).round() as i32,
                    dy: (gdy * 10.0).round() as i32,
                    dw: (gdw * 10.0).round() as i32,
                    dh: (gdh * 10.0).round() as i32,
                    radius: (radius * 10.0).round() as i32,
                    glow: (s * 1000.0).round() as i32,
                };
                if st.glow_cache.as_ref().map(|c| &c.key) != Some(&key) {
                    let scale = if width.max(height) > 900 {
                        3.0
                    } else if width.max(height) > 240 {
                        2.0
                    } else {
                        1.0
                    };
                    let rest = build_pin_glow_surface(
                        width, height, gdx, gdy, gdw, gdh, radius, s, false, false, scale,
                    );
                    let hover = build_pin_glow_surface(
                        width, height, gdx, gdy, gdw, gdh, radius, s, false, true, scale,
                    );
                    st.glow_cache = Some(PinGlowCache {
                        key,
                        scale,
                        rest,
                        hover,
                        ghost: None,
                    });
                }
                if st.ghost_mode
                    && st.glow_cache.as_ref().is_some_and(|c| c.ghost.is_none())
                    && let Some(cache) = st.glow_cache.as_mut()
                {
                    cache.ghost = build_pin_glow_surface(
                        width,
                        height,
                        gdx,
                        gdy,
                        gdw,
                        gdh,
                        radius,
                        s,
                        true,
                        false,
                        cache.scale,
                    );
                }
                if let Some(cache) = st.glow_cache.as_ref() {
                    let glow_surf = if st.ghost_mode {
                        cache.ghost.as_ref()
                    } else if active_blue {
                        cache.hover.as_ref()
                    } else {
                        cache.rest.as_ref()
                    };
                    if let Some(glow_surf) = glow_surf {
                        let _ = cr.save();
                        cr.scale(cache.scale, cache.scale);
                        let _ = cr.set_source_surface(glow_surf, 0.0, 0.0);
                        cr.source().set_filter(cairo::Filter::Good);
                        let _ = cr.paint();
                        let _ = cr.restore();
                    }
                }

                let _ = cr.save();
                pin_rounded_rect(cr, gdx, gdy, gdw, gdh, radius);
                cr.clip();
                cr.translate(dx, dy);
                cr.scale(dw / sw, dh / sh);
                let _ = cr.set_source_surface(&surf, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint_with_alpha(st.opacity);
                let _ = cr.restore();

                if msnip_ui::PinEditStore::global().is_editing_slot(st.slot) {
                    crate::pin_edit_linux::draw_edit_overlay(
                        cr,
                        dx,
                        dy,
                        dw,
                        dh,
                        (gdx, gdy, gdw, gdh),
                        radius,
                        &mut edit_overlay_cache,
                    );
                } else {
                    // Release the rasterized overlay surface once edit mode ends.
                    edit_overlay_cache.clear();
                }

                // Crisp outer hairline (blue while hovered / ghost, white at rest)
                let _ = cr.save();
                let outset = 0.5;
                pin_rounded_rect(
                    cr,
                    gdx - outset,
                    gdy - outset,
                    gdw + outset * 2.0,
                    gdh + outset * 2.0,
                    (radius + outset).min(gdw.min(gdh) * 0.5 + outset),
                );
                if st.ghost_mode {
                    set_source_token(cr, pal.pin_glow_inner);
                    cr.set_line_width(1.0);
                } else if active_blue {
                    set_source_token(cr, pal.pin_glow_outer);
                    cr.set_line_width(1.0);
                } else {
                    {
                        let [r, g, b, _] = pal.pin_rim.to_rgba_f32();
                        cr.set_source_rgba(r as f64, g as f64, b as f64, 0.26 + 0.34 * s);
                    }
                    cr.set_line_width(0.85);
                }
                let _ = cr.stroke();
                let _ = cr.restore();

                // Hold Alt -> pixel magnifier loupe + color format on pin (Snipaste).
                if st.alt_held && !st.ghost_mode {
                    if let Some((px, py)) = st.pointer_widget {
                        draw_pin_loupe(cr, &mut surf, sw, sh, dx, dy, dw, dh, px, py, w, h);
                    }
                }
            });
        }

        Self {
            area,
            state,
            edit_tick_running: Rc::new(Cell::new(false)),
        }
    }

    fn reload(&self) {
        let mut st = self.state.borrow_mut();
        if let Some(item) = PinPoolStore::global().slot_item(st.slot) {
            st.opacity = item.opacity;
            st.glow = item.glow_strength;
            st.zoom = item.zoom;
            st.image_scale = item.image.scale_factor.max(1.0);
            st.ghost_mode = item.ghost_mode;
            if item.revision != st.cached_rev || st.cached_surface.is_none() {
                st.cached_rev = item.revision;
                st.cached_surface = rgba_image_to_cairo(&item.image);
            }
        } else {
            st.cached_surface = None;
            st.cached_rev = 0;
        }
        if !st.size_ready {
            let summary = PinPoolStore::global().slot_summary(st.slot);
            if summary.open {
                st.pending_target_size = Some((
                    summary.width_pt.round() as i32,
                    summary.height_pt.round() as i32,
                ));
            }
        }
        let ghost_now = st.ghost_mode;
        let region_dirty = ghost_now != st.applied_passthrough;
        st.applied_passthrough = ghost_now;
        drop(st);
        if region_dirty
            && let Some(win) = resolve_pin_window(&self.area, &self.state)
            && win.is_realized()
        {
            apply_pin_passthrough_region(&win, ghost_now);
        }
        crate::pin_edit_linux::ensure_edit_tick(&self.area, &self.state, &self.edit_tick_running);
        self.area.queue_draw();
    }
}

fn pin_edge_at(x: f64, y: f64, w: f64, h: f64) -> Option<ResizeEdges> {
    let pad = msnip_ui::pin_pool::PIN_GLOW_PADDING as f64;
    let outer = 4.0_f64;
    let inner = 6.0_f64;
    let (ix0, iy0, ix1, iy1) = (pad, pad, (w - pad).max(pad + 1.0), (h - pad).max(pad + 1.0));
    #[derive(Clone, Copy)]
    struct Hit {
        left: bool,
        right: bool,
        top: bool,
        bottom: bool,
    }
    let hit = Hit {
        left: x >= ix0 - outer && x <= ix0 + inner,
        right: x >= ix1 - inner && x <= ix1 + outer,
        top: y >= iy0 - outer && y <= iy0 + inner,
        bottom: y >= iy1 - inner && y <= iy1 + outer,
    };
    let edge = ResizeEdges {
        left: hit.left && y >= iy0 - outer && y <= iy1 + outer,
        right: hit.right && y >= iy0 - outer && y <= iy1 + outer,
        top: hit.top && x >= ix0 - outer && x <= ix1 + outer,
        bottom: hit.bottom && x >= ix0 - outer && x <= ix1 + outer,
    };
    edge.any().then_some(edge)
}

fn pin_cursor_for_edge(edge: Option<ResizeEdges>) -> &'static str {
    match edge {
        None => "grab",
        Some(e) => match (e.left || e.right, e.top || e.bottom) {
            (true, true) => {
                if (e.left && e.top) || (e.right && e.bottom) {
                    "nwse-resize"
                } else {
                    "nesw-resize"
                }
            }
            (true, false) => "ew-resize",
            (false, true) => "ns-resize",
            (false, false) => "grab",
        },
    }
}

fn resolve_pin_window(
    area: &gtk::DrawingArea,
    state: &Rc<RefCell<PinSurfaceState>>,
) -> Option<gtk::Window> {
    let weak = state.borrow().win_weak.clone();
    if let Some(weak) = weak {
        // Once bound to a window, only ever touch that window while it is alive;
        // never fall back to a stale `area.root()` from a torn-down window tree.
        return weak.upgrade();
    }
    area.root()
        .and_then(|root| root.downcast::<gtk::Window>().ok())
}

fn apply_layer_pin_geometry(
    area: &gtk::DrawingArea,
    state: &Rc<RefCell<PinSurfaceState>>,
    pos: (f64, f64),
    size: (f64, f64),
) {
    let (mon_origin, slot, layer_shell) = {
        let st = state.borrow();
        (st.mon_origin, st.slot, st.layer_shell)
    };
    let Some(win) = resolve_pin_window(area, state) else {
        return;
    };
    let pos = if layer_shell {
        (pos.0.max(mon_origin.0), pos.1.max(mon_origin.1))
    } else {
        pos
    };
    state.borrow_mut().win_pos = pos;
    win.set_default_size(size.0.round() as i32, size.1.round() as i32);
    if layer_shell {
        let ptr =
            glib::translate::ToGlibPtr::<*mut _>::to_glib_none(&win).0 as *mut std::ffi::c_void;
        layer_shell_linux::pin_set_margin(
            ptr,
            (pos.0 - mon_origin.0).round() as libc::c_int,
            (pos.1 - mon_origin.1).round() as libc::c_int,
        );
    }
    PinPoolStore::global().set_slot_position(slot, pos.0, pos.1);
}

fn maybe_setup_pin_layer(area: &gtk::DrawingArea, state: &Rc<RefCell<PinSurfaceState>>) {
    let (slot, ready) = {
        let st = state.borrow();
        (st.slot, st.slot_set && !st.layer_configured)
    };
    if !ready {
        return;
    }
    let Some(root) = area.root() else {
        return;
    };
    let Ok(win) = root.downcast::<gtk::Window>() else {
        return;
    };
    // NSH first renders window content inside the app root's host window and
    // only then reparents it into the real pin GtkWindow. Configure only the
    // actual pin window (its title is set before the content is parented).
    if win.title().as_deref() != Some("MSnip Pin") {
        if win.title().is_none() {
            // NSH sets the title right after attaching the content (still
            // before the window is realized): configure the layer surface
            // when the pin title lands.
            let state = Rc::clone(state);
            let area_weak = area.downgrade();
            win.connect_title_notify(move |_| {
                if let Some(area) = area_weak.upgrade() {
                    maybe_setup_pin_layer(&area, &state);
                }
            });
        }
        return;
    }
    if win.is_realized() {
        return;
    }
    if !layer_shell_linux::is_runtime_supported() {
        state.borrow_mut().layer_configured = true;
        return;
    }
    let summary = PinPoolStore::global().slot_summary(slot);
    let (want_w, want_h) = if summary.open {
        (summary.width_pt as f64, summary.height_pt as f64)
    } else {
        (360.0, 260.0)
    };
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let monitors = display.monitors();
    let mut candidates: Vec<(gdk::Monitor, gdk::Rectangle)> = Vec::new();
    for i in 0..monitors.n_items() {
        if let Some(m) = monitors.item(i).and_downcast::<gdk::Monitor>() {
            candidates.push((m.clone(), m.geometry()));
        }
    }
    let Some((monitor, geom)) = candidates.first().cloned() else {
        return;
    };
    let pos = PinPoolStore::global().slot_position(slot);
    let (monitor, geom) = if let Some((px, py)) = pos {
        candidates
            .iter()
            .find(|(_, g)| {
                px >= g.x() as f64
                    && px < (g.x() + g.width()) as f64
                    && py >= g.y() as f64
                    && py < (g.y() + g.height()) as f64
            })
            .cloned()
            .unwrap_or((monitor, geom))
    } else {
        (monitor, geom)
    };
    let ox = geom.x() as f64;
    let oy = geom.y() as f64;
    let (px, py) = match pos {
        Some((px, py)) => (px, py),
        None => (
            ox + 140.0 + (slot as f64) * 36.0,
            oy + 120.0 + (slot as f64) * 36.0,
        ),
    };
    let x = px.clamp(ox, (ox + geom.width() as f64 - 80.0).max(ox));
    let y = py.clamp(oy, (oy + geom.height() as f64 - 60.0).max(oy));
    let ml = (x - ox).round();
    let mt = (y - oy).round();
    win.set_default_size(want_w.round() as i32, want_h.round() as i32);
    let ptr = glib::translate::ToGlibPtr::<*mut _>::to_glib_none(&win).0 as *mut std::ffi::c_void;
    let monitor_ptr =
        glib::translate::ToGlibPtr::<*mut _>::to_glib_none(&monitor).0 as *mut std::ffi::c_void;
    if layer_shell_linux::try_configure_pin_window(ptr, Some(monitor_ptr), ml as i32, mt as i32) {
        let mut st = state.borrow_mut();
        st.layer_shell = true;
        st.layer_configured = true;
        st.win_weak = Some(win.downgrade());
        st.mon_origin = (ox, oy);
        st.win_pos = (ox + ml, oy + mt);
        log::info!(
            "Configured pin slot {slot} via gtk4-layer-shell at ({:.0},{:.0}) {}x{}",
            st.win_pos.0,
            st.win_pos.1,
            want_w,
            want_h
        );
    } else {
        state.borrow_mut().layer_configured = true;
    }
}

fn apply_pin_window_size(
    area: &gtk::DrawingArea,
    state: &Rc<RefCell<PinSurfaceState>>,
    width_pt: f32,
    height_pt: f32,
) {
    let w = (width_pt.round() as i32).max(120);
    let h = (height_pt.round() as i32).max(80);
    if let Some(win) = resolve_pin_window(area, state) {
        win.set_resizable(true);
        win.set_default_size(w, h);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_pin_glow_surface(
    w: i32,
    h: i32,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
    radius: f64,
    glow: f64,
    ghost: bool,
    hovered: bool,
    scale: f64,
) -> Option<cairo::ImageSurface> {
    if w <= 1 || h <= 1 {
        return None;
    }
    let scale = scale.max(1.0);
    let uw = ((w as f64 / scale).ceil() as usize).max(1);
    let uh = ((h as f64 / scale).ceil() as usize).max(1);
    let s = glow.clamp(0.0, 1.0);
    let mut layers: Vec<([f64; 3], f64, f64)> = Vec::new();
    if ghost {
        let blur = (2.5 + 6.0 * s).max(3.5);
        layers.push(([0.20, 0.54, 1.0], 0.45, blur));
    } else if hovered {
        let blur = 3.5 + 8.5 * s.max(0.35);
        layers.push(([0.14, 0.50, 1.0], 0.58 + 0.34 * s, blur));
        layers.push(([0.28, 0.62, 1.0], 0.78 + 0.18 * s, (blur * 0.42).max(2.0)));
    } else {
        let blur = 3.0 + 8.6 * s;
        layers.push(([0.0, 0.0, 0.0], 0.20 + 0.16 * s, blur * 0.85));
        layers.push(([1.0, 1.0, 1.0], 0.46 + 0.44 * s, blur));
    }

    let total = uw * uh;
    let base = rounded_rect_mask(uw, uh, dx, dy, dw, dh, radius, scale);
    let mut pr = vec![0.0f32; total];
    let mut pg = vec![0.0f32; total];
    let mut pb = vec![0.0f32; total];
    let mut pa = vec![0.0f32; total];
    for (color, alpha, blur) in layers {
        let r = (((blur * 0.33) / scale).ceil() as usize).max(1);
        let mut mask = base.clone();
        for _ in 0..3 {
            mask = box_blur_f32(&mask, uw, uh, r);
        }
        for i in 0..total {
            // The original glow is clipped with an even-odd rule: it only spreads
            // outside the pin shape, never tinting the image or transparent corners.
            let outside = 1.0 - base[i];
            let sa = (mask[i] * outside * alpha as f32).clamp(0.0, 1.0);
            if sa <= 0.0005 {
                continue;
            }
            let inv = 1.0 - sa;
            pr[i] = color[0] as f32 * sa + pr[i] * inv;
            pg[i] = color[1] as f32 * sa + pg[i] * inv;
            pb[i] = color[2] as f32 * sa + pb[i] * inv;
            pa[i] = sa + pa[i] * inv;
        }
    }

    let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, uw as i32, uh as i32).ok()?;
    let stride = surf.stride() as usize;
    {
        let mut data = surf.data().ok()?;
        let row_bytes = uw * 4;
        for y in 0..uh {
            let drow = &mut data[y * stride..y * stride + row_bytes];
            for x in 0..uw {
                let i = y * uw + x;
                let a = pa[i].clamp(0.0, 1.0);
                let o = x * 4;
                // Cairo ARGB32 is premultiplied BGRA on little-endian.
                drow[o] = (pb[i].clamp(0.0, 1.0) * 255.0).round() as u8;
                drow[o + 1] = (pg[i].clamp(0.0, 1.0) * 255.0).round() as u8;
                drow[o + 2] = (pr[i].clamp(0.0, 1.0) * 255.0).round() as u8;
                drow[o + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    surf.mark_dirty();
    Some(surf)
}

fn rounded_rect_mask(
    uw: usize,
    uh: usize,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
    radius: f64,
    scale: f64,
) -> Vec<f32> {
    let mut out = vec![0.0f32; uw * uh];
    let cx = dx + dw * 0.5;
    let cy = dy + dh * 0.5;
    let hw = dw * 0.5;
    let hh = dh * 0.5;
    let r = radius.clamp(0.0, hw.min(hh));
    for y in 0..uh {
        let py = (y as f64 + 0.5) * scale;
        let qy = (py - cy).abs() - (hh - r);
        for x in 0..uw {
            let px = (x as f64 + 0.5) * scale;
            let qx = (px - cx).abs() - (hw - r);
            let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            out[y * uw + x] = (0.5 - dist).clamp(0.0, 1.0) as f32;
        }
    }
    out
}

fn box_blur_f32(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if radius == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let window = (2 * radius + 1) as f32;
    let mut tmp = vec![0.0f32; w * h];
    let mut prefix = vec![0.0f32; w.max(h) + 1];
    // Horizontal pass
    for y in 0..h {
        prefix[0] = 0.0;
        let row = &src[y * w..(y + 1) * w];
        for x in 0..w {
            prefix[x + 1] = prefix[x] + row[x];
        }
        for x in 0..w {
            let l = x.saturating_sub(radius);
            let r = (x + radius + 1).min(w);
            tmp[y * w + x] = (prefix[r] - prefix[l]) / window;
        }
    }
    // Vertical pass
    let mut dst = vec![0.0f32; w * h];
    for x in 0..w {
        prefix[0] = 0.0;
        for y in 0..h {
            prefix[y + 1] = prefix[y] + tmp[y * w + x];
        }
        for y in 0..h {
            let t = y.saturating_sub(radius);
            let b = (y + radius + 1).min(h);
            dst[y * w + x] = (prefix[b] - prefix[t]) / window;
        }
    }
    dst
}

fn pin_rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.clamp(0.0, w.min(h) * 0.5);
    if r <= 0.5 {
        cr.rectangle(x, y, w, h);
        return;
    }
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi * 0.5);
    cr.arc(x + r, y + h - r, r, pi * 0.5, pi);
    cr.arc(x + r, y + r, r, pi, pi * 1.5);
    cr.close_path();
}

impl NativeComponent for LinuxPinSurface {
    fn widget(&self) -> gtk::Widget {
        self.area.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match name {
            "slot" => {
                if let Some(s) = value.and_then(|v| v.as_u64()) {
                    {
                        let mut st = self.state.borrow_mut();
                        st.slot = s as usize;
                        st.slot_set = true;
                        if let Some(win) = st.win_weak.as_ref().and_then(|w| w.upgrade())
                            && win.title().as_deref() == Some("MSnip Pin")
                        {
                            PIN_GTK_WINDOWS.with(|reg| {
                                reg.borrow_mut().insert(st.slot, win.downgrade());
                            });
                        }
                    }
                    maybe_setup_pin_layer(&self.area, &self.state);
                    self.reload();
                }
            }
            "rev" => self.reload(),
            "editing" => self.reload(),
            "hovered" => {
                if let Some(h) = value.and_then(|v| v.as_bool())
                    && self.state.borrow().hovered != h
                {
                    self.state.borrow_mut().hovered = h;
                    self.area.queue_draw();
                }
            }
            "sizeRev" => {
                if let Some(obj) = value.and_then(|v| v.as_object()) {
                    let id = obj.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                    let size_rev = obj.get("sizeRev").and_then(|v| v.as_u64()).unwrap_or(0);
                    let w = obj.get("w").and_then(|v| v.as_f64()).unwrap_or(360.0) as f32;
                    let h = obj.get("h").and_then(|v| v.as_f64()).unwrap_or(260.0) as f32;
                    let key = (id, size_rev);
                    let should_apply = {
                        let mut st = self.state.borrow_mut();
                        if id > 0 && st.last_size_key != key {
                            st.last_size_key = key;
                            let target = (w.round() as i32, h.round() as i32);
                            st.pending_size = Some(target);
                            st.pending_target_size = Some(target);
                            st.size_ready = false;
                            true
                        } else {
                            false
                        }
                    };
                    if should_apply {
                        apply_pin_window_size(&self.area, &self.state, w, h);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Lightweight on-demand thumbnail surface for the 98pt Top Shelf (`"msnip.thumb"`).
pub struct LinuxThumbSurface {
    area: gtk::DrawingArea,
    cached_id: Rc<RefCell<String>>,
    surface: Rc<RefCell<Option<cairo::ImageSurface>>>,
}

impl LinuxThumbSurface {
    pub fn new(_ctx: ComponentContext) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        let cached_id = Rc::new(RefCell::new(String::new()));
        let surface: Rc<RefCell<Option<cairo::ImageSurface>>> = Rc::new(RefCell::new(None));

        {
            let surf_ref = Rc::clone(&surface);
            area.set_draw_func(move |_area, cr, width, height| {
                let Some(ref surf) = *surf_ref.borrow() else {
                    return;
                };
                let sw = surf.width().max(1) as f64;
                let sh = surf.height().max(1) as f64;
                let scale = (width as f64 / sw).min(height as f64 / sh);
                let dw = sw * scale;
                let dh = sh * scale;
                let dx = (width as f64 - dw) * 0.5;
                let dy = (height as f64 - dh) * 0.5;
                let _ = cr.save();
                cr.translate(dx, dy);
                cr.scale(scale, scale);
                let _ = cr.set_source_surface(surf, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
                let _ = cr.restore();
            });
        }

        Self {
            area,
            cached_id,
            surface,
        }
    }
}

impl NativeComponent for LinuxThumbSurface {
    fn widget(&self) -> gtk::Widget {
        self.area.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        if name == "entryId"
            && let Some(id) = value.and_then(|v| v.as_str())
            && *self.cached_id.borrow() != id
        {
            *self.cached_id.borrow_mut() = id.to_owned();
            let ring = CaptureHistoryRing::global();
            let loaded = ring
                .entries()
                .into_iter()
                .find(|e| e.id == id)
                .and_then(|e| ring.read_thumb_png(&e))
                .and_then(|bytes| msnip_render::decode_png_rgba_bytes(&bytes))
                .and_then(|img| rgba_image_to_cairo(&img));
            *self.surface.borrow_mut() = loaded;
            self.area.queue_draw();
        }
    }
}

fn rgba_image_to_cairo(img: &RgbaImage) -> Option<cairo::ImageSurface> {
    let w = img.width as i32;
    let h = img.height as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).ok()?;
    let stride = surf.stride() as usize;
    {
        let mut data = surf.data().ok()?;
        let row_bytes = img.width * 4;
        for y in 0..img.height {
            let srow = &img.rgba[y * row_bytes..(y + 1) * row_bytes];
            let drow = &mut data[y * stride..y * stride + row_bytes];
            for (s, d) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
                let a = s[3] as u32;
                d[0] = ((s[2] as u32 * a + 127) / 255) as u8;
                d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
                d[2] = ((s[0] as u32 * a + 127) / 255) as u8;
                d[3] = s[3];
            }
        }
    }
    Some(surf)
}

fn pin_image_widget_rect(area: &gtk::DrawingArea, state: &Rc<RefCell<PinSurfaceState>>) -> Option<(f64, f64, f64, f64)> {
    let st = state.borrow();
    let surf = st.cached_surface.as_ref()?;
    let sw = surf.width().max(1) as f64;
    let sh = surf.height().max(1) as f64;
    let (dw, dh) = msnip_ui::pin_pool::pin_rendered_image_size(
        sw as usize,
        sh as usize,
        st.image_scale,
        st.zoom,
    );
    let w = area.width() as f64;
    let h = area.height() as f64;
    Some(((w - dw) * 0.5, (h - dh) * 0.5, dw, dh))
}

fn pin_pixel_at_widget_point(
    area: &gtk::DrawingArea,
    state: &Rc<RefCell<PinSurfaceState>>,
) -> Option<(usize, usize, usize, usize, f64, f64, f64, f64)> {
    let (dx, dy, dw, dh) = pin_image_widget_rect(area, state)?;
    let (px, py) = state.borrow().pointer_widget?;
    if px < dx || py < dy || px >= dx + dw || py >= dy + dh {
        return None;
    }
    let (sw, sh) = {
        let st = state.borrow();
        let surf = st.cached_surface.as_ref()?;
        (surf.width().max(1) as usize, surf.height().max(1) as usize)
    };
    let ix = (((px - dx) / dw) * sw as f64).floor().clamp(0.0, (sw - 1) as f64) as usize;
    let iy = (((py - dy) / dh) * sh as f64).floor().clamp(0.0, (sh - 1) as f64) as usize;
    Some((ix, iy, sw, sh, dx, dy, dw, dh))
}

fn copy_pin_color_at_pointer(
    area: &gtk::DrawingArea,
    slot: usize,
    state: &Rc<RefCell<PinSurfaceState>>,
    ctx: &ComponentContext,
) {
    let Some((ix, iy, _sw, _sh, _, _, _, _)) = pin_pixel_at_widget_point(area, state) else {
        ctx.emit("toast", serde_json::json!({ "text": "将鼠标移到贴图图像区域内再按 C 取色" }));
        return;
    };
    let Some(item) = PinPoolStore::global().slot_item(slot) else {
        return;
    };
    let off = (iy * item.image.width + ix) * 4;
    if off + 3 >= item.image.rgba.len() {
        return;
    }
    let (r, g, b) = (item.image.rgba[off], item.image.rgba[off + 1], item.image.rgba[off + 2]);
    let fmt = msnip_platform::ConfigStore::global().snapshot().color_copy_format;
    let color_str = fmt.format(r as i32, g as i32, b as i32);
    match msnip_platform::write_text_clipboard(color_str.clone()) {
        Ok(()) => ctx.emit(
            "toast",
            serde_json::json!({ "text": format!("已复制贴图色值 {color_str}") }),
        ),
        Err(e) => ctx.emit("toast", serde_json::json!({ "text": format!("复制色值失败: {e}") })),
    }
}

fn replace_pin_image_from_clipboard(slot: usize, ctx: &ComponentContext) {
    let expected_id = PinPoolStore::global().slot_item(slot).map(|p| p.id);
    let Some(expected_id) = expected_id else { return };
    let ctx_cb = ctx.clone();
    msnip_platform::clipboard_read::read_clipboard_async(move |content| {
        use msnip_platform::clipboard_read::ClipboardContent as CC;
        let loaded = match content {
            CC::ImageBytes(bytes) => msnip_render::decode_image_bytes_rgba(&bytes),
            CC::ImageFiles(paths) => paths
                .first()
                .and_then(|p| msnip_render::decode_image_file_rgba(p)),
            _ => None,
        };
        match loaded {
            Some(img) => {
                PinPoolStore::global().replace_slot_image(slot, img, expected_id);
                ctx_cb.emit("sync", serde_json::json!({}));
                ctx_cb.emit("toast", serde_json::json!({ "text": "已用剪贴板图片替换贴图" }));
            }
            None => {
                ctx_cb.emit("toast", serde_json::json!({ "text": "剪贴板中没有可替换的图片" }));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_pin_loupe(
    cr: &cairo::Context,
    surf: &mut cairo::ImageSurface,
    sw: f64,
    sh: f64,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
    px: f64,
    py: f64,
    w: f64,
    h: f64,
) {
    if px < dx || py < dy || px >= dx + dw || py >= dy + dh || sw <= 0.0 || sh <= 0.0 {
        return;
    }
    let stride = surf.stride() as usize;
    let Ok(data) = surf.data() else { return };
    let cx_px = ((px - dx) / dw * sw).floor().clamp(0.0, sw - 1.0) as i32;
    let cy_px = ((py - dy) / dh * sh).floor().clamp(0.0, sh - 1.0) as i32;

    let cell = 10.0_f64;
    let n = 11_i32;
    let grid_w = cell * n as f64;
    let box_w = grid_w + 8.0;
    let box_h = grid_w + 30.0;
    let bx = if px + 24.0 + box_w <= w - 6.0 {
        px + 24.0
    } else {
        (px - 24.0 - box_w).max(6.0)
    };
    let by = if py + 24.0 + box_h <= h - 6.0 {
        py + 24.0
    } else {
        (py - 24.0 - box_h).max(6.0)
    };

    let _ = cr.save();
    pin_rounded_rect(cr, bx, by, box_w, box_h, 6.0);
    cr.set_source_rgba(0.11, 0.12, 0.15, 0.96);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.25);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let gx = bx + 4.0;
    let gy = by + 4.0;
    let sample = |ox: i32, oy: i32| -> (u8, u8, u8) {
        let x = (cx_px + ox).clamp(0, sw as i32 - 1) as usize;
        let y = (cy_px + oy).clamp(0, sh as i32 - 1) as usize;
        let off = y * stride + x * 4;
        if off + 3 >= data.len() {
            return (0, 0, 0);
        }
        // Cairo ARGB32 premultiplied -> BGRA bytes on little-endian.
        let (b, g, r, a) = (data[off], data[off + 1], data[off + 2], data[off + 3]);
        if a == 0 {
            return (0, 0, 0);
        }
        if a < 255 {
            let af = a as f32 / 255.0;
            (
                ((r as f32 / af).round() as u8).min(255),
                ((g as f32 / af).round() as u8).min(255),
                ((b as f32 / af).round() as u8).min(255),
            )
        } else {
            (r, g, b)
        }
    };

    for dy_i in 0..n {
        for dx_i in 0..n {
            let (r, g, b) = sample(dx_i - n / 2, dy_i - n / 2);
            cr.set_source_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
            cr.rectangle(gx + dx_i as f64 * cell, gy + dy_i as f64 * cell, cell, cell);
            let _ = cr.fill();
        }
    }
    cr.set_source_rgba(0.31, 0.56, 1.0, 1.0);
    cr.set_line_width(1.5);
    cr.rectangle(gx + (n / 2) as f64 * cell, gy + (n / 2) as f64 * cell, cell, cell);
    let _ = cr.stroke();

    let (r, g, b) = sample(0, 0);
    let fmt = msnip_platform::ConfigStore::global().snapshot().color_copy_format;
    let color_str = fmt.format(r as i32, g as i32, b as i32);
    cr.set_source_rgba(0.92, 0.94, 0.98, 1.0);
    cr.set_font_size(10.0);
    cr.move_to(bx + 6.0, gy + grid_w + 18.0);
    let _ = cr.show_text(&format!("{color_str} · C复制"));
    let _ = cr.restore();
}

fn show_pin_context_menu(
    area: &gtk::DrawingArea,
    slot: usize,
    x: f64,
    y: f64,
    state: &Rc<RefCell<PinSurfaceState>>,
    ctx: &ComponentContext,
) {
    let pop = gtk::Popover::new();
    pop.set_autohide(true);
    pop.set_parent(area);
    pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    pop.connect_closed(|p| p.unparent());

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    macro_rules! add_btn {
        ($label:expr, $action:expr) => {{
            let btn = gtk::Button::with_label($label);
            btn.set_has_frame(false);
            btn.set_halign(gtk::Align::Start);
            let pop_weak = pop.downgrade();
            let action = $action;
            btn.connect_clicked(move |_| {
                action();
                if let Some(p) = pop_weak.upgrade() {
                    p.popdown();
                }
            });
            vbox.append(&btn);
        }};
    }

    if PinEditStore::global().is_editing_slot(slot) {
        let ctx_c = ctx.clone();
        add_btn!("完成标注并退出编辑", move || {
            let _ = PinEditStore::global().commit();
            ctx_c.emit("sync", serde_json::json!({}));
        });
    } else {
        let ctx_c = ctx.clone();
        add_btn!("编辑标注 (Space)", move || {
            ctx_c.emit("startEdit", serde_json::json!({}));
        });
    }
    {
        let ctx_c = ctx.clone();
        add_btn!("复制图片 (Ctrl+C)", move || {
            if let Ok(m) = PinPoolStore::global().copy_slot(slot) {
                ctx_c.emit("toast", serde_json::json!({ "text": m }));
            }
        });
    }
    {
        let ctx_c = ctx.clone();
        let state_c = Rc::clone(state);
        let area_weak = area.downgrade();
        add_btn!("重置为 100% 大小与不透明度", move || {
            PinPoolStore::global().reset_size_and_opacity(slot);
            if let Some(a) = area_weak.upgrade() {
                let s = PinPoolStore::global().slot_summary(slot);
                apply_pin_window_size(&a, &state_c, s.width_pt, s.height_pt);
                a.queue_draw();
            }
            ctx_c.emit("sync", serde_json::json!({}));
        });
    }
    {
        let ctx_c = ctx.clone();
        add_btn!("切换鼠标穿透", move || {
            PinPoolStore::global().toggle_ghost(slot);
            ctx_c.emit("sync", serde_json::json!({}));
        });
    }

    vbox.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let pool = PinPoolStore::global();
    let active_g = pool.active_group_name();
    let title_lbl = gtk::Label::new(Some(&format!("当前分组：{active_g}")));
    title_lbl.set_halign(gtk::Align::Start);
    title_lbl.set_margin_top(2);
    title_lbl.set_margin_bottom(2);
    vbox.append(&title_lbl);
    for g in pool.groups() {
        if g == active_g {
            continue;
        }
        let ctx_c = ctx.clone();
        let g_name = g.clone();
        add_btn!(&format!("切换分组到「{g}」"), move || {
            pool.switch_group_to(&g_name);
            ctx_c.emit("sync", serde_json::json!({}));
        });
    }
    for g in pool.groups() {
        let pin_group = pool.slot_item(slot).map(|p| p.group).unwrap_or_default();
        if g != pin_group {
            let ctx_c = ctx.clone();
            let g_name = g.clone();
            add_btn!(&format!("将贴图移入分组「{g}」"), move || {
                PinPoolStore::global().assign_slot_group(slot, &g_name);
                ctx_c.emit("sync", serde_json::json!({}));
                ctx_c.emit("toast", serde_json::json!({ "text": format!("已移入分组「{g_name}」") }));
            });
        }
    }
    {
        let ctx_c = ctx.clone();
        add_btn!("新建分组并切换", move || {
            let (_, msg) = PinPoolStore::global().create_group(None);
            ctx_c.emit("sync", serde_json::json!({}));
            ctx_c.emit("toast", serde_json::json!({ "text": msg }));
        });
    }

    vbox.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    {
        let ctx_c = ctx.clone();
        add_btn!("关闭贴图（可恢复，Esc）", move || {
            ctx_c.emit("close", serde_json::json!({}));
        });
    }
    {
        let ctx_c = ctx.clone();
        add_btn!("销毁贴图（不可恢复，Shift+Esc）", move || {
            PinPoolStore::global().destroy_slot(slot);
            ctx_c.emit("close", serde_json::json!({}));
        });
    }

    pop.set_child(Some(&vbox));
    pop.popup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_surface_is_soft_outside_only_and_fast() {
        let start = std::time::Instant::now();
        let mut surf = build_pin_glow_surface(
            428, 228, 14.0, 14.0, 400.0, 200.0, 6.0, 0.45, false, true, 2.0,
        )
        .expect("glow surface");
        let elapsed = start.elapsed();
        // Unoptimized debug builds on shared CI runners exceed this budget easily.
        if !cfg!(debug_assertions) {
            assert!(
                elapsed.as_millis() < 120,
                "glow built too slowly: {elapsed:?}"
            );
        }
        assert!(surf.width() <= 214 && surf.height() <= 114);
        let stride = surf.stride() as usize;
        let data = surf.data().expect("surface data");
        let center_alpha = data[55 * stride + 100 * 4 + 3];
        let halo_alpha = data[5 * stride + 100 * 4 + 3];
        drop(data);
        // Centre of the pin is clipped out: glow must not tint the image.
        assert_eq!(center_alpha, 0);
        // Just outside the top edge there is blue halo.
        assert!(halo_alpha > 0);
    }
}
