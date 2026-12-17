use msnip_core::*;

#[test]
fn pin_magnetic_snap_fit_and_aspect_locked_resize() {
    let visible = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let sibling = Rect::new(100.0, 100.0, 300.0, 200.0);

    // Proposed origin within 6pt of sibling's right edge (400) & top edge (100) snaps cleanly
    let snapped = PinTransform::snap_pin_origin(
        Point::new(405.0, 96.0),
        Size::new(200.0, 150.0),
        &[sibling],
        visible,
        8.0,
    );
    assert!((snapped.x - 400.0).abs() < 0.01);
    assert!((snapped.y - 100.0).abs() < 0.01);

    // Oversized image auto-fits inside visible screen bounds
    let (fitted, zoom) = PinTransform::fitted_pin_rect(
        Size::new(3000.0, 2000.0),
        visible,
        None,
        Point::ZERO,
        36.0,
        52.0,
    );
    assert!(zoom < 0.5);
    assert!(visible.contains_rect(fitted));

    // Proportional resize from BottomRight locks TopLeft anchor and preserves aspect ratio
    let init = Rect::new(200.0, 150.0, 400.0, 200.0);
    let (resized, z2) = PinTransform::resized_pin_frame(
        PinResizeEdge::BottomRight,
        init,
        Size::new(400.0, 200.0),
        Point::new(200.0, 100.0),
        0.08,
        4.0,
    );
    assert!((resized.x - 200.0).abs() < 0.01);
    assert!((resized.y - 150.0).abs() < 0.01);
    assert!((z2 - 1.5).abs() < 0.01);
    assert!((resized.width / resized.height - 2.0).abs() < 0.02);
}

#[test]
fn history_limit_and_toast_duration_policies() {
    assert_eq!(CaptureHistoryLimitPolicy::clamped(999), 200);
    assert_eq!(CaptureHistoryLimitPolicy::stepped(15, 1), 20);
    assert_eq!(CaptureHistoryLimitPolicy::stepped(3, -1), 0);
    assert_eq!(CaptureHistoryLimitPolicy::parse("", 15), 0);
    assert_eq!(CaptureHistoryLimitPolicy::parse("abc", 15), 15);
    assert_eq!(CaptureHistoryLimitPolicy::parse("30", 15), 30);

    // Symmetric 0.5s stepping below 5s, 1.0s above 5s
    assert!((ToastDurationPolicy::stepped(4.5, 1) - 5.0).abs() < 0.01);
    assert!((ToastDurationPolicy::stepped(5.0, 1) - 6.0).abs() < 0.01);
    assert!((ToastDurationPolicy::stepped(6.0, -1) - 5.0).abs() < 0.01);
    assert!((ToastDurationPolicy::stepped(5.0, -1) - 4.5).abs() < 0.01);
    assert_eq!(ToastDurationPolicy::parse("3.5秒", 2.0), 3.5);
    assert_eq!(ToastDurationPolicy::resolved_hold_seconds(0.0, false, false), None);
    assert_eq!(ToastDurationPolicy::resolved_hold_seconds(0.0, true, true), Some(5.0));
    assert_eq!(ToastDurationPolicy::pending_delay_seconds(0.0), 0.8);
}

#[test]
fn i18n_three_languages_plural_and_safe_formatting() {
    assert_eq!(
        InterfaceLanguage::System.resolve(Some("zh_TW.UTF-8")),
        ResolvedLanguage::ZhHant
    );
    assert_eq!(
        InterfaceLanguage::System.resolve(Some("en_US.UTF-8")),
        ResolvedLanguage::En
    );
    assert_eq!(MSnipL10n::tr(ResolvedLanguage::En, "常规"), "General");
    assert_eq!(MSnipL10n::tr(ResolvedLanguage::ZhHant, "快捷键"), "快捷鍵");
    assert_eq!(
        MSnipL10n::tr_fmt(ResolvedLanguage::En, "共 %@ 项", &["1"]),
        "1 item"
    );
    assert_eq!(
        MSnipL10n::tr_fmt(ResolvedLanguage::En, "共 %@ 项", &["3"]),
        "3 items"
    );
    // Positional reordering + missing args never panic
    assert_eq!(MSnipL10n::format("%2$@ -> %1$@ (%3$@) %%", &["A", "B"]), "B -> A () %");
}

#[test]
fn app_config_sanitization_and_lenient_defaults() {
    let raw = AppConfig {
        pin_glow_strength: 5.0,
        capture_history_limit: 999,
        toast_duration_seconds: -4.0,
        filename_template: "   ".into(),
        ..Default::default()
    }
    .sanitized();
    assert_eq!(raw.pin_glow_strength, 1.0);
    assert_eq!(raw.capture_history_limit, 200);
    assert_eq!(raw.toast_duration_seconds, 0.0);
    assert_eq!(raw.filename_template, SaveFilenameTemplate::DEFAULT_TEMPLATE);
}
