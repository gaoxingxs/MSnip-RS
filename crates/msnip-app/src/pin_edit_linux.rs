//! Interactive annotation editing inside a floating Desktop Pin window.
//!
//! Draws live WYSIWYG annotations from `PinEditStore`'s independent
//! `CaptureSessionStore` over the unchanged pin image box and handles tool
//! drawing, direct-grab move, handle resize, eraser, text placement, eyedropper,
//! and keyboard shortcuts (Esc progressive/cancel, Enter apply, arrows nudge,
//! Ctrl+Z/Y/C/D, `[`/`]` stroke, and screenshot tool hotkeys).

#![cfg(target_os = "linux")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use msnip_core::theme::{GeekPalette, SurfaceStyle};
use msnip_core::{
    Annotation, AnnotationHandle, CanvasAction, Point, Rect, RgbSampler, Rgba, ToolKind,
};
use msnip_ui::capture_session::CaptureSessionStore;
use msnip_ui::{PinEditStore, PinPoolStore};
use nsh_platform_linux::{
    ComponentContext,
    gtk4::{self as gtk, cairo, gdk, glib, prelude::*},
};
use tiny_skia::Pixmap;

use crate::pin_surface_linux::PinSurfaceState;
use crate::surface_actions::update_draft_on;

#[derive(Clone)]
enum EditDrag {
    None,
    Draw {
        tool: ToolKind,
        start: Point,
        points: Vec<Point>,
    },
    Move {
        index: usize,
        last: Point,
        moved: bool,
    },
    Resize {
        index: usize,
        handle: AnnotationHandle,
        initial: Box<Annotation>,
    },
    Erase {
        last: Point,
        changed: bool,
    },
}

#[derive(Default)]
pub struct PinEditOverlayCache {
    key: Option<(u64, u32, u32)>,
    surface: Option<cairo::ImageSurface>,
}

impl PinEditOverlayCache {
    pub fn clear(&mut self) {
        self.key = None;
        self.surface = None;
    }
}

#[inline]
fn set_source_token(cr: &cairo::Context, c: msnip_core::Rgba) {
    let [r, g, b, a] = c.to_rgba_f32();
    cr.set_source_rgba(r as f64, g as f64, b as f64, a as f64);
}

fn image_layout(slot: usize, area_w: f64, area_h: f64) -> Option<(f64, f64, f64, f64, f64, f64)> {
    let item = PinPoolStore::global().slot_item(slot)?;
    let (dw, dh) = msnip_ui::pin_pool::pin_rendered_image_size(
        item.image.width,
        item.image.height,
        item.image.scale_factor,
        item.zoom,
    );
    let base_w = (item.image.width as f64 / item.image.scale_factor.max(1.0)).max(1.0);
    let base_h = (item.image.height as f64 / item.image.scale_factor.max(1.0)).max(1.0);
    Some((
        (area_w - dw) * 0.5,
        (area_h - dh) * 0.5,
        dw,
        dh,
        base_w,
        base_h,
    ))
}

fn widget_to_image_pt(slot: usize, x: f64, y: f64, area_w: f64, area_h: f64) -> Point {
    let Some((dx, dy, dw, dh, bw, bh)) = image_layout(slot, area_w, area_h) else {
        return Point::new(0.0, 0.0);
    };
    Point::new(
        ((x - dx) / (dw / bw).max(1e-6)).clamp(0.0, bw),
        ((y - dy) / (dh / bh).max(1e-6)).clamp(0.0, bh),
    )
}

/// Draws live annotations at the base image's content placement `(dx, dy, dw, dh)`
/// while clipping every overlay element to the visible image box `clip`
/// `(cx, cy, cw, ch)` (matching the base image's `gdx/gdy/gdw/gdh` clip).
#[allow(clippy::too_many_arguments)]
pub fn draw_edit_overlay(
    cr: &cairo::Context,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
    clip: (f64, f64, f64, f64),
    radius: f64,
    cache: &mut PinEditOverlayCache,
) {
    let (cx, cy, cw, ch) = clip;
    let store = PinEditStore::global();
    let pal = GeekPalette::resolve(true, SurfaceStyle::Classic);

    let (origin_x, origin_y, vis_w, vis_h, pw, ph, render_scale, has_content, sel_info, visual_seq) =
        store.session.read(|s| {
            let vis = s.selection.unwrap_or(Rect::new(
                0.0,
                0.0,
                s.desktop.logical_width,
                s.desktop.logical_height,
            ));
            let native_scale = s.desktop.max_scale().max(1.0);
            let pw = (dw * native_scale).round().clamp(1.0, 8192.0) as u32;
            let render_scale = (pw as f64 / vis.width.max(1.0)).max(0.05);
            let ph = (vis.height * render_scale).round().clamp(1.0, 8192.0) as u32;
            let sel = s.selected_annotation.and_then(|i| {
                s.doc
                    .objects()
                    .get(i)
                    .map(|a| (a.selection_outline_rect(), a.editable_handles()))
            });
            (
                vis.x,
                vis.y,
                vis.width,
                vis.height,
                pw,
                ph,
                render_scale,
                !s.doc.is_empty() || s.draft.is_some(),
                sel,
                s.visual_seq,
            )
        });

    if has_content {
        let key = (visual_seq, pw, ph);
        if (cache.key != Some(key) || cache.surface.is_none())
            && let Some(mut pm) = Pixmap::new(pw, ph)
        {
            store.session.read(|s| {
                let sampler = s.desktop.sampler(render_scale);
                msnip_render::draw_annotations(
                    &mut pm.as_mut(),
                    s.doc.objects(),
                    s.draft.as_ref(),
                    None,
                    Some(&sampler),
                    Point::new(origin_x, origin_y),
                    render_scale,
                );
            });
            if let Ok(mut surf) =
                cairo::ImageSurface::create(cairo::Format::ARgb32, pw as i32, ph as i32)
            {
                let stride = surf.stride() as usize;
                if let Ok(mut data) = surf.data() {
                    let src = pm.data();
                    let row_bytes = pw as usize * 4;
                    for y in 0..ph as usize {
                        let srow = &src[y * row_bytes..(y + 1) * row_bytes];
                        let drow = &mut data[y * stride..y * stride + row_bytes];
                        for (s, d) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = s[3];
                        }
                    }
                }
                cache.key = Some(key);
                cache.surface = Some(surf);
            }
        }
        if let Some(ref surf) = cache.surface {
            let _ = cr.save();
            pin_round_rect(cr, cx, cy, cw, ch, radius);
            cr.clip();
            cr.translate(dx, dy);
            cr.scale(dw / pw as f64, dh / ph as f64);
            let _ = cr.set_source_surface(surf, 0.0, 0.0);
            cr.source().set_filter(cairo::Filter::Good);
            let _ = cr.paint();
            let _ = cr.restore();
        }
    }

    let _ = cr.save();
    pin_round_rect(cr, cx, cy, cw, ch, radius);
    cr.clip();

    // Selected annotation outline + secondary edit handles (clipped to visible box).
    if let Some((outline, handles)) = sel_info {
        let sx = dw / vis_w.max(1.0);
        let sy = dh / vis_h.max(1.0);
        if let Some(r) = outline {
            let _ = cr.save();
            cr.set_dash(&[4.0, 3.0], 0.0);
            set_source_token(cr, pal.selection_dash);
            cr.set_line_width(1.2);
            cr.rectangle(dx + r.x * sx, dy + r.y * sy, r.width * sx, r.height * sy);
            let _ = cr.stroke();
            let _ = cr.restore();
        }
        for hp in handles {
            let px = dx + hp.point.x * sx;
            let py = dy + hp.point.y * sy;
            set_source_token(cr, pal.handle_fill);
            cr.arc(px, py, 4.5, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            set_source_token(cr, pal.selection_dash);
            cr.set_line_width(1.5);
            cr.arc(px, py, 4.5, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
    }

    let _ = cr.restore();

    // Active edit frame border around the visible pin image box.
    let _ = cr.save();
    pin_round_rect(cr, cx, cy, cw, ch, radius);
    set_source_token(cr, pal.selection_border);
    cr.set_line_width(1.6);
    let _ = cr.stroke();
    let _ = cr.restore();
}

fn pin_round_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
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

pub fn edit_cursor_name() -> &'static str {
    let s = PinEditStore::global()
        .session
        .read(|s| (s.eyedropper_active, s.active_tool));
    if s.0 {
        return "crosshair";
    }
    match s.1 {
        Some(ToolKind::Text) => "text",
        Some(_) => "crosshair",
        None => "default",
    }
}

/// Starts a frame-clock tick callback ONLY while this slot is being edited.
/// The callback returns `ControlFlow::Break` as soon as edit mode ends so idle
/// pins never keep a 60Hz clock or take pool/session locks every frame.
pub fn ensure_edit_tick(
    area: &gtk::DrawingArea,
    state: &Rc<RefCell<PinSurfaceState>>,
    running: &Rc<Cell<bool>>,
) {
    if running.get() {
        return;
    }
    let slot = state.borrow().slot;
    if !PinEditStore::global().is_editing_slot(slot) {
        return;
    }
    running.set(true);
    let state = Rc::clone(state);
    let running = Rc::clone(running);
    let last_seq: Rc<Cell<u64>> = Rc::new(Cell::new(0));
    area.add_tick_callback(move |widget, _clock| {
        if !PinEditStore::global().is_editing_slot(state.borrow().slot) {
            running.set(false);
            return glib::ControlFlow::Break;
        }
        let seq = PinEditStore::global().session.read(|s| s.visual_seq);
        if last_seq.get() != seq {
            last_seq.set(seq);
            widget.queue_draw();
        }
        glib::ControlFlow::Continue
    });
}

/// Installs drag-to-annotate and window-level keyboard shortcuts for
/// annotation edit mode on this pin's DrawingArea.
pub fn install(
    area: &gtk::DrawingArea,
    state: &Rc<RefCell<PinSurfaceState>>,
    ctx: &ComponentContext,
) {
    let edit_drag: Rc<RefCell<EditDrag>> = Rc::new(RefCell::new(EditDrag::None));
    let last_click: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));

    // Window-level keyboard controller so shortcuts still work after clicking
    // toolbar buttons, while inline Text input keeps normal typing focus.
    {
        let state = Rc::clone(state);
        let bound_wins: Rc<RefCell<Vec<glib::WeakRef<gtk::Window>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let area_weak = area.downgrade();
        let ctx_w = ctx.clone();
        area.connect_root_notify(move |_| {
            let Some(root) = area_weak.upgrade().and_then(|a| a.root()) else {
                return;
            };
            let Ok(win) = root.downcast::<gtk::Window>() else {
                return;
            };
            {
                let wins = bound_wins.borrow();
                if wins.iter().any(|w| w.upgrade().is_some_and(|x| x == win)) {
                    return;
                }
            }
            bound_wins.borrow_mut().push(win.downgrade());
            let key_ctrl = gtk::EventControllerKey::new();
            let state_k = Rc::clone(&state);
            let area_k = area_weak.clone();
            let ctx_k = ctx_w.clone();
            let win_weak = win.downgrade();
            key_ctrl.connect_key_pressed(move |_, key, _, mods| {
                let Some(area) = area_k.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let slot = state_k.borrow().slot;
                if !PinEditStore::global().is_editing_slot(slot) {
                    // Window-level Esc close works regardless of which widget holds
                    // focus (e.g. after clicking the top hover action pill buttons),
                    // since DrawingArea's own key controller would not see it there.
                    if key == gdk::Key::Escape {
                        ctx_k.emit("close", serde_json::json!({}));
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }
                let win_ref = win_weak.upgrade();
                let focus_editable = win_ref
                    .as_ref()
                    .and_then(gtk::prelude::GtkWindowExt::focus)
                    .is_some_and(|f| f.is::<gtk::Editable>());
                if focus_editable {
                    if key == gdk::Key::Escape {
                        area.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
                        area.grab_focus();
                        return glib::Propagation::Stop;
                    }
                    return glib::Propagation::Proceed;
                }
                handle_edit_key(key, mods, &area, &ctx_k)
            });
            win.add_controller(key_ctrl);
        });
    }

    let drag = gtk::GestureDrag::new();
    drag.set_button(1);
    {
        let state = Rc::clone(state);
        let edit_drag = Rc::clone(&edit_drag);
        let last_click = Rc::clone(&last_click);
        let area_weak = area.downgrade();
        let ctx_b = ctx.clone();
        drag.connect_drag_begin(move |gesture, x, y| {
            let slot = state.borrow().slot;
            if !PinEditStore::global().is_editing_slot(slot) {
                gesture.set_state(gtk::EventSequenceState::Denied);
                return;
            }
            let Some(area) = area_weak.upgrade() else {
                return;
            };
            area.grab_focus();
            *edit_drag.borrow_mut() = EditDrag::None;
            let (w, h) = (area.width().max(1) as f64, area.height().max(1) as f64);
            let pt = widget_to_image_pt(slot, x, y, w, h);
            let mods = gesture.current_event_state();
            let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
            let store = &PinEditStore::global().session;

            if store.read(|s| s.eyedropper_active) {
                let (r, g, b) = store.read(|s| {
                    let cs = s.sampler_scale;
                    s.sampler
                        .sample_rgb((pt.x * cs).round() as i32, (pt.y * cs).round() as i32)
                });
                store.set_custom_color(Rgba::new(r as u8, g as u8, b as u8, 255));
                ctx_b.emit("sync", serde_json::json!({}));
                area.queue_draw();
                return;
            }

            let now = Instant::now();
            let is_double = last_click
                .borrow()
                .is_some_and(|prev| now.duration_since(prev).as_millis() < 400);
            *last_click.borrow_mut() = Some(now);

            let active_tool = store.read(|s| s.active_tool);
            let hit_text_idx = store.read(|s| {
                (0..s.doc.len()).rev().find(|&i| {
                    s.doc.objects().get(i).is_some_and(|a| {
                        matches!(a.payload, msnip_core::AnnotationPayload::Text { .. })
                            && a.hit_test(pt, 4.0)
                    })
                })
            });
            if let Some(tidx) = hit_text_idx
                && is_double
                && (active_tool.is_none() || active_tool == Some(ToolKind::Text))
            {
                *last_click.borrow_mut() = None;
                store.edit_text_annotation(tidx, true);
                ctx_b.emit("sync", serde_json::json!({}));
                area.queue_draw();
                return;
            }

            // Secondary edit handles on the currently selected annotation.
            let selected_ann = store.read(|s| s.selected_annotation);
            if let Some(sel_idx) = selected_ann {
                let hit_handle = store.read(|s| {
                    s.doc
                        .objects()
                        .get(sel_idx)
                        .and_then(|a| a.hit_editable_handle(pt, 10.0).map(|h| (h, (**a).clone())))
                });
                if let Some((handle, initial)) = hit_handle {
                    store.write_silent(|s| s.doc.begin_transaction());
                    *edit_drag.borrow_mut() = EditDrag::Resize {
                        index: sel_idx,
                        handle,
                        initial: Box::new(initial),
                    };
                    area.queue_draw();
                    return;
                }
            }

            // Direct grab of existing annotation.
            let hit_ann = store.read(|s| {
                s.doc
                    .hit_move_index(pt, s.selected_annotation, s.active_tool, ctrl, 8.0)
            });
            if let Some(idx) = hit_ann {
                store.write(|s| {
                    s.selected_annotation = Some(idx);
                    s.doc.begin_transaction();
                });
                *edit_drag.borrow_mut() = EditDrag::Move {
                    index: idx,
                    last: pt,
                    moved: false,
                };
                ctx_b.emit("sync", serde_json::json!({}));
                area.queue_draw();
                return;
            }

            if let Some(tool) = active_tool {
                store.write_silent(|s| s.selected_annotation = None);
                if tool == ToolKind::Eraser {
                    let changed = store.write(|s| {
                        s.doc.begin_transaction();
                        let r = s.style.eraser_radius();
                        s.doc.erase_along_segment(pt, pt, r)
                    });
                    *edit_drag.borrow_mut() = EditDrag::Erase { last: pt, changed };
                } else if tool == ToolKind::Text {
                    store.place_text_at(pt);
                    ctx_b.emit("sync", serde_json::json!({}));
                } else {
                    *edit_drag.borrow_mut() = EditDrag::Draw {
                        tool,
                        start: pt,
                        points: vec![pt],
                    };
                    update_draft_on(store, tool, pt, pt, &[pt], shift);
                }
                area.queue_draw();
                return;
            }

            // No tool and no hit: deselect.
            store.write(|s| s.selected_annotation = None);
            ctx_b.emit("sync", serde_json::json!({}));
            area.queue_draw();
        });
    }
    {
        let state = Rc::clone(state);
        let edit_drag = Rc::clone(&edit_drag);
        let area_weak = area.downgrade();
        drag.connect_drag_update(move |gesture, ox, oy| {
            let slot = state.borrow().slot;
            if !PinEditStore::global().is_editing_slot(slot) {
                return;
            }
            let Some(area) = area_weak.upgrade() else {
                return;
            };
            let Some((sx, sy)) = gesture.start_point() else {
                return;
            };
            let (w, h) = (area.width().max(1) as f64, area.height().max(1) as f64);
            let cur = widget_to_image_pt(slot, sx + ox, sy + oy, w, h);
            let shift = gesture
                .current_event_state()
                .contains(gdk::ModifierType::SHIFT_MASK);
            let store = &PinEditStore::global().session;
            let limit = store.read(|s| {
                s.selection.unwrap_or(Rect::new(
                    0.0,
                    0.0,
                    s.desktop.logical_width,
                    s.desktop.logical_height,
                ))
            });

            match &mut *edit_drag.borrow_mut() {
                EditDrag::None => {}
                EditDrag::Draw {
                    tool,
                    start,
                    points,
                } => {
                    if matches!(tool, ToolKind::Pen | ToolKind::Highlighter)
                        && points.last().is_none_or(|p| p.distance_to(cur) >= 1.5)
                    {
                        points.push(cur);
                    }
                    update_draft_on(store, *tool, *start, cur, points, shift);
                }
                EditDrag::Move { index, last, moved } => {
                    let dx = cur.x - last.x;
                    let dy = cur.y - last.y;
                    *last = cur;
                    if dx.abs() > 0.05 || dy.abs() > 0.05 {
                        *moved = true;
                        let idx = *index;
                        store.write_silent(|s| {
                            s.doc.update_without_history(idx, |a| {
                                let d = a.clamped_translation_delta(dx, dy, limit);
                                a.translate(d.x, d.y);
                            });
                        });
                    }
                }
                EditDrag::Resize {
                    index,
                    handle,
                    initial,
                } => {
                    let resized = Annotation::resized(
                        initial,
                        *handle,
                        cur,
                        shift,
                        6.0,
                        Some(&msnip_render::measure_text),
                    );
                    let idx = *index;
                    store.write_silent(|s| {
                        s.doc.update_without_history(idx, |a| *a = resized);
                    });
                }
                EditDrag::Erase { last, changed } => {
                    let prev = *last;
                    *last = cur;
                    let hit = store.write_silent(|s| {
                        let r = s.style.eraser_radius();
                        s.doc.erase_along_segment(prev, cur, r)
                    });
                    if hit {
                        *changed = true;
                    }
                }
            }
            area.queue_draw();
        });
    }
    {
        let state = Rc::clone(state);
        let edit_drag = Rc::clone(&edit_drag);
        let area_weak = area.downgrade();
        let ctx_e = ctx.clone();
        drag.connect_drag_end(move |_, _, _| {
            let ended = std::mem::replace(&mut *edit_drag.borrow_mut(), EditDrag::None);
            let slot = state.borrow().slot;
            if !PinEditStore::global().is_editing_slot(slot) {
                return;
            }
            let store = &PinEditStore::global().session;
            match ended {
                EditDrag::Draw { .. } => {
                    store.write(|s| {
                        if let Some(d) = s.draft.take()
                            && !d.is_trivial()
                        {
                            s.doc.append(d);
                            s.selected_annotation = Some(s.doc.len().saturating_sub(1));
                        }
                    });
                }
                EditDrag::Move { moved, .. } => {
                    store.write(|s| s.doc.commit_transaction(moved));
                }
                EditDrag::Resize { .. } => {
                    store.write(|s| s.doc.commit_transaction(true));
                }
                EditDrag::Erase { changed, .. } => {
                    store.write(|s| s.doc.commit_transaction(changed));
                }
                EditDrag::None => {}
            }
            ctx_e.emit("sync", serde_json::json!({}));
            if let Some(area) = area_weak.upgrade() {
                area.queue_draw();
            }
        });
    }
    area.add_controller(drag);
}

pub fn handle_edit_key(
    key: gdk::Key,
    mods: gdk::ModifierType,
    area: &gtk::DrawingArea,
    ctx: &ComponentContext,
) -> glib::Propagation {
    let store: &'static CaptureSessionStore = &PinEditStore::global().session;
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
    let sync_and_draw = |ctx: &ComponentContext| {
        ctx.emit("sync", serde_json::json!({}));
        area.queue_draw();
    };

    if key == gdk::Key::Escape {
        let has_sel = store.read(|s| s.eyedropper_active || s.selected_annotation.is_some());
        if has_sel {
            store.write(|s| {
                s.eyedropper_active = false;
                s.selected_annotation = None;
            });
        } else {
            PinEditStore::global().cancel();
        }
        sync_and_draw(ctx);
        return glib::Propagation::Stop;
    }
    if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
        match PinEditStore::global().commit() {
            Ok((_rev, msg)) => {
                ctx.emit("toast", serde_json::json!({ "text": msg }));
            }
            Err(err) => {
                ctx.emit("toast", serde_json::json!({ "text": err }));
            }
        }
        sync_and_draw(ctx);
        return glib::Propagation::Stop;
    }
    if key == gdk::Key::Delete || key == gdk::Key::BackSpace {
        store.delete_selected();
        sync_and_draw(ctx);
        return glib::Propagation::Stop;
    }
    // Arrow keys nudge selected annotation by 1pt (Shift = 5pt).
    let nudge = match key {
        gdk::Key::Left => Some((-1.0, 0.0)),
        gdk::Key::Right => Some((1.0, 0.0)),
        gdk::Key::Up => Some((0.0, -1.0)),
        gdk::Key::Down => Some((0.0, 1.0)),
        _ => None,
    };
    if let Some((nx, ny)) = nudge {
        let factor = if shift { 5.0 } else { 1.0 };
        let moved = store.write(|s| {
            if let Some(idx) = s.selected_annotation
                && idx < s.doc.len()
            {
                let limit = s.selection.unwrap_or(Rect::new(
                    0.0,
                    0.0,
                    s.desktop.logical_width,
                    s.desktop.logical_height,
                ));
                s.doc.modify_with_history(idx, |ann| {
                    let d = ann.clamped_translation_delta(nx * factor, ny * factor, limit);
                    ann.translate(d.x, d.y);
                });
                return true;
            }
            false
        });
        if moved {
            sync_and_draw(ctx);
            return glib::Propagation::Stop;
        }
        return glib::Propagation::Proceed;
    }
    if ctrl {
        let ch = key.to_unicode().map(|c| c.to_ascii_lowercase());
        match ch {
            Some('c') => {
                let res = PinEditStore::global().copy_annotated();
                let msg = res.unwrap_or_else(|e| e);
                ctx.emit("toast", serde_json::json!({ "text": msg }));
                return glib::Propagation::Stop;
            }
            Some('z') if shift => {
                store.redo();
                sync_and_draw(ctx);
                return glib::Propagation::Stop;
            }
            Some('z') => {
                store.undo();
                sync_and_draw(ctx);
                return glib::Propagation::Stop;
            }
            Some('y') => {
                store.redo();
                sync_and_draw(ctx);
                return glib::Propagation::Stop;
            }
            Some('d') => {
                store.duplicate_selected();
                sync_and_draw(ctx);
                return glib::Propagation::Stop;
            }
            // Do not let unhandled Ctrl+letter chords leak into bare-letter tools.
            _ => return glib::Propagation::Proceed,
        }
    }
    if mods.contains(gdk::ModifierType::ALT_MASK) {
        return glib::Propagation::Proceed;
    }
    if let Some(ch) = key.to_unicode() {
        if ch == '[' || ch == '-' {
            let w = store.read(|s| s.style.line_width);
            store.set_stroke(w - 1.0);
            sync_and_draw(ctx);
            return glib::Propagation::Stop;
        }
        if ch == ']' || ch == '=' {
            let w = store.read(|s| s.style.line_width);
            store.set_stroke(w + 1.0);
            sync_and_draw(ctx);
            return glib::Propagation::Stop;
        }
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        if cfg.hotkeys_enabled
            && let Some(action) = CanvasAction::resolve_action(
                &ch.to_ascii_lowercase().to_string(),
                &cfg.custom_canvas_keys,
            )
        {
            let handled = match action {
                CanvasAction::Rect => {
                    store.select_tool(Some(if shift {
                        ToolKind::Ellipse
                    } else {
                        ToolKind::Rect
                    }));
                    true
                }
                CanvasAction::Arrow => {
                    store.select_tool(Some(ToolKind::Arrow));
                    true
                }
                CanvasAction::Pen => {
                    store.select_tool(Some(if shift {
                        ToolKind::Highlighter
                    } else {
                        ToolKind::Pen
                    }));
                    true
                }
                CanvasAction::Text => {
                    store.select_tool(Some(ToolKind::Text));
                    true
                }
                CanvasAction::Step => {
                    store.select_tool(Some(ToolKind::Step));
                    true
                }
                CanvasAction::Mosaic => {
                    store.select_tool(Some(if shift {
                        ToolKind::GaussianBlur
                    } else {
                        ToolKind::Mosaic
                    }));
                    true
                }
                CanvasAction::Eraser => {
                    store.select_tool(Some(ToolKind::Eraser));
                    true
                }
                CanvasAction::TextCapsule => {
                    store.toggle_text_capsule();
                    true
                }
                CanvasAction::Eyedropper => {
                    store.write(|s| s.eyedropper_active = !s.eyedropper_active);
                    true
                }
                _ => false,
            };
            if handled {
                sync_and_draw(ctx);
                return glib::Propagation::Stop;
            }
        }
    }
    glib::Propagation::Proceed
}
