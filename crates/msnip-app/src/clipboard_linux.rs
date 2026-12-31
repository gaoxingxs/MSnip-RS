//! Native Linux GTK 4 / Wayland multi-MIME clipboard backend:
//! - Writer (`gdk::ContentProvider::new_union`): image/png, text/uri-list,
//!   text/plain;charset=utf-8 — thread-safe via main-context dispatch.
//! - Reader for F3 paste-to-pin (`ClipboardContent`): image files (`text/uri-list`),
//!   clipboard image texture, color/plain text, and `text/html` rich text.

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::Duration;

use msnip_platform::ClipboardPayload;
use msnip_platform::clipboard_read::{ClipboardContent, ClipboardReadCallback, parse_uri_list};
use nsh_platform_linux::gtk4::{gdk, gio, glib, prelude::*};

pub fn register_linux_clipboard() {
    msnip_platform::register_native_clipboard_hook(|payload: &ClipboardPayload| {
        write_payload_main_thread(payload.clone())
    });
    msnip_platform::clipboard_read::register_clipboard_reader(|cb| {
        read_clipboard_unfocused_first(cb);
    });
}

fn build_providers(payload: &ClipboardPayload) -> Vec<gdk::ContentProvider> {
    let mut providers: Vec<gdk::ContentProvider> = Vec::with_capacity(4);
    if let Some(ref png) = payload.png_bytes {
        let bytes = glib::Bytes::from(png.as_slice());
        // Texture GType value (so GDK readers & has_texture see G_TYPE_TEXTURE)
        // plus explicit image/png bytes MIME for non-GDK consumers.
        if let Ok(tex) = gdk::Texture::from_bytes(&bytes) {
            providers.push(gdk::ContentProvider::for_value(&tex.to_value()));
        }
        providers.push(gdk::ContentProvider::for_bytes("image/png", &bytes));
    }
    if let Some(ref path) = payload.file_path {
        let uri_list = format!("file://{}\r\n", path.to_string_lossy());
        let bytes = glib::Bytes::from(uri_list.as_bytes());
        providers.push(gdk::ContentProvider::for_bytes("text/uri-list", &bytes));
    }
    if let Some(ref txt) = payload.text {
        // G_TYPE_STRING value provider exposes all standard text/plain MIME
        // flavors (read_text / Ctrl+V in GTK, Qt, terminals all work).
        providers.push(gdk::ContentProvider::for_value(&txt.as_str().to_value()));
    }
    providers
}

fn apply_write(payload: &ClipboardPayload) -> Result<(), String> {
    let Some(display) = gdk::Display::default() else {
        return Err("no active GDK display".into());
    };
    let clipboard = display.clipboard();
    let providers = build_providers(payload);
    if providers.is_empty() {
        return Err("empty clipboard payload".into());
    }
    let provider = if providers.len() == 1 {
        providers.into_iter().next().unwrap()
    } else {
        gdk::ContentProvider::new_union(&providers)
    };
    clipboard
        .set_content(Some(&provider))
        .map_err(|e| format!("gdk clipboard set_content failed: {e}"))?;
    display.sync();
    Ok(())
}

fn write_payload_main_thread(payload: ClipboardPayload) -> Result<(), String> {
    let ctx = glib::MainContext::default();
    if ctx.is_owner() {
        return apply_write(&payload);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    ctx.invoke(move || {
        let _ = tx.send(apply_write(&payload));
    });
    rx.recv_timeout(Duration::from_secs(3))
        .unwrap_or_else(|_| Err("clipboard write main-thread timeout".into()))
}

/// Reads clipboard via KWin's `ext_data_control_v1` on a worker thread first so
/// global F3 works even while another application holds keyboard focus (KDE's
/// `wl_data_device` serves an empty `x-kde-onlyReplaceEmpty` placeholder offer to
/// unfocused windows). Falls back to GDK's clipboard when data-control is absent.
pub(crate) fn read_clipboard_unfocused_first(cb: ClipboardReadCallback) {
    std::thread::Builder::new()
        .name("msnip-dc-clipboard".into())
        .spawn(move || match crate::data_control_clip::read_clipboard_via_data_control() {
            Ok(content) => {
                nsh_platform_linux::gtk4::glib::MainContext::default().invoke(move || cb(content));
            }
            Err(err) => {
                log::debug!("ext_data_control clipboard read unavailable, falling back to GDK: {err}");
                read_clipboard_main_thread(cb);
            }
        })
        .expect("spawn clipboard data-control worker thread");
}

fn read_clipboard_main_thread(cb: ClipboardReadCallback) {
    let ctx = glib::MainContext::default();
    if !ctx.is_owner() {
        ctx.invoke(move || read_clipboard_main_thread(cb));
        return;
    }
    let Some(display) = gdk::Display::default() else {
        cb(ClipboardContent::Empty);
        return;
    };
    let clipboard = display.clipboard();
    let formats = clipboard.formats();
    let has_texture = formats.contains_type(gdk::Texture::static_type());

    glib::MainContext::default().spawn_local(async move {
        // 1) File URIs (image files win; non-image paths become path text unless disabled).
        if let Some(uri_text) = read_mime_string(&clipboard, "text/uri-list").await {
            let paths = parse_uri_list(&uri_text);
            if !paths.is_empty() {
                let image_files: Vec<std::path::PathBuf> = paths
                    .iter()
                    .filter(|p| msnip_platform::clipboard_read::is_image_file_path(p) && p.exists())
                    .cloned()
                    .collect();
                if !image_files.is_empty() {
                    cb(ClipboardContent::ImageFiles(image_files));
                    return;
                }
                if msnip_platform::ConfigStore::global()
                    .snapshot()
                    .paste_file_paths_enabled
                {
                    let joined = paths
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("\n");
                    cb(ClipboardContent::Text(joined));
                    return;
                }
            }
        }

        // 2) Image texture in clipboard.
        if has_texture {
            if let Ok(Some(texture)) = clipboard.read_texture_future().await {
                let png = texture.save_to_png_bytes();
                let raw: &[u8] = png.as_ref();
                if !raw.is_empty() {
                    cb(ClipboardContent::ImageBytes(raw.to_vec()));
                    return;
                }
            }
        }

        // 3) Text / HTML.
        let plain = clipboard
            .read_text_future()
            .await
            .ok()
            .flatten()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty());

        if let Some(ref text) = plain {
            let trimmed = text.trim();
            if msnip_core::Rgba::parse_color_string(trimmed).is_some() {
                cb(ClipboardContent::Text(trimmed.to_owned()));
                return;
            }
        }

        if let Some(html) = read_mime_string(&clipboard, "text/html").await {
            if !html.trim().is_empty() && html.contains('<') {
                cb(ClipboardContent::Html {
                    html,
                    plain: plain.unwrap_or_default(),
                });
                return;
            }
        }

        if let Some(text) = plain {
            cb(ClipboardContent::Text(text));
            return;
        }

        cb(ClipboardContent::Empty);
    });
}

async fn read_mime_string(clipboard: &gdk::Clipboard, mime: &str) -> Option<String> {
    let result_slot: Rc<RefCell<Option<Result<(gio::InputStream, glib::GString), glib::Error>>>> =
        Rc::new(RefCell::new(None));
    let waker_slot: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
    let rs = result_slot.clone();
    let ws = waker_slot.clone();
    clipboard.read_async(
        &[mime],
        glib::Priority::DEFAULT,
        None::<&gio::Cancellable>,
        move |res| {
            *rs.borrow_mut() = Some(res);
            if let Some(w) = ws.borrow_mut().take() {
                w.wake();
            }
        },
    );
    let (stream, _) = poll_fn(move |cx| {
        if let Some(res) = result_slot.borrow_mut().take() {
            Poll::Ready(res)
        } else {
            *waker_slot.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        }
    })
    .await
    .ok()?;

    let mut out: Vec<u8> = Vec::with_capacity(8192);
    loop {
        match stream.read_future(vec![0u8; 32 * 1024], glib::Priority::DEFAULT).await {
            Ok((buf, n)) => {
                if n == 0 {
                    break;
                }
                let take = n.min(buf.len());
                out.extend_from_slice(&buf[..take]);
                if out.len() > 8 * 1024 * 1024 {
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}
