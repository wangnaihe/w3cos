//! Linux Unity launcher badge for `navigator.setAppBadge`.
//!
//! Emits `com.canonical.Unity.LauncherEntry.Update` on the session bus.
//! Docks that implement the Unity protocol (Unity, Plank, KDE Task Manager,
//! some GNOME extensions) show `count` on the application icon. There is no
//! GNOME-core badge portal; a missing session bus is unsupported, never a
//! fabricated host success.

use super::Badge;

const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
const MEMBER: &str = "Update";
const SIGNATURE: &str = "sa{sv}";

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

fn put_variant_bool(buf: &mut Vec<u8>, value: bool) {
    buf.push(1);
    buf.push(b'b');
    buf.push(0);
    pad(buf, 4);
    buf.extend_from_slice(&(u32::from(value)).to_le_bytes());
}

fn put_variant_i64(buf: &mut Vec<u8>, value: i64) {
    buf.push(1);
    buf.push(b'x');
    buf.push(0);
    pad(buf, 8);
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_entry_bool(buf: &mut Vec<u8>, key: &str, value: bool) {
    pad(buf, 8);
    put_str(buf, key);
    put_variant_bool(buf, value);
}

fn put_entry_i64(buf: &mut Vec<u8>, key: &str, value: i64) {
    pad(buf, 8);
    put_str(buf, key);
    put_variant_i64(buf, value);
}

fn desktop_id() -> String {
    std::env::var("W3COS_DESKTOP_ID")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "w3cos".to_string())
}

pub(super) fn app_uri() -> String {
    let id = desktop_id();
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    format!("application://{id}.desktop")
}

/// Body of `Update(sa{sv})`: application URI plus `count` / `count-visible`.
pub(super) fn launcher_body(uri: &str, badge: Option<Badge>) -> Vec<u8> {
    let (count, visible) = match badge {
        None => (0i64, false),
        Some(Badge::Flag) => (0i64, true),
        Some(Badge::Number(value)) => (value.min(i64::MAX as u64) as i64, true),
    };
    let mut body = Vec::new();
    put_str(&mut body, uri);
    pad(&mut body, 4);
    let dict_len_at = body.len();
    body.extend_from_slice(&0u32.to_le_bytes());
    let dict_start = body.len();
    put_entry_i64(&mut body, "count", count);
    put_entry_bool(&mut body, "count-visible", visible);
    let dict_len = (body.len() - dict_start) as u32;
    body[dict_len_at..dict_len_at + 4].copy_from_slice(&dict_len.to_le_bytes());
    body
}

pub(super) fn apply(badge: Option<Badge>) -> Result<(), &'static str> {
    let body = launcher_body(&app_uri(), badge);
    let path = format!("/com/canonical/unity/launcherentry/{}", std::process::id());
    if crate::notification::emit_session_signal(&path, INTERFACE, MEMBER, SIGNATURE, &body) {
        Ok(())
    } else {
        Err("Unity LauncherEntry signal was not delivered on the session bus")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_str(bytes: &[u8], at: usize) -> Option<(String, usize)> {
        let at = (at + 3) & !3;
        let len = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
        let start = at + 4;
        let text = std::str::from_utf8(bytes.get(start..start + len)?).ok()?;
        Some((text.to_string(), start + len + 1))
    }

    #[test]
    fn launcher_body_sets_count_and_visibility() {
        let body = launcher_body("application://w3cos.desktop", Some(Badge::Number(7)));
        let (uri, mut i) = read_str(&body, 0).unwrap();
        assert_eq!(uri, "application://w3cos.desktop");
        i = (i + 3) & !3;
        let dict_len = u32::from_le_bytes(body[i..i + 4].try_into().unwrap()) as usize;
        i += 4;
        assert_eq!(dict_len, body.len() - i);

        i = (i + 7) & !7;
        let (key, next) = read_str(&body, i).unwrap();
        assert_eq!(key, "count");
        assert_eq!(body[next], 1);
        assert_eq!(body[next + 1], b'x');
        let value_at = (next + 3 + 7) & !7;
        let count = i64::from_le_bytes(body[value_at..value_at + 8].try_into().unwrap());
        assert_eq!(count, 7);

        let mut j = value_at + 8;
        j = (j + 7) & !7;
        let (key, next) = read_str(&body, j).unwrap();
        assert_eq!(key, "count-visible");
        assert_eq!(body[next], 1);
        assert_eq!(body[next + 1], b'b');
        let flag_at = (next + 3 + 3) & !3;
        let visible = u32::from_le_bytes(body[flag_at..flag_at + 4].try_into().unwrap());
        assert_eq!(visible, 1);
    }

    #[test]
    fn flag_is_visible_zero_and_clear_hides_count() {
        let flag = launcher_body("application://w3cos.desktop", Some(Badge::Flag));
        let clear = launcher_body("application://w3cos.desktop", None);
        assert_ne!(flag, clear);
        assert!(flag.len() > 32);
        assert!(clear.len() > 32);
    }

    #[test]
    fn app_uri_uses_w3cos_desktop_id() {
        assert_eq!(app_uri(), "application://w3cos.desktop");
    }
}
