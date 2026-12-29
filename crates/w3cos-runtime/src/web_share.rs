//! Web Share API validation, user activation, and host share-sheet dispatch.

use std::collections::HashMap;
use std::sync::Once;

use crate::web_share_host::{self, ShareError, ShareFile, ShareRequest};
use w3cos_core::Value;

fn error(name: &str, message: &str) -> Value {
    Value::object(HashMap::from([
        ("name".into(), Value::string(name)),
        ("message".into(), Value::string(message)),
    ]))
}

fn valid_url(value: &Value) -> bool {
    if value.is_undefined() {
        return true;
    }
    let value = value.to_js_string();
    value.starts_with("http://")
        || value.starts_with("https://")
        || value.starts_with("mailto:")
        || value.starts_with("w3cos://")
}

fn valid_files(value: &Value) -> bool {
    if value.is_undefined() {
        return true;
    }
    let files: Vec<Value> = value.iter().collect();
    !files.is_empty()
        && files
            .iter()
            .all(|file| w3cos_core::class::instance_of(file, &crate::files::file_class()))
}

pub fn can_share(data: &Value) -> bool {
    if !data.is_object() {
        return false;
    }
    let title = data.get_property("title");
    let text = data.get_property("text");
    let url = data.get_property("url");
    let files = data.get_property("files");
    let has_member = !title.is_undefined()
        || !text.is_undefined()
        || !url.is_undefined()
        || !files.is_undefined();
    has_member && valid_url(&url) && valid_files(&files)
}

pub fn can_share_value() -> Value {
    Value::function(|_, args| {
        Value::Bool(can_share(
            &args.first().cloned().unwrap_or(Value::Undefined),
        ))
    })
}

fn optional_string(data: &Value, key: &str) -> Option<String> {
    let value = data.get_property(key);
    if value.is_undefined() {
        None
    } else {
        Some(value.to_js_string())
    }
}

fn share_request_from_value(data: &Value) -> ShareRequest {
    let files = data.get_property("files");
    let mut out_files = Vec::new();
    if !files.is_undefined() {
        for file in files.iter() {
            out_files.push(ShareFile {
                name: file.get_property("name").to_js_string(),
                mime: file.get_property("type").to_js_string(),
                bytes: crate::files::blob_bytes(&file).unwrap_or_default(),
            });
        }
    }
    ShareRequest {
        title: optional_string(data, "title"),
        text: optional_string(data, "text"),
        url: optional_string(data, "url"),
        files: out_files,
    }
}

fn warn_unsupported() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: navigator.share validated the payload and had user activation, \
             but no native share sheet, display, or share target is available; rejecting with \
             NotSupportedError"
        );
    });
}

pub fn share_value() -> Value {
    Value::function(|_, args| {
        let data = args.first().cloned().unwrap_or(Value::Undefined);
        if !can_share(&data) {
            return w3cos_core::promise::reject(vec![error(
                "TypeError",
                "navigator.share requires valid title, text, url, or File data",
            )]);
        }
        if !crate::user_activation_web::is_transiently_active() {
            return w3cos_core::promise::reject(vec![error(
                "NotAllowedError",
                "navigator.share requires transient user activation",
            )]);
        }
        crate::user_activation_web::consume_transient_activation();
        match web_share_host::share(&share_request_from_value(&data)) {
            Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
            Err(ShareError::Aborted) => w3cos_core::promise::reject(vec![error(
                "AbortError",
                "the user cancelled navigator.share",
            )]),
            Err(ShareError::Unsupported(message)) => {
                warn_unsupported();
                w3cos_core::promise::reject(vec![error("NotSupportedError", message)])
            }
        }
    })
}

pub fn reset() {
    web_share_host::reset();
}

fn await_name(promise: Value) -> String {
    use std::cell::RefCell;
    use std::rc::Rc;
    let name = Rc::new(RefCell::new(String::from("unresolved")));
    let name_ok = Rc::clone(&name);
    let name_err = Rc::clone(&name);
    promise.call_method(
        "then",
        vec![Value::function(move |_, _| {
            *name_ok.borrow_mut() = "fulfilled".into();
            Value::Undefined
        })],
    );
    promise.call_method(
        "catch",
        vec![Value::function(move |_, args| {
            *name_err.borrow_mut() = args[0].get_property("name").to_js_string();
            Value::Undefined
        })],
    );
    w3cos_core::promise::drain_microtasks();
    name.borrow().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn share_data() -> Value {
        Value::object(HashMap::from([
            ("title".into(), Value::string("W3COS")),
            ("text".into(), Value::string("aligned")),
            ("url".into(), Value::string("https://example.test/share")),
        ]))
    }

    #[test]
    fn validates_share_data_and_rejects_with_compatible_errors() {
        web_share_host::reset();
        assert!(!can_share(&Value::object(HashMap::new())));
        assert!(!can_share(&Value::object(HashMap::from([(
            "url".into(),
            Value::string("javascript:bad()"),
        )]))));
        assert!(can_share(&Value::object(HashMap::from([(
            "text".into(),
            Value::string("hello"),
        )]))));

        let names = Rc::new(RefCell::new(Vec::<String>::new()));
        for data in [
            Value::object(HashMap::new()),
            Value::object(HashMap::from([(
                "url".into(),
                Value::string("https://example.test/share"),
            )])),
        ] {
            let names_for_catch = Rc::clone(&names);
            share_value()
                .call(Value::Undefined, vec![data])
                .call_method(
                    "catch",
                    vec![Value::function(move |_, args| {
                        names_for_catch
                            .borrow_mut()
                            .push(args[0].get_property("name").to_js_string());
                        Value::Undefined
                    })],
                );
        }
        w3cos_core::promise::drain_microtasks();
        assert_eq!(
            *names.borrow(),
            vec!["TypeError".to_string(), "NotAllowedError".to_string()]
        );
        web_share_host::reset();
    }

    #[test]
    fn share_without_activation_stays_not_allowed_even_with_a_host() {
        web_share_host::reset();
        web_share_host::install_completed();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "NotAllowedError"
        );
        assert!(web_share_host::last_request().is_none());
        web_share_host::reset();
    }

    #[test]
    fn share_with_activation_resolves_after_injected_completion() {
        web_share_host::reset();
        web_share_host::install_completed();
        let _guard = crate::user_activation_web::begin_transient_activation();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "fulfilled"
        );
        let last = web_share_host::last_request().expect("recorded share");
        assert_eq!(last.title.as_deref(), Some("W3COS"));
        assert_eq!(last.text.as_deref(), Some("aligned"));
        assert_eq!(last.url.as_deref(), Some("https://example.test/share"));
        web_share_host::reset();
    }

    #[test]
    fn share_with_activation_rejects_injected_cancel_and_missing_sheet() {
        web_share_host::reset();
        web_share_host::install_aborted();
        let _guard = crate::user_activation_web::begin_transient_activation();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "AbortError"
        );

        crate::user_activation_web::reset();
        web_share_host::install_unavailable();
        let _guard = crate::user_activation_web::begin_transient_activation();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "NotSupportedError"
        );
        web_share_host::reset();
        crate::user_activation_web::reset();
    }

    #[test]
    fn share_consumes_transient_activation() {
        web_share_host::reset();
        web_share_host::install_completed();
        let _guard = crate::user_activation_web::begin_transient_activation();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "fulfilled"
        );
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "NotAllowedError"
        );
        web_share_host::reset();
        crate::user_activation_web::reset();
    }

    #[test]
    fn share_records_file_payloads() {
        web_share_host::reset();
        web_share_host::install_completed();
        let file = w3cos_core::class::construct(
            &crate::files::file_class(),
            vec![
                Value::array(vec![Value::string("payload")]),
                Value::string("note.txt"),
                Value::object(HashMap::from([(
                    "type".into(),
                    Value::string("text/plain"),
                )])),
            ],
        );
        let data = Value::object(HashMap::from([("files".into(), Value::array(vec![file]))]));
        assert!(can_share(&data));
        let _guard = crate::user_activation_web::begin_transient_activation();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![data])),
            "fulfilled"
        );
        let last = web_share_host::last_request().expect("recorded share");
        assert_eq!(last.files.len(), 1);
        assert_eq!(last.files[0].name, "note.txt");
        assert_eq!(last.files[0].bytes, b"payload");
        web_share_host::reset();
        crate::user_activation_web::reset();
    }

    #[test]
    fn activated_share_without_injection_does_not_fabricate_success() {
        web_share_host::reset();
        let _guard = crate::user_activation_web::begin_transient_activation();
        assert_eq!(
            await_name(share_value().call(Value::Undefined, vec![share_data()])),
            "NotSupportedError"
        );
        web_share_host::reset();
        crate::user_activation_web::reset();
    }
}
