//! Unified orchestration for global hotkey actions, Snipaste-compatible CLI
//! `AppCommand`s, clipboard paste-to-pin (F3), delayed/fullscreen/repeat-last
//! captures, quick OCR, save dialogs, and independent window shadow capture.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use msnip_core::commands::{AppCommand, PasteSource, SnipGeometryMode, SnipOutput};
use msnip_core::global_hotkeys::GlobalHotkeyAction;
use msnip_core::window_tree::{WindowInfo, frontmost_window_at};
use msnip_core::{AppConfig, BackdropAspectRatio, BackdropStyle, CaptureExportFormat, Point, Rect, WatermarkStyle};
use msnip_platform::save::write_file_atomic;
use msnip_platform::{
    CaptureError, CaptureHistoryRing, ConfigStore, DesktopCapture, quick_save_image,
    resolved_save_directory, write_image_smart,
};
use msnip_render::{
    ExportRequest, bake_export_image, decode_image_bytes_rgba, decode_image_file_rgba,
    encode_png_bytes, encode_with_fallback, make_thumbnail, render_html_pin_card,
};
use nsh_core::element::desktop::{WindowRef, quit};
use nsh_core::file_dialog::{FileDialog, FileFilter};
use nsh_core::prelude::*;

use crate::capture_session::{CaptureCropPayload, CaptureSessionStore, ToolbarUiState};
use crate::latex_panel::LatexPanelState;
use crate::ocr_panel::{OcrPanelState, SilentOcrToastState};
use crate::pin_pool::{PIN_GLOW_PADDING, PinPoolStore};

/// Bundle of `Copy` NSH signals/stores so command runner closures stay compact.
#[derive(Clone, Copy)]
pub struct RunnerSignals {
    pub overlay_open: Signal<bool>,
    pub settings_open: Signal<bool>,
    pub shelf_open: Signal<bool>,
    pub ui_state: Signal<ToolbarUiState>,
    pub toast_msg: Signal<Option<SharedString>>,
    pub pin_rev: Signal<u64>,
    pub pins_hidden: Signal<bool>,
    pub history_rev: Signal<u64>,
    pub ocr_state: Signal<OcrPanelState>,
    pub silent_ocr_toast: Signal<SilentOcrToastState>,
    pub latex_state: Signal<LatexPanelState>,
    pub cfg: Signal<AppConfig>,
    pub countdown_text: Signal<Option<SharedString>>,
    pub main_win_ref: Stored<Option<WindowRef>>,
    pub shelf_win_ref: Stored<Option<WindowRef>>,
    pub restore_settings_flag: Stored<bool>,
    pub restore_shelf_flag: Stored<bool>,
}

#[derive(Debug, Clone)]
pub struct SnipLaunchSpec {
    pub mode: SnipGeometryMode,
    pub delay_secs: f64,
    pub output: SnipOutput,
    pub shadow: bool,
    pub hold: bool,
    pub ocr_on_select: bool,
    pub include_cursor_override: Option<bool>,
}

impl SnipLaunchSpec {
    pub fn region(delay_secs: f64) -> Self {
        Self {
            mode: SnipGeometryMode::Region,
            delay_secs,
            output: SnipOutput::Interactive,
            shadow: false,
            hold: false,
            ocr_on_select: false,
            include_cursor_override: None,
        }
    }
}

pub fn show_toast(sig: RunnerSignals, msg: impl Into<String>) {
    sig.toast_msg.set(Some(SharedString::from(msg.into())));
}

fn set_toast_sig(target: Signal<Option<SharedString>>, msg: impl Into<String>) {
    target.set(Some(SharedString::from(msg.into())));
}

#[derive(Clone, Copy)]
pub struct SaveDialogSignals {
    pub overlay_open: Signal<bool>,
    pub ui_state: Signal<ToolbarUiState>,
    pub toast_msg: Signal<Option<SharedString>>,
    pub history_rev: Signal<u64>,
    pub cfg: Signal<AppConfig>,
}

impl From<RunnerSignals> for SaveDialogSignals {
    fn from(s: RunnerSignals) -> Self {
        Self {
            overlay_open: s.overlay_open,
            ui_state: s.ui_state,
            toast_msg: s.toast_msg,
            history_rev: s.history_rev,
            cfg: s.cfg,
        }
    }
}

#[derive(Clone, Copy)]
pub struct WindowShadowSignals {
    pub overlay_open: Signal<bool>,
    pub toast_msg: Signal<Option<SharedString>>,
    pub pin_rev: Signal<u64>,
    pub pins_hidden: Signal<bool>,
    pub history_rev: Signal<u64>,
}

impl From<RunnerSignals> for WindowShadowSignals {
    fn from(s: RunnerSignals) -> Self {
        Self {
            overlay_open: s.overlay_open,
            toast_msg: s.toast_msg,
            pin_rev: s.pin_rev,
            pins_hidden: s.pins_hidden,
            history_rev: s.history_rev,
        }
    }
}

pub fn open_preferences(sig: RunnerSignals) {
    sig.settings_open.set(true);
    if let Some(w) = sig.main_win_ref.get() {
        w.restore();
        w.show();
        w.focus();
    }
}

fn bump_pins(sig: RunnerSignals) {
    let pool = PinPoolStore::global();
    sig.pin_rev.set(pool.bump());
}

fn window_is_hidden(slot: Stored<Option<WindowRef>>) -> bool {
    slot.get()
        .and_then(|w| untracked(|| w.state()))
        .map(|s| !s.visible || s.minimized)
        .unwrap_or(true)
}

/// Runs a single entry's `GlobalHotkeyAction` dispatch by key id.
pub fn run_global_action(sig: RunnerSignals, action_key: &str) {
    let Some(action) = GlobalHotkeyAction::from_key_id(action_key) else {
        return;
    };
    let cfg = ConfigStore::global().snapshot();
    match action {
        GlobalHotkeyAction::Snip => {
            launch_snip(sig, SnipLaunchSpec::region(0.0));
        }
        GlobalHotkeyAction::Paste => {
            paste_clipboard(sig, None);
        }
        GlobalHotkeyAction::TogglePins => {
            sig.pins_hidden.update(|v| *v = !*v);
        }
        GlobalHotkeyAction::FullScreen => {
            launch_snip(
                sig,
                SnipLaunchSpec {
                    mode: SnipGeometryMode::Full,
                    output: SnipOutput::Interactive,
                    ..SnipLaunchSpec::region(0.0)
                },
            );
        }
        GlobalHotkeyAction::DelaySnip => {
            launch_snip(sig, SnipLaunchSpec::region(cfg.delay_seconds.max(0.5)));
        }
        GlobalHotkeyAction::RepeatLast => {
            launch_snip(
                sig,
                SnipLaunchSpec {
                    mode: SnipGeometryMode::Last,
                    output: SnipOutput::Interactive,
                    ..SnipLaunchSpec::region(0.0)
                },
            );
        }
        GlobalHotkeyAction::QuickOcr => {
            launch_snip(
                sig,
                SnipLaunchSpec {
                    mode: SnipGeometryMode::Region,
                    ocr_on_select: true,
                    ..SnipLaunchSpec::region(0.0)
                },
            );
        }
        GlobalHotkeyAction::ToggleClickThrough => {
            toggle_passthrough_under_pointer(sig);
        }
        GlobalHotkeyAction::RestoreClickThrough => {
            let (count, rev) = PinPoolStore::global().restore_all_passthrough();
            sig.pin_rev.set(rev);
            show_toast(
                sig,
                if count > 0 {
                    format!("已解除 {count} 张贴图的鼠标穿透")
                } else {
                    "当前没有处于鼠标穿透状态的贴图".to_owned()
                },
            );
        }
        GlobalHotkeyAction::ToggleShelf => {
            sig.shelf_open.update(|v| *v = !*v);
        }
    }
}

fn toggle_passthrough_under_pointer(sig: RunnerSignals) {
    let pool = PinPoolStore::global();
    let target = msnip_platform::pin_slot_under_pointer()
        .filter(|&s| pool.slot_item(s).is_some())
        .or_else(|| pool.most_recent_passthrough_slot());
    let Some(slot) = target else {
        show_toast(sig, "鼠标下方没有可切换穿透的贴图（将鼠标移到贴图上再按热键）");
        return;
    };
    let (title, was_on) = pool
        .slot_item(slot)
        .map(|p| (p.title, p.ghost_mode))
        .unwrap_or_else(|| ("贴图".to_owned(), false));
    pool.toggle_ghost(slot);
    sig.pins_hidden.set(false);
    bump_pins(sig);
    show_toast(
        sig,
        if was_on {
            format!("已恢复「{title}」的鼠标交互")
        } else {
            format!("已对「{title}」开启鼠标穿透 · 按热键或托盘菜单恢复")
        },
    );
}

pub fn run_app_command(sig: RunnerSignals, cmd: AppCommand, cwd: &str) {
    match cmd {
        AppCommand::BringToFront | AppCommand::OpenPreferences => open_preferences(sig),
        AppCommand::Exit => {
            // Unregister native global hotkeys before quitting so KGlobalAccel
            // also drops their entries from kglobalshortcutsrc.
            let _ = crate::capture_session::try_platform_global_hotkeys(
                false,
                &std::collections::HashMap::new(),
                std::sync::Arc::new(|_: &str| {}),
            );
            quit();
        },
        AppCommand::Snip {
            mode,
            delay_secs,
            output,
            shadow,
            hold,
            ..
        } => {
            let output = resolve_save_file_output(output, cwd);
            launch_snip(
                sig,
                SnipLaunchSpec {
                    mode,
                    delay_secs,
                    output,
                    shadow,
                    hold,
                    ocr_on_select: false,
                    include_cursor_override: None,
                },
            );
        }
        AppCommand::Paste { source, pos } => {
            let source = resolve_paste_source_paths(source, cwd);
            paste_source(sig, source, pos)
        }
        AppCommand::ToggleImages => sig.pins_hidden.update(|v| *v = !*v),
        AppCommand::ShowImages => sig.pins_hidden.set(false),
        AppCommand::HideImages => sig.pins_hidden.set(true),
        AppCommand::ToggleClickThrough => toggle_passthrough_under_pointer(sig),
        AppCommand::NoClickThrough => {
            let (_, rev) = PinPoolStore::global().restore_all_passthrough();
            sig.pin_rev.set(rev);
        }
        AppCommand::CreateGroup(name) => {
            let (_, msg) = PinPoolStore::global().create_group(name);
            bump_pins(sig);
            show_toast(sig, msg);
        }
        AppCommand::SwitchGroup(name) => {
            let (_, msg) = PinPoolStore::global().switch_group(name.as_deref());
            bump_pins(sig);
            show_toast(sig, msg);
        }
        AppCommand::SwitchGroups => {
            let pool = PinPoolStore::global();
            let groups = pool.groups();
            let active = pool.active_group_name();
            let list = groups
                .iter()
                .map(|g| if *g == active { format!("【{g}】") } else { g.clone() })
                .collect::<Vec<_>>()
                .join("  →  ");
            show_toast(sig, format!("贴图分组（【】为当前）：{list} · 用 switch-group 切换"));
        }
        AppCommand::SwitchGroupPrev => {
            let (_, msg) = PinPoolStore::global().switch_group_prev();
            bump_pins(sig);
            show_toast(sig, msg);
        }
        AppCommand::EmptyGroup => {
            PinPoolStore::global().empty_current_group();
            bump_pins(sig);
            show_toast(sig, "已清空当前分组（关闭的贴图可逐个恢复）");
        }
        AppCommand::PickColor => {
            launch_snip(
                sig,
                SnipLaunchSpec {
                    mode: SnipGeometryMode::Region,
                    ..SnipLaunchSpec::region(0.0)
                },
            );
            show_toast(sig, "取色模式：移动鼠标看放大镜色值，按 C 复制色值（不退出截图），按 Esc 结束");
        }
        AppCommand::DisableHotkeys => {
            let next = ConfigStore::global().update(|c| c.hotkeys_enabled = false);
            sig.cfg.set(next);
            show_toast(sig, "全局热键已关闭");
        }
        AppCommand::EnableHotkeys => {
            let next = ConfigStore::global().update(|c| c.hotkeys_enabled = true);
            sig.cfg.set(next);
            show_toast(sig, "全局热键已开启");
        }
        AppCommand::ToggleHotkeys => {
            let next = ConfigStore::global().update(|c| c.hotkeys_enabled = !c.hotkeys_enabled);
            let on = next.hotkeys_enabled;
            sig.cfg.set(next);
            show_toast(sig, if on { "全局热键已开启" } else { "全局热键已关闭" });
        }
        AppCommand::ClearSnipHistory => {
            CaptureHistoryRing::global().clear_all();
            sig.history_rev.update(|v| *v = v.wrapping_add(1));
            show_toast(sig, "已清空截图历史记录");
        }
    }
}

fn resolve_paste_source_paths(source: PasteSource, cwd: &str) -> PasteSource {
    if cwd.trim().is_empty() {
        return source;
    }
    match source {
        PasteSource::Files(files) => PasteSource::Files(
            files
                .into_iter()
                .map(|f| {
                    let p = PathBuf::from(&f);
                    if p.is_absolute() {
                        f
                    } else {
                        PathBuf::from(cwd).join(p).to_string_lossy().into_owned()
                    }
                })
                .collect(),
        ),
        other => other,
    }
}

fn resolve_save_file_output(output: SnipOutput, cwd: &str) -> SnipOutput {
    if let SnipOutput::SaveFile(raw) = &output {
        let expanded = if let Some(rest) = raw.strip_prefix("~/") {
            std::env::var("HOME")
                .map(|h| format!("{h}/{rest}"))
                .unwrap_or_else(|_| raw.clone())
        } else {
            raw.clone()
        };
        let p = PathBuf::from(&expanded);
        let abs = if p.is_absolute() {
            p
        } else if !cwd.trim().is_empty() {
            PathBuf::from(cwd).join(p)
        } else {
            p
        };
        return SnipOutput::SaveFile(abs.to_string_lossy().into_owned());
    }
    output
}

/// Launches snipping per `spec` (interactive region/full/last/area/window or
/// Snipaste CLI silent `-o` outputs).
pub fn launch_snip(sig: RunnerSignals, spec: SnipLaunchSpec) {
    let cfg = ConfigStore::global().snapshot();
    let include_cursor = spec.include_cursor_override.unwrap_or(cfg.capture_include_cursor);
    let had_settings = sig.settings_open.get_untracked();
    let had_shelf = sig.shelf_open.get_untracked();
    let had_overlay = sig.overlay_open.get_untracked();

    // Hide own windows so capture never includes MSnip settings/overlays.
    if had_settings {
        sig.restore_settings_flag.replace(true);
        sig.settings_open.set(false);
        if let Some(w) = sig.main_win_ref.get() {
            w.hide();
        }
    }
    if had_shelf {
        sig.restore_shelf_flag.replace(true);
        sig.shelf_open.set(false);
        if let Some(w) = sig.shelf_win_ref.get() {
            w.hide();
        }
    }
    if had_overlay {
        // Close any active snip overlay first and re-capture cleanly.
        sig.overlay_open.set(false);
    }

    Owner::detached().run(|| {
        spawn(async move {
            // Wait until NSH reports own windows hidden (max ~1s).
            for _ in 0..64 {
                if window_is_hidden(sig.main_win_ref) && window_is_hidden(sig.shelf_win_ref) {
                    break;
                }
                timer(Duration::from_millis(16)).await;
            }
            timer(Duration::from_millis(50)).await;

            // Optional countdown HUD before snipping.
            if spec.delay_secs > 0.0 {
                let mut remaining_ms = (spec.delay_secs * 1000.0).round() as i64;
                while remaining_ms > 0 {
                    let tenths = (remaining_ms + 50) / 100;
                    sig.countdown_text.set(Some(SharedString::from(format!(
                        "延时截图 {:.1}s（即将冻结画面…）",
                        tenths as f64 / 10.0
                    ))));
                    timer(Duration::from_millis(100)).await;
                    remaining_ms -= 100;
                }
                sig.countdown_text.set(None);
                timer(Duration::from_millis(50)).await;
            }

            // Snapshot monitor geometry on the UI thread.
            msnip_platform::set_capture_include_cursor(include_cursor);
            let monitors = msnip_platform::snapshot_monitors();
            let mode = spec.mode;
            let shadow_window = spec.shadow && matches!(mode, SnipGeometryMode::ActiveWindow);
            let job = blocking(move || {
                let win_query = msnip_platform::query_desktop_windows();
                let (windows, active_id) = win_query.unwrap_or_default();

                // Independent transparent-shadow active-window capture path.
                if shadow_window {
                    if let Some(target) = pick_active_window(&windows, active_id.as_deref(), None) {
                        if let Ok((frame, _rect)) =
                            msnip_platform::capture_window_shadow_frame(&target.id, true)
                        {
                            // Keep direct straight-RGBA image so true shadow alpha is NOT
                            // flattened to opaque by `bake_export_image`.
                            let simg = msnip_render::RgbaImage {
                                width: frame.width,
                                height: frame.height,
                                scale_factor: frame.scale_factor.max(0.25),
                                rgba: frame.rgba.to_vec(),
                            };
                            let desktop = DesktopCapture::from_frame(frame);
                            return Ok((desktop, windows, active_id, Some(simg)));
                        }
                    }
                }

                msnip_platform::capture_desktop_with_monitors(Some(monitors))
                    .map(|d| (d, windows, active_id, None))
            })
            .await
            .unwrap_or_else(|e| Err(CaptureError::new(format!("抓屏后台任务异常退出: {e}"))));

            let (desktop, windows, active_id, shadow_direct_img) = match job {
                Ok(v) => v,
                Err(err) => {
                    sig.restore_settings_flag.replace(false);
                    sig.restore_shelf_flag.replace(false);
                    sig.settings_open.set(had_settings);
                    sig.shelf_open.set(had_shelf);
                    show_toast(sig, err.short_message());
                    return;
                }
            };

            let desktop_arc = Arc::new(desktop);
            let store = CaptureSessionStore::global();
            store.reset_with_desktop((*desktop_arc).clone(), None);
            store.set_windows_list(windows.clone());

            let bounds = desktop_arc.bounds_logical();
            let initial_sel: Option<Rect> = match spec.mode {
                SnipGeometryMode::Region => None,
                SnipGeometryMode::Full => Some(bounds),
                SnipGeometryMode::Last => match store.last_snip_rect() {
                    Some(r) => Some(clamp_rect_nonzero(r, bounds)),
                    None => {
                        show_toast(sig, "暂无上次成功截图区域，已进入普通区域截图");
                        None
                    }
                },
                SnipGeometryMode::Area { x, y, w, h } => {
                    Some(clamp_rect_nonzero(Rect::new(x, y, w, h), bounds))
                }
                SnipGeometryMode::Size { w, h, .. } => {
                    let r = Rect::new(bounds.mid_x() - w * 0.5, bounds.mid_y() - h * 0.5, w, h);
                    Some(clamp_rect_nonzero(r, bounds))
                }
                SnipGeometryMode::ActiveScreen => {
                    pick_active_screen_rect(&desktop_arc, &windows)
                        .or(Some(bounds))
                }
                SnipGeometryMode::ActiveWindow => {
                    if shadow_direct_img.is_some() {
                        Some(Rect::new(0.0, 0.0, desktop_arc.logical_width, desktop_arc.logical_height))
                    } else if let Some(target) = pick_active_window(&windows, active_id.as_deref(), None) {
                        Some(clamp_rect_nonzero(target.frame, bounds))
                    } else {
                        Some(bounds)
                    }
                }
            };

            // Re-apply clean state with initial selection / eyedropper flags.
            let snap = store.write(|s| {
                s.selection = initial_sel;
                s.ocr_intent = spec.ocr_on_select;
                if spec.ocr_on_select {
                    s.active_tool = None;
                }
                s.ui_snapshot()
            });

            let is_interactive = matches!(spec.output, SnipOutput::Interactive) || spec.hold;
            if !is_interactive {
                let sel = initial_sel.unwrap_or(bounds);
                let fmt = cfg.export_image_format;
                let out_kind = spec.output.clone();
                let baked_job = blocking(move || {
                    if let Some(simg) = shadow_direct_img {
                        let png = encode_png_bytes(&simg).ok_or_else(|| "PNG 编码失败".to_owned())?;
                        Ok((simg, png))
                    } else {
                        bake_for_output(&desktop_arc, sel, fmt)
                    }
                })
                .await;
                match baked_job {
                    Ok(Ok((img, png_bytes))) => {
                        record_successful_bake(&img, &png_bytes, sel);
                        if matches!(out_kind, SnipOutput::FileDialog) {
                            restore_hidden_own_windows(sig, had_settings, had_shelf);
                            let path = ask_save_path(&cfg, &img).await;
                            if let Some(path) = path {
                                let res = deliver_silent(&img, &png_bytes, &SnipOutput::SaveFile(path.to_string_lossy().into_owned()), sel, &cfg, None);
                                match res {
                                    Ok(msg) => {
                                        sig.history_rev.update(|v| *v = v.wrapping_add(1));
                                        show_toast(sig, msg);
                                    }
                                    Err(e) => show_toast(sig, format!("保存失败：{e}")),
                                }
                            } else {
                                show_toast(sig, "已取消保存（未写入文件）");
                            }
                        } else {
                            restore_hidden_own_windows(sig, had_settings, had_shelf);
                            let pin_pos = initial_sel.map(|r| (r.x - PIN_GLOW_PADDING as f64, r.y - PIN_GLOW_PADDING as f64));
                            match deliver_silent(&img, &png_bytes, &out_kind, sel, &cfg, pin_pos) {
                                Ok(msg) => {
                                    sig.pins_hidden.set(false);
                                    bump_pins(sig);
                                    sig.history_rev.update(|v| *v = v.wrapping_add(1));
                                    show_toast(sig, msg);
                                }
                                Err(e) => show_toast(sig, format!("输出失败：{e}")),
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        restore_hidden_own_windows(sig, had_settings, had_shelf);
                        show_toast(sig, format!("截图导出失败：{err}"));
                    }
                    Err(e) => {
                        restore_hidden_own_windows(sig, had_settings, had_shelf);
                        show_toast(sig, format!("截图导出任务异常: {e}"));
                    }
                }
                return;
            }

            // Interactive snipping session opens overlay.
            sig.restore_settings_flag.replace(had_settings);
            sig.restore_shelf_flag.replace(had_shelf);
            sig.ui_state.set(snap);
            sig.overlay_open.set(true);
        });
    });
}

fn restore_hidden_own_windows(sig: RunnerSignals, had_settings: bool, had_shelf: bool) {
    sig.restore_settings_flag.replace(false);
    sig.restore_shelf_flag.replace(false);
    if had_settings {
        sig.settings_open.set(true);
    }
    if had_shelf {
        sig.shelf_open.set(true);
    }
}

fn pick_active_window(
    windows: &[WindowInfo],
    active_id: Option<&str>,
    point: Option<Point>,
) -> Option<WindowInfo> {
    let own = vec![
        "io.github.gaoxingxs.msnip".to_owned(),
        "top.xy.msnip".to_owned(),
        "io.github.gaoxingxs.msnip.native".to_owned(),
    ];
    if let Some(pt) = point {
        if let Some(w) = frontmost_window_at(windows, pt, &own) {
            return Some(w.clone());
        }
    }
    if let Some(id) = active_id.map(|s| s.trim_matches(['{', '}'])) {
        if let Some(w) = windows.iter().find(|w| {
            w.id.eq_ignore_ascii_case(id)
                && !own.iter().any(|o| o.eq_ignore_ascii_case(&w.app_id))
                && !w.app_id.starts_with("io.github.gaoxingxs.msnip")
        }) {
            return Some(w.clone());
        }
    }
    windows
        .iter()
        .find(|w| {
            !w.app_id.starts_with("io.github.gaoxingxs.msnip")
                && !w.app_id.starts_with("top.xy.msnip")
                && !w.title.is_empty()
        })
        .cloned()
}

fn pick_active_screen_rect(desktop: &DesktopCapture, windows: &[WindowInfo]) -> Option<Rect> {
    let active_center = windows
        .iter()
        .find(|w| !w.app_id.starts_with("io.github.gaoxingxs.msnip"))
        .map(|w| Point::new(w.frame.mid_x(), w.frame.mid_y()));
    if let Some(c) = active_center {
        if let Some(sc) = desktop.screens.iter().find(|s| s.geometry.logical_rect().contains_point(c)) {
            return Some(sc.geometry.logical_rect());
        }
    }
    desktop.screens.first().map(|s| s.geometry.logical_rect())
}

fn clamp_rect_nonzero(r: Rect, bounds: Rect) -> Rect {
    let w = r.width.clamp(1.0, bounds.width.max(1.0));
    let h = r.height.clamp(1.0, bounds.height.max(1.0));
    let x = r.x.clamp(bounds.min_x(), (bounds.max_x() - w).max(bounds.min_x()));
    let y = r.y.clamp(bounds.min_y(), (bounds.max_y() - h).max(bounds.min_y()));
    Rect::new(x, y, w, h)
}

fn bake_for_output(
    desktop: &Arc<DesktopCapture>,
    sel: Rect,
    _fmt: CaptureExportFormat,
) -> Result<(msnip_render::RgbaImage, Vec<u8>), String> {
    let scale = desktop.export_scale_for(sel);
    let sampler = desktop.sampler(scale);
    let req = ExportRequest {
        sampler: &sampler,
        selection: sel,
        image_scale: scale,
        annotations: &[],
        corner_radius_pt: 0.0,
        backdrop_style: BackdropStyle::None,
        backdrop_aspect_ratio: BackdropAspectRatio::Auto,
        watermark_style: WatermarkStyle::None,
        watermark_text: "",
        watermark_opacity: 0.0,
        watermark_size_scale: 1.0,
    };
    let img = bake_export_image(&req).ok_or_else(|| "选区裁切失败".to_owned())?;
    let png = encode_png_bytes(&img).ok_or_else(|| "PNG 编码失败".to_owned())?;
    Ok((img, png))
}

fn record_successful_bake(img: &msnip_render::RgbaImage, png_bytes: &[u8], sel: Rect) {
    let thumb = make_thumbnail(img, 212, 124);
    let thumb_png = encode_png_bytes(&thumb);
    CaptureHistoryRing::global().record_png(
        png_bytes.to_vec(),
        thumb_png,
        img.width,
        img.height,
        img.scale_factor,
        false,
    );
    let _ = ConfigStore::global().update(|c| {
        c.last_snip_rect = Some([sel.x, sel.y, sel.width, sel.height]);
    });
}

fn deliver_silent(
    img: &msnip_render::RgbaImage,
    png_bytes: &[u8],
    output: &SnipOutput,
    sel: Rect,
    cfg: &AppConfig,
    pin_pos: Option<(f64, f64)>,
) -> Result<String, String> {
    match output {
        SnipOutput::Clipboard => {
            write_image_smart(png_bytes.to_vec(), None, cfg.terminal_paste_adapt_enabled, false)
                .map_err(|e| e.to_string())?;
            Ok(format!("已复制截图到剪贴板 {}×{} px", img.width, img.height))
        }
        SnipOutput::Pin => {
            let (slot, _rev) = PinPoolStore::global().add_pin_at(
                img.clone(),
                format!("贴图 {}×{}", img.width, img.height),
                cfg.pin_glow_strength,
                pin_pos,
                1.0,
            );
            let _ = slot;
            Ok(format!("已将截图贴到屏幕 {}×{} px", img.width, img.height))
        }
        SnipOutput::QuickSave => {
            let dir = resolved_save_directory(cfg);
            let path = quick_save_image(png_bytes, &dir, CaptureExportFormat::Png, img.width, img.height, &cfg.filename_template)
                .map_err(|e| e.to_string())?;
            Ok(format!("已原地快存到 {}", path.display()))
        }
        SnipOutput::SaveFile(path_str) => {
            let path = PathBuf::from(path_str);
            let fmt = msnip_platform::save::export_format_for_path(&path, cfg.export_image_format);
            let (bytes, _actual) = encode_with_fallback(img, fmt, cfg.export_at_1x)
                .ok_or_else(|| "图像编码失败".to_owned())?;
            write_file_atomic(&path, &bytes)?;
            Ok(format!("已保存到 {}", path.display()))
        }
        SnipOutput::OcrClipboard => {
            let store = CaptureSessionStore::global();
            let crop = CaptureCropPayload {
                rgba: Arc::from(img.rgba.as_slice()),
                width: img.width as u32,
                height: img.height as u32,
                scale_factor: img.scale_factor.max(1.0),
                selection: sel,
                screen_size_pt: msnip_core::Size::new(sel.width, sel.height),
                is_long_image: false,
            };
            let res = store.invoke_ocr_hook(crop)?;
            let text = res
                .observations
                .iter()
                .map(|o| o.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if text.trim().is_empty() {
                return Err("未识别到文字".to_owned());
            }
            msnip_platform::write_text_clipboard(&text)?;
            Ok(format!("已识别并复制 {} 字到剪贴板", text.chars().count()))
        }
        SnipOutput::Success => Ok("截图成功并已记入历史回放".to_owned()),
        SnipOutput::FileDialog | SnipOutput::Interactive => Ok("已完成".to_owned()),
    }
}

async fn ask_save_path(cfg: &AppConfig, img: &msnip_render::RgbaImage) -> Option<PathBuf> {
    let ts = msnip_platform::local_timestamp_parts();
    let ext = cfg.export_image_format.file_extension();
    let default_name = format!("MSnip-{:04}{:02}{:02}-{:02}{:02}{:02}.{ext}", ts.year, ts.month, ts.day, ts.hour, ts.minute, ts.second);
    let dir = resolved_save_directory(cfg);
    let filter = FileFilter::new("图片文件", ["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"]);
    let dlg = FileDialog::new()
        .title("保存截图")
        .button_label("保存")
        .directory(dir)
        .file_name(default_name)
        .filter(filter);
    let _ = img;
    dlg.save_file().await.ok().flatten()
}

/// Save dialog flow for interactive capture (`Ctrl+S` and toolbar Save button).
/// Quick save (`Ctrl+Shift+S`) never calls this and stays in place.
pub fn run_save_dialog(sig: SaveDialogSignals) {
    let store = CaptureSessionStore::global();
    if store.read(|s| s.inline_text.is_some()) {
        store.finish_inline_text(true);
        sig.ui_state.set(store.ui_snapshot());
    }
    if store.read(|s| s.selection.is_none()) {
        set_toast_sig(sig.toast_msg, "请先框选截图区域再保存（或按 Ctrl+Shift+S 原地快存）");
        return;
    }
    let cfg = ConfigStore::global().snapshot();
    let ts = msnip_platform::local_timestamp_parts();
    let ext = cfg.export_image_format.file_extension();
    let default_name = format!("MSnip-{:04}{:02}{:02}-{:02}{:02}{:02}.{ext}", ts.year, ts.month, ts.day, ts.hour, ts.minute, ts.second);
    let dir = resolved_save_directory(&cfg);
    let filter = FileFilter::new("图片文件", ["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff"]);
    Owner::detached().run(|| {
        spawn(async move {
            let dlg = FileDialog::new()
                .title("保存截图（另存为）")
                .button_label("保存")
                .directory(dir)
                .file_name(default_name)
                .filter(filter);
            match dlg.save_file().await {
                Ok(Some(path)) => {
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        let next = ConfigStore::global().update(|c| {
                            c.last_save_directory = Some(parent.to_string_lossy().into_owned());
                        });
                        sig.cfg.set(next);
                    }
                    let store_bg = store;
                    let path_bg = path.clone();
                    let res = blocking(move || store_bg.bake_and_save_to_path(&path_bg)).await;
                    match res {
                        Ok(Ok(msg)) => {
                            sig.history_rev.update(|v| *v = v.wrapping_add(1));
                            sig.overlay_open.set(false);
                            set_toast_sig(sig.toast_msg, msg);
                        }
                        Ok(Err(err)) => set_toast_sig(sig.toast_msg, format!("保存失败：{err} · 截图保留")),
                        Err(e) => set_toast_sig(sig.toast_msg, format!("保存任务失败: {e}")),
                    }
                }
                Ok(None) => {
                    // Cancelled dialog: stay in editing session untouched.
                }
                Err(err) => set_toast_sig(sig.toast_msg, format!("无法打开保存对话框: {err}")),
            }
        });
    });
}

// ============================================================================
// Clipboard paste to pin (Snipaste F3)
// ============================================================================

static PENDING_CLIPBOARD_PASTE: std::sync::Mutex<
    std::collections::VecDeque<(
        msnip_platform::clipboard_read::ClipboardContent,
        Option<(f64, f64)>,
    )>,
> = std::sync::Mutex::new(std::collections::VecDeque::new());

static CLIPBOARD_BATCH_BUSY: AtomicBool = AtomicBool::new(false);

enum ClipboardPreDecoded {
    Html(Option<msnip_render::RgbaImage>),
    Image(Option<msnip_render::RgbaImage>),
    Files(Vec<(usize, msnip_render::RgbaImage)>),
}

/// Runs image/HTML decoding off the UI thread. Returns `None` for variants that
/// need no heavy decoding (text/empty), or the pre-decoded payload to apply.
fn prepare_clipboard_decode(
    content: &msnip_platform::clipboard_read::ClipboardContent,
) -> Option<ClipboardPreDecoded> {
    use msnip_platform::clipboard_read::ClipboardContent as CC;
    match content {
        CC::Html { html, .. } => Some(ClipboardPreDecoded::Html(render_html_pin_card(html, 2.0))),
        CC::ImageBytes(bytes) => {
            Some(ClipboardPreDecoded::Image(decode_image_bytes_rgba(bytes)))
        }
        CC::ImageFiles(paths) => {
            let existing: Vec<PathBuf> = paths
                .iter()
                .filter(|p| p.exists() && msnip_platform::clipboard_read::is_image_file_path(p))
                .take(8)
                .cloned()
                .collect();
            let decoded = existing
                .iter()
                .enumerate()
                .filter_map(|(i, p)| decode_image_file_rgba(p).map(|img| (i, img)))
                .collect();
            Some(ClipboardPreDecoded::Files(decoded))
        }
        _ => None,
    }
}

/// Called on the NSH UI thread (Thread 2) to apply clipboard paste results that
/// GDK delivered on GTK's main thread (Thread 1). Heavy image/HTML decoding runs
/// in `blocking` workers; pin insertion and signals stay on the UI thread.
pub fn process_pending_clipboard(sig: RunnerSignals) {
    if PENDING_CLIPBOARD_PASTE
        .lock()
        .map(|q| q.is_empty())
        .unwrap_or(true)
    {
        return;
    }
    if CLIPBOARD_BATCH_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            CLIPBOARD_BATCH_BUSY.store(false, Ordering::SeqCst);
        }
    }
    Owner::detached().run(|| {
        spawn(async move {
            let _busy_guard = BusyGuard;
            let batch: Vec<_> = PENDING_CLIPBOARD_PASTE
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            for (content, pos) in batch {
                match blocking(move || {
                    let pre = prepare_clipboard_decode(&content);
                    (content, pre)
                })
                .await
                {
                    Ok((content, pre)) => handle_clipboard_content(sig, content, pos, pre),
                    Err(e) => {
                        log::warn!("clipboard decode worker failed: {e}");
                        show_toast(sig, "剪贴板内容解码任务异常退出");
                    }
                }
            }
        });
    });
}

static LAST_CLIPBOARD_SIG: Mutex<Option<u64>> = Mutex::new(None);
static LAST_IMAGE_FILES: Mutex<Option<Vec<PathBuf>>> = Mutex::new(None);

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let step = (bytes.len() / 4096).max(1);
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(0x100000001b3);
        i += step;
    }
    h ^ (bytes.len() as u64)
}

fn clipboard_content_signature(content: &msnip_platform::clipboard_read::ClipboardContent) -> u64 {
    use msnip_platform::clipboard_read::ClipboardContent as CC;
    match content {
        CC::Empty => 1,
        CC::Text(t) => fnv1a_hash(t.as_bytes()) ^ 0x1111,
        CC::Html { html, .. } => fnv1a_hash(html.as_bytes()) ^ 0x2222,
        CC::ImageBytes(b) => fnv1a_hash(b) ^ 0x3333,
        CC::ImageFiles(paths) => {
            let s = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("|");
            fnv1a_hash(s.as_bytes()) ^ 0x4444
        }
    }
}

/// F3 paste entry: reads system clipboard asynchronously and converts to pin(s).
/// Follows Snipaste's two signature behaviors:
/// - Pasting the same unchanged content while closed pins exist recovers the last closed pin.
/// - Pasting the same image file(s) twice converts the file path itself into a text card.
pub fn paste_clipboard(_sig: RunnerSignals, pos: Option<(f64, f64)>) {
    // Reader callback runs on GTK main thread (Thread 1); only push to a
    // thread-safe queue and let the NSH UI thread apply signals.
    msnip_platform::clipboard_read::read_clipboard_async(move |content| {
        if let Ok(mut q) = PENDING_CLIPBOARD_PASTE.lock() {
            q.push_back((content, pos));
        }
    });
}

pub fn paste_source(sig: RunnerSignals, source: PasteSource, pos: Option<(f64, f64)>) {
    use msnip_platform::clipboard_read::ClipboardContent as CC;
    match source {
        PasteSource::Clipboard => paste_clipboard(sig, pos),
        PasteSource::PlainText(t) => {
            handle_clipboard_content(sig, CC::Text(t), pos, None);
        }
        PasteSource::Html(h) => {
            handle_clipboard_content(sig, CC::Html { html: h, plain: String::new() }, pos, None);
        }
        PasteSource::Files(files) => {
            let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            handle_clipboard_content(sig, CC::ImageFiles(paths), pos, None);
        }
    }
}

fn handle_clipboard_content(
    sig: RunnerSignals,
    content: msnip_platform::clipboard_read::ClipboardContent,
    pos: Option<(f64, f64)>,
    pre_decoded: Option<ClipboardPreDecoded>,
) {
    use msnip_platform::clipboard_read::ClipboardContent as CC;
    let pool = PinPoolStore::global();
    let cfg = ConfigStore::global().snapshot();
    let glow = cfg.pin_glow_strength;

    // Ensure pasted pin appears immediately even when pins were hidden.
    let reveal_pins = |sig: RunnerSignals| {
        sig.pins_hidden.set(false);
        bump_pins(sig);
    };

    match &content {
        CC::Empty => {
            if pool.closed_count() > 0 {
                if let Some((_, _, msg)) = pool.restore_last_closed() {
                    reveal_pins(sig);
                    show_toast(sig, format!("{msg}（剪贴板为空，恢复关闭贴图）"));
                    return;
                }
            }
            show_toast(sig, "剪贴板为空，没有可贴图的内容（支持图片/文字/色值/HTML/图片文件）");
            return;
        }
        CC::Text(t) => {
            if t.trim().is_empty() {
                if let Some((_, _, msg)) = pool.restore_last_closed() {
                    reveal_pins(sig);
                    show_toast(sig, msg);
                    return;
                }
            }
            let sig_hash = clipboard_content_signature(&content);
            if try_recover_on_repeat(sig_hash, pos, sig) {
                return;
            }
            if let Some((_, _, msg)) = pool.add_pin_from_text(t, glow) {
                remember_pasted(sig_hash);
                if let Some(p) = pos {
                    place_latest_pin_at(pool, p);
                }
                reveal_pins(sig);
                show_toast(sig, msg);
            } else if let Some((_, _, msg)) = pool.restore_last_closed() {
                reveal_pins(sig);
                show_toast(sig, msg);
            } else {
                show_toast(sig, "无法将剪贴板文本转换为贴图");
            }
            return;
        }
        CC::Html { html, plain } => {
            let sig_hash = clipboard_content_signature(&content);
            if try_recover_on_repeat(sig_hash, pos, sig) {
                return;
            }
            let card_opt = match pre_decoded {
                Some(ClipboardPreDecoded::Html(card)) => card,
                _ => render_html_pin_card(html, 2.0),
            };
            if let Some(card) = card_opt {
                let (slot, _) = pool.add_pin(card, "HTML 富文本贴图".to_owned(), glow);
                remember_pasted(sig_hash);
                if let Some(p) = pos {
                    pool.set_slot_position(slot, p.0, p.1);
                }
                reveal_pins(sig);
                show_toast(sig, "已贴出 HTML 富文本贴图");
                return;
            }
            if !plain.trim().is_empty() {
                if let Some((_, _, msg)) = pool.add_pin_from_text(plain, glow) {
                    remember_pasted(sig_hash);
                    reveal_pins(sig);
                    show_toast(sig, msg);
                    return;
                }
            }
            show_toast(sig, "HTML 内容为空，未生成贴图");
            return;
        }
        CC::ImageBytes(bytes) => {
            let sig_hash = clipboard_content_signature(&content);
            if try_recover_on_repeat(sig_hash, pos, sig) {
                return;
            }
            let img_opt = match pre_decoded {
                Some(ClipboardPreDecoded::Image(img)) => img,
                _ => decode_image_bytes_rgba(bytes),
            };
            let Some(img) = img_opt else {
                show_toast(sig, "剪贴板图像解码失败");
                return;
            };
            let (w, h) = (img.width, img.height);
            let (slot, _) = pool.add_pin(img, format!("剪贴板贴图 {w}×{h}"), glow);
            remember_pasted(sig_hash);
            if let Some(p) = pos {
                pool.set_slot_position(slot, p.0, p.1);
            }
            reveal_pins(sig);
            show_toast(sig, format!("已贴出剪贴板图片 {w}×{h}"));
            return;
        }
        CC::ImageFiles(paths) => {
            let existing: Vec<PathBuf> = paths.iter().filter(|p| p.exists()).take(8).cloned().collect();
            if existing.is_empty() {
                // Non-image or nonexistent paths -> paste path text itself.
                let txt = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
                if let Some((_, _, msg)) = pool.add_pin_from_text(&txt, glow) {
                    if let Some(p) = pos {
                        place_latest_pin_at(pool, p);
                    }
                    reveal_pins(sig);
                    show_toast(sig, msg);
                }
                return;
            }
            // Non-image files mixed in -> paste their paths as a text card (Snipaste rule).
            let all_images = existing.iter().all(|p| msnip_platform::clipboard_read::is_image_file_path(p));
            if !all_images {
                let txt = existing.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
                if let Some((_, _, msg)) = pool.add_pin_from_text(&txt, glow) {
                    reveal_pins(sig);
                    show_toast(sig, format!("已将非图片文件路径转为文本贴图：{msg}"));
                }
                return;
            }
            let prev_files = LAST_IMAGE_FILES.lock().ok().and_then(|g| g.clone());
            if prev_files.as_deref() == Some(existing.as_slice()) {
                // Second consecutive paste of same image files -> file path text card.
                let txt = existing.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
                if let Ok(mut g) = LAST_IMAGE_FILES.lock() {
                    *g = None;
                }
                if let Some((_, _, msg)) = pool.add_pin_from_text(&txt, glow) {
                    reveal_pins(sig);
                    show_toast(sig, format!("再次粘贴转为文件路径文本：{msg}"));
                }
                return;
            }

            let decoded_files: Vec<(usize, msnip_render::RgbaImage)> = match pre_decoded {
                Some(ClipboardPreDecoded::Files(v)) => v,
                _ => existing
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| decode_image_file_rgba(p).map(|img| (i, img)))
                    .collect(),
            };
            let mut added = 0usize;
            for (i, img) in decoded_files {
                if let Some(path) = existing.get(i) {
                    let (slot, _) = pool.add_pin(
                        img,
                        format!("文件贴图 {}", path.file_name().and_then(|s| s.to_str()).unwrap_or("")),
                        glow,
                    );
                    if let Some((px, py)) = pos {
                        pool.set_slot_position(slot, px + (i as f64) * 32.0, py + (i as f64) * 32.0);
                    }
                    added += 1;
                }
            }
            if let Ok(mut g) = LAST_IMAGE_FILES.lock() {
                *g = Some(existing.clone());
            }
            reveal_pins(sig);
            show_toast(sig, if added > 0 {
                format!("已贴出 {added} 张图片文件（再次按 F3 可贴出文件路径文本）")
            } else {
                "图片文件解码失败".to_owned()
            });
        }
    }
}

fn place_latest_pin_at(pool: &PinPoolStore, pos: (f64, f64)) {
    // Position the most recently created pin (highest unique id).
    let entries = pool.active_pin_entries();
    if let Some(last) = entries.last() {
        pool.set_slot_position(last.slot, pos.0, pos.1);
    }
}

fn remember_pasted(hash: u64) {
    if let Ok(mut g) = LAST_CLIPBOARD_SIG.lock() {
        *g = Some(hash);
    }
    if let Ok(mut g) = LAST_IMAGE_FILES.lock() {
        *g = None;
    }
}

fn try_recover_on_repeat(hash: u64, pos: Option<(f64, f64)>, sig: RunnerSignals) -> bool {
    let prev = LAST_CLIPBOARD_SIG.lock().ok().and_then(|g| *g);
    let pool = PinPoolStore::global();
    if prev == Some(hash) && pool.closed_count() > 0 {
        if let Some((_, _, msg)) = pool.restore_last_closed() {
            sig.pins_hidden.set(false);
            bump_pins(sig);
            show_toast(sig, format!("{msg}（剪贴板未变，恢复关闭贴图）"));
            let _ = pos;
            return true;
        }
    }
    false
}

// ============================================================================
// Independent window capture with transparent native shadow (KWin CaptureWindow)
// ============================================================================

pub fn run_window_shadow_capture(sig: WindowShadowSignals, to_clipboard: bool, point: Option<Point>) {
    let store = CaptureSessionStore::global();
    let (cached_windows, sel) = store.read(|s| (s.windows.clone(), s.selection));
    let target_sel_pt = point.or_else(|| sel.map(|r| Point::new(r.mid_x(), r.mid_y())));

    Owner::detached().run(|| {
        spawn(async move {
            // Prefer fresh window list when invoked from toolbar/CLI outside overlay.
            let cached = (*cached_windows).clone();
            let point = target_sel_pt;
            let job = blocking(move || {
                let (fresh, active_id) = msnip_platform::query_desktop_windows()
                    .unwrap_or_else(|_| (cached, None));
                let target = pick_active_window(&fresh, active_id.as_deref(), point);
                target.ok_or_else(|| "未找到可截图的目标窗口".to_owned()).and_then(|w| {
                    msnip_platform::capture_window_shadow_frame(&w.id, true)
                        .map(|(frame, rect)| (w, frame, rect))
                })
            })
            .await;

            match job {
                Ok(Ok((win, frame, logical_rect))) => {
                    let img = msnip_render::RgbaImage {
                        width: frame.width,
                        height: frame.height,
                        scale_factor: frame.scale_factor.max(0.25),
                        rgba: frame.rgba.to_vec(),
                    };
                    let (w, h) = (img.width, img.height);
                    // `last_snip_rect` is stored in desktop logical coordinates.
                    let logical_sel = win.bounds_with_shadow;
                    let png = encode_png_bytes(&img);
                    if to_clipboard {
                        if let Some(png_bytes) = png.clone() {
                            record_successful_bake(&img, &png_bytes, logical_sel);
                            let res = write_image_smart(png_bytes, None, false, false);
                            match res {
                                Ok(_) => {
                                    sig.overlay_open.set(false);
                                    sig.history_rev.update(|v| *v = v.wrapping_add(1));
                                    set_toast_sig(sig.toast_msg, format!("已复制独立窗口透明阴影截图 {}×{} px", w, h));
                                }
                                Err(e) => set_toast_sig(sig.toast_msg, format!("复制窗口截图失败: {e}")),
                            }
                        }
                        return;
                    }

                    let cfg = ConfigStore::global().snapshot();
                    // `add_pin_at` takes the outer pin-window origin; inner image is
                    // inset by `PIN_GLOW_PADDING` (matches `bake_and_pin`/`launch_snip`).
                    let pad = PIN_GLOW_PADDING as f64;
                    let pos = Some((
                        win.bounds_with_shadow.x - pad,
                        win.bounds_with_shadow.y - pad,
                    ));
                    let _ = logical_rect;
                    let _rev_slot = PinPoolStore::global().add_pin_at(
                        img,
                        format!("窗口 {} ({w}×{h})", win.title),
                        cfg.pin_glow_strength,
                        pos,
                        1.0,
                    );
                    sig.pins_hidden.set(false);
                    let pool = PinPoolStore::global();
                    sig.pin_rev.set(pool.bump());
                    sig.overlay_open.set(false);
                    sig.history_rev.update(|v| *v = v.wrapping_add(1));
                    set_toast_sig(sig.toast_msg, format!("已贴出「{}」的透明阴影窗口截图", short_title(&win.title)));
                }
                Ok(Err(err)) => {
                    log::warn!("Window shadow capture failed: {err}");
                    set_toast_sig(sig.toast_msg, format!("独立窗口截图失败：{err}"));
                }
                Err(e) => {
                    log::warn!("Window shadow capture task error: {e}");
                    set_toast_sig(sig.toast_msg, format!("独立窗口截图任务异常: {e}"));
                }
            }
        });
    });
}

fn short_title(t: &str) -> String {
    if t.chars().count() > 18 {
        format!("{}…", t.chars().take(18).collect::<String>())
    } else {
        t.to_owned()
    }
}
