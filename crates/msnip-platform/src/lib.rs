//! Cross-platform OS capture, smart clipboard projection, atomic quick-save,
//! and desktop environment abstraction for MSnip-RS.

pub mod clipboard;
pub mod config_store;
pub mod history;
pub mod ocr_backends;
pub mod save;
pub mod vision_worker;

use std::sync::{Arc, OnceLock};
use msnip_core::PixelSampler;

type NativeCaptureHook = Box<dyn Fn() -> Option<CapturedFrame> + Send + Sync>;
static NATIVE_CAPTURE_HOOK: OnceLock<NativeCaptureHook> = OnceLock::new();

/// Registers a fast OS-native screen capture backend (e.g. KDE KWin ScreenShot2 D-Bus
/// on Linux Wayland) invoked before external CLI fallbacks.
pub fn register_native_capture_hook(
    hook: impl Fn() -> Option<CapturedFrame> + Send + Sync + 'static,
) {
    let _ = NATIVE_CAPTURE_HOOK.set(Box::new(hook));
}

pub use clipboard::{
    ClipboardFileBox, ClipboardPayload, build_smart_image_payload, register_native_clipboard_hook,
    write_image_smart, write_text_clipboard,
};
pub use config_store::{ConfigStore, default_config_path, load_config_from, save_config_to};
pub use history::{CaptureHistoryRing, ShelfStore, default_cache_dir};
pub use ocr_backends::{
    BackendError, BarcodeScanConfig, BarcodeScanOutput, BarcodeSymbology, DetectedBarcodeItem,
    LatexBackend, LatexBackendConfig, LatexEngineMode, LatexResult, MultiBarcodeEngine,
    OcrDependencyIssue, OcrEngineOutput, OcrInstallGuidance, OcrLineGroup, OcrPlatformInstallItem,
    OcrWordObservation, OpenAiVisionConfig, TesseractConfig, TesseractPipeEngine, TesseractStatus,
    detect_ocr_install_guidance, probe_ocr_dependency_guidance,
};
pub use save::{
    default_save_directory, ensure_linux_desktop_entry, local_timestamp_parts, quick_save_image,
    resolved_save_directory,
};
pub use vision_worker::{
    VISION_WORKER_IDLE_ENV, VisionWorkerHost, VisionWorkerHostConfig, execute_vision_request,
    resolve_worker_idle_timeout_ms, run_vision_worker_stdio, run_vision_worker_stdio_and_exit,
    top_left_to_vision_rect,
};

/// A frozen display capture in 8-bit RGBA (top-left origin).
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: usize,
    pub height: usize,
    pub scale_factor: f64,
    pub rgba: Arc<[u8]>,
    pub source_label: String,
}

impl CapturedFrame {
    pub fn to_sampler(&self) -> PixelSampler {
        PixelSampler::from_rgba(self.width, self.height, self.width * 4, Arc::clone(&self.rgba))
    }
}

/// Runtime desktop session probe (Wayland/X11, compositor, GPU, layer-shell).
#[derive(Debug, Clone)]
pub struct DesktopEnvironmentInfo {
    pub os: &'static str,
    pub session_type: String,
    pub desktop_name: String,
    pub wayland_display: Option<String>,
    pub supports_layer_shell: bool,
}

impl DesktopEnvironmentInfo {
    pub fn detect() -> Self {
        let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
        let desktop_name = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into());
        let wayland_display = std::env::var("WAYLAND_DISPLAY").ok();
        let supports_layer_shell = cfg!(target_os = "linux")
            && session_type.eq_ignore_ascii_case("wayland")
            && (desktop_name.to_uppercase().contains("KDE")
                || desktop_name.to_uppercase().contains("HYPRLAND")
                || desktop_name.to_uppercase().contains("SWAY")
                || desktop_name.to_uppercase().contains("COSMIC"));
        Self {
            os: std::env::consts::OS,
            session_type,
            desktop_name,
            wayland_display,
            supports_layer_shell,
        }
    }
}

/// Captures the current screen into an RGBA buffer.
///
/// Order of preference on Linux:
/// 1. Registered native hook (e.g. `org.kde.KWin.ScreenShot2` D-Bus pipe, ~25–40ms)
/// 2. `spectacle -b -n -m -o <tmp.ppm>` / PNG fallback
/// 3. `grim` on wlroots compositors
/// 4. Deterministic synthetic scene fallback
pub fn capture_primary_screen() -> CapturedFrame {
    if let Some(hook) = NATIVE_CAPTURE_HOOK.get()
        && let Some(frame) = hook()
    {
        return frame;
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(frame) = try_linux_cli_capture() {
            return frame;
        }
    }
    synthetic_demo_frame(1440, 900)
}

#[cfg(target_os = "linux")]
fn try_linux_cli_capture() -> Option<CapturedFrame> {
    use std::process::Command;
    let pid = std::process::id();
    let tmp_ppm = std::env::temp_dir().join(format!("msnip-cap-{pid}.ppm"));
    let tmp_png = std::env::temp_dir().join(format!("msnip-cap-{pid}.png"));
    let ppm_str = tmp_ppm.to_string_lossy().to_string();
    let png_str = tmp_png.to_string_lossy().to_string();

    // 1) Fast path on KDE Plasma Wayland: active monitor (`-m`) as uncompressed PPM (zero PNG encode/decode overhead)
    let _ = std::fs::remove_file(&tmp_ppm);
    if Command::new("spectacle")
        .args(["-b", "-n", "-m", "-o", &ppm_str])
        .output()
        .is_ok_and(|o| o.status.success() && tmp_ppm.exists())
    {
        let decoded = decode_ppm_rgba(&tmp_ppm, "spectacle");
        let _ = std::fs::remove_file(&tmp_ppm);
        if decoded.is_some() {
            return decoded;
        }
    }
    let _ = std::fs::remove_file(&tmp_ppm);

    // 2) Fallback PNG paths: KDE Spectacle (active monitor, then full), then grim (wlroots)
    let candidates: &[(&str, &[&str])] = &[
        ("spectacle", &["-b", "-n", "-m", "-o", &png_str]),
        ("spectacle", &["-b", "-n", "-f", "-o", &png_str]),
        ("grim", &[&png_str]),
    ];

    for (bin, args) in candidates {
        let _ = std::fs::remove_file(&tmp_png);
        let ok = Command::new(bin)
            .args(*args)
            .output()
            .is_ok_and(|o| o.status.success() && tmp_png.exists());
        if ok {
            let decoded = decode_png_rgba(&tmp_png, bin);
            let _ = std::fs::remove_file(&tmp_png);
            if decoded.is_some() {
                return decoded;
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_png);
    None
}

/// Fast zero-dependency binary PPM (`P6`) decoder (avoids PNG zlib overhead on live screen capture).
#[cfg(target_os = "linux")]
fn decode_ppm_rgba(path: &std::path::Path, source: &str) -> Option<CapturedFrame> {
    let data = std::fs::read(path).ok()?;
    let mut i = 0usize;
    let next_token = |i: &mut usize| -> Option<&[u8]> {
        while *i < data.len() {
            let b = data[*i];
            if b.is_ascii_whitespace() {
                *i += 1;
            } else if b == b'#' {
                while *i < data.len() && data[*i] != b'\n' {
                    *i += 1;
                }
            } else {
                break;
            }
        }
        let start = *i;
        while *i < data.len() && !data[*i].is_ascii_whitespace() && data[*i] != b'#' {
            *i += 1;
        }
        (*i > start).then(|| &data[start..*i])
    };

    if next_token(&mut i)? != b"P6" {
        return None;
    }
    let w: usize = std::str::from_utf8(next_token(&mut i)?).ok()?.parse().ok()?;
    let h: usize = std::str::from_utf8(next_token(&mut i)?).ok()?.parse().ok()?;
    let maxval: usize = std::str::from_utf8(next_token(&mut i)?).ok()?.parse().ok()?;
    if w == 0 || h == 0 || maxval != 255 || i >= data.len() {
        return None;
    }
    // Exactly one single whitespace byte separates maxval from raw RGB raster bytes.
    i += 1;
    let expected = w.checked_mul(h)?.checked_mul(3)?;
    let rgb = data.get(i..i + expected)?;
    let mut rgba = vec![255u8; w * h * 4];
    for (src, dst) in rgb.chunks_exact(3).zip(rgba.chunks_exact_mut(4)) {
        dst[0] = src[0];
        dst[1] = src[1];
        dst[2] = src[2];
    }
    Some(CapturedFrame {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba: Arc::from(rgba),
        source_label: format!("Live Desktop ({source})"),
    })
}

#[cfg(target_os = "linux")]
fn decode_png_rgba(path: &std::path::Path, source: &str) -> Option<CapturedFrame> {
    let file = std::fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let w = info.width as usize;
    let h = info.height as usize;

    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(w * h * 4);
            for c in bytes.chunks_exact(3) {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(w * h * 4);
            for c in bytes.chunks_exact(2) {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(w * h * 4);
            for &g in bytes {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };

    Some(CapturedFrame {
        width: w,
        height: h,
        scale_factor: 1.0,
        rgba: Arc::from(rgba),
        source_label: format!("Live Desktop ({source})"),
    })
}

/// Fast `opt-level = 2` swizzle from tightly packed RGBA to Cairo `ARgb32` (little-endian BGRA, alpha = 255).
pub fn swizzle_rgba_to_bgra_opaque(
    src: &[u8],
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let row_bytes = width * 4;
    for y in 0..height {
        let srow = &src[y * row_bytes..(y + 1) * row_bytes];
        let drow = &mut dst[y * dst_stride..y * dst_stride + row_bytes];
        for (s, d) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        }
    }
}

/// Fast `opt-level = 2` Qt `QImage::Format` row decoder into tightly packed 8-bit RGBA (alpha = 255).
pub fn decode_qimage_to_rgba(
    mut raw: Vec<u8>,
    width: usize,
    height: usize,
    stride: usize,
    qt_format: u32,
) -> Option<Vec<u8>> {
    let row_rgba = width.checked_mul(4)?;
    let total = row_rgba.checked_mul(height)?;

    match qt_format {
        // QImage::Format_RGBX8888 (16), Format_RGBA8888 (17), Format_RGBA8888_Premultiplied (18)
        16 | 17 | 18 => {
            if stride == row_rgba && raw.len() >= total {
                raw.truncate(total);
                if qt_format == 16 {
                    for px in raw.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
                return Some(raw);
            }
            let mut out = vec![255u8; total];
            for y in 0..height {
                let src = &raw[y * stride..y * stride + row_rgba];
                let dst = &mut out[y * row_rgba..(y + 1) * row_rgba];
                dst.copy_from_slice(src);
                if qt_format == 16 {
                    for px in dst.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
            }
            Some(out)
        }
        // QImage::Format_RGB32 (4), Format_ARGB32 (5), Format_ARGB32_Premultiplied (6)
        4 | 5 | 6 => {
            let mut out = vec![255u8; total];
            for y in 0..height {
                let src = &raw[y * stride..y * stride + row_rgba];
                let dst = &mut out[y * row_rgba..(y + 1) * row_rgba];
                for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
            Some(out)
        }
        // QImage::Format_RGB888 (13)
        13 => {
            let row_rgb = width.checked_mul(3)?;
            let mut out = vec![255u8; total];
            for y in 0..height {
                let src = &raw[y * stride..y * stride + row_rgb];
                let dst = &mut out[y * row_rgba..(y + 1) * row_rgba];
                for (s, d) in src.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                }
            }
            Some(out)
        }
        // QImage::Format_BGR888 (24)
        24 => {
            let row_rgb = width.checked_mul(3)?;
            let mut out = vec![255u8; total];
            for y in 0..height {
                let src = &raw[y * stride..y * stride + row_rgb];
                let dst = &mut out[y * row_rgba..(y + 1) * row_rgba];
                for (s, d) in src.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// Deterministic high-DPI mock desktop scene (cards, sidebar, buttons, code pane)
/// so visual detection, pixel caliper, 15×7 magnifier, and 120Hz `SnapSpring`
/// can be verified reproducibly even without a live capture portal.
pub fn synthetic_demo_frame(width: usize, height: usize) -> CapturedFrame {
    let mut px = vec![0u8; width * height * 4];
    let fill = |buf: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 4]| {
        for y in y0.min(height)..y1.min(height) {
            for x in x0.min(width)..x1.min(width) {
                let o = (y * width + x) * 4;
                buf[o..o + 4].copy_from_slice(&c);
            }
        }
    };
    let stroke = |buf: &mut [u8], x0: usize, y0: usize, x1: usize, y1: usize, c: [u8; 4]| {
        fill(buf, x0, y0, x1, y0 + 2, c);
        fill(buf, x0, y1.saturating_sub(2), x1, y1, c);
        fill(buf, x0, y0, x0 + 2, y1, c);
        fill(buf, x1.saturating_sub(2), y0, x1, y1, c);
    };

    // Wallpaper gradient-ish dark slate
    for y in 0..height {
        let r = (18 + (y * 16) / height.max(1)) as u8;
        let g = (22 + (y * 20) / height.max(1)) as u8;
        let b = (34 + (y * 28) / height.max(1)) as u8;
        for x in 0..width {
            let o = (y * width + x) * 4;
            px[o..o + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }

    // Mock IDE Window
    fill(&mut px, 120, 80, 1280, 820, [0x15, 0x18, 0x1E, 255]);
    stroke(&mut px, 120, 80, 1280, 820, [0x3B, 0x45, 0x59, 255]);
    // Sidebar
    fill(&mut px, 122, 82, 340, 818, [0x1B, 0x1F, 0x26, 255]);
    stroke(&mut px, 122, 82, 340, 818, [0x2C, 0x33, 0x42, 255]);
    // Cards inside main pane
    fill(&mut px, 380, 130, 800, 420, [0x22, 0x28, 0x34, 255]);
    stroke(&mut px, 380, 130, 800, 420, [0x4F, 0x90, 0xFF, 255]);
    // Inner CTA button
    fill(&mut px, 420, 320, 580, 372, [0x25, 0x6F, 0xEF, 255]);
    stroke(&mut px, 420, 320, 580, 372, [0x74, 0xAD, 0xFF, 255]);
    // Second card
    fill(&mut px, 840, 130, 1220, 420, [0x22, 0x28, 0x34, 255]);
    stroke(&mut px, 840, 130, 1220, 420, [0x34, 0xD3, 0x99, 255]);
    // Bottom terminal panel
    fill(&mut px, 380, 460, 1220, 770, [0x11, 0x13, 0x17, 255]);
    stroke(&mut px, 380, 460, 1220, 770, [0x38, 0x42, 0x52, 255]);

    CapturedFrame {
        width,
        height,
        scale_factor: 1.0,
        rgba: Arc::from(px),
        source_label: "Synthetic High-DPI Scene".into(),
    }
}
