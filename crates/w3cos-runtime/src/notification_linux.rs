//! Minimal Linux session-bus client for the desktop notification bridge.
//!
//! Sends one fire-and-forget `org.freedesktop.Notifications.Notify` call over
//! the session bus Unix socket using only the standard library. Every failure
//! (no bus, auth failure, missing notification service, timeout, malformed or
//! truncated replies) is reported as `false`; untrusted bus bytes never panic.

use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::time::{Duration, Instant};

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const TOTAL_DEADLINE: Duration = Duration::from_secs(6);
const MAX_MESSAGE_BYTES: usize = 1 << 20;
const MAX_SKIPPED_MESSAGES: usize = 64;
const MAX_LINE_BYTES: usize = 4096;

/// Session bus address: filesystem path or Linux abstract socket name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BusAddress {
    Path(Vec<u8>),
    Abstract(Vec<u8>),
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes a D-Bus address value; `None` on invalid escapes or NUL.
fn percent_decode(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%' {
            let hi = hex_value(*bytes.get(i + 1)?)?;
            let lo = hex_value(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(byte);
            i += 1;
        }
    }
    if out.contains(&0) {
        return None;
    }
    Some(out)
}

fn parse_unix_entry(entry: &str) -> Option<BusAddress> {
    let rest = entry.strip_prefix("unix:")?;
    let mut path = None;
    let mut abstr = None;
    for kv in rest.split(',') {
        if let Some(value) = kv.strip_prefix("path=") {
            path = percent_decode(value);
        } else if let Some(value) = kv.strip_prefix("abstract=") {
            abstr = percent_decode(value);
        }
    }
    // `unix:path=` takes precedence when both are present (as in libdbus).
    match (path, abstr) {
        (Some(path), _) if !path.is_empty() => Some(BusAddress::Path(path)),
        (_, Some(abstr)) if !abstr.is_empty() => Some(BusAddress::Abstract(abstr)),
        _ => None,
    }
}

/// Resolves the session bus address from `DBUS_SESSION_BUS_ADDRESS` and
/// `XDG_RUNTIME_DIR` values. Non-`unix:` transports are skipped.
pub(crate) fn resolve_bus_address(
    dbus_address: Option<&str>,
    xdg_runtime_dir: Option<&str>,
) -> Option<BusAddress> {
    match dbus_address {
        Some(address) if !address.is_empty() => address.split(';').find_map(parse_unix_entry),
        _ => {
            let dir = xdg_runtime_dir.filter(|dir| !dir.is_empty() && !dir.contains('\0'))?;
            Some(BusAddress::Path(format!("{dir}/bus").into_bytes()))
        }
    }
}

fn connect(address: &BusAddress) -> io::Result<UnixStream> {
    use std::os::unix::ffi::OsStrExt;
    let stream = match address {
        BusAddress::Path(path) => UnixStream::connect(std::ffi::OsStr::from_bytes(path))?,
        BusAddress::Abstract(name) => {
            UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)?
        }
    };
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(stream)
}

/// Real UID from `/proc/self/status` (no libc call, no `unsafe`).
fn real_uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_uid_line(&status)
}

fn parse_uid_line(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn read_line(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if stream.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        line.push(byte[0]);
        if line.ends_with(b"\r\n") {
            return Ok(line);
        }
        if line.len() > MAX_LINE_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
}

fn auth(stream: &mut UnixStream) -> io::Result<()> {
    let mut line = match real_uid() {
        Some(uid) => {
            let hex: String = uid
                .to_string()
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect();
            stream.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
            read_line(stream)?
        }
        None => Vec::new(),
    };
    if !line.starts_with(b"OK ") {
        stream.write_all(b"AUTH ANONYMOUS\r\n")?;
        line = read_line(stream)?;
        if !line.starts_with(b"OK ") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    stream.write_all(b"BEGIN\r\n")
}

fn pad(buf: &mut Vec<u8>, alignment: usize) {
    while !buf.len().is_multiple_of(alignment) {
        buf.push(0);
    }
}

fn put_str(buf: &mut Vec<u8>, value: &str) {
    pad(buf, 4);
    buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
    buf.extend_from_slice(value.as_bytes());
    buf.push(0);
}

fn header_field(buf: &mut Vec<u8>, code: u8, kind: u8, value: &str) {
    pad(buf, 8);
    buf.extend_from_slice(&[code, 1, kind, 0]);
    put_str(buf, value);
}

fn encode_signal(
    serial: u32,
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    header_field(&mut fields, 1, b'o', path);
    header_field(&mut fields, 2, b's', interface);
    header_field(&mut fields, 3, b's', member);
    if !signature.is_empty() {
        pad(&mut fields, 8);
        fields.extend_from_slice(&[8, 1, b'g', 0, signature.len() as u8]);
        fields.extend_from_slice(signature.as_bytes());
        fields.push(0);
    }
    // SIGNAL (4) with NO_REPLY_EXPECTED (1). Broadcast: no DESTINATION.
    let mut message = vec![b'l', 4, 1, 1];
    message.extend_from_slice(&(body.len() as u32).to_le_bytes());
    message.extend_from_slice(&serial.to_le_bytes());
    message.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    message.extend_from_slice(&fields);
    pad(&mut message, 8);
    message.extend_from_slice(body);
    message
}

fn method_call(
    serial: u32,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    header_field(&mut fields, 1, b'o', path);
    header_field(&mut fields, 2, b's', interface);
    header_field(&mut fields, 3, b's', member);
    header_field(&mut fields, 6, b's', destination);
    if !signature.is_empty() {
        pad(&mut fields, 8);
        fields.extend_from_slice(&[8, 1, b'g', 0, signature.len() as u8]);
        fields.extend_from_slice(signature.as_bytes());
        fields.push(0);
    }
    let mut message = vec![b'l', 1, 0, 1];
    message.extend_from_slice(&(body.len() as u32).to_le_bytes());
    message.extend_from_slice(&serial.to_le_bytes());
    message.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    message.extend_from_slice(&fields);
    pad(&mut message, 8);
    message.extend_from_slice(body);
    message
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u32(self, bytes: &[u8]) -> Option<u32> {
        let array: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
        Some(match self {
            Endian::Little => u32::from_le_bytes(array),
            Endian::Big => u32::from_be_bytes(array),
        })
    }
}

struct Reply {
    kind: u8,
    reply_serial: Option<u32>,
}

/// Reads one message, skipping its body. Errors on malformed or oversized frames.
fn read_message(stream: &mut UnixStream) -> io::Result<Reply> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut fixed = [0u8; 16];
    stream.read_exact(&mut fixed)?;
    let endian = match fixed[0] {
        b'l' => Endian::Little,
        b'B' => Endian::Big,
        _ => return Err(invalid()),
    };
    if fixed[3] != 1 {
        return Err(invalid());
    }
    let body_len = endian.u32(&fixed[4..8]).ok_or_else(invalid)? as usize;
    let fields_len = endian.u32(&fixed[12..16]).ok_or_else(invalid)? as usize;
    let padded_fields = fields_len.checked_add(7).ok_or_else(invalid)? & !7;
    let total = padded_fields.checked_add(body_len).ok_or_else(invalid)?;
    if total > MAX_MESSAGE_BYTES {
        return Err(invalid());
    }
    let mut rest = vec![0u8; total];
    stream.read_exact(&mut rest)?;
    let fields = rest.get(..fields_len).ok_or_else(invalid)?;
    Ok(Reply {
        kind: fixed[1],
        reply_serial: find_reply_serial(fields, endian),
    })
}

/// Walks the `a(yv)` header fields and returns REPLY_SERIAL when present.
fn find_reply_serial(fields: &[u8], endian: Endian) -> Option<u32> {
    let mut i = 0usize;
    while i < fields.len() {
        i = i.checked_add(7)? & !7;
        let code = *fields.get(i)?;
        let sig_len = *fields.get(i + 1)? as usize;
        let signature = fields.get(i + 2..i + 2 + sig_len)?;
        let value = i + 2 + sig_len + 1;
        match signature.first()? {
            b'u' => {
                let at = value.checked_add(3)? & !3;
                if code == 5 {
                    return endian.u32(fields.get(at..)?);
                }
                i = at.checked_add(4)?;
            }
            b's' | b'o' => {
                let at = value.checked_add(3)? & !3;
                let len = endian.u32(fields.get(at..)?)? as usize;
                i = at.checked_add(4)?.checked_add(len)?.checked_add(1)?;
            }
            b'g' => {
                let len = *fields.get(value)? as usize;
                i = value.checked_add(1)?.checked_add(len)?.checked_add(1)?;
            }
            // Unknown header field types cannot be skipped reliably.
            _ => return None,
        }
    }
    None
}

/// Waits for the reply to `serial`; `true` only for METHOD_RETURN.
fn wait_reply(stream: &mut UnixStream, serial: u32, deadline: Instant) -> io::Result<bool> {
    for _ in 0..=MAX_SKIPPED_MESSAGES {
        if Instant::now() > deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let reply = read_message(stream)?;
        if reply.reply_serial == Some(serial) {
            return Ok(reply.kind == 2);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

/// Executable file name, the `notify-rust` default `app_name`.
fn app_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

fn notify_body(app: &str, summary: &str, body: &str, icon: &str) -> Vec<u8> {
    let mut out = Vec::new();
    put_str(&mut out, app);
    pad(&mut out, 4);
    out.extend_from_slice(&0u32.to_le_bytes()); // replaces_id
    put_str(&mut out, icon);
    put_str(&mut out, summary);
    put_str(&mut out, body);
    pad(&mut out, 4);
    out.extend_from_slice(&0u32.to_le_bytes()); // actions: empty `as`
    pad(&mut out, 4);
    out.extend_from_slice(&0u32.to_le_bytes()); // hints: empty `a{sv}`
    pad(&mut out, 8);
    out.extend_from_slice(&(-1i32).to_le_bytes()); // expire_timeout: server default
    out
}

fn hello(stream: &mut UnixStream, deadline: Instant) -> io::Result<bool> {
    let hello = method_call(
        1,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "Hello",
        "",
        &[],
    );
    stream.write_all(&hello)?;
    wait_reply(stream, 1, deadline)
}

fn open_session(address: &BusAddress, deadline: Instant) -> io::Result<Option<UnixStream>> {
    let mut stream = connect(address)?;
    auth(&mut stream)?;
    if !hello(&mut stream, deadline)? {
        return Ok(None);
    }
    Ok(Some(stream))
}

/// Authenticated session-bus stream after `Hello`. Used by MPRIS.
pub(crate) fn open_authenticated(
    address: &BusAddress,
    deadline: Instant,
) -> io::Result<UnixStream> {
    open_session(address, deadline)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionRefused))
}

fn send_to(address: &BusAddress, summary: &str, body: &str, icon: &str) -> io::Result<bool> {
    let deadline = Instant::now() + TOTAL_DEADLINE;
    let Some(mut stream) = open_session(address, deadline)? else {
        return Ok(false);
    };
    let payload = notify_body(&app_name(), summary, body, icon);
    let notify = method_call(
        2,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        "susssasa{sv}i",
        &payload,
    );
    stream.write_all(&notify)?;
    wait_reply(&mut stream, 2, deadline)
}

fn emit_to(
    address: &BusAddress,
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> io::Result<bool> {
    let deadline = Instant::now() + TOTAL_DEADLINE;
    let Some(mut stream) = open_session(address, deadline)? else {
        return Ok(false);
    };
    let message = encode_signal(2, path, interface, member, signature, body);
    stream.write_all(&message)?;
    Ok(true)
}

/// Broadcasts a session-bus signal. `true` only after Hello and a successful write.
pub(crate) fn emit_session_signal(
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> bool {
    let dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let Some(address) = resolve_bus_address(dbus.as_deref(), runtime.as_deref()) else {
        return false;
    };
    emit_to(&address, path, interface, member, signature, body).unwrap_or(false)
}

/// Shows a notification; returns `false` if it could not be delivered.
pub(crate) fn notify(summary: &str, body: &str, icon: &str) -> bool {
    let dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let Some(address) = resolve_bus_address(dbus.as_deref(), runtime.as_deref()) else {
        return false;
    };
    send_to(&address, summary, body, icon).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread::JoinHandle;

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn unique_name(tag: &str) -> String {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("w3cos-notify-test-{}-{n}-{tag}", std::process::id())
    }

    fn temp_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(unique_name(tag))
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Ok,
        ErrorOnNotify,
        SignalsBeforeReply,
        BigEndianReply,
        RejectExternal,
        Hang,
        TruncatedReply,
        OversizedHeader,
        BadEndian,
    }

    #[derive(Debug, Default, PartialEq)]
    struct Captured {
        auth: Vec<String>,
        begin: bool,
        hello_member: String,
        notify: Option<NotifyArgs>,
    }

    #[derive(Debug, Default, PartialEq)]
    struct NotifyArgs {
        destination: String,
        path: String,
        interface: String,
        member: String,
        signature: String,
        app: String,
        replaces_id: u32,
        icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints_len: u32,
        hints_padding_zero: bool,
        timeout: i32,
    }

    struct Reader<'a> {
        buf: &'a [u8],
        pos: usize,
    }

    impl<'a> Reader<'a> {
        fn align(&mut self, n: usize) {
            self.pos = self.pos.div_ceil(n) * n;
        }
        fn u32(&mut self) -> u32 {
            self.align(4);
            let v = u32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().unwrap());
            self.pos += 4;
            v
        }
        fn string(&mut self) -> String {
            let len = self.u32() as usize;
            let s = String::from_utf8(self.buf[self.pos..self.pos + len].to_vec()).unwrap();
            self.pos += len + 1;
            s
        }
    }

    struct Message {
        serial: u32,
        fields: std::collections::HashMap<u8, String>,
        signature: String,
        body_offset: usize,
        raw: Vec<u8>,
    }

    fn read_exact_or_eof(stream: &mut UnixStream, n: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; n];
        stream.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    fn read_client_line(stream: &mut UnixStream, pending: &mut Vec<u8>) -> Option<String> {
        let mut byte = [0u8; 1];
        loop {
            if pending.ends_with(b"\r\n") {
                return Some(String::from_utf8_lossy(pending).into_owned());
            }
            stream.read_exact(&mut byte).ok()?;
            pending.push(byte[0]);
        }
    }

    fn read_client_message(stream: &mut UnixStream) -> Option<Message> {
        let fixed = read_exact_or_eof(stream, 16)?;
        let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
        let fields_len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
        let serial = u32::from_le_bytes(fixed[8..12].try_into().unwrap());
        let rest = read_exact_or_eof(stream, ((fields_len + 7) & !7) + body_len)?;
        let mut fields = std::collections::HashMap::new();
        let mut signature = String::new();
        let mut i = 0usize;
        while i < fields_len {
            i = (i + 7) & !7;
            let code = rest[i];
            let sig = rest[i + 2];
            let mut v = i + 4;
            match sig {
                b's' | b'o' => {
                    v = (v + 3) & !3;
                    let len = u32::from_le_bytes(rest[v..v + 4].try_into().unwrap()) as usize;
                    fields.insert(
                        code,
                        String::from_utf8_lossy(&rest[v + 4..v + 4 + len]).into_owned(),
                    );
                    i = v + 4 + len + 1;
                }
                b'g' => {
                    let len = rest[v] as usize;
                    signature = String::from_utf8_lossy(&rest[v + 1..v + 1 + len]).into_owned();
                    i = v + 1 + len + 1;
                }
                b'u' => {
                    v = (v + 3) & !3;
                    i = v + 4;
                }
                _ => break,
            }
        }
        let mut raw = fixed;
        raw.extend_from_slice(&rest);
        Some(Message {
            serial,
            fields,
            signature,
            body_offset: 16 + ((fields_len + 7) & !7),
            raw,
        })
    }

    fn parse_notify(message: &Message) -> NotifyArgs {
        let mut r = Reader {
            buf: &message.raw,
            pos: message.body_offset,
        };
        let app = r.string();
        let replaces_id = r.u32();
        let icon = r.string();
        let summary = r.string();
        let body = r.string();
        let actions_len = r.u32();
        let actions_end = r.pos + actions_len as usize;
        let mut actions = Vec::new();
        while r.pos < actions_end {
            actions.push(r.string());
        }
        let hints_len = r.u32();
        let before = r.pos;
        r.align(8);
        let hints_padding_zero = message.raw[before..r.pos].iter().all(|&b| b == 0);
        let timeout = i32::from_le_bytes(message.raw[r.pos..r.pos + 4].try_into().unwrap());
        NotifyArgs {
            destination: message.fields.get(&6).cloned().unwrap_or_default(),
            path: message.fields.get(&1).cloned().unwrap_or_default(),
            interface: message.fields.get(&2).cloned().unwrap_or_default(),
            member: message.fields.get(&3).cloned().unwrap_or_default(),
            signature: message.signature.clone(),
            app,
            replaces_id,
            icon,
            summary,
            body,
            actions,
            hints_len,
            hints_padding_zero,
            timeout,
        }
    }

    fn reply(kind: u8, reply_serial: u32, big_endian: bool) -> Vec<u8> {
        let mut fields = Vec::new();
        // REPLY_SERIAL (u32) then SENDER (s).
        fields.extend_from_slice(&[5, 1, b'u', 0]);
        if big_endian {
            fields.extend_from_slice(&reply_serial.to_be_bytes());
        } else {
            fields.extend_from_slice(&reply_serial.to_le_bytes());
        }
        while fields.len() % 8 != 0 {
            fields.push(0);
        }
        fields.extend_from_slice(&[7, 1, b's', 0]);
        fields.extend_from_slice(&4u32.to_le_bytes());
        fields.extend_from_slice(b":1.7\0");
        let body: &[u8] = if kind == 2 { &7u32.to_le_bytes() } else { &[] };
        let mut m = vec![if big_endian { b'B' } else { b'l' }, kind, 0, 1];
        if big_endian {
            m.extend_from_slice(&(body.len() as u32).to_be_bytes());
            m.extend_from_slice(&77u32.to_be_bytes());
            m.extend_from_slice(&(fields.len() as u32).to_be_bytes());
        } else {
            m.extend_from_slice(&(body.len() as u32).to_le_bytes());
            m.extend_from_slice(&77u32.to_le_bytes());
            m.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        }
        m.extend_from_slice(&fields);
        while m.len() % 8 != 0 {
            m.push(0);
        }
        m.extend_from_slice(body);
        m
    }

    /// Signal without REPLY_SERIAL (NameAcquired-like).
    fn signal() -> Vec<u8> {
        let mut fields = Vec::new();
        fields.extend_from_slice(&[2, 1, b's', 0]);
        fields.extend_from_slice(&19u32.to_le_bytes());
        fields.extend_from_slice(b"org.freedesktop.DBus\0");
        let mut m = vec![b'l', 4, 0, 1];
        m.extend_from_slice(&0u32.to_le_bytes());
        m.extend_from_slice(&5u32.to_le_bytes());
        m.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        m.extend_from_slice(&fields);
        while m.len() % 8 != 0 {
            m.push(0);
        }
        m
    }

    fn serve(listener: UnixListener, mode: Mode) -> JoinHandle<Captured> {
        std::thread::spawn(move || {
            let mut captured = Captured::default();
            let Ok((mut stream, _)) = listener.accept() else {
                return captured;
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut first = [0u8; 1];
            if stream.read_exact(&mut first).is_err() || first[0] != 0 {
                return captured;
            }
            let mut pending = Vec::new();
            loop {
                let Some(line) = read_client_line(&mut stream, &mut pending) else {
                    return captured;
                };
                pending.clear();
                if line.starts_with("AUTH ") {
                    captured.auth.push(line.trim_end().to_string());
                    if mode == Mode::RejectExternal && line.starts_with("AUTH EXTERNAL") {
                        let _ = stream.write_all(b"REJECTED EXTERNAL ANONYMOUS\r\n");
                    } else {
                        let _ = stream.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n");
                    }
                } else if line.starts_with("BEGIN") {
                    captured.begin = true;
                    break;
                } else {
                    return captured;
                }
            }
            if mode == Mode::Hang {
                std::thread::sleep(Duration::from_secs(4));
                return captured;
            }
            let Some(hello) = read_client_message(&mut stream) else {
                return captured;
            };
            captured.hello_member = hello.fields.get(&3).cloned().unwrap_or_default();
            if mode == Mode::SignalsBeforeReply {
                let _ = stream.write_all(&signal());
            }
            let _ = stream.write_all(&reply(2, hello.serial, mode == Mode::BigEndianReply));
            let Some(notify) = read_client_message(&mut stream) else {
                return captured;
            };
            captured.notify = Some(parse_notify(&notify));
            match mode {
                Mode::ErrorOnNotify => {
                    let _ = stream.write_all(&reply(3, notify.serial, false));
                }
                Mode::TruncatedReply => {
                    let full = reply(2, notify.serial, false);
                    let _ = stream.write_all(&full[..10]);
                }
                Mode::OversizedHeader => {
                    let mut m = vec![b'l', 2, 0, 1];
                    m.extend_from_slice(&0u32.to_le_bytes());
                    m.extend_from_slice(&78u32.to_le_bytes());
                    m.extend_from_slice(&u32::MAX.to_le_bytes());
                    let _ = stream.write_all(&m);
                }
                Mode::BadEndian => {
                    let mut m = reply(2, notify.serial, false);
                    m[0] = b'x';
                    let _ = stream.write_all(&m);
                }
                _ => {
                    if mode == Mode::SignalsBeforeReply {
                        let _ = stream.write_all(&signal());
                        // A reply to some other serial must also be skipped.
                        let _ = stream.write_all(&reply(2, 999, false));
                    }
                    let _ =
                        stream.write_all(&reply(2, notify.serial, mode == Mode::BigEndianReply));
                }
            }
            // Keep the connection open until the client closes it.
            let mut sink = Vec::new();
            let _ = stream.read_to_end(&mut sink);
            captured
        })
    }

    fn run_path(tag: &str, mode: Mode, summary: &str, body: &str, icon: &str) -> (bool, Captured) {
        let path = temp_path(tag);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = serve(listener, mode);
        let address = BusAddress::Path(path.as_os_str().as_encoded_bytes().to_vec());
        let result = send_to(&address, summary, body, icon).unwrap_or(false);
        let captured = server.join().unwrap();
        let _ = std::fs::remove_file(&path);
        (result, captured)
    }

    fn expected_app() -> String {
        std::env::current_exe()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn signal_header_is_little_endian_broadcast() {
        let body = [1u8, 2, 3];
        let message = encode_signal(
            2,
            "/com/canonical/unity/launcherentry/1",
            "com.canonical.Unity.LauncherEntry",
            "Update",
            "sa{sv}",
            &body,
        );
        assert_eq!(message[0], b'l');
        assert_eq!(message[1], 4);
        assert_eq!(message[2], 1);
        assert_eq!(message[3], 1);
        assert_eq!(&message[8..12], 2u32.to_le_bytes());
        assert!(message.ends_with(&body));
    }

    #[test]
    fn path_socket_happy_path_sends_notify_arguments() {
        let (ok, captured) = run_path(
            "happy",
            Mode::Ok,
            "标题 Title",
            "正文 body 🚀",
            "dialog-information",
        );
        assert!(ok);
        assert_eq!(captured.auth.len(), 1);
        let uid = real_uid().unwrap();
        let hex: String = uid
            .to_string()
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(captured.auth[0], format!("AUTH EXTERNAL {hex}"));
        assert!(captured.begin);
        assert_eq!(captured.hello_member, "Hello");
        let notify = captured.notify.expect("Notify call");
        assert_eq!(notify.destination, "org.freedesktop.Notifications");
        assert_eq!(notify.path, "/org/freedesktop/Notifications");
        assert_eq!(notify.interface, "org.freedesktop.Notifications");
        assert_eq!(notify.member, "Notify");
        assert_eq!(notify.signature, "susssasa{sv}i");
        assert_eq!(notify.app, expected_app());
        assert_eq!(notify.replaces_id, 0);
        assert_eq!(notify.icon, "dialog-information");
        assert_eq!(notify.summary, "标题 Title");
        assert_eq!(notify.body, "正文 body 🚀");
        assert!(notify.actions.is_empty());
        assert_eq!(notify.hints_len, 0);
        assert!(notify.hints_padding_zero);
        assert_eq!(notify.timeout, -1);
    }

    #[test]
    fn error_reply_returns_false() {
        let (ok, captured) = run_path("error", Mode::ErrorOnNotify, "s", "b", "");
        assert!(!ok);
        assert!(captured.notify.is_some());
    }

    #[test]
    fn interleaved_signals_are_skipped() {
        let (ok, _) = run_path("signals", Mode::SignalsBeforeReply, "s", "b", "i");
        assert!(ok);
    }

    #[test]
    fn big_endian_reply_returns_true() {
        let (ok, _) = run_path("big", Mode::BigEndianReply, "s", "b", "");
        assert!(ok);
    }

    #[test]
    fn abstract_socket_happy_path() {
        let name = unique_name("abstract");
        let listener =
            UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap())
                .unwrap();
        let server = serve(listener, Mode::Ok);
        let address = BusAddress::Abstract(name.clone().into_bytes());
        let ok = send_to(&address, "s", "b", "icon").unwrap_or(false);
        let captured = server.join().unwrap();
        assert!(ok);
        assert_eq!(captured.notify.unwrap().icon, "icon");

        // Percent-encoded abstract address through the public entry point helper.
        let encoded: String = name.bytes().map(|b| format!("%{b:02x}")).collect();
        assert_eq!(
            resolve_bus_address(Some(&format!("unix:abstract={encoded}")), None),
            Some(BusAddress::Abstract(name.into_bytes()))
        );
    }

    #[test]
    fn external_rejected_falls_back_to_anonymous() {
        let (ok, captured) = run_path("anon", Mode::RejectExternal, "s", "b", "");
        assert!(ok);
        assert_eq!(captured.auth.len(), 2);
        assert!(captured.auth[0].starts_with("AUTH EXTERNAL "));
        assert_eq!(captured.auth[1], "AUTH ANONYMOUS");
        assert!(captured.begin);
    }

    #[test]
    fn bus_address_parsing() {
        use BusAddress::{Abstract, Path};
        let p = |s: &str| Some(Path(s.as_bytes().to_vec()));
        assert_eq!(
            resolve_bus_address(Some("unix:path=/run/user/1000/bus"), None),
            p("/run/user/1000/bus")
        );
        assert_eq!(
            resolve_bus_address(
                Some("tcp:host=localhost,port=1;unix:path=/tmp/a%20b%2Fc,guid=00;unix:path=/x"),
                None
            ),
            p("/tmp/a b/c")
        );
        assert_eq!(
            resolve_bus_address(Some("unix:abstract=/tmp/dbus-x,guid=00"), None),
            Some(Abstract(b"/tmp/dbus-x".to_vec()))
        );
        assert_eq!(
            resolve_bus_address(Some("unix:path=/tmp/%zz"), Some("/run/user/1")),
            None
        );
        assert_eq!(resolve_bus_address(Some("unix:path=/tmp/%4"), None), None);
        assert_eq!(
            resolve_bus_address(Some("unix:path=/tmp/a%00b"), None),
            None
        );
        // Set but unusable address: no fallback to XDG_RUNTIME_DIR.
        assert_eq!(
            resolve_bus_address(Some("tcp:host=localhost,port=1"), Some("/run/user/1")),
            None
        );
        assert_eq!(
            resolve_bus_address(Some("unix:"), Some("/run/user/1")),
            None
        );
        // Absent or empty: fall back to $XDG_RUNTIME_DIR/bus.
        assert_eq!(
            resolve_bus_address(None, Some("/run/user/1")),
            p("/run/user/1/bus")
        );
        assert_eq!(
            resolve_bus_address(Some(""), Some("/run/user/1")),
            p("/run/user/1/bus")
        );
        assert_eq!(resolve_bus_address(None, None), None);
        assert_eq!(resolve_bus_address(Some(""), Some("")), None);
    }

    #[test]
    fn missing_socket_returns_false_quickly() {
        let path = temp_path("missing");
        let start = Instant::now();
        let result = send_to(
            &BusAddress::Path(path.as_os_str().as_encoded_bytes().to_vec()),
            "s",
            "b",
            "",
        );
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn hung_server_times_out() {
        let start = Instant::now();
        let path = temp_path("hang");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = serve(listener, Mode::Hang);
        let address = BusAddress::Path(path.as_os_str().as_encoded_bytes().to_vec());
        let ok = send_to(&address, "s", "b", "").unwrap_or(false);
        // Measure before joining: the fake server keeps the socket for 4 s.
        let elapsed = start.elapsed();
        let _ = server.join();
        let _ = std::fs::remove_file(&path);
        assert!(!ok);
        assert!(elapsed >= IO_TIMEOUT);
        assert!(elapsed < IO_TIMEOUT + Duration::from_secs(2), "{elapsed:?}");
    }

    #[test]
    fn truncated_or_oversized_reply_returns_false() {
        for mode in [Mode::TruncatedReply, Mode::OversizedHeader, Mode::BadEndian] {
            let (ok, captured) = run_path("bad", mode, "s", "b", "");
            assert!(!ok);
            assert!(captured.notify.is_some());
        }
    }

    #[test]
    fn uid_line_parsing() {
        assert_eq!(
            parse_uid_line("Name:\tx\nUid:\t1000\t1000\t1000\t1000\n"),
            Some(1000)
        );
        assert_eq!(parse_uid_line("Name:\tx\n"), None);
    }
}
