use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use msnip_core::{Point, Rect};
use msnip_platform::ocr_backends::{
    BackendError, BarcodeScanConfig, BarcodeSymbology, DetectedBarcodeItem, LatexBackend,
    LatexBackendConfig, LatexEngineMode, MultiBarcodeEngine, OcrWordObservation,
    OpenAiVisionConfig, TesseractConfig, TesseractPipeEngine, deduplicate_barcodes,
    encode_rgba_to_bmp24, encode_rgba_to_pgm, encode_rgba_to_png_fast, group_words_into_lines,
    heuristic_unicode_to_latex, infer_latex_from_observations, parse_tesseract_tsv, parse_zbar_xml,
    strip_latex_fences,
};

// ============================================================================
// Synthetic In-Memory Bitmap Text & Multi-Code39 Generators (Zero Disk I/O)
// ============================================================================

/// Draws a crisp geometric sans-serif stroke segment with circular thickness onto RGBA8.
#[allow(clippy::too_many_arguments)]
fn draw_stroke(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    radius: f64,
) {
    let min_x = (x0.min(x1) - radius - 1.0).floor().max(0.0) as usize;
    let max_x = (x0.max(x1) + radius + 1.0).ceil().min(width as f64) as usize;
    let min_y = (y0.min(y1) - radius - 1.0).floor().max(0.0) as usize;
    let max_y = (y0.max(y1) + radius + 1.0).ceil().min(height as f64) as usize;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;

    for py in min_y..max_y {
        for px in min_x..max_x {
            let fx = px as f64 + 0.5;
            let fy = py as f64 + 0.5;
            let t = if len2 > 1e-6 {
                (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist = (fx - cx).hypot(fy - cy);
            if dist <= radius + 0.6 {
                let cov = (radius + 0.6 - dist).clamp(0.0, 1.0);
                let o = (py * width + px) * 4;
                let ink = ((1.0 - cov) * rgba[o] as f64 + cov * 16.0).round() as u8;
                rgba[o] = ink;
                rgba[o + 1] = ink;
                rgba[o + 2] = ink;
                rgba[o + 3] = 255;
            }
        }
    }
}

/// Crisp vector-stroke polylines (normalized `[0..1] x [0..1]`) so Tesseract LSTM reads exact text.
fn vector_glyph(ch: char) -> &'static [&'static [(f64, f64)]] {
    match ch {
        'H' => &[
            &[(0.12, 0.05), (0.12, 0.95)],
            &[(0.88, 0.05), (0.88, 0.95)],
            &[(0.12, 0.50), (0.88, 0.50)],
        ],
        'E' => &[
            &[(0.85, 0.05), (0.15, 0.05), (0.15, 0.95), (0.88, 0.95)],
            &[(0.15, 0.48), (0.76, 0.48)],
        ],
        'L' => &[&[(0.18, 0.05), (0.18, 0.95), (0.86, 0.95)]],
        'O' | '0' => &[&[
            (0.50, 0.05),
            (0.80, 0.14),
            (0.90, 0.50),
            (0.80, 0.86),
            (0.50, 0.95),
            (0.20, 0.86),
            (0.10, 0.50),
            (0.20, 0.14),
            (0.50, 0.05),
        ]],
        'M' => &[&[
            (0.10, 0.95),
            (0.10, 0.05),
            (0.50, 0.65),
            (0.90, 0.05),
            (0.90, 0.95),
        ]],
        'S' => &[&[
            (0.84, 0.18),
            (0.65, 0.05),
            (0.32, 0.05),
            (0.15, 0.20),
            (0.18, 0.40),
            (0.50, 0.49),
            (0.82, 0.59),
            (0.86, 0.79),
            (0.68, 0.95),
            (0.30, 0.95),
            (0.14, 0.82),
        ]],
        'N' => &[&[(0.14, 0.95), (0.14, 0.05), (0.86, 0.95), (0.86, 0.05)]],
        'I' => &[
            &[(0.50, 0.05), (0.50, 0.95)],
            &[(0.28, 0.05), (0.72, 0.05)],
            &[(0.28, 0.95), (0.72, 0.95)],
        ],
        'P' => &[
            &[(0.18, 0.95), (0.18, 0.05), (0.64, 0.05), (0.84, 0.17), (0.84, 0.39), (0.64, 0.52), (0.18, 0.52)],
        ],
        'C' => &[&[
            (0.86, 0.22),
            (0.68, 0.05),
            (0.36, 0.05),
            (0.14, 0.24),
            (0.10, 0.50),
            (0.14, 0.76),
            (0.36, 0.95),
            (0.68, 0.95),
            (0.86, 0.78),
        ]],
        'R' => &[
            &[(0.16, 0.95), (0.16, 0.05), (0.62, 0.05), (0.82, 0.16), (0.82, 0.38), (0.62, 0.50), (0.16, 0.50)],
            &[(0.52, 0.50), (0.86, 0.95)],
        ],
        'T' => &[
            &[(0.10, 0.05), (0.90, 0.05)],
            &[(0.50, 0.05), (0.50, 0.95)],
        ],
        '2' => &[&[
            (0.16, 0.24),
            (0.32, 0.06),
            (0.68, 0.06),
            (0.84, 0.22),
            (0.82, 0.42),
            (0.15, 0.95),
            (0.88, 0.95),
        ]],
        '6' => &[&[
            (0.80, 0.14),
            (0.56, 0.05),
            (0.28, 0.18),
            (0.14, 0.50),
            (0.16, 0.80),
            (0.42, 0.95),
            (0.74, 0.92),
            (0.86, 0.72),
            (0.76, 0.50),
            (0.46, 0.44),
            (0.16, 0.56),
        ]],
        _ => &[],
    }
}

fn render_synthetic_text_rgba(lines: &[&str], glyph_h: usize) -> (Vec<u8>, usize, usize) {
    let glyph_w = (glyph_h as f64 * 0.66).round() as usize;
    let char_adv = (glyph_h as f64 * 0.88).round() as usize;
    let line_adv = (glyph_h as f64 * 1.75).round() as usize;
    let stroke_r = (glyph_h as f64 * 0.068).max(1.8);
    let pad_x = 48;
    let pad_y = 44;
    let max_chars = lines.iter().map(|l| l.len()).max().unwrap_or(1);
    let width = pad_x * 2 + max_chars * char_adv;
    let height = pad_y * 2 + lines.len() * line_adv;
    let mut rgba = vec![255u8; width * height * 4];

    for (li, line) in lines.iter().enumerate() {
        let base_y = (pad_y + li * line_adv) as f64;
        for (ci, ch) in line.chars().enumerate() {
            let base_x = (pad_x + ci * char_adv) as f64;
            for poly in vector_glyph(ch) {
                for seg in poly.windows(2) {
                    draw_stroke(
                        &mut rgba,
                        width,
                        height,
                        base_x + seg[0].0 * glyph_w as f64,
                        base_y + seg[0].1 * glyph_h as f64,
                        base_x + seg[1].0 * glyph_w as f64,
                        base_y + seg[1].1 * glyph_h as f64,
                        stroke_r,
                    );
                }
            }
        }
    }
    (rgba, width, height)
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
    let full = format!("*{payload}*");
    for ch in full.chars() {
        let pat = code39_pattern(ch);
        for (idx, c) in pat.chars().enumerate() {
            let is_bar = idx % 2 == 0;
            let w = if c == 'W' { wide_px } else { narrow_px };
            bars.extend(std::iter::repeat_n(is_bar, w));
        }
        // Inter-character narrow white gap
        bars.extend(std::iter::repeat_n(false, narrow_px));
    }
    bars
}

/// Renders two distinct Code 39 barcodes side-by-side in a single white RGBA8 canvas.
fn render_two_code39_side_by_side(left: &str, right: &str) -> (Vec<u8>, usize, usize) {
    let left_bars = encode_code39_bars(left, 2);
    let right_bars = encode_code39_bars(right, 2);
    let quiet = 36usize;
    let gap = 72usize;
    let width = quiet + left_bars.len() + gap + right_bars.len() + quiet;
    let height = 140usize;
    let mut rgba = vec![255u8; width * height * 4];

    let mut draw_bars = |bars: &[bool], start_x: usize| {
        for y in 28..112 {
            let row = y * width * 4;
            for (i, &dark) in bars.iter().enumerate() {
                if dark {
                    let o = row + (start_x + i) * 4;
                    rgba[o] = 0;
                    rgba[o + 1] = 0;
                    rgba[o + 2] = 0;
                    rgba[o + 3] = 255;
                }
            }
        }
    };

    draw_bars(&left_bars, quiet);
    draw_bars(&right_bars, quiet + left_bars.len() + gap);
    (rgba, width, height)
}

// ============================================================================
// Tests: Image Encoders, Tesseract Pipe OCR, Multi-Barcode, and LaTeX
// ============================================================================

#[test]
fn in_memory_encoders_produce_valid_headers_without_disk_writes() {
    let rgba = vec![200u8; 32 * 24 * 4];
    let bmp = encode_rgba_to_bmp24(&rgba, 32, 24).expect("bmp");
    assert_eq!(&bmp[0..2], b"BM");
    assert_eq!(bmp.len(), 54 + 32 * 3 * 24);

    let pgm = encode_rgba_to_pgm(&rgba, 32, 24).expect("pgm");
    assert!(pgm.starts_with(b"P5\n32 24\n255\n"));

    let png = encode_rgba_to_png_fast(&rgba, 32, 24).expect("png");
    assert_eq!(&png[0..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
}

#[test]
fn tesseract_language_resolution_and_tsv_parsing() {
    let installed_en_only = vec!["eng".to_string(), "osd".to_string()];
    let pref = vec!["chi_sim".to_string(), "eng".to_string()];
    assert_eq!(
        TesseractPipeEngine::resolve_language_spec_from(&pref, &installed_en_only),
        "eng"
    );

    let installed_both = vec!["chi_sim".to_string(), "eng".to_string(), "osd".to_string()];
    assert_eq!(
        TesseractPipeEngine::resolve_language_spec_from(&pref, &installed_both),
        "chi_sim+eng"
    );

    let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
1\t1\t0\t0\t0\t0\t0\t0\t400\t200\t-1\t
5\t1\t1\t1\t1\t1\t40\t20\t80\t24\t96.5\tHELLO
5\t1\t1\t1\t1\t2\t140\t20\t100\t24\t94.0\tWORLD
5\t1\t1\t1\t2\t1\t40\t80\t40\t24\t92.0\t中文
5\t1\t1\t1\t2\t2\t82\t80\t40\t24\t93.0\t测试
";
    let words = parse_tesseract_tsv(tsv, 400, 200, 0.0);
    assert_eq!(words.len(), 4);
    assert_eq!(words[0].text, "HELLO");
    assert!((words[0].rect.x - 0.1).abs() < 1e-6);
    assert!((words[0].rect.y - 0.1).abs() < 1e-6);

    let lines = group_words_into_lines(&words);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "HELLO WORLD");
    assert_eq!(lines[1].text, "中文测试");
}

#[test]
fn real_tesseract_stdin_pipe_extracts_synthetic_text() {
    let engine = TesseractPipeEngine::new(TesseractConfig {
        preferred_languages: vec!["chi_sim".into(), "eng".into()],
        psm: 3,
        dpi: Some(150),
        ..TesseractConfig::default()
    });
    assert!(
        engine.is_available(),
        "tesseract must be installed for real stdin-pipe OCR verification"
    );

    let (rgba, w, h) = render_synthetic_text_rgba(&["HELLO MSNIP 2026", "OCR PIPE TEST"], 42);
    let out = engine
        .recognize_rgba(&rgba, w, h)
        .expect("tesseract stdin pipe OCR should succeed");

    let text = out.plain_text().to_uppercase();
    assert!(
        text.contains("HELLO") && text.contains("MSNIP") && text.contains("2026"),
        "expected line 1 tokens in OCR output, got: {text:?} (words={:?})",
        out.words
    );
    assert!(
        text.contains("OCR") && text.contains("PIPE") && text.contains("TEST"),
        "expected line 2 tokens in OCR output, got: {text:?} (words={:?})",
        out.words
    );
    assert!(out.lines.len() >= 2, "expected 2 grouped lines, got {:?}", out.lines);
    assert!(
        out.lines[0].rect.mid_y() < out.lines[1].rect.mid_y(),
        "line 1 should be vertically above line 2"
    );
    assert!(out.words.iter().all(|w| w.confidence >= 0.0 && w.rect.width > 0.0));
}

#[test]
fn real_zbarimg_and_rust_fallback_decode_two_side_by_side_barcodes() {
    let (rgba, w, h) = render_two_code39_side_by_side("MSNIP-01", "RUST-42");

    // 1) Real zbarimg stdin-pipe multi-barcode decoding
    let zbar_engine = MultiBarcodeEngine::default();
    assert!(
        zbar_engine.is_zbar_available(),
        "zbarimg must be installed for real stdin-pipe multi-barcode verification"
    );
    let zbar_out = zbar_engine
        .scan_rgba(&rgba, w, h)
        .expect("zbarimg scan should succeed");
    assert!(zbar_out.used_zbar);
    assert_eq!(
        zbar_out.items.len(),
        2,
        "expected BOTH barcodes decoded via zbarimg, got: {:?}",
        zbar_out.items
    );

    let left_item = zbar_out
        .items
        .iter()
        .find(|i| i.payload == "MSNIP-01")
        .expect("left barcode MSNIP-01 decoded");
    let right_item = zbar_out
        .items
        .iter()
        .find(|i| i.payload == "RUST-42")
        .expect("right barcode RUST-42 decoded");

    assert_eq!(left_item.symbology, BarcodeSymbology::Code39);
    assert_eq!(right_item.symbology, BarcodeSymbology::Code39);
    assert!(!left_item.polygon.is_empty() && !right_item.polygon.is_empty());
    assert!(
        left_item.rect.mid_x() < 0.5 && right_item.rect.mid_x() > 0.5,
        "expected left/right spatial separation: left={:?}, right={:?}",
        left_item.rect,
        right_item.rect
    );

    // 2) Pure-Rust fallback decoder (zbar disabled) ALSO decodes BOTH codes!
    let rust_engine = MultiBarcodeEngine::new(BarcodeScanConfig {
        use_zbar: false,
        enable_tiled_pass: true,
        ..BarcodeScanConfig::default()
    });
    let rust_out = rust_engine
        .scan_rgba(&rgba, w, h)
        .expect("pure-Rust fallback scan should succeed");
    assert!(!rust_out.used_zbar);
    assert_eq!(
        rust_out.items.len(),
        2,
        "expected BOTH barcodes decoded via pure-Rust fallback, got: {:?}",
        rust_out.items
    );
    assert!(rust_out.items.iter().any(|i| i.payload == "MSNIP-01"));
    assert!(rust_out.items.iter().any(|i| i.payload == "RUST-42"));
}

#[test]
fn zbar_xml_parser_handles_qr_cdata_base64_and_deduplication() {
    let xml = r#"
<barcodes xmlns='http://zbar.sourceforge.net/2008/barcode'>
<source href='-'>
<index num='0'>
<symbol type='QR-CODE' quality='1'><polygon points='+20,+20 +120,+20 +120,+120 +20,+120'/><data><![CDATA[https://msnip.app/a?x=1&y=2]]></data></symbol>
<symbol type='EAN-13' quality='42'><polygon points='+200,+50 +360,+50 +360,+100 +200,+100'/><data format='base64' length='13'>Njk0MjAxMjM0NTY3OA==</data></symbol>
<symbol type='CODE-128' quality='15'><data>A&amp;B&lt;3</data></symbol>
</index>
</source>
</barcodes>
"#;
    let parsed = parse_zbar_xml(xml, 400, 200);
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0].symbology, BarcodeSymbology::QrCode);
    assert!(parsed[0].symbology.is_qr_code());
    assert_eq!(parsed[0].payload, "https://msnip.app/a?x=1&y=2");
    assert!((parsed[0].rect.width - 0.25).abs() < 1e-6);

    assert_eq!(parsed[1].symbology, BarcodeSymbology::Ean13);
    assert_eq!(parsed[1].payload, "6942012345678");

    assert_eq!(parsed[2].symbology, BarcodeSymbology::Code128);
    assert_eq!(parsed[2].payload, "A&B<3");

    // Deduplication merges overlapping identical detections while preserving physically distinct ones
    let dup_a = DetectedBarcodeItem {
        symbology: BarcodeSymbology::QrCode,
        payload: "SAME".into(),
        rect: Rect::new(0.05, 0.1, 0.2, 0.2),
        polygon: vec![Point::new(0.05, 0.1)],
        quality: 10,
    };
    let dup_a_overlap = DetectedBarcodeItem {
        symbology: BarcodeSymbology::QrCode,
        payload: "SAME".into(),
        rect: Rect::new(0.06, 0.11, 0.2, 0.2),
        polygon: vec![Point::new(0.06, 0.11), Point::new(0.26, 0.31)],
        quality: 25,
    };
    let distinct_b = DetectedBarcodeItem {
        symbology: BarcodeSymbology::QrCode,
        payload: "SAME".into(),
        rect: Rect::new(0.7, 0.1, 0.2, 0.2),
        polygon: vec![Point::new(0.7, 0.1)],
        quality: 12,
    };
    let deduped = deduplicate_barcodes(vec![dup_a, dup_a_overlap, distinct_b]);
    assert_eq!(deduped.len(), 2);
    let left_kept = deduped.iter().find(|d| d.rect.x < 0.5).unwrap();
    let right_kept = deduped.iter().find(|d| d.rect.x > 0.5).unwrap();
    assert_eq!(left_kept.quality, 25);
    assert_eq!(right_kept.quality, 12);
}

#[test]
fn latex_offline_spatial_heuristics_external_cmd_and_openai_http_mock() {
    // 1) Offline spatial fraction + superscript/subscript + Unicode normalization
    let obs = vec![
        OcrWordObservation {
            text: "a+b".into(),
            confidence: 95.0,
            rect: Rect::new(0.10, 0.20, 0.20, 0.15),
            block_num: 1,
            par_num: 1,
            line_num: 1,
            word_num: 1,
        },
        OcrWordObservation {
            text: "c+d".into(),
            confidence: 95.0,
            rect: Rect::new(0.10, 0.42, 0.20, 0.15),
            block_num: 1,
            par_num: 1,
            line_num: 2,
            word_num: 1,
        },
        OcrWordObservation {
            text: "=".into(),
            confidence: 98.0,
            rect: Rect::new(0.35, 0.32, 0.05, 0.14),
            block_num: 1,
            par_num: 1,
            line_num: 1,
            word_num: 2,
        },
        OcrWordObservation {
            text: "x".into(),
            confidence: 98.0,
            rect: Rect::new(0.45, 0.30, 0.08, 0.20),
            block_num: 1,
            par_num: 1,
            line_num: 1,
            word_num: 3,
        },
        OcrWordObservation {
            text: "2".into(),
            confidence: 97.0,
            rect: Rect::new(0.54, 0.24, 0.04, 0.10),
            block_num: 1,
            par_num: 1,
            line_num: 1,
            word_num: 4,
        },
    ];
    let inferred = infer_latex_from_observations(&obs);
    assert_eq!(inferred, "\\frac{a+b}{c+d} = x^2");

    assert_eq!(
        heuristic_unicode_to_latex("α × β ≤ π · sin(θ) + ∞"),
        "\\alpha \\times \\beta \\le \\pi \\cdot \\sin(\\theta) + \\infty"
    );
    assert_eq!(
        strip_latex_fences("```latex\n$$E = mc^2$$\n```"),
        "E = mc^2"
    );

    // 2) External CLI pipe mode + strict timeout kill-on-drop test
    let tiny_rgba = vec![255u8; 32 * 32 * 4];
    let ext_backend = LatexBackend::new(LatexBackendConfig {
        mode: LatexEngineMode::ExternalCommand {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                "cat >/dev/null && printf '```latex\\n\\\\frac{1}{2}\\n```'".into(),
            ],
            timeout: Duration::from_secs(3),
        },
        fallback_to_offline: false,
        ..LatexBackendConfig::default()
    });
    let ext_res = ext_backend
        .recognize_rgba(&tiny_rgba, 32, 32)
        .expect("external CLI pipe should succeed");
    assert_eq!(ext_res.latex, "\\frac{1}{2}");
    assert!(!ext_res.used_offline_fallback);

    let timeout_backend = LatexBackend::new(LatexBackendConfig {
        mode: LatexEngineMode::ExternalCommand {
            program: "sh".into(),
            args: vec!["-c".into(), "sleep 5".into()],
            timeout: Duration::from_millis(120),
        },
        fallback_to_offline: false,
        ..LatexBackendConfig::default()
    });
    let err = timeout_backend
        .recognize_rgba(&tiny_rgba, 32, 32)
        .expect_err("hung child should time out and be killed");
    assert!(matches!(err, BackendError::Timeout { .. }), "got {err:?}");

    // 3) OpenAI-compatible HTTP multimodal endpoint (mock local TcpListener + async handle)
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock http");
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut req_buf = Vec::new();
        let mut tmp = [0u8; 4096];
        // Read until Content-Length body arrives
        let mut expected_total: Option<usize> = None;
        loop {
            let n = stream.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            req_buf.extend_from_slice(&tmp[..n]);
            if expected_total.is_none()
                && let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let hdr = String::from_utf8_lossy(&req_buf[..pos]);
                let cl = hdr
                    .lines()
                    .find_map(|l| {
                        let lower = l.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                expected_total = Some(pos + 4 + cl);
            }
            if let Some(tot) = expected_total
                && req_buf.len() >= tot
            {
                break;
            }
        }
        let req_str = String::from_utf8_lossy(&req_buf);
        assert!(
            req_str.contains("data:image/png;base64,"),
            "expected base64 PNG data URL in OpenAI payload"
        );
        let body = r#"{"choices":[{"message":{"content":"$$\\int_0^1 x^2 \\, dx = \\frac{1}{3}$$"}}]}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
    });

    let http_backend = LatexBackend::new(LatexBackendConfig {
        mode: LatexEngineMode::OpenAiCompatibleHttp(OpenAiVisionConfig {
            endpoint_url: format!("http://{addr}/v1/chat/completions"),
            model: "test-vision-vl".into(),
            api_key: "sk-test-token".into(),
            timeout: Duration::from_secs(3),
            max_tokens: 256,
        }),
        fallback_to_offline: false,
        ..LatexBackendConfig::default()
    });
    let handle = http_backend.recognize_rgba_async(tiny_rgba, 32, 32);
    let http_res = handle
        .join()
        .expect("async join")
        .expect("mock OpenAI HTTP call should succeed");
    assert_eq!(http_res.latex, "\\int_0^1 x^2 \\, dx = \\frac{1}{3}");
    assert!(!http_res.used_offline_fallback);
    server.join().expect("server thread");
}
