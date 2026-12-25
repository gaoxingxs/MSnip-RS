//! Runtime-optional `libgtk4-layer-shell.so.0` FFI loader.
//!
//! Loading `gtk4-layer-shell` dynamically avoids any `gtk4-sys` crate version
//! conflict with `nsh-platform-linux` (which uses `gtk4 0.11`) AND keeps the
//! binary portable on Linux systems without `gtk4-layer-shell` installed.

#![cfg(target_os = "linux")]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

type IsSupportedFn = unsafe extern "C" fn() -> c_int;
type IsLayerWindowFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type InitForWindowFn = unsafe extern "C" fn(*mut c_void);
type SetLayerFn = unsafe extern "C" fn(*mut c_void, c_int);
type SetAnchorFn = unsafe extern "C" fn(*mut c_void, c_int, c_int);
type SetExclusiveZoneFn = unsafe extern "C" fn(*mut c_void, c_int);
type SetKeyboardModeFn = unsafe extern "C" fn(*mut c_void, c_int);
type SetMonitorFn = unsafe extern "C" fn(*mut c_void, *mut c_void);
type SetMarginFn = unsafe extern "C" fn(*mut c_void, c_int, c_int);
type SetNamespaceFn = unsafe extern "C" fn(*mut c_void, *const c_char);

pub struct LayerShellApi {
    is_supported: IsSupportedFn,
    is_layer_window: IsLayerWindowFn,
    init_for_window: InitForWindowFn,
    set_layer: SetLayerFn,
    set_anchor: SetAnchorFn,
    set_exclusive_zone: SetExclusiveZoneFn,
    set_keyboard_mode: SetKeyboardModeFn,
    set_monitor: Option<SetMonitorFn>,
    set_margin: SetMarginFn,
    set_namespace: SetNamespaceFn,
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
const KEYBOARD_MODE_ON_DEMAND: c_int = 2;

fn load_api() -> Option<&'static LayerShellApi> {
    static API: OnceLock<Option<LayerShellApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let names: &[&CStr] = &[c"libgtk4-layer-shell.so.0", c"libgtk4-layer-shell.so"];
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
        let set_monitor_ptr = libc::dlsym(
            handle,
            c"gtk_layer_set_monitor".as_ptr() as *const libc::c_char,
        );
        let set_monitor = if set_monitor_ptr.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut c_void, SetMonitorFn>(
                set_monitor_ptr,
            ))
        };
        Some(LayerShellApi {
            is_supported: sym!("gtk_layer_is_supported", IsSupportedFn),
            is_layer_window: sym!("gtk_layer_is_layer_window", IsLayerWindowFn),
            init_for_window: sym!("gtk_layer_init_for_window", InitForWindowFn),
            set_layer: sym!("gtk_layer_set_layer", SetLayerFn),
            set_anchor: sym!("gtk_layer_set_anchor", SetAnchorFn),
            set_exclusive_zone: sym!("gtk_layer_set_exclusive_zone", SetExclusiveZoneFn),
            set_keyboard_mode: sym!("gtk_layer_set_keyboard_mode", SetKeyboardModeFn),
            set_monitor,
            set_margin: sym!("gtk_layer_set_margin", SetMarginFn),
            set_namespace: sym!("gtk_layer_set_namespace", SetNamespaceFn),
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
/// When `monitor_ptr` is given (`GdkMonitor*`), the surface is bound to that
/// display so one surface per monitor can coexist.
#[allow(dead_code)]
pub fn try_configure_overlay_window(gtk_window_ptr: *mut c_void) -> bool {
    try_configure_overlay_window_with_monitor(gtk_window_ptr, None)
}

pub fn try_configure_overlay_window_with_monitor(
    gtk_window_ptr: *mut c_void,
    monitor_ptr: Option<*mut c_void>,
) -> bool {
    let Some(api) = load_api() else {
        return false;
    };
    unsafe {
        if (api.is_supported)() == 0 {
            return false;
        }
        // Idempotent: a second init on the same GtkWindow frees the old
        // GtkLayerSurface via g_object_set_data_full without disconnecting its
        // notify::default-width/height handlers, leaving dangling user_data.
        if (api.is_layer_window)(gtk_window_ptr) == 0 {
            (api.init_for_window)(gtk_window_ptr);
        }
        if let (Some(m), Some(monitor)) = (api.set_monitor, monitor_ptr) {
            m(gtk_window_ptr, monitor);
        }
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

/// Configures an unrealized pin `gtk4::Window` as a movable layer-shell Wayland
/// surface (`ZWLR_LAYER_SHELL_LAYER_OVERLAY`) anchored at the monitor's top-left
/// with explicit margins. This is what keeps desktop pins above normal windows
/// on KDE Wayland, where NSH's `WindowLevel::Floating` is not implemented.
pub fn try_configure_pin_window(
    gtk_window_ptr: *mut c_void,
    monitor_ptr: Option<*mut c_void>,
    margin_left: c_int,
    margin_top: c_int,
) -> bool {
    let Some(api) = load_api() else {
        return false;
    };
    unsafe {
        if (api.is_supported)() == 0 {
            return false;
        }
        if (api.is_layer_window)(gtk_window_ptr) == 0 {
            (api.init_for_window)(gtk_window_ptr);
        }
        if let (Some(m), Some(monitor)) = (api.set_monitor, monitor_ptr) {
            m(gtk_window_ptr, monitor);
        }
        (api.set_namespace)(gtk_window_ptr, c"msnip-pin".as_ptr());
        // OVERLAY matches the original floating panel behavior: pins stay
        // above every normal application window even when unfocused.
        (api.set_layer)(gtk_window_ptr, LAYER_OVERLAY);
        (api.set_exclusive_zone)(gtk_window_ptr, 0);
        (api.set_anchor)(gtk_window_ptr, EDGE_LEFT, 1);
        (api.set_anchor)(gtk_window_ptr, EDGE_TOP, 1);
        (api.set_margin)(gtk_window_ptr, EDGE_LEFT, margin_left.max(0));
        (api.set_margin)(gtk_window_ptr, EDGE_TOP, margin_top.max(0));
        // On-demand keyboard focus: clicking the pin lets R/H/Esc/scroll work,
        // while moving the pointer away never steals keys from the active app.
        (api.set_keyboard_mode)(gtk_window_ptr, KEYBOARD_MODE_ON_DEMAND);
    }
    true
}

/// Moves a layer-shell pin surface to a new margin position on its output.
pub fn pin_set_margin(gtk_window_ptr: *mut c_void, margin_left: c_int, margin_top: c_int) -> bool {
    let Some(api) = load_api() else {
        return false;
    };
    unsafe {
        (api.set_margin)(gtk_window_ptr, EDGE_LEFT, margin_left.max(0));
        (api.set_margin)(gtk_window_ptr, EDGE_TOP, margin_top.max(0));
    }
    true
}
