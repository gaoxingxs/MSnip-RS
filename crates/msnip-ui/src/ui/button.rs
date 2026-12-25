//! Styled buttons over `nsh_base::Button`. Base owns presses, keyboard
//! activation, focus, disabled state and the button role; this layer owns
//! the app's variants, sizes, focus ring and motion.

use nsh_base::{ButtonElement, button as base_button};
use nsh_core::prelude::*;

use crate::theme_bridge::{ThemeSignals, to_hsla};
use crate::ui::icon::{Icon, icon};
use crate::ui::motion;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Subtle,
    Accent,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    Toolbar,
    Small,
    Medium,
    Large,
    IconToolbar,
    IconSmall,
    IconMicro,
    Fill,
}

impl ButtonSize {
    pub const fn height(self) -> f32 {
        match self {
            Self::Toolbar | Self::Small | Self::IconToolbar | Self::IconSmall => 26.0,
            Self::IconMicro => 18.0,
            Self::Fill => 0.0,
            Self::Medium => 28.0,
            Self::Large => 32.0,
        }
    }

    pub const fn padding_x(self) -> f32 {
        match self {
            Self::Toolbar => 5.0,
            Self::Small => 8.0,
            Self::Medium | Self::Large => 12.0,
            Self::IconToolbar | Self::IconSmall | Self::IconMicro | Self::Fill => 0.0,
        }
    }

    pub const fn radius(self) -> f32 {
        match self {
            Self::Toolbar | Self::IconToolbar => 5.5,
            Self::Small | Self::IconSmall => 6.0,
            Self::IconMicro => 4.0,
            Self::Fill => 6.0,
            Self::Medium => 6.0,
            Self::Large => 8.0,
        }
    }

    pub const fn font_size(self) -> f32 {
        match self {
            Self::Toolbar | Self::Small | Self::IconSmall | Self::IconMicro | Self::Fill => 11.5,
            Self::Medium => 12.0,
            Self::Large => 13.0,
            Self::IconToolbar => 11.5,
        }
    }

    pub const fn icon_size(self) -> f32 {
        match self {
            Self::Toolbar | Self::IconToolbar => 15.0,
            Self::Small | Self::IconSmall | Self::Medium | Self::Large => 15.0,
            Self::IconMicro => 11.0,
            Self::Fill => 15.0,
        }
    }

    pub const fn is_icon(self) -> bool {
        matches!(self, Self::IconToolbar | Self::IconSmall | Self::IconMicro)
    }
}

pub fn button(theme: ThemeSignals, variant: ButtonVariant, size: ButtonSize) -> ButtonElement {
    let b = base_button()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .when(size.height() > 0.0, move |b| b.h(px(size.height())))
        .px(px(size.padding_x()))
        .rounded(px(size.radius()))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .transition()
        .duration(motion::FAST_MS)
        .ease_out()
        .active(|s| {
            if reduce_motion() {
                s
            } else {
                s.scale(if size.is_icon() {
                    motion::ICON_PRESS_SCALE
                } else {
                    motion::PRESS_SCALE
                })
            }
        })
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_color(move || to_hsla(theme.geek().accent))
                .outline_offset(px(2.0))
        })
        .disabled_style(|s| s.opacity(0.45))
        .hover(move |s| match variant {
            ButtonVariant::Primary => s.bg(move || to_hsla(theme.ui().accent_hover)),
            ButtonVariant::Secondary => s.bg(move || to_hsla(theme.geek().control_hover)),
            ButtonVariant::Ghost | ButtonVariant::Subtle => {
                s.bg(move || to_hsla(theme.geek().hover_soft))
            }
            ButtonVariant::Accent => s.bg(move || to_hsla(theme.geek().control_hover)),
            ButtonVariant::Danger => s
                .bg(move || to_hsla(theme.geek().window_close_hover))
                .text_color(move || to_hsla(theme.geek().on_accent)),
        });

    match variant {
        ButtonVariant::Primary => b
            .bg(move || to_hsla(theme.ui().cta_top))
            .border_color(move || to_hsla(theme.geek().clear)),
        ButtonVariant::Secondary => b
            .bg(move || to_hsla(theme.geek().control_bg))
            .border_color(move || to_hsla(theme.geek().border)),
        ButtonVariant::Ghost => b
            .bg(move || to_hsla(theme.geek().clear))
            .border_color(move || to_hsla(theme.geek().clear)),
        ButtonVariant::Subtle => b
            .bg(move || to_hsla(theme.geek().clear))
            .border_color(move || to_hsla(theme.geek().clear)),
        ButtonVariant::Accent => b
            .bg(move || to_hsla(theme.geek().accent_soft))
            .border_color(move || to_hsla(theme.geek().accent_soft)),
        ButtonVariant::Danger => b
            .bg(move || to_hsla(theme.geek().clear))
            .border_color(move || to_hsla(theme.geek().clear)),
    }
}

fn text_color(theme: ThemeSignals, variant: ButtonVariant) -> Hsla {
    match variant {
        ButtonVariant::Primary | ButtonVariant::Danger => to_hsla(theme.geek().on_accent),
        ButtonVariant::Secondary | ButtonVariant::Ghost | ButtonVariant::Accent => {
            to_hsla(theme.geek().ink_primary)
        }
        ButtonVariant::Subtle => to_hsla(theme.geek().ink_secondary),
    }
}

fn icon_color(theme: ThemeSignals, variant: ButtonVariant) -> Hsla {
    text_color(theme, variant)
}

/// A text button. The base button supplies role, keyboard and focus behavior.
pub fn text_button(
    theme: ThemeSignals,
    variant: ButtonVariant,
    size: ButtonSize,
    label: impl Fn() -> String + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    button(theme, variant, size)
        .accessibility_label(move || Some(name().into()))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(size.font_size()))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || text_color(theme, variant)),
        )
}

/// An icon-only button with a required accessible name.
pub fn icon_button(
    theme: ThemeSignals,
    variant: ButtonVariant,
    size: ButtonSize,
    glyph: Icon,
    label: impl Fn() -> String + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    let b = button(theme, variant, size);
    let b = if size.is_icon() {
        b.w(px(size.height()))
    } else {
        b
    };
    b.accessibility_label(move || Some(name().into()))
        .on_press(on_press)
        .child(icon(glyph, size.icon_size(), move || {
            icon_color(theme, variant)
        }))
}

/// A toggle button (tool selection, etc.) with selected styling owned by ui.
pub fn icon_toggle_button(
    theme: ThemeSignals,
    variant: ButtonVariant,
    size: ButtonSize,
    glyph: Icon,
    extra_glyph: Option<Icon>,
    label: impl Fn() -> String + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    let b = button(theme, variant, size)
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().clear))
        })
        .accessibility_label(move || Some(name().into()))
        .on_press(on_press);
    let grouped = extra_glyph.is_some();
    let b = if size.is_icon() {
        if grouped {
            // Grouped tool button: keep the leading icon on the same optical
            // spine as plain icon buttons while reserving room for the chevron.
            b.w(px(size.height() + 8.0))
                .pl(px(3.0))
                .pr(px(2.0))
                .justify_start()
        } else {
            b.w(px(size.height()))
        }
    } else {
        b
    };
    let fg = move || {
        if selected() {
            to_hsla(theme.geek().accent)
        } else {
            icon_color(theme, variant)
        }
    };
    let mut content =
        view()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(icon(glyph, size.icon_size(), fg));
    if let Some(extra) = extra_glyph {
        content = content.child(icon(extra, 9.0, fg));
    }
    b.child(content)
}

/// A segmented-control option built on Button with selected state exposed.
pub fn segmented(
    theme: ThemeSignals,
    label: impl Fn() -> String + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    button(theme, ButtonVariant::Ghost, ButtonSize::Toolbar)
        .h(px(26.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .flex_none()
        .whitespace_nowrap()
        .selected(selected)
        .selected_style(move |s| s.bg(move || to_hsla(theme.geek().seg_active_bg)))
        .accessibility_label(move || Some(name().into()))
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

/// The shared segmented-control track container. Pair with `segmented` options
/// (or compact Ghost stepper controls) so every button group shares one track,
/// 26pt option height, 2pt inner gap and 6pt option radius.
pub fn segmented_track(theme: ThemeSignals) -> View {
    view()
        .flex_row()
        .items_center()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || to_hsla(theme.geek().seg_track_bg))
}

/// A custom-content choice (colour dot, stroke swatch, pill) with selected
/// state, accessible name and the same focus/motion contract as buttons.
pub fn choice_button(
    theme: ThemeSignals,
    size: ButtonSize,
    label: impl Fn() -> String + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    let b = button(theme, ButtonVariant::Ghost, size)
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().accent))
        })
        .accessibility_label(move || Some(name().into()))
        .on_press(on_press);
    if size.is_icon() {
        b.w(px(size.height()))
    } else {
        b
    }
}

/// A bordered toggle-style text button (language, format, shelf mode).
pub fn toggle_text_button(
    theme: ThemeSignals,
    label: impl Fn() -> String + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    button(theme, ButtonVariant::Secondary, ButtonSize::Toolbar)
        .selected(selected)
        .selected_style(move |s| {
            s.bg(move || to_hsla(theme.geek().accent_soft))
                .border_color(move || to_hsla(theme.geek().accent_soft))
        })
        .accessibility_label(move || Some(name().into()))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || to_hsla(theme.geek().ink_primary)),
        )
}

/// An icon + text button (e.g. the primary copy CTA).
pub fn icon_text_button(
    theme: ThemeSignals,
    variant: ButtonVariant,
    size: ButtonSize,
    glyph: Icon,
    label: impl Fn() -> String + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    button(theme, variant, size)
        .accessibility_label(move || Some(name().into()))
        .on_press(on_press)
        .child(icon(glyph, size.icon_size(), move || {
            icon_color(theme, variant)
        }))
        .child(
            text(label)
                .text_size(px(size.font_size()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || text_color(theme, variant)),
        )
}

/// A compact toolbar toggle with optional icon and dynamic text label.
pub fn toggle_label_button(
    theme: ThemeSignals,
    glyph: Option<Icon>,
    size: ButtonSize,
    label: impl Fn() -> String + Clone + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let name = label.clone();
    let b = button(theme, ButtonVariant::Ghost, size)
        .selected(selected)
        .selected_style(move |s| s.bg(move || to_hsla(theme.geek().accent_soft)))
        .accessibility_label(move || Some(name().into()))
        .on_press(on_press);
    let mut content = view().flex_row().items_center().gap(px(4.0));
    if let Some(g) = glyph {
        content = content.child(icon(g, size.icon_size(), move || {
            if selected() {
                to_hsla(theme.geek().accent)
            } else {
                to_hsla(theme.geek().ink_primary)
            }
        }));
    }
    b.child(
        content.child(
            text(label)
                .text_size(px(size.font_size()))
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

/// A compact pill-style secondary/emphasized button.
pub fn pill_button(
    theme: ThemeSignals,
    label: impl Fn() -> String + Clone + 'static,
    emphasized: bool,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    text_button(
        theme,
        if emphasized {
            ButtonVariant::Accent
        } else {
            ButtonVariant::Secondary
        },
        ButtonSize::Toolbar,
        label,
        on_press,
    )
}

/// The standard medium primary action button.
pub fn primary_button(
    theme: ThemeSignals,
    label: impl Fn() -> String + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    text_button(
        theme,
        ButtonVariant::Primary,
        ButtonSize::Medium,
        label,
        on_press,
    )
}
