//! Root MSnip-RS NSH application mounting:
//! - 4-Tab Geek Settings Center (`WindowKind::Normal`)
//! - Fullscreen Frozen Capture Overlay (`WindowKind::Overlay`, `WindowLevel::ScreenSaver`)
//! - 98pt Compact Floating Top Shelf (`WindowKind::Panel`)
//! - 8 On-Demand Floating Desktop Pin Windows (`WindowKind::Panel`)
//! - System Tray + Global Shortcuts (`Alt+A` capture, `Alt+Q` top shelf, `Alt+T` toggle pins)

use msnip_core::{AppearanceMode, Rgba as CoreRgba, TopShelfTriggerMode};
use msnip_platform::{ConfigStore, DesktopEnvironmentInfo};
use nsh_core::desktop::{
    TitleBarOptions, TitleBarStyle, WindowAttributes, WindowKind, WindowLevel, WindowMode,
    WindowPointerEvents,
};
use nsh_core::element::desktop::{
    MenuItem, quit, register_global_shortcut, set_tray, tray, window as app_window,
};
use nsh_core::prelude::*;

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::pin_pool::{PIN_POOL_SLOTS, PinPoolStore, pin_window_slot};
use crate::settings::{SettingsTab, settings_center_view};
use crate::shelf::top_shelf_window;
use crate::theme_bridge::{ThemeSignals, runtime_capabilities, to_hsla};
use crate::toolbar::floating_dual_toolbar;

#[component]
pub fn App() -> impl IntoElement {
    let initial_cfg = ConfigStore::global().snapshot();
    let cfg = signal(initial_cfg.clone());
    let dark = signal(initial_cfg.appearance_mode != AppearanceMode::Light);
    let surface = signal(initial_cfg.surface_style);
    let theme = ThemeSignals { dark, surface };

    let settings_open = signal(true);
    let active_tab = signal(SettingsTab::General);
    let note_draft = signal(String::from("#4F90FF"));
    let overlay_open = signal(false);
    let shelf_open = signal(initial_cfg.top_shelf_trigger_mode == TopShelfTriggerMode::AlwaysShown);
    let pins_hidden = signal(false);
    let pin_rev = signal(PinPoolStore::global().revision());
    let history_rev = signal(1u64);
    let ui_state = signal(CaptureSessionStore::global().ui_snapshot());
    let toast_msg = signal(Option::<String>::None);
    let shortcut_status = signal(String::from("正在注册 Alt+A…"));
    let env_info = DesktopEnvironmentInfo::detect();
    let caps = runtime_capabilities();

    let trigger_capture = move |use_live: bool| {
        let frame = if use_live {
            msnip_platform::capture_primary_screen()
        } else {
            msnip_platform::synthetic_demo_frame(1440, 900)
        };
        let label = frame.source_label.clone();
        let next = CaptureSessionStore::global().reset_with_frame(frame, None);
        ui_state.set(next);
        overlay_open.set(true);
        toast_msg.set(Some(format!("已冻结画面 · {label}")));
    };

    // System Tray
    set_tray(
        tray()
            .tooltip("MSnip-RS")
            .menu([
                MenuItem::new("区域截图 (Alt+A)").on_select(move || trigger_capture(true)),
                MenuItem::new("打开高分测试场景").on_select(move || trigger_capture(false)),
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
    let cap_ans = register_global_shortcut("alt+a", move || trigger_capture(true));
    let _shelf_ans = register_global_shortcut("alt+q", move || shelf_open.update(|v| *v = !*v));
    let _pins_ans = register_global_shortcut("alt+t", move || pins_hidden.update(|v| *v = !*v));
    spawn(async move {
        let ok = cap_ans.await;
        shortcut_status.set(if ok {
            "Alt+A 已就绪".into()
        } else {
            "Alt+A 待系统授权或被占用".into()
        });
    });

    // 1) 4-Tab Geek Settings Center Window
    let mut main_attrs = WindowAttributes::default();
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.height = Some(px(46.0));
    main_attrs.title_bar = Some(tb);

    let main_win = app_window()
        .id("main")
        .kind(WindowKind::Normal)
        .title("MSnip-RS")
        .default_size(size(px(840.0), px(620.0)))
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
                trigger_capture,
            )
        });

    // 2) Fullscreen Frozen Capture Overlay Window
    let mut ov_attrs = WindowAttributes::default();
    ov_attrs.level = Some(WindowLevel::ScreenSaver);
    ov_attrs.pointer_events = Some(WindowPointerEvents::Auto);
    ov_attrs.transparent = Some(true);
    ov_attrs.shadow = Some(false);
    ov_attrs.close_on_escape = Some(false);
    ov_attrs.activate = Some(true);

    let overlay_win = app_window()
        .id("capture-overlay")
        .kind(WindowKind::Overlay)
        .title("MSnip Capture Overlay")
        .default_mode(WindowMode::FullScreen)
        .attributes(ov_attrs)
        .open(overlay_open)
        .on_open_change(move |e| overlay_open.set(e.open))
        .content(move || {
            capture_overlay_view(
                theme,
                ui_state,
                overlay_open,
                pin_rev,
                pins_hidden,
                history_rev,
                toast_msg,
            )
        });

    // 3) 98pt Floating Top Shelf Panel
    let shelf_win = top_shelf_window(
        theme,
        shelf_open,
        history_rev,
        pin_rev,
        toast_msg,
        move || trigger_capture(true),
        move || settings_open.set(true),
    );

    // 4) 8 On-Demand Floating Desktop Pin Window Slots
    let mut root = view().child(main_win).child(overlay_win).child(shelf_win);
    for slot in 0..PIN_POOL_SLOTS {
        root = root.child(pin_window_slot(slot, theme, pin_rev, pins_hidden, toast_msg));
    }
    root
}

fn capture_overlay_view(
    theme: ThemeSignals,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    history_rev: Signal<u64>,
    toast_msg: Signal<Option<String>>,
) -> impl IntoElement {
    view()
        .flex_1()
        .relative()
        .bg(to_hsla(CoreRgba(0x00000000)))
        .child(
            native("msnip.surface")
                .prop("sessionRev", move || serde_json::json!(ui_state.get().revision))
                .prop("frameGen", move || serde_json::json!(ui_state.get().frame_gen))
                .on_native_event(move |ev: &NativeEvent| match ev.name.as_ref() {
                    "sync" => {
                        ui_state.set(CaptureSessionStore::global().ui_snapshot());
                    }
                    "close" => {
                        if let Some(msg) = ev.data.get("toast").and_then(|v| v.as_str()) {
                            toast_msg.set(Some(msg.to_owned()));
                        }
                        if ev.data.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false) {
                            pins_hidden.set(false);
                            pin_rev.set(PinPoolStore::global().revision());
                        }
                        history_rev.update(|v| *v = v.wrapping_add(1));
                        overlay_open.set(false);
                    }
                    "toast" => {
                        if let Some(msg) = ev.data.get("text").and_then(|v| v.as_str()) {
                            toast_msg.set(Some(msg.to_owned()));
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
            ui_state,
            overlay_open,
            pin_rev,
            pins_hidden,
            history_rev,
            toast_msg,
        ))
}
