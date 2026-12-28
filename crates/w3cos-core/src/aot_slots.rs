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
            // Immutable local (or an inherited immutable const-cell capture):
            // capture the binding cell itself instead of building a
            // TDZ-checking getter closure. A weak back-edge still snapshots
            // an object target through a WeakRef getter.
            if weaken {
                let target = {
                    let binding = cell.borrow();
                    if binding.1 {
                        binding.0.clone()
                    } else {
                        crate::throw_value(crate::intrinsics::reference_error(
                            "binding is not initialized",
                        ))
                    }
                };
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
            out.insert(capture_id, crate::AotCapture::ConstCell(cell));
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
    for (binding, capture) in captures.iter_refs() {
        let index = binding as usize;
        match capture {
            crate::value::AotCaptureRef::Accessors(getter, setter) => {
                if let Some(slot) = capture_getters.get_mut(index) {
                    *slot = Some(getter.clone());
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(setter.clone());
                }
            }
            crate::value::AotCaptureRef::Cell(_) => {
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = capture.clone_cell();
                }
            }
            crate::value::AotCaptureRef::ConstCell(_) => {
                // Read through the cell (TDZ-checked); the non-callable
                // setter marks the capture immutable for
                // `store_binding_slot`, like `(getter, undefined)`.
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = capture.clone_const_cell();
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(crate::Value::Undefined);
                }
            }
            crate::value::AotCaptureRef::ConstValue(value) => {
                // Inline initialized const: materialize a fresh immutable cell.
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = Some(std::rc::Rc::new(std::cell::RefCell::new((value, true))));
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(crate::Value::Undefined);
                }
            }
            crate::value::AotCaptureRef::Number(_) => {
                let cell = capture.clone_number().expect("number capture");
                let (getter, setter) = number_capture_accessors(&cell);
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
    for (binding, capture) in captures.iter_refs() {
        let Some(index) = ids.iter().position(|&id| id == binding) else {
            continue;
        };
        match capture {
            crate::value::AotCaptureRef::Accessors(getter, setter) => {
                if let Some(slot) = capture_getters.get_mut(index) {
                    *slot = Some(getter.clone());
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(setter.clone());
                }
            }
            crate::value::AotCaptureRef::Cell(_) => {
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = capture.clone_cell();
                }
            }
            crate::value::AotCaptureRef::ConstCell(_) => {
                // Read through the cell (TDZ-checked); the non-callable
                // setter marks the capture immutable for
                // `store_binding_slot`, like `(getter, undefined)`.
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = capture.clone_const_cell();
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(crate::Value::Undefined);
                }
            }
            crate::value::AotCaptureRef::ConstValue(value) => {
                // Inline initialized const: materialize a fresh immutable cell.
                if let Some(slot) = bindings.get_mut(index) {
                    *slot = Some(std::rc::Rc::new(std::cell::RefCell::new((value, true))));
                }
                if let Some(slot) = capture_setters.get_mut(index) {
                    *slot = Some(crate::Value::Undefined);
                }
            }
            crate::value::AotCaptureRef::Number(_) => {
                let cell = capture.clone_number().expect("number capture");
                let (getter, setter) = number_capture_accessors(&cell);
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
    for (binding, capture) in captures.iter_refs() {
        match capture {
            crate::value::AotCaptureRef::Accessors(getter, setter) => {
                capture_getters.insert(binding, getter.clone());
                capture_setters.insert(binding, setter.clone());
            }
            crate::value::AotCaptureRef::Cell(_) => {
                bindings.insert(binding, capture.clone_cell().expect("cell capture"));
            }
            crate::value::AotCaptureRef::ConstCell(_) => {
                // See `init_captures_dense`.
                bindings.insert(
                    binding,
                    capture.clone_const_cell().expect("const cell capture"),
                );
                capture_setters.insert(binding, crate::Value::Undefined);
            }
            crate::value::AotCaptureRef::ConstValue(value) => {
                // Inline initialized const: materialize a fresh immutable cell.
                bindings.insert(
                    binding,
                    std::rc::Rc::new(std::cell::RefCell::new((value, true))),
                );
                capture_setters.insert(binding, crate::Value::Undefined);
            }
            crate::value::AotCaptureRef::Number(_) => {
                let cell = capture.clone_number().expect("number capture");
                let (getter, setter) = number_capture_accessors(&cell);
                capture_getters.insert(binding, getter);
                capture_setters.insert(binding, setter);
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
        crate::value::note_event_surface_key(&name);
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

/// Construct an [crate::AotCaptureMap] from a mutable slice of `(id, capture)` pairs out of line.
///
/// Moving entries out of `&mut [(u32, AotCapture)]` via `mem::replace` avoids per-arity
/// `HashMap::from([(u32, AotCapture); N])` / `array::IntoIter` monomorphizations at every
/// generated closure or module capture site.
#[inline(never)]
pub fn capture_map(entries: &mut [(u32, crate::AotCapture)]) -> crate::AotCaptureMap {
    let mut map = crate::AotCaptureMap::with_capacity(entries.len());
    for (id, capture) in entries.iter_mut() {
        let taken = std::mem::replace(
            capture,
            crate::AotCapture::Accessors(crate::Value::Undefined, crate::Value::Undefined),
        );
        map.insert(*id, taken);
    }
    map
}

/// Wrap an initial [crate::Value] in a shared `AotCapture::Cell` out of line.
#[inline(never)]
pub fn capture_cell(value: crate::Value) -> crate::AotCapture {
    crate::AotCapture::Cell(std::rc::Rc::new(std::cell::RefCell::new((value, true))))
}

/// Allocate a heap-backed register bank filled with `Value::Undefined` out of line.
#[inline(never)]
pub fn undefined_registers(len: usize) -> Vec<crate::Value> {
    vec![crate::Value::Undefined; len]
}

/// Allocate a dense binding-slot vector filled with `None` out of line.
#[inline(never)]
pub fn empty_binding_slots(
    len: usize,
) -> Vec<Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>> {
    vec![None; len]
}

/// Allocate a dense capture-accessor slot vector filled with `None` out of line.
#[inline(never)]
pub fn empty_capture_slots(len: usize) -> Vec<Option<crate::Value>> {
    vec![None; len]
}

/// Store a freshly boxed binding cell into a dense binding-slot slice out of line.
#[inline(never)]
pub fn store_binding_cell(
    bindings: &mut [Option<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>],
    index: usize,
    value: (crate::Value, bool),
) {
    if let Some(slot) = bindings.get_mut(index) {
        *slot = Some(std::rc::Rc::new(std::cell::RefCell::new(value)));
    }
}

/// Store a freshly boxed binding cell into sparse binding slots out of line.
#[inline(never)]
pub fn store_binding_cell_sparse(
    bindings: &mut SparseSlots<std::rc::Rc<std::cell::RefCell<(crate::Value, bool)>>>,
    id: u32,
    value: (crate::Value, bool),
) {
    bindings.insert(id, std::rc::Rc::new(std::cell::RefCell::new(value)));
}

/// Allocate a `num_cells` map for shared unboxed numeric bindings out of line.
#[inline(never)]
pub fn new_num_cells(
    ids: &[u32],
) -> std::collections::HashMap<u32, std::rc::Rc<std::cell::Cell<Option<f64>>>> {
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    for &id in ids {
        map.insert(id, std::rc::Rc::new(std::cell::Cell::new(None)));
    }
    map
}

/// Construct an `import.meta` object `{ url }` out of line.
#[inline(never)]
pub fn import_meta_object(url: &str) -> crate::Value {
    let mut map = std::collections::HashMap::with_capacity(1);
    map.insert("url".to_string(), crate::Value::string(url));
    crate::Value::object(map)
}

/// Construct an iterator result object `{ value, done }` out of line.
#[inline(never)]
pub fn iter_result(value: crate::Value, done: bool) -> crate::Value {
    let mut map = std::collections::HashMap::with_capacity(2);
    map.insert("value".to_string(), value);
    map.insert("done".to_string(), crate::Value::Bool(done));
    crate::Value::object(map)
}

/// Construct an async-generator await suspension descriptor out of line.
#[inline(never)]
pub fn async_gen_awaited(
    value: crate::Value,
    dst: u32,
    resume_block: u32,
    reject_block: u32,
) -> crate::Value {
    let mut map = std::collections::HashMap::with_capacity(5);
    map.insert(
        "__w3cos_async_generator_await".to_string(),
        crate::Value::Bool(true),
    );
    map.insert("value".to_string(), value);
    map.insert("dst".to_string(), crate::Value::Number(dst as f64));
    map.insert(
        "resume".to_string(),
        crate::Value::Number(resume_block as f64),
    );
    map.insert(
        "reject".to_string(),
        crate::Value::Number(reject_block as f64),
    );
    crate::Value::object(map)
}

/// Construct an async-generator yield* delegation descriptor out of line.
#[inline(never)]
pub fn async_gen_delegated(value: crate::Value, suspension: u32, action: u8) -> crate::Value {
    let mut map = std::collections::HashMap::with_capacity(4);
    map.insert(
        "__w3cos_async_generator_delegate".to_string(),
        crate::Value::Bool(true),
    );
    map.insert("value".to_string(), value);
    map.insert(
        "suspension".to_string(),
        crate::Value::Number(suspension as f64),
    );
    map.insert("action".to_string(), crate::Value::Number(action as f64));
    crate::Value::object(map)
}

fn evaluate_runtime_module_or_throw(specifier: &str) {
    let evaluation = crate::module_registry::evaluate(specifier).unwrap_or_else(|| {
        crate::throw_value(crate::Value::from(format!(
            "ReferenceError: runtime module `{specifier}` is not registered"
        )))
    });
    if let Some(crate::promise::PromiseStatus::Rejected(reason)) =
        crate::promise::status(&evaluation)
    {
        crate::throw_value(reason);
    }
}

/// Evaluate a runtime module and return its namespace object out of line.
#[inline(never)]
pub fn require_runtime_namespace(specifier: &str) -> crate::Value {
    evaluate_runtime_module_or_throw(specifier);
    crate::module_registry::namespace(specifier).unwrap_or_else(|| {
        crate::throw_value(crate::Value::from(format!(
            "ReferenceError: runtime module `{specifier}` is not registered"
        )))
    })
}

/// Evaluate a runtime module and read a named export out of line.
#[inline(never)]
pub fn require_runtime_export(specifier: &str, imported: &str) -> crate::Value {
    evaluate_runtime_module_or_throw(specifier);
    crate::module_registry::export(specifier, imported)
        .unwrap_or_else(|| {
            crate::throw_value(crate::Value::from(format!(
                "SyntaxError: module `{specifier}` has no export `{imported}`"
            )))
        })
        .read()
}

/// Wrap a zero-argument getter function pointer in a JS [crate::Value] out of line.
///
/// Coercing non-capturing getters (`fn() -> Value`) through one non-generic helper
/// avoids per-site `Value::function::<F>` / `Rc<dyn Fn>` / vtable monomorphizations.
#[inline(never)]
pub fn getter_fn(f: fn() -> crate::Value) -> crate::Value {
    crate::Value::function(move |_, _| f())
}

/// Wrap a single-value setter function pointer in a JS [crate::Value] out of line.
#[inline(never)]
pub fn setter_fn(f: fn(crate::Value) -> crate::Value) -> crate::Value {
    crate::Value::function(move |_, arguments| {
        f(arguments
            .first()
            .cloned()
            .unwrap_or(crate::Value::Undefined))
    })
}

/// Wrap an args-only function pointer in a JS [crate::Value] out of line.
#[inline(never)]
pub fn args_fn(f: fn(Vec<crate::Value>) -> crate::Value) -> crate::Value {
    crate::Value::function(move |_, arguments| f(arguments))
}

/// Wrap a `(this, args)` function pointer in a JS [crate::Value] out of line.
#[inline(never)]
pub fn call_fn(f: fn(crate::Value, Vec<crate::Value>) -> crate::Value) -> crate::Value {
    crate::Value::function(move |this, arguments| f(this, arguments))
}

/// Wrap a `(this, args)` function pointer and tag its AOT code entry out of line.
#[inline(never)]
pub fn call_fn_with_code_entry(
    f: fn(crate::Value, Vec<crate::Value>) -> crate::Value,
    code_entry: usize,
) -> crate::Value {
    let wrapper = call_fn(f);
    if let Some(func) = wrapper.as_function() {
        func.set_code_entry(code_entry);
    }
    wrapper
}

/// Set a JS function value's `name` and `length` metadata out of line and return it.
#[inline(never)]
pub fn set_fn_name_length(value: crate::Value, name: &'static str, length: u32) -> crate::Value {
    if let Some(func) = value.as_function() {
        func.set_name_and_length(name, length);
    }
    value
}

/// Set `name` and `length` metadata on a function stored in a register slot out of line.
#[inline(never)]
pub fn set_slot_fn_name_length(slot: &crate::Value, name: &'static str, length: u32) {
    if let Some(func) = slot.as_function() {
        func.set_name_and_length(name, length);
    }
}

/// Outcome of one synchronous step of an AOT-compiled `async` function frame.
pub enum AsyncOutcome {
    Await {
        value: crate::Value,
        dst: u32,
        resume: u32,
        reject: u32,
    },
    Complete(crate::Value),
}

/// Generated AOT `async` function frame driven by [run_async_frame].
///
/// Implementing this trait lets every `async` function share one non-generic
/// promise/await driver instead of emitting three monomorphized
/// `Value::function` closures and an inline `drive` method per function.
pub trait AotAsyncFrame {
    fn run(&mut self) -> Result<AsyncOutcome, crate::Value>;
    fn resume_await(&mut self, dst: usize, block: u32, value: crate::Value);
}

#[inline(never)]
fn drive_async_frame(
    frame: std::rc::Rc<std::cell::RefCell<dyn AotAsyncFrame>>,
    resolve: crate::Value,
    reject: crate::Value,
) {
    loop {
        let outcome = match crate::catch_js_result(|| frame.borrow_mut().run()) {
            Ok(outcome) => outcome,
            Err(reason) => {
                reject.call(crate::Value::Undefined, vec![reason]);
                return;
            }
        };
        match outcome {
            AsyncOutcome::Complete(value) => {
                resolve.call(crate::Value::Undefined, vec![value]);
                return;
            }
            AsyncOutcome::Await {
                value,
                dst,
                resume,
                reject: reject_block,
            } => {
                let dst = dst as usize;
                let awaited = crate::intrinsics::await_value(&value);
                if let Some(crate::promise::PromiseStatus::Fulfilled(ready)) =
                    crate::promise::status(&awaited)
                {
                    frame.borrow_mut().resume_await(dst, resume, ready);
                    continue;
                }
                let fulfilled_frame = std::rc::Rc::clone(&frame);
                let fulfilled_resolve = resolve.clone();
                let fulfilled_reject = reject.clone();
                let on_fulfilled = crate::Value::function(move |_, arguments| {
                    let ready = arguments
                        .first()
                        .cloned()
                        .unwrap_or(crate::Value::Undefined);
                    fulfilled_frame
                        .borrow_mut()
                        .resume_await(dst, resume, ready);
                    drive_async_frame(
                        std::rc::Rc::clone(&fulfilled_frame),
                        fulfilled_resolve.clone(),
                        fulfilled_reject.clone(),
                    );
                    crate::Value::Undefined
                });
                let rejected_frame = std::rc::Rc::clone(&frame);
                let rejected_resolve = resolve.clone();
                let rejected_reject = reject.clone();
                let on_rejected = crate::Value::function(move |_, arguments| {
                    let reason = arguments
                        .first()
                        .cloned()
                        .unwrap_or(crate::Value::Undefined);
                    rejected_frame
                        .borrow_mut()
                        .resume_await(dst, reject_block, reason);
                    drive_async_frame(
                        std::rc::Rc::clone(&rejected_frame),
                        rejected_resolve.clone(),
                        rejected_reject.clone(),
                    );
                    crate::Value::Undefined
                });
                crate::intrinsics::call_method(
                    &awaited,
                    &crate::Value::string("then"),
                    vec![on_fulfilled, on_rejected],
                );
                return;
            }
        }
    }
}

/// Start driving an AOT `async` function frame and return its result Promise.
#[inline(never)]
pub fn run_async_frame(frame: std::rc::Rc<std::cell::RefCell<dyn AotAsyncFrame>>) -> crate::Value {
    crate::intrinsics::promise_new(vec![crate::Value::function(move |_, arguments| {
        let resolve = arguments
            .first()
            .cloned()
            .unwrap_or(crate::Value::Undefined);
        let reject = arguments.get(1).cloned().unwrap_or(crate::Value::Undefined);
        drive_async_frame(std::rc::Rc::clone(&frame), resolve, reject);
        crate::Value::Undefined
    })])
}

/// Generated AOT synchronous generator frame wrapped by [new_generator_object].
pub trait AotGeneratorFrame {
    fn resume(&mut self, kind: u8, input: crate::Value) -> crate::Value;
}

/// Construct a JS generator object (`next`/`return`/`throw`/`Symbol.iterator`)
/// backed by an AOT generator frame without monomorphizing closures per generator.
#[inline(never)]
pub fn new_generator_object(
    frame: std::rc::Rc<std::cell::RefCell<dyn AotGeneratorFrame>>,
) -> crate::Value {
    let generator = crate::Value::object(std::collections::HashMap::new());
    for (name, kind) in [("next", 0_u8), ("return", 1_u8), ("throw", 2_u8)] {
        let frame = std::rc::Rc::clone(&frame);
        generator.set_property(
            name,
            crate::Value::function(move |_, arguments| {
                let input = arguments
                    .first()
                    .cloned()
                    .unwrap_or(crate::Value::Undefined);
                frame.borrow_mut().resume(kind, input)
            }),
        );
    }
    let iterable = generator.clone();
    generator.set_property(
        "__w3cos_symbol_iterator",
        crate::Value::function(move |_, _| iterable.clone()),
    );
    generator
}

/// Invoke a delegated iterator method (`next`/`return`/`throw`) for `yield*`
/// in an AOT synchronous generator.
#[inline(never)]
pub fn generator_delegate_step(
    iterator: &crate::Value,
    method: &str,
    arguments: Vec<crate::Value>,
) -> Option<crate::Value> {
    let method = iterator.get_property(method);
    if method.is_nullish() {
        return None;
    }
    if !method.is_callable() {
        crate::throw_value(crate::Value::string(
            "TypeError: delegated iterator method is not callable",
        ));
    }
    let result = method.call(iterator.clone(), arguments);
    if !result.is_object() && !result.is_function() {
        crate::throw_value(crate::Value::string(
            "TypeError: delegated iterator result is not an object",
        ));
    }
    Some(result)
}

/// Invoke a delegated iterator method (`next`/`return`/`throw`) for `yield*`
/// in an AOT async generator.
#[inline(never)]
pub fn async_generator_delegate_call(
    iterator: &crate::Value,
    method: &str,
    arguments: Vec<crate::Value>,
) -> Result<Option<crate::Value>, crate::Value> {
    let method = iterator.get_property(method);
    if method.is_nullish() {
        return Ok(None);
    }
    if !method.is_callable() {
        return Err(crate::Value::string(
            "TypeError: delegated iterator method is not callable",
        ));
    }
    match crate::catch_js(|| method.call(iterator.clone(), arguments)) {
        Ok(value) => Ok(Some(value)),
        Err(value) => Err(value),
    }
}

/// Generated AOT async-generator frame driven by [new_async_generator_object].
pub trait AotAsyncGeneratorFrame {
    fn resume(&mut self, kind: u8, input: crate::Value) -> crate::Value;
    fn resume_await(&mut self, dst: usize, block: u32, value: crate::Value);
    fn reject_yield(&mut self, suspension: u32, reason: crate::Value);
    fn complete_delegate(&mut self, suspension: u32, action: u8, value: crate::Value);
    fn set_suspended_delegate(&mut self, suspension: u32);
    fn suspended_yield_id(&self) -> Option<u32>;
    fn set_completed(&mut self);
}

struct AsyncGeneratorRequest {
    kind: u8,
    input: crate::Value,
    resolve: crate::Value,
    reject: crate::Value,
}

struct AsyncGeneratorQueue {
    queue: std::collections::VecDeque<AsyncGeneratorRequest>,
    active: Option<AsyncGeneratorRequest>,
}

#[derive(Clone)]
struct AsyncGeneratorDriver {
    frame: std::rc::Rc<std::cell::RefCell<dyn AotAsyncGeneratorFrame>>,
    queue: std::rc::Rc<std::cell::RefCell<AsyncGeneratorQueue>>,
}

impl AsyncGeneratorDriver {
    #[inline(never)]
    fn settle_active(&self, fulfilled: bool, value: crate::Value) {
        let request = self.queue.borrow_mut().active.take();
        if let Some(request) = request {
            let callback = if fulfilled {
                request.resolve
            } else {
                request.reject
            };
            callback.call(crate::Value::Undefined, vec![value]);
        }
        self.drive();
    }

    #[inline(never)]
    fn continue_active(&self) {
        match crate::catch_js(|| self.frame.borrow_mut().resume(0, crate::Value::Undefined)) {
            Ok(outcome) => self.handle(outcome),
            Err(reason) => {
                self.frame.borrow_mut().set_completed();
                self.settle_active(false, reason);
            }
        }
    }

    #[inline(never)]
    fn handle(&self, outcome: crate::Value) {
        if outcome
            .get_property("__w3cos_async_generator_delegate")
            .to_bool()
        {
            let suspension = outcome.get_property("suspension").to_number() as u32;
            let action = outcome.get_property("action").to_number() as u8;
            let fulfilled_driver = self.clone();
            let on_fulfilled = crate::Value::function(move |_, arguments| {
                let result = arguments
                    .first()
                    .cloned()
                    .unwrap_or(crate::Value::Undefined);
                if !result.is_object() && !result.is_function() {
                    fulfilled_driver.frame.borrow_mut().reject_yield(
                        suspension,
                        crate::Value::string(
                            "TypeError: delegated iterator result is not an object",
                        ),
                    );
                    fulfilled_driver.continue_active();
                    return crate::Value::Undefined;
                }
                if action == 3 {
                    fulfilled_driver.frame.borrow_mut().complete_delegate(
                        suspension,
                        action,
                        crate::Value::Undefined,
                    );
                    fulfilled_driver.continue_active();
                    return crate::Value::Undefined;
                }
                let value = result.get_property("value");
                if result.get_property("done").to_bool() {
                    fulfilled_driver
                        .frame
                        .borrow_mut()
                        .complete_delegate(suspension, action, value);
                    fulfilled_driver.continue_active();
                } else {
                    let yielded_driver = fulfilled_driver.clone();
                    let on_yielded = crate::Value::function(move |_, arguments| {
                        let value = arguments
                            .first()
                            .cloned()
                            .unwrap_or(crate::Value::Undefined);
                        yielded_driver
                            .frame
                            .borrow_mut()
                            .set_suspended_delegate(suspension);
                        yielded_driver.settle_active(true, iter_result(value, false));
                        crate::Value::Undefined
                    });
                    let rejected_yield_driver = fulfilled_driver.clone();
                    let on_yield_rejected = crate::Value::function(move |_, arguments| {
                        let reason = arguments
                            .first()
                            .cloned()
                            .unwrap_or(crate::Value::Undefined);
                        rejected_yield_driver
                            .frame
                            .borrow_mut()
                            .reject_yield(suspension, reason);
                        rejected_yield_driver.continue_active();
                        crate::Value::Undefined
                    });
                    let awaited = crate::intrinsics::await_value(&value);
                    crate::intrinsics::call_method(
                        &awaited,
                        &crate::Value::string("then"),
                        vec![on_yielded, on_yield_rejected],
                    );
                }
                crate::Value::Undefined
            });
            let rejected_driver = self.clone();
            let on_rejected = crate::Value::function(move |_, arguments| {
                let reason = arguments
                    .first()
                    .cloned()
                    .unwrap_or(crate::Value::Undefined);
                rejected_driver
                    .frame
                    .borrow_mut()
                    .reject_yield(suspension, reason);
                rejected_driver.continue_active();
                crate::Value::Undefined
            });
            let awaited = crate::intrinsics::await_value(&crate::intrinsics::get_property(
                &outcome,
                &crate::Value::string("value"),
            ));
            crate::intrinsics::call_method(
                &awaited,
                &crate::Value::string("then"),
                vec![on_fulfilled, on_rejected],
            );
            return;
        }

        if outcome
            .get_property("__w3cos_async_generator_await")
            .to_bool()
        {
            let dst = outcome.get_property("dst").to_number() as usize;
            let resume_block = outcome.get_property("resume").to_number() as u32;
            let reject_block = outcome.get_property("reject").to_number() as u32;
            let fulfilled_driver = self.clone();
            let on_fulfilled = crate::Value::function(move |_, arguments| {
                let value = arguments
                    .first()
                    .cloned()
                    .unwrap_or(crate::Value::Undefined);
                fulfilled_driver
                    .frame
                    .borrow_mut()
                    .resume_await(dst, resume_block, value);
                fulfilled_driver.continue_active();
                crate::Value::Undefined
            });
            let rejected_driver = self.clone();
            let on_rejected = crate::Value::function(move |_, arguments| {
                let reason = arguments
                    .first()
                    .cloned()
                    .unwrap_or(crate::Value::Undefined);
                rejected_driver
                    .frame
                    .borrow_mut()
                    .resume_await(dst, reject_block, reason);
                rejected_driver.continue_active();
                crate::Value::Undefined
            });
            let awaited = crate::intrinsics::await_value(&crate::intrinsics::get_property(
                &outcome,
                &crate::Value::string("value"),
            ));
            crate::intrinsics::call_method(
                &awaited,
                &crate::Value::string("then"),
                vec![on_fulfilled, on_rejected],
            );
            return;
        }

        let done = outcome.get_property("done").to_bool();
        let value = outcome.get_property("value");
        let fulfilled_driver = self.clone();
        let on_fulfilled = crate::Value::function(move |_, arguments| {
            let value = arguments
                .first()
                .cloned()
                .unwrap_or(crate::Value::Undefined);
            fulfilled_driver.settle_active(true, iter_result(value, done));
            crate::Value::Undefined
        });
        let rejected_driver = self.clone();
        let on_rejected = crate::Value::function(move |_, arguments| {
            let reason = arguments
                .first()
                .cloned()
                .unwrap_or(crate::Value::Undefined);
            if done {
                rejected_driver.frame.borrow_mut().set_completed();
                rejected_driver.settle_active(false, reason);
            } else {
                let Some(suspension) = rejected_driver.frame.borrow().suspended_yield_id() else {
                    rejected_driver.settle_active(false, reason);
                    return crate::Value::Undefined;
                };
                rejected_driver
                    .frame
                    .borrow_mut()
                    .reject_yield(suspension, reason);
                rejected_driver.continue_active();
            }
            crate::Value::Undefined
        });
        let awaited = crate::intrinsics::await_value(&value);
        crate::intrinsics::call_method(
            &awaited,
            &crate::Value::string("then"),
            vec![on_fulfilled, on_rejected],
        );
    }

    #[inline(never)]
    fn drive(&self) {
        let request = {
            let mut q = self.queue.borrow_mut();
            if q.active.is_some() {
                return;
            }
            let Some(request) = q.queue.pop_front() else {
                return;
            };
            let kind = request.kind;
            let input = request.input.clone();
            q.active = Some(request);
            (kind, input)
        };
        match crate::catch_js(|| self.frame.borrow_mut().resume(request.0, request.1)) {
            Ok(outcome) => self.handle(outcome),
            Err(reason) => {
                self.frame.borrow_mut().set_completed();
                self.settle_active(false, reason);
            }
        }
    }

    #[inline(never)]
    fn enqueue(&self, kind: u8, input: crate::Value) -> crate::Value {
        let driver = self.clone();
        crate::intrinsics::promise_new(vec![crate::Value::function(move |_, arguments| {
            let resolve = arguments
                .first()
                .cloned()
                .unwrap_or(crate::Value::Undefined);
            let reject = arguments.get(1).cloned().unwrap_or(crate::Value::Undefined);
            driver
                .queue
                .borrow_mut()
                .queue
                .push_back(AsyncGeneratorRequest {
                    kind,
                    input: input.clone(),
                    resolve,
                    reject,
                });
            driver.drive();
            crate::Value::Undefined
        })])
    }
}

/// Construct a JS async-generator object (`next`/`return`/`throw`/`Symbol.asyncIterator`)
/// backed by an AOT async-generator frame without monomorphizing closures or
/// duplicating the promise/queue driver per async generator.
#[inline(never)]
pub fn new_async_generator_object(
    frame: std::rc::Rc<std::cell::RefCell<dyn AotAsyncGeneratorFrame>>,
) -> crate::Value {
    let driver = AsyncGeneratorDriver {
        frame,
        queue: std::rc::Rc::new(std::cell::RefCell::new(AsyncGeneratorQueue {
            queue: std::collections::VecDeque::new(),
            active: None,
        })),
    };
    let generator = crate::Value::object(std::collections::HashMap::new());
    for (name, kind) in [("next", 0_u8), ("return", 1_u8), ("throw", 2_u8)] {
        let driver = driver.clone();
        generator.set_property(
            name,
            crate::Value::function(move |_, arguments| {
                let input = arguments
                    .first()
                    .cloned()
                    .unwrap_or(crate::Value::Undefined);
                driver.enqueue(kind, input)
            }),
        );
    }
    let iterable = generator.clone();
    generator.set_property(
        "__w3cos_symbol_async_iterator",
        crate::Value::function(move |_, _| iterable.clone()),
    );
    generator
}

/// Build an ESM namespace object (`import * as ns from ...`) from a static
/// `(exported_name, getter)` table without emitting per-property `HashMap::insert`,
/// `.to_string()`, or `getter_fn` call boilerplate.
#[inline(never)]
pub fn namespace_object(entries: &[(&str, fn() -> crate::Value)]) -> crate::Value {
    let mut props = std::collections::HashMap::with_capacity(entries.len());
    for &(name, getter) in entries {
        let mut key = String::with_capacity("__w3cos_getter_".len() + name.len());
        key.push_str("__w3cos_getter_");
        key.push_str(name);
        props.insert(key, getter_fn(getter));
    }
    crate::Value::object(props)
}

/// Build an ESM shared-export table for `module_registry::register_deferred`
/// from a static `(exported_name, getter, optional_setter)` slice.
#[inline(never)]
pub fn shared_exports(
    entries: &[(
        &str,
        fn() -> crate::Value,
        Option<fn(crate::Value) -> crate::Value>,
    )],
) -> std::collections::HashMap<String, crate::module_registry::ExportBinding> {
    let mut exports = std::collections::HashMap::with_capacity(entries.len());
    for &(name, getter, setter) in entries {
        let setter_val = match setter {
            Some(setter) => setter_fn(setter),
            None => crate::Value::Undefined,
        };
        exports.insert(
            name.to_string(),
            crate::module_registry::ExportBinding::new(getter_fn(getter), setter_val),
        );
    }
    exports
}

/// Shared getter returning `Value::Undefined` for unlowered namespace exports.
pub fn undefined_value() -> crate::Value {
    crate::Value::Undefined
}

/// Register a deferred native ESM module with an async evaluator (`fn() -> Value`),
/// avoiding a monomorphized `Value::function<F>` per module.
#[inline(never)]
pub fn register_shared_module(
    specifier: &str,
    exports: fn() -> std::collections::HashMap<String, crate::module_registry::ExportBinding>,
    init: fn() -> crate::Value,
) {
    crate::module_registry::register_deferred(specifier, exports, Some(getter_fn(init)));
}

/// Register a deferred native ESM module with a synchronous evaluator (`fn()`),
/// avoiding both a per-module closure thunk and a `Value::function<F>` monomorphization.
#[inline(never)]
pub fn register_shared_module_sync(
    specifier: &str,
    exports: fn() -> std::collections::HashMap<String, crate::module_registry::ExportBinding>,
    init: fn(),
) {
    crate::module_registry::register_deferred(
        specifier,
        exports,
        Some(crate::Value::function(move |_, _| {
            init();
            crate::Value::Undefined
        })),
    );
}

/// Chain a non-capturing fulfillment callback onto a Promise via `.then(...)`,
/// avoiding per-step `Value::function<F>` and `vec![...]` boilerplate.
#[inline(never)]
pub fn promise_then_fn(promise: &crate::Value, on_fulfilled: fn() -> crate::Value) -> crate::Value {
    crate::intrinsics::call_method(
        promise,
        &crate::Value::string("then"),
        vec![getter_fn(on_fulfilled)],
    )
}

/// Construct an AOT function value with an empty capture map out of line.
#[inline(never)]
pub fn aot_function_empty(factory: crate::AotFactory) -> crate::Value {
    crate::Value::aot_function(factory, crate::AotCaptureMap::new())
}

/// Construct an AOT function value by cloning a shared capture map out of line.
#[inline(never)]
pub fn aot_function_from_ref(
    factory: crate::AotFactory,
    captures: &crate::AotCaptureMap,
) -> crate::Value {
    crate::Value::aot_function(factory, captures.clone())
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
            Some(crate::AotCapture::ConstCell(cell)) => {
                assert_eq!(cell.borrow().0, crate::Value::Number(7.0));
            }
            _ => panic!("expected const cell capture"),
        }

        let obj = crate::Value::object(std::collections::HashMap::new());
        obj.set_property("k", crate::Value::Number(42.0));
        let weak_cell = std::rc::Rc::new(std::cell::RefCell::new((obj.clone(), true)));
        super::nest_capture(&mut out, 3, None, None, Some(weak_cell), true, true);
        match out.get(&3) {
            Some(crate::AotCapture::Accessors(getter, setter)) => {
                assert_eq!(setter, crate::Value::Undefined);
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

    #[test]
    fn capture_map_frame_and_descriptor_helpers_preserve_semantics() {
        let mut caps = [
            (2, super::capture_cell(crate::Value::Number(7.0))),
            (
                5,
                crate::AotCapture::Accessors(crate::Value::Number(1.0), crate::Value::Undefined),
            ),
        ];
        let map = super::capture_map(&mut caps);
        assert_eq!(map.len(), 2);
        match map.get(&2) {
            Some(crate::AotCapture::Cell(cell)) => {
                assert_eq!(cell.borrow().0, crate::Value::Number(7.0));
                assert!(cell.borrow().1);
            }
            _ => panic!("unexpected cell capture"),
        }

        let regs = super::undefined_registers(4);
        assert_eq!(regs.len(), 4);
        assert!(regs.iter().all(|v| *v == crate::Value::Undefined));

        let mut dense = super::empty_binding_slots(3);
        super::store_binding_cell(&mut dense, 1, (crate::Value::string("hi"), true));
        assert_eq!(
            dense[1].as_ref().unwrap().borrow().0,
            crate::Value::string("hi")
        );
        assert_eq!(super::empty_capture_slots(2).len(), 2);

        let mut sparse = super::SparseSlots::new(&[10, 20]);
        super::store_binding_cell_sparse(&mut sparse, 20, (crate::Value::Number(9.0), false));
        assert_eq!(
            sparse.get(&20).unwrap().borrow().0,
            crate::Value::Number(9.0)
        );

        let num_cells = super::new_num_cells(&[3, 8]);
        assert_eq!(num_cells.len(), 2);
        assert_eq!(num_cells[&3].get(), None);

        let meta = super::import_meta_object("file:///app.js");
        assert_eq!(
            meta.get_property("url"),
            crate::Value::string("file:///app.js")
        );

        let res = super::iter_result(crate::Value::Number(42.0), true);
        assert_eq!(res.get_property("value"), crate::Value::Number(42.0));
        assert_eq!(res.get_property("done"), crate::Value::Bool(true));

        let aw = super::async_gen_awaited(crate::Value::Number(1.0), 2, 3, 4);
        assert_eq!(
            aw.get_property("__w3cos_async_generator_await"),
            crate::Value::Bool(true)
        );
        assert_eq!(aw.get_property("dst"), crate::Value::Number(2.0));
        assert_eq!(aw.get_property("resume"), crate::Value::Number(3.0));
        assert_eq!(aw.get_property("reject"), crate::Value::Number(4.0));

        let dg = super::async_gen_delegated(crate::Value::Number(5.0), 6, 1);
        assert_eq!(
            dg.get_property("__w3cos_async_generator_delegate"),
            crate::Value::Bool(true)
        );
        assert_eq!(dg.get_property("suspension"), crate::Value::Number(6.0));
        assert_eq!(dg.get_property("action"), crate::Value::Number(1.0));
    }

    #[test]
    fn function_wrapper_and_metadata_helpers_preserve_semantics() {
        fn get_seven() -> crate::Value {
            crate::Value::Number(7.0)
        }
        fn echo_one(v: crate::Value) -> crate::Value {
            v
        }
        fn count_args(args: Vec<crate::Value>) -> crate::Value {
            crate::Value::Number(args.len() as f64)
        }
        fn add_this(this: crate::Value, args: Vec<crate::Value>) -> crate::Value {
            let a = this.to_number();
            let b = args.first().map(|v| v.to_number()).unwrap_or(0.0);
            crate::Value::Number(a + b)
        }

        let g = super::getter_fn(get_seven);
        assert_eq!(
            g.call(crate::Value::Undefined, vec![]),
            crate::Value::Number(7.0)
        );

        let s = super::setter_fn(echo_one);
        assert_eq!(
            s.call(crate::Value::Undefined, vec![crate::Value::Number(9.0)]),
            crate::Value::Number(9.0)
        );
        assert_eq!(
            s.call(crate::Value::Undefined, vec![]),
            crate::Value::Undefined
        );

        let a = super::args_fn(count_args);
        assert_eq!(
            a.call(
                crate::Value::Undefined,
                vec![crate::Value::Number(1.0), crate::Value::Number(2.0)]
            ),
            crate::Value::Number(2.0)
        );

        let c = super::call_fn_with_code_entry(add_this, 1234);
        let c = super::set_fn_name_length(c, "add", 1);
        assert_eq!(c.get_property("name"), crate::Value::string("add"));
        assert_eq!(c.get_property("length"), crate::Value::Number(1.0));
        assert_eq!(
            c.call(crate::Value::Number(3.0), vec![crate::Value::Number(4.0)]),
            crate::Value::Number(7.0)
        );

        let c2 = super::call_fn(add_this);
        super::set_slot_fn_name_length(&c2, "slot_add", 2);
        assert_eq!(c2.get_property("name"), crate::Value::string("slot_add"));
        assert_eq!(c2.get_property("length"), crate::Value::Number(2.0));
    }

    #[test]
    fn async_and_generator_drivers_preserve_semantics() {
        struct CountingAsync {
            step: u8,
            got: crate::Value,
        }
        impl super::AotAsyncFrame for CountingAsync {
            fn run(&mut self) -> Result<super::AsyncOutcome, crate::Value> {
                match self.step {
                    0 => Ok(super::AsyncOutcome::Await {
                        value: crate::intrinsics::promise_resolve(vec![crate::Value::Number(21.0)]),
                        dst: 0,
                        resume: 1,
                        reject: 2,
                    }),
                    1 => Ok(super::AsyncOutcome::Complete(crate::Value::Number(
                        self.got.to_number() * 2.0,
                    ))),
                    _ => Err(self.got.clone()),
                }
            }
            fn resume_await(&mut self, _dst: usize, block: u32, value: crate::Value) {
                self.got = value;
                self.step = block as u8;
            }
        }
        let promise =
            super::run_async_frame(std::rc::Rc::new(std::cell::RefCell::new(CountingAsync {
                step: 0,
                got: crate::Value::Undefined,
            })));
        assert!(matches!(
            crate::promise::status(&promise),
            Some(crate::promise::PromiseStatus::Fulfilled(v)) if v == crate::Value::Number(42.0)
        ));

        struct SimpleGen(f64);
        impl super::AotGeneratorFrame for SimpleGen {
            fn resume(&mut self, kind: u8, input: crate::Value) -> crate::Value {
                if kind == 1 {
                    return super::iter_result(input, true);
                }
                self.0 += 1.0;
                super::iter_result(crate::Value::Number(self.0), false)
            }
        }
        let generator =
            super::new_generator_object(std::rc::Rc::new(std::cell::RefCell::new(SimpleGen(0.0))));
        let r1 = generator
            .get_property("next")
            .call(generator.clone(), vec![]);
        assert_eq!(r1.get_property("value"), crate::Value::Number(1.0));
        assert_eq!(r1.get_property("done"), crate::Value::Bool(false));
        let iter_self = generator
            .get_property("__w3cos_symbol_iterator")
            .call(generator.clone(), vec![]);
        assert_eq!(
            iter_self
                .get_property("return")
                .call(iter_self.clone(), vec![crate::Value::Number(9.0)])
                .get_property("done"),
            crate::Value::Bool(true)
        );
    }

    #[test]
    fn module_tables_and_empty_closures_preserve_semantics() {
        fn get_one() -> crate::Value {
            crate::Value::Number(1.0)
        }
        fn set_noop(_v: crate::Value) -> crate::Value {
            crate::Value::Undefined
        }
        fn empty_factory(
            _this: crate::Value,
            _args: &[crate::Value],
            _captures: &crate::AotCaptureMap,
        ) -> crate::Value {
            crate::Value::Number(7.0)
        }

        let ns = super::namespace_object(&[("one", get_one)]);
        assert_eq!(ns.get_property("one"), crate::Value::Number(1.0));

        let exports =
            super::shared_exports(&[("a", get_one, None), ("b", get_one, Some(set_noop))]);
        assert_eq!(exports.len(), 2);
        assert!(exports.contains_key("a"));
        assert!(exports.contains_key("b"));

        let f = super::aot_function_empty(empty_factory);
        assert_eq!(
            f.call(crate::Value::Undefined, vec![]),
            crate::Value::Number(7.0)
        );
        const EMPTY: crate::AotCaptureMap = crate::AotCaptureMap::new();
        let f2 = super::aot_function_from_ref(empty_factory, &EMPTY);
        assert_eq!(
            f2.call(crate::Value::Undefined, vec![]),
            crate::Value::Number(7.0)
        );

        let p = crate::intrinsics::promise_resolve(vec![crate::Value::Undefined]);
        let chained = super::promise_then_fn(&p, get_one);
        assert!(chained.is_object() || chained.is_function());
    }

    #[test]
    fn const_cell_inlines_initialized_immediates_and_preserves_tdz_and_neg_zero() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let mut map = crate::AotCaptureMap::new();
        let obj = crate::Value::object(std::collections::HashMap::new());
        let obj_cell = Rc::new(RefCell::new((obj.clone(), true)));
        let weak_obj_cell = Rc::downgrade(&obj_cell);
        let int_cell = Rc::new(RefCell::new((crate::Value::Number(-42.0), true)));
        let weak_int_cell = Rc::downgrade(&int_cell);
        let neg_zero_cell = Rc::new(RefCell::new((crate::Value::Number(-0.0), true)));
        let tdz_cell = Rc::new(RefCell::new((crate::Value::Undefined, false)));

        map.insert(1, crate::AotCapture::ConstCell(obj_cell));
        map.insert(2, crate::AotCapture::ConstCell(int_cell));
        map.insert(3, crate::AotCapture::ConstCell(neg_zero_cell));
        map.insert(4, crate::AotCapture::ConstCell(Rc::clone(&tdz_cell)));

        // Initialized tagged immediate and i32 cells are packed inline (Rc dropped immediately).
        assert!(weak_obj_cell.upgrade().is_none());
        assert!(weak_int_cell.upgrade().is_none());
        assert!(matches!(
            map.get_ref(&1),
            Some(crate::value::AotCaptureRef::ConstValue(_))
        ));
        assert!(
            matches!(map.get_ref(&2), Some(crate::value::AotCaptureRef::ConstValue(v)) if v.to_number() == -42.0)
        );
        // -0.0 and uninitialized TDZ cells stay as Rc<RefCell<...>>.
        assert!(matches!(
            map.get_ref(&3),
            Some(crate::value::AotCaptureRef::ConstCell(_))
        ));
        assert!(matches!(
            map.get_ref(&4),
            Some(crate::value::AotCaptureRef::ConstCell(_))
        ));
        // Late TDZ initialization is observed through the retained cell.
        *tdz_cell.borrow_mut() = (crate::Value::Number(99.0), true);
        for sparse in [false, true] {
            let mut bindings: Vec<Option<Rc<RefCell<(crate::Value, bool)>>>> = vec![None; 5];
            if sparse {
                let mut s_bindings = SparseSlots::new(&[1, 2, 3, 4]);
                let mut s_getters = SparseSlots::new(&[1, 2, 3, 4]);
                let mut s_setters = SparseSlots::new(&[1, 2, 3, 4]);
                super::init_captures_sparse(&map, &mut s_bindings, &mut s_getters, &mut s_setters);
                for i in 1..5 {
                    bindings[i] = s_bindings.get(&(i as u32)).cloned();
                    assert_eq!(s_setters.get(&(i as u32)), Some(&crate::Value::Undefined));
                }
            } else {
                let mut d_bindings = [const { None }; 5];
                let mut d_getters = [const { None }; 5];
                let mut d_setters = [const { None }; 5];
                super::init_captures_dense(&map, &mut d_bindings, &mut d_getters, &mut d_setters);
                for i in 1..5 {
                    bindings[i] = d_bindings[i].clone();
                    assert_eq!(d_setters[i], Some(crate::Value::Undefined));
                }
            }
            assert_eq!(bindings[2].as_ref().unwrap().borrow().0.to_number(), -42.0);
            assert!(bindings[2].as_ref().unwrap().borrow().1);
            assert!(
                bindings[3]
                    .as_ref()
                    .unwrap()
                    .borrow()
                    .0
                    .to_number()
                    .is_sign_negative()
            );
            assert_eq!(bindings[4].as_ref().unwrap().borrow().0.to_number(), 99.0);
        }
        // Cloned capture map keeps inline const values intact.
        let cloned = map.clone();
        assert!(
            matches!(cloned.get_ref(&2), Some(crate::value::AotCaptureRef::ConstValue(v)) if v.to_number() == -42.0)
        );
    }
}
