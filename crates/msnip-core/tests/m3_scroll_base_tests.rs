//! Phase 1 M3 Scroll Longshot foundation tests:
//! - Full port of `ScrollAutoPilotTests.swift` (14 test cases)
//! - Full port of `ScrollInputActivityTests.swift` policy suite (6 test cases)
//! - Thorough unit tests for `image`, `frame_digest`, `overlap_verifier`,
//!   `landmarks`, `landmark_evidence`, `static_mask`, and `capture_plan`.

use std::sync::Arc;

use msnip_core::geometry::{Point, Rect};
use msnip_core::scroll::{
    AutoPilotCommand, AutoPilotDirection, AutoPilotEnd, AutoPilotSignal, DisplacementOptions,
    FrameStorage, JointOptions, LandmarkLocation, RgbaFrame, ScrollAutoPilot, ScrollCapturePlan,
    ScrollContextGeometry, ScrollEndCoverage, ScrollFrameDigest, ScrollInputActivity,
    ScrollLandmarks, ScrollOverlapVerifier, ScrollPixelRect, ScrollStaticMask, ScrollStitchAxis,
    ScrollStripCanvas, ViewPosition, classify_context_rows,
};

// ============================================================================
// Synthetic Page Helpers
// ============================================================================

/// Generate a rich deterministic multi-column article page with unique colored text-like
/// strokes on every paragraph/line so both row digests and 16-lane landmarks have unique keys.
fn make_article_page(width: usize, height: usize) -> RgbaFrame {
    let mut frame = RgbaFrame::filled(width, height, [248, 248, 250, 255]).unwrap();
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || -> u64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    // Draw varied text lines every 14px with distinct word widths, colors, and vertical glyph strokes.
    let mut y = 6usize;
    let mut line_idx = 0usize;
    while y + 10 < height {
        let is_heading = line_idx.is_multiple_of(9);
        let line_h = if is_heading { 8 } else { 5 };
        let base_r = if is_heading { 25 } else { 35 + ((line_idx * 17) % 60) as u8 };
        let base_g = if is_heading { 65 } else { 35 + ((line_idx * 29) % 60) as u8 };
        let base_b = if is_heading { 145 } else { 40 + ((line_idx * 43) % 70) as u8 };

        let mut x = 14usize;
        let max_x = width.saturating_sub(48);
        while x + 12 < max_x {
            let word_w = 10 + (next_u64() as usize % 34);
            let gap = 5 + (next_u64() as usize % 12);
            let end_x = (x + word_w).min(max_x);
            for gx in x..end_x {
                let h_bit = (next_u64() % 5) as usize;
                let top = y + (h_bit % 2);
                let bot = (y + line_h + (h_bit % 3)).min(height);
                if !(gx + h_bit).is_multiple_of(3) {
                    for gy in top..bot {
                        let dr = ((gx.wrapping_mul(7) ^ gy.wrapping_mul(13)) & 31) as u8;
                        let dg = ((gx.wrapping_mul(11) ^ gy.wrapping_mul(5)) & 31) as u8;
                        frame.set_pixel(
                            gx,
                            gy,
                            [
                                base_r.saturating_add(dr),
                                base_g.saturating_add(dg),
                                base_b,
                                255,
                            ],
                        );
                    }
                }
            }
            x = end_x + gap;
        }
        y += if is_heading { 18 } else { 14 };
        line_idx += 1;
    }
    frame
}

/// Overlay a static textured header and/or footer onto a frame slice.
fn draw_sticky_bar(frame: &mut RgbaFrame, y_start: usize, bar_h: usize, bg: [u8; 4], fg: [u8; 4]) {
    frame.fill_rect(0, y_start, frame.width, bar_h, bg);
    // Draw textured icons/labels inside the bar so grad >= 3 on most rows.
    for row in (y_start + 3)..(y_start + bar_h).saturating_sub(3) {
        let mut x = 12;
        while x + 8 < frame.width.saturating_sub(48) {
            if (x / 8 + row) % 2 == 0 {
                frame.fill_rect(x, row, 5, 1, fg);
            }
            x += 12;
        }
    }
    // Crisp separator border line.
    if y_start == 0 && bar_h > 0 && bar_h < frame.height {
        frame.fill_rect(0, bar_h - 1, frame.width, 1, [140, 145, 155, 255]);
    } else if y_start > 0 {
        frame.fill_rect(0, y_start, frame.width, 1, [140, 145, 155, 255]);
    }
}

/// Overlay a static textured sidebar on the left columns `0..sidebar_w`.
fn draw_static_sidebar(frame: &mut RgbaFrame, sidebar_w: usize) {
    frame.fill_rect(0, 0, sidebar_w, frame.height, [232, 236, 244, 255]);
    for (idx, row) in (8..frame.height.saturating_sub(6)).step_by(14).enumerate() {
        let item_w = (sidebar_w.saturating_sub(14)).min(30 + (idx % 4) * 14);
        frame.fill_rect(8, row, item_w, 5, [55, 65, 85, 255]);
        // Small gap inside label for intra-band horizontal edge energy.
        if item_w > 18 {
            frame.fill_rect(14 + (idx % 3) * 6, row, 3, 5, [232, 236, 244, 255]);
        }
    }
    frame.fill_rect(sidebar_w - 1, 0, 1, frame.height, [180, 185, 195, 255]);
}

// ============================================================================
// ScrollAutoPilot Tests (Ported from ScrollAutoPilotTests.swift)
// ============================================================================

struct SimulatedPage {
    height: i32,
    window: i32,
    overlap_limit: f64,
    relocks: bool,
    pos: f64,
    tracked_pos: f64,
    seen_max: i32,
    tracked: bool,
    lost_count: usize,
}

impl SimulatedPage {
    fn new(height: i32, window: i32) -> Self {
        Self {
            height,
            window,
            overlap_limit: window as f64 * 0.6,
            relocks: true,
            pos: 0.0,
            tracked_pos: 0.0,
            seen_max: window,
            tracked: true,
            lost_count: 0,
        }
    }

    fn scroll(&mut self, px: f64) {
        self.pos = (self.pos + px).clamp(0.0, (self.height - self.window) as f64);
    }

    fn process(&mut self) -> Option<AutoPilotSignal> {
        if self.tracked {
            let d = self.pos - self.tracked_pos;
            if d.abs() > self.overlap_limit {
                self.tracked = false;
                self.lost_count += 1;
                return Some(AutoPilotSignal::Lost);
            }
            if d == 0.0 {
                return None;
            }
            self.tracked_pos = self.pos;
            self.seen_max = self.seen_max.max(self.pos as i32 + self.window);
            return Some(AutoPilotSignal::Moved);
        }
        if !self.relocks || (self.seen_max as f64) - self.pos < (self.window as f64) * 0.4 {
            return None;
        }
        self.tracked = true;
        self.tracked_pos = self.pos;
        Some(AutoPilotSignal::Realigned)
    }

    fn report(&mut self, pilot: &mut ScrollAutoPilot, now: f64) {
        let previous = self.tracked_pos;
        if let Some(signal) = self.process() {
            pilot.note(signal, now, (self.tracked_pos - previous) as i32, 0);
        }
    }
}

fn run_pilot<F>(
    page: &mut SimulatedPage,
    px_per_unit_guess: f64,
    frame_every: usize,
    max_ticks: usize,
    to_px: F,
) -> (Option<AutoPilotEnd>, usize)
where
    F: Fn(i32) -> f64,
{
    let mut pilot = ScrollAutoPilot::new(page.window, px_per_unit_guess);
    for tick in 0..max_ticks {
        let now = tick as f64 / 60.0;
        match pilot.next(now, page.seen_max) {
            AutoPilotCommand::Scroll(u) => page.scroll(to_px(u)),
            AutoPilotCommand::Wait => {}
            AutoPilotCommand::Finish(end) => return (Some(end), tick),
        }
        if tick % frame_every == 0 {
            page.report(&mut pilot, now);
        }
    }
    (None, max_ticks)
}

#[test]
fn auto_pilot_ordinary_page() {
    let mut page = SimulatedPage::new(20_000, 1600);
    let (end, ticks) = run_pilot(&mut page, 2.0, 2, 40_000, |u| u as f64 * 2.0);
    assert_eq!(end, Some(AutoPilotEnd::Edge));
    assert_eq!(page.seen_max, page.height);
    assert_eq!(page.lost_count, 0);
    let seconds = ticks as f64 / 60.0;
    let speed = (page.height - page.window) as f64 / seconds;
    assert!(speed > 500.0, "ordinary page speed too slow: {speed:.1} px/s");
}

#[test]
fn auto_pilot_amplified_wheel() {
    let mut page = SimulatedPage::new(16_000, 1600);
    let (end, _) = run_pilot(&mut page, 2.0, 8, 40_000, |u| u as f64 * 16.0);
    assert_eq!(end, Some(AutoPilotEnd::Edge));
    assert_eq!(page.seen_max, page.height);
}

#[test]
fn auto_pilot_line_jumps() {
    let mut page = SimulatedPage::new(9_000, 1400);
    let (end, _) = run_pilot(&mut page, 2.0, 2, 40_000, |u| {
        (34.0_f64.max((u as f64).abs() * 2.0)).round() * if u < 0 { -1.0 } else { 1.0 }
    });
    assert_eq!(end, Some(AutoPilotEnd::Edge));
    assert_eq!(page.seen_max, page.height);
}

#[test]
fn auto_pilot_not_scrolling_ends_quickly() {
    let mut still = SimulatedPage::new(5_000, 1600);
    let (end, ticks) = run_pilot(&mut still, 2.0, 2, 40_000, |_| 0.0);
    assert_eq!(end, Some(AutoPilotEnd::NotScrolling));
    assert!((ticks as f64) / 60.0 < 4.0);
}

#[test]
fn auto_pilot_unrecoverable_loss_finishes_lost() {
    let mut stuck = SimulatedPage::new(20_000, 1600);
    stuck.relocks = false;
    let (lost, _) = run_pilot(&mut stuck, 2.0, 8, 40_000, |u| u as f64 * 16.0);
    assert_eq!(lost, Some(AutoPilotEnd::Lost));
}

#[test]
fn auto_pilot_edge_waits_at_least_idle_time() {
    let mut pilot = ScrollAutoPilot::new(1600, 2.0);
    let mut finished_at = None;
    pilot.note(AutoPilotSignal::Moved, 0.0, 0, 0);
    for tick in 0..2000 {
        let now = tick as f64 / 60.0;
        if let AutoPilotCommand::Finish(_) = pilot.next(now, 1600) {
            finished_at = Some(now);
            break;
        }
    }
    assert!(finished_at.unwrap_or(0.0) >= 1.5);
}

#[test]
fn auto_pilot_before_wheel_loss() {
    for (started, relocks) in [(false, true), (false, false), (true, true), (true, false)] {
        let mut pilot = ScrollAutoPilot::new(800, 1.0);
        if started {
            let mut sent = 0;
            while let AutoPilotCommand::Scroll(u) = pilot.next(0.0, 800) {
                sent += u;
            }
            pilot.note(AutoPilotSignal::Moved, 0.1, sent, 0);
            let _ = pilot.next(0.6, 800 + sent);
        }
        let total = if started { 1000 } else { 800 };
        pilot.note(AutoPilotSignal::Lost, 0.7, 0, 0);
        let mut forward = Vec::new();
        let mut reversed = 0;
        let mut end = None;
        for tick in 1..=500 {
            if end.is_some() {
                break;
            }
            let now = 0.7 + tick as f64 / 60.0;
            match pilot.next(now, total) {
                AutoPilotCommand::Scroll(u) if u > 0 => {
                    forward.push(u);
                    if relocks && forward.len() == 1 {
                        pilot.note(AutoPilotSignal::Realigned, now, u, 0);
                    }
                }
                AutoPilotCommand::Scroll(u) => reversed -= u,
                AutoPilotCommand::Finish(result) => end = Some(result),
                AutoPilotCommand::Wait => {}
            }
        }
        if relocks {
            assert!(
                forward.len() > 1 && reversed == 0 && end == Some(AutoPilotEnd::Edge),
                "started={started}, forward={forward:?}, reversed={reversed}, end={end:?}"
            );
        } else {
            assert!(
                forward.len() == 1
                    && reversed == forward[0]
                    && reversed <= 12
                    && end == Some(AutoPilotEnd::Lost),
                "started={started}, forward={forward:?}, reversed={reversed}, end={end:?}"
            );
        }
    }
}

#[test]
fn auto_pilot_loss_after_confirmed_step() {
    for motion in [200i32, -200, 120] {
        let forward = motion > 0;
        let mut pilot = ScrollAutoPilot::with_options(
            800,
            1.0,
            1,
            ScrollStitchAxis::Vertical,
            forward,
            false,
        );
        let mut sent = 0;
        let mut extra = 0;
        let mut back = 0;
        let mut end = None;
        for tick in 0..500 {
            if end.is_some() {
                break;
            }
            let now = tick as f64 / 60.0;
            let total = 800 + if sent == 200 { motion.abs() } else { 0 };
            match pilot.next(now, total) {
                AutoPilotCommand::Scroll(u) if u < 0 => back -= u,
                AutoPilotCommand::Scroll(u) if sent == 200 => extra += u,
                AutoPilotCommand::Scroll(u) => {
                    sent += u;
                    if sent == 200 {
                        pilot.note(AutoPilotSignal::Moved, now, motion, 0);
                        pilot.note(AutoPilotSignal::Lost, now, 0, 0);
                    }
                }
                AutoPilotCommand::Wait => {}
                AutoPilotCommand::Finish(reason) => end = Some(reason),
            }
        }
        if motion.abs() == 200 {
            assert!(
                extra > 0 && extra <= 100 && back == extra && end == Some(AutoPilotEnd::Lost),
                "motion={motion}, extra={extra}, back={back}, end={end:?}"
            );
        } else {
            assert!(
                extra == 0 && back == 200 && end == Some(AutoPilotEnd::Lost),
                "motion={motion}, extra={extra}, back={back}, end={end:?}"
            );
        }
    }
}

#[test]
fn auto_pilot_transient_loss() {
    let mut pilot = ScrollAutoPilot::new(1600, 2.0);
    let mut sent = Vec::new();
    let mut total = 1600;
    let mut lost_at = None;
    for tick in 0..600 {
        let now = tick as f64 / 60.0;
        match pilot.next(now, total) {
            AutoPilotCommand::Scroll(u) => sent.push(u),
            AutoPilotCommand::Wait => {}
            AutoPilotCommand::Finish(_) => break,
        }
        if tick == 10 {
            pilot.note(AutoPilotSignal::Moved, now, 0, 0);
            total += 40;
        }
        if tick == 14 {
            pilot.note(AutoPilotSignal::Lost, now, 0, 0);
            lost_at = Some(sent.len());
        }
        if tick == 40 {
            pilot.note(AutoPilotSignal::Realigned, now, 0, 0);
            total += 200;
        }
        if tick > 60 && tick % 20 == 0 {
            pilot.note(AutoPilotSignal::Moved, now, 0, 0);
            total += 100;
        }
    }
    assert!(!sent.iter().any(|&u| u < 0));
    assert!(sent.len() > lost_at.unwrap_or(0) + 10);

    let mut stuck = ScrollAutoPilot::new(1600, 2.0);
    let mut back_at = None;
    for t in 0..300 {
        let now = t as f64 / 60.0;
        if let AutoPilotCommand::Scroll(u) = stuck.next(now, 1600)
            && u < 0
        {
            back_at = Some(t);
            break;
        }
        if t == 5 {
            stuck.note(AutoPilotSignal::Lost, now, 0, 0);
        }
    }
    assert!(back_at.unwrap_or(0) >= 5 + 48);
}

#[test]
fn auto_pilot_target_points_and_window_fit() {
    let window = Rect::new(10.0, 30.0, 1200.0, 800.0);
    let selection = Rect::new(0.0, 30.0, 1210.0, 800.0);
    let pts = ScrollAutoPilot::target_points(selection, Some(window));
    assert_eq!(pts.len(), 3);
    assert!(pts[0].x >= 10.0 + 260.0 && pts[0].x <= 10.0 + 880.0);
    assert!(pts.iter().all(|&p| window.contains_point(p)));
    assert_eq!(pts, ScrollAutoPilot::target_points(window, None));

    let wide = Rect::new(100.0, 217.0, 1303.0, 540.0);
    let behind = Rect::new(0.0, 140.0, 810.0, 572.0);
    let targets = ScrollAutoPilot::target_points(wide, Some(behind));
    assert_eq!(targets, ScrollAutoPilot::target_points(wide, None));
    assert!(targets[0].x >= wide.min_x() + 619.0);

    let underneath = Rect::new(0.0, 160.0, 1512.0, 360.0);
    assert_eq!(ScrollAutoPilot::target_points(wide, Some(underneath)), targets);

    // Narrow selection < 120pt produces a single centered point.
    let narrow = Rect::new(20.0, 40.0, 80.0, 300.0);
    let narrow_pts = ScrollAutoPilot::target_points(narrow, None);
    assert_eq!(narrow_pts, vec![Point::new(60.0, 40.0 + 300.0 * 0.55)]);
}

#[test]
fn auto_pilot_probe_fallback_and_still_realign() {
    let mut page = SimulatedPage::new(12_000, 1600);
    let mut pilot =
        ScrollAutoPilot::with_options(page.window, 2.0, 3, ScrollStitchAxis::Vertical, true, false);
    let mut end = None;
    let mut switched_to_left_pane = false;
    for tick in 0..40_000 {
        if end.is_some() {
            break;
        }
        let now = tick as f64 / 60.0;
        if pilot.probe_index() == 1 {
            switched_to_left_pane = true;
        }
        match pilot.next(now, page.seen_max) {
            AutoPilotCommand::Scroll(u) => {
                if pilot.probe_index() == 1 {
                    page.scroll(u as f64 * 2.0);
                }
            }
            AutoPilotCommand::Wait => {}
            AutoPilotCommand::Finish(e) => end = Some(e),
        }
        if tick % 2 == 0 {
            page.report(&mut pilot, now);
        }
    }
    assert!(switched_to_left_pane);
    assert_eq!(end, Some(AutoPilotEnd::Edge));
    assert_eq!(page.seen_max, page.height);

    let mut dead =
        ScrollAutoPilot::with_options(1600, 2.0, 3, ScrollStitchAxis::Vertical, true, false);
    let mut dead_end = None;
    for tick in 0..1000 {
        if let AutoPilotCommand::Finish(e) = dead.next(tick as f64 / 60.0, 1600) {
            dead_end = Some(e);
            break;
        }
    }
    assert_eq!(dead_end, Some(AutoPilotEnd::NotScrolling));
    assert_eq!(dead.probe_index(), 2);

    let mut still =
        ScrollAutoPilot::with_options(540, 1.0, 3, ScrollStitchAxis::Vertical, true, false);
    let mut status = None;
    for tick in 0..500 {
        let now = tick as f64 / 60.0;
        if let AutoPilotCommand::Finish(end) = still.next(now, 540) {
            status = Some(end);
            break;
        }
        if tick % 30 == 2 {
            still.note(AutoPilotSignal::Lost, now, 0, 0);
        }
        if tick % 30 == 4 {
            still.note(AutoPilotSignal::Realigned, now, 0, 0);
        }
    }
    assert_eq!(status, Some(AutoPilotEnd::NotScrolling));
    assert_eq!(still.probe_index(), 2);
}

#[test]
fn auto_pilot_directions_and_retry_budget() {
    for axis in ScrollStitchAxis::ALL {
        for forward in [true, false] {
            let mut pilot = ScrollAutoPilot::with_options(1200, 2.0, 1, axis, forward, false);
            let delta = if forward { -9 } else { 9 };
            let wheel = pilot.wheel_deltas(9);
            assert_eq!(wheel.0, if axis == ScrollStitchAxis::Horizontal { delta } else { 0 });
            assert_eq!(wheel.1, if axis == ScrollStitchAxis::Vertical { delta } else { 0 });
            let back = pilot.wheel_deltas(-9);
            assert_eq!(back, (-wheel.0, -wheel.1));
            let _ = pilot.next(0.0, 1200);
            pilot.note(AutoPilotSignal::Moved, 0.01, if forward { -10 } else { 10 }, 0);
            assert!(pilot.inverted());
            assert_eq!(pilot.wheel_deltas(9), back);
        }
    }

    let mut pilot = ScrollAutoPilot::new(1200, 2.0);
    let mut advanced = 0;
    let mut reversed = 0;
    let mut end = None;
    for tick in 0..500 {
        if end.is_some() {
            break;
        }
        let now = tick as f64 / 60.0;
        match pilot.next(now, 1200) {
            AutoPilotCommand::Scroll(u) if u > 0 => advanced += u,
            AutoPilotCommand::Scroll(u) => reversed -= u,
            AutoPilotCommand::Finish(reason) => end = Some(reason),
            AutoPilotCommand::Wait => {}
        }
        if tick == 6 {
            pilot.note(AutoPilotSignal::Lost, now, 0, 0);
        }
    }
    assert_eq!(end, Some(AutoPilotEnd::Lost));
    assert!(advanced > 0 && reversed == advanced);

    let mut false_flip =
        ScrollAutoPilot::with_options(800, 1.0, 3, ScrollStitchAxis::Vertical, true, false);
    let _ = false_flip.next(0.0, 800);
    false_flip.note(AutoPilotSignal::Moved, 0.02, -20, 0);
    assert!(false_flip.inverted() && !false_flip.inverted_confirmed());
    let mut reverted_tick = None;
    for tick in 1..400 {
        let _ = false_flip.next(tick as f64 / 60.0, 800);
        if !false_flip.inverted() {
            reverted_tick = Some(tick);
            break;
        }
    }
    assert!(reverted_tick.is_some() && !false_flip.inverted() && !false_flip.inverted_confirmed());

    let mut stale_inv =
        ScrollAutoPilot::with_options(800, 1.0, 3, ScrollStitchAxis::Vertical, true, true);
    let mut recovered_normal = false;
    for tick in 0..800 {
        let now = tick as f64 / 60.0;
        if let AutoPilotCommand::Scroll(u) = stale_inv.next(now, 800)
            && stale_inv.wheel_deltas(u).1 < 0
        {
            stale_inv.note(AutoPilotSignal::Moved, now, u, 0);
            recovered_normal = true;
            break;
        }
    }
    assert!(recovered_normal && !stale_inv.inverted() && stale_inv.probe_index() == 0);
}

#[test]
fn auto_pilot_yields_on_reversal_and_direction_handoff() {
    for axis in ScrollStitchAxis::ALL {
        for toward_end in [true, false] {
            let sign = if toward_end { 1 } else { -1 };
            let mut pilot = ScrollAutoPilot::with_options(1200, 1.0, 1, axis, toward_end, false);
            let _ = pilot.next(0.0, 2300);
            pilot.note(AutoPilotSignal::Moved, 0.1, -sign * 300, 600);
            assert!(!pilot.should_yield() && pilot.inverted());
            pilot.note(AutoPilotSignal::Moved, 0.2, sign * 120, 0);
            pilot.note(AutoPilotSignal::Moved, 0.3, -sign * 200, 0);
            assert!(!pilot.should_yield());

            let mut interrupted = pilot.clone();
            interrupted.note(AutoPilotSignal::Lost, 0.31, 0, 0);
            interrupted.note(AutoPilotSignal::Realigned, 0.34, -sign * 12, 0);
            assert!(interrupted.should_yield());

            let mut resumed = pilot.clone();
            resumed.note(AutoPilotSignal::Lost, 0.31, 0, 0);
            resumed.note(AutoPilotSignal::Realigned, 0.34, sign * 12, 0);
            resumed.note(AutoPilotSignal::Moved, 0.36, -sign * 12, 0);
            assert!(!resumed.should_yield());

            pilot.note(AutoPilotSignal::Moved, 0.4, sign * 60, 0);
            pilot.note(AutoPilotSignal::Moved, 0.5, -sign * 80, 0);
            assert!(!pilot.should_yield());

            let mut recovery = pilot.clone();
            pilot.note(AutoPilotSignal::Moved, 0.6, -sign * 130, 0);
            assert!(pilot.should_yield());

            let mut resume = AutoPilotDirection::new(toward_end);
            resume.stopped(1.0);
            resume.moved(-402 * sign, 1.0);
            for tick in 1..=4 {
                resume.moved(12 * sign, 1.0 + tick as f64 / 60.0);
            }
            assert_ne!(resume.toward_end(), toward_end);
            resume.moved(sign, 1.4);
            assert_eq!(resume.toward_end(), toward_end);
            resume.stopped(2.0);
            resume.wheel(!toward_end, 2.0);
            resume.moved(48 * sign, 2.08);
            assert_ne!(resume.toward_end(), toward_end);
            resume.wheel(toward_end, 2.1);
            assert_eq!(resume.toward_end(), toward_end);

            recovery.note(AutoPilotSignal::Lost, 0.6, 0, 0);
            let _ = recovery.next(1.5, 2300);
            recovery.note(AutoPilotSignal::Realigned, 1.6, -sign * 280, 0);
            assert!(!recovery.should_yield());
        }
    }
}

#[test]
fn auto_pilot_uses_viewport_motion_calibration() {
    for (growth, new_segment) in [(0, false), (1200, false), (1202, true)] {
        let mut pilot =
            ScrollAutoPilot::with_options(800, 2.0, 1, ScrollStitchAxis::Vertical, false, false);
        let mut first = 0;
        let mut second = 0;
        let mut waiting = false;
        for tick in 0..=90 {
            let time = tick as f64 / 60.0;
            let total = 2400 + if waiting { growth } else { 0 };
            match pilot.next(time, total) {
                AutoPilotCommand::Scroll(u) => {
                    if waiting {
                        second += u;
                    } else {
                        first += u;
                        pilot.note(
                            if new_segment {
                                AutoPilotSignal::Realigned
                            } else {
                                AutoPilotSignal::Moved
                            },
                            time,
                            if new_segment { 0 } else { -4 * u },
                            360,
                        );
                    }
                }
                AutoPilotCommand::Wait => {
                    if second > 0 {
                        break;
                    }
                    waiting = true;
                }
                AutoPilotCommand::Finish(_) => break,
            }
        }
        assert_eq!(first, 100);
        assert_eq!(second, if new_segment { 72 } else { 48 });
        assert_eq!(pilot.px_per_unit(), if new_segment { 2.0 } else { 3.0 });
    }
}

// ============================================================================
// ScrollInputActivity Tests (Ported from ScrollInputActivityTests.swift)
// ============================================================================

#[test]
fn input_activity_active_within_window() {
    assert!(ScrollInputActivity::is_active(0.4, 10.0, false));
    assert!(ScrollInputActivity::is_active(ScrollInputActivity::WINDOW, 10.0, false));
}

#[test]
fn input_activity_idle_beyond_window() {
    assert!(!ScrollInputActivity::is_active(
        ScrollInputActivity::WINDOW + 0.2,
        10.0,
        false
    ));
}

#[test]
fn input_activity_startup_click_not_active() {
    assert!(!ScrollInputActivity::is_active(0.5, 0.3, false));
    assert!(!ScrollInputActivity::is_active(0.5, 0.5, false));
}

#[test]
fn input_activity_auto_scrolling_always_active() {
    assert!(ScrollInputActivity::is_active(30.0, 40.0, true));
    assert!(ScrollInputActivity::is_active(0.5, 0.1, true));
}

#[test]
fn input_activity_invalid_readings_permissive() {
    assert!(ScrollInputActivity::is_active(f64::INFINITY, 5.0, false));
    assert!(ScrollInputActivity::is_active(f64::NAN, 5.0, false));
    assert!(ScrollInputActivity::is_active(-1.0, 5.0, false));
}

#[test]
fn input_activity_clock_available_boundaries() {
    assert!(ScrollInputActivity::clock_available(0.0));
    assert!(ScrollInputActivity::clock_available(0.2));
    assert!(!ScrollInputActivity::clock_available(ScrollInputActivity::STARTUP_EVIDENCE));
    assert!(!ScrollInputActivity::clock_available(30.0));
    assert!(!ScrollInputActivity::clock_available(600.0));
    assert!(!ScrollInputActivity::clock_available(f64::NAN));
    assert!(!ScrollInputActivity::clock_available(f64::INFINITY));
    assert!(!ScrollInputActivity::clock_available(-3.0));
}

// ============================================================================
// RgbaFrame Tests
// ============================================================================

#[test]
fn rgba_frame_crop_copy_rows_paste_fill_and_bgra() {
    let mut f = RgbaFrame::filled(16, 12, [10, 20, 30, 255]).unwrap();
    f.fill_rect(4, 3, 6, 4, [200, 100, 50, 255]);
    assert_eq!(f.pixel_rgba(4, 3), [200, 100, 50, 255]);
    assert_eq!(f.pixel_rgba(9, 6), [200, 100, 50, 255]);
    assert_eq!(f.pixel_rgba(10, 6), [10, 20, 30, 255]);

    let cropped = f.crop(4, 3, 6, 4).unwrap();
    assert_eq!((cropped.width, cropped.height), (6, 4));
    assert_eq!(cropped.pixel_rgba(0, 0), [200, 100, 50, 255]);

    let rows = f.copy_rows(3..7).unwrap();
    assert_eq!((rows.width, rows.height), (16, 4));
    assert_eq!(rows.row_slice(0), f.row_slice(3));

    let mut dst = RgbaFrame::filled(20, 20, [0, 0, 0, 255]).unwrap();
    dst.paste(&cropped, 2, 5);
    assert_eq!(dst.pixel_rgba(2, 5), [200, 100, 50, 255]);
    assert_eq!(dst.pixel_rgba(7, 8), [200, 100, 50, 255]);
    assert_eq!(dst.pixel_rgba(8, 8), [0, 0, 0, 255]);

    // Strided BGRA -> RGBA conversion
    let bgra = vec![
        50, 100, 200, 255, 10, 20, 30, 255, 0, 0, 0, 0, // row 0 (stride 12, width 2)
        1, 2, 3, 255, 4, 5, 6, 255, 0, 0, 0, 0, // row 1
    ];
    let from_bgra = RgbaFrame::from_bgra(2, 2, 12, &bgra, false).unwrap();
    assert_eq!(from_bgra.pixel_rgba(0, 0), [200, 100, 50, 255]);
    assert_eq!(from_bgra.pixel_rgba(1, 0), [30, 20, 10, 255]);
    assert_eq!(from_bgra.pixel_rgba(0, 1), [3, 2, 1, 255]);
    assert_eq!(from_bgra.pixel_rgba(1, 1), [6, 5, 4, 255]);
}

#[test]
fn rgba_frame_rotate_90_cw_and_ccw_exact_inverse() {
    let mut src = RgbaFrame::blank(5, 3).unwrap();
    for y in 0..3 {
        for x in 0..5 {
            src.set_pixel(x, y, [(x * 40) as u8, (y * 80) as u8, (x + y * 10) as u8, 255]);
        }
    }
    let cw = src.rotate_90_cw().unwrap();
    assert_eq!((cw.width, cw.height), (3, 5));
    // Top-left (0, 0) -> top-right (2, 0); bottom-left (0, 2) -> top-left (0, 0).
    assert_eq!(cw.pixel_rgba(2, 0), src.pixel_rgba(0, 0));
    assert_eq!(cw.pixel_rgba(0, 0), src.pixel_rgba(0, 2));
    assert_eq!(cw.pixel_rgba(2, 4), src.pixel_rgba(4, 0));

    let roundtrip = cw.rotate_90_ccw().unwrap();
    assert_eq!(roundtrip, src);

    let ccw_first = src.rotate_90_ccw().unwrap().rotate_90_cw().unwrap();
    assert_eq!(ccw_first, src);
}

#[test]
fn rgba_frame_scale_to_exact_and_bilinear() {
    let src = RgbaFrame::filled(8, 6, [120, 180, 60, 255]).unwrap();
    assert_eq!(src.scale_to(8, 6).unwrap(), src);
    let scaled = src.scale_to(4, 3).unwrap();
    assert_eq!((scaled.width, scaled.height), (4, 3));
    assert_eq!(scaled.pixel_rgba(2, 1), [120, 180, 60, 255]);
}

// ============================================================================
// ScrollFrameDigest & ScrollStripCanvas Tests
// ============================================================================

#[test]
fn frame_digest_active_bands_excludes_static_sidebar() {
    let page = make_article_page(400, 800);
    let mut f1 = page.copy_rows(0..320).unwrap();
    let mut f2 = page.copy_rows(80..400).unwrap();
    draw_static_sidebar(&mut f1, 100);
    draw_static_sidebar(&mut f2, 100);

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    let active = ScrollFrameDigest::detect_active_bands(&d1.rows, &d2.rows, 0, 320);

    // Left sidebar covers ~first 4 bands; those should be inactive while body bands are active.
    assert_eq!(active.mask & 0b0000_0000_0000_0111, 0);
    assert!((active.mask & 0b1111_1111_1111_0000).count_ones() >= 10);
    assert!(active.count >= 10);
}

#[test]
fn frame_digest_static_margins_detects_sticky_bars_and_refines() {
    let page = make_article_page(360, 800);
    let mut f1 = page.copy_rows(0..360).unwrap();
    let mut f2 = page.copy_rows(60..420).unwrap();
    draw_sticky_bar(&mut f1, 0, 48, [235, 238, 245, 255], [40, 50, 70, 255]);
    draw_sticky_bar(&mut f2, 0, 48, [235, 238, 245, 255], [40, 50, 70, 255]);
    draw_sticky_bar(&mut f1, 320, 40, [235, 238, 245, 255], [40, 50, 70, 255]);
    draw_sticky_bar(&mut f2, 320, 40, [235, 238, 245, 255], [40, 50, 70, 255]);

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    let raw = ScrollFrameDigest::detect_static_margins(&d1.rows, &d2.rows, 360);
    let refined = ScrollFrameDigest::refine_static_margins(raw, &d1, &d2, 360);

    assert!(refined.sticky_top >= 47 && refined.sticky_top <= 49, "sticky_top={}", refined.sticky_top);
    assert!(
        refined.sticky_bottom >= 39 && refined.sticky_bottom <= 41,
        "sticky_bottom={}",
        refined.sticky_bottom
    );

    // Pure uniform blank top margin without text/border must NOT be locked as a sticky header.
    let mut b1 = page.copy_rows(0..360).unwrap();
    let mut b2 = page.copy_rows(60..420).unwrap();
    b1.fill_rect(0, 0, 360, 40, [248, 248, 250, 255]);
    b2.fill_rect(0, 0, 360, 40, [248, 248, 250, 255]);
    let db1 = ScrollFrameDigest::from_owned(Arc::new(b1));
    let db2 = ScrollFrameDigest::from_owned(Arc::new(b2));
    let bm = ScrollFrameDigest::detect_static_margins(&db1.rows, &db2.rows, 360);
    assert_eq!(bm.sticky_top, 0);
}

#[test]
fn frame_digest_detach_strip_repairs_overlay_scroller_thumb() {
    let page = make_article_page(360, 600);
    let mut f1 = page.copy_rows(0..300).unwrap();
    let f2 = page.copy_rows(80..380).unwrap();
    // Draw a dark overlay scrollbar thumb on right edge of f1 (rows 120..180, cols 346..356).
    f1.fill_rect(346, 120, 10, 60, [60, 60, 65, 255]);

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    assert!(ScrollFrameDigest::scroller_zone_differs(&d1, &d2));

    let mut polarity = 0;
    let mut thumb_h = 0;
    // Extract rows 100..220 from d1; corresponding page rows in d2 are at shift = -80 (rows 20..140).
    let repaired = ScrollStripCanvas::detach_strip(
        &d1,
        100,
        120,
        360,
        &d2,
        -80,
        0..300,
        &mut polarity,
        &mut thumb_h,
    )
    .unwrap();
    assert!(thumb_h >= 50, "expected thumb height >= 50, got {thumb_h}");
    // Repaired pixel inside thumb area should match clean page background (248, 248, 250).
    assert_eq!(repaired.pixel_rgba(350, 40), page.pixel_rgba(350, 140));
}

// ============================================================================
// ScrollOverlapVerifier Tests
// ============================================================================

#[test]
fn overlap_verifier_distinct_row_displacement_forward_and_backward() {
    let page = make_article_page(360, 800);
    let d1 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(100..420).unwrap()));
    let d2 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(175..495).unwrap()));
    let mask = ScrollStaticMask::default();

    let forward = ScrollOverlapVerifier::distinct_row_displacement(&d1, &d2, &mask, 1);
    assert_eq!(forward, Some(75));

    let backward = ScrollOverlapVerifier::distinct_row_displacement(&d2, &d1, &mask, -1);
    assert_eq!(backward, Some(-75));

    // Uniform blank frames must not claim any displacement.
    let blank1 = ScrollFrameDigest::from_owned(Arc::new(
        RgbaFrame::filled(360, 320, [255, 255, 255, 255]).unwrap(),
    ));
    let blank2 = blank1.clone();
    assert_eq!(
        ScrollOverlapVerifier::distinct_row_displacement(&blank1, &blank2, &mask, 1),
        None
    );
}

#[test]
fn overlap_verifier_unfollowed_rows_detects_top_and_bottom_bars() {
    let page = make_article_page(360, 800);
    let mut f1 = page.copy_rows(0..360).unwrap();
    let mut f2 = page.copy_rows(60..420).unwrap();
    draw_sticky_bar(&mut f1, 0, 42, [230, 234, 242, 255], [30, 40, 60, 255]);
    draw_sticky_bar(&mut f2, 0, 42, [230, 234, 242, 255], [30, 40, 60, 255]);
    draw_sticky_bar(&mut f1, 324, 36, [230, 234, 242, 255], [30, 40, 60, 255]);
    draw_sticky_bar(&mut f2, 324, 36, [230, 234, 242, 255], [30, 40, 60, 255]);

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    let verifier = ScrollOverlapVerifier::new(&d1, &d2, true);

    let top_unfollowed = verifier.unfollowed_rows(60, 0..360, u16::MAX, false, false);
    let bot_unfollowed = verifier.unfollowed_rows(60, 0..360, u16::MAX, false, true);
    assert!((40..=46).contains(&top_unfollowed), "top={top_unfollowed}");
    assert!((34..=40).contains(&bot_unfollowed), "bot={bot_unfollowed}");
}

#[test]
fn overlap_verifier_matches_columns_and_matches_boundaries() {
    // Full-width content (both flanks have moving ink) passes strict two-sided `matches_columns`.
    let mut full_page = make_article_page(400, 800);
    // Add moving ink on the right flank (columns 355..396) as well as left flank (14..352).
    for (idx, row) in (4..790).step_by(13).enumerate() {
        let color = [
            30 + ((idx * 53) % 180) as u8,
            40 + ((idx * 71) % 160) as u8,
            50 + ((idx * 97) % 170) as u8,
            255,
        ];
        full_page.fill_rect(356, row, 36, 6, color);
    }
    let f1 = full_page.copy_rows(0..320).unwrap();
    let f2 = full_page.copy_rows(70..390).unwrap();
    assert!(ScrollOverlapVerifier::matches_columns(&f1, &f2, 0..320, 70, &[], false));
    assert!(!ScrollOverlapVerifier::matches_columns(&f1, &f2, 0..320, 50, &[], false));

    // Page with blank right margin passes when `allow_one_side = true` and fails strict two-sided check.
    let padded = make_article_page(400, 800);
    let p1 = padded.copy_rows(0..320).unwrap();
    let p2 = padded.copy_rows(70..390).unwrap();
    assert!(!ScrollOverlapVerifier::matches_columns(&p1, &p2, 0..320, 70, &[], false));
    assert!(ScrollOverlapVerifier::matches_columns(&p1, &p2, 0..320, 70, &[], true));

    // Image-boundary corroboration when two distinct image boxes repaint their interiors completely.
    let mut b1 = RgbaFrame::filled(360, 360, [250, 250, 250, 255]).unwrap();
    let mut b2 = RgbaFrame::filled(360, 360, [250, 250, 250, 255]).unwrap();
    // Box 1 at y=60..140 in b1 -> y=20..100 in b2 (dy = 40); interior completely repainted.
    b1.fill_rect(20, 60, 300, 80, [40, 80, 160, 255]);
    b2.fill_rect(20, 20, 300, 80, [180, 90, 40, 255]);
    // Box 2 at y=200..300 in b1 -> y=160..260 in b2 (dy = 40); interior completely repainted.
    b1.fill_rect(20, 200, 300, 100, [50, 140, 90, 255]);
    b2.fill_rect(20, 160, 300, 100, [130, 50, 150, 255]);
    let db1 = ScrollFrameDigest::from_owned(Arc::new(b1));
    let db2 = ScrollFrameDigest::from_owned(Arc::new(b2));
    let verifier = ScrollOverlapVerifier::new(&db1, &db2, true);
    assert!(verifier.matches_boundaries(40, 0..360));
    assert!(!verifier.matches_boundaries(20, 0..360));
}

// ============================================================================
// ScrollLandmarks & ScrollLandmarkEvidence Tests
// ============================================================================

#[test]
fn landmarks_displacement_forward_backward_zero_and_missing() {
    let page = make_article_page(400, 900);
    let d1 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(120..480).unwrap()));
    let d2 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(210..570).unwrap()));
    let m1 = ScrollLandmarks::new(&d1);
    let m2 = ScrollLandmarks::new(&d2);

    assert_eq!(m2.displacement(&m1, 0..360, 0), LandmarkLocation::Found(90));
    assert_eq!(m1.displacement(&m2, 0..360, 0), LandmarkLocation::Found(-90));
    assert_eq!(m1.displacement(&m1, 0..360, 0), LandmarkLocation::Found(0));
    assert!(m2.confirms(90, &m1, 0..360, 0));
    assert!(m2.coherent_motion(&m1, 90, 0..360, 0));
    assert!(m2.matches_colors(&m1, 90, 0..360, 0));
    assert!(m2.contradicts(&m1, 30, 0..360, 0));
    assert!(!m2.contradicts(&m1, 90, 0..360, 0));

    let blank = ScrollFrameDigest::from_owned(Arc::new(
        RgbaFrame::filled(400, 360, [255, 255, 255, 255]).unwrap(),
    ));
    let mb = ScrollLandmarks::new(&blank);
    assert_eq!(mb.displacement(&m1, 0..360, 0), LandmarkLocation::Missing);
}

#[test]
fn landmarks_local_change_and_stationary_content() {
    let page = make_article_page(400, 500);
    let base = page.copy_rows(0..400).unwrap();
    let mut hovered = base.clone();
    // Small hover highlight in lanes 6..8, rows 180..205 (< 1/8 body height).
    hovered.fill_rect(145, 180, 30, 24, [210, 225, 255, 255]);

    let d_base = ScrollFrameDigest::from_owned(Arc::new(base.clone()));
    let d_hover = ScrollFrameDigest::from_owned(Arc::new(hovered));
    let m_base = ScrollLandmarks::new(&d_base);
    let m_hover = ScrollLandmarks::new(&d_hover);

    assert_eq!(m_hover.local_change(&m_base, 0..400, 0, false), Some(0));
    assert!(m_hover.stationary_content(&m_base, 0..400, 0, false));

    // Larger localized animation spanning 4 lanes in the middle, surrounded vertically & laterally by body ink.
    let mut anim = base;
    anim.fill_rect(110, 140, 100, 100, [40, 90, 170, 255]);
    let d_anim = ScrollFrameDigest::from_owned(Arc::new(anim));
    let m_anim = ScrollLandmarks::new(&d_anim);
    let changed = m_anim.local_change(&m_base, 0..400, 0, false);
    assert!(changed.is_some_and(|mask| mask != 0));
}

#[test]
fn landmarks_confirms_outside_panel_and_distributed_color() {
    let page = make_article_page(440, 800);
    let mut f1 = page.copy_rows(0..360).unwrap();
    let mut f2 = page.copy_rows(70..430).unwrap();
    // Central inset card repaints independently while outside flanks scroll by dy=70.
    let card = ScrollPixelRect::new(110..290, 80..260);
    f1.fill_rect(110, 80, 180, 180, [30, 40, 60, 255]);
    f2.fill_rect(110, 80, 180, 180, [160, 80, 40, 255]);

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    let m1 = ScrollLandmarks::new(&d1);
    let m2 = ScrollLandmarks::new(&d2);

    assert!(m2.confirms_outside_panel(&m1, 70, 0..360, 0..440, Some(&card), Some(&card), &[]));
    assert!(!m2.confirms_outside_panel(&m1, 30, 0..360, 0..440, Some(&card), Some(&card), &[]));

    let votes = m2.displacement_votes(&m1, 0..360, 0);
    let zero = 359usize;
    assert!(m2.distributed_color(70, &votes[zero + 70], &m1, 0..360, 0));
}

#[test]
fn landmarks_confirms_repaint_and_joint_edge_matching() {
    let page = make_article_page(400, 1000);
    let d0 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(0..360).unwrap()));
    // Paused frame with an overlay animation box in the center, then scrolled by 60px.
    let mut still = page.copy_rows(0..360).unwrap();
    still.fill_rect(140, 140, 80, 60, [20, 120, 200, 255]);
    let d_still = ScrollFrameDigest::from_owned(Arc::new(still));
    let d_next = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(60..420).unwrap()));

    let m0 = ScrollLandmarks::new(&d0);
    let m_still = ScrollLandmarks::new(&d_still);
    let m_next = ScrollLandmarks::new(&d_next);
    assert!(m_next.confirms_repaint(&m0, &m_still, 60, 0..360, 0, || false));

    // Narrow edge overlap (60px overlap = dy 300 on a 360px frame) joined cleanly via `joint_with`.
    let d_far = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(300..660).unwrap()));
    let m_far = ScrollLandmarks::new(&d_far);
    assert_eq!(
        m_far.joint_with(&m0, false, 0..360, 0, &JointOptions { exact: true, ..Default::default() }),
        LandmarkLocation::Found(300)
    );
    // Completely disjoint segments share no ink.
    let d_disjoint = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(600..960).unwrap()));
    let m_disjoint = ScrollLandmarks::new(&d_disjoint);
    assert!(!m_disjoint.may_overlap(&m0, 0..360, 0));
}

#[test]
fn landmarks_displacement_with_tracking_and_verifier() {
    let page = make_article_page(400, 900);
    let d1 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(0..360).unwrap()));
    let d2 = ScrollFrameDigest::from_owned(Arc::new(page.copy_rows(84..444).unwrap()));
    let m1 = ScrollLandmarks::new(&d1);
    let m2 = ScrollLandmarks::new(&d2);
    let pair = ScrollOverlapVerifier::new(&d1, &d2, true);
    let opts = DisplacementOptions {
        tracking: true,
        repaint: true,
        pair: Some(&pair),
        ..Default::default()
    };
    assert_eq!(m2.displacement_with(&m1, 0..360, 0, &opts), LandmarkLocation::Found(84));
}

// ============================================================================
// ScrollStaticMask Tests
// ============================================================================

#[test]
fn static_mask_fixed_separator_and_confirmed_footer_height() {
    let page = make_article_page(400, 800);
    let mut f1 = page.copy_rows(0..400).unwrap();
    let mut f2 = page.copy_rows(60..460).unwrap();

    // Translucent header bottom border at y=50..51 across both frames.
    f1.fill_rect(0, 0, 400, 50, [242, 245, 250, 255]);
    f2.fill_rect(0, 0, 400, 50, [242, 245, 250, 255]);
    f1.fill_rect(0, 50, 400, 1, [110, 115, 125, 255]);
    f2.fill_rect(0, 50, 400, 1, [110, 115, 125, 255]);

    // Fixed footer at y=350..400 with 3-row soft shadow at y=347..350.
    for frame in [&mut f1, &mut f2] {
        frame.fill_rect(0, 347, 400, 1, [240, 240, 242, 255]);
        frame.fill_rect(0, 348, 400, 1, [232, 232, 236, 255]);
        frame.fill_rect(0, 349, 400, 1, [224, 224, 228, 255]);
        frame.fill_rect(0, 350, 400, 50, [140, 145, 160, 255]);
    }

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    let mask = ScrollStaticMask::default();

    let sep = mask.fixed_separator_bottom(&d1, &d2, 60, 0..400);
    assert!(sep == 50 || sep == 51, "expected separator near 50/51, got {sep}");

    let footer_h = ScrollStaticMask::confirmed_footer_height(&d1, &d2, 60, 50, 50);
    assert!((50..=54).contains(&footer_h), "expected footer+shadow height 50..54, got {footer_h}");
}

#[test]
fn static_mask_moving_bands_animation_lanes_and_context_bands() {
    let page = make_article_page(400, 800);
    let mut f1 = page.copy_rows(0..400).unwrap();
    let mut f2 = page.copy_rows(60..460).unwrap();
    draw_static_sidebar(&mut f1, 90);
    draw_static_sidebar(&mut f2, 90);

    let d1 = ScrollFrameDigest::build(Arc::new(f1), FrameStorage::Borrowed, None);
    assert!(!d1.owns_pixels());
    let d1_det = d1.detached_copy().unwrap();
    assert!(d1_det.owns_pixels());
    assert_eq!(d1_det.rows, d1.rows);
    let d2 = ScrollFrameDigest::from_owned(Arc::new(f2));
    let moving = ScrollStaticMask::moving_bands(&d1.rows, &d2.rows, 0..400);
    assert_eq!(moving & 0b111, 0);
    assert!((moving & 0xfff0).count_ones() >= 10);

    let overlay = ScrollPixelRect::new(280..340, 200..260);
    let ctx_masks = ScrollStaticMask::context_bands_with_detectors(
        &d1,
        &d2,
        60,
        moving,
        |_, _, _, _| Some((90, 400)),
        |_, _, _, _, _| vec![overlay.clone()],
    );
    assert_eq!(ctx_masks.len(), 400);
    let overlay_bands = ScrollStaticMask::sampled_bands(400, overlay.x.clone());
    assert_eq!(ctx_masks[220] & overlay_bands, 0);
    assert_ne!(ctx_masks[100] & overlay_bands, 0);

    // Embedded animation inside a static page: middle columns scroll while left/right & above/below stay put.
    let base = page.copy_rows(0..400).unwrap();
    let mut with_anim = base.clone();
    let anim_patch = page.copy_rows(40..200).unwrap();
    with_anim.paste_region(&anim_patch, 140, 0, 120, 120, 140, 140);
    let da1 = ScrollFrameDigest::from_owned(Arc::new(base));
    let da2 = ScrollFrameDigest::from_owned(Arc::new(with_anim));
    let mask = ScrollStaticMask::default();
    let anim_lanes = mask.animation_lanes(&da1, &da2, 40);
    assert_ne!(anim_lanes, 0);
    assert_eq!(anim_lanes & 0b0000_0000_0000_0111, 0);
}

// ============================================================================
// ScrollContextGeometry, ScrollCapturePlan & ScrollEndCoverage Tests
// ============================================================================

#[test]
fn context_geometry_plan_400_to_1000pt_rules() {
    let win = Rect::new(0.0, 0.0, 800.0, 900.0);

    // Selection >= 400pt is returned unchanged.
    let tall = Rect::new(50.0, 100.0, 400.0, 420.0);
    let p_tall = ScrollContextGeometry::plan(tall, win, 2.0);
    assert_eq!(p_tall.capture_rect, tall);
    assert_eq!(p_tall.selection_rows, None);

    // Centered narrow selection (200pt tall in 900pt window): regular = 0.8 * 900 = 720,
    // target = min(1000, 720 + 100) = 820pt -> expanded symmetrically around selection.
    let centered = Rect::new(50.0, 350.0, 400.0, 200.0);
    let p_centered = ScrollContextGeometry::plan(centered, win, 2.0);
    assert_eq!(p_centered.capture_rect.height, 820.0);
    let sel_rows = p_centered.selection_rows.unwrap();
    assert_eq!(sel_rows.len(), 400); // 200pt * 2x

    // Edge-hugging selection (top < 10% of window height): expands up to full window (capped at 1000pt).
    let near_top = Rect::new(50.0, 20.0, 400.0, 150.0);
    let p_edge = ScrollContextGeometry::plan(near_top, win, 2.0);
    assert_eq!(p_edge.capture_rect.height, 900.0);
    assert_eq!(p_edge.selection_rows, Some(40..340));

    // Very tall window (1400pt) caps expanded capture at 1000pt.
    let huge_win = Rect::new(0.0, 0.0, 800.0, 1400.0);
    let p_cap = ScrollContextGeometry::plan(Rect::new(50.0, 20.0, 400.0, 150.0), huge_win, 2.0);
    assert_eq!(p_cap.capture_rect.height, 1000.0);

    // Selection slightly overhanging window by <= 16pt still fits; huge overhang does not.
    assert!(ScrollContextGeometry::fits(
        Rect::new(-10.0, 20.0, 810.0, 200.0),
        win
    ));
    assert!(!ScrollContextGeometry::fits(
        Rect::new(-30.0, 20.0, 850.0, 200.0),
        win
    ));

    // core_rows reserves up to half selection height of candidate edge margin, floor 400px.
    assert_eq!(ScrollContextGeometry::core_rows(900, 350..550), 50..850);
    assert_eq!(ScrollContextGeometry::core_rows(350, 100..200), 0..350);
}

#[test]
fn capture_plan_vertical_and_horizontal_in_capture() {
    let win = Rect::new(0.0, 0.0, 800.0, 900.0);
    let sel = Rect::new(50.0, 350.0, 400.0, 200.0);
    let vplan = ScrollCapturePlan::new(sel, win, 1.0, ScrollStitchAxis::Vertical);
    assert_eq!(vplan.length, 900);
    assert_eq!(vplan.selection, 350..550);
    assert_eq!(vplan.alignment.len(), 820);
    assert_eq!(vplan.in_capture(10..50), (vplan.alignment.start + 10)..(vplan.alignment.start + 50));

    // Horizontal plan transposes coordinates along the horizontal scroll axis.
    let hwin = Rect::new(0.0, 0.0, 900.0, 600.0);
    let hsel = Rect::new(350.0, 50.0, 200.0, 400.0);
    let hplan = ScrollCapturePlan::new(hsel, hwin, 1.0, ScrollStitchAxis::Horizontal);
    assert_eq!(hplan.axis, ScrollStitchAxis::Horizontal);
    assert_eq!(hplan.length, 900);
    assert_eq!(hplan.selection, 350..550);
    assert_eq!(hplan.capture_rect.width, 900.0);
    assert_eq!(hplan.capture_rect.height, 400.0);
}

#[test]
fn end_coverage_observes_and_supplements_verified_edge_rows() {
    let win = Rect::new(0.0, 0.0, 360.0, 600.0);
    let sel = Rect::new(0.0, 200.0, 360.0, 120.0);
    let plan = ScrollCapturePlan::new(sel, win, 1.0, ScrollStitchAxis::Vertical);
    assert_eq!(plan.length, 600);
    assert!(plan.alignment.len() < 600);

    let page = make_article_page(360, 1000);
    let f0 = page.copy_rows(0..600).unwrap();
    let f1 = page.copy_rows(80..680).unwrap();

    // Verify classify_context_rows recognizes following rows cleanly.
    let r0 = ScrollFrameDigest::row_signatures(&f0, false);
    let r1 = ScrollFrameDigest::row_signatures(&f1, false);
    let obs = classify_context_rows(&r0, &r1, plan.selection.clone(), &vec![u16::MAX; 600], 80)
        .expect("should classify scrolling rows");
    assert_eq!(obs.dy, 80);

    let mut cov = ScrollEndCoverage::new(plan.clone());
    let local_sel = (plan.selection.start - plan.alignment.start)
        ..(plan.selection.end - plan.alignment.start);

    // First observation at top=0 keeps initial frame for retry_window.
    assert!(cov
        .observe(&f0, ViewPosition { top: 0, origin: None }, local_sel.clone())
        .is_none());
    let mut retry_cov = cov.clone();
    let retried = retry_cov.retry_window().expect("retry_window should return full digest");
    assert_eq!(retried.height(), 600);
    assert_eq!(retry_cov.plan().alignment, 0..600);

    // Second observation after scrolling by +80px enables end supplementation beyond alignment band.
    assert!(cov
        .observe(&f1, ViewPosition { top: 80, origin: None }, 0..plan.alignment.len())
        .is_none());
    let extra = cov
        .supplement(true, 80)
        .expect("bottom edge beyond alignment band should supplement verified scrolling rows");
    assert!(extra.height > 0);
    assert_eq!(extra.width, 360);
    // Pixels of supplemented bottom rows must exactly match f1's rows starting at alignment.end.
    let expected_start = plan.alignment.end;
    assert_eq!(
        extra.row_slice(0),
        f1.row_slice(expected_start)
    );
}
