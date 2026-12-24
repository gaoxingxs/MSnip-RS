//! Headless interaction tests for the app's styled `ui/` layer.

use msnip_core::AppConfig;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

use msnip_ui::theme_bridge::ThemeSignals;
use msnip_ui::ui::{
    ButtonSize, ButtonVariant, Icon, icon_button, icon_toggle_button, segmented,
    text_button, toggle_label_button,
};

#[derive(Debug, Clone, PartialEq, Props)]
struct ProbeProps {}

#[component]
fn ControlsProbe(_props: ProbeProps) -> impl IntoElement {
    let cfg = signal(AppConfig::default());
    let theme = ThemeSignals::new(cfg);
    let count = signal(0u32);
    let tab = signal(0u32);
    let tool_on = signal(false);
    let swatch = signal(0u32);
    let icon_clicks = signal(0u32);

    view()
        .flex_col()
        .gap_2()
        .child(
            text_button(
                theme,
                ButtonVariant::Primary,
                ButtonSize::Medium,
                || "保存".into(),
                move || count.update(|c| *c += 1),
            ),
        )
        .child(text(move || format!("Count: {}", count.get())))
        .child(segmented(
            theme,
            || "暗黑".into(),
            move || tab.get() == 0,
            move || tab.set(0),
        ))
        .child(segmented(
            theme,
            || "明亮".into(),
            move || tab.get() == 1,
            move || tab.set(1),
        ))
        .child(text(move || format!("Tab: {}", tab.get())))
        .child(icon_toggle_button(
            theme,
            ButtonVariant::Ghost,
            ButtonSize::IconToolbar,
            Icon::Eraser,
            None,
            || "橡皮擦".into(),
            move || tool_on.get(),
            move || tool_on.update(|v| *v = !*v),
        ))
        .child(text(move || format!("Tool: {}", tool_on.get())))
        .child(toggle_label_button(
            theme,
            Some(Icon::Caliper),
            ButtonSize::Toolbar,
            move || format!("宽度 {}", swatch.get()),
            move || swatch.get() > 0,
            move || swatch.update(|v| *v = 3),
        ))
        .child(icon_button(
            theme,
            ButtonVariant::Danger,
            ButtonSize::IconSmall,
            Icon::X,
            || "关闭".into(),
            move || icon_clicks.update(|c| *c += 1),
        ))
        .child(text(move || format!("Closed: {}", icon_clicks.get())))
}

fn start_probe() -> Headless {
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<ControlsProbe>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    Headless::start(config).unwrap()
}

#[test]
fn buttons_press_by_label_and_expose_button_role() -> Result<(), String> {
    let mut app = start_probe();
    app.wait_for("Count: 0")?;
    app.press("role:button[保存]")?;
    app.wait_for("Count: 1")?;
    app.press("保存")?;
    app.wait_for("Count: 2")?;
    assert_eq!(app.screen().count("role:button")?, 6);
    Ok(())
}

#[test]
fn segmented_selection_and_toggle_controls_update() -> Result<(), String> {
    let mut app = start_probe();
    app.wait_for("Tab: 0")?;
    app.press("role:button[明亮]")?;
    app.wait_for("Tab: 1")?;
    assert!(app.screen().selected("role:button[明亮]")?);
    assert!(!app.screen().selected("role:button[暗黑]")?);
    app.press("role:button[橡皮擦]")?;
    app.wait_for("Tool: true")?;
    app.press("role:button[宽度 0]")?;
    app.wait_for("宽度 3")?;
    assert!(app.screen().selected("role:button[宽度 3]")?);
    Ok(())
}

#[test]
fn icon_only_button_has_name_and_activation() -> Result<(), String> {
    let mut app = start_probe();
    app.wait_for("Closed: 0")?;
    app.press("label:关闭")?;
    app.wait_for("Closed: 1")?;
    Ok(())
}

#[test]
fn buttons_are_keyboard_reachable() -> Result<(), String> {
    let mut app = start_probe();
    app.wait_for("Count: 0")?;
    app.press_key("tab")?;
    app.press_key("enter")?;
    app.wait_for("Count: 1")?;
    Ok(())
}

use msnip_ui::capture_session::CaptureSessionStore;
use msnip_ui::latex_panel::LatexPanelState;
use msnip_ui::ocr_panel::{OcrPanelState, SilentOcrToastState};
use msnip_ui::toolbar::floating_dual_toolbar;

#[derive(Debug, Clone, PartialEq, Props)]
struct ToolbarProbeProps {}

#[component]
fn ToolbarProbe(_props: ToolbarProbeProps) -> impl IntoElement {
    let cfg = signal(AppConfig::default());
    let theme = ThemeSignals::new(cfg);
    let initial = CaptureSessionStore::global().write(|s| {
        s.selection = Some(msnip_core::Rect::new(100.0, 100.0, 420.0, 300.0));
        s.ui_snapshot()
    });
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
        .gap_2()
        .child(text(move || format!("Overlay: {}", overlay_open.get())))
        .child(text(move || {
            let s = ui_state.get();
            format!("Caliper: {} Tool: {:?}", s.caliper_enabled, s.active_tool)
        }))
        .child(
            view()
                .relative()
                .w(px(1280.0))
                .h(px(720.0))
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
    let mut config = EngineConfig::new(nsh_testing::windowed_root::<ToolbarProbe>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.viewport = nsh_core::geometry::size(px(1280.0), px(720.0));
    Headless::start(config).unwrap()
}

#[test]
fn toolbar_controls_toggle_and_cancel_through_accessible_buttons() -> Result<(), String> {
    let mut app = start_toolbar();
    app.wait_for("Overlay: true")?;
    app.press("role:button[卡尺]")?;
    app.wait_for("Caliper: true Tool: None")?;
    assert!(app.screen().selected("role:button[卡尺]")?);

    app.press("role:button[橡皮擦]")?;
    app.wait_for("Caliper: true Tool: Some(Eraser)")?;
    assert!(app.screen().selected("role:button[橡皮擦]")?);

    app.press("label:取消截图")?;
    app.wait_for("Overlay: false")?;
    Ok(())
}
