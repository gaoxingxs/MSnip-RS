//! Native Linux GTK 4 / Wayland multi-MIME clipboard backend (`gdk::ContentProvider::new_union`).
//!
//! Zero external CLI dependencies (`wl-copy`/`xclip` not required):
//! - `ImageOnly`: `image/png`
//! - `ImageAndFileUrl`: `image/png` + `text/uri-list` (Dolphin / Nautilus paste)
//! - `TerminalImageAndPath`: `image/png` + `text/uri-list` + `text/plain;charset=utf-8` (Konsole / Ghostty / Kitty)

#![cfg(target_os = "linux")]

use msnip_platform::ClipboardPayload;
use nsh_platform_linux::gtk4::{gdk, glib, prelude::*};

pub fn register_linux_clipboard() {
    msnip_platform::register_native_clipboard_hook(|payload: &ClipboardPayload| {
        let Some(display) = gdk::Display::default() else {
            return Err("no active GDK display".into());
        };
        let clipboard = display.clipboard();
        let mut providers: Vec<gdk::ContentProvider> = Vec::with_capacity(3);

        if let Some(ref png) = payload.png_bytes {
            let bytes = glib::Bytes::from(png.as_slice());
            providers.push(gdk::ContentProvider::for_bytes("image/png", &bytes));
        }
        if let Some(ref path) = payload.file_path {
            let uri_list = format!("file://{}\r\n", path.to_string_lossy());
            let bytes = glib::Bytes::from(uri_list.as_bytes());
            providers.push(gdk::ContentProvider::for_bytes("text/uri-list", &bytes));
        }
        if let Some(ref txt) = payload.text {
            let bytes = glib::Bytes::from(txt.as_bytes());
            providers.push(gdk::ContentProvider::for_bytes(
                "text/plain;charset=utf-8",
                &bytes,
            ));
        }

        if providers.is_empty() {
            return Err("empty clipboard payload".into());
        }
        let provider = if providers.len() == 1 {
            providers.pop().unwrap()
        } else {
            gdk::ContentProvider::new_union(&providers)
        };
        clipboard
            .set_content(Some(&provider))
            .map_err(|e| format!("gdk clipboard set_content failed: {e}"))?;
        // Roundtrip with the Wayland compositor so wl_data_device.set_selection is
        // committed before the capture overlay window unmaps.
        display.sync();
        Ok(())
    });
}
