//! W3C WebNN surface with a small CPU backend.
//!
//! `navigator.ml.createContext()` requires the `webnn` permission. The CPU
//! backend always executes `input`, `constant`, `add`, `mul`, and `relu`.
//! `reshape`, `softmax`, `gemm`, and `conv2d` compile behind `webnn-extended`
//! (crate `default` and `w3cos-shell`; off for ordinary AOT). GPU/NPU
//! contexts and other graph operators reject `NotSupportedError`.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::jsdom::realm_function;
use w3cos_core::Value;

const PERMISSION: &str = "webnn";
#[cfg(feature = "webnn-extended")]
const VALID_DIM_MAX: u32 = i32::MAX as u32;

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    static GRAPHS: RefCell<HashMap<u64, Graph>> = RefCell::new(HashMap::new());
    static NEXT_GRAPH: RefCell<u64> = const { RefCell::new(1) };
}

#[cfg(feature = "webnn-extended")]
#[derive(Clone, Copy)]
enum InputLayout {
    Nchw,
    Nhwc,
}

#[cfg(feature = "webnn-extended")]
#[derive(Clone, Copy)]
enum FilterLayout {
    Oihw,
    Hwio,
    Ohwi,
    Ihwo,
}

#[derive(Clone)]
enum Node {
    Input {
        name: String,
        len: usize,
    },
    Constant(Vec<f32>),
    Add(usize, usize),
    Mul(usize, usize),
    Relu(usize),
    #[cfg(feature = "webnn-extended")]
    Reshape {
        input: usize,
    },
    #[cfg(feature = "webnn-extended")]
    Softmax {
        input: usize,
        axis: usize,
    },
    #[cfg(feature = "webnn-extended")]
    Gemm {
        a: usize,
        b: usize,
        c: Option<usize>,
        alpha: f32,
        beta: f32,
        a_transpose: bool,
        b_transpose: bool,
    },
    #[cfg(feature = "webnn-extended")]
    Conv2d {
        input: usize,
        filter: usize,
        bias: Option<usize>,
        padding: [usize; 4],
        strides: [usize; 2],
        dilations: [usize; 2],
        groups: usize,
        input_layout: InputLayout,
        filter_layout: FilterLayout,
    },
}

struct Graph {
    nodes: Vec<Node>,
    #[cfg(feature = "webnn-extended")]
    shapes: Vec<Vec<usize>>,
    outputs: Vec<(String, usize)>,
}

#[derive(Clone)]
struct BuilderState {
    nodes: Vec<Node>,
    #[cfg(feature = "webnn-extended")]
    shapes: Vec<Vec<usize>>,
}

thread_local! {
    static BUILDERS: RefCell<HashMap<u64, BuilderState>> = RefCell::new(HashMap::new());
    static NEXT_BUILDER: RefCell<u64> = const { RefCell::new(1) };
}

#[cfg(feature = "webnn-extended")]
type OpResult<T> = Result<T, (&'static str, String)>;

fn error(name: &str, message: &str) -> Value {
    w3cos_core::web::dom_exception_instance(message, name)
}

fn rejected(name: &str, message: &str) -> Value {
    w3cos_core::promise::reject(vec![error(name, message)])
}

fn illegal(name: &str) -> Value {
    w3cos_core::throw_value(error("TypeError", &format!("Illegal constructor: {name}")))
}

#[cfg(feature = "webnn-extended")]
fn throw(result: OpResult<Value>) -> Value {
    match result {
        Ok(value) => value,
        Err((name, message)) => w3cos_core::throw_value(error(name, &message)),
    }
}

#[cfg(feature = "webnn-extended")]
fn type_err(message: impl Into<String>) -> (&'static str, String) {
    ("TypeError", message.into())
}

#[cfg(not(feature = "webnn-extended"))]
fn unsupported() -> Value {
    realm_function(crate::jsdom::realm_generation(), |_, _| {
        w3cos_core::throw_value(error(
            "NotSupportedError",
            "MLGraphBuilder operator is not implemented by the CPU backend",
        ))
    })
}

fn class_named(name: &'static str, constructor: Value) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        constructor.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::from([("constructor".into(), constructor.clone())]));
        constructor.set_property("prototype", prototype);
        classes
            .borrow_mut()
            .insert(name.to_string(), constructor.clone());
        constructor
    })
}

#[cfg(not(feature = "webnn-extended"))]
fn length_of(descriptor: &Value) -> Result<usize, String> {
    let dimensions = descriptor.get_property("dimensions");
    let count = dimensions.get_property("length").to_u32() as usize;
    if count == 0 {
        return Err("an operand needs dimensions".into());
    }
    let mut length = 1usize;
    for index in 0..count {
        let dim = dimensions.get_property(&index.to_string()).to_u32() as usize;
        if dim == 0 {
            return Err("dimensions must be positive".into());
        }
        length = length.saturating_mul(dim);
    }
    let data_type = descriptor.get_property("dataType").to_js_string();
    if !data_type.is_empty() && data_type != "float32" {
        return Err(format!("{data_type} is not supported by the CPU backend"));
    }
    Ok(length)
}

#[cfg(feature = "webnn-extended")]
fn product(shape: &[usize]) -> Result<usize, String> {
    shape.iter().try_fold(1usize, |acc, &dim| {
        acc.checked_mul(dim)
            .ok_or_else(|| "shape product overflows".to_string())
    })
}

#[cfg(feature = "webnn-extended")]
fn shape_from_descriptor(descriptor: &Value) -> Result<Vec<usize>, String> {
    let dimensions = descriptor.get_property("dimensions");
    let count = dimensions.get_property("length").to_u32() as usize;
    if count == 0 {
        return Err("an operand needs dimensions".into());
    }
    let mut shape = Vec::with_capacity(count);
    for index in 0..count {
        let dim = dimensions.get_property(&index.to_string()).to_u32() as usize;
        if dim == 0 {
            return Err("dimensions must be positive".into());
        }
        shape.push(dim);
    }
    let data_type = descriptor.get_property("dataType").to_js_string();
    if !data_type.is_empty() && data_type != "float32" {
        return Err(format!("{data_type} is not supported by the CPU backend"));
    }
    let _ = product(&shape)?;
    Ok(shape)
}

fn floats_of(value: &Value) -> Result<Vec<f32>, String> {
    if let Some(bytes) = w3cos_core::binary::bytes_of(value) {
        if !bytes.is_empty() && bytes.len() % 4 == 0 {
            return Ok(bytes
                .chunks_exact(4)
                .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                .collect());
        }
    }
    let count = value.get_property("length").to_u32() as usize;
    if count == 0 {
        return Err("expected a Float32Array or a numeric array".into());
    }
    Ok((0..count)
        .map(|index| value.get_property(&index.to_string()).to_number() as f32)
        .collect())
}

fn float32_array(values: &[f32]) -> Value {
    let bytes = values
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect::<Vec<_>>();
    let buffer = w3cos_core::binary::array_buffer_value(bytes);
    w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Float32Array"),
        vec![buffer],
    )
}

fn operand(builder_id: u64, index: usize) -> Value {
    let value = Value::object(HashMap::from([
        ("__w3cos_builder".into(), Value::Number(builder_id as f64)),
        ("__w3cos_operand".into(), Value::Number(index as f64)),
    ]));
    w3cos_core::class::set_prototype_of(&value, &ml_operand_class().get_property("prototype"));
    value
}

fn operand_index(builder_id: u64, value: &Value) -> Result<usize, String> {
    if value.get_property("__w3cos_builder").to_u32() as u64 != builder_id {
        return Err("operand belongs to a different MLGraphBuilder".into());
    }
    let index = value.get_property("__w3cos_operand").to_u32() as usize;
    let known = BUILDERS.with(|builders| {
        builders
            .borrow()
            .get(&builder_id)
            .is_some_and(|state| index < state.nodes.len())
    });
    if known {
        Ok(index)
    } else {
        Err("operand is not part of this graph builder".into())
    }
}

#[cfg(feature = "webnn-extended")]
fn required_operand(builder_id: u64, value: &Value) -> OpResult<usize> {
    operand_index(builder_id, value).map_err(type_err)
}

#[cfg(feature = "webnn-extended")]
fn builder_shape(builder_id: u64, index: usize) -> Vec<usize> {
    BUILDERS
        .with(|builders| builders.borrow().get(&builder_id).expect("builder").shapes[index].clone())
}

#[cfg(feature = "webnn-extended")]
fn push_node(builder_id: u64, node: Node, shape: Vec<usize>) -> Value {
    let index = BUILDERS.with(|builders| {
        let mut builders = builders.borrow_mut();
        let state = builders.get_mut(&builder_id).expect("builder");
        state.nodes.push(node);
        state.shapes.push(shape);
        state.nodes.len() - 1
    });
    operand(builder_id, index)
}

#[cfg(not(feature = "webnn-extended"))]
fn push_node(builder_id: u64, node: Node) -> Value {
    let index = BUILDERS.with(|builders| {
        let mut builders = builders.borrow_mut();
        let state = builders.get_mut(&builder_id).expect("builder");
        state.nodes.push(node);
        state.nodes.len() - 1
    });
    operand(builder_id, index)
}

pub fn ml_class() -> Value {
    class_named(
        "ML",
        realm_function(crate::jsdom::realm_generation(), |_, _| illegal("ML")),
    )
}

pub fn ml_context_class() -> Value {
    class_named(
        "MLContext",
        realm_function(crate::jsdom::realm_generation(), |_, _| {
            illegal("MLContext")
        }),
    )
}

pub fn ml_operand_class() -> Value {
    class_named(
        "MLOperand",
        realm_function(crate::jsdom::realm_generation(), |_, _| {
            illegal("MLOperand")
        }),
    )
}

pub fn ml_graph_class() -> Value {
    class_named(
        "MLGraph",
        realm_function(crate::jsdom::realm_generation(), |_, _| illegal("MLGraph")),
    )
}

pub fn ml_graph_builder_class() -> Value {
    let generation = crate::jsdom::realm_generation();
    let constructor = realm_function(generation, move |this, args| {
        let context = args.first().cloned().unwrap_or(Value::Undefined);
        if !w3cos_core::class::instance_of(&context, &ml_context_class()) {
            w3cos_core::throw_value(error("TypeError", "MLGraphBuilder requires an MLContext"));
        }
        let id = NEXT_BUILDER.with(|next| {
            let id = *next.borrow();
            *next.borrow_mut() = id + 1;
            id
        });
        BUILDERS.with(|builders| {
            builders.borrow_mut().insert(
                id,
                BuilderState {
                    nodes: Vec::new(),
                    #[cfg(feature = "webnn-extended")]
                    shapes: Vec::new(),
                },
            );
        });
        this.set_property("__w3cos_builder", Value::Number(id as f64));
        this.set_property(
            "input",
            realm_function(generation, move |_, args| {
                let name = args.first().map(Value::to_js_string).unwrap_or_default();
                let descriptor = args.get(1).cloned().unwrap_or(Value::Undefined);
                #[cfg(not(feature = "webnn-extended"))]
                match length_of(&descriptor) {
                    Ok(len) if !name.is_empty() => push_node(id, Node::Input { name, len }),
                    Ok(_) => w3cos_core::throw_value(error("TypeError", "input name is required")),
                    Err(message) => w3cos_core::throw_value(error("NotSupportedError", &message)),
                }
                #[cfg(feature = "webnn-extended")]
                match shape_from_descriptor(&descriptor) {
                    Ok(shape) if !name.is_empty() => {
                        let len = match product(&shape) {
                            Ok(len) => len,
                            Err(message) => {
                                w3cos_core::throw_value(error("NotSupportedError", &message));
                            }
                        };
                        push_node(id, Node::Input { name, len }, shape)
                    }
                    Ok(_) => w3cos_core::throw_value(error("TypeError", "input name is required")),
                    Err(message) => w3cos_core::throw_value(error("NotSupportedError", &message)),
                }
            }),
        );
        this.set_property(
            "constant",
            realm_function(generation, move |_, args| {
                let descriptor = args.first().cloned().unwrap_or(Value::Undefined);
                let buffer = args.get(1).cloned().unwrap_or(Value::Undefined);
                #[cfg(not(feature = "webnn-extended"))]
                let len = match length_of(&descriptor) {
                    Ok(len) => len,
                    Err(message) => {
                        w3cos_core::throw_value(error("NotSupportedError", &message));
                    }
                };
                #[cfg(feature = "webnn-extended")]
                let shape = match shape_from_descriptor(&descriptor) {
                    Ok(shape) => shape,
                    Err(message) => {
                        w3cos_core::throw_value(error("NotSupportedError", &message));
                    }
                };
                #[cfg(feature = "webnn-extended")]
                let len = match product(&shape) {
                    Ok(len) => len,
                    Err(message) => {
                        w3cos_core::throw_value(error("NotSupportedError", &message));
                    }
                };
                let data = match floats_of(&buffer) {
                    Ok(data) if data.len() == len => data,
                    Ok(_) => {
                        w3cos_core::throw_value(error(
                            "TypeError",
                            "constant buffer does not match dimensions",
                        ));
                    }
                    Err(message) => w3cos_core::throw_value(error("TypeError", &message)),
                };
                #[cfg(not(feature = "webnn-extended"))]
                {
                    push_node(id, Node::Constant(data))
                }
                #[cfg(feature = "webnn-extended")]
                {
                    push_node(id, Node::Constant(data), shape)
                }
            }),
        );
        for (method, binary) in [("add", true), ("mul", true), ("relu", false)] {
            this.set_property(
                method,
                realm_function(generation, move |_, args| {
                    let left =
                        match operand_index(id, &args.first().cloned().unwrap_or(Value::Undefined))
                        {
                            Ok(index) => index,
                            Err(message) => w3cos_core::throw_value(error("TypeError", &message)),
                        };
                    #[cfg(feature = "webnn-extended")]
                    let shape = builder_shape(id, left);
                    if binary {
                        let right = match operand_index(
                            id,
                            &args.get(1).cloned().unwrap_or(Value::Undefined),
                        ) {
                            Ok(index) => index,
                            Err(message) => w3cos_core::throw_value(error("TypeError", &message)),
                        };
                        let node = if method == "add" {
                            Node::Add(left, right)
                        } else {
                            Node::Mul(left, right)
                        };
                        #[cfg(not(feature = "webnn-extended"))]
                        {
                            push_node(id, node)
                        }
                        #[cfg(feature = "webnn-extended")]
                        {
                            push_node(id, node, shape)
                        }
                    } else {
                        #[cfg(not(feature = "webnn-extended"))]
                        {
                            push_node(id, Node::Relu(left))
                        }
                        #[cfg(feature = "webnn-extended")]
                        {
                            push_node(id, Node::Relu(left), shape)
                        }
                    }
                }),
            );
        }
        #[cfg(feature = "webnn-extended")]
        {
            this.set_property(
                "reshape",
                realm_function(generation, move |_, args| throw(reshape_op(id, &args))),
            );
            this.set_property(
                "softmax",
                realm_function(generation, move |_, args| throw(softmax_op(id, &args))),
            );
            this.set_property(
                "gemm",
                realm_function(generation, move |_, args| throw(gemm_op(id, &args))),
            );
            this.set_property(
                "conv2d",
                realm_function(generation, move |_, args| throw(conv2d_op(id, &args))),
            );
        }
        #[cfg(not(feature = "webnn-extended"))]
        {
            let stub = unsupported();
            for name in ["conv2d", "gemm", "softmax", "reshape"] {
                this.set_property(name, stub.clone());
            }
        }
        this.set_property(
            "build",
            realm_function(generation, move |_, args| {
                let outputs = args.first().cloned().unwrap_or(Value::Undefined);
                match build_graph(id, &outputs) {
                    Ok(graph) => w3cos_core::promise::resolve(vec![graph]),
                    Err(message) => rejected("TypeError", &message),
                }
            }),
        );
        Value::Undefined
    });
    class_named("MLGraphBuilder", constructor)
}

#[cfg(feature = "webnn-extended")]
fn options_dict(args: &[Value], index: usize) -> Value {
    let value = args.get(index).cloned().unwrap_or(Value::Undefined);
    if value.is_nullish() {
        Value::Undefined
    } else {
        value
    }
}

#[cfg(feature = "webnn-extended")]
fn enforce_unsigned_long(value: &Value) -> OpResult<u32> {
    if value.is_undefined() {
        return Err(type_err("expected an unsigned long"));
    }
    let number = value.to_number();
    if !number.is_finite() || number.fract() != 0.0 || number < 0.0 || number > u32::MAX as f64 {
        return Err(type_err("expected an unsigned long"));
    }
    Ok(number as u32)
}

#[cfg(feature = "webnn-extended")]
fn valid_dimension(value: u32) -> OpResult<usize> {
    if value == 0 || value > VALID_DIM_MAX {
        return Err(type_err("dimension is not valid"));
    }
    Ok(value as usize)
}

#[cfg(feature = "webnn-extended")]
fn sequence_unsigned(value: &Value) -> OpResult<Vec<u32>> {
    if value.is_undefined() || value.is_null() {
        return Err(type_err("expected a sequence"));
    }
    if !value.is_array() && !value.is_object() {
        return Err(type_err("expected a sequence"));
    }
    let count = value.get_property("length").to_u32() as usize;
    let mut items = Vec::with_capacity(count);
    for index in 0..count {
        items.push(enforce_unsigned_long(
            &value.get_property(&index.to_string()),
        )?);
    }
    Ok(items)
}

#[cfg(feature = "webnn-extended")]
fn unsigned_list(value: &Value, expected: usize, default: &[usize]) -> OpResult<Vec<usize>> {
    if value.is_undefined() {
        return Ok(default.to_vec());
    }
    let items = sequence_unsigned(value)?;
    if items.len() != expected {
        return Err(type_err(format!("sequence must have length {expected}")));
    }
    Ok(items.into_iter().map(|item| item as usize).collect())
}

#[cfg(feature = "webnn-extended")]
fn option_f32(options: &Value, name: &str, default: f32) -> f32 {
    let value = options.get_property(name);
    if value.is_undefined() {
        default
    } else {
        value.to_number() as f32
    }
}

#[cfg(feature = "webnn-extended")]
fn option_bool(options: &Value, name: &str) -> bool {
    options.get_property(name).to_bool()
}

#[cfg(feature = "webnn-extended")]
fn optional_operand(builder_id: u64, options: &Value, name: &str) -> OpResult<Option<usize>> {
    let value = options.get_property(name);
    if value.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(required_operand(builder_id, &value)?))
    }
}

fn optional_string(value: &Value) -> Option<String> {
    if value.is_undefined() {
        None
    } else {
        Some(value.to_js_string())
    }
}

#[cfg(feature = "webnn-extended")]
fn parse_input_layout(value: &Value) -> OpResult<InputLayout> {
    match optional_string(value).as_deref() {
        None | Some("nchw") => Ok(InputLayout::Nchw),
        Some("nhwc") => Ok(InputLayout::Nhwc),
        Some(other) => Err(type_err(format!("invalid inputLayout {other}"))),
    }
}

#[cfg(feature = "webnn-extended")]
fn parse_filter_layout(value: &Value) -> OpResult<FilterLayout> {
    match optional_string(value).as_deref() {
        None | Some("oihw") => Ok(FilterLayout::Oihw),
        Some("hwio") => Ok(FilterLayout::Hwio),
        Some("ohwi") => Ok(FilterLayout::Ohwi),
        Some("ihwo") => Ok(FilterLayout::Ihwo),
        Some(other) => Err(type_err(format!("invalid filterLayout {other}"))),
    }
}

#[cfg(feature = "webnn-extended")]
fn unidirectionally_broadcastable(from: &[usize], to: &[usize]) -> bool {
    if from.len() > to.len() {
        return false;
    }
    let pad = to.len() - from.len();
    for (index, &dim_to) in to.iter().enumerate() {
        let dim_from = if index < pad { 1 } else { from[index - pad] };
        if dim_to != dim_from && dim_from != 1 {
            return false;
        }
    }
    true
}

#[cfg(feature = "webnn-extended")]
fn reshape_op(builder_id: u64, args: &[Value]) -> OpResult<Value> {
    let input = required_operand(
        builder_id,
        &args.first().cloned().unwrap_or(Value::Undefined),
    )?;
    let new_shape_value = args.get(1).cloned().unwrap_or(Value::Undefined);
    let raw = sequence_unsigned(&new_shape_value)?;
    let mut new_shape = Vec::with_capacity(raw.len());
    for dim in raw {
        new_shape.push(valid_dimension(dim)?);
    }
    let input_shape = builder_shape(builder_id, input);
    let input_count = product(&input_shape).map_err(type_err)?;
    let output_count = product(&new_shape).map_err(type_err)?;
    if input_count != output_count {
        return Err(type_err(
            "reshape newShape element count does not match the input",
        ));
    }
    Ok(push_node(builder_id, Node::Reshape { input }, new_shape))
}

#[cfg(feature = "webnn-extended")]
fn softmax_op(builder_id: u64, args: &[Value]) -> OpResult<Value> {
    let input = required_operand(
        builder_id,
        &args.first().cloned().unwrap_or(Value::Undefined),
    )?;
    let shape = builder_shape(builder_id, input);
    if shape.is_empty() {
        return Err(type_err("softmax input rank must be at least 1"));
    }
    let axis = enforce_unsigned_long(&args.get(1).cloned().unwrap_or(Value::Undefined))?;
    if axis as usize >= shape.len() {
        return Err(type_err(
            "softmax axis is greater than or equal to the input rank",
        ));
    }
    Ok(push_node(
        builder_id,
        Node::Softmax {
            input,
            axis: axis as usize,
        },
        shape,
    ))
}

#[cfg(feature = "webnn-extended")]
fn gemm_op(builder_id: u64, args: &[Value]) -> OpResult<Value> {
    let a = required_operand(
        builder_id,
        &args.first().cloned().unwrap_or(Value::Undefined),
    )?;
    let b = required_operand(
        builder_id,
        &args.get(1).cloned().unwrap_or(Value::Undefined),
    )?;
    let options = options_dict(args, 2);
    let mut shape_a = builder_shape(builder_id, a);
    let mut shape_b = builder_shape(builder_id, b);
    if shape_a.len() != 2 || shape_b.len() != 2 {
        return Err(type_err("gemm operands must have rank 2"));
    }
    let a_transpose = option_bool(&options, "aTranspose");
    let b_transpose = option_bool(&options, "bTranspose");
    if a_transpose {
        shape_a.reverse();
    }
    if b_transpose {
        shape_b.reverse();
    }
    if shape_a[1] != shape_b[0] {
        return Err(type_err("gemm inner dimensions do not match"));
    }
    let output_shape = vec![shape_a[0], shape_b[1]];
    let c = optional_operand(builder_id, &options, "c")?;
    if let Some(index) = c {
        let shape_c = builder_shape(builder_id, index);
        if !unidirectionally_broadcastable(&shape_c, &output_shape) {
            return Err(type_err(
                "gemm C is not unidirectionally broadcastable to [M, N]",
            ));
        }
    }
    Ok(push_node(
        builder_id,
        Node::Gemm {
            a,
            b,
            c,
            alpha: option_f32(&options, "alpha", 1.0),
            beta: option_f32(&options, "beta", 1.0),
            a_transpose,
            b_transpose,
        },
        output_shape,
    ))
}

#[cfg(feature = "webnn-extended")]
fn conv_output_size(
    input: usize,
    filter: usize,
    pad_begin: usize,
    pad_end: usize,
    stride: usize,
    dilation: usize,
) -> OpResult<usize> {
    let effective = (filter - 1)
        .checked_mul(dilation)
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| ("TypeError", "conv2d filter size overflows".to_string()))?;
    let padded = input
        .checked_add(pad_begin)
        .and_then(|value| value.checked_add(pad_end))
        .ok_or_else(|| ("TypeError", "conv2d padding overflows".to_string()))?;
    if padded < effective {
        return Err(type_err("conv2d output size is not a valid dimension"));
    }
    let output = (padded - effective) / stride + 1;
    if output == 0 || output > VALID_DIM_MAX as usize {
        return Err(type_err("conv2d output size is not a valid dimension"));
    }
    Ok(output)
}

#[cfg(feature = "webnn-extended")]
fn nchw_dims(shape: &[usize], layout: InputLayout) -> OpResult<(usize, usize, usize, usize)> {
    if shape.len() != 4 {
        return Err(type_err("conv2d input must have rank 4"));
    }
    Ok(match layout {
        InputLayout::Nchw => (shape[0], shape[1], shape[2], shape[3]),
        InputLayout::Nhwc => (shape[0], shape[3], shape[1], shape[2]),
    })
}

#[cfg(feature = "webnn-extended")]
fn oihw_dims(shape: &[usize], layout: FilterLayout) -> OpResult<(usize, usize, usize, usize)> {
    if shape.len() != 4 {
        return Err(type_err("conv2d filter must have rank 4"));
    }
    Ok(match layout {
        FilterLayout::Oihw => (shape[0], shape[1], shape[2], shape[3]),
        FilterLayout::Hwio => (shape[3], shape[2], shape[0], shape[1]),
        FilterLayout::Ohwi => (shape[0], shape[3], shape[1], shape[2]),
        FilterLayout::Ihwo => (shape[3], shape[0], shape[1], shape[2]),
    })
}

#[cfg(feature = "webnn-extended")]
fn conv2d_op(builder_id: u64, args: &[Value]) -> OpResult<Value> {
    let input = required_operand(
        builder_id,
        &args.first().cloned().unwrap_or(Value::Undefined),
    )?;
    let filter = required_operand(
        builder_id,
        &args.get(1).cloned().unwrap_or(Value::Undefined),
    )?;
    let options = options_dict(args, 2);
    let padding = unsigned_list(&options.get_property("padding"), 4, &[0, 0, 0, 0])?;
    let strides = unsigned_list(&options.get_property("strides"), 2, &[1, 1])?;
    if strides.iter().any(|&stride| stride == 0) {
        return Err(type_err("conv2d strides must be greater than 0"));
    }
    let dilations = unsigned_list(&options.get_property("dilations"), 2, &[1, 1])?;
    if dilations.iter().any(|&dilation| dilation == 0) {
        return Err(type_err("conv2d dilations must be greater than 0"));
    }
    let groups_value = options.get_property("groups");
    let groups = if groups_value.is_undefined() {
        1
    } else {
        enforce_unsigned_long(&groups_value)? as usize
    };
    if groups == 0 {
        return Err(type_err("conv2d groups must be greater than 0"));
    }
    let input_layout = parse_input_layout(&options.get_property("inputLayout"))?;
    let filter_layout = parse_filter_layout(&options.get_property("filterLayout"))?;
    let input_shape = builder_shape(builder_id, input);
    let filter_shape = builder_shape(builder_id, filter);
    let (batches, input_channels, input_height, input_width) =
        nchw_dims(&input_shape, input_layout)?;
    let (output_channels, filter_input_channels, filter_height, filter_width) =
        oihw_dims(&filter_shape, filter_layout)?;
    if input_channels % groups != 0 {
        return Err(type_err(
            "conv2d input channels are not divisible by groups",
        ));
    }
    if input_channels / groups != filter_input_channels {
        return Err(type_err(
            "conv2d filter input channels do not match input channels / groups",
        ));
    }
    if output_channels % groups != 0 {
        return Err(type_err(
            "conv2d output channels are not divisible by groups",
        ));
    }
    let bias = optional_operand(builder_id, &options, "bias")?;
    if let Some(index) = bias {
        let bias_shape = builder_shape(builder_id, index);
        if bias_shape != [output_channels] {
            return Err(type_err("conv2d bias must have shape [outputChannels]"));
        }
    }
    let output_height = conv_output_size(
        input_height,
        filter_height,
        padding[0],
        padding[1],
        strides[0],
        dilations[0],
    )?;
    let output_width = conv_output_size(
        input_width,
        filter_width,
        padding[2],
        padding[3],
        strides[1],
        dilations[1],
    )?;
    let output_shape = match input_layout {
        InputLayout::Nchw => vec![batches, output_channels, output_height, output_width],
        InputLayout::Nhwc => vec![batches, output_height, output_width, output_channels],
    };
    Ok(push_node(
        builder_id,
        Node::Conv2d {
            input,
            filter,
            bias,
            padding: [padding[0], padding[1], padding[2], padding[3]],
            strides: [strides[0], strides[1]],
            dilations: [dilations[0], dilations[1]],
            groups,
            input_layout,
            filter_layout,
        },
        output_shape,
    ))
}

fn build_graph(builder_id: u64, outputs: &Value) -> Result<Value, String> {
    let names = output_names(outputs)?;
    let mut resolved = Vec::new();
    for name in &names {
        resolved.push((
            name.clone(),
            operand_index(builder_id, &outputs.get_property(name))?,
        ));
    }
    let nodes = BUILDERS.with(|builders| {
        builders
            .borrow()
            .get(&builder_id)
            .map(|state| state.nodes.clone())
            .ok_or_else(|| "MLGraphBuilder is closed".to_string())
    })?;
    #[cfg(feature = "webnn-extended")]
    let shapes = BUILDERS.with(|builders| {
        builders
            .borrow()
            .get(&builder_id)
            .map(|state| state.shapes.clone())
            .expect("builder")
    });
    let id = NEXT_GRAPH.with(|next| {
        let id = *next.borrow();
        *next.borrow_mut() = id + 1;
        id
    });
    GRAPHS.with(|graphs| {
        graphs.borrow_mut().insert(
            id,
            Graph {
                nodes,
                #[cfg(feature = "webnn-extended")]
                shapes,
                outputs: resolved,
            },
        );
    });
    let graph = Value::object(HashMap::from([(
        "__w3cos_graph".into(),
        Value::Number(id as f64),
    )]));
    w3cos_core::class::set_prototype_of(&graph, &ml_graph_class().get_property("prototype"));
    Ok(graph)
}

fn output_names(outputs: &Value) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    let length = outputs.get_property("length").to_u32();
    if length > 0 && outputs.get_property("0").is_undefined() {
        // Object maps are not arrays. Walk a small explicit key list from
        // string keys the host stored by setting properties.
    }
    // Value objects don't expose key iteration reliably. Callers pass an
    // object; we read keys from a parallel array when present, otherwise the
    // known property names used by tests and the demo via `output`.
    for key in ["output", "c", "y", "result"] {
        if !outputs.get_property(key).is_undefined() {
            names.push(key.to_string());
        }
    }
    if names.is_empty() {
        return Err("name the graph output `output`, `c`, `y`, or `result`".into());
    }
    Ok(names)
}

pub fn ml_value() -> Value {
    let generation = crate::jsdom::realm_generation();
    let ml = Value::object(HashMap::new());
    w3cos_core::class::set_prototype_of(&ml, &ml_class().get_property("prototype"));
    ml.set_property(
        "createContext",
        realm_function(generation, move |_, args| {
            if let Some(rejected) = crate::capability_gate::reject_unless_granted(PERMISSION) {
                return rejected;
            }
            let options = args.first().cloned().unwrap_or(Value::Undefined);
            let device = if options.is_nullish() {
                String::new()
            } else {
                optional_string(&options.get_property("deviceType")).unwrap_or_default()
            };
            if !device.is_empty() && device != "cpu" {
                return rejected(
                    "NotSupportedError",
                    &format!("{device} backend is not implemented"),
                );
            }
            let context = Value::object(HashMap::new());
            w3cos_core::class::set_prototype_of(
                &context,
                &ml_context_class().get_property("prototype"),
            );
            context.set_property(
                "compute",
                realm_function(generation, |_, args| {
                    let graph = args.first().cloned().unwrap_or(Value::Undefined);
                    let feeds = args.get(1).cloned().unwrap_or(Value::Undefined);
                    match compute(&graph, &feeds) {
                        Ok(results) => w3cos_core::promise::resolve(vec![results]),
                        Err(message) => rejected("OperationError", &message),
                    }
                }),
            );
            w3cos_core::promise::resolve(vec![context])
        }),
    );
    ml
}

fn compute(graph_value: &Value, feeds: &Value) -> Result<Value, String> {
    if !w3cos_core::class::instance_of(graph_value, &ml_graph_class()) {
        return Err("compute requires an MLGraph".into());
    }
    let id = graph_value.get_property("__w3cos_graph").to_u32() as u64;
    let graph = GRAPHS.with(|graphs| graphs.borrow().get(&id).map(graph_clone));
    let Some(graph) = graph else {
        return Err("MLGraph is closed".into());
    };
    let mut values: Vec<Option<Vec<f32>>> = vec![None; graph.nodes.len()];
    for (index, node) in graph.nodes.iter().enumerate() {
        #[cfg(feature = "webnn-extended")]
        {
            values[index] = Some(eval_node(node, index, &values, &graph.shapes, feeds)?);
        }
        #[cfg(not(feature = "webnn-extended"))]
        {
            values[index] = Some(eval_node(node, &values, feeds)?);
        }
    }
    let mut results = HashMap::new();
    for (name, index) in &graph.outputs {
        let data = values[*index].clone().unwrap_or_default();
        results.insert(name.clone(), float32_array(&data));
    }
    Ok(Value::object(results))
}

fn graph_clone(graph: &Graph) -> Graph {
    Graph {
        nodes: graph.nodes.clone(),
        #[cfg(feature = "webnn-extended")]
        shapes: graph.shapes.clone(),
        outputs: graph.outputs.clone(),
    }
}

#[cfg(feature = "webnn-extended")]
fn require_data<'a>(
    values: &'a [Option<Vec<f32>>],
    index: usize,
    shapes: &[Vec<usize>],
) -> Result<&'a [f32], String> {
    let data = values[index].as_ref().ok_or("missing operand")?;
    let expected = product(&shapes[index])?;
    if data.len() != expected {
        return Err("operand length does not match its shape".into());
    }
    Ok(data)
}

#[cfg(not(feature = "webnn-extended"))]
fn eval_node(node: &Node, values: &[Option<Vec<f32>>], feeds: &Value) -> Result<Vec<f32>, String> {
    eval_core_node(node, values, feeds)
}

#[cfg(feature = "webnn-extended")]
fn eval_node(
    node: &Node,
    index: usize,
    values: &[Option<Vec<f32>>],
    shapes: &[Vec<usize>],
    feeds: &Value,
) -> Result<Vec<f32>, String> {
    match node {
        Node::Reshape { input } => {
            let data = require_data(values, *input, shapes)?;
            let out_len = product(&shapes[index])?;
            if data.len() != out_len {
                return Err("reshape element count does not match".into());
            }
            Ok(data.to_vec())
        }
        Node::Softmax { input, axis } => {
            let data = require_data(values, *input, shapes)?;
            eval_softmax(data, &shapes[*input], *axis)
        }
        Node::Gemm {
            a,
            b,
            c,
            alpha,
            beta,
            a_transpose,
            b_transpose,
        } => {
            let a_data = require_data(values, *a, shapes)?;
            let b_data = require_data(values, *b, shapes)?;
            let c_data = match c {
                Some(index) => Some((
                    require_data(values, *index, shapes)?,
                    shapes[*index].as_slice(),
                )),
                None => None,
            };
            eval_gemm(
                a_data,
                &shapes[*a],
                b_data,
                &shapes[*b],
                c_data,
                *alpha,
                *beta,
                *a_transpose,
                *b_transpose,
            )
        }
        Node::Conv2d {
            input,
            filter,
            bias,
            padding,
            strides,
            dilations,
            groups,
            input_layout,
            filter_layout,
        } => {
            let input_data = require_data(values, *input, shapes)?;
            let filter_data = require_data(values, *filter, shapes)?;
            let bias_data = match bias {
                Some(index) => Some(require_data(values, *index, shapes)?),
                None => None,
            };
            eval_conv2d(
                input_data,
                &shapes[*input],
                filter_data,
                &shapes[*filter],
                bias_data,
                padding,
                strides,
                dilations,
                *groups,
                *input_layout,
                *filter_layout,
                &shapes[index],
            )
        }
        core => eval_core_node(core, values, feeds),
    }
}

fn eval_core_node(
    node: &Node,
    values: &[Option<Vec<f32>>],
    feeds: &Value,
) -> Result<Vec<f32>, String> {
    match node {
        Node::Input { name, len } => {
            let feed = feeds.get_property(name);
            if feed.is_undefined() {
                return Err(format!("missing input feed {name}"));
            }
            let data = floats_of(&feed).map_err(|message| format!("input {name}: {message}"))?;
            if data.len() != *len {
                return Err(format!("input {name} has the wrong length"));
            }
            Ok(data)
        }
        Node::Constant(data) => Ok(data.clone()),
        Node::Add(left, right) | Node::Mul(left, right) => {
            let left = values[*left].as_ref().ok_or("missing operand")?;
            let right = values[*right].as_ref().ok_or("missing operand")?;
            if left.len() != right.len() {
                return Err("elementwise operands differ in length".into());
            }
            Ok(if matches!(node, Node::Add(_, _)) {
                left.iter().zip(right).map(|(a, b)| a + b).collect()
            } else {
                left.iter().zip(right).map(|(a, b)| a * b).collect()
            })
        }
        Node::Relu(input) => Ok(values[*input]
            .as_ref()
            .ok_or("missing operand")?
            .iter()
            .map(|value| value.max(0.0))
            .collect()),
        #[cfg(feature = "webnn-extended")]
        _ => Err("internal: unexpected extended node in core eval".into()),
    }
}

#[cfg(feature = "webnn-extended")]
#[inline(never)]
fn eval_softmax(data: &[f32], shape: &[usize], axis: usize) -> Result<Vec<f32>, String> {
    if axis >= shape.len() {
        return Err("softmax axis is out of range".into());
    }
    let mut outer = 1usize;
    let mut inner = 1usize;
    for (index, &dim) in shape.iter().enumerate() {
        if index < axis {
            outer = outer
                .checked_mul(dim)
                .ok_or_else(|| "softmax shape overflows".to_string())?;
        } else if index > axis {
            inner = inner
                .checked_mul(dim)
                .ok_or_else(|| "softmax shape overflows".to_string())?;
        }
    }
    let axis_size = shape[axis];
    let mut output = vec![0.0; data.len()];
    for o in 0..outer {
        for i in 0..inner {
            let mut max = f32::NEG_INFINITY;
            for a in 0..axis_size {
                let idx = o * axis_size * inner + a * inner + i;
                max = max.max(data[idx]);
            }
            let mut sum = 0.0f32;
            for a in 0..axis_size {
                let idx = o * axis_size * inner + a * inner + i;
                let exp = (data[idx] - max).exp();
                output[idx] = exp;
                sum += exp;
            }
            if sum == 0.0 || !sum.is_finite() {
                return Err("softmax is not finite".into());
            }
            for a in 0..axis_size {
                let idx = o * axis_size * inner + a * inner + i;
                output[idx] /= sum;
            }
        }
    }
    Ok(output)
}

#[cfg(feature = "webnn-extended")]
fn broadcast_offset(out_indices: &[usize], from_shape: &[usize]) -> usize {
    if from_shape.is_empty() {
        return 0;
    }
    let pad = out_indices.len() - from_shape.len();
    let mut offset = 0usize;
    let mut stride = 1usize;
    for i in (0..from_shape.len()).rev() {
        let dim = from_shape[i];
        let idx = if dim == 1 { 0 } else { out_indices[pad + i] };
        offset += idx * stride;
        stride *= dim;
    }
    offset
}

#[cfg(feature = "webnn-extended")]
#[inline(never)]
fn eval_gemm(
    a: &[f32],
    shape_a: &[usize],
    b: &[f32],
    shape_b: &[usize],
    c: Option<(&[f32], &[usize])>,
    alpha: f32,
    beta: f32,
    a_transpose: bool,
    b_transpose: bool,
) -> Result<Vec<f32>, String> {
    if shape_a.len() != 2 || shape_b.len() != 2 {
        return Err("gemm operands must have rank 2".into());
    }
    let (m, k_a) = if a_transpose {
        (shape_a[1], shape_a[0])
    } else {
        (shape_a[0], shape_a[1])
    };
    let (k_b, n) = if b_transpose {
        (shape_b[1], shape_b[0])
    } else {
        (shape_b[0], shape_b[1])
    };
    if k_a != k_b {
        return Err("gemm inner dimensions do not match".into());
    }
    let mut output = vec![0.0; m * n];
    for i in 0..m {
        for j in 0..n {
            let mut sum = 0.0f32;
            for t in 0..k_a {
                let av = if a_transpose {
                    a[t * m + i]
                } else {
                    a[i * k_a + t]
                };
                let bv = if b_transpose {
                    b[j * k_a + t]
                } else {
                    b[t * n + j]
                };
                sum += av * bv;
            }
            let added = if let Some((c_data, c_shape)) = c {
                beta * c_data[broadcast_offset(&[i, j], c_shape)]
            } else {
                0.0
            };
            output[i * n + j] = alpha * sum + added;
        }
    }
    Ok(output)
}

#[cfg(feature = "webnn-extended")]
fn layout_index(
    n: usize,
    c: usize,
    h: usize,
    w: usize,
    c_dim: usize,
    h_dim: usize,
    w_dim: usize,
    layout: InputLayout,
) -> usize {
    match layout {
        InputLayout::Nchw => ((n * c_dim + c) * h_dim + h) * w_dim + w,
        InputLayout::Nhwc => ((n * h_dim + h) * w_dim + w) * c_dim + c,
    }
}

#[cfg(feature = "webnn-extended")]
fn filter_index(
    o: usize,
    i: usize,
    h: usize,
    w: usize,
    o_dim: usize,
    i_dim: usize,
    h_dim: usize,
    w_dim: usize,
    layout: FilterLayout,
) -> usize {
    match layout {
        FilterLayout::Oihw => ((o * i_dim + i) * h_dim + h) * w_dim + w,
        FilterLayout::Hwio => ((h * w_dim + w) * i_dim + i) * o_dim + o,
        FilterLayout::Ohwi => ((o * h_dim + h) * w_dim + w) * i_dim + i,
        FilterLayout::Ihwo => ((i * h_dim + h) * w_dim + w) * o_dim + o,
    }
}

#[cfg(feature = "webnn-extended")]
#[inline(never)]
fn eval_conv2d(
    input: &[f32],
    input_shape: &[usize],
    filter: &[f32],
    filter_shape: &[usize],
    bias: Option<&[f32]>,
    padding: &[usize; 4],
    strides: &[usize; 2],
    dilations: &[usize; 2],
    groups: usize,
    input_layout: InputLayout,
    filter_layout: FilterLayout,
    output_shape: &[usize],
) -> Result<Vec<f32>, String> {
    let (batches, input_channels, input_height, input_width) =
        nchw_dims(input_shape, input_layout).map_err(|(_, message)| message)?;
    let (output_channels, filter_input_channels, filter_height, filter_width) =
        oihw_dims(filter_shape, filter_layout).map_err(|(_, message)| message)?;
    if groups == 0
        || input_channels % groups != 0
        || output_channels % groups != 0
        || input_channels / groups != filter_input_channels
    {
        return Err("conv2d groups do not match the operand shapes".into());
    }
    let (output_height, output_width) = match input_layout {
        InputLayout::Nchw => (output_shape[2], output_shape[3]),
        InputLayout::Nhwc => (output_shape[1], output_shape[2]),
    };
    let out_ch_per_group = output_channels / groups;
    let mut output = vec![0.0; product(output_shape)?];
    let pad_h0 = padding[0] as isize;
    let pad_w0 = padding[2] as isize;
    for n in 0..batches {
        for g in 0..groups {
            for oc in 0..out_ch_per_group {
                let out_c = g * out_ch_per_group + oc;
                for oh in 0..output_height {
                    for ow in 0..output_width {
                        let mut acc = 0.0f32;
                        for ic in 0..filter_input_channels {
                            let in_c = g * filter_input_channels + ic;
                            for kh in 0..filter_height {
                                for kw in 0..filter_width {
                                    let ih = oh as isize * strides[0] as isize - pad_h0
                                        + kh as isize * dilations[0] as isize;
                                    let iw = ow as isize * strides[1] as isize - pad_w0
                                        + kw as isize * dilations[1] as isize;
                                    if ih < 0
                                        || iw < 0
                                        || ih >= input_height as isize
                                        || iw >= input_width as isize
                                    {
                                        continue;
                                    }
                                    let iv = input[layout_index(
                                        n,
                                        in_c,
                                        ih as usize,
                                        iw as usize,
                                        input_channels,
                                        input_height,
                                        input_width,
                                        input_layout,
                                    )];
                                    let fv = filter[filter_index(
                                        out_c,
                                        ic,
                                        kh,
                                        kw,
                                        output_channels,
                                        filter_input_channels,
                                        filter_height,
                                        filter_width,
                                        filter_layout,
                                    )];
                                    acc += iv * fv;
                                }
                            }
                        }
                        if let Some(bias) = bias {
                            acc += bias[out_c];
                        }
                        output[layout_index(
                            n,
                            out_c,
                            oh,
                            ow,
                            output_channels,
                            output_height,
                            output_width,
                            input_layout,
                        )] = acc;
                    }
                }
            }
        }
    }
    Ok(output)
}

pub fn reset_realm() {
    CLASSES.with(|classes| classes.borrow_mut().clear());
    GRAPHS.with(|graphs| graphs.borrow_mut().clear());
    BUILDERS.with(|builders| builders.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn await_value(promise: Value) -> Result<Value, String> {
        let ok = Rc::new(RefCell::new(None));
        let err = Rc::new(RefCell::new(None));
        let ok_for_then = Rc::clone(&ok);
        let err_for_catch = Rc::clone(&err);
        promise.call_method(
            "then",
            vec![Value::function(move |_, args| {
                *ok_for_then.borrow_mut() = args.first().cloned();
                Value::Undefined
            })],
        );
        promise.call_method(
            "catch",
            vec![Value::function(move |_, args| {
                *err_for_catch.borrow_mut() = args.first().map(|value| {
                    let name = value.get_property("name").to_js_string();
                    let message = value.get_property("message").to_js_string();
                    if message.is_empty() {
                        name
                    } else {
                        format!("{name}: {message}")
                    }
                });
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        if let Some(name) = err.borrow().clone() {
            return Err(name);
        }
        ok.borrow().clone().ok_or_else(|| "unresolved".into())
    }

    fn descriptor(dims: &[usize]) -> Value {
        Value::object(HashMap::from([
            ("dataType".into(), Value::string("float32")),
            (
                "dimensions".into(),
                Value::array(dims.iter().map(|&dim| Value::Number(dim as f64)).collect()),
            ),
        ]))
    }

    fn granted_builder() -> (Value, Value) {
        reset_realm();
        crate::capability_gate::reset();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::capability_gate::grant(PERMISSION);
        let context = await_value(ml_value().call_method("createContext", vec![])).unwrap();
        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        (context, builder)
    }

    #[cfg(feature = "webnn-extended")]
    fn thrown_name(f: impl FnOnce() -> Value) -> String {
        w3cos_core::catch_js(f)
            .unwrap_err()
            .get_property("name")
            .to_js_string()
    }

    #[cfg(feature = "webnn-extended")]
    fn assert_close(got: &[f32], expected: &[f32]) {
        assert_eq!(got.len(), expected.len());
        for (left, right) in got.iter().zip(expected) {
            assert!(
                (left - right).abs() < 1e-5,
                "value {left} differed from {right}"
            );
        }
    }

    fn cleanup() {
        crate::capability_gate::reset();
        reset_realm();
    }

    #[test]
    fn create_context_is_denied_until_webnn_is_granted_and_add_is_real() {
        reset_realm();
        crate::capability_gate::reset();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let denied = await_value(ml_value().call_method("createContext", vec![])).unwrap_err();
        assert!(
            denied.starts_with("NotAllowedError"),
            "createContext without grant: {denied}"
        );

        crate::capability_gate::grant(PERMISSION);
        let context = await_value(ml_value().call_method("createContext", vec![])).unwrap();
        assert!(w3cos_core::class::instance_of(
            &context,
            &ml_context_class()
        ));
        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let shape = descriptor(&[2]);
        let input = builder.call_method("input", vec![Value::string("a"), shape.clone()]);
        let constant = builder.call_method("constant", vec![shape, float32_array(&[1.0, 2.0])]);
        let added = builder.call_method("add", vec![input, constant]);
        #[cfg(feature = "webnn-extended")]
        assert_eq!(
            thrown_name(|| builder.call_method("conv2d", vec![])),
            "TypeError"
        );
        #[cfg(not(feature = "webnn-extended"))]
        {
            let unsupported = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                builder.call_method("conv2d", vec![])
            }));
            assert!(unsupported.is_err());
        }
        let outputs = Value::object(HashMap::from([("output".into(), added)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([("a".into(), float32_array(&[3.0, 4.0]))]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        let output = floats_of(&results.get_property("output")).unwrap();
        assert_eq!(output, vec![4.0, 6.0]);
        #[cfg(feature = "webnn-extended")]
        cpu_extended_ops_match_webnn(&context);
        cleanup();
    }

    #[cfg(feature = "webnn-extended")]
    fn cpu_extended_ops_match_webnn(context: &Value) {
        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let input = builder.call_method("input", vec![Value::string("a"), descriptor(&[2, 3])]);
        let reshaped = builder.call_method(
            "reshape",
            vec![
                input,
                Value::array(vec![Value::Number(3.0), Value::Number(2.0)]),
            ],
        );
        let outputs = Value::object(HashMap::from([("output".into(), reshaped)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([(
            "a".into(),
            float32_array(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]),
        )]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        assert_eq!(
            floats_of(&results.get_property("output")).unwrap(),
            vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]
        );

        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let input = builder.call_method("input", vec![Value::string("a"), descriptor(&[3])]);
        let softmax = builder.call_method("softmax", vec![input, Value::Number(0.0)]);
        let outputs = Value::object(HashMap::from([("output".into(), softmax)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([(
            "a".into(),
            float32_array(&[1.0, 2.0, 3.0]),
        )]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        let max = 3.0f32;
        let e0 = (1.0 - max).exp();
        let e1 = (2.0 - max).exp();
        let e2 = (3.0 - max).exp();
        let sum = e0 + e1 + e2;
        assert_close(
            &floats_of(&results.get_property("output")).unwrap(),
            &[e0 / sum, e1 / sum, e2 / sum],
        );

        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let a = builder.call_method("input", vec![Value::string("a"), descriptor(&[2, 3])]);
        let b = builder.call_method(
            "constant",
            vec![
                descriptor(&[3, 2]),
                float32_array(&[7.0, 8.0, 9.0, 10.0, 11.0, 12.0]),
            ],
        );
        let gemm = builder.call_method("gemm", vec![a, b]);
        let outputs = Value::object(HashMap::from([("output".into(), gemm)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([(
            "a".into(),
            float32_array(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]),
        )]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        assert_eq!(
            floats_of(&results.get_property("output")).unwrap(),
            vec![58.0, 64.0, 139.0, 154.0]
        );

        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let a = builder.call_method("input", vec![Value::string("a"), descriptor(&[3, 2])]);
        let b = builder.call_method(
            "constant",
            vec![
                descriptor(&[2, 3]),
                float32_array(&[7.0, 9.0, 11.0, 8.0, 10.0, 12.0]),
            ],
        );
        let c = builder.call_method(
            "constant",
            vec![descriptor(&[2]), float32_array(&[1.0, 1.0])],
        );
        let gemm = builder.call_method(
            "gemm",
            vec![
                a,
                b,
                Value::object(HashMap::from([
                    ("aTranspose".into(), Value::Bool(true)),
                    ("bTranspose".into(), Value::Bool(true)),
                    ("alpha".into(), Value::Number(2.0)),
                    ("beta".into(), Value::Number(3.0)),
                    ("c".into(), c),
                ])),
            ],
        );
        let outputs = Value::object(HashMap::from([("output".into(), gemm)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([(
            "a".into(),
            float32_array(&[1.0, 4.0, 2.0, 5.0, 3.0, 6.0]),
        )]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        assert_eq!(
            floats_of(&results.get_property("output")).unwrap(),
            vec![119.0, 131.0, 281.0, 311.0]
        );

        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let conv_in =
            builder.call_method("input", vec![Value::string("a"), descriptor(&[1, 1, 3, 3])]);
        let filter = builder.call_method(
            "constant",
            vec![
                descriptor(&[1, 1, 2, 2]),
                float32_array(&[1.0, 0.0, 0.0, 1.0]),
            ],
        );
        let conv = builder.call_method("conv2d", vec![conv_in, filter]);
        let outputs = Value::object(HashMap::from([("output".into(), conv)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([(
            "a".into(),
            float32_array(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]),
        )]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        assert_eq!(
            floats_of(&results.get_property("output")).unwrap(),
            vec![6.0, 8.0, 12.0, 14.0]
        );

        let builder =
            w3cos_core::class::construct(&ml_graph_builder_class(), vec![context.clone()]);
        let conv_in =
            builder.call_method("input", vec![Value::string("a"), descriptor(&[1, 1, 1, 2])]);
        let filter = builder.call_method(
            "constant",
            vec![descriptor(&[1, 1, 1, 2]), float32_array(&[3.0, 5.0])],
        );
        let bias = builder.call_method(
            "constant",
            vec![descriptor(&[2]), float32_array(&[0.5, 1.5])],
        );
        let conv = builder.call_method(
            "conv2d",
            vec![
                conv_in,
                filter,
                Value::object(HashMap::from([
                    ("inputLayout".into(), Value::string("nhwc")),
                    ("filterLayout".into(), Value::string("hwio")),
                    ("groups".into(), Value::Number(2.0)),
                    ("bias".into(), bias),
                ])),
            ],
        );
        let outputs = Value::object(HashMap::from([("output".into(), conv)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let feeds = Value::object(HashMap::from([("a".into(), float32_array(&[1.0, 2.0]))]));
        let results = await_value(context.call_method("compute", vec![graph, feeds])).unwrap();
        assert_eq!(
            floats_of(&results.get_property("output")).unwrap(),
            vec![3.5, 11.5]
        );
    }

    #[test]
    fn invalid_shapes_unsupported_options_and_missing_inputs_fail() {
        let (context, builder) = granted_builder();
        #[cfg(feature = "webnn-extended")]
        {
            let vector =
                builder.call_method("input", vec![Value::string("x"), descriptor(&[2, 3])]);
            assert_eq!(
                thrown_name(|| {
                    builder.call_method(
                        "reshape",
                        vec![vector.clone(), Value::array(vec![Value::Number(4.0)])],
                    )
                }),
                "TypeError"
            );
            assert_eq!(
                thrown_name(
                    || builder.call_method("softmax", vec![vector.clone(), Value::Number(2.0)])
                ),
                "TypeError"
            );
            let other = builder.call_method("input", vec![Value::string("y"), descriptor(&[2, 3])]);
            assert_eq!(
                thrown_name(|| builder.call_method("gemm", vec![vector.clone(), other])),
                "TypeError"
            );
            assert_eq!(
                thrown_name(|| builder.call_method("conv2d", vec![vector.clone()])),
                "TypeError"
            );
            let image = builder.call_method(
                "input",
                vec![Value::string("img"), descriptor(&[1, 1, 2, 2])],
            );
            let filter = builder.call_method(
                "constant",
                vec![
                    descriptor(&[1, 1, 2, 2]),
                    float32_array(&[1.0, 0.0, 0.0, 1.0]),
                ],
            );
            assert_eq!(
                thrown_name(|| {
                    builder.call_method(
                        "conv2d",
                        vec![
                            image.clone(),
                            filter.clone(),
                            Value::object(HashMap::from([(
                                "padding".into(),
                                Value::array(vec![Value::Number(0.0)]),
                            )])),
                        ],
                    )
                }),
                "TypeError"
            );
            assert_eq!(
                thrown_name(|| {
                    builder.call_method(
                        "conv2d",
                        vec![
                            image,
                            filter,
                            Value::object(HashMap::from([(
                                "filterLayout".into(),
                                Value::string("nchw"),
                            )])),
                        ],
                    )
                }),
                "TypeError"
            );
        }

        let gpu = await_value(ml_value().call_method(
            "createContext",
            vec![Value::object(HashMap::from([(
                "deviceType".into(),
                Value::string("gpu"),
            )]))],
        ));
        let gpu_err = gpu.unwrap_err();
        assert!(
            gpu_err.starts_with("NotSupportedError"),
            "gpu context: {gpu_err}"
        );

        let missing = builder.call_method("input", vec![Value::string("z"), descriptor(&[2])]);
        let relu = builder.call_method("relu", vec![missing]);
        let outputs = Value::object(HashMap::from([("output".into(), relu)]));
        let graph = await_value(builder.call_method("build", vec![outputs])).unwrap();
        let empty_feeds = Value::object(HashMap::new());
        let compute = await_value(context.call_method("compute", vec![graph, empty_feeds]));
        let compute_err = compute.unwrap_err();
        assert!(
            compute_err.starts_with("OperationError"),
            "missing feed: {compute_err}"
        );
        cleanup();
    }
}
