//! Single-instance Unix-socket IPC for CLI command forwarding.
//!
//! When `msnip-app <args>` runs and an instance with the same app id is already
//! running, the new process writes its command line to the existing instance's
//! Unix socket and exits immediately without ever starting GTK/NSH windows.
//! Users can therefore bind commands like `msnip-app snip`, `msnip-app paste`,
//! `msnip-app toggle-images` to KDE custom shortcuts and bypass the Portal.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use msnip_core::commands::{AppCommand, parse_cli_args};

const IO_TIMEOUT_SECS: u64 = 4;

/// Receives `(args, cwd)` lines from second launches.
pub fn socket_path_for(app_id: &str) -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            #[cfg(unix)]
            let uid = unsafe { libc::getuid() };
            #[cfg(not(unix))]
            let uid = 0u32;
            std::env::temp_dir().join(format!("msnip-uid-{uid}"))
        });
    let safe_id: String = app_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    base.join("msnip").join(format!("{safe_id}.sock"))
}

/// Tries to forward `args` to an already-running instance. Returns `true` when
/// the running instance acknowledged receipt (caller must exit immediately).
pub fn forward_to_running(app_id: &str, args: &[String]) -> bool {
    forward_to_path(&socket_path_for(app_id), args)
}

pub fn forward_to_path(path: &Path, args: &[String]) -> bool {
    #[cfg(unix)]
    {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        let Ok(stream) = UnixStream::connect(path) else {
            return false;
        };
        let timeout = Duration::from_secs(IO_TIMEOUT_SECS);
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let payload = serde_json::json!({ "args": args, "cwd": cwd }).to_string() + "\n";
        let mut writer = stream;
        if writer.write_all(payload.as_bytes()).is_err() || writer.flush().is_err() {
            return false;
        }
        let mut reader = BufReader::new(&mut writer);
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return false;
        }
        serde_json::from_str::<serde_json::Value>(&line)
            .ok()
            .is_some_and(|v| {
                v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false)
                    && v.get("handled").and_then(|b| b.as_bool()).unwrap_or(true)
            })
    }
    #[cfg(not(unix))]
    {
        let _ = (path, args);
        false
    }
}

pub struct IpcServer {
    path: PathBuf,
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Starts listening on the app's Unix socket. Returns the server handle (keep it
/// alive for the app's lifetime) and a `Receiver` of parsed `AppCommand`s.
/// The returned `Receiver` has an associated background thread forwarding
/// into it; each received item is `(AppCommand, caller_cwd, reply_sender)`.
pub fn start_server(app_id: &str) -> Result<(IpcServer, Receiver<(AppCommand, String, mpsc::Sender<bool>)>), String>
{
    start_server_at(socket_path_for(app_id))
}

pub fn start_server_at(
    path: PathBuf,
) -> Result<(IpcServer, Receiver<(AppCommand, String, mpsc::Sender<bool>)>), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        use std::os::unix::net::{UnixListener, UnixStream};

        if let Some(parent) = path.parent() {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true).mode(0o700);
            b.create(parent)
                .map_err(|e| format!("create ipc dir failed: {e}"))?;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }

        let bind_listener = |p: &Path| UnixListener::bind(p);
        let listener = match bind_listener(&path) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                // A concurrent starter owns a live socket, or a crashed one left a stale file.
                if UnixStream::connect(&path).is_ok() {
                    return Err("another instance is already listening on the IPC socket".into());
                }
                let _ = std::fs::remove_file(&path);
                bind_listener(&path).map_err(|e2| format!("bind ipc socket failed: {e2}"))?
            }
            Err(e) => return Err(format!("bind ipc socket failed: {e}")),
        };
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));

        let (tx, rx) = mpsc::channel::<(AppCommand, String, mpsc::Sender<bool>)>();
        std::thread::Builder::new()
            .name("msnip-ipc-listener".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    let Ok(stream) = incoming else { continue };
                    handle_client(stream, &tx);
                }
            })
            .map_err(|e| format!("spawn ipc thread failed: {e}"))?;

        Ok((IpcServer { path }, rx))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err("IPC socket server is only supported on Unix".into())
    }
}

#[cfg(unix)]
fn handle_client(
    mut stream: std::os::unix::net::UnixStream,
    tx: &mpsc::Sender<(AppCommand, String, mpsc::Sender<bool>)>,
) {
    use std::io::{BufRead, BufReader, Write};
    use std::time::Duration;

    let _ = stream.set_read_timeout(Some(Duration::from_secs(IO_TIMEOUT_SECS)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(IO_TIMEOUT_SECS)));
    let cloned = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(cloned);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let parsed: Option<serde_json::Value> = serde_json::from_str(&line).ok();
    let Some(val) = parsed else { return };
    let args: Vec<String> = val
        .get("args")
        .and_then(|a| a.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let cwd = val.get("cwd").and_then(|c| c.as_str()).unwrap_or("").to_owned();

    let cmd = if args.is_empty() {
        Some(AppCommand::BringToFront)
    } else {
        parse_cli_args(&args, &cwd)
    };
    if let Some(cmd) = cmd {
        let (done_tx, done_rx) = mpsc::channel::<bool>();
        if tx.send((cmd, cwd, done_tx)).is_err() {
            let _ = stream.write_all(b"{\"ok\":false,\"error\":\"instance shutting down\"}\n");
            return;
        }
        // Wait briefly for the main thread to accept execution (not full snip completion).
        let accepted = done_rx.recv_timeout(Duration::from_millis(1500)).unwrap_or(true);
        let reply = format!("{{\"ok\":{}}}\n", if accepted { "true" } else { "false" });
        let _ = stream.write_all(reply.as_bytes());
        let _ = stream.flush();
    } else {
        let _ = stream.write_all(b"{\"ok\":false,\"handled\":false}\n");
        let _ = stream.flush();
    }
}

/// Non-blocking drain of all pending IPC commands; acknowledges each to its
/// caller right after the handler runs (or via `defer_ack`).
pub fn drain_ipc_commands(
    rx: &Receiver<(AppCommand, String, mpsc::Sender<bool>)>,
) -> Vec<(AppCommand, String, mpsc::Sender<bool>)> {
    let mut out = Vec::new();
    while let Ok(item) = rx.try_recv() {
        out.push(item);
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ipc_forwards_args_to_server_once() {
        let dir = std::env::temp_dir().join(format!("msnip-ipc-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("test.sock");
        let _ = std::fs::remove_file(&sock);

        let (server, rx) = start_server_at(sock.clone()).unwrap();
        let sock_client = sock.clone();
        let handle = std::thread::spawn(move || {
            forward_to_path(&sock_client, &["snip".to_owned(), "--full".to_owned(), "-o".to_owned(), "clipboard".to_owned()])
        });
        let (cmd, cwd, ack) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(
            cmd,
            AppCommand::Snip {
                output: msnip_core::commands::SnipOutput::Clipboard,
                ..
            }
        ));
        assert!(!cwd.is_empty(), "caller cwd must travel with IPC command");
        let _ = ack.send(true);
        assert!(handle.join().unwrap());
        drop(server);
        assert!(!sock.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_unhandled_command_is_not_acknowledged_as_success() {
        let dir = std::env::temp_dir().join(format!("msnip-ipc-unhandled-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("test.sock");
        let _ = std::fs::remove_file(&sock);

        let (server, _rx) = start_server_at(sock.clone()).unwrap();
        let handled = forward_to_path(&sock, &["--help".to_owned()]);
        assert!(!handled, "unhandled --help must not return true");
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
