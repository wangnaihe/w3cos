//! Desktop CPU pressure sampler for the Compute Pressure API.
//!
//! Live readings come from truthful OS sources only:
//! - Linux: `/proc/stat` utilization and, when present, PSI
//!   (`/proc/pressure/cpu` `some avg10`).
//! - macOS: `host_statistics(HOST_CPU_LOAD_INFO)`.
//! - Windows: `GetSystemTimes`.
//!
//! Samples map to the spec states `nominal` / `fair` / `serious` / `critical`.
//! Nothing in this module invents a reading: a missing source is
//! [`OpenResult::Missing`] and the JavaScript observer keeps host injection.
//!
//! Unit tests do not open the host counters unless
//! `W3COS_PRESSURE_DEVICE_TESTS=1`. [`set_proc_root`] points the sampler at a
//! fake `/proc` tree instead. Each JavaScript thread owns its sampler.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use std::cell::RefCell;

const DEFAULT_INTERVAL_MS: u64 = 1_000;
const MIN_INTERVAL_MS: u64 = 1_000;
const FIXTURE_MIN_INTERVAL_MS: u64 = 10;
const UTIL_FAIR: f64 = 0.60;
const UTIL_SERIOUS: f64 = 0.75;
const UTIL_CRITICAL: f64 = 0.90;
const UTIL_HYSTERESIS: f64 = 0.03;
const PSI_FAIR: f64 = 10.0;
const PSI_SERIOUS: f64 = 25.0;
const PSI_CRITICAL: f64 = 50.0;
const PSI_HYSTERESIS: f64 = 3.0;
const QUEUE_CAP: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PressureState {
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl PressureState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Nominal => "nominal",
            Self::Fair => "fair",
            Self::Serious => "serious",
            Self::Critical => "critical",
        }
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
    pub state: PressureState,
    pub time: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CpuTimes {
    active: u64,
    idle: u64,
}

struct Shared {
    stop: AtomicBool,
    running: AtomicBool,
    interested: AtomicBool,
    interval: Mutex<Duration>,
    samples: Mutex<Vec<Sample>>,
    time_origin: Mutex<Option<(Instant, f64)>>,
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
            time_origin: Mutex::new(None),
            root: Mutex::new(None),
            wake: Condvar::new(),
            wake_mutex: Mutex::new(()),
        })
    }
}

/// Point this thread's sampler at `path` instead of `/proc`.
///
/// The directory should contain `stat` and optionally `pressure/cpu`, matching
/// the procfs layout. `None` restores the platform default.
pub fn set_proc_root(path: Option<PathBuf>) {
    ROOT.with(|root| *root.borrow_mut() = path);
}

/// Stop this thread's sampler and drop queued samples.
pub fn reset() {
    set_proc_root(None);
    let local = LOCAL.with(|slot| slot.borrow_mut().take());
    drop(local);
}

pub(crate) fn ensure_sampling(interval: Duration) -> OpenResult {
    match mode() {
        Mode::HostOnly => return OpenResult::HostOnly,
        Mode::Unavailable => {
            return OpenResult::Missing("this platform has no live CPU pressure adapter");
        }
        Mode::Files => {}
    }
    let root = current_root();
    if !source_available(&root) {
        return OpenResult::Missing("CPU pressure is not exposed by the host");
    }
    with_local(|local| {
        if let Ok(mut slot) = local.shared.root.lock() {
            *slot = Some(root);
        }
        if let Ok(mut slot) = local.shared.interval.lock() {
            *slot = interval;
        }
        local.shared.interested.store(true, Ordering::SeqCst);
        ensure_time_origin(&local.shared);
        ensure_thread(local);
        local.shared.wake.notify_all();
    });
    OpenResult::Live
}

pub(crate) fn stop_sampling() {
    LOCAL.with(|slot| {
        let slot = slot.borrow();
        let Some(local) = slot.as_ref() else {
            return;
        };
        local.shared.interested.store(false, Ordering::SeqCst);
        if let Ok(mut samples) = local.shared.samples.lock() {
            samples.clear();
        }
        local.shared.wake.notify_all();
    });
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

pub(crate) fn next_deadline() -> Option<Instant> {
    LOCAL.with(|slot| {
        let slot = slot.borrow();
        let local = slot.as_ref()?;
        if !local.shared.interested.load(Ordering::SeqCst)
            || !local.shared.running.load(Ordering::SeqCst)
        {
            return None;
        }
        let interval = local
            .shared
            .interval
            .lock()
            .ok()
            .map(|slot| *slot)
            .unwrap_or(Duration::from_millis(DEFAULT_INTERVAL_MS));
        Some(Instant::now() + interval)
    })
}

pub(crate) fn interval_from_ms(ms: f64) -> Duration {
    let min = if root_override().is_some() {
        FIXTURE_MIN_INTERVAL_MS
    } else {
        MIN_INTERVAL_MS
    };
    let requested = if ms.is_finite() && ms > 0.0 {
        ms as u64
    } else {
        DEFAULT_INTERVAL_MS
    };
    Duration::from_millis(requested.max(min))
}

pub(crate) fn backend_name() -> &'static str {
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        "procfs"
    }
    #[cfg(target_os = "macos")]
    {
        "host_statistics"
    }
    #[cfg(target_os = "windows")]
    {
        "GetSystemTimes"
    }
    #[cfg(not(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "unavailable"
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    HostOnly,
    Files,
    Unavailable,
}

fn mode() -> Mode {
    if root_override().is_some() {
        Mode::Files
    } else if !live_hardware_enabled() {
        Mode::HostOnly
    } else if desktop_adapter() {
        Mode::Files
    } else {
        Mode::Unavailable
    }
}

fn live_hardware_enabled() -> bool {
    !cfg!(test) || std::env::var_os("W3COS_PRESSURE_DEVICE_TESTS").is_some()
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

fn current_root() -> PathBuf {
    root_override().unwrap_or_else(|| PathBuf::from("/proc"))
}

fn source_available(root: &Path) -> bool {
    read_cpu_times(root).is_some() || read_psi_avg10(root).is_some()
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

fn ensure_time_origin(shared: &Shared) {
    let mut origin = shared.time_origin.lock().expect("pressure clock");
    if origin.is_none() {
        *origin = Some((Instant::now(), crate::jsdom::performance_now()));
    }
}

fn timestamp_ms(shared: &Shared) -> f64 {
    shared
        .time_origin
        .lock()
        .ok()
        .and_then(|origin| {
            origin.map(|(start, perf)| perf + start.elapsed().as_secs_f64() * 1000.0)
        })
        .unwrap_or(0.0)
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
        .name("w3cos-pressure".into())
        .spawn(move || sampler_loop(shared))
    {
        Ok(handle) => local.join = Some(handle),
        Err(err) => {
            local.shared.running.store(false, Ordering::SeqCst);
            eprintln!("[w3cos] warning: CPU pressure sampler failed to start: {err}");
        }
    }
}

fn sampler_loop(shared: Arc<Shared>) {
    let mut previous_times: Option<CpuTimes> = None;
    let mut previous_state: Option<PressureState> = None;
    let mut last_emitted: Option<PressureState> = None;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        if !shared.interested.load(Ordering::SeqCst) {
            let guard = shared.wake_mutex.lock().expect("pressure wake");
            if shared.stop.load(Ordering::SeqCst) {
                break;
            }
            if !shared.interested.load(Ordering::SeqCst) {
                let _ = shared.wake.wait_timeout(guard, Duration::from_millis(250));
                continue;
            }
        }
        let root = shared
            .root
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .unwrap_or_else(|| PathBuf::from("/proc"));
        let times = read_cpu_times(&root);
        let psi = read_psi_avg10(&root);
        let utilization = match (previous_times, times) {
            (Some(before), Some(after)) => utilization(before, after),
            _ => None,
        };
        if times.is_some() {
            previous_times = times;
        }
        if let Some(state) = combined_state(utilization, psi, previous_state) {
            previous_state = Some(state);
            if last_emitted != Some(state) {
                let queued = if let Ok(mut queued) = shared.samples.lock() {
                    if shared.interested.load(Ordering::SeqCst) {
                        last_emitted = Some(state);
                        queued.push(Sample {
                            state,
                            time: timestamp_ms(&shared),
                        });
                        if queued.len() > QUEUE_CAP {
                            let extra = queued.len() - QUEUE_CAP;
                            queued.drain(0..extra);
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if queued {
                    crate::uitest::poke_event_loop();
                }
            }
        }
        let interval = shared
            .interval
            .lock()
            .ok()
            .map(|slot| *slot)
            .unwrap_or(Duration::from_millis(DEFAULT_INTERVAL_MS));
        let guard = shared.wake_mutex.lock().expect("pressure wake");
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let _ = shared.wake.wait_timeout(guard, interval);
    }
    shared.running.store(false, Ordering::SeqCst);
}

fn combined_state(
    utilization: Option<f64>,
    psi_avg10: Option<f64>,
    previous: Option<PressureState>,
) -> Option<PressureState> {
    let util_state = utilization.map(state_from_utilization);
    let psi_state = psi_avg10.map(state_from_psi);
    let candidate = match (util_state, psi_state) {
        (Some(left), Some(right)) => left.max(right),
        (Some(state), None) | (None, Some(state)) => state,
        (None, None) => return None,
    };
    Some(apply_hysteresis(
        candidate,
        previous,
        utilization,
        psi_avg10,
    ))
}

fn state_from_utilization(utilization: f64) -> PressureState {
    if utilization >= UTIL_CRITICAL {
        PressureState::Critical
    } else if utilization >= UTIL_SERIOUS {
        PressureState::Serious
    } else if utilization >= UTIL_FAIR {
        PressureState::Fair
    } else {
        PressureState::Nominal
    }
}

fn state_from_psi(avg10: f64) -> PressureState {
    if avg10 >= PSI_CRITICAL {
        PressureState::Critical
    } else if avg10 >= PSI_SERIOUS {
        PressureState::Serious
    } else if avg10 >= PSI_FAIR {
        PressureState::Fair
    } else {
        PressureState::Nominal
    }
}

fn apply_hysteresis(
    candidate: PressureState,
    previous: Option<PressureState>,
    utilization: Option<f64>,
    psi_avg10: Option<f64>,
) -> PressureState {
    let Some(previous) = previous else {
        return candidate;
    };
    if candidate >= previous {
        return candidate;
    }
    let cleared = match previous {
        PressureState::Critical => {
            utilization.is_none_or(|value| value < UTIL_CRITICAL - UTIL_HYSTERESIS)
                && psi_avg10.is_none_or(|value| value < PSI_CRITICAL - PSI_HYSTERESIS)
        }
        PressureState::Serious => {
            utilization.is_none_or(|value| value < UTIL_SERIOUS - UTIL_HYSTERESIS)
                && psi_avg10.is_none_or(|value| value < PSI_SERIOUS - PSI_HYSTERESIS)
        }
        PressureState::Fair => {
            utilization.is_none_or(|value| value < UTIL_FAIR - UTIL_HYSTERESIS)
                && psi_avg10.is_none_or(|value| value < PSI_FAIR - PSI_HYSTERESIS)
        }
        PressureState::Nominal => true,
    };
    if cleared { candidate } else { previous }
}

fn utilization(before: CpuTimes, after: CpuTimes) -> Option<f64> {
    if after.active < before.active || after.idle < before.idle {
        return None;
    }
    let active = after.active - before.active;
    let idle = after.idle - before.idle;
    let total = active.saturating_add(idle);
    if total == 0 {
        return None;
    }
    Some(active as f64 / total as f64)
}

fn read_cpu_times(root: &Path) -> Option<CpuTimes> {
    if let Some(times) = parse_proc_stat(&read_to_string(root.join("stat"))?) {
        return Some(times);
    }
    platform_cpu_times(root)
}

fn read_psi_avg10(root: &Path) -> Option<f64> {
    parse_psi_some_avg10(&read_to_string(root.join("pressure").join("cpu"))?)
}

fn read_to_string(path: PathBuf) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn parse_proc_stat(text: &str) -> Option<CpuTimes> {
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("cpu") {
            continue;
        }
        let values: Vec<u64> = fields.filter_map(|field| field.parse().ok()).collect();
        if values.len() < 4 {
            return None;
        }
        let user = values[0];
        let nice = values[1];
        let system = values[2];
        let idle = values[3];
        let irq = values.get(5).copied().unwrap_or(0);
        let softirq = values.get(6).copied().unwrap_or(0);
        let steal = values.get(7).copied().unwrap_or(0);
        return Some(CpuTimes {
            active: user
                .saturating_add(nice)
                .saturating_add(system)
                .saturating_add(irq)
                .saturating_add(softirq)
                .saturating_add(steal),
            idle,
        });
    }
    None
}

fn parse_psi_some_avg10(text: &str) -> Option<f64> {
    let line = text.lines().find(|line| line.starts_with("some "))?;
    for part in line.split_whitespace() {
        if let Some(value) = part.strip_prefix("avg10=") {
            let parsed = value.parse::<f64>().ok()?;
            if parsed.is_finite() && parsed >= 0.0 {
                return Some(parsed);
            }
            return None;
        }
    }
    None
}

fn platform_cpu_times(root: &Path) -> Option<CpuTimes> {
    if root_override().is_some() {
        return None;
    }
    if root != Path::new("/proc") {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        return darwin_cpu::read();
    }
    #[cfg(target_os = "windows")]
    {
        return win_cpu::read();
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
mod darwin_cpu {
    #[repr(C)]
    struct HostCpuLoadInfo {
        cpu_ticks: [u32; 4],
    }

    const HOST_CPU_LOAD_INFO: i32 = 3;
    const CPU_STATE_USER: usize = 0;
    const CPU_STATE_SYSTEM: usize = 1;
    const CPU_STATE_IDLE: usize = 2;
    const CPU_STATE_NICE: usize = 3;

    unsafe extern "C" {
        fn mach_host_self() -> u32;
        fn host_statistics(
            host: u32,
            flavor: i32,
            host_info_out: *mut i32,
            host_info_out_cnt: *mut u32,
        ) -> i32;
    }

    pub(super) fn read() -> Option<super::CpuTimes> {
        let mut info = HostCpuLoadInfo { cpu_ticks: [0; 4] };
        let mut count = 4u32;
        let status = unsafe {
            host_statistics(
                mach_host_self(),
                HOST_CPU_LOAD_INFO,
                info.cpu_ticks.as_mut_ptr().cast::<i32>(),
                &mut count,
            )
        };
        if status != 0 {
            return None;
        }
        let user = u64::from(info.cpu_ticks[CPU_STATE_USER]);
        let system = u64::from(info.cpu_ticks[CPU_STATE_SYSTEM]);
        let idle = u64::from(info.cpu_ticks[CPU_STATE_IDLE]);
        let nice = u64::from(info.cpu_ticks[CPU_STATE_NICE]);
        Some(super::CpuTimes {
            active: user.saturating_add(system).saturating_add(nice),
            idle,
        })
    }
}

#[cfg(target_os = "windows")]
mod win_cpu {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        fn as_u64(self) -> u64 {
            (u64::from(self.high) << 32) | u64::from(self.low)
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    }

    pub(super) fn read() -> Option<super::CpuTimes> {
        let mut idle = FileTime { low: 0, high: 0 };
        let mut kernel = FileTime { low: 0, high: 0 };
        let mut user = FileTime { low: 0, high: 0 };
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        if ok == 0 {
            return None;
        }
        let idle = idle.as_u64();
        let kernel = kernel.as_u64();
        let user = user.as_u64();
        Some(super::CpuTimes {
            active: kernel.saturating_sub(idle).saturating_add(user),
            idle,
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

    fn write_proc(root: &Path, stat: &str, psi: Option<&str>) {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join("stat"), stat).unwrap();
        if let Some(body) = psi {
            fs::create_dir_all(root.join("pressure")).unwrap();
            fs::write(root.join("pressure").join("cpu"), body).unwrap();
        }
        set_proc_root(Some(root.to_path_buf()));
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
    fn proc_stat_parser_uses_the_aggregate_cpu_line() {
        let times =
            parse_proc_stat("cpu  100 10 50 850 20 5 4 3 0 0\ncpu0 50 5 25 400 10 2 2 1 0 0\n")
                .unwrap();
        assert_eq!(times.active, 100 + 10 + 50 + 5 + 4 + 3);
        assert_eq!(times.idle, 850);
        assert!(parse_proc_stat("intr 12\n").is_none());
        assert!(parse_proc_stat("cpu  1 2\n").is_none());
    }

    #[test]
    fn psi_parser_reads_some_avg10_and_rejects_junk() {
        assert_eq!(
            parse_psi_some_avg10(
                "some avg10=12.50 avg60=1.00 avg300=0.20 total=9\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"
            ),
            Some(12.5)
        );
        assert!(parse_psi_some_avg10("full avg10=9.00\n").is_none());
        assert!(parse_psi_some_avg10("some avg10=nan\n").is_none());
        assert!(parse_psi_some_avg10("some avg10=-1\n").is_none());
    }

    #[test]
    fn utilization_and_state_mapping_match_chromium_thresholds() {
        let before = CpuTimes {
            active: 150,
            idle: 850,
        };
        let after = CpuTimes {
            active: 300,
            idle: 1_550,
        };
        let low = utilization(before, after).unwrap();
        assert!((low - 150.0 / 850.0).abs() < 1e-9);
        assert_eq!(state_from_utilization(low), PressureState::Nominal);
        assert_eq!(state_from_utilization(0.59), PressureState::Nominal);
        assert_eq!(state_from_utilization(0.60), PressureState::Fair);
        assert_eq!(state_from_utilization(0.75), PressureState::Serious);
        assert_eq!(state_from_utilization(0.90), PressureState::Critical);
        let busy_before = CpuTimes {
            active: 150,
            idle: 50,
        };
        let busy_after = CpuTimes {
            active: 280,
            idle: 60,
        };
        let high = utilization(busy_before, busy_after).unwrap();
        assert!((high - 130.0 / 140.0).abs() < 1e-9);
        assert_eq!(state_from_utilization(high), PressureState::Critical);
        assert!(utilization(after, before).is_none());
    }

    #[test]
    fn psi_mapping_and_hysteresis_do_not_oscillate_on_the_boundary() {
        assert_eq!(state_from_psi(0.0), PressureState::Nominal);
        assert_eq!(state_from_psi(10.0), PressureState::Fair);
        assert_eq!(state_from_psi(25.0), PressureState::Serious);
        assert_eq!(state_from_psi(50.0), PressureState::Critical);
        let held = combined_state(Some(0.88), None, Some(PressureState::Critical)).unwrap();
        assert_eq!(held, PressureState::Critical);
        let dropped = combined_state(Some(0.50), None, Some(PressureState::Critical)).unwrap();
        assert_eq!(dropped, PressureState::Nominal);
        let worse = combined_state(Some(0.20), Some(30.0), None).unwrap();
        assert_eq!(worse, PressureState::Serious);
    }

    #[test]
    fn missing_proc_tree_is_not_a_live_source() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        set_proc_root(Some(dir.path().to_path_buf()));
        assert_eq!(
            ensure_sampling(Duration::from_millis(10)),
            OpenResult::Missing("CPU pressure is not exposed by the host")
        );
        isolate();
    }

    #[test]
    fn fixture_psi_sample_reaches_the_queue() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        write_proc(
            dir.path(),
            "cpu  100 0 50 850 0 0 0 0 0 0\n",
            Some("some avg10=12.00 avg60=0.00 avg300=0.00 total=1\n"),
        );
        assert_eq!(ensure_sampling(Duration::from_millis(10)), OpenResult::Live);
        let mut seen = Vec::new();
        assert!(pump_until(|| {
            seen.extend(take_samples());
            seen.iter()
                .any(|sample| sample.state == PressureState::Fair)
        }));
        isolate();
    }

    #[test]
    fn fixture_stat_delta_maps_critical_after_the_second_snapshot() {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        write_proc(dir.path(), "cpu  100 0 50 50 0 0 0 0 0 0\n", None);
        assert_eq!(ensure_sampling(Duration::from_millis(10)), OpenResult::Live);
        std::thread::sleep(Duration::from_millis(30));
        fs::write(dir.path().join("stat"), "cpu  230 0 100 60 0 0 0 0 0 0\n").unwrap();
        let mut seen = Vec::new();
        assert!(pump_until(|| {
            seen.extend(take_samples());
            seen.iter()
                .any(|sample| sample.state == PressureState::Critical)
        }));
        isolate();
    }

    #[test]
    fn host_only_mode_does_not_open_the_platform_counters() {
        isolate();
        if std::env::var_os("W3COS_PRESSURE_DEVICE_TESTS").is_some() {
            eprintln!("skipping host-only assertion because W3COS_PRESSURE_DEVICE_TESTS is set");
            isolate();
            return;
        }
        assert_eq!(
            ensure_sampling(Duration::from_millis(10)),
            OpenResult::HostOnly
        );
        assert!(take_samples().is_empty());
        isolate();
    }

    #[test]
    fn opted_in_hardware_returns_a_finite_state_or_skips() {
        if std::env::var_os("W3COS_PRESSURE_DEVICE_TESTS").is_none() {
            eprintln!("skipping pressure device test: set W3COS_PRESSURE_DEVICE_TESTS=1");
            return;
        }
        isolate();
        match ensure_sampling(Duration::from_millis(1_000)) {
            OpenResult::Missing(message) => {
                eprintln!(
                    "W3COS_PRESSURE_DEVICE_TESTS=1 but this host has no CPU pressure source: {message}"
                );
            }
            OpenResult::HostOnly => panic!("device test should not stay on host injection"),
            OpenResult::Live => {
                assert!(
                    pump_until(|| take_samples().iter().any(|sample| sample.time.is_finite())),
                    "live sampler produced no CPU pressure sample"
                );
            }
        }
        isolate();
    }
}
