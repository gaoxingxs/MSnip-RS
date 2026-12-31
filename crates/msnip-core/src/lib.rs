//! Pure cross-platform core algorithms, geometry, auto-snap physics, visual
//! edge & panel detection, 12-tool annotations with 100-step CoW undo stack,
//! segmented eraser, color/shortcut/export/watermark models, clipboard policy,
//! pin/shelf/history policies, 3-language i18n, persistent config, and exact
//! MSnip visual design tokens.
//!
//! Zero OS/windowing dependencies — 100% unit-testable with `cargo test`.

pub mod annotation;
pub mod annotation_editing;
pub mod clipboard_policy;
pub mod color_and_shortcuts;
pub mod commands;
pub mod config;
pub mod document;
pub mod export_models;
pub mod geometry;
pub mod global_hotkeys;
pub mod i18n;
pub mod ocr;
pub mod pin_and_shelf;
pub mod scroll;
pub mod snap;
pub mod theme;
pub mod visual_detector;
pub mod visual_panel;
pub mod window_tree;

pub use annotation::{
    Annotation, AnnotationHandle, AnnotationHandlePoint, AnnotationPayload, AnnotationStyle,
    next_annotation_id,
};
pub use clipboard_policy::{
    ClipboardProjectionMode, ClipboardTerminalAdapter, EditorFocusClassification,
};
pub use color_and_shortcuts::{CanvasAction, CanvasActionGroup, ColorCopyFormat};
pub use config::AppConfig;
pub use document::AnnotationDocument;
pub use export_models::{
    BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    OverlayToolbarLayout, SaveFilenameTemplate, TimestampParts, WatermarkStyle,
};
pub use geometry::{
    ArrowNudgeMode, Geometry, PixelCaliper, PixelCaliperResult, PixelSampler, Point, Rect,
    ResizeHandle, RgbSampler, Size, WindowPlacementGeometry, arrow_nudge_rect,
};
pub use i18n::{InterfaceLanguage, MSnipL10n, ResolvedLanguage};
pub use pin_and_shelf::{
    CaptureHistoryEntry, CaptureHistoryLimitPolicy, PinResizeEdge, PinTransform,
    QuickAccessDisplayMode, ShelfCustomItem, ShelfCustomItemKind, ToastDurationPolicy,
    TopShelfTriggerMode,
};
pub use snap::{
    AutoSnapHierarchy, AutoSnapHoverDwell, AutoSnapPolicy, AutoSnapStickyTrail, SnapCacheEntry,
    SnapGlide, SnapGlideKind, SnapSpring,
};
pub use theme::{
    ANNOTATION_PRESET_COLORS, AppearanceMode, GeekPalette, Rgba, SurfaceStyle, ToolKind, UiPalette,
};
pub use visual_detector::VisualDetector;
