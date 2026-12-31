//! Cross-platform clipboard reader abstraction for paste-to-pin (Snipaste F3).
//!
//! The OS-specific async reader is registered by `msnip-app` and delivers a
//! `ClipboardContent` on a callback. Pure parsing helpers (`parse_uri_list`,
//! `is_image_file_path`) live here so they stay unit-testable without GTK.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use msnip_core::Rgba;

#[derive(Debug, Clone, PartialEq)]
pub enum ClipboardContent {
    Empty,
    /// Encoded image bytes (PNG/JPEG/etc.) from the clipboard.
    ImageBytes(Vec<u8>),
    /// Local image file(s) referenced by clipboard `text/uri-list` / FileList.
    ImageFiles(Vec<PathBuf>),
    /// Plain text (or file path text converted to a text card).
    Text(String),
    /// Rich HTML with its plain-text fallback.
    Html { html: String, plain: String },
}

pub type ClipboardReadCallback = Box<dyn FnOnce(ClipboardContent) + Send>;
type ClipboardReadHook = Arc<dyn Fn(ClipboardReadCallback) + Send + Sync>;

static CLIPBOARD_READ_HOOK: OnceLock<Mutex<Option<ClipboardReadHook>>> = OnceLock::new();

pub fn register_clipboard_reader(
    hook: impl Fn(ClipboardReadCallback) + Send + Sync + 'static,
) {
    let lock = CLIPBOARD_READ_HOOK.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = lock.lock() {
        *g = Some(Arc::new(hook));
    }
}

/// Invokes the registered clipboard reader with `callback`. Must be called on
/// the UI thread on Linux (GTK `gdk::Clipboard` async readers require the main
/// context). If called from another thread, the Linux hook dispatches itself to
/// the main context before touching GDK.
pub fn read_clipboard_async(callback: impl FnOnce(ClipboardContent) + Send + 'static) {
    let hook = CLIPBOARD_READ_HOOK
        .get()
        .and_then(|l| l.lock().ok())
        .and_then(|g| g.clone());
    match hook {
        Some(h) => h(Box::new(callback)),
        None => callback(ClipboardContent::Empty),
    }
}

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "tga", "ico", "tif", "tiff", "gif", "webp",
];

pub fn is_image_file_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| IMAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Parses `text/uri-list` into local file paths (ignoring comments/empty lines).
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(uri_to_path)
        .collect()
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file://localhost")
        .or_else(|| uri.strip_prefix("file://"))
        .unwrap_or(uri);
    if rest.is_empty() {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

/// Color-card helper used by tests & paste path to validate color recognition.
pub fn parse_clipboard_color(text: &str) -> Option<Rgba> {
    Rgba::parse_color_string(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_list_decodes_percent_paths() {
        let list = "file:///home/u/Pictures/a%20b.png\r\n# comment\nfile:///tmp/c.txt\n";
        let paths = parse_uri_list(list);
        assert_eq!(paths[0], PathBuf::from("/home/u/Pictures/a b.png"));
        assert_eq!(paths[1], PathBuf::from("/tmp/c.txt"));
        assert!(is_image_file_path(&paths[0]));
        assert!(!is_image_file_path(&paths[1]));
    }

    #[test]
    fn uri_list_handles_non_ascii_after_percent_without_panic() {
        // Percent-encoded UTF-8 bytes decode normally.
        let encoded = parse_uri_list("file:///tmp/%E4%B8%AD.png");
        assert_eq!(encoded[0], PathBuf::from("/tmp/中.png"));
        // Unencoded non-ASCII right after `%` must not slice inside a UTF-8 boundary.
        let raw = parse_uri_list("file:///tmp/%中.png");
        assert_eq!(raw.len(), 1);
        assert!(raw[0].to_string_lossy().contains('%'));
        // Truncated percent at end of string is also safe.
        let tail = parse_uri_list("/tmp/a%2");
        assert_eq!(tail[0], PathBuf::from("/tmp/a%2"));
    }
}
