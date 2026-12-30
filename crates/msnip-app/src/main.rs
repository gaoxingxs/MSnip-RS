//! MSnip-RS native desktop runner.
//!
//! Registers platform `NativeComponent` pixel surfaces (`"msnip.surface"`),
//! installs the Linux `.desktop` entry for XDG GlobalShortcuts portal, wires
//! native multi-MIME clipboard projection, and boots `msnip_ui::App`.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod capture_linux;
#[cfg(target_os = "linux")]
mod clipboard_linux;
#[cfg(target_os = "linux")]
mod layer_shell_linux;
#[cfg(target_os = "linux")]
mod pin_edit_linux;
#[cfg(target_os = "linux")]
mod pin_surface_linux;
#[cfg(target_os = "linux")]
mod surface_actions;
#[cfg(target_os = "linux")]
mod surface_draw;
#[cfg(target_os = "linux")]
mod surface_linux;
mod vision_hooks;

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(target_os = "linux")]
fn register_linux_components(components: &platform::Components) {
    components.register(
        "msnip.surface",
        std::rc::Rc::new(|ctx| Box::new(surface_linux::LinuxCaptureSurface::new(ctx))),
    );
    components.register(
        "msnip.pin",
        std::rc::Rc::new(|ctx| Box::new(pin_surface_linux::LinuxPinSurface::new(ctx))),
    );
    components.register(
        "msnip.thumb",
        std::rc::Rc::new(|ctx| Box::new(pin_surface_linux::LinuxThumbSurface::new(ctx))),
    );
}

#[cfg(target_os = "linux")]
fn ensure_layer_shell_preloaded() {
    // gtk4-layer-shell must be loaded before libwayland-client (it shadows
    // wayland-client symbols). Because GTK loads libwayland-client at startup
    // and we load gtk4-layer-shell dynamically via dlopen, gtk_layer_is_supported()
    // otherwise reports false ("linked after libwayland"). Re-exec ourselves once
    // with LD_PRELOAD so the dynamic loader puts it first, without making it a
    // hard link-time dependency (systems without the library keep working).
    if std::env::var_os("MSNIP_LAYER_SHELL_PRELOADED").is_some() {
        // The preload has already taken effect for this process; strip it from
        // the environment so child processes (vision worker, external tools)
        // don't inherit it.
        if let Ok(cur) = std::env::var("LD_PRELOAD") {
            let rest: Vec<&str> = cur
                .split(':')
                .filter(|p| !p.contains("gtk4-layer-shell"))
                .filter(|p| !p.is_empty())
                .collect();
            unsafe {
                if rest.is_empty() {
                    std::env::remove_var("LD_PRELOAD");
                } else {
                    std::env::set_var("LD_PRELOAD", rest.join(":"));
                }
            }
        }
        unsafe {
            std::env::remove_var("MSNIP_LAYER_SHELL_PRELOADED");
        }
        return;
    }
    if std::env::var("WAYLAND_DISPLAY").is_err() || std::env::var("WAYLAND_DISPLAY").map(|v| v.is_empty()).unwrap_or(true) {
        return;
    }
    if std::env::var("GDK_BACKEND").is_ok_and(|v| !v.contains("wayland")) {
        return;
    }
    let lib = [
        "/usr/lib/x86_64-linux-gnu/libgtk4-layer-shell.so.0",
        "/usr/lib/aarch64-linux-gnu/libgtk4-layer-shell.so.0",
        "/usr/lib64/libgtk4-layer-shell.so.0",
        "/usr/lib/libgtk4-layer-shell.so.0",
        "/usr/local/lib/libgtk4-layer-shell.so.0",
        "/lib/x86_64-linux-gnu/libgtk4-layer-shell.so.0",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).exists());
    let Some(lib) = lib else {
        return;
    };
    let preload = match std::env::var("LD_PRELOAD") {
        Ok(existing) if existing.contains("gtk4-layer-shell") => existing,
        Ok(existing) if !existing.is_empty() => format!("{lib}:{existing}"),
        _ => lib.to_owned(),
    };
    if let Ok(exe) = std::env::current_exe() {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .env("LD_PRELOAD", preload)
            .env("MSNIP_LAYER_SHELL_PRELOADED", "1")
            .exec();
        eprintln!("msnip: could not re-exec with gtk4-layer-shell preloaded: {err}");
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    // Isolated offline Vision subprocess (`--vision-worker`):
    // MUST run before env_logger / GTK / NSH / desktop-entry setup so it runs headlessly
    // with minimal RSS, zero display connections, zero temp files, and exits cleanly after 25s idle.
    if std::env::args().any(|a| a == "--vision-worker") {
        msnip_platform::vision_worker::run_vision_worker_stdio_and_exit();
    }

    #[cfg(target_os = "linux")]
    ensure_layer_shell_preloaded();

    env_logger::init();
    vision_hooks::register_vision_hooks();

    #[cfg(target_os = "linux")]
    {
        if let Err(err) = msnip_platform::ensure_linux_desktop_entry("io.github.gaoxingxs.msnip") {
            log::warn!("Could not write io.github.gaoxingxs.msnip.desktop entry: {err}");
        }
        capture_linux::register_linux_capture();
        clipboard_linux::register_linux_clipboard();

        let probe = layer_shell_linux::probe();
        msnip_ui::set_runtime_capabilities(msnip_ui::RuntimeCapabilities {
            layer_shell_loaded: probe.library_loaded,
            layer_shell_supported: probe.protocol_supported,
            surface_registered: true,
        });
        platform::set_components(register_linux_components);
    }

    #[cfg(not(target_os = "linux"))]
    {
        msnip_ui::set_runtime_capabilities(msnip_ui::RuntimeCapabilities {
            layer_shell_loaded: false,
            layer_shell_supported: false,
            surface_registered: false,
        });
    }

    let mut win_grant = nsh_core::access::WindowsGrant::default();
    win_grant.overlay = true;
    win_grant.levels = vec![
        nsh_core::desktop::WindowLevel::Normal,
        nsh_core::desktop::WindowLevel::Floating,
        nsh_core::desktop::WindowLevel::AboveDock,
        nsh_core::desktop::WindowLevel::DesktopIcon,
        nsh_core::desktop::WindowLevel::ScreenSaver,
    ];
    let mut capabilities = nsh_core::access::Capabilities::all();
    capabilities.windows = Some(win_grant);

    let mut app_opts = nsh_core::desktop::ApplicationOptions::default();
    app_opts.quit_mode = nsh_core::desktop::QuitMode::Explicit;

    let root = platform::Root::of::<msnip_ui::App>()
        .app_id("io.github.gaoxingxs.msnip")
        .capabilities(capabilities)
        .application(app_opts);

    platform::run_app(
        platform::AppSource::Rust(root),
        platform::AppOptions {
            title: "MSnip-RS".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: "io.github.gaoxingxs.msnip".to_owned(),
            size: (860, 620),
            ..Default::default()
        },
    )
}
