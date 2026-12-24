//! Dual-layer Porcelain / Frosted / Liquid Glass floating capture toolbar:
//! - Main bar (34pt): progressive left-expanding Undo/Redo, 7 core annotation
//!   tool groups, appearance/inspection pills (caliper, corner radius, watermark,
//!   backdrop), quick-save, cancel, and primary Cobalt Copy CTA.
//! - Secondary style subbar (32pt): sub-variant switcher, stroke/strength presets
//!   + fine `-`/`+`, 6 MSnip preset colors + custom color + Eyedropper (`I`),
//!     and inline text composer for `ToolKind::Text`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use msnip_core::{
    ANNOTATION_PRESET_COLORS, AnnotationStyle, AppConfig, BackdropStyle, Rgba as CoreRgba,
    ToolKind, WatermarkStyle,
};
use nsh_core::element::input;
use nsh_core::prelude::*;

/// Runs a blocking OCR/vision task on a dedicated OS thread without stalling the GTK4 UI loop.
fn spawn_blocking_task<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = T> {
    struct BlockingFuture<T> {
        state: Arc<Mutex<(Option<T>, Option<Waker>)>>,
    }
    impl<T> Future for BlockingFuture<T> {
        type Output = T;
        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(val) = st.0.take() {
                Poll::Ready(val)
            } else {
                st.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
    let state: Arc<Mutex<(Option<T>, Option<Waker>)>> = Arc::new(Mutex::new((None, None)));
    let state_bg = Arc::clone(&state);
    std::thread::spawn(move || {
        let out = work();
        let waker = {
            let mut st = state_bg.lock().unwrap_or_else(|e| e.into_inner());
            st.0 = Some(out);
            st.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    });
    BlockingFuture { state }
}

use crate::capture_session::{CaptureSessionStore, ToolbarUiState};
use crate::latex_panel::LatexPanelState;
use crate::ocr_panel::{
    OcrPanelState, SilentOcrToastState, decide_ocr_presentation, should_escalate_to_dual,
};
use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};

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

    let has_undo = state.can_undo || state.can_redo;
    let main_w: f64 = if has_undo { 866.0 } else { 800.0 };
    let main_h: f64 = 36.0;
    let has_sub = state.active_tool.is_some();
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
        let inside_top = (sel_b - total_h - 12.0).clamp(margin, (vh - total_h - margin).max(margin));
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

/// Logical hit-test rectangles `(main_bar, style_subbar)` with 4pt padding so
/// canvas pointer gestures never swallow or leak clicks intended for the floating toolbar.
pub fn toolbar_hit_rects(state: &ToolbarUiState) -> (Option<msnip_core::Rect>, Option<msnip_core::Rect>) {
    let p = compute_toolbar_placement(state);
    if !p.visible {
        return (None, None);
    }
    let has_undo = state.can_undo || state.can_redo;
    let main_w: f64 = if has_undo { 866.0 } else { 800.0 };
    let main_h: f64 = 36.0;
    let has_sub = state.active_tool.is_some();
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
            Some(msnip_core::Rect::new(x - pad, main_y - pad, main_w + pad * 2.0, main_h + pad * 2.0)),
            Some(msnip_core::Rect::new(x - pad, sub_y - pad, main_w + pad * 2.0, sub_h + pad * 2.0)),
        )
    } else {
        (
            Some(msnip_core::Rect::new(x - pad, y - pad, main_w + pad * 2.0, main_h + pad * 2.0)),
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
    toast_msg: Signal<Option<String>>,
    ocr_state: Signal<OcrPanelState>,
    silent_ocr_toast: Signal<SilentOcrToastState>,
    latex_state: Signal<LatexPanelState>,
) -> impl IntoElement {
    let sync = move |next: ToolbarUiState| ui_state.set(next);

    when(
        move || compute_toolbar_placement(&ui_state.get()).visible,
        move || {
            view()
                .absolute()
                .left(move || px(compute_toolbar_placement(&ui_state.get()).left))
                .top(move || px(compute_toolbar_placement(&ui_state.get()).top))
                .flex_col()
                .style_when(
                    move || compute_toolbar_placement(&ui_state.get()).align_end,
                    |s| s.items_end(),
                )
                .style_when(
                    move || !compute_toolbar_placement(&ui_state.get()).align_end,
                    |s| s.items_start(),
                )
                .gap(px(6.0))
                .pointer_events(PointerEvents::BoxNone)
                // Secondary Style Subbar ABOVE main bar when anchored above/inside selection
                .child(when(
                    move || {
                        let s = ui_state.get();
                        s.active_tool.is_some() && compute_toolbar_placement(&s).subbar_above
                    },
                    move || style_subbar(theme, ui_state),
                ))
                // Primary 36pt Floating Toolbar
                .child(
                    geek_card(theme, 8.5)
                        .h(px(36.0))
                        .px_2()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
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
                            .gap(px(2.0))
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
                // 2.5) M3/M4 Intelligence Actions: OCR, LaTeX, One-Click Redact, Multi-Code, Longshot
                .child(tool_btn(
                    theme,
                    move || "识字",
                    move || false,
                    move || {
                        let current_cfg = cfg.get();
                        let crop = match CaptureSessionStore::global().crop_selection_rgba() {
                            Ok(c) => c,
                            Err(err) => {
                                toast_msg.set(Some(err));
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
                        overlay_open.set(false);
                        if !decision.opens_dual_pane {
                            silent_ocr_toast.update(|s| s.begin());
                        }
                        spawn(async move {
                            let ocr_res = spawn_blocking_task(move || {
                                CaptureSessionStore::global().invoke_ocr_hook(crop)
                            })
                            .await;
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
                                            let _ = msnip_platform::write_text_clipboard(&clip_text);
                                        }
                                        if escalate || (missing_zh && clip_text.is_empty()) {
                                            ocr_state.set(panel);
                                        } else {
                                            panel.open = false;
                                            ocr_state.set(panel);
                                            toast_msg.set(Some(if clip_text.is_empty() {
                                                "未识别到文字".into()
                                            } else if missing_zh {
                                                "已复制文字 · 缺少中文语言包 chi_sim（可在设置中查看安装命令）".into()
                                            } else {
                                                "已识别并复制文字".into()
                                            }));
                                        }
                                    } else {
                                        ocr_state.set(panel);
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
                                    toast_msg.set(Some(format!("识字失败: {err}")));
                                }
                            }
                        });
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "公式",
                    move || false,
                    move || {
                        let current_cfg = cfg.get();
                        let crop = match CaptureSessionStore::global().crop_selection_rgba() {
                            Ok(c) => c,
                            Err(err) => {
                                toast_msg.set(Some(err));
                                return;
                            }
                        };
                        let (w, h) = (crop.width, crop.height);
                        overlay_open.set(false);
                        match CaptureSessionStore::global().invoke_latex_hook(crop) {
                            Ok(res) => {
                                latex_state.set(LatexPanelState::from_result(
                                    &res.latex,
                                    current_cfg.latex_engine_kind,
                                    res.engine_label,
                                    current_cfg.latex_wrap_format,
                                    w,
                                    h,
                                ));
                            }
                            Err(err) => toast_msg.set(Some(format!("公式识别失败: {err}"))),
                        }
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "打码",
                    move || false,
                    move || {
                        let style_pref = cfg.get().redaction_style;
                        let crop = match CaptureSessionStore::global().crop_selection_rgba() {
                            Ok(c) => c,
                            Err(err) => {
                                toast_msg.set(Some(err));
                                return;
                            }
                        };
                        match CaptureSessionStore::global().invoke_redact_hook(crop) {
                            Ok(matches) if !matches.is_empty() => {
                                let count = matches.len();
                                let next = CaptureSessionStore::global()
                                    .apply_sensitive_redactions(&matches, style_pref);
                                sync(next);
                                toast_msg.set(Some(format!("已打码 {count} 处敏感信息")));
                            }
                            Ok(_) => toast_msg.set(Some("未发现敏感字段".into())),
                            Err(err) => toast_msg.set(Some(format!("打码失败: {err}"))),
                        }
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "扫码",
                    move || false,
                    move || {
                        let crop = match CaptureSessionStore::global().crop_selection_rgba() {
                            Ok(c) => c,
                            Err(err) => {
                                toast_msg.set(Some(err));
                                return;
                            }
                        };
                        let (w, h) = (crop.width, crop.height);
                        match CaptureSessionStore::global().invoke_barcode_hook(crop) {
                            Ok(items) if !items.is_empty() => {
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
                            Ok(_) => toast_msg.set(Some("未识别到二维码或条码".into())),
                            Err(err) => toast_msg.set(Some(format!("扫码失败: {err}"))),
                        }
                    },
                ))
                .child(tool_btn(
                    theme,
                    move || "长图",
                    move || false,
                    move || match CaptureSessionStore::global().invoke_longshot_hook() {
                        Ok(msg) => {
                            overlay_open.set(false);
                            toast_msg.set(Some(msg));
                        }
                        Err(err) => toast_msg.set(Some(format!("长截图失败: {err}"))),
                    },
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
        // Secondary Style Subbar BELOW main bar when anchored below selection
        .child(when(
            move || {
                let s = ui_state.get();
                s.active_tool.is_some() && !compute_toolbar_placement(&s).subbar_above
            },
            move || style_subbar(theme, ui_state),
        ))
        },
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
        .px(px(6.0))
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
                .text_size(px(11.5))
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
        .px(px(6.0))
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
                .text_size(px(11.5))
                .text_color(move || {
                    if active() {
                        to_hsla(theme.geek().accent)
                    } else {
                        to_hsla(theme.geek().ink_primary)
                    }
                }),
        )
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
