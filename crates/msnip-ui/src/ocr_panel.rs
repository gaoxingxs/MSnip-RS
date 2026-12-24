//! Dual-pane OCR result panel and silent-copy progress toast HUD.
//!
//! Features:
//! - Source summary + editable recognized text (`PreserveLines` / `MergeParagraphs`)
//! - Table Markdown/TSV view when `OCRTableFormatter::extract_table` detects a table
//! - One-click redaction ("一键打码") toggle and `SensitiveBoxMatch` list
//! - Multi-barcode / QR semantic action cards (`ParsedBarcodePayload::suggested_actions`)
//! - Silent-copy progress toast adding elapsed seconds after 2s + `"改看双栏"` button

use msnip_core::config::AppConfig;
use msnip_core::i18n::{MSnipL10n, ResolvedLanguage};
use msnip_core::ocr::{
    BarcodeActionKind, DetectedBarcode, OCRAutoOpenPolicy, OCRAutoPresentation, OCRLayoutMode,
    OCRLineObservation, OCRPresentationDecision, OCRTableFormatter, OCRTableResult,
    OCRTextFormatter, ParsedBarcodePayload, SensitiveBoxMatch, SensitiveMatchKind,
};
use msnip_core::Size;
use msnip_platform::OcrInstallGuidance;
use nsh_core::desktop::{
    TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowFrameStyle,
    WindowKind, WindowLevel, WindowPointerEvents,
};
use nsh_core::element::desktop::window as app_window;
use nsh_core::element::scroll;
use nsh_core::prelude::*;

use crate::capture_session::open_external_url;
use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};
use crate::ui::{
    ButtonSize, ButtonVariant, Icon, icon_button, pill_button, primary_button, segmented,
};

/// Active right-pane content tab inside the dual-pane OCR panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OcrViewTab {
    #[default]
    Text,
    Table,
}

/// Complete reactive state for the Dual-Pane OCR Result Panel.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrPanelState {
    pub open: bool,
    pub image_width: u32,
    pub image_height: u32,
    pub engine_label: String,
    pub observations: Vec<OCRLineObservation>,
    pub layout_mode: OCRLayoutMode,
    pub active_tab: OcrViewTab,
    pub edited_text: String,
    pub table_result: Option<OCRTableResult>,
    pub sensitive_matches: Vec<SensitiveBoxMatch>,
    pub redaction_overlay_enabled: bool,
    pub barcodes: Vec<DetectedBarcode>,
    pub parsed_barcodes: Vec<ParsedBarcodePayload>,
    pub install_guidance: Option<OcrInstallGuidance>,
}

impl Default for OcrPanelState {
    fn default() -> Self {
        Self {
            open: false,
            image_width: 0,
            image_height: 0,
            engine_label: String::new(),
            observations: Vec::new(),
            layout_mode: OCRLayoutMode::PreserveLines,
            active_tab: OcrViewTab::Text,
            edited_text: String::new(),
            table_result: None,
            sensitive_matches: Vec::new(),
            redaction_overlay_enabled: false,
            barcodes: Vec::new(),
            parsed_barcodes: Vec::new(),
            install_guidance: None,
        }
    }
}

impl OcrPanelState {
    /// Builds a populated dual-pane OCR state from raw recognition outputs.
    pub fn from_result(
        width: u32,
        height: u32,
        engine_label: impl Into<String>,
        observations: Vec<OCRLineObservation>,
        raw_barcodes: Vec<DetectedBarcode>,
        sensitive_matches: Vec<SensitiveBoxMatch>,
    ) -> Self {
        let layout_mode = OCRLayoutMode::PreserveLines;
        let edited_text = OCRTextFormatter::format(&observations, layout_mode);
        let img_size = Size::new(width.max(1) as f64, height.max(1) as f64);
        let table_result = OCRTableFormatter::extract_table(&observations, img_size);
        let barcodes = DetectedBarcode::deduplicated(&raw_barcodes);
        let parsed_barcodes: Vec<ParsedBarcodePayload> = barcodes
            .iter()
            .map(|b| ParsedBarcodePayload::parse(&b.payload))
            .collect();
        let redaction_overlay_enabled = !sensitive_matches.is_empty();
        Self {
            open: true,
            image_width: width,
            image_height: height,
            engine_label: engine_label.into(),
            observations,
            layout_mode,
            active_tab: OcrViewTab::Text,
            edited_text,
            table_result,
            sensitive_matches,
            redaction_overlay_enabled,
            barcodes,
            parsed_barcodes,
            install_guidance: None,
        }
    }

    pub fn image_summary(&self) -> String {
        if self.image_width > 0 && self.image_height > 0 {
            format!("{}×{} px", self.image_width, self.image_height)
        } else {
            String::new()
        }
    }

    pub fn has_table(&self) -> bool {
        self.table_result.is_some()
    }

    pub fn set_layout_mode(&mut self, mode: OCRLayoutMode) {
        self.layout_mode = mode;
        self.edited_text = OCRTextFormatter::format(&self.observations, mode);
    }

    pub fn toggle_redaction_overlay(&mut self) {
        self.redaction_overlay_enabled = !self.redaction_overlay_enabled;
    }

    pub fn primary_clipboard_text(&self) -> String {
        if self.active_tab == OcrViewTab::Table
            && let Some(tbl) = &self.table_result
        {
            return tbl.markdown.clone();
        }
        if !self.edited_text.is_empty() {
            return self.edited_text.clone();
        }
        self.barcodes
            .iter()
            .map(|b| b.payload.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Reactive state for the silent-copy OCR progress toast (`>2s` elapsed timer +
/// `"改看双栏"` switch-to-dual-pane escalation).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SilentOcrToastState {
    pub active: bool,
    pub elapsed_secs: f64,
    pub switched_to_dual: bool,
}

impl SilentOcrToastState {
    pub const ELAPSED_THRESHOLD_SECS: f64 = 2.0;

    pub fn begin(&mut self) {
        self.active = true;
        self.elapsed_secs = 0.0;
        self.switched_to_dual = false;
    }

    pub fn tick(&mut self, delta_secs: f64) {
        if self.active && delta_secs > 0.0 {
            self.elapsed_secs += delta_secs;
        }
    }

    pub fn switch_to_dual(&mut self) {
        self.switched_to_dual = true;
        self.active = false;
    }

    pub fn finish(&mut self) {
        self.active = false;
    }

    pub fn shows_elapsed(&self) -> bool {
        self.elapsed_secs >= Self::ELAPSED_THRESHOLD_SECS
    }

    pub fn status_label(&self, lang: ResolvedLanguage) -> String {
        let base = MSnipL10n::tr(lang, "正在识字…");
        if self.shows_elapsed() {
            format!("{base} {}s", self.elapsed_secs.floor() as u64)
        } else {
            base
        }
    }
}

/// Evaluates `OCRDefaultPresentation::decide` against `AppConfig`.
pub fn decide_ocr_presentation(
    cfg: &AppConfig,
    image_size_pt: Size,
    screen_size_pt: Size,
    is_long_image: bool,
    option_held: bool,
) -> OCRPresentationDecision {
    cfg.ocr_default_presentation.decide(
        image_size_pt,
        screen_size_pt,
        is_long_image,
        option_held,
        &cfg.ocr_auto_open_policy,
    )
}

/// Determines whether a silent-copy result should still open the dual-pane
/// window for review (>15 lines, >300 chars, or table detected).
pub fn should_escalate_to_dual(
    decision: OCRPresentationDecision,
    state: &OcrPanelState,
    policy: &OCRAutoOpenPolicy,
) -> bool {
    decision.reviews_long_result
        && OCRAutoPresentation::needs_review(&state.edited_text, state.has_table(), policy)
}

fn sensitive_kind_badge(kind: SensitiveMatchKind) -> &'static str {
    match kind {
        SensitiveMatchKind::ApiKey => "KEY",
        SensitiveMatchKind::Email => "MAIL",
        SensitiveMatchKind::Phone => "TEL",
        SensitiveMatchKind::IdCard => "ID",
        SensitiveMatchKind::Ipv4 => "IP",
        SensitiveMatchKind::BankCard => "CARD",
    }
}

/// Dual-pane OCR comparison window (`WindowKind::Panel`).
pub fn ocr_dual_pane_window(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    ocr_state: Signal<OcrPanelState>,
    toast_msg: Signal<Option<SharedString>>,
    on_apply_redaction: impl Fn(Vec<SensitiveBoxMatch>) + Copy + 'static,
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
    attrs.resizable = Some(true);
    attrs.focusable = Some(true);
    attrs.activate = Some(true);
    attrs.close_on_escape = Some(true);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);

    app_window()
        .id("ocr-dual-pane")
        .kind(WindowKind::Panel)
        .title("MSnip OCR")
        .default_size(size(px(800.0), px(520.0)))
        .attributes(attrs)
        .open(move || ocr_state.get().open)
        .on_open_change(move |e| {
            ocr_state.update(|s| s.open = e.open);
        })
        .content(move || {
            view()
                .flex_1()
                .p_1()
                .bg(move || to_hsla(theme.geek().clear))
                .child(
                    geek_card(theme, 13.0)
                        .flex_1()
                        .flex_col()
                        // Top bar: summary badges, mode toggle, redact toggle, copy CTA, close
                        .child(
                            view()
                                .h(px(44.0))
                                .px_3()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .border_b(px(1.0))
                                .border_color(move || to_hsla(theme.geek().divider))
                                .window_drag(true)
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            text(move || MSnipL10n::tr(lang(), "识字"))
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || {
                                                    to_hsla(theme.geek().ink_primary)
                                                }),
                                        )
                                        .child(
                                            text(move || ocr_state.get().image_summary())
                                                .text_size(px(11.0))
                                                .text_color(move || {
                                                    to_hsla(theme.geek().ink_muted)
                                                }),
                                        )
                                        .child(
                                            text(move || ocr_state.get().engine_label)
                                                .text_size(px(11.0))
                                                .text_color(move || {
                                                    to_hsla(theme.geek().accent)
                                                }),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .window_drag(false)
                                        .child(
                                            view()
                                                .flex_row()
                                                .p_1()
                                                .gap_1()
                                                .rounded(px(7.0))
                                                .bg(move || to_hsla(theme.geek().seg_track_bg))
                                                .child(segmented(
                                                    theme,
                                                    move || MSnipL10n::tr(lang(), "保持换行"),
                                                    move || {
                                                        let s = ocr_state.get();
                                                        s.active_tab == OcrViewTab::Text
                                                            && s.layout_mode
                                                                == OCRLayoutMode::PreserveLines
                                                    },
                                                    move || {
                                                        ocr_state.update(|s| {
                                                            s.active_tab = OcrViewTab::Text;
                                                            s.set_layout_mode(
                                                                OCRLayoutMode::PreserveLines,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .child(segmented(
                                                    theme,
                                                    move || MSnipL10n::tr(lang(), "合并段落"),
                                                    move || {
                                                        let s = ocr_state.get();
                                                        s.active_tab == OcrViewTab::Text
                                                            && s.layout_mode
                                                                == OCRLayoutMode::MergeParagraphs
                                                    },
                                                    move || {
                                                        ocr_state.update(|s| {
                                                            s.active_tab = OcrViewTab::Text;
                                                            s.set_layout_mode(
                                                                OCRLayoutMode::MergeParagraphs,
                                                            );
                                                        });
                                                    },
                                                ))
                                                .child(when(
                                                    move || ocr_state.get().has_table(),
                                                    move || {
                                                        segmented(
                                                            theme,
                                                            move || MSnipL10n::tr(lang(), "表格"),
                                                            move || {
                                                                ocr_state.get().active_tab
                                                                    == OcrViewTab::Table
                                                            },
                                                            move || {
                                                                ocr_state.update(|s| {
                                                                    s.active_tab =
                                                                        OcrViewTab::Table;
                                                                });
                                                            },
                                                        )
                                                    },
                                                )),
                                        )
                                        .child(pill_button(
                                            theme,
                                            move || {
                                                let cnt = ocr_state.get().sensitive_matches.len();
                                                let lbl = MSnipL10n::tr(lang(), "一键打码");
                                                if cnt > 0 {
                                                    format!("{lbl} ({cnt})")
                                                } else {
                                                    lbl
                                                }
                                            },
                                            false,
                                            move || {
                                                let matches = ocr_state.get().sensitive_matches;
                                                ocr_state.update(|s| s.toggle_redaction_overlay());
                                                if !matches.is_empty() {
                                                    on_apply_redaction(matches);
                                                }
                                            },
                                        ))
                                        .child(primary_button(
                                            theme,
                                            move || MSnipL10n::tr(lang(), "复制全部"),
                                            move || {
                                                let text_val =
                                                    ocr_state.get().primary_clipboard_text();
                                                match msnip_platform::write_text_clipboard(
                                                    &text_val,
                                                ) {
                                                    Ok(()) => toast_msg.set(Some(SharedString::from(MSnipL10n::tr(
                                                        lang(),
                                                        "已复制到剪贴板",
                                                    )))),
                                                    Err(err) => toast_msg.set(Some(SharedString::from(err))),
                                                }
                                            },
                                        ))
                                        .child(icon_button(
                                            theme,
                                            ButtonVariant::Ghost,
                                            ButtonSize::IconSmall,
                                            Icon::X,
                                            || "关闭识字面板".into(),
                                            move || ocr_state.update(|s| s.open = false),
                                        )),
                                ),
                        )
                        // Split body: Left (source/sensitive/barcodes) | Right (editable text / table)
                        .child(
                            view()
                                .flex_1()
                                .flex_row()
                                .overflow_hidden()
                                // Left pane: visual summary, sensitive matches, multi-barcode cards
                                .child(
                                    scroll()
                                        .w(px(276.0))
                                        .border_r(px(1.0))
                                        .border_color(move || to_hsla(theme.geek().divider))
                                        .child(
                                            view()
                                                .p_3()
                                                .gap_3()
                                                .flex_col()
                                                .child(ocr_left_sidebar(
                                                    theme,
                                                    lang,
                                                    ocr_state,
                                                    toast_msg,
                                                    on_apply_redaction,
                                                )),
                                        ),
                                )
                                // Right pane: optional missing-package guidance + recognized text or table
                                .child(
                                    view()
                                        .flex_1()
                                        .p_3()
                                        .flex_col()
                                        .gap_2()
                                        .child(when(
                                            move || ocr_state.get().install_guidance.is_some(),
                                            move || {
                                                ocr_install_guidance_banner(
                                                    theme,
                                                    ocr_state,
                                                    toast_msg,
                                                )
                                            },
                                        ))
                                        .child(when(
                                            move || {
                                                ocr_state.get().active_tab == OcrViewTab::Text
                                            },
                                            move || {
                                                scroll()
                                                    .flex_1()
                                                    .w_full()
                                                    .rounded(px(8.0))
                                                    .border_1()
                                                    .border_color(move || {
                                                        to_hsla(theme.geek().border)
                                                    })
                                                    .bg(move || to_hsla(theme.geek().input_bg))
                                                    .child(
                                                        view().p_3().child(
                                                            text(move || {
                                                                let txt = ocr_state.get().edited_text;
                                                                if txt.trim().is_empty() {
                                                                    "未识别到文字（若为中文截图，请确认已安装 tesseract-data-chi_sim）".to_owned()
                                                                } else {
                                                                    txt
                                                                }
                                                            })
                                                            .text_size(px(13.0))
                                                            .text_color(move || {
                                                                to_hsla(theme.geek().ink_primary)
                                                            }),
                                                        ),
                                                    )
                                            },
                                        ))
                                        .child(when(
                                            move || {
                                                ocr_state.get().active_tab == OcrViewTab::Table
                                            },
                                            move || ocr_table_pane(theme, lang, ocr_state, toast_msg),
                                        )),
                                ),
                        ),
                )
        })
}

fn ocr_install_guidance_banner(
    theme: ThemeSignals,
    ocr_state: Signal<OcrPanelState>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let platforms = move || {
        ocr_state
            .get()
            .install_guidance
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
                        ocr_state
                            .get()
                            .install_guidance
                            .map(|g| g.headline)
                            .unwrap_or_default()
                    })
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(move || to_hsla(theme.geek().ink_primary)),
                )
                .child(primary_button(
                    theme,
                    move || {
                        ocr_state
                            .get()
                            .install_guidance
                            .map(|g| format!("复制 {} 安装命令", g.detected_platform))
                            .unwrap_or_default()
                    },
                    move || {
                        if let Some(cmd) = ocr_state
                            .get_untracked()
                            .install_guidance
                            .map(|g| g.primary_command)
                        {
                            let _ = msnip_platform::write_text_clipboard(&cmd);
                            toast_msg.set(Some(SharedString::from("已复制当前系统安装命令")));
                        }
                    },
                )),
        )
        .child(
            view()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .bg(move || to_hsla(theme.geek().input_bg))
                .child(
                    text(move || {
                        ocr_state
                            .get()
                            .install_guidance
                            .map(|g| g.primary_command)
                            .unwrap_or_default()
                    })
                    .text_size(px(11.5))
                    .text_color(move || to_hsla(theme.geek().accent)),
                ),
        )
        .child(
            scroll().h(px(136.0)).child(
                view().flex_col().gap_1().child(each(
                    platforms,
                    |item| item.platform,
                    move |item, _| {
                        let platform = item.get_untracked().platform.to_owned();
                        let cmd = item.get_untracked().command.to_owned();
                        let cmd_copy = cmd.clone();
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
                            .child(pill_button(
                                theme,
                                || "复制".to_owned(),
                                false,
                                move || {
                                    let _ = msnip_platform::write_text_clipboard(&cmd_copy);
                                    toast_msg.set(Some(SharedString::from("已复制安装命令")));
                                },
                            ))
                    },
                )),
            ),
        )
}

fn ocr_left_sidebar(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    ocr_state: Signal<OcrPanelState>,
    toast_msg: Signal<Option<SharedString>>,
    on_apply_redaction: impl Fn(Vec<SensitiveBoxMatch>) + Copy + 'static,
) -> impl IntoElement {
    let sensitive_items = move || {
        ocr_state
            .get()
            .sensitive_matches
            .into_iter()
            .enumerate()
            .collect::<Vec<_>>()
    };
    let barcode_items = move || {
        ocr_state
            .get()
            .parsed_barcodes
            .into_iter()
            .enumerate()
            .collect::<Vec<_>>()
    };
    view()
        .flex_col()
        .gap_3()
        // Source metrics box
        .child(
            view()
                .p_3()
                .rounded(px(9.0))
                .border_1()
                .border_color(move || to_hsla(theme.geek().border))
                .bg(move || to_hsla(theme.geek().input_bg))
                .flex_col()
                .gap_1()
                .child(
                    text(move || MSnipL10n::tr(lang(), "原图"))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || to_hsla(theme.geek().ink_secondary)),
                )
                .child(
                    text(move || {
                        let st = ocr_state.get();
                        format!("{} · {} lines", st.image_summary(), st.observations.len())
                    })
                    .text_size(px(12.0))
                    .text_color(move || to_hsla(theme.geek().ink_primary)),
                ),
        )
        // Sensitive fields section ("一键打码")
        .child(when(
            move || !ocr_state.get().sensitive_matches.is_empty(),
            move || {
                view()
                    .flex_col()
                    .gap_1()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(move || {
                                    let st = ocr_state.get();
                                    format!(
                                        "{} ({})",
                                        MSnipL10n::tr(lang(), "敏感字段"),
                                        st.sensitive_matches.len()
                                    )
                                })
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || to_hsla(theme.geek().ink_secondary)),
                            )
                            .child(pill_button(
                                theme,
                                move || MSnipL10n::tr(lang(), "应用打码"),
                                true,
                                move || {
                                    let matches =
                                        ocr_state.get_untracked().sensitive_matches;
                                    on_apply_redaction(matches);
                                },
                            )),
                    )
                    .child(each(
                        sensitive_items,
                        |(idx, m)| format!("{idx}:{:?}", m),
                        move |item, _| {
                            let (_, m) = item.get_untracked();
                            let badge = sensitive_kind_badge(m.kind);
                            let val = m.matched_text;
                            view()
                                .px_2()
                                .py_1()
                                .rounded(px(6.0))
                                .bg(move || to_hsla(theme.geek().control_bg))
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    text(badge)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || to_hsla(theme.geek().accent)),
                                )
                                .child(
                                    text(val)
                                        .text_size(px(11.0))
                                        .text_color(move || {
                                            to_hsla(theme.geek().ink_primary)
                                        }),
                                )
                        },
                    ))
            },
        ))
        // Multi-barcode / QR action cards
        .child(when(
            move || !ocr_state.get().parsed_barcodes.is_empty(),
            move || {
                view()
                    .flex_col()
                    .gap_2()
                    .child(
                        text(move || {
                            let st = ocr_state.get();
                            format!(
                                "{} ({})",
                                MSnipL10n::tr(lang(), "扫描码"),
                                st.parsed_barcodes.len()
                            )
                        })
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || to_hsla(theme.geek().ink_secondary)),
                    )
                    .child(each(
                        barcode_items,
                        |(idx, parsed)| format!("{idx}:{}", parsed.raw_payload()),
                        move |item, _| {
                            barcode_card(
                                theme,
                                lang,
                                ocr_state,
                                toast_msg,
                                item,
                            )
                        },
                    ))
            },
        ))
}

fn barcode_card(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    ocr_state: Signal<OcrPanelState>,
    toast_msg: Signal<Option<SharedString>>,
    item: ReadSignal<(usize, ParsedBarcodePayload)>,
) -> impl IntoElement {
    let (idx, parsed) = item.get_untracked();
    let current_lang = lang();
    let sym = ocr_state
        .get_untracked()
        .barcodes
        .get(idx)
        .map(|b| b.symbology.display_name())
        .unwrap_or("QR");
    let title = parsed.short_title(current_lang);
    let actions = parsed.suggested_actions();
    let mut act_row = view().flex_row().items_center().gap_1();
    for act in actions {
        match act {
            BarcodeActionKind::Copy
            | BarcodeActionKind::CopyPassword
            | BarcodeActionKind::CopyLink
            | BarcodeActionKind::CopyTotpSecret => {
                let label = parsed.primary_copy_label(current_lang);
                let copy_val = parsed.primary_copy_value().to_owned();
                let copied_msg = parsed.copied_toast_message(current_lang);
                act_row = act_row.child(pill_button(
                    theme,
                    move || label.clone(),
                    true,
                    move || {
                        let val = copy_val.clone();
                        let msg = copied_msg.clone();
                        spawn(async move {
                            let res = blocking(move || {
                                msnip_platform::write_text_clipboard(&val)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("复制任务失败: {e}")));
                            match res {
                                Ok(()) => toast_msg
                                    .set(Some(SharedString::from(msg.clone()))),
                                Err(err) => toast_msg
                                    .set(Some(SharedString::from(err))),
                            }
                        });
                    },
                ));
            }
            BarcodeActionKind::OpenUrl
            | BarcodeActionKind::ComposeEmail
            | BarcodeActionKind::CallPhone => {
                if let (Some(url), Some(lbl)) = (
                    parsed.openable_url().map(str::to_owned),
                    parsed.open_action_label(current_lang),
                ) {
                    act_row = act_row.child(pill_button(
                        theme,
                        move || lbl.clone(),
                        false,
                        move || {
                            if let Err(err) = open_external_url(&url) {
                                toast_msg.set(Some(SharedString::from(err)));
                            }
                        },
                    ));
                }
            }
            BarcodeActionKind::SaveContact => {
                let raw_vc = parsed.raw_payload().to_owned();
                let lbl = MSnipL10n::tr(current_lang, "复制");
                let lang_copy = lang;
                act_row = act_row.child(pill_button(
                    theme,
                    move || lbl.clone(),
                    false,
                    move || {
                        let val = raw_vc.clone();
                        spawn(async move {
                            let res = blocking(move || {
                                msnip_platform::write_text_clipboard(&val)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("复制任务失败: {e}")));
                            match res {
                                Ok(()) => toast_msg.set(Some(SharedString::from(
                                    MSnipL10n::tr(lang_copy(), "已复制到剪贴板"),
                                ))),
                                Err(err) => toast_msg.set(Some(SharedString::from(err))),
                            }
                        });
                    },
                ));
            }
        }
    }
    view()
        .p_2()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || to_hsla(theme.geek().control_bg))
        .flex_col()
        .gap_1()
        .child(
            text(sym)
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || to_hsla(theme.geek().accent)),
        )
        .child(
            text(title)
                .text_size(px(11.5))
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
        .child(act_row)
}

fn ocr_table_pane(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    ocr_state: Signal<OcrPanelState>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .gap_2()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(pill_button(
                    theme,
                    move || MSnipL10n::tr(lang(), "复制 Markdown"),
                    true,
                    move || {
                        if let Some(tbl) = ocr_state.get().table_result {
                            let _ = msnip_platform::write_text_clipboard(&tbl.markdown);
                            toast_msg.set(Some(SharedString::from(MSnipL10n::tr(lang(), "已复制到剪贴板"))));
                        }
                    },
                ))
                .child(pill_button(
                    theme,
                    move || MSnipL10n::tr(lang(), "复制 TSV"),
                    false,
                    move || {
                        if let Some(tbl) = ocr_state.get().table_result {
                            let _ = msnip_platform::write_text_clipboard(&tbl.tsv);
                            toast_msg.set(Some(SharedString::from(MSnipL10n::tr(lang(), "已复制到剪贴板"))));
                        }
                    },
                )),
        )
        .child(
            scroll()
                .flex_1()
                .rounded(px(8.0))
                .border_1()
                .border_color(move || to_hsla(theme.geek().border))
                .bg(move || to_hsla(theme.geek().input_bg))
                .child(
                    view().p_3().child(
                        text(move || {
                            ocr_state
                                .get()
                                .table_result
                                .map(|t| t.markdown)
                                .unwrap_or_default()
                        })
                        .text_size(px(12.0))
                        .text_color(move || to_hsla(theme.geek().ink_primary)),
                    ),
                ),
        )
}

/// Floating Silent-Copy OCR progress toast with >2s elapsed timer and `"改看双栏"` button.
pub fn silent_ocr_toast_window(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    silent_toast: Signal<SilentOcrToastState>,
    on_switch_to_dual: impl Fn() + Copy + 'static,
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
    attrs.pointer_events = Some(WindowPointerEvents::Auto);

    app_window()
        .id("silent-ocr-toast")
        .kind(WindowKind::Panel)
        .title("MSnip OCR Progress")
        .default_size(size(px(300.0), px(48.0)))
        .attributes(attrs)
        .open(move || silent_toast.get().active)
        .content(move || {
            view()
                .flex_1()
                .items_center()
                .justify_center()
                .p_1()
                .bg(move || to_hsla(theme.geek().clear))
                .child(
                    geek_card(theme, 11.0)
                        .h(px(38.0))
                        .px_3()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            text(move || silent_toast.get().status_label(lang()))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                        )
                        .child(pill_button(
                            theme,
                            move || MSnipL10n::tr(lang(), "改看双栏"),
                            true,
                            move || {
                                silent_toast.update(|s| s.switch_to_dual());
                                on_switch_to_dual();
                            },
                        )),
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use msnip_core::Rect;
    use msnip_core::ocr::OCRDefaultPresentation;

    #[test]
    fn ocr_panel_state_formats_tables_redactions_and_barcodes() {
        let obs = vec![
            OCRLineObservation::new(Rect::new(0.05, 0.80, 0.18, 0.04), "Name"),
            OCRLineObservation::new(Rect::new(0.40, 0.80, 0.18, 0.04), "Email"),
            OCRLineObservation::new(Rect::new(0.05, 0.65, 0.18, 0.04), "Alice"),
            OCRLineObservation::new(Rect::new(0.40, 0.65, 0.35, 0.04), "alice@example.com"),
        ];
        let barcodes = vec![
            DetectedBarcode::new("https://msnip.app", Rect::new(0.1, 0.1, 0.2, 0.2), true),
            DetectedBarcode::new("WIFI:T:WPA;S:Lab;P:pass123;;", Rect::new(0.6, 0.1, 0.2, 0.2), true),
        ];
        let sens = vec![SensitiveBoxMatch::new(
            SensitiveMatchKind::Email,
            Rect::new(0.40, 0.65, 0.35, 0.04),
            "alice@example.com",
        )];
        let mut state = OcrPanelState::from_result(800, 400, "Apple 离线", obs, barcodes, sens);
        assert!(state.open);
        assert!(state.has_table());
        assert_eq!(state.parsed_barcodes.len(), 2);
        assert!(state.redaction_overlay_enabled);
        assert_eq!(state.image_summary(), "800×400 px");

        state.set_layout_mode(OCRLayoutMode::MergeParagraphs);
        assert_eq!(state.layout_mode, OCRLayoutMode::MergeParagraphs);

        state.active_tab = OcrViewTab::Table;
        assert!(state.primary_clipboard_text().contains("| Name | Email |"));
    }

    #[test]
    fn silent_ocr_toast_elapsed_and_auto_escalation() {
        let mut toast = SilentOcrToastState::default();
        toast.begin();
        assert!(toast.active);
        assert!(!toast.shows_elapsed());
        assert_eq!(toast.status_label(ResolvedLanguage::ZhHans), "正在识字…");

        toast.tick(1.5);
        assert!(!toast.shows_elapsed());
        toast.tick(1.0);
        assert!(toast.shows_elapsed());
        assert_eq!(toast.status_label(ResolvedLanguage::ZhHans), "正在识字… 2s");

        let cfg = AppConfig {
            ocr_default_presentation: OCRDefaultPresentation::Auto,
            ..AppConfig::default()
        };
        let dec = decide_ocr_presentation(
            &cfg,
            Size::new(300.0, 100.0),
            Size::new(1920.0, 1080.0),
            false,
            false,
        );
        assert!(!dec.opens_dual_pane && dec.reviews_long_result);

        let long_text = (1..=16).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let st = OcrPanelState {
            edited_text: long_text,
            ..OcrPanelState::default()
        };
        assert!(should_escalate_to_dual(dec, &st, &cfg.ocr_auto_open_policy));

        toast.switch_to_dual();
        assert!(toast.switched_to_dual && !toast.active);
    }
}
