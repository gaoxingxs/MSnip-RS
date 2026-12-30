//! Keyboard shortcut dispatch, live draft construction, progressive Escape,
//! and RGBA->Cairo surface conversion for `LinuxCaptureSurface`.

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::time::{Duration, Instant};

use msnip_core::{
    Annotation, AnnotationDocument, AnnotationPayload, CanvasAction, Geometry, Point, RgbSampler,
    ToolKind,
};
use msnip_platform::CapturedFrame;
use msnip_ui::CaptureSessionStore;
use nsh_platform_linux::{
    ComponentContext,
    gtk4::{cairo, gdk, glib},
};

pub fn update_draft(tool: ToolKind, start: Point, cur: Point, points: &[Point], shift: bool) {
    update_draft_on(
        CaptureSessionStore::global(),
        tool,
        start,
        cur,
        points,
        shift,
    );
}

pub fn update_draft_on(
    store: &CaptureSessionStore,
    tool: ToolKind,
    start: Point,
    cur: Point,
    points: &[Point],
    shift: bool,
) {
    store.write_silent(|s| {
        let style = s.style;
        let payload = match tool {
            ToolKind::Rect => {
                let end = if shift {
                    Geometry::square_constrained_end(start, cur)
                } else {
                    cur
                };
                AnnotationPayload::Rect(Geometry::normalized_rect(start, end))
            }
            ToolKind::Ellipse => {
                let end = if shift {
                    Geometry::square_constrained_end(start, cur)
                } else {
                    cur
                };
                AnnotationPayload::Ellipse(Geometry::normalized_rect(start, end))
            }
            ToolKind::Spotlight => {
                AnnotationPayload::Spotlight(Geometry::normalized_rect(start, cur))
            }
            ToolKind::Arrow => {
                let end = if shift {
                    Geometry::angle_snapped_end(start, cur)
                } else {
                    cur
                };
                AnnotationPayload::Arrow {
                    from: start,
                    to: end,
                }
            }
            ToolKind::Line => {
                let end = if shift {
                    Geometry::angle_snapped_end(start, cur)
                } else {
                    cur
                };
                AnnotationPayload::Line {
                    from: start,
                    to: end,
                }
            }
            ToolKind::Pen => AnnotationPayload::Pen {
                points: points.to_vec(),
            },
            ToolKind::Highlighter => AnnotationPayload::Highlighter {
                points: points.to_vec(),
            },
            ToolKind::Step => {
                let tail = (start.distance_to(cur) > style.step_badge_radius() + 6.0).then_some(
                    if shift {
                        Geometry::angle_snapped_end(start, cur)
                    } else {
                        cur
                    },
                );
                AnnotationPayload::Step {
                    center: start,
                    tail,
                    number: s.doc.next_step_number(),
                }
            }
            ToolKind::Mosaic => AnnotationPayload::Mosaic(Geometry::normalized_rect(start, cur)),
            ToolKind::GaussianBlur => {
                AnnotationPayload::GaussianBlur(Geometry::normalized_rect(start, cur))
            }
            ToolKind::Text | ToolKind::Eraser => return,
        };
        s.draft = Some(Annotation::new(payload, style));
    });
}

/// Tracks a clean press-and-release tap of a standalone Shift key (matching the
/// macOS reference: ONLY releasing Shift with no other key pressed in between and
/// within 600ms cycles HEX/RGB/HSL/HSV). Pressing Shift never switches format and
/// never swallows Shift, so Shift+click / Shift+R / square-constrain all work.
pub struct ShiftTapTracker {
    left_down: bool,
    right_down: bool,
    candidate: bool,
    pressed_at: Option<Instant>,
}

impl Default for ShiftTapTracker {
    fn default() -> Self {
        Self {
            left_down: false,
            right_down: false,
            candidate: false,
            pressed_at: None,
        }
    }
}

impl ShiftTapTracker {
    pub fn on_shift_pressed(&mut self, right: bool, other_mods: bool, now: Instant) {
        if !self.left_down && !self.right_down {
            self.candidate = !other_mods;
            self.pressed_at = Some(now);
        } else if other_mods {
            self.candidate = false;
        }
        if right {
            self.right_down = true;
        } else {
            self.left_down = true;
        }
    }

    pub fn cancel_candidate(&mut self) {
        self.candidate = false;
    }

    pub fn on_non_shift_key(&mut self) {
        self.cancel_candidate();
    }

    pub fn on_shift_released(&mut self, right: bool, now: Instant) -> bool {
        if right {
            self.right_down = false;
        } else {
            self.left_down = false;
        }
        if !self.left_down && !self.right_down {
            let tapped = self.candidate
                && self
                    .pressed_at
                    .is_some_and(|t| now.duration_since(t) <= Duration::from_millis(600));
            self.candidate = false;
            self.pressed_at = None;
            return tapped;
        }
        false
    }
}

thread_local! {
    static SHIFT_TAP: RefCell<ShiftTapTracker> = RefCell::new(ShiftTapTracker::default());
}

/// Cancels a pending Shift-tap candidate (e.g. on mouse press during Shift+drag)
/// without touching physical Shift key state.
pub fn cancel_shift_tap_candidate() {
    SHIFT_TAP.with(|t| t.borrow_mut().cancel_candidate());
}

fn cycle_color_format(ctx: &ComponentContext) {
    let next = CaptureSessionStore::global().write(|s| {
        s.color_format = s.color_format.next();
        s.color_format
    });
    let _ = msnip_platform::ConfigStore::global().update(|c| c.color_copy_format = next);
    ctx.emit("sync", serde_json::json!({}));
}

/// Key-release handler for capture overlay window. Returns `Propagation`.
pub fn handle_key_released(
    key: gdk::Key,
    _mods: gdk::ModifierType,
    ctx: &ComponentContext,
) -> glib::Propagation {
    if key != gdk::Key::Shift_L && key != gdk::Key::Shift_R {
        return glib::Propagation::Proceed;
    }
    let tapped = SHIFT_TAP.with(|t| {
        t.borrow_mut()
            .on_shift_released(key == gdk::Key::Shift_R, Instant::now())
    });
    if tapped {
        cycle_color_format(ctx);
    }
    glib::Propagation::Proceed
}

/// Handles capture overlay keyboard events; returns `(Propagation, reset_sticky_trail)`.
pub fn handle_key_pressed(
    key: gdk::Key,
    mods: gdk::ModifierType,
    mouse_pos: Option<Point>,
    ctx: &ComponentContext,
) -> (glib::Propagation, bool) {
    let store = CaptureSessionStore::global();
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = mods.contains(gdk::ModifierType::ALT_MASK);
    let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);

    if key == gdk::Key::Shift_L || key == gdk::Key::Shift_R {
        let other_mods = ctrl || alt || mods.contains(gdk::ModifierType::SUPER_MASK);
        SHIFT_TAP.with(|t| {
            t.borrow_mut()
                .on_shift_pressed(key == gdk::Key::Shift_R, other_mods, Instant::now())
        });
        return (glib::Propagation::Proceed, false);
    }
    SHIFT_TAP.with(|t| t.borrow_mut().on_non_shift_key());

    if key == gdk::Key::Tab && !ctrl && !alt && !mods.contains(gdk::ModifierType::SUPER_MASK) {
        cycle_color_format(ctx);
        return (glib::Propagation::Stop, false);
    }
    if key == gdk::Key::Escape {
        let (closed, cleared_sel) = handle_escape_progressive();
        ctx.emit("sync", serde_json::json!({}));
        if closed {
            ctx.emit("close", serde_json::json!({}));
        }
        return (glib::Propagation::Stop, cleared_sel);
    }
    if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
        match store.bake_and_copy(shift) {
            Ok(msg) => ctx.emit("close", serde_json::json!({ "toast": msg })),
            Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
        }
        return (glib::Propagation::Stop, false);
    }
    if key == gdk::Key::Delete || key == gdk::Key::BackSpace {
        store.delete_selected();
        ctx.emit("sync", serde_json::json!({}));
        return (glib::Propagation::Stop, false);
    }
    if ctrl {
        match key.to_unicode().map(|c| c.to_ascii_lowercase()) {
            Some('c') => {
                handle_canvas_action(CanvasAction::Copy, shift, mouse_pos, ctx);
                return (glib::Propagation::Stop, false);
            }
            Some('z') if shift => {
                store.redo();
                ctx.emit("sync", serde_json::json!({}));
                return (glib::Propagation::Stop, false);
            }
            Some('z') => {
                store.undo();
                ctx.emit("sync", serde_json::json!({}));
                return (glib::Propagation::Stop, false);
            }
            Some('y') => {
                store.redo();
                ctx.emit("sync", serde_json::json!({}));
                return (glib::Propagation::Stop, false);
            }
            Some('d') => {
                store.duplicate_selected();
                ctx.emit("sync", serde_json::json!({}));
                return (glib::Propagation::Stop, false);
            }
            Some('s') => {
                // Quick-save IN PLACE: never closes the capture overlay, on success OR failure.
                let fmt = msnip_platform::ConfigStore::global()
                    .snapshot()
                    .export_image_format;
                match store.bake_and_quick_save(fmt) {
                    Ok(msg) => ctx.emit("toast", serde_json::json!({ "text": format!("{msg} · 截图保留，可继续标注") })),
                    Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
                }
                return (glib::Propagation::Stop, false);
            }
            // Unhandled Ctrl+key combos must never fall through into bare-letter
            // tool shortcuts (previously Ctrl+R switched to Rect, Ctrl+A to Arrow).
            _ => return (glib::Propagation::Proceed, false),
        }
    }
    if alt {
        return (glib::Propagation::Proceed, false);
    }
    if let Some(ch) = key.to_unicode() {
        if ch == '[' || ch == '-' {
            let w = store.read(|s| s.style.line_width);
            store.set_stroke(w - 1.0);
            ctx.emit("sync", serde_json::json!({}));
            return (glib::Propagation::Stop, false);
        }
        if ch == ']' || ch == '=' || ch == '+' {
            let w = store.read(|s| s.style.line_width);
            store.set_stroke(w + 1.0);
            ctx.emit("sync", serde_json::json!({}));
            return (glib::Propagation::Stop, false);
        }
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        if cfg.hotkeys_enabled {
            let token = ch.to_ascii_lowercase().to_string();
            if let Some(action) = CanvasAction::resolve_action(&token, &cfg.custom_canvas_keys) {
                let handled = handle_canvas_action(action, shift, mouse_pos, ctx);
                return (
                    if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed },
                    false,
                );
            }
        }
    }
    (glib::Propagation::Proceed, false)
}

pub fn handle_escape_progressive() -> (bool, bool) {
    CaptureSessionStore::global().write(|s| {
        if s.eyedropper_active {
            s.eyedropper_active = false;
            return (false, false);
        }
        if s.active_tool.is_some() {
            s.active_tool = None;
            s.draft = None;
            return (false, false);
        }
        if s.selection.is_some() {
            s.selection = None;
            s.doc = AnnotationDocument::new();
            s.selected_annotation = None;
            return (false, true);
        }
        (true, false)
    })
}

fn handle_canvas_action(
    action: CanvasAction,
    shift: bool,
    mouse_pos: Option<Point>,
    ctx: &ComponentContext,
) -> bool {
    let store = CaptureSessionStore::global();
    match action {
        CanvasAction::Copy => {
            let has_sel = store.read(|s| s.selection.is_some());
            if has_sel {
                match store.bake_and_copy(shift) {
                    Ok(msg) => ctx.emit("close", serde_json::json!({ "toast": msg })),
                    Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
                }
            } else if let Some(mp) = mouse_pos {
                let color_str = store.read(|s| {
                    let cs = s.sampler_scale;
                    let (r, g, b) = s
                        .sampler
                        .sample_rgb((mp.x * cs).round() as i32, (mp.y * cs).round() as i32);
                    s.color_format.format(r, g, b)
                });
                match msnip_platform::write_text_clipboard(color_str.clone()) {
                    Ok(()) => ctx.emit(
                        "close",
                        serde_json::json!({ "toast": format!("已复制色值 {color_str}") }),
                    ),
                    Err(e) => ctx.emit("toast", serde_json::json!({ "text": format!("复制色值失败: {e}") })),
                }
            } else {
                ctx.emit("toast", serde_json::json!({ "text": "请先框选截图区域" }));
            }
        }
        CanvasAction::Ocr => {
            // Handled by UI (`capture_overlay_view` native event): runs OCR on T,
            // LaTeX formula recognition on Shift+T (matching reference behavior).
            ctx.emit("ocr", serde_json::json!({ "shift": shift }));
        }
        CanvasAction::QuickSave => {
            // In-place quick save: NEVER exits capture on 's' (neither on Ok nor Err).
            let fmt = msnip_platform::ConfigStore::global()
                .snapshot()
                .export_image_format;
            match store.bake_and_quick_save(fmt) {
                Ok(msg) => ctx.emit("toast", serde_json::json!({ "text": format!("{msg} · 截图保留，可继续标注") })),
                Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
            }
        }
        CanvasAction::Pin => match store.bake_and_pin() {
            Ok((_, _, msg)) => {
                ctx.emit("close", serde_json::json!({ "toast": msg, "pinned": true }))
            }
            Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
        },
        CanvasAction::Cancel => ctx.emit("close", serde_json::json!({})),
        CanvasAction::Rect => {
            store.select_tool(Some(if shift {
                ToolKind::Ellipse
            } else {
                ToolKind::Rect
            }));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Arrow => {
            store.select_tool(Some(ToolKind::Arrow));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Pen => {
            store.select_tool(Some(if shift {
                ToolKind::Highlighter
            } else {
                ToolKind::Pen
            }));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Text => {
            store.select_tool(Some(ToolKind::Text));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Step => {
            store.select_tool(Some(ToolKind::Step));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Mosaic => {
            store.select_tool(Some(if shift {
                ToolKind::GaussianBlur
            } else {
                ToolKind::Mosaic
            }));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Eraser => {
            store.select_tool(Some(ToolKind::Eraser));
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::TextCapsule => {
            store.toggle_text_capsule();
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::CornerRadius => {
            store.cycle_corner_radius();
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::BackdropOrCoord => {
            store.cycle_backdrop();
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Watermark => {
            store.cycle_watermark();
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Caliper => {
            store.write(|s| s.caliper_enabled = !s.caliper_enabled);
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::Eyedropper => {
            store.write(|s| s.eyedropper_active = !s.eyedropper_active);
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::ToggleMagnifier => {
            store.write(|s| s.magnifier_enabled = !s.magnifier_enabled);
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::ToggleAutoSnap => {
            store.write(|s| s.auto_snap_enabled = !s.auto_snap_enabled);
            ctx.emit("sync", serde_json::json!({}));
        }
        CanvasAction::CopyCoord => {
            if let Some(mp) = mouse_pos {
                let txt = format!("{}, {}", mp.x.round() as i32, mp.y.round() as i32);
                match msnip_platform::write_text_clipboard(txt.clone()) {
                    Ok(()) => ctx.emit(
                        "toast",
                        serde_json::json!({ "text": format!("已复制坐标 ({txt})") }),
                    ),
                    Err(e) => ctx.emit("toast", serde_json::json!({ "text": format!("复制坐标失败: {e}") })),
                }
            }
        }
        // Unimplemented actions are not advertised or bound on the canvas: let
        // the key pass through normally instead of swallowing it as a dead key.
        CanvasAction::Translate
        | CanvasAction::LongShot
        | CanvasAction::Record
        | CanvasAction::SnapWindow
        | CanvasAction::ToggleTips => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_tap_only_cycles_on_clean_quick_release_without_other_keys() {
        let base = Instant::now();

        // 1) Clean standalone tap: press -> release 120ms later cycles once.
        let mut t = ShiftTapTracker::default();
        t.on_shift_pressed(false, false, base);
        assert!(t.on_shift_released(false, base + Duration::from_millis(120)));

        // 2) Shift+R shortcut combo: other key pressed between press & release -> NO cycle.
        let mut t = ShiftTapTracker::default();
        t.on_shift_pressed(false, false, base);
        t.on_non_shift_key();
        assert!(!t.on_shift_released(false, base + Duration::from_millis(120)));

        // 3) Long Shift hold for square/angle constraint (>600ms) -> NO cycle.
        let mut t = ShiftTapTracker::default();
        t.on_shift_pressed(false, false, base);
        assert!(!t.on_shift_released(false, base + Duration::from_millis(1500)));

        // 4) Ctrl+Shift chord -> NO cycle.
        let mut t = ShiftTapTracker::default();
        t.on_shift_pressed(false, true, base);
        assert!(!t.on_shift_released(false, base + Duration::from_millis(100)));

        // 5) Shift+mouse drag within 600ms -> pointer cancels candidate, NO cycle.
        let mut t = ShiftTapTracker::default();
        t.on_shift_pressed(false, false, base);
        t.cancel_candidate();
        assert!(!t.on_shift_released(false, base + Duration::from_millis(100)));
    }
}

pub fn rgba_to_cairo_surface(frame: &CapturedFrame) -> Option<cairo::ImageSurface> {
    let w = frame.width as i32;
    let h = frame.height as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).ok()?;
    let stride = surface.stride() as usize;
    {
        let mut data = surface.data().ok()?;
        msnip_platform::swizzle_rgba_to_bgra_opaque(
            &frame.rgba,
            frame.width,
            frame.height,
            &mut data,
            stride,
        );
    }
    Some(surface)
}
