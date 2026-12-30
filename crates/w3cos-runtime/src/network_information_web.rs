//! Network Information API with live desktop sampling and host injection.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Once;

use crate::jsdom::realm_function;
use crate::network_information::{
    self, ConnectionType, EffectiveType, OpenResult, Sample, parse_connection_type,
    parse_effective_type, quantize_downlink, quantize_rtt,
};
use w3cos_core::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
struct NetworkState {
    connection_type: ConnectionType,
    effective_type: EffectiveType,
    downlink: f64,
    downlink_max: f64,
    rtt: f64,
    save_data: bool,
}

impl NetworkState {
    const fn static_snapshot() -> Self {
        Self {
            connection_type: ConnectionType::Unknown,
            effective_type: EffectiveType::FourG,
            downlink: 10.0,
            downlink_max: f64::INFINITY,
            rtt: 0.0,
            save_data: false,
        }
    }

    fn from_sample(sample: Sample) -> Self {
        let downlink = sample.downlink.map(quantize_downlink);
        let rtt = sample.rtt.map(quantize_rtt);
        let effective_type = sample.effective_type.or_else(|| match (rtt, downlink) {
            (Some(rtt), Some(downlink)) => Some(
                network_information::effective_type_from_estimates(rtt, downlink),
            ),
            _ => None,
        });
        Self {
            connection_type: sample.connection_type,
            effective_type: effective_type.unwrap_or(EffectiveType::FourG),
            downlink: downlink.unwrap_or(0.0),
            downlink_max: sample.downlink_max.unwrap_or(f64::INFINITY),
            rtt: rtt.unwrap_or(0.0),
            save_data: sample.save_data.unwrap_or(false),
        }
    }
}

thread_local! {
    static NETWORK_INFORMATION_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static NETWORK_INFORMATION: RefCell<Option<Value>> = const { RefCell::new(None) };
    static NETWORK_STATE: RefCell<NetworkState> = const { RefCell::new(NetworkState::static_snapshot()) };
}

pub fn network_information_class() -> Value {
    NETWORK_INFORMATION_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(Value::object(HashMap::from([
                ("name".into(), Value::string("TypeError")),
                (
                    "message".into(),
                    Value::string("Illegal constructor: NetworkInformation"),
                ),
            ])))
        });
        class.set_property("name", Value::string("NetworkInformation"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for property in [
            "type",
            "effectiveType",
            "downlink",
            "downlinkMax",
            "rtt",
            "saveData",
            "onchange",
        ] {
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

pub fn network_information_value() -> Value {
    NETWORK_INFORMATION.with(|slot| {
        if let Some(information) = slot.borrow().clone() {
            return information;
        }
        let information =
            w3cos_core::class::construct(&crate::web_events::event_target_class(), vec![]);
        w3cos_core::class::set_prototype_of(
            &information,
            &network_information_class().get_property("prototype"),
        );
        information.set_property(
            "__w3cos_getter_type",
            Value::function(|_, _| {
                NETWORK_STATE.with(|state| Value::string(state.borrow().connection_type.as_str()))
            }),
        );
        information.set_property(
            "__w3cos_getter_effectiveType",
            Value::function(|_, _| {
                NETWORK_STATE.with(|state| Value::string(state.borrow().effective_type.as_str()))
            }),
        );
        information.set_property(
            "__w3cos_getter_downlink",
            Value::function(|_, _| {
                NETWORK_STATE.with(|state| Value::Number(state.borrow().downlink))
            }),
        );
        information.set_property(
            "__w3cos_getter_downlinkMax",
            Value::function(|_, _| {
                NETWORK_STATE.with(|state| Value::Number(state.borrow().downlink_max))
            }),
        );
        information.set_property(
            "__w3cos_getter_rtt",
            Value::function(|_, _| NETWORK_STATE.with(|state| Value::Number(state.borrow().rtt))),
        );
        information.set_property(
            "__w3cos_getter_saveData",
            Value::function(|_, _| {
                NETWORK_STATE.with(|state| Value::Bool(state.borrow().save_data))
            }),
        );
        information.set_property("onchange", Value::Null);
        match network_information::ensure_sampling() {
            OpenResult::Live => {
                apply_queued_samples(false);
            }
            OpenResult::Missing(_) => warn_static_snapshot(),
            OpenResult::HostOnly => {}
        }
        *slot.borrow_mut() = Some(information.clone());
        information
    })
}

fn warn_static_snapshot() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: navigator.connection exposes a static compatibility snapshot; \
             live connection type, quality estimates and change events require a host \
             network-information adapter"
        );
    });
}

fn dispatch_change(information: &Value) {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_class(),
        vec![Value::string("change")],
    );
    information.call_method("dispatchEvent", vec![event]);
}

fn apply_state(next: NetworkState, dispatch: bool) -> bool {
    let previous = NETWORK_STATE.with(|state| {
        let previous = *state.borrow();
        *state.borrow_mut() = next;
        previous
    });
    if previous == next {
        return false;
    }
    if dispatch {
        NETWORK_INFORMATION.with(|slot| {
            if let Some(information) = slot.borrow().clone() {
                dispatch_change(&information);
            }
        });
    }
    true
}

fn apply_queued_samples(dispatch: bool) -> usize {
    let samples = network_information::take_samples();
    let count = samples.len();
    for sample in samples {
        apply_state(NetworkState::from_sample(sample), dispatch);
    }
    count
}

pub fn reset_realm() {
    NETWORK_INFORMATION_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    NETWORK_INFORMATION.with(|slot| {
        slot.borrow_mut().take();
    });
    NETWORK_STATE.with(|state| *state.borrow_mut() = NetworkState::static_snapshot());
    network_information::reset();
}

pub(crate) fn poll_platform_samples() -> usize {
    apply_queued_samples(true)
}

pub(crate) fn next_sample_deadline() -> Option<std::time::Instant> {
    network_information::next_deadline()
}

/// Name of the live Network Information backend, or `"unavailable"`.
pub fn platform_backend_name() -> &'static str {
    network_information::backend_name()
}

/// Inject a platform connection snapshot. Returns false when the values are
/// not valid Network Information fields.
pub fn update_network_information(
    connection_type: &str,
    effective_type: &str,
    downlink: f64,
    downlink_max: f64,
    rtt: f64,
    save_data: bool,
) -> bool {
    let Some(connection_type) = parse_connection_type(connection_type) else {
        return false;
    };
    let Some(effective_type) = parse_effective_type(effective_type) else {
        return false;
    };
    if !downlink.is_finite() || downlink < 0.0 || !rtt.is_finite() || rtt < 0.0 {
        return false;
    }
    if !downlink_max.is_finite() && !downlink_max.is_infinite() || downlink_max < 0.0 {
        return false;
    }
    let _ = network_information_value();
    apply_state(
        NetworkState {
            connection_type,
            effective_type,
            downlink: quantize_downlink(downlink),
            downlink_max: if downlink_max.is_infinite() {
                f64::INFINITY
            } else {
                downlink_max
            },
            rtt: quantize_rtt(rtt),
            save_data,
        },
        true,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn snapshot_has_standard_identity_and_event_target_shape() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let information = network_information_value();
        assert!(w3cos_core::class::instance_of(
            &information,
            &network_information_class()
        ));
        assert_eq!(information.get_property("type").to_js_string(), "unknown");
        assert_eq!(
            information.get_property("effectiveType").to_js_string(),
            "4g"
        );
        assert_eq!(information.get_property("downlink").to_number(), 10.0);
        assert_eq!(information.get_property("rtt").to_number(), 0.0);
        assert!(!information.get_property("saveData").to_bool());
        assert!(information.get_property("addEventListener").is_function());
        reset_realm();
    }

    #[test]
    fn constructor_and_prototype_are_realm_owned() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let old_class = network_information_class();
        old_class
            .get_property("prototype")
            .set_property("oldRealmMarker", Value::Bool(true));

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let new_class = network_information_class();
        assert!(!old_class.strict_eq(&new_class));
        assert!(
            new_class
                .get_property("prototype")
                .get_property("oldRealmMarker")
                .is_undefined()
        );
        assert!(old_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(w3cos_core::class::instance_of(
            &network_information_value(),
            &new_class
        ));
        reset_realm();
    }

    #[test]
    fn host_updates_getters_and_dispatches_change() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let information = network_information_value();
        let changes = Rc::new(Cell::new(0));
        let changes_for_listener = Rc::clone(&changes);
        information.call_method(
            "addEventListener",
            vec![
                Value::string("change"),
                Value::function(move |_, _| {
                    changes_for_listener.set(changes_for_listener.get() + 1);
                    Value::Undefined
                }),
            ],
        );
        assert!(update_network_information(
            "wifi", "3g", 0.7, 100.0, 270.0, true,
        ));
        assert_eq!(changes.get(), 1);
        assert_eq!(information.get_property("type").to_js_string(), "wifi");
        assert_eq!(
            information.get_property("effectiveType").to_js_string(),
            "3g"
        );
        assert_eq!(information.get_property("downlink").to_number(), 0.7);
        assert_eq!(information.get_property("downlinkMax").to_number(), 100.0);
        assert_eq!(information.get_property("rtt").to_number(), 275.0);
        assert!(information.get_property("saveData").to_bool());
        assert!(!update_network_information(
            "dsl", "4g", 1.0, 1.0, 1.0, false
        ));
        assert_eq!(changes.get(), 1);
        reset_realm();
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
    fn fixture_wifi_reaches_navigator_connection() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("proc").join("net")).unwrap();
        std::fs::write(
            dir.path().join("proc").join("net").join("route"),
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
             wlan0\t00000000\t01001EAC\t0003\t0\t0\t0\t00000000\n",
        )
        .unwrap();
        let iface = dir
            .path()
            .join("sys")
            .join("class")
            .join("net")
            .join("wlan0");
        std::fs::create_dir_all(iface.join("wireless")).unwrap();
        std::fs::write(iface.join("type"), "1").unwrap();
        std::fs::write(iface.join("operstate"), "up").unwrap();
        std::fs::write(iface.join("speed"), "144").unwrap();
        crate::network_information::set_sys_root(Some(dir.path().to_path_buf()));
        let information = network_information_value();
        assert!(pump_until(|| information
            .get_property("type")
            .to_js_string()
            == "wifi"));
        assert_eq!(information.get_property("downlinkMax").to_number(), 144.0);
        // Live monitoring wakes the window, but does not keep an otherwise idle
        // JavaScript realm (such as a Node worker) alive.
        assert!(next_sample_deadline().is_some());
        assert!(crate::jsdom::next_timer_deadline().is_none());
        assert_eq!(information.get_property("downlink").to_number(), 0.0);
        assert_eq!(
            information.get_property("effectiveType").to_js_string(),
            "4g"
        );
        reset_realm();
    }
}
