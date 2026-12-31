//! Color sampling formatters (HEX/RGB/HSL/HSV + parsing) and the 26 rebindable
//! canvas single-key shortcuts with automatic conflict swapping.
//!
//! 1:1 port of `ColorSampling.swift` and `CanvasAction` from `ShortcutModels.swift`.

use std::collections::HashMap;

use crate::theme::Rgba;

/// Screen eyedropper copy formats (Shift cycles HEX → RGB → HSL → HSV).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum ColorCopyFormat {
    #[default]
    Hex,
    Rgb,
    Hsl,
    Hsv,
}

impl ColorCopyFormat {
    pub const ALL: [Self; 4] = [Self::Hex, Self::Rgb, Self::Hsl, Self::Hsv];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
            Self::Hsv => "HSV",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hsv,
            Self::Hsv => Self::Hex,
        }
    }

    pub fn format(self, r: i32, g: i32, b: i32) -> String {
        let cr = r.clamp(0, 255);
        let cg = g.clamp(0, 255);
        let cb = b.clamp(0, 255);
        match self {
            Self::Hex => format!("#{cr:02X}{cg:02X}{cb:02X}"),
            Self::Rgb => format!("rgb({cr}, {cg}, {cb})"),
            Self::Hsl => {
                let (h, s, l) = Self::rgb_to_hsl(cr, cg, cb);
                format!("hsl({h}, {s}%, {l}%)")
            }
            Self::Hsv => {
                let (h, s, v) = Self::rgb_to_hsv(cr, cg, cb);
                format!("hsv({h}, {s}%, {v}%)")
            }
        }
    }

    pub fn rgb_to_hsl(r: i32, g: i32, b: i32) -> (i32, i32, i32) {
        let rf = r as f64 / 255.0;
        let gf = g as f64 / 255.0;
        let bf = b as f64 / 255.0;
        let max_c = rf.max(gf).max(bf);
        let min_c = rf.min(gf).min(bf);
        let delta = max_c - min_c;
        let l = (max_c + min_c) * 0.5;
        if delta <= 1e-6 {
            return (0, 0, (l * 100.0).round() as i32);
        }
        let s = delta / (1.0 - (2.0 * l - 1.0).abs());
        let h_deg = Self::compute_hue_degrees(rf, gf, bf, max_c, delta);
        (
            (h_deg.round() as i32).rem_euclid(360),
            (s * 100.0).round() as i32,
            (l * 100.0).round() as i32,
        )
    }

    pub fn rgb_to_hsv(r: i32, g: i32, b: i32) -> (i32, i32, i32) {
        let rf = r as f64 / 255.0;
        let gf = g as f64 / 255.0;
        let bf = b as f64 / 255.0;
        let max_c = rf.max(gf).max(bf);
        let min_c = rf.min(gf).min(bf);
        let delta = max_c - min_c;
        if delta <= 1e-6 || max_c <= 1e-6 {
            return (0, 0, (max_c * 100.0).round() as i32);
        }
        let s = delta / max_c;
        let h_deg = Self::compute_hue_degrees(rf, gf, bf, max_c, delta);
        (
            (h_deg.round() as i32).rem_euclid(360),
            (s * 100.0).round() as i32,
            (max_c * 100.0).round() as i32,
        )
    }

    pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> Rgba {
        let ch = h.rem_euclid(360.0);
        let cs = s.clamp(0.0, 1.0);
        let cv = v.clamp(0.0, 1.0);
        let c = cv * cs;
        let x = c * (1.0 - ((ch / 60.0) % 2.0 - 1.0).abs());
        let m = cv - c;
        let (r1, g1, b1) = if ch < 60.0 {
            (c, x, 0.0)
        } else if ch < 120.0 {
            (x, c, 0.0)
        } else if ch < 180.0 {
            (0.0, c, x)
        } else if ch < 240.0 {
            (0.0, x, c)
        } else if ch < 300.0 {
            (x, 0.0, c)
        } else {
            (c, 0.0, x)
        };
        Rgba::new(
            ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
            255,
        )
    }

    fn compute_hue_degrees(rf: f64, gf: f64, bf: f64, max_c: f64, delta: f64) -> f64 {
        let mut raw = if (max_c - rf).abs() < 1e-12 {
            ((gf - bf) / delta) % 6.0
        } else if (max_c - gf).abs() < 1e-12 {
            ((bf - rf) / delta) + 2.0
        } else {
            ((rf - gf) / delta) + 4.0
        };
        raw *= 60.0;
        if raw < 0.0 {
            raw += 360.0;
        }
        raw
    }
}

impl Rgba {
    pub fn formatted(self, fmt: ColorCopyFormat) -> String {
        fmt.format(self.r() as i32, self.g() as i32, self.b() as i32)
    }

    pub fn relative_luminance(self) -> f64 {
        (0.2126 * self.r() as f64 + 0.7152 * self.g() as f64 + 0.0722 * self.b() as f64) / 255.0
    }

    /// Parses Snipaste clipboard color formats: `#RRGGBB`, `#RGB`, `#RRGGBBAA`,
    /// `rgb(r, g, b)`, `rgba(r, g, b, a)`, plus three 0..255 integers or three
    /// 0..1 floats separated by commas or spaces (`255, 0, 0`, `1.0 0.5 0`).
    pub fn parse_color_string(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return None;
        }
        if trimmed.starts_with('#') && trimmed.len() == 9 && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
            let val = u32::from_str_radix(&trimmed[1..], 16).ok()?;
            return Some(Self::new(
                ((val >> 24) & 0xFF) as u8,
                ((val >> 16) & 0xFF) as u8,
                ((val >> 8) & 0xFF) as u8,
                (val & 0xFF) as u8,
            ));
        }
        let lower_fn = trimmed.to_ascii_lowercase();
        if let Some(body) = lower_fn
            .strip_prefix("rgba(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let parts: Vec<&str> = body.split(',').map(str::trim).collect();
            if parts.len() == 4 {
                let rgb = parse_rgb_triplet(parts[0], parts[1], parts[2])?;
                let alpha = parts[3].parse::<f64>().ok()?;
                let a255 = if alpha <= 1.0 {
                    (alpha * 255.0).round()
                } else {
                    alpha
                };
                if (0.0..=255.0).contains(&a255) {
                    return Some(Self::new(rgb.0, rgb.1, rgb.2, a255 as u8));
                }
            }
        }
        // Snipaste bare triplets: `255, 0, 128` / `255 0 128` / `1.0, 0.5, 0.25`.
        let bare = trimmed.replace(',', " ");
        let fields: Vec<&str> = bare.split_whitespace().collect();
        if fields.len() == 3 {
            if let Some((r, g, b)) = parse_rgb_triplet(fields[0], fields[1], fields[2]) {
                return Some(Self::new(r, g, b, 255));
            }
        }
        let has_hash = trimmed.starts_with('#');
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let val = u32::from_str_radix(hex, 16).ok()?;
            return Some(Self::new(
                ((val >> 16) & 0xFF) as u8,
                ((val >> 8) & 0xFF) as u8,
                (val & 0xFF) as u8,
                255,
            ));
        }
        if trimmed.len() < 3 {
            return None;
        }
        if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            let val = u32::from_str_radix(hex, 16).ok()?;
            return Some(Self::new(
                (((val >> 8) & 0xF) * 17) as u8,
                (((val >> 4) & 0xF) * 17) as u8,
                ((val & 0xF) * 17) as u8,
                255,
            ));
        }
        if has_hash {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(body) = lower.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
            let parts: Vec<i32> = body
                .split(',')
                .filter_map(|p| p.trim().parse::<i32>().ok())
                .collect();
            if parts.len() == 3 && parts.iter().all(|&v| (0..=255).contains(&v)) {
                return Some(Self::new(parts[0] as u8, parts[1] as u8, parts[2] as u8, 255));
            }
        }
        None
    }
}

fn parse_rgb_triplet(a: &str, b: &str, c: &str) -> Option<(u8, u8, u8)> {
    let vals = [a.trim(), b.trim(), c.trim()];
    let floats: Vec<f64> = vals.iter().map(|s| s.parse::<f64>().ok()).collect::<Option<Vec<_>>>()?;
    if floats.iter().any(|v| !v.is_finite() || *v < 0.0) {
        return None;
    }
    let all_unit = floats.iter().all(|v| *v <= 1.0) && vals.iter().any(|s| s.contains('.'));
    let all_255 = floats.iter().all(|v| *v <= 255.0);
    if all_unit {
        Some((
            (floats[0] * 255.0).round() as u8,
            (floats[1] * 255.0).round() as u8,
            (floats[2] * 255.0).round() as u8,
        ))
    } else if all_255 {
        Some((
            floats[0].round() as u8,
            floats[1].round() as u8,
            floats[2].round() as u8,
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod color_parse_tests {
    use super::*;

    #[test]
    fn snipaste_color_formats_parse() {
        assert_eq!(Rgba::parse_color_string("255, 128, 0"), Some(Rgba::new(255, 128, 0, 255)));
        assert_eq!(Rgba::parse_color_string("1.0, 0.5, 0.0"), Some(Rgba::new(255, 128, 0, 255)));
        assert_eq!(Rgba::parse_color_string("#11223344"), Some(Rgba::new(0x11, 0x22, 0x33, 0x44)));
        assert_eq!(Rgba::parse_color_string("rgba(10, 20, 30, 0.5)"), Some(Rgba::new(10, 20, 30, 128)));
        assert_eq!(Rgba::parse_color_string("#F0A"), Some(Rgba::new(255, 0, 170, 255)));
        assert!(Rgba::parse_color_string("hello world").is_none());
    }
}

/// Grouping of the 26 canvas single-key shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanvasActionGroup {
    OutputAndModes,
    AnnotationTools,
    InspectionAndAppearance,
}

/// All 26 rebindable single-key canvas actions (exact parity with `CanvasAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanvasAction {
    Copy,
    QuickSave,
    Pin,
    Ocr,
    Translate,
    LongShot,
    Record,
    Cancel,
    Rect,
    Arrow,
    Pen,
    Text,
    Step,
    Mosaic,
    Eraser,
    TextCapsule,
    CornerRadius,
    BackdropOrCoord,
    Watermark,
    SnapWindow,
    Caliper,
    Eyedropper,
    CopyCoord,
    ToggleMagnifier,
    ToggleTips,
    ToggleAutoSnap,
}

impl CanvasAction {
    pub const ALL: [Self; 26] = [
        Self::Copy,
        Self::QuickSave,
        Self::Pin,
        Self::Ocr,
        Self::Translate,
        Self::LongShot,
        Self::Record,
        Self::Cancel,
        Self::Rect,
        Self::Arrow,
        Self::Pen,
        Self::Text,
        Self::Step,
        Self::Mosaic,
        Self::Eraser,
        Self::TextCapsule,
        Self::CornerRadius,
        Self::BackdropOrCoord,
        Self::Watermark,
        Self::SnapWindow,
        Self::Caliper,
        Self::Eyedropper,
        Self::CopyCoord,
        Self::ToggleMagnifier,
        Self::ToggleTips,
        Self::ToggleAutoSnap,
    ];

    pub fn key_id(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::QuickSave => "quickSave",
            Self::Pin => "pin",
            Self::Ocr => "ocr",
            Self::Translate => "translate",
            Self::LongShot => "longShot",
            Self::Record => "record",
            Self::Cancel => "cancel",
            Self::Rect => "rect",
            Self::Arrow => "arrow",
            Self::Pen => "pen",
            Self::Text => "text",
            Self::Step => "step",
            Self::Mosaic => "mosaic",
            Self::Eraser => "eraser",
            Self::TextCapsule => "textCapsule",
            Self::CornerRadius => "cornerRadius",
            Self::BackdropOrCoord => "backdropOrCoord",
            Self::Watermark => "watermark",
            Self::SnapWindow => "snapWindow",
            Self::Caliper => "caliper",
            Self::Eyedropper => "eyedropper",
            Self::CopyCoord => "copyCoord",
            Self::ToggleMagnifier => "toggleMagnifier",
            Self::ToggleTips => "toggleTips",
            Self::ToggleAutoSnap => "toggleAutoSnap",
        }
    }

    pub fn group(self) -> CanvasActionGroup {
        match self {
            Self::Copy
            | Self::QuickSave
            | Self::Pin
            | Self::Ocr
            | Self::Translate
            | Self::LongShot
            | Self::Record
            | Self::Cancel => CanvasActionGroup::OutputAndModes,
            Self::Rect
            | Self::Arrow
            | Self::Pen
            | Self::Text
            | Self::Step
            | Self::Mosaic
            | Self::Eraser
            | Self::TextCapsule => CanvasActionGroup::AnnotationTools,
            _ => CanvasActionGroup::InspectionAndAppearance,
        }
    }

    pub fn default_key(self) -> &'static str {
        match self {
            Self::Copy => "c",
            Self::QuickSave => "s",
            Self::Pin => "p",
            Self::Ocr => "t",
            Self::Translate => "y",
            Self::LongShot => "l",
            Self::Record => "v",
            Self::Cancel => "q",
            Self::Rect => "r",
            Self::Arrow => "a",
            Self::Pen => "d",
            Self::Text => "w",
            Self::Step => "n",
            Self::Mosaic => "m",
            Self::Eraser => "e",
            Self::TextCapsule => "k",
            Self::CornerRadius => "b",
            Self::BackdropOrCoord => "g",
            Self::Watermark => "j",
            Self::SnapWindow => "f",
            Self::Caliper => "z",
            Self::Eyedropper => "i",
            Self::CopyCoord => "x",
            Self::ToggleMagnifier => "o",
            Self::ToggleTips => "h",
            Self::ToggleAutoSnap => "u",
        }
    }

    pub fn resolve_action(key: &str, custom_map: &HashMap<String, String>) -> Option<Self> {
        let lower = key.to_ascii_lowercase();
        Self::ALL.into_iter().find(|&action| {
            let bound = custom_map
                .get(action.key_id())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| action.default_key().to_owned());
            bound == lower
        })
    }

    /// Rebinds a single-key action; if `raw_key` is already bound to another action, swaps them.
    pub fn bind_key(
        raw_key: &str,
        target: Self,
        custom_map: &mut HashMap<String, String>,
    ) -> Option<Self> {
        let key = raw_key.to_ascii_lowercase();
        let prev_key = custom_map
            .get(target.key_id())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| target.default_key().to_owned());
        if key == prev_key {
            return None;
        }
        let mut swapped = None;
        for other in Self::ALL {
            if other == target {
                continue;
            }
            let other_key = custom_map
                .get(other.key_id())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| other.default_key().to_owned());
            if other_key == key {
                if prev_key == other.default_key() {
                    custom_map.remove(other.key_id());
                } else {
                    custom_map.insert(other.key_id().to_owned(), prev_key.clone());
                }
                swapped = Some(other);
                break;
            }
        }
        if key == target.default_key() {
            custom_map.remove(target.key_id());
        } else {
            custom_map.insert(target.key_id().to_owned(), key);
        }
        swapped
    }
}
