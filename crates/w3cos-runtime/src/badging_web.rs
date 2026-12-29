//! Badging API compatibility state and host fallback.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Once;

use w3cos_core::Value;

use crate::badging_host::{self, ApplyKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Flag,
    Number(u64),
}

thread_local! {
    static APP_BADGE: RefCell<Option<Badge>> = const { RefCell::new(None) };
}

fn error(name: &str, message: &str) -> Value {
    Value::object(HashMap::from([
        ("name".into(), Value::string(name)),
        ("message".into(), Value::string(message)),
    ]))
}

fn warn_host_adapter() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: the Badging API updates compatibility state only; \
             displaying a badge on the host application icon requires a platform adapter"
        );
    });
}

fn commit_badge(badge: Option<Badge>) -> Value {
    match badging_host::apply(badge) {
        Ok(ApplyKind::Host) => {
            APP_BADGE.with(|state| *state.borrow_mut() = badge);
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }
        Ok(ApplyKind::Compatibility) => {
            APP_BADGE.with(|state| *state.borrow_mut() = badge);
            warn_host_adapter();
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }
        Err(message) => w3cos_core::promise::reject(vec![error("NotSupportedError", message)]),
    }
}

pub fn set_app_badge_value() -> Value {
    Value::function(|_, args| {
        let number = args
            .first()
            .cloned()
            .unwrap_or(Value::Number(0.0))
            .to_number();
        if !number.is_finite() || number < 0.0 {
            return w3cos_core::promise::reject(vec![error(
                "TypeError",
                "badge contents must be a non-negative finite number",
            )]);
        }
        let badge = if number < 1.0 {
            Badge::Flag
        } else {
            Badge::Number(number.trunc().min(u64::MAX as f64) as u64)
        };
        commit_badge(Some(badge))
    })
}

pub fn clear_app_badge_value() -> Value {
    Value::function(|_, _| commit_badge(None))
}

pub fn current_badge() -> Option<Badge> {
    APP_BADGE.with(|state| *state.borrow())
}

pub fn reset_state() {
    APP_BADGE.with(|state| *state.borrow_mut() = None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn await_settled(promise: Value) -> Result<(), String> {
        let name = Rc::new(RefCell::new(None));
        let name_ok = Rc::clone(&name);
        let name_err = Rc::clone(&name);
        promise.call_method(
            "then",
            vec![Value::function(move |_, _| {
                *name_ok.borrow_mut() = Some(Ok(()));
                Value::Undefined
            })],
        );
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *name_err.borrow_mut() = Some(Err(args
                    .first()
                    .map(|value| value.get_property("name").to_js_string())
                    .unwrap_or_default()));
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        name.borrow()
            .clone()
            .unwrap_or_else(|| Err("unresolved".into()))
    }

    fn restore() {
        badging_host::reset();
        reset_state();
    }

    #[test]
    fn badge_state_and_promise_lifecycle_are_compatible() {
        restore();
        clear_app_badge_value().call(Value::Undefined, vec![]);
        assert_eq!(current_badge(), None);

        let resolved = Rc::new(Cell::new(false));
        let resolved_for_then = Rc::clone(&resolved);
        set_app_badge_value()
            .call(Value::Undefined, vec![Value::Number(7.8)])
            .call_method(
                "then",
                vec![Value::function(move |_, _| {
                    resolved_for_then.set(true);
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        assert!(resolved.get());
        assert_eq!(current_badge(), Some(Badge::Number(7)));

        set_app_badge_value().call(Value::Undefined, vec![]);
        assert_eq!(current_badge(), Some(Badge::Flag));

        let rejected = Rc::new(Cell::new(false));
        let rejected_for_catch = Rc::clone(&rejected);
        set_app_badge_value()
            .call(Value::Undefined, vec![Value::Number(-1.0)])
            .call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    rejected_for_catch
                        .set(args[0].get_property("name").to_js_string() == "TypeError");
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        assert!(rejected.get());

        clear_app_badge_value().call(Value::Undefined, vec![]);
        assert_eq!(current_badge(), None);
        restore();
    }

    #[test]
    fn host_injection_applies_and_clears_without_claiming_a_missing_icon() {
        restore();
        badging_host::install_applied();
        assert!(
            await_settled(set_app_badge_value().call(Value::Undefined, vec![Value::Number(4.0)]))
                .is_ok()
        );
        assert_eq!(current_badge(), Some(Badge::Number(4)));
        assert_eq!(badging_host::recorded(), vec![Some(Badge::Number(4))]);
        assert!(await_settled(clear_app_badge_value().call(Value::Undefined, vec![])).is_ok());
        assert_eq!(current_badge(), None);
        assert_eq!(badging_host::recorded(), vec![Some(Badge::Number(4)), None]);
        restore();
    }

    #[test]
    fn unavailable_host_badge_does_not_report_success_or_mutate_state() {
        restore();
        set_app_badge_value().call(Value::Undefined, vec![Value::Number(2.0)]);
        assert_eq!(current_badge(), Some(Badge::Number(2)));
        badging_host::install_unavailable("host badge was not applied");
        let result =
            await_settled(set_app_badge_value().call(Value::Undefined, vec![Value::Number(8.0)]));
        assert_eq!(result, Err("NotSupportedError".into()));
        assert_eq!(current_badge(), Some(Badge::Number(2)));
        let result = await_settled(clear_app_badge_value().call(Value::Undefined, vec![]));
        assert_eq!(result, Err("NotSupportedError".into()));
        assert_eq!(current_badge(), Some(Badge::Number(2)));
        restore();
    }
}
