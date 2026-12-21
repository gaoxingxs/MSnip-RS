//! MSnip M3 Longshot Replay Regression Harness, Oracle Auditor, and 126-Case Synthetic Corpus Runner.
//!
//! Ported from MSnip's Swift `scripts/longshot-replay/` harness and designed around the
//! pluggable [`ReplayStitcherBackend`] trait so `msnip_core::scroll::ScrollContextStitcher`
//! can plug in immediately once M3 core lands.

pub mod case;
pub mod core_backend;
pub mod desktop;
pub mod fixed;
pub mod geometry;
pub mod input;
pub mod oracle;
pub mod pixels;
pub mod ruler;
pub mod self_test;
pub mod synthetic_corpus;

pub use case::{
    CaseReport, RangeBounds, ReplayCase, ReplayOptions, SuiteSummary, replay_corpus_case,
    replay_frames, replay_synthetic_case, run_corpus, run_synthetic_suite,
};
pub use core_backend::{ScrollContextBackend, ScrollContextBackendFactory};
pub use desktop::{DesktopFixture, check_desktop_image};
pub use fixed::{ReplayFixedCopies, ReplayFixedCopiesResult};
pub use geometry::{
    ClosedIntRange, RectF64, ReplayCrop, ReplayGeometry, ReplayGeometryResult, ReplaySourceMotion,
    ScrollCapturePlan, ScrollContextGeometry, ScrollStitchAxis, SourceMotionConflict,
};
pub use input::{
    Meta, MetaFrame, MetaRegion, MetaViewport, Raster, ReplayError, SCROLL_INPUT_ACTIVITY_WINDOW,
    copy_rows, save_new,
};
pub use oracle::{
    CorruptingBackend, CorruptingBackendFactory, CorruptionKind, EdgeCheckOutcome,
    EdgeSupplementRows, PageBreakRecord, ReferenceBackendFactory, ReferenceStitcherBackend,
    ReplayBackendFactory, ReplayFrameInput, ReplayStitcherBackend, StitchStepOutcome,
    StitcherOutput, StitcherSessionConfig, StitcherTelemetry,
};
pub use pixels::{
    GoldenComparison, ReplayPixels, ReplayPixelsResult, SourceAgreement, SourceAgreementResult,
    format_runs,
};
pub use ruler::{ReplayRuler, RulerAudit, RulerAuditResult};
pub use self_test::run_replay_self_test;
pub use synthetic_corpus::{
    DEFAULT_MODES, DEFAULT_TRAJECTORIES, PageArchetype, SYNTHETIC_HEIGHT, SYNTHETIC_WIDTH,
    SyntheticCase, enumerate_synthetic_cases, generate_synthetic_case,
};
