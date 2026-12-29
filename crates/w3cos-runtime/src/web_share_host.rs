//! Desktop host adapter for `navigator.share`.
//!
//! The JavaScript payload checks live in [`crate::web_share`]. This module
//! talks to a native share UI when one is actually present:
//!
//! - Linux: XDG Desktop Portal `OpenURI` / `OpenFile` with `ask=true` (the
//!   session-bus app chooser). No GTK. A missing display, session bus, or
//!   portal is an error.
//! - macOS: `NSSharingServicePicker`.
//! - Windows: `DataTransferManager` share UI.
//!
//! A missing adapter, display, portal, or share target is
//! [`ShareError::Unsupported`]. User cancellation is [`ShareError::Aborted`].
//! Nothing here reports success without presenting a real share UI, except
//! host injection used by tests.
//!
//! Tests inject [`install_completed`] / [`install_aborted`] /
//! [`install_unavailable`]. Unit tests never open a share UI unless
//! `W3COS_WEB_SHARE_DEVICE_TESTS=1`.
//!
//! The desktop adapter is the `host-web-share` feature. It is part of the
//! crate `default` set and of `w3cos-shell`. Ordinary AOT linkage leaves it
//! off (`W3COS_RUNTIME_FEATURES=host-web-share` for a generated app).

use std::cell::RefCell;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShareRequest {
    pub title: Option<String>,
    pub text: Option<String>,
    pub url: Option<String>,
    pub files: Vec<ShareFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareError {
    Aborted,
    Unsupported(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackendKind {
    Platform,
    Completed,
    Aborted,
    Unavailable,
}

thread_local! {
    static KIND: RefCell<BackendKind> = const { RefCell::new(BackendKind::Platform) };
    static LAST: RefCell<Option<ShareRequest>> = const { RefCell::new(None) };
}

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-web-share",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "XDG Desktop Portal OpenURI"
    }
    #[cfg(all(feature = "host-web-share", target_os = "macos"))]
    {
        "NSSharingServicePicker"
    }
    #[cfg(all(feature = "host-web-share", target_os = "windows"))]
    {
        "DataTransferManager"
    }
    #[cfg(not(all(
        feature = "host-web-share",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

pub fn native_adapter_enabled() -> bool {
    desktop_adapter()
}

fn desktop_adapter() -> bool {
    cfg!(all(
        feature = "host-web-share",
        any(
            all(target_os = "linux", not(target_env = "ohos")),
            target_os = "macos",
            target_os = "windows"
        )
    ))
}

pub fn display_available() -> bool {
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        true
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        all(target_os = "linux", not(target_env = "ohos"))
    )))]
    {
        false
    }
}

fn native_calls_allowed() -> bool {
    !cfg!(test) || std::env::var_os("W3COS_WEB_SHARE_DEVICE_TESTS").as_deref() == Some("1".as_ref())
}

pub fn install_completed() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Completed);
}

pub fn install_aborted() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Aborted);
}

pub fn install_unavailable() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Unavailable);
}

pub fn last_request() -> Option<ShareRequest> {
    LAST.with(|slot| slot.borrow().clone())
}

pub fn reset() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Platform);
    LAST.with(|slot| *slot.borrow_mut() = None);
}

fn record(request: &ShareRequest) {
    LAST.with(|slot| *slot.borrow_mut() = Some(request.clone()));
}

pub fn share(request: &ShareRequest) -> Result<(), ShareError> {
    record(request);
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Completed => Ok(()),
        BackendKind::Aborted => Err(ShareError::Aborted),
        BackendKind::Unavailable => Err(ShareError::Unsupported(
            "navigator.share has no native share sheet in this host",
        )),
        BackendKind::Platform => share_platform(request),
    }
}

fn share_platform(request: &ShareRequest) -> Result<(), ShareError> {
    if !desktop_adapter() {
        return Err(ShareError::Unsupported(
            "navigator.share has no native share-sheet adapter in this build",
        ));
    }
    if !native_calls_allowed() {
        return Err(ShareError::Unsupported(
            "native share UI is disabled in this test process",
        ));
    }
    if !display_available() {
        return Err(ShareError::Unsupported(
            "no display is available for the native share sheet",
        ));
    }
    platform::share(request)
}

#[cfg(all(
    feature = "host-web-share",
    target_os = "linux",
    not(target_env = "ohos")
))]
#[path = "web_share_linux.rs"]
mod platform;

#[cfg(all(feature = "host-web-share", target_os = "macos"))]
#[path = "web_share_macos.rs"]
mod platform;

#[cfg(all(feature = "host-web-share", target_os = "windows"))]
#[path = "web_share_windows.rs"]
mod platform;

#[cfg(not(all(
    feature = "host-web-share",
    any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )
)))]
mod platform {
    use super::{ShareError, ShareRequest};

    pub(super) fn share(_request: &ShareRequest) -> Result<(), ShareError> {
        Err(ShareError::Unsupported(
            "navigator.share has no native share-sheet adapter in this build",
        ))
    }
}

pub(crate) fn sanitize_file_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .replace('\0', "_");
    let trimmed = base.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        "share.bin".into()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn text_payload(request: &ShareRequest) -> Option<String> {
    let mut lines = Vec::new();
    if let Some(title) = request.title.as_deref().filter(|value| !value.is_empty()) {
        lines.push(title.to_string());
    }
    if let Some(text) = request.text.as_deref().filter(|value| !value.is_empty()) {
        lines.push(text.to_string());
    }
    if let Some(url) = request.url.as_deref().filter(|value| !value.is_empty()) {
        lines.push(url.to_string());
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-web-share",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "XDG Desktop Portal OpenURI");
        #[cfg(all(feature = "host-web-share", target_os = "macos"))]
        assert_eq!(backend_name(), "NSSharingServicePicker");
        #[cfg(all(feature = "host-web-share", target_os = "windows"))]
        assert_eq!(backend_name(), "DataTransferManager");
        #[cfg(not(all(
            feature = "host-web-share",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn unit_tests_do_not_open_a_native_share_sheet() {
        reset();
        let request = ShareRequest {
            text: Some("hello".into()),
            ..ShareRequest::default()
        };
        assert!(matches!(share(&request), Err(ShareError::Unsupported(_))));
        assert_eq!(last_request().as_ref(), Some(&request));
        reset();
    }

    #[test]
    fn host_injection_completes_aborts_and_refuses_without_a_sheet() {
        reset();
        let request = ShareRequest {
            title: Some("W3COS".into()),
            url: Some("https://example.test/share".into()),
            ..ShareRequest::default()
        };
        install_completed();
        assert!(share(&request).is_ok());
        install_aborted();
        assert_eq!(share(&request), Err(ShareError::Aborted));
        install_unavailable();
        assert!(matches!(share(&request), Err(ShareError::Unsupported(_))));
        assert_eq!(last_request().unwrap().title.as_deref(), Some("W3COS"));
        reset();
    }

    #[test]
    fn file_names_cannot_escape_the_share_temp_dir() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("note.txt"), "note.txt");
        assert_eq!(sanitize_file_name("..."), "share.bin");
    }
}
