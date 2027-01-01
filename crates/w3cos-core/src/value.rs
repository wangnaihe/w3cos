use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::rc::{Rc, Weak};
use std::slice::SliceIndex;
use std::sync::OnceLock;

use crate::heap::{HeapAllocation, HeapKind};
use crate::js_string::JsString;
use crate::property_map::PropertyMap;

const WTF16_SURROGATE_SENTINEL_START: u32 = 0xe000;

/// Convert the runtime's UTF-8-compatible JS string representation to UTF-16
/// code units while preserving isolated surrogates.
pub fn js_string_utf16_units(value: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(value.len());
    for character in value.chars() {
        let codepoint = character as u32;
        if (WTF16_SURROGATE_SENTINEL_START..WTF16_SURROGATE_SENTINEL_START + 0x800)
            .contains(&codepoint)
        {
            units.push((0xd800 + codepoint - WTF16_SURROGATE_SENTINEL_START) as u16);
        } else {
            units.extend(character.to_string().encode_utf16());
        }
    }
    units
}

/// Convert UTF-16 code units back to the runtime string representation.
pub fn js_string_from_utf16_units(units: &[u16]) -> String {
    let mut output = String::new();
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(character) => output.push(character),
            Err(error) => output.push(
                char::from_u32(
                    WTF16_SURROGATE_SENTINEL_START + u32::from(error.unpaired_surrogate()) - 0xd800,
                )
                .expect("surrogate sentinel must be a valid scalar value"),
            ),
        }
    }
    output
}

/// JavaScript-compatible dynamic value type.
///
/// Page-local ABI: Undefined / Null / Bool / Number, page-interned strings
/// (any length), and page-arena object / array / function handles are a
/// Copy tagged word ([`Immediate`], NaN-box). Clone of those immediates is
/// a register move of the 8-byte word and does not touch `Rc`.
///
/// Host/outliving strings ([`JsString::heap`], thin `Rc<String>`), host/DOM
/// objects, host arrays, and host/DOM callables stay as the remaining
/// enum of thin `Rc` arms. On 64-bit, [`Value`] is two words (16 bytes):
/// packing host `Rc` pointers into the NaN payload would need a non-`Copy`
/// single-word wrapper (Immediate stays `Copy` for page locals) and would
/// break the `String` / `Array` / `Object` / `Function` variant names used
/// across AOT asserts and jsdom — deferred. WeakRef identity for host/DOM
/// wrappers remains `Rc` (or Weak) on those arms.
///
/// Page-local objects created via [`Value::object`] / literals, constructor
/// / literal arrays created via [`Value::array`], and ordinary JS closures
/// created via [`Value::function`] / [`Value::aot_function`] (AOT
/// `CreateClosure`) are `u32` handles packed in [`Immediate`]. `array_hole`
/// stays a host `Rc` object. Host/DOM callables (`Value::callable`, jsdom
/// call slots) stay `Value::Object(Rc)` / `Value::Function(Rc)`. Symbols
/// remain interned strings (`__w3cos_symbol_…`).
///
/// Constructors `Value::Undefined`, `Value::Null`, `Value::Bool`, and
/// `Value::Number` are unchanged so AOT emission (`num_regs` / `bool_regs`
/// boxing) stays valid. `String` / `Array` / `Object` / `Function`
/// variant names are unchanged.
///
/// Core heap values are thread-confined (`Rc` + thread-local heap
/// counters), so string intern is thread-local as well.
///
/// Page-arena object / array / function immediates are strong references:
/// `Clone` takes a slot count and `Drop` releases it (see
/// [`crate::page_arena`]), exactly like the host `Rc` arms.
pub enum Value {
    /// NaN-boxed undefined / null / bool / number / page-interned string.
    /// Prefer `Value::Undefined` / `Value::Bool` / `Value::Number` /
    /// `Value::string` constructors over matching this arm.
    Imm(Immediate),
    String(JsString),
    Array(Rc<RefCell<ArrayStorage>>),
    Object(Rc<RefCell<crate::JsObject>>),
    Function(Rc<FunctionData>),
}

impl Default for Value {
    #[inline]
    fn default() -> Self {
        Value::Undefined
    }
}

impl Clone for Value {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            Value::Imm(imm) => {
                if let Some((kind, handle)) = imm.arena_slot() {
                    crate::page_arena::retain(kind, handle);
                }
                Value::Imm(*imm)
            }
            Value::String(s) => Value::String(s.clone()),
            Value::Array(a) => Value::Array(Rc::clone(a)),
            Value::Object(o) => Value::Object(Rc::clone(o)),
            Value::Function(f) => Value::Function(Rc::clone(f)),
        }
    }
}

impl Drop for Value {
    #[inline]
    fn drop(&mut self) {
        if let Value::Imm(imm) = self
            && let Some((kind, handle)) = imm.arena_slot()
        {
            crate::page_arena::release(kind, handle);
        }
    }
}

/// Copy tagged word for JS immediates (NaN-box).
///
/// Encoding (`u64` bits, `#[repr(transparent)]` so `transmute` to/from
/// `u64` is the identity):
///
/// - **Number:** IEEE-754 bits. Every NaN is canonicalized to
///   `0x7FF8_0000_0000_0000` so payloads never collide with tags.
/// - **Tagged** quiet-NaN with low-4-bit tag `QNAN | tag | (payload << 4)`:
///   - `1` undefined
///   - `2` null
///   - `3` false
///   - `4` true
///   - `5` page-arena string handle (`u32` payload; any interned length)
///   - `6` page-arena object (`u32` handle payload)
///   - `7` page-arena array (`u32` handle payload)
///   - `8` page-arena function (`u32` handle payload)
///
/// Host `Rc` strings / objects / arrays / functions are **not** in this
/// word (remaining `Value` enum arms). Tagged payloads use a 4-bit tag
/// (`HANDLE_SHIFT = 4`).
#[derive(Copy, Clone)]
#[repr(transparent)]
pub struct Immediate(u64);

impl Immediate {
    const QNAN: u64 = 0x7FF8_0000_0000_0000;
    const TAG_NAN: u64 = 0;
    const TAG_UNDEF: u64 = 1;
    const TAG_NULL: u64 = 2;
    const TAG_FALSE: u64 = 3;
    const TAG_TRUE: u64 = 4;
    const TAG_STR: u64 = 5;
    const TAG_OBJ: u64 = 6;
    const TAG_ARR: u64 = 7;
    const TAG_FN: u64 = 8;
    /// DOM node id. Not a page-arena handle: the epoch slot stores the
    /// realm generation so a reset cannot alias a recycled `NodeId`.
    const TAG_DOM: u64 = 9;
    /// Internal tombstone sentinel for compact Map/Set storage (never exposed as a JS Value).
    const TAG_TOMBSTONE: u64 = 10;
    const TAG_MASK: u64 = 0xF;
    const HANDLE_SHIFT: u64 = 4;
    /// Bits 36..50 of a tagged handle word: page-arena epoch (15 bits).
    /// Leftover Immediates after `reset_bridge` fail the epoch check so a
    /// reused slot index cannot alias a new page object/array/function.
    const EPOCH_SHIFT: u64 = 36;
    const EPOCH_MASK: u64 = 0x7FFF;

    pub const UNDEFINED: Self = Self(Self::QNAN | Self::TAG_UNDEF);
    pub const NULL: Self = Self(Self::QNAN | Self::TAG_NULL);
    pub(crate) const TOMBSTONE: Self = Self(Self::QNAN | Self::TAG_TOMBSTONE);

    #[inline]
    pub const fn from_bool(b: bool) -> Self {
        if b {
            Self(Self::QNAN | Self::TAG_TRUE)
        } else {
            Self(Self::QNAN | Self::TAG_FALSE)
        }
    }

    #[inline]
    pub fn from_number(n: f64) -> Self {
        if n.is_nan() {
            Self(Self::QNAN | Self::TAG_NAN)
        } else {
            Self(n.to_bits())
        }
    }

    /// Pack a page-arena intern handle into the tagged word.
    #[inline]
    pub fn from_interned_string(handle: u32) -> Self {
        Self(Self::pack_handle(Self::TAG_STR, handle))
    }

    fn pack_handle(tag: u64, handle: u32) -> u64 {
        let epoch = (crate::page_arena::current_epoch() as u64) & Self::EPOCH_MASK;
        Self::QNAN | tag | ((handle as u64) << Self::HANDLE_SHIFT) | (epoch << Self::EPOCH_SHIFT)
    }

    fn live_slot(self) -> Option<u32> {
        let packed = (self.0 >> Self::EPOCH_SHIFT) & Self::EPOCH_MASK;
        let live = (crate::page_arena::current_epoch() as u64) & Self::EPOCH_MASK;
        if packed != live {
            return None;
        }
        Some((self.0 >> Self::HANDLE_SHIFT) as u32)
    }

    /// Pack a page-arena object handle into the tagged word.
    #[inline]
    pub(crate) fn from_object_handle(handle: u32) -> Self {
        Self(Self::pack_handle(Self::TAG_OBJ, handle))
    }

    /// Pack a page-arena array handle into the tagged word.
    #[inline]
    pub(crate) fn from_array_handle(handle: u32) -> Self {
        Self(Self::pack_handle(Self::TAG_ARR, handle))
    }

    /// Pack a page-arena function handle into the tagged word.
    #[inline]
    pub(crate) fn from_function_handle(handle: u32) -> Self {
        Self(Self::pack_handle(Self::TAG_FN, handle))
    }

    /// Raw tagged bits. Documented transmute target.
    #[inline]
    pub const fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    #[inline]
    const fn is_tagged(self) -> bool {
        (self.0 & Self::QNAN) == Self::QNAN
    }

    #[inline]
    const fn tag(self) -> u64 {
        self.0 & Self::TAG_MASK
    }

    #[inline]
    pub const fn is_undefined(self) -> bool {
        self.0 == Self::UNDEFINED.0
    }

    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == Self::NULL.0
    }

    #[inline]
    pub(crate) const fn is_tombstone(self) -> bool {
        self.0 == Self::TOMBSTONE.0
    }

    #[inline]
    pub const fn is_bool(self) -> bool {
        self.is_tagged() && (self.tag() == Self::TAG_FALSE || self.tag() == Self::TAG_TRUE)
    }

    #[inline]
    pub const fn is_number(self) -> bool {
        !self.is_tagged() || self.tag() == Self::TAG_NAN
    }

    /// Clone this immediate into an owned `Value`, retaining any page-arena
    /// handle reference.
    #[inline]
    pub(crate) fn clone_value(self) -> Value {
        if let Some((kind, handle)) = self.arena_slot() {
            crate::page_arena::retain(kind, handle);
        }
        Value::Imm(self)
    }

    #[inline]
    pub const fn as_bool(self) -> Option<bool> {
        if !self.is_tagged() {
            return None;
        }
        match self.tag() {
            Self::TAG_FALSE => Some(false),
            Self::TAG_TRUE => Some(true),
            _ => None,
        }
    }

    #[inline]
    pub fn as_number(self) -> Option<f64> {
        if self.is_number() {
            Some(f64::from_bits(self.0))
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_interned_string(self) -> bool {
        self.is_tagged() && self.tag() == Self::TAG_STR
    }

    #[inline]
    pub fn interned_handle(self) -> Option<u32> {
        if self.is_interned_string() {
            self.live_slot()
        } else {
            None
        }
    }

    #[inline]
    pub fn as_js_string(self) -> Option<JsString> {
        self.interned_handle().and_then(JsString::from_page_handle)
    }

    /// Slab and handle of a current-page object / array / function word.
    /// Stale (previous-epoch) handles and non-heap immediates are `None`.
    #[inline]
    pub(crate) fn arena_slot(self) -> Option<(crate::page_arena::SlotKind, u32)> {
        if !self.is_tagged() {
            return None;
        }
        let kind = match self.tag() {
            Self::TAG_OBJ => crate::page_arena::SlotKind::Object,
            Self::TAG_ARR => crate::page_arena::SlotKind::Array,
            Self::TAG_FN => crate::page_arena::SlotKind::Function,
            _ => return None,
        };
        self.live_slot().map(|handle| (kind, handle))
    }

    #[inline]
    pub const fn is_object_handle(self) -> bool {
        self.is_tagged() && self.tag() == Self::TAG_OBJ
    }

    #[inline]
    pub fn object_handle(self) -> Option<u32> {
        if self.is_object_handle() {
            self.live_slot()
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_array_handle(self) -> bool {
        self.is_tagged() && self.tag() == Self::TAG_ARR
    }

    #[inline]
    pub fn array_handle(self) -> Option<u32> {
        if self.is_array_handle() {
            self.live_slot()
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_function_handle(self) -> bool {
        self.is_tagged() && self.tag() == Self::TAG_FN
    }

    #[inline]
    pub fn function_handle(self) -> Option<u32> {
        if self.is_function_handle() {
            self.live_slot()
        } else {
            None
        }
    }

    /// Pack a DOM node id. `generation` is masked to 15 bits, matching the
    /// epoch field. Callers pass the bridge realm generation.
    #[inline]
    pub fn from_dom_node(node: u32, generation: u32) -> Self {
        let epoch = (generation as u64) & Self::EPOCH_MASK;
        Self(
            Self::QNAN
                | Self::TAG_DOM
                | ((node as u64) << Self::HANDLE_SHIFT)
                | (epoch << Self::EPOCH_SHIFT),
        )
    }

    #[inline]
    pub const fn is_dom_node(self) -> bool {
        self.is_tagged() && self.tag() == Self::TAG_DOM
    }

    /// `(node id, masked generation)`.
    #[inline]
    pub fn dom_node_parts(self) -> Option<(u32, u32)> {
        if self.is_dom_node() {
            let node = (self.0 >> Self::HANDLE_SHIFT) as u32;
            let epoch = ((self.0 >> Self::EPOCH_SHIFT) & Self::EPOCH_MASK) as u32;
            Some((node, epoch))
        } else {
            None
        }
    }
}

impl PartialEq for Immediate {
    fn eq(&self, other: &Self) -> bool {
        match (self.as_number(), other.as_number()) {
            (Some(a), Some(b)) => a == b,
            (None, None) if self.is_interned_string() && other.is_interned_string() => {
                match (self.as_js_string(), other.as_js_string()) {
                    (Some(left), Some(right)) => left == right,
                    _ => false,
                }
            }
            (None, None) => self.0 == other.0,
            _ => false,
        }
    }
}

pub(crate) fn accessor_key<'a>(
    buf: &'a mut [u8; 96],
    prefix: &str,
    key: &str,
) -> std::borrow::Cow<'a, str> {
    let total = prefix.len() + key.len();
    if total > buf.len() {
        return std::borrow::Cow::Owned(format!("{prefix}{key}"));
    }
    buf[..prefix.len()].copy_from_slice(prefix.as_bytes());
    buf[prefix.len()..total].copy_from_slice(key.as_bytes());
    std::borrow::Cow::Borrowed(unsafe { std::str::from_utf8_unchecked(&buf[..total]) })
}

impl Value {
    /// Unit-like constructor kept so AOT / host code can write `Value::Undefined`.
    #[allow(non_upper_case_globals)]
    pub const Undefined: Value = Value::Imm(Immediate::UNDEFINED);
    /// Unit-like constructor kept so AOT / host code can write `Value::Null`.
    #[allow(non_upper_case_globals)]
    pub const Null: Value = Value::Imm(Immediate::NULL);

    /// Tuple-like constructor kept so AOT can write `Value::Bool(self.bool_regs[i])`.
    #[allow(non_snake_case)]
    #[inline]
    pub const fn Bool(b: bool) -> Self {
        Value::Imm(Immediate::from_bool(b))
    }

    /// Tuple-like constructor kept so AOT can write `Value::Number(self.num_regs[i])`.
    #[allow(non_snake_case)]
    #[inline]
    pub fn Number(n: f64) -> Self {
        Value::Imm(Immediate::from_number(n))
    }

    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Imm(imm) => imm.as_bool(),
            _ => None,
        }
    }

    #[inline]
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Imm(imm) => imm.as_number(),
            _ => None,
        }
    }

    /// Extract the `Immediate` transferring ownership of any page-arena handle
    /// reference without refcount churn. Returns `Err(self)` for non-immediate
    /// variants.
    #[inline]
    pub(crate) fn try_into_immediate(self) -> Result<Immediate, Self> {
        let this = std::mem::ManuallyDrop::new(self);
        match &*this {
            Value::Imm(imm) => Ok(*imm),
            _ => Err(std::mem::ManuallyDrop::into_inner(this)),
        }
    }

    #[inline]
    pub fn as_immediate(&self) -> Option<Immediate> {
        match self {
            Value::Imm(imm) => Some(*imm),
            _ => None,
        }
    }

    /// Page-arena handle or host heap `JsString`.
    #[inline]
    pub fn as_js_string(&self) -> Option<JsString> {
        match self {
            Value::Imm(imm) => imm.as_js_string(),
            Value::String(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// UTF-16 length of a primitive string, otherwise `ToNumber(Get(length))`.
    #[inline]
    pub fn aot_length_number(&self) -> f64 {
        if let Some(string) = self.as_js_string() {
            utf16_len(&string) as f64
        } else {
            self.get_property("length").to_number()
        }
    }

    /// `charCodeAt` with an unboxed index. Non-strings keep the generic method.
    #[inline]
    pub fn aot_char_code_at(&self, index: f64) -> f64 {
        if let Some(string) = self.as_js_string() {
            string_char_code_at_f64(&string, index)
        } else {
            self.call_method_slice("charCodeAt", &[Value::Number(index)])
                .to_number()
        }
    }

    /// `charAt` with an unboxed index. Non-strings keep the generic method.
    #[inline]
    pub fn aot_char_at(&self, index: f64) -> Value {
        if let Some(string) = self.as_js_string() {
            string_char_at(&string, Some(&Value::Number(index)))
        } else {
            self.call_method_slice("charAt", &[Value::Number(index)])
        }
    }

    /// `indexOf` with an unboxed start index. Non-strings keep the generic method.
    #[inline]
    pub fn aot_index_of(&self, needle: &Value, start: f64) -> f64 {
        if let Some(string) = self.as_js_string() {
            string_index_of_from(&string, needle, start).to_number()
        } else {
            self.call_method_slice("indexOf", &[needle.clone(), Value::Number(start)])
                .to_number()
        }
    }

    /// Same as [`Self::aot_index_of`], preserving a missing start argument.
    #[inline]
    pub fn aot_index_of_from(&self, needle: &Value, start: Option<f64>) -> f64 {
        match start {
            Some(start) => self.aot_index_of(needle, start),
            None if self.as_js_string().is_some() => self.aot_index_of(needle, 0.0),
            None => self
                .call_method_slice("indexOf", std::slice::from_ref(needle))
                .to_number(),
        }
    }

    /// `slice` with unboxed indices. Non-strings keep the generic method.
    #[inline]
    pub fn aot_slice(&self, start: f64, end: Option<f64>) -> Value {
        if let Some(string) = self.as_js_string() {
            let mut args = vec![Value::Number(start)];
            if let Some(end) = end {
                args.push(Value::Number(end));
            }
            string_slice(&string, &args)
        } else if let Some(end) = end {
            self.call_method_slice("slice", &[Value::Number(start), Value::Number(end)])
        } else {
            self.call_method_slice("slice", &[Value::Number(start)])
        }
    }

    /// `substring` with unboxed indices. Non-strings keep the generic method.
    #[inline]
    pub fn aot_substring(&self, start: f64, end: Option<f64>) -> Value {
        if let Some(string) = self.as_js_string() {
            let mut args = vec![Value::Number(start)];
            if let Some(end) = end {
                args.push(Value::Number(end));
            }
            string_substring(&string, &args)
        } else if let Some(end) = end {
            self.call_method_slice("substring", &[Value::Number(start), Value::Number(end)])
        } else {
            self.call_method_slice("substring", &[Value::Number(start)])
        }
    }

    /// Pack page-interned strings into [`Immediate`]; [`JsString::heap`]
    /// thin `Rc<String>` stay on the `String` arm.
    #[inline]
    pub fn from_js_string(s: JsString) -> Self {
        if let Some(handle) = s.page_handle() {
            Value::Imm(Immediate::from_interned_string(handle))
        } else {
            Value::String(s)
        }
    }

    /// Page-arena object handle or host `Rc` object.
    ///
    /// A DOM node immediate materializes its host wrapper here. Hot paths
    /// that only need the node id use [`Self::live_dom_node`] instead.
    #[inline]
    pub fn as_object(&self) -> Option<JsObjectRef> {
        if let Some(node) = self.live_dom_node() {
            return crate::intrinsics::materialize_dom(node)
                .and_then(|value| value.object_ref_raw());
        }
        self.object_ref_raw()
    }

    /// Host-object address or interned handle, without cloning an `Rc`.
    #[inline]
    pub fn object_identity_bits(&self) -> Option<u64> {
        match self {
            Value::Object(object) => Some(Rc::as_ptr(object) as u64),
            Value::Imm(imm) => imm
                .object_handle()
                .and_then(|handle| {
                    crate::page_arena::identity_bits(crate::page_arena::SlotKind::Object, handle)
                })
                .map(|bits| bits | (1 << 63)),
            _ => None,
        }
    }

    /// Object storage that does not materialize a DOM immediate.
    #[inline]
    pub fn object_ref_raw(&self) -> Option<JsObjectRef> {
        match self {
            Value::Imm(imm) => imm.object_handle().and_then(crate::page_arena::get_object),
            Value::Object(object) => Some(JsObjectRef::from_host(Rc::clone(object))),
            _ => None,
        }
    }

    /// Live DOM node id packed in this immediate, when the realm generation matches.
    #[inline]
    pub fn live_dom_node(&self) -> Option<u32> {
        let (node, generation) = self.as_immediate()?.dom_node_parts()?;
        let current = crate::intrinsics::dom_generation()? & 0x7FFF;
        (generation == current).then_some(node)
    }

    /// DOM node that has not yet been given a host wrapper.
    #[inline]
    pub fn dom_node(node: u32, generation: u32) -> Self {
        Value::Imm(Immediate::from_dom_node(node, generation))
    }

    /// Packed page-arena object handle, when this value is not a host `Rc`.
    #[inline]
    pub fn object_handle(&self) -> Option<u32> {
        match self {
            Value::Imm(imm) => imm.object_handle(),
            _ => None,
        }
    }

    fn object_identity_eq(left: &Value, right: &Value) -> bool {
        match (left.object_handle(), right.object_handle()) {
            (Some(a), Some(b)) => a == b,
            _ => match (left.as_object(), right.as_object()) {
                (Some(a), Some(b)) => a.ptr_eq(&b),
                _ => false,
            },
        }
    }

    /// Page-arena array handle or host `Rc` array.
    #[inline]
    pub fn as_array(&self) -> Option<JsArrayRef> {
        match self {
            Value::Imm(imm) => imm.array_handle().and_then(crate::page_arena::get_array),
            Value::Array(array) => Some(JsArrayRef::from_host(Rc::clone(array))),
            _ => None,
        }
    }

    /// Packed page-arena array handle, when this value is not a host `Rc`.
    #[inline]
    pub fn array_handle(&self) -> Option<u32> {
        match self {
            Value::Imm(imm) => imm.array_handle(),
            _ => None,
        }
    }

    fn array_identity_eq(left: &Value, right: &Value) -> bool {
        match (left.array_handle(), right.array_handle()) {
            (Some(a), Some(b)) => a == b,
            _ => match (left.as_array(), right.as_array()) {
                (Some(a), Some(b)) => a.ptr_eq(&b),
                _ => false,
            },
        }
    }

    /// Page-arena function handle or host `Rc` function.
    #[inline]
    pub fn as_function(&self) -> Option<JsFunction> {
        match self {
            Value::Imm(imm) => imm
                .function_handle()
                .and_then(crate::page_arena::get_function),
            Value::Function(function) => Some(JsFunction::from_host(Rc::clone(function))),
            _ => None,
        }
    }

    /// Packed page-arena function handle, when this value is not a host `Rc`.
    #[inline]
    pub fn function_handle(&self) -> Option<u32> {
        match self {
            Value::Imm(imm) => imm.function_handle(),
            _ => None,
        }
    }

    fn function_identity_eq(left: &Value, right: &Value) -> bool {
        match (left.function_handle(), right.function_handle()) {
            (Some(a), Some(b)) => a == b,
            _ => match (left.as_function(), right.as_function()) {
                (Some(a), Some(b)) => a.ptr_eq(&b),
                _ => false,
            },
        }
    }
}

/// Elements decoded on first generic access (typed-array views, whose bytes
/// are the source of truth): 1 byte of Uint8Array otherwise cost a 16-byte
/// Value slot as well.
struct LazyElements {
    len: usize,
    decode: Box<dyn FnOnce() -> Vec<Value>>,
}

const ARRAY_BUF_WIDE_BIT: u32 = 1 << 31;
const ARRAY_BUF_CAP_MASK: u32 = !ARRAY_BUF_WIDE_BIT;
const ARRAY_PTR_LAZY_BIT: usize = 1;

/// 8-byte header prepended to an array's element slab.
///
/// When bit 31 of cap is clear (the default), the cap slots that follow hold
/// 8-byte NaN-boxed Immediate values (8 + 8*cap B total), cutting element
/// storage in half. Writing any non-immediate Value widens the slab on demand
/// to 16-byte Value slots (bit 31 set, 8 + 16*cap B total).
#[repr(C, align(8))]
struct ArrayBufHeader {
    len: u32,
    cap: u32,
}

const _: () = assert!(std::mem::size_of::<ArrayBufHeader>() == 8);
const _: () = assert!(std::mem::align_of::<ArrayBufHeader>() == 8);
const _: () = assert!(std::mem::align_of::<LazyElements>() >= 8);

#[inline]
unsafe fn array_buf_layout(cap: u32, wide: bool) -> std::alloc::Layout {
    let slot_size = if wide {
        std::mem::size_of::<Value>()
    } else {
        std::mem::size_of::<Immediate>()
    };
    let bytes = std::mem::size_of::<ArrayBufHeader>()
        .checked_add(
            (cap as usize)
                .checked_mul(slot_size)
                .expect("array cap overflow"),
        )
        .expect("array layout overflow");
    std::alloc::Layout::from_size_align(bytes, 8).expect("array layout")
}

#[inline]
unsafe fn alloc_array_buf(cap: u32, wide: bool) -> *mut ArrayBufHeader {
    debug_assert!(cap > 0 && cap <= ARRAY_BUF_CAP_MASK);
    let layout = unsafe { array_buf_layout(cap, wide) };
    let ptr = unsafe { std::alloc::alloc(layout) } as *mut ArrayBufHeader;
    if ptr.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    unsafe {
        std::ptr::write(
            ptr,
            ArrayBufHeader {
                len: 0,
                cap: cap | if wide { ARRAY_BUF_WIDE_BIT } else { 0 },
            },
        );
    }
    ptr
}

#[inline]
unsafe fn dealloc_array_buf(hdr: *mut ArrayBufHeader) {
    let cap_raw = unsafe { (*hdr).cap };
    let wide = (cap_raw & ARRAY_BUF_WIDE_BIT) != 0;
    let cap = cap_raw & ARRAY_BUF_CAP_MASK;
    let layout = unsafe { array_buf_layout(cap, wide) };
    unsafe { std::alloc::dealloc(hdr as *mut u8, layout) };
}

#[inline]
unsafe fn buf_imm_ptr(hdr: *mut ArrayBufHeader) -> *mut Immediate {
    unsafe { (hdr as *mut u8).add(std::mem::size_of::<ArrayBufHeader>()) as *mut Immediate }
}

#[inline]
unsafe fn buf_val_ptr(hdr: *mut ArrayBufHeader) -> *mut Value {
    unsafe { (hdr as *mut u8).add(std::mem::size_of::<ArrayBufHeader>()) as *mut Value }
}

#[inline]
fn release_immediate(imm: Immediate) {
    if let Some((kind, handle)) = imm.arena_slot() {
        crate::page_arena::release(kind, handle);
    }
}

#[inline]
fn clone_immediate(imm: Immediate) -> Value {
    if let Some((kind, handle)) = imm.arena_slot() {
        crate::page_arena::retain(kind, handle);
    }
    Value::Imm(imm)
}

#[inline]
fn value_into_immediate(value: Value) -> Result<Immediate, Value> {
    let value = std::mem::ManuallyDrop::new(value);
    match &*value {
        Value::Imm(imm) => Ok(*imm),
        _ => Err(std::mem::ManuallyDrop::into_inner(value)),
    }
}

unsafe fn drop_array_buf(hdr: *mut ArrayBufHeader) {
    let len = unsafe { (*hdr).len as usize };
    let wide = unsafe { ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 };
    if wide {
        let base = unsafe { buf_val_ptr(hdr) };
        for i in 0..len {
            unsafe { std::ptr::drop_in_place(base.add(i)) };
        }
    } else {
        let base = unsafe { buf_imm_ptr(hdr) };
        for i in 0..len {
            release_immediate(unsafe { *base.add(i) });
        }
    }
    unsafe { dealloc_array_buf(hdr) };
}

unsafe fn widen_array_buf(hdr: *mut ArrayBufHeader, new_cap: u32) -> *mut ArrayBufHeader {
    let len = unsafe { (*hdr).len as usize };
    debug_assert!(unsafe { ((*hdr).cap & ARRAY_BUF_WIDE_BIT) == 0 });
    debug_assert!((new_cap as usize) >= len);
    let new_hdr = unsafe { alloc_array_buf(new_cap, true) };
    let src = unsafe { buf_imm_ptr(hdr) };
    let dst = unsafe { buf_val_ptr(new_hdr) };
    for i in 0..len {
        let imm = unsafe { *src.add(i) };
        // Ownership of the slot refcount transfers directly into Value::Imm.
        unsafe { std::ptr::write(dst.add(i), Value::Imm(imm)) };
    }
    unsafe {
        (*new_hdr).len = len as u32;
        dealloc_array_buf(hdr);
    }
    new_hdr
}

fn build_array_buf(values: Vec<Value>) -> *mut u8 {
    let len = values.len();
    if len == 0 {
        return std::ptr::null_mut();
    }
    let cap = u32::try_from(len).expect("array length exceeds u32::MAX");
    let all_imm = values.iter().all(|v| matches!(v, Value::Imm(_)));
    if all_imm {
        let hdr = unsafe { alloc_array_buf(cap, false) };
        let dst = unsafe { buf_imm_ptr(hdr) };
        for (i, v) in values.into_iter().enumerate() {
            let imm = match value_into_immediate(v) {
                Ok(imm) => imm,
                Err(_) => unreachable!(),
            };
            unsafe { std::ptr::write(dst.add(i), imm) };
        }
        unsafe { (*hdr).len = cap };
        hdr as *mut u8
    } else {
        let hdr = unsafe { alloc_array_buf(cap, true) };
        let dst = unsafe { buf_val_ptr(hdr) };
        for (i, v) in values.into_iter().enumerate() {
            unsafe { std::ptr::write(dst.add(i), v) };
        }
        unsafe { (*hdr).len = cap };
        hdr as *mut u8
    }
}

/// Shared backing storage for Value::Array and page-arena arrays.
///
/// Packs the element slab (or tagged Box<LazyElements>) into one pointer word
/// alongside the 8-byte HeapAllocation ticket (16B total, down from 40B).
pub struct ArrayStorage {
    /// Null when empty (0 heap bytes); bit 0 == 1 holds a tagged
    /// Box<LazyElements>; bit 0 == 0 holds a ThinArrayBuf (*mut ArrayBufHeader).
    buf: UnsafeCell<*mut u8>,
    allocation: HeapAllocation,
}

const _: () = assert!(std::mem::size_of::<ArrayStorage>() == 16);

impl Drop for ArrayStorage {
    fn drop(&mut self) {
        let raw = *self.buf.get_mut();
        if raw.is_null() {
            return;
        }
        if (raw as usize) & ARRAY_PTR_LAZY_BIT != 0 {
            let lazy_ptr = ((raw as usize) & !ARRAY_PTR_LAZY_BIT) as *mut LazyElements;
            drop(unsafe { Box::from_raw(lazy_ptr) });
        } else {
            unsafe { drop_array_buf(raw as *mut ArrayBufHeader) };
        }
    }
}

impl ArrayStorage {
    pub fn new(values: Vec<Value>) -> Self {
        let raw = build_array_buf(values);
        let bytes = Self::buf_bytes(raw);
        let allocation = HeapAllocation::new(
            HeapKind::Array,
            std::mem::size_of::<Self>().saturating_add(bytes),
        );
        Self {
            buf: UnsafeCell::new(raw),
            allocation,
        }
    }

    /// A storage of len elements produced by decode on first generic
    /// access. len()/is_empty() do not trigger it.
    pub fn new_lazy(len: usize, decode: impl FnOnce() -> Vec<Value> + 'static) -> Self {
        let allocation = HeapAllocation::new(HeapKind::Array, std::mem::size_of::<Self>());
        let boxed = Box::into_raw(Box::new(LazyElements {
            len,
            decode: Box::new(decode),
        }));
        let tagged = ((boxed as usize) | ARRAY_PTR_LAZY_BIT) as *mut u8;
        Self {
            buf: UnsafeCell::new(tagged),
            allocation,
        }
    }

    #[inline]
    fn buf_bytes(raw: *mut u8) -> usize {
        if raw.is_null() || ((raw as usize) & ARRAY_PTR_LAZY_BIT) != 0 {
            return 0;
        }
        let cap_raw = unsafe { (*(raw as *const ArrayBufHeader)).cap };
        let wide = (cap_raw & ARRAY_BUF_WIDE_BIT) != 0;
        let cap = (cap_raw & ARRAY_BUF_CAP_MASK) as usize;
        let slot_size = if wide {
            std::mem::size_of::<Value>()
        } else {
            std::mem::size_of::<Immediate>()
        };
        std::mem::size_of::<ArrayBufHeader>().saturating_add(cap.saturating_mul(slot_size))
    }

    /// True while the elements have not been decoded yet.
    #[inline]
    pub fn is_lazy(&self) -> bool {
        let raw = unsafe { *self.buf.get() };
        ((raw as usize) & ARRAY_PTR_LAZY_BIT) != 0
    }

    #[inline]
    fn materialize(&self) -> *mut ArrayBufHeader {
        let raw = unsafe { *self.buf.get() };
        if ((raw as usize) & ARRAY_PTR_LAZY_BIT) != 0 {
            self.materialize_slow()
        } else {
            raw as *mut ArrayBufHeader
        }
    }

    #[cold]
    #[inline(never)]
    fn materialize_slow(&self) -> *mut ArrayBufHeader {
        unsafe {
            let raw = *self.buf.get();
            debug_assert!(((raw as usize) & ARRAY_PTR_LAZY_BIT) != 0);
            *self.buf.get() = std::ptr::null_mut();
            let lazy_ptr = ((raw as usize) & !ARRAY_PTR_LAZY_BIT) as *mut LazyElements;
            let lazy = Box::from_raw(lazy_ptr);
            let decoded = (lazy.decode)();
            let new_raw = build_array_buf(decoded);
            *self.buf.get() = new_raw;
            self.refresh_heap_accounting();
            new_raw as *mut ArrayBufHeader
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        let raw = unsafe { *self.buf.get() };
        if raw.is_null() {
            0
        } else if ((raw as usize) & ARRAY_PTR_LAZY_BIT) != 0 {
            let lazy_ptr = ((raw as usize) & !ARRAY_PTR_LAZY_BIT) as *const LazyElements;
            unsafe { (*lazy_ptr).len }
        } else {
            unsafe { (*(raw as *const ArrayBufHeader)).len as usize }
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub(crate) fn heap_allocation(&self) -> &HeapAllocation {
        &self.allocation
    }

    pub(crate) fn binary_cache_dirty(&self) -> bool {
        self.allocation.cache_dirty()
    }

    pub(crate) fn mark_binary_cache_synced(&self) {
        self.allocation.set_cache_dirty(false);
    }

    pub(crate) fn refresh_heap_accounting(&self) {
        let raw = unsafe { *self.buf.get() };
        self.allocation
            .set_bytes(std::mem::size_of::<Self>().saturating_add(Self::buf_bytes(raw)));
    }

    #[inline]
    pub fn get(&self, index: usize) -> Option<Value> {
        let hdr = self.materialize();
        if hdr.is_null() {
            return None;
        }
        unsafe {
            if index >= (*hdr).len as usize {
                return None;
            }
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                Some((*buf_val_ptr(hdr).add(index)).clone())
            } else {
                Some(clone_immediate(*buf_imm_ptr(hdr).add(index)))
            }
        }
    }

    #[inline]
    pub fn first(&self) -> Option<Value> {
        self.get(0)
    }

    #[inline]
    pub fn last(&self) -> Option<Value> {
        let len = self.len();
        if len == 0 { None } else { self.get(len - 1) }
    }

    #[inline]
    pub fn iter(&self) -> ArrayStorageIter<'_> {
        let hdr = self.materialize();
        let len = if hdr.is_null() {
            0
        } else {
            unsafe { (*hdr).len as usize }
        };
        ArrayStorageIter {
            storage: self,
            front: 0,
            back: len,
        }
    }

    pub fn to_vec(&self) -> Vec<Value> {
        let hdr = self.materialize();
        if hdr.is_null() {
            return Vec::new();
        }
        unsafe {
            let len = (*hdr).len as usize;
            let mut out = Vec::with_capacity(len);
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                let base = buf_val_ptr(hdr);
                for i in 0..len {
                    out.push((*base.add(i)).clone());
                }
            } else {
                let base = buf_imm_ptr(hdr);
                for i in 0..len {
                    out.push(clone_immediate(*base.add(i)));
                }
            }
            out
        }
    }

    fn ensure_cap(&mut self, min_cap: usize, force_wide: bool) -> *mut ArrayBufHeader {
        let hdr = self.materialize();
        if hdr.is_null() {
            let cap = u32::try_from(min_cap.max(1)).expect("array cap overflow");
            let new_hdr = unsafe { alloc_array_buf(cap, force_wide) };
            *self.buf.get_mut() = new_hdr as *mut u8;
            self.refresh_heap_accounting();
            return new_hdr;
        }
        unsafe {
            let cap_raw = (*hdr).cap;
            let wide = (cap_raw & ARRAY_BUF_WIDE_BIT) != 0;
            let cap = (cap_raw & ARRAY_BUF_CAP_MASK) as usize;
            let len = (*hdr).len as usize;
            if cap >= min_cap && (wide || !force_wide) {
                return hdr;
            }
            let next_cap = if cap < min_cap {
                let grown = if cap < 4 {
                    cap + 1
                } else {
                    cap.saturating_add((cap >> 1).max(1))
                };
                grown.max(min_cap)
            } else {
                cap
            };
            let next_cap_u32 = u32::try_from(next_cap).expect("array cap overflow");
            let new_hdr = if !wide && force_wide {
                widen_array_buf(hdr, next_cap_u32)
            } else if wide {
                let nh = alloc_array_buf(next_cap_u32, true);
                std::ptr::copy_nonoverlapping(buf_val_ptr(hdr), buf_val_ptr(nh), len);
                (*nh).len = len as u32;
                dealloc_array_buf(hdr);
                nh
            } else {
                let nh = alloc_array_buf(next_cap_u32, false);
                std::ptr::copy_nonoverlapping(buf_imm_ptr(hdr), buf_imm_ptr(nh), len);
                (*nh).len = len as u32;
                dealloc_array_buf(hdr);
                nh
            };
            *self.buf.get_mut() = new_hdr as *mut u8;
            self.refresh_heap_accounting();
            new_hdr
        }
    }

    pub fn replace_values(&mut self, values: Vec<Value>) {
        let old = std::mem::replace(self.buf.get_mut(), std::ptr::null_mut());
        if !old.is_null() {
            if (old as usize) & ARRAY_PTR_LAZY_BIT != 0 {
                let lazy_ptr = ((old as usize) & !ARRAY_PTR_LAZY_BIT) as *mut LazyElements;
                drop(unsafe { Box::from_raw(lazy_ptr) });
            } else {
                unsafe { drop_array_buf(old as *mut ArrayBufHeader) };
            }
        }
        *self.buf.get_mut() = build_array_buf(values);
        self.refresh_heap_accounting();
    }

    /// Overwrite one existing slot; out-of-range indexes are ignored. A lazy
    /// storage ignores it: its bytes are authoritative and decode later.
    pub(crate) fn set_value(&mut self, index: usize, value: Value) {
        if self.is_lazy() {
            return;
        }
        let raw = *self.buf.get_mut();
        if raw.is_null() {
            return;
        }
        let hdr = raw as *mut ArrayBufHeader;
        unsafe {
            if index >= (*hdr).len as usize {
                return;
            }
            self.allocation.set_cache_dirty(true);
            let wide = ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0;
            if wide {
                *buf_val_ptr(hdr).add(index) = value;
            } else {
                match value_into_immediate(value) {
                    Ok(imm) => {
                        let slot = buf_imm_ptr(hdr).add(index);
                        let old = *slot;
                        *slot = imm;
                        release_immediate(old);
                    }
                    Err(wide_val) => {
                        let cap = (*hdr).cap & ARRAY_BUF_CAP_MASK;
                        let new_hdr = widen_array_buf(hdr, cap);
                        *self.buf.get_mut() = new_hdr as *mut u8;
                        self.refresh_heap_accounting();
                        *buf_val_ptr(new_hdr).add(index) = wide_val;
                    }
                }
            }
        }
    }

    pub(crate) fn push(&mut self, value: Value) {
        let len = self.len();
        let is_wide_val = !matches!(value, Value::Imm(_));
        let hdr = self.ensure_cap(len + 1, is_wide_val);
        self.allocation.set_cache_dirty(true);
        unsafe {
            let wide = ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0;
            if wide {
                std::ptr::write(buf_val_ptr(hdr).add(len), value);
            } else {
                let imm = match value_into_immediate(value) {
                    Ok(imm) => imm,
                    Err(_) => unreachable!(),
                };
                std::ptr::write(buf_imm_ptr(hdr).add(len), imm);
            }
            (*hdr).len = (len + 1) as u32;
        }
    }

    /// Grow once toward min_capacity instead of doubling through every
    /// power of two. Create loops push thousands of handles.
    pub(crate) fn push_reserved(&mut self, value: Value, min_capacity: usize) {
        let len = self.len();
        let is_wide_val = !matches!(value, Value::Imm(_));
        let target = if len >= 16 {
            min_capacity.max(len + 1)
        } else {
            len + 1
        };
        let hdr = self.ensure_cap(target, is_wide_val);
        self.allocation.set_cache_dirty(true);
        unsafe {
            let wide = ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0;
            if wide {
                std::ptr::write(buf_val_ptr(hdr).add(len), value);
            } else {
                let imm = match value_into_immediate(value) {
                    Ok(imm) => imm,
                    Err(_) => unreachable!(),
                };
                std::ptr::write(buf_imm_ptr(hdr).add(len), imm);
            }
            (*hdr).len = (len + 1) as u32;
        }
    }

    pub(crate) fn pop(&mut self) -> Option<Value> {
        let hdr = self.materialize();
        if hdr.is_null() {
            return None;
        }
        self.allocation.set_cache_dirty(true);
        unsafe {
            let len = (*hdr).len as usize;
            if len == 0 {
                return None;
            }
            let new_len = len - 1;
            (*hdr).len = new_len as u32;
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                Some(std::ptr::read(buf_val_ptr(hdr).add(new_len)))
            } else {
                Some(Value::Imm(*buf_imm_ptr(hdr).add(new_len)))
            }
        }
    }

    pub(crate) fn truncate(&mut self, new_len: usize) {
        let hdr = self.materialize();
        if hdr.is_null() {
            return;
        }
        unsafe {
            let len = (*hdr).len as usize;
            if new_len >= len {
                return;
            }
            (*hdr).len = new_len as u32;
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                let base = buf_val_ptr(hdr);
                for i in new_len..len {
                    std::ptr::drop_in_place(base.add(i));
                }
            } else {
                let base = buf_imm_ptr(hdr);
                for i in new_len..len {
                    release_immediate(*base.add(i));
                }
            }
        }
        self.refresh_heap_accounting();
    }

    pub(crate) fn remove(&mut self, index: usize) -> Value {
        let hdr = self.materialize();
        self.allocation.set_cache_dirty(true);
        assert!(!hdr.is_null(), "remove index out of bounds");
        unsafe {
            let len = (*hdr).len as usize;
            assert!(index < len, "remove index out of bounds");
            let tail = len - index - 1;
            (*hdr).len = (len - 1) as u32;
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                let ptr = buf_val_ptr(hdr).add(index);
                let out = std::ptr::read(ptr);
                if tail > 0 {
                    std::ptr::copy(ptr.add(1), ptr, tail);
                }
                out
            } else {
                let ptr = buf_imm_ptr(hdr).add(index);
                let out = Value::Imm(*ptr);
                if tail > 0 {
                    std::ptr::copy(ptr.add(1), ptr, tail);
                }
                out
            }
        }
    }

    pub(crate) fn split_off(&mut self, at: usize) -> Vec<Value> {
        let hdr = self.materialize();
        self.allocation.set_cache_dirty(true);
        if hdr.is_null() {
            assert_eq!(at, 0, "split_off index out of bounds");
            return Vec::new();
        }
        unsafe {
            let len = (*hdr).len as usize;
            assert!(at <= len, "split_off index out of bounds");
            let count = len - at;
            let mut out = Vec::with_capacity(count);
            (*hdr).len = at as u32;
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                let base = buf_val_ptr(hdr);
                for i in at..len {
                    out.push(std::ptr::read(base.add(i)));
                }
            } else {
                let base = buf_imm_ptr(hdr);
                for i in at..len {
                    out.push(Value::Imm(*base.add(i)));
                }
            }
            out
        }
    }

    pub(crate) fn resize_with(&mut self, new_len: usize, mut f: impl FnMut() -> Value) {
        self.allocation.set_cache_dirty(true);
        let len = self.len();
        if new_len <= len {
            self.truncate(new_len);
            return;
        }
        let extra = new_len - len;
        let _ = self.ensure_cap(new_len, false);
        for _ in 0..extra {
            self.push(f());
        }
    }

    pub(crate) fn clear(&mut self) {
        let raw = *self.buf.get_mut();
        if raw.is_null() {
            return;
        }
        self.allocation.set_cache_dirty(true);
        if (raw as usize) & ARRAY_PTR_LAZY_BIT != 0 {
            *self.buf.get_mut() = std::ptr::null_mut();
            let lazy_ptr = ((raw as usize) & !ARRAY_PTR_LAZY_BIT) as *mut LazyElements;
            drop(unsafe { Box::from_raw(lazy_ptr) });
            self.refresh_heap_accounting();
            return;
        }
        self.truncate(0);
    }

    pub(crate) fn reverse(&mut self) {
        let hdr = self.materialize();
        self.allocation.set_cache_dirty(true);
        if hdr.is_null() {
            return;
        }
        unsafe {
            let len = (*hdr).len as usize;
            if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                std::slice::from_raw_parts_mut(buf_val_ptr(hdr), len).reverse();
            } else {
                std::slice::from_raw_parts_mut(buf_imm_ptr(hdr), len).reverse();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn is_narrow(&self) -> bool {
        let raw = unsafe { *self.buf.get() };
        if raw.is_null() || ((raw as usize) & ARRAY_PTR_LAZY_BIT) != 0 {
            return true;
        }
        unsafe { ((*(raw as *const ArrayBufHeader)).cap & ARRAY_BUF_WIDE_BIT) == 0 }
    }
}

pub struct ArrayStorageIter<'a> {
    storage: &'a ArrayStorage,
    front: usize,
    back: usize,
}

impl Iterator for ArrayStorageIter<'_> {
    type Item = Value;

    #[inline]
    fn next(&mut self) -> Option<Value> {
        if self.front >= self.back {
            return None;
        }
        let idx = self.front;
        self.front += 1;
        self.storage.get(idx)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.back.saturating_sub(self.front);
        (rem, Some(rem))
    }
}

impl ExactSizeIterator for ArrayStorageIter<'_> {}

impl DoubleEndedIterator for ArrayStorageIter<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Value> {
        if self.front >= self.back {
            return None;
        }
        self.back -= 1;
        self.storage.get(self.back)
    }
}

impl Extend<Value> for ArrayStorage {
    fn extend<T: IntoIterator<Item = Value>>(&mut self, iter: T) {
        self.allocation.set_cache_dirty(true);
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        if lower > 0 {
            let target = self.len().saturating_add(lower);
            let _ = self.ensure_cap(target, false);
        }
        for v in iter {
            self.push(v);
        }
    }
}

impl fmt::Debug for ArrayStorage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_list().entries(self.iter()).finish()
    }
}

/// A JS object: interned page-local handle, or host `Rc`.
///
/// Interned `Clone` copies a `u32` handle (plus a cached payload pointer)
/// and takes one page-arena slot count; `Drop` releases it.
/// It does not `Rc::clone` the object. Host clones clone one
/// `Rc<RefCell<JsObject>>`. Lookups use the cached slot pointer so they
/// do not hold the page-arena `RefCell` (nested `Value::object` would
/// otherwise `BorrowMutError`).
pub struct JsObjectRef {
    repr: JsObjectRepr,
}

enum JsObjectRepr {
    Interned {
        handle: u32,
        epoch: u32,
        ptr: *const UnsafeCell<crate::JsObject>,
        _thread: PhantomData<Rc<()>>,
    },
    Host(Rc<RefCell<crate::JsObject>>),
}

/// Shared borrow guard for a JsObjectRef.
pub enum JsObjectGuard<'a> {
    Interned {
        handle: u32,
        object: &'a crate::JsObject,
    },
    Host(std::cell::Ref<'a, crate::JsObject>),
}

impl std::ops::Deref for JsObjectGuard<'_> {
    type Target = crate::JsObject;
    #[inline]
    fn deref(&self) -> &crate::JsObject {
        match self {
            JsObjectGuard::Interned { object, .. } => object,
            JsObjectGuard::Host(r) => r,
        }
    }
}

impl Drop for JsObjectGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        if let JsObjectGuard::Interned { handle, .. } = self {
            crate::page_arena::release_borrow_slot(crate::page_arena::SlotKind::Object, *handle);
        }
    }
}

/// Mutable borrow guard for a JsObjectRef.
pub enum JsObjectGuardMut<'a> {
    Interned {
        handle: u32,
        object: &'a mut crate::JsObject,
    },
    Host(std::cell::RefMut<'a, crate::JsObject>),
}

impl std::ops::Deref for JsObjectGuardMut<'_> {
    type Target = crate::JsObject;
    #[inline]
    fn deref(&self) -> &crate::JsObject {
        match self {
            JsObjectGuardMut::Interned { object, .. } => object,
            JsObjectGuardMut::Host(r) => r,
        }
    }
}

impl std::ops::DerefMut for JsObjectGuardMut<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut crate::JsObject {
        match self {
            JsObjectGuardMut::Interned { object, .. } => object,
            JsObjectGuardMut::Host(r) => r,
        }
    }
}

impl Drop for JsObjectGuardMut<'_> {
    #[inline]
    fn drop(&mut self) {
        if let JsObjectGuardMut::Interned { handle, .. } = self {
            crate::page_arena::release_borrow_mut_slot(
                crate::page_arena::SlotKind::Object,
                *handle,
            );
        }
    }
}

#[derive(Clone)]
pub enum WeakJsObject {
    /// Does not hold a slot count. `generation` is the slot's full
    /// generation, so a freed-and-reused slot never upgrades.
    Interned {
        handle: u32,
        epoch: u32,
        generation: u32,
    },
    Host(Weak<RefCell<crate::JsObject>>),
}

/// A JS array: interned page-local handle, or host `Rc`.
///
/// Interned `Clone` copies a `u32` handle (plus a cached payload pointer)
/// and takes one page-arena slot count; `Drop` releases it.
/// It does not `Rc::clone` the storage. Host clones clone one
/// `Rc<RefCell<ArrayStorage>>`. `array_hole` stays a host object.
pub struct JsArrayRef {
    repr: JsArrayRepr,
}

enum JsArrayRepr {
    Interned {
        handle: u32,
        epoch: u32,
        ptr: *const UnsafeCell<ArrayStorage>,
        _thread: PhantomData<Rc<()>>,
    },
    Host(Rc<RefCell<ArrayStorage>>),
}

/// Shared borrow guard for a JsArrayRef.
pub enum JsArrayGuard<'a> {
    Interned {
        handle: u32,
        array: &'a ArrayStorage,
    },
    Host(std::cell::Ref<'a, ArrayStorage>),
}

impl std::ops::Deref for JsArrayGuard<'_> {
    type Target = ArrayStorage;
    #[inline]
    fn deref(&self) -> &ArrayStorage {
        match self {
            JsArrayGuard::Interned { array, .. } => array,
            JsArrayGuard::Host(r) => r,
        }
    }
}

impl Drop for JsArrayGuard<'_> {
    #[inline]
    fn drop(&mut self) {
        if let JsArrayGuard::Interned { handle, .. } = self {
            crate::page_arena::release_borrow_slot(crate::page_arena::SlotKind::Array, *handle);
        }
    }
}

/// Mutable borrow guard for a JsArrayRef.
pub enum JsArrayGuardMut<'a> {
    Interned {
        handle: u32,
        array: &'a mut ArrayStorage,
    },
    Host(std::cell::RefMut<'a, ArrayStorage>),
}

impl std::ops::Deref for JsArrayGuardMut<'_> {
    type Target = ArrayStorage;
    #[inline]
    fn deref(&self) -> &ArrayStorage {
        match self {
            JsArrayGuardMut::Interned { array, .. } => array,
            JsArrayGuardMut::Host(r) => r,
        }
    }
}

impl std::ops::DerefMut for JsArrayGuardMut<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut ArrayStorage {
        match self {
            JsArrayGuardMut::Interned { array, .. } => array,
            JsArrayGuardMut::Host(r) => r,
        }
    }
}

impl Drop for JsArrayGuardMut<'_> {
    #[inline]
    fn drop(&mut self) {
        if let JsArrayGuardMut::Interned { handle, .. } = self {
            crate::page_arena::release_borrow_mut_slot(crate::page_arena::SlotKind::Array, *handle);
        }
    }
}

pub(crate) enum WeakJsArray {
    Interned {
        handle: u32,
        epoch: u32,
        generation: u32,
    },
    Host(Weak<RefCell<ArrayStorage>>),
}

/// 8-byte compact reference to a JS object for `JsObject::prototype`.
///
/// Packs either a host `Rc<RefCell<JsObject>>` (aligned heap pointer, bit 0 == 0)
/// or an interned page-arena `(handle, epoch)` (bit 0 == 1) into one `NonZeroU64`,
/// so `Option<CompactObjectRef>` is 8 bytes instead of 24-byte `Option<JsObjectRef>`.
#[repr(transparent)]
pub(crate) struct CompactObjectRef(std::num::NonZeroU64);

const _: () = assert!(std::mem::size_of::<Option<CompactObjectRef>>() == 8);

impl CompactObjectRef {
    #[inline]
    pub(crate) fn from_ref(object: JsObjectRef) -> Self {
        let object = std::mem::ManuallyDrop::new(object);
        match object.repr {
            JsObjectRepr::Interned { handle, epoch, .. } => {
                debug_assert!(epoch < (1u32 << 31), "page epoch overflow");
                let bits = ((handle as u64) << 32) | (((epoch as u64) << 1) | 1);
                // Safety: bit 0 is set, so `bits` is non-zero.
                Self(unsafe { std::num::NonZeroU64::new_unchecked(bits) })
            }
            JsObjectRepr::Host(ref rc) => {
                // Move ownership of the `Rc` out of the `ManuallyDrop` wrapper.
                let rc = unsafe { std::ptr::read(rc) };
                let ptr = Rc::into_raw(rc) as usize as u64;
                debug_assert!(ptr != 0 && (ptr & 1) == 0);
                // Safety: `Rc::into_raw` is non-null.
                Self(unsafe { std::num::NonZeroU64::new_unchecked(ptr) })
            }
        }
    }

    #[inline]
    pub(crate) fn with_borrowed<R>(&self, f: impl FnOnce(&crate::JsObject) -> R) -> Option<R> {
        let bits = self.0.get();
        if bits & 1 == 0 {
            let cell = unsafe { &*(bits as usize as *const RefCell<crate::JsObject>) };
            Some(f(&cell.borrow()))
        } else {
            let epoch = ((bits >> 1) & 0x7FFF_FFFF) as u32;
            if epoch != crate::page_arena::current_epoch() {
                return None;
            }
            let handle = (bits >> 32) as u32;
            let ptr = crate::page_arena::object_ptr(handle)?;
            assert!(
                crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Object, handle),
                "JsObject already mutably borrowed"
            );
            let guard = JsObjectGuard::Interned {
                handle,
                object: unsafe { &*(*ptr).get() },
            };
            Some(f(&guard))
        }
    }

    #[inline]
    pub(crate) fn with_try_borrowed<R>(
        &self,
        f: impl FnOnce(&crate::JsObject) -> Option<R>,
    ) -> Option<R> {
        let bits = self.0.get();
        if bits & 1 == 0 {
            let cell = unsafe { &*(bits as usize as *const RefCell<crate::JsObject>) };
            let guard = cell.try_borrow().ok()?;
            f(&guard)
        } else {
            let epoch = ((bits >> 1) & 0x7FFF_FFFF) as u32;
            if epoch != crate::page_arena::current_epoch() {
                return None;
            }
            let handle = (bits >> 32) as u32;
            let ptr = crate::page_arena::object_ptr(handle)?;
            if !crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Object, handle) {
                return None;
            }
            let guard = JsObjectGuard::Interned {
                handle,
                object: unsafe { &*(*ptr).get() },
            };
            f(&guard)
        }
    }

    #[inline]
    pub(crate) fn as_value(&self) -> Option<Value> {
        let bits = self.0.get();
        if bits & 1 == 0 {
            let ptr = bits as usize as *const RefCell<crate::JsObject>;
            // Safety: `self` holds one strong `Rc` count.
            unsafe {
                Rc::increment_strong_count(ptr);
                Some(Value::Object(Rc::from_raw(ptr)))
            }
        } else {
            let epoch = ((bits >> 1) & 0x7FFF_FFFF) as u32;
            if epoch != crate::page_arena::current_epoch() {
                return None;
            }
            let handle = (bits >> 32) as u32;
            crate::page_arena::object_ptr(handle)?;
            crate::page_arena::retain(crate::page_arena::SlotKind::Object, handle);
            Some(Value::Imm(Immediate::from_object_handle(handle)))
        }
    }

    #[cfg(feature = "leak-detector")]
    pub(crate) fn to_ref(&self) -> Option<JsObjectRef> {
        let bits = self.0.get();
        if bits & 1 == 0 {
            let ptr = bits as usize as *const RefCell<crate::JsObject>;
            unsafe {
                Rc::increment_strong_count(ptr);
                Some(JsObjectRef::from_host(Rc::from_raw(ptr)))
            }
        } else {
            let epoch = ((bits >> 1) & 0x7FFF_FFFF) as u32;
            if epoch != crate::page_arena::current_epoch() {
                return None;
            }
            let handle = (bits >> 32) as u32;
            crate::page_arena::get_object(handle)
        }
    }
}

impl Clone for CompactObjectRef {
    #[inline]
    fn clone(&self) -> Self {
        let bits = self.0.get();
        if bits & 1 == 0 {
            let ptr = bits as usize as *const RefCell<crate::JsObject>;
            unsafe { Rc::increment_strong_count(ptr) };
        } else {
            let epoch = ((bits >> 1) & 0x7FFF_FFFF) as u32;
            if epoch == crate::page_arena::current_epoch() {
                let handle = (bits >> 32) as u32;
                crate::page_arena::retain(crate::page_arena::SlotKind::Object, handle);
            }
        }
        Self(self.0)
    }
}

impl Drop for CompactObjectRef {
    #[inline]
    fn drop(&mut self) {
        let bits = self.0.get();
        if bits & 1 == 0 {
            let ptr = bits as usize as *const RefCell<crate::JsObject>;
            drop(unsafe { Rc::from_raw(ptr) });
        } else {
            let epoch = ((bits >> 1) & 0x7FFF_FFFF) as u32;
            if epoch == crate::page_arena::current_epoch() {
                let handle = (bits >> 32) as u32;
                crate::page_arena::release(crate::page_arena::SlotKind::Object, handle);
            }
        }
    }
}

impl Drop for JsObjectRef {
    #[inline]
    fn drop(&mut self) {
        if let JsObjectRepr::Interned { handle, epoch, .. } = self.repr
            && epoch == crate::page_arena::current_epoch()
        {
            crate::page_arena::release(crate::page_arena::SlotKind::Object, handle);
        }
    }
}

impl Clone for JsObjectRef {
    fn clone(&self) -> Self {
        match self.repr {
            JsObjectRepr::Interned {
                handle,
                epoch,
                ptr,
                _thread,
            } => {
                if epoch == crate::page_arena::current_epoch() {
                    crate::page_arena::retain(crate::page_arena::SlotKind::Object, handle);
                }
                Self {
                    repr: JsObjectRepr::Interned {
                        handle,
                        epoch,
                        ptr,
                        _thread,
                    },
                }
            }
            JsObjectRepr::Host(ref rc) => Self {
                repr: JsObjectRepr::Host(Rc::clone(rc)),
            },
        }
    }
}

impl JsObjectRef {
    pub(crate) fn from_interned(
        handle: u32,
        epoch: u32,
        ptr: *const UnsafeCell<crate::JsObject>,
    ) -> Self {
        Self {
            repr: JsObjectRepr::Interned {
                handle,
                epoch,
                ptr,
                _thread: PhantomData,
            },
        }
    }

    pub(crate) fn from_host(object: Rc<RefCell<crate::JsObject>>) -> Self {
        Self {
            repr: JsObjectRepr::Host(object),
        }
    }

    pub(crate) fn is_live(&self) -> bool {
        match self.repr {
            JsObjectRepr::Interned { epoch, ptr, .. } => {
                epoch == crate::page_arena::current_epoch() && !ptr.is_null()
            }
            JsObjectRepr::Host(_) => true,
        }
    }

    #[inline]
    pub fn borrow(&self) -> JsObjectGuard<'_> {
        match self.repr {
            JsObjectRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    panic!("page object handle used after reset_bridge");
                }
                assert!(
                    crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Object, handle),
                    "JsObject already mutably borrowed"
                );
                JsObjectGuard::Interned {
                    handle,
                    object: unsafe { &*(*ptr).get() },
                }
            }
            JsObjectRepr::Host(ref rc) => JsObjectGuard::Host(rc.borrow()),
        }
    }

    #[inline]
    pub fn borrow_mut(&self) -> JsObjectGuardMut<'_> {
        match self.repr {
            JsObjectRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    panic!("page object handle used after reset_bridge");
                }
                assert!(
                    crate::page_arena::try_borrow_mut_slot(
                        crate::page_arena::SlotKind::Object,
                        handle
                    ),
                    "JsObject already borrowed"
                );
                JsObjectGuardMut::Interned {
                    handle,
                    object: unsafe { &mut *(*ptr).get() },
                }
            }
            JsObjectRepr::Host(ref rc) => JsObjectGuardMut::Host(rc.borrow_mut()),
        }
    }

    #[inline]
    pub fn try_borrow(&self) -> Result<JsObjectGuard<'_>, ()> {
        match self.repr {
            JsObjectRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    return Err(());
                }
                if !crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Object, handle)
                {
                    return Err(());
                }
                Ok(JsObjectGuard::Interned {
                    handle,
                    object: unsafe { &*(*ptr).get() },
                })
            }
            JsObjectRepr::Host(ref rc) => rc.try_borrow().map(JsObjectGuard::Host).map_err(|_| ()),
        }
    }

    #[inline]
    pub fn try_borrow_mut(&self) -> Result<JsObjectGuardMut<'_>, ()> {
        match self.repr {
            JsObjectRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    return Err(());
                }
                if !crate::page_arena::try_borrow_mut_slot(
                    crate::page_arena::SlotKind::Object,
                    handle,
                ) {
                    return Err(());
                }
                Ok(JsObjectGuardMut::Interned {
                    handle,
                    object: unsafe { &mut *(*ptr).get() },
                })
            }
            JsObjectRepr::Host(ref rc) => rc
                .try_borrow_mut()
                .map(JsObjectGuardMut::Host)
                .map_err(|_| ()),
        }
    }

    /// Restore an interned `Imm` handle or a host `Value::Object`.
    pub(crate) fn as_value(&self) -> Value {
        match self.repr {
            JsObjectRepr::Interned { handle, epoch, .. } => {
                if epoch != crate::page_arena::current_epoch() {
                    return Value::Undefined;
                }
                // The new `Value` owns its own count; `self` keeps its own.
                crate::page_arena::retain(crate::page_arena::SlotKind::Object, handle);
                Value::Imm(Immediate::from_object_handle(handle))
            }
            JsObjectRepr::Host(ref rc) => Value::Object(Rc::clone(rc)),
        }
    }

    /// Object identity: two interned handles name the same slot, or two
    /// host objects share the same `JsObject` allocation.
    pub fn ptr_eq(&self, other: &JsObjectRef) -> bool {
        match (&self.repr, &other.repr) {
            (
                JsObjectRepr::Interned {
                    handle: a,
                    epoch: ea,
                    ..
                },
                JsObjectRepr::Interned {
                    handle: b,
                    epoch: eb,
                    ..
                },
            ) => a == b && ea == eb,
            (JsObjectRepr::Host(a), JsObjectRepr::Host(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Stable identity address for this object value.
    ///
    /// Interned objects use the slot's index + generation (not its address),
    /// so a freed-and-reused slot never repeats an identity seen earlier.
    pub fn identity(&self) -> usize {
        match &self.repr {
            JsObjectRepr::Interned { handle, ptr, .. } => {
                crate::page_arena::identity_word(crate::page_arena::SlotKind::Object, *handle)
                    .unwrap_or(*ptr as usize)
            }
            JsObjectRepr::Host(rc) => Rc::as_ptr(rc) as usize,
        }
    }

    #[cfg(test)]
    pub(crate) fn interned_handle(&self) -> Option<u32> {
        match self.repr {
            JsObjectRepr::Interned { handle, .. } => Some(handle),
            JsObjectRepr::Host(_) => None,
        }
    }

    /// Strong count of the host `Rc`, when this is not interned.
    #[cfg(test)]
    pub(crate) fn host_strong_count(&self) -> Option<usize> {
        self.host_rc_counts().map(|(strong, _)| strong)
    }

    /// `(strong, weak)` counts for a host `Rc` object. Interned handles keep
    /// their count in the page-arena slot instead. `weak` does not include a temporary `Weak`.
    pub fn host_rc_counts(&self) -> Option<(usize, usize)> {
        match &self.repr {
            JsObjectRepr::Host(rc) => Some((Rc::strong_count(rc), Rc::weak_count(rc))),
            JsObjectRepr::Interned { .. } => None,
        }
    }

    pub fn downgrade(&self) -> WeakJsObject {
        match self.repr {
            JsObjectRepr::Interned { handle, epoch, .. } => WeakJsObject::Interned {
                handle,
                epoch,
                generation: crate::page_arena::generation(
                    crate::page_arena::SlotKind::Object,
                    handle,
                )
                .unwrap_or(u32::MAX),
            },
            JsObjectRepr::Host(ref rc) => WeakJsObject::Host(Rc::downgrade(rc)),
        }
    }
}

impl WeakJsObject {
    pub fn upgrade(&self) -> Option<JsObjectRef> {
        match self {
            WeakJsObject::Interned {
                handle,
                epoch,
                generation,
            } => crate::page_arena::upgrade_object(*handle, *epoch, *generation),
            WeakJsObject::Host(weak) => weak.upgrade().map(JsObjectRef::from_host),
        }
    }

    pub fn upgrade_value(&self) -> Option<Value> {
        self.upgrade().map(|object| object.as_value())
    }

    /// Host `Weak::strong_count`, or `1`/`0` for a live/dead interned slot.
    pub fn strong_count(&self) -> usize {
        match self {
            WeakJsObject::Interned { .. } => usize::from(self.upgrade().is_some()),
            WeakJsObject::Host(weak) => weak.strong_count(),
        }
    }
}

impl Drop for JsArrayRef {
    #[inline]
    fn drop(&mut self) {
        if let JsArrayRepr::Interned { handle, epoch, .. } = self.repr
            && epoch == crate::page_arena::current_epoch()
        {
            crate::page_arena::release(crate::page_arena::SlotKind::Array, handle);
        }
    }
}

impl Clone for JsArrayRef {
    fn clone(&self) -> Self {
        match self.repr {
            JsArrayRepr::Interned {
                handle,
                epoch,
                ptr,
                _thread,
            } => {
                if epoch == crate::page_arena::current_epoch() {
                    crate::page_arena::retain(crate::page_arena::SlotKind::Array, handle);
                }
                Self {
                    repr: JsArrayRepr::Interned {
                        handle,
                        epoch,
                        ptr,
                        _thread,
                    },
                }
            }
            JsArrayRepr::Host(ref rc) => Self {
                repr: JsArrayRepr::Host(Rc::clone(rc)),
            },
        }
    }
}

impl JsArrayRef {
    pub(crate) fn from_interned(
        handle: u32,
        epoch: u32,
        ptr: *const UnsafeCell<ArrayStorage>,
    ) -> Self {
        Self {
            repr: JsArrayRepr::Interned {
                handle,
                epoch,
                ptr,
                _thread: PhantomData,
            },
        }
    }

    pub(crate) fn from_host(array: Rc<RefCell<ArrayStorage>>) -> Self {
        Self {
            repr: JsArrayRepr::Host(array),
        }
    }

    #[inline]
    pub fn borrow(&self) -> JsArrayGuard<'_> {
        match self.repr {
            JsArrayRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    panic!("page array handle used after reset_bridge");
                }
                assert!(
                    crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Array, handle),
                    "ArrayStorage already mutably borrowed"
                );
                JsArrayGuard::Interned {
                    handle,
                    array: unsafe { &*(*ptr).get() },
                }
            }
            JsArrayRepr::Host(ref rc) => JsArrayGuard::Host(rc.borrow()),
        }
    }

    #[inline]
    pub fn borrow_mut(&self) -> JsArrayGuardMut<'_> {
        match self.repr {
            JsArrayRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    panic!("page array handle used after reset_bridge");
                }
                assert!(
                    crate::page_arena::try_borrow_mut_slot(
                        crate::page_arena::SlotKind::Array,
                        handle
                    ),
                    "ArrayStorage already borrowed"
                );
                JsArrayGuardMut::Interned {
                    handle,
                    array: unsafe { &mut *(*ptr).get() },
                }
            }
            JsArrayRepr::Host(ref rc) => JsArrayGuardMut::Host(rc.borrow_mut()),
        }
    }

    #[inline]
    pub fn try_borrow(&self) -> Result<JsArrayGuard<'_>, ()> {
        match self.repr {
            JsArrayRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    return Err(());
                }
                if !crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Array, handle) {
                    return Err(());
                }
                Ok(JsArrayGuard::Interned {
                    handle,
                    array: unsafe { &*(*ptr).get() },
                })
            }
            JsArrayRepr::Host(ref rc) => rc.try_borrow().map(JsArrayGuard::Host).map_err(|_| ()),
        }
    }

    #[inline]
    pub fn try_borrow_mut(&self) -> Result<JsArrayGuardMut<'_>, ()> {
        match self.repr {
            JsArrayRepr::Interned {
                handle, epoch, ptr, ..
            } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    return Err(());
                }
                if !crate::page_arena::try_borrow_mut_slot(
                    crate::page_arena::SlotKind::Array,
                    handle,
                ) {
                    return Err(());
                }
                Ok(JsArrayGuardMut::Interned {
                    handle,
                    array: unsafe { &mut *(*ptr).get() },
                })
            }
            JsArrayRepr::Host(ref rc) => rc
                .try_borrow_mut()
                .map(JsArrayGuardMut::Host)
                .map_err(|_| ()),
        }
    }

    /// Restore an interned `Imm` handle or a host `Value::Array`.
    pub(crate) fn as_value(&self) -> Value {
        match self.repr {
            JsArrayRepr::Interned { handle, epoch, .. } => {
                if epoch != crate::page_arena::current_epoch() {
                    return Value::Undefined;
                }
                // The new `Value` owns its own count; `self` keeps its own.
                crate::page_arena::retain(crate::page_arena::SlotKind::Array, handle);
                Value::Imm(Immediate::from_array_handle(handle))
            }
            JsArrayRepr::Host(ref rc) => Value::Array(Rc::clone(rc)),
        }
    }

    /// Array identity: two interned handles name the same slot, or two
    /// host arrays share the same `ArrayStorage` allocation.
    pub fn ptr_eq(&self, other: &JsArrayRef) -> bool {
        match (&self.repr, &other.repr) {
            (
                JsArrayRepr::Interned {
                    handle: a,
                    epoch: ea,
                    ..
                },
                JsArrayRepr::Interned {
                    handle: b,
                    epoch: eb,
                    ..
                },
            ) => a == b && ea == eb,
            (JsArrayRepr::Host(a), JsArrayRepr::Host(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Stable identity address for this array value.
    /// Interned arrays use index + generation; see [`JsObjectRef::identity`].
    pub fn identity(&self) -> usize {
        match &self.repr {
            JsArrayRepr::Interned { handle, ptr, .. } => {
                crate::page_arena::identity_word(crate::page_arena::SlotKind::Array, *handle)
                    .unwrap_or(*ptr as usize)
            }
            JsArrayRepr::Host(rc) => Rc::as_ptr(rc) as usize,
        }
    }

    #[cfg(test)]
    pub(crate) fn interned_handle(&self) -> Option<u32> {
        match self.repr {
            JsArrayRepr::Interned { handle, .. } => Some(handle),
            JsArrayRepr::Host(_) => None,
        }
    }

    /// Strong count of the host `Rc`, when this is not interned.
    #[cfg(test)]
    pub(crate) fn host_strong_count(&self) -> Option<usize> {
        match &self.repr {
            JsArrayRepr::Host(rc) => Some(Rc::strong_count(rc)),
            JsArrayRepr::Interned { .. } => None,
        }
    }

    pub(crate) fn downgrade(&self) -> WeakJsArray {
        match self.repr {
            JsArrayRepr::Interned { handle, epoch, .. } => WeakJsArray::Interned {
                handle,
                epoch,
                generation: crate::page_arena::generation(
                    crate::page_arena::SlotKind::Array,
                    handle,
                )
                .unwrap_or(u32::MAX),
            },
            JsArrayRepr::Host(ref rc) => WeakJsArray::Host(Rc::downgrade(rc)),
        }
    }
}

impl WeakJsArray {
    pub(crate) fn upgrade(&self) -> Option<JsArrayRef> {
        match self {
            WeakJsArray::Interned {
                handle,
                epoch,
                generation,
            } => crate::page_arena::upgrade_array(*handle, *epoch, *generation),
            WeakJsArray::Host(weak) => weak.upgrade().map(JsArrayRef::from_host),
        }
    }

    pub(crate) fn upgrade_value(&self) -> Option<Value> {
        self.upgrade().map(|array| array.as_value())
    }
}

/// View of a [`Value`] with the historical variant names. Used internally
/// so match sites can stay exhaustive without NaN-box tag tests.
pub(crate) enum ValueUnpack {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(JsString),
    Array(JsArrayRef),
    Object(JsObjectRef),
    Function(JsFunction),
}

impl Value {
    #[inline]
    pub(crate) fn unpack(&self) -> ValueUnpack {
        match self {
            Value::Imm(imm) if imm.is_undefined() => ValueUnpack::Undefined,
            Value::Imm(imm) if imm.is_null() => ValueUnpack::Null,
            Value::Imm(imm) if imm.is_bool() => ValueUnpack::Bool(imm.as_bool().unwrap_or(false)),
            Value::Imm(imm) if imm.is_interned_string() => imm
                .as_js_string()
                .map(ValueUnpack::String)
                .unwrap_or(ValueUnpack::Undefined),
            Value::Imm(imm) if imm.is_object_handle() => imm
                .object_handle()
                .and_then(crate::page_arena::get_object)
                .map(ValueUnpack::Object)
                .unwrap_or(ValueUnpack::Undefined),
            Value::Imm(imm) if imm.is_array_handle() => imm
                .array_handle()
                .and_then(crate::page_arena::get_array)
                .map(ValueUnpack::Array)
                .unwrap_or(ValueUnpack::Undefined),
            Value::Imm(imm) if imm.is_function_handle() => imm
                .function_handle()
                .and_then(crate::page_arena::get_function)
                .map(ValueUnpack::Function)
                .unwrap_or(ValueUnpack::Undefined),
            Value::Imm(imm) if imm.is_dom_node() => {
                if let Some(value) = self
                    .live_dom_node()
                    .and_then(crate::intrinsics::materialize_dom)
                {
                    return value.unpack();
                }
                ValueUnpack::Undefined
            }
            Value::Imm(imm) => ValueUnpack::Number(imm.as_number().unwrap_or(f64::NAN)),
            Value::String(s) => ValueUnpack::String(s.clone()),
            Value::Array(a) => ValueUnpack::Array(JsArrayRef::from_host(Rc::clone(a))),
            Value::Object(o) => ValueUnpack::Object(JsObjectRef::from_host(Rc::clone(o))),
            Value::Function(f) => ValueUnpack::Function(JsFunction::from_host(Rc::clone(f))),
        }
    }
}

thread_local! {
    /// Internal ECMAScript empty-slot marker. It is identity-based and never
    /// exposed through property reads or iteration.
    static ARRAY_HOLE: Value =
        Value::Object(Rc::new(RefCell::new(crate::JsObject::new())));
}

pub(crate) fn array_hole() -> Value {
    ARRAY_HOLE.with(Clone::clone)
}

pub(crate) fn is_array_hole(value: &Value) -> bool {
    ARRAY_HOLE.with(|hole| match (value, hole) {
        (Value::Object(value), Value::Object(hole)) => Rc::ptr_eq(value, hole),
        _ => false,
    })
}

pub(crate) fn array_slot_value(value: Value) -> Value {
    if is_array_hole(&value) {
        Value::Undefined
    } else {
        value
    }
}

fn function_heap_bytes(props: &PropertyMap, captures: Option<&AotCaptureMap>) -> usize {
    let mut bytes = std::mem::size_of::<FunctionData>().saturating_add(props.heap_bytes());
    if let Some(captures) = captures {
        bytes = bytes.saturating_add(captures.heap_bytes());
    }
    bytes
}

pub struct ValueIterator {
    inner: Box<dyn Iterator<Item = Value>>,
}

struct LiveArrayIterator {
    values: JsArrayRef,
    index: usize,
}

struct ProtocolValueIterator {
    iterator: Value,
    done: bool,
}

impl Iterator for ProtocolValueIterator {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let result = self.iterator.call_method("__w3cos_iterator_next", vec![]);
        if result.get_property("done").to_bool() {
            self.done = true;
            None
        } else {
            Some(result.get_property("value"))
        }
    }
}

impl Iterator for LiveArrayIterator {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        let value = self.values.borrow().get(self.index)?;
        self.index += 1;
        Some(array_slot_value(value))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.values.borrow().len().saturating_sub(self.index);
        (remaining, Some(remaining))
    }
}

impl ValueIterator {
    pub(crate) fn new(iterator: impl Iterator<Item = Value> + 'static) -> Self {
        Self {
            inner: Box::new(iterator),
        }
    }

    fn boxed(iterator: Box<dyn Iterator<Item = Value>>) -> Self {
        Self { inner: iterator }
    }

    /// Number of currently remaining values. Live collection iterators may
    /// grow after this observation when their backing Array/Map/Set is mutated.
    pub fn len(&self) -> usize {
        let (lower, upper) = self.inner.size_hint();
        upper.filter(|upper| *upper == lower).unwrap_or(lower)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Iterator for ValueIterator {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        if let Some(same) = crate::intrinsics::dom_nodes_equal(self, other) {
            return same;
        }
        if let (Some(left), Some(right)) = (self.as_js_string(), other.as_js_string()) {
            return left == right;
        }
        match (self, other) {
            (Value::Imm(left), Value::Imm(right)) => left == right,
            (left, right) if Value::array_identity_eq(left, right) => true,
            (left, right) if Value::object_identity_eq(left, right) => true,
            (left, right) if Value::function_identity_eq(left, right) => true,
            _ => false,
        }
    }
}

/// One captured binding visible to an AOT nested function.
///
/// Mutable locals share the parent's cell. Imported and const bindings keep
/// getter/setter callables.
#[derive(Clone)]
pub enum AotCapture {
    Accessors(Value, Value),
    Cell(Rc<RefCell<(Value, bool)>>),
    /// Shared numeric local. `None` is JavaScript `undefined`.
    Number(Rc<Cell<Option<f64>>>),
    /// Immutable (`const` / imported) local captured by reference to its
    /// binding cell instead of through a getter closure. Reads are
    /// TDZ-checked like the local itself; writes fail with the same
    /// `TypeError` an accessor capture with an `undefined` setter raises.
    /// Created by `aot_frame::nest_capture*`; storing the cell avoids one
    /// getter function object (plus its closure box) per nested capture.
    ConstCell(Rc<RefCell<(Value, bool)>>),
}

/// Borrowed view of a capture entry stored inside [`AotCaptureMap`].
pub enum AotCaptureRef {
    /// Getter / setter pair, cloned out of the stored capture (an inline
    /// getter-only capture has no pair allocation to borrow from).
    Accessors(Value, Value),
    Cell(*const RefCell<(Value, bool)>),
    Number(*const Cell<Option<f64>>),
    /// Immutable binding cell (see [`AotCapture::ConstCell`]).
    ConstCell(*const RefCell<(Value, bool)>),
    /// Initialized immutable binding value packed inline in `PackedCapture`
    /// with zero heap allocation.
    ConstValue(Value),
}

impl AotCaptureRef {
    #[inline]
    pub fn clone_cell(&self) -> Option<Rc<RefCell<(Value, bool)>>> {
        let Self::Cell(ptr) = *self else {
            return None;
        };
        unsafe {
            Rc::increment_strong_count(ptr);
            Some(Rc::from_raw(ptr))
        }
    }

    /// Clone the immutable binding cell of a [`Self::ConstCell`] capture.
    #[inline]
    pub fn clone_const_cell(&self) -> Option<Rc<RefCell<(Value, bool)>>> {
        let Self::ConstCell(ptr) = *self else {
            return None;
        };
        unsafe {
            Rc::increment_strong_count(ptr);
            Some(Rc::from_raw(ptr))
        }
    }

    #[inline]
    pub fn clone_number(&self) -> Option<Rc<Cell<Option<f64>>>> {
        let Self::Number(ptr) = *self else {
            return None;
        };
        unsafe {
            Rc::increment_strong_count(ptr);
            Some(Rc::from_raw(ptr))
        }
    }
}

const PACKED_TAG_MASK: usize = 0b111;
const PACKED_TAG_CELL: usize = 0b000;
const PACKED_TAG_NUMBER: usize = 0b001;
const PACKED_TAG_ACCESSORS: usize = 0b010;
const PACKED_TAG_CONST_CELL: usize = 0b011;
/// Compact 16-byte `Box<(Immediate, Immediate)>` for accessor pairs whose
/// getter and setter are both NaN-boxed immediates (e.g. page-arena functions),
/// replacing a 48-byte `Rc<(Value, Value)>`.
const PACKED_TAG_IMM_PAIR: usize = 0b110;
/// Inline getter-only accessor capture: the setter is `undefined` and the
/// getter is a NaN-boxed immediate (heap handles included). Every such word
/// has its top 16 bits in `0x7ff8..=0x7fff` (quiet-NaN prefix), while every
/// tagged `Rc` pointer is a canonical user-space address below 2^48 whose top
/// bits are zero, so the word itself identifies this form and no tag bits are
/// needed. The word owns one reference to a heap handle exactly like a
/// `Value::Imm` does.
const INLINE_ACCESSOR_TOP_MIN: u64 = 0x7ff8;
const INLINE_ACCESSOR_TOP_MAX: u64 = 0x7fff;
/// Inline initialized `ConstCell` value: top 16 bits in `0xfff8..=0xffff`
/// (bit 63 set on a quiet-NaN tagged `Immediate`, or `INLINE_CONST_TAG_I32`
/// carrying a 32-bit signed integer). Disjoint from canonical pointers
/// (`top16 == 0`) and inline getter-only accessors (`0x7ff8..=0x7fff`).
const INLINE_CONST_SIGN_BIT: u64 = 1u64 << 63;
const INLINE_CONST_TOP_MIN: u64 = 0xfff8;
const INLINE_CONST_TAG_I32: u64 = 10;

/// 8-byte tagged `Rc` representation of [`AotCapture`].
///
/// `AotCapture::Accessors(Value, Value)` is 40 bytes inline, which used to
/// bloat every `(u32, AotCapture)` slot to 48 bytes even though almost all
/// captures are 8-byte `Cell` or `Number` `Rc`s. Tagging the three aligned
/// `Rc` pointers packs every capture into 8 bytes (and shares accessor pairs
/// across nested closures via `Rc::clone`).
#[repr(transparent)]
struct PackedCapture(std::num::NonZeroUsize);

const _: () = assert!(std::mem::size_of::<PackedCapture>() == std::mem::size_of::<usize>());
const _: () = assert!(std::mem::align_of::<RefCell<(Value, bool)>>() >= 8);
const _: () = assert!(std::mem::align_of::<Cell<Option<f64>>>() >= 8);
const _: () = assert!(std::mem::align_of::<(Value, Value)>() >= 8);
const _: () = assert!(std::mem::align_of::<(Immediate, Immediate)>() >= 8);

#[inline]
fn is_inline_const_word(word: usize) -> bool {
    (word as u64) >> 48 >= INLINE_CONST_TOP_MIN
}

#[inline]
fn is_inline_accessor_word(word: usize) -> bool {
    let top = (word as u64) >> 48;
    (INLINE_ACCESSOR_TOP_MIN..=INLINE_ACCESSOR_TOP_MAX).contains(&top)
}

#[inline]
fn try_pack_inline_const_cell(rc: &Rc<RefCell<(Value, bool)>>) -> Option<std::num::NonZeroUsize> {
    let binding = rc.borrow();
    if !binding.1 {
        return None;
    }
    let val = &binding.0;
    if let Some(imm) = val.as_immediate() {
        let bits = imm.bits();
        let top = bits >> 48;
        if (INLINE_ACCESSOR_TOP_MIN..=INLINE_ACCESSOR_TOP_MAX).contains(&top) {
            let _owned = owned_immediate(imm);
            std::mem::forget(_owned);
            return std::num::NonZeroUsize::new((bits | INLINE_CONST_SIGN_BIT) as usize);
        }
        let n = f64::from_bits(bits);
        let i = n as i32;
        if (i as f64) == n && (n != 0.0 || n.is_sign_positive()) {
            let word = INLINE_CONST_SIGN_BIT
                | Immediate::QNAN
                | INLINE_CONST_TAG_I32
                | ((i as u32 as u64) << 4);
            return std::num::NonZeroUsize::new(word as usize);
        }
    }
    None
}

#[inline]
fn unpack_inline_const_cloned(word: usize) -> Value {
    let bits = word as u64;
    if (bits & 0xF) == INLINE_CONST_TAG_I32 {
        let i = ((bits >> 4) as u32) as i32;
        return Value::Number(i as f64);
    }
    owned_immediate(Immediate::from_bits(bits & !INLINE_CONST_SIGN_BIT))
}

#[inline]
fn unpack_inline_const_owned(word: usize) -> Value {
    let bits = word as u64;
    if (bits & 0xF) == INLINE_CONST_TAG_I32 {
        let i = ((bits >> 4) as u32) as i32;
        return Value::Number(i as f64);
    }
    Value::Imm(Immediate::from_bits(bits & !INLINE_CONST_SIGN_BIT))
}

/// One owned `Value::Imm` for `imm`, taking a heap-handle reference for it.
#[inline]
fn owned_immediate(imm: Immediate) -> Value {
    if let Some((kind, handle)) = imm.arena_slot() {
        crate::page_arena::retain(kind, handle);
    }
    Value::Imm(imm)
}

impl PackedCapture {
    #[inline]
    fn from_capture(capture: AotCapture) -> Self {
        let (ptr, tag) = match capture {
            AotCapture::Cell(rc) => (Rc::into_raw(rc) as usize, PACKED_TAG_CELL),
            AotCapture::Number(rc) => (Rc::into_raw(rc) as usize, PACKED_TAG_NUMBER),
            AotCapture::ConstCell(rc) => {
                if let Some(word) = try_pack_inline_const_cell(&rc) {
                    return Self(word);
                }
                (Rc::into_raw(rc) as usize, PACKED_TAG_CONST_CELL)
            }
            AotCapture::Accessors(get, set) => {
                match get.try_into_immediate() {
                    Ok(g) => match set.try_into_immediate() {
                        Ok(s) => {
                            // Getter-only pair with an immediate getter: store
                            // the getter word itself (0 heap bytes).
                            if s.is_undefined() && (g.bits() >> 48) >= INLINE_ACCESSOR_TOP_MIN {
                                return Self(
                                    std::num::NonZeroUsize::new(g.bits() as usize)
                                        .expect("tagged immediate is non-zero"),
                                );
                            }
                            // Both getter and setter are immediates: pack into a
                            // 16-byte Box instead of a 48-byte Rc<(Value, Value)>.
                            (
                                Box::into_raw(Box::new((g, s))) as usize,
                                PACKED_TAG_IMM_PAIR,
                            )
                        }
                        Err(set) => (
                            Rc::into_raw(Rc::new((Value::Imm(g), set))) as usize,
                            PACKED_TAG_ACCESSORS,
                        ),
                    },
                    Err(get) => (
                        Rc::into_raw(Rc::new((get, set))) as usize,
                        PACKED_TAG_ACCESSORS,
                    ),
                }
            }
        };
        debug_assert!(ptr != 0 && (ptr & PACKED_TAG_MASK) == 0);
        Self(unsafe { std::num::NonZeroUsize::new_unchecked(ptr | tag) })
    }

    #[inline]
    fn tag(&self) -> usize {
        self.0.get() & PACKED_TAG_MASK
    }

    #[inline]
    fn ptr_addr(&self) -> usize {
        self.0.get() & !PACKED_TAG_MASK
    }

    #[inline]
    fn as_ref(&self) -> AotCaptureRef {
        let word = self.0.get();
        if is_inline_const_word(word) {
            return AotCaptureRef::ConstValue(unpack_inline_const_cloned(word));
        }
        if is_inline_accessor_word(word) {
            return AotCaptureRef::Accessors(
                owned_immediate(Immediate::from_bits(word as u64)),
                Value::Undefined,
            );
        }
        let addr = self.ptr_addr();
        match self.tag() {
            PACKED_TAG_CELL => AotCaptureRef::Cell(addr as *const RefCell<(Value, bool)>),
            PACKED_TAG_NUMBER => AotCaptureRef::Number(addr as *const Cell<Option<f64>>),
            PACKED_TAG_CONST_CELL => {
                AotCaptureRef::ConstCell(addr as *const RefCell<(Value, bool)>)
            }
            PACKED_TAG_ACCESSORS => {
                let pair = unsafe { &*(addr as *const (Value, Value)) };
                AotCaptureRef::Accessors(pair.0.clone(), pair.1.clone())
            }
            PACKED_TAG_IMM_PAIR => {
                let pair = unsafe { &*(addr as *const (Immediate, Immediate)) };
                AotCaptureRef::Accessors(pair.0.clone_value(), pair.1.clone_value())
            }
            _ => unreachable!("invalid PackedCapture tag"),
        }
    }

    #[inline]
    fn into_capture(self) -> AotCapture {
        let this = std::mem::ManuallyDrop::new(self);
        let word = this.0.get();
        if is_inline_const_word(word) {
            let val = unpack_inline_const_owned(word);
            return AotCapture::ConstCell(Rc::new(RefCell::new((val, true))));
        }
        if is_inline_accessor_word(word) {
            // Move the stored reference into the returned getter.
            return AotCapture::Accessors(
                Value::Imm(Immediate::from_bits(word as u64)),
                Value::Undefined,
            );
        }
        let addr = this.ptr_addr();
        match this.tag() {
            PACKED_TAG_CELL => {
                AotCapture::Cell(unsafe { Rc::from_raw(addr as *const RefCell<(Value, bool)>) })
            }
            PACKED_TAG_NUMBER => {
                AotCapture::Number(unsafe { Rc::from_raw(addr as *const Cell<Option<f64>>) })
            }
            PACKED_TAG_CONST_CELL => AotCapture::ConstCell(unsafe {
                Rc::from_raw(addr as *const RefCell<(Value, bool)>)
            }),
            PACKED_TAG_ACCESSORS => {
                let rc = unsafe { Rc::from_raw(addr as *const (Value, Value)) };
                match Rc::try_unwrap(rc) {
                    Ok((get, set)) => AotCapture::Accessors(get, set),
                    Err(rc) => AotCapture::Accessors(rc.0.clone(), rc.1.clone()),
                }
            }
            PACKED_TAG_IMM_PAIR => {
                let (g, s) = *unsafe { Box::from_raw(addr as *mut (Immediate, Immediate)) };
                AotCapture::Accessors(Value::Imm(g), Value::Imm(s))
            }
            _ => unreachable!("invalid PackedCapture tag"),
        }
    }

    #[inline]
    fn to_capture(&self) -> AotCapture {
        self.clone().into_capture()
    }
}

impl Clone for PackedCapture {
    #[inline]
    fn clone(&self) -> Self {
        let word = self.0.get();
        if is_inline_const_word(word) {
            let bits = word as u64;
            if (bits & 0xF) != INLINE_CONST_TAG_I32 {
                let _owned = owned_immediate(Immediate::from_bits(bits & !INLINE_CONST_SIGN_BIT));
                std::mem::forget(_owned);
            }
            return Self(self.0);
        }
        if is_inline_accessor_word(word) {
            let _owned = owned_immediate(Immediate::from_bits(word as u64));
            std::mem::forget(_owned);
            return Self(self.0);
        }
        let addr = self.ptr_addr();
        unsafe {
            match self.tag() {
                PACKED_TAG_CELL => {
                    Rc::increment_strong_count(addr as *const RefCell<(Value, bool)>)
                }
                PACKED_TAG_NUMBER => Rc::increment_strong_count(addr as *const Cell<Option<f64>>),
                PACKED_TAG_CONST_CELL => {
                    Rc::increment_strong_count(addr as *const RefCell<(Value, bool)>)
                }
                PACKED_TAG_ACCESSORS => Rc::increment_strong_count(addr as *const (Value, Value)),
                PACKED_TAG_IMM_PAIR => {
                    let pair = &*(addr as *const (Immediate, Immediate));
                    std::mem::forget(pair.0.clone_value());
                    std::mem::forget(pair.1.clone_value());
                    let ptr = Box::into_raw(Box::new(*pair)) as usize;
                    debug_assert!(ptr != 0 && (ptr & PACKED_TAG_MASK) == 0);
                    return Self(std::num::NonZeroUsize::new_unchecked(
                        ptr | PACKED_TAG_IMM_PAIR,
                    ));
                }
                _ => unreachable!("invalid PackedCapture tag"),
            }
        }
        Self(self.0)
    }
}

impl Drop for PackedCapture {
    #[inline]
    fn drop(&mut self) {
        let word = self.0.get();
        if is_inline_const_word(word) {
            let bits = word as u64;
            if (bits & 0xF) != INLINE_CONST_TAG_I32 {
                drop(Value::Imm(Immediate::from_bits(
                    bits & !INLINE_CONST_SIGN_BIT,
                )));
            }
            return;
        }
        if is_inline_accessor_word(word) {
            // Dropping the `Value::Imm` releases the heap-handle reference.
            drop(Value::Imm(Immediate::from_bits(word as u64)));
            return;
        }
        let addr = self.ptr_addr();
        unsafe {
            match self.tag() {
                PACKED_TAG_CELL => drop(Rc::from_raw(addr as *const RefCell<(Value, bool)>)),
                PACKED_TAG_NUMBER => drop(Rc::from_raw(addr as *const Cell<Option<f64>>)),
                PACKED_TAG_CONST_CELL => drop(Rc::from_raw(addr as *const RefCell<(Value, bool)>)),
                PACKED_TAG_ACCESSORS => drop(Rc::from_raw(addr as *const (Value, Value))),
                PACKED_TAG_IMM_PAIR => {
                    let (g, s) = *Box::from_raw(addr as *mut (Immediate, Immediate));
                    drop(Value::Imm(g));
                    drop(Value::Imm(s));
                }
                _ => unreachable!("invalid PackedCapture tag"),
            }
        }
    }
}

/// Capture environment for an AOT-emitted nested function factory.
///
/// Keys are W3IR binding ids. Stored as a single thin allocation holding
/// `CaptureHeader` (8B), `cap` `PackedCapture` values (8B each), and `cap`
/// `u32` keys (4B each) — 12 bytes per slot instead of 48.
#[repr(C)]
struct CaptureHeader {
    len: u32,
    cap: u32,
}

const _: () =
    assert!(std::mem::size_of::<CaptureHeader>() % std::mem::align_of::<PackedCapture>() == 0);

/// Owning thin pointer to a [`CaptureHeader`] followed by `cap` trailing
/// `PackedCapture` slots and `cap` trailing `u32` keys in one allocation.
#[repr(transparent)]
struct ThinCaptureBuf(std::ptr::NonNull<CaptureHeader>);

impl ThinCaptureBuf {
    fn layout(cap: usize) -> std::alloc::Layout {
        let values = std::alloc::Layout::array::<PackedCapture>(cap).expect("capture value layout");
        let keys = std::alloc::Layout::array::<u32>(cap).expect("capture key layout");
        let (layout, _) = std::alloc::Layout::new::<CaptureHeader>()
            .extend(values)
            .expect("capture header+values layout");
        let (layout, _) = layout.extend(keys).expect("capture keys layout");
        layout.pad_to_align()
    }

    fn with_capacity(cap: usize) -> Self {
        assert!(cap > 0 && cap <= u32::MAX as usize, "capture capacity");
        let layout = Self::layout(cap);
        let raw = unsafe { std::alloc::alloc(layout) }.cast::<CaptureHeader>();
        let Some(ptr) = std::ptr::NonNull::new(raw) else {
            std::alloc::handle_alloc_error(layout);
        };
        unsafe {
            ptr.as_ptr().write(CaptureHeader {
                len: 0,
                cap: cap as u32,
            });
        }
        Self(ptr)
    }

    #[inline]
    fn header(&self) -> &CaptureHeader {
        unsafe { self.0.as_ref() }
    }

    #[inline]
    fn len(&self) -> usize {
        self.header().len as usize
    }

    #[inline]
    fn cap(&self) -> usize {
        self.header().cap as usize
    }

    #[inline]
    fn values_ptr(&self) -> *mut PackedCapture {
        unsafe { self.0.as_ptr().add(1).cast::<PackedCapture>() }
    }

    #[inline]
    fn keys_ptr_for(base: *mut CaptureHeader, cap: usize) -> *mut u32 {
        unsafe { base.add(1).cast::<PackedCapture>().add(cap).cast::<u32>() }
    }

    #[inline]
    fn keys_ptr(&self) -> *mut u32 {
        Self::keys_ptr_for(self.0.as_ptr(), self.cap())
    }

    #[inline]
    fn keys_slice(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.keys_ptr(), self.len()) }
    }

    #[inline]
    fn values_slice(&self) -> &[PackedCapture] {
        unsafe { std::slice::from_raw_parts(self.values_ptr(), self.len()) }
    }

    #[inline]
    fn values_mut_slice(&mut self) -> &mut [PackedCapture] {
        unsafe { std::slice::from_raw_parts_mut(self.values_ptr(), self.len()) }
    }

    fn realloc_to(&mut self, new_cap: usize) {
        let old_cap = self.cap();
        if new_cap == old_cap {
            return;
        }
        let len = self.len();
        assert!(
            new_cap > 0 && new_cap >= len && new_cap <= u32::MAX as usize,
            "capture realloc capacity"
        );
        let new_layout = Self::layout(new_cap);
        if new_cap < old_cap {
            // Move keys down into the smaller layout before shrinking.
            unsafe {
                let src = Self::keys_ptr_for(self.0.as_ptr(), old_cap);
                let dst = Self::keys_ptr_for(self.0.as_ptr(), new_cap);
                std::ptr::copy(src, dst, len);
            }
        }
        let raw = unsafe {
            std::alloc::realloc(
                self.0.as_ptr().cast(),
                Self::layout(old_cap),
                new_layout.size(),
            )
        }
        .cast::<CaptureHeader>();
        let Some(ptr) = std::ptr::NonNull::new(raw) else {
            std::alloc::handle_alloc_error(new_layout);
        };
        self.0 = ptr;
        if new_cap > old_cap {
            // Move keys up to their new offset after growing.
            unsafe {
                let src = Self::keys_ptr_for(self.0.as_ptr(), old_cap);
                let dst = Self::keys_ptr_for(self.0.as_ptr(), new_cap);
                std::ptr::copy(src, dst, len);
            }
        }
        unsafe {
            self.0.as_mut().cap = new_cap as u32;
        }
    }

    fn push(&mut self, key: u32, value: PackedCapture) {
        let len = self.len();
        let cap = self.cap();
        if len == cap {
            let new_cap = if cap < AotCaptureMap::EXACT_GROWTH {
                cap + 1
            } else {
                cap.saturating_add(cap >> 1).max(len + 1)
            };
            self.realloc_to(new_cap);
        }
        unsafe {
            self.values_ptr().add(len).write(value);
            self.keys_ptr().add(len).write(key);
            self.0.as_mut().len = (len + 1) as u32;
        }
    }

    fn swap_remove(&mut self, index: usize) -> PackedCapture {
        let len = self.len();
        assert!(index < len, "capture swap_remove out of bounds");
        let last = len - 1;
        unsafe {
            let values = self.values_ptr();
            let keys = self.keys_ptr();
            let removed = values.add(index).read();
            if index != last {
                values.add(index).write(values.add(last).read());
                keys.add(index).write(keys.add(last).read());
            }
            self.0.as_mut().len = last as u32;
            removed
        }
    }

    fn heap_bytes(&self) -> usize {
        Self::layout(self.cap()).size()
    }
}

impl Drop for ThinCaptureBuf {
    fn drop(&mut self) {
        let cap = self.cap();
        unsafe {
            std::ptr::drop_in_place(self.values_mut_slice() as *mut [PackedCapture]);
            std::alloc::dealloc(self.0.as_ptr().cast(), Self::layout(cap));
        }
    }
}

impl Clone for ThinCaptureBuf {
    fn clone(&self) -> Self {
        let len = self.len();
        let mut out = Self::with_capacity(len.max(1));
        for (&key, val) in self.keys_slice().iter().zip(self.values_slice().iter()) {
            out.push(key, val.clone());
        }
        out
    }
}

#[derive(Default)]
pub struct AotCaptureMap {
    buf: Option<ThinCaptureBuf>,
}

const _: () = assert!(std::mem::size_of::<AotCaptureMap>() == std::mem::size_of::<usize>());

impl Clone for AotCaptureMap {
    fn clone(&self) -> Self {
        match &self.buf {
            Some(buf) if buf.len() > 0 => Self {
                buf: Some(buf.clone()),
            },
            _ => Self::new(),
        }
    }
}

impl AotCaptureMap {
    /// Entries up to this count grow the buffer by exactly one slot.
    const EXACT_GROWTH: usize = 4;

    pub const fn new() -> Self {
        Self { buf: None }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        if capacity == 0 {
            Self::new()
        } else {
            Self {
                buf: Some(ThinCaptureBuf::with_capacity(capacity)),
            }
        }
    }

    pub fn len(&self) -> usize {
        self.buf.as_ref().map_or(0, ThinCaptureBuf::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn capacity(&self) -> usize {
        self.buf.as_ref().map_or(0, ThinCaptureBuf::cap)
    }

    pub fn reserve_exact(&mut self, additional: usize) {
        if additional == 0 {
            return;
        }
        let needed = self.len().saturating_add(additional);
        match &mut self.buf {
            Some(buf) if needed > buf.cap() => buf.realloc_to(needed),
            Some(_) => {}
            None => self.buf = Some(ThinCaptureBuf::with_capacity(needed)),
        }
    }

    fn heap_bytes(&self) -> usize {
        self.buf.as_ref().map_or(0, ThinCaptureBuf::heap_bytes)
    }

    fn position(&self, key: u32) -> Option<usize> {
        self.buf
            .as_ref()?
            .keys_slice()
            .iter()
            .position(|&id| id == key)
    }

    /// Same contract as `HashMap::insert`: returns the replaced capture.
    pub fn insert(&mut self, key: u32, capture: AotCapture) -> Option<AotCapture> {
        let packed = PackedCapture::from_capture(capture);
        if let Some(index) = self.position(key) {
            let prev = std::mem::replace(
                &mut self.buf.as_mut().unwrap().values_mut_slice()[index],
                packed,
            );
            return Some(prev.into_capture());
        }
        let buf = self
            .buf
            .get_or_insert_with(|| ThinCaptureBuf::with_capacity(1));
        buf.push(key, packed);
        None
    }

    pub fn get_ref(&self, key: &u32) -> Option<AotCaptureRef> {
        let index = self.position(*key)?;
        Some(self.buf.as_ref()?.values_slice()[index].as_ref())
    }

    /// Same lookup as the HashMap get this replaced, returning an owned
    /// clone of the stored capture (w3cos-cranelift reads captures this way).
    pub fn get(&self, key: &u32) -> Option<AotCapture> {
        self.get_cloned(key)
    }

    pub fn get_cloned(&self, key: &u32) -> Option<AotCapture> {
        let index = self.position(*key)?;
        Some(self.buf.as_ref()?.values_slice()[index].to_capture())
    }

    pub fn contains_key(&self, key: &u32) -> bool {
        self.position(*key).is_some()
    }

    pub fn remove(&mut self, key: &u32) -> Option<AotCapture> {
        let index = self.position(*key)?;
        Some(self.buf.as_mut()?.swap_remove(index).into_capture())
    }

    pub fn iter_refs(&self) -> impl Iterator<Item = (u32, AotCaptureRef)> {
        let (keys, values) = match &self.buf {
            Some(buf) => (buf.keys_slice(), buf.values_slice()),
            None => (&[][..], &[][..]),
        };
        keys.iter()
            .copied()
            .zip(values.iter().map(PackedCapture::as_ref))
    }

    pub fn keys(&self) -> impl Iterator<Item = &u32> {
        self.buf
            .as_ref()
            .map_or(&[][..], ThinCaptureBuf::keys_slice)
            .iter()
    }

    pub fn shrink_to_fit(&mut self) {
        let len = self.len();
        if len == 0 {
            self.buf = None;
        } else if let Some(buf) = self.buf.as_mut()
            && buf.cap() > len
        {
            buf.realloc_to(len);
        }
    }
}

impl<const N: usize> From<[(u32, AotCapture); N]> for AotCaptureMap {
    fn from(entries: [(u32, AotCapture); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl FromIterator<(u32, AotCapture)> for AotCaptureMap {
    fn from_iter<I: IntoIterator<Item = (u32, AotCapture)>>(iter: I) -> Self {
        let iter = iter.into_iter();
        let mut map = Self::with_capacity(iter.size_hint().0);
        for (key, capture) in iter {
            map.insert(key, capture);
        }
        map
    }
}

impl Extend<(u32, AotCapture)> for AotCaptureMap {
    fn extend<I: IntoIterator<Item = (u32, AotCapture)>>(&mut self, iter: I) {
        for (key, capture) in iter {
            self.insert(key, capture);
        }
    }
}

static FAST_DOM_DISPATCH: OnceLock<fn(u32, &Value) -> Option<bool>> = OnceLock::new();

/// Runtime hook for `node.addEventListener` / `removeEventListener` on a DOM
/// immediate. `false` keeps the ordinary property lookup.
static FAST_DOM_LISTENER: OnceLock<fn(u32, &str, &[Value]) -> bool> = OnceLock::new();

/// Runtime hook for builtin DOM methods on a live node.
///
/// `None` keeps ordinary lookup, so an own or prototype override still runs.
static FAST_DOM_METHOD: OnceLock<fn(&Value, &str, &[Value]) -> Option<Value>> = OnceLock::new();

/// Set when script writes `dispatchEvent`, `addEventListener`, or
/// `removeEventListener` on any object, including a DOM prototype. Fast
/// method calls then fall back so the override is observed.
static EVENT_SURFACE_DIRTY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Bumped whenever an event method name or prototype link may have changed.
/// DOM fast paths cache a clean prototype walk against this stamp.
static EVENT_SURFACE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// `None` asks for `length`. `Some(index)` is a canonical numeric index.
static FAST_COLLECTION_GET: OnceLock<fn(&Value, Option<usize>) -> Option<Value>> = OnceLock::new();

/// Runtime hook for `node.dispatchEvent(event)` on a DOM immediate.
///
/// `None` keeps the ordinary property lookup, so an own override still runs.
/// The first registration wins.
pub fn install_fast_dom_dispatch(hook: fn(u32, &Value) -> Option<bool>) {
    let _ = FAST_DOM_DISPATCH.set(hook);
}

/// Runtime hook for builtin `addEventListener` / `removeEventListener`.
///
/// The first registration wins. Returning `false` keeps ordinary lookup.
pub fn install_fast_dom_listener(hook: fn(u32, &str, &[Value]) -> bool) {
    let _ = FAST_DOM_LISTENER.set(hook);
}

/// Runtime hook for unshadowed DOM methods such as `appendChild`,
/// `insertBefore`, `querySelector`, and `setAttribute`.
///
/// The first registration wins.
pub fn install_fast_dom_method(hook: fn(&Value, &str, &[Value]) -> Option<Value>) {
    let _ = FAST_DOM_METHOD.set(hook);
}

fn fast_dom_method(receiver: &Value, key: &str, args: &[Value]) -> Option<Value> {
    FAST_DOM_METHOD.get()?(receiver, key, args)
}

pub(crate) fn note_event_surface_key(key: &str) {
    let name = key
        .strip_prefix("__w3cos_getter_")
        .or_else(|| key.strip_prefix("__w3cos_setter_"))
        .unwrap_or(key);
    if matches!(
        name,
        "dispatchEvent" | "addEventListener" | "removeEventListener"
    ) {
        note_event_surface_prototype_change();
    }
}

/// Record that a prototype link or event-method name may have changed.
pub fn note_event_surface_prototype_change() {
    EVENT_SURFACE_DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
    EVENT_SURFACE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Stamp for caches that remember a node still uses the builtin event methods.
pub fn event_surface_generation() -> u64 {
    EVENT_SURFACE_GEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// True after any write or delete of a builtin event method.
pub fn event_surface_dirty() -> bool {
    EVENT_SURFACE_DIRTY.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tests and realm reset restore the builtin event surface.
pub fn clear_event_surface_dirty() {
    EVENT_SURFACE_DIRTY.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Runtime hook for `childNodes.length` and `childNodes[n]`.
///
/// `None` means this value is not a fast collection, so ordinary lookup runs.
/// The first registration wins.
pub fn install_fast_collection_get(hook: fn(&Value, Option<usize>) -> Option<Value>) {
    let _ = FAST_COLLECTION_GET.set(hook);
}

static LENGTH_WRITE: OnceLock<fn(&Value)> = OnceLock::new();

/// Notified when an own `length` property is written or deleted.
///
/// Collection length fast-paths use this to notice prototype overrides.
pub fn install_length_write_hook(hook: fn(&Value)) {
    let _ = LENGTH_WRITE.set(hook);
}

/// `array.length = n`: truncate, or extend with holes. A value that is not a
/// uint32 is a RangeError in JS; the array is left untouched here. Growth is
/// capped so a stray huge length cannot allocate gigabytes of hole slots.
fn set_array_length(array: &mut ArrayStorage, value: &Value) {
    const MAX_GROWTH: usize = 1 << 24;
    let n = value.to_number();
    if !(n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= u32::MAX as f64) {
        return;
    }
    let new_len = n as usize;
    let len = array.len();
    if new_len < len {
        array.truncate(new_len);
    } else if new_len > len && new_len - len <= MAX_GROWTH {
        array.resize_with(new_len, array_hole);
    }
}

fn note_length_write(value: &Value) {
    if let Some(hook) = LENGTH_WRITE.get() {
        hook(value);
    }
}

pub fn fast_collection_get(object: &Value, index: Option<usize>) -> Option<Value> {
    FAST_COLLECTION_GET.get()?(object, index)
}

fn canonical_index_str(key: &str) -> Option<usize> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 {
        return None;
    }
    if bytes[0] == b'0' {
        return (bytes.len() == 1).then_some(0);
    }
    if !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index: u64 = key.parse().ok()?;
    if index >= u32::MAX as u64 {
        return None;
    }
    Some(index as usize)
}

fn fast_known_collection_key(object: &Value, key: &str) -> Option<Value> {
    if FAST_COLLECTION_GET.get().is_none() {
        return None;
    }
    if key == "length" {
        return fast_collection_get(object, None);
    }
    if key
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_digit())
    {
        return fast_collection_get(object, Some(canonical_index_str(key)?));
    }
    None
}

fn fast_dom_dispatch(receiver: &Value, key: &str, event: Option<&Value>) -> Option<Value> {
    if key != "dispatchEvent" {
        return None;
    }
    let node = receiver.live_dom_node()?;
    let event = event?;
    let hook = FAST_DOM_DISPATCH.get()?;
    hook(node, event).map(Value::Bool)
}

fn fast_dom_listener(receiver: &Value, key: &str, args: &[Value]) -> Option<Value> {
    if key != "addEventListener" && key != "removeEventListener" {
        return None;
    }
    let node = receiver.live_dom_node()?;
    let hook = FAST_DOM_LISTENER.get()?;
    hook(node, key, args).then_some(Value::Undefined)
}

/// Native AOT factory entrypoint. Captures are borrowed so a call does not
/// clone the env map; the factory clones Values into its frame as needed.
pub type AotFactory = fn(Value, &[Value], &AotCaptureMap) -> Value;

/// `name` / `length` of AOT functions, keyed by factory. Generated code
/// registers each factory once (behind a `Once`), so creating a closure stays
/// allocation-free and the metadata is only consulted when read.
/// One registered factory, packed into 24 bytes (down from 32) and stored in
/// a plain `Vec` that is sorted lazily, so there is no bucket table, control
/// bytes, or power-of-two capacity slack after a lookup.
struct AotFunctionMetaEntry {
    factory: usize,
    name_ptr: *const u8,
    name_len: u32,
    /// Low 31 bits: `length`; high bit (`1 << 31`): `constructor`.
    length_and_ctor: u32,
}

const _: () = assert!(std::mem::size_of::<AotFunctionMetaEntry>() == 24);

// Safety: `name_ptr` always points to a `&'static str` slice.
unsafe impl Send for AotFunctionMetaEntry {}

impl AotFunctionMetaEntry {
    const CTOR_BIT: u32 = 1 << 31;

    fn new(factory: AotFactory, name: &'static str, length: u32, constructor: bool) -> Self {
        let len = u32::try_from(name.len()).expect("AOT function name exceeds u32::MAX");
        let length_and_ctor =
            (length & !Self::CTOR_BIT) | if constructor { Self::CTOR_BIT } else { 0 };
        Self {
            factory: factory as usize,
            name_ptr: name.as_ptr(),
            name_len: len,
            length_and_ctor,
        }
    }

    fn unpack(&self) -> (&'static str, u32, bool) {
        // Safety: constructed from `&'static str` in `Self::new`.
        let name = unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                self.name_ptr,
                self.name_len as usize,
            ))
        };
        let length = self.length_and_ctor & !Self::CTOR_BIT;
        let constructor = (self.length_and_ctor & Self::CTOR_BIT) != 0;
        (name, length, constructor)
    }
}

#[derive(Default)]
struct AotFunctionMetaTable {
    entries: Vec<AotFunctionMetaEntry>,
    sorted: bool,
}

impl AotFunctionMetaTable {
    fn register(
        &mut self,
        factory: AotFactory,
        name: &'static str,
        length: u32,
        constructor: bool,
    ) {
        self.entries.push(AotFunctionMetaEntry::new(
            factory,
            name,
            length,
            constructor,
        ));
        self.sorted = false;
    }

    fn get(&mut self, factory: AotFactory) -> Option<(&'static str, u32, bool)> {
        if !self.sorted {
            self.entries.sort_unstable_by_key(|entry| entry.factory);
            // Generated code registers each factory behind a `Once`, so a
            // factory repeats only with identical metadata; keep one entry.
            self.entries.dedup_by_key(|entry| entry.factory);
            self.entries.shrink_to_fit();
            self.sorted = true;
        }
        let key = factory as usize;
        self.entries
            .binary_search_by_key(&key, |entry| entry.factory)
            .ok()
            .map(|index| self.entries[index].unpack())
    }
}

static AOT_FUNCTION_META: std::sync::Mutex<AotFunctionMetaTable> =
    std::sync::Mutex::new(AotFunctionMetaTable {
        entries: Vec::new(),
        sorted: true,
    });

pub fn register_aot_function_meta(
    factory: AotFactory,
    name: &'static str,
    length: u32,
    constructor: bool,
) {
    AOT_FUNCTION_META
        .lock()
        .unwrap()
        .register(factory, name, length, constructor);
}

fn aot_function_meta(factory: AotFactory) -> Option<(&'static str, u32, bool)> {
    AOT_FUNCTION_META.lock().unwrap().get(factory)
}

/// Object-safe call surface for host closures.
///
/// A `Box<dyn Fn(..)>` vtable carries `call`, `call_mut` and `call_once` slots,
/// and rustc emits a `FnOnce` by-value shim for every closure type to fill the
/// last one. Thousands of host functions are erased through this path, so the
/// shims, their vtable slots and the relocations for those slots add up to a
/// large share of the binary. This trait exposes a single `invoke` slot.
trait HostFn {
    fn invoke(&self, this: Value, args: Vec<Value>) -> Value;
}

impl<F: Fn(Value, Vec<Value>) -> Value> HostFn for F {
    #[inline]
    fn invoke(&self, this: Value, args: Vec<Value>) -> Value {
        self(this, args)
    }
}

/// Callable body stored inside [`FunctionData`].
///
/// Host / DOM / capture-adapter closures keep [`FunctionBody::Dyn`]. AOT
/// `CreateClosure` uses [`FunctionBody::Aot`] so the page slab holds a fn
/// pointer + captures without an extra `Box<dyn Fn>` allocation per closure.
enum FunctionBody {
    Dyn(Box<dyn HostFn>),
    Aot {
        factory: AotFactory,
        /// Single-word thin capture buffer: `None` when empty (0 heap bytes),
        /// or one exact-sized header + slots allocation when non-empty.
        captures: AotCaptureMap,
    },
    /// `hits = hits + k` with no other reads. The call ignores `this` and
    /// arguments, which that shape does not observe.
    Bump {
        cell: Rc<Cell<Option<f64>>>,
        addend: f64,
    },
    /// `target.bind(this_arg)` with zero bound arguments and NaN-boxed
    /// immediates, stored inline in the 16-byte payload with zero heap alloc.
    Bound {
        target: Immediate,
        this_arg: Immediate,
    },
}

fn bump_number(cell: &Cell<Option<f64>>, addend: f64) -> Value {
    let next = match cell.get() {
        Some(n) => n + addend,
        None => f64::NAN,
    };
    cell.set(Some(next));
    Value::Undefined
}

/// Payload of a JS function object.
///
/// Page-local interned functions store one of these in the page arena. Host /
/// DOM callables share [`Rc<FunctionData>`] on [`Value::Function`] and object
/// call-slots.
/// `HeapAllocation::aux` bit of a function whose own `prototype` slot still
/// holds the placeholder (see [`FunctionData::get_property`]).
const FUNCTION_AUX_PROTOTYPE_PENDING: u8 = 1 << 0;
/// `HeapAllocation::aux` bit of a function that has an entry in [`FUNCTION_ACCESSORS`].
const FUNCTION_AUX_HAS_ACCESSORS: u8 = 1 << 1;
/// `HeapAllocation::aux` bits 2..=3: 2-bit discriminant of [`FunctionBodyPayload`].
const FUNCTION_AUX_BODY_SHIFT: u8 = 2;
const FUNCTION_AUX_BODY_MASK: u8 = 0b11 << FUNCTION_AUX_BODY_SHIFT;
const FUNCTION_BODY_DYN: u8 = 0;
const FUNCTION_BODY_AOT: u8 = 1;
const FUNCTION_BODY_BUMP: u8 = 2;
const FUNCTION_BODY_BOUND: u8 = 3;
/// `HeapAllocation::aux` bits 4..=7: 4-bit `RefCell`-equivalent borrow count
/// for `FunctionData::props` (0 = unborrowed, 1..=14 = shared, 15 = mutable).
const FUNCTION_AUX_BORROW_SHIFT: u8 = 4;
const FUNCTION_AUX_BORROW_MASK: u8 = 0x0F << FUNCTION_AUX_BORROW_SHIFT;
const FUNCTION_BORROW_MUT: u8 = 0x0F;

#[repr(C)]
union FunctionBodyPayload {
    dyn_fn: std::mem::ManuallyDrop<Box<dyn HostFn>>,
    aot: std::mem::ManuallyDrop<(AotFactory, AotCaptureMap)>,
    bump: std::mem::ManuallyDrop<(Rc<Cell<Option<f64>>>, f64)>,
    bound: std::mem::ManuallyDrop<(Immediate, Immediate)>,
}

const _: () = assert!(std::mem::size_of::<FunctionBodyPayload>() == 16);

enum FunctionBodyRef<'a> {
    Dyn(&'a dyn HostFn),
    Aot {
        factory: AotFactory,
        captures: &'a AotCaptureMap,
    },
    Bump {
        cell: &'a Rc<Cell<Option<f64>>>,
        addend: f64,
    },
    Bound {
        target: Immediate,
        this_arg: Immediate,
    },
}

struct FunctionPropsRef<'a> {
    data: &'a FunctionData,
}

impl std::ops::Deref for FunctionPropsRef<'_> {
    type Target = PropertyMap;
    #[inline]
    fn deref(&self) -> &PropertyMap {
        unsafe { &*self.data.props.get() }
    }
}

impl Drop for FunctionPropsRef<'_> {
    #[inline]
    fn drop(&mut self) {
        let aux = self.data.allocation.aux();
        let count = (aux & FUNCTION_AUX_BORROW_MASK) >> FUNCTION_AUX_BORROW_SHIFT;
        debug_assert!(count > 0 && count < FUNCTION_BORROW_MUT);
        self.data.allocation.set_aux(
            (aux & !FUNCTION_AUX_BORROW_MASK) | ((count - 1) << FUNCTION_AUX_BORROW_SHIFT),
        );
    }
}

struct FunctionPropsRefMut<'a> {
    data: &'a FunctionData,
}

impl std::ops::Deref for FunctionPropsRefMut<'_> {
    type Target = PropertyMap;
    #[inline]
    fn deref(&self) -> &PropertyMap {
        unsafe { &*self.data.props.get() }
    }
}

impl std::ops::DerefMut for FunctionPropsRefMut<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut PropertyMap {
        unsafe { &mut *self.data.props.get() }
    }
}

impl Drop for FunctionPropsRefMut<'_> {
    #[inline]
    fn drop(&mut self) {
        let aux = self.data.allocation.aux();
        debug_assert_eq!(
            (aux & FUNCTION_AUX_BORROW_MASK) >> FUNCTION_AUX_BORROW_SHIFT,
            FUNCTION_BORROW_MUT
        );
        self.data
            .allocation
            .set_aux(aux & !FUNCTION_AUX_BORROW_MASK);
    }
}

thread_local! {
    /// Out-of-line accessor table for `Object.defineProperty(fn, key, { get, set })`,
    /// keyed by the stable address of the [`FunctionData`] inside its `Rc` or
    /// `PageArena` slab slot.
    static FUNCTION_ACCESSORS: RefCell<
        crate::fast_hash::FastMap<usize, HashMap<String, (Value, Value)>>,
    > = RefCell::new(crate::fast_hash::FastMap::default());
}

pub struct FunctionData {
    body: FunctionBodyPayload,
    /// Own string-keyed data properties. Borrow state lives in `allocation.aux`.
    props: std::cell::UnsafeCell<PropertyMap>,
    allocation: HeapAllocation,
}

const _: () = assert!(std::mem::size_of::<FunctionData>() == 32);
const _: () = assert!(std::mem::size_of::<RefCell<ArrayStorage>>() <= 48);

impl FunctionData {
    #[inline]
    fn body_tag(&self) -> u8 {
        (self.allocation.aux() & FUNCTION_AUX_BODY_MASK) >> FUNCTION_AUX_BODY_SHIFT
    }

    #[inline]
    fn body_ref(&self) -> FunctionBodyRef<'_> {
        unsafe {
            match self.body_tag() {
                FUNCTION_BODY_DYN => FunctionBodyRef::Dyn(&**self.body.dyn_fn),
                FUNCTION_BODY_AOT => FunctionBodyRef::Aot {
                    factory: self.body.aot.0,
                    captures: &self.body.aot.1,
                },
                FUNCTION_BODY_BUMP => FunctionBodyRef::Bump {
                    cell: &self.body.bump.0,
                    addend: self.body.bump.1,
                },
                FUNCTION_BODY_BOUND => FunctionBodyRef::Bound {
                    target: self.body.bound.0,
                    this_arg: self.body.bound.1,
                },
                _ => unreachable!("invalid FunctionBody tag"),
            }
        }
    }

    #[inline]
    fn try_borrow_props(&self) -> Option<FunctionPropsRef<'_>> {
        let aux = self.allocation.aux();
        let count = (aux & FUNCTION_AUX_BORROW_MASK) >> FUNCTION_AUX_BORROW_SHIFT;
        if count >= FUNCTION_BORROW_MUT - 1 {
            return None;
        }
        self.allocation.set_aux(
            (aux & !FUNCTION_AUX_BORROW_MASK) | ((count + 1) << FUNCTION_AUX_BORROW_SHIFT),
        );
        Some(FunctionPropsRef { data: self })
    }

    #[inline]
    fn borrow_props(&self) -> FunctionPropsRef<'_> {
        self.try_borrow_props()
            .expect("FunctionData::props already mutably borrowed")
    }

    #[inline]
    fn borrow_props_mut(&self) -> FunctionPropsRefMut<'_> {
        let aux = self.allocation.aux();
        let count = (aux & FUNCTION_AUX_BORROW_MASK) >> FUNCTION_AUX_BORROW_SHIFT;
        assert_eq!(count, 0, "FunctionData::props already borrowed");
        self.allocation.set_aux(
            (aux & !FUNCTION_AUX_BORROW_MASK) | (FUNCTION_BORROW_MUT << FUNCTION_AUX_BORROW_SHIFT),
        );
        FunctionPropsRefMut { data: self }
    }
}

impl Drop for FunctionData {
    fn drop(&mut self) {
        if self.allocation.aux() & FUNCTION_AUX_HAS_ACCESSORS != 0 {
            let addr = self as *const Self as usize;
            let removed = FUNCTION_ACCESSORS
                .try_with(|map| map.borrow_mut().remove(&addr))
                .ok()
                .flatten();
            // Drop values after releasing the thread-local borrow so nested drops
            // can safely re-enter `FUNCTION_ACCESSORS`.
            drop(removed);
        }
        unsafe {
            match self.body_tag() {
                FUNCTION_BODY_DYN => std::mem::ManuallyDrop::drop(&mut self.body.dyn_fn),
                FUNCTION_BODY_AOT => std::mem::ManuallyDrop::drop(&mut self.body.aot),
                FUNCTION_BODY_BUMP => std::mem::ManuallyDrop::drop(&mut self.body.bump),
                FUNCTION_BODY_BOUND => {
                    let (target, this_arg) = *self.body.bound;
                    drop(Value::Imm(target));
                    drop(Value::Imm(this_arg));
                }
                _ => unreachable!("invalid FunctionBody tag"),
            }
        }
    }
}

/// A callable JS function: interned page-local handle, or host `Rc`.
///
/// Interned `Clone` copies a `u32` handle (plus a cached payload pointer)
/// and takes one page-arena slot count; `Drop` releases it.
/// It does not `Rc::clone` the closure / props / allocation. Host clones
/// clone one `Rc<FunctionData>`.
pub struct JsFunction {
    repr: JsFunctionRepr,
}

enum JsFunctionRepr {
    Interned {
        handle: u32,
        epoch: u32,
        ptr: *const FunctionData,
        _thread: PhantomData<Rc<()>>,
    },
    Host(Rc<FunctionData>),
}

pub(crate) enum WeakJsFunction {
    Interned {
        handle: u32,
        epoch: u32,
        generation: u32,
    },
    Host(Weak<FunctionData>),
}

impl FunctionData {
    #[inline]
    pub fn new(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Self {
        Self::from_erased(Box::new(f))
    }

    /// Construct the common JS function object after erasing the concrete
    /// Rust closure type. Host / DOM / adapter sites still go through this path;
    /// AOT `CreateClosure` uses [`Self::from_aot`] instead.
    #[inline(never)]
    fn from_erased(inner: Box<dyn HostFn>) -> Self {
        Self::finish(FunctionBody::Dyn(inner))
    }

    /// Build a page-local function whose body is an AOT factory + captures.
    ///
    /// No `Box<dyn Fn>`: the factory is a thin fn pointer and captures live in
    /// one owned map borrowed on each call.
    #[inline(never)]
    pub fn from_aot(factory: AotFactory, mut captures: AotCaptureMap) -> Self {
        captures.shrink_to_fit();
        Self::finish(FunctionBody::Aot { factory, captures })
    }

    pub fn from_bump(cell: Rc<Cell<Option<f64>>>, addend: f64) -> Self {
        Self::finish(FunctionBody::Bump { cell, addend })
    }

    #[inline(never)]
    fn finish(body: FunctionBody) -> Self {
        let captures_ref = match &body {
            FunctionBody::Dyn(_) | FunctionBody::Bump { .. } | FunctionBody::Bound { .. } => None,
            FunctionBody::Aot { captures, .. } => Some(captures),
        };
        let props = PropertyMap::new();
        // Ordinary JavaScript function objects own a prototype object. The
        // compiler uses these Values for function declarations/constructors;
        // Libraries install methods on constructor prototypes before
        // constructing instances.
        //
        // Neither the object nor its key is stored yet: most functions
        // (methods, callbacks, arrows compiled as ordinary functions) never
        // touch either, and an eager object per function, then an eager
        // one-slot property buffer per function, were among the largest
        // allocation sites of a Code-OSS boot. While
        // `FUNCTION_AUX_PROTOTYPE_PENDING` is set the function owns a virtual
        // `prototype` that is logically its first own key:
        // - `props` holds no `prototype` key only while it holds no key at
        //   all; [`Self::reserve_prototype_slot`] stores the placeholder
        //   before the first other key, so own-key order is the eager order;
        // - the first read creates the object ([`Self::materialize_prototype`]);
        // - a write or delete of `prototype` clears the flag.
        let allocation = HeapAllocation::new(
            HeapKind::Function,
            function_heap_bytes(&props, captures_ref),
        );
        let (body_tag, payload) = match body {
            FunctionBody::Dyn(inner) => (
                FUNCTION_BODY_DYN,
                FunctionBodyPayload {
                    dyn_fn: std::mem::ManuallyDrop::new(inner),
                },
            ),
            FunctionBody::Aot { factory, captures } => (
                FUNCTION_BODY_AOT,
                FunctionBodyPayload {
                    aot: std::mem::ManuallyDrop::new((factory, captures)),
                },
            ),
            FunctionBody::Bump { cell, addend } => (
                FUNCTION_BODY_BUMP,
                FunctionBodyPayload {
                    bump: std::mem::ManuallyDrop::new((cell, addend)),
                },
            ),
            FunctionBody::Bound { target, this_arg } => (
                FUNCTION_BODY_BOUND,
                FunctionBodyPayload {
                    bound: std::mem::ManuallyDrop::new((target, this_arg)),
                },
            ),
        };
        allocation.set_aux(FUNCTION_AUX_PROTOTYPE_PENDING | (body_tag << FUNCTION_AUX_BODY_SHIFT));
        Self {
            body: payload,
            props: std::cell::UnsafeCell::new(props),
            allocation,
        }
    }

    #[inline]
    fn prototype_pending(&self) -> bool {
        self.allocation.aux() & FUNCTION_AUX_PROTOTYPE_PENDING != 0
    }

    #[inline]
    fn clear_prototype_pending(&self) {
        let aux = self.allocation.aux();
        if aux & FUNCTION_AUX_PROTOTYPE_PENDING != 0 {
            self.allocation
                .set_aux(aux & !FUNCTION_AUX_PROTOTYPE_PENDING);
        }
    }

    /// Replace the placeholder `prototype` with the object an eager
    /// construction would have made (an empty ordinary object inheriting
    /// `Object.prototype`, no `constructor`).
    #[cold]
    #[inline(never)]
    fn materialize_prototype(&self) {
        if !self.prototype_pending() {
            return;
        }
        self.clear_prototype_pending();
        let prototype = Value::function_prototype();
        let mut props = self.borrow_props_mut();
        // Replaces the placeholder in place when one was reserved; otherwise
        // the map is empty and `prototype` becomes its first key.
        props.insert(JsString::intern("prototype"), prototype);
        self.allocation
            .set_bytes(function_heap_bytes(&props, self.captures_for_heap()));
    }

    /// A pending `prototype` that is not stored yet (the map holds no key).
    #[inline]
    fn prototype_is_virtual(&self, props: &PropertyMap) -> bool {
        self.prototype_pending() && !props.contains_key("prototype")
    }

    /// Store the pending `prototype` placeholder before the first other key
    /// so the own-key order stays `prototype`-first.
    #[inline]
    fn reserve_prototype_slot(&self, props: &mut PropertyMap) {
        if self.prototype_is_virtual(props) {
            props.insert(JsString::intern("prototype"), Value::Undefined);
        }
    }

    #[inline]
    fn has_accessors(&self) -> bool {
        self.allocation.aux() & FUNCTION_AUX_HAS_ACCESSORS != 0
    }

    /// The `(getter, setter)` pair of an accessor property (each may be
    /// `Undefined`).
    pub fn accessor(&self, key: &str) -> Option<(Value, Value)> {
        if !self.has_accessors() {
            return None;
        }
        let addr = self as *const Self as usize;
        FUNCTION_ACCESSORS.with(|table| {
            table
                .borrow()
                .get(&addr)
                .and_then(|accessors| accessors.get(key).cloned())
        })
    }

    /// Install (or update one side of) an accessor property, replacing a
    /// data property of the same name.
    pub fn define_accessor(&self, key: &str, getter: Option<Value>, setter: Option<Value>) {
        self.delete_property(key);
        let addr = self as *const Self as usize;
        let replaced = FUNCTION_ACCESSORS.with(|table| {
            let mut table = table.borrow_mut();
            let accessors = table.entry(addr).or_default();
            let entry = accessors
                .entry(key.to_string())
                .or_insert((Value::Undefined, Value::Undefined));
            let old_getter = getter.map(|getter| std::mem::replace(&mut entry.0, getter));
            let old_setter = setter.map(|setter| std::mem::replace(&mut entry.1, setter));
            (old_getter, old_setter)
        });
        self.allocation
            .set_aux(self.allocation.aux() | FUNCTION_AUX_HAS_ACCESSORS);
        // Replaced values drop after releasing the thread-local borrow.
        drop(replaced);
    }

    /// Drop an accessor property (a data definition replaces it).
    pub fn remove_accessor(&self, key: &str) -> bool {
        if !self.has_accessors() {
            return false;
        }
        let addr = self as *const Self as usize;
        let (removed, now_empty) = FUNCTION_ACCESSORS.with(|table| {
            let mut table = table.borrow_mut();
            let removed = table
                .get_mut(&addr)
                .and_then(|accessors| accessors.remove(key));
            let now_empty = table.get(&addr).is_some_and(HashMap::is_empty);
            if now_empty {
                table.remove(&addr);
            }
            (removed, now_empty)
        });
        if now_empty {
            self.allocation
                .set_aux(self.allocation.aux() & !FUNCTION_AUX_HAS_ACCESSORS);
        }
        let had = removed.is_some();
        drop(removed);
        had
    }

    pub fn call(&self, this: Value, args: Vec<Value>) -> Value {
        match self.body_ref() {
            FunctionBodyRef::Dyn(inner) => inner.invoke(this, args),
            FunctionBodyRef::Aot { factory, captures } => factory(this, &args, captures),
            FunctionBodyRef::Bump { cell, addend } => bump_number(cell, addend),
            FunctionBodyRef::Bound { target, this_arg } => {
                target.clone_value().call(this_arg.clone_value(), args)
            }
        }
    }

    /// Invoke without allocating an argument vector. Host closures still
    /// collect a `Vec`; AOT factories receive the slice directly.
    pub fn call_slice(&self, this: Value, args: &[Value]) -> Value {
        match self.body_ref() {
            FunctionBodyRef::Dyn(inner) => inner.invoke(this, args.to_vec()),
            FunctionBodyRef::Aot { factory, captures } => factory(this, args, captures),
            FunctionBodyRef::Bump { cell, addend } => bump_number(cell, addend),
            FunctionBodyRef::Bound { target, this_arg } => target
                .clone_value()
                .call_slice(this_arg.clone_value(), args),
        }
    }

    pub fn get_property(&self, key: &str) -> Value {
        if key == "prototype" && self.prototype_pending() {
            self.materialize_prototype();
        }
        if let Some(value) = self.borrow_props().get(key) {
            return value;
        }
        if matches!(key, "name" | "length")
            && let FunctionBodyRef::Aot { factory, .. } = self.body_ref()
            && let Some((name, length, _)) = aot_function_meta(factory)
        {
            return if key == "name" {
                Value::string(name)
            } else {
                Value::Number(length as f64)
            };
        }
        Value::Undefined
    }

    /// Ordinary (constructor-capable) AOT function without a `prototype` yet.
    fn wants_lazy_prototype(&self) -> bool {
        !self.prototype_pending()
            && !self.borrow_props().contains_key("prototype")
            && matches!(self.body_ref(), FunctionBodyRef::Aot { factory, .. }
                if aot_function_meta(factory).is_some_and(|(_, _, constructor)| constructor))
    }

    pub fn has_own_property(&self, key: &str) -> bool {
        (key == "prototype" && self.prototype_pending())
            || self.borrow_props().contains_key(key)
            || self.accessor(key).is_some()
            || (matches!(key, "name" | "length")
                && matches!(self.body_ref(), FunctionBodyRef::Aot { factory, .. } if aot_function_meta(factory).is_some()))
    }

    /// Ordinary `function` (not arrow / method / host): `super(...)` from a
    /// derived class runs its body on the instance.
    pub(crate) fn is_ordinary_constructor(&self) -> bool {
        match self.body_ref() {
            FunctionBodyRef::Aot { factory, .. } => {
                aot_function_meta(factory).is_some_and(|(_, _, constructor)| constructor)
            }
            _ => self
                .borrow_props()
                .get(crate::class::FUNCTION_CONSTRUCTOR_MARKER)
                .is_some_and(|v| v.to_bool()),
        }
    }

    pub fn keys(&self) -> Vec<String> {
        // `name` / `length` are non-enumerable on functions.
        let props = self.borrow_props();
        // A virtual `prototype` is the only own key (see `finish`).
        if self.prototype_is_virtual(&props) {
            return vec!["prototype".to_string()];
        }
        props
            .keys()
            .filter(|&key| {
                !matches!(
                    key,
                    "name" | "length" | crate::class::FUNCTION_CONSTRUCTOR_MARKER
                )
            })
            .map(str::to_string)
            .collect()
    }

    /// True when props have not spilled to HashMap (empty or ≤INLINE_CAP inline).
    #[cfg(test)]
    pub(crate) fn props_is_compact(&self) -> bool {
        self.borrow_props().is_compact()
    }

    pub fn set_property(&self, key: &str, value: Value) {
        note_event_surface_key(key);
        let mut props = self.borrow_props_mut();
        if key == "prototype" {
            // Replaces a reserved placeholder in place, or becomes the first
            // key of the still-empty map: the eager position either way.
            self.clear_prototype_pending();
        } else {
            self.reserve_prototype_slot(&mut props);
        }
        props.insert(JsString::intern(key), value);
        self.allocation
            .set_bytes(function_heap_bytes(&props, self.captures_for_heap()));
    }

    pub fn delete_property(&self, key: &str) {
        note_event_surface_key(key);
        if key == "prototype" {
            self.clear_prototype_pending();
        }
        let mut props = self.borrow_props_mut();
        props.remove(key);
        self.allocation
            .set_bytes(function_heap_bytes(&props, self.captures_for_heap()));
    }

    #[inline]
    fn captures_for_heap(&self) -> Option<&AotCaptureMap> {
        match self.body_ref() {
            FunctionBodyRef::Dyn(_)
            | FunctionBodyRef::Bump { .. }
            | FunctionBodyRef::Bound { .. } => None,
            FunctionBodyRef::Aot { captures, .. } => Some(captures),
        }
    }

    pub fn identity(&self) -> usize {
        self as *const FunctionData as usize
    }

    #[inline]
    pub(crate) fn heap_allocation(&self) -> &HeapAllocation {
        &self.allocation
    }
}

impl Drop for JsFunction {
    #[inline]
    fn drop(&mut self) {
        if let JsFunctionRepr::Interned { handle, epoch, .. } = self.repr
            && epoch == crate::page_arena::current_epoch()
        {
            crate::page_arena::release(crate::page_arena::SlotKind::Function, handle);
        }
    }
}

impl Clone for JsFunction {
    fn clone(&self) -> Self {
        match self.repr {
            JsFunctionRepr::Interned {
                handle,
                epoch,
                ptr,
                _thread,
            } => {
                if epoch == crate::page_arena::current_epoch() {
                    crate::page_arena::retain(crate::page_arena::SlotKind::Function, handle);
                }
                Self {
                    repr: JsFunctionRepr::Interned {
                        handle,
                        epoch,
                        ptr,
                        _thread,
                    },
                }
            }
            JsFunctionRepr::Host(ref rc) => Self {
                repr: JsFunctionRepr::Host(Rc::clone(rc)),
            },
        }
    }
}

thread_local! {
    /// AOT code entries recorded on host wrappers (`set_code_entry`), keyed by
    /// the address of their `FunctionData`.
    static HOST_CODE_ENTRIES: RefCell<crate::fast_hash::FastMap<usize, usize>> =
        RefCell::new(crate::fast_hash::FastMap::default());
}

fn host_code_entry(addr: usize) -> Option<usize> {
    HOST_CODE_ENTRIES
        .try_with(|entries| entries.borrow().get(&addr).copied())
        .ok()
        .flatten()
}

fn set_host_code_entry(addr: usize, entry: usize) {
    HOST_CODE_ENTRIES.with(|entries| {
        entries.borrow_mut().insert(addr, entry);
    });
}

impl JsFunction {
    pub fn aot_factory_address(&self) -> Option<usize> {
        match self.data().body_ref() {
            FunctionBodyRef::Aot { factory, .. } => Some(factory as usize),
            _ => host_code_entry(std::ptr::from_ref(self.data()) as usize),
        }
    }

    /// Install the own `name` / `length` (SetFunctionName / SetFunctionLength).
    /// They stay non-writable, non-enumerable and configurable.
    pub fn set_name_and_length(&self, name: &'static str, length: u32) {
        let function = self.as_value();
        for (key, value) in [
            ("name", Value::string(name)),
            ("length", Value::Number(f64::from(length))),
        ] {
            crate::class::define_property(
                &function,
                key,
                &Value::object(HashMap::from([
                    ("value".into(), value),
                    ("writable".into(), Value::Bool(false)),
                    ("enumerable".into(), Value::Bool(false)),
                    ("configurable".into(), Value::Bool(true)),
                ])),
            );
        }
    }

    /// Record the compiled code entry a host wrapper forwards to.
    pub fn set_code_entry(&self, entry: usize) {
        set_host_code_entry(std::ptr::from_ref(self.data()) as usize, entry);
    }

    #[inline]
    pub fn new(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Self {
        Self::from_host(Rc::new(FunctionData::new(f)))
    }

    pub(crate) fn from_interned(handle: u32, epoch: u32, ptr: *const FunctionData) -> Self {
        Self {
            repr: JsFunctionRepr::Interned {
                handle,
                epoch,
                ptr,
                _thread: PhantomData,
            },
        }
    }

    pub(crate) fn from_host(data: Rc<FunctionData>) -> Self {
        Self {
            repr: JsFunctionRepr::Host(data),
        }
    }

    /// Restore an interned `Imm` handle or a host `Value::Function`.
    pub(crate) fn as_value(&self) -> Value {
        match self.repr {
            JsFunctionRepr::Interned { handle, epoch, .. } => {
                if epoch != crate::page_arena::current_epoch() {
                    return Value::Undefined;
                }
                crate::page_arena::retain(crate::page_arena::SlotKind::Function, handle);
                Value::Imm(Immediate::from_function_handle(handle))
            }
            JsFunctionRepr::Host(ref rc) => Value::Function(Rc::clone(rc)),
        }
    }

    /// Resolve payload without holding the page-arena `RefCell`. Interned
    /// handles use the cached slot pointer (epoch-checked). Nested
    /// `Value::function` allocation would otherwise `BorrowMutError`.
    fn data(&self) -> &FunctionData {
        match self.repr {
            JsFunctionRepr::Interned { epoch, ptr, .. } => {
                if epoch != crate::page_arena::current_epoch() || ptr.is_null() {
                    panic!("page function handle used after reset_bridge");
                }
                // Safety: `ptr` names a `FunctionData` in the current page
                // function slab. `reset` bumps the epoch before dropping
                // those slots. Callers must not hold the reference across a
                // page reset.
                unsafe { &*ptr }
            }
            JsFunctionRepr::Host(ref rc) => rc,
        }
    }

    pub fn call(&self, this: Value, args: Vec<Value>) -> Value {
        self.data().call(this, args)
    }

    #[inline]
    pub(crate) fn heap_allocation(&self) -> &HeapAllocation {
        self.data().heap_allocation()
    }

    pub fn call_slice(&self, this: Value, args: &[Value]) -> Value {
        self.data().call_slice(this, args)
    }

    /// Read a property of the function object (Undefined when absent).
    pub fn get_property(&self, key: &str) -> Value {
        self.data().get_property(key)
    }

    pub fn has_own_property(&self, key: &str) -> bool {
        self.data().has_own_property(key)
    }

    pub fn accessor(&self, key: &str) -> Option<(Value, Value)> {
        self.data().accessor(key)
    }

    pub fn define_accessor(&self, key: &str, getter: Option<Value>, setter: Option<Value>) {
        self.data().define_accessor(key, getter, setter)
    }

    pub fn remove_accessor(&self, key: &str) -> bool {
        self.data().remove_accessor(key)
    }

    /// Own property names installed on this function object.
    pub fn keys(&self) -> Vec<String> {
        self.data().keys()
    }

    /// Assign a property on the function object.
    pub fn set_property(&self, key: &str, value: Value) {
        self.data().set_property(key, value)
    }

    pub fn delete_property(&self, key: &str) {
        self.data().delete_property(key)
    }

    /// A stable identity address for this function value (clones of the same
    /// `JsFunction` share it) — used for identity-keyed collections (JS Map).
    /// Interned functions use index + generation; see [`JsObjectRef::identity`].
    pub fn identity(&self) -> usize {
        if let JsFunctionRepr::Interned { handle, .. } = self.repr
            && let Some(word) =
                crate::page_arena::identity_word(crate::page_arena::SlotKind::Function, handle)
        {
            return word;
        }
        self.data().identity()
    }

    /// Function identity: two interned handles name the same slot, or two
    /// host functions share the same `FunctionData` allocation.
    pub fn ptr_eq(&self, other: &JsFunction) -> bool {
        match (&self.repr, &other.repr) {
            (
                JsFunctionRepr::Interned {
                    handle: a,
                    epoch: ea,
                    ..
                },
                JsFunctionRepr::Interned {
                    handle: b,
                    epoch: eb,
                    ..
                },
            ) => a == b && ea == eb,
            (JsFunctionRepr::Host(a), JsFunctionRepr::Host(b)) => Rc::ptr_eq(a, b),
            _ => std::ptr::eq(self.data(), other.data()),
        }
    }

    #[cfg(test)]
    pub(crate) fn interned_handle(&self) -> Option<u32> {
        match self.repr {
            JsFunctionRepr::Interned { handle, .. } => Some(handle),
            JsFunctionRepr::Host(_) => None,
        }
    }

    /// Strong count of the host `Rc<FunctionData>`, when this is not interned.
    #[cfg(test)]
    pub(crate) fn host_strong_count(&self) -> Option<usize> {
        match &self.repr {
            JsFunctionRepr::Host(rc) => Some(Rc::strong_count(rc)),
            JsFunctionRepr::Interned { .. } => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn props_is_compact(&self) -> bool {
        self.data().props_is_compact()
    }

    pub(crate) fn downgrade(&self) -> WeakJsFunction {
        match self.repr {
            JsFunctionRepr::Interned { handle, epoch, .. } => WeakJsFunction::Interned {
                handle,
                epoch,
                generation: crate::page_arena::generation(
                    crate::page_arena::SlotKind::Function,
                    handle,
                )
                .unwrap_or(u32::MAX),
            },
            JsFunctionRepr::Host(ref rc) => WeakJsFunction::Host(Rc::downgrade(rc)),
        }
    }
}

impl WeakJsFunction {
    pub(crate) fn upgrade_value(&self) -> Option<Value> {
        match self {
            WeakJsFunction::Interned {
                handle,
                epoch,
                generation,
            } => crate::page_arena::upgrade_function(*handle, *epoch, *generation)
                .map(|function| function.as_value()),
            WeakJsFunction::Host(weak) => weak.upgrade().map(Value::Function),
        }
    }
}

impl fmt::Debug for JsFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[Function]")
    }
}

impl fmt::Debug for FunctionData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[Function]")
    }
}

// ── Type coercion ──────────────────────────────────────────────────────

fn dom_shape_method_key(key: &str) -> bool {
    matches!(
        key,
        "appendChild"
            | "insertBefore"
            | "removeChild"
            | "replaceChild"
            | "replaceChildren"
            | "cloneNode"
            | "matches"
            | "webkitMatchesSelector"
            | "querySelector"
            | "querySelectorAll"
            | "getAttribute"
            | "setAttribute"
            | "hasAttribute"
            | "createElement"
            | "createElementNS"
            | "createTextNode"
            | "push"
            | "__proto__"
            // The detach fast path caches a negative scan of DOM prototype
            // chains. Authored lifecycle state on any shared/custom
            // prototype must invalidate that proof before the next removal.
            | "__w3cos_custom_element_upgraded"
            | "disconnectedCallback"
    )
}

fn dom_shape_data_key(key: &str) -> bool {
    matches!(key, "id" | "className" | "textContent")
}

fn dom_shape_accessor_key(key: &str) -> bool {
    key.strip_prefix("__w3cos_getter_")
        .or_else(|| key.strip_prefix("__w3cos_setter_"))
        .is_some_and(|name| dom_shape_method_key(name) || dom_shape_data_key(name))
}

/// True when writing or deleting `key` can change a cached DOM shape proof.
pub(crate) fn dom_shape_observes_key(key: &str) -> bool {
    dom_shape_method_key(key) || dom_shape_data_key(key) || dom_shape_accessor_key(key)
}

impl Value {
    /// Stable identity hash with ECMAScript `Object.is` semantics.
    ///
    /// Heap values use reference identity, while primitives use their value.
    /// This is suitable for framework hook dependency comparison.
    pub fn identity_hash(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        if let Some(id) = crate::intrinsics::dom_node_id(self) {
            9_u8.hash(&mut hasher);
            id.hash(&mut hasher);
            if let Some(generation) = crate::intrinsics::dom_generation() {
                generation.hash(&mut hasher);
            }
            return hasher.finish();
        }
        if let Some(value) = crate::bigint::get(self) {
            8_u8.hash(&mut hasher);
            value.to_string().hash(&mut hasher);
            return hasher.finish();
        }
        match self.unpack() {
            ValueUnpack::Undefined => 0_u8.hash(&mut hasher),
            ValueUnpack::Null => 1_u8.hash(&mut hasher),
            ValueUnpack::Bool(value) => {
                2_u8.hash(&mut hasher);
                value.hash(&mut hasher);
            }
            ValueUnpack::Number(value) => {
                3_u8.hash(&mut hasher);
                if value.is_nan() {
                    u64::MAX.hash(&mut hasher);
                } else {
                    value.to_bits().hash(&mut hasher);
                }
            }
            ValueUnpack::String(value) => {
                4_u8.hash(&mut hasher);
                value.hash(&mut hasher);
            }
            ValueUnpack::Array(value) => {
                5_u8.hash(&mut hasher);
                value.identity().hash(&mut hasher);
                if let Some(generation) = crate::intrinsics::dom_generation() {
                    generation.hash(&mut hasher);
                }
            }
            ValueUnpack::Object(value) => {
                6_u8.hash(&mut hasher);
                value.identity().hash(&mut hasher);
                if let Some(generation) = crate::intrinsics::dom_generation() {
                    generation.hash(&mut hasher);
                }
            }
            ValueUnpack::Function(value) => {
                7_u8.hash(&mut hasher);
                value.identity().hash(&mut hasher);
                if let Some(generation) = crate::intrinsics::dom_generation() {
                    generation.hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    }

    /// ECMAScript `typeof` operator.
    pub fn type_of(&self) -> &'static str {
        if self.live_dom_node().is_some() {
            return "object";
        }
        if crate::bigint::get(self).is_some() {
            return "bigint";
        }
        match self.unpack() {
            ValueUnpack::Undefined => "undefined",
            ValueUnpack::Null => "object",
            ValueUnpack::Bool(_) => "boolean",
            ValueUnpack::Number(_) => "number",
            ValueUnpack::String(value) if value.starts_with("__w3cos_symbol_") => "symbol",
            ValueUnpack::String(_) => "string",
            ValueUnpack::Object(object) if object.borrow().call_slot().is_some() => "function",
            ValueUnpack::Array(_) | ValueUnpack::Object(_) => "object",
            ValueUnpack::Function(_) => "function",
        }
    }

    /// ECMAScript `ToBoolean`.
    pub fn to_bool(&self) -> bool {
        if self.live_dom_node().is_some() {
            return true;
        }
        if let Some(zero) = crate::bigint::is_zero(self) {
            return !zero;
        }
        match self.unpack() {
            ValueUnpack::Undefined | ValueUnpack::Null => false,
            ValueUnpack::Bool(b) => b,
            ValueUnpack::Number(n) => n != 0.0 && !n.is_nan(),
            ValueUnpack::String(s) => !s.is_empty(),
            ValueUnpack::Array(_) | ValueUnpack::Object(_) | ValueUnpack::Function(_) => true,
        }
    }

    /// ECMAScript `ToNumber`.
    pub fn to_number(&self) -> f64 {
        if self.live_dom_node().is_some() {
            return f64::NAN;
        }
        if let Some(value) = crate::bigint::get(self) {
            return value.to_string().parse().unwrap_or_else(|_| {
                if value.sign() == num_bigint::Sign::Minus {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                }
            });
        }
        match self.unpack() {
            ValueUnpack::Undefined => f64::NAN,
            ValueUnpack::Null => 0.0,
            ValueUnpack::Bool(b) => {
                if b {
                    1.0
                } else {
                    0.0
                }
            }
            ValueUnpack::Number(n) => n,
            ValueUnpack::String(s) => s.parse::<f64>().unwrap_or(f64::NAN),
            ValueUnpack::Object(_) => {
                crate::builtins::string_wrapper_data(self).map_or(f64::NAN, |data| data.to_number())
            }
            _ => f64::NAN,
        }
    }

    /// ECMAScript `ToString`.
    pub fn to_js_string(&self) -> String {
        if self.live_dom_node().is_some() {
            return "[object Object]".into();
        }
        if let Some(value) = crate::bigint::get(self) {
            return value.to_string();
        }
        match self.unpack() {
            ValueUnpack::Undefined => "undefined".into(),
            ValueUnpack::Null => "null".into(),
            ValueUnpack::Bool(b) => b.to_string(),
            ValueUnpack::Number(n) => {
                if n.is_nan() {
                    "NaN".into()
                } else if n.is_infinite() {
                    if n > 0.0 {
                        "Infinity".into()
                    } else {
                        "-Infinity".into()
                    }
                } else if n == 0.0 {
                    "0".into()
                } else if n.fract() == 0.0 && n.abs() < i64::MAX as f64 {
                    format!("{}", n as i64)
                } else {
                    format!("{}", n)
                }
            }
            ValueUnpack::String(s) => s.as_str().to_string(),
            ValueUnpack::Array(arr) => {
                // A typed array with an installed prototype (Buffer) uses
                // that prototype's toString.
                if let Some(to_string) =
                    crate::binary::typed_array_prototype_property(self, "toString")
                    && to_string.is_callable()
                    && let Some(value) = to_string.call(self.clone(), vec![]).as_js_string()
                {
                    return value.as_str().to_string();
                }
                let elems: Vec<String> = arr
                    .borrow()
                    .iter()
                    .map(|value| {
                        if is_array_hole(&value) || value.is_nullish() {
                            String::new()
                        } else {
                            value.to_js_string()
                        }
                    })
                    .collect();
                elems.join(",")
            }
            ValueUnpack::Object(_) => {
                let to_string = self.get_property("toString");
                if to_string.is_callable() {
                    if let Some(value) = to_string.call(self.clone(), vec![]).as_js_string() {
                        return value.as_str().to_string();
                    }
                }
                "[object Object]".into()
            }
            ValueUnpack::Function(function) => {
                let to_string = function.get_property("toString");
                if to_string.is_function() || to_string.is_object() || to_string.is_callable() {
                    if let Some(value) = to_string.call(self.clone(), vec![]).as_js_string() {
                        return value.as_str().to_string();
                    }
                }
                "function() { [native code] }".into()
            }
        }
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, Value::Imm(imm) if imm.is_undefined())
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Imm(imm) if imm.is_null())
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Imm(imm) if imm.is_undefined() || imm.is_null())
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Value::Imm(imm) if imm.is_number())
    }
    pub fn is_string(&self) -> bool {
        match self {
            Value::String(_) => true,
            Value::Imm(imm) => imm.is_interned_string(),
            _ => false,
        }
    }
    pub fn is_bool(&self) -> bool {
        matches!(self, Value::Imm(imm) if imm.is_bool())
    }
    pub fn is_object(&self) -> bool {
        (self.live_dom_node().is_some() || self.object_ref_raw().is_some())
            && crate::bigint::get(self).is_none()
    }
    pub fn is_array(&self) -> bool {
        self.as_array().is_some()
    }
    pub fn is_function(&self) -> bool {
        self.as_function().is_some()
    }
    /// `Function.prototype.{call,apply,bind}` receivers: bare functions, and
    /// callable objects (native builtins, classes) that don't shadow `key`.
    fn is_function_like_for(&self, key: &str) -> bool {
        self.is_function() || (self.is_callable() && self.get_property(key).is_undefined())
    }

    pub fn is_callable(&self) -> bool {
        if self.live_dom_node().is_some() {
            return false;
        }
        self.as_function().is_some()
            || self
                .object_ref_raw()
                .is_some_and(|object| object.borrow().call_slot().is_some())
    }

    /// ECMAScript `ToInt32`.
    pub fn to_i32(&self) -> i32 {
        let n = self.to_number();
        if n.is_nan() || n.is_infinite() || n == 0.0 {
            return 0;
        }
        let i = n.trunc() as i64;
        (i % (1i64 << 32)) as i32
    }

    /// ECMAScript `ToUint32`.
    pub fn to_u32(&self) -> u32 {
        self.to_i32() as u32
    }

    /// ECMAScript `in` operator: `key in obj`.
    pub fn js_in(&self, obj: &Value) -> Value {
        let key = self.to_js_string();
        if let Some(o) = obj.as_object() {
            return Value::Bool(o.borrow().has(&key));
        }
        if let Some(function) = obj.as_function() {
            return Value::Bool(
                function.has_own_property(&key) || crate::builtins::function_prototype_has(&key),
            );
        }
        if let Some(arr) = obj.as_array() {
            return if key == "length" {
                Value::Bool(true)
            } else if let Ok(idx) = key.parse::<usize>() {
                Value::Bool(
                    arr.borrow()
                        .get(idx)
                        .is_some_and(|value| !is_array_hole(&value)),
                )
            } else {
                Value::Bool(false)
            };
        }
        Value::Bool(false)
    }

    pub fn get_property_completion(&self, key: &str) -> crate::Completion {
        crate::catch_js(|| self.get_property(key))
    }

    /// Property access: `obj[key]` or `obj.key`.
    pub fn get_property(&self, key: &str) -> Value {
        if let Some(value) = fast_known_collection_key(self, key) {
            return value;
        }
        self.get_property_with_receiver(key, self)
    }

    /// Read an object/proxy property while preserving the caller's receiver.
    /// Used by the DOM bridge when lookup starts on a prototype.
    pub fn get_property_with_receiver(&self, key: &str, receiver: &Value) -> Value {
        if let Some(node) = self.live_dom_node() {
            if let Some(value) = crate::intrinsics::dom_get(node, key) {
                return value;
            }
        }
        if let Some(o) = self.as_object() {
            // A get trap is user code and may mutate or redefine the receiver.
            // Preserve the existing target snapshot but release the RefCell
            // before invoking the trap. Its result (including undefined) is
            // authoritative; a Proxy must not run an additional target getter.
            let proxy_get = {
                let object = o.borrow();
                object.proxy_handler().and_then(|handler| {
                    handler.get.as_ref().map(|trap| {
                        (
                            Rc::clone(trap),
                            handler.live_target,
                            if handler.live_target {
                                Value::Undefined
                            } else {
                                object.target_value()
                            },
                        )
                    })
                })
            };
            if let Some((trap, live, target)) = proxy_get {
                if live {
                    return trap(self, key, receiver);
                }
                return trap(&target, key, receiver);
            }
            let getter = {
                let object = o.borrow();
                let value = object.get_direct(key);
                if !value.is_undefined() || !object.may_have_getter_properties() {
                    return value;
                }
                // Preserve aot-port's accessor resolution, including setters
                // and prototype shadowing. Invoke after releasing the borrow,
                // without an argument Vec when the host closure is slice-aware.
                object.chain_getter(key)
            };
            return match getter {
                Some(getter) if getter.is_callable() => getter.call_slice(receiver.clone(), &[]),
                _ => Value::Undefined,
            };
        }
        if let Some(arr) = self.as_array() {
            if let Some(value) = crate::binary::typed_array_prototype_property(self, key) {
                return value;
            }
            if let Some(value) = crate::binary::typed_array_property(self, key) {
                return value;
            }
            return if let Ok(idx) = key.parse::<usize>() {
                arr.borrow()
                    .get(idx)
                    .map(array_slot_value)
                    .unwrap_or(Value::Undefined)
            } else if key == "length" {
                Value::Number(arr.borrow().len() as f64)
            } else {
                crate::array_value()
                    .get_property("prototype")
                    .get_property(key)
            };
        }
        match self {
            _ if self.is_string() => {
                let s = self.as_js_string().expect("string");
                if let Ok(idx) = key.parse::<usize>() {
                    utf16_unit_at(&s, idx)
                        .and_then(|unit| String::from_utf16(&[unit]).ok())
                        .map(Value::from)
                        .unwrap_or(Value::Undefined)
                } else if key == "length" {
                    Value::Number(utf16_len(&s) as f64)
                } else {
                    // ToObject(string) inherits String.prototype: `s.startsWith`
                    // and `s?.startsWith(...)` read the method by value.
                    crate::builtins::string_value()
                        .get_property("prototype")
                        .get_property_with_receiver(key, self)
                }
            }
            _ if self.as_number().is_some() || self.as_bool().is_some() => {
                let methods: &[&'static str] = if self.as_bool().is_some() {
                    &["toString", "toLocaleString", "valueOf"]
                } else {
                    crate::number_proto::NUMBER_METHODS
                };
                methods
                    .iter()
                    .find(|name| **name == key)
                    .map(|name| crate::number_proto::primitive_method_value(name))
                    .unwrap_or_else(|| {
                        crate::object_value()
                            .get_property("prototype")
                            .get_property(key)
                    })
            }
            // JS functions are objects: read attached properties.
            _ if self.as_function().is_some() => {
                let function = self.as_function().expect("function");
                if key == "prototype" && function.data().wants_lazy_prototype() {
                    let prototype = Value::function_prototype();
                    crate::builtins::define_builtin(&prototype, "constructor", self.clone());
                    function.set_property("prototype", prototype.clone());
                    return prototype;
                }
                if let Some((getter, _)) = function.accessor(key) {
                    return if getter.is_callable() {
                        getter.call(self.clone(), Vec::new())
                    } else {
                        Value::Undefined
                    };
                }
                let own = function.get_property(key);
                if !own.is_undefined() || function.has_own_property(key) {
                    return own;
                }
                crate::builtins::function_prototype_lookup(key, receiver)
            }
            _ => Value::Undefined,
        }
    }

    /// Property access for a JavaScript member expression.
    ///
    /// Host/runtime code can use [`Value::get_property`] as a total lookup,
    /// while compiled `value.key` / `value[key]` expressions must reject a
    /// nullish receiver per ECMAScript `GetValue` semantics. Optional chaining
    /// performs its nullish guard before calling the total lookup.
    pub fn get_property_checked(&self, key: &str) -> Value {
        if self.is_nullish() {
            let receiver = if self.is_null() { "null" } else { "undefined" };
            crate::throw_value(type_error(&format!(
                "Cannot read properties of {receiver} (reading '{key}')"
            )));
        }
        self.get_property(key)
    }

    /// ECMAScript object-rest copy used by `{ picked, ...rest }`.
    ///
    /// Only own enumerable string properties are copied; the prototype and
    /// excluded bindings are not carried into the result.
    pub fn object_rest(&self, excluded: &[&str]) -> Value {
        let Some(object) = self.as_object() else {
            return Value::object(HashMap::new());
        };
        let object = object.borrow();
        let properties = object
            .keys()
            .into_iter()
            .filter(|key| !excluded.contains(&key.as_str()))
            .map(|key| {
                let value = object.get_direct(&key);
                (key, value)
            })
            .collect();
        Value::object(properties)
    }

    /// Property assignment: `obj[key] = value`.
    ///
    /// Mirrors the `__w3cos_getter_` read convention with a setter one: when
    /// the object has no own data property `key` but a `__w3cos_setter_{key}`
    /// function is reachable through the prototype chain, the setter is
    /// invoked with the object as receiver instead of storing directly.
    pub fn try_set_property(&self, key: &str, value: Value) -> bool {
        crate::intrinsics::bump_matches_shape_for_key(key);
        note_event_surface_key(key);
        if dom_shape_method_key(key) || dom_shape_accessor_key(key) {
            crate::intrinsics::bump_dom_shape();
        }
        if let Some(node) = self.live_dom_node()
            && crate::intrinsics::dom_set(node, key, value.clone())
        {
            return true;
        }
        if dom_shape_data_key(key) {
            crate::intrinsics::bump_dom_shape();
        }
        crate::intrinsics::note_watched_prototype_write(self);
        if let Some(o) = self.as_object() {
            // Only canonical array-index keys can be rejected; test the key
            // before the marker lookup.
            if canonical_index_str(key).is_some()
                && o.borrow().get_direct("__w3cosRejectIndexedSet").to_bool()
            {
                return false;
            }
            if o.borrow().own_property_non_writable(key) {
                return false;
            }
            let (has_own, may_have_setter) = {
                let object = o.borrow();
                let has_own = object.properties.contains_key(key);
                (has_own, !has_own && object.chain_may_have_setter())
            };
            if !has_own && may_have_setter {
                let setter_key = format!("__w3cos_setter_{key}");
                let setter = {
                    let object = o.borrow();
                    if object
                        .proxy_handler()
                        .is_some_and(|handler| handler.live_target)
                    {
                        // The setter slot is an own data property. Reading it
                        // through the trap would clone the target and re-enter.
                        object.get_direct(&setter_key)
                    } else {
                        object.get(&setter_key, self)
                    }
                };
                if !setter.is_undefined() {
                    setter.call(self.clone(), vec![value]);
                    return true;
                }
            }
            let proxy_set = {
                let object = o.borrow();
                object.proxy_handler().and_then(|handler| {
                    handler.set.as_ref().map(|trap| {
                        (
                            Rc::clone(trap),
                            handler.live_target,
                            if handler.live_target {
                                Value::Undefined
                            } else {
                                object.target_value()
                            },
                        )
                    })
                })
            };
            if let Some((trap, live, target)) = proxy_set {
                // A Proxy trap is user code and can re-enter the receiver. Do
                // not retain the RefCell borrow while it runs: DOM setters, in
                // particular, may synchronously dispatch events or refresh a
                // stylesheet and read another property from the same element.
                if live {
                    return trap(self, key, value, self);
                }
                return trap(&target, key, value, self);
            }
            o.borrow_mut().set_direct(key, value);
            return true;
        }
        if let Some(arr) = self.as_array() {
            if let Ok(idx) = key.parse::<usize>() {
                if crate::binary::set_typed_array_index(self, idx, value.clone()) {
                    return true;
                }
                let mut a = arr.borrow_mut();
                if idx >= a.len() {
                    a.resize_with(idx + 1, array_hole);
                }
                a.set_value(idx, value);
            } else if key == "length" && crate::binary::typed_array_property(self, key).is_none() {
                set_array_length(&mut arr.borrow_mut(), &value);
            }
            return true;
        }
        match self {
            // JS functions are objects: properties attach to the function
            // value (decorator ids, constructor statics).
            _ if self.as_function().is_some() => {
                let function = self.as_function().expect("function");
                if let Some((_, setter)) = function.accessor(key) {
                    if setter.is_callable() {
                        setter.call(self.clone(), vec![value]);
                    }
                    return true;
                }
                function.set_property(key, value);
                true
            }
            _ => false,
        }
    }

    pub fn set_property(&self, key: &str, value: Value) {
        let _ = self.try_set_property(key, value);
        if key == "length" {
            note_length_write(self);
        }
    }

    /// Delete an own property and return the JavaScript-style success value.
    pub fn delete_property(&self, key: &str) -> Value {
        crate::intrinsics::bump_matches_shape_for_key(key);
        note_event_surface_key(key);
        if dom_shape_observes_key(key) {
            crate::intrinsics::bump_dom_shape();
        }
        crate::intrinsics::note_watched_prototype_write(self);
        let deleted = match self {
            _ if self.as_object().is_some() => {
                self.as_object().expect("object").borrow_mut().delete(key)
            }
            _ if self.as_array().is_some() => {
                let array = self.as_array().expect("array");
                if let Ok(index) = key.parse::<usize>() {
                    array.borrow_mut().set_value(index, array_hole());
                }
                true
            }
            _ if self.as_function().is_some() => {
                self.as_function().expect("function").delete_property(key);
                true
            }
            _ => true,
        };
        if key == "length" {
            note_length_write(self);
        }
        Value::Bool(deleted)
    }
}

// ── Inline caches (see `crate::ic`) ───────────────────────────────────

/// `String.prototype.charCodeAt` with an ASCII-prefix fast path. Keeps
/// aot-port's index handling (NaN means 0, fractional indices truncate).
#[inline]
fn string_char_code_at(string: &crate::JsString, index: Option<&Value>) -> Value {
    Value::Number(string_char_code_at_f64(
        string,
        index.map(Value::to_number).unwrap_or(0.0),
    ))
}

#[inline]
fn string_char_code_at_f64(string: &crate::JsString, index: f64) -> f64 {
    let index = if index.is_nan() { 0.0 } else { index.trunc() };
    if !index.is_finite() || index < 0.0 {
        return f64::NAN;
    }
    let index = index as usize;
    let value = string.as_str();
    let bytes = value.as_bytes();
    // Valid UTF-8 is ASCII exactly when UTF-16 length equals the byte length.
    // `utf16_len` caches that scan, so a `charCodeAt` walk is O(1) per index
    // after the first call instead of re-checking the ASCII prefix each time.
    if utf16_len(string) == bytes.len() {
        return bytes.get(index).copied().map(f64::from).unwrap_or(f64::NAN);
    }
    if index < bytes.len() && index < UTF16_CURSOR_MIN_LEN && bytes[..=index].is_ascii() {
        return f64::from(bytes[index]);
    }
    if value.len() >= UTF16_CURSOR_MIN_LEN {
        return utf16_unit_at(string, index)
            .map(f64::from)
            .unwrap_or(f64::NAN);
    }
    value
        .encode_utf16()
        .nth(index)
        .map(f64::from)
        .unwrap_or(f64::NAN)
}

/// `String.prototype.charAt`. ASCII one-byte results reuse the intern table's
/// per-byte handle, so a scanner does not hash a new string on every step.
fn string_char_at(string: &crate::JsString, index: Option<&Value>) -> Value {
    let index = index.map(Value::to_number).unwrap_or(0.0);
    if !index.is_finite() || index < 0.0 {
        return Value::from(String::new());
    }
    let index = index as usize;
    let value = string.as_str();
    if is_ascii_js_string(string) {
        return Value::from(value.get(index..index + 1).unwrap_or(""));
    }
    if index < value.len() && value.as_bytes()[..=index].is_ascii() {
        return Value::from(&value[index..=index]);
    }
    Value::from(
        value
            .chars()
            .nth(index)
            .map(|character| character.to_string())
            .unwrap_or_default(),
    )
}

fn string_slice(string: &crate::JsString, args: &[Value]) -> Value {
    let value = string.as_str();
    // ASCII: UTF-16 units are bytes, so slice the text directly
    // instead of re-encoding it on every call.
    let ascii = is_ascii_js_string(string);
    let units = if ascii {
        Vec::new()
    } else {
        value.encode_utf16().collect::<Vec<_>>()
    };
    let length = if ascii { value.len() } else { units.len() } as i64;
    let normalize = |argument: Option<&Value>, fallback: i64| {
        let raw = argument
            .map(Value::to_number)
            .filter(|number| number.is_finite())
            .map(|number| number.trunc() as i64)
            .unwrap_or(fallback);
        if raw < 0 {
            (length + raw).max(0) as usize
        } else {
            raw.min(length) as usize
        }
    };
    let start = normalize(args.first(), 0);
    let end = normalize(args.get(1), length).max(start);
    if ascii {
        return Value::from(&value[start..end]);
    }
    Value::from(String::from_utf16_lossy(&units[start..end]))
}

fn string_substring(string: &crate::JsString, args: &[Value]) -> Value {
    let value = string.as_str();
    let ascii = is_ascii_js_string(string);
    let len = if ascii {
        value.len()
    } else {
        value.chars().count()
    };
    let mut start = args.first().map(Value::to_number).unwrap_or(0.0).max(0.0) as usize;
    let mut end = args
        .get(1)
        .map(Value::to_number)
        .unwrap_or(len as f64)
        .max(0.0) as usize;
    start = start.min(len);
    end = end.min(len);
    if start > end {
        std::mem::swap(&mut start, &mut end);
    }
    if ascii {
        return Value::from(&value[start..end]);
    }
    let start = string_index_to_byte(value, start);
    let end = string_index_to_byte(value, end);
    Value::from(value[start..end].to_string())
}

fn string_index_of(string: &crate::JsString, args: &[Value]) -> Value {
    string_index_of_from(
        string,
        &args.first().cloned().unwrap_or_default(),
        args.get(1).map(Value::to_number).unwrap_or(0.0),
    )
}

fn string_index_of_from(string: &crate::JsString, needle: &Value, start: f64) -> Value {
    let value = string.as_str();
    let needle = needle.to_js_string();
    let start = start.max(0.0) as usize;
    let ascii = is_ascii_js_string(string);
    let start_byte = if ascii {
        start.min(value.len())
    } else {
        string_index_to_byte(value, start)
    };
    let index = value
        .get(start_byte..)
        .and_then(|tail| tail.find(&needle).map(|offset| start_byte + offset))
        .map(|byte| {
            if ascii || value.as_bytes()[..byte].is_ascii() {
                byte as f64
            } else {
                value[..byte].chars().count() as f64
            }
        })
        .unwrap_or(-1.0);
    Value::Number(index)
}

fn string_split(string: &crate::JsString, args: &[Value]) -> Value {
    let Some(separator) = args.first() else {
        return Value::array(vec![Value::from(string.clone())]);
    };
    if separator.is_undefined() {
        return Value::array(vec![Value::from(string.clone())]);
    }
    let limit = args
        .get(1)
        .map(|value| value.to_number().max(0.0) as usize)
        .unwrap_or(usize::MAX);
    if let Some(result) = crate::regexp::string_split(string, separator, limit) {
        return result;
    }
    let separator = separator.to_js_string();
    let value = string.as_str();
    let parts: Vec<Value> = if separator.is_empty() {
        value
            .chars()
            .take(limit)
            .map(|ch| Value::from(ch.to_string()))
            .collect()
    } else {
        value
            .split(&separator)
            .take(limit)
            .map(Value::from)
            .collect()
    };
    Value::array(parts)
}

fn string_method_slice(receiver: &Value, key: &str, args: &[Value]) -> Option<Value> {
    let string = receiver.as_js_string()?;
    Some(match key {
        "charCodeAt" => string_char_code_at(&string, args.first()),
        "charAt" => string_char_at(&string, args.first()),
        "slice" => string_slice(&string, args),
        "substring" => string_substring(&string, args),
        "indexOf" => string_index_of(&string, args),
        "split" => string_split(&string, args),
        _ => return None,
    })
}

impl Value {
    #[inline(always)]
    fn ic_with_object_borrowed<R>(
        &self,
        f: impl FnOnce(&crate::JsObject) -> Option<R>,
    ) -> Option<R> {
        match self {
            Value::Object(object) => {
                let guard = object.try_borrow().ok()?;
                f(&guard)
            }
            Value::Imm(imm) => {
                let handle = imm.object_handle()?;
                let ptr = crate::page_arena::object_ptr(handle)?;
                if !crate::page_arena::try_borrow_slot(crate::page_arena::SlotKind::Object, handle)
                {
                    return None;
                }
                let guard = JsObjectGuard::Interned {
                    handle,
                    object: unsafe { &*(*ptr).get() },
                };
                f(&guard)
            }
            _ => None,
        }
    }

    #[inline(always)]
    fn ic_with_object_borrowed_mut<R>(
        &self,
        f: impl FnOnce(&mut crate::JsObject) -> Option<R>,
    ) -> Option<R> {
        match self {
            Value::Object(object) => {
                let mut guard = object.try_borrow_mut().ok()?;
                f(&mut guard)
            }
            Value::Imm(imm) => {
                let handle = imm.object_handle()?;
                let ptr = crate::page_arena::object_ptr(handle)?;
                if !crate::page_arena::try_borrow_mut_slot(
                    crate::page_arena::SlotKind::Object,
                    handle,
                ) {
                    return None;
                }
                let mut guard = JsObjectGuardMut::Interned {
                    handle,
                    object: unsafe { &mut *(*ptr).get() },
                };
                f(&mut guard)
            }
            _ => None,
        }
    }

    #[inline(always)]
    fn ic_get_hit(&self, ic: &crate::ic::PropIc) -> Option<Value> {
        let (shape, proto_shape, slot) = ic.load()?;
        self.ic_with_object_borrowed(|object| {
            if object.proxy_handler().is_some() {
                return None;
            }
            let value = if proto_shape == 0 {
                object.properties.slot_if_shape(shape, slot)?
            } else {
                if object.properties.shape_id()? != shape {
                    return None;
                }
                let proto = object.prototype.as_ref()?;
                proto
                    .with_try_borrowed(|proto| proto.properties.slot_if_shape(proto_shape, slot))?
            };
            // `undefined` may need the accessor fallback of the generic path.
            (!value.is_undefined()).then_some(value)
        })
    }

    fn ic_fill_get(&self, key: &str, ic: &crate::ic::PropIc) {
        let _ = self.ic_with_object_borrowed(|object| {
            if object.proxy_handler().is_some() {
                return None;
            }
            if let Some((shape, slot)) = object.properties.shaped_slot(key) {
                ic.store(shape, 0, slot);
                return Some(());
            }
            let shape = object.properties.shape_id()?;
            if object.own_getter(key).is_some() {
                return None;
            }
            let proto = object.prototype.as_ref()?;
            let (proto_shape, slot) =
                proto.with_try_borrowed(|proto| proto.properties.shaped_slot(key))?;
            ic.store(shape, proto_shape, slot);
            Some(())
        });
    }

    /// `obj.key` for a compile-time constant `key`, through a per-site
    /// inline cache. Same result as [`Self::get_property`].
    #[inline]
    pub fn get_property_ic(&self, key: &str, ic: &crate::ic::PropIc) -> Value {
        if let Some(value) = self.ic_get_hit(ic) {
            crate::ic::count(crate::ic::GET_HIT);
            return value;
        }
        self.get_property_ic_miss(key, ic)
    }

    #[inline(never)]
    fn get_property_ic_miss(&self, key: &str, ic: &crate::ic::PropIc) -> Value {
        crate::ic::count(crate::ic::GET_MISS);
        // DOM immediates never fill a shape IC. Answer them here so the
        // miss path does not also run the collection probe and a failed
        // refill after the same `dom_get`.
        if let Some(node) = self.live_dom_node()
            && let Some(value) = crate::intrinsics::dom_get(node, key)
        {
            return value;
        }
        let value = self.get_property(key);
        if !crate::ic::generic_only_key(key) {
            self.ic_fill_get(key, ic);
        }
        value
    }

    /// [`Self::get_property_checked`] through an inline cache.
    #[inline]
    pub fn get_property_checked_ic(&self, key: &str, ic: &crate::ic::PropIc) -> Value {
        if let Some(value) = self.ic_get_hit(ic) {
            crate::ic::count(crate::ic::GET_HIT);
            return value;
        }
        if self.is_nullish() {
            return self.get_property_checked(key);
        }
        self.get_property_ic_miss(key, ic)
    }

    /// Overwrite an own data slot on an IC hit; gives `value` back on a miss.
    #[inline(always)]
    fn ic_set_hit(&self, value: Value, ic: &crate::ic::PropIc) -> Result<(), Value> {
        let Some((shape, 0, slot)) = ic.load() else {
            return Err(value);
        };
        let mut value = Some(value);
        let old = self.ic_with_object_borrowed_mut(|object| {
            if object.proxy_handler().is_some() {
                return None;
            }
            match object
                .properties
                .replace_slot_if_shape(shape, slot, value.take().expect("value"))
            {
                Ok((old, widened)) => {
                    if widened {
                        object.refresh_heap_accounting();
                    }
                    Some(old)
                }
                Err(returned) => {
                    value = Some(returned);
                    None
                }
            }
        });
        match old {
            // Drop the previous value after the object borrow is released.
            Some(old) => {
                drop(old);
                Ok(())
            }
            None => Err(value.expect("value not consumed on miss")),
        }
    }

    fn ic_fill_set(&self, key: &str, ic: &crate::ic::PropIc) {
        let _ = self.ic_with_object_borrowed(|object| {
            if object.proxy_handler().is_some() {
                return None;
            }
            let (shape, slot) = object.properties.shaped_slot(key)?;
            ic.store(shape, 0, slot);
            Some(())
        });
    }

    /// [`Self::try_set_property`] for a compile-time constant `key`, through
    /// a per-site inline cache (own writable data properties only).
    #[inline]
    pub fn try_set_property_ic(&self, key: &str, value: Value, ic: &crate::ic::PropIc) -> bool {
        if crate::ic::generic_only_key(key) {
            return self.try_set_property(key, value);
        }
        match self.ic_set_hit(value, ic) {
            Ok(()) => {
                crate::ic::count(crate::ic::SET_HIT);
                true
            }
            Err(value) => self.try_set_property_ic_miss(key, value, ic),
        }
    }

    #[inline(never)]
    fn try_set_property_ic_miss(&self, key: &str, value: Value, ic: &crate::ic::PropIc) -> bool {
        crate::ic::count(crate::ic::SET_MISS);
        let stored = self.try_set_property(key, value);
        if stored {
            self.ic_fill_set(key, ic);
        }
        stored
    }

    #[cfg(test)]
    pub(crate) fn properties_has_own_for_test(&self, key: &str) -> bool {
        self.as_object()
            .is_some_and(|object| object.borrow().properties.contains_key(key))
    }

    /// [`Self::set_property`] through an inline cache.
    #[inline]
    pub fn set_property_ic(&self, key: &str, value: Value, ic: &crate::ic::PropIc) {
        if crate::ic::generic_only_key(key) {
            return self.set_property(key, value);
        }
        let _ = self.try_set_property_ic(key, value, ic);
    }
}

// ── Constructors ───────────────────────────────────────────────────────

impl Value {
    pub fn from_f64(n: f64) -> Self {
        Value::Number(n)
    }
    pub fn from_bool(b: bool) -> Self {
        Value::Bool(b)
    }
    pub fn string(s: &str) -> Self {
        Value::from_js_string(JsString::intern(s))
    }

    pub fn array(items: Vec<Value>) -> Self {
        Self::array_from_storage(ArrayStorage::new(items))
    }

    /// An array of `len` elements decoded by `decode` on first generic access.
    pub fn lazy_array(len: usize, decode: impl FnOnce() -> Vec<Value> + 'static) -> Self {
        Self::array_from_storage(ArrayStorage::new_lazy(len, decode))
    }

    fn array_from_storage(storage: ArrayStorage) -> Self {
        match crate::page_arena::alloc_array(storage) {
            Ok(handle) => Value::Imm(Immediate::from_array_handle(handle)),
            Err(storage) => Value::Array(Rc::new(RefCell::new(storage))),
        }
    }

    /// Reference-counted host object for a literal the compiler proved never
    /// escapes its frame (`w3cos_compiler::alloc_escape`). Unlike
    /// [`Self::object`], it is freed at its last reference instead of living
    /// in the page arena until reset.
    pub fn local_object(props: HashMap<String, Value>) -> Self {
        Value::Object(Rc::new(RefCell::new(crate::JsObject::from_map(props))))
    }

    /// Reference-counted host array for a non-escaping array literal; see
    /// [`Self::local_object`].
    pub fn local_array(items: Vec<Value>) -> Self {
        Value::Array(Rc::new(RefCell::new(ArrayStorage::new(items))))
    }

    pub fn object(props: HashMap<String, Value>) -> Self {
        Self::arena_object(crate::JsObject::from_map(props))
    }

    pub(crate) fn object_from_property_map(properties: crate::property_map::PropertyMap) -> Self {
        Self::arena_object(crate::JsObject::from_property_map(properties))
    }

    /// An object literal / `new Object()`: like [`Self::object`], with
    /// `Object.prototype` as its prototype (`{} instanceof Object`,
    /// `({}).hasOwnProperty`, `({}).constructor === Object`).
    pub fn object_literal(props: HashMap<String, Value>) -> Self {
        let mut object = crate::JsObject::from_map(props);
        object.prototype = crate::builtins::object_prototype_ref().map(CompactObjectRef::from_ref);
        Self::arena_object(object)
    }

    /// Arena object whose prototype is `prototype` (when it is an object),
    /// set at creation: unlike `Object.setPrototypeOf` this does not
    /// invalidate inline caches.
    pub fn object_with_prototype(prototype: &Value, props: HashMap<String, Value>) -> Self {
        let mut object = crate::JsObject::from_map(props);
        object.prototype = prototype.as_object().map(CompactObjectRef::from_ref);
        Self::arena_object(object)
    }

    /// A fresh function's `prototype` object: inherits `Object.prototype`
    /// once the page's `Object` exists (see `object_prototype_ref_if_built`).
    pub(crate) fn function_prototype() -> Self {
        let mut object = crate::JsObject::from_map(HashMap::new());
        object.prototype =
            crate::builtins::object_prototype_ref_if_built().map(CompactObjectRef::from_ref);
        Self::arena_object(object)
    }

    /// Non-escaping object literal; see [`Self::local_object`].
    pub fn local_object_literal(props: HashMap<String, Value>) -> Self {
        let mut object = crate::JsObject::from_map(props);
        object.prototype = crate::builtins::object_prototype_ref().map(CompactObjectRef::from_ref);
        Value::Object(Rc::new(RefCell::new(object)))
    }

    /// Arena object with a shared proxy. Own properties are written directly
    /// so the trap can read them without re-entering.
    pub fn proxied_object(entries: &[(&str, Value)], handler: crate::proxy::ProxyHandler) -> Self {
        let mut object = crate::JsObject::new();
        object.set_proxy_handler(handler);
        for (key, value) in entries {
            object.set_direct(key, value.clone());
        }
        Self::arena_object(object)
    }

    /// Host `Rc` object with a shared proxy. Unlike [`Self::proxied_object`],
    /// dropping the last handle collects the wrapper. DOM nodes that are not
    /// pinned by a live tree use this so a weak cache can observe the drop.
    pub fn proxied_host_object(
        entries: &[(&str, Value)],
        handler: crate::proxy::ProxyHandler,
    ) -> Self {
        let mut object = crate::JsObject::new();
        object.set_proxy_handler(handler);
        for (key, value) in entries {
            object.set_direct(key, value.clone());
        }
        Value::Object(Rc::new(RefCell::new(object)))
    }

    pub(crate) fn collectable_object(props: HashMap<String, Value>) -> Self {
        Value::Object(Rc::new(RefCell::new(crate::JsObject::from_map(props))))
    }

    pub fn object_from_parts(parts: Vec<Value>) -> Self {
        let mut properties = HashMap::new();
        for part in parts {
            if let Some(object) = part.as_object() {
                let object = object.borrow();
                for key in object.keys() {
                    properties.insert(key.clone(), object.get_direct(&key));
                }
            }
        }
        Value::object(properties)
    }

    /// Page-arena object with one slot count; a host `Rc` when the slab
    /// handle space is exhausted.
    fn arena_object(object: crate::JsObject) -> Self {
        match crate::page_arena::alloc_object(object) {
            Ok(handle) => Value::Imm(Immediate::from_object_handle(handle)),
            Err(object) => Value::Object(Rc::new(RefCell::new(object))),
        }
    }

    /// Page-arena function with one slot count; see [`Self::arena_object`].
    fn arena_function(function: FunctionData) -> Self {
        match crate::page_arena::alloc_function(function) {
            Ok(handle) => Value::Imm(Immediate::from_function_handle(handle)),
            Err(function) => Value::Function(Rc::new(function)),
        }
    }

    pub fn function(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Self {
        Self::arena_function(FunctionData::new(f))
    }

    /// Create a host callable whose implementation borrows its arguments.
    pub fn function_slice(f: impl Fn(Value, &[Value]) -> Value + 'static) -> Self {
        Self::function(move |this, args| f(this, &args))
    }

    /// Intern an AOT `CreateClosure` body without boxing a `dyn Fn`.
    ///
    /// Host / DOM sites should keep using [`Value::function`] / [`Value::callable`].
    pub fn aot_function(factory: AotFactory, captures: AotCaptureMap) -> Self {
        Self::arena_function(FunctionData::from_aot(factory, captures))
    }

    /// True for an ordinary JS `function` value (see
    /// `FunctionData::is_ordinary_constructor`).
    pub(crate) fn is_ordinary_constructor_function(&self) -> bool {
        self.as_function()
            .is_some_and(|function| function.data().is_ordinary_constructor())
    }

    /// Intern a captured numeric increment. Calling it adds `addend` to `cell`.
    pub fn number_bump(cell: Rc<Cell<Option<f64>>>, addend: f64) -> Self {
        Self::arena_function(FunctionData::from_bump(cell, addend))
    }

    /// A plain object that is also callable (a JS class / constructor object).
    pub fn callable(
        props: HashMap<String, Value>,
        f: impl Fn(Value, Vec<Value>) -> Value + 'static,
    ) -> Self {
        Value::Object(Rc::new(RefCell::new(crate::JsObject::with_call_slot(
            props,
            Rc::new(FunctionData::new(f)),
        ))))
    }

    /// Invoke a dynamically lowered JavaScript function value.
    pub fn call(&self, this: Value, args: Vec<Value>) -> Value {
        match self {
            Value::Function(function) => function.call(this, args),
            _ if self.as_function().is_some() => {
                self.as_function().expect("function").call(this, args)
            }
            _ if self.as_object().is_some() => {
                let object = self.as_object().expect("object");
                let slot = object.borrow().call_slot().cloned();
                match slot {
                    Some(function) => function.call(this, args),
                    None => Value::Undefined,
                }
            }
            _ => Value::Undefined,
        }
    }

    /// Invoke a callable with borrowed arguments.
    ///
    /// Host closures still collect a `Vec`. AOT factories receive the slice,
    /// so a one-argument listener does not allocate.
    pub fn call_slice(&self, this: Value, args: &[Value]) -> Value {
        match self {
            Value::Function(function) => function.call_slice(this, args),
            _ if self.as_function().is_some() => {
                self.as_function().expect("function").call_slice(this, args)
            }
            _ if self.as_object().is_some() => {
                let object = self.as_object().expect("object");
                let slot = object.borrow().call_slot().cloned();
                match slot {
                    Some(function) => function.call_slice(this, args),
                    None => Value::Undefined,
                }
            }
            _ => Value::Undefined,
        }
    }

    /// Call as a completion: the catch_unwind closure lives here once instead
    /// of at every generated captured-binding getter/setter site.
    #[inline(never)]
    pub fn call_slice_completion(&self, this: Value, args: &[Value]) -> crate::Completion {
        crate::catch_js(|| self.call_slice(this, args))
    }

    /// Invoke a property as a method while preserving the JavaScript receiver.
    pub fn call_method(&self, key: &str, args: Vec<Value>) -> Value {
        if let Some(value) = fast_dom_dispatch(self, key, args.first()) {
            return value;
        }
        if matches!(key, "toString" | "valueOf") && self.type_of() == "symbol" {
            // Symbol values use a string sentinel internally, but their
            // methods resolve through Symbol.prototype rather than the
            // physical String prototype.
            return crate::builtins::symbol_value()
                .get_property("prototype")
                .get_property(key)
                .call(self.clone(), args);
        }
        if key == "__w3cos_symbol_to_primitive" && self.type_of() == "symbol" {
            // Symbols are string sentinels: `sym[Symbol.toPrimitive]()` (and
            // on `Object(sym)`) resolves through Symbol.prototype.
            return crate::builtins::symbol_value()
                .get_property("prototype")
                .get_property(key)
                .call(self.clone(), args);
        }
        if let Some(value) = fast_dom_listener(self, key, &args) {
            return value;
        }
        if let Some(value) = fast_dom_method(self, key, &args) {
            return value;
        }
        if key == "__w3cos_symbol_iterator" {
            if let Some(iterator) = acquire_custom_iterator(self, "__w3cos_symbol_iterator", args) {
                return iterator;
            }
            return iterator_object(self.iter());
        }
        if key == "__w3cos_symbol_async_iterator" {
            if let Some(iterator) =
                acquire_custom_iterator(self, "__w3cos_symbol_async_iterator", args.clone())
            {
                return iterator;
            }
            // Host objects historically published the camelCase alias used by
            // `Symbol.asyncIterator` in older ESM lowering.
            if let Some(iterator) =
                acquire_custom_iterator(self, "__w3cos_symbol_asyncIterator", args.clone())
            {
                return iterator;
            }
            return self.call_method("__w3cos_symbol_iterator", args);
        }
        if key == "__w3cos_iterator_next" {
            let next = self.get_property("next");
            if !next.is_callable() {
                throw_value(type_error("iterator next method is not callable"));
            }
            let result = next.call(self.clone(), args);
            if !is_iterator_object(&result) {
                throw_value(type_error("iterator next method must return an object"));
            }
            return result;
        }
        if key == "__w3cos_async_iterator_next" {
            let next = self.get_property("next");
            if !next.is_callable() {
                throw_value(type_error("iterator next method is not callable"));
            }
            let result = next.call(self.clone(), args);
            return crate::promise::resolve(vec![result]).call_method(
                "then",
                vec![Value::function(|_, args| {
                    let result = args.first().cloned().unwrap_or(Value::Undefined);
                    if !is_iterator_object(&result) {
                        throw_value(type_error("iterator next method must return an object"));
                    }
                    result
                })],
            );
        }
        if key == "__w3cos_iterator_close_return" {
            if let Some(exception) = close_iterator_chain(self, None) {
                throw_value(exception);
            }
            return Value::Undefined;
        }
        if key == "__w3cos_iterator_close_throw" {
            let pending = args.first().cloned().unwrap_or(Value::Undefined);
            return close_iterator_chain(self, Some(pending.clone())).unwrap_or(pending);
        }
        if key == "__w3cos_async_iterator_close_return" {
            return close_async_iterator_chain(self, None, false);
        }
        if key == "__w3cos_async_iterator_close_throw" {
            let pending = args.first().cloned().unwrap_or(Value::Undefined);
            return close_async_iterator_chain(self, Some(pending), true);
        }
        if key == "__w3cos_for_in_keys" {
            return crate::intrinsics::for_in_keys(self);
        }
        if key == "__w3cos_super_ctor" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            return crate::class::super_ctor(&receiver, self, args.into_iter().skip(1).collect());
        }
        if key == "__w3cos_super_method" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            let name = args.get(1).map(Value::to_js_string).unwrap_or_default();
            return crate::class::super_method(
                &receiver,
                self,
                &name,
                args.into_iter().skip(2).collect(),
            );
        }
        if key == "__w3cos_super_get" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            let name = args.get(1).map(Value::to_js_string).unwrap_or_default();
            return crate::class::super_get(&receiver, self, &name);
        }
        if key == "__w3cos_super_set" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            let name = args.get(1).map(Value::to_js_string).unwrap_or_default();
            let value = args.get(2).cloned().unwrap_or(Value::Undefined);
            return crate::class::super_set(&receiver, self, &name, value);
        }
        if key == "__w3cos_static_super_method" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            let name = args.get(1).map(Value::to_js_string).unwrap_or_default();
            return crate::class::static_super_method(
                &receiver,
                self,
                &name,
                args.into_iter().skip(2).collect(),
            );
        }
        if key == "__w3cos_static_super_get" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            let name = args.get(1).map(Value::to_js_string).unwrap_or_default();
            return crate::class::static_super_get(&receiver, self, &name);
        }
        if key == "__w3cos_static_super_set" {
            let receiver = args.first().cloned().unwrap_or(Value::Undefined);
            let name = args.get(1).map(Value::to_js_string).unwrap_or_default();
            let value = args.get(2).cloned().unwrap_or(Value::Undefined);
            return crate::class::static_super_set(&receiver, self, &name, value);
        }
        if key == "hasOwnProperty" {
            let property = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_js_string();
            return Value::Bool(match self {
                _ if self.as_object().is_some() => {
                    let object = self.as_object().expect("object");
                    let object = object.borrow();
                    if object.is_proxy() {
                        object
                            .get_own_property_descriptor(property.as_str())
                            .is_object()
                    } else {
                        object.has_own_property(property.as_str())
                    }
                }
                _ if self.as_array().is_some() => {
                    let values = self.as_array().expect("array");
                    property == "length"
                        || property.parse::<usize>().is_ok_and(|index| {
                            values
                                .borrow()
                                .get(index)
                                .is_some_and(|value| !is_array_hole(&value))
                        })
                }
                _ if self.as_function().is_some() => self
                    .as_function()
                    .expect("function")
                    .has_own_property(&property),
                _ => false,
            });
        }
        if let Some(method) = crate::binary::typed_array_prototype_property(self, key)
            && method.is_callable()
        {
            return method.call(self.clone(), args);
        }
        if crate::binary::is_typed_array(self)
            && let Some(result) = crate::binary::typed_array_call_method(self, key, args.clone())
        {
            return result;
        }
        if let Some(values) = self.as_array()
            && let Some(result) = array_call_method(&values, key, args.clone(), self)
        {
            return result;
        }
        match (self, key) {
            (this, "call") if this.is_function_like_for("call") => {
                let this_arg = args.first().cloned().unwrap_or(Value::Undefined);
                return self.call(this_arg, args.into_iter().skip(1).collect());
            }
            (this, "apply") if this.is_function_like_for("apply") => {
                let this_arg = args.first().cloned().unwrap_or(Value::Undefined);
                let applied_args = match args.get(1).and_then(Value::as_array) {
                    Some(values) => values.borrow().iter().map(array_slot_value).collect(),
                    None => Vec::new(),
                };
                return self.call(this_arg, applied_args);
            }
            (this, "bind") if this.is_function_like_for("bind") => {
                let target = self.clone();
                let this_arg = args.first().cloned().unwrap_or(Value::Undefined);
                if args.len() <= 1 {
                    if let (Some(_), Some(_)) = (target.as_immediate(), this_arg.as_immediate()) {
                        let target_imm = target.try_into_immediate().ok().expect("immediate");
                        let this_imm = this_arg.try_into_immediate().ok().expect("immediate");
                        return Value::arena_function(FunctionData::finish(FunctionBody::Bound {
                            target: target_imm,
                            this_arg: this_imm,
                        }));
                    }
                    return Value::function(move |_, call_args| {
                        target.call(this_arg.clone(), call_args)
                    });
                }
                let bound_args: Box<[Value]> = args.into_iter().skip(1).collect();
                return Value::function(move |_, call_args| {
                    let mut combined = Vec::with_capacity(bound_args.len() + call_args.len());
                    combined.extend(bound_args.iter().cloned());
                    combined.extend(call_args);
                    target.call(this_arg.clone(), combined)
                });
            }
            (this, "endsWith") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return Value::Bool(
                    args.first()
                        .is_some_and(|suffix| value.ends_with(&suffix.to_js_string())),
                );
            }
            (this, "slice") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return string_slice(&value, &args);
            }
            (this, "substr") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let ascii = is_ascii_js_string(&value);
                let units = if ascii {
                    Vec::new()
                } else {
                    value.encode_utf16().collect::<Vec<_>>()
                };
                let length = if ascii { value.len() } else { units.len() } as i64;
                let raw_start = args
                    .first()
                    .map(Value::to_number)
                    .filter(|number| number.is_finite())
                    .map(|number| number.trunc() as i64)
                    .unwrap_or(0);
                let start = if raw_start < 0 {
                    (length + raw_start).max(0)
                } else {
                    raw_start.min(length)
                } as usize;
                let count = args
                    .get(1)
                    .map(Value::to_number)
                    .filter(|number| number.is_finite())
                    .map(|number| number.trunc().max(0.0) as usize)
                    .unwrap_or(length as usize - start);
                let end = start.saturating_add(count).min(length as usize);
                if ascii {
                    return Value::from(&value[start..end]);
                }
                return Value::from(String::from_utf16_lossy(&units[start..end]));
            }
            (this, "repeat") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let count = args.first().map(Value::to_number).unwrap_or(0.0);
                let count = if count.is_nan() { 0.0 } else { count.trunc() };
                if count < 0.0 || count.is_infinite() {
                    crate::throw_value(range_error("Invalid count value"));
                }
                let count = count as usize;
                if value.len().saturating_mul(count) > (1 << 29) {
                    crate::throw_value(range_error("Invalid string length"));
                }
                return Value::from(value.repeat(count));
            }
            (this, method @ ("padStart" | "padEnd")) if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let units: Vec<u16> = value.encode_utf16().collect();
                let target = args.first().map(Value::to_number).unwrap_or(0.0);
                let target = if target.is_nan() { 0.0 } else { target.trunc() };
                let filler = match args.get(1) {
                    Some(fill) if !fill.is_undefined() => fill.to_js_string(),
                    _ => " ".to_string(),
                };
                let fill_units: Vec<u16> = filler.encode_utf16().collect();
                if target <= units.len() as f64 || fill_units.is_empty() {
                    return this.clone();
                }
                let pad_len = (target as usize).saturating_sub(units.len());
                let pad: Vec<u16> = fill_units.iter().copied().cycle().take(pad_len).collect();
                let mut out = Vec::with_capacity(pad.len() + units.len());
                if method == "padStart" {
                    out.extend_from_slice(&pad);
                    out.extend_from_slice(&units);
                } else {
                    out.extend_from_slice(&units);
                    out.extend_from_slice(&pad);
                }
                return Value::from(String::from_utf16_lossy(&out));
            }
            (this, "startsWith") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let needle = args.first().cloned().unwrap_or_default().to_js_string();
                let start = args.get(1).map(Value::to_number).unwrap_or(0.0).max(0.0) as usize;
                let start = string_index_to_byte(&value, start);
                return Value::Bool(value[start..].starts_with(&needle));
            }
            (this, "includes") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let needle = args.first().cloned().unwrap_or_default().to_js_string();
                let start = args.get(1).map(Value::to_number).unwrap_or(0.0).max(0.0) as usize;
                let start = string_index_to_byte(&value, start);
                return Value::Bool(value[start..].contains(&needle));
            }
            (this, "indexOf") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return string_index_of(&value, &args);
            }
            (this, "lastIndexOf") if this.is_string() => {
                // Same char-index convention as `indexOf` above.
                let value = this.as_js_string().expect("string");
                let needle = args.first().cloned().unwrap_or_default().to_js_string();
                let chars: Vec<char> = value.chars().collect();
                let needle: Vec<char> = needle.chars().collect();
                let from = args.get(1).map(Value::to_number).unwrap_or(f64::NAN);
                let from = if from.is_nan() {
                    f64::INFINITY
                } else {
                    from.trunc()
                };
                if needle.len() > chars.len() {
                    return Value::Number(-1.0);
                }
                let last = chars.len() - needle.len();
                let start = from.clamp(0.0, last as f64) as usize;
                let index = (0..=start)
                    .rev()
                    .find(|&index| chars[index..index + needle.len()] == needle[..])
                    .map(|index| index as f64)
                    .unwrap_or(-1.0);
                return Value::Number(index);
            }
            (this, "codePointAt") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let index = args.first().map(Value::to_number).unwrap_or(0.0);
                let index = if index.is_nan() { 0.0 } else { index.trunc() };
                if !index.is_finite() || index < 0.0 {
                    return Value::Undefined;
                }
                let index = index as usize;
                let Some(first) = utf16_unit_at(&value, index) else {
                    return Value::Undefined;
                };
                if (0xD800..0xDC00).contains(&first)
                    && let Some(second) = utf16_unit_at(&value, index + 1)
                    && (0xDC00..0xE000).contains(&second)
                {
                    let code = 0x10000
                        + ((u32::from(first) - 0xD800) << 10)
                        + (u32::from(second) - 0xDC00);
                    return Value::Number(f64::from(code));
                }
                return Value::Number(f64::from(first));
            }
            (this, "charCodeAt") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let index = args.first().map(Value::to_number).unwrap_or(0.0);
                let index = if index.is_nan() { 0.0 } else { index.trunc() };
                if !index.is_finite() || index < 0.0 {
                    return Value::Number(f64::NAN);
                }
                return Value::Number(
                    utf16_unit_at(&value, index as usize)
                        .map(f64::from)
                        .unwrap_or(f64::NAN),
                );
            }
            (this, "charAt") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return string_char_at(&value, args.first());
            }
            (this, "substring") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return string_substring(&value, &args);
            }
            (this, "toUpperCase") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return Value::from(value.to_uppercase());
            }
            (this, "toLowerCase") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return Value::from(value.to_lowercase());
            }
            (this, "localeCompare") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let other = args.first().cloned().unwrap_or_default().to_js_string();
                return Value::Number(match value.as_str().cmp(other.as_str()) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                });
            }
            (this, "trim") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return Value::from(value.trim().to_string());
            }
            (this, "trimStart") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return Value::from(value.trim_start_matches(is_js_whitespace).to_string());
            }
            (this, "trimEnd") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return Value::from(value.trim_end_matches(is_js_whitespace).to_string());
            }
            (this, "toLocaleUpperCase") if this.is_string() => {
                return Value::from(this.as_js_string().expect("string").to_uppercase());
            }
            (this, "toLocaleLowerCase") if this.is_string() => {
                return Value::from(this.as_js_string().expect("string").to_lowercase());
            }
            (this, "normalize") if this.is_string() => {
                // NFC is assumed for compiled sources; other forms are
                // validated per spec but return the string unchanged.
                let form = match args.first() {
                    None => "NFC".to_string(),
                    Some(value) if value.is_undefined() => "NFC".to_string(),
                    Some(value) => value.to_js_string(),
                };
                if !matches!(form.as_str(), "NFC" | "NFD" | "NFKC" | "NFKD") {
                    crate::throw_value(range_error(
                        "The normalization form should be one of NFC, NFD, NFKC, NFKD.",
                    ));
                }
                return this.clone();
            }
            // Rust strings hold no lone surrogates.
            (this, "isWellFormed") if this.is_string() => return Value::Bool(true),
            (this, "toWellFormed") if this.is_string() => return this.clone(),
            (this, "at") if this.is_string() => {
                let units: Vec<u16> = this
                    .as_js_string()
                    .expect("string")
                    .encode_utf16()
                    .collect();
                let len = units.len() as f64;
                let relative = args.first().map(Value::to_number).unwrap_or(0.0);
                let relative = if relative.is_nan() {
                    0.0
                } else {
                    relative.trunc()
                };
                let index = if relative < 0.0 {
                    len + relative
                } else {
                    relative
                };
                if index < 0.0 || index >= len {
                    return Value::Undefined;
                }
                return Value::from(String::from_utf16_lossy(
                    &units[index as usize..index as usize + 1],
                ));
            }
            (this, "concat") if this.is_string() => {
                let mut out = this.to_js_string();
                for arg in &args {
                    out.push_str(&arg.to_js_string());
                }
                return Value::from(out);
            }
            (this, "replaceAll") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let pattern = args.first().cloned().unwrap_or(Value::Undefined);
                let replacement = args.get(1).cloned().unwrap_or(Value::Undefined);
                if let Some((_, flags)) = crate::regexp::parts(&pattern) {
                    if !flags.contains('g') {
                        crate::throw_value(type_error(
                            "replaceAll must be called with a global RegExp",
                        ));
                    }
                    if let Some(result) =
                        crate::regexp::string_replace(&value, &pattern, &replacement)
                    {
                        return result;
                    }
                }
                return Value::from(string_replace_all(
                    &value,
                    &pattern.to_js_string(),
                    &replacement,
                ));
            }
            (this, "split") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                return string_split(&value, &args);
            }
            (this, "match") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let pattern = args.first().cloned().unwrap_or(Value::Undefined);
                if let Some(result) = crate::regexp::string_match(&value, &pattern) {
                    return result;
                }
                // `str.match("\\w+")`: a non-RegExp argument is compiled as a
                // pattern (undefined matches the empty string).
                let source = if pattern.is_undefined() {
                    "(?:)".to_string()
                } else {
                    pattern.to_js_string()
                };
                let compiled = crate::regexp::create(&source, "");
                return crate::regexp::string_match(&value, &compiled).unwrap_or(Value::Null);
            }
            (this, "matchAll") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let pattern = args.first().cloned().unwrap_or(Value::Undefined);
                if let Some(result) = crate::regexp::string_match_all(&value, &pattern) {
                    return result;
                }
                let global = crate::regexp::create(&pattern.to_js_string(), "g");
                return crate::regexp::string_match_all(&value, &global)
                    .expect("fresh global regexp always produces an iterator");
            }
            (this, "search") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let pattern = args.first().cloned().unwrap_or(Value::Undefined);
                if let Some(result) = crate::regexp::string_search(&value, &pattern) {
                    return result;
                }
                // Like `match`, a non-RegExp argument is a pattern source.
                let source = if pattern.is_undefined() {
                    "(?:)".to_string()
                } else {
                    pattern.to_js_string()
                };
                let compiled = crate::regexp::create(&source, "");
                return crate::regexp::string_search(&value, &compiled)
                    .unwrap_or(Value::Number(-1.0));
            }
            (this, "replace") if this.is_string() => {
                let value = this.as_js_string().expect("string");
                let pattern = args.first().cloned().unwrap_or(Value::Undefined);
                let replacement = args.get(1).cloned().unwrap_or(Value::Undefined);
                if let Some(result) = crate::regexp::string_replace(&value, &pattern, &replacement)
                {
                    return result;
                }
                if replacement.is_function()
                    && let Some(byte) = value.find(&pattern.to_js_string())
                {
                    let matched = pattern.to_js_string();
                    let result = replacement.call(
                        Value::Undefined,
                        vec![
                            pattern,
                            Value::Number(value[..byte].encode_utf16().count() as f64),
                            Value::from(value.clone()),
                        ],
                    );
                    return Value::from(format!(
                        "{}{}{}",
                        &value[..byte],
                        result.to_js_string(),
                        &value[byte + matched.len()..]
                    ));
                }
                return Value::from(value.replacen(
                    &pattern.to_js_string(),
                    &replacement.to_js_string(),
                    1,
                ));
            }
            _ if self.as_array().is_some() && key == "filter" => {
                let values = self.as_array().expect("array");
                let predicate = args.first().cloned().unwrap_or(Value::Undefined);
                let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
                // Snapshot so a callback may mutate the array without a
                // RefCell re-borrow panic.
                let snapshot: Vec<Value> = values.borrow().to_vec();
                let filtered = snapshot
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, value)| {
                        if is_array_hole(&value) {
                            return None;
                        }
                        predicate
                            .call(
                                this_arg.clone(),
                                vec![value.clone(), Value::Number(index as f64), self.clone()],
                            )
                            .to_bool()
                            .then_some(value)
                    })
                    .collect();
                return Value::array(filtered);
            }
            _ if self.as_array().is_some() && key == "push" => {
                let values = self.as_array().expect("array");
                let mut values = values.borrow_mut();
                values.extend(args);
                return Value::Number(values.len() as f64);
            }
            _ if self.as_array().is_some() && key == "set" => {
                let values = self.as_array().expect("array");
                let source: Vec<Value> = args
                    .first()
                    .cloned()
                    .unwrap_or(Value::Undefined)
                    .iter()
                    .collect();
                let offset = array_index(args.get(1), values.borrow().len(), 0);
                if crate::binary::is_typed_array(self) {
                    for (index, value) in source.into_iter().enumerate() {
                        self.set_property(&(offset + index).to_string(), value);
                    }
                    return Value::Undefined;
                }
                let mut target = values.borrow_mut();
                for (index, value) in source.into_iter().enumerate() {
                    target.set_value(offset + index, value);
                }
                return Value::Undefined;
            }
            _ if self.as_array().is_some() && key == "forEach" => {
                let values = self.as_array().expect("array");
                let callback = args.first().cloned().unwrap_or(Value::Undefined);
                let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
                let snapshot: Vec<Value> = values.borrow().to_vec();
                for (index, value) in snapshot.into_iter().enumerate() {
                    if is_array_hole(&value) {
                        continue;
                    }
                    callback.call(
                        this_arg.clone(),
                        vec![value, Value::Number(index as f64), self.clone()],
                    );
                }
                return Value::Undefined;
            }
            _ => {}
        }
        if let Some(number) = self.as_number() {
            if let Some(result) = crate::number_proto::number_method(number, key, &args) {
                return result;
            }
        } else if let Some(flag) = self.as_bool() {
            if let Some(result) = crate::number_proto::boolean_method(flag, key) {
                return result;
            }
        }
        if self.is_string() && crate::builtins::take_string_dispatch(key) {
            // A `String.prototype` builtin forwarded here and no native
            // implementation exists: looking it up again would recurse.
            crate::throw_value(type_error(&format!(
                "String.prototype.{key} is not supported"
            )));
        }
        self.get_property(key).call(self.clone(), args)
    }

    /// Like [`Value::call_method`], but the fast DOM path borrows its arguments.
    ///
    /// Other methods still collect a `Vec`. `dispatchEvent` on a live DOM node
    /// does not.
    pub fn call_method_slice(&self, key: &str, args: &[Value]) -> Value {
        // String methods already ignore prototype overrides in call_method.
        // Answer the scanner set without the method-dispatch chain and the
        // argument Vec (V8 inlines charCodeAt as a StringCharCodeAt node).
        if let Some(value) = string_method_slice(self, key, args) {
            return value;
        }
        if let Some(value) = fast_dom_dispatch(self, key, args.first()) {
            return value;
        }
        if let Some(value) = fast_dom_listener(self, key, args) {
            return value;
        }
        if let Some(value) = fast_dom_method(self, key, args) {
            return value;
        }
        if matches!(
            key,
            "createElement"
                | "createTextNode"
                | "appendChild"
                | "removeChild"
                | "insertBefore"
                | "replaceChild"
                | "cloneNode"
                | "matches"
                | "webkitMatchesSelector"
                | "querySelector"
                | "querySelectorAll"
                | "replaceChildren"
                | "getAttribute"
                | "setAttribute"
                | "hasAttribute"
        ) {
            return self.get_property(key).call_slice(self.clone(), args);
        }
        self.call_method(key, args.to_vec())
    }

    /// Method call on a borrowed argument slice, as a completion: the
    /// catch_unwind closure lives here once instead of at every generated call site.
    #[inline(never)]
    pub fn call_method_slice_completion(&self, key: &str, args: &[Value]) -> crate::Completion {
        crate::catch_js(|| self.call_method_slice(key, args))
    }

    pub fn is_iterable(&self) -> bool {
        if !self.get_property("__w3cos_symbol_iterator").is_undefined() {
            return true;
        }
        if crate::binary::typed_array_value_iterator(self).is_some() {
            return true;
        }
        match self {
            _ if self.is_array() => true,
            _ if self.is_string() => true,
            _ if self.as_object().is_some() => {
                let object = self.as_object().expect("object");
                crate::collections::iter_collection(self).is_some()
                    || object
                        .borrow()
                        .get_direct("__w3cosIterableSnapshot")
                        .is_function()
                    || self.get_property("_first").is_object()
                    || object
                        .borrow()
                        .get_direct("__w3cosMapValuesSnapshot")
                        .is_function()
                    || object.borrow().get_direct("__w3cosMapValues").is_array()
            }
            _ => false,
        }
    }

    pub fn iter(&self) -> ValueIterator {
        if let Some(values) = self.as_array() {
            return ValueIterator::new(LiveArrayIterator { values, index: 0 });
        }
        if let Some(iterator) = crate::collections::default_collection_iter(self) {
            return ValueIterator::boxed(iterator);
        }
        if self.is_string() && crate::builtins::string_iterator_is_builtin() {
            return string_code_points(self);
        }
        if let Some(iterator) = acquire_custom_iterator(self, "__w3cos_symbol_iterator", vec![]) {
            return ValueIterator::new(ProtocolValueIterator {
                iterator,
                done: false,
            });
        }
        if let Some(iterator) = crate::binary::typed_array_value_iterator(self) {
            return iterator;
        }
        match self {
            _ if self.is_string() => string_code_points(self),
            // First use the standards-oriented Map/Set registry. Retain the
            // host runtime's snapshot hook as a fallback for its lightweight
            // built-in Map used by compiled application paths.
            _ if self.as_object().is_some() => {
                let object = self.as_object().expect("object");
                if let Some(iterator) = crate::collections::iter_collection(self) {
                    return ValueIterator::boxed(iterator);
                }
                let iterable_snapshot = object.borrow().get_direct("__w3cosIterableSnapshot");
                if iterable_snapshot.is_function() {
                    if let Some(values) = iterable_snapshot.call(self.clone(), vec![]).as_array() {
                        return ValueIterator::new(values.borrow().to_vec().into_iter());
                    }
                }
                // Monaco's command registry stores commands in its own
                // LinkedList implementation. Generator lowering is still a
                // best-effort path, so expose that conventional `_first` /
                // `next` node chain through the runtime iterator bridge.
                let first = self.get_property("_first");
                if first.is_object() {
                    let mut values = Vec::new();
                    let mut node = first;
                    while node.is_object() {
                        let element = node.get_property("element");
                        if element.is_undefined() {
                            break;
                        }
                        values.push(element);
                        let next = node.get_property("next");
                        if next.strict_eq(&node) {
                            break;
                        }
                        node = next;
                    }
                    return ValueIterator::new(values.into_iter());
                }
                // The AOT lowering turns common `Map#forEach(value => ...)`
                // loops into this iterator path. Map exposes a live values
                // snapshot so the lowered loop retains JavaScript semantics.
                let snapshot = object.borrow().get_direct("__w3cosMapValuesSnapshot");
                let values = if snapshot.is_function() {
                    snapshot.call(self.clone(), vec![])
                } else {
                    object.borrow().get_direct("__w3cosMapValues")
                };
                match values.as_array() {
                    Some(values) => ValueIterator::new(values.borrow().to_vec().into_iter()),
                    None => ValueIterator::new(Vec::new().into_iter()),
                }
            }
            _ => ValueIterator::new(Vec::new().into_iter()),
        }
    }
}

/// `[Symbol.iterator]` method that returns `this`, without capturing the
/// iterator object (which would create an uncollectable reference cycle).
pub(crate) fn self_returning_iterator_method() -> Value {
    Value::function(|this, _| this)
}

/// The code points of a string value, as one-character strings.
pub(crate) fn string_code_points(text: &Value) -> ValueIterator {
    let value = text.as_js_string().expect("string");
    ValueIterator::new(
        value
            .chars()
            .map(|character| Value::from(character.to_string()))
            .collect::<Vec<_>>()
            .into_iter(),
    )
}

pub(crate) fn iterator_object(iterator: ValueIterator) -> Value {
    let iterator = Rc::new(RefCell::new(iterator));
    let next_iterator = Rc::clone(&iterator);
    let next = Value::function(move |_, _| {
        let (value, done) = next_iterator
            .borrow_mut()
            .next()
            .map_or((Value::Undefined, true), |value| (value, false));
        // Iterator result records normally die before the next step. Keep
        // them on the collectable Rc path instead of the page arena, whose
        // immediate handles intentionally cannot be reclaimed mid-page.
        Value::collectable_object(HashMap::from([
            ("value".to_string(), value),
            ("done".to_string(), Value::Bool(done)),
        ]))
    });
    let object = crate::js_object! { "next" => next };
    // `[Symbol.iterator]()` returns its receiver (as %IteratorPrototype% does).
    // Capturing a clone of `object` here would form an object -> function ->
    // object cycle that keeps the iterator and its source alive forever.
    object.set_property("__w3cos_symbol_iterator", self_returning_iterator_method());
    object
}

fn acquire_custom_iterator(value: &Value, key: &str, args: Vec<Value>) -> Option<Value> {
    let method = value.get_property(key);
    if method.is_undefined() {
        return None;
    }
    if !method.is_callable() {
        throw_value(type_error("value's iterator method is not callable"));
    }
    let iterator = method.call(value.clone(), args);
    if !is_iterator_object(&iterator) {
        throw_value(type_error("iterator method must return an object"));
    }
    Some(iterator)
}

fn close_async_iterator_chain(
    iterators: &Value,
    pending_throw: Option<Value>,
    return_pending: bool,
) -> Value {
    let completion = Rc::new(RefCell::new(pending_throw));
    let mut chain = crate::promise::resolve(vec![Value::Undefined]);
    for iterator in iterators.iter() {
        let completion = Rc::clone(&completion);
        chain = chain.call_method(
            "then",
            vec![Value::function(move |_, _| {
                let return_method = iterator.get_property("return");
                if return_method.is_undefined() {
                    return Value::Undefined;
                }
                if !return_method.is_callable() {
                    *completion.borrow_mut() =
                        Some(type_error("iterator return method is not callable"));
                    return Value::Undefined;
                }
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    return_method.call(iterator.clone(), Vec::new())
                }));
                let result = match outcome {
                    Ok(result) => result,
                    Err(payload) => {
                        if completion.borrow().is_none() {
                            *completion.borrow_mut() =
                                Some(crate::promise::payload_to_value(payload));
                        }
                        return Value::Undefined;
                    }
                };
                let fulfilled_completion = Rc::clone(&completion);
                let on_fulfilled = Value::function(move |_, args| {
                    let result = args.first().cloned().unwrap_or(Value::Undefined);
                    if fulfilled_completion.borrow().is_none() && !is_iterator_object(&result) {
                        *fulfilled_completion.borrow_mut() =
                            Some(type_error("iterator return method must return an object"));
                    }
                    Value::Undefined
                });
                let rejected_completion = Rc::clone(&completion);
                let on_rejected = Value::function(move |_, args| {
                    if rejected_completion.borrow().is_none() {
                        *rejected_completion.borrow_mut() =
                            Some(args.first().cloned().unwrap_or(Value::Undefined));
                    }
                    Value::Undefined
                });
                crate::promise::resolve(vec![result])
                    .call_method("then", vec![on_fulfilled, on_rejected])
            })],
        );
    }
    let completion = Rc::clone(&completion);
    chain.call_method(
        "then",
        vec![Value::function(move |_, _| {
            match completion.borrow().clone() {
                Some(value) if return_pending => value,
                Some(value) => throw_value(value),
                None => Value::Undefined,
            }
        })],
    )
}

fn is_iterator_object(value: &Value) -> bool {
    (value.is_object() || value.is_array() || value.is_function())
        && crate::bigint::get(value).is_none()
}

pub(crate) fn range_error(message: &str) -> Value {
    crate::error_instance("RangeError", vec![Value::string(message)])
}

pub(crate) fn type_error(message: &str) -> Value {
    crate::error_instance("TypeError", vec![Value::string(message)])
}

fn close_iterator_chain(iterators: &Value, mut throw_completion: Option<Value>) -> Option<Value> {
    for iterator in iterators.iter() {
        let return_method = iterator.get_property("return");
        if return_method.is_undefined() {
            continue;
        }
        if !return_method.is_callable() {
            // GetMethod failures precede the completion-priority check in
            // IteratorClose, so they replace even an existing throw.
            throw_completion = Some(type_error("iterator return method is not callable"));
            continue;
        }
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            return_method.call(iterator.clone(), Vec::new())
        }));
        match outcome {
            Ok(result) => {
                if throw_completion.is_none() && !is_iterator_object(&result) {
                    throw_completion =
                        Some(type_error("iterator return method must return an object"));
                }
            }
            Err(payload) => match payload.downcast::<PanicValue>() {
                Ok(exception) => {
                    if throw_completion.is_none() {
                        throw_completion = Some(exception.0);
                    }
                }
                Err(payload) => std::panic::resume_unwind(payload),
            },
        }
    }
    throw_completion
}

/// Normalize a JS array index argument (`undefined` → `default`; negatives
/// wrap from the end; clamped to `len`).
fn array_index(value: Option<&Value>, len: usize, default: usize) -> usize {
    let Some(value) = value else {
        return default.min(len);
    };
    if value.is_undefined() {
        return default.min(len);
    }
    let n = value.to_number();
    if n.is_nan() {
        0
    } else if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        (n as usize).min(len)
    }
}

/// Strings shorter than this are indexed by re-encoding from the start.
const UTF16_CURSOR_MIN_LEN: usize = 256;

thread_local! {
    /// The last long string indexed by UTF-16 unit, with a char-boundary
    /// cursor into it: `(string, unit index, byte offset)`. Holding the
    /// `JsString` keeps its storage alive, so `ptr_eq` cannot see a reused
    /// allocation. Scanners walk `charCodeAt(i)` forward one unit at a
    /// time; without the cursor every call re-encodes the prefix and a
    /// parse is quadratic in the text length.
    static UTF16_CURSOR: RefCell<Option<(crate::JsString, usize, usize)>> =
        const { RefCell::new(None) };
}

thread_local! {
    /// Recently measured UTF-16 lengths. `s.length` in a scanner loop
    /// (`while (i < s.length)`) reads it once per step; re-encoding the
    /// whole text each time makes the loop quadratic. Short markdown
    /// lines never reached the old 256-byte threshold, so they paid that
    /// scan on every iteration. Holding a clone keeps the intern handle
    /// or `Rc` alive, so `ptr_eq` cannot see a reused allocation.
    static UTF16_LEN: RefCell<[(Option<crate::JsString>, usize); 8]> = const {
        RefCell::new([
            (None, 0),
            (None, 0),
            (None, 0),
            (None, 0),
            (None, 0),
            (None, 0),
            (None, 0),
            (None, 0),
        ])
    };
    static UTF16_LEN_NEXT: Cell<usize> = const { Cell::new(0) };
}

/// Whether every character is ASCII (UTF-16 units, chars and bytes then
/// coincide). Amortized O(1) for long strings via the [`utf16_len`] cache:
/// the UTF-16 length equals the byte length only for all-ASCII text.
pub(crate) fn is_ascii_js_string(value: &crate::JsString) -> bool {
    utf16_len(value) == value.as_str().len()
}

/// `String.prototype.length`: the UTF-16 length, amortized O(1) for
/// repeated reads of the same string.
pub(crate) fn utf16_len(value: &crate::JsString) -> usize {
    let text = value.as_str();
    if let Some(len) = UTF16_LEN.with(|cache| {
        cache.borrow().iter().find_map(|(cached, len)| {
            cached.as_ref().and_then(|cached| {
                (cached.ptr_eq(value) && cached.as_str().len() == text.len()).then_some(*len)
            })
        })
    }) {
        return len;
    }
    // ASCII UTF-16 length is the byte length. Non-ASCII still walks units
    // once, then the cache answers the rest of a scanner loop.
    let len = if text.is_ascii() {
        text.len()
    } else {
        text.encode_utf16().count()
    };
    UTF16_LEN.with(|cache| {
        let mut cache = cache.borrow_mut();
        let slot = UTF16_LEN_NEXT.with(|next| {
            let index = next.get();
            next.set((index + 1) % cache.len());
            index
        });
        cache[slot] = (Some(value.clone()), len);
    });
    len
}

/// The UTF-16 code unit at `index` (`String.prototype.charCodeAt`), or
/// `None` past the end. Amortized O(1) for nearby indices on long strings.
fn utf16_unit_at(value: &crate::JsString, index: usize) -> Option<u16> {
    let text = value.as_str();
    if text.len() < UTF16_CURSOR_MIN_LEN {
        return text.encode_utf16().nth(index);
    }
    let (mut unit, mut byte) = UTF16_CURSOR.with(|cursor| match &*cursor.borrow() {
        Some((cached, unit, byte))
            if cached.ptr_eq(value) && cached.as_str().len() == text.len() =>
        {
            (*unit, *byte)
        }
        _ => (0, 0),
    });
    if index < unit {
        if index < unit / 2 {
            (unit, byte) = (0, 0);
        } else {
            while unit > index {
                let ch = text[..byte].chars().next_back()?;
                byte -= ch.len_utf8();
                unit -= ch.len_utf16();
            }
        }
    }
    let ch = loop {
        let ch = text[byte..].chars().next()?;
        if unit + ch.len_utf16() > index {
            break ch;
        }
        byte += ch.len_utf8();
        unit += ch.len_utf16();
    };
    UTF16_CURSOR.with(|cursor| *cursor.borrow_mut() = Some((value.clone(), unit, byte)));
    let mut units = [0u16; 2];
    Some(ch.encode_utf16(&mut units)[index - unit])
}

fn string_index_to_byte(value: &str, index: usize) -> usize {
    value
        .char_indices()
        .nth(index)
        .map(|(byte, _)| byte)
        .unwrap_or(value.len())
}

/// The JS `Array.prototype` method set for [`Value::Array`]. Returns `None`
/// for names the dedicated match arms in [`Value::call_method`] implement
/// (`filter`/`push`/`forEach`) or don't cover at all.
fn array_call_method(
    values: &JsArrayRef,
    key: &str,
    args: Vec<Value>,
    this: &Value,
) -> Option<Value> {
    let arg = |index: usize| args.get(index).cloned().unwrap_or(Value::Undefined);
    let callback_args = |value: &Value, index: usize| {
        vec![value.clone(), Value::Number(index as f64), this.clone()]
    };
    // Callback `thisArg` (`arr.forEach(this.fn, this)`) and a snapshot of the
    // elements, so a callback that mutates the array cannot hit a RefCell
    // re-borrow panic.
    let this_arg = || arg(1);
    let snapshot = || values.borrow().to_vec();
    Some(match key {
        "filter" | "push" | "forEach" | "set" => return None, // handled by dedicated arms
        "pop" => values
            .borrow_mut()
            .pop()
            .map(array_slot_value)
            .unwrap_or(Value::Undefined),
        "shift" => {
            if values.borrow().is_empty() {
                Value::Undefined
            } else {
                array_slot_value(values.borrow_mut().remove(0))
            }
        }
        "unshift" => {
            let mut values = values.borrow_mut();
            let mut next = Vec::with_capacity(args.len() + values.len());
            next.extend(args.iter().cloned());
            next.extend(values.iter());
            values.replace_values(next);
            Value::Number(values.len() as f64)
        }
        "slice" => {
            let values = values.borrow();
            let start = array_index(args.first(), values.len(), 0);
            let end = array_index(args.get(1), values.len(), values.len());
            let mut out = Vec::with_capacity(end.saturating_sub(start));
            for i in start.min(end)..end {
                if let Some(v) = values.get(i) {
                    out.push(v);
                }
            }
            Value::array(out)
        }
        "splice" => {
            let mut values = values.borrow_mut();
            let start = array_index(args.first(), values.len(), 0);
            let delete_count = match args.get(1) {
                None => values.len() - start,
                Some(v) if v.is_undefined() => values.len() - start,
                Some(v) => (v.to_number().max(0.0) as usize).min(values.len() - start),
            };
            let mut tail = values.split_off(start);
            let removed: Vec<Value> = tail.drain(..delete_count.min(tail.len())).collect();
            for (offset, item) in args.iter().skip(2).enumerate() {
                tail.insert(offset, item.clone());
            }
            values.extend(tail);
            Value::array(removed)
        }
        "map" => {
            let f = arg(0);
            let receiver = this_arg();
            let mapped = snapshot()
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    if is_array_hole(value) {
                        array_hole()
                    } else {
                        f.call(receiver.clone(), callback_args(value, index))
                    }
                })
                .collect();
            Value::array(mapped)
        }
        "find" => {
            let f = arg(0);
            let receiver = this_arg();
            snapshot()
                .iter()
                .enumerate()
                .find(|(index, value)| {
                    let value = array_slot_value((*value).clone());
                    f.call(receiver.clone(), callback_args(&value, *index))
                        .to_bool()
                })
                .map(|(_, value)| array_slot_value(value.clone()))
                .unwrap_or(Value::Undefined)
        }
        "findIndex" => {
            let f = arg(0);
            let receiver = this_arg();
            let index = snapshot()
                .iter()
                .enumerate()
                .find(|(index, value)| {
                    let value = array_slot_value((*value).clone());
                    f.call(receiver.clone(), callback_args(&value, *index))
                        .to_bool()
                })
                .map(|(index, _)| index as f64)
                .unwrap_or(-1.0);
            Value::Number(index)
        }
        "some" => {
            let f = arg(0);
            let receiver = this_arg();
            let hit = snapshot()
                .iter()
                .enumerate()
                .filter(|(_, value)| !is_array_hole(value))
                .any(|(index, value)| {
                    f.call(receiver.clone(), callback_args(value, index))
                        .to_bool()
                });
            Value::Bool(hit)
        }
        "every" => {
            let f = arg(0);
            let receiver = this_arg();
            let all = snapshot()
                .iter()
                .enumerate()
                .filter(|(_, value)| !is_array_hole(value))
                .all(|(index, value)| {
                    f.call(receiver.clone(), callback_args(value, index))
                        .to_bool()
                });
            Value::Bool(all)
        }
        "includes" => {
            let needle = arg(0);
            let hit = values
                .borrow()
                .iter()
                .map(array_slot_value)
                .any(|value| value.strict_eq(&needle));
            Value::Bool(hit)
        }
        "indexOf" => {
            let needle = arg(0);
            let index = values
                .borrow()
                .iter()
                .position(|value| !is_array_hole(&value) && value.strict_eq(&needle))
                .map(|index| index as f64)
                .unwrap_or(-1.0);
            Value::Number(index)
        }
        "lastIndexOf" => {
            let needle = arg(0);
            let index = values
                .borrow()
                .iter()
                .rposition(|value| !is_array_hole(&value) && value.strict_eq(&needle))
                .map(|index| index as f64)
                .unwrap_or(-1.0);
            Value::Number(index)
        }
        "join" => {
            let separator = match args.first() {
                None => ",".to_string(),
                Some(v) if v.is_undefined() => ",".to_string(),
                Some(v) => v.to_js_string(),
            };
            Value::from(
                values
                    .borrow()
                    .iter()
                    .map(|value| {
                        if is_array_hole(&value) || value.is_nullish() {
                            String::new()
                        } else {
                            value.to_js_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(&separator),
            )
        }
        "concat" => {
            let mut out = values.borrow().to_vec();
            for item in &args {
                if let Some(inner) = item.as_array() {
                    out.extend(inner.borrow().iter());
                } else {
                    out.push(item.clone());
                }
            }
            Value::array(out)
        }
        "reduce" => {
            let f = arg(0);
            let values = values.borrow();
            let (mut acc, start) = match args.get(1) {
                Some(init) => (init.clone(), 0),
                None => match values
                    .iter()
                    .enumerate()
                    .find(|(_, value)| !is_array_hole(value))
                {
                    Some((index, first)) => (first, index + 1),
                    None => return Some(Value::Undefined),
                },
            };
            for (index, value) in values.iter().enumerate().skip(start) {
                if is_array_hole(&value) {
                    continue;
                }
                acc = f.call(
                    Value::Undefined,
                    vec![acc, value, Value::Number(index as f64), this.clone()],
                );
            }
            acc
        }
        "reduceRight" => {
            let f = arg(0);
            let values = values.borrow();
            let (mut acc, start) = match args.get(1) {
                Some(init) => (init.clone(), values.len()),
                None => match values
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, value)| !is_array_hole(value))
                {
                    Some((index, last)) => (last, index),
                    None => return Some(Value::Undefined),
                },
            };
            for index in (0..start).rev() {
                let Some(val) = values.get(index) else {
                    continue;
                };
                if is_array_hole(&val) {
                    continue;
                }
                acc = f.call(
                    Value::Undefined,
                    vec![acc, val, Value::Number(index as f64), this.clone()],
                );
            }
            acc
        }
        "sort" => {
            let comparator = args.first().cloned().unwrap_or(Value::Undefined);
            if !comparator.is_undefined() && !comparator.is_callable() {
                throw_value(crate::intrinsics::type_error(
                    "the comparison function must be either a function or undefined",
                ));
            }
            // Holes are not part of the sorted items and undefined elements sort
            // after every defined one; neither is passed to the comparator.
            let mut sorted = Vec::new();
            let mut undefined = Vec::new();
            let mut holes = 0;
            for value in values.borrow().to_vec() {
                if is_array_hole(&value) {
                    holes += 1;
                } else if value.is_undefined() {
                    undefined.push(value);
                } else {
                    sorted.push(value);
                }
            }
            if comparator.is_undefined() {
                crate::js_sort::sort_by(&mut sorted, |left, right| {
                    crate::js_sort::compare_utf16(&left.to_js_string(), &right.to_js_string())
                });
            } else {
                crate::js_sort::sort_with_comparefn(&mut sorted, &comparator);
            }
            sorted.append(&mut undefined);
            sorted.extend(std::iter::repeat_with(array_hole).take(holes));
            let mut values = values.borrow_mut();
            values.replace_values(sorted);
            values.refresh_heap_accounting();
            this.clone()
        }
        "reverse" => {
            values.borrow_mut().reverse();
            this.clone()
        }
        "fill" => {
            let length = values.borrow().len();
            let start = array_index(args.get(1), length, 0);
            let end = array_index(args.get(2), length, length).max(start);
            let fill_value = arg(0);
            let mut values = values.borrow_mut();
            for idx in start..end {
                values.set_value(idx, fill_value.clone());
            }
            this.clone()
        }
        "flat" => {
            let depth = args
                .first()
                .map(|v| v.to_number().max(0.0) as usize)
                .unwrap_or(1);
            fn flatten(into: &mut Vec<Value>, items: &ArrayStorage, depth: usize) {
                for item in items.iter() {
                    if is_array_hole(&item) {
                        continue;
                    }
                    if depth > 0 {
                        if let Some(inner) = item.as_array() {
                            flatten(into, &inner.borrow(), depth - 1);
                            continue;
                        }
                    }
                    into.push(item);
                }
            }
            let mut out = Vec::new();
            flatten(&mut out, &values.borrow(), depth);
            Value::array(out)
        }
        "flatMap" => {
            let f = arg(0);
            let receiver = this_arg();
            let mut out = Vec::new();
            for (index, value) in snapshot().iter().enumerate() {
                if is_array_hole(value) {
                    continue;
                }
                let mapped = f.call(receiver.clone(), callback_args(value, index));
                if let Some(inner) = mapped.as_array() {
                    out.extend(inner.borrow().iter());
                } else {
                    out.push(mapped);
                }
            }
            Value::array(out)
        }
        "at" => {
            let values = values.borrow();
            let index = array_index(args.first(), values.len(), values.len());
            values
                .get(index)
                .map(array_slot_value)
                .unwrap_or(Value::Undefined)
        }
        _ => return None,
    })
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        if value.len() >= LONG_STRING_HEAP_BYTES {
            return Value::from_js_string(JsString::heap(value));
        }
        Value::from_js_string(JsString::intern(value))
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        if value.len() >= LONG_STRING_HEAP_BYTES {
            // Already owned: keep the buffer, free it with the last value.
            return Value::from_js_string(JsString::heap_owned(value));
        }
        Value::from_js_string(JsString::from(value))
    }
}

impl From<JsString> for Value {
    fn from(value: JsString) -> Self {
        Value::from_js_string(value)
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Value::Bool(value)
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Value::Number(value)
    }
}

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Value::Number(value as f64)
    }
}

macro_rules! impl_number_value_from {
    ($($ty:ty),* $(,)?) => {
        $(
            impl From<$ty> for Value {
                fn from(value: $ty) -> Self {
                    Value::Number(value as f64)
                }
            }
        )*
    };
}

impl_number_value_from!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);

impl From<Vec<Value>> for Value {
    fn from(value: Vec<Value>) -> Self {
        Value::array(value)
    }
}

#[macro_export]
macro_rules! js_object {
    ($($key:expr => $value:expr),* $(,)?) => {{
        let mut properties = ::std::collections::HashMap::new();
        $(properties.insert(($key).to_string(), $crate::Value::from($value));)*
        $crate::Value::object_literal(properties)
    }};
}

// ── Arithmetic / comparison operators ──────────────────────────────────

enum JsPiece {
    Stack([u8; 48], usize),
    Heap(String),
}

impl JsPiece {
    fn as_str(&self) -> &str {
        match self {
            JsPiece::Stack(bytes, len) => std::str::from_utf8(&bytes[..*len]).unwrap_or(""),
            JsPiece::Heap(text) => text.as_str(),
        }
    }
}

pub(crate) fn write_i64(value: i64, buf: &mut [u8]) -> usize {
    if value == 0 {
        buf[0] = b'0';
        return 1;
    }
    let negative = value < 0;
    let mut magnitude = value.unsigned_abs();
    let mut digits = [0u8; 20];
    let mut count = 0;
    while magnitude > 0 {
        digits[count] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        count += 1;
    }
    let mut out = 0;
    if negative {
        buf[out] = b'-';
        out += 1;
    }
    while count > 0 {
        count -= 1;
        buf[out] = digits[count];
        out += 1;
    }
    out
}

fn js_primitive_text(value: &Value) -> JsPiece {
    if value.is_null() {
        let mut bytes = [0u8; 48];
        bytes[..4].copy_from_slice(b"null");
        return JsPiece::Stack(bytes, 4);
    }
    if value.is_undefined() {
        let mut bytes = [0u8; 48];
        bytes[..9].copy_from_slice(b"undefined");
        return JsPiece::Stack(bytes, 9);
    }
    if let Some(flag) = value.as_bool() {
        let mut bytes = [0u8; 48];
        if flag {
            bytes[..4].copy_from_slice(b"true");
            return JsPiece::Stack(bytes, 4);
        }
        bytes[..5].copy_from_slice(b"false");
        return JsPiece::Stack(bytes, 5);
    }
    if let Some(number) = value.as_number() {
        if number.is_nan() {
            let mut bytes = [0u8; 48];
            bytes[..3].copy_from_slice(b"NaN");
            return JsPiece::Stack(bytes, 3);
        }
        if number.is_infinite() {
            let mut bytes = [0u8; 48];
            if number > 0.0 {
                bytes[..8].copy_from_slice(b"Infinity");
                return JsPiece::Stack(bytes, 8);
            }
            bytes[..9].copy_from_slice(b"-Infinity");
            return JsPiece::Stack(bytes, 9);
        }
        if number == 0.0 {
            let mut bytes = [0u8; 48];
            bytes[0] = b'0';
            return JsPiece::Stack(bytes, 1);
        }
        if number.fract() == 0.0 && number.abs() < i64::MAX as f64 {
            let mut bytes = [0u8; 48];
            let len = write_i64(number as i64, &mut bytes);
            return JsPiece::Stack(bytes, len);
        }
        return JsPiece::Heap(format!("{number}"));
    }
    JsPiece::Heap(value.to_js_string())
}

fn concat_js_values(left: &Value, right: &Value) -> Value {
    let left_owned = left.as_js_string();
    let right_owned = right.as_js_string();
    let left_fallback = left_owned.is_none().then(|| js_primitive_text(left));
    let right_fallback = right_owned.is_none().then(|| js_primitive_text(right));
    let left_text = left_owned
        .as_ref()
        .map(|text| text.as_str())
        .unwrap_or_else(|| left_fallback.as_ref().unwrap().as_str());
    let right_text = right_owned
        .as_ref()
        .map(|text| text.as_str())
        .unwrap_or_else(|| right_fallback.as_ref().unwrap().as_str());
    let total = left_text.len().saturating_add(right_text.len());
    if total <= 128 {
        let mut bytes = [0u8; 128];
        bytes[..left_text.len()].copy_from_slice(left_text.as_bytes());
        bytes[left_text.len()..total].copy_from_slice(right_text.as_bytes());
        let joined = std::str::from_utf8(&bytes[..total]).unwrap_or("");
        return concat_result(joined);
    }
    let mut owned = String::with_capacity(total);
    owned.push_str(left_text);
    owned.push_str(right_text);
    concat_owned(owned)
}

/// Concatenation results and owned `String` values (file contents, decoded
/// buffers, JSON text) at least this long are heap (`Rc`) strings rather
/// than page-interned ones: interned strings are never freed before a page
/// reset. See [`concat_js_values`] and `From<String> for Value`.
pub(crate) const LONG_STRING_HEAP_BYTES: usize = 128;

/// Concatenations up to this many bytes are interned, so identical results
/// share one page slot (as before #700). #700 stored them as page-local
/// sequential strings instead, which stopped that reuse and raised retained
/// string memory in Code-OSS. Longer results are heap strings.
const CONCAT_PAGE_LIMIT: usize = LONG_STRING_HEAP_BYTES;

fn concat_result(joined: &str) -> Value {
    // Single ASCII bytes reuse the intern table so `"" + ch` stays cheap.
    if joined.len() <= 1 {
        return Value::from_js_string(JsString::intern(joined));
    }
    if joined.len() > CONCAT_PAGE_LIMIT {
        return Value::String(JsString::heap(joined));
    }
    Value::from_js_string(JsString::intern(joined))
}

fn concat_owned(owned: String) -> Value {
    if owned.len() <= 1 {
        return Value::from_js_string(JsString::intern(&owned));
    }
    // V8 only internalizes strings used as keys; a concatenation result is a
    // fresh sequential string. Interning every result hashed and copied it
    // into the never-freed page arena, so `s = s + token` was quadratic.
    if owned.len() > CONCAT_PAGE_LIMIT {
        return Value::String(JsString::heap_owned(owned));
    }
    Value::from_js_string(JsString::intern(&owned))
}

impl Value {
    /// ECMAScript `+` (addition or string concatenation).
    pub fn js_add(&self, other: &Value) -> Value {
        if let (Some(lhs), Some(rhs)) = (self.as_number(), other.as_number()) {
            return Value::Number(lhs + rhs);
        }
        if self.is_string() || other.is_string() {
            concat_js_values(self, other)
        } else if let Some(value) = crate::bigint::add(self, other) {
            value
        } else {
            Value::Number(self.to_number() + other.to_number())
        }
    }

    pub fn js_sub(&self, other: &Value) -> Value {
        if let (Some(lhs), Some(rhs)) = (self.as_number(), other.as_number()) {
            return Value::Number(lhs - rhs);
        }
        if let Some(value) = crate::bigint::sub(self, other) {
            return value;
        }
        Value::Number(self.to_number() - other.to_number())
    }

    pub fn js_mul(&self, other: &Value) -> Value {
        if let (Some(lhs), Some(rhs)) = (self.as_number(), other.as_number()) {
            return Value::Number(lhs * rhs);
        }
        if let Some(value) = crate::bigint::mul(self, other) {
            return value;
        }
        Value::Number(self.to_number() * other.to_number())
    }

    pub fn js_div(&self, other: &Value) -> Value {
        if let (Some(lhs), Some(rhs)) = (self.as_number(), other.as_number()) {
            return Value::Number(lhs / rhs);
        }
        if let Some(value) = crate::bigint::div(self, other) {
            return value;
        }
        Value::Number(self.to_number() / other.to_number())
    }

    pub fn js_rem(&self, other: &Value) -> Value {
        if let (Some(lhs), Some(rhs)) = (self.as_number(), other.as_number()) {
            return Value::Number(crate::intrinsics::remainder_number(lhs, rhs));
        }
        if let Some(value) = crate::bigint::rem(self, other) {
            return value;
        }
        Value::Number(crate::intrinsics::remainder_number(
            self.to_number(),
            other.to_number(),
        ))
    }

    pub fn js_neg(&self) -> Value {
        if let Some(value) = self.as_number() {
            return Value::Number(-value);
        }
        if let Some(value) = crate::bigint::neg(self) {
            return value;
        }
        Value::Number(-self.to_number())
    }

    pub fn js_pow(&self, other: &Value) -> Value {
        if let (Some(lhs), Some(rhs)) = (self.as_number(), other.as_number()) {
            return Value::Number(lhs.powf(rhs));
        }
        if let Some(value) = crate::bigint::pow(self, other) {
            return value;
        }
        Value::Number(self.to_number().powf(other.to_number()))
    }

    // ── Bitwise operators ──

    pub fn js_bitor(&self, other: &Value) -> Value {
        if let Some(value) = crate::bigint::bitor(self, other) {
            return value;
        }
        Value::Number((self.to_i32() | other.to_i32()) as f64)
    }

    pub fn js_bitand(&self, other: &Value) -> Value {
        if let Some(value) = crate::bigint::bitand(self, other) {
            return value;
        }
        Value::Number((self.to_i32() & other.to_i32()) as f64)
    }

    pub fn js_bitxor(&self, other: &Value) -> Value {
        if let Some(value) = crate::bigint::bitxor(self, other) {
            return value;
        }
        Value::Number((self.to_i32() ^ other.to_i32()) as f64)
    }

    pub fn js_bitnot(&self) -> Value {
        if let Some(value) = crate::bigint::bitnot(self) {
            return value;
        }
        Value::Number((!self.to_i32()) as f64)
    }

    pub fn js_shl(&self, other: &Value) -> Value {
        if let Some(value) = crate::bigint::shift_left(self, other) {
            return value;
        }
        let shift = (other.to_i32() as u32) & 0x1f;
        Value::Number((self.to_i32() << shift) as f64)
    }

    pub fn js_shr(&self, other: &Value) -> Value {
        if let Some(value) = crate::bigint::shift_right(self, other) {
            return value;
        }
        let shift = (other.to_i32() as u32) & 0x1f;
        Value::Number((self.to_i32() >> shift) as f64)
    }

    pub fn js_ushr(&self, other: &Value) -> Value {
        if crate::bigint::get(self).is_some() || crate::bigint::get(other).is_some() {
            crate::throw_value(type_error("BigInts have no unsigned right shift"));
        }
        let shift = (other.to_i32() as u32) & 0x1f;
        Value::Number(((self.to_i32() as u32) >> shift) as f64)
    }

    /// ECMAScript `===` (strict equality).
    pub fn strict_eq(&self, other: &Value) -> bool {
        if let Some(equal) = crate::intrinsics::dom_nodes_equal(self, other) {
            return equal;
        }
        if let Some(equal) = crate::bigint::equals(self, other) {
            return equal;
        }
        match (self, other) {
            (Value::Imm(a), Value::Imm(b)) => {
                match (a.as_number(), b.as_number()) {
                    (Some(x), Some(y)) => x == y, // NaN !== NaN
                    // Page-local sequential strings may hold equal text in
                    // different handles; `===` compares contents.
                    (None, None) => a == b,
                    _ => false,
                }
            }
            (left, right) if Value::array_identity_eq(left, right) => true,
            (left, right) if Value::object_identity_eq(left, right) => true,
            (left, right) if Value::function_identity_eq(left, right) => true,
            _ => match (self.as_js_string(), other.as_js_string()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        }
    }

    /// ECMAScript SameValueZero (Map/Set key equality): strict equality for
    /// primitives except NaN equals NaN and -0 equals +0; Array/Object keys
    /// compare by reference identity (`Rc` pointer), Function keys by shared
    /// closure identity (clones of one function value are the same key).
    pub fn same_value_zero(&self, other: &Value) -> bool {
        if let Some(equal) = crate::intrinsics::dom_nodes_equal(self, other) {
            return equal;
        }
        if let Some(equal) = crate::bigint::equals(self, other) {
            return equal;
        }
        match (self, other) {
            (Value::Imm(a), Value::Imm(b)) => match (a.as_number(), b.as_number()) {
                (Some(x), Some(y)) => x == y || (x.is_nan() && y.is_nan()),
                (None, None) => a == b,
                _ => false,
            },
            (left, right) if Value::array_identity_eq(left, right) => true,
            (left, right) if Value::object_identity_eq(left, right) => true,
            (left, right) if Value::function_identity_eq(left, right) => true,
            _ => match (self.as_js_string(), other.as_js_string()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        }
    }

    /// ECMAScript `==` (abstract equality — simplified).
    pub fn abstract_eq(&self, other: &Value) -> bool {
        if self.live_dom_node().is_some() || other.live_dom_node().is_some() {
            return self.strict_eq(other);
        }
        match (self.unpack(), other.unpack()) {
            (ValueUnpack::Undefined, ValueUnpack::Undefined)
            | (ValueUnpack::Null, ValueUnpack::Null)
            | (ValueUnpack::Bool(_), ValueUnpack::Bool(_))
            | (ValueUnpack::Number(_), ValueUnpack::Number(_))
            | (ValueUnpack::String(_), ValueUnpack::String(_))
            | (ValueUnpack::Array(_), ValueUnpack::Array(_))
            | (ValueUnpack::Object(_), ValueUnpack::Object(_))
            | (ValueUnpack::Function(_), ValueUnpack::Function(_)) => self.strict_eq(other),
            (ValueUnpack::Null, ValueUnpack::Undefined)
            | (ValueUnpack::Undefined, ValueUnpack::Null) => true,
            (ValueUnpack::Number(_), ValueUnpack::String(_)) => {
                self.strict_eq(&Value::Number(other.to_number()))
            }
            (ValueUnpack::String(_), ValueUnpack::Number(_)) => {
                Value::Number(self.to_number()).strict_eq(other)
            }
            (ValueUnpack::Bool(_), _) => Value::Number(self.to_number()).abstract_eq(other),
            (_, ValueUnpack::Bool(_)) => self.abstract_eq(&Value::Number(other.to_number())),
            // ToPrimitive on a `String` wrapper yields its [[StringData]].
            (ValueUnpack::Object(_), ValueUnpack::String(_) | ValueUnpack::Number(_)) => {
                crate::builtins::string_wrapper_data(self)
                    .is_some_and(|data| data.abstract_eq(other))
            }
            (ValueUnpack::String(_) | ValueUnpack::Number(_), ValueUnpack::Object(_)) => {
                crate::builtins::string_wrapper_data(other)
                    .is_some_and(|data| self.abstract_eq(&data))
            }
            _ => false,
        }
    }

    pub fn js_lt(&self, other: &Value) -> bool {
        if let Some(ordering) = crate::bigint::compare(self, other) {
            return ordering.is_lt();
        }
        match (self, other) {
            (left, right) if left.is_string() && right.is_string() => {
                left.as_js_string() < right.as_js_string()
            }
            _ => self.to_number() < other.to_number(),
        }
    }

    pub fn js_gt(&self, other: &Value) -> bool {
        if let Some(ordering) = crate::bigint::compare(self, other) {
            return ordering.is_gt();
        }
        match (self, other) {
            (left, right) if left.is_string() && right.is_string() => {
                left.as_js_string() > right.as_js_string()
            }
            _ => self.to_number() > other.to_number(),
        }
    }

    pub fn js_le(&self, other: &Value) -> bool {
        if let Some(ordering) = crate::bigint::compare(self, other) {
            return !ordering.is_gt();
        }
        match (self, other) {
            (left, right) if left.is_string() && right.is_string() => {
                left.as_js_string() <= right.as_js_string()
            }
            _ => self.to_number() <= other.to_number(),
        }
    }

    pub fn js_ge(&self, other: &Value) -> bool {
        if let Some(ordering) = crate::bigint::compare(self, other) {
            return !ordering.is_lt();
        }
        match (self, other) {
            (left, right) if left.is_string() && right.is_string() => {
                left.as_js_string() >= right.as_js_string()
            }
            _ => self.to_number() >= other.to_number(),
        }
    }

    pub fn js_not(&self) -> Value {
        Value::Bool(!self.to_bool())
    }
}

// ── Display ────────────────────────────────────────────────────────────

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_js_string())
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(id) = self.live_dom_node() {
            return write!(f, "Dom({id})");
        }
        match self.unpack() {
            ValueUnpack::Undefined => write!(f, "undefined"),
            ValueUnpack::Null => write!(f, "null"),
            ValueUnpack::Bool(b) => write!(f, "{b}"),
            ValueUnpack::Number(n) => write!(f, "{n}"),
            ValueUnpack::String(s) => write!(f, "{s:?}"),
            ValueUnpack::Array(arr) => write!(f, "{:?}", &*arr.borrow()),
            ValueUnpack::Object(_) => write!(f, "{{...}}"),
            ValueUnpack::Function(_) => write!(f, "[Function]"),
        }
    }
}

/// Standalone `type_of` function matching the generated code's `type_of(expr)` calls.
pub fn type_of(val: &Value) -> Value {
    Value::string(val.type_of())
}

/// An Error-shaped object (`{ message }`) for runtime failures. Compiled JS
/// raises exceptions via `std::panic::panic_any`; builtins that need to
/// signal a JS exception (invalid JSON, circular structures, bad URLs)
/// build one of these and [`throw_value`] it so compiled `try/catch` sees
/// a JS-style error value.
pub(crate) fn js_error(message: &str) -> Value {
    let mut properties = HashMap::new();
    properties.insert("message".to_string(), Value::string(message));
    Value::object(properties)
}

/// Panic payload for JS exceptions.
///
/// `std::panic::panic_any` requires a `Send` payload and `Value` is not
/// `Send` (it holds `Rc`s), so JS `throw` cannot panic with a bare
/// `Value`. This newtype wraps it; the `Send` impl is sound here because
/// the runtime is single-threaded — the payload only ever travels from a
/// `throw_value` call site to a `catch_unwind` on the same thread.
pub struct PanicValue(pub Value);

// SAFETY: w3cos values are single-threaded by design (Rc/RefCell
// everywhere); the wrapper never crosses an actual thread boundary.
unsafe impl Send for PanicValue {}

/// Raise a JS exception: `throw value` in compiled code and in builtins.
/// Unwinds until a `catch_unwind` (compiled `try/catch`, or the promise
/// reaction runner, which turns it into a rejection).
pub fn throw_value(value: Value) -> ! {
    // Debug channel: W3COS_JS_CONSOLE=1 prints thrown values (incl. Error
    // objects with message/stack props) before unwinding — without it an
    // uncaught JS throw only shows Rust's opaque "Box<dyn Any>".
    if std::env::var_os("W3COS_JS_CONSOLE").is_some() {
        let message = value.get_property("message");
        let diagnostics = value.get_property("diagnostics");
        let detail = if !diagnostics.is_undefined() {
            crate::json::stringify(vec![diagnostics]).to_js_string()
        } else if message.is_undefined() {
            value.to_js_string()
        } else {
            message.to_js_string()
        };
        eprintln!("[js.throw] {detail}");
        if let Some(patterns) = std::env::var_os("W3COS_THROW_BT") {
            let patterns = patterns.to_string_lossy().into_owned();
            if patterns
                .split('|')
                .any(|p| !p.is_empty() && detail.contains(p))
            {
                eprintln!(
                    "[js.throw.bt]\n{}",
                    std::backtrace::Backtrace::force_capture()
                );
            }
        }
    }
    std::panic::panic_any(PanicValue(value))
}

/// JS completion record used by AOT state machines: `Ok` is normal
/// completion, `Err` is throw.
///
/// Prefer returning [`Completion`] from host/TDZ helpers when the caller can
/// propagate `Err` (AOT `run`, VM ops). [`throw_value`] remains the ABI for
/// `Value`-returning host callbacks that cannot change signature yet.
pub type Completion = Result<Value, Value>;

/// Re-raise a Throw completion through the legacy panic ABI.
pub fn unwrap_or_throw(completion: Completion) -> Value {
    match completion {
        Ok(value) => value,
        Err(exception) => throw_value(exception),
    }
}

fn panic_payload_to_throw(payload: Box<dyn std::any::Any + Send>) -> Value {
    if let Some(value) = payload.downcast_ref::<PanicValue>() {
        value.0.clone()
    } else {
        std::panic::resume_unwind(payload)
    }
}

/// Catch a [`throw_value`] panic as a Throw completion. Non-JS panics resume.
pub fn catch_js<F: FnOnce() -> Value>(f: F) -> Completion {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => Ok(value),
        Err(payload) => Err(panic_payload_to_throw(payload)),
    }
}

/// Like [`catch_js`], but the closure may itself return a completion.
pub fn catch_js_result<T, F: FnOnce() -> Result<T, Value>>(f: F) -> Result<T, Value> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => Err(panic_payload_to_throw(payload)),
    }
}

/// ECMAScript WhiteSpace and LineTerminator code points (String.prototype.trim*).
fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

/// `String.prototype.replaceAll` with a string search value
/// (StringIndexOf over UTF-16 positions, GetSubstitution for `$` patterns).
fn string_replace_all(input: &str, search: &str, replacement: &Value) -> String {
    let mut positions = Vec::new();
    if search.is_empty() {
        positions.extend(input.char_indices().map(|(byte, _)| byte));
        positions.push(input.len());
    } else {
        let mut from = 0;
        while let Some(found) = input[from..].find(search) {
            positions.push(from + found);
            from += found + search.len();
        }
    }
    if positions.is_empty() {
        return input.to_string();
    }
    let template = (!replacement.is_callable()).then(|| replacement.to_js_string());
    let mut out = String::with_capacity(input.len());
    let mut end = 0;
    for byte in positions {
        out.push_str(&input[end..byte]);
        let matched_end = byte + search.len();
        match &template {
            None => {
                let result = replacement.call(
                    Value::Undefined,
                    vec![
                        Value::from(search),
                        Value::Number(input[..byte].encode_utf16().count() as f64),
                        Value::from(input),
                    ],
                );
                out.push_str(&result.to_js_string());
            }
            Some(template) => {
                let mut chars = template.chars().peekable();
                while let Some(c) = chars.next() {
                    if c != '$' {
                        out.push(c);
                        continue;
                    }
                    match chars.peek() {
                        Some('$') => {
                            out.push('$');
                            chars.next();
                        }
                        Some('&') => {
                            out.push_str(search);
                            chars.next();
                        }
                        Some('`') => {
                            out.push_str(&input[..byte]);
                            chars.next();
                        }
                        Some('\'') => {
                            out.push_str(&input[matched_end..]);
                            chars.next();
                        }
                        _ => out.push('$'),
                    }
                }
            }
        }
        end = matched_end;
    }
    out.push_str(&input[end..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave2_empty_aot_captures_are_not_boxed() {
        fn factory(_this: Value, _args: &[Value], captures: &AotCaptureMap) -> Value {
            Value::Number(captures.len() as f64)
        }
        assert_eq!(std::mem::size_of::<FunctionBodyPayload>(), 16);
        assert_eq!(std::mem::size_of::<FunctionData>(), 32);
        assert_eq!(std::mem::size_of::<AotCaptureMap>(), 8);
        assert_eq!(std::mem::size_of::<PackedCapture>(), 8);
        let empty = FunctionData::from_aot(factory, AotCaptureMap::new());
        match empty.body_ref() {
            FunctionBodyRef::Aot { captures, .. } => {
                assert!(captures.is_empty());
                assert_eq!(captures.capacity(), 0);
            }
            _ => panic!("AOT body"),
        }
        assert_eq!(empty.call(Value::Undefined, Vec::new()), Value::Number(0.0));
        assert_eq!(empty.call_slice(Value::Undefined, &[]), Value::Number(0.0));
        let mut map = AotCaptureMap::with_capacity(8);
        map.insert(
            3,
            AotCapture::Number(Rc::new(std::cell::Cell::new(Some(1.0)))),
        );
        let full = FunctionData::from_aot(factory, map);
        match full.body_ref() {
            FunctionBodyRef::Aot { captures, .. } => {
                assert_eq!(captures.len(), 1);
                assert_eq!(captures.capacity(), 1, "from_aot trims slack");
            }
            _ => panic!("AOT body"),
        }
        assert_eq!(full.call(Value::Undefined, Vec::new()), Value::Number(1.0));
    }

    fn function_accessors_round_trip_and_release_replaced_values() {
        let getter_payload = Rc::new(RefCell::new(ArrayStorage::new(Vec::new())));
        let function = FunctionData::new(|_, _| Value::Undefined);
        assert!(function.accessor("x").is_none());
        assert!(!function.remove_accessor("x"));
        function.define_accessor("x", Some(Value::Array(Rc::clone(&getter_payload))), None);
        assert_eq!(Rc::strong_count(&getter_payload), 2);
        let (getter, setter) = function.accessor("x").expect("accessor");
        assert!(matches!(getter, Value::Array(_)));
        assert!(matches!(setter, Value::Imm(_)));
        drop(getter);
        // Replacing the getter releases the old one; the setter side is kept.
        function.define_accessor("x", Some(Value::Number(1.0)), Some(Value::Number(2.0)));
        assert_eq!(Rc::strong_count(&getter_payload), 1);
        function.define_accessor("x", None, Some(Value::Number(3.0)));
        let (getter, setter) = function.accessor("x").expect("accessor");
        assert_eq!(getter.to_number(), 1.0);
        assert_eq!(setter.to_number(), 3.0);
        assert!(function.remove_accessor("x"));
        assert!(function.accessor("x").is_none());
    }

    #[test]
    fn array_callbacks_honor_this_arg_and_tolerate_mutation() {
        let receiver = Value::object(HashMap::new());
        receiver.set_property("k", Value::Number(2.0));
        let array = Value::array(vec![
            Value::Number(1.0),
            Value::Number(2.0),
            Value::Number(3.0),
        ]);
        let times_k = Value::function(|this, args| {
            Value::Number(args[0].to_number() * this.get_property("k").to_number())
        });
        let above_k = Value::function(|this, args| {
            Value::Bool(args[0].to_number() > this.get_property("k").to_number())
        });
        let mapped = array.call_method("map", vec![times_k, receiver.clone()]);
        assert_eq!(mapped.call_method("join", vec![]).to_js_string(), "2,4,6");
        let filtered = array.call_method("filter", vec![above_k.clone(), receiver.clone()]);
        assert_eq!(filtered.call_method("join", vec![]).to_js_string(), "3");
        assert!(
            array
                .call_method("some", vec![above_k.clone(), receiver.clone()])
                .to_bool()
        );
        assert_eq!(
            array
                .call_method("find", vec![above_k.clone(), receiver.clone()])
                .to_number(),
            3.0
        );
        assert_eq!(
            array
                .call_method("findIndex", vec![above_k, receiver.clone()])
                .to_number(),
            2.0
        );
        // forEach with a receiver that pushes onto the iterated array.
        let target = array.clone();
        let seen = Rc::new(std::cell::Cell::new(0.0));
        let sum = seen.clone();
        let push_and_sum = Value::function(move |this, args| {
            sum.set(sum.get() + args[0].to_number() * this.get_property("k").to_number());
            target.call_method("push", vec![Value::Number(0.0)]);
            Value::Undefined
        });
        array.call_method("forEach", vec![push_and_sum, receiver]);
        assert_eq!(seen.get(), 12.0);
        assert_eq!(array.get_property("length").to_number(), 6.0);
    }

    #[test]
    fn explicit_receiver_lookup_preserves_undefined_and_proxy_exception() {
        let receiver = Value::object(HashMap::new());
        let prototype = Value::object(HashMap::new());
        let calls = Rc::new(std::cell::Cell::new(0));
        let seen = calls.clone();
        let expected = receiver.clone();
        prototype.set_property(
            "__w3cos_getter_probe",
            Value::function(move |this, _| {
                assert!(this.strict_eq(&expected));
                seen.set(seen.get() + 1);
                Value::Undefined
            }),
        );
        assert!(
            prototype
                .get_property_with_receiver("probe", &receiver)
                .is_undefined()
        );
        assert_eq!(calls.get(), 1);
        let expected = receiver.clone();
        let trap = crate::ProxyBuilder::new()
            .get(move |_, _, actual| {
                assert!(actual.strict_eq(&expected));
                actual.set_property("side", Value::Number(7.0));
                crate::throw_value(Value::string("receiver-token"))
            })
            .build();
        let proxy = Value::Object(Rc::new(RefCell::new(crate::JsObject::with_proxy(
            HashMap::new(),
            trap,
        ))));
        let thrown =
            crate::catch_js(|| proxy.get_property_with_receiver("probe", &receiver)).unwrap_err();
        assert_eq!(thrown, Value::string("receiver-token"));
        assert_eq!(receiver.get_property("side"), Value::Number(7.0));
    }

    #[test]
    fn internal_js_string_round_trips_isolated_and_paired_surrogates() {
        let units = [0xd83c, 0xdf20, 0xd83c, b'A' as u16, 0xdf20];
        let encoded = js_string_from_utf16_units(&units);
        assert_eq!(js_string_utf16_units(&encoded), units);
        assert!(encoded.starts_with('🌠'));
    }

    fn assert_copy<T: Copy>(value: T) -> T {
        value
    }

    /// Immediates are a Copy tagged word: clone is a register move, no `Rc`,
    /// no allocation. Heap strings/arrays/objects/functions stay as pointers.
    #[test]
    fn catch_js_and_unwrap_or_throw_round_trip_js_exceptions() {
        let thrown = catch_js(|| throw_value(Value::string("boom")));
        assert_eq!(thrown, Err(Value::string("boom")));
        let ok = catch_js(|| Value::Number(1.0));
        assert_eq!(ok, Ok(Value::Number(1.0)));
        assert_eq!(unwrap_or_throw(Ok(Value::Number(2.0))), Value::Number(2.0));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unwrap_or_throw(Err(Value::string("again")))
        }));
        let payload = panicked.expect_err("unwrap_or_throw must use throw_value ABI");
        let value = payload
            .downcast_ref::<PanicValue>()
            .expect("PanicValue")
            .0
            .clone();
        assert_eq!(value, Value::string("again"));
    }

    #[test]
    fn immediates_are_copy_tagged_words_without_allocation() {
        assert_eq!(std::mem::size_of::<Immediate>(), 8);
        assert_eq!(std::mem::size_of::<Value>(), 16);
        assert_eq!(std::mem::size_of::<JsString>(), 16);
        assert_eq!(std::mem::size_of::<Option<Value>>(), 16);
        assert!(!std::mem::needs_drop::<Immediate>());
        let undef = assert_copy(Immediate::UNDEFINED);
        let null = assert_copy(Immediate::NULL);
        let flag = assert_copy(Immediate::from_bool(true));
        let num = assert_copy(Immediate::from_number(42.0));
        let nan = assert_copy(Immediate::from_number(f64::NAN));
        assert!(undef.is_undefined());
        assert!(null.is_null());
        assert_eq!(flag.as_bool(), Some(true));
        assert_eq!(num.as_number(), Some(42.0));
        assert!(nan.as_number().unwrap().is_nan());
        // Payload NaNs collapse to the canonical quiet-NaN so tags stay unique.
        assert_eq!(
            nan.bits(),
            Immediate::from_number(f64::from_bits(0x7FF8_0000_0000_0001)).bits()
        );

        let a = Value::Undefined;
        let b = a.clone();
        assert!(b.is_undefined());
        // Clone of an immediate Value does not allocate: the Imm arm is Copy.
        match a {
            Value::Imm(word) => {
                let copied = assert_copy(word);
                assert!(copied.is_undefined());
            }
            _ => panic!("undefined must be the tagged immediate word"),
        }
        match Value::Bool(false) {
            Value::Imm(word) => assert_eq!(assert_copy(word).as_bool(), Some(false)),
            _ => panic!("bool must be the tagged immediate word"),
        }
        match Value::Number(-0.0) {
            Value::Imm(word) => assert_eq!(
                assert_copy(word).as_number().unwrap().to_bits(),
                (-0.0_f64).to_bits()
            ),
            _ => panic!("number must be the tagged immediate word"),
        }
        // Direct String-arm construction stays an enum variant; page-
        // interned strings created via Value::string are packed below.
        assert!(
            Value::String(JsString::intern("heap-or-intern"))
                .as_immediate()
                .is_none()
        );
        match Value::string("imm-intern") {
            Value::Imm(word) => {
                let copied = assert_copy(word);
                assert!(copied.is_interned_string());
                assert_eq!(std::mem::size_of_val(&copied), 8);
                assert!(!std::mem::needs_drop::<Immediate>());
            }
            _ => panic!("page-interned string must be the tagged immediate word"),
        }
        match Value::array(vec![]) {
            Value::Imm(word) => {
                assert!(word.is_array_handle());
                assert!(!std::mem::needs_drop::<Immediate>());
            }
            _ => panic!("Value::array must pack a page-arena handle"),
        }
        match Value::object(HashMap::new()) {
            Value::Imm(word) => {
                assert!(word.is_object_handle());
                assert!(!std::mem::needs_drop::<Immediate>());
            }
            _ => panic!("Value::object must pack a page-arena handle"),
        }
        match Value::function(|_, _| Value::Undefined) {
            Value::Imm(word) => {
                assert!(word.is_function_handle());
                assert!(!std::mem::needs_drop::<Immediate>());
            }
            _ => panic!("Value::function must pack a page-arena handle"),
        }
    }

    #[test]
    fn type_coercion() {
        assert_eq!(Value::Undefined.to_bool(), false);
        assert_eq!(Value::Null.to_bool(), false);
        assert_eq!(Value::Bool(false).to_bool(), false);
        assert_eq!(Value::Number(0.0).to_bool(), false);
        assert_eq!(Value::String("".into()).to_bool(), false);
        assert_eq!(Value::Number(1.0).to_bool(), true);
        assert_eq!(Value::String("x".into()).to_bool(), true);
    }

    #[test]
    fn type_of_values() {
        assert_eq!(Value::Undefined.type_of(), "undefined");
        assert_eq!(Value::Null.type_of(), "object");
        assert_eq!(Value::Number(42.0).type_of(), "number");
        assert_eq!(Value::String("hi".into()).type_of(), "string");
        assert_eq!(Value::Bool(true).type_of(), "boolean");
        assert_eq!(
            Value::callable(HashMap::new(), |_, _| Value::Undefined).type_of(),
            "function"
        );
        assert_eq!(
            Value::String("__w3cos_symbol_for:react.element".into()).type_of(),
            "symbol"
        );
    }

    #[test]
    fn sparse_array_slots_are_absent_but_iterate_as_undefined() {
        let array = Value::array(vec![
            Value::Number(1.0),
            Value::Undefined,
            Value::Number(3.0),
        ]);
        assert_eq!(array.delete_property("1"), Value::Bool(true));

        assert_eq!(array.get_property("length"), Value::Number(3.0));
        assert!(array.get_property("1").is_undefined());
        assert_eq!(Value::string("1").js_in(&array), Value::Bool(false));
        assert_eq!(
            array.call_method("hasOwnProperty", vec![Value::string("1")]),
            Value::Bool(false)
        );
        assert_eq!(
            array.iter().collect::<Vec<_>>(),
            vec![Value::Number(1.0), Value::Undefined, Value::Number(3.0)]
        );
        assert_eq!(array.to_js_string(), "1,,3");
        assert_eq!(
            crate::json::stringify(vec![array.clone()]),
            Value::string("[1,null,3]")
        );
        assert_eq!(crate::builtins::object_keys(&array).to_js_string(), "0,2");
        assert_eq!(crate::intrinsics::for_in_keys(&array).to_js_string(), "0,2");
        let copied = Value::object(HashMap::new());
        crate::intrinsics::copy_data_properties(&copied, &array);
        assert_eq!(
            copied.call_method("hasOwnProperty", vec![Value::string("1")]),
            Value::Bool(false)
        );
        assert_eq!(copied.get_property("2"), Value::Number(3.0));

        let visited = Rc::new(RefCell::new(Vec::new()));
        let callback_visited = Rc::clone(&visited);
        array.call_method(
            "forEach",
            vec![Value::function(move |_, arguments| {
                callback_visited
                    .borrow_mut()
                    .push(arguments[1].to_number() as usize);
                Value::Undefined
            })],
        );
        assert_eq!(visited.borrow().as_slice(), &[0, 2]);

        let mapped = array.call_method(
            "map",
            vec![Value::function(|_, arguments| arguments[0].clone())],
        );
        assert_eq!(Value::string("1").js_in(&mapped), Value::Bool(false));

        array.set_property("5", Value::Number(6.0));
        assert_eq!(array.get_property("length"), Value::Number(6.0));
        assert_eq!(Value::string("4").js_in(&array), Value::Bool(false));
    }

    #[test]
    fn array_fill_materializes_sparse_slots_and_honors_bounds() {
        let array = crate::builtins::array_value().call(Value::Undefined, vec![Value::Number(4.0)]);
        assert!(array.call_method("fill", vec![Value::string("x")]) == array);
        assert_eq!(array.to_js_string(), "x,x,x,x");

        array.call_method(
            "fill",
            vec![Value::string("y"), Value::Number(1.0), Value::Number(-1.0)],
        );
        assert_eq!(array.to_js_string(), "x,y,y,x");
    }

    #[test]
    fn plain_objects_expose_has_own_property() {
        let object = crate::js_object! {
            "present" => Value::Undefined,
        };
        assert!(
            object
                .call_method("hasOwnProperty", vec![Value::from("present")])
                .to_bool()
        );
        assert!(
            !object
                .call_method("hasOwnProperty", vec![Value::from("missing")])
                .to_bool()
        );
    }

    #[test]
    fn proxy_has_own_property_observes_the_descriptor_trap() {
        let handler = crate::ProxyBuilder::new()
            .get_own_property_descriptor(|_, key| {
                if key == "virtual" {
                    Value::object(HashMap::from([(
                        "configurable".to_string(),
                        Value::Bool(true),
                    )]))
                } else {
                    Value::Undefined
                }
            })
            .build();
        let proxy = Value::Object(Rc::new(RefCell::new(crate::JsObject::with_proxy(
            HashMap::new(),
            handler,
        ))));

        assert!(
            proxy
                .call_method("hasOwnProperty", vec![Value::string("virtual")])
                .to_bool()
        );
        assert!(
            !proxy
                .call_method("hasOwnProperty", vec![Value::string("missing")])
                .to_bool()
        );
    }

    #[test]
    fn proxy_set_trap_can_reenter_the_receiver() {
        let handler = crate::ProxyBuilder::new()
            .set(|_target, _key, _value, receiver| {
                assert_eq!(receiver.get_property("marker"), Value::string("ready"));
                true
            })
            .build();
        let proxy = Value::Object(Rc::new(RefCell::new(crate::JsObject::with_proxy(
            HashMap::from([("marker".to_string(), Value::string("ready"))]),
            handler,
        ))));

        assert!(proxy.try_set_property("textContent", Value::string("updated")));
    }

    #[test]
    fn proxy_get_can_redefine_the_receiver_without_a_borrow() {
        let handler = crate::ProxyBuilder::new()
            .get(|target, key, receiver| {
                if key == "probe" {
                    crate::class::define_property(
                        receiver,
                        "side",
                        &crate::js_object! { "value" => Value::Number(7.0) },
                    );
                    return Value::Number(3.0);
                }
                target.get_property(key)
            })
            .build();
        let proxy = Value::Object(Rc::new(RefCell::new(crate::JsObject::with_proxy(
            HashMap::new(),
            handler,
        ))));
        assert_eq!(proxy.get_property("probe"), Value::Number(3.0));
        assert_eq!(proxy.get_property("side"), Value::Number(7.0));
    }

    #[test]
    fn proxy_get_undefined_does_not_fall_through_to_target_getter() {
        let called = Rc::new(std::cell::Cell::new(0));
        let getter_called = Rc::clone(&called);
        let getter = Value::function(move |_, _| {
            getter_called.set(getter_called.get() + 1);
            Value::Number(9.0)
        });
        let handler = crate::ProxyBuilder::new()
            .get(|_, _, _| Value::Undefined)
            .build();
        let proxy = Value::Object(Rc::new(RefCell::new(crate::JsObject::with_proxy(
            HashMap::from([("__w3cos_getter_probe".into(), getter)]),
            handler,
        ))));
        assert!(proxy.get_property("probe").is_undefined());
        assert_eq!(called.get(), 0);
    }

    #[test]
    fn own_accessor_shadows_an_inherited_callable() {
        let object = Value::object(HashMap::new());
        let prototype = crate::js_object! {
            "probe" => Value::function(|_, _| Value::string("inherited")),
        };
        crate::class::set_prototype_of(&object, &prototype);
        crate::class::define_property(
            &object,
            "probe",
            &crate::js_object! {
                "get" => Value::function(|receiver, _| {
                    receiver.set_property("side", Value::Bool(true));
                    Value::function(|this, _| this.get_property("side"))
                }),
            },
        );
        assert_eq!(object.call_method("probe", vec![]), Value::Bool(true));
    }

    #[test]
    fn arithmetic() {
        let a = Value::Number(10.0);
        let b = Value::Number(3.0);
        assert_eq!(a.js_add(&b).to_number(), 13.0);
        assert_eq!(a.js_sub(&b).to_number(), 7.0);
        assert_eq!(a.js_mul(&b).to_number(), 30.0);
    }

    #[test]
    fn string_concat() {
        let a = Value::String("hello".into());
        let b = Value::Number(42.0);
        let joined = a.js_add(&b);
        assert_eq!(joined.to_js_string(), "hello42");
        assert!(joined.strict_eq(&Value::from("hello42")));
        let mut grown = Value::from("");
        for ch in ["a", "b", "c"] {
            grown = grown.js_add(&Value::from(ch));
        }
        assert_eq!(grown.to_js_string(), "abc");
        assert!(
            joined
                .as_js_string()
                .expect("concatenated string")
                .page_handle()
                .is_some(),
            "short concatenation results stay page-local"
        );
    }

    #[test]
    fn string_repeat_and_padding_follow_ecmascript() {
        let s = Value::from("ab");
        assert_eq!(
            s.call_method("repeat", vec![Value::from(3.0)])
                .to_js_string(),
            "ababab"
        );
        assert_eq!(
            s.call_method("repeat", vec![Value::from(0.0)])
                .to_js_string(),
            ""
        );
        assert_eq!(
            s.call_method("padStart", vec![Value::from(5.0), Value::from("xy")])
                .to_js_string(),
            "xyxab"
        );
        assert_eq!(
            s.call_method("padEnd", vec![Value::from(4.0)])
                .to_js_string(),
            "ab  "
        );
        assert_eq!(
            s.call_method("padStart", vec![Value::from(1.0)])
                .to_js_string(),
            "ab"
        );
    }

    #[test]
    fn object_define_property_from_js_defaults_to_non_enumerable() {
        let exports = Value::object(HashMap::new());
        exports.set_property("plain", Value::from(2.0));
        let flag = Value::object(HashMap::from([("value".into(), Value::Bool(true))]));
        crate::class::define_property_from_js(&exports, "__esModule", &flag);
        let getter = Value::object(HashMap::from([
            ("enumerable".into(), Value::Bool(true)),
            ("get".into(), Value::function(|_, _| Value::from(1.0))),
        ]));
        crate::class::define_property_from_js(&exports, "g", &getter);
        let keys = crate::builtins::object_keys(&exports);
        assert_eq!(keys.to_js_string(), "plain,g");
        assert!(exports.get_property("__esModule").to_bool());
        assert_eq!(
            crate::json::stringify(vec![exports.clone()]).to_js_string(),
            r#"{"plain":2,"g":1}"#
        );
        // Redefining an existing property keeps its enumerability.
        crate::class::define_property_from_js(
            &exports,
            "plain",
            &Value::object(HashMap::from([("value".into(), Value::from(3.0))])),
        );
        assert_eq!(
            crate::builtins::object_keys(&exports).to_js_string(),
            "plain,g"
        );
    }

    #[test]
    fn strings_expose_symbol_iterator_as_a_property() {
        let text = Value::string("A😀b");
        let method = text.get_property("__w3cos_symbol_iterator");
        assert!(method.is_callable());
        let proto = crate::builtins::string_value().get_property("prototype");
        assert_eq!(proto.get_property("__w3cos_symbol_iterator"), method);
        let iterator = method.call(text.clone(), vec![]);
        let values: Vec<String> = iterator.iter().map(|v| v.to_js_string()).collect();
        assert_eq!(values, ["A", "😀", "b"]);
        // `for...of` keeps the native path, and honours an override.
        assert_eq!(text.iter().count(), 3);
        proto.set_property(
            "__w3cos_symbol_iterator",
            Value::function(|_, _| {
                Value::array(vec![Value::string("z")])
                    .call_method("__w3cos_symbol_iterator", vec![])
            }),
        );
        let overridden: Vec<String> = text.iter().map(|v| v.to_js_string()).collect();
        proto.set_property("__w3cos_symbol_iterator", method);
        assert_eq!(overridden, ["z"]);
        assert!(crate::builtins::string_iterator_is_builtin());
    }

    #[test]
    fn every_string_prototype_builtin_dispatches_without_recursion() {
        let proto = crate::builtins::string_value().get_property("prototype");
        let receiver = Value::from(" aXa ");
        for &(name, _) in crate::builtins::STRING_METHODS {
            let method = proto.get_property(name);
            assert!(method.is_callable(), "{name}");
            let args = match name {
                "replace" | "replaceAll" => vec![Value::from("a"), Value::from("b")],
                "match" | "matchAll" | "search" | "split" => vec![Value::from("a")],
                _ => vec![Value::from("a")],
            };
            // Must return or throw a JS error, never overflow the stack.
            let _ = catch_js(|| method.call(receiver.clone(), args));
        }
        let call = |name: &str, args: Vec<Value>| {
            proto
                .get_property(name)
                .call(Value::from(" aXa "), args)
                .to_js_string()
        };
        assert_eq!(call("trimStart", vec![]), "aXa ");
        assert_eq!(call("trimEnd", vec![]), " aXa");
        assert_eq!(call("toLocaleUpperCase", vec![]), " AXA ");
        assert_eq!(call("toLocaleLowerCase", vec![]), " axa ");
        assert_eq!(call("normalize", vec![]), " aXa ");
        assert_eq!(call("isWellFormed", vec![]), "true");
        assert_eq!(call("toWellFormed", vec![]), " aXa ");
        assert_eq!(call("at", vec![Value::Number(-2.0)]), "a");
        assert_eq!(call("at", vec![Value::Number(9.0)]), "undefined");
        assert_eq!(
            call("concat", vec![Value::from(1.0), Value::from("!")]),
            " aXa 1!"
        );
        assert_eq!(
            call("replaceAll", vec![Value::from("a"), Value::from("[$&]")]),
            " [a]X[a] "
        );
        assert_eq!(
            call("replaceAll", vec![Value::from(""), Value::from("-")]),
            "- -a-X-a- -"
        );
        let thrown = catch_js(|| {
            proto
                .get_property("normalize")
                .call(Value::from("x"), vec![Value::from("bogus")])
        });
        assert!(thrown.is_err());
    }

    #[test]
    fn string_dispatch_guard_throws_instead_of_recursing() {
        let proto = crate::builtins::string_value().get_property("prototype");
        // Mimic a String.prototype builtin without a native arm: it forwards
        // to call_method, whose generic lookup finds the builtin again.
        proto.set_property(
            "noNativeArm",
            Value::function(|this, args| {
                let _dispatch = crate::builtins::StringDispatch::enter("noNativeArm");
                this.call_method("noNativeArm", args)
            }),
        );
        let thrown = catch_js(|| Value::from("abc").call_method("noNativeArm", vec![]));
        proto.delete_property("noNativeArm");
        let error = thrown.expect_err("guard must throw");
        assert!(error.to_js_string().contains("not supported"), "{error:?}");
    }

    #[test]
    fn string_methods_cover_token_parsing() {
        let token = Value::String("source.ts".into());
        let path = Value::String("/a/b/c".into());
        let last = |args: Vec<Value>| path.call_method("lastIndexOf", args).to_number();
        assert_eq!(last(vec![Value::from("/")]), 4.0);
        assert_eq!(last(vec![Value::from("/"), Value::Number(3.0)]), 2.0);
        assert_eq!(last(vec![Value::from("x")]), -1.0);
        assert_eq!(last(vec![Value::from("")]), 6.0);
        assert_eq!(
            token
                .call_method("indexOf", vec![Value::from(".")])
                .to_number(),
            6.0
        );
        assert_eq!(
            token
                .call_method("substring", vec![Value::Number(7.0)])
                .to_js_string(),
            "ts"
        );
        assert_eq!(
            Value::from("a😀c")
                .call_method("substr", vec![Value::Number(1.0), Value::Number(2.0)])
                .to_js_string(),
            "😀"
        );
        assert_eq!(
            token
                .call_method("substr", vec![Value::Number(-2.0)])
                .to_js_string(),
            "ts"
        );
        assert_eq!(
            Value::from("abc")
                .call_method("toUpperCase", vec![])
                .to_js_string(),
            "ABC"
        );
        assert_eq!(
            Value::from("a b")
                .call_method("split", vec![Value::from(" ")])
                .get_property("1")
                .to_js_string(),
            "b"
        );
        assert_eq!(
            Value::from("a\n").call_method("charCodeAt", vec![Value::Number(1.0)]),
            Value::Number(10.0)
        );
        assert!(
            Value::from("a")
                .call_method("charCodeAt", vec![Value::Number(2.0)])
                .to_number()
                .is_nan()
        );
    }

    #[test]
    fn long_string_char_code_at_matches_utf16_in_any_order() {
        // Long enough for the UTF-16 cursor; mixes 1-, 2-, 3- and 4-byte
        // characters so unit and byte offsets diverge (astral = 2 units).
        let text: String = "a\u{e9}\u{20ac}\u{1f600}x".repeat(200);
        let units: Vec<u16> = text.encode_utf16().collect();
        let value = Value::from(text.as_str());
        let other = Value::from("z".repeat(300).as_str());
        let char_code =
            |v: &Value, i: usize| v.call_method("charCodeAt", vec![Value::Number(i as f64)]);
        // Forward, backward, random jumps, and interleaved with another
        // long string (which takes over the cursor).
        let mut order: Vec<usize> = (0..units.len()).collect();
        order.extend((0..units.len()).rev());
        order.extend((0..units.len()).map(|i| (i * 7919) % units.len()));
        for (step, &index) in order.iter().enumerate() {
            assert_eq!(
                char_code(&value, index),
                Value::Number(f64::from(units[index])),
                "index {index}"
            );
            if step % 97 == 0 {
                assert_eq!(
                    char_code(&other, step % 300),
                    Value::Number(f64::from(b'z'))
                );
            }
        }
        assert!(char_code(&value, units.len()).to_number().is_nan());
        // codePointAt pairs surrogates and reports a lone low surrogate.
        let astral = units
            .iter()
            .position(|unit| (0xD800..0xDC00).contains(unit))
            .unwrap();
        assert_eq!(
            value.call_method("codePointAt", vec![Value::Number(astral as f64)]),
            Value::Number(f64::from(0x1f600))
        );
        assert_eq!(
            value.call_method("codePointAt", vec![Value::Number((astral + 1) as f64)]),
            Value::Number(f64::from(units[astral + 1]))
        );
        assert_eq!(
            value.call_method("codePointAt", vec![Value::Number(units.len() as f64)]),
            Value::Undefined
        );
    }

    #[test]
    fn long_string_char_code_at_scan_is_linear() {
        // 2 MB scanned unit by unit: quadratic re-encoding would take
        // minutes; the cursor makes it a single pass.
        let text = "{\"k\": [1, 2, 3]}\n".repeat(120_000);
        let value = Value::from(text.as_str());
        let started = std::time::Instant::now();
        let mut sum = 0.0;
        for index in 0..text.len() {
            sum += value
                .call_method("charCodeAt", vec![Value::Number(index as f64)])
                .to_number();
        }
        assert_eq!(sum, text.bytes().map(f64::from).sum::<f64>());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn inline_bound_function_uses_zero_heap_alloc_and_preserves_semantics() {
        let target = Value::function(|this, args| {
            let base = this.get_property("base").to_number();
            let sum: f64 = args.iter().map(Value::to_number).sum();
            Value::Number(base + sum)
        });
        let this_obj = Value::object(HashMap::new());
        this_obj.set_property("base", Value::Number(10.0));

        // Zero-bound-arg bind on arena immediates uses inline FunctionBody::Bound.
        let bound = target.call_method("bind", vec![this_obj.clone()]);
        assert_eq!(
            bound.call(
                Value::Undefined,
                vec![Value::Number(2.0), Value::Number(3.0)]
            ),
            Value::Number(15.0)
        );
        assert_eq!(
            bound.call_slice(Value::Undefined, &[Value::Number(4.0), Value::Number(5.0)]),
            Value::Number(19.0)
        );

        // Bound arguments still prepend in order.
        let bound_with_args = target.call_method(
            "bind",
            vec![this_obj.clone(), Value::Number(100.0), Value::Number(20.0)],
        );
        assert_eq!(
            bound_with_args.call(Value::Undefined, vec![Value::Number(5.0)]),
            Value::Number(135.0)
        );

        // Non-immediate `this` (heap string) falls back cleanly.
        let heap_this = Value::String(JsString::heap("hello"));
        let target2 = Value::function(|this, args| {
            Value::from(format!("{}:{}", this.to_js_string(), args.len()).as_str())
        });
        let bound_heap = target2.call_method("bind", vec![heap_this]);
        assert_eq!(
            bound_heap.call(Value::Undefined, vec![Value::Number(1.0)]),
            Value::from("hello:1")
        );
    }

    #[test]
    fn long_string_length_and_index_scan_is_linear() {
        // `for (i = 0; i < s.length; i++) s[i]` over a 2 MB string: each
        // step reads `length` and an index; both must be amortized O(1).
        let text = "{\"k\": [1, 2, 3]}\n".repeat(120_000);
        let value = Value::from(text.as_str());
        let other = Value::from("\u{e9}\u{1f600}".repeat(200).as_str());
        let started = std::time::Instant::now();
        let mut index = 0usize;
        let mut bytes = 0usize;
        while (index as f64) < value.get_property("length").to_number() {
            bytes += value.get_property(&index.to_string()).to_js_string().len();
            if index % 50_000 == 0 {
                // Another long string takes over the caches; non-ASCII
                // lengths count UTF-16 units (astral = 2).
                assert_eq!(other.get_property("length"), Value::Number(600.0));
                assert_eq!(other.get_property("0"), Value::from("\u{e9}"));
            }
            index += 1;
        }
        assert_eq!((index, bytes), (text.len(), text.len()));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn long_ascii_string_slicing_is_linear_and_matches_unicode_path() {
        // hexBytes-style `s.substr(i, 2)` / `s.slice(i, i + 2)` scans over
        // a 2 MB string: each call used to re-encode the whole text.
        let text = "0123456789abcdef".repeat(130_000);
        let value = Value::from(text.as_str());
        let started = std::time::Instant::now();
        let mut i = 0usize;
        while i + 1 < text.len() {
            let expected = Value::from(&text[i..i + 2]);
            let n = |x: usize| Value::Number(x as f64);
            assert_eq!(value.call_method("substr", vec![n(i), n(2)]), expected);
            assert_eq!(value.call_method("slice", vec![n(i), n(i + 2)]), expected);
            assert_eq!(
                value.call_method("substring", vec![n(i + 2), n(i)]),
                expected
            );
            assert_eq!(
                value.call_method("charAt", vec![n(i)]),
                Value::from(&text[i..i + 1])
            );
            i += 2_001;
        }
        for i in (0..text.len()).step_by(3) {
            let _ = value.call_method("substr", vec![Value::Number(i as f64), Value::Number(2.0)]);
        }
        assert_eq!(
            value.call_method("indexOf", vec![Value::from("f0"), Value::Number(20.0)]),
            Value::Number(31.0)
        );
        assert_eq!(
            value.call_method("slice", vec![Value::Number(-3.0)]),
            Value::from("def")
        );
        assert_eq!(
            value.call_method("substr", vec![Value::Number(-2.0)]),
            Value::from("ef")
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        // Long non-ASCII strings keep the UTF-16 path (astral = 2 units).
        let wide = Value::from("\u{1f600}ab".repeat(100).as_str());
        assert_eq!(
            wide.call_method("slice", vec![Value::Number(2.0), Value::Number(4.0)]),
            Value::from("ab")
        );
        assert_eq!(
            wide.call_method("substr", vec![Value::Number(4.0), Value::Number(2.0)]),
            Value::from("\u{1f600}")
        );
    }

    #[test]
    fn strict_equality() {
        assert!(Value::Number(1.0).strict_eq(&Value::Number(1.0)));
        assert!(!Value::Number(f64::NAN).strict_eq(&Value::Number(f64::NAN)));
        assert!(Value::String("a".into()).strict_eq(&Value::String("a".into())));
        assert!(!Value::Number(1.0).strict_eq(&Value::String("1".into())));

        let array = Value::array(vec![]);
        let other_array = Value::array(vec![]);
        assert!(array.strict_eq(&array.clone()));
        assert!(!array.strict_eq(&other_array));

        let object = Value::object(HashMap::new());
        let other_object = Value::object(HashMap::new());
        assert!(object.strict_eq(&object.clone()));
        assert!(!object.strict_eq(&other_object));

        let function = Value::function(|_, _| Value::Undefined);
        let other_function = Value::function(|_, _| Value::Undefined);
        assert!(function.strict_eq(&function.clone()));
        assert!(!function.strict_eq(&other_function));
    }

    #[test]
    fn identity_hash_tracks_heap_identity_and_object_is_numbers() {
        let function = Value::function(|_, _| Value::Undefined);
        assert_eq!(function.identity_hash(), function.clone().identity_hash());
        assert_ne!(
            function.identity_hash(),
            Value::function(|_, _| Value::Undefined).identity_hash()
        );

        let object = Value::object(HashMap::new());
        assert_eq!(object.identity_hash(), object.clone().identity_hash());
        assert_ne!(
            object.identity_hash(),
            Value::object(HashMap::new()).identity_hash()
        );

        assert_eq!(
            Value::Number(f64::NAN).identity_hash(),
            Value::Number(-f64::NAN).identity_hash()
        );
        assert_ne!(
            Value::Number(0.0).identity_hash(),
            Value::Number(-0.0).identity_hash()
        );
    }

    #[test]
    fn abstract_equality() {
        assert!(Value::Null.abstract_eq(&Value::Undefined));
        assert!(Value::Number(1.0).abstract_eq(&Value::String("1".into())));
        assert!(Value::Bool(true).abstract_eq(&Value::Number(1.0)));
    }

    #[test]
    fn relational_comparison_is_lexicographic_for_two_strings() {
        assert!(Value::from("function").js_lt(&Value::from("u")));
        assert!(Value::from("10").js_lt(&Value::from("2")));
        assert!(Value::from("u").js_ge(&Value::from("u")));
        assert!(!Value::from("z").js_le(&Value::from("a")));
        assert!(Value::from("10").js_gt(&Value::Number(2.0)));
    }

    #[test]
    fn to_js_string() {
        assert_eq!(Value::Undefined.to_js_string(), "undefined");
        assert_eq!(Value::Null.to_js_string(), "null");
        assert_eq!(Value::Number(42.0).to_js_string(), "42");
        assert_eq!(Value::Number(3.14).to_js_string(), "3.14");
        assert_eq!(Value::Bool(true).to_js_string(), "true");

        let named_function = Value::function(|_, _| Value::Undefined);
        named_function.set_property(
            "toString",
            Value::function(|_, _| Value::String("modelService".into())),
        );
        assert_eq!(named_function.to_js_string(), "modelService");

        let plain_function = Value::function(|_, _| Value::Undefined);
        assert_eq!(
            plain_function.to_js_string(),
            "function() { [native code] }"
        );
    }

    #[test]
    fn bitwise_operations() {
        let a = Value::Number(5.0);
        let b = Value::Number(3.0);
        assert_eq!(a.js_bitor(&b).to_number(), 7.0);
        assert_eq!(a.js_bitand(&b).to_number(), 1.0);
        assert_eq!(a.js_bitxor(&b).to_number(), 6.0);
        assert_eq!(a.js_shl(&Value::Number(1.0)).to_number(), 10.0);
        assert_eq!(a.js_shr(&Value::Number(1.0)).to_number(), 2.0);
    }

    #[test]
    fn power_operator() {
        assert_eq!(
            Value::Number(2.0).js_pow(&Value::Number(10.0)).to_number(),
            1024.0
        );
        assert_eq!(
            Value::Number(9.0).js_pow(&Value::Number(0.5)).to_number(),
            3.0
        );
    }

    #[test]
    fn functions_inherit_call_apply_bind_as_property_values() {
        let function = Value::function(|this, args| {
            Value::Number(this.get_property("base").to_number() + args[0].to_number())
        });
        let receiver = Value::object(HashMap::from([("base".to_string(), Value::Number(1.0))]));
        let call = function.get_property("call");
        assert!(call.is_callable());
        assert!(Value::string("apply").js_in(&function).to_bool());
        assert!(!Value::string("missing").js_in(&function).to_bool());
        assert_eq!(
            call.call(function.clone(), vec![receiver.clone(), Value::Number(2.0)])
                .to_number(),
            3.0
        );
        let apply = function.get_property("apply");
        assert_eq!(
            apply
                .call(
                    function.clone(),
                    vec![receiver, Value::array(vec![Value::Number(4.0)])],
                )
                .to_number(),
            5.0
        );
        assert!(function.get_property("bind").is_callable());
    }

    #[test]
    fn function_call_apply_and_bind_preserve_receiver_and_arguments() {
        let function = Value::function(|this, args| {
            Value::Number(
                this.get_property("base").to_number()
                    + args.iter().map(Value::to_number).sum::<f64>(),
            )
        });
        let receiver = Value::object(HashMap::from([("base".to_string(), Value::Number(10.0))]));

        assert_eq!(
            function
                .call_method(
                    "call",
                    vec![receiver.clone(), Value::Number(2.0), Value::Number(3.0)],
                )
                .to_number(),
            15.0
        );
        assert_eq!(
            function
                .call_method(
                    "apply",
                    vec![
                        receiver.clone(),
                        Value::array(vec![Value::Number(4.0), Value::Number(5.0)]),
                    ],
                )
                .to_number(),
            19.0
        );
        let bound = function.call_method("bind", vec![receiver, Value::Number(6.0)]);
        assert_eq!(
            bound
                .call(Value::Undefined, vec![Value::Number(7.0)])
                .to_number(),
            23.0
        );
    }

    #[test]
    fn to_i32_conversion() {
        assert_eq!(Value::Number(42.7).to_i32(), 42);
        assert_eq!(Value::Number(-3.9).to_i32(), -3);
        assert_eq!(Value::Number(f64::NAN).to_i32(), 0);
        assert_eq!(Value::Number(f64::INFINITY).to_i32(), 0);
    }

    #[test]
    fn in_operator() {
        let mut props = HashMap::new();
        props.insert("name".to_string(), Value::String("test".into()));
        let obj = Value::object(props);
        assert!(Value::String("name".into()).js_in(&obj).to_bool());
        assert!(!Value::String("age".into()).js_in(&obj).to_bool());

        let arr = Value::array(vec![Value::Number(10.0), Value::Number(20.0)]);
        assert!(Value::Number(0.0).js_in(&arr).to_bool());
        assert!(Value::Number(1.0).js_in(&arr).to_bool());
        assert!(!Value::Number(2.0).js_in(&arr).to_bool());

        let function = Value::function(|_, _| Value::Undefined);
        function.set_property("ELEMENT_NODE", Value::Number(1.0));
        assert!(Value::string("ELEMENT_NODE").js_in(&function).to_bool());
        assert!(!Value::string("TEXT_NODE").js_in(&function).to_bool());
    }

    #[test]
    fn js_object_macro_builds_dynamic_properties() {
        let object = crate::js_object! {
            "rowCount" => 1_000,
            "label" => "rows",
            "enabled" => true,
        };
        assert_eq!(object.get_property("rowCount").to_number(), 1_000.0);
        assert_eq!(object.get_property("label").to_js_string(), "rows");
        assert!(object.get_property("enabled").to_bool());
    }

    #[test]
    fn dynamic_function_call_preserves_receiver() {
        let receiver = crate::js_object! { "value" => 42 };
        receiver.set_property(
            "read",
            Value::function(|this, _| this.get_property("value")),
        );
        assert_eq!(receiver.call_method("read", vec![]).to_number(), 42.0);
    }

    #[test]
    fn symbol_iterator_walks_linked_list_style_objects() {
        let sentinel = crate::js_object! { "element" => Value::Undefined };
        let second = crate::js_object! {
            "element" => "second",
            "next" => sentinel,
        };
        let first = crate::js_object! {
            "element" => "first",
            "next" => second,
        };
        let list = crate::js_object! { "_first" => first };

        let iterator = list.call_method("__w3cos_symbol_iterator", vec![]);
        let first_result = iterator.call_method("next", vec![]);
        let second_result = iterator.call_method("next", vec![]);
        let done_result = iterator.call_method("next", vec![]);

        assert_eq!(first_result.get_property("value").to_js_string(), "first");
        assert!(!first_result.get_property("done").to_bool());
        assert_eq!(second_result.get_property("value").to_js_string(), "second");
        assert!(done_result.get_property("done").to_bool());
    }

    #[test]
    fn aot_iter_uses_the_same_custom_iterator_protocol_as_dynamic_calls() {
        let index = Rc::new(RefCell::new(0usize));
        let next_index = Rc::clone(&index);
        let iterator = crate::js_object! {
            "next" => Value::function(move |_, _| {
                let mut index = next_index.borrow_mut();
                if *index < 2 {
                    *index += 1;
                    crate::js_object! {
                        "value" => Value::Number(*index as f64),
                        "done" => Value::Bool(false),
                    }
                } else {
                    crate::js_object! {
                        "value" => Value::Undefined,
                        "done" => Value::Bool(true),
                    }
                }
            }),
        };
        let custom_iterator = iterator.clone();
        let iterable = crate::js_object! {
            "__w3cos_symbol_iterator" => Value::function(move |_, _| {
                custom_iterator.clone()
            }),
        };
        assert_eq!(
            iterable.iter().collect::<Vec<_>>(),
            vec![Value::Number(1.0), Value::Number(2.0)]
        );

        let builtin_iterator = Value::array(vec![Value::string("a"), Value::string("b")])
            .call_method("__w3cos_symbol_iterator", vec![]);
        assert_eq!(
            builtin_iterator.iter().collect::<Vec<_>>(),
            vec![Value::string("a"), Value::string("b")]
        );
    }

    #[test]
    fn string_iterator_yields_unicode_code_points() {
        let iterator = Value::string("A😀").call_method("__w3cos_symbol_iterator", vec![]);
        assert_eq!(
            iterator.call_method("next", vec![]).get_property("value"),
            Value::string("A")
        );
        assert_eq!(
            iterator.call_method("next", vec![]).get_property("value"),
            Value::string("😀")
        );
        assert!(
            iterator
                .call_method("next", vec![])
                .get_property("done")
                .to_bool()
        );
    }

    #[test]
    fn array_aot_and_protocol_iterators_observe_live_length_changes() {
        let array = Value::array(vec![Value::Number(1.0), Value::Number(2.0)]);
        let mut aot = array.iter();
        assert_eq!(aot.next(), Some(Value::Number(1.0)));
        array.call_method("pop", vec![]);
        array.call_method("push", vec![Value::Number(3.0), Value::Number(4.0)]);
        assert_eq!(aot.len(), 2);
        assert_eq!(aot.next(), Some(Value::Number(3.0)));
        assert_eq!(aot.next(), Some(Value::Number(4.0)));
        assert_eq!(aot.next(), None);

        let protocol_array = Value::array(vec![Value::Number(10.0), Value::Number(20.0)]);
        let iterator = protocol_array.call_method("__w3cos_symbol_iterator", vec![]);
        assert_eq!(
            iterator.call_method("next", vec![]).get_property("value"),
            Value::Number(10.0)
        );
        protocol_array.call_method("pop", vec![]);
        protocol_array.call_method("push", vec![Value::Number(30.0)]);
        assert_eq!(
            iterator.call_method("next", vec![]).get_property("value"),
            Value::Number(30.0)
        );
        assert!(
            iterator
                .call_method("next", vec![])
                .get_property("done")
                .to_bool()
        );
    }

    #[test]
    fn iterator_result_objects_are_reclaimed_between_steps() {
        crate::page_arena::reset();
        let owner = crate::heap::HeapOwner::new();
        let _scope = owner.enter();
        let values = Value::array(
            (0..1_001)
                .map(|index| Value::Number(index as f64))
                .collect(),
        );
        let iterator = values.call_method("__w3cos_symbol_iterator", vec![]);
        let warmup = iterator.call_method("next", vec![]);
        assert_eq!(warmup.get_property("value"), Value::Number(0.0));
        drop(warmup);
        let before = owner.snapshot();

        for index in 1..1_001 {
            let result = iterator.call_method("next", vec![]);
            assert!(!result.get_property("done").to_bool());
            assert_eq!(result.get_property("value"), Value::Number(index as f64));
        }

        let after = owner.snapshot();
        assert_eq!(after.live_objects, before.live_objects);
    }

    #[test]
    fn typed_array_iterators_read_unvisited_values_from_shared_backing() {
        let typed = crate::binary::typed_array_value(vec![Value::Number(1.0), Value::Number(2.0)]);
        let mut aot = typed.iter();
        assert_eq!(aot.next(), Some(Value::Number(1.0)));
        typed.set_property("1", Value::Number(9.0));
        assert_eq!(aot.next(), Some(Value::Number(9.0)));

        let protocol_typed =
            crate::binary::typed_array_value(vec![Value::Number(10.0), Value::Number(20.0)]);
        let iterator = protocol_typed.call_method("__w3cos_symbol_iterator", vec![]);
        assert_eq!(
            iterator.call_method("next", vec![]).get_property("value"),
            Value::Number(10.0)
        );
        protocol_typed.set_property("1", Value::Number(30.0));
        assert_eq!(
            iterator.call_method("next", vec![]).get_property("value"),
            Value::Number(30.0)
        );
    }

    #[test]
    fn iterator_close_chain_closes_outer_iterators_and_preserves_throw_completion() {
        let closed = Rc::new(RefCell::new(Vec::new()));
        let make_iterator = |name: &'static str, throws: bool| {
            let iterator = Value::object(HashMap::new());
            let observed = Rc::clone(&closed);
            iterator.set_property(
                "return",
                Value::function(move |_, _| {
                    observed.borrow_mut().push(name);
                    if throws {
                        throw_value(Value::string(&format!("{name} close")));
                    }
                    Value::Undefined
                }),
            );
            iterator
        };
        let inner = make_iterator("inner", true);
        let outer = make_iterator("outer", false);
        let chain = Value::array(vec![inner, outer]);

        let return_outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            chain.call_method("__w3cos_iterator_close_return", vec![])
        }));
        let return_exception = return_outcome
            .unwrap_err()
            .downcast::<PanicValue>()
            .unwrap()
            .0;
        assert_eq!(return_exception, Value::string("inner close"));
        assert_eq!(closed.borrow().as_slice(), &["inner", "outer"]);

        closed.borrow_mut().clear();
        let pending = Value::string("original throw");
        assert_eq!(
            chain.call_method("__w3cos_iterator_close_throw", vec![pending.clone()]),
            pending
        );
        assert_eq!(closed.borrow().as_slice(), &["inner", "outer"]);
    }

    #[test]
    fn iterator_protocol_rejects_non_callable_methods_and_primitive_results() {
        let caught = |operation: &dyn Fn() -> Value| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
                .unwrap_err()
                .downcast::<PanicValue>()
                .unwrap()
                .0
        };

        let non_callable = Value::object(HashMap::new());
        non_callable.set_property("__w3cos_symbol_iterator", Value::Number(1.0));
        assert_eq!(
            caught(&|| non_callable.call_method("__w3cos_symbol_iterator", vec![]))
                .get_property("name"),
            Value::string("TypeError")
        );
        assert_eq!(
            caught(&|| non_callable.iter().next().unwrap_or(Value::Undefined)).get_property("name"),
            Value::string("TypeError")
        );

        let primitive_iterator = Value::object(HashMap::new());
        primitive_iterator.set_property(
            "__w3cos_symbol_iterator",
            Value::function(|_, _| Value::Number(1.0)),
        );
        assert_eq!(
            caught(&|| primitive_iterator.call_method("__w3cos_symbol_iterator", vec![]))
                .get_property("name"),
            Value::string("TypeError")
        );
        assert_eq!(
            caught(&|| primitive_iterator.iter().next().unwrap_or(Value::Undefined))
                .get_property("name"),
            Value::string("TypeError")
        );

        let iterator = Value::object(HashMap::new());
        iterator.set_property(
            "next",
            Value::function(|_, _| Value::string("not an object")),
        );
        assert_eq!(
            caught(&|| iterator.call_method("__w3cos_iterator_next", vec![])).get_property("name"),
            Value::string("TypeError")
        );

        let invalid_return = Value::object(HashMap::new());
        invalid_return.set_property("return", Value::Number(1.0));
        let completion = Value::array(vec![invalid_return]).call_method(
            "__w3cos_iterator_close_throw",
            vec![Value::string("original")],
        );
        assert_eq!(completion.get_property("name"), Value::string("TypeError"));

        let primitive_return = Value::object(HashMap::new());
        primitive_return.set_property("return", Value::function(|_, _| Value::Number(1.0)));
        let return_chain = Value::array(vec![primitive_return]);
        assert_eq!(
            caught(&|| return_chain.call_method("__w3cos_iterator_close_return", vec![]))
                .get_property("name"),
            Value::string("TypeError")
        );
        assert_eq!(
            return_chain.call_method(
                "__w3cos_iterator_close_throw",
                vec![Value::string("original")]
            ),
            Value::string("original")
        );
    }

    #[test]
    fn async_iterator_protocol_validates_acquisition_steps_and_close_priority() {
        let caught = |operation: &dyn Fn() -> Value| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
                .unwrap_err()
                .downcast::<PanicValue>()
                .unwrap()
                .0
        };
        let non_callable = Value::object(HashMap::new());
        non_callable.set_property("__w3cos_symbol_async_iterator", Value::Number(1.0));
        assert_eq!(
            caught(&|| non_callable.call_method("__w3cos_symbol_async_iterator", vec![]))
                .get_property("name"),
            Value::string("TypeError")
        );

        let invalid_next = crate::js_object! {
            "next" => Value::function(|_, _| {
                crate::promise::resolve(vec![Value::Number(1.0)])
            }),
        };
        let next = invalid_next.call_method("__w3cos_async_iterator_next", vec![]);
        crate::promise::drain_microtasks();
        assert!(matches!(
            crate::promise::status(&next),
            Some(crate::promise::PromiseStatus::Rejected(reason))
                if reason.get_property("name") == Value::string("TypeError")
        ));

        let invalid_return = crate::js_object! { "return" => Value::Number(1.0) };
        let close = Value::array(vec![invalid_return]).call_method(
            "__w3cos_async_iterator_close_throw",
            vec![Value::string("body")],
        );
        crate::promise::drain_microtasks();
        assert!(matches!(
            crate::promise::status(&close),
            Some(crate::promise::PromiseStatus::Fulfilled(reason))
                if reason.get_property("name") == Value::string("TypeError")
        ));

        let rejecting_return = crate::js_object! {
            "return" => Value::function(|_, _| {
                crate::promise::reject(vec![Value::string("close")])
            }),
        };
        let close = Value::array(vec![rejecting_return])
            .call_method("__w3cos_async_iterator_close_return", vec![]);
        crate::promise::drain_microtasks();
        assert!(matches!(
            crate::promise::status(&close),
            Some(crate::promise::PromiseStatus::Rejected(reason))
                if reason == Value::string("close")
        ));
    }

    #[test]
    fn writing_array_length_truncates_or_extends_with_holes() {
        let arr = Value::array((0..5).map(|n| Value::Number(n as f64)).collect());
        arr.set_property("length", Value::Number(2.0));
        assert_eq!(arr.get_property("length").to_number(), 2.0);
        assert!(arr.get_property("2").is_undefined());
        assert_eq!(arr.get_property("1").to_number(), 1.0);
        arr.set_property("length", Value::Number(4.0));
        assert_eq!(arr.get_property("length").to_number(), 4.0);
        assert!(arr.get_property("3").is_undefined());
        arr.set_property("length", Value::Number(0.0));
        assert_eq!(arr.get_property("length").to_number(), 0.0);
        // Not a uint32: JS throws a RangeError; the array must stay intact.
        arr.set_property("0", Value::Number(9.0));
        for bad in [-1.0, 1.5, f64::NAN, f64::INFINITY] {
            arr.set_property("length", Value::Number(bad));
            assert_eq!(arr.get_property("length").to_number(), 1.0, "{bad}");
        }
    }

    #[test]
    fn property_access() {
        let mut props = HashMap::new();
        props.insert("x".to_string(), Value::Number(42.0));
        let obj = Value::object(props);
        assert_eq!(obj.get_property("x").to_number(), 42.0);
        assert!(obj.get_property("y").is_undefined());

        let arr = Value::array(vec![Value::String("a".into()), Value::String("b".into())]);
        assert_eq!(arr.get_property("0").to_js_string(), "a");
        assert_eq!(arr.get_property("length").to_number(), 2.0);

        let s = Value::String("hello".into());
        assert_eq!(s.get_property("length").to_number(), 5.0);
        assert_eq!(s.get_property("0").to_js_string(), "h");

        let chinese = Value::String("请提前到达，卸货前联系我".into());
        assert_eq!(chinese.get_property("length").to_number(), 12.0);
        assert_eq!(
            chinese
                .call_method("slice", vec![Value::Number(0.0), Value::Number(6.0)])
                .to_js_string(),
            "请提前到达，",
        );
        assert_eq!(
            chinese
                .call_method("slice", vec![Value::Number(-6.0)])
                .to_js_string(),
            "卸货前联系我",
        );
    }

    #[test]
    fn checked_property_access_rejects_nullish_receivers() {
        for receiver in [Value::Undefined, Value::Null] {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                receiver.get_property_checked("next")
            }));
            let payload = outcome.expect_err("nullish member access must throw");
            let error = payload
                .downcast::<PanicValue>()
                .expect("member access throws a JavaScript value")
                .0;
            assert_eq!(error.get_property("name").to_js_string(), "TypeError");
            assert!(
                error
                    .get_property("message")
                    .to_js_string()
                    .contains("reading 'next'")
            );
        }

        let object = crate::js_object! { "next" => Value::Null };
        assert!(object.get_property_checked("next").is_null());
    }

    #[test]
    fn encoded_getters_remain_visible_after_plain_object_fast_path() {
        let object = Value::object(HashMap::new());
        object.set_property(
            "__w3cos_getter_label",
            Value::function(|_, _| Value::from("computed")),
        );

        assert_eq!(object.get_property("label").to_js_string(), "computed");
        assert!(object.get_property("missing").is_undefined());
    }

    #[test]
    fn object_rest_excludes_destructured_own_properties() {
        let object = Value::object(HashMap::from([
            ("ariaAttributes".into(), Value::from("aria")),
            ("style".into(), Value::from("style")),
            ("index".into(), Value::Number(7.0)),
        ]));

        let rest = object.object_rest(&["ariaAttributes", "style"]);

        assert!(rest.get_property("ariaAttributes").is_undefined());
        assert!(rest.get_property("style").is_undefined());
        assert_eq!(rest.get_property("index").to_number(), 7.0);
    }

    #[test]
    fn property_set() {
        let obj = Value::object(HashMap::new());
        obj.set_property("key", Value::Number(99.0));
        assert_eq!(obj.get_property("key").to_number(), 99.0);
    }

    #[test]
    fn delete_removes_object_property() {
        let value = Value::object(HashMap::from([("model".into(), Value::Number(1.0))]));
        assert!(value.delete_property("model").to_bool());
        assert!(value.get_property("model").is_undefined());
        assert!(value.delete_property("model").to_bool());
    }

    #[test]
    fn packed_capture_immediate_accessor_pair_round_trips() {
        let cell = Rc::new(Cell::new(10.0_f64));
        let cell_get = Rc::clone(&cell);
        let cell_set = Rc::clone(&cell);
        let getter = Value::function(move |_, _| Value::Number(cell_get.get()));
        let setter = Value::function(move |_, args| {
            if let Some(v) = args.first() {
                cell_set.set(v.to_number());
            }
            Value::Undefined
        });
        assert!(getter.as_immediate().is_some());
        assert!(setter.as_immediate().is_some());

        let mut map = AotCaptureMap::new();
        map.insert(7, AotCapture::Accessors(getter, setter));
        let cloned = map.clone();
        drop(map);

        match cloned.get_ref(&7).expect("capture") {
            AotCaptureRef::Accessors(g, s) => {
                assert_eq!(g.call(Value::Undefined, Vec::new()).to_number(), 10.0);
                s.call(Value::Undefined, vec![Value::Number(42.0)]);
                assert_eq!(g.call(Value::Undefined, Vec::new()).to_number(), 42.0);
            }
            _ => panic!("expected Accessors"),
        }
        // Fallback path when one side is a non-immediate host Value.
        let host_getter = Value::Function(Rc::new(FunctionData::new(|_, _| Value::Number(99.0))));
        let imm_setter = Value::function(|_, _| Value::Undefined);
        let mut fallback = AotCaptureMap::new();
        fallback.insert(3, AotCapture::Accessors(host_getter, imm_setter));
        let fallback_clone = fallback.clone();
        drop(fallback);
        match fallback_clone.get_ref(&3).expect("fallback") {
            AotCaptureRef::Accessors(g, s) => {
                assert_eq!(g.call(Value::Undefined, Vec::new()).to_number(), 99.0);
                assert!(s.is_callable());
            }
            _ => panic!("expected Accessors"),
        }
    }

    #[test]
    fn string_clone_shares_rc_bytes() {
        let a = Value::string("interned-clone-test");
        let b = a.clone();
        match (&a, &b) {
            (Value::Imm(left), Value::Imm(right)) => {
                assert_copy(*left);
                assert_eq!(left.interned_handle(), right.interned_handle());
                assert!(left.is_interned_string());
                assert_eq!(left.as_js_string().unwrap().heap_strong_count(), None);
            }
            _ => panic!("page-interned string clone must stay Imm, not Rc"),
        }
        assert_eq!(a, b);
        assert_eq!(a.to_js_string(), "interned-clone-test");
    }

    #[test]
    fn string_intern_reuses_same_literal() {
        let a = Value::string("length");
        let b = Value::string("length");
        match (&a, &b) {
            (Value::Imm(left), Value::Imm(right)) => {
                assert_eq!(left.interned_handle(), right.interned_handle());
            }
            _ => panic!("interned literals must pack into Immediate"),
        }
    }

    #[test]
    fn interned_short_string_value_is_imm_copy_word() {
        let s = Value::string("short-intern-imm");
        assert!(s.is_string());
        match s {
            Value::Imm(word) => {
                let copied = assert_copy(word);
                assert_eq!(std::mem::size_of::<Immediate>(), 8);
                assert_eq!(std::mem::size_of_val(&copied), 8);
                assert!(!std::mem::needs_drop::<Immediate>());
                assert!(copied.is_interned_string());
                let js = copied.as_js_string().expect("handle");
                assert_eq!(js.as_str(), "short-intern-imm");
                assert!(js.page_handle().is_some());
                assert_eq!(js.heap_strong_count(), None);
                assert_eq!(copied.interned_handle(), js.page_handle());
                // tag 5 in low 4 bits, handle in bits 4..36
                assert_eq!(copied.bits() & 0xF, 5);
                assert_eq!(((copied.bits() >> 4) as u32), js.page_handle().unwrap());
            }
            _ => panic!("page-interned string Value must be Imm"),
        }
        let cloned = s.clone();
        match cloned {
            Value::Imm(word) => {
                assert_copy(word);
                assert!(word.is_interned_string());
                assert_eq!(word.as_js_string().unwrap().heap_strong_count(), None);
            }
            _ => panic!("clone of page-interned string must not take the String arm"),
        }
    }

    #[test]
    fn long_page_string_value_is_imm_handle_not_rc() {
        let raw = "L".repeat(400);
        let s = Value::string(&raw);
        assert!(s.is_string());
        match &s {
            Value::Imm(word) => {
                assert_copy(*word);
                assert!(word.is_interned_string());
                let js = word.as_js_string().expect("handle");
                assert_eq!(js.as_str(), raw);
                assert!(js.page_handle().is_some());
                assert_eq!(js.heap_strong_count(), None);
                assert_eq!(word.bits() & 0xF, 5);
            }
            _ => panic!("long page-interned string must pack into Immediate"),
        }
        let cloned = s.clone();
        match (&s, &cloned) {
            (Value::Imm(left), Value::Imm(right)) => {
                assert_eq!(left.interned_handle(), right.interned_handle());
                assert_eq!(left.as_js_string().unwrap().heap_strong_count(), None);
            }
            _ => panic!("long page string clone must stay Imm, not Rc"),
        }
        assert_eq!(s.to_js_string(), raw);
    }

    #[test]
    fn long_concatenation_results_do_not_accumulate_in_the_page_intern_table() {
        let chunk = Value::string(&"c".repeat(100));
        let before = crate::page_arena::allocated_bytes();
        let mut text = Value::string("");
        for _ in 0..200 {
            text = text.js_add(&chunk);
        }
        assert_eq!(text.to_js_string().len(), 20_000);
        assert!(text.is_string());
        // Short prefixes are still interned; long intermediates are not.
        let after = crate::page_arena::allocated_bytes();
        let retained = after - before;
        assert!(
            retained < 2 * LONG_STRING_HEAP_BYTES * LONG_STRING_HEAP_BYTES / 100,
            "{retained} bytes interned building one 20000-byte string"
        );
        // The heap result behaves like any other string value.
        let suffix = text.js_add(&Value::string("!"));
        assert_eq!(suffix.to_js_string().len(), 20_001);
        assert!(text.strict_eq(&Value::string(&"c".repeat(20_000))));
    }

    #[test]
    fn long_owned_strings_are_freed_with_their_values() {
        let before = crate::page_arena::allocated_bytes();
        for index in 0..50 {
            // Like file contents read as UTF-8: distinct, long, short-lived.
            let text = Value::from(format!("{index:04}{}", "f".repeat(4000)));
            assert_eq!(text.to_js_string().len(), 4004);
            assert!(text.is_string());
        }
        let retained = crate::page_arena::allocated_bytes() - before;
        assert!(
            retained < 4000,
            "{retained} bytes interned for 50 dropped 4 KB strings"
        );
        let short = Value::from("short".to_string());
        assert!(
            short.as_immediate().is_some(),
            "short strings stay interned"
        );
    }

    #[test]
    fn heap_string_value_stays_on_string_arm() {
        let raw = "H".repeat(400);
        let s = Value::from_js_string(JsString::heap(&raw));
        assert!(s.is_string());
        assert!(s.as_immediate().is_none());
        match &s {
            Value::String(js) => {
                assert!(js.page_handle().is_none());
                assert_eq!(js.heap_strong_count(), Some(1));
            }
            _ => panic!("heap string must stay on the String arm"),
        }
        let cloned = s.clone();
        match (&s, &cloned) {
            (Value::String(left), Value::String(right)) => {
                assert!(left.ptr_eq(right));
                assert_eq!(left.heap_strong_count(), Some(2));
            }
            _ => panic!("heap string clone must stay Rc"),
        }
        assert_eq!(s.to_js_string(), raw);
    }

    #[test]
    fn long_interned_string_handle_dead_after_reset() {
        crate::page_arena::reset();
        let raw = "R".repeat(512);
        let s = Value::string(&raw);
        let word = match &s {
            Value::Imm(w) => {
                assert!(w.is_interned_string());
                assert_eq!(w.as_js_string().unwrap().as_str(), raw);
                *w
            }
            _ => panic!("long interned string must be Imm"),
        };
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_handles(), 0);
        assert!(word.interned_handle().is_none());
        assert!(word.as_js_string().is_none());
        assert!(s.as_js_string().is_none());
        // Leftover Imm string unpacks as Undefined (no panic).
        assert_eq!(s.to_js_string(), "undefined");
    }

    #[test]
    fn object_handle_clone_does_not_increase_rc_and_reset_empties_table() {
        crate::page_arena::reset();
        let obj = Value::object(HashMap::from([("k".into(), Value::Number(1.0))]));
        match &obj {
            Value::Imm(word) => {
                assert!(word.is_object_handle());
                assert!(!std::mem::needs_drop::<Immediate>());
                let handle = word.object_handle().unwrap();
                let js = crate::page_arena::get_object(handle).expect("live object");
                assert_eq!(js.interned_handle(), Some(handle));
                assert!(js.host_strong_count().is_none());
                let cloned = obj.clone();
                let again = obj.as_object().expect("object");
                assert!(js.ptr_eq(&again));
                assert!(js.ptr_eq(&again.clone()));
                match cloned {
                    Value::Imm(copy) => {
                        assert_eq!(copy.object_handle(), word.object_handle())
                    }
                    _ => panic!("clone must stay Imm handle"),
                }
                assert_eq!(obj.get_property("k").to_number(), 1.0);
                assert_eq!(cloned.get_property("k").to_number(), 1.0);
                assert_eq!(word.bits() & 0xF, 6);
            }
            _ => panic!("Value::object must pack a page-arena handle"),
        }
        assert_eq!(crate::page_arena::live_objects(), 1);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_objects(), 0);
    }

    #[test]
    fn iterating_an_array_frees_the_iterator_and_its_source_afterwards() {
        // Regression: `[Symbol.iterator]` used to capture a clone of the
        // iterator object, so every for...of leaked the iterator, its `next`
        // closure, the source array and all of its elements.
        crate::page_arena::reset();
        let live = || {
            crate::page_arena::live_objects()
                + crate::page_arena::live_arrays()
                + crate::page_arena::live_functions()
        };
        // The first iteration lazily builds shared, realm-lifetime state
        // (Array.prototype and friends); that is legitimately retained until
        // reset, so the baseline is taken after one warm-up round.
        let mut base = None;
        for _ in 0..4 {
            let items = Value::array(
                (0..16)
                    .map(|i| crate::js_object! { "i" => Value::Number(i as f64) })
                    .collect(),
            );
            let iterator = items.call_method("__w3cos_symbol_iterator", Vec::new());
            let again = iterator.call_method("__w3cos_symbol_iterator", Vec::new());
            assert!(
                matches!((iterator.as_object(), again.as_object()), (Some(a), Some(b)) if a.ptr_eq(&b)),
                "an iterator's [Symbol.iterator]() returns the iterator itself"
            );
            drop(again);
            let mut sum = 0.0;
            loop {
                let step = iterator.call_method("next", Vec::new());
                if step.get_property("done").to_bool() {
                    break;
                }
                sum += step.get_property("value").get_property("i").to_number();
            }
            assert_eq!(sum, 120.0);
            drop(iterator);
            drop(items);
            let base = *base.get_or_insert_with(live);
            assert_eq!(live(), base, "iterator, array and elements are all freed");
        }
        crate::page_arena::reset();
    }

    #[test]
    fn generic_iterator_object_does_not_retain_itself_or_its_source() {
        // `iterator_object` backs for...of over values without their own
        // `[Symbol.iterator]`; it must not capture itself either.
        crate::page_arena::reset();
        let live = || {
            crate::page_arena::live_objects()
                + crate::page_arena::live_arrays()
                + crate::page_arena::live_functions()
        };
        let mut base = None;
        for _ in 0..3 {
            let items = Value::array(
                (0..8)
                    .map(|i| crate::js_object! { "i" => Value::Number(i as f64) })
                    .collect(),
            );
            let iterator = iterator_object(items.iter());
            drop(items);
            let again = iterator.call_method("__w3cos_symbol_iterator", Vec::new());
            assert!(
                matches!((iterator.as_object(), again.as_object()), (Some(a), Some(b)) if a.ptr_eq(&b))
            );
            drop(again);
            let mut count = 0;
            while !iterator
                .call_method("next", Vec::new())
                .get_property("done")
                .to_bool()
            {
                count += 1;
            }
            assert_eq!(count, 8);
            drop(iterator);
            let base = *base.get_or_insert_with(live);
            assert_eq!(
                live(),
                base,
                "the generic iterator and its source are freed"
            );
        }
        crate::page_arena::reset();
    }

    #[test]
    fn array_handle_clone_does_not_increase_rc_and_reset_empties_table() {
        crate::page_arena::reset();
        let arr = Value::array(vec![Value::Number(1.0), Value::Number(2.0)]);
        match &arr {
            Value::Imm(word) => {
                assert!(word.is_array_handle());
                assert!(!std::mem::needs_drop::<Immediate>());
                let handle = word.array_handle().unwrap();
                let js = crate::page_arena::get_array(handle).expect("live array");
                assert_eq!(js.interned_handle(), Some(handle));
                assert!(js.host_strong_count().is_none());
                let cloned = arr.clone();
                let again = arr.as_array().expect("array");
                assert!(js.ptr_eq(&again));
                assert!(js.ptr_eq(&again.clone()));
                match cloned {
                    Value::Imm(copy) => {
                        assert_eq!(copy.array_handle(), word.array_handle())
                    }
                    _ => panic!("clone must stay Imm handle"),
                }
                assert_eq!(arr.get_property("0").to_number(), 1.0);
                assert_eq!(cloned.get_property("1").to_number(), 2.0);
                assert_eq!(arr.get_property("length").to_number(), 2.0);
                assert_eq!(word.bits() & 0xF, 7);
            }
            _ => panic!("Value::array must pack a page-arena handle"),
        }
        assert_eq!(crate::page_arena::live_arrays(), 1);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_arrays(), 0);
    }

    #[test]
    fn function_handle_clone_does_not_increase_rc_and_reset_empties_table() {
        crate::page_arena::reset();
        let func = Value::function(|_, _| Value::Number(7.0));
        match &func {
            Value::Imm(word) => {
                assert!(word.is_function_handle());
                assert!(!std::mem::needs_drop::<Immediate>());
                let handle = word.function_handle().unwrap();
                let js = crate::page_arena::get_function(handle).expect("live function");
                assert_eq!(js.interned_handle(), Some(handle));
                assert!(js.host_strong_count().is_none());
                let cloned = func.clone();
                let again = func.as_function().expect("function");
                assert!(js.ptr_eq(&again));
                assert!(js.ptr_eq(&again.clone()));
                match cloned {
                    Value::Imm(copy) => {
                        assert_eq!(copy.function_handle(), word.function_handle())
                    }
                    _ => panic!("clone must stay Imm handle"),
                }
                assert_eq!(func.call(Value::Undefined, vec![]).to_number(), 7.0);
                assert_eq!(cloned.call(Value::Undefined, vec![]).to_number(), 7.0);
                // tag 8 in low 4 bits
                assert_eq!(word.bits() & 0xF, 8);
            }
            _ => panic!("Value::function must pack a page-arena handle"),
        }
        assert_eq!(crate::page_arena::live_functions(), 1);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_functions(), 0);
    }

    #[test]
    fn fresh_function_props_stay_inline_for_prototype_only() {
        crate::page_arena::reset();
        let func = Value::function(|_, _| Value::Undefined);
        let js = func.as_function().expect("function");
        assert!(js.has_own_property("prototype"));
        assert!(
            js.props_is_compact(),
            "prototype-only FunctionData props must stay Inline (no HashMap spill)"
        );
        assert_eq!(js.keys(), vec!["prototype".to_string()]);
        // Shape-backed: one shared shape per key sequence, slots in a Vec.
        js.set_property("length", Value::Number(0.0));
        js.set_property("name", Value::string("f"));
        assert!(js.props_is_compact(), "prototype+length+name still inline");
        js.set_property("extra", Value::Number(1.0));
        assert!(js.props_is_compact(), "4th own prop still inline");
        js.set_property("spill", Value::Number(2.0));
        assert!(js.props_is_compact(), "shape-backed props stay compact");
        js.delete_property("spill");
        assert!(
            !js.props_is_compact(),
            "a delete moves FunctionData props to dictionary mode"
        );
        crate::page_arena::reset();
    }

    #[test]
    fn function_prototype_object_is_created_on_first_read_with_eager_semantics() {
        crate::page_arena::reset();
        // Never-read prototypes allocate no object.
        let objects = crate::page_arena::live_objects();
        let unread: Vec<Value> = (0..64)
            .map(|_| Value::function(|_, _| Value::Undefined))
            .collect();
        assert_eq!(crate::page_arena::live_objects(), objects);
        for func in &unread {
            let js = func.as_function().expect("function");
            assert!(js.has_own_property("prototype"));
            assert_eq!(js.keys(), vec!["prototype".to_string()]);
        }

        // Own-key order is the eager order even when other keys come first.
        let func = Value::function(|_, _| Value::Undefined);
        let js = func.as_function().expect("function");
        js.set_property("extra", Value::Number(1.0));
        assert_eq!(
            js.keys(),
            vec!["prototype".to_string(), "extra".to_string()]
        );

        // First read creates one stable ordinary object.
        let prototype = func.get_property("prototype");
        assert!(prototype.is_object());
        assert!(prototype.strict_eq(&func.get_property("prototype")));
        assert!(
            prototype
                .as_object()
                .expect("object")
                .borrow()
                .prototype
                .is_none()
                == crate::builtins::object_prototype_ref_if_built().is_none()
        );
        assert_eq!(
            js.keys(),
            vec!["prototype".to_string(), "extra".to_string()]
        );
        assert_eq!(crate::page_arena::live_objects(), objects + 1);

        // Writes and deletes before any read win over the lazy object.
        let replaced = Value::function(|_, _| Value::Undefined);
        let custom = Value::object(HashMap::new());
        replaced.set_property("prototype", custom.clone());
        assert!(replaced.get_property("prototype").strict_eq(&custom));
        let deleted = Value::function(|_, _| Value::Undefined);
        let deleted_js = deleted.as_function().expect("function");
        deleted_js.delete_property("prototype");
        assert!(!deleted_js.has_own_property("prototype"));
        assert!(deleted_js.get_property("prototype").is_undefined());
        let accessor = Value::function(|_, _| Value::Undefined);
        let accessor_js = accessor.as_function().expect("function");
        accessor_js.define_accessor(
            "prototype",
            Some(Value::function(|_, _| Value::Number(4.0))),
            None,
        );
        assert!(accessor_js.get_property("prototype").is_undefined());
        crate::page_arena::reset();
    }

    #[test]
    fn untouched_functions_store_no_prototype_slot_with_eager_semantics() {
        crate::page_arena::reset();
        // An untouched function allocates no property buffer at all, yet
        // still reports its own `prototype`.
        let func = Value::function(|_, _| Value::Undefined);
        let js = func.as_function().expect("function");
        assert!(js.data().borrow_props().is_empty());
        assert_eq!(js.data().borrow_props().heap_bytes(), 0);
        assert!(js.has_own_property("prototype"));
        assert_eq!(js.keys(), vec!["prototype".to_string()]);
        let host = FunctionData::new(|_, _| Value::Undefined);
        assert!(host.borrow_props().is_empty());
        assert!(host.has_own_property("prototype"));
        assert!(!host.has_own_property("missing"));
        assert_eq!(host.keys(), vec!["prototype".to_string()]);

        // Own-key order (`JsFunction::keys`, the function own-key surface)
        // keeps `prototype` first, before keys added later, both before and
        // after the first read.
        let ordered = Value::function(|_, _| Value::Undefined);
        ordered.set_property("a", Value::Number(1.0));
        ordered.set_property("b", Value::Number(2.0));
        let ordered_js = ordered.as_function().expect("function");
        assert_eq!(
            ordered_js.keys(),
            vec!["prototype".to_string(), "a".to_string(), "b".to_string()]
        );
        assert!(ordered.get_property("prototype").is_object());
        assert_eq!(
            ordered_js.keys(),
            vec!["prototype".to_string(), "a".to_string(), "b".to_string()]
        );

        // hasOwnProperty('prototype') through the JS-visible path.
        let has_own = |value: &Value, key: &str| {
            crate::builtins::object_value()
                .get_property("prototype")
                .get_property("hasOwnProperty")
                .call(value.clone(), vec![Value::string(key)])
                .to_bool()
        };
        let probe = Value::function(|_, _| Value::Undefined);
        assert!(has_own(&probe, "prototype"));

        // `delete fn.prototype` on an untouched function removes it for good,
        // and the virtual key does not come back when other keys are added.
        let deleted = Value::function(|_, _| Value::Undefined);
        let deleted_js = deleted.as_function().expect("function");
        deleted_js.delete_property("prototype");
        assert!(!deleted_js.has_own_property("prototype"));
        assert!(!has_own(&deleted, "prototype"));
        assert!(deleted_js.keys().is_empty());
        deleted.set_property("later", Value::Number(1.0));
        assert_eq!(deleted_js.keys(), vec!["later".to_string()]);
        assert!(!deleted_js.has_own_property("prototype"));
        // Deleting after another key was added removes the reserved slot.
        let deleted_late = Value::function(|_, _| Value::Undefined);
        let deleted_late_js = deleted_late.as_function().expect("function");
        deleted_late.set_property("x", Value::Number(1.0));
        deleted_late_js.delete_property("prototype");
        assert_eq!(deleted_late_js.keys(), vec!["x".to_string()]);
        assert!(!deleted_late_js.has_own_property("prototype"));

        // Object.defineProperty(fn, 'prototype', { value }) keeps the
        // `prototype`-first position and wins over the lazy object.
        let defined = Value::function(|_, _| Value::Undefined);
        defined.set_property("y", Value::Number(1.0));
        let custom = Value::object(HashMap::new());
        crate::class::define_property_from_js(
            &defined,
            "prototype",
            &Value::object(HashMap::from([("value".into(), custom.clone())])),
        );
        assert!(defined.get_property("prototype").strict_eq(&custom));
        let defined_js = defined.as_function().expect("function");
        assert_eq!(
            defined_js.keys(),
            vec!["prototype".to_string(), "y".to_string()]
        );
        let defined_first = Value::function(|_, _| Value::Undefined);
        crate::class::define_property_from_js(
            &defined_first,
            "prototype",
            &Value::object(HashMap::from([("value".into(), custom.clone())])),
        );
        assert!(defined_first.get_property("prototype").strict_eq(&custom));
        assert_eq!(
            defined_first.as_function().expect("function").keys(),
            vec!["prototype".to_string()]
        );

        // A read materializes exactly one key and reuses it afterwards.
        let read = Value::function(|_, _| Value::Undefined);
        let read_js = read.as_function().expect("function");
        let prototype = read.get_property("prototype");
        assert!(prototype.is_object());
        assert_eq!(read_js.data().borrow_props().len(), 1);
        assert!(prototype.strict_eq(&read.get_property("prototype")));
        crate::page_arena::reset();
    }

    #[test]
    fn aot_capture_map_keeps_hash_map_semantics_with_exact_small_buffers() {
        let number = |n: f64| AotCapture::Accessors(Value::Number(n), Value::Undefined);
        let read = |map: &AotCaptureMap, id: u32| match map.get_ref(&id) {
            Some(AotCaptureRef::Accessors(getter, _)) => Some(getter.to_number()),
            _ => None,
        };
        let mut map = AotCaptureMap::new();
        assert!(map.is_empty());
        assert!(map.insert(9, number(1.0)).is_none());
        assert_eq!(map.capacity(), 1, "one capture holds one slot");
        assert!(map.insert(3, number(2.0)).is_none());
        assert!(map.insert(9, number(3.0)).is_some(), "insert replaces");
        assert_eq!(map.len(), 2);
        assert_eq!(map.capacity(), 2);
        assert_eq!(read(&map, 9), Some(3.0));
        assert_eq!(read(&map, 3), Some(2.0));
        assert_eq!(read(&map, 4), None);
        assert!(map.contains_key(&3) && !map.contains_key(&4));
        let mut ids = map.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        assert_eq!(ids, vec![3, 9]);
        assert!(matches!(
            map.get_ref(&3),
            Some(AotCaptureRef::Accessors(..))
        ));
        for id in 10..40 {
            map.insert(id, number(f64::from(id)));
        }
        assert_eq!(map.len(), 32);
        assert_eq!(read(&map, 39), Some(39.0));
        let literal = AotCaptureMap::from([(1, number(1.0)), (2, number(2.0))]);
        assert_eq!(literal.capacity(), 2);
        assert_eq!(read(&literal.clone(), 2), Some(2.0));
    }

    #[test]
    fn aot_function_calls_factory_with_borrowed_captures_without_dyn_box_path() {
        crate::page_arena::reset();
        fn factory(this: Value, args: &[Value], captures: &AotCaptureMap) -> Value {
            assert!(this.is_undefined());
            let AotCaptureRef::Accessors(getter, _) = captures.get_ref(&7).expect("capture 7")
            else {
                panic!("accessor capture");
            };
            let capture = getter.call(Value::Undefined, Vec::new());
            let arg = args.first().cloned().unwrap_or(Value::Undefined);
            Value::Number(capture.to_number() + arg.to_number())
        }
        let mut captures = AotCaptureMap::new();
        captures.insert(
            7,
            AotCapture::Accessors(
                Value::function(|_, _| Value::Number(10.0)),
                Value::Undefined,
            ),
        );
        let func = Value::aot_function(factory, captures);
        assert!(func.is_function());
        assert_eq!(
            func.call(Value::Undefined, vec![Value::Number(3.0)])
                .to_number(),
            13.0
        );
        // Second call must still see the same borrowed captures map.
        assert_eq!(
            func.call(Value::Undefined, vec![Value::Number(5.0)])
                .to_number(),
            15.0
        );
        assert!(
            func.as_function()
                .expect("function")
                .has_own_property("prototype")
        );
        // Dyn host function + AOT function + capture-adapter getter.
        assert_eq!(crate::page_arena::live_functions(), 2);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_functions(), 0);
    }

    #[test]
    fn interned_function_as_function_clone_is_handle_eq_and_live_table_stays_one() {
        crate::page_arena::reset();
        let func = Value::function(|_, _| Value::Number(3.0));
        assert_eq!(crate::page_arena::live_functions(), 1);
        let a = func.as_function().expect("function");
        let b = a.clone();
        let c = func.as_function().expect("function");
        assert!(a.ptr_eq(&b));
        assert!(a.ptr_eq(&c));
        assert_eq!(a.interned_handle(), func.function_handle());
        assert!(a.host_strong_count().is_none());
        assert!(b.host_strong_count().is_none());
        assert_eq!(crate::page_arena::live_functions(), 1);
        // Nested Value::function during call must not hold the arena RefCell.
        let maker = Value::function(|_, _| Value::function(|_, _| Value::Number(9.0)));
        assert_eq!(crate::page_arena::live_functions(), 2);
        let inner = maker.call(Value::Undefined, vec![]);
        assert!(inner.is_function());
        assert_eq!(inner.call(Value::Undefined, vec![]).to_number(), 9.0);
        assert_eq!(crate::page_arena::live_functions(), 3);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_functions(), 0);
        let stale = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            a.call(Value::Undefined, vec![])
        }));
        assert!(
            stale.is_err(),
            "stale interned function handle must panic after reset"
        );
    }

    #[test]
    fn interned_object_as_object_clone_is_handle_eq_and_live_table_stays_one() {
        crate::page_arena::reset();
        let obj = Value::object(HashMap::from([("k".into(), Value::Number(3.0))]));
        assert_eq!(crate::page_arena::live_objects(), 1);
        let a = obj.as_object().expect("object");
        let b = a.clone();
        let c = obj.as_object().expect("object");
        assert!(a.ptr_eq(&b));
        assert!(a.ptr_eq(&c));
        assert_eq!(a.interned_handle(), obj.object_handle());
        assert!(a.host_strong_count().is_none());
        assert!(b.host_strong_count().is_none());
        assert_eq!(crate::page_arena::live_objects(), 1);
        // Nested Value::object during get/set must not hold the arena RefCell.
        a.borrow_mut().set_direct(
            "child",
            Value::object(HashMap::from([("n".into(), Value::Number(9.0))])),
        );
        assert_eq!(obj.get_property("child").get_property("n").to_number(), 9.0);
        assert_eq!(crate::page_arena::live_objects(), 2);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_objects(), 0);
        let stale = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = a.borrow().get_direct("k");
        }));
        assert!(
            stale.is_err(),
            "stale interned object handle must panic after reset"
        );
    }

    #[test]
    fn interned_array_as_array_clone_is_handle_eq_and_live_table_stays_one() {
        crate::page_arena::reset();
        let arr = Value::array(vec![Value::Number(3.0)]);
        assert_eq!(crate::page_arena::live_arrays(), 1);
        let a = arr.as_array().expect("array");
        let b = a.clone();
        let c = arr.as_array().expect("array");
        assert!(a.ptr_eq(&b));
        assert!(a.ptr_eq(&c));
        assert_eq!(a.interned_handle(), arr.array_handle());
        assert!(a.host_strong_count().is_none());
        assert!(b.host_strong_count().is_none());
        assert_eq!(crate::page_arena::live_arrays(), 1);
        // Nested Value::array during get/set must not hold the arena RefCell.
        a.borrow_mut().push(Value::array(vec![Value::Number(9.0)]));
        assert_eq!(arr.get_property("1").get_property("0").to_number(), 9.0);
        assert_eq!(crate::page_arena::live_arrays(), 2);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_arrays(), 0);
        let stale = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = a.borrow().len();
        }));
        assert!(
            stale.is_err(),
            "stale interned array handle must panic after reset"
        );
    }

    #[test]
    fn interned_object_weak_restores_imm_handle_and_fails_after_reset() {
        crate::page_arena::reset();
        let obj = Value::object(HashMap::from([("k".into(), Value::Number(1.0))]));
        let weak = obj.as_object().expect("object").downgrade();
        let upgraded = weak.upgrade_value().expect("live interned object");
        assert!(upgraded.object_handle() == obj.object_handle());
        assert!(matches!(upgraded, Value::Imm(word) if word.is_object_handle()));
        assert_eq!(upgraded.get_property("k").to_number(), 1.0);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_objects(), 0);
        assert!(weak.upgrade_value().is_none());
    }

    #[test]
    fn interned_array_weak_restores_imm_handle_and_fails_after_reset() {
        crate::page_arena::reset();
        let arr = Value::array(vec![Value::Number(1.0)]);
        let weak = arr.as_array().expect("array").downgrade();
        let upgraded = weak.upgrade_value().expect("live interned array");
        assert!(upgraded.array_handle() == arr.array_handle());
        assert!(matches!(upgraded, Value::Imm(word) if word.is_array_handle()));
        assert_eq!(upgraded.get_property("0").to_number(), 1.0);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_arrays(), 0);
        assert!(weak.upgrade_value().is_none());
    }

    #[test]
    fn interned_function_weak_fails_after_reset() {
        crate::page_arena::reset();
        let func = Value::function(|_, _| Value::Number(1.0));
        let weak = func.as_function().expect("function").downgrade();
        let upgraded = weak.upgrade_value().expect("live interned function");
        assert!(upgraded.function_handle() == func.function_handle());
        assert_eq!(upgraded.call(Value::Undefined, vec![]).to_number(), 1.0);
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_functions(), 0);
        assert!(weak.upgrade_value().is_none());
    }

    #[test]
    fn compact_array_storage_stays_narrow_and_tracks_arena_refcounts() {
        crate::page_arena::reset();
        assert_eq!(std::mem::size_of::<ArrayStorage>(), 16);

        // Empty array allocates no heap buffer and stays narrow.
        let empty = Value::array(Vec::new());
        assert!(empty.as_array().expect("arr").borrow().is_narrow());
        assert_eq!(empty.as_array().expect("arr").borrow().len(), 0);

        // Interned object + primitives stay in 8-byte Immediate slots.
        let obj = Value::object(HashMap::from([("x".into(), Value::Number(42.0))]));
        let obj_handle = obj.object_handle().expect("arena obj");
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(1)
        );

        let arr = Value::array(vec![
            Value::Number(1.0),
            Value::Bool(true),
            Value::string("hello"),
            obj.clone(),
        ]);
        assert!(arr.as_array().expect("arr").borrow().is_narrow());
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(2)
        );

        // Reading via get() retains and drops properly.
        {
            let got = arr
                .as_array()
                .expect("arr")
                .borrow()
                .get(3)
                .expect("slot 3");
            assert_eq!(got.get_property("x").to_number(), 42.0);
            assert_eq!(
                crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
                Some(3)
            );
        }
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(2)
        );

        // Pushing another Immediate keeps narrow mode.
        arr.as_array().expect("arr").borrow_mut().push(obj.clone());
        assert!(arr.as_array().expect("arr").borrow().is_narrow());
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(3)
        );

        // Popping transfers ownership without leaking a refcount.
        let popped = arr
            .as_array()
            .expect("arr")
            .borrow_mut()
            .pop()
            .expect("pop");
        assert_eq!(popped.get_property("x").to_number(), 42.0);
        drop(popped);
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(2)
        );

        // Widening on non-Immediate Value preserves all existing elements and refcounts.
        let long = Value::from_js_string(JsString::heap("x".repeat(4096)));
        arr.as_array().expect("arr").borrow_mut().push(long.clone());
        assert!(!arr.as_array().expect("arr").borrow().is_narrow());
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(2)
        );
        assert_eq!(arr.get_property("0").to_number(), 1.0);
        assert_eq!(arr.get_property("3").get_property("x").to_number(), 42.0);
        assert_eq!(arr.get_property("4").to_js_string().len(), 4096);

        // Dropping the array releases the arena object refcount back to 1.
        drop(arr);
        assert_eq!(
            crate::page_arena::strong_count_of(crate::page_arena::SlotKind::Object, obj_handle),
            Some(1)
        );
        drop(obj);
        assert_eq!(crate::page_arena::live_objects(), 0);
        crate::page_arena::reset();
    }

    #[test]
    fn compact_array_storage_lazy_elements_lifecycle() {
        crate::page_arena::reset();
        let lazy = ArrayStorage::new_lazy(3, || {
            vec![
                Value::Number(10.0),
                Value::Number(20.0),
                Value::Number(30.0),
            ]
        });
        assert!(lazy.is_lazy());
        assert_eq!(lazy.len(), 3);
        assert!(lazy.is_lazy());
        assert_eq!(lazy.get(1).unwrap().to_number(), 20.0);
        assert!(!lazy.is_lazy());
        assert!(lazy.is_narrow());
        assert_eq!(lazy.len(), 3);
        drop(lazy);
        crate::page_arena::reset();
    }

    #[test]
    fn leftover_interned_immediate_is_dead_after_reset_and_does_not_alias() {
        crate::page_arena::reset();
        let old_obj = Value::object(HashMap::from([("k".into(), Value::Number(1.0))]));
        let old_arr = Value::array(vec![Value::Number(2.0)]);
        let old_fn = Value::function(|_, _| Value::Number(3.0));
        assert!(old_obj.as_object().is_some());
        assert!(old_arr.as_array().is_some());
        assert!(old_fn.as_function().is_some());

        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_objects(), 0);
        assert_eq!(crate::page_arena::live_arrays(), 0);
        assert_eq!(crate::page_arena::live_functions(), 0);
        assert!(old_obj.as_object().is_none());
        assert!(old_arr.as_array().is_none());
        assert!(old_fn.as_function().is_none());
        assert!(old_obj.get_property("k").is_undefined());
        assert!(old_arr.get_property("0").is_undefined());
        assert!(old_fn.call(Value::Undefined, vec![]).is_undefined());

        let new_obj = Value::object(HashMap::from([("k".into(), Value::Number(9.0))]));
        let new_arr = Value::array(vec![Value::Number(8.0)]);
        let new_fn = Value::function(|_, _| Value::Number(7.0));
        assert!(new_obj.as_object().is_some());
        assert!(old_obj.as_object().is_none());
        assert!(!old_obj.strict_eq(&new_obj));
        assert!(!old_arr.strict_eq(&new_arr));
        assert!(!old_fn.strict_eq(&new_fn));
        assert_eq!(new_obj.get_property("k").to_number(), 9.0);
        assert_eq!(new_arr.get_property("0").to_number(), 8.0);
        assert_eq!(new_fn.call(Value::Undefined, vec![]).to_number(), 7.0);
        assert!(old_obj.get_property("k").is_undefined());
        assert!(old_fn.call(Value::Undefined, vec![]).is_undefined());
    }

    #[test]
    fn interned_string_handles_drop_on_page_reset() {
        crate::page_arena::reset();
        let s = Value::string("reset-drops-imm-handle");
        assert!(matches!(s, Value::Imm(word) if word.is_interned_string()));
        crate::page_arena::reset();
        assert_eq!(crate::page_arena::live_handles(), 0);
        assert_eq!(JsString::interned_table_bytes(), 0);
    }
}

#[cfg(feature = "leak-detector")]
pub(crate) mod leak_edges {
    //! Read-only edge extraction for [`crate::leak_detector`]. Never clones
    //! or drops a `Value`, so no count changes while the graph is scanned.
    use super::*;
    use crate::leak_detector::LeakTarget;
    use crate::page_arena::SlotKind;

    pub(crate) fn value_target(value: &Value) -> Option<LeakTarget> {
        match value {
            Value::Imm(imm) => imm
                .arena_slot()
                .map(|(kind, handle)| LeakTarget::Arena(kind, handle)),
            Value::Object(rc) => Some(LeakTarget::HostObject(
                Rc::as_ptr(rc),
                Rc::strong_count(rc) as u32,
            )),
            Value::Array(rc) => Some(LeakTarget::HostArray(
                Rc::as_ptr(rc),
                Rc::strong_count(rc) as u32,
            )),
            Value::Function(rc) => Some(LeakTarget::HostFunction(
                Rc::as_ptr(rc),
                Rc::strong_count(rc) as u32,
            )),
            Value::String(_) => None,
        }
    }

    pub(crate) fn push_value(out: &mut Vec<(String, LeakTarget)>, label: String, value: &Value) {
        if let Some(target) = value_target(value) {
            out.push((label, target));
        }
    }

    impl JsObjectRef {
        pub(crate) fn leak_target(&self) -> LeakTarget {
            match &self.repr {
                JsObjectRepr::Interned { handle, .. } => {
                    LeakTarget::Arena(SlotKind::Object, *handle)
                }
                JsObjectRepr::Host(rc) => {
                    LeakTarget::HostObject(Rc::as_ptr(rc), Rc::strong_count(rc) as u32)
                }
            }
        }
    }

    impl ArrayStorage {
        pub(crate) fn leak_edges(&self, out: &mut Vec<(String, LeakTarget)>) {
            if self.is_lazy() {
                return;
            }
            let raw = unsafe { *self.buf.get() };
            if raw.is_null() {
                return;
            }
            let hdr = raw as *mut ArrayBufHeader;
            unsafe {
                let len = (*hdr).len as usize;
                if ((*hdr).cap & ARRAY_BUF_WIDE_BIT) != 0 {
                    let base = buf_val_ptr(hdr);
                    for index in 0..len {
                        push_value(out, format!("[{index}]"), &*base.add(index));
                    }
                } else {
                    let base = buf_imm_ptr(hdr);
                    for index in 0..len {
                        if let Some((kind, handle)) = (*base.add(index)).arena_slot() {
                            out.push((format!("[{index}]"), LeakTarget::Arena(kind, handle)));
                        }
                    }
                }
            }
        }
    }

    impl FunctionData {
        /// Pushes the visible strong edges; returns `true` when the function
        /// is a native closure whose captures cannot be enumerated.
        pub(crate) fn leak_edges(&self, out: &mut Vec<(String, LeakTarget)>) -> bool {
            if let Some(props) = self.try_borrow_props() {
                for key in props.keys() {
                    if let Some(value) = props.get(key) {
                        push_value(out, format!(".{key}"), &value);
                    }
                }
            }
            match self.body_ref() {
                FunctionBodyRef::Dyn(_) => true,
                FunctionBodyRef::Bump { .. } => false,
                FunctionBodyRef::Bound { target, this_arg } => {
                    let target = std::mem::ManuallyDrop::new(Value::Imm(target));
                    let this_arg = std::mem::ManuallyDrop::new(Value::Imm(this_arg));
                    push_value(out, "bound.target".to_string(), &target);
                    push_value(out, "bound.this".to_string(), &this_arg);
                    false
                }
                FunctionBodyRef::Aot { captures, .. } => {
                    let mut ids = captures.keys().copied().collect::<Vec<_>>();
                    ids.sort_unstable();
                    for id in ids {
                        match captures.get_ref(&id).expect("capture id") {
                            AotCaptureRef::Cell(cell_ptr) | AotCaptureRef::ConstCell(cell_ptr) => {
                                let cell = captures
                                    .get_ref(&id)
                                    .and_then(|c| c.clone_cell().or_else(|| c.clone_const_cell()))
                                    .expect("cell");
                                out.push((
                                    format!("capture#{id}"),
                                    LeakTarget::HostCell(
                                        cell_ptr,
                                        (Rc::strong_count(&cell) - 1) as u32,
                                    ),
                                ));
                            }
                            AotCaptureRef::ConstValue(value) => {
                                push_value(out, format!("capture#{id}"), &value);
                            }
                            AotCaptureRef::Accessors(getter, setter) => {
                                push_value(out, format!("capture#{id}.get"), &getter);
                                push_value(out, format!("capture#{id}.set"), &setter);
                            }
                            AotCaptureRef::Number(_) => {}
                        }
                    }
                    false
                }
            }
        }

        pub(crate) fn leak_label(&self) -> String {
            let name = self
                .try_borrow_props()
                .and_then(|props| props.get("name").and_then(|name| name.as_js_string()))
                .map(|name| name.as_str().to_string())
                .unwrap_or_default();
            let kind = match self.body_ref() {
                FunctionBodyRef::Dyn(_) => "native closure",
                FunctionBodyRef::Aot { .. } => "AOT function",
                FunctionBodyRef::Bump { .. } => "AOT counter function",
                FunctionBodyRef::Bound { .. } => "bound function",
            };
            if name.is_empty() {
                kind.to_string()
            } else {
                format!("{kind} {name}")
            }
        }
    }
}

#[cfg(test)]
mod js_sort_tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn show(array: &Value) -> String {
        array
            .as_array()
            .unwrap()
            .borrow()
            .to_vec()
            .iter()
            .map(|value| {
                if is_array_hole(value) {
                    "<hole>".to_string()
                } else if value
                    .as_number()
                    .is_some_and(|n| n == 0.0 && n.is_sign_negative())
                {
                    "-0".to_string()
                } else {
                    value.to_js_string()
                }
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    fn numbers(values: &[f64]) -> Value {
        Value::array(values.iter().map(|&n| Value::Number(n)).collect())
    }

    fn strings(values: &[&str]) -> Value {
        Value::array(values.iter().map(|&s| Value::from(s)).collect())
    }

    fn random_comparator() -> Value {
        let seed = Rc::new(Cell::new(12345_u64));
        Value::function(move |_, _| {
            let mut s = seed.get();
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            seed.set(s);
            Value::Number((s % 3) as f64 - 1.0)
        })
    }

    fn descending(a: &Value, b: &Value) -> Value {
        Value::Number(b.to_number() - a.to_number())
    }

    #[test]
    fn inconsistent_comparator_never_panics() {
        for len in [2, 10, 23, 64, 100, 257, 1000] {
            let input: Vec<f64> = (0..len).map(|i| ((i * 37) % len) as f64).collect();
            let array = numbers(&input);
            array.call_method("sort", vec![random_comparator()]);
            let mut result: Vec<i64> = array
                .as_array()
                .unwrap()
                .borrow()
                .to_vec()
                .iter()
                .map(|v| v.to_number() as i64)
                .collect();
            result.sort_unstable();
            assert_eq!(result, (0..len as i64).collect::<Vec<_>>(), "len {len}");
        }
    }

    #[test]
    fn nan_and_negative_zero_comparator_results_mean_equal() {
        for result in [f64::NAN, -0.0, 0.0] {
            let array = numbers(&[3.0, 1.0, 2.0, 1.0]);
            array.call_method(
                "sort",
                vec![Value::function(move |_, _| Value::Number(result))],
            );
            assert_eq!(show(&array), "3,1,2,1");
        }
        // A comparator returning undefined gives ToNumber NaN.
        let array = numbers(&[3.0, 1.0, 2.0]);
        array.call_method("sort", vec![Value::function(|_, _| Value::Undefined)]);
        assert_eq!(show(&array), "3,1,2");
    }

    #[test]
    fn sort_is_stable() {
        let items: Vec<Value> = [(2, "a"), (1, "b"), (2, "c"), (1, "d"), (2, "e"), (0, "f")]
            .iter()
            .map(|&(key, tag)| {
                Value::object(HashMap::from([
                    ("key".into(), Value::Number(key as f64)),
                    ("tag".into(), Value::from(tag)),
                ]))
            })
            .collect();
        let array = Value::array(items);
        array.call_method(
            "sort",
            vec![Value::function(|_, args| {
                Value::Number(
                    args[0].get_property("key").to_number()
                        - args[1].get_property("key").to_number(),
                )
            })],
        );
        let tags: Vec<String> = array
            .as_array()
            .unwrap()
            .borrow()
            .to_vec()
            .iter()
            .map(|v| v.get_property("tag").to_js_string())
            .collect();
        assert_eq!(tags, ["f", "b", "d", "a", "c", "e"]);
    }

    #[test]
    fn undefined_and_holes_sort_last_without_calling_the_comparator() {
        let array = Value::array(vec![
            Value::Number(3.0),
            Value::Undefined,
            array_hole(),
            Value::Number(1.0),
            Value::Undefined,
            array_hole(),
            Value::Number(2.0),
        ]);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let seen = calls.clone();
        array.call_method(
            "sort",
            vec![Value::function(move |_, args| {
                seen.borrow_mut()
                    .push((args[0].to_js_string(), args[1].to_js_string()));
                descending(&args[0], &args[1])
            })],
        );
        assert_eq!(show(&array), "3,2,1,undefined,undefined,<hole>,<hole>");
        assert!(!calls.borrow().is_empty());
        for (left, right) in calls.borrow().iter() {
            assert!(
                left != "undefined" && right != "undefined",
                "{left} {right}"
            );
            assert!(left != "[object Object]" && right != "[object Object]");
        }

        let array = Value::array(vec![
            Value::from("z"),
            Value::Undefined,
            array_hole(),
            Value::from("undefined!"),
        ]);
        array.call_method("sort", vec![]);
        assert_eq!(show(&array), "undefined!,z,undefined,<hole>");
    }

    #[test]
    fn default_sort_uses_utf16_code_unit_order() {
        let array = numbers(&[10.0, 9.0, 1.0, 100.0]);
        array.call_method("sort", vec![]);
        assert_eq!(show(&array), "1,10,100,9");
        let array = strings(&["b", "\u{10000}", "a", "\u{F900}", "B"]);
        array.call_method("sort", vec![]);
        assert_eq!(show(&array), "B,a,b,\u{10000},\u{F900}");
        let array = numbers(&[2.0, 1.0]);
        array.call_method("sort", vec![Value::Undefined]);
        assert_eq!(show(&array), "1,2");
    }

    #[test]
    fn non_callable_comparator_throws_type_error() {
        let array = numbers(&[2.0, 1.0]);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            array.call_method("sort", vec![Value::Number(5.0)])
        }));
        let payload = outcome.expect_err("non-callable comparator must throw");
        let thrown = payload.downcast::<PanicValue>().expect("JS throw");
        assert_eq!(thrown.0.get_property("name").to_js_string(), "TypeError");
        assert_eq!(show(&array), "2,1");
    }

    #[test]
    fn throwing_comparator_propagates_and_leaves_the_array_unchanged() {
        let array = numbers(&[3.0, 1.0, 2.0]);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            array.call_method(
                "sort",
                vec![Value::function(|_, _| {
                    throw_value(crate::intrinsics::type_error("stop"))
                })],
            )
        }));
        let thrown = outcome
            .expect_err("comparator throw must propagate")
            .downcast::<PanicValue>()
            .expect("JS throw");
        assert_eq!(thrown.0.get_property("message").to_js_string(), "stop");
        assert_eq!(show(&array), "3,1,2");
    }
}
