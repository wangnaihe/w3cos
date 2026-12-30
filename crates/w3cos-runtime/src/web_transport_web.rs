//! WebSocketStream over the native RFC 6455 client, and WebTransport stubs.
//!
//! `WebSocketStream` adapts the existing `tungstenite` transport to WHATWG
//! streams. `WebTransport` still rejects until an HTTP/3/QUIC adapter exists.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use url::Url;
use w3cos_core::Value;

use crate::jsdom::{
    WeakRealmObject, disconnect_realm_class, realm_function, register_weak_realm_object,
    upgrade_realm_object,
};
use crate::websocket::{ConnectOptions, ReadyState, WebSocket, WebSocketEvent};

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    static VALUES: RefCell<Vec<WeakRealmObject>> = const { RefCell::new(Vec::new()) };
    static STREAMS: RefCell<Vec<Rc<RefCell<StreamInner>>>> = const { RefCell::new(Vec::new()) };
    static WARNING_EMITTED: Cell<bool> = const { Cell::new(false) };
}

struct StreamInner {
    socket: WebSocket,
    value: Value,
    opened_resolve: Value,
    opened_reject: Value,
    closed_resolve: Value,
    closed_reject: Value,
    controller: Value,
    writable: Value,
    opened_settled: bool,
    closed_settled: bool,
    aborted: bool,
    close_requested: bool,
    readable_closed: bool,
}

fn realm_transport_function(callback: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    realm_function(crate::jsdom::realm_generation(), callback)
}

fn error(name: &str, message: &str) -> Value {
    w3cos_core::web::dom_exception_instance(message, name)
}

fn type_error(message: &str) -> Value {
    w3cos_core::error_instance("TypeError", vec![Value::string(message)])
}

fn throw_type(message: &str) -> ! {
    w3cos_core::throw_value(type_error(message))
}

fn warn_webtransport() {
    WARNING_EMITTED.with(|warned| {
        if !warned.replace(true) {
            eprintln!(
                "[w3cos] warning: WebTransport requires an HTTP/3/QUIC adapter; connection \
                 promises reject instead of reporting a fake session"
            );
        }
    });
}

fn unavailable(api: &str) -> Value {
    warn_webtransport();
    w3cos_core::promise::reject(vec![error(
        "NotSupportedError",
        &format!("{api} requires a native HTTP/3/QUIC transport adapter"),
    )])
}

fn require_url(args: &[Value], api: &str, secure_only: bool) -> String {
    if args.is_empty() {
        throw_type(&format!("{api} requires 1 argument"));
    }
    let url = args[0].to_js_string();
    let accepted = if secure_only {
        url.starts_with("https://")
    } else {
        ["http://", "https://", "ws://", "wss://"]
            .iter()
            .any(|scheme| url.starts_with(scheme))
    };
    if !accepted {
        w3cos_core::throw_value(error(
            "SyntaxError",
            &format!("{api} received an invalid transport URL"),
        ));
    }
    url
}

fn websocket_stream_url(raw: &str) -> Result<String, Value> {
    let parsed = Url::parse(raw).map_err(|_| {
        error(
            "SyntaxError",
            "WebSocketStream received an invalid transport URL",
        )
    })?;
    if parsed.cannot_be_a_base() || parsed.host_str().is_none() {
        return Err(error(
            "SyntaxError",
            "WebSocketStream received an invalid transport URL",
        ));
    }
    if parsed.fragment().is_some() {
        return Err(error(
            "SyntaxError",
            "WebSocketStream URL must not include a fragment",
        ));
    }
    let scheme = match parsed.scheme() {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        _ => {
            return Err(error(
                "SyntaxError",
                "WebSocketStream received an invalid transport URL",
            ));
        }
    };
    let mut converted = parsed;
    converted.set_scheme(scheme).map_err(|()| {
        error(
            "SyntaxError",
            "WebSocketStream received an invalid transport URL",
        )
    })?;
    Ok(converted.to_string())
}

fn is_valid_protocol(protocol: &str) -> bool {
    !protocol.is_empty()
        && protocol
            .bytes()
            .all(|byte| (0x21..=0x7E).contains(&byte) && byte != b',')
}

fn parse_protocols(options: &Value) -> Result<Vec<String>, Value> {
    let protocols = options.get_property("protocols");
    if protocols.is_undefined() {
        return Ok(Vec::new());
    }
    let list = if protocols.is_string() {
        vec![protocols.to_js_string()]
    } else if let Some(array) = protocols.as_array() {
        array
            .borrow()
            .iter()
            .map(|value| value.to_js_string())
            .collect::<Vec<_>>()
    } else {
        return Err(type_error(
            "WebSocketStream protocols must be a string or sequence of strings",
        ));
    };
    let mut seen = HashSet::new();
    for protocol in &list {
        if !is_valid_protocol(protocol) {
            return Err(error(
                "SyntaxError",
                "WebSocketStream received an invalid subprotocol",
            ));
        }
        if !seen.insert(protocol.clone()) {
            return Err(error(
                "SyntaxError",
                "WebSocketStream subprotocols must be unique",
            ));
        }
    }
    Ok(list)
}

fn parse_close_info(args: &[Value]) -> Result<(u16, String), Value> {
    let info = args.first().cloned().unwrap_or(Value::Undefined);
    if info.is_undefined() {
        return Ok((1000, String::new()));
    }
    if !info.is_object() {
        return Err(type_error("WebSocketStream close info must be an object"));
    }
    let code_value = info.get_property("closeCode");
    let code = if code_value.is_undefined() {
        1000
    } else {
        let code = code_value.to_u32();
        if code != 1000 && !(3000..=4999).contains(&code) {
            return Err(error(
                "InvalidAccessError",
                "WebSocketStream close code must be 1000 or in 3000..=4999",
            ));
        }
        code as u16
    };
    let reason_value = info.get_property("reason");
    let reason = if reason_value.is_undefined() {
        String::new()
    } else {
        reason_value.to_js_string()
    };
    if reason.len() > 123 {
        return Err(error(
            "SyntaxError",
            "WebSocketStream close reason exceeds 123 UTF-8 bytes",
        ));
    }
    Ok((code, reason))
}

fn abort_reason(signal: &Value) -> Value {
    let reason = signal.get_property("reason");
    if reason.is_object() && !reason.is_null() {
        return reason;
    }
    let message = if reason.is_undefined() || reason.is_null() {
        "The operation was aborted.".to_string()
    } else {
        reason.to_js_string()
    };
    error("AbortError", &message)
}

fn websocket_error(message: &str, close_code: Option<u16>, reason: &str) -> Value {
    let mut fields = HashMap::from([("reason".into(), Value::string(reason))]);
    if let Some(code) = close_code {
        fields.insert("closeCode".into(), Value::Number(f64::from(code)));
    }
    w3cos_core::class::construct(
        &crate::compat_web::class("WebSocketError"),
        vec![Value::string(message), Value::object(fields)],
    )
}

fn uint8_array(bytes: &[u8]) -> Value {
    let buffer = w3cos_core::binary::array_buffer_value(bytes.to_vec());
    w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Uint8Array"),
        vec![buffer],
    )
}

fn send_chunk(socket: &WebSocket, chunk: &Value) -> Result<(), String> {
    if chunk.is_string() {
        socket.send_text(chunk.to_js_string())
    } else if let Some(bytes) = w3cos_core::binary::bytes_of(chunk) {
        socket.send_binary(bytes)
    } else {
        socket.send_text(chunk.to_js_string())
    }
}

fn readable() -> Value {
    w3cos_core::class::construct(&crate::streams_web::readable_stream_class(), vec![])
}

fn writable() -> Value {
    w3cos_core::class::construct(&crate::streams_web::writable_stream_class(), vec![])
}

fn set_prototype(value: &Value, name: &'static str) {
    w3cos_core::class::set_prototype_of(value, &class_for(name).get_property("prototype"));
}

#[allow(dead_code)]
fn bidirectional_stream() -> Value {
    let value = Value::object(HashMap::from([
        ("readable".into(), readable()),
        ("writable".into(), writable()),
    ]));
    set_prototype(&value, "WebTransportBidirectionalStream");
    register_weak_realm_object(&VALUES, &value);
    value
}

fn datagram_stream() -> Value {
    let value = Value::object(HashMap::from([
        ("readable".into(), readable()),
        ("writable".into(), writable()),
        ("maxDatagramSize".into(), Value::Number(0.0)),
        ("incomingMaxAge".into(), Value::Null),
        ("outgoingMaxAge".into(), Value::Null),
        ("incomingHighWaterMark".into(), Value::Number(1.0)),
        ("outgoingHighWaterMark".into(), Value::Number(1.0)),
    ]));
    set_prototype(&value, "WebTransportDatagramDuplexStream");
    register_weak_realm_object(&VALUES, &value);
    value
}

fn deferred() -> (Value, Value, Value) {
    let resolve = Rc::new(RefCell::new(Value::Undefined));
    let reject = Rc::new(RefCell::new(Value::Undefined));
    let resolve_for_executor = Rc::clone(&resolve);
    let reject_for_executor = Rc::clone(&reject);
    let promise = w3cos_core::promise::new(vec![Value::function(move |_, args| {
        *resolve_for_executor.borrow_mut() = args.first().cloned().unwrap_or(Value::Undefined);
        *reject_for_executor.borrow_mut() = args.get(1).cloned().unwrap_or(Value::Undefined);
        Value::Undefined
    })]);
    (promise, resolve.borrow().clone(), reject.borrow().clone())
}

fn close_info(code: u16, reason: &str) -> Value {
    Value::object(HashMap::from([
        ("closeCode".into(), Value::Number(f64::from(code))),
        ("reason".into(), Value::string(reason)),
    ]))
}

fn settle_resolve(settled: &mut bool, resolve: &Value, value: Value) {
    if *settled {
        return;
    }
    *settled = true;
    resolve.call(Value::Undefined, vec![value]);
}

fn settle_reject(settled: &mut bool, reject: &Value, reason: Value) {
    if *settled {
        return;
    }
    *settled = true;
    reject.call(Value::Undefined, vec![reason]);
}

fn connection_streams(socket: WebSocket) -> (Value, Value, Value) {
    let controller_slot = Rc::new(RefCell::new(Value::Undefined));
    let start_slot = Rc::clone(&controller_slot);
    let source = Value::object(HashMap::new());
    source.set_property(
        "start",
        realm_transport_function(move |_, args| {
            *start_slot.borrow_mut() = args.first().cloned().unwrap_or(Value::Undefined);
            Value::Undefined
        }),
    );
    let cancel_socket = socket.clone();
    source.set_property(
        "cancel",
        realm_transport_function(move |_, _| {
            let _ = cancel_socket.close(1000, "");
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }),
    );
    let readable =
        w3cos_core::class::construct(&crate::streams_web::readable_stream_class(), vec![source]);
    let sink = Value::object(HashMap::new());
    let write_socket = socket.clone();
    sink.set_property(
        "write",
        realm_transport_function(move |_, args| {
            let chunk = args.first().cloned().unwrap_or(Value::Undefined);
            match send_chunk(&write_socket, &chunk) {
                Ok(()) => w3cos_core::promise::resolve(vec![Value::Undefined]),
                Err(message) => {
                    w3cos_core::promise::reject(vec![websocket_error(&message, None, "")])
                }
            }
        }),
    );
    let close_socket = socket.clone();
    sink.set_property(
        "close",
        realm_transport_function(move |_, _| {
            let _ = close_socket.close(1000, "");
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }),
    );
    let abort_socket = socket;
    sink.set_property(
        "abort",
        realm_transport_function(move |_, _| {
            let _ = abort_socket.close(1000, "");
            w3cos_core::promise::resolve(vec![Value::Undefined])
        }),
    );
    let writable =
        w3cos_core::class::construct(&crate::streams_web::writable_stream_class(), vec![sink]);
    let controller = controller_slot.borrow().clone();
    (readable, writable, controller)
}

fn close_readable(inner: &mut StreamInner) {
    if inner.readable_closed {
        return;
    }
    inner.readable_closed = true;
    let controller = inner.controller.clone();
    if !controller.is_undefined() {
        let _ = w3cos_core::catch_js(|| {
            controller.call_method("close", vec![]);
            Value::Undefined
        });
    }
}

fn error_readable(inner: &mut StreamInner, reason: Value) {
    if inner.readable_closed {
        return;
    }
    inner.readable_closed = true;
    let controller = inner.controller.clone();
    if !controller.is_undefined() {
        let _ = w3cos_core::catch_js(|| {
            controller.call_method("error", vec![reason]);
            Value::Undefined
        });
    }
}

fn error_writable(inner: &StreamInner, reason: Value) {
    let writable = inner.writable.clone();
    if !writable.is_undefined() {
        let _ = w3cos_core::catch_js(|| {
            writable.call_method("abort", vec![reason]);
            Value::Undefined
        });
    }
}

fn enqueue_message(inner: &StreamInner, chunk: Value) {
    if inner.readable_closed || inner.aborted {
        return;
    }
    let controller = inner.controller.clone();
    if controller.is_undefined() {
        return;
    }
    let _ = w3cos_core::catch_js(|| {
        controller.call_method("enqueue", vec![chunk]);
        Value::Undefined
    });
}

fn handle_event(handle: &Rc<RefCell<StreamInner>>, event: WebSocketEvent) {
    match event {
        WebSocketEvent::Open => {
            let inner = handle.borrow_mut();
            if inner.opened_settled || inner.aborted || inner.close_requested {
                return;
            }
            let socket = inner.socket.clone();
            let protocol = socket.protocol();
            let extensions = socket.extensions();
            drop(inner);
            let (readable, writable, controller) = connection_streams(socket.clone());
            register_weak_realm_object(&VALUES, &readable);
            register_weak_realm_object(&VALUES, &writable);
            let info = Value::object(HashMap::from([
                ("readable".into(), readable),
                ("writable".into(), writable.clone()),
                ("extensions".into(), Value::string(&extensions)),
                ("protocol".into(), Value::string(&protocol)),
            ]));
            let mut inner = handle.borrow_mut();
            inner.controller = controller;
            inner.writable = writable;
            let resolve = inner.opened_resolve.clone();
            settle_resolve(&mut inner.opened_settled, &resolve, info);
        }
        WebSocketEvent::Text(text) => {
            enqueue_message(&handle.borrow(), Value::string(&text));
        }
        WebSocketEvent::Binary(bytes) => {
            enqueue_message(&handle.borrow(), uint8_array(&bytes));
        }
        WebSocketEvent::Error(_) => {}
        WebSocketEvent::Close {
            code,
            reason,
            was_clean,
        } => {
            let mut inner = handle.borrow_mut();
            if inner.aborted {
                close_readable(&mut inner);
                return;
            }
            let failure = websocket_error(
                if was_clean {
                    "WebSocket closed"
                } else {
                    "WebSocket connection failed"
                },
                if was_clean { None } else { Some(code) },
                &reason,
            );
            if !inner.opened_settled {
                let reject = inner.opened_reject.clone();
                settle_reject(&mut inner.opened_settled, &reject, failure.clone());
            }
            if was_clean {
                close_readable(&mut inner);
                let resolve = inner.closed_resolve.clone();
                settle_resolve(
                    &mut inner.closed_settled,
                    &resolve,
                    close_info(code, &reason),
                );
            } else {
                error_readable(&mut inner, failure.clone());
                error_writable(&inner, failure.clone());
                let reject = inner.closed_reject.clone();
                settle_reject(&mut inner.closed_settled, &reject, failure);
            }
        }
    }
}

/// Deliver queued native WebSocketStream events onto the JavaScript thread.
pub fn poll_js_events() -> usize {
    let handles = STREAMS.with(|streams| streams.borrow().clone());
    let mut delivered = 0;
    for handle in &handles {
        let socket = handle.borrow().socket.clone();
        for event in socket.poll_events() {
            delivered += 1;
            handle_event(handle, event);
        }
    }
    STREAMS.with(|streams| {
        streams
            .borrow_mut()
            .retain(|handle| handle.borrow().socket.ready_state() != ReadyState::Closed);
    });
    delivered
}

/// Whether an active WebSocketStream still needs event-loop polling.
pub fn has_pending_js_streams() -> bool {
    STREAMS.with(|streams| !streams.borrow().is_empty())
}

fn bind_abort_signal(signal: Value, handle: Rc<RefCell<StreamInner>>) {
    if signal.is_undefined() {
        return;
    }
    let signal_for_listener = signal.clone();
    signal.call_method(
        "addEventListener",
        vec![
            Value::string("abort"),
            realm_transport_function(move |_, _| {
                abort_stream(&handle, abort_reason(&signal_for_listener));
                Value::Undefined
            }),
        ],
    );
}

fn abort_stream(handle: &Rc<RefCell<StreamInner>>, reason: Value) {
    let mut inner = handle.borrow_mut();
    if inner.aborted || inner.closed_settled {
        return;
    }
    inner.aborted = true;
    let socket = inner.socket.clone();
    let opened_reject = inner.opened_reject.clone();
    let closed_reject = inner.closed_reject.clone();
    settle_reject(&mut inner.opened_settled, &opened_reject, reason.clone());
    settle_reject(&mut inner.closed_settled, &closed_reject, reason);
    close_readable(&mut inner);
    drop(inner);
    socket.abort_handshake();
}

fn close_stream(handle: &Rc<RefCell<StreamInner>>, args: Vec<Value>) -> Value {
    match parse_close_info(&args) {
        Ok((code, reason)) => {
            let mut inner = handle.borrow_mut();
            if inner.closed_settled || inner.aborted {
                return Value::Undefined;
            }
            inner.close_requested = true;
            let socket = inner.socket.clone();
            drop(inner);
            let _ = socket.close(code, reason);
            Value::Undefined
        }
        Err(error) => w3cos_core::throw_value(error),
    }
}

fn stream_value(url: String, opened: Value, closed: Value, close: Value) -> Value {
    let value = Value::object(HashMap::from([
        ("url".into(), Value::string(&url)),
        ("opened".into(), opened),
        ("closed".into(), closed),
    ]));
    value.set_property("close", close);
    set_prototype(&value, "WebSocketStream");
    register_weak_realm_object(&VALUES, &value);
    value
}

fn web_socket_stream(args: Vec<Value>) -> Value {
    if args.is_empty() {
        throw_type("WebSocketStream requires 1 argument");
    }
    let url = match websocket_stream_url(&args[0].to_js_string()) {
        Ok(url) => url,
        Err(error) => w3cos_core::throw_value(error),
    };
    let options = args.get(1).cloned().unwrap_or(Value::Undefined);
    if !options.is_undefined() && !options.is_object() {
        throw_type("WebSocketStream options must be an object");
    }
    let protocols = match parse_protocols(&options) {
        Ok(protocols) => protocols,
        Err(error) => w3cos_core::throw_value(error),
    };
    let signal = options.get_property("signal");
    if !signal.is_undefined()
        && !w3cos_core::class::instance_of(&signal, &crate::fetch::abort_signal_class())
    {
        throw_type("WebSocketStream signal must be an AbortSignal");
    }
    if !signal.is_undefined() && signal.get_property("aborted").to_bool() {
        let reason = abort_reason(&signal);
        return stream_value(
            url,
            w3cos_core::promise::reject(vec![reason.clone()]),
            w3cos_core::promise::reject(vec![reason]),
            realm_transport_function(|_, _| Value::Undefined),
        );
    }

    let socket = WebSocket::connect_with(url.clone(), ConnectOptions { protocols });
    let (opened, opened_resolve, opened_reject) = deferred();
    let (closed, closed_resolve, closed_reject) = deferred();
    let handle = Rc::new(RefCell::new(StreamInner {
        socket,
        value: Value::Undefined,
        opened_resolve,
        opened_reject,
        closed_resolve,
        closed_reject,
        controller: Value::Undefined,
        writable: Value::Undefined,
        opened_settled: false,
        closed_settled: false,
        aborted: false,
        close_requested: false,
        readable_closed: false,
    }));
    let handle_for_close = Rc::clone(&handle);
    let value = stream_value(
        url,
        opened,
        closed,
        realm_transport_function(move |_, args| close_stream(&handle_for_close, args)),
    );
    handle.borrow_mut().value = value.clone();
    bind_abort_signal(signal, Rc::clone(&handle));
    STREAMS.with(|streams| streams.borrow_mut().push(handle));
    value
}

fn web_transport(args: Vec<Value>) -> Value {
    require_url(&args, "WebTransport", true);
    let value = Value::object(HashMap::from([
        ("incomingUnidirectionalStreams".into(), readable()),
        ("incomingBidirectionalStreams".into(), readable()),
        ("datagrams".into(), datagram_stream()),
        ("ready".into(), unavailable("WebTransport.ready")),
        ("closed".into(), unavailable("WebTransport.closed")),
        ("protocol".into(), Value::string("")),
    ]));
    value.set_property("close", realm_transport_function(|_, _| Value::Undefined));
    value.set_property(
        "createBidirectionalStream",
        realm_transport_function(|_, _| unavailable("WebTransport.createBidirectionalStream")),
    );
    value.set_property(
        "createUnidirectionalStream",
        realm_transport_function(|_, _| unavailable("WebTransport.createUnidirectionalStream")),
    );
    set_prototype(&value, "WebTransport");
    register_weak_realm_object(&VALUES, &value);
    value
}

fn web_transport_error(args: Vec<Value>) -> Value {
    let init = args.first().cloned().unwrap_or(Value::Undefined);
    if !init.is_undefined() && !init.is_object() {
        throw_type("WebTransportError init must be an object");
    }
    let message = init.get_property("message").to_js_string();
    let value = error("WebTransportError", &message);
    let source = init.get_property("source");
    value.set_property(
        "source",
        if source.is_undefined() {
            Value::string("stream")
        } else {
            Value::string(&source.to_js_string())
        },
    );
    let code = init.get_property("streamErrorCode");
    value.set_property(
        "streamErrorCode",
        if code.is_undefined() {
            Value::Null
        } else {
            code
        },
    );
    set_prototype(&value, "WebTransportError");
    register_weak_realm_object(&VALUES, &value);
    value
}

fn build_class(name: &'static str) -> Value {
    let constructor = match name {
        "WebSocketStream" => realm_transport_function(|_, args| web_socket_stream(args)),
        "WebTransport" => realm_transport_function(|_, args| web_transport(args)),
        "WebTransportError" => realm_transport_function(|_, args| web_transport_error(args)),
        _ => realm_transport_function(move |_, _| {
            throw_type(&format!("Illegal constructor: {name}"))
        }),
    };
    constructor.set_property("name", Value::string(name));
    let prototype = Value::object(HashMap::from([("constructor".into(), constructor.clone())]));
    let members: &[&str] = match name {
        "WebSocketStream" => &["url", "opened", "closed", "close"],
        "WebTransport" => &[
            "incomingUnidirectionalStreams",
            "incomingBidirectionalStreams",
            "datagrams",
            "ready",
            "closed",
            "close",
            "createBidirectionalStream",
            "createUnidirectionalStream",
            "protocol",
        ],
        "WebTransportBidirectionalStream" => &["readable", "writable"],
        "WebTransportDatagramDuplexStream" => &[
            "readable",
            "writable",
            "maxDatagramSize",
            "incomingMaxAge",
            "outgoingMaxAge",
            "incomingHighWaterMark",
            "outgoingHighWaterMark",
        ],
        "WebTransportError" => &["streamErrorCode", "source"],
        _ => &[],
    };
    for member in members {
        prototype.set_property(member, Value::Undefined);
    }
    if name == "WebTransportError" {
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::unsupported::dom_exception_class().get_property("prototype"),
        );
    }
    constructor.set_property("prototype", prototype);
    constructor
}

pub fn class_for(name: &'static str) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let class = build_class(name);
        classes.borrow_mut().insert(name.into(), class.clone());
        class
    })
}

pub const INTERFACES: &[&str] = &[
    "WebSocketStream",
    "WebTransport",
    "WebTransportBidirectionalStream",
    "WebTransportDatagramDuplexStream",
    "WebTransportError",
];

pub fn reset() {
    let streams = STREAMS.with(|streams| std::mem::take(&mut *streams.borrow_mut()));
    for handle in streams {
        let socket = handle.borrow().socket.clone();
        let _ = socket.close(1001, "page navigation");
        socket.poll_events();
        let inner = handle.borrow();
        for reference in ["opened", "closed", "close"] {
            inner.value.set_property(reference, Value::Undefined);
        }
    }
    VALUES.with(|values| {
        for value in values
            .borrow_mut()
            .drain(..)
            .filter_map(|value| upgrade_realm_object(&value))
        {
            for reference in [
                "readable",
                "writable",
                "opened",
                "closed",
                "incomingUnidirectionalStreams",
                "incomingBidirectionalStreams",
                "datagrams",
                "ready",
                "close",
                "createBidirectionalStream",
                "createUnidirectionalStream",
                "protocol",
                "source",
                "streamErrorCode",
            ] {
                value.set_property(reference, Value::Undefined);
            }
        }
    });
    let classes = CLASSES.with(|classes| std::mem::take(&mut *classes.borrow_mut()));
    for class in classes.into_values() {
        disconnect_realm_class(class);
    }
    WARNING_EMITTED.with(|warned| warned.set(false));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;
    use std::time::{Duration, Instant};
    use tungstenite::protocol::Message;

    fn reset_realm() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
    }

    fn construct_stream(url: &str, options: Value) -> Value {
        let mut args = vec![Value::string(url)];
        if !options.is_undefined() {
            args.push(options);
        }
        w3cos_core::class::construct(&class_for("WebSocketStream"), args)
    }

    fn await_promise(promise: &Value) -> Result<Value, Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            crate::jsdom::drain_microtasks();
            match w3cos_core::promise::status(promise) {
                Some(w3cos_core::promise::PromiseStatus::Fulfilled(value)) => return Ok(value),
                Some(w3cos_core::promise::PromiseStatus::Rejected(reason)) => return Err(reason),
                _ => {}
            }
            if Instant::now() >= deadline {
                panic!("promise timed out");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn echo_server() -> (u16, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            loop {
                match socket.read() {
                    Ok(Message::Text(text)) => socket.send(Message::Text(text)).unwrap(),
                    Ok(Message::Binary(bytes)) => socket.send(Message::Binary(bytes)).unwrap(),
                    Ok(Message::Close(frame)) => {
                        let _ = socket.close(frame);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
        (port, server)
    }

    #[test]
    fn websocket_stream_keeps_url_and_rejects_preaborted_handshake() {
        reset_realm();
        let signal = crate::fetch::abort_signal_class().call_method("abort", vec![]);
        let stream = construct_stream(
            "ws://example.test/socket",
            Value::object(HashMap::from([("signal".into(), signal)])),
        );
        assert_eq!(
            stream.get_property("url").to_js_string(),
            "ws://example.test/socket"
        );
        assert!(w3cos_core::class::instance_of(
            &stream,
            &class_for("WebSocketStream")
        ));
        let opened = await_promise(&stream.get_property("opened")).unwrap_err();
        assert_eq!(opened.get_property("name").to_js_string(), "AbortError");
        let closed = await_promise(&stream.get_property("closed")).unwrap_err();
        assert_eq!(closed.get_property("name").to_js_string(), "AbortError");
    }

    #[test]
    fn websocket_stream_converts_http_url_and_rejects_fragments() {
        reset_realm();
        let signal = crate::fetch::abort_signal_class().call_method("abort", vec![]);
        let stream = construct_stream(
            "http://example.test/socket",
            Value::object(HashMap::from([("signal".into(), signal)])),
        );
        assert_eq!(
            stream.get_property("url").to_js_string(),
            "ws://example.test/socket"
        );
        let thrown = w3cos_core::catch_js(|| {
            construct_stream("ws://example.test/socket#frag", Value::Undefined)
        })
        .unwrap_err();
        assert_eq!(thrown.get_property("name").to_js_string(), "SyntaxError");
        let invalid =
            w3cos_core::catch_js(|| construct_stream("not-a-url", Value::Undefined)).unwrap_err();
        assert_eq!(invalid.get_property("name").to_js_string(), "SyntaxError");
    }

    #[test]
    fn websocket_stream_text_and_binary_round_trip() {
        reset_realm();
        let (port, server) = echo_server();
        let stream = construct_stream(&format!("ws://127.0.0.1:{port}"), Value::Undefined);
        let opened = await_promise(&stream.get_property("opened")).unwrap();
        assert_eq!(opened.get_property("protocol").to_js_string(), "");
        let writer = opened
            .get_property("writable")
            .call_method("getWriter", vec![]);
        let reader = opened
            .get_property("readable")
            .call_method("getReader", vec![]);
        await_promise(&writer.call_method("write", vec![Value::string("ping")])).unwrap();
        let text = await_promise(&reader.call_method("read", vec![])).unwrap();
        assert_eq!(text.get_property("value").to_js_string(), "ping");
        assert!(!text.get_property("done").to_bool());
        await_promise(&writer.call_method("write", vec![uint8_array(&[1, 2, 3])])).unwrap();
        let binary = await_promise(&reader.call_method("read", vec![])).unwrap();
        let bytes = w3cos_core::binary::bytes_of(&binary.get_property("value")).unwrap();
        assert_eq!(bytes, vec![1, 2, 3]);
        stream.call_method(
            "close",
            vec![Value::object(HashMap::from([
                ("closeCode".into(), Value::Number(3000.0)),
                ("reason".into(), Value::string("done")),
            ]))],
        );
        let closed = await_promise(&stream.get_property("closed")).unwrap();
        assert_eq!(closed.get_property("closeCode").to_number(), 3000.0);
        assert_eq!(closed.get_property("reason").to_js_string(), "done");
        let _ = server.join();
    }

    #[test]
    fn websocket_stream_negotiates_subprotocol() {
        reset_realm();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept_hdr(
                stream,
                |request: &tungstenite::handshake::server::Request,
                 mut response: tungstenite::handshake::server::Response| {
                    if let Some(value) = request.headers().get("Sec-WebSocket-Protocol") {
                        let offered = value.to_str().unwrap_or_default();
                        if offered.split(',').any(|token| token.trim() == "chat") {
                            response.headers_mut().insert(
                                "Sec-WebSocket-Protocol",
                                "chat".parse().expect("protocol header"),
                            );
                        }
                    }
                    Ok(response)
                },
            )
            .unwrap();
            loop {
                match socket.read() {
                    Ok(Message::Text(text)) => socket.send(Message::Text(text)).unwrap(),
                    Ok(Message::Close(frame)) => {
                        let _ = socket.close(frame);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
        let stream = construct_stream(
            &format!("ws://127.0.0.1:{port}"),
            Value::object(HashMap::from([(
                "protocols".into(),
                Value::array(vec![Value::string("chat"), Value::string("superchat")]),
            )])),
        );
        let opened = await_promise(&stream.get_property("opened")).unwrap();
        assert_eq!(opened.get_property("protocol").to_js_string(), "chat");
        let writer = opened
            .get_property("writable")
            .call_method("getWriter", vec![]);
        let reader = opened
            .get_property("readable")
            .call_method("getReader", vec![]);
        await_promise(&writer.call_method("write", vec![Value::string("hi")])).unwrap();
        let text = await_promise(&reader.call_method("read", vec![])).unwrap();
        assert_eq!(text.get_property("value").to_js_string(), "hi");
        stream.call_method("close", vec![]);
        let closed = await_promise(&stream.get_property("closed")).unwrap();
        assert_eq!(closed.get_property("closeCode").to_number(), 1000.0);
        let _ = server.join();
    }

    #[test]
    fn websocket_stream_aborts_in_flight_handshake() {
        reset_realm();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_secs(4));
            drop(stream);
        });
        let controller =
            w3cos_core::class::construct(&crate::fetch::abort_controller_class(), vec![]);
        let stream = construct_stream(
            &format!("ws://127.0.0.1:{port}"),
            Value::object(HashMap::from([(
                "signal".into(),
                controller.get_property("signal"),
            )])),
        );
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(200) {
            crate::jsdom::drain_microtasks();
            if !matches!(
                w3cos_core::promise::status(&stream.get_property("opened")),
                Some(w3cos_core::promise::PromiseStatus::Pending) | None
            ) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        controller.call_method("abort", vec![]);
        let opened = await_promise(&stream.get_property("opened")).unwrap_err();
        assert_eq!(opened.get_property("name").to_js_string(), "AbortError");
        let closed = await_promise(&stream.get_property("closed")).unwrap_err();
        assert_eq!(closed.get_property("name").to_js_string(), "AbortError");
        assert!(started.elapsed() < Duration::from_secs(2));
        let _ = server.join();
    }

    #[test]
    fn websocket_stream_rejects_connection_failure_and_invalid_close() {
        reset_realm();
        let stream = construct_stream("ws://127.0.0.1:1", Value::Undefined);
        let opened = await_promise(&stream.get_property("opened")).unwrap_err();
        assert_eq!(opened.get_property("name").to_js_string(), "WebSocketError");
        let closed = await_promise(&stream.get_property("closed")).unwrap_err();
        assert_eq!(closed.get_property("name").to_js_string(), "WebSocketError");

        let live = construct_stream("ws://127.0.0.1:1", Value::Undefined);
        let invalid_code = w3cos_core::catch_js(|| {
            live.call_method(
                "close",
                vec![Value::object(HashMap::from([(
                    "closeCode".into(),
                    Value::Number(1005.0),
                )]))],
            )
        })
        .unwrap_err();
        assert_eq!(
            invalid_code.get_property("name").to_js_string(),
            "InvalidAccessError"
        );
        let too_long = "x".repeat(124);
        let invalid_reason = w3cos_core::catch_js(|| {
            live.call_method(
                "close",
                vec![Value::object(HashMap::from([
                    ("closeCode".into(), Value::Number(1000.0)),
                    ("reason".into(), Value::string(&too_long)),
                ]))],
            )
        })
        .unwrap_err();
        assert_eq!(
            invalid_reason.get_property("name").to_js_string(),
            "SyntaxError"
        );
    }

    #[test]
    fn webtransport_exposes_stream_graph_without_fake_connection() {
        reset();
        let transport = w3cos_core::class::construct(
            &class_for("WebTransport"),
            vec![Value::string("https://example.test/transport")],
        );
        assert!(w3cos_core::class::instance_of(
            &transport.get_property("datagrams"),
            &class_for("WebTransportDatagramDuplexStream")
        ));
        assert!(transport.get_property("ready").is_object());
        assert_eq!(transport.get_property("protocol").to_js_string(), "");
        let ready = await_promise(&transport.get_property("ready")).unwrap_err();
        assert_eq!(
            ready.get_property("name").to_js_string(),
            "NotSupportedError"
        );
    }

    #[test]
    fn webtransport_error_preserves_standard_fields() {
        reset();
        let value = w3cos_core::class::construct(
            &class_for("WebTransportError"),
            vec![Value::object(HashMap::from([
                ("message".into(), Value::string("reset")),
                ("source".into(), Value::string("session")),
                ("streamErrorCode".into(), Value::Number(7.0)),
            ]))],
        );
        assert_eq!(value.get_property("source").to_js_string(), "session");
        assert_eq!(value.get_property("streamErrorCode").to_number(), 7.0);
    }

    #[test]
    fn transports_stream_references_methods_and_classes_are_realm_owned() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        let old_transport_class = class_for("WebTransport");
        let old_datagram_class = class_for("WebTransportDatagramDuplexStream");
        let transport = w3cos_core::class::construct(
            &old_transport_class,
            vec![Value::string("https://example.test/transport")],
        );
        let datagrams = transport.get_property("datagrams");
        let readable = datagrams.get_property("readable");
        let datagrams_weak = crate::jsdom::weak_realm_object(&datagrams);
        let readable_weak = crate::jsdom::weak_realm_object(&readable);
        drop(datagrams);
        drop(readable);

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        assert!(old_transport_class.get_property("prototype").is_undefined());
        assert!(old_datagram_class.get_property("prototype").is_undefined());
        assert!(!old_transport_class.strict_eq(&class_for("WebTransport")));
        assert!(transport.get_property("datagrams").is_undefined());
        assert!(transport.get_property("ready").is_undefined());
        assert!(
            transport
                .call_method("createBidirectionalStream", vec![])
                .is_undefined()
        );
        assert!(datagrams_weak.upgrade().is_none());
        assert!(readable_weak.upgrade().is_none());
    }
}
