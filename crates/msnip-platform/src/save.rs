//! Local timestamp helpers, atomic quick-save with filename templates, and
//! Linux `.desktop` entry installation for XDG Portal `GlobalShortcuts`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use msnip_core::{CaptureExportFormat, SaveFilenameTemplate, TimestampParts};

/// Current local Gregorian wall-clock components without pulling heavy date crates.
pub fn local_timestamp_parts() -> TimestampParts {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    let millis = now.subsec_millis();

    #[cfg(unix)]
    {
        let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
        let ok = unsafe { !libc::localtime_r(&secs, tm.as_mut_ptr()).is_null() };
        if ok {
            let tm = unsafe { tm.assume_init() };
            return TimestampParts {
                year: tm.tm_year + 1900,
                month: (tm.tm_mon + 1).max(1) as u32,
                day: tm.tm_mday.max(1) as u32,
                hour: tm.tm_hour.max(0) as u32,
                minute: tm.tm_min.max(0) as u32,
                second: tm.tm_sec.clamp(0, 59) as u32,
                millis,
            };
        }
    }

    TimestampParts {
        year: 2026,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        millis,
    }
}

/// Default save directory (`~/Pictures/MSnip` or `$XDG_PICTURES_DIR/MSnip`).
pub fn default_save_directory() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_PICTURES_DIR")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("MSnip");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join("Pictures").join("MSnip");
    }
    std::env::temp_dir().join("MSnip")
}

/// Atomically saves encoded screenshot bytes into `dir` using `SaveFilenameTemplate`.
/// Appends milliseconds automatically if a file with the same name already exists.
pub fn quick_save_image(
    bytes: &[u8],
    dir: &Path,
    format: CaptureExportFormat,
    pixel_width: usize,
    pixel_height: usize,
    template: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create save dir failed: {e}"))?;
    let ts = local_timestamp_parts();
    let ext = format.file_extension();
    let mut name = SaveFilenameTemplate::render(
        template,
        ts,
        Some(pixel_width),
        Some(pixel_height),
        ext,
        false,
    );
    let mut target = dir.join(&name);
    if target.exists() {
        name = SaveFilenameTemplate::render(
            template,
            ts,
            Some(pixel_width),
            Some(pixel_height),
            ext,
            true,
        );
        target = dir.join(&name);
    }
    let tmp = dir.join(format!(".msnip-save-{}-{}.tmp", std::process::id(), ts.millis));
    std::fs::write(&tmp, bytes).map_err(|e| format!("write save tmp failed: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("rename save file failed: {e}"))?;
    Ok(target)
}

/// Ensures `~/.local/share/applications/top.xy.msnip.desktop` exists on Linux so
/// `org.freedesktop.portal.GlobalShortcuts` activates `Alt+A` without warnings.
#[cfg(target_os = "linux")]
pub fn ensure_linux_desktop_entry(app_id: &str) -> Result<PathBuf, String> {
    let home = std::env::var("HOME").map_err(|_| "HOME not set".to_owned())?;
    let apps_dir = PathBuf::from(home).join(".local/share/applications");
    std::fs::create_dir_all(&apps_dir).map_err(|e| format!("mkdir applications: {e}"))?;
    let exe = std::env::current_exe()
        .map_err(|e| format!("current_exe: {e}"))?
        .to_string_lossy()
        .to_string();
    let desktop_path = apps_dir.join(format!("{app_id}.desktop"));
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=MSnip-RS\n\
         Comment=Lightweight native screenshot, annotation & OCR studio\n\
         Exec={exe}\n\
         Terminal=false\n\
         Categories=Utility;Graphics;\n\
         StartupWMClass={app_id}\n"
    );
    let needs_write = std::fs::read_to_string(&desktop_path)
        .map(|existing| existing != content)
        .unwrap_or(true);
    if needs_write {
        std::fs::write(&desktop_path, content).map_err(|e| format!("write desktop entry: {e}"))?;
    }
    Ok(desktop_path)
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_desktop_entry(_app_id: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::new())
}
