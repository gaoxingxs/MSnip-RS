//! Headless test for Snipaste-style in-place canvas text annotation:
//! - Capture subbar has NO focus-stealing text input (`annot-text-input` absent).
//! - Inline text segment (typing + font-size change) commits as ONE undo step.
//! - Stroke width changes never resize font size.
//! Own integration-test binary so global `CaptureSessionStore` is isolated.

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
            format!("TextFontSize: {}", s.text_font_size.round() as i32)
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
fn inline_text_edits_once_undo_and_stroke_decoupled_from_font() -> Result<(), String> {
    let store = CaptureSessionStore::global();
    store.reset_with_desktop(
        msnip_platform::DesktopCapture::from_frame(msnip_platform::CapturedFrame {
            width: 1280,
            height: 720,
            scale_factor: 1.0,
            rgba: std::sync::Arc::from(vec![60u8; 1280 * 720 * 4]),
            source_label: "InlineTextTest".into(),
        }),
        None,
    );
    store.write(|s| {
        s.selection = Some(Rect::new(100.0, 100.0, 900.0, 500.0));
        s.active_tool = Some(ToolKind::Text);
        s.style.font_size = 18.0;
        s.style.line_width = 3.0;
        s.selected_annotation = None;
    });

    store.begin_text_edit_at(Point::new(200.0, 180.0), "");
    assert!(store.read(|s| s.inline_text.is_some()));
    store.update_inline_text("初始");

    let mut app = start_toolbar();
    app.wait_for("role:button[增大字号]")?;
    assert_eq!(
        app.screen().input_text("id:annot-text-input")?,
        None,
        "Capture mode must NOT mount a focus-stealing subbar text input"
    );

    store.set_stroke(10.0);
    assert!((store.read(|s| s.style.font_size) - 18.0).abs() < 1e-6);

    app.press("role:button[增大字号]")?;
    assert!((store.read(|s| s.style.font_size) - 20.0).abs() < 1e-6);

    store.update_inline_text("第一行\n第二行");
    store.finish_inline_text(true);
    assert!(!store.read(|s| s.inline_text.is_some()));
    assert_eq!(store.read(|s| s.doc.len()), 1);

    store.undo();
    assert_eq!(store.read(|s| s.doc.len()), 0, "one undo must revert whole segment");

    store.redo();
    let (content, fs, measured_w) = store.read(|s| match &s.doc.objects()[0].payload {
        AnnotationPayload::Text { content, measured_size, .. } => {
            (content.clone(), s.doc.objects()[0].style.font_size, measured_size.width)
        }
        _ => (String::new(), 0.0, 0.0),
    });
    assert_eq!(content, "第一行\n第二行");
    assert!((fs - 20.0).abs() < 1e-6);
    let expected_w = msnip_render::measure_text(&content, 20.0, false).width;
    assert!((measured_w - expected_w).abs() < 0.5);
    Ok(())
}
