//! Sanitizer API compatibility layer backed by the inert HTML fragment parser.
//!
//! `new Sanitizer(config)` and `sanitizer.get()` expose W3C allow/remove lists.
//! Safe sinks (`Element.setHTML`, `Document.parseHTML`, `sanitize` /
//! `sanitizeFor`) always drop active elements, inline event handlers, and
//! `javascript:` URLs even when a caller lists them in `config`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::html_fragment_policy::{is_active_fragment_element, is_unsafe_fragment_attribute};
use crate::html_parser_state::HTML_NAMESPACE;
use crate::jsdom::realm_function;
use w3cos_core::Value;
use w3cos_dom::node::NodeId;

thread_local! {
    static SANITIZER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static NEXT_CONFIG_ID: Cell<u32> = const { Cell::new(1) };
    static CONFIGS: RefCell<HashMap<u32, Rc<RefCell<SanitizerConfig>>>> =
        RefCell::new(HashMap::new());
}

const CONFIG_ID_KEY: &str = "__w3cos_sanitizer";

#[derive(Clone, Debug, PartialEq, Eq)]
struct NameKey {
    name: String,
    namespace: Option<String>,
}

impl NameKey {
    fn element(name: &str, namespace: Option<String>) -> Self {
        Self {
            name: name.to_ascii_lowercase(),
            namespace,
        }
    }

    fn attribute(name: &str, namespace: Option<String>) -> Self {
        Self {
            name: name.to_ascii_lowercase(),
            namespace,
        }
    }

    fn matches_element(&self, name: &str, namespace: &str) -> bool {
        if self.name != name {
            return false;
        }
        match self.namespace.as_deref() {
            None => namespace.is_empty(),
            Some(expected) => expected == namespace,
        }
    }

    fn matches_attribute(&self, name: &str) -> bool {
        self.namespace.is_none() && self.name == name
    }

    fn to_element_js(&self) -> Value {
        if self.namespace.as_deref() == Some(HTML_NAMESPACE) {
            Value::string(&self.name)
        } else {
            named_namespace_object(&self.name, self.namespace.as_deref())
        }
    }

    fn to_attribute_js(&self) -> Value {
        if self.namespace.is_none() {
            Value::string(&self.name)
        } else {
            named_namespace_object(&self.name, self.namespace.as_deref())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ElementRule {
    name: NameKey,
    attributes: Option<Vec<NameKey>>,
    remove_attributes: Option<Vec<NameKey>>,
}

impl ElementRule {
    fn matches(&self, name: &str, namespace: &str) -> bool {
        self.name.matches_element(name, namespace)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SanitizerConfig {
    elements: Option<Vec<ElementRule>>,
    remove_elements: Option<Vec<NameKey>>,
    replace_with_children: Vec<NameKey>,
    attributes: Option<Vec<NameKey>>,
    remove_attributes: Option<Vec<NameKey>>,
    comments: bool,
    data_attributes: Option<bool>,
}

fn throw_type_error(message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::error_instance(
        "TypeError",
        vec![Value::string(message)],
    ))
}

fn named_namespace_object(name: &str, namespace: Option<&str>) -> Value {
    let mut props = HashMap::from([("name".into(), Value::string(name))]);
    props.insert(
        "namespace".into(),
        namespace.map(Value::string).unwrap_or(Value::Null),
    );
    Value::object(props)
}

fn member(dict: &Value, key: &str) -> Value {
    dict.get_property(key)
}

fn member_present(dict: &Value, key: &str) -> bool {
    !member(dict, key).is_undefined()
}

fn parse_bool(value: &Value) -> bool {
    value.to_bool()
}

fn parse_namespace(value: &Value, default_html: bool) -> Option<String> {
    if value.is_undefined() {
        return if default_html {
            Some(HTML_NAMESPACE.to_string())
        } else {
            None
        };
    }
    if value.is_null() {
        return None;
    }
    Some(value.to_js_string())
}

fn parse_name_key(item: &Value, element: bool) -> NameKey {
    if item.is_string() {
        return if element {
            NameKey::element(&item.to_js_string(), Some(HTML_NAMESPACE.to_string()))
        } else {
            NameKey::attribute(&item.to_js_string(), None)
        };
    }
    if !item.is_object() {
        throw_type_error("Sanitizer name entries must be strings or objects");
    }
    let name = member(item, "name");
    if name.is_undefined() {
        throw_type_error("Sanitizer name entries require a name");
    }
    let namespace = parse_namespace(&member(item, "namespace"), element);
    if element {
        NameKey::element(&name.to_js_string(), namespace)
    } else {
        NameKey::attribute(&name.to_js_string(), namespace)
    }
}

fn parse_name_list(value: &Value, element: bool) -> Vec<NameKey> {
    if !value.is_array() {
        throw_type_error("Sanitizer name lists must be sequences");
    }
    value
        .iter()
        .map(|item| parse_name_key(&item, element))
        .collect()
}

fn parse_attribute_list(value: &Value) -> Vec<NameKey> {
    parse_name_list(value, false)
}

fn parse_element_rule(item: &Value) -> ElementRule {
    if item.is_string() {
        return ElementRule {
            name: NameKey::element(&item.to_js_string(), Some(HTML_NAMESPACE.to_string())),
            attributes: None,
            remove_attributes: None,
        };
    }
    if !item.is_object() {
        throw_type_error("Sanitizer element entries must be strings or objects");
    }
    let name = member(item, "name");
    if name.is_undefined() {
        throw_type_error("Sanitizer element entries require a name");
    }
    let attributes_present = member_present(item, "attributes");
    let remove_present = member_present(item, "removeAttributes");
    if attributes_present && remove_present {
        throw_type_error(
            "Sanitizer element configuration cannot specify both attributes and removeAttributes",
        );
    }
    ElementRule {
        name: NameKey::element(
            &name.to_js_string(),
            parse_namespace(&member(item, "namespace"), true),
        ),
        attributes: attributes_present.then(|| parse_attribute_list(&member(item, "attributes"))),
        remove_attributes: remove_present
            .then(|| parse_attribute_list(&member(item, "removeAttributes"))),
    }
}

fn parse_element_list(value: &Value) -> Vec<ElementRule> {
    if !value.is_array() {
        throw_type_error("Sanitizer element lists must be sequences");
    }
    value.iter().map(|item| parse_element_rule(&item)).collect()
}

fn names_to_js(names: &[NameKey], element: bool) -> Value {
    Value::array(
        names
            .iter()
            .map(|name| {
                if element {
                    name.to_element_js()
                } else {
                    name.to_attribute_js()
                }
            })
            .collect(),
    )
}

fn element_rules_to_js(rules: &[ElementRule]) -> Value {
    Value::array(
        rules
            .iter()
            .map(|rule| {
                if rule.attributes.is_none() && rule.remove_attributes.is_none() {
                    return rule.name.to_element_js();
                }
                let mut props = HashMap::from([
                    ("name".into(), Value::string(&rule.name.name)),
                    (
                        "namespace".into(),
                        rule.name
                            .namespace
                            .as_deref()
                            .map(Value::string)
                            .unwrap_or(Value::Null),
                    ),
                ]);
                if let Some(attributes) = &rule.attributes {
                    props.insert("attributes".into(), names_to_js(attributes, false));
                }
                if let Some(remove_attributes) = &rule.remove_attributes {
                    props.insert(
                        "removeAttributes".into(),
                        names_to_js(remove_attributes, false),
                    );
                }
                Value::object(props)
            })
            .collect(),
    )
}

impl SanitizerConfig {
    fn parse(value: &Value) -> Self {
        if value.is_undefined() || value.is_null() {
            return Self::default();
        }
        if is_sanitizer_instance(value) {
            return config_snapshot(value);
        }
        if !value.is_object() {
            throw_type_error("Sanitizer configuration must be an object");
        }
        let elements_present = member_present(value, "elements");
        let remove_elements_present = member_present(value, "removeElements");
        if elements_present && remove_elements_present {
            throw_type_error(
                "Sanitizer configuration cannot specify both elements and removeElements",
            );
        }
        let attributes_present = member_present(value, "attributes");
        let remove_attributes_present = member_present(value, "removeAttributes");
        if attributes_present && remove_attributes_present {
            throw_type_error(
                "Sanitizer configuration cannot specify both attributes and removeAttributes",
            );
        }
        Self {
            elements: elements_present.then(|| parse_element_list(&member(value, "elements"))),
            remove_elements: remove_elements_present
                .then(|| parse_name_list(&member(value, "removeElements"), true)),
            replace_with_children: if member_present(value, "replaceWithChildrenElements") {
                parse_name_list(&member(value, "replaceWithChildrenElements"), true)
            } else {
                Vec::new()
            },
            attributes: attributes_present
                .then(|| parse_attribute_list(&member(value, "attributes"))),
            remove_attributes: remove_attributes_present
                .then(|| parse_attribute_list(&member(value, "removeAttributes"))),
            comments: member_present(value, "comments") && parse_bool(&member(value, "comments")),
            data_attributes: member_present(value, "dataAttributes")
                .then(|| parse_bool(&member(value, "dataAttributes"))),
        }
    }

    fn to_js(&self) -> Value {
        let mut props = HashMap::new();
        if let Some(elements) = &self.elements {
            props.insert("elements".into(), element_rules_to_js(elements));
        }
        if let Some(remove_elements) = &self.remove_elements {
            props.insert("removeElements".into(), names_to_js(remove_elements, true));
        }
        if !self.replace_with_children.is_empty() {
            props.insert(
                "replaceWithChildrenElements".into(),
                names_to_js(&self.replace_with_children, true),
            );
        }
        if let Some(attributes) = &self.attributes {
            props.insert("attributes".into(), names_to_js(attributes, false));
        }
        if let Some(remove_attributes) = &self.remove_attributes {
            props.insert(
                "removeAttributes".into(),
                names_to_js(remove_attributes, false),
            );
        }
        props.insert("comments".into(), Value::Bool(self.comments));
        if let Some(data_attributes) = self.data_attributes {
            props.insert("dataAttributes".into(), Value::Bool(data_attributes));
        }
        Value::object(props)
    }

    fn element_rule(&self, name: &str, namespace: &str) -> Option<&ElementRule> {
        self.elements
            .as_ref()?
            .iter()
            .find(|rule| rule.matches(name, namespace))
    }

    fn removes_element(&self, name: &str, namespace: &str) -> bool {
        self.remove_elements.as_ref().is_some_and(|names| {
            names
                .iter()
                .any(|entry| entry.matches_element(name, namespace))
        })
    }

    fn replaces_element(&self, name: &str, namespace: &str) -> bool {
        self.replace_with_children
            .iter()
            .any(|entry| entry.matches_element(name, namespace))
    }

    fn allows_listed_element(&self, name: &str, namespace: &str) -> bool {
        match &self.elements {
            None => true,
            Some(elements) => elements.iter().any(|rule| rule.matches(name, namespace)),
        }
    }

    fn attribute_explicitly_allowed(&self, name: &str, element_rule: Option<&ElementRule>) -> bool {
        let in_global = self
            .attributes
            .as_ref()
            .is_some_and(|attrs| attrs.iter().any(|attr| attr.matches_attribute(name)));
        let in_element = element_rule
            .and_then(|rule| rule.attributes.as_ref())
            .is_some_and(|attrs| attrs.iter().any(|attr| attr.matches_attribute(name)));
        in_global || in_element
    }

    fn allows_attribute(
        &self,
        name: &str,
        value: &str,
        element_rule: Option<&ElementRule>,
    ) -> bool {
        if is_unsafe_fragment_attribute(name, value) {
            return false;
        }
        let is_data = name.starts_with("data-");
        if is_data
            && self.data_attributes == Some(false)
            && !self.attribute_explicitly_allowed(name, element_rule)
        {
            return false;
        }
        if element_rule
            .and_then(|rule| rule.remove_attributes.as_ref())
            .is_some_and(|attrs| attrs.iter().any(|attr| attr.matches_attribute(name)))
        {
            return false;
        }
        if self
            .remove_attributes
            .as_ref()
            .is_some_and(|attrs| attrs.iter().any(|attr| attr.matches_attribute(name)))
        {
            return false;
        }
        if is_data && self.data_attributes == Some(true) {
            return true;
        }
        if let Some(attrs) = element_rule.and_then(|rule| rule.attributes.as_ref()) {
            return attrs.iter().any(|attr| attr.matches_attribute(name));
        }
        if let Some(attrs) = &self.attributes {
            return attrs.iter().any(|attr| attr.matches_attribute(name));
        }
        true
    }

    fn remove_unsafe(&mut self) {
        let active = |name: &str| is_active_fragment_element(name);
        if let Some(elements) = &mut self.elements {
            elements.retain(|rule| !active(&rule.name.name));
        } else {
            let mut removed = self.remove_elements.take().unwrap_or_default();
            for name in [
                "script", "style", "iframe", "object", "embed", "link", "meta", "base", "frame",
                "frameset",
            ] {
                let key = NameKey::element(name, Some(HTML_NAMESPACE.to_string()));
                if !removed.iter().any(|entry| entry == &key) {
                    removed.push(key);
                }
            }
            self.remove_elements = Some(removed);
        }
        if let Some(attributes) = &mut self.attributes {
            attributes.retain(|attr| {
                !attr.name.starts_with("on")
                    && !matches!(
                        attr.name.as_str(),
                        "href" | "src" | "action" | "formaction" | "xlink:href"
                    )
            });
        }
        self.replace_with_children
            .retain(|entry| !active(&entry.name));
    }
}

fn is_document_shell(name: &str) -> bool {
    matches!(name, "html" | "head" | "body")
}

fn drop_node(node: u32) {
    if let Some(parent) = crate::dom::parent_node(node) {
        crate::dom::remove_child(parent, node);
    }
}

fn unwrap_node(node: u32) {
    let Some(parent) = crate::dom::parent_node(node) else {
        return;
    };
    for child in crate::dom::children(node) {
        crate::dom::insert_before(parent, child, node);
    }
    crate::dom::remove_child(parent, node);
}

fn attribute_names(node: u32) -> Vec<String> {
    crate::dom::with_document(|document| {
        document
            .get_node(NodeId::from_u32(node))
            .attributes
            .iter()
            .map(|(name, _)| name.as_str().to_string())
            .collect()
    })
}

fn filter_attributes(node: u32, config: &SanitizerConfig, element_rule: Option<&ElementRule>) {
    for name in attribute_names(node) {
        let value = crate::dom::get_attribute(node, &name).unwrap_or_default();
        if !config.allows_attribute(&name, &value, element_rule) {
            crate::dom::remove_attribute(node, &name);
        }
    }
}

pub(crate) fn apply_config(root: u32, config: &SanitizerConfig) {
    for child in crate::dom::children(root) {
        apply_node(child, config);
    }
}

fn apply_node(node: u32, config: &SanitizerConfig) {
    match crate::dom::node_type(node) {
        8 => {
            if !config.comments {
                drop_node(node);
            }
        }
        1 => {
            let name = crate::dom::tag_name(node);
            let namespace = crate::jsdom::namespace_uri(node);
            if is_document_shell(&name) {
                apply_config(node, config);
                filter_attributes(node, config, config.element_rule(&name, &namespace));
                return;
            }
            if is_active_fragment_element(&name) || config.removes_element(&name, &namespace) {
                drop_node(node);
                return;
            }
            let unwrap = config.replaces_element(&name, &namespace)
                || !config.allows_listed_element(&name, &namespace);
            apply_config(node, config);
            if unwrap {
                unwrap_node(node);
                return;
            }
            filter_attributes(node, config, config.element_rule(&name, &namespace));
        }
        _ => {}
    }
}

fn is_sanitizer_instance(value: &Value) -> bool {
    w3cos_core::class::instance_of(value, &sanitizer_class())
        && !member(value, CONFIG_ID_KEY).is_undefined()
}

fn install_config(instance: &Value, config: SanitizerConfig) -> Rc<RefCell<SanitizerConfig>> {
    let id = NEXT_CONFIG_ID.get();
    NEXT_CONFIG_ID.set(id.wrapping_add(1).max(1));
    let stored = Rc::new(RefCell::new(config));
    CONFIGS.with(|configs| {
        configs.borrow_mut().insert(id, Rc::clone(&stored));
    });
    instance.set_property(CONFIG_ID_KEY, Value::Number(id as f64));
    stored
}

fn config_rc(this: &Value) -> Rc<RefCell<SanitizerConfig>> {
    let id = member(this, CONFIG_ID_KEY);
    if id.is_undefined() {
        throw_type_error("Failed to execute method on Sanitizer: Illegal invocation");
    }
    CONFIGS.with(|configs| {
        configs
            .borrow()
            .get(&id.to_u32())
            .cloned()
            .unwrap_or_else(|| {
                throw_type_error("Failed to execute method on Sanitizer: Illegal invocation")
            })
    })
}

fn config_snapshot(this: &Value) -> SanitizerConfig {
    config_rc(this).borrow().clone()
}

fn with_config_mut(this: &Value, f: impl FnOnce(&mut SanitizerConfig)) {
    let stored = config_rc(this);
    f(&mut stored.borrow_mut());
}

pub(crate) fn sanitizer_from_options(options: &Value) -> SanitizerConfig {
    if options.is_undefined() || options.is_null() {
        return SanitizerConfig::default();
    }
    if is_sanitizer_instance(options) {
        return config_snapshot(options);
    }
    if !options.is_object() {
        throw_type_error("Sanitizer options must be an object");
    }
    let sanitizer = member(options, "sanitizer");
    if sanitizer.is_undefined() || sanitizer.is_null() {
        return SanitizerConfig::default();
    }
    SanitizerConfig::parse(&sanitizer)
}

fn bind_instance(this: Value, args: Vec<Value>) -> Value {
    let instance = if this.is_object() && !this.is_array() {
        this
    } else {
        let value = Value::object(HashMap::new());
        w3cos_core::class::set_prototype_of(&value, &sanitizer_class().get_property("prototype"));
        value
    };
    let config = SanitizerConfig::parse(&args.first().cloned().unwrap_or(Value::Undefined));
    install_config(&instance, config);
    instance
}

fn prototype_method(generation: u32, body: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    realm_function(generation, body)
}

pub fn sanitizer_class() -> Value {
    SANITIZER_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, bind_instance);
        class.set_property("name", Value::string("Sanitizer"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property(
            "get",
            prototype_method(generation, |this, _| config_snapshot(&this).to_js()),
        );
        prototype.set_property(
            "sanitize",
            prototype_method(generation, |this, args| {
                let source = args
                    .first()
                    .cloned()
                    .unwrap_or(Value::Undefined)
                    .to_js_string();
                let fragment = crate::jsdom::sanitized_fragment_value(&source);
                if let Some(id) = crate::jsdom::node_id_of(&fragment) {
                    apply_config(id, &config_snapshot(&this));
                }
                fragment
            }),
        );
        prototype.set_property(
            "sanitizeFor",
            prototype_method(generation, |this, args| {
                let tag_name = args
                    .first()
                    .cloned()
                    .unwrap_or(Value::Undefined)
                    .to_js_string();
                let source = args
                    .get(1)
                    .cloned()
                    .unwrap_or(Value::Undefined)
                    .to_js_string();
                let element = crate::jsdom::sanitized_element_value(&tag_name, &source);
                if let Some(id) = crate::jsdom::node_id_of(&element) {
                    apply_config(id, &config_snapshot(&this));
                }
                element
            }),
        );
        prototype.set_property(
            "allowElement",
            prototype_method(generation, |this, args| {
                let rule = parse_element_rule(&args.first().cloned().unwrap_or(Value::Undefined));
                with_config_mut(&this, |config| {
                    config
                        .replace_with_children
                        .retain(|entry| entry != &rule.name);
                    if let Some(elements) = &mut config.elements {
                        if let Some(existing) =
                            elements.iter_mut().find(|entry| entry.name == rule.name)
                        {
                            *existing = rule;
                        } else {
                            elements.push(rule);
                        }
                        config.remove_elements = None;
                        return;
                    }
                    if let Some(removed) = &mut config.remove_elements {
                        if rule.attributes.is_some() || rule.remove_attributes.is_some() {
                            return;
                        }
                        removed.retain(|entry| entry != &rule.name);
                        return;
                    }
                    config.elements = Some(vec![rule]);
                });
                Value::Undefined
            }),
        );
        prototype.set_property(
            "removeElement",
            prototype_method(generation, |this, args| {
                let name = parse_name_key(&args.first().cloned().unwrap_or(Value::Undefined), true);
                with_config_mut(&this, |config| {
                    config.replace_with_children.retain(|entry| entry != &name);
                    if let Some(elements) = &mut config.elements {
                        elements.retain(|entry| entry.name != name);
                        return;
                    }
                    let removed = config.remove_elements.get_or_insert_with(Vec::new);
                    if !removed.iter().any(|entry| entry == &name) {
                        removed.push(name);
                    }
                });
                Value::Undefined
            }),
        );
        prototype.set_property(
            "replaceElementWithChildren",
            prototype_method(generation, |this, args| {
                let name = parse_name_key(&args.first().cloned().unwrap_or(Value::Undefined), true);
                with_config_mut(&this, |config| {
                    if let Some(elements) = &mut config.elements {
                        elements.retain(|entry| entry.name != name);
                    }
                    if let Some(removed) = &mut config.remove_elements {
                        removed.retain(|entry| entry != &name);
                    }
                    if !config
                        .replace_with_children
                        .iter()
                        .any(|entry| entry == &name)
                    {
                        config.replace_with_children.push(name);
                    }
                });
                Value::Undefined
            }),
        );
        prototype.set_property(
            "allowAttribute",
            prototype_method(generation, |this, args| {
                let name =
                    parse_name_key(&args.first().cloned().unwrap_or(Value::Undefined), false);
                with_config_mut(&this, |config| {
                    if let Some(attributes) = &mut config.attributes {
                        if !attributes.iter().any(|entry| entry == &name) {
                            attributes.push(name);
                        }
                        config.remove_attributes = None;
                        return;
                    }
                    if let Some(removed) = &mut config.remove_attributes {
                        removed.retain(|entry| entry != &name);
                        return;
                    }
                    config.attributes = Some(vec![name]);
                });
                Value::Undefined
            }),
        );
        prototype.set_property(
            "removeAttribute",
            prototype_method(generation, |this, args| {
                let name =
                    parse_name_key(&args.first().cloned().unwrap_or(Value::Undefined), false);
                with_config_mut(&this, |config| {
                    if let Some(attributes) = &mut config.attributes {
                        attributes.retain(|entry| entry != &name);
                        return;
                    }
                    let removed = config.remove_attributes.get_or_insert_with(Vec::new);
                    if !removed.iter().any(|entry| entry == &name) {
                        removed.push(name);
                    }
                });
                Value::Undefined
            }),
        );
        prototype.set_property(
            "setComments",
            prototype_method(generation, |this, args| {
                let allow = args.first().cloned().unwrap_or(Value::Undefined).to_bool();
                with_config_mut(&this, |config| config.comments = allow);
                Value::Undefined
            }),
        );
        prototype.set_property(
            "setDataAttributes",
            prototype_method(generation, |this, args| {
                let allow = args.first().cloned().unwrap_or(Value::Undefined).to_bool();
                with_config_mut(&this, |config| config.data_attributes = Some(allow));
                Value::Undefined
            }),
        );
        prototype.set_property(
            "removeUnsafe",
            prototype_method(generation, |this, _| {
                with_config_mut(&this, SanitizerConfig::remove_unsafe);
                Value::Undefined
            }),
        );
        for member in ["allowProcessingInstruction", "removeProcessingInstruction"] {
            prototype.set_property(
                member,
                prototype_method(generation, |_, _| Value::Undefined),
            );
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn reset_realm() {
    SANITIZER_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    CONFIGS.with(|configs| configs.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
    }

    fn window() -> Value {
        crate::jsdom::window_value()
    }

    fn document() -> Value {
        window().get_property("document")
    }

    fn create_host() -> Value {
        document().call_method("createElement", vec![Value::string("div")])
    }

    fn object(entries: &[(&str, Value)]) -> Value {
        Value::object(
            entries
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        )
    }

    fn strings(names: &[&str]) -> Value {
        Value::array(names.iter().map(|name| Value::string(name)).collect())
    }

    fn set_html(host: &Value, html: &str, sanitizer: Value) {
        host.call_method(
            "setHTML",
            vec![Value::string(html), object(&[("sanitizer", sanitizer)])],
        );
    }

    fn query(host: &Value, selector: &str) -> Value {
        host.call_method("querySelector", vec![Value::string(selector)])
    }

    fn attr(node: &Value, name: &str) -> Value {
        node.call_method("getAttribute", vec![Value::string(name)])
    }

    fn thrown_name(run: impl FnOnce() -> Value) -> String {
        match w3cos_core::catch_js(run) {
            Err(error) => error.get_property("name").to_js_string(),
            Ok(value) => panic!("expected TypeError, got {value:?}"),
        }
    }

    fn inner_html(host: &Value) -> String {
        host.get_property("innerHTML").to_js_string()
    }

    #[test]
    fn sanitizer_removes_active_content_and_unsafe_attributes() {
        setup();
        let sanitizer = w3cos_core::class::construct(&sanitizer_class(), vec![]);
        let element = sanitizer.call_method(
            "sanitizeFor",
            vec![
                Value::string("div"),
                Value::string(
                    "<script>alert(1)</script><a onclick='bad()' href='javascript:bad()'>ok</a>",
                ),
            ],
        );
        assert!(w3cos_core::class::instance_of(
            &sanitizer,
            &sanitizer_class()
        ));
        assert!(query(&element, "script").is_null());
        let anchor = query(&element, "a");
        assert!(attr(&anchor, "onclick").is_null());
        assert!(attr(&anchor, "href").is_null());
        assert_eq!(anchor.get_property("textContent"), Value::string("ok"));

        element.call_method(
            "setHTML",
            vec![Value::string("<img src='x' onerror='bad()'><b>safe</b>")],
        );
        let image = query(&element, "img");
        assert!(attr(&image, "onerror").is_null());
        assert_eq!(
            query(&element, "b").get_property("textContent"),
            Value::string("safe")
        );

        let parsed = window().get_property("Document").call_method(
            "parseHTML",
            vec![Value::string(
                "<main><script>bad()</script><p onclick='bad()'>parsed</p></main>",
            )],
        );
        assert!(query(&parsed, "script").is_null());
        assert!(attr(&query(&parsed, "p"), "onclick").is_null());
    }

    #[test]
    fn sanitizer_configuration_and_fragment_methods_are_realm_owned() {
        setup();
        let old_class = sanitizer_class();
        let sanitizer = w3cos_core::class::construct(
            &old_class,
            vec![object(&[("comments", Value::Bool(false))])],
        );
        assert!(sanitizer.call_method("get", vec![]).is_object());

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        assert!(!old_class.strict_eq(&sanitizer_class()));
        assert!(old_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(sanitizer.call_method("get", vec![]).is_undefined());
        assert!(sanitizer.call_method("sanitize", vec![]).is_undefined());
        assert!(sanitizer.call_method("sanitizeFor", vec![]).is_undefined());
        assert!(
            w3cos_core::class::construct(&sanitizer_class(), vec![])
                .call_method(
                    "sanitizeFor",
                    vec![Value::string("div"), Value::string("<b>current</b>")],
                )
                .is_object()
        );
        reset_realm();
    }

    #[test]
    fn elements_allowlist_unwraps_unlisted_tags_and_honors_object_entries() {
        setup();
        let host = create_host();
        let sanitizer = object(&[(
            "elements",
            Value::array(vec![
                Value::string("p"),
                object(&[
                    ("name", Value::string("span")),
                    ("attributes", strings(&["class"])),
                ]),
            ]),
        )]);
        set_html(
            &host,
            "<p>keep<b>unwrap</b></p><span class='ok' title='no'>s</span><div>x</div>",
            sanitizer,
        );
        assert!(!query(&host, "p").is_null());
        assert!(query(&host, "b").is_null());
        assert_eq!(
            query(&host, "p").get_property("textContent"),
            Value::string("keepunwrap")
        );
        let span = query(&host, "span");
        assert_eq!(attr(&span, "class"), Value::string("ok"));
        assert!(attr(&span, "title").is_null());
        assert!(query(&host, "div").is_null());
        assert!(inner_html(&host).contains("x"));
    }

    #[test]
    fn remove_elements_drops_the_subtree() {
        setup();
        let host = create_host();
        set_html(
            &host,
            "<p>keep</p><div><span>gone</span></div>",
            object(&[("removeElements", strings(&["div"]))]),
        );
        assert_eq!(
            query(&host, "p").get_property("textContent"),
            Value::string("keep")
        );
        assert!(query(&host, "div").is_null());
        assert!(query(&host, "span").is_null());
        assert!(!inner_html(&host).contains("gone"));
    }

    #[test]
    fn replace_with_children_keeps_sanitized_descendants() {
        setup();
        let host = create_host();
        set_html(
            &host,
            "<p>a<b>bold</b>c</p>",
            object(&[("replaceWithChildrenElements", strings(&["b"]))]),
        );
        assert!(query(&host, "b").is_null());
        assert_eq!(
            query(&host, "p").get_property("textContent"),
            Value::string("aboldc")
        );
    }

    #[test]
    fn attributes_allowlist_remove_list_and_per_element_overrides() {
        setup();
        let host = create_host();
        set_html(
            &host,
            "<p id='keep' class='drop' title='no'></p><a id='a' href='https://example.test' class='x'></a>",
            object(&[
                (
                    "elements",
                    Value::array(vec![
                        object(&[
                            ("name", Value::string("p")),
                            ("removeAttributes", strings(&["class"])),
                        ]),
                        object(&[
                            ("name", Value::string("a")),
                            ("attributes", strings(&["href"])),
                        ]),
                    ]),
                ),
                ("attributes", strings(&["id", "class", "href"])),
            ]),
        );
        let paragraph = query(&host, "p");
        assert_eq!(attr(&paragraph, "id"), Value::string("keep"));
        assert!(attr(&paragraph, "class").is_null());
        assert!(attr(&paragraph, "title").is_null());
        let anchor = query(&host, "a");
        assert_eq!(attr(&anchor, "href"), Value::string("https://example.test"));
        assert!(attr(&anchor, "id").is_null());
        assert!(attr(&anchor, "class").is_null());

        let blocked = create_host();
        set_html(
            &blocked,
            "<p id='x' class='y'></p>",
            object(&[("removeAttributes", strings(&["id"]))]),
        );
        assert!(attr(&query(&blocked, "p"), "id").is_null());
        assert_eq!(attr(&query(&blocked, "p"), "class"), Value::string("y"));
    }

    #[test]
    fn data_attributes_and_comments_follow_the_configured_booleans() {
        setup();
        let with_data = create_host();
        set_html(
            &with_data,
            "<p id='p' data-x='1'></p><!--keep-->",
            object(&[
                ("elements", strings(&["p"])),
                ("attributes", strings(&["id"])),
                ("dataAttributes", Value::Bool(true)),
                ("comments", Value::Bool(true)),
            ]),
        );
        assert_eq!(attr(&query(&with_data, "p"), "data-x"), Value::string("1"));
        assert!(inner_html(&with_data).contains("<!--keep-->"));

        let without_data = create_host();
        set_html(
            &without_data,
            "<p id='p' data-x='1'></p><!--gone-->",
            object(&[
                ("attributes", strings(&["id"])),
                ("dataAttributes", Value::Bool(false)),
                ("comments", Value::Bool(false)),
            ]),
        );
        assert_eq!(attr(&query(&without_data, "p"), "id"), Value::string("p"));
        assert!(attr(&query(&without_data, "p"), "data-x").is_null());
        assert!(!inner_html(&without_data).contains("<!--"));
    }

    #[test]
    fn conflicting_allow_and_remove_lists_throw_type_error() {
        setup();
        assert_eq!(
            thrown_name(|| {
                w3cos_core::class::construct(
                    &sanitizer_class(),
                    vec![object(&[
                        ("elements", strings(&["p"])),
                        ("removeElements", strings(&["div"])),
                    ])],
                )
            }),
            "TypeError"
        );
        assert_eq!(
            thrown_name(|| {
                w3cos_core::class::construct(
                    &sanitizer_class(),
                    vec![object(&[
                        ("attributes", strings(&["id"])),
                        ("removeAttributes", strings(&["class"])),
                    ])],
                )
            }),
            "TypeError"
        );
        assert_eq!(
            thrown_name(|| {
                w3cos_core::class::construct(
                    &sanitizer_class(),
                    vec![object(&[(
                        "elements",
                        Value::array(vec![object(&[
                            ("name", Value::string("p")),
                            ("attributes", strings(&["id"])),
                            ("removeAttributes", strings(&["class"])),
                        ])]),
                    )])],
                )
            }),
            "TypeError"
        );
    }

    #[test]
    fn safe_sinks_ignore_attempts_to_allow_script_onclick_and_javascript_urls() {
        setup();
        let sanitizer = w3cos_core::class::construct(
            &sanitizer_class(),
            vec![object(&[
                ("elements", strings(&["script", "p", "a"])),
                ("attributes", strings(&["onclick", "href", "id"])),
            ])],
        );
        let host = create_host();
        set_html(
            &host,
            "<script>bad()</script><p id='ok' onclick='bad()'><a href='javascript:bad()'>x</a></p>",
            sanitizer.clone(),
        );
        assert!(query(&host, "script").is_null());
        assert!(attr(&query(&host, "p"), "onclick").is_null());
        assert!(attr(&query(&host, "a"), "href").is_null());
        assert_eq!(attr(&query(&host, "p"), "id"), Value::string("ok"));

        let parsed = window().get_property("Document").call_method(
            "parseHTML",
            vec![
                Value::string(
                    "<main><script>bad()</script><p onclick='bad()'><a href='javascript:bad()'>x</a></p></main>",
                ),
                object(&[("sanitizer", sanitizer)]),
            ],
        );
        assert!(query(&parsed, "script").is_null());
        assert!(attr(&query(&parsed, "p"), "onclick").is_null());
        assert!(attr(&query(&parsed, "a"), "href").is_null());
    }

    #[test]
    fn get_returns_normalized_snapshot_and_set_html_accepts_config_dictionaries() {
        setup();
        let sanitizer = w3cos_core::class::construct(
            &sanitizer_class(),
            vec![object(&[
                ("elements", strings(&["P", "SPAN"])),
                ("comments", Value::Bool(true)),
                ("dataAttributes", Value::Bool(true)),
            ])],
        );
        sanitizer.call_method("allowElement", vec![Value::string("a")]);
        sanitizer.call_method("setComments", vec![Value::Bool(false)]);
        let snapshot = sanitizer.call_method("get", vec![]);
        let names: Vec<String> = snapshot
            .get_property("elements")
            .iter()
            .map(|item| {
                if item.is_string() {
                    item.to_js_string()
                } else {
                    item.get_property("name").to_js_string()
                }
            })
            .collect();
        assert!(names.contains(&"p".to_string()));
        assert!(names.contains(&"span".to_string()));
        assert!(names.contains(&"a".to_string()));
        assert_eq!(snapshot.get_property("comments"), Value::Bool(false));
        assert_eq!(snapshot.get_property("dataAttributes"), Value::Bool(true));

        let host = create_host();
        set_html(
            &host,
            "<p>keep</p><div>unwrap</div>",
            object(&[("elements", strings(&["p"]))]),
        );
        assert_eq!(
            query(&host, "p").get_property("textContent"),
            Value::string("keep")
        );
        assert!(query(&host, "div").is_null());

        let parsed = window().get_property("Document").call_method(
            "parseHTML",
            vec![
                Value::string("<main><p>parsed</p><section>no</section></main>"),
                object(&[("sanitizer", object(&[("elements", strings(&["p"]))]))]),
            ],
        );
        assert_eq!(
            query(&parsed, "p").get_property("textContent"),
            Value::string("parsed")
        );
        assert!(query(&parsed, "section").is_null());
        assert!(query(&parsed, "main").is_null());
    }
}
