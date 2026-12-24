//! JavaScript `Map` and `Set` for the ESM
//! compile pipeline.
//!
//! Both collections follow the `promise.rs` state-storage idiom: an instance
//! is a `Value::Object` whose prototype link points at the class's
//! `"prototype"` object (so `x instanceof Map` works through
//! [`crate::class::instance_of`]) and whose only own data property is the
//! hidden numeric key `__w3cos_map_id` / `__w3cos_set_id` — an id into a
//! thread-local registry holding the shared `Rc<RefCell<…>>` backing store,
//! because `Value` has no native-resource slot.
//!
//! Key equality is ECMAScript SameValueZero ([`Value::same_value_zero`]):
//! NaN keys match, -0/+0 are the same key, and object/array/function keys
//! compare by identity. That last point is what lets Monaco's DI container
//! (`InstantiationService`) use decorator *functions* as Map keys — the old
//! `builtins::Map` stringified keys, collapsing every function onto one
//! entry and corrupting the service graph.
//!
//! The backing store is a tombstone-preserving `Vec` scanned linearly so
//! **insertion order** is preserved. `forEach` and collection iterators are
//! live: they skip deleted slots, visit later additions, and revisit a value
//! deleted and reinserted after the cursor. AOT [`Value::iter`] and dynamic
//! W3IR iterator objects both consume the same [`crate::value::ValueIterator`]
//! over this insertion sequence.
//!
//! v1 limitations:
//! - `entries()` / `keys()` / `values()` return plain **arrays**, not
//!   iterator objects — `next()`-style iterator protocol is not supported.
//!   `for … of` and spread still work because they lower to `Value::iter`.
//! - Registry ids are the instance's weak identity (`watch_id`): when the
//!   instance dies, [`crate::weak`] drops its backing store at the next job
//!   checkpoint (before this, every Map/Set store and its values leaked).
//!   `clear()` / `delete()` keep tombstones (and their values) until then.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::{Immediate, Value};

/// Hidden own property holding a Map instance's registry id.
const MAP_STATE_KEY: &str = "__w3cos_map_id";
/// Hidden own property holding a Set instance's registry id.
const SET_STATE_KEY: &str = "__w3cos_set_id";

#[derive(Clone)]
struct MapEntry {
    /// None marks a tombstone (eliminates a separate bool + 7B padding).
    key: Option<Value>,
    value: Value,
}

#[derive(Clone)]
struct SetEntry {
    /// None marks a tombstone (eliminates a separate bool + 7B padding).
    value: Option<Value>,
}

const _: () = assert!(std::mem::size_of::<MapEntry>() == 32);
const _: () = assert!(std::mem::size_of::<SetEntry>() == 16);

/// Compare a compact `Immediate` against a `Value` by SameValueZero without
/// refcount churn.
#[inline]
fn imm_same_value_zero(imm: Immediate, other: &Value) -> bool {
    let borrowed = std::mem::ManuallyDrop::new(Value::Imm(imm));
    borrowed.same_value_zero(other)
}

/// Map/Set stores retain tombstones so live iterators keep a stable cursor
/// across deletion, clear, and delete-then-reinsert operations.
///
/// Starts in compact mode (`(Immediate, Immediate)` = 16B per entry for Map,
/// `Immediate` = 8B per entry for Set — half the size of wide `Value` slots)
/// and widens lazily on the first non-immediate key or value.
enum MapEntries {
    Compact(Vec<(Immediate, Immediate)>),
    Wide(Vec<MapEntry>),
}

impl Default for MapEntries {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MapEntries {
    fn drop(&mut self) {
        if let Self::Compact(entries) = self {
            for (k, v) in entries.drain(..) {
                if !k.is_tombstone() {
                    drop(Value::Imm(k));
                    drop(Value::Imm(v));
                }
            }
        }
    }
}

impl MapEntries {
    fn new() -> Self {
        Self::Compact(Vec::new())
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Compact(v) => v.len(),
            Self::Wide(v) => v.len(),
        }
    }

    #[inline]
    fn is_live(&self, index: usize) -> bool {
        match self {
            Self::Compact(v) => !v[index].0.is_tombstone(),
            Self::Wide(v) => v[index].key.is_some(),
        }
    }

    fn active_count(&self, start: usize) -> usize {
        match self {
            Self::Compact(v) => v
                .iter()
                .skip(start)
                .filter(|(k, _)| !k.is_tombstone())
                .count(),
            Self::Wide(v) => v.iter().skip(start).filter(|e| e.key.is_some()).count(),
        }
    }

    fn get_pair(&self, index: usize) -> Option<(Value, Value)> {
        match self {
            Self::Compact(v) => {
                let (k, val) = *v.get(index)?;
                if k.is_tombstone() {
                    return None;
                }
                Some((k.clone_value(), val.clone_value()))
            }
            Self::Wide(v) => {
                let e = v.get(index)?;
                Some((e.key.as_ref()?.clone(), e.value.clone()))
            }
        }
    }

    fn get_value(&self, index: usize) -> Value {
        match self {
            Self::Compact(v) => v[index].1.clone_value(),
            Self::Wide(v) => v[index].value.clone(),
        }
    }

    #[cold]
    #[inline(never)]
    fn widen(&mut self) {
        let compact = match self {
            Self::Compact(v) => std::mem::take(v),
            Self::Wide(_) => return,
        };
        let mut wide = Vec::with_capacity(compact.len());
        for (k, v) in compact {
            if k.is_tombstone() {
                wide.push(MapEntry {
                    key: None,
                    value: Value::Undefined,
                });
            } else {
                wide.push(MapEntry {
                    key: Some(Value::Imm(k)),
                    value: Value::Imm(v),
                });
            }
        }
        *self = Self::Wide(wide);
    }

    fn set_at(&mut self, index: usize, value: Value) {
        match self {
            Self::Compact(v) => match value.try_into_immediate() {
                Ok(imm) => {
                    let old = std::mem::replace(&mut v[index].1, imm);
                    drop(Value::Imm(old));
                }
                Err(value) => {
                    self.widen();
                    let Self::Wide(w) = self else { unreachable!() };
                    w[index].value = value;
                }
            },
            Self::Wide(v) => v[index].value = value,
        }
    }

    fn push_entry(&mut self, key: Value, value: Value) {
        match self {
            Self::Compact(v) => match key.try_into_immediate() {
                Ok(k) => match value.try_into_immediate() {
                    Ok(val) => push_compact(v, (k, val)),
                    Err(value) => {
                        self.widen();
                        let Self::Wide(w) = self else { unreachable!() };
                        push_compact(
                            w,
                            MapEntry {
                                key: Some(Value::Imm(k)),
                                value,
                            },
                        );
                    }
                },
                Err(key) => {
                    self.widen();
                    let Self::Wide(w) = self else { unreachable!() };
                    push_compact(
                        w,
                        MapEntry {
                            key: Some(key),
                            value,
                        },
                    );
                }
            },
            Self::Wide(v) => push_compact(
                v,
                MapEntry {
                    key: Some(key),
                    value,
                },
            ),
        }
    }

    fn delete_at(&mut self, index: usize, can_compact: bool) -> (Option<Value>, Value) {
        match self {
            Self::Compact(v) => {
                let (old_k, old_v) =
                    std::mem::replace(&mut v[index], (Immediate::TOMBSTONE, Immediate::UNDEFINED));
                let out = (Some(Value::Imm(old_k)), Value::Imm(old_v));
                if can_compact && v.len() >= 8 {
                    let active = v.iter().filter(|(k, _)| !k.is_tombstone()).count();
                    if active * 2 <= v.len() {
                        v.retain(|(k, _)| !k.is_tombstone());
                        if v.capacity() > v.len().saturating_mul(4) && v.capacity() > 16 {
                            let target = v.len().max(4);
                            v.shrink_to(target);
                        }
                    }
                }
                out
            }
            Self::Wide(v) => {
                let old_k = v[index].key.take();
                let old_v = std::mem::replace(&mut v[index].value, Value::Undefined);
                if can_compact && v.len() >= 8 {
                    let active = v.iter().filter(|e| e.key.is_some()).count();
                    if active * 2 <= v.len() {
                        v.retain(|e| e.key.is_some());
                        if v.capacity() > v.len().saturating_mul(4) && v.capacity() > 16 {
                            let target = v.len().max(4);
                            v.shrink_to(target);
                        }
                    }
                }
                (old_k, old_v)
            }
        }
    }

    fn tombstone_all(&mut self) -> Vec<MapEntry> {
        let mut out = Vec::new();
        match self {
            Self::Compact(v) => {
                for slot in v.iter_mut() {
                    if !slot.0.is_tombstone() {
                        let (k, val) =
                            std::mem::replace(slot, (Immediate::TOMBSTONE, Immediate::UNDEFINED));
                        out.push(MapEntry {
                            key: Some(Value::Imm(k)),
                            value: Value::Imm(val),
                        });
                    }
                }
            }
            Self::Wide(v) => {
                for entry in v.iter_mut() {
                    if let Some(key) = entry.key.take() {
                        let value = std::mem::replace(&mut entry.value, Value::Undefined);
                        out.push(MapEntry {
                            key: Some(key),
                            value,
                        });
                    }
                }
            }
        }
        out
    }

    fn snapshot_live_pairs(&self) -> Vec<(Value, Value)> {
        match self {
            Self::Compact(v) => v
                .iter()
                .filter(|(k, _)| !k.is_tombstone())
                .map(|(k, val)| (k.clone_value(), val.clone_value()))
                .collect(),
            Self::Wide(v) => v
                .iter()
                .filter_map(|e| Some((e.key.as_ref()?.clone(), e.value.clone())))
                .collect(),
        }
    }
}

enum SetValues {
    Compact(Vec<Immediate>),
    Wide(Vec<SetEntry>),
}

impl Default for SetValues {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SetValues {
    fn drop(&mut self) {
        if let Self::Compact(values) = self {
            for v in values.drain(..) {
                if !v.is_tombstone() {
                    drop(Value::Imm(v));
                }
            }
        }
    }
}

impl SetValues {
    fn new() -> Self {
        Self::Compact(Vec::new())
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Compact(v) => v.len(),
            Self::Wide(v) => v.len(),
        }
    }

    #[inline]
    fn is_live(&self, index: usize) -> bool {
        match self {
            Self::Compact(v) => !v[index].is_tombstone(),
            Self::Wide(v) => v[index].value.is_some(),
        }
    }

    fn active_count(&self, start: usize) -> usize {
        match self {
            Self::Compact(v) => v.iter().skip(start).filter(|x| !x.is_tombstone()).count(),
            Self::Wide(v) => v.iter().skip(start).filter(|e| e.value.is_some()).count(),
        }
    }

    fn get_value(&self, index: usize) -> Option<Value> {
        match self {
            Self::Compact(v) => {
                let val = *v.get(index)?;
                if val.is_tombstone() {
                    return None;
                }
                Some(val.clone_value())
            }
            Self::Wide(v) => v.get(index)?.value.clone(),
        }
    }

    #[cold]
    #[inline(never)]
    fn widen(&mut self) {
        let compact = match self {
            Self::Compact(v) => std::mem::take(v),
            Self::Wide(_) => return,
        };
        let mut wide = Vec::with_capacity(compact.len());
        for val in compact {
            if val.is_tombstone() {
                wide.push(SetEntry { value: None });
            } else {
                wide.push(SetEntry {
                    value: Some(Value::Imm(val)),
                });
            }
        }
        *self = Self::Wide(wide);
    }

    fn push_value(&mut self, item: Value) {
        match self {
            Self::Compact(v) => match item.try_into_immediate() {
                Ok(imm) => push_compact(v, imm),
                Err(item) => {
                    self.widen();
                    let Self::Wide(w) = self else { unreachable!() };
                    push_compact(w, SetEntry { value: Some(item) });
                }
            },
            Self::Wide(v) => push_compact(v, SetEntry { value: Some(item) }),
        }
    }

    fn delete_at(&mut self, index: usize, can_compact: bool) -> Option<Value> {
        match self {
            Self::Compact(v) => {
                let old = std::mem::replace(&mut v[index], Immediate::TOMBSTONE);
                let out = Some(Value::Imm(old));
                if can_compact && v.len() >= 8 {
                    let active = v.iter().filter(|x| !x.is_tombstone()).count();
                    if active * 2 <= v.len() {
                        v.retain(|x| !x.is_tombstone());
                        if v.capacity() > v.len().saturating_mul(4) && v.capacity() > 16 {
                            let target = v.len().max(4);
                            v.shrink_to(target);
                        }
                    }
                }
                out
            }
            Self::Wide(v) => {
                let old = v[index].value.take();
                if can_compact && v.len() >= 8 {
                    let active = v.iter().filter(|e| e.value.is_some()).count();
                    if active * 2 <= v.len() {
                        v.retain(|e| e.value.is_some());
                        if v.capacity() > v.len().saturating_mul(4) && v.capacity() > 16 {
                            let target = v.len().max(4);
                            v.shrink_to(target);
                        }
                    }
                }
                old
            }
        }
    }

    fn tombstone_all(&mut self) -> Vec<SetEntry> {
        let mut out = Vec::new();
        match self {
            Self::Compact(v) => {
                for slot in v.iter_mut() {
                    if !slot.is_tombstone() {
                        let val = std::mem::replace(slot, Immediate::TOMBSTONE);
                        out.push(SetEntry {
                            value: Some(Value::Imm(val)),
                        });
                    }
                }
            }
            Self::Wide(v) => {
                for entry in v.iter_mut() {
                    if let Some(value) = entry.value.take() {
                        out.push(SetEntry { value: Some(value) });
                    }
                }
            }
        }
        out
    }

    fn snapshot_live_values(&self) -> Vec<Value> {
        match self {
            Self::Compact(v) => v
                .iter()
                .filter(|x| !x.is_tombstone())
                .map(|x| x.clone_value())
                .collect(),
            Self::Wide(v) => v.iter().filter_map(|e| e.value.clone()).collect(),
        }
    }
}

thread_local! {
    /// Map registries keyed by the id stored under [`MAP_STATE_KEY`].
    static MAP_STATES: RefCell<crate::fast_hash::FastMap<u64, Rc<RefCell<MapEntries>>>> =
        RefCell::new(crate::fast_hash::FastMap::default());
    static SET_STATES: RefCell<crate::fast_hash::FastMap<u64, Rc<RefCell<SetValues>>>> =
        RefCell::new(crate::fast_hash::FastMap::default());
    /// Class-value singletons (built once per thread so prototype identity —
    /// and therefore `instanceof` — is stable across references).
    static MAP_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static SET_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

/// Registry id of a new instance: its weak identity, so the instance's
/// death notice releases the backing store (see [`take_dead_stores`]).
fn instance_id(instance: &Value) -> u64 {
    instance
        .as_object()
        .map(|object| object.borrow().heap_allocation().watch_id())
        .unwrap_or_else(crate::weak::next_watch_id)
}

fn register_map(instance: &Value, entries: Rc<RefCell<MapEntries>>) -> u64 {
    let id = instance_id(instance);
    MAP_STATES.with(|registry| registry.borrow_mut().insert(id, entries));
    id
}

fn register_set(instance: &Value, values: Rc<RefCell<SetValues>>) -> u64 {
    let id = instance_id(instance);
    SET_STATES.with(|registry| registry.borrow_mut().insert(id, values));
    id
}

/// Remove the backing stores of dead instances. The caller drops `garbage`
/// after every registry borrow is released (values may run destructors that
/// post further deaths).
pub(crate) fn take_dead_stores(deaths: &[u64], garbage: &mut Vec<Box<dyn std::any::Any>>) {
    MAP_STATES.with(|registry| {
        let mut registry = registry.borrow_mut();
        if registry.is_empty() {
            return;
        }
        for id in deaths {
            if let Some(store) = registry.remove(id) {
                garbage.push(Box::new(store));
            }
        }
    });
    SET_STATES.with(|registry| {
        let mut registry = registry.borrow_mut();
        if registry.is_empty() {
            return;
        }
        for id in deaths {
            if let Some(store) = registry.remove(id) {
                garbage.push(Box::new(store));
            }
        }
    });
}

/// The shared entries behind `value`, when `value` is one of our Maps.
fn map_state_of(value: &Value) -> Option<Rc<RefCell<MapEntries>>> {
    if let Some(object) = value.as_object() {
        if let Some(id) = object.borrow().get_direct(MAP_STATE_KEY).as_number() {
            return MAP_STATES.with(|registry| registry.borrow().get(&(id as u64)).cloned());
        }
    }
    None
}

/// The shared values behind `value`, when `value` is one of our Sets.
fn set_state_of(value: &Value) -> Option<Rc<RefCell<SetValues>>> {
    if let Some(object) = value.as_object() {
        if let Some(id) = object.borrow().get_direct(SET_STATE_KEY).as_number() {
            return SET_STATES.with(|registry| registry.borrow().get(&(id as u64)).cloned());
        }
    }
    None
}

/// Index of `key` in a Map store, by SameValueZero.
fn find_index(entries: &MapEntries, key: &Value) -> Option<usize> {
    match entries {
        MapEntries::Compact(v) => v
            .iter()
            .position(|(k, _)| !k.is_tombstone() && imm_same_value_zero(*k, key)),
        MapEntries::Wide(v) => v
            .iter()
            .position(|entry| entry.key.as_ref().is_some_and(|k| k.same_value_zero(key))),
    }
}

/// Index of `item` in a Set store, by SameValueZero.
fn set_index(values: &SetValues, item: &Value) -> Option<usize> {
    match values {
        SetValues::Compact(v) => v
            .iter()
            .position(|val| !val.is_tombstone() && imm_same_value_zero(*val, item)),
        SetValues::Wide(v) => v.iter().position(|entry| {
            entry
                .value
                .as_ref()
                .is_some_and(|v| v.same_value_zero(item))
        }),
    }
}

// ── Map ──────────────────────────────────────────────────────────────────

/// Grow a collection backing vector 1-by-1 while small (< 4) and ~1.5x above
/// that, curbing 0 -> 4 and 2x capacity slack on small/medium Maps and Sets.
#[inline]
fn push_compact<T>(vec: &mut Vec<T>, item: T) {
    let len = vec.len();
    let cap = vec.capacity();
    if len == cap {
        let extra = if cap < 4 { 1 } else { (cap >> 1).max(1) };
        vec.reserve_exact(extra);
    }
    vec.push(item);
}

/// `Map.prototype.set` core: overwrite in place (position unchanged) or
/// append (insertion order preserved).
fn map_set(entries: &Rc<RefCell<MapEntries>>, key: Value, value: Value) {
    let mut entries = entries.borrow_mut();
    match find_index(&entries, &key) {
        Some(index) => entries.set_at(index, value),
        None => entries.push_entry(key, value),
    }
}

/// A fresh Map instance linked to `proto`, seeded per `new Map(iterable)`.
fn map_instance(args: &[Value], proto: &Value) -> Value {
    let entries = Rc::new(RefCell::new(MapEntries::new()));
    let map = Value::object(HashMap::new());
    crate::class::set_prototype_of(&map, proto);
    map.set_property(
        MAP_STATE_KEY,
        Value::Number(register_map(&map, entries.clone()) as f64),
    );
    match args.first() {
        None => {}
        Some(seed) if seed.is_nullish() => {}
        Some(seed) => seed_map(&entries, seed),
    }
    map
}

/// Seed from an iterable: an array of [key, value] pairs, or one of our own
/// Map instances (`new Map(other)` copies its entries). Anything else is
/// tolerated as empty (JS would throw a TypeError; the runtime stays total).
fn seed_map(entries: &Rc<RefCell<MapEntries>>, seed: &Value) {
    if let Some(other) = map_state_of(seed) {
        let copied = other.borrow().snapshot_live_pairs();
        let mut dst = entries.borrow_mut();
        for (k, v) in copied {
            dst.push_entry(k, v);
        }
        return;
    }
    for pair in seed.iter() {
        if !pair.is_array() {
            // Keep the runtime's total behavior for malformed entries. A
            // string is iterable too, but its yielded characters are not
            // valid Map entry objects.
            continue;
        }
        let mut items = pair.iter();
        let Some(key) = items.next() else { continue };
        let value = items.next().unwrap_or(Value::Undefined);
        map_set(entries, key, value);
    }
}

fn map_proto_get(this: Value, args: Vec<Value>) -> Value {
    let Some(entries) = map_state_of(&this) else {
        return Value::Undefined;
    };
    let key = args.first().cloned().unwrap_or(Value::Undefined);
    let entries = entries.borrow();
    find_index(&entries, &key)
        .map(|index| entries.get_value(index))
        .unwrap_or(Value::Undefined)
}

fn map_proto_set(this: Value, args: Vec<Value>) -> Value {
    if let Some(entries) = map_state_of(&this) {
        let key = args.first().cloned().unwrap_or(Value::Undefined);
        let value = args.get(1).cloned().unwrap_or(Value::Undefined);
        map_set(&entries, key, value);
    }
    // Chaining: `map.set(a, 1).set(b, 2)` returns the receiver.
    this
}

fn map_proto_has(this: Value, args: Vec<Value>) -> Value {
    let Some(entries) = map_state_of(&this) else {
        return Value::Bool(false);
    };
    let key = args.first().cloned().unwrap_or(Value::Undefined);
    Value::Bool(find_index(&entries.borrow(), &key).is_some())
}

fn map_proto_delete(this: Value, args: Vec<Value>) -> Value {
    let Some(entries) = map_state_of(&this) else {
        return Value::Bool(false);
    };
    let key = args.first().cloned().unwrap_or(Value::Undefined);
    // Drop evicted values outside the borrow so nested destructors stay reentrancy-safe.
    let evicted = {
        let mut borrowed = entries.borrow_mut();
        match find_index(&borrowed, &key) {
            Some(index) => Some(borrowed.delete_at(index, Rc::strong_count(&entries) == 2)),
            None => None,
        }
    };
    Value::Bool(evicted.is_some())
}

fn map_proto_clear(this: Value, _args: Vec<Value>) -> Value {
    if let Some(entries) = map_state_of(&this) {
        if Rc::strong_count(&entries) == 2 {
            let dropped = {
                let mut borrowed = entries.borrow_mut();
                std::mem::take(&mut *borrowed)
            };
            drop(dropped);
        } else {
            let dropped = entries.borrow_mut().tombstone_all();
            drop(dropped);
        }
    }
    Value::Undefined
}

fn map_proto_for_each(this: Value, args: Vec<Value>) -> Value {
    let Some(entries) = map_state_of(&this) else {
        return Value::Undefined;
    };
    let callback = args.first().cloned().unwrap_or(Value::Undefined);
    let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
    let mut index = 0;
    loop {
        let next = {
            let entries = entries.borrow();
            while index < entries.len() && !entries.is_live(index) {
                index += 1;
            }
            entries.get_pair(index).map(|pair| {
                index += 1;
                pair
            })
        };
        let Some((key, value)) = next else { break };
        callback.call(this_arg.clone(), vec![value, key, this.clone()]);
    }
    Value::Undefined
}

/// `%MapIteratorPrototype%` / `%SetIteratorPrototype%` result: an iterator
/// object (callable `next`, self-returning `[Symbol.iterator]`) over a
/// snapshot of the collection. Returning a bare Array broke code that calls
/// `next()` on `map.values()` directly, e.g. a class whose
/// `[Symbol.iterator]()` returns `this._map.values()`.
fn collection_iterator(items: Vec<Value>) -> Value {
    crate::value::iterator_object(crate::value::ValueIterator::new(items.into_iter()))
}

/// `Map.prototype.{entries,keys,values}` iterator object over the live
/// backing store: entries added during traversal are visited and deleted
/// ones are skipped, as for-of over `map[Symbol.iterator]()` requires.
fn live_map_iterator(this: &Value, project: fn(Value, Value) -> Value) -> Value {
    let Some(entries) = map_state_of(this) else {
        return collection_iterator(Vec::new());
    };
    let index = Cell::new(0);
    crate::value::iterator_object(crate::value::ValueIterator::new(
        std::iter::from_fn(move || {
            let entries = entries.borrow();
            let mut cursor = index.get();
            while cursor < entries.len() && !entries.is_live(cursor) {
                cursor += 1;
            }
            let (key, value) = entries.get_pair(cursor)?;
            index.set(cursor + 1);
            Some(project(key, value))
        })
        .fuse(),
    ))
}

/// Live `Set.prototype.{values,entries}` iterator object; see
/// [`live_map_iterator`].
fn live_set_iterator(this: &Value, project: fn(Value) -> Value) -> Value {
    let Some(values) = set_state_of(this) else {
        return collection_iterator(Vec::new());
    };
    let index = Cell::new(0);
    crate::value::iterator_object(crate::value::ValueIterator::new(
        std::iter::from_fn(move || {
            let values = values.borrow();
            let mut cursor = index.get();
            while cursor < values.len() && !values.is_live(cursor) {
                cursor += 1;
            }
            let val = values.get_value(cursor)?;
            index.set(cursor + 1);
            Some(project(val))
        })
        .fuse(),
    ))
}

fn map_proto_entries(this: Value, _args: Vec<Value>) -> Value {
    live_map_iterator(&this, |key, value| Value::array(vec![key, value]))
}

fn map_proto_keys(this: Value, _args: Vec<Value>) -> Value {
    live_map_iterator(&this, |key, _| key)
}

fn map_proto_values(this: Value, _args: Vec<Value>) -> Value {
    live_map_iterator(&this, |_, value| value)
}

fn map_proto_size(this: Value, _args: Vec<Value>) -> Value {
    map_state_of(&this)
        .map(|entries| Value::Number(entries.borrow().active_count(0) as f64))
        .unwrap_or(Value::Undefined)
}

// ── Set ──────────────────────────────────────────────────────────────────

/// `Set.prototype.add` core: append unless already present (SameValueZero).
fn set_add(values: &Rc<RefCell<SetValues>>, item: Value) {
    let mut values = values.borrow_mut();
    if set_index(&values, &item).is_none() {
        values.push_value(item);
    }
}

/// A fresh Set instance linked to `proto`, seeded per `new Set(iterable)`.
fn set_instance(args: &[Value], proto: &Value) -> Value {
    let values = Rc::new(RefCell::new(SetValues::new()));
    let set = Value::object(HashMap::new());
    crate::class::set_prototype_of(&set, proto);
    set.set_property(
        SET_STATE_KEY,
        Value::Number(register_set(&set, values.clone()) as f64),
    );
    match args.first() {
        None => {}
        Some(seed) if seed.is_nullish() => {}
        Some(seed) => {
            if let Some(other) = set_state_of(seed) {
                // `new Set(other)` copies the other set's values.
                let copied = other.borrow().snapshot_live_values();
                let mut dst = values.borrow_mut();
                for v in copied {
                    dst.push_value(v);
                }
            } else {
                for item in seed.iter() {
                    set_add(&values, item);
                }
            }
        }
    }
    set
}

fn set_proto_add(this: Value, args: Vec<Value>) -> Value {
    if let Some(values) = set_state_of(&this) {
        set_add(&values, args.first().cloned().unwrap_or(Value::Undefined));
    }
    // Chaining: `set.add(a).add(b)` returns the receiver.
    this
}

fn set_proto_has(this: Value, args: Vec<Value>) -> Value {
    let Some(values) = set_state_of(&this) else {
        return Value::Bool(false);
    };
    let item = args.first().cloned().unwrap_or(Value::Undefined);
    Value::Bool(set_index(&values.borrow(), &item).is_some())
}

fn set_proto_delete(this: Value, args: Vec<Value>) -> Value {
    let Some(values) = set_state_of(&this) else {
        return Value::Bool(false);
    };
    let item = args.first().cloned().unwrap_or(Value::Undefined);
    let evicted = {
        let mut borrowed = values.borrow_mut();
        match set_index(&borrowed, &item) {
            Some(index) => Some(borrowed.delete_at(index, Rc::strong_count(&values) == 2)),
            None => None,
        }
    };
    Value::Bool(evicted.is_some())
}

fn set_proto_clear(this: Value, _args: Vec<Value>) -> Value {
    if let Some(values) = set_state_of(&this) {
        if Rc::strong_count(&values) == 2 {
            let dropped = {
                let mut borrowed = values.borrow_mut();
                std::mem::take(&mut *borrowed)
            };
            drop(dropped);
        } else {
            let dropped = values.borrow_mut().tombstone_all();
            drop(dropped);
        }
    }
    Value::Undefined
}

fn set_proto_for_each(this: Value, args: Vec<Value>) -> Value {
    let Some(values) = set_state_of(&this) else {
        return Value::Undefined;
    };
    let callback = args.first().cloned().unwrap_or(Value::Undefined);
    let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
    let mut index = 0;
    loop {
        let next = {
            let values = values.borrow();
            while index < values.len() && !values.is_live(index) {
                index += 1;
            }
            values.get_value(index).map(|val| {
                index += 1;
                val
            })
        };
        let Some(value) = next else { break };
        callback.call(this_arg.clone(), vec![value.clone(), value, this.clone()]);
    }
    Value::Undefined
}

fn set_proto_values(this: Value, _args: Vec<Value>) -> Value {
    live_set_iterator(&this, |value| value)
}

fn set_proto_entries(this: Value, _args: Vec<Value>) -> Value {
    live_set_iterator(&this, |value| Value::array(vec![value.clone(), value]))
}

fn set_proto_size(this: Value, _args: Vec<Value>) -> Value {
    set_state_of(&this)
        .map(|values| Value::Number(values.borrow().active_count(0) as f64))
        .unwrap_or(Value::Undefined)
}

// ── Class values ─────────────────────────────────────────────────────────

fn build_map_class() -> Value {
    let proto = Value::object(HashMap::new());
    for (name, method) in [
        ("get", map_proto_get as fn(Value, Vec<Value>) -> Value),
        ("set", map_proto_set),
        ("has", map_proto_has),
        ("delete", map_proto_delete),
        ("clear", map_proto_clear),
        ("forEach", map_proto_for_each),
        ("entries", map_proto_entries),
        ("keys", map_proto_keys),
        ("values", map_proto_values),
    ] {
        proto.set_property(name, Value::function(method));
    }
    // `Map.prototype[Symbol.iterator] === Map.prototype.entries`.
    proto.set_property("__w3cos_symbol_iterator", proto.get_property("entries"));
    // Live `size` via the getter convention (see Value::get_property).
    proto.set_property("__w3cos_getter_size", Value::function(map_proto_size));
    let proto_for_slot = proto.clone();
    let class = Value::callable(HashMap::new(), move |_this, args| {
        map_instance(&args, &proto_for_slot)
    });
    proto.set_property("constructor", class.clone());
    class.set_property("prototype", proto);
    class
}

fn build_set_class() -> Value {
    let proto = Value::object(HashMap::new());
    for (name, method) in [
        ("add", set_proto_add as fn(Value, Vec<Value>) -> Value),
        ("has", set_proto_has),
        ("delete", set_proto_delete),
        ("clear", set_proto_clear),
        ("forEach", set_proto_for_each),
        ("values", set_proto_values),
        // `keys` aliases `values` per the ES spec.
        ("keys", set_proto_values),
        ("entries", set_proto_entries),
    ] {
        proto.set_property(name, Value::function(method));
    }
    // `Set.prototype[Symbol.iterator] === Set.prototype.values`.
    proto.set_property("__w3cos_symbol_iterator", proto.get_property("values"));
    proto.set_property("__w3cos_getter_size", Value::function(set_proto_size));
    let proto_for_slot = proto.clone();
    let class = Value::callable(HashMap::new(), move |_this, args| {
        set_instance(&args, &proto_for_slot)
    });
    proto.set_property("constructor", class.clone());
    class.set_property("prototype", proto);
    class
}

/// The `Map` class value (thread-local singleton): a callable object whose
/// own `"prototype"` property holds the methods, so both
/// `class::construct(&map_class(), args)` (`new Map(...)`) and
/// `class::instance_of(x, &map_class())` (`x instanceof Map`) work.
pub fn map_class() -> Value {
    MAP_CLASS.with(|cell| {
        if let Some(value) = cell.borrow().as_ref() {
            return value.clone();
        }
        let value = build_map_class();
        *cell.borrow_mut() = Some(value.clone());
        value
    })
}

/// The `Set` class value (thread-local singleton) — see [`map_class`].
pub fn set_class() -> Value {
    SET_CLASS.with(|cell| {
        if let Some(value) = cell.borrow().as_ref() {
            return value.clone();
        }
        let value = build_set_class();
        *cell.borrow_mut() = Some(value.clone());
        value
    })
}

/// JavaScript `WeakMap` backed by Rust weak pointers.
pub fn weak_map_class() -> Value {
    crate::weak::weak_map_class()
}

/// JavaScript `WeakSet` backed by Rust weak pointers.
pub fn weak_set_class() -> Value {
    crate::weak::weak_set_class()
}

/// Minimal shared constructor for JavaScript typed arrays. The dynamic
/// runtime represents their indexed storage as `Value::Array`; this preserves
/// length, indexed access, iteration, and the `set` operation Monaco needs.
pub fn typed_array_class() -> Value {
    crate::binary::typed_array_class("Uint8Array")
}

pub fn typed_array_value(values: Vec<Value>) -> Value {
    crate::binary::typed_array_value(values)
}

pub fn is_typed_array(value: &Value) -> bool {
    crate::binary::is_typed_array(value)
}

fn next_map_entry(entries: &Rc<RefCell<MapEntries>>, index: &Cell<usize>) -> Option<Value> {
    let entries = entries.borrow();
    let mut cursor = index.get();
    while cursor < entries.len() && !entries.is_live(cursor) {
        cursor += 1;
    }
    let (key, value) = entries.get_pair(cursor)?;
    index.set(cursor + 1);
    Some(Value::array(vec![key, value]))
}

fn next_set_value(values: &Rc<RefCell<SetValues>>, index: &Cell<usize>) -> Option<Value> {
    let values = values.borrow();
    let mut cursor = index.get();
    while cursor < values.len() && !values.is_live(cursor) {
        cursor += 1;
    }
    let val = values.get_value(cursor)?;
    index.set(cursor + 1);
    Some(val)
}

/// Live iterator used by AOT and wrapped by the dynamic W3IR iterator protocol
/// over the same backing state.
/// [`iter_collection`] for a Map or Set whose `[Symbol.iterator]` is still
/// the builtin one, so `for...of` skips the iterator-object protocol. `None`
/// for anything else, including a collection with an overridden iterator.
pub(crate) fn default_collection_iter(value: &Value) -> Option<Box<dyn Iterator<Item = Value>>> {
    let class = if map_state_of(value).is_some() {
        map_class()
    } else if set_state_of(value).is_some() {
        set_class()
    } else {
        return None;
    };
    let builtin = class
        .get_property("prototype")
        .get_property("__w3cos_symbol_iterator");
    if value.get_property("__w3cos_symbol_iterator") != builtin {
        return None;
    }
    iter_collection(value)
}

pub(crate) fn iter_collection(value: &Value) -> Option<Box<dyn Iterator<Item = Value>>> {
    if let Some(entries) = map_state_of(value) {
        return Some(Box::new(LiveMapIterator {
            entries,
            index: Cell::new(0),
        }));
    }
    if let Some(values) = set_state_of(value) {
        return Some(Box::new(LiveSetIterator {
            values,
            index: Cell::new(0),
        }));
    }
    None
}

struct LiveMapIterator {
    entries: Rc<RefCell<MapEntries>>,
    index: Cell<usize>,
}

impl Iterator for LiveMapIterator {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        next_map_entry(&self.entries, &self.index)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.entries.borrow().active_count(self.index.get());
        (remaining, Some(remaining))
    }
}

struct LiveSetIterator {
    values: Rc<RefCell<SetValues>>,
    index: Cell<usize>,
}

impl Iterator for LiveSetIterator {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        next_set_value(&self.values, &self.index)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.values.borrow().active_count(self.index.get());
        (remaining, Some(remaining))
    }
}

pub enum CollectionSnapshot {
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
}

pub fn collection_snapshot(value: &Value) -> Option<CollectionSnapshot> {
    if let Some(entries) = map_state_of(value) {
        return Some(CollectionSnapshot::Map(
            entries.borrow().snapshot_live_pairs(),
        ));
    }
    set_state_of(value)
        .map(|values| CollectionSnapshot::Set(values.borrow().snapshot_live_values()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::class::{construct, instance_of};

    /// Drain an iterator result into a comma-joined string.
    fn drained(iterator: &Value) -> String {
        Value::array(iterator.iter().collect()).to_js_string()
    }

    #[test]
    fn map_and_set_delete_and_clear_release_values_immediately() {
        let map = crate::class::construct(&map_class(), vec![]);
        let marker = Rc::new(());
        let weak = Rc::downgrade(&marker);
        {
            let m = Rc::clone(&marker);
            let val = Value::function(move |_, _| {
                let _ = &m;
                Value::Undefined
            });
            map.call_method("set", vec![Value::string("k"), val]);
            assert_eq!(
                map.call_method("delete", vec![Value::string("k")]),
                Value::Bool(true)
            );
        }
        drop(marker);
        assert!(
            weak.upgrade().is_none(),
            "Map.delete must drop evicted value immediately"
        );

        let set = crate::class::construct(&set_class(), vec![]);
        let marker2 = Rc::new(());
        let weak2 = Rc::downgrade(&marker2);
        {
            let m = Rc::clone(&marker2);
            let val = Value::function(move |_, _| {
                let _ = &m;
                Value::Undefined
            });
            set.call_method("add", vec![val]);
            set.call_method("clear", vec![]);
        }
        drop(marker2);
        assert!(
            weak2.upgrade().is_none(),
            "Set.clear must drop evicted values immediately"
        );
    }

    #[test]
    fn collection_iterator_objects_observe_live_mutation() {
        // test262 for-of/{map,set}-{expand,contract}: for-of drives
        // `[Symbol.iterator]()`, so the iterator objects must be live.
        let map = new_map(vec![Value::array(vec![pair(
            Value::Number(0.0),
            Value::string("a"),
        )])]);
        let entries = map.call_method("entries", vec![]);
        let first = entries.call_method("next", vec![]);
        assert!(!first.get_property("done").to_bool());
        map.call_method("set", vec![Value::Number(1.0), Value::string("b")]);
        let second = entries.call_method("next", vec![]);
        assert_eq!(second.get_property("value").to_js_string(), "1,b");
        assert!(
            entries
                .call_method("next", vec![])
                .get_property("done")
                .to_bool()
        );
        map.call_method("set", vec![Value::Number(2.0), Value::string("c")]);
        assert!(
            entries
                .call_method("next", vec![])
                .get_property("done")
                .to_bool()
        );

        let set = construct(
            &set_class(),
            vec![Value::array(vec![Value::Number(1.0), Value::Number(2.0)])],
        );
        let values = set.call_method("values", vec![]);
        assert_eq!(
            values
                .call_method("next", vec![])
                .get_property("value")
                .to_number(),
            1.0
        );
        set.call_method("delete", vec![Value::Number(2.0)]);
        assert!(
            values
                .call_method("next", vec![])
                .get_property("done")
                .to_bool()
        );
    }

    #[test]
    fn map_and_set_expose_symbol_iterator_as_entries_and_values() {
        // vs/base DisposableStore disposes through `Iterable.is(set)`, which
        // reads `set[Symbol.iterator]` as a property.
        let map = new_map(vec![Value::array(vec![pair(
            Value::string("x"),
            Value::Number(1.0),
        )])]);
        let map_proto = map_class().get_property("prototype");
        assert_eq!(
            map_proto.get_property("__w3cos_symbol_iterator"),
            map_proto.get_property("entries")
        );
        let method = map.get_property("__w3cos_symbol_iterator");
        assert!(method.is_callable());
        assert_eq!(drained(&method.call(map.clone(), vec![])), "x,1");

        let set = construct(
            &set_class(),
            vec![Value::array(vec![Value::string("a"), Value::string("b")])],
        );
        let set_proto = set_class().get_property("prototype");
        assert_eq!(
            set_proto.get_property("__w3cos_symbol_iterator"),
            set_proto.get_property("values")
        );
        assert!(set.is_iterable());
        let method = set.get_property("__w3cos_symbol_iterator");
        assert_eq!(drained(&method.call(set.clone(), vec![])), "a,b");
        assert_eq!(Value::array(set.iter().collect()).to_js_string(), "a,b");

        // An own override still wins over the native fast path.
        set.set_property(
            "__w3cos_symbol_iterator",
            Value::function(|_, _| {
                Value::array(vec![Value::string("z")])
                    .call_method("__w3cos_symbol_iterator", vec![])
            }),
        );
        assert_eq!(Value::array(set.iter().collect()).to_js_string(), "z");
    }

    #[test]
    fn collection_iterators_expose_next_and_return_themselves() {
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("x"), Value::Number(1.0)),
            pair(Value::string("y"), Value::Number(2.0)),
        ])]);
        let values = map.call_method("values", vec![]);
        assert_eq!(
            values.call_method("__w3cos_symbol_iterator", vec![]),
            values
        );
        let first = values.call_method("__w3cos_iterator_next", vec![]);
        assert_eq!(first.get_property("value").to_number(), 1.0);
        assert!(!first.get_property("done").to_bool());
        // Iterating continues from the cursor, not from the start.
        assert_eq!(drained(&values), "2");
        let done = values.call_method("next", vec![]);
        assert!(done.get_property("done").to_bool());
        let set = new_set(vec![Value::array(vec![Value::string("a")])]);
        let keys = set.call_method("keys", vec![]);
        assert!(keys.get_property("next").is_callable());
        assert_eq!(drained(&keys), "a");
    }

    fn new_map(args: Vec<Value>) -> Value {
        construct(&map_class(), args)
    }

    fn new_set(args: Vec<Value>) -> Value {
        construct(&set_class(), args)
    }

    fn pair(key: Value, value: Value) -> Value {
        Value::array(vec![key, value])
    }

    #[test]
    fn dead_map_and_set_release_their_backing_stores() {
        // Regression: the id registry used to hold every store (and all of
        // its keys and values) forever.
        crate::promise::drain_microtasks();
        let live = || crate::page_arena::live_objects();
        let mut base = None;
        for _ in 0..3 {
            {
                let map = new_map(vec![]);
                let set = new_set(vec![]);
                for i in 0..10 {
                    let value =
                        Value::object(HashMap::from([("i".to_string(), Value::Number(i as f64))]));
                    map.call_method("set", vec![Value::Number(i as f64), value.clone()]);
                    set.call_method("add", vec![value]);
                }
                map.call_method("clear", vec![]);
            }
            crate::promise::drain_microtasks();
            let base = *base.get_or_insert_with(live);
            assert_eq!(live(), base, "map, set and their values are freed");
        }
    }

    // ── same_value_zero ──────────────────────────────────────────────────

    #[test]
    fn same_value_zero_semantics() {
        let nan = Value::Number(f64::NAN);
        assert!(nan.same_value_zero(&Value::Number(f64::NAN)));
        assert!(Value::Number(-0.0).same_value_zero(&Value::Number(0.0)));
        assert!(!Value::Number(1.0).same_value_zero(&Value::Number(-1.0)));
        assert!(Value::Undefined.same_value_zero(&Value::Undefined));
        assert!(Value::Null.same_value_zero(&Value::Null));
        assert!(!Value::Undefined.same_value_zero(&Value::Null));
        assert!(Value::string("a").same_value_zero(&Value::string("a")));
        assert!(!Value::Bool(true).same_value_zero(&Value::Bool(false)));

        // Reference identity for heap values.
        let array = Value::array(vec![]);
        assert!(array.same_value_zero(&array.clone()));
        assert!(!array.same_value_zero(&Value::array(vec![])));
        let object = Value::object(HashMap::new());
        assert!(object.same_value_zero(&object.clone()));
        assert!(!object.same_value_zero(&Value::object(HashMap::new())));

        // Function identity: clones match, fresh closures don't.
        let function = Value::function(|_, _| Value::Undefined);
        assert!(function.same_value_zero(&function.clone()));
        assert!(!function.same_value_zero(&Value::function(|_, _| Value::Undefined)));
        // Cross-type never matches.
        assert!(!Value::Number(1.0).same_value_zero(&Value::string("1")));
    }

    // ── Map ─────────────────────────────────────────────────────────────

    #[test]
    fn map_object_and_function_keys_are_distinct() {
        // The Monaco DI case: decorator functions as keys must not collapse.
        let map = new_map(vec![]);
        let decorator_a = Value::function(|_, _| Value::Undefined);
        let decorator_b = Value::function(|_, _| Value::Undefined);
        let object_key = Value::object(HashMap::new());

        map.call_method("set", vec![decorator_a.clone(), Value::string("svc-a")]);
        map.call_method("set", vec![decorator_b.clone(), Value::string("svc-b")]);
        map.call_method("set", vec![object_key.clone(), Value::Number(3.0)]);

        assert_eq!(map.get_property("size").to_number(), 3.0);
        assert_eq!(
            map.call_method("get", vec![decorator_a.clone()])
                .to_js_string(),
            "svc-a"
        );
        assert_eq!(
            map.call_method("get", vec![decorator_b]).to_js_string(),
            "svc-b"
        );
        assert_eq!(map.call_method("get", vec![object_key]).to_number(), 3.0);
        // A different closure value is a different key.
        assert!(
            map.call_method("get", vec![Value::function(|_, _| Value::Undefined)])
                .is_undefined()
        );
    }

    #[test]
    fn map_nan_and_signed_zero_keys() {
        let map = new_map(vec![]);
        map.call_method("set", vec![Value::Number(f64::NAN), Value::string("nan")]);
        assert_eq!(
            map.call_method("get", vec![Value::Number(f64::NAN)])
                .to_js_string(),
            "nan"
        );
        assert_eq!(
            map.call_method("has", vec![Value::Number(f64::NAN)]),
            Value::Bool(true)
        );

        // -0 and +0 are the same key: setting one overwrites the other and
        // the size stays 1.
        map.call_method("set", vec![Value::Number(-0.0), Value::string("neg")]);
        map.call_method("set", vec![Value::Number(0.0), Value::string("pos")]);
        assert_eq!(map.get_property("size").to_number(), 2.0);
        assert_eq!(
            map.call_method("get", vec![Value::Number(-0.0)])
                .to_js_string(),
            "pos"
        );
    }

    #[test]
    fn map_set_overwrites_in_place_and_chains() {
        let map = new_map(vec![]);
        let chained = map
            .call_method("set", vec![Value::string("k"), Value::Number(1.0)])
            .call_method("set", vec![Value::string("j"), Value::Number(2.0)]);
        // set returns the map itself.
        assert_eq!(chained.get_property("size").to_number(), 2.0);

        map.call_method("set", vec![Value::string("k"), Value::Number(9.0)]);
        assert_eq!(map.get_property("size").to_number(), 2.0);
        assert_eq!(
            map.call_method("get", vec![Value::string("k")]).to_number(),
            9.0
        );
        // Insertion order kept: k first despite the overwrite.
        assert_eq!(drained(&map.call_method("keys", vec![])), "k,j");
    }

    #[test]
    fn map_missing_key_is_undefined_and_has_is_false() {
        let map = new_map(vec![]);
        assert!(
            map.call_method("get", vec![Value::string("nope")])
                .is_undefined()
        );
        assert_eq!(
            map.call_method("has", vec![Value::string("nope")]),
            Value::Bool(false)
        );
    }

    #[test]
    fn map_delete_and_clear() {
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("a"), Value::Number(1.0)),
            pair(Value::string("b"), Value::Number(2.0)),
        ])]);
        assert_eq!(
            map.call_method("delete", vec![Value::string("a")]),
            Value::Bool(true)
        );
        assert_eq!(
            map.call_method("delete", vec![Value::string("a")]),
            Value::Bool(false)
        );
        assert_eq!(map.get_property("size").to_number(), 1.0);
        assert_eq!(
            map.call_method("delete", vec![Value::string("missing")]),
            Value::Bool(false)
        );

        map.call_method("clear", vec![]);
        assert_eq!(map.get_property("size").to_number(), 0.0);
        assert_eq!(
            map.call_method("has", vec![Value::string("b")]),
            Value::Bool(false)
        );
    }

    #[test]
    fn map_for_each_is_insertion_ordered_with_map_arg() {
        let map = new_map(vec![]);
        for (key, value) in [("c", 3.0), ("a", 1.0), ("b", 2.0)] {
            map.call_method("set", vec![Value::string(key), Value::Number(value)]);
        }
        let log = Rc::new(RefCell::new(Vec::new()));
        let seen = log.clone();
        let map_for_arg = map.clone();
        map.call_method(
            "forEach",
            vec![Value::function(move |_, args| {
                seen.borrow_mut().push(format!(
                    "{}={}",
                    args[1].to_js_string(),
                    args[0].to_js_string()
                ));
                // Third callback arg is the map itself.
                assert_eq!(args[2], map_for_arg);
                Value::Undefined
            })],
        );
        assert_eq!(
            log.borrow().as_slice(),
            &["c=3".to_string(), "a=1".to_string(), "b=2".to_string()]
        );
    }

    #[test]
    fn map_entries_keys_values_return_iterators() {
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("x"), Value::Number(1.0)),
            pair(Value::string("y"), Value::Number(2.0)),
        ])]);
        let entries = map.call_method("entries", vec![]);
        assert!(!entries.is_array());
        assert!(entries.get_property("next").is_callable());
        assert_eq!(drained(&entries), "x,1,y,2");
        assert_eq!(drained(&map.call_method("keys", vec![])), "x,y");
        assert_eq!(drained(&map.call_method("values", vec![])), "1,2");
    }

    #[test]
    fn map_size_is_live() {
        let map = new_map(vec![]);
        assert_eq!(map.get_property("size").to_number(), 0.0);
        map.call_method("set", vec![Value::string("a"), Value::Number(1.0)]);
        assert_eq!(map.get_property("size").to_number(), 1.0);
        map.call_method("set", vec![Value::string("b"), Value::Number(2.0)]);
        assert_eq!(map.get_property("size").to_number(), 2.0);
        map.call_method("delete", vec![Value::string("a")]);
        assert_eq!(map.get_property("size").to_number(), 1.0);
    }

    #[test]
    fn map_seeds_from_pairs_and_copies_maps() {
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("a"), Value::Number(1.0)),
            pair(Value::string("b"), Value::Number(2.0)),
            // Duplicate key: last write wins, position of the first kept.
            pair(Value::string("a"), Value::Number(3.0)),
            // Malformed pair tolerated (skipped).
            Value::string("not-a-pair"),
        ])]);
        assert_eq!(map.get_property("size").to_number(), 2.0);
        assert_eq!(
            map.call_method("get", vec![Value::string("a")]).to_number(),
            3.0
        );
        assert_eq!(drained(&map.call_method("keys", vec![])), "a,b");

        // new Map(other) copies entries; the copy is independent.
        let copy = new_map(vec![map.clone()]);
        assert_eq!(copy.get_property("size").to_number(), 2.0);
        map.call_method("delete", vec![Value::string("a")]);
        assert_eq!(copy.get_property("size").to_number(), 2.0);

        // Non-iterable seeds are tolerated.
        for seed in [Value::Undefined, Value::Null, Value::Number(4.0)] {
            let empty = new_map(vec![seed]);
            assert_eq!(empty.get_property("size").to_number(), 0.0);
        }
    }

    #[test]
    fn map_instanceof_and_plain_object_is_not() {
        let map = new_map(vec![]);
        assert!(instance_of(&map, &map_class()));
        assert!(!instance_of(&Value::object(HashMap::new()), &map_class()));
        assert!(!instance_of(&Value::array(vec![]), &map_class()));
        assert!(!instance_of(&Value::Number(1.0), &map_class()));
        // The class value is a singleton: prototype identity is stable.
        assert!(instance_of(&map, &map_class()));
    }

    #[test]
    fn map_for_of_yields_entry_pairs() {
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("a"), Value::Number(1.0)),
            pair(Value::string("b"), Value::Number(2.0)),
        ])]);
        let pairs: Vec<Value> = map.iter().collect();
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].to_js_string(), "a,1");
        assert_eq!(pairs[1].to_js_string(), "b,2");
    }

    #[test]
    fn map_iterator_and_for_each_observe_live_insertion_sequence() {
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("a"), Value::Number(1.0)),
            pair(Value::string("b"), Value::Number(2.0)),
        ])]);
        let mut iterator = map.iter();
        assert_eq!(iterator.next().unwrap().to_js_string(), "a,1");
        map.call_method("delete", vec![Value::string("b")]);
        map.call_method("set", vec![Value::string("c"), Value::Number(3.0)]);
        map.call_method("delete", vec![Value::string("a")]);
        map.call_method("set", vec![Value::string("a"), Value::Number(4.0)]);
        assert_eq!(iterator.next().unwrap().to_js_string(), "c,3");
        assert_eq!(iterator.next().unwrap().to_js_string(), "a,4");
        assert!(iterator.next().is_none());

        let live = new_map(vec![Value::array(vec![pair(
            Value::string("first"),
            Value::Number(1.0),
        )])]);
        let visited = Rc::new(RefCell::new(Vec::new()));
        let callback_target = live.clone();
        let callback_visited = Rc::clone(&visited);
        live.call_method(
            "forEach",
            vec![Value::function(move |_, args| {
                callback_visited.borrow_mut().push(args[1].to_js_string());
                if args[1].to_js_string() == "first" {
                    callback_target
                        .call_method("set", vec![Value::string("later"), Value::Number(2.0)]);
                }
                Value::Undefined
            })],
        );
        assert_eq!(
            visited.borrow().as_slice(),
            &["first".to_string(), "later".to_string()]
        );
    }

    #[test]
    fn map_for_each_tolerates_mutation_from_callback() {
        // Deleting inside forEach must not trip the RefCell live iterator.
        let map = new_map(vec![Value::array(vec![
            pair(Value::string("a"), Value::Number(1.0)),
            pair(Value::string("b"), Value::Number(2.0)),
        ])]);
        let target = map.clone();
        map.call_method(
            "forEach",
            vec![Value::function(move |_, _| {
                target.call_method("delete", vec![Value::string("b")]);
                Value::Undefined
            })],
        );
        assert_eq!(map.get_property("size").to_number(), 1.0);
        assert_eq!(
            map.call_method("has", vec![Value::string("b")]),
            Value::Bool(false)
        );
    }

    #[test]
    fn weak_map_uses_distinct_class_without_size() {
        let weak = construct(&weak_map_class(), vec![]);
        let key = Value::object(HashMap::new());
        weak.call_method("set", vec![key.clone(), Value::Number(1.0)]);
        assert!(weak.get_property("size").is_undefined());
        assert!(instance_of(&weak, &weak_map_class()));
        assert!(!instance_of(&weak, &map_class()));
    }

    // ── Set ─────────────────────────────────────────────────────────────

    #[test]
    fn set_add_has_delete_clear_and_chaining() {
        let set = new_set(vec![]);
        let chained = set
            .call_method("add", vec![Value::Number(1.0)])
            .call_method("add", vec![Value::Number(2.0)])
            .call_method("add", vec![Value::Number(1.0)]); // duplicate ignored
        assert_eq!(chained.get_property("size").to_number(), 2.0);
        assert_eq!(
            set.call_method("has", vec![Value::Number(1.0)]),
            Value::Bool(true)
        );
        assert_eq!(
            set.call_method("has", vec![Value::Number(9.0)]),
            Value::Bool(false)
        );
        assert_eq!(
            set.call_method("delete", vec![Value::Number(1.0)]),
            Value::Bool(true)
        );
        assert_eq!(
            set.call_method("delete", vec![Value::Number(1.0)]),
            Value::Bool(false)
        );
        assert_eq!(set.get_property("size").to_number(), 1.0);
        set.call_method("clear", vec![]);
        assert_eq!(set.get_property("size").to_number(), 0.0);
    }

    #[test]
    fn set_object_and_function_members_are_distinct() {
        let set = new_set(vec![]);
        let fn_a = Value::function(|_, _| Value::Undefined);
        let fn_b = Value::function(|_, _| Value::Undefined);
        set.call_method("add", vec![fn_a.clone()]);
        set.call_method("add", vec![fn_b]);
        set.call_method("add", vec![fn_a.clone()]); // same function: no-op
        assert_eq!(set.get_property("size").to_number(), 2.0);
        assert_eq!(set.call_method("has", vec![fn_a]), Value::Bool(true));
        assert_eq!(
            set.call_method("has", vec![Value::function(|_, _| Value::Undefined)]),
            Value::Bool(false)
        );
    }

    #[test]
    fn set_nan_and_signed_zero_members() {
        let set = new_set(vec![]);
        set.call_method("add", vec![Value::Number(f64::NAN)]);
        set.call_method("add", vec![Value::Number(f64::NAN)]);
        set.call_method("add", vec![Value::Number(-0.0)]);
        set.call_method("add", vec![Value::Number(0.0)]);
        assert_eq!(set.get_property("size").to_number(), 2.0);
        assert_eq!(
            set.call_method("has", vec![Value::Number(f64::NAN)]),
            Value::Bool(true)
        );
        assert_eq!(
            set.call_method("has", vec![Value::Number(0.0)]),
            Value::Bool(true)
        );
    }

    #[test]
    fn set_for_each_values_keys_entries_and_iteration() {
        let set = new_set(vec![Value::array(vec![
            Value::string("b"),
            Value::string("a"),
            Value::string("b"), // duplicate in seed ignored
        ])]);
        assert_eq!(set.get_property("size").to_number(), 2.0);
        assert_eq!(drained(&set.call_method("values", vec![])), "b,a");
        assert_eq!(drained(&set.call_method("keys", vec![])), "b,a");
        assert_eq!(drained(&set.call_method("entries", vec![])), "b,b,a,a");

        // forEach visits (value, value, set) in insertion order.
        let log = Rc::new(RefCell::new(Vec::new()));
        let seen = log.clone();
        set.call_method(
            "forEach",
            vec![Value::function(move |_, args| {
                assert_eq!(args[0], args[1]);
                seen.borrow_mut().push(args[0].to_js_string());
                Value::Undefined
            })],
        );
        assert_eq!(log.borrow().as_slice(), &["b".to_string(), "a".to_string()]);

        // for … of yields the values.
        let iterated: Vec<String> = set.iter().map(|v| v.to_js_string()).collect();
        assert_eq!(iterated, vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn set_aot_iterator_observes_live_insertion_sequence() {
        let set = new_set(vec![Value::array(vec![
            Value::Number(1.0),
            Value::Number(2.0),
        ])]);
        let mut iterator = set.iter();
        assert_eq!(iterator.next(), Some(Value::Number(1.0)));
        set.call_method("delete", vec![Value::Number(2.0)]);
        set.call_method("add", vec![Value::Number(3.0)]);
        set.call_method("delete", vec![Value::Number(1.0)]);
        set.call_method("add", vec![Value::Number(1.0)]);
        assert_eq!(iterator.next(), Some(Value::Number(3.0)));
        assert_eq!(iterator.next(), Some(Value::Number(1.0)));
        assert_eq!(iterator.next(), None);
    }

    #[test]
    fn set_seeds_and_copies_sets() {
        let set = new_set(vec![Value::array(vec![
            Value::Number(1.0),
            Value::Number(2.0),
            Value::Number(1.0),
        ])]);
        assert_eq!(set.get_property("size").to_number(), 2.0);

        let copy = new_set(vec![set.clone()]);
        assert_eq!(copy.get_property("size").to_number(), 2.0);
        set.call_method("delete", vec![Value::Number(1.0)]);
        assert_eq!(copy.get_property("size").to_number(), 2.0);

        // Non-iterable seeds tolerated.
        assert_eq!(
            new_set(vec![Value::Null]).get_property("size").to_number(),
            0.0
        );
        assert_eq!(
            new_set(vec![Value::Number(5.0)])
                .get_property("size")
                .to_number(),
            0.0
        );
    }

    #[test]
    fn set_for_each_tolerates_mutation_from_callback() {
        let set = new_set(vec![Value::array(vec![
            Value::Number(1.0),
            Value::Number(2.0),
        ])]);
        let target = set.clone();
        set.call_method(
            "forEach",
            vec![Value::function(move |_, _| {
                target.call_method("delete", vec![Value::Number(2.0)]);
                Value::Undefined
            })],
        );
        assert_eq!(set.get_property("size").to_number(), 1.0);
    }

    #[test]
    fn set_instanceof() {
        let set = new_set(vec![]);
        assert!(instance_of(&set, &set_class()));
        assert!(!instance_of(&Value::object(HashMap::new()), &set_class()));
        // Map and Set classes are distinct.
        assert!(!instance_of(&set, &map_class()));
        assert!(!instance_of(&new_map(vec![]), &set_class()));
    }

    #[test]
    fn typed_array_has_fixed_length_and_set() {
        let typed = crate::class::construct(&typed_array_class(), vec![Value::Number(4.0)]);
        typed.call_method(
            "set",
            vec![
                Value::array(vec![Value::Number(7.0), Value::Number(8.0)]),
                Value::Number(1.0),
            ],
        );
        assert_eq!(typed.get_property("length").to_number(), 4.0);
        assert_eq!(typed.get_property("0").to_number(), 0.0);
        assert_eq!(typed.get_property("1").to_number(), 7.0);
        assert_eq!(typed.get_property("2").to_number(), 8.0);
        let buffer = typed.get_property("buffer");
        assert_eq!(buffer.get_property("byteLength").to_number(), 4.0);

        let view = crate::class::construct(
            &typed_array_class(),
            vec![buffer, Value::Number(1.0), Value::Number(2.0)],
        );
        assert_eq!(view.get_property("length").to_number(), 2.0);
        assert_eq!(view.get_property("0").to_number(), 7.0);
        assert_eq!(view.get_property("1").to_number(), 8.0);
    }

    #[test]
    fn map_and_set_stay_compact_and_widen_lazily() {
        let m = construct(&map_class(), Vec::new());
        m.call_method("set", vec![Value::string("a"), Value::Number(1.0)]);
        m.call_method("set", vec![Value::Number(-0.0), Value::Number(2.0)]);
        m.call_method("set", vec![Value::Number(f64::NAN), Value::Number(3.0)]);
        let state = map_state_of(&m).expect("map state");
        assert!(matches!(*state.borrow(), MapEntries::Compact(_)));
        assert_eq!(
            m.call_method("get", vec![Value::Number(0.0)]).to_number(),
            2.0
        );
        assert_eq!(
            m.call_method("get", vec![Value::Number(f64::NAN)])
                .to_number(),
            3.0
        );
        m.call_method("delete", vec![Value::string("a")]);
        assert_eq!(m.get_property("size").to_number(), 2.0);
        // Widen lazily on a host Rc<String> value.
        m.call_method(
            "set",
            vec![
                Value::string("h"),
                Value::String(crate::JsString::heap("wide")),
            ],
        );
        assert!(matches!(*state.borrow(), MapEntries::Wide(_)));
        assert_eq!(
            m.call_method("get", vec![Value::string("h")])
                .to_js_string(),
            "wide"
        );
        assert_eq!(
            m.call_method("get", vec![Value::Number(0.0)]).to_number(),
            2.0
        );

        let s = construct(&set_class(), Vec::new());
        s.call_method("add", vec![Value::string("x")]);
        s.call_method("add", vec![Value::Number(42.0)]);
        let s_state = set_state_of(&s).expect("set state");
        assert!(matches!(*s_state.borrow(), SetValues::Compact(_)));
        s.call_method("add", vec![Value::String(crate::JsString::heap("wide_s"))]);
        assert!(matches!(*s_state.borrow(), SetValues::Wide(_)));
        assert_eq!(s.get_property("size").to_number(), 3.0);
    }
}
