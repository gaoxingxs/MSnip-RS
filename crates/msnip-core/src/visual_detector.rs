//! 4-side closed-perimeter visual rectangle detector (zero accessibility
//! permission required). 1:1 port of `VisualDetector.swift`.

use crate::geometry::{Point, Rect, RgbSampler};

pub struct VisualDetector;

impl VisualDetector {
    /// Detects closed visual UI rectangles containing `point` inside
    /// `limit_rect` (logical points, top-left origin), sorted smallest to largest.
    pub fn detect_visual_rects(
        point: Point,
        limit_rect: Rect,
        sampler: &dyn RgbSampler,
        scale: f64,
    ) -> Vec<Rect> {
        if !limit_rect.contains_point(point)
            || scale <= 0.0
            || sampler.width() == 0
            || sampler.height() == 0
        {
            return Vec::new();
        }

        let px = (point.x * scale).round() as i32;
        let py = (point.y * scale).round() as i32;
        let min_x = ((limit_rect.min_x() * scale).round() as i32).max(0);
        let max_x = ((limit_rect.max_x() * scale).round() as i32).min(sampler.width() as i32 - 1);
        let min_y = ((limit_rect.min_y() * scale).round() as i32).max(0);
        let max_y = ((limit_rect.max_y() * scale).round() as i32).min(sampler.height() as i32 - 1);
        let min_w = (24.0 * scale).round() as i32;
        let min_h = (18.0 * scale).round() as i32;
        if max_x - min_x < min_w
            || max_y - min_y < min_h
            || px <= min_x
            || px >= max_x
            || py <= min_y
            || py >= max_y
        {
            return Vec::new();
        }

        let sharp = (scale.round() as i32).max(1);
        let wide = ((1.5 * scale).round() as i32).max(2);
        let gap = ((7.0 * scale).round() as i32).max(6);

        let mut lefts = Self::scan_candidates(
            false, px, min_x, -1, py, min_y, max_y, gap, sharp, wide, scale, sampler,
        );
        let mut rights = Self::scan_candidates(
            false, px, max_x, 1, py, min_y, max_y, gap, sharp, wide, scale, sampler,
        );
        let mut tops = Self::scan_candidates(
            true, py, min_y, -1, px, min_x, max_x, gap, sharp, wide, scale, sampler,
        );
        let mut bottoms = Self::scan_candidates(
            true, py, max_y, 1, px, min_x, max_x, gap, sharp, wide, scale, sampler,
        );

        if lefts.last().copied() != Some(min_x) {
            lefts.push(min_x);
        }
        if rights.last().copied() != Some(max_x) {
            rights.push(max_x);
        }
        if tops.last().copied() != Some(min_y) {
            tops.push(min_y);
        }
        if bottoms.last().copied() != Some(max_y) {
            bottoms.push(max_y);
        }

        let mut verified = Vec::new();
        for &lx in &lefts {
            let left_is_limit = lx <= min_x + 2;
            for &rx in &rights {
                if rx - lx < min_w {
                    continue;
                }
                let right_is_limit = rx >= max_x - 2;
                let w = rx - lx;
                let h_min_strength = if left_is_limit && right_is_limit {
                    24
                } else {
                    18
                };

                let valid_tops: Vec<i32> = tops
                    .iter()
                    .copied()
                    .filter(|&ty| {
                        ty <= min_y + 2
                            || Self::check_edge_adaptive(
                                true,
                                ty,
                                lx,
                                rx,
                                sharp,
                                wide,
                                scale,
                                sampler,
                                left_is_limit,
                                right_is_limit,
                                h_min_strength,
                            )
                    })
                    .collect();
                if valid_tops.is_empty() {
                    continue;
                }

                let valid_bottoms: Vec<i32> = bottoms
                    .iter()
                    .copied()
                    .filter(|&by| {
                        by >= max_y - 2
                            || Self::check_edge_adaptive(
                                true,
                                by,
                                lx,
                                rx,
                                sharp,
                                wide,
                                scale,
                                sampler,
                                left_is_limit,
                                right_is_limit,
                                h_min_strength,
                            )
                    })
                    .collect();
                if valid_bottoms.is_empty() {
                    continue;
                }

                for &ty in &valid_tops {
                    let top_is_limit = ty <= min_y + 2;
                    for &by in &valid_bottoms {
                        if by - ty < min_h {
                            continue;
                        }
                        let bottom_is_limit = by >= max_y - 2;
                        let h = by - ty;
                        let thin_wide_bar = (w > h * 18) && ((h as f64) / scale < 28.0);
                        let thin_tall_strip = (h > w * 14) && ((w as f64) / scale < 44.0);
                        if w > h * 24 || h > w * 16 || thin_wide_bar || thin_tall_strip {
                            continue;
                        }
                        if left_is_limit && right_is_limit && top_is_limit && bottom_is_limit {
                            continue;
                        }

                        let v_min_strength = if top_is_limit && bottom_is_limit {
                            24
                        } else {
                            18
                        };
                        let left_ok = left_is_limit
                            || Self::check_edge_adaptive(
                                false,
                                lx,
                                ty,
                                by,
                                sharp,
                                wide,
                                scale,
                                sampler,
                                top_is_limit,
                                bottom_is_limit,
                                v_min_strength,
                            );
                        let right_ok = right_is_limit
                            || Self::check_edge_adaptive(
                                false,
                                rx,
                                ty,
                                by,
                                sharp,
                                wide,
                                scale,
                                sampler,
                                top_is_limit,
                                bottom_is_limit,
                                v_min_strength,
                            );
                        if !left_ok || !right_ok {
                            continue;
                        }
                        let candidate = Rect::new(
                            lx as f64 / scale,
                            ty as f64 / scale,
                            w as f64 / scale,
                            h as f64 / scale,
                        );
                        if let Some(rect) = candidate.intersection(limit_rect)
                            && rect.contains_point(point)
                        {
                            verified.push(rect);
                        }
                    }
                }
            }
        }
        Self::normalize_hierarchy(&verified, 16.0)
    }

    /// Sorts candidate rectangles from smallest to largest and deduplicates
    /// overlapping wrappers by tight edge tolerance (5pt) and IoU (> 0.86).
    pub fn normalize_hierarchy(rects: &[Rect], min_size: f64) -> Vec<Rect> {
        let mut valid: Vec<Rect> = rects
            .iter()
            .copied()
            .filter(|r| {
                r.width >= min_size
                    && r.height >= min_size
                    && r.width.is_finite()
                    && r.height.is_finite()
            })
            .collect();
        valid.sort_by(|a, b| a.area().total_cmp(&b.area()));

        let mut result: Vec<Rect> = Vec::new();
        for r in valid {
            let rounded = Rect::new(r.x.round(), r.y.round(), r.width.round(), r.height.round());
            let is_redundant = result.iter().any(|&existing| {
                let close_edges = (existing.min_x() - rounded.min_x()).abs() <= 5.0
                    && (existing.min_y() - rounded.min_y()).abs() <= 5.0
                    && (existing.max_x() - rounded.max_x()).abs() <= 5.0
                    && (existing.max_y() - rounded.max_y()).abs() <= 5.0;
                close_edges || Self::iou(existing, rounded) > 0.86
            });
            if !is_redundant {
                result.push(rounded);
            }
        }
        result
    }

    pub fn iou(a: Rect, b: Rect) -> f64 {
        let Some(inter) = a.intersection(b) else {
            return 0.0;
        };
        if inter.width <= 0.0 || inter.height <= 0.0 {
            return 0.0;
        }
        let inter_area = inter.area();
        let union_area = a.area() + b.area() - inter_area;
        if union_area > 0.0 {
            inter_area / union_area
        } else {
            0.0
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn scan_candidates(
        is_horizontal: bool,
        from_main: i32,
        to_main: i32,
        dir: i32,
        at_cross: i32,
        min_cross: i32,
        max_cross: i32,
        gap: i32,
        sharp: i32,
        wide: i32,
        scale: f64,
        sampler: &dyn RgbSampler,
    ) -> Vec<i32> {
        let mut found: Vec<i32> = Vec::new();
        let mut m = from_main + dir * sharp.max(2);
        let mut last_m = from_main;
        let raw_long = if is_horizontal {
            [-18, -9, 9, 18]
        } else {
            [-16, -8, 8, 16]
        };
        let raw_short = if is_horizontal {
            [-8, -4, 4, 8]
        } else {
            [-7, -3, 3, 7]
        };
        let long_offsets: [i32; 4] = raw_long.map(|v| (v as f64 * scale).round() as i32);
        let short_offsets: [i32; 4] = raw_short.map(|v| (v as f64 * scale).round() as i32);

        while (if dir > 0 {
            m < to_main - sharp
        } else {
            m > to_main + sharp
        }) && found.len() < 20
        {
            if (m - last_m).abs() >= gap
                && Self::edge_strength(sampler, is_horizontal, m, at_cross, sharp, wide) >= 20
            {
                let is_long = Self::passes_local_probes(
                    is_horizontal,
                    m,
                    at_cross,
                    &long_offsets,
                    min_cross,
                    max_cross,
                    sharp,
                    wide,
                    sampler,
                );
                let is_short = !is_long
                    && found.len() < 12
                    && Self::passes_local_probes(
                        is_horizontal,
                        m,
                        at_cross,
                        &short_offsets,
                        min_cross,
                        max_cross,
                        sharp,
                        wide,
                        sampler,
                    );
                if is_long || is_short {
                    let exact_m = Self::refine_peak(
                        is_horizontal,
                        m,
                        at_cross,
                        min_cross,
                        max_cross,
                        wide + 1,
                        sampler,
                    );
                    if found
                        .last()
                        .is_none_or(|&prev| (prev - exact_m).abs() >= gap / 2)
                    {
                        found.push(exact_m);
                        last_m = exact_m;
                        m = exact_m + dir * gap;
                        continue;
                    }
                }
            }
            m += dir;
        }
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn passes_local_probes(
        is_horizontal: bool,
        main: i32,
        at_cross: i32,
        offsets: &[i32],
        min_cross: i32,
        max_cross: i32,
        sharp: i32,
        wide: i32,
        sampler: &dyn RgbSampler,
    ) -> bool {
        let mut hits = 0;
        let mut tested = 0;
        for &d in offsets {
            let c = at_cross + d;
            if c <= min_cross || c >= max_cross {
                continue;
            }
            tested += 1;
            if Self::edge_strength(sampler, is_horizontal, main, c, sharp, wide) >= 18 {
                hits += 1;
            }
        }
        tested >= 2 && hits * 4 >= tested * 3
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_edge_adaptive(
        is_horizontal: bool,
        main: i32,
        start: i32,
        end: i32,
        sharp: i32,
        wide: i32,
        scale: f64,
        sampler: &dyn RgbSampler,
        start_is_limit: bool,
        end_is_limit: bool,
        min_strength: i32,
    ) -> bool {
        let span = end - start;
        let c1 = ((5.0 * scale).round() as i32).min(span / 8);
        if Self::check_edge_span(
            is_horizontal,
            main,
            start + c1,
            end - c1,
            sharp,
            wide,
            scale,
            sampler,
            min_strength,
        ) {
            return true;
        }
        let c2 = ((22.0 * scale).round() as i32).min(span / 4);
        if span < (28.0 * scale).round() as i32 || c2 <= c1 {
            return false;
        }
        let probe_out = ((8.0 * scale).round() as i32).max(4);
        let out1 = main - probe_out;
        let out2 = main + probe_out;
        let main_limit = if is_horizontal {
            sampler.height() as i32
        } else {
            sampler.width() as i32
        };
        let in_bounds = out1 > 1 && out2 < main_limit - 2;
        let start_blocked = start_is_limit
            || (in_bounds
                && Self::best_edge_hit(
                    !is_horizontal,
                    start,
                    out1,
                    sharp,
                    wide,
                    sampler,
                    min_strength,
                )
                .is_some()
                && Self::best_edge_hit(
                    !is_horizontal,
                    start,
                    out2,
                    sharp,
                    wide,
                    sampler,
                    min_strength,
                )
                .is_some());
        let end_blocked = end_is_limit
            || (in_bounds
                && Self::best_edge_hit(
                    !is_horizontal,
                    end,
                    out1,
                    sharp,
                    wide,
                    sampler,
                    min_strength,
                )
                .is_some()
                && Self::best_edge_hit(
                    !is_horizontal,
                    end,
                    out2,
                    sharp,
                    wide,
                    sampler,
                    min_strength,
                )
                .is_some());
        if start_blocked && end_blocked {
            return false;
        }
        let c_start = start + if start_blocked { c1 } else { c2 };
        let c_end = end - if end_blocked { c1 } else { c2 };
        let min_span = ((if is_horizontal { 14.0 } else { 10.0 }) * scale).round() as i32;
        if c_end - c_start < min_span {
            return false;
        }
        Self::check_edge_span(
            is_horizontal,
            main,
            c_start,
            c_end,
            sharp,
            wide,
            scale,
            sampler,
            min_strength,
        )
    }

    fn best_edge_hit(
        is_horizontal: bool,
        main: i32,
        cross: i32,
        sharp: i32,
        wide: i32,
        sampler: &dyn RgbSampler,
        min_strength: i32,
    ) -> Option<i32> {
        let s0 = Self::edge_strength(sampler, is_horizontal, main, cross, sharp, wide);
        let sm = Self::edge_strength(sampler, is_horizontal, main - 1, cross, sharp, wide);
        let sp = Self::edge_strength(sampler, is_horizontal, main + 1, cross, sharp, wide);
        let mut best_m = main;
        let mut best_s = s0;
        if sm > best_s {
            best_s = sm;
            best_m = main - 1;
        }
        if sp > best_s {
            best_s = sp;
            best_m = main + 1;
        }
        (best_s >= min_strength).then_some(best_m)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_edge_span(
        is_horizontal: bool,
        main: i32,
        start: i32,
        end: i32,
        sharp: i32,
        wide: i32,
        scale: f64,
        sampler: &dyn RgbSampler,
        min_strength: i32,
    ) -> bool {
        let span = end - start;
        if span <= 0
            || Self::best_edge_hit(
                is_horizontal,
                main,
                start,
                sharp,
                wide,
                sampler,
                min_strength,
            )
            .is_none()
            || Self::best_edge_hit(is_horizontal, main, end, sharp, wide, sampler, min_strength)
                .is_none()
        {
            return false;
        }

        let step_px = ((6.0 * scale).round() as i32).max(4);
        let samples = (span / step_px + 1).clamp(14, 28);
        let max_misses = (samples / 14).max(1);

        let mut misses = 0;
        let mut consec_misses = 0;
        let mut hits = 0;
        let mut pos_step = 0;
        let mut neg_step = 0;
        let mut pos_stroke = 0;
        let mut neg_stroke = 0;
        let mut neg_side_smooth = 0;
        let mut pos_side_smooth = 0;
        let mut prev_neg: Option<(i32, i32, i32)> = None;
        let mut prev_pos: Option<(i32, i32, i32)> = None;

        for i in 0..samples {
            let c = start + (span * i) / (samples - 1);
            let Some(mm) =
                Self::best_edge_hit(is_horizontal, main, c, sharp, wide, sampler, min_strength)
            else {
                misses += 1;
                consec_misses += 1;
                if consec_misses >= 2 || misses > max_misses {
                    return false;
                }
                continue;
            };
            consec_misses = 0;
            hits += 1;

            let neg = Self::sample_axis(sampler, is_horizontal, mm - wide, c);
            let mid = Self::sample_axis(sampler, is_horizontal, mm, c);
            let pos = Self::sample_axis(sampler, is_horizontal, mm + wide, c);
            let a = Self::sample_axis(sampler, is_horizontal, mm - sharp, c);
            let b = Self::sample_axis(sampler, is_horizontal, mm + sharp, c);

            let step_delta = (pos.0 + pos.1 + pos.2) - (neg.0 + neg.1 + neg.2);
            if step_delta >= 12 {
                pos_step += 1;
            } else if step_delta <= -12 {
                neg_step += 1;
            }

            let stroke_delta = 2 * (mid.0 + mid.1 + mid.2) - (a.0 + a.1 + a.2) - (b.0 + b.1 + b.2);
            if stroke_delta >= 20 {
                pos_stroke += 1;
            } else if stroke_delta <= -20 {
                neg_stroke += 1;
            }

            if let Some(pn) = prev_neg
                && Self::rgb_diff(neg, pn) <= 32
            {
                neg_side_smooth += 1;
            }
            if let Some(pp) = prev_pos
                && Self::rgb_diff(pos, pp) <= 32
            {
                pos_side_smooth += 1;
            }
            prev_neg = Some(neg);
            prev_pos = Some(pos);
        }

        if hits < 4 {
            return false;
        }
        let pairs = (hits - 1).max(1);
        let consistent_step = pos_step.max(neg_step) * 100 >= hits * 70;
        let consistent_stroke = pos_stroke.max(neg_stroke) * 100 >= hits * 70;
        let smooth_side = neg_side_smooth.max(pos_side_smooth) * 100 >= pairs * 72;
        consistent_step || consistent_stroke || smooth_side
    }

    fn refine_peak(
        is_horizontal: bool,
        center: i32,
        at_cross: i32,
        min_cross: i32,
        max_cross: i32,
        radius: i32,
        sampler: &dyn RgbSampler,
    ) -> i32 {
        let cs = [
            (at_cross - 3).max(min_cross + 1),
            at_cross,
            (at_cross + 3).min(max_cross - 1),
        ];
        let mut best_m = center;
        let mut best_score = -1;
        for m in (center - radius)..=(center + radius) {
            let mut score = 0;
            for c in cs {
                let prev = Self::sample_axis(sampler, is_horizontal, m - 1, c);
                let cur = Self::sample_axis(sampler, is_horizontal, m, c);
                let next = Self::sample_axis(sampler, is_horizontal, m + 1, c);
                score += Self::rgb_diff(prev, next) * 2 + Self::rgb_diff(prev, cur);
            }
            if score > best_score {
                best_score = score;
                best_m = m;
            }
        }
        best_m
    }

    fn edge_strength(
        sampler: &dyn RgbSampler,
        is_horizontal: bool,
        main: i32,
        cross: i32,
        sharp: i32,
        wide: i32,
    ) -> i32 {
        let a = Self::sample_axis(sampler, is_horizontal, main - sharp, cross);
        let m = Self::sample_axis(sampler, is_horizontal, main, cross);
        let b = Self::sample_axis(sampler, is_horizontal, main + sharp, cross);
        let sharp_diff = Self::rgb_diff(a, b)
            .max(Self::rgb_diff(a, m))
            .max(Self::rgb_diff(m, b));
        let wide_diff = Self::rgb_diff(
            Self::sample_axis(sampler, is_horizontal, main - wide, cross),
            Self::sample_axis(sampler, is_horizontal, main + wide, cross),
        );
        sharp_diff.max(wide_diff)
    }

    #[inline]
    fn sample_axis(
        sampler: &dyn RgbSampler,
        is_horizontal: bool,
        main: i32,
        cross: i32,
    ) -> (i32, i32, i32) {
        if is_horizontal {
            sampler.sample_rgb(cross, main)
        } else {
            sampler.sample_rgb(main, cross)
        }
    }

    #[inline]
    fn rgb_diff(c0: (i32, i32, i32), c1: (i32, i32, i32)) -> i32 {
        (c0.0 - c1.0).abs() + (c0.1 - c1.1).abs() + (c0.2 - c1.2).abs()
    }
}
