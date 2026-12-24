//! 4-Tab Geek Settings Center (`常规` / `快捷键` / `AI 与翻译` / `关于`)
//! with live Carbon Dark / Daylight Porcelain × Classic / Frosted / Liquid Glass
//! switching, instant 3-language (`简体中文` / `繁體中文` / `English`) i18n, and
//! atomic persistence via `ConfigStore::global()`.

use msnip_core::{
    AppConfig, AppearanceMode, CaptureExportFormat, CaptureHistoryLimitPolicy, InterfaceLanguage,
    MSnipL10n, ResolvedLanguage, Rgba as CoreRgba, SurfaceStyle, ToastDurationPolicy,
    TopShelfTriggerMode,
};
use msnip_platform::{CaptureHistoryRing, ConfigStore, DesktopEnvironmentInfo};
use nsh_core::desktop::WindowControl;
use nsh_core::element::{input, scroll};
use nsh_core::prelude::*;

use crate::pin_pool::PinPoolStore;
use crate::settings_tabs::{
    about_tab, ai_tab, fmt_btn, lang_btn, pill_btn, primary_btn, row_label, section_title,
    seg_btn, shelf_mode_btn, shortcuts_tab, tab_pill,
};
use crate::theme_bridge::{RuntimeCapabilities, ThemeSignals, geek_card, to_hsla};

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
    shortcut_status: Signal<String>,
    toast_msg: Signal<Option<String>>,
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
        .flex_1()
        .flex_col()
        .bg(move || to_hsla(theme.geek().window_bg))
        .style_when(
            move || theme.surface.get() == SurfaceStyle::Frosted && theme.dark.get(),
            |s| {
                s.bg_linear_to_br()
                    .gradient_from(to_hsla(CoreRgba(0x131722FF)))
                    .gradient_via(to_hsla(CoreRgba(0x10131AFF)))
                    .gradient_to(to_hsla(CoreRgba(0x161C29FF)))
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::Frosted && !theme.dark.get(),
            |s| {
                s.bg_linear_to_br()
                    .gradient_from(to_hsla(CoreRgba(0xE8EEF8FF)))
                    .gradient_via(to_hsla(CoreRgba(0xEEF2F9FF)))
                    .gradient_to(to_hsla(CoreRgba(0xE4ECF7FF)))
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass && theme.dark.get(),
            |s| {
                s.bg_linear_to_br()
                    .gradient_from(to_hsla(CoreRgba(0x101829FF)))
                    .gradient_via(to_hsla(CoreRgba(0x0D121DFF)))
                    .gradient_to(to_hsla(CoreRgba(0x142138FF)))
            },
        )
        .style_when(
            move || theme.surface.get() == SurfaceStyle::LiquidGlass && !theme.dark.get(),
            |s| {
                s.bg_linear_to_br()
                    .gradient_from(to_hsla(CoreRgba(0xDCE8FAFF)))
                    .gradient_via(to_hsla(CoreRgba(0xEAF0FAFF)))
                    .gradient_to(to_hsla(CoreRgba(0xDCE6F8FF)))
            },
        )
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
                                .bg(to_hsla(CoreRgba(0xFA3D59FF))),
                        )
                        .child(
                            text("MSnip-RS")
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .p_1()
                        .gap_1()
                        .rounded(px(8.0))
                        .bg(move || to_hsla(theme.geek().seg_track_bg))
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
                        .child(primary_btn(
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
                                .child(win_ctrl_btn(theme, "−", WindowControl::Minimize, false))
                                .child(win_ctrl_btn(theme, "□", WindowControl::Maximize, false))
                                .child(win_ctrl_btn(theme, "×", WindowControl::Close, true)),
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
                                let msg = toast_msg.get().unwrap_or_default();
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
                                    .child(pill_btn(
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
    glyph: &'static str,
    control: WindowControl,
    danger: bool,
) -> impl IntoElement {
    view()
        .size(px(26.0))
        .rounded(px(7.0))
        .border_curve(BorderCurve::Continuous)
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .window_control(control)
        .hover(move |s| {
            if danger {
                s.bg(to_hsla(CoreRgba(0xE81123D8)))
            } else {
                s.bg(to_hsla(theme.geek().control_hover))
            }
        })
        .active(|s| s.scale(0.94))
        .child(
            text(glyph)
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || to_hsla(theme.geek().ink_secondary)),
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
    toast_msg: Signal<Option<String>>,
    trigger_capture: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    let dark_sig = theme.dark;
    let surf_sig = theme.surface;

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
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "界面外观")))
                        .child(
                            view()
                                .flex_row()
                                .p_1()
                                .gap_1()
                                .rounded(px(8.0))
                                .bg(move || to_hsla(theme.geek().seg_track_bg))
                                .child(seg_btn(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "暗黑"),
                                    move || dark_sig.get(),
                                    move || {
                                        dark_sig.set(true);
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.appearance_mode = AppearanceMode::Dark;
                                        }));
                                    },
                                ))
                                .child(seg_btn(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "明亮"),
                                    move || !dark_sig.get(),
                                    move || {
                                        dark_sig.set(false);
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.appearance_mode = AppearanceMode::Light;
                                        }));
                                    },
                                )),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .p_1()
                        .gap_1()
                        .rounded(px(8.0))
                        .bg(move || to_hsla(theme.geek().seg_track_bg))
                        .child(seg_btn(
                            theme,
                            move || MSnipL10n::tr(lang(), "经典"),
                            move || surf_sig.get() == SurfaceStyle::Classic,
                            move || {
                                surf_sig.set(SurfaceStyle::Classic);
                                cfg.set(ConfigStore::global().update(|c| {
                                    c.surface_style = SurfaceStyle::Classic;
                                }));
                            },
                        ))
                        .child(seg_btn(
                            theme,
                            move || MSnipL10n::tr(lang(), "磨砂"),
                            move || surf_sig.get() == SurfaceStyle::Frosted,
                            move || {
                                surf_sig.set(SurfaceStyle::Frosted);
                                cfg.set(ConfigStore::global().update(|c| {
                                    c.surface_style = SurfaceStyle::Frosted;
                                }));
                            },
                        ))
                        .child(seg_btn(
                            theme,
                            move || MSnipL10n::tr(lang(), "液态玻璃"),
                            move || surf_sig.get() == SurfaceStyle::LiquidGlass,
                            move || {
                                surf_sig.set(SurfaceStyle::LiquidGlass);
                                cfg.set(ConfigStore::global().update(|c| {
                                    c.surface_style = SurfaceStyle::LiquidGlass;
                                }));
                            },
                        )),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "界面语言")))
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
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
                .gap_2()
                .flex_col()
                .child(section_title(theme, move || MSnipL10n::tr(lang(), "截屏与导出")))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "导出图片格式")))
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
                                .child(fmt_btn(theme, cfg, "PNG", CaptureExportFormat::Png))
                                .child(fmt_btn(theme, cfg, "JPG", CaptureExportFormat::Jpeg))
                                .child(fmt_btn(theme, cfg, "WebP", CaptureExportFormat::Webp)),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(row_label(theme, move || {
                            MSnipL10n::tr(lang(), "历史截图保留数")
                        }))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(pill_btn(theme, || "−5".into(), false, move || {
                                    let next = CaptureHistoryLimitPolicy::stepped(
                                        cfg.get().capture_history_limit,
                                        -1,
                                    );
                                    cfg.set(ConfigStore::global().update(|c| {
                                        c.capture_history_limit = next;
                                    }));
                                    CaptureHistoryRing::global().update_max_count(next);
                                    history_rev.update(|v| *v = v.wrapping_add(1));
                                }))
                                .child(
                                    text(move || format!("{}", cfg.get().capture_history_limit))
                                        .text_size(px(12.0))
                                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                                )
                                .child(pill_btn(theme, || "+5".into(), false, move || {
                                    let next = CaptureHistoryLimitPolicy::stepped(
                                        cfg.get().capture_history_limit,
                                        1,
                                    );
                                    cfg.set(ConfigStore::global().update(|c| {
                                        c.capture_history_limit = next;
                                    }));
                                    CaptureHistoryRing::global().update_max_count(next);
                                })),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "提示停留秒数")))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(pill_btn(theme, || "−".into(), false, move || {
                                    let next = ToastDurationPolicy::stepped(
                                        cfg.get().toast_duration_seconds,
                                        -1,
                                    );
                                    cfg.set(ConfigStore::global().update(|c| {
                                        c.toast_duration_seconds = next;
                                    }));
                                }))
                                .child(
                                    text(move || format!("{:.1}s", cfg.get().toast_duration_seconds))
                                        .text_size(px(12.0))
                                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                                )
                                .child(pill_btn(theme, || "+".into(), false, move || {
                                    let next = ToastDurationPolicy::stepped(
                                        cfg.get().toast_duration_seconds,
                                        1,
                                    );
                                    cfg.set(ConfigStore::global().update(|c| {
                                        c.toast_duration_seconds = next;
                                    }));
                                })),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "顶部暂存架")))
                        .child(
                            view()
                                .flex_row()
                                .gap_1()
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
                        .child(pill_btn(
                            theme,
                            || "合成测试场景".into(),
                            false,
                            move || trigger_capture(false),
                        ))
                        .child(pill_btn(
                            theme,
                            move || MSnipL10n::tr(lang(), "顶部暂存架开关"),
                            false,
                            move || shelf_open.update(|v| *v = !*v),
                        ))
                        .child(pill_btn(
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
                        .child(primary_btn(
                            theme,
                            move || MSnipL10n::tr(lang(), "贴图"),
                            move || {
                                let raw = note_draft.get();
                                let glow = cfg.get().pin_glow_strength;
                                if let Some((_, rev, label)) =
                                    PinPoolStore::global().add_pin_from_text(&raw, glow)
                                {
                                    pins_hidden.set(false);
                                    pin_rev.set(rev);
                                    toast_msg.set(Some(label));
                                } else {
                                    toast_msg.set(Some("请输入非空文本或 #RRGGBB 色值".into()));
                                }
                            },
                        )),
                ),
        )
}
