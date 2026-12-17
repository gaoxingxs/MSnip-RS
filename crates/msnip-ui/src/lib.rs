//! Shared Pure-Rust NSH UI layer for MSnip-RS.

pub mod capture_session;
pub mod shaders;
pub mod theme_bridge;
pub mod toolbar;
pub mod workbench;

pub use capture_session::{CaptureSession, CaptureSessionStore, ToolbarUiState};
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
