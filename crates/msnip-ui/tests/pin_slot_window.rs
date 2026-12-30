//! Mounts `pin_window_slot` in headless mode and verifies the inline
//! screenshot toolbar appears inside the pin window while editing.

use msnip_core::AppConfig;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

use msnip_ui::pin_edit::PinEditStore;
use msnip_ui::pin_pool::{PinPoolStore, pin_window_slot};
use msnip_ui::theme_bridge::ThemeSignals;

#[derive(Debug, Clone, PartialEq, Props)]
struct PinSlotProbeProps {}

#[component]
fn PinSlotProbe(_props: PinSlotProbeProps) -> impl IntoElement {
    let cfg = signal(AppConfig::default());
    let theme = ThemeSignals::new(cfg);
    let pin_rev = signal(PinPoolStore::global().revision());
    let pins_hidden = signal(false);
    let edit_ui = signal(PinEditStore::global().ui_snapshot());
    let toast_msg = signal(Option::<SharedString>::None);
    view().size_full().child(pin_window_slot(
        0,
        theme,
        cfg,
        pin_rev,
        pins_hidden,
        edit_ui,
        toast_msg,
    ))
}

#[test]
fn pin_slot_mounts_inline_edit_toolbar_and_cancels() -> Result<(), String> {
    let pool = PinPoolStore::global();
    PinEditStore::global().cancel();
    pool.close_slot(0);
    let img = msnip_render::RgbaImage {
        width: 360,
        height: 220,
        scale_factor: 1.0,
        rgba: (0..360 * 220).flat_map(|_| [70u8, 80, 90, 255]).collect(),
    };
    let (slot, _) = pool.add_pin(img, "slot-mount-test".into(), 0.4);
    if slot != 0 {
        return Err(format!("expected slot 0, got {slot}"));
    }
    PinEditStore::global()
        .start(slot)
        .ok_or("start edit failed")?;

    let mut config = EngineConfig::new(nsh_testing::windowed_root::<PinSlotProbe>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.viewport = nsh_core::geometry::size(px(1280.0), px(900.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;

    // Screenshot-style dual toolbar renders below the image canvas in edit mode.
    app.wait_for("完成")?;
    assert!(pool.slot_summary(slot).editing);
    assert!(pool.slot_summary(slot).height_pt > pool.slot_summary(slot).canvas_h_pt);

    // Cancel button exits edit mode and restores the compact pin summary.
    app.press("label:取消标注 (Esc)")?;
    for _ in 0..40 {
        if !PinEditStore::global().is_editing() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(!PinEditStore::global().is_editing());
    assert!(!pool.slot_summary(slot).editing);
    app.wait_for("100%")?;

    pool.close_slot(slot);
    Ok(())
}
