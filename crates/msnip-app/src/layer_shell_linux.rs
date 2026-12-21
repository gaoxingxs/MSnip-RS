//! Runtime-optional `libgtk4-layer-shell.so.0` FFI loader.
//!
//! Loading `gtk4-layer-shell` dynamically avoids any `gtk4-sys` crate version
//! conflict with `nsh-platform-linux` (which uses `gtk4 0.11`) AND keeps the
//! binary portable on Linux systems without `gtk4-layer-shell` installed.

#![cfg(target_os = "linux")]

use std::ffi::{CStr, c_int, c_void};
use std::sync::OnceLock;

type IsSupportedFn = unsafe extern "C" fn() -> c_int;
type InitForWindowFn = unsafe extern "C" fn(*mut c_void);
type SetLayerFn = unsafe extern "C" fn(*mut c_void, c_int);
type SetAnchorFn = unsafe extern "C" fn(*mut c_void, c_int, c_int);
type SetExclusiveZoneFn = unsafe extern "C" fn(*mut c_void, c_int);
type SetKeyboardModeFn = unsafe extern "C" fn(*mut c_void, c_int);

pub struct LayerShellApi {
    is_supported: IsSupportedFn,
    init_for_window: InitForWindowFn,
    set_layer: SetLayerFn,
    set_anchor: SetAnchorFn,
    set_exclusive_zone: SetExclusiveZoneFn,
    set_keyboard_mode: SetKeyboardModeFn,
}

unsafe impl Send for LayerShellApi {}
unsafe impl Sync for LayerShellApi {}

#[derive(Debug, Clone, Copy)]
pub struct LayerShellProbe {
    pub library_loaded: bool,
    pub protocol_supported: bool,
}

const LAYER_OVERLAY: c_int = 3;
const EDGE_LEFT: c_int = 0;
const EDGE_RIGHT: c_int = 1;
const EDGE_TOP: c_int = 2;
const EDGE_BOTTOM: c_int = 3;
const KEYBOARD_MODE_EXCLUSIVE: c_int = 1;

fn load_api() -> Option<&'static LayerShellApi> {
    static API: OnceLock<Option<LayerShellApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let names: &[&CStr] = &[
            c"libgtk4-layer-shell.so.0",
            c"libgtk4-layer-shell.so",
        ];
        let mut handle: *mut c_void = std::ptr::null_mut();
        for name in names {
            handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if !handle.is_null() {
                break;
            }
        }
        if handle.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let ptr = libc::dlsym(handle, concat!($name, "\0").as_ptr() as *const libc::c_char);
                if ptr.is_null() {
                    return None;
                }
                std::mem::transmute::<*mut c_void, $ty>(ptr)
            }};
        }
        Some(LayerShellApi {
            is_supported: sym!("gtk_layer_is_supported", IsSupportedFn),
            init_for_window: sym!("gtk_layer_init_for_window", InitForWindowFn),
            set_layer: sym!("gtk_layer_set_layer", SetLayerFn),
            set_anchor: sym!("gtk_layer_set_anchor", SetAnchorFn),
            set_exclusive_zone: sym!("gtk_layer_set_exclusive_zone", SetExclusiveZoneFn),
            set_keyboard_mode: sym!("gtk_layer_set_keyboard_mode", SetKeyboardModeFn),
        })
    })
    .as_ref()
}

pub fn probe() -> LayerShellProbe {
    match load_api() {
        Some(api) => {
            // Note: `gtk_layer_is_supported()` requires GDK to be initialized;
            // before GTK init we report library_loaded = true and infer Wayland protocol.
            let wayland = std::env::var("WAYLAND_DISPLAY").is_ok();
            let desktop = std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .to_uppercase();
            let likely_supported = wayland
                && (desktop.contains("KDE")
                    || desktop.contains("HYPRLAND")
                    || desktop.contains("SWAY")
                    || desktop.contains("COSMIC")
                    || desktop.contains("NIRI"));
            let _ = api.is_supported;
            LayerShellProbe {
                library_loaded: true,
                protocol_supported: likely_supported,
            }
        }
        None => LayerShellProbe {
            library_loaded: false,
            protocol_supported: false,
        },
    }
}

/// Returns true only when `libgtk4-layer-shell` is loaded AND its Wayland
/// `zwlr_layer_shell_v1` integration is actually active for this GTK display.
pub fn is_runtime_supported() -> bool {
    let Some(api) = load_api() else {
        return false;
    };
    unsafe { (api.is_supported)() != 0 }
}

/// Elevates an unrealized `gtk4::Window` into a fullscreen Wayland overlay
/// surface (`ZWLR_LAYER_SHELL_LAYER_OVERLAY`) covering all 4 screen edges.
#[allow(dead_code)]
pub fn try_configure_overlay_window(gtk_window_ptr: *mut c_void) -> bool {
    let Some(api) = load_api() else {
        return false;
    };
    unsafe {
        if (api.is_supported)() == 0 {
            return false;
        }
        (api.init_for_window)(gtk_window_ptr);
        (api.set_layer)(gtk_window_ptr, LAYER_OVERLAY);
        (api.set_exclusive_zone)(gtk_window_ptr, -1);
        (api.set_anchor)(gtk_window_ptr, EDGE_LEFT, 1);
        (api.set_anchor)(gtk_window_ptr, EDGE_RIGHT, 1);
        (api.set_anchor)(gtk_window_ptr, EDGE_TOP, 1);
        (api.set_anchor)(gtk_window_ptr, EDGE_BOTTOM, 1);
        (api.set_keyboard_mode)(gtk_window_ptr, KEYBOARD_MODE_EXCLUSIVE);
    }
    true
}
