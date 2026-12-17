//! Long-edge panel, sidebar, drawer, and centered dialog detector.
//!
//! 1:1 port of `VisualPanelDetector.swift`.

use std::ops::RangeInclusive;

use crate::geometry::{PixelSampler, Point, Rect};
use crate::visual_detector::VisualDetector;

impl VisualDetector {
    /// Detects enclosing narrow sidebars, wide drawers, and centered modal dialogs
    /// by walking long vertical edges and finding horizontal caps at their endpoints.
    pub fn enclosing_panels(
        point: Point,
        bounds: Rect,
        sampler: &PixelSampler,
        scale: f64,
        semantic_frames: &[Rect],
    ) -> Vec<Rect> {
        if scale <= 0.0
            || !bounds.contains_point(point)
            || bounds.height < 140.0
            || bounds.width < 96.0
        {
            return Vec::new();
        }
        let probe = PanelFrameProbe::new(bounds, sampler, scale);
        let mut detected = probe.frames(point);

        let mut panes: Vec<Rect> = semantic_frames
            .iter()
            .copied()
            .filter(|&r| {
                r.contains_point(point)
                    && bounds.contains_rect(r)
                    && Self::is_drawer_or_panel_shape(r, bounds)
                    && r.width <= bounds.width * 0.85
            })
            .collect();
        panes.sort_by(|a, b| a.area().total_cmp(&b.area()));

        for pane in panes {
            if !probe.has_visible_sides(pane) {
                continue;
            }
            if let Some(idx) = detected.iter().position(|d| {
                (d.min_x() - pane.min_x()).abs() <= 3.0 && (d.max_x() - pane.max_x()).abs() <= 3.0
            }) {
                if pane.inset_by(-2.0, -2.0).contains_rect(detected[idx]) {
                    detected[idx] = pane;
                }
            } else {
                detected.push(pane);
            }
        }
        Self::normalize_hierarchy(&detected, 96.0)
    }

    pub fn enclosing_panel(
        point: Point,
        bounds: Rect,
        sampler: &PixelSampler,
        scale: f64,
        semantic_frames: &[Rect],
    ) -> Option<Rect> {
        Self::enclosing_panels(point, bounds, sampler, scale, semantic_frames)
            .into_iter()
            .next()
    }

    pub fn is_panel_shape(rect: Rect) -> bool {
        rect.width >= 96.0 && rect.height >= 160.0 && rect.height >= rect.width * 1.32
    }

    pub fn is_drawer_or_panel_shape(rect: Rect, bounds: Rect) -> bool {
        if rect.width < 96.0 || rect.height < 120.0 || rect.height < rect.width * 0.45 {
            return false;
        }
        let bounds_area = bounds.area();
        bounds_area > 0.0 && rect.area() < bounds_area * 0.90
    }
}

struct PanelFrameProbe<'a> {
    sampler: &'a PixelSampler,
    scale: f64,
    bounds: Rect,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    step: i32,
    corner: i32,
}

#[derive(Clone)]
struct Side {
    x: i32,
    span: Option<RangeInclusive<i32>>,
}

impl<'a> PanelFrameProbe<'a> {
    const MIN_CONTRAST: i32 = 5;

    fn new(bounds: Rect, sampler: &'a PixelSampler, scale: f64) -> Self {
        let x0 = ((bounds.min_x() * scale).round() as i32).max(0);
        let x1 = ((bounds.max_x() * scale).round() as i32).min(sampler.width() as i32);
        let y0 = ((bounds.min_y() * scale).round() as i32).max(0);
        let y1 = ((bounds.max_y() * scale).round() as i32).min(sampler.height() as i32);
        let step = ((8.0 * scale).round() as i32).max(1);
        let corner = ((22.0 * scale).round() as i32).max(1) + step;
        Self {
            sampler,
            scale,
            bounds,
            x0,
            x1,
            y0,
            y1,
            step,
            corner,
        }
    }

    fn has_visible_sides(&self, rect: Rect) -> bool {
        let left = (rect.min_x() * self.scale).round() as i32;
        let right = (rect.max_x() * self.scale).round() as i32;
        let top = ((rect.min_y() + rect.height / 3.0) * self.scale).round() as i32;
        let bottom = ((rect.max_y() - rect.height / 3.0) * self.scale).round() as i32;
        let tol = (3.0 * self.scale).round() as i32;
        let inner: Vec<i32> = [left, right]
            .into_iter()
            .filter(|&x| x > self.x0 + tol && x < self.x1 - tol)
            .collect();
        !inner.is_empty() && inner.iter().all(|&x| self.verified(x, top, bottom))
    }

    fn frames(&self, point: Point) -> Vec<Rect> {
        let px = (point.x * self.scale).floor() as i32;
        let py = (point.y * self.scale).floor() as i32;
        if px < self.x0 || px >= self.x1 || py < self.y0 || py >= self.y1 {
            return Vec::new();
        }
        let lefts = self.sides(px, py, -1);
        let rights = self.sides(px + 1, py, 1);
        let mut found = Vec::new();
        for left in &lefts {
            for right in &rights {
                let width = (right.x - left.x) as f64 / self.scale;
                let Some(span) = left.span.as_ref().or(right.span.as_ref()) else {
                    continue;
                };
                if width < 96.0 {
                    continue;
                }
                if let (Some(a), Some(b)) = (&left.span, &right.span)
                    && (a.start() - b.start())
                        .abs()
                        .max((a.end() - b.end()).abs())
                        > self.corner
                {
                    continue;
                }
                let span_len = (*span.end() - *span.start() + 1) as f64;
                if (span_len + 2.0 * self.corner as f64) / self.scale < (width * 0.45).max(120.0) {
                    continue;
                }
                let Some(top) = self.cap(*span.start(), -1, left, right) else {
                    continue;
                };
                let Some(bottom) = self.cap(*span.end(), 1, left, right) else {
                    continue;
                };
                let rect = Rect::new(
                    left.x as f64 / self.scale,
                    top as f64 / self.scale,
                    width,
                    (bottom - top) as f64 / self.scale,
                );
                if VisualDetector::is_drawer_or_panel_shape(rect, self.bounds)
                    && rect.contains_point(point)
                    && (left.span.is_none() || self.verified(left.x, top, bottom))
                    && (right.span.is_none() || self.verified(right.x, top, bottom))
                {
                    found.push(rect);
                }
            }
        }
        found
    }

    fn sides(&self, start: i32, y: i32, dir: i32) -> Vec<Side> {
        let limit = if dir < 0 { self.x0 } else { self.x1 };
        let distance = (limit - start)
            .abs()
            .min(((self.x1 - self.x0) as f64 * 0.90) as i32);
        let mut result: Vec<Side> = Vec::new();
        for offset in 0..distance {
            let x = start + offset * dir;
            if x <= self.x0 || x >= self.x1 || !self.straight_vertical_edge(x, y) {
                continue;
            }
            if let Some(prev) = result.last()
                && (x - prev.x).abs() <= 2
            {
                continue;
            }
            let mut top = y;
            let mut bottom = y;
            while top - self.step >= self.y0 {
                if self.straight_vertical_edge(x, top - self.step) {
                    top -= self.step;
                } else if top - 2 * self.step >= self.y0
                    && self.straight_vertical_edge(x, top - 2 * self.step)
                {
                    top -= 2 * self.step;
                } else {
                    break;
                }
            }
            while bottom + self.step < self.y1 {
                if self.straight_vertical_edge(x, bottom + self.step) {
                    bottom += self.step;
                } else if bottom + 2 * self.step < self.y1
                    && self.straight_vertical_edge(x, bottom + 2 * self.step)
                {
                    bottom += 2 * self.step;
                } else {
                    break;
                }
            }
            if ((bottom - top + 2 * self.corner) as f64) < 120.0 * self.scale {
                continue;
            }
            result.push(Side {
                x,
                span: Some(top..=bottom),
            });
            if result.len() == 8 {
                break;
            }
        }
        result.push(Side {
            x: limit,
            span: None,
        });
        result
    }

    #[inline]
    fn contrast(&self, x: i32, y: i32, dx: i32, dy: i32) -> i32 {
        let a = self.sampler.sample_rgb(x, y);
        let b = self.sampler.sample_rgb(x - dx, y - dy);
        (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs()
    }

    fn vertical_edge(&self, x: i32, y: i32) -> bool {
        self.contrast(x, y, 1, 0) >= Self::MIN_CONTRAST
    }

    fn straight_vertical_edge(&self, x: i32, y: i32) -> bool {
        if !self.vertical_edge(x, y) {
            return false;
        }
        if y > self.y0 && (self.contrast(x, y, 0, 1) <= 24 || self.contrast(x - 1, y, 0, 1) <= 24) {
            return true;
        }
        y + 1 < self.y1
            && (self.contrast(x, y + 1, 0, 1) <= 24 || self.contrast(x - 1, y + 1, 0, 1) <= 24)
    }

    fn verified(&self, x: i32, top: i32, bottom: i32) -> bool {
        VisualDetector::check_edge_adaptive(
            false,
            x,
            top,
            bottom,
            (self.scale.round() as i32).max(1),
            ((1.5 * self.scale).round() as i32).max(2),
            self.scale,
            self.sampler,
            top == self.y0,
            bottom == self.y1,
            Self::MIN_CONTRAST,
        )
    }

    fn cap(&self, end: i32, dir: i32, left: &Side, right: &Side) -> Option<i32> {
        let limit = if dir < 0 { self.y0 } else { self.y1 };
        let first = (end + dir * self.corner).clamp(self.y0 + 1, self.y1 - 1);
        let last = (end - dir * self.step).clamp(self.y0 + 1, self.y1 - 1);
        let span_w = right.x - left.x;
        let m1 = left.x + span_w / 4;
        let m2 = (left.x + right.x) / 2;
        let m3 = right.x - span_w / 4;
        let sharp = (self.scale.round() as i32).max(1);
        let wide = ((1.5 * self.scale).round() as i32).max(2);

        let mut best_y = None;
        let mut best_score = -1;
        let step_dir = -dir;
        let mut y = first;
        loop {
            let s1 = self.contrast(m1, y, 0, 1);
            let s2 = self.contrast(m2, y, 0, 1);
            let s3 = self.contrast(m3, y, 0, 1);
            if s1.max(s2).max(s3) >= Self::MIN_CONTRAST {
                let score = s1 + s2 + s3;
                if score > best_score
                    && VisualDetector::check_edge_adaptive(
                        true,
                        y,
                        left.x,
                        right.x,
                        sharp,
                        wide,
                        self.scale,
                        self.sampler,
                        left.span.is_none(),
                        right.span.is_none(),
                        Self::MIN_CONTRAST,
                    )
                {
                    best_score = score;
                    best_y = Some(y);
                }
            }
            if y == last {
                break;
            }
            let next_y = y + step_dir;
            if (step_dir > 0 && next_y > last) || (step_dir < 0 && next_y < last) {
                break;
            }
            y = next_y;
        }
        if best_y.is_some() {
            return best_y;
        }
        if (end - limit).abs() > self.corner {
            return None;
        }
        let last_row = if dir < 0 { self.y0 } else { self.y1 - 1 };
        let inset = (self.corner - self.step).min((right.x - left.x) / 4).max(0);
        let left_reaches =
            left.span.is_none() || (0..=inset).any(|d| self.vertical_edge(left.x + d, last_row));
        let right_reaches =
            right.span.is_none() || (0..=inset).any(|d| self.vertical_edge(right.x - d, last_row));
        (left_reaches && right_reaches).then_some(limit)
    }
}
