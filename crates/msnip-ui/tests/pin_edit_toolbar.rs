//! Headless interaction test for the screenshot-style pin annotation toolbar.

use msnip_core::{AppConfig, ToolKind};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

use msnip_ui::pin_edit::PinEditStore;
use msnip_ui::pin_pool::PinPoolStore;
use msnip_ui::theme_bridge::ThemeSignals;
use msnip_ui::toolbar::pin_edit_toolbar;

#[derive(Debug, Clone, PartialEq, Props)]
struct PinEditBarProbeProps {}

#[component]
fn PinEditBarProbe(_props: PinEditBarProbeProps) -> impl IntoElement {
    let cfg = signal(AppConfig::default());
    let theme = ThemeSignals::new(cfg);
    let initial = PinEditStore::global().ui_snapshot();
    let edit_ui = signal(initial);
    let pin_rev = signal(1u64);
    let toast_msg = signal(Option::<SharedString>::None);
    view()
        .flex_col()
        .w(px(1400.0))
        .h(px(900.0))
        .child(text(move || {
            let _ = pin_rev.get();
            let editing = PinEditStore::global().is_editing();
            format!("PinEditing: {editing}")
        }))
        .child(pin_edit_toolbar(theme, cfg, edit_ui, pin_rev, toast_msg))
}

#[test]
fn pin_edit_toolbar_renders_screenshot_tools_and_commits_or_cancels() -> Result<(), String> {
    // Open a dedicated pin on the global pool and enter edit mode before mounting.
    let pool = PinPoolStore::global();
    let img = msnip_render::RgbaImage {
        width: 320,
        height: 200,
        scale_factor: 1.0,
        rgba: (0..320 * 200).flat_map(|_| [40u8, 50, 60, 255]).collect(),
    };
    let (slot, _) = pool.add_pin(img, "ui-edit-test".into(), 0.4);
    PinEditStore::global()
        .start(slot)
        .ok_or("failed to start pin edit")?;

    let mut config = EngineConfig::new(nsh_testing::windowed_root::<PinEditBarProbe>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.viewport = nsh_core::geometry::size(px(1400.0), px(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;

    app.wait_for("PinEditing: true")?;

    let wait_tool = |expected: Option<ToolKind>| {
        for _ in 0..40 {
            if PinEditStore::global().ui_snapshot().active_tool == expected {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        false
    };

    // Core screenshot annotation tools are all present and interactive.
    app.press("role:button[形状工具]")?;
    assert!(wait_tool(None), "shape tool toggled off from default Rect");

    app.press("role:button[形状工具]")?;
    assert!(
        wait_tool(Some(ToolKind::Rect)),
        "rect re-selected from last_shape_tool"
    );

    app.press("role:button[椭圆]")?;
    assert!(wait_tool(Some(ToolKind::Ellipse)), "ellipse subbar variant");

    // Width estimate (used to size the pin window expansion) must match the
    // container width and never be narrower than the rendered main bar card.
    let estimated_w = msnip_ui::toolbar::pin_toolbar_card_size(
        &PinEditStore::global().ui_snapshot(),
    )
    .0 as f64;
    let box_layout = app
        .screen()
        .layout("id:floating-toolbar-box")?
        .ok_or("floating toolbar box on screen")?;
    let main_layout = app
        .screen()
        .layout("id:floating-main-bar")?
        .ok_or("floating main bar on screen")?;
    let box_w = box_layout.bounds.size.width.0 as f64;
    let main_w = main_layout.bounds.size.width.0 as f64;
    assert!(
        (box_w - estimated_w).abs() < 1.0,
        "container width {box_w} should match pin_toolbar_card_size {estimated_w}"
    );
    assert!(
        main_w <= box_w + 1.0,
        "rendered main bar ({main_w}) must not exceed estimated container ({box_w})"
    );

    // Cancel with X button discards edit mode.
    app.press("label:取消标注 (Esc)")?;
    app.wait_for("PinEditing: false")?;
    assert!(!PinEditStore::global().is_editing());
    assert!(!pool.slot_summary(slot).editing);
    pool.close_slot(slot);

    // Re-open edit on a fresh pin and click 完成 to bake & apply.
    let (slot2, _) = pool.add_pin(
        msnip_render::RgbaImage {
            width: 320,
            height: 200,
            scale_factor: 1.0,
            rgba: (0..320 * 200).flat_map(|_| [40u8, 50, 60, 255]).collect(),
        },
        "ui-edit-test-2".into(),
        0.4,
    );
    PinEditStore::global().start(slot2).ok_or("start slot2")?;
    // Toolbar visibility reads PinEditStore state and `when(move || true)` renders
    // regardless; press 完成 and confirm edit ends cleanly.
    app.press("label:完成")?;
    app.wait_for("PinEditing: false")?;
    assert!(!PinEditStore::global().is_editing());
    pool.close_slot(slot2);
    Ok(())
}
