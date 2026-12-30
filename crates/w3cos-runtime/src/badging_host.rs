//! Desktop host adapter for the Badging API.
//!
//! `navigator.setAppBadge` / `clearAppBadge` keep process-local flag and
//! numeric state. When this adapter applies the badge, it also updates the
//! real host application icon (dock / taskbar / Unity launcher). A host
//! apply that did not happen is never reported as host success.
//!
//! - Linux emits `com.canonical.Unity.LauncherEntry.Update` on the session
//!   bus (`count` / `count-visible`). A missing session bus is unsupported.
//! - macOS sets `NSDockTile.badgeLabel` on the shared `NSApplication`.
//! - Windows draws an overlay through `ITaskbarList3::SetOverlayIcon` on a
//!   process-owned top-level window.
//!
//! Tests and headless CI inject a result with [`install_applied`] /
//! [`install_unavailable`] so `cargo test` never touches the dock. Unit
//! tests do not call the native adapter unless `W3COS_BADGING_DEVICE_TESTS=1`.
//!
//! The desktop adapter is the `host-badging` feature. It is part of the
//! crate `default` set and of `w3cos-shell`. Builds with
//! `default-features = false` leave it off unless the feature is named
//! explicitly (`W3COS_RUNTIME_FEATURES=host-badging` for a generated
//! app). Ordinary AOT linkage probes keep it off. No extra crates are linked.

use std::cell::RefCell;

use crate::badging_web::Badge;

#[cfg(all(feature = "host-badging", target_os = "macos"))]
#[path = "badging_macos.rs"]
mod platform;

#[cfg(all(feature = "host-badging", target_os = "windows"))]
#[path = "badging_windows.rs"]
mod platform;

#[cfg(all(
    feature = "host-badging",
    target_os = "linux",
    not(target_env = "ohos")
))]
#[path = "badging_linux.rs"]
mod platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyKind {
    /// The host application icon / dock / taskbar badge was updated.
    Host,
    /// No platform adapter in this build; process-local state only.
    Compatibility,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Override {
    Applied,
    Unavailable(&'static str),
}

thread_local! {
    static OVERRIDE: RefCell<Option<Override>> = const { RefCell::new(None) };
    static RECORDED: RefCell<Vec<Option<Badge>>> = const { RefCell::new(Vec::new()) };
}

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-badging",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "UnityLauncherEntry"
    }
    #[cfg(all(feature = "host-badging", target_os = "macos"))]
    {
        "NSDockTile"
    }
    #[cfg(all(feature = "host-badging", target_os = "windows"))]
    {
        "ITaskbarList3"
    }
    #[cfg(not(all(
        feature = "host-badging",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

pub fn native_adapter_enabled() -> bool {
    cfg!(all(
        feature = "host-badging",
        any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        ),
        not(target_env = "ohos")
    ))
}

fn native_calls_allowed() -> bool {
    #[cfg(test)]
    {
        std::env::var_os("W3COS_BADGING_DEVICE_TESTS").is_some_and(|value| value == "1")
    }
    #[cfg(not(test))]
    {
        true
    }
}

pub fn reset() {
    OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    RECORDED.with(|slot| slot.borrow_mut().clear());
}

/// Treat the next set/clear as a successful host apply without touching the OS.
pub fn install_applied() {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Applied));
}

/// Treat the next set/clear as a host apply that did not happen.
pub fn install_unavailable(reason: &'static str) {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Unavailable(reason)));
}

/// Host badges recorded by [`install_applied`] (and native applies in device tests).
pub fn recorded() -> Vec<Option<Badge>> {
    RECORDED.with(|slot| slot.borrow().clone())
}

fn record(badge: Option<Badge>) {
    RECORDED.with(|slot| slot.borrow_mut().push(badge));
}

/// Apply or clear the host badge. `None` is `clearAppBadge`.
pub fn apply(badge: Option<Badge>) -> Result<ApplyKind, &'static str> {
    if let Some(kind) = OVERRIDE.with(|slot| *slot.borrow()) {
        return match kind {
            Override::Applied => {
                record(badge);
                Ok(ApplyKind::Host)
            }
            Override::Unavailable(message) => Err(message),
        };
    }
    if !native_adapter_enabled() || !native_calls_allowed() {
        return Ok(ApplyKind::Compatibility);
    }
    platform::apply(badge)?;
    record(badge);
    Ok(ApplyKind::Host)
}

#[cfg(not(all(
    feature = "host-badging",
    any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )
)))]
mod platform {
    use super::Badge;

    pub(super) fn apply(_badge: Option<Badge>) -> Result<(), &'static str> {
        Err("Badging API has no host application-icon adapter in this build")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore() {
        reset();
        crate::badging_web::reset_state();
    }

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-badging",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "UnityLauncherEntry");
        #[cfg(all(feature = "host-badging", target_os = "macos"))]
        assert_eq!(backend_name(), "NSDockTile");
        #[cfg(all(feature = "host-badging", target_os = "windows"))]
        assert_eq!(backend_name(), "ITaskbarList3");
        #[cfg(not(all(
            feature = "host-badging",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn unit_tests_do_not_touch_the_host_icon() {
        restore();
        assert_eq!(apply(Some(Badge::Number(3))), Ok(ApplyKind::Compatibility));
        assert!(recorded().is_empty());
        restore();
    }

    #[test]
    fn host_injection_records_an_applied_badge_and_clear() {
        restore();
        install_applied();
        assert_eq!(apply(Some(Badge::Number(9))), Ok(ApplyKind::Host));
        assert_eq!(apply(Some(Badge::Flag)), Ok(ApplyKind::Host));
        assert_eq!(apply(None), Ok(ApplyKind::Host));
        assert_eq!(
            recorded(),
            vec![Some(Badge::Number(9)), Some(Badge::Flag), None]
        );
        restore();
    }

    #[test]
    fn host_injection_does_not_report_success_when_unavailable() {
        restore();
        install_unavailable("no host badge adapter");
        assert_eq!(apply(Some(Badge::Number(1))), Err("no host badge adapter"));
        assert!(recorded().is_empty());
        restore();
    }

    #[test]
    fn native_adapter_follows_the_host_badging_feature() {
        assert_eq!(
            native_adapter_enabled(),
            cfg!(all(
                feature = "host-badging",
                any(
                    target_os = "macos",
                    target_os = "linux",
                    target_os = "windows"
                ),
                not(target_env = "ohos")
            ))
        );
    }
}
