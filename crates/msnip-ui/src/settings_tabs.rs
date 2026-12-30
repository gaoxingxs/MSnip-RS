//! Secondary tabs (`快捷键`, `识别与隐私`, `关于`) and reusable Geek controls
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
    ButtonSize, ButtonVariant, Icon, button, icon, pill_button, segmented, segmented_track,
    text_button,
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
    cfg: Signal<AppConfig>,
) -> impl IntoElement {
    let mut keys_card = geek_card(theme, 11.5).p_4().gap_1().flex_col();
    keys_card = keys_card.child(section_title(theme, move || {
        MSnipL10n::tr(lang(), "画布快捷键")
    }));
    // Only list shortcuts that are actually wired and bound on the capture canvas.
    // `(+Shift)` labels already describe Shift+<bound key>, so OCR does not hardcode Shift+T.
    let rows: Vec<(&str, Option<CanvasAction>, Option<&'static str>)> = vec![
        ("复制选区（未框选时复制鼠标色值）", Some(CanvasAction::Copy), None),
        ("原地快存（不退出截图）", Some(CanvasAction::QuickSave), Some(" / Ctrl+S")),
        ("贴到桌面", Some(CanvasAction::Pin), None),
        ("识字 / 公式识别 (+Shift)", Some(CanvasAction::Ocr), None),
        ("矩形 / 椭圆 (+Shift)", Some(CanvasAction::Rect), None),
        ("箭头", Some(CanvasAction::Arrow), None),
        ("画笔 / 荧光笔 (+Shift)", Some(CanvasAction::Pen), None),
        ("文字标注", Some(CanvasAction::Text), None),
        ("步骤序号", Some(CanvasAction::Step), None),
        ("马赛克 / 高斯模糊 (+Shift)", Some(CanvasAction::Mosaic), None),
        ("橡皮擦", Some(CanvasAction::Eraser), None),
        ("文字胶囊底色", Some(CanvasAction::TextCapsule), None),
        ("圆角裁切样式", Some(CanvasAction::CornerRadius), None),
        ("背景衬底样式", Some(CanvasAction::BackdropOrCoord), None),
        ("快捷水印样式", Some(CanvasAction::Watermark), None),
        ("像素卡尺", Some(CanvasAction::Caliper), None),
        ("吸管取色模式", Some(CanvasAction::Eyedropper), None),
        ("复制光标坐标", Some(CanvasAction::CopyCoord), None),
        ("显隐放大镜", Some(CanvasAction::ToggleMagnifier), None),
        ("开关自动识别选框", Some(CanvasAction::ToggleAutoSnap), None),
        ("切换色值格式 HEX/RGB/HSL/HSV", None, None),
    ];
    for (label, action, extra) in rows {
        keys_card = keys_card.child(view().flex_row().items_center().justify_between().py_1()
            .child(row_label(theme, move || label.to_owned()))
            .child(
                text(move || {
                    let Some(action) = action else {
                        return "Tab 或 轻按松开 Shift".to_owned();
                    };
                    let _ = cfg.get();
                    let key = ConfigStore::global()
                        .snapshot()
                        .custom_canvas_keys
                        .get(action.key_id())
                        .map(|s| s.to_ascii_uppercase())
                        .unwrap_or_else(|| action.default_key().to_ascii_uppercase());
                    format!("{key}{}", extra.unwrap_or(""))
                })
                    .text_size(px(11.5))
                    .text_color(move || to_hsla(theme.geek().ink_primary)),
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
                .child(kv_row(theme, "显隐全部贴图", "Alt+T".into()))
                .child(kv_row(theme, "切换鼠标下贴图穿透", "Alt+P".into()))
                .child(kv_row(theme, "解除全部贴图穿透", "Alt+Shift+P".into())),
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
    let guide_state = ocr_dep_state;

    // Real OCR engine on Linux/this build: local Tesseract (selected, enabled).
    // The 6 cloud/Apple engine kinds are not wired to any backend -> disabled
    // and explicitly tagged 即将推出 (never selectable).
    let ocr_real_row = view().flex_row().gap_2().child(
        engine_choice_tile(
            theme,
            || "Tesseract 离线".to_owned(),
            move || MSnipL10n::tr(lang(), "本地离线"),
            || true,
            || {},
            false,
        )
        .flex_1(),
    );
    let mut ocr_row_1 = view().flex_row().gap_2();
    for engine in &OCREngineKind::ALL[0..3] {
        let engine = *engine;
        ocr_row_1 = ocr_row_1.child(ocr_engine_tile(theme, cfg, engine, lang));
    }
    let mut ocr_row_2 = view().flex_row().gap_2();
    for engine in &OCREngineKind::ALL[3..6] {
        let engine = *engine;
        ocr_row_2 = ocr_row_2.child(ocr_engine_tile(theme, cfg, engine, lang));
    }

    let mut ocr_pres_track = segmented_track(theme);
    for pres in OCRDefaultPresentation::ALL {
        ocr_pres_track = ocr_pres_track.child(
            segmented(
                theme,
                move || pres.title(lang()),
                move || cfg.get().ocr_default_presentation == pres,
                move || {
                    cfg.set(ConfigStore::global().update(|c| c.ocr_default_presentation = pres));
                },
            )
            .flex_1()
            .px_2(),
        );
    }

    let mut line_preset_track = segmented_track(theme);
    for preset in OCRAutoOpenPolicy::LINE_QUICK_PRESETS {
        line_preset_track = line_preset_track.child(
            segmented(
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
            )
            .flex_1()
            .px_2(),
        );
    }

    // LaTeX engine grid: 4 + 3 aligned on the same 4-column grid (last slot spacer).
    let mut latex_row_1 = view().flex_row().gap_2();
    for engine in &LatexEngineKind::ALL[0..4] {
        let engine = *engine;
        latex_row_1 = latex_row_1.child(latex_engine_tile(theme, cfg, engine, lang));
    }
    let mut latex_row_2 = view().flex_row().gap_2();
    for engine in &LatexEngineKind::ALL[4..7] {
        let engine = *engine;
        latex_row_2 = latex_row_2.child(latex_engine_tile(theme, cfg, engine, lang));
    }
    latex_row_2 = latex_row_2.child(view().flex_1().min_w(px(0.0)));

    // LaTeX wrap options: 4 equal-width format pills + live formula preview in header.
    let mut wrap_row = view().flex_row().gap_2();
    for wrap in LatexWrapFormat::ALL {
        wrap_row = wrap_row.child(wrap_format_tile(theme, cfg, wrap, lang));
    }

    // One-click redaction styles: 4 equal preview tiles in one row.
    let mut redact_row = view().flex_row().gap_2();
    for style in RedactionStylePreference::ALL {
        redact_row = redact_row.child(redaction_style_tile(theme, cfg, style, lang));
    }

    view()
        .flex_col()
        .gap_4()
        // Card 1: OCR — engine picker, presentation & thresholds, dual-pane triggers.
        .child(
            geek_card(theme, 12.0)
                .p_4()
                .gap_3()
                .flex_col()
                .child(ai_section_header(
                    theme,
                    Icon::ScanText,
                    move || MSnipL10n::tr(lang(), "文字识别 (OCR)"),
                    ocr_header_status(theme, guide_state, lang, toast_msg),
                ))
                .child(
                    view()
                        .flex_col()
                        .gap_2()
                        .child(field_caption(theme, move || {
                            "当前生效引擎（本地 Tesseract）".to_owned()
                        }))
                        .child(ocr_real_row)
                        .child(field_caption(theme, move || {
                            MSnipL10n::tr(lang(), "其他识别引擎（即将推出，暂不可选）").to_owned()
                        }))
                        .child(ocr_row_1)
                        .child(ocr_row_2),
                )
                .child(card_divider(theme))
                .child(
                    view()
                        .flex_row()
                        .gap_4()
                        .child(
                            view()
                                .flex_1()
                                .flex_col()
                                .gap_2()
                                .child(field_caption(theme, move || {
                                    MSnipL10n::tr(lang(), "呈现方式")
                                }))
                                .child(ocr_pres_track),
                        )
                        .child(
                            view()
                                .flex_1()
                                .flex_col()
                                .gap_2()
                                .child(field_caption(theme, move || {
                                    MSnipL10n::tr(lang(), "静默行数上限")
                                }))
                                .child(line_preset_track),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(field_caption(theme, move || {
                            MSnipL10n::tr(lang(), "双栏面板")
                        }))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(checkbox_chip(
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
                                .child(checkbox_chip(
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
                )),
        )
        // Card 2: LaTeX formula engine & copy wrapper format.
        .child(
            geek_card(theme, 12.0)
                .p_4()
                .gap_3()
                .flex_col()
                .child(ai_section_header(
                    theme,
                    Icon::Sigma,
                    move || MSnipL10n::tr(lang(), "公式识别 (LaTeX)"),
                    view()
                        .px_2()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(move || to_hsla(theme.geek().control_bg))
                        .child(
                            text(move || {
                                cfg.get()
                                    .latex_wrap_format
                                    .wrap("E = mc^2")
                                    .replace('\n', " ")
                            })
                            .text_size(px(11.0))
                            .text_color(move || to_hsla(theme.geek().ink_secondary)),
                        ),
                ))
                .child(
                    view()
                        .flex_col()
                        .gap_2()
                        .child(field_caption(theme, move || {
                            "识别引擎（当前仅本地离线公式可用，其余即将推出）".to_owned()
                        }))
                        .child(latex_row_1)
                        .child(latex_row_2),
                )
                .child(card_divider(theme))
                .child(
                    view()
                        .flex_col()
                        .gap_2()
                        .child(field_caption(theme, move || {
                            MSnipL10n::tr(lang(), "包裹格式")
                        }))
                        .child(wrap_row),
                ),
        )
        // Card 3: One-click redaction style cards.
        .child(
            geek_card(theme, 12.0)
                .p_4()
                .gap_3()
                .flex_col()
                .child(ai_section_header(
                    theme,
                    Icon::Shield,
                    move || MSnipL10n::tr(lang(), "一键打码"),
                    view(),
                ))
                .child(redact_row),
        )
}

fn ocr_engine_tag(engine: OCREngineKind, lang: ResolvedLanguage) -> String {
    let _ = engine;
    MSnipL10n::tr(lang, "即将推出")
}

fn latex_engine_tag(engine: LatexEngineKind, lang: ResolvedLanguage) -> String {
    if engine == LatexEngineKind::OfflineBasic {
        MSnipL10n::tr(lang, "本地离线")
    } else {
        MSnipL10n::tr(lang, "即将推出")
    }
}

fn ai_section_header(
    theme: ThemeSignals,
    glyph: Icon,
    title: impl Fn() -> String + 'static,
    trailing: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    view()
                        .size(px(30.0))
                        .rounded(px(8.5))
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .bg(move || to_hsla(theme.geek().accent_soft))
                        .child(icon(glyph, 16.0, move || to_hsla(theme.geek().accent))),
                )
                .child(
                    text(title)
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                ),
        )
        .child(trailing)
}

fn field_caption(theme: ThemeSignals, label: impl Fn() -> String + 'static) -> impl IntoElement {
    text(label)
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || to_hsla(theme.geek().ink_secondary))
}

fn card_divider(theme: ThemeSignals) -> impl IntoElement {
    view()
        .h(px(1.0))
        .w_full()
        .bg(move || to_hsla(theme.geek().divider))
}

fn engine_choice_tile(
    theme: ThemeSignals,
    label: impl Fn() -> String + Clone + 'static,
    tag: impl Fn() -> String + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
    disabled: bool,
) -> View {
    let a11y = label.clone();
    let mut btn = button(theme, ButtonVariant::Secondary, ButtonSize::Fill)
        .w_full()
        .min_w(px(0.0))
        .h(px(52.0))
        .px_3()
        .py_2()
        .rounded(px(9.0))
        .border_1()
        .bg(move || to_hsla(theme.geek().control_bg))
        .border_color(move || to_hsla(theme.geek().border))
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().accent))
        })
        .accessibility_label(move || Some(a11y().into()))
        .disabled(disabled);
    if !disabled {
        btn = btn.on_press(on_press);
    }
    view().flex_1().min_w(px(0.0)).child(
        btn.child(
            view()
                .w_full()
                .flex_col()
                .gap(px(3.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(label)
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    if selected() {
                                        to_hsla(theme.geek().accent)
                                    } else {
                                        to_hsla(theme.geek().ink_primary)
                                    }
                                }),
                        )
                        .child(when(selected, move || {
                            icon(Icon::Check, 12.0, move || to_hsla(theme.geek().accent))
                        })),
                )
                .child(
                    text(tag)
                        .text_size(px(10.5))
                        .text_color(move || to_hsla(theme.geek().ink_muted)),
                ),
        ),
    )
}

fn ocr_engine_tile(
    theme: ThemeSignals,
    _cfg: Signal<AppConfig>,
    engine: OCREngineKind,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
) -> impl IntoElement {
    engine_choice_tile(
        theme,
        move || engine.short_name(lang()),
        move || ocr_engine_tag(engine, lang()),
        || false,
        || {},
        true,
    )
}

fn latex_engine_tile(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    engine: LatexEngineKind,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
) -> impl IntoElement {
    let wired = engine == LatexEngineKind::OfflineBasic;
    // `OfflineBasic` is the only wired (and thus only selectable) formula engine;
    // show it selected immediately regardless of stale stored cloud preferences.
    engine_choice_tile(
        theme,
        move || engine.short_name(lang()),
        move || latex_engine_tag(engine, lang()),
        move || wired,
        move || {
            if wired {
                cfg.set(ConfigStore::global().update(|c| c.latex_engine_kind = LatexEngineKind::OfflineBasic));
            }
        },
        !wired,
    )
}

fn wrap_format_tile(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    wrap: LatexWrapFormat,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
) -> View {
    let selected = move || cfg.get().latex_wrap_format == wrap;
    view().flex_1().min_w(px(0.0)).child(
        button(theme, ButtonVariant::Secondary, ButtonSize::Large)
        .w_full()
        .min_w(px(0.0))
        .h(px(32.0))
        .rounded(px(8.0))
        .border_1()
        .bg(move || to_hsla(theme.geek().control_bg))
        .border_color(move || to_hsla(theme.geek().border))
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().accent))
        })
        .accessibility_label(move || Some(wrap.short_title(lang()).into()))
        .on_press(move || {
            cfg.set(ConfigStore::global().update(|c| c.latex_wrap_format = wrap));
        })
        .child(
            text(move || wrap.short_title(lang()))
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if selected() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().ink_primary)
                    }
                }),
        ),
    )
}

fn checkbox_chip(
    theme: ThemeSignals,
    label: impl Fn() -> String + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let a11y = label.clone();
    button(theme, ButtonVariant::Secondary, ButtonSize::Medium)
        .h(px(30.0))
        .px_3()
        .gap_2()
        .rounded(px(8.0))
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().accent))
        })
        .accessibility_label(move || Some(a11y().into()))
        .on_press(on_press)
        .child(
            view()
                .size(px(15.0))
                .rounded(px(4.0))
                .border_1()
                .flex_row()
                .items_center()
                .justify_center()
                .border_color(move || {
                    if selected() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().border_strong)
                    }
                })
                .bg(move || {
                    if selected() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().clear)
                    }
                })
                .child(when(selected, move || {
                    icon(Icon::Check, 10.5, move || to_hsla(theme.geek().on_accent))
                })),
        )
        .child(
            text(label)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

fn ocr_header_status(
    theme: ThemeSignals,
    state: Signal<Option<OcrProbeResult>>,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            view()
                .h(px(24.0))
                .px_2()
                .rounded_full()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .bg(move || {
                    if matches!(state.get(), Some((_, None))) {
                        to_hsla(theme.geek().emerald_soft)
                    } else {
                        to_hsla(theme.geek().control_bg)
                    }
                })
                .child(
                    view()
                        .size(px(6.0))
                        .rounded_full()
                        .bg(move || match state.get() {
                            Some((_, None)) => to_hsla(theme.geek().emerald),
                            Some((_, Some(_))) => to_hsla(theme.geek().amber),
                            None => to_hsla(theme.geek().ink_muted),
                        }),
                )
                .child(
                    text(move || match state.get() {
                        Some((status, None)) => format!(
                            "{} · {}",
                            MSnipL10n::tr(lang(), "本地 OCR 已就绪"),
                            status.map(|s| s.language_spec).unwrap_or_else(|| "Tesseract".into())
                        ),
                        Some((_, Some(_))) => MSnipL10n::tr(lang(), "缺少本地语言包"),
                        None => MSnipL10n::tr(lang(), "检测中…"),
                    })
                    .text_size(px(11.0))
                    .text_color(move || to_hsla(theme.geek().ink_secondary)),
                ),
        )
        .child(pill_button(
            theme,
            move || MSnipL10n::tr(lang(), "重新检测"),
            false,
            move || {
                state.set(None);
                refresh_ocr_probe(state);
                toast_msg.set(Some(SharedString::from("已重新检测 OCR 语言包")));
            },
        ))
}

fn redaction_style_tile(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    style: RedactionStylePreference,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
) -> View {
    let selected = move || cfg.get().redaction_style == style;
    view().flex_1().min_w(px(0.0)).child(
        button(theme, ButtonVariant::Secondary, ButtonSize::Fill)
        .w_full()
        .min_w(px(0.0))
        .h(px(54.0))
        .px_3()
        .rounded(px(9.0))
        .border_1()
        .bg(move || to_hsla(theme.geek().control_bg))
        .border_color(move || to_hsla(theme.geek().border))
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().accent))
        })
        .accessibility_label(move || {
            Some(MSnipL10n::tr(lang(), style.label_key()).into())
        })
        .on_press(move || {
            cfg.set(ConfigStore::global().update(|c| c.redaction_style = style));
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(redaction_swatch(theme, style))
                .child(
                    text(move || MSnipL10n::tr(lang(), style.label_key()))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || {
                            if selected() {
                                to_hsla(theme.geek().accent)
                            } else {
                                to_hsla(theme.geek().ink_primary)
                            }
                        }),
                ),
        ),
    )
}

fn redaction_swatch(theme: ThemeSignals, style: RedactionStylePreference) -> View {
    let frame = || {
        view()
            .w(px(36.0))
            .h(px(28.0))
            .rounded(px(6.0))
            .flex_row()
            .items_center()
            .justify_center()
            .bg(move || to_hsla(theme.geek().input_bg))
    };
    match style {
        RedactionStylePreference::Mosaic => {
            let sq = |c: msnip_core::Rgba| {
                view()
                    .size(px(8.0))
                    .rounded(px(1.5))
                    .bg(move || to_hsla(c))
            };
            frame().child(
                view()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        view()
                            .flex_row()
                            .gap(px(2.0))
                            .child(sq(theme.geek().accent))
                            .child(sq(theme.geek().border_strong)),
                    )
                    .child(
                        view()
                            .flex_row()
                            .gap(px(2.0))
                            .child(sq(theme.geek().ink_muted))
                            .child(sq(theme.geek().accent_soft)),
                    ),
            )
        }
        RedactionStylePreference::Blur => {
            frame().child(icon(Icon::Blur, 18.0, move || to_hsla(theme.geek().ink_secondary)))
        }
        RedactionStylePreference::Solid => frame().child(
            view()
                .w(px(22.0))
                .h(px(13.0))
                .rounded(px(3.0))
                .bg(move || to_hsla(theme.geek().ink_muted)),
        ),
        RedactionStylePreference::AutoFill => {
            frame().child(icon(Icon::Shield, 18.0, move || to_hsla(theme.geek().accent)))
        }
    }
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
                            || "一键安装".to_owned(),
                            move || {
                                if let Some(cmd) = state
                                    .get_untracked()
                                    .and_then(|(_, guidance)| guidance)
                                    .map(|g| g.primary_command)
                                {
                                    toast_msg.set(Some(SharedString::from(
                                        "正在安装依赖，请在系统授权窗口确认（若用终端安装请稍候）…",
                                    )));
                                    spawn(async move {
                                        let res = blocking(move || {
                                            msnip_platform::install_packages_one_click(&cmd)
                                        })
                                        .await
                                        .unwrap_or_else(|e| Err(format!("安装任务失败: {e}")));
                                        let ok = res.is_ok();
                                        let msg = res.unwrap_or_else(|e| e);
                                        toast_msg.set(Some(SharedString::from(msg)));
                                        if ok {
                                            state.set(None);
                                            refresh_ocr_probe(state);
                                        }
                                    });
                                }
                            },
                        ))
                        .child(text_button(
                            theme,
                            ButtonVariant::Secondary,
                            ButtonSize::Medium,
                            move || {
                                state
                                    .get()
                                    .and_then(|(_, guidance)| guidance)
                                    .map(|_| "复制本机命令".to_owned())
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
    segmented_track(theme).child(content)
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
    segmented(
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
    segmented(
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
    segmented(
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
        .flex_none()
        .whitespace_nowrap()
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
