//! Phase 2A M3 Scroll Evidence, Panels, Overlays & ViewTracker test suite.
//!
//! Ports test coverage from Swift:
//! - `ScrollMotionEvidenceTests.swift`
//! - `ScrollInsetPanelTests.swift`
//! - `ScrollLayoutGuidesTests.swift`
//! - `ScrollForegroundLayoutTests.swift`
//! - `ScrollSidebarExposureTests.swift`
//! - `ScrollViewTrackerTests.swift`
//!
//! Plus dedicated tests for `ScrollFloatingOverlays`, `ScrollSidePanels`, and bounded tracker memory.

use std::collections::HashSet;
use std::sync::Arc;

use msnip_core::scroll::{
    FrameStorage, LandmarkLocation, RecoveryCanvasContext, RecoveryChangeRecord, RgbaFrame,
    ScrollFloatingOverlays, ScrollForegroundLayout, ScrollFrameDigest, ScrollInsetPanel,
    ScrollLandmarks, ScrollLayoutGuides, ScrollMotionEvidence, ScrollOverlapVerifier,
    ScrollPixelRect, ScrollSidePanels, ScrollStaticMask, ScrollStitchStepResult, ScrollViewTracker,
    TrackedFrame,
};

// ============================================================================
// Deterministic Synthetic Raster & Text Helpers (matching Swift test harnesses)
// ============================================================================

struct MotionViewport {
    width: usize,
    height: usize,
}

impl MotionViewport {
    fn new(width: usize) -> Self {
        Self { width, height: 224 }
    }

    fn ink(&self, x: usize, row: i32) -> u32 {
        let mut bits = ((row + 4096) as u32).wrapping_mul(0x9e37_79b9)
            ^ ((x / 3) as u32).wrapping_mul(0x85eb_ca6b);
        bits = (bits ^ (bits >> 16)).wrapping_mul(0x7feb_352d);
        bits ^ (bits >> 15)
    }

    fn frame<F>(&self, mirrored: bool, draw: F) -> Arc<RgbaFrame>
    where
        F: Fn(usize, i32) -> u32,
    {
        let mut pixels = vec![255u8; self.width * self.height * 4];
        for y in 0..self.height {
            let py = if mirrored {
                (self.height - 1 - y) as i32
            } else {
                y as i32
            };
            for x in 0..self.width {
                let rgb = draw(x, py);
                let i = (y * self.width + x) * 4;
                pixels[i] = ((rgb >> 16) & 0xff) as u8;
                pixels[i + 1] = ((rgb >> 8) & 0xff) as u8;
                pixels[i + 2] = (rgb & 0xff) as u8;
            }
        }
        Arc::new(RgbaFrame::new(self.width, self.height, pixels).unwrap())
    }
}

/// Deterministic bitmap glyph line (pure-Rust counterpart to Swift `effectTextLine`).
fn draw_text_line(
    frame: &mut RgbaFrame,
    x: usize,
    y: i32,
    chars: usize,
    seed: usize,
    ink: [u8; 4],
) {
    let mut state = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x517c_c1b7_2722_0a95;
    for c in 0..chars {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let gx = x + c * 9;
        if gx + 7 >= frame.width {
            break;
        }
        // Leave realistic word spaces occasionally while keeping every line rich in strokes.
        if ((state >> 24) & 7) == 0 && c > 0 && c + 1 < chars {
            continue;
        }
        let glyph_bits = (state >> 32) as u32;
        for row in 0..9i32 {
            let py = y + row;
            if py < 0 || py as usize >= frame.height {
                continue;
            }
            for col in 0..6usize {
                let bit = ((row as usize * 5 + col) ^ (c * 3)) & 31;
                if ((glyph_bits >> bit) & 1) != 0 || (row == 4 && col % 2 == 0) {
                    frame.set_pixel(gx + col, py as usize, ink);
                }
            }
        }
    }
}

fn rotate_180(frame: &RgbaFrame) -> RgbaFrame {
    frame.rotate_90_cw().unwrap().rotate_90_cw().unwrap()
}

fn digest_and_marks(frame: Arc<RgbaFrame>) -> (Arc<ScrollFrameDigest>, Arc<ScrollLandmarks>) {
    let d = Arc::new(ScrollFrameDigest::from_owned(frame));
    let m = Arc::new(ScrollLandmarks::new(&d));
    (d, m)
}

// ============================================================================
// ScrollMotionEvidence Tests (Ported from ScrollMotionEvidenceTests.swift)
// ============================================================================

#[test]
fn motion_evidence_far_motion_fallback() {
    let vp = MotionViewport::new(224);
    let rows = 0..vp.height;
    let columns = 0..vp.width;
    let travel = 70i32;
    let page = vp.frame(false, |x, y| vp.ink(x, y));
    let scrolled = vp.frame(false, |x, y| vp.ink(x, y + travel));

    let striped = |offset: i32| {
        vp.frame(false, |x, y| {
            vp.ink(x, if x < 28 { (y + offset).rem_euclid(46) } else { y + offset })
        })
    };
    let a = striped(0);
    let b = striped(travel);
    for sign in [1i32, -1] {
        let mut evidence = ScrollMotionEvidence::new();
        let (edge, next) = if sign > 0 { (&a, &b) } else { (&b, &a) };
        let recheck = |_: i32| Vec::new();
        let fb = || Some(sign * travel);
        let dy = evidence.checked_displacement(
            edge,
            next,
            sign * 24,
            rows.clone(),
            columns.clone(),
            &[ScrollPixelRect::new(106..vp.width, rows.clone())],
            None,
            Some(&recheck),
            Some(&fb),
        );
        assert_eq!(dy, Some(sign * travel), "sign={sign}");
    }

    let overlay = ScrollPixelRect::new(108..200, 16..204);
    let anim_frame = |moving_overlay: bool| {
        vp.frame(false, |x, y| {
            let yu = y as usize;
            let in_demo = (48..88).contains(&x) && (28..188).contains(&yu);
            let in_overlay = overlay.x.contains(&x) && overlay.y.contains(&yu);
            vp.ink(x, y + if in_demo || (moving_overlay && in_overlay) { travel } else { 0 })
        })
    };
    let demo = anim_frame(false);
    let demo_and_overlay = anim_frame(true);

    let band_rows = 85..151usize;
    let moved_rows = (band_rows.start - travel as usize)..(band_rows.end - travel as usize);
    let band = vp.frame(false, |x, y| {
        if x < 184 && band_rows.contains(&(y as usize)) {
            vp.ink(x, y)
        } else {
            0xffffff
        }
    });
    let moved_band = vp.frame(false, |x, y| {
        let yu = y as usize;
        if x < 184 && moved_rows.contains(&yu) {
            vp.ink(x, y + travel)
        } else if x >= 184 && (173..200).contains(&yu) {
            vp.ink(x, y + 900)
        } else {
            0xffffff
        }
    });

    for sign in [1i32, -1] {
        let proposed = sign * 24;
        let alternative = sign * travel;
        let verify = |before: &Arc<RgbaFrame>, after: &Arc<RgbaFrame>, overlays: &[ScrollPixelRect]| {
            let (edge, next) = if sign > 0 { (before, after) } else { (after, before) };
            let mut evidence = ScrollMotionEvidence::new();
            let fb = || Some(alternative);
            evidence.checked_displacement(
                edge,
                next,
                proposed,
                rows.clone(),
                columns.clone(),
                overlays,
                None,
                None,
                Some(&fb),
            )
        };
        let keeps_or_rejects = |dy: Option<i32>| dy.is_none() || dy == Some(proposed);

        assert_eq!(verify(&page, &scrolled, &[]), Some(alternative));
        assert!(keeps_or_rejects(verify(&page, &demo, &[])));

        let whole = ScrollPixelRect::new(columns.clone(), rows.clone());
        let with_old_cover = |after: &Arc<RgbaFrame>, still_covered: bool| {
            let mut evidence = ScrollMotionEvidence::new();
            let (edge, next) = if sign > 0 { (&page, after) } else { (after, &page) };
            let recheck = |_: i32| {
                if still_covered {
                    vec![whole.clone()]
                } else {
                    Vec::new()
                }
            };
            let fb = || Some(alternative);
            evidence.checked_displacement(
                edge,
                next,
                proposed,
                rows.clone(),
                columns.clone(),
                std::slice::from_ref(&whole),
                None,
                Some(&recheck),
                Some(&fb),
            )
        };
        assert_eq!(with_old_cover(&scrolled, false), Some(alternative));
        assert_eq!(with_old_cover(&scrolled, true), None);
        assert_eq!(with_old_cover(&demo, false), None);

        let quiet = verify(&page, &demo, std::slice::from_ref(&overlay));
        let moving = verify(&page, &demo_and_overlay, std::slice::from_ref(&overlay));
        assert!(keeps_or_rejects(quiet) && keeps_or_rejects(moving));

        assert_eq!(
            verify(&band, &moved_band, &[ScrollPixelRect::new(184..vp.width, rows.clone())]),
            Some(alternative)
        );
        for covered in [band_rows.clone(), moved_rows.clone()] {
            assert!(keeps_or_rejects(verify(
                &band,
                &moved_band,
                &[ScrollPixelRect::new(columns.clone(), covered)]
            )));
        }
    }
}

#[test]
fn motion_evidence_stuck_side_panels() {
    let vp = MotionViewport::new(224);
    let rows = 0..vp.height;
    let columns = 0..vp.width;
    let side = |x: usize| !(53..159).contains(&x);

    for sign in [1i32, -1] {
        let mirror = sign < 0;
        let page = |body: i32, panel: i32| {
            vp.frame(mirror, |x, y| {
                if side(x) {
                    vp.ink(x, y + panel + 5000)
                } else {
                    vp.ink(x, y + body)
                }
            })
        };
        let edge = page(0, 0);
        let mut evidence = ScrollMotionEvidence::new();
        assert_eq!(
            evidence.checked_displacement(&edge, &page(18, 12), sign * 18, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &page(26, 12), sign * 26, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &page(40, 12), sign * 40, rows.clone(), columns.clone(), &[], None, None, None),
            Some(sign * 40)
        );

        let mut moving = ScrollMotionEvidence::new();
        assert_eq!(
            moving.checked_displacement(&edge, &page(18, 12), sign * 18, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert_eq!(
            moving.checked_displacement(&edge, &page(40, 30), sign * 40, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
    }

    let mut faster = ScrollMotionEvidence::new();
    let fast = |body: i32, panel: i32| {
        vp.frame(false, |x, y| {
            if side(x) {
                vp.ink(x, y + panel + 5000)
            } else {
                vp.ink(x, y + body)
            }
        })
    };
    let start = fast(0, 0);
    assert_eq!(
        faster.checked_displacement(&start, &fast(18, 26), 18, rows.clone(), columns.clone(), &[], None, None, None),
        None
    );
    assert_eq!(
        faster.checked_displacement(&start, &fast(40, 26), 40, rows, columns, &[], None, None, None),
        None
    );
}

#[test]
fn motion_evidence_correction_flanking_conflict_and_weak_ref() {
    let vp = MotionViewport::new(224);
    let rows = 0..vp.height;
    let columns = 0..vp.width;

    for sign in [1i32, -1] {
        let mirror = sign < 0;
        let edge = vp.frame(mirror, |x, y| vp.ink(x, y));
        let scroll = vp.frame(mirror, |x, y| vp.ink(x, y + 23));
        let mut evidence = ScrollMotionEvidence::new();

        let panel = vp.frame(mirror, |x, y| vp.ink(x, y + if x < 37 { 18 } else { 23 }));
        assert_eq!(
            evidence.checked_displacement(&edge, &panel, sign * 18, rows.clone(), columns.clone(), &[], None, None, None),
            Some(sign * 23)
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &scroll, sign * 23, rows.clone(), columns.clone(), &[], None, None, None),
            Some(sign * 23)
        );

        let banner = vp.frame(mirror, |x, y| {
            let in_banner = (35..181).contains(&x) && y > 119;
            vp.ink(x, y + if in_banner { 26 } else { 18 })
        });
        assert_eq!(
            evidence.checked_displacement(&edge, &banner, sign * 18, rows.clone(), columns.clone(), &[], None, None, None),
            Some(sign * 18)
        );

        let demo = vp.frame(mirror, |x, y| {
            let moves = (6..106).contains(&x) && y < 158;
            vp.ink(x, y + if moves { 26 } else { 18 })
        });
        for hidden in [104..115usize, 0..12] {
            let mut check_motion = ScrollMotionEvidence::new();
            let dy = check_motion.checked_displacement(
                &edge,
                &demo,
                sign * 18,
                rows.clone(),
                columns.clone(),
                &[ScrollPixelRect::new(hidden.clone(), 68..96)],
                None,
                None,
                None,
            );
            assert_eq!(dy, if hidden.start == 0 { None } else { Some(sign * 18) });
        }

        let banner_only = vp.frame(mirror, |x, y| {
            let row = y + 21;
            if (63..151).contains(&x) && (147..183).contains(&row) {
                vp.ink(x, row + 26)
            } else {
                0xffffff
            }
        });
        assert_eq!(
            evidence.checked_displacement(&banner, &banner_only, sign * 21, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        let clean_again = vp.frame(mirror, |x, y| vp.ink(x, y + 21 + 18));
        assert_eq!(
            evidence.checked_displacement(&banner, &clean_again, sign * 21, rows.clone(), columns.clone(), &[], None, None, None),
            Some(sign * 21)
        );

        let conflict = vp.frame(mirror, |x, y| {
            if (114..197).contains(&(y + 18)) {
                vp.ink(x, y + 18)
            } else if (41..100).contains(&(y + 26)) {
                vp.ink(x, y + 26)
            } else {
                0xffffff
            }
        });
        let inset = vp.frame(mirror, |x, y| {
            if (53..167).contains(&x) && (45..171).contains(&y) {
                vp.ink(x, y + 26)
            } else if (11..24).contains(&x) {
                vp.ink(x, y + 18)
            } else {
                0xffffff
            }
        });
        let mut inset_ev = ScrollMotionEvidence::new();
        let inset_dy = inset_ev.checked_displacement(&edge, &inset, sign * 18, rows.clone(), columns.clone(), &[], None, None, None);
        assert!(inset_dy.is_none() || inset_dy == Some(sign * 18));

        let covered = if mirror {
            (vp.height - 106)..(vp.height - 12)
        } else {
            12..106
        };
        let mut masked = ScrollMotionEvidence::new();
        assert_eq!(
            masked.checked_displacement(
                &edge,
                &conflict,
                sign * 18,
                rows.clone(),
                columns.clone(),
                &[ScrollPixelRect::new(columns.clone(), covered)],
                None,
                None,
                None,
            ),
            Some(sign * 18)
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &conflict, sign * 18, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert!(evidence.has_conflict(&edge, sign > 0));

        let retry = vp.frame(mirror, |x, y| {
            if (132..165).contains(&(y + 40)) {
                vp.ink(x, y + 40)
            } else {
                0xffffff
            }
        });
        assert_eq!(
            evidence.checked_displacement(&edge, &retry, sign * 40, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &retry, sign * 43, rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &retry, sign * (vp.height as i32 - 8), rows.clone(), columns.clone(), &[], None, None, None),
            None
        );
        assert_eq!(
            evidence.checked_displacement(&edge, &retry, -sign * 11, rows.clone(), columns.clone(), &[], None, None, None),
            Some(-sign * 11)
        );
        let recovered = vp.frame(mirror, |x, y| vp.ink(x, y + 35));
        assert_eq!(
            evidence.checked_displacement(&edge, &recovered, sign * 35, rows.clone(), columns.clone(), &[], None, None, None),
            Some(sign * 35)
        );
    }

    let plain = vp.frame(false, |_, _| 0xffffff);
    let stripe = vp.frame(false, |x, y| vp.ink(x, y.rem_euclid(12)));
    let shifted = vp.frame(false, |x, y| vp.ink(x, (y + 16).rem_euclid(12)));
    let mut evidence = ScrollMotionEvidence::new();
    assert_eq!(
        evidence.checked_displacement(&plain, &plain, 11, rows.clone(), columns.clone(), &[], None, None, None),
        Some(11)
    );
    assert_eq!(
        evidence.checked_displacement(&stripe, &shifted, 28, rows.clone(), columns.clone(), &[], None, None, None),
        Some(28)
    );
    assert_eq!(
        evidence.checked_displacement(&stripe, &shifted, vp.height as i32, rows.clone(), columns.clone(), &[], None, None, None),
        None
    );
    let resized = MotionViewport::new(180).frame(false, |_, _| 0xffffff);
    assert_eq!(
        evidence.checked_displacement(&plain, &resized, 11, rows, columns, &[], None, None, None),
        None
    );
}

#[test]
fn motion_evidence_remote_write_masks() {
    let vp = MotionViewport::new(320);
    let step = 120i32;
    let rows = 0..vp.height;
    let columns = 0..vp.width;

    for sign in [1i32, -1] {
        let image = |offset: i32, paint: &dyn Fn(usize, i32) -> bool| {
            vp.frame(sign < 0, |x, y| {
                let row = y + offset;
                if paint(x, row) && row.rem_euclid(13) < 9 {
                    vp.ink(x, row)
                } else {
                    0xffffff
                }
            })
        };
        let probe = |paint: &dyn Fn(usize, i32) -> bool, mask: &[ScrollPixelRect]| {
            ScrollMotionEvidence::permits_remote_write(
                &image(0, paint),
                &image(step, paint),
                sign * step,
                rows.clone(),
                columns.clone(),
                mask,
            )
        };
        let source_y = if sign > 0 { 140..205 } else { 19..84 };
        let target_y = if sign > 0 { 20..85 } else { 139..204 };
        let wings = |x: usize, row: i32| {
            ((18..145).contains(&x) || (266..304).contains(&x)) && (145..197).contains(&row)
        };
        assert!(probe(&wings, &[]));
        for hidden in [source_y, target_y] {
            assert!(!probe(&wings, &[ScrollPixelRect::new(260..310, hidden)]));
        }
        let all_across = |x: usize, row: i32| (18..304).contains(&x) && (145..197).contains(&row);
        assert!(!probe(&all_across, &[ScrollPixelRect::new(125..240, rows.clone())]));
        let stacked = |x: usize, row: i32| {
            (48..152).contains(&x) && ((121..138).contains(&row) || (201..223).contains(&row))
        };
        assert!(probe(&stacked, &[]));
    }
}

#[test]
fn motion_evidence_remote_background() {
    let vp = MotionViewport::new(320);
    let rows = 0..vp.height;
    let xs = 0..vp.width;
    let paper = |x: usize, row: i32| 0xe4e6e8 + (vp.ink(x / 12, row) & 7) * 0x010101;
    let repeated = |x: usize, row: i32| paper(x, row.rem_euclid(8));

    for up in [false, true] {
        for step in [128i32, 184] {
            let image = |caption: i32, background: i32, tint: &dyn Fn(usize, i32) -> u32| {
                vp.frame(up, |x, y| {
                    let word = y + caption;
                    if (10..81).contains(&x)
                        && ((vp.height as i32 - 37)..(vp.height as i32 - 3)).contains(&word)
                        && (vp.ink(x, word) & 3) < 2
                    {
                        return 0x282828;
                    }
                    tint(x, y + background)
                })
            };
            let allows = |tint: &dyn Fn(usize, i32) -> u32,
                          offset: Option<i32>,
                          overlays: &[ScrollPixelRect]| {
                ScrollMotionEvidence::permits_remote_write(
                    &image(0, 0, tint),
                    &image(step, offset.unwrap_or(step), tint),
                    if up { -step } else { step },
                    rows.clone(),
                    xs.clone(),
                    overlays,
                )
            };
            assert!(allows(&paper, None, &[]));
            assert!(!allows(&|_, _| 0xe4e6e8, None, &[]));
            assert!(!allows(&paper, Some(0), &[]));
            assert!(!allows(&paper, Some(step - 3), &[]));
            assert!(!allows(&repeated, None, &[]));
            assert!(!allows(
                &|x, row| repeated(x, row) + if row == vp.height as i32 - 19 { 0x010101 } else { 0 },
                None,
                &[]
            ));
            assert!(!allows(
                &|x, row| if x < 145 { paper(x, row) } else { 0xe4e6e8 },
                None,
                &[]
            ));
            assert!(!allows(
                &paper,
                None,
                &[ScrollPixelRect::new(96..vp.width, rows.clone())]
            ));
        }
    }
}

// ============================================================================
// ScrollInsetPanel Tests (Ported from ScrollInsetPanelTests.swift)
// ============================================================================

#[test]
fn inset_panel_blocks_card_only_and_caption_pane_allows_full_page() {
    let width = 400usize;
    let height = 360usize;
    let start = 154usize;
    let step = 91i32;
    let ink = [41, 41, 41, 255];
    let card_x = 48..352usize;
    let card_y = (start + 68)..(start + 306);

    let mut article = RgbaFrame::filled(width, 700, [255, 255, 255, 255]).unwrap();
    for (i, &y) in [22, 48, 90, start + 28, start + 316, start + 339, 548, 591, 623]
        .iter()
        .enumerate()
    {
        draw_text_line(&mut article, 71, y as i32, 23, 40 + i, ink);
    }
    for (i, y) in (10..680usize).step_by(33).enumerate() {
        for x in [3usize, 368] {
            draw_text_line(&mut article, x, y as i32, 3, 121 + i + x, ink);
        }
    }

    let mut demo = RgbaFrame::filled(card_x.len(), 530, [227, 227, 227, 255]).unwrap();
    for (i, y) in (17..512usize).step_by(17).enumerate() {
        draw_text_line(&mut demo, 24 + (i * 3) % 7, y as i32, 28 - i % 4, 660 + i, ink);
    }

    let make_page = |phase: usize| -> RgbaFrame {
        let mut sheet = article.clone();
        sheet.paste_region(
            &demo,
            0,
            phase,
            card_x.len(),
            card_y.len(),
            card_x.start,
            card_y.start,
        );
        sheet
    };

    let original = make_page(120);
    let first = Arc::new(original.copy_rows(start..(start + height)).unwrap());
    let card_only = Arc::new(
        make_page((120 - step) as usize)
            .copy_rows(start..(start + height))
            .unwrap(),
    );

    let moving_pane = |shift: i32| -> Arc<RgbaFrame> {
        let mut moved = (*first).clone();
        let pane = 42..358usize;
        for y in 0..height {
            let old_y = y as i32 - shift;
            if old_y < 0 || old_y as usize >= height {
                moved.fill_rect(pane.start, y, pane.len(), 1, [255, 255, 255, 255]);
            } else {
                moved.paste_region(&first, pane.start, old_y as usize, pane.len(), 1, pane.start, y);
            }
        }
        Arc::new(moved)
    };
    let with_caption = moving_pane(step);
    let real_scroll = Arc::new(original.copy_rows((start + 47)..(start + 47 + height)).unwrap());

    // Panel must be detected in `first` and projected into a narrow crop inside the card.
    let detected = ScrollInsetPanel::visible(&first, 0..height, 0..(width - 22))
        .expect("inset card should be detected");
    assert!(detected.y.start >= 66 && detected.y.end <= 308);
    let selection = 152..204usize;
    let projected = ScrollInsetPanel::projected(&first, selection.clone(), None)
        .expect("panel should project into narrow selection");
    assert_eq!(projected.y, 0..selection.len());

    let mask = ScrollStaticMask::default();
    let (d_first, m_first) = digest_and_marks(Arc::clone(&first));
    let edge = TrackedFrame::new(0, d_first, m_first);

    // Card-only scroll and moving caption+card pane must BOTH be rejected by `permits_write`.
    let (d_card, m_card) = digest_and_marks(card_only);
    assert!(!ScrollInsetPanel::permits_write(&edge, &d_card, &m_card, -step, &mask));

    let (d_cap, m_cap) = digest_and_marks(with_caption);
    assert!(!ScrollInsetPanel::permits_write(&edge, &d_cap, &m_cap, -step, &mask));

    // Genuine full-page scroll moves outer flanks too -> permitted!
    let (d_real, m_real) = digest_and_marks(real_scroll);
    assert!(ScrollInsetPanel::permits_write(&edge, &d_real, &m_real, 47, &mask));

    // Centered plain-background article has no inset card border -> visible() is None.
    let mut centered = RgbaFrame::filled(width, height, [255, 255, 255, 255]).unwrap();
    for (i, y) in (8..340usize).step_by(18).enumerate() {
        draw_text_line(&mut centered, 65, y as i32, 22 + i % 6, 1700 + i, ink);
    }
    assert!(ScrollInsetPanel::visible(&centered, 0..height, 0..(width - 22)).is_none());

    // Two side-by-side same-color placeholders separated by a white gutter are NOT a single inset card.
    let mut split_cards = RgbaFrame::filled(width, height, [255, 255, 255, 255]).unwrap();
    split_cards.fill_rect(48, 80, 140, 200, [220, 220, 220, 255]);
    split_cards.fill_rect(210, 80, 140, 200, [220, 220, 220, 255]);
    assert!(ScrollInsetPanel::visible(&split_cards, 0..height, 0..(width - 22)).is_none());
}

// ============================================================================
// ScrollLayoutGuides Tests (Ported from ScrollLayoutGuidesTests.swift)
// ============================================================================

#[test]
fn layout_guides_unequal_rules_vs_equal_spacing_and_quarter_conflict() {
    let guide_width = 320usize;
    let guide_height = 260usize;
    let guide_step = 53i32;

    let guide_frame = |top: i32, rules: &[i32], repainted: bool, caption_shift: i32| -> Arc<RgbaFrame> {
        let mut frame = RgbaFrame::filled(guide_width, guide_height, [255, 255, 255, 255]).unwrap();
        let ink = [48, 48, 48, 255];
        let mut text = |x: usize, chars: usize, offset: i32| {
            for line in (offset / 16)..=((offset + guide_height as i32 - 1) / 16) {
                draw_text_line(&mut frame, x, line * 16 - offset, chars, line as usize, ink);
            }
        };
        text(3, 8, top);
        text(180, 2, top + caption_shift);
        text(231, 8, top);

        for y in 0..guide_height {
            let row = top + y as i32 + if repainted { 1087 } else { 0 };
            for x in 78..141 {
                let key = (row as u32).wrapping_mul(331).wrapping_add(((x / 8) as u32).wrapping_mul(179));
                let mixed = (key ^ (key >> 16)).wrapping_mul(0x45d9f3b);
                if (x + (mixed >> 17) as usize) % 8 < 2 {
                    frame.set_pixel(x, y, [219, 219, 219, 255]);
                }
            }
        }
        for &row in rules {
            let local = row - top;
            if local >= 2 && (local as usize + 3) <= guide_height {
                frame.fill_rect(0, (local - 2) as usize, guide_width, 5, [255, 255, 255, 255]);
            }
            if local >= 0 && (local as usize) < guide_height {
                frame.fill_rect(0, local as usize, guide_width, 1, [98, 98, 98, 255]);
            }
        }
        Arc::new(frame)
    };

    let mask = ScrollStaticMask::default();
    for extending in [false, true] {
        for (label, middle_rule, caption_shift, expected) in [
            ("unequal_rules", 144, 0, Some(guide_step)),
            ("equal_spacing", 163, 0, None),
            ("quarter_conflict", 144, 39, None),
        ] {
            let rules = [96, middle_rule, 230];
            let (d1, m1) = digest_and_marks(guide_frame(0, &rules, false, 0));
            let (d2, m2) = digest_and_marks(guide_frame(guide_step, &rules, true, caption_shift));
            let r = TrackedFrame::new(0, d1, m1);
            let got = ScrollLayoutGuides::displacement(&r, &d2, &m2, &mask, extending);
            assert_eq!(got, expected, "label={label}, extending={extending}");
        }
    }
}

// ============================================================================
// ScrollForegroundLayout Tests (Ported from ScrollForegroundLayoutTests.swift)
// ============================================================================

#[test]
fn foreground_layout_fading_headings_and_negative_cases() {
    let paragraph_frame = |shifts: [i32; 4], fading: bool, reverse: bool| -> Arc<RgbaFrame> {
        let w = 320usize;
        let h = 400usize;
        let mut image = RgbaFrame::filled(w, h, [255, 255, 255, 255]).unwrap();
        let bounds = [
            (9..277usize, 90..117usize),
            (208..302, 159..178),
            (28..180, 279..301),
            (43..274, 329..365),
        ];
        for (i, (xs, ys)) in bounds.iter().enumerate() {
            for (line, row) in ys.clone().enumerate() {
                let py = row as i32 - shifts[i];
                let y = if reverse { h as i32 - 1 - py } else { py };
                if y < 0 || y as usize >= h {
                    continue;
                }
                for x in xs.clone() {
                    let mut key = (line as u32)
                        .wrapping_mul(151)
                        .wrapping_add(((x / 5) as u32).wrapping_mul(73))
                        .wrapping_add(19 * i as u32);
                    key = (key ^ (key >> 7)).wrapping_mul(0x85ebca6b);
                    if ((key >> 24) & 3) == 0 {
                        continue;
                    }
                    let ink = (20 + (key >> 25) % 140) as u8;
                    let tone = if fading && i >= 2 { 200 + ink / 6 } else { ink };
                    image.set_pixel(x, y as usize, [tone, tone, tone, 255]);
                }
            }
        }
        Arc::new(image)
    };

    let edge = 21i32;
    let step = 48i32;
    let mask = ScrollStaticMask::default();
    for reverse in [false, true] {
        let mid = paragraph_frame([edge; 4], true, reverse);
        let (d_mid, m_mid) = digest_and_marks(mid);
        for (name, deltas, should_join) in [
            ("body_plus_slower_and_faster_fading_titles", [step, step, step - 3, step + 5], true),
            ("top_demo_scrolls_bottom_stationary", [step, step, 0, 0], false),
            ("only_bottom_titles_move", [0, 0, step - 3, step + 5], false),
            ("top_demo_scrolls_bottom_fade_in_place", [step, step, -3, 5], false),
            ("partial_motion_and_stationary_caption", [step, step, step - 3, 0], false),
        ] {
            let shifts = [
                edge + deltas[0],
                edge + deltas[1],
                edge + deltas[2],
                edge + deltas[3],
            ];
            let next = paragraph_frame(shifts, deltas[2] == 0 && deltas[3] == 0, reverse);
            let (d_next, m_next) = digest_and_marks(next);
            let (earlier_d, later_d, from_m, to_m) = if reverse {
                (&d_next, &d_mid, &m_next, &m_mid)
            } else {
                (&d_mid, &d_next, &m_mid, &m_next)
            };
            let found = ScrollForegroundLayout::displacement(earlier_d, later_d, &mask, from_m, to_m);
            assert_eq!(
                found.map(|m| m.step),
                if should_join { Some(step) } else { None },
                "case={name}, reverse={reverse}"
            );
        }
    }
}

#[test]
fn foreground_layout_horizontal_sliding_strip_and_stationary_guard() {
    let h = 480usize;
    let step = 76i32;
    let edge = 24i32;
    let mask = ScrollStaticMask::default();

    for reverse in [false, true] {
        let panel = |text: i32, banner: i32, phase: i32, fixed: bool| -> Arc<RgbaFrame> {
            let mut raster = RgbaFrame::filled(512, h, [255, 255, 255, 255]).unwrap();
            let bands = [130..153usize, 212..230, 335..392, 237..254];
            for (i, rows) in bands.iter().enumerate() {
                if i == 3 && !fixed {
                    continue;
                }
                for row in rows.clone() {
                    let shift = if i == 2 {
                        banner
                    } else if i == 3 {
                        text.min(edge)
                    } else {
                        text
                    };
                    let y = row as i32 - shift;
                    let py = if reverse { h as i32 - 1 - y } else { y };
                    if py < 0 || py as usize >= h {
                        continue;
                    }
                    let x_end = if i == 2 { 480 } else { 137 };
                    for x in 16..x_end {
                        let u = if i == 2 { x as i32 + phase } else { x as i32 };
                        let key = (row as u32)
                            .wrapping_mul(151)
                            .wrapping_add(((u.div_euclid(4)) as u32).wrapping_mul(73));
                        let ink = (key ^ (key >> 7)).wrapping_mul(0x85ebca6b);
                        if ((ink >> 24) & 3) == 0 || u.rem_euclid(74) < 11 {
                            continue;
                        }
                        let tone = 20u8.wrapping_add((ink >> 25) as u8);
                        raster.set_pixel(x, py as usize, [tone, tone, tone, 255]);
                    }
                }
            }
            Arc::new(raster)
        };

        let (d_second, m_second) = digest_and_marks(panel(edge, edge, 0, false));
        for (text, bar, phase, expected) in [
            (step, step, 37, Some(step)),
            (step, step, -13, Some(step)),
            (0, 0, 37, None),
            (0, step, 37, None),
            (step, 0, 37, None),
            (step, step + 3, 37, None),
        ] {
            let (d_third, m_third) = digest_and_marks(panel(edge + text, edge + bar, phase, false));
            let (ea, la, fm, tm) = if reverse {
                (&d_third, &d_second, &m_third, &m_second)
            } else {
                (&d_second, &d_third, &m_second, &m_third)
            };
            let got = ScrollForegroundLayout::displacement(ea, la, &mask, fm, tm);
            assert_eq!(
                got.map(|m| m.step),
                expected,
                "text={text}, bar={bar}, phase={phase}, reverse={reverse}"
            );
        }

        // Stationary middle paragraph between moving bands blocks foreground match.
        let (d_f2, m_f2) = digest_and_marks(panel(edge, edge, 0, true));
        let (d_f3, m_f3) = digest_and_marks(panel(edge + step, edge + step, 37, true));
        let (ea, la, fm, tm) = if reverse {
            (&d_f3, &d_f2, &m_f3, &m_f2)
        } else {
            (&d_f2, &d_f3, &m_f2, &m_f3)
        };
        assert!(ScrollForegroundLayout::displacement(ea, la, &mask, fm, tm).is_none());
    }
}

// ============================================================================
// ScrollSidePanels, ScrollFloatingOverlays & ScrollSidebarExposure Tests
// ============================================================================

#[test]
fn side_panels_observe_two_step_confirmation_and_floating_overlays_detect() {
    let vp_w = 400usize;
    let vp_h = 320usize;
    let mut page = RgbaFrame::filled(vp_w, 700, [250, 250, 252, 255]).unwrap();
    for (i, y) in (8..680usize).step_by(14).enumerate() {
        draw_text_line(&mut page, 115, y as i32, 24, 300 + i, [30, 35, 45, 255]);
    }
    let make_frame = |offset: usize, with_fab: bool| -> Arc<RgbaFrame> {
        let mut f = page.copy_rows(offset..(offset + vp_h)).unwrap();
        // Fixed left sidebar (cols 0..95) with textured menu rows.
        f.fill_rect(0, 0, 96, vp_h, [236, 240, 248, 255]);
        for (i, y) in (12..300usize).step_by(16).enumerate() {
            draw_text_line(&mut f, 8, y as i32, 8, 900 + i, [45, 55, 75, 255]);
        }
        // Stationary floating back-to-top FAB button in lower-right body area (cols 300..340, rows 220..260).
        if with_fab {
            f.fill_rect(300, 220, 40, 40, [35, 95, 210, 255]);
            f.fill_rect(314, 232, 12, 16, [255, 255, 255, 255]);
        }
        Arc::new(f)
    };

    let d0 = ScrollFrameDigest::from_owned(make_frame(0, true));
    let d1 = ScrollFrameDigest::from_owned(make_frame(64, true));
    let d2 = ScrollFrameDigest::from_owned(make_frame(128, true));

    let mut panels = ScrollSidePanels::new();
    // First observation records candidate only (must NOT confirm on a single frame pair).
    panels.observe(&d0, &d1, 64, 0..vp_h);
    assert!(panels.columns().is_none());

    // Second consecutive matching observation confirms the left sidebar boundary.
    panels.observe(&d1, &d2, 64, 0..vp_h);
    let cols = panels.columns().expect("sidebar should confirm after 2 consecutive observations");
    assert!(cols.start >= 88 && cols.start <= 120, "cols={cols:?}");
    assert_ne!(panels.ignored_bands(), 0);

    // Floating overlay detector finds the stationary FAB button and merges overlapping rects.
    let overlays = ScrollFloatingOverlays::detect(&d0, &d1, 64, 0..vp_h, cols.clone(), false);
    assert!(!overlays.is_empty(), "expected FAB floating overlay to be detected");
    assert!(overlays.iter().any(|r| r.x.contains(&320) && r.y.contains(&240)));

    let seam_overlays = ScrollFloatingOverlays::detect(&d0, &d1, 64, 0..vp_h, cols.clone(), true);
    assert!(!seam_overlays.is_empty());

    let merged = ScrollFloatingOverlays::merged(vec![
        ScrollPixelRect::new(10..30, 10..30),
        ScrollPixelRect::new(25..50, 20..45),
        ScrollPixelRect::new(100..120, 100..120),
    ]);
    assert_eq!(
        merged,
        vec![
            ScrollPixelRect::new(10..50, 10..45),
            ScrollPixelRect::new(100..120, 100..120),
        ]
    );

    // `ScrollStaticMask::context_bands` now automatically integrates both detectors.
    let moving = ScrollStaticMask::moving_bands(&d0.rows, &d1.rows, 0..vp_h);
    let ctx_masks = ScrollStaticMask::context_bands(&d0, &d1, 64, moving);
    assert_eq!(ctx_masks.len(), vp_h);
    assert_eq!(ctx_masks[100] & panels.ignored_bands(), 0);
}

#[test]
fn side_panels_exposure_and_first_step_bridge() {
    // Port of `ScrollSidebarExposureTests.swift` `BridgePage` + `ScrollViewTrackerTests.swift` `testFirstStepBridge`.
    let vp_w = 216usize;
    let vp_h = 360usize;
    let first = 222i32;
    let last = 402i32;
    let sidebar_px = |x: usize, y: i32| -> u8 {
        ((x as u32).wrapping_mul(37) ^ (y as u32).wrapping_mul(13) ^ ((y as u32) >> 2)) as u8 & 127
    };
    let make_frame = |shift: i32, sidebar: i32| -> Arc<RgbaFrame> {
        let mut pixels = vec![255u8; vp_w * vp_h * 4];
        for y in 0..vp_h {
            let row = shift + y as i32;
            for x in 0..vp_w {
                let c = if (118..139).contains(&x) {
                    246
                } else {
                    let t = if x < 118 { row } else { y as i32 + sidebar };
                    sidebar_px(x, t) ^ ((t.wrapping_mul(t) >> 5) as u8)
                };
                let i = (y * vp_w + x) * 4;
                pixels[i] = c;
                pixels[i + 1] = c;
                pixels[i + 2] = c;
            }
        }
        Arc::new(RgbaFrame::new(vp_w, vp_h, pixels).unwrap())
    };

    for sign in [1i32, -1] {
        let start = if sign < 0 { last } else { 0 };
        let (da, ma) = digest_and_marks(make_frame(start, 200));
        let (db, mb) = digest_and_marks(make_frame(start + sign * first, 200 + sign * 158));
        let (dc, mc) = digest_and_marks(make_frame(start + sign * last, 200 + sign * 158));

        // Step 1 has two conflicting motions (body vs sidebar) -> ambiguous on direct displacement.
        assert_eq!(mb.displacement(&ma, 0..vp_h, 0), LandmarkLocation::Ambiguous);

        // Once step 2 arrives with sidebar stopped, `ScrollViewTracker::recovery` bridges both steps via `ScrollSidePanels::first_steps`.
        let mut tracker = ScrollViewTracker::new();
        let mask = ScrollStaticMask::default();
        tracker.lock(Arc::new(TrackedFrame::new(0, da, ma)), &mask);
        let _ = tracker.miss(db, mb);

        let no_shares = |_: &HashSet<u64>| false;
        let ctx = RecoveryCanvasContext {
            is_single_frame: true,
            width: vp_w,
            has_overlays: false,
            last_change: None,
            last_change_matches_tracker: false,
            prev_change: None,
            shares_ink: &no_shares,
        };
        let rec = tracker
            .recovery(&ctx, &dc, &mc, 1)
            .expect("first-step bridge should resolve both steps once sidebar stabilizes");
        assert_eq!(rec.first_top, sign * first);
        assert_eq!(rec.total_top, sign * last);
        assert!(rec.blank.is_none());
    }
}

// ============================================================================
// ScrollViewTracker Tests (Ported from ScrollViewTrackerTests.swift)
// ============================================================================

#[test]
fn view_tracker_history_revisit_budget_and_after_repaint() {
    let vp_w = 240usize;
    let vp_h = 240usize;
    let mut page = RgbaFrame::filled(vp_w, 1600, [255, 255, 255, 255]).unwrap();
    for (i, y) in (6..1580usize).step_by(14).enumerate() {
        draw_text_line(&mut page, 12, y as i32, 22, 500 + i, [30, 30, 40, 255]);
    }
    let slice = |top: usize| -> (Arc<ScrollFrameDigest>, Arc<ScrollLandmarks>) {
        digest_and_marks(Arc::new(page.copy_rows(top..(top + vp_h)).unwrap()))
    };

    let mut tracker = ScrollViewTracker::new();
    let mask = ScrollStaticMask::default();
    for &top in &[0usize, 130, 260, 390, 520] {
        let (d, m) = slice(top);
        tracker.lock(Arc::new(TrackedFrame::new(top as i32, d, m)), &mask);
    }
    assert!(tracker.is_locked());
    assert_eq!(tracker.history_len(), 5);

    // Lose overlap on a blank frame, then revisit checkpoint at y=160 (near checkpoint 130).
    let blank = Arc::new(RgbaFrame::filled(vp_w, vp_h, [245, 245, 245, 255]).unwrap());
    let (d_blank, m_blank) = digest_and_marks(blank);
    let _ = tracker.miss(d_blank, m_blank);
    assert!(!tracker.is_locked());

    let (_, m_revisit) = slice(160);
    let loc = tracker.revisit(&m_revisit, 0..vp_h, 0, 0..=520, &HashSet::new());
    assert_eq!(loc, LandmarkLocation::Found(160));

    // Trimming history prunes checkpoints outside bounds.
    tracker.trim_history(200..=520);
    assert_eq!(tracker.history_len(), 3);

    // Waiting queue enforces MAX_WAITING_FRAMES (12) and deduplicates identical frames.
    let (d_base, m_base) = slice(700);
    tracker.lock(Arc::new(TrackedFrame::new(700, d_base, m_base)), &mask);
    for i in 0..16 {
        let (d, m) = slice(700 + (i + 1) * 35);
        // Pass borrowed storage to verify `miss` detaches before queuing.
        let borrowed = Arc::new(ScrollFrameDigest::build(
            Arc::clone(&d.image),
            FrameStorage::Borrowed,
            None,
        ));
        let queued = tracker.miss(borrowed, m).unwrap();
        assert!(queued.digest.owns_pixels());
    }
    assert!(tracker.waiting_len() <= ScrollViewTracker::MAX_WAITING_FRAMES);

    // `after_repaint`: paused frame changes central box while surrounding text stays in place,
    // then next frame scrolls by +50px -> relocks cleanly via 3-frame confirmation.
    let (d_lock, m_lock) = slice(100);
    tracker.lock(Arc::new(TrackedFrame::new(100, d_lock, m_lock)), &mask);
    let _ = tracker.take_waiting();
    let mut paused = page.copy_rows(100..(100 + vp_h)).unwrap();
    paused.fill_rect(70, 80, 70, 70, [40, 110, 190, 255]);
    let (d_paused, m_paused) = digest_and_marks(Arc::new(paused));
    let _ = tracker.miss(d_paused, m_paused);
    let (_, m_after) = slice(150);
    let relock = tracker
        .after_repaint(&m_after, 0..vp_h, 0)
        .expect("3-frame repaint relock should confirm +50px");
    assert_eq!(relock.top, 150);

    // `interrupt` clears waiting queue and unlocks tracker.
    assert_eq!(
        tracker.interrupt(None),
        ScrollStitchStepResult::MismatchLostOverlap
    );
    assert!(!tracker.is_locked());
    assert_eq!(tracker.waiting_len(), 0);
}

#[test]
fn view_tracker_opposing_exact_overlaps_and_competing_cards() {
    let w = 560usize;
    let h = 400usize;
    let ink = [36, 36, 36, 255];

    // 1. Exact periodic page (`period = 260`, `distance = 140`): both directions match -> must NOT guess.
    for (period, distance) in [(260usize, 140usize), (420, 340)] {
        let mut tile = RgbaFrame::filled(w, period, [255, 255, 255, 255]).unwrap();
        for (i, y) in (5..period).step_by(18).enumerate() {
            draw_text_line(&mut tile, 20, y as i32, 51 + i % 6, i + 120, ink);
        }
        let make = |top: usize| -> Arc<RgbaFrame> {
            let mut out = RgbaFrame::filled(w, h, [255, 255, 255, 255]).unwrap();
            for y in 0..h {
                out.row_slice_mut(y)
                    .copy_from_slice(tile.row_slice((top + y) % period));
            }
            Arc::new(out)
        };
        let (d0, m0) = digest_and_marks(make(0));
        let (_d1, m1) = digest_and_marks(make(distance));
        let mut tracker = ScrollViewTracker::new();
        tracker.lock(Arc::new(TrackedFrame::new(0, d0, Arc::clone(&m0))), &ScrollStaticMask::default());
        let loc = tracker.displacement(&m1, &m0, 0..h, 0, None, false, None);
        assert_ne!(
            loc,
            LandmarkLocation::Found(distance as i32),
            "exact periodic overlap period={period} must not guess direction"
        );
    }

    // 2. Nearly repeated card: without history -> ambiguous; WITH prior history contradicting
    // the false backward position -> resolves true `Found(240)`.
    let a = 700usize;
    let dy = 240usize;
    let back = 280usize;
    let mut page = RgbaFrame::filled(w, a + h + dy, [255, 255, 255, 255]).unwrap();
    for (i, y) in (3..(a + dy + h - 10)).step_by(17).enumerate() {
        draw_text_line(&mut page, 18 + i % 4, y as i32, 49 + i % 7, i + 737, ink);
    }
    let copy_len = h - back;
    let copied_block = page.copy_rows(a..(a + copy_len)).unwrap();
    page.paste(&copied_block, 0, a + dy + back);
    for &ry in &[23usize, 75] {
        page.fill_rect(185, a + dy + back + ry, 23, 8, [56, 74, 83, 255]);
    }

    let mask = ScrollStaticMask::default();
    for up in [false, true] {
        let slice = |pos: usize| {
            let raw = page.copy_rows(pos..(pos + h)).unwrap();
            let img = if up { rotate_180(&raw) } else { raw };
            digest_and_marks(Arc::new(img))
        };
        let (da, ma) = slice(a);
        let (dnext, mnext) = slice(a + dy);
        let pair = ScrollOverlapVerifier::new(&da, &dnext, true);
        let expected_dy = if up { -(dy as i32) } else { dy as i32 };

        // Without prior history, cannot disambiguate.
        let mut no_hist = ScrollViewTracker::new();
        no_hist.lock(Arc::new(TrackedFrame::new(0, Arc::clone(&da), Arc::clone(&ma))), &mask);
        let loc_no_hist = no_hist.displacement(&mnext, &ma, 0..h, 0, None, false, Some(&pair));
        assert_ne!(loc_no_hist, LandmarkLocation::Found(expected_dy), "up={up}");

        // With prior checkpoints along [0, 140, 280, 420, 560, a], history refutes backward match.
        let mut with_hist = ScrollViewTracker::new();
        for &p in &[0usize, 140, 280, 420, 560, a] {
            let (dp, mp) = slice(p);
            let coord = if up { -(p as i32) } else { p as i32 };
            with_hist.lock(Arc::new(TrackedFrame::new(coord, dp, mp)), &mask);
        }
        let last_marks = Arc::clone(&with_hist.last().unwrap().marks);
        let loc_hist =
            with_hist.displacement(&mnext, &last_marks, 0..h, 0, None, false, Some(&pair));
        assert_eq!(loc_hist, LandmarkLocation::Found(expected_dy), "up={up}");
    }
}

#[test]
fn view_tracker_recovery_clipped_edge_ink_and_blank_interpolation() {
    // 1. Clipped edge ink: `d1` (40..160) and `d2` (115..235) are separated by `dy = 75`
    // (<= 2/3 of 120px body) with only 4 rows of ink in the overlap (115..119) followed by blank
    // rows (119..160) so 6px-span landmarks return `Missing`, yet `clipped_step` recovers `dy = 75`.
    let w = 240usize;
    let h = 120usize;
    let mut page = RgbaFrame::filled(w, 400, [255, 255, 255, 255]).unwrap();
    for (i, y) in (2..108usize).step_by(10).enumerate() {
        draw_text_line(&mut page, 10, y as i32, 22, 100 + i, [25, 35, 50, 255]);
    }
    // Thin 2-row ink strip right at page rows 115..117 (vertical span=1 < 3 so landmarks
    // return `Missing`, yet `clipped_step` recovers `dy = 75` via exact edge `ink_key` + pixel match).
    for row in 115..117 {
        for x in (12..210).step_by(5) {
            let tone = ((row * 37 + x * 13) & 127) as u8;
            page.fill_rect(x, row, 3, 1, [tone, tone + 20, tone + 40, 255]);
        }
    }
    for (i, y) in (165..380usize).step_by(12).enumerate() {
        draw_text_line(&mut page, 10, y as i32, 22, 200 + i, [25, 35, 50, 255]);
    }
    let slice = |top: usize| digest_and_marks(Arc::new(page.copy_rows(top..(top + h)).unwrap()));

    let (d0, m0) = slice(0);
    let (d1, m1) = slice(40);
    let (d2, m2) = slice(115);
    let (d3, m3) = slice(145);

    let mut tracker = ScrollViewTracker::new();
    let mask = ScrollStaticMask::default();
    tracker.lock(Arc::new(TrackedFrame::new(0, d0, m0)), &mask);
    tracker.lock(Arc::new(TrackedFrame::new(40, d1, m1)), &mask);
    let _ = tracker.miss(d2, m2);

    let no_shares = |_: &HashSet<u64>| false;
    let ctx = RecoveryCanvasContext {
        is_single_frame: false,
        width: w,
        has_overlays: false,
        last_change: Some(RecoveryChangeRecord {
            above: false,
            edge_top: 0,
        }),
        last_change_matches_tracker: true,
        prev_change: None,
        shares_ink: &no_shares,
    };
    let rec = tracker
        .recovery(&ctx, &d3, &m3, 1)
        .expect("clipped edge ink should recover thin 4px overlap");
    assert_eq!(rec.first_top, 115);
    assert_eq!(rec.total_top, 145);
    assert!(rec.blank.is_none());

    // 2. Pure-blank deceleration interpolation (`blank_step`):
    // `d0` at 0, `d1` at 90 (`a = 90`), pure blank gap at rows 160..290 (130 blank rows),
    // `d2` at 160 (`dy = 70`), `d3` at 215 (`step = 55`, `round(sqrt(90 * 55)) == 70`).
    let bh = 200usize;
    let mut blank_page = RgbaFrame::filled(w, 500, [255, 255, 255, 255]).unwrap();
    for (i, y) in (4..150usize).step_by(12).enumerate() {
        draw_text_line(&mut blank_page, 12, y as i32, 22, 400 + i, [30, 35, 45, 255]);
    }
    for (i, y) in (294..488usize).step_by(12).enumerate() {
        draw_text_line(&mut blank_page, 12, y as i32, 22, 700 + i, [30, 35, 45, 255]);
    }
    let bslice =
        |top: usize| digest_and_marks(Arc::new(blank_page.copy_rows(top..(top + bh)).unwrap()));
    let (bd0, bm0) = bslice(0);
    let (bd1, bm1) = bslice(90);
    let (bd2, bm2) = bslice(160);
    let (bd3, bm3) = bslice(215);

    let mut btracker = ScrollViewTracker::new();
    btracker.lock(Arc::new(TrackedFrame::new(0, bd0, bm0)), &mask);
    btracker.lock(Arc::new(TrackedFrame::new(90, bd1, bm1)), &mask);
    let _ = btracker.miss(bd2, bm2);
    let bctx = RecoveryCanvasContext {
        is_single_frame: false,
        width: w,
        has_overlays: false,
        last_change: Some(RecoveryChangeRecord {
            above: false,
            edge_top: 0,
        }),
        last_change_matches_tracker: true,
        prev_change: None,
        shares_ink: &no_shares,
    };
    let brec = btracker
        .recovery(&bctx, &bd3, &bm3, 1)
        .expect("pure-blank deceleration gap should interpolate exact spacing");
    assert_eq!(brec.first_top, 160);
    assert_eq!(brec.total_top, 215);
    assert_eq!(brec.blank, Some(160..290));
}
