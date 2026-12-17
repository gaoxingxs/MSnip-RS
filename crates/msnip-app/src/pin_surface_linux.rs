//! Linux GTK 4 `NativeComponent`s for Desktop Pin (`"msnip.pin"`) and Top Shelf
//! thumbnail (`"msnip.thumb"`), rendering directly from RGBA buffers onto Cairo
//! with scroll zoom, `Ctrl+Scroll` opacity, `R` rotate, `H` flip, and `Esc` close.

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

        let state = Rc::new(RefCell::new(PinSurfaceState {
            slot: 0,
            cached_rev: 0,
            cached_surface: None,
            opacity: 1.0,
            glow: 0.45,
        }));

        // Scroll zoom (+ Ctrl+Scroll opacity)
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

        // Draw rounded pin image with luminous border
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

                let _ = cr.save();
                cr.rectangle(dx, dy, dw, dh);
                cr.clip();
                cr.translate(dx, dy);
                cr.scale(scale, scale);
                let _ = cr.set_source_surface(surf, 0.0, 0.0);
                let _ = cr.paint_with_alpha(st.opacity);
                let _ = cr.restore();

                // Soft luminous rim
                let rim_alpha = 0.24 + 0.42 * st.glow;
                cr.set_source_rgba(1.0, 1.0, 1.0, rim_alpha);
                cr.set_line_width(1.2);
                cr.rectangle(dx + 0.6, dy + 0.6, (dw - 1.2).max(1.0), (dh - 1.2).max(1.0));
                let _ = cr.stroke();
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
