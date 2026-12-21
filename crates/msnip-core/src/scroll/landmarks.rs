//! 16-lane cross-row unique landmarks, bidirectional displacement resolution,
//! disambiguation, local-change/stationary-content detection, outside-panel verification,
//! and segment-joint matching.
//!
//! Ported from `ScrollLandmarks.swift` (plus `ink_keys`/`shares_ink` from `ScrollPageBreak.swift`).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::frame_digest::{ScrollFrameDigest, sample_pixel};
use super::image::ScrollPixelRect;
use super::landmark_evidence::{LandmarkCoverage, LandmarkVotes};
use super::overlap_verifier::ScrollOverlapVerifier;

/// Outcome of locating a viewport against a reference frame's landmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandmarkLocation {
    Found(i32),
    Ambiguous,
    Unverified,
    Missing,
}

/// Compact per-(lane, row) RGB hash and horizontal edge-sign bitmask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LandmarkSample {
    pub rgb: u64,
    pub edges: u64,
}

impl LandmarkSample {
    /// Horizontal edge sign does not depend on uniform row background tint, allowing
    /// text inside translucent windows to match.
    #[inline]
    pub fn matches(self, other: Self) -> bool {
        self.rgb == other.rgb || (self.edges != 0 && self.edges == other.edges)
    }

    #[inline]
    pub fn changes_shape(self, next: Self) -> bool {
        self.edges != next.edges || (self.edges != 0 && self.rgb != next.rgb)
    }
}

/// Optional parameters for [`ScrollLandmarks::displacement_with`].
#[derive(Default)]
pub struct DisplacementOptions<'a> {
    pub stationary_in: Option<&'a ScrollLandmarks>,
    pub tracking: bool,
    pub repaint: bool,
    pub backfill: bool,
    pub prior: Option<&'a ScrollLandmarks>,
    pub pair: Option<&'a ScrollOverlapVerifier<'a>>,
    pub history_rejects: Option<&'a dyn Fn(i32) -> bool>,
}

/// Optional parameters for [`ScrollLandmarks::joint_with`].
#[derive(Default)]
pub struct JointOptions<'a> {
    pub exact: bool,
    pub paired_step: Option<i32>,
    pub fixed_corner: Option<&'a dyn Fn(i32) -> bool>,
}

/// Numeric-only viewport landmarks and overlap samples (never holds pixel buffers).
#[derive(Debug, Clone)]
pub struct ScrollLandmarks {
    pub height: usize,
    width: usize,
    /// Unique multi-row landmark keys mapped to their row index (`-1` marks non-unique keys).
    pub unique: HashMap<u64, i32>,
    /// Flat `[lane * height + y]` sample table across 16 horizontal lanes.
    pub samples: Vec<LandmarkSample>,
}

impl ScrollLandmarks {
    pub const LANES: usize = 16;
    pub const SPAN: usize = 6;
    const REPEATED: i32 = -1;

    /// Extract 16-lane per-row samples and cross-row unique `(0, 1, 3, 6)` RGB + edge landmarks.
    pub fn new(digest: &ScrollFrameDigest) -> Self {
        let height = digest.rows.len();
        let width = digest.width();
        let mut unique: HashMap<u64, i32> = HashMap::new();
        let mut samples = vec![LandmarkSample::default(); Self::LANES * height];
        let end = width.saturating_sub(ScrollFrameDigest::scroller_zone_width(width));
        if height <= Self::SPAN || end < Self::LANES {
            return Self {
                height,
                width,
                unique,
                samples,
            };
        }
        unique.reserve(height * 4);
        for lane in 0..Self::LANES {
            let start = lane * end / Self::LANES;
            let stop = (lane + 1) * end / Self::LANES;
            let n = 24.min(stop.saturating_sub(start));
            let xs = ScrollFrameDigest::sample_centers(start..stop, n);
            let base = lane * height;
            for y in 0..height {
                let mut rgb: u64 = 5381;
                let mut edges: u64 = 0;
                let mut previous: i32 = -1;
                for &x in &xs {
                    let (r, g, b) = sample_pixel(&digest.image, x, y);
                    let packed = ((r as u64) << 16) | ((g as u64) << 8) | (b as u64);
                    rgb = (rgb ^ packed).wrapping_mul(0x100000001b3);
                    let level = r + g * 2 + b;
                    let sign: u64 = if previous < 0 {
                        0
                    } else if level > previous + 64 {
                        1
                    } else if level < previous - 64 {
                        2
                    } else {
                        0
                    };
                    edges = (edges << 2) | sign;
                    previous = level;
                }
                samples[base + y] = LandmarkSample { rgb, edges };
            }
            for y in 0..(height - Self::SPAN) {
                let i = base + y;
                let a = samples[i];
                let b = samples[i + 1];
                let c = samples[i + 3];
                let d = samples[i + Self::SPAN];
                Self::insert(&mut unique, a.rgb, b.rgb, c.rgb, d.rgb, lane, y);
                Self::insert(
                    &mut unique,
                    a.edges,
                    b.edges,
                    c.edges,
                    d.edges,
                    lane + Self::LANES,
                    y,
                );
            }
        }
        Self {
            height,
            width,
            unique,
            samples,
        }
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.width
    }

    #[inline]
    fn insert(
        unique: &mut HashMap<u64, i32>,
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        lane: usize,
        row: usize,
    ) {
        if a == b && b == c && c == d {
            return;
        }
        let key = (Self::hash4(a, b, c, d) << 5) | (lane as u64);
        unique
            .entry(key)
            .and_modify(|v| *v = Self::REPEATED)
            .or_insert(row as i32);
    }

    #[inline]
    pub(crate) fn hash4(a: u64, b: u64, c: u64, d: u64) -> u64 {
        ((a.wrapping_mul(131) ^ b).wrapping_mul(131) ^ c).wrapping_mul(131) ^ d
    }

    #[inline]
    fn strip(&self, lane: usize) -> Range<usize> {
        let end = self
            .width
            .saturating_sub(ScrollFrameDigest::scroller_zone_width(self.width));
        (lane * end / Self::LANES)..((lane + 1) * end / Self::LANES)
    }

    /// Bitmask of lanes completely outside `columns`.
    pub fn excluded_bands(&self, outside_columns: Range<usize>) -> u16 {
        let mut mask: u16 = 0;
        for lane in 0..Self::LANES {
            let s = self.strip(lane);
            let overlaps = !s.is_empty()
                && !outside_columns.is_empty()
                && s.start < outside_columns.end
                && outside_columns.start < s.end;
            if !overlaps {
                mask |= 1u16 << lane;
            }
        }
        mask
    }

    /// Verify page displacement using unique full-color strokes outside large inset cards
    /// (and outside floating overlays).
    #[allow(clippy::too_many_arguments)]
    pub fn confirms_outside_panel(
        &self,
        from: &Self,
        dy: i32,
        body: Range<usize>,
        columns: Range<usize>,
        previous: Option<&ScrollPixelRect>,
        current: Option<&ScrollPixelRect>,
        overlays: &[ScrollPixelRect],
    ) -> bool {
        let mut flanks: u16 = 0;
        for lane in 0..Self::LANES {
            let x = self.strip(lane);
            if x.start >= columns.start
                && x.end <= columns.end
                && !previous.is_some_and(|p| p.overlaps_x(&x))
                && !current.is_some_and(|c| c.overlaps_x(&x))
            {
                flanks |= 1u16 << lane;
            }
        }
        let mut first = self.height;
        let mut last: isize = -1;
        let mut lanes: u16 = 0;
        let mut rules = vec![0u16; self.height];
        let mut text = vec![0u16; self.height];

        let covers = |rect: Option<&ScrollPixelRect>, x: &Range<usize>, span: &Range<usize>| -> bool {
            rect.is_some_and(|r| r.overlaps_x(x) && r.overlaps_y(span))
        };

        for (&key, &y_raw) in &self.unique {
            if y_raw < 0 {
                continue;
            }
            let lane = (key & 31) as usize;
            if lane >= Self::LANES {
                continue;
            }
            let y = y_raw as usize;
            let old_y_signed = y_raw + dy;
            if old_y_signed < 0 {
                continue;
            }
            let old_y = old_y_signed as usize;
            if y < body.start
                || old_y < body.start
                || y.max(old_y) + Self::SPAN >= body.end
                || from.unique.get(&key) != Some(&old_y_signed)
            {
                continue;
            }
            let x = self.strip(lane);
            if columns.start > x.start || x.end > columns.end {
                continue;
            }
            let rows = y..(y + Self::SPAN + 1);
            let old_rows = old_y..(old_y + Self::SPAN + 1);
            if covers(previous, &x, &old_rows)
                || covers(current, &x, &rows)
                || overlays
                    .iter()
                    .any(|o| covers(Some(o), &x, &rows) || covers(Some(o), &x, &old_rows))
            {
                continue;
            }
            let i = lane * self.height + y;
            let j = lane * self.height + old_y;
            let mut edges: u64 = 0;
            let mut same = true;
            for k in 0..=Self::SPAN {
                if self.samples[i + k].rgb != from.samples[j + k].rgb {
                    same = false;
                    break;
                }
                edges |= self.samples[i + k].edges;
            }
            if !same {
                continue;
            }
            if edges == 0 {
                rules[y] |= 1u16 << lane;
                continue;
            }
            if edges.count_ones() < 2 {
                continue;
            }
            text[y] |= 1u16 << lane;
            first = first.min(y);
            last = last.max(y as isize);
            lanes |= 1u16 << lane;
            let side_ink = lanes & flanks;
            if side_ink.count_ones() >= 2 {
                return true;
            }
            if (flanks == 0 || side_ink != 0)
                && lanes.count_ones() >= 2
                && last - first as isize >= 16isize.max((body.len() / 8) as isize)
            {
                return true;
            }
        }

        if lanes.count_ones() < 2 || last < first as isize {
            return false;
        }
        let wide = 3usize.max((!self.excluded_bands(columns)).count_ones() as usize / 2);
        let separate_rule = |row: u16| -> bool {
            (row.count_ones() as usize) >= wide && (flanks == 0 || ((row | lanes) & flanks) != 0)
        };
        let Some(first_rule) = rules.iter().position(|&r| separate_rule(r)) else {
            return false;
        };
        let Some(last_rule) = rules.iter().rposition(|&r| separate_rule(r)) else {
            return false;
        };
        let gap = (2 * Self::SPAN).max(body.len() / 40);
        (first..=(last as usize)).any(|y| {
            text[y].count_ones() >= 2
                && y.saturating_sub(first_rule)
                    .max(last_rule.saturating_sub(y))
                    >= gap
        })
    }

    fn has_blank_gap(
        &self,
        rows: Range<usize>,
        from: &Self,
        ignoring_bands: u16,
        minimum: usize,
    ) -> bool {
        let mut run = 0usize;
        for y in rows {
            if y == 0 {
                run = 0;
                continue;
            }
            let mut blank = true;
            for lane in 0..Self::LANES {
                if (ignoring_bands & (1u16 << lane)) != 0 {
                    continue;
                }
                let i = lane * self.height + y;
                let p = self.samples[i];
                if p.edges != 0
                    || p.rgb != from.samples[i].rgb
                    || p.rgb != self.samples[i - 1].rgb
                {
                    blank = false;
                    break;
                }
            }
            if blank {
                run += 1;
                if run >= minimum {
                    return true;
                }
            } else {
                run = 0;
            }
        }
        false
    }

    fn stationary_paragraphs(
        &self,
        moving: &LandmarkVotes,
        dy: i32,
        zero: &LandmarkVotes,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
    ) -> bool {
        if !zero.distinctive()
            || (dy.unsigned_abs() as usize) > body.len() / 3
            || (!ignoring_bands).count_ones() < 12
            || moving.count == 0
        {
            return false;
        }
        let margin = 10usize.max(self.height / 32);
        let upper_i = (moving.low.min(moving.low + dy) - margin as i32).max(body.start as i32);
        let lower_i = (moving.high.max(moving.high + dy) + Self::SPAN as i32 + margin as i32)
            .min(body.end as i32)
            .max(body.start as i32);
        let sides = [
            body.start..(upper_i as usize).min(body.end),
            (lower_i as usize)..body.end,
        ];
        let inside = (self.height / 8)..(self.height - self.height / 8);

        for side in sides {
            let side_overlaps_inside = !side.is_empty()
                && !inside.is_empty()
                && side.start < inside.end
                && inside.start < side.end;
            if side.len() < self.height / 8
                || !side_overlaps_inside
                || zero.low >= side.end as i32
                || zero.high < side.start as i32
            {
                continue;
            }
            let mut first = LandmarkVotes::default();
            let mut current = LandmarkVotes::default();
            if side.len() <= Self::SPAN {
                continue;
            }
            for y in side.start..(side.end - Self::SPAN) {
                let mut lanes: u16 = 0;
                for lane in 0..Self::LANES {
                    if (ignoring_bands & (1u16 << lane)) != 0 {
                        continue;
                    }
                    let i = lane * self.height + y;
                    let a = self.samples[i].rgb;
                    let b = self.samples[i + 1].rgb;
                    if a != from.samples[i].rgb || b != from.samples[i + 1].rgb {
                        lanes = 0;
                        break;
                    }
                    if (moving.lanes & (1u16 << lane)) == 0 || a == b {
                        continue;
                    }
                    let key = (Self::hash4(
                        a,
                        b,
                        self.samples[i + 3].rgb,
                        self.samples[i + Self::SPAN].rgb,
                    ) << 5)
                        | (lane as u64);
                    if self.unique.get(&key) == Some(&(y as i32))
                        && from.unique.get(&key) == Some(&(y as i32))
                    {
                        lanes |= 1u16 << lane;
                    }
                }
                if lanes == 0 {
                    continue;
                }
                if current.count > 0 && (y as i32) - current.high >= margin as i32 {
                    if current.distinctive() && current.lanes.count_ones() >= 2 {
                        first = current;
                    }
                    if first.count > 0 {
                        let gap_start = (current.high + 1).max(0) as usize;
                        if !self.has_blank_gap(gap_start..y, from, ignoring_bands, margin / 2) {
                            first = LandmarkVotes::default();
                        }
                    }
                    current = LandmarkVotes::default();
                }
                current.add(y, lanes.trailing_zeros() as usize, inside.contains(&y));
                current.lanes |= lanes;
                if current.count >= self.height / 8
                    && current.center >= Self::SPAN
                    && current.lanes.count_ones() >= 4
                    && moving.lanes.count_ones() <= 10
                {
                    return true;
                }
                if first.count > 0
                    && current.distinctive()
                    && current.lanes.count_ones() >= 2
                    && current.high - first.low >= (self.height / 8) as i32
                    && first.center + current.center >= 5
                {
                    return true;
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn conflicts_vertically(
        &self,
        dy: i32,
        votes: &LandmarkVotes,
        evidence: &LandmarkCoverage,
        other: i32,
        rival: &LandmarkVotes,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
        pair: Option<&ScrollOverlapVerifier<'_>>,
    ) -> bool {
        if rival.count == 0
            || votes.count == 0
            || rival.span() < 2 * Self::SPAN as i32
            || !(rival.high < votes.low || votes.high < rival.low)
        {
            return false;
        }
        let slower = dy.signum() == other.signum() && other.abs() < dy.abs();
        let body = if slower {
            pair.map(|p| clamp_range(p.body(), &body)).unwrap_or(body)
        } else {
            body
        };
        let margin = body.len() / 8;
        let interior_start = (body.start + margin) as i32;
        let interior_end = body.end.saturating_sub(margin) as i32;
        let cur_start = rival.low + (Self::SPAN / 2) as i32;
        let cur_end = rival.high + (Self::SPAN / 2) as i32 + 1;
        let prev_start = cur_start + other;
        let prev_end = cur_end + other;

        let overlaps_interior = |a0: i32, a1: i32| -> bool {
            a0 < a1 && interior_start < interior_end && a0 < interior_end && interior_start < a1
        };

        let strong = evidence.center_agree >= 12.max(4 * evidence.center_contrary)
            && evidence.center_match_span() >= margin as i32;
        if !overlaps_interior(cur_start, cur_end) || !overlaps_interior(prev_start, prev_end) {
            if strong {
                return false;
            }
            if slower
                && votes.count >= 4 * rival.count
                && self.distributed_color(dy, votes, from, body.clone(), ignoring_bands)
            {
                return false;
            }
        }
        if strong {
            if (rival.lanes == 1 || rival.lanes == 0x8000)
                && (rival.lanes & votes.lanes) == 0
                && (cur_end - cur_start) <= (self.height / 10) as i32
                && other.abs() < dy.abs()
                && evidence.center_contrary == 0
                && evidence.center_lanes() >= 4
            {
                return false;
            }
            if (dy - other).abs() == 1
                && votes.span() >= (self.height / 2) as i32
                && evidence.center_lanes() >= 3
                && evidence.center_agree >= 8 * evidence.center_contrary
            {
                let core_start = (self.height / 6) as i32;
                let core_end = (self.height - self.height / 6) as i32;
                let in_core =
                    |a0: i32, a1: i32| a0 < a1 && core_start < core_end && a0 < core_end && core_start < a1;
                if !in_core(cur_start, cur_end) || !in_core(prev_start, prev_end) {
                    return false;
                }
            }
        }

        let top_i = (rival.low as isize).max(body.start as isize - dy.min(other) as isize);
        let end_i = (rival.high as isize + Self::SPAN as isize + 1)
            .min(body.end as isize - dy.max(other) as isize);
        if end_i <= top_i {
            return false;
        }
        let top = top_i.max(0) as usize;
        let end = end_i.min(self.height as isize) as usize;
        if end <= top {
            return false;
        }

        let mut ink = 0usize;
        let mut blank = 0usize;
        let mut contrary = 0usize;
        let mut rival_detail = LandmarkVotes::default();
        let mut selected_detail = 0usize;

        for lane in 0..Self::LANES {
            if (rival.lanes & (1u16 << lane)) == 0 {
                continue;
            }
            let base = lane * self.height;
            for y in top..end {
                let i = base + y;
                if y + 1 < end
                    && self.samples[i].changes_shape(self.samples[i + 1])
                    && !self.same_row_pair(i, from, i)
                {
                    let follows = |shift: i32| -> bool {
                        let j = (i as isize + shift as isize) as usize;
                        self.same_row_pair(i, from, j) && !self.same_row_pair(j, from, j)
                    };
                    let follows_rival = follows(other);
                    let follows_selected = follows(dy);
                    if follows_rival && !follows_selected {
                        rival_detail.add(y, lane, false);
                    }
                    if follows_selected && !follows_rival {
                        selected_detail += 1;
                    }
                }
                let alt_idx = (i as isize + other as isize) as usize;
                let dy_idx = (i as isize + dy as isize) as usize;
                let alternate = from.samples[alt_idx].edges != 0;
                if (from.samples[dy_idx].edges != 0) == alternate {
                    continue;
                }
                if (self.samples[i].edges != 0) != alternate {
                    contrary += 1;
                } else if alternate {
                    ink += 1;
                } else {
                    blank += 1;
                }
            }
        }

        if rival_detail.foreground()
            && rival_detail.span() >= 2 * Self::SPAN as i32
            && rival_detail.count >= 4 * selected_detail
        {
            return true;
        }
        ink.min(blank) >= Self::SPAN && ink + blank >= 4 * contrary
    }

    fn has_returning_detail(&self, gap: &Self, rows: Range<usize>, lanes: u16) -> bool {
        if self.height != gap.height || self.width != gap.width || self.height <= Self::SPAN {
            return false;
        }
        let mut votes = LandmarkVotes::default();
        for lane in 0..Self::LANES {
            if (lanes & (1u16 << lane)) == 0 {
                continue;
            }
            let base = lane * self.height;
            let mut moving_bits: u64 = 0;
            for y in rows.clone() {
                moving_bits |= self.samples[base + y].edges ^ gap.samples[base + y].edges;
            }
            if moving_bits == 0 {
                continue;
            }
            let key_fn = |frame: &Self, y: usize| -> Option<u64> {
                let i = base + y;
                let a = frame.samples[i].edges & moving_bits;
                let b = frame.samples[i + 1].edges & moving_bits;
                let c = frame.samples[i + 3].edges & moving_bits;
                let d = frame.samples[i + Self::SPAN].edges & moving_bits;
                if a != b || b != c || c != d {
                    Some(Self::hash4(a, b, c, d))
                } else {
                    None
                }
            };
            let mut positions: HashMap<u64, i32> = HashMap::new();
            for y in 0..(self.height - Self::SPAN) {
                if let Some(k) = key_fn(self, y) {
                    positions
                        .entry(k)
                        .and_modify(|v| *v = Self::REPEATED)
                        .or_insert(y as i32);
                }
            }
            for (&k, &y_raw) in &positions {
                if y_raw < 0 {
                    continue;
                }
                let y = y_raw as usize;
                if y >= rows.start && y + Self::SPAN < rows.end && key_fn(gap, y) != Some(k) {
                    votes.add(y, lane, false);
                }
            }
            if votes.distinctive() {
                return true;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn distinguish(
        &self,
        votes: &[LandmarkVotes],
        up: usize,
        down: usize,
        far: usize,
        from: &Self,
        rows: Range<usize>,
        ignoring_bands: u16,
        history_rejects: Option<&dyn Fn(i32) -> bool>,
    ) -> Option<(i32, i32)> {
        let zero = rows.len() - 1;
        let strong = |index: usize| index != zero && votes[index].count >= 48;
        let first = if strong(up) { up } else { down };
        if !strong(first) {
            return None;
        }
        let mut second = if first == up { down } else { up };
        if !strong(second) {
            if (first as isize - zero as isize).unsigned_abs() <= Self::SPAN {
                second = far;
            } else if first == far && votes[first].center == 0 {
                for i in 0..votes.len() {
                    if i != first
                        && strong(i)
                        && (!strong(second) || votes[i].center > votes[second].center)
                    {
                        second = i;
                    }
                }
            }
        }
        let first_dy = first as i32 - zero as i32;
        if first == second
            || second == zero
            || (!strong(second)
                && !(votes[second].center * 4 >= 12.max(votes[first].center)
                    && self.matches_colors(from, first_dy, rows.clone(), ignoring_bands)))
        {
            return None;
        }
        let second_dy = second as i32 - zero as i32;
        let x = self.coverage(first_dy, from, rows.clone(), ignoring_bands, true);
        let y = self.coverage(second_dy, from, rows.clone(), ignoring_bands, true);

        if (x.contrary == 0) != (y.contrary == 0) {
            let (m, rival, index, other) = if x.contrary == 0 {
                (x, y, first, second)
            } else {
                (y, x, second, first)
            };
            let dy = index as i32 - zero as i32;
            let v = &votes[index];
            let overlap = rows.len() as i32 - dy.abs();
            if (dy.unsigned_abs() as usize) * 4 <= rows.len() * 3
                && v.lanes.count_ones() >= 3
                && v.span() >= overlap / 2
                && m.agree >= 64
                && rival.contrary >= 64.max(rival.agree)
                && rival.current_contrary.min(rival.prior_contrary) >= Self::SPAN
                && self.matches_colors(from, dy, rows.clone(), ignoring_bands)
            {
                return Some((dy, other as i32 - zero as i32));
            }
        }

        let clear = |c: &LandmarkCoverage, index: usize, rival: &LandmarkCoverage| -> bool {
            if c.center_agree < 96.max(c.center_contrary * 9) {
                return false;
            }
            if c.center_lanes() >= 4 {
                return true;
            }
            if rival.center_contrary < 96.max(rival.center_agree)
                || rival.prior_contrary.min(rival.current_contrary) < 32
            {
                return false;
            }
            if rows.len() <= 2 * Self::SPAN {
                return false;
            }
            let inside = (rows.start + Self::SPAN)..(rows.end - Self::SPAN);
            let inner =
                self.coverage(index as i32 - zero as i32, from, inside, ignoring_bands, true);
            inner.center_lanes() >= 4
        };

        let mut prefer_first = clear(&x, first, &y);
        let prefer_second = clear(&y, second, &x);
        if prefer_first && prefer_second {
            if (x.center_contrary == 0) == (y.center_contrary == 0) {
                return None;
            }
            prefer_first = x.center_contrary == 0;
            let other = if prefer_first { &y } else { &x };
            let rival_dy = (if prefer_first { second } else { first }) as i32 - zero as i32;
            if other.prior_contrary.min(other.current_contrary) < Self::SPAN
                || !history_rejects.is_some_and(|f| f(rival_dy))
            {
                return None;
            }
        } else if !prefer_first && !prefer_second {
            return None;
        }

        let (m, other, index, rival) = if prefer_first {
            (x, y, first, second)
        } else {
            (y, x, second, first)
        };
        let dy = index as i32 - zero as i32;
        let overlap = (rows.len() as i32 - dy.abs()).max(0);
        let v = &votes[index];
        let colors = m.center_match_span();
        let landmarks = v.span() + Self::SPAN as i32;
        if (dy.unsigned_abs() as usize) * 4 > self.height * 3
            || (overlap as usize) < self.height / 5
            || m.agree < m.contrary * 2
            || colors.min(landmarks) < overlap / 4
            || colors.max(landmarks) < overlap / 2
            || other.center_contrary < Self::SPAN
        {
            return None;
        }
        let rival_dy = rival as i32 - zero as i32;
        let disputed = other.prior_contrary.min(other.current_contrary) >= Self::SPAN
            && other.center_contrary >= 32.max(other.center_agree.div_ceil(8));
        if !disputed && !history_rejects.is_some_and(|f| f(rival_dy)) {
            return None;
        }
        Some((dy, rival_dy))
    }

    fn opposite_overlap(
        &self,
        dy: i32,
        from: &Self,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> Option<i32> {
        let (head, tail) = if dy > 0 { (from, self) } else { (self, from) };
        let mut prefix: u64 = 0;
        let mut suffix: u64 = 0;
        let mut power: u64 = 1;
        let mut longest = 0usize;
        let multiplier: u64 = 0x100000001b3;
        for n in 1..rows.len() {
            let mut first: u64 = 0;
            let mut last: u64 = 0;
            for lane in 0..Self::LANES {
                if (ignoring_bands & (1u16 << lane)) != 0 {
                    continue;
                }
                let i = lane * self.height;
                first = first.wrapping_mul(131) ^ head.samples[i + rows.start + n - 1].rgb;
                last = last.wrapping_mul(131) ^ tail.samples[i + rows.end - n].rgb;
            }
            prefix = prefix.wrapping_mul(multiplier).wrapping_add(first);
            suffix = suffix.wrapping_add(last.wrapping_mul(power));
            power = power.wrapping_mul(multiplier);
            if prefix == suffix {
                longest = n;
            }
        }
        if longest < 24.max(rows.len() / 8) {
            return None;
        }
        let other = dy.signum() * (longest as i32 - rows.len() as i32);
        let c = self.coverage(other, from, rows, ignoring_bands, true);
        if c.coherent()
            && c.center_contrary == 0
            && c.center_agree >= 48
            && c.center_lanes() >= 3
            && c.center_match_span() >= (longest / 3) as i32
        {
            Some(other)
        } else {
            None
        }
    }

    /// Locate displacement against `from` using default options.
    #[inline]
    pub fn displacement(
        &self,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
    ) -> LandmarkLocation {
        self.displacement_with(from, body, ignoring_bands, &DisplacementOptions::default())
    }

    /// Full displacement resolution with optional tracking, repaint recovery, split-pane
    /// resolution, stationary gap checks, and history rejection callbacks.
    pub fn displacement_with(
        &self,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
        opts: &DisplacementOptions<'_>,
    ) -> LandmarkLocation {
        if self.height != from.height || self.width != from.width {
            return LandmarkLocation::Missing;
        }
        let rows = clamp_range(body, &(0..self.height));
        if rows.len() <= Self::SPAN {
            return LandmarkLocation::Missing;
        }
        let zero_index = rows.len() - 1;
        let votes = self.displacement_votes(from, rows.clone(), ignoring_bands);
        let motion = opts.pair.and_then(|p| {
            p.resolve_motion(&votes, rows.clone(), ignoring_bands, |dy, lanes| {
                let ink = self.coverage(dy, from, rows.clone(), !lanes, false);
                ink.agree >= 2 * ink.contrary
            })
        });
        if motion == Some(LandmarkLocation::Ambiguous) {
            return LandmarkLocation::Ambiguous;
        }

        let mut candidates: Vec<(usize, u16, bool)> = Vec::new();
        let mut central_peak = 0usize;
        let mut overall_peak = 0usize;
        let mut up = zero_index;
        let mut down = zero_index;
        let mut far = zero_index;

        for (index, v) in votes.iter().enumerate() {
            if index == zero_index || !v.distinctive() {
                continue;
            }
            candidates.push((index, 0, false));
            central_peak = central_peak.max(v.center);
            overall_peak = overall_peak.max(v.count);
            if !opts.tracking {
                continue;
            }
            if index < zero_index && (up == zero_index || v.count > votes[up].count) {
                up = index;
            }
            if index > zero_index && (down == zero_index || v.count > votes[down].count) {
                down = index;
            }
            let dist = (index as isize - zero_index as isize).unsigned_abs();
            if dist * 3 >= rows.len() * 2 && (far == zero_index || v.count > votes[far].count) {
                far = index;
            }
        }

        let mut found: Option<(i32, LandmarkVotes, LandmarkCoverage)> = None;
        let mut alternate: Option<(i32, LandmarkVotes, LandmarkCoverage)> = None;
        let mut fixed_sides_cache: Option<u16> = None;
        let proof = if opts.tracking {
            self.distinguish(
                &votes,
                up,
                down,
                far,
                from,
                rows.clone(),
                ignoring_bands,
                opts.history_rejects,
            )
        } else {
            None
        };

        for i in 0..candidates.len() {
            let index = candidates[i].0;
            let dy = index as i32 - zero_index as i32;
            let v = votes[index];
            if let Some(m) = motion
                && m != LandmarkLocation::Found(dy)
            {
                continue;
            }
            let edge = opts.tracking && index == far && v.lanes.count_ones() >= 3;
            let (weight, peak) = if central_peak >= 12 && !edge {
                (v.center, central_peak)
            } else {
                (v.count, overall_peak)
            };
            let overlap = rows.len() - dy.unsigned_abs() as usize;
            let extended = opts.tracking
                && v.count == overall_peak
                && v.center > 0
                && v.lanes.count_ones() >= 8
                && v.span() >= (overlap / 2) as i32;
            let preferred =
                (weight * 4 >= peak && weight >= 3) || proof.is_some_and(|p| p.0 == dy) || extended;
            if motion.is_none() && !preferred && v.count != overall_peak {
                continue;
            }
            let evidence = self.coverage(dy, from, rows.clone(), ignoring_bands, false);
            let lanes = evidence.supported_lanes & v.lanes;
            if (lanes & 0x0ff0).count_ones() >= 2 || lanes.count_ones() >= 4 {
                let clear = evidence.center_contrary == 0 && evidence.center_lanes() >= 4;
                let fixed_sides = *fixed_sides_cache.get_or_insert_with(|| {
                    opts.prior
                        .map(|p| from.coverage(0, p, rows.clone(), ignoring_bands, false).supported_lanes)
                        .unwrap_or(0)
                        & 0xf00f
                });
                for &(_, other_lanes, other_clear) in &candidates[..i] {
                    if other_lanes == 0 {
                        continue;
                    }
                    let mask: u16 = if clear || other_clear {
                        0x0ff0
                    } else {
                        !fixed_sides
                    };
                    let a = (lanes & !other_lanes & mask).count_ones();
                    let b = (other_lanes & !lanes & mask).count_ones();
                    if a.min(b) >= 2 && a.min(b) * 2 >= a.max(b) {
                        return LandmarkLocation::Ambiguous;
                    }
                }
                candidates[i] = (index, lanes, clear);
            }
            if motion.is_none() && (!preferred || !evidence.verified(&v, overlap)) {
                if v.count == overall_peak {
                    alternate = Some((dy, v, evidence));
                }
                continue;
            }
            if let Some(prior_found) = found {
                let Some((match_dy, rejected_dy)) = proof else {
                    return LandmarkLocation::Ambiguous;
                };
                if prior_found.0 == match_dy && dy == rejected_dy {
                    continue;
                }
                if !(dy == match_dy && prior_found.0 == rejected_dy) {
                    return LandmarkLocation::Ambiguous;
                }
            }
            found = Some((dy, v, evidence));
        }

        if found.is_none()
            && opts.repaint
            && let Some(a) = alternate
        {
            let competing = votes.iter().enumerate().any(|(i, v)| {
                i != zero_index
                    && (i as i32 - zero_index as i32) != a.0
                    && v.count >= 24.max(overall_peak / 16)
                    && v.lanes.count_ones() >= 2
                    && v.span() >= (rows.len() / 8) as i32
            });
            if !competing {
                let proposal = &a.1;
                let text = a.2.center_agree >= 64 && proposal.count >= rows.len() / 3;
                let wide = opts.tracking
                    && proposal.lanes.count_ones() >= 8
                    && proposal.span() * 2 >= rows.len() as i32;
                if self.distributed_color(a.0, proposal, from, rows.clone(), ignoring_bands)
                    || ((text || wide)
                        && proposal.lanes.count_ones() >= 4
                        && ignoring_bands.count_ones() <= 4
                        && opts.pair.is_some_and(|p| p.matches_boundaries(a.0, rows.clone())))
                {
                    found = Some(a);
                }
            }
        }

        if let Some((found_dy, moving, evidence)) = found {
            let overlap = rows.len() as i32 - found_dy.abs();
            if opts.stationary_in.is_some()
                && (found_dy.unsigned_abs() as usize) <= Self::SPAN
                && !evidence.coherent()
                && moving.span() * 4 < overlap
            {
                return LandmarkLocation::Ambiguous;
            }
            let still = votes[zero_index];
            if (found_dy.unsigned_abs() as usize) <= rows.len() / 3
                && still.center >= 24
                && (still.lanes & moving.lanes).count_ones() >= 3
                && (still.high + (Self::SPAN as i32) < moving.low
                    || moving.high + (Self::SPAN as i32) < still.low)
            {
                if opts.backfill {
                    return LandmarkLocation::Ambiguous;
                }
                if opts.tracking
                    && (found_dy.unsigned_abs() as usize) <= Self::SPAN
                    && moving.span() < (rows.len() / 3) as i32
                    && moving.lanes.count_ones() <= 6
                    && still.count >= moving.count
                    && still.center >= moving.center
                    && still.span() >= (rows.len() / 3) as i32
                {
                    return LandmarkLocation::Found(0);
                }
            }
            if self.stationary_paragraphs(
                &moving,
                found_dy,
                &still,
                from,
                rows.clone(),
                ignoring_bands,
            ) {
                return LandmarkLocation::Ambiguous;
            }
            for &(index, _, _) in &candidates {
                let other_dy = index as i32 - zero_index as i32;
                if other_dy == found_dy {
                    continue;
                }
                if self.conflicts_vertically(
                    found_dy,
                    &moving,
                    &evidence,
                    other_dy,
                    &votes[index],
                    from,
                    rows.clone(),
                    ignoring_bands,
                    opts.pair,
                ) {
                    return LandmarkLocation::Ambiguous;
                }
            }
            let ignored = if motion.is_none() {
                ignoring_bands | 0xf00f
            } else {
                !evidence.supported_lanes
            };
            if let Some(rival) = self.opposite_overlap(found_dy, from, rows.clone(), ignored)
                && !opts.history_rejects.is_some_and(|f| f(rival))
            {
                if motion.is_none() {
                    return LandmarkLocation::Ambiguous;
                }
                let mut top = rows.start as isize;
                let mut end = rows.end as isize;
                for (index, v) in votes.iter().enumerate() {
                    let step = index as i32 - zero_index as i32;
                    if !v.is_motion(step, rows.len()) || step == found_dy {
                        continue;
                    }
                    top = top.max(
                        v.high as isize + step.max(0) as isize + 2 * Self::SPAN as isize
                            - rival.abs() as isize,
                    );
                    end = end.min(
                        v.low as isize + step.min(0) as isize - Self::SPAN as isize
                            + rival.abs() as isize,
                    );
                }
                if end - top <= rival.abs() as isize {
                    return LandmarkLocation::Ambiguous;
                }
                let sub = (top.max(0) as usize)..(end.min(self.height as isize) as usize);
                if self
                    .coverage(rival, from, sub, ignoring_bands, true)
                    .contrary
                    < Self::SPAN
                {
                    return LandmarkLocation::Ambiguous;
                }
            }
            return LandmarkLocation::Found(found_dy);
        }

        let zero = votes[zero_index];
        if opts.tracking
            && opts.pair.is_some()
            && zero.count >= rows.len().max(overall_peak * 4)
            && zero.span() >= (rows.len() / 2) as i32
        {
            let fixed = self.coverage(0, from, rows.clone(), ignoring_bands, false);
            if fixed.supported_lanes.count_ones() >= 10 && fixed.center_lanes() >= 4 {
                return LandmarkLocation::Found(0);
            }
        }
        if zero.distinctive() && self.identical_samples(from) {
            if let Some(gap) = opts.stationary_in {
                return if self.has_returning_detail(gap, rows, zero.lanes) {
                    LandmarkLocation::Found(0)
                } else {
                    LandmarkLocation::Missing
                };
            }
            if zero.center >= 12 && zero.span() >= (rows.len() / 4) as i32 {
                return LandmarkLocation::Found(0);
            }
        }
        if overall_peak == 0 {
            LandmarkLocation::Missing
        } else {
            LandmarkLocation::Unverified
        }
    }

    #[inline]
    pub fn confirms(
        &self,
        dy: i32,
        against: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
    ) -> bool {
        self.displacement(against, body, ignoring_bands) == LandmarkLocation::Found(dy)
    }

    #[inline]
    pub fn identical_samples(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.samples == other.samples
    }

    /// Detect localized animation/hover changes surrounded by stationary unique body landmarks.
    /// Returns `Some(0)` for small hover highlights, `Some(changed_lanes)` for larger localized
    /// animations, or `None` if changes are not localized.
    pub fn local_change(
        &self,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
        initial: bool,
    ) -> Option<u16> {
        let inset = if initial { self.height / 10 } else { 0 };
        let mut lo = self.height as i32;
        let mut hi = -1i32;
        let mut changed: u16 = 0;

        for lane in 0..Self::LANES {
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let base = lane * self.height;
            for y in body.clone() {
                if self.samples[base + y] != from.samples[base + y] {
                    changed |= 1u16 << lane;
                    lo = lo.min(y as i32);
                    hi = hi.max(y as i32);
                    if hi - lo >= (body.len() / 2) as i32 {
                        return None;
                    }
                }
            }
        }

        let width = Self::LANES as i32
            - changed.trailing_zeros() as i32
            - changed.leading_zeros() as i32;
        if width > 10 {
            return None;
        }
        let hover = width <= 2 && (hi - lo) < (body.len() / 8) as i32;
        let mut above: u16 = 0;
        let mut below: u16 = 0;
        let mut outside = LandmarkVotes::default();

        for (&key, &y_raw) in &self.unique {
            if y_raw < 0 {
                continue;
            }
            let y = y_raw as usize;
            if y < body.start || y + Self::SPAN >= body.end {
                continue;
            }
            let lane = (key & 15) as usize;
            let bit = 1u16 << lane;
            if (ignoring_bands & bit) != 0 || from.unique.get(&key) != Some(&y_raw) {
                continue;
            }
            if (changed & bit) == 0 {
                outside.add(y, lane, false);
            } else if (y as i32 + Self::SPAN as i32) < lo && y >= inset {
                above |= bit;
            } else if (y as i32) > hi && y + Self::SPAN < self.height.saturating_sub(inset) {
                below |= bit;
            }
            if outside.lanes.count_ones() >= 3
                && outside.span() >= (body.len() / 2) as i32
                && (hover || (above & below).count_ones() >= 3)
            {
                return Some(if hover { 0 } else { changed });
            }
        }
        None
    }

    /// Returns `true` when 90% (or 60% during scrollbar-induced reflow) of unique RGB body
    /// landmarks remain stationary across both left and right halves of the viewport.
    pub fn stationary_content(
        &self,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
        reflow: bool,
    ) -> bool {
        let mid = body.start + body.len() / 2;
        let mut upper: u16 = 0;
        let mut lower: u16 = 0;
        let mut same = 0usize;
        let mut total = 0usize;

        for (&key, &y_raw) in &self.unique {
            if (key & 16) != 0 || y_raw < 0 {
                continue;
            }
            let y = y_raw as usize;
            if y < body.start || y + Self::SPAN >= body.end {
                continue;
            }
            let bit = 1u16 << (key & 15);
            if (ignoring_bands & bit) != 0 {
                continue;
            }
            total += 1;
            if from.unique.get(&key) != Some(&y_raw) {
                continue;
            }
            same += 1;
            if y < mid {
                upper |= bit;
            } else {
                lower |= bit;
            }
        }
        let common = upper & lower;
        let threshold = if reflow { 6 } else { 9 };
        same >= 64
            && same * 10 >= total * threshold
            && (common & 0x00ff).count_ones() >= 3
            && (common & 0xff00).count_ones() >= 3
    }

    /// Adjacent-row ink hash at row `y` across active lanes (`0` if fewer than 2 lanes have edges).
    pub fn ink_key(&self, y: usize, ignoring_bands: u16) -> u64 {
        if y + 1 >= self.height {
            return 0;
        }
        let mut key: u64 = 0;
        let mut ink = 0usize;
        for lane in 0..Self::LANES {
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let i = lane * self.height + y;
            let a = self.samples[i];
            let b = self.samples[i + 1];
            if a.edges != 0 || b.edges != 0 {
                ink += 1;
            }
            key = Self::hash4(key, a.rgb, b.rgb, lane as u64);
        }
        if ink >= 2 { key } else { 0 }
    }

    /// Collect all non-zero adjacent-row ink keys within `rows` (excluding the last row).
    pub fn ink_keys(&self, rows: Range<usize>, ignoring_bands: u16) -> HashSet<u64> {
        let mut result = HashSet::new();
        if rows.len() <= 1 {
            return result;
        }
        for y in rows.start..(rows.end - 1) {
            let key = self.ink_key(y, ignoring_bands);
            if key != 0 {
                result.insert(key);
            }
        }
        result
    }

    /// Returns `true` as soon as at least 2 distinct ink keys appear in both sets.
    pub fn shares_ink(keys: &HashSet<u64>, other: &HashSet<u64>) -> bool {
        let mut found = false;
        for key in keys {
            if other.contains(key) {
                if found {
                    return true;
                }
                found = true;
            }
        }
        false
    }

    /// Conservative check whether two segments might still share body content and therefore
    /// must not be emitted as separate disconnected segments.
    pub fn may_overlap(&self, other: &Self, rows: Range<usize>, ignoring_bands: u16) -> bool {
        let mut fixed = LandmarkVotes::default();
        for (&key, &y_raw) in &self.unique {
            if y_raw < 0 {
                continue;
            }
            let y = y_raw as usize;
            if y < rows.start || y + Self::SPAN >= rows.end {
                continue;
            }
            let lane = (key & 15) as usize;
            if !(2..14).contains(&lane)
                || (ignoring_bands & (1u16 << lane)) != 0
                || other.unique.get(&key) != Some(&y_raw)
            {
                continue;
            }
            fixed.add(y, lane, false);
            if fixed.count >= 32 && fixed.span() >= (rows.len() / 2) as i32 {
                return true;
            }
        }
        let a = self.ink_keys(rows.clone(), ignoring_bands);
        let b = other.ink_keys(rows, ignoring_bands);
        a.len().min(b.len()) < 12 || Self::shares_ink(&a, &b)
    }

    /// Join two verified segments (including narrow outer-edge overlaps lacking central votes).
    pub fn joint_with(
        &self,
        from: &Self,
        above: bool,
        rows: Range<usize>,
        ignoring_bands: u16,
        opts: &JointOptions<'_>,
    ) -> LandmarkLocation {
        let location = opts
            .paired_step
            .map(LandmarkLocation::Found)
            .unwrap_or_else(|| self.displacement(from, rows.clone(), ignoring_bands));
        if let LandmarkLocation::Found(dy) = location
            && (dy == 0 || self.coherent_motion(from, dy, rows.clone(), ignoring_bands))
        {
            if !opts.exact
                || self.matches_colors(from, dy, rows, ignoring_bands)
                || opts.fixed_corner.is_some_and(|f| f(dy))
            {
                return location;
            } else {
                return LandmarkLocation::Ambiguous;
            }
        }
        if location == LandmarkLocation::Ambiguous {
            return LandmarkLocation::Missing;
        }
        let depth = rows.len() / if opts.paired_step.is_none() { 4 } else { 3 };
        let edge = if above {
            (rows.end - depth)..rows.end
        } else {
            rows.start..(rows.start + depth)
        };
        let mut candidates = vec![LandmarkVotes::default(); depth + 1];

        for (&key, &y_raw) in &self.unique {
            if (key & 16) != 0 || y_raw < 0 {
                continue;
            }
            let y = y_raw as usize;
            if !edge.contains(&y) {
                continue;
            }
            let lane = (key & 15) as usize;
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let Some(&prior_raw) = from.unique.get(&key) else {
                continue;
            };
            if prior_raw < 0 {
                continue;
            }
            let prior = prior_raw as usize;
            let shift = if above {
                y as isize - prior as isize
            } else {
                prior as isize - y as isize
            };
            if prior < rows.start
                || y.max(prior) + Self::SPAN >= rows.end
                || shift < (rows.len() - depth) as isize
                || self.samples[lane * self.height + y].edges == 0
            {
                continue;
            }
            let overlap = rows.len().saturating_sub(prior.abs_diff(y));
            if overlap < candidates.len() {
                candidates[overlap].add(y, lane, false);
            }
        }

        let mut matched: Option<i32> = None;
        for (overlap, votes) in candidates.iter().enumerate() {
            if votes.count < 12
                || votes.span() < Self::SPAN as i32
                || votes.lanes.count_ones() < 3
            {
                continue;
            }
            let dy = if above {
                overlap as i32 - rows.len() as i32
            } else {
                rows.len() as i32 - overlap as i32
            };
            if !self.matches_colors(from, dy, rows.clone(), ignoring_bands)
                && !opts.fixed_corner.is_some_and(|f| f(dy))
            {
                let c = self.coverage(dy, from, rows.clone(), ignoring_bands, false);
                if c.agree >= 32.max(c.contrary * 2) {
                    return LandmarkLocation::Ambiguous;
                }
                continue;
            }
            if let LandmarkLocation::Found(other) = location
                && other != dy
            {
                return LandmarkLocation::Ambiguous;
            }
            if matched.is_some() {
                return LandmarkLocation::Ambiguous;
            }
            matched = Some(dy);
        }
        matched
            .map(LandmarkLocation::Found)
            .unwrap_or(LandmarkLocation::Missing)
    }

    /// Exact RGB hash match across every active lane and overlapping row.
    pub fn matches_colors(
        &self,
        from: &Self,
        dy: i32,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> bool {
        let overlap = ScrollOverlapVerifier::overlapping_rows(rows, dy);
        for lane in 0..Self::LANES {
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let base = lane * self.height;
            for y in overlap.clone() {
                let old_idx = (base as isize + y as isize + dy as isize) as usize;
                if self.samples[base + y].rgb != from.samples[old_idx].rgb {
                    return false;
                }
            }
        }
        true
    }

    /// Approximate memory footprint in bytes (for history cache budgeting).
    pub fn storage_bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<LandmarkSample>() + self.unique.capacity() * 24
    }
}

#[inline]
fn clamp_range(r: Range<usize>, bounds: &Range<usize>) -> Range<usize> {
    let start = r.start.clamp(bounds.start, bounds.end);
    let end = r.end.clamp(start, bounds.end);
    start..end
}
