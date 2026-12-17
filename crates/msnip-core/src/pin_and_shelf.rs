//! Desktop Pin magnetic snapping / aspect-locked resizing geometry, Top Shelf
//! models, Capture History limit policy, and Toast duration policy.
//!
//! 1:1 port of `ImageTransform` pin geometry, `CaptureHistoryLimitPolicy`,
//! `ToastDurationPolicy`, and `Shelf` models from `MSnipCore`.

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Rect, Size};

/// 8 edges/corners of a desktop Pin window for proportional resizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinResizeEdge {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

/// Pure geometric transforms for floating desktop Pin windows (top-left origin).
pub struct PinTransform;

impl PinTransform {
    /// Independently magnetically snaps X/Y edges to sibling pins and visible screen bounds.
    pub fn snap_pin_origin(
        proposed: Point,
        size: Size,
        sibling_frames: &[Rect],
        visible_bounds: Rect,
        threshold: f64,
    ) -> Point {
        if threshold <= 0.0 {
            return proposed;
        }
        let mut x_targets = Vec::with_capacity(2 + sibling_frames.len() * 2);
        let mut y_targets = Vec::with_capacity(2 + sibling_frames.len() * 2);
        x_targets.push(visible_bounds.min_x());
        x_targets.push(visible_bounds.max_x());
        y_targets.push(visible_bounds.min_y());
        y_targets.push(visible_bounds.max_y());
        for sib in sibling_frames {
            x_targets.push(sib.min_x());
            x_targets.push(sib.max_x());
            y_targets.push(sib.min_y());
            y_targets.push(sib.max_y());
        }

        let mut best_dx = 0.0;
        let mut min_abs_dx = threshold + 0.001;
        let cur_min_x = proposed.x;
        let cur_max_x = proposed.x + size.width;
        for tx in x_targets {
            let d_left = tx - cur_min_x;
            if d_left.abs() < min_abs_dx {
                min_abs_dx = d_left.abs();
                best_dx = d_left;
            }
            let d_right = tx - cur_max_x;
            if d_right.abs() < min_abs_dx {
                min_abs_dx = d_right.abs();
                best_dx = d_right;
            }
        }

        let mut best_dy = 0.0;
        let mut min_abs_dy = threshold + 0.001;
        let cur_min_y = proposed.y;
        let cur_max_y = proposed.y + size.height;
        for ty in y_targets {
            let d_top = ty - cur_min_y;
            if d_top.abs() < min_abs_dy {
                min_abs_dy = d_top.abs();
                best_dy = d_top;
            }
            let d_bottom = ty - cur_max_y;
            if d_bottom.abs() < min_abs_dy {
                min_abs_dy = d_bottom.abs();
                best_dy = d_bottom;
            }
        }

        Point::new(proposed.x + best_dx, proposed.y + best_dy)
    }

    /// Computes initial fitted frame & zoom inside `visible_bounds` (auto-fits oversized pins).
    pub fn fitted_pin_rect(
        base_size: Size,
        visible_bounds: Rect,
        preferred_origin: Option<Point>,
        cascade_offset: Point,
        margin_x: f64,
        margin_y: f64,
    ) -> (Rect, f64) {
        let bw = base_size.width.max(8.0);
        let bh = base_size.height.max(8.0);
        let avail_w = (visible_bounds.width - margin_x * 2.0).max(80.0);
        let avail_h = (visible_bounds.height - margin_y * 2.0).max(80.0);
        let exceeds = bw > (visible_bounds.width - 24.0) || bh > (visible_bounds.height - 48.0);
        let should_fit = preferred_origin.is_none() || exceeds;

        let zoom = if should_fit {
            (avail_w / bw).min(avail_h / bh).min(1.0)
        } else {
            1.0
        };
        let w = (bw * zoom).round().max(24.0);
        let h = (bh * zoom).round().max(24.0);

        let (ox, oy) = if let Some(pref) = preferred_origin
            && zoom >= 0.999
        {
            (pref.x, pref.y)
        } else {
            let mut x = visible_bounds.mid_x() - w * 0.5 + cascade_offset.x;
            let mut y = visible_bounds.mid_y() - h * 0.5 + cascade_offset.y;
            let pad_x = ((visible_bounds.width - w) * 0.5).clamp(0.0, 16.0);
            let pad_y = ((visible_bounds.height - h) * 0.5).clamp(0.0, 16.0);
            let min_x = visible_bounds.min_x() + pad_x;
            let max_x = visible_bounds.max_x() - w - pad_x;
            let min_y = visible_bounds.min_y() + pad_y;
            let max_y = visible_bounds.max_y() - h - pad_y;
            x = if min_x <= max_x {
                x.clamp(min_x, max_x)
            } else {
                visible_bounds.mid_x() - w * 0.5
            };
            y = if min_y <= max_y {
                y.clamp(min_y, max_y)
            } else {
                visible_bounds.mid_y() - h * 0.5
            };
            (x, y)
        };
        (Rect::new(ox, oy, w, h), zoom)
    }

    /// Proportional pin resize from any of the 8 edges/corners (top-left origin),
    /// locking the opposite edge/corner to prevent jitter.
    pub fn resized_pin_frame(
        edge: PinResizeEdge,
        initial: Rect,
        base_size: Size,
        delta: Point,
        min_zoom: f64,
        max_zoom: f64,
    ) -> (Rect, f64) {
        let bw = base_size.width.max(8.0);
        let bh = base_size.height.max(8.0);
        let init_zoom = (initial.width / bw).max(0.01);

        let proposed_zoom = match edge {
            PinResizeEdge::Right => (initial.width + delta.x) / bw,
            PinResizeEdge::Left => (initial.width - delta.x) / bw,
            PinResizeEdge::Bottom => (initial.height + delta.y) / bh,
            PinResizeEdge::Top => (initial.height - delta.y) / bh,
            PinResizeEdge::TopLeft
            | PinResizeEdge::TopRight
            | PinResizeEdge::BottomLeft
            | PinResizeEdge::BottomRight => {
                let sx = if matches!(edge, PinResizeEdge::TopRight | PinResizeEdge::BottomRight) {
                    1.0
                } else {
                    -1.0
                };
                let sy = if matches!(edge, PinResizeEdge::BottomLeft | PinResizeEdge::BottomRight) {
                    1.0
                } else {
                    -1.0
                };
                let vx = sx * bw;
                let vy = sy * bh;
                let denom = (vx * vx + vy * vy).max(1.0);
                init_zoom + (delta.x * vx + delta.y * vy) / denom
            }
        };

        let clamped_zoom = proposed_zoom.clamp(min_zoom, max_zoom);
        let new_w = (bw * clamped_zoom).round().max(24.0);
        let new_h = (bh * clamped_zoom).round().max(24.0);

        let origin_x = match edge {
            PinResizeEdge::Left | PinResizeEdge::TopLeft | PinResizeEdge::BottomLeft => {
                initial.max_x() - new_w
            }
            PinResizeEdge::Right | PinResizeEdge::TopRight | PinResizeEdge::BottomRight => {
                initial.min_x()
            }
            PinResizeEdge::Top | PinResizeEdge::Bottom => initial.mid_x() - new_w * 0.5,
        };
        let origin_y = match edge {
            PinResizeEdge::Top | PinResizeEdge::TopLeft | PinResizeEdge::TopRight => {
                initial.max_y() - new_h
            }
            PinResizeEdge::Bottom | PinResizeEdge::BottomLeft | PinResizeEdge::BottomRight => {
                initial.min_y()
            }
            PinResizeEdge::Left | PinResizeEdge::Right => initial.mid_y() - new_h * 0.5,
        };
        (Rect::new(origin_x, origin_y, new_w, new_h), clamped_zoom)
    }
}

/// Persisted capture history metadata (full image stays on disk until requested).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureHistoryEntry {
    pub id: String,
    pub created_at_ms: u64,
    pub pixel_width: usize,
    pub pixel_height: usize,
    pub scale_factor: f64,
    pub file_name: String,
    #[serde(default)]
    pub is_collage: bool,
}

impl CaptureHistoryEntry {
    pub fn thumb_file_name(&self) -> String {
        format!("thumb-{}.png", self.id)
    }
}

/// Bounded history ring policy (`0..=200`, default 15, step 5).
pub struct CaptureHistoryLimitPolicy;

impl CaptureHistoryLimitPolicy {
    pub const DEFAULT_LIMIT: usize = 15;
    pub const MAX_LIMIT: usize = 200;
    pub const STEP_SIZE: usize = 5;

    pub fn clamped(value: usize) -> usize {
        value.min(Self::MAX_LIMIT)
    }

    pub fn stepped(value: usize, delta: i32) -> usize {
        let cur = Self::clamped(value) as i32;
        let next = cur + delta * Self::STEP_SIZE as i32;
        next.clamp(0, Self::MAX_LIMIT as i32) as usize
    }

    pub fn parse(raw: &str, fallback: usize) -> usize {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return 0;
        }
        match trimmed.parse::<usize>() {
            Ok(v) => Self::clamped(v),
            Err(_) => Self::clamped(fallback),
        }
    }
}

/// Floating toast hold duration policy (`0.0..=30.0` seconds, symmetric 0.5s / 1.0s step).
pub struct ToastDurationPolicy;

impl ToastDurationPolicy {
    pub const DEFAULT_SECONDS: f64 = 2.0;
    pub const MAX_SECONDS: f64 = 30.0;

    pub fn clamped(seconds: f64) -> f64 {
        if !seconds.is_finite() {
            return Self::DEFAULT_SECONDS;
        }
        let bounded = seconds.clamp(0.0, Self::MAX_SECONDS);
        let rounded = (bounded * 10.0).round() / 10.0;
        if rounded < 0.05 { 0.0 } else { rounded }
    }

    pub fn stepped(seconds: f64, delta: i32) -> f64 {
        let mut cur = Self::clamped(seconds);
        if delta == 0 {
            return cur;
        }
        let dir = if delta > 0 { 1.0 } else { -1.0 };
        for _ in 0..delta.abs() {
            let inc = if dir > 0.0 {
                if cur < 5.0 - 0.001 { 0.5 } else { 1.0 }
            } else if cur <= 5.0 + 0.001 {
                0.5
            } else {
                1.0
            };
            cur = Self::clamped(cur + dir * inc);
        }
        cur
    }

    pub fn parse(raw: &str, fallback: f64) -> f64 {
        let cleaned = raw
            .trim()
            .replace(['s', 'S'], "")
            .replace('秒', "");
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return 0.0;
        }
        match trimmed.parse::<f64>() {
            Ok(v) if v.is_finite() => Self::clamped(v),
            _ => Self::clamped(fallback),
        }
    }

    pub fn resolved_hold_seconds(
        configured: f64,
        is_interactive: bool,
        keep_when_muted: bool,
    ) -> Option<f64> {
        let base = Self::clamped(configured);
        if base <= 0.0 {
            if !keep_when_muted {
                return None;
            }
            return Some(if is_interactive { 5.0 } else { 2.3 });
        }
        Some(if is_interactive {
            base.max((base * 2.0).min(12.0))
        } else {
            base
        })
    }

    pub fn pending_delay_seconds(configured: f64) -> f64 {
        if Self::clamped(configured) > 0.0 {
            0.0
        } else {
            0.8
        }
    }
}

/// Top Shelf display & trigger mode (exact parity with `TopShelfTriggerMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TopShelfTriggerMode {
    #[default]
    TopEdgeHover,
    ManualOnly,
    AlwaysShown,
}

impl TopShelfTriggerMode {
    pub const ALL: [Self; 3] = [Self::TopEdgeHover, Self::ManualOnly, Self::AlwaysShown];
}

/// Quick-access corner preview card mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum QuickAccessDisplayMode {
    Off,
    SaveOnly,
    #[default]
    SaveAndCapture,
}

/// Custom non-screenshot items pinned onto the 98pt Top Shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShelfCustomItemKind {
    File,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShelfCustomItem {
    pub id: String,
    pub kind: ShelfCustomItemKind,
    pub created_at_ms: u64,
    pub title: String,
    pub file_path: Option<String>,
    pub text_content: Option<String>,
}
