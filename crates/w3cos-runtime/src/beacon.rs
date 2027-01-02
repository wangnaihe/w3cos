//! `navigator.sendBeacon(url, data)` — W3C Beacon POSTs through Fetch.
//!
//! Relative URLs resolve against the document/base URL used by page Fetch.
//! Invalid URLs and non-HTTP(S) schemes throw `TypeError`. Bodies follow
//! Fetch `BodyInit` extraction. Payloads larger than 64 KiB return `false`
//! without sending. A successful queue returns `true`; a missing transport
//! or spawn failure warns and returns `false`.

use std::collections::HashMap;
use std::sync::Once;

use w3cos_core::Value;

/// Beacon payload quota from the W3C Beacon / Fetch keepalive limit.
pub const PAYLOAD_QUOTA: usize = 65_536;

fn throw_type_error(message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::error_instance(
        "TypeError",
        vec![Value::string(message)],
    ))
}

fn resolve_beacon_url(url: &str) -> Option<url::Url> {
    let resolved = crate::fetch::resolve_page_fetch_url(url).ok()?;
    let parsed = url::Url::parse(&resolved).ok()?;
    match parsed.scheme() {
        "http" | "https" => Some(parsed),
        _ => None,
    }
}

fn extract_body(data: &Value) -> (Vec<u8>, Option<String>) {
    if data.is_nullish() {
        return (Vec::new(), None);
    }
    if let Some(bytes) = w3cos_core::web::blob_bytes(data) {
        let mime = data.get_property("type").to_js_string();
        let content_type = if mime.is_empty() { None } else { Some(mime) };
        return (bytes, content_type);
    }
    if let Some(bytes) = w3cos_core::binary::bytes_of(data) {
        return (bytes, None);
    }
    if let Some((buffer, offset, byte_length)) = w3cos_core::binary::array_buffer_view_range(data)
        && let Some(bytes) = w3cos_core::binary::bytes_of(&buffer)
    {
        let end = offset.saturating_add(byte_length).min(bytes.len());
        let start = offset.min(end);
        return (bytes[start..end].to_vec(), None);
    }
    if let Some((body, content_type)) = crate::form_data::serialize_bytes(data) {
        return (body, Some(content_type));
    }
    if w3cos_core::class::instance_of(data, &w3cos_core::web::url_search_params_class()) {
        let encoded = data.call_method("toString", vec![]).to_js_string();
        return (
            encoded.into_bytes(),
            Some("application/x-www-form-urlencoded;charset=UTF-8".into()),
        );
    }
    (
        data.to_js_string().into_bytes(),
        Some("text/plain;charset=UTF-8".into()),
    )
}

fn warn_queue_failure() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: navigator.sendBeacon() failed to queue the HTTP POST; returning false"
        );
    });
}

/// JavaScript `navigator.sendBeacon(url, data)`.
pub fn send_beacon(args: Vec<Value>) -> Value {
    let url = args
        .first()
        .cloned()
        .unwrap_or(Value::Undefined)
        .to_js_string();
    let data = args.get(1).cloned().unwrap_or(Value::Undefined);
    let Some(url) = resolve_beacon_url(&url) else {
        throw_type_error("Failed to execute 'sendBeacon' on 'Navigator': Invalid URL");
    };
    let (body, content_type) = extract_body(&data);
    if body.len() > PAYLOAD_QUOTA {
        return Value::Bool(false);
    }
    let mut headers = HashMap::new();
    if let Some(content_type) = content_type {
        headers.insert("content-type".into(), content_type);
    }
    if crate::fetch::queue_post_bytes(url.to_string(), headers, body) {
        Value::Bool(true)
    } else {
        warn_queue_failure();
        Value::Bool(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::jsdom::{reset_bridge, window_value};

    fn setup_js() {
        crate::dom::reset_document();
        reset_bridge();
        crate::cookie_store_web::reset();
    }

    fn navigator() -> Value {
        window_value().get_property("navigator")
    }

    fn header_end(bytes: &[u8]) -> Option<usize> {
        bytes.windows(4).position(|window| window == b"\r\n\r\n")
    }

    fn content_length(headers: &[u8]) -> usize {
        let text = String::from_utf8_lossy(headers);
        text.lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0)
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("beacon fixture read timeout");
        let mut request = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    request.extend_from_slice(&chunk[..n]);
                    if let Some(end) = header_end(&request) {
                        if request.len() >= end + 4 + content_length(&request[..end]) {
                            break;
                        }
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.kind() == std::io::ErrorKind::TimedOut =>
                {
                    break;
                }
                Err(error) => panic!("read beacon fixture request: {error}"),
            }
        }
        request
    }

    fn write_ok(stream: &mut std::net::TcpStream) {
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .expect("write beacon fixture response");
    }

    struct BeaconServer {
        url: String,
        requests: mpsc::Receiver<Vec<u8>>,
        handle: std::thread::JoinHandle<()>,
    }

    impl BeaconServer {
        fn spawn(count: usize) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind beacon fixture");
            let address = listener.local_addr().expect("beacon fixture address");
            let (tx, rx) = mpsc::channel();
            let handle = std::thread::spawn(move || {
                for _ in 0..count {
                    let (mut stream, _) = listener.accept().expect("accept beacon request");
                    let request = read_http_request(&mut stream);
                    write_ok(&mut stream);
                    tx.send(request).expect("publish beacon request");
                }
            });
            Self {
                url: format!("http://{address}/beacon"),
                requests: rx,
                handle,
            }
        }

        fn recv(&self) -> Vec<u8> {
            self.requests
                .recv_timeout(Duration::from_secs(3))
                .expect("beacon request arrived")
        }

        fn try_recv_timeout(&self, timeout: Duration) -> Option<Vec<u8>> {
            self.requests.recv_timeout(timeout).ok()
        }

        fn join(self) {
            self.handle.join().expect("beacon fixture completed");
        }
    }

    fn request_text(request: &[u8]) -> String {
        String::from_utf8_lossy(request).into_owned()
    }

    fn header_value(request: &[u8], name: &str) -> Option<String> {
        let end = header_end(request)?;
        let headers = String::from_utf8_lossy(&request[..end]);
        headers.lines().find_map(|line| {
            let (header_name, value) = line.split_once(':')?;
            if header_name.eq_ignore_ascii_case(name) {
                Some(value.trim().to_string())
            } else {
                None
            }
        })
    }

    fn body_of(request: &[u8]) -> &[u8] {
        let end = header_end(request).expect("HTTP header terminator");
        let length = content_length(&request[..end]);
        let start = end + 4;
        &request[start..start + length.min(request.len().saturating_sub(start))]
    }

    fn send(url: &str, data: Value) -> Value {
        navigator().call_method("sendBeacon", vec![Value::string(url), data])
    }

    fn thrown_name(url: &str, data: Value) -> String {
        match w3cos_core::catch_js(|| send(url, data)) {
            Err(error) => error.get_property("name").to_js_string(),
            Ok(value) => panic!("sendBeacon must throw, got {value:?}"),
        }
    }

    #[test]
    fn posts_string_body_with_text_plain_and_returns_true() {
        setup_js();
        let server = BeaconServer::spawn(1);
        let queued = send(&server.url, Value::string("hello-beacon"));
        let request = server.recv();
        server.join();
        assert_eq!(queued, Value::Bool(true));
        let text = request_text(&request);
        assert!(text.starts_with("POST /beacon "), "{text}");
        assert_eq!(
            header_value(&request, "content-type").as_deref(),
            Some("text/plain;charset=UTF-8")
        );
        assert_eq!(body_of(&request), b"hello-beacon");
    }

    #[test]
    fn resolves_relative_url_against_the_document_base() {
        setup_js();
        let server = BeaconServer::spawn(1);
        let address = server
            .url
            .trim_start_matches("http://")
            .trim_end_matches("/beacon");
        crate::cookie_store_web::set_active_url(&format!("http://{address}/page/index.html"));
        let queued = send("beacon", Value::string("rel"));
        let request = server.recv();
        server.join();
        assert_eq!(queued, Value::Bool(true));
        let text = request_text(&request);
        assert!(text.starts_with("POST /page/beacon "), "{text}");
        assert_eq!(body_of(&request), b"rel");
    }

    #[test]
    fn invalid_url_and_non_http_schemes_throw_type_error() {
        setup_js();
        for url in [
            "not a url",
            "ftp://example.test/log",
            "wss://example.test/log",
            "blob:w3cos/missing",
            "about:blank",
            "file:///tmp/beacon",
        ] {
            assert_eq!(thrown_name(url, Value::string("x")), "TypeError", "{url}");
        }
    }

    #[test]
    fn payload_over_64kib_returns_false_and_does_not_send() {
        setup_js();
        let server = BeaconServer::spawn(1);
        let oversized = "x".repeat(PAYLOAD_QUOTA + 1);
        assert_eq!(
            send(&server.url, Value::string(&oversized)),
            Value::Bool(false)
        );
        assert!(
            server
                .try_recv_timeout(Duration::from_millis(250))
                .is_none(),
            "oversized beacon must not hit the network"
        );
        assert_eq!(send(&server.url, Value::string("ok")), Value::Bool(true));
        let request = server.recv();
        server.join();
        assert_eq!(body_of(&request), b"ok");
    }

    #[test]
    fn payload_at_64kib_quota_is_queued() {
        setup_js();
        let server = BeaconServer::spawn(1);
        let body = "y".repeat(PAYLOAD_QUOTA);
        assert_eq!(send(&server.url, Value::string(&body)), Value::Bool(true));
        let request = server.recv();
        server.join();
        assert_eq!(body_of(&request).len(), PAYLOAD_QUOTA);
    }

    #[test]
    fn serializes_urlsearchparams_blob_typed_array_dataview_and_formdata() {
        setup_js();
        let server = BeaconServer::spawn(5);

        let params = w3cos_core::web::url_search_params_new(vec![Value::string("a=1&b=two")]);
        assert_eq!(send(&server.url, params), Value::Bool(true));
        let params_request = server.recv();
        assert_eq!(
            header_value(&params_request, "content-type").as_deref(),
            Some("application/x-www-form-urlencoded;charset=UTF-8")
        );
        assert_eq!(body_of(&params_request), b"a=1&b=two");

        let blob = w3cos_core::class::construct(
            &w3cos_core::web::blob_class(),
            vec![
                Value::array(vec![Value::string("blob-body")]),
                Value::object(HashMap::from([(
                    "type".into(),
                    Value::string("text/plain;charset=utf-8"),
                )])),
            ],
        );
        assert_eq!(send(&server.url, blob), Value::Bool(true));
        let blob_request = server.recv();
        assert_eq!(
            header_value(&blob_request, "content-type").as_deref(),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(body_of(&blob_request), b"blob-body");

        let typed = w3cos_core::binary::typed_array_value(vec![
            Value::Number(1.0),
            Value::Number(2.0),
            Value::Number(255.0),
        ]);
        assert_eq!(send(&server.url, typed), Value::Bool(true));
        let typed_request = server.recv();
        assert!(
            header_value(&typed_request, "content-type").is_none(),
            "{}",
            request_text(&typed_request)
        );
        assert_eq!(body_of(&typed_request), &[1, 2, 255]);

        let buffer = w3cos_core::binary::array_buffer_value(vec![9, 8, 7, 6]);
        let view = w3cos_core::class::construct(
            &w3cos_core::binary::data_view_class(),
            vec![buffer, Value::Number(1.0), Value::Number(2.0)],
        );
        assert_eq!(send(&server.url, view), Value::Bool(true));
        let view_request = server.recv();
        assert!(header_value(&view_request, "content-type").is_none());
        assert_eq!(body_of(&view_request), &[8, 7]);

        let form = w3cos_core::class::construct(&crate::form_data::form_data_class(), vec![]);
        form.call_method("append", vec![Value::string("tag"), Value::string("alpha")]);
        form.call_method("append", vec![Value::string("tag"), Value::string("beta")]);
        assert_eq!(send(&server.url, form), Value::Bool(true));
        let form_request = server.recv();
        let form_type = header_value(&form_request, "content-type").expect("form content-type");
        assert!(
            form_type.starts_with("multipart/form-data; boundary="),
            "{form_type}"
        );
        let form_body = request_text(&form_request);
        assert!(form_body.contains("name=\"tag\"\r\n\r\nalpha"));
        assert!(form_body.contains("name=\"tag\"\r\n\r\nbeta"));

        server.join();
    }

    #[test]
    fn nullish_data_sends_an_empty_body() {
        setup_js();
        let server = BeaconServer::spawn(1);
        assert_eq!(
            navigator().call_method("sendBeacon", vec![Value::string(&server.url)]),
            Value::Bool(true)
        );
        let request = server.recv();
        server.join();
        assert!(header_value(&request, "content-type").is_none());
        assert!(body_of(&request).is_empty());
    }
}
