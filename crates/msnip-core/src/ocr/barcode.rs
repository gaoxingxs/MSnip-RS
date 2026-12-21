//! Multi-barcode / QR code symbology models, spatial deduplication across
//! overlapping strips, overlay banner collision-free placement, and semantic
//! payload classification (URL, Wi-Fi, Email, Phone, vCard, TOTP, PlainText).
//!
//! 1:1 cross-platform port of the QR/barcode parts of `CaptureWatermarkAndQR.swift`
//! plus cross-platform multi-symbology & strip merging extensions.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Rect, Size};
use crate::i18n::{MSnipL10n, ResolvedLanguage};
use crate::ocr::preprocessor::{OCRStrip, OCRStripPlanner};

/// Supported 1D & 2D barcode symbologies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BarcodeSymbology {
    #[default]
    Qr,
    DataMatrix,
    Aztec,
    Pdf417,
    Code128,
    Code39,
    Code93,
    Ean13,
    Ean8,
    UpcA,
    UpcE,
    Itf,
    Codabar,
    Unknown,
}

impl BarcodeSymbology {
    pub const ALL: [Self; 14] = [
        Self::Qr,
        Self::DataMatrix,
        Self::Aztec,
        Self::Pdf417,
        Self::Code128,
        Self::Code39,
        Self::Code93,
        Self::Ean13,
        Self::Ean8,
        Self::UpcA,
        Self::UpcE,
        Self::Itf,
        Self::Codabar,
        Self::Unknown,
    ];

    #[inline]
    pub const fn is_qr(self) -> bool {
        matches!(self, Self::Qr)
    }

    #[inline]
    pub const fn is_2d(self) -> bool {
        matches!(self, Self::Qr | Self::DataMatrix | Self::Aztec | Self::Pdf417)
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Qr => "QR Code",
            Self::DataMatrix => "DataMatrix",
            Self::Aztec => "Aztec",
            Self::Pdf417 => "PDF417",
            Self::Code128 => "Code 128",
            Self::Code39 => "Code 39",
            Self::Code93 => "Code 93",
            Self::Ean13 => "EAN-13",
            Self::Ean8 => "EAN-8",
            Self::UpcA => "UPC-A",
            Self::UpcE => "UPC-E",
            Self::Itf => "ITF",
            Self::Codabar => "Codabar",
            Self::Unknown => "Barcode",
        }
    }

    /// Maps backend symbology labels (e.g. `zbarimg`, Apple Vision, ZXing) to `BarcodeSymbology`.
    pub fn from_backend_name(raw: &str) -> Self {
        let norm: String = raw
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        match norm.as_str() {
            "qr" | "qrcode" | "vnsymbologyqr" => Self::Qr,
            "datamatrix" | "vnsymbologydatamatrix" => Self::DataMatrix,
            "aztec" | "vnsymbologyaztec" => Self::Aztec,
            "pdf417" | "vnsymbologypdf417" => Self::Pdf417,
            "code128" | "vnsymbologycode128" => Self::Code128,
            "code39" | "vnsymbologycode39" | "code39checksum" | "code39fullascii" => Self::Code39,
            "code93" | "vnsymbologycode93" => Self::Code93,
            "ean13" | "vnsymbologyean13" | "isbn13" | "isbn10" => Self::Ean13,
            "ean8" | "vnsymbologyean8" => Self::Ean8,
            "upca" | "vnsymbologyupca" => Self::UpcA,
            "upce" | "vnsymbologyupce" => Self::UpcE,
            "itf" | "itf14" | "i25" | "interleaved2of5" | "vnsymbologyi2of5" => Self::Itf,
            "codabar" | "vnsymbologycodabar" => Self::Codabar,
            _ => Self::Unknown,
        }
    }

    /// Compact binary tag for optional symbology extension framing.
    pub const fn to_tag(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Qr => 1,
            Self::DataMatrix => 2,
            Self::Aztec => 3,
            Self::Pdf417 => 4,
            Self::Code128 => 5,
            Self::Code39 => 6,
            Self::Code93 => 7,
            Self::Ean13 => 8,
            Self::Ean8 => 9,
            Self::UpcA => 10,
            Self::UpcE => 11,
            Self::Itf => 12,
            Self::Codabar => 13,
        }
    }

    pub const fn from_tag(tag: u8) -> Self {
        match tag {
            1 => Self::Qr,
            2 => Self::DataMatrix,
            3 => Self::Aztec,
            4 => Self::Pdf417,
            5 => Self::Code128,
            6 => Self::Code39,
            7 => Self::Code93,
            8 => Self::Ean13,
            9 => Self::Ean8,
            10 => Self::UpcA,
            11 => Self::UpcE,
            12 => Self::Itf,
            13 => Self::Codabar,
            _ => Self::Unknown,
        }
    }
}

/// Single detected QR code / barcode item with Vision-normalized bottom-left
/// coordinates (`0.0..=1.0`, or `Rect::ZERO` when unlocalized).
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedBarcode {
    pub payload: String,
    /// Vision normalized bottom-left bounding box (`0..1`); `Rect::ZERO` if unknown.
    pub rect: Rect,
    pub symbology: BarcodeSymbology,
}

impl DetectedBarcode {
    pub fn new(payload: impl Into<String>, rect: Rect, is_qr_code: bool) -> Self {
        Self {
            payload: payload.into(),
            rect,
            symbology: if is_qr_code {
                BarcodeSymbology::Qr
            } else {
                BarcodeSymbology::Unknown
            },
        }
    }

    pub fn with_symbology(
        payload: impl Into<String>,
        rect: Rect,
        symbology: BarcodeSymbology,
    ) -> Self {
        Self {
            payload: payload.into(),
            rect,
            symbology,
        }
    }

    #[inline]
    pub fn is_qr_code(&self) -> bool {
        self.symbology == BarcodeSymbology::Qr
    }

    /// Maps Vision bottom-left normalized coordinates into a top-left overlay
    /// coordinate rect inside `selection`.
    pub fn overlay_rect(&self, selection: Rect) -> Rect {
        if self.rect.width <= 0.001
            || self.rect.height <= 0.001
            || selection.width <= 1.0
            || selection.height <= 1.0
        {
            return Rect::ZERO;
        }
        let nx = self.rect.min_x().clamp(0.0, 1.0);
        let ny = self.rect.min_y().clamp(0.0, 1.0);
        let nw = self.rect.width.clamp(0.0, 1.0 - nx);
        let nh = self.rect.height.clamp(0.0, 1.0 - ny);
        let x = selection.min_x() + nx * selection.width;
        let y = selection.min_y() + (1.0 - (ny + nh)) * selection.height;
        Rect::new(x, y, nw * selection.width, nh * selection.height)
    }

    /// Deduplicates spatially overlapping identical-payload detections while
    /// preserving multiple distinct barcodes that happen to carry the same payload,
    /// then sorts in reading order (top-to-bottom, left-to-right).
    pub fn deduplicated(raw_items: &[DetectedBarcode]) -> Vec<DetectedBarcode> {
        let mut kept: Vec<DetectedBarcode> = Vec::new();
        for item in raw_items {
            let trimmed = item.payload.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = DetectedBarcode {
                payload: trimmed.to_owned(),
                rect: item.rect,
                symbology: item.symbology,
            };
            let is_spatial_dup = kept.iter().any(|existing| {
                if existing.payload != normalized.payload {
                    return false;
                }
                let a = existing.rect;
                let b = normalized.rect;
                if a.width <= 0.001 || a.height <= 0.001 || b.width <= 0.001 || b.height <= 0.001 {
                    return true;
                }
                let Some(inter) = a.intersection(b) else {
                    return false;
                };
                if inter.width <= 0.0 || inter.height <= 0.0 {
                    return false;
                }
                let inter_area = inter.width * inter.height;
                let union_area = a.width * a.height + b.width * b.height - inter_area;
                union_area > 0.0 && (inter_area / union_area) > 0.25
            });
            if !is_spatial_dup {
                kept.push(normalized);
            }
        }
        kept.sort_by(|a, b| {
            if (a.rect.max_y() - b.rect.max_y()).abs() > 0.06 {
                b.rect.max_y().total_cmp(&a.rect.max_y())
            } else {
                a.rect.min_x().total_cmp(&b.rect.min_x())
            }
        });
        kept
    }

    /// Merges barcode detections produced on overlapping strips back into full-image
    /// normalized coordinates and deduplicates across strip boundaries.
    pub fn merge_strip_barcodes(
        strip_results: &[(OCRStrip, Vec<DetectedBarcode>)],
        long_length: usize,
        vertical: bool,
    ) -> Vec<DetectedBarcode> {
        let mut all = Vec::new();
        for (strip, items) in strip_results {
            for item in items {
                let mapped_rect = if item.rect.width > 0.001 && item.rect.height > 0.001 {
                    OCRStripPlanner::map_box(item.rect, strip.range.clone(), long_length, vertical)
                } else {
                    Rect::ZERO
                };
                all.push(DetectedBarcode {
                    payload: item.payload.clone(),
                    rect: mapped_rect,
                    symbology: item.symbology,
                });
            }
        }
        Self::deduplicated(&all)
    }
}

/// Collision-free placement of in-place QR/barcode action pills on the capture
/// overlay (top-left coordinate system).
pub struct OverlayQRBannerLayout;

impl OverlayQRBannerLayout {
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        qr_rects: &[Rect],
        pill_sizes: &[Size],
        selection: Rect,
        canvas_width: f64,
        safe_top: f64,
        safe_bottom: f64,
        hud_pill_frame: Option<Rect>,
        obstacles: &[Rect],
    ) -> Vec<Point> {
        let count = qr_rects.len().min(pill_sizes.len());
        if count == 0 {
            return Vec::new();
        }
        let pad_x: f64 = 10.0;
        let gap_y: f64 = 6.0;
        let mut placed_rects: Vec<Rect> = Vec::with_capacity(count);
        let mut origins: Vec<Point> = Vec::with_capacity(count);

        let clamp_x = |x: f64, width: f64| -> f64 {
            let max_x = pad_x.max(canvas_width - width - pad_x);
            x.clamp(pad_x, max_x).round()
        };

        let is_valid_y = |y: f64, height: f64| -> bool { y >= safe_top && (y + height) <= safe_bottom };

        let hits_hard_obstacle = |rect: Rect, include_hud: bool, placed: &[Rect]| -> bool {
            for &obs in obstacles {
                if !obs.is_empty() && rect.intersects(obs.inset_by(-4.0, -2.0)) {
                    return true;
                }
            }
            if include_hud
                && let Some(hud) = hud_pill_frame
                && !hud.is_empty()
                && rect.intersects(hud.inset_by(-4.0, -2.0))
            {
                return true;
            }
            for &prev in placed {
                if rect.intersects(prev.inset_by(-3.0, -2.0)) {
                    return true;
                }
            }
            false
        };

        for i in 0..count {
            let sz = pill_sizes[i];
            let raw_qr = qr_rects[i];
            let anchor = if raw_qr.width >= 6.0 && raw_qr.height >= 6.0 {
                raw_qr
            } else {
                selection
            };
            let center_x = clamp_x(anchor.mid_x() - sz.width * 0.5, sz.width);
            let above_y = (anchor.min_y() - sz.height - gap_y).round();
            let below_y = (anchor.max_y() + gap_y).round();
            let inside_top_y = (anchor.min_y() + gap_y).round();

            let mut chosen: Option<Rect> = None;

            // 1) Preferred: centered directly above QR code
            let above_rect = Rect::new(center_x, above_y, sz.width, sz.height);
            if is_valid_y(above_y, sz.height) {
                if !hits_hard_obstacle(above_rect, true, &placed_rects) {
                    chosen = Some(above_rect);
                } else if !hits_hard_obstacle(above_rect, false, &placed_rects)
                    && let Some(hud) = hud_pill_frame
                    && !hud.is_empty()
                    && hud.max_x() < anchor.max_x()
                {
                    let nudged_x = clamp_x(hud.max_x() + 6.0, sz.width);
                    let nudged = Rect::new(nudged_x, above_y, sz.width, sz.height);
                    if !hits_hard_obstacle(nudged, true, &placed_rects) {
                        chosen = Some(nudged);
                    }
                }
            }

            // 2) Secondary: centered directly below QR code
            if chosen.is_none() && is_valid_y(below_y, sz.height) {
                let below_rect = Rect::new(center_x, below_y, sz.width, sz.height);
                if !hits_hard_obstacle(below_rect, true, &placed_rects) {
                    chosen = Some(below_rect);
                }
            }

            // 3) Stagger above colliding placed pills
            if chosen.is_none() {
                let probe = Rect::new(center_x, above_y, sz.width, sz.height);
                let top_most = placed_rects
                    .iter()
                    .filter(|prev| probe.intersects(prev.inset_by(-3.0, -2.0)))
                    .map(|prev| prev.min_y())
                    .min_by(|a, b| a.total_cmp(b));
                if let Some(top_y) = top_most {
                    let staggered_y = (top_y - sz.height - 4.0).round();
                    let staggered = Rect::new(center_x, staggered_y, sz.width, sz.height);
                    if is_valid_y(staggered_y, sz.height)
                        && !hits_hard_obstacle(staggered, true, &placed_rects)
                    {
                        chosen = Some(staggered);
                    }
                }
            }

            // 4) Fallback: top-inside QR rect
            let final_rect = chosen.unwrap_or_else(|| {
                let max_y = safe_top.max(safe_bottom - sz.height);
                let clamped_y = inside_top_y.clamp(safe_top, max_y).round();
                let inside = Rect::new(center_x, clamped_y, sz.width, sz.height);
                if !hits_hard_obstacle(inside, false, &placed_rects) {
                    inside
                } else {
                    let fallback_y = above_y.clamp(safe_top, max_y).round();
                    Rect::new(center_x, fallback_y, sz.width, sz.height)
                }
            });

            placed_rects.push(final_rect);
            origins.push(final_rect.origin());
        }
        origins
    }
}

/// Suggested user action for a classified barcode payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BarcodeActionKind {
    Copy,
    CopyPassword,
    CopyLink,
    OpenUrl,
    ComposeEmail,
    CallPhone,
    CopyTotpSecret,
    SaveContact,
}

/// Semantically parsed QR/barcode payload (URL, Wi-Fi, Email, Phone, vCard, TOTP, PlainText).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParsedBarcodePayload {
    Url {
        url: String,
        host_display: String,
        raw: String,
    },
    Wifi {
        ssid: String,
        password: Option<String>,
        security: Option<String>,
        hidden: bool,
        raw: String,
    },
    Email {
        address: String,
        raw: String,
    },
    Phone {
        number: String,
        raw: String,
    },
    VCard {
        full_name: Option<String>,
        phone: Option<String>,
        email: Option<String>,
        org: Option<String>,
        raw: String,
    },
    Totp {
        issuer: Option<String>,
        account: Option<String>,
        secret: String,
        raw: String,
    },
    Text(String),
}

impl ParsedBarcodePayload {
    pub fn parse(raw_input: &str) -> Self {
        let raw = raw_input.trim();
        let lower = raw.to_ascii_lowercase();

        // 1) HTTP / HTTPS URL (rejects unsafe schemes such as javascript:, file:, data:)
        if (lower.starts_with("http://") || lower.starts_with("https://"))
            && let Some((host, path)) = parse_http_host_and_path(raw)
        {
            let clean_path = if path.is_empty() || path == "/" {
                String::new()
            } else if path.chars().count() > 22 {
                let prefix: String = path.chars().take(22).collect();
                format!("{prefix}…")
            } else {
                path
            };
            let host_display = format!("{host}{clean_path}");
            return Self::Url {
                url: raw.to_owned(),
                host_display,
                raw: raw.to_owned(),
            };
        }

        // 2) Standard Wi-Fi QR: WIFI:T:WPA;S:MyNet;P:secret;H:true;;
        if lower.starts_with("wifi:") {
            let fields = parse_wifi_fields(&raw[5..]);
            if let Some(ssid) = fields.get("S").filter(|s| !s.is_empty()) {
                let password = fields
                    .get("P")
                    .filter(|p| !p.is_empty())
                    .cloned();
                let security = fields
                    .get("T")
                    .map(|t| t.to_ascii_uppercase())
                    .filter(|t| !t.is_empty() && t != "NOPASS");
                let hidden = fields
                    .get("H")
                    .is_some_and(|h| h.eq_ignore_ascii_case("true"));
                return Self::Wifi {
                    ssid: ssid.clone(),
                    password,
                    security,
                    hidden,
                    raw: raw.to_owned(),
                };
            }
        }

        // 3) Email: mailto:
        if lower.starts_with("mailto:") {
            let body = &raw[7..];
            let addr = body.split('?').next().unwrap_or("");
            if addr.contains('@') && !raw.chars().any(|c| c.is_whitespace()) {
                return Self::Email {
                    address: addr.to_owned(),
                    raw: raw.to_owned(),
                };
            }
        }

        // 4) Phone: tel:
        if lower.starts_with("tel:") {
            let num = raw[4..].trim();
            if !num.is_empty() {
                return Self::Phone {
                    number: num.to_owned(),
                    raw: raw.to_owned(),
                };
            }
        }

        // 5) TOTP authenticator URI: otpauth://totp/...
        if lower.starts_with("otpauth://totp/")
            && let Some(parsed) = parse_totp(raw)
        {
            return parsed;
        }

        // 6) vCard contact: BEGIN:VCARD ...
        if lower.starts_with("begin:vcard") {
            return parse_vcard(raw);
        }

        Self::Text(raw.to_owned())
    }

    pub fn raw_payload(&self) -> &str {
        match self {
            Self::Url { raw, .. }
            | Self::Wifi { raw, .. }
            | Self::Email { raw, .. }
            | Self::Phone { raw, .. }
            | Self::VCard { raw, .. }
            | Self::Totp { raw, .. }
            | Self::Text(raw) => raw,
        }
    }

    /// Value copied to clipboard by the primary copy button (Wi-Fi copies password
    /// directly when present; TOTP copies secret; email/phone copy address/number).
    pub fn primary_copy_value(&self) -> &str {
        match self {
            Self::Wifi { password, raw, .. } => password.as_deref().unwrap_or(raw.as_str()),
            Self::Email { address, .. } => address,
            Self::Phone { number, .. } => number,
            Self::Totp { secret, .. } => secret,
            Self::Url { raw, .. } | Self::VCard { raw, .. } | Self::Text(raw) => raw,
        }
    }

    pub fn primary_copy_label(&self, lang: ResolvedLanguage) -> String {
        let key = match self {
            Self::Wifi { password: Some(_), .. } => "复制密码",
            Self::Url { .. } => "复制链接",
            Self::Totp { .. } => "复制密钥",
            _ => "复制",
        };
        MSnipL10n::tr(lang, key)
    }

    pub fn copied_toast_message(&self, lang: ResolvedLanguage) -> String {
        let key = match self {
            Self::Wifi { password: Some(_), .. } => "✓ 已复制 Wi-Fi 密码",
            Self::Url { .. } => "✓ 已复制二维码链接",
            _ => "✓ 已复制二维码/条码内容",
        };
        MSnipL10n::tr(lang, key)
    }

    /// Safe URL that can be opened directly by the OS (`http`, `https`, `mailto`, `tel` only).
    pub fn openable_url(&self) -> Option<&str> {
        match self {
            Self::Url { url, .. } => Some(url.as_str()),
            Self::Email { raw, .. } => Some(raw.as_str()),
            Self::Phone { raw, .. } => Some(raw.as_str()),
            Self::Wifi { .. } | Self::VCard { .. } | Self::Totp { .. } | Self::Text(_) => None,
        }
    }

    pub fn open_action_label(&self, lang: ResolvedLanguage) -> Option<String> {
        let key = match self {
            Self::Url { .. } => "打开",
            Self::Email { .. } => "写邮件",
            Self::Phone { .. } => "呼叫",
            Self::Wifi { .. } | Self::VCard { .. } | Self::Totp { .. } | Self::Text(_) => {
                return None;
            }
        };
        Some(MSnipL10n::tr(lang, key))
    }

    pub fn suggested_actions(&self) -> Vec<BarcodeActionKind> {
        match self {
            Self::Url { .. } => vec![BarcodeActionKind::CopyLink, BarcodeActionKind::OpenUrl],
            Self::Wifi { password: Some(_), .. } => {
                vec![BarcodeActionKind::CopyPassword, BarcodeActionKind::Copy]
            }
            Self::Wifi { password: None, .. } => vec![BarcodeActionKind::Copy],
            Self::Email { .. } => vec![BarcodeActionKind::Copy, BarcodeActionKind::ComposeEmail],
            Self::Phone { .. } => vec![BarcodeActionKind::Copy, BarcodeActionKind::CallPhone],
            Self::VCard { .. } => vec![BarcodeActionKind::Copy, BarcodeActionKind::SaveContact],
            Self::Totp { .. } => vec![BarcodeActionKind::CopyTotpSecret, BarcodeActionKind::Copy],
            Self::Text(_) => vec![BarcodeActionKind::Copy],
        }
    }

    pub const fn symbol_name(&self) -> &'static str {
        match self {
            Self::Url { .. } => "link",
            Self::Wifi { .. } => "wifi",
            Self::Email { .. } => "envelope",
            Self::Phone { .. } => "phone",
            Self::VCard { .. } => "person.crop.rectangle",
            Self::Totp { .. } => "key",
            Self::Text(_) => "qrcode",
        }
    }

    pub fn short_title(&self, lang: ResolvedLanguage) -> String {
        match self {
            Self::Url { host_display, .. } => host_display.clone(),
            Self::Wifi { ssid, password, .. } => match password {
                Some(pw) => MSnipL10n::tr_fmt(lang, "Wi-Fi · %@（密码 %@）", &[ssid, pw]),
                None => MSnipL10n::tr_fmt(lang, "Wi-Fi · %@（无密码）", &[ssid]),
            },
            Self::Email { address, .. } => address.clone(),
            Self::Phone { number, .. } => number.clone(),
            Self::VCard { full_name, org, .. } => full_name
                .clone()
                .or_else(|| org.clone())
                .unwrap_or_else(|| "vCard".to_owned()),
            Self::Totp { issuer, account, .. } => match (issuer, account) {
                (Some(iss), Some(acc)) => format!("TOTP · {iss} ({acc})"),
                (Some(iss), None) => format!("TOTP · {iss}"),
                (None, Some(acc)) => format!("TOTP · {acc}"),
                (None, None) => "TOTP".to_owned(),
            },
            Self::Text(s) => {
                let one_line = s.replace('\n', " ");
                if one_line.chars().count() > 42 {
                    let prefix: String = one_line.chars().take(42).collect();
                    format!("{prefix}…")
                } else {
                    one_line
                }
            }
        }
    }

    pub fn detail_text(&self, lang: ResolvedLanguage) -> String {
        match self {
            Self::Url { raw, .. } => raw.clone(),
            Self::Wifi {
                ssid,
                password,
                security,
                ..
            } => {
                let mut segs = vec![MSnipL10n::tr_fmt(lang, "网络：%@", &[ssid])];
                if let Some(pw) = password {
                    segs.push(MSnipL10n::tr_fmt(lang, "密码：%@", &[pw]));
                }
                if let Some(sec) = security {
                    segs.push(sec.clone());
                }
                segs.join(" · ")
            }
            Self::Email { address, .. } => address.clone(),
            Self::Phone { number, .. } => number.clone(),
            Self::VCard {
                full_name,
                phone,
                email,
                org,
                raw,
            } => {
                let mut segs = Vec::new();
                if let Some(n) = full_name {
                    segs.push(n.clone());
                }
                if let Some(o) = org {
                    segs.push(o.clone());
                }
                if let Some(p) = phone {
                    segs.push(p.clone());
                }
                if let Some(e) = email {
                    segs.push(e.clone());
                }
                if segs.is_empty() {
                    raw.clone()
                } else {
                    segs.join(" · ")
                }
            }
            Self::Totp {
                issuer,
                account,
                secret,
                ..
            } => {
                let mut segs = Vec::new();
                if let Some(iss) = issuer {
                    segs.push(iss.clone());
                }
                if let Some(acc) = account {
                    segs.push(acc.clone());
                }
                segs.push(secret.clone());
                segs.join(" · ")
            }
            Self::Text(s) => s.clone(),
        }
    }
}

fn parse_http_host_and_path(raw: &str) -> Option<(String, String)> {
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let after_scheme = raw.split_once("://")?.1;
    if after_scheme.is_empty() {
        return None;
    }
    let auth_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..auth_end];
    let rest = &after_scheme[auth_end..];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let host = if host_port.starts_with('[') {
        // IPv6 literal [::1]:8080
        let end = host_port.find(']')?;
        &host_port[..=end]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return None;
    }
    let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
    let path = &rest[..path_end];
    Some((host.to_owned(), path.to_owned()))
}

fn parse_wifi_fields(body: &str) -> HashMap<String, String> {
    let mut result = HashMap::new();
    let mut key = String::new();
    let mut value = String::new();
    let mut reading_value = false;
    let mut escaped = false;

    let commit = |result: &mut HashMap<String, String>,
                  key: &mut String,
                  value: &mut String,
                  reading_value: &mut bool| {
        if !key.is_empty() {
            result.insert(key.to_ascii_uppercase(), std::mem::take(value));
        } else {
            value.clear();
        }
        key.clear();
        *reading_value = false;
    };

    for ch in body.chars() {
        if escaped {
            if reading_value {
                value.push(ch);
            } else {
                key.push(ch);
            }
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == ';' {
            commit(&mut result, &mut key, &mut value, &mut reading_value);
            continue;
        }
        if ch == ':' && !reading_value {
            reading_value = true;
            continue;
        }
        if reading_value {
            value.push(ch);
        } else {
            key.push(ch);
        }
    }
    commit(&mut result, &mut key, &mut value, &mut reading_value);
    result
}

fn parse_totp(raw: &str) -> Option<ParsedBarcodePayload> {
    let rest = &raw[15..]; // strip "otpauth://totp/"
    let (label_raw, query) = rest.split_once('?')?;
    let label = percent_decode(label_raw);
    let mut label_issuer: Option<String> = None;
    let mut account: Option<String> = None;
    if let Some((iss, acc)) = label.split_once(':') {
        let iss_t = iss.trim();
        let acc_t = acc.trim();
        if !iss_t.is_empty() {
            label_issuer = Some(iss_t.to_owned());
        }
        if !acc_t.is_empty() {
            account = Some(acc_t.to_owned());
        }
    } else if !label.trim().is_empty() {
        account = Some(label.trim().to_owned());
    }

    let mut secret: Option<String> = None;
    let mut query_issuer: Option<String> = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k.eq_ignore_ascii_case("secret") {
                let dec = percent_decode(v);
                if !dec.trim().is_empty() {
                    secret = Some(dec.trim().to_owned());
                }
            } else if k.eq_ignore_ascii_case("issuer") {
                let dec = percent_decode(v);
                if !dec.trim().is_empty() {
                    query_issuer = Some(dec.trim().to_owned());
                }
            }
        }
    }

    Some(ParsedBarcodePayload::Totp {
        issuer: query_issuer.or(label_issuer),
        account,
        secret: secret?,
        raw: raw.to_owned(),
    })
}

fn parse_vcard(raw: &str) -> ParsedBarcodePayload {
    let mut full_name: Option<String> = None;
    let mut n_fallback: Option<String> = None;
    let mut phone: Option<String> = None;
    let mut email: Option<String> = None;
    let mut org: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        let Some((key_part, val_part)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key_part
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let val = val_part.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "FN" if full_name.is_none() => full_name = Some(val.to_owned()),
            "N" if n_fallback.is_none() => {
                let parts: Vec<&str> = val.split(';').filter(|s| !s.is_empty()).collect();
                if !parts.is_empty() {
                    n_fallback = Some(parts.join(" "));
                }
            }
            "TEL" if phone.is_none() => phone = Some(val.to_owned()),
            "EMAIL" if email.is_none() => email = Some(val.to_owned()),
            "ORG" if org.is_none() => {
                org = Some(val.trim_end_matches(';').replace(';', " "));
            }
            _ => {}
        }
    }

    ParsedBarcodePayload::VCard {
        full_name: full_name.or(n_fallback),
        phone,
        email,
        org,
        raw: raw.to_owned(),
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
