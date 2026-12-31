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

use crate::capture_session::{CaptureSessionStore, ToolbarUiState, open_color_dialog};
use crate::commands_runner::{
    SaveDialogSignals, WindowShadowSignals, run_save_dialog, run_window_shadow_capture,
};
use crate::latex_panel::LatexPanelState;
use crate::ocr_panel::{
    OcrPanelState, SilentOcrToastState, decide_ocr_presentation, should_escalate_to_dual,
};
use crate::pin_edit::PinEditStore;
use crate::pin_pool::PinPoolStore;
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
    text_run_width(label, ButtonSize::Toolbar.font_size() as f64)
}

/// Upper-bound estimate of a single-line text run's advance in logical points.
/// Real desktop fonts advance CJK ideographs at ~1em and Latin/digits at ~0.55em
/// (matching NSH's own `estimate_line`); adding 2pt per run keeps the estimate
/// at or above real shaping advances so cards never outgrow their hit boxes on
/// the left. (Headless `ApproxTextEngine` advances 0.55em per char, so its cards
/// are narrower than this upper bound — placement tolerates that by anchoring on
/// the container's right edge.)
fn text_run_width(text: &str, font: f64) -> f64 {
    if text.is_empty() {
        return 0.0;
    }
    let advance: f64 = text
        .chars()
        .map(|c| {
            if c as u32 >= 0x2e80 {
                font
            } else {
                font * 0.55
            }
        })
        .sum();
    advance.ceil() + 2.0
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarMode {
    Capture,
    PinEdit,
}

/// Width of the primary toolbar row for the current labels and undo state.
/// Mirrors the nested group containers of `floating_dual_toolbar` exactly.
fn main_bar_width(state: &ToolbarUiState) -> f64 {
    main_bar_width_for(state, ToolbarMode::Capture)
}

fn main_bar_width_for(state: &ToolbarUiState, mode: ToolbarMode) -> f64 {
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
    if mode == ToolbarMode::PinEdit {
        items.push(label_button_width("打码"));
        items.push(1.0); // divider
        items.push(row_width(
            &[
                label_button_width("复制"),
                CONTROL_H,
                label_button_width("完成"),
            ],
            PILL_GAP,
        ));
        return row_width(&items, SECTION_GAP) + BAR_PAD_X * 2.0 + 2.0;
    }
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
    let intelligence: Vec<f64> = ["识字", "公式", "打码", "扫码"]
        .iter()
        .map(|s| label_button_width(s))
        .collect();
    items.push(row_width(&intelligence, PILL_GAP));
    items.push(1.0); // divider
    items.push(row_width(
        &[
            label_button_width("贴图"),
            CONTROL_H,
            label_button_width("保存"),
            CONTROL_H,
            CONTROL_H,
            copy_button_width(),
        ],
        PILL_GAP,
    ));
    row_width(&items, SECTION_GAP) + BAR_PAD_X * 2.0 + 2.0
}

fn text_pill_width(label: &str) -> f64 {
    2.0 + ButtonSize::Toolbar.padding_x() as f64 * 2.0 + label_text_width(label)
}

/// Width of the secondary style subbar for the active tool group.
/// Mirrors the group containers of `style_subbar` (8pt card insets + 4pt group gaps).
fn sub_bar_width(state: &ToolbarUiState) -> f64 {
    use msnip_core::ToolKind as T;
    let mut groups: Vec<f64> = Vec::new();
    match state.active_tool {
        Some(T::Rect | T::Ellipse | T::Spotlight) => {
            groups.push(row_width(
                &[
                    text_pill_width("矩形"),
                    text_pill_width("椭圆"),
                    text_pill_width("聚光灯"),
                    1.0,
                ],
                4.0,
            ));
        }
        Some(T::Pen | T::Highlighter | T::Line) => {
            groups.push(row_width(
                &[
                    text_pill_width("画笔"),
                    text_pill_width("荧光笔"),
                    text_pill_width("直线"),
                    1.0,
                ],
                4.0,
            ));
        }
        Some(T::Mosaic | T::GaussianBlur) => {
            groups.push(row_width(
                &[text_pill_width("马赛克"), text_pill_width("毛玻璃"), 1.0],
                4.0,
            ));
        }
        _ => {}
    }
    if state.is_text_subbar() {
        let font_stepper = row_width(&[CONTROL_H, 34.0, CONTROL_H, 1.0], 2.0);
        groups.push(row_width(
            &[label_button_width("胶囊底"), 176.0, 1.0, font_stepper],
            4.0,
        ));
    } else {
        let label_w = text_run_width(&format!("{}px", state.line_width.round() as i32), 11.0);
        groups.push(row_width(
            &[
                CONTROL_H, CONTROL_H, CONTROL_H, CONTROL_H, CONTROL_H, label_w,
            ],
            4.0,
        ));
    }
    if state.is_text_subbar()
        || !matches!(
            state.active_tool,
            Some(T::Mosaic | T::GaussianBlur | T::Eraser | T::Spotlight)
        )
    {
        groups.push(row_width(
            &[
                1.0,
                CONTROL_H,
                CONTROL_H,
                CONTROL_H,
                CONTROL_H,
                CONTROL_H,
                CONTROL_H,
                label_button_width("吸管") + 12.0,
            ],
            4.0,
        ));
    }
    row_width(&groups, 4.0) + 8.0 * 2.0 + 2.0
}

fn toolbar_container_width_for(state: &ToolbarUiState, mode: ToolbarMode) -> f64 {
    let main_w = main_bar_width_for(state, mode);
    if state.has_subbar() {
        main_w.max(sub_bar_width(state))
    } else {
        main_w
    }
}

/// Card container width and total card stack height (excluding outer margins)
/// for the inline pin annotation toolbar.
pub fn pin_toolbar_card_size(state: &ToolbarUiState) -> (f32, f32) {
    let w = toolbar_container_width_for(state, ToolbarMode::PinEdit) as f32;
    let h = 36.0 + if state.has_subbar() { 34.0 + 6.0 } else { 0.0 };
    (w, h as f32)
}

fn toolbar_base_visible(state: &ToolbarUiState) -> bool {
    state.selection_active && !state.is_dragging_new && state.sel_w >= 4 && state.sel_h >= 4
}

/// Index of the screen that owns the floating toolbar for the current selection:
/// the display with the largest intersection area with the selection (ties broken
/// by the screen containing the selection center).
fn target_screen_for_selection(state: &ToolbarUiState, screens: &[msnip_core::Rect]) -> usize {
    let sel = msnip_core::Rect::new(
        state.sel_x as f64,
        state.sel_y as f64,
        state.sel_w as f64,
        state.sel_h as f64,
    );
    let center = msnip_core::Point::new(sel.x + sel.width * 0.5, sel.y + sel.height * 0.5);
    let mut best_idx = 0;
    let mut best_area = -1.0_f64;
    let mut best_center_hit = false;
    for (i, sr) in screens.iter().enumerate() {
        let area = sr
            .intersection(sel)
            .map_or(0.0, |r| (r.width * r.height).max(0.0));
        let center_hit = sr.contains_point(center);
        let better = if (area - best_area).abs() > 1e-6 {
            area > best_area
        } else {
            center_hit && !best_center_hit
        };
        if better {
            best_idx = i;
            best_area = area;
            best_center_hit = center_hit;
        }
    }
    best_idx
}

/// Card rectangles and anchor offset in the local logical coordinates of the
/// target screen window (`sr` in virtual-desktop global logical coordinates).
struct LocalToolbarLayout {
    left: f64,
    top: f64,
    subbar_above: bool,
    main_rect: msnip_core::Rect,
    sub_rect: Option<msnip_core::Rect>,
}

fn layout_on_screen(state: &ToolbarUiState, sr: msnip_core::Rect) -> LocalToolbarLayout {
    let bw = sr.width.max(1.0);
    let bh = sr.height.max(1.0);
    // Selection and screen rects share virtual-desktop logical coordinates, so
    // converting into the overlay window's local space is a pure translation.
    let sel_t = state.sel_y as f64 - sr.y;
    let sel_r = (state.sel_x + state.sel_w) as f64 - sr.x;
    let sel_b = (state.sel_y + state.sel_h) as f64 - sr.y;

    let main_w = main_bar_width(state);
    let main_h: f64 = 36.0;
    let has_sub = state.has_subbar();
    let sub_w = if has_sub { sub_bar_width(state) } else { 0.0 };
    let sub_h: f64 = if has_sub { 34.0 } else { 0.0 };
    let card_gap: f64 = 6.0;
    let w_box = main_w.max(sub_w);
    let total_h = main_h + if has_sub { sub_h + card_gap } else { 0.0 };
    let gap = 10.0;
    let margin = 10.0;

    let max_left = (bw - w_box - margin).max(margin);
    let left = (sel_r - w_box).clamp(margin, max_left).round();

    let below_top = sel_b + gap;
    let above_top = sel_t - gap - total_h;
    let (top, subbar_above) = if below_top + total_h + margin <= bh {
        (below_top, false)
    } else if above_top >= margin {
        (above_top, true)
    } else {
        let inside_top =
            (sel_b - total_h - 12.0).clamp(margin, (bh - total_h - margin).max(margin));
        (inside_top, true)
    };
    let top = top.round();

    // Outer container has explicit width `w_box` (upper-bound estimate) and
    // `items_end()`, so both rendered cards are right-aligned to `left + w_box`.
    // `main_rect`/`sub_rect` are conservative upper-bound boxes sharing that exact
    // right edge: they always contain the rendered cards and stay inside `bounds`.
    let main_x = left + w_box - main_w;
    let (main_y, sub_y) = if has_sub {
        if subbar_above {
            (top + sub_h + card_gap, top)
        } else {
            (top, top + main_h + card_gap)
        }
    } else {
        (top, top)
    };
    let main_rect = msnip_core::Rect::new(main_x, main_y, main_w, main_h);
    let sub_rect = if has_sub {
        Some(msnip_core::Rect::new(
            left + w_box - sub_w,
            sub_y,
            sub_w,
            sub_h,
        ))
    } else {
        None
    };

    LocalToolbarLayout {
        left,
        top,
        subbar_above,
        main_rect,
        sub_rect,
    }
}

/// Computed logical placement of the floating dual toolbar in the target screen
/// window's local logical coordinates (`left`/`top` of the outer container).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarPlacement {
    pub visible: bool,
    pub left: f32,
    pub top: f32,
    pub subbar_above: bool,
}

/// Pure placement helper over an explicit list of screen rectangles (global
/// logical coordinates). Only the target screen gets `visible = true`, and its
/// `left`/`top` are local to that screen's overlay window.
pub fn compute_toolbar_placement_for_screens(
    state: &ToolbarUiState,
    screens: &[msnip_core::Rect],
    screen_index: usize,
) -> ToolbarPlacement {
    let visible = toolbar_base_visible(state);
    if screens.is_empty() {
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
        let l = layout_on_screen(state, msnip_core::Rect::new(0.0, 0.0, vw, vh));
        return ToolbarPlacement {
            visible: visible && screen_index == 0,
            left: l.left as f32,
            top: l.top as f32,
            subbar_above: l.subbar_above,
        };
    }
    let target = target_screen_for_selection(state, screens);
    let sr = screens
        .get(screen_index)
        .copied()
        .unwrap_or(screens[target]);
    let l = layout_on_screen(state, sr);
    ToolbarPlacement {
        visible: visible && screen_index == target,
        left: l.left as f32,
        top: l.top as f32,
        subbar_above: l.subbar_above,
    }
}

pub fn compute_toolbar_placement(state: &ToolbarUiState) -> ToolbarPlacement {
    compute_toolbar_placement_for_screens(state, &[], 0)
}

fn global_screen_rects() -> Vec<msnip_core::Rect> {
    CaptureSessionStore::global().read(|s| {
        (0..s.desktop.screens.len())
            .filter_map(|i| s.desktop.screen_rect(i))
            .collect()
    })
}

/// Toolbar placement in the local logical coordinates of overlay window
/// `screen_index`. Visible only on the target screen of the selection.
pub fn compute_toolbar_placement_for_screen(
    state: &ToolbarUiState,
    screen_index: usize,
) -> ToolbarPlacement {
    compute_toolbar_placement_for_screens(state, &global_screen_rects(), screen_index)
}

fn pad_rect(r: msnip_core::Rect, pad: f64) -> msnip_core::Rect {
    msnip_core::Rect::new(
        r.x - pad,
        r.y - pad,
        r.width + pad * 2.0,
        r.height + pad * 2.0,
    )
}

/// Hit-test rectangles `(main_bar, style_subbar)` with 4pt padding in
/// **virtual-desktop global logical coordinates**, matching what
/// `map_widget_to_logical` produces for canvas pointer events. Only the target
/// screen's toolbar rectangles are returned.
pub fn toolbar_hit_rects(
    state: &ToolbarUiState,
) -> (Option<msnip_core::Rect>, Option<msnip_core::Rect>) {
    if !toolbar_base_visible(state) {
        return (None, None);
    }
    let screens = global_screen_rects();
    let sr = if screens.is_empty() {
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
        msnip_core::Rect::new(0.0, 0.0, vw, vh)
    } else {
        let target = target_screen_for_selection(state, &screens);
        screens[target]
    };
    let l = layout_on_screen(state, sr);
    let (main_r, sub_r) = local_hit_rects(&l);
    let to_global =
        |r: msnip_core::Rect| msnip_core::Rect::new(sr.x + r.x, sr.y + r.y, r.width, r.height);
    (Some(to_global(main_r)), sub_r.map(to_global))
}

fn local_hit_rects(l: &LocalToolbarLayout) -> (msnip_core::Rect, Option<msnip_core::Rect>) {
    (
        pad_rect(l.main_rect, 4.0),
        l.sub_rect.map(|r| pad_rect(r, 4.0)),
    )
}

#[allow(clippy::too_many_arguments)]
/// Runs OCR on the current selection on a worker thread and presents the result.
/// Shared by the toolbar 识字 button and canvas shortcut `T` (`Shift+T` -> LaTeX).
/// Never closes the capture overlay on failure or when nothing was recognized.
pub(crate) fn run_ocr_flow(
    overlay_open: Signal<bool>,
    ocr_state: Signal<OcrPanelState>,
    silent_ocr_toast: Signal<SilentOcrToastState>,
    toast_msg: Signal<Option<SharedString>>,
) {
    let store = CaptureSessionStore::global();
    let current_cfg = msnip_platform::ConfigStore::global().snapshot();
    // Cheap metadata-only read on the UI thread for initial toast presentation;
    // the full-resolution render itself runs on a worker thread below.
    let pre = store.read(|s| {
        s.selection
            .filter(|sel| sel.width >= 2.0 && sel.height >= 2.0)
            .map(|sel| (sel, s.viewport_w.max(1.0), s.viewport_h.max(1.0)))
    });
    let Some((sel, vw, vh)) = pre else {
        toast_msg.set(Some(SharedString::from(
            "请先框选截图区域（至少 2×2 pt）后再执行此操作",
        )));
        return;
    };
    let initial_decision = decide_ocr_presentation(
        &current_cfg,
        msnip_core::Size::new(sel.width, sel.height),
        msnip_core::Size::new(vw, vh),
        sel.height > sel.width * 3.0 || sel.width > sel.height * 3.0,
        false,
    );
    if !initial_decision.opens_dual_pane {
        silent_ocr_toast.update(|s| s.begin());
    }
    // Spawn detached from the toolbar node so closing the overlay never cancels the task.
    Owner::detached().run(|| {
        spawn(async move {
            let worker_cfg = current_cfg.clone();
            let job = blocking(move || {
                let (source_img, crop) = store.selection_image_and_crop()?;
                let (w, h) = (crop.width, crop.height);
                let decision = decide_ocr_presentation(
                    &worker_cfg,
                    crop.image_size_pt(),
                    crop.screen_size_pt,
                    crop.is_long_image,
                    false,
                );
                store
                    .invoke_ocr_hook(crop)
                    .map(|res| (source_img, w, h, decision, res))
            })
            .await;
            let ocr_res = match job {
                Ok(inner) => inner,
                Err(e) => Err(format!("识字任务失败: {e}")),
            };
            match ocr_res {
                Ok((source_img, w, h, decision, res)) => {
                    let missing_zh = res.engine_label.contains("缺少中文包");
                    let switched = silent_ocr_toast.get_untracked().switched_to_dual;
                    silent_ocr_toast.update(|s| s.finish());
                    let mut panel = OcrPanelState::from_result(
                        w,
                        h,
                        res.engine_label,
                        res.observations,
                        res.barcodes,
                        res.sensitive_matches,
                    )
                    .with_source_crop(source_img);
                    if missing_zh {
                        panel.install_guidance = Some(
                            msnip_platform::detect_ocr_install_guidance(
                                msnip_platform::OcrDependencyIssue::MissingChinesePack,
                            ),
                        );
                    }
                    let clip_text = panel.primary_clipboard_text();
                    if decision.opens_dual_pane || switched {
                        ocr_state.set(panel);
                        overlay_open.set(false);
                    } else {
                        let escalate = should_escalate_to_dual(
                            decision,
                            &panel,
                            &current_cfg.ocr_auto_open_policy,
                        );
                        if !clip_text.is_empty() {
                            let clip = clip_text.clone();
                            let copied = blocking(move || msnip_platform::write_text_clipboard(&clip)).await;
                            match copied {
                                Ok(Ok(())) => {
                                    if escalate {
                                        ocr_state.set(panel);
                                        overlay_open.set(false);
                                    } else {
                                        panel.open = false;
                                        ocr_state.set(panel);
                                        toast_msg.set(Some(SharedString::from(if missing_zh {
                                            "已复制文字（缺少中文包 chi_sim，中文识别需安装语言包）"
                                        } else {
                                            "已识别并复制文字"
                                        })));
                                    }
                                }
                                _ => {
                                    toast_msg.set(Some(SharedString::from(
                                        "文字已识别但写入剪贴板失败 · 截图保留，可改看双栏重试",
                                    )));
                                }
                            }
                        } else {
                            // Empty result in silent mode: keep screenshot open so the user can retry.
                            toast_msg.set(Some(SharedString::from(if missing_zh {
                                "缺少中文语言包 chi_sim（可在 设置 → 识别与隐私 一键安装）"
                            } else {
                                "未识别到文字 · 截图保留，可调整选区后重试"
                            })));
                        }
                    }
                }
                Err(err) => {
                    silent_ocr_toast.update(|s| s.finish());
                    // Failure NEVER closes the capture overlay and NEVER opens a fake engine panel.
                    toast_msg.set(Some(SharedString::from(format!(
                        "识字失败：{err} · 截图已保留"
                    ))));
                }
            }
        });
    });
}

/// Runs offline formula recognition on the current selection. Never closes the
/// capture overlay on failure or empty recognition; uses truthful `OfflineBasic`
/// engine kind since the wired backend is local Tesseract + spatial layout.
pub(crate) fn run_latex_flow(
    overlay_open: Signal<bool>,
    latex_state: Signal<LatexPanelState>,
    toast_msg: Signal<Option<SharedString>>,
) {
    use msnip_core::ocr::LatexEngineKind;
    let store = CaptureSessionStore::global();
    let wrap_format = msnip_platform::ConfigStore::global()
        .snapshot()
        .latex_wrap_format;
    Owner::detached().run(|| {
        spawn(async move {
            let res = blocking(move || {
                let crop = store.crop_selection_rgba()?;
                let (w, h) = (crop.width, crop.height);
                store.invoke_latex_hook(crop).map(|res| (res, w, h))
            })
            .await
            .unwrap_or_else(|e| Err(format!("公式任务失败: {e}")));
            match res {
                Ok((res, _, _)) if res.latex.trim().is_empty() => {
                    toast_msg.set(Some(SharedString::from(
                        "未识别到公式内容 · 截图保留，可框选更清晰的公式区域重试",
                    )));
                }
                Ok((res, w, h)) => {
                    latex_state.set(LatexPanelState::from_result(
                        &res.latex,
                        LatexEngineKind::OfflineBasic,
                        res.engine_label,
                        wrap_format,
                        w,
                        h,
                    ));
                    overlay_open.set(false);
                }
                Err(err) => {
                    toast_msg.set(Some(SharedString::from(format!(
                        "公式识别失败：{err} · 截图保留可重试"
                    ))));
                }
            }
        });
    });
}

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
    dual_toolbar(
        theme,
        cfg,
        CaptureSessionStore::global(),
        ToolbarMode::Capture,
        ui_state,
        overlay_open,
        pin_rev,
        pins_hidden,
        history_rev,
        toast_msg,
        ocr_state,
        silent_ocr_toast,
        latex_state,
        screen_index,
    )
}

/// Screenshot-style dual toolbar mounted inline inside a pin window during
/// annotation editing. Uses `PinEditStore`'s session and commits/cancels edits.
pub fn pin_edit_toolbar(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    ui_state: Signal<ToolbarUiState>,
    pin_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let store = &crate::pin_edit::PinEditStore::global().session;
    dual_toolbar(
        theme,
        cfg,
        store,
        ToolbarMode::PinEdit,
        ui_state,
        signal(false),
        pin_rev,
        signal(false),
        signal(1u64),
        toast_msg,
        signal(OcrPanelState::default()),
        signal(SilentOcrToastState::default()),
        signal(LatexPanelState::default()),
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn dual_toolbar(
    theme: ThemeSignals,
    cfg: Signal<AppConfig>,
    store: &'static CaptureSessionStore,
    mode: ToolbarMode,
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
    let subbar_above = move || match mode {
        ToolbarMode::Capture => {
            compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).subbar_above
        }
        ToolbarMode::PinEdit => false,
    };

    when(
        move || match mode {
            ToolbarMode::Capture => {
                compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).visible
            }
            ToolbarMode::PinEdit => true,
        },
        move || {
            let box_view = view()
                .w(move || px(toolbar_container_width_for(&ui_state.get(), mode) as f32))
                .test_id("floating-toolbar-box")
                .flex_col()
                .items_end()
                .gap(px(6.0))
                .pointer_events(PointerEvents::BoxNone);
            let box_view = match mode {
                ToolbarMode::Capture => box_view
                    .absolute()
                    .left(move || {
                        px(
                            compute_toolbar_placement_for_screen(&ui_state.get(), screen_index)
                                .left,
                        )
                    })
                    .top(move || {
                        px(compute_toolbar_placement_for_screen(&ui_state.get(), screen_index).top)
                    }),
                ToolbarMode::PinEdit => box_view,
            };
            box_view
                // Secondary Style Subbar ABOVE main bar when anchored above/inside selection
                .child(when(
                    move || {
                        let s = ui_state.get();
                        s.has_subbar() && subbar_above()
                    },
                    move || style_subbar(theme, store, ui_state, mode),
                ))
                // Primary 36pt Floating Toolbar
                .child(
                    geek_card(theme, 8.5)
                        .test_id("floating-main-bar")
                        .h(px(36.0))
                        .px(px(BAR_PAD_X as f32))
                        .flex_row()
                        .items_center()
                        .gap(px(SECTION_GAP as f32))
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
                                move || sync(store.undo()),
                            ))
                            .child(icon_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::IconToolbar,
                                Icon::Redo,
                                || "重做".into(),
                                move || sync(store.redo()),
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
                        sync(store.select_tool(next));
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
                        sync(store.select_tool(next));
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
                        sync(store.select_tool(next));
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
                        sync(store.select_tool(next));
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
                        sync(store.select_tool(next));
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
                        sync(store.select_tool(next));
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
                        sync(store.select_tool(next));
                    },
                )))
                .child(bar_divider(theme))
                // 2) Inspection & Appearance & Capture Intelligence Groups (screenshot mode only)
                .child(when(
                    move || mode == ToolbarMode::Capture,
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(SECTION_GAP as f32))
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
                        let next = store.write(|s| {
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
                    move || sync(store.cycle_corner_radius()),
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
                    move || sync(store.cycle_watermark()),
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
                    move || sync(store.cycle_backdrop()),
                )))
                .child(bar_divider(theme))
                // 2.5) Wired Intelligence Actions: OCR, LaTeX, One-Click Redact, Multi-Code (Longshot hidden: unimplemented)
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
                    move || run_ocr_flow(overlay_open, ocr_state, silent_ocr_toast, toast_msg),
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Sigma,
                    || "公式".into(),
                    move || run_latex_flow(overlay_open, latex_state, toast_msg),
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
                                let crop = store.crop_selection_rgba()?;
                                let matches = store.invoke_redact_hook(crop)?;
                                if matches.is_empty() {
                                    return Ok(None);
                                }
                                let count = matches.len();
                                let next = store.apply_sensitive_redactions(&matches, style_pref);
                                Ok(Some((count, next)))
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("打码任务失败: {e}")));
                            match res {
                                Ok(Some((count, next))) => {
                                    sync(next);
                                    toast_msg.set(Some(SharedString::from(format!(
                                        "已打码 {count} 处敏感信息"
                                    ))));
                                }
                                Ok(None) => toast_msg
                                    .set(Some(SharedString::from("未发现敏感字段"))),
                                Err(err) => toast_msg.set(Some(SharedString::from(err))),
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
                                let crop = store.crop_selection_rgba()?;
                                let (w, h) = (crop.width, crop.height);
                                let items = store.invoke_barcode_hook(crop)?;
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
                                Err(err) => toast_msg.set(Some(SharedString::from(err))),
                            }
                        });
                    },
                ))
                )
                    },
                ))
                // PinEdit One-Click Sensitive Redaction
                .child(when(
                    move || mode == ToolbarMode::PinEdit,
                    move || {
                        icon_text_button(
                            theme,
                            ButtonVariant::Ghost,
                            ButtonSize::Toolbar,
                            Icon::Shield,
                            || "打码".into(),
                            move || {
                                let style_pref = cfg.get().redaction_style;
                                spawn(async move {
                                    let res = blocking(move || {
                                        let crop = store.crop_selection_rgba()?;
                                        let matches = store.invoke_redact_hook(crop)?;
                                        if matches.is_empty() {
                                            return Ok(None);
                                        }
                                        let count = matches.len();
                                        let next = store.apply_sensitive_redactions(&matches, style_pref);
                                        Ok(Some((count, next)))
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("打码任务失败: {e}")));
                                    match res {
                                        Ok(Some((count, next))) => {
                                            sync(next);
                                            toast_msg.set(Some(SharedString::from(format!(
                                                "已打码 {count} 处敏感信息"
                                            ))));
                                        }
                                        Ok(None) => toast_msg.set(Some(SharedString::from("未发现敏感字段"))),
                                        Err(err) => toast_msg.set(Some(SharedString::from(format!(
                                            "打码失败: {err}"
                                        )))),
                                    }
                                });
                            },
                        )
                    },
                ))
                .child(when(
                    move || mode == ToolbarMode::PinEdit,
                    move || bar_divider(theme),
                ))
                // 3) Terminal Output Group: Pin, Quick Save, Cancel, Primary Copy CTA
                .child(when(
                    move || mode == ToolbarMode::Capture,
                    move || {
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
                        Owner::detached().run(|| {
                            spawn(async move {
                                let res = blocking(move || store.bake_and_pin()).await;
                                match res {
                                    Ok(Ok((_, rev, msg))) => {
                                        overlay_open.set(false);
                                        pins_hidden.set(false);
                                        pin_rev.set(rev);
                                        history_rev.update(|v| *v = v.wrapping_add(1));
                                        toast_msg.set(Some(SharedString::from(msg)));
                                    }
                                    Ok(Err(err)) => toast_msg.set(Some(SharedString::from(format!(
                                        "贴图失败：{err} · 截图保留"
                                    )))),
                                    Err(e) => toast_msg.set(Some(SharedString::from(format!(
                                        "贴图任务失败: {e}"
                                    )))),
                                }
                            });
                        });
                    },
                ))
                .child(icon_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Square,
                    || "独立窗口透明阴影贴图 (F 贴出 / Shift+F 复制)".into(),
                    move || {
                        run_window_shadow_capture(
                            WindowShadowSignals {
                                overlay_open,
                                toast_msg,
                                pin_rev,
                                pins_hidden,
                                history_rev,
                            },
                            false,
                            None,
                        );
                    },
                ))
                .child(icon_text_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::Toolbar,
                    Icon::Download,
                    || "保存".into(),
                    move || {
                        // Save File Dialog (Ctrl+S). Ctrl+Shift+S / quick-save icon saves in place.
                        run_save_dialog(SaveDialogSignals {
                            overlay_open,
                            ui_state,
                            toast_msg,
                            history_rev,
                            cfg,
                        });
                    },
                ))
                .child(icon_button(
                    theme,
                    ButtonVariant::Ghost,
                    ButtonSize::IconToolbar,
                    Icon::Download,
                    || "原地快存 (Ctrl+Shift+S · 不退出编辑)".into(),
                    move || {
                        let fmt = msnip_platform::ConfigStore::global()
                            .snapshot()
                            .export_image_format;
                        Owner::detached().run(|| {
                            spawn(async move {
                                let res = blocking(move || store.bake_and_quick_save(fmt)).await;
                                match res {
                                    Ok(Ok(msg)) => {
                                        history_rev.update(|v| *v = v.wrapping_add(1));
                                        toast_msg.set(Some(SharedString::from(format!(
                                            "{msg} · 截图保留"
                                        ))));
                                    }
                                    Ok(Err(err)) => toast_msg.set(Some(SharedString::from(format!(
                                        "快存失败：{err} · 截图保留"
                                    )))),
                                    Err(e) => toast_msg.set(Some(SharedString::from(format!(
                                        "快存任务失败: {e}"
                                    )))),
                                }
                            });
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
                        Owner::detached().run(|| {
                            spawn(async move {
                                let res = blocking(move || store.bake_and_copy(false)).await;
                                match res {
                                    Ok(Ok(msg)) => {
                                        overlay_open.set(false);
                                        history_rev.update(|v| *v = v.wrapping_add(1));
                                        toast_msg.set(Some(SharedString::from(msg)));
                                    }
                                    Ok(Err(err)) => toast_msg.set(Some(SharedString::from(format!(
                                        "复制失败：{err} · 截图保留"
                                    )))),
                                    Err(e) => toast_msg.set(Some(SharedString::from(format!(
                                        "复制任务失败: {e}"
                                    )))),
                                }
                            });
                        });
                    },
                )
                .px(px(COPY_PAD_X as f32)))
                    },
                ))
                .child(when(
                    move || mode == ToolbarMode::PinEdit,
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(PILL_GAP as f32))
                            .child(icon_text_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::Toolbar,
                                Icon::Copy,
                                || "复制".into(),
                                move || {
                                    spawn(async move {
                                        let res = blocking(|| {
                                            PinEditStore::global().copy_annotated()
                                        })
                                        .await
                                        .unwrap_or_else(|e| Err(format!("复制任务失败: {e}")));
                                        match res {
                                            Ok(msg) => toast_msg.set(Some(SharedString::from(msg))),
                                            Err(err) => toast_msg.set(Some(SharedString::from(err))),
                                        }
                                    });
                                },
                            ))
                            .child(icon_button(
                                theme,
                                ButtonVariant::Ghost,
                                ButtonSize::IconToolbar,
                                Icon::X,
                                || "取消标注 (Esc)".into(),
                                move || {
                                    if PinEditStore::global().cancel() {
                                        pin_rev.set(PinPoolStore::global().bump());
                                        ui_state.set(PinEditStore::global().ui_snapshot());
                                    }
                                },
                            ))
                            .child(icon_text_button(
                                theme,
                                ButtonVariant::Primary,
                                ButtonSize::Toolbar,
                                Icon::Check,
                                || "完成".into(),
                                move || match PinEditStore::global().commit() {
                                    Ok((rev, msg)) => {
                                        ui_state.set(PinEditStore::global().ui_snapshot());
                                        pin_rev.set(rev);
                                        toast_msg.set(Some(SharedString::from(msg)));
                                    }
                                    Err(err) => {
                                        pin_rev.set(PinPoolStore::global().bump());
                                        toast_msg.set(Some(SharedString::from(err)));
                                    }
                                },
                            ))
                    },
                ))
                )
        // Secondary Style Subbar BELOW main bar when anchored below selection
        .child(when(
            move || {
                let s = ui_state.get();
                s.has_subbar() && !subbar_above()
            },
            move || style_subbar(theme, store, ui_state, mode),
        ))
        },
    )
}

fn style_subbar(
    theme: ThemeSignals,
    store: &'static CaptureSessionStore,
    ui_state: Signal<ToolbarUiState>,
    mode: ToolbarMode,
) -> impl IntoElement {
    let sync = move |next: ToolbarUiState| ui_state.set(next);
    let text_input_ref = element_ref();
    if mode == ToolbarMode::PinEdit {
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
    }

    geek_card(theme, 8.0)
        .test_id("floating-sub-bar")
        .h(px(34.0))
        .px_2()
        .flex_row()
        .items_center()
        .gap_1()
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
                        move || sync(store.select_tool(Some(ToolKind::Rect))),
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "椭圆".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Ellipse),
                        move || sync(store.select_tool(Some(ToolKind::Ellipse))),
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "聚光灯".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Spotlight),
                        move || sync(store.select_tool(Some(ToolKind::Spotlight))),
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
                        move || sync(store.select_tool(Some(ToolKind::Pen))),
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "荧光笔".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Highlighter),
                        move || sync(store.select_tool(Some(ToolKind::Highlighter))),
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "直线".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::Line),
                        move || sync(store.select_tool(Some(ToolKind::Line))),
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
                        move || sync(store.select_tool(Some(ToolKind::Mosaic))),
                    ))
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "毛玻璃".into(),
                        move || ui_state.get().active_tool == Some(ToolKind::GaussianBlur),
                        move || sync(store.select_tool(Some(ToolKind::GaussianBlur))),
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
                        move || sync(store.toggle_text_capsule()),
                    ))
                    // Capture mode edits text IN PLACE on canvas (IME follows caret,
                    // no toolbar input stealing focus/ESC/Shift). PinEdit keeps its
                    // subbar composer until inline pin edit is migrated.
                    .child(when(
                        move || mode == ToolbarMode::PinEdit,
                        move || {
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
                                    let next = store.update_text_content(val);
                                    sync(next);
                                })
                        },
                    ))
                    .child(when(
                        move || mode == ToolbarMode::Capture,
                        move || {
                            text(|| "点画布输入 · Enter/右键完成".to_owned())
                                .text_size(px(10.5))
                                .text_color(move || to_hsla(theme.geek().ink_muted))
                                .px_1()
                        },
                    ))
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
                                    sync(store.set_font_size(fs));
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
                                    sync(store.set_font_size(fs));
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
                            sync(store.set_stroke(w));
                        },
                    ))
                    .child(stroke_dot(
                        theme,
                        store,
                        ui_state,
                        AnnotationStyle::STROKE_PRESETS[0],
                        5.0,
                    ))
                    .child(stroke_dot(
                        theme,
                        store,
                        ui_state,
                        AnnotationStyle::STROKE_PRESETS[1],
                        8.0,
                    ))
                    .child(stroke_dot(
                        theme,
                        store,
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
                            sync(store.set_stroke(w));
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
                    .child(color_dot(theme, store, ui_state, 0))
                    .child(color_dot(theme, store, ui_state, 1))
                    .child(color_dot(theme, store, ui_state, 2))
                    .child(color_dot(theme, store, ui_state, 3))
                    .child(color_dot(theme, store, ui_state, 4))
                    .child(color_dot(theme, store, ui_state, 5))
                    // Bigger custom color swatch -> native Color + Alpha dialog (Snipaste).
                    .child(
                        choice_button(
                            theme,
                            ButtonSize::IconToolbar,
                            move || {
                                let a = (ui_state.get().color_alpha as f64 / 2.55).round() as i32;
                                format!("自定义颜色与 Alpha 透明度对话框（当前 Alpha {a}%）")
                            },
                            move || ui_state.get().custom_color.is_some(),
                            move || {
                                let cur = store.read(|s| s.effective_color());
                                open_color_dialog(Some(cur));
                            },
                        )
                        .child(
                            view()
                                .size(px(16.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(move || to_hsla(theme.geek().swatch_border))
                                .bg(move || {
                                    let s = ui_state.get();
                                    to_hsla(s.custom_color.unwrap_or(
                                        ANNOTATION_PRESET_COLORS[s.color_index.min(5)],
                                    ))
                                }),
                        ),
                    )
                    .child(toggle_label_button(
                        theme,
                        None,
                        ButtonSize::Toolbar,
                        || "吸管".into(),
                        move || ui_state.get().eyedropper_active,
                        move || {
                            let next = store.write(|s| {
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
    store: &'static CaptureSessionStore,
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
            ui_state.set(store.set_stroke(stroke));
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
    store: &'static CaptureSessionStore,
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
            ui_state.set(store.set_color_index(index));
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
    use msnip_core::Rect;
    use std::sync::Mutex;
    use std::time::Duration;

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
            viewport_w: 2560.0,
            viewport_h: 1440.0,
            sel_x: 800,
            sel_y: 1200,
            sel_w: 1200,
            sel_h: 200,
            ..ToolbarUiState::default()
        };
        let p = compute_toolbar_placement(&s);
        assert!(p.visible);
        assert!(p.subbar_above);
        assert!(p.top < 1200.0);
        assert!(p.top >= 10.0);

        // Fullscreen selection -> docks inside bottom, all cards stay inside margins.
        s.sel_x = 0;
        s.sel_y = 0;
        s.sel_w = 2560;
        s.sel_h = 1440;
        s.active_tool = Some(ToolKind::Rect);
        let sr = Rect::new(0.0, 0.0, 2560.0, 1440.0);
        let l = layout_on_screen(&s, sr);
        assert!(compute_toolbar_placement(&s).visible);
        assert!(compute_toolbar_placement(&s).subbar_above);
        assert!(l.sub_rect.is_some());
        for r in [Some(l.main_rect), l.sub_rect].into_iter().flatten() {
            assert!(
                r.x >= 9.0 && r.y >= 9.0,
                "rect out of top-left margin: {r:?}"
            );
            assert!(
                r.x + r.width <= sr.width - 9.0 && r.y + r.height <= sr.height - 9.0,
                "rect out of bottom-right margin: {r:?}"
            );
        }

        let (main_r, sub_r) = toolbar_hit_rects(&s);
        assert!(main_r.is_some() && sub_r.is_some());
    }

    fn assert_only_target_visible_and_clamped(
        state: &ToolbarUiState,
        screens: &[Rect],
        expected_target: usize,
    ) -> LocalToolbarLayout {
        for (idx, _sr) in screens.iter().enumerate() {
            let p = compute_toolbar_placement_for_screens(state, screens, idx);
            assert_eq!(
                p.visible,
                idx == expected_target,
                "unexpected visibility on screen {idx}: {p:?}"
            );
        }
        let sr = screens[expected_target];
        let l = layout_on_screen(state, sr);
        assert!((l.main_rect.width - main_bar_width(state)).abs() < 1e-6);
        for r in [Some(l.main_rect), l.sub_rect].into_iter().flatten() {
            assert!(r.x >= 9.0, "left margin violated: {r:?} in {sr:?}");
            assert!(r.y >= 9.0, "top margin violated: {r:?} in {sr:?}");
            if sr.width >= r.width + 20.0 {
                assert!(
                    r.x + r.width <= sr.width - 9.0,
                    "right edge exceeds screen: {r:?} in {sr:?}"
                );
            }
            if sr.height >= r.height + 20.0 {
                assert!(
                    r.y + r.height <= sr.height - 9.0,
                    "bottom edge exceeds screen: {r:?} in {sr:?}"
                );
            }
        }
        // Hit rects (pad 4) must fully cover each card rect and stay on target screen.
        let (hit_main, hit_sub) = local_hit_rects(&l);
        for (card, hit) in [(l.main_rect, hit_main)]
            .into_iter()
            .chain(l.sub_rect.zip(hit_sub))
        {
            assert!(hit.x <= card.x && hit.y <= card.y);
            assert!(hit.x + hit.width >= card.x + card.width);
            assert!(hit.y + hit.height >= card.y + card.height);
            assert!(hit.x >= 0.0 && hit.y >= 0.0);
            assert!(hit.x + hit.width <= sr.width && hit.y + hit.height <= sr.height);
        }
        l
    }

    #[test]
    fn dual_screen_placements_stay_inside_target_screen() {
        // Vertical stacked screens: 0..1080 and 1080..2160 (screen 1 has non-zero global y).
        let v_screens = [
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(0.0, 1080.0, 1920.0, 1080.0),
        ];
        let mut s = ToolbarUiState {
            selection_active: true,
            sel_x: 0,
            sel_y: 1080,
            sel_w: 1920,
            sel_h: 1080,
            frame_w: 1920.0,
            frame_h: 2160.0,
            viewport_w: 1920.0,
            viewport_h: 2160.0,
            ..ToolbarUiState::default()
        };
        // Lower monitor fullscreen: toolbar stays on monitor 1 (not top monitor's bottom).
        let l = assert_only_target_visible_and_clamped(&s, &v_screens, 1);
        assert!(l.top >= 10.0 && l.top + l.main_rect.height <= 1080.0 - 9.0);

        s.active_tool = Some(ToolKind::Rect);
        let l = assert_only_target_visible_and_clamped(&s, &v_screens, 1);
        assert!(l.subbar_above);
        assert!(l.top + l.main_rect.height - l.main_rect.y <= 1080.0 - 10.0 + 1.0);

        // Upper monitor fullscreen -> only screen 0 visible.
        s.sel_y = 0;
        let l = assert_only_target_visible_and_clamped(&s, &v_screens, 0);
        assert!(l.top + 76.0 <= 1080.0);

        // Non-zero sr.x / sr.y on an offset monitor (e.g. 1920..4480, 1080..2520).
        let offset_screens = [
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(1920.0, 1080.0, 2560.0, 1440.0),
        ];
        s.sel_x = 1920;
        s.sel_y = 1080;
        s.sel_w = 2560;
        s.sel_h = 1440;
        let l = assert_only_target_visible_and_clamped(&s, &offset_screens, 1);
        assert!(l.left >= 10.0);

        // Horizontal dual screens with seam at x = 1920.
        let h_screens = [
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(1920.0, 0.0, 1920.0, 1080.0),
        ];
        // Cross-seam selection mostly on right monitor -> target = 1, clamped to screen 1's width.
        s.sel_x = 1500;
        s.sel_y = 100;
        s.sel_w = 900;
        s.sel_h = 200;
        let l = assert_only_target_visible_and_clamped(&s, &h_screens, 1);
        assert!(l.main_rect.x + l.main_rect.width <= 1920.0 - 9.0);
        assert!(l.left + main_bar_width(&s) <= 1920.0 - 9.0 + 1.0);

        // Equal intersection tie (400px each side) -> selection center at x=1920 belongs to screen 1.
        s.sel_x = 1520;
        s.sel_w = 800;
        assert_eq!(target_screen_for_selection(&s, &h_screens), 1);
        assert_only_target_visible_and_clamped(&s, &h_screens, 1);

        // Selection mostly on left monitor but extending past its right edge -> clamped to left screen.
        s.sel_x = 1200;
        s.sel_w = 900;
        let l = assert_only_target_visible_and_clamped(&s, &h_screens, 0);
        assert!(l.main_rect.x + l.main_rect.width <= 1920.0 - 9.0);

        // Selection touching bottom of screen with subbar -> flips above selection.
        s.sel_x = 100;
        s.sel_y = 880;
        s.sel_w = 800;
        s.sel_h = 190;
        let p = compute_toolbar_placement_for_screens(&s, &h_screens, 0);
        assert!(p.visible && p.subbar_above);
        assert_only_target_visible_and_clamped(&s, &h_screens, 0);

        // Narrow monitor narrower than toolbar -> degenerates to left margin, still visible.
        let narrow = [Rect::new(0.0, 0.0, 500.0, 1080.0)];
        s.sel_x = 10;
        s.sel_y = 100;
        s.sel_w = 400;
        s.sel_h = 300;
        let p = compute_toolbar_placement_for_screens(&s, &narrow, 0);
        assert!(p.visible);
        assert!((p.left - 10.0).abs() < 0.5);
    }

    #[derive(Debug, Clone, PartialEq, Props)]
    struct HeadlessToolbarProbeProps {}

    static HEADLESS_TARGET: Mutex<Option<(u64, ToolbarUiState)>> = Mutex::new(None);

    #[component]
    fn HeadlessToolbarProbe(_props: HeadlessToolbarProbeProps) -> impl IntoElement {
        let cfg = signal(AppConfig::default());
        let theme = ThemeSignals::new(cfg);
        let initial = CaptureSessionStore::global().ui_snapshot();
        let ui_state = signal(initial);
        let overlay_open = signal(true);
        let pin_rev = signal(1u64);
        let pins_hidden = signal(false);
        let history_rev = signal(1u64);
        let toast_msg = signal(Option::<SharedString>::None);
        let ocr_state = signal(OcrPanelState::default());
        let silent_ocr_toast = signal(SilentOcrToastState::default());
        let latex_state = signal(LatexPanelState::default());

        spawn(async move {
            let mut last_seq = 0u64;
            loop {
                if let Some((seq, next)) = HEADLESS_TARGET.lock().unwrap().clone()
                    && seq != last_seq
                {
                    last_seq = seq;
                    ui_state.set(next);
                }
                timer(Duration::from_millis(5)).await;
            }
        });

        let root = view()
            .relative()
            .w(px(1920.0))
            .h(px(1080.0))
            .child(text("probe"));
        let root = root.child(floating_dual_toolbar(
            theme,
            cfg,
            ui_state,
            overlay_open,
            pin_rev,
            pins_hidden,
            history_rev,
            toast_msg,
            ocr_state,
            silent_ocr_toast,
            latex_state,
            0,
        ));
        root.child(floating_dual_toolbar(
            theme,
            cfg,
            ui_state,
            overlay_open,
            pin_rev,
            pins_hidden,
            history_rev,
            toast_msg,
            ocr_state,
            silent_ocr_toast,
            latex_state,
            1,
        ))
    }

    fn two_screen_desktop(horizontal: bool) -> msnip_platform::DesktopCapture {
        use msnip_platform::{DesktopCapture, ScreenCapture, ScreenGeometry};
        let (w, h, x1, y1) = if horizontal {
            (1920.0, 1080.0, 1920.0, 0.0)
        } else {
            (1920.0, 1080.0, 0.0, 1080.0)
        };
        let make_screen = |name: &str, lx: f64, ly: f64| ScreenCapture {
            geometry: ScreenGeometry {
                name: name.into(),
                logical_x: lx,
                logical_y: ly,
                logical_width: w,
                logical_height: h,
                scale_factor: 1.0,
            },
            frame: msnip_platform::CapturedFrame {
                width: w as usize,
                height: h as usize,
                scale_factor: 1.0,
                rgba: std::sync::Arc::from(vec![0u8; (w as usize) * (h as usize) * 4]),
                source_label: name.into(),
            },
        };
        DesktopCapture::from_screen_captures(vec![
            make_screen("S0", 0.0, 0.0),
            make_screen("S1", x1, y1),
        ])
    }

    #[test]
    fn headless_toolbar_renders_on_target_screen_inside_bounds_and_hits_match() -> Result<(), String>
    {
        use msnip_core::{BackdropStyle, WatermarkStyle};
        use nsh_engine::EngineConfig;
        use nsh_testing::Headless;

        #[derive(Clone)]
        struct Case {
            horiz: bool,
            sel: Rect,
            tool: Option<ToolKind>,
            corner: f64,
            wm: WatermarkStyle,
            bd: BackdropStyle,
            line_w: f64,
        }
        fn case(horiz: bool, sel: Rect, tool: Option<ToolKind>) -> Case {
            Case {
                horiz,
                sel,
                tool,
                corner: 0.0,
                wm: WatermarkStyle::None,
                bd: BackdropStyle::None,
                line_w: 3.0,
            }
        }

        let left_sel = Rect::new(20.0, 200.0, 500.0, 300.0); // sel_r = 520 -> triggers left clamp
        let scenarios: Vec<Case> = vec![
            // Fullscreen lower monitor (0,1080..2160): must render on target window only, inside bottom.
            case(
                false,
                Rect::new(0.0, 1080.0, 1920.0, 1080.0),
                Some(ToolKind::Rect),
            ),
            case(false, Rect::new(0.0, 1080.0, 1920.0, 1080.0), None),
            // Fullscreen upper monitor.
            case(
                false,
                Rect::new(0.0, 0.0, 1920.0, 1080.0),
                Some(ToolKind::Rect),
            ),
            // Bottom of lower monitor with no space below -> flip above.
            case(
                false,
                Rect::new(900.0, 2000.0, 1000.0, 70.0),
                Some(ToolKind::Text),
            ),
            // Horizontal seam cross selection mostly on right monitor (sr.x = 1920).
            case(
                true,
                Rect::new(1500.0, 100.0, 900.0, 200.0),
                Some(ToolKind::Rect),
            ),
            // Horizontal seam cross selection mostly on left monitor -> clamped inside screen 0.
            case(
                true,
                Rect::new(1200.0, 100.0, 900.0, 200.0),
                Some(ToolKind::Rect),
            ),
            // Tool variants (subbar widths).
            case(false, Rect::new(500.0, 300.0, 900.0, 400.0), None),
            case(
                false,
                Rect::new(500.0, 300.0, 900.0, 400.0),
                Some(ToolKind::Pen),
            ),
            case(
                false,
                Rect::new(500.0, 300.0, 900.0, 400.0),
                Some(ToolKind::Mosaic),
            ),
            case(
                false,
                Rect::new(500.0, 300.0, 900.0, 400.0),
                Some(ToolKind::Text),
            ),
            case(
                false,
                Rect::new(500.0, 300.0, 900.0, 400.0),
                Some(ToolKind::Eraser),
            ),
            case(
                false,
                Rect::new(500.0, 300.0, 900.0, 400.0),
                Some(ToolKind::Spotlight),
            ),
            case(
                false,
                Rect::new(500.0, 300.0, 900.0, 400.0),
                Some(ToolKind::Arrow),
            ),
            // Dynamic labels under left-clamp and mid-screen conditions.
            Case {
                corner: 12.0,
                ..case(false, left_sel, Some(ToolKind::Rect))
            },
            Case {
                corner: 120.0,
                ..case(false, left_sel, None)
            },
            Case {
                wm: WatermarkStyle::Corner,
                ..case(false, left_sel, Some(ToolKind::Pen))
            },
            Case {
                wm: WatermarkStyle::Tiled,
                ..case(false, Rect::new(500.0, 300.0, 900.0, 400.0), None)
            },
            Case {
                bd: BackdropStyle::OceanAurora,
                ..case(false, left_sel, Some(ToolKind::Rect))
            },
            Case {
                bd: BackdropStyle::CleanStudio,
                ..case(
                    false,
                    Rect::new(500.0, 300.0, 900.0, 400.0),
                    Some(ToolKind::Text),
                )
            },
            Case {
                line_w: 1.0,
                ..case(false, left_sel, Some(ToolKind::Rect))
            },
            Case {
                line_w: 12.0,
                ..case(
                    false,
                    Rect::new(500.0, 300.0, 900.0, 400.0),
                    Some(ToolKind::Rect),
                )
            },
            Case {
                line_w: 128.0,
                ..case(
                    false,
                    Rect::new(500.0, 300.0, 900.0, 400.0),
                    Some(ToolKind::Rect),
                )
            },
        ];

        let apply_case = |store: &CaptureSessionStore, c: &Case| {
            store.write(|s| {
                s.selection = Some(c.sel);
                s.active_tool = c.tool;
                s.corner_radius_pt = c.corner;
                s.watermark_style = c.wm;
                s.backdrop_style = c.bd;
                s.style.line_width = c.line_w;
            });
        };

        let store = CaptureSessionStore::global();
        let mut current_horizontal = scenarios[0].horiz;
        store.reset_with_desktop(two_screen_desktop(current_horizontal), None);
        apply_case(store, &scenarios[0]);
        *HEADLESS_TARGET.lock().unwrap() = Some((0, store.ui_snapshot()));

        let mut config = EngineConfig::new(nsh_testing::windowed_root::<HeadlessToolbarProbe>());
        config.viewport = nsh_core::geometry::size(px(1920.0), px(1080.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("probe")?;

        for (case_idx, c) in scenarios.iter().enumerate() {
            if c.horiz != current_horizontal {
                store.reset_with_desktop(two_screen_desktop(c.horiz), None);
                current_horizontal = c.horiz;
            }
            apply_case(store, c);
            let snap = store.ui_snapshot();
            let seq = (case_idx as u64) + 1;
            *HEADLESS_TARGET.lock().unwrap() = Some((seq, snap.clone()));

            let screens: Vec<Rect> = store.read(|s| {
                (0..s.desktop.screens.len())
                    .filter_map(|i| s.desktop.screen_rect(i))
                    .collect()
            });
            let target_idx = target_screen_for_selection(&snap, &screens);
            let sr = screens[target_idx];
            let expected_layout = layout_on_screen(&snap, sr);
            let expect_cards = 1 + usize::from(snap.has_subbar());

            app.wait_until(
                &format!("toolbar cards updated for scenario {case_idx}"),
                Duration::from_secs(3),
                |screen| {
                    let has_sub = screen
                        .layout_nodes()
                        .into_iter()
                        .any(|n| n.test_id.as_deref() == Some("floating-sub-bar"));
                    let has_main = screen
                        .layout_nodes()
                        .into_iter()
                        .any(|n| n.test_id.as_deref() == Some("floating-main-bar"));
                    has_main && (has_sub == (expect_cards == 2))
                },
            )?;
            // Let the 5ms poll apply the new snapshot and the non-target `when` unmount settle.
            app.wait(Duration::from_millis(80))?;

            let mut cards: Vec<(f32, f32, f32, f32)> = Vec::new();
            for n in app.screen().layout_nodes() {
                let w = n.bounds.size.width.0;
                let h = n.bounds.size.height.0;
                let is_card = matches!(
                    n.test_id.as_deref(),
                    Some("floating-main-bar" | "floating-sub-bar")
                );
                if is_card {
                    let c = (
                        (n.bounds.origin.x.0 * 2.0).round() / 2.0,
                        (n.bounds.origin.y.0 * 2.0).round() / 2.0,
                        (w * 2.0).round() / 2.0,
                        (h * 2.0).round() / 2.0,
                    );
                    if !cards.iter().any(|e| {
                        (e.0 - c.0).abs() < 1.0
                            && (e.1 - c.1).abs() < 1.0
                            && (e.2 - c.2).abs() < 1.0
                            && (e.3 - c.3).abs() < 1.0
                    }) {
                        cards.push(c);
                    }
                }
            }
            cards.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
            assert_eq!(
                cards.len(),
                expect_cards,
                "scenario {case_idx} (target screen {target_idx}): unexpected card set {cards:?}"
            );

            let main_card = cards
                .iter()
                .find(|c| (c.3 - 36.0).abs() < 0.6)
                .copied()
                .expect("main card present");
            let sub_card = cards.iter().find(|c| (c.3 - 34.0).abs() < 0.6).copied();

            // Upper-bound contract: width estimates never under-size rendered cards.
            assert!(
                main_bar_width(&snap) >= main_card.2 as f64 - 0.5,
                "scenario {case_idx}: main width estimate {} < rendered {}",
                main_bar_width(&snap),
                main_card.2
            );
            if let Some(sc) = sub_card {
                assert!(
                    sub_bar_width(&snap) >= sc.2 as f64 - 0.5,
                    "scenario {case_idx}: sub width estimate {} < rendered {}",
                    sub_bar_width(&snap),
                    sc.2
                );
            }

            // Rendered cards stay inside window margins and right-align to the exact
            // estimated box's right edge (`left + w_box`).
            for (x, y, w, h) in &cards {
                assert!(
                    *x >= 9.0 && *y >= 9.0,
                    "card outside top-left margin: {cards:?}"
                );
                assert!(
                    *x + *w <= sr.width as f32 - 9.0,
                    "card exceeds target window right edge: card=({x}, {y}, {w}, {h}) window_w={}",
                    sr.width
                );
                assert!(
                    *y + *h <= sr.height as f32 - 9.0,
                    "card exceeds target window bottom edge: {cards:?} window_h={}",
                    sr.height
                );
            }
            let main_right = expected_layout.main_rect.x + expected_layout.main_rect.width;
            assert!(
                ((main_card.0 + main_card.2) as f64 - main_right).abs() < 1.5
                    && (main_card.1 as f64 - expected_layout.main_rect.y).abs() < 1.5,
                "scenario {case_idx}: rendered main card {main_card:?} misaligned with {:?}",
                expected_layout.main_rect
            );
            if let (Some(sc), Some(sr_est)) = (sub_card, expected_layout.sub_rect) {
                assert!(
                    ((sc.0 + sc.2) as f64 - (sr_est.x + sr_est.width)).abs() < 1.5
                        && (sc.1 as f64 - sr_est.y).abs() < 1.5,
                    "scenario {case_idx}: rendered sub card {sc:?} misaligned with {sr_est:?}"
                );
            }
            for i in 0..screens.len() {
                let p = compute_toolbar_placement_for_screen(&snap, i);
                assert_eq!(p.visible, i == target_idx);
            }

            // Hit rects fully contain each rendered card (not symmetric equality).
            let (hit_main, hit_sub) = toolbar_hit_rects(&snap);
            let hit_main = hit_main.expect("visible main hit rect");
            let contains_global_card = |hr: Rect, x: f32, y: f32, w: f32, h: f32| {
                let gx = sr.x + x as f64;
                let gy = sr.y + y as f64;
                hr.x <= gx + 0.5
                    && hr.y <= gy + 0.5
                    && hr.x + hr.width >= gx + w as f64 - 0.5
                    && hr.y + hr.height >= gy + h as f64 - 0.5
            };
            assert!(
                contains_global_card(hit_main, main_card.0, main_card.1, main_card.2, main_card.3),
                "scenario {case_idx}: main hit rect {hit_main:?} misses card {main_card:?}"
            );
            if let Some(sc) = sub_card {
                let hit_sub = hit_sub.expect("visible sub hit rect");
                assert!(
                    contains_global_card(hit_sub, sc.0, sc.1, sc.2, sc.3),
                    "scenario {case_idx}: sub hit rect {hit_sub:?} misses card {sc:?}"
                );
            }

            // Global hit testing via store.is_toolbar_hit (now purely rectangle-based)
            // covers every rendered card including left/right extremes on the target
            // screen, never leaks to sibling monitors, and misses clear canvas points.
            for (x, y, w, h) in &cards {
                for (fx, fy) in [
                    (0.5, 0.5),
                    (0.01, 0.5),
                    (0.99, 0.5),
                    (0.5, 0.15),
                    (0.5, 0.85),
                ] {
                    let gx = sr.x + *x as f64 + *w as f64 * fx;
                    let gy = sr.y + *y as f64 + *h as f64 * fy;
                    assert!(
                        store.is_toolbar_hit(gx, gy),
                        "scenario {case_idx}: expected hit at global ({gx}, {gy}) inside card ({x}, {y}, {w}, {h}) on sr {sr:?}"
                    );
                }
            }
            assert!(
                !store.is_toolbar_hit(sr.x + 2.0, sr.y + sr.height - 2.0),
                "scenario {case_idx}: hit rect extended into screen corner outside margins"
            );
            for (i, other_sr) in screens.iter().enumerate() {
                if i != target_idx {
                    let (x, y, w, h) = cards[0];
                    let gx = other_sr.x + x as f64 + w as f64 * 0.5;
                    let gy = other_sr.y + y as f64 + h as f64 * 0.5;
                    assert!(
                        !store.is_toolbar_hit(gx, gy),
                        "scenario {case_idx}: toolbar hit leaked onto non-target screen {i}"
                    );
                }
            }
        }
        Ok(())
    }
}
