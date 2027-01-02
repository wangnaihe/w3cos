//! CSSOM rule constructor identities and live stylesheet-backed rule values.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use w3cos_core::{JsObject, ProxyBuilder, Value};

pub const CLASS_NAMES: &[&str] = &[
    "CSSRule",
    "CSSRuleList",
    "CSSStyleRule",
    "CSSConditionRule",
    "CSSGroupingRule",
    "CSSContainerRule",
    "CSSCounterStyleRule",
    "CSSFontFaceRule",
    "CSSFontFeatureValuesRule",
    "CSSFontPaletteValuesRule",
    "CSSFunctionDeclarations",
    "CSSFunctionDescriptors",
    "CSSFunctionRule",
    "CSSImportRule",
    "CSSKeyframeRule",
    "CSSKeyframesRule",
    "CSSLayerBlockRule",
    "CSSLayerStatementRule",
    "CSSMarginRule",
    "CSSMediaRule",
    "CSSNamespaceRule",
    "CSSNestedDeclarations",
    "CSSPageRule",
    "CSSPositionTryDescriptors",
    "CSSPositionTryRule",
    "CSSPropertyRule",
    "CSSScopeRule",
    "CSSStartingStyleRule",
    "CSSSupportsRule",
    "CSSViewTransitionRule",
];

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
}

pub type OnMutate = Rc<dyn Fn()>;

fn parent(name: &str) -> Option<&'static str> {
    match name {
        "CSSGroupingRule" => Some("CSSRule"),
        "CSSConditionRule" => Some("CSSGroupingRule"),
        "CSSContainerRule" | "CSSMediaRule" | "CSSScopeRule" | "CSSSupportsRule" => {
            Some("CSSConditionRule")
        }
        "CSSLayerBlockRule" | "CSSStartingStyleRule" => Some("CSSGroupingRule"),
        "CSSRule"
        | "CSSRuleList"
        | "CSSFunctionDeclarations"
        | "CSSFunctionDescriptors"
        | "CSSPositionTryDescriptors" => None,
        _ => Some("CSSRule"),
    }
}

pub fn class(name: &str) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let Some(name) = CLASS_NAMES
            .iter()
            .copied()
            .find(|candidate| candidate == &name)
        else {
            return Value::Undefined;
        };
        let class = Value::function(move |_, _| {
            w3cos_core::throw_value(Value::object(HashMap::from([
                ("name".into(), Value::string("TypeError")),
                (
                    "message".into(),
                    Value::string(&format!("Illegal constructor: {name}")),
                ),
            ])))
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        class.set_property("prototype", prototype.clone());
        classes.borrow_mut().insert(name.to_string(), class.clone());
        if let Some(parent) = parent(name) {
            w3cos_core::class::set_prototype_of(
                &prototype,
                &self::class(parent).get_property("prototype"),
            );
        }
        let members = match name {
            "CSSRule" => "cssText parentRule parentStyleSheet type",
            "CSSRuleList" => "item length",
            "CSSStyleRule" => "cssRules deleteRule insertRule selectorText style styleMap",
            "CSSConditionRule" => "conditionText",
            "CSSGroupingRule" => "cssRules deleteRule insertRule",
            "CSSContainerRule" => "conditions containerName containerQuery",
            "CSSCounterStyleRule" => {
                "additiveSymbols fallback name negative pad prefix range speakAs suffix symbols system"
            }
            "CSSFontFaceRule" => "style",
            "CSSFontFeatureValuesRule" => {
                "annotation characterVariant fontFamily ornaments styleset stylistic swash"
            }
            "CSSFontPaletteValuesRule" => {
                "basePalette fontFamily name overrideColors"
            }
            "CSSFunctionDeclarations" => "style",
            "CSSFunctionDescriptors" => "result",
            "CSSFunctionRule" => "getParameters name returnType",
            "CSSImportRule" => "href layerName media styleSheet supportsText",
            "CSSKeyframeRule" => "keyText style",
            "CSSKeyframesRule" => {
                "appendRule cssRules deleteRule findRule length name"
            }
            "CSSLayerBlockRule" => "name",
            "CSSLayerStatementRule" => "nameList",
            "CSSMarginRule" => "name style",
            "CSSMediaRule" => "media",
            "CSSNamespaceRule" => "namespaceURI prefix",
            "CSSNestedDeclarations" => "style",
            "CSSPageRule" => "selectorText style",
            "CSSPositionTryDescriptors" => {
                "align-self alignSelf block-size blockSize bottom height inline-size inlineSize \
                 inset inset-block inset-block-end inset-block-start inset-inline \
                 inset-inline-end inset-inline-start insetBlock insetBlockEnd insetBlockStart \
                 insetInline insetInlineEnd insetInlineStart justify-self justifySelf left margin \
                 margin-block margin-block-end margin-block-start margin-bottom margin-inline \
                 margin-inline-end margin-inline-start margin-left margin-right margin-top \
                 marginBlock marginBlockEnd marginBlockStart marginBottom marginInline \
                 marginInlineEnd marginInlineStart marginLeft marginRight marginTop max-block-size \
                 max-height max-inline-size max-width maxBlockSize maxHeight maxInlineSize \
                 maxWidth min-block-size min-height min-inline-size min-width minBlockSize \
                 minHeight minInlineSize minWidth place-self placeSelf position-anchor \
                 position-area positionAnchor positionArea right top width"
            }
            "CSSPositionTryRule" => "name style",
            "CSSPropertyRule" => "inherits initialValue name syntax",
            "CSSScopeRule" => "end start",
            "CSSViewTransitionRule" => "navigation types",
            _ => "",
        };
        for member in members.split_whitespace() {
            prototype.set_property(member, Value::Undefined);
        }
        if name == "CSSRule" {
            for (constant, value) in [
                ("STYLE_RULE", 1.0),
                ("CHARSET_RULE", 2.0),
                ("IMPORT_RULE", 3.0),
                ("MEDIA_RULE", 4.0),
                ("FONT_FACE_RULE", 5.0),
                ("PAGE_RULE", 6.0),
                ("KEYFRAMES_RULE", 7.0),
                ("KEYFRAME_RULE", 8.0),
                ("MARGIN_RULE", 9.0),
                ("NAMESPACE_RULE", 10.0),
                ("COUNTER_STYLE_RULE", 11.0),
                ("SUPPORTS_RULE", 12.0),
                ("FONT_FEATURE_VALUES_RULE", 14.0),
            ] {
                class.set_property(constant, Value::Number(value));
                prototype.set_property(constant, Value::Number(value));
            }
        }
        class
    })
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

fn func(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    Value::function(f)
}

fn throw_dom(name: &str, message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::web::dom_exception_instance(message, name));
}

fn brand(value: &Value, class_name: &str) {
    w3cos_core::class::set_prototype_of(value, &class(class_name).get_property("prototype"));
}

fn weak_value(value: &Value) -> Option<w3cos_core::WeakJsObject> {
    value.as_object().map(|object| object.downgrade())
}

fn upgrade_weak(weak: &Option<w3cos_core::WeakJsObject>) -> Value {
    weak.as_ref()
        .and_then(|weak| weak.upgrade_value())
        .unwrap_or(Value::Null)
}

// ── CSS parsing ────────────────────────────────────────────────────────────

fn skip_ws(css: &str, mut index: usize) -> usize {
    let bytes = css.as_bytes();
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if css[index..].starts_with("/*") {
            match css[index + 2..].find("*/") {
                Some(end) => {
                    index = index + 2 + end + 2;
                    continue;
                }
                None => return css.len(),
            }
        }
        return index;
    }
}

pub(crate) fn strip_css_comments(css: &str) -> std::borrow::Cow<'_, str> {
    if !css.contains("/*") {
        return std::borrow::Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

pub(crate) fn css_block_end(css: &str, open: usize) -> Option<usize> {
    let bytes = css.as_bytes();
    let mut depth = 0usize;
    let mut quote = None;
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(q) => {
                if byte == b'\\' {
                    index += 1;
                } else if byte == q {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            },
        }
        index += 1;
    }
    None
}

pub(crate) fn split_css_top_level(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote = None;
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(q) => {
                if byte == b'\\' {
                    index += 1;
                } else if byte == q {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ if byte == separator && depth <= 0 => {
                    parts.push(&text[start..index]);
                    start = index + 1;
                }
                _ => {}
            },
        }
        index += 1;
    }
    parts.push(&text[start..]);
    parts
}

fn find_block_or_semi(css: &str, start: usize) -> Option<(u8, usize)> {
    let bytes = css.as_bytes();
    let mut depth = 0i32;
    let mut quote = None;
    let mut index = start;
    while index < bytes.len() {
        let byte = bytes[index];
        match quote {
            Some(q) => {
                if byte == b'\\' {
                    index += 1;
                } else if byte == q {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'{' | b';' if depth <= 0 => return Some((byte, index)),
                _ => {}
            },
        }
        index += 1;
    }
    None
}

#[derive(Debug, Clone)]
enum AstRule {
    Style {
        selector: String,
        body: String,
    },
    Media {
        query: String,
        children: Vec<AstRule>,
    },
    Supports {
        condition: String,
        children: Vec<AstRule>,
    },
    Layer {
        name: String,
        children: Vec<AstRule>,
    },
    Keyframes {
        name: String,
        frames: Vec<AstKeyframe>,
    },
    Other {
        css_text: String,
    },
}

#[derive(Debug, Clone)]
struct AstKeyframe {
    key_text: String,
    body: String,
}

fn at_name(prelude: &str) -> (&str, &str) {
    let rest = prelude.strip_prefix('@').unwrap_or(prelude).trim_start();
    let end = rest
        .find(|character: char| character.is_whitespace() || character == '(')
        .unwrap_or(rest.len());
    (&rest[..end], rest[end..].trim())
}

fn parse_rule_list(css: &str) -> Vec<AstRule> {
    let css = strip_css_comments(css);
    let mut rules = Vec::new();
    let mut index = 0;
    while index < css.len() {
        index = skip_ws(&css, index);
        if index >= css.len() {
            break;
        }
        if css.as_bytes()[index] == b'}' {
            break;
        }
        match parse_one_rule_from(&css, index) {
            Ok((rule, next)) => {
                rules.push(rule);
                index = next;
            }
            Err(()) => {
                if let Some((_, open)) =
                    find_block_or_semi(&css, index).filter(|(kind, _)| *kind == b'{')
                {
                    index = css_block_end(&css, open)
                        .map(|end| end + 1)
                        .unwrap_or(css.len());
                } else if let Some(semi) = css[index..].find(';') {
                    index += semi + 1;
                } else {
                    break;
                }
            }
        }
    }
    rules
}

fn parse_one_rule(css: &str) -> Option<AstRule> {
    let css = strip_css_comments(css);
    let index = skip_ws(&css, 0);
    if index >= css.len() {
        return None;
    }
    let (rule, next) = parse_one_rule_from(&css, index).ok()?;
    if skip_ws(&css, next) != css.len() {
        return None;
    }
    Some(rule)
}

fn parse_one_rule_from(css: &str, start: usize) -> Result<(AstRule, usize), ()> {
    let start = skip_ws(css, start);
    if start >= css.len() {
        return Err(());
    }
    let (kind, punct) = find_block_or_semi(css, start).ok_or(())?;
    if kind == b';' {
        let text = css[start..punct].trim();
        if !text.starts_with('@') {
            return Err(());
        }
        return Ok((
            AstRule::Other {
                css_text: format!("{};", text),
            },
            punct + 1,
        ));
    }
    let close = css_block_end(css, punct).ok_or(())?;
    let prelude = css[start..punct].trim();
    let body = &css[punct + 1..close];
    let next = close + 1;
    if prelude.starts_with('@') {
        let (name, rest) = at_name(prelude);
        let name = name.to_ascii_lowercase();
        return Ok((
            match name.as_str() {
                "media" => AstRule::Media {
                    query: rest.to_string(),
                    children: parse_rule_list(body),
                },
                "supports" => {
                    if rest.is_empty() {
                        return Err(());
                    }
                    AstRule::Supports {
                        condition: rest.to_string(),
                        children: parse_rule_list(body),
                    }
                }
                "layer" => AstRule::Layer {
                    name: rest.to_string(),
                    children: parse_rule_list(body),
                },
                "keyframes" | "-webkit-keyframes" => {
                    let name = rest
                        .trim_matches(|character| character == '"' || character == '\'')
                        .to_string();
                    if name.is_empty() {
                        return Err(());
                    }
                    AstRule::Keyframes {
                        name,
                        frames: parse_keyframe_list(body)?,
                    }
                }
                _ => AstRule::Other {
                    css_text: css[start..=close].trim().to_string(),
                },
            },
            next,
        ));
    }
    if prelude.is_empty() {
        return Err(());
    }
    Ok((
        AstRule::Style {
            selector: prelude.to_string(),
            body: body.trim().to_string(),
        },
        next,
    ))
}

fn parse_keyframe_list(css: &str) -> Result<Vec<AstKeyframe>, ()> {
    let mut frames = Vec::new();
    let mut index = 0;
    while index < css.len() {
        index = skip_ws(css, index);
        if index >= css.len() {
            break;
        }
        if css.as_bytes()[index] == b'}' {
            break;
        }
        let (_, open) = find_block_or_semi(css, index)
            .filter(|(kind, _)| *kind == b'{')
            .ok_or(())?;
        let close = css_block_end(css, open).ok_or(())?;
        let key_text = css[index..open].trim().to_string();
        if !is_valid_keyframe_selector(&key_text) {
            return Err(());
        }
        frames.push(AstKeyframe {
            key_text,
            body: css[open + 1..close].trim().to_string(),
        });
        index = close + 1;
    }
    Ok(frames)
}

fn parse_keyframe_rule(css: &str) -> Option<AstKeyframe> {
    let css = strip_css_comments(css);
    let index = skip_ws(&css, 0);
    if index >= css.len() {
        return None;
    }
    let (_, open) = find_block_or_semi(&css, index).filter(|(kind, _)| *kind == b'{')?;
    let close = css_block_end(&css, open)?;
    if skip_ws(&css, close + 1) != css.len() {
        return None;
    }
    let key_text = css[index..open].trim().to_string();
    if !is_valid_keyframe_selector(&key_text) {
        return None;
    }
    Some(AstKeyframe {
        key_text,
        body: css[open + 1..close].trim().to_string(),
    })
}

fn is_valid_keyframe_selector(select: &str) -> bool {
    let select = select.trim();
    if select.is_empty() {
        return false;
    }
    split_css_top_level(select, b',').into_iter().all(|part| {
        let part = part.trim().to_ascii_lowercase();
        part == "from"
            || part == "to"
            || part
                .strip_suffix('%')
                .and_then(|value| value.trim().parse::<f64>().ok())
                .is_some_and(|value| (0.0..=100.0).contains(&value))
    })
}

fn normalize_keyframe_selector(select: &str) -> String {
    split_css_top_level(select, b',')
        .into_iter()
        .map(|part| {
            let part = part.trim().to_ascii_lowercase();
            match part.as_str() {
                "from" | "0%" => "0%",
                "to" | "100%" => "100%",
                other => other,
            }
            .to_string()
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn parse_declarations(body: &str) -> Vec<(String, String)> {
    split_css_top_level(body, b';')
        .into_iter()
        .filter_map(|decl| {
            let (property, value) = decl.split_once(':')?;
            let property = property.trim();
            let value = value.trim();
            (!property.is_empty() && !value.is_empty())
                .then(|| (property.to_string(), value.to_string()))
        })
        .collect()
}

fn serialize_declarations(decls: &[(String, String)]) -> String {
    decls
        .iter()
        .map(|(property, value)| format!("{property}: {value};"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn camel_to_kebab(name: &str) -> String {
    if name == "cssFloat" {
        return "float".into();
    }
    if !name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return name.to_string();
    }
    let mut out = String::with_capacity(name.len() + 4);
    for (index, character) in name.chars().enumerate() {
        if character.is_ascii_uppercase() {
            if index > 0 {
                out.push('-');
            }
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(character);
        }
    }
    out
}

fn serialize_rules(rules: &Rc<RefCell<Vec<Value>>>) -> String {
    rules
        .borrow()
        .iter()
        .map(|rule| rule.get_property("cssText").to_js_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn serialize_rule_list(rules: &Rc<RefCell<Vec<Value>>>) -> String {
    serialize_rules(rules)
}

pub fn empty_rule_list() -> Rc<RefCell<Vec<Value>>> {
    Rc::new(RefCell::new(Vec::new()))
}

pub fn rule_list_value(rules: Rc<RefCell<Vec<Value>>>) -> Value {
    let length_rules = Rc::clone(&rules);
    let item_rules = Rc::clone(&rules);
    let indexed_rules = Rc::clone(&rules);
    let properties = HashMap::from([
        (
            "__w3cos_getter_length".into(),
            func(move |_, _| Value::Number(length_rules.borrow().len() as f64)),
        ),
        (
            "item".into(),
            func(move |_, args| {
                item_rules
                    .borrow()
                    .get(arg(&args, 0).to_u32() as usize)
                    .cloned()
                    .unwrap_or(Value::Null)
            }),
        ),
    ]);
    let handler = ProxyBuilder::new()
        .get(move |target, key, _receiver| {
            let inherited = target.get_property(key);
            if !inherited.is_undefined() {
                return inherited;
            }
            key.parse::<usize>()
                .ok()
                .and_then(|index| indexed_rules.borrow().get(index).cloned())
                .unwrap_or(Value::Undefined)
        })
        .build();
    let value = Value::Object(Rc::new(RefCell::new(JsObject::with_proxy(
        properties, handler,
    ))));
    brand(&value, "CSSRuleList");
    value
}

fn style_declaration_value(body: &str, on_mutate: OnMutate) -> Value {
    let decls = Rc::new(RefCell::new(parse_declarations(body)));
    let css_decls = Rc::clone(&decls);
    let set_decls = Rc::clone(&decls);
    let get_decls = Rc::clone(&decls);
    let remove_decls = Rc::clone(&decls);
    let item_decls = Rc::clone(&decls);
    let length_decls = Rc::clone(&decls);
    let css_mutate = Rc::clone(&on_mutate);
    let set_mutate = Rc::clone(&on_mutate);
    let remove_mutate = Rc::clone(&on_mutate);
    let proxy_decls = Rc::clone(&decls);
    let proxy_mutate = Rc::clone(&on_mutate);
    let properties = HashMap::from([
        (
            "__w3cos_getter_cssText".into(),
            func(move |_, _| Value::string(&serialize_declarations(&css_decls.borrow()))),
        ),
        (
            "__w3cos_setter_cssText".into(),
            func({
                let decls = Rc::clone(&decls);
                let on_mutate = Rc::clone(&on_mutate);
                move |_, args| {
                    *decls.borrow_mut() = parse_declarations(&arg(&args, 0).to_js_string());
                    on_mutate();
                    Value::Undefined
                }
            }),
        ),
        (
            "__w3cos_getter_length".into(),
            func(move |_, _| Value::Number(length_decls.borrow().len() as f64)),
        ),
        (
            "getPropertyValue".into(),
            func(move |_, args| {
                let name = camel_to_kebab(&arg(&args, 0).to_js_string());
                get_decls
                    .borrow()
                    .iter()
                    .find(|(property, _)| property.eq_ignore_ascii_case(&name))
                    .map(|(_, value)| Value::string(value))
                    .unwrap_or_else(|| Value::string(""))
            }),
        ),
        (
            "setProperty".into(),
            func(move |_, args| {
                let name = camel_to_kebab(&arg(&args, 0).to_js_string());
                let value = arg(&args, 1).to_js_string();
                if name.is_empty() {
                    return Value::Undefined;
                }
                let mut decls = set_decls.borrow_mut();
                if let Some(existing) = decls
                    .iter_mut()
                    .find(|(property, _)| property.eq_ignore_ascii_case(&name))
                {
                    existing.1 = value;
                } else if !value.is_empty() {
                    decls.push((name, value));
                }
                drop(decls);
                set_mutate();
                Value::Undefined
            }),
        ),
        (
            "removeProperty".into(),
            func(move |_, args| {
                let name = camel_to_kebab(&arg(&args, 0).to_js_string());
                let mut decls = remove_decls.borrow_mut();
                let old = if let Some(index) = decls
                    .iter()
                    .position(|(property, _)| property.eq_ignore_ascii_case(&name))
                {
                    decls.remove(index).1
                } else {
                    String::new()
                };
                drop(decls);
                if !old.is_empty() {
                    remove_mutate();
                }
                Value::string(&old)
            }),
        ),
        (
            "item".into(),
            func(move |_, args| {
                item_decls
                    .borrow()
                    .get(arg(&args, 0).to_u32() as usize)
                    .map(|(property, _)| Value::string(property))
                    .unwrap_or_else(|| Value::string(""))
            }),
        ),
        ("getPropertyPriority".into(), func(|_, _| Value::string(""))),
        ("parentRule".into(), Value::Null),
    ]);
    let handler = ProxyBuilder::new()
        .get(move |target, key, _receiver| {
            let stored = target.get_property(key);
            if !stored.is_undefined() {
                return stored;
            }
            if key.starts_with("__w3cos_") {
                return Value::Undefined;
            }
            let name = camel_to_kebab(key);
            proxy_decls
                .borrow()
                .iter()
                .find(|(property, _)| property.eq_ignore_ascii_case(&name))
                .map(|(_, value)| Value::string(value))
                .unwrap_or_else(|| Value::string(""))
        })
        .set({
            let decls = Rc::clone(&decls);
            move |_target, key, value, _receiver| {
                if key.starts_with("__w3cos_") {
                    return true;
                }
                if key == "cssText" {
                    *decls.borrow_mut() = parse_declarations(&value.to_js_string());
                    css_mutate();
                    return true;
                }
                let name = camel_to_kebab(key);
                if name.is_empty() {
                    return true;
                }
                let text = value.to_js_string();
                let mut decls = decls.borrow_mut();
                if text.is_empty() {
                    decls.retain(|(property, _)| !property.eq_ignore_ascii_case(&name));
                } else if let Some(existing) = decls
                    .iter_mut()
                    .find(|(property, _)| property.eq_ignore_ascii_case(&name))
                {
                    existing.1 = text;
                } else {
                    decls.push((name, text));
                }
                drop(decls);
                proxy_mutate();
                true
            }
        })
        .build();
    let value = Value::Object(Rc::new(RefCell::new(JsObject::with_proxy(
        properties, handler,
    ))));
    w3cos_core::class::set_prototype_of(&value, &crate::jsdom::css_style_declaration_prototype());
    value
}

fn attach_rule_links(rule: &Value, sheet: &Value, parent: &Value, rule_type: f64) {
    let sheet = weak_value(sheet);
    let parent = weak_value(parent);
    rule.set_property("type", Value::Number(rule_type));
    rule.set_property(
        "__w3cos_getter_parentStyleSheet",
        func(move |_, _| upgrade_weak(&sheet)),
    );
    rule.set_property(
        "__w3cos_getter_parentRule",
        func(move |_, _| upgrade_weak(&parent)),
    );
}

fn attach_grouping(
    rule: &Value,
    children: Rc<RefCell<Vec<Value>>>,
    sheet: Value,
    on_mutate: OnMutate,
) {
    let list = rule_list_value(Rc::clone(&children));
    rule.set_property("cssRules", list);
    let insert_children = Rc::clone(&children);
    let insert_sheet = weak_value(&sheet);
    let insert_parent = weak_value(rule);
    let insert_mutate = Rc::clone(&on_mutate);
    rule.set_property(
        "insertRule",
        func(move |_, args| {
            let text = arg(&args, 0).to_js_string();
            let index = if arg(&args, 1).is_undefined() {
                0
            } else {
                arg(&args, 1).to_u32() as usize
            };
            insert_rule(
                &insert_children,
                &text,
                index,
                &upgrade_weak(&insert_sheet),
                &upgrade_weak(&insert_parent),
                &insert_mutate,
            )
        }),
    );
    let delete_children = children;
    rule.set_property(
        "deleteRule",
        func(move |_, args| {
            delete_rule(
                &delete_children,
                arg(&args, 0).to_u32() as usize,
                &on_mutate,
            );
            Value::Undefined
        }),
    );
}

fn rule_from_ast(ast: AstRule, sheet: &Value, parent: &Value, on_mutate: &OnMutate) -> Value {
    match ast {
        AstRule::Style { selector, body } => {
            build_style_rule(selector, body, sheet, parent, on_mutate)
        }
        AstRule::Media { query, children } => {
            build_media_rule(query, children, sheet, parent, on_mutate)
        }
        AstRule::Supports {
            condition,
            children,
        } => build_supports_rule(condition, children, sheet, parent, on_mutate),
        AstRule::Layer { name, children } => {
            build_layer_rule(name, children, sheet, parent, on_mutate)
        }
        AstRule::Keyframes { name, frames } => {
            build_keyframes_rule(name, frames, sheet, parent, on_mutate)
        }
        AstRule::Other { css_text } => {
            let rule = Value::object(HashMap::from([(
                "cssText".into(),
                Value::string(&css_text),
            )]));
            attach_rule_links(&rule, sheet, parent, 0.0);
            brand(&rule, "CSSRule");
            rule
        }
    }
}

fn fill_children(
    children: &Rc<RefCell<Vec<Value>>>,
    ast_children: Vec<AstRule>,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) {
    *children.borrow_mut() = ast_children
        .into_iter()
        .map(|ast| rule_from_ast(ast, sheet, parent, on_mutate))
        .collect();
}

fn grouping_css_text(keyword: &str, prelude: &str, children: &Rc<RefCell<Vec<Value>>>) -> Value {
    let inner = serialize_rules(children);
    Value::string(&if prelude.is_empty() {
        if inner.is_empty() {
            format!("@{keyword} {{ }}")
        } else {
            format!("@{keyword} {{ {inner} }}")
        }
    } else if inner.is_empty() {
        format!("@{keyword} {prelude} {{ }}")
    } else {
        format!("@{keyword} {prelude} {{ {inner} }}")
    })
}

fn build_style_rule(
    selector: String,
    body: String,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let selector = Rc::new(RefCell::new(selector));
    let css_selector = Rc::clone(&selector);
    let style = style_declaration_value(&body, Rc::clone(on_mutate));
    let css_style = style.clone();
    let rule = Value::object(HashMap::from([
        (
            "__w3cos_getter_selectorText".into(),
            func(move |_, _| Value::string(&selector.borrow())),
        ),
        ("style".into(), style),
        (
            "__w3cos_getter_cssText".into(),
            func(move |_, _| {
                let style_text = css_style.get_property("cssText").to_js_string();
                Value::string(&if style_text.is_empty() {
                    format!("{} {{ }}", css_selector.borrow())
                } else {
                    format!("{} {{ {} }}", css_selector.borrow(), style_text)
                })
            }),
        ),
    ]));
    attach_rule_links(&rule, sheet, parent, 1.0);
    brand(&rule, "CSSStyleRule");
    rule
}

fn build_media_rule(
    query: String,
    ast_children: Vec<AstRule>,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let media = Rc::new(RefCell::new(
        query
            .split(',')
            .map(str::trim)
            .filter(|medium| !medium.is_empty())
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
    ));
    let children = empty_rule_list();
    let rule = Value::object(HashMap::new());
    fill_children(&children, ast_children, sheet, &rule, on_mutate);
    let condition_media = Rc::clone(&media);
    let css_media = Rc::clone(&media);
    let css_children = Rc::clone(&children);
    rule.set_property(
        "__w3cos_getter_conditionText",
        func(move |_, _| Value::string(&condition_media.borrow().join(", "))),
    );
    rule.set_property(
        "__w3cos_getter_cssText",
        func(move |_, _| grouping_css_text("media", &css_media.borrow().join(", "), &css_children)),
    );
    rule.set_property(
        "media",
        crate::jsdom::media_list_from_shared(media, Some(Rc::clone(on_mutate))),
    );
    attach_rule_links(&rule, sheet, parent, 4.0);
    attach_grouping(&rule, children, sheet.clone(), Rc::clone(on_mutate));
    brand(&rule, "CSSMediaRule");
    rule
}

fn build_supports_rule(
    condition: String,
    ast_children: Vec<AstRule>,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let children = empty_rule_list();
    let rule = Value::object(HashMap::new());
    fill_children(&children, ast_children, sheet, &rule, on_mutate);
    let css_condition = condition.clone();
    let css_children = Rc::clone(&children);
    rule.set_property("conditionText", Value::string(&condition));
    rule.set_property(
        "__w3cos_getter_cssText",
        func(move |_, _| grouping_css_text("supports", &css_condition, &css_children)),
    );
    attach_rule_links(&rule, sheet, parent, 12.0);
    attach_grouping(&rule, children, sheet.clone(), Rc::clone(on_mutate));
    brand(&rule, "CSSSupportsRule");
    rule
}

fn build_layer_rule(
    name: String,
    ast_children: Vec<AstRule>,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let children = empty_rule_list();
    let rule = Value::object(HashMap::new());
    fill_children(&children, ast_children, sheet, &rule, on_mutate);
    let css_name = name.clone();
    let css_children = Rc::clone(&children);
    rule.set_property("name", Value::string(&name));
    rule.set_property(
        "__w3cos_getter_cssText",
        func(move |_, _| grouping_css_text("layer", &css_name, &css_children)),
    );
    attach_rule_links(&rule, sheet, parent, 0.0);
    attach_grouping(&rule, children, sheet.clone(), Rc::clone(on_mutate));
    brand(&rule, "CSSLayerBlockRule");
    rule
}

fn build_keyframe_rule(
    key_text: String,
    body: String,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let key_text = Rc::new(RefCell::new(key_text));
    let css_key = Rc::clone(&key_text);
    let style = style_declaration_value(&body, Rc::clone(on_mutate));
    let css_style = style.clone();
    let rule = Value::object(HashMap::new());
    rule.set_property("style", style);
    rule.set_property(
        "__w3cos_getter_keyText",
        func({
            let key_text = Rc::clone(&key_text);
            move |_, _| Value::string(&key_text.borrow())
        }),
    );
    rule.set_property(
        "__w3cos_setter_keyText",
        func({
            let on_mutate = Rc::clone(on_mutate);
            let key_text = Rc::clone(&key_text);
            move |_, args| {
                let next = arg(&args, 0).to_js_string();
                if !is_valid_keyframe_selector(&next) {
                    throw_dom("SyntaxError", "Invalid keyframe selector");
                }
                *key_text.borrow_mut() = next.trim().to_string();
                on_mutate();
                Value::Undefined
            }
        }),
    );
    rule.set_property(
        "__w3cos_getter_cssText",
        func(move |_, _| {
            let style_text = css_style.get_property("cssText").to_js_string();
            Value::string(&if style_text.is_empty() {
                format!("{} {{ }}", css_key.borrow())
            } else {
                format!("{} {{ {} }}", css_key.borrow(), style_text)
            })
        }),
    );
    attach_rule_links(&rule, sheet, parent, 8.0);
    brand(&rule, "CSSKeyframeRule");
    rule
}

fn build_keyframes_rule(
    name: String,
    frames: Vec<AstKeyframe>,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let name = Rc::new(RefCell::new(name));
    let children = empty_rule_list();
    let rule = Value::object(HashMap::new());
    *children.borrow_mut() = frames
        .into_iter()
        .map(|frame| build_keyframe_rule(frame.key_text, frame.body, sheet, &rule, on_mutate))
        .collect();
    let list = rule_list_value(Rc::clone(&children));
    let css_name = Rc::clone(&name);
    let css_children = Rc::clone(&children);
    rule.set_property("cssRules", list);
    rule.set_property(
        "__w3cos_getter_name",
        func({
            let name = Rc::clone(&name);
            move |_, _| Value::string(&name.borrow())
        }),
    );
    rule.set_property(
        "__w3cos_setter_name",
        func({
            let on_mutate = Rc::clone(on_mutate);
            move |_, args| {
                *name.borrow_mut() = arg(&args, 0).to_js_string();
                on_mutate();
                Value::Undefined
            }
        }),
    );
    rule.set_property(
        "__w3cos_getter_length",
        func({
            let children = Rc::clone(&children);
            move |_, _| Value::Number(children.borrow().len() as f64)
        }),
    );
    rule.set_property(
        "__w3cos_getter_cssText",
        func(move |_, _| grouping_css_text("keyframes", &css_name.borrow(), &css_children)),
    );
    let append_children = Rc::clone(&children);
    let append_sheet = weak_value(sheet);
    let append_parent = weak_value(&rule);
    let append_mutate = Rc::clone(on_mutate);
    rule.set_property(
        "appendRule",
        func(move |_, args| {
            let text = arg(&args, 0).to_js_string();
            let Some(frame) = parse_keyframe_rule(&text) else {
                throw_dom("SyntaxError", "Invalid keyframe rule");
            };
            let built = build_keyframe_rule(
                frame.key_text,
                frame.body,
                &upgrade_weak(&append_sheet),
                &upgrade_weak(&append_parent),
                &append_mutate,
            );
            append_children.borrow_mut().push(built);
            append_mutate();
            Value::Undefined
        }),
    );
    let find_children = Rc::clone(&children);
    rule.set_property(
        "findRule",
        func(move |_, args| {
            let select = normalize_keyframe_selector(&arg(&args, 0).to_js_string());
            find_children
                .borrow()
                .iter()
                .rev()
                .find(|frame| {
                    normalize_keyframe_selector(&frame.get_property("keyText").to_js_string())
                        == select
                })
                .cloned()
                .unwrap_or(Value::Null)
        }),
    );
    let delete_children = Rc::clone(&children);
    let delete_mutate = Rc::clone(on_mutate);
    rule.set_property(
        "deleteRule",
        func(move |_, args| {
            let select = normalize_keyframe_selector(&arg(&args, 0).to_js_string());
            let mut children = delete_children.borrow_mut();
            if let Some(index) = children.iter().rposition(|frame| {
                normalize_keyframe_selector(&frame.get_property("keyText").to_js_string()) == select
            }) {
                children.remove(index);
                drop(children);
                delete_mutate();
            }
            Value::Undefined
        }),
    );
    attach_rule_links(&rule, sheet, parent, 7.0);
    brand(&rule, "CSSKeyframesRule");
    rule
}

pub fn insert_rule(
    rules: &Rc<RefCell<Vec<Value>>>,
    text: &str,
    index: usize,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) -> Value {
    let Some(ast) = parse_one_rule(text) else {
        throw_dom("SyntaxError", "Invalid CSS rule");
    };
    let mut list = rules.borrow_mut();
    if index > list.len() {
        throw_dom("IndexSizeError", "Index is outside the CSS rule list");
    }
    let rule = rule_from_ast(ast, sheet, parent, on_mutate);
    list.insert(index, rule);
    drop(list);
    on_mutate();
    Value::Number(index as f64)
}

pub fn delete_rule(rules: &Rc<RefCell<Vec<Value>>>, index: usize, on_mutate: &OnMutate) {
    let mut list = rules.borrow_mut();
    if index >= list.len() {
        throw_dom("IndexSizeError", "Index is outside the CSS rule list");
    }
    list.remove(index);
    drop(list);
    on_mutate();
}

pub fn replace_rules(
    rules: &Rc<RefCell<Vec<Value>>>,
    css: &str,
    sheet: &Value,
    parent: &Value,
    on_mutate: &OnMutate,
) {
    let built = parse_rule_list(css)
        .into_iter()
        .map(|ast| rule_from_ast(ast, sheet, parent, on_mutate))
        .collect();
    *rules.borrow_mut() = built;
    on_mutate();
}

pub fn style_rule_value(css_text: &str, selector: &str) -> Value {
    let body = css_text
        .split_once('{')
        .and_then(|(_, body)| body.rsplit_once('}').map(|(body, _)| body.trim()))
        .unwrap_or_default();
    let on_mutate: OnMutate = Rc::new(|| {});
    build_style_rule(
        selector.to_string(),
        body.to_string(),
        &Value::Null,
        &Value::Null,
        &on_mutate,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use w3cos_core::Value;

    fn setup() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::jsdom::set_viewport(800.0, 600.0);
    }

    fn window() -> Value {
        crate::jsdom::window_value()
    }

    fn document() -> Value {
        crate::jsdom::document_value()
    }

    fn create_in_body(tag: &str) -> Value {
        let element = document().call_method("createElement", vec![Value::string(tag)]);
        document()
            .get_property("body")
            .call_method("appendChild", vec![element.clone()]);
        element
    }

    fn install_style(css: &str) -> Value {
        let style = document().call_method("createElement", vec![Value::string("style")]);
        style.set_property("textContent", Value::string(css));
        document()
            .get_property("head")
            .call_method("appendChild", vec![style.clone()]);
        style.get_property("sheet")
    }

    fn computed_color(element: &Value) -> String {
        window()
            .call_method("getComputedStyle", vec![element.clone()])
            .get_property("color")
            .to_js_string()
    }

    fn throw_name(f: impl FnOnce() -> Value) -> String {
        w3cos_core::catch_js(f)
            .expect_err("must throw")
            .get_property("name")
            .to_js_string()
    }

    #[test]
    fn style_rule_has_standard_identity_and_fields() {
        let value = style_rule_value("main { color: red; }", "main");
        assert!(w3cos_core::class::instance_of(
            &value,
            &class("CSSStyleRule")
        ));
        assert_eq!(value.get_property("selectorText").to_js_string(), "main");
        assert_eq!(
            value
                .get_property("style")
                .get_property("cssText")
                .to_js_string(),
            "color: red;"
        );
    }

    #[test]
    fn css_media_rule_mutations_update_css_text_and_computed_style() {
        setup();
        let sheet = install_style("@media all { .media-a { color: rgb(1, 2, 3); } }");
        let media = sheet.get_property("cssRules").get_property("0");
        assert!(w3cos_core::class::instance_of(
            &media,
            &window().get_property("CSSMediaRule")
        ));
        assert!(w3cos_core::class::instance_of(
            &media.get_property("cssRules"),
            &window().get_property("CSSRuleList")
        ));
        assert_eq!(media.get_property("conditionText").to_js_string(), "all");
        let target = create_in_body("div");
        target.set_property("className", Value::string("media-a"));
        assert_eq!(computed_color(&target), "rgb(1, 2, 3)");

        media.call_method(
            "insertRule",
            vec![Value::string(".media-b { color: rgb(4, 5, 6); }")],
        );
        assert!(
            media
                .get_property("cssText")
                .to_js_string()
                .contains(".media-b { color: rgb(4, 5, 6); }")
        );
        target.set_property("className", Value::string("media-b"));
        assert_eq!(computed_color(&target), "rgb(4, 5, 6)");

        media.call_method("deleteRule", vec![Value::Number(0.0)]);
        assert!(
            !media
                .get_property("cssText")
                .to_js_string()
                .contains("media-b")
        );
        assert_eq!(computed_color(&target), "rgb(0, 0, 0)");

        media.call_method(
            "insertRule",
            vec![Value::string(".media-b { color: rgb(7, 8, 9); }")],
        );
        assert_eq!(computed_color(&target), "rgb(7, 8, 9)");
        let list = media.get_property("media");
        assert!(w3cos_core::class::instance_of(
            &list,
            &window().get_property("MediaList")
        ));
        list.call_method("appendMedium", vec![Value::string("print")]);
        assert_eq!(list.get_property("mediaText").to_js_string(), "all, print");
        assert!(
            media
                .get_property("cssText")
                .to_js_string()
                .starts_with("@media all, print")
        );
        list.call_method("deleteMedium", vec![Value::string("all")]);
        assert_eq!(computed_color(&target), "rgb(0, 0, 0)");
        list.set_property("mediaText", Value::string("all"));
        assert_eq!(media.get_property("conditionText").to_js_string(), "all");
        assert_eq!(computed_color(&target), "rgb(7, 8, 9)");
    }

    #[test]
    fn css_supports_rule_mutations_update_condition_and_css_text() {
        setup();
        let sheet =
            install_style("@supports (display: flex) { .supports-a { color: rgb(10, 20, 30); } }");
        let supports = sheet.get_property("cssRules").get_property("0");
        assert!(w3cos_core::class::instance_of(
            &supports,
            &window().get_property("CSSSupportsRule")
        ));
        assert_eq!(
            supports.get_property("conditionText").to_js_string(),
            "(display: flex)"
        );
        let target = create_in_body("div");
        target.set_property("className", Value::string("supports-a"));
        assert_eq!(computed_color(&target), "rgb(10, 20, 30)");
        supports.call_method(
            "insertRule",
            vec![
                Value::string(".supports-b { color: rgb(40, 50, 60); }"),
                Value::Number(1.0),
            ],
        );
        assert!(
            supports
                .get_property("cssText")
                .to_js_string()
                .contains(".supports-b { color: rgb(40, 50, 60); }")
        );
        target.set_property("className", Value::string("supports-b"));
        assert_eq!(computed_color(&target), "rgb(40, 50, 60)");
        supports.call_method("deleteRule", vec![Value::Number(1.0)]);
        assert!(
            !supports
                .get_property("cssText")
                .to_js_string()
                .contains("supports-b")
        );
        assert_eq!(computed_color(&target), "rgb(0, 0, 0)");
    }

    #[test]
    fn css_layer_block_rule_mutations_update_name_css_text_and_cascade() {
        setup();
        let sheet = install_style("@layer theme { .layer-a { color: rgb(11, 22, 33); } }");
        let layer = sheet.get_property("cssRules").get_property("0");
        assert!(w3cos_core::class::instance_of(
            &layer,
            &window().get_property("CSSLayerBlockRule")
        ));
        assert_eq!(layer.get_property("name").to_js_string(), "theme");
        let target = create_in_body("div");
        target.set_property("className", Value::string("layer-a"));
        assert_eq!(computed_color(&target), "rgb(11, 22, 33)");
        layer.call_method(
            "insertRule",
            vec![
                Value::string(".layer-a { color: rgb(44, 55, 66); }"),
                Value::Number(1.0),
            ],
        );
        assert!(
            layer
                .get_property("cssText")
                .to_js_string()
                .contains(".layer-a { color: rgb(44, 55, 66); }")
        );
        assert_eq!(computed_color(&target), "rgb(44, 55, 66)");
        layer.call_method("deleteRule", vec![Value::Number(1.0)]);
        assert_eq!(computed_color(&target), "rgb(11, 22, 33)");
    }

    #[test]
    fn css_keyframes_rule_mutations_update_css_text_and_keyframe_fields() {
        setup();
        let sheet = install_style("@keyframes fade { from { opacity: 1; } to { opacity: 0; } }");
        let keyframes = sheet.get_property("cssRules").get_property("0");
        assert!(w3cos_core::class::instance_of(
            &keyframes,
            &window().get_property("CSSKeyframesRule")
        ));
        assert_eq!(keyframes.get_property("name").to_js_string(), "fade");
        let from = keyframes.call_method("findRule", vec![Value::string("0%")]);
        assert!(w3cos_core::class::instance_of(
            &from,
            &window().get_property("CSSKeyframeRule")
        ));
        assert_eq!(from.get_property("keyText").to_js_string(), "from");
        assert_eq!(
            from.get_property("style")
                .call_method("getPropertyValue", vec![Value::string("opacity")])
                .to_js_string(),
            "1"
        );
        keyframes.call_method("appendRule", vec![Value::string("50% { opacity: 0.5; }")]);
        let mid = keyframes.call_method("findRule", vec![Value::string("50%")]);
        assert_eq!(mid.get_property("keyText").to_js_string(), "50%");
        mid.get_property("style")
            .set_property("opacity", Value::string("0.25"));
        assert!(
            keyframes
                .get_property("cssText")
                .to_js_string()
                .contains("50% { opacity: 0.25; }")
        );
        mid.set_property("keyText", Value::string("40%"));
        assert!(
            keyframes
                .call_method("findRule", vec![Value::string("50%")])
                .is_null()
        );
        assert_eq!(
            keyframes
                .call_method("findRule", vec![Value::string("40%")])
                .get_property("keyText")
                .to_js_string(),
            "40%"
        );
        keyframes.call_method("deleteRule", vec![Value::string("from")]);
        assert!(
            keyframes
                .call_method("findRule", vec![Value::string("0%")])
                .is_null()
        );
        keyframes.call_method("deleteRule", vec![Value::string("100%")]);
        assert!(
            keyframes
                .call_method("findRule", vec![Value::string("to")])
                .is_null()
        );
        keyframes.set_property("name", Value::string("pulse"));
        assert_eq!(keyframes.get_property("name").to_js_string(), "pulse");
        assert!(
            keyframes
                .get_property("cssText")
                .to_js_string()
                .starts_with("@keyframes pulse")
        );
        assert!(
            sheet
                .get_property("cssRules")
                .get_property("0")
                .get_property("cssText")
                .to_js_string()
                .contains("@keyframes pulse")
        );
    }

    #[test]
    fn grouping_rule_mutations_throw_index_size_and_syntax_errors() {
        setup();
        let sheet = install_style("@media all { .x { color: red; } }");
        let media = sheet.get_property("cssRules").get_property("0");
        assert_eq!(
            throw_name(|| media.call_method("insertRule", vec![Value::string("not a rule")])),
            "SyntaxError"
        );
        assert_eq!(
            throw_name(|| media.call_method(
                "insertRule",
                vec![Value::string(".y { color: blue; }"), Value::Number(8.0)]
            )),
            "IndexSizeError"
        );
        assert_eq!(
            throw_name(|| media.call_method("deleteRule", vec![Value::Number(4.0)])),
            "IndexSizeError"
        );
        let keyframes_sheet =
            install_style("@keyframes bounce { from { opacity: 1; } to { opacity: 0; } }");
        let keyframes = keyframes_sheet.get_property("cssRules").get_property("0");
        assert_eq!(
            throw_name(
                || keyframes.call_method("appendRule", vec![Value::string("div { color: red; }")])
            ),
            "SyntaxError"
        );
        assert_eq!(
            throw_name(|| {
                keyframes
                    .get_property("cssRules")
                    .get_property("0")
                    .set_property("keyText", Value::string("nope"));
                Value::Undefined
            }),
            "SyntaxError"
        );
        assert_eq!(
            throw_name(|| sheet.call_method("insertRule", vec![Value::string("{ color: red; }")])),
            "SyntaxError"
        );
    }

    #[test]
    fn nested_grouping_insert_rule_is_live() {
        setup();
        let sheet = install_style("@media all { .outer { color: rgb(1, 1, 1); } }");
        let media = sheet.get_property("cssRules").get_property("0");
        media.call_method(
            "insertRule",
            vec![Value::string(
                "@supports (display: flex) { .nested { color: rgb(9, 8, 7); } }",
            )],
        );
        let supports = media.get_property("cssRules").get_property("0");
        assert!(w3cos_core::class::instance_of(
            &supports,
            &window().get_property("CSSSupportsRule")
        ));
        let target = create_in_body("div");
        target.set_property("className", Value::string("nested"));
        assert_eq!(computed_color(&target), "rgb(9, 8, 7)");
    }

    #[test]
    fn constructable_adopted_sheet_at_rule_mutations_update_computed_style() {
        setup();
        let sheet = w3cos_core::class::construct(&window().get_property("CSSStyleSheet"), vec![]);
        sheet.call_method(
            "replaceSync",
            vec![Value::string(
                "@media all { .adopted { color: rgb(2, 3, 4); } }",
            )],
        );
        document().set_property("adoptedStyleSheets", Value::array(vec![sheet.clone()]));
        let target = create_in_body("div");
        target.set_property("className", Value::string("adopted"));
        assert_eq!(computed_color(&target), "rgb(2, 3, 4)");
        sheet
            .get_property("cssRules")
            .get_property("0")
            .call_method(
                "insertRule",
                vec![
                    Value::string(".adopted { color: rgb(5, 6, 7); }"),
                    Value::Number(1.0),
                ],
            );
        assert_eq!(computed_color(&target), "rgb(5, 6, 7)");
    }
}
