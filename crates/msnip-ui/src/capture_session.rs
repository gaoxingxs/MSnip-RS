//! Shared thread-safe capture session state bridging the NSH UI toolbar and
//! the 120Hz `NativeComponent` (`msnip.surface`) with zero image copying.

use std::sync::{Arc, OnceLock, RwLock};

use msnip_core::config::RedactionStylePreference;
use msnip_core::ocr::{DetectedBarcode, OCRLineObservation, SensitiveBoxMatch};
use msnip_core::{
    ANNOTATION_PRESET_COLORS, Annotation, AnnotationDocument, AnnotationPayload, AnnotationStyle,
    AppConfig, BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    ColorCopyFormat, Point, Rect, RgbSampler, Rgba, Size, ToolKind, WatermarkStyle,
};
use msnip_platform::{CapturedFrame, DesktopCapture, DesktopSampler};
use msnip_render::{
    ExportRequest, NormalizedOrigin, RedactionMask, RedactionOptions, RedactionStyle, RgbaImage,
    apply_redaction_annotations, bake_export_image, build_redaction_annotations, encode_with_fallback,
};

/// Developer-only flag (`MSNIP_DEV_TOOLS=1`, `MSNIP_DEV=1`, or `--dev`/`--dev-tools`
/// CLI argument). Gates synthetic demo scenes so normal users never see them.
/// Effective application id (`MSNIP_APP_ID` override for isolated test runs).
pub fn effective_app_id() -> String {
    std::env::var("MSNIP_APP_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "io.github.gaoxingxs.msnip".to_owned())
}

pub fn developer_mode_enabled() -> bool {
    let truthy = |k: &str| {
        std::env::var(k)
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
    };
    if truthy("MSNIP_DEV_TOOLS") || truthy("MSNIP_DEV") {
        return true;
    }
    std::env::args().any(|a| matches!(a.as_str(), "--dev" | "--dev-tools"))
}

fn required_selection(s: &CaptureSession) -> Result<Rect, String> {
    match s.selection {
        Some(sel) if sel.width >= 2.0 && sel.height >= 2.0 => Ok(sel),
        _ => Err("请先框选截图区域（至少 2×2 pt）后再执行此操作".to_owned()),
    }
}

fn record_last_snip_rect(sel: Rect) {
    let _ = msnip_platform::ConfigStore::global().update(|c| {
        c.last_snip_rect = Some([sel.x, sel.y, sel.width, sel.height]);
    });
}

fn sel_from_read(store: &CaptureSessionStore) -> Rect {
    store
        .read(|s| s.selection)
        .unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0))
}

fn render_clean_selection(s: &CaptureSession) -> Result<RgbaImage, String> {
    let sel = required_selection(s)?;
    let scale = s.desktop.export_scale_for(sel);
    let sampler = s.desktop.sampler(scale);
    let req = ExportRequest {
        sampler: &sampler,
        selection: sel,
        image_scale: scale,
        annotations: &[],
        corner_radius_pt: 0.0,
        backdrop_style: BackdropStyle::None,
        backdrop_aspect_ratio: BackdropAspectRatio::Auto,
        watermark_style: WatermarkStyle::None,
        watermark_text: "",
        watermark_opacity: 0.0,
        watermark_size_scale: 1.0,
    };
    bake_export_image(&req).ok_or_else(|| "选区裁切失败".to_owned())
}

/// Shared block size derived from the configured line width (also used by the
/// OCR result panel so both redaction entry points look identical).
pub(crate) fn default_mosaic_block_size_pt(line_width_pt: f64) -> f64 {
    (6.0 + line_width_pt.clamp(1.0, 18.0) * 1.4).clamp(6.0, 28.0)
}

pub(crate) fn redaction_style_for(
    style_pref: RedactionStylePreference,
    mosaic_block_size_pt: f64,
    scale: f64,
) -> RedactionStyle {
    match style_pref {
        RedactionStylePreference::Mosaic => RedactionStyle::Mosaic {
            block_size: (mosaic_block_size_pt.max(4.0) * scale).round().max(4.0) as usize,
        },
        RedactionStylePreference::Blur => RedactionStyle::Blur {
            radius: (mosaic_block_size_pt.max(4.0) * 1.45 * scale).round().max(2.0) as usize,
        },
        RedactionStylePreference::Solid => RedactionStyle::Solid {
            color: Rgba(0x181B22FF),
        },
        RedactionStylePreference::AutoFill => RedactionStyle::AutoFill,
    }
}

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
    /// Content of the currently selected Text annotation (`Some` only when the
    /// selected annotation is a Text object); PinEdit subbar input binds to this.
    pub editing_text: Option<String>,
    pub text_font_size: f64,
    /// Incremented when PinEdit places/re-edits text via subbar input.
    pub text_focus_seq: u64,
    pub color_alpha: u8,
    pub inline_text_active: bool,
    pub inline_text_index: Option<usize>,
    pub inline_edit_id: Option<u64>,
    pub snap_window_only: bool,
    pub include_cursor: bool,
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
            editing_text: None,
            text_font_size: 18.0,
            text_focus_seq: 0,
            color_alpha: 255,
            inline_text_active: false,
            inline_text_index: None,
            inline_edit_id: None,
            snap_window_only: false,
            include_cursor: false,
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

impl ToolbarUiState {
    /// Whether the subbar is currently in text editing mode (Text tool active, or
    /// a Text annotation selected with no tool active).
    pub fn is_text_subbar(&self) -> bool {
        self.active_tool == Some(ToolKind::Text)
            || (self.active_tool.is_none() && self.editing_text.is_some())
    }

    pub fn has_subbar(&self) -> bool {
        self.active_tool.is_some() || self.editing_text.is_some()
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
    pub text_focus_seq: u64,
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
    pub alt_held: bool,
    pub snap_window_only: bool,
    pub include_cursor: bool,
    pub windows: std::sync::Arc<Vec<msnip_core::window_tree::WindowInfo>>,
    pub ocr_intent: bool,
    pub inline_text: Option<InlineTextEdit>,
    pub history_cursor: Option<usize>,
    pub live_desktop: Option<std::sync::Arc<DesktopCapture>>,
}

/// Active in-place canvas text editing session (one undo group per text run).
#[derive(Debug, Clone)]
pub struct InlineTextEdit {
    /// Monotonic edit-session id: used as `each` key so a new placement or
    /// switching to another text object always mounts a fresh GTK input.
    pub edit_id: u64,
    pub index: usize,
    pub origin: Point,
    pub font_size: f64,
    pub text_capsule: bool,
    pub color: Rgba,
    pub is_new: bool,
    pub initial_content: String,
}

static NEXT_INLINE_EDIT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_inline_edit_id() -> u64 {
    NEXT_INLINE_EDIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

type ColorDialogHook = Box<dyn Fn(Option<Rgba>) + Send + Sync>;

static COLOR_DIALOG_HOOK: OnceLock<ColorDialogHook> = OnceLock::new();
static COLOR_DIALOG_RESULTS: std::sync::Mutex<Vec<Rgba>> = std::sync::Mutex::new(Vec::new());

/// Registers the platform native Color + Alpha dialog (`gtk::ColorDialog` on Linux).
/// Stored in a process-global slot because `msnip-app` registers on GTK's main
/// thread while NSH `App` runs on the engine/UI thread.
pub fn register_color_dialog_hook(
    hook: impl Fn(Option<Rgba>) + Send + Sync + 'static,
) {
    let _ = COLOR_DIALOG_HOOK.set(Box::new(hook));
}

pub fn open_color_dialog(current: Option<Rgba>) {
    if let Some(f) = COLOR_DIALOG_HOOK.get() {
        f(current);
    }
}

pub fn push_color_dialog_result(c: Rgba) {
    if let Ok(mut g) = COLOR_DIALOG_RESULTS.lock() {
        g.push(c);
    }
}

pub fn drain_color_dialog_results() -> Vec<Rgba> {
    COLOR_DIALOG_RESULTS
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default()
}

type GlobalHotkeyApplyHook = Box<
    dyn Fn(
            bool,
            &std::collections::HashMap<String, String>,
            std::sync::Arc<dyn Fn(&str) + Send + Sync>,
        ) -> Result<String, String>
        + Send
        + Sync,
>;

static GLOBAL_HOTKEY_HOOK: OnceLock<GlobalHotkeyApplyHook> = OnceLock::new();

/// Registered by `msnip-app` (KGlobalAccel native backend on KDE; callers fall
/// back to NSH portal shortcuts when absent or returning `Err`). Stored globally
/// because NSH `App` runs on the engine thread rather than GTK's main thread.
pub fn register_global_hotkey_apply_hook(
    hook: impl Fn(
            bool,
            &std::collections::HashMap<String, String>,
            std::sync::Arc<dyn Fn(&str) + Send + Sync>,
        ) -> Result<String, String>
        + Send
        + Sync
        + 'static,
) {
    let _ = GLOBAL_HOTKEY_HOOK.set(Box::new(hook));
}

pub fn try_platform_global_hotkeys(
    enabled: bool,
    hotkeys: &std::collections::HashMap<String, String>,
    on_action: std::sync::Arc<dyn Fn(&str) + Send + Sync>,
) -> Option<Result<String, String>> {
    GLOBAL_HOTKEY_HOOK.get().map(|f| f(enabled, hotkeys, on_action))
}

static PENDING_HOTKEY_STATUS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn push_hotkey_status(msg: &str) {
    if let Ok(mut g) = PENDING_HOTKEY_STATUS.lock() {
        g.push(msg.to_owned());
    }
}

pub fn drain_hotkey_status() -> Vec<String> {
    PENDING_HOTKEY_STATUS
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default()
}

static PENDING_GLOBAL_HOTKEY_ACTION: OnceLock<
    std::sync::Mutex<std::collections::VecDeque<String>>,
> = OnceLock::new();

pub fn push_global_hotkey_action(action_key: &str) {
    let q = PENDING_GLOBAL_HOTKEY_ACTION.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::new()));
    if let Ok(mut g) = q.lock() {
        if g.len() < 32 {
            g.push_back(action_key.to_owned());
        }
    }
}

pub fn drain_global_hotkey_actions() -> Vec<String> {
    let q = PENDING_GLOBAL_HOTKEY_ACTION.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::new()));
    q.lock().map(|mut g| g.drain(..).collect()).unwrap_or_default()
}

impl CaptureSession {
    fn new() -> Self {
        Self::with_desktop(Self::idle_desktop())
    }

    fn idle_desktop() -> DesktopCapture {
        DesktopCapture::from_frame(CapturedFrame {
            width: 1,
            height: 1,
            scale_factor: 1.0,
            rgba: std::sync::Arc::from(vec![0u8; 4]),
            source_label: "MSnip Pin Idle".to_owned(),
        })
    }

    fn with_desktop(desktop: DesktopCapture) -> Self {
        let desktop = Arc::new(desktop);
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
            text_focus_seq: 0,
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
            alt_held: false,
            snap_window_only: false,
            include_cursor: false,
            windows: std::sync::Arc::new(Vec::new()),
            ocr_intent: false,
            inline_text: None,
            history_cursor: None,
            live_desktop: None,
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
        self.style.mosaic_block_size = default_mosaic_block_size_pt(cfg.default_line_width);
        // Font size is decoupled from stroke width (Snipaste: separate settings).
        self.style.font_size = cfg.default_font_size.clamp(10.0, 96.0);
        self.style.text_capsule = cfg.default_text_capsule;
        self.auto_snap_enabled = cfg.auto_snap_enabled;
        self.include_cursor = cfg.capture_include_cursor;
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

    pub fn selected_text_index(&self) -> Option<usize> {
        self.selected_annotation.filter(|&i| {
            self.doc
                .objects()
                .get(i)
                .is_some_and(|a| matches!(a.payload, AnnotationPayload::Text { .. }))
        })
    }

    pub fn ui_snapshot(&self) -> ToolbarUiState {
        let sel = self.selection.unwrap_or(Rect::ZERO);
        let selected_text = self
            .selected_text_index()
            .and_then(|i| self.doc.objects().get(i));
        let editing_text = selected_text.map(|a| match &a.payload {
            AnnotationPayload::Text { content, .. } => content.clone(),
            _ => unreachable!(),
        });
        let text_font_size = self
            .inline_text
            .as_ref()
            .map(|i| i.font_size)
            .or_else(|| selected_text.map(|a| a.style.font_size))
            .unwrap_or(self.style.font_size);
        let active_color = self.effective_color();
        let text_capsule = selected_text
            .map(|a| a.style.text_capsule)
            .unwrap_or(self.style.text_capsule);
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
            text_capsule,
            pending_text: self.pending_text.clone(),
            editing_text,
            text_font_size,
            text_focus_seq: self.text_focus_seq,
            color_alpha: active_color.a(),
            inline_text_active: self.inline_text.is_some(),
            inline_text_index: self.inline_text.as_ref().map(|i| i.index),
            inline_edit_id: self.inline_text.as_ref().map(|i| i.edit_id),
            snap_window_only: self.snap_window_only,
            include_cursor: self.include_cursor,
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
}

impl Default for CaptureSessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureSessionStore {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(CaptureSession::new()),
        }
    }

    /// Creates a store without allocating a full desktop demo frame (used by
    /// `PinEditStore`, which must not hold any image pixels while idle).
    pub fn new_idle() -> Self {
        Self {
            inner: RwLock::new(CaptureSession::with_desktop(CaptureSession::idle_desktop())),
        }
    }

    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<CaptureSessionStore> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    /// Initializes an independent session bound to a pinned image so the
    /// screenshot annotation tools and dual toolbar can annotate the pin
    /// directly. Selection covers the whole image; export modifiers that do
    /// not belong to pin annotations are reset to neutral defaults.
    pub fn reset_for_pin_edit(&self, image: &RgbaImage) -> ToolbarUiState {
        let scale = image.scale_factor.max(1.0);
        let frame = CapturedFrame {
            width: image.width,
            height: image.height,
            scale_factor: scale,
            rgba: std::sync::Arc::from(image.rgba.as_slice()),
            source_label: "MSnip Pin".to_owned(),
        };
        let desktop = DesktopCapture::from_frame(frame);
        let (lw, lh) = (desktop.logical_width, desktop.logical_height);
        self.reset_with_desktop(desktop, None);
        self.write(|s| {
            s.selection = Some(Rect::new(0.0, 0.0, lw, lh));
            s.active_tool = Some(ToolKind::Rect);
            s.corner_radius_pt = 0.0;
            s.backdrop_style = BackdropStyle::None;
            s.watermark_style = WatermarkStyle::None;
            s.caliper_enabled = false;
            s.auto_snap_enabled = false;
            s.magnifier_enabled = false;
            s.ui_snapshot()
        })
    }

    /// Returns `true` if virtual-desktop global logical coordinates `(x, y)` hit
    /// the floating toolbar (on its target screen) or its secondary style subbar,
    /// so canvas pointer handlers must ignore the event. Purely rectangle-based
    /// so hover state cannot leak across monitors or stick on subbar unmount.
    pub fn is_toolbar_hit(&self, logical_x: f64, logical_y: f64) -> bool {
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
            s.text_focus_seq = 0;
            s.inline_text = None;
            s.alt_held = false;
            s.history_cursor = None;
            s.live_desktop = None;
            s.ocr_intent = false;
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

    /// Releases the pinned image pixels and draft annotations after a pin edit
    /// session ends so the long-lived `PinEditStore` keeps zero idle image RAM.
    pub fn release_pin_edit(&self) {
        self.reset_with_desktop(CaptureSession::idle_desktop(), None);
    }

    /// Bakes the full pinned image plus current annotations/draft-free document
    /// into a new RGBA image at native pixel scale.
    pub fn bake_pin_edit_image(&self) -> Option<RgbaImage> {
        self.bake_selection_image()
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
        if self.read(|s| s.inline_text.is_some()) {
            self.finish_inline_text(true);
        }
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
            if let Some(inl) = s.inline_text.as_mut() {
                inl.color = c;
            }
            if let Some(sel) = s.selected_annotation {
                if s.inline_text.as_ref().is_some_and(|i| i.index == sel) {
                    s.doc.update_without_history(sel, |ann| ann.style.color = c);
                } else {
                    s.doc.modify_with_history(sel, |ann| ann.style.color = c);
                }
            }
            s.ui_snapshot()
        })
    }

    pub fn set_custom_color(&self, color: Rgba) -> ToolbarUiState {
        self.write(|s| {
            s.custom_color = Some(color);
            s.eyedropper_active = false;
            s.style.color = color;
            if let Some(inl) = s.inline_text.as_mut() {
                inl.color = color;
            }
            if let Some(sel) = s.selected_annotation {
                if s.inline_text.as_ref().is_some_and(|i| i.index == sel) {
                    s.doc.update_without_history(sel, |ann| ann.style.color = color);
                } else {
                    s.doc
                        .modify_with_history(sel, |ann| ann.style.color = color);
                }
            }
            s.ui_snapshot()
        })
    }

    pub fn set_stroke(&self, width: f64) -> ToolbarUiState {
        self.write(|s| {
            let w = width.clamp(1.0, 18.0);
            s.style.line_width = w;
            s.style.mosaic_block_size = (6.0 + w * 1.4).clamp(6.0, 28.0);
            if let Some(sel) = s.selected_annotation {
                let in_inline = s.inline_text.as_ref().is_some_and(|i| i.index == sel);
                let mbs = s.style.mosaic_block_size;
                if in_inline {
                    s.doc.update_without_history(sel, |ann| {
                        ann.style.line_width = w;
                        ann.style.mosaic_block_size = mbs;
                    });
                } else if !s.doc.objects().get(sel).is_some_and(|a| matches!(a.payload, AnnotationPayload::Text { .. })) {
                    s.doc.modify_with_history(sel, |ann| {
                        ann.style.line_width = w;
                        ann.style.mosaic_block_size = mbs;
                    });
                }
            }
            s.ui_snapshot()
        })
    }

    pub fn toggle_text_capsule(&self) -> ToolbarUiState {
        self.write(|s| {
            if let Some(idx) = s.selected_text_index() {
                let cap = !s
                    .doc
                    .objects()
                    .get(idx)
                    .map(|a| a.style.text_capsule)
                    .unwrap_or(s.style.text_capsule);
                s.style.text_capsule = cap;
                let in_inline = s.inline_text.as_ref().is_some_and(|i| i.index == idx);
                if in_inline {
                    s.doc.update_without_history(idx, |ann| {
                        ann.style.text_capsule = cap;
                        if let AnnotationPayload::Text {
                            content,
                            measured_size,
                            ..
                        } = &mut ann.payload
                        {
                            *measured_size =
                                msnip_render::measure_text(content, ann.style.font_size, cap);
                        }
                    });
                    if let Some(inl) = s.inline_text.as_mut() {
                        inl.text_capsule = cap;
                    }
                } else {
                    s.doc.modify_with_history(idx, |ann| {
                        ann.style.text_capsule = cap;
                        if let AnnotationPayload::Text {
                            content,
                            measured_size,
                            ..
                        } = &mut ann.payload
                        {
                            *measured_size =
                                msnip_render::measure_text(content, ann.style.font_size, cap);
                        }
                    });
                }
            } else {
                s.style.text_capsule = !s.style.text_capsule;
            }
            s.ui_snapshot()
        })
    }

    pub fn set_font_size(&self, size: f64) -> ToolbarUiState {
        self.write(|s| {
            let fs = size.clamp(10.0, 96.0);
            s.style.font_size = fs;
            if let Some(idx) = s.selected_text_index() {
                let (content, cap) = s
                    .doc
                    .objects()
                    .get(idx)
                    .and_then(|a| match &a.payload {
                        AnnotationPayload::Text { content, .. } => {
                            Some((content.clone(), a.style.text_capsule))
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                let sz = msnip_render::measure_text(&content, fs, cap);
                if s.inline_text.as_ref().is_some_and(|i| i.index == idx) {
                    s.doc.update_without_history(idx, |ann| {
                        ann.style.font_size = fs;
                        if let AnnotationPayload::Text { measured_size, .. } = &mut ann.payload {
                            *measured_size = sz;
                        }
                    });
                    if let Some(inl) = s.inline_text.as_mut() {
                        inl.font_size = fs;
                    }
                } else {
                    s.doc.modify_with_history(idx, |ann| {
                        ann.style.font_size = fs;
                        if let AnnotationPayload::Text { measured_size, .. } = &mut ann.payload {
                            *measured_size = sz;
                        }
                    });
                }
            }
            s.ui_snapshot()
        })
    }

    /// Places a new Text annotation at `origin`, selects it and requests input focus
    /// so the user can type immediately without touching toolbar buttons first.
    pub fn place_text_at(&self, origin: Point) -> ToolbarUiState {
        self.write(|s| {
            let content = if s.pending_text.trim().is_empty() {
                "标注文字".to_owned()
            } else {
                s.pending_text.clone()
            };
            let style = s.style;
            let measured_size =
                msnip_render::measure_text(&content, style.font_size, style.text_capsule);
            let ann = Annotation::new(
                AnnotationPayload::Text {
                    origin,
                    content,
                    measured_size,
                },
                style,
            );
            s.doc.append(ann);
            s.selected_annotation = Some(s.doc.len().saturating_sub(1));
            s.text_focus_seq = s.text_focus_seq.wrapping_add(1);
            s.ui_snapshot()
        })
    }

    /// Selects an existing Text annotation to edit; `focus_input` also focuses and
    /// selects the subbar input (double-click / explicit edit action).
    pub fn edit_text_annotation(&self, index: usize, focus_input: bool) -> ToolbarUiState {
        self.write(|s| {
            if index < s.doc.len()
                && let Some(ann) = s.doc.objects().get(index)
                && matches!(ann.payload, AnnotationPayload::Text { .. })
            {
                s.style.font_size = ann.style.font_size;
                s.style.text_capsule = ann.style.text_capsule;
                s.selected_annotation = Some(index);
                if focus_input {
                    s.text_focus_seq = s.text_focus_seq.wrapping_add(1);
                }
            }
            s.ui_snapshot()
        })
    }

    /// Live-updates either the selected Text annotation's content (and its measured
    /// bounds on the canvas) or the template text for the next placement.
    pub fn update_text_content(&self, value: &str) -> ToolbarUiState {
        self.write(|s| {
            s.pending_text = value.to_owned();
            if let Some(idx) = s.selected_text_index() {
                let (font_size, capsule) = s
                    .doc
                    .objects()
                    .get(idx)
                    .map(|a| (a.style.font_size, a.style.text_capsule))
                    .unwrap_or((s.style.font_size, s.style.text_capsule));
                let sz = msnip_render::measure_text(value, font_size, capsule);
                s.doc.modify_with_history(idx, |ann| {
                    if let AnnotationPayload::Text {
                        content,
                        measured_size,
                        ..
                    } = &mut ann.payload
                    {
                        *content = value.to_owned();
                        *measured_size = sz;
                    }
                });
            }
            s.ui_snapshot()
        })
    }

    // ------------------------------------------------------------------
    // In-place canvas text editing (Snipaste-style):
    // - Text object lives on canvas from frame 1; a native GTK TextView overlay
    //   handles typing/IME candidate positioning.
    // - Wrapped in one `begin_transaction` .. `commit_transaction` block so the
    //   whole segment undoes in ONE Ctrl+Z (`is_new` + empty cancels cleanly).
    // ------------------------------------------------------------------

    pub fn inline_text_snapshot(&self) -> Option<InlineTextEdit> {
        self.read(|s| s.inline_text.clone())
    }

    pub fn inline_text_content(&self) -> String {
        self.read(|s| {
            let Some(inl) = s.inline_text.as_ref() else {
                return String::new();
            };
            s.doc
                .objects()
                .get(inl.index)
                .and_then(|a| match &a.payload {
                    AnnotationPayload::Text { content, .. } => Some(content.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        })
    }

    pub fn begin_text_edit_at(&self, origin: Point, initial_content: &str) -> ToolbarUiState {
        if self.read(|s| s.inline_text.is_some()) {
            self.finish_inline_text(true);
        }
        self.write(|s| {
            s.doc.begin_transaction();
            let mut style = s.style;
            style.color = s.effective_color();
            let sz = msnip_render::measure_text(initial_content, style.font_size, style.text_capsule);
            let ann = Annotation::new(
                AnnotationPayload::Text {
                    origin,
                    content: initial_content.to_owned(),
                    measured_size: sz,
                },
                style,
            );
            let idx = s.doc.append_live_without_history(ann);
            s.selected_annotation = Some(idx);
            s.inline_text = Some(InlineTextEdit {
                edit_id: next_inline_edit_id(),
                index: idx,
                origin,
                font_size: style.font_size,
                text_capsule: style.text_capsule,
                color: style.color,
                is_new: true,
                initial_content: initial_content.to_owned(),
            });
            s.ui_snapshot()
        })
    }

    pub fn begin_text_edit_existing(&self, index: usize) -> ToolbarUiState {
        let info = self.read(|s| {
            s.doc.objects().get(index).and_then(|a| match &a.payload {
                AnnotationPayload::Text {
                    origin,
                    content,
                    measured_size: _,
                    ..
                } => Some((*origin, content.clone(), a.style.font_size, a.style.text_capsule, a.style.color)),
                _ => None,
            })
        });
        let Some((origin, content, font_size, text_capsule, color)) = info else {
            return self.ui_snapshot();
        };
        if self.read(|s| s.inline_text.is_some()) {
            self.finish_inline_text(true);
        }
        self.write(|s| {
            s.doc.begin_transaction();
            s.selected_annotation = Some(index);
            s.style.font_size = font_size;
            s.style.text_capsule = text_capsule;
            s.inline_text = Some(InlineTextEdit {
                edit_id: next_inline_edit_id(),
                index,
                origin,
                font_size,
                text_capsule,
                color,
                is_new: false,
                initial_content: content,
            });
            s.ui_snapshot()
        })
    }

    pub fn update_inline_text(&self, value: &str) {
        self.write_silent(|s| {
            let Some(inl) = s.inline_text.clone() else {
                return;
            };
            let sz = msnip_render::measure_text(value, inl.font_size, inl.text_capsule);
            s.doc.update_without_history(inl.index, |ann| {
                if let AnnotationPayload::Text {
                    content,
                    measured_size,
                    ..
                } = &mut ann.payload
                {
                    *content = value.to_owned();
                    *measured_size = sz;
                }
            });
        });
    }

    pub fn finish_inline_text(&self, commit: bool) -> ToolbarUiState {
        self.write(|s| {
            let Some(inl) = s.inline_text.take() else {
                return s.ui_snapshot();
            };
            let content = s
                .doc
                .objects()
                .get(inl.index)
                .and_then(|a| match &a.payload {
                    AnnotationPayload::Text { content, .. } => Some(content.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            if !commit || content.trim().is_empty() {
                s.doc.rollback_transaction();
                s.selected_annotation = if s.doc.objects().get(inl.index).is_some() {
                    Some(inl.index)
                } else {
                    None
                };
            } else {
                s.doc.commit_transaction(true);
                s.selected_annotation = if s.doc.objects().get(inl.index).is_some() {
                    Some(inl.index)
                } else {
                    None
                };
            }
            s.ui_snapshot()
        })
    }

    // ------------------------------------------------------------------
    // Keyboard micro-adjustment, color picking, Alt loupe, Tab snap scope.
    // ------------------------------------------------------------------

    pub fn arrow_nudge_selection(
        &self,
        dx: i32,
        dy: i32,
        mode: msnip_core::ArrowNudgeMode,
    ) -> ToolbarUiState {
        self.write(|s| {
            if let Some(sel) = s.selection {
                let bounds = s.desktop.bounds_logical();
                s.selection = Some(msnip_core::arrow_nudge_rect(sel, bounds, dx, dy, mode));
            }
            s.ui_snapshot()
        })
    }

    pub fn copy_color_value(&self, at: Option<Point>) -> Result<String, String> {
        let color_str = self.read(|s| {
            let pt = at
                .or_else(|| s.selection.map(|r| Point::new(r.mid_x(), r.mid_y())))
                .unwrap_or(Point::new(s.viewport_w * 0.5, s.viewport_h * 0.5));
            let cs = s.sampler_scale;
            let (r, g, b) = s
                .sampler
                .sample_rgb((pt.x * cs).round() as i32, (pt.y * cs).round() as i32);
            s.color_format.format(r, g, b)
        });
        msnip_platform::write_text_clipboard(color_str.clone())?;
        Ok(color_str)
    }

    pub fn toggle_snap_window_only(&self) -> ToolbarUiState {
        self.write(|s| {
            s.snap_window_only = !s.snap_window_only;
            s.ui_snapshot()
        })
    }

    pub fn set_alt_held(&self, held: bool) -> bool {
        self.read(|s| s.alt_held) != held && {
            self.write(|s| s.alt_held = held);
            true
        }
    }

    pub fn set_windows_list(&self, windows: Vec<msnip_core::window_tree::WindowInfo>) {
        self.write(|s| {
            s.windows = std::sync::Arc::new(windows);
        });
    }

    pub fn last_snip_rect(&self) -> Option<Rect> {
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        cfg.last_snip_rect
            .map(|r| Rect::new(r[0], r[1], r[2], r[3]))
    }

    /// Replaces the desktop backdrop (used when toggling mouse pointer capture
    /// mid-snipping so the frozen pixels include/exclude the pointer), preserving
    /// selection and annotations.
    pub fn replace_backdrop_desktop(&self, desktop: DesktopCapture) {
        self.write(|s| {
            let desktop = std::sync::Arc::new(desktop);
            let scale = desktop.max_scale();
            s.sampler_scale = scale;
            s.sampler = desktop.sampler(scale);
            s.viewport_w = desktop.logical_width;
            s.viewport_h = desktop.logical_height;
            s.desktop = desktop;
            s.live_desktop = None;
            s.history_cursor = None;
            s.frame_gen = s.frame_gen.wrapping_add(1);
        });
    }

    // ------------------------------------------------------------------
    // History playback (`,` older / `.` newer).
    // ------------------------------------------------------------------

    pub fn step_snip_history(&self, older: bool) -> Result<String, String> {
        let ring = msnip_platform::CaptureHistoryRing::global();
        let entries = ring.entries();
        if entries.is_empty() {
            return Err("暂无成功截图历史（先复制/保存/贴图一次）".to_owned());
        }
        let cur_idx = self.read(|s| s.history_cursor);

        if !older && cur_idx.is_none() {
            return Ok("已在当前实时画面".to_owned());
        }

        if !older {
            if let Some(i) = cur_idx {
                if i == 0 {
                    // Step forward past the newest record -> back to live screen.
                    self.write(|s| {
                        if let Some(orig) = s.live_desktop.take() {
                            let scale = orig.max_scale();
                            s.sampler = orig.sampler(scale);
                            s.sampler_scale = scale;
                            s.viewport_w = orig.logical_width;
                            s.viewport_h = orig.logical_height;
                            s.desktop = orig;
                        }
                        s.selection = None;
                        s.history_cursor = None;
                        s.frame_gen = s.frame_gen.wrapping_add(1);
                    });
                    return Ok("已返回实时桌面画面".to_owned());
                }
            }
        }

        let next_idx = match cur_idx {
            None => 0usize,
            Some(i) => {
                if older {
                    (i + 1).min(entries.len() - 1)
                } else {
                    i.saturating_sub(1)
                }
            }
        };

        let entry = &entries[next_idx];
        let png = ring
            .read_entry_png(entry)
            .ok_or_else(|| "读取历史截图文件失败".to_owned())?;
        let img = msnip_render::decode_png_rgba_bytes(&png)
            .ok_or_else(|| "解码历史截图 PNG 失败".to_owned())?;
        // Decoded PNG carries no DPI scale (`img.scale_factor` is always 1.0); use
        // the scale recorded in the history entry for logical sizing.
        let scale = entry.scale_factor.max(1.0);
        let frame = CapturedFrame {
            width: img.width,
            height: img.height,
            scale_factor: scale,
            rgba: std::sync::Arc::from(img.rgba.as_slice()),
            source_label: format!("历史截图 {}", entry.id),
        };
        let desktop = std::sync::Arc::new(DesktopCapture::from_frame(frame));
        let lw = desktop.logical_width;
        let lh = desktop.logical_height;
        self.write(|s| {
            if s.live_desktop.is_none() {
                s.live_desktop = Some(std::sync::Arc::clone(&s.desktop));
            }
            s.sampler = desktop.sampler(scale);
            s.sampler_scale = scale;
            s.viewport_w = lw;
            s.viewport_h = lh;
            s.desktop = desktop;
            s.selection = Some(Rect::new(0.0, 0.0, lw, lh));
            s.history_cursor = Some(next_idx);
            s.frame_gen = s.frame_gen.wrapping_add(1);
        });
        let pos = next_idx + 1;
        let total = entries.len();
        Ok(if older && next_idx + 1 == total && cur_idx == Some(next_idx) {
            format!("已到达最早的历史截图（第 {pos}/{total} 条）")
        } else {
            format!("历史回放 {pos}/{total}（, 更早 / . 更新 / . 到底回实时画面）")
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
            let sel = required_selection(s)?;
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
        record_last_snip_rect(sel_from_read(self));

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
        let (selection_origin, monitor_wh) = self.read(|s| -> Result<_, String> {
            let sel = required_selection(s)?;
            let (cx, cy) = (sel.mid_x(), sel.mid_y());
            let mon = s
                .desktop
                .screens
                .iter()
                .map(|sc| &sc.geometry)
                .find(|g| g.logical_rect().contains_point(Point::new(cx, cy)))
                .map(|g| (g.logical_width, g.logical_height))
                .unwrap_or((s.desktop.logical_width, s.desktop.logical_height));
            Ok(((sel.x, sel.y), mon))
        })?;
        let baked = self.read(|s| {
            let sel = required_selection(s)?;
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
        if let Ok(sel) = self.read(|s| required_selection(s)) {
            record_last_snip_rect(sel);
        }
        let pad = crate::pin_pool::PIN_GLOW_PADDING as f64;
        let initial_zoom = crate::pin_pool::pin_initial_fit_zoom(
            baked.width,
            baked.height,
            baked.scale_factor,
            monitor_wh.0,
            monitor_wh.1,
        );
        let (slot, rev) = crate::pin_pool::PinPoolStore::global().add_pin_at(
            baked,
            format!("贴图 {w}×{h}"),
            glow,
            Some((selection_origin.0 - pad, selection_origin.1 - pad)),
            initial_zoom,
        );
        msnip_render::purge_text_caches();
        Ok((slot, rev, format!("已贴图 {w}×{h} px")))
    }

    /// Bakes and atomically saves the screenshot into `~/Pictures/MSnip/`.
    pub fn bake_and_quick_save(&self, format: CaptureExportFormat) -> Result<String, String> {
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        let (bytes, actual_fmt, save_w, save_h, sel, baked) = self.read(|s| {
            let sel = required_selection(s)?;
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
            // Render once and encode from `baked` directly (no double bake).
            let baked = bake_export_image(&req).ok_or_else(|| "导出渲染失败".to_owned())?;
            let (encoded, actual_fmt) = encode_with_fallback(&baked, format, cfg.export_at_1x)
                .ok_or_else(|| "导出编码失败".to_owned())?;
            let downscaled = cfg.export_at_1x && baked.scale_factor > 1.05;
            let (save_w, save_h) = if downscaled {
                let sc = baked.scale_factor;
                (
                    ((baked.width as f64 / sc).round() as usize).max(1),
                    ((baked.height as f64 / sc).round() as usize).max(1),
                )
            } else {
                (baked.width, baked.height)
            };
            Ok::<_, String>((encoded, actual_fmt, save_w, save_h, sel, baked))
        })?;

        let dir = msnip_platform::resolved_save_directory(&cfg);
        let path = msnip_platform::quick_save_image(
            &bytes,
            &dir,
            actual_fmt,
            save_w,
            save_h,
            &cfg.filename_template,
        )?;
        // Quick-save in place still counts as a successful snip in Snipaste history.
        // Build history thumbnail & PNG from `baked` directly without a PNG roundtrip.
        let downscaled = cfg.export_at_1x && baked.scale_factor > 1.05;
        let png_hist = if actual_fmt == CaptureExportFormat::Png && !downscaled {
            bytes
        } else {
            msnip_render::encode_png_bytes(&baked).unwrap_or(bytes)
        };
        let thumb_png = msnip_render::make_thumbnail(&baked, 212, 124);
        let thumb_png = msnip_render::encode_png_bytes(&thumb_png);
        msnip_platform::CaptureHistoryRing::global().record_png(
            png_hist,
            thumb_png,
            baked.width,
            baked.height,
            baked.scale_factor,
            false,
        );
        record_last_snip_rect(sel);
        msnip_render::purge_text_caches();
        Ok(format!("已原地快存到 {}", path.display()))
    }

    /// Encodes current selection + annotations and writes it atomically to an
    /// explicit file path chosen via Save Dialog (or CLI `-o file.png`).
    pub fn bake_and_save_to_path(&self, path: &std::path::Path) -> Result<String, String> {
        let cfg = msnip_platform::ConfigStore::global().snapshot();
        let format = msnip_platform::save::export_format_for_path(path, cfg.export_image_format);
        let (bytes, w, h, sel, hist_scale) = self.read(|s| {
            let sel = required_selection(s)?;
            let export_scale = s.desktop.export_scale_for(sel);
            let sampler = s.desktop.sampler(export_scale);
            let ts = msnip_platform::local_timestamp_parts();
            let wm_text = s.watermark_config.resolved_text(Some((ts.year, ts.month, ts.day)));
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
            let baked = bake_export_image(&req).ok_or_else(|| "导出编码失败".to_owned())?;
            let (bytes, _fmt) = encode_with_fallback(&baked, format, cfg.export_at_1x)
                .ok_or_else(|| "导出编码失败".to_owned())?;
            let (w, h) = (baked.width, baked.height);
            // Match scale recorded in history to the actual pixels in `bytes`.
            let hist_scale = if cfg.export_at_1x && baked.scale_factor > 1.05 {
                1.0
            } else {
                baked.scale_factor
            };
            Ok::<_, String>((bytes, w, h, sel, hist_scale))
        })?;
        msnip_platform::save::write_file_atomic(path, &bytes)?;
        if let Some(img) = msnip_render::decode_image_bytes_rgba(&bytes) {
            let thumb = msnip_render::make_thumbnail(&img, 212, 124);
            let png_full = if format == CaptureExportFormat::Png {
                bytes.clone()
            } else {
                msnip_render::encode_png_bytes(&img).unwrap_or_else(|| bytes.clone())
            };
            let thumb_png = msnip_render::encode_png_bytes(&thumb);
            msnip_platform::CaptureHistoryRing::global().record_png(
                png_full, thumb_png, img.width, img.height, hist_scale, false,
            );
        }
        record_last_snip_rect(sel);
        msnip_render::purge_text_caches();
        Ok(format!("已保存到 {}（{w}×{h}）", path.display()))
    }

    /// Renders a clean (un-annotated, un-decorated) selection crop at native scale
    /// for OCR / AutoFill sampling / OCR panel source pixels.
    pub fn clean_selection_image(&self) -> Result<RgbaImage, String> {
        self.read(|s| render_clean_selection(s))
    }

    /// Returns both the clean `RgbaImage` (kept for redaction / preview source
    /// pixels) and the tightly packed `CaptureCropPayload` for vision hooks from
    /// a single render pass.
    pub fn selection_image_and_crop(&self) -> Result<(RgbaImage, CaptureCropPayload), String> {
        // Single read lock so the rendered pixels and selection metadata match.
        self.read(|s| {
            let sel = required_selection(s)?;
            let img = render_clean_selection(s)?;
            let w = img.width as u32;
            let h = img.height as u32;
            let is_long = h > w.saturating_mul(3) || w > h.saturating_mul(3);
            let crop = CaptureCropPayload {
                rgba: Arc::from(img.rgba.as_slice()),
                width: w,
                height: h,
                scale_factor: img.scale_factor.max(1.0),
                selection: sel,
                screen_size_pt: Size::new(s.viewport_w.max(1.0), s.viewport_h.max(1.0)),
                is_long_image: is_long,
            };
            Ok((img, crop))
        })
    }

    /// Crops the active selection into tightly-packed RGBA8 bytes for OCR / LaTeX /
    /// Redaction / Barcode recognition hooks. Requires an active selection.
    pub fn crop_selection_rgba(&self) -> Result<CaptureCropPayload, String> {
        self.selection_image_and_crop().map(|(_, crop)| crop)
    }

    /// Maps normalized Vision bottom-left `SensitiveBoxMatch` rectangles onto
    /// the current selection and commits undoable redaction annotations atomically.
    /// `AutoFill` samples each box's real surrounding pixels (never a hardcoded color)
    /// and solid masks use `make_filled_rect_annotation` so strokes never spill.
    pub fn apply_sensitive_redactions(
        &self,
        matches: &[SensitiveBoxMatch],
        style_pref: RedactionStylePreference,
    ) -> ToolbarUiState {
        if matches.is_empty() {
            return self.read(|s| s.ui_snapshot());
        }
        // Render and build masks/annotations outside the write lock; the write
        // lock is held only for committing the resulting annotations.
        let prepared: Result<(Rect, RgbaImage, f64), String> = self.read(|s| {
            let sel = required_selection(s)?;
            let clean = render_clean_selection(s)?;
            Ok((sel, clean, s.style.mosaic_block_size))
        });
        let Ok((sel, clean, mosaic_block_size)) = prepared else {
            return self.read(|s| s.ui_snapshot());
        };
        let scale = clean.scale_factor.max(1.0);
        let options = RedactionOptions {
            style: redaction_style_for(style_pref, mosaic_block_size, scale),
            padding_px: (2.0 * scale).max(1.0),
            corner_radius_px: (3.0 * scale).max(1.0),
        };
        let masks: Vec<RedactionMask> = matches
            .iter()
            .filter(|m| m.rect.width > 0.001 && m.rect.height > 0.001)
            .map(|m| RedactionMask::normalized(m.rect, NormalizedOrigin::BottomLeft))
            .collect();
        let anns = build_redaction_annotations(
            &masks,
            (clean.width, clean.height),
            Point::new(sel.x, sel.y),
            scale,
            options,
            Some(&clean),
        );
        self.write(|s| {
            // Skip stale results if the selection changed while rendering.
            if s.selection == Some(sel) {
                apply_redaction_annotations(&mut s.doc, anns);
            }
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
    fn stroke_width_never_changes_font_size() {
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
        };
        store.reset_with_desktop(
            DesktopCapture::from_frame(solid_frame(400, 300, 1.0, [50, 60, 70])),
            None,
        );
        store.write(|s| {
            s.selection = Some(Rect::new(10.0, 10.0, 200.0, 120.0));
            s.style.font_size = 23.0;
        });
        let snap = store.set_stroke(12.0);
        assert!((snap.line_width - 12.0).abs() < 1e-6);
        assert!((snap.text_font_size - 23.0).abs() < 1e-6, "line width must not resize font");
    }

    #[test]
    fn inline_text_segment_is_one_undo_unit_and_empty_cancels_cleanly() {
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
        };
        store.reset_with_desktop(
            DesktopCapture::from_frame(solid_frame(800, 600, 1.0, [40, 50, 60])),
            None,
        );
        store.write(|s| {
            s.selection = Some(Rect::new(10.0, 10.0, 600.0, 400.0));
        });
        // 1) New multi-line text committed via finish -> single undo removes whole segment.
        store.begin_text_edit_at(Point::new(50.0, 60.0), "");
        assert!(store.read(|s| s.inline_text.is_some()));
        store.update_inline_text("第一行\n第二行中文");
        assert_eq!(store.inline_text_content(), "第一行\n第二行中文");
        store.finish_inline_text(true);
        assert!(!store.read(|s| s.inline_text.is_some()));
        assert_eq!(store.read(|s| s.doc.len()), 1);
        assert!(store.read(|s| s.doc.can_undo()));
        assert!(store.undo().has_annotations == false);
        assert_eq!(store.read(|s| s.doc.len()), 0, "one undo removes the entire typed segment");
        assert!(store.redo().has_annotations);
        assert_eq!(store.read(|s| s.doc.len()), 1);

        // 2) Empty new text cancelled/committed -> no empty annotation left behind.
        store.begin_text_edit_at(Point::new(80.0, 80.0), "");
        store.finish_inline_text(true);
        assert_eq!(store.read(|s| s.doc.len()), 1);

        // 3) Re-editing existing text commits once and preserves original for undo.
        store.begin_text_edit_existing(0);
        store.update_inline_text("修改后的文本");
        store.finish_inline_text(true);
        store.undo();
        let content = store.read(|s| match &s.doc.objects()[0].payload {
            AnnotationPayload::Text { content, .. } => content.clone(),
            _ => String::new(),
        });
        assert_eq!(content, "第一行\n第二行中文");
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
        };
        store.reset_with_desktop(
            DesktopCapture::from_frame(solid_frame(1600, 900, 1.0, [60, 70, 80])),
            None,
        );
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

    #[test]
    fn autofill_redaction_samples_surrounding_background_not_hardcoded_dark() {
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
        };
        store.reset_with_desktop(
            DesktopCapture::from_frame(solid_frame(400, 200, 1.0, [244, 242, 238])),
            None,
        );
        store.write(|s| {
            s.selection = Some(Rect::new(0.0, 0.0, 400.0, 200.0));
        });
        let m = SensitiveBoxMatch::new(
            SensitiveMatchKind::Phone,
            // Vision bottom-left: y=0.45, height=0.1 -> center around image midline.
            Rect::new(0.3, 0.45, 0.4, 0.1),
            "13800138000",
        );
        let _ = store.apply_sensitive_redactions(&[m], RedactionStylePreference::AutoFill);
        let baked = store.bake_selection_image().expect("bake redacted image");
        let cx = baked.width / 2;
        let cy = baked.height / 2;
        let off = (cy * baked.width + cx) * 4;
        let (r, g, b) = (baked.rgba[off], baked.rgba[off + 1], baked.rgba[off + 2]);
        assert!(
            (r as i32 - 244).abs() <= 6 && (g as i32 - 242).abs() <= 6 && (b as i32 - 238).abs() <= 6,
            "AutoFill must sample light surrounding background, got rgb({r},{g},{b})"
        );
        assert_eq!(store.read(|s| s.doc.objects().len()), 1);
        assert!(!store.undo().has_annotations);
    }

    #[test]
    fn export_and_crop_without_selection_fail_without_touching_session() {
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
        };
        assert!(store.bake_and_quick_save(CaptureExportFormat::Png).is_err());
        assert!(store.bake_and_copy(false).is_err());
        assert!(store.bake_and_pin().is_err());
        assert!(store.crop_selection_rgba().is_err());
        assert!(store.clean_selection_image().is_err());
        assert!(store.read(|s| s.selection.is_none()));
        assert!(store.read(|s| s.doc.is_empty()));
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

    #[test]
    fn placed_text_annotation_can_be_reselected_and_edited_live() {
        let store = CaptureSessionStore {
            inner: RwLock::new(CaptureSession::new()),
        };
        store.write(|s| {
            s.selection = Some(Rect::new(40.0, 40.0, 600.0, 400.0));
        });
        store.select_tool(Some(ToolKind::Text));

        // Template input before placement does not target an annotation.
        let pre = store.update_text_content("首段文字");
        assert_eq!(pre.pending_text, "首段文字");
        assert!(pre.editing_text.is_none());

        // Placing text selects it and requests input focus/selection.
        let placed = store.place_text_at(Point::new(120.0, 130.0));
        assert_eq!(placed.editing_text.as_deref(), Some("首段文字"));
        assert!(placed.has_subbar() && placed.is_text_subbar());
        assert_eq!(placed.text_focus_seq, 1);
        let idx = store.read(|s| s.selected_text_index().unwrap());
        let w0 = store.read(|s| match s.doc.objects()[idx].payload {
            AnnotationPayload::Text { measured_size, .. } => measured_size.width,
            _ => 0.0,
        });

        // Typing in the input edits the existing annotation in place and re-measures.
        let edited = store.update_text_content("修改后的文字内容明显更长");
        assert_eq!(
            edited.editing_text.as_deref(),
            Some("修改后的文字内容明显更长")
        );
        let w1 = store.read(|s| match &s.doc.objects()[idx].payload {
            AnnotationPayload::Text {
                content,
                measured_size,
                ..
            } => {
                assert_eq!(content, "修改后的文字内容明显更长");
                measured_size.width
            }
            _ => 0.0,
        });
        assert!(w1 > w0 + 20.0);

        // Font size and capsule updates also recompute measured bounds.
        let fs_snap = store.set_font_size(32.0);
        assert!((fs_snap.text_font_size - 32.0).abs() < 1e-6);
        let expected_capsule_size =
            msnip_render::measure_text("修改后的文字内容明显更长", 32.0, true);
        let cap_snap = store.toggle_text_capsule();
        assert!(cap_snap.text_capsule);
        store.read(|s| match &s.doc.objects()[idx].payload {
            AnnotationPayload::Text { measured_size, .. } => {
                assert!((measured_size.width - expected_capsule_size.width).abs() < 0.5);
                assert!((measured_size.height - expected_capsule_size.height).abs() < 0.5);
            }
            _ => panic!("expected text payload"),
        });

        // Deselecting with no tool active hides the text subbar; undo reverts capsule toggle.
        store.write(|s| {
            s.selected_annotation = None;
            s.active_tool = None;
        });
        let deselected = store.ui_snapshot();
        assert!(deselected.editing_text.is_none());
        assert!(!deselected.has_subbar());
        store.undo();
        assert!(!store.read(|s| s.doc.objects()[idx].style.text_capsule));
    }
}
