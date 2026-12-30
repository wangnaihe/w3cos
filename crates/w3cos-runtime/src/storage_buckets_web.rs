//! Storage Buckets API backed by the desktop storage adapter.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use crate::jsdom::realm_function;
use crate::storage_buckets::{self, BucketError, Estimate};
use w3cos_core::Value;

thread_local! {
    static MANAGER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static BUCKET_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

fn error(name: &str, message: &str) -> Value {
    if name == "TypeError" {
        w3cos_core::error_instance("TypeError", vec![Value::string(message)])
    } else {
        w3cos_core::web::dom_exception_instance(message, name)
    }
}

fn bucket_error(error: BucketError) -> Value {
    self::error(error.name(), error.message())
}

fn reject_bucket(error: BucketError) -> Value {
    w3cos_core::promise::reject(vec![bucket_error(error)])
}

fn validate_name(value: Value) -> Result<String, Value> {
    let name = value.to_js_string();
    let bytes = name.as_bytes();
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    if bytes.is_empty()
        || bytes.len() > 64
        || !alphanumeric(bytes[0])
        || !alphanumeric(bytes[bytes.len() - 1])
        || !bytes
            .iter()
            .all(|byte| alphanumeric(*byte) || matches!(*byte, b'-' | b'_'))
    {
        return Err(error(
            "TypeError",
            "Storage bucket names must be 1-64 lowercase ASCII letters, digits, hyphens or \
             underscores and start/end with a letter or digit",
        ));
    }
    Ok(name)
}

fn estimate_record(estimate: Estimate) -> Value {
    Value::object(HashMap::from([
        ("usage".into(), Value::Number(estimate.usage as f64)),
        ("quota".into(), Value::Number(estimate.quota as f64)),
        (
            "usageDetails".into(),
            Value::object(HashMap::from([(
                "fileSystem".into(),
                Value::Number(estimate.file_system as f64),
            )])),
        ),
    ]))
}

fn mirror_prototype(value: &Value, class: &Value, names: &[&str]) {
    let prototype = class.get_property("prototype");
    for name in names {
        prototype.set_property(name, value.get_property(name));
    }
}

/// Point bucket storage at `path` instead of `~/.w3cos/storage-buckets`.
pub fn set_durable_root(path: Option<PathBuf>) {
    storage_buckets::set_durable_root(path);
}

pub fn storage_bucket_class() -> Value {
    BUCKET_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(error("TypeError", "Illegal constructor: StorageBucket"))
        });
        class.set_property("name", Value::string("StorageBucket"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "caches",
            "estimate",
            "expires",
            "getDirectory",
            "indexedDB",
            "name",
            "persist",
            "persisted",
            "setExpires",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn bucket_value(name: String) -> Value {
    let generation = crate::jsdom::realm_generation();
    let value = Value::object(HashMap::from([
        ("name".into(), Value::string(&name)),
        ("indexedDB".into(), crate::indexed_db_web::factory_value()),
        ("caches".into(), crate::cache_web::cache_storage_value()),
    ]));
    let name_for_expires = name.clone();
    value.set_property(
        "__w3cos_getter_expires",
        realm_function(generation, move |_, _| {
            storage_buckets::expires(&name_for_expires)
                .map(Value::Number)
                .unwrap_or(Value::Null)
        }),
    );
    let name_for_persisted = name.clone();
    value.set_property(
        "persisted",
        realm_function(generation, move |_, _| {
            w3cos_core::promise::resolve(vec![Value::Bool(storage_buckets::persisted(
                &name_for_persisted,
            ))])
        }),
    );
    let name_for_persist = name.clone();
    value.set_property(
        "persist",
        realm_function(generation, move |_, _| {
            w3cos_core::promise::resolve(vec![Value::Bool(storage_buckets::persist(
                &name_for_persist,
            ))])
        }),
    );
    let name_for_estimate = name.clone();
    value.set_property(
        "estimate",
        realm_function(generation, move |_, _| {
            match storage_buckets::estimate(&name_for_estimate) {
                Ok(estimate) => w3cos_core::promise::resolve(vec![estimate_record(estimate)]),
                Err(error) => reject_bucket(error),
            }
        }),
    );
    let name_for_set = name.clone();
    value.set_property(
        "setExpires",
        realm_function(generation, move |_, args| {
            let expires = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_number();
            if !expires.is_finite() || expires < 0.0 {
                return w3cos_core::promise::reject(vec![error(
                    "TypeError",
                    "StorageBucket.setExpires requires a non-negative finite timestamp",
                )]);
            }
            match storage_buckets::set_expires(&name_for_set, expires) {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(error) => reject_bucket(error),
            }
        }),
    );
    let name_for_directory = name;
    value.set_property(
        "getDirectory",
        realm_function(generation, move |_, _| {
            match storage_buckets::ensure_opfs(&name_for_directory) {
                Ok(path) => match crate::file_system_web::directory_handle_at(path) {
                    Ok(root) => w3cos_core::promise::resolve(vec![root]),
                    Err(error) => w3cos_core::promise::reject(vec![error]),
                },
                Err(error) => reject_bucket(error),
            }
        }),
    );
    w3cos_core::class::set_prototype_of(&value, &storage_bucket_class().get_property("prototype"));
    mirror_prototype(
        &value,
        &storage_bucket_class(),
        &[
            "name",
            "indexedDB",
            "caches",
            "__w3cos_getter_expires",
            "persisted",
            "persist",
            "estimate",
            "setExpires",
            "getDirectory",
        ],
    );
    value
}

pub fn storage_bucket_manager_class() -> Value {
    MANAGER_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(error(
                "TypeError",
                "Illegal constructor: StorageBucketManager",
            ))
        });
        class.set_property("name", Value::string("StorageBucketManager"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn storage_bucket_manager_value() -> Value {
    let generation = crate::jsdom::realm_generation();
    let value = Value::object(HashMap::new());
    value.set_property(
        "open",
        realm_function(generation, |_, args| {
            let name = match validate_name(args.first().cloned().unwrap_or(Value::Undefined)) {
                Ok(name) => name,
                Err(reason) => return w3cos_core::promise::reject(vec![reason]),
            };
            let options = args.get(1).cloned().unwrap_or(Value::Undefined);
            let expires = options.get_property("expires");
            let expires = if expires.is_undefined() {
                None
            } else {
                let expires = expires.to_number();
                if !expires.is_finite() || expires < 0.0 {
                    return w3cos_core::promise::reject(vec![error(
                        "TypeError",
                        "StorageBucket.open expires must be a non-negative finite timestamp",
                    )]);
                }
                Some(expires)
            };
            if let Err(error) = storage_buckets::open(&name, expires) {
                return reject_bucket(error);
            }
            let persisted = options.get_property("persisted");
            if persisted.to_bool() {
                let _ = storage_buckets::persist(&name);
            }
            w3cos_core::promise::resolve(vec![bucket_value(name)])
        }),
    );
    value.set_property(
        "keys",
        realm_function(generation, |_, _| match storage_buckets::keys() {
            Ok(names) => w3cos_core::promise::resolve(vec![Value::array(
                names.into_iter().map(|name| Value::string(&name)).collect(),
            )]),
            Err(error) => reject_bucket(error),
        }),
    );
    value.set_property(
        "delete",
        realm_function(generation, |_, args| {
            let name = match validate_name(args.first().cloned().unwrap_or(Value::Undefined)) {
                Ok(name) => name,
                Err(reason) => return w3cos_core::promise::reject(vec![reason]),
            };
            match storage_buckets::delete(&name) {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(error) => reject_bucket(error),
            }
        }),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &storage_bucket_manager_class().get_property("prototype"),
    );
    mirror_prototype(
        &value,
        &storage_bucket_manager_class(),
        &["open", "keys", "delete"],
    );
    value
}

pub fn reset_realm() {
    MANAGER_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    BUCKET_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;

    fn isolate() -> tempfile::TempDir {
        reset_realm();
        storage_buckets::reset();
        crate::storage_manager::reset();
        crate::capability_gate::reset();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let dir = tempfile::tempdir().unwrap();
        storage_buckets::set_durable_root(Some(dir.path().to_path_buf()));
        crate::storage_manager::set_durable_root(Some(dir.path().to_path_buf()));
        crate::file_system_web::set_opfs_root(Some(dir.path().join("opfs-default")));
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
    fn bucket_lifecycle_and_metadata_are_promise_compatible() {
        let _dir = isolate();
        let manager = storage_bucket_manager_value();
        let log = Rc::new(RefCell::new(Vec::new()));
        let log_for_open = Rc::clone(&log);
        manager
            .call_method(
                "open",
                vec![
                    Value::string("app-data"),
                    Value::object(HashMap::from([("expires".into(), Value::Number(1234.0))])),
                ],
            )
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    let bucket = args[0].clone();
                    log_for_open.borrow_mut().push(format!(
                        "{}:{}:{}:{}",
                        bucket.get_property("name").to_js_string(),
                        bucket.get_property("expires").to_js_string(),
                        w3cos_core::class::instance_of(&bucket, &storage_bucket_class()),
                        bucket.get_property("caches").is_object()
                    ));
                    Value::Undefined
                })],
            );
        crate::jsdom::drain_microtasks();
        assert_eq!(&*log.borrow(), &["app-data:1234:true:true"]);

        let names = Rc::new(RefCell::new(String::new()));
        let names_for_handler = Rc::clone(&names);
        manager.call_method("keys", vec![]).call_method(
            "then",
            vec![Value::function(move |_, args| {
                *names_for_handler.borrow_mut() = args[0].to_js_string();
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        assert_eq!(&*names.borrow(), "app-data");

        manager.call_method("delete", vec![Value::string("app-data")]);
        crate::jsdom::drain_microtasks();
        let length = Rc::new(RefCell::new(Value::Undefined));
        let length_for_handler = Rc::clone(&length);
        manager.call_method("keys", vec![]).call_method(
            "then",
            vec![Value::function(move |_, args| {
                *length_for_handler.borrow_mut() = args[0].get_property("length");
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        assert_eq!(*length.borrow(), 0.into());
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn invalid_bucket_names_reject_type_error() {
        let _dir = isolate();
        let name = Rc::new(RefCell::new(String::new()));
        let name_for_handler = Rc::clone(&name);
        storage_bucket_manager_value()
            .call_method("open", vec![Value::string("Bad/Name")])
            .call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    *name_for_handler.borrow_mut() = args[0].get_property("name").to_js_string();
                    Value::Undefined
                })],
            );
        crate::jsdom::drain_microtasks();
        assert_eq!(&*name.borrow(), "TypeError");
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn metadata_persists_but_js_entry_points_are_realm_owned() {
        let dir = isolate();
        let old_manager = storage_bucket_manager_value();
        let old_manager_class = storage_bucket_manager_class();
        let old_bucket_class = storage_bucket_class();
        old_bucket_class
            .get_property("prototype")
            .set_property("oldRealmMarker", Value::Bool(true));
        storage_buckets::open("persistent-data", None).unwrap();
        let old_bucket = bucket_value("persistent-data".into());

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        storage_buckets::set_durable_root(Some(dir.path().to_path_buf()));
        crate::storage_manager::set_durable_root(Some(dir.path().to_path_buf()));
        crate::file_system_web::set_opfs_root(Some(dir.path().join("opfs-default")));
        let new_manager = storage_bucket_manager_value();
        let new_manager_class = storage_bucket_manager_class();
        let new_bucket_class = storage_bucket_class();
        assert!(!old_manager_class.strict_eq(&new_manager_class));
        assert!(!old_bucket_class.strict_eq(&new_bucket_class));
        assert!(
            new_bucket_class
                .get_property("prototype")
                .get_property("oldRealmMarker")
                .is_undefined()
        );
        assert!(old_manager.call_method("keys", vec![]).is_undefined());
        assert!(
            old_manager
                .call_method("delete", vec![Value::string("persistent-data")])
                .is_undefined()
        );
        assert!(
            old_bucket
                .call_method("setExpires", vec![Value::Number(42.0)])
                .is_undefined()
        );
        assert!(old_bucket.get_property("expires").is_undefined());
        assert!(
            old_bucket_class
                .call(Value::Undefined, vec![])
                .is_undefined()
        );

        let names = Rc::new(RefCell::new(String::new()));
        let names_for_then = Rc::clone(&names);
        new_manager.call_method("keys", vec![]).call_method(
            "then",
            vec![Value::function(move |_, args| {
                *names_for_then.borrow_mut() = args[0].to_js_string();
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        assert_eq!(&*names.borrow(), "persistent-data");
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn estimate_reports_live_quota_and_bucket_opfs_stays_isolated() {
        let dir = isolate();
        let manager = storage_bucket_manager_value();
        let bucket = await_value(manager.call_method("open", vec![Value::string("app-data")]))
            .expect("open");
        assert!(w3cos_core::class::instance_of(
            &bucket,
            &storage_bucket_class()
        ));

        let root = await_value(bucket.call_method("getDirectory", vec![])).expect("OPFS");
        assert_eq!(root.get_property("kind").to_js_string(), "directory");
        let file = await_value(root.call_method(
            "getFileHandle",
            vec![
                Value::string("kept.txt"),
                Value::object(HashMap::from([("create".into(), Value::Bool(true))])),
            ],
        ))
        .expect("file");
        let writable = await_value(file.call_method("createWritable", vec![])).expect("writable");
        await_value(writable.call_method("write", vec![Value::string("hello")])).expect("write");

        let bucket_file = dir
            .path()
            .join("storage-buckets")
            .join("app-data")
            .join("opfs")
            .join("kept.txt");
        assert_eq!(fs::read_to_string(&bucket_file).unwrap(), "hello");
        assert!(!dir.path().join("opfs-default").join("kept.txt").exists());

        let other =
            await_value(manager.call_method("open", vec![Value::string("other")])).expect("other");
        let other_root =
            await_value(other.call_method("getDirectory", vec![])).expect("other OPFS");
        assert!(
            await_value(other_root.call_method("getFileHandle", vec![Value::string("kept.txt")]))
                .is_err()
        );

        let estimate = await_value(bucket.call_method("estimate", vec![])).expect("estimate");
        let usage = estimate.get_property("usage").to_number();
        let quota = estimate.get_property("quota").to_number();
        assert!(
            quota > 0.0,
            "quota must be a live host volume size, got {quota}"
        );
        assert!(usage >= 5.0);
        assert!(usage <= quota);
        assert!(
            estimate
                .get_property("usageDetails")
                .get_property("fileSystem")
                .to_number()
                >= 5.0
        );
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn persist_requires_an_explicit_grant() {
        let _dir = isolate();
        let manager = storage_bucket_manager_value();
        let bucket = await_value(manager.call_method("open", vec![Value::string("app-data")]))
            .expect("open");
        assert_eq!(
            await_value(bucket.call_method("persist", vec![])).unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            await_value(bucket.call_method("persisted", vec![])).unwrap(),
            Value::Bool(false)
        );
        crate::capability_gate::grant("persistent-storage");
        assert_eq!(
            await_value(bucket.call_method("persist", vec![])).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            await_value(bucket.call_method("persisted", vec![])).unwrap(),
            Value::Bool(true)
        );
        reset_realm();
        storage_buckets::reset();
        crate::capability_gate::reset();
    }

    #[test]
    fn writes_that_exceed_quota_reject_and_do_not_land() {
        let dir = isolate();
        let manager = storage_bucket_manager_value();
        let bucket = await_value(manager.call_method("open", vec![Value::string("app-data")]))
            .expect("open");
        storage_buckets::install_quota(Some(4));
        let root = await_value(bucket.call_method("getDirectory", vec![])).expect("OPFS");
        let file = await_value(root.call_method(
            "getFileHandle",
            vec![
                Value::string("blob.bin"),
                Value::object(HashMap::from([("create".into(), Value::Bool(true))])),
            ],
        ))
        .expect("file");
        let writable = await_value(file.call_method("createWritable", vec![])).expect("writable");
        assert_eq!(
            await_value(writable.call_method("write", vec![Value::string("too-big")])),
            Err("QuotaExceededError".into())
        );
        let path = dir
            .path()
            .join("storage-buckets")
            .join("app-data")
            .join("opfs")
            .join("blob.bin");
        let contents = fs::read(&path).unwrap_or_default();
        assert!(
            contents.len() <= 4,
            "over-quota write must not land, got {} bytes",
            contents.len()
        );
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn injected_estimate_is_not_replaced_with_zeros() {
        let _dir = isolate();
        let manager = storage_bucket_manager_value();
        let bucket = await_value(manager.call_method("open", vec![Value::string("app-data")]))
            .expect("open");
        storage_buckets::install_estimate(Estimate {
            usage: 11,
            quota: 4096,
            file_system: 11,
        });
        let estimate = await_value(bucket.call_method("estimate", vec![])).unwrap();
        assert_eq!(estimate.get_property("usage").to_number(), 11.0);
        assert_eq!(estimate.get_property("quota").to_number(), 4096.0);
        assert_eq!(
            estimate
                .get_property("usageDetails")
                .get_property("fileSystem")
                .to_number(),
            11.0
        );
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn missing_or_unreadable_storage_rejects_explicitly() {
        let _dir = isolate();
        let manager = storage_bucket_manager_value();
        let bucket = await_value(manager.call_method("open", vec![Value::string("app-data")]))
            .expect("open");
        storage_buckets::install_unreadable("storage bucket namespace could not be read");
        assert_eq!(
            await_value(bucket.call_method("estimate", vec![])),
            Err("NotReadableError".into())
        );
        storage_buckets::install_unsupported("this platform has no Storage Buckets volume adapter");
        assert_eq!(
            await_value(bucket.call_method("estimate", vec![])),
            Err("NotSupportedError".into())
        );
        reset_realm();
        storage_buckets::reset();
    }

    #[test]
    fn manager_entry_points_are_realm_owned() {
        isolate();
        let old_manager = storage_bucket_manager_value();
        let old_class = storage_bucket_manager_class();
        old_class
            .get_property("prototype")
            .set_property("oldRealmMarker", Value::Bool(true));

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let new_manager = storage_bucket_manager_value();
        let new_class = storage_bucket_manager_class();
        assert!(!old_class.strict_eq(&new_class));
        assert!(
            new_class
                .get_property("prototype")
                .get_property("oldRealmMarker")
                .is_undefined()
        );
        for method in ["open", "keys", "delete"] {
            let args = if method == "open" || method == "delete" {
                vec![Value::string("app-data")]
            } else {
                vec![]
            };
            assert!(old_manager.call_method(method, args).is_undefined());
        }
        assert!(old_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(new_manager.call_method("keys", vec![]).is_object());
        reset_realm();
        storage_buckets::reset();
    }
}
