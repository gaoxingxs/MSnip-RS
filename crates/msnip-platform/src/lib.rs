//! Cross-platform OS capture, smart clipboard projection, atomic quick-save,
//! and desktop environment abstraction for MSnip-RS.

pub mod clipboard;
pub mod clipboard_read;
pub mod config_store;
pub mod history;
pub mod ipc;
pub mod ocr_backends;
pub mod save;
pub mod vision_worker;

use msnip_core::{PixelSampler, Rect, RgbSampler};
use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

type NativeCaptureHook = Box<dyn Fn() -> Option<CapturedFrame> + Send + Sync>;
type NativeDesktopCaptureHook = Box<
    dyn Fn(Option<Vec<ScreenGeometry>>) -> Result<DesktopCapture, CaptureError> + Send + Sync,
>;
type MonitorSnapshotHook = Box<dyn Fn() -> Vec<ScreenGeometry> + Send + Sync>;
type WindowListHook = Box<dyn Fn() -> Result<String, String> + Send + Sync>;
type WindowShadowCaptureHook =
    Box<dyn Fn(&str, bool) -> Result<(CapturedFrame, Rect), String> + Send + Sync>;
type AreaCaptureHook = Box<dyn Fn(f64, f64, f64, f64, bool) -> Result<CapturedFrame, String> + Send + Sync>;

static NATIVE_CAPTURE_HOOK: OnceLock<NativeCaptureHook> = OnceLock::new();
static NATIVE_DESKTOP_CAPTURE_HOOK: OnceLock<NativeDesktopCaptureHook> = OnceLock::new();
static MONITOR_SNAPSHOT_HOOK: OnceLock<MonitorSnapshotHook> = OnceLock::new();
static WINDOW_LIST_HOOK: OnceLock<WindowListHook> = OnceLock::new();
static WINDOW_SHADOW_HOOK: OnceLock<WindowShadowCaptureHook> = OnceLock::new();
static AREA_CAPTURE_HOOK: OnceLock<AreaCaptureHook> = OnceLock::new();
static CAPTURE_INCLUDE_CURSOR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Controls whether subsequent KWin screen/area captures include the mouse pointer.
pub fn set_capture_include_cursor(enabled: bool) {
    CAPTURE_INCLUDE_CURSOR.store(enabled, Ordering::Relaxed);
}

pub fn capture_include_cursor() -> bool {
    CAPTURE_INCLUDE_CURSOR.load(Ordering::Relaxed)
}

pub fn register_window_list_hook(
    hook: impl Fn() -> Result<String, String> + Send + Sync + 'static,
) {
    let _ = WINDOW_LIST_HOOK.set(Box::new(hook));
}

pub fn register_window_shadow_capture_hook(
    hook: impl Fn(&str, bool) -> Result<(CapturedFrame, Rect), String> + Send + Sync + 'static,
) {
    let _ = WINDOW_SHADOW_HOOK.set(Box::new(hook));
}

pub fn register_area_capture_hook(
    hook: impl Fn(f64, f64, f64, f64, bool) -> Result<CapturedFrame, String> + Send + Sync + 'static,
) {
    let _ = AREA_CAPTURE_HOOK.set(Box::new(hook));
}

/// Queries the OS window manager for visible application windows and the active
/// window id. Returns `(windows_topmost_first, active_window_id)`.
pub fn query_desktop_windows(
) -> Result<(Vec<msnip_core::window_tree::WindowInfo>, Option<String>), String> {
    let hook = WINDOW_LIST_HOOK
        .get()
        .ok_or_else(|| "当前平台未注册真实窗口列表后端".to_owned())?;
    let json = hook()?;
    msnip_core::window_tree::parse_windows_json(&json)
}

/// Captures one window independently via the compositor, preserving native
/// transparent shadow and alpha. Returns `(frame, logical placement rect)`.
pub fn capture_window_shadow_frame(
    window_handle: &str,
    include_shadow: bool,
) -> Result<(CapturedFrame, Rect), String> {
    let hook = WINDOW_SHADOW_HOOK
        .get()
        .ok_or_else(|| "当前平台未注册独立窗口截图后端".to_owned())?;
    hook(window_handle, include_shadow)
}

/// Captures a screen area in logical coordinates directly from the compositor.
pub fn capture_screen_area_frame(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    include_cursor: bool,
) -> Result<CapturedFrame, String> {
    let hook = AREA_CAPTURE_HOOK
        .get()
        .ok_or_else(|| "当前平台未注册区域直抓后端".to_owned())?;
    hook(x, y, w, h, include_cursor)
}

/// Serializes physical screen captures so overlapping hotkey/trigger calls never
/// fight over temporary files or competing external capture processes.
static CAPTURE_SERIAL_LOCK: Mutex<()> = Mutex::new(());

/// Registers a fast OS-native single-frame screen capture backend.
pub fn register_native_capture_hook(
    hook: impl Fn() -> Option<CapturedFrame> + Send + Sync + 'static,
) {
    let _ = NATIVE_CAPTURE_HOOK.set(Box::new(hook));
}

/// Registers a per-screen native capture backend (e.g. KWin ScreenShot2
/// `CaptureScreen(name)` for every monitor). Receives an optional monitor
/// geometry snapshot taken on the UI thread so GDK monitor enumeration never
/// runs on a background worker thread.
pub fn register_native_desktop_capture_hook(
    hook: impl Fn(Option<Vec<ScreenGeometry>>) -> Result<DesktopCapture, CaptureError>
    + Send
    + Sync
    + 'static,
) {
    let _ = NATIVE_DESKTOP_CAPTURE_HOOK.set(Box::new(hook));
}

/// Registers a main-thread monitor geometry provider (GDK monitors are not
/// thread-safe to enumerate off the UI thread).
pub fn register_monitor_snapshot_hook(
    hook: impl Fn() -> Vec<ScreenGeometry> + Send + Sync + 'static,
) {
    let _ = MONITOR_SNAPSHOT_HOOK.set(Box::new(hook));
}

/// Returns current monitor geometries. Must be called on the UI/main thread on
/// platforms whose display APIs are main-thread-only (GDK).
pub fn snapshot_monitors() -> Vec<ScreenGeometry> {
    MONITOR_SNAPSHOT_HOOK
        .get()
        .map(|h| h())
        .unwrap_or_default()
}

/// Explicit screen capture failure with environment guidance. Never carries a
/// synthetic/demo frame in place of real pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureError {
    pub reason: String,
    pub details: Vec<String>,
    pub hints: Vec<String>,
    pub install_command: String,
}

impl CaptureError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            details: Vec::new(),
            hints: default_capture_hints(),
            install_command: default_capture_install_command(),
        }
    }

    pub fn with_details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }

    /// Concise single-line summary for toast HUDs.
    pub fn short_message(&self) -> String {
        format!("抓屏失败：{}（已打开环境排障引导）", self.reason)
    }

    /// Full multi-line diagnostic + environment guidance text.
    pub fn guidance_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("抓屏失败原因：{}\n", self.reason));
        out.push_str(&format!(
            "运行环境：OS={} · Session={} · Desktop={}\n",
            std::env::consts::OS,
            std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into()),
            std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into()),
        ));
        if !self.details.is_empty() {
            out.push_str("\n各抓屏通道返回的错误：\n");
            for d in &self.details {
                out.push_str(&format!("  • {d}\n"));
            }
        }
        out.push_str("\n环境排查与解决建议：\n");
        for h in &self.hints {
            out.push_str(&format!("  • {h}\n"));
        }
        if !self.install_command.is_empty() {
            out.push_str(&format!("\n推荐安装抓屏工具命令：\n{}\n", self.install_command));
        }
        out
    }
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.guidance_text())
    }
}

impl std::error::Error for CaptureError {}

fn default_capture_hints() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let mut hints = Vec::new();
        if session.eq_ignore_ascii_case("wayland") || std::env::var_os("WAYLAND_DISPLAY").is_some() {
            hints.push(
                "当前为 Wayland 会话：Wayland 默认禁止应用直接读取屏幕像素，需通过合成器截图接口（KDE KWin / wlroots grim）或系统截图工具完成。".to_owned(),
            );
        }
        let d = desktop.to_ascii_uppercase();
        if d.contains("KDE") {
            hints.push(
                "检测到 KDE Plasma：KWin ScreenShot2 接口若被禁用或超时，可安装 kde-spectacle / spectacle 后重试，或确认 KWin 未被第三方组件卡死。"
                    .to_owned(),
            );
        } else if d.contains("GNOME") {
            hints.push(
                "检测到 GNOME：GNOME Wayland 不支持 grim；请安装 gnome-screenshot，或在系统设置中授予屏幕录制权限后重试。"
                    .to_owned(),
            );
        } else if session.eq_ignore_ascii_case("wayland") {
            hints.push(
                "若为 Sway/Hyprland/wlroots 系合成器，请安装 grim；其他合成器可尝试 spectacle。"
                    .to_owned(),
            );
        }
        hints.push(
            "若系统弹出「截图 / 屏幕录制」权限授权框，请点击允许；授权后若仍失败可注销重新登录。"
                .to_owned(),
        );
        hints.push(
            "也可用方式：切换到 X11 会话登录，或运行 `MSNIP_DEV_TOOLS=1` 后在开发者菜单打开合成测试场景做界面调试。"
                .to_owned(),
        );
        hints
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![
            "当前平台的原生抓屏后端尚未接入（目前仅 Linux 实现了原生抓屏与剪贴板）。".to_owned(),
            "macOS 可在「系统设置 → 隐私与安全性 → 屏幕录制」授权；Windows 需等待原生抓屏模块接入。"
                .to_owned(),
        ]
    }
}

#[cfg(target_os = "linux")]
fn default_capture_install_command() -> String {
    let os_rel = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let (family, _) = ocr_backends::detect_linux_distro_family_from_os_release(&os_rel);
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_uppercase();
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let pkg = if desktop.contains("KDE") {
        "spectacle"
    } else if desktop.contains("GNOME") {
        "gnome-screenshot"
    } else if session.eq_ignore_ascii_case("wayland") || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "grim"
    } else {
        "spectacle"
    };
    match family {
        "arch" => format!("sudo pacman -S {pkg}"),
        "debian" => format!("sudo apt update && sudo apt install -y {pkg}"),
        "fedora" => format!("sudo dnf install -y {pkg}"),
        "suse" => format!("sudo zypper install -y {pkg}"),
        _ => format!("# 请使用发行版包管理器安装 {pkg}"),
    }
}

#[cfg(not(target_os = "linux"))]
fn default_capture_install_command() -> String {
    String::new()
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
    binary_in_path, detect_ocr_install_guidance, install_packages_one_click,
    probe_ocr_dependency_guidance,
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
        PixelSampler::from_rgba(
            self.width,
            self.height,
            self.width * 4,
            Arc::clone(&self.rgba),
        )
    }
}

/// Logical geometry and native pixel density of one physical display.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenGeometry {
    pub name: String,
    /// Top-left corner in virtual-desktop logical coordinates (union origin at 0,0).
    pub logical_x: f64,
    pub logical_y: f64,
    pub logical_width: f64,
    pub logical_height: f64,
    /// Native device pixels per logical point.
    pub scale_factor: f64,
}

impl ScreenGeometry {
    pub fn logical_rect(&self) -> Rect {
        Rect::new(
            self.logical_x,
            self.logical_y,
            self.logical_width,
            self.logical_height,
        )
    }
}

/// One display's native-resolution capture plus its logical placement.
#[derive(Debug, Clone)]
pub struct ScreenCapture {
    pub geometry: ScreenGeometry,
    pub frame: CapturedFrame,
}

/// Virtual desktop composed of one native capture per display.
///
/// Selection/document coordinates live in the desktop's logical coordinate
/// space (0..logical_width, 0..logical_height). Mixed-DPI desktops keep each
/// display's own native frame and DPR; export picks an output scale from the
/// screens the selection intersects and samples each screen at its own density.
#[derive(Debug, Clone)]
pub struct DesktopCapture {
    pub screens: Vec<ScreenCapture>,
    pub logical_width: f64,
    pub logical_height: f64,
    pub source_label: String,
}

impl DesktopCapture {
    /// Normalizes screen rects so the virtual desktop union starts at (0,0).
    pub fn from_screen_captures(mut screens: Vec<ScreenCapture>) -> Self {
        let min_x = screens
            .iter()
            .map(|s| s.geometry.logical_x)
            .fold(f64::INFINITY, f64::min);
        let min_y = screens
            .iter()
            .map(|s| s.geometry.logical_y)
            .fold(f64::INFINITY, f64::min);
        let max_x = screens
            .iter()
            .map(|s| s.geometry.logical_x + s.geometry.logical_width)
            .fold(f64::NEG_INFINITY, f64::max);
        let max_y = screens
            .iter()
            .map(|s| s.geometry.logical_y + s.geometry.logical_height)
            .fold(f64::NEG_INFINITY, f64::max);
        if screens.is_empty() {
            return Self {
                screens: Vec::new(),
                logical_width: 1.0,
                logical_height: 1.0,
                source_label: "Empty Capture".into(),
            };
        }
        for s in &mut screens {
            s.geometry.logical_x -= min_x;
            s.geometry.logical_y -= min_y;
        }
        let logical_width = (max_x - min_x).max(1.0);
        let logical_height = (max_y - min_y).max(1.0);
        let source_label = if screens.len() == 1 {
            screens[0].frame.source_label.clone()
        } else {
            format!("Desktop {} screens", screens.len())
        };
        Self {
            screens,
            logical_width,
            logical_height,
            source_label,
        }
    }

    /// Wraps a single full-frame capture as a one-screen desktop.
    pub fn from_frame(frame: CapturedFrame) -> Self {
        let scale = frame.scale_factor.max(1.0);
        let lw = (frame.width as f64 / scale).max(1.0);
        let lh = (frame.height as f64 / scale).max(1.0);
        let name = frame.source_label.clone();
        let source_label = frame.source_label.clone();
        Self {
            screens: vec![ScreenCapture {
                geometry: ScreenGeometry {
                    name,
                    logical_x: 0.0,
                    logical_y: 0.0,
                    logical_width: lw,
                    logical_height: lh,
                    scale_factor: scale,
                },
                frame,
            }],
            logical_width: lw,
            logical_height: lh,
            source_label,
        }
    }

    pub fn bounds_logical(&self) -> Rect {
        Rect::new(0.0, 0.0, self.logical_width, self.logical_height)
    }

    pub fn max_scale(&self) -> f64 {
        self.screens
            .iter()
            .map(|s| s.geometry.scale_factor)
            .fold(1.0, f64::max)
            .max(1.0)
    }

    pub fn screen_rect(&self, index: usize) -> Option<Rect> {
        self.screens.get(index).map(|s| s.geometry.logical_rect())
    }

    pub fn screen_index_at_logical(&self, x: f64, y: f64) -> Option<usize> {
        self.screens.iter().position(|s| {
            let r = s.geometry.logical_rect();
            r.contains_point(msnip_core::Point::new(x, y))
        })
    }

    /// Output pixels per logical point for exporting `selection`: the highest
    /// DPR among screens the selection actually intersects.
    pub fn export_scale_for(&self, selection: Rect) -> f64 {
        let mut best: Option<f64> = None;
        for s in &self.screens {
            let r = s.geometry.logical_rect();
            if let Some(inter) = r.intersection(selection)
                && inter.width > 0.5
                && inter.height > 0.5
            {
                let scale = s.geometry.scale_factor.max(1.0);
                best = Some(best.map_or(scale, |b| b.max(scale)));
            }
        }
        best.unwrap_or_else(|| self.max_scale())
    }

    /// Builds a sampler over the virtual desktop at `scale` pixels per logical point.
    pub fn sampler(self: &Arc<Self>, scale: f64) -> DesktopSampler {
        DesktopSampler {
            desktop: Arc::clone(self),
            scale: scale.max(0.1),
        }
    }
}

/// Zero-allocation sampler mapping scaled virtual-desktop coordinates onto
/// each screen's native frame at that screen's own DPR.
#[derive(Debug, Clone)]
pub struct DesktopSampler {
    desktop: Arc<DesktopCapture>,
    scale: f64,
}

impl DesktopSampler {
    pub fn scale(&self) -> f64 {
        self.scale
    }

    pub fn desktop(&self) -> &Arc<DesktopCapture> {
        &self.desktop
    }
}

impl RgbSampler for DesktopSampler {
    fn sample_rgb(&self, px: i32, py: i32) -> (i32, i32, i32) {
        if self.desktop.screens.is_empty() {
            return (128, 128, 128);
        }
        let lx = (px as f64 + 0.5) / self.scale;
        let ly = (py as f64 + 0.5) / self.scale;
        let screen = self
            .desktop
            .screens
            .iter()
            .find(|s| {
                s.geometry
                    .logical_rect()
                    .contains_point(msnip_core::Point::new(lx, ly))
            })
            .or_else(|| {
                // Outside all screens (gaps of an irregular layout): nearest screen edge.
                self.desktop.screens.iter().min_by(|a, b| {
                    let da = distance_to_rect(a.geometry.logical_rect(), lx, ly);
                    let db = distance_to_rect(b.geometry.logical_rect(), lx, ly);
                    da.total_cmp(&db)
                })
            });
        let Some(screen) = screen else {
            return (0, 0, 0);
        };
        let g = &screen.geometry;
        let r = g.logical_rect();
        if !r.contains_point(msnip_core::Point::new(lx, ly)) {
            return (0, 0, 0);
        }
        let f = &screen.frame;
        if f.width == 0 || f.height == 0 {
            return (0, 0, 0);
        }
        let nx = (((lx - g.logical_x) / g.logical_width.max(0.001)) * f.width as f64)
            .floor()
            .clamp(0.0, (f.width - 1) as f64) as usize;
        let ny = (((ly - g.logical_y) / g.logical_height.max(0.001)) * f.height as f64)
            .floor()
            .clamp(0.0, (f.height - 1) as f64) as usize;
        let off = (ny * f.width + nx) * 4;
        if off + 3 < f.rgba.len() {
            (
                f.rgba[off] as i32,
                f.rgba[off + 1] as i32,
                f.rgba[off + 2] as i32,
            )
        } else {
            (128, 128, 128)
        }
    }

    fn width(&self) -> usize {
        (self.desktop.logical_width * self.scale).round().max(1.0) as usize
    }

    fn height(&self) -> usize {
        (self.desktop.logical_height * self.scale).round().max(1.0) as usize
    }
}

fn distance_to_rect(r: Rect, x: f64, y: f64) -> f64 {
    let dx = if x < r.min_x() {
        r.min_x() - x
    } else if x > r.max_x() {
        x - r.max_x()
    } else {
        0.0
    };
    let dy = if y < r.min_y() {
        r.min_y() - y
    } else if y > r.max_y() {
        y - r.max_y()
    } else {
        0.0
    };
    dx.hypot(dy)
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
        let desktop_name =
            std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into());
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

fn frame_is_valid(frame: &CapturedFrame) -> bool {
    frame.width > 0
        && frame.height > 0
        && frame
            .width
            .checked_mul(frame.height)
            .and_then(|n| n.checked_mul(4))
            .is_some_and(|need| frame.rgba.len() >= need)
}

/// Captures the current screen into an RGBA buffer, returning explicit guidance
/// on failure. Never silently substitutes a synthetic demo scene.
pub fn capture_primary_screen() -> Result<CapturedFrame, CaptureError> {
    let _serial = CAPTURE_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hook) = NATIVE_CAPTURE_HOOK.get()
        && let Some(frame) = hook()
        && frame_is_valid(&frame)
    {
        return Ok(frame);
    }
    #[cfg(target_os = "linux")]
    {
        return try_linux_cli_capture(None)
            .and_then(|desktop| {
                desktop
                    .screens
                    .into_iter()
                    .next()
                    .map(|sc| sc.frame)
                    .ok_or_else(|| vec!["抓屏结果不含显示器帧".to_owned()])
            })
            .map_err(|errs| {
                CaptureError::new("主屏原生抓屏与命令行抓屏工具均失败").with_details(errs)
            });
    }
    #[allow(unreachable_code)]
    Err(CaptureError::new("当前平台未接入原生抓屏后端"))
}

type PointerPinHook = Box<dyn Fn() -> Option<usize> + Send + Sync>;
static POINTER_PIN_HOOK: OnceLock<PointerPinHook> = OnceLock::new();

/// Registers a platform hook returning the pin slot index directly under the
/// mouse pointer (used by the global click-through toggle shortcut).
pub fn register_pointer_pin_hook(hook: impl Fn() -> Option<usize> + Send + Sync + 'static) {
    let _ = POINTER_PIN_HOOK.set(Box::new(hook));
}

/// Returns the slot of the interactive pin under the pointer, if known.
pub fn pin_slot_under_pointer() -> Option<usize> {
    POINTER_PIN_HOOK.get().and_then(|h| h())
}

/// Captures every display into a virtual desktop on the calling thread. Callers
/// on the UI thread must dispatch this to a worker thread (`blocking`) and pass
/// a monitor snapshot from `snapshot_monitors()`.
pub fn capture_desktop() -> Result<DesktopCapture, CaptureError> {
    capture_desktop_with_monitors(None)
}

/// Captures every display into a virtual desktop with an optional UI-thread
/// monitor geometry snapshot (used for logical coordinate mapping on background
/// threads without touching GDK off the main thread).
pub fn capture_desktop_with_monitors(
    monitors: Option<Vec<ScreenGeometry>>,
) -> Result<DesktopCapture, CaptureError> {
    let _serial = CAPTURE_SERIAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut failures = Vec::new();

    if let Some(hook) = NATIVE_DESKTOP_CAPTURE_HOOK.get() {
        match hook(monitors.clone()) {
            Ok(desktop)
                if !desktop.screens.is_empty()
                    && desktop.screens.iter().all(|s| frame_is_valid(&s.frame)) =>
            {
                return Ok(desktop);
            }
            Ok(_) => failures.push("原生多屏抓屏钩子返回了空屏幕或无效像素缓冲".to_owned()),
            Err(err) => failures.push(format!("原生抓屏钩子：{}", err.reason)),
        }
    }
    if let Some(hook) = NATIVE_CAPTURE_HOOK.get()
        && let Some(frame) = hook()
        && frame_is_valid(&frame)
    {
        return Ok(DesktopCapture::from_frame(frame));
    }
    #[cfg(target_os = "linux")]
    {
        match try_linux_cli_capture(monitors.as_deref()) {
            Ok(desktop) => return Ok(desktop),
            Err(errs) => failures.extend(errs),
        }
        return Err(
            CaptureError::new("所有系统抓屏方式均失败，未生成任何画面").with_details(failures),
        );
    }
    #[cfg(not(target_os = "linux"))]
    Err(CaptureError::new("当前平台尚未接入原生抓屏后端（仅 Linux 已接通）"))
}

/// Runs an external command with a hard timeout, draining stderr on a helper
/// thread (so a chatty process never deadlocks on a full pipe buffer) and killing
/// the child on timeout. Returns `(exit_code, trimmed_stderr)`.
fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<(Option<i32>, String), String> {
    #[cfg(unix)]
    use std::os::unix::process::CommandExt as _;

    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Isolate in a process group so timeout termination also reaches forked
    // grandchildren instead of leaving them behind.
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 {program}: {e}"))?;

    let kill_tree = |child: &mut std::process::Child| {
        #[cfg(unix)]
        unsafe {
            libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    };

    let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let stderr_reader = child.stderr.take().map(|mut stderr_pipe| {
        let sink = Arc::clone(&stderr_buf);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 2048];
            loop {
                match stderr_pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut guard) = sink.lock() {
                            let remain = 8192usize.saturating_sub(guard.len());
                            if remain > 0 {
                                guard.extend_from_slice(&chunk[..n.min(remain)]);
                            }
                        }
                    }
                }
            }
            let _ = done_tx.send(());
        })
    });

    let deadline = Instant::now() + timeout;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.code()),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    kill_tree(&mut child);
                    break Err(format!(
                        "{program} 执行超时（超过 {}ms），已终止进程",
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(15).min(deadline.saturating_duration_since(now)));
            }
            Err(e) => {
                kill_tree(&mut child);
                break Err(format!("等待 {program} 退出失败: {e}"));
            }
        }
    };

    // Never block indefinitely on `join()`: a surviving descendant may still hold
    // the stderr write end open even after the direct child exits. Give the reader
    // a brief grace period to drain and finish, otherwise detach it.
    if let Some(handle) = stderr_reader {
        if done_rx.recv_timeout(Duration::from_millis(200)).is_ok() {
            let _ = handle.join();
        }
    }
    let stderr = stderr_buf
        .lock()
        .map(|g| String::from_utf8_lossy(&g).trim().to_string())
        .unwrap_or_default();
    exit_code.map(|code| (code, stderr))
}

#[cfg(target_os = "linux")]
struct TempCapturePath(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Drop for TempCapturePath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(target_os = "linux")]
fn try_linux_cli_capture(
    monitors: Option<&[ScreenGeometry]>,
) -> Result<DesktopCapture, Vec<String>> {
    static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp_ppm = TempCapturePath(
        std::env::temp_dir().join(format!("msnip-cap-{}-{id}.ppm", std::process::id())),
    );
    let tmp_png = TempCapturePath(
        std::env::temp_dir().join(format!("msnip-cap-{}-{id}.png", std::process::id())),
    );
    let ppm_str = tmp_ppm.0.to_string_lossy().to_string();
    let png_str = tmp_png.0.to_string_lossy().to_string();

    let overall_deadline = Instant::now() + Duration::from_secs(5);
    let mut errors: Vec<String> = Vec::new();

    // (binary, args, is_ppm, timeout_ms)
    let candidates: Vec<(&str, Vec<&str>, bool, u64)> = vec![
        ("spectacle", vec!["-b", "-n", "-m", "-o", &ppm_str], true, 2500),
        ("spectacle", vec!["-b", "-n", "-m", "-o", &png_str], false, 2500),
        ("spectacle", vec!["-b", "-n", "-f", "-o", &png_str], false, 2500),
        ("grim", vec![&png_str], false, 2000),
        ("gnome-screenshot", vec!["-f", &png_str], false, 2500),
    ];

    let mut timed_out_bins: Vec<&str> = Vec::new();
    for (bin, args, is_ppm, budget_ms) in candidates {
        if timed_out_bins.contains(&bin) {
            continue;
        }
        let now = Instant::now();
        if now >= overall_deadline {
            errors.push("CLI 抓屏总预算超时（5s），已停止继续尝试外部命令".to_owned());
            break;
        }
        let budget = Duration::from_millis(budget_ms)
            .min(overall_deadline.saturating_duration_since(now));
        let path = if is_ppm { &tmp_ppm.0 } else { &tmp_png.0 };
        let _ = std::fs::remove_file(path);

        match run_command_with_timeout(bin, &args, budget) {
            Ok((Some(0), stderr)) => {
                let decoded = if is_ppm {
                    decode_ppm_rgba(path, bin)
                } else {
                    decode_png_rgba(path, bin)
                };
                if let Some(mut frame) = decoded.filter(frame_is_valid) {
                    // Map CLI pixels onto the UI-thread snapshot's logical geometry
                    // when there is a single display so HiDPI logical coords match overlays.
                    let desktop = if let Some(m) =
                        monitors.and_then(|ms| (ms.len() == 1).then(|| &ms[0]))
                            .filter(|m| m.logical_width > 1.0)
                    {
                        let scale = (frame.width as f64 / m.logical_width).max(1.0);
                        frame.scale_factor = scale;
                        DesktopCapture::from_screen_captures(vec![ScreenCapture {
                            geometry: m.clone(),
                            frame,
                        }])
                    } else {
                        DesktopCapture::from_frame(frame)
                    };
                    return Ok(desktop);
                }
                errors.push(format!(
                    "{bin} 退出码为 0，但输出文件缺失或解码失败{}",
                    if stderr.is_empty() {
                        String::new()
                    } else {
                        format!("（stderr: {stderr}）")
                    }
                ));
            }
            Ok((code, stderr)) => {
                errors.push(format!(
                    "{bin} 退出码 {:?}{}",
                    code,
                    if stderr.is_empty() {
                        String::new()
                    } else {
                        format!(": {stderr}")
                    }
                ));
            }
            Err(err) => {
                if err.contains("超时") {
                    timed_out_bins.push(bin);
                }
                errors.push(err);
            }
        }
    }
    Err(errors)
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn cli_timeout_kills_sleeping_process_and_reports_exit_codes() {
        let t0 = Instant::now();
        let err = run_command_with_timeout("/bin/sh", &["-c", "sleep 5"], Duration::from_millis(200))
            .expect_err("sleeping process must time out");
        assert!(t0.elapsed() < Duration::from_secs(2), "timeout took too long: {:?}", t0.elapsed());
        assert!(err.contains("超时"), "unexpected timeout message: {err}");

        let (code, stderr) = run_command_with_timeout(
            "/bin/sh",
            &["-c", "echo boom-err >&2; exit 7"],
            Duration::from_secs(2),
        )
        .expect("sh should spawn");
        assert_eq!(code, Some(7));
        assert!(stderr.contains("boom-err"));

        let missing = run_command_with_timeout(
            "/nonexistent/msnip-capture-binary",
            &[],
            Duration::from_millis(200),
        );
        assert!(missing.is_err());
    }

    #[test]
    fn cli_timeout_is_not_extended_by_grandchild_holding_stderr() {
        // Compound shell command forks rather than exec'ing `sleep`; a background
        // child also survives normal parent exit while inheriting stderr.
        let t0 = Instant::now();
        let err = run_command_with_timeout(
            "/bin/sh",
            &["-c", "sleep 5; echo done"],
            Duration::from_millis(200),
        )
        .expect_err("compound sleep must time out");
        assert!(t0.elapsed() < Duration::from_secs(2), "timeout blocked on reader: {:?}", t0.elapsed());
        assert!(err.contains("超时"));

        let t1 = Instant::now();
        let (code, _) = run_command_with_timeout(
            "/bin/sh",
            &["-c", "sleep 3 & exit 0"],
            Duration::from_secs(2),
        )
        .expect("shell spawns");
        assert_eq!(code, Some(0));
        assert!(t1.elapsed() < Duration::from_secs(2), "normal exit blocked on stderr EOF: {:?}", t1.elapsed());
    }

    #[test]
    fn capture_error_never_contains_synthetic_scene_and_has_guidance() {
        let err = CaptureError::new("测试抓屏失败").with_details(vec!["detail-a".into()]);
        let text = err.guidance_text();
        assert!(text.contains("detail-a"));
        assert!(err.short_message().contains("测试抓屏失败"));
        assert!(!text.contains("Synthetic High-DPI Scene"));
    }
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
    let w: usize = std::str::from_utf8(next_token(&mut i)?)
        .ok()?
        .parse()
        .ok()?;
    let h: usize = std::str::from_utf8(next_token(&mut i)?)
        .ok()?
        .parse()
        .ok()?;
    let maxval: usize = std::str::from_utf8(next_token(&mut i)?)
        .ok()?
        .parse()
        .ok()?;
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

/// QImage decoder that preserves alpha (including transparent window shadows)
/// and un-premultiplies premultiplied formats (`RGBA8888_Premultiplied` = 18,
/// `ARGB32_Premultiplied` = 6) into straight RGBA8.
pub fn decode_qimage_to_rgba_alpha(
    raw: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    qt_format: u32,
) -> Option<Vec<u8>> {
    let row_rgba = width.checked_mul(4)?;
    let total = row_rgba.checked_mul(height)?;
    if stride < row_rgba || raw.len() < stride.checked_mul(height)? {
        return None;
    }
    let mut out = vec![0u8; total];
    for y in 0..height {
        let src = &raw[y * stride..y * stride + row_rgba];
        let dst = &mut out[y * row_rgba..(y + 1) * row_rgba];
        match qt_format {
            16 | 17 | 18 => {
                dst.copy_from_slice(src);
                if qt_format == 16 {
                    for px in dst.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                } else if qt_format == 18 {
                    unpremultiply_rows_inplace(dst);
                }
            }
            4 | 5 | 6 => {
                for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = if qt_format == 4 { 255 } else { s[3] };
                }
                if qt_format == 6 {
                    unpremultiply_rows_inplace(dst);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn unpremultiply_rows_inplace(buf: &mut [u8]) {
    for px in buf.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let af = a as f32;
            for c in &mut px[..3] {
                *c = ((*c as f32 * 255.0 / af).round()).clamp(0.0, 255.0) as u8;
            }
        }
    }
}

#[cfg(test)]
mod qimage_alpha_tests {
    use super::decode_qimage_to_rgba_alpha;

    #[test]
    fn premultiplied_rgba8888_unpremultiplies_and_keeps_shadow_alpha() {
        // Semi-transparent shadow pixel: premultiplied (64, 32, 16, 128) -> straight (127, 63, 32, 128)
        let raw = vec![
            64, 32, 16, 128, // shadow
            10, 20, 30, 255, // opaque
            0, 0, 0, 0, // fully transparent shadow margin
            0, 0, 0, 0,
        ];
        let out = decode_qimage_to_rgba_alpha(&raw, 2, 2, 8, 18).unwrap();
        assert_eq!(&out[0..4], &[128, 64, 32, 128]);
        assert_eq!(&out[4..8], &[10, 20, 30, 255]);
        assert_eq!(&out[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn stride_padding_is_respected_and_rgb32_forces_opaque() {
        let raw = vec![255, 0, 0, 0, 1, 2, 3, 99]; // stride 8 for 1 pixel (BGRA)
        let out = decode_qimage_to_rgba_alpha(&raw, 1, 1, 8, 4).unwrap();
        assert_eq!(out, vec![0, 0, 255, 255]);
        let argb_pre = vec![64, 32, 16, 128, 0, 0, 0, 0]; // B=64, G=32, R=16, A=128
        let out2 = decode_qimage_to_rgba_alpha(&argb_pre, 1, 1, 8, 6).unwrap();
        assert_eq!(out2[3], 128);
        assert!((out2[0] as i32 - 32).abs() <= 1); // R un-premultiplied: 16*255/128 = 31.875
        assert!((out2[2] as i32 - 127).abs() <= 1); // B un-premultiplied: 64*255/128 = 127.5
    }
}
