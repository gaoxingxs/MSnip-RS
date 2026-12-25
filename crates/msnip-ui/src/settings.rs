//! 4-Tab Geek Settings Center (`常规` / `快捷键` / `AI 与翻译` / `关于`)
//! with live Carbon Dark / Daylight Porcelain × Classic / Frosted / Liquid Glass
//! switching, instant 3-language (`简体中文` / `繁體中文` / `English`) i18n, and
//! atomic persistence via `ConfigStore::global()`.

use msnip_core::{
    AppConfig, AppearanceMode, CaptureExportFormat, CaptureHistoryLimitPolicy, InterfaceLanguage,
    MSnipL10n, ResolvedLanguage, SurfaceStyle, ToastDurationPolicy,
    TopShelfTriggerMode,
};
use msnip_platform::{CaptureHistoryRing, ConfigStore, DesktopEnvironmentInfo};
use nsh_core::desktop::{WindowControl, WindowMode};
use nsh_core::element::desktop::current_window;
use nsh_core::element::{ImageSrc, input, scroll};
use nsh_core::prelude::*;

use crate::pin_pool::PinPoolStore;
use crate::settings_tabs::{
    about_tab, ai_tab, fmt_btn, lang_btn, row_label, section_title, shelf_mode_btn,
    shortcuts_tab, tab_pill,
};
use crate::theme_bridge::{
    RuntimeCapabilities, ThemeSignals, blurred_desktop_src, geek_card,
    has_blurred_desktop, refresh_blurred_desktop, to_hsla,
};
use crate::ui::{
    ButtonSize, ButtonVariant, Icon, icon_button, pill_button, primary_button, segmented,
    segmented_track,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Shortcuts,
    AiTranslate,
    About,
}

#[allow(clippy::too_many_arguments)]
pub fn settings_center_view(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    tab: Signal<SettingsTab>,
    note_draft: Signal<String>,
    env_info: DesktopEnvironmentInfo,
    caps: RuntimeCapabilities,
    shortcut_status: Signal<SharedString>,
    toast_msg: Signal<Option<SharedString>>,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    shelf_open: Signal<bool>,
    history_rev: Signal<u64>,
    trigger_capture: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    let lang = move || {
        let sys = std::env::var("LANG").ok();
        cfg.get().language.resolve(sys.as_deref())
    };

    view()
        .relative()
        .flex_1()
        .flex_col()
        .bg(move || to_hsla(theme.geek().window_bg))
        // Non-Classic modes put a blurred live desktop picture behind the glass
        // cards and translucent titlebar (compositor blur is unavailable here).
        .child(when(
            move || theme.surface() != SurfaceStyle::Classic,
            move || blurred_desktop_layer(theme),
        ))
        // Custom 46pt draggable titlebar with 4 Geek tabs + sleek custom window controls
        .child(
            view()
                .h(px(46.0))
                .pl_4()
                .pr_3()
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
                                .bg(move || to_hsla(theme.geek().window_dot)),
                        )
                        .child(
                            text("MSnip-RS")
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        ),
                )
                .child(
                    segmented_track(theme)
                        .window_drag(false)
                        .child(tab_pill(theme, lang, "常规", SettingsTab::General, tab))
                        .child(tab_pill(theme, lang, "快捷键", SettingsTab::Shortcuts, tab))
                        .child(tab_pill(theme, lang, "AI 与翻译", SettingsTab::AiTranslate, tab))
                        .child(tab_pill(theme, lang, "关于", SettingsTab::About, tab)),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .window_drag(false)
                        .child(primary_button(
                            theme,
                            move || MSnipL10n::tr(lang(), "区域截图"),
                            move || trigger_capture(true),
                        ))
                        .child(
                            view()
                                .w(px(1.0))
                                .h(px(16.0))
                                .mx_1()
                                .bg(move || to_hsla(theme.geek().divider)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(win_ctrl_btn(theme, Icon::Minus, "最小化", WindowControl::Minimize))
                                .child(win_ctrl_btn(theme, Icon::Square, "最大化", WindowControl::Maximize))
                                .child(win_ctrl_btn(theme, Icon::X, "关闭", WindowControl::Close)),
                        ),
                ),
        )
        // Main scrollable content area
        .child(
            scroll()
                .flex_1()
                .child(
                    view()
                        .p_5()
                        .gap_3()
                        .flex_col()
                        .child(when(
                            move || tab.get() == SettingsTab::General,
                            move || {
                                general_tab(
                                    theme,
                                    cfg,
                                    lang,
                                    note_draft,
                                    pin_rev,
                                    pins_hidden,
                                    shelf_open,
                                    history_rev,
                                    toast_msg,
                                    trigger_capture,
                                )
                            },
                        ))
                        .child(when(
                            move || tab.get() == SettingsTab::Shortcuts,
                            move || shortcuts_tab(theme, lang, shortcut_status),
                        ))
                        .child(when(
                            move || tab.get() == SettingsTab::AiTranslate,
                            move || ai_tab(theme, cfg, lang, toast_msg),
                        ))
                        .child(when(
                            move || tab.get() == SettingsTab::About,
                            move || {
                                about_tab(theme, lang, env_info.clone(), caps.clone(), cfg, toast_msg)
                            },
                        ))
                        // Bottom floating Toast bar
                        .child(when(
                            move || toast_msg.get().is_some(),
                            move || {
                                let msg = toast_msg
                                    .get()
                                    .unwrap_or_else(|| SharedString::from(""));
                                view()
                                    .px_4()
                                    .py_2()
                                    .rounded(px(11.0))
                                    .border_curve(BorderCurve::Continuous)
                                    .border_1()
                                    .border_color(move || to_hsla(theme.geek().border_strong))
                                    .bg(move || to_hsla(theme.geek().card_bg))
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .transition_all()
                                    .duration(200.0)
                                    .child(
                                        text(msg)
                                            .text_size(px(12.0))
                                            .text_color(move || to_hsla(theme.geek().ink_primary)),
                                    )
                                    .child(pill_button(
                                        theme,
                                        move || MSnipL10n::tr(lang(), "关闭"),
                                        false,
                                        move || toast_msg.set(None),
                                    ))
                            },
                        )),
                ),
        )
}

fn win_ctrl_btn(
    theme: ThemeSignals,
    glyph: Icon,
    label: &'static str,
    control: WindowControl,
) -> impl IntoElement {
    // Use Ghost like the other window controls: Danger's resting icon color is
    // `on_accent` (white) on a clear background, which is invisible on light themes.
    icon_button(
        theme,
        ButtonVariant::Ghost,
        ButtonSize::IconSmall,
        glyph,
        move || label.to_owned(),
        move || {
            let win = current_window();
            match control {
                WindowControl::Minimize => win.minimize(),
                WindowControl::Maximize => {
                    let maximized = matches!(
                        win.state().map(|s| s.mode),
                        Some(WindowMode::Maximized)
                    );
                    win.set_mode(if maximized {
                        WindowMode::Normal
                    } else {
                        WindowMode::Maximized
                    });
                }
                WindowControl::Close => win.close(),
            }
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn general_tab(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    note_draft: Signal<String>,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    shelf_open: Signal<bool>,
    history_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
    trigger_capture: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap_3()
        // Card 1: Appearance, Surface & 3-Language i18n
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_3()
                .flex_col()
                .child(section_title(theme, move || MSnipL10n::tr(lang(), "外观与质感")))
                .child(
                    settings_row()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "界面外观")))
                        .child(
                            segmented_track(theme)
                                .child(segmented(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "暗黑"),
                                    move || cfg.get().appearance_mode == AppearanceMode::Dark,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.appearance_mode = AppearanceMode::Dark;
                                        }));
                                    },
                                ))
                                .child(segmented(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "明亮"),
                                    move || cfg.get().appearance_mode == AppearanceMode::Light,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.appearance_mode = AppearanceMode::Light;
                                        }));
                                    },
                                ))
                                .child(segmented(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "跟随系统"),
                                    move || cfg.get().appearance_mode == AppearanceMode::System,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.appearance_mode = AppearanceMode::System;
                                        }));
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "表面材质")))
                        .child(
                            segmented_track(theme)
                                .child(segmented(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "经典"),
                                    move || cfg.get().surface_style == SurfaceStyle::Classic,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.surface_style = SurfaceStyle::Classic;
                                        }));
                                    },
                                ))
                                .child(segmented(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "磨砂"),
                                    move || cfg.get().surface_style == SurfaceStyle::Frosted,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.surface_style = SurfaceStyle::Frosted;
                                        }));
                                    },
                                ))
                                .child(segmented(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "液态玻璃"),
                                    move || cfg.get().surface_style == SurfaceStyle::LiquidGlass,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.surface_style = SurfaceStyle::LiquidGlass;
                                        }));
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "界面语言")))
                        .child(
                            segmented_track(theme)
                                .child(lang_btn(theme, cfg, "简体", InterfaceLanguage::ZhHans))
                                .child(lang_btn(theme, cfg, "繁體", InterfaceLanguage::ZhHant))
                                .child(lang_btn(theme, cfg, "EN", InterfaceLanguage::En)),
                        ),
                ),
        )
        // Card 2: Capture, Export, History Ring & Top Shelf
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_3()
                .flex_col()
                .child(section_title(theme, move || MSnipL10n::tr(lang(), "截屏与导出")))
                .child(
                    settings_row()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "导出图片格式")))
                        .child(
                            segmented_track(theme)
                                .child(fmt_btn(theme, cfg, "PNG", CaptureExportFormat::Png))
                                .child(fmt_btn(theme, cfg, "JPG", CaptureExportFormat::Jpeg))
                                .child(fmt_btn(theme, cfg, "WebP", CaptureExportFormat::Webp)),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || {
                            MSnipL10n::tr(lang(), "历史截图保留数")
                        }))
                        .child(
                            segmented_track(theme)
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Minus,
                                    || "减少历史保留数（步长 5）".into(),
                                    move || {
                                        let next = CaptureHistoryLimitPolicy::stepped(
                                            cfg.get().capture_history_limit,
                                            -1,
                                        );
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.capture_history_limit = next;
                                        }));
                                        CaptureHistoryRing::global().update_max_count(next);
                                        history_rev.update(|v| *v = v.wrapping_add(1));
                                    },
                                ))
                                .child(
                                    view().w(px(42.0)).flex_none().flex_row().justify_center().child(
                                        text(move || {
                                            format!("{}", cfg.get().capture_history_limit)
                                        })
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                                    ),
                                )
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Plus,
                                    || "增加历史保留数（步长 5）".into(),
                                    move || {
                                        let next = CaptureHistoryLimitPolicy::stepped(
                                            cfg.get().capture_history_limit,
                                            1,
                                        );
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.capture_history_limit = next;
                                        }));
                                        CaptureHistoryRing::global().update_max_count(next);
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "提示停留秒数")))
                        .child(
                            segmented_track(theme)
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Minus,
                                    || "减少提示停留时间".into(),
                                    move || {
                                        let next = ToastDurationPolicy::stepped(
                                            cfg.get().toast_duration_seconds,
                                            -1,
                                        );
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.toast_duration_seconds = next;
                                        }));
                                    },
                                ))
                                .child(
                                    view().w(px(42.0)).flex_none().flex_row().justify_center().child(
                                        text(move || {
                                            format!("{:.1}s", cfg.get().toast_duration_seconds)
                                        })
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                                    ),
                                )
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Plus,
                                    || "增加提示停留时间".into(),
                                    move || {
                                        let next = ToastDurationPolicy::stepped(
                                            cfg.get().toast_duration_seconds,
                                            1,
                                        );
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.toast_duration_seconds = next;
                                        }));
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "顶部暂存架")))
                        .child(
                            segmented_track(theme)
                                .child(shelf_mode_btn(
                                    theme,
                                    cfg,
                                    lang,
                                    "悬停展开",
                                    TopShelfTriggerMode::TopEdgeHover,
                                ))
                                .child(shelf_mode_btn(
                                    theme,
                                    cfg,
                                    lang,
                                    "快捷键切换",
                                    TopShelfTriggerMode::ManualOnly,
                                ))
                                .child(shelf_mode_btn(
                                    theme,
                                    cfg,
                                    lang,
                                    "常驻显示",
                                    TopShelfTriggerMode::AlwaysShown,
                                )),
                        ),
                ),
        )
        // Card 3: Quick Actions (Capture / Demo / Shelf / Pin Note or Color / Toggle Pins)
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_3()
                .flex_col()
                .child(section_title(theme, move || MSnipL10n::tr(lang(), "快捷启动")))
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(pill_button(
                            theme,
                            || "合成测试场景".into(),
                            false,
                            move || trigger_capture(false),
                        ))
                        .child(pill_button(
                            theme,
                            move || MSnipL10n::tr(lang(), "顶部暂存架开关"),
                            false,
                            move || shelf_open.update(|v| *v = !*v),
                        ))
                        .child(pill_button(
                            theme,
                            move || {
                                let _ = pin_rev.get();
                                let n = PinPoolStore::global().active_count();
                                format!("{} ({n})", MSnipL10n::tr(lang(), "显隐全部贴图"))
                            },
                            false,
                            move || pins_hidden.update(|v| *v = !*v),
                        )),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            input()
                                .flex_1()
                                .h(px(28.0))
                                .px_2()
                                .rounded(px(6.0))
                                .bg(move || to_hsla(theme.geek().input_bg))
                                .text_color(move || to_hsla(theme.geek().ink_primary))
                                .text_size(px(12.0))
                                .placeholder("输入 #4F90FF 色值或文本/代码一键生成桌面贴图")
                                .value(move || note_draft.get())
                                .on_change(move |v: &str| note_draft.set(v.to_owned())),
                        )
                        .child(primary_button(
                            theme,
                            move || MSnipL10n::tr(lang(), "贴图"),
                            move || {
                                let raw = note_draft.get();
                                let glow = cfg.get().pin_glow_strength;
                                spawn(async move {
                                    let res = blocking(move || {
                                        PinPoolStore::global().add_pin_from_text(&raw, glow)
                                    })
                                    .await
                                    .unwrap_or_else(|e| {
                                        log::warn!("pin text task failed: {e}");
                                        None
                                    });
                                    if let Some((_, rev, label)) = res {
                                        pins_hidden.set(false);
                                        pin_rev.set(rev);
                                        toast_msg.set(Some(SharedString::from(label)));
                                    } else {
                                        toast_msg.set(Some(SharedString::from(
                                            "请输入非空文本或 #RRGGBB 色值",
                                        )));
                                    }
                                });
                            },
                        )),
                ),
        )
}

fn settings_row() -> View {
    view()
        .h(px(40.0))
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
}

fn blurred_desktop_layer(theme: ThemeSignals) -> impl IntoElement {
    let rev = signal(0u64);
    let started = signal(false);
    if !started.get() {
        started.set(true);
        spawn(async move {
            let _ = blocking(|| {
                if !has_blurred_desktop() {
                    refresh_blurred_desktop();
                }
            })
            .await;
            rev.update(|v| *v += 1);
        });
    }
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .overflow_hidden()
        .child(when(
            move || {
                rev.get();
                has_blurred_desktop()
            },
            move || {
                image(move || {
                    rev.get();
                    blurred_desktop_src()
                        .unwrap_or_else(|| ImageSrc::rgba(1, 1, [240, 244, 250, 255]))
                })
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(0.0))
                .object_fit(ResizeMode::Cover)
            },
        ))
        // Ambient optical color wash over the blurred desktop so glass cards have
        // smooth colored light gradients to refract (rather than flat white).
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(0.0))
                .bg_linear_to_br()
                .gradient_from(move || {
                    to_hsla(if theme.dark() {
                        msnip_core::Rgba::new(44, 92, 190, 120)
                    } else {
                        msnip_core::Rgba::new(175, 214, 255, 110)
                    })
                })
                .gradient_via(move || {
                    to_hsla(if theme.dark() {
                        msnip_core::Rgba::new(26, 32, 54, 90)
                    } else {
                        msnip_core::Rgba::new(255, 255, 255, 50)
                    })
                })
                .gradient_to(move || {
                    to_hsla(if theme.dark() {
                        msnip_core::Rgba::new(112, 68, 175, 115)
                    } else {
                        msnip_core::Rgba::new(218, 205, 255, 110)
                    })
                }),
        )
}
