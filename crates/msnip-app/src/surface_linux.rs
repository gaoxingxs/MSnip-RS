//! Linux GTK 4 `NativeComponent` (`"msnip.surface"`) supporting:
//! - 120Hz VSync `SnapSpring` + throttled `VisualDetector` + `enclosing_panels` auto-snap
//! - All 12 annotation tools with cached live WYSIWYG rendering + PixPin-style direct grab
//! - Secondary handle resizing, move clamping, segmented eraser, undo/redo
//! - Dynamic GDK cursors, right-click progressive cancel/exit, window-level keyboard shortcuts
//! - Live viewport & selection sync so the floating dual toolbar tracks the selection rect
//! - Runtime `gtk4-layer-shell` overlay elevation on KDE Plasma / wlroots Wayland

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use msnip_core::{
    Annotation, AnnotationHandle, AnnotationPayload, AutoSnapHierarchy, AutoSnapStickyTrail,
    Geometry, Point, Rect, ResizeHandle, Rgba, SnapSpring, ToolKind, VisualDetector,
};
use msnip_ui::CaptureSessionStore;
use nsh_core::JsonValue;
use nsh_platform_linux::{
    ComponentContext, NativeComponent,
    gtk4::{self as gtk, cairo, gdk, glib, prelude::*},
};

use crate::layer_shell_linux;
use crate::surface_actions::{
    handle_escape_progressive, handle_key_pressed, rgba_to_cairo_surface, update_draft,
};
use crate::surface_draw::{AnnotationLayerCache, DrawContext, draw_capture_surface};

#[derive(Clone)]
enum DragMode {
    None,
    SelectNew(Point),
    ResizeSelection {
        handle: ResizeHandle,
        initial: Rect,
        start: Point,
    },
    MoveSelection {
        initial: Rect,
        start: Point,
    },
    DrawAnnotation {
        tool: ToolKind,
        start: Point,
        points: Vec<Point>,
    },
    MoveAnnotation {
        index: usize,
        last: Point,
        moved: bool,
    },
    ResizeAnnotation {
        index: usize,
        handle: AnnotationHandle,
        initial: Annotation,
    },
    Erase {
        last: Point,
        changed: bool,
    },
}

struct LocalSurfaceState {
    frame_gen: u64,
    cached_surface: Option<cairo::ImageSurface>,
    ann_cache: AnnotationLayerCache,
    draft_seq: u64,
    mouse_pos: Option<Point>,
    drag_mode: DragMode,
    sticky_trail: AutoSnapStickyTrail,
    last_hierarchy: AutoSnapHierarchy,
    tier_index: usize,
    target_snap: Option<Rect>,
    spring: SnapSpring,
    spring_gliding: bool,
    last_tick: Instant,
    last_snap_probe: Instant,
    last_snap_pt: Option<Point>,
    last_toolbar_sync: Instant,
    last_click_time: Option<Instant>,
    last_cursor: &'static str,
    layer_shell_configured: bool,
    window_keys_attached: bool,
}

impl LocalSurfaceState {
    fn new() -> Self {
        let (frame_gen, cached_surface) = CaptureSessionStore::global()
            .read(|s| (s.frame_gen, rgba_to_cairo_surface(&s.frame)));
        let now = Instant::now();
        Self {
            frame_gen,
            cached_surface,
            ann_cache: AnnotationLayerCache::default(),
            draft_seq: 0,
            mouse_pos: None,
            drag_mode: DragMode::None,
            sticky_trail: AutoSnapStickyTrail::default(),
            last_hierarchy: AutoSnapHierarchy::new(&[], None, &[]),
            tier_index: 0,
            target_snap: None,
            spring: SnapSpring::default(),
            spring_gliding: false,
            last_tick: now,
            last_snap_probe: now - Duration::from_secs(1),
            last_snap_pt: None,
            last_toolbar_sync: now - Duration::from_secs(1),
            last_click_time: None,
            last_cursor: "",
            layer_shell_configured: false,
            window_keys_attached: false,
        }
    }

    fn reload_if_needed(&mut self) {
        let cur_gen = CaptureSessionStore::global().read(|s| s.frame_gen);
        if cur_gen != self.frame_gen {
            self.frame_gen = cur_gen;
            self.cached_surface =
                CaptureSessionStore::global().read(|s| rgba_to_cairo_surface(&s.frame));
            self.ann_cache.clear();
            self.draft_seq = 0;
            self.drag_mode = DragMode::None;
            self.target_snap = None;
            self.last_snap_pt = None;
            self.sticky_trail.reset(None);
            self.last_hierarchy = AutoSnapHierarchy::new(&[], None, &[]);
            self.tier_index = 0;
            self.spring_gliding = false;
        }
    }

    fn set_cursor(&mut self, area: &gtk::DrawingArea, name: &'static str) {
        if self.last_cursor != name {
            self.last_cursor = name;
            if name.is_empty() {
                area.set_cursor(None::<&gdk::Cursor>);
            } else {
                area.set_cursor_from_name(Some(name));
            }
        }
    }
}

pub struct LinuxCaptureSurface {
    area: gtk::DrawingArea,
    local: Rc<RefCell<LocalSurfaceState>>,
}

impl LinuxCaptureSurface {
    pub fn new(ctx: ComponentContext) -> Self {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_focusable(true);
        area.set_cursor_from_name(Some("crosshair"));

        let local = Rc::new(RefCell::new(LocalSurfaceState::new()));
        local.borrow_mut().last_cursor = "crosshair";

        // Configure enclosing GTK overlay window (layer-shell or undecorated fullscreen)
        // and attach window-level keyboard controller so toolbar clicks never break shortcuts.
        {
            let local = Rc::clone(&local);
            let ctx_win = ctx.clone();
            let area_weak = area.downgrade();
            area.connect_root_notify(move |w| {
                let mut st = local.borrow_mut();
                if let Some(root) = w.root()
                    && let Ok(win) = root.downcast::<gtk::Window>()
                {
                    if !st.window_keys_attached {
                        st.window_keys_attached = true;
                        let key_ctrl = gtk::EventControllerKey::new();
                        let local_k = Rc::clone(&local);
                        let area_k = area_weak.clone();
                        let ctx_k = ctx_win.clone();
                        let win_weak = win.downgrade();
                        key_ctrl.connect_key_pressed(move |_, key, _keycode, mods| {
                            // If the Text tool's inline input box is focused, let it consume typing keys
                            // and only intercept Escape to unfocus back to the canvas.
                            if let Some(win_ref) = win_weak.upgrade()
                                && let Some(focus) = gtk::prelude::GtkWindowExt::focus(&win_ref)
                                && focus.is::<gtk::Editable>()
                            {
                                if key == gdk::Key::Escape {
                                    if let Some(a) = area_k.upgrade() {
                                        a.grab_focus();
                                    }
                                    return glib::Propagation::Stop;
                                }
                                return glib::Propagation::Proceed;
                            }
                            let Some(area) = area_k.upgrade() else {
                                return glib::Propagation::Proceed;
                            };
                            let mouse_pos = local_k.borrow().mouse_pos;
                            let (prop, cleared_sel) =
                                handle_key_pressed(key, mods, mouse_pos, &ctx_k);
                            if cleared_sel {
                                let mut s = local_k.borrow_mut();
                                s.sticky_trail.reset(None);
                                s.target_snap = None;
                                s.last_snap_pt = None;
                            }
                            if prop == glib::Propagation::Stop {
                                area.queue_draw();
                            }
                            prop
                        });
                        win.add_controller(key_ctrl);
                    }

                    if !st.layer_shell_configured {
                        // Decouple from parent settings window so Wayland/KWin allows true fullscreen.
                        win.set_transient_for(None::<&gtk::Window>);
                        win.set_decorated(false);
                        win.set_resizable(true);
                        if !win.is_realized() && layer_shell_linux::is_runtime_supported() {
                            win.unfullscreen();
                            let ptr = glib::translate::ToGlibPtr::<*mut _>::to_glib_none(&win).0
                                as *mut std::ffi::c_void;
                            if layer_shell_linux::try_configure_overlay_window(ptr) {
                                st.layer_shell_configured = true;
                                log::info!(
                                    "Configured capture overlay via gtk4-layer-shell OVERLAY layer"
                                );
                                return;
                            }
                        }
                        st.layer_shell_configured = true;
                        win.fullscreen();
                    }
                }
            });
        }

        // Sync actual logical overlay viewport dimensions so floating toolbar maps 1:1 on HiDPI displays
        {
            let ctx_r = ctx.clone();
            area.connect_resize(move |_w, width, height| {
                if CaptureSessionStore::global().set_viewport_size(width as f64, height as f64) {
                    ctx_r.emit("sync", serde_json::json!({}));
                }
            });
        }

        // Grab keyboard focus when mapped so single-key shortcuts & Esc work immediately
        area.connect_map(|w| {
            w.grab_focus();
        });

        // 1) Hover motion -> throttled VisualDetector + dynamic GDK cursor + crisp magnifier
        let motion = gtk::EventControllerMotion::new();
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            motion.connect_motion(move |_, x, y| {
                let Some(area) = area_weak.upgrade() else { return };
                let mut st = local.borrow_mut();
                if matches!(st.drag_mode, DragMode::None)
                    && CaptureSessionStore::global().is_toolbar_hit(x, y)
                {
                    st.set_cursor(&area, "");
                    return;
                }
                let pt = map_widget_to_frame(Point::new(x, y), area.width(), area.height());
                st.mouse_pos = Some(pt);

                let (sel_opt, auto_snap, active_tool, eyedropper, cr_pt, selected_ann) =
                    CaptureSessionStore::global().read(|s| {
                        (
                            s.selection,
                            s.auto_snap_enabled,
                            s.active_tool,
                            s.eyedropper_active,
                            s.corner_radius_pt,
                            s.selected_annotation,
                        )
                    });

                if sel_opt.is_none() && matches!(st.drag_mode, DragMode::None) {
                    st.set_cursor(&area, "crosshair");
                    let now = Instant::now();
                    let moved_far = st
                        .last_snap_pt
                        .is_none_or(|prev| prev.distance_to(pt) >= 3.0);
                    if auto_snap
                        && moved_far
                        && now.duration_since(st.last_snap_probe) >= Duration::from_millis(35)
                    {
                        st.last_snap_probe = now;
                        st.last_snap_pt = Some(pt);
                        let hierarchy = CaptureSessionStore::global().read(|s| {
                            let limit =
                                Rect::new(0.0, 0.0, s.frame.width as f64, s.frame.height as f64);
                            let mut rects =
                                VisualDetector::detect_visual_rects(pt, limit, &s.sampler, 1.0);
                            let panels =
                                VisualDetector::enclosing_panels(pt, limit, &s.sampler, 1.0, &[]);
                            rects.extend(panels);
                            rects.push(limit);
                            AutoSnapHierarchy::new(&rects, None, &[])
                        });
                        let resolved = st.sticky_trail.resolve(hierarchy, pt);
                        if let Some(target) = resolved.preferred_rect() {
                            if st.target_snap.is_none() {
                                st.spring.reset(target);
                                st.spring_gliding = false;
                            } else if st.target_snap != Some(target) {
                                st.spring_gliding = true;
                            }
                            st.target_snap = Some(target);
                            st.tier_index = 0;
                        }
                        st.last_hierarchy = resolved;
                    }
                } else if let Some(sel) = sel_opt
                    && matches!(st.drag_mode, DragMode::None)
                {
                    let cursor = hover_cursor_name(
                        pt,
                        sel,
                        active_tool,
                        eyedropper,
                        cr_pt,
                        selected_ann,
                    );
                    st.set_cursor(&area, cursor);
                }

                area.queue_draw();
            });
        }
        area.add_controller(motion);

        // 1b) Right-click progressive cancel (standard MSnip / Snipaste muscle memory)
        let rclick = gtk::GestureClick::new();
        rclick.set_button(3);
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            let ctx_rc = ctx.clone();
            rclick.connect_pressed(move |gesture, _, x, y| {
                if CaptureSessionStore::global().is_toolbar_hit(x, y) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                let Some(area) = area_weak.upgrade() else { return };
                let (closed, cleared_sel) = handle_escape_progressive();
                if cleared_sel {
                    let mut st = local.borrow_mut();
                    st.sticky_trail.reset(None);
                    st.target_snap = None;
                    st.last_snap_pt = None;
                    st.set_cursor(&area, "crosshair");
                }
                ctx_rc.emit("sync", serde_json::json!({}));
                if closed {
                    ctx_rc.emit("close", serde_json::json!({}));
                }
                area.queue_draw();
                gesture.set_state(gtk::EventSequenceState::Claimed);
            });
        }
        area.add_controller(rclick);

        // 2) Scroll wheel -> step nesting tiers (pre-lock) or adjust stroke width (tool active)
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            let ctx_scroll = ctx.clone();
            scroll.connect_scroll(move |_, _dx, dy| {
                let Some(area) = area_weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let (has_sel, active_tool, cur_w) = CaptureSessionStore::global()
                    .read(|s| (s.selection.is_some(), s.active_tool, s.style.line_width));
                if !has_sel {
                    let mut st = local.borrow_mut();
                    let tiers_len = st.last_hierarchy.rects().len();
                    if tiers_len > 0 {
                        if dy < 0.0 {
                            st.tier_index = (st.tier_index + 1).min(tiers_len - 1);
                        } else if dy > 0.0 {
                            st.tier_index = st.tier_index.saturating_sub(1);
                        }
                        let picked = st.last_hierarchy.rects()[st.tier_index];
                        st.target_snap = Some(picked);
                        st.spring_gliding = true;
                        area.queue_draw();
                    }
                } else if active_tool.is_some() {
                    let delta = if dy < 0.0 { 1.0 } else { -1.0 };
                    CaptureSessionStore::global().set_stroke(cur_w + delta);
                    ctx_scroll.emit("sync", serde_json::json!({}));
                    area.queue_draw();
                }
                glib::Propagation::Stop
            });
        }
        area.add_controller(scroll);

        // 3) Drag & Click interaction (selection, 8 handles, all 12 tools, secondary editing, double-click copy)
        let drag = gtk::GestureDrag::new();
        drag.set_button(1);
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            let ctx_begin = ctx.clone();
            drag.connect_drag_begin(move |gesture, x, y| {
                let store = CaptureSessionStore::global();
                if store.is_toolbar_hit(x, y) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                let Some(area) = area_weak.upgrade() else { return };
                area.grab_focus();
                store.set_viewport_size(area.width() as f64, area.height() as f64);

                let pt = map_widget_to_frame(Point::new(x, y), area.width(), area.height());
                let shift = gesture
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let ctrl = gesture
                    .current_event_state()
                    .contains(gdk::ModifierType::CONTROL_MASK);
                let mut st = local.borrow_mut();
                st.mouse_pos = Some(pt);

                let (sel_opt, active_tool, eyedropper, cr_pt, selected_ann) = store.read(|s| {
                    (
                        s.selection,
                        s.active_tool,
                        s.eyedropper_active,
                        s.corner_radius_pt,
                        s.selected_annotation,
                    )
                });

                // Eyedropper mode: click picks color immediately
                if eyedropper {
                    let (r, g, b) = store.read(|s| s.sampler.sample_rgb(pt.x as i32, pt.y as i32));
                    store.set_custom_color(Rgba::new(r as u8, g as u8, b as u8, 255));
                    ctx_begin.emit("sync", serde_json::json!({}));
                    st.drag_mode = DragMode::None;
                    area.queue_draw();
                    return;
                }

                let Some(sel) = sel_opt else {
                    store.write_silent(|s| s.is_dragging_new = true);
                    st.drag_mode = DragMode::SelectNew(pt);
                    st.set_cursor(&area, "crosshair");
                    area.queue_draw();
                    return;
                };

                // Check double-click inside selection with no active tool -> Copy & close
                if active_tool.is_none() && sel.contains_point(pt) {
                    let now = Instant::now();
                    if let Some(prev) = st.last_click_time
                        && now.duration_since(prev).as_millis() < 350
                    {
                        st.last_click_time = None;
                        st.drag_mode = DragMode::None;
                        match store.bake_and_copy(shift) {
                            Ok(msg) => ctx_begin.emit("close", serde_json::json!({ "toast": msg })),
                            Err(err) => ctx_begin.emit("toast", serde_json::json!({ "text": err })),
                        }
                        return;
                    }
                    st.last_click_time = Some(now);
                }

                // Check 8 selection resize handles first (when no tool active)
                if active_tool.is_none()
                    && let Some(h) = Geometry::hit_handle(pt, sel, 11.0, cr_pt)
                {
                    st.set_cursor(&area, resize_handle_cursor(h));
                    st.drag_mode = DragMode::ResizeSelection {
                        handle: h,
                        initial: sel,
                        start: pt,
                    };
                    return;
                }

                // Check selected annotation's secondary edit handles
                if let Some(sel_idx) = selected_ann {
                    let hit_handle = store.read(|s| {
                        s.doc
                            .objects()
                            .get(sel_idx)
                            .and_then(|a| a.hit_editable_handle(pt, 10.0).map(|h| (h, (**a).clone())))
                    });
                    if let Some((handle, initial)) = hit_handle {
                        store.write_silent(|s| s.doc.begin_transaction());
                        st.drag_mode = DragMode::ResizeAnnotation {
                            index: sel_idx,
                            handle,
                            initial,
                        };
                        return;
                    }
                }

                // PixPin-style direct grab of existing annotation
                let hit_ann = store.read(|s| {
                    s.doc
                        .hit_move_index(pt, s.selected_annotation, s.active_tool, ctrl, 8.0)
                });
                if let Some(idx) = hit_ann {
                    store.write(|s| {
                        s.selected_annotation = Some(idx);
                        s.doc.begin_transaction();
                    });
                    st.set_cursor(&area, "grabbing");
                    st.drag_mode = DragMode::MoveAnnotation {
                        index: idx,
                        last: pt,
                        moved: false,
                    };
                    ctx_begin.emit("sync", serde_json::json!({}));
                    area.queue_draw();
                    return;
                }

                // No existing annotation hit -> start tool action or move selection
                if let Some(tool) = active_tool {
                    store.write_silent(|s| s.selected_annotation = None);
                    if tool == ToolKind::Eraser {
                        let changed = store.write(|s| {
                            s.doc.begin_transaction();
                            let r = s.style.eraser_radius();
                            s.doc.erase_along_segment(pt, pt, r)
                        });
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                        st.drag_mode = DragMode::Erase { last: pt, changed };
                    } else if tool == ToolKind::Text {
                        store.write(|s| {
                            let content = if s.pending_text.trim().is_empty() {
                                "标注文字".to_owned()
                            } else {
                                s.pending_text.clone()
                            };
                            let sz = msnip_render::measure_text(
                                &content,
                                s.style.font_size,
                                s.style.text_capsule,
                            );
                            let ann = Annotation::new(
                                AnnotationPayload::Text {
                                    origin: pt,
                                    content,
                                    measured_size: sz,
                                },
                                s.style,
                            );
                            s.doc.append(ann);
                            s.selected_annotation = Some(s.doc.len().saturating_sub(1));
                        });
                        st.drag_mode = DragMode::None;
                        ctx_begin.emit("sync", serde_json::json!({}));
                    } else {
                        st.drag_mode = DragMode::DrawAnnotation {
                            tool,
                            start: pt,
                            points: vec![pt],
                        };
                        update_draft(tool, pt, pt, &[pt], shift);
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    area.queue_draw();
                    return;
                }

                // No tool active: drag inside selection moves it, drag outside starts a fresh selection
                if sel.contains_point(pt) {
                    st.set_cursor(&area, "grabbing");
                    st.drag_mode = DragMode::MoveSelection {
                        initial: sel,
                        start: pt,
                    };
                } else {
                    store.write(|s| {
                        s.selected_annotation = None;
                        s.is_dragging_new = true;
                    });
                    st.target_snap = None;
                    st.last_snap_pt = None;
                    st.set_cursor(&area, "crosshair");
                    st.drag_mode = DragMode::SelectNew(pt);
                    ctx_begin.emit("sync", serde_json::json!({}));
                }
                area.queue_draw();
            });
        }
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            let ctx_upd = ctx.clone();
            drag.connect_drag_update(move |gesture, ox, oy| {
                let Some(area) = area_weak.upgrade() else { return };
                let (w, h) = (area.width().max(1) as f64, area.height().max(1) as f64);
                let (fw, fh) = CaptureSessionStore::global()
                    .read(|s| (s.frame.width.max(1) as f64, s.frame.height.max(1) as f64));
                let sx = fw / w;
                let sy = fh / h;
                let shift = gesture
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);

                let mut st_guard = local.borrow_mut();
                let st = &mut *st_guard;
                let store = CaptureSessionStore::global();
                let mut should_sync_toolbar = false;

                match &mut st.drag_mode {
                    DragMode::None => return,
                    DragMode::SelectNew(start) => {
                        let cur = Point::new(
                            (start.x + ox * sx).clamp(0.0, fw),
                            (start.y + oy * sy).clamp(0.0, fh),
                        );
                        st.mouse_pos = Some(cur);
                        let r = Geometry::normalized_rect(*start, cur);
                        if r.width >= 4.0 && r.height >= 4.0 {
                            store.write_silent(|s| s.selection = Some(r));
                            st.spring.reset(r);
                            st.spring_gliding = false;
                        }
                    }
                    DragMode::ResizeSelection {
                        handle,
                        initial,
                        start,
                    } => {
                        let delta = Point::new(ox * sx, oy * sy);
                        let next = handle.resized_rect(*initial, delta, 12.0, shift);
                        let clamped = Geometry::clamp_rect(next, Rect::new(0.0, 0.0, fw, fh));
                        store.write_silent(|s| s.selection = Some(clamped));
                        st.mouse_pos = Some(Point::new(start.x + delta.x, start.y + delta.y));
                        should_sync_toolbar = true;
                    }
                    DragMode::MoveSelection { initial, start } => {
                        let delta = Point::new(ox * sx, oy * sy);
                        let moved = initial.offset_by(delta.x, delta.y);
                        let clamped = Geometry::clamp_rect(moved, Rect::new(0.0, 0.0, fw, fh));
                        store.write_silent(|s| s.selection = Some(clamped));
                        st.mouse_pos = Some(Point::new(start.x + delta.x, start.y + delta.y));
                        should_sync_toolbar = true;
                    }
                    DragMode::DrawAnnotation {
                        tool,
                        start,
                        points,
                    } => {
                        let cur = Point::new(
                            (start.x + ox * sx).clamp(0.0, fw),
                            (start.y + oy * sy).clamp(0.0, fh),
                        );
                        st.mouse_pos = Some(cur);
                        if matches!(tool, ToolKind::Pen | ToolKind::Highlighter)
                            && points.last().is_none_or(|p| p.distance_to(cur) >= 2.0)
                        {
                            points.push(cur);
                        }
                        update_draft(*tool, *start, cur, points, shift);
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    DragMode::MoveAnnotation { index, last, moved } => {
                        let Some((start_x, start_y)) = gesture.start_point() else {
                            return;
                        };
                        let abs_pt = map_widget_to_frame(
                            Point::new(start_x + ox, start_y + oy),
                            area.width(),
                            area.height(),
                        );
                        let dx = abs_pt.x - last.x;
                        let dy = abs_pt.y - last.y;
                        *last = abs_pt;
                        if dx.abs() > 0.1 || dy.abs() > 0.1 {
                            *moved = true;
                            let idx = *index;
                            store.write_silent(|s| {
                                let limit = s
                                    .selection
                                    .unwrap_or_else(|| Rect::new(0.0, 0.0, fw, fh));
                                s.doc.update_without_history(idx, |a| {
                                    let clamped = a.clamped_translation_delta(dx, dy, limit);
                                    a.translate(clamped.x, clamped.y);
                                });
                            });
                            st.draft_seq = st.draft_seq.wrapping_add(1);
                        }
                    }
                    DragMode::ResizeAnnotation {
                        index,
                        handle,
                        initial,
                    } => {
                        let Some((start_x, start_y)) = gesture.start_point() else {
                            return;
                        };
                        let target = map_widget_to_frame(
                            Point::new(start_x + ox, start_y + oy),
                            area.width(),
                            area.height(),
                        );
                        let resized = Annotation::resized(
                            initial,
                            *handle,
                            target,
                            shift,
                            6.0,
                            Some(&msnip_render::measure_text),
                        );
                        let idx = *index;
                        store.write_silent(|s| {
                            s.doc.update_without_history(idx, |a| *a = resized);
                        });
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    DragMode::Erase { last, changed } => {
                        let Some((start_x, start_y)) = gesture.start_point() else {
                            return;
                        };
                        let cur = map_widget_to_frame(
                            Point::new(start_x + ox, start_y + oy),
                            area.width(),
                            area.height(),
                        );
                        let prev = *last;
                        *last = cur;
                        let hit = store.write_silent(|s| {
                            let r = s.style.eraser_radius();
                            s.doc.erase_along_segment(prev, cur, r)
                        });
                        if hit {
                            *changed = true;
                            st.draft_seq = st.draft_seq.wrapping_add(1);
                        }
                    }
                }

                // Live 60Hz toolbar tracking while moving/resizing the selection
                if should_sync_toolbar {
                    let now = Instant::now();
                    if now.duration_since(st.last_toolbar_sync) >= Duration::from_millis(16) {
                        st.last_toolbar_sync = now;
                        ctx_upd.emit("sync", serde_json::json!({}));
                    }
                }
                area.queue_draw();
            });
        }
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            let ctx_end = ctx.clone();
            drag.connect_drag_end(move |_, ox, oy| {
                let Some(area) = area_weak.upgrade() else { return };
                let mut st_guard = local.borrow_mut();
                let st = &mut *st_guard;
                let store = CaptureSessionStore::global();
                store.set_viewport_size(area.width() as f64, area.height() as f64);

                let mode = std::mem::replace(&mut st.drag_mode, DragMode::None);
                match mode {
                    DragMode::SelectNew(_) => {
                        let dragged = ox.hypot(oy) >= 4.0;
                        if !dragged {
                            if let Some(snap) = st.target_snap {
                                store.write(|s| {
                                    s.selection = Some(snap);
                                    s.is_dragging_new = false;
                                });
                                st.spring.reset(snap);
                                st.spring_gliding = false;
                            } else {
                                store.write(|s| s.is_dragging_new = false);
                            }
                        } else {
                            store.write(|s| s.is_dragging_new = false);
                        }
                        st.target_snap = None;
                    }
                    DragMode::DrawAnnotation { .. } => {
                        store.write(|s| {
                            if let Some(d) = s.draft.take()
                                && !d.is_trivial()
                            {
                                s.doc.append(d);
                                s.selected_annotation = Some(s.doc.len().saturating_sub(1));
                            }
                        });
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    DragMode::MoveAnnotation { moved, .. } => {
                        store.write(|s| s.doc.commit_transaction(moved));
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    DragMode::ResizeAnnotation { .. } => {
                        store.write(|s| s.doc.commit_transaction(true));
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    DragMode::Erase { changed, .. } => {
                        store.write(|s| s.doc.commit_transaction(changed));
                        st.draft_seq = st.draft_seq.wrapping_add(1);
                    }
                    _ => {
                        store.write_silent(|s| s.is_dragging_new = false);
                    }
                }
                ctx_end.emit("sync", serde_json::json!({}));
                area.queue_draw();
            });
        }
        area.add_controller(drag);

        // 4) Native VSync tick callback for 60–120Hz critically damped SnapSpring
        {
            let local = Rc::clone(&local);
            area.add_tick_callback(move |widget, _clock| {
                let mut st = local.borrow_mut();
                let now = Instant::now();
                let dt = now.duration_since(st.last_tick).as_secs_f64();
                st.last_tick = now;
                if st.spring_gliding
                    && let Some(target) = st.target_snap
                {
                    st.spring_gliding = st.spring.step(target, dt, SnapSpring::HOVER_OMEGA);
                    widget.queue_draw();
                }
                glib::ControlFlow::Continue
            });
        }

        // 5) Draw callback (uses cached annotation layer for zero per-frame Pixmap churn)
        {
            let local = Rc::clone(&local);
            area.set_draw_func(move |_area, cr, width, height| {
                let mut st = local.borrow_mut();
                let spring_rect = st
                    .target_snap
                    .map(|_| st.spring.rect)
                    .filter(|r| !r.is_empty());
                let mouse_pos = st.mouse_pos;
                let draft_seq = st.draft_seq;
                let st_ref = &mut *st;
                CaptureSessionStore::global().read(|session| {
                    let mut dc = DrawContext {
                        session,
                        cached_surface: st_ref.cached_surface.as_ref(),
                        mouse_pos,
                        spring_rect,
                        draft_seq,
                        ann_cache: &mut st_ref.ann_cache,
                    };
                    draw_capture_surface(cr, &mut dc, width as f64, height as f64);
                });
            });
        }

        Self { area, local }
    }
}

impl NativeComponent for LinuxCaptureSurface {
    fn widget(&self) -> gtk::Widget {
        self.area.clone().upcast()
    }

    fn set_prop(&mut self, name: &str, _value: Option<&JsonValue>) {
        match name {
            "frameGen" | "sessionRev" => {
                self.local.borrow_mut().reload_if_needed();
                self.area.queue_draw();
            }
            _ => {}
        }
    }
}

fn hover_cursor_name(
    pt: Point,
    sel: Rect,
    active_tool: Option<ToolKind>,
    eyedropper: bool,
    cr_pt: f64,
    selected_ann: Option<usize>,
) -> &'static str {
    if eyedropper || active_tool.is_some() {
        return "crosshair";
    }
    if let Some(h) = Geometry::hit_handle(pt, sel, 11.0, cr_pt) {
        return resize_handle_cursor(h);
    }
    if let Some(idx) = selected_ann {
        let on_ann_handle = CaptureSessionStore::global().read(|s| {
            s.doc
                .objects()
                .get(idx)
                .and_then(|a| a.hit_editable_handle(pt, 10.0))
                .is_some()
        });
        if on_ann_handle {
            return "pointer";
        }
    }
    if sel.contains_point(pt) {
        return "grab";
    }
    "crosshair"
}

fn resize_handle_cursor(handle: ResizeHandle) -> &'static str {
    match handle {
        ResizeHandle::TopLeft | ResizeHandle::BottomRight => "nwse-resize",
        ResizeHandle::TopRight | ResizeHandle::BottomLeft => "nesw-resize",
        ResizeHandle::Top | ResizeHandle::Bottom => "ns-resize",
        ResizeHandle::Left | ResizeHandle::Right => "ew-resize",
    }
}

fn map_widget_to_frame(pt: Point, widget_w: i32, widget_h: i32) -> Point {
    let (fw, fh) = CaptureSessionStore::global()
        .read(|s| (s.frame.width.max(1) as f64, s.frame.height.max(1) as f64));
    Point::new(
        (pt.x / widget_w.max(1) as f64 * fw).clamp(0.0, fw - 1.0),
        (pt.y / widget_h.max(1) as f64 * fh).clamp(0.0, fh - 1.0),
    )
}
