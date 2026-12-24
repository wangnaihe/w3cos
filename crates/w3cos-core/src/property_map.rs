//! Shape-based property storage for [`crate::JsObject`]s and function objects.
//!
//! An ordinary object stores its own string-keyed properties as a pointer to
//! a shared [`Shape`] (hidden class) plus a flat `Vec<Value>` of slots. A
//! shape is a node in a per-thread transition tree keyed by property name:
//! objects that receive the same keys in the same order share one shape, so
//! the key list (and a key -> slot index for wide shapes) is stored once.
//! Each shape has a process-unique [`ShapeId`], which is what AOT inline
//! caches compare.
//!
//! Objects fall back to *dictionary mode* (object-local `HashMap` + ordered
//! entry list, the pre-shape representation) when a property is deleted,
//! when they grow past [`MAX_SHAPE_KEYS`], or when the thread's shape budget
//! ([`MAX_SHAPES`]) is exhausted. Dictionary objects never hit an IC.
//!
//! Shapes are an append-only cache: they are never freed (bounded by
//! [`MAX_SHAPES`]), hold no `Value`s, and store their keys as heap strings so
//! they survive `page_arena::reset`. They therefore never keep a JS value
//! alive and do not affect refcount / weak semantics.
//!
//! Key enumeration follows ECMAScript `OrdinaryOwnPropertyKeys` for string
//! keys: canonical array-index keys first in ascending numeric order, then
//! the remaining keys in insertion order.

use std::cell::{Cell, OnceCell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::mem::MaybeUninit;

use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::js_string::{JsString, SharedKey};
use crate::value::{Immediate, Value};

/// Own keys before an object leaves the shape tree for dictionary mode.
pub const MAX_SHAPE_KEYS: usize = 64;
/// Bulk-constructed objects (e.g. JSON maps) wider than this skip the shape
/// tree and go straight to an exact-sized dictionary so one-off wide JSON
/// tables do not exhaust `MAX_SHAPES` for hot classes.
const MAX_BULK_SHAPE_KEYS: usize = 16;
/// Shapes one thread may create before new transitions go to dictionary mode.
pub const MAX_SHAPES: usize = 1 << 12;
/// Prefix of internal property names (`__w3cos_getter_k`, `__w3cos_setter_k`).
pub(crate) const MARKER_PREFIX: &str = "__w3cos_";
/// Maximum UTF-8 byte length of a normal key eligible for the shared shape tree.
const MAX_SHAPE_KEY_BYTES: usize = 48;
/// Maximum UTF-8 byte length for internal `__w3cos_` accessor marker keys.
const MAX_MARKER_KEY_BYTES: usize = 64;
/// Shapes with at most this many keys are searched linearly.
const LINEAR_SCAN: usize = 8;
/// Linear lookups a wide shape serves before it builds its key index.
const INDEX_AFTER_SCANS: u8 = 8;
/// Transition lists longer than this get a hash index.
const LINEAR_TRANSITIONS: usize = 8;
/// Maximum distinct child transitions from the root shape.
const MAX_ROOT_TRANSITIONS: usize = 1024;
/// Maximum distinct child transitions from a depth-1 shape (e.g. a base class's
/// first field branched by subclasses).
const MAX_DEPTH1_TRANSITIONS: usize = 32;
/// Maximum distinct child transitions from any deeper shape (`key_len >= 2`).
/// Equal to [`LINEAR_TRANSITIONS`] so deeper shapes never allocate a transition
/// `HashTable`.
const MAX_CHILD_TRANSITIONS: usize = LINEAR_TRANSITIONS;

/// Keys eligible for the shared shape transition tree.
///
/// Hot class properties accessed via static `obj.prop` (and AOT inline caches)
/// are short ASCII identifiers (or internal `__w3cos_getter_*` / `__w3cos_setter_*`
/// markers, plus simple kebab-case names). Dynamic dictionary keys such as file
/// paths, URIs, command IDs (`workbench.action.*`), CSS custom properties
/// (`--vscode-*`), symbol keys (`__w3cos_symbol_*:*`), numeric array indices,
/// or long strings are almost never shared across objects and would permanently
/// pin `Shape` + `KeyBuf` + `SharedKey(Rc<String>)` memory; rejecting them sends
/// the object directly to the 24-byte compact `DictStore`.
#[inline]
fn is_shape_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let max_len = if key.starts_with(MARKER_PREFIX) {
        MAX_MARKER_KEY_BYTES
    } else {
        MAX_SHAPE_KEY_BYTES
    };
    if bytes.len() > max_len {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b == b'-')
}

/// Process-unique shape identity. `0` never names a shape (IC "empty").
/// [`ROOT_SHAPE_ID`] is the empty shape on every thread (the key list is
/// empty, so sharing the id across threads is sound).
pub type ShapeId = u32;
pub const ROOT_SHAPE_ID: ShapeId = 1;
static NEXT_SHAPE_ID: AtomicU32 = AtomicU32::new(ROOT_SHAPE_ID + 1);

/// True when `key` is a canonical array index (`"0"`, `"17"`, not `"01"`).
pub(crate) fn is_index_key(key: &str) -> bool {
    index_key_value(key).is_some()
}

fn index_key_value(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    if bytes[0] == b'0' {
        return (bytes.len() == 1).then_some(0);
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value: u64 = key.parse().ok()?;
    // Array indices are < 2^32 - 1.
    (value < u32::MAX as u64).then_some(value as u32)
}

/// Append-only key storage shared along a transition chain.
///
/// Filling a wide object key by key (a class prototype, a constructor table)
/// walks one chain root -> k1 -> k1,k2 -> ... and each of those shapes used
/// to own a full copy of its key list, so the chain's key memory was
/// quadratic in its width. A child that extends the chain's last key shares
/// its parent's buffer and only records a longer length; a branch (a second
/// child of a non-tip shape) or a full buffer starts a new buffer with a copy
/// of the prefix. Buffers grow by doubling, so a chain of `n` keys stores at
/// most ~`2n` keys.
///
/// Slots below `len` are written once and never changed or moved, so a
/// shape's `&[JsString]` view of `slots[..its len]` stays valid while later
/// shapes append past it.
struct KeyBuf {
    slots: Box<[UnsafeCell<MaybeUninit<SharedKey>>]>,
    len: Cell<usize>,
}

impl KeyBuf {
    fn with_prefix(prefix: &[SharedKey], capacity: usize) -> Rc<Self> {
        debug_assert!(capacity >= prefix.len());
        let slots: Box<[UnsafeCell<MaybeUninit<SharedKey>>]> = (0..capacity)
            .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
            .collect();
        let buf = Self {
            slots,
            len: Cell::new(0),
        };
        for key in prefix {
            buf.try_push(key.clone())
                .unwrap_or_else(|_| unreachable!("capacity covers the prefix"));
        }
        Rc::new(buf)
    }

    /// Writes the next slot. `Err` when the buffer is full.
    fn try_push(&self, key: SharedKey) -> Result<(), SharedKey> {
        let len = self.len.get();
        let Some(slot) = self.slots.get(len) else {
            return Err(key);
        };
        // Safety: slot `len` has never been written and no view covers it
        // (views only cover `..len`).
        unsafe { (*slot.get()).write(key) };
        self.len.set(len + 1);
        Ok(())
    }

    #[inline]
    fn prefix(&self, len: usize) -> &[SharedKey] {
        assert!(len <= self.len.get(), "key view past the written slots");
        // Safety: `UnsafeCell<MaybeUninit<T>>` has `T`'s layout, slots below
        // `self.len` are initialised and are never written again.
        unsafe { std::slice::from_raw_parts(self.slots.as_ptr().cast::<SharedKey>(), len) }
    }
}

impl Drop for KeyBuf {
    fn drop(&mut self) {
        for slot in &mut self.slots[..self.len.get()] {
            // Safety: every slot below `len` was initialised exactly once.
            unsafe { slot.get_mut().assume_init_drop() };
        }
    }
}

/// Most shapes have zero or one child: `Empty` and `One` stay inline with
/// zero heap allocation, and multi-child lists / hash tables are boxed so
/// `Shape` stays compact.
/// Child transitions keyed by each child's final own key (`child.last_key()`),
/// avoiding duplicate `SharedKey` storage in every transition slot.
type ShapeIdx = u16;
const ROOT_SHAPE_IDX: ShapeIdx = 0;

enum Transitions {
    Empty,
    One(ShapeIdx),
    Few(Box<Vec<ShapeIdx>>),
    Many(Box<hashbrown::HashTable<ShapeIdx>>),
}

impl Transitions {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Transitions::Empty => 0,
            Transitions::One(_) => 1,
            Transitions::Few(list) => list.len(),
            Transitions::Many(table) => table.len(),
        }
    }
}

const SHAPE_KEY_LEN_MASK: u32 = 0xFF;
const SHAPE_SCANS_SHIFT: u32 = 8;
const SHAPE_SCANS_MASK: u32 = 0xFF << SHAPE_SCANS_SHIFT;
const SHAPE_HAS_INDEX_BIT: u32 = 1 << 16;
const SHAPE_HAS_MARKER_BIT: u32 = 1 << 17;

/// A hidden class: an ordered own-key list shared by many objects.
pub(crate) struct Shape {
    id: ShapeId,
    /// Packed `key_len: u8 | (linear_scans: u8 << 8) | flags`.
    meta: Cell<u32>,
    /// Insertion-ordered own keys are `key_buf[..key_len]`; slot `i` of an
    /// object holds key `i`. The buffer may be shared with descendants.
    key_buf: Rc<KeyBuf>,
    /// Key -> slot index (`u8`, since `MAX_SHAPE_KEYS <= 64`) for shapes wider
    /// than [`LINEAR_SCAN`], built on first use.
    index: OnceCell<Box<hashbrown::HashTable<u8>>>,
    transitions: RefCell<Transitions>,
}

const _: () = assert!(std::mem::size_of::<Shape>() == 48);

impl Shape {
    fn pack_meta(key_len: usize, has_index_key: bool, has_marker_key: bool) -> u32 {
        debug_assert!(key_len <= MAX_SHAPE_KEYS && MAX_SHAPE_KEYS <= u8::MAX as usize);
        (key_len as u32)
            | (u32::from(has_index_key) * SHAPE_HAS_INDEX_BIT)
            | (u32::from(has_marker_key) * SHAPE_HAS_MARKER_BIT)
    }

    fn root() -> Self {
        Self {
            id: ROOT_SHAPE_ID,
            meta: Cell::new(Self::pack_meta(0, false, false)),
            key_buf: KeyBuf::with_prefix(&[], 0),
            index: OnceCell::new(),
            transitions: RefCell::new(Transitions::Empty),
        }
    }

    #[inline]
    fn key_len(&self) -> usize {
        (self.meta.get() & SHAPE_KEY_LEN_MASK) as usize
    }

    #[inline]
    fn has_index_key(&self) -> bool {
        self.meta.get() & SHAPE_HAS_INDEX_BIT != 0
    }

    #[inline]
    fn has_marker_key(&self) -> bool {
        self.meta.get() & SHAPE_HAS_MARKER_BIT != 0
    }

    #[inline]
    fn linear_scans(&self) -> u8 {
        ((self.meta.get() & SHAPE_SCANS_MASK) >> SHAPE_SCANS_SHIFT) as u8
    }

    #[inline]
    fn set_linear_scans(&self, scans: u8) {
        let cur = self.meta.get();
        self.meta
            .set((cur & !SHAPE_SCANS_MASK) | (u32::from(scans) << SHAPE_SCANS_SHIFT));
    }

    /// Insertion-ordered own keys.
    #[inline]
    pub(crate) fn keys(&self) -> &[SharedKey] {
        self.key_buf.prefix(self.key_len())
    }

    /// The final key added by this non-root shape (its incoming transition label).
    #[inline]
    fn last_key(&self) -> &str {
        let keys = self.keys();
        keys[keys.len() - 1].as_str()
    }

    #[inline]
    pub(crate) fn lookup(&self, key: &str) -> Option<usize> {
        if self.key_len() <= LINEAR_SCAN {
            return self.linear_lookup(key);
        }
        let keys = self.keys();
        if let Some(index) = self.index.get() {
            return index
                .find(key_hash(key), |&i| keys[i as usize].as_str() == key)
                .map(|&i| i as usize);
        }
        // Most shapes past LINEAR_SCAN are transient prefixes of one wide
        // object being filled key by key (a class prototype, a constructor
        // table): looked up a handful of times, then never again. An index
        // for each of them made the memory quadratic in the final width.
        // A key this shape transitions on is not one of its own keys, and
        // only a shape that keeps being searched pays for an index.
        if self.transitions_on(key) {
            return None;
        }
        let scans = self.linear_scans();
        if scans < INDEX_AFTER_SCANS {
            self.set_linear_scans(scans + 1);
            return self.linear_lookup(key);
        }
        let index = self.index.get_or_init(|| {
            let mut table = hashbrown::HashTable::with_capacity(keys.len());
            for (i, k) in keys.iter().enumerate() {
                table.insert_unique(key_hash(k.as_str()), i as u8, |&j| {
                    key_hash(keys[j as usize].as_str())
                });
            }
            Box::new(table)
        });
        index
            .find(key_hash(key), |&i| keys[i as usize].as_str() == key)
            .map(|&i| i as usize)
    }

    #[inline]
    fn linear_lookup(&self, key: &str) -> Option<usize> {
        self.keys().iter().position(|k| k.as_str() == key)
    }

    /// `key` names an existing child transition (so it is not an own key).
    fn transitions_on(&self, key: &str) -> bool {
        let Ok(transitions) = self.transitions.try_borrow() else {
            return false;
        };
        match &*transitions {
            Transitions::Empty => false,
            Transitions::One(idx) => shape_at(*idx).last_key() == key,
            Transitions::Few(list) => list.iter().any(|&idx| shape_at(idx).last_key() == key),
            Transitions::Many(table) => table
                .find(key_hash(key), |&idx| shape_at(idx).last_key() == key)
                .is_some(),
        }
    }

    /// Child shape index with `key` appended, creating it if the budget allows.
    fn transition(&self, key: &str) -> Option<ShapeIdx> {
        {
            let transitions = self.transitions.borrow();
            let found = match &*transitions {
                Transitions::Empty => None,
                Transitions::One(idx) => (shape_at(*idx).last_key() == key).then_some(*idx),
                Transitions::Few(list) => list
                    .iter()
                    .copied()
                    .find(|&idx| shape_at(idx).last_key() == key),
                Transitions::Many(table) => table
                    .find(key_hash(key), |&idx| shape_at(idx).last_key() == key)
                    .copied(),
            };
            if found.is_some() {
                return found;
            }
        }
        let key_len = self.key_len();
        if key_len >= MAX_SHAPE_KEYS || !is_shape_key(key) {
            return None;
        }
        let max_children = match key_len {
            0 => MAX_ROOT_TRANSITIONS,
            1 => MAX_DEPTH1_TRANSITIONS,
            _ => MAX_CHILD_TRANSITIONS,
        };
        if self.transitions.borrow().len() >= max_children {
            return None;
        }
        let count = SHAPE_COUNT.with(|count| {
            let cur = count.get();
            if cur >= MAX_SHAPES {
                return cur + 1;
            }
            let next = cur + 1;
            count.set(next);
            next
        });
        if count > MAX_SHAPES {
            return None;
        }
        let key = SharedKey::new(key);
        // Extend this chain's buffer when this shape is its tip; otherwise
        // (a branch, or a full buffer) copy the prefix into a new one.
        let shares =
            self.key_buf.len.get() == key_len && self.key_buf.try_push(key.clone()).is_ok();
        let key_buf = if shares {
            Rc::clone(&self.key_buf)
        } else {
            let capacity = (key_len + 1).next_power_of_two().clamp(2, MAX_SHAPE_KEYS);
            let buf = KeyBuf::with_prefix(self.keys(), capacity);
            buf.try_push(key.clone())
                .unwrap_or_else(|_| unreachable!("a new buffer has room for the key"));
            buf
        };
        let child_idx = alloc_shape(Shape {
            id: NEXT_SHAPE_ID.fetch_add(1, Ordering::Relaxed),
            meta: Cell::new(Self::pack_meta(
                key_len + 1,
                self.has_index_key() || is_index_key(key.as_str()),
                self.has_marker_key() || key.as_str().starts_with(MARKER_PREFIX),
            )),
            key_buf,
            index: OnceCell::new(),
            transitions: RefCell::new(Transitions::Empty),
        });
        let child_last_key = shape_at(child_idx).last_key();
        let mut transitions = self.transitions.borrow_mut();
        match &mut *transitions {
            Transitions::Empty => {
                *transitions = Transitions::One(child_idx);
            }
            Transitions::One(_) => {
                let Transitions::One(prev_idx) =
                    std::mem::replace(&mut *transitions, Transitions::Empty)
                else {
                    unreachable!()
                };
                let mut list = Vec::with_capacity(2);
                list.push(prev_idx);
                list.push(child_idx);
                *transitions = Transitions::Few(Box::new(list));
            }
            Transitions::Few(list) => {
                if list.len() == list.capacity() {
                    list.reserve_exact(list.len().max(1));
                }
                list.push(child_idx);
                if list.len() > LINEAR_TRANSITIONS {
                    let entries = std::mem::take(&mut **list);
                    let mut table = hashbrown::HashTable::with_capacity(entries.len());
                    for idx in entries {
                        let hash = key_hash(shape_at(idx).last_key());
                        table.insert_unique(hash, idx, |&i| key_hash(shape_at(i).last_key()));
                    }
                    *transitions = Transitions::Many(Box::new(table));
                }
            }
            Transitions::Many(table) => {
                let hash = key_hash(child_last_key);
                table.insert_unique(hash, child_idx, |&i| key_hash(shape_at(i).last_key()));
            }
        }
        Some(child_idx)
    }
}

struct ShapeStore {
    /// Append-only owning boxes; addresses never move until thread exit.
    _boxes: Vec<Box<Shape>>,
    /// Parallel raw-pointer table published into `FAST_SHAPES`.
    ptrs: Vec<*const Shape>,
}

impl ShapeStore {
    fn new() -> Self {
        let root = Box::new(Shape::root());
        let ptr = &*root as *const Shape;
        let ptrs = vec![ptr];
        publish_fast_shapes(&ptrs);
        Self {
            _boxes: vec![root],
            ptrs,
        }
    }

    fn push(&mut self, shape: Shape) -> ShapeIdx {
        let idx = self._boxes.len();
        debug_assert!(idx <= MAX_SHAPES && idx <= u16::MAX as usize);
        let boxed = Box::new(shape);
        let ptr = &*boxed as *const Shape;
        self._boxes.push(boxed);
        self.ptrs.push(ptr);
        publish_fast_shapes(&self.ptrs);
        idx as ShapeIdx
    }
}

struct FastShapes {
    ptr: Cell<*const *const Shape>,
    len: Cell<usize>,
}

impl FastShapes {
    const EMPTY: Self = Self {
        ptr: Cell::new(std::ptr::null()),
        len: Cell::new(0),
    };
}

#[inline]
fn publish_fast_shapes(ptrs: &[*const Shape]) {
    FAST_SHAPES.with(|fast| {
        fast.ptr.set(ptrs.as_ptr());
        fast.len.set(ptrs.len());
    });
}

thread_local! {
    static SHAPE_STORE: RefCell<ShapeStore> = RefCell::new(ShapeStore::new());
    static FAST_SHAPES: FastShapes = const { FastShapes::EMPTY };
    static SHAPE_COUNT: Cell<usize> = const { Cell::new(0) };
}

fn alloc_shape(shape: Shape) -> ShapeIdx {
    SHAPE_STORE.with(|store| store.borrow_mut().push(shape))
}

#[cold]
#[inline(never)]
fn init_shapes() {
    SHAPE_STORE.with(|store| {
        let store = store.borrow();
        publish_fast_shapes(&store.ptrs);
    });
}

/// Resolve a thread-local [`ShapeIdx`] to a `&Shape` without borrowing a
/// `RefCell`. Sound because shapes are append-only `Box<Shape>`s that live
/// until thread exit and `PropertyMap` is `!Send`.
#[inline(always)]
fn shape_at<'a>(idx: ShapeIdx) -> &'a Shape {
    FAST_SHAPES.with(|fast| {
        let i = idx as usize;
        if i >= fast.len.get() {
            init_shapes();
        }
        debug_assert!(i < fast.len.get());
        // Safety: `i < fast.len` and `ptrs[i]` points to an immutable `Box<Shape>`
        // owned by `SHAPE_STORE` for the remainder of the thread's lifetime.
        unsafe { &**fast.ptr.get().add(i) }
    })
}

/// Shapes created on this thread (tests / diagnostics).
pub fn shape_count() -> usize {
    SHAPE_COUNT.with(Cell::get).min(MAX_SHAPES)
}

#[inline]
fn root_shape_idx() -> ShapeIdx {
    ROOT_SHAPE_IDX
}

#[derive(Clone)]
pub(crate) struct PropertyMap {
    inner: Option<PropertyStore>,
}

/// Bit 31 of `ShapedHeader::cap_flags`: 0 = 8-byte `Immediate` slots,
/// 1 = 16-byte `Value` slots (widened on demand if a non-immediate value is stored).
const SHAPED_CAP_WIDE: u32 = 1 << 31;
const SHAPED_CAP_MASK: u32 = !SHAPED_CAP_WIDE;

/// Header of a shape-backed store. The slot values follow it in the same
/// allocation: 8 + 8 * capacity bytes while every slot is a NaN-boxed
/// [`Immediate`] (the common case for page-arena JS objects), widening to
/// 8 + 16 * capacity bytes if a non-immediate [`Value`] is stored.
#[repr(C)]
struct ShapedHeader {
    shape_idx: ShapeIdx,
    len: u16,
    cap_flags: u32,
}

const _: () = assert!(std::mem::size_of::<ShapedHeader>() == 8);
const _: () = assert!(std::mem::size_of::<ShapedHeader>() % std::mem::align_of::<Value>() == 0);
const _: () = assert!(std::mem::size_of::<ShapedHeader>() % std::mem::align_of::<Immediate>() == 0);
const _: () = assert!(std::mem::align_of::<ShapedHeader>() >= 2);
const _: () = assert!(std::mem::align_of::<DictHeader>() >= 2);

/// Owning pointer to a [`ShapedHeader`] and its trailing slots.
#[repr(transparent)]
struct ShapedBuf(std::ptr::NonNull<ShapedHeader>);

impl ShapedBuf {
    fn layout(cap: usize, wide: bool) -> std::alloc::Layout {
        let slots = if wide {
            std::alloc::Layout::array::<Value>(cap).expect("wide slot layout")
        } else {
            std::alloc::Layout::array::<Immediate>(cap).expect("compact slot layout")
        };
        std::alloc::Layout::new::<ShapedHeader>()
            .extend(slots)
            .expect("shaped layout")
            .0
            .pad_to_align()
    }

    fn with_capacity_mode(shape_idx: ShapeIdx, cap: usize, wide: bool) -> Self {
        assert!(cap <= SHAPED_CAP_MASK as usize, "shaped slot capacity");
        let layout = Self::layout(cap, wide);
        // Safety: the layout is never zero-sized (it holds the header).
        let raw = unsafe { std::alloc::alloc(layout) }.cast::<ShapedHeader>();
        let Some(ptr) = std::ptr::NonNull::new(raw) else {
            std::alloc::handle_alloc_error(layout);
        };
        let cap_flags = (cap as u32) | if wide { SHAPED_CAP_WIDE } else { 0 };
        // Safety: freshly allocated with room for the header.
        unsafe {
            ptr.as_ptr().write(ShapedHeader {
                shape_idx,
                len: 0,
                cap_flags,
            })
        };
        Self(ptr)
    }

    fn from_vec(shape_idx: ShapeIdx, slots: Vec<Value>) -> Self {
        let wide = slots.iter().any(|value| value.as_immediate().is_none());
        let mut buf = Self::with_capacity_mode(shape_idx, slots.len(), wide);
        for value in slots {
            buf.push(value);
        }
        buf
    }

    #[inline]
    fn header(&self) -> &ShapedHeader {
        // Safety: the pointer is live and owned for as long as `self`.
        unsafe { self.0.as_ref() }
    }

    #[inline]
    fn is_wide(&self) -> bool {
        self.header().cap_flags & SHAPED_CAP_WIDE != 0
    }

    #[inline]
    fn cap(&self) -> usize {
        (self.header().cap_flags & SHAPED_CAP_MASK) as usize
    }

    #[inline]
    fn wide_values(&self) -> *mut Value {
        debug_assert!(self.is_wide());
        // Safety: the slots start right after the header (no padding; see
        // the const asserts) inside the same allocation.
        unsafe { self.0.as_ptr().add(1).cast::<Value>() }
    }

    #[inline]
    fn imm_values(&self) -> *mut Immediate {
        debug_assert!(!self.is_wide());
        // Safety: as `wide_values`.
        unsafe { self.0.as_ptr().add(1).cast::<Immediate>() }
    }

    #[inline]
    fn shape_idx(&self) -> ShapeIdx {
        self.header().shape_idx
    }

    #[inline]
    fn shape(&self) -> &Shape {
        shape_at(self.header().shape_idx)
    }

    #[inline]
    fn set_shape(&mut self, shape_idx: ShapeIdx) {
        // Safety: unique access through `&mut self`.
        unsafe { self.0.as_mut().shape_idx = shape_idx };
    }

    #[inline]
    fn len(&self) -> usize {
        self.header().len as usize
    }

    #[inline]
    fn wide_slots(&self) -> &[Value] {
        debug_assert!(self.is_wide());
        // Safety: the first `len` slots are initialised.
        unsafe { std::slice::from_raw_parts(self.wide_values(), self.len()) }
    }

    #[inline]
    fn wide_slots_mut(&mut self) -> &mut [Value] {
        debug_assert!(self.is_wide());
        // Safety: as `wide_slots`, with unique access through `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.wide_values(), self.len()) }
    }

    #[inline]
    fn compact_slots(&self) -> &[Immediate] {
        debug_assert!(!self.is_wide());
        // Safety: the first `len` slots are initialised.
        unsafe { std::slice::from_raw_parts(self.imm_values(), self.len()) }
    }

    #[inline]
    fn compact_slots_mut(&mut self) -> &mut [Immediate] {
        debug_assert!(!self.is_wide());
        // Safety: as `compact_slots`, with unique access through `&mut self`.
        unsafe { std::slice::from_raw_parts_mut(self.imm_values(), self.len()) }
    }

    #[inline]
    fn get_slot(&self, index: usize) -> Option<Value> {
        if self.is_wide() {
            self.wide_slots().get(index).cloned()
        } else {
            self.compact_slots()
                .get(index)
                .copied()
                .map(Immediate::clone_value)
        }
    }

    /// Overwrite an existing slot. Returns `Ok((previous, widened))` on hit or
    /// `Err(value)` when `index >= len`.
    #[inline]
    fn replace_slot(&mut self, index: usize, value: Value) -> Result<(Value, bool), Value> {
        if index >= self.len() {
            return Err(value);
        }
        if self.is_wide() {
            return Ok((
                std::mem::replace(&mut self.wide_slots_mut()[index], value),
                false,
            ));
        }
        match value.try_into_immediate() {
            Ok(imm) => {
                let prev = std::mem::replace(&mut self.compact_slots_mut()[index], imm);
                Ok((Value::Imm(prev), false))
            }
            Err(value) => {
                self.widen(self.cap());
                Ok((
                    std::mem::replace(&mut self.wide_slots_mut()[index], value),
                    true,
                ))
            }
        }
    }

    #[inline]
    fn next_cap(cap: usize, len: usize) -> usize {
        // Exact for 1..=4, then ~1.5x (6, 9, 13, 19, 28, 42, 64) to cut
        // power-of-two capacity slack on medium objects.
        if cap < 4 {
            cap + 1
        } else {
            cap.saturating_add(cap >> 1)
                .min(MAX_SHAPE_KEYS)
                .max(len + 1)
        }
    }

    fn realloc_same_mode(&mut self, new_cap: usize) {
        let wide = self.is_wide();
        let old_cap = self.cap();
        assert!(new_cap <= SHAPED_CAP_MASK as usize, "shaped slot capacity");
        let new_layout = Self::layout(new_cap, wide);
        // Safety: `self.0` was allocated with `layout(old_cap, wide)`; the
        // header and the initialised slots move with the bytes.
        let raw = unsafe {
            std::alloc::realloc(
                self.0.as_ptr().cast(),
                Self::layout(old_cap, wide),
                new_layout.size(),
            )
        }
        .cast::<ShapedHeader>();
        let Some(ptr) = std::ptr::NonNull::new(raw) else {
            std::alloc::handle_alloc_error(new_layout);
        };
        self.0 = ptr;
        let cap_flags = (new_cap as u32) | if wide { SHAPED_CAP_WIDE } else { 0 };
        // Safety: unique access.
        unsafe { self.0.as_mut().cap_flags = cap_flags };
    }

    /// Convert a compact (`Immediate`) buffer into a wide (`Value`) buffer
    /// with capacity `new_cap`. Ownership of each `Immediate`'s reference
    /// transfers into `Value::Imm` without touching refcounts.
    #[cold]
    #[inline(never)]
    fn widen(&mut self, new_cap: usize) {
        debug_assert!(!self.is_wide());
        let len = self.len();
        let old_cap = self.cap();
        debug_assert!(new_cap >= len);
        assert!(new_cap <= SHAPED_CAP_MASK as usize, "shaped slot capacity");
        let new_layout = Self::layout(new_cap, true);
        let raw = unsafe { std::alloc::alloc(new_layout) }.cast::<ShapedHeader>();
        let Some(new_ptr) = std::ptr::NonNull::new(raw) else {
            std::alloc::handle_alloc_error(new_layout);
        };
        unsafe {
            let shape_idx = self.header().shape_idx;
            new_ptr.as_ptr().write(ShapedHeader {
                shape_idx,
                len: len as u16,
                cap_flags: (new_cap as u32) | SHAPED_CAP_WIDE,
            });
            let src = self.imm_values();
            let dst = new_ptr.as_ptr().add(1).cast::<Value>();
            for i in 0..len {
                dst.add(i).write(Value::Imm(src.add(i).read()));
            }
            std::alloc::dealloc(self.0.as_ptr().cast(), Self::layout(old_cap, false));
        }
        self.0 = new_ptr;
    }

    fn push(&mut self, value: Value) {
        let (len, cap) = (self.len(), self.cap());
        if !self.is_wide() {
            match value.try_into_immediate() {
                Ok(imm) => {
                    if len == cap {
                        self.realloc_same_mode(Self::next_cap(cap, len));
                    }
                    // Safety: `len < cap`, slot `len` is uninitialised.
                    unsafe {
                        self.imm_values().add(len).write(imm);
                        self.0.as_mut().len = (len + 1) as u16;
                    }
                    return;
                }
                Err(value) => {
                    let target_cap = if len == cap {
                        Self::next_cap(cap, len)
                    } else {
                        cap
                    };
                    self.widen(target_cap);
                    // Safety: widened with `len < target_cap`.
                    unsafe {
                        self.wide_values().add(len).write(value);
                        self.0.as_mut().len = (len + 1) as u16;
                    }
                    return;
                }
            }
        }
        if len == cap {
            self.realloc_same_mode(Self::next_cap(cap, len));
        }
        // Safety: `len < cap`, so slot `len` is in bounds and uninitialised.
        unsafe {
            self.wide_values().add(len).write(value);
            self.0.as_mut().len = (len + 1) as u16;
        }
    }

    /// The shape index and the slot values; frees the buffer.
    fn into_parts(self) -> (ShapeIdx, Vec<Value>) {
        let this = std::mem::ManuallyDrop::new(self);
        let len = this.len();
        let cap = this.cap();
        let wide = this.is_wide();
        let mut slots = Vec::with_capacity(len + 1);
        // Safety: the first `len` slots are initialised and are moved out
        // exactly once; the header's shape is read out once; then the
        // buffer is freed without dropping anything again.
        unsafe {
            if wide {
                std::ptr::copy_nonoverlapping(this.wide_values(), slots.as_mut_ptr(), len);
                slots.set_len(len);
            } else {
                let src = this.imm_values();
                for i in 0..len {
                    slots.push(Value::Imm(src.add(i).read()));
                }
            }
            let shape_idx = this.header().shape_idx;
            std::alloc::dealloc(this.0.as_ptr().cast(), Self::layout(cap, wide));
            (shape_idx, slots)
        }
    }

    fn heap_bytes(&self) -> usize {
        Self::layout(self.cap(), self.is_wide()).size()
    }
}

impl Drop for ShapedBuf {
    fn drop(&mut self) {
        let cap = self.cap();
        let wide = self.is_wide();
        // Safety: drop the initialised slots and the header once, then free.
        unsafe {
            if wide {
                std::ptr::drop_in_place(self.wide_slots_mut() as *mut [Value]);
            } else {
                let len = self.len();
                let ptr = self.imm_values();
                for i in 0..len {
                    drop(Value::Imm(ptr.add(i).read()));
                }
            }
            std::ptr::drop_in_place(self.0.as_ptr());
            std::alloc::dealloc(self.0.as_ptr().cast(), Self::layout(cap, wide));
        }
    }
}

impl Clone for ShapedBuf {
    fn clone(&self) -> Self {
        let len = self.len();
        let wide = self.is_wide();
        let mut out = Self::with_capacity_mode(self.shape_idx(), len, wide);
        if wide {
            for value in self.wide_slots() {
                out.push(value.clone());
            }
        } else {
            for &imm in self.compact_slots() {
                out.push(imm.clone_value());
            }
        }
        out
    }
}

/// One word: a [`ShapedBuf`] pointer, or a [`ThinDictBuf`] pointer with
/// the low bit set. Both pointees are at least 8-aligned.
#[repr(transparent)]
struct PropertyStore(std::ptr::NonNull<u8>);

const DICT_TAG: usize = 1;

struct DictRef<'a> {
    buf: std::mem::ManuallyDrop<ThinDictBuf>,
    _marker: std::marker::PhantomData<&'a ThinDictBuf>,
}

impl std::ops::Deref for DictRef<'_> {
    type Target = ThinDictBuf;
    #[inline]
    fn deref(&self) -> &ThinDictBuf {
        &self.buf
    }
}

struct DictMut<'a> {
    slot: &'a mut PropertyStore,
    buf: std::mem::ManuallyDrop<ThinDictBuf>,
}

impl std::ops::Deref for DictMut<'_> {
    type Target = ThinDictBuf;
    #[inline]
    fn deref(&self) -> &ThinDictBuf {
        &self.buf
    }
}

impl std::ops::DerefMut for DictMut<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut ThinDictBuf {
        &mut self.buf
    }
}

impl Drop for DictMut<'_> {
    #[inline]
    fn drop(&mut self) {
        let raw = self.buf.0.as_ptr().cast::<u8>();
        self.slot.0 = unsafe { std::ptr::NonNull::new_unchecked(raw.map_addr(|a| a | DICT_TAG)) };
    }
}

enum StoreRef<'a> {
    Shaped(&'a ShapedBuf),
    Dict(DictRef<'a>),
}

enum StoreMut<'a> {
    Shaped(&'a mut ShapedBuf),
    Dict(DictMut<'a>),
}

impl PropertyStore {
    fn shaped(buf: ShapedBuf) -> Self {
        let buf = std::mem::ManuallyDrop::new(buf);
        Self(buf.0.cast())
    }

    fn dict(buf: ThinDictBuf) -> Self {
        let buf = std::mem::ManuallyDrop::new(buf);
        let raw = buf.0.as_ptr().cast::<u8>();
        // Safety: DictHeader is 8-aligned and non-null; setting the low bit keeps it non-null.
        Self(unsafe { std::ptr::NonNull::new_unchecked(raw.map_addr(|a| a | DICT_TAG)) })
    }

    #[inline]
    fn is_dict(&self) -> bool {
        self.0.as_ptr().addr() & DICT_TAG != 0
    }

    #[inline]
    fn dict_ptr(&self) -> std::ptr::NonNull<DictHeader> {
        let raw = self
            .0
            .as_ptr()
            .map_addr(|a| a & !DICT_TAG)
            .cast::<DictHeader>();
        unsafe { std::ptr::NonNull::new_unchecked(raw) }
    }

    #[inline]
    fn view(&self) -> StoreRef<'_> {
        if self.is_dict() {
            StoreRef::Dict(DictRef {
                buf: std::mem::ManuallyDrop::new(ThinDictBuf(self.dict_ptr())),
                _marker: std::marker::PhantomData,
            })
        } else {
            // Safety: untagged, the word is exactly a `ShapedBuf`.
            StoreRef::Shaped(unsafe { &*(self as *const Self).cast::<ShapedBuf>() })
        }
    }

    #[inline]
    fn view_mut(&mut self) -> StoreMut<'_> {
        if self.is_dict() {
            let ptr = self.dict_ptr();
            StoreMut::Dict(DictMut {
                slot: self,
                buf: std::mem::ManuallyDrop::new(ThinDictBuf(ptr)),
            })
        } else {
            // Safety: untagged, the word is exactly a `ShapedBuf` (same
            // `repr(transparent)` pointer); a realloc through it updates us.
            StoreMut::Shaped(unsafe { &mut *(self as *mut Self).cast::<ShapedBuf>() })
        }
    }

    /// Take a shaped buffer out (`Err(self)` for a dictionary).
    fn into_shaped(self) -> Result<ShapedBuf, Self> {
        if self.is_dict() {
            return Err(self);
        }
        let this = std::mem::ManuallyDrop::new(self);
        Ok(ShapedBuf(this.0.cast()))
    }

    fn make_dictionary(&mut self) {
        if self.is_dict() {
            return;
        }
        // Safety: we own the shaped buffer; `self` is overwritten below
        // without dropping the moved-out word.
        let buf = ShapedBuf(self.0.cast());
        let (shape_idx, slots) = buf.into_parts();
        let shape = shape_at(shape_idx);
        let mut entries = Vec::with_capacity(slots.len());
        for (key, value) in shape.keys().iter().zip(slots) {
            entries.push((JsString::intern(key.as_str()), value));
        }
        let dict = Self::dict(ThinDictBuf::from_entries(entries, shape.has_index_key()));
        unsafe { std::ptr::write(self, dict) };
    }

    fn heap_bytes(&self) -> usize {
        match self.view() {
            StoreRef::Dict(dict) => dict.heap_bytes(),
            StoreRef::Shaped(buf) => buf.heap_bytes(),
        }
    }
}

impl Drop for PropertyStore {
    fn drop(&mut self) {
        if self.is_dict() {
            drop(ThinDictBuf(self.dict_ptr()));
        } else {
            drop(ShapedBuf(self.0.cast()));
        }
    }
}

impl Clone for PropertyStore {
    fn clone(&self) -> Self {
        match self.view() {
            StoreRef::Dict(dict) => Self::dict((*dict).clone()),
            StoreRef::Shaped(buf) => Self::shaped(buf.clone()),
        }
    }
}

/// Dictionary-mode storage: single thin allocation holding a 16-byte
/// [`DictHeader`] followed directly by entries in insertion order.
///
/// In compact mode (all keys are page-interned strings from one epoch and all
/// values are NaN-boxed [`Immediate`]s), entries are stored as parallel arrays
/// `[Immediate; cap]` (8B each) followed by `[u32; cap]` (4B page handles),
/// sharing a single `u16` epoch in the header — **12 bytes per entry** in one
/// allocation (down from a 24B `Box<DictStore>` + 16B/entry `Vec`). Widens
/// lazily to `[(JsString, Value); cap]` on heap keys, epoch mismatch, or
/// non-immediate values.
const DICT_LEN_BITS: u32 = 23;
const DICT_LEN_MASK: u64 = (1u64 << DICT_LEN_BITS) - 1;
const DICT_CAP_SHIFT: u32 = 23;
const DICT_CAP_MASK: u64 = ((1u64 << 23) - 1) << DICT_CAP_SHIFT;
const DICT_MAX_CAP: usize = (1usize << 23) - 1;
const DICT_EPOCH_SHIFT: u32 = 46;
const DICT_EPOCH_MASK: u64 = 0xFFFFu64 << DICT_EPOCH_SHIFT;
const DICT_FLAG_INDEX_KEY: u64 = 1u64 << 62;
const DICT_FLAG_WIDE: u64 = 1u64 << 63;

#[repr(C)]
struct DictHeader {
    meta: u64,
}

const _: () = assert!(std::mem::size_of::<DictHeader>() == 8);
const _: () = assert!(std::mem::size_of::<DictHeader>() % std::mem::align_of::<Immediate>() == 0);
const _: () =
    assert!(std::mem::size_of::<DictHeader>() % std::mem::align_of::<(JsString, Value)>() == 0);
const _: () = assert!(std::mem::size_of::<Immediate>() % std::mem::align_of::<u32>() == 0);

/// Dictionaries with at most this many entries have no hash index.
const DICT_LINEAR: usize = 12;

#[inline]
fn key_hash(key: &str) -> u64 {
    use std::hash::BuildHasher;
    rustc_hash::FxBuildHasher.hash_one(key)
}

#[repr(transparent)]
struct ThinDictBuf(std::ptr::NonNull<DictHeader>);

impl ThinDictBuf {
    #[inline]
    fn pack_meta(len: usize, cap: usize, epoch: u16, has_index_key: bool, wide: bool) -> u64 {
        debug_assert!(len <= DICT_MAX_CAP && cap <= DICT_MAX_CAP);
        (len as u64)
            | ((cap as u64) << DICT_CAP_SHIFT)
            | ((epoch as u64) << DICT_EPOCH_SHIFT)
            | if has_index_key {
                DICT_FLAG_INDEX_KEY
            } else {
                0
            }
            | if wide { DICT_FLAG_WIDE } else { 0 }
    }

    fn layout(cap: usize, wide: bool) -> std::alloc::Layout {
        let header = std::alloc::Layout::new::<DictHeader>();
        let entries = if wide {
            let entries =
                std::alloc::Layout::array::<(JsString, Value)>(cap).expect("wide dict layout");
            header.extend(entries).expect("wide dict layout").0
        } else {
            let values =
                std::alloc::Layout::array::<Immediate>(cap).expect("compact dict values layout");
            let handles =
                std::alloc::Layout::array::<u32>(cap).expect("compact dict handles layout");
            header
                .extend(values)
                .expect("compact dict layout")
                .0
                .extend(handles)
                .expect("compact dict layout")
                .0
        };
        // Dictionaries that can exceed DICT_LINEAR keep the optional hash-index
        // pointer in an 8-byte slot after the entries. Smaller dictionaries never
        // build an index, so they stay one header word smaller than the old
        // 16-byte DictHeader and often land in a smaller mimalloc size class.
        let layout = if Self::has_index_slot(cap) {
            entries
                .extend(std::alloc::Layout::new::<usize>())
                .expect("dict index slot layout")
                .0
        } else {
            entries
        };
        layout.pad_to_align()
    }

    #[inline]
    fn has_index_slot(cap: usize) -> bool {
        cap > DICT_LINEAR
    }

    fn with_capacity_mode(cap: usize, wide: bool, epoch: u16, has_index_key: bool) -> Self {
        assert!(cap <= DICT_MAX_CAP, "dict capacity overflow");
        let layout = Self::layout(cap, wide);
        let raw = unsafe { std::alloc::alloc(layout) }.cast::<DictHeader>();
        let Some(ptr) = std::ptr::NonNull::new(raw) else {
            std::alloc::handle_alloc_error(layout);
        };
        unsafe {
            ptr.as_ptr().write(DictHeader {
                meta: Self::pack_meta(0, cap, epoch, has_index_key, wide),
            });
        }
        let buf = Self(ptr);
        if Self::has_index_slot(cap) {
            unsafe { buf.index_slot().write(0) };
        }
        buf
    }

    #[inline]
    fn header(&self) -> &DictHeader {
        unsafe { self.0.as_ref() }
    }

    #[inline]
    fn header_mut(&mut self) -> &mut DictHeader {
        unsafe { self.0.as_mut() }
    }

    #[inline]
    fn len(&self) -> usize {
        (self.header().meta & DICT_LEN_MASK) as usize
    }

    #[inline]
    fn set_len(&mut self, len: usize) {
        debug_assert!(len <= DICT_MAX_CAP);
        let meta = self.header().meta;
        self.header_mut().meta = (meta & !DICT_LEN_MASK) | (len as u64);
    }

    #[inline]
    fn cap(&self) -> usize {
        ((self.header().meta & DICT_CAP_MASK) >> DICT_CAP_SHIFT) as usize
    }

    #[inline]
    fn set_cap(&mut self, cap: usize) {
        debug_assert!(cap <= DICT_MAX_CAP);
        let meta = self.header().meta;
        self.header_mut().meta = (meta & !DICT_CAP_MASK) | ((cap as u64) << DICT_CAP_SHIFT);
    }

    #[inline]
    fn epoch(&self) -> u32 {
        ((self.header().meta & DICT_EPOCH_MASK) >> DICT_EPOCH_SHIFT) as u32
    }

    #[inline]
    fn set_epoch(&mut self, epoch: u16) {
        let meta = self.header().meta;
        self.header_mut().meta = (meta & !DICT_EPOCH_MASK) | ((epoch as u64) << DICT_EPOCH_SHIFT);
    }

    #[inline]
    fn is_wide(&self) -> bool {
        (self.header().meta & DICT_FLAG_WIDE) != 0
    }

    #[inline]
    fn has_index_key(&self) -> bool {
        (self.header().meta & DICT_FLAG_INDEX_KEY) != 0
    }

    #[inline]
    fn set_has_index_key(&mut self) {
        self.header_mut().meta |= DICT_FLAG_INDEX_KEY;
    }

    #[inline]
    fn values_ptr_for(base: *mut DictHeader) -> *mut Immediate {
        unsafe { base.add(1).cast::<Immediate>() }
    }

    #[inline]
    fn handles_ptr_for(base: *mut DictHeader, cap: usize) -> *mut u32 {
        unsafe { base.add(1).cast::<Immediate>().add(cap).cast::<u32>() }
    }

    #[inline]
    fn wide_ptr_for(base: *mut DictHeader) -> *mut (JsString, Value) {
        unsafe { base.add(1).cast::<(JsString, Value)>() }
    }

    /// Byte offset of the trailing index pointer, 8-byte aligned.
    #[inline]
    fn index_slot_offset(cap: usize, wide: bool) -> usize {
        let end = if wide {
            std::mem::size_of::<DictHeader>() + cap * std::mem::size_of::<(JsString, Value)>()
        } else {
            std::mem::size_of::<DictHeader>()
                + cap * std::mem::size_of::<Immediate>()
                + cap * std::mem::size_of::<u32>()
        };
        (end + 7) & !7
    }

    #[inline]
    fn index_slot(&self) -> *mut usize {
        let cap = self.cap();
        debug_assert!(Self::has_index_slot(cap));
        unsafe {
            self.0
                .as_ptr()
                .cast::<u8>()
                .add(Self::index_slot_offset(cap, self.is_wide()))
                .cast::<usize>()
        }
    }

    #[inline]
    fn index_ptr(&self) -> *mut hashbrown::HashTable<u32> {
        if !Self::has_index_slot(self.cap()) {
            return std::ptr::null_mut();
        }
        unsafe { (*self.index_slot()) as *mut hashbrown::HashTable<u32> }
    }

    #[inline]
    fn index_ref(&self) -> Option<&hashbrown::HashTable<u32>> {
        unsafe { self.index_ptr().as_ref() }
    }

    #[inline]
    fn index_mut(&mut self) -> Option<&mut hashbrown::HashTable<u32>> {
        unsafe { self.index_ptr().as_mut() }
    }

    fn set_index(&mut self, index: Option<Box<hashbrown::HashTable<u32>>>) {
        let old = self.take_index();
        drop(old);
        let raw = index.map_or(0, |b| Box::into_raw(b) as usize);
        if raw == 0 && !Self::has_index_slot(self.cap()) {
            return;
        }
        debug_assert!(Self::has_index_slot(self.cap()) || raw == 0);
        if Self::has_index_slot(self.cap()) {
            unsafe { self.index_slot().write(raw) };
        } else {
            debug_assert!(raw == 0);
        }
    }

    fn take_index(&mut self) -> Option<Box<hashbrown::HashTable<u32>>> {
        let ptr = self.index_ptr();
        if ptr.is_null() {
            return None;
        }
        unsafe {
            self.index_slot().write(0);
            Some(Box::from_raw(ptr))
        }
    }

    #[inline]
    fn compact_values(&self) -> &[Immediate] {
        debug_assert!(!self.is_wide());
        unsafe { std::slice::from_raw_parts(Self::values_ptr_for(self.0.as_ptr()), self.len()) }
    }

    #[inline]
    fn compact_values_mut(&mut self) -> &mut [Immediate] {
        debug_assert!(!self.is_wide());
        unsafe { std::slice::from_raw_parts_mut(Self::values_ptr_for(self.0.as_ptr()), self.len()) }
    }

    #[inline]
    fn compact_handles(&self) -> &[u32] {
        debug_assert!(!self.is_wide());
        unsafe {
            std::slice::from_raw_parts(
                Self::handles_ptr_for(self.0.as_ptr(), self.cap()),
                self.len(),
            )
        }
    }

    #[inline]
    fn wide_slice(&self) -> &[(JsString, Value)] {
        debug_assert!(self.is_wide());
        unsafe { std::slice::from_raw_parts(Self::wide_ptr_for(self.0.as_ptr()), self.len()) }
    }

    #[inline]
    fn wide_slice_mut(&mut self) -> &mut [(JsString, Value)] {
        debug_assert!(self.is_wide());
        unsafe { std::slice::from_raw_parts_mut(Self::wide_ptr_for(self.0.as_ptr()), self.len()) }
    }

    #[inline]
    fn key_str(&self, index: usize) -> &str {
        if self.is_wide() {
            self.wide_slice()[index].0.as_str()
        } else {
            crate::page_arena::str_at(self.compact_handles()[index], self.epoch())
        }
    }

    fn from_single(key: JsString, value: Value, has_index_key: bool) -> Self {
        if let Some((handle, epoch)) = key.page_parts()
            && epoch <= u16::MAX as u32
            && let Some(_) = value.as_immediate()
        {
            let imm = value.try_into_immediate().ok().expect("checked immediate");
            let mut buf = Self::with_capacity_mode(1, false, epoch as u16, has_index_key);
            unsafe {
                Self::values_ptr_for(buf.0.as_ptr()).write(imm);
                Self::handles_ptr_for(buf.0.as_ptr(), 1).write(handle);
            }
            buf.set_len(1);
            return buf;
        }
        let mut buf = Self::with_capacity_mode(1, true, 0, has_index_key);
        unsafe {
            Self::wide_ptr_for(buf.0.as_ptr()).write((key, value));
        }
        buf.set_len(1);
        buf
    }

    fn from_entries(entries: Vec<(JsString, Value)>, has_index_key: bool) -> Self {
        let len = entries.len();
        let mut common_epoch: Option<u16> = None;
        let mut all_compact = true;
        for (k, v) in &entries {
            if v.as_immediate().is_none() {
                all_compact = false;
                break;
            }
            match k.page_parts() {
                Some((_, ep)) if ep <= u16::MAX as u32 => match common_epoch {
                    None => common_epoch = Some(ep as u16),
                    Some(prev) if prev == ep as u16 => {}
                    Some(_) => {
                        all_compact = false;
                        break;
                    }
                },
                _ => {
                    all_compact = false;
                    break;
                }
            }
        }
        let mut dict = if all_compact {
            let epoch = common_epoch.unwrap_or(0);
            let mut buf = Self::with_capacity_mode(len, false, epoch, has_index_key);
            let vals = Self::values_ptr_for(buf.0.as_ptr());
            let handles = Self::handles_ptr_for(buf.0.as_ptr(), len);
            for (i, (k, v)) in entries.into_iter().enumerate() {
                let (handle, _) = k.page_parts().expect("checked interned");
                let imm = v.try_into_immediate().ok().expect("checked immediate");
                unsafe {
                    vals.add(i).write(imm);
                    handles.add(i).write(handle);
                }
            }
            buf.set_len(len);
            buf
        } else {
            let mut buf = Self::with_capacity_mode(len, true, 0, has_index_key);
            let dst = Self::wide_ptr_for(buf.0.as_ptr());
            for (i, entry) in entries.into_iter().enumerate() {
                unsafe { dst.add(i).write(entry) };
            }
            buf.set_len(len);
            buf
        };
        if dict.len() > DICT_LINEAR {
            dict.rebuild_index();
        }
        dict
    }

    #[inline]
    fn next_cap(cap: usize) -> usize {
        if cap < 4 {
            cap + 1
        } else {
            cap.saturating_add(cap >> 1).max(cap + 1)
        }
    }

    fn realloc_same_mode(&mut self, new_cap: usize) {
        let old_cap = self.cap();
        if new_cap == old_cap {
            return;
        }
        assert!(new_cap <= DICT_MAX_CAP, "dict capacity overflow");
        let len = self.len();
        let wide = self.is_wide();
        let index = self.take_index();
        let old_layout = Self::layout(old_cap, wide);
        let new_layout = Self::layout(new_cap, wide);
        if !wide && new_cap < old_cap {
            unsafe {
                let src = Self::handles_ptr_for(self.0.as_ptr(), old_cap);
                let dst = Self::handles_ptr_for(self.0.as_ptr(), new_cap);
                std::ptr::copy(src, dst, len);
            }
        }
        let raw =
            unsafe { std::alloc::realloc(self.0.as_ptr().cast(), old_layout, new_layout.size()) }
                .cast::<DictHeader>();
        let Some(ptr) = std::ptr::NonNull::new(raw) else {
            drop(index);
            std::alloc::handle_alloc_error(new_layout);
        };
        self.0 = ptr;
        if !wide && new_cap > old_cap {
            unsafe {
                let src = Self::handles_ptr_for(self.0.as_ptr(), old_cap);
                let dst = Self::handles_ptr_for(self.0.as_ptr(), new_cap);
                std::ptr::copy(src, dst, len);
            }
        }
        self.set_cap(new_cap);
        if Self::has_index_slot(new_cap) {
            let raw_idx = index.map_or(0, |b| Box::into_raw(b) as usize);
            unsafe { self.index_slot().write(raw_idx) };
        } else {
            drop(index);
        }
    }

    #[cold]
    #[inline(never)]
    fn widen(&mut self, min_cap: usize) {
        if self.is_wide() {
            return;
        }
        let len = self.len();
        let old_cap = self.cap();
        let new_cap = min_cap.max(len);
        let epoch = self.epoch();
        let has_index = self.has_index_key();
        let index = self.take_index();
        let mut wide = Self::with_capacity_mode(new_cap, true, 0, has_index);
        if Self::has_index_slot(new_cap) {
            wide.set_index(index);
        } else {
            drop(index);
        }
        unsafe {
            let src_vals = Self::values_ptr_for(self.0.as_ptr());
            let src_handles = Self::handles_ptr_for(self.0.as_ptr(), old_cap);
            let dst = Self::wide_ptr_for(wide.0.as_ptr());
            for i in 0..len {
                let handle = src_handles.add(i).read();
                let imm = src_vals.add(i).read();
                // Ownership of the Immediate's arena ref transfers directly into Value::Imm.
                dst.add(i)
                    .write((JsString::from_page_parts(handle, epoch), Value::Imm(imm)));
            }
        }
        wide.set_len(len);
        // Free the old compact buffer without dropping moved values or taken index.
        let old_ptr = self.0;
        let wide = std::mem::ManuallyDrop::new(wide);
        self.0 = wide.0;
        unsafe {
            std::alloc::dealloc(old_ptr.as_ptr().cast(), Self::layout(old_cap, false));
        }
    }

    fn rebuild_index(&mut self) {
        let len = self.len();
        debug_assert!(Self::has_index_slot(self.cap()));
        let mut table = self
            .take_index()
            .unwrap_or_else(|| Box::new(hashbrown::HashTable::new()));
        table.clear();
        table.reserve(len, |&i| key_hash(self.key_str(i as usize)));
        for i in 0..len {
            let hash = key_hash(self.key_str(i));
            table.insert_unique(hash, i as u32, |&j| key_hash(self.key_str(j as usize)));
        }
        self.set_index(Some(table));
    }

    #[inline]
    fn position(&self, key: &str) -> Option<usize> {
        let Some(index) = self.index_ref() else {
            return if self.is_wide() {
                self.wide_slice()
                    .iter()
                    .position(|(k, _)| k.as_str() == key)
            } else {
                let epoch = self.epoch();
                self.compact_handles()
                    .iter()
                    .position(|&h| crate::page_arena::str_at(h, epoch) == key)
            };
        };
        index
            .find(key_hash(key), |&i| self.key_str(i as usize) == key)
            .map(|&i| i as usize)
    }

    #[inline]
    fn get(&self, key: &str) -> Option<Value> {
        let i = self.position(key)?;
        Some(if self.is_wide() {
            self.wide_slice()[i].1.clone()
        } else {
            self.compact_values()[i].clone_value()
        })
    }

    #[inline]
    fn replace(&mut self, key: &str, value: Value) -> Result<Value, Value> {
        let Some(i) = self.position(key) else {
            return Err(value);
        };
        if self.is_wide() {
            return Ok(std::mem::replace(&mut self.wide_slice_mut()[i].1, value));
        }
        match value.try_into_immediate() {
            Ok(imm) => {
                let prev = std::mem::replace(&mut self.compact_values_mut()[i], imm);
                Ok(Value::Imm(prev))
            }
            Err(value) => {
                self.widen(self.cap());
                Ok(std::mem::replace(&mut self.wide_slice_mut()[i].1, value))
            }
        }
    }

    /// Append a key known to be absent.
    fn push(&mut self, key: JsString, value: Value) {
        let i = self.len();
        let hash = key_hash(key.as_str());
        if !self.is_wide() {
            let can_compact = key.page_parts().and_then(|(handle, ep)| {
                if ep <= u16::MAX as u32 && (i == 0 || self.epoch() == ep) {
                    Some((handle, ep as u16))
                } else {
                    None
                }
            });
            if let Some((handle, ep)) = can_compact {
                match value.try_into_immediate() {
                    Ok(imm) => {
                        let cap = self.cap();
                        if i == cap {
                            self.realloc_same_mode(Self::next_cap(cap));
                        }
                        if i == 0 {
                            self.set_epoch(ep);
                        }
                        let new_cap = self.cap();
                        unsafe {
                            Self::values_ptr_for(self.0.as_ptr()).add(i).write(imm);
                            Self::handles_ptr_for(self.0.as_ptr(), new_cap)
                                .add(i)
                                .write(handle);
                        }
                        self.set_len(i + 1);
                    }
                    Err(value) => {
                        let next_cap = if i == self.cap() {
                            Self::next_cap(self.cap())
                        } else {
                            self.cap()
                        };
                        self.widen(next_cap);
                        self.push_wide(key, value);
                    }
                }
            } else {
                let next_cap = if i == self.cap() {
                    Self::next_cap(self.cap())
                } else {
                    self.cap()
                };
                self.widen(next_cap);
                self.push_wide(key, value);
            }
        } else {
            self.push_wide(key, value);
        }
        if let Some(mut table) = self.take_index() {
            table.insert_unique(hash, i as u32, |&j| key_hash(self.key_str(j as usize)));
            self.set_index(Some(table));
        } else if self.len() > DICT_LINEAR {
            self.rebuild_index();
        }
    }

    fn push_wide(&mut self, key: JsString, value: Value) {
        debug_assert!(self.is_wide());
        let i = self.len();
        let cap = self.cap();
        if i == cap {
            self.realloc_same_mode(Self::next_cap(cap));
        }
        unsafe {
            Self::wide_ptr_for(self.0.as_ptr())
                .add(i)
                .write((key, value));
        }
        self.set_len(i + 1);
    }

    fn remove(&mut self, key: &str) -> Option<Value> {
        let pos = self.position(key)?;
        let len = self.len();
        let value = if self.is_wide() {
            unsafe {
                let base = Self::wide_ptr_for(self.0.as_ptr());
                let (removed_key, val) = base.add(pos).read();
                drop(removed_key);
                std::ptr::copy(base.add(pos + 1), base.add(pos), len - pos - 1);
                val
            }
        } else {
            let cap = self.cap();
            unsafe {
                let vals = Self::values_ptr_for(self.0.as_ptr());
                let handles = Self::handles_ptr_for(self.0.as_ptr(), cap);
                let val = Value::Imm(vals.add(pos).read());
                std::ptr::copy(vals.add(pos + 1), vals.add(pos), len - pos - 1);
                std::ptr::copy(handles.add(pos + 1), handles.add(pos), len - pos - 1);
                val
            }
        };
        self.set_len(len - 1);
        if self.len() <= DICT_LINEAR {
            self.set_index(None);
        } else if let Some(index) = self.index_mut() {
            let pos = pos as u32;
            index.retain(|i| {
                if *i == pos {
                    return false;
                }
                if *i > pos {
                    *i -= 1;
                }
                true
            });
        }
        Some(value)
    }

    fn heap_bytes(&self) -> usize {
        let index_bytes = self.index_ref().map_or(0, |index| {
            std::mem::size_of::<hashbrown::HashTable<u32>>().saturating_add(
                index
                    .capacity()
                    .saturating_mul(std::mem::size_of::<u32>() + 1),
            )
        });
        Self::layout(self.cap(), self.is_wide())
            .size()
            .saturating_add(index_bytes)
    }
}

impl Drop for ThinDictBuf {
    fn drop(&mut self) {
        let len = self.len();
        let cap = self.cap();
        let wide = self.is_wide();
        unsafe {
            if wide {
                let base = Self::wide_ptr_for(self.0.as_ptr());
                for i in 0..len {
                    std::ptr::drop_in_place(base.add(i));
                }
            } else {
                let vals = Self::values_ptr_for(self.0.as_ptr());
                for i in 0..len {
                    drop(Value::Imm(vals.add(i).read()));
                }
            }
            drop(self.take_index());
            std::ptr::drop_in_place(self.0.as_ptr());
            std::alloc::dealloc(self.0.as_ptr().cast(), Self::layout(cap, wide));
        }
    }
}

impl Clone for ThinDictBuf {
    fn clone(&self) -> Self {
        let len = self.len();
        let wide = self.is_wide();
        let mut out =
            Self::with_capacity_mode(len, wide, self.epoch() as u16, self.has_index_key());
        if let Some(index) = self.index_ref() {
            out.set_index(Some(Box::new(index.clone())));
        }
        if wide {
            let dst = Self::wide_ptr_for(out.0.as_ptr());
            for (i, entry) in self.wide_slice().iter().enumerate() {
                unsafe { dst.add(i).write(entry.clone()) };
            }
        } else {
            let dst_vals = Self::values_ptr_for(out.0.as_ptr());
            let dst_handles = Self::handles_ptr_for(out.0.as_ptr(), len);
            for (i, (&imm, &handle)) in self
                .compact_values()
                .iter()
                .zip(self.compact_handles().iter())
                .enumerate()
            {
                let v = imm.clone_value();
                std::mem::forget(v);
                unsafe {
                    dst_vals.add(i).write(imm);
                    dst_handles.add(i).write(handle);
                }
            }
        }
        out.set_len(len);
        out
    }
}

impl PropertyMap {
    #[inline]
    pub(crate) fn new() -> Self {
        Self { inner: None }
    }

    /// Build directly from an iterator of already-ordered `(&str, Value)` pairs
    /// (e.g. `serde_json::Map`), avoiding intermediate `HashMap`s and keeping
    /// wide one-off tables out of the shared shape tree.
    pub(crate) fn from_ordered_str_entries<S: AsRef<str>>(
        len: usize,
        iter: impl IntoIterator<Item = (S, Value)>,
    ) -> Self {
        let mut out = Self::new();
        if len == 0 {
            return out;
        }
        if len > MAX_BULK_SHAPE_KEYS {
            let mut entries = Vec::with_capacity(len);
            let mut has_index_key = false;
            for (key, value) in iter {
                let k = key.as_ref();
                has_index_key |= is_index_key(k);
                entries.push((JsString::intern(k), value));
            }
            out.inner = Some(PropertyStore::dict(ThinDictBuf::from_entries(
                entries,
                has_index_key,
            )));
            return out;
        }
        let pairs: Vec<(S, Value)> = iter.into_iter().collect();
        let all_shape_keys = pairs.iter().all(|(key, _)| is_shape_key(key.as_ref()));
        let mut shape = if all_shape_keys {
            Some(root_shape_idx())
        } else {
            None
        };
        if shape.is_some() {
            for (key, _) in &pairs {
                if let Some(current) = shape {
                    shape = shape_at(current).transition(key.as_ref());
                } else {
                    break;
                }
            }
        }
        if let Some(shape) = shape {
            let wide = pairs
                .iter()
                .any(|(_, value)| value.as_immediate().is_none());
            let mut buf = ShapedBuf::with_capacity_mode(shape, pairs.len(), wide);
            for (_, value) in pairs {
                buf.push(value);
            }
            out.inner = Some(PropertyStore::shaped(buf));
            return out;
        }
        let mut entries = Vec::with_capacity(pairs.len());
        let mut has_index_key = false;
        for (key, value) in pairs {
            let k = key.as_ref();
            has_index_key |= is_index_key(k);
            entries.push((JsString::intern(k), value));
        }
        out.inner = Some(PropertyStore::dict(ThinDictBuf::from_entries(
            entries,
            has_index_key,
        )));
        out
    }

    pub(crate) fn from_interned_hashmap(mut map: HashMap<JsString, Value>) -> Self {
        let mut out = Self::new();
        if map.is_empty() {
            return out;
        }
        // An unordered HashMap has no insertion order: use sorted key order
        // (deterministic, and shared by every literal with the same keys).
        let mut order: Vec<JsString> = map.keys().cloned().collect();
        crate::js_sort::sort_by(&mut order, |left, right| left.cmp(right));
        if order.len() > MAX_BULK_SHAPE_KEYS || !order.iter().all(|key| is_shape_key(key.as_str()))
        {
            let mut has_index_key = false;
            let mut entries = Vec::with_capacity(order.len());
            for key in order {
                has_index_key |= is_index_key(key.as_str());
                let value = map.remove(&key).expect("key from order");
                entries.push((key, value));
            }
            out.inner = Some(PropertyStore::dict(ThinDictBuf::from_entries(
                entries,
                has_index_key,
            )));
            return out;
        }
        let mut slots = Vec::with_capacity(order.len());
        let mut shape = Some(root_shape_idx());
        for key in &order {
            shape = shape.and_then(|idx| shape_at(idx).transition(key.as_str()));
            if shape.is_none() {
                break;
            }
            slots.push(map.remove(key).expect("key from order"));
        }
        if let Some(shape) = shape {
            out.inner = Some(PropertyStore::shaped(ShapedBuf::from_vec(shape, slots)));
            return out;
        }
        // Too wide or out of shape budget: dictionary from the start.
        // `map` still holds the keys the shape walk did not consume.
        let has_index_key = order.iter().any(|key| is_index_key(key.as_str()));
        let consumed = slots.len();
        let mut entries = Vec::with_capacity(order.len());
        let mut order = order.into_iter();
        for value in slots {
            entries.push((order.next().expect("one key per slot"), value));
        }
        debug_assert_eq!(entries.len(), consumed);
        for key in order {
            let value = map.remove(&key).expect("key from order");
            entries.push((key, value));
        }
        out.inner = Some(PropertyStore::dict(ThinDictBuf::from_entries(
            entries,
            has_index_key,
        )));
        out
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        match self.inner.as_ref().map(PropertyStore::view) {
            None => 0,
            Some(StoreRef::Shaped(buf)) => buf.len(),
            Some(StoreRef::Dict(dict)) => dict.len(),
        }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.inner.is_none()
    }

    /// True when the map is empty or shape-backed (no per-object hash table).
    #[inline]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn is_compact(&self) -> bool {
        !matches!(
            self.inner.as_ref().map(PropertyStore::view),
            Some(StoreRef::Dict(_))
        )
    }

    /// True once the map has left the shape tree.
    #[inline]
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn is_dictionary(&self) -> bool {
        !self.is_compact()
    }

    /// Shape id for IC checks: [`ROOT_SHAPE_ID`] when empty, `None` in
    /// dictionary mode.
    #[inline]
    pub(crate) fn shape_id(&self) -> Option<ShapeId> {
        match self.inner.as_ref().map(PropertyStore::view) {
            None => Some(ROOT_SHAPE_ID),
            Some(StoreRef::Shaped(buf)) => Some(buf.shape().id),
            Some(StoreRef::Dict(_)) => None,
        }
    }

    /// `(shape id, slot)` of an own key in a shape-backed map.
    #[inline]
    pub(crate) fn shaped_slot(&self, key: &str) -> Option<(ShapeId, usize)> {
        match self.inner.as_ref().map(PropertyStore::view) {
            Some(StoreRef::Shaped(buf)) => Some((buf.shape().id, buf.shape().lookup(key)?)),
            _ => None,
        }
    }

    /// Slot value when the map currently has shape `id` (IC hit path).
    #[inline]
    pub(crate) fn slot_if_shape(&self, id: ShapeId, slot: usize) -> Option<Value> {
        match self.inner.as_ref().map(PropertyStore::view) {
            Some(StoreRef::Shaped(buf)) if buf.shape().id == id => buf.get_slot(slot),
            _ => None,
        }
    }

    /// Overwrite a slot when the map currently has shape `id` (IC hit path).
    /// Returns `Ok((previous, widened))` on hit or `Err(value)` on miss.
    #[inline]
    pub(crate) fn replace_slot_if_shape(
        &mut self,
        id: ShapeId,
        slot: usize,
        value: Value,
    ) -> Result<(Value, bool), Value> {
        match self.inner.as_mut().map(PropertyStore::view_mut) {
            Some(StoreMut::Shaped(buf)) if buf.shape().id == id => buf.replace_slot(slot, value),
            _ => Err(value),
        }
    }

    /// Heap bytes owned by this object beyond the `Option<Box>` word. The
    /// shared shape is not charged to any one object.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.inner.as_ref().map_or(0, PropertyStore::heap_bytes)
    }

    #[inline]
    pub(crate) fn get(&self, key: &str) -> Option<Value> {
        match self.inner.as_ref().map(PropertyStore::view) {
            None => None,
            Some(StoreRef::Shaped(buf)) => buf.shape().lookup(key).and_then(|i| buf.get_slot(i)),
            Some(StoreRef::Dict(dict)) => dict.get(key),
        }
    }

    #[inline]
    fn replace_existing(&mut self, key: &str, value: Value) -> Result<Value, Value> {
        match self.inner.as_mut().map(PropertyStore::view_mut) {
            None => Err(value),
            Some(StoreMut::Shaped(buf)) => {
                let Some(i) = buf.shape().lookup(key) else {
                    return Err(value);
                };
                buf.replace_slot(i, value).map(|(old, _)| old)
            }
            Some(StoreMut::Dict(mut dict)) => dict.replace(key, value),
        }
    }

    #[inline]
    pub(crate) fn contains_key(&self, key: &str) -> bool {
        match self.inner.as_ref().map(PropertyStore::view) {
            None => false,
            Some(StoreRef::Shaped(buf)) => buf.shape().lookup(key).is_some(),
            Some(StoreRef::Dict(dict)) => dict.position(key).is_some(),
        }
    }

    pub(crate) fn contains_key_or_prefixed(
        &self,
        key: &str,
        first_prefix: &str,
        second_prefix: &str,
    ) -> bool {
        if self.contains_key(key) {
            return true;
        }
        // Fall back to a scan when accessor prefixes may be present.
        self.keys().any(|candidate| {
            candidate.strip_prefix(first_prefix) == Some(key)
                || candidate.strip_prefix(second_prefix) == Some(key)
        })
    }

    pub(crate) fn insert(&mut self, key: JsString, value: Value) -> Option<Value> {
        match self.replace_existing(key.as_str(), value) {
            Ok(old) => Some(old),
            Err(value) => {
                self.add_new(key.as_str(), Some(key.clone()), value);
                None
            }
        }
    }

    /// Insert by `&str`; only allocates a key string when the key is new.
    pub(crate) fn insert_str(&mut self, key: &str, value: Value) -> Option<Value> {
        match self.replace_existing(key, value) {
            Ok(old) => Some(old),
            Err(value) => {
                self.add_new(key, None, value);
                None
            }
        }
    }

    /// Append a key known to be absent.
    fn add_new(&mut self, key: &str, interned: Option<JsString>, value: Value) {
        let store = match self.inner.as_mut() {
            Some(store) => store,
            None => {
                let root = shape_at(root_shape_idx());
                if let Some(shape) = root.transition(key) {
                    // Exact for one key: many objects (e.g. function
                    // prototypes holding only `constructor`) never get a
                    // second.
                    let mut buf =
                        ShapedBuf::with_capacity_mode(shape, 1, value.as_immediate().is_none());
                    buf.push(value);
                    self.inner = Some(PropertyStore::shaped(buf));
                    return;
                }
                let key_js = interned.unwrap_or_else(|| JsString::intern(key));
                let has_index = is_index_key(key_js.as_str());
                self.inner = Some(PropertyStore::dict(ThinDictBuf::from_single(
                    key_js, value, has_index,
                )));
                return;
            }
        };
        let need_dict = if let StoreMut::Shaped(buf) = store.view_mut() {
            if let Some(next) = buf.shape().transition(key) {
                buf.set_shape(next);
                buf.push(value);
                return;
            }
            true
        } else {
            false
        };
        if need_dict {
            store.make_dictionary();
        }
        let StoreMut::Dict(mut dict) = store.view_mut() else {
            unreachable!("dictionary after make_dictionary");
        };
        let key = interned.unwrap_or_else(|| JsString::intern(key));
        if is_index_key(key.as_str()) {
            dict.set_has_index_key();
        }
        dict.push(key, value);
    }

    pub(crate) fn remove(&mut self, key: &str) -> Option<Value> {
        let only_key = match self.inner.as_ref()?.view() {
            StoreRef::Shaped(buf) => {
                buf.shape().lookup(key)?;
                buf.len() == 1
            }
            StoreRef::Dict(_) => false,
        };
        if only_key {
            let buf = self.inner.take()?.into_shaped().ok()?;
            let (_, mut slots) = buf.into_parts();
            return slots.pop();
        }
        let store = self.inner.as_mut()?;
        // Deletes leave the shape tree (dictionary mode), so a stale IC can
        // never resolve a slot index against the shifted slot layout.
        store.make_dictionary();
        let (removed, now_empty) = {
            let StoreMut::Dict(mut dict) = store.view_mut() else {
                unreachable!("dictionary after make_dictionary");
            };
            let removed = dict.remove(key)?;
            (removed, dict.len() == 0)
        };
        if now_empty {
            self.inner = None;
        }
        Some(removed)
    }

    pub(crate) fn keys(&self) -> PropertyMapKeys<'_> {
        let (base, has_index): (PropertyMapKeys<'_>, bool) =
            match self.inner.as_ref().map(PropertyStore::view) {
                None => (PropertyMapKeys::Plain([].iter()), false),
                Some(StoreRef::Shaped(buf)) => (
                    PropertyMapKeys::Plain(buf.shape().keys().iter()),
                    buf.shape().has_index_key(),
                ),
                Some(StoreRef::Dict(dict)) => {
                    let has_idx = dict.has_index_key();
                    let base = if dict.is_wide() {
                        // Safety: pointer lives for `'_` inside `self.inner`.
                        let slice = unsafe {
                            std::slice::from_raw_parts(
                                ThinDictBuf::wide_ptr_for(dict.0.as_ptr()),
                                dict.len(),
                            )
                        };
                        PropertyMapKeys::Entries(slice.iter())
                    } else {
                        let slice = unsafe {
                            std::slice::from_raw_parts(
                                ThinDictBuf::handles_ptr_for(dict.0.as_ptr(), dict.cap()),
                                dict.len(),
                            )
                        };
                        PropertyMapKeys::CompactHandles(slice.iter(), dict.epoch())
                    };
                    (base, has_idx)
                }
            };
        if !has_index {
            return base;
        }
        let mut indexed: Vec<(u32, &str)> = Vec::new();
        let mut named: Vec<&str> = Vec::with_capacity(self.len());
        for key in base {
            match index_key_value(key) {
                Some(index) => indexed.push((index, key)),
                None => named.push(key),
            }
        }
        indexed.sort_by_key(|(index, _)| *index);
        let mut ordered: Vec<&str> = indexed.into_iter().map(|(_, key)| key).collect();
        ordered.extend(named);
        PropertyMapKeys::Ordered(ordered.into_iter())
    }

    /// May contain an internal `__w3cos_` key (accessor halves). `false`
    /// is exact: no own key starts with [`MARKER_PREFIX`].
    #[inline]
    pub(crate) fn may_have_marker_key(&self) -> bool {
        match self.inner.as_ref().map(PropertyStore::view) {
            None => false,
            Some(StoreRef::Shaped(buf)) => buf.shape().has_marker_key(),
            Some(StoreRef::Dict(_)) => true,
        }
    }

    pub(crate) fn any_key(&self, mut f: impl FnMut(&str) -> bool) -> bool {
        match self.inner.as_ref().map(PropertyStore::view) {
            None => false,
            Some(StoreRef::Shaped(buf)) => buf.shape().keys().iter().any(|key| f(key.as_str())),
            Some(StoreRef::Dict(dict)) => {
                if dict.is_wide() {
                    dict.wide_slice().iter().any(|(key, _)| f(key.as_str()))
                } else {
                    let epoch = dict.epoch();
                    dict.compact_handles()
                        .iter()
                        .any(|&h| f(crate::page_arena::str_at(h, epoch)))
                }
            }
        }
    }
}

impl Default for PropertyMap {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) enum PropertyMapKeys<'a> {
    Plain(std::slice::Iter<'a, SharedKey>),
    CompactHandles(std::slice::Iter<'a, u32>, u32),
    Entries(std::slice::Iter<'a, (JsString, Value)>),
    Ordered(std::vec::IntoIter<&'a str>),
}

impl<'a> Iterator for PropertyMapKeys<'a> {
    type Item = &'a str;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            PropertyMapKeys::Plain(iter) => iter.next().map(SharedKey::as_str),
            PropertyMapKeys::CompactHandles(iter, epoch) => {
                iter.next().map(|&h| crate::page_arena::str_at(h, *epoch))
            }
            PropertyMapKeys::Entries(iter) => iter.next().map(|(key, _)| key.as_str()),
            PropertyMapKeys::Ordered(iter) => iter.next(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shapes_stay_compact() {
        // id and key_len share a word; the key index and the hashed
        // transition table are boxed because few shapes ever build them.
        let size = std::mem::size_of::<Shape>();
        assert!(size <= 48, "Shape grew to {size} bytes");
        let root = shape_at(root_shape_idx());
        let child_idx = root.transition("compact-probe-a").unwrap();
        let child = shape_at(child_idx);
        let grandchild_idx = child.transition("compact-probe-b").unwrap();
        let grandchild = shape_at(grandchild_idx);
        // A chain shape with a single child stays inline with zero heap allocation.
        match &*child.transitions.borrow() {
            Transitions::One(next) => {
                assert_eq!(shape_at(*next).last_key(), "compact-probe-b");
                assert_eq!(*next, grandchild_idx);
            }
            _ => panic!("one child stays inline"),
        }
        assert_eq!(grandchild.keys().len(), 2);
        let sibling_idx = child.transition("compact-probe-c").unwrap();
        assert_ne!(sibling_idx, grandchild_idx);
        assert_eq!(
            child.transition("compact-probe-b").map(|i| shape_at(i).id),
            Some(grandchild.id)
        );
    }

    use super::*;

    fn keys(map: &PropertyMap) -> Vec<String> {
        map.keys().map(str::to_string).collect()
    }

    fn build(keys: &[&str]) -> PropertyMap {
        let mut map = PropertyMap::new();
        for (i, key) in keys.iter().enumerate() {
            map.insert_str(key, Value::Number(i as f64));
        }
        map
    }

    #[test]
    fn shaped_store_is_compact_and_small_objects_hold_exact_slots() {
        // A shape-backed store is one allocation: a 16-byte header (shape
        // pointer, len, capacity) followed by exactly the slots it needs.
        assert_eq!(std::mem::size_of::<PropertyMap>(), 8);
        assert_eq!(std::mem::size_of::<ShapedHeader>(), 8);
        let mut one = PropertyMap::new();
        one.insert_str("constructor", Value::Number(1.0));
        assert_eq!(
            one.heap_bytes(),
            std::mem::size_of::<ShapedHeader>() + std::mem::size_of::<Immediate>()
        );
        let mut grown = PropertyMap::new();
        for (index, key) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            grown.insert_str(key, Value::Number(index as f64));
        }
        assert!(grown.is_compact());
        assert_eq!(grown.len(), 5);
        assert_eq!(grown.get("e").map(|v| v.to_number()), Some(4.0));
        assert_eq!(grown.get("a").map(|v| v.to_number()), Some(0.0));
        grown.remove("c");
        assert!(grown.is_dictionary());
        assert_eq!(grown.get("d").map(|v| v.to_number()), Some(3.0));
        assert!(grown.get("c").is_none());
    }

    #[test]
    fn compact_shaped_widens_on_non_immediate_and_preserves_arena_refs() {
        let mut map = PropertyMap::new();
        let child_obj = Value::object(HashMap::new());
        let child_fn = Value::function(|_, _| Value::Number(9.0));
        map.insert_str("a", Value::Number(1.0));
        map.insert_str("b", child_obj.clone());
        map.insert_str("c", child_fn.clone());
        assert!(map.is_compact());
        assert_eq!(
            map.heap_bytes(),
            std::mem::size_of::<ShapedHeader>() + 3 * std::mem::size_of::<Immediate>()
        );
        // Clone compact map and drop original; arena handles must remain valid.
        let mut cloned = map.clone();
        drop(map);
        assert_eq!(cloned.get("a").map(|v| v.to_number()), Some(1.0));
        assert!(cloned.get("b").is_some_and(|v| v.is_object()));
        assert_eq!(
            cloned
                .get("c")
                .map(|v| v.call(Value::Undefined, Vec::new()).to_number()),
            Some(9.0)
        );
        // Overwriting an existing slot with a non-immediate widens the buffer.
        let host_obj = Value::Object(Rc::new(RefCell::new(crate::JsObject::new())));
        let (shape, slot) = cloned.shaped_slot("a").expect("shaped");
        let (old, widened) = cloned
            .replace_slot_if_shape(shape, slot, host_obj)
            .expect("ic hit");
        assert_eq!(old.to_number(), 1.0);
        assert!(widened);
        assert_eq!(
            cloned.heap_bytes(),
            std::mem::size_of::<ShapedHeader>() + 3 * std::mem::size_of::<Value>()
        );
        assert!(cloned.get("a").is_some_and(|v| v.is_object()));
        assert!(cloned.get("b").is_some_and(|v| v.is_object()));
        // Pushing a non-immediate onto a compact map also widens cleanly.
        let mut push_widen = PropertyMap::new();
        push_widen.insert_str("x", Value::Number(7.0));
        assert_eq!(
            push_widen.heap_bytes(),
            std::mem::size_of::<ShapedHeader>() + std::mem::size_of::<Immediate>()
        );
        push_widen.insert_str(
            "y",
            Value::Object(Rc::new(RefCell::new(crate::JsObject::new()))),
        );
        assert_eq!(
            push_widen.heap_bytes(),
            std::mem::size_of::<ShapedHeader>() + 2 * std::mem::size_of::<Value>()
        );
        assert_eq!(push_widen.get("x").map(|v| v.to_number()), Some(7.0));
        assert!(push_widen.get("y").is_some_and(|v| v.is_object()));
    }

    #[test]
    fn transition_chains_share_one_key_buffer_and_branches_copy() {
        let names: Vec<String> = (0..20).map(|i| format!("chain_share_key_{i}")).collect();
        let mut chain = vec![root_shape_idx()];
        for name in &names {
            let next = shape_at(*chain.last().unwrap())
                .transition(name)
                .expect("budget");
            chain.push(next);
        }
        // Every shape sees exactly its own prefix of keys.
        for (len, &idx) in chain.iter().enumerate() {
            let shape = shape_at(idx);
            let keys: Vec<&str> = shape.keys().iter().map(SharedKey::as_str).collect();
            let expected: Vec<&str> = names[..len].iter().map(String::as_str).collect();
            assert_eq!(keys, expected);
            assert_eq!(shape.lookup(&names[0]), (len > 0).then_some(0));
        }
        // Shapes 4..=4 share a buffer of capacity 4, 5..=8 one of 8, 9..=16
        // one of 16: a chain of n keys stores under 2n keys, not n^2/2.
        assert!(Rc::ptr_eq(
            &shape_at(chain[3]).key_buf,
            &shape_at(chain[4]).key_buf
        ));
        assert!(Rc::ptr_eq(
            &shape_at(chain[5]).key_buf,
            &shape_at(chain[8]).key_buf
        ));
        assert!(Rc::ptr_eq(
            &shape_at(chain[9]).key_buf,
            &shape_at(chain[16]).key_buf
        ));
        assert!(!Rc::ptr_eq(
            &shape_at(chain[4]).key_buf,
            &shape_at(chain[5]).key_buf
        ));
        // A second child of a non-tip shape gets its own copy of the prefix
        // and leaves the original chain untouched.
        let branch = shape_at(chain[2])
            .transition("chain_share_branch")
            .expect("budget");
        assert!(!Rc::ptr_eq(
            &shape_at(branch).key_buf,
            &shape_at(chain[2]).key_buf
        ));
        let branch_keys: Vec<&str> = shape_at(branch)
            .keys()
            .iter()
            .map(SharedKey::as_str)
            .collect();
        assert_eq!(
            branch_keys,
            vec![names[0].as_str(), names[1].as_str(), "chain_share_branch"]
        );
        assert_eq!(shape_at(chain[3]).keys()[2].as_str(), names[2]);
        // Re-walking finds the same shapes.
        assert_eq!(shape_at(chain[2]).transition(&names[2]).unwrap(), chain[3]);
    }

    #[test]
    fn wide_shapes_index_only_once_they_keep_being_searched() {
        let keys: Vec<String> = (0..40).map(|i| format!("wide_index_key_{i}")).collect();
        let mut map = PropertyMap::new();
        for (i, key) in keys.iter().enumerate() {
            assert!(map.get(key).is_none(), "fill-path miss");
            map.insert_str(key, Value::Number(i as f64));
        }
        let shape_idx = match map.inner.as_ref().map(PropertyStore::view) {
            Some(StoreRef::Shaped(buf)) => buf.shape_idx(),
            _ => panic!("40 keys stay shape-backed"),
        };
        // Every prefix shape was searched once on the way: none indexed.
        let mut prefix = root_shape_idx();
        for key in &keys {
            prefix = shape_at(prefix)
                .transition(key)
                .expect("existing transition");
            assert!(
                shape_at(prefix).index.get().is_none(),
                "{} keys",
                shape_at(prefix).keys().len()
            );
        }
        assert_eq!(prefix, shape_idx);
        // Lookups stay correct before and after the index exists.
        for round in 0..3 {
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(
                    map.get(key).map(|v| v.to_number()),
                    Some(i as f64),
                    "round {round}"
                );
            }
            assert!(map.get("wide_index_key_absent").is_none());
        }
        assert!(
            shape_at(shape_idx).index.get().is_some(),
            "a shape that keeps being searched indexes"
        );
    }

    #[test]
    fn wave21_compact_8b_shaped_and_dict_headers() {
        assert_eq!(std::mem::size_of::<ShapedHeader>(), 8);
        assert_eq!(std::mem::size_of::<DictHeader>(), 8);
        // 1-property shaped map: 8B header + 8B slot = 16B.
        let mut shaped = PropertyMap::new();
        shaped.insert_str("w21_a", Value::Number(1.0));
        assert_eq!(shaped.heap_bytes(), 16);
        shaped.insert_str("w21_b", Value::Number(2.0));
        assert_eq!(shaped.heap_bytes(), 24);
        // 1-property compact dict map: 8B header + 12B entry padded to 8 = 24B.
        let mut dict = PropertyMap::new();
        dict.insert_str("w21.dyn.0", Value::Number(0.0));
        assert_eq!(dict.heap_bytes(), 24);
        // Grow past DICT_LINEAR (12) so out-of-line DICT_INDICES is created,
        // reallocated, cloned, widened, shrunk, and cleaned up on drop.
        for i in 1..20 {
            dict.insert_str(&format!("w21.dyn.{i}"), Value::Number(i as f64));
        }
        let cloned = dict.clone();
        for i in 0..20 {
            assert_eq!(
                cloned.get(&format!("w21.dyn.{i}")).map(|v| v.to_number()),
                Some(i as f64)
            );
        }
        // Widen with a non-immediate value while indexed.
        let wide_obj = Value::Object(Rc::new(RefCell::new(crate::JsObject::new())));
        dict.insert_str("w21.dyn.wide", wide_obj);
        assert!(dict.get("w21.dyn.wide").is_some_and(|v| v.is_object()));
        for i in 0..20 {
            assert_eq!(
                dict.get(&format!("w21.dyn.{i}")).map(|v| v.to_number()),
                Some(i as f64)
            );
        }
        // Remove back below DICT_LINEAR to drop the out-of-line index.
        for i in 0..12 {
            assert!(dict.remove(&format!("w21.dyn.{i}")).is_some());
        }
        assert!(dict.get("w21.dyn.wide").is_some_and(|v| v.is_object()));
    }

    #[test]
    fn empty_map_is_null_and_compact() {
        let map = PropertyMap::new();
        assert!(map.is_empty());
        assert!(map.is_compact());
        assert_eq!(map.heap_bytes(), 0);
        assert_eq!(map.shape_id(), Some(ROOT_SHAPE_ID));
        assert_eq!(
            std::mem::size_of::<PropertyMap>(),
            std::mem::size_of::<usize>()
        );
    }

    #[test]
    fn same_key_order_shares_one_shape() {
        let a = build(&["x", "y", "z"]);
        let b = build(&["x", "y", "z"]);
        let c = build(&["y", "x", "z"]);
        assert!(a.is_compact() && b.is_compact() && c.is_compact());
        assert_eq!(a.shape_id(), b.shape_id());
        assert_ne!(a.shape_id(), c.shape_id());
        // Prefix shapes are the transition tree's interior nodes.
        let prefix = build(&["x", "y"]);
        assert_ne!(prefix.shape_id(), a.shape_id());
        assert_eq!(prefix.shape_id(), build(&["x", "y"]).shape_id());
        assert_eq!(a.shaped_slot("z").map(|(_, slot)| slot), Some(2));
        assert_eq!(c.shaped_slot("z").map(|(_, slot)| slot), Some(2));
        assert_eq!(c.shaped_slot("x").map(|(_, slot)| slot), Some(1));
    }

    #[test]
    fn overwrite_keeps_shape_and_insertion_order() {
        let mut map = build(&["a", "b"]);
        let shape = map.shape_id();
        assert!(map.insert_str("a", Value::Number(3.0)).is_some());
        assert_eq!(map.shape_id(), shape);
        assert_eq!(keys(&map), vec!["a", "b"]);
        assert_eq!(map.get("a").map(|v| v.to_number()), Some(3.0));
    }

    #[test]
    fn wide_shapes_use_index_and_stay_compact() {
        let names: Vec<String> = (0..MAX_SHAPE_KEYS).map(|i| format!("k{i}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut map = build(&refs);
        assert!(map.is_compact());
        for (i, name) in names.iter().enumerate() {
            assert_eq!(map.get(name).map(|v| v.to_number()), Some(i as f64));
        }
        // One past the limit goes to dictionary mode, order preserved.
        map.insert_str("overflow", Value::Bool(true));
        assert!(map.is_dictionary());
        assert_eq!(map.shape_id(), None);
        assert_eq!(keys(&map).last().map(String::as_str), Some("overflow"));
        assert_eq!(keys(&map).len(), MAX_SHAPE_KEYS + 1);
    }

    #[test]
    fn delete_goes_to_dictionary_and_keeps_order() {
        let mut map = build(&["a", "b", "c"]);
        assert!(map.remove("missing").is_none());
        assert!(map.is_compact(), "a failed delete keeps the shape");
        assert_eq!(map.remove("b").map(|v| v.to_number()), Some(1.0));
        assert!(map.is_dictionary());
        assert_eq!(map.shape_id(), None);
        assert_eq!(keys(&map), vec!["a", "c"]);
        map.insert_str("b", Value::Number(9.0));
        assert_eq!(keys(&map), vec!["a", "c", "b"]);
        assert!(map.shaped_slot("a").is_none());
    }

    #[test]
    fn remove_back_to_empty_drops_box() {
        let mut map = PropertyMap::new();
        map.insert(JsString::intern("only"), Value::Number(1.0));
        assert!(map.is_compact());
        assert!(map.remove("only").is_some());
        assert!(map.is_empty());
        assert_eq!(map.heap_bytes(), 0);
        assert_eq!(map.shape_id(), Some(ROOT_SHAPE_ID));
    }

    #[test]
    fn integer_keys_enumerate_first_in_ascending_order() {
        let map = build(&["b", "10", "a", "2", "01", "0", "4294967295"]);
        // "01" and 2^32-1 are not array indices: they keep insertion order.
        assert_eq!(
            keys(&map),
            vec!["0", "2", "10", "b", "a", "01", "4294967295"]
        );
        let mut dict = map.clone();
        dict.remove("a");
        assert!(dict.is_dictionary());
        assert_eq!(keys(&dict), vec!["0", "2", "10", "b", "01", "4294967295"]);
    }

    #[test]
    fn shape_keys_survive_page_reset() {
        let map = build(&["survives_reset_key"]);
        crate::page_arena::reset();
        assert_eq!(keys(&map), vec!["survives_reset_key"]);
        assert_eq!(
            map.get("survives_reset_key").map(|v| v.to_number()),
            Some(0.0)
        );
    }

    #[test]
    fn ic_slot_accessors_check_shape() {
        let mut map = build(&["x", "y"]);
        let (shape, slot) = map.shaped_slot("y").expect("shaped");
        assert_eq!(
            map.slot_if_shape(shape, slot).map(|v| v.to_number()),
            Some(1.0)
        );
        map.replace_slot_if_shape(shape, slot, Value::Number(5.0))
            .expect("hit");
        assert_eq!(map.get("y").map(|v| v.to_number()), Some(5.0));
        map.insert_str("z", Value::Null);
        assert!(
            map.slot_if_shape(shape, slot).is_none(),
            "shape changed -> miss"
        );
        map.remove("x");
        assert!(
            map.replace_slot_if_shape(shape, slot, Value::Number(9.0))
                .is_err(),
            "dictionary -> miss"
        );
    }

    #[test]
    fn marker_keys_are_tracked() {
        assert!(!build(&["a", "b"]).may_have_marker_key());
        assert!(build(&["a", "__w3cos_setter_b"]).may_have_marker_key());
    }

    #[test]
    fn from_hashmap_builds_sorted_shape_or_dictionary() {
        let small: HashMap<JsString, Value> = ["b", "a", "c"]
            .iter()
            .enumerate()
            .map(|(i, k)| (JsString::intern(k), Value::Number(i as f64)))
            .collect();
        let map = PropertyMap::from_interned_hashmap(small);
        assert!(map.is_compact());
        assert_eq!(keys(&map), vec!["a", "b", "c"]);
        assert_eq!(map.shape_id(), build(&["a", "b", "c"]).shape_id());
        assert_eq!(map.get("b").map(|v| v.to_number()), Some(0.0));
        let wide: HashMap<JsString, Value> = (0..MAX_SHAPE_KEYS + 3)
            .map(|i| {
                (
                    JsString::intern(&format!("w{i:03}")),
                    Value::Number(i as f64),
                )
            })
            .collect();
        let map = PropertyMap::from_interned_hashmap(wide);
        assert!(map.is_dictionary());
        assert_eq!(map.len(), MAX_SHAPE_KEYS + 3);
        for i in 0..MAX_SHAPE_KEYS + 3 {
            assert_eq!(
                map.get(&format!("w{i:03}")).map(|v| v.to_number()),
                Some(i as f64)
            );
        }
        assert_eq!(keys(&map).first().map(String::as_str), Some("w000"));
    }

    #[test]
    fn shape_ids_are_unique_across_threads() {
        let here = build(&["thread_unique_key"]).shape_id();
        let there = std::thread::spawn(|| build(&["thread_unique_key"]).shape_id())
            .join()
            .expect("thread");
        assert_ne!(here, there);
        assert_ne!(here, Some(ROOT_SHAPE_ID));
    }

    #[test]
    fn dictionary_index_tracks_inserts_and_removals_past_the_linear_limit() {
        let names: Vec<String> = (0..40).map(|i| format!("k{i}")).collect();
        let mut map = PropertyMap::new();
        for (i, name) in names.iter().enumerate() {
            map.insert_str(name, Value::Number(i as f64));
            if i == 3 {
                // A delete forces dictionary mode while the map is small.
                map.remove("k0");
                map.insert_str("k0", Value::Number(0.0));
            }
        }
        assert!(map.is_dictionary());
        assert_eq!(map.len(), 40);
        for (i, name) in names.iter().enumerate() {
            assert_eq!(
                map.get(name).map(|v| v.to_number()),
                Some(i as f64),
                "{name}"
            );
        }
        // Remove from the middle, the front and the back; positions shift.
        for gone in ["k20", "k1", "k39"] {
            assert!(map.remove(gone).is_some());
            assert!(map.get(gone).is_none());
        }
        assert_eq!(map.len(), 37);
        for (i, name) in names.iter().enumerate() {
            if ["k20", "k1", "k39"].contains(&name.as_str()) {
                continue;
            }
            assert_eq!(
                map.get(name).map(|v| v.to_number()),
                Some(i as f64),
                "{name}"
            );
        }
        let order = keys(&map);
        assert_eq!(order[0], "k2");
        assert_eq!(order.iter().position(|k| k == "k0"), Some(2));
        assert_eq!(order.last().map(String::as_str), Some("k38"));
        // Shrinking back under the limit drops the index; lookups still work.
        for name in &names[5..39] {
            map.remove(name);
        }
        assert!(map.get("k2").is_some() && map.get("k0").is_some() && map.get("k30").is_none());
        assert_eq!(keys(&map), vec!["k2", "k3", "k0", "k4"]);
    }

    #[test]
    fn wide_literal_dictionaries_keep_sorted_key_order() {
        let mut source = HashMap::new();
        for i in 0..(MAX_SHAPE_KEYS + 10) {
            source.insert(
                JsString::intern(&format!("p{i:03}")),
                Value::Number(i as f64),
            );
        }
        let map = PropertyMap::from_interned_hashmap(source);
        assert!(map.is_dictionary());
        let order = keys(&map);
        let mut sorted = order.clone();
        sorted.sort();
        assert_eq!(order, sorted);
        assert_eq!(order.len(), MAX_SHAPE_KEYS + 10);
        assert_eq!(map.get("p070").map(|v| v.to_number()), Some(70.0));
    }

    #[test]
    fn shaped_buffers_grow_clone_and_convert_without_losing_values() {
        let names: Vec<String> = (0..40).map(|i| format!("sb_key_{i}")).collect();
        let mut map = PropertyMap::new();
        let mut expected_cap = 0usize;
        for (i, name) in names.iter().enumerate() {
            map.insert_str(name, Value::string(&format!("v{i}")));
            assert_eq!(map.len(), i + 1);
            assert!(map.is_compact());
            if expected_cap < i + 1 {
                expected_cap = if expected_cap < 4 {
                    expected_cap + 1
                } else {
                    expected_cap
                        .saturating_add(expected_cap >> 1)
                        .min(MAX_SHAPE_KEYS)
                        .max(i + 1)
                };
            }
            assert_eq!(
                map.heap_bytes(),
                std::mem::size_of::<ShapedHeader>()
                    + expected_cap * std::mem::size_of::<Immediate>()
            );
        }
        assert_eq!(std::mem::size_of::<DictHeader>(), 8);
        let copy = map.clone();
        // Overwrite in place, then leave the shape tree.
        map.insert_str("sb_key_3", Value::Number(3.0));
        map.remove("sb_key_0");
        assert!(map.is_dictionary());
        assert_eq!(map.get("sb_key_3").map(|v| v.to_number()), Some(3.0));
        assert_eq!(
            map.get("sb_key_39").map(|v| v.to_js_string()),
            Some("v39".to_string())
        );
        assert!(map.get("sb_key_0").is_none());
        // The clone kept its own slots.
        assert!(copy.is_compact());
        assert_eq!(copy.len(), 40);
        assert_eq!(
            copy.get("sb_key_3").map(|v| v.to_js_string()),
            Some("v3".to_string())
        );
        assert_eq!(
            copy.get("sb_key_0").map(|v| v.to_js_string()),
            Some("v0".to_string())
        );
        // Removing the only key empties the map.
        let mut one = PropertyMap::new();
        one.insert_str("only", Value::Number(7.0));
        assert_eq!(one.remove("only").map(|v| v.to_number()), Some(7.0));
        assert!(one.is_empty());
        assert_eq!(one.heap_bytes(), 0);
    }

    #[test]
    fn dict_store_stays_compact_and_widens_lazily() {
        assert_eq!(std::mem::size_of::<DictHeader>(), 8);
        assert_eq!(ThinDictBuf::layout(1, false).size(), 24);
        assert_eq!(ThinDictBuf::layout(2, false).size(), 32);
        assert_eq!(ThinDictBuf::layout(3, false).size(), 48);
        assert_eq!(ThinDictBuf::layout(6, false).size(), 80);
        let mut map = PropertyMap::new();
        for i in 0..12 {
            map.insert_str(&format!("dk_{i}"), Value::Number(i as f64));
        }
        // Force dictionary mode via delete.
        assert_eq!(map.remove("dk_0").map(|v| v.to_number()), Some(0.0));
        assert!(map.is_dictionary());
        let Some(StoreRef::Dict(dict)) = map.inner.as_ref().map(PropertyStore::view) else {
            panic!("expected dictionary store");
        };
        assert!(
            !dict.is_wide(),
            "interned keys + immediate values stay compact"
        );
        let copy = map.clone();
        assert_eq!(copy.get("dk_11").map(|v| v.to_number()), Some(11.0));
        // Insert a non-immediate host string value -> lazily widens without losing entries.
        map.insert_str("host", Value::String(JsString::heap("outliving")));
        let Some(StoreRef::Dict(dict)) = map.inner.as_ref().map(PropertyStore::view) else {
            panic!("expected dictionary store");
        };
        assert!(dict.is_wide());
        assert_eq!(
            map.get("host").map(|v| v.to_js_string()),
            Some("outliving".to_string())
        );
        assert_eq!(map.get("dk_5").map(|v| v.to_number()), Some(5.0));
    }

    #[test]
    fn dynamic_dictionary_keys_bypass_shape_tree() {
        let before = shape_count();
        for dynamic_key in [
            "0",
            "42",
            "",
            "--vscode-editor-background",
            "workbench.action.files.save",
            "/var/tmp/m3-coss/vscode/extensions/git",
            "vscode-file://vscode-app/index.html",
            "__w3cos_symbol_288:process",
            "has space",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            let mut map = PropertyMap::new();
            map.insert_str(dynamic_key, Value::Number(1.0));
            assert!(
                map.is_dictionary(),
                "dynamic key {dynamic_key:?} should go directly to dictionary mode"
            );
            assert_eq!(map.get(dynamic_key).map(|v| v.to_number()), Some(1.0));
        }
        let mut hm = HashMap::new();
        hm.insert(JsString::intern("dyn_bulk_prefix_a"), Value::Number(1.0));
        hm.insert(
            JsString::intern("workbench.action.test"),
            Value::Number(2.0),
        );
        let bulk = PropertyMap::from_interned_hashmap(hm);
        assert!(bulk.is_dictionary());
        assert_eq!(
            bulk.get("dyn_bulk_prefix_a").map(|v| v.to_number()),
            Some(1.0)
        );
        assert_eq!(
            shape_count(),
            before,
            "dynamic dictionary keys must not allocate shapes"
        );
    }

    #[test]
    fn deep_shape_fanout_is_capped_and_falls_back_to_dict() {
        let mut maps = Vec::new();
        for i in 0..(MAX_CHILD_TRANSITIONS + 3) {
            let mut m = PropertyMap::new();
            m.insert_str("fanout_root_k1", Value::Number(1.0));
            m.insert_str("fanout_root_k2", Value::Number(2.0));
            m.insert_str(&format!("fanout_branch_{i}"), Value::Number(i as f64));
            if i < MAX_CHILD_TRANSITIONS {
                assert!(m.is_compact(), "branch {i} within cap should stay shaped");
            } else {
                assert!(
                    m.is_dictionary(),
                    "branch {i} past cap should fall back to dictionary mode"
                );
            }
            maps.push(m);
        }
        for (i, m) in maps.iter().enumerate() {
            assert_eq!(
                m.get(&format!("fanout_branch_{i}")).map(|v| v.to_number()),
                Some(i as f64)
            );
        }
    }

    #[test]
    fn thin_dict_buf_single_alloc_index_growth_and_remove() {
        let mut map = PropertyMap::new();
        // Dynamic keys go straight to ThinDictBuf::from_single (24B for 1 entry).
        map.insert_str("workbench.action.0", Value::Number(0.0));
        assert!(map.is_dictionary());
        assert_eq!(map.heap_bytes(), 24);
        // Grow past DICT_LINEAR (12) to exercise hash index creation & compact realloc.
        for i in 1..20 {
            map.insert_str(&format!("workbench.action.{i}"), Value::Number(i as f64));
        }
        assert_eq!(map.len(), 20);
        for i in 0..20 {
            assert_eq!(
                map.get(&format!("workbench.action.{i}"))
                    .map(|v| v.to_number()),
                Some(i as f64)
            );
        }
        // Clone preserves compact mode and hash index.
        let copy = map.clone();
        assert_eq!(
            copy.get("workbench.action.19").map(|v| v.to_number()),
            Some(19.0)
        );
        // Remove entries back down below DICT_LINEAR and to empty.
        for i in 0..20 {
            assert_eq!(
                map.remove(&format!("workbench.action.{i}"))
                    .map(|v| v.to_number()),
                Some(i as f64)
            );
        }
        assert!(map.is_empty());
        assert_eq!(map.heap_bytes(), 0);
    }
}
