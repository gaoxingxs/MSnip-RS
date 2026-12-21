//! Stationary/fixed UI duplicate detector and sticky-at-pin copy verifier.
//!
//! Direct Rust port of `scripts/longshot-replay/ReplayFixed.swift`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::geometry::{ClosedIntRange, clamp_range};
use crate::input::Raster;
use crate::pixels::format_runs;

/// Summary produced by `ReplayFixedCopies::finish`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayFixedCopiesResult {
    /// Number of output rows where at least 2 horizontal bands repeat a fixed viewport element.
    pub rows: usize,
    pub runs: String,
}

#[derive(Debug, Clone)]
struct HeldFrame {
    frame: Raster,
    offset: i64,
    region: Range<usize>,
    fixed: Vec<u32>,
}

type PinKey = (usize, Vec<u8>);
type PinEntry = (usize, ClosedIntRange);

/// Detects fixed elements (sticky headers/sidebars, floating buttons) duplicated into the stitched output
/// by observing only raw frames and the final output raster.
#[derive(Debug, Clone)]
pub struct ReplayFixedCopies {
    output: Raster,
    page_top: i64,
    held: Option<HeldFrame>,
    /// Keyed by `(viewport_y, band, tile_bytes)` -> output rows matching byte-for-byte.
    copies: HashMap<(usize, usize, Vec<u8>), Vec<usize>>,
    /// Keyed by `(band, tile_bytes)` -> `(viewport_y, offset_range_where_it_pinned)`.
    pins: HashMap<PinKey, Vec<PinEntry>>,
    pinned_tiles: HashSet<(usize, usize, Vec<u8>)>,
    prior: Option<i64>,
    region: Range<usize>,
}

impl ReplayFixedCopies {
    pub const BANDS: usize = 24;

    pub fn new(output: Raster, page_top: i64) -> Self {
        Self {
            output,
            page_top,
            held: None,
            copies: HashMap::new(),
            pins: HashMap::new(),
            pinned_tiles: HashSet::new(),
            prior: None,
            region: 0..0,
        }
    }

    #[inline]
    fn span(b: usize, width: usize) -> Range<usize> {
        (b * width / Self::BANDS * 4)..((b + 1) * width / Self::BANDS * 4)
    }

    pub fn observe(&mut self, frame: &Raster, offset: i64, region: Range<usize>) {
        assert_eq!(self.output.w, frame.w);
        self.region = region.clone();
        let mut fixed = vec![0u32; frame.h];
        if let Some(mut h) = self.held.take() {
            let shift = offset - h.offset;
            if shift.abs() >= 4 {
                Self::mark(
                    &h.frame,
                    frame,
                    shift,
                    region.clone(),
                    &mut h.fixed,
                    &mut fixed,
                );
                let since = self.prior.unwrap_or(h.offset);
                let offsets = ClosedIntRange::new(since.min(h.offset), since.max(h.offset));
                self.note_pins(frame, &fixed, offsets);
            }
            self.record(&h.frame, h.offset, h.region, &h.fixed);
            if offset != h.offset {
                self.prior = Some(h.offset);
            }
        }
        self.held = Some(HeldFrame {
            frame: frame.clone(),
            offset,
            region,
            fixed,
        });
    }

    fn note_pins(&mut self, frame: &Raster, fixed: &[u32], offsets: ClosedIntRange) {
        let pitch = frame.w * 4;
        for (y, &mask) in fixed.iter().enumerate() {
            if mask == 0 {
                continue;
            }
            for band in 0..Self::BANDS {
                if mask & (1u32 << band) == 0 {
                    continue;
                }
                let x = Self::span(band, frame.w);
                let tile = frame.px[y * pitch + x.start..y * pitch + x.end].to_vec();
                if self.pinned_tiles.insert((y, band, tile.clone())) {
                    self.pins
                        .entry((band, tile))
                        .or_default()
                        .push((y, offsets));
                }
            }
        }
    }

    /// Returns true if row `r`, horizontal band `band` in `output` matches a sticky-pinned
    /// viewport tile placed at the exact page position where it became pinned (within ±4px).
    pub fn pinned(&self, r: usize, band: usize) -> bool {
        let x = Self::span(band, self.output.w);
        let pitch = self.output.w * 4;
        let tile = &self.output.px[r * pitch + x.start..r * pitch + x.end];
        let Some(entries) = self.pins.get(&(band, tile.to_vec())) else {
            return false;
        };
        entries.iter().any(|&(row, offsets)| {
            let pos = r as i64 - row as i64 + self.region.start as i64 + self.page_top;
            pos >= offsets.lower_bound - 4 && pos <= offsets.upper_bound + 4
        })
    }

    /// Marks viewport `(y, band)` tiles that stay byte-identical and inked across a shift >= 4px,
    /// excluding periodic body patterns and vertical rules.
    pub fn mark(
        a: &Raster,
        b: &Raster,
        shift: i64,
        rows: Range<usize>,
        earlier: &mut [u32],
        later: &mut [u32],
    ) {
        let pitch = a.w * 4;
        let h = a.h.min(b.h);
        let clamped = clamp_range(rows, 0..h);
        for y in clamped {
            for band in 0..Self::BANDS {
                let x = Self::span(band, a.w);
                let here = &b.px[y * pitch + x.start..y * pitch + x.end];
                let prev = &a.px[y * pitch + x.start..y * pitch + x.end];
                if prev != here || !Self::inked(here) {
                    continue;
                }
                let ahead = y as i64 - shift;
                let behind = y as i64 + shift;
                let in_b = ahead >= 0 && (ahead as usize) < b.h;
                let in_a = behind >= 0 && (behind as usize) < a.h;
                if !(in_b || in_a) {
                    continue;
                }
                if in_b {
                    let ay = ahead as usize;
                    if &b.px[ay * pitch + x.start..ay * pitch + x.end] == here {
                        continue;
                    }
                }
                if in_a {
                    let by = behind as usize;
                    if &a.px[by * pitch + x.start..by * pitch + x.end] == here {
                        continue;
                    }
                }
                let lo = y.saturating_sub(96);
                let hi = (y + 97).min(b.h);
                let repeated_nearby = (lo..hi).any(|ny| {
                    ny != y && &b.px[ny * pitch + x.start..ny * pitch + x.end] == here
                });
                if repeated_nearby {
                    continue;
                }
                earlier[y] |= 1u32 << band;
                later[y] |= 1u32 << band;
            }
        }
    }

    /// Returns true if the horizontal span has enough luminance contrast (>= 72 across RGB sum)
    /// to represent text/icons rather than flat background.
    fn inked(slice: &[u8]) -> bool {
        let mut lo = i32::MAX;
        let mut hi = 0i32;
        for px in slice.as_chunks::<4>().0 {
            let v = px[0] as i32 + px[1] as i32 + px[2] as i32;
            lo = lo.min(v);
            hi = hi.max(v);
            if hi - lo >= 72 {
                return true;
            }
        }
        false
    }

    fn record(&mut self, frame: &Raster, offset: i64, region: Range<usize>, fixed: &[u32]) {
        let pitch = self.output.w * 4;
        let delta = offset - region.start as i64 - self.page_top;
        let clamped = clamp_range(region, 0..frame.h);
        for y in clamped {
            let mask = fixed[y];
            if mask == 0 {
                continue;
            }
            let r_i = y as i64 + delta;
            if r_i < 0 || r_i as usize >= self.output.h {
                continue;
            }
            let r = r_i as usize;
            for band in 0..Self::BANDS {
                if mask & (1u32 << band) == 0 {
                    continue;
                }
                let x = Self::span(band, self.output.w);
                let tile = &frame.px[y * pitch + x.start..y * pitch + x.end];
                let out_tile = &self.output.px[r * pitch + x.start..r * pitch + x.end];
                if tile != out_tile {
                    continue;
                }
                self.copies
                    .entry((y, band, tile.to_vec()))
                    .or_default()
                    .push(r);
            }
        }
    }

    pub fn finish(&mut self) -> ReplayFixedCopiesResult {
        if let Some(h) = self.held.take() {
            self.record(&h.frame, h.offset, h.region, &h.fixed);
        }
        let mut repeated = vec![0usize; self.output.h];
        for rows in self.copies.values() {
            let sorted: BTreeSet<usize> = rows.iter().copied().collect();
            let mut last: Option<usize> = None;
            let mut first = true;
            for r in sorted {
                if let Some(l) = last
                    && r - l > 2
                {
                    first = false;
                }
                if !first {
                    repeated[r] += 1;
                }
                last = Some(r);
            }
        }
        let dup: Vec<usize> = repeated
            .iter()
            .enumerate()
            .filter_map(|(r, &cnt)| if cnt >= 2 { Some(r) } else { None })
            .collect();
        ReplayFixedCopiesResult {
            rows: dup.len(),
            runs: format_runs(&dup),
        }
    }
}
