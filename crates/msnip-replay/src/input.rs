//! Replay input types, corpus `meta.json` schema, RGBA8 `Raster`, and PNG I/O.
//!
//! Direct Rust port of MSnip's `scripts/longshot-replay/ReplayInput.swift`.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Matches `ScrollInputActivity.window` in MSnipCore (1.0 second).
pub const SCROLL_INPUT_ACTIVITY_WINDOW: f64 = 1.0;

/// Error type returned by replay parsing, auditing, and I/O routines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayError(pub String);

impl ReplayError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ReplayError {}

impl From<std::io::Error> for ReplayError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

impl From<serde_json::Error> for ReplayError {
    fn from(err: serde_json::Error) -> Self {
        Self(err.to_string())
    }
}

/// Scrolling region within the recorded viewport (physical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaRegion {
    pub top_px: usize,
    pub height_px: usize,
}

/// Recorded browser/window viewport size in logical points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaViewport {
    pub w: usize,
    pub h: usize,
}

/// Single frame entry in a corpus trajectory's `meta.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaFrame {
    pub file: String,
    pub scroll_y: f64,
    pub offset_px: usize,
    /// Optional capture timestamp in seconds since session start (synthetic & extended corpora).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_sec: Option<f64>,
    /// Optional timestamp of the most recent user input event in seconds since session start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_input_sec: Option<f64>,
}

/// Corpus trajectory metadata (`meta.json`), wire-compatible with MSnip's recorded corpus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub name: String,
    pub url: String,
    pub traj: String,
    pub dpr: usize,
    pub viewport: MetaViewport,
    pub region: MetaRegion,
    pub frames: Vec<MetaFrame>,
    /// Maximum scroll position in CSS pixels (`scrollHeight - clientHeight`), if recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_scroll_y: Option<f64>,
    /// Optional scroll axis (`"vertical"` or `"horizontal"`). Defaults to `"vertical"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<String>,
}

impl Meta {
    /// Returns `Some(false)` when pushing past page top (offset == 0) or `Some(true)` when
    /// pushing past page bottom (`maxScrollY`), given that frame `index` and `index - 1` have
    /// identical offsets after previously scrolling from elsewhere.
    pub fn pushes_past_edge(&self, index: usize) -> Option<bool> {
        if index == 0 || index >= self.frames.len() {
            return None;
        }
        let offset = self.frames[index].offset_px;
        if offset != self.frames[index - 1].offset_px {
            return None;
        }
        if !self.frames[..index].iter().any(|f| f.offset_px != offset) {
            return None;
        }
        if offset == 0 {
            return Some(false);
        }
        if let Some(max_scroll_y) = self.max_scroll_y {
            let max_px = (max_scroll_y * self.dpr as f64).round() as i64;
            if (offset as i64 - max_px).abs() <= self.dpr as i64 {
                return Some(true);
            }
        }
        None
    }

    /// Identifies synthetic ruler test pages (`file://.../ruler.html#plain` or `#effects`).
    pub fn ruler_type(&self) -> Option<&str> {
        if !self.url.starts_with("file://") {
            return None;
        }
        let (before_frag, frag) = self.url.split_once('#')?;
        let file_name = before_frag.rsplit('/').next()?;
        if file_name == "ruler.html" && matches!(frag, "plain" | "effects") {
            Some(frag)
        } else {
            None
        }
    }

    /// Returns true if the corpus trajectory represents a horizontal scroll session.
    pub fn is_horizontal(&self) -> bool {
        self.axis
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case("horizontal"))
    }

    /// Validates metadata invariants against expected directory name and trajectory.
    pub fn validate(&self, expected_name: &str, trajectory: &str) -> Result<(), ReplayError> {
        if self.name != expected_name || self.traj != trajectory {
            return Err(ReplayError::new("meta 与素材目录不一致"));
        }
        let valid_dpr = (1..=8).contains(&self.dpr);
        let valid_vw = (1..=32_768).contains(&self.viewport.w);
        let valid_vh = (1..=32_768).contains(&self.viewport.h);
        let scroll_dim = if self.is_horizontal() {
            self.viewport.w * self.dpr
        } else {
            self.viewport.h * self.dpr
        };
        let valid_region = self.region.height_px > 0
            && self.region.height_px <= scroll_dim
            && self.region.top_px <= scroll_dim - self.region.height_px;
        if !(valid_dpr && valid_vw && valid_vh && valid_region) {
            return Err(ReplayError::new("无效视口、倍数或滚动区域"));
        }
        if self.frames.is_empty() {
            return Err(ReplayError::new("空轨迹"));
        }
        if self.name.starts_with("ruler-") && self.ruler_type().is_none() {
            return Err(ReplayError::new("刻度素材缺少刻度页身份"));
        }
        for f in &self.frames {
            let valid_file = !f.file.contains('/') && f.file.ends_with(".png");
            let valid_off = f.offset_px <= i32::MAX as usize
                && f.scroll_y.is_finite()
                && (f.scroll_y * self.dpr as f64).round() == f.offset_px as f64;
            if !(valid_file && valid_off) {
                return Err(ReplayError::new(format!(
                    "帧文件名或滚动坐标无效（{}）",
                    f.file
                )));
            }
        }
        Ok(())
    }

    /// Mirrors `Meta.userScrolling(at:)` in `ReplayInput.swift`.
    ///
    /// For `auto` / `tail` trajectories, always returns `true`.
    /// When explicit `timestamp_sec` and `last_input_sec` are present on a frame, checks
    /// `ScrollInputActivity::isActive` semantics (`timestamp_sec - last_input_sec <= 1.0`).
    /// Otherwise uses the 5-frame (~1 s at 5 fps) offset-change sliding window.
    pub fn user_scrolling(&self, index: usize) -> bool {
        if self.traj == "auto" || self.traj == "tail" {
            return true;
        }
        if index == 0 || index >= self.frames.len() {
            return true;
        }
        if let (Some(ts), Some(last_in)) = (
            self.frames[index].timestamp_sec,
            self.frames[index].last_input_sec,
        ) {
            let since_input = ts - last_in;
            if since_input.is_finite() && since_input >= 0.0 {
                return since_input <= SCROLL_INPUT_ACTIVITY_WINDOW;
            }
        }
        let frames_per_second = 5.0_f64;
        let span = ((SCROLL_INPUT_ACTIVITY_WINDOW * frames_per_second).round() as usize).max(1);
        let lo = index.saturating_sub(span - 1).max(1);
        (lo..=index).any(|k| self.frames[k].offset_px != self.frames[k - 1].offset_px)
    }

    /// Loads and dimension-checks a PNG frame from `dir`.
    pub fn load_frame(&self, frame: &MetaFrame, dir: &Path) -> Result<Raster, ReplayError> {
        let img = Raster::read_png(&dir.join(&frame.file))?;
        if img.w != self.viewport.w * self.dpr || img.h != self.viewport.h * self.dpr {
            return Err(ReplayError::new(format!(
                "{} 尺寸与 meta.viewport × dpr 不符",
                frame.file
            )));
        }
        Ok(img)
    }
}

/// Top-down sRGB RGBA8 pixel buffer (`w * h * 4` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raster {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Raster {
    pub fn new(w: usize, h: usize, px: Vec<u8>) -> Self {
        assert_eq!(
            px.len(),
            w * h * 4,
            "Raster pixel buffer length mismatch: got {}, expected {}",
            px.len(),
            w * h * 4
        );
        Self { w, h, px }
    }

    pub fn solid(w: usize, h: usize, rgba: [u8; 4]) -> Self {
        let mut px = vec![0u8; w * h * 4];
        for chunk in px.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&rgba);
        }
        Self { w, h, px }
    }

    #[inline]
    pub fn pitch(&self) -> usize {
        self.w * 4
    }

    #[inline]
    pub fn row_slice(&self, y: usize) -> &[u8] {
        let pitch = self.pitch();
        &self.px[y * pitch..(y + 1) * pitch]
    }

    #[inline]
    pub fn row_slice_mut(&mut self, y: usize) -> &mut [u8] {
        let pitch = self.pitch();
        &mut self.px[y * pitch..(y + 1) * pitch]
    }

    #[inline]
    pub fn pixel_offset(&self, x: usize, y: usize) -> usize {
        (y * self.w + x) * 4
    }

    #[inline]
    pub fn set_rgb(&mut self, x: isize, y: isize, r: u8, g: u8, b: u8) {
        if x < 0 || y < 0 {
            return;
        }
        let (x, y) = (x as usize, y as usize);
        if x >= self.w || y >= self.h {
            return;
        }
        let k = self.pixel_offset(x, y);
        self.px[k] = r;
        self.px[k + 1] = g;
        self.px[k + 2] = b;
        self.px[k + 3] = 255;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_rect(&mut self, x0: isize, y0: isize, w: isize, h: isize, r: u8, g: u8, b: u8) {
        if w <= 0 || h <= 0 {
            return;
        }
        let xs = x0.max(0) as usize;
        let ys = y0.max(0) as usize;
        let xe = (x0 + w).min(self.w as isize).max(0) as usize;
        let ye = (y0 + h).min(self.h as isize).max(0) as usize;
        if xs >= xe || ys >= ye {
            return;
        }
        for y in ys..ye {
            let row = y * self.w;
            for x in xs..xe {
                let k = (row + x) * 4;
                self.px[k] = r;
                self.px[k + 1] = g;
                self.px[k + 2] = b;
                self.px[k + 3] = 255;
            }
        }
    }

    #[inline]
    pub fn luma(&self, x: usize, y: usize) -> usize {
        let k = self.pixel_offset(x, y);
        (self.px[k] as usize * 3 + self.px[k + 1] as usize * 6 + self.px[k + 2] as usize) / 10
    }

    /// Crops a contiguous vertical slice of rows into an independent `Raster`.
    pub fn crop_rows(&self, rows: Range<usize>) -> Result<Self, ReplayError> {
        if rows.is_empty() || rows.end > self.h {
            return Err(ReplayError::new("无法裁出完整采集区"));
        }
        let pitch = self.pitch();
        let px = self.px[rows.start * pitch..rows.end * pitch].to_vec();
        Ok(Self {
            w: self.w,
            h: rows.len(),
            px,
        })
    }

    /// Crops a contiguous horizontal slice of columns into an independent `Raster`.
    pub fn crop_cols(&self, cols: Range<usize>) -> Result<Self, ReplayError> {
        if cols.is_empty() || cols.end > self.w {
            return Err(ReplayError::new("无法裁出完整横向采集区"));
        }
        let new_w = cols.len();
        let mut px = vec![0u8; new_w * self.h * 4];
        for y in 0..self.h {
            let src_start = (y * self.w + cols.start) * 4;
            let dst_start = y * new_w * 4;
            px[dst_start..dst_start + new_w * 4]
                .copy_from_slice(&self.px[src_start..src_start + new_w * 4]);
        }
        Ok(Self {
            w: new_w,
            h: self.h,
            px,
        })
    }

    /// Rotates 90 degrees clockwise: `(x, y)` in `W x H` maps to `(H - 1 - y, x)` in `H x W`.
    /// Maps horizontal rightward scrolling (`+x`) cleanly to vertical downward scrolling (`+y`).
    pub fn rotate_cw90(&self) -> Self {
        let new_w = self.h;
        let new_h = self.w;
        let mut px = vec![0u8; new_w * new_h * 4];
        for y in 0..self.h {
            let dst_x = self.h - 1 - y;
            for x in 0..self.w {
                let src = (y * self.w + x) * 4;
                let dst = (x * new_w + dst_x) * 4;
                px[dst..dst + 4].copy_from_slice(&self.px[src..src + 4]);
            }
        }
        Self {
            w: new_w,
            h: new_h,
            px,
        }
    }

    /// Rotates 90 degrees counter-clockwise (exact inverse of `rotate_cw90`).
    pub fn rotate_ccw90(&self) -> Self {
        let new_w = self.h;
        let new_h = self.w;
        let mut px = vec![0u8; new_w * new_h * 4];
        for y in 0..self.h {
            for x in 0..self.w {
                let dst_x = y;
                let dst_y = self.w - 1 - x;
                let src = (y * self.w + x) * 4;
                let dst = (dst_y * new_w + dst_x) * 4;
                px[dst..dst + 4].copy_from_slice(&self.px[src..src + 4]);
            }
        }
        Self {
            w: new_w,
            h: new_h,
            px,
        }
    }

    /// Decodes a PNG file into sRGB RGBA8.
    pub fn read_png(path: &Path) -> Result<Self, ReplayError> {
        let bytes = fs::read(path).map_err(|_| {
            ReplayError::new(format!(
                "读图失败 {}",
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
            ))
        })?;
        Self::decode_png(&bytes)
    }

    /// Decodes PNG bytes into RGBA8.
    pub fn decode_png(bytes: &[u8]) -> Result<Self, ReplayError> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| ReplayError::new(format!("PNG 解码失败: {e}")))?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| ReplayError::new(format!("PNG 帧读取失败: {e}")))?;
        let raw = &buf[..info.buffer_size()];
        let w = info.width as usize;
        let h = info.height as usize;
        let px = match info.color_type {
            png::ColorType::Rgba => raw.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity(w * h * 4);
                for rgb in raw.as_chunks::<3>().0 {
                    out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity(w * h * 4);
                for ga in raw.as_chunks::<2>().0 {
                    out.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity(w * h * 4);
                for &g in raw {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            other => {
                return Err(ReplayError::new(format!("不支持的 PNG 色彩类型: {other:?}")));
            }
        };
        Ok(Self::new(w, h, px))
    }

    /// Encodes the raster as lossless RGBA8 PNG bytes.
    pub fn encode_png(&self) -> Result<Vec<u8>, ReplayError> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.w as u32, self.h as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| ReplayError::new(format!("无法创建 PNG: {e}")))?;
            writer
                .write_image_data(&self.px)
                .map_err(|e| ReplayError::new(format!("PNG 编码失败: {e}")))?;
        }
        Ok(out)
    }

    /// Saves the raster as PNG. Unless `replace_dump` is true, refuses to overwrite existing files.
    pub fn save_png(&self, path: &Path, replace_dump: bool) -> Result<(), ReplayError> {
        let data = self.encode_png()?;
        if replace_dump {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, data)?;
            Ok(())
        } else {
            save_new(&data, path)
        }
    }
}

/// Exclusively creates a new file (fails if it already exists) so golden baselines and
/// named audit reports can never be silently overwritten by concurrent replay processes.
pub fn save_new(data: &[u8], path: &Path) -> Result<(), ReplayError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    Ok(())
}

/// Copies a vertical row slice out of `img`, matching `copyRows` in `ReplayInput.swift`.
pub fn copy_rows(img: &Raster, rows: Range<usize>) -> Result<Raster, ReplayError> {
    img.crop_rows(rows)
}
