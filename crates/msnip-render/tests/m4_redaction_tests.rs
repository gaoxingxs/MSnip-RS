use std::sync::Arc;

use msnip_core::{
    AnnotationDocument, PixelSampler, Point, Rect, Rgba, ToolKind,
};
use msnip_render::{
    ExportRequest, NormalizedOrigin, RedactionMask, RedactionOptions, RedactionStyle, RgbaImage,
    apply_redaction_annotations, bake_export_image, build_redaction_annotations, redact_image,
    redact_rgba_in_place, resolve_mask_rect, sample_surrounding_fill_color,
};

fn make_striped_image(w: usize, h: usize) -> RgbaImage {
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            let stripe = (x + y) % 2 == 0;
            if stripe {
                rgba[o..o + 4].copy_from_slice(&[250, 250, 250, 255]);
            } else {
                rgba[o..o + 4].copy_from_slice(&[10, 10, 10, 255]);
            }
        }
    }
    RgbaImage {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba,
    }
}

fn pixel_at(img: &RgbaImage, x: usize, y: usize) -> [u8; 4] {
    let o = (y * img.width + x) * 4;
    [img.rgba[o], img.rgba[o + 1], img.rgba[o + 2], img.rgba[o + 3]]
}

#[test]
fn mosaic_redaction_averages_blocks_and_preserves_outside_and_rounded_corners() {
    let img = make_striped_image(120, 80);
    let mask = RedactionMask::Pixels(Rect::new(20.0, 20.0, 48.0, 32.0));
    let opts = RedactionOptions {
        style: RedactionStyle::Mosaic { block_size: 8 },
        padding_px: 0.0,
        corner_radius_px: 8.0,
    };

    let out = redact_image(&img, &[mask], opts);

    // Interior center pixel is block-averaged (~130 gray) instead of extreme 10/250 stripe.
    let mid = pixel_at(&out, 40, 36);
    assert!(
        (120..=140).contains(&mid[0]) && mid[0] == mid[1] && mid[1] == mid[2],
        "expected averaged mosaic gray, got {mid:?}"
    );
    // Pixels inside the same interior 8x8 block (28..36, 28..36) are uniform.
    let b0 = pixel_at(&out, 28, 28);
    let b1 = pixel_at(&out, 35, 35);
    assert_eq!(b0, b1);

    // Pixel strictly outside the mask is bit-for-bit unchanged.
    assert_eq!(pixel_at(&out, 5, 5), pixel_at(&img, 5, 5));

    // Extreme top-left corner (20, 20) of the mask is outside the r=8 rounded corner arc -> untouched!
    assert_eq!(pixel_at(&out, 20, 20), pixel_at(&img, 20, 20));
}

#[test]
fn solid_redaction_clamps_out_of_bounds_and_supports_padding() {
    let img = make_striped_image(100, 60);
    // Mask extends beyond the right/bottom edges
    let mask = RedactionMask::Pixels(Rect::new(80.0, 40.0, 50.0, 40.0));
    let color = Rgba::new(22, 34, 56, 255);
    let opts = RedactionOptions {
        style: RedactionStyle::Solid { color },
        padding_px: 4.0,
        corner_radius_px: 0.0,
    };

    let resolved = resolve_mask_rect(mask, 100, 60, 4.0).unwrap();
    assert_eq!(resolved, Rect::new(76.0, 36.0, 24.0, 24.0));

    let out = redact_image(&img, &[mask], opts);
    assert_eq!(pixel_at(&out, 76, 36), [22, 34, 56, 255]);
    assert_eq!(pixel_at(&out, 99, 59), [22, 34, 56, 255]);
    // Just outside padding remains untouched
    assert_eq!(pixel_at(&out, 75, 36), pixel_at(&img, 75, 36));
}

#[test]
fn blur_redaction_smooths_high_contrast_interior_without_touching_exterior() {
    let img = make_striped_image(120, 80);
    let mask = RedactionMask::Pixels(Rect::new(30.0, 20.0, 60.0, 40.0));
    let opts = RedactionOptions {
        style: RedactionStyle::Blur { radius: 6 },
        padding_px: 0.0,
        corner_radius_px: 0.0,
    };

    let out = redact_image(&img, &[mask], opts);

    // Contrast inside blurred region drops dramatically from 240 to < 20
    let mut min_r = 255u8;
    let mut max_r = 0u8;
    for y in 26..54 {
        for x in 36..84 {
            let r = pixel_at(&out, x, y)[0];
            min_r = min_r.min(r);
            max_r = max_r.max(r);
        }
    }
    assert!(
        max_r - min_r < 20,
        "expected smooth blurred interior, got range {min_r}..={max_r}"
    );
    assert_eq!(pixel_at(&out, 10, 10), pixel_at(&img, 10, 10));
}

#[test]
fn autofill_samples_robust_median_border_and_ignores_adjacent_masks() {
    let w = 160usize;
    let h = 80usize;
    let bg = [248u8, 242, 230, 255];
    let mut rgba = vec![0u8; w * h * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        *px = bg;
    }

    // Draw bright red "secret text" inside two adjacent boxes
    for y in 24..44 {
        for x in 20..70 {
            let o = (y * w + x) * 4;
            rgba[o..o + 4].copy_from_slice(&[220, 20, 20, 255]);
        }
        for x in 72..122 {
            let o = (y * w + x) * 4;
            rgba[o..o + 4].copy_from_slice(&[20, 20, 220, 255]);
        }
    }
    // Add a few dark outlier pixels along the top edge of box 1 to test median robustness
    for x in 20..26 {
        let o = (23 * w + x) * 4;
        rgba[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
    }

    let sampled = sample_surrounding_fill_color(&rgba, w, h, Rect::new(20.0, 24.0, 50.0, 20.0));
    assert_eq!(sampled, Rgba::new(248, 242, 230, 255));

    let masks = [
        RedactionMask::Pixels(Rect::new(20.0, 24.0, 50.0, 20.0)),
        RedactionMask::Pixels(Rect::new(72.0, 24.0, 50.0, 20.0)),
    ];
    let count = redact_rgba_in_place(
        &mut rgba,
        w,
        h,
        &masks,
        RedactionOptions {
            style: RedactionStyle::AutoFill,
            padding_px: 0.0,
            corner_radius_px: 0.0,
        },
    );
    assert_eq!(count, 2);

    // Both secrets are seamlessly erased to the exact warm cream background!
    for &(tx, ty) in &[(45, 34), (95, 34)] {
        let o = (ty * w + tx) * 4;
        assert_eq!(&rgba[o..o + 4], &bg);
    }
}

#[test]
fn normalized_top_left_and_bottom_left_masks_map_accurately() {
    let mut img = make_striped_image(200, 100);
    let red = Rgba::new(255, 0, 0, 255);
    let blue = Rgba::new(0, 0, 255, 255);

    // TopLeft: y = 0.0..0.2 -> pixel rows 0..20
    redact_rgba_in_place(
        &mut img.rgba,
        img.width,
        img.height,
        &[RedactionMask::normalized(
            Rect::new(0.1, 0.0, 0.3, 0.2),
            NormalizedOrigin::TopLeft,
        )],
        RedactionOptions {
            style: RedactionStyle::Solid { color: red },
            padding_px: 0.0,
            corner_radius_px: 0.0,
        },
    );
    assert_eq!(pixel_at(&img, 40, 10), [255, 0, 0, 255]);
    assert_ne!(pixel_at(&img, 40, 90), [255, 0, 0, 255]);

    // BottomLeft (Apple Vision convention): y = 0.0..0.2 -> pixel rows 80..100
    redact_rgba_in_place(
        &mut img.rgba,
        img.width,
        img.height,
        &[RedactionMask::normalized(
            Rect::new(0.5, 0.0, 0.3, 0.2),
            NormalizedOrigin::BottomLeft,
        )],
        RedactionOptions {
            style: RedactionStyle::Solid { color: blue },
            padding_px: 0.0,
            corner_radius_px: 0.0,
        },
    );
    assert_eq!(pixel_at(&img, 120, 90), [0, 0, 255, 255]);
    assert_ne!(pixel_at(&img, 120, 10), [0, 0, 255, 255]);
}

#[test]
fn redaction_annotations_integrate_with_document_atomic_undo_and_export_baking() {
    let img = make_striped_image(240, 160);
    let masks = [
        RedactionMask::NormalizedTopLeft(Rect::new(0.1, 0.1, 0.35, 0.2)),
        RedactionMask::NormalizedTopLeft(Rect::new(0.5, 0.5, 0.35, 0.2)),
    ];

    // 1) Mosaic annotations
    let mosaic_anns = build_redaction_annotations(
        &masks,
        (img.width, img.height),
        Point::new(10.0, 20.0),
        1.0,
        RedactionOptions {
            style: RedactionStyle::Mosaic { block_size: 8 },
            padding_px: 2.0,
            corner_radius_px: 0.0,
        },
        None,
    );
    assert_eq!(mosaic_anns.len(), 2);
    assert!(mosaic_anns.iter().all(|a| a.source_tool() == ToolKind::Mosaic));

    // 2) Blur annotations
    let blur_anns = build_redaction_annotations(
        &masks,
        (img.width, img.height),
        Point::ZERO,
        1.0,
        RedactionOptions {
            style: RedactionStyle::Blur { radius: 10 },
            padding_px: 0.0,
            corner_radius_px: 0.0,
        },
        None,
    );
    assert_eq!(blur_anns.len(), 2);
    assert!(
        blur_anns
            .iter()
            .all(|a| a.source_tool() == ToolKind::GaussianBlur)
    );

    // 3) AutoFill solid-rect annotations
    let fill_anns = build_redaction_annotations(
        &masks,
        (img.width, img.height),
        Point::ZERO,
        1.0,
        RedactionOptions {
            style: RedactionStyle::AutoFill,
            padding_px: 0.0,
            corner_radius_px: 0.0,
        },
        Some(&img),
    );
    assert_eq!(fill_anns.len(), 2);
    assert!(fill_anns.iter().all(|a| a.source_tool() == ToolKind::Rect));

    // 4) Single atomic undo/redo transaction in AnnotationDocument
    let mut doc = AnnotationDocument::new();
    let added = apply_redaction_annotations(&mut doc, mosaic_anns);
    assert_eq!(added, 2);
    assert_eq!(doc.len(), 2);
    assert!(doc.can_undo());

    // Bake export image with the redaction annotations active
    let sampler = PixelSampler::from_rgba(
        img.width,
        img.height,
        img.width * 4,
        Arc::from(img.rgba.clone()),
    );
    let req = ExportRequest::simple(
        &sampler,
        Rect::new(0.0, 0.0, img.width as f64, img.height as f64),
        1.0,
        doc.objects(),
    );
    let baked = bake_export_image(&req).expect("bake with redaction annotations");
    assert_eq!(baked.width, img.width);
    assert_eq!(baked.height, img.height);

    // Single undo removes ALL 2 redaction annotations at once!
    assert!(doc.undo());
    assert!(doc.is_empty());
    assert!(doc.can_redo());

    // Single redo brings ALL 2 back!
    assert!(doc.redo());
    assert_eq!(doc.len(), 2);
}
