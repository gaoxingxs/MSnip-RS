//! Shared thread-safe capture session state bridging the NSH UI toolbar and
//! the 120Hz `NativeComponent` (`msnip.surface`) with zero image copying.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::config::RedactionStylePreference;
use msnip_core::ocr::{DetectedBarcode, OCRLineObservation, SensitiveBoxMatch};
use msnip_core::{
    ANNOTATION_PRESET_COLORS, Annotation, AnnotationDocument, AnnotationPayload, AnnotationStyle,
    AppConfig, BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    ColorCopyFormat, Point, Rect, Rgba, Size, ToolKind, WatermarkStyle,
};
use msnip_platform::{CapturedFrame, DesktopCapture, DesktopSampler};
use msnip_render::{ExportRequest, RgbaImage, bake_and_encode, bake_export_image};

// ============================================================================
// Decoupled Backend Hooks (wired by `msnip-app` without circular crate deps)
// ============================================================================

/// Cropped selection RGBA8 payload passed to OCR / LaTeX / Redaction / Barcode hooks.
#[derive(Debug, Clone)]
pub struct CaptureCropPayload {
    pub rgba: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub selection: Rect,
    pub screen_size_pt: Size,
    pub is_long_image: bool,
}

impl CaptureCropPayload {
    pub fn image_size_pt(&self) -> Size {
        let s = self.scale_factor.max(1.0);
        Size::new(self.width as f64 / s, self.height as f64 / s)
    }
}

/// Structured output returned by the registered OCR backend hook (`VisionWorkerHost`).
#[derive(Debug, Clone, Default)]
pub struct OcrHookResult {
    pub observations: Vec<OCRLineObservation>,
    pub barcodes: Vec<DetectedBarcode>,
    pub sensitive_matches: Vec<SensitiveBoxMatch>,
    pub engine_label: String,
}

/// Structured output returned by the registered LaTeX backend hook.
#[derive(Debug, Clone, Default)]
pub struct LatexHookResult {
    pub latex: String,
    pub engine_label: String,
}

type OcrHook = Box<dyn Fn(CaptureCropPayload) -> Result<OcrHookResult, String> + Send + Sync>;
type LatexHook = Box<dyn Fn(CaptureCropPayload) -> Result<LatexHookResult, String> + Send + Sync>;
type RedactHook =
    Box<dyn Fn(CaptureCropPayload) -> Result<Vec<SensitiveBoxMatch>, String> + Send + Sync>;
type BarcodeHook =
    Box<dyn Fn(CaptureCropPayload) -> Result<Vec<DetectedBarcode>, String> + Send + Sync>;
type LongshotHook = Box<dyn Fn(Rect) -> Result<String, String> + Send + Sync>;
type OpenUrlHook = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

static OCR_HOOK: OnceLock<OcrHook> = OnceLock::new();
static LATEX_HOOK: OnceLock<LatexHook> = OnceLock::new();
static REDACT_HOOK: OnceLock<RedactHook> = OnceLock::new();
static BARCODE_HOOK: OnceLock<BarcodeHook> = OnceLock::new();
static LONGSHOT_HOOK: OnceLock<LongshotHook> = OnceLock::new();
static OPEN_URL_HOOK: OnceLock<OpenUrlHook> = OnceLock::new();

pub fn register_ocr_hook(
    hook: impl Fn(CaptureCropPayload) -> Result<OcrHookResult, String> + Send + Sync + 'static,
) {
    let _ = OCR_HOOK.set(Box::new(hook));
}

pub fn register_latex_hook(
    hook: impl Fn(CaptureCropPayload) -> Result<LatexHookResult, String> + Send + Sync + 'static,
) {
    let _ = LATEX_HOOK.set(Box::new(hook));
}

pub fn register_redact_hook(
    hook: impl Fn(CaptureCropPayload) -> Result<Vec<SensitiveBoxMatch>, String> + Send + Sync + 'static,
) {
    let _ = REDACT_HOOK.set(Box::new(hook));
}

pub fn register_barcode_hook(
    hook: impl Fn(CaptureCropPayload) -> Result<Vec<DetectedBarcode>, String> + Send + Sync + 'static,
) {
    let _ = BARCODE_HOOK.set(Box::new(hook));
}

pub fn register_longshot_hook(
    hook: impl Fn(Rect) -> Result<String, String> + Send + Sync + 'static,
) {
    let _ = LONGSHOT_HOOK.set(Box::new(hook));
}

pub fn register_open_url_hook(hook: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) {
    let _ = OPEN_URL_HOOK.set(Box::new(hook));
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    if let Some(hook) = OPEN_URL_HOOK.get() {
        return hook(url);
    }
    msnip_platform::write_text_clipboard(url)
}

/// Compact reactive snapshot pushed into NSH signals for the dual-layer toolbar.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarUiState {
    pub revision: u64,
    pub frame_gen: u64,
    pub selection_active: bool,
    pub is_dragging_new: bool,
    pub sel_x: i32,
    pub sel_y: i32,
    pub sel_w: i32,
    pub sel_h: i32,
    pub frame_w: f64,
    pub frame_h: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub active_tool: Option<ToolKind>,
    pub last_shape_tool: ToolKind,
    pub last_brush_tool: ToolKind,
    pub last_redact_tool: ToolKind,
    pub can_undo: bool,
    pub can_redo: bool,
    pub has_annotations: bool,
    pub next_step_number: usize,
    pub color_index: usize,
    pub custom_color: Option<Rgba>,
    pub eyedropper_active: bool,
    pub line_width: f64,
    pub text_capsule: bool,
    pub pending_text: String,
    pub caliper_enabled: bool,
    pub auto_snap_enabled: bool,
    pub magnifier_enabled: bool,
    pub corner_radius_pt: f64,
    pub backdrop_style: BackdropStyle,
    pub watermark_style: WatermarkStyle,
    pub color_format: ColorCopyFormat,
    pub cursor_hex: String,
    pub fps: f64,
}

impl Default for ToolbarUiState {
    fn default() -> Self {
        Self {
            revision: 0,
            frame_gen: 0,
            selection_active: false,
            is_dragging_new: false,
            sel_x: 0,
            sel_y: 0,
            sel_w: 0,
            sel_h: 0,
            frame_w: 1440.0,
            frame_h: 900.0,
            viewport_w: 1440.0,
            viewport_h: 900.0,
            active_tool: None,
            last_shape_tool: ToolKind::Rect,
            last_brush_tool: ToolKind::Pen,
            last_redact_tool: ToolKind::Mosaic,
            can_undo: false,
            can_redo: false,
            has_annotations: false,
            next_step_number: 1,
            color_index: 0,
            custom_color: None,
            eyedropper_active: false,
            line_width: 3.0,
            text_capsule: false,
            pending_text: String::from("标注文字"),
            caliper_enabled: false,
            auto_snap_enabled: true,
            magnifier_enabled: true,
            corner_radius_pt: 0.0,
            backdrop_style: BackdropStyle::None,
            watermark_style: WatermarkStyle::None,
            color_format: ColorCopyFormat::Hex,
            cursor_hex: String::from("#000000"),
            fps: 60.0,
        }
    }
}

/// Complete mutable capture & annotation session state.
pub struct CaptureSession {
    pub frame_gen: u64,
    pub revision: u64,
    /// Bumped on every mutation (including silent high-frequency ones) so
    /// sibling monitor overlays know to repaint shared selection/draft state.
    pub visual_seq: u64,
    pub desktop: Arc<DesktopCapture>,
    /// Desktop sampler at `sampler_scale` (max screen DPR) for interaction probes.
    pub sampler: DesktopSampler,
    pub sampler_scale: f64,
    pub selection: Option<Rect>,
    pub is_dragging_new: bool,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub doc: AnnotationDocument,
    pub draft: Option<Annotation>,
    pub selected_annotation: Option<usize>,
    pub active_tool: Option<ToolKind>,
    pub last_shape_tool: ToolKind,
    pub last_brush_tool: ToolKind,
    pub last_redact_tool: ToolKind,
    pub style: AnnotationStyle,
    pub color_index: usize,
    pub custom_color: Option<Rgba>,
    pub eyedropper_active: bool,
    pub pending_text: String,
    pub caliper_enabled: bool,
    pub auto_snap_enabled: bool,
    pub magnifier_enabled: bool,
    pub corner_radius_pt: f64,
    pub backdrop_style: BackdropStyle,
    pub watermark_style: WatermarkStyle,
    pub watermark_config: CaptureWatermarkConfig,
    pub color_format: ColorCopyFormat,
    pub frontmost_app_id: Option<String>,
    pub cursor_hex: String,
    pub fps: f64,
}

impl CaptureSession {
    fn new() -> Self {
        let desktop = Arc::new(DesktopCapture::from_frame(
            msnip_platform::synthetic_demo_frame(1440, 900),
        ));
        let sampler_scale = desktop.max_scale();
        let sampler = desktop.sampler(sampler_scale);
        let fw = desktop.logical_width;
        let fh = desktop.logical_height;
        let mut session = Self {
            frame_gen: 1,
            revision: 1,
            visual_seq: 1,
            desktop,
            sampler,
            sampler_scale,
            selection: None,
            is_dragging_new: false,
            viewport_w: fw,
            viewport_h: fh,
            doc: AnnotationDocument::new(),
            draft: None,
            selected_annotation: None,
            active_tool: None,
            last_shape_tool: ToolKind::Rect,
            last_brush_tool: ToolKind::Pen,
            last_redact_tool: ToolKind::Mosaic,
            style: AnnotationStyle::default(),
            color_index: 0,
            custom_color: None,
            eyedropper_active: false,
            pending_text: String::from("标注文字"),
            caliper_enabled: false,
            auto_snap_enabled: true,
            magnifier_enabled: true,
            corner_radius_pt: 0.0,
            backdrop_style: BackdropStyle::None,
            watermark_style: WatermarkStyle::None,
            watermark_config: CaptureWatermarkConfig::default(),
            color_format: ColorCopyFormat::Hex,
            frontmost_app_id: None,
            cursor_hex: String::from("#000000"),
            fps: 60.0,
        };
        session.apply_config(&msnip_platform::ConfigStore::global().snapshot());
        session
    }

    /// Applies persistent capture defaults from `AppConfig` to a fresh session.
    fn apply_config(&mut self, cfg: &AppConfig) {
        self.color_index = cfg.default_color_index.min(5);
        self.custom_color = None;
        self.style.color = ANNOTATION_PRESET_COLORS[self.color_index];
        let width = cfg.default_line_width.clamp(1.0, 18.0);
        self.style.line_width = width;
        self.style.mosaic_block_size = (6.0 + width * 1.4).clamp(6.0, 28.0);
        self.style.font_size = (12.0 + width * 2.0).clamp(12.0, 48.0);
        self.style.text_capsule = cfg.default_text_capsule;
        self.auto_snap_enabled = cfg.auto_snap_enabled;
        self.corner_radius_pt = cfg.capture_corner_radius_pt.clamp(0.0, 48.0);
        self.backdrop_style = cfg.backdrop_style;
        self.watermark_config = cfg.capture_watermark.clone();
        self.watermark_style = WatermarkStyle::None;
        self.color_format = cfg.color_copy_format;
    }

    pub fn effective_color(&self) -> Rgba {
        self.custom_color
            .unwrap_or_else(|| ANNOTATION_PRESET_COLORS[self.color_index.min(5)])
    }

    pub fn ui_snapshot(&self) -> ToolbarUiState {
        let sel = self.selection.unwrap_or(Rect::ZERO);
        ToolbarUiState {
            revision: self.revision,
            frame_gen: self.frame_gen,
            selection_active: self.selection.is_some(),
            is_dragging_new: self.is_dragging_new,
            sel_x: sel.x.round() as i32,
            sel_y: sel.y.round() as i32,
            sel_w: sel.width.round() as i32,
            sel_h: sel.height.round() as i32,
            frame_w: self.desktop.logical_width.max(1.0),
            frame_h: self.desktop.logical_height.max(1.0),
            viewport_w: self.viewport_w.max(1.0),
            viewport_h: self.viewport_h.max(1.0),
            active_tool: self.active_tool,
            last_shape_tool: self.last_shape_tool,
            last_brush_tool: self.last_brush_tool,
            last_redact_tool: self.last_redact_tool,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            has_annotations: !self.doc.is_empty(),
            next_step_number: self.doc.next_step_number(),
            color_index: self.color_index,
            custom_color: self.custom_color,
            eyedropper_active: self.eyedropper_active,
            line_width: self.style.line_width,
            text_capsule: self.style.text_capsule,
            pending_text: self.pending_text.clone(),
            caliper_enabled: self.caliper_enabled,
            auto_snap_enabled: self.auto_snap_enabled,
            magnifier_enabled: self.magnifier_enabled,
            corner_radius_pt: self.corner_radius_pt,
            backdrop_style: self.backdrop_style,
            watermark_style: self.watermark_style,
            color_format: self.color_format,
            cursor_hex: self.cursor_hex.clone(),
            fps: self.fps,
        }
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.visual_seq = self.visual_seq.wrapping_add(1);
    }

    pub fn remember_tool(&mut self, tool: Option<ToolKind>) {
        self.active_tool = tool;
        self.eyedropper_active = false;
        if let Some(t) = tool {
            match t {
                ToolKind::Rect | ToolKind::Ellipse | ToolKind::Spotlight => {
                    self.last_shape_tool = t;
                }
                ToolKind::Pen | ToolKind::Highlighter | ToolKind::Line => {
                    self.last_brush_tool = t;
                }
                ToolKind::Mosaic | ToolKind::GaussianBlur => {
                    self.last_redact_tool = t;
                }
                _ => {}
            }
        }
        self.bump();
    }
}

pub struct CaptureSessionStore {
    inner: RwLock<CaptureSession>,
    toolbar_hovered: AtomicBool,
}

impl CaptureSessionStore {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<CaptureSessionStore> = OnceLock::new();
        INSTANCE.get_or_init(|| Self {
            inner: RwLock::new(CaptureSession::new()),
            toolbar_hovered: AtomicBool::new(false),
        })
    }

    pub fn set_toolbar_hovered(&self, hovered: bool) {
        self.toolbar_hovered.store(hovered, Ordering::Relaxed);
    }

    /// Returns `true` if logical overlay coordinates `(x, y)` hit the floating toolbar
    /// or its secondary style subbar, so canvas pointer handlers must ignore the event.
    pub fn is_toolbar_hit(&self, logical_x: f64, logical_y: f64) -> bool {
        if self.toolbar_hovered.load(Ordering::Relaxed) {
            return true;
        }
        let state = self.ui_snapshot();
        let (main_r, sub_r) = crate::toolbar::toolbar_hit_rects(&state);
        let pt = Point::new(logical_x, logical_y);
        main_r.is_some_and(|r| r.contains_point(pt)) || sub_r.is_some_and(|r| r.contains_point(pt))
    }

    pub fn read<R>(&self, f: impl FnOnce(&CaptureSession) -> R) -> R {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    pub fn write<R>(&self, f: impl FnOnce(&mut CaptureSession) -> R) -> R {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut guard);
        guard.bump();
        r
    }

    /// Mutates without bumping toolbar revision (e.g., high-frequency drag/draft
    /// updates) but still advances `visual_seq` for sibling overlay repaints.
    pub fn write_silent<R>(&self, f: impl FnOnce(&mut CaptureSession) -> R) -> R {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut guard);
        guard.visual_seq = guard.visual_seq.wrapping_add(1);
        r
    }

    pub fn ui_snapshot(&self) -> ToolbarUiState {
        self.read(|s| s.ui_snapshot())
    }

    pub fn reset_with_frame(
        &self,
        frame: CapturedFrame,
        frontmost_app: Option<String>,
    ) -> ToolbarUiState {
        self.reset_with_desktop(DesktopCapture::from_frame(frame), frontmost_app)
    }

    /// Replaces the session with a new virtual-desktop capture. Selection and
    /// annotations use virtual-desktop logical coordinates.
    pub fn reset_with_desktop(
        &self,
        desktop: DesktopCapture,
        frontmost_app: Option<String>,
    ) -> ToolbarUiState {
        self.toolbar_hovered.store(false, Ordering::Relaxed);
        self.write(|s| {
            let desktop = Arc::new(desktop);
            let scale = desktop.max_scale();
            s.frame_gen = s.frame_gen.wrapping_add(1);
            s.visual_seq = s.visual_seq.wrapping_add(1);
            s.sampler_scale = scale;
            s.sampler = desktop.sampler(scale);
            s.viewport_w = desktop.logical_width;
            s.viewport_h = desktop.logical_height;
            s.desktop = desktop;
            s.selection = None;
            s.is_dragging_new = false;
            s.doc = AnnotationDocument::new();
            s.draft = None;
            s.selected_annotation = None;
            s.active_tool = None;
            s.eyedropper_active = false;
            s.frontmost_app_id = frontmost_app;
            let cfg = msnip_platform::ConfigStore::global().snapshot();
            s.apply_config(&cfg);
            s.ui_snapshot()
        })
    }

    pub fn export_scale_for_selection(&self, sel: Rect) -> f64 {
        self.read(|s| s.desktop.export_scale_for(sel))
    }

    /// Bakes `selection` (logical coords) and annotations into a real image.
    pub fn bake_selection_image(&self) -> Option<RgbaImage> {
        self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            let scale = s.desktop.export_scale_for(sel);
            let sampler = s.desktop.sampler(scale);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s
                .watermark_config
                .resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &sampler,
                selection: sel,
                image_scale: scale,
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            bake_export_image(&req)
        })
    }

    pub fn set_viewport_size(&self, w: f64, h: f64) -> bool {
        if w <= 1.0 || h <= 1.0 {
            return false;
        }
        self.write_silent(|s| {
            if (s.viewport_w - w).abs() > 0.5 || (s.viewport_h - h).abs() > 0.5 {
                s.viewport_w = w;
                s.viewport_h = h;
                true
            } else {
                false
            }
        })
    }

    pub fn select_tool(&self, tool: Option<ToolKind>) -> ToolbarUiState {
        self.write(|s| {
            s.remember_tool(tool);
            s.ui_snapshot()
        })
    }

    pub fn set_color_index(&self, idx: usize) -> ToolbarUiState {
        self.write(|s| {
            s.color_index = idx.min(5);
            s.custom_color = None;
            s.eyedropper_active = false;
            let c = s.effective_color();
            s.style.color = c;
            if let Some(sel) = s.selected_annotation {
                s.doc.modify_with_history(sel, |ann| ann.style.color = c);
            }
            s.ui_snapshot()
        })
    }

    pub fn set_custom_color(&self, color: Rgba) -> ToolbarUiState {
        self.write(|s| {
            s.custom_color = Some(color);
            s.eyedropper_active = false;
            s.style.color = color;
            if let Some(sel) = s.selected_annotation {
                s.doc
                    .modify_with_history(sel, |ann| ann.style.color = color);
            }
            s.ui_snapshot()
        })
    }

    pub fn set_stroke(&self, width: f64) -> ToolbarUiState {
        self.write(|s| {
            let w = width.clamp(1.0, 18.0);
            s.style.line_width = w;
            s.style.mosaic_block_size = (6.0 + w * 1.4).clamp(6.0, 28.0);
            s.style.font_size = (12.0 + w * 2.0).clamp(12.0, 48.0);
            if let Some(sel) = s.selected_annotation {
                s.doc.modify_with_history(sel, |ann| {
                    ann.style.line_width = w;
                    ann.style.mosaic_block_size = s.style.mosaic_block_size;
                });
            }
            s.ui_snapshot()
        })
    }

    pub fn toggle_text_capsule(&self) -> ToolbarUiState {
        self.write(|s| {
            s.style.text_capsule = !s.style.text_capsule;
            let cap = s.style.text_capsule;
            if let Some(sel) = s.selected_annotation {
                s.doc
                    .modify_with_history(sel, |ann| ann.style.text_capsule = cap);
            }
            s.ui_snapshot()
        })
    }

    pub fn cycle_corner_radius(&self) -> ToolbarUiState {
        self.write(|s| {
            s.corner_radius_pt = match s.corner_radius_pt.round() as i32 {
                0 => 8.0,
                8 => 16.0,
                16 => 24.0,
                _ => 0.0,
            };
            s.ui_snapshot()
        })
    }

    pub fn cycle_backdrop(&self) -> ToolbarUiState {
        self.write(|s| {
            s.backdrop_style = s.backdrop_style.next();
            s.ui_snapshot()
        })
    }

    pub fn cycle_watermark(&self) -> ToolbarUiState {
        self.write(|s| {
            s.watermark_style = match s.watermark_style {
                WatermarkStyle::None => WatermarkStyle::Corner,
                WatermarkStyle::Corner => WatermarkStyle::Tiled,
                WatermarkStyle::Tiled => WatermarkStyle::None,
            };
            s.ui_snapshot()
        })
    }

    pub fn undo(&self) -> ToolbarUiState {
        self.write(|s| {
            if s.doc.undo() {
                s.selected_annotation = None;
            }
            s.ui_snapshot()
        })
    }

    pub fn redo(&self) -> ToolbarUiState {
        self.write(|s| {
            if s.doc.redo() {
                s.selected_annotation = None;
            }
            s.ui_snapshot()
        })
    }

    pub fn clear_annotations(&self) -> ToolbarUiState {
        self.write(|s| {
            s.doc.clear_all();
            s.selected_annotation = None;
            s.ui_snapshot()
        })
    }

    pub fn delete_selected(&self) -> ToolbarUiState {
        self.write(|s| {
            if let Some(sel) = s.selected_annotation.take() {
                s.doc.remove(sel);
            }
            s.ui_snapshot()
        })
    }

    pub fn duplicate_selected(&self) -> ToolbarUiState {
        self.write(|s| {
            if let Some(sel) = s.selected_annotation {
                let clamp = s.selection;
                if let Some(next_idx) = s.doc.duplicate(sel, Point::new(16.0, 16.0), clamp) {
                    s.selected_annotation = Some(next_idx);
                }
            }
            s.ui_snapshot()
        })
    }

    /// Bakes current selection + all annotations + corner radius + watermark + backdrop
    /// and writes to the smart system clipboard (auto-projecting path in terminals).
    pub fn bake_and_copy(&self, force_include_path: bool) -> Result<String, String> {
        let (png_bytes, thumb_bytes, w, h, scale, frontmost) = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            let export_scale = s.desktop.export_scale_for(sel);
            let sampler = s.desktop.sampler(export_scale);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s
                .watermark_config
                .resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &sampler,
                selection: sel,
                image_scale: export_scale,
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            let baked = bake_export_image(&req).ok_or_else(|| "选区渲染失败".to_owned())?;
            let png =
                msnip_render::encode_png_bytes(&baked).ok_or_else(|| "PNG 编码失败".to_owned())?;
            let thumb = msnip_render::make_thumbnail(&baked, 212, 124);
            let thumb_png = msnip_render::encode_png_bytes(&thumb);
            Ok::<_, String>((
                png,
                thumb_png,
                baked.width,
                baked.height,
                baked.scale_factor,
                s.frontmost_app_id.clone(),
            ))
        })?;

        msnip_platform::CaptureHistoryRing::global().record_png(
            png_bytes.clone(),
            thumb_bytes,
            w,
            h,
            scale,
            false,
        );

        let payload = msnip_platform::write_image_smart(
            png_bytes,
            frontmost.as_deref(),
            msnip_platform::ConfigStore::global()
                .snapshot()
                .terminal_paste_adapt_enabled,
            force_include_path,
        )?;
        msnip_render::purge_text_caches();
        let mode_hint = match payload.mode {
            msnip_core::ClipboardProjectionMode::ImageOnly => "图像",
            msnip_core::ClipboardProjectionMode::ImageAndFileUrl => "图像 + 文件",
            msnip_core::ClipboardProjectionMode::TerminalImageAndPath => "图像 + 终端路径",
        };
        Ok(format!("已复制 {w}×{h} px ({mode_hint})"))
    }

    /// Bakes current selection into a floating Desktop Pin window and records into history.
    pub fn bake_and_pin(&self) -> Result<(usize, u64, String), String> {
        let selection_origin = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            (sel.x, sel.y)
        });
        let baked = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            let export_scale = s.desktop.export_scale_for(sel);
            let sampler = s.desktop.sampler(export_scale);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s
                .watermark_config
                .resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &sampler,
                selection: sel,
                image_scale: export_scale,
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            bake_export_image(&req).ok_or_else(|| "贴图渲染失败".to_owned())
        })?;

        let (w, h, scale) = (baked.width, baked.height, baked.scale_factor);
        if let Some(png) = msnip_render::encode_png_bytes(&baked) {
            let thumb = msnip_render::make_thumbnail(&baked, 212, 124);
            let thumb_png = msnip_render::encode_png_bytes(&thumb);
            msnip_platform::CaptureHistoryRing::global()
                .record_png(png, thumb_png, w, h, scale, false);
        }
        let glow = msnip_platform::ConfigStore::global()
            .snapshot()
            .pin_glow_strength;
        let pad = crate::pin_pool::PIN_GLOW_PADDING as f64;
        let (slot, rev) = crate::pin_pool::PinPoolStore::global().add_pin_at(
            baked,
            format!("贴图 {w}×{h}"),
            glow,
            Some((selection_origin.0 - pad, selection_origin.1 - pad)),
        );
        msnip_render::purge_text_caches();
        Ok((slot, rev, format!("已贴图 {w}×{h} px")))
    }

    /// Bakes and atomically saves the screenshot into `~/Pictures/MSnip/`.
    pub fn bake_and_quick_save(&self, format: CaptureExportFormat) -> Result<String, String> {
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        let (bytes, actual_fmt, w, h) = self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            let export_scale = s.desktop.export_scale_for(sel);
            let sampler = s.desktop.sampler(export_scale);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s
                .watermark_config
                .resolved_text(Some((ts.year, ts.month, ts.day)));
            let req = ExportRequest {
                sampler: &sampler,
                selection: sel,
                image_scale: export_scale,
                annotations: s.doc.objects(),
                corner_radius_pt: s.corner_radius_pt,
                backdrop_style: s.backdrop_style,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: s.watermark_style,
                watermark_text: &wm_text,
                watermark_opacity: s.watermark_config.opacity,
                watermark_size_scale: s.watermark_config.size_scale,
            };
            bake_and_encode(&req, format, cfg.export_at_1x).ok_or_else(|| "导出编码失败".to_owned())
        })?;

        let dir = msnip_platform::resolved_save_directory(&cfg);
        let path = msnip_platform::quick_save_image(
            &bytes,
            &dir,
            actual_fmt,
            w,
            h,
            &cfg.filename_template,
        )?;
        msnip_render::purge_text_caches();
        Ok(format!("已保存 {}", path.display()))
    }

    /// Crops the active selection into tightly-packed RGBA8 bytes for OCR / LaTeX /
    /// Redaction / Barcode recognition hooks.
    pub fn crop_selection_rgba(&self) -> Result<CaptureCropPayload, String> {
        self.read(|s| {
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            let scale = s.desktop.export_scale_for(sel);
            let sampler = s.desktop.sampler(scale);
            let req = ExportRequest {
                sampler: &sampler,
                selection: sel,
                image_scale: scale,
                annotations: s.doc.objects(),
                corner_radius_pt: 0.0,
                backdrop_style: BackdropStyle::None,
                backdrop_aspect_ratio: BackdropAspectRatio::Auto,
                watermark_style: WatermarkStyle::None,
                watermark_text: "",
                watermark_opacity: 0.0,
                watermark_size_scale: 1.0,
            };
            let baked = bake_export_image(&req).ok_or_else(|| "选区裁切失败".to_owned())?;
            let w = baked.width as u32;
            let h = baked.height as u32;
            let is_long = h > w.saturating_mul(3) || w > h.saturating_mul(3);
            Ok(CaptureCropPayload {
                rgba: Arc::from(baked.rgba),
                width: w,
                height: h,
                scale_factor: baked.scale_factor,
                selection: sel,
                screen_size_pt: Size::new(s.viewport_w.max(1.0), s.viewport_h.max(1.0)),
                is_long_image: is_long,
            })
        })
    }

    /// Maps normalized Vision bottom-left `SensitiveBoxMatch` rectangles onto
    /// the current selection and commits undoable redaction annotations atomically.
    pub fn apply_sensitive_redactions(
        &self,
        matches: &[SensitiveBoxMatch],
        style_pref: RedactionStylePreference,
    ) -> ToolbarUiState {
        self.write(|s| {
            if matches.is_empty() {
                return s.ui_snapshot();
            }
            let sel = s.selection.unwrap_or_else(|| s.desktop.bounds_logical());
            s.doc.begin_transaction();
            let mut changed = false;
            for m in matches {
                if m.rect.width <= 0.001 || m.rect.height <= 0.001 {
                    continue;
                }
                let nx = m.rect.min_x().clamp(0.0, 1.0);
                let ny = m.rect.min_y().clamp(0.0, 1.0);
                let nw = m.rect.width.clamp(0.0, 1.0 - nx);
                let nh = m.rect.height.clamp(0.0, 1.0 - ny);
                let canvas_rect = Rect::new(
                    sel.min_x() + nx * sel.width,
                    sel.min_y() + (1.0 - (ny + nh)) * sel.height,
                    nw * sel.width,
                    nh * sel.height,
                );
                let mut ann_style = s.style;
                let payload = match style_pref {
                    RedactionStylePreference::Mosaic => AnnotationPayload::Mosaic(canvas_rect),
                    RedactionStylePreference::Blur => AnnotationPayload::GaussianBlur(canvas_rect),
                    RedactionStylePreference::Solid | RedactionStylePreference::AutoFill => {
                        ann_style.color = Rgba(0x181B22FF);
                        ann_style.line_width = canvas_rect.height.max(6.0);
                        AnnotationPayload::Rect(canvas_rect)
                    }
                };
                s.doc
                    .append_without_history(Annotation::new(payload, ann_style));
                changed = true;
            }
            s.doc.commit_transaction(changed);
            s.ui_snapshot()
        })
    }

    pub fn invoke_ocr_hook(&self, crop: CaptureCropPayload) -> Result<OcrHookResult, String> {
        if let Some(hook) = OCR_HOOK.get() {
            return hook(crop);
        }
        Ok(OcrHookResult {
            observations: Vec::new(),
            barcodes: Vec::new(),
            sensitive_matches: Vec::new(),
            engine_label: "Offline".to_owned(),
        })
    }

    pub fn invoke_latex_hook(&self, crop: CaptureCropPayload) -> Result<LatexHookResult, String> {
        if let Some(hook) = LATEX_HOOK.get() {
            return hook(crop);
        }
        Ok(LatexHookResult {
            latex: String::new(),
            engine_label: "Offline".to_owned(),
        })
    }

    pub fn invoke_redact_hook(
        &self,
        crop: CaptureCropPayload,
    ) -> Result<Vec<SensitiveBoxMatch>, String> {
        if let Some(hook) = REDACT_HOOK.get() {
            return hook(crop);
        }
        Ok(Vec::new())
    }

    pub fn invoke_barcode_hook(
        &self,
        crop: CaptureCropPayload,
    ) -> Result<Vec<DetectedBarcode>, String> {
        if let Some(hook) = BARCODE_HOOK.get() {
            return hook(crop);
        }
        Ok(Vec::new())
    }

    pub fn invoke_longshot_hook(&self) -> Result<String, String> {
        let sel = self.read(|s| s.selection.unwrap_or_else(|| s.desktop.bounds_logical()));
        if let Some(hook) = LONGSHOT_HOOK.get() {
            return hook(sel);
        }
        Err("长截图功能尚未接入".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use msnip_core::ocr::SensitiveMatchKind;

    #[test]
    fn apply_config_populates_fresh_capture_defaults() {
        let mut session = CaptureSession::new();
        let mut cfg = AppConfig::default();
        cfg.default_color_index = 3;
        cfg.default_line_width = 7.0;
        cfg.default_text_capsule = true;
        cfg.auto_snap_enabled = false;
        cfg.capture_corner_radius_pt = 16.0;
        cfg.backdrop_style = BackdropStyle::OceanAurora;
        cfg.color_copy_format = ColorCopyFormat::Rgb;
        session.apply_config(&cfg);

        assert_eq!(session.color_index, 3);
        assert_eq!(session.style.color, ANNOTATION_PRESET_COLORS[3]);
        assert_eq!(session.style.line_width, 7.0);
        assert!(session.style.text_capsule);
        assert!(!session.auto_snap_enabled);
        assert_eq!(session.corner_radius_pt, 16.0);
        assert_eq!(session.backdrop_style, BackdropStyle::OceanAurora);
        assert_eq!(session.color_format, ColorCopyFormat::Rgb);
    }

    #[test]
    fn longshot_without_hook_reports_not_implemented() {
        let err = CaptureSessionStore::global()
            .invoke_longshot_hook()
            .expect_err("unwired longshot must not report success");
        assert!(err.contains("尚未接入"));
    }

    #[test]
    fn apply_sensitive_redactions_is_single_undoable_transaction() {
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
            toolbar_hovered: AtomicBool::new(false),
        };
        store.write(|s| {
            s.selection = Some(Rect::new(100.0, 100.0, 400.0, 200.0));
        });
        let matches = vec![
            SensitiveBoxMatch::new(
                SensitiveMatchKind::Email,
                Rect::new(0.1, 0.5, 0.4, 0.1),
                "a@b.com",
            ),
            SensitiveBoxMatch::new(
                SensitiveMatchKind::Phone,
                Rect::new(0.1, 0.2, 0.3, 0.1),
                "13800138000",
            ),
        ];
        let snap = store.apply_sensitive_redactions(&matches, RedactionStylePreference::Mosaic);
        assert!(snap.can_undo);
        assert!(snap.has_annotations);
        assert_eq!(store.read(|s| s.doc.objects().len()), 2);

        // Single undo reverts both redaction annotations at once
        let undone = store.undo();
        assert!(!undone.has_annotations);
        assert_eq!(store.read(|s| s.doc.objects().len()), 0);
    }

    fn solid_frame(width: usize, height: usize, scale: f64, rgb: [u8; 3]) -> CapturedFrame {
        let mut px = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        CapturedFrame {
            width,
            height,
            scale_factor: scale,
            rgba: Arc::from(px),
            source_label: "test".into(),
        }
    }

    #[test]
    fn mixed_dpi_session_exports_at_selection_screen_scale() {
        use msnip_platform::{ScreenCapture, ScreenGeometry};

        let desktop = DesktopCapture::from_screen_captures(vec![
            ScreenCapture {
                geometry: ScreenGeometry {
                    name: "DP-1".into(),
                    logical_x: 0.0,
                    logical_y: 0.0,
                    logical_width: 800.0,
                    logical_height: 600.0,
                    scale_factor: 2.0,
                },
                frame: solid_frame(1600, 1200, 2.0, [255, 0, 0]),
            },
            ScreenCapture {
                geometry: ScreenGeometry {
                    name: "DP-2".into(),
                    logical_x: 800.0,
                    logical_y: 0.0,
                    logical_width: 800.0,
                    logical_height: 600.0,
                    scale_factor: 1.0,
                },
                frame: solid_frame(800, 600, 1.0, [0, 0, 255]),
            },
        ]);
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
            toolbar_hovered: AtomicBool::new(false),
        };
        let snap = store.reset_with_desktop(desktop, None);
        assert_eq!((snap.frame_w, snap.frame_h), (1600.0, 600.0));
        assert_eq!(
            store.export_scale_for_selection(Rect::new(900.0, 0.0, 200.0, 100.0)),
            1.0
        );

        // Selection spanning 2x + 1x screens exports at 2x, sampling each screen
        // from its own native frame.
        store.write(|s| {
            s.selection = Some(Rect::new(400.0, 0.0, 800.0, 200.0));
        });
        let image = store.bake_selection_image().expect("mixed-dpi export");
        assert_eq!((image.width, image.height), (1600, 400));
        assert_eq!(image.scale_factor, 2.0);
        let left = (100 * image.width + 100) * 4;
        assert_eq!(&image.rgba[left..left + 3], &[255, 0, 0]);
        let right = (100 * image.width + 1500) * 4;
        assert_eq!(&image.rgba[right..right + 3], &[0, 0, 255]);

        // A selection contained in the 1x screen stays at 1x.
        store.write(|s| {
            s.selection = Some(Rect::new(900.0, 0.0, 200.0, 100.0));
        });
        let image = store.bake_selection_image().expect("1x export");
        assert_eq!((image.width, image.height), (200, 100));
        assert_eq!(image.scale_factor, 1.0);
    }
}
