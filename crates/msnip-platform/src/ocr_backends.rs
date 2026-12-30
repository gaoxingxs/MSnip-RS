//! Offline zero-temp-file vision backends for M4:
//!
//! 1. [`TesseractPipeEngine`]: pipes uncompressed in-memory 24-bit BMP directly into
//!    `tesseract stdin stdout --psm 3 tsv` (zero disk writes), auto-detects installed
//!    languages (`tesseract --list-langs`), and parses word-level & line-level TSV boxes.
//! 2. [`MultiBarcodeEngine`]: pipes in-memory `P5` PGM directly into
//!    `zbarimg --xml --quiet --nodbus --polygon -` to decode ALL barcodes/QR codes with
//!    symbology, payload, polygon, and bounding boxes, plus a multi-pass overlapping tile
//!    scanner, deterministic deduplication, and a pure-Rust Code 39 fallback decoder.
//! 3. [`LatexBackend`]: offline spatial-formula layout heuristics (fractions, superscripts,
//!    subscripts, Greek/math Unicode -> LaTeX) plus configurable external CLI command and
//!    OpenAI-compatible multimodal HTTP endpoint (non-blocking, strict timeouts, zero disk).
//!
//! All child processes use RAII kill-on-drop guards, bounded stdout/stderr buffers, and
//! deadlock-free threaded pipe I/O.

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use msnip_core::{Point, Rect};

/// Maximum RGBA8 payload accepted by vision backends (64 MiB, matching `VisionWorkerProtocol`).
pub const MAX_IMAGE_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
/// Maximum width or height accepted by vision backends.
pub const MAX_IMAGE_DIMENSION: usize = 16_384;
/// Default cap on subprocess stdout (8 MiB) to bound memory against runaway output.
const DEFAULT_MAX_STDOUT_BYTES: usize = 8 * 1024 * 1024;
/// Default cap on subprocess stderr (64 KiB).
const DEFAULT_MAX_STDERR_BYTES: usize = 64 * 1024;

/// Errors returned by offline/external vision backends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    InvalidImage(String),
    CommandUnavailable { program: String, detail: String },
    Timeout { operation: String, timeout_ms: u64 },
    ProcessFailed { program: String, code: Option<i32>, stderr: String },
    HttpError { status: u16, detail: String },
    InvalidResponse(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidImage(m) => write!(f, "invalid image: {m}"),
            Self::CommandUnavailable { program, detail } => {
                write!(f, "backend command `{program}` unavailable: {detail}")
            }
            Self::Timeout {
                operation,
                timeout_ms,
            } => write!(f, "{operation} timed out after {timeout_ms}ms"),
            Self::ProcessFailed {
                program,
                code,
                stderr,
            } => write!(f, "`{program}` failed (code={code:?}): {stderr}"),
            Self::HttpError { status, detail } => write!(f, "HTTP {status}: {detail}"),
            Self::InvalidResponse(m) => write!(f, "invalid backend response: {m}"),
        }
    }
}

impl std::error::Error for BackendError {}

// ============================================================================
// Subprocess RAII Kill-on-Drop & Deadlock-Free Piped Runner
// ============================================================================

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.0.as_mut()
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct PipedOutput {
    status_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    elapsed_ms: u64,
}

fn read_bounded<R: Read>(mut reader: R, cap: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(cap.min(16 * 1024));
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = cap.saturating_sub(out.len());
                if remaining > 0 {
                    out.extend_from_slice(&chunk[..n.min(remaining)]);
                }
                // Keep draining if cap exceeded so child never blocks on SIGPIPE/full pipe
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

fn run_piped_command(
    program: &str,
    args: &[&str],
    stdin_payload: Option<Vec<u8>>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<PipedOutput, BackendError> {
    let start = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(if stdin_payload.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| BackendError::CommandUnavailable {
        program: program.to_string(),
        detail: e.to_string(),
    })?;

    let child_stdin = child.stdin.take();
    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();
    let mut guard = ChildGuard::new(child);

    let writer_handle = match (child_stdin, stdin_payload) {
        (Some(mut pipe_in), Some(bytes)) => Some(thread::spawn(move || {
            let _ = pipe_in.write_all(&bytes);
            let _ = pipe_in.flush();
            drop(pipe_in);
        })),
        _ => None,
    };

    let stdout_handle = child_stdout.map(|pipe_out| {
        thread::spawn(move || read_bounded(pipe_out, max_stdout))
    });
    let stderr_handle = child_stderr.map(|pipe_err| {
        thread::spawn(move || read_bounded(pipe_err, DEFAULT_MAX_STDERR_BYTES))
    });

    let deadline = start + timeout;
    let mut sleep_ms = 1u64;
    let status = loop {
        let Some(c) = guard.as_mut() else {
            return Err(BackendError::ProcessFailed {
                program: program.to_string(),
                code: None,
                stderr: "missing child handle".into(),
            });
        };
        match c.try_wait() {
            Ok(Some(st)) => {
                guard.disarm();
                break st;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    // Explicit kill + reap immediately via guard drop before joining pipes.
                    drop(guard);
                    if let Some(h) = writer_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(BackendError::Timeout {
                        operation: program.to_string(),
                        timeout_ms: timeout.as_millis() as u64,
                    });
                }
                thread::sleep(Duration::from_millis(sleep_ms));
                sleep_ms = (sleep_ms * 2).min(8);
            }
            Err(e) => {
                drop(guard);
                return Err(BackendError::ProcessFailed {
                    program: program.to_string(),
                    code: None,
                    stderr: e.to_string(),
                });
            }
        }
    };

    if let Some(h) = writer_handle {
        let _ = h.join();
    }
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(PipedOutput {
        status_code: status.code(),
        stdout,
        stderr,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ============================================================================
// Zero-Temp-File In-Memory Image Encoders (BMP24, PGM, Fast PNG, Crop)
// ============================================================================

fn validate_rgba(rgba: &[u8], width: usize, height: usize) -> Result<usize, BackendError> {
    if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(BackendError::InvalidImage(format!(
            "dimensions {width}x{height} out of range (1..={MAX_IMAGE_DIMENSION})"
        )));
    }
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| BackendError::InvalidImage("dimension overflow".into()))?;
    if expected > MAX_IMAGE_PAYLOAD_BYTES {
        return Err(BackendError::InvalidImage(format!(
            "payload {expected} bytes exceeds {MAX_IMAGE_PAYLOAD_BYTES} byte limit"
        )));
    }
    if rgba.len() < expected {
        return Err(BackendError::InvalidImage(format!(
            "buffer too small: got {}, expected {expected}",
            rgba.len()
        )));
    }
    Ok(expected)
}

#[inline]
fn flatten_rgb_on_white(px: &[u8]) -> (u8, u8, u8) {
    let a = px[3] as u32;
    if a == 255 {
        (px[0], px[1], px[2])
    } else {
        let inv = 255 - a;
        (
            ((px[0] as u32 * a + 255 * inv + 127) / 255) as u8,
            ((px[1] as u32 * a + 255 * inv + 127) / 255) as u8,
            ((px[2] as u32 * a + 255 * inv + 127) / 255) as u8,
        )
    }
}

/// Encodes straight-alpha RGBA8 directly into an uncompressed bottom-up 24-bit BMP in memory.
///
/// Zero disk writes and zero zlib compression overhead; preserves full RGB color channels
/// for color-aware OCR binarization in Tesseract/Leptonica.
pub fn encode_rgba_to_bmp24(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BackendError> {
    validate_rgba(rgba, width, height)?;
    let row_stride = (width * 3 + 3) & !3;
    let img_bytes = row_stride
        .checked_mul(height)
        .ok_or_else(|| BackendError::InvalidImage("BMP size overflow".into()))?;
    let file_size = 54 + img_bytes;
    let mut out = vec![0u8; file_size];

    // BITMAPFILEHEADER (14 bytes)
    out[0] = b'B';
    out[1] = b'M';
    out[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    out[10..14].copy_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    out[14..18].copy_from_slice(&40u32.to_le_bytes());
    out[18..22].copy_from_slice(&(width as i32).to_le_bytes());
    out[22..26].copy_from_slice(&(height as i32).to_le_bytes()); // bottom-up for universal compatibility
    out[26..28].copy_from_slice(&1u16.to_le_bytes()); // planes
    out[28..30].copy_from_slice(&24u16.to_le_bytes()); // bpp
    out[34..38].copy_from_slice(&(img_bytes as u32).to_le_bytes());
    // 144 DPI (~5669 px/m) default hint
    out[38..42].copy_from_slice(&5669i32.to_le_bytes());
    out[42..46].copy_from_slice(&5669i32.to_le_bytes());

    for y in 0..height {
        let src_row = (height - 1 - y) * width * 4;
        let dst_row = 54 + y * row_stride;
        for x in 0..width {
            let (r, g, b) = flatten_rgb_on_white(&rgba[src_row + x * 4..src_row + x * 4 + 4]);
            let d = dst_row + x * 3;
            out[d] = b;
            out[d + 1] = g;
            out[d + 2] = r;
        }
    }

    Ok(out)
}

/// Encodes straight-alpha RGBA8 directly into an uncompressed binary `P5` PGM (8-bit luma).
///
/// 1 byte/pixel and zero compression CPU — ideal for piping into `zbarimg`.
pub fn encode_rgba_to_pgm(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BackendError> {
    validate_rgba(rgba, width, height)?;
    let header = format!("P5\n{width} {height}\n255\n");
    let mut out = Vec::with_capacity(header.len() + width * height);
    out.extend_from_slice(header.as_bytes());
    for px in rgba[..width * height * 4].as_chunks::<4>().0 {
        let (r, g, b) = flatten_rgb_on_white(px);
        let luma = ((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8) as u8;
        out.push(luma);
    }
    Ok(out)
}

/// Encodes straight-alpha RGBA8 into a fast-compressed PNG in memory (for external CLI / HTTP).
pub fn encode_rgba_to_png_fast(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, BackendError> {
    let expected = validate_rgba(rgba, width, height)?;
    let mut out = Vec::with_capacity(expected / 3);
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::FilterType::NoFilter);
        let mut writer = encoder
            .write_header()
            .map_err(|e| BackendError::InvalidImage(format!("PNG header error: {e}")))?;
        writer
            .write_image_data(&rgba[..expected])
            .map_err(|e| BackendError::InvalidImage(format!("PNG encode error: {e}")))?;
    }
    Ok(out)
}

/// Fast row-wise RGBA8 sub-rectangle crop.
pub fn crop_rgba(
    rgba: &[u8],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    cw: usize,
    ch: usize,
) -> Vec<u8> {
    if cw == 0 || ch == 0 || x >= width || y >= height {
        return Vec::new();
    }
    let eff_w = cw.min(width - x);
    let eff_h = ch.min(height - y);
    let mut out = vec![0u8; eff_w * eff_h * 4];
    for row in 0..eff_h {
        let s = ((y + row) * width + x) * 4;
        let d = row * eff_w * 4;
        out[d..d + eff_w * 4].copy_from_slice(&rgba[s..s + eff_w * 4]);
    }
    out
}

// ============================================================================
// 1. TesseractPipeEngine (Zero-Temp-File Offline OCR)
// ============================================================================

/// Word-level observation parsed from `tesseract ... tsv`.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWordObservation {
    pub text: String,
    /// Tesseract confidence in `0.0..=100.0`.
    pub confidence: f32,
    /// Normalized `[0..1]` bounding box in top-left origin.
    pub rect: Rect,
    pub block_num: u32,
    pub par_num: u32,
    pub line_num: u32,
    pub word_num: u32,
}

/// Line-level grouping of [`OcrWordObservation`] sharing `(block_num, par_num, line_num)`.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLineGroup {
    pub text: String,
    pub rect: Rect,
    pub avg_confidence: f32,
    pub block_num: u32,
    pub par_num: u32,
    pub line_num: u32,
    pub words: Vec<OcrWordObservation>,
}

/// Complete output of a single [`TesseractPipeEngine`] recognition pass.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrEngineOutput {
    pub words: Vec<OcrWordObservation>,
    pub lines: Vec<OcrLineGroup>,
    pub language_spec: String,
    pub elapsed_ms: u64,
}

impl OcrEngineOutput {
    /// Returns all recognized lines joined by `\n`.
    pub fn plain_text(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Configuration for [`TesseractPipeEngine`].
#[derive(Debug, Clone)]
pub struct TesseractConfig {
    /// Executable name or path (default `"tesseract"`).
    pub binary: String,
    /// Preferred Tesseract language codes in priority order (e.g. `["chi_sim", "eng"]`).
    pub preferred_languages: Vec<String>,
    /// Page segmentation mode (`--psm`, default `3`).
    pub psm: u8,
    /// Optional explicit DPI hint (`--dpi`).
    pub dpi: Option<u32>,
    /// Per-request subprocess timeout (default 15s).
    pub timeout: Duration,
    /// Minimum word confidence (`0.0..=100.0`, default `0.0`).
    pub min_confidence: f32,
    /// Preserve exact interword spacing for code screenshots.
    pub exact_code_mode: bool,
}

impl Default for TesseractConfig {
    fn default() -> Self {
        Self {
            binary: "tesseract".to_string(),
            preferred_languages: vec!["chi_sim".to_string(), "eng".to_string()],
            psm: 3,
            dpi: None,
            timeout: Duration::from_secs(15),
            min_confidence: 0.0,
            exact_code_mode: false,
        }
    }
}

/// Missing OCR dependency category used to render actionable install guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrDependencyIssue {
    MissingEngine,
    MissingChinesePack,
}

/// One platform or Linux distro installation command entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrPlatformInstallItem {
    pub platform: &'static str,
    pub command: &'static str,
}

/// Cross-platform & Linux-distro-aware installation guidance for Tesseract OCR and Chinese packs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrInstallGuidance {
    pub issue: OcrDependencyIssue,
    pub headline: String,
    pub detected_platform: String,
    pub primary_command: String,
    pub all_platforms: Vec<OcrPlatformInstallItem>,
}

pub(crate) fn detect_linux_distro_family_from_os_release(content: &str) -> (&'static str, &'static str) {
    let mut id = String::new();
    let mut id_like = String::new();
    let mut pretty = String::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("ID=") {
            id = v.trim_matches('"').trim_matches('\'').to_ascii_lowercase();
        } else if let Some(v) = trimmed.strip_prefix("ID_LIKE=") {
            id_like = v.trim_matches('"').trim_matches('\'').to_ascii_lowercase();
        } else if let Some(v) = trimmed.strip_prefix("PRETTY_NAME=") {
            pretty = v.trim_matches('"').trim_matches('\'').to_owned();
        }
    }
    let hay = format!("{id} {id_like} {}", pretty.to_ascii_lowercase());
    if hay.contains("arch")
        || hay.contains("cachyos")
        || hay.contains("manjaro")
        || hay.contains("endeavouros")
        || hay.contains("garuda")
    {
        ("arch", "Arch / CachyOS / Manjaro")
    } else if hay.contains("ubuntu")
        || hay.contains("debian")
        || hay.contains("mint")
        || hay.contains("pop")
        || hay.contains("deepin")
        || hay.contains("kali")
    {
        ("debian", "Ubuntu / Debian / Mint")
    } else if hay.contains("fedora")
        || hay.contains("rhel")
        || hay.contains("centos")
        || hay.contains("rocky")
        || hay.contains("alma")
    {
        ("fedora", "Fedora / RHEL")
    } else if hay.contains("suse") || hay.contains("opensuse") {
        ("suse", "openSUSE")
    } else if hay.contains("alpine") {
        ("alpine", "Alpine Linux")
    } else if hay.contains("nixos") || hay.contains("nix") {
        ("nixos", "NixOS")
    } else {
        ("linux", "Linux")
    }
}

/// Returns true when an executable file named `name` exists on `PATH`.
pub fn binary_in_path(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o111 != 0 {
                    return true;
                }
            }
            #[cfg(not(unix))]
            {
                return true;
            }
        }
    }
    false
}

/// Launches a distro package install command with GUI privilege escalation
/// (`pkexec`) or inside a terminal emulator so the user can confirm and enter
/// credentials. Only whitelisted package-manager invocations are executed.
const INSTALL_MANUAL_FALLBACK_MSG: &str =
    "该命令需手动执行：请点击「复制」按钮后在你的终端中运行";

/// Validates a package-manager command for one-click execution. Allows a chain
/// of `sudo <pm> <subcommand> ...` segments joined by `&&`, rejecting shell
/// metacharacters/redirections/command substitution and unexpected binaries.
/// Returns the command normalized for running as root (without `sudo`).
fn normalize_package_install_command(command: &str) -> Result<String, String> {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.contains(['\n', '\r', '`', '$', '>', '<', '|', ';', '\\', '"', '\'', '(', ')'])
    {
        return Err(INSTALL_MANUAL_FALLBACK_MSG.to_owned());
    }

    let mut normalized_segments = Vec::new();
    for part in trimmed.split("&&") {
        let seg = part.trim();
        let seg = seg.strip_prefix("sudo ").map(str::trim_start).unwrap_or(seg);
        if seg.contains('&') {
            return Err(INSTALL_MANUAL_FALLBACK_MSG.to_owned());
        }
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let valid_shape = match tokens.as_slice() {
            [pm, sub, rest @ ..] => {
                let sub_ok = match *pm {
                    "pacman" => *sub == "-S",
                    "apt" => matches!(*sub, "update" | "install"),
                    "dnf" | "zypper" => *sub == "install",
                    "apk" => *sub == "add",
                    _ => false,
                };
                let has_targets = (*sub == "update" && rest.is_empty())
                    || (*sub != "update" && !rest.is_empty());
                sub_ok && has_targets
            }
            _ => false,
        };
        if !valid_shape {
            return Err(INSTALL_MANUAL_FALLBACK_MSG.to_owned());
        }
        if !tokens.iter().all(|tok| {
            tok.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '=' | '-' | '/' | ':')
            })
        }) {
            return Err(INSTALL_MANUAL_FALLBACK_MSG.to_owned());
        }
        normalized_segments.push(tokens.join(" "));
    }
    Ok(normalized_segments.join(" && "))
}

pub fn install_packages_one_click(command: &str) -> Result<String, String> {
    // Blocks until a pkexec-driven install finishes (callers must run it off the
    // UI thread). Returns an explicit error on non-zero exit / cancelled auth.
    let root_cmd = normalize_package_install_command(command)?;

    #[cfg(target_os = "linux")]
    {
        use std::process::{Command, Stdio};
        if binary_in_path("pkexec") {
            let output = Command::new("pkexec")
                .args(["sh", "-c", &root_cmd])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .map_err(|e| format!("启动 pkexec 失败：{e}"))?;
            if output.status.success() {
                return Ok("安装完成，正在重新检测依赖…".into());
            }
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let code = output
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "信号终止".to_owned());
            if detail.is_empty() {
                return Err(format!(
                    "安装未完成或授权已取消（退出码 {code}），可重试或点击「复制」在终端手动安装"
                ));
            }
            let tail: Vec<&str> = detail.lines().rev().take(4).collect();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            return Err(format!("安装失败（退出码 {code}）：{tail}"));
        }

        // Fallback: run in a visible terminal keeping `sudo` so it can prompt for
        // a password. `original` already passed metacharacter validation above.
        let original = command.trim();
        let script = format!(
            "{original}; echo; echo '──── 安装命令已结束，按回车关闭窗口 ────'; read _"
        );
        let terminals: &[(&str, &[&str])] = &[
            ("konsole", &["-e"]),
            ("gnome-terminal", &["--"]),
            ("xfce4-terminal", &["-e"]),
            ("alacritty", &["-e"]),
            ("x-terminal-emulator", &["-e"]),
        ];
        for (term, flag) in terminals {
            if binary_in_path(term) {
                let mut c = Command::new(term);
                c.args(*flag);
                if *term == "gnome-terminal" {
                    c.arg("bash").args(["-lc", &script]);
                } else {
                    c.args(["bash", "-lc"]).arg(&script);
                }
                c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                if c.spawn().is_ok() {
                    return Ok("已打开终端窗口执行安装命令，请在终端完成授权；装好后点「重新检测」".into());
                }
            }
        }
        Err("未找到 pkexec 或可用的终端模拟器，请点击「复制命令」后手动安装".to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("一键安装仅支持 Linux，请点击复制后手动运行命令".to_owned())
    }
}

#[cfg(test)]
mod install_command_validation_tests {
    use super::normalize_package_install_command;

    #[test]
    fn validates_internal_guidance_and_blocks_shell_injection() {
        let valid = [
            "sudo pacman -S tesseract tesseract-data-chi_sim",
            "sudo apt update && sudo apt install -y tesseract-ocr tesseract-ocr-chi-sim",
            "sudo dnf install -y tesseract",
            "sudo zypper install -y tesseract-ocr",
            "sudo apk add tesseract-ocr",
        ];
        for cmd in valid {
            assert!(normalize_package_install_command(cmd).is_ok(), "should allow {cmd}");
        }
        assert_eq!(
            normalize_package_install_command(
                "sudo apt update && sudo apt install -y tesseract-ocr"
            )
            .unwrap(),
            "apt update && apt install -y tesseract-ocr"
        );

        let invalid = [
            "apt update; touch /tmp/pwn",
            "apt update && echo bad",
            "apt install tesseract | sh",
            "apt install $(id)",
            "apt install foo & bar",
            "apt install foo > /tmp/out",
            "sudo rm -rf /",
            "nix-shell -p tesseract",
        ];
        for cmd in invalid {
            assert!(normalize_package_install_command(cmd).is_err(), "should reject {cmd}");
        }
    }
}

/// Builds platform- and distro-specific installation instructions for missing OCR packages.
pub fn detect_ocr_install_guidance(issue: OcrDependencyIssue) -> OcrInstallGuidance {
    let all_platforms = match issue {
        OcrDependencyIssue::MissingEngine => vec![
            OcrPlatformInstallItem {
                platform: "Arch / CachyOS / Manjaro",
                command: "sudo pacman -S tesseract tesseract-data-chi_sim tesseract-data-eng zbar",
            },
            OcrPlatformInstallItem {
                platform: "Ubuntu / Debian / Mint",
                command: "sudo apt update && sudo apt install -y tesseract-ocr tesseract-ocr-chi-sim tesseract-ocr-eng zbar-tools",
            },
            OcrPlatformInstallItem {
                platform: "Fedora / RHEL",
                command: "sudo dnf install -y tesseract tesseract-langpack-chi_sim tesseract-langpack-eng zbar",
            },
            OcrPlatformInstallItem {
                platform: "openSUSE",
                command: "sudo zypper install -y tesseract-ocr tesseract-ocr-traineddata-chinese_simplified tesseract-ocr-traineddata-english",
            },
            OcrPlatformInstallItem {
                platform: "Alpine Linux",
                command: "sudo apk add tesseract-ocr tesseract-ocr-data-chi_sim tesseract-ocr-data-eng",
            },
            OcrPlatformInstallItem {
                platform: "NixOS",
                command: "nix-shell -p 'tesseract.override { enableLanguages = [ \"chi_sim\" \"eng\" ]; }'",
            },
            OcrPlatformInstallItem {
                platform: "macOS (Homebrew)",
                command: "brew install tesseract tesseract-lang",
            },
            OcrPlatformInstallItem {
                platform: "Windows (winget)",
                command: "winget install UB-Mannheim.TesseractOCR",
            },
        ],
        OcrDependencyIssue::MissingChinesePack => vec![
            OcrPlatformInstallItem {
                platform: "Arch / CachyOS / Manjaro",
                command: "sudo pacman -S tesseract-data-chi_sim",
            },
            OcrPlatformInstallItem {
                platform: "Ubuntu / Debian / Mint",
                command: "sudo apt update && sudo apt install -y tesseract-ocr-chi-sim",
            },
            OcrPlatformInstallItem {
                platform: "Fedora / RHEL",
                command: "sudo dnf install -y tesseract-langpack-chi_sim",
            },
            OcrPlatformInstallItem {
                platform: "openSUSE",
                command: "sudo zypper install -y tesseract-ocr-traineddata-chinese_simplified",
            },
            OcrPlatformInstallItem {
                platform: "Alpine Linux",
                command: "sudo apk add tesseract-ocr-data-chi_sim",
            },
            OcrPlatformInstallItem {
                platform: "NixOS",
                command: "tesseract.override { enableLanguages = [ \"chi_sim\" \"eng\" ]; }",
            },
            OcrPlatformInstallItem {
                platform: "macOS (Homebrew)",
                command: "brew install tesseract-lang",
            },
            OcrPlatformInstallItem {
                platform: "Windows",
                command: "下载 chi_sim.traineddata 放到 Tesseract\\tessdata 或 %USERPROFILE%\\.local\\share\\msnip\\tessdata",
            },
        ],
    };

    let (detected_platform, primary_command) = {
        #[cfg(target_os = "linux")]
        {
            let os_rel = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            let (family, label) = detect_linux_distro_family_from_os_release(&os_rel);
            let idx = match family {
                "arch" => 0,
                "debian" => 1,
                "fedora" => 2,
                "suse" => 3,
                "alpine" => 4,
                "nixos" => 5,
                _ => 0,
            };
            (label.to_owned(), all_platforms[idx].command.to_owned())
        }
        #[cfg(target_os = "macos")]
        {
            (
                "macOS".to_owned(),
                all_platforms[6].command.to_owned(),
            )
        }
        #[cfg(target_os = "windows")]
        {
            (
                "Windows".to_owned(),
                all_platforms[7].command.to_owned(),
            )
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            (
                std::env::consts::OS.to_owned(),
                all_platforms[0].command.to_owned(),
            )
        }
    };

    let headline = match issue {
        OcrDependencyIssue::MissingEngine => {
            "未检测到本地 OCR 引擎 (Tesseract)，安装后即可离线识别中英文".to_owned()
        }
        OcrDependencyIssue::MissingChinesePack => {
            "缺少中文 OCR 语言包 (chi_sim)，当前仅支持英文识别".to_owned()
        }
    };

    OcrInstallGuidance {
        issue,
        headline,
        detected_platform,
        primary_command,
        all_platforms,
    }
}

/// Probes Tesseract OCR availability and returns optional install guidance when
/// the engine or Chinese language pack (`chi_sim` / `chi_tra`) is missing.
pub fn probe_ocr_dependency_guidance() -> (Option<TesseractStatus>, Option<OcrInstallGuidance>) {
    match TesseractPipeEngine::default().probe_status() {
        Ok(status) => {
            if status.has_chinese {
                (Some(status), None)
            } else {
                (
                    Some(status),
                    Some(detect_ocr_install_guidance(
                        OcrDependencyIssue::MissingChinesePack,
                    )),
                )
            }
        }
        Err(_) => (
            None,
            Some(detect_ocr_install_guidance(
                OcrDependencyIssue::MissingEngine,
            )),
        ),
    }
}

/// Runtime availability and active language summary for [`TesseractPipeEngine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TesseractStatus {
    pub installed_languages: Vec<String>,
    pub language_spec: String,
    pub has_chinese: bool,
    pub tessdata_dir: Option<String>,
}

fn find_user_chinese_tessdata_dir() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        candidates.push(std::path::PathBuf::from(&xdg).join("msnip/tessdata"));
        candidates.push(std::path::PathBuf::from(xdg).join("tessdata"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        candidates.push(std::path::PathBuf::from(&home).join(".local/share/msnip/tessdata"));
        candidates.push(std::path::PathBuf::from(home).join(".local/share/tessdata"));
    }
    for dir in candidates {
        if dir.join("chi_sim.traineddata").is_file() || dir.join("chi_tra.traineddata").is_file() {
            return Some(dir.to_string_lossy().into_owned());
        }
    }
    None
}

/// Zero-temp-file offline OCR backend piping uncompressed in-memory BMP directly into
/// `tesseract stdin stdout --psm <N> -l <langs> tsv`.
pub struct TesseractPipeEngine {
    config: TesseractConfig,
    cached_langs: Mutex<Option<Vec<String>>>,
    cached_tessdata_dir: Mutex<Option<Option<String>>>,
}

impl Default for TesseractPipeEngine {
    fn default() -> Self {
        Self::new(TesseractConfig::default())
    }
}

impl TesseractPipeEngine {
    pub fn new(config: TesseractConfig) -> Self {
        Self {
            config,
            cached_langs: Mutex::new(None),
            cached_tessdata_dir: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &TesseractConfig {
        &self.config
    }

    fn active_tessdata_dir(&self) -> Option<String> {
        if let Ok(guard) = self.cached_tessdata_dir.lock()
            && let Some(dir) = guard.as_ref()
        {
            return dir.clone();
        }
        None
    }

    fn query_list_langs(&self, tessdata_dir: Option<&str>) -> Result<Vec<String>, BackendError> {
        let mut args: Vec<&str> = Vec::new();
        if let Some(dir) = tessdata_dir {
            args.push("--tessdata-dir");
            args.push(dir);
        }
        args.push("--list-langs");

        let out = run_piped_command(
            &self.config.binary,
            &args,
            None,
            Duration::from_secs(3),
            64 * 1024,
        )?;
        if out.status_code != Some(0) {
            return Err(BackendError::ProcessFailed {
                program: self.config.binary.clone(),
                code: out.status_code,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }
        // Some tesseract builds write `--list-langs` to stdout, older ones to stderr.
        let combined = if !out.stdout.is_empty() {
            String::from_utf8_lossy(&out.stdout).into_owned()
        } else {
            String::from_utf8_lossy(&out.stderr).into_owned()
        };
        Ok(parse_list_langs(&combined))
    }

    /// Queries `tesseract --list-langs` (cached after first successful query), and falls back
    /// to user-local `~/.local/share/msnip/tessdata` if system tessdata lacks Chinese packs.
    pub fn installed_languages(&self) -> Result<Vec<String>, BackendError> {
        if let Ok(guard) = self.cached_langs.lock()
            && let Some(langs) = guard.as_ref()
        {
            return Ok(langs.clone());
        }

        let mut langs = self.query_list_langs(None)?;
        let mut chosen_dir: Option<String> = None;
        let has_system_chinese = langs.iter().any(|l| l == "chi_sim" || l == "chi_tra");
        if !has_system_chinese
            && let Some(user_dir) = find_user_chinese_tessdata_dir()
            && let Ok(user_langs) = self.query_list_langs(Some(&user_dir))
            && !user_langs.is_empty()
        {
            langs = user_langs;
            chosen_dir = Some(user_dir);
        }

        if let Ok(mut guard) = self.cached_tessdata_dir.lock() {
            *guard = Some(chosen_dir);
        }
        if let Ok(mut guard) = self.cached_langs.lock() {
            *guard = Some(langs.clone());
        }
        Ok(langs)
    }

    /// Probes Tesseract availability, active language spec, and Chinese language support.
    pub fn probe_status(&self) -> Result<TesseractStatus, BackendError> {
        let installed_languages = self.installed_languages()?;
        let language_spec =
            Self::resolve_language_spec_from(&self.config.preferred_languages, &installed_languages);
        let has_chinese = installed_languages
            .iter()
            .any(|l| l == "chi_sim" || l == "chi_tra");
        Ok(TesseractStatus {
            installed_languages,
            language_spec,
            has_chinese,
            tessdata_dir: self.active_tessdata_dir(),
        })
    }

    /// Returns `true` if the configured `tesseract` executable responds to `--list-langs`.
    pub fn is_available(&self) -> bool {
        self.installed_languages().is_ok()
    }

    /// Resolves the active `-l` language argument from preferred vs installed languages,
    /// automatically falling back to `"eng"` when e.g. `"chi_sim"` is not installed.
    pub fn resolve_language_spec(&self) -> String {
        match self.installed_languages() {
            Ok(installed) => {
                Self::resolve_language_spec_from(&self.config.preferred_languages, &installed)
            }
            Err(_) => "eng".to_string(),
        }
    }

    /// Pure language selection logic (deterministic and unit-testable).
    pub fn resolve_language_spec_from(preferred: &[String], installed: &[String]) -> String {
        let mut chosen: Vec<&str> = Vec::new();
        for pref in preferred {
            let p = pref.trim();
            if !p.is_empty()
                && installed.iter().any(|inst| inst == p)
                && !chosen.contains(&p)
            {
                chosen.push(p);
            }
        }
        if !chosen.is_empty() {
            return chosen.join("+");
        }
        if installed.iter().any(|l| l == "eng") {
            return "eng".to_string();
        }
        if let Some(first) = installed.iter().find(|l| l.as_str() != "osd") {
            return first.clone();
        }
        "eng".to_string()
    }

    /// Runs OCR on an RGBA8 pixel buffer via `tesseract stdin stdout --psm <psm> tsv`.
    pub fn recognize_rgba(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> Result<OcrEngineOutput, BackendError> {
        self.recognize_rgba_with_psm(rgba, width, height, self.config.psm)
    }

    /// Runs OCR with automatic PSM fallback (`psm` -> `6` uniform block -> `7` single line
    /// for short/wide crops) so cropped UI labels, headings, and Chinese snippets rarely drop.
    pub fn recognize_rgba_with_fallback(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> Result<OcrEngineOutput, BackendError> {
        let first = self.recognize_rgba_with_psm(rgba, width, height, self.config.psm)?;
        if !first.lines.is_empty() {
            return Ok(first);
        }
        if self.config.psm != 6 {
            let block = self.recognize_rgba_with_psm(rgba, width, height, 6)?;
            if !block.lines.is_empty() {
                return Ok(block);
            }
        }
        let looks_single_line = height < 180 || width >= height.saturating_mul(2);
        if looks_single_line && self.config.psm != 7 {
            let line = self.recognize_rgba_with_psm(rgba, width, height, 7)?;
            if !line.lines.is_empty() {
                return Ok(line);
            }
        }
        Ok(first)
    }

    /// Runs OCR on an RGBA8 pixel buffer with an explicit `--psm` override.
    pub fn recognize_rgba_with_psm(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
        psm: u8,
    ) -> Result<OcrEngineOutput, BackendError> {
        let bmp = encode_rgba_to_bmp24(rgba, width, height)?;
        let lang_spec = self.resolve_language_spec();
        let tessdata_dir = self.active_tessdata_dir();
        let psm_str = psm.to_string();
        let dpi_str = self.config.dpi.map(|d| d.to_string());

        let mut args: Vec<&str> = vec!["stdin", "stdout", "--psm", &psm_str, "-l", &lang_spec];
        if let Some(ref dir) = tessdata_dir {
            args.push("--tessdata-dir");
            args.push(dir);
        }
        if let Some(ref dpi) = dpi_str {
            args.push("--dpi");
            args.push(dpi);
        }
        if self.config.exact_code_mode {
            args.push("-c");
            args.push("preserve_interword_spaces=1");
        }
        args.push("tsv");

        let out = run_piped_command(
            &self.config.binary,
            &args,
            Some(bmp),
            self.config.timeout,
            DEFAULT_MAX_STDOUT_BYTES,
        )?;
        if out.status_code != Some(0) {
            return Err(BackendError::ProcessFailed {
                program: self.config.binary.clone(),
                code: out.status_code,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let tsv = String::from_utf8_lossy(&out.stdout);
        let words = parse_tesseract_tsv(&tsv, width, height, self.config.min_confidence);
        let lines = group_words_into_lines(&words);

        Ok(OcrEngineOutput {
            words,
            lines,
            language_spec: lang_spec,
            elapsed_ms: out.elapsed_ms,
        })
    }
}

fn parse_list_langs(output: &str) -> Vec<String> {
    let mut langs = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("List of available languages")
            || trimmed.contains('/')
            || trimmed.contains(' ')
        {
            continue;
        }
        if !langs.iter().any(|l| l == trimmed) {
            langs.push(trimmed.to_string());
        }
    }
    langs
}

/// Parses Tesseract TSV (`level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext`)
/// into word-level normalized observations (`0.0..=1.0`, top-left origin).
pub fn parse_tesseract_tsv(
    tsv: &str,
    image_width: usize,
    image_height: usize,
    min_confidence: f32,
) -> Vec<OcrWordObservation> {
    if image_width == 0 || image_height == 0 {
        return Vec::new();
    }
    let iw = image_width as f64;
    let ih = image_height as f64;
    let mut words = Vec::new();

    for (idx, line) in tsv.lines().enumerate() {
        if idx == 0 && line.starts_with("level\t") {
            continue;
        }
        let mut cols = line.splitn(12, '\t');
        let Some(level_s) = cols.next() else { continue };
        let Some(_page_s) = cols.next() else { continue };
        let Some(block_s) = cols.next() else { continue };
        let Some(par_s) = cols.next() else { continue };
        let Some(line_s) = cols.next() else { continue };
        let Some(word_s) = cols.next() else { continue };
        let Some(left_s) = cols.next() else { continue };
        let Some(top_s) = cols.next() else { continue };
        let Some(width_s) = cols.next() else { continue };
        let Some(height_s) = cols.next() else { continue };
        let Some(conf_s) = cols.next() else { continue };
        let Some(text_s) = cols.next() else { continue };

        if level_s.trim() != "5" {
            continue;
        }
        let text = text_s.trim();
        if text.is_empty() {
            continue;
        }
        let conf: f32 = match conf_s.trim().parse() {
            Ok(v) if v >= 0.0 => v,
            _ => continue,
        };
        if conf < min_confidence {
            continue;
        }

        let (Ok(block_num), Ok(par_num), Ok(line_num), Ok(word_num)) = (
            block_s.trim().parse::<u32>(),
            par_s.trim().parse::<u32>(),
            line_s.trim().parse::<u32>(),
            word_s.trim().parse::<u32>(),
        ) else {
            continue;
        };
        let (Ok(left), Ok(top), Ok(w), Ok(h)) = (
            left_s.trim().parse::<f64>(),
            top_s.trim().parse::<f64>(),
            width_s.trim().parse::<f64>(),
            height_s.trim().parse::<f64>(),
        ) else {
            continue;
        };
        if w <= 0.0 || h <= 0.0 {
            continue;
        }

        let nx = (left / iw).clamp(0.0, 1.0);
        let ny = (top / ih).clamp(0.0, 1.0);
        let nw = (w / iw).clamp(0.0, 1.0 - nx);
        let nh = (h / ih).clamp(0.0, 1.0 - ny);
        if nw <= 0.0 || nh <= 0.0 {
            continue;
        }

        words.push(OcrWordObservation {
            text: text.to_string(),
            confidence: conf,
            rect: Rect::new(nx, ny, nw, nh),
            block_num,
            par_num,
            line_num,
            word_num,
        });
    }

    words
}

/// Groups word observations sharing `(block_num, par_num, line_num)` into ordered lines.
pub fn group_words_into_lines(words: &[OcrWordObservation]) -> Vec<OcrLineGroup> {
    let mut keys: Vec<(u32, u32, u32)> = Vec::new();
    let mut buckets: Vec<Vec<OcrWordObservation>> = Vec::new();

    for w in words {
        let key = (w.block_num, w.par_num, w.line_num);
        if let Some(pos) = keys.iter().position(|k| *k == key) {
            buckets[pos].push(w.clone());
        } else {
            keys.push(key);
            buckets.push(vec![w.clone()]);
        }
    }

    let mut lines: Vec<OcrLineGroup> = keys
        .into_iter()
        .zip(buckets)
        .map(|((block_num, par_num, line_num), mut group)| {
            group.sort_by(|a, b| {
                a.rect
                    .x
                    .total_cmp(&b.rect.x)
                    .then_with(|| a.word_num.cmp(&b.word_num))
            });
            let mut text = String::new();
            let mut min_x = 1.0f64;
            let mut min_y = 1.0f64;
            let mut max_x = 0.0f64;
            let mut max_y = 0.0f64;
            let mut conf_sum = 0.0f32;

            for w in &group {
                if !text.is_empty() {
                    let prev_cjk = text.chars().last().is_some_and(is_cjk_char);
                    let next_cjk = w.text.chars().next().is_some_and(is_cjk_char);
                    if !(prev_cjk && next_cjk) {
                        text.push(' ');
                    }
                }
                text.push_str(&w.text);
                min_x = min_x.min(w.rect.min_x());
                min_y = min_y.min(w.rect.min_y());
                max_x = max_x.max(w.rect.max_x());
                max_y = max_y.max(w.rect.max_y());
                conf_sum += w.confidence;
            }
            let avg_confidence = if group.is_empty() {
                0.0
            } else {
                conf_sum / group.len() as f32
            };
            OcrLineGroup {
                text,
                rect: Rect::new(min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0)),
                avg_confidence,
                block_num,
                par_num,
                line_num,
                words: group,
            }
        })
        .collect();

    lines.sort_by(|a, b| {
        a.rect
            .y
            .total_cmp(&b.rect.y)
            .then_with(|| a.rect.x.total_cmp(&b.rect.x))
    });
    lines
}

#[inline]
fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x30FF | 0xAC00..=0xD7AF
    )
}

// ============================================================================
// 2. MultiBarcodeEngine (ZBar Stdin Pipe + Tiled Multi-Pass + Pure-Rust Fallback)
// ============================================================================

/// Recognized barcode / 2D code symbology.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BarcodeSymbology {
    QrCode,
    Ean13,
    Ean8,
    Code128,
    Code39,
    Code93,
    UpcA,
    UpcE,
    I25,
    Codabar,
    Pdf417,
    DataMatrix,
    Aztec,
    Other(String),
}

impl BarcodeSymbology {
    pub fn from_zbar_type(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "QR-CODE" | "QRCODE" | "QR" => Self::QrCode,
            "EAN-13" | "EAN13" => Self::Ean13,
            "EAN-8" | "EAN8" => Self::Ean8,
            "CODE-128" | "CODE128" => Self::Code128,
            "CODE-39" | "CODE39" => Self::Code39,
            "CODE-93" | "CODE93" => Self::Code93,
            "UPC-A" | "UPCA" => Self::UpcA,
            "UPC-E" | "UPCE" => Self::UpcE,
            "I2/5" | "I25" => Self::I25,
            "CODABAR" => Self::Codabar,
            "PDF417" | "PDF-417" => Self::Pdf417,
            "DATAMATRIX" | "DATA-MATRIX" => Self::DataMatrix,
            "AZTEC" => Self::Aztec,
            other => Self::Other(other.to_string()),
        }
    }

    #[inline]
    pub fn is_qr_code(&self) -> bool {
        matches!(self, Self::QrCode)
    }
}

/// A single decoded barcode / QR item with normalized geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedBarcodeItem {
    pub symbology: BarcodeSymbology,
    pub payload: String,
    /// Normalized `[0..1]` bounding box in top-left origin.
    pub rect: Rect,
    /// Normalized `[0..1]` polygon vertices in top-left origin.
    pub polygon: Vec<Point>,
    pub quality: i32,
}

/// Configuration for [`MultiBarcodeEngine`].
#[derive(Debug, Clone)]
pub struct BarcodeScanConfig {
    /// Executable name or path (default `"zbarimg"`).
    pub zbar_binary: String,
    /// Whether to use `zbarimg` when installed (set `false` in tests to exercise pure-Rust fallback).
    pub use_zbar: bool,
    /// Whether to run overlapping tile passes to catch small or multiple spaced codes.
    pub enable_tiled_pass: bool,
    /// Minimum width or height (pixels) before tiled passes are invoked (default `180`).
    pub tile_min_dim: usize,
    /// Timeout per `zbarimg` invocation (default 6s).
    pub timeout: Duration,
}

impl Default for BarcodeScanConfig {
    fn default() -> Self {
        Self {
            zbar_binary: "zbarimg".to_string(),
            use_zbar: true,
            enable_tiled_pass: true,
            tile_min_dim: 180,
            timeout: Duration::from_secs(6),
        }
    }
}

/// Result of scanning an image for barcodes / QR codes.
#[derive(Debug, Clone, PartialEq)]
pub struct BarcodeScanOutput {
    pub items: Vec<DetectedBarcodeItem>,
    pub used_zbar: bool,
    pub passes_run: usize,
    pub elapsed_ms: u64,
}

/// Zero-temp-file multi-barcode & QR decoder (`zbarimg` stdin pipe + overlapping tile pass + pure-Rust fallback).
pub struct MultiBarcodeEngine {
    config: BarcodeScanConfig,
}

impl Default for MultiBarcodeEngine {
    fn default() -> Self {
        Self::new(BarcodeScanConfig::default())
    }
}

impl MultiBarcodeEngine {
    pub fn new(config: BarcodeScanConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &BarcodeScanConfig {
        &self.config
    }

    pub fn is_zbar_available(&self) -> bool {
        if !self.config.use_zbar {
            return false;
        }
        run_piped_command(
            &self.config.zbar_binary,
            &["--version"],
            None,
            Duration::from_secs(2),
            4096,
        )
        .is_ok_and(|o| o.status_code == Some(0))
    }

    /// Scans an RGBA8 pixel buffer for ALL barcodes / QR codes without writing any temp files.
    pub fn scan_rgba(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> Result<BarcodeScanOutput, BackendError> {
        validate_rgba(rgba, width, height)?;
        let start = Instant::now();
        let mut all_items = Vec::new();
        let mut used_zbar = false;
        let mut passes_run = 0usize;

        // Pass 1: Full-frame scan
        if self.config.use_zbar {
            match self.scan_single_zbar(rgba, width, height) {
                Ok(items) => {
                    used_zbar = true;
                    passes_run += 1;
                    all_items.extend(items);
                }
                Err(BackendError::CommandUnavailable { .. }) => {
                    used_zbar = false;
                }
                Err(e) => {
                    // On zbar error/timeout, fall back to pure-Rust scanner rather than failing silently
                    let _ = e;
                    used_zbar = false;
                }
            }
        }

        if !used_zbar {
            passes_run += 1;
            all_items.extend(decode_code39_fallback(rgba, width, height));
        }

        // Pass 2: Overlapping tiled scan to reliably catch small or multi-code layouts
        if self.config.enable_tiled_pass
            && (width >= self.config.tile_min_dim || height >= self.config.tile_min_dim)
        {
            let tiles = plan_scan_tiles(width, height);
            for (tx, ty, tw, th) in tiles {
                let tile_rgba = crop_rgba(rgba, width, height, tx, ty, tw, th);
                let tile_items = if used_zbar {
                    self.scan_single_zbar(&tile_rgba, tw, th).unwrap_or_default()
                } else {
                    decode_code39_fallback(&tile_rgba, tw, th)
                };
                passes_run += 1;
                for item in tile_items {
                    all_items.push(remap_tile_barcode(item, tx, ty, tw, th, width, height));
                }
            }
        }

        let items = deduplicate_barcodes(all_items);
        Ok(BarcodeScanOutput {
            items,
            used_zbar,
            passes_run,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }

    fn scan_single_zbar(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> Result<Vec<DetectedBarcodeItem>, BackendError> {
        let pgm = encode_rgba_to_pgm(rgba, width, height)?;
        let out = run_piped_command(
            &self.config.zbar_binary,
            &["--xml", "--quiet", "--nodbus", "--polygon", "-"],
            Some(pgm),
            self.config.timeout,
            DEFAULT_MAX_STDOUT_BYTES,
        )?;
        match out.status_code {
            Some(0) => {
                let xml = String::from_utf8_lossy(&out.stdout);
                Ok(parse_zbar_xml(&xml, width, height))
            }
            // ZBar exit code 4 = valid image, no barcodes detected.
            Some(4) => Ok(Vec::new()),
            code => Err(BackendError::ProcessFailed {
                program: self.config.zbar_binary.clone(),
                code,
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            }),
        }
    }
}

fn plan_scan_tiles(width: usize, height: usize) -> Vec<(usize, usize, usize, usize)> {
    let mut tiles = Vec::new();
    let aspect = width as f64 / height.max(1) as f64;
    if aspect >= 1.5 && width >= 160 {
        // Wide strip (e.g. side-by-side codes): left & right halves with 12% overlap
        let half = (width as f64 * 0.56).round() as usize;
        let half = half.clamp(1, width);
        tiles.push((0, 0, half, height));
        tiles.push((width.saturating_sub(half), 0, half, height));
    } else if aspect <= 0.67 && height >= 160 {
        // Tall strip: top & bottom halves with 12% overlap
        let half = (height as f64 * 0.56).round() as usize;
        let half = half.clamp(1, height);
        tiles.push((0, 0, width, half));
        tiles.push((0, height.saturating_sub(half), width, half));
    } else if width >= 240 && height >= 240 {
        // 2x2 overlapping quadrants (12% overlap across center)
        let qw = ((width as f64 * 0.56).round() as usize).clamp(1, width);
        let qh = ((height as f64 * 0.56).round() as usize).clamp(1, height);
        let rx = width.saturating_sub(qw);
        let by = height.saturating_sub(qh);
        tiles.push((0, 0, qw, qh));
        tiles.push((rx, 0, qw, qh));
        tiles.push((0, by, qw, qh));
        tiles.push((rx, by, qw, qh));
    }
    tiles
}

fn remap_tile_barcode(
    mut item: DetectedBarcodeItem,
    tx: usize,
    ty: usize,
    tw: usize,
    th: usize,
    full_w: usize,
    full_h: usize,
) -> DetectedBarcodeItem {
    let fw = full_w.max(1) as f64;
    let fh = full_h.max(1) as f64;
    let ox = tx as f64 / fw;
    let oy = ty as f64 / fh;
    let sx = tw as f64 / fw;
    let sy = th as f64 / fh;
    item.rect = Rect::new(
        (ox + item.rect.x * sx).clamp(0.0, 1.0),
        (oy + item.rect.y * sy).clamp(0.0, 1.0),
        (item.rect.width * sx).clamp(0.0, 1.0),
        (item.rect.height * sy).clamp(0.0, 1.0),
    );
    for pt in &mut item.polygon {
        pt.x = (ox + pt.x * sx).clamp(0.0, 1.0);
        pt.y = (oy + pt.y * sy).clamp(0.0, 1.0);
    }
    item
}

/// Parses `zbarimg --xml --polygon` XML output into [`DetectedBarcodeItem`] records.
pub fn parse_zbar_xml(
    xml: &str,
    image_width: usize,
    image_height: usize,
) -> Vec<DetectedBarcodeItem> {
    let iw = image_width.max(1) as f64;
    let ih = image_height.max(1) as f64;
    let mut items = Vec::new();
    let mut cursor = xml;

    while let Some(sym_start) = cursor.find("<symbol ") {
        let rest = &cursor[sym_start..];
        let Some(tag_end) = rest.find('>') else { break };
        let open_tag = &rest[..tag_end];
        let body_start = tag_end + 1;
        let Some(sym_close_rel) = rest[body_start..].find("</symbol>") else {
            break;
        };
        let body = &rest[body_start..body_start + sym_close_rel];
        cursor = &rest[body_start + sym_close_rel + "</symbol>".len()..];

        let sym_type = extract_xml_attr(open_tag, "type").unwrap_or_default();
        let quality = extract_xml_attr(open_tag, "quality")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);

        let polygon = parse_zbar_polygon(body, iw, ih);
        let rect = bounding_rect_from_polygon(&polygon);

        let payload = extract_zbar_data(body);
        let trimmed = payload.trim();
        if trimmed.is_empty() {
            continue;
        }

        items.push(DetectedBarcodeItem {
            symbology: BarcodeSymbology::from_zbar_type(&sym_type),
            payload: trimmed.to_string(),
            rect,
            polygon,
            quality,
        });
    }

    items
}

fn extract_xml_attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['\'', '"'] {
        let needle = format!("{name}={quote}");
        if let Some(pos) = tag.find(&needle) {
            let val_start = pos + needle.len();
            if let Some(end) = tag[val_start..].find(quote) {
                return Some(tag[val_start..val_start + end].to_string());
            }
        }
    }
    None
}

fn parse_zbar_polygon(body: &str, iw: f64, ih: f64) -> Vec<Point> {
    let Some(poly_pos) = body.find("<polygon ") else {
        return Vec::new();
    };
    let rest = &body[poly_pos..];
    let Some(end) = rest.find('>') else {
        return Vec::new();
    };
    let tag = &rest[..end];
    let Some(points_str) = extract_xml_attr(tag, "points") else {
        return Vec::new();
    };

    let mut pts = Vec::new();
    for pair in points_str.split_whitespace() {
        let Some((xs, ys)) = pair.split_once(',') else {
            continue;
        };
        let Ok(x) = xs.trim_start_matches('+').parse::<f64>() else {
            continue;
        };
        let Ok(y) = ys.trim_start_matches('+').parse::<f64>() else {
            continue;
        };
        pts.push(Point::new((x / iw).clamp(0.0, 1.0), (y / ih).clamp(0.0, 1.0)));
    }
    pts
}

fn bounding_rect_from_polygon(polygon: &[Point]) -> Rect {
    let Some(&first) = polygon.first() else {
        return Rect::ZERO;
    };
    let (mut min_x, mut max_x) = (first.x, first.x);
    let (mut min_y, mut max_y) = (first.y, first.y);
    for &p in polygon {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    Rect::new(min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0))
}

fn extract_zbar_data(body: &str) -> String {
    let Some(start) = body.find("<data") else {
        return String::new();
    };
    let rest = &body[start..];
    let Some(tag_end) = rest.find('>') else {
        return String::new();
    };
    let open_tag = &rest[..tag_end];
    let inner_start = tag_end + 1;
    let Some(close_rel) = rest[inner_start..].find("</data>") else {
        return String::new();
    };
    let raw = &rest[inner_start..inner_start + close_rel];

    let content = if let Some(cdata_start) = raw.find("<![CDATA[") {
        let after = &raw[cdata_start + "<![CDATA[".len()..];
        after.find("]]>").map(|e| &after[..e]).unwrap_or(after).to_string()
    } else {
        unescape_xml_entities(raw)
    };

    if extract_xml_attr(open_tag, "format").as_deref() == Some("base64")
        && let Some(decoded) = base64_decode(&content)
    {
        return String::from_utf8_lossy(&decoded).into_owned();
    }
    content
}

fn unescape_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let ent = &after[..semi];
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    if let Ok(cp) = u32::from_str_radix(&ent[2..], 16)
                        && let Some(ch) = char::from_u32(cp)
                    {
                        out.push(ch);
                    }
                }
                _ if ent.starts_with('#') => {
                    if let Ok(cp) = ent[1..].parse::<u32>()
                        && let Some(ch) = char::from_u32(cp)
                    {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Deduplicates barcode detections across full-frame and tiled passes.
///
/// Two detections of the same `(symbology, payload)` with overlapping boxes (IoU >= 0.20,
/// center containment, or missing geometry) merge into one, preferring the higher-quality
/// detection with non-empty geometry. Distinct physical barcodes carrying identical payloads
/// at separate non-overlapping positions are preserved.
pub fn deduplicate_barcodes(items: Vec<DetectedBarcodeItem>) -> Vec<DetectedBarcodeItem> {
    let mut kept: Vec<DetectedBarcodeItem> = Vec::new();
    for item in items {
        if item.payload.trim().is_empty() {
            continue;
        }
        if let Some(existing) = kept.iter_mut().find(|k| {
            k.symbology == item.symbology
                && k.payload == item.payload
                && rects_represent_same_barcode(k.rect, item.rect)
        }) {
            let item_better = (existing.rect.is_empty() && !item.rect.is_empty())
                || (item.quality > existing.quality && !item.rect.is_empty())
                || (item.quality == existing.quality && item.polygon.len() > existing.polygon.len());
            if item_better {
                *existing = item;
            }
        } else {
            kept.push(item);
        }
    }
    kept.sort_by(|a, b| {
        a.rect
            .y
            .total_cmp(&b.rect.y)
            .then_with(|| a.rect.x.total_cmp(&b.rect.x))
            .then_with(|| a.payload.cmp(&b.payload))
    });
    kept
}

fn rects_represent_same_barcode(a: Rect, b: Rect) -> bool {
    if a.is_empty() || b.is_empty() {
        return true;
    }
    if a.contains_point(Point::new(b.mid_x(), b.mid_y()))
        || b.contains_point(Point::new(a.mid_x(), a.mid_y()))
    {
        return true;
    }
    let Some(inter) = a.intersection(b) else {
        return false;
    };
    let union = a.area() + b.area() - inter.area();
    union > 0.0 && (inter.area() / union) >= 0.20
}

// ---- Pure-Rust Code 39 1D Barcode Fallback Decoder ----

const CODE39_TABLE: &[(char, u16)] = &[
    // 9-bit wide mask (bit 8 = element 0 .. bit 0 = element 8, 1 = wide, 0 = narrow)
    ('*', 0b010010100),
    ('0', 0b000110100),
    ('1', 0b100100001),
    ('2', 0b001100001),
    ('3', 0b101100000),
    ('4', 0b000110001),
    ('5', 0b100110000),
    ('6', 0b001110000),
    ('7', 0b000100101),
    ('8', 0b100100100),
    ('9', 0b001100100),
    ('A', 0b100001001),
    ('B', 0b001001001),
    ('C', 0b101001000),
    ('D', 0b000011001),
    ('E', 0b100011000),
    ('F', 0b001011000),
    ('G', 0b000001101),
    ('H', 0b100001100),
    ('I', 0b001001100),
    ('J', 0b000011100),
    ('K', 0b100000011),
    ('L', 0b001000011),
    ('M', 0b101000010),
    ('N', 0b000010011),
    ('O', 0b100010010),
    ('P', 0b001010010),
    ('Q', 0b000000111),
    ('R', 0b100000110),
    ('S', 0b001000110),
    ('T', 0b000010110),
    ('U', 0b110000001),
    ('V', 0b011000001),
    ('W', 0b111000000),
    ('X', 0b010010001),
    ('Y', 0b110010000),
    ('Z', 0b011010000),
    ('-', 0b010000101),
    ('.', 0b110000100),
    (' ', 0b011000100),
    ('$', 0b010101000),
    ('/', 0b010100010),
    ('+', 0b010001010),
    ('%', 0b000101010),
];

fn lookup_code39_mask(mask: u16) -> Option<char> {
    CODE39_TABLE
        .iter()
        .find_map(|&(ch, pat)| (pat == mask).then_some(ch))
}

/// Pure-Rust Code 39 1D scanline decoder used as an offline zero-dependency fallback
/// when `zbarimg` is unavailable.
pub fn decode_code39_fallback(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Vec<DetectedBarcodeItem> {
    if width < 32 || height < 8 || rgba.len() < width * height * 4 {
        return Vec::new();
    }

    // Track per-detected barcode span (payload, min_x, max_x, min_y, max_y, hits)
    let mut hits: Vec<(String, usize, usize, usize, usize, i32)> = Vec::new();
    let step_y = (height / 24).max(1);

    for y in (0..height).step_by(step_y) {
        let mut luma_row = Vec::with_capacity(width);
        let row_off = y * width * 4;
        for x in 0..width {
            let (r, g, b) = flatten_rgb_on_white(&rgba[row_off + x * 4..row_off + x * 4 + 4]);
            luma_row.push(((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8) as u8);
        }
        for (payload, sx, ex) in decode_code39_scanline(&luma_row) {
            if let Some(entry) = hits.iter_mut().find(|h| {
                h.0 == payload && sx <= h.2 + 8 && ex + 8 >= h.1
            }) {
                entry.1 = entry.1.min(sx);
                entry.2 = entry.2.max(ex);
                entry.3 = entry.3.min(y);
                entry.4 = entry.4.max(y);
                entry.5 += 1;
            } else {
                hits.push((payload, sx, ex, y, y, 1));
            }
        }
    }

    let iw = width as f64;
    let ih = height as f64;
    hits.into_iter()
        .filter(|h| !h.0.is_empty())
        .map(|(payload, x0, x1, y0, y1, quality)| {
            let nx0 = x0 as f64 / iw;
            let ny0 = y0 as f64 / ih;
            let nx1 = (x1 + 1).min(width) as f64 / iw;
            let ny1 = (y1 + 1).min(height) as f64 / ih;
            let rect = Rect::new(nx0, ny0, (nx1 - nx0).max(0.0), (ny1 - ny0).max(0.0));
            let polygon = vec![
                Point::new(nx0, ny0),
                Point::new(nx1, ny0),
                Point::new(nx1, ny1),
                Point::new(nx0, ny1),
            ];
            DetectedBarcodeItem {
                symbology: BarcodeSymbology::Code39,
                payload,
                rect,
                polygon,
                quality,
            }
        })
        .collect()
}

fn decode_code39_scanline(luma: &[u8]) -> Vec<(String, usize, usize)> {
    // Adaptive binarization threshold = midpoint of [min, max] on the scanline
    let min_l = *luma.iter().min().unwrap_or(&0);
    let max_l = *luma.iter().max().unwrap_or(&255);
    if max_l.saturating_sub(min_l) < 40 {
        return Vec::new();
    }
    let thresh = ((min_l as u16 + max_l as u16) / 2) as u8;

    // Extract alternating (is_dark, start_x, length) runs
    let mut runs: Vec<(bool, usize, usize)> = Vec::new();
    let mut cur_dark = luma[0] < thresh;
    let mut start = 0usize;
    for (x, &v) in luma.iter().enumerate().skip(1) {
        let d = v < thresh;
        if d != cur_dark {
            runs.push((cur_dark, start, x - start));
            cur_dark = d;
            start = x;
        }
    }
    runs.push((cur_dark, start, luma.len() - start));

    let mut results = Vec::new();
    let mut i = 0usize;
    while i + 9 <= runs.len() {
        if !runs[i].0 {
            i += 1;
            continue;
        }
        if decode_9_runs_code39(&runs[i..i + 9]) == Some('*') {
            let code_start_x = runs[i].1;
            let mut j = i + 9;
            let mut decoded = String::new();
            let mut closed = false;
            let mut code_end_x = runs[i + 8].1 + runs[i + 8].2;

            while j + 10 <= runs.len() {
                // Element at `j` is the inter-character narrow light gap
                if runs[j].0 {
                    break;
                }
                let ch_runs = &runs[j + 1..j + 10];
                if !ch_runs[0].0 {
                    break;
                }
                let Some(ch) = decode_9_runs_code39(ch_runs) else {
                    break;
                };
                code_end_x = ch_runs[8].1 + ch_runs[8].2;
                j += 10;
                if ch == '*' {
                    closed = true;
                    break;
                }
                decoded.push(ch);
            }

            if closed && !decoded.is_empty() {
                results.push((decoded, code_start_x, code_end_x));
                i = j;
                continue;
            }
        }
        i += 1;
    }

    results
}

fn decode_9_runs_code39(window: &[(bool, usize, usize)]) -> Option<char> {
    if window.len() != 9 || !window[0].0 {
        return None;
    }
    let mut sorted = [0usize; 9];
    for (idx, r) in window.iter().enumerate() {
        sorted[idx] = r.2;
    }
    sorted.sort_unstable();
    // Code 39 has exactly 6 narrow elements and 3 wide elements.
    let max_narrow = sorted[5];
    let min_wide = sorted[6];
    if min_wide <= max_narrow || min_wide * 10 < max_narrow * 15 {
        return None;
    }
    let threshold = (max_narrow + min_wide) / 2;
    let mut mask = 0u16;
    for (idx, r) in window.iter().enumerate() {
        if r.2 > threshold {
            mask |= 1 << (8 - idx);
        }
    }
    lookup_code39_mask(mask)
}

// ============================================================================
// 3. LatexBackend (Offline Spatial Pipeline + External CLI / OpenAI HTTP)
// ============================================================================

/// Configuration for an OpenAI-compatible multimodal Vision LLM endpoint.
#[derive(Debug, Clone)]
pub struct OpenAiVisionConfig {
    /// Full chat completions URL, e.g. `"http://127.0.0.1:11434/v1/chat/completions"`.
    pub endpoint_url: String,
    pub model: String,
    pub api_key: String,
    pub timeout: Duration,
    pub max_tokens: u32,
}

impl Default for OpenAiVisionConfig {
    fn default() -> Self {
        Self {
            endpoint_url: "http://127.0.0.1:11434/v1/chat/completions".to_string(),
            model: "qwen2.5vl".to_string(),
            api_key: String::new(),
            timeout: Duration::from_secs(20),
            max_tokens: 1024,
        }
    }
}

/// Execution mode for [`LatexBackend`].
#[derive(Debug, Clone)]
pub enum LatexEngineMode {
    /// Completely offline: OCR words + spatial fraction/sub/superscript layout heuristics.
    OfflineSpatial,
    /// Pipes in-memory PNG into an external local formula CLI (e.g. `pix2tex` wrapper).
    ExternalCommand {
        program: String,
        args: Vec<String>,
        timeout: Duration,
    },
    /// Posts in-memory base64 PNG to an OpenAI-compatible multimodal endpoint.
    OpenAiCompatibleHttp(OpenAiVisionConfig),
}

/// Configuration for [`LatexBackend`].
#[derive(Debug, Clone)]
pub struct LatexBackendConfig {
    pub mode: LatexEngineMode,
    /// Whether to fall back to [`LatexEngineMode::OfflineSpatial`] if an external/HTTP call fails.
    pub fallback_to_offline: bool,
    pub ocr_config: TesseractConfig,
}

impl Default for LatexBackendConfig {
    fn default() -> Self {
        Self {
            mode: LatexEngineMode::OfflineSpatial,
            fallback_to_offline: true,
            ocr_config: TesseractConfig {
                psm: 6, // Uniform block of text / formula line
                exact_code_mode: true,
                ..TesseractConfig::default()
            },
        }
    }
}

/// Output of a LaTeX recognition call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatexResult {
    pub latex: String,
    pub provider: String,
    pub used_offline_fallback: bool,
    pub elapsed_ms: u64,
}

/// Offline & configurable LaTeX formula recognition backend.
pub struct LatexBackend {
    config: LatexBackendConfig,
    ocr: TesseractPipeEngine,
}

impl Default for LatexBackend {
    fn default() -> Self {
        Self::new(LatexBackendConfig::default())
    }
}

impl LatexBackend {
    pub fn new(config: LatexBackendConfig) -> Self {
        let ocr = TesseractPipeEngine::new(config.ocr_config.clone());
        Self { config, ocr }
    }

    pub fn config(&self) -> &LatexBackendConfig {
        &self.config
    }

    /// Runs offline spatial-formula inference directly on pre-extracted OCR word boxes.
    pub fn recognize_from_observations(&self, words: &[OcrWordObservation]) -> LatexResult {
        let start = Instant::now();
        let latex = infer_latex_from_observations(words);
        LatexResult {
            latex,
            provider: "Offline Spatial".to_string(),
            used_offline_fallback: true,
            elapsed_ms: start.elapsed().as_millis() as u64,
        }
    }

    /// Synchronously recognizes a formula image according to [`LatexBackendConfig::mode`].
    pub fn recognize_rgba(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
    ) -> Result<LatexResult, BackendError> {
        validate_rgba(rgba, width, height)?;
        let start = Instant::now();

        match &self.config.mode {
            LatexEngineMode::OfflineSpatial => self.run_offline(rgba, width, height, start),
            LatexEngineMode::ExternalCommand {
                program,
                args,
                timeout,
            } => {
                let png = encode_rgba_to_png_fast(rgba, width, height)?;
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                match run_piped_command(
                    program,
                    &arg_refs,
                    Some(png),
                    *timeout,
                    DEFAULT_MAX_STDOUT_BYTES,
                ) {
                    Ok(out) if out.status_code == Some(0) => {
                        let raw = String::from_utf8_lossy(&out.stdout);
                        let latex = strip_latex_fences(&raw);
                        if latex.is_empty() {
                            if self.config.fallback_to_offline {
                                return self.run_offline(rgba, width, height, start);
                            }
                            return Err(BackendError::InvalidResponse(
                                "external LaTeX command returned empty output".into(),
                            ));
                        }
                        Ok(LatexResult {
                            latex,
                            provider: program.clone(),
                            used_offline_fallback: false,
                            elapsed_ms: start.elapsed().as_millis() as u64,
                        })
                    }
                    Ok(out) => {
                        let err = BackendError::ProcessFailed {
                            program: program.clone(),
                            code: out.status_code,
                            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
                        };
                        if self.config.fallback_to_offline {
                            self.run_offline(rgba, width, height, start)
                        } else {
                            Err(err)
                        }
                    }
                    Err(err) => {
                        if self.config.fallback_to_offline {
                            self.run_offline(rgba, width, height, start)
                        } else {
                            Err(err)
                        }
                    }
                }
            }
            LatexEngineMode::OpenAiCompatibleHttp(http_cfg) => {
                let png = encode_rgba_to_png_fast(rgba, width, height)?;
                match call_openai_vision_latex(&png, http_cfg) {
                    Ok(latex) => Ok(LatexResult {
                        latex,
                        provider: format!("OpenAI-HTTP ({})", http_cfg.model),
                        used_offline_fallback: false,
                        elapsed_ms: start.elapsed().as_millis() as u64,
                    }),
                    Err(err) => {
                        if self.config.fallback_to_offline {
                            self.run_offline(rgba, width, height, start)
                        } else {
                            Err(err)
                        }
                    }
                }
            }
        }
    }

    /// Spawns recognition on a background worker thread so UI threads never block.
    pub fn recognize_rgba_async(
        &self,
        rgba: Vec<u8>,
        width: usize,
        height: usize,
    ) -> thread::JoinHandle<Result<LatexResult, BackendError>> {
        let cfg = self.config.clone();
        thread::spawn(move || {
            let backend = LatexBackend::new(cfg);
            backend.recognize_rgba(&rgba, width, height)
        })
    }

    fn run_offline(
        &self,
        rgba: &[u8],
        width: usize,
        height: usize,
        start: Instant,
    ) -> Result<LatexResult, BackendError> {
        let ocr_out = self.ocr.recognize_rgba(rgba, width, height)?;
        let latex = infer_latex_from_observations(&ocr_out.words);
        Ok(LatexResult {
            latex,
            provider: "Offline Spatial".to_string(),
            used_offline_fallback: true,
            elapsed_ms: start.elapsed().as_millis() as u64,
        })
    }
}

/// Spatial formula layout inference from word/symbol bounding boxes:
/// - Detects vertically stacked numerator/denominator pairs -> `\frac{num}{den}`
/// - Detects raised/lowered smaller script tokens -> `^{...}` / `_{...}`
/// - Applies Unicode math symbol and function normalization.
pub fn infer_latex_from_observations(words: &[OcrWordObservation]) -> String {
    if words.is_empty() {
        return String::new();
    }

    let mut sorted: Vec<OcrWordObservation> = words
        .iter()
        .filter(|w| !w.text.trim().is_empty())
        .cloned()
        .collect();
    if sorted.is_empty() {
        return String::new();
    }
    sorted.sort_by(|a, b| {
        a.rect
            .min_x()
            .total_cmp(&b.rect.min_x())
            .then_with(|| a.rect.min_y().total_cmp(&b.rect.min_y()))
    });

    // Step 1: Detect vertical fraction stacks (disjoint in Y, strong X overlap, close vertically)
    let mut consumed = vec![false; sorted.len()];
    let mut tokens: Vec<(Rect, String)> = Vec::new();

    for i in 0..sorted.len() {
        if consumed[i] {
            continue;
        }
        let a = &sorted[i];
        // Ignore thin horizontal fraction bar tokens like "—" or "---" if OCR picked one up
        if is_fraction_bar_text(&a.text) {
            consumed[i] = true;
            continue;
        }

        let mut best_den: Option<usize> = None;
        for j in 0..sorted.len() {
            if i == j || consumed[j] {
                continue;
            }
            let b = &sorted[j];
            if is_fraction_bar_text(&b.text) {
                continue;
            }
            // `a` must sit strictly above `b` with small vertical gap and >=50% horizontal overlap
            let gap = b.rect.min_y() - a.rect.max_y();
            let max_h = a.rect.height.max(b.rect.height);
            let x_overlap =
                (a.rect.max_x().min(b.rect.max_x()) - a.rect.min_x().max(b.rect.min_x())).max(0.0);
            let min_w = a.rect.width.min(b.rect.width).max(1e-6);

            if gap >= -0.05 * max_h
                && gap <= 1.6 * max_h
                && (x_overlap / min_w) >= 0.50
                && (a.rect.mid_x() - b.rect.mid_x()).abs() <= a.rect.width.max(b.rect.width) * 0.45
            {
                best_den = Some(j);
                break;
            }
        }

        if let Some(j) = best_den {
            let b = &sorted[j];
            consumed[i] = true;
            consumed[j] = true;
            let num = heuristic_unicode_to_latex(&a.text);
            let den = heuristic_unicode_to_latex(&b.text);
            let x0 = a.rect.min_x().min(b.rect.min_x());
            let y0 = a.rect.min_y().min(b.rect.min_y());
            let x1 = a.rect.max_x().max(b.rect.max_x());
            let y1 = a.rect.max_y().max(b.rect.max_y());
            tokens.push((
                Rect::new(x0, y0, x1 - x0, y1 - y0),
                format!("\\frac{{{num}}}{{{den}}}"),
            ));
        }
    }

    for (i, w) in sorted.iter().enumerate() {
        if !consumed[i] {
            tokens.push((w.rect, heuristic_unicode_to_latex(&w.text)));
        }
    }

    tokens.sort_by(|a, b| {
        a.0.min_x()
            .total_cmp(&b.0.min_x())
            .then_with(|| a.0.min_y().total_cmp(&b.0.min_y()))
    });

    // Step 2: Stitch horizontal sequence with superscript / subscript attachment
    let mut out = String::new();
    let mut prev_base_rect: Option<Rect> = None;

    for (rect, text) in tokens {
        if let Some(base) = prev_base_rect {
            let horiz_gap = rect.min_x() - base.max_x();
            let is_near_right = horiz_gap >= -0.25 * base.width && horiz_gap <= 0.85 * base.height;
            let is_smaller = rect.height <= base.height * 0.78;
            let dy = rect.mid_y() - base.mid_y();

            if is_near_right && is_smaller && dy < -0.18 * base.height {
                append_script(&mut out, '^', &text);
                continue;
            }
            if is_near_right && is_smaller && dy > 0.18 * base.height {
                append_script(&mut out, '_', &text);
                continue;
            }
        }

        if !out.is_empty() && needs_space_between(&out, &text) {
            out.push(' ');
        }
        out.push_str(&text);
        prev_base_rect = Some(rect);
    }

    out.trim().to_string()
}

fn is_fraction_bar_text(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && t.len() >= 2
        && t.chars()
            .all(|c| matches!(c, '-' | '_' | '—' | '–' | '─' | '━'))
}

fn append_script(out: &mut String, op: char, script: &str) {
    let trimmed = script.trim();
    if trimmed.is_empty() {
        return;
    }
    out.push(op);
    if trimmed.chars().count() == 1 && !trimmed.starts_with('\\') {
        out.push_str(trimmed);
    } else {
        out.push('{');
        out.push_str(trimmed);
        out.push('}');
    }
}

fn needs_space_between(left: &str, right: &str) -> bool {
    let Some(lc) = left.chars().last() else {
        return false;
    };
    let Some(rc) = right.chars().next() else {
        return false;
    };
    !(matches!(lc, '(' | '[' | '{' | '^' | '_') || matches!(rc, ')' | ']' | '}' | ',' | '.' | ';'))
}

/// Converts common Unicode mathematical symbols, Greek letters, and superscript/subscript
/// digits into clean LaTeX commands.
pub fn heuristic_unicode_to_latex(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        let mapped = match ch {
            'α' => Some("\\alpha"),
            'β' => Some("\\beta"),
            'γ' => Some("\\gamma"),
            'δ' => Some("\\delta"),
            'ε' | 'ϵ' => Some("\\epsilon"),
            'ζ' => Some("\\zeta"),
            'η' => Some("\\eta"),
            'θ' => Some("\\theta"),
            'λ' => Some("\\lambda"),
            'μ' => Some("\\mu"),
            'ν' => Some("\\nu"),
            'ξ' => Some("\\xi"),
            'π' => Some("\\pi"),
            'ρ' => Some("\\rho"),
            'σ' => Some("\\sigma"),
            'τ' => Some("\\tau"),
            'φ' | 'ϕ' => Some("\\phi"),
            'χ' => Some("\\chi"),
            'ψ' => Some("\\psi"),
            'ω' => Some("\\omega"),
            'Γ' => Some("\\Gamma"),
            'Δ' => Some("\\Delta"),
            'Θ' => Some("\\Theta"),
            'Λ' => Some("\\Lambda"),
            'Π' => Some("\\Pi"),
            'Σ' => Some("\\Sigma"),
            'Φ' => Some("\\Phi"),
            'Ψ' => Some("\\Psi"),
            'Ω' => Some("\\Omega"),
            '×' => Some("\\times"),
            '÷' => Some("\\div"),
            '±' => Some("\\pm"),
            '∓' => Some("\\mp"),
            '·' => Some("\\cdot"),
            '≤' => Some("\\le"),
            '≥' => Some("\\ge"),
            '≠' => Some("\\ne"),
            '≈' => Some("\\approx"),
            '≡' => Some("\\equiv"),
            '∞' => Some("\\infty"),
            '∑' => Some("\\sum"),
            '∏' => Some("\\prod"),
            '∫' => Some("\\int"),
            '∂' => Some("\\partial"),
            '∇' => Some("\\nabla"),
            '√' => Some("\\sqrt"),
            '∈' => Some("\\in"),
            '∉' => Some("\\notin"),
            '⊂' => Some("\\subset"),
            '⊆' => Some("\\subseteq"),
            '∪' => Some("\\cup"),
            '∩' => Some("\\cap"),
            '→' => Some("\\to"),
            '⇒' => Some("\\Rightarrow"),
            '⇔' => Some("\\Leftrightarrow"),
            '∀' => Some("\\forall"),
            '∃' => Some("\\exists"),
            '⁰' => Some("^0"),
            '¹' => Some("^1"),
            '²' => Some("^2"),
            '³' => Some("^3"),
            '⁴' => Some("^4"),
            '⁵' => Some("^5"),
            '⁶' => Some("^6"),
            '⁷' => Some("^7"),
            '⁸' => Some("^8"),
            '⁹' => Some("^9"),
            'ⁿ' => Some("^n"),
            '₀' => Some("_0"),
            '₁' => Some("_1"),
            '₂' => Some("_2"),
            '₃' => Some("_3"),
            '₄' => Some("_4"),
            '₅' => Some("_5"),
            '₆' => Some("_6"),
            '₇' => Some("_7"),
            '₈' => Some("_8"),
            '₉' => Some("_9"),
            _ => None,
        };
        if let Some(cmd) = mapped {
            out.push_str(cmd);
        } else {
            out.push(ch);
        }
    }
    normalize_math_functions(&out)
}

fn normalize_math_functions(input: &str) -> String {
    const FUNCS: &[&str] = &[
        "sin", "cos", "tan", "cot", "sec", "csc", "log", "ln", "lim", "exp", "max", "min", "det",
    ];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched = false;
        for &fn_name in FUNCS {
            let flen = fn_name.len();
            if input[i..].starts_with(fn_name) {
                let prev_ok = i == 0 || (!bytes[i - 1].is_ascii_alphabetic() && bytes[i - 1] != b'\\');
                let next_ok = i + flen == bytes.len() || !bytes[i + flen].is_ascii_alphabetic();
                if prev_ok && next_ok {
                    out.push('\\');
                    out.push_str(fn_name);
                    i += flen;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            if let Some(ch) = input[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    out
}

/// Strips outer markdown code fences (```` ```latex ... ``` ````) and outer LaTeX math
/// delimiters (`$$...$$`, `\[...\]`, `\(...\)`).
pub fn strip_latex_fences(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.starts_with("```") {
        if let Some(nl) = s.find('\n') {
            s = s[nl + 1..].to_string();
        }
        if let Some(end) = s.rfind("```") {
            s = s[..end].to_string();
        }
        s = s.trim().to_string();
    }
    for (open, close) in [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)")] {
        if s.starts_with(open) && s.ends_with(close) && s.len() > open.len() + close.len() {
            s = s[open.len()..s.len() - close.len()].trim().to_string();
        }
    }
    s
}

// ---- OpenAI-Compatible Multimodal HTTP Client (Pure-Rust HTTP + curl HTTPS) ----

const LATEX_SYSTEM_PROMPT: &str =
    "Convert the mathematical formula in the image into pure LaTeX code. \
     Output ONLY the raw LaTeX without markdown fences or outer $$ delimiters.";

fn call_openai_vision_latex(
    png_bytes: &[u8],
    cfg: &OpenAiVisionConfig,
) -> Result<String, BackendError> {
    let data_url = format!("data:image/png;base64,{}", base64_encode(png_bytes));
    let payload = serde_json::json!({
        "model": cfg.model,
        "max_tokens": cfg.max_tokens,
        "messages": [
            { "role": "system", "content": LATEX_SYSTEM_PROMPT },
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": "Transcribe the formula in this image into pure LaTeX:" },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }
        ]
    });
    let body_bytes = serde_json::to_vec(&payload)
        .map_err(|e| BackendError::InvalidResponse(format!("JSON serialize error: {e}")))?;

    let (status, resp_bytes) = if let Some(rest) = cfg.endpoint_url.strip_prefix("http://") {
        post_plain_http(rest, &cfg.api_key, &body_bytes, cfg.timeout)?
    } else if cfg.endpoint_url.starts_with("https://") {
        post_https_via_curl(&cfg.endpoint_url, &cfg.api_key, &body_bytes, cfg.timeout)?
    } else {
        return Err(BackendError::InvalidResponse(format!(
            "unsupported endpoint URL scheme: {}",
            cfg.endpoint_url
        )));
    };

    if !(200..300).contains(&status) {
        let snippet = String::from_utf8_lossy(&resp_bytes);
        return Err(BackendError::HttpError {
            status,
            detail: snippet.chars().take(300).collect(),
        });
    }

    let val: serde_json::Value = serde_json::from_slice(&resp_bytes)
        .map_err(|e| BackendError::InvalidResponse(format!("JSON parse error: {e}")))?;
    let content = val
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| BackendError::InvalidResponse("missing choices[0].message.content".into()))?;
    let latex = strip_latex_fences(content);
    if latex.is_empty() {
        return Err(BackendError::InvalidResponse("empty LaTeX response".into()));
    }
    Ok(latex)
}

fn post_plain_http(
    host_and_path: &str,
    api_key: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Vec<u8>), BackendError> {
    let (authority, path) = match host_and_path.find('/') {
        Some(idx) => (&host_and_path[..idx], &host_and_path[idx..]),
        None => (host_and_path, "/"),
    };
    let addr_str = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    let sock_addr = addr_str
        .to_socket_addrs()
        .map_err(|e| BackendError::HttpError {
            status: 0,
            detail: format!("DNS resolve `{addr_str}` failed: {e}"),
        })?
        .next()
        .ok_or_else(|| BackendError::HttpError {
            status: 0,
            detail: format!("no socket address for `{addr_str}`"),
        })?;

    let mut stream =
        TcpStream::connect_timeout(&sock_addr, timeout).map_err(|e| BackendError::HttpError {
            status: 0,
            detail: format!("connect failed: {e}"),
        })?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let mut req = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if !api_key.trim().is_empty() {
        req.push_str(&format!("Authorization: Bearer {}\r\n", api_key.trim()));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| BackendError::HttpError {
            status: 0,
            detail: format!("HTTP write failed: {e}"),
        })?;

    let raw = read_bounded(stream, DEFAULT_MAX_STDOUT_BYTES);
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(BackendError::InvalidResponse(
            "malformed HTTP response (missing header terminator)".into(),
        ));
    };
    let header_str = String::from_utf8_lossy(&raw[..split]);
    let status = header_str
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| BackendError::InvalidResponse("missing HTTP status code".into()))?;
    let is_chunked = header_str
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let raw_body = &raw[split + 4..];
    let resp_body = if is_chunked {
        decode_chunked_body(raw_body)
    } else {
        raw_body.to_vec()
    };
    Ok((status, resp_body))
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(rel_end) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&raw[pos..pos + rel_end]);
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let Ok(chunk_len) = usize::from_str_radix(hex, 16) else {
            break;
        };
        pos += rel_end + 2;
        if chunk_len == 0 || pos + chunk_len > raw.len() {
            break;
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len + 2;
    }
    out
}

fn post_https_via_curl(
    url: &str,
    api_key: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, Vec<u8>), BackendError> {
    let max_time = timeout.as_secs().max(1).to_string();
    // Pass Authorization header and JSON body via `-K -` stdin config so neither the API key
    // nor request payload ever appear in `/proc/<pid>/cmdline` or on disk.
    let body_str = String::from_utf8_lossy(body);
    let mut cfg = String::with_capacity(body_str.len() + 256);
    cfg.push_str("header = \"Content-Type: application/json\"\n");
    let trimmed_key = api_key.trim();
    if !trimmed_key.is_empty() {
        let escaped_key = escape_curl_config_value(trimmed_key);
        cfg.push_str(&format!("header = \"Authorization: Bearer {escaped_key}\"\n"));
    }
    let escaped_body = escape_curl_config_value(&body_str);
    cfg.push_str(&format!("data-raw = \"{escaped_body}\"\n"));

    let args = [
        "-sS",
        "-X",
        "POST",
        "--max-time",
        &max_time,
        "-K",
        "-",
        "-w",
        "\n%{http_code}",
        url,
    ];
    let out = run_piped_command(
        "curl",
        &args,
        Some(cfg.into_bytes()),
        timeout + Duration::from_secs(2),
        DEFAULT_MAX_STDOUT_BYTES,
    )?;
    if out.status_code != Some(0) {
        return Err(BackendError::ProcessFailed {
            program: "curl".to_string(),
            code: out.status_code,
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    let Some(nl) = out.stdout.iter().rposition(|&b| b == b'\n') else {
        return Err(BackendError::InvalidResponse(
            "curl output missing HTTP status trailer".into(),
        ));
    };
    let status = String::from_utf8_lossy(&out.stdout[nl + 1..])
        .trim()
        .parse::<u16>()
        .map_err(|_| BackendError::InvalidResponse("invalid curl HTTP status".into()))?;
    Ok((status, out.stdout[..nl].to_vec()))
}

fn escape_curl_config_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

// ============================================================================
// Compact Zero-Dependency Base64 Codec (RFC 4648)
// ============================================================================

const B64_ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHA[((n >> 18) & 63) as usize] as char);
        out.push(B64_ALPHA[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHA[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHA[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            vals.push(64u8);
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if vals.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        if chunk[0] >= 64 || chunk[1] >= 64 {
            return None;
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk[2] < 64 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk[3] < 64 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(out)
}
