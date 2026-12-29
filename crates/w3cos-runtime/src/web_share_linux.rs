//! Linux XDG Desktop Portal OpenURI adapter for `navigator.share`.
//!
//! There is no freedesktop Share portal yet. The equivalent OS share UI is
//! the desktop portal app chooser (`org.freedesktop.portal.OpenURI` with
//! `ask=true`): the user picks a target, or cancels. This module talks to
//! the session bus through zbus and does not link GTK.
//!
//! URL-only payloads use `OpenURI`. File and text payloads write temporary
//! files and use `OpenFile`. A missing bus, portal, or chooser is
//! unsupported. Portal response 1 is a user cancel.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};

use super::{ShareError, ShareRequest, sanitize_file_name, text_payload};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const OPEN_URI: &str = "org.freedesktop.portal.OpenURI";
const REQUEST: &str = "org.freedesktop.portal.Request";

static TOKEN: AtomicU64 = AtomicU64::new(1);

fn next_token() -> String {
    format!(
        "w3cosshare{}_{}",
        std::process::id(),
        TOKEN.fetch_add(1, Ordering::Relaxed)
    )
}

fn request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

fn options(token: &str) -> HashMap<String, OwnedValue> {
    let mut options = HashMap::new();
    options.insert(
        "handle_token".into(),
        OwnedValue::try_from(Value::from(token)).expect("handle_token"),
    );
    options.insert(
        "ask".into(),
        OwnedValue::try_from(Value::from(true)).expect("ask"),
    );
    options
}

fn map_response(code: u32) -> Result<(), ShareError> {
    match code {
        0 => Ok(()),
        1 => Err(ShareError::Aborted),
        _ => Err(ShareError::Unsupported(
            "the XDG Desktop Portal share chooser failed",
        )),
    }
}

fn wait_response(conn: &Connection, expected: &str, handle: &str) -> Result<(), ShareError> {
    let path = if handle.is_empty() { expected } else { handle };
    let request = Proxy::new(conn, PORTAL, path, REQUEST).map_err(|_| {
        ShareError::Unsupported("the XDG Desktop Portal share request is unavailable")
    })?;
    let mut signals = request.receive_signal("Response").map_err(|_| {
        ShareError::Unsupported("the XDG Desktop Portal share chooser did not signal")
    })?;
    let message = signals.next().ok_or(ShareError::Unsupported(
        "the XDG Desktop Portal share chooser returned no response",
    ))?;
    let (code, _results): (u32, HashMap<String, OwnedValue>) =
        message.body().deserialize().map_err(|_| {
            ShareError::Unsupported("the XDG Desktop Portal share response was invalid")
        })?;
    map_response(code)
}

fn open_uri(conn: &Connection, uri: &str) -> Result<(), ShareError> {
    let token = next_token();
    let unique = conn
        .unique_name()
        .ok_or(ShareError::Unsupported(
            "the session bus has no unique name for the share portal",
        ))?
        .to_string();
    let expected = request_path(&unique, &token);
    let request = Proxy::new(conn, PORTAL, expected.as_str(), REQUEST).map_err(|_| {
        ShareError::Unsupported("the XDG Desktop Portal share request is unavailable")
    })?;
    let mut signals = request.receive_signal("Response").ok();
    let portal = Proxy::new(conn, PORTAL, PORTAL_PATH, OPEN_URI)
        .map_err(|_| ShareError::Unsupported("org.freedesktop.portal.OpenURI is unavailable"))?;
    let handle: OwnedObjectPath = portal
        .call("OpenURI", &("", uri, options(&token)))
        .map_err(|_| {
            ShareError::Unsupported("the XDG Desktop Portal OpenURI chooser is missing")
        })?;
    if let Some(mut signals) = signals.take()
        && handle.as_str() == expected
    {
        let message = signals.next().ok_or(ShareError::Unsupported(
            "the XDG Desktop Portal share chooser returned no response",
        ))?;
        let (code, _results): (u32, HashMap<String, OwnedValue>) =
            message.body().deserialize().map_err(|_| {
                ShareError::Unsupported("the XDG Desktop Portal share response was invalid")
            })?;
        return map_response(code);
    }
    wait_response(conn, &expected, handle.as_str())
}

fn open_file(conn: &Connection, file: &File) -> Result<(), ShareError> {
    let token = next_token();
    let unique = conn
        .unique_name()
        .ok_or(ShareError::Unsupported(
            "the session bus has no unique name for the share portal",
        ))?
        .to_string();
    let expected = request_path(&unique, &token);
    let request = Proxy::new(conn, PORTAL, expected.as_str(), REQUEST).map_err(|_| {
        ShareError::Unsupported("the XDG Desktop Portal share request is unavailable")
    })?;
    let mut signals = request.receive_signal("Response").ok();
    let portal = Proxy::new(conn, PORTAL, PORTAL_PATH, OPEN_URI)
        .map_err(|_| ShareError::Unsupported("org.freedesktop.portal.OpenURI is unavailable"))?;
    let handle: OwnedObjectPath = portal
        .call("OpenFile", &("", Fd::from(file.as_fd()), options(&token)))
        .map_err(|_| {
            ShareError::Unsupported("the XDG Desktop Portal OpenFile chooser is missing")
        })?;
    if let Some(mut signals) = signals.take()
        && handle.as_str() == expected
    {
        let message = signals.next().ok_or(ShareError::Unsupported(
            "the XDG Desktop Portal share chooser returned no response",
        ))?;
        let (code, _results): (u32, HashMap<String, OwnedValue>) =
            message.body().deserialize().map_err(|_| {
                ShareError::Unsupported("the XDG Desktop Portal share response was invalid")
            })?;
        return map_response(code);
    }
    wait_response(conn, &expected, handle.as_str())
}

fn write_share_dir(request: &ShareRequest) -> Result<(PathBuf, PathBuf), ShareError> {
    let dir = std::env::temp_dir().join(format!(
        "w3cos-share-{}-{}",
        std::process::id(),
        TOKEN.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).map_err(|_| {
        ShareError::Unsupported("could not write a temporary file for navigator.share")
    })?;
    let mut first: Option<PathBuf> = None;
    for file in &request.files {
        let path = dir.join(sanitize_file_name(&file.name));
        std::fs::write(&path, &file.bytes).map_err(|_| {
            ShareError::Unsupported("could not write a temporary file for navigator.share")
        })?;
        if first.is_none() {
            first = Some(path);
        }
    }
    if let Some(text) = text_payload(request)
        && (request.files.is_empty() || request.url.is_some() || request.title.is_some())
    {
        let path = dir.join("share.txt");
        let mut out = File::create(&path).map_err(|_| {
            ShareError::Unsupported("could not write a temporary file for navigator.share")
        })?;
        out.write_all(text.as_bytes()).map_err(|_| {
            ShareError::Unsupported("could not write a temporary file for navigator.share")
        })?;
        if first.is_none() {
            first = Some(path);
        }
    }
    let Some(path) = first else {
        return Err(ShareError::Unsupported(
            "navigator.share has no file or text payload for the portal chooser",
        ));
    };
    Ok((dir, path))
}

fn keep_temp_dir(_dir: &Path) {
    // The portal reads the fd after OpenFile returns. Leave the directory
    // until process exit; tests never take this path.
}

fn is_url_only(request: &ShareRequest) -> Option<&str> {
    if !request.files.is_empty() {
        return None;
    }
    if request
        .title
        .as_deref()
        .is_some_and(|value| !value.is_empty())
    {
        return None;
    }
    if request
        .text
        .as_deref()
        .is_some_and(|value| !value.is_empty())
    {
        return None;
    }
    request.url.as_deref().filter(|url| !url.is_empty())
}

pub(super) fn share(request: &ShareRequest) -> Result<(), ShareError> {
    let conn = Connection::session().map_err(|_| {
        ShareError::Unsupported("no D-Bus session bus is available for the share portal")
    })?;
    if let Some(url) = is_url_only(request) {
        return open_uri(&conn, url);
    }
    let (dir, path) = write_share_dir(request)?;
    let file = File::open(&path).map_err(|_| {
        ShareError::Unsupported("could not open the temporary share file for the portal")
    })?;
    let result = open_file(&conn, &file);
    keep_temp_dir(&dir);
    result
}
