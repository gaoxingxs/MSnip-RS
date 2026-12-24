//! Smart cross-platform clipboard projection (`ClipboardFileBox`, MIME bundle
//! builder, and pluggable native clipboard writer hook).
//!
//! Matches MSnip's `ClipboardFileBox` & `SmartClipboardProjectionManager` design:
//! - `ImageOnly`: pure `image/png`
//! - `ImageAndFileUrl`: `image/png` + `text/uri-list`
//! - `TerminalImageAndPath`: `image/png` + `text/uri-list` + `text/plain;charset=utf-8` (spaceless path)

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

static CLIPBOARD_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

use msnip_core::{
    ClipboardProjectionMode, ClipboardTerminalAdapter, EditorFocusClassification,
};

use crate::save::local_timestamp_parts;

/// Prepared multi-MIME clipboard payload ready for native GTK4/AppKit/Win32 or CLI delivery.
#[derive(Debug, Clone)]
pub struct ClipboardPayload {
    pub mode: ClipboardProjectionMode,
    pub png_bytes: Option<Vec<u8>>,
    pub file_path: Option<PathBuf>,
    pub text: Option<String>,
}

type NativeClipboardHook = Box<dyn Fn(&ClipboardPayload) -> Result<(), String> + Send + Sync>;

static NATIVE_CLIPBOARD_HOOK: OnceLock<Mutex<Option<NativeClipboardHook>>> = OnceLock::new();

/// Registers the UI toolkit's native clipboard writer (e.g., GTK4 `gdk::ContentProvider::new_union`).
pub fn register_native_clipboard_hook(
    hook: impl Fn(&ClipboardPayload) -> Result<(), String> + Send + Sync + 'static,
) {
    let lock = NATIVE_CLIPBOARD_HOOK.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(Box::new(hook));
    }
}

/// Thread-safe lazy temporary PNG materializer under `<temp_dir>/MSnipClipboard/`
/// with automatic 2-hour stale file cleanup.
#[derive(Debug, Default)]
pub struct ClipboardFileBox {
    cached_path: Mutex<Option<PathBuf>>,
}

impl ClipboardFileBox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn materialize_png(&self, png_bytes: &[u8]) -> Result<PathBuf, String> {
        {
            let guard = self.cached_path.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref p) = *guard
                && p.exists()
            {
                return Ok(p.clone());
            }
        }

        let dir = std::env::temp_dir().join("MSnipClipboard");
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder
            .create(&dir)
            .map_err(|e| format!("create clipboard tmp dir failed: {e}"))?;
        #[cfg(unix)]
        {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        prune_stale_files(&dir, Duration::from_secs(7200));

        let ts = local_timestamp_parts();
        let seq = CLIPBOARD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "MSnip-{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}-{seq}.png",
            ts.year, ts.month, ts.day, ts.hour, ts.minute, ts.second, ts.millis
        );
        let out_path = dir.join(name);
        let tmp_path = dir.join(format!(
            ".tmp-{}-{}-{seq}.png",
            std::process::id(),
            ts.millis
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut tmp_file = options
            .open(&tmp_path)
            .map_err(|e| format!("create clipboard tmp png failed: {e}"))?;
        tmp_file
            .write_all(png_bytes)
            .map_err(|e| format!("write clipboard tmp png failed: {e}"))?;
        drop(tmp_file);
        std::fs::rename(&tmp_path, &out_path)
            .map_err(|e| format!("rename clipboard tmp png failed: {e}"))?;

        let mut guard = self.cached_path.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(out_path.clone());
        Ok(out_path)
    }
}

/// Builds the exact smart clipboard payload for a given frontmost application & settings.
pub fn build_smart_image_payload(
    png_bytes: Vec<u8>,
    frontmost_app_id: Option<&str>,
    adaptive_enabled: bool,
    force_include_path: bool,
    file_box: &ClipboardFileBox,
) -> Result<ClipboardPayload, String> {
    let mode = if force_include_path {
        ClipboardProjectionMode::TerminalImageAndPath
    } else {
        ClipboardTerminalAdapter::projection_mode(
            frontmost_app_id,
            adaptive_enabled,
            EditorFocusClassification::Indeterminate,
        )
    };

    let (file_path, text) = match mode {
        ClipboardProjectionMode::ImageOnly => (None, None),
        ClipboardProjectionMode::ImageAndFileUrl => {
            let p = file_box.materialize_png(&png_bytes)?;
            (Some(p), None)
        }
        ClipboardProjectionMode::TerminalImageAndPath => {
            let p = file_box.materialize_png(&png_bytes)?;
            let s = p.to_string_lossy().to_string();
            (Some(p), Some(s))
        }
    };

    Ok(ClipboardPayload {
        mode,
        png_bytes: Some(png_bytes),
        file_path,
        text,
    })
}

/// Writes an image to the system clipboard using smart projection rules.
pub fn write_image_smart(
    png_bytes: Vec<u8>,
    frontmost_app_id: Option<&str>,
    adaptive_enabled: bool,
    force_include_path: bool,
) -> Result<ClipboardPayload, String> {
    let file_box = ClipboardFileBox::new();
    let payload = build_smart_image_payload(
        png_bytes,
        frontmost_app_id,
        adaptive_enabled,
        force_include_path,
        &file_box,
    )?;
    deliver_payload(&payload)?;
    Ok(payload)
}

/// Writes plain UTF-8 text (e.g., color HEX/RGB/HSL/HSV or coordinates) to the clipboard.
pub fn write_text_clipboard(text: impl Into<String>) -> Result<(), String> {
    let payload = ClipboardPayload {
        mode: ClipboardProjectionMode::ImageOnly,
        png_bytes: None,
        file_path: None,
        text: Some(text.into()),
    };
    deliver_payload(&payload)
}

fn deliver_payload(payload: &ClipboardPayload) -> Result<(), String> {
    if let Some(lock) = NATIVE_CLIPBOARD_HOOK.get()
        && let Ok(guard) = lock.lock()
        && let Some(ref hook) = *guard
    {
        return hook(payload);
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(ref png) = payload.png_bytes
            && try_cli_pipe("wl-copy", &["--type", "image/png"], png)
        {
            return Ok(());
        }
        if let Some(ref txt) = payload.text
            && try_cli_pipe("wl-copy", &[], txt.as_bytes())
        {
            return Ok(());
        }
    }
    Err("no active clipboard backend registered".into())
}

#[cfg(target_os = "linux")]
fn try_cli_pipe(cmd: &str, args: &[&str], bytes: &[u8]) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(bytes);
    }
    child.wait().is_ok_and(|s| s.success())
}

fn prune_stale_files(dir: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && now.duration_since(modified).unwrap_or_default() > max_age
        {
            let _ = std::fs::remove_file(path);
        }
    }
}
