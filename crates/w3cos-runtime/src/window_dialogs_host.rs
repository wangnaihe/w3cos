//! Desktop host adapter for `window.alert`, `window.confirm`, and `window.prompt`.
//!
//! JavaScript conversion lives in [`crate::jsdom`]. This module talks to a
//! native dialog when one is actually present:
//!
//! - Linux: `zenity` then `kdialog` (the same class of process dialog rfd
//!   uses for messages; no GTK is linked). A missing display or binary is
//!   an error.
//! - macOS: `NSAlert` (AppKit). Prompt uses an `NSTextField` accessory.
//! - Windows: `MessageBoxW` for alert/confirm and a small Win32 prompt.
//!
//! A missing adapter, display, or dialog tool is
//! [`DialogError::Unsupported`]. User cancel of confirm is `Ok(false)`;
//! user cancel of prompt is `Ok(None)`. Nothing here invents a `true`
//! confirmation or typed prompt text, except host injection used by tests.
//!
//! Tests inject [`install_alert_ok`] / [`install_confirm`] /
//! [`install_prompt`] / [`install_unavailable`]. Unit tests never open a
//! host dialog unless `W3COS_WINDOW_DIALOGS_DEVICE_TESTS=1`.
//!
//! The desktop adapter is the `host-window-dialogs` feature. It is part of
//! the crate `default` set and of `w3cos-shell`. Ordinary AOT linkage
//! leaves it off (`W3COS_RUNTIME_FEATURES=host-window-dialogs` for a
//! generated app). No extra crates on Linux.

use std::cell::RefCell;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogError {
    Unsupported(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogRequest {
    pub kind: &'static str,
    pub message: String,
    pub default: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BackendKind {
    Platform,
    AlertOk,
    Confirm(bool),
    Prompt(Option<String>),
    Unavailable,
}

thread_local! {
    static KIND: RefCell<BackendKind> = const { RefCell::new(BackendKind::Platform) };
    static LAST: RefCell<Option<DialogRequest>> = const { RefCell::new(None) };
}

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-window-dialogs",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "zenity/kdialog"
    }
    #[cfg(all(feature = "host-window-dialogs", target_os = "macos"))]
    {
        "NSAlert"
    }
    #[cfg(all(feature = "host-window-dialogs", target_os = "windows"))]
    {
        "MessageBoxW"
    }
    #[cfg(not(all(
        feature = "host-window-dialogs",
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
        feature = "host-window-dialogs",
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
    !cfg!(test)
        || std::env::var_os("W3COS_WINDOW_DIALOGS_DEVICE_TESTS").as_deref() == Some("1".as_ref())
}

pub fn install_alert_ok() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::AlertOk);
}

pub fn install_confirm(accepted: bool) {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Confirm(accepted));
}

pub fn install_prompt(text: Option<&str>) {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Prompt(text.map(str::to_string)));
}

pub fn install_unavailable() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Unavailable);
}

pub fn last_request() -> Option<DialogRequest> {
    LAST.with(|slot| slot.borrow().clone())
}

pub fn reset() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Platform);
    LAST.with(|slot| *slot.borrow_mut() = None);
}

fn record(kind: &'static str, message: &str, default: Option<&str>) {
    LAST.with(|slot| {
        *slot.borrow_mut() = Some(DialogRequest {
            kind,
            message: message.to_string(),
            default: default.map(str::to_string),
        });
    });
}

fn refuse_native() -> Result<(), DialogError> {
    if !desktop_adapter() {
        return Err(DialogError::Unsupported(
            "window dialogs have no native host adapter in this build",
        ));
    }
    if !native_calls_allowed() {
        return Err(DialogError::Unsupported(
            "native window dialogs are disabled in this test process",
        ));
    }
    if !display_available() {
        return Err(DialogError::Unsupported(
            "no display is available for a native window dialog",
        ));
    }
    Ok(())
}

pub fn alert(message: &str) -> Result<(), DialogError> {
    record("alert", message, None);
    match KIND.with(|kind| kind.borrow().clone()) {
        BackendKind::AlertOk => Ok(()),
        BackendKind::Unavailable => Err(DialogError::Unsupported(
            "window.alert has no native host dialog in this host",
        )),
        BackendKind::Confirm(_) | BackendKind::Prompt(_) => Err(DialogError::Unsupported(
            "window.alert host injection does not match this call",
        )),
        BackendKind::Platform => {
            refuse_native()?;
            platform::alert(message)
        }
    }
}

pub fn confirm(message: &str) -> Result<bool, DialogError> {
    record("confirm", message, None);
    match KIND.with(|kind| kind.borrow().clone()) {
        BackendKind::Confirm(accepted) => Ok(accepted),
        BackendKind::Unavailable => Err(DialogError::Unsupported(
            "window.confirm has no native host dialog in this host",
        )),
        BackendKind::AlertOk | BackendKind::Prompt(_) => Err(DialogError::Unsupported(
            "window.confirm host injection does not match this call",
        )),
        BackendKind::Platform => {
            refuse_native()?;
            platform::confirm(message)
        }
    }
}

pub fn prompt(message: &str, default: &str) -> Result<Option<String>, DialogError> {
    record("prompt", message, Some(default));
    match KIND.with(|kind| kind.borrow().clone()) {
        BackendKind::Prompt(text) => Ok(text),
        BackendKind::Unavailable => Err(DialogError::Unsupported(
            "window.prompt has no native host dialog in this host",
        )),
        BackendKind::AlertOk | BackendKind::Confirm(_) => Err(DialogError::Unsupported(
            "window.prompt host injection does not match this call",
        )),
        BackendKind::Platform => {
            refuse_native()?;
            platform::prompt(message, default)
        }
    }
}

#[cfg(all(
    feature = "host-window-dialogs",
    target_os = "linux",
    not(target_env = "ohos")
))]
#[path = "window_dialogs_linux.rs"]
mod platform;

#[cfg(all(feature = "host-window-dialogs", target_os = "macos"))]
#[path = "window_dialogs_macos.rs"]
mod platform;

#[cfg(all(feature = "host-window-dialogs", target_os = "windows"))]
#[path = "window_dialogs_windows.rs"]
mod platform;

#[cfg(not(all(
    feature = "host-window-dialogs",
    any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )
)))]
mod platform {
    use super::DialogError;

    pub(super) fn alert(_message: &str) -> Result<(), DialogError> {
        Err(DialogError::Unsupported(
            "window.alert has no native host adapter in this build",
        ))
    }

    pub(super) fn confirm(_message: &str) -> Result<bool, DialogError> {
        Err(DialogError::Unsupported(
            "window.confirm has no native host adapter in this build",
        ))
    }

    pub(super) fn prompt(_message: &str, _default: &str) -> Result<Option<String>, DialogError> {
        Err(DialogError::Unsupported(
            "window.prompt has no native host adapter in this build",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsdom::{reset_bridge, window_value};
    use w3cos_core::Value;

    fn setup_js() {
        crate::dom::reset_document();
        reset_bridge();
        reset();
    }

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-window-dialogs",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "zenity/kdialog");
        #[cfg(all(feature = "host-window-dialogs", target_os = "macos"))]
        assert_eq!(backend_name(), "NSAlert");
        #[cfg(all(feature = "host-window-dialogs", target_os = "windows"))]
        assert_eq!(backend_name(), "MessageBoxW");
        #[cfg(not(all(
            feature = "host-window-dialogs",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn unit_tests_do_not_open_a_native_dialog() {
        reset();
        assert!(matches!(alert("hello"), Err(DialogError::Unsupported(_))));
        assert!(matches!(confirm("ok?"), Err(DialogError::Unsupported(_))));
        assert!(matches!(
            prompt("name", "Ada"),
            Err(DialogError::Unsupported(_))
        ));
        assert_eq!(last_request().unwrap().kind, "prompt");
        reset();
    }

    #[test]
    fn host_injection_returns_a_real_answer_cancel_and_missing_adapter() {
        reset();
        install_alert_ok();
        assert!(alert("shown").is_ok());
        install_confirm(true);
        assert_eq!(confirm("ok?"), Ok(true));
        install_prompt(Some("typed"));
        assert_eq!(prompt("name", "Ada"), Ok(Some("typed".into())));

        install_confirm(false);
        assert_eq!(confirm("ok?"), Ok(false));
        install_prompt(None);
        assert_eq!(prompt("name", "Ada"), Ok(None));

        install_unavailable();
        assert!(matches!(alert("x"), Err(DialogError::Unsupported(_))));
        assert!(matches!(confirm("x"), Err(DialogError::Unsupported(_))));
        assert!(matches!(prompt("x", ""), Err(DialogError::Unsupported(_))));
        assert_eq!(last_request().unwrap().message, "x");
        reset();
    }

    #[test]
    fn window_methods_return_injected_answers_and_keep_fallback_without_a_host() {
        setup_js();
        let window = window_value();
        install_alert_ok();
        assert_eq!(
            window.call_method("alert", vec![Value::string("shown")]),
            Value::Undefined
        );
        install_confirm(true);
        assert_eq!(
            window.call_method("confirm", vec![Value::string("ok?")]),
            Value::Bool(true)
        );
        install_prompt(Some("Ada Lovelace"));
        assert_eq!(
            window.call_method("prompt", vec![Value::string("name"), Value::string("Ada")]),
            Value::string("Ada Lovelace")
        );

        install_confirm(false);
        assert_eq!(
            window.call_method("confirm", vec![Value::string("ok?")]),
            Value::Bool(false)
        );
        install_prompt(None);
        assert_eq!(
            window.call_method("prompt", vec![Value::string("name")]),
            Value::Null
        );

        reset();
        assert_eq!(
            window.call_method("alert", vec![Value::string("x")]),
            Value::Undefined
        );
        assert_eq!(
            window.call_method("confirm", vec![Value::string("x")]),
            Value::Bool(false)
        );
        assert_eq!(
            window.call_method("prompt", vec![Value::string("x")]),
            Value::Null
        );
        assert_eq!(last_request().unwrap().kind, "prompt");
        reset();
    }
}
