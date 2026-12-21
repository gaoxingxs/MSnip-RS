//! User input activity policy for scroll longshot capture.
//!
//! Ported from `ScrollInputActivity.swift`: distinguishes user-driven scrolling from
//! idle page mutations (ad reflow, incoming messages, popups) using the time since
//! the latest wheel/key/mouse event.

/// Pure policy determining whether incoming scroll frames occur during active user input.
pub struct ScrollInputActivity;

impl ScrollInputActivity {
    /// Smooth scrolling, trackpad inertia, and most web scroll animations finish within
    /// this window; the OS keeps emitting wheel events throughout inertia.
    pub const WINDOW: f64 = 1.0;

    /// A selection drag or hotkey just triggered the capture session. Older events may
    /// belong to a previous auto-scroll session and cannot prove live input timing.
    pub const STARTUP_EVIDENCE: f64 = Self::WINDOW;

    /// Returns whether trusted input timestamps are available when capture starts.
    /// When `false`, the session disables idle gating and behaves permissively.
    #[inline]
    pub fn clock_available(seconds_since_input_at_start: f64) -> bool {
        seconds_since_input_at_start.is_finite()
            && (0.0..Self::STARTUP_EVIDENCE).contains(&seconds_since_input_at_start)
    }

    /// Returns whether a frame arriving now should be treated as user-driven activity.
    ///
    /// - `seconds_since_input`: seconds since the most recent wheel, key, mouse down, or drag event.
    /// - `seconds_since_start`: seconds since capture started; the click/hotkey that started
    ///   capture does not count as scrolling input.
    /// - `auto_scrolling`: `true` while auto-pilot is actively driving the page.
    #[inline]
    pub fn is_active(
        seconds_since_input: f64,
        seconds_since_start: f64,
        auto_scrolling: bool,
    ) -> bool {
        if auto_scrolling {
            return true;
        }
        if !seconds_since_input.is_finite() || seconds_since_input < 0.0 {
            return true;
        }
        seconds_since_input < seconds_since_start && seconds_since_input <= Self::WINDOW
    }
}
