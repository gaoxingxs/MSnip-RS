//! Pure-Rust OCR reading-order row clustering, two-column split detection,
//! indentation-preserving & paragraph-merging text formatting, natural
//! paragraph grouping for in-place translation, and one-click redaction
//! sensitive-field detection (dual-pass union + OCR-glitch tolerance +
//! cross-occurrence email echo propagation).
//!
//! 1:1 port of `OCRTextFormatter.swift`.

use std::cmp::Reverse;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::geometry::Rect;
use crate::ocr::rect_union;

/// Single offline OCR recognized text line (`rect` is in Vision normalized
/// bottom-left coordinates `0.0..=1.0`).
#[derive(Debug, Clone, PartialEq)]
pub struct OCRLineObservation {
    pub rect: Rect,
    pub text: String,
}

impl OCRLineObservation {
    pub fn new(rect: Rect, text: impl Into<String>) -> Self {
        Self {
            rect,
            text: text.into(),
        }
    }
}

/// OCR text output formatting mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum OCRLayoutMode {
    /// Keep visual line breaks and reconstruct code/list indentation.
    #[default]
    PreserveLines,
    /// Smart paragraph merging and two-column reading-order reconstruction.
    MergeParagraphs,
}

impl OCRLayoutMode {
    pub const ALL: [Self; 2] = [Self::PreserveLines, Self::MergeParagraphs];
}

/// Pure-Rust reading-order sorter, two-column detector, indentation restorer,
/// and CJK/Latin smart paragraph merger.
pub struct OCRTextFormatter;

impl OCRTextFormatter {
    /// Strips zero-width invisible characters (`U+200B..=U+200D`, `U+FEFF`)
    /// and trims surrounding whitespace/newlines.
    pub fn sanitize_line(raw: &str) -> String {
        let filtered: String = raw
            .chars()
            .filter(|&c| {
                let v = c as u32;
                !((0x200B..=0x200D).contains(&v) || v == 0xFEFF)
            })
            .collect();
        filtered.trim().to_owned()
    }

    /// Clusters unordered observations into visual rows by vertical overlap,
    /// sorted top-to-bottom (`mid_y` descending in Vision coords) and
    /// left-to-right (`min_x` ascending) within each row.
    pub fn group_into_visual_rows(items: &[OCRLineObservation]) -> Vec<Vec<OCRLineObservation>> {
        let mut cleaned: Vec<OCRLineObservation> = items
            .iter()
            .filter_map(|item| {
                let s = Self::sanitize_line(&item.text);
                if s.is_empty() {
                    None
                } else {
                    Some(OCRLineObservation::new(item.rect, s))
                }
            })
            .collect();
        if cleaned.is_empty() {
            return Vec::new();
        }

        cleaned.sort_by(|a, b| {
            if (a.rect.mid_y() - b.rect.mid_y()).abs() > 0.005 {
                b.rect.mid_y().total_cmp(&a.rect.mid_y())
            } else {
                a.rect.min_x().total_cmp(&b.rect.min_x())
            }
        });

        struct RowBucket {
            items: Vec<OCRLineObservation>,
            min_y: f64,
            max_y: f64,
        }
        impl RowBucket {
            fn mid_y(&self) -> f64 {
                (self.min_y + self.max_y) * 0.5
            }
            fn height(&self) -> f64 {
                (self.max_y - self.min_y).max(0.004)
            }
        }

        let mut buckets: Vec<RowBucket> = Vec::new();
        for item in cleaned {
            let mut best_idx: Option<usize> = None;
            let mut best_score = 0.0f64;
            let start_idx = buckets.len().saturating_sub(3);
            for (idx, b) in buckets.iter().enumerate().skip(start_idx) {
                let overlap = b.max_y.min(item.rect.max_y()) - b.min_y.max(item.rect.min_y());
                let min_h = b.height().min(item.rect.height).max(0.004);
                let overlap_ratio = overlap / min_h;
                let center_delta = (b.mid_y() - item.rect.mid_y()).abs();
                if overlap_ratio >= 0.42 || center_delta <= min_h * 0.40 {
                    let score = overlap_ratio - center_delta;
                    if best_idx.is_none() || score > best_score {
                        best_idx = Some(idx);
                        best_score = score;
                    }
                }
            }
            if let Some(idx) = best_idx {
                buckets[idx].min_y = buckets[idx].min_y.min(item.rect.min_y());
                buckets[idx].max_y = buckets[idx].max_y.max(item.rect.max_y());
                buckets[idx].items.push(item);
            } else {
                let min_y = item.rect.min_y();
                let max_y = item.rect.max_y();
                buckets.push(RowBucket {
                    items: vec![item],
                    min_y,
                    max_y,
                });
            }
        }

        buckets.sort_by(|a, b| b.mid_y().total_cmp(&a.mid_y()));
        buckets
            .into_iter()
            .map(|mut b| {
                b.items
                    .sort_by(|a, b| a.rect.min_x().total_cmp(&b.rect.min_x()));
                b.items
            })
            .collect()
    }

    /// Formats OCR observations according to `mode`.
    pub fn format(items: &[OCRLineObservation], mode: OCRLayoutMode) -> String {
        let cleaned: Vec<OCRLineObservation> = items
            .iter()
            .filter_map(|item| {
                let s = Self::sanitize_line(&item.text);
                if s.is_empty() {
                    None
                } else {
                    Some(OCRLineObservation::new(item.rect, s))
                }
            })
            .collect();
        if cleaned.is_empty() {
            return String::new();
        }

        if mode == OCRLayoutMode::MergeParagraphs
            && let Some((left, right)) = Self::detect_two_column_split(&cleaned)
        {
            let left_str = Self::format_single_region(&left, mode);
            let right_str = Self::format_single_region(&right, mode);
            let parts: Vec<&str> = [left_str.as_str(), right_str.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            return parts.join("\n\n");
        }
        Self::format_single_region(&cleaned, mode)
    }

    fn format_single_region(items: &[OCRLineObservation], mode: OCRLayoutMode) -> String {
        let rows = Self::group_into_visual_rows(items);
        if rows.is_empty() {
            return String::new();
        }

        struct MergedRow {
            min_x: f64,
            max_x: f64,
            min_y: f64,
            max_y: f64,
            text: String,
        }
        impl MergedRow {
            fn height(&self) -> f64 {
                (self.max_y - self.min_y).max(0.005)
            }
        }

        let visual_rows: Vec<MergedRow> = rows
            .into_iter()
            .map(|segs| {
                let mut line_text = String::new();
                for (idx, seg) in segs.iter().enumerate() {
                    if idx == 0 {
                        line_text.push_str(&seg.text);
                    } else {
                        let gap_x = seg.rect.min_x() - segs[idx - 1].rect.max_x();
                        let sep = if gap_x > seg.rect.height * 1.45 {
                            "    "
                        } else {
                            Self::smart_inline_joiner(&line_text, &seg.text)
                        };
                        line_text.push_str(sep);
                        line_text.push_str(&seg.text);
                    }
                }
                let min_x = segs
                    .iter()
                    .map(|s| s.rect.min_x())
                    .fold(f64::INFINITY, f64::min);
                let max_x = segs
                    .iter()
                    .map(|s| s.rect.max_x())
                    .fold(f64::NEG_INFINITY, f64::max);
                let min_y = segs
                    .iter()
                    .map(|s| s.rect.min_y())
                    .fold(f64::INFINITY, f64::min);
                let max_y = segs
                    .iter()
                    .map(|s| s.rect.max_y())
                    .fold(f64::NEG_INFINITY, f64::max);
                MergedRow {
                    min_x,
                    max_x,
                    min_y,
                    max_y,
                    text: line_text,
                }
            })
            .collect();

        if mode == OCRLayoutMode::PreserveLines {
            let tuples: Vec<(f64, f64, &str)> = visual_rows
                .iter()
                .map(|r| (r.min_x, r.height(), r.text.as_str()))
                .collect();
            return Self::format_preserved_lines_with_indentation(&tuples);
        }

        let right_edge_ref = visual_rows
            .iter()
            .map(|r| r.max_x)
            .fold(f64::NEG_INFINITY, f64::max);
        let left_edge_ref = visual_rows
            .iter()
            .map(|r| r.min_x)
            .fold(f64::INFINITY, f64::min);
        let span_w = (right_edge_ref - left_edge_ref).max(0.1);

        let mut paragraphs: Vec<String> = vec![visual_rows[0].text.clone()];
        for i in 1..visual_rows.len() {
            let prev = &visual_rows[i - 1];
            let curr = &visual_rows[i];
            let vertical_gap = prev.min_y - curr.max_y;
            let avg_h = (prev.height() + curr.height()) * 0.5;

            let large_vertical_gap = vertical_gap > avg_h * 0.85;
            let prev_short_tail = (right_edge_ref - prev.max_x) > span_w * 0.22;
            let curr_indented_or_list = (curr.min_x - left_edge_ref) > span_w * 0.06
                || Self::is_list_or_heading_prefix(&curr.text);
            let prev_terminal_punct = Self::ends_with_sentence_stop(&prev.text);

            if large_vertical_gap
                || Self::is_list_or_heading_prefix(&curr.text)
                || (prev_short_tail && (prev_terminal_punct || curr_indented_or_list))
            {
                paragraphs.push(curr.text.clone());
            } else {
                Self::append_joined_line(&curr.text, &mut paragraphs);
            }
        }
        paragraphs.join("\n\n")
    }

    fn format_preserved_lines_with_indentation(rows: &[(f64, f64, &str)]) -> String {
        if rows.len() < 2 {
            return rows.first().map(|r| r.2.to_owned()).unwrap_or_default();
        }
        let mut sorted_h: Vec<f64> = rows.iter().map(|r| r.1).collect();
        sorted_h.sort_by(|a, b| a.total_cmp(b));
        let med_h = sorted_h[sorted_h.len() / 2].max(0.008);
        let base_left = rows.iter().map(|r| r.0).fold(f64::INFINITY, f64::min);
        let char_unit = med_h * 0.52;

        let indented_count = rows
            .iter()
            .filter(|r| (r.0 - base_left) > char_unit * 1.6)
            .count();
        if indented_count == 0 || indented_count == rows.len() {
            return rows.iter().map(|r| r.2).collect::<Vec<_>>().join("\n");
        }

        rows.iter()
            .map(|r| {
                let delta = r.0 - base_left;
                if delta <= char_unit * 1.35 {
                    r.2.to_owned()
                } else {
                    let spaces = ((delta / char_unit).round() as usize).clamp(2, 24);
                    format!("{}{}", " ".repeat(spaces), r.2)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn detect_two_column_split(
        items: &[OCRLineObservation],
    ) -> Option<(Vec<OCRLineObservation>, Vec<OCRLineObservation>)> {
        if items.len() < 6 {
            return None;
        }
        // Probe from 0.38 through 0.62 step 0.04
        for step in 0..=6 {
            let probe = 0.38 + (step as f64) * 0.04;
            let gutter_min = probe - 0.018;
            let gutter_max = probe + 0.018;
            if items
                .iter()
                .any(|o| o.rect.min_x() < gutter_min && o.rect.max_x() > gutter_max)
            {
                continue;
            }
            let left: Vec<OCRLineObservation> = items
                .iter()
                .filter(|o| o.rect.max_x() <= gutter_max)
                .cloned()
                .collect();
            let right: Vec<OCRLineObservation> = items
                .iter()
                .filter(|o| o.rect.min_x() >= gutter_min)
                .cloned()
                .collect();
            if left.len() < 3 || right.len() < 3 {
                continue;
            }
            let left_top = left
                .iter()
                .map(|o| o.rect.max_y())
                .fold(f64::NEG_INFINITY, f64::max);
            let left_bot = left
                .iter()
                .map(|o| o.rect.min_y())
                .fold(f64::INFINITY, f64::min);
            let right_top = right
                .iter()
                .map(|o| o.rect.max_y())
                .fold(f64::NEG_INFINITY, f64::max);
            let right_bot = right
                .iter()
                .map(|o| o.rect.min_y())
                .fold(f64::INFINITY, f64::min);
            let vert_overlap = left_top.min(right_top) - left_bot.max(right_bot);
            if vert_overlap > 0.18 {
                return Some((left, right));
            }
        }
        None
    }

    /// Merges raw multi-line plain transcript text into CJK/Latin smart paragraphs.
    pub fn merge_transcript_lines(transcript: &str) -> String {
        let raw_lines: Vec<&str> = transcript.split('\n').collect();
        let non_empty: Vec<String> = raw_lines
            .iter()
            .map(|l| Self::sanitize_line(l))
            .filter(|s| !s.is_empty())
            .collect();
        if non_empty.is_empty() {
            return String::new();
        }
        let max_vis_len = non_empty
            .iter()
            .map(|s| Self::visual_width(s))
            .max()
            .unwrap_or(12)
            .max(12);

        let mut paragraphs: Vec<String> = Vec::new();
        let mut prev_was_blank = true;
        let mut prev_vis_len = 0usize;

        for raw in raw_lines {
            let line = Self::sanitize_line(raw);
            if line.is_empty() {
                prev_was_blank = true;
                continue;
            }
            let cur_vis_len = Self::visual_width(&line);
            let last_para = paragraphs.last().map(String::as_str).unwrap_or("");
            let prev_stopped_short =
                Self::ends_with_sentence_stop(last_para) && prev_vis_len * 100 < max_vis_len * 80;

            if prev_was_blank
                || paragraphs.is_empty()
                || Self::is_list_or_heading_prefix(&line)
                || prev_stopped_short
            {
                paragraphs.push(line);
            } else {
                Self::append_joined_line(&line, &mut paragraphs);
            }
            prev_was_blank = false;
            prev_vis_len = cur_vis_len;
        }
        paragraphs.join("\n\n")
    }

    fn append_joined_line(line: &str, paragraphs: &mut Vec<String>) {
        let Some(last) = paragraphs.last_mut() else {
            paragraphs.push(line.to_owned());
            return;
        };
        if last.ends_with('-')
            && !last.ends_with("--")
            && line.chars().next().is_some_and(char::is_lowercase)
        {
            last.pop();
            last.push_str(line);
        } else {
            let joiner = Self::smart_inline_joiner(last, line);
            last.push_str(joiner);
            last.push_str(line);
        }
    }

    pub fn visual_width(s: &str) -> usize {
        s.chars()
            .map(|c| if Self::is_cjk_or_fullwidth(c) { 2 } else { 1 })
            .sum()
    }

    /// Seamless join for CJK/fullwidth characters and adjacent brackets/punctuation;
    /// single ASCII space between Latin words and numbers.
    pub fn smart_inline_joiner(left: &str, right: &str) -> &'static str {
        let (Some(lc), Some(rc)) = (left.chars().last(), right.chars().next()) else {
            return "";
        };
        if Self::is_cjk_or_fullwidth(lc) || Self::is_cjk_or_fullwidth(rc) {
            return "";
        }
        if "([{/\\@#“‘".contains(lc) || ")]},.;:!?%”’".contains(rc) {
            return "";
        }
        " "
    }

    pub fn is_cjk_or_fullwidth(c: char) -> bool {
        let v = c as u32;
        (0x2E80..=0x9FFF).contains(&v)
            || (0xF900..=0xFAFF).contains(&v)
            || (0x3000..=0x303F).contains(&v)
            || (0xFF00..=0xFFEF).contains(&v)
    }

    fn ends_with_sentence_stop(s: &str) -> bool {
        s.chars()
            .last()
            .is_some_and(|c| "。！？；：.!?;:".contains(c))
    }

    fn is_list_or_heading_prefix(s: &str) -> bool {
        const PREFIXES: [&str; 13] = [
            "- ", "* ", "• ", "· ", "# ", "## ", "1.", "2.", "3.", "4.", "①", "②", "③",
        ];
        PREFIXES.iter().any(|p| s.starts_with(p))
    }
}

// ============================================================================
// Natural Paragraph Grouper (for in-place translation layout)
// ============================================================================

/// Aggregated paragraph block in Vision normalized bottom-left coordinates (`0..1`).
#[derive(Debug, Clone, PartialEq)]
pub struct OCRParagraphBlock {
    pub rect: Rect,
    pub text: String,
    pub line_count: usize,
    pub avg_line_height: f64,
}

impl OCRParagraphBlock {
    pub fn new(rect: Rect, text: impl Into<String>, line_count: usize, avg_line_height: f64) -> Self {
        Self {
            rect,
            text: text.into(),
            line_count,
            avg_line_height,
        }
    }
}

/// Groups vertically adjacent, same-column visual lines into natural paragraphs
/// while splitting wide-gap inline UI elements (buttons/table columns) and list items.
pub struct OCRParagraphGrouper;

impl OCRParagraphGrouper {
    pub fn group(observations: &[OCRLineObservation]) -> Vec<OCRParagraphBlock> {
        let visual_rows = OCRTextFormatter::group_into_visual_rows(observations);
        if visual_rows.is_empty() {
            return Vec::new();
        }

        struct SegLine {
            rect: Rect,
            text: String,
        }
        let mut lines: Vec<SegLine> = Vec::new();
        for row in visual_rows {
            let mut cur_box: Option<Rect> = None;
            let mut cur_text = String::new();
            for obs in row {
                let t = OCRTextFormatter::sanitize_line(&obs.text);
                if t.is_empty() {
                    continue;
                }
                if let Some(prev) = cur_box {
                    let gap_x = obs.rect.min_x() - prev.max_x();
                    let ref_h = prev.height.min(obs.rect.height).max(0.008);
                    if gap_x > (ref_h * 2.4).max(0.06) {
                        lines.push(SegLine {
                            rect: prev,
                            text: std::mem::take(&mut cur_text),
                        });
                        cur_box = Some(obs.rect);
                        cur_text = t;
                    } else {
                        cur_box = Some(rect_union(prev, obs.rect));
                        cur_text.push_str(OCRTextFormatter::smart_inline_joiner(&cur_text, &t));
                        cur_text.push_str(&t);
                    }
                } else {
                    cur_box = Some(obs.rect);
                    cur_text = t;
                }
            }
            if let Some(b) = cur_box
                && !cur_text.is_empty()
            {
                lines.push(SegLine {
                    rect: b,
                    text: cur_text,
                });
            }
        }
        if lines.is_empty() {
            return Vec::new();
        }

        struct Builder {
            rect: Rect,
            text: String,
            line_count: usize,
            height_sum: f64,
            last_box: Rect,
        }
        impl Builder {
            fn avg_h(&self) -> f64 {
                self.height_sum / (self.line_count.max(1) as f64)
            }
        }

        let mut blocks: Vec<Builder> = Vec::new();
        for line in lines {
            let mut match_idx: Option<usize> = None;
            let start = blocks.len().saturating_sub(6);
            for idx in (start..blocks.len()).rev() {
                let b = &blocks[idx];
                let avg_h = (b.avg_h() + line.rect.height) * 0.5;
                let v_gap = b.last_box.min_y() - line.rect.max_y();
                if v_gap < -avg_h * 0.25 || v_gap > avg_h * 0.85 {
                    continue;
                }
                let h_ratio = b.avg_h().max(line.rect.height)
                    / b.avg_h().min(line.rect.height).max(0.002);
                if h_ratio > 1.38 {
                    continue;
                }
                let h_overlap = b.rect.max_x().min(line.rect.max_x())
                    - b.rect.min_x().max(line.rect.min_x());
                if h_overlap <= b.rect.width.min(line.rect.width) * 0.32 {
                    continue;
                }
                let max_left_drift = (avg_h * 2.2).max(0.045);
                if (b.rect.min_x() - line.rect.min_x()).abs() > max_left_drift
                    || (b.last_box.min_x() - line.rect.min_x()).abs() > max_left_drift
                {
                    continue;
                }
                if Self::is_list_prefix(&line.text) {
                    continue;
                }
                if b.last_box.width < b.rect.width * 0.72 && Self::ends_with_stop(&b.text) {
                    continue;
                }
                let candidate_box = rect_union(b.rect, line.rect);
                let overlaps_other = blocks.iter().enumerate().any(|(j, other)| {
                    if j == idx {
                        return false;
                    }
                    candidate_box
                        .intersection(other.rect)
                        .is_some_and(|i| i.width > 0.002 && i.height > 0.002)
                });
                if overlaps_other {
                    continue;
                }
                match_idx = Some(idx);
                break;
            }

            if let Some(idx) = match_idx {
                let prev_text = &blocks[idx].text;
                let joined = if prev_text.ends_with('-')
                    && !prev_text.ends_with("--")
                    && line.text.chars().next().is_some_and(char::is_lowercase)
                {
                    let mut s = prev_text.clone();
                    s.pop();
                    s.push_str(&line.text);
                    s
                } else {
                    format!(
                        "{}{}{}",
                        prev_text,
                        OCRTextFormatter::smart_inline_joiner(prev_text, &line.text),
                        line.text
                    )
                };
                blocks[idx].text = joined;
                blocks[idx].rect = rect_union(blocks[idx].rect, line.rect);
                blocks[idx].last_box = line.rect;
                blocks[idx].line_count += 1;
                blocks[idx].height_sum += line.rect.height;
            } else {
                blocks.push(Builder {
                    rect: line.rect,
                    text: line.text,
                    line_count: 1,
                    height_sum: line.rect.height,
                    last_box: line.rect,
                });
            }
        }

        blocks
            .into_iter()
            .map(|b| {
                let avg_h = b.avg_h();
                OCRParagraphBlock::new(b.rect, b.text, b.line_count, avg_h)
            })
            .collect()
    }

    fn ends_with_stop(s: &str) -> bool {
        s.chars()
            .last()
            .is_some_and(|c| "。！？.!?;；".contains(c))
    }

    fn is_list_prefix(s: &str) -> bool {
        const PREFIXES: [&str; 19] = [
            "- ", "* ", "> ", "•", "·", "◦", "▪", "▸", "‣", "✓", "✗", "# ", "## ", "### ", "①",
            "②", "③", "④", "⑤",
        ];
        if PREFIXES.iter().any(|p| s.starts_with(p)) {
            return true;
        }
        let mut chars = s.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if first == '#' {
            if chars.next().is_some_and(|c| c.is_ascii_digit()) {
                return true;
            }
            return false;
        }
        if first.is_ascii_digit() {
            let mut digits = 1usize;
            for c in chars {
                if digits < 3 && c.is_ascii_digit() {
                    digits += 1;
                    continue;
                }
                return ".、)）".contains(c);
            }
        }
        false
    }
}

// ============================================================================
// Sensitive Privacy Field Detector (One-Click Redaction / "一键打码")
// ============================================================================

/// Category of detected sensitive text for one-click redaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SensitiveMatchKind {
    ApiKey,
    Email,
    Phone,
    IdCard,
    Ipv4,
    BankCard,
}

/// Sensitive substring match within a single OCR line (byte offset range).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensitiveTextMatch {
    pub kind: SensitiveMatchKind,
    pub range: Range<usize>,
    pub matched_text: String,
}

impl SensitiveTextMatch {
    pub fn new(
        kind: SensitiveMatchKind,
        range: Range<usize>,
        matched_text: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            range,
            matched_text: matched_text.into(),
        }
    }
}

/// Sensitive redaction target combining normalized Vision rect (`0..1`) and metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct SensitiveBoxMatch {
    pub kind: SensitiveMatchKind,
    pub rect: Rect,
    pub matched_text: String,
}

impl SensitiveBoxMatch {
    pub fn new(kind: SensitiveMatchKind, rect: Rect, matched_text: impl Into<String>) -> Self {
        Self {
            kind,
            rect,
            matched_text: matched_text.into(),
        }
    }
}

/// Pure-Rust zero-dependency offline privacy detector for API Keys / JWT / Emails
/// (tolerating `@` misread as `0`/`O`/`Q`/`©`/`®` or spaced `@`) / Chinese mobile
/// numbers / 18-digit ID cards / IPv4 / Bank cards, plus cross-occurrence email
/// propagation (`secret_cores` / `echoes`) and dual-pass box merging.
pub struct SensitiveTextDetector;

impl SensitiveTextDetector {
    const KNOWN_EMAIL_DOMAINS: [&'static str; 16] = [
        "googlemail",
        "protonmail",
        "outlook",
        "hotmail",
        "foxmail",
        "icloud",
        "aliyun",
        "proton",
        "gmail",
        "yahoo",
        "yeah",
        "sina",
        "sohu",
        "163",
        "126",
        "qq",
    ];
    const KNOWN_EMAIL_TLDS: [&'static str; 4] = ["com", "cn", "net", "me"];

    /// Scans a single line for all sensitive substrings, deduplicating and merging
    /// overlapping ranges in left-to-right order (high-priority rules win ties).
    pub fn detect(text: &str) -> Vec<SensitiveTextMatch> {
        if text.chars().count() < 6 {
            return Vec::new();
        }
        let mut raw_matches: Vec<(usize, SensitiveTextMatch)> = Vec::new();

        // Priority order mirrors Swift: ApiKey(0), Email(1), MisreadEmail(2), IdCard(3), BankCard(4), Phone(5), Ipv4(6)
        for r in scan_api_keys(text) {
            raw_matches.push((0, SensitiveTextMatch::new(SensitiveMatchKind::ApiKey, r.clone(), &text[r])));
        }
        for r in scan_standard_emails(text) {
            raw_matches.push((1, SensitiveTextMatch::new(SensitiveMatchKind::Email, r.clone(), &text[r])));
        }
        for (r, _) in scan_misread_emails(text) {
            raw_matches.push((2, SensitiveTextMatch::new(SensitiveMatchKind::Email, r.clone(), &text[r])));
        }
        for r in scan_id_cards(text) {
            raw_matches.push((3, SensitiveTextMatch::new(SensitiveMatchKind::IdCard, r.clone(), &text[r])));
        }
        for r in scan_bank_cards(text) {
            raw_matches.push((4, SensitiveTextMatch::new(SensitiveMatchKind::BankCard, r.clone(), &text[r])));
        }
        for r in scan_phones(text) {
            raw_matches.push((5, SensitiveTextMatch::new(SensitiveMatchKind::Phone, r.clone(), &text[r])));
        }
        for r in scan_ipv4(text) {
            raw_matches.push((6, SensitiveTextMatch::new(SensitiveMatchKind::Ipv4, r.clone(), &text[r])));
        }

        if raw_matches.is_empty() {
            return Vec::new();
        }
        raw_matches.sort_by_key(|(prio, m)| (m.range.start, Reverse(m.range.end), *prio));

        let mut merged: Vec<SensitiveTextMatch> = Vec::new();
        for (_, m) in raw_matches {
            if let Some(last) = merged.last_mut()
                && m.range.start < last.range.end
            {
                if m.range.end > last.range.end {
                    let combined = last.range.start..m.range.end;
                    last.matched_text = text[combined.clone()].to_owned();
                    last.range = combined;
                }
            } else {
                merged.push(m);
            }
        }
        merged
    }

    /// Extracts distinctive email username cores (before `@` or misread `@`) so
    /// other misread occurrences of the same email elsewhere in the screenshot
    /// are also redacted.
    pub fn secret_cores(matches: &[SensitiveTextMatch]) -> Vec<String> {
        let mut cores: Vec<String> = Vec::new();
        for m in matches {
            if m.kind != SensitiveMatchKind::Email {
                continue;
            }
            if let Some(core) = extract_email_core(&m.matched_text) {
                let len = core.chars().count();
                let has_digit = core.chars().any(|c| c.is_ascii_digit());
                if len >= 5
                    && (has_digit || len >= 8)
                    && !cores.iter().any(|c| c.eq_ignore_ascii_case(&core))
                {
                    cores.push(core);
                }
            }
        }
        cores
    }

    /// Finds additional occurrences of previously discovered email username `cores`
    /// in `text` (either followed by an email-like domain suffix, or standalone if
    /// the core contains digits), excluding ranges already covered by `excluding`.
    pub fn echoes(
        cores: &[String],
        text: &str,
        excluding: &[SensitiveTextMatch],
    ) -> Vec<Range<usize>> {
        let mut found: Vec<Range<usize>> = Vec::new();
        let char_indices: Vec<(usize, char)> = text.char_indices().collect();

        for core in cores {
            let core_lower = core.to_ascii_lowercase();
            let core_chars: Vec<char> = core_lower.chars().collect();
            if core_chars.is_empty() {
                continue;
            }
            let has_digit = core.chars().any(|c| c.is_ascii_digit());

            let mut idx = 0usize;
            while idx + core_chars.len() <= char_indices.len() {
                let start_byte = char_indices[idx].0;
                // Lookbehind: previous char must NOT be an echo word char
                if idx > 0 && is_echo_word_char(char_indices[idx - 1].1) {
                    idx += 1;
                    continue;
                }
                // Case-insensitive match of `core`
                let mut matched = true;
                for (k, &cc) in core_chars.iter().enumerate() {
                    if char_indices[idx + k].1.to_ascii_lowercase() != cc {
                        matched = false;
                        break;
                    }
                }
                if !matched {
                    idx += 1;
                    continue;
                }

                // Extend greedily through echo word chars to check (?!word) boundary
                let after_core_idx = idx + core_chars.len();
                let mut end_idx = after_core_idx;
                while end_idx < char_indices.len() && is_echo_word_char(char_indices[end_idx].1) {
                    end_idx += 1;
                }
                let end_byte = if end_idx < char_indices.len() {
                    char_indices[end_idx].0
                } else {
                    text.len()
                };
                let after_core_byte = if after_core_idx < char_indices.len() {
                    char_indices[after_core_idx].0
                } else {
                    text.len()
                };

                let tail = &text[after_core_byte..end_byte];
                let valid = if tail.is_empty() {
                    has_digit
                } else {
                    has_dot_tld_suffix(tail)
                };

                if valid {
                    let token = start_byte..end_byte;
                    let overlaps_ex = excluding
                        .iter()
                        .any(|h| ranges_overlap(&h.range, &token));
                    let overlaps_found = found.iter().any(|r| ranges_overlap(r, &token));
                    if !overlaps_ex && !overlaps_found {
                        found.push(token);
                    }
                    idx = end_idx.max(idx + 1);
                } else {
                    idx += 1;
                }
            }
        }
        found
    }

    /// Merges overlapping boxes from multiple OCR passes whenever intersection
    /// area is at least 40% of the smaller box's area.
    pub fn merge_boxes(boxes: &[Rect]) -> Vec<Rect> {
        let mut merged: Vec<Rect> = Vec::new();
        for &box_rect in boxes {
            let mut current = box_rect;
            loop {
                let mut changed = false;
                for i in 0..merged.len() {
                    let other = merged[i];
                    let smaller = (current.width * current.height).min(other.width * other.height);
                    if let Some(inter) = current.intersection(other)
                        && smaller > 0.0
                        && inter.width * inter.height >= smaller * 0.4
                    {
                        current = rect_union(current, other);
                        merged.remove(i);
                        changed = true;
                        break;
                    }
                }
                if !changed {
                    break;
                }
            }
            merged.push(current);
        }
        merged
    }

    /// Runs the full dual-pass sensitive detection pipeline over original +
    /// enhanced OCR observations:
    /// 1. Takes the union of detections across both passes;
    /// 2. Propagates clean email username cores across all lines via `echoes`;
    /// 3. Estimates tight substring bounding boxes (mapping enhanced rects via
    ///    `map_enhanced`) and merges overlapping boxes.
    pub fn detect_sensitive_boxes_dual_pass<F>(
        original_obs: &[OCRLineObservation],
        enhanced_obs: &[OCRLineObservation],
        map_enhanced: F,
    ) -> Vec<SensitiveBoxMatch>
    where
        F: Fn(Rect) -> Rect,
    {
        let mut lines: Vec<(&OCRLineObservation, bool)> =
            Vec::with_capacity(original_obs.len() + enhanced_obs.len());
        for obs in enhanced_obs {
            lines.push((obs, true));
        }
        for obs in original_obs {
            lines.push((obs, false));
        }

        let per_line_hits: Vec<Vec<SensitiveTextMatch>> =
            lines.iter().map(|(o, _)| Self::detect(&o.text)).collect();
        let all_hits: Vec<SensitiveTextMatch> = per_line_hits
            .iter()
            .flat_map(|v| v.iter().cloned())
            .collect();
        let cores = Self::secret_cores(&all_hits);

        let mut raw_box_matches: Vec<SensitiveBoxMatch> = Vec::new();
        for (i, (obs, is_enhanced)) in lines.iter().enumerate() {
            let mut entries: Vec<(SensitiveMatchKind, Range<usize>)> = Vec::new();
            for echo in Self::echoes(&cores, &obs.text, &per_line_hits[i]) {
                entries.push((SensitiveMatchKind::Email, echo));
            }
            for hit in &per_line_hits[i] {
                entries.push((hit.kind, hit.range.clone()));
            }
            for (kind, range) in entries {
                let sub = estimate_substring_rect(obs.rect, &obs.text, &range);
                let norm = if *is_enhanced { map_enhanced(sub) } else { sub };
                if norm.width > 0.002 && norm.height > 0.002 {
                    raw_box_matches.push(SensitiveBoxMatch::new(
                        kind,
                        norm,
                        obs.text[range].to_owned(),
                    ));
                }
            }
        }

        // Merge overlapping box matches while preserving metadata of the primary match
        let mut merged: Vec<SensitiveBoxMatch> = Vec::new();
        for item in raw_box_matches {
            let mut current = item;
            loop {
                let mut changed = false;
                for i in 0..merged.len() {
                    let other_rect = merged[i].rect;
                    let smaller = (current.rect.width * current.rect.height)
                        .min(other_rect.width * other_rect.height);
                    if let Some(inter) = current.rect.intersection(other_rect)
                        && smaller > 0.0
                        && inter.width * inter.height >= smaller * 0.4
                    {
                        current.rect = rect_union(current.rect, other_rect);
                        if merged[i].matched_text.len() > current.matched_text.len() {
                            current.matched_text = merged[i].matched_text.clone();
                            current.kind = merged[i].kind;
                        }
                        merged.remove(i);
                        changed = true;
                        break;
                    }
                }
                if !changed {
                    break;
                }
            }
            merged.push(current);
        }
        merged
    }

    /// Convenience wrapper returning only the merged normalized `Rect` masks.
    pub fn detect_sensitive_rects_dual_pass<F>(
        original_obs: &[OCRLineObservation],
        enhanced_obs: &[OCRLineObservation],
        map_enhanced: F,
    ) -> Vec<Rect>
    where
        F: Fn(Rect) -> Rect,
    {
        Self::detect_sensitive_boxes_dual_pass(original_obs, enhanced_obs, map_enhanced)
            .into_iter()
            .map(|m| m.rect)
            .collect()
    }
}

// ============================================================================
// Pure-Rust sensitive pattern scanners (exact parity with Swift regex rules)
// ============================================================================

fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_ascii_email_local(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

fn is_ascii_domain_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn is_echo_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '.' | '_' | '%' | '+' | '@' | '＠' | '©' | '®' | '-')
}

fn has_dot_tld_suffix(tail: &str) -> bool {
    let bytes = tail.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'.' && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_alphabetic()
            && bytes[i + 2].is_ascii_alphabetic()
        {
            return true;
        }
    }
    false
}

fn prev_char(s: &str, byte_pos: usize) -> Option<char> {
    s[..byte_pos].chars().next_back()
}

fn next_char(s: &str, byte_pos: usize) -> Option<char> {
    s[byte_pos..].chars().next()
}

fn starts_with_ci(bytes: &[u8], pos: usize, pat: &[u8]) -> bool {
    bytes
        .get(pos..pos + pat.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(pat))
}

fn scan_api_keys(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        // Word boundary before match
        if i > 0 && prev_char(text, i).is_some_and(is_word_char) {
            i += 1;
            continue;
        }

        let matched_end: Option<usize> = if starts_with_ci(bytes, i, b"sk-") {
            let mut p = i + 3;
            for sub in [b"proj-".as_slice(), b"ant-", b"live-", b"test-"] {
                if starts_with_ci(bytes, p, sub) {
                    p += sub.len();
                    break;
                }
            }
            let body_start = p;
            while p < bytes.len()
                && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] == b'-')
            {
                p += 1;
            }
            (p - body_start >= 14).then_some(p)
        } else if starts_with_ci(bytes, i, b"gh")
            && i + 3 < bytes.len()
            && matches!(bytes[i + 2].to_ascii_lowercase(), b'p' | b'o' | b'u' | b's' | b'r')
            && bytes[i + 3] == b'_'
        {
            let mut p = i + 4;
            let body_start = p;
            while p < bytes.len() && bytes[p].is_ascii_alphanumeric() {
                p += 1;
            }
            (p - body_start >= 18).then_some(p)
        } else if starts_with_ci(bytes, i, b"akia") {
            let p = i + 4;
            if bytes
                .get(p..p + 16)
                .is_some_and(|s| s.iter().all(|b| b.is_ascii_alphanumeric()))
            {
                Some(p + 16)
            } else {
                None
            }
        } else if starts_with_ci(bytes, i, b"aiza") {
            let mut p = i + 4;
            let body_start = p;
            while p < bytes.len()
                && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] == b'-')
            {
                p += 1;
            }
            (p - body_start >= 28).then_some(p)
        } else if starts_with_ci(bytes, i, b"xox")
            && i + 4 < bytes.len()
            && matches!(bytes[i + 3].to_ascii_lowercase(), b'b' | b'a' | b'p' | b'r' | b's')
            && bytes[i + 4] == b'-'
        {
            let mut p = i + 5;
            let body_start = p;
            while p < bytes.len() && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'-') {
                p += 1;
            }
            (p - body_start >= 10).then_some(p)
        } else if starts_with_ci(bytes, i, b"bearer") {
            let mut p = i + 6;
            let ws_start = p;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p > ws_start {
                let tok_start = p;
                while p < bytes.len()
                    && (bytes[p].is_ascii_alphanumeric()
                        || matches!(bytes[p], b'.' | b'_' | b'-'))
                {
                    p += 1;
                }
                (p - tok_start >= 16).then_some(p)
            } else {
                None
            }
        } else if starts_with_ci(bytes, i, b"eyj") {
            let mut p = i + 3;
            let s1 = p;
            while p < bytes.len()
                && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] == b'-')
            {
                p += 1;
            }
            if p - s1 >= 10 && bytes.get(p) == Some(&b'.') {
                p += 1;
                let s2 = p;
                while p < bytes.len()
                    && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'_' || bytes[p] == b'-')
                {
                    p += 1;
                }
                if p - s2 >= 10 && bytes.get(p) == Some(&b'.') {
                    p += 1;
                    let s3 = p;
                    while p < bytes.len()
                        && (bytes[p].is_ascii_alphanumeric()
                            || bytes[p] == b'_'
                            || bytes[p] == b'-')
                    {
                        p += 1;
                    }
                    (p - s3 >= 10).then_some(p)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Some(end) = matched_end {
            out.push(i..end);
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

fn scan_standard_emails(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for (at_pos, ch) in text.char_indices() {
        if ch != '@' && ch != '＠' {
            continue;
        }
        // Optional single whitespace before '@'
        let mut local_end = at_pos;
        if let Some(prev) = prev_char(text, local_end)
            && prev.is_whitespace()
        {
            local_end -= prev.len_utf8();
        }
        let mut local_start = local_end;
        while local_start > 0 && is_ascii_email_local(bytes[local_start - 1]) {
            local_start -= 1;
        }
        if local_start == local_end {
            continue;
        }

        // Optional single whitespace after '@'
        let mut dom_start = at_pos + ch.len_utf8();
        if let Some(next) = next_char(text, dom_start)
            && next.is_whitespace()
        {
            dom_start += next.len_utf8();
        }

        // Parse domain: [A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}
        let mut p = dom_start;
        let mut labels: Vec<Range<usize>> = Vec::new();
        loop {
            let lbl_start = p;
            while p < bytes.len() && is_ascii_domain_char(bytes[p]) {
                p += 1;
            }
            if p == lbl_start {
                break;
            }
            labels.push(lbl_start..p);
            if bytes.get(p) == Some(&b'.') {
                p += 1;
            } else {
                break;
            }
        }
        // Trim back until we have >= 2 labels and the last label is [A-Za-z]{2,}
        while labels.len() >= 2 {
            let last = &labels[labels.len() - 1];
            let last_bytes = &bytes[last.clone()];
            if last_bytes.len() >= 2 && last_bytes.iter().all(u8::is_ascii_alphabetic) {
                out.push(local_start..last.end);
                break;
            }
            labels.pop();
        }
    }
    out
}

/// Returns `(full_match_range, core_username_range)` for OCR-misread emails
/// where `@` was recognized as `0`/`O`/`Q`/`©`/`®` before a known email provider.
fn scan_misread_emails(text: &str) -> Vec<(Range<usize>, Range<usize>)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();

    for (pos, _) in text.char_indices() {
        for &domain in &SensitiveTextDetector::KNOWN_EMAIL_DOMAINS {
            let d_bytes = domain.as_bytes();
            if !starts_with_ci(bytes, pos, d_bytes) {
                continue;
            }
            // Check right side: \s?\.\s?(com|cn|net|me)(?:\.cn)?\b
            let mut r = pos + d_bytes.len();
            if let Some(c) = next_char(text, r)
                && c.is_whitespace()
            {
                r += c.len_utf8();
            }
            if bytes.get(r) != Some(&b'.') {
                continue;
            }
            r += 1;
            if let Some(c) = next_char(text, r)
                && c.is_whitespace()
            {
                r += c.len_utf8();
            }
            let mut tld_end = None;
            for &tld in &SensitiveTextDetector::KNOWN_EMAIL_TLDS {
                let tb = tld.as_bytes();
                if starts_with_ci(bytes, r, tb) {
                    let mut end = r + tb.len();
                    if starts_with_ci(bytes, end, b".cn") {
                        end += 3;
                    }
                    if next_char(text, end).is_none_or(|c| !is_word_char(c)) {
                        tld_end = Some(end);
                        break;
                    }
                }
            }
            let Some(end) = tld_end else {
                continue;
            };

            // Check left side: (?<![A-Za-z0-9._%+-])([A-Za-z0-9._%+-]{2,}?)\s?[0OQ©®]\s?
            let mut l = pos;
            if let Some(prev) = prev_char(text, l)
                && prev.is_whitespace()
            {
                l -= prev.len_utf8();
            }
            let Some(misread_ch) = prev_char(text, l) else {
                continue;
            };
            if !matches!(misread_ch, '0' | 'O' | 'Q' | '©' | '®') {
                continue;
            }
            l -= misread_ch.len_utf8();
            if let Some(prev) = prev_char(text, l)
                && prev.is_whitespace()
            {
                l -= prev.len_utf8();
            }
            let core_end = l;
            let mut core_start = core_end;
            while core_start > 0 && is_ascii_email_local(bytes[core_start - 1]) {
                core_start -= 1;
            }
            if core_end - core_start < 2 {
                continue;
            }
            // (?<![A-Za-z0-9._%+-]) holds automatically because we walked to the start of the run.
            out.push((core_start..end, core_start..core_end));
            break;
        }
    }
    out
}

fn extract_email_core(email: &str) -> Option<String> {
    // 1. Standard email with `@` or `＠`
    if let Some((at_pos, _)) = email.char_indices().find(|&(_, c)| c == '@' || c == '＠') {
        let core = email[..at_pos].trim_end();
        if !core.is_empty() {
            return Some(core.to_owned());
        }
    }
    // 2. Misread `@` email
    if let Some((_, core_range)) = scan_misread_emails(email).into_iter().next() {
        return Some(email[core_range].to_owned());
    }
    None
}

fn scan_id_cards(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    if bytes.len() < 18 {
        return out;
    }
    let mut i = 0usize;
    while i + 18 <= bytes.len() {
        if i > 0 && bytes[i - 1].is_ascii_digit() {
            i += 1;
            continue;
        }
        if i + 18 < bytes.len() && bytes[i + 18].is_ascii_digit() {
            i += 1;
            continue;
        }
        let s = &bytes[i..i + 18];
        let valid = (b'1'..=b'9').contains(&s[0])
            && s[1..6].iter().all(u8::is_ascii_digit)
            && ((s[6] == b'1' && s[7] == b'9') || (s[6] == b'2' && s[7] == b'0'))
            && s[8].is_ascii_digit()
            && s[9].is_ascii_digit()
            && ((s[10] == b'0' && (b'1'..=b'9').contains(&s[11]))
                || (s[10] == b'1' && (b'0'..=b'2').contains(&s[11])))
            && ((s[12] == b'0' && (b'1'..=b'9').contains(&s[13]))
                || ((s[12] == b'1' || s[12] == b'2') && s[13].is_ascii_digit())
                || (s[12] == b'3' && (s[13] == b'0' || s[13] == b'1')))
            && s[14..17].iter().all(u8::is_ascii_digit)
            && (s[17].is_ascii_digit() || s[17] == b'X' || s[17] == b'x');
        if valid {
            out.push(i..i + 18);
            i += 18;
        } else {
            i += 1;
        }
    }
    out
}

fn scan_bank_cards(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() || (i > 0 && bytes[i - 1].is_ascii_digit()) {
            i += 1;
            continue;
        }
        let mut p = i;
        let mut ok = true;
        for _ in 0..3 {
            if p + 4 <= bytes.len() && bytes[p..p + 4].iter().all(u8::is_ascii_digit) {
                p += 4;
                if p < bytes.len() && (bytes[p].is_ascii_whitespace() || bytes[p] == b'-') {
                    p += 1;
                }
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            let tail_start = p;
            while p < bytes.len() && bytes[p].is_ascii_digit() && p - tail_start < 7 {
                p += 1;
            }
            let tail_len = p - tail_start;
            let not_followed_by_digit = p >= bytes.len() || !bytes[p].is_ascii_digit();
            let digit_count = 12 + tail_len;
            if (4..=7).contains(&tail_len)
                && (16..=19).contains(&digit_count)
                && not_followed_by_digit
            {
                out.push(i..p);
                i = p;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn scan_phones(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if i > 0 && bytes[i - 1].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut p = i;
        // Optional (+?86[\s-]?)
        if bytes[p] == b'+' && bytes.get(p + 1..p + 3) == Some(b"86") {
            p += 3;
            if p < bytes.len() && (bytes[p].is_ascii_whitespace() || bytes[p] == b'-') {
                p += 1;
            }
        } else if bytes.get(p..p + 2) == Some(b"86") {
            let mut q = p + 2;
            if q < bytes.len() && (bytes[q].is_ascii_whitespace() || bytes[q] == b'-') {
                q += 1;
            }
            // Only consume optional 86 prefix if a valid 1[3-9]... follows
            if q < bytes.len() && bytes[q] == b'1' {
                p = q;
            }
        }
        // 1[3-9]\d[\s-]?\d{4}[\s-]?\d{4}(?!\d)
        if p + 3 <= bytes.len()
            && bytes[p] == b'1'
            && (b'3'..=b'9').contains(&bytes[p + 1])
            && bytes[p + 2].is_ascii_digit()
        {
            p += 3;
            if p < bytes.len() && (bytes[p].is_ascii_whitespace() || bytes[p] == b'-') {
                p += 1;
            }
            if p + 4 <= bytes.len() && bytes[p..p + 4].iter().all(u8::is_ascii_digit) {
                p += 4;
                if p < bytes.len() && (bytes[p].is_ascii_whitespace() || bytes[p] == b'-') {
                    p += 1;
                }
                if p + 4 <= bytes.len()
                    && bytes[p..p + 4].iter().all(u8::is_ascii_digit)
                    && (p + 4 >= bytes.len() || !bytes[p + 4].is_ascii_digit())
                {
                    out.push(i..p + 4);
                    i = p + 4;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn scan_ipv4(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit()
            || (i > 0 && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.'))
        {
            i += 1;
            continue;
        }
        let mut p = i;
        let mut ok = true;
        for part in 0..4 {
            let start = p;
            while p < bytes.len() && bytes[p].is_ascii_digit() && p - start < 3 {
                p += 1;
            }
            let seg = &bytes[start..p];
            if seg.is_empty() || (seg.len() > 1 && seg[0] == b'0') {
                ok = false;
                break;
            }
            let val: u16 = seg
                .iter()
                .fold(0u16, |acc, &b| acc * 10 + (b - b'0') as u16);
            if val > 255 {
                ok = false;
                break;
            }
            if part < 3 {
                if bytes.get(p) != Some(&b'.') {
                    ok = false;
                    break;
                }
                p += 1;
            }
        }
        if ok && (p >= bytes.len() || (!bytes[p].is_ascii_digit() && bytes[p] != b'.')) {
            let sub = &text[i..p];
            if sub != "127.0.0.1" && sub != "0.0.0.0" {
                out.push(i..p);
            }
            i = p;
            continue;
        }
        i += 1;
    }
    out
}

fn estimate_substring_rect(line_rect: Rect, text: &str, range: &Range<usize>) -> Rect {
    let total_w = OCRTextFormatter::visual_width(text);
    if total_w == 0 || range.start >= range.end || range.end > text.len() {
        return line_rect;
    }
    let prefix_w = OCRTextFormatter::visual_width(&text[..range.start]);
    let match_w = OCRTextFormatter::visual_width(&text[range.clone()]);
    let x0 = line_rect.min_x() + line_rect.width * (prefix_w as f64 / total_w as f64);
    let w = (line_rect.width * (match_w as f64 / total_w as f64)).max(0.003);
    Rect::new(x0, line_rect.min_y(), w.min(line_rect.max_x() - x0), line_rect.height)
}
