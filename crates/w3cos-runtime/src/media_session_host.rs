//! Desktop host adapter for the Media Session API.
//!
//! `navigator.mediaSession` keeps in-page metadata, playback/position state,
//! and action handlers. When this adapter publishes, it also updates the host
//! media center and delivers media keys back to those handlers. A publication
//! that did not happen is never reported as host success.
//!
//! - Linux exports an MPRIS player (`org.mpris.MediaPlayer2`) on the session
//!   bus. A missing session bus is unsupported.
//! - macOS writes `MPNowPlayingInfoCenter` and listens on
//!   `MPRemoteCommandCenter`.
//! - Windows uses `SystemMediaTransportControls` on a process-owned window.
//!
//! Tests and headless CI inject a result with [`install_applied`] /
//! [`install_unavailable`] so `cargo test` never needs a desktop session.
//! Unit tests do not call the native adapter unless
//! `W3COS_MEDIA_SESSION_DEVICE_TESTS=1`.
//!
//! The desktop adapter is the `host-media-session` feature. It is part of the
//! crate `default` set and of `w3cos-shell`. Builds with
//! `default-features = false` leave it off unless the feature is named
//! explicitly (`W3COS_RUNTIME_FEATURES=host-media-session` for a generated
//! app). Ordinary AOT linkage probes keep it off.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Mutex;

#[cfg(all(feature = "host-media-session", target_os = "macos"))]
#[path = "media_session_macos.rs"]
mod platform;

#[cfg(all(feature = "host-media-session", target_os = "windows"))]
#[path = "media_session_windows.rs"]
mod platform;

#[cfg(all(
    feature = "host-media-session",
    target_os = "linux",
    not(target_env = "ohos")
))]
#[path = "media_session_linux.rs"]
mod platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyKind {
    /// Metadata and playback state were published to the host media center.
    Host,
    /// No platform adapter in this build; in-page state only.
    Compatibility,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Override {
    Applied,
    Unavailable(&'static str),
}

/// Snapshot of `navigator.mediaSession` for a host media center.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostSnapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_src: Option<String>,
    pub playback_state: String,
    pub duration: Option<f64>,
    pub playback_rate: Option<f64>,
    pub position: Option<f64>,
    pub actions: Vec<String>,
}

impl HostSnapshot {
    pub fn playback_status(&self) -> &'static str {
        match self.playback_state.as_str() {
            "playing" => "Playing",
            "paused" => "Paused",
            _ => "Stopped",
        }
    }

    pub fn has_action(&self, name: &str) -> bool {
        self.actions.iter().any(|action| action == name)
    }

    pub fn can_play(&self) -> bool {
        self.has_action("play")
    }

    pub fn can_pause(&self) -> bool {
        self.has_action("pause")
    }

    pub fn can_go_next(&self) -> bool {
        self.has_action("nexttrack")
    }

    pub fn can_go_previous(&self) -> bool {
        self.has_action("previoustrack")
    }

    pub fn can_seek(&self) -> bool {
        self.has_action("seekto")
            || self.has_action("seekforward")
            || self.has_action("seekbackward")
    }

    pub fn can_stop(&self) -> bool {
        self.has_action("stop")
    }

    pub fn can_control(&self) -> bool {
        self.can_play()
            || self.can_pause()
            || self.can_go_next()
            || self.can_go_previous()
            || self.can_seek()
            || self.can_stop()
    }

    pub fn length_micros(&self) -> Option<i64> {
        self.duration
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| (value * 1_000_000.0) as i64)
    }

    pub fn position_micros(&self) -> i64 {
        self.position
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| (value * 1_000_000.0) as i64)
            .unwrap_or(0)
    }

    pub fn rate(&self) -> f64 {
        self.playback_rate
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(1.0)
    }
}

/// A media-key / media-center command to deliver to a page handler.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostAction {
    pub name: String,
    pub seek_offset: Option<f64>,
    pub seek_time: Option<f64>,
}

impl HostAction {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            seek_offset: None,
            seek_time: None,
        }
    }
}

thread_local! {
    static OVERRIDE: RefCell<Option<Override>> = const { RefCell::new(None) };
    static RECORDED: RefCell<Vec<HostSnapshot>> = const { RefCell::new(Vec::new()) };
}

static INCOMING: Mutex<VecDeque<HostAction>> = Mutex::new(VecDeque::new());

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-media-session",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "MPRIS"
    }
    #[cfg(all(feature = "host-media-session", target_os = "macos"))]
    {
        "MPNowPlayingInfoCenter"
    }
    #[cfg(all(feature = "host-media-session", target_os = "windows"))]
    {
        "SystemMediaTransportControls"
    }
    #[cfg(not(all(
        feature = "host-media-session",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

pub fn native_adapter_enabled() -> bool {
    cfg!(all(
        feature = "host-media-session",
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
        std::env::var_os("W3COS_MEDIA_SESSION_DEVICE_TESTS").is_some_and(|value| value == "1")
    }
    #[cfg(not(test))]
    {
        true
    }
}

pub fn reset() {
    OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    RECORDED.with(|slot| slot.borrow_mut().clear());
    if let Ok(mut incoming) = INCOMING.lock() {
        incoming.clear();
    }
    #[cfg(all(
        feature = "host-media-session",
        any(
            all(target_os = "linux", not(target_env = "ohos")),
            target_os = "macos",
            target_os = "windows"
        )
    ))]
    platform::shutdown();
}

/// Treat the next publish as a successful host apply without touching the OS.
pub fn install_applied() {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Applied));
}

/// Treat the next publish as a host apply that did not happen.
pub fn install_unavailable(reason: &'static str) {
    OVERRIDE.with(|slot| *slot.borrow_mut() = Some(Override::Unavailable(reason)));
}

/// Snapshots recorded by [`install_applied`] (and native applies in device tests).
pub fn recorded() -> Vec<HostSnapshot> {
    RECORDED.with(|slot| slot.borrow().clone())
}

fn record(snapshot: &HostSnapshot) {
    RECORDED.with(|slot| slot.borrow_mut().push(snapshot.clone()));
}

/// Queue a media-center / media-key action for the JavaScript thread.
pub fn queue_action(action: HostAction) {
    if let Ok(mut incoming) = INCOMING.lock() {
        incoming.push_back(action);
    }
}

/// Deliver queued host actions to page handlers. Returns how many ran.
pub fn flush_host_actions() -> usize {
    let queued = INCOMING
        .lock()
        .map(|mut incoming| incoming.drain(..).collect::<Vec<_>>())
        .unwrap_or_default();
    let count = queued.len();
    for action in queued {
        crate::media_session_web::dispatch_host_action(&action);
    }
    count
}

/// Publish metadata and playback state to the host media center.
pub fn publish(snapshot: &HostSnapshot) -> Result<ApplyKind, &'static str> {
    if let Some(kind) = OVERRIDE.with(|slot| *slot.borrow()) {
        return match kind {
            Override::Applied => {
                record(snapshot);
                Ok(ApplyKind::Host)
            }
            Override::Unavailable(message) => Err(message),
        };
    }
    if !native_adapter_enabled() || !native_calls_allowed() {
        return Ok(ApplyKind::Compatibility);
    }
    platform::publish(snapshot)?;
    record(snapshot);
    Ok(ApplyKind::Host)
}

#[cfg(not(all(
    feature = "host-media-session",
    any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )
)))]
mod platform {
    use super::HostSnapshot;

    pub(super) fn publish(_snapshot: &HostSnapshot) -> Result<(), &'static str> {
        Err("Media Session has no host media-center adapter in this build")
    }

    pub(super) fn shutdown() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-media-session",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "MPRIS");
        #[cfg(all(feature = "host-media-session", target_os = "macos"))]
        assert_eq!(backend_name(), "MPNowPlayingInfoCenter");
        #[cfg(all(feature = "host-media-session", target_os = "windows"))]
        assert_eq!(backend_name(), "SystemMediaTransportControls");
        #[cfg(not(all(
            feature = "host-media-session",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn unit_tests_do_not_touch_the_host_media_center() {
        reset();
        let snapshot = HostSnapshot {
            title: "Aligned".into(),
            playback_state: "playing".into(),
            ..HostSnapshot::default()
        };
        assert_eq!(publish(&snapshot), Ok(ApplyKind::Compatibility));
        assert!(recorded().is_empty());
        reset();
    }

    #[test]
    fn host_injection_records_an_applied_snapshot() {
        reset();
        install_applied();
        let snapshot = HostSnapshot {
            title: "Aligned".into(),
            artist: "W3COS".into(),
            playback_state: "playing".into(),
            actions: vec!["play".into()],
            ..HostSnapshot::default()
        };
        assert_eq!(publish(&snapshot), Ok(ApplyKind::Host));
        assert_eq!(recorded(), vec![snapshot]);
        reset();
    }

    #[test]
    fn host_injection_does_not_report_success_when_unavailable() {
        reset();
        install_unavailable("no host media center");
        let snapshot = HostSnapshot {
            title: "Aligned".into(),
            ..HostSnapshot::default()
        };
        assert_eq!(publish(&snapshot), Err("no host media center"));
        assert!(recorded().is_empty());
        reset();
    }

    #[test]
    fn native_adapter_follows_the_host_media_session_feature() {
        assert_eq!(
            native_adapter_enabled(),
            cfg!(all(
                feature = "host-media-session",
                any(
                    target_os = "macos",
                    target_os = "linux",
                    target_os = "windows"
                ),
                not(target_env = "ohos")
            ))
        );
    }

    #[test]
    fn playback_status_and_capability_flags_follow_the_snapshot() {
        let snapshot = HostSnapshot {
            playback_state: "playing".into(),
            duration: Some(120.0),
            position: Some(12.5),
            playback_rate: Some(1.5),
            actions: vec!["play".into(), "nexttrack".into(), "seekto".into()],
            ..HostSnapshot::default()
        };
        assert_eq!(snapshot.playback_status(), "Playing");
        assert!(snapshot.can_play());
        assert!(!snapshot.can_pause());
        assert!(snapshot.can_go_next());
        assert!(snapshot.can_seek());
        assert!(snapshot.can_control());
        assert_eq!(snapshot.length_micros(), Some(120_000_000));
        assert_eq!(snapshot.position_micros(), 12_500_000);
        assert_eq!(snapshot.rate(), 1.5);
    }
}
