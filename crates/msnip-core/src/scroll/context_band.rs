//! Context-band classification (`ScrollContextBand`) and the top-level scroll longshot
//! session entrypoint (`ScrollContextStitcher`) supporting narrow-selection context
//! expansion, idle reflow protection, horizontal rotation, edge confirmation, undo, and
//! final cropped RGBA rendering.
//!
//! Ported from `ScrollContextBand.swift`.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use super::bidirectional_stitcher::{
    BidirectionalScrollStitcher, EdgeCheck, EdgeMark, ScrollStitchPreview,
};
use super::capture_plan::{
    ContextRowKind, ContextRowObservation, ScrollCapturePlan, ScrollContextGeometry,
    ScrollEndCoverage, ViewPosition, classify_context_rows,
};
use super::frame_digest::{FrameStorage, ScrollFrameDigest};
use super::image::{RgbaFrame, ScrollStitchAxis};
use super::input_activity::ScrollInputActivity;
use super::inset_panel::ScrollInsetPanel;
use super::landmarks::{DisplacementOptions, LandmarkLocation, ScrollLandmarks};
use super::overlap_verifier::ScrollOverlapVerifier;
use super::page_break::PageBreakRecord;
use super::static_mask::ScrollStaticMask;
use super::view_tracker::ScrollStitchStepResult;

/// Progress snapshot delivered alongside each ingested frame without re-locking the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StitcherProgress {
    pub position: Option<ViewPosition>,
    pub size: (usize, usize),
    pub axis: ScrollStitchAxis,
    pub can_undo: bool,
    pub viewport: usize,
    pub has_fixed_side_panel: bool,
}

/// Context-band discovery and step-veto logic for narrow selections.
pub struct ScrollContextBand;

impl ScrollContextBand {
    fn motion(a: &ScrollFrameDigest, b: &ScrollFrameDigest, wide: bool) -> (u16, Option<i32>) {
        let rows = 0..b.rows.len();
        let moving = ScrollStaticMask::moving_bands(&a.rows, &b.rows, rows.clone());
        if moving == 0 {
            return (0, None);
        }
        let live = ScrollLandmarks::new(b);
        let reference = ScrollLandmarks::new(a);
        if wide
            && live
                .local_change(&reference, rows.clone(), 0, true)
                .is_some()
        {
            return (moving, Some(0));
        }
        let opts = DisplacementOptions {
            tracking: wide,
            repaint: wide,
            ..Default::default()
        };
        match live.displacement_with(&reference, rows, !moving, &opts) {
            LandmarkLocation::Found(dy) => (moving, Some(dy)),
            _ => (moving, None),
        }
    }

    fn scrolling(selection: &Range<usize>, masks: &[u16]) -> Option<Range<usize>> {
        let first = selection.clone().find(|&y| masks[y] != 0)?;
        let last = selection.clone().rev().find(|&y| masks[y] != 0)?;
        Some(first..(last + 1))
    }

    fn has_enough_ink(rows: &[ContextRowKind], minimum: Option<usize>) -> bool {
        let needed = minimum.unwrap_or_else(|| 12.max(rows.len() / 4));
        let mut ink = 0usize;
        for &row in rows {
            if row == ContextRowKind::Follows {
                ink += 1;
                if ink >= needed {
                    return true;
                }
            }
        }
        false
    }

    fn aligned_window(
        pair: &ScrollOverlapVerifier<'_>,
        selection: &Range<usize>,
        masks: &[u16],
        dy: i32,
        core: &Range<usize>,
    ) -> Option<ContextRowObservation> {
        let h = masks.len();
        let mut kinds = vec![ContextRowKind::Neutral; h];
        let mut supported = 0usize;
        let mut first = h;
        let mut last = 0usize;
        let y_lo = 0isize.max(-(dy as isize)) as usize;
        let y_hi = (h as isize).min(h as isize - dy as isize).max(0) as usize;
        for y in y_lo..y_hi {
            let old = (y as isize + dy as isize) as usize;
            let active = masks[y] & masks[old];
            let m = pair.aligned_bands(old, y, active, 6, 6);
            if m.matching * 2 <= active.count_ones() as usize || m.moving == 0 {
                continue;
            }
            first = first.min(y).min(old);
            last = last.max(y).max(old);
            if selection.contains(&y) || selection.contains(&old) {
                supported += 1;
                kinds[y] = ContextRowKind::Follows;
                kinds[old] = ContextRowKind::Follows;
            }
        }
        if supported < 12.max(selection.len() / 8) || first >= h / 4 || last <= 3 * h / 4 {
            return None;
        }
        let body = Self::scrolling(&(0..h), masks)?;
        let top = body.start.max(core.start);
        let bottom = body.end.min(core.end);
        let top_pad = if body.start > 0 { 8 } else { 0 };
        let bot_pad = if body.end < h { 8 } else { 0 };
        if (core.start != 0 && first >= top + top_pad)
            || (core.end != h && last < bottom.saturating_sub(bot_pad))
        {
            return None;
        }
        let margin = 1.max(h / 64);
        if first.saturating_sub(body.start) <= margin {
            first = body.start;
        }
        if body.end.saturating_sub(1 + last) <= margin {
            last = body.end - 1;
        }
        kinds[first] = ContextRowKind::Follows;
        kinds[last] = ContextRowKind::Follows;
        Some(ContextRowObservation {
            kinds,
            dy,
            bridged: true,
        })
    }

    fn classify_inner(
        a: &ScrollFrameDigest,
        b: &ScrollFrameDigest,
        selection: &Range<usize>,
        wide_core: Option<&Range<usize>>,
    ) -> Option<ContextRowObservation> {
        let (bands, dy) = Self::motion(a, b, wide_core.is_some());
        let dy = dy?;
        if dy == 0 {
            return wide_core.map(|_| ContextRowObservation {
                kinds: Vec::new(),
                dy: 0,
                bridged: false,
            });
        }
        let masks = ScrollStaticMask::context_bands(a, b, dy, bands);
        if let Some(core) = wide_core {
            return Self::aligned_window(&ScrollOverlapVerifier::new(a, b, true), selection, &masks, dy, core);
        }
        let rows = Self::scrolling(selection, &masks)?;
        classify_context_rows(&a.rows, &b.rows, rows, &masks, dy)
    }

    /// Classify which rows outside `selection` scroll together with the selection.
    pub fn classify(
        previous: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        selection: Range<usize>,
        core: Range<usize>,
        first_step: bool,
    ) -> Option<ContextRowObservation> {
        let height = current.rows.len();
        if height < 32
            || previous.rows.len() != height
            || previous.width() != current.width()
            || selection.is_empty()
            || selection.start < core.start
            || selection.end > core.end
        {
            return None;
        }
        if core.len() >= height {
            return Self::classify_inner(previous, current, &selection, None);
        }
        if first_step
            && let Some(wide) = Self::classify_inner(previous, current, &selection, Some(&core))
        {
            return Some(wide);
        }
        let local = (selection.start - core.start)..(selection.end - core.start);
        let a = ScrollContextStitcher::crop(&previous.image, core.clone())?;
        let b = ScrollContextStitcher::crop(&current.image, core.clone())?;
        let da = ScrollFrameDigest::from_owned(Arc::new(a));
        let db = ScrollFrameDigest::from_owned(Arc::new(b));
        let mut inner = Self::classify_inner(&da, &db, &local, None)?;
        let mut kinds = vec![ContextRowKind::Contrary; height];
        for y in core.clone() {
            kinds[y] = inner.kinds[y - core.start];
        }
        if inner.bridged
            && let Some(wide) = Self::classify_inner(previous, current, &selection, None)
            && wide.dy == inner.dy
        {
            let edges = [0..core.start, core.end..height];
            let witnessed = edges.iter().all(|edge| {
                if edge.is_empty() {
                    return true;
                }
                let adjacent = if edge.start == 0 {
                    if let Some(rel) = wide.kinds[edge.clone()]
                        .iter()
                        .rposition(|&k| k == ContextRowKind::Contrary)
                    {
                        (edge.start + rel + 1)..edge.end
                    } else {
                        edge.clone()
                    }
                } else if edge.end == height {
                    if let Some(rel) = wide.kinds[edge.clone()]
                        .iter()
                        .position(|&k| k == ContextRowKind::Contrary)
                    {
                        edge.start..(edge.start + rel)
                    } else {
                        edge.clone()
                    }
                } else {
                    edge.clone()
                };
                Self::has_enough_ink(&wide.kinds[adjacent], None)
            });
            for edge in edges {
                for y in edge {
                    let kind = wide.kinds[y];
                    kinds[y] = if witnessed || kind == ContextRowKind::Contrary {
                        kind
                    } else {
                        ContextRowKind::Neutral
                    };
                }
            }
        }
        inner.kinds = kinds;
        Some(inner)
    }

    /// Verify a large narrow-selection step (`|dy| > selection / 2`) against full-frame evidence.
    pub fn permits_step(
        previous: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        selection: Option<Range<usize>>,
    ) -> bool {
        let h = current.rows.len();
        if h != previous.rows.len() || previous.width() != current.width() {
            return false;
        }
        let (bands, cand_dy) = Self::motion(previous, current, false);
        if let Some(d) = cand_dy
            && (d - dy).abs() > 2
        {
            return false;
        }
        let Some(selection) = selection else {
            return true;
        };
        if dy == 0 || (dy.unsigned_abs() as usize) >= h.saturating_sub(8) || bands == 0 {
            return false;
        }
        let masks = ScrollStaticMask::context_bands(previous, current, dy, bands);
        let Some(core) = Self::scrolling(&selection, &masks) else {
            return false;
        };
        let Some(observed) =
            classify_context_rows(&previous.rows, &current.rows, core.clone(), &masks, dy)
        else {
            return false;
        };
        let (rows, _) = Self::band(&observed.kinds, core.clone());
        let side = if core.start > h - core.end {
            rows.start..core.start
        } else {
            core.end..rows.end
        };
        let side_rows = core.start.max(h - core.end);
        Self::has_enough_ink(
            &observed.kinds[side],
            Some(24.max(core.len().min(side_rows) / 2)),
        )
    }

    /// Expand outward from `selection` through following/unverified rows, stopping at any `Contrary` row.
    pub fn band(merged: &[ContextRowKind], selection: Range<usize>) -> (Range<usize>, bool) {
        let h = merged.len();
        if merged.is_empty() {
            return (selection, false);
        }
        let mut top = selection.start;
        let mut bottom = selection.end;
        let mut y = selection.start as isize - 1;
        while y >= 0 && merged[y as usize] != ContextRowKind::Contrary {
            if merged[y as usize] != ContextRowKind::Neutral {
                top = y as usize;
            }
            y -= 1;
        }
        let mut y2 = selection.end;
        while y2 < h && merged[y2] != ContextRowKind::Contrary {
            if merged[y2] != ContextRowKind::Neutral {
                bottom = y2 + 1;
            }
            y2 += 1;
        }
        let rows = top..top.max(bottom);
        let unverified = rows
            .clone()
            .any(|r| merged[r] == ContextRowKind::Unverified && !selection.contains(&r));
        (rows, unverified)
    }
}

struct BufferedEntry {
    image: Arc<RgbaFrame>,
    confirmed_top: Option<i32>,
    step: Option<i32>,
}

struct Candidates {
    base: Arc<ScrollFrameDigest>,
    expanded: bool,
    last_frame: Arc<ScrollFrameDigest>,
    narrow_ref: Arc<ScrollFrameDigest>,
    buffered: Vec<BufferedEntry>,
    steps: usize,
    kinds: Vec<ContextRowKind>,
}

impl Candidates {
    fn new(first: Arc<ScrollFrameDigest>, expanded: bool) -> Self {
        Self {
            base: Arc::clone(&first),
            expanded,
            last_frame: Arc::clone(&first),
            narrow_ref: first,
            buffered: Vec::new(),
            steps: 0,
            kinds: Vec::new(),
        }
    }

    fn observe(
        &mut self,
        next: Option<&ContextRowObservation>,
        selection: &Range<usize>,
    ) -> Option<i32> {
        let next = next?;
        self.steps += 1;
        if self.kinds.is_empty() {
            self.kinds = next.kinds.clone();
        } else {
            for (slot, &k) in self.kinds.iter_mut().zip(next.kinds.iter()) {
                if k > *slot {
                    *slot = k;
                }
            }
        }
        if !self.expanded || (next.dy.unsigned_abs() as usize) >= selection.len() {
            return None;
        }
        let moving = selection
            .clone()
            .filter(|&y| next.kinds[y] == ContextRowKind::Follows)
            .count();
        (moving * 2 >= selection.len()).then_some(next.dy)
    }
}

struct ScrollContextRun {
    selection: Option<Range<usize>>,
    inner: BidirectionalScrollStitcher,
    capture_size: Option<(usize, usize)>,
    band: Option<Range<usize>>,
    candidates: Option<Candidates>,
    settled: bool,
    context_ruled_out: bool,
    fallback: Option<(Arc<RgbaFrame>, Option<Arc<ScrollFrameDigest>>)>,
    normalized: bool,
}

impl ScrollContextRun {
    const MAX_BUFFERED: usize = 6;

    fn new(axis: ScrollStitchAxis, selection: Option<Range<usize>>, normalized: bool) -> Self {
        Self {
            selection,
            inner: BidirectionalScrollStitcher::new(axis),
            capture_size: None,
            band: None,
            candidates: None,
            settled: false,
            context_ruled_out: false,
            fallback: None,
            normalized,
        }
    }

    fn reference_digest(&mut self) -> Option<Arc<ScrollFrameDigest>> {
        let (img, cached) = self.fallback.as_mut()?;
        if let Some(d) = cached {
            return Some(Arc::clone(d));
        }
        let d = Arc::new(ScrollFrameDigest::build(
            Arc::clone(img),
            FrameStorage::Owned,
            None,
        ));
        *cached = Some(Arc::clone(&d));
        Some(d)
    }

    fn clear_pending(&mut self) {
        self.candidates = None;
        self.fallback = None;
        self.settled = true;
    }

    fn settle(&mut self) {
        self.fallback = self.candidates.as_ref().map(|c| {
            (
                Arc::clone(&c.narrow_ref.image),
                Some(Arc::clone(&c.narrow_ref)),
            )
        });
        self.candidates = None;
        self.settled = true;
    }

    fn undo(&mut self) -> bool {
        if !self.inner.undo_last_append() {
            return false;
        }
        let ref_img = self.inner.confirmed_view_top().and_then(|top| {
            let c = self.candidates.as_ref()?;
            if top == 0 {
                Some(Arc::clone(&c.base.image))
            } else {
                c.buffered
                    .iter()
                    .rev()
                    .find(|e| e.confirmed_top == Some(top))
                    .map(|e| Arc::clone(&e.image))
            }
        });
        self.clear_pending();
        self.fallback = ref_img.map(|img| (img, None));
        true
    }

    fn idle_candidate(
        &self,
        frame: &RgbaFrame,
        previous: Option<Arc<ScrollFrameDigest>>,
    ) -> Option<Arc<ScrollFrameDigest>> {
        if self.capture_size != Some((frame.width, frame.height)) {
            return None;
        }
        let live = ScrollFrameDigest::build(Arc::new(frame.clone()), FrameStorage::Borrowed, None);
        if let Some(prev) = previous
            && live.changed_rows(&prev, 0..live.rows.len(), 2) < 2
        {
            return Some(prev);
        }
        if self.inner.axis() == ScrollStitchAxis::Vertical
            && let Some(base) = self
                .candidates
                .as_ref()
                .map(|c| Arc::clone(&c.base))
                .or_else(|| self.inner.first_digest())
            && live.changed_rows(&base, 0..live.rows.len(), 2) < 2
        {
            return None;
        }
        live.detached_copy().map(Arc::new)
    }

    fn route(
        &mut self,
        frame: &RgbaFrame,
        cached: Option<Arc<ScrollFrameDigest>>,
        owned: bool,
        mut recovery: Option<&mut ScrollEndCoverage>,
        full: Option<&RgbaFrame>,
    ) -> ScrollStitchStepResult {
        let size = (frame.width, frame.height);
        if let Some(cap) = self.capture_size
            && cap != size
        {
            return self.inner.interrupted_capture();
        }
        if let Some(ref sel) = self.selection
            && (sel.is_empty() || sel.end > size.1)
        {
            return self.inner.interrupted_capture();
        }
        let result = self.route_body(frame, cached, owned, &mut recovery, full);
        if self.capture_size.is_none() && self.inner.total_height_px() > 0 {
            self.capture_size = Some(size);
        }
        result
    }

    fn route_body(
        &mut self,
        frame: &RgbaFrame,
        cached: Option<Arc<ScrollFrameDigest>>,
        owned: bool,
        recovery: &mut Option<&mut ScrollEndCoverage>,
        full: Option<&RgbaFrame>,
    ) -> ScrollStitchStepResult {
        let size = (frame.width, frame.height);
        if self.inner.axis() == ScrollStitchAxis::Horizontal && !self.normalized {
            let rows = self.selection.clone().unwrap_or(0..size.1);
            let Some(selected) = ScrollContextStitcher::crop(frame, rows) else {
                return self.inner.interrupted_capture();
            };
            return self.inner.ingest(&selected);
        }
        let Some(sel) = self.selection.clone().filter(|s| s.len() < size.1) else {
            let st = if cached.is_some() || owned {
                FrameStorage::Owned
            } else {
                FrameStorage::Borrowed
            };
            return self
                .inner
                .ingest_internal(frame, st, false, None, false, None);
        };
        if self.settled {
            if let Some(ref band) = self.band.clone() {
                return self.ingest_rows(frame, band.clone(), None);
            }
            return self.ingest_settled_narrow(frame, sel);
        }

        let live = cached.unwrap_or_else(|| {
            Arc::new(ScrollFrameDigest::build(
                Arc::new(frame.clone()),
                if owned {
                    FrameStorage::Owned
                } else {
                    FrameStorage::Borrowed
                },
                None,
            ))
        });
        if self.candidates.is_none() {
            let result = self.ingest_rows(frame, sel, None);
            if let Some(copy) = live.detached_copy() {
                self.candidates = Some(Candidates::new(Arc::new(copy), false));
            } else {
                self.settle();
            }
            return result;
        }

        let (previous, first, prev_steps, narrow_ref) = {
            let p = self.candidates.as_ref().unwrap();
            (
                Arc::clone(&p.last_frame),
                p.buffered.is_empty(),
                p.steps,
                Arc::clone(&p.narrow_ref),
            )
        };
        let core = ScrollContextGeometry::core_rows(frame.height, sel.clone());
        let changed = live.changed_rows(&previous, core.clone(), 2.max(core.len().div_ceil(4)));
        let observation = if changed < 2 {
            None
        } else {
            ScrollContextBand::classify(&previous, &live, sel.clone(), core.clone(), prev_steps == 0)
        };
        if observation.as_ref().is_some_and(|o| o.dy == 0) {
            return ScrollStitchStepResult::Unchanged;
        }
        let can_expand = observation
            .as_ref()
            .map(|o| o.bridged && (o.dy.unsigned_abs() as usize) * 2 <= sel.len())
            .unwrap_or(true);
        if first
            && can_expand
            && changed * 4 >= core.len()
            && let Some(full_img) = full
            && let Some(cov) = recovery.as_mut()
            && let Some(original) = cov.retry_window()
        {
            self.selection = Some(cov.plan().selection.clone());
            self.capture_size = Some((original.width(), original.height()));
            self.candidates = Some(Candidates::new(Arc::new(original), true));
            return self.route(full_img, None, false, None, None);
        }

        let first_bridge = if first
            && self.inner.total_height_px() == sel.len()
            && observation.as_ref().is_some_and(|o| o.bridged)
        {
            observation.as_ref().map(|o| o.dy)
        } else {
            None
        };
        let crosses_selection = first_bridge
            .is_some_and(|dy| (dy.unsigned_abs() as usize) >= sel.len());
        let veto = |dy: i32| -> bool {
            (dy.unsigned_abs() as usize) * 2 > sel.len()
                && !ScrollContextBand::permits_step(&narrow_ref, &live, dy, Some(sel.clone()))
        };
        let result = Self::feed(
            frame,
            sel.clone(),
            &self.inner,
            FrameStorage::Borrowed,
            crosses_selection,
            None,
            Some(&veto),
        )
        .unwrap_or(ScrollStitchStepResult::Unchanged);
        if changed < 2 {
            return result;
        }
        let Some(copy) = live.detached_copy() else {
            self.settle();
            return result;
        };
        let copy = Arc::new(copy);
        {
            let pending = self.candidates.as_mut().unwrap();
            pending.last_frame = Arc::clone(&copy);
            if matches!(
                result,
                ScrollStitchStepResult::Initialized { .. }
                    | ScrollStitchStepResult::Appended { .. }
                    | ScrollStitchStepResult::ScrolledBackward
                    | ScrollStitchStepResult::Unchanged
                    | ScrollStitchStepResult::Refreshed
            ) {
                pending.narrow_ref = Arc::clone(&copy);
            }
        }
        if first
            && observation.is_none()
            && matches!(
                result,
                ScrollStitchStepResult::Unchanged | ScrollStitchStepResult::Refreshed
            )
            && changed * 4 < core.len()
        {
            return result;
        }
        let confirmed_top = match result {
            ScrollStitchStepResult::Appended { .. } | ScrollStitchStepResult::ScrolledBackward => {
                self.inner.confirmed_view_top()
            }
            _ => {
                if crosses_selection {
                    first_bridge
                } else {
                    None
                }
            }
        };

        let (steps, count, found_rows, found_unverified, delayed, step, prev_step_some) = {
            let pending = self.candidates.as_mut().unwrap();
            if pending.expanded
                && pending.steps == 0
                && pending.buffered.len() >= Self::MAX_BUFFERED / 2
                && self.inner.total_height_px() == sel.len()
            {
                pending.buffered.remove(0);
            }
            let step = pending.observe(observation.as_ref(), &sel);
            pending.buffered.push(BufferedEntry {
                image: Arc::clone(&copy.image),
                confirmed_top,
                step,
            });
            let steps = pending.steps;
            let count = pending.buffered.len();
            let (found_rows, found_unverified) = ScrollContextBand::band(&pending.kinds, sel.clone());
            let delayed = pending.expanded
                && count > steps
                && pending.buffered[0].confirmed_top.is_none();
            let prev_step_some = count >= 2 && pending.buffered[count - 2].step.is_some();
            (
                steps,
                count,
                found_rows,
                found_unverified,
                delayed,
                step,
                prev_step_some,
            )
        };

        let worth_it = steps > 0 && found_rows.len() >= sel.len() + 8;
        let proven_single_step =
            observation.as_ref().is_some_and(|o| o.bridged) && self.inner.total_height_px() == sel.len();
        let gap = found_rows
            .start
            .saturating_sub(core.start)
            .max(core.end.saturating_sub(found_rows.end));
        let small_start = confirmed_top.is_some_and(|t| (t.unsigned_abs() as usize) < sel.len())
            && gap >= sel.len() / 2;

        if delayed
            && steps >= 2
            && step.is_some()
            && prev_step_some
            && let Some(accepted) = self.switch_to_context(0..frame.height, sel.clone(), true, true)
        {
            return accepted;
        }
        let ready = !found_unverified && !small_start && (!delayed || steps >= 2);
        if worth_it && (ready || proven_single_step || steps >= 3 || count >= Self::MAX_BUFFERED) {
            let expect_growth =
                observation.as_ref().is_some_and(|o| o.bridged) && count < Self::MAX_BUFFERED;
            if let Some(accepted) =
                self.switch_to_context(found_rows, sel.clone(), false, expect_growth)
            {
                return accepted;
            }
        }
        if count >= Self::MAX_BUFFERED && steps == 0 && self.inner.total_height_px() == sel.len() {
            let base = Arc::clone(&self.candidates.as_ref().unwrap().base);
            self.candidates = Some(Candidates::new(base, false));
            return result;
        }
        if count >= Self::MAX_BUFFERED || (!worth_it && steps >= 3) {
            self.context_ruled_out = !worth_it && steps >= 3;
            self.settle();
        }
        result
    }

    fn ingest_settled_narrow(
        &mut self,
        frame: &RgbaFrame,
        sel: Range<usize>,
    ) -> ScrollStitchStepResult {
        let ruled_out = self.context_ruled_out;
        let prev = self.reference_digest();
        let live_cell: Mutex<Option<Arc<ScrollFrameDigest>>> = Mutex::new(None);
        let veto = |dy: i32| -> bool {
            if (dy.unsigned_abs() as usize) * 2 <= sel.len() {
                return false;
            }
            let Some(ref prev_d) = prev else {
                return true;
            };
            let mut guard = live_cell.lock().unwrap();
            let live = guard.get_or_insert_with(|| {
                Arc::new(ScrollFrameDigest::build(
                    Arc::new(frame.clone()),
                    FrameStorage::Borrowed,
                    None,
                ))
            });
            !ScrollContextBand::permits_step(
                prev_d,
                live,
                dy,
                if ruled_out { None } else { Some(sel.clone()) },
            )
        };
        let result = Self::feed(
            frame,
            sel.clone(),
            &self.inner,
            FrameStorage::Borrowed,
            false,
            None,
            Some(&veto),
        )
        .unwrap_or(ScrollStitchStepResult::Unchanged);
        let should_update = match result {
            ScrollStitchStepResult::Initialized { .. }
            | ScrollStitchStepResult::Appended { .. }
            | ScrollStitchStepResult::ScrolledBackward
            | ScrollStitchStepResult::Refreshed => true,
            ScrollStitchStepResult::Unchanged => self.fallback.is_none(),
            _ => false,
        };
        if !should_update {
            return result;
        }
        let maybe_live = live_cell.into_inner().unwrap();
        if let Some(live_d) = maybe_live {
            self.fallback = live_d
                .detached_copy()
                .map(|d| (Arc::clone(&d.image), Some(Arc::new(d))));
        } else {
            self.fallback = frame
                .crop(0, 0, frame.width, frame.height)
                .map(|img| (Arc::new(img), None));
        }
        result
    }

    fn switch_to_context(
        &mut self,
        rows: Range<usize>,
        sel: Range<usize>,
        verify_steps: bool,
        expect_growth: bool,
    ) -> Option<ScrollStitchStepResult> {
        let pending = self.candidates.as_ref()?;
        let fresh = BidirectionalScrollStitcher::new(self.inner.axis());
        fresh.set_context_trim(sel.start - rows.start, rows.end - sel.end);
        let mut result = Self::feed(
            &pending.base.image,
            rows.clone(),
            &fresh,
            FrameStorage::Owned,
            false,
            None,
            None,
        )?;
        for entry in &pending.buffered {
            let previous = if verify_steps {
                fresh.confirmed_view_top()
            } else {
                None
            };
            let step = Self::feed(
                &entry.image,
                rows.clone(),
                &fresh,
                FrameStorage::Owned,
                false,
                None,
                None,
            )?;
            result = step;
            if let Some(pos) = entry.confirmed_top
                && fresh.confirmed_view_top() != Some(pos)
            {
                return None;
            }
            if verify_steps
                && let Some(dy) = entry.step
            {
                let prev = previous?;
                if fresh.confirmed_view_top() != Some(prev + dy) {
                    return None;
                }
            }
        }
        fresh.inherit_reached(&self.inner);
        let fresh_total = fresh.total_height_px();
        let fresh_pre = fresh.prepended_length_px();
        let old_total = self.inner.total_height_px();
        let old_pre = self.inner.prepended_length_px();
        if (expect_growth && fresh_total <= sel.len())
            || fresh_pre < old_pre
            || fresh_total.saturating_sub(fresh_pre) < old_total.saturating_sub(old_pre)
        {
            return None;
        }
        self.inner = fresh;
        self.band = Some(rows);
        self.clear_pending();
        if let ScrollStitchStepResult::Appended { added_px, .. } = result {
            Some(ScrollStitchStepResult::Appended {
                added_px,
                total_height_px: fresh_total,
            })
        } else {
            Some(result)
        }
    }

    fn ingest_rows(
        &self,
        frame: &RgbaFrame,
        rows: Range<usize>,
        source: Option<Range<usize>>,
    ) -> ScrollStitchStepResult {
        Self::feed(
            frame,
            rows,
            &self.inner,
            FrameStorage::Borrowed,
            false,
            source,
            None,
        )
        .unwrap_or(ScrollStitchStepResult::Unchanged)
    }

    fn feed(
        frame: &RgbaFrame,
        rows: Range<usize>,
        target: &BidirectionalScrollStitcher,
        storage: FrameStorage,
        across_verified_gap: bool,
        source: Option<Range<usize>>,
        veto: Option<&dyn Fn(i32) -> bool>,
    ) -> Option<ScrollStitchStepResult> {
        let cropped = ScrollContextStitcher::crop(frame, rows.clone())?;
        let partial = rows.len() < frame.height;
        let source_len = source.as_ref().map(|s| s.len()).unwrap_or(frame.height);
        let panel = if rows.len() < source_len && target.axis() == ScrollStitchAxis::Vertical {
            ScrollInsetPanel::projected(frame, rows, source)
        } else {
            None
        };
        Some(target.ingest_internal(
            &cropped,
            if partial { FrameStorage::Owned } else { storage },
            across_verified_gap,
            panel,
            false,
            veto,
        ))
    }
}

struct ContextState {
    run: ScrollContextRun,
    idle_change: Option<Arc<ScrollFrameDigest>>,
    coverage: Option<ScrollEndCoverage>,
    scrolled: bool,
    finished: bool,
}

/// Top-level thread-safe scroll longshot session entrypoint shared by app capture and replay.
pub struct ScrollContextStitcher {
    state: Mutex<ContextState>,
}

impl Default for ScrollContextStitcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollContextStitcher {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ContextState {
                run: ScrollContextRun::new(ScrollStitchAxis::Vertical, None, false),
                idle_change: None,
                coverage: None,
                scrolled: false,
                finished: false,
            }),
        }
    }

    pub fn with_capture_plan(plan: ScrollCapturePlan) -> Self {
        let start = plan.selection.start.saturating_sub(plan.alignment.start);
        let rows = if plan.selection == plan.alignment {
            None
        } else {
            Some(start..(start + plan.selection.len()))
        };
        let axis = plan.axis;
        Self {
            state: Mutex::new(ContextState {
                run: ScrollContextRun::new(axis, rows, true),
                idle_change: None,
                coverage: Some(ScrollEndCoverage::new(plan)),
                scrolled: false,
                finished: false,
            }),
        }
    }

    /// Set the user-selected row range within captured frames (`None` = full frame is selection).
    pub fn set_selection_rows(&self, rows: Option<Range<usize>>) {
        let mut s = self.state.lock().unwrap();
        let axis = s.run.inner.axis();
        Self::restart_locked(&mut s, axis, rows);
    }

    pub fn axis(&self) -> ScrollStitchAxis {
        self.state.lock().unwrap().run.inner.axis()
    }

    pub fn total_height_px(&self) -> usize {
        self.state.lock().unwrap().run.inner.total_height_px()
    }

    /// Alias matching `ReplayStitcherBackend::total_length_px`.
    #[inline]
    pub fn total_length_px(&self) -> usize {
        self.total_height_px()
    }

    pub fn output_size_px(&self) -> (usize, usize) {
        self.state.lock().unwrap().run.inner.output_size_px()
    }

    pub fn can_undo_append(&self) -> bool {
        self.state.lock().unwrap().run.inner.can_undo_append()
    }

    pub fn prepended_length_px(&self) -> usize {
        self.state.lock().unwrap().run.inner.prepended_length_px()
    }

    pub fn position_px(&self) -> Option<i32> {
        self.state.lock().unwrap().run.inner.confirmed_view_top()
    }

    pub fn progress(&self) -> StitcherProgress {
        let s = self.state.lock().unwrap();
        let inner = &s.run.inner;
        StitcherProgress {
            position: inner.view_position(false),
            size: inner.output_size_px(),
            axis: inner.axis(),
            can_undo: inner.can_undo_append(),
            viewport: inner.body_length(),
            has_fixed_side_panel: inner.has_fixed_side_panel(),
        }
    }

    pub fn viewport_length_px(&self) -> usize {
        let s = self.state.lock().unwrap();
        let length = s.run.inner.body_length();
        if length > 0 {
            length
        } else {
            s.coverage
                .as_ref()
                .map(|c| c.plan().selection.len())
                .or_else(|| s.run.selection.as_ref().map(|r| r.len()))
                .unwrap_or(0)
        }
    }

    pub fn context_rows(&self) -> Option<Range<usize>> {
        let s = self.state.lock().unwrap();
        s.run.band.as_ref().map(|b| {
            s.coverage
                .as_ref()
                .map(|c| c.plan().in_capture(b.clone()))
                .unwrap_or_else(|| b.clone())
        })
    }

    pub fn edge_rows(&self) -> (usize, usize) {
        self.state.lock().unwrap().run.inner.reached_rows()
    }

    pub fn page_breaks(&self) -> Vec<PageBreakRecord> {
        self.state.lock().unwrap().run.inner.page_breaks()
    }

    pub fn reset(&self, axis: ScrollStitchAxis) {
        let mut s = self.state.lock().unwrap();
        let sel = s.run.selection.clone();
        Self::restart_locked(&mut s, axis, sel);
    }

    pub fn edge_mark(&self, at_end: bool) -> Option<EdgeMark> {
        let s = self.state.lock().unwrap();
        let viewport = s.run.capture_size.map(|sz| sz.1).unwrap_or(0);
        s.run.inner.edge_probe(at_end, viewport, false)
    }

    pub fn rebound_mark(&self, at_end: bool) -> Option<EdgeMark> {
        let s = self.state.lock().unwrap();
        let viewport = s.run.capture_size.map(|sz| sz.1).unwrap_or(0);
        s.run.inner.edge_probe(at_end, viewport, true)
    }

    pub fn check_edge(&self, mark: EdgeMark) -> EdgeCheck {
        let mut s = self.state.lock().unwrap();
        let ContextState {
            ref run,
            ref mut coverage,
            ..
        } = *s;
        run.inner.check_edge(mark, coverage.as_mut())
    }

    pub fn confirm_edge(&self, at_end: bool) -> EdgeCheck {
        let Some(mark) = self.rebound_mark(at_end).or_else(|| self.edge_mark(at_end)) else {
            return EdgeCheck::Stale;
        };
        let _ = self.check_edge(mark);
        self.check_edge(mark)
    }

    fn restart_locked(s: &mut ContextState, axis: ScrollStitchAxis, selection: Option<Range<usize>>) {
        s.run = ScrollContextRun::new(axis, selection, false);
        s.coverage = None;
        s.idle_change = None;
        s.scrolled = false;
        s.finished = false;
    }

    pub fn undo_last_append(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s.run.undo() {
            return false;
        }
        if let Some(plan) = s.coverage.as_ref().map(|c| c.plan().clone()) {
            s.coverage = Some(ScrollEndCoverage::new(plan));
        }
        s.idle_change = None;
        true
    }

    pub fn render_final_image(&self) -> Option<RgbaFrame> {
        self.state.lock().unwrap().run.inner.render_final_image()
    }

    pub fn finish_and_render(&self) -> Option<RgbaFrame> {
        let inner = {
            let mut s = self.state.lock().unwrap();
            if s.finished {
                return None;
            }
            s.finished = true;
            s.idle_change = None;
            s.run.clear_pending();
            s.coverage = None;
            std::mem::replace(
                &mut s.run.inner,
                BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical),
            )
        };
        inner.finish_and_render()
    }

    pub fn render_preview(&self, cross_px: usize, long_px: usize) -> Option<ScrollStitchPreview> {
        self.state
            .lock()
            .unwrap()
            .run
            .inner
            .render_preview(cross_px, long_px)
    }

    /// Convenience entrypoint combining [`ScrollInputActivity::is_active`] with [`Self::ingest`].
    pub fn ingest_with_input_activity(
        &self,
        raw: &RgbaFrame,
        seconds_since_input: f64,
        seconds_since_start: f64,
        auto_scrolling: bool,
    ) -> ScrollStitchStepResult {
        let user_scrolling =
            ScrollInputActivity::is_active(seconds_since_input, seconds_since_start, auto_scrolling);
        self.ingest(raw, user_scrolling)
    }

    /// Ingest one captured frame; set `user_scrolling = false` when user is idle.
    pub fn ingest(&self, raw: &RgbaFrame, user_scrolling: bool) -> ScrollStitchStepResult {
        let mut s = self.state.lock().unwrap();
        if s.finished {
            return ScrollStitchStepResult::Unchanged;
        }
        if !user_scrolling && s.scrolled {
            return ScrollStitchStepResult::Unchanged;
        }
        let Some(plan) = s.coverage.as_ref().map(|c| c.plan().clone()) else {
            return Self::process_locked(&mut s, raw, user_scrolling, false, None);
        };
        let rotated;
        let full = if plan.axis == ScrollStitchAxis::Horizontal {
            let Some(r) = raw.rotate_90_cw() else {
                return s.run.inner.interrupted_capture();
            };
            rotated = r;
            &rotated
        } else {
            raw
        };
        if full.height != plan.length
            || s.run
                .capture_size
                .is_some_and(|sz| sz.0 != full.width)
        {
            return s.run.inner.interrupted_capture();
        }
        let result = if s.scrolled
            && let Some(band) = s.run.band.clone()
        {
            s.run
                .ingest_rows(full, plan.in_capture(band), Some(plan.alignment.clone()))
        } else if let Some(frame) = Self::crop(full, plan.alignment.clone()) {
            let owned = plan.axis == ScrollStitchAxis::Horizontal || plan.alignment != (0..full.height);
            Self::process_locked(&mut s, &frame, user_scrolling, owned, Some(full))
        } else {
            return s.run.inner.interrupted_capture();
        };

        if plan.selection.len() < plan.length
            && let Some(position) = s.run.inner.view_position(true)
            && (user_scrolling || result != ScrollStitchStepResult::Unchanged)
        {
            let aligned = s
                .run
                .band
                .clone()
                .or_else(|| s.run.selection.clone())
                .unwrap_or(0..plan.alignment.len());
            if let Some(cov) = s.coverage.as_mut()
                && let Some((extra, at_end)) = cov.observe(full, position, aligned)
            {
                s.run.inner.complete_first_edge(&extra, at_end);
            }
            if let ScrollStitchStepResult::Appended { added_px, .. } = result {
                return ScrollStitchStepResult::Appended {
                    added_px,
                    total_height_px: s.run.inner.total_height_px(),
                };
            }
        }
        result
    }

    fn process_locked(
        s: &mut ContextState,
        frame: &RgbaFrame,
        user_scrolling: bool,
        owned: bool,
        full: Option<&RgbaFrame>,
    ) -> ScrollStitchStepResult {
        if !user_scrolling && s.run.inner.total_height_px() > 0 {
            if !s.scrolled {
                let prev = s.idle_change.take();
                s.idle_change = s.run.idle_candidate(frame, prev);
            }
            return ScrollStitchStepResult::Unchanged;
        }
        if !s.scrolled
            && let Some(idle) = s.idle_change.take()
        {
            let mut trial = ScrollContextRun::new(
                s.run.inner.axis(),
                s.run.selection.clone(),
                s.coverage.is_some(),
            );
            let _ = trial.route(&idle.image, Some(Arc::clone(&idle)), true, None, None);
            let step = trial.route(frame, None, owned, None, None);
            if matches!(step, ScrollStitchStepResult::Appended { .. }) {
                s.run = trial;
                s.scrolled = true;
                if let Some(plan) = s.coverage.as_ref().map(|c| c.plan().clone()) {
                    s.coverage = Some(ScrollEndCoverage::new(plan));
                }
                return step;
            }
        }
        let ContextState {
            ref mut run,
            ref mut coverage,
            scrolled,
            ..
        } = *s;
        let rec = if scrolled { None } else { coverage.as_mut() };
        let result = run.route(frame, None, owned, rec, full);
        if matches!(
            result,
            ScrollStitchStepResult::Appended { .. }
                | ScrollStitchStepResult::ScrolledBackward
                | ScrollStitchStepResult::ReachedHeightLimit
        ) {
            s.scrolled = true;
        }
        result
    }

    pub fn crop(frame: &RgbaFrame, rows: Range<usize>) -> Option<RgbaFrame> {
        if rows == (0..frame.height) {
            return Some(frame.clone());
        }
        frame.copy_rows(rows)
    }
}
