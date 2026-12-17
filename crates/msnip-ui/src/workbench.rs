//! M1 Verification Workbench, Fullscreen Frozen Capture Overlay, Dual-Layer
//! Porcelain/Glass Floating Toolbar, Toast HUD, System Tray, and Global Shortcut.

use msnip_core::{Rgba as CoreRgba, SurfaceStyle};
use msnip_platform::DesktopEnvironmentInfo;
use nsh_core::desktop::{
    TitleBarOptions, TitleBarStyle, WindowAttributes, WindowKind, WindowLevel, WindowMode,
    WindowPointerEvents,
};
use nsh_core::element::desktop::{
    MenuItem, quit, register_global_shortcut, set_tray, tray, window as app_window,
};
use nsh_core::prelude::*;

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::theme_bridge::{ThemeSignals, geek_card, runtime_capabilities, to_hsla};
use crate::toolbar::floating_dual_toolbar;

#[component]
pub fn App() -> impl IntoElement {
    let dark = signal(true);
    let surface = signal(SurfaceStyle::Classic);
    let theme = ThemeSignals { dark, surface };

    let overlay_open = signal(false);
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
                MenuItem::new("截屏与圈记 (Alt+A)").on_select(move || trigger_capture(true)),
                MenuItem::new("合成高分场景（测试吸附/标注）")
                    .on_select(move || trigger_capture(false)),
                MenuItem::separator(),
                MenuItem::new("退出 MSnip-RS").on_select(quit),
            ]),
    );

    // Global Shortcut (`alt+a` mirrors MSnip's `⌥A`)
    let shortcut_answer = register_global_shortcut("alt+a", move || trigger_capture(true));
    spawn(async move {
        let ok = shortcut_answer.await;
        shortcut_status.set(if ok {
            "Alt+A 已注册（系统热键就绪）".into()
        } else {
            "Alt+A 待桌面 Portal 授权或已被占用".into()
        });
    });

    // Main Workbench Window
    let mut main_attrs = WindowAttributes::default();
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.height = Some(px(44.0));
    main_attrs.title_bar = Some(tb);

    let main_win = app_window()
        .id("main")
        .kind(WindowKind::Normal)
        .title("MSnip-RS")
        .default_size(size(px(820.0), px(580.0)))
        .attributes(main_attrs)
        .content(move || {
            workbench_view(
                theme,
                env_info.clone(),
                caps.clone(),
                shortcut_status,
                toast_msg,
                trigger_capture,
            )
        });

    // Fullscreen Frozen Capture Overlay Window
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
        .content(move || capture_overlay_view(theme, ui_state, overlay_open, toast_msg));

    view().child(main_win).child(overlay_win)
}

fn workbench_view(
    theme: ThemeSignals,
    env_info: DesktopEnvironmentInfo,
    caps: crate::theme_bridge::RuntimeCapabilities,
    shortcut_status: Signal<String>,
    toast_msg: Signal<Option<String>>,
    trigger_capture: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    let dark = theme.dark;
    let surface = theme.surface;

    view()
        .flex_1()
        .flex_col()
        .bg(move || to_hsla(theme.geek().window_bg))
        .child(
            view()
                .h(px(44.0))
                .px_5()
                .flex_row()
                .items_center()
                .justify_between()
                .border_b(px(1.0))
                .border_color(move || to_hsla(theme.geek().divider))
                .bg(move || to_hsla(theme.geek().bar_bg))
                .window_drag(true)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            view()
                                .size(px(10.0))
                                .rounded_full()
                                .bg(to_hsla(CoreRgba(0xFA3D59FF))),
                        )
                        .child(
                            text("MSnip-RS")
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        )
                        .child(
                            text("M1 · 12 工具圈记 + WYSIWYG 渲染 + 智能剪贴板")
                                .text_size(px(12.0))
                                .text_color(move || to_hsla(theme.geek().ink_muted)),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .window_drag(false)
                        .child(geek_pill_button(
                            theme,
                            move || if dark.get() { "Carbon Dark" } else { "Daylight Porcelain" },
                            false,
                            move || dark.update(|v| *v = !*v),
                        )),
                ),
        )
        .child(
            view()
                .flex_1()
                .p_5()
                .gap_4()
                .flex_col()
                .child(
                    geek_card(theme, 11.5)
                        .p_4()
                        .gap_3()
                        .flex_col()
                        .child(
                            text("界面质感")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .p_1()
                                .gap_1()
                                .rounded(px(8.0))
                                .border_curve(BorderCurve::Continuous)
                                .bg(move || to_hsla(theme.geek().seg_track_bg))
                                .child(segment_item(
                                    theme,
                                    "Classic 经典烤瓷",
                                    move || surface.get() == SurfaceStyle::Classic,
                                    move || surface.set(SurfaceStyle::Classic),
                                ))
                                .child(segment_item(
                                    theme,
                                    "Frosted 喷砂亚克力",
                                    move || surface.get() == SurfaceStyle::Frosted,
                                    move || surface.set(SurfaceStyle::Frosted),
                                ))
                                .child(segment_item(
                                    theme,
                                    "Liquid Glass 液态玻璃",
                                    move || surface.get() == SurfaceStyle::LiquidGlass,
                                    move || surface.set(SurfaceStyle::LiquidGlass),
                                )),
                        ),
                )
                .child(
                    geek_card(theme, 11.5)
                        .p_4()
                        .gap_3()
                        .flex_col()
                        .child(
                            text("截屏与圈记工作流")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap_3()
                                .child(primary_cta_button(
                                    theme,
                                    "冻结桌面截屏 (Alt+A)",
                                    move || trigger_capture(true),
                                ))
                                .child(geek_pill_button(
                                    theme,
                                    || "打开高分测试场景",
                                    false,
                                    move || trigger_capture(false),
                                )),
                        ),
                )
                .child(
                    geek_card(theme, 11.5)
                        .p_4()
                        .gap_2()
                        .flex_col()
                        .child(
                            text("运行环境")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        )
                        .child(probe_row(
                            theme,
                            "系统与会话",
                            format!(
                                "{} · {} · {}",
                                env_info.os, env_info.desktop_name, env_info.session_type
                            ),
                            true,
                        ))
                        .child(probe_row(
                            theme,
                            "像素画布与渲染管线",
                            if caps.surface_registered {
                                "msnip.surface + tiny-skia WYSIWYG + GTK4 多 MIME 剪贴板".into()
                            } else {
                                "未注册".into()
                            },
                            caps.surface_registered,
                        ))
                        .child(probe_row(
                            theme,
                            "Wayland Layer-Shell",
                            format!(
                                "动态库: {} · 合成器协议: {}",
                                if caps.layer_shell_loaded { "已加载" } else { "未找到" },
                                if caps.layer_shell_supported { "支持" } else { "回退全屏" }
                            ),
                            caps.layer_shell_loaded,
                        ))
                        .child(probe_row_reactive(theme, "全局热键 (Alt+A)", shortcut_status)),
                )
                .child(when(
                    move || toast_msg.get().is_some(),
                    move || {
                        let msg = toast_msg.get().unwrap_or_default();
                        view()
                            .px_4()
                            .py_2()
                            .rounded(px(12.0))
                            .border_curve(BorderCurve::Continuous)
                            .border_1()
                            .border_color(move || to_hsla(theme.geek().border_strong))
                            .bg(move || to_hsla(theme.geek().card_bg))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .transition_all()
                            .duration(220.0)
                            .ease_bezier(0.16, 1.0, 0.30, 1.0)
                            .child(
                                text(msg)
                                    .text_size(px(12.5))
                                    .text_color(move || to_hsla(theme.geek().ink_primary)),
                            )
                            .child(geek_pill_button(
                                theme,
                                || "关闭",
                                false,
                                move || toast_msg.set(None),
                            ))
                    },
                )),
        )
}

fn capture_overlay_view(
    theme: ThemeSignals,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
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
        .child(floating_dual_toolbar(theme, ui_state, overlay_open, toast_msg))
}

fn segment_item(
    theme: ThemeSignals,
    label: &'static str,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .flex_1()
        .h(px(28.0))
        .rounded(px(6.0))
        .border_curve(BorderCurve::Continuous)
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .bg(move || {
            if selected() {
                to_hsla(theme.geek().seg_active_bg)
            } else {
                to_hsla(CoreRgba(0x00000000))
            }
        })
        .transition_all()
        .duration(180.0)
        .ease_spring(Spring {
            stiffness: 520.0,
            damping: 38.0,
            mass: 1.0,
            velocity: None,
            frame_rate: None,
        })
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if selected() {
                        to_hsla(theme.geek().ink_primary)
                    } else {
                        to_hsla(theme.geek().ink_secondary)
                    }
                }),
        )
}

fn geek_pill_button<F: Fn() -> &'static str + 'static>(
    theme: ThemeSignals,
    label: F,
    emphasized: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(28.0))
        .px_3()
        .rounded(px(7.0))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || {
            if emphasized {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(theme.geek().control_bg)
            }
        })
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .transition_colors()
        .duration(120.0)
        .active(|s| s.scale(0.97))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

fn primary_cta_button(
    theme: ThemeSignals,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(28.0))
        .px_3()
        .rounded(px(6.0))
        .border_curve(BorderCurve::Continuous)
        .bg(move || to_hsla(theme.ui().cta_top))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .transition()
        .duration(120.0)
        .active(|s| s.scale(0.97))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(white()),
        )
}

fn probe_row(theme: ThemeSignals, key: &'static str, val: String, ok: bool) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .py_1()
        .child(
            text(key)
                .text_size(px(12.0))
                .text_color(move || to_hsla(theme.geek().ink_secondary)),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    view()
                        .size(px(7.0))
                        .rounded_full()
                        .bg(move || {
                            let g = theme.geek();
                            to_hsla(if ok { g.emerald } else { g.amber })
                        }),
                )
                .child(
                    text(val)
                        .text_size(px(12.0))
                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                ),
        )
}

fn probe_row_reactive(
    theme: ThemeSignals,
    key: &'static str,
    val: Signal<String>,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .py_1()
        .child(
            text(key)
                .text_size(px(12.0))
                .text_color(move || to_hsla(theme.geek().ink_secondary)),
        )
        .child(
            text(move || val.get())
                .text_size(px(12.0))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}
