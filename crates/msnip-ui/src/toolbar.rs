//! Dual-layer Porcelain / Frosted / Liquid Glass floating capture toolbar:
//! - Main bar (34pt): progressive left-expanding Undo/Redo, 7 core annotation
//!   tool groups, appearance/inspection pills (caliper, corner radius, watermark,
//!   backdrop), quick-save, cancel, and primary Cobalt Copy CTA.
//! - Secondary style subbar (32pt): sub-variant switcher, stroke/strength presets
//!   + fine `-`/`+`, 6 MSnip preset colors + custom color + Eyedropper (`I`),
//!   and inline text composer for `ToolKind::Text`.

use msnip_core::{
    ANNOTATION_PRESET_COLORS, AnnotationStyle, BackdropStyle, Rgba as CoreRgba, ToolKind,
    WatermarkStyle,
};
use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};

pub fn floating_dual_toolbar(
    theme: ThemeSignals,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    history_rev: Signal<u64>,
    toast_msg: Signal<Option<String>>,
) -> impl IntoElement {
    let sync = move |next: ToolbarUiState| ui_state.set(next);

    view()
        .absolute()
        .bottom(px(24.0))
        .left(px(0.0))
        .right(px(0.0))
        .flex_col()
        .items_center()
        .gap_2()
        .pointer_events(PointerEvents::BoxNone)
        // Secondary Style Subbar (revealed smoothly when any annotation tool is active)
        .child(when(
            move || ui_state.get().active_tool.is_some(),
            move || style_subbar(theme, ui_state),
        ))
        // Primary 34pt Floating Toolbar
        .child(
            geek_card(theme, 8.5)
                .h(px(36.0))
                .px_2()
                .flex_row()
                .items_center()
                .gap_1()
                .transition_all()
                .duration(110.0)
                .ease_bezier(0.22, 1.0, 0.36, 1.0)
                // 0) Progressive left-expanding Undo / Redo (only shown when stack is non-empty)
                .child(when(
                    move || {
                        let s = ui_state.get();
                        s.can_undo || s.can_redo
                    },
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(tool_btn(
                                theme,
                                move || "↶",
                                move || false,
                                move || sync(CaptureSessionStore::global().undo()),
                            ))
                            .child(tool_btn(
                                theme,
                                move || "↷",
                                move || false,
                                move || sync(CaptureSessionStore::global().redo()),
                            ))
                            .child(bar_divider(theme))
                    },
                ))
                // 1) 7 Core Annotation Tool Groups (matching ToolbarView order)
                .child(tool_btn(
                    theme,
                    move || match ui_state.get().last_shape_tool {
                        ToolKind::Ellipse => "◯▾",
                        ToolKind::Spotlight => "◉▾",
                        _ => "▭▾",
                    },
                    move || {
                        matches!(
                            ui_state.get().active_tool,
                            Some(ToolKind::Rect | ToolKind::Ellipse | ToolKind::Spotlight)
                        )
                    },
                    move || {
                        let cur = ui_state.get();
                        let active = matches!(
                            cur.active_tool,
                            Some(ToolKind::Rect | ToolKind::Ellipse | ToolKind::Spotlight)
                        );
                        let next = if active { None } else { Some(cur.last_shape_tool) };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || match ui_state.get().last_brush_tool {
                        ToolKind::Highlighter => "🖍▾",
                        ToolKind::Line => "╱▾",
                        _ => "✎▾",
                    },
                    move || {
                        matches!(
                            ui_state.get().active_tool,
                            Some(ToolKind::Pen | ToolKind::Highlighter | ToolKind::Line)
                        )
                    },
                    move || {
                        let cur = ui_state.get();
                        let active = matches!(
                            cur.active_tool,
                            Some(ToolKind::Pen | ToolKind::Highlighter | ToolKind::Line)
                        );
                        let next = if active { None } else { Some(cur.last_brush_tool) };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "↗",
                    move || ui_state.get().active_tool == Some(ToolKind::Arrow),
                    move || {
                        let next = if ui_state.get().active_tool == Some(ToolKind::Arrow) {
                            None
                        } else {
                            Some(ToolKind::Arrow)
                        };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "T▾",
                    move || ui_state.get().active_tool == Some(ToolKind::Text),
                    move || {
                        let next = if ui_state.get().active_tool == Some(ToolKind::Text) {
                            None
                        } else {
                            Some(ToolKind::Text)
                        };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(tool_btn_owned(
                    theme,
                    move || format!("①{}", ui_state.get().next_step_number),
                    move || ui_state.get().active_tool == Some(ToolKind::Step),
                    move || {
                        let next = if ui_state.get().active_tool == Some(ToolKind::Step) {
                            None
                        } else {
                            Some(ToolKind::Step)
                        };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || match ui_state.get().last_redact_tool {
                        ToolKind::GaussianBlur => "◌▾",
                        _ => "▦▾",
                    },
                    move || {
                        matches!(
                            ui_state.get().active_tool,
                            Some(ToolKind::Mosaic | ToolKind::GaussianBlur)
                        )
                    },
                    move || {
                        let cur = ui_state.get();
                        let active = matches!(
                            cur.active_tool,
                            Some(ToolKind::Mosaic | ToolKind::GaussianBlur)
                        );
                        let next = if active { None } else { Some(cur.last_redact_tool) };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "⌫",
                    move || ui_state.get().active_tool == Some(ToolKind::Eraser),
                    move || {
                        let next = if ui_state.get().active_tool == Some(ToolKind::Eraser) {
                            None
                        } else {
                            Some(ToolKind::Eraser)
                        };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                ))
                .child(bar_divider(theme))
                // 2) Inspection & Appearance Quick Toggles
                .child(tool_btn(
                    theme,
                    move || "卡尺",
                    move || ui_state.get().caliper_enabled,
                    move || {
                        let next = CaptureSessionStore::global().write(|s| {
                            s.caliper_enabled = !s.caliper_enabled;
                            s.ui_snapshot()
                        });
                        sync(next);
                    },
                ))
                .child(tool_btn_owned(
                    theme,
                    move || {
                        let r = ui_state.get().corner_radius_pt.round() as i32;
                        if r > 0 {
                            format!("R{r}")
                        } else {
                            "圆角".into()
                        }
                    },
                    move || ui_state.get().corner_radius_pt > 0.5,
                    move || sync(CaptureSessionStore::global().cycle_corner_radius()),
                ))
                .child(tool_btn(
                    theme,
                    move || match ui_state.get().watermark_style {
                        WatermarkStyle::None => "水印",
                        WatermarkStyle::Corner => "角标",
                        WatermarkStyle::Tiled => "斜纹",
                    },
                    move || ui_state.get().watermark_style != WatermarkStyle::None,
                    move || sync(CaptureSessionStore::global().cycle_watermark()),
                ))
                .child(tool_btn(
                    theme,
                    move || {
                        let b = ui_state.get().backdrop_style;
                        if b == BackdropStyle::None {
                            "衬底"
                        } else {
                            b.title()
                        }
                    },
                    move || ui_state.get().backdrop_style != BackdropStyle::None,
                    move || sync(CaptureSessionStore::global().cycle_backdrop()),
                ))
                .child(bar_divider(theme))
                // 3) Terminal Output Group: Pin, Quick Save, Cancel, Primary Copy CTA
                .child(tool_btn(
                    theme,
                    move || "贴图",
                    move || false,
                    move || {
                        let res = CaptureSessionStore::global().bake_and_pin();
                        overlay_open.set(false);
                        match res {
                            Ok((_, rev, msg)) => {
                                pins_hidden.set(false);
                                pin_rev.set(rev);
                                history_rev.update(|v| *v = v.wrapping_add(1));
                                toast_msg.set(Some(msg));
                            }
                            Err(err) => toast_msg.set(Some(format!("贴图失败: {err}"))),
                        }
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "保存",
                    move || false,
                    move || {
                        let cfg = msnip_platform::ConfigStore::global().snapshot();
                        let res = CaptureSessionStore::global()
                            .bake_and_quick_save(cfg.export_image_format);
                        overlay_open.set(false);
                        history_rev.update(|v| *v = v.wrapping_add(1));
                        match res {
                            Ok(msg) => toast_msg.set(Some(msg)),
                            Err(err) => toast_msg.set(Some(format!("保存失败: {err}"))),
                        }
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "✕",
                    move || false,
                    move || overlay_open.set(false),
                ))
                .child(
                    view()
                        .h(px(26.0))
                        .px_3()
                        .rounded(px(5.8))
                        .border_curve(BorderCurve::Continuous)
                        .bg(move || to_hsla(theme.ui().cta_top))
                        .items_center()
                        .justify_center()
                        .cursor(Cursor::Pointer)
                        .transition()
                        .duration(110.0)
                        .active(|s| s.scale(0.97))
                        .on_press(move || {
                            let res = CaptureSessionStore::global().bake_and_copy(false);
                            overlay_open.set(false);
                            history_rev.update(|v| *v = v.wrapping_add(1));
                            match res {
                                Ok(msg) => toast_msg.set(Some(msg)),
                                Err(err) => toast_msg.set(Some(format!("复制失败: {err}"))),
                            }
                        })
                        .child(
                            text("✓ 复制")
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(white()),
                        ),
                ),
        )
}

fn style_subbar(theme: ThemeSignals, ui_state: Signal<ToolbarUiState>) -> impl IntoElement {
    let sync = move |next: ToolbarUiState| ui_state.set(next);

    geek_card(theme, 8.0)
        .h(px(34.0))
        .px_2()
        .flex_row()
        .items_center()
        .gap_2()
        .transition_all()
        .duration(110.0)
        .ease_bezier(0.22, 1.0, 0.36, 1.0)
        // Sub-variant switcher for Shape / Brush / Redact / Text groups
        .child(when(
            move || {
                matches!(
                    ui_state.get().active_tool,
                    Some(ToolKind::Rect | ToolKind::Ellipse | ToolKind::Spotlight)
                )
            },
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(tool_btn(
                        theme,
                        || "矩形",
                        move || ui_state.get().active_tool == Some(ToolKind::Rect),
                        move || sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Rect))),
                    ))
                    .child(tool_btn(
                        theme,
                        || "椭圆",
                        move || ui_state.get().active_tool == Some(ToolKind::Ellipse),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Ellipse)))
                        },
                    ))
                    .child(tool_btn(
                        theme,
                        || "聚光灯",
                        move || ui_state.get().active_tool == Some(ToolKind::Spotlight),
                        move || {
                            sync(
                                CaptureSessionStore::global()
                                    .select_tool(Some(ToolKind::Spotlight)),
                            )
                        },
                    ))
                    .child(bar_divider(theme))
            },
        ))
        .child(when(
            move || {
                matches!(
                    ui_state.get().active_tool,
                    Some(ToolKind::Pen | ToolKind::Highlighter | ToolKind::Line)
                )
            },
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(tool_btn(
                        theme,
                        || "画笔",
                        move || ui_state.get().active_tool == Some(ToolKind::Pen),
                        move || sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Pen))),
                    ))
                    .child(tool_btn(
                        theme,
                        || "荧光笔",
                        move || ui_state.get().active_tool == Some(ToolKind::Highlighter),
                        move || {
                            sync(
                                CaptureSessionStore::global()
                                    .select_tool(Some(ToolKind::Highlighter)),
                            )
                        },
                    ))
                    .child(tool_btn(
                        theme,
                        || "直线",
                        move || ui_state.get().active_tool == Some(ToolKind::Line),
                        move || sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Line))),
                    ))
                    .child(bar_divider(theme))
            },
        ))
        .child(when(
            move || {
                matches!(
                    ui_state.get().active_tool,
                    Some(ToolKind::Mosaic | ToolKind::GaussianBlur)
                )
            },
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(tool_btn(
                        theme,
                        || "马赛克",
                        move || ui_state.get().active_tool == Some(ToolKind::Mosaic),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Mosaic)))
                        },
                    ))
                    .child(tool_btn(
                        theme,
                        || "毛玻璃",
                        move || ui_state.get().active_tool == Some(ToolKind::GaussianBlur),
                        move || {
                            sync(
                                CaptureSessionStore::global()
                                    .select_tool(Some(ToolKind::GaussianBlur)),
                            )
                        },
                    ))
                    .child(bar_divider(theme))
            },
        ))
        .child(when(
            move || ui_state.get().active_tool == Some(ToolKind::Text),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(tool_btn(
                        theme,
                        || "胶囊底",
                        move || ui_state.get().text_capsule,
                        move || sync(CaptureSessionStore::global().toggle_text_capsule()),
                    ))
                    .child(
                        input()
                            .w(px(120.0))
                            .h(px(24.0))
                            .px_2()
                            .rounded(px(5.0))
                            .bg(move || to_hsla(theme.geek().input_bg))
                            .text_color(move || to_hsla(theme.geek().ink_primary))
                            .text_size(px(11.5))
                            .placeholder("输入标注文字后点击画布")
                            .value(move || ui_state.get().pending_text)
                            .on_change(move |val: &str| {
                                let next = CaptureSessionStore::global().write(|s| {
                                    s.pending_text = val.to_owned();
                                    s.ui_snapshot()
                                });
                                sync(next);
                            }),
                    )
                    .child(bar_divider(theme))
            },
        ))
        // Stroke / Strength presets + `-`/`+`
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(tool_btn(
                    theme,
                    || "−",
                    || false,
                    move || {
                        let w = ui_state.get().line_width - 1.0;
                        sync(CaptureSessionStore::global().set_stroke(w));
                    },
                ))
                .child(stroke_dot(theme, ui_state, AnnotationStyle::STROKE_PRESETS[0], 5.0))
                .child(stroke_dot(theme, ui_state, AnnotationStyle::STROKE_PRESETS[1], 8.0))
                .child(stroke_dot(theme, ui_state, AnnotationStyle::STROKE_PRESETS[2], 11.0))
                .child(tool_btn(
                    theme,
                    || "+",
                    || false,
                    move || {
                        let w = ui_state.get().line_width + 1.0;
                        sync(CaptureSessionStore::global().set_stroke(w));
                    },
                ))
                .child(
                    text(move || format!("{}px", ui_state.get().line_width.round() as i32))
                        .text_size(px(11.0))
                        .text_color(move || to_hsla(theme.geek().ink_muted)),
                ),
        )
        // 6 MSnip Preset Colors + Eyedropper (`I`) when tool uses color
        .child(when(
            move || {
                !matches!(
                    ui_state.get().active_tool,
                    Some(ToolKind::Mosaic | ToolKind::GaussianBlur | ToolKind::Eraser | ToolKind::Spotlight)
                )
            },
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(bar_divider(theme))
                    .child(color_dot(theme, ui_state, 0))
                    .child(color_dot(theme, ui_state, 1))
                    .child(color_dot(theme, ui_state, 2))
                    .child(color_dot(theme, ui_state, 3))
                    .child(color_dot(theme, ui_state, 4))
                    .child(color_dot(theme, ui_state, 5))
                    .child(tool_btn(
                        theme,
                        || "吸管",
                        move || ui_state.get().eyedropper_active,
                        move || {
                            let next = CaptureSessionStore::global().write(|s| {
                                s.eyedropper_active = !s.eyedropper_active;
                                s.ui_snapshot()
                            });
                            sync(next);
                        },
                    ))
            },
        ))
}

fn stroke_dot(
    theme: ThemeSignals,
    ui_state: Signal<ToolbarUiState>,
    stroke: f64,
    dia: f64,
) -> impl IntoElement {
    let active = move || (ui_state.get().line_width - stroke).abs() < 0.8;
    view()
        .size(px(22.0))
        .rounded(px(5.0))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .bg(move || {
            if active() {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(CoreRgba(0x00000000))
            }
        })
        .on_press(move || {
            ui_state.set(CaptureSessionStore::global().set_stroke(stroke));
        })
        .child(
            view()
                .size(px(dia as f32))
                .rounded_full()
                .bg(move || {
                    if active() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().ink_secondary)
                    }
                }),
        )
}

fn color_dot(
    theme: ThemeSignals,
    ui_state: Signal<ToolbarUiState>,
    index: usize,
) -> impl IntoElement {
    let c = ANNOTATION_PRESET_COLORS[index];
    let selected = move || {
        let s = ui_state.get();
        s.custom_color.is_none() && s.color_index == index
    };
    view()
        .size(px(20.0))
        .rounded_full()
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .border_1()
        .border_color(move || {
            if selected() {
                to_hsla(theme.geek().accent)
            } else {
                to_hsla(CoreRgba(0x00000000))
            }
        })
        .on_press(move || {
            ui_state.set(CaptureSessionStore::global().set_color_index(index));
        })
        .child(
            view()
                .size(px(13.0))
                .rounded_full()
                .bg(to_hsla(c))
                .border_1()
                .border_color(to_hsla(CoreRgba(0x00000033))),
        )
}

fn bar_divider(theme: ThemeSignals) -> impl IntoElement {
    view()
        .w(px(1.0))
        .h(px(18.0))
        .mx_1()
        .bg(move || to_hsla(theme.geek().divider))
}

fn tool_btn(
    theme: ThemeSignals,
    label: impl Fn() -> &'static str + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(26.0))
        .px_2()
        .rounded(px(5.5))
        .border_curve(BorderCurve::Continuous)
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .bg(move || {
            if active() {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(CoreRgba(0x00000000))
            }
        })
        .hover(move |s| s.bg(to_hsla(theme.geek().control_hover)))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(12.0))
                .text_color(move || {
                    if active() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().ink_primary)
                    }
                }),
        )
}

fn tool_btn_owned(
    theme: ThemeSignals,
    label: impl Fn() -> String + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .h(px(26.0))
        .px_2()
        .rounded(px(5.5))
        .border_curve(BorderCurve::Continuous)
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .bg(move || {
            if active() {
                to_hsla(theme.geek().accent_soft)
            } else {
                to_hsla(CoreRgba(0x00000000))
            }
        })
        .hover(move |s| s.bg(to_hsla(theme.geek().control_hover)))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(12.0))
                .text_color(move || {
                    if active() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().ink_primary)
                    }
                }),
        )
}
