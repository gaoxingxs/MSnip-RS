//! Self-test suite ported directly from MSnip's `scripts/longshot-replay/ReplaySelfTest.swift`,
//! plus unit tests covering the 126-case synthetic corpus, corruption detection, and JSON reporting.

use std::fs;
use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::case::CaseReport;
use crate::desktop::DesktopFixture;
use crate::fixed::ReplayFixedCopies;
use crate::geometry::{
    RectF64, ReplayCrop, ReplayGeometry, ReplayGeometryResult, ReplaySourceMotion,
    ScrollCapturePlan, ScrollStitchAxis, SourceMotionConflict,
};
use crate::input::{Meta, MetaFrame, MetaRegion, MetaViewport, Raster, ReplayError, copy_rows, save_new};
use crate::pixels::{GoldenComparison, ReplayPixels, ReplayPixelsResult, SourceAgreement, SourceAgreementResult};
use crate::ruler::{ReplayRuler, RulerAudit, RulerAuditResult};

/// Runs all self-test checks ported from `ReplaySelfTest.swift` and returns the number of checks passed.
pub fn run_replay_self_test() -> Result<usize, ReplayError> {
    let mut checks = 0usize;
    let mut check = |condition: bool, message: &str| -> Result<(), ReplayError> {
        if !condition {
            return Err(ReplayError::new(format!("自测失败 {message}")));
        }
        checks += 1;
        Ok(())
    };

    // 1. ReplayGeometry reachability & overlap graph checks.
    let geometry = |steps: &[(i64, i64, i64, bool)]| -> ReplayGeometryResult {
        let first = steps[0].0;
        let mut g = ReplayGeometry::new(first, 100, 40);
        for (i, &(offset, top, end, lost)) in steps.iter().enumerate() {
            g.observe(i, offset, first - top, 40 + end - top, lost);
        }
        let last = *steps.last().unwrap();
        g.evaluate(first - last.1, 40 + last.2 - last.1)
    };

    let start = (0i64, 0i64, 0i64, false);
    check(
        geometry(&[start, (100, 0, 100, false)]).status == "unsupported-extension",
        "相邻但零重叠，等高盲接",
    )?;
    check(
        geometry(&[start, (101, 0, 0, true)]).status == "reported-gap",
        "真实缺口，停在首帧",
    )?;
    check(
        geometry(&[start, (101, 0, 0, false)]).status == "unreported-gap",
        "静默遗漏",
    )?;
    check(
        geometry(&[start, (99, 0, 0, true)]).status == "reachable-range-mismatch",
        "一像素重叠不可直接判黄",
    )?;
    check(
        geometry(&[start, (150, 0, 0, true), (75, 0, 150, false)]).status == "complete",
        "回滚搭桥并补上缓存帧",
    )?;
    check(
        geometry(&[start, (150, 0, 150, true), (75, 0, 150, false)])
            .first_violation
            .as_deref()
            .is_some_and(|s| s.contains("f1 ")),
        "后来搭桥不能洗掉先前盲接",
    )?;
    check(
        geometry(&[start, (70, 0, 63, false), (71, 0, 71, false)]).status
            == "unsupported-extension",
        "一度伸到未观测的落点",
    )?;
    check(
        geometry(&[
            (200, 200, 200, false),
            (150, 150, 200, false),
            (30, 150, 200, true),
        ])
        .status
            == "reported-gap",
        "向上缺口以首帧而非轨迹最小值为锚",
    )?;
    check(
        geometry(&[
            (200, 200, 200, false),
            (20, 200, 200, true),
            (320, 200, 200, false),
        ])
        .status
            == "unreported-gap",
        "两侧缺口只提示一侧",
    )?;

    // 2. ReplaySourceMotion raw-frame vs recorded-offset conflict detection.
    let source_conflict =
        |a: i64, b: i64, recorded: i64, periodic: bool| -> Option<SourceMotionConflict> {
            let width = 128usize;
            let height = 120usize;
            let make_image = |left: i64, right: i64| -> Raster {
                let mut pixels = vec![255u8; 4 * width * height];
                for y in 0..height {
                    for x in 0..width {
                        let row = y as i64 + if x < width / 2 { left } else { right };
                        let val = if periodic {
                            row.rem_euclid(8)
                        } else {
                            row
                        };
                        pixels[4 * (y * width + x)] =
                            (x as i64 * 13 + val).rem_euclid(256) as u8;
                    }
                }
                Raster::new(width, height, pixels)
            };
            let mut motion = ReplaySourceMotion::new();
            let _ = motion.observe(&make_image(0, 0), 100, 0, 4..116);
            motion.observe(&make_image(a, b), 100 + recorded, 1, 4..116)
        };

    let conflict = source_conflict(32, 32, 68, false);
    check(
        conflict
            .as_ref()
            .is_some_and(|c| c.observed == 32 && c.recorded == 68 && c.bands == 8),
        "按原帧区分记录位移与实际移动",
    )?;
    check(
        source_conflict(-19, -19, -48, false).map(|c| c.observed) == Some(-19),
        "向上位移冲突应带负号",
    )?;
    check(
        source_conflict(32, 32, 32, false).is_none()
            && source_conflict(32, 32, 33, false).is_none(),
        "取整误差不单列",
    )?;
    check(
        source_conflict(32, 16, 68, false).is_none(),
        "两栏实际位移矛盾时不指认录制问题",
    )?;
    check(
        source_conflict(32, 32, 68, true).is_none(),
        "周期图案不提供录制位移证据",
    )?;

    // 3. Meta::pushes_past_edge & ReplayCrop / ScrollCapturePlan geometry checks.
    let make_meta = |dpr: usize, top: usize, h: usize| -> Meta {
        Meta {
            name: "test".to_string(),
            url: "fixture".to_string(),
            traj: "fast".to_string(),
            dpr,
            viewport: MetaViewport { w: 1200, h: 800 },
            region: MetaRegion {
                top_px: top,
                height_px: h,
            },
            frames: vec![MetaFrame {
                file: "f000.png".to_string(),
                scroll_y: 0.0,
                offset_px: 0,
                timestamp_sec: None,
                last_input_sec: None,
            }],
            max_scroll_y: None,
            axis: None,
        }
    };
    let pushes = |offsets: &[usize], max_scroll_y: Option<f64>| -> Vec<Option<bool>> {
        let m = Meta {
            name: "test".to_string(),
            url: "fixture".to_string(),
            traj: "tail".to_string(),
            dpr: 2,
            viewport: MetaViewport { w: 1200, h: 800 },
            region: MetaRegion {
                top_px: 0,
                height_px: 1600,
            },
            frames: offsets
                .iter()
                .map(|&o| MetaFrame {
                    file: "f.png".to_string(),
                    scroll_y: o as f64 / 2.0,
                    offset_px: o,
                    timestamp_sec: None,
                    last_input_sec: None,
                })
                .collect(),
            max_scroll_y,
            axis: None,
        };
        (0..offsets.len()).map(|i| m.pushes_past_edge(i)).collect()
    };
    check(
        pushes(&[400, 900, 900, 900], Some(450.4)) == vec![None, None, Some(true), Some(true)],
        "停在页底继续往外滚",
    )?;
    check(
        pushes(&[400, 0, 0], None) == vec![None, None, Some(false)],
        "回到页顶继续往外滚",
    )?;
    check(
        pushes(&[0, 0, 300], None) == vec![None, None, None],
        "从页顶起步时停顿不算到顶",
    )?;
    check(
        pushes(&[400, 700, 700], Some(450.0)) == vec![None, None, None],
        "中途停顿不算到底",
    )?;
    check(
        pushes(&[400, 900, 900], None) == vec![None, None, None],
        "没有记录页底位置时不判到底",
    )?;

    let ret = ReplayCrop::new(&make_meta(2, 0, 1600), "short")?;
    let bounds = RectF64::new(0.0, 0.0, 1200.0, 800.0);
    let plan = ScrollCapturePlan::new(
        RectF64::new(0.0, 340.0, 1200.0, 120.0),
        bounds,
        2.0,
        ScrollStitchAxis::Vertical,
    );
    check(
        ret.feed.start == (plan.capture_rect.min_y() * 2.0) as usize
            && ret.feed.len() == (plan.capture_rect.height * 2.0) as usize
            && ret.selection == (680..920)
            && ret.selection_in_feed == Some(plan.selection.clone())
            && ret.feed == (0..1600)
            && plan.alignment == (100..1500),
        "2x 选区、定位带与页端取景",
    )?;
    let clipped = ReplayCrop::new(&make_meta(1, 30, 140), "short")?;
    check(
        clipped.feed.start == 0
            && clipped.selection_in_feed == Some(40..160)
            && clipped.moving_feed() == (30..170),
        "含固定窗口内容的非零滚动区域",
    )?;
    let top = ReplayCrop::new(&make_meta(2, 0, 1600), "short-top")?;
    let bottom = ReplayCrop::new(&make_meta(2, 0, 1600), "short-bottom")?;
    check(
        top.selection == (144..384)
            && bottom.selection == (1344..1584)
            && top.feed == (0..1600)
            && bottom.feed == (0..1600)
            && top.selection_in_feed == Some(144..384),
        "贴边矮选区取整个窗口",
    )?;

    // 4. ReplayPixels & CaseReport verdict threshold checks.
    let w = 48usize;
    let h = 3usize;
    let pitch = w * 4;
    let black = vec![0u8; pitch * h];
    let white = vec![255u8; pitch * h];
    let audit = |output: &[u8], inputs: &[&[u8]]| -> ReplayPixelsResult {
        let mut a = ReplayPixels::new(Raster::new(w, h, output.to_vec()), 40);
        for src in inputs {
            a.observe(&Raster::new(w, h, src.to_vec()), 40, 0..h, 0..h);
        }
        a.result()
    };
    let mut mixed = black.clone();
    mixed[0..pitch / 2].copy_from_slice(&white[0..pitch / 2]);
    check(
        audit(&mixed, &[&black, &white]).mosaic == 1,
        "所有条都匹配但整行没有来源",
    )?;
    let mut speck = black.clone();
    speck[pitch + 17] = 1;
    check(
        audit(&speck, &[&black]).narrow == 1 && audit(&speck, &[&black]).bad == 0,
        "单像素损坏穿过旧四分之一门槛",
    )?;
    check(
        audit(&black, &[&black, &black]).unanimous == h,
        "所有观察一致",
    )?;
    check(
        audit(&black, &[&black, &white]).coherent == h
            && audit(&black, &[&black, &white]).unanimous == 0,
        "动态页只能证明有相同曝光",
    )?;
    let mut shifted = ReplayPixels::new(Raster::new(w, h, black.clone()), 8);
    shifted.observe(&Raster::new(w, h, white.clone()), 9, 1..3, 2..3);
    check(
        shifted.result().no_source == 2 && shifted.result().bad == 3,
        "原帧顶偏、缺证行与选区坐标",
    )?;

    let judged = |p: ReplayPixelsResult,
                  ruler: Option<RulerAuditResult>,
                  source: Option<SourceAgreementResult>|
     -> CaseReport {
        let mut r = CaseReport::new("fixture/fast/full");
        r.pixels = Some(p);
        r.geometry = Some(geometry(&[start]));
        r.output_height = Some(h);
        r.ruler = ruler;
        r.source = source;
        r.evaluate(h);
        r
    };
    check(
        judged(audit(&mixed, &[&black, &white]), None, None).verdict == "✅",
        "仅跨帧合成不加红",
    )?;
    let changed_bands = |bands: usize| -> ReplayPixelsResult {
        let mut out = black.clone();
        for i in 0..bands {
            out[i * pitch / 24] = 1;
        }
        audit(&out, &[&black])
    };
    check(
        changed_bands(6).strict_row_check == "unverified-composite"
            && judged(changed_bands(6), None, None).verdict == "✅",
        "六个分区允许合成",
    )?;
    check(
        changed_bands(7).bad == 1 && judged(changed_bands(7), None, None).verdict == "❌",
        "七个分区沿用错行门槛",
    )?;

    // 5. Sidebar flat-fill classification.
    let panel = |bands: Range<usize>, flat: bool, rows: usize| -> ReplayPixelsResult {
        let pitch = w * 4;
        let mut frame = vec![0u8; pitch * rows];
        let mut out = vec![0u8; pitch * rows];
        for y in 0..rows {
            for b in bands.clone() {
                for x in (b * w / 24)..((b + 1) * w / 24) {
                    frame[y * pitch + x * 4] = (40 + y * 30) as u8;
                    out[y * pitch + x * 4] = if flat { 250 } else { (41 + y * 30) as u8 };
                }
            }
        }
        let mut a = ReplayPixels::new(Raster::new(w, rows, out), 40);
        a.observe(&Raster::new(w, rows, frame), 40, 0..rows, 0..rows);
        a.result()
    };
    check(
        panel(0..8, true, 5).fill == 5 && panel(0..8, true, 5).bad == 0,
        "左缘连成一片的补色单独统计",
    )?;
    check(panel(16..24, true, 5).fill == 5, "右缘的补色同样单独统计")?;
    check(
        panel(8..16, true, 5).bad == 5 && panel(8..16, true, 5).fill == 0,
        "不贴边的整块平色仍算错行",
    )?;
    check(
        panel(0..8, false, 5).bad == 5,
        "逐行不同的错位内容仍算错行",
    )?;
    check(
        panel(0..13, true, 5).bad == 5,
        "超过半幅的平色仍算错行",
    )?;
    check(
        panel(0..8, true, 2).bad == 2 && panel(0..8, true, 3).bad == 3,
        "两三像素粗的横线不算拉伸底色",
    )?;

    // 6. ReplayFixedCopies duplicate detection & sticky-at-pin verification.
    let make_raster = |rows: usize, value: &dyn Fn(usize, usize) -> u8| -> Raster {
        let mut px = vec![0u8; w * 4 * rows];
        for y in 0..rows {
            for x in 0..w {
                px[(y * w + x) * 4] = value(x, y);
                px[(y * w + x) * 4 + 3] = 255;
            }
        }
        Raster::new(w, rows, px)
    };
    let duplicated = |page: &dyn Fn(usize, usize) -> u8,
                      overlay: &dyn Fn(usize, usize) -> Option<u8>,
                      pasted: &[usize],
                      step: usize|
     -> usize {
        let vh = 20usize;
        let output = make_raster(40 + vh, &|x, y| {
            for &p in pasted {
                if y >= p && y < p + vh
                    && let Some(v) = overlay(x, y - p)
                {
                    return v;
                }
            }
            page(x, y)
        });
        let mut copies = ReplayFixedCopies::new(output, 0);
        let mut o = 0usize;
        while o <= 40 {
            let f = make_raster(vh, &|x, y| overlay(x, y).unwrap_or_else(|| page(x, o + y)));
            copies.observe(&f, o as i64, 0..vh);
            o += step;
        }
        copies.finish().rows
    };
    let distinct = |x: usize, y: usize| -> u8 { ((y * 37 + x * 101) % 256) as u8 };
    let button = |x: usize, y: usize| -> Option<u8> {
        if (4..10).contains(&y) && x >= 40 {
            Some(if x.is_multiple_of(2) { 0 } else { (200 - y * 10) as u8 })
        } else {
            None
        }
    };
    check(
        duplicated(&distinct, &button, &[0], 10) == 0,
        "固定块只出现一次",
    )?;
    check(
        duplicated(&distinct, &button, &[0, 30], 10) == 6,
        "固定块被贴进长图两次",
    )?;
    let periodic_page = |x: usize, y: usize| -> u8 { (((y % 10) * 23 + x * 101) % 256) as u8 };
    check(
        duplicated(&periodic_page, &|_, _| None, &[], 10) == 0,
        "按滚动步长周期重复的正文不算固定",
    )?;
    let ruled_edge = |x: usize, y: usize| -> u8 {
        if x < 4 {
            if x.is_multiple_of(2) { 0 } else { 200 }
        } else {
            distinct(x, y)
        }
    };
    let sticky_head = |x: usize, y: usize| -> Option<u8> {
        if y < 3 {
            Some(if x.is_multiple_of(2) { 30 } else { (230 - y * 20) as u8 })
        } else {
            None
        }
    };
    check(
        duplicated(&ruled_edge, &sticky_head, &[0], 4) == 0,
        "吸顶页头盖住一侧时，竖线仍按另一侧认出跟着正文走",
    )?;

    let stuck = |top: usize, sticks: bool| -> ReplayPixelsResult {
        let vh = 20usize;
        let side = |x: usize, y: usize| -> u8 {
            if x.is_multiple_of(2) {
                0
            } else {
                (100 + y * 2) as u8
            }
        };
        let output = make_raster(40 + vh, &|x, y| {
            if x >= 16 {
                distinct(x, y)
            } else if y >= top && y < top + vh {
                side(x, y - top + 6)
            } else if y < vh {
                side(x, y)
            } else {
                250
            }
        });
        let mut pixels = ReplayPixels::new(output.clone(), 0);
        let mut copies = ReplayFixedCopies::new(output, 0);
        for o in (0..=40).step_by(10) {
            let frame = make_raster(vh, &|x, y| {
                if x >= 16 {
                    distinct(x, o + y)
                } else {
                    side(x, y + if sticks { o.min(6) } else { o })
                }
            });
            pixels.observe(&frame, o as i64, 0..vh, 0..vh);
            copies.observe(&frame, o as i64, 0..vh);
        }
        let _ = copies.finish();
        pixels.result_with_pinned(|r, b| copies.pinned(r, b))
    };
    check(
        stuck(6, true).bad == 0 && stuck(6, true).pinned == 6,
        "吸顶侧栏放在吸顶处，首帧没拍到的那截不算错行",
    )?;
    check(stuck(25, true).bad > 0, "吸顶侧栏放在吸顶区间以外仍算错行")?;
    check(
        stuck(12, false).bad > 0,
        "跟着正文走的侧栏错位仍算错行",
    )?;

    // 7. SourceAgreement static pixel mismatch check.
    let original = Raster::new(w, h, black.clone());
    let damaged = Raster::new(w, h, speck.clone());
    let mut agreement = SourceAgreement::new(0..(h as i64));
    agreement.observe(&original, 0, 0..h);
    let source = agreement.compare(&damaged, 0);
    let plain = RulerAuditResult {
        kind: "plain".to_string(),
        x: 0,
        wrong: 0,
        unreadable: 0,
        edge_occluded: 0,
        edge_unverified: 0,
        first_wrong: None,
        first_unreadable: None,
    };
    check(
        source.stable_rows == h
            && source.output_differs_on_stable_rows == 1
            && judged(audit(&speck, &[&black]), Some(plain), Some(source))
                .reasons
                .iter()
                .any(|s| s == "static-pixel-mismatch"),
        "静态参考图的单像素错误仍加红",
    )?;
    agreement.observe(&damaged, 0, 0..h);
    check(
        agreement.compare(&original, 0).varying_rows == 1,
        "原帧冲突独立于待验输出",
    )?;

    // 8. ReplayRuler & RulerAudit checks.
    let ruled = ReplayRuler::new(4, 2);
    let rule_width = 84usize;
    let rule_height = 24usize;
    let marked_rows = |codes: &[Option<u32>]| -> Raster {
        let mut r = Raster::solid(rule_width, codes.len(), [255, 255, 255, 255]);
        for (y, &code) in codes.iter().enumerate() {
            if let Some(c) = code {
                ruled.write_row(r.row_slice_mut(y), c);
            }
        }
        r
    };
    let pair = marked_rows(&[Some(3311), Some(3311)]);
    check(
        RulerAudit::new(ruled, "plain", 14, &pair).result().wrong == 0,
        "2x 同一 CSS 行可出现两次",
    )?;
    let misplaced = RulerAudit::new(ruled, "effects", 15, &pair).result();
    check(
        misplaced.wrong == 1
            && judged(audit(&mixed, &[&black, &white]), Some(misplaced), None).verdict == "❌",
        "一物理像素错位有刻度证据，合成照样加红",
    )?;

    let mut codes: Vec<Option<u32>> = (0..rule_height)
        .map(|y| ReplayRuler::code(y, 2))
        .collect();
    codes[0] = None;
    codes[rule_height - 1] = None;
    let occluded = marked_rows(&codes);
    codes[9] = None;
    let erased = marked_rows(&codes);
    let mut effect = RulerAudit::new(ruled, "effects", 0, &erased);
    effect.observe(&occluded, 0, 0, 0, &erased)?;
    let eff_res = effect.result();
    check(
        eff_res.edge_occluded == 2
            && eff_res.unreadable == 1
            && eff_res.first_unreadable == Some(9)
            && judged(audit(&black, &[&black]), Some(eff_res), None).verdict == "❌",
        "端部真实遮挡允许，内部被抹掉的刻度加红",
    )?;

    // 9. DesktopFixture checks.
    let gentle = DesktopFixture::parse("textedit-full-gentle")?;
    check(
        gentle.verify_size(990, 928).is_err() && gentle.height == 2500,
        "行号连续、只截到慢滚的前 928 px 也要报错",
    )?;
    let updown = DesktopFixture::parse("chrome-short-updown")?;
    let terminal = DesktopFixture::parse("terminal-full-uptop")?;
    check(
        updown.height == 2800
            && updown.ruler_page_top == Some(513)
            && updown.hidden_top == 0
            && terminal.height == 6640,
        "实机矮选区和终端使用各自的滚动距离",
    )?;

    let mut desktop_codes: Vec<Option<u32>> = (0..rule_height)
        .map(|y| ReplayRuler::code(y, 2))
        .collect();
    desktop_codes[0] = None;
    let desktop_accepts = |c: &[Option<u32>]| -> bool {
        let a = RulerAudit::new(ruled, "effects", 0, &marked_rows(c));
        a.verify_desktop_rows(1).is_ok()
    };
    check(desktop_accepts(&desktop_codes), "实机允许标定过的顶端遮挡")?;
    desktop_codes[9] = None;
    check(
        !desktop_accepts(&desktop_codes),
        "实机中段刻度被抹去、前后仍连续时加红",
    )?;
    desktop_codes[9] = ReplayRuler::code(16, 2);
    check(
        !desktop_accepts(&desktop_codes),
        "实机刻度可读但指向其他页行时加红",
    )?;

    let mut changed_edge = occluded.px.clone();
    changed_edge[4 * ruled.x] = 100;
    let other_edge = Raster::new(rule_width, rule_height, changed_edge);
    let mut other_effect = RulerAudit::new(ruled, "effects", 0, &other_edge);
    other_effect.observe(&occluded, 0, 0, 0, &other_edge)?;
    let oe_res = other_effect.result();
    check(
        oe_res.unreadable == 0 && oe_res.edge_unverified == 1,
        "边界帧本已盖住刻度，遮挡像素变化单列待核",
    )?;

    // 10. Exclusive file creation, row crop, PNG encode/decode, and GoldenComparison checks.
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "msnip-replay-selftest-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&dir)?;
    let cleanup = || {
        let _ = fs::remove_dir_all(&dir);
    };

    let res = (|| -> Result<(), ReplayError> {
        let target = dir.join("golden.png");
        save_new(&[1], &target)?;
        let refused = save_new(&[2], &target).is_err();
        let content = fs::read(&target)?;
        check(refused && content == vec![1], "已有 golden 不能覆盖")?;

        let mut stripes = Vec::with_capacity(4 * pitch);
        for y in 0..4usize {
            for _ in 0..w {
                stripes.extend_from_slice(&[(40 * y) as u8, 0, 0, 255]);
            }
        }
        let image = Raster::new(w, 4, stripes.clone());
        let crop = copy_rows(&image, 1..3)?;
        check(
            crop.h == 2 && crop.px == stripes[pitch..3 * pitch],
            "真实 PNG 像素按顶部起算裁切、RGBA 无色序误差",
        )?;

        let png = dir.join("dump.png");
        crop.save_png(&png, false)?;
        check(
            GoldenComparison::compare(&crop, &png).status == "identical",
            "已解码 RGBA 精确对比",
        )?;
        let mut changed = crop.px.clone();
        changed[0] ^= 1;
        check(
            GoldenComparison::compare(&Raster::new(w, 2, changed), &png).status == "pixels",
            "相同尺寸但一个通道变一个单位也会报告 golden 差异",
        )?;
        image.save_png(&png, true)?;
        check(
            GoldenComparison::compare(&crop, &png).status == "size",
            "沿用默认 dump 路径反复导出",
        )?;
        Ok(())
    })();
    cleanup();
    res?;

    Ok(checks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::case::{
        ReplayOptions, replay_synthetic_case, run_corpus, run_synthetic_suite,
    };
    use crate::oracle::{
        CorruptingBackendFactory, CorruptionKind, ReferenceBackendFactory,
        ReferenceStitcherBackend, ReplayFrameInput, ReplayStitcherBackend,
        StitchStepOutcome, StitcherSessionConfig,
    };
    use crate::synthetic_corpus::{
        PageArchetype, SYNTHETIC_HEIGHT, SYNTHETIC_WIDTH, generate_synthetic_case,
    };

    #[test]
    fn ported_replay_self_test_passes_all_checks() {
        let count = run_replay_self_test().expect("ReplaySelfTest must pass");
        assert!(count >= 40, "expected >= 40 ported self-test checks, got {count}");
    }

    #[test]
    fn synthetic_126_corpus_generation_and_oracle_pass() {
        assert_eq!(PageArchetype::ALL.len(), 21);
        let opts = ReplayOptions {
            synthetic_126: true,
            expect: Some(126),
            ..ReplayOptions::default()
        };
        let summary = run_synthetic_suite(&opts, &ReferenceBackendFactory::default(), false)
            .expect("126-case synthetic suite must run");
        assert_eq!(summary.total, 126, "must generate exactly 126 cases");
        assert_eq!(
            summary.failed, 0,
            "all 126 synthetic cases must pass reference oracle, failed: {:?}",
            summary
                .reports
                .iter()
                .filter(|r| r.verdict == "❌")
                .map(|r| (&r.key, &r.reasons, r.pixels.as_ref().map(|p| p.bad)))
                .collect::<Vec<_>>()
        );
        assert_eq!(summary.passed, 126);
        assert_eq!(summary.total_bad_rows, 0);
        assert_eq!(summary.total_fixed_copy_rows, 0);
    }

    #[test]
    fn synthetic_edge_selection_and_tail_auto_modes() {
        // 21 × 3 × 2 = 126 edge-selection cases (short-top, short-bottom).
        let edge_opts = ReplayOptions {
            synthetic_126: true,
            modes: vec!["short-top".to_string(), "short-bottom".to_string()],
            expect: Some(126),
            ..ReplayOptions::default()
        };
        let edge_summary =
            run_synthetic_suite(&edge_opts, &ReferenceBackendFactory::default(), false)
                .expect("126 edge-selection synthetic cases must run");
        assert_eq!(edge_summary.total, 126);
        assert_eq!(edge_summary.failed, 0);
        assert_eq!(edge_summary.total_bad_rows, 0);

        // Tail trajectory triggers confirm_edge and edge_rows supplementation on short mode.
        let tail_opts = ReplayOptions {
            synthetic_126: true,
            trajectories: vec!["tail".to_string()],
            modes: vec!["short".to_string()],
            expect: Some(21),
            ..ReplayOptions::default()
        };
        let tail_summary =
            run_synthetic_suite(&tail_opts, &ReferenceBackendFactory::default(), false)
                .expect("tail synthetic cases must run");
        assert_eq!(tail_summary.total, 21);
        assert_eq!(tail_summary.failed, 0);
        assert!(
            tail_summary
                .reports
                .iter()
                .any(|r| r.edge_rows.is_some_and(|e| e[1] > 0)),
            "tail trajectory in short mode should trigger bottom edge-row supplementation"
        );

        // Auto trajectory works cleanly.
        let auto_opts = ReplayOptions {
            synthetic_126: true,
            trajectories: vec!["auto".to_string()],
            modes: vec!["full".to_string(), "short".to_string()],
            expect: Some(42),
            ..ReplayOptions::default()
        };
        let auto_summary =
            run_synthetic_suite(&auto_opts, &ReferenceBackendFactory::default(), false)
                .expect("auto synthetic cases must run");
        assert_eq!(auto_summary.total, 42);
        assert_eq!(auto_summary.failed, 0);
    }

    #[test]
    fn synthetic_126_real_scroll_context_stitcher_pass() {
        let opts = ReplayOptions {
            synthetic_126: true,
            expect: Some(126),
            ..ReplayOptions::default()
        };
        let summary = run_synthetic_suite(&opts, &crate::ScrollContextBackendFactory, false)
            .expect("126-case suite must run on real ScrollContextStitcher");
        assert_eq!(summary.total, 126);
        assert_eq!(summary.passed, 126, "all 126 synthetic cases must pass on ScrollContextStitcher");
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.total_bad_rows, 0);
        assert_eq!(summary.unverified_composite_cases, 0);
    }

    #[test]
    fn ground_truth_oracle_sanity_and_horizontal_axis() {
        // Plain dense article without overlays should match ground truth pixel-for-pixel.
        let sc = generate_synthetic_case(PageArchetype::TallHighDensityArticle, "updown", "full")
            .expect("generate TallHighDensityArticle");
        assert_eq!(sc.expected_output.w, SYNTHETIC_WIDTH);
        assert_eq!(sc.expected_output.h, 2160);
        let crop = ReplayCrop::new(&sc.meta, "full").unwrap();
        let mut backend = ReferenceStitcherBackend::new(StitcherSessionConfig::from_plan(
            crop.plan,
            crop.selection_in_feed,
        ));
        for (i, f) in sc.meta.frames.iter().enumerate() {
            backend.ingest(ReplayFrameInput {
                index: i,
                frame: &sc.frames[i],
                user_scrolling: sc.meta.user_scrolling(i),
                timestamp_sec: f.timestamp_sec,
                last_input_sec: f.last_input_sec,
                oracle_offset_px: Some(f.offset_px as i64),
            });
        }
        let out = backend.finish_and_render().unwrap();
        assert_eq!(
            GoldenComparison::compare_rasters(&out.image, &sc.expected_output).status,
            "identical"
        );

        // Horizontal timeline rotates cleanly and matches expected wide raster byte-for-byte.
        let hz = generate_synthetic_case(PageArchetype::HorizontalWideTimeline, "fast", "full")
            .expect("generate HorizontalWideTimeline");
        assert!(hz.meta.is_horizontal());
        assert_eq!(hz.expected_output.w, 1440);
        assert_eq!(hz.expected_output.h, SYNTHETIC_WIDTH);
        let report = replay_synthetic_case(
            &hz,
            &ReplayOptions::default(),
            &ReferenceBackendFactory::default(),
        )
        .unwrap();
        assert_eq!(report.verdict, "✅");
        assert_eq!(report.pixels.as_ref().unwrap().bad, 0);
    }

    #[test]
    fn wrong_row_detector_catches_corrupted_stitches() {
        let sc = generate_synthetic_case(PageArchetype::TechDocsStickyHeader, "gentle", "full")
            .unwrap();
        let opts = ReplayOptions::default();

        // 1. Corrupt 12 interior rows.
        let corrupt_rows_factory = CorruptingBackendFactory {
            corruption: CorruptionKind::CorruptRows {
                start_row: 300,
                count: 12,
            },
        };
        let r1 = replay_synthetic_case(&sc, &opts, &corrupt_rows_factory).unwrap();
        assert_eq!(r1.verdict, "❌");
        assert!(r1.reasons.contains(&"legacy-bad-rows".to_string()));
        assert_eq!(r1.pixels.as_ref().unwrap().bad, 12);

        // 2. Shift entire output by 3px (misalignment).
        let shift_factory = CorruptingBackendFactory {
            corruption: CorruptionKind::ShiftRows { shift: 3 },
        };
        let r2 = replay_synthetic_case(&sc, &opts, &shift_factory).unwrap();
        assert_eq!(r2.verdict, "❌");
        assert!(r2.pixels.as_ref().unwrap().bad > 100);
    }

    #[test]
    fn page_break_telemetry_emits_2px_divider_across_unbridgeable_gap() {
        let plan = ScrollCapturePlan::new(
            RectF64::new(0.0, 0.0, SYNTHETIC_WIDTH as f64, SYNTHETIC_HEIGHT as f64),
            RectF64::new(0.0, 0.0, SYNTHETIC_WIDTH as f64, SYNTHETIC_HEIGHT as f64),
            1.0,
            ScrollStitchAxis::Vertical,
        );
        let mut cfg = StitcherSessionConfig::from_plan(plan, None);
        cfg.enable_page_breaks = true;
        let mut backend = ReferenceStitcherBackend::new(cfg);
        let f0 = Raster::solid(SYNTHETIC_WIDTH, SYNTHETIC_HEIGHT, [250, 250, 250, 255]);
        let f1 = Raster::solid(SYNTHETIC_WIDTH, SYNTHETIC_HEIGHT, [240, 244, 250, 255]);

        assert_eq!(
            backend.ingest(ReplayFrameInput {
                index: 0,
                frame: &f0,
                user_scrolling: true,
                timestamp_sec: Some(0.0),
                last_input_sec: Some(0.0),
                oracle_offset_px: Some(0),
            }),
            StitchStepOutcome::Unchanged
        );
        assert!(matches!(
            backend.ingest(ReplayFrameInput {
                index: 1,
                frame: &f0,
                user_scrolling: true,
                timestamp_sec: Some(0.2),
                last_input_sec: Some(0.2),
                oracle_offset_px: Some(120),
            }),
            StitchStepOutcome::Appended { added_px: 120, .. }
        ));
        // Jump across a 900px unbridgeable gap (> 480px viewport) and move steadily in new segment.
        for (idx, off) in [(2, 1100), (3, 1220), (4, 1340)] {
            assert_eq!(
                backend.ingest(ReplayFrameInput {
                    index: idx,
                    frame: &f1,
                    user_scrolling: true,
                    timestamp_sec: Some(idx as f64 * 0.2),
                    last_input_sec: Some(idx as f64 * 0.2),
                    oracle_offset_px: Some(off),
                }),
                StitchStepOutcome::LostOverlap
            );
        }
        let out = backend.finish_and_render().unwrap();
        assert_eq!(out.telemetry.page_breaks.len(), 1);
        let pb = &out.telemetry.page_breaks[0];
        assert_eq!(pb.divider_px, 2);
        assert_eq!(pb.before_segment_px, 120 + SYNTHETIC_HEIGHT);
        assert_eq!(pb.after_segment_px, 240 + SYNTHETIC_HEIGHT);
        assert_eq!(
            out.image.h,
            pb.before_segment_px + pb.divider_px + pb.after_segment_px
        );
    }

    #[test]
    fn json_report_serialization_and_on_disk_corpus_compatibility() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "msnip-replay-corpus-test-{}-{nonce}",
            std::process::id()
        ));
        let case_dir = dir.join("tech-docs-sticky-header").join("gentle");
        fs::create_dir_all(&case_dir).unwrap();

        let sc = generate_synthetic_case(PageArchetype::TechDocsStickyHeader, "gentle", "full")
            .unwrap();
        let meta_json = serde_json::to_vec_pretty(&sc.meta).unwrap();
        fs::write(case_dir.join("meta.json"), meta_json).unwrap();
        for (frame_meta, raster) in sc.meta.frames.iter().zip(&sc.frames) {
            raster.save_png(&case_dir.join(&frame_meta.file), true).unwrap();
        }

        let report_path = dir.join("report.json");
        let opts = ReplayOptions {
            root: dir.clone(),
            modes: vec!["full".to_string(), "short".to_string()],
            trajectories: vec!["gentle".to_string()],
            expect: Some(2),
            save_golden: true,
            report_path: Some(report_path.clone()),
            ..ReplayOptions::default()
        };
        let summary = run_corpus(&opts, &ReferenceBackendFactory::default(), false)
            .expect("on-disk corpus replay must pass");
        assert_eq!(summary.total, 2);
        assert_eq!(summary.passed, 2);
        assert_eq!(summary.failed, 0);

        // Verify JSON report round-trips cleanly.
        let raw_json = fs::read_to_string(&report_path).unwrap();
        let parsed: Vec<CaseReport> = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].verdict, "✅");

        // Compare against saved golden PNGs.
        let cmp_opts = ReplayOptions {
            root: dir.clone(),
            modes: vec!["full".to_string(), "short".to_string()],
            trajectories: vec!["gentle".to_string()],
            expect: Some(2),
            compare: true,
            ..ReplayOptions::default()
        };
        let cmp_summary = run_corpus(&cmp_opts, &ReferenceBackendFactory::default(), false).unwrap();
        assert!(cmp_summary
            .reports
            .iter()
            .all(|r| r.golden.as_ref().is_some_and(|g| g.status == "identical")));

        let _ = fs::remove_dir_all(&dir);
    }
}
