//! Pure cross-platform core algorithms, geometry, auto-snap physics, visual
//! edge & panel detection, 12-tool annotations with 100-step CoW undo stack,
//! segmented eraser, color/shortcut/export/watermark models, clipboard policy,
//! and exact MSnip visual design tokens.
//!
//! Zero OS/windowing dependencies — 100% unit-testable with `cargo test`.

pub mod annotation;
pub mod annotation_editing;
pub mod clipboard_policy;
pub mod color_and_shortcuts;
pub mod document;
pub mod export_models;
pub mod geometry;
pub mod snap;
pub mod theme;
pub mod visual_detector;
pub mod visual_panel;

pub use annotation::{
    Annotation, AnnotationHandle, AnnotationHandlePoint, AnnotationPayload, AnnotationStyle,
    next_annotation_id,
};
pub use clipboard_policy::{
    ClipboardProjectionMode, ClipboardTerminalAdapter, EditorFocusClassification,
};
pub use color_and_shortcuts::{CanvasAction, CanvasActionGroup, ColorCopyFormat};
pub use document::AnnotationDocument;
pub use export_models::{
    BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    OverlayToolbarLayout, SaveFilenameTemplate, TimestampParts, WatermarkStyle,
};
pub use geometry::{
    Geometry, PixelCaliper, PixelCaliperResult, PixelSampler, Point, Rect, ResizeHandle, Size,
    WindowPlacementGeometry,
};
pub use snap::{
    AutoSnapHierarchy, AutoSnapHoverDwell, AutoSnapPolicy, AutoSnapStickyTrail, SnapCacheEntry,
    SnapGlide, SnapGlideKind, SnapSpring,
};
pub use theme::{
    ANNOTATION_PRESET_COLORS, AppearanceMode, GeekPalette, Rgba, SurfaceStyle, ToolKind, UiPalette,
};
pub use visual_detector::VisualDetector;
