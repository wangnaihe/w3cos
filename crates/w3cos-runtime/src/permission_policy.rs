//! Desktop OS permission-policy sampler for `navigator.permissions`.
//!
//! Live readings come from truthful host sources only. Nothing here invents a
//! grant: a missing adapter or an unreadable policy is [`OpenResult::Missing`]
//! and JavaScript keeps the conservative snapshot plus a warning.
//!
//! - Linux: GeoClue `geoclue.conf` (`[w3cos] allowed=`) and, when the session
//!   bus is present, the XDG Desktop Portal PermissionStore for camera,
//!   microphone, location, and notifications.
//! - macOS: `AVCaptureDevice` authorization for camera/microphone and
//!   `CLLocationManager` authorization for geolocation.
//! - Windows: `AppCapability.CheckAccess` for webcam/microphone/location and
//!   toast `NotificationSetting` for notifications.
//!
//! Unit tests do not open the real OS unless
//! `W3COS_PERMISSIONS_DEVICE_TESTS=1`. [`set_policy_root`] points the sampler
//! at a fixture directory (`camera`, `microphone`, `geolocation`,
//! `notifications`, and optional `geoclue.conf`) instead. Each JavaScript
//! thread owns its sampler.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use std::cell::RefCell;

const DEFAULT_INTERVAL_MS: u64 = 1_000;
const MIN_INTERVAL_MS: u64 = 1_000;
const FIXTURE_MIN_INTERVAL_MS: u64 = 10;
const QUEUE_CAP: usize = 16;
const GEOCLUE_DESKTOP_ID: &str = "w3cos";

/// Permission names this adapter can read from a host policy source.
pub(crate) const OS_NAMES: &[&str] = &["camera", "microphone", "geolocation", "notifications"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PolicyState {
    Granted,
    Denied,
    Prompt,
}

impl PolicyState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::Denied => "denied",
            Self::Prompt => "prompt",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "granted" => Self::Granted,
            "denied" => Self::Denied,
            "prompt" => Self::Prompt,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenResult {
    /// Tests keep the host-injection lifecycle.
    HostOnly,
    Live,
    Missing(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Sample {
    pub states: BTreeMap<String, PolicyState>,
}

struct Shared {
    stop: AtomicBool,
    running: AtomicBool,
    interested: AtomicBool,
    interval: Mutex<Duration>,
    samples: Mutex<Vec<Sample>>,
    root: Mutex<Option<PathBuf>>,
    wake: Condvar,
    wake_mutex: Mutex<()>,
}

struct Local {
    shared: Arc<Shared>,
    join: Option<JoinHandle<()>>,
}

thread_local! {
    static ROOT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static LOCAL: RefCell<Option<Local>> = const { RefCell::new(None) };
}

impl Drop for Local {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.interested.store(false, Ordering::SeqCst);
        self.shared.wake.notify_all();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            stop: AtomicBool::new(false),
            running: AtomicBool::new(false),
            interested: AtomicBool::new(false),
            interval: Mutex::new(Duration::from_millis(DEFAULT_INTERVAL_MS)),
            samples: Mutex::new(Vec::new()),
            root: Mutex::new(None),
            wake: Condvar::new(),
            wake_mutex: Mutex::new(()),
        })
    }
}

/// Point this thread's sampler at `path` instead of the live OS.
///
/// The directory may contain files named `camera`, `microphone`,
/// `geolocation`, and `notifications` whose contents are `granted`, `denied`,
/// or `prompt`, plus an optional `geoclue.conf`. `None` restores the platform
/// default.
pub fn set_policy_root(path: Option<PathBuf>) {
    ROOT.with(|root| *root.borrow_mut() = path);
}

/// Stop this thread's sampler and drop queued samples.
pub fn reset() {
    set_policy_root(None);
    let local = LOCAL.with(|slot| slot.borrow_mut().take());
    drop(local);
}

pub(crate) fn ensure_sampling() -> OpenResult {
    match mode() {
        Mode::HostOnly => return OpenResult::HostOnly,
        Mode::Unavailable => {
            return OpenResult::Missing("this platform has no live Permissions policy adapter");
        }
        Mode::Adapter => {}
    }
    let root = current_root();
    let Some(first) = read_sample(root.as_deref()) else {
        return OpenResult::Missing("Permissions policy is not exposed by the host");
    };
    with_local(|local| {
        if let Ok(mut slot) = local.shared.root.lock() {
            *slot = root.clone();
        }
        if let Ok(mut slot) = local.shared.interval.lock() {
            *slot = interval();
        }
        local.shared.interested.store(true, Ordering::SeqCst);
        push_sample(&local.shared, first);
        ensure_thread(local);
        local.shared.wake.notify_all();
    });
    OpenResult::Live
}

pub(crate) fn take_samples() -> Vec<Sample> {
    LOCAL.with(|slot| {
        let slot = slot.borrow();
        let Some(local) = slot.as_ref() else {
            return Vec::new();
        };
        local
            .shared
            .samples
            .lock()
            .map(|mut samples| std::mem::take(&mut *samples))
            .unwrap_or_default()
    })
}

pub(crate) fn next_deadline() -> Option<std::time::Instant> {
    LOCAL.with(|slot| {
        let slot = slot.borrow();
        let local = slot.as_ref()?;
        if !local.shared.interested.load(Ordering::SeqCst)
            || !local.shared.running.load(Ordering::SeqCst)
        {
            return None;
        }
        Some(std::time::Instant::now() + interval())
    })
}

pub(crate) fn backend_name() -> &'static str {
    #[cfg(not(feature = "host-permissions"))]
    {
        "unavailable"
    }
    #[cfg(all(
        feature = "host-permissions",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "geoclue+portal"
    }
    #[cfg(all(feature = "host-permissions", target_os = "macos"))]
    {
        "TCC"
    }
    #[cfg(all(feature = "host-permissions", target_os = "windows"))]
    {
        "AppCapability"
    }
    #[cfg(all(
        feature = "host-permissions",
        not(all(
            any(target_os = "linux", target_os = "macos", target_os = "windows"),
            not(target_env = "ohos")
        ))
    ))]
    {
        "unavailable"
    }
}

pub(crate) fn parse_policy_state(name: &str) -> Option<PolicyState> {
    PolicyState::parse(name)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    HostOnly,
    Adapter,
    Unavailable,
}

fn mode() -> Mode {
    if root_override().is_some() {
        Mode::Adapter
    } else if !live_hardware_enabled() {
        Mode::HostOnly
    } else if desktop_adapter() {
        Mode::Adapter
    } else {
        Mode::Unavailable
    }
}

fn live_hardware_enabled() -> bool {
    !cfg!(test) || std::env::var_os("W3COS_PERMISSIONS_DEVICE_TESTS").is_some()
}

fn desktop_adapter() -> bool {
    cfg!(all(
        feature = "host-permissions",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "windows"
        ),
        not(target_env = "ohos")
    ))
}

fn root_override() -> Option<PathBuf> {
    ROOT.with(|root| root.borrow().clone())
}

fn current_root() -> Option<PathBuf> {
    root_override()
}

fn interval() -> Duration {
    if root_override().is_some() {
        Duration::from_millis(FIXTURE_MIN_INTERVAL_MS)
    } else {
        Duration::from_millis(DEFAULT_INTERVAL_MS.max(MIN_INTERVAL_MS))
    }
}

fn with_local(f: impl FnOnce(&mut Local)) {
    LOCAL.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(Local {
                shared: Shared::new(),
                join: None,
            });
        }
        if let Some(local) = slot.as_mut() {
            f(local);
        }
    });
}

fn push_sample(shared: &Shared, sample: Sample) {
    if let Ok(mut queued) = shared.samples.lock() {
        if !shared.interested.load(Ordering::SeqCst) {
            return;
        }
        if queued.last() == Some(&sample) {
            return;
        }
        queued.push(sample);
        if queued.len() > QUEUE_CAP {
            let extra = queued.len() - QUEUE_CAP;
            queued.drain(0..extra);
        }
        crate::uitest::poke_event_loop();
    }
}

fn ensure_thread(local: &mut Local) {
    if local.shared.running.load(Ordering::SeqCst) {
        return;
    }
    if let Some(previous) = local.join.take() {
        local.shared.stop.store(true, Ordering::SeqCst);
        local.shared.wake.notify_all();
        let _ = previous.join();
    }
    local.shared.stop.store(false, Ordering::SeqCst);
    local.shared.running.store(true, Ordering::SeqCst);
    let shared = Arc::clone(&local.shared);
    match std::thread::Builder::new()
        .name("w3cos-permissions".into())
        .spawn(move || sampler_loop(shared))
    {
        Ok(handle) => local.join = Some(handle),
        Err(err) => {
            local.shared.running.store(false, Ordering::SeqCst);
            eprintln!("[w3cos] warning: Permissions policy sampler failed to start: {err}");
        }
    }
}

fn sampler_loop(shared: Arc<Shared>) {
    let mut last: Option<Sample> = None;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        if !shared.interested.load(Ordering::SeqCst) {
            let guard = shared.wake_mutex.lock().expect("permissions wake");
            if shared.stop.load(Ordering::SeqCst) {
                break;
            }
            if !shared.interested.load(Ordering::SeqCst) {
                let _ = shared.wake.wait_timeout(guard, Duration::from_millis(250));
                continue;
            }
        }
        let root = shared.root.lock().ok().and_then(|slot| slot.clone());
        if let Some(sample) = read_sample(root.as_deref())
            && last.as_ref() != Some(&sample)
        {
            last = Some(sample.clone());
            push_sample(&shared, sample);
        }
        let interval = shared
            .interval
            .lock()
            .ok()
            .map(|slot| *slot)
            .unwrap_or(Duration::from_millis(DEFAULT_INTERVAL_MS));
        let guard = shared.wake_mutex.lock().expect("permissions wake");
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let _ = shared.wake.wait_timeout(guard, interval);
    }
    shared.running.store(false, Ordering::SeqCst);
}

fn read_sample(root: Option<&Path>) -> Option<Sample> {
    let mut states = BTreeMap::new();
    for name in OS_NAMES {
        if let Some(state) = read_name(name, root) {
            states.insert((*name).to_string(), state);
        }
    }
    if states.is_empty() {
        None
    } else {
        Some(Sample { states })
    }
}

fn read_name(name: &str, root: Option<&Path>) -> Option<PolicyState> {
    if let Some(root) = root {
        return fixture_state(root, name);
    }
    platform_state(name)
}

fn fixture_state(root: &Path, name: &str) -> Option<PolicyState> {
    if name == "geolocation" {
        let conf = root.join("geoclue.conf");
        if conf.is_file()
            && let Ok(text) = fs::read_to_string(&conf)
            && let Some(state) = parse_geoclue_agent(&text, GEOCLUE_DESKTOP_ID)
        {
            return Some(state);
        }
        let nested = root.join("etc").join("geoclue").join("geoclue.conf");
        if nested.is_file()
            && let Ok(text) = fs::read_to_string(&nested)
            && let Some(state) = parse_geoclue_agent(&text, GEOCLUE_DESKTOP_ID)
        {
            return Some(state);
        }
    }
    let text = fs::read_to_string(root.join(name)).ok()?;
    PolicyState::parse(text.trim())
}

fn platform_state(name: &str) -> Option<PolicyState> {
    #[cfg(all(
        feature = "host-permissions",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        linux::read(name)
    }
    #[cfg(all(feature = "host-permissions", target_os = "macos"))]
    {
        macos::read(name)
    }
    #[cfg(all(feature = "host-permissions", target_os = "windows"))]
    {
        windows::read(name)
    }
    #[cfg(not(all(
        feature = "host-permissions",
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        let _ = name;
        None
    }
}

/// Parse a GeoClue agent stanza. Only an explicit `allowed=` for `desktop_id`
/// counts; a missing section is not a grant.
pub(crate) fn parse_geoclue_agent(text: &str, desktop_id: &str) -> Option<PolicyState> {
    let mut in_section = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            in_section = section == desktop_id;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "allowed" {
            continue;
        }
        return match value.trim() {
            "true" | "1" | "yes" => Some(PolicyState::Granted),
            "false" | "0" | "no" => Some(PolicyState::Denied),
            _ => None,
        };
    }
    None
}

#[cfg(any(
    test,
    all(
        feature = "host-permissions",
        target_os = "linux",
        not(target_env = "ohos")
    )
))]
fn map_permission_token(token: &str) -> Option<PolicyState> {
    match token.trim() {
        "yes" | "allow" | "allowed" | "granted" | "true" => Some(PolicyState::Granted),
        "no" | "deny" | "denied" | "block" | "false" => Some(PolicyState::Denied),
        "ask" | "prompt" => Some(PolicyState::Prompt),
        _ => None,
    }
}

#[cfg(all(
    feature = "host-permissions",
    target_os = "linux",
    not(target_env = "ohos")
))]
mod linux {
    use super::{GEOCLUE_DESKTOP_ID, PolicyState, map_permission_token, parse_geoclue_agent};
    use std::collections::HashMap;
    use std::sync::Mutex;

    const STORE_DEST: &str = "org.freedesktop.impl.portal.PermissionStore";
    const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
    const STORE_IFACE: &str = "org.freedesktop.impl.portal.PermissionStore";

    struct Portal {
        conn: zbus::blocking::Connection,
    }

    fn portal() -> std::sync::MutexGuard<'static, Option<Portal>> {
        static PORTAL: std::sync::OnceLock<Mutex<Option<Portal>>> = std::sync::OnceLock::new();
        let slot = PORTAL.get_or_init(|| Mutex::new(None));
        let mut guard = slot.lock().unwrap_or_else(|poison| poison.into_inner());
        if guard.is_none()
            && let Ok(conn) = zbus::blocking::Connection::session()
        {
            *guard = Some(Portal { conn });
        }
        guard
    }

    pub(super) fn read(name: &str) -> Option<PolicyState> {
        match name {
            "camera" => portal_lookup("devices", "camera"),
            "microphone" => portal_lookup("devices", "microphone"),
            "notifications" => portal_lookup("notifications", "notification")
                .or_else(|| portal_lookup("notifications", "")),
            "geolocation" => portal_lookup("location", "location").or_else(geoclue_conf),
            _ => None,
        }
    }

    fn geoclue_conf() -> Option<PolicyState> {
        let text = std::fs::read_to_string("/etc/geoclue/geoclue.conf").ok()?;
        parse_geoclue_agent(&text, GEOCLUE_DESKTOP_ID)
    }

    fn portal_lookup(table: &str, id: &str) -> Option<PolicyState> {
        let guard = portal();
        let portal = guard.as_ref()?;
        let proxy =
            zbus::blocking::Proxy::new(&portal.conn, STORE_DEST, STORE_PATH, STORE_IFACE).ok()?;
        let (permissions, _data): (HashMap<String, Vec<String>>, zbus::zvariant::OwnedValue) =
            proxy.call("Lookup", &(table, id)).ok()?;
        let tokens = permissions.get(GEOCLUE_DESKTOP_ID)?;
        tokens.iter().find_map(|token| map_permission_token(token))
    }
}

#[cfg(all(feature = "host-permissions", target_os = "macos"))]
mod macos {
    use super::PolicyState;
    use objc2::runtime::AnyClass;
    use objc2_foundation::NSString;

    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}

    pub(super) fn read(name: &str) -> Option<PolicyState> {
        match name {
            "camera" => av_status("video"),
            "microphone" => av_status("audio"),
            "geolocation" => cl_status(),
            _ => None,
        }
    }

    fn av_status(media: &str) -> Option<PolicyState> {
        let class = AnyClass::get("AVCaptureDevice")?;
        let media = NSString::from_str(media);
        let status: isize =
            unsafe { objc2::msg_send![class, authorizationStatusForMediaType: &*media] };
        map_av(status)
    }

    fn cl_status() -> Option<PolicyState> {
        let class = AnyClass::get("CLLocationManager")?;
        let status: isize = unsafe { objc2::msg_send![class, authorizationStatus] };
        map_cl(status)
    }

    fn map_av(status: isize) -> Option<PolicyState> {
        match status {
            0 => Some(PolicyState::Prompt),
            1 | 2 => Some(PolicyState::Denied),
            3 => Some(PolicyState::Granted),
            _ => None,
        }
    }

    fn map_cl(status: isize) -> Option<PolicyState> {
        match status {
            0 => Some(PolicyState::Prompt),
            1 | 2 => Some(PolicyState::Denied),
            3 | 4 => Some(PolicyState::Granted),
            _ => None,
        }
    }
}

#[cfg(all(feature = "host-permissions", target_os = "windows"))]
mod windows {
    use super::PolicyState;
    use windows::Security::Authorization::AppCapabilityAccess::{
        AppCapability, AppCapabilityAccessStatus,
    };
    use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
    use windows::core::HSTRING;

    pub(super) fn read(name: &str) -> Option<PolicyState> {
        match name {
            "camera" => app_capability("webcam"),
            "microphone" => app_capability("microphone"),
            "geolocation" => app_capability("location"),
            "notifications" => toast_setting(),
            _ => None,
        }
    }

    fn app_capability(name: &str) -> Option<PolicyState> {
        let capability = AppCapability::Create(&HSTRING::from(name)).ok()?;
        match capability.CheckAccess().ok()? {
            AppCapabilityAccessStatus::Allowed => Some(PolicyState::Granted),
            AppCapabilityAccessStatus::DeniedByUser | AppCapabilityAccessStatus::DeniedBySystem => {
                Some(PolicyState::Denied)
            }
            AppCapabilityAccessStatus::UserPromptRequired => Some(PolicyState::Prompt),
            _ => None,
        }
    }

    fn toast_setting() -> Option<PolicyState> {
        let notifier = ToastNotificationManager::CreateToastNotifier().ok()?;
        match notifier.Setting().ok()? {
            NotificationSetting::Enabled => Some(PolicyState::Granted),
            NotificationSetting::DisabledForApplication
            | NotificationSetting::DisabledForUser
            | NotificationSetting::DisabledByGroupPolicy
            | NotificationSetting::DisabledByManifest => Some(PolicyState::Denied),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    fn isolate() {
        reset();
        crate::jsdom::reset_bridge();
    }

    fn write_policy(root: &Path, name: &str, state: &str) {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join(name), state).unwrap();
        set_policy_root(Some(root.to_path_buf()));
    }

    fn pump_until(mut ready: impl FnMut() -> bool) -> bool {
        for _ in 0..40 {
            if ready() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    #[test]
    fn geoclue_conf_requires_an_explicit_allowed_stanza() {
        assert_eq!(
            parse_geoclue_agent("[w3cos]\nallowed=true\nsystem=false\n", GEOCLUE_DESKTOP_ID),
            Some(PolicyState::Granted)
        );
        assert_eq!(
            parse_geoclue_agent("[w3cos]\nallowed=false\n", GEOCLUE_DESKTOP_ID),
            Some(PolicyState::Denied)
        );
        assert_eq!(
            parse_geoclue_agent("[wifi]\nallowed=true\n", GEOCLUE_DESKTOP_ID),
            None
        );
        assert_eq!(parse_geoclue_agent("", GEOCLUE_DESKTOP_ID), None);
        assert!(map_permission_token("maybe").is_none());
        assert_eq!(map_permission_token("yes"), Some(PolicyState::Granted));
        isolate();
    }

    #[test]
    fn missing_policy_root_is_not_a_live_source() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        set_policy_root(Some(dir.path().to_path_buf()));
        assert_eq!(
            ensure_sampling(),
            OpenResult::Missing("Permissions policy is not exposed by the host")
        );
        isolate();
    }

    #[test]
    fn fixture_denied_camera_reaches_the_queue() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        write_policy(dir.path(), "camera", "denied");
        assert_eq!(ensure_sampling(), OpenResult::Live);
        let mut seen = Vec::new();
        assert!(pump_until(|| {
            seen.extend(take_samples());
            seen.iter()
                .any(|sample| sample.states.get("camera") == Some(&PolicyState::Denied))
        }));
        assert!(seen.iter().all(|sample| sample.states.get("camera")
            != Some(&PolicyState::Granted)
            || sample.states.get("camera") == Some(&PolicyState::Denied)));
        isolate();
    }

    #[test]
    fn fixture_policy_change_emits_a_new_sample() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        write_policy(dir.path(), "microphone", "prompt");
        assert_eq!(ensure_sampling(), OpenResult::Live);
        let mut seen = Vec::new();
        assert!(pump_until(|| {
            seen.extend(take_samples());
            seen.iter()
                .any(|sample| sample.states.get("microphone") == Some(&PolicyState::Prompt))
        }));
        fs::write(dir.path().join("microphone"), "denied").unwrap();
        assert!(pump_until(|| {
            seen.extend(take_samples());
            seen.iter()
                .any(|sample| sample.states.get("microphone") == Some(&PolicyState::Denied))
        }));
        isolate();
    }

    #[test]
    fn host_only_mode_does_not_open_the_platform_policy() {
        isolate();
        if std::env::var_os("W3COS_PERMISSIONS_DEVICE_TESTS").is_some() {
            eprintln!("skipping host-only assertion because W3COS_PERMISSIONS_DEVICE_TESTS is set");
            isolate();
            return;
        }
        assert_eq!(ensure_sampling(), OpenResult::HostOnly);
        assert!(take_samples().is_empty());
        isolate();
    }

    #[test]
    fn opted_in_hardware_returns_a_policy_or_skips() {
        if std::env::var_os("W3COS_PERMISSIONS_DEVICE_TESTS").is_none() {
            eprintln!("skipping permissions device test: set W3COS_PERMISSIONS_DEVICE_TESTS=1");
            return;
        }
        isolate();
        match ensure_sampling() {
            OpenResult::Missing(message) => {
                eprintln!(
                    "W3COS_PERMISSIONS_DEVICE_TESTS=1 but this host has no Permissions policy source: {message}"
                );
            }
            OpenResult::HostOnly => panic!("device test should not stay on host injection"),
            OpenResult::Live => {
                let mut seen = Vec::new();
                assert!(
                    pump_until(|| {
                        seen.extend(take_samples());
                        !seen.is_empty()
                    }),
                    "live sampler produced no Permissions policy sample"
                );
                assert!(
                    seen.iter()
                        .all(|sample| sample.states.values().all(|state| matches!(
                            state,
                            PolicyState::Granted | PolicyState::Denied | PolicyState::Prompt
                        ))),
                    "live sampler invented a non-standard permission state"
                );
            }
        }
        isolate();
    }
}
