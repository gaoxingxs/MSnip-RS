//! Production [`ReplayStitcherBackend`] adapter backed by the real
//! [`msnip_core::scroll::ScrollContextStitcher`].
//!
//! Ignores `ReplayFrameInput::oracle_offset_px` completely — every displacement,
//! context band, edge supplement, horizontal rotation, and page break is computed
//! strictly from pixels and user-activity flags.

use std::ops::Range;

use msnip_core::geometry::Rect as CoreRect;
use msnip_core::scroll::{
    EdgeCheck as CoreEdgeCheck, EdgeMark as CoreEdgeMark, RgbaFrame,
    ScrollCapturePlan as CoreCapturePlan, ScrollContextStitcher, ScrollStitchAxis as CoreAxis,
    ScrollStitchStepResult as CoreStepResult,
};

use crate::geometry::ScrollStitchAxis;
use crate::input::{Raster, ReplayError};
use crate::oracle::{
    EdgeCheckOutcome, EdgeSupplementRows, PageBreakRecord, ReplayBackendFactory, ReplayFrameInput,
    ReplayStitcherBackend, StitchStepOutcome, StitcherOutput, StitcherSessionConfig,
    StitcherTelemetry,
};

/// Real production stitcher backend wrapping [`ScrollContextStitcher`].
pub struct ScrollContextBackend {
    stitcher: ScrollContextStitcher,
    axis: ScrollStitchAxis,
    telemetry: StitcherTelemetry,
    seen_first: bool,
    pending_edge: Option<(bool, CoreEdgeMark)>,
}

impl ScrollContextBackend {
    pub fn new(config: StitcherSessionConfig) -> Self {
        let core_axis = match config.plan.axis {
            ScrollStitchAxis::Vertical => CoreAxis::Vertical,
            ScrollStitchAxis::Horizontal => CoreAxis::Horizontal,
        };
        let core_plan = CoreCapturePlan {
            axis: core_axis,
            capture_rect: CoreRect::new(
                config.plan.capture_rect.x,
                config.plan.capture_rect.y,
                config.plan.capture_rect.width,
                config.plan.capture_rect.height,
            ),
            length: config.plan.length,
            selection: config.plan.selection.clone(),
            alignment: config.plan.alignment.clone(),
        };
        Self {
            stitcher: ScrollContextStitcher::with_capture_plan(core_plan),
            axis: config.plan.axis,
            telemetry: StitcherTelemetry::default(),
            seen_first: false,
            pending_edge: None,
        }
    }

    fn snapshot_telemetry(&self) -> StitcherTelemetry {
        let mut t = self.telemetry.clone();
        t.context_rows = self.context_rows();
        t.edge_rows = self.edge_rows();
        t.page_breaks = self.page_breaks();
        t
    }
}

impl ReplayStitcherBackend for ScrollContextBackend {
    fn ingest(&mut self, input: ReplayFrameInput<'_>) -> StitchStepOutcome {
        self.telemetry.frames_ingested += 1;
        let Some(rgba) = RgbaFrame::new(input.frame.w, input.frame.h, input.frame.px.clone())
        else {
            return StitchStepOutcome::Interrupted;
        };
        let was_first = !self.seen_first;
        self.seen_first = true;
        if !was_first && !input.user_scrolling {
            self.telemetry.idle_skipped_steps += 1;
        }
        match self.stitcher.ingest(&rgba, input.user_scrolling) {
            CoreStepResult::Initialized { .. } | CoreStepResult::Unchanged => {
                StitchStepOutcome::Unchanged
            }
            CoreStepResult::Refreshed => {
                self.telemetry.refreshed_steps += 1;
                StitchStepOutcome::Refreshed
            }
            CoreStepResult::Appended {
                added_px,
                total_height_px,
            } => {
                self.telemetry.appended_steps += 1;
                StitchStepOutcome::Appended {
                    added_px,
                    total_length_px: total_height_px,
                }
            }
            CoreStepResult::ScrolledBackward => StitchStepOutcome::ScrolledBackward,
            CoreStepResult::MismatchLostOverlap | CoreStepResult::LostWhileScrollingBack => {
                self.telemetry.lost_overlap_steps += 1;
                StitchStepOutcome::LostOverlap
            }
            CoreStepResult::ReachedHeightLimit => StitchStepOutcome::ReachedLengthLimit,
        }
    }

    fn begin_edge_push(&mut self, at_end: bool) {
        if self.pending_edge.is_some_and(|(e, _)| e == at_end) {
            return;
        }
        if let Some(mark) = self.stitcher.edge_mark(at_end) {
            self.pending_edge = Some((at_end, mark));
        }
    }

    fn confirm_edge(&mut self, at_end: bool) -> EdgeCheckOutcome {
        let outcome = if let Some((pending_end, mark)) = self.pending_edge
            && pending_end == at_end
        {
            let first = self.stitcher.check_edge(mark);
            let res = match first {
                CoreEdgeCheck::Waiting => self.stitcher.check_edge(mark),
                other => other,
            };
            match res {
                CoreEdgeCheck::Waiting => res,
                CoreEdgeCheck::Reached { .. } => {
                    self.pending_edge = None;
                    res
                }
                CoreEdgeCheck::Stale => {
                    self.pending_edge = None;
                    self.stitcher.confirm_edge(at_end)
                }
            }
        } else {
            self.stitcher.confirm_edge(at_end)
        };
        match outcome {
            CoreEdgeCheck::Reached { new } => {
                if new {
                    self.telemetry.edge_confirmations += 1;
                }
                EdgeCheckOutcome::Reached { new }
            }
            CoreEdgeCheck::Waiting => EdgeCheckOutcome::Waiting,
            CoreEdgeCheck::Stale => EdgeCheckOutcome::Stale,
        }
    }

    fn prepended_length_px(&self) -> usize {
        self.stitcher.prepended_length_px()
    }

    fn total_length_px(&self) -> usize {
        self.stitcher.total_length_px()
    }

    fn edge_rows(&self) -> EdgeSupplementRows {
        let (top, bottom) = self.stitcher.edge_rows();
        EdgeSupplementRows { top, bottom }
    }

    fn context_rows(&self) -> Option<Range<usize>> {
        self.stitcher.context_rows()
    }

    fn axis(&self) -> ScrollStitchAxis {
        self.axis
    }

    fn page_breaks(&self) -> Vec<PageBreakRecord> {
        let total = self.stitcher.total_length_px();
        self.stitcher
            .page_breaks()
            .into_iter()
            .filter(|r| !r.joined && r.row_end > r.row_start)
            .map(|r| PageBreakRecord {
                output_pos_px: r.row_start,
                divider_px: r.row_end.saturating_sub(r.row_start),
                before_segment_px: r.row_start,
                after_segment_px: total.saturating_sub(r.row_end),
            })
            .collect()
    }

    fn telemetry(&self) -> StitcherTelemetry {
        self.snapshot_telemetry()
    }

    fn finish_and_render(&mut self) -> Result<StitcherOutput, ReplayError> {
        let telemetry = self.snapshot_telemetry();
        let Some(frame) = self.stitcher.finish_and_render() else {
            return Err(ReplayError::new("ScrollContextStitcher 输出为空"));
        };
        let image = Raster::new(frame.width, frame.height, frame.pixels);
        Ok(StitcherOutput { image, telemetry })
    }
}

/// Factory creating real [`ScrollContextBackend`] sessions for replay runs.
#[derive(Debug, Default, Clone, Copy)]
pub struct ScrollContextBackendFactory;

impl ReplayBackendFactory for ScrollContextBackendFactory {
    type Backend = ScrollContextBackend;

    fn create(&self, config: StitcherSessionConfig) -> Self::Backend {
        ScrollContextBackend::new(config)
    }
}
