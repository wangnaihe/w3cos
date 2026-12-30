//! Desktop MIDI hardware adapter (midir) and an in-process mock.
//!
//! Desktop builds with `web-midi` talk to ALSA (Linux), CoreMIDI (macOS), or
//! WinMM (Windows) through `midir`. Ports are never invented: a missing
//! sequencer, a headless host, or an empty port list is an empty `Vec`.
//!
//! Unit tests never open the native sequencer unless
//! `W3COS_MIDI_DEVICE_TESTS=1`. Mock ports and host injection stay on the
//! JavaScript thread. Native connections live on dedicated I/O threads so
//! dropping a `MidiInputConnection` cannot block the event loop; shutdown
//! waits a bounded time and then detaches instead of hanging CI.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use std::cell::RefCell;

const SHUTDOWN_WAIT: Duration = Duration::from_millis(400);
#[allow(dead_code)]
const OPEN_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortInfo {
    pub id: String,
    pub input: bool,
    pub manufacturer: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
}

struct MockState {
    ports: Vec<PortInfo>,
    open: HashSet<String>,
}

enum SessionCmd {
    Send(Vec<u8>),
    Close,
}

struct NativeSession {
    stop: Arc<AtomicBool>,
    commands: Sender<SessionCmd>,
    done: Mutex<Option<mpsc::Receiver<()>>>,
    join: Option<JoinHandle<()>>,
}

struct Shared {
    incoming: Mutex<VecDeque<(String, Vec<u8>)>>,
    writes: Mutex<Vec<(String, Vec<u8>)>>,
    sessions: Mutex<HashMap<String, NativeSession>>,
}

thread_local! {
    static MOCK: RefCell<Option<MockState>> = const { RefCell::new(None) };
}

static SHARED: OnceLock<Shared> = OnceLock::new();
static CLIENT: AtomicU64 = AtomicU64::new(1);
static LIST_WARNING: Once = Once::new();

fn shared() -> &'static Shared {
    SHARED.get_or_init(|| Shared {
        incoming: Mutex::new(VecDeque::new()),
        writes: Mutex::new(Vec::new()),
        sessions: Mutex::new(HashMap::new()),
    })
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[allow(dead_code)]
fn client_name(kind: &str) -> String {
    format!("w3{kind}{}", CLIENT.fetch_add(1, Ordering::Relaxed))
}

pub fn platform_compiled() -> bool {
    cfg!(all(
        feature = "web-midi",
        any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        ),
        not(target_env = "ohos")
    ))
}

pub fn backend_name() -> &'static str {
    #[cfg(all(feature = "web-midi", target_os = "linux", not(target_env = "ohos")))]
    {
        "ALSA"
    }
    #[cfg(all(feature = "web-midi", target_os = "macos"))]
    {
        "CoreMIDI"
    }
    #[cfg(all(feature = "web-midi", target_os = "windows"))]
    {
        "WinMM"
    }
    #[cfg(not(all(
        feature = "web-midi",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

fn device_tests_allowed() -> bool {
    #[cfg(test)]
    {
        std::env::var("W3COS_MIDI_DEVICE_TESTS").ok().as_deref() == Some("1")
    }
    #[cfg(not(test))]
    {
        true
    }
}

fn native_live() -> bool {
    platform_compiled() && device_tests_allowed()
}

pub fn using_mock() -> bool {
    MOCK.with(|slot| slot.borrow().is_some())
}

pub fn set_mock_ports(ports: Vec<PortInfo>) {
    MOCK.with(|slot| {
        let open = slot
            .borrow()
            .as_ref()
            .map(|state| {
                state
                    .open
                    .iter()
                    .filter(|id| ports.iter().any(|port| &port.id == *id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        *slot.borrow_mut() = Some(MockState { ports, open });
    });
}

pub fn clear_mock() {
    MOCK.with(|slot| *slot.borrow_mut() = None);
}

pub fn list_ports() -> Vec<PortInfo> {
    if let Some(ports) = MOCK.with(|slot| slot.borrow().as_ref().map(|state| state.ports.clone())) {
        return ports;
    }
    if !native_live() {
        return Vec::new();
    }
    native_list()
}

pub fn open_input(id: &str) -> Result<(), String> {
    if MOCK.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.open.insert(id.to_string());
            return true;
        }
        false
    }) {
        return Ok(());
    }
    if !native_live() {
        return Err("Web MIDI has no platform adapter".into());
    }
    native_open_input(id)
}

pub fn open_output(id: &str) -> Result<(), String> {
    if MOCK.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.open.insert(id.to_string());
            return true;
        }
        false
    }) {
        return Ok(());
    }
    if !native_live() {
        return Err("Web MIDI has no platform adapter".into());
    }
    native_open_output(id)
}

pub fn close_port(id: &str) {
    MOCK.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.open.remove(id);
        }
    });
    let session = lock(&shared().sessions).remove(id);
    if let Some(session) = session {
        shutdown_session(session);
    }
}

pub fn send(id: &str, bytes: &[u8]) -> Result<(), String> {
    let mock = MOCK.with(|slot| slot.borrow().as_ref().map(|state| state.open.contains(id)));
    if let Some(open) = mock {
        if !open {
            return Err("MIDI output is closed".into());
        }
        lock(&shared().writes).push((id.to_string(), bytes.to_vec()));
        return Ok(());
    }
    if !native_live() {
        return Err("Web MIDI has no platform adapter".into());
    }
    let commands = lock(&shared().sessions)
        .get(id)
        .map(|session| session.commands.clone());
    let Some(commands) = commands else {
        return Err("MIDI output is closed".into());
    };
    commands
        .send(SessionCmd::Send(bytes.to_vec()))
        .map_err(|_| "MIDI output is closed".to_string())?;
    lock(&shared().writes).push((id.to_string(), bytes.to_vec()));
    Ok(())
}

pub fn poll_incoming() -> Vec<(String, Vec<u8>)> {
    lock(&shared().incoming).drain(..).collect()
}

pub fn push_input(id: &str, bytes: &[u8]) {
    lock(&shared().incoming).push_back((id.to_string(), bytes.to_vec()));
}

pub fn take_hardware_writes() -> Vec<(String, Vec<u8>)> {
    std::mem::take(&mut *lock(&shared().writes))
}

pub fn reset() {
    let sessions: Vec<NativeSession> = lock(&shared().sessions).drain().map(|(_, s)| s).collect();
    for session in sessions {
        shutdown_session(session);
    }
    lock(&shared().incoming).clear();
    lock(&shared().writes).clear();
    clear_mock();
}

fn shutdown_session(mut session: NativeSession) {
    session.stop.store(true, Ordering::SeqCst);
    let _ = session.commands.send(SessionCmd::Close);
    let done = session
        .done
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .take();
    if let Some(done) = done {
        let _ = done.recv_timeout(SHUTDOWN_WAIT);
    }
    if let Some(handle) = session.join.take() {
        drop(handle);
    }
}

#[allow(dead_code)]
fn unique_id(input: bool, name: &str, seen: &mut HashMap<String, u32>) -> String {
    let prefix = if input { "in" } else { "out" };
    let base = format!("{prefix}:{name}");
    let count = seen.entry(base.clone()).or_insert(0);
    *count += 1;
    if *count == 1 {
        base
    } else {
        format!("{base}#{}", *count)
    }
}

#[allow(dead_code)]
fn parse_id(id: &str) -> Result<(bool, String, usize), String> {
    let input = if let Some(rest) = id.strip_prefix("in:") {
        (true, rest)
    } else if let Some(rest) = id.strip_prefix("out:") {
        (false, rest)
    } else {
        return Err(format!("unrecognized MIDI port id {id}"));
    };
    let (kind, rest) = input;
    let (name, index) = match rest.rsplit_once('#') {
        Some((name, suffix)) if suffix.chars().all(|ch| ch.is_ascii_digit()) => {
            let index = suffix.parse::<usize>().unwrap_or(1).max(1);
            (name.to_string(), index)
        }
        _ => (rest.to_string(), 1),
    };
    Ok((kind, name, index))
}

#[cfg(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
))]
fn native_list() -> Vec<PortInfo> {
    enumerate_native()
}

#[cfg(not(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
)))]
fn native_list() -> Vec<PortInfo> {
    Vec::new()
}

/// Direct midir enumeration. Tests use this only to prove listing returns
/// (or fails fast) instead of hanging on ALSA/CoreMIDI teardown.
#[cfg(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
))]
pub fn enumerate_native() -> Vec<PortInfo> {
    use midir::{MidiInput, MidiOutput};

    let mut ports = Vec::new();
    let mut seen = HashMap::new();
    match MidiInput::new(&client_name("i")) {
        Ok(midi_in) => {
            for port in midi_in.ports() {
                let name = midi_in
                    .port_name(&port)
                    .unwrap_or_else(|_| "MIDI Input".into());
                let id = unique_id(true, &name, &mut seen);
                ports.push(PortInfo {
                    id,
                    input: true,
                    manufacturer: None,
                    name: Some(name),
                    version: None,
                });
            }
        }
        Err(err) => LIST_WARNING.call_once(|| {
            eprintln!("[w3cos] warning: MIDI input enumeration failed: {err}");
        }),
    }
    match MidiOutput::new(&client_name("o")) {
        Ok(midi_out) => {
            for port in midi_out.ports() {
                let name = midi_out
                    .port_name(&port)
                    .unwrap_or_else(|_| "MIDI Output".into());
                let id = unique_id(false, &name, &mut seen);
                ports.push(PortInfo {
                    id,
                    input: false,
                    manufacturer: None,
                    name: Some(name),
                    version: None,
                });
            }
        }
        Err(err) => LIST_WARNING.call_once(|| {
            eprintln!("[w3cos] warning: MIDI output enumeration failed: {err}");
        }),
    }
    ports
}

#[cfg(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
))]
fn nth_named_input(
    midi_in: &midir::MidiInput,
    name: &str,
    index: usize,
) -> Option<midir::MidiInputPort> {
    let mut seen = 0usize;
    for port in midi_in.ports() {
        let port_name = midi_in.port_name(&port).unwrap_or_default();
        if port_name == name {
            seen += 1;
            if seen == index {
                return Some(port);
            }
        }
    }
    None
}

#[cfg(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
))]
fn nth_named_output(
    midi_out: &midir::MidiOutput,
    name: &str,
    index: usize,
) -> Option<midir::MidiOutputPort> {
    let mut seen = 0usize;
    for port in midi_out.ports() {
        let port_name = midi_out.port_name(&port).unwrap_or_default();
        if port_name == name {
            seen += 1;
            if seen == index {
                return Some(port);
            }
        }
    }
    None
}

#[cfg(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
))]
fn native_open_input(id: &str) -> Result<(), String> {
    use midir::MidiInput;

    let (is_input, name, index) = parse_id(id)?;
    if !is_input {
        return Err("MIDI input id does not name an input port".into());
    }
    close_port(id);
    let (ready_tx, ready_rx) = mpsc::channel();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_thread = Arc::clone(&stop);
    let port_id = id.to_string();
    let join = thread::Builder::new()
        .name("w3cos-midi-in".into())
        .spawn(move || {
            let opened = (|| {
                let midi_in = MidiInput::new(&client_name("i")).map_err(|err| err.to_string())?;
                let port = nth_named_input(&midi_in, &name, index)
                    .ok_or_else(|| format!("MIDI input {name} is not connected"))?;
                midi_in
                    .connect(
                        &port,
                        "w3cos",
                        move |_stamp, message, _| {
                            lock(&shared().incoming).push_back((port_id.clone(), message.to_vec()));
                        },
                        (),
                    )
                    .map_err(|err| err.to_string())
            })();
            match opened {
                Ok(connection) => {
                    let _ = ready_tx.send(Ok(()));
                    loop {
                        if stop_for_thread.load(Ordering::SeqCst) {
                            break;
                        }
                        match cmd_rx.recv_timeout(Duration::from_millis(40)) {
                            Ok(SessionCmd::Close) | Err(RecvTimeoutError::Disconnected) => break,
                            Ok(SessionCmd::Send(_)) | Err(RecvTimeoutError::Timeout) => {}
                        }
                    }
                    drop(connection);
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                }
            }
            let _ = done_tx.send(());
        })
        .map_err(|err| err.to_string())?;
    match ready_rx.recv_timeout(OPEN_WAIT) {
        Ok(Ok(())) => {
            lock(&shared().sessions).insert(
                id.to_string(),
                NativeSession {
                    stop,
                    commands: cmd_tx,
                    done: Mutex::new(Some(done_rx)),
                    join: Some(join),
                },
            );
            Ok(())
        }
        Ok(Err(err)) => {
            drop(join);
            Err(err)
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            drop(join);
            Err("timed out opening MIDI input".into())
        }
    }
}

#[cfg(not(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
)))]
fn native_open_input(_id: &str) -> Result<(), String> {
    Err("Web MIDI has no platform adapter".into())
}

#[cfg(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
))]
fn native_open_output(id: &str) -> Result<(), String> {
    use midir::MidiOutput;

    let (is_input, name, index) = parse_id(id)?;
    if is_input {
        return Err("MIDI output id does not name an output port".into());
    }
    close_port(id);
    let (ready_tx, ready_rx) = mpsc::channel();
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_thread = Arc::clone(&stop);
    let join = thread::Builder::new()
        .name("w3cos-midi-out".into())
        .spawn(move || {
            let opened = (|| {
                let midi_out = MidiOutput::new(&client_name("o")).map_err(|err| err.to_string())?;
                let port = nth_named_output(&midi_out, &name, index)
                    .ok_or_else(|| format!("MIDI output {name} is not connected"))?;
                midi_out
                    .connect(&port, "w3cos")
                    .map_err(|err| err.to_string())
            })();
            match opened {
                Ok(mut connection) => {
                    let _ = ready_tx.send(Ok(()));
                    loop {
                        if stop_for_thread.load(Ordering::SeqCst) {
                            break;
                        }
                        match cmd_rx.recv_timeout(Duration::from_millis(40)) {
                            Ok(SessionCmd::Send(bytes)) => {
                                let _ = connection.send(&bytes);
                            }
                            Ok(SessionCmd::Close) | Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => {}
                        }
                    }
                    drop(connection);
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                }
            }
            let _ = done_tx.send(());
        })
        .map_err(|err| err.to_string())?;
    match ready_rx.recv_timeout(OPEN_WAIT) {
        Ok(Ok(())) => {
            lock(&shared().sessions).insert(
                id.to_string(),
                NativeSession {
                    stop,
                    commands: cmd_tx,
                    done: Mutex::new(Some(done_rx)),
                    join: Some(join),
                },
            );
            Ok(())
        }
        Ok(Err(err)) => {
            drop(join);
            Err(err)
        }
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            drop(join);
            Err("timed out opening MIDI output".into())
        }
    }
}

#[cfg(not(all(
    feature = "web-midi",
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    not(target_env = "ohos")
)))]
fn native_open_output(_id: &str) -> Result<(), String> {
    Err("Web MIDI has no platform adapter".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            reset();
        }
    }

    #[test]
    fn mock_ports_are_listed_and_cleared_without_native_io() {
        let _guard = Guard;
        reset();
        assert!(list_ports().is_empty());
        set_mock_ports(vec![
            PortInfo {
                id: "in:mock".into(),
                input: true,
                manufacturer: Some("W3COS".into()),
                name: Some("Mock In".into()),
                version: Some("1".into()),
            },
            PortInfo {
                id: "out:mock".into(),
                input: false,
                manufacturer: None,
                name: Some("Mock Out".into()),
                version: None,
            },
        ]);
        let ports = list_ports();
        assert_eq!(ports.len(), 2);
        assert!(using_mock());
        open_input("in:mock").unwrap();
        push_input("in:mock", &[0x90, 0x40, 0x40]);
        assert_eq!(
            poll_incoming(),
            vec![("in:mock".into(), vec![0x90, 0x40, 0x40])]
        );
        open_output("out:mock").unwrap();
        send("out:mock", &[0x80, 0x40, 0]).unwrap();
        assert_eq!(
            take_hardware_writes(),
            vec![("out:mock".into(), vec![0x80, 0x40, 0])]
        );
        close_port("out:mock");
        assert!(send("out:mock", &[0x80, 0x40, 0]).is_err());
        clear_mock();
        assert!(list_ports().is_empty());
    }

    #[test]
    fn default_tests_do_not_enable_native_midi() {
        let _guard = Guard;
        reset();
        assert!(
            !device_tests_allowed() || std::env::var("W3COS_MIDI_DEVICE_TESTS").is_ok(),
            "unit tests must keep native MIDI off unless W3COS_MIDI_DEVICE_TESTS=1"
        );
        if std::env::var("W3COS_MIDI_DEVICE_TESTS").ok().as_deref() != Some("1") {
            assert!(list_ports().is_empty());
        }
    }

    #[cfg(all(
        feature = "web-midi",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    ))]
    #[test]
    fn native_enumeration_returns_before_timeout_and_does_not_fabricate() {
        let (tx, rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("w3cos-midi-enum-test".into())
            .spawn(move || {
                let ports = enumerate_native();
                let _ = tx.send(ports);
            })
            .expect("spawn MIDI enumerator");
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(ports) => {
                drop(handle);
                for port in ports {
                    assert!(!port.id.is_empty(), "native MIDI port ids must be real");
                }
            }
            Err(_) => {
                drop(handle);
                panic!("native MIDI enumeration hung (ALSA/CoreMIDI/WinMM)");
            }
        }
    }
}
