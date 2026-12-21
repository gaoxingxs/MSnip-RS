//! Fixed side-panel boundary detection, two-step confirmation, initial split-pane
//! displacement resolution, and first-step bridge verification.
//!
//! Ported from `ScrollSidePanels.swift`.

use std::ops::{Range, RangeInclusive};

use super::frame_digest::{ScrollFrameDigest, rgb_distance, sample_pixel};
use super::landmarks::{DisplacementOptions, LandmarkLocation, ScrollLandmarks};
use super::static_mask::ScrollStaticMask;
use super::view_tracker::{PendingFrame, TrackedFrame};

/// Whitespace column gap(s) separating left/right fixed side panels from the scrolling body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidePanelGaps {
    pub left: Option<RangeInclusive<usize>>,
    pub right: Option<RangeInclusive<usize>>,
}

impl SidePanelGaps {
    /// Intersect two gap observations; both must agree on which sides have panels and overlap.
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let meet = |a: &Option<RangeInclusive<usize>>,
                    b: &Option<RangeInclusive<usize>>|
         -> Option<Option<RangeInclusive<usize>>> {
            match (a, b) {
                (None, None) => Some(None),
                (Some(a), Some(b)) if *a.start() <= *b.end() && *b.start() <= *a.end() => {
                    Some(Some((*a.start()).max(*b.start())..=(*a.end()).min(*b.end())))
                }
                _ => None,
            }
        };
        let left = meet(&self.left, &other.left)?;
        let right = meet(&self.right, &other.right)?;
        Some(Self { left, right })
    }

    /// Resolve midpoint boundaries `(left, right_start)` requiring at least 30% body width.
    pub fn boundaries(&self, width: usize) -> Option<(usize, usize)> {
        let left = self
            .left
            .as_ref()
            .map(|g| (*g.start() + *g.end()) / 2)
            .unwrap_or(0);
        let right = self
            .right
            .as_ref()
            .map(|g| (*g.start() + *g.end()).div_ceil(2))
            .unwrap_or(width);
        if (left > 0 || right < width) && right > left && right - left >= width * 3 / 10 {
            Some((left, right))
        } else {
            None
        }
    }
}

/// Tracks fixed side panels to restrict body displacement matching to scrollable columns.
/// Output strips always retain full captured width.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrollSidePanels {
    candidate: Option<SidePanelGaps>,
    columns: Option<Range<usize>>,
    ignored_bands: u16,
    covers_scroll_bar: bool,
}

impl ScrollSidePanels {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn columns(&self) -> Option<&Range<usize>> {
        self.columns.as_ref()
    }

    #[inline]
    pub fn ignored_bands(&self) -> u16 {
        self.ignored_bands
    }

    #[inline]
    pub fn covers_scroll_bar(&self) -> bool {
        self.covers_scroll_bar
    }

    /// Directly set confirmed columns and ignored band mask (useful for testing/serialization).
    pub fn set_confirmed(&mut self, columns: Option<Range<usize>>, ignored_bands: u16) {
        self.columns = columns;
        self.ignored_bands = ignored_bands;
    }

    /// Confirm fixed side panels only after two consecutive observations agree on overlapping
    /// gap boundaries with stationary ink inside the panel columns.
    pub fn observe(
        &mut self,
        anchor: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        body: Range<usize>,
    ) {
        let w = current.width();
        self.covers_scroll_bar = false;
        let Some(found) = Self::detect(anchor, current, dy, body.start, body.end) else {
            self.candidate = None;
            return;
        };
        let Some(edges) = found.boundaries(w) else {
            self.candidate = None;
            return;
        };
        let zone = ScrollFrameDigest::scroller_zone_width(w);
        let end = w.saturating_sub(zone);
        let mut xs: Vec<usize> = (0..edges.0).step_by(2).collect();
        xs.extend((edges.1..end).step_by(2));
        if !Self::ink_stays_put(anchor, current, &xs, body) {
            self.candidate = None;
            return;
        }
        self.covers_scroll_bar =
            found.right.as_ref().map(|r| *r.end()).unwrap_or(w) <= end.saturating_sub(zone);
        let Some(confirmed) = self
            .candidate
            .as_ref()
            .and_then(|c| c.intersect(&found))
            .and_then(|both| both.boundaries(w))
        else {
            self.candidate = Some(found);
            return;
        };
        self.candidate = None;
        let previous = self.columns.clone().unwrap_or(0..w);
        let left = previous.start.max(confirmed.0);
        let right = previous.end.min(confirmed.1);
        if right <= left || right - left < w * 3 / 10 {
            return;
        }
        self.columns = Some(left..right);
        self.ignored_bands = ScrollStaticMask::sampled_bands(w, 0..left)
            | ScrollStaticMask::sampled_bands(w, right..w);
    }

    fn ink_stays_put(
        a: &ScrollFrameDigest,
        b: &ScrollFrameDigest,
        columns: &[usize],
        rows: Range<usize>,
    ) -> bool {
        if rows.len() < 2 {
            return false;
        }
        let mut textured = 0usize;
        let mut same = 0usize;
        for y in (rows.start..(rows.end - 1)).step_by(2) {
            for &x in columns {
                let pa = sample_pixel(&a.image, x, y);
                let pb = sample_pixel(&b.image, x, y);
                if rgb_distance(pa, sample_pixel(&a.image, x, y + 1)) <= 40
                    && rgb_distance(pb, sample_pixel(&b.image, x, y + 1)) <= 40
                {
                    continue;
                }
                textured += 1;
                if rgb_distance(pa, pb) <= 12 {
                    same += 1;
                }
            }
        }
        textured >= 12 && same * 100 >= textured * 85
    }

    /// Resolve a large early jump when a footer pushes a side TOC to a different offset:
    /// propose candidates excluding left/right quarters, verify a real panel boundary, and
    /// confirm the exact displacement in both directions.
    pub fn initial_displacement(
        old: &TrackedFrame,
        first: &TrackedFrame,
        next: &ScrollFrameDigest,
        marks: &ScrollLandmarks,
        rows: Range<usize>,
    ) -> Option<i32> {
        if (old.top.unsigned_abs() as usize) * 3 >= rows.len() {
            return None;
        }
        let w = next.width();
        let mut step: Option<i32> = None;
        let track_opts = DisplacementOptions {
            tracking: true,
            ..Default::default()
        };

        for left in [true, false] {
            let side: u16 = if left { 0x000f } else { 0xf000 };
            let LandmarkLocation::Found(dy) =
                marks.displacement_with(&old.marks, rows.clone(), side, &track_opts)
            else {
                continue;
            };
            let abs_dy = dy.unsigned_abs() as usize;
            if abs_dy * 3 < rows.len() * 2
                || abs_dy * 4 > rows.len() * 3
                || (old.top != 0 && dy.signum() != old.top.signum())
            {
                continue;
            }
            let refs: &[&TrackedFrame] = if old.top == 0 {
                &[old]
            } else {
                &[old, first]
            };
            for &ref_frame in refs {
                let shift = old.top + dy - ref_frame.top;
                let (anchor, curr) = if dy > 0 {
                    (ref_frame.digest.as_ref(), next)
                } else {
                    (next, ref_frame.digest.as_ref())
                };
                let Some(gaps) = Self::detect(anchor, curr, shift.abs(), rows.start, rows.end)
                else {
                    continue;
                };
                let Some(b) = gaps.boundaries(w) else {
                    continue;
                };
                let columns = if left { b.0..w } else { 0..b.1 };
                let excluded = marks.excluded_bands(columns.clone());
                let same_ref = std::ptr::eq(ref_frame, old);
                if columns.len() * 4 < w * 3
                    || excluded == 0
                    || (!same_ref
                        && marks.displacement_with(
                            &ref_frame.marks,
                            rows.clone(),
                            excluded,
                            &track_opts,
                        ) != LandmarkLocation::Found(shift))
                    || marks.displacement_with(&old.marks, rows.clone(), excluded, &track_opts)
                        != LandmarkLocation::Found(dy)
                    || old
                        .marks
                        .displacement_with(marks, rows.clone(), excluded, &track_opts)
                        != LandmarkLocation::Found(-dy)
                {
                    continue;
                }
                if let Some(prev_step) = step
                    && prev_step != dy
                {
                    return None;
                }
                step = Some(dy);
                break;
            }
        }
        step
    }

    /// When step 1 moved both sidebar and body, wait for step 2 to establish the sidebar boundary,
    /// then retroactively verify step 1 and total displacement on the same body columns.
    pub fn first_steps(
        start: &TrackedFrame,
        middle: &PendingFrame,
        next: &ScrollFrameDigest,
        marks: &ScrollLandmarks,
    ) -> Option<(i32, i32)> {
        let w = next.width();
        let h = next.height();
        let m = ScrollFrameDigest::detect_static_margins(&middle.digest.rows, &next.rows, h);
        let rows = m.sticky_top..h.saturating_sub(m.sticky_bottom);
        let LandmarkLocation::Found(step) = marks.displacement(&middle.marks, rows.clone(), 0)
        else {
            return None;
        };
        if step == 0 {
            return None;
        }
        let (anchor, curr) = if step > 0 {
            (middle.digest.as_ref(), next)
        } else {
            (next, middle.digest.as_ref())
        };
        let gaps = Self::detect(anchor, curr, step.abs(), rows.start, rows.end)?;
        let boundary = gaps.boundaries(w)?;
        let columns = boundary.0..boundary.1;
        let side = marks.excluded_bands(columns.clone());
        if columns.len() <= w / 2 || side == 0 {
            return None;
        }
        let LandmarkLocation::Found(first) =
            middle.marks.displacement(&start.marks, rows.clone(), side)
        else {
            return None;
        };
        if first.signum() != step.signum()
            || !start
                .marks
                .confirms(-first, &middle.marks, rows.clone(), side)
            || !marks.confirms(step, &middle.marks, rows.clone(), side)
        {
            return None;
        }
        let total = first + step;
        if (total.unsigned_abs() as usize) < rows.len()
            && !marks.confirms(total, &start.marks, rows, side)
        {
            return None;
        }
        Some((first, total))
    }

    /// Detect left/right fixed side-panel whitespace gaps given `anchor[y + dy] == current[y]`.
    pub fn detect(
        anchor: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: i32,
        work_top: usize,
        work_bottom: usize,
    ) -> Option<SidePanelGaps> {
        let w = current.width();
        if dy < 2 || anchor.width() != w || w < 160 {
            return None;
        }
        let dy_u = dy as usize;
        if work_bottom <= dy_u {
            return None;
        }
        let rows_end = work_bottom - dy_u;
        if rows_end <= work_top || rows_end - work_top < 48 {
            return None;
        }

        // 0 = uninformative, 1 = body, 2 = sidebar, -1 = ambiguous
        let mut kind = [0i8; 16];
        for (b, slot) in kind.iter_mut().enumerate() {
            let mut moving = 0usize;
            let mut fixed = 0usize;
            let mut sampled = 0usize;
            for y in (work_top..rows_end).step_by(2) {
                sampled += 1;
                let c = &current.rows[y];
                let a = &anchor.rows[y + dy_u];
                let same = &anchor.rows[y];
                if c.energy[b] < 8 && a.energy[b] < 8 {
                    continue;
                }
                let shifted = (c.bands[b] as i32 - a.bands[b] as i32).abs()
                    + (c.chroma[b] as i32 - a.chroma[b] as i32).abs();
                let still = (c.bands[b] as i32 - same.bands[b] as i32).abs()
                    + (c.chroma[b] as i32 - same.chroma[b] as i32).abs();
                if shifted <= 4 {
                    if still > 4 {
                        moving += 1;
                    }
                } else {
                    fixed += 1;
                }
            }
            let informative = moving + fixed;
            *slot = if informative * 25 < sampled {
                0
            } else if moving * 2 >= informative {
                1
            } else if fixed * 20 >= informative * 17 {
                2
            } else {
                -1
            };
        }
        if !kind.contains(&1) {
            return None;
        }

        let x0 = 4.min(w / 16);
        let x1 = (x0 + 16).max(w.saturating_sub(ScrollFrameDigest::scroller_zone_width(w)));
        let band_start = |b: usize| x0 + (x1 - x0) * b / 16;

        let edge_panel = |order: &[usize]| -> Option<(usize, usize)> {
            let mut last_side: Option<usize> = None;
            for &b in order {
                match kind[b] {
                    2 => last_side = Some(b),
                    0 => continue,
                    1 => return last_side.map(|ls| (ls, b)),
                    _ => return None,
                }
            }
            None
        };

        let height = current.height();
        let margin = (height / 8).min((rows_end - work_top) / 4);
        let sample_lo = work_top.max(margin);
        let sample_hi = rows_end.min(height.saturating_sub(dy_u + margin));
        let samples: Vec<usize> = if sample_lo < sample_hi {
            (sample_lo..sample_hi).collect()
        } else {
            Vec::new()
        };

        let column_kind = |x: usize| -> i8 {
            let (moving, fixed) = Self::motion(anchor, current, dy_u, x, &samples);
            if moving + fixed < 3 {
                return 0;
            }
            if moving * 2 >= moving + fixed {
                1
            } else if fixed * 20 >= (moving + fixed) * 17 {
                2
            } else {
                0
            }
        };

        let left_order: [usize; 16] = std::array::from_fn(|i| i);
        let right_order: [usize; 16] = std::array::from_fn(|i| 15 - i);

        let mut left_gap = None;
        if let Some((last_side, first_content)) = edge_panel(&left_order) {
            let lo = band_start(last_side);
            let hi = x1.min(band_start(first_content + 1));
            let mut last_side_x = lo as isize - 1;
            let mut first_content_x = band_start(first_content) as isize;
            for x in lo..hi {
                let k = column_kind(x);
                if k == 1 {
                    first_content_x = x as isize;
                    break;
                }
                if k == 2 {
                    last_side_x = x as isize;
                }
            }
            if last_side_x < first_content_x {
                left_gap = Some(((last_side_x + 1) as usize)..=(first_content_x as usize));
            }
        }

        let mut right_gap = None;
        if let Some((last_side, first_content)) = edge_panel(&right_order) {
            let lo = band_start(first_content);
            let hi = x1.min(band_start(last_side + 1));
            let mut first_side_x = hi as isize;
            let mut last_content_x = band_start(first_content + 1) as isize - 1;
            for x in (lo..hi).rev() {
                let k = column_kind(x);
                if k == 1 {
                    last_content_x = x as isize;
                    break;
                }
                if k == 2 {
                    first_side_x = x as isize;
                }
            }
            if last_content_x < first_side_x {
                right_gap = Some(((last_content_x + 1) as usize)..=(first_side_x as usize));
            }
        }

        if left_gap.is_none() && right_gap.is_none() {
            return None;
        }
        Some(SidePanelGaps {
            left: left_gap,
            right: right_gap,
        })
    }

    fn motion(
        anchor: &ScrollFrameDigest,
        current: &ScrollFrameDigest,
        dy: usize,
        x: usize,
        rows: &[usize],
    ) -> (usize, usize) {
        let mut moving = 0usize;
        let mut fixed = 0usize;
        for &y in rows {
            if y + 1 >= current.height() || y + dy >= anchor.height() {
                continue;
            }
            let c = sample_pixel(&current.image, x, y);
            if rgb_distance(c, sample_pixel(&current.image, x, y + 1)) <= 40 {
                continue;
            }
            if rgb_distance(c, sample_pixel(&anchor.image, x, y + dy)) <= 24 {
                if rgb_distance(c, sample_pixel(&anchor.image, x, y)) > 24 {
                    moving += 1;
                }
            } else {
                fixed += 1;
            }
        }
        (moving, fixed)
    }
}
