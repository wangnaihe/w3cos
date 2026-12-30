//! Runtime support for JavaScript classes in the ESM compile pipeline.
//!
//! A JS class is a *callable object*: a `Value::Object` whose `JsObject` has a
//! call slot (see `Value::callable`). The generated code stores the raw
//! constructor under the `"__w3cos_ctor"` key and the prototype object under
//! `"prototype"`. These helpers implement construction, `instanceof`, and
//! `super` semantics on top of that representation.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::Value;
use crate::object::PrivateElement;

static NEXT_PRIVATE_BRAND: AtomicU64 = AtomicU64::new(1);

/// Builds the shared runtime representation used by both generated AOT code
/// and W3VM class instructions.
pub fn create_class(constructor: &Value, super_class: Option<&Value>) -> Value {
    create_class_with_initializer(constructor, super_class, &Value::Undefined)
}

/// Builds a class with a separate instance-field initializer closure.
///
/// Base initializers run immediately before the user constructor. Derived
/// initializers are queued privately on the instance and run when that
/// class's `super(...)` call returns. A stack preserves the ECMAScript order
/// across multiple inheritance levels without exposing backend-specific
/// scheduling to AOT code or W3VM.
pub fn create_class_with_initializer(
    constructor: &Value,
    super_class: Option<&Value>,
    initializer: &Value,
) -> Value {
    let brand_id = NEXT_PRIVATE_BRAND.fetch_add(1, Ordering::Relaxed);
    let class_cell = Rc::new(RefCell::new(Value::Undefined));
    let prototype = Value::object(HashMap::new());
    if let Some(parent) = super_class {
        set_prototype_of(&prototype, &parent.get_property("prototype"));
    }

    let raw_constructor = if constructor.is_undefined() {
        if let Some(parent) = super_class {
            let parent = parent.clone();
            Value::function(move |this_value, arguments| {
                super_ctor(&this_value, &parent, arguments);
                this_value
            })
        } else {
            Value::function(|this_value, _| this_value)
        }
    } else {
        constructor.clone()
    };
    let raw_constructor = if super_class.is_some() {
        let user_constructor = raw_constructor;
        let initializer = initializer.clone();
        let class_cell = class_cell.clone();
        Value::function(move |this_value, arguments| {
            queue_class_initializer(
                &this_value,
                brand_id,
                class_cell.borrow().clone(),
                initializer.clone(),
            );
            user_constructor.call(this_value, arguments)
        })
    } else {
        let user_constructor = raw_constructor;
        let initializer = initializer.clone();
        let class_cell = class_cell.clone();
        Value::function(move |this_value, arguments| {
            install_private_brand(&this_value, brand_id);
            if !initializer.is_undefined() {
                initializer.call(this_value.clone(), vec![class_cell.borrow().clone()]);
            }
            user_constructor.call(this_value, arguments)
        })
    };
    let call_constructor = raw_constructor.clone();
    let instance_prototype = prototype.clone();
    let class = Value::callable(HashMap::new(), move |_this, arguments| {
        let instance = Value::object(HashMap::new());
        set_prototype_of(&instance, &instance_prototype);
        let result = call_constructor.call(instance.clone(), arguments);
        if result.is_object() && !result.strict_eq(&instance) {
            return result;
        }
        construct_replacement(&instance).unwrap_or(instance)
    });
    prototype.set_property("constructor", class.clone());
    let prototype_for_marks = prototype.clone();
    class.set_property("prototype", prototype);
    class.set_property("__w3cos_ctor", raw_constructor);
    // `C.prototype` and `C.prototype.constructor` are non-enumerable
    // (ClassDefinitionEvaluation); the internal ctor slot is never visible.
    if let Some(object) = prototype_for_marks.as_object() {
        object.borrow_mut().mark_non_enumerable("constructor");
    }
    if let Some(object) = class.as_object() {
        let mut object = object.borrow_mut();
        object.mark_non_enumerable("prototype");
        object.mark_non_enumerable("__w3cos_ctor");
    }
    if let Some(parent) = super_class {
        set_prototype_of(&class, parent);
    }
    if let Some(object) = class.as_object() {
        let mut object = object.borrow_mut();
        object.ensure_rare().class_brand = std::num::NonZeroU64::new(brand_id);
        object.add_private_brand(brand_id);
        object.refresh_heap_accounting();
    }
    *class_cell.borrow_mut() = class.clone();
    class
}

static FAST_CONSTRUCT: OnceLock<fn(&Value, &[Value]) -> Option<Value>> = OnceLock::new();

/// Runtime hook for constructors that can reuse an instance (`new Event`).
/// The first registration wins. Returning `None` keeps the ordinary path.
pub fn install_fast_construct(hook: fn(&Value, &[Value]) -> Option<Value>) {
    let _ = FAST_CONSTRUCT.set(hook);
}

/// `new X(...)` — invoke the class object's call slot.
///
/// Plain `Value::Function` callees are treated as classic constructor
/// functions: a fresh object becomes `this` and is returned unless the
/// function itself returns an object. Anything else yields `Undefined`
/// (JS would throw a TypeError; the runtime stays total).
pub fn construct(class_value: &Value, args: Vec<Value>) -> Value {
    if let Some(hook) = FAST_CONSTRUCT.get()
        && let Some(value) = hook(class_value, &args)
    {
        return value;
    }
    construct_slow(class_value, args)
}

/// `new X(...)` with borrowed arguments. The fast hook sees the slice; the
/// ordinary path copies only when it has to call a host constructor.
pub fn construct_slice(class_value: &Value, args: &[Value]) -> Value {
    if let Some(hook) = FAST_CONSTRUCT.get()
        && let Some(value) = hook(class_value, args)
    {
        return value;
    }
    construct_slow(class_value, args.to_vec())
}

thread_local! {
    /// [[Construct]] in flight for an AOT function: (code entry address,
    /// new.target). The callee's `NewTarget` instruction, which lowering
    /// places before any other code of the function, takes it when its own
    /// code entry matches; every other function observes undefined.
    static PENDING_NEW_TARGET: std::cell::RefCell<Option<(usize, Value)>> =
        const { std::cell::RefCell::new(None) };
}

/// `new.target` for the AOT function whose factory address is `factory`.
pub fn take_new_target(factory: usize) -> Value {
    PENDING_NEW_TARGET.with(|pending| {
        let mut pending = pending.borrow_mut();
        match pending.as_ref() {
            Some((entry, _)) if *entry == factory => pending
                .take()
                .map_or(Value::Undefined, |(_, target)| target),
            _ => Value::Undefined,
        }
    })
}

struct RestoreNewTarget(Option<Option<(usize, Value)>>);

impl Drop for RestoreNewTarget {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            PENDING_NEW_TARGET.with(|pending| *pending.borrow_mut() = previous);
        }
    }
}

fn construct_slow(class_value: &Value, args: Vec<Value>) -> Value {
    if crate::builtins::is_string_constructor(class_value) {
        return crate::builtins::string_wrapper(&args);
    }
    if class_value.as_object().is_some() {
        return class_value.call(Value::Undefined, args);
    }
    if let Some(function) = class_value.as_function() {
        let instance = Value::object(HashMap::new());
        let mut prototype = class_value.get_property("prototype");
        if prototype.is_undefined() {
            // Ordinary functions own a `prototype` whose `constructor` points
            // back at them; materialize it on first `new` instead of per closure.
            prototype = Value::object(HashMap::new());
            crate::builtins::define_builtin(&prototype, "constructor", class_value.clone());
            class_value.set_property("prototype", prototype.clone());
        }
        if prototype.is_object() {
            set_prototype_of(&instance, &prototype);
        }
        let _restore = function.aot_factory_address().map(|entry| {
            RestoreNewTarget(Some(
                PENDING_NEW_TARGET
                    .with(|pending| pending.replace(Some((entry, class_value.clone())))),
            ))
        });
        let result = function.call(instance.clone(), args);
        if result.is_object() || result.is_array() || result.is_function() {
            return result;
        }
        return instance;
    }
    Value::Undefined
}

/// `obj instanceof X` — walk `obj`'s prototype chain looking for identity
/// with `X.prototype`.
pub fn instance_of(obj: &Value, class_value: &Value) -> bool {
    if crate::binary::typed_array_instance_of(obj, class_value) {
        return true;
    }
    // Runtime promises carry no prototype object: recognise the `Promise`
    // global by its marker.
    if crate::promise::status(obj).is_some()
        && class_value.get_property("__w3cos_promise_class").to_bool()
    {
        return true;
    }
    // Ordinary JavaScript closures are represented by `Value::Function`, not
    // `JsObject`, so they do not participate in the object prototype walk
    // below.  They are nevertheless Function instances in JavaScript.  Keep
    // the recognition tied to the intrinsic constructor's self-referential
    // prototype shape rather than accepting any callable named `Function`.
    let prototype = class_value.get_property("prototype");
    let is_function_constructor = class_value.is_function()
        && class_value.get_property("name").to_js_string() == "Function"
        && prototype.get_property("constructor") == *class_value;
    if is_function_constructor && obj.is_callable() {
        return true;
    }
    let Some(target) = prototype.as_object() else {
        return false;
    };
    let Some(object) = obj.as_object() else {
        return false;
    };
    let mut current = object.borrow().get_prototype_of();
    loop {
        let Some(object) = current.as_object() else {
            return false;
        };
        if object.ptr_eq(&target) {
            return true;
        }
        current = object.borrow().get_prototype_of();
    }
}

/// `super(...)` inside a derived constructor: run the parent class's raw
/// constructor (stored under `"__w3cos_ctor"`) on the already-allocated
/// `this`. Returns `this` so the call is usable in expression position.
/// Hidden marker on compiled `function` declarations (see
/// `builtins::named_constructor_function`).
pub const FUNCTION_CONSTRUCTOR_MARKER: &str = "__w3cos_function_ctor";

pub fn super_ctor(this: &Value, parent_class: &Value, args: Vec<Value>) -> Value {
    let ctor = parent_class.get_property("__w3cos_ctor");
    let result = if ctor.is_callable() {
        ctor.call(this.clone(), args)
    } else if parent_class.is_ordinary_constructor_function() {
        // `class X extends F` with an ES5 constructor `function F() {...}`:
        // F's body initializes the already-allocated instance (its
        // prototype chain includes F.prototype, so `this instanceof F`
        // guards hold).
        parent_class.call(this.clone(), args)
    } else {
        Value::Undefined
    };
    // A parent constructor that returns an object makes that object the
    // derived `this` (and the result of `new`), as in ECMAScript.
    let receiver = match construct_replacement(this) {
        Some(replacement) => replacement,
        None if is_constructed_object(&result) && !result.strict_eq(this) => {
            set_construct_replacement(this, &result);
            result
        }
        None => this.clone(),
    };
    run_pending_class_initializer(this, &receiver);
    receiver
}

fn is_constructed_object(value: &Value) -> bool {
    value.is_object() || value.is_array() || value.is_function()
}

/// The object a base constructor substituted for `instance`, if any.
pub(crate) fn construct_replacement(instance: &Value) -> Option<Value> {
    instance.as_object().and_then(|object| {
        object
            .borrow()
            .rare
            .as_ref()
            .and_then(|rare| rare.cold()?.construct_replacement.clone())
    })
}

fn set_construct_replacement(instance: &Value, replacement: &Value) {
    if let Some(object) = instance.as_object() {
        let mut object = object.borrow_mut();
        object.ensure_rare().cold_mut().construct_replacement = Some(replacement.clone());
        object.refresh_heap_accounting();
    }
}

fn queue_class_initializer(this: &Value, brand: u64, class: Value, initializer: Value) {
    if let Some(object) = this.as_object() {
        let mut object = object.borrow_mut();
        object
            .ensure_rare()
            .cold_mut()
            .pending_class_initializers
            .push((brand, class, initializer));
        object.refresh_heap_accounting();
    }
}

fn run_pending_class_initializer(this: &Value, receiver: &Value) {
    let pending = this.as_object().and_then(|object| {
        object
            .borrow_mut()
            .rare
            .as_mut()
            .and_then(|rare| rare.cold.as_mut()?.pending_class_initializers.pop())
    });
    if let Some((brand, class, initializer)) = pending {
        if let Some(object) = this.as_object() {
            object.borrow_mut().release_construction_state();
        }
        install_private_brand(receiver, brand);
        if !initializer.is_undefined() {
            initializer.call(receiver.clone(), vec![class]);
        }
    }
}

fn install_private_brand(receiver: &Value, brand: u64) {
    if let Some(object) = receiver.as_object() {
        let mut object = object.borrow_mut();
        object.add_private_brand(brand);
        object.refresh_heap_accounting();
    }
}

fn brand_id(brand: &Value) -> Option<u64> {
    brand.as_object().and_then(|object| {
        object
            .borrow()
            .rare
            .as_ref()
            .and_then(|rare| rare.class_brand)
            .map(std::num::NonZeroU64::get)
    })
}

fn require_private_brand(receiver: &Value, brand: &Value, name: &str) -> u64 {
    let Some(brand_id) = brand_id(brand) else {
        private_brand_error(name)
    };
    let has_brand = receiver
        .as_object()
        .is_some_and(|object| object.borrow().has_private_brand(brand_id));
    if !has_brand {
        private_brand_error(name);
    }
    brand_id
}

fn private_brand_error(name: &str) -> ! {
    crate::throw_value(crate::error_instance(
        "TypeError",
        vec![Value::string(&format!(
            "Cannot access private member #{name} on an object whose class did not declare it"
        ))],
    ))
}

/// Installs a private field in an object's unobservable internal slot table.
pub fn define_private_field(receiver: &Value, brand: &Value, name: &str, value: Value) {
    let brand_id = require_private_brand(receiver, brand, name);
    if let Some(object) = receiver.as_object() {
        let mut object = object.borrow_mut();
        object
            .ensure_rare()
            .cold_mut()
            .private_elements
            .insert((brand_id, name.to_string()), PrivateElement::Field(value));
        object.refresh_heap_accounting();
    }
}

/// Installs a shared private method on the class brand object.
pub fn define_private_method(brand: &Value, name: &str, method: Value) {
    let brand_id = require_private_brand(brand, brand, name);
    if let Some(object) = brand.as_object() {
        let mut object = object.borrow_mut();
        object
            .ensure_rare()
            .cold_mut()
            .private_elements
            .insert((brand_id, name.to_string()), PrivateElement::Method(method));
        object.refresh_heap_accounting();
    }
}

/// Installs or completes a shared private accessor pair.
pub fn define_private_accessor(
    brand: &Value,
    name: &str,
    getter: Option<Value>,
    setter: Option<Value>,
) {
    let brand_id = require_private_brand(brand, brand, name);
    if let Some(object) = brand.as_object() {
        let mut object = object.borrow_mut();
        let cold = object.ensure_rare().cold_mut();
        let key = (brand_id, name.to_string());
        let (old_getter, old_setter) = match cold.private_elements.remove(&key) {
            Some(PrivateElement::Accessor { getter, setter }) => (getter, setter),
            _ => (None, None),
        };
        cold.private_elements.insert(
            key,
            PrivateElement::Accessor {
                getter: getter.or(old_getter),
                setter: setter.or(old_setter),
            },
        );
        object.refresh_heap_accounting();
    }
}

fn private_element(receiver: &Value, brand: &Value, brand_id: u64, name: &str) -> PrivateElement {
    let key = (brand_id, name.to_string());
    if let Some(object) = receiver.as_object() {
        if let Some(element) = object
            .borrow()
            .rare
            .as_ref()
            .and_then(|rare| rare.cold())
            .and_then(|cold| cold.private_elements.get(&key))
        {
            return element.clone();
        }
    }
    if let Some(object) = brand.as_object() {
        if let Some(element) = object
            .borrow()
            .rare
            .as_ref()
            .and_then(|rare| rare.cold())
            .and_then(|cold| cold.private_elements.get(&key))
        {
            return element.clone();
        }
    }
    private_brand_error(name)
}

pub fn get_private(receiver: &Value, brand: &Value, name: &str) -> Value {
    let brand_id = require_private_brand(receiver, brand, name);
    match private_element(receiver, brand, brand_id, name) {
        PrivateElement::Field(value) | PrivateElement::Method(value) => value,
        PrivateElement::Accessor {
            getter: Some(getter),
            ..
        } => getter.call(receiver.clone(), Vec::new()),
        PrivateElement::Accessor { getter: None, .. } => private_brand_error(name),
    }
}

pub fn set_private(receiver: &Value, brand: &Value, name: &str, value: Value) -> Value {
    let brand_id = require_private_brand(receiver, brand, name);
    let key = (brand_id, name.to_string());
    if let Some(object) = receiver.as_object() {
        let is_field = matches!(
            object
                .borrow()
                .rare
                .as_ref()
                .and_then(|rare| rare.cold())
                .and_then(|cold| cold.private_elements.get(&key)),
            Some(PrivateElement::Field(_))
        );
        if is_field {
            let mut object = object.borrow_mut();
            object
                .ensure_rare()
                .cold_mut()
                .private_elements
                .insert(key, PrivateElement::Field(value.clone()));
            object.refresh_heap_accounting();
            return value;
        }
    }
    match private_element(receiver, brand, brand_id, name) {
        PrivateElement::Accessor {
            setter: Some(setter),
            ..
        } => {
            setter.call(receiver.clone(), vec![value.clone()]);
            value
        }
        _ => private_brand_error(name),
    }
}

pub fn has_private(receiver: &Value, brand: &Value) -> bool {
    let Some(brand_id) = brand_id(brand) else {
        return false;
    };
    receiver
        .as_object()
        .is_some_and(|object| object.borrow().has_private_brand(brand_id))
}

/// `super.method(...)` in an instance method: look up `name` on the parent
/// class's prototype chain and invoke it with the *current* receiver.
/// A missing method is a no-op yielding `Undefined` (Monaco has optional
/// super methods; keep total).
pub fn super_method(this: &Value, parent_class: &Value, name: &str, args: Vec<Value>) -> Value {
    let prototype = parent_class.get_property("prototype");
    let method = get_with_receiver(&prototype, this, name);
    if method.is_undefined() {
        return Value::Undefined;
    }
    method.call(this.clone(), args)
}

/// `super.prop` (read, not a call) in an instance method: read through the
/// parent prototype chain, honoring the `__w3cos_getter_` convention with the
/// current receiver.
pub fn super_get(this: &Value, parent_class: &Value, name: &str) -> Value {
    let prototype = parent_class.get_property("prototype");
    get_with_receiver(&prototype, this, name)
}

/// `super.prop = value` in an instance method: begin setter lookup at the
/// parent prototype while preserving the current instance as receiver.
pub fn super_set(this: &Value, parent_class: &Value, name: &str, value: Value) -> Value {
    let prototype = parent_class.get_property("prototype");
    set_with_receiver(&prototype, this, name, value)
}

/// `super.method(...)` inside a static member: resolve from the parent class
/// object while preserving the derived class as the JavaScript receiver.
pub fn static_super_method(
    this: &Value,
    parent_class: &Value,
    name: &str,
    args: Vec<Value>,
) -> Value {
    let method = get_with_receiver(parent_class, this, name);
    if method.is_undefined() {
        return Value::Undefined;
    }
    method.call(this.clone(), args)
}

/// `super.prop` inside a static member, including inherited static getters.
pub fn static_super_get(this: &Value, parent_class: &Value, name: &str) -> Value {
    get_with_receiver(parent_class, this, name)
}

/// `super.prop = value` inside a static member: begin setter lookup at the
/// parent class object while preserving the derived class as receiver.
pub fn static_super_set(this: &Value, parent_class: &Value, name: &str, value: Value) -> Value {
    set_with_receiver(parent_class, this, name, value)
}

fn get_with_receiver(target: &Value, receiver: &Value, name: &str) -> Value {
    let Some(object) = target.as_object() else {
        return Value::Undefined;
    };
    let direct = object.borrow().get(name, receiver);
    if !direct.is_undefined() {
        return direct;
    }
    let getter = object
        .borrow()
        .get(&format!("__w3cos_getter_{name}"), receiver);
    getter.call(receiver.clone(), vec![])
}

fn set_with_receiver(target: &Value, receiver: &Value, name: &str, value: Value) -> Value {
    if let Some(object) = target.as_object() {
        let setter = object
            .borrow()
            .get(&format!("__w3cos_setter_{name}"), receiver);
        if !setter.is_undefined() {
            setter.call(receiver.clone(), vec![value.clone()]);
            return value;
        }
    }
    define_field(receiver, name, value.clone());
    value
}

/// Define an own data property directly, bypassing the setter convention.
/// Used for class field initializers and private-brand installation, which
/// in JS semantics use `[[Define]]` rather than `[[Set]]`.
pub fn define_field(this: &Value, key: &str, value: Value) {
    crate::intrinsics::bump_matches_shape_for_key(key);
    let dom_node = crate::intrinsics::dom_node_id(this);
    // Prototype objects are not DOM nodes. Object.assign, object spread, class
    // fields, and object-literal accessors all land here, so a watched method
    // or accessor must still move the shape epoch.
    if dom_node.is_some() || crate::value::dom_shape_observes_key(key) {
        crate::intrinsics::bump_dom_shape();
    }
    crate::intrinsics::note_watched_prototype_write(this);
    if let Some(object) = this.as_object() {
        object.borrow_mut().set_direct(key, value);
        // Keep the materialized wrapper alive until `pin_dom` upgrades the
        // cache entry. A fresh orphan is initially memoized weakly; dropping
        // `object` first would rebuild an empty wrapper and lose the field.
        if let Some(node) = dom_node {
            crate::intrinsics::pin_dom(node);
        }
    }
}

/// Set `obj`'s prototype link from generated code (`obj` must be an object).
pub fn set_prototype_of(obj: &Value, proto: &Value) {
    if crate::binary::set_typed_array_prototype(obj, proto) {
        return;
    }
    crate::intrinsics::bump_dom_shape();
    crate::intrinsics::bump_matches_shape();
    // A DOM node's own prototype change, or a new prototype that can supply
    // event methods or a get trap, invalidates cached builtin lookups.
    // Unrelated setPrototypeOf calls, such as element.style setup, do not.
    let dom_node = crate::intrinsics::dom_node_id(obj).is_some();
    if dom_node || prototype_may_override_event_method(proto) {
        crate::value::note_event_surface_prototype_change();
    }
    if let Some(object) = obj.as_object() {
        object.borrow_mut().set_prototype_of(proto);
        if let Some(node) = crate::intrinsics::dom_node_id(obj) {
            crate::intrinsics::pin_dom(node);
        }
    }
}

fn prototype_may_override_event_method(proto: &Value) -> bool {
    let mut current = proto.clone();
    for _ in 0..64 {
        let Some(object) = current.object_ref_raw() else {
            return false;
        };
        let object = object.borrow();
        // Any Proxy can answer get or getPrototypeOf with a trap. Walking it
        // would run authored code, including during lifecycle guards that must
        // stay trap-free. Treat the proxy as a possible override and stop.
        if object.is_proxy() || object.has_get_trap() {
            return true;
        }
        for key in ["addEventListener", "removeEventListener", "dispatchEvent"] {
            if object.own_getter(key).is_some() {
                return true;
            }
            if let Some(data) = object.own_data(key) {
                if !data.is_undefined() {
                    return true;
                }
            } else if object.has_own_property(key) {
                return true;
            }
        }
        let next = object.get_prototype_of();
        drop(object);
        if next.is_nullish() {
            return false;
        }
        current = next;
    }
    true
}

/// `Object.getPrototypeOf(obj)`: the object's prototype link, or `Null`
/// (matching JS for non-objects, which throw — kept total here).
pub fn get_prototype_of(obj: &Value) -> Value {
    if obj.as_array().is_some()
        && let Some(prototype) = crate::binary::typed_array_prototype(obj)
    {
        return prototype;
    }
    obj.as_object()
        .map(|object| object.borrow().get_prototype_of())
        .unwrap_or(Value::Null)
}

/// `Object.getOwnPropertyDescriptor(obj, key)`: a descriptor object for an
/// own property, or `Undefined` when absent (matching JS for data properties).
pub fn get_own_property_descriptor(obj: &Value, key: &str) -> Value {
    obj.as_object()
        .map(|object| object.borrow().get_own_property_descriptor(key))
        .unwrap_or(Value::Undefined)
}

/// `Object.defineProperty(obj, key, descriptor)`: define `key` from a
/// `{value}`/`{get}`/`{set}` descriptor (best-effort), returning `obj`.
pub fn define_property(obj: &Value, key: &str, descriptor: &Value) -> Value {
    if matches!(
        key,
        "dispatchEvent" | "addEventListener" | "removeEventListener"
    ) {
        crate::value::note_event_surface_key(key);
    }
    crate::intrinsics::bump_dom_shape();
    crate::intrinsics::bump_matches_shape_for_key(key);
    if let Some(object) = obj.as_object() {
        let proxy_define = {
            let object = object.borrow();
            object.proxy_handler().and_then(|handler| {
                handler
                    .define_property
                    .as_ref()
                    .map(|trap| (std::rc::Rc::clone(trap), object.target_value()))
            })
        };
        if let Some((trap, target)) = proxy_define {
            // A descriptor trap can read or redefine the proxy again.
            if !trap(&target, key, descriptor) {
                crate::throw_value(crate::value::type_error(
                    "Proxy defineProperty trap rejected the definition",
                ));
            }
        } else {
            object.borrow_mut().define_property(key, descriptor);
        }
        if let Some(node) = crate::intrinsics::dom_node_id(obj) {
            crate::intrinsics::pin_dom(node);
        }
    } else if let Some(function) = obj.as_function() {
        // Function objects (constructor statics such as
        // `EventEmitter.defaultMaxListeners`) take data and accessor
        // definitions too.
        let field = |name: &str| {
            descriptor
                .as_object()
                .filter(|desc| desc.borrow().properties.contains_key(name))
                .map(|_| descriptor.get_property(name))
        };
        let getter = field("get");
        let setter = field("set");
        if getter.is_some() || setter.is_some() {
            function.define_accessor(key, getter, setter);
        } else if let Some(value) = field("value") {
            function.remove_accessor(key);
            function.set_property(key, value);
        }
    }
    obj.clone()
}

/// `Object.defineProperty` as called from JS: a property the call creates
/// takes the spec default `enumerable: false` when the descriptor omits it
/// (e.g. `Object.defineProperty(exports, "__esModule", { value: true })`).
/// Internal callers keep [`define_property`]'s enumerable default.
pub fn define_property_from_js(obj: &Value, key: &str, descriptor: &Value) -> Value {
    let creates = obj.as_object().is_some_and(|object| {
        let object = object.borrow();
        object.proxy_handler().is_none() && !object.has_own_property(key)
    });
    let omits_enumerable = descriptor
        .as_object()
        .is_some_and(|desc| !desc.borrow().properties.contains_key("enumerable"));
    let result = define_property(obj, key, descriptor);
    if creates && omits_enumerable {
        if let Some(object) = obj.as_object() {
            object.borrow_mut().mark_non_enumerable(key);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    #[test]
    fn shared_class_builder_wires_constructor_prototype_and_inheritance() {
        let parent_ctor = Value::function(|this_value, arguments| {
            this_value.set_property(
                "value",
                arguments.first().cloned().unwrap_or(Value::Undefined),
            );
            this_value
        });
        let parent = create_class(&parent_ctor, None);
        parent.get_property("prototype").set_property(
            "read",
            Value::function(|this_value, _| this_value.get_property("value")),
        );

        let child = create_class(&Value::Undefined, Some(&parent));
        let instance = construct(&child, vec![Value::Number(7.0)]);
        assert_eq!(instance.call_method("read", Vec::new()), Value::Number(7.0));
        assert!(instance_of(&instance, &child));
        assert!(instance_of(&instance, &parent));
        assert!(
            child
                .get_property("prototype")
                .get_property("constructor")
                .strict_eq(&child)
        );
    }

    #[test]
    fn shared_initializer_scheduler_preserves_multilevel_field_order() {
        use std::cell::RefCell;

        let order = Rc::new(RefCell::new(Vec::new()));
        let a_field_order = Rc::clone(&order);
        let a_fields = Value::function(move |this_value, _| {
            a_field_order.borrow_mut().push("a-field");
            define_field(&this_value, "a", Value::Number(1.0));
            Value::Undefined
        });
        let a_ctor_order = Rc::clone(&order);
        let a_ctor = Value::function(move |this_value, _| {
            a_ctor_order.borrow_mut().push("a-ctor");
            this_value
        });
        let a = create_class_with_initializer(&a_ctor, None, &a_fields);

        let b_field_order = Rc::clone(&order);
        let b_fields = Value::function(move |this_value, _| {
            b_field_order.borrow_mut().push("b-field");
            define_field(&this_value, "b", Value::Number(2.0));
            Value::Undefined
        });
        let b_ctor_order = Rc::clone(&order);
        let a_for_b = a.clone();
        let b_ctor = Value::function(move |this_value, arguments| {
            super_ctor(&this_value, &a_for_b, arguments);
            b_ctor_order.borrow_mut().push("b-ctor");
            this_value
        });
        let b = create_class_with_initializer(&b_ctor, Some(&a), &b_fields);

        let c_field_order = Rc::clone(&order);
        let c_fields = Value::function(move |this_value, _| {
            c_field_order.borrow_mut().push("c-field");
            define_field(&this_value, "c", Value::Number(3.0));
            Value::Undefined
        });
        let c = create_class_with_initializer(&Value::Undefined, Some(&b), &c_fields);
        let instance = construct(&c, Vec::new());

        assert_eq!(
            *order.borrow(),
            vec!["a-field", "a-ctor", "b-field", "b-ctor", "c-field"]
        );
        assert_eq!(instance.get_property("a"), Value::Number(1.0));
        assert_eq!(instance.get_property("b"), Value::Number(2.0));
        assert_eq!(instance.get_property("c"), Value::Number(3.0));
    }

    #[test]
    fn static_super_access_preserves_the_derived_class_receiver() {
        let parent = create_class(&Value::Undefined, None);
        parent.set_property(
            "__w3cos_getter_label",
            Value::function(|this_value, _| this_value.get_property("marker")),
        );
        parent.set_property(
            "describe",
            Value::function(|this_value, _| {
                Value::from(format!(
                    "{}!",
                    this_value.get_property("marker").to_js_string()
                ))
            }),
        );
        let child = create_class(&Value::Undefined, Some(&parent));
        child.set_property("marker", Value::string("child"));

        assert_eq!(
            static_super_get(&child, &parent, "label"),
            Value::string("child")
        );
        assert_eq!(
            static_super_method(&child, &parent, "describe", Vec::new()),
            Value::string("child!")
        );
    }

    #[test]
    fn call_slot_makes_object_callable() {
        let class = Value::callable(HashMap::new(), |_this, args| {
            args.first().cloned().unwrap_or(Value::Undefined)
        });
        assert_eq!(
            class
                .call(Value::Undefined, vec![Value::Number(7.0)])
                .to_number(),
            7.0
        );
        // Objects without a call slot stay non-callable.
        let plain = Value::object(HashMap::new());
        assert!(plain.call(Value::Undefined, vec![]).is_undefined());
    }

    #[test]
    fn construct_runs_call_slot_and_returns_instance() {
        let proto = Value::object(HashMap::new());
        proto.set_property("tag", Value::string("pointy"));
        let proto_for_slot = proto.clone();
        let class = Value::callable(HashMap::new(), move |_this, args| {
            let instance = Value::object(HashMap::new());
            crate::class::set_prototype_of(&instance, &proto_for_slot);
            instance.set_property("x", args.first().cloned().unwrap_or(Value::Undefined));
            instance
        });
        class.set_property("prototype", proto);

        let instance = construct(&class, vec![Value::Number(3.0)]);
        assert_eq!(instance.get_property("x").to_number(), 3.0);
        // Prototype link installed by the call slot.
        assert_eq!(instance.get_property("tag").to_js_string(), "pointy");
    }

    #[test]
    fn construct_supports_plain_constructor_functions() {
        let ctor = Value::function(|this, args| {
            this.set_property("v", args.first().cloned().unwrap_or(Value::Undefined));
            Value::Undefined
        });
        let instance = construct(&ctor, vec![Value::Number(9.0)]);
        assert_eq!(instance.get_property("v").to_number(), 9.0);
    }

    #[test]
    fn super_ctor_runs_a_compiled_es5_parent_function() {
        let parent = crate::named_constructor_function("Base", 1, |this, args| {
            this.set_property("base", args.first().cloned().unwrap_or(Value::Undefined));
            Value::Undefined
        });
        let instance = Value::object(HashMap::new());
        super_ctor(&instance, &parent, vec![Value::Number(7.0)]);
        assert_eq!(instance.get_property("base").to_number(), 7.0);
        // The marker stays out of the function's own keys.
        let keys = parent.as_function().expect("function").keys();
        assert!(!keys.iter().any(|key| key == FUNCTION_CONSTRUCTOR_MARKER));
        // Host constructors keep running only through `__w3cos_ctor`.
        let host = Value::function(|this, _| {
            this.set_property("host", Value::Bool(true));
            Value::Undefined
        });
        super_ctor(&instance, &host, vec![]);
        assert!(instance.get_property("host").is_undefined());
    }

    #[test]
    fn construct_plain_function_installs_its_prototype() {
        let ctor = Value::function(|_, _| Value::Undefined);
        let prototype = Value::object(HashMap::new());
        prototype.set_property("render", Value::string("ready"));
        ctor.set_property("prototype", prototype);

        let instance = construct(&ctor, vec![]);
        assert_eq!(instance.get_property("render").to_js_string(), "ready");
    }

    #[test]
    fn instance_of_walks_grandparent_chain() {
        // Grandparent class.
        let gp_proto = Value::object(HashMap::new());
        let gp_proto_slot = gp_proto.clone();
        let grandparent = Value::callable(HashMap::new(), move |_this, _args| {
            let instance = Value::object(HashMap::new());
            crate::class::set_prototype_of(&instance, &gp_proto_slot);
            instance
        });
        grandparent.set_property("prototype", gp_proto.clone());

        // Parent class whose proto object links to the grandparent proto.
        let p_proto = Value::object(HashMap::new());
        crate::class::set_prototype_of(&p_proto, &gp_proto);
        let p_proto_slot = p_proto.clone();
        let parent = Value::callable(HashMap::new(), move |_this, _args| {
            let instance = Value::object(HashMap::new());
            crate::class::set_prototype_of(&instance, &p_proto_slot);
            instance
        });
        parent.set_property("prototype", p_proto);

        let instance = construct(&parent, vec![]);
        assert!(instance_of(&instance, &parent));
        assert!(instance_of(&instance, &grandparent));

        let unrelated = Value::object(HashMap::new());
        assert!(!instance_of(&unrelated, &parent));
        assert!(!instance_of(&Value::Number(1.0), &parent));
    }

    #[test]
    fn super_ctor_runs_parent_raw_ctor_on_this() {
        // Parent raw ctor installs `x` from args.
        let parent_ctor = Value::function(|this, args| {
            crate::class::define_field(
                &this,
                "x",
                args.first().cloned().unwrap_or(Value::Undefined),
            );
            this.clone()
        });
        let parent = Value::object(HashMap::new());
        parent.set_property("__w3cos_ctor", parent_ctor);

        let this = Value::object(HashMap::new());
        super_ctor(&this, &parent, vec![Value::Number(5.0)]);
        assert_eq!(this.get_property("x").to_number(), 5.0);
        // Child field init runs after super (codegen order) and wins.
        crate::class::define_field(&this, "y", Value::Number(6.0));
        assert_eq!(this.get_property("y").to_number(), 6.0);
    }

    #[test]
    fn super_method_dispatches_on_parent_proto_with_receiver() {
        let parent_proto = Value::object(HashMap::new());
        parent_proto.set_property(
            "who",
            Value::function(|this, _| {
                Value::string(&format!(
                    "parent sees {}",
                    this.get_property("mark").to_js_string()
                ))
            }),
        );
        let parent = Value::object(HashMap::new());
        parent.set_property("prototype", parent_proto);

        let this = Value::object(HashMap::new());
        this.set_property("mark", Value::string("child"));
        let result = super_method(&this, &parent, "who", vec![]);
        assert_eq!(result.to_js_string(), "parent sees child");

        // Missing super methods are a total no-op.
        assert!(super_method(&this, &parent, "missing", vec![]).is_undefined());
    }

    #[test]
    fn super_get_honors_getter_convention() {
        let parent_proto = Value::object(HashMap::new());
        parent_proto.set_property(
            "__w3cos_getter_size",
            Value::function(|this, _| this.get_property("_size").js_mul(&Value::Number(2.0))),
        );
        let parent = Value::object(HashMap::new());
        parent.set_property("prototype", parent_proto);

        let this = Value::object(HashMap::new());
        this.set_property("_size", Value::Number(21.0));
        assert_eq!(super_get(&this, &parent, "size").to_number(), 42.0);
    }

    #[test]
    fn super_set_honors_parent_setter_with_derived_receiver() {
        let parent_proto = Value::object(HashMap::new());
        parent_proto.set_property(
            "__w3cos_setter_size",
            Value::function(|this, args| {
                define_field(
                    &this,
                    "_size",
                    args.first()
                        .cloned()
                        .unwrap_or(Value::Undefined)
                        .js_mul(&Value::Number(2.0)),
                );
                Value::Undefined
            }),
        );
        let parent = Value::object(HashMap::new());
        parent.set_property("prototype", parent_proto);

        let this = Value::object(HashMap::new());
        assert_eq!(
            super_set(&this, &parent, "size", Value::Number(21.0)).to_number(),
            21.0
        );
        assert_eq!(this.get_property("_size").to_number(), 42.0);
        assert!(this.get_property("size").is_undefined());
    }

    #[test]
    fn setter_convention_routes_through_setter_and_getter_reads_back() {
        let proto = Value::object(HashMap::new());
        proto.set_property(
            "__w3cos_setter_value",
            Value::function(|this, args| {
                crate::class::define_field(
                    &this,
                    "_value",
                    args.first().cloned().unwrap_or(Value::Undefined),
                );
                Value::Undefined
            }),
        );
        proto.set_property(
            "__w3cos_getter_value",
            Value::function(|this, _| this.get_property("_value")),
        );

        let obj = Value::object(HashMap::new());
        crate::class::set_prototype_of(&obj, &proto);
        obj.set_property("value", Value::Number(11.0));
        assert_eq!(obj.get_property("value").to_number(), 11.0);
        // The backing field was defined, not a shadowing `value` property.
        assert_eq!(obj.get_property("_value").to_number(), 11.0);
        assert!(!obj.to_js_string().contains("value")); // sanity: no display leak
    }

    #[test]
    fn define_field_bypasses_setter() {
        let proto = Value::object(HashMap::new());
        proto.set_property(
            "__w3cos_setter_x",
            Value::function(|_this, _| Value::Undefined),
        );
        let obj = Value::object(HashMap::new());
        crate::class::set_prototype_of(&obj, &proto);
        crate::class::define_field(&obj, "x", Value::Number(4.0));
        // Own data property now shadows the setter for later plain sets.
        obj.set_property("x", Value::Number(5.0));
        assert_eq!(obj.get_property("x").to_number(), 5.0);
    }

    #[test]
    fn private_slots_are_branded_inherited_and_invisible_to_reflection() {
        let base_fields = Value::function(|this, arguments| {
            define_private_field(&this, &arguments[0], "base", Value::Number(1.0));
            Value::Undefined
        });
        let base = create_class_with_initializer(&Value::Undefined, None, &base_fields);
        let child_fields = Value::function(|this, arguments| {
            define_private_field(&this, &arguments[0], "child", Value::Number(2.0));
            Value::Undefined
        });
        let child = create_class_with_initializer(&Value::Undefined, Some(&base), &child_fields);
        let instance = construct(&child, Vec::new());

        assert_eq!(get_private(&instance, &base, "base"), Value::Number(1.0));
        assert_eq!(get_private(&instance, &child, "child"), Value::Number(2.0));
        assert!(has_private(&instance, &base));
        assert!(has_private(&instance, &child));
        let Some(object) = instance.as_object() else {
            panic!("constructed value should be an object");
        };
        assert_eq!(object.borrow().own_keys().to_js_string(), "");
    }

    #[test]
    fn private_access_rejects_an_object_with_the_wrong_brand() {
        let fields = Value::function(|this, arguments| {
            define_private_field(&this, &arguments[0], "secret", Value::Number(1.0));
            Value::Undefined
        });
        let owner = create_class_with_initializer(&Value::Undefined, None, &fields);
        let foreign = construct(&create_class(&Value::Undefined, None), Vec::new());

        let thrown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            get_private(&foreign, &owner, "secret")
        }));
        assert!(thrown.is_err());
        assert!(!has_private(&foreign, &owner));
    }

    /// Semantics proof for the esm_codegen class-factory pattern.
    ///
    /// Hand-writes the exact Rust shape `esm_codegen::emit_class` produces for:
    /// ```js
    /// class A {
    ///   constructor(x) { this.x = x; }
    ///   get double() { return this.x * 2; }
    ///   static make() { return new A(21); }
    /// }
    /// class B extends A {
    ///   constructor(x, y) { super(x); this.y = y; }
    ///   sum() { return this.x + this.y; }
    /// }
    /// ```
    /// and asserts the runtime behavior end to end.
    #[allow(non_snake_case)] // names mirror the esm_codegen emission scheme
    mod codegen_pattern {
        use crate::Value;
        use std::cell::RefCell;
        use std::collections::HashMap;

        // ── class A ────────────────────────────────────────────────────

        fn a__ctor(__this: Value, __args: Vec<Value>) -> Value {
            #[allow(unused_mut)]
            let mut x = __args.first().cloned().unwrap_or(Value::Undefined);
            {
                let value = x.clone();
                __this.set_property("x", value.clone());
                let _ = value;
            }
            __this
        }

        fn a__get_double(__this: Value, _args: Vec<Value>) -> Value {
            __this.get_property("x").js_mul(&Value::Number(2.0))
        }

        fn a__static_make(_this: Value, _args: Vec<Value>) -> Value {
            crate::class::construct(&a(), vec![Value::Number(21.0)])
        }

        fn a__build_class() -> Value {
            let __proto = Value::object(HashMap::new());
            __proto.set_property("__w3cos_getter_double", Value::function(a__get_double));
            let __ctor_proto = __proto.clone();
            let __class = Value::callable(HashMap::new(), move |_this, __args| {
                let __instance = Value::object(HashMap::new());
                crate::class::set_prototype_of(&__instance, &__ctor_proto);
                let __ret = a__ctor(__instance.clone(), __args);
                if __ret.is_object() { __ret } else { __instance }
            });
            __proto.set_property("constructor", __class.clone());
            __class.set_property("prototype", __proto);
            __class.set_property("__w3cos_ctor", Value::function(a__ctor));
            __class.set_property("make", Value::function(a__static_make));
            __class
        }

        thread_local! {
            static A_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
        }

        fn a() -> Value {
            A_CLASS.with(|cell| {
                if let Some(value) = cell.borrow().as_ref() {
                    return value.clone();
                }
                let value = a__build_class();
                *cell.borrow_mut() = Some(value.clone());
                value
            })
        }

        // ── class B extends A ──────────────────────────────────────────

        fn b__ctor(__this: Value, __args: Vec<Value>) -> Value {
            #[allow(unused_mut)]
            let mut x = __args.first().cloned().unwrap_or(Value::Undefined);
            #[allow(unused_mut)]
            let mut y = __args.get(1).cloned().unwrap_or(Value::Undefined);
            // super(x)
            let _ = crate::class::super_ctor(&__this, &a(), vec![x.clone()]);
            // this.y = y
            {
                let value = y.clone();
                __this.set_property("y", value.clone());
                let _ = value;
            }
            __this
        }

        fn b__sum(__this: Value, _args: Vec<Value>) -> Value {
            __this.get_property("x").js_add(&__this.get_property("y"))
        }

        fn b__build_class() -> Value {
            let __parent = a();
            let __proto = Value::object(HashMap::new());
            __proto.set_property("sum", Value::function(b__sum));
            crate::class::set_prototype_of(&__proto, &__parent.get_property("prototype"));
            let __ctor_proto = __proto.clone();
            let __class = Value::callable(HashMap::new(), move |_this, __args| {
                let __instance = Value::object(HashMap::new());
                crate::class::set_prototype_of(&__instance, &__ctor_proto);
                let __ret = b__ctor(__instance.clone(), __args);
                if __ret.is_object() { __ret } else { __instance }
            });
            __proto.set_property("constructor", __class.clone());
            __class.set_property("prototype", __proto);
            __class.set_property("__w3cos_ctor", Value::function(b__ctor));
            crate::class::set_prototype_of(&__class, &__parent);
            __class
        }

        thread_local! {
            static B_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
        }

        fn b() -> Value {
            B_CLASS.with(|cell| {
                if let Some(value) = cell.borrow().as_ref() {
                    return value.clone();
                }
                let value = b__build_class();
                *cell.borrow_mut() = Some(value.clone());
                value
            })
        }

        #[test]
        fn generated_class_pattern_behaves_like_js() {
            // const obj = new B(3, 4)
            let obj = crate::class::construct(&b(), vec![Value::Number(3.0), Value::Number(4.0)]);

            // super(x) ran the parent ctor: this.x === 3
            assert_eq!(obj.get_property("x").to_number(), 3.0);
            assert_eq!(obj.get_property("y").to_number(), 4.0);

            // Dynamic dispatch: obj.sum() === 7
            assert_eq!(obj.call_method("sum", vec![]).to_number(), 7.0);

            // Inherited getter through the prototype chain: obj.double === 6
            assert_eq!(obj.get_property("double").to_number(), 6.0);

            // instanceof across the chain
            assert!(crate::class::instance_of(&obj, &b()));
            assert!(crate::class::instance_of(&obj, &a()));
            assert!(!crate::class::instance_of(
                &Value::object(HashMap::new()),
                &b()
            ));

            // static make(): A.make() constructs an A with x = 21
            let made = a().call_method("make", vec![]);
            assert_eq!(made.get_property("x").to_number(), 21.0);
            assert!(crate::class::instance_of(&made, &a()));
            assert!(!crate::class::instance_of(&made, &b()));

            // Static inheritance: B.make is reachable through B's class object
            // (its prototype is A's class object).
            let made_by_b = b().call_method("make", vec![]);
            assert_eq!(made_by_b.get_property("x").to_number(), 21.0);

            // `constructor` back-reference and `prototype` wiring.
            let ctor = obj.get_property("constructor");
            assert!(crate::class::instance_of(&obj, &ctor));
        }
    }
}
