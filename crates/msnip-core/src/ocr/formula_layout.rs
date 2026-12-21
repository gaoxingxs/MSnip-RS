//! Single-line pixel-level inline formula segmentation (`OCRFormulaLayout`,
//! 1:1 port of `OCRFormulaLayout.swift`) plus spatial OCR-box math assembler
//! (`FormulaSpatialAssembler`) for superscripts, subscripts, fractions,
//! matrices/alignments, and Greek/operator LaTeX normalization.

use crate::geometry::Rect;
use crate::ocr::formatter::{OCRLineObservation, OCRTextFormatter};
use crate::ocr::latex_models::LatexPostProcessor;
use crate::ocr::preprocessor::RgbaImage;
use crate::ocr::rect_union;

/// A superscript or subscript glyph cluster attached to `stems[base_index]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FormulaScript {
    pub base_index: usize,
    /// Top-left origin pixel rect in the source image.
    pub rect: Rect,
    pub is_upper: bool,
}

/// Ink-connected-component segmentation for single-row inline formulas on
/// uniform light or dark backgrounds (top-left pixel coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct OCRFormulaLayout {
    pub stems: Vec<Rect>,
    pub scripts: Vec<FormulaScript>,
    pub background: [u8; 4],
}

impl OCRFormulaLayout {
    /// Analyzes an inline formula image into base stem rects and attached
    /// superscript/subscript rects. Returns `None` if background is non-uniform,
    /// image is too large/noisy, or no unambiguous scripts exist.
    pub fn analyze(image: &RgbaImage) -> Option<Self> {
        let w = image.width as usize;
        let h = image.height as usize;
        if w < 8 || h < 8 || w > 2400 || h > 640 || w.saturating_mul(h) > 900_000 {
            return None;
        }
        let (br, bg, bb) = image.sample_rgb(0, 0);
        let contrast = |x: usize, y: usize| -> i32 {
            let (r, g, b) = image.sample_rgb(x as i32, y as i32);
            (r as i32 - br as i32)
                .abs()
                .max((g as i32 - bg as i32).abs())
                .max((b as i32 - bb as i32).abs())
        };

        // Uniform border check (handles both light and dark themes).
        for step in 0..=6 {
            let x = (w - 1) * step / 6;
            let y = (h - 1) * step / 6;
            let max_c = contrast(x, 0)
                .max(contrast(x, h - 1))
                .max(contrast(0, y))
                .max(contrast(w - 1, y));
            if max_c > 32 {
                return None;
            }
        }
        let background = [br, bg, bb, 255];

        let glyphs = Self::glyph_rects(w, h, |x, y| contrast(x, y) > 107)?;
        if glyphs.len() < 2 {
            return None;
        }
        let tall = glyphs
            .iter()
            .map(|r| r.height)
            .fold(0.0f64, f64::max);
        let mut bottoms: Vec<f64> = glyphs
            .iter()
            .filter(|r| r.height >= tall * 0.70)
            .map(|r| r.max_y())
            .collect();
        if bottoms.is_empty() {
            return None;
        }
        bottoms.sort_by(|a, b| a.total_cmp(b));
        let baseline = bottoms[(bottoms.len() - 1) / 2];

        let mut bases: Vec<Rect> = Vec::new();
        let mut marks: Vec<FormulaScript> = Vec::new();
        let mut index = 0usize;
        while index < glyphs.len() {
            let base = glyphs[index];
            bases.push(base);
            index += 1;
            if index >= glyphs.len() {
                continue;
            }
            let Some(upper) = Self::position_of(glyphs[index], base, baseline) else {
                continue;
            };
            let mut mark = glyphs[index];
            index += 1;
            // Merge contiguous multi-character exponent/subscript runs (e.g. x^{12}).
            while index < glyphs.len() {
                let next = glyphs[index];
                if next.min_x() - mark.max_x() <= base.height * 0.28
                    && (next.mid_y() - mark.mid_y()).abs() <= mark.height * 0.22
                    && (next.height - mark.height).abs() <= mark.height * 0.30
                {
                    mark = rect_union(mark, next);
                    index += 1;
                } else {
                    break;
                }
            }
            marks.push(FormulaScript {
                base_index: bases.len() - 1,
                rect: mark,
                is_upper: upper,
            });
        }

        if marks.is_empty() || marks.len() > 8 {
            return None;
        }

        let mut mid_ys: Vec<f64> = bases.iter().map(|b| b.mid_y()).collect();
        mid_ys.sort_by(|a, b| a.total_cmp(b));
        let reference = mid_ys[bases.len() / 2];

        let mut heights: Vec<f64> = bases.iter().map(|b| b.height).collect();
        heights.sort_by(|a, b| a.total_cmp(b));
        let typical_height = heights[bases.len() / 2];

        let single_row_ok = bases.iter().all(|b| {
            (b.mid_y() - reference).abs() <= typical_height * 0.55
                && b.height <= typical_height * 1.85
                && b.width < typical_height * 3.0
        });
        if !single_row_ok {
            return None;
        }

        Some(Self {
            stems: bases,
            scripts: marks,
            background,
        })
    }

    /// 8-connected-component ink clustering followed by horizontal-overlap glyph merging
    /// (keeps `=` bars and `i`/`j` dots merged into single glyphs).
    fn glyph_rects<F>(width: usize, height: usize, foreground: F) -> Option<Vec<Rect>>
    where
        F: Fn(usize, usize) -> bool,
    {
        let mut ink = vec![0u8; width * height];
        for y in 0..height {
            for x in 0..width {
                if foreground(x, y) {
                    ink[y * width + x] = 1;
                }
            }
        }
        let mut parts: Vec<Rect> = Vec::new();
        let mut pending: Vec<usize> = Vec::new();

        for start in 0..ink.len() {
            if ink[start] == 0 {
                continue;
            }
            pending.clear();
            pending.push(start);
            ink[start] = 0;
            let mut cursor = 0usize;
            let mut min_x = width;
            let mut max_x = 0usize;
            let mut min_y = height;
            let mut max_y = 0usize;

            while cursor < pending.len() {
                let point = pending[cursor];
                let x = point % width;
                let y = point / width;
                cursor += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);

                let y0 = y.saturating_sub(1);
                let y1 = (y + 1).min(height - 1);
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(width - 1);
                for ny in y0..=y1 {
                    for nx in x0..=x1 {
                        let n = ny * width + nx;
                        if ink[n] == 1 {
                            ink[n] = 0;
                            pending.push(n);
                        }
                    }
                }
                if pending.len() > 32_768 {
                    return None;
                }
            }

            if pending.len() >= 3 {
                parts.push(Rect::new(
                    min_x as f64,
                    min_y as f64,
                    (max_x - min_x + 1) as f64,
                    (max_y - min_y + 1) as f64,
                ));
            }
            if parts.len() > 120 {
                return None;
            }
        }

        parts.sort_by(|a, b| a.min_x().total_cmp(&b.min_x()));
        let mut glyphs: Vec<Rect> = Vec::new();
        for part in parts {
            if let Some(last) = glyphs.last_mut()
                && last.max_x().min(part.max_x()) - part.min_x()
                    >= last.width.min(part.width) * 0.5
            {
                *last = rect_union(*last, part);
            } else {
                glyphs.push(part);
            }
        }
        Some(glyphs)
    }

    fn position_of(mark: Rect, base: Rect, baseline: f64) -> Option<bool> {
        if base.width < 4.0
            || mark.height < 5.0
            || mark.height < base.height * 0.30
            || mark.height > base.height * 0.84
            || mark.min_x() - base.max_x() > (base.height * 0.32).max(3.0)
        {
            return None;
        }
        let delta = (base.max_y() - mark.max_y()) / base.height;
        if delta > 0.32 && mark.mid_y() < base.mid_y() {
            return Some(true);
        }
        let bottom = (base.max_y() - base.height * 0.30).max(base.max_y().min(baseline));
        if mark.max_y() > bottom + base.height * 0.05 && mark.mid_y() > base.mid_y() {
            return Some(false);
        }
        None
    }

    /// Returns a copy of `image` with all script regions painted over with the
    /// detected background color so base stems can be re-recognized cleanly.
    pub fn stem_image(&self, image: &RgbaImage) -> Option<RgbaImage> {
        if image.width == 0 || image.height == 0 {
            return None;
        }
        let mut copy = image.clone();
        for mark in &self.scripts {
            copy.fill_rect(mark.rect.inset_by(-0.3, -0.3), self.background);
        }
        Some(copy)
    }

    /// Crops and scales an isolated glyph onto a 98px-tall uniform-background
    /// canvas (width `max(112, ceil(w + 32)) <= 512`) for crisp single-glyph OCR.
    pub fn isolated_glyph(&self, rect: Rect, image: &RgbaImage) -> Option<RgbaImage> {
        let crop = image.crop(rect)?;
        if crop.width == 0 || crop.height == 0 {
            return None;
        }
        let target_h = 52.0f64;
        let target_w = target_h * (rect.width / rect.height.max(1.0));
        let canvas_w = ((target_w + 32.0).ceil() as usize).max(112);
        let canvas_h = 98usize;
        if canvas_w > 512 {
            return None;
        }
        let mut canvas = RgbaImage::new_solid(canvas_w as u32, canvas_h as u32, self.background);
        let dst_x = (((canvas_w as f64 - target_w) * 0.5).round() as isize).max(0) as usize;
        let dst_y = (((canvas_h as f64 - target_h) * 0.5).round() as isize).max(0) as usize;
        let draw_w = (target_w.round() as usize).clamp(1, canvas_w - dst_x);
        let draw_h = (target_h.round() as usize).clamp(1, canvas_h - dst_y);

        // Bilinear resample crop into canvas
        let sw = crop.width as usize;
        let sh = crop.height as usize;
        for y in 0..draw_h {
            let sy = ((y as f64 + 0.5) * (sh as f64 / draw_h as f64) - 0.5)
                .clamp(0.0, (sh - 1) as f64);
            let y0 = sy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let fy = sy - y0 as f64;
            for x in 0..draw_w {
                let sx = ((x as f64 + 0.5) * (sw as f64 / draw_w as f64) - 0.5)
                    .clamp(0.0, (sw - 1) as f64);
                let x0 = sx.floor() as usize;
                let x1 = (x0 + 1).min(sw - 1);
                let fx = sx - x0 as f64;

                let p00 = crop.sample_rgba(x0 as i32, y0 as i32);
                let p10 = crop.sample_rgba(x1 as i32, y0 as i32);
                let p01 = crop.sample_rgba(x0 as i32, y1 as i32);
                let p11 = crop.sample_rgba(x1 as i32, y1 as i32);

                let off = ((dst_y + y) * canvas_w + (dst_x + x)) * 4;
                for ch in 0..3 {
                    let top = p00[ch] as f64 * (1.0 - fx) + p10[ch] as f64 * fx;
                    let bot = p01[ch] as f64 * (1.0 - fx) + p11[ch] as f64 * fx;
                    let v = top * (1.0 - fy) + bot * fy;
                    canvas.data[off + ch] = v.round().clamp(0.0, 255.0) as u8;
                }
                canvas.data[off + 3] = 255;
            }
        }
        Some(canvas)
    }

    /// Returns `true` only when an ambiguous uppercase letter (`COSUVWXZ`) has
    /// an unambiguous lowercase sibling (`acemnosuvwxz`) in the same row matching
    /// both glyph height (±10%) and baseline (±12%).
    pub fn has_lowercase_reference(&self, index: usize, body: &[char]) -> bool {
        if body.len() != self.stems.len() || index >= body.len() {
            return false;
        }
        if !"COSUVWXZ".contains(body[index]) {
            return false;
        }
        let target = self.stems[index];
        (0..body.len()).any(|i| {
            i != index
                && "acemnosuvwxz".contains(body[i])
                && (self.stems[i].height - target.height).abs() <= target.height * 0.10
                && (self.stems[i].max_y() - target.max_y()).abs() <= target.height * 0.12
        })
    }

    /// Splices recognized numeric script strings into `body` at their attached
    /// stem indices (`x^2`, `x_2`, `x^{12}`), rejecting mismatched counts,
    /// multi-line bodies, or non-operand bases.
    pub fn applying(&self, digits: &[&str], body: &str) -> Option<String> {
        if digits.len() != self.scripts.len() || body.contains('\n') || body.contains('\r') {
            return None;
        }
        let chars: Vec<char> = body.chars().filter(|c| !c.is_whitespace()).collect();
        if chars.len() != self.stems.len() {
            return None;
        }
        let mut result = String::new();
        let mut mark = 0usize;
        for (i, &ch) in chars.iter().enumerate() {
            result.push(ch);
            if mark < self.scripts.len() && self.scripts[mark].base_index == i {
                let value = digits[mark];
                if !(ch.is_alphabetic() || ch.is_numeric() || ")]".contains(ch))
                    || !(1..=4).contains(&value.len())
                    || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                result.push(if self.scripts[mark].is_upper { '^' } else { '_' });
                if value.len() == 1 {
                    result.push_str(value);
                } else {
                    result.push('{');
                    result.push_str(value);
                    result.push('}');
                }
                mark += 1;
            }
        }
        Some(result)
    }
}

// ============================================================================
// Spatial Observation-Based Formula-to-LaTeX Assembler
// ============================================================================

/// Assembles spatial OCR observations (Vision bottom-left `0..1`) into LaTeX:
/// - Detects stacked fractions (`\frac{num}{den}`)
/// - Detects inline superscripts (`^{...}`) and subscripts (`_{...}`)
/// - Detects multi-row aligned matrices (`\begin{bmatrix}` / `\begin{pmatrix}` / `\begin{aligned}`)
/// - Normalizes Unicode Greek letters and math operators via `LatexPostProcessor`.
pub struct FormulaSpatialAssembler;

impl FormulaSpatialAssembler {
    pub fn assemble_latex(observations: &[OCRLineObservation]) -> String {
        let cleaned: Vec<OCRLineObservation> = observations
            .iter()
            .filter_map(|o| {
                let t = OCRTextFormatter::sanitize_line(&o.text);
                if t.is_empty() {
                    None
                } else {
                    Some(OCRLineObservation::new(o.rect, t))
                }
            })
            .collect();
        if cleaned.is_empty() {
            return String::new();
        }

        // 1) Check for matrix / aligned multi-row grid (>= 2 rows × >= 2 aligned columns)
        if let Some(matrix_latex) = Self::try_assemble_matrix(&cleaned) {
            return matrix_latex;
        }

        // 2) Collapse stacked fractions (numerator directly above denominator)
        let collapsed = Self::collapse_fractions(&cleaned);

        // 3) Group remaining items into horizontal math lines, attaching inline super/subscripts
        let mut by_x = collapsed;
        by_x.sort_by(|a, b| a.rect.min_x().total_cmp(&b.rect.min_x()));

        // Check if multiple distinct non-overlapping lines exist (e.g. aligned equations)
        let rows = Self::group_formula_rows(&by_x);
        if rows.len() > 1 {
            let rendered_rows: Vec<String> = rows
                .iter()
                .map(|r| Self::assemble_single_line(r))
                .filter(|s| !s.is_empty())
                .collect();
            if rendered_rows.len() > 1 && rendered_rows.iter().all(|r| r.contains('=')) {
                let body = rendered_rows
                    .iter()
                    .map(|r| r.replacen('=', "&=", 1))
                    .collect::<Vec<_>>()
                    .join(" \\\\ ");
                return format!("\\begin{{aligned}} {body} \\end{{aligned}}");
            }
            return rendered_rows.join(" \\\\ ");
        }

        Self::assemble_single_line(&by_x)
    }

    fn try_assemble_matrix(items: &[OCRLineObservation]) -> Option<String> {
        let mut left_delim: Option<&str> = None;
        let mut right_delim: Option<&str> = None;
        let mut inner: Vec<OCRLineObservation> = Vec::new();

        for item in items {
            match item.text.as_str() {
                "[" | "⎡" | "⎢" | "⎣" => left_delim = Some("["),
                "]" | "⎤" | "⎥" | "⎦" => right_delim = Some("]"),
                "(" | "⎛" | "⎜" | "⎝" => left_delim = Some("("),
                ")" | "⎞" | "⎟" | "⎠" => right_delim = Some(")"),
                _ => inner.push(item.clone()),
            }
        }
        let env = match (left_delim, right_delim) {
            (Some("["), Some("]")) => "bmatrix",
            (Some("("), Some(")")) => "pmatrix",
            _ => return None,
        };
        let rows = OCRTextFormatter::group_into_visual_rows(&inner);
        if rows.len() < 2 || !rows.iter().all(|r| r.len() >= 2) {
            return None;
        }
        let col_count = rows[0].len();
        if !rows.iter().all(|r| r.len() == col_count) {
            return None;
        }
        let body = rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| LatexPostProcessor::heuristic_unicode_to_latex(&c.text))
                    .collect::<Vec<_>>()
                    .join(" & ")
            })
            .collect::<Vec<_>>()
            .join(" \\\\ ");
        Some(format!("\\begin{{{env}}} {body} \\end{{{env}}}"))
    }

    fn collapse_fractions(items: &[OCRLineObservation]) -> Vec<OCRLineObservation> {
        let mut used = vec![false; items.len()];
        let mut result: Vec<OCRLineObservation> = Vec::new();

        // First detect explicit fraction bars (`—`, `─`, `-`, `___`) with item above & below
        for (i, bar) in items.iter().enumerate() {
            if used[i] || !Self::is_fraction_bar(&bar.text, bar.rect) {
                continue;
            }
            let num_idx = Self::find_vertical_partner(items, &used, i, bar.rect, true);
            let den_idx = Self::find_vertical_partner(items, &used, i, bar.rect, false);
            if let (Some(ni), Some(di)) = (num_idx, den_idx) {
                used[i] = true;
                used[ni] = true;
                used[di] = true;
                let num = LatexPostProcessor::heuristic_unicode_to_latex(&items[ni].text);
                let den = LatexPostProcessor::heuristic_unicode_to_latex(&items[di].text);
                let combined = rect_union(rect_union(items[ni].rect, bar.rect), items[di].rect);
                result.push(OCRLineObservation::new(
                    combined,
                    format!("\\frac{{{num}}}{{{den}}}"),
                ));
            }
        }

        // Next detect barless stacked numerator/denominator pairs (when horizontal rule was not OCR'd)
        let mut order: Vec<usize> = (0..items.len()).filter(|&i| !used[i]).collect();
        order.sort_by(|&a, &b| items[b].rect.mid_y().total_cmp(&items[a].rect.mid_y()));
        for &ni in &order {
            if used[ni] {
                continue;
            }
            let top = &items[ni];
            // Only pair short math expressions that sit cleanly above a horizontally aligned denominator
            // while another full-line neighbor exists to the left or right (so normal two-line text is untouched).
            let has_side_anchor = items.iter().enumerate().any(|(k, other)| {
                k != ni
                    && !used[k]
                    && (other.rect.max_x() <= top.rect.min_x() + 0.01
                        || other.rect.min_x() >= top.rect.max_x() - 0.01)
                    && other.rect.mid_y() < top.rect.min_y()
            });
            if !has_side_anchor {
                continue;
            }
            if let Some(di) = Self::find_stacked_denominator(items, &used, ni) {
                used[ni] = true;
                used[di] = true;
                let num = LatexPostProcessor::heuristic_unicode_to_latex(&items[ni].text);
                let den = LatexPostProcessor::heuristic_unicode_to_latex(&items[di].text);
                let combined = rect_union(items[ni].rect, items[di].rect);
                result.push(OCRLineObservation::new(
                    combined,
                    format!("\\frac{{{num}}}{{{den}}}"),
                ));
            }
        }

        for (i, item) in items.iter().enumerate() {
            if !used[i] {
                result.push(item.clone());
            }
        }
        result
    }

    fn is_fraction_bar(text: &str, rect: Rect) -> bool {
        let all_bar = !text.is_empty()
            && text
                .chars()
                .all(|c| matches!(c, '-' | '—' | '–' | '─' | '━' | '_'));
        all_bar && rect.width > rect.height * 1.6
    }

    fn find_vertical_partner(
        items: &[OCRLineObservation],
        used: &[bool],
        bar_idx: usize,
        bar_rect: Rect,
        above: bool,
    ) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (idx, item) in items.iter().enumerate() {
            if idx == bar_idx || used[idx] {
                continue;
            }
            let h_overlap =
                bar_rect.max_x().min(item.rect.max_x()) - bar_rect.min_x().max(item.rect.min_x());
            let min_w = bar_rect.width.min(item.rect.width).max(0.005);
            if h_overlap < min_w * 0.45 {
                continue;
            }
            let dist = if above {
                item.rect.min_y() - bar_rect.max_y()
            } else {
                bar_rect.min_y() - item.rect.max_y()
            };
            if dist >= -item.rect.height * 0.35
                && dist <= item.rect.height * 2.2
                && best.is_none_or(|(_, d)| dist.abs() < d)
            {
                best = Some((idx, dist.abs()));
            }
        }
        best.map(|(i, _)| i)
    }

    fn find_stacked_denominator(
        items: &[OCRLineObservation],
        used: &[bool],
        num_idx: usize,
    ) -> Option<usize> {
        let num = items[num_idx].rect;
        let mut best: Option<(usize, f64)> = None;
        for (idx, item) in items.iter().enumerate() {
            if idx == num_idx || used[idx] {
                continue;
            }
            let h_overlap =
                num.max_x().min(item.rect.max_x()) - num.min_x().max(item.rect.min_x());
            let min_w = num.width.min(item.rect.width).max(0.005);
            if h_overlap < min_w * 0.50 {
                continue;
            }
            let gap = num.min_y() - item.rect.max_y();
            let avg_h = (num.height + item.rect.height) * 0.5;
            if gap > 0.004 && gap <= avg_h * 1.4 && best.is_none_or(|(_, d)| gap < d) {
                best = Some((idx, gap));
            }
        }
        best.map(|(i, _)| i)
    }

    fn group_formula_rows(items: &[OCRLineObservation]) -> Vec<Vec<OCRLineObservation>> {
        if items.is_empty() {
            return Vec::new();
        }
        let mut sorted = items.to_vec();
        sorted.sort_by(|a, b| b.rect.mid_y().total_cmp(&a.rect.mid_y()));
        let mut rows: Vec<(f64, f64, Vec<OCRLineObservation>)> = Vec::new();
        for item in sorted {
            let mut matched = None;
            for (idx, (min_y, max_y, _)) in rows.iter().enumerate() {
                let row_h = (max_y - min_y).max(0.01);
                let overlap = max_y.min(item.rect.max_y()) - min_y.max(item.rect.min_y());
                // Wide vertical band keeps super/subscripts with their main line.
                if overlap >= -row_h * 0.35 {
                    matched = Some(idx);
                    break;
                }
            }
            if let Some(idx) = matched {
                rows[idx].0 = rows[idx].0.min(item.rect.min_y());
                rows[idx].1 = rows[idx].1.max(item.rect.max_y());
                rows[idx].2.push(item);
            } else {
                rows.push((item.rect.min_y(), item.rect.max_y(), vec![item]));
            }
        }
        rows.into_iter()
            .map(|(_, _, mut r)| {
                r.sort_by(|a, b| a.rect.min_x().total_cmp(&b.rect.min_x()));
                r
            })
            .collect()
    }

    fn assemble_single_line(items: &[OCRLineObservation]) -> String {
        if items.is_empty() {
            return String::new();
        }
        let mut sorted = items.to_vec();
        sorted.sort_by(|a, b| a.rect.min_x().total_cmp(&b.rect.min_x()));

        let mut out = String::new();
        let mut prev_base: Option<Rect> = None;

        for item in sorted {
            let tex = LatexPostProcessor::heuristic_unicode_to_latex(&item.text);
            if tex.is_empty() {
                continue;
            }
            if let Some(base) = prev_base {
                let gap_x = item.rect.min_x() - base.max_x();
                let is_smaller = item.rect.height <= base.height * 0.85;
                let near_x = gap_x >= -base.width * 0.25 && gap_x <= base.height * 0.9;
                if is_smaller && near_x {
                    // Vision coordinates: larger Y is higher on screen!
                    let raised = item.rect.mid_y() > base.mid_y() + base.height * 0.22;
                    let lowered = item.rect.mid_y() < base.mid_y() - base.height * 0.22;
                    if raised {
                        if tex.chars().count() == 1 {
                            out.push('^');
                            out.push_str(&tex);
                        } else {
                            out.push_str("^{");
                            out.push_str(&tex);
                            out.push('}');
                        }
                        continue;
                    }
                    if lowered {
                        if tex.chars().count() == 1 {
                            out.push('_');
                            out.push_str(&tex);
                        } else {
                            out.push_str("_{");
                            out.push_str(&tex);
                            out.push('}');
                        }
                        continue;
                    }
                }
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&tex);
            prev_base = Some(item.rect);
        }

        while out.contains("  ") {
            out = out.replace("  ", " ");
        }
        out.trim().to_owned()
    }
}
