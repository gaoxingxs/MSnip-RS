//! Library target for `nsh` tooling: exposes MSnip's UI set and root component.
//!
//! The executable entry point stays in `src/main.rs`; `nsh build`/`nsh check`
//! describe the app through this library target (`nsh.json` `"rust"`).

pub use msnip_ui::*;

use nsh_core::prelude::*;

/// The app's UI set for NSH tooling (`App` itself is registered by `msnip-ui`'s
/// own `#[native_module]`, which the NSH runner also installs as a UI set).
#[native_module("msnip/app")]
fn native(_registry: &mut Registry) {}
