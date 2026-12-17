//! Keyboard shortcut dispatch, live draft construction, progressive Escape,
//! and RGBA->Cairo surface conversion for `LinuxCaptureSurface`.

#![cfg(target_os = "linux")]

use std::collections::HashMap;

use msnip_core::{
    Annotation, AnnotationDocument, AnnotationPayload, CanvasAction, CaptureExportFormat, Geometry,
    Point, ToolKind,
};
use msnip_platform::CapturedFrame;
use msnip_ui::CaptureSessionStore;
use nsh_platform_linux::{
    ComponentContext,
    gtk4::{cairo, gdk, glib},
};

pub fn update_draft(tool: ToolKind, start: Point, cur: Point, points: &[Point], shift: bool) {
    CaptureSessionStore::global().write_silent(|s| {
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
                AnnotationPayload::Arrow { from: start, to: end }
            }
            ToolKind::Line => {
                let end = if shift {
                    Geometry::angle_snapped_end(start, cur)
                } else {
                    cur
                };
                AnnotationPayload::Line { from: start, to: end }
            }
            ToolKind::Pen => AnnotationPayload::Pen {
                points: points.to_vec(),
            },
            ToolKind::Highlighter => AnnotationPayload::Highlighter {
                points: points.to_vec(),
            },
            ToolKind::Step => {
                let tail = (start.distance_to(cur) > style.step_badge_radius() + 6.0)
                    .then_some(if shift {
                        Geometry::angle_snapped_end(start, cur)
                    } else {
                        cur
                    });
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

/// Handles capture overlay keyboard events; returns `(Propagation, reset_sticky_trail)`.
pub fn handle_key_pressed(
    key: gdk::Key,
    mods: gdk::ModifierType,
    mouse_pos: Option<Point>,
    ctx: &ComponentContext,
) -> (glib::Propagation, bool) {
    let store = CaptureSessionStore::global();
    let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);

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
                match store.bake_and_quick_save(CaptureExportFormat::Png) {
                    Ok(msg) => ctx.emit("close", serde_json::json!({ "toast": msg })),
                    Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
                }
                return (glib::Propagation::Stop, false);
            }
            _ => {}
        }
    }
    if key == gdk::Key::Shift_L || key == gdk::Key::Shift_R {
        let has_sel = store.read(|s| s.selection.is_some());
        if !has_sel {
            store.write(|s| s.color_format = s.color_format.next());
            ctx.emit("sync", serde_json::json!({}));
            return (glib::Propagation::Stop, false);
        }
    }
    if let Some(ch) = key.to_unicode() {
        if ch == '[' || ch == '-' {
            let w = store.read(|s| s.style.line_width);
            store.set_stroke(w - 1.0);
            ctx.emit("sync", serde_json::json!({}));
            return (glib::Propagation::Stop, false);
        }
        if ch == ']' || ch == '=' {
            let w = store.read(|s| s.style.line_width);
            store.set_stroke(w + 1.0);
            ctx.emit("sync", serde_json::json!({}));
            return (glib::Propagation::Stop, false);
        }
        let token = ch.to_ascii_lowercase().to_string();
        if let Some(action) = CanvasAction::resolve_action(&token, &HashMap::new()) {
            handle_canvas_action(action, shift, mouse_pos, ctx);
            return (glib::Propagation::Stop, false);
        }
    }
    (glib::Propagation::Proceed, false)
}

fn handle_escape_progressive() -> (bool, bool) {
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
) {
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
                    let (r, g, b) = s.sampler.sample_rgb(mp.x as i32, mp.y as i32);
                    s.color_format.format(r, g, b)
                });
                let _ = msnip_platform::write_text_clipboard(color_str.clone());
                ctx.emit(
                    "close",
                    serde_json::json!({ "toast": format!("已复制色值 {color_str}") }),
                );
            }
        }
        CanvasAction::QuickSave => match store.bake_and_quick_save(CaptureExportFormat::Png) {
            Ok(msg) => ctx.emit("close", serde_json::json!({ "toast": msg })),
            Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
        },
        CanvasAction::Pin => match store.bake_and_pin() {
            Ok((_, _, msg)) => ctx.emit("close", serde_json::json!({ "toast": msg, "pinned": true })),
            Err(err) => ctx.emit("toast", serde_json::json!({ "text": err })),
        },
        CanvasAction::Cancel => ctx.emit("close", serde_json::json!({})),
        CanvasAction::Rect => {
            store.select_tool(Some(if shift { ToolKind::Ellipse } else { ToolKind::Rect }));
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
                let _ = msnip_platform::write_text_clipboard(txt.clone());
                ctx.emit("toast", serde_json::json!({ "text": format!("已复制坐标 ({txt})") }));
            }
        }
        _ => {}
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
        let src = &frame.rgba;
        for y in 0..frame.height {
            let src_row = &src[y * frame.width * 4..(y + 1) * frame.width * 4];
            let dst_row = &mut data[y * stride..y * stride + frame.width * 4];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
    }
    Some(surface)
}
