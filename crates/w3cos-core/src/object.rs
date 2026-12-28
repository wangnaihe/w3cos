#![allow(clippy::collapsible_if)]

use std::cell::RefCell;
use std::collections::HashMap;

use crate::fast_hash::{FastMap, FastSet};
use std::rc::Rc;

use crate::heap::{HeapAllocation, HeapKind};
use crate::js_string::{JsString, SharedKey};
use crate::property_map::PropertyMap;
use crate::proxy::ProxyHandler;
use crate::value::{CompactObjectRef, FunctionData, Value};

#[derive(Clone)]
pub(crate) enum PrivateElement {
    Field(Value),
    Method(Value),
    Accessor {
        getter: Option<Value>,
        setter: Option<Value>,
    },
}

/// Private brands stamped on one object, in insertion order. Almost every
/// class instance carries a single brand (nonzero id), so the first brand
/// lives inline with zero heap allocation; deeper chains spill to a small
/// boxed vector that grows one slot at a time while small.
#[derive(Clone, Default)]
pub(crate) struct BrandSet {
    first: Option<std::num::NonZeroU64>,
    rest: Option<Box<Vec<u64>>>,
}

const _: () = assert!(std::mem::size_of::<BrandSet>() == 16);

impl BrandSet {
    /// Adds `brand`; `false` when it was already present.
    pub(crate) fn insert(&mut self, brand: u64) -> bool {
        if self.contains(&brand) {
            return false;
        }
        if self.first.is_none()
            && let Some(nz) = std::num::NonZeroU64::new(brand)
        {
            self.first = Some(nz);
            return true;
        }
        let rest = self.rest.get_or_insert_with(|| Box::new(Vec::new()));
        if rest.len() == rest.capacity() && rest.len() < 4 {
            rest.reserve_exact(1);
        }
        rest.push(brand);
        true
    }

    pub(crate) fn contains(&self, brand: &u64) -> bool {
        if let Some(first) = self.first
            && first.get() == *brand
        {
            return true;
        }
        self.rest.as_deref().is_some_and(|v| v.contains(brand))
    }

    pub(crate) fn capacity(&self) -> usize {
        usize::from(self.first.is_some()) + self.rest.as_deref().map_or(0, Vec::capacity)
    }

    fn is_empty_runtime(&self) -> bool {
        self.first.is_none() && self.rest.as_deref().is_none_or(Vec::is_empty)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        usize::from(self.first.is_some()) + self.rest.as_deref().map_or(0, Vec::len)
    }
}

/// Own keys marked non-enumerable, packed into one 8-byte tagged pointer:
/// - `0`: empty
/// - bit 0 == 0 (non-zero): `Rc::into_raw` of a single [`SharedKey`] (`String`, 8-aligned)
/// - bit 0 == 1: `Box::into_raw` of [`KeySetMany`] | 1 (2..=8 keys linear vec, >8 hash set)
pub(crate) struct KeySet(usize);

const KEY_SET_MANY_TAG: usize = 1;

const _: () = assert!(std::mem::size_of::<KeySet>() == 8);
const _: () = assert!(std::mem::align_of::<String>() >= 2);
const _: () = assert!(std::mem::align_of::<KeySetMany>() >= 2);

impl Default for KeySet {
    #[inline]
    fn default() -> Self {
        Self(0)
    }
}

impl Drop for KeySet {
    fn drop(&mut self) {
        let raw = self.0;
        if raw == 0 {
            return;
        }
        unsafe {
            if raw & KEY_SET_MANY_TAG == 0 {
                drop(SharedKey::from_raw(raw as *const String));
            } else {
                drop(Box::from_raw((raw & !KEY_SET_MANY_TAG) as *mut KeySetMany));
            }
        }
    }
}

impl Clone for KeySet {
    fn clone(&self) -> Self {
        let raw = self.0;
        if raw == 0 {
            return Self(0);
        }
        unsafe {
            if raw & KEY_SET_MANY_TAG == 0 {
                Rc::increment_strong_count(raw as *const String);
                Self(raw)
            } else {
                let cloned = (&*((raw & !KEY_SET_MANY_TAG) as *const KeySetMany)).clone();
                Self((Box::into_raw(Box::new(cloned)) as usize) | KEY_SET_MANY_TAG)
            }
        }
    }
}

enum KeySetIter<'a> {
    Empty,
    One(std::iter::Once<&'a str>),
    Few(std::slice::Iter<'a, SharedKey>),
    Many(std::collections::hash_set::Iter<'a, SharedKey>),
}

impl<'a> Iterator for KeySetIter<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::One(it) => it.next(),
            Self::Few(it) => it.next().map(SharedKey::as_str),
            Self::Many(it) => it.next().map(SharedKey::as_str),
        }
    }
}

impl KeySet {
    #[inline]
    fn from_one(key: SharedKey) -> Self {
        let raw = key.into_raw() as usize;
        debug_assert!(raw != 0 && raw & KEY_SET_MANY_TAG == 0);
        Self(raw)
    }

    #[inline]
    pub(crate) fn contains(&self, key: &str) -> bool {
        let raw = self.0;
        if raw == 0 {
            return false;
        }
        unsafe {
            if raw & KEY_SET_MANY_TAG == 0 {
                (*(raw as *const String)).as_str() == key
            } else {
                match &*((raw & !KEY_SET_MANY_TAG) as *const KeySetMany) {
                    KeySetMany::Few(list) => list.iter().any(|k| k.as_str() == key),
                    KeySetMany::Many(set) => set.contains(key),
                }
            }
        }
    }

    pub(crate) fn insert(&mut self, key: &str) -> bool {
        let raw = self.0;
        if raw == 0 {
            *self = Self::from_one(SharedKey::new(key));
            return true;
        }
        if raw & KEY_SET_MANY_TAG == 0 {
            let existing_str = unsafe { (*(raw as *const String)).as_str() };
            if existing_str == key {
                return false;
            }
            let prev = unsafe { SharedKey::from_raw(raw as *const String) };
            let mut list = Vec::with_capacity(2);
            list.push(prev);
            list.push(SharedKey::new(key));
            let next = Box::into_raw(Box::new(KeySetMany::Few(list))) as usize;
            self.0 = next | KEY_SET_MANY_TAG;
            return true;
        }
        let inner = unsafe { &mut *((raw & !KEY_SET_MANY_TAG) as *mut KeySetMany) };
        match inner {
            KeySetMany::Few(list) => {
                if list.iter().any(|k| k.as_str() == key) {
                    return false;
                }
                if list.len() >= KEY_SET_LINEAR {
                    let mut set: FastSet<SharedKey> = std::mem::take(list).into_iter().collect();
                    set.insert(SharedKey::new(key));
                    *inner = KeySetMany::Many(set);
                } else {
                    if list.len() == list.capacity() {
                        list.reserve_exact(1);
                    }
                    list.push(SharedKey::new(key));
                }
                true
            }
            KeySetMany::Many(set) => set.insert(SharedKey::new(key)),
        }
    }

    pub(crate) fn remove(&mut self, key: &str) -> bool {
        let raw = self.0;
        if raw == 0 {
            return false;
        }
        if raw & KEY_SET_MANY_TAG == 0 {
            let matches = unsafe { (*(raw as *const String)).as_str() == key };
            if matches {
                unsafe { drop(SharedKey::from_raw(raw as *const String)) };
                self.0 = 0;
                true
            } else {
                false
            }
        } else {
            let inner = unsafe { &mut *((raw & !KEY_SET_MANY_TAG) as *mut KeySetMany) };
            let (removed, collapse) = match inner {
                KeySetMany::Few(list) => {
                    let Some(pos) = list.iter().position(|k| k.as_str() == key) else {
                        return false;
                    };
                    list.swap_remove(pos);
                    let collapse = match list.len() {
                        0 => Some(Self(0)),
                        1 => Some(Self::from_one(list.pop().unwrap())),
                        _ => None,
                    };
                    (true, collapse)
                }
                KeySetMany::Many(set) => {
                    let removed = set.remove(key);
                    let collapse = if set.is_empty() { Some(Self(0)) } else { None };
                    (removed, collapse)
                }
            };
            if let Some(next) = collapse {
                *self = next;
            }
            removed
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &str> {
        let raw = self.0;
        if raw == 0 {
            KeySetIter::Empty
        } else if raw & KEY_SET_MANY_TAG == 0 {
            let s = unsafe { (*(raw as *const String)).as_str() };
            KeySetIter::One(std::iter::once(s))
        } else {
            match unsafe { &*((raw & !KEY_SET_MANY_TAG) as *const KeySetMany) } {
                KeySetMany::Few(list) => KeySetIter::Few(list.iter()),
                KeySetMany::Many(set) => KeySetIter::Many(set.iter()),
            }
        }
    }

    fn boxed_bytes(&self) -> usize {
        let raw = self.0;
        if raw == 0 || raw & KEY_SET_MANY_TAG == 0 {
            0
        } else {
            let inner = unsafe { &*((raw & !KEY_SET_MANY_TAG) as *const KeySetMany) };
            std::mem::size_of::<KeySetMany>()
                + match inner {
                    KeySetMany::Few(list) => list.capacity() * std::mem::size_of::<SharedKey>(),
                    KeySetMany::Many(set) => set.capacity() * std::mem::size_of::<SharedKey>(),
                }
        }
    }
}

/// Rare class / private / enumerability state. Almost every ordinary object
/// never touches these; they live behind [`JsObject::rare`] so empty objects
/// stay slab-dense.
/// Private elements keyed by (brand, name). Boxed on first insert: most
/// rare records (a private brand, a non-enumerable key) never hold one.
#[derive(Clone, Default)]
pub(crate) struct PrivateElements(Option<Box<FastMap<(u64, String), PrivateElement>>>);

impl PrivateElements {
    pub(crate) fn get(&self, key: &(u64, String)) -> Option<&PrivateElement> {
        self.0.as_ref()?.get(key)
    }

    pub(crate) fn insert(
        &mut self,
        key: (u64, String),
        element: PrivateElement,
    ) -> Option<PrivateElement> {
        self.0
            .get_or_insert_with(Default::default)
            .insert(key, element)
    }

    pub(crate) fn remove(&mut self, key: &(u64, String)) -> Option<PrivateElement> {
        self.0.as_mut()?.remove(key)
    }

    pub(crate) fn capacity(&self) -> usize {
        self.0.as_ref().map_or(0, |map| map.capacity())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&(u64, String), &PrivateElement)> {
        self.0.iter().flat_map(|map| map.iter())
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &(u64, String)> {
        self.iter().map(|(key, _)| key)
    }

    fn boxed_bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |_| {
            std::mem::size_of::<FastMap<(u64, String), PrivateElement>>()
        })
    }
}

#[derive(Clone)]
pub(crate) enum KeySetMany {
    Few(Vec<SharedKey>),
    Many(FastSet<SharedKey>),
}

const KEY_SET_LINEAR: usize = 8;

/// Rare class / private / enumerability state. Almost every ordinary object
/// never touches these; they live behind [`JsObject::rare`] so empty objects
/// stay slab-dense. The record itself is kept small (one 64-byte block)
/// because most rare objects only carry a private brand, a non-enumerable key
/// or an integrity level; construction-time, proxy and call-slot state lives
/// in a second box ([`ColdRareData`]) that those objects never allocate.
#[derive(Clone, Default)]
pub(crate) struct RareObjectData {
    /// Opaque class brands and private elements are intentionally kept out of
    /// `properties`, so proxy traps and reflection cannot observe them.
    /// Brand ids start at 1, so `NonZeroU64` keeps this one word.
    pub(crate) class_brand: Option<std::num::NonZeroU64>,
    /// Usually one brand per class in the instance's chain, so a short
    /// vector instead of a `HashSet` (no hasher state, no bucket table).
    /// Own keys that are not enumerable. Ordinary data properties default to
    /// enumerable; `Object.defineProperty` can clear the flag so `for-in` and
    /// `CopyDataProperties` skip them, matching ECMAScript.
    non_enumerable: KeySet,
    /// Construction / private-element / proxy / call-slot state; see [`ColdRareData`].
    pub(crate) cold: Option<Box<ColdRareData>>,
}

/// The rarest part of [`RareObjectData`]: transient construction state,
/// private elements, the proxy trap table and the call slot.
#[derive(Clone, Default)]
pub(crate) struct ColdRareData {
    pub(crate) private_elements: PrivateElements,
    /// Derived-class instance initializers waiting for their corresponding
    /// `super(...)` call to return. This is internal execution state, not an
    /// observable JavaScript property.
    pub(crate) pending_class_initializers: Vec<(u64, Value, Value)>,
    /// Object returned by a base constructor during `super(...)`. It replaces
    /// this pre-allocated instance as the derived constructor's `this` and as
    /// the result of `new` (ECMAScript [[Construct]] / BindThisValue).
    pub(crate) construct_replacement: Option<Value>,
    /// Proxy trap table (`new Proxy`). Almost no object has one, so it lives
    /// here instead of costing every page-arena object slot a word.
    pub(crate) proxy_handler: Option<Box<ProxyHandler>>,
    /// Makes the object callable (a JS class / constructor): `Value::call`
    /// on an object with a call slot invokes it. Rare, like the proxy.
    pub(crate) call_slot: Option<Rc<FunctionData>>,
}

impl RareObjectData {
    #[inline]
    pub(crate) fn cold(&self) -> Option<&ColdRareData> {
        self.cold.as_deref()
    }

    pub(crate) fn cold_mut(&mut self) -> &mut ColdRareData {
        self.cold.get_or_insert_with(Default::default)
    }

    fn with_cold(cold: ColdRareData) -> Self {
        Self {
            cold: Some(Box::new(cold)),
            ..Self::default()
        }
    }
}

/// ECMAScript object integrity, ordered weakest to strongest.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum IntegrityLevel {
    #[default]
    Extensible,
    NonExtensible,
    Sealed,
    Frozen,
}

impl IntegrityLevel {
    #[inline]
    const fn to_bits(self) -> u8 {
        match self {
            Self::Extensible => 0,
            Self::NonExtensible => 1,
            Self::Sealed => 2,
            Self::Frozen => 3,
        }
    }

    #[inline]
    const fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0 => Self::Extensible,
            1 => Self::NonExtensible,
            2 => Self::Sealed,
            _ => Self::Frozen,
        }
    }
}

/// `HeapAllocation::aux` bit: an own `__w3cos_getter_` key may exist.
/// `HeapAllocation::aux` bit: the object has private brands in
/// [`SIDE_PRIVATE_BRANDS`] instead of a `Box<RareObjectData>`.
const AUX_SIDE_BRANDS: u8 = 1 << 2;
/// `HeapAllocation::aux` bit: the object owns a [`crate::promise`] state in
/// `PROMISE_OWNER` keyed by its address.
const AUX_PROMISE_STATE: u8 = 1 << 3;
/// `HeapAllocation::aux` bits 4..=5: [`IntegrityLevel`] stored inline so
/// `Object.freeze` / `seal` / `preventExtensions` allocate no `RareObjectData`.
/// Bits 0 and 1 hold the getter and bigint-value flags.
const AUX_INTEGRITY_SHIFT: u8 = 4;
const AUX_INTEGRITY_MASK: u8 = 0b11 << AUX_INTEGRITY_SHIFT;

const _: () = assert!(std::mem::size_of::<RareObjectData>() == 24);

thread_local! {
    /// Private brands of objects whose only rare state is those brands, keyed
    /// by the object's address. Single non-zero brands store directly as u64
    /// (16B/entry instead of 24B for BrandSet); sentinel 0 spills multi-brand
    /// instances into SIDE_PRIVATE_BRANDS_MULTI.
    static SIDE_PRIVATE_BRANDS: RefCell<FastMap<usize, u64>> = RefCell::new(FastMap::default());
    static SIDE_PRIVATE_BRANDS_MULTI: RefCell<FastMap<usize, BrandSet>> = RefCell::new(FastMap::default());
}

fn side_brand_insert(key: usize, brand: u64) {
    SIDE_PRIVATE_BRANDS.with(|side| {
        let mut side = side.borrow_mut();
        match side.get_mut(&key) {
            None => {
                if brand != 0 {
                    side.insert(key, brand);
                } else {
                    side.insert(key, 0);
                    SIDE_PRIVATE_BRANDS_MULTI.with(|multi| {
                        multi.borrow_mut().entry(key).or_default().insert(0);
                    });
                }
            }
            Some(existing) if *existing == brand && brand != 0 => {}
            Some(existing) if *existing == 0 => {
                SIDE_PRIVATE_BRANDS_MULTI.with(|multi| {
                    multi.borrow_mut().entry(key).or_default().insert(brand);
                });
            }
            Some(existing) => {
                let first = *existing;
                *existing = 0;
                SIDE_PRIVATE_BRANDS_MULTI.with(|multi| {
                    let mut multi = multi.borrow_mut();
                    let set = multi.entry(key).or_default();
                    set.insert(first);
                    set.insert(brand);
                });
            }
        }
    });
}

fn side_brand_contains(key: usize, brand: u64) -> bool {
    SIDE_PRIVATE_BRANDS.with(|side| match side.borrow().get(&key).copied() {
        None => false,
        Some(0) => SIDE_PRIVATE_BRANDS_MULTI
            .with(|multi| multi.borrow().get(&key).is_some_and(|s| s.contains(&brand))),
        Some(single) => single == brand,
    })
}

fn side_brand_store(key: usize, brands: BrandSet) {
    if brands.rest.is_none()
        && let Some(first) = brands.first
    {
        SIDE_PRIVATE_BRANDS.with(|side| {
            side.borrow_mut().insert(key, first.get());
        });
        return;
    }
    SIDE_PRIVATE_BRANDS.with(|side| {
        side.borrow_mut().insert(key, 0);
    });
    SIDE_PRIVATE_BRANDS_MULTI.with(|multi| {
        multi.borrow_mut().insert(key, brands);
    });
}

fn side_brand_take(key: usize) -> Option<BrandSet> {
    let entry = SIDE_PRIVATE_BRANDS.with(|side| side.borrow_mut().remove(&key))?;
    if entry == 0 {
        return SIDE_PRIVATE_BRANDS_MULTI.with(|multi| multi.borrow_mut().remove(&key));
    }
    let mut set = BrandSet::default();
    set.insert(entry);
    Some(set)
}

fn side_brand_drop(key: usize) {
    let removed = SIDE_PRIVATE_BRANDS
        .try_with(|side| side.borrow_mut().remove(&key))
        .ok()
        .flatten();
    if removed == Some(0) {
        let _ = SIDE_PRIVATE_BRANDS_MULTI.try_with(|multi| multi.borrow_mut().remove(&key));
    }
}

impl Drop for JsObject {
    fn drop(&mut self) {
        let aux = self.heap_allocation.aux();
        if aux & AUX_SIDE_BRANDS != 0 {
            side_brand_drop(std::ptr::from_ref(self) as usize);
        }
        if aux & AUX_PROMISE_STATE != 0 {
            crate::promise::drop_owned_state(std::ptr::from_ref(self) as usize);
        }
    }
}
const AUX_HAS_GETTER: u8 = 1;
const AUX_HAS_BIGINT: u8 = 1 << 1;

/// A JavaScript-like dynamic object with string-keyed properties,
/// prototype chain, and optional Proxy handler for trap interception.
///
/// When it has a proxy handler, property operations are routed through
/// the corresponding trap. Otherwise direct property-map access is used.
///
/// A call slot makes the object callable (like a JS class or function
/// object): `Value::call` on an object with a call slot invokes it.
pub struct JsObject {
    /// Own string-keyed data properties. Empty is heap-free; ≤4 stay inline.
    pub(crate) properties: PropertyMap,
    pub(crate) prototype: Option<CompactObjectRef>,
    /// Lazily boxed rare state: class / private / enumerability fields, the
    /// proxy handler and the call slot. `None` on ordinary objects.
    pub(crate) rare: Option<Box<RareObjectData>>,
    heap_allocation: HeapAllocation,
}

const _: () = assert!(std::mem::size_of::<JsObject>() == 32);
const _: () = assert!(std::mem::size_of::<RefCell<JsObject>>() == 40);

impl JsObject {
    #[inline]
    pub(crate) fn heap_allocation(&self) -> &HeapAllocation {
        &self.heap_allocation
    }

    /// Kept in the heap ticket's spare byte so `JsObject` has no padding
    /// word for a lone flag.
    #[inline]
    fn has_getter_properties(&self) -> bool {
        self.heap_allocation.aux() & AUX_HAS_GETTER != 0
    }

    #[inline]
    fn set_has_getter_properties(&self, value: bool) {
        let aux = self.heap_allocation.aux();
        self.heap_allocation.set_aux(if value {
            aux | AUX_HAS_GETTER
        } else {
            aux & !AUX_HAS_GETTER
        });
    }

    #[inline]
    pub(crate) fn has_bigint_value(&self) -> bool {
        self.heap_allocation.aux() & AUX_HAS_BIGINT != 0
    }

    #[inline]
    fn set_has_bigint_value(&self, value: bool) {
        if value {
            crate::bigint::note_bigint_created();
        }
        let aux = self.heap_allocation.aux();
        self.heap_allocation.set_aux(if value {
            aux | AUX_HAS_BIGINT
        } else {
            aux & !AUX_HAS_BIGINT
        });
    }

    fn init_aux_flags(&self) {
        let mut has_getter = false;
        let mut has_bigint = false;
        let _ = self.properties.any_key(|key| {
            let s: &str = key.as_ref();
            if s.starts_with("__w3cos_getter_") {
                has_getter = true;
            } else if s == crate::bigint::VALUE {
                has_bigint = true;
            }
            has_getter && has_bigint
        });
        if has_getter {
            self.set_has_getter_properties(true);
        }
        if has_bigint {
            self.set_has_bigint_value(true);
        }
    }

    pub fn new() -> Self {
        let heap_allocation = HeapAllocation::new(HeapKind::Object, std::mem::size_of::<Self>());
        Self {
            properties: PropertyMap::new(),
            prototype: None,
            rare: None,
            heap_allocation,
        }
    }

    pub(crate) fn mark_promise_state(&self) {
        self.heap_allocation
            .set_aux(self.heap_allocation.aux() | AUX_PROMISE_STATE);
    }

    #[inline]
    pub(crate) fn has_promise_state(&self) -> bool {
        self.heap_allocation.aux() & AUX_PROMISE_STATE != 0
    }

    pub(crate) fn from_property_map(properties: PropertyMap) -> Self {
        let has_getter = properties
            .keys()
            .any(|key| key.starts_with("__w3cos_getter_"));
        let object = Self {
            properties,
            prototype: None,
            rare: None,
            heap_allocation: HeapAllocation::new(HeapKind::Object, std::mem::size_of::<Self>()),
        };
        object.set_has_getter_properties(has_getter);
        object.refresh_heap_accounting();
        object
    }

    pub fn from_map(map: HashMap<String, Value>) -> Self {
        let properties: HashMap<JsString, Value> = map
            .into_iter()
            .map(|(key, value)| (JsString::intern(&key), value))
            .collect();
        Self::from_interned_map(properties)
    }

    fn from_interned_map(properties: HashMap<JsString, Value>) -> Self {
        let properties = PropertyMap::from_interned_hashmap(properties);
        let heap_allocation = HeapAllocation::new(HeapKind::Object, std::mem::size_of::<Self>());
        let object = Self {
            properties,
            prototype: None,
            rare: None,
            heap_allocation,
        };
        object.init_aux_flags();
        object.refresh_heap_accounting();
        object
    }

    /// Create a proxied object: `new Proxy(target_props, handler)`.
    pub fn with_proxy(properties: HashMap<String, Value>, handler: ProxyHandler) -> Self {
        let properties: HashMap<JsString, Value> = properties
            .into_iter()
            .map(|(key, value)| (JsString::intern(&key), value))
            .collect();
        let properties = PropertyMap::from_interned_hashmap(properties);
        let heap_allocation = HeapAllocation::new(HeapKind::Object, std::mem::size_of::<Self>());
        let object = Self {
            properties,
            prototype: None,
            rare: Some(Box::new(RareObjectData::with_cold(ColdRareData {
                proxy_handler: Some(Box::new(handler)),
                ..ColdRareData::default()
            }))),
            heap_allocation,
        };
        object.init_aux_flags();
        object.refresh_heap_accounting();
        object
    }

    /// Construct a fresh proxy with its initial prototype already installed.
    ///
    /// This is only for native host wrappers before the object can escape to
    /// JavaScript. It deliberately bypasses Proxy `setPrototypeOf` and the
    /// observable shape-epoch invalidation used by later prototype mutation.
    #[doc(hidden)]
    pub fn with_proxy_and_initial_prototype(
        properties: HashMap<String, Value>,
        handler: ProxyHandler,
        prototype: &Value,
    ) -> Self {
        debug_assert!(handler.set_prototype_of.is_none());
        let mut object = Self::with_proxy(properties, handler);
        object.set_prototype_direct(prototype);
        object
    }

    /// Create a callable object (a JS class / constructor): plain properties
    /// plus a call slot invoked by `Value::call` / `class::construct`.
    pub fn with_call_slot(properties: HashMap<String, Value>, call: Rc<FunctionData>) -> Self {
        let properties: HashMap<JsString, Value> = properties
            .into_iter()
            .map(|(key, value)| (JsString::intern(&key), value))
            .collect();
        let properties = PropertyMap::from_interned_hashmap(properties);
        let heap_allocation = HeapAllocation::new(HeapKind::Object, std::mem::size_of::<Self>());
        let object = Self {
            properties,
            prototype: None,
            rare: Some(Box::new(RareObjectData::with_cold(ColdRareData {
                call_slot: Some(call),
                ..ColdRareData::default()
            }))),
            heap_allocation,
        };
        object.init_aux_flags();
        object.refresh_heap_accounting();
        object
    }

    /// The call slot, if this object is callable.
    pub fn call_slot(&self) -> Option<&Rc<FunctionData>> {
        self.rare.as_ref()?.cold()?.call_slot.as_ref()
    }

    /// The proxy handler, if this object is a proxy.
    #[inline]
    pub(crate) fn proxy_handler(&self) -> Option<&ProxyHandler> {
        self.rare.as_ref()?.cold()?.proxy_handler.as_deref()
    }

    /// Install a proxy handler (`new Proxy` / host proxy wrappers).
    pub(crate) fn set_proxy_handler(&mut self, handler: ProxyHandler) {
        self.ensure_rare().cold_mut().proxy_handler = Some(Box::new(handler));
    }

    /// Allocate rare class / private / enumerability state on first use.
    pub(crate) fn ensure_rare(&mut self) -> &mut RareObjectData {
        self.rare.get_or_insert_with(Default::default)
    }

    /// Releases construction-only rare state once a derived-class instance
    /// initializer has run: drops an empty cold record and, when the rare
    /// record then holds nothing else, drops the rare record.
    pub(crate) fn release_construction_state(&mut self) {
        let Some(rare) = self.rare.as_mut() else {
            return;
        };
        if let Some(cold) = rare.cold.as_ref() {
            let empty = cold.private_elements.0.is_none()
                && cold.pending_class_initializers.is_empty()
                && cold.construct_replacement.is_none()
                && cold.proxy_handler.is_none()
                && cold.call_slot.is_none();
            if !empty {
                return;
            }
            rare.cold = None;
        }
        if rare.class_brand.is_none() && rare.non_enumerable.is_empty() {
            self.rare = None;
        }
    }

    /// Records that this object was branded by the class whose brand is
    /// `brand`, stored in [`SIDE_PRIVATE_BRANDS`] without allocating
    /// `RareObjectData`.
    pub(crate) fn add_private_brand(&mut self, brand: u64) {
        side_brand_insert(std::ptr::from_ref(&*self) as usize, brand);
        self.heap_allocation
            .set_aux(self.heap_allocation.aux() | AUX_SIDE_BRANDS);
    }

    /// Whether [`Self::add_private_brand`] recorded `brand` on this object.
    pub(crate) fn has_private_brand(&self, brand: u64) -> bool {
        if self.heap_allocation.aux() & AUX_SIDE_BRANDS == 0 {
            return false;
        }
        side_brand_contains(std::ptr::from_ref(self) as usize, brand)
    }

    fn own_key_enumerable(&self, key: &str) -> bool {
        self.rare
            .as_ref()
            .map_or(true, |rare| !rare.non_enumerable.contains(key))
    }

    /// Raise (never lower) the recorded integrity level. Stored inline in
    /// `HeapAllocation::aux` bits 4..=5 so `Object.freeze` / `seal` /
    /// `preventExtensions` need no `RareObjectData` allocation.
    pub(crate) fn raise_integrity(&mut self, level: IntegrityLevel) {
        if level > self.integrity() {
            let aux = self.heap_allocation.aux();
            self.heap_allocation
                .set_aux((aux & !AUX_INTEGRITY_MASK) | (level.to_bits() << AUX_INTEGRITY_SHIFT));
        }
    }

    /// The recorded integrity level.
    #[inline]
    pub(crate) fn integrity(&self) -> IntegrityLevel {
        IntegrityLevel::from_bits(
            (self.heap_allocation.aux() & AUX_INTEGRITY_MASK) >> AUX_INTEGRITY_SHIFT,
        )
    }

    /// Mark an own property non-enumerable.
    pub(crate) fn mark_non_enumerable(&mut self, key: &str) {
        self.ensure_rare().non_enumerable.insert(key);
    }

    /// Whether `key` was marked non-enumerable (covers accessor properties,
    /// whose storage lives under internal slot names).
    pub(crate) fn rare_non_enumerable(&self, key: &str) -> bool {
        self.rare
            .as_ref()
            .is_some_and(|rare| rare.non_enumerable.contains(key))
    }

    /// Return the enumerability of an ordinary own property without
    /// materializing a JavaScript property-descriptor object.
    pub(crate) fn own_property_enumerability(&self, key: &str) -> Option<bool> {
        if self.has_own_property(key) {
            Some(self.own_key_enumerable(key))
        } else {
            None
        }
    }

    // ── Proxy-aware property access ────────────────────────────────────

    /// `[[Get]]` — routes through `handler.get` if present.
    pub fn get(&self, key: &str, receiver: &Value) -> Value {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.get {
                let target = self.target_value();
                return trap(&target, key, receiver);
            }
        }
        self.get_direct(key)
    }

    /// Read an own getter without invoking it or traversing the prototype.
    pub fn own_getter(&self, key: &str) -> Option<Value> {
        if !self.has_getter_properties() {
            return None;
        }
        let mut buf = [0u8; 96];
        let getter_key = crate::value::accessor_key(&mut buf, "__w3cos_getter_", key);
        self.properties.get(&getter_key)
    }

    /// Read an own setter without invoking it or traversing the prototype.
    pub fn own_setter(&self, key: &str) -> Option<Value> {
        let mut buf = [0u8; 96];
        let setter_key = crate::value::accessor_key(&mut buf, "__w3cos_setter_", key);
        self.properties.get(&setter_key)
    }

    /// Own data only, without invoking accessors, traps, or prototype lookup.
    pub fn own_data(&self, key: &str) -> Option<Value> {
        self.properties.get(key)
    }

    /// Read-only test used before delegating a prototype lookup to user code.
    pub fn has_get_trap(&self) -> bool {
        self.proxy_handler()
            .is_some_and(|handler| handler.get.is_some())
    }

    /// Direct property lookup (no proxy), with prototype chain fallback.
    pub fn get_direct(&self, key: &str) -> Value {
        if let Some(val) = self.properties.get(key) {
            return val;
        }
        // An own getter shadows prototype data even before it is invoked by
        // Value::get_property. In particular, a Document method accessor must
        // not resolve its prototype's forwarding method and recurse forever.
        if self.own_getter(key).is_some() || self.own_setter_only(key) {
            return Value::Undefined;
        }
        if let Some(ref proto) = self.prototype
            && let Some(val) = proto.with_borrowed(|p| p.get_direct(key))
        {
            return val;
        }
        Value::Undefined
    }

    /// An own accessor with a setter and no getter: `[[Get]]` yields
    /// `undefined` and must not consult the prototype.
    fn own_setter_only(&self, key: &str) -> bool {
        self.properties.may_have_marker_key()
            && self
                .properties
                .contains_key(format!("__w3cos_setter_{key}").as_str())
            && !self
                .properties
                .contains_key(format!("__w3cos_getter_{key}").as_str())
    }

    /// The getter `[[Get]]` of `key` runs: the first object on the chain
    /// owning `key` decides (data or a setter-only accessor yield `None`; a
    /// runtime accessor may also keep a placeholder data slot of its name).
    pub(crate) fn chain_getter(&self, key: &str) -> Option<Value> {
        if let Some(getter) = self.own_getter(key) {
            return Some(getter);
        }
        if self.properties.contains_key(key) || self.own_setter_only(key) {
            return None;
        }
        self.prototype
            .as_ref()
            .and_then(|proto| proto.with_borrowed(|p| p.chain_getter(key)).flatten())
    }

    /// `[[Set]]` — routes through `handler.set` if present.
    pub fn set(&mut self, key: &str, value: Value, receiver: &Value) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.set {
                let target = self.target_value();
                return trap(&target, key, value, receiver);
            }
        }
        self.set_direct(key, value);
        true
    }

    pub fn set_direct(&mut self, key: &str, value: Value) {
        // define_field, Object.assign, and JSON revival write here without
        // going through [[Set]]. An event-method name still has to drop the
        // builtin lookup cache.
        crate::value::note_event_surface_key(key);
        if key.starts_with("__w3cos_getter_") {
            self.set_has_getter_properties(true);
        } else if key == crate::bigint::VALUE {
            self.set_has_bigint_value(true);
        }
        if self.properties.insert_str(key, value).is_none() {
            self.refresh_heap_accounting();
        }
    }

    /// Whether `[[Set]]` of a missing own key could find a
    /// `__w3cos_setter_` accessor (or must consult a proxy) on this object
    /// or its prototype chain. `false` is exact, so the caller may skip the
    /// setter lookup.
    pub(crate) fn chain_may_have_setter(&self) -> bool {
        if self.proxy_handler().is_some() || self.properties.may_have_marker_key() {
            return true;
        }
        self.prototype.as_ref().is_some_and(|proto| {
            proto
                .with_borrowed(|p| p.chain_may_have_setter())
                .unwrap_or(false)
        })
    }

    /// Whether `key` is an own non-writable data property. Ordinary objects
    /// do not model `writable: false` (every own data property is
    /// writable), so only a proxy `getOwnPropertyDescriptor` trap can
    /// report one; only then is a descriptor materialized.
    pub(crate) fn own_property_non_writable(&self, key: &str) -> bool {
        let trapped = self
            .proxy_handler()
            .is_some_and(|handler| handler.get_own_property_descriptor.is_some());
        if !trapped {
            return false;
        }
        let writable = self
            .get_own_property_descriptor(key)
            .get_property("writable");
        writable.is_bool() && !writable.to_bool()
    }

    /// True when `f` holds for any own string key, in insertion order,
    /// without allocating the key list.
    pub fn any_own_key(&self, mut f: impl FnMut(&str) -> bool) -> bool {
        self.properties.any_key(|key| f(key))
    }

    /// V8 boilerplate copy (object-literal AllocationSite): give an empty
    /// ordinary object the exact own properties, in the same insertion
    /// order, of a template object. Returns false (and changes nothing)
    /// when `self` already has own properties or is a proxy.
    pub fn copy_properties_from(&mut self, template: &JsObject) -> bool {
        if !self.properties.is_empty() || self.proxy_handler().is_some() {
            return false;
        }
        self.replace_properties_from(template)
    }

    /// Reset an ordinary object to a template's own properties. Used when a
    /// pooled MouseEvent / PointerEvent is reconstructed: the previous
    /// instance's dictionary members are discarded and the boilerplate is
    /// cloned again. Proxies stay on the ordinary path.
    pub fn replace_properties_from(&mut self, template: &JsObject) -> bool {
        if self.proxy_handler().is_some() || template.proxy_handler().is_some() {
            return false;
        }
        self.properties = template.properties.clone();
        if template.has_getter_properties() {
            self.set_has_getter_properties(true);
        }
        if template.has_bigint_value() {
            self.set_has_bigint_value(true);
        }
        self.refresh_heap_accounting();
        true
    }

    pub fn may_have_getter_properties(&self) -> bool {
        self.has_getter_properties()
            || self.prototype.as_ref().is_some_and(|prototype| {
                prototype
                    .with_borrowed(|p| p.may_have_getter_properties())
                    .unwrap_or(false)
            })
    }

    /// `[[Has]]` — the `in` operator.
    pub fn has(&self, key: &str) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.has {
                let target = self.target_value();
                return trap(&target, key);
            }
        }
        self.has_direct(key)
    }

    pub fn has_direct(&self, key: &str) -> bool {
        if self.properties.contains_key(key) {
            return true;
        }
        // Accessor halves are stored under marker keys.
        if self.properties.may_have_marker_key() && self.has_own_property(key) {
            return true;
        }
        if let Some(ref proto) = self.prototype
            && let Some(found) = proto.with_borrowed(|p| p.has_direct(key))
        {
            return found;
        }
        false
    }

    pub fn has_own_property(&self, key: &str) -> bool {
        self.properties
            .contains_key_or_prefixed(key, "__w3cos_getter_", "__w3cos_setter_")
    }

    /// `[[Delete]]` — the `delete` operator.
    pub fn delete(&mut self, key: &str) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.delete_property {
                let target = self.target_value();
                return trap(&target, key);
            }
        }
        crate::value::note_event_surface_key(key);
        let mut removed = self.properties.remove(key).is_some();
        // Deleting an accessor property drops both of its halves. An own data
        // slot shadowing a runtime accessor (authored override) is removed
        // alone, re-exposing the accessor.
        if !removed && !key.starts_with("__w3cos_") && self.properties.may_have_marker_key() {
            let getter = self
                .properties
                .remove(format!("__w3cos_getter_{key}").as_str())
                .is_some();
            let setter = self
                .properties
                .remove(format!("__w3cos_setter_{key}").as_str())
                .is_some();
            if getter {
                let has_getter = self
                    .properties
                    .any_key(|key| key.starts_with("__w3cos_getter_"));
                self.set_has_getter_properties(has_getter);
            }
            removed |= getter || setter;
        }
        if removed {
            if let Some(rare) = self.rare.as_mut() {
                rare.non_enumerable.remove(key);
            }
        }
        if removed && key.starts_with("__w3cos_getter_") {
            let has_getter = self
                .properties
                .any_key(|key| key.starts_with("__w3cos_getter_"));
            self.set_has_getter_properties(has_getter);
        } else if removed && key == crate::bigint::VALUE {
            self.set_has_bigint_value(false);
        }
        if removed {
            self.refresh_heap_accounting();
        }
        true
    }

    /// `[[OwnKeys]]` — `Object.keys()` / `Reflect.ownKeys()`.
    pub fn own_keys(&self) -> Value {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.own_keys {
                let target = self.target_value();
                return trap(&target);
            }
        }
        Value::array(
            self.visible_own_keys()
                .into_iter()
                .map(Value::from)
                .collect(),
        )
    }

    /// Own property names in insertion order, with the internal
    /// `__w3cos_getter_{key}` / `__w3cos_setter_{key}` slots reported as the
    /// accessor property `key` they implement (once).
    pub fn visible_own_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for key in self.properties.keys() {
            let name = key
                .strip_prefix("__w3cos_getter_")
                .or_else(|| key.strip_prefix("__w3cos_setter_"))
                .unwrap_or(key);
            if seen.insert(name.to_string()) {
                keys.push(name.to_string());
            }
        }
        keys
    }

    /// `[[GetOwnPropertyDescriptor]]`.
    pub fn get_own_property_descriptor(&self, key: &str) -> Value {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.get_own_property_descriptor {
                let target = self.target_value();
                return trap(&target, key);
            }
        }
        if let Some(value) = self.properties.get(key) {
            let mut desc = HashMap::new();
            desc.insert("value".into(), value);
            desc.insert("writable".into(), Value::Bool(true));
            desc.insert(
                "enumerable".into(),
                Value::Bool(self.own_key_enumerable(key)),
            );
            desc.insert("configurable".into(), Value::Bool(true));
            Value::object(desc)
        } else {
            // Getter/setter convention: a `__w3cos_getter_{key}` /
            // `__w3cos_setter_{key}` own function is an accessor property
            // named `key` (see esm_codegen class emission).
            let getter = self
                .properties
                .get(format!("__w3cos_getter_{key}").as_str());
            let setter = self
                .properties
                .get(format!("__w3cos_setter_{key}").as_str());
            if getter.is_none() && setter.is_none() {
                return Value::Undefined;
            }
            let mut desc = HashMap::new();
            if let Some(getter) = getter {
                desc.insert("get".into(), getter);
            }
            if let Some(setter) = setter {
                desc.insert("set".into(), setter);
            }
            desc.insert(
                "enumerable".into(),
                Value::Bool(self.own_key_enumerable(key)),
            );
            desc.insert("configurable".into(), Value::Bool(true));
            Value::object(desc)
        }
    }

    /// `[[DefineProperty]]`.
    pub fn define_property(&mut self, key: &str, descriptor: &Value) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.define_property {
                let target = self.target_value();
                return trap(&target, key, descriptor);
            }
        }
        self.define_property_direct(key, descriptor)
    }

    pub(crate) fn define_property_direct(&mut self, key: &str, descriptor: &Value) -> bool {
        crate::value::note_event_surface_key(key);
        if let Some(desc) = descriptor.as_object() {
            let desc = desc.borrow();
            if let Some(val) = desc.properties.get("value") {
                if key == crate::bigint::VALUE {
                    self.set_has_bigint_value(true);
                }
                self.properties.insert(JsString::intern(key), val);
                self.properties.remove(&format!("__w3cos_getter_{key}"));
                self.properties.remove(&format!("__w3cos_setter_{key}"));
            }
            if let Some(getter) = desc.properties.get("get") {
                self.properties.remove(key);
                self.properties
                    .insert(JsString::intern(&format!("__w3cos_getter_{key}")), getter);
                self.set_has_getter_properties(true);
            }
            if let Some(setter) = desc.properties.get("set") {
                self.properties.remove(key);
                self.properties
                    .insert(JsString::intern(&format!("__w3cos_setter_{key}")), setter);
            }
            if let Some(enumerable) = desc.properties.get("enumerable") {
                if enumerable.to_bool() {
                    if let Some(rare) = self.rare.as_mut() {
                        rare.non_enumerable.remove(key);
                    }
                } else {
                    self.ensure_rare().non_enumerable.insert(key);
                }
            }
            self.refresh_heap_accounting();
        }
        true
    }

    /// Prototype link when no `getPrototypeOf` trap would run.
    ///
    /// `None` means a trap is installed. Callers that must not invoke user
    /// code use this instead of [`Self::get_prototype_of`].
    pub fn untrapped_prototype(&self) -> Option<Value> {
        if self
            .proxy_handler()
            .is_some_and(|handler| handler.get_prototype_of.is_some())
        {
            return None;
        }
        Some(
            self.prototype
                .as_ref()
                .and_then(CompactObjectRef::as_value)
                .unwrap_or(Value::Null),
        )
    }

    /// `[[GetPrototypeOf]]`.
    pub fn get_prototype_of(&self) -> Value {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.get_prototype_of {
                let target = self.target_value();
                return trap(&target);
            }
        }
        self.prototype
            .as_ref()
            .and_then(CompactObjectRef::as_value)
            .unwrap_or(Value::Null)
    }

    /// `[[SetPrototypeOf]]`.
    pub fn set_prototype_of(&mut self, proto: &Value) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.set_prototype_of {
                let target = self.target_value();
                return trap(&target, proto);
            }
        }
        self.set_prototype_direct(proto)
    }

    fn set_prototype_direct(&mut self, proto: &Value) -> bool {
        if let Some(object) = proto.as_object() {
            self.prototype = Some(CompactObjectRef::from_ref(object));
            true
        } else if proto.is_null() {
            self.prototype = None;
            true
        } else {
            false
        }
    }

    /// `[[IsExtensible]]`.
    pub fn is_extensible(&self) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.is_extensible {
                let target = self.target_value();
                return trap(&target);
            }
        }
        true
    }

    /// `[[PreventExtensions]]`.
    pub fn prevent_extensions(&self) -> bool {
        if let Some(handler) = self.proxy_handler() {
            if let Some(ref trap) = handler.prevent_extensions {
                let target = self.target_value();
                return trap(&target);
            }
        }
        false
    }

    // ── Helpers ────────────────────────────────────────────────────────

    pub fn keys(&self) -> Vec<String> {
        self.properties.keys().map(str::to_string).collect()
    }

    pub fn len(&self) -> usize {
        self.properties.len()
    }

    pub fn is_empty(&self) -> bool {
        self.properties.is_empty()
    }

    pub fn is_proxy(&self) -> bool {
        self.proxy_handler().is_some()
    }

    pub(crate) fn refresh_heap_accounting(&self) {
        let property_bytes = self.properties.heap_bytes();
        let mut rare_bytes = 0usize;
        if let Some(rare) = self.rare.as_ref() {
            let cold_bytes = rare.cold().map_or(0, |cold| {
                let private_element_bytes = cold
                    .private_elements
                    .capacity()
                    .saturating_mul(std::mem::size_of::<((u64, String), PrivateElement)>())
                    .saturating_add(cold.private_elements.boxed_bytes())
                    .saturating_add(
                        cold.private_elements
                            .keys()
                            .map(|(_, name)| name.capacity())
                            .fold(0usize, usize::saturating_add),
                    );
                std::mem::size_of::<ColdRareData>()
                    .saturating_add(
                        cold.pending_class_initializers
                            .capacity()
                            .saturating_mul(std::mem::size_of::<(u64, Value, Value)>()),
                    )
                    .saturating_add(private_element_bytes)
            });
            let non_enumerable_bytes = rare
                .non_enumerable
                .iter()
                .map(|key| {
                    // Each heap key owns its bytes plus the Rc header; shared
                    // keys are counted once per set (an upper bound).
                    key.len() + 2 * std::mem::size_of::<usize>()
                })
                .fold(rare.non_enumerable.boxed_bytes(), usize::saturating_add);
            rare_bytes = std::mem::size_of::<RareObjectData>()
                .saturating_add(cold_bytes)
                .saturating_add(non_enumerable_bytes);
        }
        self.heap_allocation.set_bytes(
            std::mem::size_of::<Self>()
                .saturating_add(property_bytes)
                .saturating_add(rare_bytes),
        );
    }

    /// Snapshot the raw properties as a `Value::Object` (used as `target` arg for traps).
    pub(crate) fn target_value(&self) -> Value {
        let heap_allocation = HeapAllocation::new(HeapKind::Object, std::mem::size_of::<Self>());
        let rare = self.rare.as_ref().map(|rare| {
            Box::new(RareObjectData {
                class_brand: rare.class_brand,
                non_enumerable: rare.non_enumerable.clone(),
                cold: rare
                    .cold()
                    .and_then(|cold| cold.call_slot.clone())
                    .map(|call| {
                        Box::new(ColdRareData {
                            call_slot: Some(call),
                            ..ColdRareData::default()
                        })
                    }),
            })
        });
        let mut clone = Self {
            properties: self.properties.clone(),
            prototype: self.prototype.clone(),
            rare,
            heap_allocation,
        };
        clone.set_has_getter_properties(self.has_getter_properties());
        clone.raise_integrity(self.integrity());
        if self.has_bigint_value() {
            clone.set_has_bigint_value(true);
        }
        clone.refresh_heap_accounting();
        Value::Object(Rc::new(RefCell::new(clone)))
    }
}

impl Default for JsObject {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn brand_only_rare_records_stay_small() {
        // Non-enumerable / class-brand records stay in a compact 24-byte block,
        // while integrity and private brands allocate no RareObjectData at all.
        let size = std::mem::size_of::<RareObjectData>();
        assert_eq!(size, 24, "RareObjectData grew to {size} bytes");
        let mut obj = JsObject::new();
        obj.add_private_brand(5);
        obj.raise_integrity(IntegrityLevel::Frozen);
        assert!(
            obj.rare.is_none(),
            "integrity and private brands must not allocate RareObjectData"
        );
        assert!(obj.has_private_brand(5));
        assert_eq!(obj.integrity(), IntegrityLevel::Frozen);

        obj.mark_non_enumerable("hidden");
        let rare = obj.rare.as_ref().unwrap();
        assert!(
            rare.cold.is_none(),
            "non-enumerable-only objects allocate no cold record"
        );
        assert!(obj.rare_non_enumerable("hidden") && !obj.rare_non_enumerable("shown"));
        let cold = obj.ensure_rare().cold_mut();
        assert!(cold.private_elements.get(&(5, "x".into())).is_none());
        cold.private_elements
            .insert((5, "x".into()), PrivateElement::Field(Value::Number(1.0)));
        assert!(matches!(
            cold.private_elements.get(&(5, "x".into())),
            Some(PrivateElement::Field(_))
        ));
        assert_eq!(cold.private_elements.keys().count(), 1);
        assert!(cold.private_elements.remove(&(5, "x".into())).is_some());
    }

    use super::*;
    use crate::proxy::ProxyBuilder;

    #[test]
    fn tagged_keyset_transitions_clone_and_drop() {
        assert_eq!(std::mem::size_of::<KeySet>(), 8);
        let mut ks = KeySet::default();
        assert!(ks.is_empty());
        assert!(ks.insert("a"));
        assert!(!ks.insert("a"));
        assert!(ks.contains("a"));
        assert_eq!(ks.iter().collect::<Vec<_>>(), vec!["a"]);
        let ks_one = ks.clone();
        assert!(ks_one.contains("a"));
        // Promote One -> Few -> Many (> 8)
        for i in 0..10 {
            assert!(ks.insert(&format!("k{i}")));
        }
        let ks_many = ks.clone();
        for i in 0..10 {
            assert!(ks_many.contains(&format!("k{i}")));
        }
        // Remove down to Empty
        for i in 0..10 {
            assert!(ks.remove(&format!("k{i}")));
        }
        assert!(ks.remove("a"));
        assert!(ks.is_empty());
    }

    #[test]
    fn basic_get_set() {
        let mut obj = JsObject::new();
        obj.set_direct("x", Value::Number(42.0));
        assert_eq!(obj.get_direct("x").to_number(), 42.0);
        assert!(obj.get_direct("y").is_undefined());
    }

    #[test]
    fn has_and_delete() {
        let mut obj = JsObject::new();
        obj.set_direct("a", Value::Bool(true));
        assert!(obj.has_direct("a"));
        assert!(!obj.has_direct("b"));
        obj.delete("a");
        assert!(!obj.has_direct("a"));
    }

    #[test]
    fn own_property_check_includes_accessors_without_walking_the_prototype() {
        let prototype = Value::object(HashMap::from([(
            "inherited".to_string(),
            Value::Bool(true),
        )]))
        .as_object()
        .expect("object prototype");
        let mut obj = JsObject::new();
        obj.prototype = Some(CompactObjectRef::from_ref(prototype));
        obj.set_direct(
            "__w3cos_getter_length",
            Value::function(|_, _| Value::Number(1.0)),
        );

        assert!(obj.has_own_property("length"));
        assert!(!obj.has_own_property("inherited"));
        assert!(obj.has_direct("inherited"));
    }

    #[test]
    fn own_property_check_matches_unicode_and_long_accessor_keys() {
        let mut obj = JsObject::new();
        obj.set_direct(
            "__w3cos_getter_值",
            Value::function(|_, _| Value::Number(1.0)),
        );

        let long = "x".repeat(128);
        obj.set_direct(
            &format!("__w3cos_setter_{long}"),
            Value::function(|_, _| Value::Undefined),
        );

        assert!(obj.has_own_property("值"));
        assert!(obj.has_own_property(&long));
        assert!(!obj.has_own_property("missing"));
    }

    #[test]
    fn define_property_can_clear_enumerable() {
        let mut obj =
            JsObject::from_map(HashMap::from([("hidden".to_string(), Value::Number(1.0))]));
        assert!(
            obj.get_own_property_descriptor("hidden")
                .get_property("enumerable")
                .to_bool()
        );
        obj.define_property(
            "hidden",
            &Value::object(HashMap::from([
                ("value".into(), Value::Number(1.0)),
                ("enumerable".into(), Value::Bool(false)),
            ])),
        );
        assert!(
            !obj.get_own_property_descriptor("hidden")
                .get_property("enumerable")
                .to_bool()
        );
    }

    #[test]
    fn proxy_get_trap() {
        let handler = ProxyBuilder::new()
            .get(|_target, key, _receiver| {
                if key == "secret" {
                    Value::String("intercepted".into())
                } else {
                    Value::Undefined
                }
            })
            .build();

        let mut props = HashMap::new();
        props.insert("secret".into(), Value::String("original".into()));
        let obj = JsObject::with_proxy(props, handler);
        let receiver = Value::Undefined;

        let val = obj.get("secret", &receiver);
        assert_eq!(val.to_js_string(), "intercepted");
    }

    #[test]
    fn proxy_set_trap() {
        use std::cell::Cell;
        use std::rc::Rc as StdRc;

        let set_called = StdRc::new(Cell::new(false));
        let set_called_clone = set_called.clone();

        let handler = ProxyBuilder::new()
            .set(move |_target, _key, _value, _receiver| {
                set_called_clone.set(true);
                true
            })
            .build();

        let mut obj = JsObject::with_proxy(HashMap::new(), handler);
        let receiver = Value::Undefined;
        obj.set("x", Value::Number(1.0), &receiver);
        assert!(set_called.get());
    }

    #[test]
    fn proxy_has_trap() {
        let handler = ProxyBuilder::new()
            .has(|_target, key| key == "magic")
            .build();

        let obj = JsObject::with_proxy(HashMap::new(), handler);
        assert!(obj.has("magic"));
        assert!(!obj.has("other"));
    }

    #[test]
    fn empty_and_small_objects_keep_compact_property_map() {
        let empty = JsObject::new();
        assert!(empty.properties.is_compact());
        assert!(empty.properties.is_empty());
        assert_eq!(empty.properties.heap_bytes(), 0);

        let mut small = JsObject::new();
        small.set_direct("a", Value::Number(1.0));
        small.set_direct("b", Value::Number(2.0));
        small.set_direct("c", Value::Number(3.0));
        small.set_direct("d", Value::Number(4.0));
        assert!(
            small.properties.is_compact(),
            "<=4 own properties must stay off HashMap"
        );
        assert_eq!(small.keys(), vec!["a", "b", "c", "d"]);

        small.set_direct("e", Value::Number(5.0));
        assert!(
            small.properties.is_compact(),
            "shape-backed objects stay compact past 4 keys"
        );
        small.delete("e");
        assert!(
            !small.properties.is_compact(),
            "a delete switches to dictionary mode"
        );
        assert_eq!(small.get_direct("a").to_number(), 1.0);
        assert!(small.get_direct("e").is_undefined());

        // Rare class/private/enumerability state, the proxy handler (13 fat
        // trap pointers) and the call slot share one lazily boxed rare record,
        // so ordinary objects stay small (was 472 / RefCell 480 inline, then
        // 296 / 304 with an inline handler, 88 / 96 with an inline proxy box,
        // call slot, owner `Rc` and getter flag, then 72 / 80 once the heap
        // ticket dropped its owner `Rc` and took the getter flag).
        // PropertyMap stays as-is.
        assert_eq!(
            std::mem::size_of::<JsObject>(),
            32,
            "compact prototype + rare record + 8B heap ticket should keep JsObject at 32B (was 48)"
        );
        assert_eq!(
            std::mem::size_of::<RefCell<JsObject>>(),
            40,
            "RefCell<JsObject> should be 40B: 102 slots per 4K page-arena chunk (was 56)"
        );
        assert!(
            empty.rare.is_none(),
            "ordinary empty objects must not allocate RareObjectData"
        );
    }

    #[test]
    fn brand_set_dedupes_and_keeps_small_buffers_exact() {
        let mut brands = BrandSet::default();
        assert!(brands.insert(7));
        assert_eq!(brands.capacity(), 1);
        assert!(!brands.insert(7), "a brand is stamped once");
        assert!(brands.insert(3));
        assert_eq!((brands.len(), brands.capacity()), (2, 2));
        assert!(brands.contains(&7) && brands.contains(&3) && !brands.contains(&4));
        for brand in 10..20 {
            brands.insert(brand);
        }
        assert_eq!(brands.len(), 12);
        assert!(brands.contains(&19));
    }

    #[test]
    fn slot_payloads_fill_64_byte_page_arena_classes() {
        assert_eq!(std::mem::size_of::<RefCell<JsObject>>(), 40);
        assert_eq!(std::mem::size_of::<crate::value::FunctionData>(), 32);
        assert!(std::mem::size_of::<RefCell<crate::value::ArrayStorage>>() <= 48);
    }

    #[test]
    fn proxy_and_call_slot_live_in_the_rare_record() {
        let plain = JsObject::new();
        assert!(plain.rare.is_none());
        assert!(!plain.is_proxy());
        assert!(plain.call_slot().is_none());

        let proxy = JsObject::with_proxy(HashMap::new(), crate::proxy::ProxyHandler::default());
        assert!(proxy.is_proxy());
        assert!(proxy.call_slot().is_none());
        let rare = proxy
            .rare
            .as_ref()
            .expect("proxy allocates the rare record");
        assert!(rare.non_enumerable.is_empty() && rare.class_brand.is_none());
        // The rare record is charged to the object's accounting.
        assert!(
            proxy.heap_allocation().bytes()
                >= std::mem::size_of::<JsObject>() + std::mem::size_of::<RareObjectData>()
        );

        let call = Rc::new(FunctionData::new(|_, _| Value::Number(7.0)));
        let mut callable = JsObject::with_call_slot(HashMap::new(), Rc::clone(&call));
        assert!(!callable.is_proxy());
        assert!(
            callable
                .call_slot()
                .is_some_and(|slot| Rc::ptr_eq(slot, &call))
        );
        // Later rare state keeps the call slot.
        callable.mark_non_enumerable("hidden");
        assert!(callable.call_slot().is_some());
        // A trap target snapshot keeps the call slot but never the handler.
        let mut both = JsObject::with_call_slot(HashMap::new(), Rc::clone(&call));
        both.set_proxy_handler(crate::proxy::ProxyHandler::default());
        assert!(both.is_proxy());
        let target_value = both.target_value();
        {
            let target = target_value.as_object().expect("object target");
            assert!(!target.borrow().is_proxy());
            assert!(target.borrow().call_slot().is_some());
        }
        drop(both);
        drop(callable);
        drop(target_value);
        assert_eq!(Rc::strong_count(&call), 1);
    }

    #[test]
    fn rare_object_data_stays_compact() {
        // Every class instance with a private brand carries one of these.
        assert!(
            std::mem::size_of::<RareObjectData>() <= 160,
            "RareObjectData grew to {} bytes",
            std::mem::size_of::<RareObjectData>()
        );
    }

    #[test]
    fn define_property_non_enumerable_allocates_rare_once() {
        let mut obj = JsObject::new();
        assert!(obj.rare.is_none());
        obj.define_property(
            "hidden",
            &Value::object(HashMap::from([
                ("value".into(), Value::Number(1.0)),
                ("enumerable".into(), Value::Bool(false)),
            ])),
        );
        assert!(obj.rare.is_some());
        assert!(
            !obj.get_own_property_descriptor("hidden")
                .get_property("enumerable")
                .to_bool()
        );
        obj.delete("hidden");
        // rare box may remain; enumerability set should no longer list the key
        assert!(obj.own_key_enumerable("hidden"));
    }

    #[test]
    fn property_keys_are_interned_across_objects() {
        let mut left = JsObject::new();
        let mut right = JsObject::new();
        left.set_direct("shared-key", Value::Number(1.0));
        right.set_direct("shared-key", Value::Number(2.0));
        let left_key = left.properties.keys().next().unwrap();
        let right_key = right.properties.keys().next().unwrap();
        assert_eq!(left_key.as_ptr(), right_key.as_ptr());
        assert_eq!(left.keys(), vec!["shared-key".to_string()]);
    }

    #[test]
    fn proxy_own_keys_trap() {
        let handler = ProxyBuilder::new()
            .own_keys(|_target| {
                Value::array(vec![Value::String("a".into()), Value::String("b".into())])
            })
            .build();

        let obj = JsObject::with_proxy(HashMap::new(), handler);
        let keys = obj.own_keys();
        assert_eq!(keys.to_js_string(), "a,b");
    }

    #[test]
    fn prototype_chain() {
        let mut parent = JsObject::new();
        parent.set_direct("inherited", Value::Number(99.0));
        let parent_rc = Rc::new(RefCell::new(parent));

        let mut child = JsObject::new();
        child.prototype = Some(CompactObjectRef::from_ref(
            crate::value::JsObjectRef::from_host(parent_rc),
        ));
        child.set_direct("own", Value::Number(1.0));

        assert_eq!(child.get_direct("own").to_number(), 1.0);
        assert_eq!(child.get_direct("inherited").to_number(), 99.0);
        assert!(child.get_direct("missing").is_undefined());
    }
}

#[cfg(feature = "leak-detector")]
impl JsObject {
    /// Visible strong edges for [`crate::leak_detector`]; returns `true` when
    /// part of the object (a proxy handler) cannot be enumerated.
    pub(crate) fn leak_edges(
        &self,
        out: &mut Vec<(String, crate::leak_detector::LeakTarget)>,
    ) -> bool {
        use crate::value::leak_edges::push_value;
        for key in self.properties.keys() {
            if let Some(value) = self.properties.get(key) {
                push_value(out, format!(".{key}"), &value);
            }
        }
        if let Some(prototype) = self.prototype.as_ref().and_then(CompactObjectRef::to_ref) {
            out.push(("[[Prototype]]".to_string(), prototype.leak_target()));
        }
        if let Some(call) = self.call_slot() {
            out.push((
                "[[Call]]".to_string(),
                crate::leak_detector::LeakTarget::HostFunction(
                    std::rc::Rc::as_ptr(call),
                    std::rc::Rc::strong_count(call) as u32,
                ),
            ));
        }
        if let Some(rare) = &self.rare {
            for (_, a, b) in rare
                .cold()
                .map_or(&[][..], |cold| &cold.pending_class_initializers[..])
            {
                push_value(out, "[[PendingInitializer]]".to_string(), a);
                push_value(out, "[[PendingInitializer]]".to_string(), b);
            }
            if let Some(replacement) = rare
                .cold()
                .and_then(|cold| cold.construct_replacement.as_ref())
            {
                push_value(out, "[[ConstructReplacement]]".to_string(), replacement);
            }
            let mut private = rare
                .cold()
                .map(|cold| cold.private_elements.iter().collect::<Vec<_>>())
                .unwrap_or_default();
            private.sort_by(|a, b| a.0.1.cmp(&b.0.1));
            for ((_, name), element) in private {
                match element {
                    PrivateElement::Field(value) | PrivateElement::Method(value) => {
                        push_value(out, format!(".#{name}"), value)
                    }
                    PrivateElement::Accessor { getter, setter } => {
                        if let Some(getter) = getter {
                            push_value(out, format!(".#{name} get"), getter);
                        }
                        if let Some(setter) = setter {
                            push_value(out, format!(".#{name} set"), setter);
                        }
                    }
                }
            }
        }
        self.proxy_handler().is_some()
    }

    pub(crate) fn leak_keys(&self, limit: usize) -> (Vec<String>, usize) {
        let keys = self
            .properties
            .keys()
            .take(limit)
            .map(str::to_string)
            .collect();
        (keys, self.properties.len())
    }
}
