//! Shared heap accounting for AOT, W3VM and Host-created Core values.
//!
//! This is deliberately part of `w3cos-core`: execution backends enter an
//! owner scope, while ordinary `Value` allocation sites report through the
//! same tickets. The counters are thread-local because Core heap values use
//! `Rc` and are therefore confined to their JavaScript runtime thread.

use std::cell::RefCell;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HeapKind {
    Object,
    Array,
    Function,
}

impl HeapKind {
    const fn index(self) -> usize {
        match self {
            Self::Object => 0,
            Self::Array => 1,
            Self::Function => 2,
        }
    }

    #[inline]
    const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Object,
            1 => Self::Array,
            _ => Self::Function,
        }
    }
}

/// A point-in-time view of estimated Core heap residency.
///
/// Byte values include Core containers and their owned property/element
/// storage. Opaque memory captured by Rust Host closures and external native
/// resources is intentionally outside this estimate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeapSnapshot {
    pub live_bytes: usize,
    pub peak_live_bytes: usize,
    pub live_objects: usize,
    pub live_arrays: usize,
    pub live_functions: usize,
    pub total_allocations: u64,
    pub total_allocated_bytes: u64,
}

impl HeapSnapshot {
    pub fn live_allocations(self) -> usize {
        self.live_objects
            .saturating_add(self.live_arrays)
            .saturating_add(self.live_functions)
    }
}

#[derive(Default)]
struct HeapCounters {
    /// Slot in the owner table while allocations name it (0 = none).
    slot: u16,
    live_bytes: usize,
    peak_live_bytes: usize,
    live_by_kind: [usize; 3],
    total_allocations: u64,
    total_allocated_bytes: u64,
}

impl HeapCounters {
    fn snapshot(&self) -> HeapSnapshot {
        HeapSnapshot {
            live_bytes: self.live_bytes,
            peak_live_bytes: self.peak_live_bytes,
            live_objects: self.live_by_kind[HeapKind::Object.index()],
            live_arrays: self.live_by_kind[HeapKind::Array.index()],
            live_functions: self.live_by_kind[HeapKind::Function.index()],
            total_allocations: self.total_allocations,
            total_allocated_bytes: self.total_allocated_bytes,
        }
    }

    fn allocate(&mut self, kind: HeapKind, bytes: usize) {
        self.live_by_kind[kind.index()] = self.live_by_kind[kind.index()].saturating_add(1);
        self.live_bytes = self.live_bytes.saturating_add(bytes);
        self.peak_live_bytes = self.peak_live_bytes.max(self.live_bytes);
        self.total_allocations = self.total_allocations.saturating_add(1);
        self.total_allocated_bytes = self
            .total_allocated_bytes
            .saturating_add(bytes.try_into().unwrap_or(u64::MAX));
    }

    fn resize(&mut self, old_bytes: usize, new_bytes: usize) {
        if new_bytes >= old_bytes {
            let growth = new_bytes - old_bytes;
            self.live_bytes = self.live_bytes.saturating_add(growth);
            self.peak_live_bytes = self.peak_live_bytes.max(self.live_bytes);
            self.total_allocated_bytes = self
                .total_allocated_bytes
                .saturating_add(growth.try_into().unwrap_or(u64::MAX));
        } else {
            self.live_bytes = self.live_bytes.saturating_sub(old_bytes - new_bytes);
        }
    }

    fn deallocate(&mut self, kind: HeapKind, bytes: usize) {
        self.live_by_kind[kind.index()] = self.live_by_kind[kind.index()].saturating_sub(1);
        self.live_bytes = self.live_bytes.saturating_sub(bytes);
    }
}

thread_local! {
    static GLOBAL_HEAP: RefCell<HeapCounters> = RefCell::new(HeapCounters::default());
    static CURRENT_OWNER: RefCell<Option<Rc<RefCell<HeapCounters>>>> =
        const { RefCell::new(None) };
}

/// Returns process-thread-wide Core heap counters.
pub fn heap_snapshot() -> HeapSnapshot {
    GLOBAL_HEAP.with(|heap| heap.borrow().snapshot())
}

/// An accounting domain shared by every execution backend participating in
/// one page/Realm. Enter it around AOT, W3VM or Host calls that may allocate.
#[derive(Clone, Default)]
pub struct HeapOwner(Rc<RefCell<HeapCounters>>);

impl HeapOwner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enter(&self) -> HeapScope {
        let previous = CURRENT_OWNER.with(|current| current.replace(Some(Rc::clone(&self.0))));
        HeapScope { previous }
    }

    pub fn snapshot(&self) -> HeapSnapshot {
        self.0.borrow().snapshot()
    }
}

/// Restores the prior accounting owner when a nested execution segment ends.
#[must_use = "the heap scope must live for the full execution segment"]
pub struct HeapScope {
    previous: Option<Rc<RefCell<HeapCounters>>>,
}

impl Drop for HeapScope {
    fn drop(&mut self) {
        CURRENT_OWNER.with(|current| {
            *current.borrow_mut() = self.previous.take();
        });
    }
}

/// Thread-local table of the accounting owners that still have live
/// allocations, so a [`HeapAllocation`] names its owner with a `u16` slot
/// instead of carrying an `Rc` (which made every Core heap payload 8 bytes
/// larger). Slot 0 means "no owner".
struct OwnerSlot {
    counters: Option<Rc<RefCell<HeapCounters>>>,
    /// Live allocations naming this slot.
    refs: u32,
}

thread_local! {
    static OWNERS: RefCell<Vec<OwnerSlot>> = const { RefCell::new(Vec::new()) };
    /// Free slot numbers (never 0).
    static FREE_OWNER_SLOTS: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
}

/// Slot for the current owner (registering it on first use), with one
/// more reference taken. `0` when there is no owner or the table is full.
fn acquire_owner_slot(owner: &Rc<RefCell<HeapCounters>>) -> u16 {
    let existing = owner.borrow().slot;
    OWNERS
        .try_with(|owners| {
            let mut owners = owners.borrow_mut();
            if owners.is_empty() {
                // Slot 0 is reserved for "no owner".
                owners.push(OwnerSlot {
                    counters: None,
                    refs: 0,
                });
            }
            if existing != 0 {
                owners[existing as usize].refs += 1;
                return existing;
            }
            let slot = FREE_OWNER_SLOTS
                .try_with(|free| free.borrow_mut().pop())
                .ok()
                .flatten()
                .or_else(|| {
                    let next = owners.len();
                    (next <= u16::MAX as usize).then(|| {
                        owners.push(OwnerSlot {
                            counters: None,
                            refs: 0,
                        });
                        next as u16
                    })
                });
            let Some(slot) = slot else {
                return 0;
            };
            owners[slot as usize] = OwnerSlot {
                counters: Some(Rc::clone(owner)),
                refs: 1,
            };
            owner.borrow_mut().slot = slot;
            slot
        })
        .unwrap_or(0)
}

/// Run `f` on the counters of owner slot `slot` (no-op for 0).
fn with_owner_slot(slot: u16, f: impl FnOnce(&mut HeapCounters)) {
    if slot == 0 {
        return;
    }
    let _ = OWNERS.try_with(|owners| {
        let owners = owners.borrow();
        if let Some(counters) = owners.get(slot as usize).and_then(|s| s.counters.as_ref()) {
            f(&mut counters.borrow_mut());
        }
    });
}

/// Drop one reference to owner slot `slot`; frees the slot at zero.
fn release_owner_slot(slot: u16) {
    if slot == 0 {
        return;
    }
    let released = OWNERS
        .try_with(|owners| {
            let mut owners = owners.borrow_mut();
            let entry = owners.get_mut(slot as usize)?;
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs > 0 {
                return None;
            }
            entry.counters.take()
        })
        .ok()
        .flatten();
    if let Some(counters) = released {
        counters.borrow_mut().slot = 0;
        let _ = FREE_OWNER_SLOTS.try_with(|free| free.borrow_mut().push(slot));
        // `counters` drops here, outside the table borrow.
    }
}

/// Byte counts above this are clamped (48-bit storage).
const MAX_TRACKED_BYTES: usize = u32::MAX as usize;
const WATCHED_FLAG: u8 = 0x80;
const ARRAY_CACHE_DIRTY_AUX: u8 = 0x01;
const KIND_MASK: u8 = 0x7F;

thread_local! {
    /// Out-of-line weak identities keyed by the stable address of the
    /// [`HeapAllocation`] inside its `Rc` or `PageArena` slab slot.
    static WATCH_IDS: RefCell<crate::fast_hash::FastMap<usize, u64>> =
        RefCell::new(crate::fast_hash::FastMap::default());
}

/// Lifetime ticket embedded in a Core heap allocation.
///
/// 8 bytes and 4-aligned: the 32-bit byte estimate, the owner slot, the kind
/// plus a bit indicating whether a weak identity was assigned in [`WATCH_IDS`],
/// and one spare byte the payload may use for its own flags ([`Self::aux`]).
pub(crate) struct HeapAllocation {
    bytes: std::cell::Cell<u32>,
    owner: u16,
    /// Low 7 bits: [`HeapKind`] discriminant; bit 7: has entry in [`WATCH_IDS`].
    kind_flags: std::cell::Cell<u8>,
    aux: std::cell::Cell<u8>,
}

const _: () = assert!(std::mem::size_of::<HeapAllocation>() == 8);

impl HeapAllocation {
    pub(crate) fn new(kind: HeapKind, bytes: usize) -> Self {
        let bytes = bytes.min(MAX_TRACKED_BYTES);
        let owner =
            CURRENT_OWNER.with(|current| current.borrow().as_ref().map_or(0, acquire_owner_slot));
        GLOBAL_HEAP.with(|heap| heap.borrow_mut().allocate(kind, bytes));
        with_owner_slot(owner, |counters| counters.allocate(kind, bytes));
        Self {
            bytes: std::cell::Cell::new(bytes as u32),
            owner,
            kind_flags: std::cell::Cell::new(kind.index() as u8),
            aux: std::cell::Cell::new(0),
        }
    }

    #[inline]
    fn kind(&self) -> HeapKind {
        HeapKind::from_u8(self.kind_flags.get() & KIND_MASK)
    }

    #[inline]
    fn addr(&self) -> usize {
        self as *const Self as usize
    }

    #[inline]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes.get() as usize
    }

    /// Client cache flag for array storages (typed-array view cache dirty).
    ///
    /// Stored in bit 0 of the spare [`Self::aux`] byte: bit 7 of `kind_flags`
    /// marks an out-of-line weak identity ([`WATCH_IDS`]), and arrays can be
    /// weak keys too. Only `ArrayStorage` allocations use this flag; object
    /// and function allocations keep their own flags in `aux`.
    #[inline]
    pub(crate) fn cache_dirty(&self) -> bool {
        self.aux.get() & ARRAY_CACHE_DIRTY_AUX != 0
    }

    #[inline]
    pub(crate) fn set_cache_dirty(&self, dirty: bool) {
        let cur = self.aux.get();
        self.aux.set(if dirty {
            cur | ARRAY_CACHE_DIRTY_AUX
        } else {
            cur & !ARRAY_CACHE_DIRTY_AUX
        });
    }

    /// Spare byte for the payload's own flags (starts at 0).
    #[inline]
    pub(crate) fn aux(&self) -> u8 {
        self.aux.get()
    }

    #[inline]
    pub(crate) fn set_aux(&self, value: u8) {
        self.aux.set(value);
    }

    /// Stable weak identity already assigned to this allocation, if any.
    #[inline]
    pub(crate) fn existing_watch_id(&self) -> Option<u64> {
        if self.kind_flags.get() & WATCHED_FLAG == 0 {
            return None;
        }
        let addr = self.addr();
        WATCH_IDS
            .try_with(|map| map.borrow().get(&addr).copied())
            .ok()
            .flatten()
    }

    /// Stable weak identity for WeakMap/WeakSet/WeakRef/FinalizationRegistry.
    ///
    /// Ids are thread-local, monotonic and never reused, so a dead key can
    /// never alias a live one. Once assigned, dropping this allocation posts
    /// a death notice that [`crate::weak`] processes at the next checkpoint.
    pub(crate) fn watch_id(&self) -> u64 {
        if let Some(id) = self.existing_watch_id() {
            return id;
        }
        let id = crate::weak::next_watch_id();
        let addr = self.addr();
        WATCH_IDS.with(|map| {
            map.borrow_mut().insert(addr, id);
        });
        self.kind_flags.set(self.kind_flags.get() | WATCHED_FLAG);
        id
    }

    pub(crate) fn set_bytes(&self, new_bytes: usize) {
        let new_bytes = new_bytes.min(MAX_TRACKED_BYTES);
        let old_bytes = self.bytes();
        if old_bytes == new_bytes {
            return;
        }
        self.bytes.set(new_bytes as u32);
        GLOBAL_HEAP.with(|heap| heap.borrow_mut().resize(old_bytes, new_bytes));
        with_owner_slot(self.owner, |counters| counters.resize(old_bytes, new_bytes));
    }
}

impl Drop for HeapAllocation {
    fn drop(&mut self) {
        if self.kind_flags.get() & WATCHED_FLAG != 0 {
            let addr = self.addr();
            if let Some(id) = WATCH_IDS
                .try_with(|map| map.borrow_mut().remove(&addr))
                .ok()
                .flatten()
            {
                // Only records the id: never runs JS or touches weak tables here.
                crate::weak::note_death(id);
            }
        }
        let kind = self.kind();
        let bytes = self.bytes();
        let _ = GLOBAL_HEAP.try_with(|heap| heap.borrow_mut().deallocate(kind, bytes));
        with_owner_slot(self.owner, |counters| counters.deallocate(kind, bytes));
        release_owner_slot(self.owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;
    use std::collections::HashMap;

    #[test]
    fn owner_and_global_snapshots_track_shared_core_allocations() {
        let global_before = heap_snapshot();
        crate::page_arena::reset();
        let owner = HeapOwner::new();
        let owner_before = owner.snapshot();

        let (object, array, function) = {
            let _scope = owner.enter();
            (
                Value::object(HashMap::new()),
                Value::array(vec![Value::Number(1.0)]),
                Value::function(|_, _| Value::Undefined),
            )
        };
        {
            // Materialize the lazily created `prototype` object in the owner.
            let _scope = owner.enter();
            let _ = function.get_property("prototype");
        }

        let owned = owner.snapshot();
        assert!(owned.live_bytes > owner_before.live_bytes);
        assert_eq!(owned.live_objects - owner_before.live_objects, 2);
        assert_eq!(owned.live_arrays - owner_before.live_arrays, 1);
        assert_eq!(owned.live_functions - owner_before.live_functions, 1);
        assert_eq!(
            owned.live_allocations() - owner_before.live_allocations(),
            4
        );

        for index in 0..64 {
            object.set_property(
                &format!("object-property-{index}"),
                Value::Number(index as f64),
            );
            function.set_property(
                &format!("function-property-{index}"),
                Value::Number(index as f64),
            );
            array.call_method("push", vec![Value::Number(index as f64)]);
        }
        assert!(
            owner.snapshot().live_bytes > owned.live_bytes,
            "container growth must update the original allocation owner's residency"
        );

        let global = heap_snapshot();
        assert!(global.live_bytes > global_before.live_bytes);
        assert_eq!(
            global.live_allocations() - global_before.live_allocations(),
            4
        );

        drop((object, array, function));
        crate::page_arena::reset();
        assert_eq!(owner.snapshot().live_bytes, owner_before.live_bytes);
        assert_eq!(
            owner.snapshot().live_allocations(),
            owner_before.live_allocations()
        );
    }

    #[test]
    fn owner_slots_are_released_with_the_last_allocation_and_reused() {
        crate::page_arena::reset();
        let first = HeapOwner::new();
        let second = HeapOwner::new();
        let a = {
            let _scope = first.enter();
            Value::array(vec![Value::Number(1.0)])
        };
        let first_slot = first.0.borrow().slot;
        assert_ne!(first_slot, 0, "an owner with live allocations holds a slot");
        let b = {
            let _scope = second.enter();
            Value::array(vec![Value::Number(2.0)])
        };
        assert_ne!(second.0.borrow().slot, first_slot);
        assert_eq!(first.snapshot().live_arrays, 1);
        assert_eq!(second.snapshot().live_arrays, 1);
        // Dropping the only handle frees the slot payload immediately
        // (strict refcounting), which releases the owner slot.
        drop(a);
        assert_eq!(first.snapshot().live_arrays, 0);
        assert_eq!(first.0.borrow().slot, 0, "the last drop frees the slot");
        // A freed slot is handed to the next owner that needs one, and the
        // old owner re-registers cleanly.
        let c = {
            let _scope = first.enter();
            Value::array(vec![Value::Number(3.0)])
        };
        assert_ne!(first.0.borrow().slot, 0);
        assert_eq!(first.snapshot().live_arrays, 1);
        assert_eq!(second.snapshot().live_arrays, 1);
        drop((b, c));
        crate::page_arena::reset();
        assert_eq!(first.snapshot().live_arrays, 0);
        assert_eq!(second.snapshot().live_arrays, 0);
        assert_eq!(std::mem::size_of::<HeapAllocation>(), 8);
    }

    #[test]
    fn out_of_line_watch_id_and_function_accessors_clean_up_on_drop() {
        crate::page_arena::reset();
        let before_watch = WATCH_IDS.with(|m| m.borrow().len());
        {
            let obj = Value::object(HashMap::new());
            let id = obj
                .as_object()
                .unwrap()
                .borrow()
                .heap_allocation()
                .watch_id();
            assert_ne!(id, 0);
            assert_eq!(
                obj.as_object()
                    .unwrap()
                    .borrow()
                    .heap_allocation()
                    .existing_watch_id(),
                Some(id)
            );
            assert_eq!(WATCH_IDS.with(|m| m.borrow().len()), before_watch + 1);
        }
        assert_eq!(WATCH_IDS.with(|m| m.borrow().len()), before_watch);

        // FunctionData out-of-line accessors round-trip and clean up on drop.
        {
            let f = Value::function(|_, _| Value::Undefined);
            let getter = Value::function(|_, _| Value::Number(42.0));
            let func = f.as_function().unwrap();
            assert!(func.accessor("x").is_none());
            func.define_accessor("x", Some(getter.clone()), None);
            assert!(func.accessor("x").is_some());
            assert!(func.remove_accessor("x"));
            assert!(func.accessor("x").is_none());
            func.define_accessor("y", Some(getter), None);
        }
    }
}
