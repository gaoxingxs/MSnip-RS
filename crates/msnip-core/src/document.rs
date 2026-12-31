//! Ordered annotation document with 100-step CoW (`Arc<Annotation>`) snapshot
//! undo/redo stack, transactions, cloning, and segmented polyline eraser.
//!
//! 1:1 port of `Document.swift` and the eraser engine in `Annotation.swift`.

use std::sync::Arc;

use crate::annotation::{Annotation, AnnotationPayload, next_annotation_id};
use crate::geometry::{Geometry, Point, Rect};
use crate::theme::ToolKind;

#[derive(Debug, Clone, Default)]
pub struct AnnotationDocument {
    objects: Vec<Arc<Annotation>>,
    undo_stack: Vec<Vec<Arc<Annotation>>>,
    redo_stack: Vec<Vec<Arc<Annotation>>>,
    pending_snapshot: Option<Vec<Arc<Annotation>>>,
}

impl AnnotationDocument {
    pub const MAX_HISTORY: usize = 100;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn objects(&self) -> &[Arc<Annotation>] {
        &self.objects
    }

    pub fn len(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn next_step_number(&self) -> usize {
        self.objects
            .iter()
            .filter_map(|item| match item.payload {
                AnnotationPayload::Step { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Starts a grouped undo transaction (e.g., drag move/resize or eraser stroke).
    pub fn begin_transaction(&mut self) {
        self.pending_snapshot = Some(self.objects.clone());
    }

    /// Commits an active transaction if `changed` and objects actually differ.
    pub fn commit_transaction(&mut self, changed: bool) {
        let Some(before) = self.pending_snapshot.take() else {
            return;
        };
        if changed && before != self.objects {
            self.push_undo(before);
        }
    }

    /// Rolls back an interrupted transaction (Esc / right-click mid-drag).
    pub fn rollback_transaction(&mut self) {
        if let Some(before) = self.pending_snapshot.take() {
            self.objects = before;
        }
    }

    pub fn append(&mut self, annotation: Annotation) {
        if annotation.is_trivial() {
            return;
        }
        let snap = self.objects.clone();
        self.push_undo(snap);
        self.objects.push(Arc::new(annotation));
    }

    /// Appends an annotation without pushing an individual undo snapshot
    /// (intended for batched `begin_transaction` / `commit_transaction` edits).
    pub fn append_without_history(&mut self, annotation: Annotation) {
        if annotation.is_trivial() {
            return;
        }
        self.objects.push(Arc::new(annotation));
    }

    /// Appends a live in-progress annotation (e.g. an empty Text object the user
    /// is actively typing into) without filtering `is_trivial` or pushing an
    /// individual undo snapshot. Pair with `begin_transaction` at edit start and
    /// `commit_transaction` / `rollback_transaction` at edit end for a single
    /// whole-segment undo entry.
    pub fn append_live_without_history(&mut self, annotation: Annotation) -> usize {
        self.objects.push(Arc::new(annotation));
        self.objects.len() - 1
    }

    pub fn remove_without_history(&mut self, index: usize) -> Option<Arc<Annotation>> {
        if index >= self.objects.len() {
            return None;
        }
        Some(self.objects.remove(index))
    }

    /// Mutates object at `index` in-place via `Arc::make_mut` without pushing history.
    pub fn update_without_history(&mut self, index: usize, f: impl FnOnce(&mut Annotation)) {
        if let Some(slot) = self.objects.get_mut(index) {
            f(Arc::make_mut(slot));
        }
    }

    pub fn replace_objects_without_history(&mut self, updated: Vec<Arc<Annotation>>) {
        self.objects = updated;
    }

    /// Modifies object at `index` and records one undo step if it changed.
    pub fn modify_with_history(&mut self, index: usize, f: impl FnOnce(&mut Annotation)) {
        if index >= self.objects.len() {
            return;
        }
        let before = self.objects.clone();
        f(Arc::make_mut(&mut self.objects[index]));
        if before != self.objects {
            self.push_undo(before);
        }
    }

    pub fn remove(&mut self, index: usize) -> Option<Arc<Annotation>> {
        if index >= self.objects.len() {
            return None;
        }
        let snap = self.objects.clone();
        self.push_undo(snap);
        Some(self.objects.remove(index))
    }

    /// Pastes an offset clone (auto-incrementing step badge numbers and clamping inside `clamp_bounds`).
    pub fn paste_clone(
        &mut self,
        source: &Annotation,
        offset: Point,
        clamp_bounds: Option<Rect>,
    ) -> Option<usize> {
        if source.is_trivial() {
            return None;
        }
        let mut payload = source.payload.clone();
        if let AnnotationPayload::Step { number, .. } = &mut payload {
            *number = self.next_step_number();
        }
        let mut copy = Annotation::with_id(next_annotation_id(), payload, source.style);
        copy.translate(offset.x, offset.y);
        if let Some(limit) = clamp_bounds
            && limit.width >= 8.0
            && limit.height >= 8.0
        {
            let b = copy.bounds();
            let mut fix_x = 0.0;
            let mut fix_y = 0.0;
            if b.max_x() > limit.max_x() {
                fix_x = limit.max_x() - b.max_x();
            }
            if b.min_x() + fix_x < limit.min_x() {
                fix_x = limit.min_x() - b.min_x();
            }
            if b.max_y() > limit.max_y() {
                fix_y = limit.max_y() - b.max_y();
            }
            if b.min_y() + fix_y < limit.min_y() {
                fix_y = limit.min_y() - b.min_y();
            }
            if fix_x.abs() > 0.01 || fix_y.abs() > 0.01 {
                copy.translate(fix_x, fix_y);
            }
        }
        let snap = self.objects.clone();
        self.push_undo(snap);
        self.objects.push(Arc::new(copy));
        Some(self.objects.len() - 1)
    }

    pub fn duplicate(
        &mut self,
        index: usize,
        offset: Point,
        clamp_bounds: Option<Rect>,
    ) -> Option<usize> {
        let src = self.objects.get(index)?.clone();
        self.paste_clone(&src, offset, clamp_bounds)
    }

    pub fn clear_all(&mut self) {
        if self.objects.is_empty() {
            return;
        }
        let snap = self.objects.clone();
        self.push_undo(snap);
        self.objects.clear();
    }

    pub fn hit_index(&self, point: Point, tolerance: f64) -> Option<usize> {
        self.objects
            .iter()
            .enumerate()
            .rev()
            .find(|(_, obj)| obj.hit_test(point, tolerance))
            .map(|(i, _)| i)
    }

    pub fn hit_move_index(
        &self,
        point: Point,
        selected_index: Option<usize>,
        active_tool: Option<ToolKind>,
        modifier_held: bool,
        tolerance: f64,
    ) -> Option<usize> {
        if let Some(sel) = selected_index
            && let Some(obj) = self.objects.get(sel)
            && obj.can_directly_grab(active_tool, true, modifier_held)
            && obj.hit_move_target(point, true, tolerance)
        {
            return Some(sel);
        }
        for (idx, obj) in self.objects.iter().enumerate().rev() {
            let is_sel = selected_index == Some(idx);
            if !obj.can_directly_grab(active_tool, is_sel, modifier_held) {
                continue;
            }
            if obj.hit_move_target(point, is_sel, tolerance) {
                return Some(idx);
            }
        }
        None
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.objects, previous);
        self.redo_stack.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = std::mem::replace(&mut self.objects, next);
        self.undo_stack.push(current);
        true
    }

    /// Segmented eraser along drag segment `a -> b`:
    /// - `.pen` / `.highlighter`: densified to <=4pt and cleanly split into surviving segments;
    /// - structured shapes: removed whole when touched.
    pub fn erase_along_segment(&mut self, a: Point, b: Point, radius: f64) -> bool {
        if self.objects.is_empty() {
            return false;
        }
        let r = radius.max(4.0);
        let probe_step = (r * 0.5).max(3.0);
        let seg_len = a.distance_to(b);
        let steps = ((seg_len / probe_step).ceil() as usize).max(1);
        let mut probes = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            probes.push(Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
        }

        let before_count = self.objects.len();
        let mut changed = false;
        let mut rebuilt = Vec::with_capacity(self.objects.len());

        for obj in &self.objects {
            match &obj.payload {
                AnnotationPayload::Pen { points } => {
                    let hit_r = r + obj.style.line_width * 0.5;
                    let chunks = Self::split_polyline(points, a, b, hit_r);
                    if chunks.len() == 1 && chunks[0] == *points {
                        rebuilt.push(Arc::clone(obj));
                    } else {
                        changed = true;
                        for (idx, chunk) in chunks.into_iter().enumerate() {
                            if chunk.len() >= 2 {
                                let id = if idx == 0 {
                                    obj.id
                                } else {
                                    next_annotation_id()
                                };
                                rebuilt.push(Arc::new(Annotation::with_id(
                                    id,
                                    AnnotationPayload::Pen { points: chunk },
                                    obj.style,
                                )));
                            }
                        }
                    }
                }
                AnnotationPayload::Highlighter { points } => {
                    let hit_r = r + obj.style.highlighter_width() * 0.5;
                    let chunks = Self::split_polyline(points, a, b, hit_r);
                    if chunks.len() == 1 && chunks[0] == *points {
                        rebuilt.push(Arc::clone(obj));
                    } else {
                        changed = true;
                        for (idx, chunk) in chunks.into_iter().enumerate() {
                            if chunk.len() >= 2 {
                                let id = if idx == 0 {
                                    obj.id
                                } else {
                                    next_annotation_id()
                                };
                                rebuilt.push(Arc::new(Annotation::with_id(
                                    id,
                                    AnnotationPayload::Highlighter { points: chunk },
                                    obj.style,
                                )));
                            }
                        }
                    }
                }
                _ => {
                    let quick_box = obj.bounds().inset_by(-(r + 2.0), -(r + 2.0));
                    let seg_box = Geometry::normalized_rect(a, b);
                    let touched = quick_box.intersection(seg_box).is_some()
                        && probes.iter().any(|&pt| obj.hit_test(pt, r));
                    if touched {
                        changed = true;
                    } else {
                        rebuilt.push(Arc::clone(obj));
                    }
                }
            }
        }

        if changed || rebuilt.len() != before_count {
            self.replace_objects_without_history(rebuilt);
            true
        } else {
            false
        }
    }

    fn split_polyline(pts: &[Point], a: Point, b: Point, radius: f64) -> Vec<Vec<Point>> {
        if pts.len() < 2 {
            return Vec::new();
        }
        let (mut min_x, mut max_x) = (pts[0].x, pts[0].x);
        let (mut min_y, mut max_y) = (pts[0].y, pts[0].y);
        for p in pts {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        let stroke_box = Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
            .inset_by(-radius, -radius);
        if stroke_box
            .intersection(Geometry::normalized_rect(a, b))
            .is_none()
        {
            return vec![pts.to_vec()];
        }

        let mut dense = Vec::with_capacity(pts.len() * 2);
        dense.push(pts[0]);
        for w in pts.windows(2) {
            let (p0, p1) = (w[0], w[1]);
            let d = p0.distance_to(p1);
            let sub = ((d / 4.0).ceil() as usize).max(1);
            for s in 1..=sub {
                let t = s as f64 / sub as f64;
                dense.push(Point::new(p0.x + (p1.x - p0.x) * t, p0.y + (p1.y - p0.y) * t));
            }
        }

        let mut any_erased = false;
        let mut chunks: Vec<Vec<Point>> = Vec::new();
        let mut current: Vec<Point> = Vec::new();
        for pt in dense {
            if Geometry::distance_to_segment(pt, a, b) <= radius {
                any_erased = true;
                if current.len() >= 2 {
                    chunks.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            } else {
                current.push(pt);
            }
        }
        if current.len() >= 2 {
            chunks.push(current);
        }
        if any_erased { chunks } else { vec![pts.to_vec()] }
    }

    fn push_undo(&mut self, snapshot: Vec<Arc<Annotation>>) {
        self.undo_stack.push(snapshot);
        if self.undo_stack.len() > Self::MAX_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }
}
