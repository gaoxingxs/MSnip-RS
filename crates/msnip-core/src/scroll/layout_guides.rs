//! Unequal-spacing horizontal layout-guide displacement verification for animated pages.
//!
//! Ported from `ScrollLayoutGuides.swift`.

use std::ops::Range;

use super::frame_digest::{ScrollFrameDigest, rgb_distance, sample_pixel};
use super::landmarks::{LandmarkLocation, ScrollLandmarks};
use super::overlap_verifier::ScrollOverlapVerifier;
use super::static_mask::ScrollStaticMask;
use super::view_tracker::TrackedFrame;

/// Verifies page displacement using at least 3 unequally spaced horizontal divider lines
/// corroborated by multiple horizontal quarters of text landmarks and row-signature search.
pub struct ScrollLayoutGuides;

#[derive(Debug, Clone, Copy)]
struct Rule {
    y: usize,
    edge: u32,
}

impl ScrollLayoutGuides {
    const PROBES: usize = 32;
    const QUORUM: u32 = 23;

    fn rules(frame: &ScrollFrameDigest, rows: Range<usize>, xs: &[usize]) -> Vec<Rule> {
        if rows.len() < 2 {
            return Vec::new();
        }
        let mut result = Vec::new();
        let mut last: Vec<(i32, i32, i32)> = xs
            .iter()
            .map(|&x| sample_pixel(&frame.image, x, rows.start))
            .collect();
        for y in (rows.start + 1)..rows.end {
            let mut edge: u32 = 0;
            for (i, &x) in xs.iter().enumerate() {
                let color = sample_pixel(&frame.image, x, y);
                if rgb_distance(color, last[i]) >= 18 {
                    edge |= 1u32 << i;
                }
                last[i] = color;
            }
            if edge.count_ones() >= Self::QUORUM {
                if result.len() >= 64 {
                    return Vec::new();
                }
                result.push(Rule { y, edge });
            }
        }
        result
    }

    fn same_edge(
        a: &ScrollFrameDigest,
        b: &ScrollFrameDigest,
        a_y: usize,
        b_y: usize,
        x: usize,
    ) -> bool {
        for offset in -1..=0isize {
            let ay = (a_y as isize + offset).max(0) as usize;
            let by = (b_y as isize + offset).max(0) as usize;
            if rgb_distance(sample_pixel(&a.image, x, ay), sample_pixel(&b.image, x, by)) > 6 {
                return false;
            }
        }
        true
    }

    /// Resolve displacement from `reference` to `frame` using 3+ unequally spaced horizontal
    /// dividers corroborated by quarter-band landmarks and row-signature search.
    pub fn displacement(
        reference: &TrackedFrame,
        frame: &ScrollFrameDigest,
        marks: &ScrollLandmarks,
        mask: &ScrollStaticMask,
        extending: bool,
    ) -> Option<i32> {
        let w = frame.width();
        let h = frame.height();
        let cols = mask.verification_columns(w);
        let margins = ScrollFrameDigest::detect_static_margins(&reference.digest.rows, &frame.rows, h);
        let low = mask.top.max(margins.sticky_top);
        let high = h.saturating_sub(mask.bottom.max(margins.sticky_bottom));
        if cols.len() < 64 || high <= low || high - low < 96 {
            return None;
        }
        let body = low..high;
        let xs = ScrollFrameDigest::sample_centers(cols.clone(), Self::PROBES);
        let before = Self::rules(&reference.digest, body.clone(), &xs);
        if before.len() < 3 {
            return None;
        }
        let after = Self::rules(frame, body.clone(), &xs);
        if after.len() < 3 {
            return None;
        }

        let zero_index = body.len() - 1;
        let mut votes = vec![0u64; 2 * zero_index + 1];
        for (index, b) in after.iter().enumerate() {
            for a in &before {
                if a.y.abs_diff(b.y) < 12 {
                    continue;
                }
                let mut matches = a.edge & b.edge;
                if matches.count_ones() < Self::QUORUM {
                    continue;
                }
                for (i, &x) in xs.iter().enumerate() {
                    if (matches & (1u32 << i)) == 0 {
                        continue;
                    }
                    if !Self::same_edge(&reference.digest, frame, a.y, b.y, x)
                        || Self::same_edge(&reference.digest, frame, b.y, b.y, x)
                    {
                        matches &= !(1u32 << i);
                        if matches.count_ones() < Self::QUORUM {
                            break;
                        }
                    }
                }
                if extending
                    && (0..4).any(|q| ((matches >> (8 * q)) & 0xff).count_ones() < 4)
                {
                    continue;
                }
                if matches.count_ones() >= Self::QUORUM {
                    let idx = (zero_index as isize + a.y as isize - b.y as isize) as usize;
                    votes[idx] |= 1u64 << index;
                }
            }
        }

        let mut candidate: Option<i32> = None;
        for (index, &bits) in votes.iter().enumerate() {
            if bits.count_ones() < 3 {
                continue;
            }
            let mut remaining = bits;
            let mut count = 0usize;
            let mut first = 0i32;
            let mut last = -(h as i32);
            let mut min_gap = h as i32;
            let mut max_gap = 0i32;
            while remaining != 0 {
                let y = after[remaining.trailing_zeros() as usize].y as i32;
                remaining &= remaining - 1;
                let gap = y - last;
                if gap < 12 {
                    continue;
                }
                if count == 0 {
                    first = y;
                } else {
                    min_gap = min_gap.min(gap);
                    max_gap = max_gap.max(gap);
                }
                count += 1;
                last = y;
            }
            if count < 3 {
                continue;
            }
            if candidate.is_some()
                || (last - first) < (body.len() / 8) as i32
                || (max_gap - min_gap) < 12
            {
                return None;
            }
            candidate = Some(index as i32 - zero_index as i32);
        }
        let dy = candidate?;

        let excluded = marks.excluded_bands(cols);
        let mut support = 0u8;
        let mut rivals = 0u8;
        for q in 0..4 {
            let ignore = !(0xFu16 << (4 * q)) | excluded;
            if let LandmarkLocation::Found(step) =
                marks.displacement(&reference.marks, body.clone(), ignore)
            {
                if step == dy {
                    support |= 1u8 << q;
                } else {
                    rivals |= 1u8 << q;
                }
            }
        }
        if support.count_ones() < 2 {
            return None;
        }
        if rivals != 0 {
            let outer_quarters = (1u8 << 0) | (1u8 << 3);
            if !extending
                || support.count_ones() != 3
                || (support & outer_quarters) != outer_quarters
            {
                return None;
            }
        }
        if let Some(row_step) =
            ScrollOverlapVerifier::distinct_row_displacement(&reference.digest, frame, mask, dy)
        {
            return (row_step == dy).then_some(dy);
        }
        if !extending || rivals != 0 {
            return None;
        }
        let middle = body.start + body.len() / 2;
        let mut both = 0usize;
        for q in 0..4 {
            if (support & (1u8 << q)) == 0 {
                continue;
            }
            let ignore = !(0xFu16 << (4 * q)) | excluded;
            let halves = [body.start..middle, middle..body.end];
            if halves
                .iter()
                .all(|part| marks.confirms(dy, &reference.marks, part.clone(), ignore))
            {
                both += 1;
            }
        }
        (both >= 2).then_some(dy)
    }
}
