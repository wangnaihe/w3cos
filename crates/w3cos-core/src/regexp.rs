use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use fancy_regex::Regex;

use crate::Value;

const SOURCE: &str = "__w3cos_regexp_source";
const FLAGS: &str = "__w3cos_regexp_flags";

fn syntax_error(message: &str) -> Value {
    crate::error_instance("SyntaxError", vec![Value::string(message)])
}

fn type_error(message: &str) -> Value {
    crate::error_instance("TypeError", vec![Value::string(message)])
}

fn validate(source: &str, flags: &str) {
    let mut seen = Vec::new();
    for flag in flags.chars() {
        if !matches!(flag, 'd' | 'g' | 'i' | 'm' | 's' | 'u' | 'v' | 'y') || seen.contains(&flag) {
            crate::throw_value(syntax_error(&format!(
                "Invalid regular expression flags: {flags}"
            )));
        }
        seen.push(flag);
    }
    if flags.contains('u') && flags.contains('v') {
        crate::throw_value(syntax_error(
            "The 'u' and 'v' regular expression flags cannot be used together",
        ));
    }
    // Only parse here: compiling the delegate automata is deferred to the
    // first exec/test/replace (as V8 does), so module-level regex literals
    // that startup never runs cost no compile time.
    if !pattern_parses(source, flags) {
        crate::throw_value(syntax_error(&format!(
            "Invalid or unsupported regular expression: /{source}/{flags}"
        )));
    }
}

fn canonical_flags(flags: &str) -> String {
    "dgimsuvy"
        .chars()
        .filter(|flag| flags.contains(*flag))
        .collect()
}

fn display_source(source: &str) -> String {
    if source.is_empty() {
        "(?:)".into()
    } else {
        source
            .replace('/', r"\/")
            .replace('\n', r"\n")
            .replace('\r', r"\r")
    }
}

/// Create the runtime representation of a JavaScript regular-expression
/// literal. The source and flags stay on an object so string methods can
/// recognize it without expanding the core `Value` enum.
pub fn create(source: &str, flags: &str) -> Value {
    let class = regexp_class();
    create_with_prototype(source, flags, &class.get_property("prototype"))
}

fn create_with_prototype(source: &str, flags: &str, prototype: &Value) -> Value {
    validate(source, flags);
    let flags = canonical_flags(flags);
    let flags_val = Value::from(flags.as_str());
    let entries = [
        (SOURCE, Value::from(source)),
        (FLAGS, flags_val.clone()),
        ("source", Value::from(display_source(source))),
        ("flags", flags_val),
        ("global", Value::Bool(flags.contains('g'))),
        ("ignoreCase", Value::Bool(flags.contains('i'))),
        ("multiline", Value::Bool(flags.contains('m'))),
        ("dotAll", Value::Bool(flags.contains('s'))),
        ("unicode", Value::Bool(flags.contains('u'))),
        ("unicodeSets", Value::Bool(flags.contains('v'))),
        ("sticky", Value::Bool(flags.contains('y'))),
        ("hasIndices", Value::Bool(flags.contains('d'))),
        ("lastIndex", Value::Number(0.0)),
    ];
    let props = crate::property_map::PropertyMap::from_ordered_str_entries(entries.len(), entries);
    let value = Value::object_from_property_map(props);
    crate::class::set_prototype_of(&value, prototype);
    value
}

/// The global JavaScript `RegExp` constructor. A stable class/prototype pair
/// makes regex literals pass `value instanceof RegExp` checks.
pub fn regexp_class() -> Value {
    thread_local! {
        static REGEXP_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    }

    REGEXP_CLASS.with(|cell| {
        if let Some(value) = cell.borrow().as_ref() {
            return value.clone();
        }

        let prototype = Value::object(HashMap::new());
        let constructor_prototype = prototype.clone();
        let class = Value::callable(HashMap::new(), move |_this, args| {
            let pattern = args.first().cloned().unwrap_or_default();
            let inherited = parts(&pattern);
            let source = inherited
                .as_ref()
                .map(|(source, _)| source.clone())
                .unwrap_or_else(|| pattern.to_js_string());
            let flags = if args.get(1).is_none_or(Value::is_undefined) {
                inherited.map(|(_, flags)| flags).unwrap_or_default()
            } else {
                args[1].to_js_string()
            };
            create_with_prototype(&source, &flags, &constructor_prototype)
        });
        prototype.set_property("constructor", class.clone());
        // `RegExp.prototype.exec` / `test` / `toString` inherited by all
        // RegExp instances (avoids 3 closure allocations per regex instance).
        let exec = crate::builtins::native_function("exec", 1, |this, args| {
            let Some((source, flags)) = parts(&this) else {
                crate::throw_value(crate::value::type_error(
                    "RegExp.prototype.exec called on incompatible receiver",
                ));
            };
            let input = args.first().cloned().unwrap_or_default().to_js_string();
            exec_pattern_with_receiver(&this, &input, &source, &flags)
        });
        let test = crate::builtins::native_function("test", 1, |this, args| {
            let Some((source, flags)) = parts(&this) else {
                crate::throw_value(crate::value::type_error(
                    "RegExp.prototype.test called on incompatible receiver",
                ));
            };
            let input = args.first().cloned().unwrap_or_default().to_js_string();
            Value::Bool(!exec_pattern_with_receiver(&this, &input, &source, &flags).is_null())
        });
        let to_string = crate::builtins::native_function("toString", 0, |this, _| {
            if !this.is_object() && !this.is_function() {
                crate::throw_value(crate::value::type_error(
                    "RegExp.prototype.toString requires that 'this' be an Object",
                ));
            }
            let source = this.get_property("source").to_js_string();
            let flags = this.get_property("flags").to_js_string();
            Value::from(format!("/{source}/{flags}"))
        });
        crate::builtins::define_builtin(&prototype, "exec", exec);
        crate::builtins::define_builtin(&prototype, "test", test);
        crate::builtins::define_builtin(&prototype, "toString", to_string);
        class.set_property("prototype", prototype);
        *cell.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn parts(value: &Value) -> Option<(String, String)> {
    let source = value.get_property(SOURCE);
    if source.is_undefined() {
        return None;
    }
    Some((
        source.to_js_string(),
        value.get_property(FLAGS).to_js_string(),
    ))
}

/// `String.prototype.match` for a runtime RegExp object.
pub fn string_match(input: &str, pattern: &Value) -> Option<Value> {
    let (source, flags) = parts(pattern)?;
    if flags.contains('g') {
        let regex = build_regex(&source, &flags)?;
        let matches: Vec<Value> = regex
            .find_iter(input)
            .filter_map(Result::ok)
            .map(|matched| Value::from(matched.as_str()))
            .collect();
        return Some(if matches.is_empty() {
            Value::Null
        } else {
            Value::array(matches)
        });
    }
    Some(exec_pattern(input, &source, &flags))
}

/// `String.prototype.search` for a runtime RegExp object.
pub fn string_search(input: &str, pattern: &Value) -> Option<Value> {
    let (source, flags) = parts(pattern)?;
    let regex = build_regex(&source, &flags)?;
    Some(Value::Number(
        regex
            .find(input)
            .ok()
            .flatten()
            .map(|matched| input[..matched.start()].encode_utf16().count() as f64)
            .unwrap_or(-1.0),
    ))
}

/// `String.prototype.split` for a runtime RegExp object.
pub fn string_split(input: &str, pattern: &Value, limit: usize) -> Option<Value> {
    let (source, flags) = parts(pattern)?;
    if limit == 0 {
        return Some(Value::array(Vec::new()));
    }
    if source.is_empty() {
        return Some(Value::array(
            input
                .chars()
                .take(limit)
                .map(|character| Value::from(character.to_string()))
                .collect(),
        ));
    }
    let regex = build_regex(&source, &flags)?;
    let mut output = Vec::new();
    let mut previous_end = 0;
    for captures in regex.captures_iter(input).filter_map(Result::ok) {
        let full = captures
            .get(0)
            .expect("captures always include the full match");
        output.push(Value::from(&input[previous_end..full.start()]));
        if output.len() == limit {
            return Some(Value::array(output));
        }
        for index in 1..captures.len() {
            output.push(
                captures
                    .get(index)
                    .map(|capture| Value::from(capture.as_str()))
                    .unwrap_or(Value::Undefined),
            );
            if output.len() == limit {
                return Some(Value::array(output));
            }
        }
        previous_end = full.end();
    }
    if output.len() < limit {
        output.push(Value::from(&input[previous_end..]));
    }
    Some(Value::array(output))
}

/// `String.prototype.matchAll` iterator for a runtime global RegExp.
pub fn string_match_all(input: &str, pattern: &Value) -> Option<Value> {
    let (source, flags) = parts(pattern)?;
    if !flags.contains('g') {
        crate::throw_value(type_error(
            "String.prototype.matchAll requires a global regular expression",
        ));
    }
    let regex = build_regex(&source, &flags)?;
    let mut matches = Vec::new();
    let mut start_utf16 = pattern.get_property("lastIndex").to_number().max(0.0) as usize;
    loop {
        let Some(start_byte) = utf16_offset_to_byte(input, start_utf16) else {
            break;
        };
        let Some(captures) = regex
            .captures_from_pos(input, start_byte)
            .ok()
            .flatten()
            .filter(|captures| {
                !flags.contains('y')
                    || captures
                        .get(0)
                        .is_some_and(|matched| matched.start() == start_byte)
            })
        else {
            break;
        };
        let full = captures
            .get(0)
            .expect("captures always include the full match");
        matches.push(captures_value(
            &regex,
            input,
            &captures,
            flags.contains('d'),
        ));
        let end_utf16 = input[..full.end()].encode_utf16().count();
        start_utf16 = if full.start() == full.end() {
            end_utf16
                + input[full.end()..]
                    .chars()
                    .next()
                    .map(char::len_utf16)
                    .unwrap_or(1)
        } else {
            end_utf16
        };
    }
    Some(match_iterator(matches))
}

fn match_iterator(matches: Vec<Value>) -> Value {
    let matches = Rc::new(matches);
    let index = Rc::new(RefCell::new(0usize));
    let next_matches = Rc::clone(&matches);
    let next_index = Rc::clone(&index);
    let snapshot_matches = Rc::clone(&matches);
    Value::object(HashMap::from([
        (
            "next".into(),
            Value::function(move |_, _| {
                let mut index = next_index.borrow_mut();
                let (value, done) = if let Some(value) = next_matches.get(*index).cloned() {
                    *index += 1;
                    (value, false)
                } else {
                    (Value::Undefined, true)
                };
                Value::object(HashMap::from([
                    ("value".into(), value),
                    ("done".into(), Value::Bool(done)),
                ]))
            }),
        ),
        (
            "__w3cosMapValuesSnapshot".into(),
            Value::function(move |_, _| Value::array(snapshot_matches.as_ref().clone())),
        ),
    ]))
}

pub fn string_replace(input: &str, pattern: &Value, replacement: &Value) -> Option<Value> {
    let (source, flags) = parts(pattern)?;
    let regex = build_regex(&source, &flags)?;
    let mut output = String::with_capacity(input.len());
    let mut previous_end = 0;
    let mut matched = false;
    for captures in regex.captures_iter(input).filter_map(Result::ok) {
        let full = captures
            .get(0)
            .expect("captures always include the full match");
        output.push_str(&input[previous_end..full.start()]);
        if replacement.is_function() {
            let mut arguments = (0..captures.len())
                .map(|index| {
                    captures
                        .get(index)
                        .map(|capture| Value::from(capture.as_str()))
                        .unwrap_or(Value::Undefined)
                })
                .collect::<Vec<_>>();
            arguments.push(Value::Number(
                input[..full.start()].encode_utf16().count() as f64
            ));
            arguments.push(Value::from(input));
            let groups = capture_groups(&regex, &captures);
            if !groups.is_undefined() {
                arguments.push(groups);
            }
            output.push_str(&replacement.call(Value::Undefined, arguments).to_js_string());
        } else {
            output.push_str(&expand_replacement(
                &replacement.to_js_string(),
                input,
                &captures,
            ));
        }
        previous_end = full.end();
        matched = true;
        if !flags.contains('g') {
            break;
        }
    }
    if !matched {
        return Some(Value::from(input));
    }
    output.push_str(&input[previous_end..]);
    Some(Value::from(output))
}

fn capture_groups(regex: &Regex, captures: &fancy_regex::Captures<'_>) -> Value {
    let groups = regex
        .capture_names()
        .flatten()
        .map(|name| {
            (
                name.to_string(),
                captures
                    .name(name)
                    .map(|matched| Value::from(matched.as_str()))
                    .unwrap_or(Value::Undefined),
            )
        })
        .collect::<HashMap<_, _>>();
    if groups.is_empty() {
        Value::Undefined
    } else {
        Value::object(groups)
    }
}

fn capture_indices(regex: &Regex, input: &str, captures: &fancy_regex::Captures<'_>) -> Value {
    let range_value = |matched: fancy_regex::Match<'_>| {
        Value::array(vec![
            Value::Number(input[..matched.start()].encode_utf16().count() as f64),
            Value::Number(input[..matched.end()].encode_utf16().count() as f64),
        ])
    };
    let mut properties = (0..captures.len())
        .map(|index| {
            (
                index.to_string(),
                captures
                    .get(index)
                    .map(&range_value)
                    .unwrap_or(Value::Undefined),
            )
        })
        .collect::<HashMap<_, _>>();
    properties.insert("length".into(), Value::Number(captures.len() as f64));
    let groups = regex
        .capture_names()
        .flatten()
        .map(|name| {
            (
                name.to_string(),
                captures
                    .name(name)
                    .map(&range_value)
                    .unwrap_or(Value::Undefined),
            )
        })
        .collect::<HashMap<_, _>>();
    properties.insert(
        "groups".into(),
        if groups.is_empty() {
            Value::Undefined
        } else {
            Value::object(groups)
        },
    );
    Value::object(properties)
}

fn expand_replacement(
    replacement: &str,
    input: &str,
    captures: &fancy_regex::Captures<'_>,
) -> String {
    let full = captures
        .get(0)
        .expect("captures always include the full match");
    let bytes = replacement.as_bytes();
    let mut output = String::with_capacity(replacement.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'$' || index + 1 >= bytes.len() {
            let ch = replacement[index..]
                .chars()
                .next()
                .expect("index is at a character boundary");
            output.push(ch);
            index += ch.len_utf8();
            continue;
        }
        match bytes[index + 1] {
            b'$' => {
                output.push('$');
                index += 2;
            }
            b'&' => {
                output.push_str(full.as_str());
                index += 2;
            }
            b'`' => {
                output.push_str(&input[..full.start()]);
                index += 2;
            }
            b'\'' => {
                output.push_str(&input[full.end()..]);
                index += 2;
            }
            b'<' => {
                let Some(relative_end) = replacement[index + 2..].find('>') else {
                    output.push('$');
                    index += 1;
                    continue;
                };
                let end = index + 2 + relative_end;
                let name = &replacement[index + 2..end];
                if let Some(capture) = captures.name(name) {
                    output.push_str(capture.as_str());
                }
                index = end + 1;
            }
            digit @ b'1'..=b'9' => {
                let first = usize::from(digit - b'0');
                let second = bytes
                    .get(index + 2)
                    .filter(|next| next.is_ascii_digit())
                    .map(|next| usize::from(*next - b'0'));
                let (capture_index, consumed) = second
                    .map(|second| (first * 10 + second, 3))
                    .filter(|(candidate, _)| *candidate < captures.len())
                    .unwrap_or((first, 2));
                if capture_index < captures.len() {
                    if let Some(capture) = captures.get(capture_index) {
                        output.push_str(capture.as_str());
                    }
                    index += consumed;
                } else {
                    output.push('$');
                    index += 1;
                }
            }
            _ => {
                output.push('$');
                index += 1;
            }
        }
    }
    output
}

fn translate_unicode_sets(source: &str, enabled: bool) -> String {
    if !enabled || !source.contains(r"\q{") {
        return source.to_string();
    }
    let mut output = String::with_capacity(source.len());
    let mut remaining = source;
    while let Some(start) = remaining.find(r"[\q{") {
        output.push_str(&remaining[..start]);
        let contents = &remaining[start + 4..];
        let Some(end) = contents.find("}]") else {
            output.push_str(&remaining[start..]);
            remaining = "";
            break;
        };
        let alternatives = contents[..end]
            .split('|')
            .map(regex::escape)
            .collect::<Vec<_>>();
        output.push_str("(?:");
        output.push_str(&alternatives.join("|"));
        output.push(')');
        remaining = &contents[end + 2..];
    }
    output.push_str(remaining);
    output
}

fn translate_javascript_escapes(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let mut index = 0;
    let mut in_character_class = false;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            let character = source[index..]
                .chars()
                .next()
                .expect("index always starts on a character boundary");
            match character {
                '[' if in_character_class => output.push_str(r"\["),
                // `[^]` matches any code unit and `[]` matches nothing in
                // JS; Rust would read the `]` as a class member.
                '[' if source[index..].starts_with("[^]") => {
                    output.push_str(r"[\s\S]");
                    index += 3;
                    continue;
                }
                '[' if source[index..].starts_with("[]") => {
                    output.push_str(r"[^\s\S]");
                    index += 2;
                    continue;
                }
                '[' => {
                    in_character_class = true;
                    output.push('[');
                }
                ']' if in_character_class => {
                    in_character_class = false;
                    output.push(']');
                }
                _ => output.push(character),
            }
            index += character.len_utf8();
            continue;
        }
        if bytes.get(index + 1) == Some(&b'/') {
            output.push('/');
            index += 2;
            continue;
        }
        if bytes.get(index + 1) == Some(&b'\\') {
            output.push_str(r"\\");
            index += 2;
            continue;
        }
        if bytes.get(index + 1) == Some(&b'0')
            && bytes
                .get(index + 2)
                .is_none_or(|next| !next.is_ascii_digit())
        {
            output.push_str(r"\x00");
            index += 2;
            continue;
        }
        if bytes.get(index + 1) == Some(&b'u')
            && bytes.get(index + 2) != Some(&b'{')
            && bytes
                .get(index + 2..index + 6)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
        {
            let code_unit = u16::from_str_radix(&source[index + 2..index + 6], 16)
                .expect("four checked hexadecimal digits fit in a u16");
            output.push_str(r"\u{");
            if (0xd800..=0xdfff).contains(&code_unit) {
                output.push_str("FFFD");
            } else {
                output.push_str(&source[index + 2..index + 6]);
            }
            output.push('}');
            index += 6;
            continue;
        }
        // Remaining escapes. Letters/digits keep their regex meaning
        // (`\d`, `\b`, `\p{..}`, backreferences); any other escaped
        // character is a literal (JS identity escape). Consume both
        // characters so an escaped `[`/`]` never toggles class state, and
        // drop the backslash where Rust's syntax rejects the escape (`\<`,
        // `\>`, non-ASCII).
        let Some(escaped) = source[index + 1..].chars().next() else {
            output.push_str(r"\\");
            index += 1;
            continue;
        };
        if escaped.is_ascii() && !matches!(escaped, '<' | '>') {
            output.push('\\');
            output.push(escaped);
        } else {
            output.push_str(&regex::escape(&escaped.to_string()));
        }
        index += 1 + escaped.len_utf8();
    }
    output
}

/// Compiled programs keyed by `(source, flags)`, shared by every JS thread.
///
/// A compiled `Regex` is immutable and `Send + Sync`, and its per-search
/// scratch space comes from the regex crate's own thread-aware pool, so one
/// program can serve all threads. A per-thread cache compiled (and kept
/// resident) the same vs/base patterns once on each of Code-OSS's JS
/// threads. `lastIndex` and other per-object state live on the JS RegExp
/// object, not here.
static REGEX_CACHE: LazyLock<Mutex<RegexCache>> = LazyLock::new(Default::default);

type RegexKey = (String, String);

/// Compiled-regex cache entries kept process-wide. A compiled Unicode program
/// (delegate NFAs, prefilters, per-thread search caches) is often hundreds
/// of KiB, so the cache is bounded by recency instead of holding every
/// pattern a long session ever ran: when full, the least recently used
/// quarter is dropped (a dropped pattern simply recompiles on its next use).
const REGEX_CACHE_LIMIT: usize = 64;

struct RegexCacheEntry {
    program: Option<Arc<Regex>>,
    last_used: u64,
}

/// `(source, flags)` -> compiled program (`None`: the pattern is invalid),
/// with a use clock for least-recently-used eviction.
#[derive(Default)]
struct RegexCache {
    entries: HashMap<RegexKey, RegexCacheEntry>,
    clock: u64,
}

impl RegexCache {
    fn get(&mut self, key: &RegexKey) -> Option<Option<Arc<Regex>>> {
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(key).map(|entry| {
            entry.last_used = clock;
            entry.program.clone()
        })
    }

    #[cfg(test)]
    fn contains_key(&self, key: &RegexKey) -> bool {
        self.entries.contains_key(key)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    /// Inserts `program` unless another thread already did; returns the
    /// cached program either way.
    fn insert(&mut self, key: RegexKey, program: Option<Arc<Regex>>) -> Option<Arc<Regex>> {
        self.insert_bounded(key, program, REGEX_CACHE_LIMIT)
    }

    fn insert_bounded(
        &mut self,
        key: RegexKey,
        program: Option<Arc<Regex>>,
        limit: usize,
    ) -> Option<Arc<Regex>> {
        if !self.entries.contains_key(&key) && self.entries.len() >= limit {
            self.evict_least_recent(limit / 4);
        }
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.entry(key).or_insert(RegexCacheEntry {
            program,
            last_used: clock,
        });
        entry.last_used = clock;
        entry.program.clone()
    }

    /// Drops the `count` (at least one) least recently used entries.
    fn evict_least_recent(&mut self, count: usize) {
        let count = count.clamp(1, self.entries.len().max(1));
        let mut ages: Vec<u64> = self.entries.values().map(|entry| entry.last_used).collect();
        if ages.is_empty() {
            return;
        }
        let (_, cutoff, _) = ages.select_nth_unstable(count - 1);
        let cutoff = *cutoff;
        // Use stamps are unique, so this drops exactly `count` entries.
        self.entries.retain(|_, entry| entry.last_used > cutoff);
    }
}

/// Size of the process-wide compiled-regex cache (`W3COS_MEM_STATS`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RegexCacheStats {
    /// Cached `(source, flags)` verdicts.
    pub entries: usize,
    /// Entries holding a compiled program.
    pub compiled: usize,
    /// Construction-time verdicts kept without a program.
    pub verdicts: usize,
}

/// Diagnostics snapshot of the regex caches. Locks are tried, never waited on.
pub fn regex_cache_stats() -> RegexCacheStats {
    let mut stats = RegexCacheStats::default();
    if let Ok(cache) = REGEX_CACHE.try_lock() {
        stats.entries = cache.len();
        stats.compiled = cache
            .entries
            .values()
            .filter(|entry| entry.program.is_some())
            .count();
    }
    if let Ok(verdicts) = SYNTAX_VERDICTS.try_lock() {
        stats.verdicts = verdicts.len();
    }
    stats
}

const _: () = {
    const fn shareable<T: Send + Sync>() {}
    shareable::<Regex>();
};

fn regex_cache() -> MutexGuard<'static, RegexCache> {
    // A JS exception unwinding through a caller never leaves the map
    // half-updated (every critical section is a single get or insert), so a
    // poisoned lock is still consistent.
    REGEX_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Compile `source`/`flags`, reusing the program from an earlier call.
///
/// Every `exec`/`test`/`replace` goes through here, and compiling a Unicode
/// case-insensitive pattern costs milliseconds (far more in debug builds), so
/// recompiling per call turned regex-heavy startup code into a multi-minute
/// stall. `Regex` is immutable, so sharing it is safe; failures are cached too.
/// The compile runs outside the lock; when two threads race on a new pattern
/// the first insert wins and both get that program.
fn build_regex(source: &str, flags: &str) -> Option<Arc<Regex>> {
    let key = (source.to_string(), flags.to_string());
    if let Some(hit) = regex_cache().get(&key) {
        return hit;
    }
    let built = build_regex_uncached(source, flags).map(Arc::new);
    regex_cache().insert(key, built)
}

/// Construction-time verdicts for patterns only a full compile can judge.
///
/// Those patterns (lookaround, backreferences, ...) used to be compiled into
/// the program cache at `new RegExp` / literal evaluation, so every such
/// module-level literal kept a compiled program resident even if it never
/// ran. Only the boolean verdict is kept now; the program is built on first
/// use like every other pattern.
static SYNTAX_VERDICTS: LazyLock<Mutex<HashMap<RegexKey, bool>>> = LazyLock::new(Default::default);

/// Verdicts kept before the table is reset (each is two short strings).
const SYNTAX_VERDICT_LIMIT: usize = 8192;

fn compile_verdict(source: &str, flags: &str) -> bool {
    let key = (source.to_string(), flags.to_string());
    if let Some(program) = regex_cache().get(&key) {
        return program.is_some();
    }
    let lock = || {
        SYNTAX_VERDICTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    if let Some(&verdict) = lock().get(&key) {
        return verdict;
    }
    let verdict = build_regex_uncached(source, flags).is_some();
    let mut verdicts = lock();
    if verdicts.len() >= SYNTAX_VERDICT_LIMIT {
        verdicts.clear();
    }
    verdicts.insert(key, verdict);
    verdict
}

/// Translate a JavaScript `source`/`flags` pair into fancy-regex syntax.
fn js_pattern(source: &str, flags: &str) -> String {
    let source = translate_javascript_escapes(source);
    let source = translate_unicode_sets(&source, flags.contains('v'));
    let modifiers = ['i', 'm', 's']
        .into_iter()
        .filter(|flag| flags.contains(*flag))
        .collect::<String>();
    if modifiers.is_empty() {
        source
    } else {
        format!("(?{modifiers}:{source})")
    }
}

/// Cheap syntax check used at construction time; no automaton is built.
///
/// When fancy-regex's parse tree and the regex-syntax AST both accept the
/// pattern it is valid. Anything the AST parser rejects (lookaround,
/// backreferences, duplicate group names, ...) falls back to a real compile,
/// so construction-time SyntaxErrors match the eager behaviour exactly.
fn pattern_parses(source: &str, flags: &str) -> bool {
    let pattern = js_pattern(source, flags);
    // Fast accept only: a pattern both parsers take is valid. Every other
    // verdict (e.g. fancy-regex's parse_tree rejects the literal brace in
    // `{(\d+)}` that the full builder accepts) comes from a real compile.
    let fast_ok = fancy_regex::Expr::parse_tree(&pattern).is_ok()
        && regex_syntax::ast::parse::Parser::new()
            .parse(&pattern)
            .is_ok();
    fast_ok || compile_verdict(source, flags)
}

fn build_regex_uncached(source: &str, flags: &str) -> Option<Regex> {
    let pattern = js_pattern(source, flags);
    // Real-world patterns (e.g. semver's composed grammar regexes) exceed
    // the regex crate's 10 MiB default NFA budget; V8 has no such limit.
    fancy_regex::RegexBuilder::new(&pattern)
        .delegate_size_limit(REGEX_DELEGATE_SIZE_LIMIT)
        .delegate_dfa_size_limit(REGEX_DELEGATE_DFA_SIZE_LIMIT)
        .build()
        .ok()
}

/// Compiled-program budget handed to the delegate regex engine.
const REGEX_DELEGATE_SIZE_LIMIT: usize = 256 << 20;
/// Per-regex lazy DFA cache budget (default in regex-automata is 2 MiB per
/// compiled program). Keeping it at 64 KiB avoids multi-MiB DFA tables across
/// cached startup regexes while still accelerating hot patterns.
const REGEX_DELEGATE_DFA_SIZE_LIMIT: usize = 64 << 10;

fn exec_pattern(input: &str, source: &str, flags: &str) -> Value {
    exec_pattern_with_receiver(&Value::Undefined, input, source, flags)
}

fn exec_pattern_with_receiver(this: &Value, input: &str, source: &str, flags: &str) -> Value {
    let Some(regex) = build_regex(source, flags) else {
        return Value::Null;
    };
    let stateful = flags.contains('g') || flags.contains('y');
    let start_utf16 = if stateful {
        this.get_property("lastIndex").to_number().max(0.0) as usize
    } else {
        0
    };
    let Some(start_byte) = utf16_offset_to_byte(input, start_utf16) else {
        if stateful {
            this.set_property("lastIndex", Value::Number(0.0));
        }
        return Value::Null;
    };
    let captures = regex
        .captures_from_pos(input, start_byte)
        .ok()
        .flatten()
        .filter(|captures| {
            !flags.contains('y')
                || captures
                    .get(0)
                    .is_some_and(|matched| matched.start() == start_byte)
        });
    let Some(captures) = captures else {
        if stateful {
            this.set_property("lastIndex", Value::Number(0.0));
        }
        return Value::Null;
    };
    let full_match = captures
        .get(0)
        .expect("captures always include the full match");
    if stateful {
        let end_utf16 = input[..full_match.end()].encode_utf16().count();
        this.set_property("lastIndex", Value::Number(end_utf16 as f64));
    }
    captures_value(&regex, input, &captures, flags.contains('d'))
}

fn captures_value(
    regex: &Regex,
    input: &str,
    captures: &fancy_regex::Captures<'_>,
    has_indices: bool,
) -> Value {
    let full_match = captures
        .get(0)
        .expect("captures always include the full match");
    let mut properties: HashMap<String, Value> = (0..captures.len())
        .map(|index| {
            (
                index.to_string(),
                captures
                    .get(index)
                    .map(|matched| Value::from(matched.as_str()))
                    .unwrap_or(Value::Undefined),
            )
        })
        .collect();
    properties.insert("length".into(), Value::Number(captures.len() as f64));
    properties.insert(
        "index".into(),
        Value::Number(input[..full_match.start()].encode_utf16().count() as f64),
    );
    properties.insert("input".into(), Value::from(input));
    properties.insert("groups".into(), capture_groups(regex, captures));
    if has_indices {
        properties.insert("indices".into(), capture_indices(regex, input, captures));
    }
    Value::object(properties)
}

fn utf16_offset_to_byte(input: &str, offset: usize) -> Option<usize> {
    let mut units = 0usize;
    for (byte, ch) in input.char_indices() {
        if units == offset {
            return Some(byte);
        }
        units += ch.len_utf16();
        if units > offset {
            return None;
        }
    }
    (units == offset).then_some(input.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_patterns_compile_past_the_default_delegate_budget() {
        // Composed grammars like semver's exceed the 10 MiB default.
        let source = r"^\w{4000}$";
        assert!(
            Regex::new(source).is_err(),
            "pattern no longer exercises the limit"
        );
        assert!(build_regex(source, "").is_some());
    }

    fn compiled(source: &str, flags: &str) -> bool {
        regex_cache().contains_key(&(source.to_string(), flags.to_string()))
    }

    #[test]
    fn construction_parses_without_compiling() {
        let source = r"lazy-compile-probe-(\d+)-[a-z]+";
        let value = create(source, "i");
        assert!(!compiled(source, "i"), "literal compiled before first use");
        let input = Value::from("LAZY-compile-probe-42-ab");
        let matched = value.get_property("exec").call(value.clone(), vec![input]);
        assert!(!matched.is_null());
        assert!(compiled(source, "i"));
    }

    #[test]
    fn construction_still_rejects_bad_syntax() {
        assert!(!pattern_parses("(", ""));
        assert!(!pattern_parses("a{2,1}", ""));
        assert!(pattern_parses(r"(?<=a)b(c)\1?", ""));
        assert!(pattern_parses(r"[\p{L}--[a-z]]", "v"));
        assert!(pattern_parses("(?<x>a)|(?<x>b)", ""));
        // Accepted by the full builder even though parse_tree rejects it.
        assert!(pattern_parses(r"{(\d+)}", "g"));
        assert!(build_regex(r"{(\d+)}", "g").is_some());
    }

    /// Every unique regex literal in the Code-OSS `out/` bundle (one JSON
    /// `[source, flags]` pair per line): the lazy construction-time verdict
    /// must equal eager full compilation for each one.
    #[test]
    fn code_oss_regex_literals_lazy_verdict_matches_eager_compile() {
        let corpus = include_str!("../tests/fixtures/code_oss_regex_literals.txt");
        let mut mismatches = Vec::new();
        let mut total = 0;
        for line in corpus.lines().filter(|line| !line.is_empty()) {
            let (source, flags): (String, String) = serde_json::from_str(line).unwrap();
            total += 1;
            let eager = build_regex_uncached(&source, &flags).is_some();
            if pattern_parses(&source, &flags) != eager {
                mismatches.push(format!("/{source}/{flags} eager={eager}"));
            }
        }
        assert!(total > 4000, "corpus truncated: {total}");
        assert!(
            mismatches.is_empty(),
            "{} mismatches:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    #[test]
    fn construction_fallback_keeps_only_the_verdict() {
        // Lookbehind and a backreference: the regex-syntax AST rejects it, so
        // construction needs a full compile, but must not keep the program.
        let source = r"(?<=verdict-probe-)(\d+)-\1";
        assert!(pattern_parses(source, ""));
        assert!(
            !compiled(source, ""),
            "construction kept a compiled program"
        );
        assert!(pattern_parses(source, ""), "cached verdict");
        let program = build_regex(source, "").expect("valid pattern compiles on use");
        assert!(program.is_match("verdict-probe-7-7").unwrap());
        assert!(compiled(source, ""));
        assert!(!pattern_parses(r"(?<=x)(", ""));
    }

    #[test]
    fn regex_cache_evicts_least_recently_used() {
        let mut cache = RegexCache::default();
        let key = |i: usize| (format!("p{i}"), String::new());
        for i in 0..8 {
            cache.insert_bounded(key(i), None, 8);
        }
        // Touch the oldest entries so the next-oldest are evicted instead.
        assert!(cache.get(&key(0)).is_some());
        assert!(cache.get(&key(1)).is_some());
        cache.insert_bounded(key(8), None, 8);
        assert_eq!(cache.len(), 7, "a quarter of the limit is dropped");
        assert!(cache.contains_key(&key(0)) && cache.contains_key(&key(1)));
        assert!(!cache.contains_key(&key(2)) && !cache.contains_key(&key(3)));
        assert!(cache.contains_key(&key(8)));
        // Re-inserting an existing key never evicts.
        for i in 9..12 {
            cache.insert_bounded(key(i), None, 8);
        }
        assert!(cache.len() <= 8);
        let before = cache.len();
        cache.insert_bounded(key(11), None, 8);
        assert_eq!(cache.len(), before);
    }

    #[test]
    fn regex_cache_stays_bounded() {
        for i in 0..(REGEX_CACHE_LIMIT + 16) {
            build_regex(&format!("bounded-probe-{i}"), "");
        }
        assert!(regex_cache().len() <= REGEX_CACHE_LIMIT);
        assert!(regex_cache_stats().entries <= REGEX_CACHE_LIMIT);
        // Recently used programs survive eviction.
        let last = format!("bounded-probe-{}", REGEX_CACHE_LIMIT + 15);
        assert!(compiled(&last, ""));
    }

    #[test]
    fn repeated_builds_share_one_compiled_program() {
        let first = build_regex(r"(?:\p{L}+)\s*(\d+)", "iu").unwrap();
        let second = build_regex(r"(?:\p{L}+)\s*(\d+)", "iu").unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        let other_flags = build_regex(r"(?:\p{L}+)\s*(\d+)", "u").unwrap();
        assert!(!Arc::ptr_eq(&first, &other_flags));
        // Invalid patterns stay invalid on every call.
        assert!(build_regex("(", "").is_none());
        assert!(build_regex("(", "").is_none());
    }

    #[test]
    fn threads_share_one_compiled_program() {
        let source = r"shared-across-threads-(\d+)";
        let here = build_regex(source, "i").unwrap();
        let there = std::thread::spawn(move || {
            let program = build_regex(source, "i").unwrap();
            let found = program
                .captures("SHARED-across-threads-7")
                .ok()
                .flatten()
                .and_then(|captures| captures.get(1).map(|m| m.as_str().to_string()));
            (Arc::as_ptr(&program) as usize, found)
        })
        .join()
        .unwrap();
        assert_eq!(there.0, Arc::as_ptr(&here) as usize);
        assert_eq!(there.1.as_deref(), Some("7"));
    }

    #[test]
    fn match_returns_full_match_and_capture_groups() {
        let pattern = create(r"^#?([0-9A-Fa-f]{6})([0-9A-Fa-f]{2})?$", "");
        let matched = string_match("000000", &pattern).unwrap();
        assert_eq!(matched.get_property("0").to_js_string(), "000000");
        assert_eq!(matched.get_property("1").to_js_string(), "000000");
        assert!(matched.get_property("2").is_undefined());
        assert!(string_match("bad", &pattern).unwrap().is_null());
        assert_eq!(
            pattern
                .call_method("exec", vec![Value::from("#abcdef")])
                .get_property("1")
                .to_js_string(),
            "abcdef"
        );
        assert!(
            pattern
                .call_method("test", vec![Value::from("ffffff")])
                .to_bool()
        );
        assert_eq!(
            string_replace("a.b.c", &create(r"\.", "g"), &Value::from(" "))
                .unwrap()
                .to_js_string(),
            "a b c"
        );
        assert!(crate::class::instance_of(&pattern, &regexp_class()));
        assert!(!crate::class::instance_of(
            &Value::object(HashMap::new()),
            &regexp_class()
        ));
    }

    #[test]
    fn unicode_name_expression_accepts_the_full_scalar_range() {
        let pattern = create(
            r"^(?:[A-Za-z][^\0\t\n\f\r\u0020/>]*|[:_\u0080-\u{10FFFF}][A-Za-z0-9-.:_\u0080-\u{10FFFF}]*)$",
            "u",
        );
        assert!(
            pattern
                .call_method("test", vec![Value::from("div")])
                .to_bool()
        );
        assert!(
            pattern
                .call_method("test", vec![Value::from("smallEmoji🆖")])
                .to_bool()
        );
    }

    #[test]
    fn javascript_character_class_and_surrogate_escapes_translate_to_rust_regex() {
        let punctuation = create(r"[-\/\\^$*+?.()|[\]{}]", "g");
        assert!(
            punctuation
                .call_method("test", vec![Value::from("$")])
                .to_bool()
        );
        let surrogate = create(
            r"([\ud800-\udbff]+)(?![\udc00-\udfff])|(^|[^\ud800-\udbff])([\udc00-\udfff]+)",
            "g",
        );
        assert!(
            surrogate
                .call_method("test", vec![Value::from("�")])
                .to_bool()
        );
    }

    #[test]
    fn global_exec_advances_last_index_and_resets_after_failure() {
        let pattern = create("a", "g");
        let first = pattern.call_method("exec", vec![Value::from("baab")]);
        assert_eq!(first.get_property("index").to_number(), 1.0);
        assert_eq!(pattern.get_property("lastIndex").to_number(), 2.0);

        let second = pattern.call_method("exec", vec![Value::from("baab")]);
        assert_eq!(second.get_property("index").to_number(), 2.0);
        assert_eq!(pattern.get_property("lastIndex").to_number(), 3.0);

        assert!(
            pattern
                .call_method("exec", vec![Value::from("baab")])
                .is_null()
        );
        assert_eq!(pattern.get_property("lastIndex").to_number(), 0.0);
    }

    #[test]
    fn exec_reports_utf16_indices() {
        let pattern = create("x", "g");
        let matched = pattern.call_method("exec", vec![Value::from("😀x")]);
        assert_eq!(matched.get_property("index").to_number(), 2.0);
        assert_eq!(pattern.get_property("lastIndex").to_number(), 3.0);
    }

    #[test]
    fn constructor_metadata_named_groups_and_search_follow_browser_shape() {
        let original = create(r"(?<word>[a-z]+)", "gi");
        assert_eq!(
            original.get_property("source").to_js_string(),
            r"(?<word>[a-z]+)"
        );
        assert_eq!(original.get_property("flags").to_js_string(), "gi");
        assert!(original.get_property("global").to_bool());
        assert!(original.get_property("ignoreCase").to_bool());
        assert_eq!(
            original.call_method("toString", vec![]).to_js_string(),
            r"/(?<word>[a-z]+)/gi"
        );
        let matched = original.call_method("exec", vec![Value::from("12Ab")]);
        assert_eq!(
            matched
                .get_property("groups")
                .get_property("word")
                .to_js_string(),
            "Ab"
        );
        assert_eq!(
            string_search("😀 Ab", &create("Ab", ""))
                .unwrap()
                .to_number(),
            3.0
        );

        let copied = crate::class::construct(&regexp_class(), vec![original, Value::from("m")]);
        assert_eq!(
            copied.get_property("source").to_js_string(),
            r"(?<word>[a-z]+)"
        );
        assert_eq!(copied.get_property("flags").to_js_string(), "m");
        assert_eq!(create("", "").get_property("source").to_js_string(), "(?:)");
    }

    #[test]
    fn invalid_pattern_and_duplicate_flags_raise_syntax_error() {
        for (source, flags) in [("[", ""), ("x", "gg"), ("x", "q")] {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create(source, flags)));
            let payload = result.expect_err("invalid regular expression must throw");
            let error = payload
                .downcast_ref::<crate::PanicValue>()
                .expect("regexp uses the JavaScript exception channel");
            assert_eq!(error.0.get_property("name").to_js_string(), "SyntaxError");
        }
    }

    #[test]
    fn replacement_supports_callbacks_and_javascript_substitution_tokens() {
        let callback = Value::function(|_, args| {
            Value::from(format!(
                "{}@{}",
                args.get(1).unwrap().to_js_string(),
                args.get(2).unwrap().to_number()
            ))
        });
        assert_eq!(
            string_replace("a1 b22", &create(r"([0-9]+)", "g"), &callback)
                .unwrap()
                .to_js_string(),
            "a1@1 b22@4"
        );
        assert_eq!(
            string_replace(
                "abc123xyz",
                &create(r"(?<digits>[0-9]+)", ""),
                &Value::from("[$$][$&][$`][$'][$<digits>][$1]")
            )
            .unwrap()
            .to_js_string(),
            "abc[$][123][abc][xyz][123][123]xyz"
        );
    }

    #[test]
    fn regexp_split_includes_captures_and_honors_limit() {
        let result = string_split("a,b;c", &create(r"([,;])", ""), 4).unwrap();
        assert_eq!(
            result
                .iter()
                .map(|value| value.to_js_string())
                .collect::<Vec<_>>(),
            ["a", ",", "b", ";"]
        );
        assert_eq!(
            string_split("😀x", &create("", ""), usize::MAX)
                .unwrap()
                .iter()
                .map(|value| value.to_js_string())
                .collect::<Vec<_>>(),
            ["😀", "x"]
        );
    }

    #[test]
    fn match_all_returns_iterable_matches_without_mutating_original_last_index() {
        let pattern = create(r"(?<digit>[0-9])", "g");
        pattern.set_property("lastIndex", Value::Number(1.0));
        let iterator = string_match_all("a1b2", &pattern).unwrap();
        let values = iterator.iter().collect::<Vec<_>>();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0].get_property("index").to_number(), 1.0);
        assert_eq!(
            values[1]
                .get_property("groups")
                .get_property("digit")
                .to_js_string(),
            "2"
        );
        assert_eq!(pattern.get_property("lastIndex").to_number(), 1.0);

        let first = iterator.call_method("next", vec![]);
        assert!(!first.get_property("done").to_bool());
        assert_eq!(
            first.get_property("value").get_property("0").to_js_string(),
            "1"
        );
    }

    #[test]
    fn match_all_rejects_non_global_regexp() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            string_match_all("a", &create("a", ""))
        }));
        let payload = result.expect_err("non-global matchAll must throw");
        let error = payload
            .downcast_ref::<crate::PanicValue>()
            .expect("matchAll uses the JavaScript exception channel");
        assert_eq!(error.0.get_property("name").to_js_string(), "TypeError");
    }

    #[test]
    fn indices_flag_reports_utf16_ranges_and_canonical_flag_order() {
        let pattern = create(r"(?<face>😀)(x)?", "igd");
        assert_eq!(pattern.get_property("flags").to_js_string(), "dgi");
        assert!(pattern.get_property("hasIndices").to_bool());
        let matched = pattern.call_method("exec", vec![Value::from("a😀x")]);
        let indices = matched.get_property("indices");
        assert_eq!(indices.get_property("0").get_property("0").to_number(), 1.0);
        assert_eq!(indices.get_property("0").get_property("1").to_number(), 4.0);
        assert_eq!(
            indices
                .get_property("groups")
                .get_property("face")
                .get_property("1")
                .to_number(),
            3.0
        );
    }

    #[test]
    fn string_match_and_search_compile_string_patterns() {
        // Code-OSS tokenClassificationRegistry: `id.match("^\\w+[-_\\w+]*$")`.
        let id = Value::from("typeParameter");
        let matched = id.call_method("match", vec![Value::from("^\\w+[-_\\w+]*$")]);
        assert!(
            !matched.is_null() && !matched.is_undefined(),
            "string pattern match"
        );
        assert_eq!(matched.get_property("0").to_js_string(), "typeParameter");
        assert!(
            Value::from("a b")
                .call_method("match", vec![Value::from("^\\w+$")])
                .is_null()
        );
        assert_eq!(
            Value::from("abc")
                .call_method("search", vec![Value::from("c|b")])
                .to_number(),
            1.0
        );
    }

    #[test]
    fn identity_escapes_and_empty_classes_follow_javascript() {
        let test = |source: &str, flags: &str, input: &str| {
            create(source, flags)
                .call_method("test", vec![Value::from(input)])
                .to_bool()
        };
        // Escaped brackets inside a class must not open/close it.
        assert!(test(r"[\{\}\[\]\<\>\(\)]", "g", "<"));
        assert!(test(r"[\{\}\[\]\<\>\(\)]", "", "]"));
        assert!(test(r"(^|[^\[])\^", "", "a^"));
        assert!(!test(r"(^|[^\[])\^", "", "[^"));
        // `\<` / `\>` / backtick are identity escapes, not word boundaries.
        assert!(test(r"\<b\>", "", "<b>"));
        assert!(test(r"[^\`\~\!]+", "", "abc"));
        // `[^]` is "any code unit"; `[]` never matches.
        assert!(test(r"^a[^]b$", "", "a\nb"));
        assert!(!test(r"a[]", "", "a"));
        assert!(test(r"(\\)?\$\(x\)", "", "\\$(x)"));
        assert!(test(r"^(?!.*\\).*\S.*$", "", "abc"));
    }

    #[test]
    fn lookaround_and_backreferences_follow_javascript_matching() {
        let lookahead = create(r"\w+(?=:)", "");
        assert_eq!(
            lookahead
                .call_method("exec", vec![Value::from("key:value")])
                .get_property("0")
                .to_js_string(),
            "key"
        );
        let lookbehind = create(r"(?<=\$)\d+", "");
        assert_eq!(
            lookbehind
                .call_method("exec", vec![Value::from("$42")])
                .get_property("0")
                .to_js_string(),
            "42"
        );
        assert!(
            create(r"^(?<word>\w+)\s+\k<word>$", "")
                .call_method("test", vec![Value::from("same same")])
                .to_bool()
        );
        assert!(
            create(r"^(\w+)\s+\1$", "")
                .call_method("test", vec![Value::from("same other")])
                .strict_eq(&Value::Bool(false))
        );
    }

    #[test]
    fn unicode_sets_flag_supports_set_operations_and_string_alternatives() {
        let letters = create(r"[\p{ASCII}&&\p{Letter}]+", "v");
        assert!(letters.get_property("unicodeSets").to_bool());
        assert!(!letters.get_property("unicode").to_bool());
        assert_eq!(
            letters
                .call_method("exec", vec![Value::from("éabc")])
                .get_property("0")
                .to_js_string(),
            "abc"
        );
        assert!(
            create(r"[\q{ab|cd}]", "v")
                .call_method("test", vec![Value::from("cd")])
                .to_bool()
        );
    }

    #[test]
    fn unicode_and_unicode_sets_flags_are_mutually_exclusive() {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create("x", "uv")));
        let payload = result.expect_err("u and v together must throw");
        let error = payload
            .downcast_ref::<crate::PanicValue>()
            .expect("regexp uses the JavaScript exception channel");
        assert_eq!(error.0.get_property("name").to_js_string(), "SyntaxError");
    }

    #[test]
    fn regexp_methods_are_inherited_from_prototype() {
        let re = create("ab+", "gi");
        let obj = re.as_object().expect("regexp object");
        assert!(!obj.borrow().has_own_property("exec"));
        assert!(!obj.borrow().has_own_property("test"));
        assert!(!obj.borrow().has_own_property("toString"));
        assert!(re.call_method("test", vec![Value::from("ABB")]).to_bool());
        assert_eq!(re.call_method("toString", vec![]).to_js_string(), "/ab+/gi");
    }
}
