//! Web MIDI API with host-injectable ports and a desktop hardware adapter.
//!
//! `navigator.requestMIDIAccess` requires an explicit `midi` grant.
//! `options.sysex === true` additionally requires `midi-sysex`. System
//! exclusive bytes (`0xF0`..=`0xF7`) are blocked until that grant exists.
//! Desktop builds with `web-midi` discover real ALSA / CoreMIDI / WinMM
//! ports through [`crate::midi_adapter`]. Host [`update_midi_port`] injection
//! still supplies deterministic test ports and is never overwritten by an
//! empty hardware list.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Once;
use std::time::{Duration, Instant};

use crate::midi_adapter::{self, PortInfo};
use w3cos_core::Value;

const PERMISSION_MIDI: &str = "midi";
const PERMISSION_SYSEX: &str = "midi-sysex";
const HOTPLUG_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiPortKind {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PortSource {
    Host,
    Platform,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiPortState {
    pub id: String,
    pub kind: MidiPortKind,
    pub manufacturer: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub connected: bool,
}

struct PortEntry {
    object: Value,
    source: PortSource,
    kind: MidiPortKind,
}

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    static PORTS: RefCell<HashMap<String, PortEntry>> = RefCell::new(HashMap::new());
    static ACCESS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static SENT_MESSAGES: RefCell<Vec<(String, Vec<u8>, f64)>> = const { RefCell::new(Vec::new()) };
    static SYSEX: Cell<bool> = const { Cell::new(false) };
    static LAST_HOTPLUG: Cell<Option<Instant>> = const { Cell::new(None) };
    static POLLING: Cell<bool> = const { Cell::new(false) };
}

fn error(name: &str, message: &str) -> Value {
    Value::object(HashMap::from([
        ("name".into(), Value::string(name)),
        ("message".into(), Value::string(message)),
    ]))
}

fn dom_error(name: &str, message: &str) -> Value {
    w3cos_core::web::dom_exception_instance(message, name)
}

fn illegal_class(name: &'static str, parent: Option<Value>) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let class = Value::function(move |_, _| {
            w3cos_core::throw_value(error("TypeError", &format!("Illegal constructor: {name}")))
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        if let Some(parent) = parent {
            w3cos_core::class::set_prototype_of(&prototype, &parent.get_property("prototype"));
        }
        class.set_property("prototype", prototype);
        classes.borrow_mut().insert(name.into(), class.clone());
        class
    })
}

fn class_with_members(name: &'static str, parent: Option<Value>, members: &[&str]) -> Value {
    let class = illegal_class(name, parent);
    let prototype = class.get_property("prototype");
    for member in members {
        prototype.set_property(member, Value::Undefined);
    }
    class
}

pub fn midi_access_class() -> Value {
    class_with_members(
        "MIDIAccess",
        Some(crate::web_events::event_target_class()),
        &["inputs", "onstatechange", "outputs", "sysexEnabled"],
    )
}

pub fn midi_port_class() -> Value {
    class_with_members(
        "MIDIPort",
        Some(crate::web_events::event_target_class()),
        &[
            "close",
            "connection",
            "id",
            "manufacturer",
            "name",
            "onstatechange",
            "open",
            "state",
            "type",
            "version",
        ],
    )
}

pub fn midi_input_class() -> Value {
    class_with_members("MIDIInput", Some(midi_port_class()), &["onmidimessage"])
}

pub fn midi_output_class() -> Value {
    class_with_members("MIDIOutput", Some(midi_port_class()), &["send"])
}

pub fn midi_input_map_class() -> Value {
    class_with_members(
        "MIDIInputMap",
        None,
        &["entries", "forEach", "get", "has", "keys", "size", "values"],
    )
}

pub fn midi_output_map_class() -> Value {
    class_with_members(
        "MIDIOutputMap",
        None,
        &["entries", "forEach", "get", "has", "keys", "size", "values"],
    )
}

fn event_class(name: &'static str, field: &'static str) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let class = Value::function(move |this, args| {
            crate::web_events::event_class().call(this.clone(), args.clone());
            let init = args.get(1).cloned().unwrap_or(Value::Undefined);
            this.set_property(field, init.get_property(field));
            Value::Undefined
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property(field, Value::Undefined);
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        classes.borrow_mut().insert(name.into(), class.clone());
        class
    })
}

pub fn midi_connection_event_class() -> Value {
    event_class("MIDIConnectionEvent", "port")
}

pub fn midi_message_event_class() -> Value {
    event_class("MIDIMessageEvent", "data")
}

fn ports_for(kind: MidiPortKind) -> Vec<(String, Value)> {
    PORTS.with(|ports| {
        ports
            .borrow()
            .iter()
            .filter(|(_, entry)| entry.kind == kind)
            .map(|(id, entry)| (id.clone(), entry.object.clone()))
            .collect()
    })
}

fn port_map(kind: MidiPortKind) -> Value {
    let map = Value::object(HashMap::new());
    let class = match kind {
        MidiPortKind::Input => midi_input_map_class(),
        MidiPortKind::Output => midi_output_map_class(),
    };
    w3cos_core::class::set_prototype_of(&map, &class.get_property("prototype"));
    map.set_property(
        "__w3cos_getter_size",
        Value::function(move |_, _| Value::Number(ports_for(kind).len() as f64)),
    );
    map.set_property(
        "get",
        Value::function(move |_, args| {
            let id = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_js_string();
            ports_for(kind)
                .into_iter()
                .find_map(|(key, port)| (key == id).then_some(port))
                .unwrap_or(Value::Undefined)
        }),
    );
    map.set_property(
        "has",
        Value::function(move |_, args| {
            let id = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_js_string();
            Value::Bool(ports_for(kind).iter().any(|(key, _)| key == &id))
        }),
    );
    let map_for_each = map.clone();
    map.set_property(
        "forEach",
        Value::function(move |_, args| {
            let callback = args.first().cloned().unwrap_or(Value::Undefined);
            if !callback.is_function() {
                w3cos_core::throw_value(error("TypeError", "MIDI map callback must be callable"));
            }
            let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
            for (key, port) in ports_for(kind) {
                callback.call(
                    this_arg.clone(),
                    vec![port, Value::string(&key), map_for_each.clone()],
                );
            }
            Value::Undefined
        }),
    );
    for (method, entry_index) in [("entries", None), ("keys", Some(0)), ("values", Some(1))] {
        map.set_property(
            method,
            Value::function(move |_, _| {
                let values = ports_for(kind)
                    .into_iter()
                    .map(|(key, port)| match entry_index {
                        Some(0) => Value::string(&key),
                        Some(_) => port,
                        None => Value::array(vec![Value::string(&key), port]),
                    })
                    .collect();
                Value::array(values)
            }),
        );
    }
    map
}

fn access_exists() -> bool {
    ACCESS.with(|slot| slot.borrow().is_some())
}

fn access_value() -> Value {
    ACCESS.with(|slot| {
        if let Some(access) = slot.borrow().clone() {
            return access;
        }
        let access = w3cos_core::class::construct(&crate::web_events::event_target_class(), vec![]);
        w3cos_core::class::set_prototype_of(
            &access,
            &midi_access_class().get_property("prototype"),
        );
        access.set_property("inputs", port_map(MidiPortKind::Input));
        access.set_property("outputs", port_map(MidiPortKind::Output));
        access.set_property("sysexEnabled", Value::Bool(SYSEX.with(Cell::get)));
        access.set_property("onstatechange", Value::Null);
        *slot.borrow_mut() = Some(access.clone());
        access
    })
}

fn warn_if_no_adapter() {
    if midi_adapter::platform_compiled() || midi_adapter::using_mock() {
        return;
    }
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: requestMIDIAccess has no desktop MIDI adapter in this build; \
             enable Cargo feature web-midi (or W3COS_RUNTIME_FEATURES=web-midi) for ALSA, \
             CoreMIDI or WinMM. Host-injected ports still work."
        );
    });
}

pub fn request_midi_access_value() -> Value {
    Value::function(|_, args| {
        let options = args.first().cloned().unwrap_or(Value::Undefined);
        let sysex = options.get_property("sysex").to_bool();
        if let Some(rejected) = crate::capability_gate::reject_unless_granted(PERMISSION_MIDI) {
            return rejected;
        }
        if sysex && !crate::capability_gate::is_granted(PERMISSION_SYSEX) {
            return w3cos_core::promise::reject(vec![dom_error(
                "SecurityError",
                "system-exclusive MIDI access is not granted",
            )]);
        }
        if sysex {
            SYSEX.with(|flag| flag.set(true));
        }
        warn_if_no_adapter();
        sync_platform_ports(true);
        let access = access_value();
        if sysex {
            access.set_property("sysexEnabled", Value::Bool(true));
        }
        w3cos_core::promise::resolve(vec![access])
    })
}

fn nullable_string(value: &Option<String>) -> Value {
    value.as_deref().map(Value::string).unwrap_or(Value::Null)
}

fn parse_bytes(value: &Value) -> Result<Vec<u8>, Value> {
    let length = value.get_property("length").to_u32();
    let mut bytes = Vec::with_capacity(length as usize);
    for index in 0..length {
        let number = value.get_property(&index.to_string()).to_number();
        if !number.is_finite() || number.fract() != 0.0 || !(0.0..=255.0).contains(&number) {
            return Err(error(
                "TypeError",
                "MIDI message data must contain byte values from 0 through 255",
            ));
        }
        bytes.push(number as u8);
    }
    Ok(bytes)
}

pub fn contains_sysex(bytes: &[u8]) -> bool {
    bytes.iter().any(|byte| (0xF0..=0xF7).contains(byte))
}

fn sysex_enabled() -> bool {
    SYSEX.with(Cell::get)
}

fn port_source(id: &str) -> Option<PortSource> {
    PORTS.with(|ports| ports.borrow().get(id).map(|entry| entry.source))
}

fn port_object(id: &str) -> Option<Value> {
    PORTS.with(|ports| ports.borrow().get(id).map(|entry| entry.object.clone()))
}

fn open_port_object(port: &Value) -> Result<(), Value> {
    let state = port.get_property("state").to_js_string();
    let id = port.get_property("id").to_js_string();
    let kind = port.get_property("type").to_js_string();
    if state == "disconnected" {
        port.set_property("connection", Value::string("pending"));
        return Ok(());
    }
    if port.get_property("connection").to_js_string() == "open" {
        return Ok(());
    }
    if port_source(&id) == Some(PortSource::Platform) {
        let result = if kind == "input" {
            midi_adapter::open_input(&id)
        } else {
            midi_adapter::open_output(&id)
        };
        if let Err(message) = result {
            return Err(dom_error("InvalidStateError", &message));
        }
    }
    port.set_property("connection", Value::string("open"));
    Ok(())
}

fn close_port_object(port: &Value) {
    let id = port.get_property("id").to_js_string();
    if port_source(&id) == Some(PortSource::Platform) {
        midi_adapter::close_port(&id);
    }
    port.set_property("connection", Value::string("closed"));
}

fn port_value(state: &MidiPortState, _source: PortSource) -> Value {
    let port = w3cos_core::class::construct(&crate::web_events::event_target_class(), vec![]);
    let class = match state.kind {
        MidiPortKind::Input => midi_input_class(),
        MidiPortKind::Output => midi_output_class(),
    };
    w3cos_core::class::set_prototype_of(&port, &class.get_property("prototype"));
    port.set_property("id", Value::string(&state.id));
    port.set_property(
        "type",
        Value::string(match state.kind {
            MidiPortKind::Input => "input",
            MidiPortKind::Output => "output",
        }),
    );
    port.set_property("manufacturer", nullable_string(&state.manufacturer));
    port.set_property("name", nullable_string(&state.name));
    port.set_property("version", nullable_string(&state.version));
    port.set_property(
        "state",
        Value::string(if state.connected {
            "connected"
        } else {
            "disconnected"
        }),
    );
    port.set_property("connection", Value::string("closed"));
    port.set_property("onstatechange", Value::Null);
    if state.kind == MidiPortKind::Input {
        port.set_property("onmidimessage", Value::Null);
    }
    let port_for_open = port.clone();
    port.set_property(
        "open",
        Value::function(move |_, _| {
            if let Err(error) = open_port_object(&port_for_open) {
                return w3cos_core::promise::reject(vec![error]);
            }
            dispatch_connection_event(port_for_open.clone());
            w3cos_core::promise::resolve(vec![port_for_open.clone()])
        }),
    );
    let port_for_close = port.clone();
    port.set_property(
        "close",
        Value::function(move |_, _| {
            close_port_object(&port_for_close);
            dispatch_connection_event(port_for_close.clone());
            w3cos_core::promise::resolve(vec![port_for_close.clone()])
        }),
    );
    if state.kind == MidiPortKind::Output {
        let id = state.id.clone();
        let port_for_send = port.clone();
        port.set_property(
            "send",
            Value::function(move |_, args| {
                let bytes = match parse_bytes(&args.first().cloned().unwrap_or(Value::Undefined)) {
                    Ok(bytes) => bytes,
                    Err(error) => w3cos_core::throw_value(error),
                };
                if contains_sysex(&bytes) && !sysex_enabled() {
                    w3cos_core::throw_value(dom_error(
                        "InvalidAccessError",
                        "system-exclusive MIDI messages require midi-sysex permission",
                    ));
                }
                let timestamp = args
                    .get(1)
                    .filter(|value| !value.is_undefined())
                    .map(Value::to_number)
                    .unwrap_or(0.0);
                if !timestamp.is_finite() || timestamp < 0.0 {
                    w3cos_core::throw_value(error(
                        "TypeError",
                        "MIDI output timestamp must be a non-negative finite number",
                    ));
                }
                if port_for_send.get_property("state").to_js_string() == "disconnected" {
                    w3cos_core::throw_value(dom_error(
                        "InvalidStateError",
                        "MIDI output is disconnected",
                    ));
                }
                if let Err(error) = open_port_object(&port_for_send) {
                    w3cos_core::throw_value(error);
                }
                SENT_MESSAGES.with(|messages| {
                    messages
                        .borrow_mut()
                        .push((id.clone(), bytes.clone(), timestamp));
                });
                if port_source(&id) == Some(PortSource::Platform)
                    && let Err(message) = midi_adapter::send(&id, &bytes)
                {
                    w3cos_core::throw_value(dom_error("InvalidStateError", &message));
                }
                Value::Undefined
            }),
        );
    }
    port
}

fn dispatch_connection_event(port: Value) {
    let event = w3cos_core::class::construct(
        &midi_connection_event_class(),
        vec![
            Value::string("statechange"),
            Value::object(HashMap::from([("port".into(), port.clone())])),
        ],
    );
    event.set_property("isTrusted", Value::Bool(true));
    port.call_method("dispatchEvent", vec![event.clone()]);
    if let Some(access) = ACCESS.with(|slot| slot.borrow().clone()) {
        access.call_method("dispatchEvent", vec![event]);
    }
}

fn upsert_port(state: MidiPortState, source: PortSource, announce: bool) -> bool {
    let (existing, previous_connected) = PORTS.with(|ports| {
        let ports = ports.borrow();
        match ports.get(&state.id) {
            Some(entry) => (
                Some(entry.object.clone()),
                entry.object.get_property("state").to_js_string() == "connected",
            ),
            None => (None, false),
        }
    });
    let is_new = existing.is_none();
    let port = existing.unwrap_or_else(|| port_value(&state, source));
    port.set_property(
        "state",
        Value::string(if state.connected {
            "connected"
        } else {
            "disconnected"
        }),
    );
    port.set_property("manufacturer", nullable_string(&state.manufacturer));
    port.set_property("name", nullable_string(&state.name));
    port.set_property("version", nullable_string(&state.version));
    if !state.connected {
        let connection = port.get_property("connection").to_js_string();
        if connection == "open" {
            if source == PortSource::Platform {
                midi_adapter::close_port(&state.id);
            }
            port.set_property("connection", Value::string("pending"));
        }
    } else if port.get_property("connection").to_js_string() == "pending" {
        port.set_property("connection", Value::string("open"));
        if source == PortSource::Platform {
            let _ = if state.kind == MidiPortKind::Input {
                midi_adapter::open_input(&state.id)
            } else {
                midi_adapter::open_output(&state.id)
            };
        }
    }
    PORTS.with(|ports| {
        ports.borrow_mut().insert(
            state.id.clone(),
            PortEntry {
                object: port.clone(),
                source,
                kind: state.kind,
            },
        );
    });
    let changed = is_new || previous_connected != state.connected;
    if announce && changed && access_exists() {
        dispatch_connection_event(port);
        true
    } else {
        false
    }
}

/// Insert or update a MIDI port supplied by the platform adapter.
pub fn update_midi_port(state: MidiPortState) {
    upsert_port(state, PortSource::Host, true);
}

/// Deliver one input packet from the platform adapter.
pub fn dispatch_midi_message(port_id: &str, bytes: &[u8]) -> bool {
    if contains_sysex(bytes) && !sysex_enabled() {
        return false;
    }
    let port = port_object(port_id);
    let Some(port) = port else {
        return false;
    };
    if port.get_property("type").to_js_string() != "input"
        || port.get_property("state").to_js_string() != "connected"
    {
        return false;
    }
    let data = w3cos_core::binary::typed_array_value(
        bytes
            .iter()
            .map(|byte| Value::Number(*byte as f64))
            .collect(),
    );
    let event = w3cos_core::class::construct(
        &midi_message_event_class(),
        vec![
            Value::string("midimessage"),
            Value::object(HashMap::from([("data".into(), data)])),
        ],
    );
    event.set_property("isTrusted", Value::Bool(true));
    port.call_method("dispatchEvent", vec![event]);
    true
}

fn hotplug_due(force: bool) -> bool {
    if force || cfg!(test) {
        return true;
    }
    LAST_HOTPLUG.with(|last| {
        last.get()
            .map(|instant| instant.elapsed() >= HOTPLUG_INTERVAL)
            .unwrap_or(true)
    })
}

fn info_to_state(info: PortInfo) -> MidiPortState {
    MidiPortState {
        id: info.id,
        kind: if info.input {
            MidiPortKind::Input
        } else {
            MidiPortKind::Output
        },
        manufacturer: info.manufacturer,
        name: info.name,
        version: info.version,
        connected: true,
    }
}

fn sync_platform_ports(force: bool) -> usize {
    if !hotplug_due(force) {
        return 0;
    }
    LAST_HOTPLUG.with(|last| last.set(Some(Instant::now())));
    let listed = midi_adapter::list_ports();
    let listed_ids: HashSet<String> = listed.iter().map(|port| port.id.clone()).collect();
    let mut events = 0;
    for info in listed {
        if upsert_port(info_to_state(info), PortSource::Platform, true) {
            events += 1;
        }
    }
    let stale: Vec<(String, MidiPortKind)> = PORTS.with(|ports| {
        ports
            .borrow()
            .iter()
            .filter_map(|(id, entry)| {
                if entry.source == PortSource::Platform
                    && !listed_ids.contains(id)
                    && entry.object.get_property("state").to_js_string() == "connected"
                {
                    Some((id.clone(), entry.kind))
                } else {
                    None
                }
            })
            .collect()
    });
    for (id, kind) in stale {
        let state = MidiPortState {
            id,
            kind,
            manufacturer: None,
            name: None,
            version: None,
            connected: false,
        };
        if upsert_port(state, PortSource::Platform, true) {
            events += 1;
        }
    }
    events
}

fn drain_incoming() -> usize {
    let packets = midi_adapter::poll_incoming();
    let mut delivered = 0;
    for (id, bytes) in packets {
        if dispatch_midi_message(&id, &bytes) {
            delivered += 1;
        }
    }
    delivered
}

/// Apply hardware hot-plug and deliver queued input packets. The frame loop
/// calls this from `drain_microtasks`.
pub fn poll_midi() -> usize {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            POLLING.with(|flag| flag.set(false));
        }
    }
    if POLLING.with(Cell::get) {
        return 0;
    }
    POLLING.with(|flag| flag.set(true));
    let _guard = Guard;
    if !access_exists() && !midi_adapter::using_mock() {
        return drain_incoming();
    }
    sync_platform_ports(false) + drain_incoming()
}

pub fn take_sent_messages() -> Vec<(String, Vec<u8>, f64)> {
    SENT_MESSAGES.with(|messages| std::mem::take(&mut *messages.borrow_mut()))
}

pub fn reset() {
    let platform_ids: Vec<String> = PORTS.with(|ports| {
        ports
            .borrow()
            .iter()
            .filter(|(_, entry)| entry.source == PortSource::Platform)
            .map(|(id, _)| id.clone())
            .collect()
    });
    for id in platform_ids {
        midi_adapter::close_port(&id);
    }
    midi_adapter::reset();
    PORTS.with(|ports| ports.borrow_mut().clear());
    ACCESS.with(|access| *access.borrow_mut() = None);
    SENT_MESSAGES.with(|messages| messages.borrow_mut().clear());
    SYSEX.with(|flag| flag.set(false));
    LAST_HOTPLUG.with(|last| last.set(None));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            reset();
            crate::capability_gate::reset();
        }
    }

    fn setup() -> Guard {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        reset();
        Guard
    }

    fn port(id: &str, kind: MidiPortKind) -> MidiPortState {
        MidiPortState {
            id: id.into(),
            kind,
            manufacturer: Some("W3COS".into()),
            name: Some("Virtual MIDI".into()),
            version: Some("1".into()),
            connected: true,
        }
    }

    fn wait_result(promise: Value) -> Result<Value, Value> {
        let ok = Rc::new(RefCell::new(None));
        let err = Rc::new(RefCell::new(None));
        let ok_for_then = Rc::clone(&ok);
        let err_for_catch = Rc::clone(&err);
        promise.call_method(
            "then",
            vec![Value::function(move |_, args| {
                *ok_for_then.borrow_mut() = args.first().cloned();
                Value::Undefined
            })],
        );
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *err_for_catch.borrow_mut() = args.first().cloned();
                Value::Undefined
            })],
        );
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(2) {
            poll_midi();
            crate::jsdom::drain_microtasks();
            if err.borrow().is_some() || ok.borrow().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(error) = err.borrow().clone() {
            return Err(error);
        }
        ok.borrow()
            .clone()
            .ok_or_else(|| error("NetworkError", "MIDI operation timed out"))
    }

    fn error_name(value: &Value) -> String {
        value.get_property("name").to_js_string()
    }

    fn request(sysex: bool) -> Value {
        if sysex {
            request_midi_access_value().call(
                Value::Undefined,
                vec![Value::object(HashMap::from([(
                    "sysex".into(),
                    Value::Bool(true),
                )]))],
            )
        } else {
            request_midi_access_value().call(Value::Undefined, vec![])
        }
    }

    fn mock_ports() {
        midi_adapter::set_mock_ports(vec![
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
                manufacturer: Some("W3COS".into()),
                name: Some("Mock Out".into()),
                version: Some("1".into()),
            },
        ]);
    }

    #[test]
    fn host_ports_messages_and_output_are_standard_shaped() {
        let _guard = setup();
        let access = access_value();
        let changes = Rc::new(RefCell::new(Vec::new()));
        let changes_for_listener = Rc::clone(&changes);
        access.call_method(
            "addEventListener",
            vec![
                Value::string("statechange"),
                Value::function(move |_, args| {
                    changes_for_listener.borrow_mut().push(
                        args[0]
                            .get_property("port")
                            .get_property("id")
                            .to_js_string(),
                    );
                    Value::Undefined
                }),
            ],
        );
        update_midi_port(port("in-1", MidiPortKind::Input));
        update_midi_port(port("out-1", MidiPortKind::Output));
        assert_eq!(&*changes.borrow(), &["in-1", "out-1"]);

        let input = access
            .get_property("inputs")
            .call_method("get", vec![Value::string("in-1")]);
        assert!(w3cos_core::class::instance_of(&input, &midi_input_class()));
        let received = Rc::new(RefCell::new(Vec::new()));
        let received_for_listener = Rc::clone(&received);
        input.call_method(
            "addEventListener",
            vec![
                Value::string("midimessage"),
                Value::function(move |_, args| {
                    let data = args[0].get_property("data");
                    received_for_listener
                        .borrow_mut()
                        .push(data.get_property("1").to_u32());
                    Value::Undefined
                }),
            ],
        );
        assert!(dispatch_midi_message("in-1", &[0x90, 0x40, 0x7f]));
        assert_eq!(&*received.borrow(), &[0x40]);

        let output = access
            .get_property("outputs")
            .call_method("get", vec![Value::string("out-1")]);
        output.call_method(
            "send",
            vec![
                Value::array(vec![
                    Value::Number(0x80 as f64),
                    Value::Number(0x40 as f64),
                    Value::Number(0.0),
                ]),
                Value::Number(12.0),
            ],
        );
        assert_eq!(
            take_sent_messages(),
            vec![("out-1".into(), vec![0x80, 0x40, 0], 12.0)]
        );
    }

    #[test]
    fn midi_permission_denial_is_not_allowed_error() {
        let _guard = setup();
        let denied = wait_result(request(false)).expect_err("midi");
        assert_eq!(error_name(&denied), "NotAllowedError");
        crate::capability_gate::deny(PERMISSION_MIDI);
        let denied = wait_result(request(false)).expect_err("denied");
        assert_eq!(error_name(&denied), "NotAllowedError");
    }

    #[test]
    fn sysex_denial_is_security_error_and_blocks_f0_f7() {
        let _guard = setup();
        crate::capability_gate::grant(PERMISSION_MIDI);
        let denied = wait_result(request(true)).expect_err("sysex");
        assert_eq!(error_name(&denied), "SecurityError");
        let access = wait_result(request(false)).expect("access");
        assert!(!access.get_property("sysexEnabled").to_bool());
        update_midi_port(port("out-1", MidiPortKind::Output));
        let output = access
            .get_property("outputs")
            .call_method("get", vec![Value::string("out-1")]);
        let thrown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            output.call_method(
                "send",
                vec![Value::array(vec![
                    Value::Number(0xF0 as f64),
                    Value::Number(0x01 as f64),
                    Value::Number(0xF7 as f64),
                ])],
            )
        }));
        assert!(thrown.is_err(), "sysex send must throw without midi-sysex");
        update_midi_port(port("in-1", MidiPortKind::Input));
        assert!(!dispatch_midi_message("in-1", &[0xF0, 0x01, 0xF7]));
        assert!(dispatch_midi_message("in-1", &[0x90, 0x40, 0x40]));
    }

    #[test]
    fn sysex_grant_enables_system_exclusive_bytes() {
        let _guard = setup();
        crate::capability_gate::grant(PERMISSION_MIDI);
        crate::capability_gate::grant(PERMISSION_SYSEX);
        let access = wait_result(request(true)).expect("sysex access");
        assert!(access.get_property("sysexEnabled").to_bool());
        update_midi_port(port("out-1", MidiPortKind::Output));
        let output = access
            .get_property("outputs")
            .call_method("get", vec![Value::string("out-1")]);
        output.call_method(
            "send",
            vec![Value::array(vec![
                Value::Number(0xF0 as f64),
                Value::Number(0x7D as f64),
                Value::Number(0xF7 as f64),
            ])],
        );
        assert_eq!(take_sent_messages()[0].1, vec![0xF0, 0x7D, 0xF7]);
        update_midi_port(port("in-1", MidiPortKind::Input));
        assert!(dispatch_midi_message("in-1", &[0xF0, 0x7D, 0xF7]));
    }

    #[test]
    fn granted_access_is_empty_without_devices_or_host_ports() {
        let _guard = setup();
        crate::capability_gate::grant(PERMISSION_MIDI);
        let access = wait_result(request(false)).expect("empty access");
        assert!(w3cos_core::class::instance_of(
            &access,
            &midi_access_class()
        ));
        assert_eq!(
            access
                .get_property("inputs")
                .get_property("size")
                .to_number(),
            0.0
        );
        assert_eq!(
            access
                .get_property("outputs")
                .get_property("size")
                .to_number(),
            0.0
        );
        assert!(!access.get_property("sysexEnabled").to_bool());
    }

    #[test]
    fn mock_discovery_lifecycle_send_and_receive() {
        let _guard = setup();
        crate::capability_gate::grant(PERMISSION_MIDI);
        mock_ports();
        let access = wait_result(request(false)).expect("access");
        assert_eq!(
            access
                .get_property("inputs")
                .get_property("size")
                .to_number(),
            1.0
        );
        assert_eq!(
            access
                .get_property("outputs")
                .get_property("size")
                .to_number(),
            1.0
        );
        let input = access
            .get_property("inputs")
            .call_method("get", vec![Value::string("in:mock")]);
        let output = access
            .get_property("outputs")
            .call_method("get", vec![Value::string("out:mock")]);
        assert!(w3cos_core::class::instance_of(&input, &midi_input_class()));
        assert!(w3cos_core::class::instance_of(
            &output,
            &midi_output_class()
        ));
        wait_result(input.call_method("open", vec![])).expect("open input");
        assert_eq!(input.get_property("connection").to_js_string(), "open");
        let received = Rc::new(RefCell::new(Vec::new()));
        let received_for_listener = Rc::clone(&received);
        input.call_method(
            "addEventListener",
            vec![
                Value::string("midimessage"),
                Value::function(move |_, args| {
                    received_for_listener.borrow_mut().extend(
                        w3cos_core::binary::bytes_of(&args[0].get_property("data"))
                            .unwrap_or_default(),
                    );
                    Value::Undefined
                }),
            ],
        );
        midi_adapter::push_input("in:mock", &[0x90, 0x3C, 0x40]);
        assert!(poll_midi() >= 1);
        assert_eq!(&*received.borrow(), &[0x90, 0x3C, 0x40]);
        output.call_method(
            "send",
            vec![
                Value::array(vec![
                    Value::Number(0x80 as f64),
                    Value::Number(0x3C as f64),
                    Value::Number(0.0),
                ]),
                Value::Number(0.0),
            ],
        );
        assert_eq!(
            midi_adapter::take_hardware_writes(),
            vec![("out:mock".into(), vec![0x80, 0x3C, 0])]
        );
        wait_result(output.call_method("close", vec![])).expect("close output");
        assert_eq!(output.get_property("connection").to_js_string(), "closed");
    }

    #[test]
    fn mock_hotplug_fires_statechange() {
        let _guard = setup();
        crate::capability_gate::grant(PERMISSION_MIDI);
        mock_ports();
        let access = wait_result(request(false)).expect("access");
        let log = Rc::new(RefCell::new(Vec::new()));
        let log_for_listener = Rc::clone(&log);
        access.call_method(
            "addEventListener",
            vec![
                Value::string("statechange"),
                Value::function(move |_, args| {
                    let port = args[0].get_property("port");
                    log_for_listener.borrow_mut().push(format!(
                        "{}:{}",
                        port.get_property("id").to_js_string(),
                        port.get_property("state").to_js_string()
                    ));
                    Value::Undefined
                }),
            ],
        );
        midi_adapter::set_mock_ports(vec![PortInfo {
            id: "out:mock".into(),
            input: false,
            manufacturer: None,
            name: Some("Mock Out".into()),
            version: None,
        }]);
        assert!(poll_midi() >= 1);
        assert!(
            log.borrow()
                .iter()
                .any(|entry| entry == "in:mock:disconnected")
        );
        midi_adapter::set_mock_ports(vec![
            PortInfo {
                id: "in:mock".into(),
                input: true,
                manufacturer: None,
                name: Some("Mock In".into()),
                version: None,
            },
            PortInfo {
                id: "out:mock".into(),
                input: false,
                manufacturer: None,
                name: Some("Mock Out".into()),
                version: None,
            },
        ]);
        assert!(poll_midi() >= 1);
        assert!(
            log.borrow()
                .iter()
                .any(|entry| entry == "in:mock:connected")
        );
        let input = access
            .get_property("inputs")
            .call_method("get", vec![Value::string("in:mock")]);
        assert_eq!(input.get_property("state").to_js_string(), "connected");
    }

    #[test]
    fn feature_gate_matches_the_build() {
        assert_eq!(
            midi_adapter::platform_compiled(),
            cfg!(all(
                feature = "web-midi",
                any(
                    target_os = "macos",
                    target_os = "linux",
                    target_os = "windows"
                ),
                not(target_env = "ohos")
            ))
        );
        if midi_adapter::platform_compiled() {
            assert_ne!(midi_adapter::backend_name(), "none");
        } else {
            assert_eq!(midi_adapter::backend_name(), "none");
        }
    }
}
