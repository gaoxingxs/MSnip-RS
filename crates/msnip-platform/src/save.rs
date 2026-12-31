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

/// Picks an export format from a target path's extension (falling back to `fallback`).
pub fn export_format_for_path(path: &Path, fallback: CaptureExportFormat) -> CaptureExportFormat {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => CaptureExportFormat::Png,
        "jpg" | "jpeg" => CaptureExportFormat::Jpeg,
        "webp" => CaptureExportFormat::Webp,
        "bmp" => CaptureExportFormat::Bmp,
        "tif" | "tiff" => CaptureExportFormat::Tiff,
        _ => fallback,
    }
}

/// Atomically writes `bytes` to an arbitrary user-chosen path, creating parent dirs.
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("png");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!(
        "msnip-tmp-{ext}-{}-{nanos}-{seq}.tmp",
        std::process::id()
    ));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入临时文件失败: {e}"));
    }
    if std::fs::rename(&tmp, path).is_err() {
        // Cross-device fallback or Windows existing-target lock: direct write.
        std::fs::write(path, bytes).map_err(|e| format!("写入目标文件失败: {e}"))?;
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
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

/// Escapes an executable path for a `.desktop` `Exec="..."` field.
fn escape_desktop_exec_path(path: &str) -> String {
    path.replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
}

/// Resolves which binary an AppImage / direct binary launch should execute:
/// `$APPIMAGE` takes priority over `current_exe()` (which inside an AppImage
/// points at the transient `/tmp/.mount_*` runtime mount directory that
/// disappears after exit).
fn resolve_desktop_exec_path(appimage_env: Option<&str>, current_exe: &Path) -> PathBuf {
    if let Some(p) = appimage_env.map(str::trim).filter(|s| !s.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            return pb;
        }
    }
    current_exe.to_path_buf()
}

fn exec_line_looks_transient_mount(exec_line: &str) -> bool {
    exec_line.contains("/tmp/.mount_")
        || (exec_line.contains("/run/user/") && exec_line.contains(".mount_"))
}

fn build_linux_desktop_entry_content(app_id: &str, exe_str: &str) -> String {
    let escaped_exe = escape_desktop_exec_path(exe_str);
    format!(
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
         X-GNOME-UsesNotifications=true\n\
         X-MSnip-Generated=true\n"
    )
}

/// Decides whether `~/.local/share/applications/<app_id>.desktop` should be
/// written and with what content:
/// - Missing file -> create our own entry.
/// - File previously generated by us (`X-MSnip-Generated=true`) -> keep it fresh.
/// - Entry owned by a package manager / AppImageLauncher / user (no marker):
///   NEVER overwrite it, EXCEPT repairing an `Exec=` that points at a dead
///   `/tmp/.mount_*` AppImage mount by replacing only the `Exec=` line (or
///   updating our own entry's `Exec=` to `$APPIMAGE`).
fn plan_desktop_entry_update(
    existing: Option<&str>,
    desired_exec_str: &str,
    full_desired: &str,
) -> Option<String> {
    let Some(cur) = existing else {
        return Some(full_desired.to_owned());
    };
    let managed_by_us = cur.contains("X-MSnip-Generated=true");
    if managed_by_us {
        return (cur != full_desired).then(|| full_desired.to_owned());
    }
    let exec_transient = cur
        .lines()
        .any(|l| l.starts_with("Exec=") && exec_line_looks_transient_mount(l));
    if !exec_transient {
        // External / package-managed entry: hands off completely.
        return None;
    }
    // Repair only the stale transient Exec= line, preserving everything else.
    let mut out = String::with_capacity(cur.len() + 64);
    let mut replaced = false;
    for line in cur.lines() {
        if line.starts_with("Exec=") {
            out.push_str(&format!(
                "Exec=\"{}\"\n",
                escape_desktop_exec_path(desired_exec_str)
            ));
            replaced = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !replaced {
        out.push_str(&format!(
            "Exec=\"{}\"\n",
            escape_desktop_exec_path(desired_exec_str)
        ));
    }
    (out != cur).then_some(out)
}

/// Ensures `~/.local/share/applications/io.github.gaoxingxs.msnip.desktop` and hicolor SVG icons
/// exist on Linux so desktop launchers, GNOME/KDE/Waybar trays, and
/// `org.freedesktop.portal.GlobalShortcuts` activate cleanly. Prefers `$APPIMAGE`
/// for `Exec=` and never clobbers package- or user-managed desktop entries.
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
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("current_exe: {e}"))?;
    let appimage_env = std::env::var("APPIMAGE").ok();
    let resolved = resolve_desktop_exec_path(appimage_env.as_deref(), &current_exe);
    let exe_str = resolved.to_string_lossy();

    let desktop_path = apps_dir.join(format!("{app_id}.desktop"));
    let desired = build_linux_desktop_entry_content(app_id, &exe_str);
    let existing = std::fs::read_to_string(&desktop_path).ok();
    if let Some(content) = plan_desktop_entry_update(existing.as_deref(), &exe_str, &desired) {
        write_if_changed(&desktop_path, &content)?;
    }
    Ok(desktop_path)
}

#[cfg(test)]
mod desktop_entry_tests {
    use super::*;

    #[test]
    fn appimage_env_takes_priority_over_transient_mount_current_exe() {
        let cur = Path::new("/tmp/.mount_abcd/usr/bin/msnip-app");
        let got = resolve_desktop_exec_path(Some("/home/u/Apps/MSnip.AppImage"), cur);
        assert_eq!(got, PathBuf::from("/home/u/Apps/MSnip.AppImage"));

        let got2 = resolve_desktop_exec_path(None, cur);
        assert_eq!(got2, cur);
        let got3 = resolve_desktop_exec_path(Some("relative.AppImage"), cur);
        assert_eq!(got3, cur);
    }

    #[test]
    fn does_not_clobber_package_or_user_desktop_files() {
        let cur = Path::new("/tmp/.mount_abcd/usr/bin/msnip-app");
        let exe = resolve_desktop_exec_path(Some("/opt/MSnip.AppImage"), cur);
        let exe_str = exe.to_str().unwrap();
        let desired = build_linux_desktop_entry_content("io.github.gaoxingxs.msnip", exe_str);

        // Missing -> create.
        let created = plan_desktop_entry_update(None, exe_str, &desired).expect("create missing");
        assert!(created.contains("Exec=\"/opt/MSnip.AppImage\""));
        assert!(created.contains("X-MSnip-Generated=true"));

        // Package-managed / user-edited entry -> never touched.
        let pkg_entry = "[Desktop Entry]\nName=MSnip-RS\nExec=/usr/bin/msnip-app\n";
        assert!(plan_desktop_entry_update(Some(pkg_entry), exe_str, &desired).is_none());

        // AppImageLauncher managed entry pointing at a valid AppImage -> never touched.
        let ial = "[Desktop Entry]\nName=MSnip-RS\nExec=/home/u/Apps/MSnip.AppImage\nTryExec=/home/u/Apps/MSnip.AppImage\n";
        assert!(plan_desktop_entry_update(Some(ial), exe_str, &desired).is_none());

        // Previously generated by us with stale mount path -> rewritten to $APPIMAGE.
        let stale_ours = build_linux_desktop_entry_content(
            "io.github.gaoxingxs.msnip",
            "/tmp/.mount_old/usr/bin/msnip-app",
        );
        let updated = plan_desktop_entry_update(Some(&stale_ours), exe_str, &desired).expect("refresh");
        assert!(updated.contains("Exec=\"/opt/MSnip.AppImage\""));
        assert!(!updated.contains(".mount_old"));

        // Non-marked entry whose Exec still points at a dead mount -> repair ONLY Exec line.
        let broken = "[Desktop Entry]\nName=My Custom Name\nExec=\"/tmp/.mount_zzz/usr/bin/msnip-app\"\nIcon=myicon\n";
        let fixed = plan_desktop_entry_update(Some(broken), exe_str, &desired).expect("repair exec");
        assert!(fixed.contains("Exec=\"/opt/MSnip.AppImage\""));
        assert!(fixed.contains("Name=My Custom Name"));
        assert!(fixed.contains("Icon=myicon"));
        assert!(!fixed.contains(".mount_zzz"));
    }

    #[test]
    fn desktop_exec_escapes_literal_percent_as_field_escape() {
        let content = build_linux_desktop_entry_content(
            "io.github.gaoxingxs.msnip",
            "/home/u/100%Apps/MSnip.AppImage",
        );
        assert!(content.contains("Exec=\"/home/u/100%%Apps/MSnip.AppImage\""));
    }
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_desktop_entry(_app_id: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::new())
}
