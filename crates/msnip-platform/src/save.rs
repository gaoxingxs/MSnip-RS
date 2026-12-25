//! Local timestamp helpers, atomic quick-save with filename templates, and
//! Linux `.desktop` entry installation for XDG Portal `GlobalShortcuts`.

use std::path::{Path, PathBuf};

use chrono::{Datelike, Timelike};
use msnip_core::{AppConfig, CaptureExportFormat, SaveFilenameTemplate, TimestampParts};

/// Current local Gregorian wall-clock components (all platforms, including Windows).
pub fn local_timestamp_parts() -> TimestampParts {
    let now = chrono::Local::now();
    TimestampParts {
        year: now.year(),
        month: now.month(),
        day: now.day(),
        hour: now.hour(),
        minute: now.minute(),
        second: now.second(),
        millis: now.timestamp_subsec_millis(),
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

/// Resolves the configured save directory, falling back to `default_save_directory()`.
pub fn resolved_save_directory(cfg: &AppConfig) -> PathBuf {
    cfg.last_save_directory
        .as_deref()
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_save_directory)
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

#[cfg(target_os = "linux")]
const LINUX_DESKTOP_ICON_SVG: &str =
    include_str!("../../../assets/icons/hicolor/scalable/apps/io.github.gaoxingxs.msnip.svg");
#[cfg(target_os = "linux")]
const LINUX_SYMBOLIC_APP_ICON_SVG: &str =
    include_str!("../../../assets/icons/hicolor/scalable/apps/io.github.gaoxingxs.msnip-symbolic.svg");
#[cfg(target_os = "linux")]
const LINUX_TRAY_IDLE_SVG: &str =
    include_str!("../../../assets/icons/hicolor/scalable/status/io.github.gaoxingxs.msnip-symbolic.svg");
#[cfg(target_os = "linux")]
const LINUX_TRAY_ACTIVE_SVG: &str =
    include_str!("../../../assets/icons/hicolor/scalable/status/io.github.gaoxingxs.msnip-tray-active.svg");
#[cfg(target_os = "linux")]
const LINUX_TRAY_RECORDING_SVG: &str =
    include_str!("../../../assets/icons/hicolor/scalable/status/io.github.gaoxingxs.msnip-tray-recording.svg");
#[cfg(target_os = "linux")]
const LINUX_TRAY_MUTED_SVG: &str =
    include_str!("../../../assets/icons/hicolor/scalable/status/io.github.gaoxingxs.msnip-tray-muted.svg");

#[cfg(target_os = "linux")]
fn write_if_changed(path: &std::path::Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let needs_write = std::fs::read_to_string(path)
        .map(|existing| existing != content)
        .unwrap_or(true);
    if needs_write {
        std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

/// Ensures `~/.local/share/applications/io.github.gaoxingxs.msnip.desktop` and hicolor SVG icons
/// exist on Linux so desktop launchers, GNOME/KDE/Waybar trays, and
/// `org.freedesktop.portal.GlobalShortcuts` activate cleanly.
#[cfg(target_os = "linux")]
pub fn ensure_linux_desktop_entry(app_id: &str) -> Result<PathBuf, String> {
    let home = std::env::var("HOME").map_err(|_| "HOME not set".to_owned())?;
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home).join(".local/share"));

    let icons_root = data_home.join("icons/hicolor/scalable");
    let icon_files = [
        (icons_root.join(format!("apps/{app_id}.svg")), LINUX_DESKTOP_ICON_SVG),
        (
            icons_root.join(format!("apps/{app_id}-symbolic.svg")),
            LINUX_SYMBOLIC_APP_ICON_SVG,
        ),
        (
            icons_root.join(format!("status/{app_id}-symbolic.svg")),
            LINUX_TRAY_IDLE_SVG,
        ),
        (
            icons_root.join(format!("status/{app_id}-tray-active.svg")),
            LINUX_TRAY_ACTIVE_SVG,
        ),
        (
            icons_root.join(format!("status/{app_id}-tray-recording.svg")),
            LINUX_TRAY_RECORDING_SVG,
        ),
        (
            icons_root.join(format!("status/{app_id}-tray-muted.svg")),
            LINUX_TRAY_MUTED_SVG,
        ),
    ];
    for (path, svg) in icon_files {
        write_if_changed(&path, svg)?;
    }

    let apps_dir = data_home.join("applications");
    let exe = std::env::current_exe()
        .map_err(|e| format!("current_exe: {e}"))?
        .to_string_lossy()
        .to_string();
    let escaped_exe = exe
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$");
    let desktop_path = apps_dir.join(format!("{app_id}.desktop"));
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=MSnip-RS\n\
         GenericName=Screenshot & Annotation Studio\n\
         Comment=Lightweight native screenshot, annotation & OCR studio\n\
         Exec=\"{escaped_exe}\"\n\
         Icon={app_id}\n\
         Terminal=false\n\
         Categories=Utility;Graphics;\n\
         StartupWMClass={app_id}\n\
         X-GNOME-UsesNotifications=true\n"
    );
    write_if_changed(&desktop_path, &content)?;
    Ok(desktop_path)
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_desktop_entry(_app_id: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::new())
}
