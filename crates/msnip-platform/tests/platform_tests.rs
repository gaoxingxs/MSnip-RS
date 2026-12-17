use msnip_core::{PixelCaliper, Point, Rect, VisualDetector};
use msnip_platform::{DesktopEnvironmentInfo, synthetic_demo_frame};

#[test]
fn synthetic_scene_supports_visual_snap_and_caliper() {
    let frame = synthetic_demo_frame(1440, 900);
    assert_eq!(frame.width, 1440);
    assert_eq!(frame.height, 900);
    assert_eq!(frame.rgba.len(), 1440 * 900 * 4);

    let sampler = frame.to_sampler();
    let limit = Rect::new(0.0, 0.0, 1440.0, 900.0);

    // Point inside the inner blue CTA button (420..580, 320..372)
    let rects = VisualDetector::detect_visual_rects(Point::new(500.0, 345.0), limit, &sampler, 1.0);
    assert!(
        rects
            .iter()
            .any(|r| (r.x - 420.0).abs() <= 4.0 && (r.width - 160.0).abs() <= 6.0),
        "expected CTA button detection inside synthetic scene, got {rects:?}"
    );

    // Point inside the right green-bordered card (840..1220, 130..420)
    let caliper = PixelCaliper::measure(1000, 260, &sampler, 26, 22).unwrap();
    assert!(caliper.hit_left && caliper.hit_right && caliper.hit_top && caliper.hit_bottom);
    assert!((caliper.width_px() - 376).abs() <= 4);
    assert!((caliper.height_px() - 286).abs() <= 4);
}

#[test]
fn desktop_env_detects_non_empty_os() {
    let info = DesktopEnvironmentInfo::detect();
    assert!(!info.os.is_empty());
}

#[test]
fn smart_clipboard_payload_and_atomic_quick_save() {
    use msnip_core::{CaptureExportFormat, ClipboardProjectionMode, SaveFilenameTemplate};
    use msnip_platform::{ClipboardFileBox, build_smart_image_payload, quick_save_image};

    let fake_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3];
    let file_box = ClipboardFileBox::new();

    // 1) Normal browser -> ImageOnly, no temp file materialized
    let normal = build_smart_image_payload(
        fake_png.clone(),
        Some("org.mozilla.firefox"),
        true,
        false,
        &file_box,
    )
    .unwrap();
    assert_eq!(normal.mode, ClipboardProjectionMode::ImageOnly);
    assert!(normal.file_path.is_none());
    assert!(normal.text.is_none());

    // 2) KDE Konsole -> TerminalImageAndPath, spaceless PNG path materialized
    let term = build_smart_image_payload(
        fake_png.clone(),
        Some("org.kde.konsole"),
        true,
        false,
        &file_box,
    )
    .unwrap();
    assert_eq!(term.mode, ClipboardProjectionMode::TerminalImageAndPath);
    let path = term.file_path.as_ref().expect("temp png materialized");
    assert!(path.exists());
    assert_eq!(term.text.as_deref(), Some(path.to_string_lossy().as_ref()));
    let _ = std::fs::remove_file(path);

    // 3) Atomic quick_save_image avoids overwrite collision
    let dir = std::env::temp_dir().join(format!("msnip-save-test-{}", std::process::id()));
    let p1 = quick_save_image(
        &fake_png,
        &dir,
        CaptureExportFormat::Png,
        800,
        600,
        SaveFilenameTemplate::DEFAULT_TEMPLATE,
    )
    .unwrap();
    let p2 = quick_save_image(
        &fake_png,
        &dir,
        CaptureExportFormat::Png,
        800,
        600,
        SaveFilenameTemplate::DEFAULT_TEMPLATE,
    )
    .unwrap();
    assert!(p1.exists() && p2.exists());
    assert_ne!(p1, p2);
    let _ = std::fs::remove_dir_all(&dir);
}
