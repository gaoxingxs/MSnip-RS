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
mod data_control_clip;
#[cfg(target_os = "linux")]
mod kglobalaccel_linux;
#[cfg(target_os = "linux")]
mod kwin_windows_linux;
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

#[cfg(target_os = "linux")]
fn open_native_color_dialog_main(initial: Option<msnip_core::Rgba>) {
    use nsh_platform_linux::gtk4::{self as gtk, gdk, glib, prelude::*};
    use std::cell::Cell;
    use std::rc::Rc;

    let base = initial.unwrap_or(msnip_core::Rgba::new(255, 59, 48, 255));
    let win = gtk::Window::new();
    win.set_title(Some("自定义颜色与 Alpha 透明度"));
    win.set_default_size(460, 430);
    win.set_resizable(false);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(16);
    root.set_margin_end(16);
    win.set_child(Some(&root));

    let title = gtk::Label::new(Some("自定义颜色与 Alpha 透明度"));
    title.set_xalign(0.0);
    title.add_css_class("heading");
    root.append(&title);

    let syncing = Rc::new(Cell::new(false));
    let r_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 255.0, 1.0);
    let g_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 255.0, 1.0);
    let b_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 255.0, 1.0);
    let a_scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
    r_scale.set_value(base.r() as f64);
    g_scale.set_value(base.g() as f64);
    b_scale.set_value(base.b() as f64);
    a_scale.set_value((base.a() as f64 / 255.0 * 100.0).round());

    let hex_entry = gtk::Entry::new();
    hex_entry.set_text(&format!("#{:02X}{:02X}{:02X}", base.r(), base.g(), base.b()));
    hex_entry.set_hexpand(true);

    // 1) Preset swatch buttons (colored via GTK CSS so each swatch is visually recognizable)
    if let Some(dpy) = gdk::Display::default() {
        let css = r#"
            button.msnip-sw0 { background-color: #FF3B30; color: #ffffff; }
            button.msnip-sw1 { background-color: #FF9500; color: #ffffff; }
            button.msnip-sw2 { background-color: #FFCC00; color: #222222; }
            button.msnip-sw3 { background-color: #34C759; color: #ffffff; }
            button.msnip-sw4 { background-color: #007AFF; color: #ffffff; }
            button.msnip-sw5 { background-color: #FFFFFF; color: #222222; border-color: #bbbbbb; }
        "#;
        let provider = gtk::CssProvider::new();
        provider.load_from_string(css);
        gtk::style_context_add_provider_for_display(&dpy, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let swatches = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let presets = [
        ("#FF3B30", 255, 59, 48),
        ("#FF9500", 255, 149, 0),
        ("#FFCC00", 255, 204, 0),
        ("#34C759", 52, 199, 89),
        ("#007AFF", 0, 122, 255),
        ("#FFFFFF", 255, 255, 255),
    ];
    for (pi, (label, r, g, b)) in presets.into_iter().enumerate() {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class(&format!("msnip-sw{pi}"));
        btn.set_hexpand(true);
        let (rs, gs, bs, hex, flag) = (
            r_scale.clone(),
            g_scale.clone(),
            b_scale.clone(),
            hex_entry.clone(),
            Rc::clone(&syncing),
        );
        btn.connect_clicked(move |_| {
            flag.set(true);
            rs.set_value(r as f64);
            gs.set_value(g as f64);
            bs.set_value(b as f64);
            hex.set_text(&format!("#{:02X}{:02X}{:02X}", r, g, b));
            flag.set(false);
        });
        swatches.append(&btn);
    }
    root.append(&swatches);

    // 2) Hex input row
    let hex_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let hl = gtk::Label::new(Some("色值 (HEX)"));
    hl.set_width_chars(17);
    hl.set_xalign(0.0);
    hex_row.append(&hl);
    hex_row.append(&hex_entry);
    root.append(&hex_row);

    // 3) R/G/B + Alpha sliders
    for (s, lbl) in [
        (&r_scale, "红色 R"),
        (&g_scale, "绿色 G"),
        (&b_scale, "蓝色 B"),
        (&a_scale, "Alpha 不透明度 (%)"),
    ] {
        s.set_draw_value(true);
        s.set_value_pos(gtk::PositionType::Right);
        s.set_hexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let l = gtk::Label::new(Some(lbl));
        l.set_xalign(0.0);
        l.set_width_chars(17);
        row.append(&l);
        row.append(s);
        root.append(&row);
    }

    // Sliders -> Hex sync
    for s in [&r_scale, &g_scale, &b_scale] {
        let (rs, gs, bs, hex, flag) = (
            r_scale.clone(),
            g_scale.clone(),
            b_scale.clone(),
            hex_entry.clone(),
            Rc::clone(&syncing),
        );
        s.connect_value_changed(move |_| {
            if flag.get() {
                return;
            }
            flag.set(true);
            hex.set_text(&format!(
                "#{:02X}{:02X}{:02X}",
                rs.value().round() as u8,
                gs.value().round() as u8,
                bs.value().round() as u8
            ));
            flag.set(false);
        });
    }
    // Hex -> Sliders sync
    {
        let (rs, gs, bs, flag) = (
            r_scale.clone(),
            g_scale.clone(),
            b_scale.clone(),
            Rc::clone(&syncing),
        );
        hex_entry.connect_changed(move |entry| {
            if flag.get() {
                return;
            }
            let txt = entry.text();
            let h = txt.trim().trim_start_matches('#');
            if h.len() != 6 {
                return;
            }
            if let Ok(v) = u32::from_str_radix(h, 16) {
                flag.set(true);
                rs.set_value(((v >> 16) & 0xff) as f64);
                gs.set_value(((v >> 8) & 0xff) as f64);
                bs.set_value((v & 0xff) as f64);
                flag.set(false);
            }
        });
    }

    // 4) Checkerboard + alpha preview
    let preview = gtk::DrawingArea::new();
    preview.set_content_height(48);
    preview.set_hexpand(true);
    {
        let (rs, gs, bs, as_) = (r_scale.clone(), g_scale.clone(), b_scale.clone(), a_scale.clone());
        preview.set_draw_func(move |_, cr, w, h| {
            let sq = 8.0;
            let mut y = 0.0;
            while y < h as f64 {
                let mut x = 0.0;
                while x < w as f64 {
                    let even = ((x / sq) as i32 + (y / sq) as i32) % 2 == 0;
                    let c = if even { 0.82 } else { 0.64 };
                    cr.set_source_rgb(c, c, c);
                    cr.rectangle(x, y, sq, sq);
                    let _ = cr.fill();
                    x += sq;
                }
                y += sq;
            }
            cr.set_source_rgba(rs.value() / 255.0, gs.value() / 255.0, bs.value() / 255.0, as_.value() / 100.0);
            let _ = cr.paint();
        });
    }
    for s in [&r_scale, &g_scale, &b_scale, &a_scale] {
        let p = preview.clone();
        s.connect_value_changed(move |_| p.queue_draw());
    }
    root.append(&preview);

    // 5) Action buttons
    let btns = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    btns.set_halign(gtk::Align::End);
    let cancel_btn = gtk::Button::with_label("取消");
    let ok_btn = gtk::Button::with_label("确定");
    ok_btn.add_css_class("suggested-action");
    {
        let w = win.clone();
        cancel_btn.connect_clicked(move |_| w.close());
    }
    {
        let (w, rs, gs, bs, as_) = (
            win.clone(),
            r_scale.clone(),
            g_scale.clone(),
            b_scale.clone(),
            a_scale.clone(),
        );
        ok_btn.connect_clicked(move |_| {
            let to_u8 = |v: f64| v.round().clamp(0.0, 255.0) as u8;
            let alpha = (as_.value() / 100.0 * 255.0).round().clamp(0.0, 255.0) as u8;
            msnip_ui::capture_session::push_color_dialog_result(msnip_core::Rgba::new(
                to_u8(rs.value()),
                to_u8(gs.value()),
                to_u8(bs.value()),
                alpha,
            ));
            w.close();
        });
    }
    btns.append(&cancel_btn);
    btns.append(&ok_btn);
    root.append(&btns);

    // Esc cancels and closes the dialog (leaving overlay focus intact).
    let esc_ctrl = gtk::EventControllerKey::new();
    esc_ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let w = win.clone();
        esc_ctrl.connect_key_pressed(move |_, key, keycode, _| {
            if key == gdk::Key::Escape || keycode == 9 {
                w.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }
    win.add_controller(esc_ctrl);
    win.present();
}

#[cfg(target_os = "linux")]
fn print_cli_help() {
    let ver = env!("CARGO_PKG_VERSION");
    println!(
        "MSnip-RS {ver}\n\
用法: msnip-app [命令] [选项]\n\
\n\
命令:\n\
  snip [--full|--last|--active-window|--active-screen|--area X Y W H|--size W H] [--delay N]\n\
  snip [-o clipboard|pin|quick-save|file-dialog|ocr_clipboard|success|no-auto-save|文件路径]\n\
  paste [--clipboard|--plain 文本|--html HTML|--files 路径...] [--pos X Y]\n\
  toggle-images | show-images | hide-images | toggle-click-through | no-click-through\n\
  create-group [名] | switch-group [名] | switch-groups | switch-group-prev | empty-group\n\
  pick-color | open-preferences | disable-hotkeys | enable-hotkeys | toggle-hotkeys\n\
  clear-snip-history | exit\n\
\n\
支持 Snipaste 裸选项形式（如 `msnip-app --full -o clipboard`），也可绑定为桌面自定义快捷键。\n\
已有实例运行时命令经单实例 IPC 转发，`-o` 相对路径按调用方当前目录解析；未识别命令不会被转发。"
    );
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
    {
        // Single-instance CLI forwarding before GTK / LD_PRELOAD re-exec:
        // when an instance with the same app id is already running, hand our
        // command line to it over the Unix socket and exit immediately.
        let app_id_env = std::env::var("MSNIP_APP_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "io.github.gaoxingxs.msnip".to_owned());
        let raw_args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // Handle help/version locally before single-instance forwarding so a
        // running instance never swallows them into a silent exit.
        if raw_args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
            print_cli_help();
            std::process::exit(0);
        }
        if raw_args.iter().any(|a| matches!(a.as_str(), "-v" | "--version")) {
            println!("msnip-app {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        let is_dev_instance = raw_args.iter().any(|a| a == "--dev" || a == "--dev-tools")
            || std::env::var_os("MSNIP_DEV_TOOLS").is_some()
            || std::env::var_os("MSNIP_NO_SINGLE_INSTANCE").is_some();
        if !is_dev_instance {
            let caller_cwd = std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let forwardable = raw_args.is_empty()
                || msnip_core::commands::parse_cli_args(&raw_args, &caller_cwd).is_some();
            if !forwardable {
                eprintln!(
                    "msnip-app: 无法识别的命令行参数: {}（用 --help 查看用法）",
                    raw_args.join(" ")
                );
                std::process::exit(2);
            }
            if msnip_platform::ipc::forward_to_running(&app_id_env, &raw_args) {
                std::process::exit(0);
            }
        }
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
        layer_shell_linux::register_toast_no_keyboard_hook();
        clipboard_linux::register_linux_clipboard();

        // Native KGlobalAccel global hotkeys (F1/F3/Shift+F3 direct registration
        // without XDG GlobalShortcuts Portal dialogs) + native Color/Alpha dialog.
        // Hooks run on GTK's main thread via MainContext::invoke; results return
        // through thread-safe queues drained on NSH's engine/UI thread.
        msnip_ui::register_global_hotkey_apply_hook(|enabled, map, cb| {
            kglobalaccel_linux::apply_kglobalaccel_on_main_thread(enabled, map.clone(), cb)
        });
        msnip_ui::register_color_dialog_hook(|initial| {
            let ctx = nsh_platform_linux::gtk4::glib::MainContext::default();
            if ctx.is_owner() {
                open_native_color_dialog_main(initial);
            } else {
                ctx.invoke(move || open_native_color_dialog_main(initial));
            }
        });
        msnip_platform::set_capture_include_cursor(
            msnip_platform::ConfigStore::global()
                .snapshot()
                .capture_include_cursor,
        );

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

    let app_id = msnip_ui::effective_app_id();

    let mut app_opts = nsh_core::desktop::ApplicationOptions::default();
    app_opts.quit_mode = nsh_core::desktop::QuitMode::Explicit;

    let root = platform::Root::of::<msnip_ui::App>()
        .app_id(&app_id)
        .capabilities(capabilities)
        .application(app_opts);

    platform::run_app(
        platform::AppSource::Rust(root),
        platform::AppOptions {
            title: "MSnip-RS".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id,
            size: (860, 620),
            ..Default::default()
        },
    )
}
