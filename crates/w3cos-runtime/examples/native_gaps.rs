//! Headless demo for the native-gap adapters.
//!
//! Exercises permission denial, a real process, window-management displays,
//! battery (or an honest `NotSupportedError`), an accelerometer reading (or an
//! honest `NotReadableError` when this host has no live sensor), a geolocation
//! fix (or an honest position error when this host has no location service),
//! Bluetooth availability (or `NotSupportedError` / `NotFoundError`), a camera
//! frame (or an honest `NotFoundError` / `NotAllowedError` / `NotReadableError`
//! when this host has no usable camera), an application shortcut, the
//! origin-scoped keyring (or `NotSupportedError` when no secret store is
//! open), a system-tray adapter (or an honest `NotSupportedError` when the
//! session has no status watcher), display capture, Web Serial (permission
//! or adapter rejection, then `NotFoundError` for a filter that matches
//! nothing), Web MIDI (`midi` grant then truthful empty or real port maps),
//! desktop `speechSynthesis` (or empty voices / `synthesis-unavailable`),
//! EyeDropper host injection (native pointer grab is skipped so this demo
//! never waits for a click),
//! Badging host injection (native dock/taskbar updates are skipped so this
//! demo never requires a desktop session),
//! Media Session host injection (native media-center publication is skipped
//! so this demo never requires a desktop session),
//! Web Share (`NotAllowedError` without activation; host injection; never a
//! fabricated success),
//! window.alert/confirm/prompt host injection (native dialogs are skipped so
//! this demo never waits for a click),
//! Compute Pressure live CPU telemetry (or the host-injection path when
//! this platform has no `/proc` / host_statistics / GetSystemTimes source),
//! Network Information live connection type (or the static snapshot when
//! this platform has no `/sys/class/net` / getifaddrs / GetIfEntry source),
//! Permissions API live host policy (or the conservative snapshot when
//! this platform has no GeoClue / portal / TCC / AppCapability source),
//! a TCP echo, a WebNN add, and Gamepad enumeration through the
//! desktop adapter (or the host snapshot path).
//! Rasterizes with the CPU renderer.
//!
//! ```sh
//! DISPLAY=:1 cargo +stable run -p w3cos-runtime --example native_gaps \
//!   --no-default-features --features cpu-render,web-sensors,web-serial,web-midi,web-geolocation,web-bluetooth,web-gamepad,web-media-advanced,web-device-access,host-speech-synthesis,host-web-share,host-media-session,host-permissions,host-window-dialogs
//! ```
//!
//! The HID and USB probes do not grant `hid` or `usb`, so `requestDevice`
//! must not succeed. Geolocation is granted only after a denial check.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;

use w3cos_core::Value;
use w3cos_runtime::capability_gate;
use w3cos_runtime::device_access_web;
use w3cos_runtime::direct_sockets_web::{self, tcp_socket_class};
use w3cos_runtime::dom;
use w3cos_runtime::headless::{self, render_document_rgba_cpu};
use w3cos_runtime::jsdom;
use w3cos_runtime::platform_host;
use w3cos_runtime::w3cos_extensions::{self, dispatch_accelerator, namespace_value};
use w3cos_runtime::webnn_web::{self, ml_graph_builder_class, ml_value};

fn await_value(promise: Value) -> Result<Value, String> {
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
            *err_for_catch.borrow_mut() = args.first().map(|value| {
                let name = value.get_property("name").to_js_string();
                if name.is_empty() {
                    value.to_js_string()
                } else {
                    name
                }
            });
            Value::Undefined
        })],
    );
    jsdom::drain_microtasks();
    if let Some(error) = err.borrow().clone() {
        return Err(error);
    }
    ok.borrow().clone().ok_or_else(|| "unresolved".into())
}

fn window_dialogs_probe() -> (String, bool) {
    w3cos_runtime::window_dialogs_host::reset();
    let window = jsdom::window_value();
    w3cos_runtime::window_dialogs_host::install_unavailable();
    let missing = window.call_method("confirm", vec![Value::string("fallback?")]);
    w3cos_runtime::window_dialogs_host::install_confirm(true);
    let accepted = window.call_method("confirm", vec![Value::string("ok?")]);
    w3cos_runtime::window_dialogs_host::install_prompt(Some("typed"));
    let entered = window.call_method("prompt", vec![Value::string("name"), Value::string("Ada")]);
    w3cos_runtime::window_dialogs_host::install_prompt(None);
    let cancelled = window.call_method("prompt", vec![Value::string("name")]);
    w3cos_runtime::window_dialogs_host::reset();
    let backend = w3cos_runtime::window_dialogs_host::backend_name();
    let ok = missing == Value::Bool(false)
        && accepted == Value::Bool(true)
        && entered == Value::string("typed")
        && cancelled == Value::Null;
    (
        format!(
            "{backend} {}/{}/{}/{}",
            missing.to_js_string(),
            accepted.to_js_string(),
            entered.to_js_string(),
            cancelled.to_js_string()
        ),
        ok,
    )
}

fn web_share_probe() -> (String, bool) {
    w3cos_runtime::web_share::reset();
    let share = w3cos_runtime::web_share::share_value();
    let payload = Value::object(HashMap::from([
        ("title".into(), Value::string("W3COS")),
        ("text".into(), Value::string("probe")),
        ("url".into(), Value::string("https://example.test/share")),
    ]));
    let without = await_value(share.call(Value::Undefined, vec![payload.clone()]));
    let without_text = match &without {
        Ok(_) => "unexpected success".to_string(),
        Err(err) => err.clone(),
    };
    w3cos_runtime::web_share_host::install_completed();
    let _guard = w3cos_runtime::user_activation_web::begin_transient_activation();
    let with_host = await_value(share.call(Value::Undefined, vec![payload]));
    drop(_guard);
    w3cos_runtime::web_share::reset();
    w3cos_runtime::user_activation_web::reset();
    let backend = w3cos_runtime::web_share_host::backend_name();
    let with_text = match &with_host {
        Ok(_) => "ok".to_string(),
        Err(err) => err.clone(),
    };
    (
        format!("{backend} {without_text}/{with_text}"),
        without_text == "NotAllowedError" && with_text == "ok",
    )
}

fn speech_synthesis_probe() -> (String, bool) {
    let synthesis = w3cos_runtime::speech_synthesis_web::speech_synthesis_value();
    let voices = synthesis.call_method("getVoices", vec![]);
    let count = voices.get_property("length").to_u32();
    let backend = w3cos_runtime::speech_synthesis_host::backend_name();
    if count == 0 {
        let utterance = w3cos_core::class::construct(
            &w3cos_runtime::speech_synthesis_web::speech_synthesis_utterance_class(),
            vec![Value::string("probe")],
        );
        let error = Rc::new(RefCell::new(String::new()));
        let error_for_listener = Rc::clone(&error);
        utterance.set_property(
            "onerror",
            Value::function(move |_, args| {
                *error_for_listener.borrow_mut() = args
                    .first()
                    .map(|event| event.get_property("error").to_js_string())
                    .unwrap_or_default();
                Value::Undefined
            }),
        );
        synthesis.call_method("speak", vec![utterance]);
        jsdom::drain_microtasks();
        let code = error.borrow().clone();
        return (
            format!("{backend} voices 0 {code}"),
            code == "synthesis-unavailable",
        );
    }
    (
        format!(
            "{backend} voices {count} {}",
            voices.get_property("0").get_property("name").to_js_string()
        ),
        true,
    )
}

fn badging_probe() -> (String, bool) {
    w3cos_runtime::badging_host::reset();
    w3cos_runtime::badging_web::reset_state();
    w3cos_runtime::badging_host::install_applied();
    let set_ok = await_value(
        w3cos_runtime::badging_web::set_app_badge_value()
            .call(Value::Undefined, vec![Value::Number(6.0)]),
    )
    .is_ok();
    let current = w3cos_runtime::badging_web::current_badge();
    let clear_ok = await_value(
        w3cos_runtime::badging_web::clear_app_badge_value().call(Value::Undefined, vec![]),
    )
    .is_ok();
    w3cos_runtime::badging_host::install_unavailable("host badge was not applied");
    let denied = await_value(
        w3cos_runtime::badging_web::set_app_badge_value()
            .call(Value::Undefined, vec![Value::Number(1.0)]),
    );
    w3cos_runtime::badging_host::reset();
    w3cos_runtime::badging_web::reset_state();
    let backend = w3cos_runtime::badging_host::backend_name();
    let denied_name = denied.as_ref().err().cloned();
    let ok = set_ok
        && clear_ok
        && current == Some(w3cos_runtime::badging_web::Badge::Number(6))
        && denied_name.as_deref() == Some("NotSupportedError");
    (
        format!(
            "{backend} {} / {}",
            if set_ok && clear_ok {
                "applied"
            } else {
                "failed"
            },
            denied_name.unwrap_or_else(|| "no-reject".into())
        ),
        ok,
    )
}

fn media_session_probe() -> (String, bool) {
    w3cos_runtime::media_session_web::reset();
    w3cos_runtime::media_session_host::install_applied();
    let metadata = w3cos_core::class::construct(
        &w3cos_runtime::media_session_web::media_metadata_class(),
        vec![Value::object(HashMap::from([
            ("title".into(), Value::string("Aligned")),
            ("artist".into(), Value::string("W3COS")),
        ]))],
    );
    let session = w3cos_runtime::media_session_web::media_session_value();
    session.set_property("metadata", metadata);
    session.set_property("playbackState", Value::string("playing"));
    let published = w3cos_runtime::media_session_host::recorded()
        .last()
        .is_some_and(|snapshot| {
            snapshot.title == "Aligned" && snapshot.playback_state == "playing"
        });
    w3cos_runtime::media_session_host::install_unavailable("host media center was not published");
    session.set_property("playbackState", Value::string("paused"));
    let unpublished = w3cos_runtime::media_session_host::recorded()
        .last()
        .is_some_and(|snapshot| snapshot.playback_state == "playing");
    w3cos_runtime::media_session_web::reset();
    let backend = w3cos_runtime::media_session_host::backend_name();
    (
        format!(
            "{backend} {}",
            if published && unpublished {
                "applied"
            } else {
                "failed"
            }
        ),
        published && unpublished,
    )
}

fn eyedropper_probe() -> (String, bool) {
    w3cos_runtime::user_mediated_web::reset_realm();
    w3cos_runtime::eyedropper_host::set_eyedropper_color(Some("#Cc33AA"));
    let dropper = w3cos_core::class::construct(
        &w3cos_runtime::user_mediated_web::eye_dropper_class(),
        vec![],
    );
    let picked = await_value(dropper.call_method("open", vec![]));
    w3cos_runtime::eyedropper_host::set_eyedropper_aborted(true);
    let cancelled = await_value(dropper.call_method("open", vec![]));
    w3cos_runtime::eyedropper_host::reset();
    w3cos_runtime::user_mediated_web::reset_realm();
    let backend = w3cos_runtime::eyedropper_host::backend_name();
    let picked_hex = picked
        .as_ref()
        .ok()
        .map(|value| value.get_property("sRGBHex").to_js_string());
    let cancel_name = cancelled.as_ref().err().cloned();
    let ok =
        picked_hex.as_deref() == Some("#cc33aa") && cancel_name.as_deref() == Some("AbortError");
    (
        format!(
            "{backend} {} / {}",
            picked_hex.unwrap_or_else(|| picked.err().unwrap_or_else(|| "unresolved".into())),
            cancel_name.unwrap_or_else(|| "no-abort".into())
        ),
        ok,
    )
}

fn permissions_probe() -> (String, bool) {
    w3cos_runtime::permissions_web::reset_realm();
    w3cos_runtime::capability_gate::reset();
    let permissions = w3cos_runtime::permissions_web::permissions_value();
    let status_slot = Rc::new(RefCell::new(Value::Undefined));
    let status_for_then = Rc::clone(&status_slot);
    permissions
        .call_method(
            "query",
            vec![Value::object(HashMap::from([(
                "name".into(),
                Value::string("camera"),
            )]))],
        )
        .call_method(
            "then",
            vec![Value::function(move |_, args| {
                *status_for_then.borrow_mut() = args[0].clone();
                Value::Undefined
            })],
        );
    jsdom::drain_microtasks();
    let status = status_slot.borrow().clone();
    let initial = status.get_property("state").to_js_string();
    let changes = Rc::new(RefCell::new(0u32));
    let changes_for_listener = Rc::clone(&changes);
    status.call_method(
        "addEventListener",
        vec![
            Value::string("change"),
            Value::function(move |_, _| {
                *changes_for_listener.borrow_mut() += 1;
                Value::Undefined
            }),
        ],
    );
    let next = if initial == "denied" {
        "granted"
    } else {
        "denied"
    };
    let injected = w3cos_runtime::permissions_web::update_permission_state("camera", next);
    let updated = status.get_property("state").to_js_string();
    let backend = w3cos_runtime::permissions_web::platform_backend_name();
    w3cos_runtime::permissions_web::reset_realm();
    w3cos_runtime::capability_gate::reset();
    let valid = matches!(initial.as_str(), "granted" | "denied" | "prompt")
        && injected
        && updated == next
        && *changes.borrow() == 1;
    (format!("{backend} {initial}->{updated}"), valid)
}

fn network_information_probe() -> (String, bool) {
    w3cos_runtime::network_information_web::reset_realm();
    let connection = w3cos_runtime::network_information_web::network_information_value();
    for _ in 0..20 {
        jsdom::drain_microtasks();
        let kind = connection.get_property("type").to_js_string();
        if kind != "unknown" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let backend = w3cos_runtime::network_information_web::platform_backend_name();
    let kind = connection.get_property("type").to_js_string();
    let downlink_max = connection.get_property("downlinkMax").to_number();
    w3cos_runtime::network_information_web::reset_realm();
    let valid = matches!(
        kind.as_str(),
        "bluetooth" | "cellular" | "ethernet" | "none" | "wifi" | "wimax" | "other" | "unknown"
    );
    let max = if downlink_max.is_infinite() {
        "inf".to_string()
    } else {
        downlink_max.to_string()
    };
    (format!("{backend} {kind} max {max}"), valid)
}

fn pressure_probe() -> (String, bool) {
    let states = Rc::new(RefCell::new(Vec::new()));
    let states_for_callback = Rc::clone(&states);
    let observer = w3cos_core::class::construct(
        &w3cos_runtime::pressure_web::pressure_observer_class(),
        vec![
            Value::function(move |_, args| {
                let record = args[0].get_property("0");
                states_for_callback
                    .borrow_mut()
                    .push(record.get_property("state").to_js_string());
                Value::Undefined
            }),
            Value::object(HashMap::from([(
                "sampleInterval".into(),
                Value::Number(1_000.0),
            )])),
        ],
    );
    let _ = await_value(observer.call_method("observe", vec![Value::string("cpu")]));
    for _ in 0..20 {
        jsdom::drain_microtasks();
        if !states.borrow().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    observer.call_method("disconnect", vec![]);
    w3cos_runtime::pressure_web::reset_realm();
    let backend = w3cos_runtime::pressure_web::platform_backend_name();
    match states.borrow().first() {
        Some(state) if matches!(state.as_str(), "nominal" | "fair" | "serious" | "critical") => {
            (format!("{backend} {state}"), true)
        }
        Some(state) => (format!("{backend} {state}"), false),
        None if backend == "unavailable" => ("unavailable".into(), true),
        None => (format!("{backend} no sample"), true),
    }
}

fn gamepad_probe() -> (String, bool) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        w3cos_runtime::gamepad_web::get_gamepads_value().call(Value::Undefined, vec![])
    }));
    match result {
        Ok(list) => {
            let backend = w3cos_runtime::gamepad_web::platform_backend_name();
            let length = list.get_property("length").to_u32();
            let mut connected = 0u32;
            for index in 0..length {
                if !list.get_property(&index.to_string()).is_null() {
                    connected += 1;
                }
            }
            (
                format!("{backend} connected {connected}"),
                backend != "gilrs-unavailable",
            )
        }
        Err(_) => ("call failed".into(), false),
    }
}

fn row(label: &str, detail: &str, ok: bool) {
    let line = dom::create_element("div");
    dom::set_style_property(line, "display", "flex");
    dom::set_style_property(line, "align-items", "center");
    dom::set_style_property(line, "height", "44px");
    dom::set_style_property(line, "margin", "8px 16px");
    dom::set_style_property(line, "padding", "0 16px");
    dom::set_style_property(line, "border-radius", "8px");
    dom::set_style_property(line, "background", if ok { "#1f6b45" } else { "#8a5a12" });
    dom::set_style_property(line, "color", "#f4f7f8");
    dom::set_style_property(line, "font-size", "18px");
    let text = dom::create_text_node(&format!("{label}  {detail}"));
    dom::append_child(line, text);
    dom::append_child(dom::body_id(), line);
    println!("{label}: {detail}");
}

fn tcp_echo() -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let port = listener.local_addr().map_err(|err| err.to_string())?.port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().map_err(|err| err.to_string())?;
        let mut buffer = [0u8; 16];
        let count = stream.read(&mut buffer).map_err(|err| err.to_string())?;
        stream
            .write_all(&buffer[..count])
            .map_err(|err| err.to_string())?;
        Ok::<_, String>(())
    });
    let socket = w3cos_core::class::construct(
        &tcp_socket_class(),
        vec![Value::string("127.0.0.1"), Value::Number(f64::from(port))],
    );
    let opened = await_value(socket.get_property("opened"))?;
    let writer = opened
        .get_property("writable")
        .call_method("getWriter", vec![]);
    let bytes = w3cos_core::binary::array_buffer_value(b"ping".to_vec());
    let chunk = w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Uint8Array"),
        vec![bytes],
    );
    await_value(writer.call_method("write", vec![chunk]))?;
    let reader = opened
        .get_property("readable")
        .call_method("getReader", vec![]);
    let read = await_value(reader.call_method("read", vec![]))?;
    let echoed = w3cos_core::binary::bytes_of(&read.get_property("value")).unwrap_or_default();
    let _ = server.join();
    Ok(String::from_utf8_lossy(&echoed).to_string())
}

fn webnn_add() -> Result<String, String> {
    let context = await_value(ml_value().call_method("createContext", vec![]))?;
    let builder = w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
    let shape = Value::object(HashMap::from([
        ("dataType".into(), Value::string("float32")),
        ("dimensions".into(), Value::array(vec![Value::Number(2.0)])),
    ]));
    let input = builder.call_method("input", vec![Value::string("a"), shape.clone()]);
    let constant_bytes = [1.0f32, 2.0]
        .into_iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    let constant = builder.call_method(
        "constant",
        vec![
            shape,
            w3cos_core::class::construct(
                &w3cos_core::binary::typed_array_class("Float32Array"),
                vec![w3cos_core::binary::array_buffer_value(constant_bytes)],
            ),
        ],
    );
    let added = builder.call_method("add", vec![input, constant]);
    let graph = await_value(builder.call_method(
        "build",
        vec![Value::object(HashMap::from([("output".into(), added)]))],
    ))?;
    let feed_bytes = [3.0f32, 4.0]
        .into_iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    let feeds = Value::object(HashMap::from([(
        "a".into(),
        w3cos_core::class::construct(
            &w3cos_core::binary::typed_array_class("Float32Array"),
            vec![w3cos_core::binary::array_buffer_value(feed_bytes)],
        ),
    )]));
    let results = await_value(context.call_method("compute", vec![graph, feeds]))?;
    let output = results.get_property("output");
    let bytes = w3cos_core::binary::bytes_of(&output).unwrap_or_default();
    let values = bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join(",");
    Ok(values)
}

fn device_probe(kind: &str) -> (String, bool) {
    let manager = if kind == "hid" {
        device_access_web::hid_value()
    } else {
        device_access_web::usb_value()
    };
    let summary = if kind == "hid" {
        device_access_web::hid_backend_summary()
    } else {
        device_access_web::usb_backend_summary()
    };
    let listed = await_value(manager.call_method("getDevices", vec![]));
    let requested = await_value(manager.call_method(
        "requestDevice",
        vec![Value::object(HashMap::from([(
            "filters".into(),
            Value::array(vec![]),
        )]))],
    ));
    let list_len = listed
        .as_ref()
        .map(|devices| devices.get_property("length").to_number())
        .unwrap_or(-1.0);
    let request_error = match &requested {
        Ok(_) => "unexpected success".to_string(),
        Err(err) => err.clone(),
    };
    let ok =
        list_len == 0.0 && matches!(request_error.as_str(), "NotFoundError" | "NotAllowedError");
    (
        format!("{summary} devices {list_len} request {request_error}"),
        ok,
    )
}

fn sensor_probe() -> (String, bool) {
    w3cos_runtime::orientation_web::set_permission_granted(true);
    capability_gate::grant("accelerometer");
    let sensor = w3cos_core::class::construct(
        &w3cos_runtime::sensors_web::accelerometer_class(),
        vec![Value::object(HashMap::from([(
            "frequency".into(),
            Value::Number(10.0),
        )]))],
    );
    let error = Rc::new(RefCell::new(String::new()));
    let error_slot = Rc::clone(&error);
    sensor.call_method(
        "addEventListener",
        vec![
            Value::string("error"),
            Value::function(move |_, args| {
                *error_slot.borrow_mut() = args
                    .first()
                    .map(|event| {
                        event
                            .get_property("error")
                            .get_property("name")
                            .to_js_string()
                    })
                    .unwrap_or_default();
                Value::Undefined
            }),
        ],
    );
    sensor.call_method("start", vec![]);
    for _ in 0..30 {
        jsdom::drain_microtasks();
        if sensor.get_property("hasReading").to_bool() || !error.borrow().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    let has_reading = sensor.get_property("hasReading").to_bool();
    let text = if has_reading {
        format!(
            "x {} y {} z {}",
            sensor.get_property("x").to_number(),
            sensor.get_property("y").to_number(),
            sensor.get_property("z").to_number()
        )
    } else if error.borrow().is_empty() {
        "no live sample".to_string()
    } else {
        error.borrow().clone()
    };
    let ok = has_reading || error.borrow().as_str() == "NotReadableError";
    sensor.call_method("stop", vec![]);
    w3cos_runtime::orientation_web::reset();
    w3cos_runtime::sensors_web::reset();
    (text, ok)
}

fn geolocation_probe() -> (String, bool) {
    let geo = w3cos_runtime::geolocation_web::geolocation_value();
    let denied = Rc::new(RefCell::new(0.0));
    let denied_slot = Rc::clone(&denied);
    geo.call_method(
        "getCurrentPosition",
        vec![
            Value::Undefined,
            Value::function(move |_, args| {
                *denied_slot.borrow_mut() = args
                    .first()
                    .map(|error| error.get_property("code").to_number())
                    .unwrap_or(0.0);
                Value::Undefined
            }),
            Value::object(HashMap::from([("timeout".into(), Value::Number(200.0))])),
        ],
    );
    jsdom::drain_microtasks();
    if *denied.borrow() != 1.0 {
        return (format!("deny {}", denied.borrow()), false);
    }

    capability_gate::grant("geolocation");
    let outcome: Rc<RefCell<Option<Result<(f64, f64, f64), f64>>>> = Rc::new(RefCell::new(None));
    let success_slot = Rc::clone(&outcome);
    let error_slot = Rc::clone(&outcome);
    geo.call_method(
        "getCurrentPosition",
        vec![
            Value::function(move |_, args| {
                let coords = args
                    .first()
                    .cloned()
                    .unwrap_or_default()
                    .get_property("coords");
                *success_slot.borrow_mut() = Some(Ok((
                    coords.get_property("latitude").to_number(),
                    coords.get_property("longitude").to_number(),
                    coords.get_property("accuracy").to_number(),
                )));
                Value::Undefined
            }),
            Value::function(move |_, args| {
                *error_slot.borrow_mut() = Some(Err(args
                    .first()
                    .map(|error| error.get_property("code").to_number())
                    .unwrap_or(0.0)));
                Value::Undefined
            }),
            Value::object(HashMap::from([
                ("timeout".into(), Value::Number(1_500.0)),
                ("maximumAge".into(), Value::Number(0.0)),
                ("enableHighAccuracy".into(), Value::Bool(false)),
            ])),
        ],
    );
    for _ in 0..40 {
        jsdom::drain_microtasks();
        if outcome.borrow().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let report = match outcome.borrow().clone() {
        Some(Ok((latitude, longitude, accuracy)))
            if latitude.is_finite()
                && longitude.is_finite()
                && accuracy.is_finite()
                && accuracy >= 0.0 =>
        {
            (
                format!("{latitude:.5},{longitude:.5} ±{accuracy:.0}m"),
                true,
            )
        }
        Some(Err(code)) if code == 1.0 || code == 2.0 || code == 3.0 => {
            (format!("code {code}"), true)
        }
        Some(Ok(_)) => ("non-finite fix".to_string(), false),
        Some(Err(code)) => (format!("code {code}"), false),
        None => ("no response".to_string(), false),
    };
    w3cos_runtime::geolocation_web::reset();
    report
}

fn bluetooth_probe() -> (String, bool) {
    let bluetooth = w3cos_runtime::bluetooth_web::bluetooth_value();
    let request = Value::object(HashMap::from([(
        "acceptAllDevices".into(),
        Value::Bool(true),
    )]));
    let denied = await_value(bluetooth.call_method("requestDevice", vec![request.clone()]));
    if matches!(denied.as_ref(), Err(name) if name == "NotSupportedError") {
        return ("NotSupportedError".to_string(), true);
    }
    let denied_ok = matches!(denied.as_ref(), Err(name) if name == "NotAllowedError");
    capability_gate::grant("bluetooth");
    let available = await_value(bluetooth.call_method("getAvailability", vec![]));
    let available_text = match &available {
        Ok(value) => format!("available {}", value.to_bool()),
        Err(err) => err.clone(),
    };
    let found = await_value(bluetooth.call_method("requestDevice", vec![request]));
    let detail = match &found {
        Ok(device) => format!(
            "{available_text}; {}",
            device.get_property("id").to_js_string()
        ),
        Err(err) => format!("{available_text}; {err}"),
    };
    let ok = denied_ok
        && available
            .as_ref()
            .is_ok_and(|value| value.as_bool().is_some())
        && match &found {
            Ok(device) => device.get_property("id").to_js_string().starts_with("ble:"),
            Err(err) => err == "NotFoundError",
        };
    (detail, ok)
}

fn camera_probe() -> (String, bool) {
    capability_gate::grant("camera");
    let media = w3cos_runtime::media_devices_web::media_devices_value();
    let opened = await_value(media.call_method(
        "getUserMedia",
        vec![Value::object(HashMap::from([(
            "video".into(),
            Value::Bool(true),
        )]))],
    ));
    let result = match opened {
        Ok(stream) => {
            let track = stream
                .call_method("getVideoTracks", vec![])
                .get_property("0");
            let settings = track.call_method("getSettings", vec![]);
            let width = settings.get_property("width").to_number();
            let height = settings.get_property("height").to_number();
            let label = track.get_property("label").to_js_string();
            track.call_method("stop", vec![]);
            (
                format!("{label} {width}x{height}"),
                width > 0.0 && height > 0.0,
            )
        }
        Err(err) => {
            let honest = matches!(
                err.as_str(),
                "NotFoundError" | "NotAllowedError" | "NotReadableError" | "OverconstrainedError"
            );
            (err, honest)
        }
    };
    w3cos_runtime::media_devices_web::reset();
    result
}

fn main() {
    dom::reset_document();
    jsdom::reset_bridge();
    capability_gate::reset();
    platform_host::reset_overrides();
    direct_sockets_web::reset_realm();
    webnn_web::reset_realm();
    w3cos_extensions::reset_realm();

    let namespace = namespace_value();
    let serial_before = await_value(
        w3cos_runtime::device_access_web::serial_value().call_method("requestPort", vec![]),
    );
    let midi_before = await_value(
        w3cos_runtime::midi_web::request_midi_access_value().call(Value::Undefined, vec![]),
    );

    let denied = await_value(namespace.get_property("process").call_method(
        "exec",
        vec![Value::object(HashMap::from([(
            "file".into(),
            Value::string("/bin/echo"),
        )]))],
    ));

    for name in [
        "w3cos-process",
        "window-management",
        "battery",
        "w3cos-global-shortcuts",
        "w3cos-tray",
        "display-capture",
        "direct-sockets",
        "webnn",
        "w3cos-keyring",
        "serial",
        "midi",
    ] {
        capability_gate::grant(name);
    }

    let echoed = await_value(namespace.get_property("process").call_method(
        "exec",
        vec![Value::object(HashMap::from([
            ("file".into(), Value::string("/bin/echo")),
            (
                "args".into(),
                Value::array(vec![Value::string("native-gaps")]),
            ),
        ]))],
    ));
    let screens = await_value(w3cos_runtime::screen_details_web::get_screen_details());
    let battery =
        await_value(w3cos_runtime::battery_web::get_battery_value().call(Value::Undefined, vec![]));
    let hits = Rc::new(RefCell::new(0u32));
    let hits_for_callback = Rc::clone(&hits);
    let shortcut = await_value(namespace.get_property("shortcuts").call_method(
        "register",
        vec![
            Value::string("Control+Shift+K"),
            Value::function(move |_, _| {
                *hits_for_callback.borrow_mut() += 1;
                Value::Undefined
            }),
            Value::object(HashMap::from([("global".into(), Value::Bool(false))])),
        ],
    ));
    if shortcut.is_ok() {
        dispatch_accelerator("Control+Shift+K");
    }
    let keyring = await_value(namespace.get_property("keyring").call_method(
        "set",
        vec![Value::string("native-gaps"), Value::string("probe")],
    ));
    let keyring_read = if keyring.is_ok() {
        let read = await_value(
            namespace
                .get_property("keyring")
                .call_method("get", vec![Value::string("native-gaps")]),
        );
        let _ = await_value(
            namespace
                .get_property("keyring")
                .call_method("delete", vec![Value::string("native-gaps")]),
        );
        read
    } else {
        keyring.clone()
    };
    let tray = await_value(namespace.get_property("tray").call_method(
        "show",
        vec![Value::object(HashMap::from([(
            "tooltip".into(),
            Value::string("w3cos native gaps"),
        )]))],
    ));
    if let Ok(handle) = &tray {
        let _ = await_value(handle.call_method("remove", vec![]));
    }
    let serial_after = await_value(
        w3cos_runtime::device_access_web::serial_value().call_method(
            "requestPort",
            vec![Value::object(HashMap::from([(
                "filters".into(),
                Value::array(vec![Value::object(HashMap::from([
                    ("usbVendorId".into(), Value::Number(65535.0)),
                    ("usbProductId".into(), Value::Number(65535.0)),
                ]))]),
            )]))],
        ),
    );
    let midi_after = await_value(
        w3cos_runtime::midi_web::request_midi_access_value().call(Value::Undefined, vec![]),
    );
    let capture = await_value(
        namespace
            .get_property("agent")
            .call_method("captureScreen", vec![]),
    );
    let tcp = tcp_echo();
    let webnn = webnn_add();
    let hid = device_probe("hid");
    let usb = device_probe("usb");
    let pressure = pressure_probe();
    let netinfo = network_information_probe();
    let permissions = permissions_probe();
    let eyedropper = eyedropper_probe();
    let badging = badging_probe();

    dom::set_style_property(dom::body_id(), "margin", "0");
    dom::set_style_property(dom::body_id(), "background", "#101418");
    let title = dom::create_element("div");
    dom::set_style_property(title, "color", "#f4f7f8");
    dom::set_style_property(title, "font-size", "22px");
    dom::set_style_property(title, "padding", "16px 16px 4px");
    dom::append_child(title, dom::create_text_node("w3cos native gaps"));
    dom::append_child(dom::body_id(), title);

    let denied_text = match &denied {
        Ok(_) => "unexpected success".to_string(),
        Err(err) => err.clone(),
    };
    row(
        "process denied",
        &denied_text,
        denied_text == "NotAllowedError",
    );
    let exec_text = match &echoed {
        Ok(value) => value.get_property("stdout").to_js_string(),
        Err(err) => err.clone(),
    };
    row(
        "process exec",
        &exec_text,
        exec_text.contains("native-gaps"),
    );
    let screen_text = match &screens {
        Ok(details) => {
            let screen = details.get_property("currentScreen");
            format!(
                "{} {}x{}",
                screen.get_property("label").to_js_string(),
                screen.get_property("width").to_number(),
                screen.get_property("height").to_number()
            )
        }
        Err(err) => err.clone(),
    };
    row("screens", &screen_text, screens.is_ok());
    let battery_text = match &battery {
        Ok(manager) => format!(
            "level {} charging {}",
            manager.get_property("level").to_number(),
            manager.get_property("charging").to_bool()
        ),
        Err(err) => err.clone(),
    };
    let battery_ok = match &battery {
        Ok(_) => true,
        Err(err) => err != "NotAllowedError",
    };
    row("battery", &battery_text, battery_ok);
    row("cpu pressure", &pressure.0, pressure.1);
    row("netinfo", &netinfo.0, netinfo.1);
    row("permissions", &permissions.0, permissions.1);
    let shortcut_text = format!("hits {}", hits.borrow());
    row("shortcut", &shortcut_text, *hits.borrow() == 1);
    let tray_text = match &tray {
        Ok(handle) => format!(
            "id {} {}",
            handle.get_property("id").to_number(),
            handle.get_property("tooltip").to_js_string()
        ),
        Err(err) => err.clone(),
    };
    let keyring_text = match &keyring_read {
        Ok(value) if value.to_js_string() == "probe" => "stored".to_string(),
        Ok(_) => "mismatch".to_string(),
        Err(err) => err.clone(),
    };
    row(
        "keyring",
        &keyring_text,
        keyring_text == "stored" || keyring_text == "NotSupportedError",
    );
    let tray_ok = match &tray {
        Ok(_) => true,
        Err(err) => err == "NotSupportedError",
    };
    row("tray adapter", &tray_text, tray_ok);
    let capture_text = match &capture {
        Ok(image) => format!(
            "{}x{}",
            image.get_property("width").to_number(),
            image.get_property("height").to_number()
        ),
        Err(err) => err.clone(),
    };
    row("capture", &capture_text, capture.is_ok());
    let serial_before_text = match &serial_before {
        Ok(_) => "unexpected success".to_string(),
        Err(err) => err.clone(),
    };
    let serial_after_text = match &serial_after {
        Ok(_) => "unexpected success".to_string(),
        Err(err) => err.clone(),
    };
    row(
        "serial",
        &format!("{serial_before_text} / {serial_after_text}"),
        matches!(
            serial_before_text.as_str(),
            "NotAllowedError" | "NotFoundError"
        ) && serial_after_text == "NotFoundError",
    );
    let midi_before_text = match &midi_before {
        Ok(_) => "unexpected success".to_string(),
        Err(err) => err.clone(),
    };
    let midi_after_text = match &midi_after {
        Ok(access) => format!(
            "in {} out {}",
            access
                .get_property("inputs")
                .get_property("size")
                .to_number(),
            access
                .get_property("outputs")
                .get_property("size")
                .to_number()
        ),
        Err(err) => err.clone(),
    };
    row(
        "midi",
        &format!("{midi_before_text} / {midi_after_text}"),
        midi_before_text == "NotAllowedError" && midi_after.is_ok(),
    );
    row(
        "tcp echo",
        &tcp.clone().unwrap_or_else(|err| err),
        tcp.as_deref() == Ok("ping"),
    );
    row(
        "webnn add",
        &webnn.clone().unwrap_or_else(|err| err),
        webnn.as_deref() == Ok("4,6"),
    );
    let (gamepad_text, gamepad_ok) = gamepad_probe();
    row("gamepad", &gamepad_text, gamepad_ok);
    let (tts_text, tts_ok) = speech_synthesis_probe();
    row("speechSynthesis", &tts_text, tts_ok);
    row("EyeDropper", &eyedropper.0, eyedropper.1);
    row("Badging", &badging.0, badging.1);
    let (share_text, share_ok) = web_share_probe();
    row("webShare", &share_text, share_ok);
    let (dialogs_text, dialogs_ok) = window_dialogs_probe();
    row("windowDialogs", &dialogs_text, dialogs_ok);
    let (media_session_text, media_session_ok) = media_session_probe();
    row("mediaSession", &media_session_text, media_session_ok);
    row("hid", &hid.0, hid.1);
    row("usb", &usb.0, usb.1);
    let (sensor_text, sensor_ok) = sensor_probe();
    row("accelerometer", &sensor_text, sensor_ok);
    let (geo_text, geo_ok) = geolocation_probe();
    row("geolocation", &geo_text, geo_ok);
    let (bluetooth_text, bluetooth_ok) = bluetooth_probe();
    row("bluetooth", &bluetooth_text, bluetooth_ok);
    let (camera_text, camera_ok) = camera_probe();
    row("camera", &camera_text, camera_ok);

    let frame = render_document_rgba_cpu(960, 1380).expect("cpu frame");
    let path = std::path::PathBuf::from("/opt/cursor/artifacts/native-gaps.png");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    headless::write_frame_png(&path, &frame).expect("png");
    let copy = std::path::PathBuf::from("/tmp/native-gaps.png");
    headless::write_frame_png(&copy, &frame).expect("png copy");
    println!("wrote {}", path.display());
}
