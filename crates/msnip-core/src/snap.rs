//! Critically damped 2nd-order auto-snap spring (`SnapSpring`), hover/tier
//! transition timing (`SnapGlide`), and anti-jitter auto-snap policies
//! (`AutoSnapPolicy`, `AutoSnapHierarchy`, `AutoSnapStickyTrail`, `AutoSnapHoverDwell`).
//!
//! 1:1 port of `SnapGlide.swift` and `AutoSnapPolicy.swift`.

use crate::geometry::{Point, Rect, Size};
use crate::visual_detector::VisualDetector;

/// 2nd-order critically damped spring (zero overshoot, C¹ continuous velocity,
/// refresh-rate independent).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SnapSpring {
    pub rect: Rect,
    pub v_min_x: f64,
    pub v_min_y: f64,
    pub v_max_x: f64,
    pub v_max_y: f64,
}

impl SnapSpring {
    pub const HOVER_OMEGA: f64 = 52.0;
    pub const TIER_OMEGA: f64 = 40.0;

    pub const fn new(rect: Rect) -> Self {
        Self {
            rect,
            v_min_x: 0.0,
            v_min_y: 0.0,
            v_max_x: 0.0,
            v_max_y: 0.0,
        }
    }

    pub fn reset(&mut self, target: Rect) {
        self.rect = target;
        self.v_min_x = 0.0;
        self.v_min_y = 0.0;
        self.v_max_x = 0.0;
        self.v_max_y = 0.0;
    }

    /// Advances by `raw_dt` seconds toward `target`. Returns `true` while still
    /// gliding, or `false` once snapped precisely onto `target`.
    pub fn step(&mut self, target: Rect, raw_dt: f64, omega: f64) -> bool {
        let dt = raw_dt.clamp(0.001, 0.033);
        let exp_term = (-omega * dt).exp();

        let advance = |x: f64, v: &mut f64, goal: f64| -> f64 {
            let d = x - goal;
            let a = *v + omega * d;
            let next_x = goal + (d + a * dt) * exp_term;
            *v = (*v - a * omega * dt) * exp_term;
            next_x
        };

        let n_min_x = advance(self.rect.min_x(), &mut self.v_min_x, target.min_x());
        let n_min_y = advance(self.rect.min_y(), &mut self.v_min_y, target.min_y());
        let n_max_x = advance(self.rect.max_x(), &mut self.v_max_x, target.max_x());
        let n_max_y = advance(self.rect.max_y(), &mut self.v_max_y, target.max_y());

        let max_pos_err = (n_min_x - target.min_x())
            .abs()
            .max((n_min_y - target.min_y()).abs())
            .max((n_max_x - target.max_x()).abs())
            .max((n_max_y - target.max_y()).abs());
        let max_vel = self
            .v_min_x
            .abs()
            .max(self.v_min_y.abs())
            .max(self.v_max_x.abs())
            .max(self.v_max_y.abs());

        if max_pos_err < 0.45 && max_vel < 10.0 {
            self.reset(target);
            return false;
        }

        self.rect = Rect::new(
            n_min_x.min(n_max_x),
            n_min_y.min(n_max_y),
            (n_max_x - n_min_x).abs().max(0.0),
            (n_max_y - n_min_y).abs().max(0.0),
        );
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapGlideKind {
    Hover,
    TierChange,
}

/// Pure hover / tier-change transition policy for the snap highlight box.
pub struct SnapGlide;

impl SnapGlide {
    pub fn duration(
        from: Rect,
        to: Rect,
        kind: SnapGlideKind,
        reduce_motion: bool,
        pointer_speed: f64,
    ) -> Option<f64> {
        if reduce_motion || from.is_empty() || to.is_empty() {
            return None;
        }
        let travel = (to.min_x() - from.min_x())
            .abs()
            .max((to.min_y() - from.min_y()).abs())
            .max((to.max_x() - from.max_x()).abs())
            .max((to.max_y() - from.max_y()).abs());
        if travel < 1.5 {
            return None;
        }
        if kind == SnapGlideKind::Hover {
            if pointer_speed > 480.0 {
                return None;
            }
            let ratio = to.area() / from.area().max(1.0);
            if travel > 720.0 || ratio > 64.0 || ratio < (1.0 / 64.0) {
                return None;
            }
            return Some((0.042 + travel * 0.00006).min(0.068));
        }
        Some((0.07 + travel * 0.00009).min(0.11))
    }

    pub fn frame(from: Rect, to: Rect, progress: f64) -> Rect {
        if progress >= 1.0 {
            return to;
        }
        let p = progress.max(0.0);
        let inv = 1.0 - p;
        let e = 1.0 - inv * inv * inv * inv;
        let lerp = |a: f64, b: f64| a + (b - a) * e;
        let min_x = lerp(from.min_x(), to.min_x());
        let min_y = lerp(from.min_y(), to.min_y());
        let max_x = lerp(from.max_x(), to.max_x());
        let max_y = lerp(from.max_y(), to.max_y());
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapCacheEntry {
    pub rect: Rect,
    pub is_leaf: bool,
    pub is_panel: bool,
    pub is_row: bool,
}

impl SnapCacheEntry {
    pub const fn new(rect: Rect, is_leaf: bool) -> Self {
        Self {
            rect,
            is_leaf,
            is_panel: false,
            is_row: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutoSnapHierarchy {
    rects: Vec<Rect>,
    preferred_index: usize,
}

impl AutoSnapHierarchy {
    pub fn new(candidates: &[Rect], panel: Option<Rect>, leaves: &[Rect]) -> Self {
        let Some(panel) = panel else {
            return Self {
                rects: VisualDetector::normalize_hierarchy(candidates, 16.0),
                preferred_index: 0,
            };
        };
        let filtered: Vec<Rect> = candidates
            .iter()
            .copied()
            .filter(|&r| !AutoSnapPolicy::is_same_region(r, panel))
            .collect();
        let mut stack = VisualDetector::normalize_hierarchy(&filtered, 16.0);
        let area = panel.area();
        let panel_index = stack
            .iter()
            .position(|r| r.area() >= area)
            .unwrap_or(stack.len());
        stack.insert(panel_index, panel);

        let interior = panel.inset_by(-2.0, -2.0);
        let preferred_index = stack[..panel_index]
            .iter()
            .position(|&rect| {
                if !interior.contains_rect(rect) {
                    return false;
                }
                let full_width = (rect.min_x() - panel.min_x()).abs() <= 3.0
                    && (rect.max_x() - panel.max_x()).abs() <= 3.0;
                !full_width
                    || leaves
                        .iter()
                        .any(|&leaf| AutoSnapPolicy::is_same_region(leaf, rect))
            })
            .unwrap_or(panel_index);

        Self {
            rects: stack,
            preferred_index,
        }
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn preferred_index(&self) -> usize {
        self.preferred_index
    }

    pub fn preferred_rect(&self) -> Option<Rect> {
        self.rects.get(self.preferred_index).copied()
    }

    pub fn preferring(mut self, rect: Rect) -> Self {
        if let Some(i) = self
            .rects
            .iter()
            .position(|&r| AutoSnapPolicy::is_same_region(r, rect))
        {
            self.preferred_index = i;
            return self;
        }
        let area = rect.area();
        let i = self
            .rects
            .iter()
            .position(|r| r.area() >= area)
            .unwrap_or(self.rects.len());
        self.rects.insert(i, rect);
        self.preferred_index = i;
        self
    }

    pub fn index_for_manual_tier(&self, tier: Option<usize>) -> usize {
        match tier {
            Some(t) => t.min(self.rects.len().saturating_sub(1)),
            None => self.preferred_index,
        }
    }

    pub fn stabilizing_boundary(mut self, current: Option<Rect>, point: Point) -> Self {
        let Some(current) = current else {
            return self;
        };
        let Some(hit) = self.preferred_rect() else {
            return self;
        };
        let max_edge_delta = (current.min_x() - hit.min_x())
            .abs()
            .max((current.max_x() - hit.max_x()).abs())
            .max((current.min_y() - hit.min_y()).abs())
            .max((current.max_y() - hit.max_y()).abs());
        if current == hit
            || !current.contains_point(point)
            || !hit.contains_point(point)
            || max_edge_delta > 8.0
            || VisualDetector::iou(current, hit) <= 0.86
            || self.rects.contains(&current)
        {
            return self;
        }
        self.rects.remove(self.preferred_index);
        self.preferred_index = self
            .rects
            .iter()
            .position(|r| r.area() >= current.area())
            .unwrap_or(self.rects.len());
        self.rects.insert(self.preferred_index, current);
        self
    }
}

/// Nested trail of displayed boxes within a single window, outer to inner.
#[derive(Debug, Clone, Default)]
pub struct AutoSnapStickyTrail {
    rects: Vec<Rect>,
}

impl AutoSnapStickyTrail {
    pub fn reset(&mut self, rect: Option<Rect>) {
        self.rects.clear();
        if let Some(r) = rect {
            self.rects.push(r);
        }
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn resolve(&mut self, hierarchy: AutoSnapHierarchy, point: Point) -> AutoSnapHierarchy {
        self.rects.retain(|r| r.contains_point(point));
        let Some(target) = hierarchy.preferred_rect() else {
            return hierarchy;
        };
        let Some(&current) = self.rects.last() else {
            self.rects = vec![target];
            return hierarchy;
        };
        if AutoSnapPolicy::is_same_region(target, current) {
            if let Some(last) = self.rects.last_mut() {
                *last = target;
            }
            return hierarchy;
        }
        if AutoSnapPolicy::is_strictly_inside(target, current) {
            self.rects.push(target);
            return hierarchy;
        }
        hierarchy.preferring(current)
    }
}

#[derive(Debug, Clone, Copy)]
struct DwellCandidate {
    rect: Rect,
    since: f64,
    started_outside_current: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AutoSnapHoverDwell {
    candidate: Option<DwellCandidate>,
}

impl AutoSnapHoverDwell {
    pub fn is_pending(&self) -> bool {
        self.candidate.is_some()
    }

    pub fn reset(&mut self) {
        self.candidate = None;
    }

    pub fn moved(&mut self, point: Point, current: Option<Rect>) {
        let Some(candidate) = self.candidate else {
            return;
        };
        if !candidate.rect.contains_point(point)
            || (candidate.started_outside_current
                && current.is_some_and(|c| c.contains_point(point)))
        {
            self.reset();
        }
    }

    pub fn note_cache_hit(&mut self, rect: Rect, current: Rect, point: Point, now: f64) {
        if self.candidate.is_some()
            || rect == current
            || AutoSnapPolicy::is_strictly_inside(current, rect)
            || !AutoSnapPolicy::fast_cache_may_replace(Some(current), Some(rect), point)
        {
            return;
        }
        self.candidate = Some(DwellCandidate {
            rect,
            since: now,
            started_outside_current: !current.contains_point(point),
        });
    }

    pub fn remaining_delay(
        &mut self,
        target: Rect,
        current: Option<Rect>,
        point: Point,
        now: f64,
    ) -> f64 {
        let Some(current) = current else {
            self.reset();
            return 0.0;
        };
        if target == current {
            self.reset();
            return 0.0;
        }
        let hit = match self.candidate {
            Some(c) if AutoSnapPolicy::is_same_region(c.rect, target) => c,
            _ => {
                let c = DwellCandidate {
                    rect: target,
                    since: now,
                    started_outside_current: !current.contains_point(point),
                };
                self.candidate = Some(c);
                c
            }
        };
        let near_edge = !target.inset_by(3.0, 3.0).contains_point(point);
        let outward = AutoSnapPolicy::is_strictly_inside(current, target)
            || (current.contains_point(point)
                && !AutoSnapPolicy::is_strictly_inside(target, current));
        let dwell = if outward || near_edge { 0.050 } else { 0.024 };
        let remaining = (hit.since + dwell - now).max(0.0);
        if remaining == 0.0 {
            self.reset();
        }
        remaining
    }
}

pub struct AutoSnapPolicy;

impl AutoSnapPolicy {
    pub fn click_target(
        preview: Option<Rect>,
        point: Point,
        confirmed_at: Option<Point>,
        manual_anchor: Option<Point>,
    ) -> Option<Rect> {
        let preview = preview?;
        if !preview.contains_point(point) {
            return None;
        }
        if let Some(anchor) = manual_anchor
            && anchor.distance_to(point) <= 14.0
        {
            return Some(preview);
        }
        let confirmed = confirmed_at?;
        (confirmed.distance_to(point) <= 0.5).then_some(preview)
    }

    pub fn fast_cache_may_replace(
        current: Option<Rect>,
        fast_innermost: Option<Rect>,
        point: Point,
    ) -> bool {
        let Some(current) = current else {
            return true;
        };
        if !current.contains_point(point) {
            return true;
        }
        let Some(inner) = fast_innermost else {
            return false;
        };
        Self::is_strictly_inside(inner, current)
    }

    pub fn refined_result_may_apply(
        target: Rect,
        query_point: Point,
        live_point: Option<Point>,
        current: Option<Rect>,
    ) -> bool {
        let Some(live) = live_point else {
            return false;
        };
        if !target.contains_point(live) {
            return false;
        }
        let moved = live.distance_to(query_point) > 0.5;
        if moved
            && let Some(current) = current
            && current.contains_point(live)
        {
            return Self::is_same_region(current, target)
                || Self::is_strictly_inside(target, current);
        }
        true
    }

    pub fn merge_verified_cache(
        pool: &[SnapCacheEntry],
        confirmed: &[SnapCacheEntry],
        point: Option<Point>,
        capacity: usize,
    ) -> Vec<SnapCacheEntry> {
        let mut result = pool.to_vec();
        if let Some(pt) = point {
            result.retain(|entry| {
                !(entry.rect.contains_point(pt)
                    && !confirmed
                        .iter()
                        .any(|c| Self::is_same_region(c.rect, entry.rect)))
            });
        }
        for &item in confirmed {
            result.retain(|e| !Self::is_same_region(e.rect, item.rect));
            result.push(item);
        }
        if result.len() > capacity {
            let drop_count = result.len() - capacity;
            result.drain(0..drop_count);
        }
        result
    }

    pub fn sibling_item_mask(rects: &[Rect], window_size: Size) -> Vec<bool> {
        let count = rects.len();
        let mut mask = vec![false; count];
        if count < 2 {
            return mask;
        }
        let win_area = (window_size.width * window_size.height).max(1.0);
        let mut eligible = Vec::with_capacity(count);
        for (i, &r) in rects.iter().enumerate() {
            if r.width < 48.0 || r.height < 32.0 || !r.width.is_finite() || !r.height.is_finite() {
                continue;
            }
            if r.area() >= win_area * 0.45 {
                continue;
            }
            if window_size.width >= 180.0 && r.width >= window_size.width * 0.90 && r.height <= 72.0
            {
                continue;
            }
            eligible.push(i);
        }
        if eligible.len() < 2 {
            return mask;
        }

        for (a_pos, &i) in eligible.iter().enumerate() {
            let ri = rects[i];
            let area_i = ri.area();
            let mut vertical_peers = 0;
            let mut same_height_vertical_peers = 0;
            let mut horizontal_peers = 0;
            for (b_pos, &j) in eligible.iter().enumerate() {
                if b_pos == a_pos {
                    continue;
                }
                let rj = rects[j];
                if let Some(inter) = ri.intersection(rj)
                    && inter.width > 0.0
                    && inter.height > 0.0
                {
                    let overlap = inter.area() / area_i.min(rj.area()).max(1.0);
                    if overlap > 0.15 {
                        continue;
                    }
                }
                let gap_y = (ri.min_y() - rj.max_y())
                    .max(rj.min_y() - ri.max_y())
                    .max(0.0);
                let gap_x = (ri.min_x() - rj.max_x())
                    .max(rj.min_x() - ri.max_x())
                    .max(0.0);
                let same_col = ri.width >= 120.0
                    && (ri.min_x() - rj.min_x()).abs() <= 12.0
                    && (ri.max_x() - rj.max_x()).abs() <= 12.0;
                if same_col && ri.height <= 220.0 && rj.height <= 220.0 && gap_y <= 28.0 {
                    vertical_peers += 1;
                    let h_ratio = ri.height.min(rj.height) / ri.height.max(rj.height).max(1.0);
                    if h_ratio >= 0.72 {
                        same_height_vertical_peers += 1;
                    }
                    continue;
                }
                let same_row = ri.height >= 44.0
                    && rj.height >= 44.0
                    && (ri.min_y() - rj.min_y()).abs() <= 10.0
                    && (ri.max_y() - rj.max_y()).abs() <= 10.0;
                if same_row
                    && ri.width <= 360.0
                    && rj.width <= 360.0
                    && ri.height <= 160.0
                    && rj.height <= 160.0
                    && gap_x <= 28.0
                {
                    let w_ratio = ri.width.min(rj.width) / ri.width.max(rj.width).max(1.0);
                    if w_ratio >= 0.70 {
                        horizontal_peers += 1;
                    }
                }
            }
            if vertical_peers >= 2 || same_height_vertical_peers >= 1 || horizontal_peers >= 1 {
                mask[i] = true;
            }
        }
        mask
    }

    pub fn is_strictly_inside(inner: Rect, outer: Rect) -> bool {
        outer.inset_by(-1.0, -1.0).contains_rect(inner) && inner.area() < outer.area() * 0.98
    }

    pub fn is_same_region(a: Rect, b: Rect) -> bool {
        (a.min_x() - b.min_x()).abs() <= 2.0
            && (a.min_y() - b.min_y()).abs() <= 2.0
            && (a.width - b.width).abs() <= 2.0
            && (a.height - b.height).abs() <= 2.0
    }
}
