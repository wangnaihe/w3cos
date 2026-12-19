//! Frame slots for AOT functions whose binding ids are sparse.
//!
//! Binding ids are known when the function is compiled, so the frame keeps
//! them in a sorted static table and the values in a compact vector. This is
//! the same idea as V8's register file / Blink's ScriptState-free bytecode
//! frames: a slot is an index, not a hashed key. The method names match
//! `HashMap` so the emitted code reads the same for every storage shape.

/// Values indexed by a sorted, compile-time list of binding ids.
pub struct SparseSlots<T> {
    ids: &'static [u32],
    slots: Vec<Option<T>>,
}

impl<T> SparseSlots<T> {
    #[inline]
    pub fn new(ids: &'static [u32]) -> Self {
        debug_assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        let mut slots = Vec::with_capacity(ids.len());
        slots.resize_with(ids.len(), || None);
        Self { ids, slots }
    }

    #[inline]
    fn index(&self, id: u32) -> Option<usize> {
        self.ids.binary_search(&id).ok()
    }

    #[inline]
    pub fn get(&self, id: &u32) -> Option<&T> {
        let index = self.index(*id)?;
        self.slots[index].as_ref()
    }

    #[inline]
    pub fn get_mut(&mut self, id: &u32) -> Option<&mut T> {
        let index = self.index(*id)?;
        self.slots[index].as_mut()
    }

    /// Ids outside the table are never read by the frame (captures maps may
    /// carry the enclosing function's other bindings), so they are dropped.
    #[inline]
    pub fn insert(&mut self, id: u32, value: T) -> Option<T> {
        let index = self.index(id)?;
        self.slots[index].replace(value)
    }
}

/// Write a [crate::Value] into a frame register slot out of line.
///
/// Keeping *slot = value in one non-inlined function avoids duplicating
/// drop_in_place::<Value> and its unwind landing pad at every generated
/// register assignment in AOT frames. Argument order is (value, slot) so
/// the RHS expression finishes borrowing self before slot is borrowed.
#[inline(never)]
pub fn put_value(value: crate::Value, slot: &mut crate::Value) {
    *slot = value;
}

/// Initialize a non-escaping value-binding slot out of line.
#[inline(never)]
pub fn init_val_binding(value: crate::Value, slot: &mut Option<crate::Value>) {
    *slot = Some(value);
}

/// Read an initialized non-escaping value-binding slot into a frame register
/// out of line, returning a TDZ ReferenceError when uninitialized.
#[inline(never)]
pub fn load_val_binding(
    slot: &Option<crate::Value>,
    dst: &mut crate::Value,
) -> Result<(), crate::Value> {
    match slot {
        Some(value) => {
            *dst = value.clone();
            Ok(())
        }
        None => Err(crate::intrinsics::reference_error(
            "binding is not initialized",
        )),
    }
}

/// Update an initialized non-escaping value-binding slot out of line,
/// returning a TDZ ReferenceError when uninitialized.
#[inline(never)]
pub fn store_val_binding(
    value: crate::Value,
    slot: &mut Option<crate::Value>,
) -> Result<(), crate::Value> {
    match slot {
        Some(existing) => {
            *existing = value;
            Ok(())
        }
        None => Err(crate::intrinsics::reference_error(
            "binding is not initialized",
        )),
    }
}

/// Read a captured or shared-cell binding into a frame register out of line.
#[inline(never)]
pub fn load_binding_slot(
    getter: Option<&crate::Value>,
    cell: Option<&std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>,
    dst: &mut crate::Value,
) -> Result<(), crate::Value> {
    if let Some(getter) = getter {
        let value = getter.call_slice_completion(crate::Value::Undefined, &[])?;
        *dst = value;
        Ok(())
    } else if let Some(cell) = cell {
        let binding = cell.borrow();
        if binding.1 {
            *dst = binding.0.clone();
            Ok(())
        } else {
            Err(crate::intrinsics::reference_error(
                "binding is not initialized",
            ))
        }
    } else {
        Err(crate::intrinsics::reference_error(
            "binding is not initialized",
        ))
    }
}

/// Write a captured or shared-cell binding out of line.
#[inline(never)]
pub fn store_binding_slot(
    value: crate::Value,
    setter: Option<&crate::Value>,
    cell: Option<&std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>,
) -> Result<(), crate::Value> {
    if let Some(setter) = setter {
        if !setter.is_callable() {
            return Err(crate::intrinsics::type_error(
                "captured binding is immutable",
            ));
        }
        setter.call_slice_completion(crate::Value::Undefined, std::slice::from_ref(&value))?;
        Ok(())
    } else if let Some(binding) = cell {
        let mut binding = binding.borrow_mut();
        if !binding.1 {
            return Err(crate::intrinsics::reference_error(
                "binding is not initialized",
            ));
        }
        binding.0 = value;
        Ok(())
    } else {
        Err(crate::intrinsics::reference_error("missing binding"))
    }
}

/// Build the (getter, setter) accessor pair for a shared numeric capture cell
/// out of line so every AOT function that unpacks AotCapture::Number reuses
/// one pair of closure types instead of monomorphizing two per function.
#[inline(never)]
pub fn number_capture_accessors(
    cell: &std::rc::Rc<std::cell::Cell<Option<f64>>>,
) -> (crate::Value, crate::Value) {
    let getter_cell = std::rc::Rc::clone(cell);
    let setter_cell = std::rc::Rc::clone(cell);
    let getter = crate::Value::function(move |_, _| match getter_cell.get() {
        Some(n) => crate::Value::Number(n),
        None => crate::Value::Undefined,
    });
    let setter = crate::Value::function(move |_, arguments| {
        let next = arguments
            .first()
            .map(|value| value.to_number())
            .unwrap_or(f64::NAN);
        setter_cell.set(Some(next));
        crate::Value::Undefined
    });
    (getter, setter)
}

#[inline(never)]
fn weak_ref_getter(target: crate::Value) -> crate::Value {
    let weak = crate::intrinsics::construct(&crate::weak::weak_ref_class(), vec![target]);
    crate::Value::function(move |_, _| weak.call_method("deref", Vec::new()))
}

/// Forward one parent capture or binding cell into a nested closure's capture
/// map out of line.
///
/// Keeping const-cell getter creation, weak-ref deref getter creation, and
/// missing-capture throwing here avoids monomorphizing new Value::function
/// closures and unwind pads at every CreateClosure instruction.
#[inline(never)]
pub fn nest_capture(
    out: &mut crate::AotCaptureMap,
    capture_id: u32,
    getter: Option<crate::Value>,
    setter: Option<crate::Value>,
    cell: Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>,
    mutable: bool,
    weaken: bool,
) {
    if let Some(getter) = getter {
        let setter = setter.unwrap_or(crate::Value::Undefined);
        if weaken {
            let target = getter.call(crate::Value::Undefined, Vec::new());
            if target.is_object() || target.is_array() || target.is_function() {
                out.insert(
                    capture_id,
                    crate::AotCapture::Accessors(weak_ref_getter(target), crate::Value::Undefined),
                );
                return;
            }
        }
        out.insert(capture_id, crate::AotCapture::Accessors(getter, setter));
    } else if let Some(cell) = cell {
        if mutable {
            if weaken {
                let target = cell.borrow().0.clone();
                if target.is_object() || target.is_array() || target.is_function() {
                    out.insert(
                        capture_id,
                        crate::AotCapture::Accessors(
                            weak_ref_getter(target),
                            crate::Value::Undefined,
                        ),
                    );
                    return;
                }
            }
            out.insert(capture_id, crate::AotCapture::Cell(cell));
        } else {
            let const_cell = std::rc::Rc::clone(&cell);
            let const_getter = crate::Value::function(move |_, _| {
                let binding = const_cell.borrow();
                if binding.1 {
                    binding.0.clone()
                } else {
                    crate::throw_value(crate::intrinsics::reference_error(
                        "binding is not initialized",
                    ))
                }
            });
            if weaken {
                let target = const_getter.call(crate::Value::Undefined, Vec::new());
                if target.is_object() || target.is_array() || target.is_function() {
                    out.insert(
                        capture_id,
                        crate::AotCapture::Accessors(
                            weak_ref_getter(target),
                            crate::Value::Undefined,
                        ),
                    );
                    return;
                }
            }
            out.insert(
                capture_id,
                crate::AotCapture::Accessors(const_getter, crate::Value::Undefined),
            );
        }
    } else {
        crate::throw_value(crate::intrinsics::reference_error(
            "missing nested generator capture",
        ));
    }
}

/// Populate dense/inline binding and capture accessor slices from a closure's
/// capture map out of line.
///
/// Outlining the capture-unpacking loop avoids emitting a per-function loop,
/// AotCapture match, and Rc/Value clone + drop glue in every generated
/// Frame::new.
#[inline(never)]
pub fn init_captures_dense(
    captures: &crate::AotCaptureMap,
    bindings: &mut [Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>],
    capture_getters: &mut [Option<crate::Value>],
    capture_setters: &mut [Option<crate::Value>],
) {
    for (binding, capture) in captures.iter() {
        let index = *binding as usize;
        match capture {
            crate::AotCapture::Accessors(getter, setter) => {
                if let Some(slot) = capture_getters.get_mut(index) {
                    *slot = Some(getter.clone());
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(setter.clone());
                }
            }
            crate::AotCapture::Cell(cell) => {
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = Some(std::rc::Rc::clone(cell));
                }
            }
            crate::AotCapture::Number(cell) => {
                let (getter, setter) = number_capture_accessors(cell);
                if let Some(slot) = capture_getters.get_mut(index) {
                    *slot = Some(getter);
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(setter);
                }
            }
        }
    }
}

/// Populate packed inline binding and capture accessor slices from a closure's
/// capture map using a compact ids table out of line.
#[inline(never)]
pub fn init_captures_packed(
    captures: &crate::AotCaptureMap,
    ids: &[u32],
    bindings: &mut [Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>],
    capture_getters: &mut [Option<crate::Value>],
    capture_setters: &mut [Option<crate::Value>],
) {
    for (binding, capture) in captures.iter() {
        let Some(index) = ids.iter().position(|id| id == binding) else {
            continue;
        };
        match capture {
            crate::AotCapture::Accessors(getter, setter) => {
                if let Some(slot) = capture_getters.get_mut(index) {
                    *slot = Some(getter.clone());
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(setter.clone());
                }
            }
            crate::AotCapture::Cell(cell) => {
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = Some(std::rc::Rc::clone(cell));
                }
            }
            crate::AotCapture::Number(cell) => {
                let (getter, setter) = number_capture_accessors(cell);
                if let Some(slot) = capture_getters.get_mut(index) {
                    *slot = Some(getter);
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(setter);
                }
            }
        }
    }
}

/// Populate sparse binding and capture accessor tables from a closure's
/// capture map out of line.
#[inline(never)]
pub fn init_captures_sparse(
    captures: &crate::AotCaptureMap,
    bindings: &mut SparseSlots<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>,
    capture_getters: &mut SparseSlots<crate::Value>,
    capture_setters: &mut SparseSlots<crate::Value>,
) {
    for (binding, capture) in captures.iter() {
        match capture {
            crate::AotCapture::Accessors(getter, setter) => {
                capture_getters.insert(*binding, getter.clone());
                capture_setters.insert(*binding, setter.clone());
            }
            crate::AotCapture::Cell(cell) => {
                bindings.insert(*binding, std::rc::Rc::clone(cell));
            }
            crate::AotCapture::Number(cell) => {
                let (getter, setter) = number_capture_accessors(cell);
                capture_getters.insert(*binding, getter);
                capture_setters.insert(*binding, setter);
            }
        }
    }
}

/// Look up an optional Value slot by index out of line.
///
/// Replaces per-site .get(i).and_then(|slot| slot.as_ref()) calls, avoiding
/// a unique anonymous closure type and Option::and_then monomorphization at
/// every LoadBinding/StoreBinding/CreateClosure site.
#[inline(never)]
pub fn slot_ref(slots: &[Option<crate::Value>], index: usize) -> Option<&crate::Value> {
    slots.get(index).and_then(Option::as_ref)
}

/// Clone an optional Value slot by index out of line.
#[inline(never)]
pub fn slot_cloned(slots: &[Option<crate::Value>], index: usize) -> Option<crate::Value> {
    slots.get(index).and_then(Option::as_ref).cloned()
}

/// Look up an optional shared binding cell by index out of line.
#[inline(never)]
pub fn binding_ref(
    slots: &[Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>],
    index: usize,
) -> Option<&std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>> {
    slots.get(index).and_then(Option::as_ref)
}

/// Clone an optional shared binding cell by index out of line.
#[inline(never)]
pub fn binding_cloned(
    slots: &[Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>],
    index: usize,
) -> Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>> {
    slots.get(index).and_then(Option::as_ref).cloned()
}

/// Read a shared numeric capture cell by binding id out of line.
#[inline(never)]
pub fn num_cell_get(
    cells: &std::collections::HashMap<u32, std::rc::Rc<std::cell::Cell<Option<f64>>>>,
    binding: u32,
) -> Option<f64> {
    cells.get(&binding).and_then(|cell| cell.get())
}

/// Unwrap a completion-returning AOT function result or throw its JS
/// exception out of line.
///
/// Replaces per-function .unwrap_or_else(|e| throw_value(e)) wrappers,
/// avoiding a unique closure type and Result::unwrap_or_else monomorphization
/// for every generated AOT function.
#[inline(never)]
pub fn unwrap_or_throw(result: Result<crate::Value, crate::Value>) -> crate::Value {
    match result {
        Ok(value) => value,
        Err(exception) => crate::throw_value(exception),
    }
}

/// Read an argument by index out of line, defaulting to Value::Undefined.
#[inline(never)]
pub fn arg_value(args: &[crate::Value], index: usize) -> crate::Value {
    args.get(index).cloned().unwrap_or(crate::Value::Undefined)
}

/// Read a numeric argument by index out of line, defaulting to f64::NAN.
#[inline(never)]
pub fn arg_number(args: &[crate::Value], index: usize) -> f64 {
    args.get(index).map_or(f64::NAN, |value| value.to_number())
}

/// Allocate a shared binding cell out of line.
#[inline(never)]
pub fn new_binding_cell(
    value: crate::Value,
    initialized: bool,
) -> std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>> {
    std::rc::Rc::new(std::cell::RefCell::new((value, initialized)))
}

/// Allocate an undefined shared binding cell out of line.
#[inline(never)]
pub fn new_undef_binding_cell(
    initialized: bool,
) -> std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>> {
    std::rc::Rc::new(std::cell::RefCell::new((
        crate::Value::Undefined,
        initialized,
    )))
}

/// Allocate a parameter binding cell from an argument slice out of line.
#[inline(never)]
pub fn new_arg_binding_cell(
    args: &[crate::Value],
    index: usize,
) -> std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>> {
    let value = args.get(index).cloned().unwrap_or(crate::Value::Undefined);
    std::rc::Rc::new(std::cell::RefCell::new((value, true)))
}

/// Allocate an arguments-array binding cell from an argument slice out of line.
#[inline(never)]
pub fn new_arguments_binding_cell(
    args: &[crate::Value],
) -> std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>> {
    let array = crate::intrinsics::create_array(args.to_vec());
    std::rc::Rc::new(std::cell::RefCell::new((array, true)))
}

/// Allocate a rest-parameter array binding cell from an argument slice out of line.
#[inline(never)]
pub fn new_rest_binding_cell(
    args: &[crate::Value],
    skip: usize,
) -> std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>> {
    let rest = if skip < args.len() {
        args[skip..].to_vec()
    } else {
        Vec::new()
    };
    let array = crate::intrinsics::create_array(rest);
    std::rc::Rc::new(std::cell::RefCell::new((array, true)))
}

/// Construct an empty JS object out of line so every {} literal does not
/// inline HashMap::new() + Value::object + HashMap drop glue.
#[inline(never)]
pub fn empty_object() -> crate::Value {
    crate::Value::object(std::collections::HashMap::new())
}

/// Construct a JS object from a slice of (key, value) pairs out of line.
///
/// Replaces per-arity HashMap::from([(String, Value); N]) + array::IntoIter
/// monomorphizations and per-key to_js_string() String drop glue across all
/// generated object literals.
#[inline(never)]
pub fn object_from_entries(entries: &mut [(crate::Value, crate::Value)]) -> crate::Value {
    let mut map = std::collections::HashMap::with_capacity(entries.len());
    for (key, value) in entries.iter_mut() {
        let name = key.to_js_string();
        let val = std::mem::replace(value, crate::Value::Undefined);
        map.insert(name, val);
    }
    crate::Value::object(map)
}

/// Construct an empty JS array out of line.
#[inline(never)]
pub fn empty_array() -> crate::Value {
    crate::Value::array(Vec::new())
}

/// Construct a JS array from a mutable slice of elements out of line.
///
/// Replaces per-arity vec![...] box_new/into_vec monomorphizations at every
/// generated array literal while moving elements out without extra clones.
#[inline(never)]
pub fn array_from_elements(elements: &mut [crate::Value]) -> crate::Value {
    let mut vec = Vec::with_capacity(elements.len());
    for element in elements.iter_mut() {
        vec.push(std::mem::replace(element, crate::Value::Undefined));
    }
    crate::Value::array(vec)
}

/// Invoke a dynamic-key method completion from a mutable argument slice out
/// of line, avoiding per-arity vec![...] monomorphizations at CallMethod sites.
#[inline(never)]
pub fn call_method_completion_slice(
    object: &crate::Value,
    key: &crate::Value,
    arguments: &mut [crate::Value],
) -> Result<crate::Value, crate::Value> {
    let mut args = Vec::with_capacity(arguments.len());
    for arg in arguments.iter_mut() {
        args.push(std::mem::replace(arg, crate::Value::Undefined));
    }
    crate::intrinsics::call_method_completion(object, key, args)
}

#[cfg(test)]
mod tests {
    use super::SparseSlots;

    #[test]
    fn sparse_slots_behave_like_a_map_for_known_ids() {
        let mut slots = SparseSlots::new(&[3, 40, 977]);
        assert!(slots.get(&40).is_none());
        assert_eq!(slots.insert(40, "a"), None);
        assert_eq!(slots.insert(40, "b"), Some("a"));
        assert_eq!(slots.get(&40), Some(&"b"));
        *slots.get_mut(&40).unwrap() = "c";
        assert_eq!(slots.get(&40), Some(&"c"));
        assert_eq!(slots.insert(5, "x"), None);
        assert!(slots.get(&5).is_none());
        assert!(slots.get(&977).is_none());
    }

    #[test]
    fn nest_capture_forwards_mutable_cell_and_const_accessor() {
        let cell = std::rc::Rc::new(std::cell::RefCell::new((crate::Value::Number(7.0), true)));
        let mut out = crate::AotCaptureMap::new();
        super::nest_capture(
            &mut out,
            1,
            None,
            None,
            Some(std::rc::Rc::clone(&cell)),
            true,
            false,
        );
        assert!(matches!(out.get(&1), Some(crate::AotCapture::Cell(_))));

        super::nest_capture(&mut out, 2, None, None, Some(cell), false, false);
        match out.get(&2) {
            Some(crate::AotCapture::Accessors(getter, setter)) => {
                assert_eq!(*setter, crate::Value::Undefined);
                assert_eq!(
                    getter.call(crate::Value::Undefined, Vec::new()),
                    crate::Value::Number(7.0)
                );
            }
            _ => panic!("expected const accessor capture"),
        }

        let obj = crate::Value::object(std::collections::HashMap::new());
        obj.set_property("k", crate::Value::Number(42.0));
        let weak_cell = std::rc::Rc::new(std::cell::RefCell::new((obj.clone(), true)));
        super::nest_capture(&mut out, 3, None, None, Some(weak_cell), true, true);
        match out.get(&3) {
            Some(crate::AotCapture::Accessors(getter, setter)) => {
                assert_eq!(*setter, crate::Value::Undefined);
                let derefed = getter.call(crate::Value::Undefined, Vec::new());
                assert_eq!(derefed.get_property("k"), crate::Value::Number(42.0));
            }
            _ => panic!("expected weakened accessor capture"),
        }
    }

    #[test]
    fn binding_slot_helpers_enforce_tdz_immutability_and_updates() {
        let mut slot = None;
        let mut dst = crate::Value::Undefined;
        assert!(super::load_val_binding(&slot, &mut dst).is_err());
        assert!(super::store_val_binding(crate::Value::Number(1.0), &mut slot).is_err());

        super::init_val_binding(crate::Value::Number(10.0), &mut slot);
        assert!(super::load_val_binding(&slot, &mut dst).is_ok());
        assert_eq!(dst, crate::Value::Number(10.0));
        assert!(super::store_val_binding(crate::Value::Number(20.0), &mut slot).is_ok());
        assert!(super::load_val_binding(&slot, &mut dst).is_ok());
        assert_eq!(dst, crate::Value::Number(20.0));

        let uninit = std::rc::Rc::new(std::cell::RefCell::new((crate::Value::Undefined, false)));
        assert!(super::load_binding_slot(None, Some(&uninit), &mut dst).is_err());
        assert!(super::store_binding_slot(crate::Value::Number(1.0), None, Some(&uninit)).is_err());
        assert!(
            super::store_binding_slot(
                crate::Value::Number(1.0),
                Some(&crate::Value::Undefined),
                None
            )
            .is_err()
        );

        let cell = std::rc::Rc::new(std::cell::RefCell::new((crate::Value::Number(5.0), true)));
        assert!(super::load_binding_slot(None, Some(&cell), &mut dst).is_ok());
        assert_eq!(dst, crate::Value::Number(5.0));
        assert!(super::store_binding_slot(crate::Value::Number(9.0), None, Some(&cell)).is_ok());
        assert!(super::load_binding_slot(None, Some(&cell), &mut dst).is_ok());
        assert_eq!(dst, crate::Value::Number(9.0));
    }

    #[test]
    fn init_captures_helpers_unpack_dense_packed_and_sparse() {
        let cell = std::rc::Rc::new(std::cell::RefCell::new((crate::Value::Number(11.0), true)));
        let num_cell = std::rc::Rc::new(std::cell::Cell::new(Some(3.5)));
        let getter = crate::Value::function(|_, _| crate::Value::Number(99.0));
        let setter = crate::Value::Undefined;
        let mut captures = crate::AotCaptureMap::new();
        captures.insert(0, crate::AotCapture::Cell(std::rc::Rc::clone(&cell)));
        captures.insert(2, crate::AotCapture::Accessors(getter, setter));
        captures.insert(5, crate::AotCapture::Number(std::rc::Rc::clone(&num_cell)));

        // Dense
        let mut d_bindings = [const { None }; 6];
        let mut d_getters = [const { None }; 6];
        let mut d_setters = [const { None }; 6];
        super::init_captures_dense(&captures, &mut d_bindings, &mut d_getters, &mut d_setters);
        assert!(d_bindings[0].is_some());
        assert!(d_getters[2].is_some());
        assert_eq!(
            d_getters[5]
                .as_ref()
                .unwrap()
                .call(crate::Value::Undefined, Vec::new()),
            crate::Value::Number(3.5)
        );

        // Packed
        let mut p_bindings = [const { None }; 3];
        let mut p_getters = [const { None }; 3];
        let mut p_setters = [const { None }; 3];
        super::init_captures_packed(
            &captures,
            &[0, 2, 5],
            &mut p_bindings,
            &mut p_getters,
            &mut p_setters,
        );
        assert!(p_bindings[0].is_some());
        assert!(p_getters[1].is_some());
        assert_eq!(
            p_getters[2]
                .as_ref()
                .unwrap()
                .call(crate::Value::Undefined, Vec::new()),
            crate::Value::Number(3.5)
        );

        // Sparse
        let mut s_bindings = SparseSlots::new(&[0, 2, 5]);
        let mut s_getters = SparseSlots::new(&[0, 2, 5]);
        let mut s_setters = SparseSlots::new(&[0, 2, 5]);
        super::init_captures_sparse(&captures, &mut s_bindings, &mut s_getters, &mut s_setters);
        assert!(s_bindings.get(&0).is_some());
        assert!(s_getters.get(&2).is_some());
        assert_eq!(
            s_getters
                .get(&5)
                .unwrap()
                .call(crate::Value::Undefined, Vec::new()),
            crate::Value::Number(3.5)
        );
    }

    #[test]
    fn slot_lookup_helpers_read_and_clone_safely() {
        let vals = [None, Some(crate::Value::Number(42.0))];
        assert!(super::slot_ref(&vals, 0).is_none());
        assert_eq!(super::slot_ref(&vals, 1), Some(&crate::Value::Number(42.0)));
        assert!(super::slot_ref(&vals, 9).is_none());
        assert_eq!(
            super::slot_cloned(&vals, 1),
            Some(crate::Value::Number(42.0))
        );

        let cell = std::rc::Rc::new(std::cell::RefCell::new((crate::Value::Number(7.0), true)));
        let cells = [Some(std::rc::Rc::clone(&cell)), None];
        assert!(super::binding_ref(&cells, 0).is_some());
        assert!(super::binding_ref(&cells, 1).is_none());
        assert!(super::binding_ref(&cells, 5).is_none());
        assert!(super::binding_cloned(&cells, 0).is_some());

        let mut num_cells = std::collections::HashMap::new();
        num_cells.insert(3, std::rc::Rc::new(std::cell::Cell::new(Some(1.25))));
        assert_eq!(super::num_cell_get(&num_cells, 3), Some(1.25));
        assert_eq!(super::num_cell_get(&num_cells, 9), None);
    }

    #[test]
    fn entry_and_binding_cell_helpers_match_inline_semantics() {
        assert_eq!(
            super::unwrap_or_throw(Ok(crate::Value::Number(5.0))),
            crate::Value::Number(5.0)
        );
        let args = [crate::Value::Number(10.0), crate::Value::Number(20.0)];
        assert_eq!(super::arg_value(&args, 0), crate::Value::Number(10.0));
        assert_eq!(super::arg_value(&args, 5), crate::Value::Undefined);
        assert_eq!(super::arg_number(&args, 1), 20.0);
        assert!(super::arg_number(&args, 5).is_nan());

        let undef = super::new_undef_binding_cell(false);
        assert_eq!(*undef.borrow(), (crate::Value::Undefined, false));
        let param = super::new_arg_binding_cell(&args, 1);
        assert_eq!(*param.borrow(), (crate::Value::Number(20.0), true));
        let custom = super::new_binding_cell(crate::Value::Bool(true), true);
        assert_eq!(*custom.borrow(), (crate::Value::Bool(true), true));
        let all_args = super::new_arguments_binding_cell(&args);
        assert_eq!(
            all_args.borrow().0.get_property("length"),
            crate::Value::Number(2.0)
        );
        let rest = super::new_rest_binding_cell(&args, 1);
        assert_eq!(
            rest.borrow().0.get_property("length"),
            crate::Value::Number(1.0)
        );
        let empty_rest = super::new_rest_binding_cell(&args, 5);
        assert_eq!(
            empty_rest.borrow().0.get_property("length"),
            crate::Value::Number(0.0)
        );
    }

    #[test]
    fn literal_and_method_slice_helpers_preserve_values_and_order() {
        let empty = super::empty_object();
        assert!(empty.is_object());
        let mut entries = [
            (crate::Value::string("a"), crate::Value::Number(1.0)),
            (crate::Value::Number(2.0), crate::Value::string("two")),
            (crate::Value::string("a"), crate::Value::Number(3.0)),
        ];
        let obj = super::object_from_entries(&mut entries);
        assert_eq!(obj.get_property("a"), crate::Value::Number(3.0));
        assert_eq!(obj.get_property("2"), crate::Value::string("two"));

        let empty_arr = super::empty_array();
        assert_eq!(empty_arr.get_property("length"), crate::Value::Number(0.0));
        let mut elems = [crate::Value::Number(10.0), crate::Value::Number(20.0)];
        let arr = super::array_from_elements(&mut elems);
        assert_eq!(arr.get_property("length"), crate::Value::Number(2.0));
        assert_eq!(arr.get_property("1"), crate::Value::Number(20.0));

        let mut push_args = [crate::Value::Number(30.0)];
        let res = super::call_method_completion_slice(
            &arr,
            &crate::Value::string("push"),
            &mut push_args,
        )
        .unwrap();
        assert_eq!(res, crate::Value::Number(3.0));
        assert_eq!(arr.get_property("2"), crate::Value::Number(30.0));
    }
}
