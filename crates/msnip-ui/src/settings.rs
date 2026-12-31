//! 4-Tab Geek Settings Center (`常规` / `快捷键` / `识别与隐私` / `关于`)
//! with live Carbon Dark / Daylight Porcelain × Classic / Frosted / Liquid Glass
//! switching, instant 3-language (`简体中文` / `繁體中文` / `English`) i18n, and
//! atomic persistence via `ConfigStore::global()`.

use msnip_core::{
    AppConfig, AppearanceMode, CaptureExportFormat, CaptureHistoryLimitPolicy, ColorCopyFormat,
    InterfaceLanguage, MSnipL10n, ResolvedLanguage, SurfaceStyle, ToastDurationPolicy,
    TopShelfTriggerMode,
};
use msnip_platform::{CaptureError, CaptureHistoryRing, ConfigStore, DesktopEnvironmentInfo};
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
    segmented_track, text_button,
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
    dev_mode: bool,
    capture_error: Signal<Option<CaptureError>>,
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
                        .child(tab_pill(theme, lang, "识别与隐私", SettingsTab::AiTranslate, tab))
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
                                    dev_mode,
                                    capture_error,
                                )
                            },
                        ))
                        .child(when(
                            move || tab.get() == SettingsTab::Shortcuts,
                            move || shortcuts_tab(theme, lang, shortcut_status, cfg),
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
fn color_fmt_btn(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    label: &'static str,
    target: ColorCopyFormat,
) -> impl IntoElement {
    segmented(
        theme,
        move || label.to_owned(),
        move || cfg.get().color_copy_format == target,
        move || {
            cfg.set(ConfigStore::global().update(|c| c.color_copy_format = target));
        },
    )
}

fn capture_error_card(
    theme: ThemeSignals,
    capture_error: Signal<Option<CaptureError>>,
    toast_msg: Signal<Option<SharedString>>,
    trigger_capture: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    geek_card(theme, 11.5)
        .p_4()
        .gap_3()
        .flex_col()
        .border_color(move || to_hsla(theme.geek().danger))
        .child(section_title(theme, move || "抓屏失败 · 环境排障引导".to_owned()))
        .child(
            text(move || {
                capture_error
                    .get()
                    .map(|e| e.guidance_text())
                    .unwrap_or_default()
            })
            .w_full()
            .text_size(px(12.0))
            .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(when(
                    move || {
                        capture_error
                            .get()
                            .is_some_and(|e| !e.install_command.trim().is_empty())
                    },
                    move || {
                        pill_button(
                            theme,
                            || "一键安装抓屏工具".into(),
                            true,
                            move || {
                                if let Some(cmd) =
                                    capture_error.get_untracked().map(|e| e.install_command)
                                {
                                    toast_msg.set(Some(SharedString::from(
                                        "正在安装抓屏工具，请在系统授权窗口确认…",
                                    )));
                                    spawn(async move {
                                        let msg = match blocking(move || {
                                            msnip_platform::install_packages_one_click(&cmd)
                                        })
                                        .await
                                        {
                                            Ok(res) => res.unwrap_or_else(|e| e),
                                            Err(e) => format!("安装任务失败: {e}"),
                                        };
                                        toast_msg.set(Some(SharedString::from(msg)));
                                    });
                                }
                            },
                        )
                    },
                ))
                .child(pill_button(
                    theme,
                    || "复制排障信息".into(),
                    false,
                    move || {
                        if let Some(err) = capture_error.get_untracked() {
                            let text = err.guidance_text();
                            let ok = msnip_platform::write_text_clipboard(&text).is_ok();
                            toast_msg.set(Some(SharedString::from(if ok {
                                "已复制完整抓屏排障信息"
                            } else {
                                "复制失败，请直接选中上方文本复制"
                            })));
                        }
                    },
                ))
                .child(primary_button(
                    theme,
                    || "重试区域截图".into(),
                    move || trigger_capture(true),
                ))
                .child(pill_button(
                    theme,
                    || "关闭提示".into(),
                    false,
                    move || capture_error.set(None),
                )),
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
    dev_mode: bool,
    capture_error: Signal<Option<CaptureError>>,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap_3()
        .child(when(
            move || capture_error.get().is_some(),
            move || capture_error_card(theme, capture_error, toast_msg, trigger_capture),
        ))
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
                        .child(row_label(theme, move || "取色色值格式".to_owned()))
                        .child(
                            segmented_track(theme)
                                .child(color_fmt_btn(theme, cfg, "HEX", ColorCopyFormat::Hex))
                                .child(color_fmt_btn(theme, cfg, "RGB", ColorCopyFormat::Rgb))
                                .child(color_fmt_btn(theme, cfg, "HSL", ColorCopyFormat::Hsl))
                                .child(color_fmt_btn(theme, cfg, "HSV", ColorCopyFormat::Hsv)),
                        ),
                )
                // Save directory picker (Quick Save & default Save Dialog folder).
                .child(
                    settings_row()
                        .child(row_label(theme, move || "默认保存目录".to_owned()))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    text(move || {
                                        msnip_platform::resolved_save_directory(&cfg.get())
                                            .to_string_lossy()
                                            .into_owned()
                                    })
                                    .w(px(240.0))
                                    .text_size(px(11.5))
                                    .text_color(move || to_hsla(theme.geek().ink_secondary)),
                                )
                                .child(text_button(
                                    theme,
                                    ButtonVariant::Secondary,
                                    ButtonSize::Toolbar,
                                    || "选择…".to_owned(),
                                    move || {
                                        Owner::detached().run(|| {
                                            spawn(async move {
                                                let cur = msnip_platform::resolved_save_directory(&cfg.get_untracked());
                                                let res = nsh_core::file_dialog::FileDialog::new()
                                                    .title("选择截图保存目录")
                                                    .directory(cur)
                                                    .open_folder()
                                                    .await;
                                                if let Ok(Some(dir)) = res {
                                                    let next = ConfigStore::global().update(|c| {
                                                        c.last_save_directory = Some(dir.to_string_lossy().into_owned());
                                                    });
                                                    cfg.set(next);
                                                }
                                            });
                                        });
                                    },
                                ))
                                .child(text_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::Toolbar,
                                    || "默认".to_owned(),
                                    move || {
                                        let next = ConfigStore::global().update(|c| {
                                            c.last_save_directory = None;
                                        });
                                        cfg.set(next);
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || "截图包含鼠标指针".to_owned()))
                        .child(
                            segmented_track(theme)
                                .child(segmented(
                                    theme,
                                    || "不包含".to_owned(),
                                    move || !cfg.get().capture_include_cursor,
                                    move || {
                                        msnip_platform::set_capture_include_cursor(false);
                                        cfg.set(ConfigStore::global().update(|c| c.capture_include_cursor = false));
                                    },
                                ))
                                .child(segmented(
                                    theme,
                                    || "包含指针".to_owned(),
                                    move || cfg.get().capture_include_cursor,
                                    move || {
                                        msnip_platform::set_capture_include_cursor(true);
                                        cfg.set(ConfigStore::global().update(|c| c.capture_include_cursor = true));
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || "延时截图默认时长".to_owned()))
                        .child(
                            segmented_track(theme)
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Minus,
                                    || "减少延时时长".into(),
                                    move || {
                                        let next = (cfg.get_untracked().delay_seconds - 0.5).max(0.5);
                                        cfg.set(ConfigStore::global().update(|c| c.delay_seconds = next));
                                    },
                                ))
                                .child(
                                    text(move || format!("{:.1}s", cfg.get().delay_seconds))
                                        .w(px(44.0))
                                        .text_center()
                                        .text_size(px(11.5))
                                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                                )
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Plus,
                                    || "增加延时时长".into(),
                                    move || {
                                        let next = (cfg.get_untracked().delay_seconds + 0.5).min(30.0);
                                        cfg.set(ConfigStore::global().update(|c| c.delay_seconds = next));
                                    },
                                )),
                        ),
                )
                .child(
                    settings_row()
                        .child(row_label(theme, move || "文字标注默认字号（独立于线宽）".to_owned()))
                        .child(
                            segmented_track(theme)
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Minus,
                                    || "减小默认字号".into(),
                                    move || {
                                        let next = (cfg.get_untracked().default_font_size - 1.0).max(10.0);
                                        cfg.set(ConfigStore::global().update(|c| c.default_font_size = next));
                                    },
                                ))
                                .child(
                                    text(move || format!("{}pt", cfg.get().default_font_size.round() as i32))
                                        .w(px(44.0))
                                        .text_center()
                                        .text_size(px(11.5))
                                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                                )
                                .child(icon_button(
                                    theme,
                                    ButtonVariant::Ghost,
                                    ButtonSize::IconToolbar,
                                    Icon::Plus,
                                    || "增大默认字号".into(),
                                    move || {
                                        let next = (cfg.get_untracked().default_font_size + 1.0).min(96.0);
                                        cfg.set(ConfigStore::global().update(|c| c.default_font_size = next));
                                    },
                                )),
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
        // Card 3: Quick Actions (Shelf / Pins / Recover Closed / Clear Pass-through; Demo dev-only)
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
                        ))
                        .child(when(
                            move || dev_mode,
                            move || pill_button(
                                theme,
                                || "开发者：合成测试场景".into(),
                                false,
                                move || trigger_capture(false),
                            ),
                        )),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(pill_button(
                            theme,
                            move || {
                                let _ = pin_rev.get();
                                let n = PinPoolStore::global().closed_count();
                                format!("恢复最近关闭贴图 ({n})")
                            },
                            false,
                            move || {
                                match PinPoolStore::global().restore_last_closed() {
                                    Some((_, rev, msg)) => {
                                        pins_hidden.set(false);
                                        pin_rev.set(rev);
                                        toast_msg.set(Some(SharedString::from(msg)));
                                    }
                                    None => toast_msg.set(Some(SharedString::from(
                                        "没有可恢复的已关闭贴图",
                                    ))),
                                }
                            },
                        ))
                        .child(pill_button(
                            theme,
                            move || {
                                let _ = pin_rev.get();
                                let n = PinPoolStore::global().passthrough_count();
                                format!("解除全部穿透 ({n})")
                            },
                            false,
                            move || {
                                let (n, rev) = PinPoolStore::global().restore_all_passthrough();
                                pin_rev.set(rev);
                                toast_msg.set(Some(SharedString::from(if n > 0 {
                                    format!("已解除 {n} 张贴图的鼠标穿透")
                                } else {
                                    "当前没有处于穿透状态的贴图".to_owned()
                                })));
                            },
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
