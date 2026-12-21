//! Pure cross-platform OCR, Vision worker binary protocol, image preprocessing,
//! strip planning, text/paragraph/table/formula layout, sensitive-field redaction,
//! multi-engine OCR/LaTeX configuration, presentation policy, and multi-barcode/QR
//! models.
//!
//! Zero OS/windowing dependencies — 100% unit-testable with `cargo test`.

pub mod barcode;
pub mod formatter;
pub mod formula_layout;
pub mod latex_models;
pub mod preprocessor;
pub mod table_layout;
pub mod vision_protocol;

pub use barcode::{
    BarcodeActionKind, BarcodeSymbology, DetectedBarcode, OverlayQRBannerLayout,
    ParsedBarcodePayload,
};
pub use formatter::{
    OCRLayoutMode, OCRLineObservation, OCRParagraphBlock, OCRParagraphGrouper, OCRTextFormatter,
    SensitiveBoxMatch, SensitiveMatchKind, SensitiveTextDetector, SensitiveTextMatch,
};
pub use formula_layout::{FormulaScript, FormulaSpatialAssembler, OCRFormulaLayout};
pub use latex_models::{
    LatexEngineKind, LatexPostProcessor, LatexRecognitionConfig, LatexWrapFormat,
    OCRAutoOpenPolicy, OCRAutoPresentation, OCRDefaultPresentation, OCREngineKind,
    OCRPresentationDecision, OCRRecognitionConfig, VisionProfileCandidate,
};
pub use preprocessor::{
    OCRImagePreprocessor, OCRPreprocessedImage, OCRStrip, OCRStripPlanner, RgbaImage,
};
pub use table_layout::{OCRTableFormatter, OCRTableLayout, OCRTableResult};
pub use vision_protocol::{
    VISION_WORKER_IDLE_TIMEOUT_MS, VISION_WORKER_IDLE_TIMEOUT_SECS, VISION_WORKER_REQUEST_MAGIC,
    VISION_WORKER_RESPONSE_MAGIC, VisionModelGroup, VisionModelPreparationRecord, VisionWorkerCodec,
    VisionWorkerOp, VisionWorkerRequestHeader, VisionWorkerResponse, VisionWorkerResponseHeader,
    VisionWorkerTimeouts,
};

use crate::geometry::Rect;

/// Bounding union of two non-null rectangles.
#[inline]
pub(crate) fn rect_union(a: Rect, b: Rect) -> Rect {
    let min_x = a.min_x().min(b.min_x());
    let min_y = a.min_y().min(b.min_y());
    let max_x = a.max_x().max(b.max_x());
    let max_y = a.max_y().max(b.max_y());
    Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// Optional-accumulator union mirroring `CGRect.null.union(r) == r`.
#[inline]
pub(crate) fn rect_union_opt(acc: Option<Rect>, r: Rect) -> Rect {
    match acc {
        Some(prev) => rect_union(prev, r),
        None => r,
    }
}
