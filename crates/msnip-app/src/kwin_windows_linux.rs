//! KWin window enumeration (non-interactive KWin JS script -> `callDBus` callback)
//! plus KWin `ScreenShot2` window-shadow and area capture backends.

#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use nsh_platform_linux::gtk4::{gio, prelude::*};

use crate::capture_linux::{
    capture_kwin_area_frame, capture_kwin_window_shadow_frame,
};
use crate::kglobalaccel_linux::session_bus_main;

const LIST_OBJECT_PATH: &str = "/org/msnip/WinList";
const LIST_IFACE: &str = "org.msnip.WinList";
const LIST_IFACE_XML: &str = r#"<node>
  <interface name="org.msnip.WinList">
    <method name="report">
      <arg type="s" name="envelope" direction="in"/>
    </method>
  </interface>
</node>"#;

static PENDING: OnceLock<Mutex<HashMap<String, mpsc::Sender<String>>>> = OnceLock::new();
static QUERY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static BUS_UNIQUE_NAME: OnceLock<String> = OnceLock::new();
static SCRIPT_SEQ: AtomicU64 = AtomicU64::new(1);
static OBJ_REGISTERED: std::sync::Once = std::sync::Once::new();

/// Registers KWin window-list, shadow window capture, and area capture hooks.
/// Must be called on the main thread (registers D-Bus callback object).
pub fn register_kwin_window_hooks() {
    if let Some(bus) = session_bus_main() {
        if let Some(unique) = bus.unique_name() {
            let _ = BUS_UNIQUE_NAME.set(unique.to_string());
        }
        OBJ_REGISTERED.call_once(|| {
            register_report_object(&bus);
        });
    }

    msnip_platform::register_window_list_hook(query_kwin_windows_json);
    msnip_platform::register_window_shadow_capture_hook(
        |handle, shadow| capture_kwin_window_shadow_frame(handle, shadow),
    );
    msnip_platform::register_area_capture_hook(capture_kwin_area_frame);
}

fn register_report_object(bus: &gio::DBusConnection) {
    let Ok(node) = gio::DBusNodeInfo::for_xml(LIST_IFACE_XML) else {
        return;
    };
    let Some(info) = node.lookup_interface(LIST_IFACE) else {
        return;
    };
    if let Err(e) = bus
        .register_object(LIST_OBJECT_PATH, &info)
        .method_call(|_conn, _sender, _path, _iface, method, params, invocation| {
            if method == "report" {
                if let Some(env_str) = params.child_value(0).get::<String>() {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&env_str) {
                        let token = val.get("token").and_then(|v| v.as_str()).unwrap_or("");
                        let payload = val.get("payload").map(|p| p.to_string()).unwrap_or_default();
                        if !token.is_empty() {
                            if let Some(sender) = PENDING
                                .get_or_init(|| Mutex::new(HashMap::new()))
                                .lock()
                                .ok()
                                .and_then(|mut map| map.remove(token))
                            {
                                let _ = sender.send(payload);
                            }
                        }
                    }
                }
            }
            invocation.return_value(None);
        })
        .build()
    {
        log::warn!("register KWin report D-Bus object failed: {e}");
    }
}

/// Returns JSON `{"windows":[...], "activeWindowId":"..."}` from KWin.
/// Runs on a background worker thread (non-blocking to the GTK main loop).
pub fn query_kwin_windows_json() -> Result<String, String> {
    let _guard = QUERY_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let dest = BUS_UNIQUE_NAME
        .get()
        .cloned()
        .ok_or_else(|| "KWin 窗口列表回调总线未初始化".to_owned())?;

    let seq = SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let token = format!("t{pid}_{seq}");
    let plugin_name = format!("msnip_winlist_{pid}_{seq}");
    let js_path = std::env::temp_dir().join(format!("msnip-winlist-{pid}-{seq}.js"));

    let (tx, rx) = mpsc::channel::<String>();
    PENDING
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| "窗口查询锁异常")?
        .insert(token.clone(), tx);

    let script_text = build_window_list_script(&dest, &token);
    if let Err(e) = std::fs::write(&js_path, script_text) {
        if let Ok(mut map) = PENDING.get().unwrap().lock() {
            map.remove(&token);
        }
        return Err(format!("写入 KWin 脚本临时文件失败: {e}"));
    }

    let result = run_kwin_script_and_wait(&js_path, &plugin_name, &rx);

    // Cleanup always (best-effort script unload + remove temp file + pending entry).
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        let _ = bus.call_sync(
            Some("org.kde.KWin"),
            "/Scripting",
            "org.kde.kwin.Scripting",
            "unloadScript",
            Some(&(plugin_name.as_str(),).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            1500,
            gio::Cancellable::NONE,
        );
    }
    let _ = std::fs::remove_file(&js_path);
    if let Ok(mut map) = PENDING.get().unwrap().lock() {
        map.remove(&token);
    }
    result
}

fn run_kwin_script_and_wait(
    js_path: &std::path::Path,
    plugin_name: &str,
    rx: &mpsc::Receiver<String>,
) -> Result<String, String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| format!("连接会话 D-Bus 失败: {e}"))?;
    let path_str = js_path.to_string_lossy().to_string();
    bus.call_sync(
        Some("org.kde.KWin"),
        "/Scripting",
        "org.kde.kwin.Scripting",
        "loadScript",
        Some(&(path_str.as_str(), plugin_name).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )
    .map_err(|e| format!("KWin loadScript 失败: {e}"))?;
    bus.call_sync(
        Some("org.kde.KWin"),
        "/Scripting",
        "org.kde.kwin.Scripting",
        "start",
        None,
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )
    .map_err(|e| format!("KWin start 脚本失败: {e}"))?;

    rx.recv_timeout(Duration::from_millis(1200))
        .map_err(|_| "KWin 窗口列表查询超时（1.2s 未返回窗口信息）".to_owned())
}

fn build_window_list_script(dest_bus: &str, token: &str) -> String {
    // `callDBus` with a single JSON string arg was verified on this KWin build.
    format!(
        r#"
function cleanId(u) {{ return String(u || "").replace(/[{{}}]/g, ""); }}
function rectOf(r) {{
    if (!r) return {{x:0,y:0,w:0,h:0}};
    return {{x: Number(r.x), y: Number(r.y), w: Number(r.width), h: Number(r.height)}};
}}
var arr = [];
var list = workspace.windowList();
for (var i = 0; i < list.length; i++) {{
    var w = list[i];
    if (!w) continue;
    var ds = [];
    try {{
        for (var j = 0; j < w.desktops.length; j++) {{
            var d = w.desktops[j];
            ds.push(Number((d && d.x11DesktopNumber) || 1));
        }}
    }} catch (e) {{}}
    var sid = cleanId(w.internalId);
    if (!sid) continue;
    arr.push({{
        id: sid,
        caption: String(w.caption || ""),
        resourceClass: String(w.resourceClass || ""),
        pid: Number(w.pid || 0),
        frame: rectOf(w.frameGeometry),
        client: rectOf(w.clientGeometry),
        buf: rectOf(w.bufferGeometry),
        stack: Number(w.stackingOrder || 0),
        layer: Number(w.layer || 2),
        minimized: Boolean(w.minimized),
        hidden: Boolean(w.hidden),
        skipTaskbar: Boolean(w.skipTaskbar),
        normalWindow: Boolean(w.normalWindow),
        dialog: Boolean(w.dialog),
        targetScale: Number(w.targetScale || 1),
        desktops: ds,
        onAllDesktops: Boolean(w.onAllDesktops)
    }});
}}
var activeId = "";
try {{
    if (workspace.activeWindow) activeId = cleanId(workspace.activeWindow.internalId);
}} catch (e) {{}}
var currentDesktopNum = 1;
try {{
    if (workspace.currentDesktop) currentDesktopNum = Number(workspace.currentDesktop.x11DesktopNumber || 1);
}} catch (e) {{}}
var payload = {{ windows: arr, activeWindowId: activeId, currentDesktop: currentDesktopNum }};
var envelope = JSON.stringify({{ token: {token_lit}, payload: payload }});
callDBus({dest_lit}, "{path}", "{iface}", "report", envelope);
"#,
        token_lit = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".into()),
        dest_lit = serde_json::to_string(dest_bus).unwrap_or_else(|_| "\"\"".into()),
        path = LIST_OBJECT_PATH,
        iface = LIST_IFACE,
    )
}

