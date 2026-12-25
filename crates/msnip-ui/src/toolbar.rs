//! Dual-layer Porcelain / Frosted / Liquid Glass floating capture toolbar:
//! - Main bar (34pt): progressive left-expanding Undo/Redo, 7 core annotation
//!   tool groups, appearance/inspection pills (caliper, corner radius, watermark,
//!   backdrop), quick-save, cancel, and primary Cobalt Copy CTA.
//! - Secondary style subbar (32pt): sub-variant switcher, stroke/strength presets
//!   + fine `-`/`+`, 6 MSnip preset colors + custom color + Eyedropper (`I`),
//!     and inline text composer for `ToolKind::Text`.

use msnip_core::{
    ANNOTATION_PRESET_COLORS, AnnotationStyle, AppConfig, BackdropStyle, ToolKind, WatermarkStyle,
};
use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::latex_panel::LatexPanelState;
use crate::ocr_panel::{
    OcrPanelState, SilentOcrToastState, decide_ocr_presentation, should_escalate_to_dual,
};
use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};
use crate::ui::{
    ButtonSize, ButtonVariant, Icon, choice_button, icon_button, icon_text_button,
    icon_toggle_button, toggle_label_button,
};

/// Toolbar metrics shared with placement and hit testing.
const BAR_PAD_X: f64 = 8.0;
/// Space around section dividers between top-level bar groups.
const SECTION_GAP: f64 = 6.0;
/// Inner gap between the icon-only core annotation tools.
const TOOL_GAP: f64 = 4.0;
/// Inner gap between icon+label pills in the same section.
const PILL_GAP: f64 = 2.0;
const UNDO_GAP: f64 = 2.0;
const CONTROL_H: f64 = 26.0;
const GROUPED_W: f64 = 34.0;
const LABEL_GAP: f64 = 4.0;
const COPY_PAD_X: f64 = 8.0;

fn label_text_width(label: &str) -> f64 {
    let font = ButtonSize::Toolbar.font_size() as f64;
    label
        .chars()
        .map(|c| if c.is_ascii() { font * 0.62 } else { font * 1.1 })
        .sum()
}

fn label_button_width(label: &str) -> f64 {
    // Border 1pt each side + horizontal inset + icon + gap + text.
    2.0 + ButtonSize::Toolbar.padding_x() as f64 * 2.0
        + ButtonSize::Toolbar.icon_size() as f64
        + LABEL_GAP
        + label_text_width(label)
}

fn copy_button_width() -> f64 {
    label_button_width("复制") + (COPY_PAD_X - ButtonSize::Toolbar.padding_x() as f64) * 2.0
}

fn row_width(widths: &[f64], gap: f64) -> f64 {
    let sum: f64 = widths.iter().sum();
    if widths.is_empty() {
        0.0
    } else {
        sum + gap * (widths.len() as f64 - 1.0)
    }
}

/// Width of the primary toolbar row for the current labels and undo state.
/// Mirrors the nested group containers of `floating_dual_toolbar` exactly.
fn main_bar_width(state: &ToolbarUiState) -> f64 {
    let has_undo = state.can_undo || state.can_redo;
    let mut items: Vec<f64> = Vec::new();
    if has_undo {
        items.push(row_width(&[CONTROL_H, CONTROL_H], UNDO_GAP));
        items.push(1.0); // divider
    }
    items.push(row_width(
        &[
            GROUPED_W, // shape
            GROUPED_W, // brush
            CONTROL_H, // arrow
            GROUPED_W, // text
            CONTROL_H, // step
            GROUPED_W, // redact
            CONTROL_H, // eraser
        ],
        TOOL_GAP,
    ));
    items.push(1.0); // divider
    let corner_label = {
        let r = state.corner_radius_pt.round() as i32;
        if r > 0 {
            format!("R{r}")
        } else {
            "圆角".to_owned()
        }
    };
    let watermark_label = match state.watermark_style {
        WatermarkStyle::None => "水印".to_owned(),
        WatermarkStyle::Corner => "角标".to_owned(),
        WatermarkStyle::Tiled => "斜纹".to_owned(),
    };
    let backdrop_label = if state.backdrop_style == BackdropStyle::None {
        "衬底".to_owned()
    } else {
        state.backdrop_style.title().to_owned()
    };
    let appearance: Vec<f64> = [
        "卡尺".to_owned(),
        corner_label,
        watermark_label,
        backdrop_label,
    ]
    .iter()
    .map(|s| label_button_width(s))
    .collect();
    items.push(row_width(&appearance, PILL_GAP));
    items.push(1.0); // divider
    let intelligence: Vec<f64> = ["识字", "公式", "打码", "扫码", "长图"]
        .iter()
        .map(|s| label_button_width(s))
        .collect();
    items.push(row_width(&intelligence, PILL_GAP));
    items.push(1.0); // divider
    items.push(row_width(
        &[
            label_button_width("贴图"),
            label_button_width("保存"),
            CONTROL_H,
            copy_button_width(),
        ],
        PILL_GAP,
    ));
    row_width(&items, SECTION_GAP) + BAR_PAD_X * 2.0 + 2.0
}

/// Computed logical placement of the floating dual toolbar anchored to the selection rect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarPlacement {
    pub visible: bool,
    pub left: f32,
    pub top: f32,
    pub subbar_above: bool,
    pub align_end: bool,
}

pub fn compute_toolbar_placement(state: &ToolbarUiState) -> ToolbarPlacement {
    if !state.selection_active || state.is_dragging_new || state.sel_w < 4 || state.sel_h < 4 {
        return ToolbarPlacement {
            visible: false,
            left: 0.0,
            top: 0.0,
            subbar_above: false,
            align_end: true,
        };
    }

    let vw = if state.viewport_w > 1.0 {
        state.viewport_w
    } else {
        state.frame_w.max(1.0)
    };
    let vh = if state.viewport_h > 1.0 {
        state.viewport_h
    } else {
        state.frame_h.max(1.0)
    };
    let sx = vw / state.frame_w.max(1.0);
    let sy = vh / state.frame_h.max(1.0);

    let sel_t = state.sel_y as f64 * sy;
    let sel_r = (state.sel_x + state.sel_w) as f64 * sx;
    let sel_b = (state.sel_y + state.sel_h) as f64 * sy;

    let main_w = main_bar_width(state);
    let main_h: f64 = 36.0;
    let has_sub = state.has_subbar();
    let sub_h: f64 = if has_sub { 34.0 + 6.0 } else { 0.0 };
    let total_h = main_h + sub_h;
    let gap = 10.0;
    let margin = 10.0;

    // Right-align to selection's right edge (matching macOS MSnip OverlayToolbarLayout),
    // clamped cleanly within the overlay viewport safe area.
    let max_left = (vw - main_w - margin).max(margin);
    let raw_left = sel_r - main_w;
    let left = raw_left.clamp(margin, max_left);
    let align_end = raw_left >= margin;

    // Prefer below selection -> flip above selection -> dock inside bottom-right of full-screen selection.
    let below_top = sel_b + gap;
    let above_top = sel_t - gap - total_h;
    let (top, subbar_above) = if below_top + total_h + margin <= vh {
        (below_top, false)
    } else if above_top >= margin {
        (above_top, true)
    } else {
        let inside_top =
            (sel_b - total_h - 12.0).clamp(margin, (vh - total_h - margin).max(margin));
        (inside_top, true)
    };

    ToolbarPlacement {
        visible: true,
        left: left.round() as f32,
        top: top.round() as f32,
        subbar_above,
        align_end,
    }
}

/// Toolbar placement in the local logical coordinates of overlay window
/// `screen_index`, or hidden when the toolbar's center lies on another screen.
pub fn compute_toolbar_placement_for_screen(
    state: &ToolbarUiState,
    screen_index: usize,
) -> ToolbarPlacement {
    let mut p = compute_toolbar_placement(state);
    if !p.visible {
        return p;
    }
    let Some(sr) = CaptureSessionStore::global().read(|s| s.desktop.screen_rect(screen_index))
    else {
        return p;
    };
    let main_w = main_bar_width(state);
    let has_sub = state.has_subbar();
    let total_h: f64 = 36.0 + if has_sub { 34.0 + 6.0 } else { 0.0 };
    let center = msnip_core::Point::new(p.left as f64 + main_w * 0.5, p.top as f64 + total_h * 0.5);
    if !sr.contains_point(center) {
        p.visible = false;
        return p;
    }
    p.left = (p.left as f64 - sr.x) as f32;
    p.top = (p.top as f64 - sr.y) as f32;
    p
}

/// Logical hit-test rectangles `(main_bar, style_subbar)` with 4pt padding so
/// canvas pointer gestures never swallow or leak clicks intended for the floating toolbar.
pub fn toolbar_hit_rects(
    state: &ToolbarUiState,
) -> (Option<msnip_core::Rect>, Option<msnip_core::Rect>) {
    let p = compute_toolbar_placement(state);
    if !p.visible {
        return (None, None);
    }
    let main_w = main_bar_width(state);
    let main_h: f64 = 36.0;
    let has_sub = state.has_subbar();
    let sub_h: f64 = 34.0;
    let gap: f64 = 6.0;
    let pad: f64 = 4.0;
    let x = p.left as f64;
    let y = p.top as f64;

    if has_sub {
        let (main_y, sub_y) = if p.subbar_above {
            (y + sub_h + gap, y)
        } else {
            (y, y + main_h + gap)
        };
        (
            Some(msnip_core::Rect::new(
                x - pad,
                main_y - pad,
                main_w + pad * 2.0,
                main_h + pad * 2.0,
            )),
            Some(msnip_core::Rect::new(
                x - pad,
                sub_y - pad,
                main_w + pad * 2.0,
                sub_h + pad * 2.0,
            )),
        )
    } else {
        (
            Some(msnip_core::Rect::new(
                x - pad,
                y - pad,
                main_w + pad * 2.0,
                main_h + pad * 2.0,
            )),
            None,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub fn floating_dual_toolbar(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    ui_state: Signal<ToolbarUiState>,
    overlay_open: Signal<bool>,
    pin_rev: Signal<u64>,
    pins_hidden: Signal<bool>,
    history_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
    ocr_state: Signal<OcrPanelState>,
    silent_ocr_toast: Signal<SilentOcrToastState>,
    latex_state: Signal<LatexPanelState>,
    screen_index: usize,
) -> impl IntoElement {
    let sync = move |next: ToolbarUiState| ui_state.set(next);

    when(
        move || compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).visible,
        move || {
            view()
                .absolute()
                .left(move || px(compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).left))
                .top(move || px(compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).top))
                .flex_col()
                .style_when(
                    move || compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).align_end,
                    |s| s.items_end(),
                )
                .style_when(
                    move || !compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).align_end,
                    |s| s.items_start(),
                )
                .gap(px(6.0))
                .pointer_events(PointerEvents::BoxNone)
                // Secondary Style Subbar ABOVE main bar when anchored above/inside selection
                .child(when(
                    move || {
                        let s = ui_state.get();
                        s.has_subbar() && compute_toolbar_placement(&s).subbar_above
                    },
                    move || style_subbar(theme, ui_state),
                ))
                // Primary 36pt Floating Toolbar
                .child(
                    geek_card(theme, 8.5)
                        .h(px(36.0))
                        .px(px(BAR_PAD_X as f32))
                        .flex_row()
                        .items_center()
                        .gap(px(SECTION_GAP as f32))
                        .on_mouse_enter(move |_: &MouseEvent| {
                            CaptureSessionStore::global().set_toolbar_hovered(true);
                        })
                        .on_mouse_leave(move |_: &MouseEvent| {
                            CaptureSessionStore::global().set_toolbar_hovered(false);
                        })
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
                            .gap(px(UNDO_GAP as f32))
                            .child(icon_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::IconToolbar,
                                Icon::Undo,
                                || "撤销".into(),
                                move || sync(CaptureSessionStore::global().undo()),
                            ))
                            .child(icon_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::IconToolbar,
                                Icon::Redo,
                                || "重做".into(),
                                move || sync(CaptureSessionStore::global().redo()),
                            ))
                    },
                ))
                .child(when(
                    move || {
                        let s = ui_state.get();
                        s.can_undo || s.can_redo
                    },
                    move || bar_divider(theme),
                ))
                // 1) 7 Core Annotation Tool Groups (matching ToolbarView order)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(TOOL_GAP as f32))
                        .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Rect,
                    Some(Icon::ChevronDown),
                    || "形状工具".into(),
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
                .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Pen,
                    Some(Icon::ChevronDown),
                    || "画笔工具".into(),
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
                .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Arrow,
                    None,
                    || "箭头".into(),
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
                .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Type,
                    Some(Icon::ChevronDown),
                    || "文字".into(),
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
                .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Step,
                    None,
                    move || format!("步骤 {}", ui_state.get().next_step_number),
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
                .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Mosaic,
                    Some(Icon::ChevronDown),
                    || "打码工具".into(),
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
                .child(icon_toggle_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Eraser,
                    None,
                    || "橡皮擦".into(),
                    move || ui_state.get().active_tool == Some(ToolKind::Eraser),
                    move || {
                        let next = if ui_state.get().active_tool == Some(ToolKind::Eraser) {
                            None
                        } else {
                            Some(ToolKind::Eraser)
                        };
                        sync(CaptureSessionStore::global().select_tool(next));
                    },
                )))
                .child(bar_divider(theme))
                // 2) Inspection & Appearance Quick Toggles
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(PILL_GAP as f32))
                        .child(toggle_label_button(
                    theme,
                    Some(Icon::Caliper),
                    ButtonSize::Toolbar,
                    || "卡尺".into(),
                    move || ui_state.get().caliper_enabled,
                    move || {
                        let next = CaptureSessionStore::global().write(|s| {
                            s.caliper_enabled = !s.caliper_enabled;
                            s.ui_snapshot()
                        });
                        sync(next);
                    },
                ))
                .child(toggle_label_button(
                    theme,
                    Some(Icon::CornerRadius),
                    ButtonSize::Toolbar,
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
                .child(toggle_label_button(
                    theme,
                    Some(Icon::Watermark),
                    ButtonSize::Toolbar,
                    move || match ui_state.get().watermark_style {
                        WatermarkStyle::None => "水印".into(),
                        WatermarkStyle::Corner => "角标".into(),
                        WatermarkStyle::Tiled => "斜纹".into(),
                    },
                    move || ui_state.get().watermark_style != WatermarkStyle::None,
                    move || sync(CaptureSessionStore::global().cycle_watermark()),
                ))
                .child(toggle_label_button(
                    theme,
                    Some(Icon::Backdrop),
                    ButtonSize::Toolbar,
                    move || {
                        let b = ui_state.get().backdrop_style;
                        if b == BackdropStyle::None {
                            "衬底".into()
                        } else {
                            b.title().to_owned()
                        }
                    },
                    move || ui_state.get().backdrop_style != BackdropStyle::None,
                    move || sync(CaptureSessionStore::global().cycle_backdrop()),
                )))
                .child(bar_divider(theme))
                // 2.5) M3/M4 Intelligence Actions: OCR, LaTeX, One-Click Redact, Multi-Code, Longshot
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(PILL_GAP as f32))
                        .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::ScanText,
                    || "识字".into(),
                    move || {
                        let current_cfg = cfg.get();
                        let crop = match CaptureSessionStore::global().crop_selection_rgba() {
                            Ok(c) => c,
                            Err(err) => {
                                toast_msg.set(Some(SharedString::from(err)));
                                return;
                            }
                        };
                        let decision = decide_ocr_presentation(
                            &current_cfg,
                            crop.image_size_pt(),
                            crop.screen_size_pt,
                            crop.is_long_image,
                            false,
                        );
                        let (w, h) = (crop.width, crop.height);
                        // Keep the capture overlay mounted until OCR finishes: closing it
                        // here would dispose this window's reactive owner and cancel the
                        // spawned OCR task, making the screenshot area just vanish.
                        if !decision.opens_dual_pane {
                            silent_ocr_toast.update(|s| s.begin());
                        }
                        spawn(async move {
                            let ocr_res = blocking(move || {
                                CaptureSessionStore::global().invoke_ocr_hook(crop)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("识字任务失败: {e}")));
                            match ocr_res {
                                Ok(res) => {
                                    let missing_zh = res.engine_label.contains("缺少中文包");
                                    let switched = silent_ocr_toast.get().switched_to_dual;
                                    silent_ocr_toast.update(|s| s.finish());
                                    let mut panel = OcrPanelState::from_result(
                                        w,
                                        h,
                                        res.engine_label,
                                        res.observations,
                                        res.barcodes,
                                        res.sensitive_matches,
                                    );
                                    if missing_zh {
                                        panel.install_guidance = Some(
                                            msnip_platform::detect_ocr_install_guidance(
                                                msnip_platform::OcrDependencyIssue::MissingChinesePack,
                                            ),
                                        );
                                    }
                                    let clip_text = panel.primary_clipboard_text();
                                    if !decision.opens_dual_pane && !switched {
                                        let escalate = should_escalate_to_dual(
                                            decision,
                                            &panel,
                                            &current_cfg.ocr_auto_open_policy,
                                        );
                                        if !clip_text.is_empty() {
                                            let clip = clip_text.clone();
                                            let _ = blocking(move || {
                                                msnip_platform::write_text_clipboard(&clip)
                                            })
                                            .await;
                                        }
                                        if escalate || (missing_zh && clip_text.is_empty()) {
                                            ocr_state.set(panel);
                                            overlay_open.set(false);
                                        } else {
                                            panel.open = false;
                                            ocr_state.set(panel);
                                            toast_msg.set(Some(SharedString::from(
                                                if clip_text.is_empty() {
                                                    "未识别到文字"
                                                } else if missing_zh {
                                                    "已复制文字 · 缺少中文语言包 chi_sim（可在设置中查看安装命令）"
                                                } else {
                                                    "已识别并复制文字"
                                                },
                                            )));
                                        }
                                    } else {
                                        ocr_state.set(panel);
                                        overlay_open.set(false);
                                    }
                                }
                                Err(err) => {
                                    silent_ocr_toast.update(|s| s.finish());
                                    let mut panel = OcrPanelState::from_result(
                                        w,
                                        h,
                                        "未检测到 Tesseract",
                                        Vec::new(),
                                        Vec::new(),
                                        Vec::new(),
                                    );
                                    panel.install_guidance = Some(
                                        msnip_platform::detect_ocr_install_guidance(
                                            msnip_platform::OcrDependencyIssue::MissingEngine,
                                        ),
                                    );
                                    ocr_state.set(panel);
                                    overlay_open.set(false);
                                    toast_msg.set(Some(SharedString::from(format!(
                                        "识字失败: {err}"
                                    ))));
                                }
                            }
                        });
                    },
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Sigma,
                    || "公式".into(),
                    move || {
                        let engine_kind = cfg.get().latex_engine_kind;
                        let wrap_format = cfg.get().latex_wrap_format;
                        spawn(async move {
                            let res = blocking(move || {
                                let crop = CaptureSessionStore::global().crop_selection_rgba()?;
                                let (w, h) = (crop.width, crop.height);
                                let res = CaptureSessionStore::global().invoke_latex_hook(crop)?;
                                Ok::<_, String>((res, w, h))
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("公式任务失败: {e}")));
                            match res {
                                Ok((res, w, h)) => {
                                    overlay_open.set(false);
                                    latex_state.set(LatexPanelState::from_result(
                                        &res.latex,
                                        engine_kind,
                                        res.engine_label,
                                        wrap_format,
                                        w,
                                        h,
                                    ));
                                }
                                Err(err) => {
                                    overlay_open.set(false);
                                    toast_msg.set(Some(SharedString::from(format!(
                                        "公式识别失败: {err}"
                                    ))));
                                }
                            }
                        });
                    },
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Shield,
                    || "打码".into(),
                    move || {
                        let style_pref = cfg.get().redaction_style;
                        spawn(async move {
                            let res = blocking(move || {
                                let crop = CaptureSessionStore::global().crop_selection_rgba()?;
                                CaptureSessionStore::global().invoke_redact_hook(crop)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("打码任务失败: {e}")));
                            match res {
                                Ok(matches) if !matches.is_empty() => {
                                    let count = matches.len();
                                    let next = CaptureSessionStore::global()
                                        .apply_sensitive_redactions(&matches, style_pref);
                                    sync(next);
                                    toast_msg.set(Some(SharedString::from(format!(
                                        "已打码 {count} 处敏感信息"
                                    ))));
                                }
                                Ok(_) => toast_msg
                                    .set(Some(SharedString::from("未发现敏感字段"))),
                                Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                    "打码失败: {err}"
                                )))),
                            }
                        });
                    },
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::QrCode,
                    || "扫码".into(),
                    move || {
                        spawn(async move {
                            let res = blocking(move || {
                                let crop = CaptureSessionStore::global().crop_selection_rgba()?;
                                let (w, h) = (crop.width, crop.height);
                                let items = CaptureSessionStore::global().invoke_barcode_hook(crop)?;
                                Ok::<_, String>((items, w, h))
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("扫码任务失败: {e}")));
                            match res {
                                Ok((items, w, h)) if !items.is_empty() => {
                                    overlay_open.set(false);
                                    let panel = OcrPanelState::from_result(
                                        w,
                                        h,
                                        "Barcode",
                                        Vec::new(),
                                        items,
                                        Vec::new(),
                                    );
                                    ocr_state.set(panel);
                                }
                                Ok(_) => toast_msg.set(Some(SharedString::from(
                                    "未识别到二维码或条码",
                                ))),
                                Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                    "扫码失败: {err}"
                                )))),
                            }
                        });
                    },
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Longshot,
                    || "长图".into(),
                    move || {
                        spawn(async move {
                            let res = blocking(move || {
                                CaptureSessionStore::global().invoke_longshot_hook()
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("长截图任务失败: {e}")));
                            match res {
                                Ok(msg) => {
                                    overlay_open.set(false);
                                    toast_msg.set(Some(SharedString::from(msg)));
                                }
                                Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                    "长截图失败: {err}"
                                )))),
                            }
                        });
                    },
                )))
                .child(bar_divider(theme))
                // 3) Terminal Output Group: Pin, Quick Save, Cancel, Primary Copy CTA
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(PILL_GAP as f32))
                        .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Pin,
                    || "贴图".into(),
                    move || {
                        spawn(async move {
                            let res = blocking(move || {
                                CaptureSessionStore::global().bake_and_pin()
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("贴图任务失败: {e}")));
                            overlay_open.set(false);
                            match res {
                                Ok((_, rev, msg)) => {
                                    pins_hidden.set(false);
                                    pin_rev.set(rev);
                                    history_rev.update(|v| *v = v.wrapping_add(1));
                                    toast_msg.set(Some(SharedString::from(msg)));
                                }
                                Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                    "贴图失败: {err}"
                                )))),
                            }
                        });
                    },
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Download,
                    || "保存".into(),
                    move || {
                        let cfg_snapshot = msnip_platform::ConfigStore::global().snapshot();
                        spawn(async move {
                            let res = blocking(move || {
                                CaptureSessionStore::global()
                                    .bake_and_quick_save(cfg_snapshot.export_image_format)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("保存任务失败: {e}")));
                            overlay_open.set(false);
                            history_rev.update(|v| *v = v.wrapping_add(1));
                            match res {
                                Ok(msg) => toast_msg.set(Some(SharedString::from(msg))),
                                Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                    "保存失败: {err}"
                                )))),
                            }
                        });
                    },
                ))
                .child(icon_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::X,
                    || "取消截图".into(),
                    move || overlay_open.set(false),
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Primary,
                    ButtonSize::Toolbar,
                    Icon::Check,
                    || "复制".into(),
                    move || {
                        spawn(async move {
                            let res = blocking(move || {
                                CaptureSessionStore::global().bake_and_copy(false)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("复制任务失败: {e}")));
                            overlay_open.set(false);
                            history_rev.update(|v| *v = v.wrapping_add(1));
                            match res {
                                Ok(msg) => toast_msg.set(Some(SharedString::from(msg))),
                                Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                    "复制失败: {err}"
                                )))),
                            }
                        });
                    },
                )
                .px(px(COPY_PAD_X as f32))))
        )
        // Secondary Style Subbar BELOW main bar when anchored below selection
        .child(when(
            move || {
                let s = ui_state.get();
                s.has_subbar() && !compute_toolbar_placement(&s).subbar_above
            },
            move || style_subbar(theme, ui_state),
        ))
        },
    )
}

fn style_subbar(theme: ThemeSignals, ui_state: Signal<ToolbarUiState>) -> impl IntoElement {
    let sync = move |next: ToolbarUiState| ui_state.set(next);
    let text_input_ref = element_ref();
    let last_focus_seq = stored(ui_state.get_untracked().text_focus_seq);
    effect(move || {
        let seq = ui_state.get().text_focus_seq;
        if seq != last_focus_seq.get() {
            last_focus_seq.replace(seq);
            nsh_core::element::desktop::current_window().focus();
            text_input_ref.focus();
            text_input_ref.select_all();
        }
    });

    geek_card(theme, 8.0)
        .h(px(34.0))
        .px_2()
        .flex_row()
        .items_center()
        .gap_1()
        .on_mouse_enter(move |_: &MouseEvent| {
            CaptureSessionStore::global().set_toolbar_hovered(true);
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            CaptureSessionStore::global().set_toolbar_hovered(false);
        })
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
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "矩形".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Rect),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Rect)))
                        },
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "椭圆".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Ellipse),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Ellipse)))
                        },
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "聚光灯".into(),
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
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "画笔".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Pen),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Pen)))
                        },
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "荧光笔".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Highlighter),
                        move || {
                            sync(
                                CaptureSessionStore::global()
                                    .select_tool(Some(ToolKind::Highlighter)),
                            )
                        },
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "直线".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Line),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Line)))
                        },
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
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "马赛克".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Mosaic),
                        move || {
                            sync(CaptureSessionStore::global().select_tool(Some(ToolKind::Mosaic)))
                        },
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "毛玻璃".into(),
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
            move || ui_state.get().is_text_subbar(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(toggle_label_button(
                        theme,
                        Some(Icon::Type),
                        ButtonSize::Toolbar,
                        || "胶囊底".into(),
                        move || ui_state.get().text_capsule,
                        move || sync(CaptureSessionStore::global().toggle_text_capsule()),
                    ))
                    .child(
                        input()
                            .element_ref(&text_input_ref)
                            .test_id("annot-text-input")
                            .w(px(176.0))
                            .h(px(24.0))
                            .px_2()
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(move || {
                                if ui_state.get().editing_text.is_some() {
                                    to_hsla(theme.geek().accent)
                                } else {
                                    to_hsla(theme.geek().border)
                                }
                            })
                            .bg(move || to_hsla(theme.geek().input_bg))
                            .text_color(move || to_hsla(theme.geek().ink_primary))
                            .text_size(px(11.5))
                            .placeholder(move || {
                                if ui_state.get().editing_text.is_some() {
                                    "编辑选中文字…".to_owned()
                                } else {
                                    "输入文字后点击画布".to_owned()
                                }
                            })
                            .select_text_on_focus(true)
                            .value(move || {
                                let s = ui_state.get();
                                s.editing_text.unwrap_or(s.pending_text)
                            })
                            .on_change(move |val: &str| {
                                let next = CaptureSessionStore::global().update_text_content(val);
                                sync(next);
                            }),
                    )
                    .child(bar_divider(theme))
                    // Font size stepper for Text (replaces stroke-width dots)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(2.0))
                            .child(icon_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::IconToolbar,
                                Icon::Minus,
                                || "减小字号".into(),
                                move || {
                                    let fs = ui_state.get().text_font_size - 2.0;
                                    sync(CaptureSessionStore::global().set_font_size(fs));
                                },
                            ))
                            .child(
                                text(move || {
                                    format!("{}pt", ui_state.get().text_font_size.round() as i32)
                                })
                                .w(px(34.0))
                                .text_center()
                                .text_size(px(11.5))
                                .text_color(move || to_hsla(theme.geek().ink_primary)),
                            )
                            .child(icon_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::IconToolbar,
                                Icon::Plus,
                                || "增大字号".into(),
                                move || {
                                    let fs = ui_state.get().text_font_size + 2.0;
                                    sync(CaptureSessionStore::global().set_font_size(fs));
                                },
                            ))
                            .child(bar_divider(theme)),
                    )
            },
        ))
        // Stroke / Strength presets + `-`/`+` (non-text tools)
        .child(when(
            move || !ui_state.get().is_text_subbar(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(icon_button(
                        theme,
                        ButtonVariant::Ghost,
                        ButtonSize::IconToolbar,
                        Icon::Minus,
                        || "减小线宽".into(),
                        move || {
                            let w = ui_state.get().line_width - 1.0;
                            sync(CaptureSessionStore::global().set_stroke(w));
                        },
                    ))
                    .child(stroke_dot(
                        theme,
                        ui_state,
                        AnnotationStyle::STROKE_PRESETS[0],
                        5.0,
                    ))
                    .child(stroke_dot(
                        theme,
                        ui_state,
                        AnnotationStyle::STROKE_PRESETS[1],
                        8.0,
                    ))
                    .child(stroke_dot(
                        theme,
                        ui_state,
                        AnnotationStyle::STROKE_PRESETS[2],
                        11.0,
                    ))
                    .child(icon_button(
                        theme,
                        ButtonVariant::Ghost,
                        ButtonSize::IconToolbar,
                        Icon::Plus,
                        || "增大线宽".into(),
                        move || {
                            let w = ui_state.get().line_width + 1.0;
                            sync(CaptureSessionStore::global().set_stroke(w));
                        },
                    ))
                    .child(
                        text(move || format!("{}px", ui_state.get().line_width.round() as i32))
                            .text_size(px(11.0))
                            .text_color(move || to_hsla(theme.geek().ink_muted)),
                    )
            },
        ))
        // 6 MSnip Preset Colors + Eyedropper (`I`) when tool uses color
        .child(when(
            move || {
                ui_state.get().is_text_subbar()
                    || !matches!(
                        ui_state.get().active_tool,
                        Some(
                            ToolKind::Mosaic
                                | ToolKind::GaussianBlur
                                | ToolKind::Eraser
                                | ToolKind::Spotlight
                        )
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
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "吸管".into(),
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
    let label = format!("线宽 {} px", stroke.round() as i32);
    choice_button(
        theme,
        ButtonSize::IconToolbar,
        move || label.clone(),
        active,
        move || {
            ui_state.set(CaptureSessionStore::global().set_stroke(stroke));
        },
    )
    .child(view().size(px(dia as f32)).rounded_full().bg(move || {
        if active() {
            to_hsla(theme.geek().accent)
        } else {
            to_hsla(theme.geek().ink_secondary)
        }
    }))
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
    let label = format!("颜色 {}", index + 1);
    choice_button(
        theme,
        ButtonSize::IconToolbar,
        move || label.clone(),
        selected,
        move || {
            ui_state.set(CaptureSessionStore::global().set_color_index(index));
        },
    )
    .child(
        view()
            .size(px(14.0))
            .rounded_full()
            .border_1()
            .border_color(move || to_hsla(theme.geek().swatch_border))
            .bg(to_hsla(c)),
    )
}

fn bar_divider(theme: ThemeSignals) -> impl IntoElement {
    view()
        .w(px(1.0))
        .h(px(16.0))
        .bg(move || to_hsla(theme.geek().divider))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_hides_without_selection_or_while_dragging_new() {
        let mut s = ToolbarUiState::default();
        assert!(!compute_toolbar_placement(&s).visible);

        s.selection_active = true;
        s.is_dragging_new = true;
        s.sel_x = 100;
        s.sel_y = 100;
        s.sel_w = 400;
        s.sel_h = 300;
        assert!(!compute_toolbar_placement(&s).visible);

        s.is_dragging_new = false;
        let p = compute_toolbar_placement(&s);
        assert!(p.visible);
        assert!(!p.subbar_above);
        assert!((p.top - 410.0).abs() < 1.0);
    }

    #[test]
    fn toolbar_flips_above_near_bottom_and_docks_inside_fullscreen() {
        let mut s = ToolbarUiState {
            selection_active: true,
            frame_w: 2560.0,
            frame_h: 1440.0,
            viewport_w: 1280.0,
            viewport_h: 720.0,
            // Selection near bottom of 2560x1440 frame -> logical y=600..700
            sel_x: 800,
            sel_y: 1200,
            sel_w: 1200,
            sel_h: 200,
            ..ToolbarUiState::default()
        };
        let p = compute_toolbar_placement(&s);
        assert!(p.visible);
        assert!(p.subbar_above);
        assert!(p.top < 600.0);

        // Fullscreen selection -> docks inside bottom
        s.sel_x = 0;
        s.sel_y = 0;
        s.sel_w = 2560;
        s.sel_h = 1440;
        let p_full = compute_toolbar_placement(&s);
        assert!(p_full.visible);
        assert!(p_full.subbar_above);
        assert!(p_full.top >= 10.0 && p_full.top <= 720.0 - 36.0);

        // Hit rects cover both main bar and active style subbar
        s.active_tool = Some(ToolKind::Rect);
        let (main_r, sub_r) = toolbar_hit_rects(&s);
        assert!(main_r.is_some() && sub_r.is_some());
    }
}
