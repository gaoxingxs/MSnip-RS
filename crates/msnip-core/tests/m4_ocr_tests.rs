use msnip_core::geometry::{Point, Rect, Size};
use msnip_core::i18n::ResolvedLanguage;
use msnip_core::ocr::*;

// ============================================================================
// 1. VisionWorkerProtocolTests.swift port
// ============================================================================

#[test]
fn vision_worker_protocol_header_response_and_rgba_codec() {
    assert_eq!(VISION_WORKER_IDLE_TIMEOUT_SECS, 25);
    assert_eq!(VISION_WORKER_IDLE_TIMEOUT_MS, 25_000);
    assert_eq!(VisionWorkerTimeouts::IDLE_TIMEOUT_SECS, 25);

    // 1. VisionWorkerRequestHeader encode/decode & bounds checks
    let hdr = VisionWorkerRequestHeader::new(
        VisionWorkerOp::Ocr,
        true,
        true,
        120,
        80,
        120 * 80 * 4,
    );
    let encoded_hdr = hdr.encode();
    assert_eq!(encoded_hdr.len(), VisionWorkerRequestHeader::BYTE_SIZE);
    assert_eq!(VisionWorkerRequestHeader::decode(&encoded_hdr), Some(hdr));

    let mut bad_magic = encoded_hdr.clone();
    bad_magic[0] ^= 0xFF;
    assert_eq!(VisionWorkerRequestHeader::decode(&bad_magic), None);

    let mismatch =
        VisionWorkerRequestHeader::new(VisionWorkerOp::Barcodes, false, false, 10, 10, 100)
            .encode();
    assert_eq!(VisionWorkerRequestHeader::decode(&mismatch), None);

    let zero_dim =
        VisionWorkerRequestHeader::new(VisionWorkerOp::SensitiveBoxes, false, false, 0, 10, 0)
            .encode();
    assert_eq!(VisionWorkerRequestHeader::decode(&zero_dim), None);

    let formula_hdr =
        VisionWorkerRequestHeader::new(VisionWorkerOp::Formula, false, false, 2, 2, 16);
    assert_eq!(
        VisionWorkerRequestHeader::decode(&formula_hdr.encode()).map(|h| h.op),
        Some(VisionWorkerOp::Formula)
    );

    // 2. VisionWorkerResponse roundtrip (CJK, emoji, barcodes, sensitive boxes, barcode items)
    let resp = VisionWorkerResponse::new(
        vec![
            OCRLineObservation::new(Rect::new(0.125, 0.25, 0.5, 0.125), "你好 MSnip 🚀"),
            OCRLineObservation::new(Rect::new(0.0, 0.75, 1.0, 0.25), "key = 12345"),
        ],
        vec!["https://example.com/qr".into(), "CODE-128".into()],
        vec![Rect::new(0.25, 0.5, 0.25, 0.125)],
        vec![
            DetectedBarcode::new(
                "https://example.com/qr",
                Rect::new(0.125, 0.25, 0.25, 0.25),
                true,
            ),
            DetectedBarcode::new("CODE-128", Rect::new(0.5, 0.5, 0.375, 0.125), false),
        ],
    );
    let frame = resp.encode_frame();
    let parsed_hdr =
        VisionWorkerResponse::decode_header(&frame[..VisionWorkerResponse::HEADER_BYTE_SIZE])
            .expect("valid response header");
    assert!(parsed_hdr.ok);
    assert_eq!(
        parsed_hdr.payload_length,
        frame.len() - VisionWorkerResponse::HEADER_BYTE_SIZE
    );
    let decoded_resp =
        VisionWorkerResponse::decode_body(&frame[VisionWorkerResponse::HEADER_BYTE_SIZE..])
            .expect("valid response body");
    assert_eq!(decoded_resp, resp);
    assert_eq!(VisionWorkerResponse::decode_frame(&frame), Some(resp));

    // Rich symbology roundtrip
    let rich_resp = VisionWorkerResponse::new(
        vec![],
        vec![],
        vec![],
        vec![
            DetectedBarcode::with_symbology(
                "6901234567890",
                Rect::new(0.125, 0.25, 0.375, 0.125),
                BarcodeSymbology::Ean13,
            ),
            DetectedBarcode::with_symbology(
                "https://msnip.app",
                Rect::new(0.5, 0.25, 0.25, 0.25),
                BarcodeSymbology::Qr,
            ),
        ],
    );
    let rich_frame = rich_resp.encode_frame();
    let rich_decoded = VisionWorkerResponse::decode_frame(&rich_frame).unwrap();
    assert_eq!(rich_decoded, rich_resp);
    assert_eq!(rich_decoded.barcodes, vec!["6901234567890", "https://msnip.app"]);

    // Empty & error frames + truncated body
    let empty_frame = VisionWorkerResponse::default().encode_frame();
    let empty_hdr =
        VisionWorkerResponse::decode_header(&empty_frame[..VisionWorkerResponse::HEADER_BYTE_SIZE])
            .unwrap();
    assert!(empty_hdr.ok);
    assert_eq!(
        VisionWorkerResponse::decode_body(&empty_frame[VisionWorkerResponse::HEADER_BYTE_SIZE..]),
        Some(VisionWorkerResponse::default())
    );
    assert_eq!(VisionWorkerResponse::decode_body(&[1, 2]), None);

    let err_frame = VisionWorkerResponse::encode_error_frame(42);
    let err_hdr = VisionWorkerResponse::decode_header(&err_frame).unwrap();
    assert!(!err_hdr.ok && err_hdr.status == 42 && err_hdr.payload_length == 0);
    assert_eq!(VisionWorkerResponse::decode_frame(&err_frame), None);

    // 3. VisionWorkerCodec RGBA lossless roundtrip
    let src = RgbaImage::new_solid(8, 6, [51, 153, 204, 255]);
    let sampler = src.to_pixel_sampler();
    let extracted = VisionWorkerCodec::extract_rgba(&sampler).expect("extract_rgba");
    assert_eq!(extracted.width, 8);
    assert_eq!(extracted.height, 6);
    assert_eq!(extracted.data.len(), 8 * 6 * 4);
    let rebuilt = VisionWorkerCodec::to_pixel_sampler(extracted.data.clone(), 8, 6)
        .expect("to_pixel_sampler");
    let re_extracted = VisionWorkerCodec::extract_rgba(&rebuilt).expect("re-extract");
    assert_eq!(re_extracted.data, extracted.data);
}

#[test]
fn vision_model_preparation_record_and_timeouts() {
    type Rec = VisionModelPreparationRecord;

    assert!(Rec::needs_preparation(
        VisionModelGroup::Text,
        None,
        "26B123",
        true
    ));

    let ready = Rec::new("26B123", true, true, true);
    assert_eq!(Rec::from_serialized(&ready.serialized()), Some(ready.clone()));
    assert_eq!(ready.serialized(), "26B123|formula,text|1");
    assert_eq!(Rec::new("26B123", true, false, false).serialized(), "26B123|text|0");
    assert_eq!(Rec::new("26B123", false, true, false).serialized(), "26B123|formula|0");
    assert_eq!(Rec::new("26B123", false, false, false).serialized(), "26B123||0");
    assert_eq!(
        Rec::from_serialized("26B123||1"),
        Some(Rec::new("26B123", false, false, true))
    );
    assert_eq!(Rec::from_serialized(""), None);
    assert_eq!(Rec::from_serialized("26B123|text"), None);
    assert_eq!(
        Rec::from_serialized("26B123|text,bogus|0"),
        Some(Rec::new("26B123", true, false, false))
    );

    assert!(!Rec::needs_preparation(
        VisionModelGroup::Text,
        Some(&ready),
        "26B123",
        true
    ));
    assert!(Rec::needs_preparation(
        VisionModelGroup::Text,
        Some(&ready),
        "26C45",
        true
    ));
    assert!(Rec::needs_preparation(
        VisionModelGroup::Text,
        Some(&ready),
        "26B123",
        false
    ));

    let text_only = Rec::new("26B123", true, false, true);
    assert!(Rec::needs_preparation(
        VisionModelGroup::Formula,
        Some(&text_only),
        "26B123",
        true
    ));

    let no_dir = Rec::new("26B123", true, false, false);
    assert!(!Rec::needs_preparation(
        VisionModelGroup::Text,
        Some(&no_dir),
        "26B123",
        false
    ));

    let after_upgrade = Rec::marking(VisionModelGroup::Text, Some(&ready), "26C45", true);
    assert_eq!(after_upgrade, Rec::new("26C45", true, false, true));

    let same_build = Rec::marking(VisionModelGroup::Text, Some(&ready), "26B123", true);
    assert!(same_build.text_ready && same_build.formula_ready);

    let wiped = Rec::marking(
        VisionModelGroup::Formula,
        Some(&Rec::new("26B123", true, false, true)),
        "26B123",
        false,
    );
    assert!(!wiped.text_ready && wiped.formula_ready);
    assert!(
        wiped.cache_dir_seen
            && Rec::needs_preparation(VisionModelGroup::Formula, Some(&wiped), "26B123", false)
    );

    let invalidated = Rec::validated(Some(&ready), "26B123", false);
    assert_eq!(invalidated, Rec::new("26B123", false, false, true));
    let text_rebuilt = Rec::marking(VisionModelGroup::Text, Some(&invalidated), "26B123", true);
    assert!(
        text_rebuilt.text_ready
            && !text_rebuilt.formula_ready
            && Rec::needs_preparation(
                VisionModelGroup::Formula,
                Some(&text_rebuilt),
                "26B123",
                true
            )
    );
    assert_eq!(
        Rec::validated(None, "26B123", false),
        Rec::new("26B123", false, false, false)
    );
    assert_eq!(Rec::validated(Some(&ready), "26B123", true), ready);

    assert_eq!(
        VisionModelGroup::from_op(VisionWorkerOp::Formula),
        VisionModelGroup::Formula
    );
    assert_eq!(
        VisionModelGroup::from_op(VisionWorkerOp::SensitiveBoxes),
        VisionModelGroup::Text
    );
    assert_eq!(
        VisionModelGroup::from_op(VisionWorkerOp::Barcodes),
        VisionModelGroup::Text
    );
    assert!(!VisionModelGroup::proves_prepared(VisionWorkerOp::Barcodes));
    assert!(VisionModelGroup::proves_prepared(VisionWorkerOp::Ocr));

    assert_eq!(
        VisionWorkerTimeouts::read_timeout_ms(VisionWorkerOp::Ocr, false, true, false),
        12_000
    );
    assert_eq!(
        VisionWorkerTimeouts::read_timeout_ms(VisionWorkerOp::Ocr, false, false, false),
        22_000
    );
    assert_eq!(
        VisionWorkerTimeouts::read_timeout_ms(VisionWorkerOp::Barcodes, false, true, false),
        6_000
    );
    assert_eq!(
        VisionWorkerTimeouts::read_timeout_ms(VisionWorkerOp::Ocr, true, true, false),
        22_000
    );
    assert!(
        VisionWorkerTimeouts::read_timeout_ms(VisionWorkerOp::Formula, false, true, true) >= 60_000
    );
}

// ============================================================================
// 2. OCRFormatterTests.swift + EraserAndLatexTests.swift (OCR/LaTeX parts)
// ============================================================================

#[test]
fn ocr_text_formatter_modes_columns_indentation_and_transcript() {
    let items = vec![
        OCRLineObservation::new(
            Rect::new(0.08, 0.80, 0.84, 0.06),
            "MSnip 是一款纯原生超轻量级",
        ),
        OCRLineObservation::new(Rect::new(0.08, 0.72, 0.42, 0.06), "截图与贴图工具。"),
        OCRLineObservation::new(Rect::new(0.08, 0.54, 0.83, 0.06), "Pure native frame-"),
        OCRLineObservation::new(Rect::new(0.08, 0.46, 0.82, 0.06), "work with zero external"),
        OCRLineObservation::new(Rect::new(0.08, 0.38, 0.38, 0.06), "dependencies."),
        OCRLineObservation::new(Rect::new(0.08, 0.28, 0.50, 0.06), "• 支持左图实况划词"),
        OCRLineObservation::new(Rect::new(0.08, 0.20, 0.52, 0.06), "• 支持桌面贴图直接取字"),
    ];

    let preserved = OCRTextFormatter::format(&items, OCRLayoutMode::PreserveLines);
    assert_eq!(preserved.split('\n').count(), 7);

    let merged = OCRTextFormatter::format(&items, OCRLayoutMode::MergeParagraphs);
    assert!(merged.contains("MSnip 是一款纯原生超轻量级截图与贴图工具。"));
    assert!(merged.contains("Pure native framework with zero external dependencies."));
    assert!(merged.contains("\n\n• 支持左图实况划词\n\n• 支持桌面贴图直接取字"));

    // Same-row multi-column sorting & tab gap
    let row_segments = vec![
        OCRLineObservation::new(Rect::new(0.62, 0.50, 0.25, 0.05), "⌘3 识字"),
        OCRLineObservation::new(Rect::new(0.10, 0.51, 0.25, 0.05), "⌘1 截图"),
    ];
    assert_eq!(
        OCRTextFormatter::format(&row_segments, OCRLayoutMode::PreserveLines),
        "⌘1 截图    ⌘3 识字"
    );

    // Pure-text transcript merging
    let raw_transcript = "\
第一行铺满整段宽度的中文内容测试文本在这里继续延伸
接着第二行句尾结束。
- 列表项一独立保留
Build ultra-lightweight na-
tive macOS apps.";
    let merged_trans = OCRTextFormatter::merge_transcript_lines(raw_transcript);
    assert!(merged_trans.contains("延伸接着第二行句尾结束。"));
    assert!(merged_trans.contains("native macOS apps."));

    // Two-column document reading order
    let two_col = vec![
        OCRLineObservation::new(Rect::new(0.04, 0.80, 0.36, 0.05), "Left line one"),
        OCRLineObservation::new(Rect::new(0.56, 0.80, 0.36, 0.05), "Right line one"),
        OCRLineObservation::new(Rect::new(0.04, 0.73, 0.36, 0.05), "Left line two"),
        OCRLineObservation::new(Rect::new(0.56, 0.73, 0.36, 0.05), "Right line two"),
        OCRLineObservation::new(Rect::new(0.04, 0.66, 0.36, 0.05), "Left line three."),
        OCRLineObservation::new(Rect::new(0.56, 0.66, 0.36, 0.05), "Right line three."),
    ];
    let merged_cols = OCRTextFormatter::format(&two_col, OCRLayoutMode::MergeParagraphs);
    assert!(merged_cols.starts_with("Left line one Left line two Left line three."));
    assert!(merged_cols.contains("Right line one Right line two Right line three."));

    // Preserved code indentation + inline joiner + zero-width sanitization
    let code_lines = vec![
        OCRLineObservation::new(Rect::new(0.05, 0.80, 0.40, 0.06), "func demo() {"),
        OCRLineObservation::new(Rect::new(0.18, 0.70, 0.35, 0.06), "return 42"),
        OCRLineObservation::new(Rect::new(0.05, 0.60, 0.05, 0.06), "}"),
    ];
    let preserved_code = OCRTextFormatter::format(&code_lines, OCRLayoutMode::PreserveLines);
    assert!(preserved_code.contains("\n  return 42\n") || preserved_code.contains("\n    return 42\n"));
    assert_eq!(OCRTextFormatter::smart_inline_joiner("foo(", "bar"), "");
    assert_eq!(OCRTextFormatter::smart_inline_joiner("bar", ");"), "");
    assert_eq!(OCRTextFormatter::sanitize_line("\u{200B}Hello\u{FEFF} "), "Hello");
}

#[test]
fn ocr_default_presentation_and_auto_open_policy() {
    let screen = Size::new(1920.0, 1080.0);
    let small = Size::new(600.0, 120.0);
    let tall = Size::new(500.0, 520.0);
    let wide = Size::new(1500.0, 480.0);
    let default_policy = OCRAutoOpenPolicy::DEFAULT;

    assert_eq!(
        OCRDefaultPresentation::Auto.decide(small, screen, false, false, &default_policy),
        OCRPresentationDecision::new(false, true)
    );
    assert!(
        OCRDefaultPresentation::Auto
            .decide(tall, screen, false, false, &default_policy)
            .opens_dual_pane
    );
    assert!(
        OCRDefaultPresentation::Auto
            .decide(wide, screen, false, false, &default_policy)
            .opens_dual_pane
    );
    assert!(
        !OCRDefaultPresentation::Auto
            .decide(Size::new(1500.0, 300.0), screen, false, false, &default_policy)
            .opens_dual_pane
    );
    assert!(
        OCRDefaultPresentation::Auto
            .decide(small, screen, true, false, &default_policy)
            .opens_dual_pane
    );
    assert_eq!(
        OCRDefaultPresentation::Auto.decide(small, screen, false, true, &default_policy),
        OCRPresentationDecision::new(true, false)
    );
    assert_eq!(
        OCRDefaultPresentation::Auto.decide(tall, screen, false, true, &default_policy),
        OCRPresentationDecision::new(false, false)
    );
    assert_eq!(
        OCRDefaultPresentation::SilentCopy.decide(tall, screen, true, false, &default_policy),
        OCRPresentationDecision::new(false, false)
    );
    assert!(
        OCRDefaultPresentation::SilentCopy
            .decide(small, screen, false, true, &default_policy)
            .opens_dual_pane
    );
    assert!(
        OCRDefaultPresentation::DualPane
            .decide(small, screen, false, false, &default_policy)
            .opens_dual_pane
    );
    assert_eq!(
        OCRDefaultPresentation::DualPane.decide(small, screen, false, true, &default_policy),
        OCRPresentationDecision::new(false, false)
    );

    let fifteen = (1..=15)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!OCRAutoPresentation::needs_review(
        &format!("{fifteen}\n\n  \n"),
        false,
        &default_policy
    ));
    assert!(OCRAutoPresentation::needs_review(
        &format!("{fifteen}\nline 16"),
        false,
        &default_policy
    ));
    assert!(OCRAutoPresentation::needs_review("a\tb", true, &default_policy));

    // Custom policy & parse_limit
    let custom_policy = OCRAutoOpenPolicy::new(5, 40, false, false);
    assert_eq!(
        OCRDefaultPresentation::Auto.decide(tall, screen, true, false, &custom_policy),
        OCRPresentationDecision::new(false, true)
    );
    assert!(!OCRAutoPresentation::needs_review("a\tb", true, &custom_policy));
    let six_lines = (1..=6)
        .map(|i| format!("L{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(OCRAutoPresentation::needs_review(&six_lines, false, &custom_policy));
    assert!(OCRAutoPresentation::needs_review(
        &"字".repeat(41),
        false,
        &custom_policy
    ));
    assert!(!OCRAutoPresentation::needs_review(
        &"字 ".repeat(30),
        false,
        &custom_policy
    ));

    let all_off = OCRAutoOpenPolicy::new(0, 0, false, false);
    assert!(
        !OCRDefaultPresentation::Auto
            .decide(small, screen, false, false, &all_off)
            .reviews_long_result
    );
    assert!(!OCRAutoPresentation::needs_review(
        &"a\n".repeat(50),
        true,
        &all_off
    ));

    assert_eq!(
        OCRAutoOpenPolicy::parse_limit("", OCRAutoOpenPolicy::LINE_LIMIT_RANGE, 15),
        0
    );
    assert_eq!(
        OCRAutoOpenPolicy::parse_limit("不限", OCRAutoOpenPolicy::LINE_LIMIT_RANGE, 15),
        0
    );
    assert_eq!(
        OCRAutoOpenPolicy::parse_limit("20行", OCRAutoOpenPolicy::LINE_LIMIT_RANGE, 15),
        20
    );
    assert_eq!(
        OCRAutoOpenPolicy::parse_limit("999", OCRAutoOpenPolicy::LINE_LIMIT_RANGE, 15),
        200
    );
    assert_eq!(
        OCRAutoOpenPolicy::parse_limit("abc", OCRAutoOpenPolicy::LINE_LIMIT_RANGE, 15),
        15
    );
}

#[test]
fn ocr_strip_planner_and_image_preprocessor() {
    assert_eq!(OCRStripPlanner::strips_default(3600, 620).len(), 1);
    let plan = OCRStripPlanner::strips_default(11468, 620);
    assert!(plan.len() >= 5);
    assert_eq!(plan.first().unwrap().range.start, 0);
    assert_eq!(plan.last().unwrap().range.end, 11468);
    assert!(plan.iter().all(|s| s.range.len() == 2480));
    assert!(
        plan.windows(2)
            .all(|w| w[0].range.end - w[1].range.start >= OCRStripPlanner::DEFAULT_OVERLAP)
    );
    assert!(plan.windows(2).all(|w| w[0].owned.end == w[1].owned.start));
    assert_eq!(plan.first().unwrap().owned.start, 0);
    assert_eq!(plan.last().unwrap().owned.end, 11468);
    assert!(
        plan.iter()
            .all(|s| s.range.start <= s.owned.start && s.owned.end <= s.range.end)
    );

    // Line at y=2400..2430 lies in the overlap of strip 0 & 1 and must be kept exactly once.
    let line_top = 2400usize;
    let line_bottom = 2430usize;
    let mut strip_obs = Vec::new();
    let mut kept = 0usize;
    for strip in &plan {
        if strip.range.start <= line_top && line_bottom <= strip.range.end {
            let span = strip.range.len() as f64;
            let local = Rect::new(
                0.1,
                (strip.range.end - line_bottom) as f64 / span,
                0.5,
                (line_bottom - line_top) as f64 / span,
            );
            let full = OCRStripPlanner::map_box(local, strip.range.clone(), 11468, true);
            assert!((full.min_y() - (11468 - line_bottom) as f64 / 11468.0).abs() < 1e-6);
            assert!((full.height - 30.0 / 11468.0).abs() < 1e-6);
            let pos = OCRStripPlanner::center_position(full, 11468, true) as usize;
            if strip.owned.contains(&pos) {
                kept += 1;
            }
            strip_obs.push((strip.clone(), vec![OCRLineObservation::new(local, "Overlap line")]));
        }
    }
    assert_eq!(kept, 1);
    let merged_strips = OCRStripPlanner::merge_strip_observations(&strip_obs, 11468, true);
    assert_eq!(merged_strips.len(), 1);
    assert_eq!(merged_strips[0].text, "Overlap line");

    // Horizontal long strip coordinate mapping
    let wide_plan = OCRStripPlanner::strips_default(9000, 400);
    let wbox = OCRStripPlanner::map_box(
        Rect::new(0.5, 0.2, 0.1, 0.3),
        wide_plan[1].range.clone(),
        9000,
        false,
    );
    let expected_x =
        (wide_plan[1].range.start as f64 + 0.5 * wide_plan[1].range.len() as f64) / 9000.0;
    assert!((wbox.min_x() - expected_x).abs() < 1e-6 && (wbox.min_y() - 0.2).abs() < 1e-9);

    // Preprocessor padding rules: unscaled tall image pads vertically only; landscape & upscaled pad 4 sides.
    let tall_prep = OCRImagePreprocessor::prepare(&RgbaImage::new_solid(620, 2480, [26, 26, 26, 255]));
    assert_eq!(tall_prep.image.width, 620);
    assert_eq!(tall_prep.content_normalized_rect.min_x(), 0.0);
    assert_eq!(tall_prep.content_normalized_rect.width, 1.0);
    assert!(tall_prep.image.height > 2480);

    let tall_mapped = tall_prep.map_box_back(Rect::new(
        0.2,
        tall_prep.content_normalized_rect.min_y(),
        0.5,
        tall_prep.content_normalized_rect.height,
    ));
    assert!((tall_mapped.min_x() - 0.2).abs() < 1e-6);
    assert!(tall_mapped.min_y().abs() < 1e-6);
    assert!((tall_mapped.height - 1.0).abs() < 1e-6);

    let screen_prep =
        OCRImagePreprocessor::prepare(&RgbaImage::new_solid(1920, 1080, [26, 26, 26, 255]));
    assert!(screen_prep.image.width > 1920 && screen_prep.content_normalized_rect.min_x() > 0.0);

    let small_tall =
        OCRImagePreprocessor::prepare(&RgbaImage::new_solid(300, 900, [26, 26, 26, 255]));
    assert!(small_tall.upscale_factor > 1.05 && small_tall.content_normalized_rect.min_x() > 0.0);

    let small_img = RgbaImage::new_solid(120, 40, [31, 36, 46, 255]);
    let prep = OCRImagePreprocessor::prepare(&small_img);
    assert!(prep.upscale_factor >= 2.0);
    assert!(prep.image.width > small_img.width * 2);
    let mapped = prep.map_box_back(prep.content_normalized_rect);
    assert!(mapped.min_x().abs() < 0.002 && mapped.min_y().abs() < 0.002);
    assert!((mapped.width - 1.0).abs() < 0.002 && (mapped.height - 1.0).abs() < 0.002);

    // Contrast-sharpen sensitive pass produces valid same-dimension enhanced buffer
    let sens = OCRImagePreprocessor::prepare_for_sensitive_pass(&small_img);
    assert_eq!(sens.image.width, prep.image.width);
    assert_eq!(sens.image.height, prep.image.height);
}

#[test]
fn ocr_latex_config_json_path_and_post_processor() {
    // Vision profile resolution priority: preferred -> active -> first ready LLM (skipping non-LLM)
    let apple = VisionProfileCandidate::new("apple", "Apple Native", true, false, true);
    let llm1 = VisionProfileCandidate::new("llm1", "Relay1", true, true, true);
    let llm2 = VisionProfileCandidate::new("llm2", "Relay2", true, true, true);
    let profiles = vec![apple, llm1, llm2];

    assert_eq!(
        OCRRecognitionConfig::resolve_vision_profile(Some("llm2"), Some("llm1"), &profiles)
            .map(|p| p.id.as_str()),
        Some("llm2")
    );
    assert_eq!(
        OCRRecognitionConfig::resolve_vision_profile(None, Some("llm1"), &profiles)
            .map(|p| p.id.as_str()),
        Some("llm1")
    );
    assert_eq!(
        OCRRecognitionConfig::resolve_vision_profile(None, Some("apple"), &profiles)
            .map(|p| p.id.as_str()),
        Some("llm1")
    );

    assert_eq!(OCREngineKind::ALL.len(), 6);
    assert!(OCREngineKind::ALL.contains(&OCREngineKind::BaiduOcr));
    assert!(OCREngineKind::ALL.contains(&OCREngineKind::CustomHttp));

    // Custom HTTP OCR JSON path extraction with `*` array wildcard
    let umi_json = r#"{"code":100,"data":[{"text":"第一行"},{"text":"第二行"}]}"#.as_bytes();
    let baidu_json = br#"{"words_result":[{"words":"Hello"},{"words":"MSnip"}]}"#;
    assert_eq!(
        OCRRecognitionConfig::extract_custom_ocr_text(umi_json, "data.*.text").as_deref(),
        Some("第一行\n第二行")
    );
    assert_eq!(
        OCRRecognitionConfig::extract_custom_ocr_text(baidu_json, "words_result.*.words")
            .as_deref(),
        Some("Hello\nMSnip")
    );
    assert_eq!(
        OCRRecognitionConfig::extract_custom_ocr_text(b"  plain text  ", "data.*.text").as_deref(),
        Some("plain text")
    );

    // LaTeX fence/delimiter stripping & 4 wrap formats
    let messy = "```latex\n$$\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n```";
    let clean = LatexPostProcessor::strip_fences_and_delimiters(messy);
    assert_eq!(clean, "\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}");
    assert_eq!(
        LatexWrapFormat::InlineDollar.wrap(messy),
        "$\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$"
    );
    assert_eq!(
        LatexWrapFormat::BlockDollar.wrap(&clean),
        "$$\n\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n$$"
    );
    assert_eq!(
        LatexWrapFormat::DisplayBrackets.wrap(&clean),
        "\\[\n\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n\\]"
    );

    // Unicode math heuristic conversion
    let converted = LatexPostProcessor::heuristic_unicode_to_latex("∑ x² + α ≤ ∞");
    assert!(converted.contains("\\sum"));
    assert!(converted.contains("x^2"));
    assert!(converted.contains("\\alpha"));
    assert!(converted.contains("\\leq"));
    assert!(converted.contains("\\infty"));
}

// ============================================================================
// 3. OCRLayoutRegressionTests.swift + V030 table/paragraph tests
// ============================================================================

#[test]
fn ocr_table_layout_regression_and_paragraph_grouper() {
    let geometry: [(&str, Rect); 11] = [
        ("header", Rect::new(32.0, 140.0, 400.0, 27.0)),
        ("Item", Rect::new(30.0, 285.0, 54.0, 24.0)),
        ("Qty", Rect::new(141.0, 284.0, 49.0, 27.0)),
        ("Total", Rect::new(245.0, 285.0, 62.0, 23.0)),
        ("Orchid", Rect::new(32.0, 332.0, 82.0, 23.0)),
        ("3", Rect::new(159.0, 332.0, 21.0, 22.0)),
        ("42", Rect::new(264.0, 332.0, 38.0, 23.0)),
        ("Maple", Rect::new(32.0, 378.0, 76.0, 25.0)),
        ("5", Rect::new(164.0, 378.0, 17.0, 22.0)),
        ("70", Rect::new(265.0, 378.0, 38.0, 22.0)),
        ("footer", Rect::new(32.0, 438.0, 150.0, 31.0)),
    ];

    for frame in [
        Rect::new(0.0, 0.0, 840.0, 530.0),
        Rect::new(18.0, 269.0, 310.0, 144.0),
    ] {
        let obs: Vec<OCRLineObservation> = geometry
            .iter()
            .filter_map(|(text, rect)| {
                if !frame.contains_rect(*rect) {
                    return None;
                }
                let norm = Rect::new(
                    (rect.min_x() - frame.min_x()) / frame.width,
                    (frame.max_y() - rect.max_y()) / frame.height,
                    rect.width / frame.width,
                    rect.height / frame.height,
                );
                Some(OCRLineObservation::new(norm, *text))
            })
            .collect();

        let missing: Vec<OCRLineObservation> =
            obs.iter().filter(|o| o.text != "3").cloned().collect();
        let layout = OCRTableLayout::detect(&missing, frame.size()).expect("table layout");
        let target = Point::new(170.0 - frame.min_x(), 343.0 - frame.min_y());
        assert_eq!(
            layout.rows,
            vec![
                vec!["Item", "Qty", "Total"],
                vec!["Orchid", "", "42"],
                vec!["Maple", "5", "70"],
            ]
        );
        assert_eq!(layout.missing_cell_rects.len(), 1);
        assert!(layout.missing_cell_rects[0].contains_point(target));

        let table = OCRTableFormatter::extract_table(&obs, frame.size()).expect("table");
        assert_eq!(table.tsv, "Item\tQty\tTotal\nOrchid\t3\t42\nMaple\t5\t70");
        assert!(table.markdown.contains("| Orchid | 3 | 42 |"));
        assert!(OCRTableFormatter::is_table(&obs, frame.size()));
    }

    // V030 3x3 table with pipe escaping & non-table prose rejection
    let table_obs = vec![
        OCRLineObservation::new(Rect::new(0.05, 0.80, 0.18, 0.04), "Name"),
        OCRLineObservation::new(Rect::new(0.40, 0.80, 0.16, 0.04), "Role"),
        OCRLineObservation::new(Rect::new(0.72, 0.80, 0.15, 0.04), "Score"),
        OCRLineObservation::new(Rect::new(0.05, 0.65, 0.18, 0.04), "Alice"),
        OCRLineObservation::new(Rect::new(0.40, 0.65, 0.18, 0.04), "Eng|Core"),
        OCRLineObservation::new(Rect::new(0.72, 0.65, 0.12, 0.04), "98"),
        OCRLineObservation::new(Rect::new(0.05, 0.50, 0.16, 0.04), "Bob"),
        OCRLineObservation::new(Rect::new(0.40, 0.50, 0.15, 0.04), "Design"),
        OCRLineObservation::new(Rect::new(0.72, 0.50, 0.12, 0.04), "95"),
    ];
    let tbl = OCRTableFormatter::extract_table_default(&table_obs).expect("3x3 table");
    assert_eq!(tbl.rows.len(), 3);
    assert_eq!(tbl.column_count, 3);
    assert!(tbl.markdown.contains("| Name | Role | Score |"));
    assert!(tbl.markdown.contains("Eng\\|Core"));
    assert!(tbl.tsv.contains("Alice\tEng|Core\t98"));

    let prose_obs = vec![
        OCRLineObservation::new(
            Rect::new(0.10, 0.80, 0.75, 0.04),
            "This is the first line of a normal paragraph",
        ),
        OCRLineObservation::new(
            Rect::new(0.10, 0.74, 0.72, 0.04),
            "and it continues smoothly onto a second line.",
        ),
    ];
    assert_eq!(OCRTableFormatter::extract_table_default(&prose_obs), None);

    // OCRParagraphGrouper
    let grouped = OCRParagraphGrouper::group(&prose_obs);
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0].line_count, 2);
    assert!(grouped[0].text.contains("paragraph and it"));

    let split_cols = OCRParagraphGrouper::group(&[
        OCRLineObservation::new(Rect::new(0.05, 0.80, 0.15, 0.04), "Save"),
        OCRLineObservation::new(Rect::new(0.65, 0.80, 0.15, 0.04), "Cancel"),
    ]);
    assert_eq!(split_cols.len(), 2);

    let list_blocks = OCRParagraphGrouper::group(&[
        OCRLineObservation::new(
            Rect::new(0.03, 0.80, 0.70, 0.025),
            "•最新进展：作者刚回复了复测数据",
        ),
        OCRLineObservation::new(
            Rect::new(0.03, 0.76, 0.65, 0.025),
            "#32 截图圆角不能设置默认配置",
        ),
        OCRLineObservation::new(
            Rect::new(0.03, 0.72, 0.65, 0.025),
            "4. #30 建议增加晾衣架模式",
        ),
    ]);
    assert_eq!(list_blocks.len(), 3);

    let bridge_blocked = OCRParagraphGrouper::group(&[
        OCRLineObservation::new(Rect::new(0.03, 0.80, 0.70, 0.025), "First paragraph line"),
        OCRLineObservation::new(
            Rect::new(0.03, 0.765, 0.70, 0.025),
            "• Bullet separating two lines",
        ),
        OCRLineObservation::new(
            Rect::new(0.03, 0.73, 0.70, 0.025),
            "continuation below bullet",
        ),
    ]);
    assert_eq!(bridge_blocked.len(), 2);
    assert!(bridge_blocked[1].text.contains("Bullet"));

    let indented = OCRParagraphGrouper::group(&[
        OCRLineObservation::new(
            Rect::new(0.086, 0.800, 0.86, 0.008),
            "段首空两格的第一行正文内容",
        ),
        OCRLineObservation::new(
            Rect::new(0.050, 0.788, 0.90, 0.008),
            "第二行顶格接着写下去的正文内容",
        ),
        OCRLineObservation::new(Rect::new(0.050, 0.776, 0.60, 0.008), "第三行收尾。"),
    ]);
    assert_eq!(indented.len(), 1);
}

#[test]
fn ocr_formula_layout_ink_and_spatial_latex_assembly() {
    let make_img = |ink: &[Rect], dark: bool| -> RgbaImage {
        let bg = if dark { [0, 0, 0, 255] } else { [255, 255, 255, 255] };
        let fg = if dark { [255, 255, 255, 255] } else { [0, 0, 0, 255] };
        let mut img = RgbaImage::new_solid(150, 64, bg);
        for &r in ink {
            img.fill_rect(r, fg);
        }
        img
    };

    let base = Rect::new(10.0, 25.0, 15.0, 20.0);
    let upper = Rect::new(27.0, 17.0, 8.0, 12.0);
    let lower = Rect::new(27.0, 36.0, 8.0, 12.0);
    let full_digit = Rect::new(27.0, 21.0, 15.0, 24.0);
    let cell = Rect::new(20.0, 10.0, 20.0, 22.0);

    assert!(!OCRTableLayout::contains_ink(
        cell,
        &make_img(&[], false).to_pixel_sampler()
    ));
    assert!(OCRTableLayout::contains_ink(
        cell,
        &make_img(&[upper], true).to_pixel_sampler()
    ));
    assert_eq!(OCRFormulaLayout::analyze(&make_img(&[base, full_digit], false)), None);

    for dark in [true, false] {
        for (script_box, expected_tex, expected_z) in
            [(upper, "x^2", "Z^2"), (lower, "x_2", "Z_2")]
        {
            let input = make_img(&[base, script_box], dark);
            let plan = OCRFormulaLayout::analyze(&input).expect("formula layout");
            assert_eq!(plan.applying(&["2"], "x").as_deref(), Some(expected_tex));
            assert_eq!(plan.applying(&["2"], "Z").as_deref(), Some(expected_z));
            assert_eq!(plan.applying(&["2"], "xy"), None);
            assert_eq!(plan.applying(&["'"], "x"), None);

            let masked = plan.stem_image(&input).expect("stem_image");
            let px = masked.to_pixel_sampler();
            assert_eq!(
                px.sample_rgb(29, script_box.mid_y() as i32).0,
                if dark { 0 } else { 255 }
            );
            assert_eq!(px.sample_rgb(12, 30).0, if dark { 255 } else { 0 });

            let iso = plan.isolated_glyph(script_box, &input).expect("isolated_glyph");
            assert_eq!(iso.height, 98);
            assert!(iso.width >= 112);
        }
    }

    let pair = OCRFormulaLayout::analyze(&make_img(
        &[base, upper, upper.offset_by(10.0, 0.0)],
        false,
    ))
    .expect("multi-digit script");
    assert_eq!(pair.scripts.len(), 1);
    assert_eq!(pair.applying(&["12"], "x").as_deref(), Some("x^{12}"));

    let other = base.offset_by(48.0, 0.0);
    let mixed = OCRFormulaLayout::analyze(&make_img(
        &[base, upper, other, upper.offset_by(48.0, 0.0)],
        false,
    ))
    .expect("mixed");
    assert!(mixed.has_lowercase_reference(1, &['x', 'Z']));
    assert!(!pair.has_lowercase_reference(0, &['Z']));

    let cap = Rect::new(other.min_x(), other.min_y() - 6.0, 17.0, 26.0);
    let capitals = OCRFormulaLayout::analyze(&make_img(
        &[base, upper, cap, upper.offset_by(51.0, 0.0)],
        false,
    ))
    .expect("capitals");
    assert!(!capitals.has_lowercase_reference(1, &['x', 'Z']));

    // Spatial observation-based LaTeX assembly: fraction, superscript/subscript, matrix
    let frac_obs = vec![
        OCRLineObservation::new(Rect::new(0.05, 0.44, 0.08, 0.12), "y ="),
        OCRLineObservation::new(Rect::new(0.20, 0.58, 0.20, 0.10), "α + β"),
        OCRLineObservation::new(Rect::new(0.18, 0.49, 0.24, 0.02), "———"),
        OCRLineObservation::new(Rect::new(0.24, 0.34, 0.12, 0.10), "2π"),
    ];
    let frac_tex = FormulaSpatialAssembler::assemble_latex(&frac_obs);
    assert_eq!(frac_tex, "y = \\frac{\\alpha + \\beta}{2\\pi}");

    let script_obs = vec![
        OCRLineObservation::new(Rect::new(0.10, 0.40, 0.08, 0.20), "x"),
        OCRLineObservation::new(Rect::new(0.19, 0.56, 0.06, 0.10), "2n"),
        OCRLineObservation::new(Rect::new(0.28, 0.40, 0.08, 0.20), "+ y"),
        OCRLineObservation::new(Rect::new(0.37, 0.34, 0.05, 0.10), "i"),
    ];
    let script_tex = FormulaSpatialAssembler::assemble_latex(&script_obs);
    assert_eq!(script_tex, "x^{2n} + y_i");

    let matrix_obs = vec![
        OCRLineObservation::new(Rect::new(0.05, 0.20, 0.04, 0.60), "["),
        OCRLineObservation::new(Rect::new(0.15, 0.60, 0.10, 0.15), "1"),
        OCRLineObservation::new(Rect::new(0.35, 0.60, 0.10, 0.15), "0"),
        OCRLineObservation::new(Rect::new(0.15, 0.30, 0.10, 0.15), "0"),
        OCRLineObservation::new(Rect::new(0.35, 0.30, 0.10, 0.15), "1"),
        OCRLineObservation::new(Rect::new(0.50, 0.20, 0.04, 0.60), "]"),
    ];
    assert_eq!(
        FormulaSpatialAssembler::assemble_latex(&matrix_obs),
        "\\begin{bmatrix} 1 & 0 \\\\ 0 & 1 \\end{bmatrix}"
    );
}

// ============================================================================
// 4. V031FeaturesTests.swift: SensitiveTextDetector & Dual-Pass Redaction
// ============================================================================

#[test]
fn sensitive_text_detector_and_dual_pass_redaction() {
    let api_hits =
        SensitiveTextDetector::detect("export OPENAI_API_KEY=sk-proj-AbCdEf1234567890XyZ");
    assert_eq!(api_hits.len(), 1);
    assert_eq!(api_hits[0].kind, SensitiveMatchKind::ApiKey);
    assert!(api_hits[0].matched_text.starts_with("sk-proj-"));

    let multi_line =
        "联系邮箱 dev.user@example.com，手机 138-0013-8000，服务器 192.168.10.24 (本地 127.0.0.1 忽略)";
    let multi_hits = SensitiveTextDetector::detect(multi_line);
    let kinds: Vec<SensitiveMatchKind> = multi_hits.iter().map(|h| h.kind).collect();
    assert_eq!(
        kinds,
        vec![
            SensitiveMatchKind::Email,
            SensitiveMatchKind::Phone,
            SensitiveMatchKind::Ipv4
        ]
    );

    let id_hits = SensitiveTextDetector::detect(
        "身份证 11010519900307123X 与 GitHub ghp_1234567890abcdefghij123456",
    );
    assert_eq!(id_hits.len(), 2);
    assert_eq!(id_hits[0].kind, SensitiveMatchKind::IdCard);
    assert_eq!(id_hits[1].kind, SensitiveMatchKind::ApiKey);

    // Bank card & JWT & AWS key
    let bank_hits = SensitiveTextDetector::detect("Card: 6222 0202 0001 2345 678");
    assert_eq!(bank_hits.len(), 1);
    assert_eq!(bank_hits[0].kind, SensitiveMatchKind::BankCard);

    let jwt_hits = SensitiveTextDetector::detect(
        "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c",
    );
    assert_eq!(jwt_hits.len(), 1);
    assert_eq!(jwt_hits[0].kind, SensitiveMatchKind::ApiKey);

    assert!(SensitiveTextDetector::detect("Hello MSnip v0.3.1 release notes 2026").is_empty());

    // OCR-misread `@` as `0` or spaced `@`; URLs must not false-positive
    let misread =
        SensitiveTextDetector::detect("会把权益绑死到 dev20480gmail.com 上，或 dev2048 @qq.com");
    assert_eq!(
        misread.iter().map(|h| h.kind).collect::<Vec<_>>(),
        vec![SensitiveMatchKind::Email, SensitiveMatchKind::Email]
    );
    assert_eq!(misread[0].matched_text, "dev20480gmail.com");
    assert!(
        SensitiveTextDetector::detect("打开 www.qq.com 或 mail.163.com 查看 Outlook.com")
            .is_empty()
    );

    // Cross-occurrence email username echo propagation
    let cores = SensitiveTextDetector::secret_cores(&SensitiveTextDetector::detect(
        "联系 dev2048@gmail.com 或 info@example.com",
    ));
    assert_eq!(cores, vec!["dev2048"]);
    let line = "备用 DEV2048＃gmail.com 与 dev2048 以及 dev2048x 和 information";
    let echoes: Vec<&str> = SensitiveTextDetector::echoes(
        &cores,
        line,
        &SensitiveTextDetector::detect(line),
    )
    .into_iter()
    .map(|r| &line[r])
    .collect();
    assert_eq!(echoes, vec!["DEV2048", "dev2048"]);

    // Box merging
    let boxes = SensitiveTextDetector::merge_boxes(&[
        Rect::new(0.1, 0.1, 0.2, 0.05),
        Rect::new(0.11, 0.1, 0.2, 0.05),
        Rect::new(0.6, 0.1, 0.2, 0.05),
    ]);
    assert_eq!(boxes.len(), 2);

    // Full dual-pass union + cross-occurrence propagation
    let orig_obs = vec![
        OCRLineObservation::new(
            Rect::new(0.10, 0.80, 0.60, 0.05),
            "Account: dev2048@gmail.com",
        ),
        OCRLineObservation::new(
            Rect::new(0.10, 0.60, 0.50, 0.05),
            "Backup: DEV2048＃gmail.com",
        ),
    ];
    let enh_obs = vec![
        OCRLineObservation::new(
            Rect::new(0.10, 0.80, 0.60, 0.05),
            "Account: dev2048@gmail.com",
        ),
        OCRLineObservation::new(
            Rect::new(0.10, 0.40, 0.40, 0.05),
            "Phone: 13800138000",
        ),
    ];
    let dual = SensitiveTextDetector::detect_sensitive_boxes_dual_pass(&orig_obs, &enh_obs, |r| r);
    assert_eq!(dual.len(), 3);
    assert!(dual.iter().any(|m| m.kind == SensitiveMatchKind::Phone));
    assert_eq!(
        dual.iter()
            .filter(|m| m.kind == SensitiveMatchKind::Email)
            .count(),
        2
    );
}

// ============================================================================
// 5. CaptureWatermarkAndQRTests.swift (QR & Multi-Barcode parts)
// ============================================================================

#[test]
fn barcode_mapping_parsing_dedup_strip_merge_and_banner_layout() {
    // Symbology mapping
    assert_eq!(BarcodeSymbology::from_backend_name("QR-Code"), BarcodeSymbology::Qr);
    assert_eq!(BarcodeSymbology::from_backend_name("EAN-13"), BarcodeSymbology::Ean13);
    assert_eq!(BarcodeSymbology::from_backend_name("CODE-128"), BarcodeSymbology::Code128);
    assert_eq!(BarcodeSymbology::from_backend_name("I2/5"), BarcodeSymbology::Itf);
    assert!(BarcodeSymbology::DataMatrix.is_2d());
    assert!(!BarcodeSymbology::Code128.is_2d());

    // Normalized bottom-left -> flipped overlay rect mapping
    let det = DetectedBarcode::new(
        "https://example.com",
        Rect::new(0.2, 0.1, 0.3, 0.4),
        true,
    );
    let mapped = det.overlay_rect(Rect::new(100.0, 50.0, 200.0, 100.0));
    assert!((mapped.min_x() - 140.0).abs() < 0.01);
    assert!((mapped.min_y() - 100.0).abs() < 0.01);
    assert!((mapped.width - 60.0).abs() < 0.01);
    assert!((mapped.height - 40.0).abs() < 0.01);
    assert_eq!(
        DetectedBarcode::new("x", Rect::ZERO, true).overlay_rect(Rect::new(0.0, 0.0, 120.0, 80.0)),
        Rect::ZERO
    );

    // Payload classification
    let url_parsed =
        ParsedBarcodePayload::parse("https://github.com/xy-tuoren/MSnip/releases/latest");
    match &url_parsed {
        ParsedBarcodePayload::Url { url, host_display, .. } => {
            assert!(host_display.starts_with("github.com/"));
            assert_eq!(url_parsed.openable_url(), Some(url.as_str()));
            assert_eq!(url_parsed.primary_copy_value(), url.as_str());
            assert_eq!(
                url_parsed.suggested_actions(),
                vec![BarcodeActionKind::CopyLink, BarcodeActionKind::OpenUrl]
            );
        }
        other => panic!("expected Url, got {other:?}"),
    }

    let unsafe_js = ParsedBarcodePayload::parse("javascript:alert(1)");
    assert!(matches!(unsafe_js, ParsedBarcodePayload::Text(_)));
    assert_eq!(unsafe_js.openable_url(), None);

    let wifi_parsed = ParsedBarcodePayload::parse(r"WIFI:T:WPA;S:My\;Home;P:p\\ass\:123;H:true;;");
    match &wifi_parsed {
        ParsedBarcodePayload::Wifi {
            ssid,
            password,
            security,
            hidden,
            ..
        } => {
            assert_eq!(ssid, "My;Home");
            assert_eq!(password.as_deref(), Some(r"p\ass:123"));
            assert_eq!(security.as_deref(), Some("WPA"));
            assert!(*hidden);
            assert_eq!(wifi_parsed.primary_copy_value(), r"p\ass:123");
            assert_eq!(wifi_parsed.openable_url(), None);
        }
        other => panic!("expected Wifi, got {other:?}"),
    }

    let open_wifi = ParsedBarcodePayload::parse("WIFI:T:nopass;S:GuestNet;;");
    match &open_wifi {
        ParsedBarcodePayload::Wifi {
            ssid,
            password,
            security,
            hidden,
            ..
        } => {
            assert_eq!(ssid, "GuestNet");
            assert_eq!(*password, None);
            assert_eq!(*security, None);
            assert!(!hidden);
        }
        other => panic!("expected open Wifi, got {other:?}"),
    }

    let mail_parsed = ParsedBarcodePayload::parse("mailto:hi@example.com?subject=Hello");
    assert!(matches!(
        mail_parsed,
        ParsedBarcodePayload::Email { ref address, .. } if address == "hi@example.com"
    ));
    assert!(mail_parsed.openable_url().is_some());
    assert_eq!(mail_parsed.primary_copy_value(), "hi@example.com");

    let tel_parsed = ParsedBarcodePayload::parse("tel:+8613800138000");
    assert!(matches!(
        tel_parsed,
        ParsedBarcodePayload::Phone { ref number, .. } if number == "+8613800138000"
    ));
    assert!(tel_parsed.openable_url().is_some());

    let totp_parsed = ParsedBarcodePayload::parse(
        "otpauth://totp/GitHub:octocat?secret=JBSWY3DPEHPK3PXP&issuer=GitHub",
    );
    match &totp_parsed {
        ParsedBarcodePayload::Totp {
            issuer,
            account,
            secret,
            ..
        } => {
            assert_eq!(issuer.as_deref(), Some("GitHub"));
            assert_eq!(account.as_deref(), Some("octocat"));
            assert_eq!(secret, "JBSWY3DPEHPK3PXP");
            assert_eq!(totp_parsed.primary_copy_value(), "JBSWY3DPEHPK3PXP");
        }
        other => panic!("expected Totp, got {other:?}"),
    }

    let vcard_parsed = ParsedBarcodePayload::parse(
        "BEGIN:VCARD\nVERSION:3.0\nFN:Ada Lovelace\nORG:Analytical Engine\nTEL;TYPE=CELL:+44123456\nEMAIL:ada@example.com\nEND:VCARD",
    );
    match &vcard_parsed {
        ParsedBarcodePayload::VCard {
            full_name,
            phone,
            email,
            org,
            ..
        } => {
            assert_eq!(full_name.as_deref(), Some("Ada Lovelace"));
            assert_eq!(org.as_deref(), Some("Analytical Engine"));
            assert_eq!(phone.as_deref(), Some("+44123456"));
            assert_eq!(email.as_deref(), Some("ada@example.com"));
            assert_eq!(vcard_parsed.short_title(ResolvedLanguage::En), "Ada Lovelace");
        }
        other => panic!("expected VCard, got {other:?}"),
    }

    let plain_parsed = ParsedBarcodePayload::parse("6901234567890");
    assert_eq!(plain_parsed, ParsedBarcodePayload::Text("6901234567890".into()));
    assert_eq!(plain_parsed.openable_url(), None);

    // Multi-code spatial dedup: 3 side-by-side identical QR codes preserved, overlapping duplicate merged
    let same_payload_three = DetectedBarcode::deduplicated(&[
        DetectedBarcode::new(
            "https://github.com/op7418/humanizer-zh",
            Rect::new(0.70, 0.20, 0.22, 0.55),
            true,
        ),
        DetectedBarcode::new(
            "https://github.com/op7418/humanizer-zh",
            Rect::new(0.05, 0.20, 0.22, 0.55),
            true,
        ),
        DetectedBarcode::new(
            "https://github.com/op7418/humanizer-zh",
            Rect::new(0.38, 0.20, 0.22, 0.55),
            true,
        ),
        DetectedBarcode::new(
            "https://github.com/op7418/humanizer-zh",
            Rect::new(0.39, 0.21, 0.21, 0.54),
            true,
        ),
    ]);
    assert_eq!(same_payload_three.len(), 3);
    assert!(same_payload_three[0].rect.min_x() < same_payload_three[1].rect.min_x());
    assert!(same_payload_three[1].rect.min_x() < same_payload_three[2].rect.min_x());

    // Strip barcode merging deduplicates identical barcode seen in overlap region
    let strips = OCRStripPlanner::strips_default(10000, 500);
    let s0 = &strips[0];
    let s1 = &strips[1];
    let overlap_y = (s0.range.end + s1.range.start) / 2;
    let b_h = 100usize;
    let local0 = Rect::new(
        0.2,
        (s0.range.end - (overlap_y + b_h / 2)) as f64 / s0.range.len() as f64,
        0.3,
        b_h as f64 / s0.range.len() as f64,
    );
    let local1 = Rect::new(
        0.2,
        (s1.range.end - (overlap_y + b_h / 2)) as f64 / s1.range.len() as f64,
        0.3,
        b_h as f64 / s1.range.len() as f64,
    );
    let merged_barcodes = DetectedBarcode::merge_strip_barcodes(
        &[
            (
                s0.clone(),
                vec![DetectedBarcode::with_symbology(
                    "https://msnip.app",
                    local0,
                    BarcodeSymbology::Qr,
                )],
            ),
            (
                s1.clone(),
                vec![DetectedBarcode::with_symbology(
                    "https://msnip.app",
                    local1,
                    BarcodeSymbology::Qr,
                )],
            ),
        ],
        10000,
        true,
    );
    assert_eq!(merged_barcodes.len(), 1);

    // Multi-code banner placement
    let qr1 = Rect::new(100.0, 200.0, 200.0, 200.0);
    let qr2 = Rect::new(400.0, 200.0, 200.0, 200.0);
    let qr3 = Rect::new(700.0, 200.0, 200.0, 200.0);
    let pill_sz = Size::new(148.0, 24.0);
    let origins = OverlayQRBannerLayout::place(
        &[qr1, qr2, qr3],
        &[pill_sz, pill_sz, pill_sz],
        Rect::new(80.0, 174.0, 840.0, 246.0),
        1440.0,
        32.0,
        860.0,
        Some(Rect::new(80.0, 140.0, 76.0, 22.0)),
        &[Rect::new(400.0, 430.0, 520.0, 42.0)],
    );
    assert_eq!(origins.len(), 3);
    for (o, qr) in origins.iter().zip([qr1, qr2, qr3]) {
        assert!(((o.x + pill_sz.width * 0.5) - qr.mid_x()).abs() <= 1.0);
        assert!((o.y - (qr.min_y() - pill_sz.height - 6.0)).abs() <= 1.0);
    }

    let tight_hud = Rect::new(80.0, 150.0, 76.0, 22.0);
    let nudged = OverlayQRBannerLayout::place(
        &[qr1, qr2, qr3],
        &[pill_sz, pill_sz, pill_sz],
        Rect::new(80.0, 180.0, 840.0, 240.0),
        1440.0,
        32.0,
        860.0,
        Some(tight_hud),
        &[],
    );
    assert!(nudged[0].x >= tight_hud.max_x() + 4.0);
    assert!((nudged[0].y - nudged[1].y).abs() <= 1.0);

    let top_qr = Rect::new(300.0, 36.0, 180.0, 180.0);
    let top_origins = OverlayQRBannerLayout::place(
        &[top_qr],
        &[pill_sz],
        top_qr,
        1440.0,
        32.0,
        860.0,
        None,
        &[],
    );
    assert_eq!(top_origins.len(), 1);
    assert!((top_origins[0].y - (top_qr.max_y() + 6.0)).abs() <= 1.0);
    assert!(((top_origins[0].x + pill_sz.width * 0.5) - top_qr.mid_x()).abs() <= 1.0);
}
