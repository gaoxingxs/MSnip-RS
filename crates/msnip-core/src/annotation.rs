//! 12-tool annotation data model, hit-testing, direct-grab policy, and 8-way /
//! endpoint / step-badge / text / polyline secondary editing handles.
//!
//! 1:1 port of `Annotation.swift` and `AnnotationEditing.swift`.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::geometry::{Geometry, Point, Rect, Size};
use crate::theme::{ANNOTATION_PRESET_COLORS, Rgba, ToolKind};

static NEXT_ANNOTATION_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_annotation_id() -> u64 {
    NEXT_ANNOTATION_ID.fetch_add(1, Ordering::Relaxed)
}

/// Annotation styling (color, stroke width, font size, mosaic/blur strength, capsule text toggle).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnnotationStyle {
    pub color: Rgba,
    pub line_width: f64,
    pub font_size: f64,
    pub mosaic_block_size: f64,
    pub text_capsule: bool,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: ANNOTATION_PRESET_COLORS[0],
            line_width: 3.0,
            font_size: 18.0,
            mosaic_block_size: 10.0,
            text_capsule: false,
        }
    }
}

impl AnnotationStyle {
    pub const STROKE_PRESETS: [f64; 3] = [2.0, 4.0, 7.0];

    #[inline]
    pub fn highlighter_width(self) -> f64 {
        (self.line_width * 4.2).max(14.0)
    }

    #[inline]
    pub fn step_badge_radius(self) -> f64 {
        (9.0 + self.line_width * 1.4).max(12.0)
    }

    #[inline]
    pub fn eraser_radius(self) -> f64 {
        (4.0 + self.line_width * 1.8).max(6.0)
    }
}

/// Geometric payload for the 11 drawable annotation variants (the 12th tool is the segmented eraser).
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationPayload {
    Rect(Rect),
    Ellipse(Rect),
    Arrow { from: Point, to: Point },
    Line { from: Point, to: Point },
    Pen { points: Vec<Point> },
    Highlighter { points: Vec<Point> },
    Step {
        center: Point,
        tail: Option<Point>,
        number: usize,
    },
    Mosaic(Rect),
    GaussianBlur(Rect),
    Spotlight(Rect),
    Text {
        origin: Point,
        content: String,
        measured_size: Size,
    },
}

/// Editable secondary handles for a selected annotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnnotationHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    StartPoint,
    EndPoint,
    StepTail,
    StepRadius,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnnotationHandlePoint {
    pub handle: AnnotationHandle,
    pub point: Point,
}

/// A single immutable-friendly annotation object.
#[derive(Debug, Clone, PartialEq)]
pub struct Annotation {
    pub id: u64,
    pub payload: AnnotationPayload,
    pub style: AnnotationStyle,
}

impl Annotation {
    pub fn new(payload: AnnotationPayload, style: AnnotationStyle) -> Self {
        Self {
            id: next_annotation_id(),
            payload,
            style,
        }
    }

    pub fn with_id(id: u64, payload: AnnotationPayload, style: AnnotationStyle) -> Self {
        Self { id, payload, style }
    }

    pub fn source_tool(&self) -> ToolKind {
        match self.payload {
            AnnotationPayload::Rect(_) => ToolKind::Rect,
            AnnotationPayload::Ellipse(_) => ToolKind::Ellipse,
            AnnotationPayload::Arrow { .. } => ToolKind::Arrow,
            AnnotationPayload::Line { .. } => ToolKind::Line,
            AnnotationPayload::Pen { .. } => ToolKind::Pen,
            AnnotationPayload::Highlighter { .. } => ToolKind::Highlighter,
            AnnotationPayload::Step { .. } => ToolKind::Step,
            AnnotationPayload::Mosaic(_) => ToolKind::Mosaic,
            AnnotationPayload::GaussianBlur(_) => ToolKind::GaussianBlur,
            AnnotationPayload::Spotlight(_) => ToolKind::Spotlight,
            AnnotationPayload::Text { .. } => ToolKind::Text,
        }
    }

    /// Bounding box including stroke/arrowhead padding (for dirty rects and clamping).
    pub fn bounds(&self) -> Rect {
        let pad = self.style.line_width * 0.5 + 2.0;
        match &self.payload {
            AnnotationPayload::Rect(r) | AnnotationPayload::Ellipse(r) => r.inset_by(-pad, -pad),
            AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => *r,
            AnnotationPayload::Line { from, to } => {
                Geometry::normalized_rect(*from, *to).inset_by(-pad, -pad)
            }
            AnnotationPayload::Arrow { from, to } => {
                let extra = pad.max((self.style.line_width * 4.2).max(12.0) * 0.5);
                Geometry::normalized_rect(*from, *to).inset_by(-extra, -extra)
            }
            AnnotationPayload::Pen { points } => Self::polyline_bounds(points, pad),
            AnnotationPayload::Highlighter { points } => {
                Self::polyline_bounds(points, self.style.highlighter_width() * 0.5 + 2.0)
            }
            AnnotationPayload::Step { center, tail, .. } => {
                let r = self.style.step_badge_radius() + 4.0;
                let mut box_r = Rect::new(center.x - r, center.y - r, r * 2.0, r * 2.0);
                if let Some(t) = tail {
                    let tb = Rect::new(t.x - 10.0, t.y - 10.0, 20.0, 20.0);
                    let x0 = box_r.min_x().min(tb.min_x());
                    let y0 = box_r.min_y().min(tb.min_y());
                    let x1 = box_r.max_x().max(tb.max_x());
                    let y1 = box_r.max_y().max(tb.max_y());
                    box_r = Rect::new(x0, y0, x1 - x0, y1 - y0);
                }
                box_r
            }
            AnnotationPayload::Text {
                origin,
                measured_size,
                ..
            } => Rect::new(
                origin.x,
                origin.y,
                measured_size.width.max(20.0),
                measured_size.height.max(20.0),
            )
            .inset_by(-4.0, -2.0),
        }
    }

    fn polyline_bounds(pts: &[Point], pad: f64) -> Rect {
        let Some(&first) = pts.first() else {
            return Rect::ZERO;
        };
        let (mut min_x, mut max_x) = (first.x, first.x);
        let (mut min_y, mut max_y) = (first.y, first.y);
        for p in pts {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y).inset_by(-pad, -pad)
    }

    /// True if too small to keep (prevents accidental click ghosts; steps never degenerate).
    pub fn is_trivial(&self) -> bool {
        match &self.payload {
            AnnotationPayload::Rect(r)
            | AnnotationPayload::Ellipse(r)
            | AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => r.width < 3.0 || r.height < 3.0,
            AnnotationPayload::Arrow { from, to } | AnnotationPayload::Line { from, to } => {
                from.distance_to(*to) < 4.0
            }
            AnnotationPayload::Pen { points } | AnnotationPayload::Highlighter { points } => {
                points.len() < 2
            }
            AnnotationPayload::Step { .. } => false,
            AnnotationPayload::Text { content, .. } => content.trim().is_empty(),
        }
    }

    pub fn hit_test(&self, p: Point, tolerance: f64) -> bool {
        let half_w = self.style.line_width * 0.5 + tolerance;
        match &self.payload {
            AnnotationPayload::Rect(r) => {
                let outer = r.inset_by(-half_w, -half_w);
                let inner = r.inset_by(half_w, half_w);
                if inner.width <= 0.0 || inner.height <= 0.0 {
                    outer.contains_point(p)
                } else {
                    outer.contains_point(p) && !inner.contains_point(p)
                }
            }
            AnnotationPayload::Ellipse(r) => Geometry::hit_ellipse(p, *r, false, half_w),
            AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => r.inset_by(-tolerance, -tolerance).contains_point(p),
            AnnotationPayload::Line { from, to } | AnnotationPayload::Arrow { from, to } => {
                Geometry::distance_to_segment(p, *from, *to) <= half_w
            }
            AnnotationPayload::Pen { points } => {
                Geometry::distance_to_polyline(p, points) <= half_w
            }
            AnnotationPayload::Highlighter { points } => {
                Geometry::distance_to_polyline(p, points)
                    <= self.style.highlighter_width() * 0.5 + tolerance
            }
            AnnotationPayload::Step { center, tail, .. } => {
                if p.distance_to(*center) <= self.style.step_badge_radius() + tolerance {
                    return true;
                }
                if let Some(t) = tail
                    && Geometry::distance_to_segment(p, *center, *t) <= half_w
                {
                    return true;
                }
                false
            }
            AnnotationPayload::Text { .. } => self.bounds().contains_point(p),
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match &mut self.payload {
            AnnotationPayload::Rect(r)
            | AnnotationPayload::Ellipse(r)
            | AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => {
                *r = r.offset_by(dx, dy);
            }
            AnnotationPayload::Arrow { from, to } | AnnotationPayload::Line { from, to } => {
                from.x += dx;
                from.y += dy;
                to.x += dx;
                to.y += dy;
            }
            AnnotationPayload::Pen { points } | AnnotationPayload::Highlighter { points } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            AnnotationPayload::Step { center, tail, .. } => {
                center.x += dx;
                center.y += dy;
                if let Some(t) = tail {
                    t.x += dx;
                    t.y += dy;
                }
            }
            AnnotationPayload::Text { origin, .. } => {
                origin.x += dx;
                origin.y += dy;
            }
        }
    }
}
