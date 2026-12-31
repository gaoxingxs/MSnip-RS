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
        // Exclusive keyboard focus while the snip overlay is up: on KWin Wayland,
        // OVERLAY-layer OnDemand surfaces do not receive keyboard focus on click
        // (only activeWindow changes), which breaks Esc/arrows/C/Shift right after
        //框选区域. Exclusive guarantees the mapped overlay owns keyboard input;
        // a pointer press on any monitor's overlay focuses that monitor's surface.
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

const KEYBOARD_MODE_NONE: c_int = 0;

/// Configures a GtkWindow as a centered OVERLAY layer-shell surface (no anchors).
/// Capture overlays and pins also live on `LAYER_OVERLAY`, so modal dialogs that
/// must stay visible above them belong there as well.
fn configure_overlay_layer_window(
    win: &nsh_platform_linux::gtk4::Window,
    keyboard_mode: c_int,
    focusable: bool,
    namespace: &std::ffi::CStr,
) -> bool {
    use nsh_platform_linux::gtk4::prelude::*;
    let Some(api) = load_api() else {
        return false;
    };
    unsafe {
        if (api.is_supported)() == 0 {
            return false;
        }
        let ptr = nsh_platform_linux::gtk4::glib::translate::ToGlibPtr::<*mut _>::to_glib_none(win).0 as *mut c_void;
        if (api.is_layer_window)(ptr) == 0 {
            (api.init_for_window)(ptr);
        }
        if (api.is_layer_window)(ptr) == 0 {
            return false;
        }
        (api.set_layer)(ptr, LAYER_OVERLAY);
        (api.set_exclusive_zone)(ptr, 0);
        (api.set_anchor)(ptr, EDGE_LEFT, 0);
        (api.set_anchor)(ptr, EDGE_RIGHT, 0);
        (api.set_anchor)(ptr, EDGE_TOP, 0);
        (api.set_anchor)(ptr, EDGE_BOTTOM, 0);
        (api.set_keyboard_mode)(ptr, keyboard_mode);
        (api.set_namespace)(ptr, namespace.as_ptr());
        win.set_focusable(focusable);
        true
    }
}

/// Toast HUD: KeyboardMode::None so KWin never hands keyboard focus to it.
fn configure_toast_no_focus(win: &nsh_platform_linux::gtk4::Window) -> bool {
    configure_overlay_layer_window(win, KEYBOARD_MODE_NONE, false, c"msnip-toast")
}

/// Custom color + Alpha dialog window: sits on OVERLAY above capture surfaces
/// and pins, with KeyboardMode::ON_DEMAND so hex entry and sliders accept keys.
fn configure_color_dialog_above_overlay(win: &nsh_platform_linux::gtk4::Window) -> bool {
    configure_overlay_layer_window(win, KEYBOARD_MODE_ON_DEMAND, true, c"msnip-color-dialog")
}

#[repr(C)]
struct GSignalInvocationHint {
    signal_id: u32,
    detail: u32,
    run_type: u32,
}

unsafe extern "C" {
    fn g_signal_lookup(name: *const std::ffi::c_char, itype: usize) -> u32;
    fn g_type_class_ref(itype: usize) -> *mut std::ffi::c_void;
    fn g_type_class_unref(gclass: *mut std::ffi::c_void);
    fn g_signal_add_emission_hook(
        signal_id: u32,
        detail: u32,
        hook: unsafe extern "C" fn(*mut GSignalInvocationHint, u32, *const std::ffi::c_void, *mut std::ffi::c_void) -> i32,
        data: *mut std::ffi::c_void,
        data_destroy: *mut std::ffi::c_void,
    ) -> usize;
    fn g_type_check_instance_is_a(instance: *mut std::ffi::c_void, iface_type: usize) -> i32;
}

unsafe extern "C" fn toast_map_emission_hook(
    _ihint: *mut GSignalInvocationHint,
    n_params: u32,
    params: *const std::ffi::c_void,
    _data: *mut std::ffi::c_void,
) -> i32 {
    use nsh_platform_linux::gtk4::glib;
    use nsh_platform_linux::gtk4::prelude::*;
    if params.is_null() || n_params < 1 {
        return 1;
    }
    unsafe {
        // GValue layout (64-bit): g_type at +0, data[0] (v_pointer for objects) at +8.
        let instance_ptr = *((params as *const u8).add(8) as *const *mut std::ffi::c_void);
        if instance_ptr.is_null() {
            return 1;
        }
        let win_type: glib::types::Type = nsh_platform_linux::gtk4::Window::static_type();
        use glib::translate::IntoGlib;
        if g_type_check_instance_is_a(instance_ptr, win_type.into_glib()) == 0 {
            return 1;
        }
        let win: nsh_platform_linux::gtk4::Window =
            glib::translate::from_glib_none(instance_ptr.cast());
        let title = win.title();
        let is_toast = title.as_deref() == Some("MSnip Toast");
        if is_toast {
            let ok = configure_toast_no_focus(&win);
            log::debug!("Pre-map layer-shell overlay layer configured: {ok} ({title:?})");
            // Re-assert OVERLAY layer once the map transaction settles so KWin
            // stacks this surface above fullscreen overlays and pins.
            glib::idle_add_local_once(move || {
                if let Some(api) = load_api() {
                    (api.set_layer)(win.as_ptr() as *mut c_void, LAYER_OVERLAY);
                }
            });
        } else if title.as_deref() == Some("自定义颜色与 Alpha 透明度") {
            let ok = configure_color_dialog_above_overlay(&win);
            log::debug!("Color+Alpha dialog layer-shell overlay configured: {ok}");
            glib::idle_add_local_once(move || {
                if let Some(api) = load_api() {
                    (api.set_layer)(win.as_ptr() as *mut c_void, LAYER_OVERLAY);
                }
            });
        }
    }
    1 // Continue normal signal emission (let GTK/NSH map the window).
}

/// Installs a pre-map emission hook on GtkWindow so toast windows never steal
/// keyboard focus from the capture overlay or from the user's foreground app.
pub fn register_toast_no_keyboard_hook() {
    use nsh_platform_linux::gtk4::glib;
    use nsh_platform_linux::gtk4::prelude::*;
    use glib::translate::IntoGlib;
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let win_type: glib::types::Type = nsh_platform_linux::gtk4::Window::static_type();
        let wt = win_type.into_glib();
        // GtkWindow's signal table is only populated once its class is ref'd;
        // before any GtkWindow is instantiated `g_signal_lookup` would return 0.
        let gclass = g_type_class_ref(wt);
        let sig_id = if wt != 0 { g_signal_lookup(c"map".as_ptr(), wt) } else { 0 };
        if sig_id != 0 {
            g_signal_add_emission_hook(
                sig_id,
                0,
                toast_map_emission_hook,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            log::info!("Registered GtkWindow map emission hook for non-focus toast HUD (sig={sig_id})");
        } else {
            log::warn!("Failed to look up GtkWindow map signal for toast focus hook");
        }
        if !gclass.is_null() {
            g_type_class_unref(gclass);
        }
    });
}
