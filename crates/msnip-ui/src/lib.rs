//! Shared Pure-Rust NSH UI layer for MSnip-RS.

pub mod capture_session;
pub mod commands_runner;
pub mod latex_panel;
pub mod ocr_panel;
pub mod pin_edit;
pub mod pin_pool;
pub mod settings;
pub mod settings_tabs;
pub mod shaders;
pub mod shelf;
pub mod theme_bridge;
pub mod toolbar;
pub mod ui;
pub mod workbench;

pub use capture_session::{
    CaptureCropPayload, CaptureSession, CaptureSessionStore, LatexHookResult, OcrHookResult,
    ToolbarUiState, developer_mode_enabled, effective_app_id, open_color_dialog, open_external_url,
    register_barcode_hook, register_color_dialog_hook, register_global_hotkey_apply_hook,
    register_latex_hook, register_longshot_hook, register_ocr_hook, register_open_url_hook,
    register_redact_hook,
};
pub use latex_panel::{LatexPanelState, latex_panel_window};
pub use ocr_panel::{
    OcrPanelState, OcrViewTab, SilentOcrToastState, decide_ocr_presentation, ocr_dual_pane_window,
    should_escalate_to_dual, silent_ocr_toast_window,
};
pub use pin_edit::PinEditStore;
pub use pin_pool::{PIN_POOL_SLOTS, PinItem, PinPoolStore, PinSlotEntry};
pub use settings::SettingsTab;
pub use theme_bridge::{
    CaptureFrameStore, RuntimeCapabilities, ThemeSignals, runtime_capabilities,
    set_runtime_capabilities,
};
pub use workbench::App;

use nsh_core::prelude::*;

/// Registers the root component for `nsh run` / `nsh package`.
#[native_module("msnip/native")]
fn native_exports(registry: &mut Registry) {
    registry.register::<App>();
}
