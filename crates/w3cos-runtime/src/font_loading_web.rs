//! Browser-facing CSS Font Loading API backed by the native font registry.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use w3cos_core::Value;

use crate::font_face::{FontDisplay, FontFace, FontFaceSet, FontFaceStyle, FontSource, FontWeight};

thread_local! {
    static FONT_FACE_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static FONT_FACE_SET_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static FONT_FACE_SET_VALUE: RefCell<Option<Value>> = const { RefCell::new(None) };
    static FONT_FACES: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static STYLESHEET_FONT_FACES: RefCell<HashMap<u64, Vec<Value>>> =
        RefCell::new(HashMap::new());
    static JS_FAMILIES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static ACTIVE_FONT_LOADS: Cell<usize> = const { Cell::new(0) };
    static READY_BLOCKERS: Cell<usize> = const { Cell::new(0) };
    static READY_CYCLE: RefCell<Option<ReadyCycle>> = const { RefCell::new(None) };
    static CYCLE_LOADED_FACES: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static CYCLE_FAILED_FACES: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

struct ReadyCycle {
    promise: Value,
    resolve: Option<Value>,
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn resolved(value: Value) -> Value {
    w3cos_core::promise::resolve(vec![value])
}

#[derive(Clone, Debug)]
struct FontFaceLoadError {
    name: &'static str,
    message: String,
}

impl FontFaceLoadError {
    fn network(message: impl Into<String>) -> Self {
        Self {
            name: "NetworkError",
            message: message.into(),
        }
    }

    fn syntax(message: impl Into<String>) -> Self {
        Self {
            name: "SyntaxError",
            message: message.into(),
        }
    }

    fn security(message: impl Into<String>) -> Self {
        Self {
            name: "SecurityError",
            message: message.into(),
        }
    }
}

fn rejected_exception(name: &str, message: &str) -> Value {
    w3cos_core::promise::reject(vec![w3cos_core::web::dom_exception_instance(message, name)])
}

fn rejected_load_error(error: &FontFaceLoadError) -> Value {
    rejected_exception(error.name, &error.message)
}

fn face_load_error(face: &Value) -> FontFaceLoadError {
    let name = face.get_property("__w3cos_error_name").to_js_string();
    let message = face.get_property("__w3cos_error_message").to_js_string();
    match name.as_str() {
        "SyntaxError" => FontFaceLoadError::syntax(if message.is_empty() {
            "FontFace failed to load".to_string()
        } else {
            message
        }),
        "SecurityError" => FontFaceLoadError::security(if message.is_empty() {
            "FontFace failed to load".to_string()
        } else {
            message
        }),
        _ => FontFaceLoadError::network(if message.is_empty() {
            "FontFace failed to load".to_string()
        } else {
            message
        }),
    }
}

fn pending_ready_cycle() -> ReadyCycle {
    let resolver = Rc::new(RefCell::new(None));
    let resolver_for_executor = Rc::clone(&resolver);
    let promise = w3cos_core::promise::new(vec![Value::function(move |_, args| {
        *resolver_for_executor.borrow_mut() = Some(arg(&args, 0));
        Value::Undefined
    })]);
    let resolve = resolver
        .borrow_mut()
        .take()
        .expect("Promise executor supplies a ready resolver");
    ReadyCycle {
        promise,
        resolve: Some(resolve),
    }
}

fn ready_promise(set: &Value) -> Value {
    READY_CYCLE.with(|cycle| {
        let mut cycle = cycle.borrow_mut();
        if cycle.is_none() {
            *cycle = Some(if ready_is_idle() {
                ReadyCycle {
                    promise: resolved(set.clone()),
                    resolve: None,
                }
            } else {
                pending_ready_cycle()
            });
        }
        cycle
            .as_ref()
            .expect("font ready cycle initialized")
            .promise
            .clone()
    })
}

fn ready_is_idle() -> bool {
    ACTIVE_FONT_LOADS.with(Cell::get) == 0 && READY_BLOCKERS.with(Cell::get) == 0
}

fn settle_ready_cycle_if_idle() {
    if !ready_is_idle() {
        return;
    }
    let set = FONT_FACE_SET_VALUE.with(|slot| slot.borrow().clone());
    READY_CYCLE.with(|cycle| {
        let resolve = cycle
            .borrow_mut()
            .as_mut()
            .and_then(|cycle| cycle.resolve.take());
        if let (Some(resolve), Some(set)) = (resolve, set) {
            resolve.call(Value::Undefined, vec![set]);
        }
    });
}

pub(crate) fn begin_font_readiness() {
    let was_idle = ready_is_idle();
    READY_BLOCKERS.with(|blockers| blockers.set(blockers.get().saturating_add(1)));
    if was_idle {
        READY_CYCLE.with(|cycle| *cycle.borrow_mut() = Some(pending_ready_cycle()));
    }
}

pub(crate) fn finish_font_readiness() {
    READY_BLOCKERS.with(|blockers| blockers.set(blockers.get().saturating_sub(1)));
    settle_ready_cycle_if_idle();
}

fn dispatch_loading_event(set: &Value, event_type: &str, faces: Vec<Value>) {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_class(),
        vec![Value::string(event_type)],
    );
    event.set_property("fontfaces", Value::array(faces));
    set.call_method("dispatchEvent", vec![event]);
}

pub(crate) fn begin_font_loading(faces: Vec<Value>) {
    let was_idle = ready_is_idle();
    let first = ACTIVE_FONT_LOADS.with(|active| {
        let previous = active.get();
        active.set(previous.saturating_add(1));
        previous == 0
    });
    if !first {
        return;
    }
    CYCLE_LOADED_FACES.with(|loaded| loaded.borrow_mut().clear());
    CYCLE_FAILED_FACES.with(|failed| failed.borrow_mut().clear());
    if was_idle {
        READY_CYCLE.with(|cycle| *cycle.borrow_mut() = Some(pending_ready_cycle()));
    }
    if let Some(set) = FONT_FACE_SET_VALUE.with(|slot| slot.borrow().clone()) {
        set.set_property("status", Value::string("loading"));
        dispatch_loading_event(&set, "loading", faces);
    }
}

pub(crate) fn finish_font_loading(loaded_faces: Vec<Value>, failed_faces: Vec<Value>) {
    CYCLE_LOADED_FACES.with(|collected| {
        let mut collected = collected.borrow_mut();
        for face in loaded_faces {
            if !collected.iter().any(|existing| existing == &face) {
                collected.push(face);
            }
        }
    });
    CYCLE_FAILED_FACES.with(|collected| {
        let mut collected = collected.borrow_mut();
        for face in failed_faces {
            if !collected.iter().any(|existing| existing == &face) {
                collected.push(face);
            }
        }
    });
    let finished = ACTIVE_FONT_LOADS.with(|active| {
        let previous = active.get();
        if previous == 0 {
            return false;
        }
        active.set(previous.saturating_sub(1));
        previous == 1
    });
    if !finished {
        return;
    }
    let loaded_faces = CYCLE_LOADED_FACES.with(|faces| std::mem::take(&mut *faces.borrow_mut()));
    let failed_faces = CYCLE_FAILED_FACES.with(|faces| std::mem::take(&mut *faces.borrow_mut()));
    let set = FONT_FACE_SET_VALUE.with(|slot| slot.borrow().clone());
    if let Some(set) = &set {
        set.set_property("status", Value::string("loaded"));
    }
    settle_ready_cycle_if_idle();
    if let Some(set) = set {
        dispatch_loading_event(&set, "loadingdone", loaded_faces);
        if !failed_faces.is_empty() {
            dispatch_loading_event(&set, "loadingerror", failed_faces);
        }
    }
}

pub(crate) fn cancel_font_loading(faces: Vec<Value>) {
    for face in &faces {
        if face.get_property("status").to_js_string() == "loading" {
            face.set_property("status", Value::string("error"));
        }
    }
    finish_font_loading(Vec::new(), faces);
}

fn display_from_str(value: &str) -> FontDisplay {
    match value {
        "block" => FontDisplay::Block,
        "swap" => FontDisplay::Swap,
        "fallback" => FontDisplay::Fallback,
        "optional" => FontDisplay::Optional,
        _ => FontDisplay::Auto,
    }
}

enum CssFontSrc {
    Local(String),
    Url(String),
}

const FONT_ACCEPT: &str = "font/woff2,font/woff,font/ttf,font/otf";
const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;

fn split_top_level_comma(source: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote = None;
    let mut start = 0usize;
    for (index, ch) in source.char_indices() {
        match ch {
            '"' | '\'' if quote == Some(ch) => quote = None,
            '"' | '\'' if quote.is_none() => quote = Some(ch),
            '(' if quote.is_none() => depth += 1,
            ')' if quote.is_none() => depth -= 1,
            ',' if quote.is_none() && depth == 0 => {
                out.push(&source[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&source[start..]);
    out
}

fn parse_css_function<'a>(source: &'a str, name: &str) -> Option<(String, &'a str)> {
    let source = source.trim_start();
    let open = source.find('(')?;
    if !source[..open].trim().eq_ignore_ascii_case(name) {
        return None;
    }
    let mut quote = None;
    let mut depth = 0i32;
    for (offset, character) in source[open..].char_indices() {
        match character {
            '"' | '\'' if quote == Some(character) => quote = None,
            '"' | '\'' if quote.is_none() => quote = Some(character),
            '(' if quote.is_none() => depth += 1,
            ')' if quote.is_none() => {
                depth -= 1;
                if depth == 0 {
                    let inner = source[open + 1..open + offset].trim();
                    let value = inner
                        .trim_matches(|character| character == '"' || character == '\'')
                        .to_string();
                    let rest = &source[open + offset + character.len_utf8()..];
                    return Some((value, rest));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_css_font_sources(source: &str) -> Vec<CssFontSrc> {
    split_top_level_comma(source)
        .into_iter()
        .filter_map(|candidate| {
            let candidate = candidate.trim();
            if candidate.is_empty() {
                return None;
            }
            if let Some((name, _)) = parse_css_function(candidate, "local") {
                return Some(CssFontSrc::Local(name));
            }
            let (href, _) = parse_css_function(candidate, "url")?;
            if href.is_empty() {
                return None;
            }
            Some(CssFontSrc::Url(href))
        })
        .collect()
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_bytes(value: &str) -> Vec<u8> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex_val(bytes[index + 1]), hex_val(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    decoded
}

fn decode_standard_base64(value: &str) -> Option<Vec<u8>> {
    fn val(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let filtered = value
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect::<Vec<_>>();
    if filtered.is_empty() || filtered.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(filtered.len() / 4 * 3);
    for chunk in filtered.chunks_exact(4) {
        let (a, b, c, d) = (chunk[0], chunk[1], chunk[2], chunk[3]);
        let av = val(a)?;
        let bv = val(b)?;
        out.push((av << 2) | (bv >> 4));
        if c != b'=' {
            let cv = val(c)?;
            out.push((bv << 4) | (cv >> 2));
            if d != b'=' {
                let dv = val(d)?;
                out.push((cv << 6) | dv);
            }
        }
    }
    Some(out)
}

fn decode_font_data_url(url: &str) -> Result<Vec<u8>, FontFaceLoadError> {
    let payload = url
        .strip_prefix("data:")
        .ok_or_else(|| FontFaceLoadError::syntax("invalid FontFace data URL"))?;
    let (header, data) = payload
        .split_once(',')
        .ok_or_else(|| FontFaceLoadError::syntax("invalid FontFace data URL"))?;
    if header.to_ascii_lowercase().contains(";base64") {
        decode_standard_base64(data)
            .ok_or_else(|| FontFaceLoadError::syntax("invalid FontFace data URL encoding"))
    } else {
        Ok(percent_decode_bytes(data))
    }
}

fn decode_fetched_font_bytes(bytes: &[u8], max_bytes: usize) -> Result<Vec<u8>, FontFaceLoadError> {
    if bytes.is_empty() {
        return Err(FontFaceLoadError::syntax("FontFace source is empty"));
    }
    let decoded = crate::font_face::normalize_font_bytes_with_limit(bytes, max_bytes)
        .map_err(FontFaceLoadError::syntax)?;
    if decoded.is_empty() {
        return Err(FontFaceLoadError::syntax("FontFace source is empty"));
    }
    fontdue::Font::from_bytes(decoded.as_slice(), fontdue::FontSettings::default())
        .map_err(|error| FontFaceLoadError::syntax(error.to_string()))?;
    Ok(decoded)
}

fn fetch_http_font_bytes(url: &str) -> Result<Vec<u8>, FontFaceLoadError> {
    #[cfg(feature = "dynamic-js")]
    if let Some((allow_network, max_source_bytes)) =
        crate::dynamic_script::active_document_font_fetch_limits()
    {
        if !allow_network {
            return Err(FontFaceLoadError::security(
                "network loading is disabled by ScriptPolicy",
            ));
        }
        let (bytes, content_type, final_url) =
            crate::fetch::fetch_page_font_bytes(url, max_source_bytes)
                .map_err(FontFaceLoadError::network)?;
        if !crate::dynamic_script::is_supported_font_mime_type(&content_type) {
            return Err(FontFaceLoadError::network(format!(
                "FontFace MIME check failed for {}: received {}",
                final_url,
                if content_type.is_empty() || content_type == "null" {
                    "<missing>"
                } else {
                    &content_type
                }
            )));
        }
        return decode_fetched_font_bytes(&bytes, max_source_bytes);
    }

    let mut options = crate::fetch::FetchOptions::default();
    options
        .headers
        .insert("Accept".to_string(), FONT_ACCEPT.to_string());
    let response = crate::fetch::fetch(url, options);
    if !response.ok {
        if response.status == 0 {
            return Err(FontFaceLoadError::network(format!(
                "FontFace fetch failed: {}",
                response.status_text
            )));
        }
        return Err(FontFaceLoadError::network(format!(
            "FontFace fetch failed with status {} {}",
            response.status, response.status_text
        )));
    }
    let body = response
        .array_buffer()
        .map_err(FontFaceLoadError::network)?;
    decode_fetched_font_bytes(&body, MAX_FONT_BYTES)
}

fn load_url_source(requested_url: &str) -> Result<FontSource, FontFaceLoadError> {
    if requested_url.starts_with("data:") {
        let bytes = decode_font_data_url(requested_url)?;
        return decode_fetched_font_bytes(&bytes, MAX_FONT_BYTES).map(FontSource::Bytes);
    }
    let resolved =
        crate::fetch::resolve_page_fetch_url(requested_url).map_err(FontFaceLoadError::network)?;
    let parsed = url::Url::parse(&resolved).ok();
    let scheme = parsed
        .as_ref()
        .map(|url| url.scheme().to_string())
        .unwrap_or_default();
    if matches!(scheme.as_str(), "http" | "https") {
        return fetch_http_font_bytes(&resolved).map(FontSource::Bytes);
    }
    let path = if let Some(path) = requested_url.strip_prefix("file://") {
        PathBuf::from(path)
    } else if scheme == "file" {
        parsed
            .and_then(|url| url.to_file_path().ok())
            .unwrap_or_else(|| PathBuf::from(requested_url))
    } else {
        PathBuf::from(requested_url)
    };
    let path_source = FontSource::Path(path.clone());
    if crate::font_face::source_bytes(&path_source).is_some_and(|bytes| !bytes.is_empty()) {
        return Ok(path_source);
    }
    Err(FontFaceLoadError::network(format!(
        "font load error {}",
        path.display()
    )))
}

fn source_from_value(value: &Value) -> Result<FontSource, String> {
    if let Some(bytes) = w3cos_core::binary::bytes_of(value) {
        return Ok(FontSource::Bytes(bytes));
    }
    let source = value.to_js_string();
    if let Some(local) = source.strip_prefix("local(") {
        return Ok(FontSource::Local(
            local
                .trim_end_matches(')')
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string(),
        ));
    }
    if let Some(url) = source.strip_prefix("url(") {
        let url = url
            .trim_end_matches(')')
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        return Ok(FontSource::Path(PathBuf::from(
            url.strip_prefix("file://").unwrap_or(url),
        )));
    }
    Ok(FontSource::Local(source))
}

fn resolve_face_source(value: &Value) -> Result<FontSource, FontFaceLoadError> {
    if let Some(bytes) = w3cos_core::binary::bytes_of(value) {
        return Ok(FontSource::Bytes(bytes));
    }
    let source = value.to_js_string();
    let sources = parse_css_font_sources(&source);
    if sources.is_empty() {
        return source_from_value(value).map_err(FontFaceLoadError::network);
    }
    let sole_local = matches!(sources.as_slice(), [CssFontSrc::Local(_)]);
    let mut last_error = None;
    for src in sources {
        match src {
            CssFontSrc::Local(name) => {
                if sole_local {
                    return Ok(FontSource::Local(name));
                }
                if crate::font_face::source_bytes(&FontSource::Local(name.clone()))
                    .is_some_and(|bytes| !bytes.is_empty())
                {
                    return Ok(FontSource::Local(name));
                }
                last_error = Some(FontFaceLoadError::network(format!(
                    "local font {name:?} is unavailable"
                )));
            }
            CssFontSrc::Url(url) => match load_url_source(&url) {
                Ok(source) => return Ok(source),
                Err(error) => last_error = Some(error),
            },
        }
    }
    Err(last_error.unwrap_or_else(|| FontFaceLoadError::syntax("FontFace source list is empty")))
}

fn fail_face(face: &Value, error: FontFaceLoadError) -> FontFaceLoadError {
    face.set_property("status", Value::string("error"));
    face.set_property("__w3cos_error_name", Value::string(error.name));
    face.set_property("__w3cos_error_message", Value::string(&error.message));
    FontFaceSet::global().mark_ready();
    finish_font_loading(Vec::new(), vec![face.clone()]);
    error
}

fn load_face(face: &Value) -> Result<(), FontFaceLoadError> {
    if face.get_property("status").to_js_string() == "loaded" {
        return Ok(());
    }
    begin_font_loading(vec![face.clone()]);
    FontFaceSet::global().mark_loading();
    face.set_property("status", Value::string("loading"));
    let source = match resolve_face_source(&face.get_property("__w3cos_source")) {
        Ok(source) => source,
        Err(error) => return Err(fail_face(face, error)),
    };
    let native = FontFace {
        family: face.get_property("family").to_js_string(),
        src: source,
        weight: FontWeight::from_str(&face.get_property("weight").to_js_string()),
        style: FontFaceStyle::from_str(&face.get_property("style").to_js_string()),
        display: display_from_str(&face.get_property("display").to_js_string()),
        unicode_range: Some(face.get_property("unicodeRange").to_js_string())
            .filter(|value| !value.is_empty()),
    };
    match FontFaceSet::global().add(native) {
        Ok(()) => {
            face.set_property("status", Value::string("loaded"));
            FontFaceSet::global().mark_ready();
            finish_font_loading(vec![face.clone()], Vec::new());
            Ok(())
        }
        Err(error) => {
            let load_error = if error.contains("decode")
                || error.contains("WOFF")
                || error.contains("truncated")
                || error.contains("exceeds source limit")
            {
                FontFaceLoadError::syntax(error)
            } else {
                FontFaceLoadError::network(error)
            };
            Err(fail_face(face, load_error))
        }
    }
}

fn stylesheet_face_loaded_promise(face: &Value) -> Value {
    match face.get_property("status").to_js_string().as_str() {
        "loaded" => resolved(face.clone()),
        "error" => rejected_load_error(&face_load_error(face)),
        _ => {
            let face = face.clone();
            font_face_set_value().get_property("ready").call_method(
                "then",
                vec![Value::function(move |_, _| {
                    if face.get_property("status").to_js_string() == "loaded" {
                        face.clone()
                    } else {
                        rejected_load_error(&face_load_error(&face))
                    }
                })],
            )
        }
    }
}

fn create_font_face_value(
    family: String,
    source: Value,
    descriptors: Value,
    stylesheet_connected: bool,
) -> Value {
    JS_FAMILIES.with(|families| {
        families.borrow_mut().insert(family.clone());
    });
    let value = Value::object(HashMap::from([
        ("family".to_string(), Value::string(&family)),
        ("style".to_string(), Value::string("normal")),
        ("weight".to_string(), Value::string("normal")),
        ("stretch".to_string(), Value::string("normal")),
        ("unicodeRange".to_string(), Value::string("U+0-10FFFF")),
        ("featureSettings".to_string(), Value::string("normal")),
        ("variationSettings".to_string(), Value::string("normal")),
        ("display".to_string(), Value::string("auto")),
        ("status".to_string(), Value::string("unloaded")),
        ("__w3cos_source".to_string(), source),
        (
            "__w3cos_stylesheet_connected".to_string(),
            Value::Bool(stylesheet_connected),
        ),
    ]));
    for name in [
        "style",
        "weight",
        "stretch",
        "unicodeRange",
        "featureSettings",
        "variationSettings",
        "display",
    ] {
        let descriptor = descriptors.get_property(name);
        if !descriptor.is_undefined() {
            value.set_property(name, descriptor);
        }
    }
    let face_for_load = value.clone();
    value.set_property(
        "load",
        Value::function(move |_, _| {
            if stylesheet_connected {
                #[cfg(feature = "dynamic-js")]
                crate::dynamic_script::request_stylesheet_font_faces(
                    std::slice::from_ref(&face_for_load),
                    "",
                );
                stylesheet_face_loaded_promise(&face_for_load)
            } else {
                match load_face(&face_for_load) {
                    Ok(()) => resolved(face_for_load.clone()),
                    Err(error) => rejected_load_error(&error),
                }
            }
        }),
    );
    let face_for_loaded = value.clone();
    value.set_property(
        "__w3cos_getter_loaded",
        Value::function(move |_, _| {
            if stylesheet_connected {
                stylesheet_face_loaded_promise(&face_for_loaded)
            } else if face_for_loaded.get_property("status").to_js_string() == "error" {
                rejected_load_error(&face_load_error(&face_for_loaded))
            } else {
                match load_face(&face_for_loaded) {
                    Ok(()) => resolved(face_for_loaded.clone()),
                    Err(error) => rejected_load_error(&error),
                }
            }
        }),
    );
    w3cos_core::class::set_prototype_of(&value, &font_face_class().get_property("prototype"));
    value
}

pub(crate) fn register_stylesheet_font_face(
    owner: u64,
    family: &str,
    style: Option<&str>,
    weight: Option<&str>,
    display: Option<&str>,
    unicode_range: Option<&str>,
) -> Value {
    let descriptors = Value::object(HashMap::new());
    for (name, descriptor) in [
        ("style", style),
        ("weight", weight),
        ("display", display),
        ("unicodeRange", unicode_range),
    ] {
        if let Some(descriptor) = descriptor {
            descriptors.set_property(name, Value::string(descriptor));
        }
    }
    let face = create_font_face_value(family.to_string(), Value::Undefined, descriptors, true);
    FONT_FACES.with(|faces| faces.borrow_mut().push(face.clone()));
    STYLESHEET_FONT_FACES.with(|faces| {
        faces
            .borrow_mut()
            .entry(owner)
            .or_default()
            .push(face.clone());
    });
    if let Some(set) = FONT_FACE_SET_VALUE.with(|slot| slot.borrow().clone()) {
        update_size(&set);
    }
    face
}

pub(crate) fn clear_stylesheet_font_owner(owner: u64) {
    let removed = STYLESHEET_FONT_FACES.with(|faces| faces.borrow_mut().remove(&owner));
    let Some(removed) = removed else {
        return;
    };
    FONT_FACES.with(|faces| {
        faces
            .borrow_mut()
            .retain(|face| !removed.iter().any(|removed| removed == face));
    });
    JS_FAMILIES.with(|families| {
        let remaining = FONT_FACES.with(|faces| {
            faces
                .borrow()
                .iter()
                .map(|face| face.get_property("family").to_js_string())
                .collect()
        });
        *families.borrow_mut() = remaining;
    });
    if let Some(set) = FONT_FACE_SET_VALUE.with(|slot| slot.borrow().clone()) {
        update_size(&set);
    }
}

pub fn font_face_class() -> Value {
    FONT_FACE_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = Value::function(|_, args| {
            let family = arg(&args, 0).to_js_string();
            let source = arg(&args, 1);
            let descriptors = arg(&args, 2);
            create_font_face_value(family, source, descriptors, false)
        });
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "ascentOverride",
            "descentOverride",
            "display",
            "family",
            "featureSettings",
            "lineGapOverride",
            "load",
            "loaded",
            "sizeAdjust",
            "status",
            "stretch",
            "style",
            "unicodeRange",
            "variant",
            "variationSettings",
            "weight",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn css_font_query(value: &str) -> (String, FontWeight, FontFaceStyle) {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let size_index = tokens
        .iter()
        .position(|token| token.contains("px") || token.contains("pt") || token.contains("em"))
        .unwrap_or(0);
    let family = tokens
        .iter()
        .skip(size_index + 1)
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_string();
    let prefix = &tokens[..size_index];
    let weight = prefix
        .iter()
        .find(|token| {
            token.parse::<u16>().is_ok()
                || matches!(
                    **token,
                    "normal"
                        | "bold"
                        | "bolder"
                        | "lighter"
                        | "thin"
                        | "light"
                        | "medium"
                        | "semibold"
                        | "semi-bold"
                        | "black"
                )
        })
        .copied()
        .unwrap_or("normal");
    let style = prefix
        .iter()
        .find(|token| matches!(**token, "italic" | "oblique"))
        .copied()
        .unwrap_or("normal");
    (
        family,
        FontWeight::from_str(weight),
        FontFaceStyle::from_str(style),
    )
}

fn matching_faces(font: &str) -> Vec<Value> {
    let (family, weight, style) = css_font_query(font);
    FONT_FACES.with(|faces| {
        faces
            .borrow()
            .iter()
            .filter(|face| {
                face.get_property("family").to_js_string() == family
                    && FontWeight::from_str(&face.get_property("weight").to_js_string()) == weight
                    && FontFaceStyle::from_str(&face.get_property("style").to_js_string()) == style
            })
            .cloned()
            .collect()
    })
}

fn matching_faces_for_text(font: &str, text: &str) -> Vec<Value> {
    if text.is_empty() {
        return Vec::new();
    }
    let (family, weight, style) = css_font_query(font);
    FONT_FACES.with(|faces| {
        let faces = faces.borrow();
        let mut selected = Vec::new();
        for character in text.chars() {
            let mut encoded = [0; 4];
            let character = character.encode_utf8(&mut encoded);
            let best = faces
                .iter()
                .filter_map(|face| font_face_value_score(face, &family, weight, style, character))
                .min();
            let Some(best) = best else {
                continue;
            };
            for face in faces.iter().filter(|face| {
                font_face_value_score(face, &family, weight, style, character) == Some(best)
            }) {
                if !selected.iter().any(|existing| existing == face) {
                    selected.push(face.clone());
                }
            }
        }
        selected
    })
}

fn font_face_value_score(
    face: &Value,
    family: &str,
    weight: FontWeight,
    style: FontFaceStyle,
    text: &str,
) -> Option<(u8, u16, u16)> {
    if !face
        .get_property("family")
        .to_js_string()
        .eq_ignore_ascii_case(family)
        || !crate::font_face::unicode_range_matches_text(
            Some(&face.get_property("unicodeRange").to_js_string()),
            text,
        )
    {
        return None;
    }
    let candidate_weight = FontWeight::from_str(&face.get_property("weight").to_js_string());
    let candidate_style = FontFaceStyle::from_str(&face.get_property("style").to_js_string());
    Some((
        u8::from(candidate_style != style),
        candidate_weight.0.abs_diff(weight.0),
        candidate_weight.0,
    ))
}

fn update_size(set: &Value) {
    let size = FONT_FACES.with(|faces| faces.borrow().len());
    set.set_property("size", Value::Number(size as f64));
}

pub fn font_face_set_class() -> Value {
    FONT_FACE_SET_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = Value::function(|_, _| font_face_set_value());
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_target_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn font_face_set_value() -> Value {
    FONT_FACE_SET_VALUE.with(|slot| {
        if let Some(value) = slot.borrow().clone() {
            update_size(&value);
            return value;
        }
        let set = w3cos_core::class::construct(&crate::web_events::event_target_class(), vec![]);
        set.set_property(
            "status",
            Value::string(if ACTIVE_FONT_LOADS.with(Cell::get) == 0 {
                "loaded"
            } else {
                "loading"
            }),
        );
        set.set_property("size", Value::Number(0.0));

        let set_for_add = set.clone();
        set.set_property(
            "add",
            Value::function(move |_, args| {
                let face = arg(&args, 0);
                if !w3cos_core::class::instance_of(&face, &font_face_class()) {
                    return set_for_add.clone();
                }
                FONT_FACES.with(|faces| {
                    if !faces.borrow().iter().any(|existing| existing == &face) {
                        faces.borrow_mut().push(face);
                    }
                });
                update_size(&set_for_add);
                set_for_add.clone()
            }),
        );
        let set_for_delete = set.clone();
        set.set_property(
            "delete",
            Value::function(move |_, args| {
                let face = arg(&args, 0);
                if face.get_property("__w3cos_stylesheet_connected").to_bool() {
                    return Value::Bool(false);
                }
                let removed = FONT_FACES.with(|faces| {
                    let mut faces = faces.borrow_mut();
                    let before = faces.len();
                    faces.retain(|existing| existing != &face);
                    before != faces.len()
                });
                update_size(&set_for_delete);
                Value::Bool(removed)
            }),
        );
        let set_for_clear = set.clone();
        set.set_property(
            "clear",
            Value::function(move |_, _| {
                FONT_FACES.with(|faces| {
                    faces
                        .borrow_mut()
                        .retain(|face| face.get_property("__w3cos_stylesheet_connected").to_bool());
                });
                update_size(&set_for_clear);
                Value::Undefined
            }),
        );
        set.set_property(
            "has",
            Value::function(|_, args| {
                let face = arg(&args, 0);
                Value::Bool(
                    FONT_FACES
                        .with(|faces| faces.borrow().iter().any(|existing| existing == &face)),
                )
            }),
        );
        set.set_property(
            "check",
            Value::function(|_, args| {
                let query = arg(&args, 0).to_js_string();
                let (family, weight, style) = css_font_query(&query);
                let loaded_match = matching_faces(&query)
                    .iter()
                    .any(|face| face.get_property("status").to_js_string() == "loaded");
                let js_family = JS_FAMILIES.with(|families| families.borrow().contains(&family));
                Value::Bool(if js_family {
                    loaded_match
                } else {
                    crate::font_face::FontRegistry::global()
                        .resolve(&family, weight, style)
                        .is_some()
                })
            }),
        );
        set.set_property(
            "load",
            Value::function(|_, args| {
                let query = arg(&args, 0).to_js_string();
                let text = args
                    .get(1)
                    .map(Value::to_js_string)
                    .unwrap_or_else(|| " ".to_string());
                let faces = matching_faces_for_text(&query, &text);
                #[cfg(feature = "dynamic-js")]
                crate::dynamic_script::request_stylesheet_font_faces(&faces, &text);
                let mut promises = Vec::with_capacity(faces.len());
                for face in &faces {
                    if face.get_property("__w3cos_stylesheet_connected").to_bool() {
                        promises.push(stylesheet_face_loaded_promise(face));
                    } else {
                        match load_face(face) {
                            Ok(()) => promises.push(resolved(face.clone())),
                            Err(error) => return rejected_load_error(&error),
                        }
                    }
                }
                w3cos_core::promise::all(vec![Value::array(promises)])
            }),
        );
        for name in ["values", "keys"] {
            set.set_property(
                name,
                Value::function(|_, _| {
                    Value::array(FONT_FACES.with(|faces| faces.borrow().clone()))
                }),
            );
        }
        set.set_property(
            "entries",
            Value::function(|_, _| {
                Value::array(FONT_FACES.with(|faces| {
                    faces
                        .borrow()
                        .iter()
                        .map(|face| Value::array(vec![face.clone(), face.clone()]))
                        .collect()
                }))
            }),
        );
        let set_for_each = set.clone();
        set.set_property(
            "forEach",
            Value::function(move |_, args| {
                let callback = arg(&args, 0);
                let this_arg = arg(&args, 1);
                for face in FONT_FACES.with(|faces| faces.borrow().clone()) {
                    callback.call(
                        this_arg.clone(),
                        vec![face.clone(), face, set_for_each.clone()],
                    );
                }
                Value::Undefined
            }),
        );
        let set_for_ready = set.clone();
        set.set_property(
            "__w3cos_getter_ready",
            Value::function(move |_, _| {
                // A stylesheet may finish before the streaming parser has
                // appended the text that selects one of its lazy @font-face
                // rules. Browser `document.fonts.ready` observes the complete
                // current document, so discover that demand before choosing
                // the ready cycle rather than returning an already-resolved
                // promise backed by fallback metrics.
                #[cfg(feature = "dynamic-js")]
                crate::dynamic_script::request_document_stylesheet_fonts();
                ready_promise(&set_for_ready)
            }),
        );
        for name in ["onloading", "onloadingdone", "onloadingerror"] {
            set.set_property(name, Value::Null);
        }
        w3cos_core::class::set_prototype_of(&set, &font_face_set_class().get_property("prototype"));
        *slot.borrow_mut() = Some(set.clone());
        set
    })
}

pub fn reset() {
    FONT_FACES.with(|faces| faces.borrow_mut().clear());
    STYLESHEET_FONT_FACES.with(|faces| faces.borrow_mut().clear());
    JS_FAMILIES.with(|families| families.borrow_mut().clear());
    ACTIVE_FONT_LOADS.with(|active| active.set(0));
    READY_BLOCKERS.with(|blockers| blockers.set(0));
    READY_CYCLE.with(|cycle| cycle.borrow_mut().take());
    CYCLE_LOADED_FACES.with(|faces| faces.borrow_mut().clear());
    CYCLE_FAILED_FACES.with(|faces| faces.borrow_mut().clear());
    if let Some(set) = FONT_FACE_SET_VALUE.with(|slot| slot.borrow().clone()) {
        set.set_property("status", Value::string("loaded"));
        update_size(&set);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use crate::jsdom::{document_value, drain_microtasks, reset_bridge, window_value};

    const TEST_FONT: &[u8] = include_bytes!("../assets/Inter-Regular.ttf");

    fn setup_js() {
        crate::dom::reset_document();
        reset_bridge();
        crate::cookie_store_web::reset();
        reset();
    }

    fn construct_face(family: &str, source: &str) -> Value {
        w3cos_core::class::construct(
            &window_value().get_property("FontFace"),
            vec![Value::string(family), Value::string(source)],
        )
    }

    fn read_http_request(stream: &mut TcpStream) -> String {
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            bytes.push(byte[0]);
        }
        String::from_utf8(bytes).unwrap()
    }

    fn write_http_response(stream: &mut TcpStream, status: u16, reason: &str, body: &[u8]) {
        write!(
            stream,
            "HTTP/1.1 {status} {reason}\r\nContent-Type: font/ttf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        let _ = stream.write_all(body);
    }

    fn request_path(request: &str) -> &str {
        request.split_whitespace().nth(1).unwrap_or(request)
    }

    fn rejected_name(promise: &Value) -> String {
        drain_microtasks();
        match w3cos_core::promise::status(promise) {
            Some(w3cos_core::promise::PromiseStatus::Rejected(error)) => {
                error.get_property("name").to_js_string()
            }
            Some(w3cos_core::promise::PromiseStatus::Pending) => {
                panic!("expected a rejected FontFace promise, got pending")
            }
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(_)) => {
                panic!("expected a rejected FontFace promise, got fulfilled")
            }
            None => panic!("expected a rejected FontFace promise, got none"),
        }
    }

    fn await_loaded(promise: &Value) -> Value {
        drain_microtasks();
        match w3cos_core::promise::status(promise) {
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(value)) => value,
            Some(w3cos_core::promise::PromiseStatus::Pending) => {
                panic!("expected a fulfilled FontFace promise, got pending")
            }
            Some(w3cos_core::promise::PromiseStatus::Rejected(error)) => panic!(
                "expected a fulfilled FontFace promise, got {} {}",
                error.get_property("name").to_js_string(),
                error.get_property("message").to_js_string()
            ),
            None => panic!("expected a fulfilled FontFace promise, got none"),
        }
    }

    #[test]
    fn stylesheet_readiness_waits_for_the_font_load_it_discovers() {
        reset();
        let fonts = font_face_set_value();
        begin_font_readiness();
        let ready = fonts.get_property("ready");
        assert!(matches!(
            w3cos_core::promise::status(&ready),
            Some(w3cos_core::promise::PromiseStatus::Pending)
        ));

        begin_font_loading(Vec::new());
        finish_font_readiness();
        assert!(matches!(
            w3cos_core::promise::status(&ready),
            Some(w3cos_core::promise::PromiseStatus::Pending)
        ));

        finish_font_loading(Vec::new(), Vec::new());
        crate::jsdom::drain_microtasks();
        assert!(matches!(
            w3cos_core::promise::status(&ready),
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(_))
        ));
        reset();
    }

    #[test]
    fn network_url_font_face_load_fetches_bytes_and_resolves_ready() {
        setup_js();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind font fixture");
        let address = listener.local_addr().expect("font fixture address");
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept font request");
            let request = read_http_request(&mut socket);
            assert!(request.starts_with("GET /Inter-Regular.ttf "), "{request}");
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("accept: font/woff2,font/woff,font/ttf,font/otf")
            );
            write_http_response(&mut socket, 200, "OK", TEST_FONT);
        });

        let fonts = document_value().get_property("fonts");
        let face = construct_face(
            "W3COS Network Absolute",
            &format!("url(http://{address}/Inter-Regular.ttf)"),
        );
        fonts.call_method("add", vec![face.clone()]);
        let loaded = face.call_method("load", vec![]);
        let face_value = await_loaded(&loaded);
        assert_eq!(face_value.get_property("status").to_js_string(), "loaded");
        assert_eq!(face.get_property("status").to_js_string(), "loaded");
        drain_microtasks();
        assert!(matches!(
            w3cos_core::promise::status(&face.get_property("loaded")),
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(_))
        ));
        drain_microtasks();
        assert!(matches!(
            w3cos_core::promise::status(&fonts.get_property("ready")),
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(_))
        ));
        assert!(
            crate::font_face::FontRegistry::global()
                .resolve(
                    "W3COS Network Absolute",
                    FontWeight::NORMAL,
                    FontFaceStyle::Normal,
                )
                .is_some()
        );
        server.join().expect("font fixture completed");
    }

    #[test]
    fn relative_font_face_url_resolves_against_document_base() {
        setup_js();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind relative font fixture");
        let address = listener
            .local_addr()
            .expect("relative font fixture address");
        crate::cookie_store_web::set_active_url(&format!("http://{address}/pages/index.html"));
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept relative font request");
            let request = read_http_request(&mut socket);
            assert_eq!(request_path(&request), "/pages/fonts/ok.ttf", "{request}");
            write_http_response(&mut socket, 200, "OK", TEST_FONT);
        });

        let fonts = document_value().get_property("fonts");
        let face = construct_face(
            "W3COS Network Relative",
            "url(\"fonts/ok.ttf\") format(\"truetype\")",
        );
        fonts.call_method("add", vec![face.clone()]);
        let loaded = face.call_method("load", vec![]);
        await_loaded(&loaded);
        assert_eq!(face.get_property("status").to_js_string(), "loaded");
        server.join().expect("relative font fixture completed");
    }

    #[test]
    fn http_404_and_unreachable_font_face_reject_network_error() {
        setup_js();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 404 font fixture");
        let address = listener.local_addr().expect("404 font fixture address");
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("accept 404 font request");
            let request = read_http_request(&mut socket);
            assert!(request.starts_with("GET /missing.ttf "), "{request}");
            write_http_response(&mut socket, 404, "Not Found", b"");
        });

        let missing = construct_face(
            "W3COS Network Missing",
            &format!("url(\"http://{address}/missing.ttf\")"),
        );
        let missing_load = missing.call_method("load", vec![]);
        assert_eq!(rejected_name(&missing_load), "NetworkError");
        assert_eq!(missing.get_property("status").to_js_string(), "error");
        let loaded_again = missing.get_property("loaded");
        assert_eq!(rejected_name(&loaded_again), "NetworkError");
        server.join().expect("404 font fixture completed");

        let closed = TcpListener::bind("127.0.0.1:0").expect("bind unreachable font fixture");
        let unreachable = closed.local_addr().expect("unreachable font address");
        drop(closed);
        let face = construct_face(
            "W3COS Network Unreachable",
            &format!("url(http://{unreachable}/gone.ttf)"),
        );
        let load = face.call_method("load", vec![]);
        let error_name = rejected_name(&load);
        assert_eq!(error_name, "NetworkError");
        assert_eq!(face.get_property("status").to_js_string(), "error");
        drain_microtasks();
        match w3cos_core::promise::status(&load) {
            Some(w3cos_core::promise::PromiseStatus::Rejected(error)) => {
                assert!(w3cos_core::class::instance_of(
                    &error,
                    &window_value().get_property("DOMException")
                ));
            }
            Some(w3cos_core::promise::PromiseStatus::Pending) => {
                panic!("expected DOMException rejection, got pending")
            }
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(_)) => {
                panic!("expected DOMException rejection, got fulfilled")
            }
            None => panic!("expected DOMException rejection, got none"),
        }
    }

    #[test]
    fn multi_source_font_face_skips_404_and_loads_the_next_url() {
        setup_js();
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fallback font fixture");
        let address = listener
            .local_addr()
            .expect("fallback font fixture address");
        let server = std::thread::spawn(move || {
            let (mut missing, _) = listener.accept().expect("accept missing fallback source");
            let request = read_http_request(&mut missing);
            assert!(request.starts_with("GET /missing.ttf "), "{request}");
            write_http_response(&mut missing, 404, "Not Found", b"");
            drop(missing);

            let (mut ok, _) = listener.accept().expect("accept valid fallback source");
            let request = read_http_request(&mut ok);
            assert!(request.starts_with("GET /ok.ttf "), "{request}");
            write_http_response(&mut ok, 200, "OK", TEST_FONT);
        });

        let fonts = document_value().get_property("fonts");
        let face = construct_face(
            "W3COS Network Fallback",
            &format!(
                "local(\"Definitely Missing W3COS Font Face\"), \
                 url(\"http://{address}/missing.ttf\"), \
                 url(\"http://{address}/ok.ttf\")"
            ),
        );
        fonts.call_method("add", vec![face.clone()]);
        let loaded = fonts.call_method(
            "load",
            vec![Value::string("12px \"W3COS Network Fallback\"")],
        );
        let faces = await_loaded(&loaded);
        assert_eq!(faces.get_property("length").to_number(), 1.0);
        assert_eq!(face.get_property("status").to_js_string(), "loaded");
        drain_microtasks();
        assert!(matches!(
            w3cos_core::promise::status(&fonts.get_property("ready")),
            Some(w3cos_core::promise::PromiseStatus::Fulfilled(_))
        ));
        server.join().expect("fallback font fixture completed");
    }

    #[test]
    fn parse_css_font_sources_keeps_url_and_local_candidates() {
        let sources = parse_css_font_sources(
            "local(\"Missing\"), url(\"http://example.test/a.ttf\") format(\"truetype\"), url('fonts/b.woff2')",
        );
        assert!(matches!(&sources[0], CssFontSrc::Local(name) if name == "Missing"));
        assert!(matches!(&sources[1], CssFontSrc::Url(url) if url == "http://example.test/a.ttf"));
        assert!(matches!(&sources[2], CssFontSrc::Url(url) if url == "fonts/b.woff2"));
    }
}
