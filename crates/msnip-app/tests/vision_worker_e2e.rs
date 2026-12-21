use std::path::PathBuf;
use std::time::{Duration, Instant};

use msnip_core::ocr::{
    BarcodeSymbology, VISION_WORKER_IDLE_TIMEOUT_MS, VISION_WORKER_IDLE_TIMEOUT_SECS,
};
use msnip_core::{AnnotationDocument, Point, Rgba};
use msnip_platform::vision_worker::{
    VISION_WORKER_IDLE_ENV, VisionWorkerHost, VisionWorkerHostConfig,
    resolve_worker_idle_timeout_ms,
};
use msnip_render::text::draw_text_pixmap;
use msnip_render::{
    RedactionOptions, RedactionStyle, RgbaImage, apply_redaction_annotations,
    build_vision_redaction_annotations, redact_vision_boxes,
};
use tiny_skia::{Color, Pixmap};

fn render_text_card(lines: &[&str], width: u32, height: u32, font_size: f64) -> RgbaImage {
    let mut pm = Pixmap::new(width, height).expect("pixmap");
    pm.fill(Color::from_rgba8(250, 250, 252, 255));
    let mut y = 36.0;
    for line in lines {
        draw_text_pixmap(
            &mut pm.as_mut(),
            line,
            Point::new(36.0, y),
            font_size,
            1.0,
            Rgba::new(18, 20, 24, 255),
            false,
            false,
        );
        y += font_size * 1.65;
    }
    RgbaImage::from_pixmap(&pm, 1.0)
}

fn code39_pattern(ch: char) -> &'static str {
    match ch {
        '*' => "nWnnWnWnn",
        '0' => "nnnWWnWnn",
        '1' => "WnnWnnnnW",
        '2' => "nnWWnnnnW",
        '3' => "WnWWnnnnn",
        '4' => "nnnWWnnnW",
        '5' => "WnnWWnnnn",
        '6' => "nnWWWnnnn",
        '7' => "nnnWnnWnW",
        '8' => "WnnWnnWnn",
        '9' => "nnWWnnWnn",
        'A' => "WnnnnWnnW",
        'B' => "nnWnnWnnW",
        'C' => "WnWnnWnnn",
        'D' => "nnnnWWnnW",
        'E' => "WnnnWWnnn",
        'F' => "nnWnWWnnn",
        'G' => "nnnnnWWnW",
        'H' => "WnnnnWWnn",
        'I' => "nnWnnWWnn",
        'J' => "nnnnWWWnn",
        'K' => "WnnnnnnWW",
        'L' => "nnWnnnnWW",
        'M' => "WnWnnnnWn",
        'N' => "nnnnWnnWW",
        'O' => "WnnnWnnWn",
        'P' => "nnWnWnnWn",
        'Q' => "nnnnnnWWW",
        'R' => "WnnnnnWWn",
        'S' => "nnWnnnWWn",
        'T' => "nnnnWnWWn",
        'U' => "WWnnnnnnW",
        'V' => "nWWnnnnnW",
        'W' => "WWWnnnnnn",
        'X' => "nWnnWnnnW",
        'Y' => "WWnnWnnnn",
        'Z' => "nWWnWnnnn",
        '-' => "nWnnnnWnW",
        _ => "nWnnnnWnW",
    }
}

fn encode_code39_bars(payload: &str, narrow_px: usize) -> Vec<bool> {
    let wide_px = narrow_px * 3;
    let mut bars = Vec::new();
    for ch in format!("*{payload}*").chars() {
        for (idx, c) in code39_pattern(ch).chars().enumerate() {
            let is_bar = idx % 2 == 0;
            let w = if c == 'W' { wide_px } else { narrow_px };
            bars.extend(std::iter::repeat_n(is_bar, w));
        }
        bars.extend(std::iter::repeat_n(false, narrow_px));
    }
    bars
}

fn render_two_code39_image(left: &str, right: &str) -> RgbaImage {
    let lb = encode_code39_bars(left, 2);
    let rb = encode_code39_bars(right, 2);
    let quiet = 36usize;
    let gap = 72usize;
    let width = quiet + lb.len() + gap + rb.len() + quiet;
    let height = 140usize;
    let mut rgba = vec![255u8; width * height * 4];

    let mut draw = |bars: &[bool], sx: usize| {
        for y in 28..112 {
            let row = y * width * 4;
            for (i, &dark) in bars.iter().enumerate() {
                if dark {
                    let o = row + (sx + i) * 4;
                    rgba[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
    };
    draw(&lb, quiet);
    draw(&rb, quiet + lb.len() + gap);
    RgbaImage {
        width,
        height,
        scale_factor: 1.0,
        rgba,
    }
}

#[test]
fn vision_worker_default_idle_timeout_is_25_seconds() {
    assert_eq!(VISION_WORKER_IDLE_TIMEOUT_SECS, 25);
    assert_eq!(VISION_WORKER_IDLE_TIMEOUT_MS, 25_000);
    if std::env::var(VISION_WORKER_IDLE_ENV).is_err() {
        assert_eq!(resolve_worker_idle_timeout_ms(), 25_000);
    }
}

#[test]
fn vision_worker_e2e_all_ops_zero_temp_files_and_idle_respawn() {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_msnip-app"));
    assert!(exe.exists(), "msnip-app binary must exist at {}", exe.display());

    // Monitored empty temp directory to prove ZERO temp files are written by worker or backends.
    let monitored_tmp =
        std::env::temp_dir().join(format!("msnip-vision-e2e-tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&monitored_tmp);
    std::fs::create_dir_all(&monitored_tmp).expect("create monitored tmpdir");
    let tmp_str = monitored_tmp.to_string_lossy().to_string();

    let host = VisionWorkerHost::new(VisionWorkerHostConfig {
        executable: Some(exe),
        extra_args: Vec::new(),
        env_overrides: vec![
            (VISION_WORKER_IDLE_ENV.to_string(), "1".to_string()),
            ("TMPDIR".to_string(), tmp_str.clone()),
            ("TEMP".to_string(), tmp_str.clone()),
            ("TMP".to_string(), tmp_str),
        ],
        // Force real subprocess IPC — never mask a worker failure with in-process fallback!
        allow_in_process_fallback: false,
    });

    // 1) OCR round-trip over binary MSVW/MSVR pipe
    let ocr_img = render_text_card(&["MSnip Vision Worker 2026", "Zero Disk Pipe OCR"], 640, 200, 32.0);
    let ocr_resp = host
        .recognize_ocr(
            &ocr_img.rgba,
            ocr_img.width as u32,
            ocr_img.height as u32,
            false,
            false,
        )
        .expect("OCR op via --vision-worker");
    let pid1 = host
        .current_worker_pid()
        .expect("worker subprocess must be alive after first request");
    let joined_ocr: String = ocr_resp
        .observations
        .iter()
        .map(|o| o.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined_ocr.contains("Vision") && joined_ocr.contains("2026") && joined_ocr.contains("OCR"),
        "expected OCR text from worker, got: {joined_ocr:?}"
    );

    // 2) Multi-barcode round-trip (reusing same warm worker PID!)
    let bc_img = render_two_code39_image("WORKER-01", "PIPE-99");
    let barcodes = host
        .detect_barcodes(&bc_img.rgba, bc_img.width as u32, bc_img.height as u32)
        .expect("Barcodes op via --vision-worker");
    assert_eq!(host.current_worker_pid(), Some(pid1), "warm worker should be reused");
    assert_eq!(
        barcodes.len(),
        2,
        "expected BOTH barcodes decoded via --vision-worker, got: {barcodes:?}"
    );
    assert!(
        barcodes
            .iter()
            .any(|b| b.payload == "WORKER-01" && b.symbology == BarcodeSymbology::Code39)
    );
    assert!(
        barcodes
            .iter()
            .any(|b| b.payload == "PIPE-99" && b.symbology == BarcodeSymbology::Code39)
    );

    // 3) SensitiveBoxes (dual-pass) + one-click redaction rendering & atomic AnnotationDocument undo
    let secret_img = render_text_card(
        &["Email: alice@example.com", "Phone: 13812345678"],
        760,
        210,
        32.0,
    );
    let sensitive_boxes = host
        .detect_sensitive_boxes(
            &secret_img.rgba,
            secret_img.width as u32,
            secret_img.height as u32,
        )
        .expect("SensitiveBoxes op via --vision-worker");
    assert!(
        !sensitive_boxes.is_empty(),
        "expected at least one sensitive box detected for email/phone"
    );
    let redacted = redact_vision_boxes(
        &secret_img,
        &sensitive_boxes,
        RedactionOptions {
            style: RedactionStyle::AutoFill,
            padding_px: 2.0,
            corner_radius_px: 2.0,
        },
    );
    assert_ne!(
        redacted.rgba, secret_img.rgba,
        "redaction should modify detected sensitive pixel regions"
    );

    let mut doc = AnnotationDocument::new();
    let anns = build_vision_redaction_annotations(
        &sensitive_boxes,
        (secret_img.width, secret_img.height),
        Point::ZERO,
        1.0,
        RedactionOptions::default(),
        Some(&secret_img),
    );
    let added = apply_redaction_annotations(&mut doc, anns);
    assert_eq!(added, sensitive_boxes.len());
    assert!(doc.undo() && doc.is_empty());

    // 4) Formula (LaTeX) round-trip
    let formula_img = render_text_card(&["a + b = 12"], 480, 140, 34.0);
    let formula_resp = host
        .recognize_formula(
            &formula_img.rgba,
            formula_img.width as u32,
            formula_img.height as u32,
        )
        .expect("Formula op via --vision-worker");
    assert!(
        !formula_resp.observations.is_empty() && !formula_resp.observations[0].text.trim().is_empty(),
        "expected non-empty LaTeX formula observation, got: {:?}",
        formula_resp.observations
    );

    // 5) Prove ZERO temp files were created in monitored TMPDIR
    let entries: Vec<_> = std::fs::read_dir(&monitored_tmp)
        .expect("read monitored tmp")
        .collect();
    assert!(
        entries.is_empty(),
        "expected ZERO temp files written by --vision-worker, found: {entries:?}"
    );

    // 6) Prove idle exit (~1s with MSNIP_VISION_IDLE_SECS=1) and transparent respawn on next request
    let wait_deadline = Instant::now() + Duration::from_secs(4);
    while host.is_worker_running() && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !host.is_worker_running(),
        "worker pid={pid1} should exit cleanly after MSNIP_VISION_IDLE_SECS=1 idle timeout"
    );

    // Next request transparently respawns a fresh --vision-worker PID!
    let respawn_barcodes = host
        .detect_barcodes(&bc_img.rgba, bc_img.width as u32, bc_img.height as u32)
        .expect("host should transparently respawn worker after idle exit");
    let pid2 = host
        .current_worker_pid()
        .expect("fresh worker PID should be alive after respawn");
    assert_ne!(pid1, pid2, "respawned worker must have a new PID");
    assert_eq!(respawn_barcodes.len(), 2);

    // Clean shutdown terminates the respawned worker immediately
    host.shutdown();
    assert!(!host.is_worker_running());

    let _ = std::fs::remove_dir_all(&monitored_tmp);
}
