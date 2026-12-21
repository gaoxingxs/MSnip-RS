//! Pure-Rust OCR table column clustering, row/cell grid reconstruction,
//! missing-cell recovery rects, ink detection, and Markdown/TSV export.
//!
//! 1:1 port of `OCRTableLayout.swift` and `OCRTableFormatter` from `OCRTextFormatter.swift`.

use crate::geometry::{PixelSampler, Rect, Size};
use crate::ocr::formatter::{OCRLineObservation, OCRTextFormatter};
use crate::ocr::{rect_union, rect_union_opt};

/// Structured OCR table output supporting Markdown and Excel/Numbers TSV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OCRTableResult {
    pub rows: Vec<Vec<String>>,
    pub column_count: usize,
    pub markdown: String,
    pub tsv: String,
}

impl OCRTableResult {
    pub fn new(rows: Vec<Vec<String>>, column_count: usize, markdown: String, tsv: String) -> Self {
        Self {
            rows,
            column_count,
            markdown,
            tsv,
        }
    }
}

/// Unified table grid layout determining both exported cells and missing cell
/// recovery rectangles (internal & `missing_cell_rects` use top-left pixel coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct OCRTableLayout {
    pub rows: Vec<Vec<String>>,
    /// Missing cell candidate rectangles in top-left origin pixel coordinates.
    pub missing_cell_rects: Vec<Rect>,
}

#[derive(Debug, Clone)]
struct Cell {
    rect: Rect,
    text: String,
}

impl OCRTableLayout {
    /// Detects a structured table band (>= 2 rows, 2..=12 columns, >= 2 supported
    /// columns) from Vision-normalized observations and computes missing cell rects.
    pub fn detect(observations: &[OCRLineObservation], image_size: Size) -> Option<Self> {
        if image_size.width <= 0.0 || image_size.height <= 0.0 {
            return None;
        }
        let visual_rows = OCRTextFormatter::group_into_visual_rows(observations);
        if visual_rows.len() < 2 {
            return None;
        }

        let w = image_size.width;
        let h = image_size.height;
        let mut band: Vec<Vec<Cell>> = Vec::new();
        let mut best: Vec<Vec<Cell>> = Vec::new();
        let mut sparse_row: Vec<Cell> = Vec::new();
        let mut previous: Option<Rect> = None;

        let finish_band = |band: &mut Vec<Vec<Cell>>,
                           best: &mut Vec<Vec<Cell>>,
                           sparse_row: &mut Vec<Cell>| {
            if band.len() >= 2 && band.len() > best.len() {
                *best = band.clone();
            }
            band.clear();
            sparse_row.clear();
        };

        for row in visual_rows {
            let mut cells: Vec<Cell> = Vec::new();
            let mut line_acc: Option<Rect> = None;
            for obs in row {
                let r = Rect::new(
                    obs.rect.min_x() * w,
                    (1.0 - obs.rect.max_y()) * h,
                    obs.rect.width * w,
                    obs.rect.height * h,
                );
                line_acc = Some(rect_union_opt(line_acc, r));
                if let Some(last) = cells.last_mut()
                    && r.min_x() - last.rect.max_x() < (last.rect.height.min(r.height) * 1.15).max(2.0)
                {
                    let joiner = OCRTextFormatter::smart_inline_joiner(&last.text, &obs.text);
                    last.rect = rect_union(last.rect, r);
                    last.text.push_str(joiner);
                    last.text.push_str(&obs.text);
                } else {
                    cells.push(Cell {
                        rect: r,
                        text: obs.text,
                    });
                }
            }
            let Some(line) = line_acc else {
                continue;
            };
            if let Some(prev) = previous
                && line.min_y() - prev.max_y() > 3.0 * prev.height.max(line.height)
            {
                finish_band(&mut band, &mut best, &mut sparse_row);
            }
            previous = Some(line);
            if cells.len() >= 2 {
                if !sparse_row.is_empty() {
                    band.push(std::mem::take(&mut sparse_row));
                }
                band.push(cells);
            } else if !band.is_empty() && sparse_row.is_empty() {
                sparse_row = cells;
            } else {
                finish_band(&mut band, &mut best, &mut sparse_row);
            }
        }
        finish_band(&mut band, &mut best, &mut sparse_row);
        if best.len() < 2 {
            return None;
        }

        let mut heights: Vec<f64> = best
            .iter()
            .flat_map(|row| row.iter().map(|c| c.rect.height))
            .collect();
        heights.sort_by(|a, b| a.total_cmp(b));
        let glyph_height = heights[heights.len() / 2];
        let tolerance = (glyph_height * 1.55).max(3.0);

        let mut xs: Vec<f64> = best
            .iter()
            .flat_map(|row| row.iter().map(|c| c.rect.min_x()))
            .collect();
        xs.sort_by(|a, b| a.total_cmp(b));

        let mut anchors: Vec<f64> = Vec::new();
        let mut counts: Vec<usize> = Vec::new();
        for x in xs {
            if let Some(&last) = anchors.last()
                && x - last <= tolerance
            {
                let i = anchors.len() - 1;
                counts[i] += 1;
                anchors[i] += (x - last) / (counts[i] as f64);
            } else {
                anchors.push(x);
                counts.push(1);
            }
        }
        let n = anchors.len();
        if !(2..=12).contains(&n) {
            return None;
        }

        let mut grid: Vec<Vec<Option<Cell>>> = Vec::with_capacity(best.len());
        let mut bounds: Vec<Option<Rect>> = vec![None; n];
        let mut support: Vec<usize> = vec![0; n];

        for row in &best {
            let mut slots: Vec<Option<Cell>> = vec![None; n];
            for cell in row {
                let col = anchors
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        (*a - cell.rect.min_x())
                            .abs()
                            .total_cmp(&(*b - cell.rect.min_x()).abs())
                    })
                    .map(|(idx, _)| idx)?;
                if let Some(prev) = slots[col].as_mut() {
                    let joiner = OCRTextFormatter::smart_inline_joiner(&prev.text, &cell.text);
                    prev.rect = rect_union(prev.rect, cell.rect);
                    prev.text.push_str(joiner);
                    prev.text.push_str(&cell.text);
                } else {
                    slots[col] = Some(cell.clone());
                    support[col] += 1;
                }
                bounds[col] = Some(rect_union_opt(bounds[col], cell.rect));
            }
            grid.push(slots);
        }

        if support.iter().filter(|&&c| c >= 2).count() < 2 {
            return None;
        }

        let rows: Vec<Vec<String>> = grid
            .iter()
            .map(|row| {
                row.iter()
                    .map(|slot| slot.as_ref().map(|c| c.text.clone()).unwrap_or_default())
                    .collect()
            })
            .collect();

        let image_bounds = Rect::new(0.0, 0.0, w, h);
        let mut holes: Vec<Rect> = Vec::new();
        'outer: for (i, row) in grid.iter().enumerate() {
            if !row.iter().any(Option::is_none) {
                continue;
            }
            let row_box = best[i]
                .iter()
                .fold(None, |acc, c| Some(rect_union_opt(acc, c.rect)))?;
            for col in 0..n {
                if row[col].is_some() || support[col] < 2 {
                    continue;
                }
                let Some(column) = bounds[col] else {
                    continue;
                };
                let mut left = column.min_x() - 0.65 * glyph_height;
                let mut right = column.max_x() + 0.65 * glyph_height;
                if col > 0
                    && let Some(prev_col) = bounds[col - 1]
                {
                    left = left.max((prev_col.max_x() + column.min_x()) / 2.0);
                }
                if col + 1 < n
                    && let Some(next_col) = bounds[col + 1]
                {
                    right = right.min((column.max_x() + next_col.min_x()) / 2.0);
                }
                let top = if i > 0 {
                    let prev_max_y = best[i - 1]
                        .iter()
                        .map(|c| c.rect.max_y())
                        .fold(f64::NEG_INFINITY, f64::max);
                    (prev_max_y + row_box.min_y()) / 2.0
                } else {
                    0.0
                };
                let bottom = if i + 1 < grid.len() {
                    let next_min_y = best[i + 1]
                        .iter()
                        .map(|c| c.rect.min_y())
                        .fold(f64::INFINITY, f64::min);
                    (row_box.max_y() + next_min_y) / 2.0
                } else {
                    h
                };
                let y0 = top.max(row_box.min_y() - row_box.height * 0.25);
                let y1 = bottom.min(row_box.max_y() + row_box.height * 0.25);
                if right - left < 4.0 || y1 - y0 < 4.0 {
                    continue;
                }
                let raw_rect = Rect::new(left, y0, right - left, y1 - y0).integral();
                let Some(rect) = raw_rect.intersection(image_bounds) else {
                    continue;
                };
                if rect.width >= 4.0
                    && rect.height >= 4.0
                    && !best[i].iter().any(|c| c.rect.intersects(rect))
                {
                    holes.push(rect);
                    if holes.len() >= 48 {
                        break 'outer;
                    }
                }
            }
        }

        Some(Self {
            rows,
            missing_cell_rects: holes,
        })
    }

    /// Checks whether a candidate missing cell contains foreground ink relative
    /// to its 8 border background luma samples (ignoring 1px border gridlines).
    pub fn contains_ink(rect: Rect, sampler: &PixelSampler) -> bool {
        let img_bounds = Rect::new(0.0, 0.0, sampler.width() as f64, sampler.height() as f64);
        let Some(r) = rect.integral().intersection(img_bounds) else {
            return false;
        };
        if r.width < 4.0 || r.height < 4.0 {
            return false;
        }
        let x0 = r.min_x() as i32;
        let x1 = r.max_x() as i32 - 1;
        let y0 = r.min_y() as i32;
        let y1 = r.max_y() as i32 - 1;

        let luma = |x: i32, y: i32| -> i32 {
            let (rv, gv, bv) = sampler.sample_rgb(x, y);
            (rv * 3 + gv * 6 + bv) / 10
        };
        let mx = (x0 + x1) / 2;
        let my = (y0 + y1) / 2;
        let mut border = [
            luma(x0, y0),
            luma(x1, y0),
            luma(x0, y1),
            luma(x1, y1),
            luma(mx, y0),
            luma(mx, y1),
            luma(x0, my),
            luma(x1, my),
        ];
        border.sort_unstable();
        let bg = border[4];

        let mut hits = 0usize;
        let mut first_y = -1i32;
        let step_y = ((y1 - y0) / 96).max(1);
        let step_x = ((x1 - x0) / 192).max(1);
        let mut y = y0 + 1;
        while y < y1 {
            let mut x = x0 + 1;
            while x < x1 {
                if (luma(x, y) - bg).abs() > 48 {
                    if first_y < 0 {
                        first_y = y;
                    }
                    hits += 1;
                    if hits >= 5 && y > first_y {
                        return true;
                    }
                }
                x += step_x;
            }
            y += step_y;
        }
        false
    }
}

/// High-level table extractor producing Markdown & TSV representations.
pub struct OCRTableFormatter;

impl OCRTableFormatter {
    pub fn extract_table(
        observations: &[OCRLineObservation],
        image_size: Size,
    ) -> Option<OCRTableResult> {
        let layout = OCRTableLayout::detect(observations, image_size)?;
        let column_count = layout.rows.first().map_or(0, Vec::len);
        let markdown = Self::build_markdown(&layout.rows);
        let tsv = Self::build_tsv(&layout.rows);
        Some(OCRTableResult::new(layout.rows, column_count, markdown, tsv))
    }

    pub fn extract_table_default(observations: &[OCRLineObservation]) -> Option<OCRTableResult> {
        Self::extract_table(observations, Size::new(1000.0, 1000.0))
    }

    pub fn is_table(observations: &[OCRLineObservation], image_size: Size) -> bool {
        OCRTableLayout::detect(observations, image_size).is_some()
    }

    pub fn build_markdown(rows: &[Vec<String>]) -> String {
        let Some(header) = rows.first() else {
            return String::new();
        };
        let escape_cell = |s: &str| -> String {
            s.replace('|', "\\|").replace('\n', " ").trim().to_owned()
        };
        let mut lines = Vec::with_capacity(rows.len() + 1);
        let hdr_cells: Vec<String> = header.iter().map(|s| escape_cell(s)).collect();
        lines.push(format!("| {} |", hdr_cells.join(" | ")));
        let sep: Vec<&str> = header.iter().map(|_| "---").collect();
        lines.push(format!("| {} |", sep.join(" | ")));
        for row in rows.iter().skip(1) {
            let cells: Vec<String> = row.iter().map(|s| escape_cell(s)).collect();
            lines.push(format!("| {} |", cells.join(" | ")));
        }
        lines.join("\n")
    }

    pub fn build_tsv(rows: &[Vec<String>]) -> String {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|cell| cell.replace(['\t', '\n'], " ").trim().to_owned())
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
