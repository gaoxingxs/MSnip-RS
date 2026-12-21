//! 17-cell black/white parity-checked page-row ruler encoder, locator, and auditor.
//!
//! Direct Rust port of `scripts/longshot-replay/ReplayRuler.swift`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::input::{Meta, Raster, ReplayError};
use crate::pixels::format_runs;

/// Encodes/decodes the 17-cell (34 * scale px wide) absolute page-row barcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayRuler {
    pub x: usize,
    pub scale: usize,
}

impl ReplayRuler {
    pub const fn new(x: usize, scale: usize) -> Self {
        Self { x, scale }
    }

    #[inline]
    pub const fn width(&self) -> usize {
        34 * self.scale
    }

    /// Computes the 14-bit scrambled code for a physical page row at integer DPR `scale`.
    pub fn code(page_px: usize, scale: usize) -> Option<u32> {
        if scale == 0 || page_px / scale >= (1 << 14) {
            return None;
        }
        let mut v = (page_px / scale) as u32;
        v ^= v >> 7;
        v = v.wrapping_mul(0x2db5) & 0x3fff;
        v ^= v >> 5;
        v = v.wrapping_mul(0x1b3d) & 0x3fff;
        Some(v ^ (v >> 6))
    }

    /// Reads and parity-checks a ruler code from a single RGBA8 row slice.
    pub fn read_row(&self, row: &[u8]) -> Option<u32> {
        let cell = 2 * self.scale;
        let end_byte = 4 * (self.x + 17 * cell);
        if end_byte > row.len() {
            return None;
        }
        let mut value = 0u32;
        for i in 0..17usize {
            let p = 4 * (self.x + cell * i);
            let color = u32::from_le_bytes([row[p], row[p + 1], row[p + 2], row[p + 3]]);
            let black = color == 0xff00_0000;
            if !(black || color == 0xffff_ffff) || ((i == 0 || i == 16) && !black) {
                return None;
            }
            for j in 1..cell {
                let q = p + 4 * j;
                let c = u32::from_le_bytes([row[q], row[q + 1], row[q + 2], row[q + 3]]);
                if c != color {
                    return None;
                }
            }
            if (1..=14).contains(&i) && black {
                value |= 1u32 << (i - 1);
            }
            if i == 15 && black != (value.count_ones() % 2 == 1) {
                return None;
            }
        }
        Some(value)
    }

    /// Writes a 17-cell ruler code into a single RGBA8 row slice (white background, black 1-bits).
    pub fn write_row(&self, row: &mut [u8], code: u32) {
        let cell = 2 * self.scale;
        let parity = code.count_ones() % 2;
        for i in 0..17usize {
            let black = match i {
                0 | 16 => true,
                1..=14 => ((code >> (i - 1)) & 1) == 1,
                15 => parity == 1,
                _ => false,
            };
            let rgba = if black {
                [0u8, 0, 0, 255]
            } else {
                [255u8, 255, 255, 255]
            };
            for j in 0..cell {
                let px = 4 * (self.x + cell * i + j);
                if px + 4 <= row.len() {
                    row[px..px + 4].copy_from_slice(&rgba);
                }
            }
        }
    }

    /// Locates the unique horizontal column of the ruler strictly from the first raw frame.
    pub fn locate(frame: &Raster, meta: &Meta) -> Result<Self, ReplayError> {
        let scale = meta.dpr;
        let top = meta.region.top_px;
        let h = meta.region.height_px;
        let max_offset = meta
            .frames
            .iter()
            .map(|f| f.offset_px)
            .max()
            .ok_or_else(|| ReplayError::new("空轨迹"))?;
        if frame.w < 34 * scale
            || h < 16
            || meta.region.top_px != 0
            || Self::code(max_offset + h - 1, scale).is_none()
        {
            return Err(ReplayError::new("刻度页超出编码范围"));
        }
        let samples: Vec<usize> = (0..12).map(|k| top + h / 4 + k * h / 24).collect();
        let offset = meta.frames[0].offset_px;
        let xs: Vec<usize> = (0..=(frame.w - 34 * scale))
            .filter(|&x| {
                let ruler = Self::new(x, scale);
                samples.iter().all(|&y| {
                    ruler.read_row(frame.row_slice(y)) == Self::code(offset + y - top, scale)
                })
            })
            .collect();
        if xs.len() != 1 {
            return Err(ReplayError::new(format!(
                "首帧无法唯一定位刻度（{} 处）",
                xs.len()
            )));
        }
        Ok(Self::new(xs[0], scale))
    }
}

/// Summary produced by `RulerAudit::result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RulerAuditResult {
    pub kind: String,
    pub x: usize,
    pub wrong: usize,
    pub unreadable: usize,
    pub edge_occluded: usize,
    pub edge_unverified: usize,
    pub first_wrong: Option<usize>,
    pub first_unreadable: Option<usize>,
}

/// Audits every output row's decoded absolute page coordinate against expected coordinates
/// and tracks legitimate edge occlusions (sticky top/bottom bars).
#[derive(Debug, Clone)]
pub struct RulerAudit {
    pub ruler: ReplayRuler,
    pub kind: String,
    pub page_top: i64,
    wrong: Vec<usize>,
    unreadable: HashSet<usize>,
    occluded_edge: HashSet<usize>,
    matching_edge: HashSet<usize>,
}

impl RulerAudit {
    pub fn new(ruler: ReplayRuler, kind: impl Into<String>, page_top: i64, output: &Raster) -> Self {
        let mut wrong = Vec::new();
        let mut unreadable = HashSet::new();
        for r in 0..output.h {
            let Some(code) = ruler.read_row(output.row_slice(r)) else {
                unreadable.insert(r);
                continue;
            };
            let page_px = page_top + r as i64;
            let expected = if page_px >= 0 {
                ReplayRuler::code(page_px as usize, ruler.scale)
            } else {
                None
            };
            if Some(code) != expected {
                wrong.push(r);
            }
        }
        Self {
            ruler,
            kind: kind.into(),
            page_top,
            wrong,
            unreadable,
            occluded_edge: HashSet::new(),
            matching_edge: HashSet::new(),
        }
    }

    /// Verifies desktop 1x ruler captures where `hidden_top` top rows are known to be occluded.
    pub fn verify_desktop_rows(&self, hidden_top: usize) -> Result<(), ReplayError> {
        let mut missing: Vec<usize> = self
            .unreadable
            .iter()
            .copied()
            .filter(|&r| r >= hidden_top)
            .collect();
        missing.sort_unstable();
        if self.wrong.is_empty() && missing.is_empty() {
            Ok(())
        } else {
            Err(ReplayError::new(format!(
                "刻度错 {} 行 [{}]，正文不可读 {} 行 [{}]",
                self.wrong.len(),
                format_runs(&self.wrong),
                missing.len(),
                format_runs(&missing)
            )))
        }
    }

    /// Verifies raw frame ruler consistency and records edge occlusion pixels for `effects` pages.
    pub fn observe(
        &mut self,
        frame: &Raster,
        offset: i64,
        top: i64,
        end: i64,
        output: &Raster,
    ) -> Result<(), ReplayError> {
        let mut first = frame.h;
        let mut last: isize = -1;
        let mut readable = 0usize;
        for y in 0..frame.h {
            let Some(code) = self.ruler.read_row(frame.row_slice(y)) else {
                continue;
            };
            let expected = if offset + y as i64 >= 0 {
                ReplayRuler::code((offset + y as i64) as usize, self.ruler.scale)
            } else {
                None
            };
            if Some(code) != expected {
                return Err(ReplayError::new(format!(
                    "原帧刻度与 offsetPx 冲突，offset={offset} y={y}"
                )));
            }
            readable += 1;
            first = first.min(y);
            last = y as isize;
        }
        if readable < frame.h / 2
            || readable as isize != last - first as isize + 1
            || (self.kind == "plain" && readable != frame.h)
        {
            return Err(ReplayError::new(format!(
                "原帧刻度可读区域异常，offset={offset}"
            )));
        }
        if self.kind != "effects" || (offset != top && offset != end) {
            return Ok(());
        }
        let pitch = frame.w * 4;
        let rx0 = 4 * self.ruler.x;
        let rx1 = rx0 + 4 * self.ruler.width();
        for y in 0..frame.h {
            if !((offset == top && y < first) || (offset == end && y as isize > last)) {
                continue;
            }
            let r_i = offset + y as i64 - self.page_top;
            if r_i < 0 || r_i as usize >= output.h {
                continue;
            }
            let r = r_i as usize;
            if !self.unreadable.contains(&r) {
                continue;
            }
            self.occluded_edge.insert(r);
            if frame.px[y * pitch + rx0..y * pitch + rx1]
                == output.px[r * pitch + rx0..r * pitch + rx1]
            {
                self.matching_edge.insert(r);
            }
        }
        Ok(())
    }

    pub fn result(&self) -> RulerAuditResult {
        let missing: Vec<usize> = self
            .unreadable
            .difference(&self.occluded_edge)
            .copied()
            .collect();
        RulerAuditResult {
            kind: self.kind.clone(),
            x: self.ruler.x,
            wrong: self.wrong.len(),
            unreadable: missing.len(),
            edge_occluded: self.occluded_edge.len(),
            edge_unverified: self.occluded_edge.len() - self.matching_edge.len(),
            first_wrong: self.wrong.first().copied(),
            first_unreadable: missing.iter().copied().min(),
        }
    }
}
