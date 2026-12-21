//! Shared pairwise landmark evidence: displacement voting, overlap coverage verification,
//! foreground color votes, distributed color verification, repaint confirmation, and
//! contradiction detection.
//!
//! Ported from `ScrollLandmarkEvidence.swift`.

use std::ops::Range;

use super::landmarks::ScrollLandmarks;
use super::overlap_verifier::ScrollOverlapVerifier;

/// Accumulated vote counts and vertical/horizontal spread for a single candidate displacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandmarkVotes {
    pub count: usize,
    pub center: usize,
    pub low: i32,
    pub high: i32,
    pub lanes: u16,
}

impl Default for LandmarkVotes {
    fn default() -> Self {
        Self {
            count: 0,
            center: 0,
            low: i32::MAX,
            high: i32::MIN,
            lanes: 0,
        }
    }
}

impl LandmarkVotes {
    #[inline]
    pub fn add(&mut self, y: usize, lane: usize, central: bool) {
        let yi = y as i32;
        self.count += 1;
        if central {
            self.center += 1;
        }
        self.low = self.low.min(yi);
        self.high = self.high.max(yi);
        self.lanes |= 1u16 << lane;
    }

    /// Vertical span `high - low` (returns `0` when empty).
    #[inline]
    pub fn span(&self) -> i32 {
        if self.count == 0 {
            0
        } else {
            self.high - self.low
        }
    }

    /// True if enough distinct landmarks agree across a meaningful vertical or horizontal spread.
    #[inline]
    pub fn distinctive(&self) -> bool {
        self.count >= 5
            && (self.span() >= 8 || (self.span() >= 3 && self.lanes.count_ones() >= 2))
    }

    /// A secondary motion inside the same viewport must span at least 4 lanes and `< 2/3` screen.
    #[inline]
    pub fn is_motion(&self, step: i32, height: usize) -> bool {
        self.count >= height / 2
            && step != 0
            && self.lanes.count_ones() >= 4
            && (step.unsigned_abs() as usize) * 3 < height * 2
    }

    /// Foreground color vote strength threshold.
    #[inline]
    pub fn foreground(&self) -> bool {
        self.count >= 20 && self.lanes.count_ones() >= 2 && self.span() >= 8
    }
}

/// Whole-overlap agreement/contradiction counts produced by [`ScrollLandmarks::coverage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandmarkCoverage {
    pub agree: usize,
    pub contrary: usize,
    pub center_agree: usize,
    pub center_contrary: usize,
    pub current_contrary: usize,
    pub prior_contrary: usize,
    pub first_center_match: i32,
    pub last_center_match: i32,
    pub supported_lanes: u16,
}

impl Default for LandmarkCoverage {
    fn default() -> Self {
        Self {
            agree: 0,
            contrary: 0,
            center_agree: 0,
            center_contrary: 0,
            current_contrary: 0,
            prior_contrary: 0,
            first_center_match: i32::MAX,
            last_center_match: 0,
            supported_lanes: 0,
        }
    }
}

impl LandmarkCoverage {
    /// Number of supported central lanes (`4..12`, bitmask `0x0ff0`).
    #[inline]
    pub fn center_lanes(&self) -> usize {
        (self.supported_lanes & 0x0ff0).count_ones() as usize
    }

    /// Vertical span of central matches (`0` when no central match occurred).
    #[inline]
    pub fn center_match_span(&self) -> i32 {
        if self.center_agree == 0 {
            0
        } else {
            self.last_center_match - self.first_center_match
        }
    }

    /// Conservative coherence gate used for segment joins and repaint recovery.
    #[inline]
    pub fn coherent(&self) -> bool {
        self.agree >= 32.max(self.contrary * 9) && self.center_lanes() >= 2
    }

    /// Verify that landmark votes are corroborated by overlap stroke coverage.
    pub fn verified(&self, votes: &LandmarkVotes, overlap: usize) -> bool {
        if votes.count < overlap
            && self.agree < 2 * self.contrary
            && self.center_lanes() < 2
            && self.supported_lanes.count_ones() < 3
        {
            return false;
        }
        if self.agree < 4
            || self.agree * 4 < self.contrary
            || (self.agree < self.contrary && votes.count * 4 < self.agree)
        {
            return false;
        }
        if self.center_agree + self.center_contrary >= 12 {
            return self.center_agree >= 4 && self.center_agree * 3 >= self.center_contrary * 2;
        }
        self.agree * 3 >= self.contrary * 2
    }
}

impl ScrollLandmarks {
    /// Verify ink strokes across the entire valid overlap between `self` and `reference` at `dy`.
    ///
    /// Stationary texture (sidebars, floating buttons) at either position is skipped; blank rows
    /// do not vote; ink-vs-blank or mismatched ink counts as contrary evidence.
    pub fn coverage(
        &self,
        dy: i32,
        from: &Self,
        body: Range<usize>,
        ignoring_bands: u16,
        full_color: bool,
    ) -> LandmarkCoverage {
        let mut result = LandmarkCoverage::default();
        let pairs_full = ScrollOverlapVerifier::overlapping_rows(body, dy);
        if pairs_full.len() <= 1 {
            return result;
        }
        let pairs = pairs_full.start..(pairs_full.end - 1);
        let h = self.height;

        for lane in 0..Self::LANES {
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let mid = (4..12).contains(&lane);
            let base = lane * h;
            let include_side = !mid && !full_color;
            let prior_agree = if include_side {
                result.agree
            } else {
                result.center_agree
            };
            let prior_contrary = if include_side {
                result.contrary
            } else {
                result.center_contrary
            };

            for y in pairs.clone() {
                let i = base + y;
                let j = (i as isize + dy as isize) as usize;
                let a = from.samples[j];
                let b = self.samples[i];
                let an = from.samples[j + 1];
                let bn = self.samples[i + 1];
                let varied_a = a.changes_shape(an);
                let varied_b = b.changes_shape(bn);
                if !varied_a && !varied_b {
                    continue;
                }
                if dy != 0 {
                    if varied_a && a.matches(self.samples[j]) && an.matches(self.samples[j + 1]) {
                        continue;
                    }
                    if varied_b && b.matches(from.samples[i]) && bn.matches(from.samples[i + 1]) {
                        continue;
                    }
                }
                let y_other = (y as isize + dy as isize) as usize;
                let interior = y.min(y_other) >= h / 8 && y.max(y_other) < h * 7 / 8;
                let central = mid && (full_color || interior);
                let same_colors = a.rgb == b.rgb && an.rgb == bn.rgb;
                let same_edges = !full_color && a.edges == b.edges && an.edges == bn.edges;
                if !same_colors && same_edges && a.edges == an.edges {
                    continue;
                }
                if same_colors || same_edges {
                    result.agree += 1;
                    if central {
                        result.center_agree += 1;
                        result.first_center_match = result.first_center_match.min(y as i32);
                        result.last_center_match = result.last_center_match.max(y as i32);
                    }
                } else {
                    result.contrary += 1;
                    if central {
                        result.center_contrary += 1;
                        if full_color {
                            let middle = (h / 8)..(h * 7 / 8);
                            if middle.contains(&y) {
                                result.current_contrary += 1;
                            }
                            if middle.contains(&y_other) {
                                result.prior_contrary += 1;
                            }
                        }
                    }
                }
            }

            let agree = if include_side {
                result.agree
            } else {
                result.center_agree
            } - prior_agree;
            let contrary = if include_side {
                result.contrary
            } else {
                result.center_contrary
            } - prior_contrary;
            let lane_ok = if full_color {
                contrary == 0
            } else {
                agree >= 2 * contrary
            };
            if agree >= Self::SPAN && lane_ok {
                result.supported_lanes |= 1u16 << lane;
            }
        }
        result
    }

    #[inline]
    pub fn same_row_pair(&self, i: usize, reference: &Self, j: usize) -> bool {
        self.samples[i].matches(reference.samples[j])
            && self.samples[i + 1].matches(reference.samples[j + 1])
    }

    /// Tally symmetric signed displacement votes over `-(rows.len() - 1)..=(rows.len() - 1)`.
    /// Index `zero_index + dy` (where `zero_index = rows.len() - 1`) holds votes for `dy`.
    pub fn displacement_votes(
        &self,
        from: &Self,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> Vec<LandmarkVotes> {
        if rows.is_empty() {
            return Vec::new();
        }
        let zero_index = rows.len() - 1;
        let mut votes = vec![LandmarkVotes::default(); 2 * zero_index + 1];
        let h = self.height;
        for (&key, &y_raw) in &self.unique {
            if y_raw < 0 {
                continue;
            }
            let y = y_raw as usize;
            if y < rows.start || y + Self::SPAN >= rows.end {
                continue;
            }
            let lane = (key & 15) as usize;
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let Some(&old_raw) = from.unique.get(&key) else {
                continue;
            };
            if old_raw < 0 {
                continue;
            }
            let old = old_raw as usize;
            if old < rows.start || old + Self::SPAN >= rows.end {
                continue;
            }
            let mid = (4..12).contains(&lane)
                && old.min(y) >= h / 8
                && old.max(y) < h * 7 / 8;
            let idx = (zero_index as isize + old as isize - y as isize) as usize;
            votes[idx].add(y, lane, mid);
        }
        votes
    }

    /// Visit unique RGB landmarks whose skipped rows (`+2`, `+4`, `+5`) also match in exact RGB.
    pub(crate) fn color_matches<F>(
        &self,
        from: &Self,
        rows: Range<usize>,
        ignoring_bands: u16,
        step: Option<i32>,
        mut visit: F,
    ) where
        F: FnMut(u64, usize, usize),
    {
        for (&key, &y_raw) in &self.unique {
            if (key & 16) != 0 || y_raw < 0 {
                continue;
            }
            let y = y_raw as usize;
            if y < rows.start || y + Self::SPAN >= rows.end {
                continue;
            }
            let lane = (key & 15) as usize;
            if (ignoring_bands & (1u16 << lane)) != 0 {
                continue;
            }
            let Some(&old_raw) = from.unique.get(&key) else {
                continue;
            };
            if old_raw < 0 {
                continue;
            }
            let old = old_raw as usize;
            if old < rows.start || old + Self::SPAN >= rows.end {
                continue;
            }
            if let Some(target_step) = step
                && (old as i32 - y as i32) != target_step
            {
                continue;
            }
            let i = lane * self.height + y;
            let j = lane * self.height + old;
            if self.samples[i + 2].rgb == from.samples[j + 2].rgb
                && self.samples[i + 4].rgb == from.samples[j + 4].rgb
                && self.samples[i + 5].rgb == from.samples[j + 5].rgb
            {
                visit(key, y, old);
            }
        }
    }

    /// Propose positive displacements (`12..=rows.len()/3`) using only unique moving RGB landmarks.
    pub fn foreground_votes(
        &self,
        from: &Self,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> Vec<LandmarkVotes> {
        let mut result = vec![LandmarkVotes::default(); rows.len() / 3 + 1];
        let limit = result.len() as i32;
        self.color_matches(from, rows, ignoring_bands, None, |key, y, old| {
            let lane = (key & 15) as usize;
            let i = lane * self.height + y;
            let step = old as i32 - y as i32;
            if step >= 12
                && step < limit
                && self.samples[i].rgb != self.samples[i + 1].rgb
                && !self.same_row_pair(i, from, i)
            {
                result[step as usize].add(y, lane, false);
            }
        });
        result
    }

    /// Corroborate body displacement around a central animation using unique full-color
    /// landmarks (including rows `+2, +4, +5`) distributed across rows and horizontal quarters.
    pub fn distributed_color(
        &self,
        dy: i32,
        votes: &LandmarkVotes,
        from: &Self,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> bool {
        let overlap = rows.len() as i32 - dy.abs();
        if overlap <= 0 {
            return false;
        }
        let required = 6usize.max((!ignoring_bands).count_ones() as usize / 2);
        if votes.count < 8 * required
            || (votes.lanes.count_ones() as usize) < required
            || votes.span() < overlap / 2
        {
            return false;
        }
        let mut lanes = [LandmarkVotes::default(); Self::LANES];
        let mut matched = LandmarkVotes::default();
        let mut quarters = [LandmarkVotes::default(); 4];
        self.color_matches(from, rows, ignoring_bands, Some(dy), |key, y, _| {
            let lane = (key & 15) as usize;
            lanes[lane].add(y, lane, false);
            quarters[lane / 4].add(y, lane, false);
            matched.add(y, lane, false);
        });
        if (matched.count as i32) < overlap || matched.span() < overlap / 2 {
            return false;
        }
        let mut support: u16 = 0;
        for (lane, v) in lanes.iter().enumerate() {
            if v.count >= 8 && v.span() >= overlap / 8 {
                support |= 1u16 << lane;
            }
        }
        let full_window = (support.count_ones() as usize) >= required
            && (support & 0x0ff0).count_ones() >= 4;
        let cropped_quarters = votes.center > 0
            && quarters.iter().all(|q| {
                q.count >= 8 && q.lanes.count_ones() >= 2 && q.span() >= 4 * Self::SPAN as i32
            });
        full_window || cropped_quarters
    }

    /// Confirm relocking from a paused/repainted buffer frame: shared unique RGB strokes must
    /// stay in place across `from -> still` and then shift by `dy` into `self`.
    pub fn confirms_repaint<F>(
        &self,
        from: &Self,
        via_still: &Self,
        dy: i32,
        rows: Range<usize>,
        ignoring_bands: u16,
        same_bounds: F,
    ) -> bool
    where
        F: FnOnce() -> bool,
    {
        let overlap = ScrollOverlapVerifier::overlapping_rows(rows.clone(), dy);
        if overlap.is_empty() {
            return false;
        }
        let mut upper = LandmarkVotes::default();
        let mut lower = LandmarkVotes::default();
        let mut all = LandmarkVotes::default();
        let upper_cut = overlap.start + overlap.len() / 3;
        let lower_cut = overlap.end - overlap.len() / 3;

        self.color_matches(from, rows.clone(), ignoring_bands, Some(dy), |key, y, old| {
            let lane = (key & 15) as usize;
            let i = lane * self.height + y;
            if via_still.unique.get(&key) == Some(&(old as i32))
                && self.samples[i].rgb != self.samples[i + 1].rgb
                && !self.same_row_pair(i, from, i)
            {
                all.add(y, lane, false);
                if y < upper_cut {
                    upper.add(y, lane, false);
                }
                if y >= lower_cut {
                    lower.add(y, lane, false);
                }
            }
        });

        if all.count >= overlap.len() / 2
            && all.lanes.count_ones() >= 12
            && all.span() * 3 >= overlap.len() as i32
        {
            return true;
        }
        if all.lanes.count_ones() >= 4 && dy.abs() >= 12 && same_bounds() {
            return true;
        }
        let lanes = upper.lanes | lower.lanes;
        upper.distinctive()
            && lower.distinctive()
            && upper.count.min(lower.count) >= 24
            && upper.lanes.count_ones().min(lower.lanes.count_ones()) >= 2
            && (lanes & 0x00ff).count_ones() >= 2
            && (lanes & 0xff00).count_ones() >= 2
            && ((lanes.count_ones() >= 12 && (upper.lanes & lower.lanes).count_ones() >= 6)
                || self.coherent_motion(via_still, dy, rows, ignoring_bands))
    }

    /// Conservative coherence check: most body strokes across the overlap follow `dy`.
    #[inline]
    pub fn coherent_motion(
        &self,
        from: &Self,
        dy: i32,
        rows: Range<usize>,
        ignoring_bands: u16,
    ) -> bool {
        self.coverage(dy, from, rows, ignoring_bands, false)
            .coherent()
    }

    /// Returns `true` when at least half the viewport overlaps and overwhelming whole-body
    /// and central contrary strokes refute `dy`.
    pub fn contradicts(
        &self,
        reference: &Self,
        dy: i32,
        body: Range<usize>,
        ignoring_bands: u16,
    ) -> bool {
        if (dy.unsigned_abs() as usize) > body.len() / 2 {
            return false;
        }
        let c = self.coverage(dy, reference, body, ignoring_bands, false);
        c.contrary >= 64.max(c.agree * 5) && c.center_contrary >= 32.max(c.center_agree * 5)
    }
}
