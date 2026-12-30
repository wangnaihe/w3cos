//! Desktop Network Information sampler for `navigator.connection`.
//!
//! Live readings come from truthful OS sources only:
//! - Linux: default route (`/proc/net/route`, `/proc/net/ipv6_route`) plus
//!   `/sys/class/net/<iface>` type, wireless/wwan clues, and `speed`.
//! - macOS: routing table (`sysctl NET_RT_DUMP`) and `getifaddrs` interface
//!   type (`IFT_ETHER` / `IFT_IEEE80211` / …).
//! - Windows: `GetBestInterface` + `GetIfEntry` (`iphlpapi`).
//!
//! Fields the platform does not expose are left unset. Nothing in this module
//! invents a connection type, throughput, or RTT: a missing source is
//! [`OpenResult::Missing`] and JavaScript keeps the static snapshot plus
//! host injection.
//!
//! Unit tests do not open the host network tables unless
//! `W3COS_NETWORK_INFORMATION_DEVICE_TESTS=1`. [`set_sys_root`] points the
//! sampler at a fake sysroot (`sys/class/net`, `proc/net/route`) instead.
//! Each JavaScript thread owns its sampler.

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectionType {
    Bluetooth,
    Cellular,
    Ethernet,
    None,
    Other,
    Unknown,
    Wifi,
    Wimax,
}

impl ConnectionType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Bluetooth => "bluetooth",
            Self::Cellular => "cellular",
            Self::Ethernet => "ethernet",
            Self::None => "none",
            Self::Other => "other",
            Self::Unknown => "unknown",
            Self::Wifi => "wifi",
            Self::Wimax => "wimax",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "bluetooth" => Self::Bluetooth,
            "cellular" => Self::Cellular,
            "ethernet" => Self::Ethernet,
            "none" => Self::None,
            "other" => Self::Other,
            "unknown" => Self::Unknown,
            "wifi" => Self::Wifi,
            "wimax" => Self::Wimax,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EffectiveType {
    Slow2G,
    TwoG,
    ThreeG,
    FourG,
}

impl EffectiveType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Slow2G => "slow-2g",
            Self::TwoG => "2g",
            Self::ThreeG => "3g",
            Self::FourG => "4g",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "slow-2g" => Self::Slow2G,
            "2g" => Self::TwoG,
            "3g" => Self::ThreeG,
            "4g" => Self::FourG,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sample {
    pub connection_type: ConnectionType,
    pub effective_type: Option<EffectiveType>,
    pub downlink: Option<f64>,
    pub downlink_max: Option<f64>,
    pub rtt: Option<f64>,
    pub save_data: Option<bool>,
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

/// Point this thread's sampler at `path` instead of `/`.
///
/// The directory should contain `sys/class/net` and optionally `proc/net/route`
/// / `proc/net/ipv6_route`. `None` restores the platform default.
pub fn set_sys_root(path: Option<PathBuf>) {
    ROOT.with(|root| *root.borrow_mut() = path);
}

/// Stop this thread's sampler and drop queued samples.
pub fn reset() {
    set_sys_root(None);
    let local = LOCAL.with(|slot| slot.borrow_mut().take());
    drop(local);
}

pub(crate) fn ensure_sampling() -> OpenResult {
    match mode() {
        Mode::HostOnly => return OpenResult::HostOnly,
        Mode::Unavailable => {
            return OpenResult::Missing("this platform has no live Network Information adapter");
        }
        Mode::Adapter => {}
    }
    let root = current_root();
    let Some(first) = read_sample(root.as_deref()) else {
        return OpenResult::Missing("Network Information is not exposed by the host");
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
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        "sysfs"
    }
    #[cfg(target_os = "macos")]
    {
        "getifaddrs"
    }
    #[cfg(target_os = "windows")]
    {
        "GetIfEntry"
    }
    #[cfg(not(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "unavailable"
    }
}

pub(crate) fn parse_connection_type(name: &str) -> Option<ConnectionType> {
    ConnectionType::parse(name)
}

pub(crate) fn parse_effective_type(name: &str) -> Option<EffectiveType> {
    EffectiveType::parse(name)
}

pub(crate) fn quantize_downlink(mbps: f64) -> f64 {
    if !mbps.is_finite() || mbps < 0.0 {
        return 0.0;
    }
    let kbps = (mbps * 1_000.0 / 25.0).round() * 25.0;
    kbps / 1_000.0
}

pub(crate) fn quantize_rtt(ms: f64) -> f64 {
    if !ms.is_finite() || ms < 0.0 {
        return 0.0;
    }
    (ms / 25.0).round() * 25.0
}

/// Map measured RTT (ms) and downlink (Mbps) to an ECT bucket. Callers must
/// only pass values the platform actually observed.
pub(crate) fn effective_type_from_estimates(rtt_ms: f64, downlink_mbps: f64) -> EffectiveType {
    let from_rtt = if rtt_ms >= 2_000.0 {
        EffectiveType::Slow2G
    } else if rtt_ms >= 1_400.0 {
        EffectiveType::TwoG
    } else if rtt_ms >= 270.0 {
        EffectiveType::ThreeG
    } else {
        EffectiveType::FourG
    };
    let from_downlink = if downlink_mbps <= 0.05 {
        EffectiveType::Slow2G
    } else if downlink_mbps <= 0.07 {
        EffectiveType::TwoG
    } else if downlink_mbps <= 0.7 {
        EffectiveType::ThreeG
    } else {
        EffectiveType::FourG
    };
    from_rtt.min(from_downlink)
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
    !cfg!(test) || std::env::var_os("W3COS_NETWORK_INFORMATION_DEVICE_TESTS").is_some()
}

fn desktop_adapter() -> bool {
    cfg!(all(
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
    let min = if root_override().is_some() {
        FIXTURE_MIN_INTERVAL_MS
    } else {
        MIN_INTERVAL_MS
    };
    Duration::from_millis(DEFAULT_INTERVAL_MS.max(min))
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
        .name("w3cos-netinfo".into())
        .spawn(move || sampler_loop(shared))
    {
        Ok(handle) => local.join = Some(handle),
        Err(err) => {
            local.shared.running.store(false, Ordering::SeqCst);
            eprintln!("[w3cos] warning: Network Information sampler failed to start: {err}");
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
            let guard = shared.wake_mutex.lock().expect("netinfo wake");
            if shared.stop.load(Ordering::SeqCst) {
                break;
            }
            if !shared.interested.load(Ordering::SeqCst) {
                let _ = shared.wake.wait_timeout(guard, Duration::from_millis(250));
                continue;
            }
        }
        let root = shared.root.lock().ok().and_then(|slot| slot.clone());
        if let Some(sample) = read_sample(root.as_deref()) {
            if last.as_ref() != Some(&sample) {
                last = Some(sample);
                push_sample(&shared, sample);
            }
        }
        let interval = shared
            .interval
            .lock()
            .ok()
            .map(|slot| *slot)
            .unwrap_or(Duration::from_millis(DEFAULT_INTERVAL_MS));
        let guard = shared.wake_mutex.lock().expect("netinfo wake");
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let _ = shared.wake.wait_timeout(guard, interval);
    }
    shared.running.store(false, Ordering::SeqCst);
}

fn read_sample(root: Option<&Path>) -> Option<Sample> {
    if let Some(root) = root {
        return linux_sample(root);
    }
    platform_sample()
}

fn platform_sample() -> Option<Sample> {
    if root_override().is_some() {
        return None;
    }
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        return linux_sample(Path::new("/"));
    }
    #[cfg(target_os = "macos")]
    {
        return darwin_net::read();
    }
    #[cfg(target_os = "windows")]
    {
        return win_net::read();
    }
    #[cfg(not(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        None
    }
}

fn linux_sample(root: &Path) -> Option<Sample> {
    let class_net = root.join("sys").join("class").join("net");
    if !class_net.is_dir() {
        return None;
    }
    let ipv4_route = read_to_string(root.join("proc").join("net").join("route"));
    let ipv6_route = read_to_string(root.join("proc").join("net").join("ipv6_route"));
    let iface = ipv4_route
        .as_deref()
        .and_then(parse_proc_net_route)
        .or_else(|| ipv6_route.as_deref().and_then(parse_proc_net_ipv6_route));
    let Some(iface) = iface else {
        return Some(Sample {
            connection_type: ConnectionType::None,
            effective_type: None,
            downlink: None,
            downlink_max: None,
            rtt: None,
            save_data: None,
        });
    };
    let dir = class_net.join(&iface);
    if !dir.is_dir() {
        return Some(Sample {
            connection_type: ConnectionType::Unknown,
            effective_type: None,
            downlink: None,
            downlink_max: None,
            rtt: None,
            save_data: None,
        });
    }
    Some(Sample {
        connection_type: classify_linux_iface(&dir),
        effective_type: None,
        downlink: None,
        downlink_max: read_speed_mbps(&dir),
        rtt: None,
        save_data: None,
    })
}

fn classify_linux_iface(dir: &Path) -> ConnectionType {
    let operstate = read_trim(dir.join("operstate"));
    if matches!(
        operstate.as_deref(),
        Some("down") | Some("lowerlayerdown") | Some("notpresent")
    ) {
        return ConnectionType::None;
    }
    if dir.join("wireless").is_dir() || dir.join("phy80211").exists() {
        return ConnectionType::Wifi;
    }
    if subsystem_name(dir).as_deref() == Some("bluetooth") {
        return ConnectionType::Bluetooth;
    }
    if is_wwan(dir) {
        return ConnectionType::Cellular;
    }
    match read_trim(dir.join("type"))
        .as_deref()
        .and_then(|value| value.parse::<u32>().ok())
    {
        Some(ARPHRD_ETHER) => ConnectionType::Ethernet,
        Some(ARPHRD_IEEE80211 | 802 | 803) => ConnectionType::Wifi,
        Some(ARPHRD_LOOPBACK) => ConnectionType::None,
        Some(_) => ConnectionType::Other,
        None => ConnectionType::Unknown,
    }
}

fn is_wwan(dir: &Path) -> bool {
    if let Some(uevent) = read_to_string(dir.join("uevent")) {
        if uevent.lines().any(|line| line == "DEVTYPE=wwan") {
            return true;
        }
    }
    if let Some(uevent) = read_to_string(dir.join("device").join("uevent")) {
        if uevent.lines().any(|line| {
            line == "DEVTYPE=wwan"
                || line == "DRIVER=qmi_wwan"
                || line == "DRIVER=cdc_mbim"
                || line == "DRIVER=iosm"
        }) {
            return true;
        }
    }
    matches!(
        driver_name(dir).as_deref(),
        Some("qmi_wwan" | "cdc_mbim" | "iosm")
    )
}

fn subsystem_name(dir: &Path) -> Option<String> {
    fs::read_link(dir.join("device").join("subsystem"))
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
}

fn driver_name(dir: &Path) -> Option<String> {
    fs::read_link(dir.join("device").join("driver"))
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
}

fn read_speed_mbps(dir: &Path) -> Option<f64> {
    let text = read_trim(dir.join("speed"))?;
    let value = text.parse::<i64>().ok()?;
    if value > 0 { Some(value as f64) } else { None }
}

fn read_to_string(path: PathBuf) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn read_trim(path: PathBuf) -> Option<String> {
    read_to_string(path).map(|text| text.trim().to_string())
}

fn parse_proc_net_route(text: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;
    for (index, line) in text.lines().enumerate() {
        if index == 0 {
            continue;
        }
        let mut fields = line.split_whitespace();
        let iface = fields.next()?;
        let dest = fields.next()?;
        let _gateway = fields.next()?;
        let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
        let _refcnt = fields.next()?;
        let _use = fields.next()?;
        let metric = fields.next()?.parse::<u32>().ok()?;
        let mask = fields.next().unwrap_or("00000000");
        if dest != "00000000" || mask != "00000000" {
            continue;
        }
        if flags & 0x1 == 0 || iface == "lo" {
            continue;
        }
        match &best {
            Some((best_metric, _)) if metric >= *best_metric => {}
            _ => best = Some((metric, iface.to_string())),
        }
    }
    best.map(|(_, iface)| iface)
}

fn parse_proc_net_ipv6_route(text: &str) -> Option<String> {
    let mut best: Option<(u32, String)> = None;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let dest = fields.next()?;
        let prefix = fields.next()?;
        let _src = fields.next()?;
        let _src_prefix = fields.next()?;
        let _gateway = fields.next()?;
        let metric = u32::from_str_radix(fields.next()?, 16).ok()?;
        let _refcnt = fields.next()?;
        let _use = fields.next()?;
        let _flags = fields.next()?;
        let iface = fields.next()?;
        if dest != "00000000000000000000000000000000" || prefix != "00" {
            continue;
        }
        if iface == "lo" {
            continue;
        }
        match &best {
            Some((best_metric, _)) if metric >= *best_metric => {}
            _ => best = Some((metric, iface.to_string())),
        }
    }
    best.map(|(_, iface)| iface)
}

const ARPHRD_ETHER: u32 = 1;
const ARPHRD_IEEE80211: u32 = 801;
const ARPHRD_LOOPBACK: u32 = 772;

#[cfg(target_os = "macos")]
mod darwin_net {
    use super::{ConnectionType, Sample};
    use std::ffi::CStr;
    use std::ptr;

    const RTF_UP: i32 = 0x1;
    const RTF_GATEWAY: i32 = 0x2;
    const RTA_DST: i32 = 0x1;
    const RTA_GATEWAY: i32 = 0x2;
    const RTA_NETMASK: i32 = 0x4;
    const RTA_IFP: i32 = 0x10;
    const AF_INET: u8 = 2;
    const AF_LINK: u8 = 18;
    const IFT_ETHER: u8 = 0x6;
    const IFT_PPP: u8 = 0x17;
    const IFT_LOOP: u8 = 0x18;
    const IFT_IEEE80211: u8 = 0x71;
    const IFT_CELLULAR: u8 = 0xff;

    #[repr(C)]
    struct RtMsgHdr {
        msglen: u16,
        version: u8,
        type_: u8,
        index: u16,
        flags: i32,
        addrs: i32,
        pid: i32,
        seq: i32,
        errno: i32,
        use_: i32,
        inits: libc::c_ulong,
        rmx: [u32; 14],
    }

    pub(super) fn read() -> Option<Sample> {
        let iface = default_iface().or_else(first_up_iface)?;
        let (connection_type, downlink_max) = classify(&iface)?;
        Some(Sample {
            connection_type,
            effective_type: None,
            downlink: None,
            downlink_max,
            rtt: None,
            save_data: None,
        })
    }

    fn default_iface() -> Option<String> {
        let mut mib = [
            libc::CTL_NET,
            libc::PF_ROUTE,
            0,
            libc::AF_INET,
            libc::NET_RT_DUMP,
            0,
        ];
        let mut len = 0usize;
        let status = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as u32,
                ptr::null_mut(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        if status != 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len];
        let status = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as u32,
                buf.as_mut_ptr().cast(),
                &mut len,
                ptr::null_mut(),
                0,
            )
        };
        if status != 0 {
            return None;
        }
        parse_route_dump(&buf[..len])
    }

    fn parse_route_dump(buf: &[u8]) -> Option<String> {
        let mut offset = 0usize;
        while offset + std::mem::size_of::<RtMsgHdr>() <= buf.len() {
            let header = unsafe { &*(buf.as_ptr().add(offset).cast::<RtMsgHdr>()) };
            let msglen = header.msglen as usize;
            if msglen == 0 || offset + msglen > buf.len() {
                break;
            }
            let msg = &buf[offset..offset + msglen];
            offset += msglen;
            if header.flags & RTF_UP == 0 || header.flags & RTF_GATEWAY == 0 {
                continue;
            }
            if let Some(name) = default_route_iface(header, msg) {
                return Some(name);
            }
        }
        None
    }

    fn default_route_iface(header: &RtMsgHdr, msg: &[u8]) -> Option<String> {
        let mut cursor = std::mem::size_of::<RtMsgHdr>();
        let mut dest_is_default = false;
        let mut ifp = None;
        for bit in [
            RTA_DST,
            RTA_GATEWAY,
            RTA_NETMASK,
            0x8,
            RTA_IFP,
            0x20,
            0x40,
            0x80,
        ] {
            if header.addrs & bit == 0 {
                continue;
            }
            if cursor + 2 > msg.len() {
                return None;
            }
            let sa_len = msg[cursor] as usize;
            let sa_family = msg[cursor + 1];
            let aligned = sa_len.max(4).next_multiple_of(4);
            if bit == RTA_DST && sa_family == AF_INET {
                dest_is_default =
                    cursor + 8 <= msg.len() && msg[cursor + 4..cursor + 8] == [0, 0, 0, 0];
            }
            if bit == RTA_IFP && sa_family == AF_LINK && sa_len > 8 {
                let nlen = msg[cursor + 5] as usize;
                if cursor + 8 + nlen <= msg.len() {
                    ifp = std::str::from_utf8(&msg[cursor + 8..cursor + 8 + nlen])
                        .ok()
                        .map(str::to_string);
                }
            }
            cursor = cursor.saturating_add(aligned);
        }
        dest_is_default.then_some(ifp).flatten()
    }

    fn first_up_iface() -> Option<String> {
        let mut ifap: *mut libc::ifaddrs = ptr::null_mut();
        if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
            return None;
        }
        let mut found = None;
        let mut cursor = ifap;
        while !cursor.is_null() {
            let entry = unsafe { &*cursor };
            cursor = entry.ifa_next;
            if entry.ifa_addr.is_null() {
                continue;
            }
            let flags = entry.ifa_flags;
            if flags & libc::IFF_LOOPBACK as u32 != 0 || flags & libc::IFF_UP as u32 == 0 {
                continue;
            }
            let family = unsafe { (*entry.ifa_addr).sa_family };
            if family != libc::AF_INET as u8 && family != libc::AF_INET6 as u8 {
                continue;
            }
            let name = unsafe { CStr::from_ptr(entry.ifa_name) }
                .to_str()
                .ok()
                .map(str::to_string);
            if name.as_deref() == Some("lo0") {
                continue;
            }
            found = name;
            break;
        }
        unsafe { libc::freeifaddrs(ifap) };
        found
    }

    fn classify(name: &str) -> Option<(ConnectionType, Option<f64>)> {
        let mut ifap: *mut libc::ifaddrs = ptr::null_mut();
        if unsafe { libc::getifaddrs(&mut ifap) } != 0 || ifap.is_null() {
            return None;
        }
        let mut connection_type = None;
        let mut cursor = ifap;
        while !cursor.is_null() {
            let entry = unsafe { &*cursor };
            cursor = entry.ifa_next;
            let iface = unsafe { CStr::from_ptr(entry.ifa_name) }.to_str().ok();
            if iface != Some(name) {
                continue;
            }
            let flags = entry.ifa_flags;
            if flags & libc::IFF_UP as u32 == 0 {
                connection_type = Some(ConnectionType::None);
                break;
            }
            if entry.ifa_addr.is_null() {
                continue;
            }
            let family = unsafe { (*entry.ifa_addr).sa_family };
            if family != AF_LINK {
                continue;
            }
            let sdl_type = unsafe { *entry.ifa_addr.cast::<u8>().add(4) };
            connection_type = Some(match sdl_type {
                IFT_IEEE80211 => ConnectionType::Wifi,
                IFT_ETHER => ConnectionType::Ethernet,
                IFT_CELLULAR => ConnectionType::Cellular,
                IFT_PPP => ConnectionType::Other,
                IFT_LOOP => ConnectionType::None,
                _ => ConnectionType::Other,
            });
            break;
        }
        unsafe { libc::freeifaddrs(ifap) };
        Some((connection_type.unwrap_or(ConnectionType::Unknown), None))
    }
}

#[cfg(target_os = "windows")]
mod win_net {
    use super::{ConnectionType, Sample};

    const NO_ERROR: u32 = 0;
    const MAX_INTERFACE_NAME_LEN: usize = 256;
    const MAXLEN_IFDESCR: usize = 256;
    const MAXLEN_PHYSADDR: usize = 8;
    const MIB_IF_TYPE_ETHERNET: u32 = 6;
    const MIB_IF_TYPE_PPP: u32 = 23;
    const MIB_IF_TYPE_LOOPBACK: u32 = 24;
    const IF_TYPE_IEEE80211: u32 = 71;
    const IF_TYPE_WWANPP: u32 = 243;
    const IF_TYPE_WWANPP2: u32 = 244;
    const IF_TYPE_IEEE80216_WMAN: u32 = 237;
    const MIB_IF_OPER_STATUS_CONNECTED: u32 = 4;
    const MIB_IF_OPER_STATUS_OPERATIONAL: u32 = 5;
    const DEST_INTERNET: u32 = 0x0808_0808;

    #[repr(C)]
    struct MibIfRow {
        name: [u16; MAX_INTERFACE_NAME_LEN],
        index: u32,
        type_: u32,
        mtu: u32,
        speed: u32,
        phys_addr_len: u32,
        phys_addr: [u8; MAXLEN_PHYSADDR],
        admin_status: u32,
        oper_status: u32,
        last_change: u32,
        in_octets: u32,
        in_ucast_pkts: u32,
        in_nucast_pkts: u32,
        in_discards: u32,
        in_errors: u32,
        in_unknown_protos: u32,
        out_octets: u32,
        out_ucast_pkts: u32,
        out_nucast_pkts: u32,
        out_discards: u32,
        out_errors: u32,
        out_qlen: u32,
        descr_len: u32,
        descr: [u8; MAXLEN_IFDESCR],
    }

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetBestInterface(dest: u32, index: *mut u32) -> u32;
        fn GetIfEntry(row: *mut MibIfRow) -> u32;
    }

    pub(super) fn read() -> Option<Sample> {
        let mut index = 0u32;
        let status = unsafe { GetBestInterface(DEST_INTERNET, &mut index) };
        if status != NO_ERROR {
            return Some(Sample {
                connection_type: ConnectionType::None,
                effective_type: None,
                downlink: None,
                downlink_max: None,
                rtt: None,
                save_data: None,
            });
        }
        let mut row = unsafe { std::mem::zeroed::<MibIfRow>() };
        row.index = index;
        if unsafe { GetIfEntry(&mut row) } != NO_ERROR {
            return None;
        }
        if row.oper_status != MIB_IF_OPER_STATUS_CONNECTED
            && row.oper_status != MIB_IF_OPER_STATUS_OPERATIONAL
        {
            return Some(Sample {
                connection_type: ConnectionType::None,
                effective_type: None,
                downlink: None,
                downlink_max: None,
                rtt: None,
                save_data: None,
            });
        }
        let connection_type = match row.type_ {
            IF_TYPE_IEEE80211 => ConnectionType::Wifi,
            MIB_IF_TYPE_ETHERNET => ConnectionType::Ethernet,
            IF_TYPE_WWANPP | IF_TYPE_WWANPP2 => ConnectionType::Cellular,
            IF_TYPE_IEEE80216_WMAN => ConnectionType::Wimax,
            MIB_IF_TYPE_LOOPBACK => ConnectionType::None,
            MIB_IF_TYPE_PPP => ConnectionType::Other,
            _ => ConnectionType::Other,
        };
        let downlink_max = if row.speed > 0 && row.speed != u32::MAX {
            Some(row.speed as f64 / 1_000_000.0)
        } else {
            None
        };
        Some(Sample {
            connection_type,
            effective_type: None,
            downlink: None,
            downlink_max,
            rtt: None,
            save_data: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    fn isolate() {
        reset();
        crate::jsdom::reset_bridge();
    }

    fn write_sysroot(
        root: &Path,
        route: &str,
        ifaces: &[(&str, &str, &str, Option<&str>, bool, Option<&str>)],
    ) {
        fs::create_dir_all(root.join("proc").join("net")).unwrap();
        fs::write(root.join("proc").join("net").join("route"), route).unwrap();
        for (name, arp, operstate, speed, wifi, uevent) in ifaces {
            let dir = root.join("sys").join("class").join("net").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("type"), arp).unwrap();
            fs::write(dir.join("operstate"), operstate).unwrap();
            if let Some(speed) = speed {
                fs::write(dir.join("speed"), speed).unwrap();
            }
            if *wifi {
                fs::create_dir_all(dir.join("wireless")).unwrap();
            }
            if let Some(body) = uevent {
                fs::write(dir.join("uevent"), body).unwrap();
            }
        }
        set_sys_root(Some(root.to_path_buf()));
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
    fn proc_net_route_picks_the_default_iface_by_metric() {
        let text = "\
Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT
eth1\t00000000\t01001EAC\t0003\t0\t0\t100\t00000000\t0\t0\t0
eth0\t00000000\t01001EAC\t0003\t0\t0\t0\t00000000\t0\t0\t0
lo\t00000000\t00000000\t0001\t0\t0\t0\t00000000\t0\t0\t0
";
        assert_eq!(parse_proc_net_route(text).as_deref(), Some("eth0"));
        assert!(parse_proc_net_route("Iface\tDestination\n").is_none());
    }

    #[test]
    fn ipv6_default_route_skips_loopback() {
        let text = "\
00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 ffffffff 00000001 00000000 00200200       lo
00000000000000000000000000000000 00 00000000000000000000000000000000 00 00000000000000000000000000000000 00000100 00000001 00000000 00000001   wlan0
";
        assert_eq!(parse_proc_net_ipv6_route(text).as_deref(), Some("wlan0"));
    }

    #[test]
    fn linux_classifier_uses_sysfs_clues_and_never_guesses_speed() {
        let dir = tempfile::tempdir().unwrap();
        write_sysroot(
            dir.path(),
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
             wlan0\t00000000\t01001EAC\t0003\t0\t0\t0\t00000000\n",
            &[("wlan0", "1", "up", Some("-1"), true, None)],
        );
        let sample = linux_sample(dir.path()).unwrap();
        assert_eq!(sample.connection_type, ConnectionType::Wifi);
        assert!(sample.downlink_max.is_none());
        assert!(sample.downlink.is_none());
        assert!(sample.rtt.is_none());

        write_sysroot(
            dir.path(),
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
             eth0\t00000000\t01001EAC\t0003\t0\t0\t0\t00000000\n",
            &[("eth0", "1", "up", Some("1000"), false, None)],
        );
        let sample = linux_sample(dir.path()).unwrap();
        assert_eq!(sample.connection_type, ConnectionType::Ethernet);
        assert_eq!(sample.downlink_max, Some(1000.0));

        write_sysroot(
            dir.path(),
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
             wwan0\t00000000\t01001EAC\t0003\t0\t0\t0\t00000000\n",
            &[("wwan0", "1", "up", None, false, Some("DEVTYPE=wwan\n"))],
        );
        let sample = linux_sample(dir.path()).unwrap();
        assert_eq!(sample.connection_type, ConnectionType::Cellular);

        write_sysroot(
            dir.path(),
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n",
            &[("eth0", "1", "up", Some("1000"), false, None)],
        );
        let sample = linux_sample(dir.path()).unwrap();
        assert_eq!(sample.connection_type, ConnectionType::None);
        isolate();
    }

    #[test]
    fn missing_sysfs_is_not_a_live_source() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        set_sys_root(Some(dir.path().to_path_buf()));
        assert_eq!(
            ensure_sampling(),
            OpenResult::Missing("Network Information is not exposed by the host")
        );
        isolate();
    }

    #[test]
    fn fixture_ethernet_sample_reaches_the_queue() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        write_sysroot(
            dir.path(),
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
             eth0\t00000000\t01001EAC\t0003\t0\t0\t0\t00000000\n",
            &[("eth0", "1", "up", Some("100"), false, None)],
        );
        assert_eq!(ensure_sampling(), OpenResult::Live);
        let mut seen = Vec::new();
        assert!(pump_until(|| {
            seen.extend(take_samples());
            seen.iter()
                .any(|sample| sample.connection_type == ConnectionType::Ethernet)
        }));
        assert!(seen.iter().any(|sample| sample.downlink_max == Some(100.0)));
        isolate();
    }

    #[test]
    fn host_only_mode_does_not_open_the_platform_tables() {
        isolate();
        if std::env::var_os("W3COS_NETWORK_INFORMATION_DEVICE_TESTS").is_some() {
            eprintln!(
                "skipping host-only assertion because W3COS_NETWORK_INFORMATION_DEVICE_TESTS is set"
            );
            isolate();
            return;
        }
        assert_eq!(ensure_sampling(), OpenResult::HostOnly);
        assert!(take_samples().is_empty());
        isolate();
    }

    #[test]
    fn opted_in_hardware_returns_a_finite_type_or_skips() {
        if std::env::var_os("W3COS_NETWORK_INFORMATION_DEVICE_TESTS").is_none() {
            eprintln!(
                "skipping network information device test: set W3COS_NETWORK_INFORMATION_DEVICE_TESTS=1"
            );
            return;
        }
        isolate();
        match ensure_sampling() {
            OpenResult::Missing(message) => {
                eprintln!(
                    "W3COS_NETWORK_INFORMATION_DEVICE_TESTS=1 but this host has no Network Information source: {message}"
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
                    "live sampler produced no Network Information sample"
                );
                assert!(seen.iter().all(|sample| {
                    ConnectionType::parse(sample.connection_type.as_str()).is_some()
                }));
            }
        }
        isolate();
    }

    #[test]
    fn ect_mapping_and_quantization_match_the_spec_buckets() {
        assert_eq!(
            effective_type_from_estimates(50.0, 10.0),
            EffectiveType::FourG
        );
        assert_eq!(
            effective_type_from_estimates(300.0, 10.0),
            EffectiveType::ThreeG
        );
        assert_eq!(
            effective_type_from_estimates(50.0, 0.06),
            EffectiveType::TwoG
        );
        assert_eq!(
            effective_type_from_estimates(2_500.0, 10.0),
            EffectiveType::Slow2G
        );
        assert_eq!(quantize_downlink(10.0), 10.0);
        assert_eq!(quantize_downlink(1.51), 1.5);
        assert_eq!(quantize_rtt(40.0), 50.0);
        assert_eq!(quantize_rtt(37.0), 25.0);
        assert_eq!(ConnectionType::parse("wifi"), Some(ConnectionType::Wifi));
        assert!(ConnectionType::parse("dsl").is_none());
    }
}
