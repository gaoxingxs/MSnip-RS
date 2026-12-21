//! Linux GTK 4 `NativeComponent`s for Desktop Pin (`"msnip.pin"`) and Top Shelf
//! thumbnail (`"msnip.thumb"`), rendering directly from RGBA buffers onto Cairo
//! with drag-anywhere window move, live scroll-wheel window resize zoom,
//! `Ctrl+Scroll` opacity, double-click close, `R` rotate, `H` flip, and `Esc` close.

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::rc::Rc;

use msnip_platform::CaptureHistoryRing;
use msnip_render::RgbaImage;
use msnip_ui::PinPoolStore;
use nsh_core::JsonValue;
use nsh_platform_linux::{
    ComponentContext, NativeComponent,
    gtk4::{self as gtk, cairo, gdk, glib, prelude::*},
};

struct PinSurfaceState {
    slot: usize,
    cached_rev: u64,
    last_size_key: (u64, u64),
    pending_size: Option<(i32, i32)>,
    cached_surface: Option<cairo::ImageSurface>,
    opacity: f64,
    glow: f64,
}

pub struct LinuxPinSurface {
    area: gtk::DrawingArea,
    state: Rc<RefCell<PinSurfaceState>>,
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
            cached_rev: 0,
            last_size_key: (0, 0),
            pending_size: None,
            cached_surface: None,
            opacity: 1.0,
            glow: 0.45,
        }));

        // Ensure enclosing pin window is frameless, resizable, and sized to its image immediately
        {
            let state = Rc::clone(&state);
            area.connect_root_notify(move |w| {
                if let Some(root) = w.root()
                    && let Ok(win) = root.downcast::<gtk::Window>()
                {
                    win.set_decorated(false);
                    win.set_resizable(true);
                    if let Some((pw, ph)) = state.borrow().pending_size {
                        win.set_default_size(pw.max(120), ph.max(80));
                    }
                }
            });
        }

        // Track manual edge/corner resizing so zoom % badge stays accurate
        {
            let state = Rc::clone(&state);
            area.connect_resize(move |_w, width, height| {
                if width > 0 && height > 0 {
                    let slot = state.borrow().slot;
                    PinPoolStore::global().sync_zoom_from_window(slot, width as f64, height as f64);
                }
            });
        }

        // Single-click focus + double-click close (ignoring hover action bar buttons)
        let click = gtk::GestureClick::new();
        click.set_button(1);
        {
            let state = Rc::clone(&state);
            let ctx_c = ctx.clone();
            let area_weak = area.downgrade();
            click.connect_pressed(move |gesture, n_press, _x, _y| {
                let slot = state.borrow().slot;
                if PinPoolStore::global().is_bar_hovered(slot) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                let Some(area) = area_weak.upgrade() else { return };
                area.grab_focus();
                if n_press == 2 {
                    ctx_c.emit("close", serde_json::json!({}));
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                }
            });
        }
        area.add_controller(click);

        // Drag-anywhere window move (only activates after 4px movement, never blocks double-click or resize borders)
        let drag = gtk::GestureDrag::new();
        drag.set_button(1);
        let move_started = Rc::new(std::cell::Cell::new(false));
        let move_start_pt = Rc::new(std::cell::Cell::new((0.0f64, 0.0f64)));
        {
            let state = Rc::clone(&state);
            let move_started = Rc::clone(&move_started);
            let move_start_pt = Rc::clone(&move_start_pt);
            let area_weak = area.downgrade();
            drag.connect_drag_begin(move |gesture, x, y| {
                move_started.set(false);
                move_start_pt.set((x, y));
                let slot = state.borrow().slot;
                let Some(area) = area_weak.upgrade() else { return };
                let w = area.width() as f64;
                let h = area.height() as f64;
                let near_edge = x < 8.0 || y < 8.0 || x > (w - 8.0) || y > (h - 8.0);
                if PinPoolStore::global().is_bar_hovered(slot) || near_edge {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                }
            });
        }
        {
            let move_started = Rc::clone(&move_started);
            let move_start_pt = Rc::clone(&move_start_pt);
            let area_weak = area.downgrade();
            drag.connect_drag_update(move |gesture, ox, oy| {
                if move_started.get() || ox.hypot(oy) < 4.0 {
                    return;
                }
                move_started.set(true);
                let (sx, sy) = move_start_pt.get();
                if let Some(area) = area_weak.upgrade()
                    && let Some(event) = gesture.current_event()
                    && let Some(device) = event.device()
                    && let Some(native) = area.native()
                    && let Some(surface) = native.surface()
                    && let Ok(toplevel) = surface.downcast::<gdk::Toplevel>()
                    && let Some(pt) = area.compute_point(
                        &native,
                        &gtk::graphene::Point::new(sx as f32, sy as f32),
                    )
                {
                    let ts = event.time();
                    toplevel.begin_move(&device, 1, pt.x() as f64, pt.y() as f64, ts);
                }
            });
        }
        area.add_controller(drag);

        // Scroll zoom (immediately resizes pin window!) + Ctrl+Scroll opacity
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        {
            let state = Rc::clone(&state);
            let ctx_s = ctx.clone();
            let area_weak = area.downgrade();
            scroll.connect_scroll(move |ctrl, _dx, dy| {
                let slot = state.borrow().slot;
                let mods = ctrl.current_event_state();
                if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                    let delta = if dy < 0.0 { 0.08 } else { -0.08 };
                    PinPoolStore::global().adjust_opacity(slot, delta);
                } else {
                    let delta = if dy < 0.0 { 0.12 } else { -0.12 };
                    PinPoolStore::global().adjust_zoom(slot, delta);
                    if let Some(area) = area_weak.upgrade() {
                        let summary = PinPoolStore::global().slot_summary(slot);
                        if summary.open {
                            apply_pin_window_size(&area, summary.width_pt, summary.height_pt);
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

        // Pin keyboard shortcuts: Esc close, R rotate, H flip, Ctrl+C copy, 0 reset zoom
        let key_ctrl = gtk::EventControllerKey::new();
        {
            let state = Rc::clone(&state);
            let ctx_k = ctx.clone();
            let area_weak = area.downgrade();
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                let slot = state.borrow().slot;
                let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                if key == gdk::Key::Escape {
                    ctx_k.emit("close", serde_json::json!({}));
                    return glib::Propagation::Stop;
                }
                if let Some(ch) = key.to_unicode().map(|c| c.to_ascii_lowercase()) {
                    if ctrl && ch == 'c' {
                        match PinPoolStore::global().copy_slot(slot) {
                            Ok(m) => ctx_k.emit("toast", serde_json::json!({ "text": m })),
                            Err(e) => ctx_k.emit("toast", serde_json::json!({ "text": e })),
                        }
                        return glib::Propagation::Stop;
                    }
                    match ch {
                        'r' => {
                            PinPoolStore::global().rotate_cw90(slot);
                            if let Some(area) = area_weak.upgrade() {
                                let s = PinPoolStore::global().slot_summary(slot);
                                apply_pin_window_size(&area, s.width_pt, s.height_pt);
                            }
                            ctx_k.emit("sync", serde_json::json!({}));
                            return glib::Propagation::Stop;
                        }
                        'h' => {
                            PinPoolStore::global().flip_horizontal(slot);
                            ctx_k.emit("sync", serde_json::json!({}));
                            return glib::Propagation::Stop;
                        }
                        '0' => {
                            PinPoolStore::global().reset_zoom(slot);
                            if let Some(area) = area_weak.upgrade() {
                                let s = PinPoolStore::global().slot_summary(slot);
                                apply_pin_window_size(&area, s.width_pt, s.height_pt);
                            }
                            ctx_k.emit("sync", serde_json::json!({}));
                            return glib::Propagation::Stop;
                        }
                        _ => {}
                    }
                }
                glib::Propagation::Proceed
            });
        }
        area.add_controller(key_ctrl);

        // Draw crisp rounded pin image with luminous border
        {
            let state = Rc::clone(&state);
            area.set_draw_func(move |_area, cr, width, height| {
                let w = width as f64;
                let h = height as f64;
                let st = state.borrow();
                let Some(ref surf) = st.cached_surface else {
                    return;
                };
                let sw = surf.width().max(1) as f64;
                let sh = surf.height().max(1) as f64;
                let scale = (w / sw).min(h / sh);
                let dw = sw * scale;
                let dh = sh * scale;
                let dx = (w - dw) * 0.5;
                let dy = (h - dh) * 0.5;
                let radius = 6.0_f64.min(dw.min(dh) * 0.15);

                let _ = cr.save();
                pin_rounded_rect(cr, dx, dy, dw, dh, radius);
                cr.clip();
                cr.translate(dx, dy);
                cr.scale(scale, scale);
                let _ = cr.set_source_surface(surf, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint_with_alpha(st.opacity);
                let _ = cr.restore();

                // Soft luminous rim
                let rim_alpha = 0.28 + 0.44 * st.glow;
                let _ = cr.save();
                pin_rounded_rect(cr, dx + 0.6, dy + 0.6, (dw - 1.2).max(1.0), (dh - 1.2).max(1.0), (radius - 0.6).max(0.0));
                cr.set_source_rgba(1.0, 1.0, 1.0, rim_alpha);
                cr.set_line_width(1.2);
                let _ = cr.stroke();
                let _ = cr.restore();
            });
        }

        Self { area, state }
    }

    fn reload(&self) {
        let mut st = self.state.borrow_mut();
        if let Some(item) = PinPoolStore::global().slot_item(st.slot) {
            st.opacity = item.opacity;
            st.glow = item.glow_strength;
            if item.revision != st.cached_rev || st.cached_surface.is_none() {
                st.cached_rev = item.revision;
                st.cached_surface = rgba_image_to_cairo(&item.image);
            }
        } else {
            st.cached_surface = None;
            st.cached_rev = 0;
        }
        self.area.queue_draw();
    }
}

fn apply_pin_window_size(area: &gtk::DrawingArea, width_pt: f32, height_pt: f32) {
    let w = (width_pt.round() as i32).max(120);
    let h = (height_pt.round() as i32).max(80);
    if let Some(root) = area.root()
        && let Ok(win) = root.downcast::<gtk::Window>()
    {
        win.set_resizable(true);
        win.set_default_size(w, h);
    }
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
                    self.state.borrow_mut().slot = s as usize;
                    self.reload();
                }
            }
            "rev" => self.reload(),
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
                            st.pending_size = Some((w.round() as i32, h.round() as i32));
                            true
                        } else {
                            false
                        }
                    };
                    if should_apply {
                        apply_pin_window_size(&self.area, w, h);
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
