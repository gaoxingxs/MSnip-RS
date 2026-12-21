//! Pluggable `ReplayStitcherBackend` trait and reference/mock backends for oracle self-testing.
//!
//! `msnip_core::scroll::ScrollContextStitcher` can implement `ReplayStitcherBackend` directly
//! once M3 core lands, plugging straight into the 126-case synthetic corpus and real recorded corpora.

use std::collections::VecDeque;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::fixed::ReplayFixedCopies;
use crate::geometry::{ScrollCapturePlan, ScrollStitchAxis};
use crate::input::{Raster, ReplayError};

/// Configuration passed when creating a stitcher session for a replay case.
#[derive(Debug, Clone)]
pub struct StitcherSessionConfig {
    /// Capture plan describing axis, capture rect, physical length, selection range, and alignment band.
    pub plan: ScrollCapturePlan,
    /// Optional selection range within each fed frame (`None` means the entire fed frame is selection).
    pub selection_in_feed: Option<Range<usize>>,
    /// Optional maximum output length along the scroll axis (`0` = backend default).
    pub max_length_px: usize,
    /// Whether the backend may emit confirmed 2px page-break dividers across unbridgeable gaps.
    pub enable_page_breaks: bool,
}

impl StitcherSessionConfig {
    pub fn from_plan(plan: ScrollCapturePlan, selection_in_feed: Option<Range<usize>>) -> Self {
        Self {
            plan,
            selection_in_feed,
            max_length_px: 0,
            enable_page_breaks: false,
        }
    }
}

/// One frame delivered into a `ReplayStitcherBackend`.
#[derive(Debug, Clone)]
pub struct ReplayFrameInput<'a> {
    /// Zero-based frame index in the trajectory.
    pub index: usize,
    /// Captured feed RGBA8 raster (cropped to `plan.capture_rect`).
    pub frame: &'a Raster,
    /// Whether the user is actively scrolling (or auto-scrolling) during this frame.
    pub user_scrolling: bool,
    /// Optional capture timestamp in seconds since session start.
    pub timestamp_sec: Option<f64>,
    /// Optional timestamp of last user input event in seconds since session start.
    pub last_input_sec: Option<f64>,
    /// Optional ground-truth scroll offset hint (for reference/oracle mock backends ONLY;
    /// real production stitchers MUST ignore this field).
    pub oracle_offset_px: Option<i64>,
}

/// Outcome of ingesting one frame into the stitcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StitchStepOutcome {
    /// First frame or no scroll movement.
    Unchanged,
    /// Visual-only refresh (e.g. cursor blink or hover fade), no scroll progress.
    Refreshed,
    /// Confirmed canvas extended by `added_px` along the scroll axis.
    Appended {
        added_px: usize,
        total_length_px: usize,
    },
    /// Scrolled back within already-confirmed canvas.
    ScrolledBackward,
    /// Lost overlap with confirmed canvas.
    LostOverlap,
    /// Reached maximum output length cap.
    ReachedLengthLimit,
    /// Capture dimensions changed mid-session.
    Interrupted,
}

impl StitchStepOutcome {
    #[inline]
    pub fn lost_overlap(self) -> bool {
        matches!(self, Self::LostOverlap)
    }
}

/// Result of an edge-end confirmation check (`confirm_edge`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EdgeCheckOutcome {
    /// Confirmed at page end (`new == false` if already confirmed at the same position).
    Reached { new: bool },
    /// Still settling; check again later.
    Waiting,
    /// Page moved or content changed; probe invalidated.
    Stale,
}

/// Extra rows supplemented outside the selection at confirmed page ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSupplementRows {
    pub top: usize,
    pub bottom: usize,
}

/// Confirmed page-break divider record (2px divider between non-overlapping segments).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageBreakRecord {
    /// Output coordinate (row for vertical, column for horizontal) where the divider starts.
    pub output_pos_px: usize,
    /// Divider thickness in physical pixels (default 2).
    pub divider_px: usize,
    /// Length of the segment before this break.
    pub before_segment_px: usize,
    /// Length of the segment after this break.
    pub after_segment_px: usize,
}

/// Per-session telemetry reported by a `ReplayStitcherBackend`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StitcherTelemetry {
    pub frames_ingested: usize,
    pub appended_steps: usize,
    pub lost_overlap_steps: usize,
    pub idle_skipped_steps: usize,
    pub refreshed_steps: usize,
    pub edge_confirmations: usize,
    pub context_rows: Option<Range<usize>>,
    pub edge_rows: EdgeSupplementRows,
    pub page_breaks: Vec<PageBreakRecord>,
}

/// Final rendered output of a `ReplayStitcherBackend`.
#[derive(Debug, Clone)]
pub struct StitcherOutput {
    /// Final stitched RGBA8 raster (in original display orientation, even for horizontal mode).
    pub image: Raster,
    /// Final telemetry snapshot.
    pub telemetry: StitcherTelemetry,
}

/// Pluggable stitcher backend interface for the MSnip longshot replay harness.
///
/// Designed to match `MSnipCore`'s `ScrollContextStitcher` lifecycle directly:
/// frame ingestion with user-activity timestamps, edge-end confirmation, horizontal rotation,
/// geometry/context reporting, page breaks, and final RGBA8 rendering.
pub trait ReplayStitcherBackend {
    /// Ingests one captured feed frame and returns the step outcome.
    fn ingest(&mut self, input: ReplayFrameInput<'_>) -> StitchStepOutcome;

    /// Marks the start of a user push against a page end (`at_end == false` top/left, `true` bottom/right),
    /// matching `ScrollContextStitcher::edge_mark` so subsequent rubber-band bounces can settle cleanly.
    fn begin_edge_push(&mut self, _at_end: bool) {}

    /// Confirms that the user is pushing past a page end (`at_end == false` top/left, `true` bottom/right).
    fn confirm_edge(&mut self, at_end: bool) -> EdgeCheckOutcome;

    /// Pixels currently prepended before the initial frame along the scroll axis.
    fn prepended_length_px(&self) -> usize;

    /// Current total output length along the scroll axis (including any edge supplements & dividers).
    fn total_length_px(&self) -> usize;

    /// Extra rows supplemented outside the selection at confirmed page ends.
    fn edge_rows(&self) -> EdgeSupplementRows;

    /// Context alignment rows locked by the stitcher, if any.
    fn context_rows(&self) -> Option<Range<usize>>;

    /// Active scroll axis (`Vertical` or `Horizontal`).
    fn axis(&self) -> ScrollStitchAxis;

    /// Confirmed page breaks currently recorded in the canvas.
    fn page_breaks(&self) -> Vec<PageBreakRecord>;

    /// Returns a snapshot of session telemetry.
    fn telemetry(&self) -> StitcherTelemetry;

    /// Finalizes the session and renders the stitched RGBA8 image plus telemetry.
    fn finish_and_render(&mut self) -> Result<StitcherOutput, ReplayError>;
}

/// Factory for instantiating a fresh `ReplayStitcherBackend` per replay case.
pub trait ReplayBackendFactory {
    type Backend: ReplayStitcherBackend;
    fn create(&self, config: StitcherSessionConfig) -> Self::Backend;
}

#[derive(Debug, Clone)]
struct StoredFrame {
    offset: i64,
    /// Always oriented vertically (`height == plan.length`).
    frame: Raster,
    /// Per-row 24-band mask of stationary/fixed pixels detected against neighboring frames.
    fixed_mask: Vec<u32>,
}

/// Deterministic reference stitcher backend for self-testing the replay harness, oracle,
/// and 126-case synthetic corpus prior to wiring `msnip_core::scroll::ScrollContextStitcher`.
///
/// Honors overlap reachability (`plan.alignment`), idle gating (`user_scrolling`),
/// edge-end supplementation (`confirm_edge`), horizontal rotation (`ScrollStitchAxis::Horizontal`),
/// stationary-band deduplication (avoiding fixed-bar / FAB / sidebar copies), and optional
/// 2px page-break dividers across unbridgeable gaps.
#[derive(Debug, Clone)]
pub struct ReferenceStitcherBackend {
    config: StitcherSessionConfig,
    selection: Range<usize>,
    alignment: Range<usize>,
    first_offset: Option<i64>,
    min_offset: i64,
    max_offset: i64,
    scrolled: bool,
    finished: bool,
    confirmed: Vec<StoredFrame>,
    pending: VecDeque<StoredFrame>,
    /// Candidate segment frames accumulated during an unbridgeable gap (for page breaks).
    gap_segment: Vec<StoredFrame>,
    edge_rows: EdgeSupplementRows,
    confirmed_top_edge: bool,
    confirmed_bottom_edge: bool,
    telemetry: StitcherTelemetry,
}

impl ReferenceStitcherBackend {
    pub fn new(config: StitcherSessionConfig) -> Self {
        let selection = config
            .selection_in_feed
            .clone()
            .unwrap_or_else(|| config.plan.selection.clone());
        let alignment = config.plan.alignment.clone();
        Self {
            config,
            selection,
            alignment,
            first_offset: None,
            min_offset: 0,
            max_offset: 0,
            scrolled: false,
            finished: false,
            confirmed: Vec::new(),
            pending: VecDeque::new(),
            gap_segment: Vec::new(),
            edge_rows: EdgeSupplementRows::default(),
            confirmed_top_edge: false,
            confirmed_bottom_edge: false,
            telemetry: StitcherTelemetry::default(),
        }
    }

    fn normalize_frame(&self, raw: &Raster) -> Raster {
        match self.config.plan.axis {
            ScrollStitchAxis::Vertical => raw.clone(),
            ScrollStitchAxis::Horizontal => raw.rotate_cw90(),
        }
    }

    fn infer_offset(&self, frame: &Raster) -> Option<i64> {
        let last = self.confirmed.last()?;
        if last.frame.w != frame.w || last.frame.h != frame.h {
            return None;
        }
        let pitch = frame.w * 4;
        let a_rows = self.alignment.clone();
        let max_shift = (a_rows.len() as i64).saturating_sub(8);
        // Quick exact-row matching fallback when oracle_offset_px is not supplied.
        let mut best: Option<(i64, usize)> = None;
        for dy in -max_shift..=max_shift {
            let mut matches = 0usize;
            let mut tested = 0usize;
            let step = (a_rows.len() / 24).max(1);
            let mut y = a_rows.start;
            while y < a_rows.end {
                let prev_y = y as i64 + dy;
                if prev_y >= a_rows.start as i64 && (prev_y as usize) < a_rows.end {
                    tested += 1;
                    let py = prev_y as usize;
                    if frame.px[y * pitch..(y + 1) * pitch]
                        == last.frame.px[py * pitch..(py + 1) * pitch]
                    {
                        matches += 1;
                    }
                }
                y += step;
            }
            if tested >= 4 && matches * 2 >= tested && best.is_none_or(|(_, m)| matches > m) {
                best = Some((last.offset + dy, matches));
            }
        }
        best.map(|(off, _)| off)
    }

    fn overlaps_confirmed(&self, offset: i64) -> bool {
        let track_len = self.alignment.len() as i64;
        offset >= self.min_offset - (track_len - 1) && offset <= self.max_offset + (track_len - 1)
    }

    fn update_fixed_masks(&mut self) {
        let n = self.confirmed.len();
        if n < 2 {
            return;
        }
        let cur_idx = n - 1;
        let cur_off = self.confirmed[cur_idx].offset;
        let Some(prev_idx) = (0..cur_idx)
            .rev()
            .find(|&i| (cur_off - self.confirmed[i].offset).abs() >= 4)
        else {
            return;
        };
        let shift = cur_off - self.confirmed[prev_idx].offset;
        let (left, right) = self.confirmed.split_at_mut(cur_idx);
        let prev = &mut left[prev_idx];
        let cur = &mut right[0];
        let h = prev.frame.h.min(cur.frame.h);
        ReplayFixedCopies::mark(
            &prev.frame,
            &cur.frame,
            shift,
            0..h,
            &mut prev.fixed_mask,
            &mut cur.fixed_mask,
        );
    }

    fn drain_pending(&mut self) -> usize {
        let mut added_total = 0usize;
        loop {
            let mut progressed = false;
            let mut remaining = VecDeque::new();
            while let Some(pf) = self.pending.pop_front() {
                if self.overlaps_confirmed(pf.offset) {
                    let old_span = self.max_offset - self.min_offset;
                    self.min_offset = self.min_offset.min(pf.offset);
                    self.max_offset = self.max_offset.max(pf.offset);
                    let new_span = self.max_offset - self.min_offset;
                    added_total += (new_span - old_span).max(0) as usize;
                    self.confirmed.push(pf);
                    self.update_fixed_masks();
                    progressed = true;
                } else {
                    remaining.push_back(pf);
                }
            }
            self.pending = remaining;
            if !progressed {
                break;
            }
        }
        added_total
    }

    /// Detects contiguous moving rows outside the selection at a confirmed page end.
    fn compute_edge_supplement(&self, at_end: bool) -> usize {
        if self.confirmed.len() < 2 {
            return 0;
        }
        let target_off = if at_end {
            self.max_offset
        } else {
            self.min_offset
        };
        let Some(end_frame) = self
            .confirmed
            .iter()
            .rev()
            .find(|f| f.offset == target_off)
        else {
            return 0;
        };
        let Some(other) = self
            .confirmed
            .iter()
            .rev()
            .find(|f| (f.offset - target_off).abs() >= 12)
        else {
            return 0;
        };
        let h = end_frame.frame.h;
        let mut fixed_a = vec![0u32; h];
        let mut fixed_b = vec![0u32; h];
        let shift = end_frame.offset - other.offset;
        ReplayFixedCopies::mark(&other.frame, &end_frame.frame, shift, 0..h, &mut fixed_a, &mut fixed_b);
        if at_end {
            let mut count = 0usize;
            for &mask in fixed_b.iter().take(h).skip(self.selection.end) {
                // Stop when hitting a wide fixed footer (> 6 fixed bands).
                if mask.count_ones() > 6 {
                    break;
                }
                count += 1;
            }
            count
        } else {
            let mut count = 0usize;
            for y in (0..self.selection.start).rev() {
                if fixed_b[y].count_ones() > 6 {
                    break;
                }
                count += 1;
            }
            count
        }
    }

    /// Renders a contiguous segment of `StoredFrame`s cleanly, eliminating fixed-bar and
    /// floating-element duplicates while preserving sidebars once with flat background fill.
    /// Prefers pixels captured inside `selection`, using `alignment` (context band) to bridge
    /// gaps when fast scroll steps exceed a short selection height.
    fn render_segment(
        frames: &[StoredFrame],
        selection: &Range<usize>,
        alignment: &Range<usize>,
        edge_top: usize,
        edge_bottom: usize,
    ) -> Result<Raster, ReplayError> {
        let first = frames
            .first()
            .ok_or_else(|| ReplayError::new("没有可渲染的帧"))?;
        let w = first.frame.w;
        let pitch = w * 4;
        let min_off = frames.iter().map(|f| f.offset).min().unwrap();
        let max_off = frames.iter().map(|f| f.offset).max().unwrap();

        let page_top = min_off + selection.start as i64 - edge_top as i64;
        let out_h = (max_off - min_off) as usize + selection.len() + edge_top + edge_bottom;
        let mut out = vec![255u8; out_h * pitch];

        // Compute aggregate stationary band mask across viewport rows to recognize persistent sidebars.
        let vh = first.frame.h;
        let mut row_fixed_union = vec![0u32; vh];
        for f in frames {
            for y in 0..vh.min(f.fixed_mask.len()) {
                row_fixed_union[y] |= f.fixed_mask[y];
            }
        }
        // Identify persistent left/right sidebar bands (stationary across >= 25% of alignment rows).
        let align_len = alignment.len().max(1);
        let mut band_fixed_rows = [0usize; ReplayFixedCopies::BANDS];
        for y in alignment.clone() {
            let m = row_fixed_union[y];
            for (b, cnt) in band_fixed_rows.iter_mut().enumerate() {
                if m & (1u32 << b) != 0 {
                    *cnt += 1;
                }
            }
        }
        let mut sidebar_bands = 0u32;
        for (b, &cnt) in band_fixed_rows.iter().enumerate() {
            if cnt * 4 >= align_len {
                sidebar_bands |= 1u32 << b;
            }
        }
        // Restrict sidebar bands to edge-anchored runs totaling <= half width (12 bands).
        let mut left_side = 0u32;
        for b in 0..ReplayFixedCopies::BANDS {
            if sidebar_bands & (1u32 << b) != 0 {
                left_side |= 1u32 << b;
            } else {
                break;
            }
        }
        let mut right_side = 0u32;
        for b in (0..ReplayFixedCopies::BANDS).rev() {
            if sidebar_bands & (1u32 << b) != 0 {
                right_side |= 1u32 << b;
            } else {
                break;
            }
        }
        let edge_sidebar_mask = {
            let combined = left_side | right_side;
            if combined.count_ones() <= (ReplayFixedCopies::BANDS / 2) as u32 {
                combined
            } else {
                0
            }
        };

        // Determine the earliest offset at which the sidebar first became fixed (for sticky-on-scroll).
        let sidebar_pin_offset: i64 = if edge_sidebar_mask != 0 {
            frames
                .iter()
                .filter(|f| {
                    alignment
                        .clone()
                        .any(|y| (f.fixed_mask[y] & edge_sidebar_mask) != 0)
                })
                .map(|f| f.offset)
                .min()
                .unwrap_or(min_off)
        } else {
            min_off
        };

        // Sample flat background fill color for each sidebar band from its most frequent pixel.
        let mut band_bg = [[245u8, 245, 245, 255]; ReplayFixedCopies::BANDS];
        if edge_sidebar_mask != 0 {
            let ref_frame = frames
                .iter()
                .find(|f| f.offset == sidebar_pin_offset)
                .unwrap_or(first);
            for (b, bg_slot) in band_bg.iter_mut().enumerate() {
                if edge_sidebar_mask & (1u32 << b) == 0 {
                    continue;
                }
                let x0 = b * w / ReplayFixedCopies::BANDS;
                let x1 = (b + 1) * w / ReplayFixedCopies::BANDS;
                let mut counts: std::collections::HashMap<[u8; 4], usize> =
                    std::collections::HashMap::new();
                for y in (alignment.start..alignment.end).step_by(3) {
                    for x in (x0..x1).step_by(2) {
                        let k = (y * w + x) * 4;
                        let px = [
                            ref_frame.frame.px[k],
                            ref_frame.frame.px[k + 1],
                            ref_frame.frame.px[k + 2],
                            ref_frame.frame.px[k + 3],
                        ];
                        *counts.entry(px).or_insert(0) += 1;
                    }
                }
                if let Some((&mode_px, _)) = counts.iter().max_by_key(|&(_, &c)| c) {
                    *bg_slot = mode_px;
                }
            }
        }

        // Render each output row by choosing the cleanest witnessing frame.
        type RowScore = (u32, u8, u32, usize);
        let sel_center = (selection.start + selection.end) / 2;
        for r in 0..out_h {
            let p = page_top + r as i64;
            let mut best_clean: Option<(&StoredFrame, usize, RowScore)> = None;
            for f in frames {
                let y_i = p - f.offset;
                let allowed_lo = if f.offset == min_off {
                    alignment.start.min(selection.start.saturating_sub(edge_top))
                } else {
                    alignment.start
                };
                let allowed_hi = if f.offset == max_off {
                    alignment.end.max((selection.end + edge_bottom).min(f.frame.h))
                } else {
                    alignment.end
                };
                if y_i < allowed_lo as i64 || y_i >= allowed_hi as i64 {
                    continue;
                }
                let y = y_i as usize;
                let non_sidebar_fixed = f.fixed_mask[y] & !edge_sidebar_mask;
                let all_fixed = f.fixed_mask[y];
                let outside_sel: u8 = if selection.contains(&y) { 0 } else { 1 };
                let center_dist = (y as isize - sel_center as isize).unsigned_abs();
                let key = (
                    non_sidebar_fixed.count_ones(),
                    outside_sel,
                    all_fixed.count_ones(),
                    center_dist,
                );
                if best_clean.is_none_or(|(_, _, best_key)| key < best_key) {
                    best_clean = Some((f, y, key));
                }
            }

            if let Some((f, y, _)) = best_clean {
                out[r * pitch..(r + 1) * pitch]
                    .copy_from_slice(&f.frame.px[y * pitch..(y + 1) * pitch]);
                // Keep sidebar ink once at the pin screen; fill stationary sidebar bands elsewhere.
                let pin_screen_lo = sidebar_pin_offset + selection.start as i64;
                let pin_screen_hi = sidebar_pin_offset + selection.end as i64;
                if edge_sidebar_mask != 0
                    && (p < pin_screen_lo || p >= pin_screen_hi)
                    && (f.fixed_mask[y] & edge_sidebar_mask) != 0
                {
                    for (b, bg) in band_bg.iter().enumerate() {
                        if edge_sidebar_mask & (1u32 << b) == 0 {
                            continue;
                        }
                        let x0 = b * w / ReplayFixedCopies::BANDS;
                        let x1 = (b + 1) * w / ReplayFixedCopies::BANDS;
                        for x in x0..x1 {
                            let k = r * pitch + x * 4;
                            out[k..k + 4].copy_from_slice(bg);
                        }
                    }
                }
            }
        }
        Ok(Raster::new(w, out_h, out))
    }

    fn confirmed_page_breaks(&self) -> Vec<PageBreakRecord> {
        if !self.config.enable_page_breaks || self.gap_segment.len() < 3 {
            return Vec::new();
        }
        let seg_min = self.gap_segment.iter().map(|f| f.offset).min().unwrap();
        let seg_max = self.gap_segment.iter().map(|f| f.offset).max().unwrap();
        let seg_move = (seg_max - seg_min) as usize;
        let min_move = (self.alignment.len() / 3).max(16);
        if seg_move < min_move {
            return Vec::new();
        }
        let main_len = (self.max_offset - self.min_offset) as usize
            + self.selection.len()
            + self.edge_rows.top
            + self.edge_rows.bottom;
        let after_len = seg_move + self.selection.len();
        vec![PageBreakRecord {
            output_pos_px: main_len,
            divider_px: 2,
            before_segment_px: main_len,
            after_segment_px: after_len,
        }]
    }
}

impl ReplayStitcherBackend for ReferenceStitcherBackend {
    fn ingest(&mut self, input: ReplayFrameInput<'_>) -> StitchStepOutcome {
        if self.finished {
            return StitchStepOutcome::Unchanged;
        }
        self.telemetry.frames_ingested += 1;

        let normalized = self.normalize_frame(input.frame);
        if normalized.h != self.config.plan.length {
            return StitchStepOutcome::Interrupted;
        }
        if let Some(first) = self.confirmed.first()
            && first.frame.w != normalized.w
        {
            return StitchStepOutcome::Interrupted;
        }

        // Idle gate (R2): ignore frame changes while user is idle after scrolling has started.
        if !input.user_scrolling && self.scrolled {
            self.telemetry.idle_skipped_steps += 1;
            return StitchStepOutcome::Unchanged;
        }

        let offset = match input.oracle_offset_px {
            Some(off) => off,
            None => match self.first_offset {
                None => 0,
                Some(_) => match self.infer_offset(&normalized) {
                    Some(off) => off,
                    None => {
                        self.telemetry.lost_overlap_steps += 1;
                        return StitchStepOutcome::LostOverlap;
                    }
                },
            },
        };

        let stored = StoredFrame {
            offset,
            fixed_mask: vec![0u32; normalized.h],
            frame: normalized,
        };

        if self.first_offset.is_none() {
            self.first_offset = Some(offset);
            self.min_offset = offset;
            self.max_offset = offset;
            self.confirmed.push(stored);
            if self.selection.len() < self.config.plan.length {
                self.telemetry.context_rows = Some(self.alignment.clone());
            }
            return StitchStepOutcome::Unchanged;
        }

        if !input.user_scrolling && !self.scrolled {
            // Before any scroll occurs, idle frame changes (like a popup appearing and dismissing)
            // do not extend or displace the starting canvas.
            self.telemetry.idle_skipped_steps += 1;
            return StitchStepOutcome::Unchanged;
        }

        if !self.overlaps_confirmed(offset) {
            self.telemetry.lost_overlap_steps += 1;
            if self.config.enable_page_breaks {
                if let Some(last_gap) = self.gap_segment.last() {
                    let track_len = self.alignment.len() as i64;
                    if (offset - last_gap.offset).abs() < track_len {
                        self.gap_segment.push(stored.clone());
                    } else {
                        self.gap_segment.clear();
                        self.gap_segment.push(stored.clone());
                    }
                } else {
                    self.gap_segment.push(stored.clone());
                }
            }
            self.pending.push_back(stored);
            return StitchStepOutcome::LostOverlap;
        }

        // Check max length limit if configured.
        let proposed_min = self.min_offset.min(offset);
        let proposed_max = self.max_offset.max(offset);
        let proposed_len = (proposed_max - proposed_min) as usize + self.selection.len();
        if self.config.max_length_px > 0 && proposed_len > self.config.max_length_px {
            return StitchStepOutcome::ReachedLengthLimit;
        }

        let old_span = self.max_offset - self.min_offset;
        self.min_offset = proposed_min;
        self.max_offset = proposed_max;
        let mut added = ((self.max_offset - self.min_offset) - old_span).max(0) as usize;
        let same_as_last = self.confirmed.last().is_some_and(|f| f.offset == offset);
        self.confirmed.push(stored);
        self.update_fixed_masks();

        // Drain any previously buffered frames now bridged into the confirmed component.
        added += self.drain_pending();
        if !self.gap_segment.is_empty() && self.overlaps_confirmed(self.gap_segment[0].offset) {
            self.gap_segment.clear();
        }

        if added > 0 {
            self.scrolled = true;
            self.telemetry.appended_steps += 1;
            StitchStepOutcome::Appended {
                added_px: added,
                total_length_px: self.total_length_px(),
            }
        } else if same_as_last {
            self.telemetry.refreshed_steps += 1;
            StitchStepOutcome::Refreshed
        } else {
            self.scrolled = true;
            StitchStepOutcome::ScrolledBackward
        }
    }

    fn confirm_edge(&mut self, at_end: bool) -> EdgeCheckOutcome {
        if self.confirmed.is_empty() {
            return EdgeCheckOutcome::Stale;
        }
        let already = if at_end {
            self.confirmed_bottom_edge
        } else {
            self.confirmed_top_edge
        };
        if already {
            return EdgeCheckOutcome::Reached { new: false };
        }
        let extra = self.compute_edge_supplement(at_end);
        if at_end {
            self.edge_rows.bottom = extra;
            self.confirmed_bottom_edge = true;
        } else {
            self.edge_rows.top = extra;
            self.confirmed_top_edge = true;
        }
        self.telemetry.edge_confirmations += 1;
        self.telemetry.edge_rows = self.edge_rows;
        EdgeCheckOutcome::Reached { new: true }
    }

    fn prepended_length_px(&self) -> usize {
        self.first_offset
            .map(|first| (first - self.min_offset).max(0) as usize)
            .unwrap_or(0)
    }

    fn total_length_px(&self) -> usize {
        if self.confirmed.is_empty() {
            return 0;
        }
        let base = (self.max_offset - self.min_offset) as usize
            + self.selection.len()
            + self.edge_rows.top
            + self.edge_rows.bottom;
        let breaks = self.confirmed_page_breaks();
        let extra: usize = breaks
            .iter()
            .map(|b| b.divider_px + b.after_segment_px)
            .sum();
        base + extra
    }

    fn edge_rows(&self) -> EdgeSupplementRows {
        self.edge_rows
    }

    fn context_rows(&self) -> Option<Range<usize>> {
        self.telemetry.context_rows.clone()
    }

    fn axis(&self) -> ScrollStitchAxis {
        self.config.plan.axis
    }

    fn page_breaks(&self) -> Vec<PageBreakRecord> {
        self.confirmed_page_breaks()
    }

    fn telemetry(&self) -> StitcherTelemetry {
        let mut t = self.telemetry.clone();
        t.edge_rows = self.edge_rows;
        t.page_breaks = self.confirmed_page_breaks();
        t
    }

    fn finish_and_render(&mut self) -> Result<StitcherOutput, ReplayError> {
        if self.finished {
            return Err(ReplayError::new("拼接会话已结束"));
        }
        self.finished = true;
        let main_img = Self::render_segment(
            &self.confirmed,
            &self.selection,
            &self.alignment,
            self.edge_rows.top,
            self.edge_rows.bottom,
        )?;
        let breaks = self.confirmed_page_breaks();
        let combined = if !breaks.is_empty() {
            let seg_img =
                Self::render_segment(&self.gap_segment, &self.selection, &self.alignment, 0, 0)?;
            let w = main_img.w;
            let pitch = w * 4;
            let divider_px = 2usize;
            let total_h = main_img.h + divider_px + seg_img.h;
            let mut px = Vec::with_capacity(total_h * pitch);
            px.extend_from_slice(&main_img.px);
            // 2px neutral gray page-break divider line.
            for _ in 0..(divider_px * w) {
                px.extend_from_slice(&[180, 180, 180, 255]);
            }
            px.extend_from_slice(&seg_img.px);
            Raster::new(w, total_h, px)
        } else {
            main_img
        };
        let final_img = match self.config.plan.axis {
            ScrollStitchAxis::Vertical => combined,
            ScrollStitchAxis::Horizontal => combined.rotate_ccw90(),
        };
        let mut telemetry = self.telemetry.clone();
        telemetry.edge_rows = self.edge_rows;
        telemetry.page_breaks = breaks;
        Ok(StitcherOutput {
            image: final_img,
            telemetry,
        })
    }
}

/// Factory creating `ReferenceStitcherBackend` instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReferenceBackendFactory {
    pub enable_page_breaks: bool,
}

impl ReplayBackendFactory for ReferenceBackendFactory {
    type Backend = ReferenceStitcherBackend;

    fn create(&self, mut config: StitcherSessionConfig) -> Self::Backend {
        if self.enable_page_breaks {
            config.enable_page_breaks = true;
        }
        ReferenceStitcherBackend::new(config)
    }
}

/// Corruption mode for negative testing of the oracle (`ReplayPixels`, `ReplayFixedCopies`, `RulerAudit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorruptionKind {
    /// Overwrites `count` rows starting at `start_row` with a distinct non-matching pattern.
    CorruptRows { start_row: usize, count: usize },
    /// Shifts the entire output image down by `shift` rows (wrapping), introducing misalignment.
    ShiftRows { shift: usize },
}

/// Wrapper backend that delegates to an inner backend and intentionally corrupts its output
/// so tests can prove the oracle catches corrupted stitches.
#[derive(Debug, Clone)]
pub struct CorruptingBackend<B: ReplayStitcherBackend> {
    inner: B,
    corruption: CorruptionKind,
}

impl<B: ReplayStitcherBackend> CorruptingBackend<B> {
    pub fn new(inner: B, corruption: CorruptionKind) -> Self {
        Self { inner, corruption }
    }
}

impl<B: ReplayStitcherBackend> ReplayStitcherBackend for CorruptingBackend<B> {
    fn ingest(&mut self, input: ReplayFrameInput<'_>) -> StitchStepOutcome {
        self.inner.ingest(input)
    }

    fn confirm_edge(&mut self, at_end: bool) -> EdgeCheckOutcome {
        self.inner.confirm_edge(at_end)
    }

    fn prepended_length_px(&self) -> usize {
        self.inner.prepended_length_px()
    }

    fn total_length_px(&self) -> usize {
        self.inner.total_length_px()
    }

    fn edge_rows(&self) -> EdgeSupplementRows {
        self.inner.edge_rows()
    }

    fn context_rows(&self) -> Option<Range<usize>> {
        self.inner.context_rows()
    }

    fn axis(&self) -> ScrollStitchAxis {
        self.inner.axis()
    }

    fn page_breaks(&self) -> Vec<PageBreakRecord> {
        self.inner.page_breaks()
    }

    fn telemetry(&self) -> StitcherTelemetry {
        self.inner.telemetry()
    }

    fn finish_and_render(&mut self) -> Result<StitcherOutput, ReplayError> {
        let mut out = self.inner.finish_and_render()?;
        let vertical = match self.axis() {
            ScrollStitchAxis::Vertical => out.image.clone(),
            ScrollStitchAxis::Horizontal => out.image.rotate_cw90(),
        };
        let mut corrupted = vertical;
        let pitch = corrupted.w * 4;
        match self.corruption {
            CorruptionKind::CorruptRows { start_row, count } => {
                let end = (start_row + count).min(corrupted.h);
                for y in start_row.min(corrupted.h)..end {
                    for x in 0..corrupted.w {
                        let k = y * pitch + x * 4;
                        corrupted.px[k] = ((x * 19 + y * 37) % 251) as u8;
                        corrupted.px[k + 1] = ((x * 7 + y * 53) % 251) as u8;
                        corrupted.px[k + 2] = 200;
                        corrupted.px[k + 3] = 255;
                    }
                }
            }
            CorruptionKind::ShiftRows { shift } => {
                let s = shift % corrupted.h.max(1);
                if s > 0 {
                    let mut next = vec![0u8; corrupted.px.len()];
                    let split = (corrupted.h - s) * pitch;
                    next[s * pitch..].copy_from_slice(&corrupted.px[..split]);
                    next[..s * pitch].copy_from_slice(&corrupted.px[split..]);
                    corrupted.px = next;
                }
            }
        }
        out.image = match self.axis() {
            ScrollStitchAxis::Vertical => corrupted,
            ScrollStitchAxis::Horizontal => corrupted.rotate_ccw90(),
        };
        Ok(out)
    }
}

/// Factory wrapping `ReferenceStitcherBackend` with an intentional corruption mode.
#[derive(Debug, Clone, Copy)]
pub struct CorruptingBackendFactory {
    pub corruption: CorruptionKind,
}

impl ReplayBackendFactory for CorruptingBackendFactory {
    type Backend = CorruptingBackend<ReferenceStitcherBackend>;

    fn create(&self, config: StitcherSessionConfig) -> Self::Backend {
        CorruptingBackend::new(ReferenceStitcherBackend::new(config), self.corruption)
    }
}
