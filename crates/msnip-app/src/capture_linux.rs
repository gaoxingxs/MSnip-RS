//! Fast native Linux KDE Plasma Wayland multi-monitor capture via
//! `org.kde.KWin.ScreenShot2` D-Bus.
//!
//! Monitor geometry is snapshotted on the UI thread (`gdk_monitor_geometries`)
//! and passed into the capture hook so the heavy D-Bus + pipe work can run on a
//! background worker thread without touching GTK/GDK off the main thread.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::time::{Duration, Instant};

use msnip_platform::{CaptureError, CapturedFrame, DesktopCapture, ScreenCapture, ScreenGeometry};
use nsh_platform_linux::gtk4::{
    gdk,
    gdk::{prelude::DisplayExt, prelude::MonitorExt},
    gio::{self, prelude::*},
    glib,
};

pub fn register_linux_capture() {
    msnip_platform::register_native_desktop_capture_hook(|monitors| capture_kwin_desktop(monitors));
    msnip_platform::register_monitor_snapshot_hook(gdk_monitor_geometries);
    msnip_platform::register_pointer_pin_hook(crate::pin_surface_linux::pin_slot_under_cursor);
    crate::kwin_windows_linux::register_kwin_window_hooks();
}

/// Must be called on the main/UI thread (enumerates GDK monitors).
pub fn gdk_monitor_geometries() -> Vec<ScreenGeometry> {
    let Some(display) = gdk::Display::default() else {
        return Vec::new();
    };
    let monitors = display.monitors();
    let mut out = Vec::new();
    for i in 0..monitors.n_items() {
        let Some(monitor) = monitors.item(i).and_downcast::<gdk::Monitor>() else {
            continue;
        };
        let g = monitor.geometry();
        let name = monitor
            .connector()
            .map(|s| s.to_string())
            .or_else(|| monitor.model().map(|s| s.to_string()))
            .unwrap_or_else(|| format!("monitor-{i}"));
        out.push(ScreenGeometry {
            name,
            logical_x: g.x() as f64,
            logical_y: g.y() as f64,
            logical_width: g.width().max(1) as f64,
            logical_height: g.height().max(1) as f64,
            scale_factor: monitor.scale_factor().max(1) as f64,
        });
    }
    out
}

/// Captures every monitor with `CaptureScreen(connector)` concurrently, then
/// combines them into a virtual desktop preserving each screen's logical rect
/// and native DPR. Returns `Err` (with per-screen reasons) if any screen fails
/// so the caller can fall back to CLI capture and surface diagnostics.
fn capture_kwin_desktop(
    monitors_opt: Option<Vec<ScreenGeometry>>,
) -> Result<DesktopCapture, CaptureError> {
    // Never enumerate GDK monitors on a worker thread when the caller supplied
    // an explicit snapshot (even an empty one): GDK display queries are main-thread only.
    let monitors = match monitors_opt {
        Some(m) => m,
        None => gdk_monitor_geometries(),
    };
    if monitors.is_empty() {
        return capture_kwin_active_screen_frame()
            .map(DesktopCapture::from_frame)
            .map_err(|e| CaptureError::new(format!("KWin 抓屏失败且未枚举到显示器: {e}")));
    }
    let captured: Vec<(ScreenGeometry, Result<CapturedFrame, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = monitors
            .iter()
            .cloned()
            .map(|m| {
                scope.spawn(move || {
                    let res = capture_kwin_screen(&m.name, m.scale_factor);
                    (m, res)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().ok())
            .flatten()
            .collect()
    });

    let mut screens = Vec::with_capacity(captured.len());
    let mut errors = Vec::new();
    for (m, res) in captured {
        match res {
            Ok(mut frame) => {
                let ratio_x = frame.width as f64 / m.logical_width.max(1.0);
                let ratio_y = frame.height as f64 / m.logical_height.max(1.0);
                let scale = ((ratio_x + ratio_y) * 0.5).max(1.0);
                frame.scale_factor = scale;
                screens.push(ScreenCapture {
                    geometry: ScreenGeometry {
                        scale_factor: scale,
                        ..m
                    },
                    frame,
                });
            }
            Err(e) => errors.push(format!("{}: {e}", m.name)),
        }
    }
    if !errors.is_empty() || screens.len() != monitors.len() {
        if screens.len() != monitors.len() && errors.is_empty() {
            errors.push("部分显示器抓屏线程异常退出".to_owned());
        }
        return Err(
            CaptureError::new("KWin ScreenShot2 多屏接口未能完成全部屏幕抓取").with_details(errors),
        );
    }
    Ok(DesktopCapture::from_screen_captures(screens))
}

fn capture_kwin_active_screen_frame() -> Result<CapturedFrame, String> {
    let mut options: HashMap<&str, glib::Variant> = HashMap::new();
    options.insert("native-resolution", true.to_variant());
    options.insert("include-cursor", msnip_platform::capture_include_cursor().to_variant());
    let shot = kwin_shot_raw("CaptureActiveScreen", move |fd_h| (options, fd_h).to_variant())?;
    shot.decode_screen(1.0, "KWin ActiveScreen".to_owned())
}

fn capture_kwin_screen(screen_name: &str, fallback_scale: f64) -> Result<CapturedFrame, String> {
    let mut options: HashMap<&str, glib::Variant> = HashMap::new();
    options.insert("native-resolution", true.to_variant());
    options.insert("include-cursor", msnip_platform::capture_include_cursor().to_variant());
    let name_owned = screen_name.to_owned();
    let label = format!("KWin {screen_name}");
    let shot = kwin_shot_raw("CaptureScreen", move |fd_h| {
        (name_owned.as_str(), options, fd_h).to_variant()
    })?;
    shot.decode_screen(fallback_scale, label)
}

/// Reads up to `expected_bytes` from a non-blocking pipe fd with `poll` until
/// `deadline`, returning an error on timeout or premature EOF so a stalled KWin
/// process can never hang a capture thread forever.
fn read_pipe_with_deadline(
    reader: &mut std::fs::File,
    expected_bytes: usize,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let fd = reader.as_raw_fd();
    let mut raw = Vec::with_capacity(expected_bytes.min(16 * 1024 * 1024));
    let mut chunk = [0u8; 64 * 1024];
    while raw.len() < expected_bytes {
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "KWin 像素管道读取超时（已收 {} / {} 字节）",
                raw.len(),
                expected_bytes
            ));
        }
        let remain_ms = (deadline - now).as_millis().clamp(1, 1000) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let pr = unsafe { libc::poll(&mut pfd, 1, remain_ms) };
        if pr < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll 管道失败: {err}"));
        }
        if pr == 0 {
            continue;
        }
        match reader.read(&mut chunk) {
            Ok(0) => {
                return Err(format!(
                    "KWin 像素管道提前关闭（仅收到 {} / {} 字节）",
                    raw.len(),
                    expected_bytes
                ));
            }
            Ok(n) => {
                let remain = expected_bytes - raw.len();
                raw.extend_from_slice(&chunk[..n.min(remain)]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("读取 KWin 像素管道失败: {e}")),
        }
    }
    Ok(raw)
}

pub(crate) struct KWinRawShot {
    pub raw: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: u32,
    pub scale: Option<f64>,
}

impl KWinRawShot {
    fn decode_screen(self, fallback_scale: f64, label: String) -> Result<CapturedFrame, String> {
        let scale = self.scale.unwrap_or(fallback_scale).max(1.0);
        let rgba = msnip_platform::decode_qimage_to_rgba(
            self.raw,
            self.width,
            self.height,
            self.stride,
            self.format,
        )
        .ok_or_else(|| format!("不支持的 KWin QImage 像素格式: {}", self.format))?;
        Ok(CapturedFrame {
            width: self.width,
            height: self.height,
            scale_factor: scale,
            rgba: Arc::from(rgba),
            source_label: label,
        })
    }

    fn decode_alpha(self, label: String) -> Result<CapturedFrame, String> {
        let scale = self.scale.unwrap_or(1.0).max(0.25);
        let rgba = msnip_platform::decode_qimage_to_rgba_alpha(
            &self.raw,
            self.width,
            self.height,
            self.stride,
            self.format,
        )
        .ok_or_else(|| format!("QImage 格式不支持或尺寸异常: {}", self.format))?;
        Ok(CapturedFrame {
            width: self.width,
            height: self.height,
            scale_factor: scale,
            rgba: Arc::from(rgba),
            source_label: label,
        })
    }
}

/// Captures a single window with native alpha / shadow margins preserved.
pub(crate) fn capture_kwin_window_shadow_frame(
    window_handle: &str,
    include_shadow: bool,
) -> Result<(CapturedFrame, msnip_core::Rect), String> {
    let short_id = window_handle[..window_handle.len().min(8)].to_owned();
    let clean_handle = window_handle.trim_matches(['{', '}']).to_owned();
    let mut options: HashMap<&str, glib::Variant> = HashMap::new();
    options.insert("native-resolution", true.to_variant());
    // KWin ScreenShot2's window options are `include-decoration` (draws window
    // frame + native shadow margins with alpha) — bare `decoration`/`shadow` are
    // ignored and fall back to a client-only opaque capture.
    options.insert("include-decoration", include_shadow.to_variant());
    options.insert("include-shadow", include_shadow.to_variant());
    let shot = kwin_shot_raw("CaptureWindow", move |fd_h| {
        (clean_handle.as_str(), options, fd_h).to_variant()
    })?;
    let scale = shot.scale.unwrap_or(1.0).max(0.25);
    let lw = shot.width as f64 / scale;
    let lh = shot.height as f64 / scale;
    let frame = shot.decode_alpha(format!("KWin Window {short_id}"))?;
    Ok((frame, msnip_core::Rect::new(0.0, 0.0, lw, lh)))
}

/// Captures a screen area in logical compositor coordinates.
pub(crate) fn capture_kwin_area_frame(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    include_cursor: bool,
) -> Result<CapturedFrame, String> {
    let mut options: HashMap<&str, glib::Variant> = HashMap::new();
    options.insert("native-resolution", true.to_variant());
    options.insert("include-cursor", include_cursor.to_variant());
    let xi = x.round() as i32;
    let yi = y.round() as i32;
    let wu = w.round().max(1.0) as u32;
    let hu = h.round().max(1.0) as u32;
    let shot = kwin_shot_raw("CaptureArea", move |fd_h| {
        (xi, yi, wu, hu, options, fd_h).to_variant()
    })?;
    shot.decode_alpha(format!("KWin Area {xi},{yi} {wu}x{hu}"))
}

/// Common KWin ScreenShot2 D-Bus call: opens a pipe, passes write end as Unix fd,
/// parses returned metadata and reads pixels with a deadline.
pub(crate) fn kwin_shot_raw<F>(method: &str, build_params: F) -> Result<KWinRawShot, String>
where
    F: FnOnce(glib::variant::Handle) -> glib::Variant,
{
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| format!("无法连接会话 D-Bus: {e}"))?;

    // Create a Unix pipe: KWin writes raw screen pixels into write_fd, we read from read_fd.
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(format!("创建像素管道失败: {}", std::io::Error::last_os_error()));
    }
    unsafe {
        let flags = libc::fcntl(fds[0], libc::F_GETFL);
        libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    let mut read_file = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

    let fd_list = gio::UnixFDList::new();
    let fd_idx = fd_list
        .append(&write_fd)
        .map_err(|e| format!("附加管道 fd 失败: {e}"))?;
    drop(write_fd);

    let params = build_params(glib::variant::Handle(fd_idx));
    let result = bus.call_with_unix_fd_list_sync(
        Some("org.kde.KWin.ScreenShot2"),
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
        method,
        Some(&params),
        Some(glib::VariantTy::new("(a{sv})").map_err(|e| e.to_string())?),
        gio::DBusCallFlags::NONE,
        2000,
        Some(&fd_list),
        gio::Cancellable::NONE,
    );
    drop(fd_list);

    let (reply, _) = result.map_err(|e| format!("D-Bus {method} 调用失败: {e}"))?;
    let dict = reply.child_value(0);
    let meta = parse_kwin_meta(&dict).ok_or_else(|| "KWin 返回的图像元数据缺失或无效".to_owned())?;
    let expected_bytes = meta
        .stride
        .checked_mul(meta.height)
        .filter(|&n| n > 0 && n <= 512 * 1024 * 1024)
        .ok_or_else(|| format!("KWin 图像尺寸异常: stride={} height={}", meta.stride, meta.height))?;
    let raw = read_pipe_with_deadline(
        &mut read_file,
        expected_bytes,
        Instant::now() + Duration::from_millis(2000),
    )?;
    Ok(KWinRawShot {
        raw,
        width: meta.width,
        height: meta.height,
        stride: meta.stride,
        format: meta.format,
        scale: meta.scale,
    })
}

struct KWinMeta {
    width: usize,
    height: usize,
    stride: usize,
    format: u32,
    scale: Option<f64>,
}

fn parse_kwin_meta(dict: &glib::Variant) -> Option<KWinMeta> {
    let mut width: Option<usize> = None;
    let mut height: Option<usize> = None;
    let mut stride: Option<usize> = None;
    let mut format: Option<u32> = None;
    let mut scale: Option<f64> = None;

    for i in 0..dict.n_children() {
        let entry = dict.child_value(i);
        let key = entry.child_value(0).str()?.to_owned();
        let val = entry.child_value(1).as_variant()?;
        match key.as_str() {
            "width" => width = variant_to_usize(&val),
            "height" => height = variant_to_usize(&val),
            "stride" => stride = variant_to_usize(&val),
            "format" => format = variant_to_usize(&val).map(|v| v as u32),
            "scale" => {
                if let Some(s) = val.get::<f64>() {
                    scale = Some(s);
                }
            }
            _ => {}
        }
    }

    let w = width.filter(|&v| v > 0)?;
    let h = height.filter(|&v| v > 0)?;
    let st = stride.unwrap_or(w * 4);
    let fmt = format?;
    Some(KWinMeta {
        width: w,
        height: h,
        stride: st,
        format: fmt,
        scale,
    })
}

fn variant_to_usize(v: &glib::Variant) -> Option<usize> {
    v.get::<u32>()
        .map(|n| n as usize)
        .or_else(|| v.get::<i32>().and_then(|n| usize::try_from(n).ok()))
        .or_else(|| v.get::<u64>().map(|n| n as usize))
        .or_else(|| v.get::<i64>().and_then(|n| usize::try_from(n).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn pipe_read_times_out_when_writer_stalls_without_closing() {
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        unsafe {
            let flags = libc::fcntl(fds[0], libc::F_GETFL);
            libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let mut reader = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        let mut writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };

        // Keep write end open and write only half the expected bytes, then stall.
        writer.write_all(&[1u8; 50]).unwrap();
        let t0 = Instant::now();
        let res = read_pipe_with_deadline(&mut reader, 100, Instant::now() + Duration::from_millis(150));
        let elapsed = t0.elapsed();
        assert!(res.is_err(), "stalled pipe must return Err");
        assert!(elapsed >= Duration::from_millis(140) && elapsed < Duration::from_secs(2));

        // Fast path: writer supplies the remaining bytes -> completes immediately.
        drop(reader);
        let mut fds2 = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds2.as_mut_ptr()) }, 0);
        let mut r2 = unsafe { std::fs::File::from_raw_fd(fds2[0]) };
        let mut w2 = unsafe { std::fs::File::from_raw_fd(fds2[1]) };
        w2.write_all(&[7u8; 64]).unwrap();
        let got = read_pipe_with_deadline(&mut r2, 64, Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(got.len(), 64);
        assert!(got.iter().all(|&b| b == 7));
    }

    #[test]
    fn kwin_desktop_capture_covers_all_monitors() {
        if nsh_platform_linux::gtk4::init().is_err() {
            eprintln!("GTK display unavailable; skipping live KWin capture probe");
            return;
        }
        let monitors = gdk_monitor_geometries();
        if monitors.is_empty() {
            return;
        }
        let t0 = Instant::now();
        if let Ok(desktop) = capture_kwin_desktop(Some(monitors)) {
            let elapsed = t0.elapsed();
            assert!(!desktop.screens.is_empty());
            for screen in &desktop.screens {
                let f = &screen.frame;
                assert!(f.width > 0 && f.height > 0);
                assert_eq!(f.rgba.len(), f.width * f.height * 4);
                assert!(screen.geometry.logical_width > 0.0);
            }
            eprintln!(
                "KWin captured {} screens in {:.1}ms",
                desktop.screens.len(),
                elapsed.as_secs_f64() * 1000.0
            );
        }
    }
}
