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

#[test]
fn toolbar_spacing_and_hit_rect_match_rendered_groups() -> Result<(), String> {
    let mut app = start_toolbar();
    app.wait_for("Overlay: true")?;

    let box_of = |selector: &str| -> Result<(f32, f32), String> {
        let l = app
            .screen()
            .layout(selector)?
            .ok_or_else(|| format!("missing layout for {selector}"))?;
        Ok((l.bounds.origin.x.0, l.bounds.size.width.0))
    };
    let gap = |a: (f32, f32), b: (f32, f32)| b.0 - (a.0 + a.1);

    let left_labels = [
        "role:button[形状工具]",
        "role:button[画笔工具]",
        "role:button[箭头]",
        "role:button[文字]",
        "role:button[步骤 1]",
        "role:button[打码工具]",
        "role:button[橡皮擦]",
    ];
    let mut left_boxes = Vec::new();
    for l in left_labels {
        left_boxes.push(box_of(l)?);
    }
    for pair in left_boxes.windows(2) {
        assert!((gap(pair[0], pair[1]) - 4.0).abs() < 0.3, "left gap: {pair:?}");
    }

    let right_labels = [
        "role:button[卡尺]",
        "role:button[圆角]",
        "role:button[水印]",
        "role:button[衬底]",
    ];
    let mut right_boxes = Vec::new();
    for l in right_labels {
        right_boxes.push(box_of(l)?);
    }
    for pair in right_boxes.windows(2) {
        assert!((gap(pair[0], pair[1]) - 2.0).abs() < 0.3, "right gap: {pair:?}");
        assert!(pair[0].1 < 56.0, "label pill too wide: {}", pair[0].1);
    }

    // Verify card outer horizontal insets (8pt pad + 1pt border on each side).
    let first_x = box_of(left_labels[0])?.0;
    let copy_box = box_of("role:button[复制]")?;
    let mut card_bounds: Option<(f32, f32)> = None;
    for n in app.screen().layout_nodes() {
        if (n.bounds.size.height.0 - 36.0).abs() < 0.5
            && n.bounds.origin.x.0 <= first_x
            && n.bounds.origin.x.0 + n.bounds.size.width.0 >= copy_box.0 + copy_box.1
        {
            if card_bounds.is_none_or(|(_, w)| n.bounds.size.width.0 < w) {
                card_bounds = Some((n.bounds.origin.x.0, n.bounds.size.width.0));
            }
        }
    }
    let (card_x, card_w) = card_bounds.ok_or_else(|| "main bar card not found".to_owned())?;
    assert!((first_x - (card_x + 9.0)).abs() < 0.5, "left card inset");
    assert!(
        (card_x + card_w - (copy_box.0 + copy_box.1 + 9.0)).abs() < 0.5,
        "right card inset"
    );
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Props)]
struct SettingsProbeProps {}

#[component]
fn SettingsProbe(_props: SettingsProbeProps) -> impl IntoElement {
    let cfg = signal(AppConfig {
        appearance_mode: msnip_core::AppearanceMode::Light,
        ..AppConfig::default()
    });
    let theme = ThemeSignals::new(cfg);
    msnip_ui::settings::settings_center_view(
        theme,
        cfg,
        signal(msnip_ui::SettingsTab::General),
        signal(String::new()),
        msnip_platform::DesktopEnvironmentInfo::detect(),
        msnip_ui::RuntimeCapabilities::default(),
        signal(SharedString::from("")),
        signal(Option::<SharedString>::None),
        signal(0u64),
        signal(false),
        signal(false),
        signal(1u64),
        |_| {},
        false,
        signal(None::<msnip_platform::CaptureError>),
    )
}

#[test]
fn settings_groups_share_equal_height_and_horizontal_alignment() -> Result<(), String> {
    let config = EngineConfig::new(nsh_testing::windowed_root::<SettingsProbe>());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("界面外观")?;

    let groups = [
        ["暗黑", "明亮", "跟随系统"],
        ["经典", "磨砂", "液态玻璃"],
        ["简体", "繁體", "EN"],
        ["PNG", "JPG", "WebP"],
        ["悬停展开", "快捷键切换", "常驻显示"],
    ];
    let mut group_center_y = Vec::new();
    for labels in groups {
        let mut row_y: Option<f32> = None;
        for label in labels {
            let l = app
                .screen()
                .layout(&format!("role:button[{label}]"))?
                .ok_or_else(|| format!("missing button {label}"))?;
            assert!(
                (l.bounds.size.height.0 - 26.0).abs() < 0.5,
                "segmented option {label} must stay one 26pt line, got {}",
                l.bounds.size.height.0
            );
            if let Some(y) = row_y {
                assert!((y - l.bounds.origin.y.0).abs() < 0.3, "option {label} y mismatch");
            } else {
                row_y = Some(l.bounds.origin.y.0);
            }
        }
        group_center_y.push(row_y.unwrap());
    }
    for w in group_center_y.windows(2) {
        assert!(w[1] - w[0] > 25.0, "segmented rows must not overlap: {group_center_y:?}");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Props)]
struct AiTabProbeProps {}

#[component]
fn AiTabProbe(_props: AiTabProbeProps) -> impl IntoElement {
    // Base on the real ConfigStore snapshot so button clicks (which persist via
    // ConfigStore::global()) start in sync with the rendered signal even when the
    // test is run repeatedly on a machine with an existing config.json.
    let cfg = signal(AppConfig {
        appearance_mode: msnip_core::AppearanceMode::Light,
        language: msnip_core::InterfaceLanguage::ZhHans,
        ..msnip_platform::ConfigStore::global().snapshot()
    });
    let theme = ThemeSignals::new(cfg);
    scroll().flex_1().child(msnip_ui::settings_tabs::ai_tab(
        theme,
        cfg,
        move || cfg.get().language.resolve(None),
        signal(Option::<SharedString>::None),
    ))
}

#[test]
fn ai_tab_engine_tiles_checkboxes_wraps_and_redaction_interact() -> Result<(), String> {
    let config = EngineConfig::new(nsh_testing::windowed_root::<AiTabProbe>());
    let mut app = Headless::start(config).unwrap();
    app.wait_for("文字识别 (OCR)")?;

    // 6 OCR engine tiles share a uniform 3-column grid size.
    let ocr_labels = ["Apple 离线", "AI 视觉", "百度 OCR", "腾讯 OCR", "有道 OCR", "自定义 OCR"];
    let mut sizes = Vec::new();
    for label in ocr_labels {
        let l = app
            .screen()
            .layout(&format!("role:button[{label}]"))?
            .ok_or_else(|| format!("missing OCR tile {label}"))?;
        assert!((l.bounds.size.height.0 - 52.0).abs() < 0.5);
        sizes.push((l.bounds.size.width.0, l.bounds.origin.x.0, l.bounds.origin.y.0));
    }
    for &(w, _, _) in &sizes[1..] {
        assert!((w - sizes[0].0).abs() < 1.1, "OCR tile widths differ: {sizes:?}");
    }
    assert!((sizes[3].2 - sizes[0].2) > 50.0 && (sizes[3].2 - sizes[4].2).abs() < 1.1);

    // LaTeX 4+3 grid aligns columns on the same grid: equal widths and same x per column.
    let mut row1_x = Vec::new();
    for lbl in ["视觉大模型", "SimpleTex", "Mathpix", "离线基础"] {
        let b = app.screen().layout(&format!("role:button[{lbl}]"))?.unwrap();
        row1_x.push(b.bounds.origin.x.0);
    }
    for (idx, lbl) in ["Pix2Tex", "RapidLaTeX", "自定义"].into_iter().enumerate() {
        let b = app.screen().layout(&format!("role:button[{lbl}]"))?.unwrap();
        assert!((b.bounds.origin.x.0 - row1_x[idx]).abs() < 1.1, "{lbl} column x misaligned");
        assert!(b.bounds.origin.y.0 > row1_x[0]); // second row sits below first row's y
    }

    // Wired engine (local Tesseract) is selected; unwired engine cards are disabled
    // and marked 即将推出: pressing them must NOT select them or alter config.
    assert!(app.screen().selected("role:button[Tesseract 离线]")?);
    assert!(!app.screen().selected("role:button[百度 OCR]")?);
    assert!(!app.screen().selected("role:button[Apple 离线]")?);
    let _ = app.press("role:button[百度 OCR]");
    assert!(!app.screen().selected("role:button[百度 OCR]")?);
    assert!(app.screen().selected("role:button[Tesseract 离线]")?);
    assert!(app.screen().texts().contains(&"即将推出"));

    let table_before = app.screen().selected("role:button[识别出表格]")?;
    app.press("role:button[识别出表格]")?;
    assert_eq!(app.screen().selected("role:button[识别出表格]")?, !table_before);

    // OfflineBasic (本地离线公式) is selected; unwired Mathpix cannot be selected.
    app.wait_for("role:button[离线基础]")?;
    assert!(app.screen().selected("role:button[离线基础]")?);
    let _ = app.press("role:button[Mathpix]");
    assert!(!app.screen().selected("role:button[Mathpix]")?);

    app.press("role:button[$行内$]")?;
    app.wait_for("$E = mc^2$")?;

    app.press("role:button[毛玻璃]")?;
    assert!(app.screen().selected("role:button[毛玻璃]")?);
    assert!(!app.screen().selected("role:button[马赛克]")?);
    Ok(())
}

