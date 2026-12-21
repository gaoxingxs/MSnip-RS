//! CLI entrypoint for the MSnip M3 Longshot Replay Regression Harness.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use msnip_replay::{
    ReferenceBackendFactory, ReplayError, ReplayOptions, ScrollContextBackendFactory, SuiteSummary,
    check_desktop_image, run_corpus, run_replay_self_test, run_synthetic_suite,
};

const USAGE: &str = "\
msnip-replay --synthetic-126 [--backend core|reference] [--filter SUBSTR] [--mode full,short,short-top,short-bottom] [--traj gentle,fast,updown,auto,tail] [--report JSON] [--expect-cases N]
msnip-replay [--corpus <DIR> | <DIR>] [--backend core|reference] [--filter SUBSTR] [--mode full,short,short-top,short-bottom] [--traj gentle,fast,updown,auto,tail] [--compare | --save-golden] [--dump NAME/TRAJ/MODE] [--dump-to PNG] [--report JSON] [--expect-cases N]
msnip-replay --self-test
msnip-replay --desktop-1x <CASE> <PNG>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    Core,
    Reference,
}

fn parse_options(args: &[String]) -> Result<(ReplayOptions, BackendKind), ReplayError> {
    let mut opts = ReplayOptions::default();
    let mut backend = BackendKind::Core;
    let mut i = 0usize;
    if let Some(first) = args.first()
        && !first.starts_with("--")
    {
        opts.root = PathBuf::from(first);
        i = 1;
    }
    let next_val = |flag: &str, idx: &mut usize| -> Result<String, ReplayError> {
        let Some(v) = args.get(*idx) else {
            return Err(ReplayError::new(format!("{flag} 缺少参数")));
        };
        if v.starts_with("--") {
            return Err(ReplayError::new(format!("{flag} 缺少参数")));
        }
        *idx += 1;
        Ok(v.clone())
    };
    while i < args.len() {
        let flag = args[i].as_str();
        i += 1;
        match flag {
            "--synthetic-126" => opts.synthetic_126 = true,
            "--backend" => {
                backend = match next_val(flag, &mut i)?.as_str() {
                    "core" => BackendKind::Core,
                    "reference" => BackendKind::Reference,
                    other => {
                        return Err(ReplayError::new(format!(
                            "未知 backend {other}（应为 core 或 reference）"
                        )));
                    }
                };
            }
            "--corpus" => opts.root = PathBuf::from(next_val(flag, &mut i)?),
            "--filter" => opts.filter = Some(next_val(flag, &mut i)?),
            "--mode" => {
                opts.modes = next_val(flag, &mut i)?
                    .split(',')
                    .map(str::to_string)
                    .collect();
            }
            "--traj" => {
                opts.trajectories = next_val(flag, &mut i)?
                    .split(',')
                    .map(str::to_string)
                    .collect();
            }
            "--compare" => opts.compare = true,
            "--save-golden" => opts.save_golden = true,
            "--dump" => opts.dump = Some(next_val(flag, &mut i)?),
            "--dump-to" => opts.dump_to = Some(PathBuf::from(next_val(flag, &mut i)?)),
            "--report" => opts.report_path = Some(PathBuf::from(next_val(flag, &mut i)?)),
            "--expect-cases" => {
                let raw = next_val(flag, &mut i)?;
                let count: usize = raw
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| ReplayError::new(format!("用例数无效 {raw}")))?;
                opts.expect = Some(count);
            }
            other => return Err(ReplayError::new(format!("未知参数 {other}\n{USAGE}"))),
        }
    }
    opts.validate()?;
    Ok((opts, backend))
}

fn print_summary(summary: &SuiteSummary, compare: bool) -> bool {
    println!(
        "合计 {} 例，✅ {}，🟡 {}，❌ {}",
        summary.total, summary.passed, summary.partial, summary.failed
    );
    let flagged_cases = summary
        .reports
        .iter()
        .filter_map(|r| r.pixels.as_ref())
        .filter(|p| p.narrow + p.mosaic > 0)
        .count();
    let narrow_total: usize = summary
        .reports
        .iter()
        .filter_map(|r| r.pixels.as_ref())
        .map(|p| p.narrow)
        .sum();
    let mosaic_total: usize = summary
        .reports
        .iter()
        .filter_map(|r| r.pixels.as_ref())
        .map(|p| p.mosaic)
        .sum();
    println!(
        "严格列有待核合成 {flagged_cases} 例，其中主判定通过或诚实缺失 {} 例；少数分区未匹配 {narrow_total} 行，跨帧拼行 {mosaic_total} 行",
        summary.unverified_composite_cases
    );
    println!(
        "错行合计 {} 行；固定元素重复 {} 例 {} 行",
        summary.total_bad_rows, summary.fixed_copy_cases, summary.total_fixed_copy_rows
    );
    if compare {
        let same = summary
            .reports
            .iter()
            .filter(|r| r.golden.as_ref().is_some_and(|g| g.status == "identical"))
            .count();
        let changed = summary
            .reports
            .iter()
            .filter(|r| {
                r.golden
                    .as_ref()
                    .is_some_and(|g| matches!(g.status.as_str(), "pixels" | "size"))
            })
            .count();
        let unavailable = summary.total - same - changed;
        println!("golden 一致 {same}，有变化待核对 {changed}，缺失或未比 {unavailable}");
        if unavailable > 0 {
            return false;
        }
    }
    summary.failed == 0
}

fn run_cli(args: &[String]) -> Result<bool, ReplayError> {
    if args.is_empty() || args == ["--help"] || args == ["-h"] {
        println!("{USAGE}");
        return Ok(true);
    }
    if args == ["--self-test"] {
        let checks = run_replay_self_test()?;
        println!("Replay 自测通过 {checks} 项");
        return Ok(true);
    }
    if args.first().map(String::as_str) == Some("--desktop-1x") {
        if args.len() != 3 {
            return Err(ReplayError::new(USAGE));
        }
        let msg = check_desktop_image(&args[1], &PathBuf::from(&args[2]))?;
        println!("{msg}");
        return Ok(true);
    }
    let (opts, backend) = parse_options(args)?;
    let summary = match backend {
        BackendKind::Core => {
            let factory = ScrollContextBackendFactory;
            if opts.synthetic_126 {
                run_synthetic_suite(&opts, &factory, true)?
            } else {
                run_corpus(&opts, &factory, true)?
            }
        }
        BackendKind::Reference => {
            let factory = ReferenceBackendFactory::default();
            if opts.synthetic_126 {
                run_synthetic_suite(&opts, &factory, true)?
            } else {
                run_corpus(&opts, &factory, true)?
            }
        }
    };
    Ok(print_summary(&summary, opts.compare))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run_cli(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("Replay: {err}");
            ExitCode::FAILURE
        }
    }
}
