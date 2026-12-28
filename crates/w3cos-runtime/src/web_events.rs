//! Value-level implementations of the core Web Events constructors.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::jsdom::realm_function;
use w3cos_core::{JsString, Value};

thread_local! {
    static EVENT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CUSTOM_EVENT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static EVENT_TARGET_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static EVENT_SUBCLASSES: RefCell<Option<HashMap<String, Value>>> = const { RefCell::new(None) };
    static TOUCH_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static TOUCH_LIST_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static INPUT_DEVICE_CAPABILITIES_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    /// One `getModifierState` per realm, like a prototype method in Blink
    /// (it reads `this`), instead of a fresh closure per event.
    static GET_MODIFIER_STATE: RefCell<Option<Value>> = const { RefCell::new(None) };
    /// Per-realm `getCoalescedEvents` / `getPredictedEvents` (stateless).
    static POINTER_EVENT_METHODS: RefCell<Option<[Value; 2]>> = const { RefCell::new(None) };
    static EVENT_TARGET_INSTANCES: RefCell<Vec<EventTargetBinding>> = const { RefCell::new(Vec::new()) };
    static EVENT_SLOTS: RefCell<HashMap<u64, EventSlot>> = RefCell::new(HashMap::new());
    /// The hot `new Event(type)` object. Its slot lives beside it so dispatch
    /// does not hash. Demoted into `EVENT_SLOTS` when script keeps the value.
    static EVENT_POOL: RefCell<Option<PooledEvent>> = const { RefCell::new(None) };
    static FAST_EVENT_HANDLE: Cell<u32> = const { Cell::new(u32::MAX) };
    static FAST_EVENT_PROTO: RefCell<Option<Value>> = const { RefCell::new(None) };
    /// Recycled `new MouseEvent` / `new PointerEvent` objects. Dictionary
    /// members live on the object, so reuse recopies the boilerplate.
    static MOUSE_POOL: RefCell<Option<PooledEvent>> = const { RefCell::new(None) };
    static POINTER_POOL: RefCell<Option<PooledEvent>> = const { RefCell::new(None) };
    static FAST_MOUSE_HANDLE: Cell<u32> = const { Cell::new(u32::MAX) };
    static FAST_POINTER_HANDLE: Cell<u32> = const { Cell::new(u32::MAX) };
    static FAST_MOUSE_PROTO: RefCell<Option<Value>> = const { RefCell::new(None) };
    static FAST_POINTER_PROTO: RefCell<Option<Value>> = const { RefCell::new(None) };
}

/// `u32::MAX` means the event has no node target yet.
const NO_EVENT_NODE: u32 = u32::MAX;

/// Compact per-instance event record. Prototype getters read it, so
/// `new Event` does not spill a 15-property map, and dispatch can keep the
/// target as a node id until script actually observes `event.target`.
struct EventSlot {
    type_name: JsString,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    trusted: bool,
    canceled: bool,
    stop: bool,
    stop_immediate: bool,
    return_value: bool,
    phase: u8,
    time_stamp: f64,
    target_node: u32,
    current_node: u32,
    src_node: u32,
    related_node: u32,
    detail: Value,
}

struct PooledEvent {
    value: Value,
    id: u64,
    slot: EventSlot,
}

pub(crate) struct EventSlotHead {
    pub type_name: JsString,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub trusted: bool,
    pub canceled: bool,
    pub detail: Value,
}

fn event_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

fn event_identity(value: &Value) -> Option<u64> {
    value.object_identity_bits()
}

fn write_event_slot(value: &Value, slot: EventSlot) {
    let Some(id) = event_identity(value) else {
        return;
    };
    if pool_has(id) {
        with_pool_mut(id, |pooled| pooled.slot = slot);
        EVENT_SLOTS.with(|slots| slots.borrow_mut().remove(&id));
        return;
    }
    EVENT_SLOTS.with(|slots| {
        slots.borrow_mut().insert(id, slot);
    });
}

pub(crate) fn has_event_slot(value: &Value) -> bool {
    let Some(id) = event_identity(value) else {
        return false;
    };
    pool_has(id) || EVENT_SLOTS.with(|slots| slots.borrow().contains_key(&id))
}

pub(crate) fn event_slot_head(value: &Value) -> Option<EventSlotHead> {
    // The live pool slot wins. A demoted copy in `EVENT_SLOTS` can still name
    // the previous event type after `new Event(type)` reuses the object.
    with_event_slot(value, |slot| EventSlotHead {
        type_name: slot.type_name.clone(),
        bubbles: slot.bubbles,
        cancelable: slot.cancelable,
        composed: slot.composed,
        trusted: slot.trusted,
        canceled: slot.canceled,
        detail: slot.detail.clone(),
    })
}

fn pool_has(id: u64) -> bool {
    if EVENT_POOL.with(|pool| pool.borrow().as_ref().is_some_and(|pooled| pooled.id == id)) {
        return true;
    }
    [&MOUSE_POOL, &POINTER_POOL]
        .into_iter()
        .any(|pool| pool.with(|pool| pool.borrow().as_ref().is_some_and(|pooled| pooled.id == id)))
}

fn with_pool_slot<R>(id: u64, read: impl FnOnce(&EventSlot) -> R) -> Option<R> {
    let mut read = Some(read);
    for pool in [&EVENT_POOL, &MOUSE_POOL, &POINTER_POOL] {
        let matched =
            pool.with(|slot| slot.borrow().as_ref().is_some_and(|pooled| pooled.id == id));
        if matched {
            let read = read.take().expect("pool read used once");
            return pool.with(|slot| slot.borrow().as_ref().map(|pooled| read(&pooled.slot)));
        }
    }
    None
}

fn with_pool_mut(id: u64, update: impl FnOnce(&mut PooledEvent)) -> bool {
    let mut update = Some(update);
    for pool in [&EVENT_POOL, &MOUSE_POOL, &POINTER_POOL] {
        let matched =
            pool.with(|slot| slot.borrow().as_ref().is_some_and(|pooled| pooled.id == id));
        if matched {
            let update = update.take().expect("pool update used once");
            return pool.with(|slot| {
                if let Some(pooled) = slot.borrow_mut().as_mut() {
                    update(pooled);
                    true
                } else {
                    false
                }
            });
        }
    }
    false
}

fn with_event_slot<R>(value: &Value, read: impl FnOnce(&EventSlot) -> R) -> Option<R> {
    let id = event_identity(value)?;
    if pool_has(id) {
        return with_pool_slot(id, read);
    }
    EVENT_SLOTS.with(|slots| slots.borrow().get(&id).map(read))
}

fn with_event_slot_mut<R>(value: &Value, update: impl FnOnce(&mut EventSlot) -> R) -> Option<R> {
    let id = event_identity(value)?;
    if pool_has(id) {
        let mut result = None;
        with_pool_mut(id, |pooled| result = Some(update(&mut pooled.slot)));
        return result;
    }
    EVENT_SLOTS.with(|slots| slots.borrow_mut().get_mut(&id).map(update))
}

pub(crate) fn set_dispatch_nodes(value: &Value, target: u32, current: u32, phase: u8) -> bool {
    with_event_slot_mut(value, |slot| {
        slot.target_node = target;
        slot.src_node = target;
        slot.current_node = current;
        slot.phase = phase;
    })
    .is_some()
}

pub(crate) fn finish_dispatch(value: &Value) -> bool {
    with_event_slot_mut(value, |slot| {
        slot.phase = 0;
    })
    .is_some()
}

pub(crate) fn event_stopped(value: &Value) -> bool {
    with_event_slot(value, |slot| slot.stop).unwrap_or(false)
}

pub(crate) fn event_stopped_immediate(value: &Value) -> bool {
    with_event_slot(value, |slot| slot.stop_immediate).unwrap_or(false)
}

pub(crate) fn event_slot_canceled(value: &Value) -> Option<bool> {
    with_event_slot(value, |slot| slot.canceled)
}

pub(crate) fn event_slot_trusted(value: &Value) -> Option<bool> {
    with_event_slot(value, |slot| slot.trusted)
}

pub(crate) fn event_target_node(value: &Value) -> Option<u32> {
    with_event_slot(value, |slot| slot.target_node).filter(|node| *node != NO_EVENT_NODE)
}

fn node_value(node: u32) -> Value {
    if node == NO_EVENT_NODE {
        Value::Null
    } else {
        Value::dom_node(node, crate::jsdom::realm_generation())
    }
}

fn fresh_event_object(prototype: &Value) -> Value {
    let value = Value::Object(Rc::new(RefCell::new(w3cos_core::JsObject::new())));
    w3cos_core::class::set_prototype_of(&value, prototype);
    value
}

fn fresh_slot(type_name: JsString) -> EventSlot {
    EventSlot {
        type_name,
        bubbles: false,
        cancelable: false,
        composed: false,
        trusted: false,
        canceled: false,
        stop: false,
        stop_immediate: false,
        return_value: true,
        phase: 0,
        time_stamp: event_now(),
        target_node: NO_EVENT_NODE,
        current_node: NO_EVENT_NODE,
        src_node: NO_EVENT_NODE,
        related_node: NO_EVENT_NODE,
        detail: Value::Null,
    }
}

/// True when `value` is the host object the pool alone still owns, and script
/// has not shadowed its prototype getters.
fn event_uniquely_pooled(value: &Value) -> bool {
    let Value::Object(rc) = value else {
        return false;
    };
    Rc::strong_count(rc) == 1 && Rc::weak_count(rc) == 0 && rc.borrow().is_empty()
}

fn pooled_event(type_name: JsString, prototype: impl FnOnce() -> Value) -> Value {
    let reusable = EVENT_POOL.with(|pool| {
        pool.borrow()
            .as_ref()
            .is_some_and(|pooled| event_uniquely_pooled(&pooled.value))
    });
    if reusable {
        return EVENT_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            let pooled = pool.as_mut().expect("reusable event");
            let id = pooled.id;
            pooled.slot = fresh_slot(type_name);
            EVENT_SLOTS.with(|slots| slots.borrow_mut().remove(&id));
            // Script may have replaced the prototype while it held the event.
            // A recycled instance must look like a fresh construct.
            restore_pooled_prototype(&pooled.value, &prototype());
            pooled.value.clone()
        });
    }
    if let Some(old) = EVENT_POOL.with(|pool| pool.borrow_mut().take()) {
        EVENT_SLOTS.with(|slots| slots.borrow_mut().insert(old.id, old.slot));
    }
    let value = fresh_event_object(&prototype());
    let Some(id) = event_identity(&value) else {
        return value;
    };
    EVENT_POOL.with(|pool| {
        *pool.borrow_mut() = Some(PooledEvent {
            value: value.clone(),
            id,
            slot: fresh_slot(type_name),
        });
    });
    value
}

fn plain_event_init(init: &Value) -> Option<(bool, bool, bool)> {
    if init.is_undefined() || init.is_null() {
        return Some((false, false, false));
    }
    if !init.is_object() {
        return Some((false, false, false));
    }
    let members = HashSet::from([
        "bubbles".to_string(),
        "cancelable".to_string(),
        "composed".to_string(),
    ]);
    let entries = plain_init_entries(init, &members)?;
    let mut bubbles = false;
    let mut cancelable = false;
    let mut composed = false;
    for (name, value) in entries {
        if value.is_undefined() {
            continue;
        }
        match name.as_str() {
            "bubbles" => bubbles = value.to_bool(),
            "cancelable" => cancelable = value.to_bool(),
            "composed" => composed = value.to_bool(),
            _ => {}
        }
    }
    Some((bubbles, cancelable, composed))
}

fn apply_event_init(value: &Value, type_name: JsString, init: Option<&Value>) -> Option<()> {
    let (bubbles, cancelable, composed) = match init {
        None => (false, false, false),
        Some(init) => plain_event_init(init)?,
    };
    let mut slot = fresh_slot(type_name);
    slot.bubbles = bubbles;
    slot.cancelable = cancelable;
    slot.composed = composed;
    write_event_slot(value, slot);
    Some(())
}

fn mouse_or_pointer_reusable(value: &Value) -> bool {
    let Value::Object(rc) = value else {
        return false;
    };
    // Script no longer holds the instance, so leftover dictionary members
    // are discarded when the boilerplate is recopied.
    Rc::strong_count(rc) == 1 && Rc::weak_count(rc) == 0 && !rc.borrow().is_proxy()
}

fn restore_pooled_prototype(value: &Value, prototype: &Value) {
    if !prototype.is_object() {
        return;
    }
    // The common case keeps the constructor prototype. Only rewrite the link
    // when script replaced it, so recycling stays off the setPrototypeOf path.
    if w3cos_core::class::get_prototype_of(value).strict_eq(prototype) {
        return;
    }
    w3cos_core::class::set_prototype_of(value, prototype);
}

fn pooled_subclass_event(
    pool: &'static std::thread::LocalKey<RefCell<Option<PooledEvent>>>,
    type_name: JsString,
    prototype: &Value,
    template: &Value,
) -> Option<Value> {
    let reusable = pool.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|pooled| mouse_or_pointer_reusable(&pooled.value))
    });
    if reusable {
        return pool.with(|slot| {
            let mut slot = slot.borrow_mut();
            let pooled = slot.as_mut()?;
            let template_object = template.as_object()?;
            if !pooled
                .value
                .as_object()?
                .borrow_mut()
                .replace_properties_from(&template_object.borrow())
            {
                return None;
            }
            let id = pooled.id;
            pooled.slot = fresh_slot(type_name);
            EVENT_SLOTS.with(|slots| slots.borrow_mut().remove(&id));
            restore_pooled_prototype(&pooled.value, prototype);
            Some(pooled.value.clone())
        });
    }
    if let Some(old) = pool.with(|slot| slot.borrow_mut().take()) {
        EVENT_SLOTS.with(|slots| slots.borrow_mut().insert(old.id, old.slot));
    }
    let value = fresh_event_object(prototype);
    let template_object = template.as_object()?;
    if !value
        .as_object()?
        .borrow_mut()
        .copy_properties_from(&template_object.borrow())
    {
        return None;
    }
    let id = event_identity(&value)?;
    pool.with(|slot| {
        *slot.borrow_mut() = Some(PooledEvent {
            value: value.clone(),
            id,
            slot: fresh_slot(type_name),
        });
    });
    Some(value)
}

fn event_template(kind: usize) -> Option<(Value, Rc<HashSet<String>>)> {
    EVENT_TEMPLATES.with(|slot| {
        let mut slot = slot.borrow_mut();
        let entry = slot[kind].get_or_insert_with(|| {
            let template = Value::object(HashMap::new());
            install_mouse_fields(&template, &Value::Undefined);
            if kind == 1 {
                install_pointer_fields(&template, &Value::Undefined);
            }
            let members = template
                .as_object()
                .map(|object| object.borrow().keys())
                .unwrap_or_default()
                .into_iter()
                .filter(|name| {
                    !matches!(
                        name.as_str(),
                        "sourceCapabilities"
                            | "getModifierState"
                            | "getCoalescedEvents"
                            | "getPredictedEvents"
                    )
                })
                .collect::<Vec<_>>();
            let member_set = members.iter().cloned().collect::<HashSet<_>>();
            (template, Rc::from(members), Rc::new(member_set))
        });
        Some((entry.0.clone(), entry.2.clone()))
    })
}

fn overlay_plain_init(this: &Value, init: &Value, members: &HashSet<String>) -> Option<()> {
    if init.is_undefined() || init.is_null() || !init.is_object() {
        return Some(());
    }
    let entries = plain_init_entries(init, members)?;
    for (name, value) in entries {
        if value.is_undefined() {
            continue;
        }
        if name == "sourceCapabilities" {
            let source = if value.is_object()
                && !w3cos_core::class::instance_of(&value, &input_device_capabilities_class())
            {
                w3cos_core::class::construct(&input_device_capabilities_class(), vec![value])
            } else {
                value
            };
            put_field(this, "sourceCapabilities", source);
        } else {
            put_field(this, &name, value);
        }
    }
    Some(())
}

fn try_fast_subclass_construct(class_value: &Value, args: &[Value], kind: usize) -> Option<Value> {
    if args.is_empty() || !args[0].is_string() || args.len() > 2 {
        return None;
    }
    let handle = class_value.function_handle()?;
    let (handle_cell, proto_cell, pool, name) = if kind == 0 {
        (
            &FAST_MOUSE_HANDLE,
            &FAST_MOUSE_PROTO,
            &MOUSE_POOL,
            "MouseEvent",
        )
    } else {
        (
            &FAST_POINTER_HANDLE,
            &FAST_POINTER_PROTO,
            &POINTER_POOL,
            "PointerEvent",
        )
    };
    if handle_cell.with(Cell::get) != handle {
        let class = event_subclass_class(name);
        if class.function_handle() != Some(handle) {
            return None;
        }
        handle_cell.with(|cell| cell.set(handle));
        proto_cell.with(|slot| *slot.borrow_mut() = Some(class.get_property("prototype")));
    }
    let init = args.get(1);
    let type_name = args[0].as_js_string()?;
    let prototype = proto_cell
        .with(|slot| slot.borrow().clone())
        .unwrap_or_else(|| event_subclass_class(name).get_property("prototype"));
    let (template, members) = event_template(kind)?;
    if let Some(init) = init
        && init.is_object()
    {
        plain_init_entries(init, &members)?;
    }
    let value = pooled_subclass_event(pool, type_name.clone(), &prototype, &template)?;
    apply_event_init(&value, type_name, init)?;
    if let Some(init) = init {
        overlay_plain_init(&value, init, &members)?;
    }
    // aot-port (#319): page/offset/layer/x/y default to clientX/clientY.
    derive_mouse_coords_from_client(&value, init.unwrap_or(&Value::Undefined));
    Some(value)
}

fn try_fast_event_construct(class_value: &Value, args: &[Value]) -> Option<Value> {
    if args.is_empty() || !args[0].is_string() || args.len() > 2 {
        return None;
    }
    let handle = class_value.function_handle()?;
    let event_handle = FAST_EVENT_HANDLE.with(Cell::get);
    let is_event = if event_handle == handle {
        true
    } else if event_handle == u32::MAX {
        let class = event_class();
        if class.function_handle() == Some(handle) {
            let prototype = class.get_property("prototype");
            FAST_EVENT_HANDLE.with(|cell| cell.set(handle));
            FAST_EVENT_PROTO.with(|slot| *slot.borrow_mut() = Some(prototype));
            true
        } else {
            false
        }
    } else {
        false
    };
    if is_event {
        let type_name = args[0].as_js_string()?;
        let value = pooled_event(type_name.clone(), || {
            FAST_EVENT_PROTO
                .with(|slot| slot.borrow().clone())
                .unwrap_or_else(|| event_class().get_property("prototype"))
        });
        if args.len() == 2 {
            apply_event_init(&value, type_name, args.get(1))?;
        }
        return Some(value);
    }
    if let Some(value) = try_fast_subclass_construct(class_value, args, 1) {
        return Some(value);
    }
    try_fast_subclass_construct(class_value, args, 0)
}

/// Non-bubbling slotted dispatch. Sets the target id before listeners run.
/// `None` means the caller must use the full capture/bubble path; the slot
/// is left unchanged in that case.
pub(crate) struct UnbubbledTarget {
    pub type_name: JsString,
    pub invoke: bool,
}

pub(crate) fn begin_unbubbled_target(value: &Value, target: u32) -> Option<UnbubbledTarget> {
    with_event_slot_mut(value, |slot| {
        if slot.bubbles || slot.phase != 0 {
            return None;
        }
        let name = slot.type_name.as_str();
        if name.is_empty() || name == "undefined" {
            return None;
        }
        let invoke = !slot.stop;
        slot.target_node = target;
        slot.src_node = target;
        slot.current_node = target;
        slot.phase = 2;
        Some(UnbubbledTarget {
            type_name: slot.type_name.clone(),
            invoke,
        })
    })
    .flatten()
}

pub(crate) fn end_unbubbled_target(value: &Value) -> bool {
    with_event_slot_mut(value, |slot| {
        let canceled = slot.canceled;
        slot.phase = 0;
        canceled
    })
    .unwrap_or(false)
}

fn realm_event_function(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    realm_function(crate::jsdom::realm_generation(), f)
}

pub const EVENT_SUBCLASS_NAMES: &[&str] = &[
    "UIEvent",
    "MouseEvent",
    "KeyboardEvent",
    "PointerEvent",
    "WheelEvent",
    "FocusEvent",
    "InputEvent",
    "CompositionEvent",
    "ClipboardEvent",
    "DragEvent",
    "TouchEvent",
    "AnimationEvent",
    "TransitionEvent",
    "ErrorEvent",
    "ProgressEvent",
    "MessageEvent",
    "HashChangeEvent",
    "PopStateEvent",
    "CloseEvent",
    "BlobEvent",
    "SubmitEvent",
    "FormDataEvent",
    "ToggleEvent",
    "CommandEvent",
    "PageTransitionEvent",
    "PromiseRejectionEvent",
    "SecurityPolicyViolationEvent",
    "TrackEvent",
    "MediaStreamTrackEvent",
    "StorageEvent",
    "MediaQueryListEvent",
    "AnimationPlaybackEvent",
    "AudioProcessingEvent",
    "BeforeInstallPromptEvent",
    "BeforeUnloadEvent",
    "CharacterBoundsUpdateEvent",
    "ClipboardChangeEvent",
    "ContentVisibilityAutoStateChangeEvent",
    "DocumentPictureInPictureEvent",
    "FontFaceSetLoadEvent",
    "GPUUncapturedErrorEvent",
    "HIDConnectionEvent",
    "InterestEvent",
    "MediaEncryptedEvent",
    "MediaStreamEvent",
    "OfflineAudioCompletionEvent",
    "PaymentMethodChangeEvent",
    "PaymentRequestUpdateEvent",
    "PictureInPictureEvent",
    "RTCDTMFToneChangeEvent",
    "RTCDataChannelEvent",
    "RTCErrorEvent",
    "RTCPeerConnectionIceErrorEvent",
    "RTCPeerConnectionIceEvent",
    "RTCTrackEvent",
    "SnapEvent",
    "SpeechRecognitionErrorEvent",
    "SpeechRecognitionEvent",
    "SpeechSynthesisErrorEvent",
    "SpeechSynthesisEvent",
    "TaskPriorityChangeEvent",
    "TextEvent",
    "TextFormatUpdateEvent",
    "TextUpdateEvent",
    "VirtualKeyboardGeometryChangeEvent",
    "WebGLContextEvent",
    "WindowControlsOverlayGeometryChangeEvent",
    "XRInputSourceEvent",
    "XRInputSourcesChangeEvent",
    "XRLayerEvent",
    "XRReferenceSpaceEvent",
    "XRSessionEvent",
    "XRVisibilityMaskChangeEvent",
];

pub fn touch_class() -> Value {
    TOUCH_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_event_function(|this, args| {
            let init = arg(&args, 0);
            install_fields(
                &this,
                &init,
                &[
                    ("identifier", Value::Number(0.0)),
                    ("target", Value::Null),
                    ("screenX", Value::Number(0.0)),
                    ("screenY", Value::Number(0.0)),
                    ("clientX", Value::Number(0.0)),
                    ("clientY", Value::Number(0.0)),
                    ("pageX", Value::Number(0.0)),
                    ("pageY", Value::Number(0.0)),
                    ("radiusX", Value::Number(0.0)),
                    ("radiusY", Value::Number(0.0)),
                    ("rotationAngle", Value::Number(0.0)),
                    ("force", Value::Number(0.0)),
                ],
            );
            Value::Undefined
        });
        class.set_property("name", Value::string("Touch"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "clientX",
            "clientY",
            "force",
            "identifier",
            "pageX",
            "pageY",
            "radiusX",
            "radiusY",
            "rotationAngle",
            "screenX",
            "screenY",
            "target",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn touch_list_class() -> Value {
    TOUCH_LIST_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_event_function(|_, _| {
            w3cos_core::throw_value(Value::object(HashMap::from([
                ("name".into(), Value::string("TypeError")),
                (
                    "message".into(),
                    Value::string("Illegal constructor: TouchList"),
                ),
            ])))
        });
        class.set_property("name", Value::string("TouchList"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property("item", Value::Undefined);
        prototype.set_property("length", Value::Undefined);
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn touch_list_value(input: Value) -> Value {
    if w3cos_core::class::instance_of(&input, &touch_list_class()) {
        return input;
    }
    let items = input.iter().collect::<Vec<_>>();
    let mut properties = HashMap::from([("length".to_string(), Value::Number(items.len() as f64))]);
    for (index, item) in items.iter().enumerate() {
        properties.insert(index.to_string(), item.clone());
    }
    properties.insert(
        "item".into(),
        realm_event_function(move |_, args| {
            let index = args.first().cloned().unwrap_or_default().to_u32() as usize;
            items.get(index).cloned().unwrap_or(Value::Null)
        }),
    );
    let value = Value::object(properties);
    w3cos_core::class::set_prototype_of(&value, &touch_list_class().get_property("prototype"));
    value
}

#[derive(Clone)]
struct Listener {
    type_name: String,
    callback: Value,
    capture: bool,
    once: bool,
}

struct EventTargetBinding {
    value: Value,
    listeners: Rc<RefCell<Vec<Listener>>>,
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn bool_option(options: &Value, name: &str) -> bool {
    if name == "capture" {
        if let Some(value) = options.as_bool() {
            return value;
        }
    }
    if options.is_object() {
        options.get_property(name).to_bool()
    } else {
        false
    }
}

fn listener_is_callable(listener: &Value) -> bool {
    listener.is_function() || listener.get_property("handleEvent").is_function()
}

fn invoke_listener(listener: &Value, target: &Value, event: Value) {
    if listener.is_function() {
        listener.call(target.clone(), vec![event]);
    } else {
        listener.call_method("handleEvent", vec![event]);
    }
}

fn install_event(this: &Value, args: &[Value], custom: bool) {
    let type_name = arg(args, 0).to_js_string();
    let init = arg(args, 1);
    let detail = if custom && init.is_object() {
        let detail = init.get_property("detail");
        if detail.is_undefined() {
            Value::Null
        } else {
            detail
        }
    } else {
        Value::Null
    };
    write_event_slot(
        this,
        EventSlot {
            type_name: JsString::intern(&type_name),
            bubbles: bool_option(&init, "bubbles"),
            cancelable: bool_option(&init, "cancelable"),
            composed: bool_option(&init, "composed"),
            trusted: false,
            canceled: false,
            stop: false,
            stop_immediate: false,
            return_value: true,
            phase: 0,
            time_stamp: event_now(),
            target_node: NO_EVENT_NODE,
            current_node: NO_EVENT_NODE,
            src_node: NO_EVENT_NODE,
            related_node: NO_EVENT_NODE,
            detail,
        },
    );
}

/// Methods and phase constants live on `Event.prototype`. `new Event` then
/// only writes the per-instance slots.
fn install_event_prototype(prototype: &Value) {
    for (name, value) in [
        ("NONE", 0.0),
        ("CAPTURING_PHASE", 1.0),
        ("AT_TARGET", 2.0),
        ("BUBBLING_PHASE", 3.0),
    ] {
        prototype.set_property(name, Value::Number(value));
    }
    prototype.set_property(
        "preventDefault",
        realm_event_function(|this, _| {
            let cancelable = with_event_slot(&this, |slot| slot.cancelable)
                .unwrap_or_else(|| this.get_property("cancelable").to_bool());
            if cancelable {
                let _ = with_event_slot_mut(&this, |slot| {
                    slot.canceled = true;
                    slot.return_value = false;
                });
                this.set_property("__pd", Value::Bool(true));
                this.set_property("returnValue", Value::Bool(false));
            }
            Value::Undefined
        }),
    );
    prototype.set_property(
        "stopPropagation",
        realm_event_function(|this, _| {
            let _ = with_event_slot_mut(&this, |slot| slot.stop = true);
            this.set_property("__sp", Value::Bool(true));
            Value::Undefined
        }),
    );
    prototype.set_property(
        "stopImmediatePropagation",
        realm_event_function(|this, _| {
            let _ = with_event_slot_mut(&this, |slot| {
                slot.stop = true;
                slot.stop_immediate = true;
            });
            this.set_property("__sp", Value::Bool(true));
            this.set_property("__sip", Value::Bool(true));
            Value::Undefined
        }),
    );
    prototype.set_property(
        "composedPath",
        realm_event_function(|this, _| {
            let path = this.get_property("__w3cos_path");
            if !path.is_undefined() {
                return path;
            }
            if let Some(node) = event_target_node(&this) {
                let composed = with_event_slot(&this, |slot| slot.composed).unwrap_or(false);
                return crate::jsdom::event_composed_path(node, composed);
            }
            let id = this.get_property("__w3cos_target_id");
            if !id.is_undefined() && !id.is_nullish() {
                let node = id.to_number();
                if node.is_finite() && node >= 0.0 {
                    return crate::jsdom::event_composed_path(
                        node as u32,
                        this.get_property("composed").to_bool(),
                    );
                }
            }
            let target = this.get_property("target");
            if target.is_nullish() {
                Value::array(vec![])
            } else {
                Value::array(vec![target])
            }
        }),
    );
    prototype.set_property(
        "initEvent",
        realm_event_function(|this, args| {
            let type_name = arg(&args, 0).to_js_string();
            let bubbles = arg(&args, 1).to_bool();
            let cancelable = arg(&args, 2).to_bool();
            if with_event_slot_mut(&this, |slot| {
                slot.type_name = JsString::intern(&type_name);
                slot.bubbles = bubbles;
                slot.cancelable = cancelable;
                slot.canceled = false;
                slot.stop = false;
                slot.stop_immediate = false;
                slot.return_value = true;
            })
            .is_none()
            {
                this.set_property("type", Value::string(&type_name));
                this.set_property("bubbles", Value::Bool(bubbles));
                this.set_property("cancelable", Value::Bool(cancelable));
                this.set_property("__pd", Value::Bool(false));
                this.set_property("__sp", Value::Bool(false));
                this.set_property("__sip", Value::Bool(false));
                this.set_property("returnValue", Value::Bool(true));
            }
            Value::Undefined
        }),
    );
    prototype.set_property(
        "__w3cos_getter_defaultPrevented",
        realm_event_function(|this, _| {
            if let Some(canceled) = event_slot_canceled(&this) {
                return Value::Bool(canceled);
            }
            let flag = this.get_property("__pd");
            if flag.is_undefined() {
                Value::Bool(false)
            } else {
                flag
            }
        }),
    );
    prototype.set_property(
        "__w3cos_getter_cancelBubble",
        realm_event_function(|this, _| {
            if let Some(stopped) = with_event_slot(&this, |slot| slot.stop) {
                return Value::Bool(stopped);
            }
            let flag = this.get_property("__sp");
            if flag.is_undefined() {
                Value::Bool(false)
            } else {
                flag
            }
        }),
    );
    prototype.set_property(
        "__w3cos_setter_cancelBubble",
        realm_event_function(|this, args| {
            if arg(&args, 0).to_bool() {
                let _ = with_event_slot_mut(&this, |slot| slot.stop = true);
                this.set_property("__sp", Value::Bool(true));
            }
            Value::Undefined
        }),
    );
    install_event_field_getters(prototype);
}

fn install_event_field_getters(prototype: &Value) {
    prototype.set_property(
        "__w3cos_getter_type",
        realm_event_function(|this, _| {
            with_event_slot(&this, |slot| Value::string(slot.type_name.as_str()))
                .unwrap_or(Value::string(""))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_bubbles",
        realm_event_function(|this, _| {
            Value::Bool(with_event_slot(&this, |slot| slot.bubbles).unwrap_or(false))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_cancelable",
        realm_event_function(|this, _| {
            Value::Bool(with_event_slot(&this, |slot| slot.cancelable).unwrap_or(false))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_composed",
        realm_event_function(|this, _| {
            Value::Bool(with_event_slot(&this, |slot| slot.composed).unwrap_or(false))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_isTrusted",
        realm_event_function(|this, _| {
            Value::Bool(with_event_slot(&this, |slot| slot.trusted).unwrap_or(false))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_returnValue",
        realm_event_function(|this, _| {
            Value::Bool(with_event_slot(&this, |slot| slot.return_value).unwrap_or(true))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_eventPhase",
        realm_event_function(|this, _| {
            Value::Number(with_event_slot(&this, |slot| slot.phase).unwrap_or(0) as f64)
        }),
    );
    prototype.set_property(
        "__w3cos_getter_timeStamp",
        realm_event_function(|this, _| {
            Value::Number(with_event_slot(&this, |slot| slot.time_stamp).unwrap_or(0.0))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_target",
        realm_event_function(|this, _| {
            node_value(with_event_slot(&this, |slot| slot.target_node).unwrap_or(NO_EVENT_NODE))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_srcElement",
        realm_event_function(|this, _| {
            node_value(with_event_slot(&this, |slot| slot.src_node).unwrap_or(NO_EVENT_NODE))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_currentTarget",
        realm_event_function(|this, _| {
            node_value(with_event_slot(&this, |slot| slot.current_node).unwrap_or(NO_EVENT_NODE))
        }),
    );
    prototype.set_property(
        "__w3cos_getter_relatedTarget",
        realm_event_function(|this, _| {
            node_value(with_event_slot(&this, |slot| slot.related_node).unwrap_or(NO_EVENT_NODE))
        }),
    );
}

fn init_value(init: &Value, name: &str, default: Value) -> Value {
    if !init.is_object() {
        return default;
    }
    let value = init.get_property(name);
    if value.is_undefined() { default } else { value }
}

/// Store an event-init member on the event itself. Blink keeps these in C++
/// members filled by the generated dictionary conversion; no JS setter on
/// the prototype chain runs during construction. An ordinary object (the
/// only kind `new XEvent()` produces) therefore takes the own-slot write
/// directly instead of a [[Set]] that probes `__w3cos_setter_*` on every
/// prototype level per field.
fn put_field(this: &Value, name: &str, value: Value) {
    if let Some(object) = this.as_object()
        && !object.borrow().is_proxy()
    {
        object.borrow_mut().set_direct(name, value);
        return;
    }
    this.set_property(name, value);
}

fn install_fields(this: &Value, init: &Value, fields: &[(&str, Value)]) {
    for (name, default) in fields {
        put_field(this, name, init_value(init, name, default.clone()));
    }
}

fn install_ui_fields(this: &Value, init: &Value) {
    let source = init_value(init, "sourceCapabilities", Value::Null);
    let source = if source.is_object()
        && !w3cos_core::class::instance_of(&source, &input_device_capabilities_class())
    {
        w3cos_core::class::construct(&input_device_capabilities_class(), vec![source])
    } else {
        source
    };
    install_fields(
        this,
        init,
        &[
            ("detail", Value::Number(0.0)),
            ("view", Value::Null),
            ("which", Value::Number(0.0)),
            ("pseudoTarget", Value::Null),
        ],
    );
    put_field(this, "sourceCapabilities", source);
}

pub fn input_device_capabilities_class() -> Value {
    INPUT_DEVICE_CAPABILITIES_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_event_function(|this, args| {
            let init = arg(&args, 0);
            this.set_property(
                "firesTouchEvents",
                Value::Bool(init.get_property("firesTouchEvents").to_bool()),
            );
            this.set_property(
                "pointerMovementScrolls",
                Value::Bool(init.get_property("pointerMovementScrolls").to_bool()),
            );
            Value::Undefined
        });
        class.set_property("name", Value::string("InputDeviceCapabilities"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for property in ["firesTouchEvents", "pointerMovementScrolls"] {
            prototype.set_property(property, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn install_modifier_fields(this: &Value, init: &Value) {
    install_fields(
        this,
        init,
        &[
            ("ctrlKey", Value::Bool(false)),
            ("shiftKey", Value::Bool(false)),
            ("altKey", Value::Bool(false)),
            ("metaKey", Value::Bool(false)),
        ],
    );
    let get_modifier_state = GET_MODIFIER_STATE.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| {
                realm_event_function(|this, args| {
                    let property = match arg(&args, 0).to_js_string().as_str() {
                        "Alt" => "altKey",
                        "Control" => "ctrlKey",
                        "Meta" => "metaKey",
                        "Shift" => "shiftKey",
                        _ => return Value::Bool(false),
                    };
                    Value::Bool(this.get_property(property).to_bool())
                })
            })
            .clone()
    });
    put_field(this, "getModifierState", get_modifier_state);
}

fn install_mouse_fields(this: &Value, init: &Value) {
    install_ui_fields(this, init);
    install_modifier_fields(this, init);
    // Per CSSOM View, an event built without explicit page/offset/layer/x/y
    // values derives them from clientX/clientY (document scroll is 0 for a
    // synthetic, undispatched event). Consumers such as Monaco read `pageX`
    // directly, so defaulting them to 0 sends every synthetic click to (0, 0).
    let client_x = init_value(init, "clientX", Value::Number(0.0)).to_number();
    let client_y = init_value(init, "clientY", Value::Number(0.0)).to_number();
    install_fields(
        this,
        init,
        &[
            ("screenX", Value::Number(0.0)),
            ("screenY", Value::Number(0.0)),
            ("clientX", Value::Number(0.0)),
            ("clientY", Value::Number(0.0)),
            ("pageX", Value::Number(client_x)),
            ("pageY", Value::Number(client_y)),
            ("offsetX", Value::Number(client_x)),
            ("offsetY", Value::Number(client_y)),
            ("movementX", Value::Number(0.0)),
            ("movementY", Value::Number(0.0)),
            ("button", Value::Number(0.0)),
            ("buttons", Value::Number(0.0)),
            ("relatedTarget", Value::Null),
            ("fromElement", Value::Null),
            ("toElement", Value::Null),
            ("layerX", Value::Number(client_x)),
            ("layerY", Value::Number(client_y)),
            ("x", Value::Number(client_x)),
            ("y", Value::Number(client_y)),
        ],
    );
}

fn install_pointer_fields(this: &Value, init: &Value) {
    install_fields(
        this,
        init,
        &[
            ("pointerId", Value::Number(0.0)),
            ("width", Value::Number(1.0)),
            ("height", Value::Number(1.0)),
            ("pressure", Value::Number(0.0)),
            ("tangentialPressure", Value::Number(0.0)),
            ("tiltX", Value::Number(0.0)),
            ("tiltY", Value::Number(0.0)),
            ("twist", Value::Number(0.0)),
            ("pointerType", Value::string("")),
            ("isPrimary", Value::Bool(false)),
            ("altitudeAngle", Value::Number(0.0)),
            ("azimuthAngle", Value::Number(0.0)),
            ("persistentDeviceId", Value::Number(0.0)),
        ],
    );
    let methods = POINTER_EVENT_METHODS.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(|| {
                [
                    realm_event_function(|_, _| Value::array(vec![])),
                    realm_event_function(|_, _| Value::array(vec![])),
                ]
            })
            .clone()
    });
    for (method, function) in ["getCoalescedEvents", "getPredictedEvents"]
        .into_iter()
        .zip(methods)
    {
        put_field(this, method, function);
    }
}

thread_local! {
    /// Per-realm MouseEvent / PointerEvent boilerplates: the default member
    /// slots plus the dictionary member names in conversion order.
    static EVENT_TEMPLATES: RefCell<[Option<EventTemplate>; 2]> =
        const { RefCell::new([None, None]) };
}

type EventTemplate = (Value, Rc<[String]>, Rc<HashSet<String>>);

/// The own data members of a plain init dictionary, when reading members
/// one [[Get]] at a time is unobservable: an ordinary object with no own
/// accessors whose only prototype is an ordinary root (Object.prototype)
/// that defines none of the members. Absent members then read as
/// undefined, so only the supplied entries need to be visited.
fn plain_init_entries(init: &Value, members: &HashSet<String>) -> Option<Vec<(String, Value)>> {
    let object = init.as_object()?;
    let object = object.borrow();
    if object.is_proxy() {
        return None;
    }
    let is_member = |key: &str| key == "sourceCapabilities" || members.contains(key);
    let prototype = object.get_prototype_of();
    let no_prototype = |value: &Value| value.is_null() || value.is_undefined();
    if !no_prototype(&prototype) {
        let root = prototype.as_object()?;
        let root = root.borrow();
        if root.is_proxy() || !no_prototype(&root.get_prototype_of()) {
            return None;
        }
        let shadows = root.any_own_key(|key| {
            is_member(key)
                || key
                    .strip_prefix("__w3cos_getter_")
                    .is_some_and(|name| is_member(name))
        });
        if shadows {
            return None;
        }
    }
    let mut entries = Vec::new();
    let mut accessor = false;
    object.any_own_key(|key| {
        if key.starts_with("__w3cos_getter_") {
            accessor = true;
            return true;
        }
        if is_member(key) {
            entries.push((key.to_string(), object.get_direct(key)));
        }
        false
    });
    (!accessor).then_some(entries)
}

fn derive_mouse_coords_from_client(this: &Value, init: &Value) {
    // Template construction copies page/offset/layer/x/y defaults (0) then
    // overlays only the init members that were supplied. Re-derive the CSSOM
    // View aliases from clientX/clientY when the init omitted them, matching
    // install_mouse_fields (#319) for the template fast path.
    let client_x = this.get_property("clientX").to_number();
    let client_y = this.get_property("clientY").to_number();
    for (name, derived) in [
        ("pageX", client_x),
        ("pageY", client_y),
        ("offsetX", client_x),
        ("offsetY", client_y),
        ("layerX", client_x),
        ("layerY", client_y),
        ("x", client_x),
        ("y", client_y),
    ] {
        if init.get_property(name).is_undefined() {
            put_field(this, name, Value::Number(derived));
        }
    }
}

/// Construct a MouseEvent (0) or PointerEvent (1) by copying a per-realm
/// boilerplate of default members (V8 object boilerplate cloning), then
/// overlaying only the dictionary members the init actually supplies. The
/// init is still read member by member in Blink's conversion order, so a
/// getter on the dictionary observes the same sequence of [[Get]]s.
fn install_from_template(this: &Value, init: &Value, kind: usize) -> bool {
    let Some(object) = this.as_object() else {
        return false;
    };
    {
        let object = object.borrow();
        if object.is_proxy() || !object.is_empty() {
            return false;
        }
    }
    let (template, members, member_set) = EVENT_TEMPLATES.with(|slot| {
        slot.borrow_mut()[kind]
            .get_or_insert_with(|| {
                let template = Value::object(HashMap::new());
                install_mouse_fields(&template, &Value::Undefined);
                if kind == 1 {
                    install_pointer_fields(&template, &Value::Undefined);
                }
                let members = template
                    .as_object()
                    .map(|object| object.borrow().keys())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|name| {
                        !matches!(
                            name.as_str(),
                            "sourceCapabilities"
                                | "getModifierState"
                                | "getCoalescedEvents"
                                | "getPredictedEvents"
                        )
                    })
                    .collect::<Vec<_>>();
                let member_set = members.iter().cloned().collect::<HashSet<_>>();
                (template, Rc::from(members), Rc::new(member_set))
            })
            .clone()
    });
    let copied = template
        .as_object()
        .is_some_and(|template| object.borrow_mut().copy_properties_from(&template.borrow()));
    if !copied {
        return false;
    }
    if !init.is_object() {
        return true;
    }
    if let Some(entries) = plain_init_entries(init, &member_set) {
        // Data-only dictionary: the template already holds every default,
        // and overwriting an existing key keeps its insertion position.
        for (name, value) in entries {
            if value.is_undefined() {
                continue;
            }
            if name == "sourceCapabilities" {
                let source = if value.is_object()
                    && !w3cos_core::class::instance_of(&value, &input_device_capabilities_class())
                {
                    w3cos_core::class::construct(&input_device_capabilities_class(), vec![value])
                } else {
                    value
                };
                put_field(this, "sourceCapabilities", source);
            } else {
                put_field(this, &name, value);
            }
        }
        return true;
    }
    let source = init.get_property("sourceCapabilities");
    if !source.is_undefined() {
        let source = if source.is_object()
            && !w3cos_core::class::instance_of(&source, &input_device_capabilities_class())
        {
            w3cos_core::class::construct(&input_device_capabilities_class(), vec![source])
        } else {
            source
        };
        put_field(this, "sourceCapabilities", source);
    }
    for name in members.iter() {
        let value = init.get_property(name);
        if !value.is_undefined() {
            put_field(this, name, value);
        }
    }
    true
}

#[derive(Clone, Copy)]
enum EventSubclass {
    Generic,
    Ui,
    Mouse,
    Keyboard,
    Pointer,
    Wheel,
    Focus,
    Input,
    Composition,
    Clipboard,
    Drag,
    Touch,
    Animation,
    Transition,
    Error,
    Progress,
    Message,
    HashChange,
    PopState,
    Close,
    Blob,
    Submit,
    FormData,
    Toggle,
    Command,
    PageTransition,
    PromiseRejection,
    SecurityPolicyViolation,
    Track,
    MediaStreamTrack,
    Storage,
    MediaQueryList,
}

fn require_init_field(init: &Value, name: &str, event_name: &str) {
    if init.get_property(name).is_undefined() {
        w3cos_core::throw_value(Value::object(HashMap::from([
            ("name".into(), Value::string("TypeError")),
            (
                "message".into(),
                Value::string(&format!("{event_name} requires {name}")),
            ),
        ])));
    }
}

fn install_subclass(this: &Value, args: &[Value], kind: EventSubclass) {
    install_event(this, args, false);
    let init = arg(args, 1);
    match kind {
        EventSubclass::Generic => {}
        EventSubclass::Ui => install_ui_fields(this, &init),
        EventSubclass::Mouse => {
            if !install_from_template(this, &init, 0) {
                install_mouse_fields(this, &init);
            } else {
                derive_mouse_coords_from_client(this, &init);
            }
        }
        EventSubclass::Keyboard => {
            install_ui_fields(this, &init);
            install_modifier_fields(this, &init);
            install_fields(
                this,
                &init,
                &[
                    ("key", Value::string("")),
                    ("code", Value::string("")),
                    ("location", Value::Number(0.0)),
                    ("repeat", Value::Bool(false)),
                    ("isComposing", Value::Bool(false)),
                    ("charCode", Value::Number(0.0)),
                    ("keyCode", Value::Number(0.0)),
                ],
            );
        }
        EventSubclass::Pointer => {
            if !install_from_template(this, &init, 1) {
                install_mouse_fields(this, &init);
                install_pointer_fields(this, &init);
            } else {
                derive_mouse_coords_from_client(this, &init);
            }
        }
        EventSubclass::Wheel => {
            install_mouse_fields(this, &init);
            install_fields(
                this,
                &init,
                &[
                    ("deltaX", Value::Number(0.0)),
                    ("deltaY", Value::Number(0.0)),
                    ("deltaZ", Value::Number(0.0)),
                    ("deltaMode", Value::Number(0.0)),
                    ("wheelDelta", Value::Number(0.0)),
                    ("wheelDeltaX", Value::Number(0.0)),
                    ("wheelDeltaY", Value::Number(0.0)),
                ],
            );
            for (name, value) in [
                ("DOM_DELTA_PIXEL", 0.0),
                ("DOM_DELTA_LINE", 1.0),
                ("DOM_DELTA_PAGE", 2.0),
            ] {
                this.set_property(name, Value::Number(value));
            }
        }
        EventSubclass::Focus => {
            install_ui_fields(this, &init);
            install_fields(this, &init, &[("relatedTarget", Value::Null)]);
        }
        EventSubclass::Input => {
            install_ui_fields(this, &init);
            install_fields(
                this,
                &init,
                &[
                    ("data", Value::Null),
                    ("isComposing", Value::Bool(false)),
                    ("inputType", Value::string("")),
                    ("dataTransfer", Value::Null),
                ],
            );
            this.set_property(
                "getTargetRanges",
                realm_event_function(|_, _| Value::array(vec![])),
            );
        }
        EventSubclass::Composition => {
            install_ui_fields(this, &init);
            install_fields(this, &init, &[("data", Value::string(""))]);
            this.set_property(
                "initCompositionEvent",
                realm_event_function(|_, _| Value::Undefined),
            );
        }
        EventSubclass::Clipboard => {
            install_fields(this, &init, &[("clipboardData", Value::Null)]);
        }
        EventSubclass::Drag => {
            install_mouse_fields(this, &init);
            install_fields(this, &init, &[("dataTransfer", Value::Null)]);
        }
        EventSubclass::Touch => {
            install_ui_fields(this, &init);
            install_modifier_fields(this, &init);
            install_fields(
                this,
                &init,
                &[
                    ("touches", Value::array(vec![])),
                    ("targetTouches", Value::array(vec![])),
                    ("changedTouches", Value::array(vec![])),
                ],
            );
            for property in ["touches", "targetTouches", "changedTouches"] {
                this.set_property(property, touch_list_value(this.get_property(property)));
            }
        }
        EventSubclass::Animation => install_fields(
            this,
            &init,
            &[
                ("animationName", Value::string("")),
                ("elapsedTime", Value::Number(0.0)),
                ("pseudoElement", Value::string("")),
                ("pseudoTarget", Value::Null),
            ],
        ),
        EventSubclass::Transition => install_fields(
            this,
            &init,
            &[
                ("propertyName", Value::string("")),
                ("elapsedTime", Value::Number(0.0)),
                ("pseudoElement", Value::string("")),
                ("pseudoTarget", Value::Null),
            ],
        ),
        EventSubclass::Error => install_fields(
            this,
            &init,
            &[
                ("message", Value::string("")),
                ("filename", Value::string("")),
                ("lineno", Value::Number(0.0)),
                ("colno", Value::Number(0.0)),
                ("error", Value::Null),
            ],
        ),
        EventSubclass::Progress => install_fields(
            this,
            &init,
            &[
                ("lengthComputable", Value::Bool(false)),
                ("loaded", Value::Number(0.0)),
                ("total", Value::Number(0.0)),
            ],
        ),
        EventSubclass::Message => install_fields(
            this,
            &init,
            &[
                ("data", Value::Null),
                ("origin", Value::string("")),
                ("lastEventId", Value::string("")),
                ("source", Value::Null),
                ("ports", Value::array(vec![])),
                ("userActivation", Value::Null),
            ],
        ),
        EventSubclass::HashChange => install_fields(
            this,
            &init,
            &[("oldURL", Value::string("")), ("newURL", Value::string(""))],
        ),
        EventSubclass::PopState => {
            install_fields(
                this,
                &init,
                &[
                    ("state", Value::Null),
                    ("hasUAVisualTransition", Value::Bool(false)),
                ],
            );
        }
        EventSubclass::Close => install_fields(
            this,
            &init,
            &[
                ("wasClean", Value::Bool(false)),
                ("code", Value::Number(0.0)),
                ("reason", Value::string("")),
            ],
        ),
        EventSubclass::Blob => {
            require_init_field(&init, "data", "BlobEvent");
            install_fields(
                this,
                &init,
                &[("data", Value::Null), ("timecode", Value::Number(0.0))],
            );
        }
        EventSubclass::Submit => {
            install_fields(this, &init, &[("submitter", Value::Null)]);
        }
        EventSubclass::FormData => {
            require_init_field(&init, "formData", "FormDataEvent");
            install_fields(this, &init, &[("formData", Value::Null)]);
        }
        EventSubclass::Toggle => install_fields(
            this,
            &init,
            &[
                ("oldState", Value::string("")),
                ("newState", Value::string("")),
                ("source", Value::Null),
            ],
        ),
        EventSubclass::Command => install_fields(
            this,
            &init,
            &[("source", Value::Null), ("command", Value::string(""))],
        ),
        EventSubclass::PageTransition => {
            install_fields(this, &init, &[("persisted", Value::Bool(false))]);
        }
        EventSubclass::PromiseRejection => {
            require_init_field(&init, "promise", "PromiseRejectionEvent");
            install_fields(
                this,
                &init,
                &[("promise", Value::Undefined), ("reason", Value::Undefined)],
            );
        }
        EventSubclass::SecurityPolicyViolation => install_fields(
            this,
            &init,
            &[
                ("documentURI", Value::string("")),
                ("referrer", Value::string("")),
                ("blockedURI", Value::string("")),
                ("violatedDirective", Value::string("")),
                ("effectiveDirective", Value::string("")),
                ("originalPolicy", Value::string("")),
                ("sourceFile", Value::string("")),
                ("sample", Value::string("")),
                ("disposition", Value::string("report")),
                ("statusCode", Value::Number(0.0)),
                ("lineNumber", Value::Number(0.0)),
                ("columnNumber", Value::Number(0.0)),
            ],
        ),
        EventSubclass::Track => {
            install_fields(this, &init, &[("track", Value::Null)]);
        }
        EventSubclass::MediaStreamTrack => {
            require_init_field(&init, "track", "MediaStreamTrackEvent");
            install_fields(this, &init, &[("track", Value::Null)]);
        }
        EventSubclass::Storage => {
            install_fields(
                this,
                &init,
                &[
                    ("key", Value::Null),
                    ("oldValue", Value::Null),
                    ("newValue", Value::Null),
                    ("url", Value::string("")),
                    ("storageArea", Value::Null),
                ],
            );
            this.set_property(
                "initStorageEvent",
                realm_event_function(|this, args| {
                    this.call_method("initEvent", args.iter().take(3).cloned().collect());
                    for (index, name) in ["key", "oldValue", "newValue", "url", "storageArea"]
                        .iter()
                        .enumerate()
                    {
                        if let Some(value) = args.get(index + 3) {
                            this.set_property(name, value.clone());
                        }
                    }
                    Value::Undefined
                }),
            );
        }
        EventSubclass::MediaQueryList => {
            install_fields(
                this,
                &init,
                &[
                    ("matches", Value::Bool(false)),
                    ("media", Value::string("")),
                ],
            );
        }
    }
}

fn subclass_kind(name: &str) -> EventSubclass {
    match name {
        "UIEvent" => EventSubclass::Ui,
        "MouseEvent" => EventSubclass::Mouse,
        "KeyboardEvent" => EventSubclass::Keyboard,
        "PointerEvent" => EventSubclass::Pointer,
        "WheelEvent" => EventSubclass::Wheel,
        "FocusEvent" => EventSubclass::Focus,
        "InputEvent" => EventSubclass::Input,
        "CompositionEvent" => EventSubclass::Composition,
        "ClipboardEvent" => EventSubclass::Clipboard,
        "DragEvent" => EventSubclass::Drag,
        "TouchEvent" => EventSubclass::Touch,
        "AnimationEvent" => EventSubclass::Animation,
        "TransitionEvent" => EventSubclass::Transition,
        "ErrorEvent" => EventSubclass::Error,
        "ProgressEvent" => EventSubclass::Progress,
        "MessageEvent" => EventSubclass::Message,
        "HashChangeEvent" => EventSubclass::HashChange,
        "PopStateEvent" => EventSubclass::PopState,
        "CloseEvent" => EventSubclass::Close,
        "BlobEvent" => EventSubclass::Blob,
        "SubmitEvent" => EventSubclass::Submit,
        "FormDataEvent" => EventSubclass::FormData,
        "ToggleEvent" => EventSubclass::Toggle,
        "CommandEvent" => EventSubclass::Command,
        "PageTransitionEvent" => EventSubclass::PageTransition,
        "PromiseRejectionEvent" => EventSubclass::PromiseRejection,
        "SecurityPolicyViolationEvent" => EventSubclass::SecurityPolicyViolation,
        "TrackEvent" => EventSubclass::Track,
        "MediaStreamTrackEvent" => EventSubclass::MediaStreamTrack,
        "StorageEvent" => EventSubclass::Storage,
        "MediaQueryListEvent" => EventSubclass::MediaQueryList,
        _ => EventSubclass::Generic,
    }
}

fn subclass_parent(name: &str) -> &'static str {
    match name {
        "MouseEvent" | "KeyboardEvent" | "FocusEvent" | "InputEvent" | "CompositionEvent"
        | "TouchEvent" => "UIEvent",
        "PointerEvent" | "WheelEvent" | "DragEvent" => "MouseEvent",
        _ => "Event",
    }
}

fn generic_event_members(name: &str) -> &'static str {
    match name {
        "AnimationPlaybackEvent" => "currentTime timelineTime",
        "AudioProcessingEvent" => "inputBuffer outputBuffer playbackTime",
        "BeforeInstallPromptEvent" => "platforms prompt userChoice",
        "BeforeUnloadEvent" => "returnValue",
        "CharacterBoundsUpdateEvent" => "rangeEnd rangeStart",
        "ClipboardChangeEvent" => "changeId types",
        "ContentVisibilityAutoStateChangeEvent" => "skipped",
        "DocumentPictureInPictureEvent" => "window",
        "FontFaceSetLoadEvent" => "fontfaces",
        "GPUUncapturedErrorEvent" => "error",
        "HIDConnectionEvent" => "device",
        "InterestEvent" => "source",
        "MediaEncryptedEvent" => "initData initDataType",
        "MediaStreamEvent" => "stream",
        "OfflineAudioCompletionEvent" => "renderedBuffer",
        "PaymentMethodChangeEvent" => "methodDetails methodName",
        "PaymentRequestUpdateEvent" => "updateWith",
        "PictureInPictureEvent" => "pictureInPictureWindow",
        "RTCDTMFToneChangeEvent" => "tone",
        "RTCDataChannelEvent" => "channel",
        "RTCErrorEvent" => "error",
        "RTCPeerConnectionIceErrorEvent" => "address errorCode errorText hostCandidate port url",
        "RTCPeerConnectionIceEvent" => "candidate",
        "RTCTrackEvent" => "receiver streams track transceiver",
        "SnapEvent" => "snapTargetBlock snapTargetInline",
        "SpeechRecognitionErrorEvent" => "error message",
        "SpeechRecognitionEvent" => "resultIndex results",
        "SpeechSynthesisErrorEvent" => "error",
        "SpeechSynthesisEvent" => "charIndex charLength elapsedTime name utterance",
        "TaskPriorityChangeEvent" => "previousPriority",
        "TextEvent" => "data initTextEvent",
        "TextFormatUpdateEvent" => "getTextFormats",
        "TextUpdateEvent" => "selectionEnd selectionStart text updateRangeEnd updateRangeStart",
        "WebGLContextEvent" => "statusMessage",
        "WindowControlsOverlayGeometryChangeEvent" => "titlebarAreaRect visible",
        "XRInputSourceEvent" => "frame inputSource",
        "XRInputSourcesChangeEvent" => "added removed session",
        "XRLayerEvent" => "layer",
        "XRReferenceSpaceEvent" => "referenceSpace transform",
        "XRSessionEvent" => "session",
        "XRVisibilityMaskChangeEvent" => "eye index indices session vertices",
        _ => "",
    }
}

fn subclass_prototype_members(name: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match name {
        "UIEvent" => (
            &["initUIEvent"],
            &[
                "detail",
                "pseudoTarget",
                "sourceCapabilities",
                "view",
                "which",
            ],
        ),
        "MouseEvent" => (
            &["getModifierState", "initMouseEvent"],
            &[
                "altKey",
                "button",
                "buttons",
                "clientX",
                "clientY",
                "ctrlKey",
                "fromElement",
                "layerX",
                "layerY",
                "metaKey",
                "movementX",
                "movementY",
                "offsetX",
                "offsetY",
                "pageX",
                "pageY",
                "relatedTarget",
                "screenX",
                "screenY",
                "shiftKey",
                "toElement",
                "x",
                "y",
            ],
        ),
        "KeyboardEvent" => (
            &["getModifierState", "initKeyboardEvent"],
            &[
                "DOM_KEY_LOCATION_LEFT",
                "DOM_KEY_LOCATION_NUMPAD",
                "DOM_KEY_LOCATION_RIGHT",
                "DOM_KEY_LOCATION_STANDARD",
                "altKey",
                "charCode",
                "code",
                "ctrlKey",
                "isComposing",
                "key",
                "keyCode",
                "location",
                "metaKey",
                "repeat",
                "shiftKey",
            ],
        ),
        "PointerEvent" => (
            &["getCoalescedEvents", "getPredictedEvents"],
            &[
                "altitudeAngle",
                "azimuthAngle",
                "height",
                "isPrimary",
                "persistentDeviceId",
                "pointerId",
                "pointerType",
                "pressure",
                "tangentialPressure",
                "tiltX",
                "tiltY",
                "twist",
                "width",
            ],
        ),
        "WheelEvent" => (
            &[],
            &[
                "DOM_DELTA_LINE",
                "DOM_DELTA_PAGE",
                "DOM_DELTA_PIXEL",
                "deltaMode",
                "deltaX",
                "deltaY",
                "deltaZ",
                "wheelDelta",
                "wheelDeltaX",
                "wheelDeltaY",
            ],
        ),
        "FocusEvent" => (&[], &["relatedTarget"]),
        "InputEvent" => (
            &["getTargetRanges"],
            &["data", "dataTransfer", "inputType", "isComposing"],
        ),
        "CompositionEvent" => (&["initCompositionEvent"], &["data"]),
        "ClipboardEvent" => (&[], &["clipboardData"]),
        "DragEvent" => (&[], &["dataTransfer"]),
        "TouchEvent" => (
            &[],
            &[
                "altKey",
                "changedTouches",
                "ctrlKey",
                "metaKey",
                "shiftKey",
                "targetTouches",
                "touches",
            ],
        ),
        "AnimationEvent" => (
            &[],
            &[
                "animationName",
                "elapsedTime",
                "pseudoElement",
                "pseudoTarget",
            ],
        ),
        "TransitionEvent" => (
            &[],
            &[
                "elapsedTime",
                "propertyName",
                "pseudoElement",
                "pseudoTarget",
            ],
        ),
        "ErrorEvent" => (&[], &["colno", "error", "filename", "lineno", "message"]),
        "ProgressEvent" => (&[], &["lengthComputable", "loaded", "total"]),
        "MessageEvent" => (
            &["initMessageEvent"],
            &[
                "data",
                "lastEventId",
                "origin",
                "ports",
                "source",
                "userActivation",
            ],
        ),
        "HashChangeEvent" => (&[], &["newURL", "oldURL"]),
        "PopStateEvent" => (&[], &["hasUAVisualTransition", "state"]),
        "CloseEvent" => (&[], &["code", "reason", "wasClean"]),
        "BlobEvent" => (&[], &["data", "timecode"]),
        "SubmitEvent" => (&[], &["submitter"]),
        "FormDataEvent" => (&[], &["formData"]),
        "ToggleEvent" => (&[], &["newState", "oldState", "source"]),
        "CommandEvent" => (&[], &["command", "source"]),
        "PageTransitionEvent" => (&[], &["persisted"]),
        "PromiseRejectionEvent" => (&[], &["promise", "reason"]),
        "SecurityPolicyViolationEvent" => (
            &[],
            &[
                "blockedURI",
                "columnNumber",
                "disposition",
                "documentURI",
                "effectiveDirective",
                "lineNumber",
                "originalPolicy",
                "referrer",
                "sample",
                "sourceFile",
                "statusCode",
                "violatedDirective",
            ],
        ),
        "TrackEvent" | "MediaStreamTrackEvent" => (&[], &["track"]),
        "StorageEvent" => (
            &["initStorageEvent"],
            &["key", "newValue", "oldValue", "storageArea", "url"],
        ),
        "MediaQueryListEvent" => (&[], &["matches", "media"]),
        _ => (&[], &[]),
    }
}

fn install_prototype_members(prototype: &Value, methods: &[&str], properties: &[&str]) {
    for method in methods {
        let returns_array = matches!(
            *method,
            "getCoalescedEvents" | "getPredictedEvents" | "getTargetRanges"
        );
        prototype.set_property(
            method,
            realm_event_function(move |_, _| {
                if returns_array {
                    Value::array(vec![])
                } else {
                    Value::Undefined
                }
            }),
        );
    }
    for property in properties {
        prototype.set_property(property, Value::Undefined);
    }
}

fn build_event_subclasses() -> HashMap<String, Value> {
    let mut constructors = HashMap::new();
    for name in EVENT_SUBCLASS_NAMES {
        let kind = subclass_kind(name);
        let event_name = *name;
        let constructor = realm_event_function(move |this, args| {
            install_subclass(&this, &args, kind);
            let init = arg(&args, 1);
            for member in generic_event_members(event_name).split_whitespace() {
                let value = init_value(&init, member, Value::Undefined);
                this.set_property(member, value);
            }
            Value::Undefined
        });
        constructor.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", constructor.clone());
        let (methods, properties) = subclass_prototype_members(name);
        install_prototype_members(&prototype, methods, properties);
        for member in generic_event_members(name).split_whitespace() {
            prototype.set_property(member, Value::Undefined);
        }
        constructor.set_property("prototype", prototype);
        if *name == "WheelEvent" {
            for (constant, value) in [
                ("DOM_DELTA_PIXEL", 0.0),
                ("DOM_DELTA_LINE", 1.0),
                ("DOM_DELTA_PAGE", 2.0),
            ] {
                constructor.set_property(constant, Value::Number(value));
            }
        }
        if *name == "KeyboardEvent" {
            for (constant, value) in [
                ("DOM_KEY_LOCATION_STANDARD", 0.0),
                ("DOM_KEY_LOCATION_LEFT", 1.0),
                ("DOM_KEY_LOCATION_RIGHT", 2.0),
                ("DOM_KEY_LOCATION_NUMPAD", 3.0),
            ] {
                constructor.set_property(constant, Value::Number(value));
            }
        }
        constructors.insert((*name).to_string(), constructor);
    }
    for name in EVENT_SUBCLASS_NAMES {
        let parent_prototype = if subclass_parent(name) == "Event" {
            event_class().get_property("prototype")
        } else {
            constructors[subclass_parent(name)].get_property("prototype")
        };
        w3cos_core::class::set_prototype_of(
            &constructors[*name].get_property("prototype"),
            &parent_prototype,
        );
    }
    constructors
}

pub fn event_subclass_class(name: &str) -> Value {
    EVENT_SUBCLASSES.with(|slot| {
        if slot.borrow().is_none() {
            *slot.borrow_mut() = Some(build_event_subclasses());
        }
        slot.borrow()
            .as_ref()
            .and_then(|constructors| constructors.get(name))
            .cloned()
            .unwrap_or(Value::Undefined)
    })
}

fn make_event_constructor(custom: bool) -> Value {
    let constructor = realm_event_function(move |this, args| {
        install_event(&this, &args, custom);
        if custom {
            this.set_property(
                "initCustomEvent",
                realm_event_function(|this, args| {
                    this.call_method("initEvent", args.iter().take(3).cloned().collect());
                    let detail = arg(&args, 3);
                    if with_event_slot_mut(&this, |slot| slot.detail = detail.clone()).is_none() {
                        this.set_property("detail", detail);
                    }
                    Value::Undefined
                }),
            );
        }
        Value::Undefined
    });
    constructor.set_property(
        "name",
        Value::string(if custom { "CustomEvent" } else { "Event" }),
    );
    let prototype = Value::object(HashMap::new());
    prototype.set_property("constructor", constructor.clone());
    if custom {
        install_prototype_members(&prototype, &["initCustomEvent"], &["detail"]);
        prototype.set_property(
            "__w3cos_getter_detail",
            realm_event_function(|this, _| {
                with_event_slot(&this, |slot| slot.detail.clone()).unwrap_or(Value::Null)
            }),
        );
        w3cos_core::class::set_prototype_of(&prototype, &event_class().get_property("prototype"));
    } else {
        install_prototype_members(
            &prototype,
            &[],
            &[
                "bubbles",
                "cancelable",
                "composed",
                "currentTarget",
                "eventPhase",
                "returnValue",
                "srcElement",
                "target",
                "timeStamp",
                "type",
            ],
        );
        install_event_prototype(&prototype);
    }
    constructor.set_property("prototype", prototype);
    for (name, value) in [
        ("NONE", 0.0),
        ("CAPTURING_PHASE", 1.0),
        ("AT_TARGET", 2.0),
        ("BUBBLING_PHASE", 3.0),
    ] {
        constructor.set_property(name, Value::Number(value));
    }
    constructor
}

pub fn event_class() -> Value {
    let _ = w3cos_core::class::install_fast_construct(try_fast_event_construct);
    EVENT_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = make_event_constructor(false);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn custom_event_class() -> Value {
    CUSTOM_EVENT_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = make_event_constructor(true);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn event_target_class() -> Value {
    EVENT_TARGET_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = make_event_target_class();
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn make_event_target_class() -> Value {
    let constructor = realm_event_function(|this, _| {
        let listeners: Rc<RefCell<Vec<Listener>>> = Rc::new(RefCell::new(Vec::new()));

        let state = listeners.clone();
        this.set_property(
            "addEventListener",
            realm_event_function(move |_, args| {
                let type_name = arg(&args, 0).to_js_string();
                let callback = arg(&args, 1);
                let options = arg(&args, 2);
                if type_name.is_empty() || !listener_is_callable(&callback) {
                    return Value::Undefined;
                }
                let capture = bool_option(&options, "capture");
                let mut listeners = state.borrow_mut();
                if !listeners.iter().any(|listener| {
                    listener.type_name == type_name
                        && listener.capture == capture
                        && listener.callback.strict_eq(&callback)
                }) {
                    listeners.push(Listener {
                        type_name,
                        callback,
                        capture,
                        once: bool_option(&options, "once"),
                    });
                }
                Value::Undefined
            }),
        );

        let state = listeners.clone();
        this.set_property(
            "removeEventListener",
            realm_event_function(move |_, args| {
                let type_name = arg(&args, 0).to_js_string();
                let callback = arg(&args, 1);
                let capture = bool_option(&arg(&args, 2), "capture");
                state.borrow_mut().retain(|listener| {
                    listener.type_name != type_name
                        || listener.capture != capture
                        || !listener.callback.strict_eq(&callback)
                });
                Value::Undefined
            }),
        );

        let state = listeners.clone();
        this.set_property(
            "dispatchEvent",
            realm_event_function(move |this, args| {
                let event = arg(&args, 0);
                let type_name = event.get_property("type").to_js_string();
                if type_name.is_empty() || type_name == "undefined" {
                    return Value::Bool(true);
                }

                event.set_property("target", this.clone());
                event.set_property("srcElement", this.clone());
                event.set_property("currentTarget", this.clone());
                event.set_property("eventPhase", Value::Number(2.0));
                event.set_property("__sp", Value::Bool(false));
                event.set_property("__sip", Value::Bool(false));

                let property_handler = this.get_property(&format!("on{type_name}"));
                if listener_is_callable(&property_handler) {
                    invoke_listener(&property_handler, &this, event.clone());
                }

                let snapshot = state.borrow().clone();
                for listener in snapshot
                    .iter()
                    .filter(|listener| listener.type_name == type_name)
                {
                    if event.get_property("__sip").to_bool() {
                        break;
                    }
                    if listener.once {
                        state.borrow_mut().retain(|registered| {
                            registered.type_name != listener.type_name
                                || registered.capture != listener.capture
                                || !registered.callback.strict_eq(&listener.callback)
                        });
                    }
                    invoke_listener(&listener.callback, &this, event.clone());
                }

                event.set_property("currentTarget", Value::Null);
                event.set_property("eventPhase", Value::Number(0.0));
                Value::Bool(!event.get_property("__pd").to_bool())
            }),
        );
        this.set_property(
            "when",
            realm_event_function(|this, args| {
                let type_name = arg(&args, 0).to_js_string();
                let options = arg(&args, 1);
                crate::observable_web::observable_from_producer(realm_event_function(
                    move |_, args| {
                        let subscriber = arg(&args, 0);
                        let subscriber_for_event = subscriber.clone();
                        let listener = realm_event_function(move |_, args| {
                            subscriber_for_event.call_method("next", vec![arg(&args, 0)]);
                            Value::Undefined
                        });
                        this.call_method(
                            "addEventListener",
                            vec![Value::string(&type_name), listener.clone(), options.clone()],
                        );
                        let target = this.clone();
                        let teardown_type = type_name.clone();
                        subscriber.call_method(
                            "addTeardown",
                            vec![realm_event_function(move |_, _| {
                                target.call_method(
                                    "removeEventListener",
                                    vec![Value::string(&teardown_type), listener.clone()],
                                );
                                Value::Undefined
                            })],
                        );
                        Value::Undefined
                    },
                ))
            }),
        );
        EVENT_TARGET_INSTANCES.with(|instances| {
            instances.borrow_mut().push(EventTargetBinding {
                value: this,
                listeners,
            });
        });
        Value::Undefined
    });
    constructor.set_property("name", Value::string("EventTarget"));
    let prototype = Value::object(HashMap::new());
    prototype.set_property("constructor", constructor.clone());
    install_prototype_members(
        &prototype,
        &[
            "addEventListener",
            "dispatchEvent",
            "removeEventListener",
            "when",
        ],
        &[],
    );
    constructor.set_property("prototype", prototype);
    constructor
}

pub(crate) fn reset_realm() {
    GET_MODIFIER_STATE.with(|slot| *slot.borrow_mut() = None);
    POINTER_EVENT_METHODS.with(|slot| *slot.borrow_mut() = None);
    EVENT_TEMPLATES.with(|slot| *slot.borrow_mut() = [None, None]);
    EVENT_SLOTS.with(|slots| slots.borrow_mut().clear());
    EVENT_POOL.with(|pool| *pool.borrow_mut() = None);
    MOUSE_POOL.with(|pool| *pool.borrow_mut() = None);
    POINTER_POOL.with(|pool| *pool.borrow_mut() = None);
    FAST_EVENT_HANDLE.with(|cell| cell.set(u32::MAX));
    FAST_EVENT_PROTO.with(|slot| *slot.borrow_mut() = None);
    FAST_MOUSE_HANDLE.with(|cell| cell.set(u32::MAX));
    FAST_POINTER_HANDLE.with(|cell| cell.set(u32::MAX));
    FAST_MOUSE_PROTO.with(|slot| *slot.borrow_mut() = None);
    FAST_POINTER_PROTO.with(|slot| *slot.borrow_mut() = None);
    let bindings =
        EVENT_TARGET_INSTANCES.with(|instances| std::mem::take(&mut *instances.borrow_mut()));
    for binding in bindings {
        binding.listeners.borrow_mut().clear();
        let properties = if let Some(object) = binding.value.as_object() {
            object.borrow().keys()
        } else if let Some(function) = binding.value.as_function() {
            function.keys()
        } else {
            Vec::new()
        };
        for property in properties {
            if property.starts_with("on")
                && listener_is_callable(&binding.value.get_property(&property))
            {
                binding.value.set_property(&property, Value::Null);
            }
        }
        for method in [
            "addEventListener",
            "removeEventListener",
            "dispatchEvent",
            "when",
        ] {
            binding.value.set_property(method, Value::Undefined);
        }
    }

    EVENT_SUBCLASSES.with(|slot| {
        slot.borrow_mut().take();
    });
    for slot in [
        &EVENT_CLASS,
        &CUSTOM_EVENT_CLASS,
        &EVENT_TARGET_CLASS,
        &TOUCH_CLASS,
        &TOUCH_LIST_CLASS,
        &INPUT_DEVICE_CAPABILITIES_CLASS,
    ] {
        slot.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn mouse_event_page_offset_xy_default_to_client_coordinates() {
        for name in ["MouseEvent", "PointerEvent"] {
            let init = Value::object(HashMap::from([
                ("clientX".to_string(), Value::Number(662.0)),
                ("clientY".to_string(), Value::Number(375.0)),
            ]));
            let ev = w3cos_core::class::construct(
                &event_subclass_class(name),
                vec![Value::string("mousedown"), init],
            );
            for (prop, want) in [
                ("pageX", 662.0),
                ("pageY", 375.0),
                ("offsetX", 662.0),
                ("offsetY", 375.0),
                ("x", 662.0),
                ("y", 375.0),
            ] {
                assert_eq!(ev.get_property(prop).to_number(), want, "{name}.{prop}");
            }
            // Explicit init values win over the derived defaults.
            let init = Value::object(HashMap::from([
                ("clientX".to_string(), Value::Number(10.0)),
                ("pageX".to_string(), Value::Number(99.0)),
            ]));
            let ev = w3cos_core::class::construct(
                &event_subclass_class(name),
                vec![Value::string("mousedown"), init],
            );
            assert_eq!(ev.get_property("pageX").to_number(), 99.0);
            assert_eq!(ev.get_property("x").to_number(), 10.0);
        }
        let plain = w3cos_core::class::construct(
            &event_subclass_class("MouseEvent"),
            vec![Value::string("click")],
        );
        assert_eq!(plain.get_property("pageX").to_number(), 0.0);
    }

    #[test]
    fn event_classes_expose_browser_prototype_members() {
        for method in [
            "composedPath",
            "initEvent",
            "preventDefault",
            "stopImmediatePropagation",
            "stopPropagation",
        ] {
            assert!(
                event_class()
                    .get_property("prototype")
                    .get_property(method)
                    .is_function()
            );
        }
        for (name, method) in [
            ("InputEvent", "getTargetRanges"),
            ("KeyboardEvent", "getModifierState"),
            ("MessageEvent", "initMessageEvent"),
            ("MouseEvent", "initMouseEvent"),
            ("PointerEvent", "getCoalescedEvents"),
            ("StorageEvent", "initStorageEvent"),
            ("UIEvent", "initUIEvent"),
        ] {
            assert!(
                event_subclass_class(name)
                    .get_property("prototype")
                    .get_property(method)
                    .is_function(),
                "{name}.{method} should be exposed on the prototype"
            );
        }
        assert!(
            event_target_class()
                .get_property("prototype")
                .get_property("when")
                .is_function()
        );
    }

    #[test]
    fn pointer_events_from_boilerplate_keep_members_independent() {
        let class = event_subclass_class("PointerEvent");
        let init = Value::object(HashMap::from([
            ("bubbles".to_string(), Value::Bool(true)),
            ("clientX".to_string(), Value::Number(7.0)),
            ("pointerType".to_string(), Value::string("pen")),
        ]));
        let first =
            w3cos_core::class::construct(&class, vec![Value::string("pointermove"), init.clone()]);
        let second = w3cos_core::class::construct(&class, vec![Value::string("pointerdown")]);
        assert_eq!(first.get_property("clientX"), Value::Number(7.0));
        assert_eq!(first.get_property("pointerType").to_js_string(), "pen");
        assert_eq!(first.get_property("width"), Value::Number(1.0));
        assert_eq!(first.get_property("bubbles"), Value::Bool(true));
        assert_eq!(second.get_property("clientX"), Value::Number(0.0));
        assert_eq!(second.get_property("pointerType").to_js_string(), "");
        assert_eq!(second.get_property("type").to_js_string(), "pointerdown");
        first.set_property("clientY", Value::Number(9.0));
        let third = w3cos_core::class::construct(&class, vec![Value::string("pointerup")]);
        assert_eq!(third.get_property("clientY"), Value::Number(0.0));
        assert!(first.get_property("getCoalescedEvents").is_function());
        assert!(
            first
                .get_property("getModifierState")
                .strict_eq(&second.get_property("getModifierState"))
        );
        let mouse = w3cos_core::class::construct(
            &event_subclass_class("MouseEvent"),
            vec![Value::string("click"), init],
        );
        assert_eq!(mouse.get_property("clientX"), Value::Number(7.0));
        assert!(mouse.get_property("pointerType").is_undefined());

        // Members inherited by the dictionary still convert ([[Get]] walks
        // the chain), and accessor members still run.
        let base = Value::object(HashMap::from([("clientY".to_string(), Value::Number(5.0))]));
        let derived = Value::object(HashMap::new());
        w3cos_core::class::set_prototype_of(&derived, &base);
        derived.set_property(
            "__w3cos_getter_clientX",
            realm_event_function(|_, _| Value::Number(11.0)),
        );
        let inherited = w3cos_core::class::construct(
            &event_subclass_class("PointerEvent"),
            vec![Value::string("pointermove"), derived],
        );
        assert_eq!(inherited.get_property("clientY"), Value::Number(5.0));
        assert_eq!(inherited.get_property("clientX"), Value::Number(11.0));

        // A discarded instance can be reconstructed without leaking members
        // from the previous dictionary.
        let recycled = w3cos_core::class::construct(
            &class,
            vec![
                Value::string("pointermove"),
                Value::object(HashMap::from([
                    ("clientX".to_string(), Value::Number(3.0)),
                    ("bubbles".to_string(), Value::Bool(true)),
                ])),
            ],
        );
        assert_eq!(recycled.get_property("clientX"), Value::Number(3.0));
        drop(recycled);
        let fresh = w3cos_core::class::construct(&class, vec![Value::string("pointerdown")]);
        assert_eq!(fresh.get_property("clientX"), Value::Number(0.0));
        assert!(!fresh.get_property("bubbles").to_bool());
        let held = w3cos_core::class::construct(&class, vec![Value::string("pointermove")]);
        let independent = w3cos_core::class::construct(&class, vec![Value::string("pointerdown")]);
        assert!(!held.strict_eq(&independent));
        assert_eq!(held.get_property("type").to_js_string(), "pointermove");
        assert_eq!(
            independent.get_property("type").to_js_string(),
            "pointerdown"
        );
        let mutated = w3cos_core::class::construct(&class, vec![Value::string("pointermove")]);
        let other = Value::object(HashMap::new());
        w3cos_core::class::set_prototype_of(&mutated, &other);
        drop(mutated);
        let restored = w3cos_core::class::construct(&class, vec![Value::string("pointerup")]);
        assert!(w3cos_core::class::instance_of(&restored, &class));
        assert_eq!(
            w3cos_core::class::get_prototype_of(&restored),
            class.get_property("prototype")
        );
    }

    #[test]
    fn event_target_when_returns_observable_and_subscribes() {
        let target = w3cos_core::class::construct(&event_target_class(), vec![]);
        let observable = target.call_method("when", vec![Value::string("tick")]);
        assert!(w3cos_core::class::instance_of(
            &observable,
            &crate::observable_web::observable_class()
        ));
        let calls = Rc::new(Cell::new(0));
        let calls_for_next = Rc::clone(&calls);
        let result = observable.call_method(
            "subscribe",
            vec![Value::function(move |_, _| {
                calls_for_next.set(calls_for_next.get() + 1);
                Value::Undefined
            })],
        );
        assert!(result.is_undefined());
        let event = w3cos_core::class::construct(&event_class(), vec![Value::string("tick")]);
        target.call_method("dispatchEvent", vec![event]);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn event_target_dispatches_cancelable_custom_events_and_once_listeners() {
        let target_class = event_target_class();
        let target = w3cos_core::class::construct(&target_class, vec![]);
        let custom_event_class = custom_event_class();
        let event = w3cos_core::class::construct(
            &custom_event_class,
            vec![
                Value::string("ready"),
                Value::object(HashMap::from([
                    ("detail".to_string(), Value::string("payload")),
                    ("cancelable".to_string(), Value::Bool(true)),
                ])),
            ],
        );

        let calls = Rc::new(Cell::new(0));
        let calls_for_listener = calls.clone();
        let target_for_listener = target.clone();
        target.call_method(
            "addEventListener",
            vec![
                Value::string("ready"),
                Value::function(move |this, args| {
                    calls_for_listener.set(calls_for_listener.get() + 1);
                    assert!(this.strict_eq(&target_for_listener));
                    assert_eq!(
                        arg(&args, 0).get_property("detail").to_js_string(),
                        "payload"
                    );
                    arg(&args, 0).call_method("preventDefault", vec![]);
                    Value::Undefined
                }),
                Value::object(HashMap::from([("once".to_string(), Value::Bool(true))])),
            ],
        );

        assert!(
            !target
                .call_method("dispatchEvent", vec![event.clone()])
                .to_bool()
        );
        assert!(event.get_property("defaultPrevented").to_bool());
        assert!(event.get_property("target").strict_eq(&target));
        assert_eq!(calls.get(), 1);
        assert!(!target.call_method("dispatchEvent", vec![event]).to_bool());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn remove_event_listener_uses_callback_identity() {
        let target = w3cos_core::class::construct(&event_target_class(), vec![]);
        let calls = Rc::new(Cell::new(0));
        let calls_for_listener = calls.clone();
        let listener = Value::function(move |_, _| {
            calls_for_listener.set(calls_for_listener.get() + 1);
            Value::Undefined
        });
        target.call_method(
            "addEventListener",
            vec![Value::string("tick"), listener.clone()],
        );
        target.call_method("removeEventListener", vec![Value::string("tick"), listener]);
        let event = w3cos_core::class::construct(&event_class(), vec![Value::string("tick")]);
        assert!(target.call_method("dispatchEvent", vec![event]).to_bool());
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn event_subclasses_expose_fields_and_prototype_hierarchy() {
        let keyboard_class = event_subclass_class("KeyboardEvent");
        let keyboard = w3cos_core::class::construct(
            &keyboard_class,
            vec![
                Value::string("keydown"),
                Value::object(HashMap::from([
                    ("key".to_string(), Value::string("Enter")),
                    ("code".to_string(), Value::string("Enter")),
                    ("ctrlKey".to_string(), Value::Bool(true)),
                    ("repeat".to_string(), Value::Bool(true)),
                ])),
            ],
        );
        assert_eq!(keyboard.get_property("key").to_js_string(), "Enter");
        assert_eq!(keyboard.get_property("code").to_js_string(), "Enter");
        assert!(keyboard.get_property("repeat").to_bool());
        assert!(
            keyboard
                .call_method("getModifierState", vec![Value::string("Control")])
                .to_bool()
        );
        assert!(w3cos_core::class::instance_of(
            &keyboard,
            &event_subclass_class("UIEvent")
        ));
        assert!(w3cos_core::class::instance_of(&keyboard, &event_class()));

        let pointer = w3cos_core::class::construct(
            &event_subclass_class("PointerEvent"),
            vec![
                Value::string("pointerdown"),
                Value::object(HashMap::from([
                    ("clientX".to_string(), Value::Number(12.0)),
                    ("pointerId".to_string(), Value::Number(7.0)),
                    ("pointerType".to_string(), Value::string("pen")),
                    ("pressure".to_string(), Value::Number(0.5)),
                ])),
            ],
        );
        assert_eq!(pointer.get_property("clientX").to_number(), 12.0);
        assert_eq!(pointer.get_property("pointerId").to_number(), 7.0);
        assert_eq!(pointer.get_property("pointerType").to_js_string(), "pen");
        assert_eq!(pointer.get_property("pressure").to_number(), 0.5);
        assert!(w3cos_core::class::instance_of(
            &pointer,
            &event_subclass_class("MouseEvent")
        ));
        assert!(w3cos_core::class::instance_of(&pointer, &event_class()));

        let input = w3cos_core::class::construct(
            &event_subclass_class("InputEvent"),
            vec![
                Value::string("input"),
                Value::object(HashMap::from([
                    ("data".to_string(), Value::string("x")),
                    ("inputType".to_string(), Value::string("insertText")),
                    ("isComposing".to_string(), Value::Bool(true)),
                ])),
            ],
        );
        assert_eq!(input.get_property("data").to_js_string(), "x");
        assert_eq!(input.get_property("inputType").to_js_string(), "insertText");
        assert!(input.get_property("isComposing").to_bool());
        assert_eq!(
            input
                .call_method("getTargetRanges", vec![])
                .get_property("length")
                .to_number(),
            0.0
        );
    }

    #[test]
    fn extended_event_subclasses_validate_and_expose_standard_fields() {
        let close = w3cos_core::class::construct(
            &event_subclass_class("CloseEvent"),
            vec![
                Value::string("close"),
                Value::object(HashMap::from([
                    ("wasClean".into(), Value::Bool(true)),
                    ("code".into(), Value::Number(1000.0)),
                    ("reason".into(), Value::string("done")),
                ])),
            ],
        );
        assert!(close.get_property("wasClean").to_bool());
        assert_eq!(close.get_property("code"), 1000.into());
        assert_eq!(close.get_property("reason"), Value::string("done"));
        assert!(w3cos_core::class::instance_of(&close, &event_class()));

        let toggle = w3cos_core::class::construct(
            &event_subclass_class("ToggleEvent"),
            vec![
                Value::string("toggle"),
                Value::object(HashMap::from([
                    ("oldState".into(), Value::string("closed")),
                    ("newState".into(), Value::string("open")),
                ])),
            ],
        );
        assert_eq!(toggle.get_property("oldState"), Value::string("closed"));
        assert_eq!(toggle.get_property("newState"), Value::string("open"));

        let storage = w3cos_core::class::construct(
            &event_subclass_class("StorageEvent"),
            vec![Value::string("storage")],
        );
        storage.call_method(
            "initStorageEvent",
            vec![
                Value::string("storage"),
                Value::Bool(false),
                Value::Bool(false),
                Value::string("key"),
                Value::string("old"),
                Value::string("new"),
                Value::string("https://example.test"),
                Value::Null,
            ],
        );
        assert_eq!(storage.get_property("key"), Value::string("key"));
        assert_eq!(storage.get_property("newValue"), Value::string("new"));

        for (name, field) in [
            ("BlobEvent", "data"),
            ("FormDataEvent", "formData"),
            ("PromiseRejectionEvent", "promise"),
            ("MediaStreamTrackEvent", "track"),
        ] {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                w3cos_core::class::construct(
                    &event_subclass_class(name),
                    vec![Value::string("event")],
                )
            }));
            assert!(result.is_err(), "{name} should require {field}");
        }
    }

    #[test]
    fn ui_events_brand_source_capabilities() {
        let event = w3cos_core::class::construct(
            &event_subclass_class("MouseEvent"),
            vec![
                Value::string("click"),
                Value::object(HashMap::from([(
                    "sourceCapabilities".to_string(),
                    Value::object(HashMap::from([
                        ("firesTouchEvents".to_string(), Value::Bool(true)),
                        ("pointerMovementScrolls".to_string(), Value::Bool(false)),
                    ])),
                )])),
            ],
        );
        let capabilities = event.get_property("sourceCapabilities");
        assert!(w3cos_core::class::instance_of(
            &capabilities,
            &input_device_capabilities_class()
        ));
        assert!(capabilities.get_property("firesTouchEvents").to_bool());
        assert!(
            !capabilities
                .get_property("pointerMovementScrolls")
                .to_bool()
        );
    }

    #[test]
    fn event_classes_targets_and_callbacks_are_realm_owned() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        let old_event_class = event_class();
        let old_custom_event_class = custom_event_class();
        let old_target_class = event_target_class();
        let old_keyboard_class = event_subclass_class("KeyboardEvent");
        let old_touch_class = touch_class();
        let old_touch_list_class = touch_list_class();
        let old_capabilities_class = input_device_capabilities_class();

        let target = w3cos_core::class::construct(&old_target_class, vec![]);
        let listener_marker = Rc::new(());
        let listener_marker_weak = Rc::downgrade(&listener_marker);
        target.call_method(
            "addEventListener",
            vec![
                Value::string("tick"),
                Value::function(move |_, _| {
                    let _ = &listener_marker;
                    Value::Undefined
                }),
            ],
        );
        let handler_marker = Rc::new(());
        let handler_marker_weak = Rc::downgrade(&handler_marker);
        target.set_property(
            "ontick",
            Value::function(move |_, _| {
                let _ = &handler_marker;
                Value::Undefined
            }),
        );
        let event = w3cos_core::class::construct(&old_event_class, vec![Value::string("tick")]);
        assert!(
            target
                .call_method("dispatchEvent", vec![event.clone()])
                .to_bool()
        );

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        assert!(!old_event_class.strict_eq(&event_class()));
        assert!(!old_custom_event_class.strict_eq(&custom_event_class()));
        assert!(!old_target_class.strict_eq(&event_target_class()));
        assert!(!old_keyboard_class.strict_eq(&event_subclass_class("KeyboardEvent")));
        assert!(!old_touch_class.strict_eq(&touch_class()));
        assert!(!old_touch_list_class.strict_eq(&touch_list_class()));
        assert!(!old_capabilities_class.strict_eq(&input_device_capabilities_class()));
        assert!(
            old_target_class
                .call(Value::Undefined, vec![])
                .is_undefined()
        );
        for method in [
            "addEventListener",
            "removeEventListener",
            "dispatchEvent",
            "when",
        ] {
            assert!(target.call_method(method, vec![]).is_undefined());
        }
        let ontick = target.get_property("ontick");
        assert!(
            ontick.is_null() || ontick.is_undefined(),
            "retired realm must drop the ontick handler, got {ontick:?}"
        );
        assert!(event.call_method("preventDefault", vec![]).is_undefined());
        assert!(listener_marker_weak.upgrade().is_none());
        assert!(handler_marker_weak.upgrade().is_none());

        let fresh = w3cos_core::class::construct(&event_target_class(), vec![]);
        assert!(fresh.get_property("dispatchEvent").is_function());
        reset_realm();
    }
}
