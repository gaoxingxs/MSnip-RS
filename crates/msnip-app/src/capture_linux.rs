//! Fast native Linux KDE Plasma Wayland multi-monitor capture via
//! `org.kde.KWin.ScreenShot2` D-Bus.
//!
//! Enumerates GDK monitors (logical geometry + DPR + connector name), then calls
//! `CaptureScreen(screen_name)` in parallel for each display over in-memory Unix
//! pipes. Each screen keeps its native pixels and its own DPR; the returned
//! `DesktopCapture` normalizes the union of logical screen rects to (0,0).

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

use msnip_platform::{CapturedFrame, DesktopCapture, ScreenCapture, ScreenGeometry};
use nsh_platform_linux::gtk4::{
    gdk,
    gdk::{prelude::DisplayExt, prelude::MonitorExt},
    gio::{self, prelude::*},
    glib,
};

pub fn register_linux_capture() {
    msnip_platform::register_native_desktop_capture_hook(capture_kwin_desktop);
}

#[derive(Debug, Clone)]
struct MonitorInfo {
    name: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
}

fn gdk_monitors() -> Vec<MonitorInfo> {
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
        out.push(MonitorInfo {
            name,
            x: g.x() as f64,
            y: g.y() as f64,
            width: g.width().max(1) as f64,
            height: g.height().max(1) as f64,
            scale: monitor.scale_factor().max(1) as f64,
        });
    }
    out
}

/// Captures every monitor with `CaptureScreen(connector)` concurrently, then
/// combines them into a virtual desktop preserving each screen's logical rect
/// and native DPR. Returns `None` if any screen fails so the caller can fall
/// back to CLI full-desktop capture.
fn capture_kwin_desktop() -> Option<DesktopCapture> {
    let monitors = gdk_monitors();
    if monitors.is_empty() {
        return capture_kwin_active_screen_frame().map(DesktopCapture::from_frame);
    }
    let captured: Vec<Option<(MonitorInfo, CapturedFrame)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = monitors
            .iter()
            .cloned()
            .map(|m| {
                scope.spawn(move || {
                    let frame = capture_kwin_screen(&m.name, m.scale);
                    (m, frame)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().ok().and_then(|(m, f)| f.map(|f| (m, f))))
            .collect()
    });
    if captured.iter().any(|c| c.is_none()) {
        return None;
    }
    let screens: Vec<ScreenCapture> = captured
        .into_iter()
        .flatten()
        .map(|(m, mut frame)| {
            // The overlay/NSH coordinate space is GDK logical; derive the real
            // pixels-per-point from the native frame so mixed/fractional DPI
            // desktops export at the exact density the overlays use.
            let ratio_x = frame.width as f64 / m.width.max(1.0);
            let ratio_y = frame.height as f64 / m.height.max(1.0);
            let scale = ((ratio_x + ratio_y) * 0.5).max(1.0);
            frame.scale_factor = scale;
            ScreenCapture {
                geometry: ScreenGeometry {
                    name: m.name,
                    logical_x: m.x,
                    logical_y: m.y,
                    logical_width: m.width,
                    logical_height: m.height,
                    scale_factor: scale,
                },
                frame,
            }
        })
        .collect();
    Some(DesktopCapture::from_screen_captures(screens))
}

fn capture_kwin_active_screen_frame() -> Option<CapturedFrame> {
    capture_kwin_call(
        "CaptureActiveScreen",
        None,
        1.0,
        String::from("KWin Wayland"),
    )
}

fn capture_kwin_screen(screen_name: &str, fallback_scale: f64) -> Option<CapturedFrame> {
    capture_kwin_call(
        "CaptureScreen",
        Some(screen_name),
        fallback_scale,
        format!("KWin {screen_name}"),
    )
}

fn capture_kwin_call(
    method: &str,
    screen_name: Option<&str>,
    fallback_scale: f64,
    source_label: String,
) -> Option<CapturedFrame> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;

    // Create a Unix pipe: KWin writes raw screen pixels into write_fd, we read from read_fd.
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    let read_file = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

    let fd_list = gio::UnixFDList::new();
    let fd_idx = fd_list.append(&write_fd).ok()?;
    // Close our copy of the write end right away; fd_list holds a dup until the D-Bus call returns.
    drop(write_fd);

    let mut options: HashMap<&str, glib::Variant> = HashMap::new();
    options.insert("native-resolution", true.to_variant());
    let params = match screen_name {
        Some(name) => (name, options, glib::variant::Handle(fd_idx)).to_variant(),
        None => (options, glib::variant::Handle(fd_idx)).to_variant(),
    };

    let result = bus.call_with_unix_fd_list_sync(
        Some("org.kde.KWin.ScreenShot2"),
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
        method,
        Some(&params),
        Some(glib::VariantTy::new("(a{sv})").ok()?),
        gio::DBusCallFlags::NONE,
        1500,
        Some(&fd_list),
        gio::Cancellable::NONE,
    );
    // Drop fd_list before draining read_file so the write end closes as soon as KWin finishes.
    drop(fd_list);

    let (reply, _) = result.ok()?;
    let dict = reply.child_value(0);
    let meta = parse_kwin_meta(&dict)?;

    let expected_bytes = meta.stride.checked_mul(meta.height)?;
    let mut raw = Vec::with_capacity(expected_bytes);
    let mut reader = read_file;
    reader.read_to_end(&mut raw).ok()?;
    if raw.len() < expected_bytes {
        return None;
    }

    let rgba = msnip_platform::decode_qimage_to_rgba(
        raw,
        meta.width,
        meta.height,
        meta.stride,
        meta.format,
    )
    .or_else(|| {
        log::warn!(
            "Unsupported KWin ScreenShot2 QImage format {}; falling back to CLI",
            meta.format
        );
        None
    })?;
    let scale = meta.scale.unwrap_or(fallback_scale).max(1.0);
    Some(CapturedFrame {
        width: meta.width,
        height: meta.height,
        scale_factor: scale,
        rgba: Arc::from(rgba),
        source_label: if meta.screen.is_empty() {
            source_label
        } else {
            format!("KWin {}", meta.screen)
        },
    })
}

struct KWinMeta {
    width: usize,
    height: usize,
    stride: usize,
    format: u32,
    scale: Option<f64>,
    screen: String,
}

fn parse_kwin_meta(dict: &glib::Variant) -> Option<KWinMeta> {
    let mut width: Option<usize> = None;
    let mut height: Option<usize> = None;
    let mut stride: Option<usize> = None;
    let mut format: Option<u32> = None;
    let mut scale: Option<f64> = None;
    let mut screen = String::new();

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
            "screen" => {
                if let Some(s) = val.str() {
                    screen = s.to_owned();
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
        screen,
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

    #[test]
    fn kwin_desktop_capture_covers_all_monitors() {
        let _ = nsh_platform_linux::gtk4::init();
        let _ = capture_kwin_desktop();
        let t0 = std::time::Instant::now();
        if let Some(desktop) = capture_kwin_desktop() {
            let elapsed = t0.elapsed();
            assert!(!desktop.screens.is_empty());
            for screen in &desktop.screens {
                let f = &screen.frame;
                assert!(f.width > 0 && f.height > 0);
                assert_eq!(f.rgba.len(), f.width * f.height * 4);
                assert!(screen.geometry.logical_width > 0.0);
                eprintln!(
                    "KWin ScreenShot2 captured {} screen(s): {} {}x{} logical {}x{} @{}x ({:.1}ms)",
                    desktop.screens.len(),
                    screen.geometry.name,
                    f.width,
                    f.height,
                    screen.geometry.logical_width,
                    screen.geometry.logical_height,
                    screen.geometry.scale_factor,
                    elapsed.as_secs_f64() * 1000.0
                );
            }
            eprintln!(
                "Desktop logical {}x{}",
                desktop.logical_width, desktop.logical_height
            );
            assert!(
                elapsed.as_millis() < 400,
                "multi-screen KWin D-Bus capture should stay under 400ms, took {}ms",
                elapsed.as_millis()
            );
        }
    }
}
