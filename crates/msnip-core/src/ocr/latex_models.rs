//! Multi-engine OCR & LaTeX provider configuration, JSON-path custom HTTP OCR
//! extractor (pure Rust, zero external deps), LaTeX delimiter/fence post-processor,
//! Unicode-to-LaTeX fallback converter, and OCR default presentation policy
//! (`Auto` / `SilentCopy` / `DualPane` with Option/Alt override and auto-escalation).
//!
//! 1:1 port of `OCRLatexModels.swift` and the OCR presentation parts of
//! `CommandAndShelfModels.swift`.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::geometry::Size;
use crate::i18n::{MSnipL10n, ResolvedLanguage};

// ============================================================================
// OCR Engine Configuration
// ============================================================================

/// Text recognition (OCR) engine options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum OCREngineKind {
    #[default]
    #[serde(rename = "apple_vision")]
    AppleVision,
    #[serde(rename = "vision_llm")]
    VisionLlm,
    #[serde(rename = "baidu_ocr")]
    BaiduOcr,
    #[serde(rename = "tencent_ocr")]
    TencentOcr,
    #[serde(rename = "youdao_ocr")]
    YoudaoOcr,
    #[serde(rename = "custom_http")]
    CustomHttp,
}

impl OCREngineKind {
    pub const ALL: [Self; 6] = [
        Self::AppleVision,
        Self::VisionLlm,
        Self::BaiduOcr,
        Self::TencentOcr,
        Self::YoudaoOcr,
        Self::CustomHttp,
    ];

    pub const fn raw_id(self) -> &'static str {
        match self {
            Self::AppleVision => "apple_vision",
            Self::VisionLlm => "vision_llm",
            Self::BaiduOcr => "baidu_ocr",
            Self::TencentOcr => "tencent_ocr",
            Self::YoudaoOcr => "youdao_ocr",
            Self::CustomHttp => "custom_http",
        }
    }

    pub fn display_name(self, lang: ResolvedLanguage) -> String {
        let key = match self {
            Self::AppleVision => "Apple 原生离线 Vision",
            Self::VisionLlm => "视觉大模型（复用「模型与服务」）",
            Self::BaiduOcr => "百度智能云 OCR",
            Self::TencentOcr => "腾讯云 OCR",
            Self::YoudaoOcr => "有道智云 OCR",
            Self::CustomHttp => "自定义 HTTP OCR",
        };
        MSnipL10n::tr(lang, key)
    }

    pub fn short_name(self, lang: ResolvedLanguage) -> String {
        let key = match self {
            Self::AppleVision => "Apple 离线",
            Self::VisionLlm => "AI 视觉",
            Self::BaiduOcr => "百度 OCR",
            Self::TencentOcr => "腾讯 OCR",
            Self::YoudaoOcr => "有道 OCR",
            Self::CustomHttp => "自定义 OCR",
        };
        MSnipL10n::tr(lang, key)
    }
}

/// Lightweight provider descriptor used to resolve which multimodal LLM profile
/// should back `VisionLlm` OCR or `AutoVisionLlm` LaTeX recognition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionProfileCandidate {
    pub id: String,
    pub name: String,
    pub is_enabled: bool,
    pub is_llm_protocol: bool,
    pub is_configured_ready: bool,
    pub endpoint: String,
    pub model: String,
}

impl VisionProfileCandidate {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        is_enabled: bool,
        is_llm_protocol: bool,
        is_configured_ready: bool,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            is_enabled,
            is_llm_protocol,
            is_configured_ready,
            endpoint: String::new(),
            model: String::new(),
        }
    }
}

/// OCR recognition engine configuration (`ocr_config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OCRRecognitionConfig {
    pub engine_kind: OCREngineKind,
    /// Optional multimodal LLM profile ID (`None` follows active LLM profile).
    pub vision_profile_id: Option<String>,
    pub vision_model_override: String,

    pub baidu_api_key: String,
    pub baidu_secret_key: String,
    pub tencent_secret_id: String,
    pub tencent_secret_key: String,
    pub tencent_region: String,
    pub youdao_app_key: String,
    pub youdao_app_secret: String,

    pub custom_endpoint: String,
    pub custom_headers_json: String,
    pub custom_body_template: String,
    pub custom_response_path: String,
}

impl Default for OCRRecognitionConfig {
    fn default() -> Self {
        Self {
            engine_kind: OCREngineKind::AppleVision,
            vision_profile_id: None,
            vision_model_override: String::new(),
            baidu_api_key: String::new(),
            baidu_secret_key: String::new(),
            tencent_secret_id: String::new(),
            tencent_secret_key: String::new(),
            tencent_region: "ap-guangzhou".to_owned(),
            youdao_app_key: String::new(),
            youdao_app_secret: String::new(),
            custom_endpoint: "http://127.0.0.1:1224/api/ocr".to_owned(),
            custom_headers_json: "{\"Content-Type\": \"application/json\"}".to_owned(),
            custom_body_template: "{\"base64\": \"{{image_base64}}\"}".to_owned(),
            custom_response_path: "data.*.text".to_owned(),
        }
    }
}

impl OCRRecognitionConfig {
    /// Resolves the multimodal LLM profile by priority:
    /// `preferred_id` -> `active_id` -> first ready LLM profile (skipping non-LLM providers).
    pub fn resolve_vision_profile<'a>(
        preferred_id: Option<&str>,
        active_id: Option<&str>,
        profiles: &'a [VisionProfileCandidate],
    ) -> Option<&'a VisionProfileCandidate> {
        let ready: Vec<&VisionProfileCandidate> = profiles
            .iter()
            .filter(|p| p.is_enabled && p.is_llm_protocol && p.is_configured_ready)
            .collect();
        if let Some(pid) = preferred_id
            && let Some(exact) = ready.iter().find(|p| p.id == pid)
        {
            return Some(*exact);
        }
        if let Some(aid) = active_id
            && let Some(active) = ready.iter().find(|p| p.id == aid)
        {
            return Some(*active);
        }
        ready.first().copied()
    }

    /// Extracts text from a custom HTTP OCR response using a dotted path with
    /// `*` array wildcards and numeric indices (e.g. `data.*.text`, `words_result.*.words`, `text`).
    /// Falls back to trimmed raw UTF-8 text when `data` is not valid JSON.
    pub fn extract_custom_ocr_text(data: &[u8], path: &str) -> Option<String> {
        let clean_path = path.trim();
        let Ok(raw_str) = std::str::from_utf8(data) else {
            return None;
        };
        let Some(root) = parse_json_value(raw_str) else {
            let trimmed = raw_str.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        };
        let segments: Vec<&str> = if clean_path.is_empty() {
            Vec::new()
        } else {
            clean_path.split('.').collect()
        };
        let mut lines = Vec::new();
        collect_json_path_strings(&root, &segments, &mut lines);
        let cleaned: Vec<String> = lines
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        (!cleaned.is_empty()).then(|| cleaned.join("\n"))
    }
}

// ============================================================================
// LaTeX Formula Recognition Models & Post-Processor
// ============================================================================

/// One-click LaTeX copy wrapper formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LatexWrapFormat {
    #[serde(rename = "raw")]
    Raw,
    #[serde(rename = "inline_dollar")]
    InlineDollar,
    #[default]
    #[serde(rename = "block_dollar")]
    BlockDollar,
    #[serde(rename = "display_brackets")]
    DisplayBrackets,
}

impl LatexWrapFormat {
    pub const ALL: [Self; 4] = [
        Self::Raw,
        Self::InlineDollar,
        Self::BlockDollar,
        Self::DisplayBrackets,
    ];

    pub fn short_title(self, lang: ResolvedLanguage) -> String {
        let key = match self {
            Self::Raw => "纯 LaTeX",
            Self::InlineDollar => "$行内$",
            Self::BlockDollar => "$$行间$$",
            Self::DisplayBrackets => "\\[块级\\]",
        };
        MSnipL10n::tr(lang, key)
    }

    pub fn wrap(self, latex: &str) -> String {
        let clean = LatexPostProcessor::strip_fences_and_delimiters(latex);
        if clean.is_empty() {
            return String::new();
        }
        match self {
            Self::Raw => clean,
            Self::InlineDollar => format!("${clean}$"),
            Self::BlockDollar => format!("$$\n{clean}\n$$"),
            Self::DisplayBrackets => format!("\\[\n{clean}\n\\]"),
        }
    }
}

/// LaTeX formula recognition engine kinds (covers cloud, multimodal LLM,
/// offline heuristic, and cross-platform local engines Pix2Tex / RapidLaTeX / Custom).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LatexEngineKind {
    #[default]
    #[serde(rename = "vision_llm")]
    AutoVisionLlm,
    #[serde(rename = "simpletex")]
    SimpleTex,
    #[serde(rename = "mathpix")]
    Mathpix,
    #[serde(rename = "offline_basic")]
    OfflineBasic,
    #[serde(rename = "pix2tex")]
    Pix2Tex,
    #[serde(rename = "rapid_latex")]
    RapidLatex,
    #[serde(rename = "custom_http")]
    CustomHttp,
}

impl LatexEngineKind {
    pub const ALL: [Self; 7] = [
        Self::AutoVisionLlm,
        Self::SimpleTex,
        Self::Mathpix,
        Self::OfflineBasic,
        Self::Pix2Tex,
        Self::RapidLatex,
        Self::CustomHttp,
    ];

    pub fn display_name(self, lang: ResolvedLanguage) -> String {
        match self {
            Self::AutoVisionLlm => MSnipL10n::tr(lang, "视觉大模型（复用「模型与服务」）"),
            Self::SimpleTex => MSnipL10n::tr(lang, "SimpleTex 专用公式识别"),
            Self::Mathpix => MSnipL10n::tr(lang, "Mathpix 学术公式识别"),
            Self::OfflineBasic => MSnipL10n::tr(lang, "离线基础转换"),
            Self::Pix2Tex => "Pix2Tex (Local)".to_owned(),
            Self::RapidLatex => "RapidLaTeX (Local)".to_owned(),
            Self::CustomHttp => MSnipL10n::tr(lang, "自定义 HTTP LaTeX"),
        }
    }

    pub fn short_name(self, lang: ResolvedLanguage) -> String {
        match self {
            Self::AutoVisionLlm => MSnipL10n::tr(lang, "视觉大模型"),
            Self::SimpleTex => "SimpleTex".to_owned(),
            Self::Mathpix => "Mathpix".to_owned(),
            Self::OfflineBasic => MSnipL10n::tr(lang, "离线基础"),
            Self::Pix2Tex => "Pix2Tex".to_owned(),
            Self::RapidLatex => "RapidLaTeX".to_owned(),
            Self::CustomHttp => MSnipL10n::tr(lang, "自定义"),
        }
    }
}

/// LaTeX formula recognition persistent preferences (`latex.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LatexRecognitionConfig {
    pub engine_kind: LatexEngineKind,
    pub preferred_wrap: LatexWrapFormat,
    pub vision_profile_id: Option<String>,
    pub vision_model_override: String,
    pub simple_tex_token: String,
    pub mathpix_app_id: String,
    pub mathpix_app_key: String,
    pub custom_endpoint: String,
    pub local_command: String,
}

impl Default for LatexRecognitionConfig {
    fn default() -> Self {
        Self {
            engine_kind: LatexEngineKind::AutoVisionLlm,
            preferred_wrap: LatexWrapFormat::BlockDollar,
            vision_profile_id: None,
            vision_model_override: String::new(),
            simple_tex_token: String::new(),
            mathpix_app_id: String::new(),
            mathpix_app_key: String::new(),
            custom_endpoint: String::new(),
            local_command: String::new(),
        }
    }
}

/// Post-processor that strips Markdown code fences & redundant math delimiters
/// and converts Unicode math symbols/super/subscripts to standard LaTeX.
pub struct LatexPostProcessor;

impl LatexPostProcessor {
    /// Strips leading/trailing `` ```latex `` fences and outer `$$`, `\[...\]`,
    /// `\(...\)`, or `$...$` delimiters so wrapping never doubles delimiters.
    pub fn strip_fences_and_delimiters(raw: &str) -> String {
        let mut s = raw.trim().to_owned();
        if s.starts_with("```") {
            if let Some(nl) = s.find('\n') {
                s = s[nl + 1..].to_owned();
            } else {
                s = s.replace("```latex", "").replace("```", "");
            }
            if let Some(end_fence) = s.rfind("```") {
                s.truncate(end_fence);
            }
            s = s.trim().to_owned();
        }
        const PAIRS: [(&str, &str); 4] = [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)"), ("$", "$")];
        for (open, close) in PAIRS {
            if s.starts_with(open)
                && s.ends_with(close)
                && s.len() > open.len() + close.len()
            {
                s = s[open.len()..s.len() - close.len()].trim().to_owned();
                break;
            }
        }
        s
    }

    /// Converts Unicode math operators, Greek letters, and superscript/subscript
    /// runs into normalized LaTeX commands.
    pub fn heuristic_unicode_to_latex(text: &str) -> String {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return String::new();
        }

        const SYMBOL_MAP: [(&str, &str); 59] = [
            ("∑", "\\sum "),
            ("∏", "\\prod "),
            ("∫", "\\int "),
            ("∮", "\\oint "),
            ("∞", "\\infty "),
            ("√", "\\sqrt "),
            ("∂", "\\partial "),
            ("∇", "\\nabla "),
            ("≤", " \\leq "),
            ("≥", " \\geq "),
            ("≠", " \\neq "),
            ("≈", " \\approx "),
            ("≡", " \\equiv "),
            ("±", " \\pm "),
            ("∓", " \\mp "),
            ("×", " \\times "),
            ("÷", " \\div "),
            ("·", " \\cdot "),
            ("→", " \\to "),
            ("←", " \\leftarrow "),
            ("⇒", " \\Rightarrow "),
            ("⇔", " \\Leftrightarrow "),
            ("∈", " \\in "),
            ("∉", " \\notin "),
            ("⊂", " \\subset "),
            ("⊆", " \\subseteq "),
            ("∪", " \\cup "),
            ("∩", " \\cap "),
            ("∀", "\\forall "),
            ("∃", "\\exists "),
            ("°", "^\\circ "),
            ("α", "\\alpha "),
            ("β", "\\beta "),
            ("γ", "\\gamma "),
            ("δ", "\\delta "),
            ("ε", "\\epsilon "),
            ("ϵ", "\\varepsilon "),
            ("ζ", "\\zeta "),
            ("η", "\\eta "),
            ("θ", "\\theta "),
            ("λ", "\\lambda "),
            ("μ", "\\mu "),
            ("π", "\\pi "),
            ("ρ", "\\rho "),
            ("σ", "\\sigma "),
            ("τ", "\\tau "),
            ("φ", "\\phi "),
            ("ϕ", "\\varphi "),
            ("ψ", "\\psi "),
            ("ω", "\\omega "),
            ("Γ", "\\Gamma "),
            ("Δ", "\\Delta "),
            ("Θ", "\\Theta "),
            ("Λ", "\\Lambda "),
            ("Π", "\\Pi "),
            ("Σ", "\\Sigma "),
            ("Φ", "\\Phi "),
            ("Ψ", "\\Psi "),
            ("Ω", "\\Omega "),
        ];

        let map_sup = |c: char| -> Option<char> {
            match c {
                '⁰' => Some('0'),
                '¹' => Some('1'),
                '²' => Some('2'),
                '³' => Some('3'),
                '⁴' => Some('4'),
                '⁵' => Some('5'),
                '⁶' => Some('6'),
                '⁷' => Some('7'),
                '⁸' => Some('8'),
                '⁹' => Some('9'),
                '⁺' => Some('+'),
                '⁻' => Some('-'),
                'ⁿ' => Some('n'),
                _ => None,
            }
        };
        let map_sub = |c: char| -> Option<char> {
            match c {
                '₀' => Some('0'),
                '₁' => Some('1'),
                '₂' => Some('2'),
                '₃' => Some('3'),
                '₄' => Some('4'),
                '₅' => Some('5'),
                '₆' => Some('6'),
                '₇' => Some('7'),
                '₈' => Some('8'),
                '₉' => Some('9'),
                '₊' => Some('+'),
                '₋' => Some('-'),
                _ => None,
            }
        };

        let chars: Vec<char> = trimmed.chars().collect();
        let mut out = String::with_capacity(trimmed.len() * 2);
        let mut i = 0usize;
        while i < chars.len() {
            if map_sup(chars[i]).is_some() {
                let mut run = String::new();
                while i < chars.len()
                    && let Some(m) = map_sup(chars[i])
                {
                    run.push(m);
                    i += 1;
                }
                if run.len() == 1 {
                    out.push('^');
                    out.push_str(&run);
                } else {
                    out.push_str("^{");
                    out.push_str(&run);
                    out.push('}');
                }
            } else if map_sub(chars[i]).is_some() {
                let mut run = String::new();
                while i < chars.len()
                    && let Some(m) = map_sub(chars[i])
                {
                    run.push(m);
                    i += 1;
                }
                if run.len() == 1 {
                    out.push('_');
                    out.push_str(&run);
                } else {
                    out.push_str("_{");
                    out.push_str(&run);
                    out.push('}');
                }
            } else {
                out.push(chars[i]);
                i += 1;
            }
        }

        for (src, dst) in SYMBOL_MAP {
            if out.contains(src) {
                out = out.replace(src, dst);
            }
        }
        while out.contains("  ") {
            out = out.replace("  ", " ");
        }
        out.trim().to_owned()
    }
}

// ============================================================================
// OCR Default Presentation & Auto-Open Policy
// ============================================================================

/// Default presentation mode for all OCR entry points (`Auto` / `SilentCopy` / `DualPane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum OCRDefaultPresentation {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "silentCopy")]
    SilentCopy,
    #[serde(rename = "dualPane")]
    DualPane,
}

impl OCRDefaultPresentation {
    pub const ALL: [Self; 3] = [Self::Auto, Self::SilentCopy, Self::DualPane];

    pub fn title(self, lang: ResolvedLanguage) -> String {
        let key = match self {
            Self::Auto => "自动",
            Self::SilentCopy => "静默直拷",
            Self::DualPane => "双栏面板",
        };
        MSnipL10n::tr(lang, key)
    }

    /// Decides presentation before OCR runs (`option_held` flips Silent <-> DualPane).
    pub fn decide(
        self,
        image_size_pt: Size,
        screen_size_pt: Size,
        is_long_image: bool,
        option_held: bool,
        policy: &OCRAutoOpenPolicy,
    ) -> OCRPresentationDecision {
        let dual = match self {
            Self::SilentCopy => false,
            Self::DualPane => true,
            Self::Auto => {
                policy.open_on_large_region
                    && (is_long_image
                        || OCRAutoPresentation::is_large(image_size_pt, screen_size_pt))
            }
        };
        let opens_dual = if option_held { !dual } else { dual };
        OCRPresentationDecision {
            opens_dual_pane: opens_dual,
            reviews_long_result: self == Self::Auto
                && !option_held
                && !opens_dual
                && policy.has_post_recognition_checks(),
        }
    }
}

/// Decision for how a single OCR request should present its output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OCRPresentationDecision {
    /// Open dual-pane comparison window immediately; otherwise run silently and copy.
    pub opens_dual_pane: bool,
    /// If silent recognition returns >15 lines / >300 chars / table, still copy and open dual-pane.
    pub reviews_long_result: bool,
}

impl OCRPresentationDecision {
    pub const fn new(opens_dual_pane: bool, reviews_long_result: bool) -> Self {
        Self {
            opens_dual_pane,
            reviews_long_result,
        }
    }
}

/// Customizable thresholds for `OCRDefaultPresentation::Auto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OCRAutoOpenPolicy {
    /// Non-empty lines threshold (`0` disables line-count check).
    pub max_silent_lines: usize,
    /// Non-whitespace character threshold (`0` disables char-count check).
    pub max_silent_chars: usize,
    /// Escalate to dual-pane when a table is detected.
    pub open_on_table: bool,
    /// Open dual-pane directly for large regions (`height > 400pt` or `area > 1/3 screen`) or longshots.
    pub open_on_large_region: bool,
}

impl Default for OCRAutoOpenPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl OCRAutoOpenPolicy {
    pub const DEFAULT_MAX_SILENT_LINES: usize = 15;
    pub const DEFAULT_MAX_SILENT_CHARS: usize = 300;
    pub const LINE_LIMIT_RANGE: RangeInclusive<usize> = 0..=200;
    pub const CHAR_LIMIT_RANGE: RangeInclusive<usize> = 0..=10_000;
    pub const LINE_QUICK_PRESETS: [usize; 4] = [0, 5, 10, 15];
    pub const CHAR_QUICK_PRESETS: [usize; 4] = [0, 100, 200, 300];
    pub const DEFAULT: Self = Self {
        max_silent_lines: Self::DEFAULT_MAX_SILENT_LINES,
        max_silent_chars: Self::DEFAULT_MAX_SILENT_CHARS,
        open_on_table: true,
        open_on_large_region: true,
    };

    pub fn new(
        max_silent_lines: usize,
        max_silent_chars: usize,
        open_on_table: bool,
        open_on_large_region: bool,
    ) -> Self {
        Self {
            max_silent_lines: Self::clamped_lines(max_silent_lines),
            max_silent_chars: Self::clamped_chars(max_silent_chars),
            open_on_table,
            open_on_large_region,
        }
    }

    pub fn sanitized(mut self) -> Self {
        self.max_silent_lines = Self::clamped_lines(self.max_silent_lines);
        self.max_silent_chars = Self::clamped_chars(self.max_silent_chars);
        self
    }

    #[inline]
    pub const fn has_post_recognition_checks(&self) -> bool {
        self.max_silent_lines > 0 || self.max_silent_chars > 0 || self.open_on_table
    }

    pub fn clamped_lines(v: usize) -> usize {
        v.clamp(*Self::LINE_LIMIT_RANGE.start(), *Self::LINE_LIMIT_RANGE.end())
    }

    pub fn clamped_chars(v: usize) -> usize {
        v.clamp(*Self::CHAR_LIMIT_RANGE.start(), *Self::CHAR_LIMIT_RANGE.end())
    }

    /// Parses user threshold text (empty / `0` / `"不限"` / `"off"` / `"none"` -> `0`;
    /// accepts unit suffixes like `"20行"` / `"500字"`, clamps to `range`, falls back on invalid text).
    pub fn parse_limit(raw: &str, range: RangeInclusive<usize>, fallback: usize) -> usize {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return 0;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower == "off" || lower == "none" || trimmed == "不限" || trimmed == "无" {
            return 0;
        }
        let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
        match digits.parse::<usize>() {
            Ok(n) => n.clamp(*range.start(), *range.end()),
            Err(_) => fallback.clamp(*range.start(), *range.end()),
        }
    }
}

/// Threshold helpers for `OCRDefaultPresentation::Auto`.
pub struct OCRAutoPresentation;

impl OCRAutoPresentation {
    pub const LARGE_HEIGHT_PT: f64 = 400.0;
    pub const LARGE_AREA_FRACTION: f64 = 1.0 / 3.0;
    pub const REVIEW_LINE_COUNT: usize = OCRAutoOpenPolicy::DEFAULT_MAX_SILENT_LINES;

    pub fn is_large(size: Size, screen_size_pt: Size) -> bool {
        if size.height > Self::LARGE_HEIGHT_PT {
            return true;
        }
        let screen_area = screen_size_pt.width * screen_size_pt.height;
        screen_area > 0.0 && size.width * size.height > screen_area * Self::LARGE_AREA_FRACTION
    }

    /// Returns `true` when silent OCR output should escalate to dual-pane review
    /// (table detected, non-empty lines > limit, or non-whitespace chars > limit).
    pub fn needs_review(text: &str, has_table: bool, policy: &OCRAutoOpenPolicy) -> bool {
        if policy.open_on_table && has_table {
            return true;
        }
        if policy.max_silent_lines > 0 {
            let non_empty_lines = text
                .lines()
                .filter(|line| !line.chars().all(char::is_whitespace))
                .count();
            if non_empty_lines > policy.max_silent_lines {
                return true;
            }
        }
        if policy.max_silent_chars > 0 {
            let char_count = text.chars().filter(|c| !c.is_whitespace()).count();
            if char_count > policy.max_silent_chars {
                return true;
            }
        }
        false
    }
}

// ============================================================================
// Minimal Pure-Rust JSON Parser for Custom HTTP OCR Response Path Extraction
// ============================================================================

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool,
    Number,
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

fn collect_json_path_strings(node: &JsonVal, segments: &[&str], out: &mut Vec<String>) {
    let Some((&head, tail)) = segments.split_first() else {
        match node {
            JsonVal::Str(s) => out.push(s.clone()),
            JsonVal::Arr(arr) => {
                for item in arr {
                    if let JsonVal::Str(s) = item {
                        out.push(s.clone());
                    }
                }
            }
            _ => {}
        }
        return;
    };

    if head == "*" {
        if let JsonVal::Arr(arr) = node {
            for item in arr {
                collect_json_path_strings(item, tail, out);
            }
        }
        return;
    }

    if let JsonVal::Obj(map) = node
        && let Some(next) = map.get(head)
    {
        collect_json_path_strings(next, tail, out);
        return;
    }

    if let JsonVal::Arr(arr) = node
        && let Ok(idx) = head.parse::<usize>()
        && let Some(next) = arr.get(idx)
    {
        collect_json_path_strings(next, tail, out);
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Option<JsonVal> {
        if depth > 64 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'"' => self.parse_string().map(JsonVal::Str),
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b't' => self.consume_literal(b"true").then_some(JsonVal::Bool),
            b'f' => self.consume_literal(b"false").then_some(JsonVal::Bool),
            b'n' => self.consume_literal(b"null").then_some(JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_number().then_some(JsonVal::Number),
            _ => None,
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> bool {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_number(&mut self) -> bool {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            self.pos = start;
            return false;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return false;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return false;
            }
        }
        true
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code)
                            && self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u")
                        {
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                out.push(char::from_u32(cp)?);
                            } else {
                                return None;
                            }
                        } else {
                            out.push(char::from_u32(code as u32)?);
                        }
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..]).ok()?;
                let ch = s.chars().next()?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        let s = std::str::from_utf8(slice).ok()?;
        u16::from_str_radix(s, 16).ok()
    }

    fn parse_array(&mut self, depth: usize) -> Option<JsonVal> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut arr = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonVal::Arr(arr));
        }
        loop {
            arr.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(JsonVal::Arr(arr));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<JsonVal> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonVal::Obj(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(JsonVal::Obj(map));
                }
                _ => return None,
            }
        }
    }
}

fn parse_json_value(s: &str) -> Option<JsonVal> {
    let mut p = JsonParser {
        bytes: s.as_bytes(),
        pos: 0,
    };
    let v = p.parse_value(0)?;
    p.skip_ws();
    (p.pos == p.bytes.len()).then_some(v)
}
