//! Secondary tabs (`快捷键`, `AI 与翻译`, `关于`) and reusable Geek controls
//! for the 4-Tab Settings Center.

use msnip_core::config::RedactionStylePreference;
use msnip_core::ocr::{
    LatexEngineKind, LatexWrapFormat, OCRAutoOpenPolicy, OCRDefaultPresentation, OCREngineKind,
};
use msnip_core::{
    AppConfig, CanvasAction, CaptureExportFormat, InterfaceLanguage, MSnipL10n, ResolvedLanguage,
    TopShelfTriggerMode,
};
use msnip_platform::{ConfigStore, DesktopEnvironmentInfo, OcrInstallGuidance, TesseractStatus};
use nsh_core::prelude::*;

use crate::settings::SettingsTab;
use crate::theme_bridge::{RuntimeCapabilities, ThemeSignals, geek_card, to_hsla};
use crate::ui::{
    ButtonSize, ButtonVariant, pill_button, segmented, text_button, toggle_text_button,
};

type OcrProbeResult = (Option<TesseractStatus>, Option<OcrInstallGuidance>);

fn refresh_ocr_probe(state: Signal<Option<OcrProbeResult>>) {
    spawn(async move {
        let res = blocking(msnip_platform::probe_ocr_dependency_guidance)
            .await
            .unwrap_or_else(|e| {
                log::warn!("OCR dependency probe failed: {e}");
                (None, None)
            });
        state.set(Some(res));
    });
}

pub fn shortcuts_tab(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    shortcut_status: Signal<SharedString>,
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
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let ocr_dep_state: Signal<Option<OcrProbeResult>> = signal(None);
    let probe_started = stored(false);
    effect(move || {
        if !probe_started.get() {
            probe_started.replace(true);
            refresh_ocr_probe(ocr_dep_state);
        }
    });

    let mut ocr_engine_row = view().flex_row().flex_wrap().gap_1();
    for engine in OCREngineKind::ALL {
        ocr_engine_row = ocr_engine_row.child(segmented(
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
        ocr_pres_row = ocr_pres_row.child(segmented(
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
        line_preset_row = line_preset_row.child(segmented(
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
        latex_engine_row = latex_engine_row.child(segmented(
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
        latex_wrap_row = latex_wrap_row.child(segmented(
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
        redact_style_row = redact_style_row.child(segmented(
            theme,
            move || MSnipL10n::tr(lang(), style.label_key()),
            move || cfg.get().redaction_style == style,
            move || {
                cfg.set(ConfigStore::global().update(|c| c.redaction_style = style));
            },
        ));
    }

    let guide_state = ocr_dep_state;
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
                                .child(segmented(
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
                                .child(segmented(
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
                .child(when(
                    move || {
                        guide_state
                            .get()
                            .is_some_and(|(_, guidance)| guidance.is_some())
                    },
                    move || ocr_guidance_card(theme, guide_state, toast_msg),
                ))
                .child(when(
                    move || matches!(guide_state.get(), Some((_, None))),
                    move || {
                        view()
                            .px_3()
                            .py_2()
                            .rounded(px(8.0))
                            .bg(move || to_hsla(theme.geek().control_bg))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(move || {
                                    let lang_now = lang();
                                    let _ = lang_now;
                                    guide_state
                                        .get()
                                        .and_then(|(status, _)| status)
                                        .map(|s| {
                                            format!(
                                                "本地离线 OCR 已就绪 · Tesseract ({})",
                                                s.language_spec
                                            )
                                        })
                                        .unwrap_or_else(|| "本地离线 OCR 已就绪".to_owned())
                                })
                                .text_size(px(11.5))
                                .text_color(move || to_hsla(theme.geek().ink_secondary)),
                            )
                            .child(pill_button(
                                theme,
                                || "重新检测".to_owned(),
                                false,
                                move || {
                                    guide_state.set(None);
                                    refresh_ocr_probe(guide_state);
                                    toast_msg.set(Some(SharedString::from(
                                        "已重新检测 OCR 语言包",
                                    )));
                                },
                            ))
                    },
                ))
                .child(when(
                    move || guide_state.get().is_none(),
                    move || {
                        text(move || MSnipL10n::tr(lang(), "正在检测 OCR 语言包…"))
                            .text_size(px(11.5))
                            .text_color(move || to_hsla(theme.geek().ink_secondary))
                    },
                )),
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

fn ocr_guidance_card(
    theme: ThemeSignals,
    state: Signal<Option<OcrProbeResult>>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let items = move || {
        state
            .get()
            .and_then(|(_, guidance)| guidance)
            .map(|g| g.all_platforms)
            .unwrap_or_default()
    };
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
                    text(move || {
                        state
                            .get()
                            .and_then(|(_, guidance)| guidance)
                            .map(|g| g.headline)
                            .unwrap_or_default()
                    })
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || to_hsla(theme.geek().ink_primary)),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(text_button(
                            theme,
                            ButtonVariant::Primary,
                            ButtonSize::Medium,
                            move || {
                                state
                                    .get()
                                    .and_then(|(_, guidance)| guidance)
                                    .map(|g| format!("复制 {} 命令", g.detected_platform))
                                    .unwrap_or_default()
                            },
                            move || {
                                if let Some(cmd) = state
                                    .get_untracked()
                                    .and_then(|(_, guidance)| guidance)
                                    .map(|g| g.primary_command)
                                {
                                    let _ = msnip_platform::write_text_clipboard(&cmd);
                                    toast_msg.set(Some(SharedString::from(
                                        "已复制当前系统安装命令",
                                    )));
                                }
                            },
                        ))
                        .child(pill_button(
                            theme,
                            || "重新检测".to_owned(),
                            false,
                            move || {
                                state.set(None);
                                refresh_ocr_probe(state);
                                toast_msg
                                    .set(Some(SharedString::from("已重新检测 OCR 语言包")));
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
                    text(move || {
                        state
                            .get()
                            .and_then(|(_, guidance)| guidance)
                            .map(|g| g.primary_command)
                            .unwrap_or_default()
                    })
                    .text_size(px(11.5))
                    .text_color(move || to_hsla(theme.geek().accent)),
                ),
        )
        .child(
            view().flex_col().gap_1().child(each(
                items,
                |item| item.platform,
                move |item, _| {
                    let item_copy = item;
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
                                    text(move || item.get().platform.to_owned())
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || {
                                            to_hsla(theme.geek().ink_secondary)
                                        }),
                                )
                                .child(
                                    text(move || item.get().command.to_owned())
                                        .text_size(px(11.0))
                                        .text_color(move || {
                                            to_hsla(theme.geek().ink_primary)
                                        }),
                                ),
                        )
                        .child(pill_button(
                            theme,
                            || "复制".to_owned(),
                            false,
                            move || {
                                let cmd = item_copy.get_untracked().command;
                                let _ = msnip_platform::write_text_clipboard(cmd);
                                toast_msg
                                    .set(Some(SharedString::from("已复制安装命令")));
                            },
                        ))
                },
            )),
        )
}

pub fn about_tab(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    env_info: DesktopEnvironmentInfo,
    caps: RuntimeCapabilities,
    cfg: Signal<AppConfig>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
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
            format!(
                "{} · {} · {}",
                env_info.os, env_info.desktop_name, env_info.session_type
            ),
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
            view().pt_2().flex_row().child(pill_button(
                theme,
                move || MSnipL10n::tr(lang(), "重置为默认"),
                false,
                move || {
                    let def = ConfigStore::global().reset_defaults();
                    cfg.set(def);
                    toast_msg.set(Some(SharedString::from("已恢复默认偏好")));
                },
            )),
        )
}

pub fn segmented_row(theme: ThemeSignals, content: impl IntoElement) -> impl IntoElement {
    view()
        .flex_row()
        .p_1()
        .gap_1()
        .rounded(px(8.0))
        .bg(move || to_hsla(theme.geek().seg_track_bg))
        .child(content)
}

pub fn tab_pill(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    key: &'static str,
    target: SettingsTab,
    active_tab: Signal<SettingsTab>,
) -> impl IntoElement {
    segmented(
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
    toggle_text_button(
        theme,
        move || label.to_owned(),
        move || {
            let cur = cfg.get().language;
            cur == target
                || (cur == InterfaceLanguage::System
                    && matches!(
                        (
                            cur.resolve(std::env::var("LANG").ok().as_deref()),
                            target
                        ),
                        (ResolvedLanguage::ZhHans, InterfaceLanguage::ZhHans)
                            | (ResolvedLanguage::ZhHant, InterfaceLanguage::ZhHant)
                            | (ResolvedLanguage::En, InterfaceLanguage::En)
                    ))
        },
        move || {
            cfg.set(ConfigStore::global().update(|c| c.language = target));
        },
    )
}

pub fn fmt_btn(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    label: &'static str,
    target: CaptureExportFormat,
) -> impl IntoElement {
    toggle_text_button(
        theme,
        move || label.to_owned(),
        move || cfg.get().export_image_format == target,
        move || {
            cfg.set(ConfigStore::global().update(|c| c.export_image_format = target));
        },
    )
}

pub fn shelf_mode_btn(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    key: &'static str,
    target: TopShelfTriggerMode,
) -> impl IntoElement {
    toggle_text_button(
        theme,
        move || MSnipL10n::tr(lang(), key),
        move || cfg.get().top_shelf_trigger_mode == target,
        move || {
            cfg.set(ConfigStore::global().update(|c| c.top_shelf_trigger_mode = target));
        },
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
