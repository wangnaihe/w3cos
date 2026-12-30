//! Linux MPRIS adapter for `navigator.mediaSession`.
//!
//! Exports `org.mpris.MediaPlayer2.w3cos` on the session bus and the object
//! `/org/mpris/MediaPlayer2`. Metadata and playback state are published as
//! MPRIS properties; media-center method calls are queued as Media Session
//! actions. A missing session bus, failed Hello, or failed RequestName is
//! unsupported, never a fabricated host success. No extra crates: the wire
//! format uses the same stdlib Unix-socket client as desktop notifications.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{HostAction, HostSnapshot, queue_action};
use crate::notification::{BusAddress, open_authenticated, resolve_bus_address};

const IO_TIMEOUT: Duration = Duration::from_millis(250);
const READY_DEADLINE: Duration = Duration::from_secs(6);
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const ROOT_IFACE: &str = "org.mpris.MediaPlayer2";
const PROPERTIES_IFACE: &str = "org.freedesktop.DBus.Properties";
const INTROSPECT_IFACE: &str = "org.freedesktop.DBus.Introspectable";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const TRACK_PATH: &str = "/org/mpris/MediaPlayer2/track/1";

const INTROSPECT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg type="s" name="xml" direction="out"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="Get"><arg type="s" name="interface"/><arg type="s" name="property"/><arg type="v" name="value" direction="out"/></method>
    <method name="GetAll"><arg type="s" name="interface"/><arg type="a{sv}" name="properties" direction="out"/></method>
    <method name="Set"><arg type="s" name="interface"/><arg type="s" name="property"/><arg type="v" name="value"/></method>
    <signal name="PropertiesChanged"><arg type="s" name="interface"/><arg type="a{sv}" name="changed"/><arg type="as" name="invalidated"/></signal>
  </interface>
  <interface name="org.mpris.MediaPlayer2">
    <method name="Raise"/>
    <method name="Quit"/>
    <property name="CanQuit" type="b" access="read"/>
    <property name="CanRaise" type="b" access="read"/>
    <property name="HasTrackList" type="b" access="read"/>
    <property name="Identity" type="s" access="read"/>
    <property name="DesktopEntry" type="s" access="read"/>
    <property name="SupportedUriSchemes" type="as" access="read"/>
    <property name="SupportedMimeTypes" type="as" access="read"/>
  </interface>
  <interface name="org.mpris.MediaPlayer2.Player">
    <method name="Next"/>
    <method name="Previous"/>
    <method name="Pause"/>
    <method name="PlayPause"/>
    <method name="Stop"/>
    <method name="Play"/>
    <method name="Seek"><arg type="x" name="Offset"/></method>
    <method name="SetPosition"><arg type="o" name="TrackId"/><arg type="x" name="Position"/></method>
    <method name="OpenUri"><arg type="s" name="Uri"/></method>
    <property name="PlaybackStatus" type="s" access="read"/>
    <property name="Rate" type="d" access="read"/>
    <property name="Metadata" type="a{sv}" access="read"/>
    <property name="Volume" type="d" access="readwrite"/>
    <property name="Position" type="x" access="read"/>
    <property name="MinimumRate" type="d" access="read"/>
    <property name="MaximumRate" type="d" access="read"/>
    <property name="CanGoNext" type="b" access="read"/>
    <property name="CanGoPrevious" type="b" access="read"/>
    <property name="CanPlay" type="b" access="read"/>
    <property name="CanPause" type="b" access="read"/>
    <property name="CanSeek" type="b" access="read"/>
    <property name="CanControl" type="b" access="read"/>
  </interface>
</node>
"#;

enum Command {
    Publish,
    Shutdown,
}

struct Worker {
    snapshot: Arc<Mutex<HostSnapshot>>,
    commands: Sender<Command>,
    thread: JoinHandle<()>,
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);
static SERIAL: AtomicU32 = AtomicU32::new(2);

fn next_serial() -> u32 {
    SERIAL.fetch_add(1, Ordering::Relaxed)
}

fn well_known_name() -> String {
    format!(
        "org.mpris.MediaPlayer2.w3cos.instance{}",
        std::process::id()
    )
}

fn desktop_id() -> String {
    std::env::var("W3COS_DESKTOP_ID")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(|value| value.strip_suffix(".desktop").unwrap_or(&value).to_string())
        .unwrap_or_else(|| "w3cos".to_string())
}

fn identity() -> String {
    std::env::var("W3COS_APP_NAME")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "W3COS".to_string())
}

fn session_address() -> Option<BusAddress> {
    let dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    resolve_bus_address(dbus.as_deref(), runtime.as_deref())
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

fn put_signature(buf: &mut Vec<u8>, signature: &str) {
    buf.push(signature.len() as u8);
    buf.extend_from_slice(signature.as_bytes());
    buf.push(0);
}

fn header_field(buf: &mut Vec<u8>, code: u8, kind: u8, value: &str) {
    pad(buf, 8);
    buf.extend_from_slice(&[code, 1, kind, 0]);
    put_str(buf, value);
}

fn header_field_u32(buf: &mut Vec<u8>, code: u8, value: u32) {
    pad(buf, 8);
    buf.extend_from_slice(&[code, 1, b'u', 0]);
    buf.extend_from_slice(&value.to_le_bytes());
}

fn finish_message(kind: u8, flags: u8, serial: u32, fields: Vec<u8>, body: &[u8]) -> Vec<u8> {
    let mut message = vec![b'l', kind, flags, 1];
    message.extend_from_slice(&(body.len() as u32).to_le_bytes());
    message.extend_from_slice(&serial.to_le_bytes());
    message.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    message.extend_from_slice(&fields);
    pad(&mut message, 8);
    message.extend_from_slice(body);
    message
}

fn encode_method_call(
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
        fields.extend_from_slice(&[8, 1, b'g', 0]);
        put_signature(&mut fields, signature);
    }
    finish_message(1, 0, serial, fields, body)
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
        fields.extend_from_slice(&[8, 1, b'g', 0]);
        put_signature(&mut fields, signature);
    }
    finish_message(4, 1, serial, fields, body)
}

fn encode_return(
    serial: u32,
    reply_serial: u32,
    destination: &str,
    signature: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut fields = Vec::new();
    header_field_u32(&mut fields, 5, reply_serial);
    if !destination.is_empty() {
        header_field(&mut fields, 6, b's', destination);
    }
    if !signature.is_empty() {
        pad(&mut fields, 8);
        fields.extend_from_slice(&[8, 1, b'g', 0]);
        put_signature(&mut fields, signature);
    }
    finish_message(2, 1, serial, fields, body)
}

fn encode_error(serial: u32, reply_serial: u32, destination: &str, name: &str) -> Vec<u8> {
    let mut fields = Vec::new();
    header_field(&mut fields, 4, b's', name);
    header_field_u32(&mut fields, 5, reply_serial);
    if !destination.is_empty() {
        header_field(&mut fields, 6, b's', destination);
    }
    finish_message(3, 1, serial, fields, &[])
}

fn put_variant_bool(buf: &mut Vec<u8>, value: bool) {
    put_signature(buf, "b");
    pad(buf, 4);
    buf.extend_from_slice(&(u32::from(value)).to_le_bytes());
}

fn put_variant_string(buf: &mut Vec<u8>, value: &str) {
    put_signature(buf, "s");
    put_str(buf, value);
}

fn put_variant_object_path(buf: &mut Vec<u8>, value: &str) {
    put_signature(buf, "o");
    put_str(buf, value);
}

fn put_variant_i64(buf: &mut Vec<u8>, value: i64) {
    put_signature(buf, "x");
    pad(buf, 8);
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_variant_f64(buf: &mut Vec<u8>, value: f64) {
    put_signature(buf, "d");
    pad(buf, 8);
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_variant_string_array(buf: &mut Vec<u8>, values: &[&str]) {
    put_signature(buf, "as");
    pad(buf, 4);
    let len_at = buf.len();
    buf.extend_from_slice(&0u32.to_le_bytes());
    let start = buf.len();
    for value in values {
        put_str(buf, value);
    }
    let len = (buf.len() - start) as u32;
    buf[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
}

fn put_entry_sv(buf: &mut Vec<u8>, key: &str, put_value: impl FnOnce(&mut Vec<u8>)) {
    pad(buf, 8);
    put_str(buf, key);
    put_value(buf);
}

pub(super) fn metadata_body(snapshot: &HostSnapshot) -> Vec<u8> {
    let mut body = Vec::new();
    pad(&mut body, 4);
    let len_at = body.len();
    body.extend_from_slice(&0u32.to_le_bytes());
    let start = body.len();
    put_entry_sv(&mut body, "mpris:trackid", |buf| {
        put_variant_object_path(buf, TRACK_PATH);
    });
    if !snapshot.title.is_empty() {
        put_entry_sv(&mut body, "xesam:title", |buf| {
            put_variant_string(buf, &snapshot.title);
        });
    }
    if !snapshot.artist.is_empty() {
        put_entry_sv(&mut body, "xesam:artist", |buf| {
            put_variant_string_array(buf, &[snapshot.artist.as_str()]);
        });
    }
    if !snapshot.album.is_empty() {
        put_entry_sv(&mut body, "xesam:album", |buf| {
            put_variant_string(buf, &snapshot.album);
        });
    }
    if let Some(length) = snapshot.length_micros() {
        put_entry_sv(&mut body, "mpris:length", |buf| {
            put_variant_i64(buf, length);
        });
    }
    if let Some(src) = snapshot.artwork_src.as_deref().filter(|src| {
        src.starts_with("http://") || src.starts_with("https://") || src.starts_with("file:")
    }) {
        put_entry_sv(&mut body, "mpris:artUrl", |buf| {
            put_variant_string(buf, src);
        });
    }
    let len = (body.len() - start) as u32;
    body[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
    body
}

fn put_player_property(buf: &mut Vec<u8>, snapshot: &HostSnapshot, name: &str) -> bool {
    match name {
        "PlaybackStatus" => put_entry_sv(buf, name, |out| {
            put_variant_string(out, snapshot.playback_status());
        }),
        "Rate" | "MinimumRate" | "MaximumRate" => put_entry_sv(buf, name, |out| {
            put_variant_f64(out, snapshot.rate());
        }),
        "Metadata" => put_entry_sv(buf, name, |out| {
            put_signature(out, "a{sv}");
            pad(out, 4);
            out.extend_from_slice(&metadata_body(snapshot));
        }),
        "Volume" => put_entry_sv(buf, name, |out| put_variant_f64(out, 1.0)),
        "Position" => put_entry_sv(buf, name, |out| {
            put_variant_i64(out, snapshot.position_micros());
        }),
        "CanGoNext" => put_entry_sv(buf, name, |out| {
            put_variant_bool(out, snapshot.can_go_next())
        }),
        "CanGoPrevious" => put_entry_sv(buf, name, |out| {
            put_variant_bool(out, snapshot.can_go_previous())
        }),
        "CanPlay" => put_entry_sv(buf, name, |out| put_variant_bool(out, snapshot.can_play())),
        "CanPause" => put_entry_sv(buf, name, |out| put_variant_bool(out, snapshot.can_pause())),
        "CanSeek" => put_entry_sv(buf, name, |out| put_variant_bool(out, snapshot.can_seek())),
        "CanControl" => put_entry_sv(buf, name, |out| {
            put_variant_bool(out, snapshot.can_control())
        }),
        _ => return false,
    }
    true
}

fn put_root_property(buf: &mut Vec<u8>, name: &str) -> bool {
    match name {
        "CanQuit" | "CanRaise" | "HasTrackList" => {
            put_entry_sv(buf, name, |out| put_variant_bool(out, false));
        }
        "Identity" => put_entry_sv(buf, name, |out| put_variant_string(out, &identity())),
        "DesktopEntry" => put_entry_sv(buf, name, |out| put_variant_string(out, &desktop_id())),
        "SupportedUriSchemes" | "SupportedMimeTypes" => {
            put_entry_sv(buf, name, |out| put_variant_string_array(out, &[]));
        }
        _ => return false,
    }
    true
}

pub(super) fn properties_changed_body(snapshot: &HostSnapshot) -> Vec<u8> {
    let mut body = Vec::new();
    put_str(&mut body, PLAYER_IFACE);
    pad(&mut body, 4);
    let len_at = body.len();
    body.extend_from_slice(&0u32.to_le_bytes());
    let start = body.len();
    for name in [
        "PlaybackStatus",
        "Rate",
        "Metadata",
        "CanGoNext",
        "CanGoPrevious",
        "CanPlay",
        "CanPause",
        "CanSeek",
        "CanControl",
    ] {
        put_player_property(&mut body, snapshot, name);
    }
    let len = (body.len() - start) as u32;
    body[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
    pad(&mut body, 4);
    let inv_at = body.len();
    body.extend_from_slice(&0u32.to_le_bytes());
    let inv_start = body.len();
    put_str(&mut body, "Position");
    let inv_len = (body.len() - inv_start) as u32;
    body[inv_at..inv_at + 4].copy_from_slice(&inv_len.to_le_bytes());
    body
}

fn get_all_body(interface: &str, snapshot: &HostSnapshot) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    pad(&mut body, 4);
    let len_at = body.len();
    body.extend_from_slice(&0u32.to_le_bytes());
    let start = body.len();
    match interface {
        PLAYER_IFACE => {
            for name in [
                "PlaybackStatus",
                "Rate",
                "Metadata",
                "Volume",
                "Position",
                "MinimumRate",
                "MaximumRate",
                "CanGoNext",
                "CanGoPrevious",
                "CanPlay",
                "CanPause",
                "CanSeek",
                "CanControl",
            ] {
                put_player_property(&mut body, snapshot, name);
            }
        }
        ROOT_IFACE => {
            for name in [
                "CanQuit",
                "CanRaise",
                "HasTrackList",
                "Identity",
                "DesktopEntry",
                "SupportedUriSchemes",
                "SupportedMimeTypes",
            ] {
                put_root_property(&mut body, name);
            }
        }
        _ => return None,
    }
    let len = (body.len() - start) as u32;
    body[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
    Some(body)
}

fn get_property_body(interface: &str, property: &str, snapshot: &HostSnapshot) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    match interface {
        PLAYER_IFACE => {
            if !put_player_property(&mut body, snapshot, property) {
                return None;
            }
            // put_player_property writes a dict entry (key + variant). Strip the key.
            Some(strip_dict_key(body)?)
        }
        ROOT_IFACE => {
            if !put_root_property(&mut body, property) {
                return None;
            }
            Some(strip_dict_key(body)?)
        }
        _ => None,
    }
}

fn strip_dict_key(entry: Vec<u8>) -> Option<Vec<u8>> {
    let mut i = 0usize;
    i = (i + 7) & !7;
    i = (i + 3) & !3;
    let len = u32::from_le_bytes(entry.get(i..i + 4)?.try_into().ok()?) as usize;
    i += 4 + len + 1;
    Some(entry.get(i..)?.to_vec())
}

struct Incoming {
    kind: u8,
    serial: u32,
    path: String,
    interface: String,
    member: String,
    sender: String,
    #[allow(dead_code)]
    signature: String,
    body: Vec<u8>,
    reply_serial: Option<u32>,
}

fn read_string(bytes: &[u8], at: usize) -> Option<(String, usize)> {
    let at = (at + 3) & !3;
    let len = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
    let start = at + 4;
    let text = std::str::from_utf8(bytes.get(start..start + len)?).ok()?;
    Some((text.to_string(), start + len + 1))
}

fn read_header_fields(fields: &[u8]) -> Option<Incoming> {
    let mut i = 0usize;
    let mut path = String::new();
    let mut interface = String::new();
    let mut member = String::new();
    let mut sender = String::new();
    let mut signature = String::new();
    let mut reply_serial = None;
    while i < fields.len() {
        i = (i + 7) & !7;
        let code = *fields.get(i)?;
        let sig_len = *fields.get(i + 1)? as usize;
        let sig = fields.get(i + 2..i + 2 + sig_len)?;
        let value = i + 2 + sig_len + 1;
        match sig.first()? {
            b's' | b'o' => {
                let (text, next) = read_string(fields, value)?;
                match code {
                    1 => path = text,
                    2 => interface = text,
                    3 => member = text,
                    6 => {}
                    7 => sender = text,
                    _ => {}
                }
                i = next;
            }
            b'g' => {
                let len = *fields.get(value)? as usize;
                signature = std::str::from_utf8(fields.get(value + 1..value + 1 + len)?)
                    .ok()?
                    .to_string();
                i = value + 1 + len + 1;
            }
            b'u' => {
                let at = (value + 3) & !3;
                let n = u32::from_le_bytes(fields.get(at..at + 4)?.try_into().ok()?);
                if code == 5 {
                    reply_serial = Some(n);
                }
                i = at + 4;
            }
            _ => return None,
        }
    }
    Some(Incoming {
        kind: 0,
        serial: 0,
        path,
        interface,
        member,
        sender,
        signature,
        body: Vec::new(),
        reply_serial,
    })
}

fn read_message(stream: &mut UnixStream) -> io::Result<Incoming> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut fixed = [0u8; 16];
    stream.read_exact(&mut fixed)?;
    if fixed[0] != b'l' || fixed[3] != 1 {
        return Err(invalid());
    }
    let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
    let serial = u32::from_le_bytes(fixed[8..12].try_into().unwrap());
    let fields_len = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
    let padded = (fields_len + 7) & !7;
    let total = padded.checked_add(body_len).ok_or_else(invalid)?;
    if total > 1 << 20 {
        return Err(invalid());
    }
    let mut rest = vec![0u8; total];
    stream.read_exact(&mut rest)?;
    let fields = rest.get(..fields_len).ok_or_else(invalid)?;
    let mut incoming = read_header_fields(fields).ok_or_else(invalid)?;
    incoming.kind = fixed[1];
    incoming.serial = serial;
    incoming.body = rest.get(padded..).ok_or_else(invalid)?.to_vec();
    Ok(incoming)
}

fn wait_reply(stream: &mut UnixStream, serial: u32, deadline: Instant) -> io::Result<bool> {
    while Instant::now() <= deadline {
        match read_message(stream) {
            Ok(message) if message.reply_serial == Some(serial) => {
                return Ok(message.kind == 2);
            }
            Ok(_) => continue,
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut =>
            {
                if Instant::now() > deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

fn dispatch_player(member: &str, body: &[u8], snapshot: &HostSnapshot) {
    match member {
        "Play" => queue_action(HostAction::named("play")),
        "Pause" => queue_action(HostAction::named("pause")),
        "Stop" => queue_action(HostAction::named("stop")),
        "Next" => queue_action(HostAction::named("nexttrack")),
        "Previous" => queue_action(HostAction::named("previoustrack")),
        "PlayPause" => {
            if snapshot.playback_state == "playing" {
                queue_action(HostAction::named("pause"));
            } else {
                queue_action(HostAction::named("play"));
            }
        }
        "Seek" => {
            let at = (0usize + 7) & !7;
            if let Some(chunk) = body.get(at..at + 8)
                && let Ok(bytes) = <[u8; 8]>::try_from(chunk)
            {
                let offset = i64::from_le_bytes(bytes) as f64 / 1_000_000.0;
                if snapshot.has_action("seekto") {
                    let position = snapshot.position.unwrap_or(0.0) + offset;
                    queue_action(HostAction {
                        name: "seekto".into(),
                        seek_time: Some(position.max(0.0)),
                        seek_offset: None,
                    });
                } else if offset >= 0.0 {
                    queue_action(HostAction {
                        name: "seekforward".into(),
                        seek_offset: Some(offset),
                        seek_time: None,
                    });
                } else {
                    queue_action(HostAction {
                        name: "seekbackward".into(),
                        seek_offset: Some(-offset),
                        seek_time: None,
                    });
                }
            }
        }
        "SetPosition" => {
            if let Some((_, next)) = read_string(body, 0) {
                let at = (next + 7) & !7;
                if let Some(chunk) = body.get(at..at + 8)
                    && let Ok(bytes) = <[u8; 8]>::try_from(chunk)
                {
                    let position = i64::from_le_bytes(bytes) as f64 / 1_000_000.0;
                    queue_action(HostAction {
                        name: "seekto".into(),
                        seek_time: Some(position.max(0.0)),
                        seek_offset: None,
                    });
                }
            }
        }
        _ => {}
    }
}

fn handle_call(
    stream: &mut UnixStream,
    message: &Incoming,
    snapshot: &HostSnapshot,
) -> io::Result<()> {
    if message.path != OBJECT_PATH {
        let reply = encode_error(
            next_serial(),
            message.serial,
            &message.sender,
            "org.freedesktop.DBus.Error.UnknownObject",
        );
        return stream.write_all(&reply);
    }
    match (message.interface.as_str(), message.member.as_str()) {
        (INTROSPECT_IFACE, "Introspect") | ("", "Introspect") => {
            let mut body = Vec::new();
            put_str(&mut body, INTROSPECT_XML);
            let reply = encode_return(next_serial(), message.serial, &message.sender, "s", &body);
            stream.write_all(&reply)
        }
        (PROPERTIES_IFACE, "Get") => {
            let (iface, next) = read_string(&message.body, 0).unwrap_or_default();
            let (property, _) = read_string(&message.body, next).unwrap_or_default();
            if let Some(body) = get_property_body(&iface, &property, snapshot) {
                let reply =
                    encode_return(next_serial(), message.serial, &message.sender, "v", &body);
                stream.write_all(&reply)
            } else {
                let reply = encode_error(
                    next_serial(),
                    message.serial,
                    &message.sender,
                    "org.freedesktop.DBus.Error.UnknownProperty",
                );
                stream.write_all(&reply)
            }
        }
        (PROPERTIES_IFACE, "GetAll") => {
            let (iface, _) = read_string(&message.body, 0).unwrap_or_default();
            if let Some(body) = get_all_body(&iface, snapshot) {
                let reply = encode_return(
                    next_serial(),
                    message.serial,
                    &message.sender,
                    "a{sv}",
                    &body,
                );
                stream.write_all(&reply)
            } else {
                let reply = encode_error(
                    next_serial(),
                    message.serial,
                    &message.sender,
                    "org.freedesktop.DBus.Error.UnknownInterface",
                );
                stream.write_all(&reply)
            }
        }
        (PROPERTIES_IFACE, "Set") => {
            let reply = encode_error(
                next_serial(),
                message.serial,
                &message.sender,
                "org.freedesktop.DBus.Error.PropertyReadOnly",
            );
            stream.write_all(&reply)
        }
        (PLAYER_IFACE, member) => {
            dispatch_player(member, &message.body, snapshot);
            let reply = encode_return(next_serial(), message.serial, &message.sender, "", &[]);
            stream.write_all(&reply)
        }
        (ROOT_IFACE, "Raise" | "Quit") => {
            let reply = encode_return(next_serial(), message.serial, &message.sender, "", &[]);
            stream.write_all(&reply)
        }
        _ => {
            let reply = encode_error(
                next_serial(),
                message.serial,
                &message.sender,
                "org.freedesktop.DBus.Error.UnknownMethod",
            );
            stream.write_all(&reply)
        }
    }
}

fn emit_properties(stream: &mut UnixStream, snapshot: &HostSnapshot) -> io::Result<()> {
    let body = properties_changed_body(snapshot);
    let message = encode_signal(
        next_serial(),
        OBJECT_PATH,
        PROPERTIES_IFACE,
        "PropertiesChanged",
        "sa{sv}as",
        &body,
    );
    stream.write_all(&message)
}

fn run_worker(
    snapshot: Arc<Mutex<HostSnapshot>>,
    commands: mpsc::Receiver<Command>,
    ready: Arc<(Mutex<Option<Result<(), &'static str>>>, std::sync::Condvar)>,
    running: Arc<AtomicBool>,
) {
    let fail = |message: &'static str| {
        let (lock, cond) = &*ready;
        if let Ok(mut slot) = lock.lock() {
            *slot = Some(Err(message));
        }
        cond.notify_all();
    };

    let Some(address) = session_address() else {
        fail("no D-Bus session bus is available for MPRIS");
        return;
    };
    let deadline = Instant::now() + READY_DEADLINE;
    let mut stream = match open_authenticated(&address, deadline) {
        Ok(stream) => stream,
        Err(_) => {
            fail("the D-Bus session bus did not accept the MPRIS client");
            return;
        }
    };
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let name = well_known_name();
    let mut request_body = Vec::new();
    put_str(&mut request_body, &name);
    pad(&mut request_body, 4);
    request_body.extend_from_slice(&0u32.to_le_bytes());
    let serial = next_serial();
    let request = encode_method_call(
        serial,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        "su",
        &request_body,
    );
    if stream.write_all(&request).is_err()
        || !wait_reply(&mut stream, serial, deadline).unwrap_or(false)
    {
        fail("MPRIS RequestName was not granted on the session bus");
        return;
    }
    {
        let (lock, cond) = &*ready;
        if let Ok(mut slot) = lock.lock() {
            *slot = Some(Ok(()));
        }
        cond.notify_all();
    }
    if let Ok(guard) = snapshot.lock() {
        let _ = emit_properties(&mut stream, &guard);
    }

    while running.load(Ordering::SeqCst) {
        match commands.recv_timeout(Duration::from_millis(20)) {
            Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Command::Publish) => {
                if let Ok(guard) = snapshot.lock()
                    && emit_properties(&mut stream, &guard).is_err()
                {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        match read_message(&mut stream) {
            Ok(message) if message.kind == 1 => {
                let current = snapshot.lock().ok().map(|guard| guard.clone());
                if let Some(current) = current {
                    let _ = handle_call(&mut stream, &message, &current);
                }
            }
            Ok(_) => {}
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    || err.kind() == io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
    running.store(false, Ordering::SeqCst);
}

fn wait_ready(
    ready: &Arc<(Mutex<Option<Result<(), &'static str>>>, std::sync::Condvar)>,
) -> Result<(), &'static str> {
    let (lock, cond) = &**ready;
    let mut slot = lock
        .lock()
        .map_err(|_| "the MPRIS worker lock was poisoned")?;
    let deadline = Instant::now() + READY_DEADLINE;
    while slot.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the MPRIS worker did not become ready");
        }
        let (next, timeout) = cond
            .wait_timeout(slot, remaining)
            .map_err(|_| "the MPRIS worker lock was poisoned")?;
        slot = next;
        if timeout.timed_out() && slot.is_none() {
            return Err("the MPRIS worker did not become ready");
        }
    }
    slot.clone()
        .unwrap_or(Err("the MPRIS worker did not become ready"))
}

fn ensure_worker(snapshot: HostSnapshot) -> Result<Sender<Command>, &'static str> {
    let mut guard = WORKER
        .lock()
        .map_err(|_| "the MPRIS worker lock was poisoned")?;
    if let Some(worker) = guard.as_ref()
        && !worker.thread.is_finished()
    {
        if let Ok(mut current) = worker.snapshot.lock() {
            *current = snapshot;
        }
        return Ok(worker.commands.clone());
    }
    *guard = None;
    let shared = Arc::new(Mutex::new(snapshot));
    let (tx, rx) = mpsc::channel();
    let ready = Arc::new((Mutex::new(None), std::sync::Condvar::new()));
    let running = Arc::new(AtomicBool::new(true));
    let thread = std::thread::Builder::new()
        .name("w3cos-mpris".into())
        .spawn({
            let snapshot = Arc::clone(&shared);
            let ready = Arc::clone(&ready);
            let running = Arc::clone(&running);
            move || run_worker(snapshot, rx, ready, running)
        })
        .map_err(|_| "the MPRIS worker thread could not start")?;
    let worker = Worker {
        snapshot: shared,
        commands: tx.clone(),
        thread,
    };
    if let Err(err) = wait_ready(&ready) {
        let _ = worker.commands.send(Command::Shutdown);
        let _ = worker.thread.join();
        return Err(err);
    }
    *guard = Some(worker);
    Ok(tx)
}

pub(super) fn publish(snapshot: &HostSnapshot) -> Result<(), &'static str> {
    if session_address().is_none() {
        return Err("no D-Bus session bus is available for MPRIS");
    }
    let commands = ensure_worker(snapshot.clone())?;
    commands
        .send(Command::Publish)
        .map_err(|_| "the MPRIS worker is no longer running")?;
    Ok(())
}

pub(super) fn shutdown() {
    if let Ok(mut guard) = WORKER.lock()
        && let Some(worker) = guard.take()
    {
        let _ = worker.commands.send(Command::Shutdown);
        let _ = worker.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_body_includes_title_artist_album_and_length() {
        let snapshot = HostSnapshot {
            title: "Aligned".into(),
            artist: "W3COS".into(),
            album: "Runtime".into(),
            playback_state: "playing".into(),
            duration: Some(120.0),
            artwork_src: Some("https://example.test/cover.png".into()),
            ..HostSnapshot::default()
        };
        let body = metadata_body(&snapshot);
        let bytes = String::from_utf8_lossy(&body);
        assert!(bytes.contains("xesam:title"));
        assert!(bytes.contains("Aligned"));
        assert!(bytes.contains("xesam:artist"));
        assert!(bytes.contains("W3COS"));
        assert!(bytes.contains("xesam:album"));
        assert!(bytes.contains("Runtime"));
        assert!(bytes.contains("mpris:length"));
        assert!(bytes.contains("mpris:artUrl"));
        assert!(bytes.contains("https://example.test/cover.png"));
        assert!(bytes.contains("mpris:trackid"));
    }

    #[test]
    fn relative_artwork_is_not_published_as_art_url() {
        let snapshot = HostSnapshot {
            title: "Aligned".into(),
            artwork_src: Some("cover.png".into()),
            ..HostSnapshot::default()
        };
        let body = metadata_body(&snapshot);
        let bytes = String::from_utf8_lossy(&body);
        assert!(!bytes.contains("mpris:artUrl"));
        assert!(!bytes.contains("cover.png"));
    }

    #[test]
    fn properties_changed_carries_playback_status_and_invalidates_position() {
        let snapshot = HostSnapshot {
            title: "Aligned".into(),
            playback_state: "paused".into(),
            actions: vec!["play".into(), "pause".into()],
            ..HostSnapshot::default()
        };
        let body = properties_changed_body(&snapshot);
        let bytes = String::from_utf8_lossy(&body);
        assert!(bytes.contains(PLAYER_IFACE));
        assert!(bytes.contains("PlaybackStatus"));
        assert!(bytes.contains("Paused"));
        assert!(bytes.contains("CanPlay"));
        assert!(bytes.contains("Position"));
    }

    #[test]
    fn well_known_name_is_instance_scoped() {
        let name = well_known_name();
        assert!(name.starts_with("org.mpris.MediaPlayer2.w3cos.instance"));
        assert!(name.contains(&std::process::id().to_string()));
    }
}
