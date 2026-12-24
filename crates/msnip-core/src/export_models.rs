//! Export formats, save filename template engine, backdrop beautifier presets,
//! quick watermark configuration, and overlay toolbar obstacle-avoiding layout.
//!
//! 1:1 port of `ImageExportOptions.swift`, `BackdropBeautifier.swift` models,
//! and `CaptureWatermarkAndQR.swift`.

use crate::geometry::{Point, Rect, RgbSampler, Size};
use crate::theme::Rgba;

/// Gradient backdrop theme presets (exact parity with `BackdropStyle`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum BackdropStyle {
    #[default]
    None,
    OceanAurora,
    WarmSunset,
    EmeraldMist,
    CleanStudio,
    NoirCarbon,
}

impl BackdropStyle {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::OceanAurora,
        Self::WarmSunset,
        Self::EmeraldMist,
        Self::CleanStudio,
        Self::NoirCarbon,
    ];

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::None => "无衬底",
            Self::OceanAurora => "极光蓝紫",
            Self::WarmSunset => "落日暖橙",
            Self::EmeraldMist => "森系青翠",
            Self::CleanStudio => "极简银灰",
            Self::NoirCarbon => "暗夜深空",
        }
    }

    pub fn is_light_backdrop(self) -> bool {
        self == Self::CleanStudio
    }

    pub fn gradient_stops(self) -> &'static [Rgba] {
        const OCEAN: [Rgba; 3] = [
            Rgba::new(67, 56, 202, 255),
            Rgba::new(126, 34, 206, 255),
            Rgba::new(14, 165, 233, 255),
        ];
        const SUNSET: [Rgba; 3] = [
            Rgba::new(244, 63, 94, 255),
            Rgba::new(249, 115, 22, 255),
            Rgba::new(251, 191, 36, 255),
        ];
        const EMERALD: [Rgba; 3] = [
            Rgba::new(13, 148, 136, 255),
            Rgba::new(16, 185, 129, 255),
            Rgba::new(110, 231, 183, 255),
        ];
        const STUDIO: [Rgba; 3] = [
            Rgba::new(236, 240, 246, 255),
            Rgba::new(214, 222, 235, 255),
            Rgba::new(201, 211, 227, 255),
        ];
        const NOIR: [Rgba; 3] = [
            Rgba::new(34, 39, 52, 255),
            Rgba::new(20, 23, 32, 255),
            Rgba::new(13, 15, 22, 255),
        ];
        match self {
            Self::None => &[],
            Self::OceanAurora => &OCEAN,
            Self::WarmSunset => &SUNSET,
            Self::EmeraldMist => &EMERALD,
            Self::CleanStudio => &STUDIO,
            Self::NoirCarbon => &NOIR,
        }
    }

    pub fn padding_points(logical_size: Size) -> f64 {
        (logical_size.width.min(logical_size.height) * 0.12)
            .clamp(32.0, 68.0)
            .round()
    }
}

/// Output aspect ratio for beautified backdrop cards.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum BackdropAspectRatio {
    #[default]
    Auto,
    Ratio16x9,
    Ratio4x3,
    Ratio1x1,
}

impl BackdropAspectRatio {
    pub fn numeric_ratio(self) -> Option<f64> {
        match self {
            Self::Auto => None,
            Self::Ratio16x9 => Some(16.0 / 9.0),
            Self::Ratio4x3 => Some(4.0 / 3.0),
            Self::Ratio1x1 => Some(1.0),
        }
    }
}

/// Watermark presentation style.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum WatermarkStyle {
    #[default]
    None,
    Corner,
    Tiled,
}

/// Persistent quick watermark config with logarithmic 1..=100 size scale mapping.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CaptureWatermarkConfig {
    pub preferred_style: WatermarkStyle,
    pub text: String,
    pub opacity: f64,
    pub size_scale: f64,
    pub include_date: bool,
}

impl Default for CaptureWatermarkConfig {
    fn default() -> Self {
        Self {
            preferred_style: WatermarkStyle::Corner,
            text: String::new(),
            opacity: Self::DEFAULT_OPACITY,
            size_scale: Self::DEFAULT_SIZE_SCALE,
            include_date: false,
        }
    }
}

impl CaptureWatermarkConfig {
    pub const MIN_OPACITY: f64 = 0.15;
    pub const MAX_OPACITY: f64 = 1.0;
    pub const DEFAULT_OPACITY: f64 = 0.78;

    pub const MIN_SIZE_SCALE: f64 = 0.32;
    pub const MAX_SIZE_SCALE: f64 = 5.8;
    pub const DEFAULT_SIZE_SCALE: f64 = 1.0;

    pub const MIN_SIZE_LEVEL: i32 = 1;
    pub const MAX_SIZE_LEVEL: i32 = 100;
    pub const DEFAULT_SIZE_LEVEL: i32 = 40;

    pub fn clamped_opacity(raw: f64) -> f64 {
        raw.clamp(Self::MIN_OPACITY, Self::MAX_OPACITY)
    }

    pub fn clamped_size_scale(raw: f64) -> f64 {
        raw.clamp(Self::MIN_SIZE_SCALE, Self::MAX_SIZE_SCALE)
    }

    pub fn clamped_size_level(raw: i32) -> i32 {
        raw.clamp(Self::MIN_SIZE_LEVEL, Self::MAX_SIZE_LEVEL)
    }

    pub fn size_scale_for_level(level: i32) -> f64 {
        let clamped = Self::clamped_size_level(level);
        if clamped == Self::MIN_SIZE_LEVEL {
            return Self::MIN_SIZE_SCALE;
        }
        if clamped == Self::MAX_SIZE_LEVEL {
            return Self::MAX_SIZE_SCALE;
        }
        if clamped == Self::DEFAULT_SIZE_LEVEL {
            return Self::DEFAULT_SIZE_SCALE;
        }
        let t = (clamped - Self::MIN_SIZE_LEVEL) as f64
            / (Self::MAX_SIZE_LEVEL - Self::MIN_SIZE_LEVEL) as f64;
        let ratio = Self::MAX_SIZE_SCALE / Self::MIN_SIZE_SCALE;
        Self::clamped_size_scale(Self::MIN_SIZE_SCALE * ratio.powf(t))
    }

    pub fn size_level_for_scale(scale: f64) -> i32 {
        let s = Self::clamped_size_scale(scale);
        let t =
            (s / Self::MIN_SIZE_SCALE).ln() / (Self::MAX_SIZE_SCALE / Self::MIN_SIZE_SCALE).ln();
        let raw = (t * (Self::MAX_SIZE_LEVEL - Self::MIN_SIZE_LEVEL) as f64).round() as i32
            + Self::MIN_SIZE_LEVEL;
        Self::clamped_size_level(raw)
    }

    pub fn size_level(&self) -> i32 {
        Self::size_level_for_scale(self.size_scale)
    }

    pub fn set_size_level(&mut self, level: i32) {
        self.size_scale = Self::size_scale_for_level(level);
    }

    pub fn resolved_text(&self, ymd: Option<(i32, u32, u32)>) -> String {
        let trimmed = self.text.trim();
        let base = if trimmed.is_empty() { "MSnip" } else { trimmed };
        if self.include_date
            && let Some((y, m, d)) = ymd
        {
            return format!("{base} · {y:04}.{m:02}.{d:02}");
        }
        base.to_owned()
    }

    /// Samples a 6×6 grid inside `selection` (sampler pixel coordinates) to decide whether the
    /// image is dark (Rec.709 < 0.52).
    pub fn estimate_is_dark(sampler: &dyn RgbSampler, selection: Rect) -> bool {
        let min_x = (selection.min_x().round() as i32).max(0);
        let min_y = (selection.min_y().round() as i32).max(0);
        let max_x = (selection.max_x().round() as i32 - 1).min(sampler.width() as i32 - 1);
        let max_y = (selection.max_y().round() as i32 - 1).min(sampler.height() as i32 - 1);
        if max_x < min_x || max_y < min_y {
            return false;
        }
        let grid = 6;
        let mut luma_sum = 0.0;
        let mut count = 0;
        for gy in 0..grid {
            let py = min_y + ((max_y - min_y) * (2 * gy + 1)) / (2 * grid);
            for gx in 0..grid {
                let px = min_x + ((max_x - min_x) * (2 * gx + 1)) / (2 * grid);
                let (r, g, b) = sampler.sample_rgb(px, py);
                luma_sum += (0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64) / 255.0;
                count += 1;
            }
        }
        count > 0 && (luma_sum / count as f64) < 0.52
    }
}

/// Cross-platform image export formats.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum CaptureExportFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
    Bmp,
    Tiff,
}

impl CaptureExportFormat {
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::Webp, Self::Bmp, Self::Tiff];

    pub fn file_extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
        }
    }

    pub fn requires_opaque_background(self) -> bool {
        matches!(self, Self::Jpeg | Self::Bmp)
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.trim().to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "webp" => Some(Self::Webp),
            "bmp" => Some(Self::Bmp),
            "tif" | "tiff" => Some(Self::Tiff),
            _ => None,
        }
    }
}

/// Timestamp components (Gregorian, local time) for deterministic template rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimestampParts {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
}

pub struct SaveFilenameTemplate;

impl SaveFilenameTemplate {
    pub const DEFAULT_TEMPLATE: &'static str = "MSnip-{date}-{time}";

    pub fn render(
        raw_template: &str,
        ts: TimestampParts,
        pixel_width: Option<usize>,
        pixel_height: Option<usize>,
        file_extension: &str,
        append_millis_if_no_millis: bool,
    ) -> String {
        let yyyy = format!("{:04}", ts.year);
        let mm_mon = format!("{:02}", ts.month);
        let dd = format!("{:02}", ts.day);
        let hh = format!("{:02}", ts.hour);
        let mm_min = format!("{:02}", ts.minute);
        let ss = format!("{:02}", ts.second);
        let sss = format!("{:03}", ts.millis.min(999));
        let date_str = format!("{yyyy}{mm_mon}{dd}");
        let time_str = format!("{hh}{mm_min}{ss}");

        let trimmed = raw_template.trim();
        let mut stem = if trimmed.is_empty() {
            Self::DEFAULT_TEMPLATE.to_owned()
        } else {
            trimmed.to_owned()
        };
        let had_millis = stem.contains("{SSS}");
        let w_str = pixel_width
            .map(|v| v.to_string())
            .unwrap_or_else(|| "0".into());
        let h_str = pixel_height
            .map(|v| v.to_string())
            .unwrap_or_else(|| "0".into());

        for (token, val) in [
            ("{date}", date_str.as_str()),
            ("{time}", time_str.as_str()),
            ("{yyyy}", yyyy.as_str()),
            ("{MM}", mm_mon.as_str()),
            ("{dd}", dd.as_str()),
            ("{HH}", hh.as_str()),
            ("{mm}", mm_min.as_str()),
            ("{ss}", ss.as_str()),
            ("{SSS}", sss.as_str()),
            ("{w}", w_str.as_str()),
            ("{h}", h_str.as_str()),
        ] {
            stem = stem.replace(token, val);
        }
        stem = Self::sanitize_stem(&stem);
        if stem.is_empty() {
            stem = format!("MSnip-{date_str}-{time_str}");
        }
        if append_millis_if_no_millis && !had_millis {
            stem.push('-');
            stem.push_str(&sss);
        }
        let ext = file_extension.trim_matches(|c: char| c == '.' || c.is_whitespace());
        if ext.is_empty() {
            stem
        } else {
            format!("{stem}.{ext}")
        }
    }

    fn sanitize_stem(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        for ch in raw.chars() {
            if matches!(
                ch,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\r' | '\n' | '\t'
            ) {
                out.push('-');
            } else {
                out.push(ch);
            }
        }
        while out.contains("..") {
            out = out.replace("..", "-");
        }
        let trimmed = out.trim_matches(|c: char| c == '.' || c == ' ');
        trimmed.chars().take(100).collect()
    }
}

/// Safe placement of main toolbar, side pills, and pop-out panels avoiding obstacles.
#[derive(Debug, Clone)]
pub struct OverlayToolbarLayout {
    pub safe_bounds: Rect,
    pub obstacles: Vec<Rect>,
    selection: Rect,
    anchor: Rect,
    gap: f64,
}

impl OverlayToolbarLayout {
    pub fn new(selection: Rect, pill_size: Size, safe_bounds: Rect) -> Self {
        let left = selection.min_x() - pill_size.width - 10.0;
        let mut x = selection.max_x() + 10.0;
        let mut y = selection.min_y() + 2.0;
        if x + pill_size.width > safe_bounds.max_x() {
            if left >= safe_bounds.min_x() + 2.0 {
                x = left;
            } else {
                x = (selection.max_x() - 12.0).min(safe_bounds.max_x() - 2.0) - pill_size.width;
                y = (safe_bounds.min_y() + 4.0).max(selection.min_y() + 12.0);
            }
        }
        let anchor = Rect::new(x.round(), y.round(), pill_size.width, pill_size.height);
        Self {
            safe_bounds,
            obstacles: Vec::new(),
            selection,
            anchor,
            gap: 8.0,
        }
    }

    pub fn automatic_origin(&self, size: Size, show_pills: bool) -> Point {
        let x = (self.selection.max_x() - size.width)
            .clamp(
                self.safe_bounds.min_x() + 10.0,
                (self.safe_bounds.max_x() - size.width - 10.0).max(self.safe_bounds.min_x() + 10.0),
            )
            .round();
        let mut below = self.selection.max_y() + 10.0;
        let mut above = self.selection.min_y() - 10.0 - size.height;
        if show_pills
            && x < self.anchor.max_x() + self.gap
            && x + size.width + self.gap > self.anchor.min_x()
        {
            below = below.max(self.safe_bounds.min_y() + self.anchor.height + self.gap);
            above =
                above.min(self.safe_bounds.max_y() - self.anchor.height - self.gap - size.height);
        }
        let y = if below + size.height + 40.0 <= self.safe_bounds.max_y() {
            below
        } else if above >= self.safe_bounds.min_y() {
            above
        } else {
            (self.selection.max_y() - size.height - 12.0)
                .min(self.safe_bounds.max_y() - size.height)
                .max(self.safe_bounds.min_y())
        };
        Point::new(x, y.round())
    }

    pub fn pills(&self) -> Rect {
        self.place(
            self.anchor,
            self.selection.mid_y().min(self.anchor.mid_y()),
            None,
        )
    }

    pub fn panel(&self, pills: Rect, slot_center_y: f64, size: Size) -> Rect {
        let right = pills.max_x() + self.gap;
        let left = pills.min_x() - size.width - self.gap;
        let fits_right = right + size.width <= self.safe_bounds.max_x();
        let center = pills.min_y() + slot_center_y;
        let rect = Rect::new(
            if fits_right { right } else { left },
            center - size.height * 0.5,
            size.width,
            size.height,
        );
        let mut layout = self.clone();
        layout.obstacles.push(pills);
        layout.place(rect, center, Some(if fits_right { left } else { right }))
    }

    fn place(&self, rect: Rect, center_y: f64, alternate_x: Option<f64>) -> Rect {
        let x = rect.min_x().round().clamp(
            self.safe_bounds.min_x(),
            (self.safe_bounds.max_x() - rect.width).max(self.safe_bounds.min_x()),
        );
        let y = rect.min_y().round().clamp(
            self.safe_bounds.min_y(),
            (self.safe_bounds.max_y() - rect.height).max(self.safe_bounds.min_y()),
        );
        let preferred = Rect::new(x, y, rect.width, rect.height);
        let clear = |frame: Rect| -> bool {
            let padded = frame.inset_by(-self.gap, -self.gap);
            !self.obstacles.iter().any(|&o| padded.intersects(o))
        };
        if clear(preferred) {
            return preferred;
        }

        let mut best: Option<Rect> = None;
        let mut distance = f64::INFINITY;
        let try_column = |cx: f64, best: &mut Option<Rect>, distance: &mut f64| {
            if cx < self.safe_bounds.min_x() || cx + rect.width > self.safe_bounds.max_x() {
                return;
            }
            let mut consider = |cy: f64| {
                let frame = Rect::new(cx, cy, rect.width, rect.height);
                let d = (cx - x).abs() + (frame.mid_y() - center_y).abs();
                if d < *distance && self.safe_bounds.contains_rect(frame) && clear(frame) {
                    *best = Some(frame);
                    *distance = d;
                }
            };
            consider(y);
            for &bar in &self.obstacles {
                consider(bar.min_y() - self.gap - rect.height);
                consider(bar.max_y() + self.gap);
            }
        };
        try_column(x, &mut best, &mut distance);
        if best.is_none()
            && let Some(alt_x) = alternate_x
        {
            try_column(alt_x, &mut best, &mut distance);
        }
        if best.is_none() {
            for &bar in &self.obstacles {
                try_column(
                    bar.min_x() - self.gap - rect.width,
                    &mut best,
                    &mut distance,
                );
                try_column(bar.max_x() + self.gap, &mut best, &mut distance);
            }
        }
        best.unwrap_or(preferred)
    }
}
