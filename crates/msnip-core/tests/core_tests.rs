//! 1:1 unit tests ported from `SnapGlideTests.swift` and `AutoSnapPolicyTests.swift`,
//! plus `VisualDetector`, `PixelCaliper`, and `GeekPalette` verification.

use std::sync::Arc;

use msnip_core::{
    AutoSnapHierarchy, AutoSnapHoverDwell, AutoSnapPolicy, AutoSnapStickyTrail, GeekPalette,
    Geometry, PixelCaliper, PixelSampler, Point, Rect, ResizeHandle, Size, SnapCacheEntry,
    SnapGlide, SnapGlideKind, SnapSpring, SurfaceStyle, VisualDetector,
};

#[test]
fn snap_glide_and_spring_parity() {
    let a = Rect::new(100.0, 100.0, 90.0, 30.0);
    let b = Rect::new(200.0, 100.0, 90.0, 30.0);
    let panel = Rect::new(80.0, 80.0, 420.0, 300.0);
    let window = Rect::new(0.0, 0.0, 1400.0, 900.0);

    let hover_ab = SnapGlide::duration(a, b, SnapGlideKind::Hover, false, 0.0);
    assert!(hover_ab.is_some_and(|d| (0.04..=0.07).contains(&d)));
    assert_eq!(
        SnapGlide::duration(a, b, SnapGlideKind::Hover, false, 800.0),
        None
    );
    assert!(SnapGlide::duration(a, panel, SnapGlideKind::Hover, false, 0.0).is_some());
    assert_eq!(
        SnapGlide::duration(a, b, SnapGlideKind::Hover, true, 0.0),
        None
    );
    assert_eq!(
        SnapGlide::duration(a, a.offset_by(1.0, 0.0), SnapGlideKind::Hover, false, 0.0),
        None
    );
    assert_eq!(
        SnapGlide::duration(a, a.offset_by(900.0, 0.0), SnapGlideKind::Hover, false, 0.0),
        None
    );
    assert_eq!(
        SnapGlide::duration(a, window, SnapGlideKind::Hover, false, 0.0),
        None
    );
    assert!(SnapGlide::duration(a, window, SnapGlideKind::TierChange, false, 900.0).is_some());
    assert_eq!(
        SnapGlide::duration(Rect::ZERO, a, SnapGlideKind::Hover, false, 0.0),
        None
    );

    let near = SnapGlide::duration(a, b, SnapGlideKind::Hover, false, 0.0).unwrap();
    let far = SnapGlide::duration(a, a.offset_by(600.0, 0.0), SnapGlideKind::Hover, false, 0.0)
        .unwrap();
    assert!(near < far && far <= 0.07);

    assert_eq!(SnapGlide::frame(a, b, 0.0), a);
    assert_eq!(SnapGlide::frame(a, b, 1.0), b);
    assert_eq!(SnapGlide::frame(a, b, 1.3), b);
    let xs: Vec<f64> = (0..=10)
        .map(|i| SnapGlide::frame(a, b, i as f64 * 0.1).min_x())
        .collect();
    assert!(xs.windows(2).all(|w| w[0] <= w[1]));
    assert!(SnapGlide::frame(a, b, 0.5).min_x() - a.min_x() > (b.min_x() - a.min_x()) * 0.8);
    let mid = SnapGlide::frame(a, panel, 0.4);
    assert!(mid.contains_rect(a) && panel.contains_rect(mid));

    // Critically damped spring: refresh-rate independent (2 steps @ 120Hz == 1 step @ 60Hz)
    let mut spring120 = SnapSpring::new(a);
    let mut spring60 = SnapSpring::new(a);
    for _ in 0..2 {
        spring120.step(b, 1.0 / 120.0, 44.0);
    }
    spring60.step(b, 1.0 / 60.0, 44.0);
    assert!((spring120.rect.min_x() - spring60.rect.min_x()).abs() < 0.01);
    assert!((spring120.v_min_x - spring60.v_min_x).abs() < 0.05);

    // Zero overshoot & finite-frame settle
    let mut prev_min_x = a.min_x();
    let mut settled = false;
    let mut s = SnapSpring::new(a);
    for _ in 0..60 {
        let moving = s.step(window, 1.0 / 120.0, 44.0);
        assert!(s.rect.min_x() <= prev_min_x + 0.001 && s.rect.min_x() >= window.min_x() - 0.001);
        prev_min_x = s.rect.min_x();
        if !moving {
            settled = true;
            break;
        }
    }
    assert!(settled && s.rect == window);

    // Mid-flight retarget keeps positive velocity & valid dimensions
    let mut mid_retarget = SnapSpring::new(a);
    for _ in 0..4 {
        mid_retarget.step(b, 1.0 / 120.0, 44.0);
    }
    assert!(mid_retarget.v_min_x > 0.0);
    mid_retarget.step(panel, 1.0 / 120.0, 44.0);
    assert!(mid_retarget.rect.width > 0.0 && mid_retarget.rect.height > 0.0);
}

#[test]
fn hud_pill_four_way_avoidance() {
    let screen = Rect::new(0.0, 0.0, 1512.0, 982.0);
    let pill = Size::new(176.0, 21.0);

    let mid_box = Rect::new(300.0, 200.0, 90.0, 30.0);
    let mid_pill = Rect::from_origin_size(
        Geometry::hud_pill_origin(pill, mid_box, screen, &[], 8.0, 8.0, 7.0),
        pill,
    );
    assert!(mid_pill.max_y() <= mid_box.min_y() && !mid_pill.intersects(mid_box));

    let top_tiny = Rect::new(120.0, 4.0, 48.0, 24.0);
    let top_pill = Rect::from_origin_size(
        Geometry::hud_pill_origin(pill, top_tiny, screen, &[], 8.0, 8.0, 7.0),
        pill,
    );
    assert!(top_pill.min_y() >= top_tiny.max_y() && !top_pill.intersects(top_tiny));

    let under_notch = Rect::new(680.0, 40.0, 110.0, 32.0);
    let notch_pill = Rect::from_origin_size(
        Geometry::hud_pill_origin(pill, under_notch, screen, &[], 41.0, 8.0, 7.0),
        pill,
    );
    assert!(notch_pill.min_y() >= under_notch.max_y() && !notch_pill.intersects(under_notch));

    let left_sidebar = Rect::new(0.0, 0.0, 180.0, 982.0);
    let left_pill = Rect::from_origin_size(
        Geometry::hud_pill_origin(pill, left_sidebar, screen, &[], 8.0, 8.0, 7.0),
        pill,
    );
    assert!(left_pill.min_x() >= left_sidebar.max_x() && !left_pill.intersects(left_sidebar));

    let bottom_small = Rect::new(300.0, 920.0, 80.0, 36.0);
    let toolbar_above = Rect::new(160.0, 872.0, 340.0, 38.0);
    let small_pill = Size::new(76.0, 21.0);
    let dodge_pill = Rect::from_origin_size(
        Geometry::hud_pill_origin(small_pill, bottom_small, screen, &[toolbar_above], 8.0, 8.0, 7.0),
        small_pill,
    );
    assert!(!dodge_pill.intersects(bottom_small) && !dodge_pill.intersects(toolbar_above));

    let fs_pill = Rect::from_origin_size(
        Geometry::hud_pill_origin(pill, screen, screen, &[], 41.0, 8.0, 7.0),
        pill,
    );
    assert!(fs_pill.min_x() >= 8.0 && fs_pill.min_y() >= 41.0 && screen.contains_rect(fs_pill));
}

#[test]
fn auto_snap_policy_and_sticky_trail_parity() {
    let window = Rect::new(0.0, 0.0, 800.0, 600.0);
    let panel = Rect::new(100.0, 100.0, 400.0, 120.0);
    let a = Rect::new(120.0, 130.0, 100.0, 40.0);
    let b = Rect::new(230.0, 130.0, 100.0, 40.0);
    let in_a = Point::new(219.0, 150.0);
    let in_b = Point::new(236.0, 150.0);
    let overlapping = Rect::new(200.0, 125.0, 60.0, 50.0);

    assert!(!AutoSnapPolicy::fast_cache_may_replace(Some(b), Some(panel), in_b));
    assert!(!AutoSnapPolicy::fast_cache_may_replace(Some(b), Some(overlapping), in_b));
    assert!(!AutoSnapPolicy::fast_cache_may_replace(Some(b), Some(b), in_b));
    assert!(AutoSnapPolicy::fast_cache_may_replace(Some(window), Some(b), in_b));
    assert!(AutoSnapPolicy::fast_cache_may_replace(Some(a), Some(panel), in_b));
    assert!(AutoSnapPolicy::fast_cache_may_replace(None, None, in_b));

    assert!(!AutoSnapPolicy::refined_result_may_apply(a, in_a, Some(in_b), Some(b)));
    assert!(AutoSnapPolicy::refined_result_may_apply(b, in_b, Some(in_b), Some(panel)));
    assert!(AutoSnapPolicy::refined_result_may_apply(panel, in_b, Some(in_b), Some(b)));
    assert!(!AutoSnapPolicy::refined_result_may_apply(
        panel,
        Point::new(236.0, 140.0),
        Some(in_b),
        Some(b)
    ));
    assert!(!AutoSnapPolicy::refined_result_may_apply(a, in_a, None, None));

    let stale = SnapCacheEntry::new(overlapping, false);
    let keep_a = SnapCacheEntry::new(a, true);
    let pool = [stale, keep_a, SnapCacheEntry::new(panel, false)];
    let merged = AutoSnapPolicy::merge_verified_cache(
        &pool,
        &[SnapCacheEntry::new(b, true), SnapCacheEntry::new(panel, false)],
        Some(in_b),
        120,
    );
    assert!(!merged.contains(&stale));
    assert!(merged.contains(&keep_a));
    assert_eq!(
        merged.iter().map(|e| e.rect).collect::<Vec<_>>(),
        vec![a, b, panel]
    );

    // Sticky trail stability
    let settings_win = Rect::new(288.0, 168.0, 740.0, 626.0);
    let group = Rect::new(540.0, 232.0, 468.0, 320.0);
    let dot = Rect::new(685.0, 300.0, 26.0, 26.0);
    let mut trail = AutoSnapStickyTrail::default();
    assert_eq!(
        trail
            .resolve(AutoSnapHierarchy::new(&[settings_win], None, &[]), Point::new(640.0, 200.0))
            .preferred_rect(),
        Some(settings_win)
    );
    assert_eq!(
        trail
            .resolve(
                AutoSnapHierarchy::new(&[group, settings_win], None, &[]),
                Point::new(640.0, 366.0)
            )
            .preferred_rect(),
        Some(group)
    );
    let flipped = trail.resolve(
        AutoSnapHierarchy::new(&[settings_win], None, &[]),
        Point::new(640.0, 410.0),
    );
    assert_eq!(flipped.preferred_rect(), Some(group));
    assert_eq!(flipped.rects(), &[group, settings_win]);
    assert_eq!(
        trail
            .resolve(
                AutoSnapHierarchy::new(&[dot, group, settings_win], None, &[]),
                Point::new(698.0, 313.0)
            )
            .preferred_rect(),
        Some(dot)
    );
    assert_eq!(
        trail
            .resolve(AutoSnapHierarchy::new(&[settings_win], None, &[]), Point::new(760.0, 313.0))
            .preferred_rect(),
        Some(group)
    );

    // Hover dwell replay
    let mut dwell = AutoSnapHoverDwell::default();
    let mut visible = Vec::new();
    let mut probe = |target: Rect, pt: Point, ms: i32| {
        dwell.moved(pt, visible.last().copied());
        if dwell.remaining_delay(target, visible.last().copied(), pt, ms as f64 / 1000.0) == 0.0
            && visible.last().copied() != Some(target)
        {
            visible.push(target);
        }
    };
    let blank = Point::new(180.0, 190.0);
    let mid_a = Point::new(a.mid_x(), a.mid_y());
    probe(panel, blank, 0);
    probe(a, mid_a, 5);
    probe(panel, blank, 17);
    assert_eq!(visible, vec![panel]);
    assert!(!dwell.is_pending());

    // Sibling item detection
    let win_sz = Size::new(1316.0, 679.0);
    let chat_rows = [
        Rect::new(180.0, 120.0, 448.0, 62.0),
        Rect::new(180.0, 182.0, 448.0, 62.0),
        Rect::new(180.0, 244.0, 448.0, 62.0),
    ];
    assert_eq!(
        AutoSnapPolicy::sibling_item_mask(&chat_rows, win_sz),
        vec![true, true, true]
    );
}

#[test]
fn visual_detector_and_pixel_caliper_on_synthetic_ui() {
    let w = 400usize;
    let h = 300usize;
    let mut pixels = vec![0u8; w * h * 4];
    // Fill dark background #111317
    for px in pixels.chunks_exact_mut(4) {
        px.copy_from_slice(&[0x11, 0x13, 0x17, 0xFF]);
    }
    // Draw a crisp card at (60, 50, 240, 160) in #252A34 with #4F90FF border
    for y in 50..210 {
        for x in 60..300 {
            let is_border = x == 60 || x == 299 || y == 50 || y == 209;
            let o = (y * w + x) * 4;
            if is_border {
                pixels[o..o + 4].copy_from_slice(&[0x4F, 0x90, 0xFF, 0xFF]);
            } else {
                pixels[o..o + 4].copy_from_slice(&[0x25, 0x2A, 0x34, 0xFF]);
            }
        }
    }
    let sampler = PixelSampler::from_rgba(w, h, w * 4, Arc::from(pixels));

    let caliper = PixelCaliper::measure(150, 120, &sampler, 26, 22).unwrap();
    assert!(caliper.hit_left && caliper.hit_right && caliper.hit_top && caliper.hit_bottom);
    assert_eq!(caliper.left_px, 61);
    assert_eq!(caliper.right_px, 298);
    assert_eq!(caliper.top_px, 51);
    assert_eq!(caliper.bottom_px, 208);

    let rects = VisualDetector::detect_visual_rects(
        Point::new(150.0, 120.0),
        Rect::new(0.0, 0.0, w as f64, h as f64),
        &sampler,
        1.0,
    );
    assert!(
        rects
            .iter()
            .any(|r| (r.x - 60.0).abs() <= 2.0
                && (r.y - 50.0).abs() <= 2.0
                && (r.width - 240.0).abs() <= 4.0
                && (r.height - 160.0).abs() <= 4.0),
        "expected detected card near (60, 50, 240, 160), got {rects:?}"
    );
}

#[test]
fn resize_handle_and_palette_tokens() {
    let r = Rect::new(100.0, 100.0, 200.0, 100.0);
    let resized = ResizeHandle::BottomRight.resized_rect(r, Point::new(40.0, 10.0), 4.0, true);
    assert!((resized.width / resized.height - 2.0).abs() < 1e-6);

    let dark_classic = GeekPalette::resolve(true, SurfaceStyle::Classic);
    let dark_liquid = GeekPalette::resolve(true, SurfaceStyle::LiquidGlass);
    assert_eq!(dark_classic.window_bg.0, 0x111317FF);
    assert_eq!(dark_classic.accent.0, 0x4F90FFFF);
    assert_eq!(dark_liquid.card_bg.0, 0xFFFFFF14);
}
