//! User-mediated Idle Detection and EyeDropper compatibility APIs.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Once;

use crate::eyedropper_host::ColorPickError;
use crate::jsdom::realm_function;
use w3cos_core::Value;

pub use crate::eyedropper_host::{
    set_eyedropper_aborted, set_eyedropper_color, set_eyedropper_override,
};

thread_local! {
    static IDLE_DETECTOR_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static EYE_DROPPER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static IDLE_PERMISSION: Cell<bool> = const { Cell::new(false) };
    static IDLE_DETECTORS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static EYE_DROPPER_OPEN: Cell<bool> = const { Cell::new(false) };
}

fn error(name: &str, message: &str) -> Value {
    w3cos_core::class::construct(
        &crate::unsupported::dom_exception_class(),
        vec![Value::string(message), Value::string(name)],
    )
}

fn warn_idle() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: IdleDetector requires host idle-time, screen-lock and permission \
             adapters; the default permission is denied"
        );
    });
}

fn idle_start(this: Value, args: Vec<Value>) -> Value {
    let options = args.first().cloned().unwrap_or(Value::Undefined);
    let threshold = options.get_property("threshold");
    if !threshold.is_undefined() && threshold.to_number() < 60_000.0 {
        return w3cos_core::promise::reject(vec![error(
            "TypeError",
            "IdleDetector threshold must be at least 60000 milliseconds",
        )]);
    }
    let signal = options.get_property("signal");
    if !signal.is_undefined() && signal.get_property("aborted").to_bool() {
        return w3cos_core::promise::reject(vec![signal.get_property("reason")]);
    }
    if !IDLE_PERMISSION.with(Cell::get) && !crate::capability_gate::is_granted("idle-detection") {
        warn_idle();
        return w3cos_core::promise::reject(vec![error(
            "NotAllowedError",
            "Idle detection permission is not granted",
        )]);
    }
    this.set_property("__w3cos_started", Value::Bool(true));
    let threshold = if threshold.is_undefined() {
        60_000.0
    } else {
        threshold.to_number()
    };
    match crate::platform_host::sample_idle() {
        Ok(sample) => {
            let user_state = if sample.idle_ms as f64 >= threshold {
                "idle"
            } else {
                "active"
            };
            let screen_state = if sample.screen_locked {
                "locked"
            } else {
                "unlocked"
            };
            this.set_property("userState", Value::string(user_state));
            this.set_property("screenState", Value::string(screen_state));
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }
        Err(message) => {
            warn_idle();
            w3cos_core::promise::reject(vec![error("NotSupportedError", &message)])
        }
    }
}

pub fn idle_detector_class() -> Value {
    IDLE_DETECTOR_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, move |this, _| {
            crate::web_events::event_target_class().call(this.clone(), vec![]);
            this.set_property("userState", Value::Null);
            this.set_property("screenState", Value::Null);
            this.set_property("onchange", Value::Null);
            this.set_property(
                "start",
                realm_function(generation, |this, args| idle_start(this, args)),
            );
            IDLE_DETECTORS.with(|detectors| detectors.borrow_mut().push(this));
            Value::Undefined
        });
        class.set_property("name", Value::string("IdleDetector"));
        class.set_property(
            "requestPermission",
            realm_function(generation, |_, _| {
                if !IDLE_PERMISSION.with(Cell::get) {
                    warn_idle();
                }
                w3cos_core::promise::resolve(vec![Value::string(
                    if IDLE_PERMISSION.with(Cell::get) {
                        "granted"
                    } else {
                        "denied"
                    },
                )])
            }),
        );
        let prototype = Value::object(HashMap::from([
            ("constructor".into(), class.clone()),
            ("userState".into(), Value::Null),
            ("screenState".into(), Value::Null),
            ("onchange".into(), Value::Null),
            (
                "start".into(),
                realm_function(generation, |this, args| idle_start(this, args)),
            ),
        ]));
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_target_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn eye_dropper_class() -> Value {
    EYE_DROPPER_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let open = realm_function(generation, |_, args| eye_dropper_open(args));
        let open_for_instance = open.clone();
        let class = realm_function(generation, move |this, _| {
            this.set_property("open", open_for_instance.clone());
            Value::Undefined
        });
        class.set_property("name", Value::string("EyeDropper"));
        let prototype = Value::object(HashMap::from([
            ("constructor".into(), class.clone()),
            ("open".into(), open),
        ]));
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn eye_dropper_open(args: Vec<Value>) -> Value {
    let signal = args
        .first()
        .cloned()
        .unwrap_or(Value::Undefined)
        .get_property("signal");
    if !signal.is_undefined() && signal.get_property("aborted").to_bool() {
        return w3cos_core::promise::reject(vec![signal.get_property("reason")]);
    }
    if EYE_DROPPER_OPEN.with(Cell::get) {
        return w3cos_core::promise::reject(vec![error(
            "InvalidStateError",
            "EyeDropper.open is already in progress",
        )]);
    }
    EYE_DROPPER_OPEN.with(|open| open.set(true));
    let result = crate::eyedropper_host::pick_screen_color();
    EYE_DROPPER_OPEN.with(|open| open.set(false));
    match result {
        Ok(hex) => {
            let selection = Value::object(HashMap::from([("sRGBHex".into(), Value::string(&hex))]));
            w3cos_core::promise::resolve(vec![selection])
        }
        Err(ColorPickError::Aborted) => w3cos_core::promise::reject(vec![error(
            "AbortError",
            "the EyeDropper was dismissed; no color was chosen",
        )]),
        Err(ColorPickError::Unsupported(message)) => {
            static WARNING: Once = Once::new();
            WARNING.call_once(|| {
                eprintln!(
                    "[w3cos] warning: EyeDropper.open requires a host screen-color sampler \
                     ({})",
                    crate::eyedropper_host::backend_name()
                );
            });
            w3cos_core::promise::reject(vec![error("NotSupportedError", message)])
        }
    }
}

pub fn reset_realm() {
    IDLE_DETECTOR_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    EYE_DROPPER_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    IDLE_DETECTORS.with(|detectors| detectors.borrow_mut().clear());
    EYE_DROPPER_OPEN.with(|open| open.set(false));
    crate::eyedropper_host::reset();
}

pub fn set_idle_permission(granted: bool) {
    IDLE_PERMISSION.with(|permission| permission.set(granted));
    if granted {
        crate::capability_gate::grant("idle-detection");
    } else {
        crate::capability_gate::deny("idle-detection");
    }
}

pub fn update_idle_state(user_state: &str, screen_state: &str) {
    let user_state = if user_state == "idle" {
        "idle"
    } else {
        "active"
    };
    let screen_state = if screen_state == "locked" {
        "locked"
    } else {
        "unlocked"
    };
    IDLE_DETECTORS.with(|detectors| {
        for detector in detectors.borrow().iter() {
            let started = detector.get_property("__w3cos_started").to_bool();
            if detector.get_property("userState").is_null() && !started {
                continue;
            }
            detector.set_property("userState", Value::string(user_state));
            detector.set_property("screenState", Value::string(screen_state));
            let event = w3cos_core::class::construct(
                &crate::web_events::event_class(),
                vec![Value::string("change")],
            );
            detector.call_method("dispatchEvent", vec![event]);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn idle_detector_permission_and_host_updates_are_explicit() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        set_idle_permission(false);
        let detector = w3cos_core::class::construct(&idle_detector_class(), vec![]);
        let log = Rc::new(RefCell::new(Vec::new()));
        let log_for_permission = Rc::clone(&log);
        idle_detector_class()
            .call_method("requestPermission", vec![])
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    log_for_permission.borrow_mut().push(args[0].to_js_string());
                    Value::Undefined
                })],
            );
        let log_for_start = Rc::clone(&log);
        detector.call_method("start", vec![]).call_method(
            "catch",
            vec![Value::function(move |_, args| {
                log_for_start
                    .borrow_mut()
                    .push(args[0].get_property("name").to_js_string());
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        assert_eq!(&*log.borrow(), &["denied", "NotAllowedError"]);

        set_idle_permission(true);
        detector.call_method("start", vec![]);
        crate::jsdom::drain_microtasks();
        update_idle_state("idle", "locked");
        assert_eq!(detector.get_property("userState"), Value::string("idle"));
        assert_eq!(
            detector.get_property("screenState"),
            Value::string("locked")
        );
        set_idle_permission(false);
        reset_realm();
    }

    fn await_open(args: Vec<Value>) -> Result<String, String> {
        let ok = Rc::new(RefCell::new(None));
        let err = Rc::new(RefCell::new(None));
        let ok_for_then = Rc::clone(&ok);
        let err_for_catch = Rc::clone(&err);
        let promise =
            w3cos_core::class::construct(&eye_dropper_class(), vec![]).call_method("open", args);
        promise.call_method(
            "then",
            vec![Value::function(move |_, args| {
                *ok_for_then.borrow_mut() = args
                    .first()
                    .map(|value| value.get_property("sRGBHex").to_js_string());
                Value::Undefined
            })],
        );
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *err_for_catch.borrow_mut() = args.first().map(|value| {
                    let name = value.get_property("name").to_js_string();
                    if name.is_empty() || name == "undefined" {
                        value.to_js_string()
                    } else {
                        name
                    }
                });
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        if let Some(name) = err.borrow().clone() {
            return Err(name);
        }
        ok.borrow().clone().ok_or_else(|| "unresolved".to_string())
    }

    #[test]
    fn eye_dropper_rejects_without_host_sampler() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        assert_eq!(await_open(vec![]).unwrap_err(), "NotSupportedError");
        reset_realm();
    }

    #[test]
    fn eye_dropper_host_injection_resolves_srgb_hex_and_abort() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        set_eyedropper_color(Some("#Cc33AA"));
        assert_eq!(await_open(vec![]).unwrap(), "#cc33aa");
        set_eyedropper_aborted(true);
        assert_eq!(await_open(vec![]).unwrap_err(), "AbortError");
        set_eyedropper_color(Some("not-a-color"));
        assert_eq!(await_open(vec![]).unwrap_err(), "NotSupportedError");
        reset_realm();
    }

    #[test]
    fn eye_dropper_pre_aborted_signal_rejects_without_sampling() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        set_eyedropper_color(Some("#112233"));
        let controller =
            w3cos_core::class::construct(&crate::fetch::abort_controller_class(), vec![]);
        controller.call_method("abort", vec![]);
        let signal = controller.get_property("signal");
        let options = Value::object(HashMap::from([("signal".into(), signal)]));
        assert_eq!(await_open(vec![options]).unwrap_err(), "AbortError");
        reset_realm();
    }

    #[test]
    fn host_updates_and_entry_points_are_realm_owned() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        set_idle_permission(true);
        let old_idle_class = idle_detector_class();
        let old_eye_class = eye_dropper_class();
        let detector = w3cos_core::class::construct(&old_idle_class, vec![]);
        detector.call_method("start", vec![]);
        crate::jsdom::drain_microtasks();
        let user_state = detector.get_property("userState").to_js_string();
        let screen_state = detector.get_property("screenState").to_js_string();
        assert!(
            matches!(user_state.as_str(), "idle" | "active" | "null"),
            "sampled user state: {user_state}"
        );
        assert!(
            matches!(screen_state.as_str(), "locked" | "unlocked" | "null"),
            "sampled screen state: {screen_state}"
        );

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let new_idle_class = idle_detector_class();
        let new_eye_class = eye_dropper_class();
        assert!(!old_idle_class.strict_eq(&new_idle_class));
        assert!(!old_eye_class.strict_eq(&new_eye_class));
        assert!(old_idle_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(old_eye_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(detector.call_method("start", vec![]).is_undefined());
        let fresh = w3cos_core::class::construct(&new_idle_class, vec![]);
        update_idle_state("idle", "locked");
        assert_eq!(fresh.get_property("userState").to_js_string(), "null");
        assert_eq!(fresh.get_property("screenState").to_js_string(), "null");
        set_idle_permission(false);
        reset_realm();
    }
}
