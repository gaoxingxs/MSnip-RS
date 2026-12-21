//! Persistent user preferences (`config.json`) with lenient per-field defaults.
//!
//! 1:1 cross-platform port of `AppConfig.swift`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::color_and_shortcuts::ColorCopyFormat;
use crate::export_models::{
    BackdropAspectRatio, BackdropStyle, CaptureExportFormat, CaptureWatermarkConfig,
    SaveFilenameTemplate,
};
use crate::i18n::InterfaceLanguage;
use crate::ocr::{
    LatexEngineKind, LatexWrapFormat, OCRAutoOpenPolicy, OCRDefaultPresentation, OCREngineKind,
};
use crate::pin_and_shelf::{
    CaptureHistoryLimitPolicy, QuickAccessDisplayMode, ToastDurationPolicy, TopShelfTriggerMode,
};
use crate::theme::{AppearanceMode, SurfaceStyle};

/// User preference for one-click sensitive-field redaction visual style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum RedactionStylePreference {
    #[default]
    Mosaic,
    Blur,
    Solid,
    AutoFill,
}

impl RedactionStylePreference {
    pub const ALL: [Self; 4] = [Self::Mosaic, Self::Blur, Self::Solid, Self::AutoFill];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Mosaic => "马赛克",
            Self::Blur => "毛玻璃",
            Self::Solid => "纯色遮挡",
            Self::AutoFill => "智能补底",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub appearance_mode: AppearanceMode,
    pub surface_style: SurfaceStyle,
    pub language: InterfaceLanguage,

    pub hotkeys_enabled: bool,
    pub custom_canvas_keys: HashMap<String, String>,

    pub auto_snap_enabled: bool,
    pub show_shortcut_tips: bool,
    pub default_color_index: usize,
    pub default_line_width: f64,
    pub default_text_capsule: bool,
    pub color_copy_format: ColorCopyFormat,

    pub export_image_format: CaptureExportFormat,
    pub export_at_1x: bool,
    pub terminal_paste_adapt_enabled: bool,
    pub filename_template: String,
    pub last_save_directory: Option<String>,

    pub capture_corner_radius_pt: f64,
    pub backdrop_style: BackdropStyle,
    pub backdrop_aspect_ratio: BackdropAspectRatio,
    pub capture_watermark: CaptureWatermarkConfig,

    pub pin_glow_strength: f64,
    pub top_shelf_trigger_mode: TopShelfTriggerMode,
    pub quick_access_mode: QuickAccessDisplayMode,
    pub toast_duration_seconds: f64,
    pub capture_history_limit: usize,

    pub ocr_engine_kind: OCREngineKind,
    pub ocr_default_presentation: OCRDefaultPresentation,
    pub ocr_auto_open_policy: OCRAutoOpenPolicy,
    pub latex_engine_kind: LatexEngineKind,
    pub latex_wrap_format: LatexWrapFormat,
    pub redaction_style: RedactionStylePreference,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            appearance_mode: AppearanceMode::Dark,
            surface_style: SurfaceStyle::Classic,
            language: InterfaceLanguage::System,

            hotkeys_enabled: true,
            custom_canvas_keys: HashMap::new(),

            auto_snap_enabled: true,
            show_shortcut_tips: true,
            default_color_index: 0,
            default_line_width: 3.0,
            default_text_capsule: false,
            color_copy_format: ColorCopyFormat::Hex,

            export_image_format: CaptureExportFormat::Png,
            export_at_1x: false,
            terminal_paste_adapt_enabled: true,
            filename_template: SaveFilenameTemplate::DEFAULT_TEMPLATE.to_owned(),
            last_save_directory: None,

            capture_corner_radius_pt: 0.0,
            backdrop_style: BackdropStyle::None,
            backdrop_aspect_ratio: BackdropAspectRatio::Auto,
            capture_watermark: CaptureWatermarkConfig::default(),

            pin_glow_strength: 0.45,
            top_shelf_trigger_mode: TopShelfTriggerMode::TopEdgeHover,
            quick_access_mode: QuickAccessDisplayMode::SaveAndCapture,
            toast_duration_seconds: ToastDurationPolicy::DEFAULT_SECONDS,
            capture_history_limit: CaptureHistoryLimitPolicy::DEFAULT_LIMIT,

            ocr_engine_kind: OCREngineKind::AppleVision,
            ocr_default_presentation: OCRDefaultPresentation::Auto,
            ocr_auto_open_policy: OCRAutoOpenPolicy::DEFAULT,
            latex_engine_kind: LatexEngineKind::AutoVisionLlm,
            latex_wrap_format: LatexWrapFormat::BlockDollar,
            redaction_style: RedactionStylePreference::Mosaic,
        }
    }
}

impl AppConfig {
    /// Clamps numeric fields to valid ranges after loading from disk or user edit.
    pub fn sanitized(mut self) -> Self {
        self.default_color_index = self.default_color_index.min(5);
        self.default_line_width = self.default_line_width.clamp(1.0, 18.0);
        self.capture_corner_radius_pt = self.capture_corner_radius_pt.clamp(0.0, 48.0);
        self.pin_glow_strength = self.pin_glow_strength.clamp(0.0, 1.0);
        self.toast_duration_seconds = ToastDurationPolicy::clamped(self.toast_duration_seconds);
        self.capture_history_limit = CaptureHistoryLimitPolicy::clamped(self.capture_history_limit);
        self.capture_watermark.opacity =
            CaptureWatermarkConfig::clamped_opacity(self.capture_watermark.opacity);
        self.capture_watermark.size_scale =
            CaptureWatermarkConfig::clamped_size_scale(self.capture_watermark.size_scale);
        if self.filename_template.trim().is_empty() {
            self.filename_template = SaveFilenameTemplate::DEFAULT_TEMPLATE.to_owned();
        }
        self.ocr_auto_open_policy = self.ocr_auto_open_policy.sanitized();
        self
    }
}
