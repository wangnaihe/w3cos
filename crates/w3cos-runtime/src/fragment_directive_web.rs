//! URL Fragment Text Directives (`#:~:text=`).
//!
//! Parses WICG text directives from the existing Location/URL hash, matches
//! them against visible document text, scrolls the first hit into view, and
//! registers the ranges on `CSS.highlights` as `target-text` so compositor
//! `::target-text` painting can draw them. Malformed directives and misses
//! keep an explicit warning and never invent a match.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use w3cos_core::Value;

const TARGET_TEXT_HIGHLIGHT: &str = "target-text";
const DIRECTIVE_INTRO: &str = ":~:";

thread_local! {
    static CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static VALUE: RefCell<Option<Value>> = const { RefCell::new(None) };
    static HAS_TARGET_TEXT: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    static LAST_WARNING: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TextDirective {
    prefix: Option<String>,
    start: String,
    end: Option<String>,
    suffix: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct TextPos {
    node: u32,
    offset: u32,
}

pub fn fragment_directive_class() -> Value {
    let class = CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = Value::function(|_, _| {
            w3cos_core::throw_value(Value::object(HashMap::from([
                ("name".into(), Value::string("TypeError")),
                (
                    "message".into(),
                    Value::string("Illegal constructor: FragmentDirective"),
                ),
            ])))
        });
        class.set_property("name", Value::string("FragmentDirective"));
        class.set_property(
            "prototype",
            Value::object(HashMap::from([("constructor".into(), class.clone())])),
        );
        *slot.borrow_mut() = Some(class.clone());
        class
    });
    // `window.document` is lazy. Install the Document prototype member when
    // the global constructor is exposed as well as when the singleton is
    // first materialized, so surface inventories see the browser shape.
    crate::dom_constructors::prototype("Document")
        .set_property("fragmentDirective", Value::Undefined);
    class
}

fn fragment_directive_value() -> Value {
    VALUE.with(|slot| {
        if let Some(value) = slot.borrow().clone() {
            return value;
        }
        let value = Value::object(HashMap::new());
        w3cos_core::class::set_prototype_of(
            &value,
            &fragment_directive_class().get_property("prototype"),
        );
        *slot.borrow_mut() = Some(value.clone());
        value
    })
}

pub fn install_document(document: &Value) {
    document.set_property(
        "__w3cos_getter_fragmentDirective",
        Value::function(|_, _| fragment_directive_value()),
    );
    crate::dom_constructors::prototype("Document")
        .set_property("fragmentDirective", Value::Undefined);
}

/// Release the document-scoped fragment-directive wrapper.
pub fn reset_realm() {
    VALUE.with(|slot| {
        slot.borrow_mut().take();
    });
    HAS_TARGET_TEXT.with(|slot| slot.set(false));
    #[cfg(test)]
    LAST_WARNING.with(|slot| {
        slot.borrow_mut().take();
    });
}

/// User fragment before `:~:`, without a leading `#`.
pub(crate) fn user_fragment(hash: &str) -> &str {
    split_hash(hash).0
}

/// Percent-decoded element id from the user fragment, if one is present.
pub(crate) fn element_id_from_hash(hash: &str) -> Option<String> {
    let user = user_fragment(hash);
    if user.is_empty() {
        return None;
    }
    Some(percent_decode(user).unwrap_or_else(|| user.to_string()))
}

/// Parse `#:~:text=` directives from a Location hash, match the document,
/// scroll and highlight. Returns whether a text match was applied.
pub(crate) fn apply_hash(hash: &str) -> bool {
    let (_, directives) = split_hash(hash);
    let Some(directives) = directives else {
        clear_target_text();
        return false;
    };

    let mut malformed = false;
    let mut parsed = Vec::new();
    for part in directives.split('&') {
        if part.is_empty() {
            continue;
        }
        let Some((name, value)) = part.split_once('=') else {
            if part == "text" {
                malformed = true;
            }
            continue;
        };
        if name != "text" {
            continue;
        }
        match parse_text_directive(value) {
            Some(directive) => parsed.push(directive),
            None => malformed = true,
        }
    }
    if malformed {
        warn("FragmentDirective text directive is malformed; no match was invented");
    }
    if parsed.is_empty() {
        clear_target_text();
        return false;
    }

    let (haystack, map) = collect_visible_text();
    let mut ranges = Vec::new();
    for directive in &parsed {
        if let Some(range) = find_directive(&haystack, &map, directive) {
            ranges.push(range);
        }
    }
    if ranges.is_empty() {
        warn("FragmentDirective text directive did not match document text; no match was invented");
        clear_target_text();
        return false;
    }
    highlight_and_scroll(ranges);
    true
}

fn split_hash(hash: &str) -> (&str, Option<&str>) {
    let hash = hash.strip_prefix('#').unwrap_or(hash);
    match hash.split_once(DIRECTIVE_INTRO) {
        Some((user, directives)) => (user, Some(directives)),
        None => (hash, None),
    }
}

fn parse_text_directive(value: &str) -> Option<TextDirective> {
    if value.is_empty() {
        return None;
    }
    let mut tokens: Vec<&str> = value.split(',').collect();
    let mut prefix = None;
    let mut suffix = None;
    if tokens.len() > 1 && tokens[0].ends_with('-') {
        let raw = tokens.remove(0);
        let decoded = percent_decode(&raw[..raw.len() - 1])?;
        if decoded.is_empty() {
            return None;
        }
        prefix = Some(decoded);
    }
    if tokens.len() > 1 && tokens.last().is_some_and(|token| token.starts_with('-')) {
        let raw = tokens.pop()?;
        let decoded = percent_decode(&raw[1..])?;
        if decoded.is_empty() {
            return None;
        }
        suffix = Some(decoded);
    }
    match tokens.as_slice() {
        [start] => {
            let start = percent_decode(start)?;
            if start.is_empty() {
                return None;
            }
            Some(TextDirective {
                prefix,
                start,
                end: None,
                suffix,
            })
        }
        [start, end] => {
            let start = percent_decode(start)?;
            let end = percent_decode(end)?;
            if start.is_empty() || end.is_empty() {
                return None;
            }
            Some(TextDirective {
                prefix,
                start,
                end: Some(end),
                suffix,
            })
        }
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            match (
                bytes.get(i + 1).copied().and_then(from_hex),
                bytes.get(i + 2).copied().and_then(from_hex),
            ) {
                (Some(hi), Some(lo)) => {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            }
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn fold_chars(text: &str) -> Vec<char> {
    let mut out = Vec::new();
    let mut in_space = true;
    for character in text.chars() {
        if character.is_whitespace() {
            if !in_space && !out.is_empty() {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.extend(character.to_lowercase());
            in_space = false;
        }
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

fn collect_visible_text() -> (Vec<char>, Vec<TextPos>) {
    let mut haystack = Vec::new();
    let mut map = Vec::new();
    let mut in_space = true;
    collect_node(
        crate::dom::body_id(),
        &mut haystack,
        &mut map,
        &mut in_space,
    );
    if haystack.last() == Some(&' ') {
        haystack.pop();
        map.pop();
    }
    (haystack, map)
}

fn skip_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("noscript")
        || tag.eq_ignore_ascii_case("textarea")
        || tag.eq_ignore_ascii_case("template")
        || tag.eq_ignore_ascii_case("head")
}

fn collect_node(node: u32, haystack: &mut Vec<char>, map: &mut Vec<TextPos>, in_space: &mut bool) {
    match crate::dom::node_type(node) {
        1 => {
            if skip_tag(&crate::dom::tag_name(node)) {
                return;
            }
            for child in crate::dom::children(node) {
                collect_node(child, haystack, map, in_space);
            }
        }
        3 | 4 => {
            let Some(text) = crate::dom::get_text_content(node) else {
                return;
            };
            let mut offset = 0u32;
            for character in text.chars() {
                if character.is_whitespace() {
                    if !*in_space && !haystack.is_empty() {
                        haystack.push(' ');
                        map.push(TextPos { node, offset });
                        *in_space = true;
                    }
                } else {
                    for folded in character.to_lowercase() {
                        haystack.push(folded);
                        map.push(TextPos { node, offset });
                    }
                    *in_space = false;
                }
                offset += 1;
            }
        }
        _ => {}
    }
}

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric()
}

fn word_boundary_start(haystack: &[char], index: usize) -> bool {
    index == 0 || !is_word_char(haystack[index - 1])
}

fn word_boundary_end(haystack: &[char], index: usize) -> bool {
    index == haystack.len() || !is_word_char(haystack[index])
}

fn find_substring(haystack: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn has_affix(haystack: &[char], mut boundary: usize, affix: &[char], before: bool) -> bool {
    if affix.is_empty() {
        return false;
    }
    if before {
        if boundary > 0 && haystack[boundary - 1] == ' ' {
            boundary -= 1;
        }
        if boundary < affix.len() {
            return false;
        }
        let from = boundary - affix.len();
        haystack[from..boundary] == *affix && word_boundary_start(haystack, from)
    } else {
        if boundary < haystack.len() && haystack[boundary] == ' ' {
            boundary += 1;
        }
        let Some(to) = boundary.checked_add(affix.len()) else {
            return false;
        };
        if to > haystack.len() {
            return false;
        }
        haystack[boundary..to] == *affix && word_boundary_end(haystack, to)
    }
}

fn find_directive(
    haystack: &[char],
    map: &[TextPos],
    directive: &TextDirective,
) -> Option<(TextPos, TextPos)> {
    let start = fold_chars(&directive.start);
    if start.is_empty() {
        return None;
    }
    let prefix = directive.prefix.as_deref().map(fold_chars);
    let end = directive.end.as_deref().map(fold_chars);
    let suffix = directive.suffix.as_deref().map(fold_chars);
    if prefix.as_ref().is_some_and(Vec::is_empty)
        || end.as_ref().is_some_and(Vec::is_empty)
        || suffix.as_ref().is_some_and(Vec::is_empty)
    {
        return None;
    }

    let mut search_from = 0;
    while let Some(relative) = find_substring(&haystack[search_from..], &start) {
        let start_at = search_from + relative;
        let start_end = start_at + start.len();
        if !word_boundary_start(haystack, start_at) || !word_boundary_end(haystack, start_end) {
            search_from = start_at + 1;
            continue;
        }
        if let Some(prefix) = prefix.as_deref()
            && !has_affix(haystack, start_at, prefix, true)
        {
            search_from = start_at + 1;
            continue;
        }

        let range_end = if let Some(end) = end.as_deref() {
            let Some(relative_end) = find_substring(&haystack[start_end..], end) else {
                search_from = start_at + 1;
                continue;
            };
            let end_at = start_end + relative_end;
            let end_to = end_at + end.len();
            if !word_boundary_start(haystack, end_at) || !word_boundary_end(haystack, end_to) {
                search_from = start_at + 1;
                continue;
            }
            end_to
        } else {
            start_end
        };

        if let Some(suffix) = suffix.as_deref()
            && !has_affix(haystack, range_end, suffix, false)
        {
            search_from = start_at + 1;
            continue;
        }

        if start_at >= map.len() || range_end == 0 || range_end - 1 >= map.len() {
            return None;
        }
        let last = map[range_end - 1];
        return Some((
            map[start_at],
            TextPos {
                node: last.node,
                offset: last.offset.saturating_add(1),
            },
        ));
    }
    None
}

fn highlight_and_scroll(ranges: Vec<(TextPos, TextPos)>) {
    let values: Vec<Value> = ranges
        .iter()
        .map(|(start, end)| {
            crate::jsdom::range_value(start.node, start.offset, end.node, end.offset)
        })
        .collect();
    if values.is_empty() {
        return;
    }
    let highlight = w3cos_core::class::construct(&crate::highlight_web::highlight_class(), values);
    crate::highlight_web::highlight_registry_value()
        .call_method("set", vec![Value::string(TARGET_TEXT_HIGHLIGHT), highlight]);
    HAS_TARGET_TEXT.with(|slot| slot.set(true));

    if let Some(element) = nearest_element(ranges[0].0.node) {
        crate::jsdom::element_value(element).call_method("scrollIntoView", vec![]);
    }
}

fn nearest_element(mut node: u32) -> Option<u32> {
    loop {
        if crate::dom::node_type(node) == 1 {
            return Some(node);
        }
        node = crate::dom::parent_node(node)?;
    }
}

fn clear_target_text() {
    if !HAS_TARGET_TEXT.replace(false) {
        return;
    }
    crate::highlight_web::highlight_registry_value()
        .call_method("delete", vec![Value::string(TARGET_TEXT_HIGHLIGHT)]);
}

fn warn(message: &str) {
    #[cfg(test)]
    LAST_WARNING.with(|slot| {
        *slot.borrow_mut() = Some(message.to_string());
    });
    eprintln!("[w3cos] warning: {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use w3cos_dom::NodeId;

    fn setup() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::history::reset();
        LAST_WARNING.with(|slot| {
            slot.borrow_mut().take();
        });
    }

    fn last_warning() -> Option<String> {
        LAST_WARNING.with(|slot| slot.borrow().clone())
    }

    fn set_body_text(text: &str) -> Value {
        let document = crate::jsdom::document_value();
        let paragraph = document.call_method("createElement", vec![Value::string("p")]);
        paragraph.set_property("textContent", Value::string(text));
        document
            .get_property("body")
            .call_method("appendChild", vec![paragraph.clone()]);
        paragraph
    }

    fn target_text_strings() -> Vec<String> {
        let highlight = crate::jsdom::window_value()
            .get_property("CSS")
            .get_property("highlights")
            .call_method("get", vec![Value::string(TARGET_TEXT_HIGHLIGHT)]);
        if highlight.is_undefined() {
            return Vec::new();
        }
        highlight
            .call_method("values", vec![])
            .iter()
            .map(|range| range.call_method("toString", vec![]).to_js_string())
            .collect()
    }

    fn assign_hash(hash: &str) {
        crate::jsdom::window_value()
            .get_property("location")
            .set_property("hash", Value::string(hash));
    }

    #[test]
    fn document_exposes_stable_fragment_directive_identity() {
        setup();
        let document = crate::jsdom::document_value();
        install_document(&document);
        let first = document.get_property("fragmentDirective");
        let second = document.get_property("fragmentDirective");
        assert_eq!(first, second);
        assert!(w3cos_core::class::instance_of(
            &first,
            &fragment_directive_class()
        ));
        assert!(last_warning().is_none());
    }

    #[test]
    fn parses_prefix_suffix_and_range_directive_forms() {
        assert_eq!(
            parse_text_directive("Hello"),
            Some(TextDirective {
                prefix: None,
                start: "Hello".into(),
                end: None,
                suffix: None,
            })
        );
        assert_eq!(
            parse_text_directive("The-,quick"),
            Some(TextDirective {
                prefix: Some("The".into()),
                start: "quick".into(),
                end: None,
                suffix: None,
            })
        );
        assert_eq!(
            parse_text_directive("quick,-fox"),
            Some(TextDirective {
                prefix: None,
                start: "quick".into(),
                end: None,
                suffix: Some("fox".into()),
            })
        );
        assert_eq!(
            parse_text_directive("The-,quick,fox,-jumps"),
            Some(TextDirective {
                prefix: Some("The".into()),
                start: "quick".into(),
                end: Some("fox".into()),
                suffix: Some("jumps".into()),
            })
        );
        assert_eq!(
            parse_text_directive("quick,fox"),
            Some(TextDirective {
                prefix: None,
                start: "quick".into(),
                end: Some("fox".into()),
                suffix: None,
            })
        );
        assert_eq!(
            parse_text_directive("hello%20world"),
            Some(TextDirective {
                prefix: None,
                start: "hello world".into(),
                end: None,
                suffix: None,
            })
        );
        assert_eq!(
            parse_text_directive("foo%2Cbar"),
            Some(TextDirective {
                prefix: None,
                start: "foo,bar".into(),
                end: None,
                suffix: None,
            })
        );
        assert!(parse_text_directive("").is_none());
        assert!(parse_text_directive("a,b,c").is_none());
        assert!(parse_text_directive("-,start").is_none());
        assert!(parse_text_directive("start,-").is_none());
        assert!(parse_text_directive("start,").is_none());
        assert_eq!(user_fragment("#section:~:text=Hello"), "section");
        assert_eq!(user_fragment("#:~:text=Hello"), "");
        assert_eq!(user_fragment("#section"), "section");
        assert_eq!(
            element_id_from_hash("#hello%20world"),
            Some("hello world".into())
        );
        assert_eq!(element_id_from_hash("#:~:text=Hello"), None);
    }

    #[test]
    fn matches_and_highlights_simple_text_directive() {
        setup();
        set_body_text("The quick brown fox jumps over the lazy dog");
        assign_hash("#:~:text=quick");
        assert_eq!(target_text_strings(), vec!["quick".to_string()]);
        assert!(last_warning().is_none());
        assert!(w3cos_core::class::instance_of(
            &crate::jsdom::document_value().get_property("fragmentDirective"),
            &fragment_directive_class()
        ));
    }

    #[test]
    fn matches_prefix_suffix_and_range_forms() {
        setup();
        set_body_text("The quick brown fox jumps over the lazy dog");
        assign_hash("#:~:text=The-,quick");
        assert_eq!(target_text_strings(), vec!["quick".to_string()]);

        assign_hash("#:~:text=quick,-brown");
        assert_eq!(target_text_strings(), vec!["quick".to_string()]);

        assign_hash("#:~:text=quick,fox");
        assert_eq!(target_text_strings(), vec!["quick brown fox".to_string()]);

        assign_hash("#:~:text=The-,quick,fox,-jumps");
        assert_eq!(target_text_strings(), vec!["quick brown fox".to_string()]);
        assert!(last_warning().is_none());
    }

    #[test]
    fn matching_is_case_insensitive_and_respects_word_boundaries() {
        setup();
        set_body_text("Category catalog CAT");
        assign_hash("#:~:text=cat");
        assert_eq!(target_text_strings(), vec!["CAT".to_string()]);
        assign_hash("#:~:text=Category");
        assert_eq!(target_text_strings(), vec!["Category".to_string()]);
    }

    #[test]
    fn no_match_and_malformed_directives_warn_without_inventing_a_hit() {
        setup();
        set_body_text("Hello world");
        assign_hash("#:~:text=missing");
        assert!(target_text_strings().is_empty());
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("did not match"))
        );

        LAST_WARNING.with(|slot| slot.borrow_mut().take());
        assign_hash("#:~:text=");
        assert!(target_text_strings().is_empty());
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("malformed"))
        );

        LAST_WARNING.with(|slot| slot.borrow_mut().take());
        assign_hash("#:~:text=a,b,c,d");
        assert!(target_text_strings().is_empty());
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("malformed"))
        );

        LAST_WARNING.with(|slot| slot.borrow_mut().take());
        assign_hash("#:~:text=hello");
        assert_eq!(target_text_strings(), vec!["Hello".to_string()]);
        assign_hash("#:~:text=nope");
        assert!(target_text_strings().is_empty());
    }

    #[test]
    fn skips_script_text_and_prefix_mismatch() {
        setup();
        let document = crate::jsdom::document_value();
        let script = document.call_method("createElement", vec![Value::string("script")]);
        script.set_property("textContent", Value::string("secret token"));
        document
            .get_property("body")
            .call_method("appendChild", vec![script]);
        set_body_text("visible token");
        assign_hash("#:~:text=secret");
        assert!(target_text_strings().is_empty());
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("did not match"))
        );

        LAST_WARNING.with(|slot| slot.borrow_mut().take());
        assign_hash("#:~:text=missing-,token");
        assert!(target_text_strings().is_empty());
        assign_hash("#:~:text=visible-,token");
        assert_eq!(target_text_strings(), vec!["token".to_string()]);
    }

    #[test]
    fn scrolls_the_matched_element_into_view() {
        setup();
        let paragraph = set_body_text("Scroll target phrase");
        let paragraph_id = crate::jsdom::node_id_of(&paragraph).unwrap();
        crate::dom::with_document_mut(|document| {
            document.set_layout_rect(
                NodeId::from_u32(paragraph_id),
                w3cos_dom::DOMRect::new(0.0, 2500.0, 120.0, 20.0),
            );
        });
        assign_hash("#:~:text=target");
        assert_eq!(target_text_strings(), vec!["target".to_string()]);
        assert_eq!(
            crate::jsdom::window_value()
                .get_property("scrollY")
                .to_number(),
            2500.0
        );
    }

    #[test]
    fn apply_hash_is_a_noop_without_text_directives() {
        setup();
        set_body_text("Hello");
        assert!(!apply_hash("#section"));
        assert!(target_text_strings().is_empty());
        assert!(last_warning().is_none());
    }
}
