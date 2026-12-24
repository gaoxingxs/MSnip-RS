use std::sync::Arc;

use msnip_core::*;
use msnip_render::*;

fn make_test_sampler(w: usize, h: usize) -> PixelSampler {
    let mut px = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            let checker = ((x / 16) + (y / 16)) % 2 == 0;
            if checker {
                px[o..o + 4].copy_from_slice(&[240, 244, 250, 255]);
            } else {
                px[o..o + 4].copy_from_slice(&[34, 42, 58, 255]);
            }
        }
    }
    PixelSampler::from_rgba(w, h, w * 4, Arc::from(px))
}

#[test]
fn bake_all_11_annotation_types_and_encode_formats() {
    let sampler = make_test_sampler(640, 480);
    let mut doc = AnnotationDocument::new();
    let style = AnnotationStyle::default();

    doc.append(Annotation::new(
        AnnotationPayload::Rect(Rect::new(40.0, 40.0, 120.0, 80.0)),
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Ellipse(Rect::new(200.0, 40.0, 100.0, 70.0)),
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Arrow {
            from: Point::new(60.0, 160.0),
            to: Point::new(220.0, 200.0),
        },
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Line {
            from: Point::new(60.0, 220.0),
            to: Point::new(220.0, 220.0),
        },
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Pen {
            points: vec![
                Point::new(50.0, 260.0),
                Point::new(90.0, 280.0),
                Point::new(140.0, 250.0),
            ],
        },
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Highlighter {
            points: vec![Point::new(260.0, 160.0), Point::new(400.0, 160.0)],
        },
        AnnotationStyle {
            color: ANNOTATION_PRESET_COLORS[2],
            ..style
        },
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Step {
            center: Point::new(360.0, 80.0),
            tail: Some(Point::new(430.0, 120.0)),
            number: 1,
        },
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Mosaic(Rect::new(300.0, 220.0, 120.0, 80.0)),
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::GaussianBlur(Rect::new(440.0, 220.0, 120.0, 80.0)),
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Spotlight(Rect::new(35.0, 35.0, 130.0, 90.0)),
        style,
    ));
    doc.append(Annotation::new(
        AnnotationPayload::Text {
            origin: Point::new(60.0, 340.0),
            content: "MSnip-RS 标注测试".into(),
            measured_size: measure_text("MSnip-RS 标注测试", 18.0, true),
        },
        AnnotationStyle {
            text_capsule: true,
            ..style
        },
    ));

    let req = ExportRequest {
        sampler: &sampler,
        selection: Rect::new(20.0, 20.0, 580.0, 420.0),
        image_scale: 1.0,
        annotations: doc.objects(),
        corner_radius_pt: 16.0,
        backdrop_style: BackdropStyle::None,
        backdrop_aspect_ratio: BackdropAspectRatio::Auto,
        watermark_style: WatermarkStyle::Corner,
        watermark_text: "MSnip-RS",
        watermark_opacity: 0.78,
        watermark_size_scale: 1.0,
    };

    let baked = bake_export_image(&req).expect("bake should succeed");
    assert_eq!(baked.width, 580);
    assert_eq!(baked.height, 420);
    // Top-left corner (0,0) clipped transparent by corner_radius=16
    assert_eq!(baked.rgba[3], 0);
    // Center pixel remains opaque
    let mid = ((baked.height / 2) * baked.width + baked.width / 2) * 4;
    assert_eq!(baked.rgba[mid + 3], 255);

    for fmt in CaptureExportFormat::ALL {
        let (bytes, actual) = encode_with_fallback(&baked, fmt, false).expect("encode");
        assert_eq!(actual, fmt);
        assert!(bytes.len() > 64, "encoded {fmt:?} too small");
    }

    // 1x downscale on 2x image halves dimensions
    let mut retina = baked.clone();
    retina.scale_factor = 2.0;
    let (png_1x, _) = encode_with_fallback(&retina, CaptureExportFormat::Png, true).unwrap();
    let dec = png::Decoder::new(png_1x.as_slice());
    let reader = dec.read_info().unwrap();
    assert_eq!(reader.info().width, 290);
    assert_eq!(reader.info().height, 210);

    purge_text_caches();
}

#[test]
fn backdrop_beautifier_aspect_ratio_and_lossless_transforms() {
    let sampler = make_test_sampler(400, 300);
    let mut req = ExportRequest::simple(&sampler, Rect::new(50.0, 50.0, 200.0, 150.0), 1.0, &[]);
    req.backdrop_style = BackdropStyle::OceanAurora;
    req.backdrop_aspect_ratio = BackdropAspectRatio::Ratio16x9;
    req.watermark_style = WatermarkStyle::Tiled;
    req.watermark_text = "CONFIDENTIAL";

    let baked = bake_export_image(&req).expect("backdrop bake");
    assert!(baked.width > 200 && baked.height > 150);
    let ratio = baked.width as f64 / baked.height as f64;
    assert!((ratio - 16.0 / 9.0).abs() < 0.05, "got ratio {ratio}");

    // Lossless CW -> CCW roundtrip is bit-exact
    let cw = baked.rotate_cw90();
    assert_eq!(cw.width, baked.height);
    assert_eq!(cw.height, baked.width);
    let back = cw.rotate_ccw90();
    assert_eq!(back, baked);

    // Double horizontal flip is bit-exact
    let flipped = baked.flip_horizontal().flip_horizontal();
    assert_eq!(flipped, baked);
}

#[test]
fn color_and_text_pin_cards_and_thumbnail_roundtrip() {
    let color_card = render_color_pin_card(Rgba::new(79, 144, 255, 255), 2.0).unwrap();
    assert_eq!(color_card.width, 448);
    assert_eq!(color_card.height, 184);

    assert!(looks_like_code("fn main() { println!(\"hi\"); }"));
    assert!(!looks_like_code("明天下午三点开会，记得带上设计稿。"));

    let note_card = render_text_pin_card("fn hello() -> i32 {\n    42\n}", 2.0).unwrap();
    assert!(note_card.width >= 480 && note_card.height >= 120);

    let thumb = make_thumbnail(&note_card, 212, 124);
    let png = encode_png_bytes(&thumb).unwrap();
    let decoded = decode_png_rgba_bytes(&png).unwrap();
    assert_eq!(decoded.width, thumb.width);
    assert_eq!(decoded.height, thumb.height);
}

#[test]
fn hidpi_logical_selection_and_annotations_scale_to_pixels() {
    // Build a sampler whose RGB encodes its own pixel coordinates.
    let (sw, sh) = (240usize, 160usize);
    let mut px = vec![0u8; sw * sh * 4];
    for y in 0..sh {
        for x in 0..sw {
            let o = (y * sw + x) * 4;
            px[o] = x as u8;
            px[o + 1] = y as u8;
            px[o + 2] = 180;
            px[o + 3] = 255;
        }
    }
    let sampler = PixelSampler::from_rgba(sw, sh, sw * 4, Arc::from(px));

    // Selection is in logical points; image_scale 2 turns 50x30 pt into 100x60 px.
    let req = ExportRequest::simple(&sampler, Rect::new(10.0, 5.0, 50.0, 30.0), 2.0, &[]);
    let baked = bake_export_image(&req).expect("bake on 2x display");
    assert_eq!((baked.width, baked.height), (100, 60));
    assert_eq!(baked.scale_factor, 2.0);
    assert_eq!(&baked.rgba[0..3], &[20, 10, 180]);
    let last = ((baked.height - 1) * baked.width + (baked.width - 1)) * 4;
    assert_eq!(&baked.rgba[last..last + 3], &[119, 69, 180]);

    // Annotations use the same pixel coordinate space as the selection.
    let mut doc = AnnotationDocument::new();
    doc.append(Annotation::new(
        AnnotationPayload::Rect(Rect::new(10.0, 5.0, 50.0, 30.0)),
        AnnotationStyle {
            color: Rgba::new(255, 0, 0, 255),
            line_width: 6.0,
            ..AnnotationStyle::default()
        },
    ));
    let req = ExportRequest::simple(
        &sampler,
        Rect::new(10.0, 5.0, 50.0, 30.0),
        2.0,
        doc.objects(),
    );
    let baked = bake_export_image(&req).expect("bake annotations on 2x display");
    let border = ((baked.height / 2) * baked.width) * 4;
    assert!(
        baked.rgba[border] > 180 && baked.rgba[border + 1] < 140,
        "expected red annotation stroke on selection border, got {:?}",
        &baked.rgba[border..border + 4]
    );
    let center = ((baked.height / 2) * baked.width + baked.width / 2) * 4;
    assert!(
        baked.rgba[center + 1] > 10,
        "center should keep underlying image green channel"
    );
    purge_text_caches();
}
