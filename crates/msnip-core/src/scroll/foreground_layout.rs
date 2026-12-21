//! Foreground paragraph-block layout verification for fade-in scroll headings,
//! wide image border alignment, and horizontally sliding marquee/carousel strips.
//!
//! Ported from `ScrollForegroundLayout.swift`.

use std::collections::HashMap;
use std::ops::Range;

use super::frame_digest::{ScrollFrameDigest, sample_pixel};
use super::image::RgbaFrame;
use super::landmark_evidence::LandmarkVotes;
use super::landmarks::ScrollLandmarks;
use super::overlap_verifier::ScrollOverlapVerifier;
use super::static_mask::ScrollStaticMask;

/// Verified positive displacement from [`ScrollForegroundLayout::displacement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForegroundMatch {
    pub step: i32,
    pub support_row: Option<usize>,
}

/// Verifies separated foreground blocks over a uniform background when fade-in headings,
/// loading photos, or horizontally sliding strips interrupt whole-row verification.
pub struct ScrollForegroundLayout;

struct Profile {
    colors: Vec<u64>,
    ink: Vec<u64>,
    hidden: Vec<u64>,
    unique: HashMap<u64, i32>,
}

impl Profile {
    fn new(
        frame: &RgbaFrame,
        xs: &[usize],
        background: u64,
        body: Range<usize>,
        clear: u64,
        hidden: Vec<u64>,
    ) -> Self {
        let h = frame.height;
        let mut colors = vec![0u64; h];
        let mut ink = vec![0u64; h];
        for y in body.clone() {
            let mut signature: u64 = 0;
            let mut foreground: u64 = 0;
            for (index, &x) in xs.iter().enumerate() {
                let p = ScrollForegroundLayout::color(frame, x, y);
                let bit = 1u64 << index;
                if (clear & bit) != 0 && (hidden[y] & bit) == 0 {
                    signature = (signature ^ p).wrapping_mul(0x100000001b3);
                }
                if p != background && (hidden[y] & bit) == 0 {
                    foreground |= bit;
                }
            }
            colors[y] = signature;
            ink[y] = foreground;
        }

        let mut unique: HashMap<u64, i32> = HashMap::new();
        if body.len() > 6 {
            for y in body.start..(body.end - 6) {
                let a = colors[y];
                let b = colors[y + 1];
                let c = colors[y + 3];
                let d = colors[y + 6];
                if a == b && b == c && c == d {
                    continue;
                }
                let key = ((a.wrapping_mul(131) ^ b).wrapping_mul(131) ^ c).wrapping_mul(131) ^ d;
                unique
                    .entry(key)
                    .and_modify(|v| *v = -1)
                    .or_insert(y as i32);
            }
        }

        Self {
            colors,
            ink,
            hidden,
            unique,
        }
    }

    fn blocks(&self, range: Range<usize>, gap: usize) -> Vec<Range<usize>> {
        let mut blocks = Vec::new();
        let mut start: Option<usize> = None;
        let mut last = 0usize;
        for y in range {
            if self.ink[y] == 0 {
                continue;
            }
            if let Some(s) = start {
                if y - last > gap {
                    blocks.push(s..(last + 1));
                    start = Some(y);
                }
            } else {
                start = Some(y);
            }
            last = y;
        }
        if let Some(s) = start {
            blocks.push(s..(last + 1));
        }
        blocks
    }
}

impl ScrollForegroundLayout {
    #[inline]
    fn color(frame: &RgbaFrame, x: usize, y: usize) -> u64 {
        let (r, g, b) = sample_pixel(frame, x, y);
        ((r as u64) << 16) | ((g as u64) << 8) | (b as u64)
    }

    fn background(frame: &RgbaFrame, xs: &[usize], rows: Range<usize>) -> Option<u64> {
        let mut counts: HashMap<u64, usize> = HashMap::new();
        let ys = ScrollFrameDigest::sample_centers(rows, 64);
        let mut peak = 0usize;
        let mut best: Option<u64> = None;
        for &y in &ys {
            for &x in xs {
                let p = Self::color(frame, x, y);
                let n = {
                    let e = counts.entry(p).or_insert(0);
                    *e += 1;
                    *e
                };
                if n > peak {
                    peak = n;
                    best = Some(p);
                } else if n == peak {
                    best = None;
                }
            }
        }
        if peak * 4 >= ys.len() * xs.len() {
            best
        } else {
            None
        }
    }

    fn mask_fixed(
        a: &RgbaFrame,
        b: &RgbaFrame,
        xs: &[usize],
        body: Range<usize>,
        background: u64,
        hidden: &mut [u64],
    ) {
        let min_span = body.len() / 4;
        let min_ink = body.len() / 5;
        for (i, &x) in xs.iter().enumerate() {
            let mut start = body.start;
            let mut ink = 0usize;
            for y in body.start..=body.end {
                if y < body.end {
                    let p = Self::color(a, x, y);
                    if p == Self::color(b, x, y) {
                        if p != background {
                            ink += 1;
                        }
                        continue;
                    }
                }
                if y - start >= min_span && ink >= min_ink {
                    for slot in &mut hidden[start..y] {
                        *slot |= 1u64 << i;
                    }
                }
                start = y + 1;
                ink = 0;
            }
        }
    }

    fn shape_step(
        a: &Profile,
        before: &Range<usize>,
        b: &Profile,
        after: &Range<usize>,
        overlap: &Range<usize>,
        step: usize,
    ) -> Option<i32> {
        let starts_inside = after.start > overlap.start && before.start > overlap.start + step;
        let ends_inside = after.end < overlap.end && before.end < overlap.end + step;
        let start = before.start as i32 - after.start as i32;
        let end = before.end as i32 - after.end as i32;
        if !(starts_inside || ends_inside) || (starts_inside && ends_inside && (start - end).abs() > 1)
        {
            return None;
        }
        let shift = if starts_inside { start } else { end };
        let step_i = step as i32;
        if (shift - step_i).abs() > 16.min(step_i / 8) {
            return None;
        }
        let mut different = 0usize;
        let mut total = 0usize;
        let mut changes = 0usize;
        let mut last = 0u64;
        for y in after.clone() {
            let by = y as isize + shift as isize;
            if by < 0 || !before.contains(&(by as usize)) {
                continue;
            }
            let by_u = by as usize;
            let visible = !(a.hidden[by_u] | b.hidden[y]);
            let p = a.ink[by_u] & visible;
            let q = b.ink[y] & visible;
            different += (p ^ q).count_ones() as usize;
            total += (p | q).count_ones() as usize;
            if q != last {
                changes += 1;
            }
            last = q;
        }
        if changes >= 4 && total >= 16 && different * 32 <= total {
            Some(shift)
        } else {
            None
        }
    }

    fn slides(
        a: &RgbaFrame,
        b: &RgbaFrame,
        rows: Range<usize>,
        step: usize,
        columns: Range<usize>,
        clear: u64,
        bg: u64,
    ) -> bool {
        let ys = ScrollFrameDigest::sample_centers(rows.clone(), 64.min(rows.len()));
        let edges = |pixels: &RgbaFrame, offset: usize| -> HashMap<u64, i32> {
            let mut positions: HashMap<u64, i32> = HashMap::new();
            let mut last = 0u64;
            let col_len = columns.len();
            for x in columns.clone() {
                let lane = (x - columns.start) * 64 / col_len;
                if (clear & (1u64 << lane)) == 0 {
                    last = 0;
                    continue;
                }
                let mut bits = 0u64;
                for &y in &ys {
                    bits <<= 1;
                    if Self::color(pixels, x, y + offset) != bg {
                        bits |= 1;
                    }
                }
                let prev = last;
                last = bits;
                if bits == prev || bits.count_ones() < 4 {
                    continue;
                }
                let key = prev.wrapping_mul(131) ^ bits;
                positions
                    .entry(key)
                    .and_modify(|v| *v = -1)
                    .or_insert(x as i32);
            }
            positions
        };

        let old = edges(a, step);
        let new = edges(b, 0);
        let zero = columns.len();
        let mut votes = vec![0usize; 2 * zero];
        for (&key, &x) in &new {
            if x < 0 {
                continue;
            }
            if let Some(&u) = old.get(&key)
                && u >= 0
            {
                let idx = (zero as isize + (u - x) as isize) as usize;
                if idx < votes.len() {
                    votes[idx] += 1;
                }
            }
        }
        let unique_count = |m: &HashMap<u64, i32>| m.values().filter(|&&v| v >= 0).count();
        let unique = unique_count(&old).min(unique_count(&new));
        let needed = 12.max(unique / 10).max(votes[zero] * 2);
        for i in 0..votes.len().saturating_sub(1) {
            if votes[i] == 0
                || i.abs_diff(zero) > zero / 3
                || i == zero
                || i + 1 == zero
            {
                continue;
            }
            let hits = votes[i] + votes[i + 1];
            if hits >= needed
                && !votes
                    .iter()
                    .enumerate()
                    .any(|(j, &v)| j.abs_diff(i) > 1 && 2 * v >= hits)
            {
                return true;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn match_blocks<F>(
        a: &Profile,
        b: &Profile,
        earlier: &[Range<usize>],
        later: &[Range<usize>],
        overlap: Range<usize>,
        step: usize,
        matched_step: &[usize],
        clear: u64,
        votes: Option<&LandmarkVotes>,
        slides_fn: F,
    ) -> Option<ForegroundMatch>
    where
        F: Fn(Range<usize>) -> bool,
    {
        if !(2..=32).contains(&earlier.len()) || !(2..=32).contains(&later.len()) {
            return None;
        }
        let mut first_end = overlap.end;
        let mut last_start = overlap.start;
        let mut columns = 0u64;
        let mut upper = first_end;
        let mut lower = last_start;
        let mut drift = 0usize;
        let mut slower = false;
        let mut faster = false;
        let mut follows = earlier.len() == later.len();

        for (before, after) in earlier.iter().zip(later.iter()) {
            let off_lo = (before.start as isize - after.start as isize - step as isize).unsigned_abs();
            let off_hi = (before.end as isize - after.end as isize - step as isize).unsigned_abs();
            let offset = off_lo.max(off_hi);
            drift = drift.max(offset);
            if offset == 0 {
                let mut hits = 0usize;
                let mut ink = 0u64;
                if after.len() > 6 {
                    for y in after.start..(after.end - 6) {
                        if matched_step[y] == step {
                            hits += 1;
                            ink |= b.ink[y] & clear;
                        }
                    }
                }
                if hits >= 3 && after.clone().all(|y| a.colors[y + step] == b.colors[y]) {
                    first_end = first_end.min(after.end);
                    last_start = last_start.max(after.start);
                    for y in after.clone() {
                        columns |= b.ink[y] & clear;
                    }
                }
                if hits >= 6 && ink.count_ones() >= 4 {
                    upper = upper.min(after.end);
                    lower = lower.max(after.start);
                }
            } else if follows
                && let Some(shift) = Self::shape_step(a, before, b, after, &overlap, step)
            {
                slower = slower || shift < step as i32;
                faster = faster || shift > step as i32;
            } else {
                follows = false;
            }
        }

        if follows
            && slower
            && faster
            && columns.count_ones() >= 32
            && last_start >= first_end
            && last_start - first_end >= 12.max(overlap.len() / 16)
            && later.last().unwrap().end - later.first().unwrap().start > overlap.len() / 2
        {
            return Some(ForegroundMatch {
                step: step as i32,
                support_row: None,
            });
        }

        let spacing = 12.max(overlap.len() / 12);
        if let Some(votes) = votes {
            if let Some(block) = later.last()
                && block.len() * 3 >= overlap.len()
            {
                if drift == 0
                    && earlier.len() >= 3
                    && later.len() == earlier.len() + 1
                    && votes.lanes.count_ones() >= 10
                    && votes.count >= overlap.len() / 2
                    && upper + overlap.len() / 4 <= lower
                {
                    return Some(ForegroundMatch {
                        step: step as i32,
                        support_row: None,
                    });
                }
                if drift <= 2
                    && earlier.len() == later.len()
                    && first_end + spacing < last_start
                    && votes.count >= 128
                    && votes.lanes.count_ones() >= 6
                    && (block.start..(block.start + 7).min(block.end))
                        .any(|y| b.ink[y].count_ones() >= 32)
                {
                    return Some(ForegroundMatch {
                        step: step as i32,
                        support_row: Some(block.start),
                    });
                }
            }
            if let Some(row) = Self::shared_edge(a, b, later, step, &overlap, clear, votes) {
                return Some(ForegroundMatch {
                    step: step as i32,
                    support_row: Some(row),
                });
            }
            if votes.count > 0 {
                upper = upper.min(votes.low.max(0) as usize);
                lower = lower.max(votes.high.max(0) as usize);
            }
            for block in later {
                if block.end >= overlap.end
                    || !earlier.iter().any(|e| e.end == block.end + step)
                {
                    continue;
                }
                let y = block.end - 1;
                let old = a.ink[y + step];
                let new = b.ink[y];
                if (old & new & clear).count_ones() >= 4 && (old ^ new).count_ones() <= 1 {
                    upper = upper.min(y);
                    lower = lower.max(y);
                }
            }
        }

        for rows in later {
            if rows.len() < 12 {
                continue;
            }
            let far_from_upper = rows.start >= upper + spacing;
            let far_from_lower = lower >= rows.end + spacing;
            if !far_from_upper && !far_from_lower {
                continue;
            }
            let Some(before) = earlier.iter().find(|e| {
                (e.start as isize - rows.start as isize - step as isize).unsigned_abs() <= 10
                    && (e.end as isize - rows.end as isize - step as isize).unsigned_abs() <= 10
            }) else {
                continue;
            };
            let b_lo = before.start.saturating_sub(step);
            let b_hi = before.end.saturating_sub(step);
            let common_lo = rows.start.clamp(b_lo, b_hi);
            let common_hi = rows.end.clamp(common_lo, b_hi);
            let common = common_lo..common_hi;
            if common.len() >= 12
                && !common
                    .clone()
                    .any(|y| matched_step[y] != 0 && matched_step[y] != step)
                && slides_fn(common.clone())
            {
                return Some(ForegroundMatch {
                    step: step as i32,
                    support_row: Some(common.start + common.len() / 2),
                });
            }
        }
        None
    }

    fn shared_edge(
        a: &Profile,
        b: &Profile,
        blocks: &[Range<usize>],
        step: usize,
        overlap: &Range<usize>,
        clear: u64,
        votes: &LandmarkVotes,
    ) -> Option<usize> {
        if votes.count < 64 && votes.lanes.count_ones() < 6 {
            return None;
        }
        let spacing = 5i32.max((overlap.len() / 12) as i32);
        let min_block = 9.max(overlap.len() / 5);
        for block in blocks {
            if block.len() < min_block {
                continue;
            }
            if block.start > overlap.start
                && block.end < overlap.end
                && votes.low + ScrollLandmarks::SPAN as i32 >= block.start as i32
                && votes.high < block.end as i32
            {
                continue;
            }
            for &y in &[block.start, block.end - 1] {
                let d: isize = if y == block.start { -1 } else { 1 };
                let adj = y as isize + d;
                if adj < overlap.start as isize || (adj as usize) >= overlap.end {
                    continue;
                }
                let dist = (y as i32 - votes.low).max(votes.high - y as i32);
                if dist < spacing {
                    continue;
                }
                let mut border = 0u64;
                for i in 0..=4isize {
                    let row_i = y as isize - i * d;
                    let row_adj = row_i + d;
                    let old_i = row_i + step as isize;
                    let old_adj = old_i + d;
                    if row_i < 0
                        || row_adj < 0
                        || old_i < 0
                        || old_adj < 0
                        || (row_i as usize) >= b.ink.len()
                        || (row_adj as usize) >= b.ink.len()
                        || (old_i as usize) >= a.ink.len()
                        || (old_adj as usize) >= a.ink.len()
                    {
                        break;
                    }
                    let row = row_i as usize;
                    let old = old_i as usize;
                    border |= a.ink[old]
                        & b.ink[row]
                        & clear
                        & !(a.ink[old_adj as usize] | b.ink[row_adj as usize]);
                    if border.count_ones() >= 24 {
                        return Some(row);
                    }
                }
            }
        }
        None
    }

    fn content_top(
        earlier: &ScrollFrameDigest,
        later: &ScrollFrameDigest,
        step: usize,
        body: Range<usize>,
        xs: &[usize],
        clear: u64,
        mask: &ScrollStaticMask,
    ) -> usize {
        let end = ScrollOverlapVerifier::new(earlier, later, true).unfollowed_rows(
            step as i32,
            body.clone(),
            !mask.ignored_bands(),
            mask.ignored_bands() != 0,
            false,
        );
        if end <= body.start || end >= earlier.height() / 8 {
            return body.start;
        }
        let contrast = |frame: &RgbaFrame, x: usize, y: usize| -> i32 {
            let p = sample_pixel(frame, x, y);
            let q = sample_pixel(frame, x, y + 1);
            q.0 + 2 * q.1 + q.2 - p.0 - 2 * p.1 - p.2
        };
        let clear_bits = clear.count_ones() as usize;
        for y in body.start.max(end.saturating_sub(6))..end {
            let mut agrees = 0usize;
            for (i, &x) in xs.iter().enumerate() {
                if (clear & (1u64 << i)) == 0 {
                    continue;
                }
                let a = contrast(&earlier.image, x, y);
                let b = contrast(&later.image, x, y);
                if a.abs().min(b.abs()) >= 48
                    && a.signum() == b.signum()
                    && contrast(&earlier.image, x, y + step).abs() < 24
                {
                    agrees += 1;
                }
            }
            if agrees * 4 >= clear_bits * 3 {
                return end + 2;
            }
        }
        body.start
    }

    /// Resolve positive displacement between `earlier` and `later` using separated foreground
    /// paragraph/photo layout when fade-in headings or sliding strips break normal verification.
    pub fn displacement(
        earlier: &ScrollFrameDigest,
        later: &ScrollFrameDigest,
        mask: &ScrollStaticMask,
        from: &ScrollLandmarks,
        to: &ScrollLandmarks,
    ) -> Option<ForegroundMatch> {
        let w = earlier.width();
        let h = earlier.height();
        if later.width() != w || later.height() != h {
            return None;
        }
        let columns = mask.verification_columns(w);
        if columns.len() < 64 {
            return None;
        }
        let margins = ScrollFrameDigest::detect_static_margins(&earlier.rows, &later.rows, h);
        let low = mask.top.max(margins.sticky_top);
        let high = h.saturating_sub(mask.bottom.max(margins.sticky_bottom));
        if high <= low || high - low < 96 {
            return None;
        }
        let body = low..high;
        let coarse = ScrollFrameDigest::sample_centers(columns.clone(), 12);
        let bg = Self::background(&earlier.image, &coarse, body.clone())?;
        if Self::background(&later.image, &coarse, body.clone()) != Some(bg) {
            return None;
        }
        let xs = ScrollFrameDigest::sample_centers(columns.clone(), 64);
        let mut clear = u64::MAX;
        let mut hidden = vec![0u64; h];
        for rect in &mask.overlays {
            let mut bits = 0u64;
            for (i, &x) in xs.iter().enumerate() {
                if rect.x.contains(&x) {
                    bits |= 1u64 << i;
                }
            }
            clear &= !bits;
            let ry_lo = rect.y.start.clamp(body.start, body.end);
            let ry_hi = rect.y.end.clamp(ry_lo, body.end);
            for slot in &mut hidden[ry_lo..ry_hi] {
                *slot |= bits;
            }
        }
        if clear.count_ones() < 32 {
            return None;
        }
        Self::mask_fixed(
            &earlier.image,
            &later.image,
            &xs,
            body.clone(),
            bg,
            &mut hidden,
        );
        let a = Profile::new(&earlier.image, &xs, bg, body.clone(), clear, hidden.clone());
        let b = Profile::new(&later.image, &xs, bg, body.clone(), clear, hidden);

        let mut matched_step = vec![0usize; h];
        let mut counts = vec![0usize; body.len() / 3 + 1];
        let mut still = 0usize;
        for (&key, &y_raw) in &b.unique {
            if y_raw < low as i32 {
                continue;
            }
            let Some(&old_raw) = a.unique.get(&key) else {
                continue;
            };
            if old_raw < low as i32 {
                continue;
            }
            let y = y_raw as usize;
            let step = old_raw - y_raw;
            if step == 0 && y >= h / 8 && y < h - h / 8 && (b.ink[y] & clear) != 0 {
                still += 1;
                if still >= 6 {
                    return None;
                }
            }
            if step < 12 || (step as usize) >= counts.len() {
                continue;
            }
            let step_u = step as usize;
            matched_step[y] = step_u;
            counts[step_u] += 1;
        }

        let votes = to.foreground_votes(from, body.clone(), mask.ignored_bands());
        let mut min_step = votes.len();
        let mut candidates = 0usize;
        let mut found: Option<ForegroundMatch> = None;

        for (step, vote) in votes.iter().enumerate() {
            if vote.foreground() {
                min_step = min_step.min(step);
                if (step - min_step) * 3 > min_step {
                    return None;
                }
            } else if counts[step] < 6 {
                continue;
            }
            candidates += 1;
            if candidates > 8 {
                return None;
            }
            let top = Self::content_top(earlier, later, step, body.clone(), &xs, clear, mask);
            if top + step >= high {
                continue;
            }
            let overlap = top..(high - step);
            let gap = ((high - top) / 128).clamp(4, 12);
            let old_blocks = a.blocks((top + step)..high, gap);
            let new_blocks = b.blocks(overlap.clone(), gap);
            let candidate = Self::match_blocks(
                &a,
                &b,
                &old_blocks,
                &new_blocks,
                overlap,
                step,
                &matched_step,
                clear,
                vote.foreground().then_some(vote),
                |rows| Self::slides(&earlier.image, &later.image, rows, step, columns.clone(), clear, bg),
            );
            let Some(cand) = candidate else {
                continue;
            };
            if found.is_some() {
                return None;
            }
            found = Some(cand);
        }
        found
    }
}
