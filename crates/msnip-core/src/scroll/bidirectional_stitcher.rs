//! Thread-safe bidirectional scroll stitcher coordinating `ScrollViewTracker`,
//! `ScrollPageCanvas`, `ScrollPageChain`, `ScrollMotionEvidence`, `ScrollInsetPanel`,
//! `ScrollLayoutGuides`, `ScrollForegroundLayout`, `ScrollSidePanels`, page-end edge
//! confirmation, rubber-band settlement, and lock-free preview/final rendering.
//!
//! Ported from `ScrollBidirectionalStitcher.swift`.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::capture_plan::{ScrollEndCoverage, ViewPosition};
use super::foreground_layout::ScrollForegroundLayout;
use super::frame_digest::{FrameStorage, ScrollFrameDigest};
use super::image::{RgbaFrame, ScrollPixelRect, ScrollStitchAxis};
use super::inset_panel::ScrollInsetPanel;
use super::landmarks::{DisplacementOptions, LandmarkLocation, ScrollLandmarks};
use super::layout_guides::ScrollLayoutGuides;
use super::motion_evidence::ScrollMotionEvidence;
use super::overlap_verifier::ScrollOverlapVerifier;
use super::page_break::{
    PageBreakRecord, Reconciliation, ScrollOutputLayout, ScrollPageChain,
};
use super::page_canvas::{CanvasChange, ScrollPageCanvas};
use super::side_panels::ScrollSidePanels;
use super::view_tracker::{ScrollStitchStepResult, ScrollViewTracker, TrackedFrame};

static NEXT_EDGE_MARK_ID: AtomicU64 = AtomicU64::new(1);

/// Identity-compared handle marking when the user began pushing against a page edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EdgeMark {
    id: u64,
    pub visual: bool,
}

impl EdgeMark {
    pub(crate) fn new(visual: bool) -> Self {
        Self {
            id: NEXT_EDGE_MARK_ID.fetch_add(1, Ordering::Relaxed),
            visual,
        }
    }
}

/// Outcome of checking whether a pushed page edge has settled at the true start/end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeCheck {
    /// Confirmed page end; `new == false` means this edge was already confirmed at this position.
    Reached { new: bool },
    /// Frame is still settling; check again shortly.
    Waiting,
    /// Page actually moved, content mutated in place, or stitcher restarted; mark is invalid.
    Stale,
}

/// Live preview snapshot scaled to a fixed cross-axis width along with viewport locator coordinates.
#[derive(Debug, Clone)]
pub struct ScrollStitchPreview {
    pub image: RgbaFrame,
    pub axis: ScrollStitchAxis,
    pub scale: f64,
    pub total_length_px: usize,
    pub window_start_px: usize,
    pub window_length_px: usize,
    pub view_start_px: Option<usize>,
    pub view_length_px: usize,
}

#[derive(Debug, Clone)]
struct EdgeProbe {
    mark: EdgeMark,
    page_id: u64,
    start: Arc<TrackedFrame>,
    boundary: CanvasChange,
    slack: i32,
    seen: Option<i32>,
}

#[derive(Debug, Clone)]
struct LocatedPosition {
    top: i32,
    support_row: Option<usize>,
    reference: Option<Arc<ScrollFrameDigest>>,
}

struct StitcherState {
    tracker: ScrollViewTracker,
    canvas: Option<ScrollPageCanvas>,
    chain: ScrollPageChain,
    direction: ScrollStitchAxis,
    max_height: usize,
    max_pixels: usize,
    undo_budget: usize,
    trim: (usize, usize),
    last_start: usize,
    probe: Option<EdgeProbe>,
    ended: bool,
    limited: bool,
    animation_bands: u16,
    motion_evidence: ScrollMotionEvidence,
    missed_frames: usize,
    disputed_gap: bool,
}

impl StitcherState {
    fn layout(&self) -> Option<ScrollOutputLayout> {
        self.canvas
            .as_ref()
            .map(|c| ScrollOutputLayout::new(c, self.chain.parts()))
    }

    fn reset_tracking(&mut self, undo: bool) {
        self.tracker = ScrollViewTracker::new();
        self.probe = None;
        if undo {
            self.chain.undo();
        } else {
            self.chain = ScrollPageChain::new();
        }
        self.limited = false;
        self.animation_bands = 0;
        self.motion_evidence = ScrollMotionEvidence::new();
        self.missed_frames = 0;
        self.disputed_gap = false;
    }

    fn endpoint(&self, above: bool) -> Option<(&ScrollPageCanvas, Arc<TrackedFrame>)> {
        if self.limited {
            return None;
        }
        let canvas = self.canvas.as_ref()?;
        if self.chain.outer(above).is_some() {
            let part = self.chain.tracked_outer()?;
            if part.above != above {
                return None;
            }
            return Some((&part.page, Arc::clone(part.tip())));
        }
        if !self.tracker.is_locked() {
            return None;
        }
        let view = Arc::clone(self.tracker.last()?);
        Some((canvas, view))
    }

    fn changed_rows(a: &TrackedFrame, b: &TrackedFrame, body: Range<usize>) -> (usize, usize) {
        let from = (a.top + body.start as i32).max(b.top + body.start as i32);
        let to = (a.top + body.end as i32).min(b.top + body.end as i32);
        if from >= to {
            return (0, 0);
        }
        let mut changed = 0usize;
        for p in from..to {
            if a.digest.rows[(p - a.top) as usize]
                .full_diff(&b.digest.rows[(p - b.top) as usize])
                > 6
            {
                changed += 1;
            }
        }
        (changed, (to - from) as usize)
    }

    fn apply_supplement(
        image: &RgbaFrame,
        at_end: bool,
        canvas: &mut ScrollPageCanvas,
        trim: (usize, usize),
        max_height: usize,
        max_pixels: usize,
    ) {
        let trim_side = if at_end { trim.1 } else { trim.0 };
        if image.height <= trim_side {
            return;
        }
        let count = image.height - trim_side;
        let reached = if at_end {
            canvas.high.reached
        } else {
            canvas.low.reached
        };
        let active_len = (canvas.active_rows().end - canvas.active_rows().start).max(0) as usize;
        if !reached || active_len + count > max_height.min(max_pixels / canvas.width().max(1)) {
            return;
        }
        let rows = if at_end {
            trim_side..image.height
        } else {
            0..count
        };
        let extra = image.copy_rows(rows).map(Arc::new);
        if at_end {
            canvas.high.extra = extra;
        } else {
            canvas.low.extra = extra;
        }
    }

    fn locate(
        &self,
        d: &ScrollFrameDigest,
        marks: &ScrollLandmarks,
    ) -> Option<LocatedPosition> {
        let last = self.tracker.last()?;
        let c = self.canvas.as_ref()?;
        let extending = c.low.view.top != c.high.view.top;
        let pair = ScrollOverlapVerifier::new(&last.digest, d, extending);
        let body = if extending {
            c.mask.top..c.height().saturating_sub(c.mask.bottom)
        } else {
            pair.body()
        };
        let mask = marks.excluded_bands(c.mask.columns(c.width())) | self.animation_bands;
        let at_edge = last.top == c.low.view.top || last.top == c.high.view.top;

        if extending
            && at_edge
            && !self.disputed_gap
            && self.animation_bands == 0
            && !self.chain.visible()
            && let Some(recovered) = self.tracker.after_repaint(marks, body.clone(), mask)
        {
            return Some(LocatedPosition {
                top: recovered.top,
                support_row: None,
                reference: Some(recovered.reference),
            });
        }

        let continuous = !extending || (self.tracker.is_locked() && at_edge);
        let local = self.tracker.displacement(
            marks,
            &last.marks,
            body.clone(),
            mask,
            None,
            at_edge,
            continuous.then_some(&pair),
        );
        let down = last.top == c.high.view.top;
        let foreground_position = || -> Option<LocatedPosition> {
            if !extending || !at_edge || self.animation_bands != 0 || self.disputed_gap {
                return None;
            }
            let (ea, la, fm, tm) = if down {
                (last.digest.as_ref(), d, last.marks.as_ref(), marks)
            } else {
                (d, last.digest.as_ref(), marks, last.marks.as_ref())
            };
            let m = ScrollForegroundLayout::displacement(ea, la, &c.mask, fm, tm)?;
            Some(LocatedPosition {
                top: last.top + if down { m.step } else { -m.step },
                support_row: m.support_row,
                reference: None,
            })
        };

        let mut top: Option<i32> = None;
        if let LandmarkLocation::Found(dy) = local {
            let position = last.top + dy;
            if self.tracker.is_locked() {
                if dy != 0
                    && (dy > 0) == down
                    && self.motion_evidence.has_conflict(&last.digest.image, down)
                    && let Some(layout) = foreground_position()
                    && layout.support_row.is_some()
                {
                    return Some(layout);
                }
                return Some(LocatedPosition {
                    top: position,
                    support_row: None,
                    reference: None,
                });
            }
            top = Some(position);
        }
        if local == LandmarkLocation::Ambiguous {
            return foreground_position();
        }

        let mut tested: HashSet<i32> = HashSet::from([last.top]);
        for edge in [&c.first, &c.low.view, &c.high.view] {
            if !tested.insert(edge.top) {
                continue;
            }
            if let LandmarkLocation::Found(dy) = self.tracker.displacement(
                marks,
                &edge.marks,
                body.clone(),
                mask,
                None,
                false,
                None,
            ) {
                let pos = edge.top + dy;
                if let Some(prev_top) = top
                    && prev_top != pos
                {
                    return None;
                }
                top = Some(pos);
            }
        }
        let past = self.tracker.revisit(
            marks,
            body.clone(),
            mask,
            c.low.view.top..=c.high.view.top,
            &tested,
        );
        if past == LandmarkLocation::Ambiguous {
            return None;
        }
        if let LandmarkLocation::Found(pos) = past {
            if let Some(prev_top) = top
                && prev_top != pos
            {
                return None;
            }
            top = Some(pos);
        }
        if let Some(position) = top
            && local != LandmarkLocation::Found(position - last.top)
        {
            let extends_above = last.top == c.low.view.top && position < last.top;
            let extends_below = last.top == c.high.view.top && position > last.top;
            if extends_above || extends_below {
                top = None;
            }
        }
        if let Some(top_val) = top {
            if !self.tracker.is_locked()
                && let Some(layout) = foreground_position()
                && layout.top == top_val
            {
                return Some(layout);
            }
            return Some(LocatedPosition {
                top: top_val,
                support_row: None,
                reference: None,
            });
        }
        if local != LandmarkLocation::Unverified {
            return None;
        }
        if continuous
            && let Some(dy) = ScrollLayoutGuides::displacement(last, d, marks, &c.mask, extending)
            && (!extending || if dy < 0 { last.top == c.low.view.top } else { last.top == c.high.view.top })
        {
            return Some(LocatedPosition {
                top: last.top + dy,
                support_row: None,
                reference: None,
            });
        }
        if at_edge
            && self.tracker.is_locked()
            && mask == 0
            && let Some(dy) =
                ScrollSidePanels::initial_displacement(last, &c.first, d, marks, body)
            && if dy < 0 {
                last.top == c.low.view.top
            } else {
                last.top == c.high.view.top
            }
        {
            return Some(LocatedPosition {
                top: last.top + dy,
                support_row: None,
                reference: None,
            });
        }
        foreground_position()
    }

    fn accept(
        &mut self,
        d: Arc<ScrollFrameDigest>,
        marks: Arc<ScrollLandmarks>,
        position: LocatedPosition,
        exact: bool,
    ) -> Option<Arc<TrackedFrame>> {
        let top = position.top;
        let (lo_top, hi_top, edge, c_width, c_mask, opposite_has_blanks) = {
            let c = self.canvas.as_ref()?;
            let above = top < c.low.view.top;
            let edge = if above {
                Arc::clone(&c.low.view)
            } else {
                Arc::clone(&c.high.view)
            };
            let opp_blanks = if above {
                !c.high.blanks.is_empty()
            } else {
                !c.low.blanks.is_empty()
            };
            (
                c.low.view.top,
                c.high.view.top,
                edge,
                c.width(),
                c.mask.clone(),
                opp_blanks,
            )
        };

        let frame: Arc<TrackedFrame>;
        if top < lo_top || top > hi_top {
            let above = top < lo_top;
            let local = self.tracker.last().is_some_and(|l| l.top == edge.top);
            let mut proposed = top - edge.top;
            if self.limited || (proposed.unsigned_abs() as usize) >= d.height() {
                return None;
            }
            if !local {
                let bands = marks.excluded_bands(c_mask.columns(d.width()));
                let rows = c_mask.top..d.height().saturating_sub(c_mask.bottom);
                let edge_pair = ScrollOverlapVerifier::new(&edge.digest, &d, true);
                let LandmarkLocation::Found(measured) = self.tracker.displacement(
                    &marks,
                    &edge.marks,
                    rows.clone(),
                    bands,
                    Some(edge.top),
                    false,
                    Some(&edge_pair),
                ) else {
                    return None;
                };
                if measured != proposed {
                    if !self.tracker.is_locked()
                        || self.chain.visible()
                        || !opposite_has_blanks
                        || (measured - proposed).abs() > self.tracker.spacing_tolerance()
                        || measured.signum() != proposed.signum()
                        || !d.matches_pixels(
                            &edge.digest.image,
                            measured,
                            ScrollOverlapVerifier::overlapping_rows(rows, measured),
                            0..c_width,
                        )
                    {
                        return None;
                    }
                    proposed = measured;
                }
            }
            let animation = c_mask.animation_lanes(&edge.digest, &d, proposed);
            if animation != 0 {
                if animation.count_ones() < 14 {
                    self.animation_bands = animation;
                }
                return None;
            }
            let anchor = if local {
                position
                    .reference
                    .clone()
                    .or_else(|| self.tracker.last().map(|l| Arc::clone(&l.digest)))
                    .unwrap_or_else(|| Arc::clone(&edge.digest))
            } else {
                Arc::clone(&edge.digest)
            };
            let dy = self.motion_evidence.checked_displacement_digest(
                &anchor,
                &d,
                proposed,
                &c_mask,
                if local { position.support_row } else { None },
            )?;
            if dy != proposed && (exact || !local) {
                return None;
            }
            if !ScrollInsetPanel::permits_write(&edge, &d, &marks, dy, &c_mask) {
                return None;
            }
            if !self.tracker.is_locked() || self.disputed_gap {
                let bottom = d.height().saturating_sub(c_mask.bottom);
                let rows = c_mask.top.min(bottom)..bottom;
                let remote = if self.missed_frames >= 2 {
                    (dy.unsigned_abs() as usize) * 3 >= rows.len()
                } else {
                    (dy.unsigned_abs() as usize) * 4 >= rows.len() * 3
                };
                if remote
                    && !ScrollMotionEvidence::permits_remote_write(
                        &edge.digest.image,
                        &d.image,
                        dy,
                        rows,
                        c_mask.columns(d.width()),
                        &c_mask.overlays,
                    )
                {
                    let closes = self
                        .chain
                        .parts()
                        .iter()
                        .find(|p| p.above == above)
                        .and_then(|p| p.connection(&edge, &marks, &d, &c_mask))
                        .is_some_and(|conn| conn.dy == dy && conn.closes);
                    if !closes {
                        self.disputed_gap = true;
                        return None;
                    }
                }
            }
            frame = Arc::new(TrackedFrame::new(edge.top + dy, Arc::clone(&d), marks));
            let c = self.canvas.as_mut()?;
            if !c.extend(Arc::clone(&frame), above) {
                return None;
            }
            if frame.top != top && !local && c.correct_blank(!above, frame.top - top) {
                self.tracker = ScrollViewTracker::new();
                self.probe = None;
            }
            let trim_sum = self.trim.0 + self.trim.1;
            let limit = d
                .height()
                .saturating_sub(trim_sum)
                .max(self.max_height.min(self.max_pixels / d.width().max(1)));
            if self.chain.visible() {
                let result = self.chain.reconcile(c, above, limit);
                if result != Reconciliation::Accepted {
                    let _ = c.undo();
                    self.limited = result == Reconciliation::Limit;
                    return None;
                }
            }
            if let Some(ref p) = self.probe
                && (p.boundary.above != above || (frame.top - p.start.top).abs() > p.slack)
            {
                self.probe = None;
            }
            self.animation_bands = 0;
            let total_rows = ScrollOutputLayout::new(c, self.chain.parts()).rows_len();
            if total_rows >= limit {
                c.clip_at_limit(total_rows - limit, above);
                self.limited = true;
            }
        } else {
            frame = Arc::new(TrackedFrame::new(top, d, marks));
            if let Some(c) = self.canvas.as_mut() {
                c.refresh(Arc::clone(&frame));
            }
        }
        let mask_now = self.canvas.as_ref()?.mask.clone();
        self.tracker.lock(Arc::clone(&frame), &mask_now);
        Some(frame)
    }

    fn record_miss(
        &mut self,
        digest: Arc<ScrollFrameDigest>,
        marks: Arc<ScrollLandmarks>,
        after_last: &TrackedFrame,
        allow_split: bool,
        previous_focus: Option<usize>,
    ) -> ScrollStitchStepResult {
        let was_locked = self.tracker.is_locked();
        let pending = self.tracker.miss(digest, Arc::clone(&marks));
        if self.disputed_gap || self.animation_bands != 0 || !allow_split {
            self.chain.discard_candidate();
            return ScrollStitchStepResult::MismatchLostOverlap;
        }
        let Some(pending) = pending else {
            self.chain.discard_candidate();
            return ScrollStitchStepResult::MismatchLostOverlap;
        };
        if !Arc::ptr_eq(&pending.marks, &marks) {
            if let Some(prev_focus) = previous_focus
                && marks.identical_samples(&pending.marks)
            {
                self.chain.focus = Some(prev_focus);
                return ScrollStitchStepResult::Unchanged;
            }
            return ScrollStitchStepResult::MismatchLostOverlap;
        }
        let Some(c) = self.canvas.as_ref() else {
            return ScrollStitchStepResult::MismatchLostOverlap;
        };
        let limit = self.max_height.min(self.max_pixels / c.width().max(1));
        self.chain.receive(
            &pending,
            c,
            was_locked.then_some(after_last),
            previous_focus,
            limit,
        )
    }
}

/// Thread-safe bidirectional scroll longshot stitcher.
pub struct BidirectionalScrollStitcher {
    state: Mutex<StitcherState>,
}

impl BidirectionalScrollStitcher {
    pub const DEFAULT_MAX_HEIGHT_PX: usize = 24_000;
    pub const DEFAULT_UNDO_BYTE_BUDGET: usize = 64 * 1024 * 1024;
    pub const DEFAULT_MAX_OUTPUT_PIXELS: usize = 64 * 1024 * 1024;

    pub fn new(axis: ScrollStitchAxis) -> Self {
        Self::with_limits(
            Self::DEFAULT_MAX_HEIGHT_PX,
            axis,
            Self::DEFAULT_UNDO_BYTE_BUDGET,
            Self::DEFAULT_MAX_OUTPUT_PIXELS,
        )
    }

    pub fn with_limits(
        max_height_px: usize,
        axis: ScrollStitchAxis,
        undo_byte_budget: usize,
        max_output_pixels: usize,
    ) -> Self {
        Self {
            state: Mutex::new(StitcherState {
                tracker: ScrollViewTracker::new(),
                canvas: None,
                chain: ScrollPageChain::new(),
                direction: axis,
                max_height: max_height_px.max(1200),
                max_pixels: max_output_pixels.max(1),
                undo_budget: undo_byte_budget,
                trim: (0, 0),
                last_start: 0,
                probe: None,
                ended: false,
                limited: false,
                animation_bands: 0,
                motion_evidence: ScrollMotionEvidence::new(),
                missed_frames: 0,
                disputed_gap: false,
            }),
        }
    }

    pub fn axis(&self) -> ScrollStitchAxis {
        self.state.lock().unwrap().direction
    }

    pub fn total_height_px(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .layout()
            .map(|l| l.rows_len())
            .unwrap_or(0)
    }

    pub fn output_size_px(&self) -> (usize, usize) {
        let s = self.state.lock().unwrap();
        let Some(layout) = s.layout() else {
            return (0, 0);
        };
        let w = layout.main.width();
        let n = layout.rows_len();
        if s.direction == ScrollStitchAxis::Vertical {
            (w, n)
        } else {
            (n, w)
        }
    }

    pub fn prepended_length_px(&self) -> usize {
        let s = self.state.lock().unwrap();
        let Some(layout) = s.layout() else {
            return 0;
        };
        let val = -layout.main.range().start + layout.main.active_rows().start - layout.rows.start;
        val.max(0) as usize
    }

    pub fn can_undo_append(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.chain.visible() || s.canvas.as_ref().is_some_and(|c| c.can_undo())
    }

    pub fn page_breaks(&self) -> Vec<PageBreakRecord> {
        let s = self.state.lock().unwrap();
        s.layout().map(|l| l.page_breaks()).unwrap_or_default()
    }

    pub(crate) fn has_fixed_side_panel(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.canvas
            .as_ref()
            .is_some_and(|c| c.mask.panels.columns().is_some())
    }

    pub(crate) fn first_digest(&self) -> Option<Arc<ScrollFrameDigest>> {
        let s = self.state.lock().unwrap();
        s.canvas.as_ref().map(|c| Arc::clone(&c.first.digest))
    }

    pub(crate) fn confirmed_view_top(&self) -> Option<i32> {
        let s = self.state.lock().unwrap();
        if s.tracker.is_locked() {
            s.tracker.last().map(|l| l.top)
        } else {
            None
        }
    }

    pub(crate) fn view_position(&self, including_candidate: bool) -> Option<ViewPosition> {
        let s = self.state.lock().unwrap();
        if s.tracker.is_locked()
            && let Some(last) = s.tracker.last()
        {
            return Some(ViewPosition {
                top: last.top,
                origin: None,
            });
        }
        let part = if including_candidate {
            s.chain.observed()
        } else {
            s.chain.tracked_outer()
        }?;
        Some(ViewPosition {
            top: part.tip().top,
            origin: Some(part.page.id),
        })
    }

    pub(crate) fn body_length(&self) -> usize {
        let s = self.state.lock().unwrap();
        let Some(c) = s.canvas.as_ref() else {
            return 0;
        };
        c.height()
            .saturating_sub(c.mask.top)
            .saturating_sub(c.mask.bottom.max(c.high.late_footer))
    }

    pub(crate) fn set_context_trim(&self, top: usize, bottom: usize) {
        self.state.lock().unwrap().trim = (top, bottom);
    }

    pub(crate) fn edge_probe(&self, at_end: bool, viewport: usize, visual: bool) -> Option<EdgeMark> {
        let mut s = self.state.lock().unwrap();
        let (page_id, slack, boundary, start) = {
            let (c, v) = s.endpoint(!at_end)?;
            let slack = (c.height().max(viewport) / 3) as i32;
            let dist = if at_end {
                c.high.view.top - v.top
            } else {
                v.top - c.low.view.top
            };
            if !(0..=slack).contains(&dist) {
                return None;
            }
            let (start, rebound) = if visual {
                if s.direction != ScrollStitchAxis::Vertical || !s.chain.parts().is_empty() {
                    return None;
                }
                let prior = c.rebound_start(!at_end, &v)?;
                let peak = if at_end {
                    Arc::clone(&c.high.view)
                } else {
                    Arc::clone(&c.low.view)
                };
                (peak, Some(prior))
            } else {
                (v, None)
            };
            let boundary = rebound.unwrap_or_else(|| c.checkpoint(!at_end));
            (c.id, slack, boundary, start)
        };
        let mark = EdgeMark::new(visual);
        s.probe = Some(EdgeProbe {
            mark,
            page_id,
            start,
            boundary,
            slack,
            seen: None,
        });
        Some(mark)
    }

    pub(crate) fn check_edge(
        &self,
        mark: EdgeMark,
        coverage: Option<&mut ScrollEndCoverage>,
    ) -> EdgeCheck {
        let mut s = self.state.lock().unwrap();
        let Some(p_mark) = s.probe.as_ref().map(|p| p.mark) else {
            return EdgeCheck::Stale;
        };
        if p_mark != mark {
            return EdgeCheck::Stale;
        }
        let above = s.probe.as_ref().unwrap().boundary.above;
        let expected_page_id = s.probe.as_ref().unwrap().page_id;
        let Some((c_id, v, edge_top, edge_reached, body, c_width, rebound_id)) =
            s.endpoint(above).map(|(c, v)| {
                let edge = if above { &c.low } else { &c.high };
                let body = c.mask.top..c.height().saturating_sub(c.mask.bottom);
                let rebound_id = if mark.visual {
                    c.rebound_start(above, &v).map(|ch| ch.id)
                } else {
                    None
                };
                (
                    c.id,
                    v,
                    edge.view.top,
                    edge.reached,
                    body,
                    c.width(),
                    rebound_id,
                )
            })
        else {
            s.probe = None;
            return EdgeCheck::Stale;
        };
        let Some(layout_rows_len) = s.layout().map(|l| l.rows_len()) else {
            s.probe = None;
            return EdgeCheck::Stale;
        };
        if expected_page_id != c_id {
            s.probe = None;
            return EdgeCheck::Stale;
        }
        let sign: i32 = if above { -1 } else { 1 };
        let behind = sign * (edge_top - v.top);
        {
            let p = s.probe.as_mut().unwrap();
            if behind > p.slack {
                s.probe = None;
                return EdgeCheck::Stale;
            }
            if behind > 0 {
                if sign * (v.top - p.boundary.edge.view.top) < 0 {
                    s.probe = None;
                    return EdgeCheck::Stale;
                }
            } else if sign * (v.top - p.start.top) > 0 {
                p.seen = None;
                return EdgeCheck::Waiting;
            }
            if p.seen != Some(v.top) {
                p.seen = Some(v.top);
                return EdgeCheck::Waiting;
            }
        }
        let p = s.probe.take().unwrap();
        if mark.visual && rebound_id != Some(p.boundary.id) {
            return EdgeCheck::Stale;
        }
        let (changed, overlap) = StitcherState::changed_rows(&p.start, &v, body);
        if changed >= 48.max(overlap / 8) {
            return EdgeCheck::Stale;
        }
        if edge_reached {
            return EdgeCheck::Reached { new: false };
        }
        let trim_add = if above { s.trim.0 } else { s.trim.1 };
        let length = (layout_rows_len as i32 - behind + trim_add as i32).max(0) as usize;
        let limit = s.max_height.min(s.max_pixels / c_width.max(1));
        if length > limit {
            return EdgeCheck::Stale;
        }

        let target_is_chain = s.chain.outer(above).is_some();
        let target_canvas: Option<&mut ScrollPageCanvas> = if target_is_chain {
            s.chain.tracked_outer_mut().map(|part| &mut part.page)
        } else {
            s.canvas.as_mut()
        };
        let Some(c) = target_canvas else {
            return EdgeCheck::Stale;
        };
        let mut settled_bounds: Option<(i32, i32, super::static_mask::ScrollStaticMask)> = None;
        if behind > 0 {
            if !c.settle_bounce(&p.boundary, Arc::clone(&v)) {
                return EdgeCheck::Stale;
            }
            settled_bounds = Some((c.low.view.top, c.high.view.top, c.mask.clone()));
        }
        if above {
            c.low.set_reached(true);
        } else {
            c.high.set_reached(true);
        }
        if let Some(cov) = coverage
            && let Some(extra) = cov.supplement(!above, v.top)
            && extra.height <= limit - length
        {
            if above {
                c.low.extra = Some(Arc::new(extra));
            } else {
                c.high.extra = Some(Arc::new(extra));
            }
        }
        if let Some((lo, hi, mask)) = settled_bounds {
            s.tracker.trim_history(lo..=hi);
            s.tracker.lock(v, &mask);
        }
        EdgeCheck::Reached { new: true }
    }

    pub fn reached_rows(&self) -> (usize, usize) {
        let s = self.state.lock().unwrap();
        let Some(c) = s.canvas.as_ref() else {
            return (0, 0);
        };
        let low = s
            .chain
            .outer(true)
            .map(|i| &s.chain.parts()[i].page.low)
            .unwrap_or(&c.low);
        let high = s
            .chain
            .outer(false)
            .map(|i| &s.chain.parts()[i].page.high)
            .unwrap_or(&c.high);
        let top = if low.reached {
            s.trim.0 + low.extra.as_ref().map(|e| e.height).unwrap_or(0)
        } else {
            0
        };
        let bot = if high.reached {
            s.trim.1 + high.extra.as_ref().map(|e| e.height).unwrap_or(0)
        } else {
            0
        };
        (top, bot)
    }

    pub(crate) fn inherit_reached(&self, other: &Self) {
        let ends = {
            let os = other.state.lock().unwrap();
            os.canvas
                .as_ref()
                .map(|c| (c.low.clone(), c.high.clone()))
        };
        let Some((other_low, other_high)) = ends else {
            return;
        };
        let mut s = self.state.lock().unwrap();
        let trim = s.trim;
        let max_height = s.max_height;
        let max_pixels = s.max_pixels;
        let Some(c) = s.canvas.as_mut() else {
            return;
        };
        c.low
            .set_reached(other_low.reached && other_low.view.top == c.low.view.top);
        c.high
            .set_reached(other_high.reached && other_high.view.top == c.high.view.top);
        if let Some(ref extra) = other_low.extra {
            StitcherState::apply_supplement(extra, false, c, trim, max_height, max_pixels);
        }
        if let Some(ref extra) = other_high.extra {
            StitcherState::apply_supplement(extra, true, c, trim, max_height, max_pixels);
        }
    }

    pub(crate) fn complete_first_edge(&self, image: &RgbaFrame, at_end: bool) {
        let mut s = self.state.lock().unwrap();
        let trim = s.trim;
        let max_height = s.max_height;
        let max_pixels = s.max_pixels;
        if let Some(c) = s.canvas.as_mut() {
            let edge_top = if at_end { c.high.view.top } else { c.low.view.top };
            if edge_top == 0 {
                StitcherState::apply_supplement(image, at_end, c, trim, max_height, max_pixels);
            }
        }
    }

    pub fn reset(&self, axis: ScrollStitchAxis) {
        let mut s = self.state.lock().unwrap();
        s.reset_tracking(false);
        s.direction = axis;
        s.canvas = None;
        s.ended = false;
        s.last_start = 0;
        s.trim = (0, 0);
    }

    pub fn undo_last_append(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        let visible = s.chain.visible();
        let edge = if visible {
            s.tracker.last().cloned()
        } else {
            s.canvas.as_mut().and_then(|c| c.undo())
        };
        let Some(edge) = edge else {
            return false;
        };
        let Some((first, low_v, high_v, mask)) = s.canvas.as_ref().map(|c| {
            (
                Arc::clone(&c.first),
                Arc::clone(&c.low.view),
                Arc::clone(&c.high.view),
                c.mask.clone(),
            )
        }) else {
            return false;
        };
        s.reset_tracking(true);
        for frame in [first, low_v, high_v, edge] {
            s.tracker.lock(frame, &mask);
        }
        true
    }

    pub(crate) fn interrupted_capture(&self) -> ScrollStitchStepResult {
        let mut s = self.state.lock().unwrap();
        s.missed_frames = 3.min(s.missed_frames + 1);
        s.chain.discard_candidate();
        s.tracker.interrupt(None)
    }

    /// Ingest a raw captured frame (rotating CW90 automatically when `axis == Horizontal`).
    pub fn ingest(&self, frame: &RgbaFrame) -> ScrollStitchStepResult {
        self.ingest_internal(frame, FrameStorage::Borrowed, false, None, true, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ingest_internal(
        &self,
        frame: &RgbaFrame,
        storage: FrameStorage,
        across_verified_gap: bool,
        context_panel: Option<ScrollPixelRect>,
        rotate: bool,
        veto: Option<&dyn Fn(i32) -> bool>,
    ) -> ScrollStitchStepResult {
        let mut s = self.state.lock().unwrap();
        if s.ended {
            return ScrollStitchStepResult::Unchanged;
        }
        if s.limited {
            return ScrollStitchStepResult::ReachedHeightLimit;
        }
        let pending_before = s.tracker.pending_marks().map(Arc::as_ptr);
        let result = Self::ingest_locked(
            &mut s,
            frame,
            storage,
            across_verified_gap,
            context_panel,
            rotate,
            veto,
        );
        if s.tracker.is_locked() {
            s.missed_frames = 0;
            s.disputed_gap = false;
        } else {
            let pending_after = s.tracker.pending_marks().map(Arc::as_ptr);
            if pending_before.is_none() || pending_before != pending_after {
                s.missed_frames = 3.min(s.missed_frames + 1);
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_locked(
        s: &mut StitcherState,
        frame: &RgbaFrame,
        storage: FrameStorage,
        across_verified_gap: bool,
        context_panel: Option<ScrollPixelRect>,
        rotate: bool,
        veto: Option<&dyn Fn(i32) -> bool>,
    ) -> ScrollStitchStepResult {
        let previous_focus = s.chain.focus;
        let previous_part = s.chain.observed().map(|p| Arc::clone(p.tip()));
        s.chain.focus = None;

        let (input, effective_storage) = if rotate && s.direction == ScrollStitchAxis::Horizontal {
            let Some(rot) = frame.rotate_90_cw() else {
                return if s.tracker.last().is_none() {
                    ScrollStitchStepResult::Unchanged
                } else {
                    s.tracker.interrupt(None)
                };
            };
            (Arc::new(rot), FrameStorage::Owned)
        } else {
            (Arc::new(frame.clone()), storage)
        };
        if input.width < 24 || input.height < 32 {
            return if s.tracker.last().is_none() {
                ScrollStitchStepResult::Unchanged
            } else {
                s.tracker.interrupt(None)
            };
        }
        if let Some(last) = s.tracker.last()
            && (input.width != last.digest.width() || input.height != last.digest.height())
        {
            return s.tracker.interrupt(None);
        }

        let digest = Arc::new(ScrollFrameDigest::build(
            Arc::clone(&input),
            effective_storage,
            context_panel,
        ));
        if s.tracker.last().is_none() || s.canvas.is_none() {
            let Some(copy) = digest.detached_copy() else {
                return ScrollStitchStepResult::MismatchLostOverlap;
            };
            let marks = Arc::new(ScrollLandmarks::new(&digest));
            let first = Arc::new(TrackedFrame::new(0, Arc::new(copy), marks));
            let mut initial = ScrollPageCanvas::new(Arc::clone(&first), s.undo_budget);
            if s.trim.0 + s.trim.1 > 0 && s.trim.0 + s.trim.1 < input.height {
                initial.selected_rows = Some(s.trim.0..(input.height - s.trim.1));
            }
            let n = (initial.active_rows().end - initial.active_rows().start).max(0) as usize;
            s.tracker.lock(first, &initial.mask);
            s.limited = n >= s.max_height.min(s.max_pixels / input.width.max(1));
            let direction = s.direction;
            s.canvas = Some(initial);
            return if direction == ScrollStitchAxis::Vertical {
                ScrollStitchStepResult::Initialized {
                    width_px: input.width,
                    height_px: n,
                }
            } else {
                ScrollStitchStepResult::Initialized {
                    width_px: n,
                    height_px: input.width,
                }
            };
        }

        if across_verified_gap {
            return s.tracker.interrupt(Some(Arc::new(ScrollLandmarks::new(&digest))));
        }

        let last = Arc::clone(s.tracker.last().unwrap());
        let was_locked = s.tracker.is_locked();
        let revision = s.canvas.as_ref().unwrap().refresh_revision();

        if was_locked {
            if digest.rows.len() == last.digest.rows.len()
                && digest
                    .rows
                    .iter()
                    .zip(last.digest.rows.iter())
                    .all(|(a, b)| a.bands == b.bands && a.chroma == b.chroma && a.energy == b.energy)
            {
                if ScrollFrameDigest::scroller_zone_differs(&digest, &last.digest)
                    && let Some(copy) = digest.detached_copy()
                {
                    let f = Arc::new(TrackedFrame::new(
                        last.top,
                        Arc::new(copy),
                        Arc::clone(&last.marks),
                    ));
                    s.canvas.as_mut().unwrap().refresh(f);
                }
                return if s.canvas.as_ref().unwrap().refresh_revision() == revision {
                    ScrollStitchStepResult::Unchanged
                } else {
                    ScrollStitchStepResult::Refreshed
                };
            }
            if s.canvas
                .as_mut()
                .unwrap()
                .stationary_refresh(&digest, last.top, &last)
            {
                return if s.canvas.as_ref().unwrap().refresh_revision() == revision {
                    ScrollStitchStepResult::Unchanged
                } else {
                    ScrollStitchStepResult::Refreshed
                };
            }
        }

        let marks = Arc::new(ScrollLandmarks::new(&digest));
        let (body, bands, c_is_single) = {
            let c = s.canvas.as_ref().unwrap();
            let body = c.mask.top..c.height().saturating_sub(c.mask.bottom);
            let bands = marks.excluded_bands(c.mask.columns(c.width()));
            (body, bands, c.length() == c.height())
        };
        let stationary = |ref_frame: &TrackedFrame, reflow: bool| -> bool {
            let limit = 2.max(body.len() / 4);
            if !reflow && digest.changed_rows(&ref_frame.digest, body.clone(), limit) >= limit {
                return false;
            }
            marks.stationary_content(&ref_frame.marks, body.clone(), bands, reflow)
        };

        if was_locked {
            if stationary(&last, digest.track_changed(&last.digest)) {
                return ScrollStitchStepResult::Unchanged;
            }
            if let Some(changed) = marks.local_change(&last.marks, body.clone(), bands, c_is_single) {
                if c_is_single {
                    s.animation_bands = changed;
                }
                return ScrollStitchStepResult::Unchanged;
            }
        }

        let mut allow_split = veto.is_none();
        let located = s.locate(&digest, &marks).or_else(|| {
            match s.canvas.as_ref().unwrap().recall(&digest, &marks) {
                LandmarkLocation::Found(old) => Some(LocatedPosition {
                    top: old,
                    support_row: None,
                    reference: None,
                }),
                LandmarkLocation::Ambiguous => {
                    allow_split = false;
                    None
                }
                _ => None,
            }
        });

        let Some(position) = located else {
            if !was_locked
                && let Some(ref reference) = previous_part
                && (marks
                    .local_change(&reference.marks, body.clone(), bands, false)
                    .is_some()
                    || stationary(reference, false))
            {
                s.chain.focus = previous_focus;
                return if previous_focus.is_some() {
                    ScrollStitchStepResult::Unchanged
                } else {
                    ScrollStitchStepResult::MismatchLostOverlap
                };
            }

            if !was_locked
                && allow_split
                && !s.disputed_gap
                && !s.chain.visible()
                && (c_is_single || s.animation_bands == 0)
            {
                let steps = {
                    let c = s.canvas.as_ref().unwrap();
                    let shares = |keys: &HashSet<u64>| c.shares_ink(keys);
                    let ctx = c.recovery_context(&last, &shares);
                    s.tracker.recovery(&ctx, &digest, &marks, s.missed_frames)
                };
                if let Some(steps) = steps
                    && let Some(copy) = digest.detached_copy()
                {
                    let saved_tracker = s.tracker.clone();
                    let saved_motion = s.motion_evidence.clone();
                    let saved_anim = s.animation_bands;
                    let saved_probe = s.probe.clone();
                    let old_active = {
                        let r = s.canvas.as_ref().unwrap().active_rows();
                        (r.end - r.start).max(0) as usize
                    };
                    if s.accept(
                        Arc::clone(&steps.via.digest),
                        Arc::clone(&steps.via.marks),
                        LocatedPosition {
                            top: steps.first_top,
                            support_row: None,
                            reference: None,
                        },
                        true,
                    )
                    .is_some()
                    {
                        if let Some(blank) = steps.blank {
                            let c = s.canvas.as_mut().unwrap();
                            if steps.first_top < last.top {
                                c.low.blanks.push(blank);
                            } else {
                                c.high.blanks.push(blank);
                            }
                        }
                        if s.limited
                            || s.accept(
                                Arc::new(copy),
                                Arc::clone(&marks),
                                LocatedPosition {
                                    top: steps.total_top,
                                    support_row: None,
                                    reference: None,
                                },
                                true,
                            )
                            .is_some()
                        {
                            let _ = s.tracker.take_waiting();
                            s.chain.discard_candidate();
                            let total = {
                                let r = s.canvas.as_ref().unwrap().active_rows();
                                (r.end - r.start).max(0) as usize
                            };
                            return if s.limited {
                                ScrollStitchStepResult::ReachedHeightLimit
                            } else {
                                ScrollStitchStepResult::Appended {
                                    added_px: total.saturating_sub(old_active),
                                    total_height_px: total,
                                }
                            };
                        }
                        let _ = s.canvas.as_mut().unwrap().undo();
                    }
                    s.tracker = saved_tracker;
                    s.motion_evidence = saved_motion;
                    s.animation_bands = saved_anim;
                    s.probe = saved_probe;
                }
            }
            return s.record_miss(digest, marks, &last, allow_split, previous_focus);
        };

        let top = position.top;
        if veto.is_some_and(|f| f(top - last.top)) {
            return s.tracker.interrupt(Some(marks));
        }
        let previous_length = s.canvas.as_ref().unwrap().length();
        let previous_output = if s.chain.visible() {
            Some(ScrollOutputLayout::new(s.canvas.as_ref().unwrap(), s.chain.parts()).rows_len())
        } else {
            None
        };
        let Some(copy) = digest.detached_copy() else {
            return s.tracker.interrupt(None);
        };
        let copy = Arc::new(copy);
        let Some(accepted) = s.accept(Arc::clone(&copy), Arc::clone(&marks), position, false) else {
            if s.limited {
                return ScrollStitchStepResult::ReachedHeightLimit;
            }
            let _ = s.tracker.miss(copy, marks);
            return ScrollStitchStepResult::MismatchLostOverlap;
        };

        if !was_locked {
            let buffered = s.tracker.take_waiting();
            let mut ref_frame = Arc::clone(&accepted);
            for pending in buffered.into_iter().rev() {
                let pm = Arc::clone(&pending.marks);
                let mask = s.canvas.as_ref().unwrap().mask.clone();
                let opts = DisplacementOptions {
                    backfill: true,
                    ..Default::default()
                };
                let LandmarkLocation::Found(dy) = pm.displacement_with(
                    &ref_frame.marks,
                    mask.top..input.height.saturating_sub(mask.bottom),
                    pm.excluded_bands(mask.columns(input.width)),
                    &opts,
                ) else {
                    break;
                };
                if (dy.unsigned_abs() as usize) >= input.height {
                    break;
                }
                let Some(next) = s.accept(
                    pending.digest,
                    pm,
                    LocatedPosition {
                        top: ref_frame.top + dy,
                        support_row: None,
                        reference: None,
                    },
                    false,
                ) else {
                    break;
                };
                ref_frame = next;
            }
            if !Arc::ptr_eq(&ref_frame, &accepted) {
                let mask = s.canvas.as_ref().unwrap().mask.clone();
                s.tracker.lock(Arc::clone(&accepted), &mask);
            }
        }
        s.chain.discard_candidate();
        if s.limited {
            return ScrollStitchStepResult::ReachedHeightLimit;
        }
        let new_length = s.canvas.as_ref().unwrap().length();
        if new_length > previous_length {
            let total =
                ScrollOutputLayout::new(s.canvas.as_ref().unwrap(), s.chain.parts()).rows_len();
            let added = previous_output
                .map(|prev| total.saturating_sub(prev))
                .unwrap_or(new_length - previous_length);
            return if added > 0 {
                ScrollStitchStepResult::Appended {
                    added_px: added,
                    total_height_px: total,
                }
            } else {
                ScrollStitchStepResult::ScrolledBackward
            };
        }
        if !was_locked || accepted.top != last.top {
            ScrollStitchStepResult::ScrolledBackward
        } else if s.canvas.as_ref().unwrap().refresh_revision() == revision {
            ScrollStitchStepResult::Unchanged
        } else {
            ScrollStitchStepResult::Refreshed
        }
    }

    pub fn render_final_image(&self) -> Option<RgbaFrame> {
        let plan = {
            let s = self.state.lock().unwrap();
            let layout = s.layout()?;
            layout.render_plan(layout.rows.clone(), 1.0, s.direction)
        };
        plan.render()
    }

    pub fn finish_and_render(&self) -> Option<RgbaFrame> {
        let plan = {
            let mut s = self.state.lock().unwrap();
            if s.ended {
                return None;
            }
            let mut layout = s.layout()?;
            let axis = s.direction;
            s.ended = true;
            s.canvas = None;
            s.reset_tracking(false);
            layout.release_history();
            layout.render_plan(layout.rows.clone(), 1.0, axis)
        };
        plan.render()
    }

    pub fn render_preview(&self, cross_px: usize, long_px: usize) -> Option<ScrollStitchPreview> {
        if cross_px <= 8 || long_px <= 8 {
            return None;
        }
        let (plan, axis, scale, total_len, start, shown, view, n) = {
            let mut s = self.state.lock().unwrap();
            let layout = s.layout()?;
            let c = &layout.main;
            let r = layout.rows.clone();
            let total_len = layout.rows_len();
            if total_len == 0 || c.width() == 0 {
                return None;
            }
            let scale = cross_px as f64 / c.width() as f64;
            let shown = total_len.min(1.max((long_px as f64 / scale) as usize));
            let n = c.height().saturating_sub(s.trim.0 + s.trim.1);
            let top = if s.tracker.is_locked() {
                s.tracker.last().map(|l| l.top)
            } else {
                s.chain.focus.and_then(|idx| layout.tip(idx))
            };
            let view = top.map(|t| {
                ((t + s.trim.0 as i32 - r.start).max(0) as usize)
                    .min(total_len.saturating_sub(n))
            });
            let centered = view
                .map(|v| {
                    let half_diff = (n as isize - shown as isize) / 2;
                    (v as isize + half_diff).max(0) as usize
                })
                .unwrap_or(s.last_start);
            let start = centered.min(total_len.saturating_sub(shown));
            s.last_start = start;
            let win_lo = r.start + start as i32;
            let win_hi = win_lo + shown as i32;
            let axis = s.direction;
            let plan = layout.render_plan(win_lo..win_hi, scale, axis);
            (plan, axis, scale, total_len, start, shown, view, n)
        };
        let image = plan.render()?;
        Some(ScrollStitchPreview {
            image,
            axis,
            scale,
            total_length_px: total_len,
            window_start_px: start,
            window_length_px: shown,
            view_start_px: view,
            view_length_px: n,
        })
    }
}
