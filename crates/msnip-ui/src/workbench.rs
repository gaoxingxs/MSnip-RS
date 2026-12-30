//! Root MSnip-RS NSH application mounting:
//! - 4-Tab Geek Settings Center (`WindowKind::Normal`)
//! - Fullscreen Frozen Capture Overlay (`WindowKind::Overlay`, `WindowLevel::ScreenSaver`)
//! - 98pt Compact Floating Top Shelf (`WindowKind::Panel`)
//! - 8 On-Demand Floating Desktop Pin Windows (`WindowKind::Panel`)
//! - System Tray + Global Shortcuts (`Alt+A` capture, `Alt+Q` top shelf, `Alt+T` toggle pins)

use msnip_core::{AppConfig, TopShelfTriggerMode};
use msnip_platform::{ConfigStore, DesktopEnvironmentInfo};
use nsh_core::desktop::{
    DisplayId, QuitMode, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
    WindowFrameStyle, WindowKind, WindowLevel, WindowMode, WindowPointerEvents,
};
use nsh_core::element::desktop::{
    MenuItem, quit, register_global_shortcut, set_quit_mode, set_tray, tray, window as app_window,
};
use nsh_core::prelude::*;

use std::time::Duration;

/// Inline monochrome 22x22 M-viewfinder SVG template icon for the system tray.
/// Automatically rasterized at 16/24/32px ARGB32 `IconPixmap` on Linux StatusNotifierItem
/// (GNOME AppIndicator, KDE Plasma, Waybar, XFCE) and tinted white/black to match the panel.
const MSNIP_TRAY_ICON_URI: &str = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyMiIgaGVpZ2h0PSIyMiIgdmlld0JveD0iMCAwIDIyIDIyIiBmaWxsPSJub25lIj48cGF0aCBkPSJNMyA3VjVhMiAyIDAgMCAxIDItMmgyTTE1IDNoMmEyIDIgMCAwIDEgMiAydjJNMTkgMTV2MmEyIDIgMCAwIDEtMiAyaC0yTTcgMTlINWEyIDIgMCAwIDEtMi0ydi0yIiBzdHJva2U9IiMwMDAiIHN0cm9rZS13aWR0aD0iMiIgc3Ryb2tlLWxpbmVjYXA9InJvdW5kIiBzdHJva2UtbGluZWpvaW49InJvdW5kIi8+PHBhdGggZD0iTTcgMTVWNy41TDExIDEyTDE1IDcuNVYxNSIgc3Ryb2tlPSIjMDAwIiBzdHJva2Utd2lkdGg9IjIiIHN0cm9rZS1saW5lY2FwPSJyb3VuZCIgc3Ryb2tlLWxpbmVqb2luPSJyb3VuZCIvPjwvc3ZnPg==";

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::latex_panel::{LatexPanelState, latex_panel_window};
use crate::ocr_panel::{
    OcrPanelState, SilentOcrToastState, ocr_dual_pane_window, silent_ocr_toast_window,
};
use crate::pin_pool::{PIN_POOL_SLOTS, PinPoolStore, pin_window_slot};
use crate::settings::{SettingsTab, settings_center_view};
use crate::shelf::top_shelf_window;
use crate::theme_bridge::{ThemeSignals, runtime_capabilities, to_hsla};
use crate::toolbar::floating_dual_toolbar;

#[component]
pub fn App() -> impl IntoElement {
    let initial_cfg = ConfigStore::global().snapshot();
    let cfg = signal(initial_cfg.clone());
    let theme = ThemeSignals::new(cfg);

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

    let trigger_capture_instant = move |use_live: bool| {
        let desktop = if use_live {
            msnip_platform::capture_desktop()
        } else {
            msnip_platform::DesktopCapture::from_frame(msnip_platform::synthetic_demo_frame(
                1440, 900,
            ))
        };
        let next = CaptureSessionStore::global().reset_with_desktop(desktop, None);
        ui_state.set(next);
        overlay_open.set(true);
    };

    // When triggered from Settings or Top Shelf, hide MSnip's own UI first so it is
    // not captured in the frozen screenshot; Tray & Alt+A stay 0ms instant.
    // Restore whichever window we hid once the capture overlay closes.
    let restore_settings_after_capture = signal(false);
    let restore_shelf_after_capture = signal(false);
    let trigger_capture_from_ui = move |use_live: bool| {
        let had_ui = use_live && (settings_open.get() || shelf_open.get());
        if had_ui {
            if settings_open.get() {
                restore_settings_after_capture.set(true);
                settings_open.set(false);
            }
            if shelf_open.get() {
                restore_shelf_after_capture.set(true);
                shelf_open.set(false);
            }
            // `spawn` ties task cancellation to `Owner::current()`, which inside
            // a button press is the view node that is about to be unmounted when
            // Settings/Shelf closes. Spawn detached so hiding our UI never cancels
            // the delayed capture itself.
            Owner::detached().run(|| {
                spawn(async move {
                    timer(Duration::from_millis(110)).await;
                    trigger_capture_instant(true);
                });
            });
        } else {
            trigger_capture_instant(use_live);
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
                        restore_settings_after_capture.set(false);
                        settings_open.set(true);
                    }
                    if restore_shelf_after_capture.get() {
                        restore_shelf_after_capture.set(false);
                        shelf_open.set(true);
                    }
                });
            }
        }
    });

    // Auto-dismiss floating Toast HUD after the configured duration (default 2.0s).
    let toast_seq = stored(0u64);
    effect(move || {
        if toast_msg.get().is_some() {
            let seq = toast_seq.get().wrapping_add(1);
            toast_seq.replace(seq);
            let ms = (cfg.get().toast_duration_seconds.clamp(0.8, 8.0) * 1000.0).round() as u64;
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
    set_tray(
        tray()
            .icon(MSNIP_TRAY_ICON_URI)
            .tooltip("MSnip-RS · 左键区域截图 / 右键菜单")
            .on_click(move |_| trigger_capture_instant(true))
            .menu([
                MenuItem::new("区域截图 (Alt+A)").on_select(move || trigger_capture_instant(true)),
                MenuItem::new("打开高分测试场景").on_select(move || trigger_capture_instant(false)),
                MenuItem::separator(),
                MenuItem::new("顶部暂存架 (Alt+Q)")
                    .on_select(move || shelf_open.update(|v| *v = !*v)),
                MenuItem::new("显隐全部贴图 (Alt+T)")
                    .on_select(move || pins_hidden.update(|v| *v = !*v)),
                MenuItem::new("关闭全部贴图").on_select(move || {
                    pin_rev.set(PinPoolStore::global().close_all());
                }),
                MenuItem::separator(),
                MenuItem::new("偏好设置").on_select(move || settings_open.set(true)),
                MenuItem::new("退出 MSnip-RS").on_select(quit),
            ]),
    );

    // Global Shortcuts (`Alt+A` capture, `Alt+Q` shelf, `Alt+T` toggle pins)
    if initial_cfg.hotkeys_enabled {
        let cap_ans = register_global_shortcut("alt+a", move || trigger_capture_instant(true));
        let _shelf_ans = register_global_shortcut("alt+q", move || shelf_open.update(|v| *v = !*v));
        let _pins_ans = register_global_shortcut("alt+t", move || pins_hidden.update(|v| *v = !*v));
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
                trigger_capture_from_ui,
            )
        });

    // 3) 98pt Floating Top Shelf Panel
    let shelf_win = top_shelf_window(
        theme,
        shelf_open,
        history_rev,
        pin_rev,
        toast_msg,
        move || trigger_capture_from_ui(true),
        move || settings_open.set(true),
    );

    // 4) Non-focusing Floating Toast HUD (gives instant feedback even when Settings is closed)
    let toast_win = floating_toast_window(theme, toast_msg);

    // 4.5) M4 OCR Dual-Pane, Silent-Copy Progress Toast, and LaTeX Formula Panel
    let ocr_win = ocr_dual_pane_window(theme, lang, ocr_state, toast_msg, move |matches| {
        let style_pref = cfg.get().redaction_style;
        let next = CaptureSessionStore::global().apply_sensitive_redactions(&matches, style_pref);
        ui_state.set(next);
        toast_msg.set(Some(SharedString::from(format!(
            "已应用 {} 处敏感打码",
            matches.len()
        ))));
    });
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
    // 5) 8 On-Demand Floating Desktop Pin Window Slots
    root = root
        .child(shelf_win)
        .child(toast_win)
        .child(ocr_win)
        .child(silent_ocr_win)
        .child(latex_win);
    let edit_ui = signal(ToolbarUiState::default());
    for slot in 0..PIN_POOL_SLOTS {
        root = root.child(pin_window_slot(
            slot,
            theme,
            cfg,
            pin_rev,
            pins_hidden,
            edit_ui,
            toast_msg,
        ));
    }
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
        .default_size(size(px(340.0), px(44.0)))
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
                        .h(px(34.0))
                        .px_4()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .child(
                            text(move || toast_msg.get().unwrap_or_default())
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
