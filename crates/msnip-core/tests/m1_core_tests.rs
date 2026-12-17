use std::collections::HashMap;
use std::sync::Arc;

use msnip_core::*;

#[test]
fn annotation_hit_test_and_direct_grab_policy() {
    let style = AnnotationStyle::default();
    let rect_ann = Annotation::new(
        AnnotationPayload::Rect(Rect::new(100.0, 100.0, 120.0, 80.0)),
        style,
    );
    assert!(!rect_ann.is_trivial());
    assert!(rect_ann.hit_test(Point::new(100.0, 140.0), 6.0));
    assert!(!rect_ann.hit_test(Point::new(160.0, 140.0), 6.0));
    // Selected rect can be dragged from anywhere inside its bounding box
    assert!(rect_ann.hit_move_target(Point::new(160.0, 140.0), true, 7.0));

    // PixPin-style direct grab rules
    assert!(rect_ann.can_directly_grab(Some(ToolKind::Arrow), false, false));
    assert!(!rect_ann.can_directly_grab(Some(ToolKind::Pen), false, false));
    assert!(!rect_ann.can_directly_grab(Some(ToolKind::Eraser), true, true));

    // Underlying mosaic only grabs when mosaic tool is active or already selected
    let mosaic = Annotation::new(
        AnnotationPayload::Mosaic(Rect::new(10.0, 10.0, 80.0, 50.0)),
        style,
    );
    assert!(!mosaic.can_directly_grab(Some(ToolKind::Rect), false, false));
    assert!(mosaic.can_directly_grab(Some(ToolKind::Mosaic), false, false));
    assert!(mosaic.can_directly_grab(Some(ToolKind::Rect), true, false));
}

#[test]
fn annotation_secondary_editing_handles_and_resize() {
    let style = AnnotationStyle::default();
    let rect_ann = Annotation::new(
        AnnotationPayload::Rect(Rect::new(50.0, 50.0, 100.0, 60.0)),
        style,
    );
    assert_eq!(rect_ann.editable_handles().len(), 8);
    assert_eq!(
        rect_ann.hit_editable_handle(Point::new(50.0, 50.0), 9.0),
        Some(AnnotationHandle::TopLeft)
    );
    // Center reserve prevents small box from hijacking drag-move
    assert_eq!(
        rect_ann.hit_editable_handle(Point::new(100.0, 80.0), 9.0),
        None
    );

    // Corner resize with Shift constrains to square
    let sq = Annotation::resized(
        &rect_ann,
        AnnotationHandle::BottomRight,
        Point::new(200.0, 110.0),
        true,
        6.0,
        None,
    );
    if let AnnotationPayload::Rect(r) = sq.payload {
        assert!((r.width - r.height).abs() < 0.01);
        assert!((r.width - 150.0).abs() < 0.01);
    } else {
        panic!("expected rect");
    }

    // Arrow endpoint resize with Shift snaps to 45° multiples
    let arrow = Annotation::new(
        AnnotationPayload::Arrow {
            from: Point::new(100.0, 100.0),
            to: Point::new(200.0, 100.0),
        },
        style,
    );
    let snapped = Annotation::resized(
        &arrow,
        AnnotationHandle::EndPoint,
        Point::new(200.0, 195.0),
        true,
        6.0,
        None,
    );
    if let AnnotationPayload::Arrow { from, to } = snapped.payload {
        let angle = (to.y - from.y).atan2(to.x - from.x).to_degrees();
        assert!((angle - 45.0).abs() < 0.5, "got {angle}");
    } else {
        panic!("expected arrow");
    }

    // Step badge radius scaling
    let step = Annotation::new(
        AnnotationPayload::Step {
            center: Point::new(100.0, 100.0),
            tail: Some(Point::new(160.0, 100.0)),
            number: 1,
        },
        style,
    );
    let bigger = Annotation::resized(
        &step,
        AnnotationHandle::StepRadius,
        Point::new(70.0, 100.0),
        false,
        6.0,
        None,
    );
    assert!(bigger.style.line_width > step.style.line_width);

    // Text proportional scaling anchors opposite corner
    let txt = Annotation::new(
        AnnotationPayload::Text {
            origin: Point::new(100.0, 100.0),
            content: "Hello".into(),
            measured_size: Size::new(80.0, 24.0),
        },
        style,
    );
    let scaled_txt = Annotation::resized(
        &txt,
        AnnotationHandle::BottomRight,
        Point::new(260.0, 148.0),
        false,
        6.0,
        None,
    );
    assert!(scaled_txt.style.font_size > txt.style.font_size);
}

#[test]
fn document_cow_undo_transactions_and_clone_cascade() {
    let mut doc = AnnotationDocument::new();
    let style = AnnotationStyle::default();

    // Push 110 items -> undo stack caps cleanly at 100
    for i in 0..110 {
        doc.append(Annotation::new(
            AnnotationPayload::Step {
                center: Point::new(20.0 + i as f64, 20.0),
                tail: None,
                number: doc.next_step_number(),
            },
            style,
        ));
    }
    assert_eq!(doc.len(), 110);
    assert_eq!(doc.next_step_number(), 111);

    let mut undone = 0;
    while doc.undo() {
        undone += 1;
    }
    assert_eq!(undone, AnnotationDocument::MAX_HISTORY);
    assert_eq!(doc.len(), 10);
    assert!(doc.redo());
    assert_eq!(doc.len(), 11);

    // Duplicate step auto-increments step number & clamps inside bounds
    let dup_idx = doc
        .duplicate(
            0,
            Point::new(500.0, 500.0),
            Some(Rect::new(0.0, 0.0, 200.0, 200.0)),
        )
        .unwrap();
    if let AnnotationPayload::Step { number, center, .. } = doc.objects()[dup_idx].payload {
        assert_eq!(number, 12);
        assert!(center.x <= 200.0 && center.y <= 200.0);
    } else {
        panic!("expected step");
    }

    // Transaction rollback restores state cleanly
    let before_len = doc.len();
    doc.begin_transaction();
    doc.update_without_history(0, |a| a.translate(40.0, 40.0));
    doc.rollback_transaction();
    assert_eq!(doc.len(), before_len);
    if let AnnotationPayload::Step { center, .. } = doc.objects()[0].payload {
        assert!((center.x - 20.0).abs() < 0.01);
    }
}

#[test]
fn segmented_eraser_splits_pen_and_removes_rect() {
    let mut doc = AnnotationDocument::new();
    let style = AnnotationStyle::default();

    // Long horizontal pen stroke from x=0 to x=200
    doc.append(Annotation::new(
        AnnotationPayload::Pen {
            points: vec![Point::new(0.0, 50.0), Point::new(200.0, 50.0)],
        },
        style,
    ));
    // Structured rect at y=150
    doc.append(Annotation::new(
        AnnotationPayload::Rect(Rect::new(80.0, 140.0, 40.0, 30.0)),
        style,
    ));

    // Swipe vertically through middle of pen stroke (x=100, y=30..70)
    doc.begin_transaction();
    let changed = doc.erase_along_segment(Point::new(100.0, 30.0), Point::new(100.0, 70.0), 10.0);
    doc.commit_transaction(changed);
    assert!(changed);
    // Pen split into 2 segments + 1 untouched rect = 3 objects
    assert_eq!(doc.len(), 3);

    // One undo restores original single pen stroke + rect
    assert!(doc.undo());
    assert_eq!(doc.len(), 2);

    // Erase rect edge -> whole rect removed
    doc.begin_transaction();
    let hit_rect =
        doc.erase_along_segment(Point::new(80.0, 155.0), Point::new(82.0, 155.0), 8.0);
    doc.commit_transaction(hit_rect);
    assert!(hit_rect);
    assert_eq!(doc.len(), 1);
}

#[test]
fn color_formats_and_canvas_shortcut_swap() {
    let c = Rgba::new(255, 59, 48, 255);
    assert_eq!(c.formatted(ColorCopyFormat::Hex), "#FF3B30");
    assert_eq!(c.formatted(ColorCopyFormat::Rgb), "rgb(255, 59, 48)");
    assert_eq!(Rgba::parse_color_string("#FF3B30"), Some(c));
    assert_eq!(Rgba::parse_color_string("#f0a"), Some(Rgba::new(255, 0, 170, 255)));
    assert_eq!(Rgba::parse_color_string("rgb(12, 34, 56)"), Some(Rgba::new(12, 34, 56, 255)));

    let (h, s, v) = ColorCopyFormat::rgb_to_hsv(52, 199, 89);
    let back = ColorCopyFormat::hsv_to_rgb(h as f64, s as f64 / 100.0, v as f64 / 100.0);
    assert!((back.r() as i32 - 52).abs() <= 3);
    assert!((back.g() as i32 - 199).abs() <= 3);
    assert!((back.b() as i32 - 89).abs() <= 3);

    // Binding Rect to "a" (default for Arrow) auto-swaps Arrow to "r"
    let mut map = HashMap::new();
    let swapped = CanvasAction::bind_key("a", CanvasAction::Rect, &mut map);
    assert_eq!(swapped, Some(CanvasAction::Arrow));
    assert_eq!(CanvasAction::resolve_action("a", &map), Some(CanvasAction::Rect));
    assert_eq!(CanvasAction::resolve_action("r", &map), Some(CanvasAction::Arrow));
}

#[test]
fn watermark_template_and_toolbar_layout() {
    // Watermark 1..=100 logarithmic level roundtrip
    for lvl in [1, 20, 40, 75, 100] {
        let scale = CaptureWatermarkConfig::size_scale_for_level(lvl);
        let back = CaptureWatermarkConfig::size_level_for_scale(scale);
        assert!((back - lvl).abs() <= 1, "lvl={lvl}, scale={scale}, back={back}");
    }
    let wm = CaptureWatermarkConfig {
        text: "  ".into(),
        include_date: true,
        ..Default::default()
    };
    assert_eq!(wm.resolved_text(Some((2026, 12, 17))), "MSnip · 2026.12.17");

    // Save filename template + sanitization
    let ts = TimestampParts {
        year: 2026,
        month: 12,
        day: 17,
        hour: 19,
        minute: 30,
        second: 5,
        millis: 42,
    };
    let rendered = SaveFilenameTemplate::render(
        "Cap/{date}_{w}x{h}",
        ts,
        Some(1920),
        Some(1080),
        "png",
        true,
    );
    assert_eq!(rendered, "Cap-20261217_1920x1080-042.png");

    // Toolbar obstacle avoidance
    let safe = Rect::new(0.0, 0.0, 1440.0, 900.0);
    let sel = Rect::new(300.0, 200.0, 500.0, 320.0);
    let mut layout = OverlayToolbarLayout::new(sel, Size::new(34.0, 110.0), safe);
    let bar_origin = layout.automatic_origin(Size::new(480.0, 34.0), true);
    assert!(bar_origin.y >= sel.max_y());
    layout
        .obstacles
        .push(Rect::from_origin_size(bar_origin, Size::new(480.0, 34.0)));
    let pills = layout.pills();
    assert!(safe.contains_rect(pills));
}

#[test]
fn visual_panel_detector_finds_sidebar_and_modal() {
    let (w, h) = (800usize, 600usize);
    let mut buf = vec![0u8; w * h * 4];
    let fill = |px: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 4]| {
        for y in y0..y1 {
            for x in x0..x1 {
                let o = (y * w + x) * 4;
                px[o..o + 4].copy_from_slice(&c);
            }
        }
    };
    // Light host window background
    fill(&mut buf, 0, 0, w, h, [242, 244, 248, 255]);
    // Left sidebar panel: x=0..220, y=0..600
    fill(&mut buf, 0, 0, 220, 600, [28, 32, 42, 255]);
    // Centered modal dialog: x=300..660, y=140..440
    fill(&mut buf, 300, 140, 660, 440, [255, 255, 255, 255]);
    fill(&mut buf, 300, 140, 660, 142, [80, 90, 110, 255]);
    fill(&mut buf, 300, 438, 660, 440, [80, 90, 110, 255]);
    fill(&mut buf, 300, 140, 302, 440, [80, 90, 110, 255]);
    fill(&mut buf, 658, 140, 660, 440, [80, 90, 110, 255]);

    let sampler = PixelSampler::from_rgba(w, h, w * 4, Arc::from(buf));
    let bounds = Rect::new(0.0, 0.0, w as f64, h as f64);

    let sidebar = VisualDetector::enclosing_panel(Point::new(100.0, 300.0), bounds, &sampler, 1.0, &[]);
    assert!(sidebar.is_some(), "should detect left sidebar");
    let sb = sidebar.unwrap();
    assert!((sb.width - 220.0).abs() <= 4.0, "got {sb:?}");

    let modal = VisualDetector::enclosing_panel(Point::new(480.0, 280.0), bounds, &sampler, 1.0, &[]);
    assert!(modal.is_some(), "should detect centered modal dialog");
    let m = modal.unwrap();
    assert!((m.width - 360.0).abs() <= 6.0 && (m.height - 300.0).abs() <= 6.0, "got {m:?}");
}

#[test]
fn clipboard_projection_policy_cross_platform() {
    assert_eq!(
        ClipboardTerminalAdapter::projection_mode(
            Some("org.kde.konsole"),
            true,
            EditorFocusClassification::Indeterminate,
        ),
        ClipboardProjectionMode::TerminalImageAndPath
    );
    assert_eq!(
        ClipboardTerminalAdapter::projection_mode(
            Some("org.kde.dolphin"),
            true,
            EditorFocusClassification::Indeterminate,
        ),
        ClipboardProjectionMode::ImageAndFileUrl
    );
    assert_eq!(
        ClipboardTerminalAdapter::projection_mode(
            Some("code"),
            true,
            EditorFocusClassification::NonTerminalInput,
        ),
        ClipboardProjectionMode::ImageOnly
    );
    assert_eq!(
        ClipboardTerminalAdapter::projection_mode(
            Some("code"),
            true,
            EditorFocusClassification::Terminal,
        ),
        ClipboardProjectionMode::TerminalImageAndPath
    );
    assert_eq!(
        ClipboardTerminalAdapter::projection_mode(
            Some("org.kde.konsole"),
            false,
            EditorFocusClassification::Indeterminate,
        ),
        ClipboardProjectionMode::ImageOnly
    );
}
