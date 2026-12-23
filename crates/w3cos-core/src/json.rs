//! `JSON.parse` / `JSON.stringify` for the ESM compile pipeline.
//!
//! Parsing goes through `serde_json` and converts into `Value`s (objects
//! become plain `Value::object` hash maps). Both functions signal JS
//! exceptions with `std::panic::panic_any(error_value)` so compiled
//! `try/catch` sees an object with a `message` property.
//!
//! Best-effort corners: the reviver walks bottom-up (array indices as
//! string keys; returning `undefined` deletes object properties but only
//! blanks array slots), the replacer supports the function and key-array
//! forms, and non-finite numbers serialize as `null`.

use std::collections::{HashMap, HashSet};

use crate::Value;

/// `JSON.parse(text[, reviver])`.
pub fn parse(args: Vec<Value>) -> Value {
    let owned: String;
    let text: &str = match args.first() {
        Some(Value::String(s)) => s.as_str(),
        Some(other) => {
            owned = other.to_js_string();
            &owned
        }
        None => {
            owned = Value::Undefined.to_js_string();
            &owned
        }
    };
    let obj_proto = crate::builtins::object_value().get_property("prototype");
    let value = match parse_json_str(text, &obj_proto) {
        Ok(value) => value,
        // A real SyntaxError instance: `${error}` reads "SyntaxError: …" and
        // `error instanceof SyntaxError` holds (Code-OSS jsonc fallback).
        Err(error) => crate::throw_value(crate::error_instance(
            "SyntaxError",
            vec![Value::string(&format!("{error} in JSON"))],
        )),
    };
    let reviver = args.get(1).cloned().unwrap_or(Value::Undefined);
    if reviver.is_function() {
        return walk_reviver(&reviver, "", value);
    }
    value
}

const MAX_JSON_DEPTH: usize = 512;

/// Direct RFC 8259 streaming parser into `w3cos_core::Value`. Avoids both
/// cloning the input JS string and building an intermediate `serde_json::Value`
/// tree (which previously tripled peak RSS when decoding MB-sized IPC payloads).
fn parse_json_str(text: &str, obj_proto: &Value) -> Result<Value, &'static str> {
    let mut parser = JsonParser {
        src: text,
        bytes: text.as_bytes(),
        pos: 0,
        depth: 0,
        obj_proto,
    };
    parser.skip_ws();
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("Unexpected trailing characters");
    }
    Ok(value)
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    obj_proto: &'a Value,
}

impl<'a> JsonParser<'a> {
    #[inline]
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<Value, &'static str> {
        match self.peek() {
            Some(b'n') => self.parse_literal(b"null", Value::Null),
            Some(b't') => self.parse_literal(b"true", Value::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", Value::Bool(false)),
            Some(b'"') => match self.parse_string()? {
                std::borrow::Cow::Borrowed(s) => Ok(Value::from(s)),
                std::borrow::Cow::Owned(s) => Ok(Value::from(s)),
            },
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(_) => Err("Unexpected token"),
            None => Err("Unexpected end of input"),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], value: Value) -> Result<Value, &'static str> {
        if self.bytes[self.pos..].starts_with(expected) {
            self.pos += expected.len();
            Ok(value)
        } else {
            Err("Unexpected token")
        }
    }

    fn parse_number(&mut self) -> Result<Value, &'static str> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("Invalid number"),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("Invalid number fraction");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("Invalid number exponent");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let slice = &self.src[start..self.pos];
        let n = slice.parse::<f64>().map_err(|_| "Invalid number")?;
        Ok(Value::Number(n))
    }

    fn parse_hex4(&mut self) -> Result<u16, &'static str> {
        if self.pos + 4 > self.bytes.len() {
            return Err("Incomplete unicode escape");
        }
        let mut val = 0u16;
        for _ in 0..4 {
            let b = self.bytes[self.pos];
            self.pos += 1;
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err("Invalid unicode escape"),
            };
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<std::borrow::Cow<'a, str>, &'static str> {
        debug_assert_eq!(self.peek(), Some(b'"'));
        self.pos += 1;
        let start = self.pos;
        // Fast path: scan for closing quote without escapes.
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                let s = &self.src[start..self.pos];
                self.pos += 1;
                return Ok(std::borrow::Cow::Borrowed(s));
            }
            if b == b'\\' {
                break;
            }
            if b < 0x20 {
                return Err("Unescaped control character in string");
            }
            self.pos += 1;
        }
        if self.pos >= self.bytes.len() {
            return Err("Unterminated string");
        }
        let mut out = String::from(&self.src[start..self.pos]);
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(std::borrow::Cow::Owned(out));
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = self.peek().ok_or("Unterminated escape")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.pos + 2 <= self.bytes.len()
                                && self.bytes[self.pos] == b'\\'
                                && self.bytes[self.pos + 1] == b'u'
                            {
                                let saved = self.pos;
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let cp = 0x10000
                                        + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(cp) {
                                        out.push(ch);
                                    } else {
                                        out.push(char::REPLACEMENT_CHARACTER);
                                    }
                                } else {
                                    self.pos = saved;
                                    out.push(char::REPLACEMENT_CHARACTER);
                                }
                            } else {
                                out.push(char::REPLACEMENT_CHARACTER);
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        } else {
                            out.push(char::REPLACEMENT_CHARACTER);
                        }
                    }
                    _ => return Err("Invalid escape sequence"),
                }
                continue;
            }
            if b < 0x20 {
                return Err("Unescaped control character in string");
            }
            // Copy contiguous run of plain UTF-8 bytes up to next quote/backslash/control.
            let run_start = self.pos;
            self.pos += 1;
            while self.pos < self.bytes.len() {
                let c = self.bytes[self.pos];
                if c == b'"' || c == b'\\' || c < 0x20 {
                    break;
                }
                self.pos += 1;
            }
            out.push_str(&self.src[run_start..self.pos]);
        }
        Err("Unterminated string")
    }

    fn parse_array(&mut self) -> Result<Value, &'static str> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err("Recursion limit exceeded");
        }
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(Value::array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Value::array(items));
                }
                _ => return Err("Expected ',' or ']'"),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Value, &'static str> {
        self.depth += 1;
        if self.depth > MAX_JSON_DEPTH {
            return Err("Recursion limit exceeded");
        }
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries: Vec<(std::borrow::Cow<'a, str>, Value)> = Vec::new();
        let mut index: Option<crate::fast_hash::FastMap<std::borrow::Cow<'a, str>, usize>> = None;
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            let value = Value::object_from_property_map(crate::property_map::PropertyMap::new());
            crate::class::set_prototype_of(&value, self.obj_proto);
            return Ok(value);
        }
        loop {
            if self.peek() != Some(b'"') {
                return Err("Expected string key");
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("Expected ':'");
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_value()?;
            if let Some(map) = index.as_mut() {
                if let Some(&pos) = map.get(key.as_ref()) {
                    entries[pos].1 = val;
                } else {
                    let pos = entries.len();
                    map.insert(key.clone(), pos);
                    entries.push((key, val));
                }
            } else if let Some(existing) =
                entries.iter_mut().find(|(k, _)| k.as_ref() == key.as_ref())
            {
                existing.1 = val;
            } else {
                entries.push((key, val));
                if entries.len() == 16 {
                    let mut map = crate::fast_hash::FastMap::default();
                    map.reserve(32);
                    for (i, (k, _)) in entries.iter().enumerate() {
                        map.insert(k.clone(), i);
                    }
                    index = Some(map);
                }
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    let props = crate::property_map::PropertyMap::from_ordered_str_entries(
                        entries.len(),
                        entries,
                    );
                    let value = Value::object_from_property_map(props);
                    crate::class::set_prototype_of(&value, self.obj_proto);
                    return Ok(value);
                }
                _ => return Err("Expected ',' or '}'"),
            }
        }
    }
}

/// Bottom-up reviver walk: children first, then `reviver(key, value)`.
fn walk_reviver(reviver: &Value, key: &str, value: Value) -> Value {
    let value = match &value {
        _ if value.as_array().is_some() => {
            let items = value.as_array().expect("array");
            let len = items.borrow().len();
            for index in 0..len {
                let child = items
                    .borrow()
                    .get(index)
                    .map(crate::value::array_slot_value)
                    .unwrap_or(Value::Undefined);
                let revived = walk_reviver(reviver, &index.to_string(), child);
                items.borrow_mut().set_value(
                    index,
                    if revived.is_undefined() {
                        crate::value::array_hole()
                    } else {
                        revived
                    },
                );
            }
            value
        }
        _ if value.as_object().is_some() => {
            let object = value.as_object().expect("object");
            let keys = object.borrow().keys();
            for child_key in keys {
                let child = object.borrow().get_direct(&child_key);
                let revived = walk_reviver(reviver, &child_key, child);
                if revived.is_undefined() {
                    object.borrow_mut().delete(&child_key);
                } else {
                    object.borrow_mut().set_direct(&child_key, revived);
                }
            }
            value
        }
        _ => value,
    };
    reviver.call(Value::Undefined, vec![Value::from(key.to_string()), value])
}

/// `JSON.stringify(value[, replacer[, space]])`.
pub fn stringify(args: Vec<Value>) -> Value {
    let value = args.first().cloned().unwrap_or(Value::Undefined);
    let replacer = args.get(1).cloned().unwrap_or(Value::Undefined);
    let gap_value = args.get(2).cloned().unwrap_or(Value::Undefined);
    // Only Number / String space applies. Symbol sentinels are strings in
    // the host but Type(space) is Symbol — silently ignored (empty gap).
    let gap = if let Some(n) = gap_value.as_number() {
        " ".repeat((n.max(0.0) as usize).min(10))
    } else if gap_value.type_of() == "string" {
        gap_value.to_js_string().chars().take(10).collect()
    } else {
        String::new()
    };
    let whitelist: Option<Vec<String>> = replacer
        .as_array()
        .map(|keys| keys.borrow().iter().map(|v| v.to_js_string()).collect());
    let mut context = SerializeContext {
        replacer,
        whitelist,
        gap,
        indent: String::new(),
        stack: HashSet::new(),
    };
    let mut out = String::new();
    if serialize_into(&mut context, "", &value, &mut out) {
        Value::from(out)
    } else {
        Value::Undefined
    }
}

struct SerializeContext {
    replacer: Value,
    whitelist: Option<Vec<String>>,
    gap: String,
    indent: String,
    /// Pointers of the arrays/objects currently being serialized (cycle
    /// detection) — removed again on the way out, so repeated (but not
    /// circular) references serialize fine.
    stack: HashSet<usize>,
}

impl SerializeContext {
    /// Enter a container; panics with a JS error value on a cycle.
    fn enter(&mut self, pointer: usize) {
        if !self.stack.insert(pointer) {
            crate::throw_value(crate::error_instance(
                "TypeError",
                vec![Value::string("Converting circular structure to JSON")],
            ));
        }
    }

    fn leave(&mut self, pointer: usize) {
        self.stack.remove(&pointer);
    }

    #[inline]
    fn colon(&self) -> &'static str {
        if self.gap.is_empty() { ":" } else { ": " }
    }
}

/// Streams JSON directly into `out`. Returns `false` when the value is omitted
/// (undefined / function) and leaves `out` unchanged.
fn serialize_into(
    context: &mut SerializeContext,
    key: &str,
    value: &Value,
    out: &mut String,
) -> bool {
    // SerializeJSONProperty step 2: an object's callable `toJSON` runs first.
    let to_json = if value.as_object().is_some() || value.as_array().is_some() {
        value.get_property("toJSON")
    } else {
        Value::Undefined
    };
    let called;
    let value = if to_json.is_callable() {
        called = to_json.call(value.clone(), vec![Value::from(key.to_string())]);
        &called
    } else {
        value
    };
    let replaced;
    let value = if context.replacer.is_function() {
        replaced = context.replacer.call(
            Value::Undefined,
            vec![Value::from(key.to_string()), value.clone()],
        );
        &replaced
    } else {
        value
    };
    match value.unpack() {
        crate::value::ValueUnpack::Undefined | crate::value::ValueUnpack::Function(_) => false,
        crate::value::ValueUnpack::Null => {
            out.push_str("null");
            true
        }
        crate::value::ValueUnpack::Bool(b) => {
            out.push_str(if b { "true" } else { "false" });
            true
        }
        crate::value::ValueUnpack::Number(n) => {
            write_json_number(n, out);
            true
        }
        crate::value::ValueUnpack::String(s) => {
            write_json_string(s.as_str(), out);
            true
        }
        crate::value::ValueUnpack::Array(items) => {
            let pointer = items.identity();
            context.enter(pointer);
            let borrowed = items.borrow();
            if borrowed.is_empty() {
                drop(borrowed);
                context.leave(pointer);
                out.push_str("[]");
                return true;
            }
            let prev_indent_len = context.indent.len();
            if !context.gap.is_empty() {
                context.indent.push_str(&context.gap);
            }
            out.push('[');
            let mut key_buf = String::new();
            for (index, item) in borrowed.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if !context.gap.is_empty() {
                    out.push('\n');
                    out.push_str(&context.indent);
                }
                if crate::value::is_array_hole(&item) {
                    out.push_str("null");
                } else {
                    use std::fmt::Write;
                    key_buf.clear();
                    let _ = write!(&mut key_buf, "{index}");
                    if !serialize_into(context, &key_buf, &item, out) {
                        out.push_str("null");
                    }
                }
            }
            drop(borrowed);
            context.indent.truncate(prev_indent_len);
            if !context.gap.is_empty() {
                out.push('\n');
                out.push_str(&context.indent);
            }
            out.push(']');
            context.leave(pointer);
            true
        }
        crate::value::ValueUnpack::Object(object) => {
            let pointer = object.identity();
            context.enter(pointer);
            let keys = object.borrow().visible_own_keys();
            let prev_indent_len = context.indent.len();
            if !context.gap.is_empty() {
                context.indent.push_str(&context.gap);
            }
            out.push('{');
            let mut wrote_any = false;
            for key in keys {
                // Hidden runtime plumbing never reaches JSON output, nor do
                // non-enumerable properties (SerializeJSONObject uses
                // EnumerableOwnProperties).
                if key.starts_with("__w3cos_") || object.borrow().rare_non_enumerable(&key) {
                    continue;
                }
                if let Some(allowed) = &context.whitelist {
                    if !allowed.contains(&key) {
                        continue;
                    }
                }
                let has_data = object.borrow().properties.contains_key(key.as_str());
                let child = if has_data {
                    object.borrow().get_direct(&key)
                } else {
                    // Accessor property: [[Get]] runs the getter.
                    value.get_property(&key)
                };
                let mark = out.len();
                if wrote_any {
                    out.push(',');
                }
                if !context.gap.is_empty() {
                    out.push('\n');
                    out.push_str(&context.indent);
                }
                write_json_string(&key, out);
                out.push_str(context.colon());
                if serialize_into(context, &key, &child, out) {
                    wrote_any = true;
                } else {
                    out.truncate(mark);
                }
            }
            context.indent.truncate(prev_indent_len);
            if wrote_any && !context.gap.is_empty() {
                out.push('\n');
                out.push_str(&context.indent);
            }
            out.push('}');
            context.leave(pointer);
            true
        }
    }
}

/// JS number → JSON text: integers without a trailing `.0`, non-finite
/// values as `null`.
fn write_json_number(n: f64, out: &mut String) {
    use std::fmt::Write;
    if !n.is_finite() {
        out.push_str("null");
    } else if n == 0.0 {
        out.push('0');
    } else if n.fract() == 0.0 && n.abs() < (1u64 << 53) as f64 {
        let _ = write!(out, "{}", n as i64);
    } else {
        let _ = write!(out, "{n}");
    }
}

/// Quote + escape directly into `out` per RFC 8259 (matching `serde_json::to_string`).
fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            0x08 => Some("\\b"),
            0x0C => Some("\\f"),
            b'\n' => Some("\\n"),
            b'\r' => Some("\\r"),
            b'\t' => Some("\\t"),
            0x00..=0x1F => None,
            _ => continue,
        };
        if start < i {
            out.push_str(&s[start..i]);
        }
        if let Some(seq) = esc {
            out.push_str(seq);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "\\u{:04x}", b);
        }
        start = i + 1;
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn roundtrip(text: &str) -> String {
        let parsed = parse(vec![Value::string(text)]);
        stringify(vec![parsed]).to_js_string()
    }

    /// Test helper: unwrap a caught JS-exception payload into its Value.
    fn payload_value(payload: Box<dyn std::any::Any + Send>) -> Value {
        crate::promise::payload_to_value(payload)
    }

    #[test]
    fn parse_primitives() {
        assert_eq!(parse(vec![Value::string("42")]).to_number(), 42.0);
        assert_eq!(parse(vec![Value::string("\"hi\"")]).to_js_string(), "hi");
        assert!(parse(vec![Value::string("true")]).to_bool());
        assert!(parse(vec![Value::string("null")]).is_null());
    }

    #[test]
    fn roundtrips_nested() {
        // Object key order follows HashMap iteration, so compare
        // structurally: parse the roundtripped text and inspect fields.
        let text =
            r#"{"name":"monaco","tags":["editor","core"],"opts":{"tab":4,"on":true},"nil":null}"#;
        let value = parse(vec![Value::string(&roundtrip(text))]);
        assert_eq!(value.get_property("name").to_js_string(), "monaco");
        assert_eq!(
            value.get_property("tags").get_property("1").to_js_string(),
            "core"
        );
        assert_eq!(
            value.get_property("opts").get_property("tab").to_number(),
            4.0
        );
        assert!(value.get_property("opts").get_property("on").to_bool());
        assert!(value.get_property("nil").is_null());
    }

    #[test]
    fn parse_builds_navigable_values() {
        let value = parse(vec![Value::string(r#"{"a":[{"b":3}]}"#)]);
        let item = value.get_property("a").get_property("0").get_property("b");
        assert_eq!(item.to_number(), 3.0);
    }

    #[test]
    fn parse_builds_plain_objects_with_the_shared_object_prototype() {
        let value = parse(vec![Value::string(r#"{"nested":{"ok":true}}"#)]);
        let prototype = crate::class::get_prototype_of(&value);
        let object_prototype = crate::builtins::object_value().get_property("prototype");
        assert!(prototype.strict_eq(&object_prototype));
        assert!(
            crate::class::get_prototype_of(&value.get_property("nested"))
                .strict_eq(&object_prototype)
        );
    }

    #[test]
    fn invalid_json_throws_js_error() {
        let outcome = catch_unwind(AssertUnwindSafe(|| parse(vec![Value::string("{oops")])));
        let payload = outcome.expect_err("invalid JSON must panic");
        let error = payload_value(payload);
        assert!(error.is_object());
        assert_eq!(error.get_property("name").to_js_string(), "SyntaxError");
        assert!(crate::class::instance_of(
            &error,
            &crate::error_class("SyntaxError")
        ));
        assert!(error.to_js_string().starts_with("SyntaxError: "));
    }

    #[test]
    fn reviver_transforms_and_deletes() {
        let reviver = Value::function(|_, args| {
            let key = args[0].to_js_string();
            let value = args.get(1).cloned().unwrap_or(Value::Undefined);
            if key == "drop" {
                Value::Undefined
            } else if value.is_number() {
                Value::Number(value.to_number() * 2.0)
            } else {
                value
            }
        });
        let parsed = parse(vec![Value::string(r#"{"a":1,"drop":2}"#), reviver]);
        assert_eq!(parsed.get_property("a").to_number(), 2.0);
        assert!(parsed.get_property("drop").is_undefined());
    }

    #[test]
    fn stringify_omits_undefined_and_functions_in_objects() {
        let mut props = HashMap::new();
        props.insert("keep".to_string(), Value::Number(1.0));
        props.insert("undef".to_string(), Value::Undefined);
        props.insert("func".to_string(), Value::function(|_, _| Value::Undefined));
        let text = stringify(vec![Value::object(props)]).to_js_string();
        assert_eq!(text, r#"{"keep":1}"#);
    }

    #[test]
    fn stringify_nulls_undefined_and_functions_in_arrays() {
        let text = stringify(vec![Value::array(vec![
            Value::Number(1.0),
            Value::Undefined,
            Value::function(|_, _| Value::Undefined),
        ])])
        .to_js_string();
        assert_eq!(text, "[1,null,null]");
    }

    #[test]
    fn stringify_top_level_undefined_is_undefined() {
        assert!(stringify(vec![Value::Undefined]).is_undefined());
        assert!(stringify(vec![Value::function(|_, _| Value::Undefined)]).is_undefined());
    }

    #[test]
    fn stringify_numbers_without_trailing_zero() {
        assert_eq!(stringify(vec![Value::Number(42.0)]).to_js_string(), "42");
        assert_eq!(stringify(vec![Value::Number(3.14)]).to_js_string(), "3.14");
        assert_eq!(
            stringify(vec![Value::Number(f64::INFINITY)]).to_js_string(),
            "null"
        );
    }

    #[test]
    fn stringify_with_space_argument() {
        let value = parse(vec![Value::string(r#"{"a":1,"b":[true,null]}"#)]);
        let text =
            stringify(vec![value.clone(), Value::Undefined, Value::Number(2.0)]).to_js_string();
        // Key order within a HashMap is not stable — check structure.
        assert!(text.contains("\n  \"a\": 1"));
        assert!(text.contains("\n  \"b\": [\n    true,\n    null\n  ]"));
        assert!(text.ends_with("\n}"));

        let compact = stringify(vec![value, Value::Undefined, Value::string("__")]).to_js_string();
        assert!(compact.contains("\n__\"a\": 1"));
    }

    #[test]
    fn stringify_string_space_argument() {
        let value = parse(vec![Value::string(r#"{"x":1}"#)]);
        let text = stringify(vec![value, Value::Undefined, Value::string("\t")]).to_js_string();
        assert!(text.contains("\n\t\"x\": 1"));
    }

    #[test]
    fn stringify_escapes_strings() {
        assert_eq!(
            stringify(vec![Value::string("a\"b\nc")]).to_js_string(),
            r#""a\"b\nc""#
        );
    }

    #[test]
    fn circular_structure_throws() {
        let array = Value::array(Vec::new());
        array.call_method("push", vec![array.clone()]);
        let outcome = catch_unwind(AssertUnwindSafe(|| stringify(vec![array])));
        let payload = outcome.expect_err("circular input must panic");
        let error = payload_value(payload);
        assert!(
            error
                .get_property("message")
                .to_js_string()
                .contains("circular")
        );
    }

    #[test]
    fn repeated_but_not_circular_references_are_fine() {
        let shared = Value::array(vec![Value::Number(1.0)]);
        let outer = Value::array(vec![shared.clone(), shared]);
        assert_eq!(stringify(vec![outer]).to_js_string(), "[[1],[1]]");
    }

    #[test]
    fn replacer_array_whitelists_keys() {
        let value = parse(vec![Value::string(r#"{"a":1,"b":2}"#)]);
        let text = stringify(vec![value, Value::array(vec![Value::string("a")])]).to_js_string();
        assert_eq!(text, r#"{"a":1}"#);
    }

    #[test]
    fn long_json_strings_are_not_interned_in_page_arena() {
        let before = crate::page_arena::allocated_bytes();
        let payload = "a".repeat(8192);
        let json = format!(r#"{{"payload":"{payload}"}}"#);
        let parsed = parse(vec![Value::from(json)]);
        assert_eq!(parsed.get_property("payload").to_js_string().len(), 8192);
        let retained = crate::page_arena::allocated_bytes() - before;
        assert!(
            retained < 4096,
            "{retained} bytes interned for one 8 KiB JSON string"
        );
    }

    #[test]
    fn streaming_parse_handles_duplicates_surrogates_escapes_and_trailing_garbage() {
        let dup = parse(vec![Value::string(r#"{"a":1,"b":2,"a":3}"#)]);
        assert_eq!(dup.get_property("a").to_number(), 3.0);
        assert_eq!(dup.get_property("b").to_number(), 2.0);

        let emoji = parse(vec![Value::string(r#""\uD83D\uDE00\n\t\/\\""#)]);
        assert_eq!(emoji.to_js_string(), "😀\n\t/\\");

        let trailing = crate::catch_js(|| parse(vec![Value::string("123 456")]));
        assert!(trailing.is_err());
    }
}
