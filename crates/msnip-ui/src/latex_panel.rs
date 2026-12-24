//! LaTeX formula recognition floating panel (`Raw`, `$...$`, `$$...$$`, `\[...\]`
//! wrap format selector, editable formula output, engine badge, and copy action).

use msnip_core::config::AppConfig;
use msnip_core::i18n::{MSnipL10n, ResolvedLanguage};
use msnip_core::ocr::{LatexEngineKind, LatexPostProcessor, LatexWrapFormat};
use msnip_platform::ConfigStore;
use nsh_core::desktop::{
    TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowFrameStyle,
    WindowKind, WindowLevel, WindowPointerEvents,
};
use nsh_core::element::desktop::window as app_window;
use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};
use crate::ui::{ButtonSize, ButtonVariant, Icon, icon_button, primary_button, segmented};

/// Reactive state for the LaTeX Formula Recognition panel.
#[derive(Debug, Clone, PartialEq)]
pub struct LatexPanelState {
    pub open: bool,
    pub raw_latex: String,
    pub wrap_format: LatexWrapFormat,
    pub engine_kind: LatexEngineKind,
    pub engine_label: String,
    pub image_summary: String,
}

impl Default for LatexPanelState {
    fn default() -> Self {
        Self {
            open: false,
            raw_latex: String::new(),
            wrap_format: LatexWrapFormat::BlockDollar,
            engine_kind: LatexEngineKind::OfflineBasic,
            engine_label: String::new(),
            image_summary: String::new(),
        }
    }
}

impl LatexPanelState {
    pub fn from_result(
        latex: &str,
        engine_kind: LatexEngineKind,
        engine_label: impl Into<String>,
        wrap_format: LatexWrapFormat,
        width: u32,
        height: u32,
    ) -> Self {
        let clean = LatexPostProcessor::strip_fences_and_delimiters(latex);
        let image_summary = if width > 0 && height > 0 {
            format!("{width}×{height} px")
        } else {
            String::new()
        };
        Self {
            open: true,
            raw_latex: clean,
            wrap_format,
            engine_kind,
            engine_label: engine_label.into(),
            image_summary,
        }
    }

    pub fn formatted_output(&self) -> String {
        self.wrap_format.wrap(&self.raw_latex)
    }

    pub fn set_wrap_format(&mut self, fmt: LatexWrapFormat) {
        self.wrap_format = fmt;
    }

    pub fn set_raw_latex(&mut self, raw: impl Into<String>) {
        self.raw_latex = raw.into();
    }
}

/// Floating LaTeX formula recognition panel (`WindowKind::Panel`).
pub fn latex_panel_window(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    latex_state: Signal<LatexPanelState>,
    cfg: Signal<AppConfig>,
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
    attrs.resizable = Some(true);
    attrs.focusable = Some(true);
    attrs.activate = Some(true);
    attrs.close_on_escape = Some(true);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);

    app_window()
        .id("latex-panel")
        .kind(WindowKind::Panel)
        .title("MSnip LaTeX")
        .default_size(size(px(580.0), px(340.0)))
        .attributes(attrs)
        .open(move || latex_state.get().open)
        .on_open_change(move |e| {
            latex_state.update(|s| s.open = e.open);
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
                        // Top bar: title, image size, engine badge, close
                        .child(
                            view()
                                .h(px(42.0))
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
                                            text(move || MSnipL10n::tr(lang(), "公式"))
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(move || {
                                                    to_hsla(theme.geek().ink_primary)
                                                }),
                                        )
                                        .child(
                                            text(move || latex_state.get().image_summary)
                                                .text_size(px(11.0))
                                                .text_color(move || {
                                                    to_hsla(theme.geek().ink_muted)
                                                }),
                                        )
                                        .child(
                                            view()
                                                .px_2()
                                                .h(px(20.0))
                                                .rounded(px(5.0))
                                                .bg(move || to_hsla(theme.geek().accent_soft))
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    text(move || {
                                                        let s = latex_state.get();
                                                        if s.engine_label.is_empty() {
                                                            s.engine_kind.short_name(lang())
                                                        } else {
                                                            s.engine_label
                                                        }
                                                    })
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(move || {
                                                        to_hsla(theme.geek().accent)
                                                    }),
                                                ),
                                        ),
                                )
                                .child(
                                    view().window_drag(false).child(icon_button(
                                        theme,
                                        ButtonVariant::Ghost,
                                        ButtonSize::IconSmall,
                                        Icon::X,
                                        || "关闭公式面板".into(),
                                        move || latex_state.update(|s| s.open = false),
                                    )),
                                ),
                        )
                        // Body: wrap format segmented bar, editable formula input, formatted preview, copy CTA
                        .child(
                            view()
                                .flex_1()
                                .p_3()
                                .flex_col()
                                .gap_3()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            view()
                                                .flex_row()
                                                .p_1()
                                                .gap_1()
                                                .rounded(px(7.0))
                                                .bg(move || to_hsla(theme.geek().seg_track_bg))
                                                .child(wrap_btn(
                                                    theme,
                                                    lang,
                                                    latex_state,
                                                    cfg,
                                                    LatexWrapFormat::Raw,
                                                ))
                                                .child(wrap_btn(
                                                    theme,
                                                    lang,
                                                    latex_state,
                                                    cfg,
                                                    LatexWrapFormat::InlineDollar,
                                                ))
                                                .child(wrap_btn(
                                                    theme,
                                                    lang,
                                                    latex_state,
                                                    cfg,
                                                    LatexWrapFormat::BlockDollar,
                                                ))
                                                .child(wrap_btn(
                                                    theme,
                                                    lang,
                                                    latex_state,
                                                    cfg,
                                                    LatexWrapFormat::DisplayBrackets,
                                                )),
                                        )
                                        .child(primary_button(
                                            theme,
                                            move || MSnipL10n::tr(lang(), "复制公式"),
                                            move || {
                                                let out = latex_state.get().formatted_output();
                                                spawn(async move {
                                                    let res = blocking(move || {
                                                        msnip_platform::write_text_clipboard(&out)
                                                    })
                                                    .await
                                                    .unwrap_or_else(|e| {
                                                        Err(format!("复制任务失败: {e}"))
                                                    });
                                                    match res {
                                                        Ok(()) => toast_msg.set(Some(SharedString::from(MSnipL10n::tr(
                                                            lang(),
                                                            "已复制到剪贴板",
                                                        )))),
                                                        Err(err) => toast_msg.set(Some(SharedString::from(err))),
                                                    }
                                                });
                                            },
                                        )),
                                )
                                .child(
                                    input()
                                        .h(px(84.0))
                                        .w_full()
                                        .p_2()
                                        .rounded(px(8.0))
                                        .border_1()
                                        .border_color(move || to_hsla(theme.geek().border))
                                        .bg(move || to_hsla(theme.geek().input_bg))
                                        .text_color(move || to_hsla(theme.geek().ink_primary))
                                        .text_size(px(13.0))
                                        .value(move || latex_state.get().raw_latex)
                                        .on_change(move |val: &str| {
                                            latex_state.update(|s| s.set_raw_latex(val));
                                        }),
                                )
                                .child(
                                    view()
                                        .flex_1()
                                        .p_3()
                                        .rounded(px(8.0))
                                        .border_1()
                                        .border_color(move || to_hsla(theme.geek().divider))
                                        .bg(move || to_hsla(theme.geek().control_bg))
                                        .child(
                                            text(move || latex_state.get().formatted_output())
                                                .text_size(px(12.5))
                                                .text_color(move || {
                                                    to_hsla(theme.geek().ink_secondary)
                                                }),
                                        ),
                                ),
                        ),
                )
        })
}

fn wrap_btn(
    theme: ThemeSignals,
    lang: impl Fn() -> ResolvedLanguage + Copy + 'static,
    latex_state: Signal<LatexPanelState>,
    cfg: Signal<AppConfig>,
    target: LatexWrapFormat,
) -> impl IntoElement {
    segmented(
        theme,
        move || target.short_title(lang()),
        move || latex_state.get().wrap_format == target,
        move || {
            latex_state.update(|s| s.set_wrap_format(target));
            cfg.set(ConfigStore::global().update(|c| c.latex_wrap_format = target));
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latex_panel_state_strips_fences_and_switches_wraps() {
        let mut st = LatexPanelState::from_result(
            "```latex\n$$E = mc^2$$\n```",
            LatexEngineKind::OfflineBasic,
            "Offline Basic",
            LatexWrapFormat::BlockDollar,
            240,
            80,
        );
        assert!(st.open);
        assert_eq!(st.raw_latex, "E = mc^2");
        assert_eq!(st.image_summary, "240×80 px");
        assert_eq!(st.formatted_output(), "$$\nE = mc^2\n$$");

        st.set_wrap_format(LatexWrapFormat::InlineDollar);
        assert_eq!(st.formatted_output(), "$E = mc^2$");

        st.set_wrap_format(LatexWrapFormat::DisplayBrackets);
        assert_eq!(st.formatted_output(), "\\[\nE = mc^2\n\\]");

        st.set_wrap_format(LatexWrapFormat::Raw);
        assert_eq!(st.formatted_output(), "E = mc^2");
    }
}
