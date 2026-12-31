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
    Geometry, Point, Rect, ResizeHandle, RgbSampler, Rgba, SnapSpring, ToolKind, VisualDetector,
};
use msnip_ui::CaptureSessionStore;
use nsh_core::JsonValue;
use nsh_platform_linux::{
    ComponentContext, NativeComponent,
    gtk4::{self as gtk, cairo, gdk, glib, prelude::*},
};

use crate::layer_shell_linux;
use crate::surface_actions::{
    cancel_shift_tap_candidate, handle_escape_progressive, handle_key_pressed, handle_key_released,
    physical_char_for_key, reset_modifier_tracking, rgba_to_cairo_surface, update_draft,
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
    last_visual_seq: u64,
    screen_index: usize,
    screen_index_explicit: bool,
    layer_shell_configured_win: usize,
    window_keys_attached_win: usize,
}

impl LocalSurfaceState {
    fn new() -> Self {
        let (frame_gen, visual_seq, cached_surface) = CaptureSessionStore::global().read(|s| {
            let surf = s
                .desktop
                .screens
                .first()
                .and_then(|sc| rgba_to_cairo_surface(&sc.frame));
            (s.frame_gen, s.visual_seq, surf)
        });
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
            last_visual_seq: visual_seq,
            screen_index: 0,
            screen_index_explicit: false,
            layer_shell_configured_win: 0,
            window_keys_attached_win: 0,
        }
    }

    fn reload_if_needed(&mut self) {
        let cur_gen = CaptureSessionStore::global().read(|s| s.frame_gen);
        if cur_gen != self.frame_gen {
            self.frame_gen = cur_gen;
            self.cached_surface = CaptureSessionStore::global().read(|s| {
                s.desktop
                    .screens
                    .get(self.screen_index)
                    .or_else(|| s.desktop.screens.first())
                    .and_then(|sc| rgba_to_cairo_surface(&sc.frame))
            });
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
                    // NSH mounts native views under a temporary host GtkWindow first,
                    // then re-roots each view into its final per-monitor GtkWindow.
                    // Track the exact window pointer so controllers move with the view.
                    let win_ptr = win.as_ptr() as usize;
                    if st.window_keys_attached_win != win_ptr {
                        st.window_keys_attached_win = win_ptr;
                        let key_ctrl = gtk::EventControllerKey::new();
                        // CAPTURE phase on the window: keys are handled BEFORE toolbar
                        // buttons/inputs can swallow them, so Esc / Shift / C / arrows
                        // always work after框选区域 or clicking toolbar buttons.
                        key_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
                        let local_k = Rc::clone(&local);
                        let area_k = area_weak.clone();
                        let ctx_k = ctx_win.clone();
                        let area_rel_weak = area_weak.clone();
                        let ctx_rel = ctx_win.clone();
                        key_ctrl.connect_key_pressed(move |_, key, keycode, mods| {
                            let store = CaptureSessionStore::global();
                            let Some(area) = area_k.upgrade() else {
                                return glib::Propagation::Proceed;
                            };

                            // In-place text editing: let GTK TextView + IME handle all
                            // typing, Shift+Enter newline, Backspace, Ctrl+V, etc.
                            // Esc commits and closes only the text edit box.
                            if store.read(|s| s.inline_text.is_some()) {
                                if key == gdk::Key::Escape || keycode == 9 {
                                    cancel_shift_tap_candidate();
                                    store.finish_inline_text(true);
                                    ctx_k.emit("sync", serde_json::json!({}));
                                    area.grab_focus();
                                    area.queue_draw();
                                    return glib::Propagation::Stop;
                                }
                                return glib::Propagation::Proceed;
                            }

                            let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                            let alt = mods.contains(gdk::ModifierType::ALT_MASK);
                            let sup = mods.contains(gdk::ModifierType::SUPER_MASK);

                            // Snipaste key-compat mode: W/A/S/D moves cursor by 1px;
                            // holding LMB + WASD moves snipping area by 1px.
                            if !ctrl && !alt && !sup {
                                let cfg = msnip_platform::ConfigStore::global().snapshot();
                                if cfg.snipaste_key_compat {
                                    if let Some(ch) = physical_char_for_key(key, keycode) {
                                        let step = match ch {
                                            'w' => Some((0.0, -1.0)),
                                            'a' => Some((-1.0, 0.0)),
                                            's' => Some((0.0, 1.0)),
                                            'd' => Some((1.0, 0.0)),
                                            _ => None,
                                        };
                                        if let Some((dx, dy)) = step {
                                            cancel_shift_tap_candidate();
                                            let mut st = local_k.borrow_mut();
                                            let bounds = store.read(|s| s.desktop.bounds_logical());
                                            let base = st.mouse_pos.unwrap_or(Point::new(
                                                bounds.mid_x(),
                                                bounds.mid_y(),
                                            ));
                                            st.mouse_pos = Some(Point::new(
                                                (base.x + dx).clamp(0.0, (bounds.width - 0.001).max(0.0)),
                                                (base.y + dy).clamp(0.0, (bounds.height - 0.001).max(0.0)),
                                            ));
                                            if mods.contains(gdk::ModifierType::BUTTON1_MASK) {
                                                store.arrow_nudge_selection(
                                                    dx as i32,
                                                    dy as i32,
                                                    msnip_core::ArrowNudgeMode::Move,
                                                );
                                                ctx_k.emit("sync", serde_json::json!({}));
                                            }
                                            area.queue_draw();
                                            return glib::Propagation::Stop;
                                        }
                                    }
                                }
                            }

                            let mouse_pos = local_k.borrow().mouse_pos;
                            let (prop, cleared_sel) =
                                handle_key_pressed(key, keycode, mods, mouse_pos, &ctx_k);
                            if cleared_sel {
                                let mut s = local_k.borrow_mut();
                                s.sticky_trail.reset(None);
                                s.target_snap = None;
                                s.last_snap_pt = None;
                                s.spring_gliding = false;
                                if let Some(sel) = store.read(|x| x.selection) {
                                    s.spring.reset(sel);
                                }
                            }
                            if prop == glib::Propagation::Stop {
                                area.queue_draw();
                            }
                            prop
                        });
                        key_ctrl.connect_key_released(move |_, key, keycode, mods| {
                            if CaptureSessionStore::global().read(|s| s.inline_text.is_some()) {
                                return;
                            }
                            let _ = handle_key_released(key, keycode, mods, &ctx_rel);
                            if let Some(a) = area_rel_weak.upgrade() {
                                a.queue_draw();
                            }
                        });
                        win.add_controller(key_ctrl);

                        // Window-level right-click gesture in Capture phase: while inline
                        // text editing, right-click anywhere (including ON the TextView)
                        // ends text input instead of opening GTK's context menu.
                        let rcapture = gtk::GestureClick::new();
                        rcapture.set_button(3);
                        rcapture.set_propagation_phase(gtk::PropagationPhase::Capture);
                        let area_btn = area_weak.clone();
                        let ctx_btn = ctx_win.clone();
                        rcapture.connect_pressed(move |gesture, _n, _x, _y| {
                            let store = CaptureSessionStore::global();
                            if store.read(|s| s.inline_text.is_some()) {
                                cancel_shift_tap_candidate();
                                store.finish_inline_text(true);
                                ctx_btn.emit("sync", serde_json::json!({}));
                                if let Some(a) = area_btn.upgrade() {
                                    a.grab_focus();
                                    a.queue_draw();
                                }
                                gesture.set_state(gtk::EventSequenceState::Claimed);
                            }
                        });
                        win.add_controller(rcapture);

                        let area_act = area_weak.clone();
                        win.connect_is_active_notify(move |w| {
                            if !w.is_active() {
                                reset_modifier_tracking();
                                if let Some(a) = area_act.upgrade() {
                                    a.queue_draw();
                                }
                            }
                        });
                    }

                    let explicit = st.screen_index_explicit;
                    drop(st);
                    if explicit {
                        configure_overlay_window_for(&local, &win);
                    } else {
                        let local_idle = Rc::clone(&local);
                        let area_idle = area_weak.clone();
                        glib::timeout_add_local_once(Duration::from_millis(0), move || {
                            if let Some(a) = area_idle.upgrade() {
                                configure_overlay_window(&local_idle, &a);
                            }
                        });
                    }
                }
            });
        }

        // Grab keyboard focus when mapped so single-key shortcuts & Esc work immediately.
        area.connect_map(|w| {
            w.grab_focus();
            if let Some(win) = w.root().and_then(|r| r.downcast::<gtk::Window>().ok()) {
                gtk::prelude::GtkWindowExt::set_focus(&win, Some(w));
            }
        });

        // 1) Hover motion -> throttled VisualDetector + dynamic GDK cursor + crisp magnifier
        let motion = gtk::EventControllerMotion::new();
        {
            let local = Rc::clone(&local);
            let area_weak = area.downgrade();
            motion.connect_motion(move |_, x, y| {
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                let mut st = local.borrow_mut();
                let screen_index = st.screen_index;
                let pt = clamp_logical_point(map_widget_to_logical(
                    Point::new(x, y),
                    area.width(),
                    area.height(),
                    screen_index,
                ));
                st.mouse_pos = Some(pt);
                if matches!(st.drag_mode, DragMode::None)
                    && CaptureSessionStore::global().is_toolbar_hit(pt.x, pt.y)
                {
                    st.set_cursor(&area, "");
                    area.queue_draw();
                    return;
                }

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
                            let limit = s.desktop.bounds_logical();
                            let scale = s.sampler_scale;
                            let snap_scope = if s.snap_window_only {
                                msnip_core::window_tree::SnapScope::Window
                            } else {
                                msnip_core::window_tree::SnapScope::Element
                            };
                            let win_rects = msnip_core::window_tree::window_snap_rects(
                                &s.windows, pt, snap_scope, &[],
                            );
                            if s.snap_window_only && !win_rects.is_empty() {
                                let mut rects = win_rects.clone();
                                rects.push(limit);
                                let h = AutoSnapHierarchy::new(&rects, None, &[]);
                                h.preferring(win_rects[0])
                            } else {
                                let mut rects =
                                    VisualDetector::detect_visual_rects(pt, limit, &s.sampler, scale);
                                let panels =
                                    VisualDetector::enclosing_panels(pt, limit, &s.sampler, scale, &[]);
                                rects.extend(panels);
                                rects.extend(win_rects);
                                rects.push(limit);
                                AutoSnapHierarchy::new(&rects, None, &[])
                            }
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
                    let cursor =
                        hover_cursor_name(pt, sel, active_tool, eyedropper, cr_pt, selected_ann);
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
                cancel_shift_tap_candidate();
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                let screen_index = local.borrow().screen_index;
                let pt = map_widget_to_logical(
                    Point::new(x, y),
                    area.width(),
                    area.height(),
                    screen_index,
                );
                if CaptureSessionStore::global().is_toolbar_hit(pt.x, pt.y) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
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

        // 1c) Middle-click on snipping area -> Pin selection to screen directly
        //     (Snipaste: Middle click / Ctrl+T = Paste the screenshot to the screen).
        let mclick = gtk::GestureClick::new();
        mclick.set_button(2);
        {
            let area_weak = area.downgrade();
            let ctx_m = ctx.clone();
            mclick.connect_pressed(move |gesture, _, _, _| {
                cancel_shift_tap_candidate();
                let store = CaptureSessionStore::global();
                if store.read(|s| s.inline_text.is_some()) {
                    store.finish_inline_text(true);
                    ctx_m.emit("sync", serde_json::json!({}));
                }
                let has_sel = store.read(|s| s.selection.is_some());
                if has_sel {
                    match store.bake_and_pin() {
                        Ok((_, _, msg)) => ctx_m.emit(
                            "close",
                            serde_json::json!({ "toast": msg, "pinned": true }),
                        ),
                        Err(err) => ctx_m.emit("toast", serde_json::json!({ "text": err })),
                    }
                }
                if let Some(a) = area_weak.upgrade() {
                    a.queue_draw();
                }
                gesture.set_state(gtk::EventSequenceState::Claimed);
            });
        }
        area.add_controller(mclick);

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
                } else {
                    let store = CaptureSessionStore::global();
                    let is_text_mode = active_tool == Some(ToolKind::Text)
                        || store.read(|s| s.selected_text_index().is_some());
                    if active_tool.is_some() || is_text_mode {
                        let delta = if dy < 0.0 { 1.0 } else { -1.0 };
                        if is_text_mode {
                            let cur_fs = store.read(|s| {
                                s.selected_text_index()
                                    .and_then(|i| s.doc.objects().get(i).map(|a| a.style.font_size))
                                    .unwrap_or(s.style.font_size)
                            });
                            store.set_font_size(cur_fs + delta);
                        } else {
                            store.set_stroke(cur_w + delta);
                        }
                        ctx_scroll.emit("sync", serde_json::json!({}));
                        area.queue_draw();
                    }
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
                cancel_shift_tap_candidate();
                let store = CaptureSessionStore::global();
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                let screen_index = local.borrow().screen_index;
                let pt = clamp_logical_point(map_widget_to_logical(
                    Point::new(x, y),
                    area.width(),
                    area.height(),
                    screen_index,
                ));
                if store.is_toolbar_hit(pt.x, pt.y) {
                    gesture.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                area.grab_focus();
                // Clicking outside an active inline text box finishes & commits it,
                // consuming this click so it never starts a new text box or shape.
                if store.read(|s| s.inline_text.is_some()) {
                    store.finish_inline_text(true);
                    local.borrow_mut().drag_mode = DragMode::None;
                    ctx_begin.emit("sync", serde_json::json!({}));
                    area.queue_draw();
                    return;
                }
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
                    let (r, g, b) = store.read(|s| {
                        let cs = s.sampler_scale;
                        s.sampler
                            .sample_rgb((pt.x * cs).round() as i32, (pt.y * cs).round() as i32)
                    });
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

                let now = Instant::now();
                let is_double = st
                    .last_click_time
                    .is_some_and(|prev| now.duration_since(prev).as_millis() < 400);
                st.last_click_time = Some(now);

                let hit_text_idx = store.read(|s| {
                    (0..s.doc.len()).rev().find(|&i| {
                        s.doc.objects().get(i).is_some_and(|a| {
                            matches!(a.payload, AnnotationPayload::Text { .. })
                                && a.hit_test(pt, 4.0)
                        })
                    })
                });

                // Text tool single-click on existing text -> in-place re-edit;
                // No tool double-click on existing text -> in-place re-edit.
                if let Some(tidx) = hit_text_idx
                    && (active_tool == Some(ToolKind::Text)
                        || (is_double && active_tool.is_none()))
                {
                    st.last_click_time = None;
                    store.begin_text_edit_existing(tidx);
                    st.drag_mode = DragMode::None;
                    ctx_begin.emit("sync", serde_json::json!({}));
                    area.queue_draw();
                    return;
                }

                // Check double-click inside selection with no active tool -> Copy & close
                if active_tool.is_none() && sel.contains_point(pt) {
                    if is_double {
                        st.last_click_time = None;
                        st.drag_mode = DragMode::None;
                        match store.bake_and_copy(shift) {
                            Ok(msg) => ctx_begin.emit("close", serde_json::json!({ "toast": msg })),
                            Err(err) => ctx_begin.emit("toast", serde_json::json!({ "text": err })),
                        }
                        return;
                    }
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
                        s.doc.objects().get(sel_idx).and_then(|a| {
                            a.hit_editable_handle(pt, 10.0).map(|h| (h, (**a).clone()))
                        })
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
                        store.begin_text_edit_at(pt, "");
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
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                let (w, h) = (area.width().max(1) as f64, area.height().max(1) as f64);
                let screen_index = local.borrow().screen_index;
                let (sr, fw, fh) = CaptureSessionStore::global().read(|s| {
                    (
                        s.desktop
                            .screen_rect(screen_index)
                            .unwrap_or_else(|| s.desktop.bounds_logical()),
                        s.desktop.logical_width.max(1.0),
                        s.desktop.logical_height.max(1.0),
                    )
                });
                let sx = sr.width / w;
                let sy = sr.height / h;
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
                        let abs_pt = map_widget_to_logical(
                            Point::new(start_x + ox, start_y + oy),
                            area.width(),
                            area.height(),
                            st.screen_index,
                        );
                        let dx = abs_pt.x - last.x;
                        let dy = abs_pt.y - last.y;
                        *last = abs_pt;
                        if dx.abs() > 0.1 || dy.abs() > 0.1 {
                            *moved = true;
                            let idx = *index;
                            store.write_silent(|s| {
                                let limit =
                                    s.selection.unwrap_or_else(|| Rect::new(0.0, 0.0, fw, fh));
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
                        let target = map_widget_to_logical(
                            Point::new(start_x + ox, start_y + oy),
                            area.width(),
                            area.height(),
                            st.screen_index,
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
                        let cur = map_widget_to_logical(
                            Point::new(start_x + ox, start_y + oy),
                            area.width(),
                            area.height(),
                            st.screen_index,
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
                let Some(area) = area_weak.upgrade() else {
                    return;
                };
                let mut st_guard = local.borrow_mut();
                let st = &mut *st_guard;
                let store = CaptureSessionStore::global();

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
                // Global "快捷识字" snip mode: releasing a valid selection runs OCR
                // immediately and closes the overlay (Snipaste OCR hotkey flow).
                let ocr_auto = store.read(|s| {
                    s.ocr_intent && s.selection.is_some_and(|r| r.width >= 2.0 && r.height >= 2.0)
                });
                if ocr_auto {
                    store.write(|s| s.ocr_intent = false);
                    ctx_end.emit("ocr", serde_json::json!({ "shift": false }));
                    ctx_end.emit("close", serde_json::json!({}));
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
                let seq = CaptureSessionStore::global().read(|s| s.visual_seq);
                if seq != st.last_visual_seq {
                    st.last_visual_seq = seq;
                    widget.queue_draw();
                }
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
                let screen_index = st_ref.screen_index;
                CaptureSessionStore::global().read(|session| {
                    let mut dc = DrawContext {
                        session,
                        screen_index,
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

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match name {
            "frameGen" | "sessionRev" => {
                self.local.borrow_mut().reload_if_needed();
                self.area.queue_draw();
            }
            "screenIndex" => {
                let Some(idx) = value.and_then(|v| v.as_u64()) else {
                    return;
                };
                let mut st = self.local.borrow_mut();
                let idx = idx as usize;
                st.screen_index = idx;
                st.screen_index_explicit = true;
                st.frame_gen = u64::MAX;
                st.ann_cache.clear();
                st.drag_mode = DragMode::None;
                st.target_snap = None;
                st.last_snap_pt = None;
                st.mouse_pos = None;
                st.reload_if_needed();
                drop(st);
                configure_overlay_window(&self.local, &self.area);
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
    if !eyedropper && (active_tool.is_none() || active_tool == Some(ToolKind::Text)) {
        let over_text = CaptureSessionStore::global().read(|s| {
            s.doc.objects().iter().any(|a| {
                matches!(a.payload, AnnotationPayload::Text { .. }) && a.hit_test(pt, 4.0)
            })
        });
        if over_text {
            return "text";
        }
    }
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

fn map_widget_to_logical(pt: Point, widget_w: i32, widget_h: i32, screen_index: usize) -> Point {
    let sr = CaptureSessionStore::global().read(|s| {
        s.desktop
            .screen_rect(screen_index)
            .unwrap_or_else(|| s.desktop.bounds_logical())
    });
    Point::new(
        sr.x + pt.x / widget_w.max(1) as f64 * sr.width,
        sr.y + pt.y / widget_h.max(1) as f64 * sr.height,
    )
}

fn clamp_logical_point(pt: Point) -> Point {
    let bounds = CaptureSessionStore::global().read(|s| s.desktop.bounds_logical());
    Point::new(
        pt.x.clamp(0.0, (bounds.width - 0.001).max(0.0)),
        pt.y.clamp(0.0, (bounds.height - 0.001).max(0.0)),
    )
}

fn gdk_monitor_for_index(index: usize) -> Option<gdk::Monitor> {
    let display = gdk::Display::default()?;
    let monitors = display.monitors();
    for i in 0..monitors.n_items() {
        if i as usize == index {
            return monitors.item(i).and_downcast::<gdk::Monitor>();
        }
    }
    None
}

fn configure_overlay_window(local: &Rc<RefCell<LocalSurfaceState>>, area: &gtk::DrawingArea) {
    let Some(root) = area.root() else { return };
    let Ok(win) = root.downcast::<gtk::Window>() else {
        return;
    };
    configure_overlay_window_for(local, &win);
}

fn configure_overlay_window_for(local: &Rc<RefCell<LocalSurfaceState>>, win: &gtk::Window) {
    let mut st = local.borrow_mut();
    let win_ptr = win.as_ptr() as usize;
    if st.layer_shell_configured_win == win_ptr {
        return;
    }
    st.layer_shell_configured_win = win_ptr;
    win.set_transient_for(None::<&gtk::Window>);
    win.set_decorated(false);
    win.set_resizable(true);
    let monitor = gdk_monitor_for_index(st.screen_index);
    if !win.is_realized() && layer_shell_linux::is_runtime_supported() {
        win.unfullscreen();
        let ptr =
            glib::translate::ToGlibPtr::<*mut _>::to_glib_none(&win).0 as *mut std::ffi::c_void;
        let monitor_ptr = monitor.as_ref().map(|m| {
            glib::translate::ToGlibPtr::<*mut _>::to_glib_none(m).0 as *mut std::ffi::c_void
        });
        if layer_shell_linux::try_configure_overlay_window_with_monitor(ptr, monitor_ptr) {
            log::info!(
                "Configured capture overlay #{} via gtk4-layer-shell OVERLAY layer",
                st.screen_index
            );
            return;
        }
    }
    if let Some(m) = monitor {
        win.fullscreen_on_monitor(&m);
    } else {
        win.fullscreen();
    }
}
