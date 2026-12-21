//! Pure-Rust bidirectional scroll longshot core (complete — all 20 modules).
//!
//! Zero OS/windowing dependencies; ported with algorithmic fidelity from MSnip Swift:
//! - Phase 1 (Foundation): [`image`], [`frame_digest`], [`overlap_verifier`], [`landmarks`],
//!   [`landmark_evidence`], [`static_mask`], [`input_activity`], [`capture_plan`], [`auto_pilot`]
//! - Phase 2A (Evidence, Panels, Overlays & Tracker): [`inset_panel`], [`side_panels`],
//!   [`floating_overlays`], [`layout_guides`], [`foreground_layout`], [`motion_evidence`],
//!   [`view_tracker`]
//! - Phase 2B (Canvas, Page Breaks, Bidirectional & Context Stitchers): [`page_canvas`],
//!   [`page_break`], [`bidirectional_stitcher`], [`context_band`]

pub mod auto_pilot;
pub mod bidirectional_stitcher;
pub mod capture_plan;
pub mod context_band;
pub mod floating_overlays;
pub mod foreground_layout;
pub mod frame_digest;
pub mod image;
pub mod input_activity;
pub mod inset_panel;
pub mod landmark_evidence;
pub mod landmarks;
pub mod layout_guides;
pub mod motion_evidence;
pub mod overlap_verifier;
pub mod page_break;
pub mod page_canvas;
pub mod side_panels;
pub mod static_mask;
pub mod view_tracker;

pub use auto_pilot::{
    AutoPilotCommand, AutoPilotDirection, AutoPilotEnd, AutoPilotSignal, ScrollAutoPilot,
};
pub use bidirectional_stitcher::{
    BidirectionalScrollStitcher, EdgeCheck, EdgeMark, ScrollStitchPreview,
};
pub use capture_plan::{
    ContextGeometryPlan, ContextRowKind, ContextRowObservation, ScrollCapturePlan,
    ScrollContextGeometry, ScrollEndCoverage, ViewPosition, classify_context_rows,
};
pub use context_band::{ScrollContextBand, ScrollContextStitcher, StitcherProgress};
pub use floating_overlays::ScrollFloatingOverlays;
pub use foreground_layout::{ForegroundMatch, ScrollForegroundLayout};
pub use frame_digest::{
    ActiveBands, FrameStorage, ScrollFrameDigest, ScrollRowSig, ScrollStaticMargins, ScrollStrip,
    ScrollStripCanvas, rgb_distance, sample_pixel, sample_pixel_i32,
};
pub use image::{RgbaFrame, ScrollPixelRect, ScrollStitchAxis};
pub use input_activity::ScrollInputActivity;
pub use inset_panel::ScrollInsetPanel;
pub use landmark_evidence::{LandmarkCoverage, LandmarkVotes};
pub use landmarks::{
    DisplacementOptions, JointOptions, LandmarkLocation, LandmarkSample, ScrollLandmarks,
};
pub use layout_guides::ScrollLayoutGuides;
pub use motion_evidence::ScrollMotionEvidence;
pub use overlap_verifier::{AlignedBands, ScrollOverlapVerifier};
pub use page_break::{
    PageBreakConnection, PageBreakCoverage, PageBreakRecord, Reconciliation, RenderPlan,
    ScrollOutputLayout, ScrollPageBreak, ScrollPageChain,
};
pub use page_canvas::{CanvasChange, CanvasEdge, ScrollPageCanvas};
pub use side_panels::{ScrollSidePanels, SidePanelGaps};
pub use static_mask::ScrollStaticMask;
pub use view_tracker::{
    PendingFrame, RecoveryCanvasContext, RecoveryChangeRecord, RecoveryResult, RepaintRelock,
    ScrollStitchStepResult, ScrollViewTracker, TrackedFrame,
};
