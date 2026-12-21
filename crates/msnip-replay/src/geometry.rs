//! Scroll capture geometry, reachability & overlap graph auditing, and raw-frame motion checks.
//!
//! Direct Rust port of:
//! - `scripts/longshot-replay/ReplayGeometry.swift` (`ReplayGeometry`, `ReplaySourceMotion`)
//! - `scripts/longshot-replay/ReplayInput.swift` (`ReplayCrop`)
//! - `Sources/MSnipCore/ScrollCapturePlan.swift` (`ScrollCapturePlan`)
//! - `Sources/MSnipCore/ScrollContextBand.swift` (`ScrollContextGeometry`)

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::input::{Meta, Raster, ReplayError};

/// Scroll stitching axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollStitchAxis {
    Vertical,
    Horizontal,
}

/// Lightweight 2D floating-point rectangle (top-left origin, logical points).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectF64 {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF64 {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[inline]
    pub fn min_x(self) -> f64 {
        self.x
    }

    #[inline]
    pub fn min_y(self) -> f64 {
        self.y
    }

    #[inline]
    pub fn max_x(self) -> f64 {
        self.x + self.width
    }

    #[inline]
    pub fn max_y(self) -> f64 {
        self.y + self.height
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
    }

    #[inline]
    pub fn inset_by(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: self.width - 2.0 * dx,
            height: self.height - 2.0 * dy,
        }
    }

    #[inline]
    pub fn contains_rect(self, other: Self) -> bool {
        other.min_x() >= self.min_x()
            && other.min_y() >= self.min_y()
            && other.max_x() <= self.max_x()
            && other.max_y() <= self.max_y()
    }
}

/// Short-selection context expansion geometry shared between app capture and replay.
pub struct ScrollContextGeometry;

impl ScrollContextGeometry {
    /// Checks whether `selection` lies within `bounds`, allowing up to 16pt (or 10% of selection)
    /// bleed past screen/window borders.
    pub fn fits(selection: RectF64, bounds: RectF64) -> bool {
        if bounds.is_empty() || !bounds.is_finite() || selection.is_empty() {
            return false;
        }
        let expanded = bounds.inset_by(
            -(selection.width / 10.0).min(16.0),
            -(selection.height / 10.0).min(16.0),
        );
        expanded.contains_rect(selection)
    }

    /// Plans the regular alignment capture rectangle for a short selection (`height < 400` pt).
    /// Returns `(capture_rect, selection_rows_in_capture)`.
    pub fn plan(
        selection: RectF64,
        bounds: RectF64,
        scale: f64,
    ) -> (RectF64, Option<Range<usize>>) {
        let unchanged = (selection, None);
        if !scale.is_finite()
            || scale <= 0.0
            || selection.height >= 400.0
            || !Self::fits(selection, bounds)
        {
            return unchanged;
        }
        let top = (selection.min_y() * scale).round();
        let height = (selection.height * scale).round();
        let up = (top - (bounds.min_y() * scale).ceil()).max(0.0);
        let down = ((bounds.max_y() * scale).floor() - (top + height)).max(0.0);
        if height < 32.0 {
            return unchanged;
        }
        let regular = ((0.8 * bounds.height).max(400.0) * scale).floor();
        let mut target = (1000.0 * scale).floor().min(regular + (height / 2.0).floor());
        if up.min(down) < (bounds.height * scale / 10.0).floor() {
            target = (1000.0 * scale)
                .floor()
                .min(target.max((bounds.height * scale).floor()));
        }
        let extra = (up + down).min(target - height);
        if extra < 8.0 * scale {
            return unchanged;
        }
        let before = up.min((extra / 2.0).floor().max(extra - down));
        let rect = RectF64::new(
            selection.min_x(),
            (top - before) / scale,
            selection.width,
            (height + extra) / scale,
        );
        let before_i = before as usize;
        let height_i = height as usize;
        (rect, Some(before_i..(before_i + height_i)))
    }

    /// Reserves up to half a selection height as candidate edge margins; frames < 400px check full height.
    pub fn core_rows(height: usize, selection: Range<usize>) -> Range<usize> {
        let sel_len = selection.len();
        let count = height.min(400usize.max(sel_len).max(height.saturating_sub(sel_len / 2)));
        let top = (height - count).min(selection.start.saturating_sub((count - sel_len) / 2));
        top..(top + count)
    }
}

/// Capture plan extending along the active scroll axis within the same window.
///
/// Horizontal sessions transpose coordinates into vertical space so `selection` and `alignment`
/// are always physical row/column ranges relative to the start of `capture_rect`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollCapturePlan {
    pub axis: ScrollStitchAxis,
    pub capture_rect: RectF64,
    pub length: usize,
    pub selection: Range<usize>,
    pub alignment: Range<usize>,
}

impl ScrollCapturePlan {
    pub fn new(selection: RectF64, within: RectF64, scale: f64, axis: ScrollStitchAxis) -> Self {
        let orient = |r: RectF64| match axis {
            ScrollStitchAxis::Vertical => r,
            ScrollStitchAxis::Horizontal => RectF64::new(r.min_y(), r.min_x(), r.height, r.width),
        };
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let s = orient(selection);
        let bounds = orient(within);
        let (regular, _) = ScrollContextGeometry::plan(s, bounds, scale);
        let y = (s.min_y() * scale).round() as i64;
        let h = (s.height * scale).round() as i64;
        let mut start = y;
        let mut end = y + h;
        if h >= 32 && ScrollContextGeometry::fits(s, bounds) {
            start = start.min((bounds.min_y() * scale).ceil() as i64);
            end = end.max((bounds.max_y() * scale).floor() as i64);
        }
        let sel_start = (y - start) as usize;
        let sel_end = (y - start + h) as usize;
        let length = (end - start) as usize;
        let first = ((regular.min_y() * scale).round() as i64 - start) as usize;
        let align_h = (regular.height * scale).round() as usize;
        let capture_rect = orient(RectF64::new(
            s.min_x(),
            start as f64 / scale,
            s.width,
            length as f64 / scale,
        ));
        Self {
            axis,
            capture_rect,
            length,
            selection: sel_start..sel_end,
            alignment: first..(first + align_h),
        }
    }

    pub fn in_capture(&self, rows: Range<usize>) -> Range<usize> {
        let start = self.alignment.start + rows.start;
        start..(start + rows.len())
    }
}

/// Clamps range `a` to `[b.start, b.end]`.
#[inline]
pub fn clamp_range(a: Range<usize>, b: Range<usize>) -> Range<usize> {
    let start = a.start.max(b.start).min(b.end);
    let end = a.end.max(b.start).min(b.end);
    start..end.max(start)
}

/// Maps a corpus `Meta` and selection mode (`full`, `short`, `short-top`, `short-bottom`)
/// to physical pixel ranges in the raw viewport frame.
#[derive(Debug, Clone)]
pub struct ReplayCrop {
    pub plan: ScrollCapturePlan,
    /// Physical row (or column for horizontal) ranges relative to raw viewport origin.
    pub feed: Range<usize>,
    pub selection: Range<usize>,
    pub region: Range<usize>,
    pub selection_in_feed: Option<Range<usize>>,
}

impl ReplayCrop {
    pub fn new(meta: &Meta, mode: &str) -> Result<Self, ReplayError> {
        let scale = meta.dpr as f64;
        let axis = if meta.is_horizontal() {
            ScrollStitchAxis::Horizontal
        } else {
            ScrollStitchAxis::Vertical
        };
        let height = meta.region.height_px;
        let region = meta.region.top_px..(meta.region.top_px + height);
        let selected_height = if mode == "full" {
            height
        } else {
            height.min(120 * meta.dpr)
        };
        let spare = height - selected_height;
        let selected_top = match mode {
            "full" | "short" => region.start + spare / 2,
            "short-top" => region.start + (72 * meta.dpr).min(spare),
            "short-bottom" => region.start + spare - (8 * meta.dpr).min(spare),
            _ => return Err(ReplayError::new(format!("未知选区模式 {mode}"))),
        };
        let selection = selected_top..(selected_top + selected_height);

        let bounds = RectF64::new(0.0, 0.0, meta.viewport.w as f64, meta.viewport.h as f64);
        let rect = match axis {
            ScrollStitchAxis::Vertical => RectF64::new(
                0.0,
                selected_top as f64 / scale,
                bounds.width,
                selected_height as f64 / scale,
            ),
            ScrollStitchAxis::Horizontal => RectF64::new(
                selected_top as f64 / scale,
                0.0,
                selected_height as f64 / scale,
                bounds.height,
            ),
        };
        let plan = ScrollCapturePlan::new(rect, bounds, scale, axis);
        let (y, h, max_scroll_px) = match axis {
            ScrollStitchAxis::Vertical => (
                (plan.capture_rect.min_y() * scale).round() as usize,
                (plan.capture_rect.height * scale).round() as usize,
                meta.viewport.h * meta.dpr,
            ),
            ScrollStitchAxis::Horizontal => (
                (plan.capture_rect.min_x() * scale).round() as usize,
                (plan.capture_rect.width * scale).round() as usize,
                meta.viewport.w * meta.dpr,
            ),
        };
        let feed = y..(y + h);
        let selection_in_feed = if plan.selection.len() == h {
            None
        } else {
            Some(plan.selection.clone())
        };
        let relative = selection_in_feed.clone().unwrap_or(0..h);
        if feed.end > max_scroll_px
            || relative.start + y != selection.start
            || relative.end + y != selection.end
        {
            return Err(ReplayError::new("共享几何返回的采集区与 PNG 选区不一致"));
        }
        Ok(Self {
            plan,
            feed,
            selection,
            region,
            selection_in_feed,
        })
    }

    pub fn moving_feed(&self) -> Range<usize> {
        clamp_range(self.feed.clone(), self.region.clone())
    }
}

/// Serializable closed range `[lower_bound, upper_bound]` matching Swift `ClosedRange<Int>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedIntRange {
    pub lower_bound: i64,
    pub upper_bound: i64,
}

impl ClosedIntRange {
    pub const fn new(lower_bound: i64, upper_bound: i64) -> Self {
        Self {
            lower_bound,
            upper_bound,
        }
    }

    #[inline]
    pub fn contains(&self, value: i64) -> bool {
        value >= self.lower_bound && value <= self.upper_bound
    }
}

/// Output summary of `ReplayGeometry::evaluate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGeometryResult {
    pub status: String,
    pub components: Vec<ClosedIntRange>,
    pub top: i64,
    pub end: i64,
    pub expected_height: i64,
    pub max_jump: i64,
    pub lost: usize,
    pub violation_frames: usize,
    pub first_violation: Option<String>,
}

/// Tracks frame positions and verifies after every `ingest` step that the exposed canvas
/// remains strictly inside the overlap-connected component anchored at the first frame.
#[derive(Debug, Clone)]
pub struct ReplayGeometry {
    pub feed_height: i64,
    pub selection_height: i64,
    pub first: i64,
    positions: BTreeSet<i64>,
    lost_outside: BTreeSet<i64>,
    pub lost_count: usize,
    pub max_jump: i64,
    previous: Option<i64>,
    pub first_violation: Option<String>,
    pub violation_frames: usize,
}

impl ReplayGeometry {
    pub fn new(first: i64, feed_height: i64, selection_height: i64) -> Self {
        Self {
            feed_height,
            selection_height,
            first,
            positions: BTreeSet::new(),
            lost_outside: BTreeSet::new(),
            lost_count: 0,
            max_jump: 0,
            previous: None,
            first_violation: None,
            violation_frames: 0,
        }
    }

    /// Connected components where two offsets are linked iff `pos - last.upper_bound < feed_height`.
    pub fn components(&self) -> Vec<ClosedIntRange> {
        let mut result: Vec<ClosedIntRange> = Vec::new();
        for &pos in &self.positions {
            if let Some(last) = result.last_mut()
                && pos - last.upper_bound < self.feed_height
            {
                last.upper_bound = pos;
            } else {
                result.push(ClosedIntRange::new(pos, pos));
            }
        }
        result
    }

    pub fn observe(&mut self, index: usize, offset: i64, prepend: i64, height: i64, lost: bool) {
        if let Some(prev) = self.previous {
            self.max_jump = self.max_jump.max((offset - prev).abs());
        }
        self.previous = Some(offset);
        self.positions.insert(offset);
        let comps = self.components();
        let Some(reachable) = comps.into_iter().find(|c| c.contains(self.first)) else {
            return;
        };
        if lost {
            self.lost_count += 1;
            if !reachable.contains(offset) {
                self.lost_outside.insert(offset);
            }
        }
        let top = self.first - prepend;
        let end = top + height - self.selection_height;
        if height < self.selection_height
            || top > self.first
            || end < self.first
            || !reachable.contains(top)
            || !reachable.contains(end)
            || !self.positions.contains(&top)
            || !self.positions.contains(&end)
        {
            self.violation_frames += 1;
            if self.first_violation.is_none() {
                self.first_violation = Some(format!(
                    "f{index} offset={offset} output={top}…{end} reachable={}…{}",
                    reachable.lower_bound, reachable.upper_bound
                ));
            }
        }
    }

    pub fn evaluate(&self, prepend: i64, output_height: i64) -> ReplayGeometryResult {
        let parts = self.components();
        let anchor = parts
            .iter()
            .copied()
            .find(|c| c.contains(self.first))
            .expect("anchor component must exist after observing first frame");
        let min_lo = parts.first().unwrap().lower_bound;
        let max_hi = parts.last().unwrap().upper_bound;
        let expected = max_hi - min_lo + self.selection_height;
        let top = self.first - prepend;
        let end = top + output_height - self.selection_height;
        let status = if self.violation_frames > 0 {
            "unsupported-extension"
        } else if top != anchor.lower_bound || end != anchor.upper_bound {
            "reachable-range-mismatch"
        } else if parts.len() == 1 {
            "complete"
        } else if parts
            .iter()
            .filter(|p| !p.contains(self.first))
            .all(|part| self.lost_outside.iter().any(|&o| part.contains(o)))
        {
            "reported-gap"
        } else {
            "unreported-gap"
        };
        ReplayGeometryResult {
            status: status.to_string(),
            components: parts,
            top,
            end,
            expected_height: expected,
            max_jump: self.max_jump,
            lost: self.lost_count,
            violation_frames: self.violation_frames,
            first_violation: self.first_violation.clone(),
        }
    }
}

/// Diagnostic record when adjacent raw frames visually disagree with recorded `offsetPx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMotionConflict {
    pub index: usize,
    pub recorded: i64,
    pub observed: i64,
    pub bands: usize,
}

/// Independent diagnostic detector comparing adjacent raw frames across 8 horizontal bands
/// to flag desynchronized CDP `scrollY` metadata or mid-scroll page reflows.
#[derive(Debug, Default)]
pub struct ReplaySourceMotion {
    previous: Option<(Raster, i64)>,
}

impl ReplaySourceMotion {
    pub fn new() -> Self {
        Self { previous: None }
    }

    pub fn observe(
        &mut self,
        image: &Raster,
        offset: i64,
        index: usize,
        rows: Range<usize>,
    ) -> Option<SourceMotionConflict> {
        let conflict = if let Some((ref last_img, last_offset)) = self.previous {
            if image.w == last_img.w
                && image.h == last_img.h
                && image.w >= 64
                && rows.len() >= 48
                && rows.end <= image.h
            {
                let recorded = offset - last_offset;
                let mut support: HashMap<i64, usize> = HashMap::new();
                for band in 0..8usize {
                    let start = image.w * band / 8;
                    let end = image.w * (band + 1) / 8;
                    let before = Self::unique_rows(last_img, start..end, rows.clone());
                    let after = Self::unique_rows(image, start..end, rows.clone());
                    let mut votes: HashMap<i64, (usize, usize, usize)> = HashMap::new();
                    for (key, y) in after {
                        if y < 0 {
                            continue;
                        }
                        let Some(&prior) = before.get(key) else {
                            continue;
                        };
                        if prior < 0 {
                            continue;
                        }
                        let y_u = y as usize;
                        let dy = prior - y;
                        votes
                            .entry(dy)
                            .and_modify(|e| {
                                e.0 += 1;
                                e.1 = e.1.min(y_u);
                                e.2 = e.2.max(y_u);
                            })
                            .or_insert((1, y_u, y_u));
                    }
                    let strong: Vec<i64> = votes
                        .into_iter()
                        .filter_map(|(dy, (count, first, last))| {
                            let overlap = rows.len() as i64 - dy.abs();
                            if overlap >= (rows.len() as i64) / 4
                                && (count as i64) >= 16i64.max(overlap / 8)
                                && ((last - first) as i64) >= overlap / 2
                            {
                                Some(dy)
                            } else {
                                None
                            }
                        })
                        .collect();
                    if strong.len() == 1 {
                        *support.entry(strong[0]).or_insert(0) += 1;
                    }
                }
                support
                    .iter()
                    .find(|&(_, &bands)| bands >= 5)
                    .and_then(|(&observed, &bands)| {
                        let competing = support
                            .iter()
                            .any(|(&k, &v)| k != observed && v >= 2);
                        if (observed - recorded).abs() > 1 && !competing {
                            Some(SourceMotionConflict {
                                index,
                                recorded,
                                observed,
                                bands,
                            })
                        } else {
                            None
                        }
                    })
            } else {
                None
            }
        } else {
            None
        };
        self.previous = Some((image.clone(), offset));
        conflict
    }

    /// Maps each unique band-row byte slice to its row index (`-1` if repeated within the frame).
    fn unique_rows<'a>(
        image: &'a Raster,
        columns: Range<usize>,
        rows: Range<usize>,
    ) -> HashMap<&'a [u8], i64> {
        let mut positions: HashMap<&'a [u8], i64> = HashMap::with_capacity(rows.len());
        let col_bytes = columns.len() * 4;
        for y in rows {
            let start = (y * image.w + columns.start) * 4;
            let slice = &image.px[start..start + col_bytes];
            positions
                .entry(slice)
                .and_modify(|v| *v = -1)
                .or_insert(y as i64);
        }
        positions
    }
}
