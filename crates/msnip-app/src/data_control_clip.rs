//! Focus-independent clipboard reader for KDE Wayland via `ext_data_control_manager_v1`.
//!
//! On KDE Plasma Wayland, KWin's standard `wl_data_device` deliberately serves an
//! empty placeholder offer (`application/x-kde-onlyReplaceEmpty`) to windows that do
//! not hold keyboard focus — which is always the case when the user presses global
//! F3 inside another app. KWin's `ext_data_control_v1` protocol exists specifically
//! for clipboard managers to read the real selection without window focus or an
//! input-event serial. Implemented directly over a short-lived Wayland Unix socket
//! with `libc` (`sendmsg`/`recvmsg` SCM_RIGHTS) so no extra crates or GTK windows
//! are needed, and runs on a worker thread with strict deadlines.

#![cfg(target_os = "linux")]

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use msnip_platform::clipboard_read::ClipboardContent;

struct DcConnection {
    stream: UnixStream,
    buf: Vec<u8>,
    fds: VecDeque<RawFd>,
    next_id: u32,
    registry_id: u32,
    globals: HashMap<String, (u32, u32)>,
    device_id: Option<u32>,
    offers: HashMap<u32, Vec<String>>,
    cur_offer: Option<u32>,
    cur_mimes: Vec<String>,
    pending_cbs: HashSet<u32>,
    done_cbs: HashSet<u32>,
}

impl DcConnection {
    fn connect_wayland() -> Result<UnixStream, String> {
        let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
        let wd = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-1".into());
        let path = if wd.starts_with('/') { wd } else { format!("{rt}/{wd}") };
        let stream = UnixStream::connect(&path).map_err(|e| format!("连接 Wayland socket 失败: {e}"))?;
        stream
            .set_nonblocking(true)
            .map_err(|e| format!("设置 Wayland socket 非阻塞失败: {e}"))?;
        Ok(stream)
    }

    fn new() -> Result<Self, String> {
        let stream = Self::connect_wayland()?;
        let mut c = Self {
            stream,
            buf: Vec::new(),
            fds: VecDeque::new(),
            next_id: 2,
            registry_id: 2,
            globals: HashMap::new(),
            device_id: None,
            offers: HashMap::new(),
            cur_offer: None,
            cur_mimes: Vec::new(),
            pending_cbs: HashSet::new(),
            done_cbs: HashSet::new(),
        };
        c.send_msg(1, 1, &2u32.to_ne_bytes(), &[])?; // get_registry(2)
        let cb1 = c.alloc_id();
        c.pending_cbs.insert(cb1);
        c.send_msg(1, 0, &cb1.to_ne_bytes(), &[])?; // sync(cb1)
        c.wait_cb(cb1, Duration::from_millis(1500))?;

        let (dc_name, dc_ver) = c
            .globals
            .get("ext_data_control_manager_v1")
            .copied()
            .ok_or_else(|| "合成器不支持 ext_data_control_manager_v1".to_owned())?;
        let dc_id = c.alloc_id();
        let mut body = dc_name.to_ne_bytes().to_vec();
        body.extend_from_slice(&enc_str("ext_data_control_manager_v1"));
        body.extend_from_slice(&1u32.min(dc_ver).to_ne_bytes());
        body.extend_from_slice(&dc_id.to_ne_bytes());
        c.send_msg(c.registry_id, 0, &body, &[])?; // wl_registry.bind

        let (seat_name, seat_ver) = c
            .globals
            .get("wl_seat")
            .copied()
            .ok_or_else(|| "缺少 wl_seat".to_owned())?;
        let seat_id = c.alloc_id();
        let mut sbody = seat_name.to_ne_bytes().to_vec();
        sbody.extend_from_slice(&enc_str("wl_seat"));
        sbody.extend_from_slice(&seat_ver.min(7).to_ne_bytes());
        sbody.extend_from_slice(&seat_id.to_ne_bytes());
        c.send_msg(c.registry_id, 0, &sbody, &[])?;

        let dev_id = c.alloc_id();
        let mut dbody = dev_id.to_ne_bytes().to_vec();
        dbody.extend_from_slice(&seat_id.to_ne_bytes());
        c.send_msg(dc_id, 1, &dbody, &[])?; // manager.get_data_device(id, seat)
        c.device_id = Some(dev_id);

        let cb2 = c.alloc_id();
        c.pending_cbs.insert(cb2);
        c.send_msg(1, 0, &cb2.to_ne_bytes(), &[])?;
        c.wait_cb(cb2, Duration::from_millis(1500))?;
        Ok(c)
    }

    fn alloc_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    fn send_msg(&mut self, obj: u32, op: u32, body: &[u8], fds: &[RawFd]) -> Result<(), String> {
        let size = 8 + body.len();
        debug_assert_eq!(size % 4, 0);
        let mut msg = Vec::with_capacity(size);
        msg.extend_from_slice(&obj.to_ne_bytes());
        let hdr_word: u32 = ((size as u32) << 16) | op;
        msg.extend_from_slice(&hdr_word.to_ne_bytes());
        msg.extend_from_slice(body);

        let fd = self.stream.as_raw_fd();
        let iov = libc::iovec {
            iov_base: msg.as_ptr() as *mut libc::c_void,
            iov_len: msg.len(),
        };
        let mut ctrl_buf = vec![0u8; if fds.is_empty() { 0 } else { unsafe { libc::CMSG_SPACE((fds.len() * 4) as u32) as usize } }];
        let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
        hdr.msg_iov = (&iov as *const libc::iovec).cast_mut() as *mut libc::iovec;
        hdr.msg_iovlen = 1;
        if !fds.is_empty() {
            hdr.msg_control = ctrl_buf.as_mut_ptr() as *mut libc::c_void;
            hdr.msg_controllen = ctrl_buf.len();
            unsafe {
                let cmsg = libc::CMSG_FIRSTHDR(&hdr);
                (*cmsg).cmsg_level = libc::SOL_SOCKET;
                (*cmsg).cmsg_type = libc::SCM_RIGHTS;
                (*cmsg).cmsg_len = libc::CMSG_LEN((fds.len() * 4) as u32) as usize;
                let data_ptr = libc::CMSG_DATA(cmsg) as *mut i32;
                for (i, f) in fds.iter().enumerate() {
                    data_ptr.add(i).write_unaligned(*f);
                }
            }
        }

        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut written = 0usize;
        while written < msg.len() {
            let n = if written == 0 {
                unsafe { libc::sendmsg(fd, &hdr, libc::MSG_NOSIGNAL) }
            } else {
                let mut riov = libc::iovec {
                    iov_base: unsafe { (msg.as_ptr() as *mut u8).add(written) as *mut libc::c_void },
                    iov_len: msg.len() - written,
                };
                let mut rhdr: libc::msghdr = unsafe { std::mem::zeroed() };
                rhdr.msg_iov = &mut riov;
                rhdr.msg_iovlen = 1;
                unsafe { libc::sendmsg(fd, &rhdr, libc::MSG_NOSIGNAL) }
            };
            if n > 0 {
                written += n as usize;
                continue;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock {
                if Instant::now() >= deadline {
                    return Err("发送 Wayland 消息超时".into());
                }
                let mut pfd = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
                unsafe { libc::poll(&mut pfd, 1, 50) };
                continue;
            }
            return Err(format!("发送 Wayland 消息失败: {err}"));
        }
        Ok(())
    }

    fn pump(&mut self, timeout_ms: i32) -> Result<(), String> {
        let fd = self.stream.as_raw_fd();
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let pr = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if pr < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                return Ok(());
            }
            return Err(format!("poll Wayland socket 失败: {e}"));
        }

        loop {
            let mut tmp = vec![0u8; 65536];
            let iov = libc::iovec { iov_base: tmp.as_mut_ptr() as *mut libc::c_void, iov_len: tmp.len() };
            let mut ctrl = [0u8; 512];
            let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
            hdr.msg_iov = (&iov as *const libc::iovec).cast_mut() as *mut libc::iovec;
            hdr.msg_iovlen = 1;
            hdr.msg_control = ctrl.as_mut_ptr() as *mut libc::c_void;
            hdr.msg_controllen = ctrl.len();
            let n = unsafe { libc::recvmsg(fd, &mut hdr, libc::MSG_DONTWAIT) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("recvmsg Wayland 失败: {e}"));
            }
            if n == 0 {
                return Err("Wayland socket 被关闭".into());
            }
            tmp.truncate(n as usize);
            self.buf.extend_from_slice(&tmp);

            unsafe {
                let mut cmsg = libc::CMSG_FIRSTHDR(&hdr);
                while !cmsg.is_null() {
                    if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                        let hdr_bytes = libc::CMSG_LEN(0) as usize;
                        let clen = (*cmsg).cmsg_len as usize;
                        if clen > hdr_bytes {
                            let nfds = (clen - hdr_bytes) / 4;
                            let dptr = libc::CMSG_DATA(cmsg) as *const i32;
                            for i in 0..nfds {
                                self.fds.push_back(dptr.add(i).read_unaligned());
                            }
                        }
                    }
                    cmsg = libc::CMSG_NXTHDR(&hdr, cmsg);
                }
            }
            if (hdr.msg_flags & libc::MSG_CTRUNC) != 0 {
                // Drain any unexpected leaked fds defensively by ignoring further SCM rights.
                log::warn!("data-control clipboard received truncated ancillary fds");
            }
            if (hdr.msg_flags & libc::MSG_EOR) != 0 {
                break;
            }
        }

        self.drain_messages()
    }

    fn drain_messages(&mut self) -> Result<(), String> {
        while self.buf.len() >= 8 {
            let obj = u32::from_ne_bytes(self.buf[0..4].try_into().unwrap());
            let word = u32::from_ne_bytes(self.buf[4..8].try_into().unwrap());
            let size = (word >> 16) as usize;
            let op = word & 0xFFFF;
            if size < 8 || size % 4 != 0 || size > 16 * 1024 * 1024 {
                return Err(format!("非法 Wayland 消息长度 {size}"));
            }
            if self.buf.len() < size {
                break;
            }
            let body = self.buf[8..size].to_vec();
            self.buf.drain(..size);
            let mut used_fds = Vec::new();
            if self.is_source_send_candidate(obj, op) {
                if let Some(f) = self.fds.pop_front() {
                    used_fds.push(f);
                }
            }
            // Also clean up any surplus leaked fds if unexpected message carried them.
            for f in self.fds.drain(..) {
                unsafe { libc::close(f) };
            }
            self.handle_event(obj, op, &body, used_fds)?;
        }
        Ok(())
    }

    fn is_source_send_candidate(&self, _obj: u32, _op: u32) -> bool {
        // Our reader never owns data sources, so only incoming `send` events would carry
        // fds (none in a read-only session). Any queued fds are closed defensively above.
        false
    }

    fn handle_event(&mut self, obj: u32, op: u32, body: &[u8], _fds: Vec<RawFd>) -> Result<(), String> {
        if obj == 1 && op == 0 {
            let code = if body.len() >= 4 { u32::from_ne_bytes(body[0..4].try_into().unwrap()) } else { 0 };
            let msg = if body.len() >= 8 { dec_str(body, 4).map(|x| x.0).unwrap_or_default() } else { String::new() };
            return Err(format!("wl_display.error code={code} msg={msg}"));
        }
        if obj == 1 && op == 1 {
            if body.len() >= 4 {
                let did = u32::from_ne_bytes(body[0..4].try_into().unwrap());
                self.offers.remove(&did);
                self.pending_cbs.remove(&did);
            }
            return Ok(());
        }
        if self.pending_cbs.remove(&obj) && op == 0 {
            self.done_cbs.insert(obj);
            return Ok(());
        }
        if obj == self.registry_id && op == 0 {
            if let Ok((name, iface, ver)) = parse_global_event(body) {
                self.globals.insert(iface, (name, ver));
            }
            return Ok(());
        }
        if Some(obj) == self.device_id {
            match op {
                0 => {
                    if body.len() >= 4 {
                        let oid = u32::from_ne_bytes(body[0..4].try_into().unwrap());
                        self.offers.entry(oid).or_default();
                    }
                }
                1 => {
                    if body.len() >= 4 {
                        let oid = u32::from_ne_bytes(body[0..4].try_into().unwrap());
                        self.cur_offer = if oid == 0 { None } else { Some(oid) };
                        self.cur_mimes = self.offers.get(&oid).cloned().unwrap_or_default();
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        if self.offers.contains_key(&obj) && op == 0 {
            if let Ok((mime, _)) = dec_str(body, 0) {
                if let Some(v) = self.offers.get_mut(&obj) {
                    if !v.contains(&mime) {
                        v.push(mime.clone());
                    }
                }
                if self.cur_offer == Some(obj) && !self.cur_mimes.contains(&mime) {
                    self.cur_mimes.push(mime);
                }
            }
        }
        Ok(())
    }

    fn wait_cb(&mut self, cb_id: u32, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.done_cbs.remove(&cb_id) {
                return Ok(());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("Wayland roundtrip 超时".into());
            }
            let remain_ms = (deadline - now).as_millis().min(100).max(1) as i32;
            self.pump(remain_ms)?;
        }
    }

    fn read_offer_bytes(&mut self, mime: &str, timeout: Duration) -> Result<Vec<u8>, String> {
        let oid = self.cur_offer.ok_or_else(|| "当前剪贴板无 offer".to_owned())?;
        if !self.cur_mimes.iter().any(|m| m == mime) && !self.offers.get(&oid).map(|v| v.iter().any(|m| m == mime)).unwrap_or(false) {
            return Err(format!("剪贴板未提供格式 {mime}"));
        }
        let mut pfds = [0i32; 2];
        if unsafe { libc::pipe(pfds.as_mut_ptr()) } != 0 {
            return Err(format!("创建管道失败: {}", io::Error::last_os_error()));
        }
        let rfd = pfds[0];
        let wfd = pfds[1];
        unsafe {
            let fl = libc::fcntl(rfd, libc::F_GETFL);
            libc::fcntl(rfd, libc::F_SETFL, fl | libc::O_NONBLOCK);
            libc::fcntl(wfd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        let res = self.send_msg(oid, 0, &enc_str(mime), &[wfd]); // ext_data_control_offer_v1.receive(mime, fd)
        unsafe { libc::close(wfd) };
        if let Err(e) = res {
            unsafe { libc::close(rfd) };
            return Err(e);
        }

        let sock_fd = self.stream.as_raw_fd();
        let deadline = Instant::now() + timeout;
        let mut out = Vec::with_capacity(8192);
        loop {
            let now = Instant::now();
            if now >= deadline {
                unsafe { libc::close(rfd) };
                return Err(format!("读取剪贴板格式 {mime} 超时"));
            }
            let remain = (deadline - now).as_millis().min(100) as i32;
            let mut pfds_poll = [
                libc::pollfd { fd: rfd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: sock_fd, events: libc::POLLIN, revents: 0 },
            ];
            unsafe { libc::poll(pfds_poll.as_mut_ptr(), 2, remain) };
            if pfds_poll[0].revents != 0 {
                let mut buf = [0u8; 65536];
                loop {
                    let n = unsafe { libc::read(rfd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
                    if n > 0 {
                        out.extend_from_slice(&buf[..n as usize]);
                        if out.len() > 64 * 1024 * 1024 {
                            unsafe { libc::close(rfd) };
                            return Err(format!("剪贴板格式 {mime} 超过 64MB 上限"));
                        }
                    } else if n == 0 {
                        unsafe { libc::close(rfd) };
                        return Ok(out);
                    } else {
                        let e = io::Error::last_os_error();
                        if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted {
                            break;
                        }
                        unsafe { libc::close(rfd) };
                        return Err(format!("读取剪贴板管道失败: {e}"));
                    }
                }
            }
            if pfds_poll[1].revents & libc::POLLIN != 0 {
                let _ = self.pump(0);
            }
        }
    }
}

fn enc_str(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + s.len() + 1 + 4);
    out.extend_from_slice(&((s.len() + 1) as u32).to_ne_bytes());
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

fn dec_str(buf: &[u8], off: usize) -> Result<(String, usize), String> {
    if buf.len() < off + 4 {
        return Err("字符串越界".into());
    }
    let n = u32::from_ne_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
    if n == 0 || buf.len() < off + 4 + n {
        return Err("字符串长度异常".into());
    }
    let s = String::from_utf8_lossy(&buf[off + 4..off + 4 + n - 1]).into_owned();
    let next = off + 4 + ((n + 3) / 4) * 4;
    Ok((s, next))
}

fn parse_global_event(body: &[u8]) -> Result<(u32, String, u32), String> {
    if body.len() < 12 {
        return Err("global 事件长度不足".into());
    }
    let name = u32::from_ne_bytes(body[0..4].try_into().unwrap());
    let (iface, next) = dec_str(body, 4)?;
    if body.len() < next + 4 {
        return Err("global version 缺失".into());
    }
    let ver = u32::from_ne_bytes(body[next..next + 4].try_into().unwrap());
    Ok((name, iface, ver))
}

// URI-list parsing is shared with `msnip_platform::clipboard_read::parse_uri_list`
// so GDK and ext_data_control clipboard readers behave identically.

/// Reads the real Wayland clipboard via `ext_data_control_manager_v1` on a fresh
/// socket. Intended to run on a worker thread; returns on the first complete match
/// in Snipaste priority order (image files -> image -> color/text/HTML).
pub fn read_clipboard_via_data_control() -> Result<ClipboardContent, String> {
    let mut conn = DcConnection::new()?;
    let mimes: Vec<String> = if conn.cur_mimes.is_empty() {
        conn.cur_offer
            .and_then(|o| conn.offers.get(&o).cloned())
            .unwrap_or_default()
    } else {
        conn.cur_mimes.clone()
    };
    let has = |m: &str| mimes.iter().any(|x| x == m);

    // 1) Image files from text/uri-list.
    if has("text/uri-list") {
        if let Ok(raw) = conn.read_offer_bytes("text/uri-list", Duration::from_millis(1500)) {
            let text = String::from_utf8_lossy(&raw);
            let paths = msnip_platform::clipboard_read::parse_uri_list(&text);
            if !paths.is_empty() {
                let imgs: Vec<PathBuf> = paths
                    .iter()
                    .filter(|p| msnip_platform::clipboard_read::is_image_file_path(p) && p.exists())
                    .cloned()
                    .collect();
                if !imgs.is_empty() {
                    return Ok(ClipboardContent::ImageFiles(imgs));
                }
                if msnip_platform::ConfigStore::global().snapshot().paste_file_paths_enabled {
                    let joined = paths
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !joined.trim().is_empty() {
                        return Ok(ClipboardContent::Text(joined));
                    }
                }
            }
        }
    }

    // 2) Image bitmap from clipboard (PNG preferred; decode JPEG/BMP/WebP if PNG absent).
    if has("image/png") {
        if let Ok(png) = conn.read_offer_bytes("image/png", Duration::from_millis(4000)) {
            if !png.is_empty() {
                return Ok(ClipboardContent::ImageBytes(png));
            }
        }
    } else {
        for m in ["image/jpeg", "image/bmp", "image/webp"] {
            if has(m) {
                if let Ok(bytes) = conn.read_offer_bytes(m, Duration::from_millis(3000)) {
                    if let Some(rgba) = msnip_render::decode_image_bytes_rgba(&bytes) {
                        if let Some(png) = msnip_render::encode_png_bytes(&rgba) {
                            return Ok(ClipboardContent::ImageBytes(png));
                        }
                    }
                }
            }
        }
    }

    // 3) Plain text / color value / HTML markup.
    let plain_mime = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]
        .into_iter()
        .find(|m| has(m));
    let plain = plain_mime
        .and_then(|m| conn.read_offer_bytes(m, Duration::from_millis(2000)).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map(|s| s.trim_matches('\u{feff}').to_owned())
        .filter(|s| !s.trim().is_empty());

    let html = if has("text/html") {
        conn.read_offer_bytes("text/html", Duration::from_millis(2000))
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .filter(|h| h.contains('<') && !h.trim().is_empty())
    } else {
        None
    };

    if let Some(ref text) = plain {
        let trimmed = text.trim();
        if msnip_core::Rgba::parse_color_string(trimmed).is_some() {
            return Ok(ClipboardContent::Text(trimmed.to_owned()));
        }
    }
    if let Some(html_str) = html {
        return Ok(ClipboardContent::Html {
            html: html_str,
            plain: plain.unwrap_or_default(),
        });
    }
    if let Some(text) = plain {
        return Ok(ClipboardContent::Text(text));
    }
    Ok(ClipboardContent::Empty)
}
