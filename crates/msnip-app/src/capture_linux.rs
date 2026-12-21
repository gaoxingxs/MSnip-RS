//! Fast native Linux KDE Plasma Wayland screen capture via `org.kde.KWin.ScreenShot2` D-Bus.
//!
//! Captures the active monitor directly over an in-memory Unix pipe (~25–40ms for 2560×1440)
//! with zero external process spawning and zero temporary disk files. Falls back cleanly to
//! CLI capture (`spectacle` / `grim`) on non-KDE compositors.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;

use msnip_platform::CapturedFrame;
use nsh_platform_linux::gtk4::{
    gio::{self, prelude::*},
    glib,
};

pub fn register_linux_capture() {
    msnip_platform::register_native_capture_hook(capture_kwin_active_screen);
}

fn capture_kwin_active_screen() -> Option<CapturedFrame> {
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
    let params = (options, glib::variant::Handle(fd_idx)).to_variant();

    let result = bus.call_with_unix_fd_list_sync(
        Some("org.kde.KWin.ScreenShot2"),
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
        "CaptureActiveScreen",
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

    let rgba =
        msnip_platform::decode_qimage_to_rgba(raw, meta.width, meta.height, meta.stride, meta.format)
            .or_else(|| {
                log::warn!(
                    "Unsupported KWin ScreenShot2 QImage format {}; falling back to CLI",
                    meta.format
                );
                None
            })?;
    Some(CapturedFrame {
        width: meta.width,
        height: meta.height,
        scale_factor: meta.scale.max(1.0),
        rgba: Arc::from(rgba),
        source_label: if meta.screen.is_empty() {
            "KWin Wayland".into()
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
    scale: f64,
    screen: String,
}

fn parse_kwin_meta(dict: &glib::Variant) -> Option<KWinMeta> {
    let mut width: Option<usize> = None;
    let mut height: Option<usize> = None;
    let mut stride: Option<usize> = None;
    let mut format: Option<u32> = None;
    let mut scale: f64 = 1.0;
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
                    scale = s;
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
    fn kwin_dbus_capture_is_fast_when_available() {
        // Warm session bus once, then measure actual capture latency
        let _ = capture_kwin_active_screen();
        let t0 = std::time::Instant::now();
        if let Some(frame) = capture_kwin_active_screen() {
            let elapsed = t0.elapsed();
            assert!(frame.width > 0 && frame.height > 0);
            assert_eq!(frame.rgba.len(), frame.width * frame.height * 4);
            eprintln!(
                "KWin ScreenShot2 captured {}x{} ({}) in {:.1}ms",
                frame.width,
                frame.height,
                frame.source_label,
                elapsed.as_secs_f64() * 1000.0
            );
            assert!(
                elapsed.as_millis() < 150,
                "KWin D-Bus capture should complete well under 150ms, took {}ms",
                elapsed.as_millis()
            );
        }
    }
}
