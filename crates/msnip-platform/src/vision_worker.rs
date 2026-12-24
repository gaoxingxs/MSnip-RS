//! Isolated `--vision-worker` subprocess loop (25s idle exit, zero temp files,
//! raw RGBA8 over `MSVW`/`MSVR` binary stdin/stdout pipes) and [`VisionWorkerHost`]
//! client with lazy spawn, `VisionWorkerTimeouts` read deadlines, kill-on-drop, and
//! transparent respawn after idle exit or crash.
//!
//! 1:1 Rust architecture matching `VisionWorkerHost.swift` + `VisionTextExtractor.swift`.

use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use msnip_core::Rect;
use msnip_core::ocr::{
    BarcodeSymbology as CoreBarcodeSymbology, DetectedBarcode, FormulaSpatialAssembler,
    OCRFormulaLayout, OCRImagePreprocessor, OCRLineObservation, OCRStripPlanner, OCRTextFormatter,
    RgbaImage as CoreRgbaImage, SensitiveTextDetector, VISION_WORKER_IDLE_TIMEOUT_MS,
    VisionWorkerCodec, VisionWorkerOp, VisionWorkerRequestHeader, VisionWorkerResponse,
    VisionWorkerTimeouts,
};

use crate::ocr_backends::{
    BackendError, BarcodeScanConfig, BarcodeSymbology as PlatformBarcodeSymbology,
    MultiBarcodeEngine, TesseractConfig, TesseractPipeEngine, infer_latex_from_observations,
};

/// Environment variable allowing tests or power users to override the 25s idle exit timeout.
pub const VISION_WORKER_IDLE_ENV: &str = "MSNIP_VISION_IDLE_SECS";

/// Resolves the active idle-exit timeout in milliseconds.
///
/// Defaults to [`VISION_WORKER_IDLE_TIMEOUT_MS`] (`25_000` ms / 25s). If `MSNIP_VISION_IDLE_SECS`
/// is set to a positive finite number (e.g. `"1"` or `"0.5"`), uses that duration clamped to
/// `[100ms, 3_600_000ms]`.
pub fn resolve_worker_idle_timeout_ms() -> u32 {
    if let Ok(raw) = std::env::var(VISION_WORKER_IDLE_ENV)
        && let Ok(secs) = raw.trim().parse::<f64>()
        && secs.is_finite()
        && secs > 0.0
    {
        return ((secs * 1000.0).round() as u64).clamp(100, 3_600_000) as u32;
    }
    VISION_WORKER_IDLE_TIMEOUT_MS
}

/// Converts a top-left normalized `[0..1]` rectangle (Tesseract / ZBar) into
/// Vision bottom-left normalized `[0..1]` coordinates used by `msnip_core::ocr`.
#[inline]
pub fn top_left_to_vision_rect(r: Rect) -> Rect {
    let x = r.x.clamp(0.0, 1.0);
    let w = r.width.max(0.0).min(1.0 - x);
    let top = r.y.clamp(0.0, 1.0);
    let h = r.height.max(0.0).min(1.0 - top);
    let y_bl = (1.0 - (top + h)).clamp(0.0, 1.0);
    Rect::new(x, y_bl, w, h)
}

fn map_symbology(sym: PlatformBarcodeSymbology) -> CoreBarcodeSymbology {
    match sym {
        PlatformBarcodeSymbology::QrCode => CoreBarcodeSymbology::Qr,
        PlatformBarcodeSymbology::Ean13 => CoreBarcodeSymbology::Ean13,
        PlatformBarcodeSymbology::Ean8 => CoreBarcodeSymbology::Ean8,
        PlatformBarcodeSymbology::Code128 => CoreBarcodeSymbology::Code128,
        PlatformBarcodeSymbology::Code39 => CoreBarcodeSymbology::Code39,
        PlatformBarcodeSymbology::Code93 => CoreBarcodeSymbology::Code93,
        PlatformBarcodeSymbology::UpcA => CoreBarcodeSymbology::UpcA,
        PlatformBarcodeSymbology::UpcE => CoreBarcodeSymbology::UpcE,
        PlatformBarcodeSymbology::I25 => CoreBarcodeSymbology::Itf,
        PlatformBarcodeSymbology::Codabar => CoreBarcodeSymbology::Codabar,
        PlatformBarcodeSymbology::Pdf417 => CoreBarcodeSymbology::Pdf417,
        PlatformBarcodeSymbology::DataMatrix => CoreBarcodeSymbology::DataMatrix,
        PlatformBarcodeSymbology::Aztec => CoreBarcodeSymbology::Aztec,
        PlatformBarcodeSymbology::Other(raw) => CoreBarcodeSymbology::from_backend_name(&raw),
    }
}

// ============================================================================
// Unified In-Process / Worker Request Dispatcher (Zero Temp Files)
// ============================================================================

/// Executes a single decoded [`VisionWorkerRequestHeader`] + raw RGBA8 pixel payload.
///
/// Called directly by [`run_vision_worker_stdio`] inside the `--vision-worker` subprocess,
/// and also used by [`VisionWorkerHost`] when in-process fallback is enabled.
pub fn execute_vision_request(
    header: VisionWorkerRequestHeader,
    rgba: Vec<u8>,
) -> VisionWorkerResponse {
    let Some(img) = CoreRgbaImage::from_rgba(header.width, header.height, rgba) else {
        return VisionWorkerResponse::default();
    };

    match header.op {
        VisionWorkerOp::Ocr => run_ocr_op(&img, header.exact_code_mode, header.detect_barcodes),
        VisionWorkerOp::Barcodes => {
            let items = run_barcodes_op(&img);
            VisionWorkerResponse::new(Vec::new(), Vec::new(), Vec::new(), items)
        }
        VisionWorkerOp::SensitiveBoxes => {
            let boxes = run_sensitive_boxes_op(&img);
            VisionWorkerResponse::new(Vec::new(), Vec::new(), boxes, Vec::new())
        }
        VisionWorkerOp::Formula => {
            let obs = run_formula_op(&img);
            VisionWorkerResponse::new(obs, Vec::new(), Vec::new(), Vec::new())
        }
    }
}

fn run_ocr_op(
    img: &CoreRgbaImage,
    exact_code_mode: bool,
    detect_barcodes: bool,
) -> VisionWorkerResponse {
    let w = img.width as usize;
    let h = img.height as usize;
    let vertical = h >= w;
    let long_len = if vertical { h } else { w };
    let cross_len = if vertical { w } else { h };
    let strips = OCRStripPlanner::strips_default(long_len, cross_len);

    if strips.len() <= 1 {
        let obs = recognize_single_image_ocr(img, exact_code_mode);
        let barcode_items = if detect_barcodes {
            run_barcodes_op(img)
        } else {
            Vec::new()
        };
        return VisionWorkerResponse::new(obs, Vec::new(), Vec::new(), barcode_items);
    }

    let mut strip_obs = Vec::with_capacity(strips.len());
    let mut strip_barcodes = Vec::new();
    for strip in &strips {
        let crop_rect = if vertical {
            Rect::new(
                0.0,
                strip.range.start as f64,
                w as f64,
                strip.range.len() as f64,
            )
        } else {
            Rect::new(
                strip.range.start as f64,
                0.0,
                strip.range.len() as f64,
                h as f64,
            )
        };
        let Some(piece) = img.crop(crop_rect) else {
            continue;
        };
        let obs = recognize_single_image_ocr(&piece, exact_code_mode);
        strip_obs.push((strip.clone(), obs));
        if detect_barcodes {
            let items = run_barcodes_op(&piece);
            strip_barcodes.push((strip.clone(), items));
        }
    }

    let merged_obs = OCRStripPlanner::merge_strip_observations(&strip_obs, long_len, vertical);
    let merged_barcodes = if detect_barcodes {
        DetectedBarcode::merge_strip_barcodes(&strip_barcodes, long_len, vertical)
    } else {
        Vec::new()
    };
    VisionWorkerResponse::new(merged_obs, Vec::new(), Vec::new(), merged_barcodes)
}

fn shared_ocr_engine(exact_code_mode: bool) -> &'static TesseractPipeEngine {
    static NORMAL: OnceLock<TesseractPipeEngine> = OnceLock::new();
    static EXACT: OnceLock<TesseractPipeEngine> = OnceLock::new();
    if exact_code_mode {
        EXACT.get_or_init(|| {
            TesseractPipeEngine::new(TesseractConfig {
                exact_code_mode: true,
                psm: 3,
                dpi: Some(150),
                ..TesseractConfig::default()
            })
        })
    } else {
        NORMAL.get_or_init(|| {
            TesseractPipeEngine::new(TesseractConfig {
                exact_code_mode: false,
                psm: 3,
                dpi: Some(150),
                ..TesseractConfig::default()
            })
        })
    }
}

fn is_dark_background(img: &CoreRgbaImage) -> bool {
    let [r, g, b] = OCRImagePreprocessor::sample_border_background(img);
    let luma = (77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8;
    luma < 115
}

fn invert_rgb_image(img: &CoreRgbaImage) -> CoreRgbaImage {
    let mut data = img.data.clone();
    for px in data.as_chunks_mut::<4>().0 {
        px[0] = 255 - px[0];
        px[1] = 255 - px[1];
        px[2] = 255 - px[2];
        px[3] = 255;
    }
    CoreRgbaImage {
        width: img.width,
        height: img.height,
        data,
    }
}

fn recognize_single_image_ocr(
    img: &CoreRgbaImage,
    exact_code_mode: bool,
) -> Vec<OCRLineObservation> {
    let prepared = OCRImagePreprocessor::prepare(img);
    let engine = shared_ocr_engine(exact_code_mode);

    let out = if is_dark_background(img) {
        let inverted = invert_rgb_image(&prepared.image);
        match engine.recognize_rgba_with_fallback(
            &inverted.data,
            inverted.width as usize,
            inverted.height as usize,
        ) {
            Ok(res) if !res.lines.is_empty() => res,
            _ => match engine.recognize_rgba_with_fallback(
                &prepared.image.data,
                prepared.image.width as usize,
                prepared.image.height as usize,
            ) {
                Ok(res) => res,
                Err(_) => return Vec::new(),
            },
        }
    } else {
        match engine.recognize_rgba_with_fallback(
            &prepared.image.data,
            prepared.image.width as usize,
            prepared.image.height as usize,
        ) {
            Ok(res) => res,
            Err(_) => return Vec::new(),
        }
    };

    let mut observations = Vec::with_capacity(out.lines.len());
    for line in out.lines {
        let text = OCRTextFormatter::sanitize_line(&line.text);
        if text.is_empty() {
            continue;
        }
        if text.chars().count() == 1 && line.avg_confidence < 28.0 {
            continue;
        }
        let vision_rect = top_left_to_vision_rect(line.rect);
        let mapped = prepared.map_box_back(vision_rect);
        observations.push(OCRLineObservation::new(mapped, text));
    }
    observations
}

fn run_barcodes_op(img: &CoreRgbaImage) -> Vec<DetectedBarcode> {
    let engine = MultiBarcodeEngine::new(BarcodeScanConfig::default());
    let Ok(out) = engine.scan_rgba(&img.data, img.width as usize, img.height as usize) else {
        return Vec::new();
    };
    let raw: Vec<DetectedBarcode> = out
        .items
        .into_iter()
        .map(|item| {
            DetectedBarcode::with_symbology(
                item.payload,
                top_left_to_vision_rect(item.rect),
                map_symbology(item.symbology),
            )
        })
        .collect();
    DetectedBarcode::deduplicated(&raw)
}

/// Dual-pass sensitive field detection (enhanced + original union with cross-occurrence
/// email echo propagation via `SensitiveTextDetector::detect_sensitive_rects_dual_pass`).
fn run_sensitive_boxes_op(img: &CoreRgbaImage) -> Vec<Rect> {
    let prepared = OCRImagePreprocessor::prepare(img);
    let engine = TesseractPipeEngine::new(TesseractConfig {
        exact_code_mode: true,
        psm: 3,
        dpi: Some(150),
        ..TesseractConfig::default()
    });

    let to_obs = |target: &CoreRgbaImage| -> Vec<OCRLineObservation> {
        let Ok(out) = engine.recognize_rgba(&target.data, target.width as usize, target.height as usize)
        else {
            return Vec::new();
        };
        out.lines
            .into_iter()
            .filter_map(|line| {
                let text = line.text.trim().to_string();
                (!text.is_empty())
                    .then(|| OCRLineObservation::new(top_left_to_vision_rect(line.rect), text))
            })
            .collect()
    };

    let enhanced_obs = to_obs(&prepared.image);
    let original_obs = to_obs(img);
    SensitiveTextDetector::detect_sensitive_rects_dual_pass(&original_obs, &enhanced_obs, |r| {
        prepared.map_box_back(r)
    })
}

/// Offline formula recognition:
/// 1. Tries pixel-level inline segmentation (`OCRFormulaLayout`) for crisp superscript/subscript digits.
/// 2. Falls back to spatial word-box LaTeX assembly (`FormulaSpatialAssembler` + `infer_latex_from_observations`).
fn run_formula_op(img: &CoreRgbaImage) -> Vec<OCRLineObservation> {
    if let Some(inline) = try_inline_formula_layout(img) {
        return vec![inline];
    }

    let prepared = OCRImagePreprocessor::prepare(img);
    let engine = TesseractPipeEngine::new(TesseractConfig {
        exact_code_mode: true,
        psm: 6,
        dpi: Some(150),
        ..TesseractConfig::default()
    });
    let Ok(out) = engine.recognize_rgba(
        &prepared.image.data,
        prepared.image.width as usize,
        prepared.image.height as usize,
    ) else {
        return Vec::new();
    };
    if out.words.is_empty() {
        return Vec::new();
    }

    let vision_words: Vec<OCRLineObservation> = out
        .words
        .iter()
        .map(|w| {
            let mapped = prepared.map_box_back(top_left_to_vision_rect(w.rect));
            OCRLineObservation::new(mapped, w.text.clone())
        })
        .collect();

    let mut latex = FormulaSpatialAssembler::assemble_latex(&vision_words);
    if latex.is_empty() {
        latex = infer_latex_from_observations(&out.words);
    }
    if latex.is_empty() {
        return Vec::new();
    }

    let mut min_x = 1.0f64;
    let mut min_y = 1.0f64;
    let mut max_x = 0.0f64;
    let mut max_y = 0.0f64;
    for w in &vision_words {
        min_x = min_x.min(w.rect.min_x());
        min_y = min_y.min(w.rect.min_y());
        max_x = max_x.max(w.rect.max_x());
        max_y = max_y.max(w.rect.max_y());
    }
    let union = Rect::new(
        min_x,
        min_y,
        (max_x - min_x).max(0.01),
        (max_y - min_y).max(0.01),
    );
    vec![OCRLineObservation::new(union, latex)]
}

fn try_inline_formula_layout(img: &CoreRgbaImage) -> Option<OCRLineObservation> {
    let layout = OCRFormulaLayout::analyze(img)?;
    let stem_img = layout.stem_image(img)?;

    let glyph_ocr = TesseractPipeEngine::new(TesseractConfig {
        exact_code_mode: true,
        psm: 8,
        dpi: Some(150),
        ..TesseractConfig::default()
    });
    let line_ocr = TesseractPipeEngine::new(TesseractConfig {
        exact_code_mode: true,
        psm: 7,
        dpi: Some(150),
        ..TesseractConfig::default()
    });

    let mut digits = Vec::with_capacity(layout.scripts.len());
    for mark in &layout.scripts {
        let glyph = layout.isolated_glyph(mark.rect, img)?;
        let out = glyph_ocr
            .recognize_rgba(&glyph.data, glyph.width as usize, glyph.height as usize)
            .ok()?;
        let text = out.plain_text().trim().to_string();
        if !(1..=4).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.push(text);
    }

    let prep_stem = OCRImagePreprocessor::prepare(&stem_img);
    let stem_out = line_ocr
        .recognize_rgba(
            &prep_stem.image.data,
            prep_stem.image.width as usize,
            prep_stem.image.height as usize,
        )
        .ok()?;
    let body = stem_out.plain_text();
    let digit_refs: Vec<&str> = digits.iter().map(String::as_str).collect();
    let latex = layout.applying(&digit_refs, &body)?;

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in layout.stems.iter().chain(layout.scripts.iter().map(|s| &s.rect)) {
        min_x = min_x.min(r.min_x());
        min_y = min_y.min(r.min_y());
        max_x = max_x.max(r.max_x());
        max_y = max_y.max(r.max_y());
    }
    let iw = img.width.max(1) as f64;
    let ih = img.height.max(1) as f64;
    let bounds_tl = Rect::new(min_x / iw, min_y / ih, (max_x - min_x) / iw, (max_y - min_y) / ih);
    Some(OCRLineObservation::new(top_left_to_vision_rect(bounds_tl), latex))
}

// ============================================================================
// Worker Main Loop (`--vision-worker`)
// ============================================================================

/// Runs the headless `--vision-worker` binary stdin/stdout loop and exits the process
/// cleanly with status `0` once idle for 25s (or `MSNIP_VISION_IDLE_SECS`) or on stdin EOF.
pub fn run_vision_worker_stdio_and_exit() -> ! {
    let code = run_vision_worker_stdio();
    std::process::exit(code);
}

/// Runs the binary `MSVW`/`MSVR` stdin/stdout worker loop, returning the process exit code (`0` on clean idle/EOF exit).
#[cfg(unix)]
pub fn run_vision_worker_stdio() -> i32 {
    ignore_sigpipe();

    // Duplicate stdout for binary responses and redirect fd 1 -> /dev/null so stray prints
    // from any library can never corrupt the binary MSVR frame stream.
    let resp_fd = unsafe { libc::dup(libc::STDOUT_FILENO) };
    if resp_fd < 0 {
        return 1;
    }
    unsafe {
        let dev_null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        if dev_null >= 0 {
            libc::dup2(dev_null, libc::STDOUT_FILENO);
            libc::close(dev_null);
        }
    }

    let idle_ms = resolve_worker_idle_timeout_ms() as i32;

    loop {
        if !pipe_io::wait_fd(libc::STDIN_FILENO, libc::POLLIN, idle_ms) {
            break;
        }
        let Some(hdr_bytes) =
            pipe_io::read_exact_fd(libc::STDIN_FILENO, VisionWorkerRequestHeader::BYTE_SIZE, 10_000)
        else {
            break;
        };
        let Some(header) = VisionWorkerRequestHeader::decode(&hdr_bytes) else {
            let err_frame = VisionWorkerResponse::encode_error_frame(1);
            let _ = pipe_io::write_all_fd(resp_fd, &err_frame, 5_000);
            break;
        };
        let Some(rgba) =
            pipe_io::read_exact_fd(libc::STDIN_FILENO, header.payload_length as usize, 15_000)
        else {
            break;
        };

        let response = execute_vision_request(header, rgba);
        let frame = response.encode_frame();
        if !pipe_io::write_all_fd(resp_fd, &frame, 10_000) {
            break;
        }
    }

    unsafe {
        libc::close(resp_fd);
    }
    0
}

#[cfg(not(unix))]
pub fn run_vision_worker_stdio() -> i32 {
    use std::io::{Read, Write};
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut hdr_buf = [0u8; VisionWorkerRequestHeader::BYTE_SIZE];
    while stdin.read_exact(&mut hdr_buf).is_ok() {
        let Some(header) = VisionWorkerRequestHeader::decode(&hdr_buf) else {
            let _ = stdout.write_all(&VisionWorkerResponse::encode_error_frame(1));
            let _ = stdout.flush();
            break;
        };
        let mut rgba = vec![0u8; header.payload_length as usize];
        if stdin.read_exact(&mut rgba).is_err() {
            break;
        }
        let frame = execute_vision_request(header, rgba).encode_frame();
        if stdout.write_all(&frame).is_err() || stdout.flush().is_err() {
            break;
        }
    }
    0
}

// ============================================================================
// Host Client (`VisionWorkerHost`)
// ============================================================================

/// Configuration for [`VisionWorkerHost`].
#[derive(Debug, Clone)]
pub struct VisionWorkerHostConfig {
    /// Path to the executable that implements `--vision-worker` (defaults to `current_exe()`).
    pub executable: Option<PathBuf>,
    /// Extra CLI arguments passed before `"--vision-worker"`.
    pub extra_args: Vec<String>,
    /// Optional environment overrides applied to spawned worker children (e.g. `MSNIP_VISION_IDLE_SECS`).
    pub env_overrides: Vec<(String, String)>,
    /// Whether to fall back to in-process execution if spawning or worker IPC fails.
    ///
    /// Defaults to `false` so the worker keeps its memory-isolation guarantee and failures are
    /// surfaced to the caller instead of silently blocking the UI process.
    pub allow_in_process_fallback: bool,
}

impl Default for VisionWorkerHostConfig {
    fn default() -> Self {
        Self {
            executable: None,
            extra_args: Vec::new(),
            env_overrides: Vec::new(),
            allow_in_process_fallback: false,
        }
    }
}

struct WorkerProcessState {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    worker_pid: Option<u32>,
    worker_warm: bool,
}

impl WorkerProcessState {
    fn new() -> Self {
        Self {
            child: None,
            stdin: None,
            stdout: None,
            worker_pid: None,
            worker_warm: false,
        }
    }

    fn is_running(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    self.teardown(false);
                    return false;
                }
            }
        }
        false
    }

    fn teardown(&mut self, force_kill: bool) {
        // Drop pipes first so a healthy worker sees immediate EOF on stdin.
        self.stdin.take();
        self.stdout.take();
        if let Some(mut child) = self.child.take() {
            let already_exited = matches!(child.try_wait(), Ok(Some(_)));
            if !already_exited {
                if force_kill {
                    let _ = child.kill();
                } else {
                    // Give EOF exit a tiny grace window, then force-kill to prevent zombies.
                    let deadline = Instant::now() + Duration::from_millis(80);
                    while Instant::now() < deadline {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    if !matches!(child.try_wait(), Ok(Some(_))) {
                        let _ = child.kill();
                    }
                }
                let _ = child.wait();
            }
        }
        self.worker_pid = None;
        self.worker_warm = false;
    }
}

impl Drop for WorkerProcessState {
    fn drop(&mut self) {
        self.teardown(true);
    }
}

enum SendOutcome {
    Ok(VisionWorkerResponse),
    TimedOut { timeout_ms: u32 },
    Failed(String),
}

/// Host-side manager for the isolated `--vision-worker` subprocess.
///
/// Features:
/// - Lazy on-demand spawning of `<executable> --vision-worker`
/// - Zero temp files: raw 8-bit sRGB RGBA transmitted over binary `MSVW`/`MSVR` pipes
/// - `VisionWorkerTimeouts` read deadlines with forced kill on hang
/// - Transparent respawn after 25s idle exit or worker crash
/// - Automatic kill-on-drop so no orphan workers ever linger
pub struct VisionWorkerHost {
    config: VisionWorkerHostConfig,
    state: Mutex<WorkerProcessState>,
}

impl Default for VisionWorkerHost {
    fn default() -> Self {
        Self::new(VisionWorkerHostConfig::default())
    }
}

impl VisionWorkerHost {
    pub fn new(config: VisionWorkerHostConfig) -> Self {
        #[cfg(unix)]
        ignore_sigpipe();
        Self {
            config,
            state: Mutex::new(WorkerProcessState::new()),
        }
    }

    pub fn config(&self) -> &VisionWorkerHostConfig {
        &self.config
    }

    /// Returns the active worker subprocess PID if currently running (reaping if already exited).
    pub fn current_worker_pid(&self) -> Option<u32> {
        let mut st = self.state.lock().ok()?;
        if st.is_running() {
            st.worker_pid
        } else {
            None
        }
    }

    /// Returns `true` if a `--vision-worker` subprocess is currently alive.
    pub fn is_worker_running(&self) -> bool {
        self.current_worker_pid().is_some()
    }

    /// Gracefully closes pipes and terminates any running worker subprocess.
    pub fn shutdown(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.teardown(false);
        }
    }

    /// Sends a binary vision request to `--vision-worker`, lazily spawning or transparently
    /// respawning after a 25s idle exit.
    pub fn request(
        &self,
        op: VisionWorkerOp,
        rgba: &[u8],
        width: u32,
        height: u32,
        exact_code_mode: bool,
        detect_barcodes: bool,
    ) -> Result<VisionWorkerResponse, BackendError> {
        if !VisionWorkerCodec::validate_rgba(width, height, rgba) {
            return Err(BackendError::InvalidImage(format!(
                "invalid RGBA payload: {}x{}, {} bytes",
                width,
                height,
                rgba.len()
            )));
        }

        let outcome = {
            let mut st = self
                .state
                .lock()
                .map_err(|_| BackendError::InvalidResponse("vision worker lock poisoned".into()))?;
            self.send_locked(&mut st, op, rgba, width, height, exact_code_mode, detect_barcodes)
        };

        match outcome {
            SendOutcome::Ok(resp) => Ok(resp),
            SendOutcome::TimedOut { timeout_ms } => {
                if self.config.allow_in_process_fallback {
                    if op == VisionWorkerOp::Barcodes {
                        return Ok(VisionWorkerResponse::default());
                    }
                    let hdr = VisionWorkerRequestHeader::new(
                        op,
                        exact_code_mode,
                        detect_barcodes,
                        width,
                        height,
                        rgba.len() as u32,
                    );
                    Ok(execute_vision_request(hdr, rgba.to_vec()))
                } else {
                    Err(BackendError::Timeout {
                        operation: format!("vision-worker op={op:?}"),
                        timeout_ms: timeout_ms as u64,
                    })
                }
            }
            SendOutcome::Failed(detail) => {
                if self.config.allow_in_process_fallback {
                    let hdr = VisionWorkerRequestHeader::new(
                        op,
                        exact_code_mode,
                        detect_barcodes,
                        width,
                        height,
                        rgba.len() as u32,
                    );
                    Ok(execute_vision_request(hdr, rgba.to_vec()))
                } else {
                    Err(BackendError::ProcessFailed {
                        program: "vision-worker".into(),
                        code: None,
                        stderr: detail,
                    })
                }
            }
        }
    }

    pub fn recognize_ocr(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
        exact_code_mode: bool,
        detect_barcodes: bool,
    ) -> Result<VisionWorkerResponse, BackendError> {
        self.request(
            VisionWorkerOp::Ocr,
            rgba,
            width,
            height,
            exact_code_mode,
            detect_barcodes,
        )
    }

    pub fn detect_barcodes(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Vec<DetectedBarcode>, BackendError> {
        let resp = self.request(VisionWorkerOp::Barcodes, rgba, width, height, false, true)?;
        Ok(resp.barcode_items)
    }

    pub fn detect_sensitive_boxes(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Vec<Rect>, BackendError> {
        let resp = self.request(
            VisionWorkerOp::SensitiveBoxes,
            rgba,
            width,
            height,
            true,
            false,
        )?;
        Ok(resp.sensitive_boxes)
    }

    pub fn recognize_formula(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<VisionWorkerResponse, BackendError> {
        self.request(VisionWorkerOp::Formula, rgba, width, height, true, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn send_locked(
        &self,
        st: &mut WorkerProcessState,
        op: VisionWorkerOp,
        rgba: &[u8],
        width: u32,
        height: u32,
        exact_code_mode: bool,
        detect_barcodes: bool,
    ) -> SendOutcome {
        let header = VisionWorkerRequestHeader::new(
            op,
            exact_code_mode,
            detect_barcodes,
            width,
            height,
            rgba.len() as u32,
        );
        let hdr_bytes = header.encode();

        let long_side = (width as usize).max(height as usize);
        let short_side = (width as usize).min(height as usize).max(1);
        let is_long_strip = long_side > short_side * OCRStripPlanner::MAX_ASPECT;

        let mut last_err = String::from("unknown");
        // Up to 2 attempts so a worker that just hit its 25s idle exit respawns seamlessly.
        for attempt in 0..2 {
            if let Err(e) = self.ensure_worker_locked(st) {
                return SendOutcome::Failed(e);
            }
            let read_timeout_ms =
                VisionWorkerTimeouts::read_timeout_ms(op, is_long_strip, st.worker_warm, false);

            let io_res = self.exchange_frame_locked(st, &hdr_bytes, rgba, read_timeout_ms as i32);
            match io_res {
                Ok(resp) => {
                    st.worker_warm = true;
                    return SendOutcome::Ok(resp);
                }
                Err(stage) => {
                    last_err = stage.clone();
                    let still_running = st.is_running();
                    let timed_out_running =
                        (stage == "read-header" || stage == "read-body") && still_running;
                    st.teardown(timed_out_running);

                    if timed_out_running {
                        return SendOutcome::TimedOut {
                            timeout_ms: read_timeout_ms,
                        };
                    }
                    if attempt == 0 && (stage == "pipe-write" || stage == "read-header") {
                        continue;
                    }
                }
            }
        }
        SendOutcome::Failed(last_err)
    }

    fn ensure_worker_locked(&self, st: &mut WorkerProcessState) -> Result<(), String> {
        if st.is_running() && st.stdin.is_some() && st.stdout.is_some() {
            return Ok(());
        }
        st.teardown(false);

        let exe = match &self.config.executable {
            Some(p) => p.clone(),
            None => std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?,
        };

        let mut cmd = Command::new(&exe);
        for arg in &self.config.extra_args {
            cmd.arg(arg);
        }
        cmd.arg("--vision-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in &self.config.env_overrides {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn `{}` --vision-worker failed: {e}", exe.display()))?;
        let pid = child.id();
        let stdin = child.stdin.take().ok_or("missing worker stdin pipe")?;
        let stdout = child.stdout.take().ok_or("missing worker stdout pipe")?;

        st.child = Some(child);
        st.stdin = Some(stdin);
        st.stdout = Some(stdout);
        st.worker_pid = Some(pid);
        st.worker_warm = false;
        Ok(())
    }

    #[cfg(unix)]
    fn exchange_frame_locked(
        &self,
        st: &mut WorkerProcessState,
        hdr_bytes: &[u8],
        rgba: &[u8],
        read_timeout_ms: i32,
    ) -> Result<VisionWorkerResponse, String> {
        use std::os::unix::io::AsRawFd;

        let in_fd = st.stdin.as_ref().ok_or("missing stdin")?.as_raw_fd();
        let out_fd = st.stdout.as_ref().ok_or("missing stdout")?.as_raw_fd();

        if !pipe_io::write_all_fd(in_fd, hdr_bytes, 5_000)
            || !pipe_io::write_all_fd(in_fd, rgba, 10_000)
        {
            return Err("pipe-write".into());
        }

        let Some(resp_hdr_bytes) = pipe_io::read_exact_fd(
            out_fd,
            VisionWorkerResponse::HEADER_BYTE_SIZE,
            read_timeout_ms,
        ) else {
            return Err("read-header".into());
        };
        let Some(resp_hdr) = VisionWorkerResponse::decode_header(&resp_hdr_bytes) else {
            return Err("decode-header".into());
        };
        if !resp_hdr.ok {
            return Err(format!("worker-error-status-{}", resp_hdr.status));
        }

        let Some(body) = pipe_io::read_exact_fd(out_fd, resp_hdr.payload_length, 10_000) else {
            return Err("read-body".into());
        };
        VisionWorkerResponse::decode_body(&body).ok_or_else(|| "decode-body".into())
    }

    #[cfg(not(unix))]
    fn exchange_frame_locked(
        &self,
        st: &mut WorkerProcessState,
        hdr_bytes: &[u8],
        rgba: &[u8],
        _read_timeout_ms: i32,
    ) -> Result<VisionWorkerResponse, String> {
        use std::io::{Read, Write};
        let stdin = st.stdin.as_mut().ok_or("missing stdin")?;
        let stdout = st.stdout.as_mut().ok_or("missing stdout")?;

        if stdin.write_all(hdr_bytes).is_err()
            || stdin.write_all(rgba).is_err()
            || stdin.flush().is_err()
        {
            return Err("pipe-write".into());
        }
        let mut resp_hdr_bytes = [0u8; VisionWorkerResponse::HEADER_BYTE_SIZE];
        if stdout.read_exact(&mut resp_hdr_bytes).is_err() {
            return Err("read-header".into());
        }
        let Some(resp_hdr) = VisionWorkerResponse::decode_header(&resp_hdr_bytes) else {
            return Err("decode-header".into());
        };
        if !resp_hdr.ok {
            return Err(format!("worker-error-status-{}", resp_hdr.status));
        }
        let mut body = vec![0u8; resp_hdr.payload_length];
        if stdout.read_exact(&mut body).is_err() {
            return Err("read-body".into());
        }
        VisionWorkerResponse::decode_body(&body).ok_or_else(|| "decode-body".into())
    }
}

#[cfg(unix)]
fn ignore_sigpipe() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    });
}

#[cfg(unix)]
mod pipe_io {
    use std::time::{Duration, Instant};

    pub fn wait_fd(fd: i32, events: i16, timeout_ms: i32) -> bool {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1) as u64);
        wait_fd_until(fd, events, deadline)
    }

    pub fn wait_fd_until(fd: i32, events: i16, deadline: Instant) -> bool {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remain_ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, remain_ms) };
            if ready > 0 {
                return true;
            }
            if ready < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
            }
            return false;
        }
    }

    pub fn write_all_fd(fd: i32, data: &[u8], timeout_ms: i32) -> bool {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1) as u64);
        let mut sent = 0usize;
        while sent < data.len() {
            if !wait_fd_until(fd, libc::POLLOUT, deadline) {
                return false;
            }
            let n = unsafe {
                libc::write(
                    fd,
                    data.as_ptr().add(sent) as *const libc::c_void,
                    data.len() - sent,
                )
            };
            if n > 0 {
                sent += n as usize;
            } else if n < 0 {
                let err = std::io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    Some(libc::EAGAIN) => continue,
                    _ => return false,
                }
            } else {
                return false;
            }
        }
        true
    }

    pub fn read_exact_fd(fd: i32, count: usize, timeout_ms: i32) -> Option<Vec<u8>> {
        if count == 0 {
            return Some(Vec::new());
        }
        let mut out = vec![0u8; count];
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1) as u64);
        let mut got = 0usize;
        while got < count {
            if !wait_fd_until(fd, libc::POLLIN, deadline) {
                return None;
            }
            let n = unsafe {
                libc::read(
                    fd,
                    out.as_mut_ptr().add(got) as *mut libc::c_void,
                    count - got,
                )
            };
            if n > 0 {
                got += n as usize;
            } else if n < 0 {
                let err = std::io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) | Some(libc::EAGAIN) => continue,
                    _ => return None,
                }
            } else {
                // EOF before receiving all expected bytes
                return None;
            }
        }
        Some(out)
    }
}
