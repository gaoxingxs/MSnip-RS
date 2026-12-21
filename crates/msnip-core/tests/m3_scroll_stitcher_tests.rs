//! Phase 2B M3 Scroll Stitcher end-to-end integration test suite covering
//! `ScrollPageCanvas`, `ScrollPageBreak`, `BidirectionalScrollStitcher`, and
//! `ScrollContextStitcher`.
//!
//! Ported from MSnip Swift test suites:
//! - `ScrollStitcherTests.swift`
//! - `ScrollPageBreakTests.swift`
//! - `ScrollPageEffectsTests.swift`
//! - `ScrollResyncTests.swift`
//! - `ScrollContextBandTests.swift`
//! - `ScrollContextEdgeTests.swift`

use msnip_core::geometry::Rect;
use msnip_core::scroll::{
    BidirectionalScrollStitcher, EdgeCheck, RgbaFrame, ScrollCapturePlan, ScrollContextStitcher,
    ScrollStitchAxis, ScrollStitchStepResult,
};

// ============================================================================
// Deterministic Synthetic Page & Viewport Helpers
// ============================================================================

/// Draw crisp 2px-stroke deterministic glyphs (1px misalignment immediately fails).
fn draw_text_line(
    frame: &mut RgbaFrame,
    x: usize,
    y: i32,
    chars: usize,
    seed: u32,
    ink: [u8; 4],
) {
    let mut s = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
    for c in 0..chars {
        s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let gx = x + c * 9;
        if gx + 7 >= frame.width {
            break;
        }
        let vx = gx + ((s >> 28) % 6) as usize;
        let hy = y + ((s >> 20) & 7) as i32;
        for row in 0..10i32 {
            let py = y + row;
            if py >= 0 && (py as usize) < frame.height {
                for dx in 0..2 {
                    if vx + dx < frame.width {
                        frame.set_pixel(vx + dx, py as usize, ink);
                    }
                }
            }
        }
        for dy in 0..2i32 {
            let py = hy + dy;
            if py >= 0 && (py as usize) < frame.height {
                for dx in 0..7 {
                    if gx + dx < frame.width {
                        frame.set_pixel(gx + dx, py as usize, ink);
                    }
                }
            }
        }
    }
}

/// Build a rich article page with unique lines across all 16 horizontal lanes.
fn make_article(width: usize, height: usize, seed_base: u32) -> RgbaFrame {
    let mut page = RgbaFrame::filled(width, height, [252, 252, 254, 255]).unwrap();
    let mut y = 10i32;
    let mut i = 0u32;
    while (y as usize) + 14 < height {
        let is_head = i.is_multiple_of(8);
        let fg = if is_head {
            [20, 48, 128, 255]
        } else {
            [
                32 + ((i * 17) % 40) as u8,
                36 + ((i * 29) % 40) as u8,
                44 + ((i * 43) % 50) as u8,
                255,
            ]
        };
        let x0 = 8 + ((i as usize * 7) % 14);
        let chars = ((width.saturating_sub(x0 + 18)) / 9).max(8);
        draw_text_line(&mut page, x0, y, chars, seed_base + i, fg);
        if is_head && (y as usize) + 12 < height {
            page.fill_rect(8, (y + 12) as usize, width.saturating_sub(16), 1, [210, 218, 232, 255]);
        }
        y += if is_head { 22 } else { 16 };
        i += 1;
    }
    page
}

/// Render a viewport frame with optional sticky top/bottom chrome over `doc`.
fn render_viewport_with_chrome(
    doc: &RgbaFrame,
    offset_y: usize,
    viewport_h: usize,
    sticky_top_h: usize,
    sticky_bot_h: usize,
) -> RgbaFrame {
    let w = doc.width;
    let body_h = viewport_h - sticky_top_h - sticky_bot_h;
    let mut frame = RgbaFrame::filled(w, viewport_h, [252, 252, 254, 255]).unwrap();

    if let Some(body) = doc.copy_rows(offset_y..(offset_y + body_h)) {
        frame.paste(&body, 0, sticky_top_h);
    }
    if sticky_top_h > 0 {
        frame.fill_rect(0, 0, w, sticky_top_h, [238, 241, 246, 255]);
        draw_text_line(&mut frame, 12, (sticky_top_h as i32 - 10) / 2, 16, 9001, [24, 28, 36, 255]);
        frame.fill_rect(0, sticky_top_h - 1, w, 1, [188, 194, 206, 255]);
    }
    if sticky_bot_h > 0 {
        let y0 = viewport_h - sticky_bot_h;
        frame.fill_rect(0, y0, w, sticky_bot_h, [238, 241, 246, 255]);
        frame.fill_rect(0, y0, w, 1, [188, 194, 206, 255]);
        draw_text_line(&mut frame, 12, y0 as i32 + (sticky_bot_h as i32 - 10) / 2, 14, 9002, [40, 46, 58, 255]);
    }
    frame
}

fn slice_rows(page: &RgbaFrame, y: usize, h: usize) -> RgbaFrame {
    page.copy_rows(y..(y + h)).expect("slice within page bounds")
}

fn pixel_at(frame: &RgbaFrame, x: usize, y: usize) -> [u8; 4] {
    let i = (y * frame.width + x) * 4;
    [
        frame.pixels[i],
        frame.pixels[i + 1],
        frame.pixels[i + 2],
        frame.pixels[i + 3],
    ]
}

fn draw_floating_button(frame: &mut RgbaFrame, y: usize) {
    let bx = frame.width - 52;
    frame.fill_rect(bx, y, 28, 28, [26, 118, 232, 255]);
    frame.fill_rect(bx + 6, y + 12, 16, 4, [255, 255, 255, 255]);
    frame.fill_rect(bx + 12, y + 6, 4, 16, [255, 255, 255, 255]);
}

// ============================================================================
// 1. ScrollStitcherTests (sticky chrome, backscroll, deep revisit, undo, limits)
// ============================================================================

#[test]
fn sticky_chrome_backscroll_and_lost_overlap() {
    let (vw, vh, top_h, bot_h) = (280, 240, 36, 32);
    let body_h = vh - top_h - bot_h;
    let doc = make_article(vw, 1000, 100);
    let frame = |off| render_viewport_with_chrome(&doc, off, vh, top_h, bot_h);

    let stitcher = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);
    assert_eq!(
        stitcher.ingest(&frame(0)),
        ScrollStitchStepResult::Initialized {
            width_px: vw,
            height_px: vh,
        }
    );
    assert_eq!(stitcher.ingest(&frame(0)), ScrollStitchStepResult::Unchanged);

    assert_eq!(
        stitcher.ingest(&frame(50)),
        ScrollStitchStepResult::Appended {
            added_px: 50,
            total_height_px: vh + 50,
        }
    );
    assert_eq!(
        stitcher.ingest(&frame(114)),
        ScrollStitchStepResult::Appended {
            added_px: 64,
            total_height_px: vh + 114,
        }
    );
    assert_eq!(
        stitcher.ingest(&frame(89)),
        ScrollStitchStepResult::ScrolledBackward
    );
    assert_eq!(
        stitcher.ingest(&frame(164)),
        ScrollStitchStepResult::Appended {
            added_px: 50,
            total_height_px: vh + 164,
        }
    );
    assert_eq!(
        stitcher.ingest(&frame(600)),
        ScrollStitchStepResult::MismatchLostOverlap
    );

    let final_img = stitcher.render_final_image().expect("final image");
    assert_eq!(final_img.width, vw);
    assert_eq!(final_img.height, top_h + body_h + 164 + bot_h);

    // Verify no sticky header leaked into the stitched middle body.
    let expected_body = doc.copy_rows(0..(body_h + 164)).unwrap();
    let actual_body = final_img.copy_rows(top_h..(top_h + body_h + 164)).unwrap();
    assert_eq!(actual_body.pixels, expected_body.pixels);
}

#[test]
fn deep_backscroll_vertical_and_horizontal() {
    let doc = make_article(280, 1400, 200);
    for axis in ScrollStitchAxis::ALL {
        let make = |offset: usize| -> RgbaFrame {
            let f = render_viewport_with_chrome(&doc, offset, 240, 36, 32);
            if axis == ScrollStitchAxis::Vertical {
                f
            } else {
                f.rotate_90_ccw().unwrap()
            }
        };
        let direct = BidirectionalScrollStitcher::new(axis);
        let reviewed = BidirectionalScrollStitcher::with_limits(32_000, axis, 1, 200_000_000);

        for offset in (0..=600).step_by(50) {
            let img = make(offset);
            let _ = direct.ingest(&img);
            let _ = reviewed.ingest(&img);
        }
        assert_eq!(reviewed.total_height_px(), 840);

        for offset in [0, 48, 109, 215, 367, 556, 600, 127, 183, 247, 397, 537] {
            let _ = reviewed.ingest(&make(offset));
            assert_eq!(
                reviewed.total_height_px(),
                840,
                "revisit offset {offset} must preserve length ({axis:?})"
            );
        }
        assert_eq!(reviewed.render_final_image(), direct.render_final_image());

        let next = make(648);
        let _ = direct.ingest(&next);
        assert_eq!(
            reviewed.ingest(&next),
            ScrollStitchStepResult::Appended {
                added_px: 48,
                total_height_px: 888,
            }
        );
        assert_eq!(reviewed.finish_and_render(), direct.finish_and_render());
    }
}

#[test]
fn consuming_export_undo_budget_and_pixel_limit() {
    let doc = make_article(280, 900, 300);
    let frames: Vec<RgbaFrame> = (0..=8)
        .map(|i| render_viewport_with_chrome(&doc, i * 50, 240, 36, 32))
        .collect();

    for axis in ScrollStitchAxis::ALL {
        let input: Vec<RgbaFrame> = if axis == ScrollStitchAxis::Vertical {
            frames.clone()
        } else {
            frames.iter().map(|f| f.rotate_90_ccw().unwrap()).collect()
        };
        let stitcher = BidirectionalScrollStitcher::with_limits(32_000, axis, 1, 200_000_000);
        for f in &input[..8] {
            let _ = stitcher.ingest(f);
        }
        let before = stitcher.render_final_image().unwrap();
        assert_eq!(
            stitcher.ingest(&input[8]),
            ScrollStitchStepResult::Appended {
                added_px: 50,
                total_height_px: 640,
            }
        );
        let expected = stitcher.render_final_image().unwrap();
        assert!(stitcher.undo_last_append());
        assert!(!stitcher.can_undo_append());
        assert_eq!(stitcher.render_final_image().unwrap(), before);

        let _ = stitcher.ingest(&input[8]);
        assert_eq!(stitcher.finish_and_render().unwrap(), expected);
        assert!(stitcher.finish_and_render().is_none());
        assert_eq!(stitcher.ingest(&input[1]), ScrollStitchStepResult::Unchanged);
        assert!(stitcher.render_preview(120, 240).is_none());
        assert!(!stitcher.can_undo_append());

        stitcher.reset(axis);
        let _ = stitcher.ingest(&input[0]);
        assert_eq!(stitcher.finish_and_render().unwrap(), input[0]);
    }

    // Output pixel budget limit.
    let limited = BidirectionalScrollStitcher::with_limits(
        32_000,
        ScrollStitchAxis::Vertical,
        64 * 1024 * 1024,
        280 * 313,
    );
    let _ = limited.ingest(&frames[0]);
    let _ = limited.ingest(&frames[1]);
    assert_eq!(
        limited.ingest(&frames[2]),
        ScrollStitchStepResult::ReachedHeightLimit
    );
    let out = limited.finish_and_render().unwrap();
    assert_eq!(out.height, 313);
}

// ============================================================================
// 2. ScrollPageBreakTests (2px gray divider, backfill close, stationary guard)
// ============================================================================

#[test]
fn page_break_divider_and_backfill_bridge_both_directions() {
    let page = make_article(320, 1040, 400);
    let h = 260usize;

    for above in [false, true] {
        let s = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);
        let pos_of = |p: usize| if above { 780 - p } else { p };

        // Segment 1: 0 -> 80 -> 160 (420px).
        for p in [0, 80, 160] {
            let _ = s.ingest(&slice_rows(&page, pos_of(p), h));
        }
        assert_eq!(s.total_height_px(), 420);
        assert!(s.page_breaks().is_empty());

        // Unbridgeable jump past 160+260=420 to 500, then >=2 forward steps totaling >= h/3.
        for p in [500, 570, 670, 780] {
            let _ = s.ingest(&slice_rows(&page, pos_of(p), h));
        }
        let breaks = s.page_breaks();
        assert_eq!(breaks.len(), 1, "expected 1 page break (above={above})");
        assert_eq!(breaks[0].row_end - breaks[0].row_start, 2);

        let split_img = s.render_final_image().unwrap();
        let cut = breaks[0].row_start;
        // Verify exact 2px gray divider [128, 128, 128, 255].
        for row in cut..(cut + 2) {
            for x in 0..split_img.width {
                assert_eq!(pixel_at(&split_img, x, row), [128, 128, 128, 255]);
            }
        }

        // Backfill the missing gap (270 covers 270..530, bridging 420 and 500).
        let _ = s.ingest(&slice_rows(&page, pos_of(270), h));
        assert!(
            s.page_breaks().iter().all(|b| b.joined && b.row_start == b.row_end),
            "backfill should close the gap and remove divider (above={above})"
        );
        let final_img = s.finish_and_render().unwrap();
        assert_eq!(final_img, page, "closed gap must match full page byte-for-byte");
    }
}

#[test]
fn page_break_conflicting_thin_overlap_waits_for_clean_frame() {
    let page = make_article(320, 1040, 500);
    let h = 260usize;

    for above in [false, true] {
        let s = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);
        let frame = |p: usize| slice_rows(&page, if above { 780 - p } else { p }, h);

        for p in [0, 80, 160, 500, 570, 670, 780] {
            let _ = s.ingest(&frame(p));
        }
        let split = s.render_final_image().unwrap();
        assert_eq!(s.page_breaks().len(), 1);

        // Corrupt a strip inside the thin overlap zone of the bridge frame.
        let mut dirty = frame(270);
        dirty.fill_rect(20, if above { 12 } else { 244 }, 24, 3, [173, 190, 212, 255]);
        let _ = s.ingest(&dirty);
        assert_eq!(
            s.render_final_image().unwrap(),
            split,
            "conflicting thin bridge must keep split intact (above={above})"
        );

        // Clean bridge closes the gap immediately.
        let _ = s.ingest(&frame(270));
        assert_eq!(s.finish_and_render().unwrap(), page);
    }
}

#[test]
fn page_break_stationary_ink_blocks_bogus_split() {
    let page = make_article(320, 1500, 600);
    let h = 260usize;

    for above in [false, true] {
        let s = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);
        let send = |offset: usize| {
            let mut f = slice_rows(&page, if above { 900 - offset } else { offset }, h);
            // Full-height stationary unique ink stripe in the middle lane.
            for y in 0..h {
                f.fill_rect(189, y, 19, 1, [248, 248, 248, 255]);
                let w = 2 + (y * 37 + y / 13) % 14;
                f.fill_rect(190, y, w, 1, [(y % 211) as u8, 36, 47, 255]);
            }
            let _ = s.ingest(&f);
        };
        for off in [0, 80, 160] {
            send(off);
        }
        let before = s.render_final_image().unwrap();
        assert_eq!(before.height, 420);

        // Jumping while the middle stripe stays anchored in place must not create a new segment.
        for off in [620, 690, 770] {
            send(off);
        }
        assert_eq!(s.finish_and_render().unwrap(), before);
    }
}

#[test]
fn page_break_gaps_on_both_ends_and_undo() {
    let page = make_article(320, 1660, 700);
    let h = 260usize;
    let s = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);

    // Start in the middle, extend downward across a gap, then jump upward across a gap.
    for p in [600, 680, 760, 1100, 1180, 1280, 1400] {
        let _ = s.ingest(&slice_rows(&page, p, h));
    }
    assert_eq!(s.page_breaks().len(), 1);
    let after_first_gap = s.total_height_px();

    // Return to main canvas and jump above it.
    for p in [600, 260, 180, 80, 0] {
        let _ = s.ingest(&slice_rows(&page, p, h));
    }
    assert_eq!(s.page_breaks().len(), 2);
    assert!(s.total_height_px() > after_first_gap);

    // Undo removes the outer gap segment cleanly.
    assert!(s.undo_last_append());
    assert_eq!(s.page_breaks().len(), 1);
}

// ============================================================================
// 3. ScrollPageEffectsTests (animation, modal sheet, overlay refresh, hover)
// ============================================================================

#[test]
fn motion_inside_stationary_page_holds_viewport_then_tracks_scroll() {
    let page = make_article(320, 700, 800);
    let source = make_article(320, 450, 850);
    let h = 224usize;
    let s = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);

    let frame = |top: usize, anim: usize| -> RgbaFrame {
        let mut f = slice_rows(&page, top, h);
        for row in 72..164 {
            let src_off = ((row + anim) * 320 + 14) * 4;
            let dst_off = (row * 320 + 94) * 4;
            let len = (217 - 94) * 4;
            f.pixels[dst_off..dst_off + len].copy_from_slice(&source.pixels[src_off..src_off + len]);
        }
        f
    };

    let _ = s.ingest(&frame(0, 0));
    for shift in [5, 11, 18, 18] {
        assert_eq!(s.ingest(&frame(0, shift)), ScrollStitchStepResult::Unchanged);
    }
    assert_eq!(s.total_height_px(), h);
    assert_eq!(s.prepended_length_px(), 0);

    let _ = s.ingest(&frame(65, 22));
    assert_eq!(s.total_height_px(), h + 65);
}

#[test]
fn dimmed_sign_in_sheet_pauses_and_resumes_exact() {
    let page = make_article(320, 720, 900);
    let h = 224usize;

    for direction in [1i32, -1i32] {
        let start = 280i32;
        let s = ScrollContextStitcher::new();
        let capture = |dist: i32, sheet: bool| -> ScrollStitchStepResult {
            let y = (start + direction * dist) as usize;
            let mut f = slice_rows(&page, y, h);
            if sheet {
                for px in f.pixels.as_chunks_mut::<4>().0 {
                    px[0] = (px[0] as usize * 3 / 5) as u8;
                    px[1] = (px[1] as usize * 3 / 5) as u8;
                    px[2] = (px[2] as usize * 3 / 5) as u8;
                }
                f.fill_rect(70, 57, 180, 110, [255, 255, 255, 255]);
                f.fill_rect(112, 122, 96, 19, [42, 98, 198, 255]);
            }
            s.ingest(&f, true)
        };

        for d in [0, 29, 55] {
            let _ = capture(d, false);
        }
        for d in [76, 98, 122, 144] {
            let step = capture(d, true);
            let preview = s.render_preview(64, 80).unwrap();
            assert_eq!(step, ScrollStitchStepResult::MismatchLostOverlap);
            assert_eq!(s.total_height_px(), h + 55);
            assert!(preview.view_start_px.is_none());
        }
        for d in [64, 85, 120, 153] {
            let _ = capture(d, false);
        }
        let top = if direction == 1 {
            start as usize
        } else {
            (start - 153) as usize
        };
        let expected = slice_rows(&page, top, h + 153);
        assert_eq!(s.finish_and_render().unwrap(), expected);
    }
}

#[test]
fn stationary_overlay_fadeout_refreshes_preview_and_hover_keeps_clean_body() {
    let page = make_article(320, 544, 1000);
    let h = 224usize;
    let last = page.height - h;

    // 1. Floating button disappears on final stationary frame -> Refreshed, then Unchanged.
    let s = ScrollContextStitcher::new();
    for o in (0..=last).step_by(32) {
        let mut f = slice_rows(&page, o, h);
        draw_floating_button(&mut f, 180);
        let _ = s.ingest(&f, true);
    }
    let before = s.render_preview(page.width, page.height).unwrap().image;
    let clean = slice_rows(&page, last, h);
    assert_eq!(s.ingest(&clean, true), ScrollStitchStepResult::Refreshed);
    assert_eq!(s.total_height_px(), page.height);
    assert_eq!(s.ingest(&clean, true), ScrollStitchStepResult::Unchanged);
    let after = s.render_preview(page.width, page.height).unwrap().image;
    let exported = s.finish_and_render().unwrap();
    assert_ne!(before.pixels, after.pixels);
    assert_eq!(after.pixels, exported.pixels);

    // 2. Hover badge on stationary frame does not corrupt stitched body.
    let s2 = ScrollContextStitcher::new();
    for y in [0usize, 84, 155] {
        let _ = s2.ingest(&slice_rows(&page, y, h), true);
        let mut hovered = slice_rows(&page, y, h);
        hovered.fill_rect(155, 113, 16, 20, [16, 88, 184, 255]);
        assert_eq!(s2.ingest(&hovered, true), ScrollStitchStepResult::Unchanged);
        assert_eq!(s2.position_px(), Some(y as i32));
    }
    let _ = s2.ingest(&slice_rows(&page, 208, h), true);
    assert_eq!(
        s2.finish_and_render().unwrap(),
        slice_rows(&page, 0, h + 208)
    );
}

#[test]
fn header_separator_line_over_fixed_directory_preserved_on_reversal() {
    let (w, h, bar, left) = (320usize, 220usize, 24usize, 72usize);
    let page = make_article(w, 1160, 1100);
    let s = BidirectionalScrollStitcher::new(ScrollStitchAxis::Vertical);

    for pos in [
        412, 352, 299, 238, 177, 115, 61, 0, 61, 119, 183, 245, 313, 375, 437, 500,
    ] {
        let mut f = slice_rows(&page, pos, h);
        f.fill_rect(0, 0, left, h, [255, 255, 255, 255]);
        for y in (bar + 12..h - 5).step_by(17) {
            f.fill_rect(5, y, 58 - y % 11, 3, [45, 48, 54, 255]);
        }
        for y in 0..bar {
            for x in left..w {
                let p = pixel_at(&f, x, y);
                let v = (160 + p[0] as usize / 3) as u8;
                f.set_pixel(x, y, [v, v, v, 255]);
            }
        }
        f.fill_rect(0, bar, w, 1, [130, 130, 130, 255]);
        let _ = s.ingest(&f);
    }

    let out = s.finish_and_render().unwrap();
    assert_eq!(out.height, h + 500);
    for x in 0..w {
        assert_eq!(
            pixel_at(&out, x, bar)[0],
            130,
            "1px fixed separator at row {bar} must stay intact across x={x}"
        );
    }
}

// ============================================================================
// 4. ScrollResyncTests (repeated card in history, sidebar + fast jump)
// ============================================================================

#[test]
fn repeated_card_in_history_does_not_jump_back() {
    let (w, h, start, step, end) = (320usize, 400usize, 1200usize, 64usize, 1424usize);
    let mut page = make_article(w, end + h, 1200);
    let pitch = w * 4;
    let copy_band = |p: &mut RgbaFrame, src: usize, dst: usize, count: usize| {
        let rows = p.pixels[(src * pitch)..((src + count) * pitch)].to_vec();
        p.pixels[(dst * pitch)..((dst + count) * pitch)].copy_from_slice(&rows);
    };
    copy_band(&mut page, start, start + 320, h + step - 320);
    copy_band(&mut page, start + step, 126, 275);

    let s = ScrollContextStitcher::new();
    for y in (0..=start).step_by(80) {
        let _ = s.ingest(&slice_rows(&page, y, h), true);
    }
    assert_eq!(s.total_height_px(), start + h);

    for y in [start + step, start + step + 80, end] {
        let _ = s.ingest(&slice_rows(&page, y, h), true);
        assert!(
            s.position_px().is_none() || s.position_px() == Some(y as i32),
            "repeated footer must not jump back to old position at y={y}, got {:?}",
            s.position_px()
        );
    }
    assert_eq!(s.position_px(), Some(end as i32));
    let _ = s.ingest(&slice_rows(&page, 500, h), true);
    assert_eq!(s.position_px(), Some(500));
    assert_eq!(s.finish_and_render().unwrap(), page);
}

// ============================================================================
// 5. ScrollContextBandTests (short selection expansion, interrupted size, horizontal)
// ============================================================================

#[test]
fn context_band_short_selection_and_interrupted_size_recovery() {
    let page = make_article(360, 1100, 1300);
    let plan = ScrollCapturePlan::new(
        Rect::new(0.0, 180.0, 360.0, 120.0),
        Rect::new(0.0, 0.0, 360.0, 480.0),
        1.0,
        ScrollStitchAxis::Vertical,
    );
    let s = ScrollContextStitcher::with_capture_plan(plan);

    for off in [0usize, 70, 140, 210] {
        let _ = s.ingest(&slice_rows(&page, off, 480), true);
    }
    assert_eq!(s.total_height_px(), 120 + 210);
    assert!(s.context_rows().is_some());

    // Size change mid-session must pause and hide preview locator.
    let wrong_size = RgbaFrame::filled(320, 400, [240, 240, 240, 255]).unwrap();
    assert!(s.ingest(&wrong_size, true).lost_overlap());
    assert!(s.render_preview(180, 600).unwrap().view_start_px.is_none());

    // Restoring original capture size resumes seamlessly.
    for off in [210usize, 280, 360] {
        let _ = s.ingest(&slice_rows(&page, off, 480), true);
    }
    assert_eq!(s.total_height_px(), 120 + 360);
    assert_eq!(
        s.finish_and_render().unwrap(),
        slice_rows(&page, 180, 120 + 360)
    );
}

#[test]
fn context_band_horizontal_capture_plan_roundtrip() {
    let page_v = make_article(360, 1100, 1400);
    let plan = ScrollCapturePlan::new(
        Rect::new(180.0, 0.0, 120.0, 360.0),
        Rect::new(0.0, 0.0, 480.0, 360.0),
        1.0,
        ScrollStitchAxis::Horizontal,
    );
    let s = ScrollContextStitcher::with_capture_plan(plan);
    assert_eq!(s.axis(), ScrollStitchAxis::Horizontal);

    for off in [0usize, 90, 180, 270, 360, 360] {
        let h_frame = slice_rows(&page_v, off, 480).rotate_90_ccw().unwrap();
        let _ = s.ingest(&h_frame, true);
    }
    assert_eq!(s.confirm_edge(true), EdgeCheck::Reached { new: true });
    let out = s.finish_and_render().unwrap();
    // Output is horizontal: height == 360, width == 360 + 120 + 180 (edge supplement).
    assert_eq!(out.height, 360);
    assert_eq!(out.width, 360 + 120 + 180);
    let expected = slice_rows(&page_v, 180, 360 + 120 + 180)
        .rotate_90_ccw()
        .unwrap();
    assert_eq!(out, expected);
}

// ============================================================================
// 6. ScrollContextEdgeTests (rubber-band bounce, growth after bounce, idle, visual rebound)
// ============================================================================

#[test]
fn rubber_band_bounce_with_edge_mark_trims_overscroll_and_allows_growth() {
    let (w, win_h) = (320usize, 260usize);
    let page = make_article(w, 700, 1500);
    let extra = make_article(w, 40, 1550).copy_rows(8..32).unwrap();
    let end = page.height - win_h;

    for at_end in [true, false] {
        let s = ScrollContextStitcher::new();
        let mut offsets: Vec<usize> = (0..=end).step_by(40).collect();
        if !at_end {
            offsets.reverse();
        }
        for o in offsets {
            let _ = s.ingest(&slice_rows(&page, o, win_h), true);
        }
        assert_eq!(s.total_height_px(), page.height);

        let mark = s.edge_mark(at_end).expect("edge mark before bounce");
        let mut padded = RgbaFrame::filled(w, page.height + 40, [255, 255, 255, 255]).unwrap();
        padded.paste(&page, 0, if at_end { 0 } else { 40 });
        let base_y = if at_end { end } else { 40 };

        // Multi-step rubber-band pull exceeding undo capacity.
        for pull in (2..=36).step_by(2) {
            let y = if at_end { base_y + pull } else { base_y - pull };
            let _ = s.ingest(&slice_rows(&padded, y, win_h), true);
        }
        // Snap back to true page edge.
        let edge_off = if at_end { end } else { 0 };
        let _ = s.ingest(&slice_rows(&page, edge_off, win_h), true);
        assert_eq!(s.check_edge(mark), EdgeCheck::Waiting);
        assert_eq!(s.check_edge(mark), EdgeCheck::Reached { new: true });
        assert_eq!(s.total_height_px(), page.height);

        // Newly loaded content extends cleanly from the true edge (not the discarded bounce).
        let mut extended = RgbaFrame::filled(w, page.height + extra.height, [255, 255, 255, 255]).unwrap();
        if at_end {
            extended.paste(&page, 0, 0);
            extended.paste(&extra, 0, page.height);
        } else {
            extended.paste(&extra, 0, 0);
            extended.paste(&page, 0, extra.height);
        }
        let grow_frame = if at_end {
            slice_rows(&extended, extended.height - win_h, win_h)
        } else {
            slice_rows(&extended, 0, win_h)
        };
        assert_eq!(
            s.ingest(&grow_frame, true),
            ScrollStitchStepResult::Appended {
                added_px: extra.height,
                total_height_px: page.height + extra.height,
            }
        );
        assert!(s.undo_last_append());
        assert_eq!(s.total_height_px(), page.height);
        let _ = s.ingest(&grow_frame, true);
        assert_eq!(s.finish_and_render().unwrap(), extended);
    }
}

#[test]
fn idle_reflow_candidate_ignored_when_popup_dismissed() {
    let page = make_article(320, 700, 1600);
    let popup = make_article(320, 700, 1699);
    let h = 260usize;

    let s = ScrollContextStitcher::new();
    s.set_selection_rows(Some(96..192));
    let first = slice_rows(&page, 0, h);
    let _ = s.ingest(&first, true);
    // Idle frame with unrelated popup must not replace initial frame.
    assert_eq!(
        s.ingest(&slice_rows(&popup, 200, h), false),
        ScrollStitchStepResult::Unchanged
    );
    let mark = s.edge_mark(false).expect("top edge mark");
    let _ = s.ingest(&first, true);
    assert_eq!(s.check_edge(mark), EdgeCheck::Waiting);
    assert_eq!(s.check_edge(mark), EdgeCheck::Reached { new: true });

    for y in (40..=(page.height - h)).step_by(40) {
        let _ = s.ingest(&slice_rows(&page, y, h), true);
    }
    let _ = s.confirm_edge(true);
    assert_eq!(s.finish_and_render().unwrap(), page);
}

#[test]
fn visual_rebound_without_wheel_requires_pinned_scrollbar_and_clean_margin() {
    let (w, h, end) = (320usize, 260usize, 520usize);
    let page = make_article(w, h + end, 1700);

    for down in [true, false] {
        let make_frame = |offset: usize, inset: usize, ink_x: Option<usize>| -> RgbaFrame {
            let mut f = RgbaFrame::filled(w, h, [255, 255, 255, 255]).unwrap();
            for y in 0..h {
                let src_y = if down {
                    y as isize + offset as isize
                } else {
                    y as isize + end as isize - offset as isize
                };
                if src_y >= 0 && (src_y as usize) < page.height {
                    let sy = src_y as usize;
                    let pitch = w * 4;
                    f.pixels[y * pitch..(y + 1) * pitch]
                        .copy_from_slice(&page.pixels[sy * pitch..(sy + 1) * pitch]);
                }
            }
            if let Some(ix) = ink_x {
                let width = if ix == 0 { w } else { 3 };
                let row = if down { h - 3 } else { 2 };
                f.fill_rect(ix, row, width, 1, [38, 48, 53, 255]);
            }
            // Right-edge scrollbar track + thumb.
            let thumb_h = 74usize;
            let top = inset + 3;
            f.fill_rect(w - 15, 0, 15, h, [44, 44, 44, 255]);
            let ty = if down { h - top - thumb_h } else { top };
            f.fill_rect(w - 11, ty, 8, thumb_h, [108, 108, 108, 255]);
            f
        };

        // Positive case: scrollbar reaches end and stays pinned while clean white margin rebounds.
        let s = ScrollContextStitcher::new();
        for p in (0..=480).step_by(80) {
            let _ = s.ingest(&make_frame(p, (end - p) * 74 / h, None), true);
        }
        let _ = s.ingest(&make_frame(end + 12, 0, None), true);
        let _ = s.ingest(&make_frame(end, 0, None), true);
        assert_eq!(
            s.confirm_edge(down),
            EdgeCheck::Reached { new: true },
            "visual rebound with pinned thumb should settle (down={down})"
        );
        assert_eq!(s.total_height_px(), page.height);

        // Negative case: ink inside the exited margin blocks trimming.
        let s_ink = ScrollContextStitcher::new();
        for p in (0..=480).step_by(80) {
            let _ = s_ink.ingest(&make_frame(p, (end - p) * 74 / h, None), true);
        }
        let _ = s_ink.ingest(&make_frame(end + 12, 0, Some(w / 2)), true);
        let _ = s_ink.ingest(&make_frame(end, 0, None), true);
        assert_eq!(s_ink.confirm_edge(down), EdgeCheck::Stale);
        assert_eq!(s_ink.total_height_px(), page.height + 12);
    }
}
