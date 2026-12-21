//! Case execution, reporting, corpus discovery, and synthetic 126-case suite runner.
//!
//! Direct Rust port of `scripts/longshot-replay/ReplayCase.swift` and `main.swift` orchestration.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fixed::{ReplayFixedCopies, ReplayFixedCopiesResult};
use crate::geometry::{
    ReplayCrop, ReplayGeometry, ReplayGeometryResult, ReplaySourceMotion, ScrollStitchAxis,
    SourceMotionConflict, clamp_range,
};
use crate::input::{Meta, Raster, ReplayError, copy_rows, save_new};
use crate::oracle::{
    EdgeCheckOutcome, PageBreakRecord, ReplayBackendFactory, ReplayFrameInput,
    ReplayStitcherBackend, StitcherSessionConfig, StitcherTelemetry,
};
use crate::pixels::{
    GoldenComparison, ReplayPixels, ReplayPixelsResult, SourceAgreement, SourceAgreementResult,
};
use crate::ruler::{ReplayRuler, RulerAudit, RulerAuditResult};
use crate::synthetic_corpus::{
    DEFAULT_MODES, DEFAULT_TRAJECTORIES, SyntheticCase, enumerate_synthetic_cases,
    generate_synthetic_case,
};

/// Case identifier `(name, trajectory, mode)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReplayCase {
    pub name: String,
    pub trajectory: String,
    pub mode: String,
}

impl ReplayCase {
    pub fn new(
        name: impl Into<String>,
        trajectory: impl Into<String>,
        mode: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            trajectory: trajectory.into(),
            mode: mode.into(),
        }
    }

    pub fn key(&self) -> String {
        format!("{}/{}/{}", self.name, self.trajectory, self.mode)
    }
}

/// Serializable integer range `[start, end)` for JSON report compatibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RangeBounds {
    pub lower_bound: usize,
    pub upper_bound: usize,
}

impl From<Range<usize>> for RangeBounds {
    fn from(r: Range<usize>) -> Self {
        Self {
            lower_bound: r.start,
            upper_bound: r.end,
        }
    }
}

/// Full per-case evaluation report (JSON-serializable, matches `ReplayCase.swift`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaseReport {
    pub key: String,
    pub verdict: String,
    pub reasons: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_verdict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_height: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed: Option<RangeBounds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<RangeBounds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_rows: Option<RangeBounds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_rows: Option<[usize; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceAgreementResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinate_conflicts: Option<Vec<SourceMotionConflict>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<ReplayGeometryResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixels: Option<ReplayPixelsResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ruler: Option<RulerAuditResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub golden: Option<GoldenComparison>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixed_copies: Option<ReplayFixedCopiesResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_breaks: Option<Vec<PageBreakRecord>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<StitcherTelemetry>,
}

impl CaseReport {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            verdict: "❌".to_string(),
            reasons: Vec::new(),
            legacy_verdict: None,
            frames: None,
            width: None,
            output_height: None,
            feed: None,
            selection: None,
            context_rows: None,
            edge_rows: None,
            source: None,
            coordinate_conflicts: None,
            geometry: None,
            pixels: None,
            ruler: None,
            golden: None,
            fixed_copies: None,
            page_breaks: None,
            telemetry: None,
        }
    }

    pub fn failed(key: impl Into<String>, reason: impl Into<String>) -> Self {
        let mut r = Self::new(key);
        r.reasons.push(reason.into());
        r
    }

    pub fn evaluate(&mut self, render_height: usize) {
        let (Some(g), Some(p)) = (&self.geometry, &self.pixels) else {
            return;
        };
        if !matches!(g.status.as_str(), "complete" | "reported-gap") {
            self.reasons.push(g.status.clone());
        }
        if Some(render_height) != self.output_height {
            self.reasons.push("render-height-mismatch".to_string());
        }
        if p.bad > 0 {
            self.reasons.push("legacy-bad-rows".to_string());
        }
        if let Some(r) = &self.ruler {
            if r.wrong > 0 {
                self.reasons.push("wrong-ruler".to_string());
            }
            if r.unreadable > 0 {
                self.reasons.push("missing-ruler".to_string());
            }
            if r.kind == "plain"
                && let Some(source) = &self.source
            {
                if source.varying_rows > 0 {
                    self.reasons.push("static-source-conflict".to_string());
                }
                if source.output_differs_on_stable_rows > 0 {
                    self.reasons.push("static-pixel-mismatch".to_string());
                }
            }
        }
        if self.reasons.is_empty() {
            self.verdict = if g.status == "reported-gap" {
                "🟡".to_string()
            } else {
                "✅".to_string()
            };
        }
    }

    /// Formats a human-readable single-line tab-separated summary matching `CaseReport.line`.
    pub fn line(&self) -> String {
        let mut parts = vec![format!("{} {}", self.verdict, self.key)];
        if let Some(legacy) = &self.legacy_verdict {
            parts.push(format!("原门槛 {legacy}"));
        }
        if let (Some(g), Some(out_h), Some(feed)) = (&self.geometry, self.output_height, &self.feed)
        {
            parts.push(format!(
                "高度 {}/{} 采集 {} 最大步长 {} 分量 {} 丢 {}",
                out_h,
                g.expected_height,
                feed.upper_bound - feed.lower_bound,
                g.max_jump,
                g.components.len(),
                g.lost
            ));
            parts.push(format!("{} {}…{}", g.status, g.top, g.end));
            if let Some(edge) = self.edge_rows {
                parts.push(format!("页端补行 {}/{}", edge[0], edge[1]));
            }
            if let Some(v) = &g.first_violation {
                parts.push(v.clone());
            }
        }
        if let Some(p) = &self.pixels {
            parts.push(format!("错行 {} [{}]", p.bad, p.bad_runs));
            if p.fill > 0 {
                parts.push(format!("侧栏补色 {} [{}]", p.fill, p.fill_runs));
            }
            if p.pinned > 0 {
                parts.push(format!("吸顶副本 {} [{}]", p.pinned, p.pinned_runs));
            }
            if let Some(c) = &self.fixed_copies
                && c.rows > 0
            {
                parts.push(format!("固定元素重复 {} [{}]", c.rows, c.runs));
            }
            parts.push(format!(
                "严格列 {} 原帧整行 {}/{} 各帧一致 {} 少数分区未匹配 {} [{}] 跨帧拼行 {} [{}]",
                p.strict_row_check,
                p.coherent,
                p.rows,
                p.unanimous,
                p.narrow,
                p.narrow_runs,
                p.mosaic,
                p.mosaic_runs
            ));
        }
        if let Some(ruler) = &self.ruler {
            parts.push(format!(
                "刻度错 {} 不可读 {} 端部遮挡 {}（其中像素待核 {}）",
                ruler.wrong, ruler.unreadable, ruler.edge_occluded, ruler.edge_unverified
            ));
        }
        if let Some(conflicts) = &self.coordinate_conflicts
            && let Some(c) = conflicts.first()
        {
            parts.push(format!(
                "原帧与记录位移冲突 {} 处，首处 f{}→f{} 记录 {} 实测 {} px（{}/8 列）",
                conflicts.len(),
                c.index.saturating_sub(1),
                c.index,
                c.recorded,
                c.observed,
                c.bands
            ));
        }
        if !self.reasons.is_empty() {
            parts.push(self.reasons.join(","));
        }
        if let Some(golden) = &self.golden {
            parts.push(golden.detail.clone());
        }
        parts.join("\t")
    }
}

/// Replay CLI / runner options (compatible with `main.swift` plus `--corpus` & `--synthetic-126`).
#[derive(Debug, Clone)]
pub struct ReplayOptions {
    pub root: PathBuf,
    pub filter: Option<String>,
    pub dump: Option<String>,
    pub report_path: Option<PathBuf>,
    pub dump_to: Option<PathBuf>,
    pub expect: Option<usize>,
    pub modes: Vec<String>,
    pub trajectories: Vec<String>,
    pub compare: bool,
    pub save_golden: bool,
    pub synthetic_126: bool,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            filter: None,
            dump: None,
            report_path: None,
            dump_to: None,
            expect: None,
            modes: DEFAULT_MODES.iter().map(|s| (*s).to_string()).collect(),
            trajectories: DEFAULT_TRAJECTORIES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            compare: false,
            save_golden: false,
            synthetic_126: false,
        }
    }
}

impl ReplayOptions {
    pub fn dump_path(&self) -> PathBuf {
        self.dump_to
            .clone()
            .unwrap_or_else(|| self.root.join("dump.png"))
    }

    pub fn golden_path(&self, test: &ReplayCase) -> PathBuf {
        self.root
            .join("golden")
            .join(format!("{}.png", test.key()))
    }

    pub fn validate(&self) -> Result<(), ReplayError> {
        let valid_modes = ["full", "short", "short-top", "short-bottom"];
        let valid_trajs = ["gentle", "fast", "updown", "auto", "tail"];
        let uniq_modes: HashSet<&str> = self.modes.iter().map(String::as_str).collect();
        let uniq_trajs: HashSet<&str> = self.trajectories.iter().map(String::as_str).collect();
        if !self.modes.iter().all(|m| valid_modes.contains(&m.as_str()))
            || uniq_modes.len() != self.modes.len()
            || !self
                .trajectories
                .iter()
                .all(|t| valid_trajs.contains(&t.as_str()))
            || uniq_trajs.len() != self.trajectories.len()
            || (self.compare && self.save_golden)
            || (self.dump.is_none() && self.dump_to.is_some())
        {
            return Err(ReplayError::new("无效的回放参数组合"));
        }
        Ok(())
    }

    /// Discovers all matching replay cases from a real recorded corpus directory on disk.
    pub fn discover_corpus_cases(&self) -> Result<Vec<ReplayCase>, ReplayError> {
        let mut names = BTreeSet::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with('.') || name == "golden" || name == "harness" {
                continue;
            }
            if self.trajectories.iter().any(|t| path.join(t).exists()) {
                names.insert(name.to_string());
            }
        }
        let golden_root = self.root.join("golden");
        if self.compare && golden_root.exists() {
            for entry in fs::read_dir(&golden_root)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_dir()
                    && let Some(name) = path.file_name().and_then(|s| s.to_str())
                    && !name.starts_with('.')
                {
                    names.insert(name.to_string());
                }
            }
        }
        let mut cases = Vec::new();
        for name in names {
            for trajectory in &self.trajectories {
                for mode in &self.modes {
                    let test = ReplayCase::new(&name, trajectory, mode);
                    if let Some(filter) = &self.filter
                        && !test.key().contains(filter.as_str())
                    {
                        continue;
                    }
                    if self.save_golden && self.golden_path(&test).exists() {
                        return Err(ReplayError::new(format!(
                            "已有 golden，拒绝改写 {}",
                            test.key()
                        )));
                    }
                    cases.push(test);
                }
            }
        }
        if cases.is_empty() {
            return Err(ReplayError::new("没有匹配用例"));
        }
        if let Some(expect) = self.expect
            && expect != cases.len()
        {
            return Err(ReplayError::new(format!(
                "发现 {} 例，应为 {expect}",
                cases.len()
            )));
        }
        if let Some(dump) = &self.dump
            && !cases.iter().any(|c| c.key() == *dump)
        {
            return Err(ReplayError::new(format!("没有匹配的 dump 用例 {dump}")));
        }
        Ok(cases)
    }
}

/// Aggregate summary of running a replay suite (corpus or synthetic-126).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteSummary {
    pub total: usize,
    pub passed: usize,
    pub partial: usize,
    pub failed: usize,
    pub total_bad_rows: usize,
    pub total_fixed_copy_rows: usize,
    pub fixed_copy_cases: usize,
    pub unverified_composite_cases: usize,
    pub reports: Vec<CaseReport>,
}

impl SuiteSummary {
    pub fn from_reports(reports: Vec<CaseReport>) -> Self {
        let total = reports.len();
        let passed = reports.iter().filter(|r| r.verdict == "✅").count();
        let partial = reports.iter().filter(|r| r.verdict == "🟡").count();
        let failed = total - passed - partial;
        let total_bad_rows = reports
            .iter()
            .filter_map(|r| r.pixels.as_ref())
            .map(|p| p.bad)
            .sum();
        let fixed_copy_cases = reports
            .iter()
            .filter_map(|r| r.fixed_copies.as_ref())
            .filter(|c| c.rows > 0)
            .count();
        let total_fixed_copy_rows = reports
            .iter()
            .filter_map(|r| r.fixed_copies.as_ref())
            .map(|c| c.rows)
            .sum();
        let unverified_composite_cases = reports
            .iter()
            .filter(|r| {
                r.verdict != "❌"
                    && r.pixels
                        .as_ref()
                        .is_some_and(|p| p.strict_row_check == "unverified-composite")
            })
            .count();
        Self {
            total,
            passed,
            partial,
            failed,
            total_bad_rows,
            total_fixed_copy_rows,
            fixed_copy_cases,
            unverified_composite_cases,
            reports,
        }
    }
}

/// Core replay executor operating on an in-memory `Meta` + raw frame slice (shared by
/// on-disk corpus replay and synthetic 126-case replay).
pub fn replay_frames<F: ReplayBackendFactory>(
    test: &ReplayCase,
    meta: &Meta,
    raw_frames: &[Raster],
    options: &ReplayOptions,
    factory: &F,
) -> Result<CaseReport, ReplayError> {
    meta.validate(&test.name, &test.trajectory)?;
    if raw_frames.len() != meta.frames.len() {
        return Err(ReplayError::new("帧数量与 meta.frames 不符"));
    }
    let crop = ReplayCrop::new(meta, &test.mode)?;
    let horizontal = crop.plan.axis == ScrollStitchAxis::Horizontal;
    let config = StitcherSessionConfig::from_plan(crop.plan.clone(), crop.selection_in_feed.clone());
    let mut stitcher = factory.create(config);

    let alignment = (crop.feed.start + crop.plan.alignment.start)
        ..(crop.feed.start + crop.plan.alignment.end);
    let tracking = clamp_range(alignment, crop.region.clone());
    let mut geometry = ReplayGeometry::new(
        meta.frames[0].offset_px as i64,
        tracking.len() as i64,
        crop.selection.len() as i64,
    );
    let mut lost_offsets = HashSet::new();

    for (index, f) in meta.frames.iter().enumerate() {
        let feed_frame = if horizontal {
            raw_frames[index].crop_cols(crop.feed.clone())?
        } else {
            copy_rows(&raw_frames[index], crop.feed.clone())?
        };
        let step = stitcher.ingest(ReplayFrameInput {
            index,
            frame: &feed_frame,
            user_scrolling: meta.user_scrolling(index),
            timestamp_sec: f.timestamp_sec,
            last_input_sec: f.last_input_sec,
            oracle_offset_px: Some(f.offset_px as i64),
        });
        let lost = step.lost_overlap();
        if lost {
            lost_offsets.insert(f.offset_px as i64);
        }
        let edge_outcome = if let Some(at_end) = meta.pushes_past_edge(index) {
            Some(stitcher.confirm_edge(at_end))
        } else {
            if let Some(next_at_end) = meta.pushes_past_edge(index + 1) {
                stitcher.begin_edge_push(next_at_end);
            }
            None
        };
        let edges = stitcher.edge_rows();
        let canvas_len = stitcher.total_length_px() as i64 - edges.top as i64 - edges.bottom as i64;
        if !(edge_outcome == Some(EdgeCheckOutcome::Waiting) && index + 1 < meta.frames.len()) {
            geometry.observe(
                index,
                f.offset_px as i64,
                stitcher.prepended_length_px() as i64,
                canvas_len,
                lost,
            );
        }
    }

    let prepend = stitcher.prepended_length_px();
    let height = stitcher.total_length_px();
    let edges = stitcher.edge_rows();
    let context_rows = stitcher.context_rows();
    let rendered = stitcher.finish_and_render()?;

    // Normalize horizontal outputs & frames by rotating CW90 into vertical row-audit space.
    let expected_cross_dim = if horizontal {
        meta.viewport.h * meta.dpr
    } else {
        meta.viewport.w * meta.dpr
    };
    let output_vertical = if horizontal {
        rendered.image.rotate_cw90()
    } else {
        rendered.image.clone()
    };
    if output_vertical.w != expected_cross_dim {
        return Err(ReplayError::new(format!(
            "输出宽度不符（{}，应为 {expected_cross_dim}）",
            output_vertical.w
        )));
    }

    let mut report = CaseReport::new(test.key());
    report.frames = Some(meta.frames.len());
    report.feed = Some(crop.feed.clone().into());
    report.selection = Some(crop.selection.clone().into());
    report.context_rows = context_rows.map(Into::into);
    if edges.top + edges.bottom > 0 {
        report.edge_rows = Some([edges.top, edges.bottom]);
    }
    let g = geometry.evaluate(
        prepend as i64,
        output_vertical.h as i64 - edges.top as i64 - edges.bottom as i64,
    );
    report.width = Some(output_vertical.w);
    report.output_height = Some(output_vertical.h);

    let page_top = g.top + crop.selection.start as i64 - crop.region.start as i64 - edges.top as i64;
    let expected_top = g.components[0].lower_bound + crop.selection.start as i64
        - crop.region.start as i64
        - edges.top as i64;
    let mut agreement = SourceAgreement::new(
        expected_top..(expected_top + g.expected_height + edges.top as i64 + edges.bottom as i64),
    );
    let mut pixels = ReplayPixels::new(output_vertical.clone(), page_top);
    let mut ruler: Option<RulerAudit> = None;
    let mut fixed_copies = ReplayFixedCopies::new(output_vertical.clone(), page_top);
    let mut motion = ReplaySourceMotion::new();
    let mut conflicts = Vec::new();

    let moving_feed = crop.moving_feed();
    for (i, f) in meta.frames.iter().enumerate() {
        let frame_v = if horizontal {
            raw_frames[i].rotate_cw90()
        } else {
            raw_frames[i].clone()
        };
        let off = f.offset_px as i64;
        if g.violation_frames > 0
            && let Some(c) = motion.observe(&frame_v, off, i, crop.region.clone())
        {
            conflicts.push(c);
        }
        if i == 0
            && let Some(kind) = meta.ruler_type()
        {
            ruler = Some(RulerAudit::new(
                ReplayRuler::locate(&frame_v, meta)?,
                kind,
                page_top,
                &output_vertical,
            ));
        }
        if let Some(r_audit) = ruler.as_mut() {
            r_audit.observe(&frame_v, off, g.top, g.end, &output_vertical)?;
        }
        agreement.observe(&frame_v, off, crop.region.clone());
        let lo = if off == g.top {
            tracking.start.min(crop.selection.start.saturating_sub(edges.top))
        } else {
            tracking.start
        };
        let hi = if off == g.end {
            tracking.end.max(crop.selection.end + edges.bottom)
        } else {
            tracking.end
        };
        pixels.observe(
            &frame_v,
            off,
            crop.region.clone(),
            clamp_range(lo..hi, moving_feed.clone()),
        );
        fixed_copies.observe(&frame_v, off, crop.region.clone());
    }

    let fc_result = fixed_copies.finish();
    let px_result = pixels.result_with_pinned(|r, b| fixed_copies.pinned(r, b));
    let src_result = agreement.compare(&output_vertical, page_top);

    let first_off = meta.frames[0].offset_px as i64;
    let anchor = g
        .components
        .iter()
        .find(|c| c.contains(first_off))
        .expect("anchor component exists");
    let old_exact = px_result.bad == 0
        && g.top == g.components.first().unwrap().lower_bound
        && g.end == g.components.last().unwrap().upper_bound;
    let old_partial = px_result.bad == 0
        && (output_vertical.h as i64 - edges.top as i64 - edges.bottom as i64) < g.expected_height
        && g.top == anchor.lower_bound
        && g.end == anchor.upper_bound
        && lost_offsets.iter().any(|&o| o < g.top || o > g.end);
    report.legacy_verdict = Some(
        if old_exact {
            "✅"
        } else if old_partial {
            "🟡"
        } else {
            "❌"
        }
        .to_string(),
    );

    report.geometry = Some(g);
    report.fixed_copies = Some(fc_result);
    if !conflicts.is_empty() {
        report.coordinate_conflicts = Some(conflicts);
    }
    report.pixels = Some(px_result);
    report.ruler = ruler.map(|r| r.result());
    report.source = Some(src_result);
    if !rendered.telemetry.page_breaks.is_empty() {
        report.page_breaks = Some(rendered.telemetry.page_breaks.clone());
    }
    report.telemetry = Some(rendered.telemetry);
    report.evaluate(height);

    let golden = options.golden_path(test);
    if options.compare {
        report.golden = Some(GoldenComparison::compare(&rendered.image, &golden));
    }
    if options.save_golden {
        rendered.image.save_png(&golden, false)?;
    }
    if options.dump.as_deref() == Some(test.key().as_str()) {
        rendered
            .image
            .save_png(&options.dump_path(), options.dump_to.is_none())?;
    }
    Ok(report)
}

/// Loads one recorded corpus case from disk and runs the replay auditor.
pub fn replay_corpus_case<F: ReplayBackendFactory>(
    test: &ReplayCase,
    options: &ReplayOptions,
    factory: &F,
) -> Result<CaseReport, ReplayError> {
    let dir = options.root.join(&test.name).join(&test.trajectory);
    let meta_bytes = fs::read(dir.join("meta.json"))?;
    let meta: Meta = serde_json::from_slice(&meta_bytes)?;
    meta.validate(&test.name, &test.trajectory)?;
    let mut frames = Vec::with_capacity(meta.frames.len());
    for f in &meta.frames {
        frames.push(meta.load_frame(f, &dir)?);
    }
    replay_frames(test, &meta, &frames, options, factory)
}

/// Runs one synthetic case through the replay auditor.
pub fn replay_synthetic_case<F: ReplayBackendFactory>(
    case: &SyntheticCase,
    options: &ReplayOptions,
    factory: &F,
) -> Result<CaseReport, ReplayError> {
    replay_frames(&case.spec, &case.meta, &case.frames, options, factory)
}

/// Runs all discovered cases in an on-disk corpus and writes the optional JSON report.
pub fn run_corpus<F: ReplayBackendFactory>(
    options: &ReplayOptions,
    factory: &F,
    print_lines: bool,
) -> Result<SuiteSummary, ReplayError> {
    options.validate()?;
    let cases = options.discover_corpus_cases()?;
    let mut reports = Vec::with_capacity(cases.len());
    for test in &cases {
        let report = match replay_corpus_case(test, options, factory) {
            Ok(r) => r,
            Err(e) => CaseReport::failed(test.key(), e.to_string()),
        };
        if print_lines {
            println!("{}", report.line());
        }
        reports.push(report);
    }
    write_report_if_requested(options.report_path.as_deref(), &reports)?;
    Ok(SuiteSummary::from_reports(reports))
}

/// Runs the deterministic synthetic corpus (default: 126 cases = 21 archetypes × 3 trajs × 2 modes).
pub fn run_synthetic_suite<F: ReplayBackendFactory>(
    options: &ReplayOptions,
    factory: &F,
    print_lines: bool,
) -> Result<SuiteSummary, ReplayError> {
    options.validate()?;
    let cases = enumerate_synthetic_cases(
        &options.trajectories,
        &options.modes,
        options.filter.as_deref(),
    );
    if cases.is_empty() {
        return Err(ReplayError::new("没有匹配的合成用例"));
    }
    if let Some(expect) = options.expect
        && expect != cases.len()
    {
        return Err(ReplayError::new(format!(
            "发现 {} 例，应为 {expect}",
            cases.len()
        )));
    }
    let mut reports = Vec::with_capacity(cases.len());
    for (archetype, spec) in &cases {
        let report = match generate_synthetic_case(*archetype, &spec.trajectory, &spec.mode)
            .and_then(|sc| replay_synthetic_case(&sc, options, factory))
        {
            Ok(r) => r,
            Err(e) => CaseReport::failed(spec.key(), e.to_string()),
        };
        if print_lines {
            println!("{}", report.line());
        }
        reports.push(report);
    }
    write_report_if_requested(options.report_path.as_deref(), &reports)?;
    Ok(SuiteSummary::from_reports(reports))
}

fn write_report_if_requested(path: Option<&Path>, reports: &[CaseReport]) -> Result<(), ReplayError> {
    if let Some(p) = path {
        let json = serde_json::to_vec_pretty(reports)?;
        save_new(&json, p)?;
    }
    Ok(())
}
