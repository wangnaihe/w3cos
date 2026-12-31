//! JavaScript constructors layered over the existing Canvas 2D engine.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Once;

use w3cos_core::Value;

use crate::canvas2d::PathOp;
use crate::jsdom::realm_function;

const PATH_ID: &str = "__w3cos_path_2d_id";

thread_local! {
    static NEXT_PATH_ID: Cell<u64> = const { Cell::new(1) };
    static PATHS: RefCell<HashMap<u64, Vec<PathOp>>> = RefCell::new(HashMap::new());
    static PATH_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static OFFSCREEN_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CANVAS_GRADIENT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CANVAS_PATTERN_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CANVAS_CONTEXT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static OFFSCREEN_CONTEXT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static IMAGE_BITMAP_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static IMAGE_BITMAP_CONTEXT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CANVAS_CAPTURE_TRACK_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static TEXT_METRICS_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
}

fn illegal_canvas_class(
    slot: &'static std::thread::LocalKey<RefCell<Option<Value>>>,
    name: &'static str,
    methods: &'static [&'static str],
    properties: &'static [&'static str],
) -> Value {
    slot.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, move |_, _| {
            w3cos_core::throw_value(w3cos_core::error_instance(
                "TypeError",
                vec![Value::string(&format!("Illegal constructor: {name}"))],
            ))
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for method in methods {
            prototype.set_property(
                method,
                realm_function(generation, move |_, _| {
                    static WARNING: Once = Once::new();
                    WARNING.call_once(|| {
                        eprintln!(
                            "[w3cos] warning: CanvasRenderingContext2D.{method}() preserves the \
                             browser call shape but requires renderer support for its visual effect"
                        );
                    });
                    Value::Undefined
                }),
            );
        }
        for property in properties {
            prototype.set_property(property, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn path_id(value: &Value) -> Option<u64> {
    let Some(object) = value.as_object() else {
        return None;
    };
    object
        .borrow()
        .get_direct(PATH_ID)
        .as_number()
        .map(|id| id as u64)
}

pub fn path_ops(value: &Value) -> Option<Vec<PathOp>> {
    PATHS.with(|paths| paths.borrow().get(&path_id(value)?).cloned())
}

fn push_path_op(value: &Value, op: PathOp) {
    if let Some(id) = path_id(value) {
        PATHS.with(|paths| paths.borrow_mut().entry(id).or_default().push(op));
    }
}

pub fn image_data_class() -> Value {
    w3cos_core::web::image_data_class()
}

pub fn image_data_value(data: Value, width: u32, height: u32) -> Value {
    w3cos_core::web::image_data_value(data, width, height, "srgb")
}

pub fn canvas_gradient_class() -> Value {
    let generation = crate::jsdom::realm_generation();
    let class = illegal_canvas_class(
        &CANVAS_GRADIENT_CLASS,
        "CanvasGradient",
        &["addColorStop"],
        &[],
    );
    class.get_property("prototype").set_property(
        "addColorStop",
        realm_function(generation, |this, args| {
            let offset = args.first().map(Value::to_number).unwrap_or(f64::NAN);
            if !(0.0..=1.0).contains(&offset) {
                w3cos_core::throw_value(w3cos_core::error_instance(
                    "IndexSizeError",
                    vec![Value::string(
                        "CanvasGradient color-stop offset must be between 0 and 1",
                    )],
                ));
            }
            let color = args.get(1).map(Value::to_js_string).unwrap_or_default();
            let mut stops = this
                .get_property("__w3cos_stops")
                .iter()
                .collect::<Vec<_>>();
            stops.push(Value::object(HashMap::from([
                ("offset".into(), Value::Number(offset)),
                ("color".into(), Value::string(&color)),
            ])));
            w3cos_std::cold_sort::sort_by(&mut stops, |left, right| {
                left.get_property("offset")
                    .to_number()
                    .total_cmp(&right.get_property("offset").to_number())
            });
            this.set_property("__w3cos_stops", Value::array(stops));
            Value::Undefined
        }),
    );
    class
}

pub fn canvas_gradient_value(kind: &str, arguments: &[Value]) -> Value {
    let value = Value::object(HashMap::from([
        ("__w3cos_gradient_kind".into(), Value::string(kind)),
        (
            "__w3cos_gradient_arguments".into(),
            Value::array(arguments.to_vec()),
        ),
        ("__w3cos_stops".into(), Value::array(vec![])),
    ]));
    w3cos_core::class::set_prototype_of(&value, &canvas_gradient_class().get_property("prototype"));
    value
}

pub fn canvas_pattern_class() -> Value {
    let generation = crate::jsdom::realm_generation();
    let class = illegal_canvas_class(
        &CANVAS_PATTERN_CLASS,
        "CanvasPattern",
        &["setTransform"],
        &[],
    );
    class.get_property("prototype").set_property(
        "setTransform",
        realm_function(generation, |this, args| {
            this.set_property(
                "__w3cos_transform",
                args.first().cloned().unwrap_or(Value::Undefined),
            );
            Value::Undefined
        }),
    );
    class
}

pub fn canvas_pattern_value(source: Value, repetition: &str) -> Value {
    let value = Value::object(HashMap::from([
        ("__w3cos_source".into(), source),
        ("__w3cos_repetition".into(), Value::string(repetition)),
    ]));
    w3cos_core::class::set_prototype_of(&value, &canvas_pattern_class().get_property("prototype"));
    value
}

pub fn canvas_rendering_context_2d_class() -> Value {
    illegal_canvas_class(
        &CANVAS_CONTEXT_CLASS,
        "CanvasRenderingContext2D",
        &[
            "arc",
            "arcTo",
            "beginPath",
            "bezierCurveTo",
            "clearRect",
            "clip",
            "closePath",
            "createConicGradient",
            "createImageData",
            "createLinearGradient",
            "createPattern",
            "createRadialGradient",
            "drawFocusIfNeeded",
            "drawImage",
            "ellipse",
            "fill",
            "fillRect",
            "fillText",
            "getContextAttributes",
            "getImageData",
            "getLineDash",
            "getTransform",
            "isContextLost",
            "isPointInPath",
            "isPointInStroke",
            "lineTo",
            "measureText",
            "moveTo",
            "putImageData",
            "quadraticCurveTo",
            "rect",
            "reset",
            "resetTransform",
            "restore",
            "rotate",
            "roundRect",
            "save",
            "scale",
            "setLineDash",
            "setTransform",
            "stroke",
            "strokeRect",
            "strokeText",
            "transform",
            "translate",
        ],
        &[
            "canvas",
            "direction",
            "fillStyle",
            "filter",
            "font",
            "fontKerning",
            "fontStretch",
            "fontVariantCaps",
            "globalAlpha",
            "globalCompositeOperation",
            "imageSmoothingEnabled",
            "imageSmoothingQuality",
            "lang",
            "letterSpacing",
            "lineCap",
            "lineDashOffset",
            "lineJoin",
            "lineWidth",
            "miterLimit",
            "shadowBlur",
            "shadowColor",
            "shadowOffsetX",
            "shadowOffsetY",
            "strokeStyle",
            "textAlign",
            "textBaseline",
            "textRendering",
            "wordSpacing",
        ],
    )
}

pub fn offscreen_canvas_rendering_context_2d_class() -> Value {
    OFFSCREEN_CONTEXT_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let base = canvas_rendering_context_2d_class();
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            w3cos_core::throw_value(w3cos_core::error_instance(
                "TypeError",
                vec![Value::string(
                    "Illegal constructor: OffscreenCanvasRenderingContext2D",
                )],
            ))
        });
        class.set_property("name", Value::string("OffscreenCanvasRenderingContext2D"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        if let Value::Object(object) = base.get_property("prototype") {
            for key in object.borrow().keys() {
                if !matches!(key.as_str(), "constructor" | "drawFocusIfNeeded") {
                    prototype.set_property(&key, Value::Undefined);
                }
            }
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn text_metrics_class() -> Value {
    illegal_canvas_class(
        &TEXT_METRICS_CLASS,
        "TextMetrics",
        &[],
        &[
            "actualBoundingBoxAscent",
            "actualBoundingBoxDescent",
            "actualBoundingBoxLeft",
            "actualBoundingBoxRight",
            "alphabeticBaseline",
            "fontBoundingBoxAscent",
            "fontBoundingBoxDescent",
            "hangingBaseline",
            "ideographicBaseline",
            "width",
        ],
    )
}

pub fn text_metrics_value(properties: HashMap<String, Value>) -> Value {
    let value = Value::object(properties);
    for property in [
        "actualBoundingBoxAscent",
        "actualBoundingBoxDescent",
        "actualBoundingBoxLeft",
        "actualBoundingBoxRight",
        "alphabeticBaseline",
        "fontBoundingBoxAscent",
        "fontBoundingBoxDescent",
        "hangingBaseline",
        "ideographicBaseline",
        "width",
    ] {
        if value.get_property(property).is_undefined() {
            value.set_property(property, Value::Number(0.0));
        }
    }
    w3cos_core::class::set_prototype_of(&value, &text_metrics_class().get_property("prototype"));
    value
}

pub fn image_bitmap_class() -> Value {
    let generation = crate::jsdom::realm_generation();
    let class = illegal_canvas_class(
        &IMAGE_BITMAP_CLASS,
        "ImageBitmap",
        &["close"],
        &["height", "width"],
    );
    class.get_property("prototype").set_property(
        "close",
        realm_function(generation, |this, _| {
            this.set_property("__w3cos_closed", Value::Bool(true));
            Value::Undefined
        }),
    );
    class
}

pub fn image_bitmap_value(width: u32, height: u32, canvas: Option<Value>) -> Value {
    let value = Value::object(HashMap::from([
        ("width".into(), Value::Number(width as f64)),
        ("height".into(), Value::Number(height as f64)),
        ("__w3cos_closed".into(), Value::Bool(false)),
    ]));
    if let Some(canvas) = canvas {
        value.set_property("__w3cos_canvas", canvas);
    }
    w3cos_core::class::set_prototype_of(&value, &image_bitmap_class().get_property("prototype"));
    value
}

pub fn image_bitmap_rendering_context_class() -> Value {
    illegal_canvas_class(
        &IMAGE_BITMAP_CONTEXT_CLASS,
        "ImageBitmapRenderingContext",
        &["transferFromImageBitmap"],
        &["canvas"],
    )
}

pub fn image_bitmap_rendering_context_value(canvas: Value) -> Value {
    let generation = crate::jsdom::realm_generation();
    let value = Value::object(HashMap::from([("canvas".into(), canvas.clone())]));
    value.set_property(
        "transferFromImageBitmap",
        realm_function(generation, move |_, args| {
            let bitmap = args.first().cloned().unwrap_or(Value::Null);
            let context = canvas.call_method("getContext", vec![Value::string("2d")]);
            if bitmap.is_null() {
                context.call_method(
                    "clearRect",
                    vec![
                        Value::Number(0.0),
                        Value::Number(0.0),
                        canvas.get_property("width"),
                        canvas.get_property("height"),
                    ],
                );
            } else {
                context.call_method(
                    "drawImage",
                    vec![bitmap.clone(), Value::Number(0.0), Value::Number(0.0)],
                );
                bitmap.call_method("close", vec![]);
            }
            Value::Undefined
        }),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &image_bitmap_rendering_context_class().get_property("prototype"),
    );
    value
}

pub fn canvas_capture_media_stream_track_class() -> Value {
    let class = illegal_canvas_class(
        &CANVAS_CAPTURE_TRACK_CLASS,
        "CanvasCaptureMediaStreamTrack",
        &["requestFrame"],
        &["canvas"],
    );
    w3cos_core::class::set_prototype_of(
        &class.get_property("prototype"),
        &crate::media_devices_web::media_stream_track_class().get_property("prototype"),
    );
    class
}

pub fn canvas_capture_media_stream_track_value(canvas: Value) -> Value {
    let generation = crate::jsdom::realm_generation();
    let value = crate::media_devices_web::track_value("video", "Canvas");
    value.set_property("canvas", canvas);
    value.set_property(
        "requestFrame",
        realm_function(generation, |_, _| {
            static WARNING: Once = Once::new();
            WARNING.call_once(|| {
                eprintln!(
                    "[w3cos] warning: CanvasCaptureMediaStreamTrack.requestFrame() preserves \
                     capture scheduling semantics, but encoded-frame delivery requires a media \
                     host adapter"
                );
            });
            Value::Undefined
        }),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &canvas_capture_media_stream_track_class().get_property("prototype"),
    );
    value
}

pub fn path_2d_class() -> Value {
    PATH_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, move |_, args| {
            let id = NEXT_PATH_ID.with(|next| {
                let id = next.get();
                next.set(id + 1);
                id
            });
            let initial = args.first().and_then(path_ops).unwrap_or_default();
            PATHS.with(|paths| paths.borrow_mut().insert(id, initial));
            let value = Value::object(HashMap::from([(
                PATH_ID.to_string(),
                Value::Number(id as f64),
            )]));
            w3cos_core::class::set_prototype_of(&value, &path_2d_class().get_property("prototype"));
            for name in [
                "moveTo",
                "lineTo",
                "rect",
                "arc",
                "quadraticCurveTo",
                "bezierCurveTo",
            ] {
                value.set_property(
                    name,
                    realm_function(generation, move |this, args| {
                        let n = |index: usize| {
                            args.get(index).map(Value::to_number).unwrap_or(0.0) as f32
                        };
                        let op = match name {
                            "moveTo" => PathOp::MoveTo(n(0), n(1)),
                            "lineTo" => PathOp::LineTo(n(0), n(1)),
                            "rect" => PathOp::Rect(n(0), n(1), n(2), n(3)),
                            "arc" => PathOp::Arc(
                                n(0),
                                n(1),
                                n(2),
                                n(3),
                                n(4),
                                args.get(5).map(Value::to_bool).unwrap_or(false),
                            ),
                            "quadraticCurveTo" => PathOp::QuadraticCurveTo(n(0), n(1), n(2), n(3)),
                            _ => PathOp::BezierCurveTo(n(0), n(1), n(2), n(3), n(4), n(5)),
                        };
                        push_path_op(&this, op);
                        Value::Undefined
                    }),
                );
            }
            value.set_property(
                "closePath",
                realm_function(generation, |this, _| {
                    push_path_op(&this, PathOp::ClosePath);
                    Value::Undefined
                }),
            );
            value.set_property(
                "addPath",
                realm_function(generation, |this, args| {
                    if let Some(ops) = args.first().and_then(path_ops) {
                        for op in ops {
                            push_path_op(&this, op);
                        }
                    }
                    Value::Undefined
                }),
            );
            value
        });
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "addPath",
            "arc",
            "arcTo",
            "bezierCurveTo",
            "closePath",
            "ellipse",
            "lineTo",
            "moveTo",
            "quadraticCurveTo",
            "rect",
            "roundRect",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn offscreen_canvas_class() -> Value {
    OFFSCREEN_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, move |_, args| {
            let width = args.first().map(Value::to_u32).unwrap_or(0);
            let height = args.get(1).map(Value::to_u32).unwrap_or(0);
            let canvas = crate::jsdom::document_value()
                .call_method("createElement", vec![Value::string("canvas")]);
            canvas.set_property("width", Value::Number(width as f64));
            canvas.set_property("height", Value::Number(height as f64));
            let value = Value::object(HashMap::from([
                ("width".to_string(), Value::Number(width as f64)),
                ("height".to_string(), Value::Number(height as f64)),
                ("__w3cos_canvas".to_string(), canvas.clone()),
            ]));
            let context_canvas = canvas.clone();
            let offscreen = value.clone();
            value.set_property(
                "getContext",
                realm_function(generation, move |_, args| {
                    let context = context_canvas.call_method(
                        "getContext",
                        vec![args.first().cloned().unwrap_or_default()],
                    );
                    if args.first().map(Value::to_js_string).as_deref() == Some("2d") {
                        context.set_property("canvas", offscreen.clone());
                        w3cos_core::class::set_prototype_of(
                            &context,
                            &offscreen_canvas_rendering_context_2d_class()
                                .get_property("prototype"),
                        );
                    }
                    context
                }),
            );
            value.set_property(
                "transferToImageBitmap",
                realm_function(generation, move |_, _| {
                    image_bitmap_value(width, height, Some(canvas.clone()))
                }),
            );
            value.set_property(
                "convertToBlob",
                realm_function(generation, move |this, args| convert_to_blob(&this, &args)),
            );
            w3cos_core::class::set_prototype_of(
                &value,
                &offscreen_canvas_class().get_property("prototype"),
            );
            value
        });
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "convertToBlob",
            "getContext",
            "height",
            "oncontextlost",
            "oncontextrestored",
            "transferToImageBitmap",
            "width",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn encode_quality(value: &Value) -> Option<f64> {
    if !value.is_number() {
        return None;
    }
    let quality = value.to_number();
    quality.is_finite().then_some(quality)
}

fn blob_from_encoded(encoded: &crate::canvas_encode::EncodedImage) -> Value {
    let buffer = w3cos_core::binary::array_buffer_value(encoded.bytes.clone());
    let view = w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Uint8Array"),
        vec![buffer],
    );
    w3cos_core::class::construct(
        &crate::files::blob_class(),
        vec![
            Value::array(vec![view]),
            Value::object(HashMap::from([(
                "type".to_string(),
                Value::string(&encoded.mime),
            )])),
        ],
    )
}

fn data_url_from_encoded(encoded: &crate::canvas_encode::EncodedImage) -> String {
    let binary = encoded
        .bytes
        .iter()
        .map(|byte| char::from(*byte))
        .collect::<String>();
    let encoded_bytes = w3cos_core::web::btoa(vec![Value::string(&binary)]).to_js_string();
    format!("data:{};base64,{encoded_bytes}", encoded.mime)
}

fn canvas_encode_args(
    canvas: &Value,
    type_name: &str,
    quality: Option<f64>,
) -> Result<crate::canvas_encode::EncodedImage, String> {
    let (width, height, rgba) =
        crate::jsdom::canvas_bitmap_rgba(canvas).unwrap_or((0, 0, Vec::new()));
    crate::canvas_encode::encode_canvas_pixels(width, height, &rgba, type_name, quality)
}

fn canvas_size(canvas: &Value) -> (u32, u32) {
    crate::jsdom::canvas_bitmap_rgba(canvas)
        .map(|(width, height, _)| (width, height))
        .unwrap_or_else(|| {
            (
                canvas.get_property("width").to_u32(),
                canvas.get_property("height").to_u32(),
            )
        })
}

pub(crate) fn canvas_to_data_url(canvas: &Value, args: &[Value]) -> Value {
    let (width, height) = canvas_size(canvas);
    if width == 0 || height == 0 {
        return Value::string("data:,");
    }
    let type_name = args.first().map(Value::to_js_string).unwrap_or_default();
    let quality = args.get(1).and_then(encode_quality);
    match canvas_encode_args(canvas, &type_name, quality) {
        Ok(encoded) => Value::string(&data_url_from_encoded(&encoded)),
        Err(_) => Value::string("data:,"),
    }
}

pub(crate) fn canvas_to_blob(canvas: &Value, args: &[Value]) -> Value {
    let callback = args.first().cloned().unwrap_or(Value::Undefined);
    if !callback.is_function() {
        w3cos_core::throw_value(w3cos_core::error_instance(
            "TypeError",
            vec![Value::string(
                "HTMLCanvasElement.toBlob requires a callback",
            )],
        ));
    }
    let (width, height) = canvas_size(canvas);
    let blob = if width == 0 || height == 0 {
        Value::Null
    } else {
        let type_name = args.get(1).map(Value::to_js_string).unwrap_or_default();
        let quality = args.get(2).and_then(encode_quality);
        match canvas_encode_args(canvas, &type_name, quality) {
            Ok(encoded) => blob_from_encoded(&encoded),
            Err(_) => Value::Null,
        }
    };
    crate::jsdom::queue_microtask_value(Value::function(move |_, _| {
        callback.call(Value::Undefined, vec![blob.clone()]);
        Value::Undefined
    }));
    Value::Undefined
}

fn convert_to_blob(canvas: &Value, args: &[Value]) -> Value {
    let (width, height) = canvas_size(canvas);
    if width == 0 || height == 0 {
        return w3cos_core::promise::reject(vec![w3cos_core::web::dom_exception_instance(
            "OffscreenCanvas.convertToBlob() cannot encode a zero-sized canvas",
            "IndexSizeError",
        )]);
    }
    let options = args.first().cloned().unwrap_or_default();
    let type_name = if options.get_property("type").is_undefined() {
        String::new()
    } else {
        options.get_property("type").to_js_string()
    };
    let quality = encode_quality(&options.get_property("quality"));
    match canvas_encode_args(canvas, &type_name, quality) {
        Ok(encoded) => w3cos_core::promise::resolve(vec![blob_from_encoded(&encoded)]),
        Err(message) => w3cos_core::promise::reject(vec![w3cos_core::web::dom_exception_instance(
            &message,
            "EncodingError",
        )]),
    }
}

pub fn reset_realm() {
    PATHS.with(|paths| paths.borrow_mut().clear());
    NEXT_PATH_ID.with(|next| next.set(1));
    for slot in [
        &PATH_CLASS,
        &OFFSCREEN_CLASS,
        &CANVAS_GRADIENT_CLASS,
        &CANVAS_PATTERN_CLASS,
        &CANVAS_CONTEXT_CLASS,
        &OFFSCREEN_CONTEXT_CLASS,
        &IMAGE_BITMAP_CLASS,
        &IMAGE_BITMAP_CONTEXT_CLASS,
        &CANVAS_CAPTURE_TRACK_CLASS,
        &TEXT_METRICS_CLASS,
    ] {
        slot.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_objects_and_path_storage_are_realm_owned() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let old_path_class = path_2d_class();
        let old_offscreen_class = offscreen_canvas_class();
        let old_gradient_class = canvas_gradient_class();
        let old_pattern_class = canvas_pattern_class();
        let old_bitmap_class = image_bitmap_class();
        let path = w3cos_core::class::construct(&old_path_class, vec![]);
        path.call_method("moveTo", vec![Value::Number(1.0), Value::Number(2.0)]);
        assert_eq!(path_ops(&path).unwrap().len(), 1);
        let gradient = canvas_gradient_value("linear", &[]);
        gradient.call_method(
            "addColorStop",
            vec![Value::Number(0.5), Value::string("red")],
        );
        let offscreen = w3cos_core::class::construct(
            &old_offscreen_class,
            vec![Value::Number(32.0), Value::Number(16.0)],
        );

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        assert!(!old_path_class.strict_eq(&path_2d_class()));
        assert!(!old_offscreen_class.strict_eq(&offscreen_canvas_class()));
        assert!(!old_gradient_class.strict_eq(&canvas_gradient_class()));
        assert!(!old_pattern_class.strict_eq(&canvas_pattern_class()));
        assert!(!old_bitmap_class.strict_eq(&image_bitmap_class()));
        assert!(old_path_class.call(Value::Undefined, vec![]).is_undefined());
        assert!(
            old_offscreen_class
                .call(Value::Undefined, vec![])
                .is_undefined()
        );
        assert!(
            path.call_method("lineTo", vec![Value::Number(3.0), Value::Number(4.0)])
                .is_undefined()
        );
        assert!(path_ops(&path).is_none());
        assert!(
            gradient
                .call_method(
                    "addColorStop",
                    vec![Value::Number(1.0), Value::string("blue")]
                )
                .is_undefined()
        );
        assert!(gradient.get_property("__w3cos_stops").is_undefined());
        assert!(
            offscreen
                .call_method("getContext", vec![Value::string("2d")])
                .is_undefined()
        );
        let current_path = w3cos_core::class::construct(&path_2d_class(), vec![]);
        current_path.call_method("moveTo", vec![Value::Number(5.0), Value::Number(6.0)]);
        assert_eq!(path_ops(&current_path).unwrap().len(), 1);
        reset_realm();
    }

    fn settle(promise: Value) -> (bool, Value) {
        let result = std::rc::Rc::new(std::cell::RefCell::new((false, Value::Undefined)));
        let fulfilled = std::rc::Rc::clone(&result);
        let rejected = std::rc::Rc::clone(&result);
        promise.call_method(
            "then",
            vec![
                Value::function(move |_, args| {
                    *fulfilled.borrow_mut() = (true, args.first().cloned().unwrap_or_default());
                    Value::Undefined
                }),
                Value::function(move |_, args| {
                    *rejected.borrow_mut() = (false, args.first().cloned().unwrap_or_default());
                    Value::Undefined
                }),
            ],
        );
        crate::jsdom::drain_microtasks();
        result.borrow().clone()
    }

    #[test]
    fn convert_to_blob_encodes_png_and_rejects_zero_size() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let canvas = w3cos_core::class::construct(
            &offscreen_canvas_class(),
            vec![Value::Number(1.0), Value::Number(1.0)],
        );
        let context = canvas.call_method("getContext", vec![Value::string("2d")]);
        context.set_property("fillStyle", Value::string("#00ff00"));
        context.call_method(
            "fillRect",
            vec![
                Value::Number(0.0),
                Value::Number(0.0),
                Value::Number(1.0),
                Value::Number(1.0),
            ],
        );
        let (ok, blob) = settle(canvas.call_method("convertToBlob", vec![]));
        assert!(ok);
        assert_eq!(blob.get_property("type").to_js_string(), "image/png");
        let bytes = crate::files::blob_bytes(&blob).expect("png bytes");
        assert_eq!(&bytes[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        #[cfg(feature = "image-png")]
        {
            let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(decoded.get_pixel(0, 0).0, [0, 255, 0, 255]);
        }

        let empty = w3cos_core::class::construct(
            &offscreen_canvas_class(),
            vec![Value::Number(0.0), Value::Number(1.0)],
        );
        let (ok, reason) = settle(empty.call_method("convertToBlob", vec![]));
        assert!(!ok);
        assert_eq!(reason.get_property("name").to_js_string(), "IndexSizeError");
        reset_realm();
    }
}
