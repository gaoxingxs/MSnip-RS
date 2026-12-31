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
    /// Customizable global hotkeys keyed by `GlobalHotkeyAction::key_id()`.
    pub global_hotkeys: HashMap<String, String>,
    /// Snipaste key compatibility mode: W/A/S/D nudge pixels instead of acting
    /// as text/arrow/save/pen tool shortcuts.
    pub snipaste_key_compat: bool,

    pub auto_snap_enabled: bool,
    pub show_shortcut_tips: bool,
    pub default_color_index: usize,
    pub default_line_width: f64,
    pub default_font_size: f64,
    pub default_text_capsule: bool,
    pub color_copy_format: ColorCopyFormat,
    pub capture_include_cursor: bool,
    pub delay_seconds: f64,
    pub paste_file_paths_enabled: bool,

    pub export_image_format: CaptureExportFormat,
    pub export_at_1x: bool,
    pub terminal_paste_adapt_enabled: bool,
    pub filename_template: String,
    pub last_save_directory: Option<String>,
    /// Last successful snip rect in virtual-desktop logical coords `[x, y, w, h]`.
    pub last_snip_rect: Option<[f64; 4]>,
    pub pin_groups: Vec<String>,
    pub active_pin_group: String,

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
            global_hotkeys: crate::global_hotkeys::GlobalHotkeyAction::default_map(),
            snipaste_key_compat: false,

            auto_snap_enabled: true,
            show_shortcut_tips: true,
            default_color_index: 0,
            default_line_width: 3.0,
            default_font_size: 18.0,
            default_text_capsule: false,
            color_copy_format: ColorCopyFormat::Hex,
            capture_include_cursor: false,
            delay_seconds: 3.0,
            paste_file_paths_enabled: true,

            export_image_format: CaptureExportFormat::Png,
            export_at_1x: false,
            terminal_paste_adapt_enabled: true,
            filename_template: SaveFilenameTemplate::DEFAULT_TEMPLATE.to_owned(),
            last_save_directory: None,
            last_snip_rect: None,
            pin_groups: vec!["默认分组".to_owned()],
            active_pin_group: "默认分组".to_owned(),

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
            latex_engine_kind: LatexEngineKind::OfflineBasic,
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
        self.default_font_size = self.default_font_size.clamp(10.0, 96.0);
        self.delay_seconds = self.delay_seconds.clamp(0.0, 30.0);
        if self.pin_groups.is_empty() {
            self.pin_groups = vec!["默认分组".to_owned()];
        }
        self.pin_groups.dedup();
        if !self.pin_groups.contains(&self.active_pin_group) {
            self.active_pin_group = self.pin_groups[0].clone();
        }
        if let Some(r) = self.last_snip_rect {
            if r[2] < 1.0 || r[3] < 1.0 || !r.iter().all(|v| v.is_finite()) {
                self.last_snip_rect = None;
            }
        }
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

    /// Effective hotkey for an action. An explicit `""` in `global_hotkeys` means
    /// the user cleared that binding (unbound); a missing key uses the default.
    pub fn global_hotkey(&self, action: crate::global_hotkeys::GlobalHotkeyAction) -> String {
        match self.global_hotkeys.get(action.key_id()) {
            Some(s) if s.trim().is_empty() => String::new(),
            Some(s) => crate::global_hotkeys::normalize_hotkey(s)
                .unwrap_or_else(|| action.default_hotkey().to_owned()),
            None => action.default_hotkey().to_owned(),
        }
    }
}
