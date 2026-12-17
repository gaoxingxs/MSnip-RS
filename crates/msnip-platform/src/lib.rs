//! Cross-platform OS capture, smart clipboard projection, atomic quick-save,
//! and desktop environment abstraction for MSnip-RS.

pub mod clipboard;
pub mod config_store;
pub mod history;
pub mod save;

use std::sync::Arc;
use msnip_core::PixelSampler;

pub use clipboard::{
    ClipboardFileBox, ClipboardPayload, build_smart_image_payload, register_native_clipboard_hook,
    write_image_smart, write_text_clipboard,
};
pub use config_store::{ConfigStore, default_config_path, load_config_from, save_config_to};
pub use history::{CaptureHistoryRing, ShelfStore, default_cache_dir};
pub use save::{
    default_save_directory, ensure_linux_desktop_entry, local_timestamp_parts, quick_save_image,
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
/// On KDE Plasma Wayland, invokes non-interactive `spectacle -b -n -f -o <tmp>`
/// when available (fast, zero dialog); on wlroots falls back to `grim`;
/// otherwise produces a high-contrast synthetic desktop scene for M0 testing.
pub fn capture_primary_screen() -> CapturedFrame {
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
    let tmp = std::env::temp_dir().join(format!("msnip-m0-cap-{}.png", std::process::id()));
    let tmp_str = tmp.to_string_lossy().to_string();

    // Try KDE Spectacle first (native zero-prompt on KDE Plasma Wayland), then grim (wlroots)
    let candidates: &[(&str, &[&str])] = &[
        ("spectacle", &["-b", "-n", "-f", "-o", &tmp_str]),
        ("grim", &[&tmp_str]),
    ];

    for (bin, args) in candidates {
        let ok = Command::new(bin)
            .args(*args)
            .output()
            .is_ok_and(|o| o.status.success() && tmp.exists());
        if ok {
            let decoded = decode_png_rgba(&tmp, bin);
            let _ = std::fs::remove_file(&tmp);
            if decoded.is_some() {
                return decoded;
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    None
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
