//! Headless interaction test for re-editing placed Text annotations through the
//! style subbar. Lives in its own integration-test binary so the process-global
//! `CaptureSessionStore` is never mutated concurrently by other toolbar tests.

use msnip_core::{AnnotationPayload, AppConfig, Point, Rect, ToolKind};
use msnip_ui::capture_session::CaptureSessionStore;
use msnip_ui::latex_panel::LatexPanelState;
use msnip_ui::ocr_panel::{OcrPanelState, SilentOcrToastState};
use msnip_ui::theme_bridge::ThemeSignals;
use msnip_ui::toolbar::floating_dual_toolbar;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

#[derive(Debug, Clone, PartialEq, Props)]
struct TextSubbarProbeProps {}

#[component]
fn TextSubbarProbe(_props: TextSubbarProbeProps) -> impl IntoElement {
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
    view()
        .flex_col()
        .w(px(1280.0))
        .h(px(720.0))
        .child(text(move || {
            let s = ui_state.get();
            format!("SelectedText: {:?}", s.editing_text)
        }))
        .child(
            view()
                .relative()
                .flex_1()
                .w_full()
                .child(floating_dual_toolbar(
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
                )),
        )
}

fn start_toolbar() -> Headless {
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<TextSubbarProbe>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.viewport = nsh_core::geometry::size(px(1280.0), px(720.0));
    Headless::start(config).unwrap()
}

#[test]
fn text_subbar_live_edits_and_font_size_updates_selected_text() -> Result<(), String> {
    // 1) Text tool active: place a text annotation, then edit it via subbar input.
    CaptureSessionStore::global().write(|s| {
        s.doc = msnip_core::AnnotationDocument::new();
        s.selection = Some(Rect::new(100.0, 100.0, 900.0, 500.0));
        s.selected_annotation = None;
        s.pending_text = "初始文字".to_owned();
        s.style.font_size = 18.0;
        s.style.text_capsule = false;
        s.active_tool = Some(ToolKind::Text);
    });
    let placed = CaptureSessionStore::global().place_text_at(Point::new(200.0, 180.0));
    assert_eq!(placed.editing_text.as_deref(), Some("初始文字"));

    let mut app = start_toolbar();
    app.wait_for("role:button[增大字号]")?;
    assert_eq!(app.screen().input_text("id:annot-text-input")?, Some("初始文字"));

    app.type_text("id:annot-text-input", "A")?;
    let field_val = app.screen().input_text("id:annot-text-input")?.unwrap_or("").to_owned();
    assert!(field_val.contains('A'), "input did not receive typing: {field_val}");

    let (doc_text, doc_w, font_size) = CaptureSessionStore::global().read(|s| {
        let idx = s.selected_text_index().expect("text still selected");
        match &s.doc.objects()[idx].payload {
            AnnotationPayload::Text {
                content,
                measured_size,
                ..
            } => (content.clone(), measured_size.width, s.doc.objects()[idx].style.font_size),
            _ => (String::new(), 0.0, 0.0),
        }
    });
    assert_eq!(doc_text, field_val, "canvas annotation text != input text");
    app.wait_for(&format!("SelectedText: Some({doc_text:?})"))?;

    let expected_w = msnip_render::measure_text(&doc_text, font_size, false).width;
    assert!(
        (doc_w - expected_w).abs() < 0.5,
        "measured_size.width {doc_w} != expected {expected_w}"
    );

    // Font-size stepper updates selected text's font size and re-measures bounds.
    app.press("role:button[增大字号]")?;
    let (fs1, w1) = CaptureSessionStore::global().read(|s| {
        let idx = s.selected_text_index().unwrap();
        (s.doc.objects()[idx].style.font_size, match &s.doc.objects()[idx].payload {
            AnnotationPayload::Text { measured_size, .. } => measured_size.width,
            _ => 0.0,
        })
    });
    assert!((fs1 - (font_size + 2.0)).abs() < 1e-6);
    let expected_w1 = msnip_render::measure_text(&doc_text, fs1, false).width;
    assert!((w1 - expected_w1).abs() < 0.5);
    app.wait_for("20pt")?;

    // 2) Deselecting the tool (Escape on canvas) but keeping the Text annotation
    // selected keeps the text subbar open, bound to the annotation's content.
    CaptureSessionStore::global().write(|s| s.active_tool = None);
    let mut app2 = start_toolbar();
    app2.wait_for("role:button[增大字号]")?;
    assert_eq!(app2.screen().input_text("id:annot-text-input")?, Some(doc_text.as_str()));
    Ok(())
}
