//! Pure state machine governing automatic scroll longshot pacing, calibration,
//! target-point selection, transient-loss waiting, 70%/30% rollback recovery,
//! reverse-wheel detection, and user takeover yielding.
//!
//! Ported from `ScrollAutoPilot.swift`.

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Rect};

use super::capture_plan::ScrollContextGeometry;
use super::image::ScrollStitchAxis;

/// Command emitted by [`ScrollAutoPilot::next`] on every tick (typically 60 Hz).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoPilotCommand {
    /// Emit one synthetic scroll wheel event: positive advances toward the target edge,
    /// negative rolls back during overlap recovery.
    Scroll(i32),
    Wait,
    Finish(AutoPilotEnd),
}

/// Reason why automatic scrolling finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoPilotEnd {
    /// Moved along the chosen direction, then two consecutive steps made no progress.
    Edge,
    /// Never scrolled at all across all probe points.
    NotScrolling,
    /// Lost overlap and could not realign after rollback recovery.
    Lost,
}

/// Stitcher feedback signal delivered to [`ScrollAutoPilot::note`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoPilotSignal {
    /// Appended new content or moved within already captured content.
    Moved,
    /// Stitcher lost overlap.
    Lost,
    /// Stitcher realigned after losing overlap.
    Realigned,
}

/// Direction tracker used when handing control back to manual scrolling so late
/// in-flight synthetic wheel frames do not flip the user's intended direction.
#[derive(Debug, Clone)]
pub struct AutoPilotDirection {
    toward_end: bool,
    settle_until: f64,
    net_px: Option<i32>,
}

impl AutoPilotDirection {
    pub fn new(toward_end: bool) -> Self {
        Self {
            toward_end,
            settle_until: f64::NEG_INFINITY,
            net_px: None,
        }
    }

    #[inline]
    pub fn toward_end(&self) -> bool {
        self.toward_end
    }

    pub fn stopped(&mut self, at: f64) {
        self.settle_until = at + ScrollAutoPilot::MIN_SETTLE;
        self.net_px = Some(0);
    }

    pub fn wheel(&mut self, toward_end: bool, at: f64) {
        if at >= self.settle_until {
            return;
        }
        self.toward_end = toward_end;
        self.net_px = None;
    }

    pub fn moved(&mut self, delta: i32, at: f64) {
        if delta == 0 {
            return;
        }
        if at >= self.settle_until {
            self.toward_end = delta > 0;
        } else if let Some(net_px) = self.net_px {
            let total = net_px + delta;
            self.net_px = Some(total);
            if total != 0 {
                self.toward_end = total > 0;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Moving { quota: i32 },
    Settling { since: f64 },
    Backing { left: i32 },
    Awaiting { since: f64 },
}

/// Automatic scroll pacing and recovery state machine.
#[derive(Debug, Clone)]
pub struct ScrollAutoPilot {
    axis: ScrollStitchAxis,
    toward_end: bool,
    inverted: bool,
    inverted_confirmed: bool,
    direction_checked: bool,
    verify_inverted_step: u8,
    uninvert_tried: bool,
    reverse_px: Option<i32>,
    window_px: i32,
    probe_count: usize,
    px_per_unit: f64,
    probe_index: usize,
    phase: Phase,
    quota: i32,
    step_sent: i32,
    back_remaining: i32,
    step_motion: i32,
    step_start_px: i32,
    last_motion: f64,
    progressed: bool,
    ever_moved: bool,
    lost_at: Option<f64>,
    idle: usize,
    recovery_total: Option<i32>,
    stalled_recoveries: usize,
}

impl ScrollAutoPilot {
    /// First step targets 25% of frame length, subsequent steps 40% (keeping >50% overlap).
    pub const FIRST_TARGET: f64 = 0.25;
    pub const TARGET: f64 = 0.40;
    /// Cap each tick's scroll chunk to 5% of frame length (and at most 12 wheel units).
    pub const TICK_TARGET: f64 = 0.05;
    pub const MAX_CHUNK: i32 = 12;
    /// Settle thresholds after completing a step: >= 0.25 s total, >= 0.18 s quiet, <= 1.2 s max.
    pub const MIN_SETTLE: f64 = 0.25;
    pub const MIN_QUIET: f64 = 0.18;
    pub const MAX_SETTLE: f64 = 1.2;
    /// End-of-page criteria: 2 consecutive idle steps and >= 1.5 s without motion.
    pub const IDLE_STEPS: usize = 2;
    pub const IDLE_TIME: f64 = 1.5;
    /// Rollback split: first try 70% of sent step, wait 1.5 s, then try remaining 30%.
    pub const BACK_RATIO: f64 = 0.7;
    pub const RECOVER_WAIT: f64 = 1.5;
    /// Wait 0.8 s after losing overlap so scroll-triggered entrance animations can finish.
    pub const LOST_SETTLE: f64 = 0.8;

    /// Construct with default options (`probe_count = 1`, `Vertical`, `toward_end = true`, `inverted = false`).
    pub fn new(window_px: i32, px_per_unit: f64) -> Self {
        Self::with_options(
            window_px,
            px_per_unit,
            1,
            ScrollStitchAxis::Vertical,
            true,
            false,
        )
    }

    /// Construct with full configuration.
    pub fn with_options(
        window_px: i32,
        px_per_unit: f64,
        probe_count: usize,
        axis: ScrollStitchAxis,
        toward_end: bool,
        inverted: bool,
    ) -> Self {
        let mut pilot = Self {
            axis,
            toward_end,
            inverted,
            inverted_confirmed: false,
            direction_checked: false,
            verify_inverted_step: 0,
            uninvert_tried: false,
            reverse_px: None,
            window_px: window_px.max(1),
            probe_count: probe_count.max(1),
            px_per_unit: px_per_unit.clamp(0.2, 20.0),
            probe_index: 0,
            phase: Phase::Moving { quota: 0 },
            quota: 0,
            step_sent: 0,
            back_remaining: 0,
            step_motion: 0,
            step_start_px: 0,
            last_motion: f64::NEG_INFINITY,
            progressed: false,
            ever_moved: false,
            lost_at: None,
            idle: 0,
            recovery_total: None,
            stalled_recoveries: 0,
        };
        pilot.quota = pilot.units(Self::FIRST_TARGET);
        pilot.phase = Phase::Moving { quota: pilot.quota };
        pilot
    }

    #[inline]
    pub fn axis(&self) -> ScrollStitchAxis {
        self.axis
    }

    #[inline]
    pub fn toward_end(&self) -> bool {
        self.toward_end
    }

    #[inline]
    pub fn inverted(&self) -> bool {
        self.inverted
    }

    #[inline]
    pub fn inverted_confirmed(&self) -> bool {
        self.inverted_confirmed
    }

    #[inline]
    pub fn should_yield(&self) -> bool {
        self.reverse_px.unwrap_or(0) > self.window_px / 3
    }

    #[inline]
    pub fn px_per_unit(&self) -> f64 {
        self.px_per_unit
    }

    #[inline]
    pub fn probe_index(&self) -> usize {
        self.probe_index
    }

    /// Convert signed `units` into `(dx, dy)` wheel deltas (Quartz/scroll convention: down/right negative).
    pub fn wheel_deltas(&self, units: i32) -> (i32, i32) {
        let delta = if self.toward_end != self.inverted {
            0i32.wrapping_sub(units)
        } else {
            units
        };
        if self.axis == ScrollStitchAxis::Horizontal {
            (delta, 0)
        } else {
            (0, delta)
        }
    }

    /// Compute candidate synthetic wheel target points within `selection` (top-left logical coordinates).
    ///
    /// - Intersects with `window` only when `selection` fits inside `window` (with small edge allowance).
    /// - Primary point at `(56%, 55%)` targets main body text while avoiding left/right sidebars.
    /// - Fallback points at `(30%, 52%)` and `(78%, 52%)` handle split-pane layouts.
    pub fn target_points(selection: Rect, window: Option<Rect>) -> Vec<Point> {
        let mut box_rect = selection;
        if let Some(win) = window
            && ScrollContextGeometry::fits(selection, win)
            && let Some(inter) = selection.intersection(win)
        {
            box_rect = inter;
        }
        if box_rect.width < 120.0 {
            return vec![Point::new(
                box_rect.mid_x(),
                box_rect.min_y() + box_rect.height * 0.55,
            )];
        }
        vec![
            Point::new(
                box_rect.min_x() + box_rect.width * 0.56,
                box_rect.min_y() + box_rect.height * 0.55,
            ),
            Point::new(
                box_rect.min_x() + box_rect.width * 0.30,
                box_rect.min_y() + box_rect.height * 0.52,
            ),
            Point::new(
                box_rect.min_x() + box_rect.width * 0.78,
                box_rect.min_y() + box_rect.height * 0.52,
            ),
        ]
    }

    fn units(&self, fraction: f64) -> i32 {
        ((self.window_px as f64 * fraction / self.px_per_unit).round() as i32).clamp(1, 4000)
    }

    #[inline]
    fn chunk(&self) -> i32 {
        self.units(Self::TICK_TARGET).clamp(1, Self::MAX_CHUNK)
    }

    #[inline]
    fn recovering(&self) -> bool {
        matches!(self.phase, Phase::Backing { .. } | Phase::Awaiting { .. })
    }

    /// Report stitcher progress/loss feedback at timestamp `now` (seconds).
    pub fn note(
        &mut self,
        signal: AutoPilotSignal,
        now: f64,
        movement_px: i32,
        viewport_px: i32,
    ) {
        if viewport_px > 0 {
            self.window_px = viewport_px;
        }
        if signal == AutoPilotSignal::Moved
            || (signal == AutoPilotSignal::Realigned && movement_px != 0)
        {
            self.last_motion = now;
            if movement_px != 0 {
                self.progressed = true;
                self.ever_moved = true;
            }
            if !self.recovering() {
                let progress = if self.toward_end {
                    movement_px
                } else {
                    -movement_px
                };
                if progress > 0 {
                    self.reverse_px = Some(0);
                } else if let Some(rev) = self.reverse_px {
                    self.reverse_px = Some(rev - progress);
                }
            }
        }

        match signal {
            AutoPilotSignal::Moved => {
                self.step_motion += movement_px;
                let forward = if self.toward_end {
                    movement_px > 0
                } else {
                    movement_px < 0
                };
                if self.inverted && forward {
                    self.inverted_confirmed = true;
                    self.verify_inverted_step = 0;
                }
                if !self.direction_checked && self.step_sent > 0 && movement_px != 0 {
                    self.direction_checked = true;
                    if !forward {
                        self.inverted = !self.inverted;
                        self.verify_inverted_step = if self.inverted { 1 } else { 0 };
                        if !self.inverted {
                            self.inverted_confirmed = false;
                        }
                    }
                }
            }
            AutoPilotSignal::Lost => {
                if self.recovering() {
                    return;
                }
                if self.lost_at.is_none() {
                    self.lost_at = Some(now);
                }
                if matches!(self.phase, Phase::Moving { .. }) {
                    self.phase = if self.step_sent == 0 {
                        Phase::Moving {
                            quota: self.chunk().min(self.quota),
                        }
                    } else {
                        Phase::Settling { since: now }
                    };
                }
            }
            AutoPilotSignal::Realigned => {
                self.lost_at = None;
                if !self.recovering() {
                    self.step_motion += movement_px;
                    return;
                }
                self.quota = (self.quota / 2).max(1);
                self.idle = 0;
                self.begin_step();
            }
        }
    }

    fn begin_step(&mut self) {
        self.step_sent = 0;
        self.step_motion = 0;
        self.progressed = false;
        if self.verify_inverted_step == 1 {
            self.verify_inverted_step = 2;
        }
        self.phase = Phase::Moving { quota: self.quota };
    }

    /// Advance the state machine at timestamp `now` (seconds) given the current stitched
    /// total length `total_px`.
    pub fn next(&mut self, now: f64, total_px: i32) -> AutoPilotCommand {
        match self.phase {
            Phase::Moving { quota: target } => {
                if self.step_sent == 0 {
                    self.step_start_px = total_px;
                }
                if self.step_sent >= target {
                    self.phase = Phase::Settling { since: now };
                    return AutoPilotCommand::Wait;
                }
                let c = self.chunk().min(target - self.step_sent);
                self.step_sent += c;
                AutoPilotCommand::Scroll(c)
            }
            Phase::Settling { since } => {
                let settled =
                    now - since >= Self::MIN_SETTLE && now - self.last_motion >= Self::MIN_QUIET;
                if !(settled || now - since >= Self::MAX_SETTLE) {
                    return AutoPilotCommand::Wait;
                }
                if let Some(lost_at) = self.lost_at {
                    if now - lost_at < Self::LOST_SETTLE {
                        return AutoPilotCommand::Wait;
                    }
                    let moved = if self.toward_end {
                        self.step_motion
                    } else {
                        -self.step_motion
                    };
                    let expected = self.step_sent as f64 * self.px_per_unit;
                    if self.step_sent == self.quota
                        && moved >= self.window_px / 5
                        && moved <= self.window_px / 2
                        && (moved as f64 - expected).abs() <= expected * 0.02
                    {
                        self.quota = self.units(Self::FIRST_TARGET / 2.0);
                        self.begin_step();
                        self.lost_at = Some(now);
                        return AutoPilotCommand::Wait;
                    }
                    self.lost_at = None;
                    if let Some(rec_total) = self.recovery_total
                        && total_px <= rec_total
                    {
                        self.stalled_recoveries += 1;
                    } else {
                        self.recovery_total = Some(total_px);
                        self.stalled_recoveries = 0;
                    }
                    if self.step_sent <= 0 || self.stalled_recoveries >= 2 {
                        return AutoPilotCommand::Finish(AutoPilotEnd::Lost);
                    }
                    self.direction_checked = true;
                    self.reverse_px = None;
                    let first = ((self.step_sent as f64 * Self::BACK_RATIO) as i32).max(1);
                    self.back_remaining = self.step_sent - first;
                    self.phase = Phase::Backing { left: first };
                    return AutoPilotCommand::Wait;
                }

                if self.verify_inverted_step == 2 {
                    self.verify_inverted_step = 0;
                    if self.inverted && !self.inverted_confirmed {
                        self.inverted = false;
                        self.uninvert_tried = true;
                        self.idle = 0;
                        self.begin_step();
                        return AutoPilotCommand::Wait;
                    }
                }

                if self.progressed || (self.step_start_px > 0 && total_px > self.step_start_px) {
                    if !self.progressed {
                        self.last_motion = now;
                    }
                    self.ever_moved = true;
                    self.idle = 0;
                    if self.step_motion != 0 && self.step_sent > 0 {
                        let measured = self.step_motion.abs() as f64 / self.step_sent as f64;
                        self.px_per_unit = ((self.px_per_unit + measured) / 2.0).clamp(0.2, 20.0);
                    }
                    self.quota = self.units(Self::TARGET);
                } else if !self.ever_moved && self.probe_index + 1 < self.probe_count {
                    self.probe_index += 1;
                } else if !self.ever_moved && self.inverted && !self.uninvert_tried {
                    self.inverted = false;
                    self.inverted_confirmed = false;
                    self.uninvert_tried = true;
                    self.direction_checked = false;
                    self.probe_index = 0;
                    self.idle = 0;
                } else {
                    self.idle += 1;
                    if self.idle >= Self::IDLE_STEPS && now - self.last_motion >= Self::IDLE_TIME {
                        return AutoPilotCommand::Finish(if self.ever_moved {
                            AutoPilotEnd::Edge
                        } else {
                            AutoPilotEnd::NotScrolling
                        });
                    }
                }
                self.begin_step();
                AutoPilotCommand::Wait
            }
            Phase::Backing { left } => {
                if left <= 0 {
                    self.phase = Phase::Awaiting { since: now };
                    return AutoPilotCommand::Wait;
                }
                let c = self.chunk().min(left);
                self.phase = Phase::Backing { left: left - c };
                AutoPilotCommand::Scroll(-c)
            }
            Phase::Awaiting { since } => {
                if now - since < Self::RECOVER_WAIT {
                    return AutoPilotCommand::Wait;
                }
                if self.back_remaining <= 0 {
                    return AutoPilotCommand::Finish(AutoPilotEnd::Lost);
                }
                let rem = self.back_remaining;
                self.back_remaining = 0;
                self.phase = Phase::Backing { left: rem };
                AutoPilotCommand::Wait
            }
        }
    }
}
