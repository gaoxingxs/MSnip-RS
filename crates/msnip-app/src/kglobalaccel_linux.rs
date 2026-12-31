//! Native KDE `org.kde.KGlobalAccel` D-Bus global hotkey backend.
//!
//! Unlike `org.freedesktop.portal.GlobalShortcuts`, KGlobalAccel lets an
//! unprivileged desktop app register F1 / F3 / Shift+F3 directly on KDE Plasma
//! without a Portal permission dialog on every session change. Presses arrive
//! as `org.kde.kglobalaccel.Component` `globalShortcutPressed` signals.

#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use msnip_core::global_hotkeys::{
    GlobalHotkeyAction, hotkey_to_qt_key, normalize_hotkey,
};
use nsh_platform_linux::gtk4::{gio, glib, prelude::*};

const COMPONENT_LABEL: &str = "MSnip-RS";
const KGA_SERVICE: &str = "org.kde.kglobalaccel";
const KGA_PATH: &str = "/kglobalaccel";
const KGA_IFACE: &str = "org.kde.KGlobalAccel";
const COMP_IFACE: &str = "org.kde.kglobalaccel.Component";

thread_local! {
    static MAIN_BUS: RefCell<Option<gio::DBusConnection>> = const { RefCell::new(None) };
    static SUB_GUARD: RefCell<Option<gio::SignalSubscription>> = const { RefCell::new(None) };
    static SUBSCRIBED_COMPONENT: RefCell<Option<String>> = const { RefCell::new(None) };
    static REGISTERED_ACTIONS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static CALLBACK: RefCell<Option<Arc<dyn Fn(&str) + Send + Sync>>> = const { RefCell::new(None) };
}

fn component_unique() -> String {
    let app_id = std::env::var("MSNIP_APP_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "io.github.gaoxingxs.msnip".to_owned());
    format!("{app_id}.native")
}

/// Returns the main-thread session bus connection (reused across calls).
pub fn session_bus_main() -> Option<gio::DBusConnection> {
    MAIN_BUS.with(|b| {
        if let Some(existing) = b.borrow().clone() {
            return Some(existing);
        }
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
        *b.borrow_mut() = Some(bus.clone());
        Some(bus)
    })
}

pub fn kglobalaccel_available() -> bool {
    let Some(bus) = session_bus_main() else {
        return false;
    };
    let Ok(reply) = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&("org.kde.kglobalaccel",).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1500,
        gio::Cancellable::NONE,
    ) else {
        return false;
    };
    reply.child_value(0).get::<bool>().unwrap_or(false)
}

fn call_kga(
    bus: &gio::DBusConnection,
    method: &str,
    params: Option<&glib::Variant>,
) -> Result<glib::Variant, String> {
    bus.call_sync(
        Some(KGA_SERVICE),
        KGA_PATH,
        KGA_IFACE,
        method,
        params,
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )
    .map_err(|e| format!("KGlobalAccel.{method} failed: {e}"))
}

fn action_id_for(action: GlobalHotkeyAction) -> Vec<String> {
    vec![
        component_unique(),
        action.key_id().to_owned(),
        COMPONENT_LABEL.to_owned(),
        action.label().to_owned(),
    ]
}

/// Runs `apply_kglobalaccel` on GTK's main context (Thread 1), so D-Bus signal
/// subscriptions are pumped by the GTK main loop and all thread_locals are on
/// that single thread. Safe to call from NSH's engine thread (Thread 2).
pub fn apply_kglobalaccel_on_main_thread(
    enabled: bool,
    desired: HashMap<String, String>,
    on_action: Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<String, String> {
    let ctx = glib::MainContext::default();
    if ctx.is_owner() {
        return apply_kglobalaccel(enabled, &desired, on_action);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    ctx.invoke(move || {
        let _ = tx.send(apply_kglobalaccel(enabled, &desired, on_action));
    });
    rx.recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|_| Err("KGlobalAccel main-context apply timeout".into()))
}

/// Reconciles KGlobalAccel bindings with `AppConfig` on GTK's main thread.
pub fn apply_kglobalaccel(
    enabled: bool,
    desired: &HashMap<String, String>,
    on_action: Arc<dyn Fn(&str) + Send + Sync>,
) -> Result<String, String> {
    if !enabled {
        let Some(bus) = session_bus_main() else {
            return Ok("全局热键已关闭".into());
        };
        let keys: Vec<String> = REGISTERED_ACTIONS.with(|r| r.borrow().iter().cloned().collect());
        for key in keys {
            unregister_action(&bus, &key);
        }
        CALLBACK.with(|cb| *cb.borrow_mut() = None);
        return Ok("全局热键已关闭".to_owned());
    }

    if !kglobalaccel_available() {
        return Err("org.kde.kglobalaccel 服务不可用".into());
    }
    let bus = session_bus_main().ok_or_else(|| "无法连接会话 D-Bus".to_owned())?;

    // Ensure signal subscription & callback are set on the main thread.
    CALLBACK.with(|cb| *cb.borrow_mut() = Some(on_action));
    let comp_name = component_unique();
    let need_sub = SUBSCRIBED_COMPONENT.with(|sc| sc.borrow().as_deref() != Some(comp_name.as_str()));
    if need_sub {
        SUB_GUARD.with(|sub| {
            drop(sub.borrow_mut().take());
        });
        let guard = bus.subscribe_to_signal(
            None,
            Some(COMP_IFACE),
            Some("globalShortcutPressed"),
            None,
            Some(comp_name.as_str()),
            gio::DBusSignalFlags::NONE,
            |sig| {
                let params = sig.parameters;
                let action_key = params
                    .child_value(1)
                    .str()
                    .map(str::to_owned)
                    .or_else(|| params.child_value(1).get::<String>());
                if let Some(key) = action_key {
                    let cb = CALLBACK.with(|c| c.borrow().clone());
                    if let Some(cb) = cb {
                        cb(&key);
                    }
                }
            },
        );
        SUB_GUARD.with(|sub| *sub.borrow_mut() = Some(guard));
        SUBSCRIBED_COMPONENT.with(|sc| *sc.borrow_mut() = Some(comp_name));
    }

    let mut bound_count = 0usize;
    let mut conflicts = Vec::new();
    let mut still_desired = HashSet::new();

    for action in GlobalHotkeyAction::ALL {
        let action_key = action.key_id().to_owned();
        still_desired.insert(action_key.clone());

        let configured = desired
            .get(&action_key)
            .and_then(|s| if s.trim().is_empty() { None } else { normalize_hotkey(s) })
            .or_else(|| {
                if desired.get(&action_key).is_some_and(|s| s.trim().is_empty()) {
                    None
                } else {
                    normalize_hotkey(action.default_hotkey())
                }
            });

        // Default keys contain ONLY the primary default (never the alias); alias is
        // a secondary active binding only while the primary stays at default.
        let mut default_qt_keys: Vec<i32> = Vec::new();
        if let Some(dq) = normalize_hotkey(action.default_hotkey()).and_then(|s| hotkey_to_qt_key(&s)) {
            default_qt_keys.push(dq);
        }

        let mut qt_keys: Vec<i32> = Vec::new();
        if let Some(ref hk) = configured {
            if let Some(q) = hotkey_to_qt_key(hk) {
                qt_keys.push(q);
            }
        }
        // Secondary alias hotkeys (e.g. Alt+A alongside F1) only apply while the
        // user keeps the default hotkey — custom hotkeys never keep hidden aliases.
        let is_default_key = configured.as_deref() == normalize_hotkey(action.default_hotkey()).as_deref();
        if is_default_key {
            if let Some(alias) = action.alias_hotkey() {
                if let Some(aq) = hotkey_to_qt_key(alias) {
                    if !qt_keys.contains(&aq) {
                        qt_keys.push(aq);
                    }
                }
            }
        }

        let act_id = action_id_for(action);
        // GDBus `call_sync` requires `parameters` to be a TUPLE (`(as)`), never bare `as`.
        let reg_params: glib::Variant = (act_id.clone(),).to_variant();
        if let Err(err) = call_kga(&bus, "doRegister", Some(&reg_params)) {
            log::warn!("KGlobalAccel doRegister {} failed: {err}", action.key_id());
            continue;
        }

        // `setShortcut` takes a single `ai` (`QList<int>` = ONE QKeySequence, so
        // `[F1, Alt+A]` would mean the chord sequence "press F1 then Alt+A").
        // `setShortcutKeys` takes `a(ai)` (`QList<QKeySequence>` = alternatives),
        // where each single-stroke hotkey must be wrapped as `vec![q]`.
        // Flag bits (verified in libKGlobalAccelD):
        //   bit 0x2 (2) = SetPresentShortcut -> writes ACTIVE keys & registers grab
        //   bit 0x8 (8) = IsDefault          -> writes DEFAULT keys
        let default_seqs: Vec<Vec<i32>> = default_qt_keys.iter().map(|&q| vec![q]).collect();
        let qt_seqs: Vec<Vec<i32>> = qt_keys.iter().map(|&q| vec![q]).collect();

        let current_default = current_default_shortcut_seqs(&bus, &act_id);
        if current_default != default_seqs {
            if let Err(err) = call_kga(
                &bus,
                "setShortcutKeys",
                Some(&(act_id.clone(), qkey_seqs_param(&default_seqs), 10u32).to_variant()),
            ) {
                log::warn!(
                    "KGlobalAccel setShortcutKeys(default) {} failed: {err}",
                    action.key_id()
                );
            }
        }
        let current = current_shortcut_seqs(&bus, &act_id);
        if current != qt_seqs {
            let set_res = call_kga(
                &bus,
                "setShortcutKeys",
                Some(&(act_id.clone(), qkey_seqs_param(&qt_seqs), 2u32).to_variant()),
            );
            match set_res {
                Ok(reply) => {
                    // `setShortcutKeys` returns the resulting `QList<QKeySequence>`
                    // (`a(ai)`), NOT a bool and NOT a D-Bus Err on key conflicts.
                    // Detect refusal/occupation by comparing what KGlobalAccel
                    // actually kept against the requested sequences.
                    let returned = parse_qkey_seqs(&reply.child_value(0));
                    let applied = if qt_seqs.is_empty() {
                        returned.is_empty()
                    } else {
                        qt_seqs.iter().all(|want| returned.contains(want))
                    };
                    if !applied {
                        log::warn!(
                            "KGlobalAccel setShortcutKeys {} not applied (wanted {qt_seqs:?}, got {returned:?})",
                            action.key_id()
                        );
                        if let Some(q) = qt_keys.first().copied() {
                            conflicts.push(format!("{}（键位被占用或冲突 {q}）", action.label()));
                        }
                        continue;
                    }
                }
                Err(err) => {
                    log::warn!("KGlobalAccel setShortcutKeys {} failed: {err}", action.key_id());
                    if let Some(q) = qt_keys.first().copied() {
                        conflicts.push(format!("{}（键位冲突 {q}）", action.label()));
                    }
                    continue;
                }
            }
        }
        if !qt_keys.is_empty() {
            bound_count += 1;
            REGISTERED_ACTIONS.with(|r| {
                r.borrow_mut().insert(action_key.clone());
            });
        } else {
            REGISTERED_ACTIONS.with(|r| {
                r.borrow_mut().remove(&action_key);
            });
        }
    }

    // Unregister actions no longer present.
    let stale: Vec<String> = REGISTERED_ACTIONS.with(|r| {
        r.borrow()
            .iter()
            .filter(|k| !still_desired.contains(*k))
            .cloned()
            .collect()
    });
    for key in stale {
        unregister_action(&bus, &key);
        REGISTERED_ACTIONS.with(|r| {
            r.borrow_mut().remove(&key);
        });
    }

    let msg = if conflicts.is_empty() {
        format!("KGlobalAccel 原生直注册 · 已生效 {bound_count} 个快捷键（免 Portal 弹窗）")
    } else {
        format!("KGlobalAccel 已生效 {bound_count} 个 · 冲突：{}", conflicts.join("、"))
    };
    Ok(msg)
}

fn unregister_action(bus: &gio::DBusConnection, action_key: &str) {
    let params: (String, String) = (component_unique(), action_key.to_owned());
    let _ = bus.call_sync(
        Some(KGA_SERVICE),
        KGA_PATH,
        KGA_IFACE,
        "unregister",
        Some(&params.to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1500,
        gio::Cancellable::NONE,
    );
}

fn normalize_key_seqs(raw: Vec<Vec<i32>>) -> Vec<Vec<i32>> {
    raw.into_iter()
        .map(|seq| seq.into_iter().filter(|&k| k != -1).collect::<Vec<_>>())
        .filter(|seq| !seq.is_empty() && !seq.iter().all(|&k| k == 0))
        .collect()
}

fn current_shortcut_seqs(bus: &gio::DBusConnection, act_id: &Vec<String>) -> Vec<Vec<i32>> {
    let Ok(reply) = bus.call_sync(
        Some(KGA_SERVICE),
        KGA_PATH,
        KGA_IFACE,
        "shortcutKeys",
        Some(&(act_id.clone(),).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    ) else {
        return Vec::new();
    };
    parse_qkey_seqs(&reply.child_value(0))
}

fn current_default_shortcut_seqs(bus: &gio::DBusConnection, act_id: &Vec<String>) -> Vec<Vec<i32>> {
    let Ok(reply) = bus.call_sync(
        Some(KGA_SERVICE),
        KGA_PATH,
        KGA_IFACE,
        "defaultShortcutKeys",
        Some(&(act_id.clone(),).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    ) else {
        return Vec::new();
    };
    parse_qkey_seqs(&reply.child_value(0))
}

/// Encodes `QList<QKeySequence>` for D-Bus as `a(ai)`: QtDBus serializes each
/// `QKeySequence` as an `(ai)` struct/tuple, so each inner key list is wrapped
/// in a 1-tuple (plain `Vec<Vec<i32>>` would encode as `aai` and be rejected).
fn qkey_seqs_param(seqs: &[Vec<i32>]) -> Vec<(Vec<i32>,)> {
    seqs.iter().map(|seq| (seq.clone(),)).collect()
}

/// Decodes `QList<QKeySequence>` (`a(ai)`), unwrapping each `(ai)` tuple.
fn parse_qkey_seqs(variant: &glib::Variant) -> Vec<Vec<i32>> {
    if !variant.is_container() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(variant.n_children());
    for i in 0..variant.n_children() {
        let item = variant.child_value(i);
        let keys: Option<Vec<i32>> = if item.type_().is_subtype_of(glib::VariantTy::TUPLE) {
            item.try_child_get::<Vec<i32>>(0).ok().flatten()
        } else {
            item.get::<Vec<i32>>()
        };
        if let Some(k) = keys {
            out.push(k);
        }
    }
    normalize_key_seqs(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_shortcut_keys_params_and_reply_use_qt_sequence_signature() {
        let act_id = vec!["app".to_owned(), "snip".to_owned()];
        let f1 = 0x0100_0030;
        let alt_a = 0x0800_0000 | 0x41;
        let seqs = vec![vec![f1], vec![alt_a]];
        // Exact D-Bus signature for (as actionId, a(ai) keys, u flags) is `(asa(ai)u)`.
        let params = (act_id.clone(), qkey_seqs_param(&seqs), 2u32).to_variant();
        assert_eq!(
            params.type_().to_string(),
            "(asa(ai)u)",
            "setShortcutKeys params must be (as, a(ai), u), got {}",
            params.type_()
        );
        assert_eq!(parse_qkey_seqs(&params.child_value(1)), seqs);

        // Empty key list must STILL carry element type `(ai)` (`a(ai)`), never bare `a`.
        let empty_params = (act_id, qkey_seqs_param(&[]), 2u32).to_variant();
        assert_eq!(empty_params.type_().to_string(), "(asa(ai)u)");
        assert!(parse_qkey_seqs(&empty_params.child_value(1)).is_empty());
    }
}
