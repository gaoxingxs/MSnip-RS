//! Secondary tabs (`快捷键`, `AI 与翻译`, `关于`) and reusable Geek controls
//! for the 4-Tab Settings Center.

use msnip_core::config::RedactionStylePreference;
use msnip_core::ocr::{
    LatexEngineKind, LatexWrapFormat, OCRAutoOpenPolicy, OCRDefaultPresentation, OCREngineKind,
};
use msnip_core::{
    AppConfig, AppearanceMode, CanvasAction, CaptureExportFormat, InterfaceLanguage, MSnipL10n,
    ResolvedLanguage, Rgba as CoreRgba, TopShelfTriggerMode,
};
use msnip_platform::{ConfigStore, DesktopEnvironmentInfo};
use nsh_core::prelude::*;

use crate::settings::SettingsTab;
use crate::theme_bridge::{RuntimeCapabilities, ThemeSignals, geek_card, to_hsla};

pub fn shortcuts_tab(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    shortcut_status: Signal<String>,
) -> impl IntoElement {
    let mut keys_card = geek_card(theme, 11.5).p_4().gap_1().flex_col();
    keys_card = keys_card.child(section_title(theme, move || {
        MSnipL10n::tr(lang(), "画布单键")
    }));
    for action in [
        CanvasAction::Copy,
        CanvasAction::QuickSave,
        CanvasAction::Pin,
        CanvasAction::Rect,
        CanvasAction::Arrow,
        CanvasAction::Pen,
        CanvasAction::Text,
        CanvasAction::Step,
        CanvasAction::Mosaic,
        CanvasAction::Eraser,
        CanvasAction::Caliper,
        CanvasAction::Eyedropper,
        CanvasAction::CornerRadius,
        CanvasAction::Watermark,
    ] {
        keys_card = keys_card.child(kv_row(
            theme,
            action.key_id(),
            action.default_key().to_ascii_uppercase(),
        ));
    }

    view()
        .flex_col()
        .gap_3()
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_2()
                .flex_col()
                .child(section_title(theme, move || MSnipL10n::tr(lang(), "全局热键")))
                .child(
                    view()
                        .flex_row()
                        .justify_between()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "区域截图")))
                        .child(
                            text(move || shortcut_status.get())
                                .text_size(px(12.0))
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        ),
                )
                .child(kv_row(theme, "顶部暂存架", "Alt+Q".into()))
                .child(kv_row(theme, "显隐全部贴图", "Alt+T".into())),
        )
        .child(keys_card)
}

pub fn ai_tab(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    toast_msg: Signal<Option<String>>,
) -> impl IntoElement {
    let ocr_dep_state = signal(msnip_platform::probe_ocr_dependency_guidance());
    let mut ocr_engine_row = view().flex_row().flex_wrap().gap_1();
    for engine in OCREngineKind::ALL {
        ocr_engine_row = ocr_engine_row.child(seg_btn(
            theme,
            move || engine.short_name(lang()),
            move || cfg.get().ocr_engine_kind == engine,
            move || {
                cfg.set(ConfigStore::global().update(|c| c.ocr_engine_kind = engine));
            },
        ));
    }

    let mut ocr_pres_row = view().flex_row().gap_1();
    for pres in OCRDefaultPresentation::ALL {
        ocr_pres_row = ocr_pres_row.child(seg_btn(
            theme,
            move || pres.title(lang()),
            move || cfg.get().ocr_default_presentation == pres,
            move || {
                cfg.set(ConfigStore::global().update(|c| c.ocr_default_presentation = pres));
            },
        ));
    }

    let mut line_preset_row = view().flex_row().gap_1();
    for preset in OCRAutoOpenPolicy::LINE_QUICK_PRESETS {
        line_preset_row = line_preset_row.child(seg_btn(
            theme,
            move || {
                if preset == 0 {
                    MSnipL10n::tr(lang(), "不限")
                } else {
                    format!("{preset}")
                }
            },
            move || cfg.get().ocr_auto_open_policy.max_silent_lines == preset,
            move || {
                cfg.set(
                    ConfigStore::global()
                        .update(|c| c.ocr_auto_open_policy.max_silent_lines = preset),
                );
            },
        ));
    }

    let mut latex_engine_row = view().flex_row().flex_wrap().gap_1();
    for engine in LatexEngineKind::ALL {
        latex_engine_row = latex_engine_row.child(seg_btn(
            theme,
            move || engine.short_name(lang()),
            move || cfg.get().latex_engine_kind == engine,
            move || {
                cfg.set(ConfigStore::global().update(|c| c.latex_engine_kind = engine));
            },
        ));
    }

    let mut latex_wrap_row = view().flex_row().gap_1();
    for wrap in LatexWrapFormat::ALL {
        latex_wrap_row = latex_wrap_row.child(seg_btn(
            theme,
            move || wrap.short_title(lang()),
            move || cfg.get().latex_wrap_format == wrap,
            move || {
                cfg.set(ConfigStore::global().update(|c| c.latex_wrap_format = wrap));
            },
        ));
    }

    let mut redact_style_row = view().flex_row().gap_1();
    for style in RedactionStylePreference::ALL {
        redact_style_row = redact_style_row.child(seg_btn(
            theme,
            move || MSnipL10n::tr(lang(), style.label_key()),
            move || cfg.get().redaction_style == style,
            move || {
                cfg.set(ConfigStore::global().update(|c| c.redaction_style = style));
            },
        ));
    }

    view()
        .flex_col()
        .gap_3()
        // Card 1: OCR Recognition & Presentation Policy
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_3()
                .flex_col()
                .child(section_title(theme, move || {
                    MSnipL10n::tr(lang(), "文字识别 (OCR)")
                }))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "识别引擎")))
                        .child(ocr_engine_row),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "呈现方式")))
                        .child(ocr_pres_row),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "静默行数上限")))
                        .child(line_preset_row),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "双栏面板")))
                        .child(
                            view()
                                .flex_row()
                                .gap_2()
                                .child(seg_btn(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "识别出表格"),
                                    move || cfg.get().ocr_auto_open_policy.open_on_table,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.ocr_auto_open_policy.open_on_table =
                                                !c.ocr_auto_open_policy.open_on_table;
                                        }));
                                    },
                                ))
                                .child(seg_btn(
                                    theme,
                                    move || MSnipL10n::tr(lang(), "大区域/长图"),
                                    move || cfg.get().ocr_auto_open_policy.open_on_large_region,
                                    move || {
                                        cfg.set(ConfigStore::global().update(|c| {
                                            c.ocr_auto_open_policy.open_on_large_region =
                                                !c.ocr_auto_open_policy.open_on_large_region;
                                        }));
                                    },
                                )),
                        ),
                )
                .child(dynamic(move || {
                    let (status, guidance) = ocr_dep_state.get();
                    if let Some(guide) = guidance {
                        let primary_cmd = guide.primary_command.clone();
                        let copy_cmd = primary_cmd.clone();
                        let mut rows = view().flex_col().gap_1();
                        for item in &guide.all_platforms {
                            let platform = item.platform.to_owned();
                            let cmd = item.command.to_owned();
                            let cmd_copy = cmd.clone();
                            rows = rows.child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(5.0))
                                    .bg(move || to_hsla(theme.geek().control_bg))
                                    .child(
                                        view()
                                            .flex_1()
                                            .flex_col()
                                            .child(
                                                text(platform)
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(move || {
                                                        to_hsla(theme.geek().ink_secondary)
                                                    }),
                                            )
                                            .child(
                                                text(cmd)
                                                    .text_size(px(11.0))
                                                    .text_color(move || {
                                                        to_hsla(theme.geek().ink_primary)
                                                    }),
                                            ),
                                    )
                                    .child(pill_btn(
                                        theme,
                                        || "复制".to_owned(),
                                        false,
                                        move || {
                                            let _ = msnip_platform::write_text_clipboard(&cmd_copy);
                                            toast_msg.set(Some("已复制安装命令".into()));
                                        },
                                    )),
                            );
                        }
                        view()
                            .p_3()
                            .rounded(px(9.0))
                            .border_1()
                            .border_color(move || to_hsla(theme.geek().accent))
                            .bg(move || to_hsla(theme.geek().accent_soft))
                            .flex_col()
                            .gap_2()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        text(guide.headline)
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || to_hsla(theme.geek().ink_primary)),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_1()
                                            .child(primary_btn(
                                                theme,
                                                move || {
                                                    format!("复制 {} 命令", guide.detected_platform)
                                                },
                                                move || {
                                                    let _ = msnip_platform::write_text_clipboard(
                                                        &copy_cmd,
                                                    );
                                                    toast_msg
                                                        .set(Some("已复制当前系统安装命令".into()));
                                                },
                                            ))
                                            .child(pill_btn(
                                                theme,
                                                || "重新检测".to_owned(),
                                                false,
                                                move || {
                                                    ocr_dep_state.set(
                                                        msnip_platform::probe_ocr_dependency_guidance(),
                                                    );
                                                    toast_msg.set(Some("已重新检测 OCR 语言包".into()));
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                view()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .bg(move || to_hsla(theme.geek().input_bg))
                                    .child(
                                        text(primary_cmd)
                                            .text_size(px(11.5))
                                            .text_color(move || to_hsla(theme.geek().accent)),
                                    ),
                            )
                            .child(rows)
                    } else {
                        let summary = status
                            .map(|s| format!("本地离线 OCR 已就绪 · Tesseract ({})", s.language_spec))
                            .unwrap_or_else(|| "本地离线 OCR 已就绪".to_owned());
                        view()
                            .px_3()
                            .py_2()
                            .rounded(px(8.0))
                            .bg(move || to_hsla(theme.geek().control_bg))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(summary)
                                    .text_size(px(11.5))
                                    .text_color(move || to_hsla(theme.geek().ink_secondary)),
                            )
                            .child(pill_btn(
                                theme,
                                || "重新检测".to_owned(),
                                false,
                                move || {
                                    ocr_dep_state.set(
                                        msnip_platform::probe_ocr_dependency_guidance(),
                                    );
                                    toast_msg.set(Some("已重新检测 OCR 语言包".into()));
                                },
                            ))
                    }
                })),
        )
        // Card 2: LaTeX Formula Recognition
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_3()
                .flex_col()
                .child(section_title(theme, move || {
                    MSnipL10n::tr(lang(), "公式识别 (LaTeX)")
                }))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "识别引擎")))
                        .child(latex_engine_row),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "包裹格式")))
                        .child(latex_wrap_row),
                ),
        )
        // Card 3: One-Click Sensitive Redaction
        .child(
            geek_card(theme, 11.5)
                .p_4()
                .gap_3()
                .flex_col()
                .child(section_title(theme, move || MSnipL10n::tr(lang(), "一键打码")))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(row_label(theme, move || MSnipL10n::tr(lang(), "打码样式")))
                        .child(redact_style_row),
                ),
        )
}

pub fn about_tab(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    env_info: DesktopEnvironmentInfo,
    caps: RuntimeCapabilities,
    cfg: Signal<AppConfig>,
    toast_msg: Signal<Option<String>>,
) -> impl IntoElement {
    let dark_sig = theme.dark;
    let surf_sig = theme.surface;

    geek_card(theme, 11.5)
        .p_4()
        .gap_2()
        .flex_col()
        .child(section_title(theme, move || MSnipL10n::tr(lang(), "关于")))
        .child(
            text(move || MSnipL10n::tr(lang(), "跨平台原生截图、圈记、贴图与效率工作台"))
                .text_size(px(12.5))
                .text_color(move || to_hsla(theme.geek().ink_secondary)),
        )
        .child(kv_row(
            theme,
            "OS / Session",
            format!("{} · {} · {}", env_info.os, env_info.desktop_name, env_info.session_type),
        ))
        .child(kv_row(
            theme,
            "Layer-Shell",
            format!(
                "lib: {} · protocol: {}",
                caps.layer_shell_loaded, caps.layer_shell_supported
            ),
        ))
        .child(kv_row(
            theme,
            "Config",
            ConfigStore::global().path().to_string_lossy().to_string(),
        ))
        .child(
            view().pt_2().flex_row().child(pill_btn(
                theme,
                move || MSnipL10n::tr(lang(), "重置为默认"),
                false,
                move || {
                    let def = ConfigStore::global().reset_defaults();
                    dark_sig.set(def.appearance_mode != AppearanceMode::Light);
                    surf_sig.set(def.surface_style);
                    cfg.set(def);
                    toast_msg.set(Some("已恢复默认偏好".into()));
                },
            )),
        )
}

pub fn tab_pill(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    key: &'static str,
    target: SettingsTab,
    active_tab: Signal<SettingsTab>,
) -> impl IntoElement {
    seg_btn(
        theme,
        move || MSnipL10n::tr(lang(), key),
        move || active_tab.get() == target,
        move || active_tab.set(target),
    )
}

pub fn lang_btn(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    label: &'static str,
    target: InterfaceLanguage,
) -> impl IntoElement {
    view()
        .h(px(26.0))
        .px_2()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || {
            let cur = cfg.get().language;
            let active = cur == target
                || (cur == InterfaceLanguage::System
                    && matches!(
                        (
                            cur.resolve(std::env::var("LANG").ok().as_deref()),
                            target
                        ),
                        (ResolvedLanguage::ZhHans, InterfaceLanguage::ZhHans)
                            | (ResolvedLanguage::ZhHant, InterfaceLanguage::ZhHant)
                            | (ResolvedLanguage::En, InterfaceLanguage::En)
                    ));
            if active {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(theme.geek().control_bg)
            }
        })
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .on_press(move || {
            cfg.set(ConfigStore::global().update(|c| c.language = target));
        })
        .child(
            text(label)
                .text_size(px(11.5))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

pub fn fmt_btn(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    label: &'static str,
    target: CaptureExportFormat,
) -> impl IntoElement {
    view()
        .h(px(26.0))
        .px_2()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || {
            if cfg.get().export_image_format == target {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(theme.geek().control_bg)
            }
        })
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .on_press(move || {
            cfg.set(ConfigStore::global().update(|c| c.export_image_format = target));
        })
        .child(
            text(label)
                .text_size(px(11.5))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

pub fn shelf_mode_btn(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    key: &'static str,
    target: TopShelfTriggerMode,
) -> impl IntoElement {
    view()
        .h(px(26.0))
        .px_2()
        .rounded(px(6.0))
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || {
            if cfg.get().top_shelf_trigger_mode == target {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(theme.geek().control_bg)
            }
        })
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .on_press(move || {
            cfg.set(ConfigStore::global().update(|c| c.top_shelf_trigger_mode = target));
        })
        .child(
            text(move || MSnipL10n::tr(lang(), key))
                .text_size(px(11.5))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

pub fn section_title(theme: ThemeSignals, label: impl Fn() -> String + 'static) -> impl IntoElement {
    text(label)
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || to_hsla(theme.geek().ink_primary))
}

pub fn row_label(theme: ThemeSignals, label: impl Fn() -> String + 'static) -> impl IntoElement {
    text(label)
        .text_size(px(12.0))
        .text_color(move || to_hsla(theme.geek().ink_secondary))
}

pub fn kv_row(theme: ThemeSignals, k: &'static str, v: String) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .py_1()
        .child(
            text(k)
                .text_size(px(11.5))
                .text_color(move || to_hsla(theme.geek().ink_secondary)),
        )
        .child(
            text(v)
                .text_size(px(11.5))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

pub fn seg_btn(
    theme: ThemeSignals,
    label: impl Fn() -> String + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .px_3()
        .h(px(26.0))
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

pub fn pill_btn(
    theme: ThemeSignals,
    label: impl Fn() -> String + 'static,
    emphasized: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(26.0))
        .px_3()
        .rounded(px(6.5))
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
        .active(|s| s.scale(0.97))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

pub fn primary_btn(
    theme: ThemeSignals,
    label: impl Fn() -> String + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(28.0))
        .px_3()
        .rounded(px(6.0))
        .bg(move || to_hsla(theme.ui().cta_top))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .active(|s| s.scale(0.97))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(white()),
        )
}
