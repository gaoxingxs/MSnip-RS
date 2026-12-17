//! Secondary editing handles, direct-grab policy, clamped translation, and
//! proportional/flip-over resizing for all 12 annotation tools.
//!
//! 1:1 port of `AnnotationEditing.swift`.

use crate::annotation::{Annotation, AnnotationHandle, AnnotationHandlePoint, AnnotationPayload};
use crate::geometry::{Geometry, Point, Rect, Size};
use crate::theme::ToolKind;

impl Annotation {
    /// PixPin-style direct-grab rule: clicking an existing annotation grabs & moves it
    /// without deselecting the active tool (except eraser / freehand pen / underlying redact).
    pub fn can_directly_grab(
        &self,
        active_tool: Option<ToolKind>,
        is_selected: bool,
        modifier_held: bool,
    ) -> bool {
        if active_tool == Some(ToolKind::Eraser) {
            return false;
        }
        if is_selected || active_tool.is_none() || modifier_held {
            return true;
        }
        if matches!(active_tool, Some(ToolKind::Pen | ToolKind::Highlighter)) {
            return false;
        }
        match self.payload {
            AnnotationPayload::Rect(_)
            | AnnotationPayload::Ellipse(_)
            | AnnotationPayload::Arrow { .. }
            | AnnotationPayload::Line { .. }
            | AnnotationPayload::Text { .. }
            | AnnotationPayload::Step { .. }
            | AnnotationPayload::Pen { .. }
            | AnnotationPayload::Highlighter { .. } => true,
            AnnotationPayload::Mosaic(_)
            | AnnotationPayload::GaussianBlur(_)
            | AnnotationPayload::Spotlight(_) => active_tool == Some(self.source_tool()),
        }
    }

    pub fn handle_box(&self) -> Option<Rect> {
        match &self.payload {
            AnnotationPayload::Rect(r)
            | AnnotationPayload::Ellipse(r)
            | AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => Some(*r),
            AnnotationPayload::Text {
                origin,
                measured_size,
                ..
            } => Some(Rect::new(
                origin.x,
                origin.y,
                measured_size.width.max(20.0),
                measured_size.height.max(20.0),
            )),
            AnnotationPayload::Pen { points } | AnnotationPayload::Highlighter { points } => {
                let &first = points.first()?;
                let (mut min_x, mut max_x) = (first.x, first.x);
                let (mut min_y, mut max_y) = (first.y, first.y);
                for p in points {
                    min_x = min_x.min(p.x);
                    max_x = max_x.max(p.x);
                    min_y = min_y.min(p.y);
                    max_y = max_y.max(p.y);
                }
                Some(Rect::new(
                    min_x,
                    min_y,
                    (max_x - min_x).max(8.0),
                    (max_y - min_y).max(8.0),
                ))
            }
            AnnotationPayload::Arrow { .. }
            | AnnotationPayload::Line { .. }
            | AnnotationPayload::Step { .. } => None,
        }
    }

    pub fn selection_outline_rect(&self) -> Option<Rect> {
        match self.payload {
            AnnotationPayload::Arrow { .. }
            | AnnotationPayload::Line { .. }
            | AnnotationPayload::Step { .. } => None,
            _ => self.handle_box(),
        }
    }

    pub fn hit_move_target(&self, p: Point, is_selected: bool, tolerance: f64) -> bool {
        if is_selected
            && let Some(box_r) = self.handle_box()
            && box_r.inset_by(-tolerance, -tolerance).contains_point(p)
        {
            return true;
        }
        self.hit_test(p, tolerance)
    }

    fn step_radius_handle_point(&self, center: Point, tail: Option<Point>) -> Point {
        let r = self.style.step_badge_radius();
        if let Some(t) = tail {
            let dx = t.x - center.x;
            let dy = t.y - center.y;
            let dist = dx.hypot(dy);
            if dist > 1.0 {
                return Point::new(center.x - (dx / dist) * r, center.y - (dy / dist) * r);
            }
        }
        let d = r * std::f64::consts::FRAC_1_SQRT_2;
        Point::new(center.x + d, center.y + d)
    }

    pub fn editable_handles(&self) -> Vec<AnnotationHandlePoint> {
        match &self.payload {
            AnnotationPayload::Rect(r)
            | AnnotationPayload::Ellipse(r)
            | AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => {
                let mut list = vec![
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::TopLeft,
                        point: Point::new(r.min_x(), r.min_y()),
                    },
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::TopRight,
                        point: Point::new(r.max_x(), r.min_y()),
                    },
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::BottomLeft,
                        point: Point::new(r.min_x(), r.max_y()),
                    },
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::BottomRight,
                        point: Point::new(r.max_x(), r.max_y()),
                    },
                ];
                if r.width >= 24.0 {
                    list.push(AnnotationHandlePoint {
                        handle: AnnotationHandle::Top,
                        point: Point::new(r.mid_x(), r.min_y()),
                    });
                    list.push(AnnotationHandlePoint {
                        handle: AnnotationHandle::Bottom,
                        point: Point::new(r.mid_x(), r.max_y()),
                    });
                }
                if r.height >= 24.0 {
                    list.push(AnnotationHandlePoint {
                        handle: AnnotationHandle::Left,
                        point: Point::new(r.min_x(), r.mid_y()),
                    });
                    list.push(AnnotationHandlePoint {
                        handle: AnnotationHandle::Right,
                        point: Point::new(r.max_x(), r.mid_y()),
                    });
                }
                list
            }
            AnnotationPayload::Arrow { from, to } | AnnotationPayload::Line { from, to } => vec![
                AnnotationHandlePoint {
                    handle: AnnotationHandle::StartPoint,
                    point: *from,
                },
                AnnotationHandlePoint {
                    handle: AnnotationHandle::EndPoint,
                    point: *to,
                },
            ],
            AnnotationPayload::Step { center, tail, .. } => {
                let mut list = Vec::with_capacity(2);
                if let Some(t) = *tail {
                    list.push(AnnotationHandlePoint {
                        handle: AnnotationHandle::StepTail,
                        point: t,
                    });
                }
                list.push(AnnotationHandlePoint {
                    handle: AnnotationHandle::StepRadius,
                    point: self.step_radius_handle_point(*center, *tail),
                });
                list
            }
            AnnotationPayload::Text { .. }
            | AnnotationPayload::Pen { .. }
            | AnnotationPayload::Highlighter { .. } => {
                let Some(r) = self.handle_box() else {
                    return Vec::new();
                };
                vec![
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::TopLeft,
                        point: Point::new(r.min_x(), r.min_y()),
                    },
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::TopRight,
                        point: Point::new(r.max_x(), r.min_y()),
                    },
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::BottomLeft,
                        point: Point::new(r.min_x(), r.max_y()),
                    },
                    AnnotationHandlePoint {
                        handle: AnnotationHandle::BottomRight,
                        point: Point::new(r.max_x(), r.max_y()),
                    },
                ]
            }
        }
    }

    pub fn hit_editable_handle(&self, point: Point, radius: f64) -> Option<AnnotationHandle> {
        if let Some(r) = self.handle_box() {
            let inner = r.inset_by(radius.min(r.width * 0.28), radius.min(r.height * 0.28));
            if inner.width > 0.0 && inner.height > 0.0 && inner.contains_point(point) {
                return None;
            }
        } else if let AnnotationPayload::Step { center, .. } = self.payload
            && point.distance_to(center) < self.style.step_badge_radius() * 0.6
        {
            return None;
        }

        let mut best_handle = None;
        let mut best_dist = radius + 0.001;
        for item in self.editable_handles() {
            let d = point.distance_to(item.point);
            if d <= radius && d < best_dist {
                best_dist = d;
                best_handle = Some(item.handle);
            }
        }
        if best_handle.is_some() {
            return best_handle;
        }

        if let AnnotationPayload::Rect(r)
        | AnnotationPayload::Ellipse(r)
        | AnnotationPayload::Mosaic(r)
        | AnnotationPayload::GaussianBlur(r)
        | AnnotationPayload::Spotlight(r) = self.payload
        {
            let edge_tol = (radius * 0.6).clamp(3.5, 5.5);
            let corner_guard = radius.max(9.0);
            if r.width >= 24.0
                && point.x >= r.min_x() + corner_guard
                && point.x <= r.max_x() - corner_guard
            {
                if (point.y - r.min_y()).abs() <= edge_tol {
                    return Some(AnnotationHandle::Top);
                }
                if (point.y - r.max_y()).abs() <= edge_tol {
                    return Some(AnnotationHandle::Bottom);
                }
            }
            if r.height >= 24.0
                && point.y >= r.min_y() + corner_guard
                && point.y <= r.max_y() - corner_guard
            {
                if (point.x - r.min_x()).abs() <= edge_tol {
                    return Some(AnnotationHandle::Left);
                }
                if (point.x - r.max_x()).abs() <= edge_tol {
                    return Some(AnnotationHandle::Right);
                }
            }
        }
        None
    }

    pub fn clamped_translation_delta(&self, dx: f64, dy: f64, limit: Rect) -> Point {
        if limit.width < 8.0 || limit.height < 8.0 {
            return Point::new(dx, dy);
        }
        let b = self.bounds();
        let keep_x = (b.width * 0.5).clamp(8.0, 24.0);
        let keep_y = (b.height * 0.5).clamp(8.0, 24.0);
        let min_dx = (limit.min_x() + keep_x) - b.max_x();
        let max_dx = (limit.max_x() - keep_x) - b.min_x();
        let min_dy = (limit.min_y() + keep_y) - b.max_y();
        let max_dy = (limit.max_y() - keep_y) - b.min_y();
        let cx = if min_dx <= max_dx {
            dx.clamp(min_dx, max_dx)
        } else {
            dx
        };
        let cy = if min_dy <= max_dy {
            dy.clamp(min_dy, max_dy)
        } else {
            dy
        };
        Point::new(cx, cy)
    }

    pub fn resize_readout_text(&self, handle: AnnotationHandle) -> Option<String> {
        match &self.payload {
            AnnotationPayload::Rect(r)
            | AnnotationPayload::Ellipse(r)
            | AnnotationPayload::Mosaic(r)
            | AnnotationPayload::GaussianBlur(r)
            | AnnotationPayload::Spotlight(r) => {
                Some(format!("{} × {}", r.width.round() as i32, r.height.round() as i32))
            }
            AnnotationPayload::Text { .. } => {
                Some(format!("{} pt", self.style.font_size.round() as i32))
            }
            AnnotationPayload::Step { center, tail, .. } => {
                if handle == AnnotationHandle::StepTail
                    && let Some(t) = tail
                {
                    return Some(format!("{} px", center.distance_to(*t).round() as i32));
                }
                Some(format!("{} px", (self.style.step_badge_radius() * 2.0).round() as i32))
            }
            AnnotationPayload::Arrow { from, to } | AnnotationPayload::Line { from, to } => {
                let dx = to.x - from.x;
                let dy = to.y - from.y;
                let len = dx.hypot(dy).round() as i32;
                let mut deg = ((-dy).atan2(dx).to_degrees()).round() as i32;
                if deg < 0 {
                    deg += 360;
                }
                Some(format!("{len} px · {deg}°"))
            }
            AnnotationPayload::Pen { .. } | AnnotationPayload::Highlighter { .. } => {
                let r = self.handle_box()?;
                Some(format!("{} × {}", r.width.round() as i32, r.height.round() as i32))
            }
        }
    }

    pub fn resized(
        initial: &Annotation,
        handle: AnnotationHandle,
        target: Point,
        shift: bool,
        min_box_size: f64,
        measure_text: Option<&dyn Fn(&str, f64, bool) -> Size>,
    ) -> Annotation {
        let mut out = initial.clone();
        if let AnnotationPayload::Text {
            origin,
            ref content,
            measured_size,
        } = initial.payload
        {
            let init_box = Rect::new(
                origin.x,
                origin.y,
                measured_size.width.max(20.0),
                measured_size.height.max(20.0),
            );
            let (anchor, sx_sign, sy_sign) = match handle {
                AnnotationHandle::TopLeft => (Point::new(init_box.max_x(), init_box.max_y()), -1.0, -1.0),
                AnnotationHandle::TopRight => (Point::new(init_box.min_x(), init_box.max_y()), 1.0, -1.0),
                AnnotationHandle::BottomLeft => (Point::new(init_box.max_x(), init_box.min_y()), -1.0, 1.0),
                AnnotationHandle::BottomRight => (Point::new(init_box.min_x(), init_box.min_y()), 1.0, 1.0),
                _ => return initial.clone(),
            };
            let u = ((target.x - anchor.x) * sx_sign) / init_box.width;
            let v = ((target.y - anchor.y) * sy_sign) / init_box.height;
            let raw_scale = ((u + v) * 0.5).max(0.15);
            let next_font =
                ((initial.style.font_size * raw_scale * 2.0).round() / 2.0).clamp(10.0, 96.0);
            let ratio = next_font / initial.style.font_size.max(1.0);
            let next_size = measure_text
                .map(|f| f(content, next_font, initial.style.text_capsule))
                .unwrap_or_else(|| {
                    Size::new(
                        (init_box.width * ratio).max(20.0),
                        (init_box.height * ratio).max(20.0),
                    )
                });
            let new_x = if matches!(handle, AnnotationHandle::TopLeft | AnnotationHandle::BottomLeft) {
                anchor.x - next_size.width
            } else {
                anchor.x
            };
            let new_y = if matches!(handle, AnnotationHandle::TopLeft | AnnotationHandle::TopRight) {
                anchor.y - next_size.height
            } else {
                anchor.y
            };
            out.style.font_size = next_font;
            out.payload = AnnotationPayload::Text {
                origin: Point::new(new_x, new_y),
                content: content.clone(),
                measured_size: next_size,
            };
            return out;
        }
        if let AnnotationPayload::Step { center, .. } = initial.payload
            && handle == AnnotationHandle::StepRadius
        {
            let dist = target.distance_to(center);
            let raw_w = ((dist - 9.0) / 1.4).round();
            out.style.line_width = raw_w.clamp(1.0, 18.0);
            return out;
        }
        out.payload = Self::resized_payload(&initial.payload, handle, target, shift, min_box_size);
        out
    }

    pub fn resized_payload(
        initial: &AnnotationPayload,
        handle: AnnotationHandle,
        target: Point,
        shift: bool,
        min_box_size: f64,
    ) -> AnnotationPayload {
        match initial {
            AnnotationPayload::Rect(r) => {
                AnnotationPayload::Rect(Self::resize_box(*r, handle, target, shift, min_box_size))
            }
            AnnotationPayload::Ellipse(r) => {
                AnnotationPayload::Ellipse(Self::resize_box(*r, handle, target, shift, min_box_size))
            }
            AnnotationPayload::Mosaic(r) => {
                AnnotationPayload::Mosaic(Self::resize_box(*r, handle, target, shift, min_box_size))
            }
            AnnotationPayload::GaussianBlur(r) => AnnotationPayload::GaussianBlur(
                Self::resize_box(*r, handle, target, shift, min_box_size),
            ),
            AnnotationPayload::Spotlight(r) => AnnotationPayload::Spotlight(Self::resize_box(
                *r,
                handle,
                target,
                shift,
                min_box_size,
            )),
            AnnotationPayload::Arrow { from, to } => {
                if handle == AnnotationHandle::StartPoint {
                    let p = if shift {
                        Geometry::angle_snapped_end(*to, target)
                    } else {
                        target
                    };
                    AnnotationPayload::Arrow { from: p, to: *to }
                } else {
                    let p = if shift {
                        Geometry::angle_snapped_end(*from, target)
                    } else {
                        target
                    };
                    AnnotationPayload::Arrow { from: *from, to: p }
                }
            }
            AnnotationPayload::Line { from, to } => {
                if handle == AnnotationHandle::StartPoint {
                    let p = if shift {
                        Geometry::angle_snapped_end(*to, target)
                    } else {
                        target
                    };
                    AnnotationPayload::Line { from: p, to: *to }
                } else {
                    let p = if shift {
                        Geometry::angle_snapped_end(*from, target)
                    } else {
                        target
                    };
                    AnnotationPayload::Line { from: *from, to: p }
                }
            }
            AnnotationPayload::Step {
                center,
                tail,
                number,
            } => {
                if handle != AnnotationHandle::StepTail || tail.is_none() {
                    return initial.clone();
                }
                let p = if shift {
                    Geometry::angle_snapped_end(*center, target)
                } else {
                    target
                };
                AnnotationPayload::Step {
                    center: *center,
                    tail: Some(p),
                    number: *number,
                }
            }
            AnnotationPayload::Pen { points } => AnnotationPayload::Pen {
                points: Self::scale_polyline(points, handle, target, shift, min_box_size.max(8.0)),
            },
            AnnotationPayload::Highlighter { points } => AnnotationPayload::Highlighter {
                points: Self::scale_polyline(points, handle, target, shift, min_box_size.max(8.0)),
            },
            AnnotationPayload::Text { .. } => initial.clone(),
        }
    }

    fn scale_polyline(
        pts: &[Point],
        handle: AnnotationHandle,
        target: Point,
        keep_aspect: bool,
        min_size: f64,
    ) -> Vec<Point> {
        let Some(&first) = pts.first() else {
            return Vec::new();
        };
        if pts.len() < 2 {
            return pts.to_vec();
        }
        let (mut min_x, mut max_x) = (first.x, first.x);
        let (mut min_y, mut max_y) = (first.y, first.y);
        for p in pts {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        let orig_w = (max_x - min_x).max(1.0);
        let orig_h = (max_y - min_y).max(1.0);
        let orig = Rect::new(min_x, min_y, orig_w, orig_h);
        let anchor = Self::corner_anchor(orig, handle);
        let adj_target = if keep_aspect {
            let dx = target.x - anchor.x;
            let dy = target.y - anchor.y;
            let scale = (dx.abs() / orig_w).max(dy.abs() / orig_h);
            Point::new(
                anchor.x + if dx >= 0.0 { 1.0 } else { -1.0 } * orig_w * scale,
                anchor.y + if dy >= 0.0 { 1.0 } else { -1.0 } * orig_h * scale,
            )
        } else {
            target
        };
        let next = Self::resize_box(orig, handle, adj_target, false, min_size);
        let flip_x = if matches!(handle, AnnotationHandle::TopLeft | AnnotationHandle::BottomLeft) {
            adj_target.x > anchor.x
        } else {
            adj_target.x < anchor.x
        };
        let flip_y = if matches!(handle, AnnotationHandle::TopLeft | AnnotationHandle::TopRight) {
            adj_target.y > anchor.y
        } else {
            adj_target.y < anchor.y
        };
        let sx = next.width / orig_w;
        let sy = next.height / orig_h;
        pts.iter()
            .map(|pt| {
                let nx = if flip_x {
                    next.max_x() - (pt.x - orig.min_x()) * sx
                } else {
                    next.min_x() + (pt.x - orig.min_x()) * sx
                };
                let ny = if flip_y {
                    next.max_y() - (pt.y - orig.min_y()) * sy
                } else {
                    next.min_y() + (pt.y - orig.min_y()) * sy
                };
                Point::new(nx, ny)
            })
            .collect()
    }

    fn corner_anchor(rect: Rect, handle: AnnotationHandle) -> Point {
        match handle {
            AnnotationHandle::TopLeft => Point::new(rect.max_x(), rect.max_y()),
            AnnotationHandle::TopRight => Point::new(rect.min_x(), rect.max_y()),
            AnnotationHandle::BottomLeft => Point::new(rect.max_x(), rect.min_y()),
            _ => Point::new(rect.min_x(), rect.min_y()),
        }
    }

    fn resize_box(
        rect: Rect,
        handle: AnnotationHandle,
        target: Point,
        shift: bool,
        min_size: f64,
    ) -> Rect {
        match handle {
            AnnotationHandle::Top => {
                let anchor = rect.max_y();
                if target.y <= anchor - min_size {
                    Rect::new(rect.min_x(), target.y, rect.width, anchor - target.y)
                } else if target.y >= anchor + min_size {
                    Rect::new(rect.min_x(), anchor, rect.width, target.y - anchor)
                } else {
                    Rect::new(rect.min_x(), anchor - min_size, rect.width, min_size)
                }
            }
            AnnotationHandle::Bottom => {
                let anchor = rect.min_y();
                if target.y >= anchor + min_size {
                    Rect::new(rect.min_x(), anchor, rect.width, target.y - anchor)
                } else if target.y <= anchor - min_size {
                    Rect::new(rect.min_x(), target.y, rect.width, anchor - target.y)
                } else {
                    Rect::new(rect.min_x(), anchor, rect.width, min_size)
                }
            }
            AnnotationHandle::Left => {
                let anchor = rect.max_x();
                if target.x <= anchor - min_size {
                    Rect::new(target.x, rect.min_y(), anchor - target.x, rect.height)
                } else if target.x >= anchor + min_size {
                    Rect::new(anchor, rect.min_y(), target.x - anchor, rect.height)
                } else {
                    Rect::new(anchor - min_size, rect.min_y(), min_size, rect.height)
                }
            }
            AnnotationHandle::Right => {
                let anchor = rect.min_x();
                if target.x >= anchor + min_size {
                    Rect::new(anchor, rect.min_y(), target.x - anchor, rect.height)
                } else if target.x <= anchor - min_size {
                    Rect::new(target.x, rect.min_y(), anchor - target.x, rect.height)
                } else {
                    Rect::new(anchor, rect.min_y(), min_size, rect.height)
                }
            }
            AnnotationHandle::TopLeft
            | AnnotationHandle::TopRight
            | AnnotationHandle::BottomLeft
            | AnnotationHandle::BottomRight => {
                let anchor = Self::corner_anchor(rect, handle);
                let end = if shift {
                    Geometry::square_constrained_end(anchor, target)
                } else {
                    target
                };
                let mut out = Geometry::normalized_rect(anchor, end);
                if out.width < min_size {
                    out.width = min_size;
                    if target.x < anchor.x {
                        out.x = anchor.x - min_size;
                    }
                }
                if out.height < min_size {
                    out.height = min_size;
                    if target.y < anchor.y {
                        out.y = anchor.y - min_size;
                    }
                }
                out
            }
            _ => rect,
        }
    }
}
