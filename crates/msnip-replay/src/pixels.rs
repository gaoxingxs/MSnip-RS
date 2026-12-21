//! Pixel-level row witness auditor, sidebar fill classifier, golden comparator, and source agreement.
//!
//! Direct Rust port of `scripts/longshot-replay/ReplayPixels.swift`.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::input::Raster;

/// Formats sorted row indices into up to 6 compact `"start+len"` runs (with `"…"` if truncated).
pub fn format_runs(rows: &[usize]) -> String {
    let mut result = Vec::new();
    let mut i = 0;
    while i < rows.len() && result.len() < 6 {
        let start = i;
        i += 1;
        while i < rows.len() && rows[i] == rows[i - 1] + 1 {
            i += 1;
        }
        result.push(format!("{}+{}", rows[start], i - start));
    }
    if i < rows.len() {
        result.push("…".to_string());
    }
    result.join(" ")
}

/// Summary produced by `ReplayPixels::result` / `result_with_pinned`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayPixelsResult {
    pub rows: usize,
    pub unanimous: usize,
    pub coherent: usize,
    pub mosaic: usize,
    pub narrow: usize,
    pub bad: usize,
    pub fill: usize,
    pub pinned: usize,
    pub no_source: usize,
    pub differing_exposure: usize,
    pub bad_runs: String,
    pub fill_runs: String,
    pub pinned_runs: String,
    pub narrow_runs: String,
    pub mosaic_runs: String,
    pub strict_row_check: String,
}

/// Byte-exact row witness auditor against raw frames at CDP/ground-truth offsets.
///
/// Splits each row into 24 horizontal bands; a row is counted as `bad` only if more than
/// 6 bands (> 1/4 width) have no matching raw-frame exposure and cannot be accounted for by
/// edge-anchored sidebar background fill or sticky-at-pin copies.
#[derive(Debug, Clone)]
pub struct ReplayPixels {
    output: Raster,
    page_top: i64,
    masks: Vec<u32>,
    coherent: Vec<bool>,
    observed: Vec<bool>,
    differs: Vec<bool>,
}

impl ReplayPixels {
    pub const BANDS: usize = 24;
    const ALL_BANDS: u32 = (1u32 << Self::BANDS) - 1;

    pub fn new(output: Raster, page_top: i64) -> Self {
        let h = output.h;
        Self {
            output,
            page_top,
            masks: vec![0; h],
            coherent: vec![false; h],
            observed: vec![false; h],
            differs: vec![false; h],
        }
    }

    pub fn observe(
        &mut self,
        frame: &Raster,
        offset: i64,
        region: Range<usize>,
        moving_feed: Range<usize>,
    ) {
        assert_eq!(self.output.w, frame.w);
        let pitch = self.output.w * 4;
        let delta = offset - region.start as i64 - self.page_top;
        let lo = (region.start as i64).max(-delta);
        let hi = (region.end as i64).min(self.output.h as i64 - delta);
        if lo >= hi {
            return;
        }
        for y_i in lo..hi {
            let y = y_i as usize;
            let r = (y_i + delta) as usize;
            let in_feed = moving_feed.contains(&y);
            if self.coherent[r] && self.differs[r] {
                continue;
            }
            let src = &frame.px[y * pitch..(y + 1) * pitch];
            let dst = &self.output.px[r * pitch..(r + 1) * pitch];
            if in_feed {
                self.observed[r] = true;
            }
            if src == dst {
                if in_feed {
                    self.coherent[r] = true;
                    self.masks[r] = Self::ALL_BANDS;
                }
            } else {
                self.differs[r] = true;
                if !in_feed || self.masks[r] == Self::ALL_BANDS {
                    continue;
                }
                for b in 0..Self::BANDS {
                    let bit = 1u32 << b;
                    if self.masks[r] & bit != 0 {
                        continue;
                    }
                    let x0 = b * self.output.w / Self::BANDS * 4;
                    let x1 = (b + 1) * self.output.w / Self::BANDS * 4;
                    if src[x0..x1] == dst[x0..x1] {
                        self.masks[r] |= bit;
                    }
                }
            }
        }
    }

    /// Identifies edge-contiguous flat-filled (4+ identical rows) or pinned bands totaling <= half width.
    fn fill_bands(&self, r: usize, matched: u32, missing: u32, pinned: u32) -> u32 {
        let mut flat = pinned;
        let pitch = self.output.w * 4;
        for b in 0..Self::BANDS {
            if missing & (1u32 << b) == 0 {
                continue;
            }
            let x0 = b * self.output.w / Self::BANDS * 4;
            let x1 = (b + 1) * self.output.w / Self::BANDS * 4;
            let row = &self.output.px[r * pitch + x0..r * pitch + x1];
            let same = |y: isize| -> bool {
                if y < 0 || y as usize >= self.output.h {
                    return false;
                }
                let yu = y as usize;
                &self.output.px[yu * pitch + x0..yu * pitch + x1] == row
            };
            let mut up = 0usize;
            let mut down = 0usize;
            while up < 3 && same(r as isize - up as isize - 1) {
                up += 1;
            }
            while down < 3 && up + down < 3 && same(r as isize + down as isize + 1) {
                down += 1;
            }
            if up + down >= 3 {
                flat |= 1u32 << b;
            }
        }
        let run = |order: &[usize]| -> u32 {
            let mut got = 0u32;
            let mut margin = 0usize;
            for &b in order {
                let bit = 1u32 << b;
                if flat & bit != 0 {
                    got |= bit;
                } else if got == 0 && matched & bit != 0 && margin < 2 {
                    margin += 1;
                } else {
                    break;
                }
            }
            got
        };
        let fwd: [usize; Self::BANDS] = std::array::from_fn(|i| i);
        let rev: [usize; Self::BANDS] = std::array::from_fn(|i| Self::BANDS - 1 - i);
        let side = run(&fwd) | run(&rev);
        if side.count_ones() as usize <= Self::BANDS / 2 {
            side
        } else {
            0
        }
    }

    pub fn result(&self) -> ReplayPixelsResult {
        self.result_with_pinned(|_, _| false)
    }

    pub fn result_with_pinned<F>(&self, pinned: F) -> ReplayPixelsResult
    where
        F: Fn(usize, usize) -> bool,
    {
        let mut bad = Vec::new();
        let mut fill = Vec::new();
        let mut held = Vec::new();
        let mut narrow = Vec::new();
        let mut mosaic = Vec::new();
        let mut unanimous = 0usize;

        for r in 0..self.masks.len() {
            if self.coherent[r] {
                if !self.differs[r] {
                    unanimous += 1;
                }
            } else {
                let missing = Self::BANDS - self.masks[r].count_ones() as usize;
                let unmatched = Self::ALL_BANDS & !self.masks[r];
                if missing > Self::BANDS / 4 {
                    let side = self.fill_bands(r, self.masks[r], unmatched, 0);
                    if side != 0 && missing - side.count_ones() as usize <= Self::BANDS / 4 {
                        fill.push(r);
                        continue;
                    }
                    let mut pins = 0u32;
                    for b in 0..Self::BANDS {
                        if unmatched & (1u32 << b) != 0 && pinned(r, b) {
                            pins |= 1u32 << b;
                        }
                    }
                    let both = if pins == 0 {
                        0
                    } else {
                        self.fill_bands(r, self.masks[r], unmatched, pins)
                    };
                    if both != 0 && missing - both.count_ones() as usize <= Self::BANDS / 4 {
                        held.push(r);
                    } else {
                        bad.push(r);
                    }
                } else if missing > 0 {
                    narrow.push(r);
                } else {
                    mosaic.push(r);
                }
            }
        }

        let coherent_rows =
            self.output.h - bad.len() - fill.len() - held.len() - narrow.len() - mosaic.len();
        let strict = if !bad.is_empty() {
            "bad-rows"
        } else if coherent_rows == self.output.h {
            "witnessed"
        } else {
            "unverified-composite"
        };

        ReplayPixelsResult {
            rows: self.output.h,
            unanimous,
            coherent: coherent_rows,
            mosaic: mosaic.len(),
            narrow: narrow.len(),
            bad: bad.len(),
            fill: fill.len(),
            pinned: held.len(),
            no_source: self.observed.iter().filter(|&&v| !v).count(),
            differing_exposure: self.differs.iter().filter(|&&v| v).count(),
            bad_runs: format_runs(&bad),
            fill_runs: format_runs(&fill),
            pinned_runs: format_runs(&held),
            narrow_runs: format_runs(&narrow),
            mosaic_runs: format_runs(&mosaic),
            strict_row_check: strict.to_string(),
        }
    }
}

/// Exact RGBA8 comparison against a saved golden PNG baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoldenComparison {
    pub status: String,
    pub detail: String,
}

impl GoldenComparison {
    pub fn compare(output: &Raster, path: &Path) -> Self {
        if !path.exists() {
            return Self {
                status: "missing".to_string(),
                detail: "无基准".to_string(),
            };
        }
        let Ok(prev) = Raster::read_png(path) else {
            return Self {
                status: "invalid".to_string(),
                detail: "基准无法解码".to_string(),
            };
        };
        Self::compare_rasters(output, &prev)
    }

    pub fn compare_rasters(output: &Raster, prev: &Raster) -> Self {
        if prev.w != output.w || prev.h != output.h {
            return Self {
                status: "size".to_string(),
                detail: format!("基准尺寸 {}×{}→{}×{}", prev.w, prev.h, output.w, output.h),
            };
        }
        let pitch = output.w * 4;
        let diff: Vec<usize> = (0..output.h)
            .filter(|&r| {
                prev.px[r * pitch..(r + 1) * pitch] != output.px[r * pitch..(r + 1) * pitch]
            })
            .collect();
        if diff.is_empty() {
            Self {
                status: "identical".to_string(),
                detail: "与基准一致".to_string(),
            }
        } else {
            Self {
                status: "pixels".to_string(),
                detail: format!("基准像素差 {} 行 [{}]", diff.len(), format_runs(&diff)),
            }
        }
    }
}

/// Result of `SourceAgreement::compare`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceAgreementResult {
    pub expected_rows: usize,
    pub stable_rows: usize,
    pub varying_rows: usize,
    pub unseen_rows: usize,
    pub output_differs_on_stable_rows: usize,
    pub first_stable_difference: Option<usize>,
}

/// Checks whether raw frames agree on the exact RGBA pixels at each page row,
/// independently of the stitched output or golden baseline.
#[derive(Debug, Clone)]
pub struct SourceAgreement {
    pub expected: Range<i64>,
    rows: HashMap<i64, Vec<u8>>,
    varying: HashSet<i64>,
}

impl SourceAgreement {
    pub fn new(expected: Range<i64>) -> Self {
        Self {
            expected,
            rows: HashMap::new(),
            varying: HashSet::new(),
        }
    }

    pub fn observe(&mut self, frame: &Raster, offset: i64, region: Range<usize>) {
        let delta = offset - region.start as i64;
        let pitch = frame.w * 4;
        let lo = (region.start as i64).max(self.expected.start - delta);
        let hi = (region.end as i64).min(self.expected.end - delta);
        if lo >= hi {
            return;
        }
        for y_i in lo..hi {
            let y = y_i as usize;
            let p = delta + y_i;
            if self.varying.contains(&p) {
                continue;
            }
            let src = &frame.px[y * pitch..(y + 1) * pitch];
            if let Some(previous) = self.rows.get(&p) {
                if previous.as_slice() != src {
                    self.varying.insert(p);
                    self.rows.remove(&p);
                }
            } else {
                self.rows.insert(p, src.to_vec());
            }
        }
    }

    pub fn compare(&self, output: &Raster, page_top: i64) -> SourceAgreementResult {
        let pitch = output.w * 4;
        let mut mismatches = 0usize;
        let mut first = None;
        for r in 0..output.h {
            if let Some(row) = self.rows.get(&(page_top + r as i64))
                && row.as_slice() != &output.px[r * pitch..(r + 1) * pitch]
            {
                if first.is_none() {
                    first = Some(r);
                }
                mismatches += 1;
            }
        }
        let expected_rows = (self.expected.end - self.expected.start).max(0) as usize;
        let stable_rows = self.rows.len();
        let varying_rows = self.varying.len();
        let unseen_rows = expected_rows.saturating_sub(stable_rows + varying_rows);
        SourceAgreementResult {
            expected_rows,
            stable_rows,
            varying_rows,
            unseen_rows,
            output_differs_on_stable_rows: mismatches,
            first_stable_difference: first,
        }
    }
}
