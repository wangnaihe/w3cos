//! Storage Manager API backed by the desktop storage adapter.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::jsdom::realm_function;
use crate::storage_manager::{self, Estimate};
use w3cos_core::Value;

thread_local! {
    static STORAGE_MANAGER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

fn error(name: &str, message: &str) -> Value {
    if name == "TypeError" {
        w3cos_core::error_instance("TypeError", vec![Value::string(message)])
    } else {
        w3cos_core::web::dom_exception_instance(message, name)
    }
}

fn estimate_record(estimate: Estimate) -> Value {
    Value::object(HashMap::from([
        ("usage".into(), Value::Number(estimate.usage as f64)),
        ("quota".into(), Value::Number(estimate.quota as f64)),
        (
            "usageDetails".into(),
            Value::object(HashMap::from([
                (
                    "indexedDB".into(),
                    Value::Number(estimate.indexed_db as f64),
                ),
                (
                    "fileSystem".into(),
                    Value::Number(estimate.file_system as f64),
                ),
            ])),
        ),
    ]))
}

pub fn storage_manager_class() -> Value {
    STORAGE_MANAGER_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(error("TypeError", "Illegal constructor: StorageManager"))
        });
        class.set_property("name", Value::string("StorageManager"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for method in ["estimate", "getDirectory", "persist", "persisted"] {
            prototype.set_property(method, realm_function(generation, |_, _| Value::Undefined));
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn storage_manager_value() -> Value {
    let generation = crate::jsdom::realm_generation();
    let manager = Value::object(HashMap::new());
    w3cos_core::class::set_prototype_of(
        &manager,
        &storage_manager_class().get_property("prototype"),
    );
    manager.set_property(
        "estimate",
        realm_function(generation, |_, _| match storage_manager::estimate() {
            Ok(estimate) => w3cos_core::promise::resolve(vec![estimate_record(estimate)]),
            Err(error) => {
                w3cos_core::promise::reject(vec![self::error(error.name(), error.message())])
            }
        }),
    );
    manager.set_property(
        "persisted",
        realm_function(generation, |_, _| {
            w3cos_core::promise::resolve(vec![Value::Bool(storage_manager::persisted())])
        }),
    );
    manager.set_property(
        "persist",
        realm_function(generation, |_, _| {
            w3cos_core::promise::resolve(vec![Value::Bool(storage_manager::persist())])
        }),
    );
    manager.set_property(
        "getDirectory",
        realm_function(
            generation,
            |_, _| match crate::file_system_web::opfs_root_value() {
                Ok(root) => w3cos_core::promise::resolve(vec![root]),
                Err(error) => w3cos_core::promise::reject(vec![error]),
            },
        ),
    );
    manager
}

pub fn reset_realm() {
    STORAGE_MANAGER_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    storage_manager::reset();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;

    fn isolate() -> tempfile::TempDir {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::reset();
        let dir = tempfile::tempdir().unwrap();
        storage_manager::set_durable_root(Some(dir.path().to_path_buf()));
        storage_manager::set_storage_roots(
            Some(dir.path().join("indexeddb")),
            Some(dir.path().join("storage").join("local.json")),
            None,
        );
        crate::file_system_web::set_opfs_root(Some(dir.path().join("opfs-temp")));
        dir
    }

    fn await_value(promise: Value) -> Result<Value, String> {
        let slot = Rc::new(RefCell::new(None));
        let ok = Rc::clone(&slot);
        let err = Rc::clone(&slot);
        promise.call_method(
            "then",
            vec![Value::function(move |_, args| {
                *ok.borrow_mut() = Some(Ok(args.first().cloned().unwrap_or(Value::Undefined)));
                Value::Undefined
            })],
        );
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *err.borrow_mut() = Some(Err(args
                    .first()
                    .map(|value| value.get_property("name").to_js_string())
                    .unwrap_or_default()));
                Value::Undefined
            })],
        );
        w3cos_core::promise::drain_microtasks();
        slot.borrow()
            .clone()
            .unwrap_or_else(|| Err("unresolved".into()))
    }

    #[test]
    fn estimate_reports_live_quota_and_measured_usage() {
        let dir = isolate();
        fs::create_dir_all(dir.path().join("opfs-temp")).unwrap();
        fs::write(dir.path().join("opfs-temp").join("a.bin"), [0_u8; 24]).unwrap();
        let manager = storage_manager_value();
        assert!(w3cos_core::class::instance_of(
            &manager,
            &storage_manager_class()
        ));

        let estimate = await_value(manager.call_method("estimate", vec![])).expect("estimate");
        let usage = estimate.get_property("usage").to_number();
        let quota = estimate.get_property("quota").to_number();
        assert!(
            quota > 0.0,
            "quota must be a live host volume size, got {quota}"
        );
        assert!(usage >= 24.0);
        assert!(usage <= quota);
        assert_eq!(
            estimate
                .get_property("usageDetails")
                .get_property("fileSystem")
                .to_number(),
            24.0
        );
        assert_eq!(
            await_value(manager.call_method("persisted", vec![])).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            await_value(manager.call_method("persist", vec![])).unwrap(),
            Value::Bool(false)
        );
        let root = await_value(manager.call_method("getDirectory", vec![])).expect("OPFS");
        assert_eq!(root.get_property("name").to_js_string(), "opfs-temp");
        assert_eq!(root.get_property("kind").to_js_string(), "directory");
        reset_realm();
    }

    #[test]
    fn persist_requires_an_explicit_grant_and_pins_opfs() {
        let dir = isolate();
        fs::create_dir_all(dir.path().join("opfs-temp")).unwrap();
        fs::write(dir.path().join("opfs-temp").join("kept.txt"), b"pin").unwrap();
        let manager = storage_manager_value();
        assert_eq!(
            await_value(manager.call_method("persist", vec![])).unwrap(),
            Value::Bool(false)
        );
        crate::capability_gate::grant("persistent-storage");
        assert_eq!(
            await_value(manager.call_method("persist", vec![])).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            await_value(manager.call_method("persisted", vec![])).unwrap(),
            Value::Bool(true)
        );
        let root = await_value(manager.call_method("getDirectory", vec![])).expect("durable OPFS");
        assert_eq!(root.get_property("name").to_js_string(), "opfs");
        assert_eq!(
            fs::read_to_string(dir.path().join("opfs").join("kept.txt")).unwrap(),
            "pin"
        );
        reset_realm();
    }

    #[test]
    fn missing_or_unreadable_storage_rejects_explicitly() {
        let _dir = isolate();
        let manager = storage_manager_value();
        storage_manager::install_unreadable("origin storage could not be read");
        assert_eq!(
            await_value(manager.call_method("estimate", vec![])),
            Err("NotReadableError".into())
        );
        storage_manager::install_unsupported("this platform has no Storage Manager volume adapter");
        assert_eq!(
            await_value(manager.call_method("estimate", vec![])),
            Err("NotSupportedError".into())
        );
        reset_realm();
    }

    #[test]
    fn injected_estimate_is_not_replaced_with_zeros() {
        let _dir = isolate();
        storage_manager::install_estimate(Estimate {
            usage: 11,
            quota: 4096,
            indexed_db: 5,
            file_system: 6,
            local_storage: 0,
            cookies: 0,
        });
        let manager = storage_manager_value();
        let estimate = await_value(manager.call_method("estimate", vec![])).unwrap();
        assert_eq!(estimate.get_property("usage").to_number(), 11.0);
        assert_eq!(estimate.get_property("quota").to_number(), 4096.0);
        assert_eq!(
            estimate
                .get_property("usageDetails")
                .get_property("indexedDB")
                .to_number(),
            5.0
        );
        reset_realm();
    }

    #[test]
    fn manager_entry_points_are_realm_owned() {
        isolate();
        let old_manager = storage_manager_value();
        let old_class = storage_manager_class();
        old_class
            .get_property("prototype")
            .set_property("oldRealmMarker", Value::Bool(true));

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let new_manager = storage_manager_value();
        let new_class = storage_manager_class();
        assert!(!old_class.strict_eq(&new_class));
        assert!(
            new_class
                .get_property("prototype")
                .get_property("oldRealmMarker")
                .is_undefined()
        );
        for method in ["estimate", "persisted", "persist", "getDirectory"] {
            assert!(old_manager.call_method(method, vec![]).is_undefined());
        }
        assert!(old_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(new_manager.call_method("estimate", vec![]).is_object());
        reset_realm();
    }
}
