use msnip_core::{PixelCaliper, Point, Rect, RgbSampler, VisualDetector};
use msnip_platform::{
    CapturedFrame, DesktopCapture, DesktopEnvironmentInfo, ScreenCapture, ScreenGeometry,
    synthetic_demo_frame,
};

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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600, "clipboard PNG must be owner-only");
        assert_eq!(dir_mode, 0o700, "clipboard temp dir must be owner-only");
    }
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

#[test]
fn config_store_and_capture_history_ring_eviction() {
    use msnip_core::{CaptureExportFormat, SurfaceStyle};
    use msnip_platform::{CaptureHistoryRing, ConfigStore, ShelfStore};

    let base = std::env::temp_dir().join(format!("msnip-m2-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);

    // 1) ConfigStore atomic persistence
    let cfg_path = base.join("config.json");
    let store = ConfigStore::open(cfg_path.clone());
    store.update(|c| {
        c.surface_style = SurfaceStyle::LiquidGlass;
        c.export_image_format = CaptureExportFormat::Webp;
        c.capture_history_limit = 3;
    });
    let reloaded = ConfigStore::open(cfg_path).snapshot();
    let ts = msnip_platform::local_timestamp_parts();
    assert!(ts.year >= 2025, "timestamp must reflect current local date");
    assert_eq!(reloaded.surface_style, SurfaceStyle::LiquidGlass);
    assert_eq!(reloaded.export_image_format, CaptureExportFormat::Webp);
    assert_eq!(reloaded.capture_history_limit, 3);

    // 2) CaptureHistoryRing bounded eviction + disk persistence
    let hist_dir = base.join("history");
    let ring = CaptureHistoryRing::open(hist_dir.clone(), 2);
    let fake_png = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let e1 = ring
        .record_png(
            fake_png.clone(),
            Some(fake_png.clone()),
            100,
            80,
            2.0,
            false,
        )
        .unwrap();
    let e2 = ring
        .record_png(
            fake_png.clone(),
            Some(fake_png.clone()),
            200,
            160,
            2.0,
            false,
        )
        .unwrap();
    let e3 = ring
        .record_png(
            fake_png.clone(),
            Some(fake_png.clone()),
            300,
            240,
            2.0,
            false,
        )
        .unwrap();
    assert_eq!(ring.entries().len(), 2);
    assert_eq!(ring.entries()[0].id, e3.id);
    assert_eq!(ring.entries()[1].id, e2.id);
    assert!(!hist_dir.join(&e1.file_name).exists());
    assert!(ring.read_entry_png(&e3).is_some());

    // Reload from disk preserves ring entries
    let ring2 = CaptureHistoryRing::open(hist_dir, 2);
    assert_eq!(ring2.entries().len(), 2);

    // 3) ShelfStore text notes
    let shelf = ShelfStore::open(base.join("shelf.json"));
    let item = shelf.add_text("Hello Shelf".into()).unwrap();
    assert_eq!(shelf.items().len(), 1);
    shelf.remove(&item.id);
    assert!(shelf.items().is_empty());

    let _ = std::fs::remove_dir_all(&base);
}

fn solid_frame(width: usize, height: usize, scale: f64, rgb: [u8; 3]) -> CapturedFrame {
    let mut px = Vec::with_capacity(width * height * 4);
    for _ in 0..width * height {
        px.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    CapturedFrame {
        width,
        height,
        scale_factor: scale,
        rgba: std::sync::Arc::from(px),
        source_label: "test".into(),
    }
}

#[test]
fn mixed_dpi_desktop_preserves_per_screen_geometry_and_sampling() {
    let desktop = std::sync::Arc::new(DesktopCapture::from_screen_captures(vec![
        ScreenCapture {
            geometry: ScreenGeometry {
                name: "DP-1".into(),
                logical_x: -800.0,
                logical_y: 0.0,
                logical_width: 800.0,
                logical_height: 600.0,
                scale_factor: 2.0,
            },
            frame: solid_frame(1600, 1200, 2.0, [255, 0, 0]),
        },
        ScreenCapture {
            geometry: ScreenGeometry {
                name: "DP-2".into(),
                logical_x: 0.0,
                logical_y: 0.0,
                logical_width: 800.0,
                logical_height: 600.0,
                scale_factor: 1.0,
            },
            frame: solid_frame(800, 600, 1.0, [0, 0, 255]),
        },
    ]));
    // Union rects are normalized so the negative-origin monitor starts at (0,0).
    assert_eq!(desktop.logical_width, 1600.0);
    assert_eq!(desktop.logical_height, 600.0);
    assert_eq!(
        desktop.screen_rect(0),
        Some(Rect::new(0.0, 0.0, 800.0, 600.0))
    );
    assert_eq!(
        desktop.screen_rect(1),
        Some(Rect::new(800.0, 0.0, 800.0, 600.0))
    );

    let s1 = desktop.sampler(1.0);
    assert_eq!(s1.width(), 1600);
    assert_eq!(s1.sample_rgb(400, 100), (255, 0, 0));
    assert_eq!(s1.sample_rgb(1200, 100), (0, 0, 255));

    // Scaled coordinates: logical * 2.
    let s2 = desktop.sampler(2.0);
    assert_eq!(s2.width(), 3200);
    assert_eq!(s2.sample_rgb(800, 200), (255, 0, 0));
    assert_eq!(s2.sample_rgb(2400, 200), (0, 0, 255));

    // Export scale follows the screens the selection intersects.
    assert_eq!(
        desktop.export_scale_for(Rect::new(0.0, 0.0, 400.0, 300.0)),
        2.0
    );
    assert_eq!(
        desktop.export_scale_for(Rect::new(900.0, 0.0, 400.0, 300.0)),
        1.0
    );
    assert_eq!(
        desktop.export_scale_for(Rect::new(400.0, 0.0, 800.0, 300.0)),
        2.0
    );
}
