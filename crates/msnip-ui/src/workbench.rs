//! Root MSnip-RS NSH application mounting:
//! - 4-Tab Geek Settings Center (`WindowKind::Normal`)
//! - Fullscreen Frozen Capture Overlay (`WindowKind::Overlay`, `WindowLevel::ScreenSaver`)
//! - 98pt Compact Floating Top Shelf (`WindowKind::Panel`)
//! - Dynamic on-demand Floating Desktop Pin Windows (`WindowKind::Panel`, keyed by pin id)
//! - System Tray + Global Shortcuts (`Alt+A` capture, `Alt+Q` top shelf, `Alt+T` toggle pins,
//!   `Alt+P` toggle pass-through of pin under pointer, `Alt+Shift+P` release all pass-through)

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use msnip_core::{AppConfig, TopShelfTriggerMode};
use msnip_platform::{CaptureError, DesktopCapture, ConfigStore, DesktopEnvironmentInfo};
use nsh_core::desktop::{
    DisplayId, QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
    WindowFrameStyle, WindowKind, WindowLevel, WindowMode, WindowPointerEvents,
};
use nsh_core::element::desktop::{
    MenuItem, WindowRef, current_window, quit, register_global_shortcut, set_quit_mode, set_tray,
    tray, window as app_window,
};
use nsh_core::prelude::*;

/// Inline monochrome 22x22 M-viewfinder SVG template icon for the system tray.
/// Automatically rasterized at 16/24/32px ARGB32 `IconPixmap` on Linux StatusNotifierItem
/// (GNOME AppIndicator, KDE Plasma, Waybar, XFCE) and tinted white/black to match the panel.
const MSNIP_TRAY_ICON_URI: &str = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyMiIgaGVpZ2h0PSIyMiIgdmlld0JveD0iMCAwIDIyIDIyIiBmaWxsPSJub25lIj48cGF0aCBkPSJNMyA3VjVhMiAyIDAgMCAxIDItMmgyTTE1IDNoMmEyIDIgMCAwIDEgMiAydjJNMTkgMTV2MmEyIDIgMCAwIDEtMiAyaC0yTTcgMTlINWEyIDIgMCAwIDEtMi0ydi0yIiBzdHJva2U9IiMwMDAiIHN0cm9rZS13aWR0aD0iMiIgc3Ryb2tlLWxpbmVjYXA9InJvdW5kIiBzdHJva2UtbGluZWpvaW49InJvdW5kIi8+PHBhdGggZD0iTTcgMTVWNy41TDExIDEyTDE1IDcuNVYxNSIgc3Ryb2tlPSIjMDAwIiBzdHJva2Utd2lkdGg9IjIiIHN0cm9rZS1saW5lY2FwPSJyb3VuZCIgc3Ryb2tlLWxpbmVqb2luPSJyb3VuZCIvPjwvc3ZnPg==";

static CAPTURE_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

use crate::capture_session::{
    CaptureSessionStore, ToolbarUiState, developer_mode_enabled,
};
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

fn window_is_hidden(slot: Stored<Option<WindowRef>>) -> bool {
    slot.get()
        .and_then(|w| untracked(|| w.state()))
        .map(|s| !s.visible || s.minimized)
        .unwrap_or(true)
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

fn toggle_passthrough_under_cursor(
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    toast_msg: Signal<Option<SharedString>>,
) {
    let pool = PinPoolStore::global();
    // Prefer exact GDK surface under the mouse pointer; if pointer sits over a
    // pass-through pin whose input region is empty (Wayland may not report it),
    // fall back to the most recent pass-through pin so Alt+P always toggles back.
    let target = msnip_platform::pin_slot_under_pointer()
        .filter(|&s| pool.slot_item(s).is_some())
        .or_else(|| pool.most_recent_passthrough_slot());
    let Some(slot) = target else {
        toast_msg.set(Some(SharedString::from(
            "鼠标下方没有可切换穿透的贴图（将鼠标移到贴图上按 Alt+P）",
        )));
        return;
    };
    let (title, was_on) = pool
        .slot_item(slot)
        .map(|p| (p.title, p.ghost_mode))
        .unwrap_or_else(|| ("贴图".to_owned(), false));
    pool.toggle_ghost(slot);
    pins_hidden.set(false);
    pin_rev.set(pool.revision());
    toast_msg.set(Some(SharedString::from(if was_on {
        format!("已恢复「{title}」的鼠标交互")
    } else {
        format!("已对「{title}」开启鼠标穿透 · Alt+P 切回 / Alt+Shift+P 恢复全部")
    })));
}

fn clear_all_passthrough(pin_rev: Signal<u64>, toast_msg: Signal<Option<SharedString>>) {
    let (count, rev) = PinPoolStore::global().restore_all_passthrough();
    pin_rev.set(rev);
    toast_msg.set(Some(SharedString::from(if count > 0 {
        format!("已解除 {count} 张贴图的鼠标穿透状态")
    } else {
        "当前没有处于鼠标穿透状态的贴图".to_owned()
    })));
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
    let shelf_open = signal(initial_cfg.top_shelf_trigger_mode == TopShelfTriggerMode::AlwaysShown);
    let pins_hidden = signal(false);
    let pin_rev = signal(PinPoolStore::global().revision());
    let history_rev = signal(1u64);
    let ui_state = signal(CaptureSessionStore::global().ui_snapshot());
    let toast_msg = signal(Option::<SharedString>::None);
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

    // System Tray with inline viewfinder template icon (left-click captures immediately; right-click opens menu)
    let mut tray_items = vec![
        MenuItem::new("区域截图 (Alt+A)").on_select(move || trigger_capture_live()),
        MenuItem::separator(),
        MenuItem::new("顶部暂存架 (Alt+Q)")
            .on_select(move || shelf_open.update(|v| *v = !*v)),
        MenuItem::new("显隐全部贴图 (Alt+T)")
            .on_select(move || pins_hidden.update(|v| *v = !*v)),
        MenuItem::new("切换鼠标下贴图穿透 (Alt+P)")
            .on_select(move || toggle_passthrough_under_cursor(pin_rev, pins_hidden, toast_msg)),
        MenuItem::new("解除全部贴图穿透 (Alt+Shift+P)")
            .on_select(move || clear_all_passthrough(pin_rev, toast_msg)),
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
    if dev_mode {
        tray_items.insert(
            1,
            MenuItem::submenu(
                "开发者",
                [MenuItem::new("打开合成测试场景")
                    .on_select(move || trigger_demo_capture())],
            ),
        );
    }
    tray_items.push(MenuItem::separator());
    tray_items.push(MenuItem::new("偏好设置").on_select(move || settings_open.set(true)));
    tray_items.push(MenuItem::new("退出 MSnip-RS").on_select(quit));

    set_tray(
        tray()
            .icon(MSNIP_TRAY_ICON_URI)
            .tooltip("MSnip-RS · 左键区域截图 / 右键菜单")
            .on_click(move |_| trigger_capture_live())
            .menu(tray_items),
    );

    // Global Shortcuts
    if initial_cfg.hotkeys_enabled {
        let cap_ans = register_global_shortcut("alt+a", move || trigger_capture_live());
        let _shelf_ans = register_global_shortcut("alt+q", move || shelf_open.update(|v| *v = !*v));
        let _pins_ans = register_global_shortcut("alt+t", move || pins_hidden.update(|v| *v = !*v));
        let _pt_ans = register_global_shortcut("alt+p", move || {
            toggle_passthrough_under_cursor(pin_rev, pins_hidden, toast_msg)
        });
        let _clear_pt_ans =
            register_global_shortcut("alt+shift+p", move || clear_all_passthrough(pin_rev, toast_msg));
        spawn(async move {
            let ok = cap_ans.await;
            shortcut_status.set(if ok {
                SharedString::from("Alt+A 已就绪")
            } else {
                SharedString::from("Alt+A 待系统授权或被占用")
            });
        });
    }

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
    let toast_win = floating_toast_window(theme, toast_msg);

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

fn floating_toast_window(
    theme: ThemeSignals,
    toast_msg: Signal<Option<SharedString>>,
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
            overlay_open.get() && {
                let _ = ui_state.get();
                CaptureSessionStore::global().read(|s| s.desktop.screens.len() > screen_index)
            }
        })
        .on_open_change(move |e| overlay_open.set(e.open));
    if let Some((id, w, h)) = display {
        win = win
            .id(format!("capture-overlay-{:016x}", id.0))
            .display(id)
            .default_size(size(px(w.max(1.0) as f32), px(h.max(1.0) as f32)));
    } else {
        win = win.id(format!("capture-overlay-fallback-{screen_index}"));
    }
    win.content(move || {
        capture_overlay_view(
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
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn capture_overlay_view(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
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
                    "close" => {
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
