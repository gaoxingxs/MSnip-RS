//! Library target for `nsh` tooling: exposes MSnip's UI set and root component.
//!
//! The executable entry point stays in `src/main.rs`; `nsh build`/`nsh check`
//! describe the app through this library target (`nsh.json` `"rust"`).

pub use msnip_ui::*;

use nsh_core::prelude::*;

/// The app's UI set for NSH tooling.
#[native_module("msnip/app")]
fn native(registry: &mut Registry) {
    registry.register::<msnip_ui::App>();
}
