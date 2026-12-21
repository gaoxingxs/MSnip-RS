//! Pure-Rust bidirectional scroll longshot foundation (Phase 1 — 9 modules).
//!
//! Zero OS/windowing dependencies; ported with algorithmic fidelity from MSnip Swift:
//! - [`image`]: `RgbaFrame`, `ScrollPixelRect`, `ScrollStitchAxis`
//! - [`frame_digest`]: 16-band row luma/chroma/edge digests, static margins, active bands, scroller repair
//! - [`overlap_verifier`]: `ScrollOverlapVerifier`, `RowSearch`, `distinct_row_displacement`, `unfollowed_rows`
//! - [`landmarks`] & [`landmark_evidence`]: 16-lane unique landmarks, displacement voting, coverage, disambiguation
//! - [`static_mask`]: fixed bars, side-panel masks, animation lanes, context-band masking
//! - [`input_activity`]: 1.0s idle guard distinguishing user scroll from idle page mutations
//! - [`capture_plan`]: `ScrollContextGeometry` (400..1000pt), `ScrollCapturePlan`, `ScrollEndCoverage`
//! - [`auto_pilot`]: `ScrollAutoPilot` pacing, calibration, 0.8s lost-settle, 70%/30% rollback

pub mod auto_pilot;
pub mod capture_plan;
pub mod frame_digest;
pub mod image;
pub mod input_activity;
pub mod landmark_evidence;
pub mod landmarks;
pub mod overlap_verifier;
pub mod static_mask;

pub use auto_pilot::{
    AutoPilotCommand, AutoPilotDirection, AutoPilotEnd, AutoPilotSignal, ScrollAutoPilot,
};
pub use capture_plan::{
    ContextGeometryPlan, ContextRowKind, ContextRowObservation, ScrollCapturePlan,
    ScrollContextGeometry, ScrollEndCoverage, ViewPosition, classify_context_rows,
};
pub use frame_digest::{
    ActiveBands, FrameStorage, ScrollFrameDigest, ScrollRowSig, ScrollStaticMargins, ScrollStrip,
    ScrollStripCanvas, rgb_distance, sample_pixel, sample_pixel_i32,
};
pub use image::{RgbaFrame, ScrollPixelRect, ScrollStitchAxis};
pub use input_activity::ScrollInputActivity;
pub use landmark_evidence::{LandmarkCoverage, LandmarkVotes};
pub use landmarks::{
    DisplacementOptions, JointOptions, LandmarkLocation, LandmarkSample, ScrollLandmarks,
};
pub use overlap_verifier::{AlignedBands, ScrollOverlapVerifier};
pub use static_mask::ScrollStaticMask;
