//! Real desktop window list model (from KWin / OS window manager) used for
//! window-level auto-snapping, Tab window-vs-element detection toggle, and
//! independent window capture with transparent shadow.

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SnapScope {
    /// Prefer UI element / visual sub-rects inside real windows.
    #[default]
    Element,
    /// Highlight whole windows only (Tab toggles back).
    Window,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Compositor window handle (UUID without braces for KWin `CaptureWindow`).
    pub id: String,
    pub title: String,
    pub app_id: String,
    pub pid: i64,
    /// Window frame rect in global logical coordinates (`frameGeometry`).
    pub frame: Rect,
    /// Client rect excluding titlebar/borders (`clientGeometry`).
    pub client: Rect,
    /// Buffer rect including native shadow margins (`bufferGeometry`).
    pub bounds_with_shadow: Rect,
    pub scale: f64,
    pub stacking_order: i32,
    pub layer: i32,
    pub desktops: Vec<i32>,
}

impl WindowInfo {
    pub fn contains_point(&self, pt: Point, use_client: bool) -> bool {
        let r = if use_client { self.client } else { self.frame };
        r.contains_point(pt)
    }

    /// Checks if point is inside the actual window frame (not its transparent shadow).
    pub fn hit_rect(&self) -> Rect {
        self.frame
    }
}

/// Parses JSON produced by the KWin window-list script:
/// `{ "windows": [...], "activeWindowId": "..." }` or a bare `[...]` array.
/// Filters minimized/hidden/panel/desktop/special-overlay windows and sorts
/// topmost first (`stacking_order` descending).
pub fn parse_windows_json(json: &str) -> Result<(Vec<WindowInfo>, Option<String>), String> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid window list JSON: {e}"))?;
    parse_windows_value(&val)
}

pub fn parse_windows_value(val: &serde_json::Value) -> Result<(Vec<WindowInfo>, Option<String>), String> {
    let (arr, active) = if let Some(a) = val.as_array() {
        (a.clone(), None)
    } else {
        let windows = val
            .get("windows")
            .and_then(|w| w.as_array())
            .cloned()
            .ok_or_else(|| "window list payload missing `windows`".to_owned())?;
        let active = val
            .get("activeWindowId")
            .and_then(|s| s.as_str())
            .map(str::to_owned)
            .filter(|s| !s.is_empty());
        (windows, active)
    };

    let current_desktop = val
        .get("currentDesktop")
        .and_then(|d| d.as_i64())
        .filter(|&n| n > 0)
        .map(|n| n as i32);

    let mut out: Vec<WindowInfo> = Vec::with_capacity(arr.len());
    for w in &arr {
        let id = match w.get("id").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.trim_matches(['{', '}']).to_owned(),
            _ => continue,
        };
        let Some(frame) = rect_from_val(w.get("frame")) else {
            continue;
        };
        if frame.width < 2.0 || frame.height < 2.0 {
            continue;
        }
        let minimized = w.get("minimized").and_then(|v| v.as_bool()).unwrap_or(false);
        let hidden = w.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false);
        let skip_taskbar = w.get("skipTaskbar").and_then(|v| v.as_bool()).unwrap_or(false);
        let normal_window = w.get("normalWindow").and_then(|v| v.as_bool()).unwrap_or(false);
        let dialog = w.get("dialog").and_then(|v| v.as_bool()).unwrap_or(false);
        let app_id = w
            .get("resourceClass")
            .or_else(|| w.get("appId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let layer = w.get("layer").and_then(|v| v.as_i64()).unwrap_or(0) as i32;

        // Skip desktop/panel surfaces and minimized windows.
        if minimized || hidden {
            continue;
        }
        if !normal_window && !dialog {
            continue;
        }
        if skip_taskbar && layer > 2 {
            continue;
        }
        if app_id == "plasmashell" || app_id == "kwin_wayland" || app_id == "kwin" {
            continue;
        }
        let pid = w.get("pid").and_then(|v| v.as_i64()).unwrap_or(0);
        // Never snap to or capture MSnip's own overlay/pin/toast/main surfaces.
        if (pid != 0 && pid == std::process::id() as i64)
            || app_id == "msnip-app"
            || app_id.starts_with("msnip-")
        {
            continue;
        }

        let desktops: Vec<i32> = w
            .get("desktops")
            .and_then(|d| d.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_i64().map(|v| v as i32)).collect())
            .unwrap_or_default();
        // Exclude windows pinned to other virtual desktops (keep sticky/on-all-desktops).
        if let Some(cur) = current_desktop {
            let on_all_desktops = w
                .get("onAllDesktops")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !on_all_desktops && !desktops.is_empty() && !desktops.contains(&cur) {
                continue;
            }
        }

        let client = rect_from_val(w.get("client")).unwrap_or(frame);
        let bounds_with_shadow = rect_from_val(w.get("buf")).unwrap_or(frame);
        out.push(WindowInfo {
            id,
            title: w
                .get("caption")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned(),
            app_id,
            pid: w.get("pid").and_then(|v| v.as_i64()).unwrap_or(0),
            frame,
            client,
            bounds_with_shadow,
            scale: w.get("targetScale").and_then(|v| v.as_f64()).unwrap_or(1.0).max(0.5),
            stacking_order: w.get("stack").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
            layer,
            desktops,
        });
    }
    // Frontmost first; lower layers above higher layers only when stacking agrees.
    out.sort_by(|a, b| {
        b.layer
            .cmp(&a.layer)
            .then_with(|| b.stacking_order.cmp(&a.stacking_order))
    });
    Ok((out, active))
}

fn rect_from_val(v: Option<&serde_json::Value>) -> Option<Rect> {
    let v = v?;
    let x = v.get("x")?.as_f64()?;
    let y = v.get("y")?.as_f64()?;
    let width = v.get("w")?.as_f64()?;
    let h = v.get("h")?.as_f64()?;
    if x.is_finite() && y.is_finite() && width.is_finite() && h.is_finite() && width > 0.0 && h > 0.0 {
        Some(Rect::new(x, y, width, h))
    } else {
        None
    }
}

/// Topmost real application window at `pt` (skips windows from `exclude_app_ids`,
/// e.g. MSnip's own overlay windows).
pub fn frontmost_window_at<'a>(
    windows: &'a [WindowInfo],
    pt: Point,
    exclude_app_ids: &[String],
) -> Option<&'a WindowInfo> {
    windows.iter().find(|w| {
        !exclude_app_ids.iter().any(|id| id.eq_ignore_ascii_case(&w.app_id))
            && !w.app_id.starts_with("io.github.gaoxingxs.msnip")
            && !w.app_id.starts_with("top.xy.msnip")
            && w.contains_point(pt, false)
    })
}

/// Builds window-snap candidate rects for `pt`: inner/topmost window first or
/// outermost first matching `VisualDetector::normalize_hierarchy` expectations
/// (which sorts/normalizes candidates itself). Returns deduplicated rects.
pub fn window_snap_rects(
    windows: &[WindowInfo],
    pt: Point,
    snap_scope: SnapScope,
    exclude_app_ids: &[String],
) -> Vec<Rect> {
    let mut rects = Vec::new();
    for w in windows {
        if exclude_app_ids.iter().any(|id| id.eq_ignore_ascii_case(&w.app_id)) {
            continue;
        }
        if w.app_id.starts_with("io.github.gaoxingxs.msnip") || w.app_id.starts_with("top.xy.msnip") {
            continue;
        }
        if w.contains_point(pt, false) {
            let candidates: Vec<Rect> = match snap_scope {
                SnapScope::Window => vec![w.frame],
                SnapScope::Element => {
                    // Include both inner client rect and outer frame rect for tier stepping.
                    vec![w.client, w.frame]
                }
            };
            for r in candidates {
                if !rects.iter().any(|existing: &Rect| {
                    (existing.x - r.x).abs() < 1.0
                        && (existing.y - r.y).abs() < 1.0
                        && (existing.width - r.width).abs() < 1.0
                        && (existing.height - r.height).abs() < 1.0
                }) {
                    rects.push(r);
                }
            }
            if snap_scope == SnapScope::Window && rects.len() >= 6 {
                break;
            }
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_filters_kwin_windows() {
        let json = r#"{
            "activeWindowId": "{abc}",
            "windows": [
                {"id": "{a}", "caption": "Bottom", "resourceClass": "app.bottom", "pid": 1, "frame": {"x":0,"y":0,"w":500,"h":400}, "client": {"x":0,"y":30,"w":500,"h":370}, "buf": {"x":-20,"y":-20,"w":540,"h":440}, "stack": 1, "layer": 2, "normalWindow": true, "minimized": false, "skipTaskbar": false, "desktops": [1]},
                {"id": "{b}", "caption": "Top", "resourceClass": "app.top", "pid": 2, "frame": {"x":50,"y":50,"w":300,"h":200}, "client": {"x":50,"y":80,"w":300,"h":170}, "stack": 5, "layer": 2, "normalWindow": true, "minimized": false, "skipTaskbar": false, "desktops": [1]},
                {"id": "{m}", "caption": "Min", "resourceClass": "app.min", "frame": {"x":0,"y":0,"w":300,"h":200}, "stack": 6, "minimized": true, "normalWindow": true},
                {"id": "{panel}", "caption": "", "resourceClass": "plasmashell", "frame": {"x":0,"y":0,"w":1920,"h":40}, "stack": 9, "skipTaskbar": true, "layer": 3, "normalWindow": false}
            ]
        }"#;
        let (wins, active) = parse_windows_json(json).unwrap();
        assert_eq!(active.as_deref(), Some("{abc}"));
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].title, "Top");
        assert_eq!(wins[0].id, "b");
        let top = frontmost_window_at(&wins, Point::new(100.0, 100.0), &[]).unwrap();
        assert_eq!(top.title, "Top");
        let rects = window_snap_rects(&wins, Point::new(100.0, 100.0), SnapScope::Window, &[]);
        assert_eq!(rects.len(), 2);
    }

    #[test]
    fn filters_other_virtual_desktops_and_exposes_client_rect() {
        let json = r#"{
            "currentDesktop": 1,
            "windows": [
                {"id": "{cur}", "caption": "Cur", "resourceClass": "app.cur", "pid": 1, "frame": {"x":0,"y":0,"w":500,"h":400}, "client": {"x":0,"y":30,"w":500,"h":370}, "stack": 5, "layer": 2, "normalWindow": true, "desktops": [1]},
                {"id": "{other}", "caption": "Other", "resourceClass": "app.other", "pid": 2, "frame": {"x":10,"y":10,"w":500,"h":400}, "stack": 9, "layer": 2, "normalWindow": true, "desktops": [2]},
                {"id": "{sticky}", "caption": "Sticky", "resourceClass": "app.sticky", "pid": 3, "frame": {"x":0,"y":0,"w":300,"h":200}, "stack": 7, "layer": 2, "normalWindow": true, "onAllDesktops": true, "desktops": [1, 2]}
            ]
        }"#;
        let (wins, _) = parse_windows_json(json).unwrap();
        assert_eq!(wins.len(), 2);
        assert!(wins.iter().all(|w| w.title != "Other"));
        let elem = window_snap_rects(&wins, Point::new(20.0, 50.0), SnapScope::Element, &[]);
        assert!(elem.contains(&Rect::new(0.0, 30.0, 500.0, 370.0)), "client rect included: {elem:?}");
        assert!(elem.contains(&Rect::new(0.0, 0.0, 500.0, 400.0)), "frame rect included: {elem:?}");
    }
}
