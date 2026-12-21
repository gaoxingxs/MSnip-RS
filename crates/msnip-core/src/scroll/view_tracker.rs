//! Viewport tracking, bounded numeric landmark history (8 MiB), bounded pending-frame
//! recovery queue (32 MiB / max 12 frames), repaint recovery, revisit matching,
//! clipped-ink recovery, and pure-blank spacing interpolation.
//!
//! Ported from `ScrollViewTracker.swift`.

use std::collections::HashSet;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

use super::frame_digest::{ScrollFrameDigest, sample_pixel};
use super::landmarks::{DisplacementOptions, LandmarkLocation, ScrollLandmarks};
use super::overlap_verifier::ScrollOverlapVerifier;
use super::side_panels::ScrollSidePanels;
use super::static_mask::ScrollStaticMask;

/// Result of ingesting a single frame into a scroll stitcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStitchStepResult {
    Initialized { width_px: usize, height_px: usize },
    Unchanged,
    /// Pixels were patched in place; preview should redraw without advancing scroll progress.
    Refreshed,
    ScrolledBackward,
    Appended { added_px: usize, total_height_px: usize },
    MismatchLostOverlap,
    LostWhileScrollingBack,
    ReachedHeightLimit,
}

impl ScrollStitchStepResult {
    #[inline]
    pub fn lost_overlap(self) -> bool {
        matches!(
            self,
            Self::MismatchLostOverlap | Self::LostWhileScrollingBack
        )
    }
}

/// Immutable locked viewport frame shared by tracker, canvas endpoints, and undo checkpoints.
#[derive(Debug, Clone)]
pub struct TrackedFrame {
    pub top: i32,
    pub digest: Arc<ScrollFrameDigest>,
    pub marks: Arc<ScrollLandmarks>,
}

impl TrackedFrame {
    pub fn new(top: i32, digest: Arc<ScrollFrameDigest>, marks: Arc<ScrollLandmarks>) -> Self {
        Self { top, digest, marks }
    }
}

/// Unconfirmed buffered frame queued while the tracker is unlocked.
/// `relative_top` is measured relative to the first queued frame and must not be written directly.
#[derive(Debug, Clone)]
pub struct PendingFrame {
    pub relative_top: i32,
    pub digest: Arc<ScrollFrameDigest>,
    pub marks: Arc<ScrollLandmarks>,
}

/// Minimal read-only snapshot of a recent canvas write for [`ScrollViewTracker::recovery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryChangeRecord {
    pub above: bool,
    pub edge_top: i32,
}

/// Read-only view of canvas state required by [`ScrollViewTracker::recovery`], decoupling
/// tracker recovery from Phase 2B's `ScrollPageCanvas`.
pub struct RecoveryCanvasContext<'a> {
    pub is_single_frame: bool,
    pub width: usize,
    pub has_overlays: bool,
    pub last_change: Option<RecoveryChangeRecord>,
    pub last_change_matches_tracker: bool,
    pub prev_change: Option<RecoveryChangeRecord>,
    pub shares_ink: &'a dyn Fn(&HashSet<u64>) -> bool,
}

/// Verified recovery plan bridging from the last locked endpoint through a pending frame to `image`.
#[derive(Debug, Clone)]
pub struct RecoveryResult {
    pub via: PendingFrame,
    pub first_top: i32,
    pub total_top: i32,
    pub blank: Option<Range<i32>>,
}

/// Result of [`ScrollViewTracker::after_repaint`].
#[derive(Debug, Clone)]
pub struct RepaintRelock {
    pub top: i32,
    pub reference: Arc<ScrollFrameDigest>,
}

#[derive(Debug, Clone)]
struct Checkpoint {
    top: i32,
    body: Range<usize>,
    bands: u16,
    marks: Arc<ScrollLandmarks>,
}

/// Tracks locked viewport coordinates, bounded landmark history, and pending recovery frames.
#[derive(Debug, Clone)]
pub struct ScrollViewTracker {
    is_locked: bool,
    last: Option<Arc<TrackedFrame>>,
    uncached: Option<Arc<ScrollLandmarks>>,
    history: Vec<Checkpoint>,
    body: Range<usize>,
    bands: u16,
    waiting: Vec<PendingFrame>,
}

impl Default for ScrollViewTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollViewTracker {
    /// Max memory budget for numeric landmark checkpoints (8 MiB, no pixel buffers).
    pub const HISTORY_BYTE_BUDGET: usize = 8 * 1024 * 1024;
    /// Max memory budget for detached pending recovery frames (32 MiB).
    pub const WAITING_BYTE_BUDGET: usize = 32 * 1024 * 1024;
    /// Max count of queued pending frames.
    pub const MAX_WAITING_FRAMES: usize = 12;

    pub fn new() -> Self {
        Self {
            is_locked: true,
            last: None,
            uncached: None,
            history: Vec::new(),
            body: 0..0,
            bands: 0,
            waiting: Vec::new(),
        }
    }

    #[inline]
    pub fn is_locked(&self) -> bool {
        self.is_locked
    }

    #[inline]
    pub fn last(&self) -> Option<&Arc<TrackedFrame>> {
        self.last.as_ref()
    }

    #[inline]
    pub fn pending_marks(&self) -> Option<&Arc<ScrollLandmarks>> {
        self.waiting.last().map(|p| &p.marks)
    }

    #[inline]
    pub fn waiting_len(&self) -> usize {
        self.waiting.len()
    }

    #[inline]
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Physical-pixel spacing tolerance for pure-blank interpolation: `clamp((body + 32) / 64, 3, 6)`.
    #[inline]
    pub fn spacing_tolerance(&self) -> i32 {
        (((self.body.len() + 32) / 64) as i32).clamp(3, 6)
    }

    pub fn trim_history(&mut self, bounds: RangeInclusive<i32>) {
        self.history.retain(|c| bounds.contains(&c.top));
    }

    pub fn lock(&mut self, frame: Arc<TrackedFrame>, mask: &ScrollStaticMask) {
        self.body = mask.top..frame.digest.height().saturating_sub(mask.bottom);
        self.bands = mask.ignored_bands();
        let top = frame.top;
        let marks = Arc::clone(&frame.marks);
        self.last = Some(frame);
        self.uncached = None;
        self.is_locked = true;

        let min_spacing = 1.max(self.body.len() / 2) as i32;
        if self.history.iter().any(|c| (c.top - top).abs() < min_spacing) {
            return;
        }
        if marks.storage_bytes() > Self::HISTORY_BYTE_BUDGET {
            return;
        }
        self.history.push(Checkpoint {
            top,
            body: self.body.clone(),
            bands: self.bands,
            marks,
        });
        while self
            .history
            .iter()
            .map(|c| c.marks.storage_bytes())
            .sum::<usize>()
            > Self::HISTORY_BYTE_BUDGET
        {
            self.history.remove(0);
        }
    }

    /// Resolve displacement of `marks` relative to `reference`, consulting bounded history to
    /// reject ambiguous candidates when actively tracking or verifying a commit edge.
    #[allow(clippy::too_many_arguments)]
    pub fn displacement(
        &self,
        marks: &ScrollLandmarks,
        from: &ScrollLandmarks,
        body: Range<usize>,
        ignoring_bands: u16,
        verifying_edge_at: Option<i32>,
        repaint: bool,
        pair: Option<&ScrollOverlapVerifier<'_>>,
    ) -> LandmarkLocation {
        let gap: Option<&ScrollLandmarks> = if self.is_locked {
            None
        } else {
            self.waiting
                .last()
                .map(|p| p.marks.as_ref())
                .or(self.uncached.as_deref())
                .or(Some(from))
        };
        let is_last_ref = self
            .last
            .as_ref()
            .is_some_and(|l| std::ptr::eq(l.marks.as_ref(), from));
        let tracking = self.is_locked && (is_last_ref || verifying_edge_at.is_some());
        let last_top = self.last.as_ref().map(|l| l.top);
        let prior = if tracking && verifying_edge_at.is_none() {
            self.history
                .iter()
                .rev()
                .find(|c| Some(c.top) != last_top)
                .map(|c| c.marks.as_ref())
        } else {
            None
        };
        let history_rejects = |dy: i32| -> bool {
            let Some(last) = self.last.as_ref() else {
                return false;
            };
            if !tracking {
                return false;
            }
            let origin = verifying_edge_at.unwrap_or(last.top);
            let top = origin + dy;
            if origin != last.top
                && marks.contradicts(&last.marks, top - last.top, body.clone(), ignoring_bands)
            {
                return true;
            }
            self.contradicts(marks, top, origin, body.clone(), ignoring_bands)
        };
        let opts = DisplacementOptions {
            stationary_in: gap,
            tracking,
            repaint,
            backfill: false,
            prior,
            pair,
            history_rejects: Some(&history_rejects),
        };
        marks.displacement_with(from, body.clone(), ignoring_bands, &opts)
    }

    /// Relock across a repainted/paused buffered frame using 3-frame stationary-stroke verification.
    pub fn after_repaint(
        &self,
        marks: &ScrollLandmarks,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> Option<RepaintRelock> {
        if self.is_locked {
            return None;
        }
        let last = self.last.as_ref()?;
        let middle = self.waiting.last()?;
        let opts = DisplacementOptions {
            repaint: true,
            ..Default::default()
        };
        let LandmarkLocation::Found(dy) =
            marks.displacement_with(&middle.marks, rows.clone(), ignoring_bands, &opts)
        else {
            return None;
        };
        if dy == 0 || (dy.unsigned_abs() as usize) * 3 > rows.len() {
            return None;
        }
        let confirmed = marks.confirms_repaint(
            &last.marks,
            &middle.marks,
            dy,
            rows.clone(),
            ignoring_bands,
            || ScrollOverlapVerifier::new(&last.digest, &middle.digest, true).matches_boundaries(0, rows.clone()),
        );
        if !confirmed {
            return None;
        }
        Some(RepaintRelock {
            top: last.top + dy,
            reference: Arc::clone(&middle.digest),
        })
    }

    pub fn contradicts(
        &self,
        marks: &ScrollLandmarks,
        at_top: i32,
        excluding_origin: i32,
        body: Range<usize>,
        bands: u16,
    ) -> bool {
        self.history.iter().any(|key| {
            key.top != excluding_origin
                && marks.contradicts(
                    &key.marks,
                    at_top - key.top,
                    clamp_range(body.clone(), &key.body),
                    bands | key.bands,
                )
        })
    }

    /// Attempt to relock onto any previously visited checkpoint within `known` bounds.
    pub fn revisit(
        &self,
        marks: &ScrollLandmarks,
        body: Range<usize>,
        ignoring_bands: u16,
        within_known: RangeInclusive<i32>,
        skipping_tested: &HashSet<i32>,
    ) -> LandmarkLocation {
        let mut found: Option<i32> = None;
        let mut verified = self.is_locked;
        for key in &self.history {
            if skipping_tested.contains(&key.top) {
                continue;
            }
            let overlap = clamp_range(body.clone(), &key.body);
            let combined_bands = ignoring_bands | key.bands;
            let LandmarkLocation::Found(dy) = self.displacement(
                marks,
                &key.marks,
                overlap.clone(),
                combined_bands,
                None,
                false,
                None,
            ) else {
                continue;
            };
            let pos = key.top + dy;
            if !within_known.contains(&pos) {
                continue;
            }
            if let Some(prev_pos) = found
                && prev_pos != pos
            {
                return LandmarkLocation::Ambiguous;
            }
            if !verified {
                verified = found.is_some()
                    || dy == 0
                    || marks.coherent_motion(&key.marks, dy, overlap, combined_bands);
            }
            found = Some(pos);
        }
        if !verified {
            return LandmarkLocation::Missing;
        }
        found
            .map(LandmarkLocation::Found)
            .unwrap_or(LandmarkLocation::Missing)
    }

    /// Attempt to bridge from the last confirmed endpoint through queued pending frame(s) to
    /// `image` via either first-step sidebar disambiguation, clipped edge-ink matching, or
    /// pure-blank deceleration interpolation.
    pub fn recovery(
        &self,
        ctx: &RecoveryCanvasContext<'_>,
        image: &ScrollFrameDigest,
        marks: &ScrollLandmarks,
        misses: usize,
    ) -> Option<RecoveryResult> {
        let last = self.last.as_ref()?;
        let tail = self.waiting.last()?;
        if ctx.is_single_frame {
            let (first, total) = ScrollSidePanels::first_steps(last, tail, image, marks)?;
            return Some(RecoveryResult {
                via: tail.clone(),
                first_top: first,
                total_top: total,
                blank: None,
            });
        }
        let first = self.waiting.first()?;
        let prior = ctx.last_change?;
        if misses > 2
            || self.waiting.len() != misses
            || !ctx.last_change_matches_tracker
            || self.bands != 0
            || ctx.has_overlays
            || self.body.len() < 48
        {
            return None;
        }
        let LandmarkLocation::Found(step) =
            marks.displacement(&tail.marks, self.body.clone(), self.bands)
        else {
            return None;
        };
        if step == 0
            || (step < 0) != prior.above
            || first
                .marks
                .displacement(&last.marks, self.body.clone(), self.bands)
                != LandmarkLocation::Missing
        {
            return None;
        }

        let columns = 0..ctx.width;
        let mut rows = self.body.clone();
        let changed = |y: usize| -> bool {
            y < image.rows.len()
                && !first
                    .digest
                    .matches_pixels(&last.digest.image, 0, y..(y + 1), columns.clone())
        };
        if self.body.start > 0 && changed(self.body.start - 1) {
            rows.start = self.body.start - 1;
        }
        if changed(self.body.end) {
            rows.end = self.body.end + 1;
        }
        let matches = |a: &ScrollFrameDigest, b: &ScrollFrameDigest, dy: i32| -> bool {
            b.matches_pixels(
                &a.image,
                dy,
                ScrollOverlapVerifier::overlapping_rows(rows.clone(), dy),
                columns.clone(),
            )
        };

        let down = step > 0;
        let (upper, lower) = if down {
            (last.marks.as_ref(), first.marks.as_ref())
        } else {
            (first.marks.as_ref(), last.marks.as_ref())
        };
        let clipped = lower.ink_key(rows.start, 0) != 0
            || (rows.end >= 2 && upper.ink_key(rows.end - 2, 0) != 0);
        let jump = if clipped {
            if misses != 1 {
                return None;
            }
            let distance = self.clipped_step(upper, lower, rows.clone(), |d| {
                matches(&last.digest, &first.digest, step.signum() * d)
            })?;
            step.signum() * distance
        } else {
            if rows != self.body
                || !marks.coherent_motion(&tail.marks, step, self.body.clone(), 0)
            {
                return None;
            }
            let distance = self.blank_step(last, &first.digest, ctx, tail.relative_top, step)?;
            if misses == 2
                && (!tail.marks.coherent_motion(
                    &first.marks,
                    tail.relative_top,
                    self.body.clone(),
                    0,
                ) || !matches(&first.digest, &tail.digest, tail.relative_top))
            {
                return None;
            }
            let ink = first.marks.ink_keys(self.body.clone(), 0);
            let old = last.marks.ink_keys(self.body.clone(), 0);
            if old.len().min(ink.len()) < ScrollLandmarks::SPAN
                || (ctx.shares_ink)(&ink)
                || ScrollLandmarks::shares_ink(&ink, &old)
            {
                return None;
            }
            step.signum() * distance
        };

        if !matches(&tail.digest, image, step) {
            return None;
        }
        let start = last.top + jump;
        let blank_range =
            (last.top.max(start) + self.body.start as i32)..(last.top.min(start) + self.body.end as i32);
        Some(RecoveryResult {
            via: first.clone(),
            first_top: start,
            total_top: start + tail.relative_top + step,
            blank: if clipped { None } else { Some(blank_range) },
        })
    }

    fn clipped_step<F>(
        &self,
        upper: &ScrollLandmarks,
        lower: &ScrollLandmarks,
        rows: Range<usize>,
        matches: F,
    ) -> Option<i32>
    where
        F: Fn(i32) -> bool,
    {
        if rows.len() < 2 {
            return None;
        }
        let mut found: Option<i32> = None;
        let mut checked = 0usize;
        for head in [true, false] {
            let row = if head { rows.start } else { rows.end - 2 };
            let key = (if head { lower } else { upper }).ink_key(row, 0);
            if key == 0 {
                continue;
            }
            let target = if head { upper } else { lower };
            for y in rows.start..(rows.end - 1) {
                if target.ink_key(y, 0) != key {
                    continue;
                }
                let dy = if head {
                    y as i32 - row as i32
                } else {
                    row as i32 - y as i32
                };
                if dy <= 0
                    || (dy as usize) * 3 > self.body.len() * 2
                    || found == Some(dy)
                {
                    continue;
                }
                checked += 1;
                if checked > 4 {
                    return None;
                }
                if !matches(dy) {
                    continue;
                }
                if found.is_some() {
                    return None;
                }
                found = Some(dy);
            }
        }
        found
    }

    fn blank_step(
        &self,
        last: &TrackedFrame,
        first: &ScrollFrameDigest,
        ctx: &RecoveryCanvasContext<'_>,
        first_move: i32,
        last_move: i32,
    ) -> Option<i32> {
        let (top_img, bottom_img) = if last_move > 0 {
            (&last.digest.image, &first.image)
        } else {
            (&first.image, &last.digest.image)
        };
        let paper = sample_pixel(bottom_img, 0, self.body.start);
        let mut minimum = self.body.len();
        'scan: for y in self.body.clone() {
            for x in 0..ctx.width {
                if sample_pixel(bottom_img, x, y) != paper
                    || sample_pixel(top_img, x, self.body.start + minimum - 1) != paper
                {
                    break 'scan;
                }
            }
            minimum -= 1;
        }
        if minimum == 0 || minimum * 2 > self.body.len() {
            return None;
        }
        let sign = last_move.signum();
        let step = last_move.abs();
        let tol = self.spacing_tolerance();
        let estimate = if first_move != 0 {
            let a = sign * first_move;
            if step < 8 || a < step || a * 2 > step * 3 {
                return None;
            }
            let linear = 2 * a - step;
            let geometric = (a * a + step / 2) / step;
            if geometric - linear > tol {
                return None;
            }
            (linear + geometric) / 2
        } else {
            let previous = ctx.last_change?;
            let a = sign * (last.top - previous.edge_top);
            if a < 8 || step * 3 > a * 2 {
                return None;
            }
            if a <= step * 2 {
                let est = ((a as f64 * step as f64).sqrt()).round() as i32;
                if (est - minimum as i32).abs() > tol {
                    return None;
                }
                est
            } else {
                let older = ctx.prev_change?;
                if older.above != previous.above {
                    return None;
                }
                let b = sign * (previous.edge_top - older.edge_top);
                if b < a || b * 2 > a * 3 {
                    return None;
                }
                let est = (a * a + b / 2) / b;
                if est - (2 * a - b) > 2 * tol {
                    return None;
                }
                est
            }
        };
        let min_i = minimum as i32;
        if (min_i - estimate).abs() > tol.max((estimate + 2) / 4)
            || (estimate as usize) * 2 > self.body.len()
        {
            return None;
        }
        Some(min_i.max(estimate))
    }

    /// Clear pending recovery chain after size change or whole-frame rejection.
    pub fn interrupt(&mut self, rejected: Option<Arc<ScrollLandmarks>>) -> ScrollStitchStepResult {
        self.waiting.clear();
        self.uncached = rejected;
        self.is_locked = false;
        ScrollStitchStepResult::MismatchLostOverlap
    }

    /// Queue a missed frame (detaching borrowed buffers and enforcing the 32 MiB / 12-frame cap).
    pub fn miss(
        &mut self,
        digest: Arc<ScrollFrameDigest>,
        marks: Arc<ScrollLandmarks>,
    ) -> Option<PendingFrame> {
        self.is_locked = false;
        let mut pos = 0i32;
        if let Some(tail) = self.waiting.last().cloned() {
            if marks.identical_samples(&tail.marks) {
                return Some(tail);
            }
            if let LandmarkLocation::Found(dy) =
                marks.displacement(&tail.marks, self.body.clone(), self.bands)
            {
                pos = tail.relative_top + dy;
                if dy == 0 {
                    return Some(tail);
                }
                if self.waiting.len() >= 2 {
                    let previous = &self.waiting[self.waiting.len() - 2];
                    if (tail.relative_top - previous.relative_top).signum() == dy.signum()
                        && marks.confirms(
                            pos - previous.relative_top,
                            &previous.marks,
                            self.body.clone(),
                            self.bands,
                        )
                    {
                        self.waiting.pop();
                    }
                }
            } else {
                self.waiting.clear();
            }
        }
        let bytes = digest.storage_bytes() + marks.storage_bytes();
        if bytes > Self::WAITING_BYTE_BUDGET {
            self.waiting.clear();
            self.uncached = Some(Arc::clone(&marks));
            return Some(PendingFrame {
                relative_top: pos,
                digest,
                marks,
            });
        }
        while !self.waiting.is_empty()
            && (self.waiting.len() >= Self::MAX_WAITING_FRAMES
                || self
                    .waiting
                    .iter()
                    .map(|p| p.digest.storage_bytes() + p.marks.storage_bytes())
                    .sum::<usize>()
                    + bytes
                    > Self::WAITING_BYTE_BUDGET)
        {
            self.waiting.remove(0);
        }
        let copy = Arc::new(digest.detached_copy()?);
        self.uncached = None;
        let entry = PendingFrame {
            relative_top: pos,
            digest: copy,
            marks,
        };
        self.waiting.push(entry.clone());
        Some(entry)
    }

    pub fn take_waiting(&mut self) -> Vec<PendingFrame> {
        std::mem::take(&mut self.waiting)
    }
}

#[inline]
fn clamp_range(r: Range<usize>, bounds: &Range<usize>) -> Range<usize> {
    let start = r.start.clamp(bounds.start, bounds.end);
    let end = r.end.clamp(start, bounds.end);
    start..end
}
