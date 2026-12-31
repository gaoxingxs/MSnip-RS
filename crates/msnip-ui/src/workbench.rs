//! Root MSnip-RS NSH application mounting:
//! - 4-Tab Geek Settings Center (`WindowKind::Normal`)
//! - Fullscreen Frozen Capture Overlay (`WindowKind::Overlay`, `WindowLevel::ScreenSaver`)
//! - 98pt Compact Floating Top Shelf (`WindowKind::Panel`)
//! - Dynamic on-demand Floating Desktop Pin Windows (`WindowKind::Panel`, keyed by pin id)
//! - System Tray + Global Shortcuts (`Alt+A` capture, `Alt+Q` top shelf, `Alt+T` toggle pins,
//!   `Alt+P` toggle pass-through of pin under pointer, `Alt+Shift+P` release all pass-through)

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use msnip_core::{AppConfig, Point, TopShelfTriggerMode};
use msnip_core::global_hotkeys::GlobalHotkeyAction;
use msnip_platform::{CaptureError, DesktopCapture, ConfigStore, DesktopEnvironmentInfo};
use nsh_core::desktop::{
    DisplayId, QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
    WindowFrameStyle, WindowKind, WindowLevel, WindowMode, WindowPointerEvents,
};
use nsh_core::element::desktop::{
    MenuItem, WindowRef, current_window, quit, register_global_shortcut, set_quit_mode, set_tray,
    tray, window as app_window,
};
use nsh_core::element::input;
use nsh_core::prelude::*;

/// Inline monochrome 22x22 M-viewfinder SVG template icon for the system tray.
/// Automatically rasterized at 16/24/32px ARGB32 `IconPixmap` on Linux StatusNotifierItem
/// (GNOME AppIndicator, KDE Plasma, Waybar, XFCE) and tinted white/black to match the panel.
const MSNIP_TRAY_ICON_URI: &str = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyMiIgaGVpZ2h0PSIyMiIgdmlld0JveD0iMCAwIDIyIDIyIiBmaWxsPSJub25lIj48cGF0aCBkPSJNMyA3VjVhMiAyIDAgMCAxIDItMmgyTTE1IDNoMmEyIDIgMCAwIDEgMiAydjJNMTkgMTV2MmEyIDIgMCAwIDEtMiAyaC0yTTcgMTlINWEyIDIgMCAwIDEtMi0ydi0yIiBzdHJva2U9IiMwMDAiIHN0cm9rZS13aWR0aD0iMiIgc3Ryb2tlLWxpbmVjYXA9InJvdW5kIiBzdHJva2UtbGluZWpvaW49InJvdW5kIi8+PHBhdGggZD0iTTcgMTVWNy41TDExIDEyTDE1IDcuNVYxNSIgc3Ryb2tlPSIjMDAwIiBzdHJva2Utd2lkdGg9IjIiIHN0cm9rZS1saW5lY2FwPSJyb3VuZCIgc3Ryb2tlLWxpbmVqb2luPSJyb3VuZCIvPjwvc3ZnPg==";

static CAPTURE_REQ_SEQ: AtomicU64 = AtomicU64::new(1);
static CURSOR_RECAPTURE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct CaptureWindowRefs {
    overlays: Stored<Vec<Option<WindowRef>>>,
    toast: Stored<Option<WindowRef>>,
}

use crate::capture_session::{
    CaptureSessionStore, ToolbarUiState, developer_mode_enabled, drain_color_dialog_results,
    drain_global_hotkey_actions, drain_hotkey_status, effective_app_id, push_global_hotkey_action,
    push_hotkey_status, try_platform_global_hotkeys,
};
use crate::commands_runner::{
    RunnerSignals, run_app_command, run_global_action, run_save_dialog, run_window_shadow_capture,
};
use crate::commands_runner::{SaveDialogSignals, WindowShadowSignals};
use crate::latex_panel::{LatexPanelState, latex_panel_window};
use crate::ocr_panel::{
    OcrPanelState, SilentOcrToastState, ocr_dual_pane_window, silent_ocr_toast_window,
};
use crate::pin_pool::{PinPoolStore, pin_window_slot};
use crate::settings::{SettingsTab, settings_center_view};
use crate::shelf::top_shelf_window;
use crate::theme_bridge::{ThemeSignals, runtime_capabilities, to_hsla};
use crate::toolbar::{floating_dual_toolbar, run_latex_flow, run_ocr_flow};

#[derive(Clone, Copy)]
struct CaptureResultSignals {
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
    toast_msg: Signal<Option<SharedString>>,
    capture_error: Signal<Option<CaptureError>>,
    settings_open: Signal<bool>,
    shelf_open: Signal<bool>,
    active_tab: Signal<SettingsTab>,
    restore_settings_flag: Stored<bool>,
    restore_shelf_flag: Stored<bool>,
}

fn window_ref_is_hidden(w: &WindowRef) -> bool {
    untracked(|| w.state())
        .map(|s| !s.visible || s.minimized)
        .unwrap_or(true)
}

fn window_is_hidden(slot: Stored<Option<WindowRef>>) -> bool {
    slot.get().as_ref().is_none_or(window_ref_is_hidden)
}

fn apply_live_capture_result(res: Result<DesktopCapture, CaptureError>, sig: CaptureResultSignals) {
    match res {
        Ok(desktop) => {
            let next = CaptureSessionStore::global().reset_with_desktop(desktop, None);
            sig.capture_error.set(None);
            sig.ui_state.set(next);
            sig.overlay_open.set(true);
        }
        Err(err) => {
            log::warn!("screen capture failed:\n{}", err.guidance_text());
            let restore_shelf = sig.restore_shelf_flag.get();
            sig.restore_settings_flag.replace(false);
            sig.restore_shelf_flag.replace(false);
            sig.toast_msg.set(Some(SharedString::from(err.short_message())));
            sig.capture_error.set(Some(err));
            // Open Settings on 常规 to show the full environment guidance card.
            sig.settings_open.set(true);
            sig.active_tab.set(SettingsTab::General);
            if restore_shelf {
                sig.shelf_open.set(true);
            }
        }
    }
}

fn launch_background_capture(monitors: Vec<msnip_platform::ScreenGeometry>, sig: CaptureResultSignals) {
    let req_id = CAPTURE_REQ_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    Owner::detached().run(|| {
        spawn(async move {
            let res = blocking(move || {
                msnip_platform::capture_desktop_with_monitors(Some(monitors))
            })
            .await
            .unwrap_or_else(|e| {
                Err(CaptureError::new(format!("抓屏后台任务异常退出: {e}")))
            });
            if req_id != CAPTURE_REQ_SEQ.load(Ordering::Relaxed) {
                return;
            }
            apply_live_capture_result(res, sig);
        });
    });
}


fn restore_recent_closed_pin(
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    toast_msg: Signal<Option<SharedString>>,
) {
    let pool = PinPoolStore::global();
    match pool.restore_last_closed() {
        Some((_, rev, msg)) => {
            pins_hidden.set(false);
            pin_rev.set(rev);
            toast_msg.set(Some(SharedString::from(msg)));
        }
        None => toast_msg.set(Some(SharedString::from("没有可恢复的已关闭贴图"))),
    }
}

#[component]
pub fn App() -> impl IntoElement {
    let initial_cfg = ConfigStore::global().snapshot();
    let cfg = signal(initial_cfg.clone());
    let theme = ThemeSignals::new(cfg);
    let dev_mode = developer_mode_enabled();

    let settings_open = signal(true);
    let active_tab = signal(SettingsTab::General);
    let note_draft = signal(String::from("#4F90FF"));
    let overlay_open = signal(false);
    let overlay_pause = signal(false);
    let capture_refs = CaptureWindowRefs {
        overlays: stored(Vec::new()),
        toast: stored(None),
    };
    let shelf_open = signal(initial_cfg.top_shelf_trigger_mode == TopShelfTriggerMode::AlwaysShown);
    let pins_hidden = signal(false);
    let pin_rev = signal(PinPoolStore::global().revision());
    let history_rev = signal(1u64);
    let ui_state = signal(CaptureSessionStore::global().ui_snapshot());
    let toast_msg = signal(Option::<SharedString>::None);
    let countdown_text = signal(Option::<SharedString>::None);
    let capture_error = signal(Option::<CaptureError>::None);
    let ocr_state = signal(OcrPanelState::default());
    let silent_ocr_toast = signal(SilentOcrToastState::default());
    let latex_state = signal(LatexPanelState::default());
    let shortcut_status = signal(if initial_cfg.hotkeys_enabled {
        SharedString::from("正在注册 Alt+A…")
    } else {
        SharedString::from("全局热键已关闭")
    });
    let env_info = DesktopEnvironmentInfo::detect();
    let caps = runtime_capabilities();
    let lang = move || {
        let sys = std::env::var("LANG").ok();
        cfg.get().language.resolve(sys.as_deref())
    };

    let restore_settings_after_capture = stored(false);
    let restore_shelf_after_capture = stored(false);
    let main_win_ref = stored(None::<WindowRef>);
    let shelf_win_ref = stored(None::<WindowRef>);
    let result_sig = CaptureResultSignals {
        ui_state,
        overlay_open,
        toast_msg,
        capture_error,
        settings_open,
        shelf_open,
        active_tab,
        restore_settings_flag: restore_settings_after_capture,
        restore_shelf_flag: restore_shelf_after_capture,
    };

    msnip_platform::set_capture_include_cursor(initial_cfg.capture_include_cursor);

    let runner_sig = RunnerSignals {
        overlay_open,
        settings_open,
        shelf_open,
        ui_state,
        toast_msg,
        pin_rev,
        pins_hidden,
        history_rev,
        ocr_state,
        silent_ocr_toast,
        latex_state,
        cfg,
        countdown_text,
        main_win_ref,
        shelf_win_ref,
        restore_settings_flag: restore_settings_after_capture,
        restore_shelf_flag: restore_shelf_after_capture,
    };

    // Single-instance Unix-socket IPC server + global hotkey action queue drain +
    // initial CLI execution on a fresh launch. Runs on the UI thread via NSH timers.
    {
        #[cfg(unix)]
        let (ipc_rx, ipc_conflict) = match msnip_platform::ipc::start_server(&effective_app_id()) {
            Ok((server, rx)) => {
                // Keep socket bound for the entire process lifetime.
                std::mem::forget(server);
                (Some(rx), false)
            }
            Err(err) => {
                log::warn!("MSnip IPC server failed to bind: {err}");
                (None, true)
            }
        };
        #[cfg(not(unix))]
        let ipc_conflict = false;
        let initial_args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        spawn(async move {
            timer(Duration::from_millis(220)).await;
            if ipc_conflict {
                let cwd = std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let args_fwd = initial_args.clone();
                let forwardable = args_fwd.is_empty()
                    || msnip_core::commands::parse_cli_args(&args_fwd, &cwd).is_some();
                if forwardable {
                    let delivered = blocking(move || {
                        msnip_platform::ipc::forward_to_running(&effective_app_id(), &args_fwd)
                    })
                    .await
                    .unwrap_or(false);
                    if delivered {
                        quit();
                        return;
                    }
                }
                log::warn!("MSnip IPC socket owned by another instance; exiting duplicate launch");
                quit();
                return;
            }
            let launch_cwd = std::env::current_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(cmd) = msnip_core::commands::parse_cli_args(&initial_args, &launch_cwd) {
                run_app_command(runner_sig, cmd, &launch_cwd);
            }
            loop {
                for action_key in drain_global_hotkey_actions() {
                    run_global_action(runner_sig, &action_key);
                }
                for st in drain_hotkey_status() {
                    shortcut_status.set(SharedString::from(st));
                }
                let picked_colors = drain_color_dialog_results();
                if !picked_colors.is_empty() {
                    let store = CaptureSessionStore::global();
                    for c in picked_colors {
                        store.set_custom_color(c);
                    }
                    ui_state.set(store.ui_snapshot());
                }
                crate::commands_runner::process_pending_clipboard(runner_sig);
                #[cfg(unix)]
                if let Some(ref rx) = ipc_rx {
                    for (cmd, cwd, ack) in msnip_platform::ipc::drain_ipc_commands(rx) {
                        run_app_command(runner_sig, cmd, &cwd);
                        let _ = ack.send(true);
                    }
                }
                timer(Duration::from_millis(50)).await;
            }
        });
    }

    // Live capture straight from tray / global hotkey: captures on a background
    // worker thread (UI never blocks on D-Bus / spectacle / grim).
    let trigger_capture_live = move || {
        let monitors = msnip_platform::snapshot_monitors();
        launch_background_capture(monitors, result_sig);
    };

    // Synthetic demo scene: ONLY reachable behind developer flag / developer menu.
    let trigger_demo_capture = move || {
        if !dev_mode {
            toast_msg.set(Some(SharedString::from(
                "合成测试场景仅在开发者模式（MSNIP_DEV_TOOLS=1）下开放",
            )));
            return;
        }
        let desktop = DesktopCapture::from_frame(msnip_platform::synthetic_demo_frame(1440, 900));
        let next = CaptureSessionStore::global().reset_with_desktop(desktop, None);
        ui_state.set(next);
        overlay_open.set(true);
    };

    // From Settings or Top Shelf: hide own UI, WAIT until GTK reports the windows
    // actually invisible/unmounted, give compositor a settle frame, then capture
    // in a background thread. Never captures our own still-visible settings window.
    let trigger_capture_from_ui = move || {
        let had_settings = settings_open.get_untracked();
        let had_shelf = shelf_open.get_untracked();
        if had_settings {
            restore_settings_after_capture.replace(true);
            settings_open.set(false);
        }
        if had_shelf {
            restore_shelf_after_capture.replace(true);
            shelf_open.set(false);
        }
        for slot in [main_win_ref, shelf_win_ref] {
            if let Some(w) = slot.get() {
                w.hide();
            }
        }

        let req_id = CAPTURE_REQ_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        Owner::detached().run(|| {
            spawn(async move {
                let mut hidden_ok = false;
                for _ in 0..64 {
                    if window_is_hidden(main_win_ref) && window_is_hidden(shelf_win_ref) {
                        hidden_ok = true;
                        break;
                    }
                    timer(Duration::from_millis(16)).await;
                }
                if !hidden_ok || !(window_is_hidden(main_win_ref) && window_is_hidden(shelf_win_ref)) {
                    if req_id == CAPTURE_REQ_SEQ.load(Ordering::Relaxed) {
                        let restore_shelf = restore_shelf_after_capture.get();
                        restore_settings_after_capture.replace(false);
                        restore_shelf_after_capture.replace(false);
                        if had_settings {
                            settings_open.set(true);
                        }
                        if restore_shelf {
                            shelf_open.set(true);
                        }
                        toast_msg.set(Some(SharedString::from(
                            "设置窗口未能及时隐藏，已取消本次抓屏以免截入界面",
                        )));
                    }
                    return;
                }
                // Compositor settle: ensure the unmap has been presented in pixels.
                timer(Duration::from_millis(50)).await;
                if req_id != CAPTURE_REQ_SEQ.load(Ordering::Relaxed) {
                    return;
                }
                // Main thread resumes after timer: snapshot GDK monitors safely here.
                let monitors = msnip_platform::snapshot_monitors();
                let res = blocking(move || {
                    msnip_platform::capture_desktop_with_monitors(Some(monitors))
                })
                .await
                .unwrap_or_else(|e| {
                    Err(CaptureError::new(format!("抓屏后台任务异常退出: {e}")))
                });
                if req_id != CAPTURE_REQ_SEQ.load(Ordering::Relaxed) {
                    return;
                }
                apply_live_capture_result(res, result_sig);
            });
        });
    };

    // Dispatcher passed to Settings Center (`true` = live capture, `false` = dev demo).
    let trigger_capture = move |use_live: bool| {
        if use_live {
            trigger_capture_from_ui();
        } else {
            trigger_demo_capture();
        }
    };

    let overlay_was_open = stored(false);
    effect(move || {
        let open = overlay_open.get();
        if open != overlay_was_open.get() {
            overlay_was_open.replace(open);
            if !open {
                // `untracked` clears the active effect listener so restoring the
                // hidden windows does not write signals inside an effect's run.
                untracked(|| {
                    if restore_settings_after_capture.get() {
                        restore_settings_after_capture.replace(false);
                        settings_open.set(true);
                    }
                    if restore_shelf_after_capture.get() {
                        restore_shelf_after_capture.replace(false);
                        shelf_open.set(true);
                    }
                });
            }
        }
    });

    // Auto-dismiss floating Toast HUD after the configured duration (default 2.0s;
    // capture failure guidance stays longer so the user can read it).
    let toast_seq = stored(0u64);
    effect(move || {
        if toast_msg.get().is_some() {
            let seq = toast_seq.get().wrapping_add(1);
            toast_seq.replace(seq);
            let base_ms = (cfg.get().toast_duration_seconds.clamp(0.8, 8.0) * 1000.0).round() as u64;
            let is_error = toast_msg.get().is_some_and(|t| {
                let s = t.as_str();
                s.contains("失败") || s.contains("尚未") || s.contains("未安装") || s.contains("未打开")
            });
            let ms = if is_error { base_ms.max(4500) } else { base_ms };
            spawn(async move {
                timer(Duration::from_millis(ms)).await;
                if toast_seq.get() == seq {
                    toast_msg.set(None);
                }
            });
        }
    });

    // Tick Silent-Copy OCR progress toast every 500ms so elapsed seconds appear after 2s.
    let silent_seq = stored(0u64);
    effect(move || {
        if silent_ocr_toast.get().active {
            let seq = silent_seq.get().wrapping_add(1);
            silent_seq.replace(seq);
            spawn(async move {
                while silent_seq.get() == seq && silent_ocr_toast.get().active {
                    timer(Duration::from_millis(500)).await;
                    if silent_seq.get() == seq && silent_ocr_toast.get().active {
                        silent_ocr_toast.update(|s| s.tick(0.5));
                    }
                }
            });
        }
    });

    // Keep running in the system tray when the Settings window is closed.
    set_quit_mode(QuitMode::Explicit);

    // System Tray with Snipaste core loop entries.
    let mut tray_items = vec![
        MenuItem::new("区域截图")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::Snip.key_id())),
        MenuItem::new("剪贴板贴图")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::Paste.key_id())),
        MenuItem::new("贴图显隐")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::TogglePins.key_id())),
        MenuItem::new("全屏截图")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::FullScreen.key_id())),
        MenuItem::new("延时截图")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::DelaySnip.key_id())),
        MenuItem::new("重截上次")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::RepeatLast.key_id())),
        MenuItem::new("快捷识字")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::QuickOcr.key_id())),
        MenuItem::separator(),
        MenuItem::new("顶部暂存架")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::ToggleShelf.key_id())),
        MenuItem::new("切换鼠标下贴图穿透")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::ToggleClickThrough.key_id())),
        MenuItem::new("解除全部贴图穿透")
            .on_select(move || run_global_action(runner_sig, GlobalHotkeyAction::RestoreClickThrough.key_id())),
        MenuItem::new("恢复最近关闭的贴图")
            .on_select(move || restore_recent_closed_pin(pin_rev, pins_hidden, toast_msg)),
        MenuItem::new("关闭全部贴图（可恢复）").on_select(move || {
            let pool = PinPoolStore::global();
            let n = pool.active_count();
            pin_rev.set(pool.close_all());
            if n > 0 {
                toast_msg.set(Some(SharedString::from(
                    "已关闭全部贴图 · 可用「恢复最近关闭的贴图」逐个找回",
                )));
            }
        }),
    ];
    // Pin groups submenu (create, switch next, switch previous, individual groups).
    let groups = PinPoolStore::global().groups();
    let mut group_items: Vec<MenuItem> = Vec::new();
    for g in groups {
        group_items.push(MenuItem::new(format!("切换到「{g}」")).on_select(move || {
            let (_, msg) = PinPoolStore::global().switch_group_to(&g);
            pin_rev.set(PinPoolStore::global().bump());
            toast_msg.set(Some(SharedString::from(msg)));
        }));
    }
    group_items.push(MenuItem::separator());
    group_items.push(MenuItem::new("下一分组").on_select(move || {
        let (_, msg) = PinPoolStore::global().switch_group(None);
        pin_rev.set(PinPoolStore::global().bump());
        toast_msg.set(Some(SharedString::from(msg)));
    }));
    group_items.push(MenuItem::new("新建分组").on_select(move || {
        let (_, msg) = PinPoolStore::global().create_group(None);
        pin_rev.set(PinPoolStore::global().bump());
        toast_msg.set(Some(SharedString::from(msg)));
    }));
    tray_items.push(MenuItem::submenu("贴图分组", group_items));

    if dev_mode {
        tray_items.push(MenuItem::separator());
        tray_items.push(MenuItem::submenu(
            "开发者",
            [MenuItem::new("打开合成测试场景")
                .on_select(move || trigger_demo_capture())],
        ));
    }
    tray_items.push(MenuItem::separator());
    tray_items.push(MenuItem::new("偏好设置").on_select(move || {
        crate::commands_runner::open_preferences(runner_sig);
    }));
    tray_items.push(MenuItem::new("退出 MSnip-RS").on_select(quit));

    set_tray(
        tray()
            .icon(MSNIP_TRAY_ICON_URI)
            .tooltip("MSnip-RS · 左键区域截图 / 右键菜单")
            .on_click(move |_| run_global_action(runner_sig, GlobalHotkeyAction::Snip.key_id()))
            .menu(tray_items),
    );

    // Configurable Global Hotkeys: native KGlobalAccel on KDE (no Portal prompt),
    // falling back to NSH XDG Portal `register_global_shortcut` elsewhere.
    // Subscribe only to (hotkeys_enabled, global_hotkeys) changes so unrelated
    // `cfg.set` saves (save dir, font size, color format, etc.) never re-trigger
    // blocking KGlobalAccel syncs or Portal re-registration.
    let global_hotkey_cfg =
        computed(move || (cfg.get().hotkeys_enabled, cfg.get().global_hotkeys.clone()));
    effect(move || {
        let (enabled, hotkeys) = global_hotkey_cfg.get();
        let on_action: std::sync::Arc<dyn Fn(&str) + Send + Sync> =
            std::sync::Arc::new(|key: &str| push_global_hotkey_action(key));
        let platform_res = try_platform_global_hotkeys(enabled, &hotkeys, on_action);
        match platform_res {
            Some(Ok(msg)) => {
                push_hotkey_status(&msg);
            }
            other => {
                let reason = match other {
                    Some(Err(e)) => e,
                    None => "非 Linux 或未接入原生后端".to_owned(),
                    _ => String::new(),
                };
                log::warn!("MSnip global hotkey native apply fallback (enabled={enabled}): {reason}");
                if !enabled {
                    push_hotkey_status("全局热键已关闭");
                    return;
                }
                let mut count = 0usize;
                let snap = cfg.get_untracked();
                for action in GlobalHotkeyAction::ALL {
                    let hk = snap.global_hotkey(action);
                    if hk.is_empty() {
                        continue;
                    }
                    let action_key = action.key_id().to_owned();
                    let _ans = register_global_shortcut(&hk, move || {
                        push_global_hotkey_action(&action_key);
                    });
                    count += 1;
                }
                push_hotkey_status(&format!(
                    "原生 KGlobalAccel 不可用（{reason}）· 已提交 {count} 个 Portal 热键；也可用桌面快捷键绑定 CLI 命令"
                ));
            }
        }
    });

    // 1) 4-Tab Geek Settings Center Window (app-drawn sleek window controls)
    let mut main_attrs = WindowAttributes::default();
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.controls = TitleBarControls::App;
    tb.height = Some(px(46.0));
    main_attrs.title_bar = Some(tb);

    let main_win = app_window()
        .id("main")
        .kind(WindowKind::Normal)
        .title("MSnip-RS")
        .default_size(size(px(860.0), px(640.0)))
        .attributes(main_attrs)
        .open(settings_open)
        .on_open_change(move |e| settings_open.set(e.open))
        .content(move || {
            let _ = main_win_ref.replace(Some(current_window()));
            settings_center_view(
                theme,
                cfg,
                active_tab,
                note_draft,
                env_info.clone(),
                caps.clone(),
                shortcut_status,
                toast_msg,
                pin_rev,
                pins_hidden,
                shelf_open,
                history_rev,
                trigger_capture,
                dev_mode,
                capture_error,
            )
        });

    // 3) 98pt Floating Top Shelf Panel
    let shelf_win = top_shelf_window(
        theme,
        shelf_open,
        history_rev,
        pin_rev,
        toast_msg,
        move || trigger_capture_from_ui(),
        move || settings_open.set(true),
        shelf_win_ref,
    );

    // 4) Non-focusing Floating Toast HUD (gives instant feedback even when Settings is closed)
    let toast_win = floating_toast_window(theme, toast_msg, capture_refs);

    // 4.4) Delayed snip countdown HUD (non-focusable, non-activating).
    let countdown_win = floating_countdown_window(theme, countdown_text);

    // 4.5) M4 OCR Dual-Pane, Silent-Copy Progress Toast, and LaTeX Formula Panel
    // OCR panel redaction is self-contained on its source crop and copies the redacted image.
    let ocr_win = ocr_dual_pane_window(theme, lang, ocr_state, toast_msg);
    let silent_ocr_win = silent_ocr_toast_window(theme, lang, silent_ocr_toast, move || {
        ocr_state.update(|s| s.open = true);
    });
    let latex_win = latex_panel_window(theme, lang, latex_state, cfg, toast_msg);

    // 2) One fullscreen frozen overlay per display (a Wayland surface cannot span monitors).
    let displays = nsh_core::element::desktop::displays();
    let mut root = view().child(main_win);
    if displays.is_empty() {
        root = root.child(capture_overlay_window(
            None,
            0,
            theme,
            cfg,
            ui_state,
            overlay_open,
            overlay_pause,
            capture_refs,
            pin_rev,
            pins_hidden,
            history_rev,
            toast_msg,
            ocr_state,
            silent_ocr_toast,
            latex_state,
        ));
    } else {
        for (idx, d) in displays.iter().enumerate() {
            root = root.child(capture_overlay_window(
                Some((
                    d.id,
                    d.bounds.size.width.0 as f64,
                    d.bounds.size.height.0 as f64,
                )),
                idx,
                theme,
                cfg,
                ui_state,
                overlay_open,
                overlay_pause,
                capture_refs,
                pin_rev,
                pins_hidden,
                history_rev,
                toast_msg,
                ocr_state,
                silent_ocr_toast,
                latex_state,
            ));
        }
    }
    // 5) Dynamic on-demand Floating Desktop Pin Windows keyed by pin id (no fixed cap of 8).
    root = root
        .child(shelf_win)
        .child(toast_win)
        .child(countdown_win)
        .child(ocr_win)
        .child(silent_ocr_win)
        .child(latex_win);
    let edit_ui = signal(ToolbarUiState::default());
    root = root.child(each(
        move || {
            pin_rev.get();
            PinPoolStore::global().active_pin_entries()
        },
        |entry| entry.id,
        move |entry, _| {
            let slot = entry.get_untracked().slot;
            pin_window_slot(slot, theme, cfg, pin_rev, pins_hidden, edit_ui, toast_msg)
        },
    ));
    root
}

fn floating_countdown_window(
    theme: ThemeSignals,
    countdown_text: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.controls = TitleBarControls::App;
    tb.height = Some(px(0.0));

    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.title_bar = Some(tb);
    attrs.level = Some(WindowLevel::ScreenSaver);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.resizable = Some(false);
    attrs.focusable = Some(false);
    attrs.activate = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::None);

    app_window()
        .id("countdown-hud")
        .kind(WindowKind::Panel)
        .title("MSnip Countdown")
        .default_size(size(px(380.0), px(64.0)))
        .attributes(attrs)
        .open(move || countdown_text.get().is_some())
        .content(move || {
            view()
                .flex_1()
                .items_center()
                .justify_center()
                .p_1()
                .bg(to_hsla(theme.geek().clear))
                .child(
                    crate::theme_bridge::geek_card(theme, 10.0)
                        .min_h(px(38.0))
                        .px_4()
                        .py_2()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .child(
                            text(move || countdown_text.get().unwrap_or_default())
                                .w_full()
                                .text_center()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        ),
                )
        })
}

fn floating_toast_window(
    theme: ThemeSignals,
    toast_msg: Signal<Option<SharedString>>,
    capture_refs: CaptureWindowRefs,
) -> impl IntoElement {
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.controls = TitleBarControls::App;
    tb.height = Some(px(0.0));

    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.title_bar = Some(tb);
    attrs.level = Some(WindowLevel::Floating);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.resizable = Some(false);
    attrs.focusable = Some(false);
    attrs.activate = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::None);

    app_window()
        .id("toast-hud")
        .kind(WindowKind::Panel)
        .title("MSnip Toast")
        .default_size(size(px(560.0), px(64.0)))
        .attributes(attrs)
        .open(move || toast_msg.get().is_some())
        .content(move || {
            let _ = capture_refs.toast.replace(Some(current_window()));
            view()
                .flex_1()
                .items_center()
                .justify_center()
                .p_1()
                .bg(to_hsla(theme.geek().clear))
                .child(
                    crate::theme_bridge::geek_card(theme, 10.0)
                        .min_h(px(36.0))
                        .px_4()
                        .py_2()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .child(
                            text(move || toast_msg.get().unwrap_or_default())
                                .w_full()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        ),
                )
        })
}

#[allow(clippy::too_many_arguments)]
fn capture_overlay_window(
    display: Option<(DisplayId, f64, f64)>,
    screen_index: usize,
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
    overlay_pause: Signal<bool>,
    capture_refs: CaptureWindowRefs,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    history_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
    ocr_state: Signal<OcrPanelState>,
    silent_ocr_toast: Signal<SilentOcrToastState>,
    latex_state: Signal<LatexPanelState>,
) -> impl IntoElement {
    let mut ov_tb = TitleBarOptions::default();
    ov_tb.style = TitleBarStyle::Hidden;
    ov_tb.controls = TitleBarControls::App;
    ov_tb.height = Some(px(0.0));

    let mut ov_attrs = WindowAttributes::default();
    ov_attrs.frame = Some(WindowFrameStyle::None);
    ov_attrs.title_bar = Some(ov_tb);
    ov_attrs.level = Some(WindowLevel::ScreenSaver);
    ov_attrs.pointer_events = Some(WindowPointerEvents::Auto);
    ov_attrs.resizable = Some(true);
    ov_attrs.maximizable = Some(true);
    ov_attrs.focusable = Some(true);
    ov_attrs.closable = Some(true);
    ov_attrs.transparent = Some(true);
    ov_attrs.shadow = Some(false);
    ov_attrs.close_on_escape = Some(false);
    ov_attrs.activate = Some(true);

    let mut win = app_window()
        .kind(WindowKind::Overlay)
        .title(format!("MSnip Capture Overlay {screen_index}"))
        .default_size(size(px(1920.0), px(1080.0)))
        .default_mode(WindowMode::FullScreen)
        .attributes(ov_attrs)
        .open(move || {
            let _ = ui_state.get();
            overlay_open.get() && !overlay_pause.get()
        })
        .on_open_change(move |e| {
            if overlay_pause.get_untracked() {
                return;
            }
            overlay_open.set(e.open);
        });
    if let Some((id, w, h)) = display {
        win = win
            .id(format!("capture-overlay-{:016x}", id.0))
            .display(id)
            .default_size(size(px(w.max(1.0) as f32), px(h.max(1.0) as f32)));
    } else {
        win = win.id(format!("capture-overlay-fallback-{screen_index}"));
    }
    win.content(move || {
        let w = current_window();
        capture_refs.overlays.with(|refs| {
            if refs.len() <= screen_index {
                refs.resize(screen_index + 1, None);
            }
            refs[screen_index] = Some(w);
        });
        capture_overlay_view(
            theme,
            cfg,
            ui_state,
            overlay_open,
            overlay_pause,
            capture_refs,
            pin_rev,
            pins_hidden,
            history_rev,
            toast_msg,
            ocr_state,
            silent_ocr_toast,
            latex_state,
            screen_index,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn capture_overlay_view(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
    overlay_pause: Signal<bool>,
    capture_refs: CaptureWindowRefs,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    history_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
    ocr_state: Signal<OcrPanelState>,
    silent_ocr_toast: Signal<SilentOcrToastState>,
    latex_state: Signal<LatexPanelState>,
    screen_index: usize,
) -> impl IntoElement {
    view()
        .flex_1()
        .relative()
        .bg(to_hsla(theme.geek().clear))
        .child(
            native("msnip.surface")
                .prop("screenIndex", serde_json::json!(screen_index))
                .prop("sessionRev", move || {
                    serde_json::json!(ui_state.get().revision)
                })
                .prop("frameGen", move || {
                    serde_json::json!(ui_state.get().frame_gen)
                })
                .on_native_event(move |ev: &NativeEvent| match ev.name.as_ref() {
                    "sync" => {
                        ui_state.set(CaptureSessionStore::global().ui_snapshot());
                    }
                    "ocr" => {
                        // Canvas shortcut `T` (OCR) / `Shift+T` (LaTeX formula) arrives here.
                        let shift = ev
                            .data
                            .get("shift")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if shift {
                            run_latex_flow(overlay_open, latex_state, toast_msg);
                        } else {
                            run_ocr_flow(overlay_open, ocr_state, silent_ocr_toast, toast_msg);
                        }
                    }
                    "saveDialog" => {
                        run_save_dialog(SaveDialogSignals {
                            overlay_open,
                            ui_state,
                            toast_msg,
                            history_rev,
                            cfg,
                        });
                    }
                    "snapWindow" => {
                        let shift = ev.data.get("shift").and_then(|v| v.as_bool()).unwrap_or(false);
                        let point = ev
                            .data
                            .get("x")
                            .and_then(|v| v.as_f64())
                            .zip(ev.data.get("y").and_then(|v| v.as_f64()))
                            .map(|(x, y)| Point::new(x, y));
                        run_window_shadow_capture(
                            WindowShadowSignals {
                                overlay_open,
                                toast_msg,
                                pin_rev,
                                pins_hidden,
                                history_rev,
                            },
                            shift,
                            point,
                        );
                    }
                    "toggleCursor" => {
                        let include = ev
                            .data
                            .get("include")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        msnip_platform::set_capture_include_cursor(include);
                        let req_id = CURSOR_RECAPTURE_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
                        // Clear Toast HUD BEFORE re-capturing: it is a separate OVERLAY
                        // window and would otherwise be photographed into the backdrop.
                        toast_msg.set(None);
                        // Temporarily unmap our overlay windows so re-capturing screens
                        // does NOT photograph the overlay itself (feedback mirror).
                        overlay_pause.set(true);
                        Owner::detached().run(|| {
                            spawn(async move {
                                // Wait until Toast and paused overlays actually unmap (max ~1s).
                                for _ in 0..64 {
                                    let overlays_hidden = capture_refs
                                        .overlays
                                        .get()
                                        .iter()
                                        .all(|w| w.as_ref().is_none_or(window_ref_is_hidden));
                                    if overlays_hidden && window_is_hidden(capture_refs.toast) {
                                        break;
                                    }
                                    timer(Duration::from_millis(16)).await;
                                }
                                timer(Duration::from_millis(50)).await;
                                if req_id != CURSOR_RECAPTURE_SEQ.load(Ordering::Relaxed) {
                                    return;
                                }
                                let monitors = msnip_platform::snapshot_monitors();
                                let res = blocking(move || {
                                    msnip_platform::capture_desktop_with_monitors(Some(monitors))
                                })
                                .await;
                                if req_id != CURSOR_RECAPTURE_SEQ.load(Ordering::Relaxed) {
                                    return;
                                }
                                overlay_pause.set(false);
                                match res {
                                    Ok(Ok(d)) => {
                                        let store = CaptureSessionStore::global();
                                        store.replace_backdrop_desktop(d);
                                        ui_state.set(store.ui_snapshot());
                                        toast_msg.set(Some(SharedString::from(if include {
                                            "已开启包含鼠标指针"
                                        } else {
                                            "已关闭包含鼠标指针"
                                        })));
                                    }
                                    Ok(Err(e)) => {
                                        toast_msg.set(Some(SharedString::from(e.short_message())));
                                    }
                                    Err(err) => {
                                        toast_msg.set(Some(SharedString::from(format!(
                                            "背景刷新任务异常: {err}"
                                        ))));
                                    }
                                }
                            });
                        });
                    }
                    "close" => {
                        let store = CaptureSessionStore::global();
                        if store.read(|s| s.inline_text.is_some()) {
                            store.finish_inline_text(true);
                        }
                        store.set_alt_held(false);
                        if let Some(msg) = ev.data.get("toast").and_then(|v| v.as_str()) {
                            toast_msg.set(Some(SharedString::from(msg.to_owned())));
                        }
                        if ev
                            .data
                            .get("pinned")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                        {
                            pins_hidden.set(false);
                            pin_rev.set(PinPoolStore::global().revision());
                        }
                        history_rev.update(|v| *v = v.wrapping_add(1));
                        overlay_open.set(false);
                    }
                    "toast" => {
                        if let Some(msg) = ev.data.get("text").and_then(|v| v.as_str()) {
                            toast_msg.set(Some(SharedString::from(msg.to_owned())));
                        }
                    }
                    _ => {}
                })
                .flex_1()
                .w_full()
                .h_full(),
        )
        .child(each(
            move || {
                if !overlay_open.get() {
                    return Vec::<u64>::new();
                }
                ui_state.get().inline_edit_id.into_iter().collect::<Vec<u64>>()
            },
            |id| *id,
            move |_id, _idx| inline_text_input_view(screen_index, theme, ui_state),
        ))
        .child(floating_dual_toolbar(
            theme,
            cfg,
            ui_state,
            overlay_open,
            pin_rev,
            pins_hidden,
            history_rev,
            toast_msg,
            ocr_state,
            silent_ocr_toast,
            latex_state,
            screen_index,
        ))
}

/// In-place canvas text input overlay (Snipaste-style):
/// - Positioned directly at the text annotation's canvas origin.
/// - GTK `TextView` underneath handles multi-line, IME preedit & candidate-box
///   positioning (`set_cursor_location` tracks caret in window coordinates).
/// - Plain `Enter` submits (BlurAndSubmit); `Shift+Enter` inserts a newline.
/// - `on_change` updates the document without history so the entire segment is
///   ONE undo step committed on `on_submit` / blur.
fn inline_text_input_view(
    screen_index: usize,
    theme: ThemeSignals,
    ui_state: Signal<ToolbarUiState>,
) -> AnyElement {
    let store = CaptureSessionStore::global();
    let Some(inl) = store.inline_text_snapshot() else {
        return view().into_element();
    };
    // Only mount (and auto-focus) the text input on the screen that owns the
    // text origin; other displays must not clamp a duplicate box to their edge.
    let on_owner_screen = store.read(|s| {
        s.desktop
            .screen_index_at_logical(inl.origin.x, inl.origin.y)
            .is_none_or(|idx| idx == screen_index)
    });
    if !on_owner_screen {
        return view().into_element();
    }
    let sr = store.read(|s| {
        s.desktop
            .screen_rect(screen_index)
            .unwrap_or_else(|| s.desktop.bounds_logical())
    });
    let local_x = (inl.origin.x - sr.x).clamp(0.0, (sr.width - 60.0).max(0.0));
    let local_y = (inl.origin.y - sr.y).clamp(0.0, (sr.height - 32.0).max(0.0));

    let initial_text = store.inline_text_content();
    let edit_text = signal(initial_text.clone());
    let base_color = inl.color;
    let is_new = inl.is_new;

    input()
        .test_id("inline-canvas-text-input")
        .absolute()
        .left(move || px(local_x as f32))
        .top(move || px(local_y as f32))
        .w(move || {
            let fs = ui_state.get().text_font_size.max(10.0);
            let t = edit_text.get();
            let measured = msnip_render::measure_text(&t, fs, false).width;
            px((measured + 28.0).clamp(110.0, (sr.width - local_x - 8.0).max(160.0)) as f32)
        })
        .h(move || {
            let fs = ui_state.get().text_font_size.max(10.0);
            let t = edit_text.get();
            let sz = msnip_render::measure_text(&t, fs, false);
            px((sz.height + 12.0).clamp(fs * 1.4 + 10.0, 360.0) as f32)
        })
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .border_1()
        .border_color(move || to_hsla(theme.geek().accent))
        .bg(move || to_hsla(theme.geek().overlay_dim))
        .text_color(move || to_hsla(ui_state.get().custom_color.unwrap_or(base_color)))
        .text_size(move || px(ui_state.get().text_font_size.max(10.0) as f32))
        .font_weight(FontWeight::SEMIBOLD)
        .placeholder("输入文字…".to_owned())
        .multiline(true)
        .submit_behavior(SubmitBehavior::BlurAndSubmit)
        .auto_focus(true)
        .select_text_on_focus(!is_new)
        .value(initial_text)
        .on_change(move |val: &str| {
            CaptureSessionStore::global().update_inline_text(val);
            edit_text.set(val.to_owned());
        })
        .on_submit(move |_: &str| {
            let store = CaptureSessionStore::global();
            store.finish_inline_text(true);
            ui_state.set(store.ui_snapshot());
        })
        .into_element()
}
