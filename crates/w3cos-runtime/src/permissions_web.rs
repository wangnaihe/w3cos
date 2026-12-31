//! Permissions API with live host policy updates and conservative snapshots.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Once;

use crate::jsdom::realm_function;
use crate::permission_policy::{self, OpenResult, PolicyState, Sample};
use w3cos_core::Value;

thread_local! {
    static PERMISSIONS_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static PERMISSION_STATUS_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static LIVE_STATUSES: RefCell<HashMap<String, Vec<Value>>> = RefCell::new(HashMap::new());
    static LAST_OS: RefCell<BTreeMap<String, PolicyState>> = const { RefCell::new(BTreeMap::new()) };
    static INJECTED: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

fn error(name: &str, message: &str) -> Value {
    Value::object(HashMap::from([
        ("name".into(), Value::string(name)),
        ("message".into(), Value::string(message)),
    ]))
}

pub fn permission_status_class() -> Value {
    PERMISSION_STATUS_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(error("TypeError", "Illegal constructor: PermissionStatus"))
        });
        class.set_property("name", Value::string("PermissionStatus"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for property in ["name", "onchange", "state"] {
            prototype.set_property(property, Value::Undefined);
        }
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_target_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn permissions_class() -> Value {
    PERMISSIONS_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(error("TypeError", "Illegal constructor: Permissions"))
        });
        class.set_property("name", Value::string("Permissions"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property("query", Value::Undefined);
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn snapshot_state(name: &str) -> Option<String> {
    match name {
        "notifications" => Some(
            crate::notification_web::notification_class()
                .get_property("permission")
                .to_js_string(),
        ),
        "clipboard-read" | "clipboard-write" => Some("granted".into()),
        "accelerometer" | "gyroscope" | "magnetometer" => Some(
            if crate::orientation_web::permission_granted() {
                "granted"
            } else {
                "prompt"
            }
            .into(),
        ),
        "camera"
        | "microphone"
        | "geolocation"
        | "midi"
        | "midi-sysex"
        | "push"
        | "persistent-storage"
        | "background-sync"
        | "ambient-light-sensor"
        | "screen-wake-lock"
        | "payment-handler"
        | "idle-detection"
        | "storage-access"
        | "top-level-storage-access"
        | "window-management"
        | "local-fonts"
        | "speaker-selection"
        | "direct-sockets"
        | "webnn"
        | "file-system"
        | "battery"
        | "bluetooth"
        | "display-capture"
        | "serial"
        | "hid"
        | "usb"
        | "w3cos-process"
        | "w3cos-global-shortcuts"
        | "w3cos-tray"
        | "w3cos-window-manager"
        | "w3cos-daemon"
        | "w3cos-system"
        | "w3cos-keyring"
        | "w3cos-accessibility" => Some("prompt".into()),
        _ => None,
    }
}

fn runtime_override(name: &str) -> Option<String> {
    match name {
        "camera" => crate::camera::platform_authorization().map(|auth| {
            match auth {
                crate::camera::PlatformAuth::Authorized => "granted",
                crate::camera::PlatformAuth::Denied | crate::camera::PlatformAuth::Restricted => {
                    "denied"
                }
                crate::camera::PlatformAuth::NotDetermined => "prompt",
            }
            .to_string()
        }),
        "geolocation" if crate::geolocation_web::permission_is_denied() => Some("denied".into()),
        _ => None,
    }
}

fn os_state(name: &str) -> Option<PolicyState> {
    LAST_OS.with(|slot| slot.borrow().get(name).copied())
}

fn state_for(name: &str) -> Option<String> {
    if let Some(state) = INJECTED.with(|slot| slot.borrow().get(name).cloned()) {
        return Some(state);
    }
    if let Some(state) = crate::capability_gate::decision(name) {
        return Some(state);
    }
    if let Some(state) = runtime_override(name) {
        return Some(state);
    }
    if let Some(state) = os_state(name) {
        return Some(state.as_str().to_string());
    }
    snapshot_state(name)
}

fn used_live_os(name: &str) -> bool {
    INJECTED.with(|slot| slot.borrow().contains_key(name))
        || crate::capability_gate::decision(name).is_some()
        || runtime_override(name).is_some()
        || os_state(name).is_some()
}

fn warn_snapshot() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: navigator.permissions returns host-aware compatibility \
             snapshots; live operating-system policy change notifications require a \
             platform permission adapter"
        );
    });
}

fn permission_status(name: &str, state: &str) -> Value {
    let status = w3cos_core::class::construct(&crate::web_events::event_target_class(), vec![]);
    w3cos_core::class::set_prototype_of(
        &status,
        &permission_status_class().get_property("prototype"),
    );
    status.set_property("state", Value::string(state));
    status.set_property("name", Value::string(name));
    status.set_property("onchange", Value::Null);
    LIVE_STATUSES.with(|slot| {
        slot.borrow_mut()
            .entry(name.to_string())
            .or_default()
            .push(status.clone());
    });
    status
}

fn dispatch_change(status: &Value) {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_class(),
        vec![Value::string("change")],
    );
    status.call_method("dispatchEvent", vec![event]);
}

fn apply_to_name(name: &str, state: &str, dispatch: bool) -> bool {
    let mut changed = false;
    LIVE_STATUSES.with(|slot| {
        let Some(statuses) = slot.borrow().get(name).cloned() else {
            return;
        };
        for status in statuses {
            if status.get_property("state").to_js_string() == state {
                continue;
            }
            status.set_property("state", Value::string(state));
            changed = true;
            if dispatch {
                dispatch_change(&status);
            }
        }
    });
    changed
}

fn refresh_live_statuses(dispatch: bool) -> usize {
    let names: Vec<String> = LIVE_STATUSES.with(|slot| slot.borrow().keys().cloned().collect());
    let mut changed = 0;
    for name in names {
        let Some(state) = state_for(&name) else {
            continue;
        };
        if apply_to_name(&name, &state, dispatch) {
            changed += 1;
        }
    }
    changed
}

fn apply_os_samples(dispatch: bool) -> usize {
    let samples = permission_policy::take_samples();
    let count = samples.len();
    for sample in samples {
        apply_os_sample(sample);
    }
    if count > 0 {
        refresh_live_statuses(dispatch);
    }
    count
}

fn apply_os_sample(sample: Sample) {
    LAST_OS.with(|slot| *slot.borrow_mut() = sample.states);
}

fn prime_os_samples() -> OpenResult {
    let result = permission_policy::ensure_sampling();
    if result == OpenResult::Live {
        apply_os_samples(false);
    }
    result
}

pub fn permissions_value() -> Value {
    let generation = crate::jsdom::realm_generation();
    let permissions = Value::object(HashMap::new());
    permissions.set_property(
        "query",
        realm_function(generation, |_, args| {
            let descriptor = args.first().cloned().unwrap_or(Value::Undefined);
            if !descriptor.is_object() {
                return w3cos_core::promise::reject(vec![error(
                    "TypeError",
                    "permissions.query requires a permission descriptor",
                )]);
            }
            let mut name = descriptor.get_property("name").to_js_string();
            if name == "midi" && descriptor.get_property("sysex").to_bool() {
                name = "midi-sysex".into();
            }
            let open = prime_os_samples();
            let Some(state) = state_for(&name) else {
                return w3cos_core::promise::reject(vec![error(
                    "TypeError",
                    &format!("unsupported permission name: {name}"),
                )]);
            };
            match open {
                OpenResult::Live if used_live_os(&name) => {}
                OpenResult::HostOnly => {}
                OpenResult::Live | OpenResult::Missing(_) => warn_snapshot(),
            }
            w3cos_core::promise::resolve(vec![permission_status(&name, &state)])
        }),
    );
    w3cos_core::class::set_prototype_of(
        &permissions,
        &permissions_class().get_property("prototype"),
    );
    permissions
}

pub fn reset_realm() {
    PERMISSIONS_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    PERMISSION_STATUS_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    LIVE_STATUSES.with(|slot| slot.borrow_mut().clear());
    LAST_OS.with(|slot| slot.borrow_mut().clear());
    INJECTED.with(|slot| slot.borrow_mut().clear());
    permission_policy::reset();
}

pub(crate) fn poll_platform_samples() -> usize {
    apply_os_samples(true)
}

pub(crate) fn next_sample_deadline() -> Option<std::time::Instant> {
    permission_policy::next_deadline()
}

/// Name of the live Permissions policy backend, or `"unavailable"`.
pub fn platform_backend_name() -> &'static str {
    permission_policy::backend_name()
}

/// Inject a host permission snapshot. Returns false when the name is unknown
/// or the state is not `granted` / `denied` / `prompt`.
pub fn update_permission_state(name: &str, state: &str) -> bool {
    if snapshot_state(name).is_none() {
        return false;
    }
    let Some(_) = permission_policy::parse_policy_state(state) else {
        return false;
    };
    INJECTED.with(|slot| {
        slot.borrow_mut()
            .insert(name.to_string(), state.to_string());
    });
    let _ = permissions_value();
    apply_to_name(name, state, true);
    true
}

/// Re-resolve live `PermissionStatus` objects after an in-process host
/// decision changes (capability gate, camera authorization, geolocation
/// denial, orientation consent).
pub(crate) fn refresh_named(names: &[&str]) {
    for name in names {
        let Some(state) = state_for(name) else {
            continue;
        };
        apply_to_name(name, &state, true);
    }
}

pub(crate) fn host_decision_changed(name: &str) {
    refresh_named(&[name]);
}

pub(crate) fn refresh_all_live() {
    let _ = refresh_live_statuses(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    fn query(permissions: &Value, name: &str) -> Value {
        let status_slot = Rc::new(RefCell::new(Value::Undefined));
        let status_for_then = Rc::clone(&status_slot);
        permissions
            .call_method(
                "query",
                vec![Value::object(HashMap::from([(
                    "name".into(),
                    Value::string(name),
                )]))],
            )
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    *status_for_then.borrow_mut() = args[0].clone();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        status_slot.borrow().clone()
    }

    fn listen_changes(status: &Value) -> Rc<Cell<u32>> {
        let changes = Rc::new(Cell::new(0));
        let changes_for_listener = Rc::clone(&changes);
        status.call_method(
            "addEventListener",
            vec![
                Value::string("change"),
                Value::function(move |_, _| {
                    changes_for_listener.set(changes_for_listener.get() + 1);
                    Value::Undefined
                }),
            ],
        );
        changes
    }

    fn pump_until(mut ready: impl FnMut() -> bool) -> bool {
        for _ in 0..40 {
            crate::jsdom::drain_microtasks();
            if ready() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        false
    }

    #[test]
    fn query_returns_event_target_status_and_rejects_unknown_names() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let permissions = permissions_value();
        let status = query(&permissions, "geolocation");
        assert!(w3cos_core::class::instance_of(
            &status,
            &permission_status_class()
        ));
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        assert!(status.get_property("addEventListener").is_function());

        let error_name = Rc::new(RefCell::new(String::new()));
        let error_name_for_catch = Rc::clone(&error_name);
        permissions
            .call_method(
                "query",
                vec![Value::object(HashMap::from([(
                    "name".into(),
                    Value::string("unknown-capability"),
                )]))],
            )
            .call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    *error_name_for_catch.borrow_mut() =
                        args[0].get_property("name").to_js_string();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(&*error_name.borrow(), "TypeError");
        reset_realm();
        crate::capability_gate::reset();
    }

    #[test]
    fn classes_and_queries_are_realm_owned() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let old_permissions = permissions_value();
        let old_class = permissions_class();
        old_class
            .get_property("prototype")
            .set_property("oldRealmMarker", Value::Bool(true));

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let new_permissions = permissions_value();
        let new_class = permissions_class();
        assert!(!old_class.strict_eq(&new_class));
        assert!(
            new_class
                .get_property("prototype")
                .get_property("oldRealmMarker")
                .is_undefined()
        );
        assert!(
            old_permissions
                .call_method(
                    "query",
                    vec![Value::object(HashMap::from([(
                        "name".into(),
                        Value::string("geolocation"),
                    )]))],
                )
                .is_undefined()
        );
        assert!(old_class.call(Value::Undefined, vec![]).is_undefined());

        let state = query(&new_permissions, "geolocation");
        assert_eq!(state.get_property("state").to_js_string(), "prompt");
        reset_realm();
        crate::capability_gate::reset();
    }

    #[test]
    fn host_only_and_unchanged_policy_keep_the_snapshot() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        if std::env::var_os("W3COS_PERMISSIONS_DEVICE_TESTS").is_some() {
            eprintln!(
                "skipping host-only snapshot assertion because W3COS_PERMISSIONS_DEVICE_TESTS is set"
            );
            reset_realm();
            return;
        }
        let permissions = permissions_value();
        let status = query(&permissions, "camera");
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        let changes = listen_changes(&status);
        crate::jsdom::drain_microtasks();
        assert_eq!(poll_platform_samples(), 0);
        assert_eq!(changes.get(), 0);
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        assert_eq!(
            query(&permissions, "clipboard-write")
                .get_property("state")
                .to_js_string(),
            "granted"
        );
        reset_realm();
        crate::capability_gate::reset();
    }

    #[test]
    fn host_injection_updates_state_and_dispatches_change() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let permissions = permissions_value();
        let status = query(&permissions, "camera");
        let changes = listen_changes(&status);
        assert!(update_permission_state("camera", "denied"));
        assert_eq!(changes.get(), 1);
        assert_eq!(status.get_property("state").to_js_string(), "denied");
        assert!(update_permission_state("camera", "denied"));
        assert_eq!(changes.get(), 1);
        assert!(!update_permission_state("camera", "maybe"));
        assert!(!update_permission_state("unknown-capability", "granted"));
        assert_eq!(changes.get(), 1);
        reset_realm();
        crate::capability_gate::reset();
    }

    #[test]
    fn capability_gate_grant_fires_change_and_does_not_invent_a_grant() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let permissions = permissions_value();
        let status = query(&permissions, "microphone");
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        let changes = listen_changes(&status);
        crate::capability_gate::grant("microphone");
        assert_eq!(status.get_property("state").to_js_string(), "granted");
        assert_eq!(changes.get(), 1);
        crate::capability_gate::reset();
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        assert_eq!(changes.get(), 2);
        reset_realm();
        crate::capability_gate::reset();
    }

    #[test]
    fn fixture_policy_change_reaches_permission_status() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("geolocation"), "prompt").unwrap();
        permission_policy::set_policy_root(Some(dir.path().to_path_buf()));
        let permissions = permissions_value();
        let status = query(&permissions, "geolocation");
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        let changes = listen_changes(&status);
        std::fs::write(dir.path().join("geolocation"), "denied").unwrap();
        assert!(pump_until(|| {
            poll_platform_samples();
            status.get_property("state").to_js_string() == "denied"
        }));
        assert!(changes.get() >= 1);
        assert_eq!(status.get_property("state").to_js_string(), "denied");
        crate::jsdom::drain_microtasks();
        let before = changes.get();
        poll_platform_samples();
        assert_eq!(changes.get(), before);
        reset_realm();
        crate::capability_gate::reset();
    }

    #[test]
    fn fixture_never_reports_granted_from_an_unread_policy() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("camera"), "prompt").unwrap();
        permission_policy::set_policy_root(Some(dir.path().to_path_buf()));
        let status = query(&permissions_value(), "camera");
        assert_ne!(status.get_property("state").to_js_string(), "granted");
        assert_eq!(status.get_property("state").to_js_string(), "prompt");
        reset_realm();
        crate::capability_gate::reset();
    }
}
