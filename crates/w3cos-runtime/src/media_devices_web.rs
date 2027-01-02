//! Browser-shaped MediaDevices, MediaStream, and MediaStreamTrack facades.
//!
//! Native hosts register devices through [`set_devices`]. When the host has
//! registered no `videoinput`, cameras come from [`crate::camera`]: Linux
//! V4L2, plus macOS AVFoundation and Windows Media Foundation when
//! `web-media-advanced` is enabled. `enumerateDevices()` lists `videoinput`
//! (one anonymous entry until the `camera` capability is granted, then labels
//! and hashed ids). `getUserMedia({video})` opens a live track on a capture
//! thread. Frames feed `getSettings()`, `ImageCapture`, and
//! `MediaStreamTrackProcessor`. When the host has registered no `audioinput`,
//! microphones come from [`crate::audio_input`] (cpal on desktop):
//! `enumerateDevices()` hides labels until the `microphone` capability is
//! granted, and `getUserMedia({audio})` opens a live input stream whose PCM
//! feeds `MediaStreamAudioSourceNode` and `MediaStreamTrackProcessor` /
//! `AudioData`. When the host has registered no
//! `audiooutput`, speakers come from [`crate::audio_device`]: labels stay empty
//! until `speaker-selection` or `microphone` is granted, and
//! `AudioContext.setSinkId` uses the hashed ids. `devicechange` fires when
//! that host set actually changes. `<video>.srcObject` paints live camera
//! frames from the capture path. `<audio>.srcObject` plays live PCM from a
//! desktop microphone or `MediaStreamAudioDestinationNode` through the
//! existing speaker output path. The facade remains standards-shaped when no
//! adapter is present by rejecting `getUserMedia` with a named DOM-style
//! error.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use w3cos_core::Value;

use crate::jsdom::{
    WeakRealmObject, realm_function, register_weak_realm_object, upgrade_realm_object,
};

const DEVICECHANGE_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaDevice {
    pub device_id: String,
    pub kind: String,
    pub label: String,
    pub group_id: String,
}

struct TrackProcessorState {
    controller: RefCell<Value>,
    total_frames: Cell<u64>,
    discarded_frames: Cell<u64>,
}

#[derive(Default)]
struct TrackGeneratorState {
    processors: Vec<Rc<TrackProcessorState>>,
}

struct CapturedFrame {
    width: u32,
    height: u32,
    png: Vec<u8>,
}

#[derive(Clone)]
struct VideoPreview {
    node: u32,
    track_id: String,
    last_timestamp: f64,
}

struct AudioPreview {
    node: u32,
    track_id: String,
    cursor: Option<u64>,
    queued: Vec<f32>,
    channels: u16,
    sample_rate: u32,
    /// Owns the cpal output stream while the element is attached.
    #[allow(dead_code)]
    live: Option<crate::audio_device::LiveOutput>,
}

thread_local! {
    static CAPTURED_FRAMES: RefCell<HashMap<String, CapturedFrame>> = RefCell::new(HashMap::new());
    static DEVICES: RefCell<Vec<MediaDevice>> = const { RefCell::new(Vec::new()) };
    static PERMISSION_DENIED: Cell<bool> = const { Cell::new(false) };
    static NEXT_TRACK_ID: Cell<u64> = const { Cell::new(1) };
    static MEDIA_STREAM_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static MEDIA_STREAM_TRACK_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static MEDIA_DEVICE_INFO_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static INPUT_DEVICE_INFO_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static MEDIA_DEVICES_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static OVERCONSTRAINED_ERROR_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static MEDIA_STREAM_TRACK_GENERATOR_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static MEDIA_STREAM_TRACK_PROCESSOR_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static MEDIA_STATS_CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    static TRACK_GENERATORS: RefCell<HashMap<String, Rc<RefCell<TrackGeneratorState>>>> =
        RefCell::new(HashMap::new());
    static MEDIA_DEVICE_TARGETS: RefCell<Vec<WeakRealmObject>> = const { RefCell::new(Vec::new()) };
    static DEVICE_FINGERPRINT: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    static LAST_DEVICECHANGE: Cell<Option<Instant>> = const { Cell::new(None) };
    static VIDEO_PREVIEWS: RefCell<Vec<VideoPreview>> = const { RefCell::new(Vec::new()) };
    static AUDIO_PREVIEWS: RefCell<Vec<AudioPreview>> = const { RefCell::new(Vec::new()) };
}

fn realm_media_function(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    realm_function(crate::jsdom::realm_generation(), f)
}

fn media_stats_members(name: &str) -> &'static [&'static str] {
    match name {
        "MediaStreamTrackAudioStats" => &[
            "averageLatency",
            "deliveredFrames",
            "deliveredFramesDuration",
            "latency",
            "maximumLatency",
            "minimumLatency",
            "resetLatency",
            "totalFrames",
            "totalFramesDuration",
        ],
        "MediaStreamTrackVideoStats" => &["deliveredFrames", "discardedFrames", "totalFrames"],
        "AudioPlaybackStats" => &[
            "averageLatency",
            "maximumLatency",
            "minimumLatency",
            "resetLatency",
            "totalDuration",
            "underrunDuration",
            "underrunEvents",
        ],
        _ => &[],
    }
}

pub fn media_stats_class(name: &str) -> Value {
    MEDIA_STATS_CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let Some(name) = [
            "AudioPlaybackStats",
            "MediaStreamTrackAudioStats",
            "MediaStreamTrackVideoStats",
        ]
        .into_iter()
        .find(|candidate| candidate == &name) else {
            return Value::Undefined;
        };
        let class = realm_media_function(move |_, _| {
            w3cos_core::throw_value(named_error(
                "TypeError",
                &format!("Illegal constructor: {name}"),
            ))
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in media_stats_members(name) {
            prototype.set_property(member, Value::Undefined);
        }
        prototype.set_property("toJSON", Value::Undefined);
        class.set_property("prototype", prototype);
        classes.borrow_mut().insert(name.to_string(), class.clone());
        class
    })
}

pub fn media_stats_value(name: &str) -> Value {
    let stats = Value::object(
        media_stats_members(name)
            .iter()
            .filter(|member| **member != "resetLatency")
            .map(|member| ((*member).to_string(), Value::Number(0.0)))
            .collect(),
    );
    if media_stats_members(name).contains(&"resetLatency") {
        stats.set_property(
            "resetLatency",
            realm_media_function(|this, _| {
                for member in [
                    "averageLatency",
                    "latency",
                    "maximumLatency",
                    "minimumLatency",
                ] {
                    if !this.get_property(member).is_undefined() {
                        this.set_property(member, Value::Number(0.0));
                    }
                }
                Value::Undefined
            }),
        );
    }
    let stats_for_json = stats.clone();
    let class_name = name.to_string();
    stats.set_property(
        "toJSON",
        realm_media_function(move |_, _| {
            Value::object(
                media_stats_members(&class_name)
                    .iter()
                    .filter(|member| **member != "resetLatency")
                    .map(|member| ((*member).to_string(), stats_for_json.get_property(member)))
                    .collect(),
            )
        }),
    );
    w3cos_core::class::set_prototype_of(&stats, &media_stats_class(name).get_property("prototype"));
    stats
}

fn named_error(name: &str, message: &str) -> Value {
    let error = w3cos_core::class::construct(
        &crate::unsupported::dom_exception_class(),
        vec![Value::string(message), Value::string(name)],
    );
    error.set_property("code", Value::Number(0.0));
    error
}

pub fn overconstrained_error_class() -> Value {
    OVERCONSTRAINED_ERROR_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|this, args| {
            let constraint = args.first().map(Value::to_js_string).unwrap_or_default();
            let message = args.get(1).map(Value::to_js_string).unwrap_or_default();
            crate::unsupported::dom_exception_class().call(
                this.clone(),
                vec![
                    Value::string(&message),
                    Value::string("OverconstrainedError"),
                ],
            );
            this.set_property("constraint", Value::string(&constraint));
            Value::Undefined
        });
        class.set_property("name", Value::string("OverconstrainedError"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property("constraint", Value::Undefined);
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::unsupported::dom_exception_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn overconstrained_error(constraint: &str, message: &str) -> Value {
    w3cos_core::class::construct(
        &overconstrained_error_class(),
        vec![Value::string(constraint), Value::string(message)],
    )
}

fn simple_class(
    slot: &'static std::thread::LocalKey<RefCell<Option<Value>>>,
    name: &'static str,
) -> Value {
    slot.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, _| Value::Undefined);
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn media_devices_class() -> Value {
    MEDIA_DEVICES_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, _| {
            w3cos_core::throw_value(named_error(
                "TypeError",
                "Illegal constructor: MediaDevices",
            ))
        });
        class.set_property("name", Value::string("MediaDevices"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for property in [
            "enumerateDevices",
            "getDisplayMedia",
            "getSupportedConstraints",
            "getUserMedia",
            "ondevicechange",
            "setCaptureHandleConfig",
        ] {
            prototype.set_property(property, Value::Undefined);
        }
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_target_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn media_stream_track_class() -> Value {
    let class = simple_class(&MEDIA_STREAM_TRACK_CLASS, "MediaStreamTrack");
    for member in [
        "applyConstraints",
        "clone",
        "contentHint",
        "enabled",
        "getCapabilities",
        "getCaptureHandle",
        "getConstraints",
        "getSettings",
        "id",
        "kind",
        "label",
        "muted",
        "oncapturehandlechange",
        "onended",
        "onmute",
        "onunmute",
        "readyState",
        "stats",
        "stop",
    ] {
        class
            .get_property("prototype")
            .set_property(member, Value::Undefined);
    }
    class
}

fn media_stream_track_generator_value(options: Value) -> Value {
    let kind = options.get_property("kind").to_js_string();
    if !matches!(kind.as_str(), "audio" | "video") {
        w3cos_core::throw_value(named_error(
            "TypeError",
            "MediaStreamTrackGenerator kind must be 'audio' or 'video'",
        ));
    }
    let track = track_value(&kind, "MediaStreamTrackGenerator");
    let id = track.get_property("id").to_js_string();
    let state = Rc::new(RefCell::new(TrackGeneratorState::default()));
    TRACK_GENERATORS.with(|generators| {
        generators.borrow_mut().insert(id, Rc::clone(&state));
    });
    let write_state = Rc::clone(&state);
    let write_stats = track.get_property("stats");
    let write_kind = kind;
    let sink = Value::object(HashMap::from([(
        "write".into(),
        realm_media_function(move |_, args| {
            let frame = args.first().cloned().unwrap_or(Value::Undefined);
            let expected = if write_kind == "audio" {
                crate::webcodecs_web::class_for("AudioData")
            } else {
                crate::webcodecs_web::class_for("VideoFrame")
            };
            if !w3cos_core::class::instance_of(&frame, &expected) {
                w3cos_core::throw_value(named_error(
                    "TypeError",
                    if write_kind == "audio" {
                        "Audio track generators accept AudioData"
                    } else {
                        "Video track generators accept VideoFrame"
                    },
                ));
            }
            for member in ["totalFrames", "deliveredFrames"] {
                write_stats.set_property(
                    member,
                    Value::Number(write_stats.get_property(member).to_number() + 1.0),
                );
            }
            if write_kind == "audio" {
                let duration = frame.get_property("duration").to_number() / 1_000_000.0;
                for member in ["totalFramesDuration", "deliveredFramesDuration"] {
                    write_stats.set_property(
                        member,
                        Value::Number(write_stats.get_property(member).to_number() + duration),
                    );
                }
            }
            for processor in &write_state.borrow().processors {
                let controller = processor.controller.borrow().clone();
                if controller.is_undefined() {
                    processor
                        .discarded_frames
                        .set(processor.discarded_frames.get().saturating_add(1));
                } else {
                    controller.call_method("enqueue", vec![frame.clone()]);
                    processor
                        .total_frames
                        .set(processor.total_frames.get().saturating_add(1));
                }
            }
            Value::Undefined
        }),
    )]));
    track.set_property(
        "writable",
        w3cos_core::class::construct(&crate::streams_web::writable_stream_class(), vec![sink]),
    );
    w3cos_core::class::set_prototype_of(
        &track,
        &media_stream_track_generator_class().get_property("prototype"),
    );
    track
}

pub fn media_stream_track_generator_class() -> Value {
    MEDIA_STREAM_TRACK_GENERATOR_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, args| {
            media_stream_track_generator_value(args.first().cloned().unwrap_or(Value::Undefined))
        });
        class.set_property("name", Value::string("MediaStreamTrackGenerator"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property("writable", Value::Undefined);
        w3cos_core::class::set_prototype_of(
            &prototype,
            &media_stream_track_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn media_stream_track_processor_value(options: Value) -> Value {
    let track = options.get_property("track");
    if !w3cos_core::class::instance_of(&track, &media_stream_track_class()) {
        w3cos_core::throw_value(named_error(
            "TypeError",
            "MediaStreamTrackProcessor requires a MediaStreamTrack",
        ));
    }
    let state = Rc::new(TrackProcessorState {
        controller: RefCell::new(Value::Undefined),
        total_frames: Cell::new(0),
        discarded_frames: Cell::new(0),
    });
    let start_state = Rc::clone(&state);
    let source = Value::object(HashMap::from([(
        "start".into(),
        realm_media_function(move |_, args| {
            *start_state.controller.borrow_mut() =
                args.first().cloned().unwrap_or(Value::Undefined);
            Value::Undefined
        }),
    )]));
    let id = track.get_property("id").to_js_string();
    let camera_track = crate::camera::has_track(&id);
    let audio_track = crate::audio_input::has_track(&id);
    if camera_track {
        let pull_id = id.clone();
        let pull_state = Rc::clone(&state);
        source.set_property(
            "pull",
            realm_media_function(move |_, args| {
                let controller = args.first().cloned().unwrap_or(Value::Undefined);
                for frame in crate::camera::drain_frames(&pull_id) {
                    if controller.is_undefined() {
                        pull_state
                            .discarded_frames
                            .set(pull_state.discarded_frames.get().saturating_add(1));
                        continue;
                    }
                    controller.call_method("enqueue", vec![video_frame_from_camera(&frame)]);
                    pull_state
                        .total_frames
                        .set(pull_state.total_frames.get().saturating_add(1));
                }
                Value::Undefined
            }),
        );
    } else if audio_track {
        let pull_id = id.clone();
        let pull_state = Rc::clone(&state);
        let cursor = Rc::new(Cell::new(None::<u64>));
        source.set_property(
            "pull",
            realm_media_function(move |_, args| {
                let controller = args.first().cloned().unwrap_or(Value::Undefined);
                let mut pos = cursor.get();
                let frame = crate::audio_input::drain_pcm(&pull_id, &mut pos);
                cursor.set(pos);
                if let Some(frame) = frame {
                    if controller.is_undefined() {
                        pull_state
                            .discarded_frames
                            .set(pull_state.discarded_frames.get().saturating_add(1));
                    } else {
                        controller.call_method("enqueue", vec![audio_data_from_pcm(&frame)]);
                        pull_state
                            .total_frames
                            .set(pull_state.total_frames.get().saturating_add(1));
                    }
                }
                Value::Undefined
            }),
        );
    }
    let readable =
        w3cos_core::class::construct(&crate::streams_web::readable_stream_class(), vec![source]);
    let registered = TRACK_GENERATORS.with(|generators| {
        let generator = generators.borrow().get(&id).cloned();
        if let Some(generator) = generator {
            generator.borrow_mut().processors.push(Rc::clone(&state));
            true
        } else {
            false
        }
    });
    if !registered && !camera_track && !audio_track {
        static WARNING: Once = Once::new();
        WARNING.call_once(|| {
            eprintln!(
                "[w3cos] warning: MediaStreamTrackProcessor exposes an empty readable stream for \
                 host capture tracks until a native decoded-frame or PCM adapter is connected"
            );
        });
    }
    let total_state = Rc::clone(&state);
    let discarded_state = Rc::clone(&state);
    let processor = Value::object(HashMap::from([
        ("readable".into(), readable),
        (
            "__w3cos_getter_totalFrames".into(),
            realm_media_function(move |_, _| Value::Number(total_state.total_frames.get() as f64)),
        ),
        (
            "__w3cos_getter_discardedFrames".into(),
            realm_media_function(move |_, _| {
                Value::Number(discarded_state.discarded_frames.get() as f64)
            }),
        ),
    ]));
    w3cos_core::class::set_prototype_of(
        &processor,
        &media_stream_track_processor_class().get_property("prototype"),
    );
    processor
}

pub fn media_stream_track_processor_class() -> Value {
    MEDIA_STREAM_TRACK_PROCESSOR_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, args| {
            media_stream_track_processor_value(args.first().cloned().unwrap_or(Value::Undefined))
        });
        class.set_property("name", Value::string("MediaStreamTrackProcessor"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in ["discardedFrames", "readable", "totalFrames"] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn media_device_info_class() -> Value {
    MEDIA_DEVICE_INFO_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, _| {
            w3cos_core::throw_value(named_error(
                "TypeError",
                "Illegal constructor: MediaDeviceInfo",
            ))
        });
        class.set_property("name", Value::string("MediaDeviceInfo"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for property in ["deviceId", "groupId", "kind", "label"] {
            prototype.set_property(property, Value::Undefined);
        }
        prototype.set_property(
            "toJSON",
            realm_media_function(|this, _| {
                Value::object(HashMap::from([
                    ("deviceId".to_string(), this.get_property("deviceId")),
                    ("kind".to_string(), this.get_property("kind")),
                    ("label".to_string(), this.get_property("label")),
                    ("groupId".to_string(), this.get_property("groupId")),
                ]))
            }),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn input_device_info_class() -> Value {
    INPUT_DEVICE_INFO_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, _| {
            w3cos_core::throw_value(named_error(
                "TypeError",
                "Illegal constructor: InputDeviceInfo",
            ))
        });
        class.set_property("name", Value::string("InputDeviceInfo"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        prototype.set_property(
            "getCapabilities",
            realm_media_function(|_, _| Value::object(HashMap::new())),
        );
        w3cos_core::class::set_prototype_of(
            &prototype,
            &media_device_info_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn store_capture_frame(id: &str, width: u32, height: u32, png: Vec<u8>) {
    CAPTURED_FRAMES.with(|frames| {
        frames
            .borrow_mut()
            .insert(id.to_string(), CapturedFrame { width, height, png });
    });
}

/// Opaque, stable `deviceId`/`groupId` derived from a host key.
pub(crate) fn opaque_id(key: &str) -> String {
    ring::digest::digest(
        &ring::digest::SHA256,
        format!("w3cos-media:{key}").as_bytes(),
    )
    .as_ref()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect()
}

/// Platform cameras, used only when the host registered no `videoinput`.
fn platform_cameras() -> Vec<(MediaDevice, crate::camera::CameraDevice)> {
    let host_has_video = DEVICES.with(|devices| {
        devices
            .borrow()
            .iter()
            .any(|device| device.kind == "videoinput")
    });
    if host_has_video {
        return Vec::new();
    }
    crate::camera::list_devices()
        .into_iter()
        .map(|camera| {
            (
                MediaDevice {
                    device_id: opaque_id(&camera.device_key),
                    kind: "videoinput".into(),
                    label: camera.label.clone(),
                    group_id: opaque_id(&camera.group_key),
                },
                camera,
            )
        })
        .collect()
}

pub(crate) fn captured_frame(id: &str) -> Option<(u32, u32, Vec<u8>)> {
    if let Some(frame) = crate::camera::latest_png(id) {
        return Some(frame);
    }
    CAPTURED_FRAMES.with(|frames| {
        frames
            .borrow()
            .get(id)
            .map(|frame| (frame.width, frame.height, frame.png.clone()))
    })
}

pub(crate) fn latest_video_rgba(track_id: &str) -> Option<(u32, u32, Vec<u8>, f64)> {
    if let Some(frame) = crate::camera::latest_frame(track_id) {
        return Some((frame.width, frame.height, frame.rgba, frame.timestamp_us));
    }
    let (width, height, png) = captured_frame(track_id)?;
    let image = image::load_from_memory(&png).ok()?;
    let rgba = image.to_rgba8();
    let (decoded_width, decoded_height) = rgba.dimensions();
    Some((
        if decoded_width == 0 {
            width
        } else {
            decoded_width
        },
        if decoded_height == 0 {
            height
        } else {
            decoded_height
        },
        rgba.into_raw(),
        0.0,
    ))
}

fn preview_src(node: u32) -> String {
    format!("w3cos-camera-preview:{node}")
}

fn live_video_track_from_stream(stream: &Value) -> Option<Value> {
    if !w3cos_core::class::instance_of(stream, &media_stream_class()) {
        return None;
    }
    tracks_from(stream).into_iter().find(|track| {
        track.get_property("kind").to_js_string() == "video"
            && track.get_property("readyState").to_js_string() == "live"
    })
}

pub(crate) fn live_camera_track_id(stream: &Value) -> Option<String> {
    let track = live_video_track_from_stream(stream)?;
    let id = track.get_property("id").to_js_string();
    if crate::camera::has_track(&id) || captured_frame(&id).is_some() {
        Some(id)
    } else {
        None
    }
}

fn forget_video_preview(node: u32) {
    VIDEO_PREVIEWS.with(|previews| {
        previews.borrow_mut().retain(|preview| preview.node != node);
    });
    let src = preview_src(node);
    crate::image_loader::forget(&src);
    crate::dom::set_image_render_source(node, None);
}

fn publish_preview_frame(node: u32, width: u32, height: u32, rgba: Vec<u8>) {
    let src = preview_src(node);
    crate::image_loader::install_rgba(&src, width, height, rgba);
    crate::dom::set_image_render_source(node, Some(&src));
}

/// Attach or detach a `HTMLMediaElement.srcObject` MediaStream. A non-stream
/// value is a TypeError. Missing camera frames leave the video empty. A live
/// audio track with PCM is queued for the existing speaker output path; a
/// track without PCM or a missing output adapter keeps a warning.
pub fn attach_element_stream(node: u32, value: &Value) -> Result<(), Value> {
    forget_video_preview(node);
    forget_audio_preview(node);
    if value.is_null() || value.is_undefined() {
        return Ok(());
    }
    if !w3cos_core::class::instance_of(value, &media_stream_class()) {
        return Err(named_error(
            "TypeError",
            "HTMLMediaElement.srcObject must be a MediaStream or null",
        ));
    }
    attach_video_preview(node, value);
    attach_audio_preview(node, value);
    Ok(())
}

fn attach_video_preview(node: u32, stream: &Value) {
    let Some(track_id) = live_camera_track_id(stream) else {
        return;
    };
    let (timestamp, had_frame) =
        if let Some((width, height, rgba, timestamp)) = latest_video_rgba(&track_id) {
            publish_preview_frame(node, width, height, rgba);
            (timestamp, true)
        } else {
            (0.0, false)
        };
    if !had_frame && crate::camera::has_track(&track_id) {
        crate::dom::set_image_render_source(node, Some(&preview_src(node)));
    }
    VIDEO_PREVIEWS.with(|previews| {
        previews.borrow_mut().push(VideoPreview {
            node,
            track_id,
            last_timestamp: timestamp,
        });
    });
}

fn live_audio_tracks(stream: &Value) -> Vec<Value> {
    tracks_from(stream)
        .into_iter()
        .filter(|track| {
            track.get_property("kind").to_js_string() == "audio"
                && track.get_property("readyState").to_js_string() == "live"
        })
        .collect()
}

pub(crate) fn live_pcm_track_id(stream: &Value) -> Option<String> {
    live_audio_tracks(stream).into_iter().find_map(|track| {
        let id = track.get_property("id").to_js_string();
        crate::audio_input::source_for_track(&id)
            .is_some()
            .then_some(id)
    })
}

pub(crate) fn stream_is_audio_only(stream: &Value) -> bool {
    let tracks = tracks_from(stream);
    let has_audio = tracks
        .iter()
        .any(|track| track.get_property("kind").to_js_string() == "audio");
    let has_video = tracks
        .iter()
        .any(|track| track.get_property("kind").to_js_string() == "video");
    has_audio && !has_video
}

fn stream_playback_graph(
    source: &crate::audio_input::RenderSource,
) -> crate::audio_render::GraphSnapshot {
    use crate::audio_param::Wire;
    use crate::audio_render::{GraphSnapshot, NodeKind, NodeSnapshot};
    let mut graph = GraphSnapshot::empty();
    graph.destination = 1;
    graph.nodes.insert(
        1,
        NodeSnapshot {
            kind: NodeKind::Destination,
            inputs: vec![Wire::from_node(2)],
        },
    );
    graph.nodes.insert(
        2,
        NodeSnapshot {
            kind: NodeKind::MediaStream {
                queue: Arc::clone(&source.queue),
                audibility: Arc::clone(&source.audibility),
                channels: source.channels,
                sample_rate: source.sample_rate,
            },
            inputs: vec![],
        },
    );
    graph
}

fn open_element_output(
    source: &crate::audio_input::RenderSource,
) -> Option<crate::audio_device::LiveOutput> {
    if !crate::audio_device::native_audio_io_enabled() {
        return None;
    }
    match crate::audio_device::LiveOutput::open(f64::from(source.sample_rate.max(1)), 0.0) {
        Ok(output) => {
            output.update(stream_playback_graph(source));
            Some(output)
        }
        Err(error) => {
            static WARNING: Once = Once::new();
            WARNING.call_once(|| {
                eprintln!(
                    "[w3cos] warning: HTMLMediaElement.srcObject has no audio output adapter \
                     ({error}); live PCM is queued but not played"
                );
            });
            None
        }
    }
}

fn warn_audio_src_object_without_pcm() {
    static WARNING: Once = Once::new();
    WARNING.call_once(|| {
        eprintln!(
            "[w3cos] warning: HTMLMediaElement.srcObject has no PCM to play; a live audio \
             track without a capture queue stays silent"
        );
    });
}

fn append_queued_pcm(preview: &mut AudioPreview, samples: &[f32]) {
    if samples.is_empty() {
        return;
    }
    preview.queued.extend_from_slice(samples);
    let channels = preview.channels.max(1) as usize;
    let max = preview.sample_rate.max(1) as usize * channels;
    if preview.queued.len() > max {
        let mut drop_n = preview.queued.len() - max;
        drop_n -= drop_n % channels;
        preview.queued.drain(..drop_n);
    }
}

fn pump_audio_preview(preview: &mut AudioPreview) -> usize {
    let mut cursor = preview.cursor;
    let delivered = crate::audio_input::drain_pcm(&preview.track_id, &mut cursor);
    preview.cursor = cursor;
    let Some(frame) = delivered else {
        return 0;
    };
    append_queued_pcm(preview, &frame.samples);
    1
}

fn attach_audio_preview(node: u32, stream: &Value) {
    let Some(track_id) = live_pcm_track_id(stream) else {
        let wants_audio =
            crate::dom::tag_name(node) == "audio" || !live_audio_tracks(stream).is_empty();
        if wants_audio {
            warn_audio_src_object_without_pcm();
        }
        return;
    };
    let Some(source) = crate::audio_input::source_for_track(&track_id) else {
        warn_audio_src_object_without_pcm();
        return;
    };
    let mut preview = AudioPreview {
        node,
        track_id,
        cursor: None,
        queued: Vec::new(),
        channels: source.channels,
        sample_rate: source.sample_rate,
        live: open_element_output(&source),
    };
    let _ = pump_audio_preview(&mut preview);
    AUDIO_PREVIEWS.with(|previews| previews.borrow_mut().push(preview));
}

fn forget_audio_preview(node: u32) {
    AUDIO_PREVIEWS.with(|previews| {
        previews.borrow_mut().retain(|preview| preview.node != node);
    });
}

fn poll_audio_previews() -> usize {
    AUDIO_PREVIEWS.with(|previews| {
        previews
            .borrow_mut()
            .iter_mut()
            .map(pump_audio_preview)
            .sum()
    })
}

pub fn element_video_size(node: u32) -> (u32, u32) {
    VIDEO_PREVIEWS.with(|previews| {
        previews
            .borrow()
            .iter()
            .find(|preview| preview.node == node)
            .and_then(|preview| {
                latest_video_rgba(&preview.track_id)
                    .map(|(width, height, _, _)| (width, height))
                    .or_else(|| {
                        crate::camera::track_camera(&preview.track_id)
                            .map(|camera| (camera.width, camera.height))
                    })
            })
            .unwrap_or((0, 0))
    })
}

pub fn element_has_live_preview(node: u32) -> bool {
    VIDEO_PREVIEWS.with(|previews| previews.borrow().iter().any(|preview| preview.node == node))
}

pub fn element_has_live_audio(node: u32) -> bool {
    AUDIO_PREVIEWS.with(|previews| previews.borrow().iter().any(|preview| preview.node == node))
}

pub fn element_has_live_src_object(node: u32) -> bool {
    element_has_live_preview(node) || element_has_live_audio(node)
}

/// Interleaved PCM drained for an `<audio>` / `<video>` `srcObject` live
/// track. `None` means no PCM playback is attached; an empty vector means the
/// track has a capture queue that has not delivered samples yet. This never
/// invents silence.
pub fn element_queued_playback(node: u32) -> Option<Vec<f32>> {
    AUDIO_PREVIEWS.with(|previews| {
        previews
            .borrow()
            .iter()
            .find(|preview| preview.node == node)
            .map(|preview| preview.queued.clone())
    })
}

fn host_has_kind(kind: &str) -> bool {
    DEVICES.with(|devices| devices.borrow().iter().any(|device| device.kind == kind))
}

fn device_fingerprint() -> Vec<String> {
    let mut keys = DEVICES.with(|devices| {
        devices
            .borrow()
            .iter()
            .map(|device| format!("{}:{}", device.kind, device.device_id))
            .collect::<Vec<_>>()
    });
    if !host_has_kind("videoinput") {
        keys.extend(
            crate::camera::list_devices()
                .into_iter()
                .map(|camera| format!("videoinput:{}", camera.device_key)),
        );
    }
    if !host_has_kind("audioinput") {
        keys.extend(
            crate::audio_input::list_microphones()
                .into_iter()
                .map(|mic| format!("audioinput:{}", mic.device_key)),
        );
    }
    if !host_has_kind("audiooutput") {
        keys.extend(
            crate::audio_device::list_outputs()
                .into_iter()
                .map(|speaker| format!("audiooutput:{}", speaker.device_key)),
        );
    }
    keys.sort();
    keys
}

fn devicechange_due() -> bool {
    if cfg!(test) {
        return true;
    }
    LAST_DEVICECHANGE.with(|last| {
        last.get()
            .map(|instant| instant.elapsed() >= DEVICECHANGE_INTERVAL)
            .unwrap_or(true)
    })
}

fn dispatch_devicechange() -> usize {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_class(),
        vec![Value::string("devicechange")],
    );
    event.set_property("isTrusted", Value::Bool(true));
    let mut delivered = 0;
    MEDIA_DEVICE_TARGETS.with(|targets| {
        let mut targets = targets.borrow_mut();
        targets.retain(|target| target.strong_count() != 0);
        for target in targets.iter() {
            if let Some(media) = upgrade_realm_object(target) {
                media.call_method("dispatchEvent", vec![event.clone()]);
                delivered += 1;
            }
        }
    });
    delivered
}

fn poll_video_previews() -> usize {
    let mut updated = 0;
    let snapshots = VIDEO_PREVIEWS.with(|previews| previews.borrow().clone());
    for (index, preview) in snapshots.iter().enumerate() {
        let Some((width, height, rgba, timestamp)) = latest_video_rgba(&preview.track_id) else {
            continue;
        };
        if timestamp == preview.last_timestamp && timestamp != 0.0 {
            continue;
        }
        publish_preview_frame(preview.node, width, height, rgba);
        VIDEO_PREVIEWS.with(|previews| {
            if let Some(slot) = previews.borrow_mut().get_mut(index) {
                slot.last_timestamp = timestamp;
            }
        });
        updated += 1;
    }
    updated
}

fn take_device_snapshot() {
    DEVICE_FINGERPRINT.with(|slot| {
        *slot.borrow_mut() = Some(device_fingerprint());
    });
}

/// Poll host cameras, microphones, and speakers and fire `devicechange` when
/// the set actually changes. Also refreshes live `<video>` camera previews
/// and drains live `<audio>` PCM into the speaker output path.
pub fn poll_media_devices() -> usize {
    let previewed = poll_video_previews() + poll_audio_previews();
    if !devicechange_due() {
        return previewed;
    }
    LAST_DEVICECHANGE.with(|last| last.set(Some(Instant::now())));
    let next = device_fingerprint();
    let changed = DEVICE_FINGERPRINT.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_ref() {
            Some(previous) if previous == &next => false,
            Some(_) => {
                *slot = Some(next);
                true
            }
            None => {
                *slot = Some(next);
                false
            }
        }
    });
    if changed {
        previewed + dispatch_devicechange()
    } else {
        previewed
    }
}

fn video_frame_from_camera(frame: &crate::camera::DeliveredFrame) -> Value {
    let buffer = w3cos_core::binary::array_buffer_value(frame.rgba.clone());
    let init = Value::object(HashMap::from([
        ("format".into(), Value::string("RGBA")),
        ("codedWidth".into(), Value::Number(f64::from(frame.width))),
        ("codedHeight".into(), Value::Number(f64::from(frame.height))),
        ("timestamp".into(), Value::Number(frame.timestamp_us)),
    ]));
    w3cos_core::class::construct(
        &crate::webcodecs_web::class_for("VideoFrame"),
        vec![buffer, init],
    )
}

fn audio_data_from_pcm(frame: &crate::audio_input::DeliveredAudio) -> Value {
    let channels = frame.channels.max(1) as usize;
    let frames = frame.samples.len() / channels;
    let bytes: Vec<u8> = frame
        .samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    w3cos_core::class::construct(
        &crate::webcodecs_web::class_for("AudioData"),
        vec![Value::object(HashMap::from([
            ("data".into(), w3cos_core::binary::array_buffer_value(bytes)),
            ("format".into(), Value::string("f32")),
            (
                "numberOfChannels".into(),
                Value::Number(f64::from(frame.channels.max(1))),
            ),
            ("numberOfFrames".into(), Value::Number(frames as f64)),
            (
                "sampleRate".into(),
                Value::Number(f64::from(frame.sample_rate.max(1))),
            ),
            ("timestamp".into(), Value::Number(frame.timestamp_us)),
        ]))],
    )
}

fn next_track_id() -> String {
    NEXT_TRACK_ID.with(|next| {
        let id = next.get();
        next.set(id.saturating_add(1));
        format!("w3cos-track-{id}")
    })
}

pub(crate) fn track_value(kind: &str, label: &str) -> Value {
    let stats = media_stats_value(if kind == "audio" {
        "MediaStreamTrackAudioStats"
    } else {
        "MediaStreamTrackVideoStats"
    });
    let value = Value::object(HashMap::from([
        ("kind".to_string(), Value::string(kind)),
        ("id".to_string(), Value::string(&next_track_id())),
        ("label".to_string(), Value::string(label)),
        ("enabled".to_string(), Value::Bool(true)),
        ("muted".to_string(), Value::Bool(false)),
        ("readyState".to_string(), Value::string("live")),
        ("contentHint".to_string(), Value::string("")),
        ("onended".to_string(), Value::Null),
        ("onmute".to_string(), Value::Null),
        ("onunmute".to_string(), Value::Null),
        ("stats".to_string(), stats),
    ]));
    crate::web_events::event_target_class().call(value.clone(), vec![]);
    value.set_property(
        "stop",
        realm_media_function(|this, _| {
            if this.get_property("readyState").to_js_string() != "ended" {
                this.set_property("readyState", Value::string("ended"));
                let id = this.get_property("id").to_js_string();
                crate::audio_input::release_track(&id);
                crate::camera::release_track(&id);
                let event = w3cos_core::class::construct(
                    &crate::web_events::event_class(),
                    vec![Value::string("ended")],
                );
                this.call_method("dispatchEvent", vec![event]);
            }
            Value::Undefined
        }),
    );
    value.set_property(
        "clone",
        realm_media_function(|this, _| {
            let cloned = track_value(
                &this.get_property("kind").to_js_string(),
                &this.get_property("label").to_js_string(),
            );
            let from = this.get_property("id").to_js_string();
            let to = cloned.get_property("id").to_js_string();
            if let Some(audibility) = crate::audio_input::clone_track(&from, &to) {
                install_mic_accessors(&cloned, audibility);
            }
            crate::camera::clone_track(&from, &to);
            cloned
        }),
    );
    value.set_property(
        "getCapabilities",
        realm_media_function(|this, _| {
            let id = this.get_property("id").to_js_string();
            crate::camera::track_camera(&id)
                .map(|camera| track_capability_value(&camera))
                .unwrap_or_else(|| Value::object(HashMap::new()))
        }),
    );
    value.set_property(
        "getConstraints",
        realm_media_function(|_, _| Value::object(HashMap::new())),
    );
    value.set_property(
        "getSettings",
        realm_media_function(|this, _| {
            let id = this.get_property("id").to_js_string();
            let mut settings = HashMap::from([("deviceId".to_string(), this.get_property("id"))]);
            if let Some(camera) = crate::camera::track_camera(&id) {
                settings.insert("deviceId".into(), Value::string(&camera.device_id));
                settings.insert("groupId".into(), Value::string(&camera.group_id));
                settings.insert("width".into(), Value::Number(f64::from(camera.width)));
                settings.insert("height".into(), Value::Number(f64::from(camera.height)));
                settings.insert(
                    "aspectRatio".into(),
                    Value::Number(f64::from(camera.width) / f64::from(camera.height.max(1))),
                );
                if let Some(frame_rate) = camera.frame_rate {
                    settings.insert("frameRate".into(), Value::Number(frame_rate));
                }
                if let Some(facing) = camera.facing.as_str() {
                    settings.insert("facingMode".into(), Value::string(facing));
                }
            } else if let Some((width, height, _)) = captured_frame(&id) {
                settings.insert("displaySurface".into(), Value::string("monitor"));
                settings.insert("width".into(), Value::Number(f64::from(width)));
                settings.insert("height".into(), Value::Number(f64::from(height)));
            }
            if let Some(mic) = crate::audio_input::track_mic(&id) {
                settings.insert("deviceId".into(), Value::string(&mic.device_id));
                settings.insert("groupId".into(), Value::string(&mic.group_id));
                settings.insert(
                    "sampleRate".into(),
                    Value::Number(f64::from(mic.sample_rate)),
                );
                settings.insert(
                    "channelCount".into(),
                    Value::Number(f64::from(mic.channels)),
                );
            }
            Value::object(settings)
        }),
    );
    value.set_property(
        "applyConstraints",
        realm_media_function(|_, _| w3cos_core::promise::resolve(vec![Value::Undefined])),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &media_stream_track_class().get_property("prototype"),
    );
    value
}

fn tracks_from(value: &Value) -> Vec<Value> {
    value
        .get_property("__tracks")
        .iter()
        .collect::<Vec<Value>>()
}

pub(crate) fn stream_value(tracks: Vec<Value>) -> Value {
    let value = Value::object(HashMap::from([
        (
            "id".to_string(),
            Value::string(&format!("w3cos-stream-{}", next_track_id())),
        ),
        ("onaddtrack".to_string(), Value::Null),
        ("onremovetrack".to_string(), Value::Null),
        ("__tracks".to_string(), Value::array(tracks)),
    ]));
    crate::web_events::event_target_class().call(value.clone(), vec![]);
    value.set_property(
        "__w3cos_getter_active",
        realm_media_function(|this, _| {
            Value::Bool(
                tracks_from(&this)
                    .iter()
                    .any(|track| track.get_property("readyState").to_js_string() == "live"),
            )
        }),
    );
    value.set_property(
        "getTracks",
        realm_media_function(|this, _| Value::array(tracks_from(&this))),
    );
    for (method, kind) in [("getAudioTracks", "audio"), ("getVideoTracks", "video")] {
        value.set_property(
            method,
            realm_media_function(move |this, _| {
                Value::array(
                    tracks_from(&this)
                        .into_iter()
                        .filter(|track| track.get_property("kind").to_js_string() == kind)
                        .collect(),
                )
            }),
        );
    }
    value.set_property(
        "getTrackById",
        realm_media_function(|this, args| {
            let id = args.first().cloned().unwrap_or_default().to_js_string();
            tracks_from(&this)
                .into_iter()
                .find(|track| track.get_property("id").to_js_string() == id)
                .unwrap_or(Value::Null)
        }),
    );
    value.set_property(
        "addTrack",
        realm_media_function(|this, args| {
            let track = args.first().cloned().unwrap_or_default();
            let mut tracks = tracks_from(&this);
            if !tracks.iter().any(|existing| existing.strict_eq(&track)) {
                tracks.push(track.clone());
                this.set_property("__tracks", Value::array(tracks));
                let event = w3cos_core::class::construct(
                    &crate::web_events::event_class(),
                    vec![Value::string("addtrack")],
                );
                event.set_property("track", track);
                this.call_method("dispatchEvent", vec![event]);
            }
            Value::Undefined
        }),
    );
    value.set_property(
        "removeTrack",
        realm_media_function(|this, args| {
            let track = args.first().cloned().unwrap_or_default();
            let mut tracks = tracks_from(&this);
            let before = tracks.len();
            tracks.retain(|existing| !existing.strict_eq(&track));
            if tracks.len() != before {
                this.set_property("__tracks", Value::array(tracks));
                let event = w3cos_core::class::construct(
                    &crate::web_events::event_class(),
                    vec![Value::string("removetrack")],
                );
                event.set_property("track", track);
                this.call_method("dispatchEvent", vec![event]);
            }
            Value::Undefined
        }),
    );
    value.set_property(
        "clone",
        realm_media_function(|this, _| {
            stream_value(
                tracks_from(&this)
                    .into_iter()
                    .map(|track| track.call_method("clone", vec![]))
                    .collect(),
            )
        }),
    );
    w3cos_core::class::set_prototype_of(&value, &media_stream_class().get_property("prototype"));
    value
}

pub fn media_stream_class() -> Value {
    MEDIA_STREAM_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_media_function(|_, args| {
            let tracks = args
                .first()
                .map(|value| value.iter().collect())
                .unwrap_or_default();
            stream_value(tracks)
        });
        class.set_property("name", Value::string("MediaStream"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "active",
            "addTrack",
            "clone",
            "getAudioTracks",
            "getTrackById",
            "getTracks",
            "getVideoTracks",
            "id",
            "onactive",
            "onaddtrack",
            "oninactive",
            "onremovetrack",
            "removeTrack",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_target_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn device_value(device: &MediaDevice) -> Value {
    let value = Value::object(HashMap::from([
        ("deviceId".to_string(), Value::string(&device.device_id)),
        ("kind".to_string(), Value::string(&device.kind)),
        ("label".to_string(), Value::string(&device.label)),
        ("groupId".to_string(), Value::string(&device.group_id)),
    ]));
    value.set_property(
        "toJSON",
        realm_media_function(|this, _| {
            Value::object(HashMap::from([
                ("deviceId".to_string(), this.get_property("deviceId")),
                ("kind".to_string(), this.get_property("kind")),
                ("label".to_string(), this.get_property("label")),
                ("groupId".to_string(), this.get_property("groupId")),
            ]))
        }),
    );
    w3cos_core::class::set_prototype_of(
        &value,
        &if matches!(device.kind.as_str(), "audioinput" | "videoinput") {
            value.set_property(
                "getCapabilities",
                realm_media_function(|_, _| Value::object(HashMap::new())),
            );
            input_device_info_class().get_property("prototype")
        } else {
            media_device_info_class().get_property("prototype")
        },
    );
    value
}

fn requested(constraints: &Value, name: &str) -> bool {
    let value = constraints.get_property(name);
    !value.is_undefined() && !value.is_null() && value.to_bool()
}

fn exact_device_id(constraint: Value) -> Option<String> {
    if !constraint.is_object() {
        return None;
    }
    let device_id = constraint.get_property("deviceId");
    if device_id.is_object() {
        let exact = device_id.get_property("exact");
        (!exact.is_undefined()).then(|| exact.to_js_string())
    } else {
        None
    }
}

fn reject_opened(tracks: &mut Vec<Value>, error: Value) -> Value {
    for track in tracks.drain(..) {
        track.call_method("stop", vec![]);
    }
    w3cos_core::promise::reject(vec![error])
}

pub(crate) fn install_mic_accessors(
    track: &Value,
    audibility: Arc<crate::audio_input::Audibility>,
) {
    track.delete_property("enabled");
    track.delete_property("muted");
    let read_enabled = Arc::clone(&audibility);
    track.set_property(
        "__w3cos_getter_enabled",
        realm_media_function(move |_, _| Value::Bool(read_enabled.enabled())),
    );
    let write_enabled = Arc::clone(&audibility);
    track.set_property(
        "__w3cos_setter_enabled",
        realm_media_function(move |_, args| {
            write_enabled.set_enabled(args.first().is_some_and(Value::to_bool));
            Value::Undefined
        }),
    );
    let read_muted = Arc::clone(&audibility);
    track.set_property(
        "__w3cos_getter_muted",
        realm_media_function(move |_, _| Value::Bool(read_muted.muted())),
    );
    let write_muted = Arc::clone(&audibility);
    track.set_property(
        "__w3cos_setter_muted",
        realm_media_function(move |_, args| {
            write_muted.set_muted(args.first().is_some_and(Value::to_bool));
            Value::Undefined
        }),
    );
}

/// Whether `setSinkId` may use this `deviceId`.
pub(crate) fn audio_output_id_is_known(id: &str) -> bool {
    if id.is_empty() {
        return true;
    }
    let host = DEVICES.with(|devices| {
        devices
            .borrow()
            .iter()
            .any(|device| device.kind == "audiooutput" && device.device_id == id)
    });
    host || crate::audio_device::list_outputs()
        .iter()
        .any(|device| opaque_id(&device.device_key) == id)
}

/// cpal key for a hashed `deviceId`, when the speaker is a real output device.
pub(crate) fn audio_output_device_key(id: &str) -> Option<String> {
    crate::audio_device::list_outputs()
        .into_iter()
        .find(|device| opaque_id(&device.device_key) == id)
        .map(|device| device.device_key)
}

/// Platform speakers, used only when the host registered no `audiooutput`.
fn platform_speakers() -> Vec<(MediaDevice, crate::audio_device::OutputDevice)> {
    let host_has_output = DEVICES.with(|devices| {
        devices
            .borrow()
            .iter()
            .any(|device| device.kind == "audiooutput")
    });
    if host_has_output {
        return Vec::new();
    }
    crate::audio_device::list_outputs()
        .into_iter()
        .map(|speaker| {
            (
                MediaDevice {
                    device_id: opaque_id(&speaker.device_key),
                    kind: "audiooutput".into(),
                    label: speaker.label.clone(),
                    group_id: opaque_id(&speaker.group_key),
                },
                speaker,
            )
        })
        .collect()
}

/// Platform microphones, used only when the host registered no `audioinput`.
fn platform_microphones() -> Vec<(MediaDevice, crate::audio_input::MicrophoneInfo)> {
    let host_has_audio = DEVICES.with(|devices| {
        devices
            .borrow()
            .iter()
            .any(|device| device.kind == "audioinput")
    });
    if host_has_audio {
        return Vec::new();
    }
    crate::audio_input::list_microphones()
        .into_iter()
        .map(|mic| {
            (
                MediaDevice {
                    device_id: opaque_id(&mic.device_key),
                    kind: "audioinput".into(),
                    label: mic.label.clone(),
                    group_id: opaque_id(&mic.group_key),
                },
                mic,
            )
        })
        .collect()
}

fn device_id_choice(constraint: &Value) -> (Option<String>, bool) {
    if !constraint.is_object() {
        return (None, false);
    }
    let device_id = constraint.get_property("deviceId");
    if device_id.is_object() {
        let exact = device_id.get_property("exact");
        if !exact.is_undefined() && !exact.is_null() {
            return (Some(exact.to_js_string()), true);
        }
        let ideal = device_id.get_property("ideal");
        if !ideal.is_undefined() && !ideal.is_null() {
            return (Some(ideal.to_js_string()), false);
        }
        return (None, false);
    }
    if device_id.is_string() {
        return (Some(device_id.to_js_string()), false);
    }
    (None, false)
}

fn finite_ulong(value: &Value) -> Option<u32> {
    if !value.is_number() {
        return None;
    }
    let number = value.to_number();
    if number.is_finite() && number >= 1.0 && number <= f64::from(u32::MAX) {
        Some(number as u32)
    } else {
        None
    }
}

fn ulong_field(value: &Value, field: &str) -> Result<Option<u32>, ()> {
    let inner = value.get_property(field);
    if inner.is_undefined() {
        return Ok(None);
    }
    finite_ulong(&inner).map(Some).ok_or(())
}

fn capture_prefs(constraint: &Value) -> Result<crate::audio_input::CapturePrefs, Value> {
    if !constraint.is_object() {
        return Ok(crate::audio_input::CapturePrefs::default());
    }
    for name in ["echoCancellation", "noiseSuppression", "autoGainControl"] {
        let value = constraint.get_property(name);
        if value.is_object()
            && value.get_property("exact").to_bool()
            && value.get_property("exact").is_bool()
        {
            let exact = value.get_property("exact").to_bool();
            if exact {
                return Err(overconstrained_error(
                    name,
                    &format!(
                        "{name} cannot be required; the microphone adapter does not apply audio processing"
                    ),
                ));
            }
        }
    }
    let mut prefs = crate::audio_input::CapturePrefs::default();
    let mut channel_min = None;
    let mut channel_max = None;
    let mut channel_exact = false;
    let channel_count = fill_ulong_pref(
        constraint,
        "channelCount",
        &mut channel_exact,
        &mut channel_min,
        &mut channel_max,
    )?;
    prefs.channels_exact = channel_exact;
    prefs.channels = match channel_count {
        Some(count) => Some(u16::try_from(count).map_err(|_| {
            overconstrained_error(
                "channelCount",
                "channelCount is not a supported microphone channel count",
            )
        })?),
        None if channel_exact => {
            return Err(overconstrained_error(
                "channelCount",
                "channelCount is not a supported microphone channel count",
            ));
        }
        None => None,
    };
    prefs.channels_min = match channel_min {
        Some(count) => Some(u16::try_from(count).map_err(|_| {
            overconstrained_error(
                "channelCount",
                "channelCount is outside the microphone's supported range",
            )
        })?),
        None => None,
    };
    prefs.channels_max = match channel_max {
        Some(count) => Some(u16::try_from(count).map_err(|_| {
            overconstrained_error(
                "channelCount",
                "channelCount is outside the microphone's supported range",
            )
        })?),
        None => None,
    };
    prefs.sample_rate = fill_ulong_pref(
        constraint,
        "sampleRate",
        &mut prefs.sample_rate_exact,
        &mut prefs.sample_rate_min,
        &mut prefs.sample_rate_max,
    )?;
    Ok(prefs)
}

fn fill_ulong_pref(
    constraint: &Value,
    name: &str,
    exact_flag: &mut bool,
    min_out: &mut Option<u32>,
    max_out: &mut Option<u32>,
) -> Result<Option<u32>, Value> {
    if !constraint.is_object() {
        return Ok(None);
    }
    let value = constraint.get_property(name);
    if value.is_undefined() {
        return Ok(None);
    }
    if value.is_number() {
        return finite_ulong(&value).map(Some).ok_or_else(|| {
            overconstrained_error(
                name,
                &format!("{name} is not a usable microphone constraint"),
            )
        });
    }
    if !value.is_object() {
        return Err(overconstrained_error(
            name,
            &format!("{name} is not a usable microphone constraint"),
        ));
    }
    let exact = ulong_field(&value, "exact").map_err(|()| {
        overconstrained_error(name, &format!("{name} exact value is not supported"))
    })?;
    let ideal = ulong_field(&value, "ideal").map_err(|()| {
        overconstrained_error(name, &format!("{name} ideal value is not supported"))
    })?;
    *min_out = ulong_field(&value, "min")
        .map_err(|()| overconstrained_error(name, &format!("{name} min value is not supported")))?;
    *max_out = ulong_field(&value, "max")
        .map_err(|()| overconstrained_error(name, &format!("{name} max value is not supported")))?;
    if exact.is_some() {
        *exact_flag = true;
        return Ok(exact);
    }
    Ok(ideal)
}

fn default_microphone(
    mics: &[(MediaDevice, crate::audio_input::MicrophoneInfo)],
) -> Option<&(MediaDevice, crate::audio_input::MicrophoneInfo)> {
    mics.iter()
        .find(|(_, mic)| mic.is_default)
        .or_else(|| mics.first())
}

fn mic_failure(error: crate::audio_input::MicError) -> Value {
    if error.name == "OverconstrainedError" {
        overconstrained_error(error.constraint.unwrap_or("deviceId"), &error.message)
    } else {
        named_error(error.name, &error.message)
    }
}

/// `None` when the host already supplied `audioinput` devices or the platform
/// has no microphones, so the caller falls through to the host list.
fn open_platform_microphone(constraint: &Value) -> Option<Result<Value, Value>> {
    let mics = platform_microphones();
    if mics.is_empty() {
        return None;
    }
    let (wanted_id, exact) = device_id_choice(constraint);
    let chosen = if exact {
        let Some(id) = wanted_id.as_deref() else {
            return Some(Err(overconstrained_error(
                "deviceId",
                "No audio input satisfies the exact deviceId constraint",
            )));
        };
        let Some(mic) = mics.iter().find(|(device, _)| device.device_id == id) else {
            return Some(Err(overconstrained_error(
                "deviceId",
                "No audio input satisfies the exact deviceId constraint",
            )));
        };
        mic
    } else if let Some(id) = wanted_id.as_deref() {
        mics.iter()
            .find(|(device, _)| device.device_id == id)
            .or_else(|| default_microphone(&mics))?
    } else {
        default_microphone(&mics)?
    };
    if !crate::capability_gate::is_granted("microphone") {
        return Some(Err(crate::capability_gate::not_allowed("microphone")));
    }
    let prefs = match capture_prefs(constraint) {
        Ok(prefs) => prefs,
        Err(error) => return Some(Err(error)),
    };
    let device = &chosen.0;
    let mic = &chosen.1;
    let opened = match crate::audio_input::open_microphone(mic, &prefs) {
        Ok(opened) => opened,
        Err(error) => return Some(Err(mic_failure(error))),
    };
    let track = track_value("audio", &device.label);
    let audibility = crate::audio_input::bind_track(
        &track.get_property("id").to_js_string(),
        opened,
        device.device_id.clone(),
        device.group_id.clone(),
    );
    install_mic_accessors(&track, audibility);
    Some(Ok(track))
}

fn camera_failure(error: crate::camera::CameraError) -> Value {
    if error.name == "OverconstrainedError" {
        overconstrained_error(error.constraint.unwrap_or("deviceId"), &error.message)
    } else {
        named_error(error.name, &error.message)
    }
}

fn video_ulong(
    constraint: &Value,
    name: &str,
) -> Result<(Option<u32>, bool, Option<u32>, Option<u32>), Value> {
    if !constraint.is_object() {
        return Ok((None, false, None, None));
    }
    let value = constraint.get_property(name);
    if value.is_undefined() {
        return Ok((None, false, None, None));
    }
    if value.is_number() {
        return finite_ulong(&value)
            .map(|number| (Some(number), false, None, None))
            .ok_or_else(|| {
                overconstrained_error(name, &format!("{name} is not a usable camera constraint"))
            });
    }
    if !value.is_object() {
        return Err(overconstrained_error(
            name,
            &format!("{name} is not a usable camera constraint"),
        ));
    }
    let exact = ulong_field(&value, "exact").map_err(|()| {
        overconstrained_error(name, &format!("{name} exact value is not supported"))
    })?;
    let ideal = ulong_field(&value, "ideal").map_err(|()| {
        overconstrained_error(name, &format!("{name} ideal value is not supported"))
    })?;
    let min = ulong_field(&value, "min")
        .map_err(|()| overconstrained_error(name, &format!("{name} min value is not supported")))?;
    let max = ulong_field(&value, "max")
        .map_err(|()| overconstrained_error(name, &format!("{name} max value is not supported")))?;
    if exact.is_some() {
        return Ok((exact, true, min, max));
    }
    Ok((ideal, false, min, max))
}

fn finite_double(value: &Value) -> Option<f64> {
    if !value.is_number() {
        return None;
    }
    let number = value.to_number();
    (number.is_finite() && number > 0.0).then_some(number)
}

fn double_field(value: &Value, field: &str) -> Result<Option<f64>, ()> {
    let inner = value.get_property(field);
    if inner.is_undefined() {
        return Ok(None);
    }
    finite_double(&inner).map(Some).ok_or(())
}

fn video_double(
    constraint: &Value,
    name: &str,
) -> Result<(Option<f64>, bool, Option<f64>, Option<f64>), Value> {
    if !constraint.is_object() {
        return Ok((None, false, None, None));
    }
    let value = constraint.get_property(name);
    if value.is_undefined() {
        return Ok((None, false, None, None));
    }
    if value.is_number() {
        return finite_double(&value)
            .map(|number| (Some(number), false, None, None))
            .ok_or_else(|| {
                overconstrained_error(name, &format!("{name} is not a usable camera constraint"))
            });
    }
    if !value.is_object() {
        return Err(overconstrained_error(
            name,
            &format!("{name} is not a usable camera constraint"),
        ));
    }
    let exact = double_field(&value, "exact").map_err(|()| {
        overconstrained_error(name, &format!("{name} exact value is not supported"))
    })?;
    let ideal = double_field(&value, "ideal").map_err(|()| {
        overconstrained_error(name, &format!("{name} ideal value is not supported"))
    })?;
    let min = double_field(&value, "min")
        .map_err(|()| overconstrained_error(name, &format!("{name} min value is not supported")))?;
    let max = double_field(&value, "max")
        .map_err(|()| overconstrained_error(name, &format!("{name} max value is not supported")))?;
    if exact.is_some() {
        return Ok((exact, true, min, max));
    }
    Ok((ideal, false, min, max))
}

fn facing_token(text: &str) -> Option<crate::camera::Facing> {
    match text {
        "user" => Some(crate::camera::Facing::User),
        "environment" => Some(crate::camera::Facing::Environment),
        _ => None,
    }
}

fn facing_pref(constraint: &Value) -> Result<(Option<crate::camera::Facing>, bool), Value> {
    if !constraint.is_object() {
        return Ok((None, false));
    }
    let value = constraint.get_property("facingMode");
    if value.is_undefined() || value.is_null() {
        return Ok((None, false));
    }
    if value.is_string() {
        return Ok((facing_token(&value.to_js_string()), false));
    }
    if !value.is_object() {
        return Err(overconstrained_error(
            "facingMode",
            "facingMode is not a usable camera constraint",
        ));
    }
    let exact = value.get_property("exact");
    if !exact.is_undefined() && !exact.is_null() {
        let Some(facing) = facing_token(&exact.to_js_string()) else {
            return Err(overconstrained_error(
                "facingMode",
                "facingMode exact value is not supported by this camera",
            ));
        };
        return Ok((Some(facing), true));
    }
    let ideal = value.get_property("ideal");
    if !ideal.is_undefined() && !ideal.is_null() {
        return Ok((facing_token(&ideal.to_js_string()), false));
    }
    Ok((None, false))
}

fn video_prefs(constraint: &Value) -> Result<crate::camera::VideoPrefs, Value> {
    if !constraint.is_object() {
        return Ok(crate::camera::VideoPrefs::default());
    }
    let (width, width_exact, width_min, width_max) = video_ulong(constraint, "width")?;
    let (height, height_exact, height_min, height_max) = video_ulong(constraint, "height")?;
    let (frame_rate, frame_rate_exact, frame_rate_min, frame_rate_max) =
        video_double(constraint, "frameRate")?;
    let (facing, facing_exact) = facing_pref(constraint)?;
    Ok(crate::camera::VideoPrefs {
        width,
        width_exact,
        width_min,
        width_max,
        height,
        height_exact,
        height_min,
        height_max,
        frame_rate,
        frame_rate_exact,
        frame_rate_min,
        frame_rate_max,
        facing,
        facing_exact,
    })
}

fn choose_camera<'a>(
    cameras: &'a [(MediaDevice, crate::camera::CameraDevice)],
    constraint: &Value,
    prefs: &crate::camera::VideoPrefs,
) -> Result<&'a (MediaDevice, crate::camera::CameraDevice), Value> {
    let (wanted_id, exact_id) = device_id_choice(constraint);
    let mut indexes: Vec<usize> = (0..cameras.len()).collect();
    if exact_id {
        let Some(id) = wanted_id.as_deref().filter(|id| !id.is_empty()) else {
            return Err(overconstrained_error(
                "deviceId",
                "No video input satisfies the exact deviceId constraint",
            ));
        };
        indexes.retain(|index| cameras[*index].0.device_id == id);
        if indexes.is_empty() {
            return Err(overconstrained_error(
                "deviceId",
                "No video input satisfies the exact deviceId constraint",
            ));
        }
    } else if let Some(id) = wanted_id.as_deref() {
        if let Some(index) = indexes
            .iter()
            .copied()
            .find(|index| cameras[*index].0.device_id == id)
        {
            return Ok(&cameras[index]);
        }
    }
    if let Some(facing) = prefs.facing {
        let matching: Vec<usize> = indexes
            .iter()
            .copied()
            .filter(|index| cameras[*index].1.facing == facing)
            .collect();
        if prefs.facing_exact {
            if matching.is_empty() {
                return Err(overconstrained_error(
                    "facingMode",
                    "No video input satisfies the exact facingMode constraint",
                ));
            }
            indexes = matching;
        } else if !matching.is_empty() {
            indexes = matching;
        }
    }
    Ok(&cameras[indexes[0]])
}

fn ulong_range(min: u32, max: u32) -> Value {
    Value::object(HashMap::from([
        ("min".into(), Value::Number(f64::from(min))),
        ("max".into(), Value::Number(f64::from(max))),
    ]))
}

fn double_range(min: f64, max: f64) -> Value {
    Value::object(HashMap::from([
        ("min".into(), Value::Number(min)),
        ("max".into(), Value::Number(max)),
    ]))
}

fn apply_mode_ranges(map: &mut HashMap<String, Value>, modes: &[crate::camera::VideoMode]) {
    if modes.is_empty() {
        return;
    }
    let min_width = modes.iter().map(|mode| mode.min_width).min().unwrap_or(0);
    let max_width = modes.iter().map(|mode| mode.max_width).max().unwrap_or(0);
    let min_height = modes.iter().map(|mode| mode.min_height).min().unwrap_or(0);
    let max_height = modes.iter().map(|mode| mode.max_height).max().unwrap_or(0);
    if min_width > 0 && max_width >= min_width {
        map.insert("width".into(), ulong_range(min_width, max_width));
    }
    if min_height > 0 && max_height >= min_height {
        map.insert("height".into(), ulong_range(min_height, max_height));
    }
    let mut min_fps = f64::MAX;
    let mut max_fps: f64 = 0.0;
    for mode in modes {
        if mode.min_fps > 0.0 {
            min_fps = min_fps.min(mode.min_fps);
        }
        if mode.max_fps > 0.0 {
            max_fps = max_fps.max(mode.max_fps);
        }
    }
    if max_fps > 0.0 && min_fps <= max_fps {
        map.insert("frameRate".into(), double_range(min_fps, max_fps));
    }
}

fn camera_capability_map(
    device_id: &str,
    group_id: &str,
    facing: crate::camera::Facing,
    modes: &[crate::camera::VideoMode],
) -> HashMap<String, Value> {
    let mut map = HashMap::from([
        ("deviceId".into(), Value::string(device_id)),
        ("groupId".into(), Value::string(group_id)),
    ]);
    if let Some(facing) = facing.as_str() {
        map.insert(
            "facingMode".into(),
            Value::array(vec![Value::string(facing)]),
        );
    }
    apply_mode_ranges(&mut map, modes);
    map
}

fn track_capability_value(camera: &crate::camera::TrackCamera) -> Value {
    let mut map = camera_capability_map(
        &camera.device_id,
        &camera.group_id,
        camera.facing,
        &camera.modes,
    );
    if camera.modes.is_empty() && camera.width > 0 && camera.height > 0 {
        map.insert("width".into(), ulong_range(camera.width, camera.width));
        map.insert("height".into(), ulong_range(camera.height, camera.height));
        if let Some(frame_rate) = camera.frame_rate {
            map.insert("frameRate".into(), double_range(frame_rate, frame_rate));
        }
    }
    Value::object(map)
}

fn listed_camera_value(device: &MediaDevice, camera: &crate::camera::CameraDevice) -> Value {
    let value = device_value(device);
    let capabilities = Value::object(camera_capability_map(
        &device.device_id,
        &device.group_id,
        camera.facing,
        &camera.modes,
    ));
    value.set_property(
        "getCapabilities",
        realm_media_function(move |_, _| capabilities.clone()),
    );
    value
}

/// `None` when the host already supplied `videoinput` devices or the platform
/// has no cameras, so the caller falls through to the host list.
fn open_platform_camera(constraint: &Value) -> Option<Result<Value, Value>> {
    let cameras = platform_cameras();
    if cameras.is_empty() {
        return None;
    }
    let prefs = match video_prefs(constraint) {
        Ok(prefs) => prefs,
        Err(error) => return Some(Err(error)),
    };
    let chosen = match choose_camera(&cameras, constraint, &prefs) {
        Ok(chosen) => chosen,
        Err(error) => return Some(Err(error)),
    };
    if !crate::capability_gate::is_granted("camera") {
        return Some(Err(crate::capability_gate::not_allowed("camera")));
    }
    if let Err(error) = crate::camera::prepare_for_capture() {
        return Some(Err(camera_failure(error)));
    }
    let device = chosen.0.clone();
    let camera = chosen.1.clone();
    match crate::camera::open_camera(&camera, &prefs) {
        Ok(opened) => {
            let track = track_value("video", &device.label);
            crate::camera::bind_track(
                &track.get_property("id").to_js_string(),
                opened,
                device.device_id,
                device.group_id,
            );
            Some(Ok(track))
        }
        Err(error) => Some(Err(camera_failure(error))),
    }
}

fn get_user_media(constraints: Value) -> Value {
    if PERMISSION_DENIED.with(Cell::get) {
        return w3cos_core::promise::reject(vec![named_error(
            "NotAllowedError",
            "Camera or microphone permission denied",
        )]);
    }
    let wants_audio = requested(&constraints, "audio");
    let wants_video = requested(&constraints, "video");
    if !wants_audio && !wants_video {
        return w3cos_core::promise::reject(vec![named_error(
            "TypeError",
            "At least one of audio or video must be requested",
        )]);
    }
    let devices = DEVICES.with(|devices| devices.borrow().clone());
    let mut tracks = Vec::new();
    for (requested, device_kind, track_kind) in [
        (wants_audio, "audioinput", "audio"),
        (wants_video, "videoinput", "video"),
    ] {
        if !requested {
            continue;
        }
        let constraint = constraints.get_property(track_kind);
        let exact_id = exact_device_id(constraint.clone());
        if track_kind == "audio" {
            match open_platform_microphone(&constraint) {
                Some(Ok(track)) => {
                    tracks.push(track);
                    continue;
                }
                Some(Err(error)) => return reject_opened(&mut tracks, error),
                None => {}
            }
        }
        if track_kind == "video" {
            match open_platform_camera(&constraint) {
                Some(Ok(track)) => {
                    tracks.push(track);
                    continue;
                }
                Some(Err(error)) => return reject_opened(&mut tracks, error),
                None => {}
            }
        }
        let device = devices.iter().find(|device| {
            device.kind == device_kind
                && exact_id
                    .as_ref()
                    .is_none_or(|device_id| &device.device_id == device_id)
        });
        let Some(device) = device else {
            if exact_id.is_some() {
                return reject_opened(
                    &mut tracks,
                    overconstrained_error(
                        "deviceId",
                        &format!("No {track_kind} input satisfies the exact deviceId constraint"),
                    ),
                );
            }
            return reject_opened(
                &mut tracks,
                named_error(
                    "NotFoundError",
                    &format!("No {track_kind} input device is available"),
                ),
            );
        };
        tracks.push(track_value(track_kind, &device.label));
    }
    w3cos_core::promise::resolve(vec![stream_value(tracks)])
}

fn supported_constraints() -> Value {
    Value::object(
        [
            "aspectRatio",
            "autoGainControl",
            "channelCount",
            "deviceId",
            "displaySurface",
            "echoCancellation",
            "facingMode",
            "frameRate",
            "groupId",
            "height",
            "latency",
            "noiseSuppression",
            "sampleRate",
            "sampleSize",
            "width",
        ]
        .into_iter()
        .map(|name| (name.to_string(), Value::Bool(true)))
        .collect(),
    )
}

pub fn media_devices_value() -> Value {
    let value = Value::object(HashMap::from([("ondevicechange".to_string(), Value::Null)]));
    crate::web_events::event_target_class().call(value.clone(), vec![]);
    register_weak_realm_object(&MEDIA_DEVICE_TARGETS, &value);
    if DEVICE_FINGERPRINT.with(|slot| slot.borrow().is_none()) {
        take_device_snapshot();
    }
    value.set_property(
        "enumerateDevices",
        realm_media_function(|_, _| {
            let mut devices = DEVICES.with(|devices| {
                devices
                    .borrow()
                    .iter()
                    .map(device_value)
                    .collect::<Vec<_>>()
            });
            let cameras = platform_cameras();
            if crate::capability_gate::is_granted("camera") {
                devices.extend(
                    cameras
                        .iter()
                        .map(|(device, camera)| listed_camera_value(device, camera)),
                );
            } else if !cameras.is_empty() {
                // Media Capture and Streams: before permission, expose one
                // device per kind with empty identifiers and label.
                devices.push(device_value(&MediaDevice {
                    device_id: String::new(),
                    kind: "videoinput".into(),
                    label: String::new(),
                    group_id: String::new(),
                }));
            }
            let mics = platform_microphones();
            if crate::capability_gate::is_granted("microphone") {
                devices.extend(mics.iter().map(|(device, _)| device_value(device)));
            } else if !mics.is_empty() {
                devices.push(device_value(&MediaDevice {
                    device_id: String::new(),
                    kind: "audioinput".into(),
                    label: String::new(),
                    group_id: String::new(),
                }));
            }
            let speakers = platform_speakers();
            if crate::capability_gate::is_granted("speaker-selection")
                || crate::capability_gate::is_granted("microphone")
            {
                devices.extend(speakers.iter().map(|(device, _)| device_value(device)));
            } else if !speakers.is_empty() {
                devices.push(device_value(&MediaDevice {
                    device_id: String::new(),
                    kind: "audiooutput".into(),
                    label: String::new(),
                    group_id: String::new(),
                }));
            }
            w3cos_core::promise::resolve(vec![Value::array(devices)])
        }),
    );
    value.set_property(
        "getUserMedia",
        realm_media_function(|_, args| get_user_media(args.first().cloned().unwrap_or_default())),
    );
    value.set_property(
        "getSupportedConstraints",
        realm_media_function(|_, _| supported_constraints()),
    );
    value.set_property(
        "getDisplayMedia",
        realm_media_function(|_, args| {
            let constraints = args.first().cloned().unwrap_or(Value::Undefined);
            if constraints
                .get_property("video")
                .strict_eq(&Value::Bool(false))
            {
                return w3cos_core::promise::reject(vec![named_error(
                    "TypeError",
                    "getDisplayMedia requires a video track",
                )]);
            }
            if let Some(rejected) = crate::capability_gate::reject_unless_granted("display-capture")
            {
                return rejected;
            }
            match crate::platform_host::capture_display() {
                Ok(image) => {
                    let track =
                        track_value("video", &format!("screen {}x{}", image.width, image.height));
                    store_capture_frame(
                        &track.get_property("id").to_js_string(),
                        image.width,
                        image.height,
                        image.png,
                    );
                    w3cos_core::promise::resolve(vec![stream_value(vec![track])])
                }
                Err(message) => {
                    w3cos_core::promise::reject(vec![named_error("NotSupportedError", &message)])
                }
            }
        }),
    );
    value.set_property(
        "selectAudioOutput",
        realm_media_function(|_, _| {
            static WARNING: Once = Once::new();
            WARNING.call_once(|| {
                eprintln!(
                    "[w3cos] warning: selectAudioOutput requires a host audio-output picker and \
                     permission adapter"
                );
            });
            w3cos_core::promise::reject(vec![named_error(
                "NotFoundError",
                "No selectable audio-output device adapter is configured",
            )])
        }),
    );
    value.set_property(
        "setCaptureHandleConfig",
        realm_media_function(|_, _| {
            static WARNING: Once = Once::new();
            WARNING.call_once(|| {
                eprintln!(
                    "[w3cos] warning: MediaDevices.setCaptureHandleConfig() is accepted for \
                     compatibility; capture-handle publication requires a host adapter"
                );
            });
            Value::Undefined
        }),
    );
    w3cos_core::class::set_prototype_of(&value, &media_devices_class().get_property("prototype"));
    value
}

pub fn set_devices(devices: Vec<MediaDevice>) {
    DEVICES.with(|current| *current.borrow_mut() = devices);
}

pub fn set_permission_denied(denied: bool) {
    PERMISSION_DENIED.with(|permission| permission.set(denied));
}

pub fn reset() {
    crate::audio_input::reset_tracks();
    crate::audio_input::reset_overrides();
    crate::audio_device::reset_overrides();
    crate::camera::reset_tracks();
    crate::camera::reset_overrides();
    DEVICES.with(|devices| devices.borrow_mut().clear());
    TRACK_GENERATORS.with(|generators| generators.borrow_mut().clear());
    PERMISSION_DENIED.with(|permission| permission.set(false));
    CAPTURED_FRAMES.with(|frames| frames.borrow_mut().clear());
    NEXT_TRACK_ID.with(|next| next.set(1));
    let preview_nodes = VIDEO_PREVIEWS.with(|previews| {
        previews
            .borrow()
            .iter()
            .map(|preview| preview.node)
            .collect::<Vec<_>>()
    });
    for node in preview_nodes {
        forget_video_preview(node);
    }
    let audio_nodes = AUDIO_PREVIEWS.with(|previews| {
        previews
            .borrow()
            .iter()
            .map(|preview| preview.node)
            .collect::<Vec<_>>()
    });
    for node in audio_nodes {
        forget_audio_preview(node);
    }
    MEDIA_DEVICE_TARGETS.with(|targets| targets.borrow_mut().clear());
    DEVICE_FINGERPRINT.with(|slot| *slot.borrow_mut() = None);
    LAST_DEVICECHANGE.with(|last| last.set(None));
    for slot in [
        &MEDIA_STREAM_CLASS,
        &MEDIA_STREAM_TRACK_CLASS,
        &MEDIA_DEVICE_INFO_CLASS,
        &INPUT_DEVICE_INFO_CLASS,
        &MEDIA_DEVICES_CLASS,
        &OVERCONSTRAINED_ERROR_CLASS,
        &MEDIA_STREAM_TRACK_GENERATOR_CLASS,
        &MEDIA_STREAM_TRACK_PROCESSOR_CLASS,
    ] {
        slot.with(|slot| {
            slot.borrow_mut().take();
        });
    }
    MEDIA_STATS_CLASSES.with(|classes| classes.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    fn devices() -> Vec<MediaDevice> {
        vec![
            MediaDevice {
                device_id: "mic".into(),
                kind: "audioinput".into(),
                label: "Virtual microphone".into(),
                group_id: "virtual".into(),
            },
            MediaDevice {
                device_id: "camera".into(),
                kind: "videoinput".into(),
                label: "Virtual camera".into(),
                group_id: "virtual".into(),
            },
        ]
    }

    #[test]
    fn media_device_info_exposes_browser_prototype_shape() {
        let class = media_device_info_class();
        let prototype = class.get_property("prototype");
        for property in ["deviceId", "groupId", "kind", "label"] {
            assert!(prototype.get_property(property).is_undefined());
        }
        assert!(prototype.get_property("toJSON").is_function());
        let input = device_value(&devices()[0]);
        assert!(w3cos_core::class::instance_of(
            &input,
            &input_device_info_class()
        ));
        assert!(w3cos_core::class::instance_of(
            &input,
            &media_device_info_class()
        ));
        assert!(input.call_method("getCapabilities", vec![]).is_object());
    }

    #[test]
    fn generated_video_frames_flow_through_track_processors() {
        reset();
        let generator = w3cos_core::class::construct(
            &media_stream_track_generator_class(),
            vec![Value::object(HashMap::from([(
                "kind".into(),
                Value::string("video"),
            )]))],
        );
        assert!(w3cos_core::class::instance_of(
            &generator,
            &media_stream_track_class()
        ));
        let processor = w3cos_core::class::construct(
            &media_stream_track_processor_class(),
            vec![Value::object(HashMap::from([(
                "track".into(),
                generator.clone(),
            )]))],
        );
        let reader = processor
            .get_property("readable")
            .call_method("getReader", vec![]);
        let writer = generator
            .get_property("writable")
            .call_method("getWriter", vec![]);
        let frame = w3cos_core::class::construct(
            &crate::webcodecs_web::class_for("VideoFrame"),
            vec![
                w3cos_core::binary::typed_array_value(
                    (0..4).map(|value| Value::Number(value as f64)).collect(),
                ),
                Value::object(HashMap::from([
                    ("codedHeight".into(), Value::Number(1.0)),
                    ("codedWidth".into(), Value::Number(1.0)),
                    ("format".into(), Value::string("RGBA")),
                    ("timestamp".into(), Value::Number(0.0)),
                ])),
            ],
        );
        writer.call_method("write", vec![frame.clone()]);
        let delivered = Rc::new(RefCell::new(Value::Undefined));
        let delivered_for_callback = Rc::clone(&delivered);
        reader.call_method("read", vec![]).call_method(
            "then",
            vec![Value::function(move |_, args| {
                *delivered_for_callback.borrow_mut() = args[0].get_property("value");
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        assert!(*delivered.borrow() == frame);
        assert_eq!(processor.get_property("totalFrames").to_number(), 1.0);
        assert_eq!(processor.get_property("discardedFrames").to_number(), 0.0);
        let stats = generator.get_property("stats");
        assert!(w3cos_core::class::instance_of(
            &stats,
            &media_stats_class("MediaStreamTrackVideoStats")
        ));
        assert_eq!(stats.get_property("totalFrames").to_number(), 1.0);
        assert_eq!(
            stats
                .call_method("toJSON", vec![])
                .get_property("deliveredFrames")
                .to_number(),
            1.0
        );
    }

    fn pcm_from_audio_data(audio: &Value) -> Vec<f32> {
        let size = audio.call_method("allocationSize", vec![]).to_number() as usize;
        let destination =
            w3cos_core::binary::typed_array_value((0..size).map(|_| Value::Number(0.0)).collect());
        audio.call_method("copyTo", vec![destination.clone()]);
        w3cos_core::binary::bytes_of(&destination)
            .unwrap()
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
            .collect()
    }

    fn processor_for_track(track: Value) -> Value {
        w3cos_core::class::construct(
            &media_stream_track_processor_class(),
            vec![Value::object(HashMap::from([("track".into(), track)]))],
        )
    }

    #[test]
    fn microphone_pcm_reaches_track_processor_as_audio_data() {
        reset();
        crate::capability_gate::reset();
        let mic = fixture_mic("media-test:processor", "Processor Microphone", true);
        crate::audio_input::set_microphone_override(Some(vec![mic.clone()]));
        crate::audio_input::push_microphone_samples(&mic.device_key, &[0.25, -0.5, 0.125, -0.125]);
        crate::capability_gate::grant("microphone");
        let (ok, stream) = settle(media_devices_value().call_method(
            "getUserMedia",
            vec![Value::object(HashMap::from([(
                "audio".into(),
                Value::Bool(true),
            )]))],
        ));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let track = stream
            .call_method("getAudioTracks", vec![])
            .get_property("0");
        let processor = processor_for_track(track.clone());
        let reader = processor
            .get_property("readable")
            .call_method("getReader", vec![]);
        let (ok, read) = settle(reader.call_method("read", vec![]));
        assert!(ok, "{}", read.get_property("message").to_js_string());
        let audio = read.get_property("value");
        assert!(w3cos_core::class::instance_of(
            &audio,
            &crate::webcodecs_web::class_for("AudioData")
        ));
        assert_eq!(audio.get_property("format").to_js_string(), "f32");
        assert_eq!(audio.get_property("numberOfChannels").to_number(), 1.0);
        assert_eq!(audio.get_property("numberOfFrames").to_number(), 4.0);
        assert_eq!(audio.get_property("sampleRate").to_number(), 8_000.0);
        assert_eq!(audio.get_property("timestamp").to_number(), 0.0);
        assert_eq!(pcm_from_audio_data(&audio), vec![0.25, -0.5, 0.125, -0.125]);
        assert_eq!(processor.get_property("totalFrames").to_number(), 1.0);
        assert_eq!(processor.get_property("discardedFrames").to_number(), 0.0);
        crate::audio_input::push_microphone_samples(&mic.device_key, &[0.5]);
        let (ok, next) = settle(reader.call_method("read", vec![]));
        assert!(ok, "{}", next.get_property("message").to_js_string());
        assert_eq!(pcm_from_audio_data(&next.get_property("value")), vec![0.5]);
        assert_eq!(processor.get_property("totalFrames").to_number(), 2.0);
        track.call_method("stop", vec![]);
        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn track_processor_does_not_invent_audio_without_pcm() {
        reset();
        crate::capability_gate::reset();
        let video = processor_for_track(track_value("video", "no camera"));
        let settled = Rc::new(Cell::new(false));
        let settled_for_callback = Rc::clone(&settled);
        video
            .get_property("readable")
            .call_method("getReader", vec![])
            .call_method("read", vec![])
            .call_method(
                "then",
                vec![Value::function(move |_, _| {
                    settled_for_callback.set(true);
                    Value::Undefined
                })],
            );
        crate::jsdom::drain_microtasks();
        assert!(!settled.get());
        assert_eq!(video.get_property("totalFrames").to_number(), 0.0);

        set_devices(devices());
        crate::capability_gate::grant("microphone");
        let (ok, stream) = settle(media_devices_value().call_method(
            "getUserMedia",
            vec![Value::object(HashMap::from([(
                "audio".into(),
                Value::Bool(true),
            )]))],
        ));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let host_track = stream
            .call_method("getAudioTracks", vec![])
            .get_property("0");
        assert!(
            crate::audio_input::source_for_track(&host_track.get_property("id").to_js_string())
                .is_none()
        );
        let host = processor_for_track(host_track);
        let host_settled = Rc::new(Cell::new(false));
        let host_settled_for_callback = Rc::clone(&host_settled);
        host.get_property("readable")
            .call_method("getReader", vec![])
            .call_method("read", vec![])
            .call_method(
                "then",
                vec![Value::function(move |_, _| {
                    host_settled_for_callback.set(true);
                    Value::Undefined
                })],
            );
        crate::jsdom::drain_microtasks();
        assert!(!host_settled.get());
        assert_eq!(host.get_property("totalFrames").to_number(), 0.0);
        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn audio_and_playback_stats_use_neutral_resettable_records() {
        let track = track_value("audio", "microphone");
        let stats = track.get_property("stats");
        assert!(w3cos_core::class::instance_of(
            &stats,
            &media_stats_class("MediaStreamTrackAudioStats")
        ));
        stats.set_property("latency", Value::Number(0.25));
        stats.set_property("maximumLatency", Value::Number(0.5));
        stats.call_method("resetLatency", vec![]);
        assert_eq!(stats.get_property("latency").to_number(), 0.0);
        assert_eq!(stats.get_property("maximumLatency").to_number(), 0.0);

        let playback = media_stats_value("AudioPlaybackStats");
        assert!(w3cos_core::class::instance_of(
            &playback,
            &media_stats_class("AudioPlaybackStats")
        ));
        assert_eq!(
            playback
                .call_method("toJSON", vec![])
                .get_property("underrunEvents")
                .to_number(),
            0.0
        );
    }

    #[test]
    fn user_media_resolves_stream_and_tracks_can_stop() {
        reset();
        set_devices(devices());
        let result = Rc::new(RefCell::new(Value::Undefined));
        let capture = result.clone();
        media_devices_value()
            .call_method(
                "getUserMedia",
                vec![Value::object(HashMap::from([
                    ("audio".to_string(), Value::Bool(true)),
                    ("video".to_string(), Value::Bool(true)),
                ]))],
            )
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    *capture.borrow_mut() = args.first().cloned().unwrap_or_default();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        let stream = result.borrow().clone();
        assert_eq!(
            stream
                .call_method("getTracks", vec![])
                .get_property("length"),
            2.into()
        );
        assert!(stream.get_property("active").to_bool());
        for track in stream.call_method("getTracks", vec![]).iter() {
            track.call_method("stop", vec![]);
        }
        assert!(!stream.get_property("active").to_bool());
    }

    #[test]
    fn exposes_constraints_and_explicit_host_dependent_capture_failures() {
        let media = media_devices_value();
        let constraints = media.call_method("getSupportedConstraints", vec![]);
        assert!(constraints.get_property("width").to_bool());
        assert!(constraints.get_property("echoCancellation").to_bool());

        let errors = Rc::new(RefCell::new(Vec::new()));
        for (method, args) in [
            (
                "getDisplayMedia",
                vec![Value::object(HashMap::from([(
                    "video".into(),
                    Value::Bool(false),
                )]))],
            ),
            ("getDisplayMedia", vec![Value::object(HashMap::new())]),
            ("selectAudioOutput", vec![]),
        ] {
            let errors_for_handler = Rc::clone(&errors);
            media.call_method(method, args).call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    errors_for_handler
                        .borrow_mut()
                        .push(args[0].get_property("name").to_js_string());
                    Value::Undefined
                })],
            );
        }
        crate::jsdom::drain_microtasks();
        assert_eq!(
            &*errors.borrow(),
            &["TypeError", "NotAllowedError", "NotFoundError"]
        );
    }

    #[test]
    fn media_classes_resources_and_callbacks_are_realm_owned() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        let old_media_class = media_devices_class();
        let old_stream_class = media_stream_class();
        let old_track_class = media_stream_track_class();
        let old_stats_class = media_stats_class("MediaStreamTrackVideoStats");
        assert!(old_media_class.strict_eq(&media_devices_class()));
        assert!(old_stream_class.strict_eq(&media_stream_class()));
        assert!(old_track_class.strict_eq(&media_stream_track_class()));
        assert!(old_stats_class.strict_eq(&media_stats_class("MediaStreamTrackVideoStats")));

        let media = media_devices_value();
        let supported_constraints = media.get_property("getSupportedConstraints");
        let track = track_value("video", "old camera");
        let stop = track.get_property("stop");
        let stream = stream_value(vec![track.clone()]);
        let get_tracks = stream.get_property("getTracks");
        let callback_marker = Rc::new(());
        let callback_marker_weak = Rc::downgrade(&callback_marker);
        media.set_property(
            "ondevicechange",
            Value::function(move |_, _| {
                let _ = &callback_marker;
                Value::Undefined
            }),
        );

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        assert!(!old_media_class.strict_eq(&media_devices_class()));
        assert!(!old_stream_class.strict_eq(&media_stream_class()));
        assert!(!old_track_class.strict_eq(&media_stream_track_class()));
        assert!(!old_stats_class.strict_eq(&media_stats_class("MediaStreamTrackVideoStats")));
        for class in [
            old_media_class,
            old_stream_class,
            old_track_class,
            old_stats_class,
        ] {
            assert!(class.call(Value::Undefined, vec![]).is_undefined());
        }
        assert!(
            supported_constraints
                .call(Value::Undefined, vec![])
                .is_undefined()
        );
        assert!(stop.call(track, vec![]).is_undefined());
        assert!(get_tracks.call(stream, vec![]).is_undefined());
        assert!(media.get_property("ondevicechange").is_undefined());
        assert!(callback_marker_weak.upgrade().is_none());
    }

    #[test]
    fn missing_adapter_rejects_with_not_found_error() {
        reset();
        let error = Rc::new(RefCell::new(String::new()));
        let capture = error.clone();
        media_devices_value()
            .call_method(
                "getUserMedia",
                vec![Value::object(HashMap::from([(
                    "video".to_string(),
                    Value::Bool(true),
                )]))],
            )
            .call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    *capture.borrow_mut() = args[0].get_property("name").to_js_string();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        assert_eq!(&*error.borrow(), "NotFoundError");
    }

    #[test]
    fn exact_device_constraint_rejects_with_overconstrained_error() {
        reset();
        set_devices(devices());
        let error = Rc::new(RefCell::new(Value::Undefined));
        let capture = Rc::clone(&error);
        media_devices_value()
            .call_method(
                "getUserMedia",
                vec![Value::object(HashMap::from([(
                    "audio".to_string(),
                    Value::object(HashMap::from([(
                        "deviceId".to_string(),
                        Value::object(HashMap::from([(
                            "exact".to_string(),
                            Value::string("missing-microphone"),
                        )])),
                    )])),
                )]))],
            )
            .call_method(
                "catch",
                vec![Value::function(move |_, args| {
                    *capture.borrow_mut() = args[0].clone();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        let error = error.borrow().clone();
        assert!(w3cos_core::class::instance_of(
            &error,
            &overconstrained_error_class()
        ));
        assert_eq!(
            error.get_property("name").to_js_string(),
            "OverconstrainedError"
        );
        assert_eq!(error.get_property("constraint").to_js_string(), "deviceId");
    }

    fn settle(promise: Value) -> (bool, Value) {
        let result = Rc::new(RefCell::new((false, Value::Undefined)));
        let fulfilled = Rc::clone(&result);
        let rejected = Rc::clone(&result);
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

    fn platform_camera() -> crate::platform_host::CameraInfo {
        crate::platform_host::CameraInfo {
            label: "Integrated Camera".into(),
            device_key: "v4l2:usb-0000:00:14.0-5:Integrated Camera:/dev/video0".into(),
            group_key: "v4l2:usb-0000:00:14.0-5".into(),
            path: "/dev/video0".into(),
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(width, height, image::Rgb([10, 20, 30]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    fn video(constraints: Value) -> Value {
        Value::object(HashMap::from([("video".to_string(), constraints)]))
    }

    #[test]
    fn platform_cameras_enumerate_behind_permission_and_capture_frames() {
        reset();
        crate::capability_gate::reset();
        crate::platform_host::reset_overrides();
        crate::platform_host::set_camera_override(Some(vec![platform_camera()]));
        crate::platform_host::set_camera_frame_override(Some(crate::platform_host::CameraFrame {
            width: 4,
            height: 3,
            png: png(4, 3),
        }));
        let media = media_devices_value();

        let (ok, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert!(ok);
        assert_eq!(listed.get_property("length").to_number(), 1.0);
        let hidden = listed.get_property("0");
        assert_eq!(hidden.get_property("kind").to_js_string(), "videoinput");
        assert_eq!(hidden.get_property("label").to_js_string(), "");
        assert_eq!(hidden.get_property("deviceId").to_js_string(), "");

        let (ok, error) = settle(media.call_method("getUserMedia", vec![video(Value::Bool(true))]));
        assert!(!ok);
        assert_eq!(error.get_property("name").to_js_string(), "NotAllowedError");

        crate::capability_gate::grant("camera");
        let (_, listed) = settle(media.call_method("enumerateDevices", vec![]));
        let device = listed.get_property("0");
        assert_eq!(
            device.get_property("label").to_js_string(),
            "Integrated Camera"
        );
        let device_id = device.get_property("deviceId").to_js_string();
        assert_eq!(device_id.len(), 64);
        assert_ne!(device_id, device.get_property("groupId").to_js_string());
        assert!(w3cos_core::class::instance_of(
            &device,
            &input_device_info_class()
        ));

        let constraints = Value::object(HashMap::from([
            (
                "width".to_string(),
                Value::object(HashMap::from([(
                    "ideal".to_string(),
                    Value::Number(1280.0),
                )])),
            ),
            (
                "deviceId".to_string(),
                Value::object(HashMap::from([(
                    "exact".to_string(),
                    Value::string(&device_id),
                )])),
            ),
        ]));
        let (ok, stream) = settle(media.call_method("getUserMedia", vec![video(constraints)]));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let track = stream
            .call_method("getVideoTracks", vec![])
            .get_property("0");
        assert_eq!(
            track.get_property("label").to_js_string(),
            "Integrated Camera"
        );
        let settings = track.call_method("getSettings", vec![]);
        assert_eq!(settings.get_property("deviceId").to_js_string(), device_id);
        assert_eq!(settings.get_property("width").to_number(), 4.0);
        assert_eq!(settings.get_property("height").to_number(), 3.0);
        assert!(settings.get_property("displaySurface").is_undefined());
        let id = track.get_property("id").to_js_string();
        assert_eq!(captured_frame(&id).map(|(w, h, _)| (w, h)), Some((4, 3)));

        let mismatch = video(Value::object(HashMap::from([(
            "deviceId".to_string(),
            Value::object(HashMap::from([(
                "exact".to_string(),
                Value::string("nope"),
            )])),
        )])));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![mismatch]));
        assert!(!ok);
        assert_eq!(
            error.get_property("name").to_js_string(),
            "OverconstrainedError"
        );

        // No microphone override: audio requests still need a host device.
        let both = Value::object(HashMap::from([
            ("audio".to_string(), Value::Bool(true)),
            ("video".to_string(), Value::Bool(true)),
        ]));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![both]));
        assert!(!ok);
        assert_eq!(error.get_property("name").to_js_string(), "NotFoundError");

        crate::platform_host::set_camera_frame_override(None);
        let (ok, error) = settle(media.call_method("getUserMedia", vec![video(Value::Bool(true))]));
        assert!(!ok);
        assert_eq!(
            error.get_property("name").to_js_string(),
            "NotReadableError"
        );

        crate::platform_host::reset_overrides();
        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn host_registered_cameras_take_precedence_over_platform_cameras() {
        reset();
        crate::platform_host::reset_overrides();
        crate::platform_host::set_camera_override(Some(vec![platform_camera()]));
        set_devices(devices());
        let (_, listed) = settle(media_devices_value().call_method("enumerateDevices", vec![]));
        assert_eq!(
            listed.get_property("length").to_number(),
            devices().len() as f64
        );
        crate::platform_host::reset_overrides();
        reset();
    }

    fn mock_camera(
        label: &str,
        key: &str,
        facing: crate::camera::Facing,
        modes: Vec<crate::camera::VideoMode>,
    ) -> crate::camera::CameraDevice {
        crate::camera::CameraDevice {
            label: label.into(),
            device_key: key.into(),
            group_key: format!("group:{key}"),
            path: std::path::PathBuf::new(),
            facing,
            modes,
            index: 0,
            backend: crate::camera::Backend::Mock,
        }
    }

    #[test]
    fn platform_camera_constraints_permission_frames_and_processor() {
        reset();
        crate::capability_gate::reset();
        crate::platform_host::reset_overrides();
        let front = mock_camera(
            "Front Camera",
            "mock:front",
            crate::camera::Facing::User,
            vec![
                crate::camera::VideoMode::discrete(640, 480, 30.0),
                crate::camera::VideoMode::discrete(320, 240, 15.0),
            ],
        );
        let back = mock_camera(
            "Back Camera",
            "mock:back",
            crate::camera::Facing::Environment,
            vec![crate::camera::VideoMode::discrete(1280, 720, 30.0)],
        );
        crate::camera::set_devices(Some(vec![front, back]));
        let media = media_devices_value();

        let (ok, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert!(ok);
        assert_eq!(listed.get_property("length").to_number(), 1.0);
        assert_eq!(
            listed
                .get_property("0")
                .get_property("deviceId")
                .to_js_string(),
            ""
        );

        let (ok, error) = settle(media.call_method("getUserMedia", vec![video(Value::Bool(true))]));
        assert!(!ok);
        assert_eq!(error.get_property("name").to_js_string(), "NotAllowedError");
        assert_eq!(crate::camera::live_track_count(), 0);

        crate::capability_gate::grant("camera");
        crate::camera::set_platform_authorization(Some(crate::camera::PlatformAuth::Denied));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![video(Value::Bool(true))]));
        assert!(!ok);
        assert_eq!(error.get_property("name").to_js_string(), "NotAllowedError");
        assert!(
            error
                .get_property("message")
                .to_js_string()
                .contains("NSCameraUsageDescription")
        );
        assert_eq!(crate::camera::live_track_count(), 0);

        crate::camera::set_platform_authorization(Some(crate::camera::PlatformAuth::Authorized));
        let (_, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert_eq!(listed.get_property("length").to_number(), 2.0);
        let device = listed.get_property("0");
        assert_eq!(device.get_property("label").to_js_string(), "Front Camera");
        let device_id = device.get_property("deviceId").to_js_string();
        assert_eq!(device_id.len(), 64);
        let caps = device.call_method("getCapabilities", vec![]);
        assert_eq!(
            caps.get_property("width").get_property("min").to_number(),
            320.0
        );
        assert_eq!(
            caps.get_property("width").get_property("max").to_number(),
            640.0
        );
        assert_eq!(
            caps.get_property("facingMode")
                .get_property("0")
                .to_js_string(),
            "user"
        );

        let exact_width = video(Value::object(HashMap::from([(
            "width".into(),
            Value::object(HashMap::from([("exact".into(), Value::Number(9999.0))])),
        )])));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![exact_width]));
        assert!(!ok);
        assert_eq!(error.get_property("constraint").to_js_string(), "width");

        let exact_facing = video(Value::object(HashMap::from([(
            "facingMode".into(),
            Value::object(HashMap::from([("exact".into(), Value::string("left"))])),
        )])));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![exact_facing]));
        assert!(!ok);
        assert_eq!(
            error.get_property("constraint").to_js_string(),
            "facingMode"
        );

        let pixels = vec![7u8, 8, 9, 255].repeat(640 * 480);
        crate::camera::push_frame("mock:front", 640, 480, pixels);
        let constraints = Value::object(HashMap::from([
            (
                "width".into(),
                Value::object(HashMap::from([("ideal".into(), Value::Number(1000.0))])),
            ),
            (
                "frameRate".into(),
                Value::object(HashMap::from([("ideal".into(), Value::Number(30.0))])),
            ),
            ("facingMode".into(), Value::string("user")),
        ]));
        let (ok, stream) = settle(media.call_method("getUserMedia", vec![video(constraints)]));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let track = stream
            .call_method("getVideoTracks", vec![])
            .get_property("0");
        let settings = track.call_method("getSettings", vec![]);
        assert_eq!(settings.get_property("deviceId").to_js_string(), device_id);
        assert_eq!(settings.get_property("width").to_number(), 640.0);
        assert_eq!(settings.get_property("height").to_number(), 480.0);
        assert_eq!(settings.get_property("frameRate").to_number(), 30.0);
        assert_eq!(settings.get_property("facingMode").to_js_string(), "user");
        assert!(settings.get_property("displaySurface").is_undefined());
        let track_caps = track.call_method("getCapabilities", vec![]);
        assert_eq!(
            track_caps
                .get_property("height")
                .get_property("max")
                .to_number(),
            480.0
        );

        let capture = w3cos_core::class::construct(
            &crate::media_recording_web::image_capture_class(),
            vec![track.clone()],
        );
        let (ok, image) = settle(capture.call_method("grabFrame", vec![]));
        assert!(ok, "{}", image.get_property("message").to_js_string());
        assert_eq!(image.get_property("width").to_number(), 640.0);
        assert_eq!(image.get_property("height").to_number(), 480.0);
        let (ok, blob) = settle(capture.call_method("takePhoto", vec![]));
        assert!(ok, "{}", blob.get_property("message").to_js_string());
        assert!(blob.get_property("size").to_number() > 8.0);
        assert_eq!(blob.get_property("type").to_js_string(), "image/png");

        let processor = w3cos_core::class::construct(
            &media_stream_track_processor_class(),
            vec![Value::object(HashMap::from([(
                "track".into(),
                track.clone(),
            )]))],
        );
        let (ok, read) = settle(
            processor
                .get_property("readable")
                .call_method("getReader", vec![])
                .call_method("read", vec![]),
        );
        assert!(ok, "{}", read.get_property("message").to_js_string());
        let frame = read.get_property("value");
        assert_eq!(frame.get_property("codedWidth").to_number(), 640.0);
        assert_eq!(frame.get_property("codedHeight").to_number(), 480.0);
        assert_eq!(frame.get_property("format").to_js_string(), "RGBA");
        assert_eq!(processor.get_property("totalFrames").to_number(), 1.0);

        let cloned = track.call_method("clone", vec![]);
        assert_eq!(crate::camera::live_track_count(), 2);
        assert_eq!(
            cloned
                .call_method("getSettings", vec![])
                .get_property("width")
                .to_number(),
            640.0
        );
        track.call_method("stop", vec![]);
        assert_eq!(track.get_property("readyState").to_js_string(), "ended");
        assert_eq!(crate::camera::live_track_count(), 1);
        assert!(captured_frame(&cloned.get_property("id").to_js_string()).is_some());
        cloned.call_method("stop", vec![]);
        assert_eq!(crate::camera::live_track_count(), 0);

        let environment = video(Value::object(HashMap::from([(
            "facingMode".into(),
            Value::object(HashMap::from([(
                "exact".into(),
                Value::string("environment"),
            )])),
        )])));
        let (ok, back_stream) = settle(media.call_method("getUserMedia", vec![environment]));
        assert!(ok, "{}", back_stream.get_property("message").to_js_string());
        let back_track = back_stream
            .call_method("getVideoTracks", vec![])
            .get_property("0");
        assert_eq!(
            back_track.get_property("label").to_js_string(),
            "Back Camera"
        );
        assert_eq!(
            back_track
                .call_method("getSettings", vec![])
                .get_property("width")
                .to_number(),
            1280.0
        );
        back_track.call_method("stop", vec![]);
        assert_eq!(crate::camera::live_track_count(), 0);

        crate::capability_gate::reset();
        reset();
    }

    fn fixture_mic(key: &str, label: &str, default: bool) -> crate::audio_input::MicrophoneInfo {
        crate::audio_input::MicrophoneInfo {
            label: label.into(),
            device_key: key.into(),
            group_key: format!("group:{key}"),
            sample_rate: 8_000,
            channels: 1,
            is_default: default,
        }
    }

    #[test]
    fn platform_microphones_enumerate_behind_permission_and_open_a_live_track() {
        reset();
        crate::capability_gate::reset();
        let primary = fixture_mic("media-test:default", "Fixture Microphone", true);
        let other = fixture_mic("media-test:other", "Other Microphone", false);
        crate::audio_input::set_microphone_override(Some(vec![primary.clone(), other.clone()]));
        let media = media_devices_value();

        let (ok, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert!(ok);
        assert_eq!(listed.get_property("length").to_number(), 1.0);
        let hidden = listed.get_property("0");
        assert_eq!(hidden.get_property("kind").to_js_string(), "audioinput");
        assert_eq!(hidden.get_property("label").to_js_string(), "");
        assert_eq!(hidden.get_property("deviceId").to_js_string(), "");

        let audio =
            |constraints: Value| Value::object(HashMap::from([("audio".to_string(), constraints)]));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![audio(Value::Bool(true))]));
        assert!(!ok);
        assert_eq!(error.get_property("name").to_js_string(), "NotAllowedError");
        assert_eq!(crate::audio_input::live_track_count(), 0);

        crate::capability_gate::grant("microphone");
        let (_, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert_eq!(listed.get_property("length").to_number(), 2.0);
        let device = listed.get_property("0");
        assert_eq!(
            device.get_property("label").to_js_string(),
            "Fixture Microphone"
        );
        let device_id = device.get_property("deviceId").to_js_string();
        assert_eq!(device_id.len(), 64);
        assert_ne!(device_id, device.get_property("groupId").to_js_string());
        assert!(w3cos_core::class::instance_of(
            &device,
            &input_device_info_class()
        ));

        let (ok, stream) =
            settle(media.call_method("getUserMedia", vec![audio(Value::Bool(true))]));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let track = stream
            .call_method("getAudioTracks", vec![])
            .get_property("0");
        assert_eq!(track.get_property("readyState").to_js_string(), "live");
        assert!(track.get_property("enabled").to_bool());
        let settings = track.call_method("getSettings", vec![]);
        assert_eq!(settings.get_property("deviceId").to_js_string(), device_id);
        assert_eq!(settings.get_property("sampleRate").to_number(), 8_000.0);
        assert_eq!(settings.get_property("channelCount").to_number(), 1.0);
        let track_id = track.get_property("id").to_js_string();
        assert!(crate::audio_input::source_for_track(&track_id).is_some());

        track.set_property("enabled", Value::Bool(false));
        assert!(!track.get_property("enabled").to_bool());
        let cloned = track.call_method("clone", vec![]);
        assert!(!cloned.get_property("enabled").to_bool());
        cloned.set_property("enabled", Value::Bool(true));
        assert!(!track.get_property("enabled").to_bool());
        assert!(cloned.get_property("enabled").to_bool());
        assert_eq!(crate::audio_input::live_track_count(), 2);

        let other_id = listed
            .get_property("1")
            .get_property("deviceId")
            .to_js_string();
        let exact_other = audio(Value::object(HashMap::from([(
            "deviceId".to_string(),
            Value::object(HashMap::from([(
                "exact".to_string(),
                Value::string(&other_id),
            )])),
        )])));
        let (ok, other_stream) = settle(media.call_method("getUserMedia", vec![exact_other]));
        assert!(
            ok,
            "{}",
            other_stream.get_property("message").to_js_string()
        );
        assert_eq!(
            other_stream
                .call_method("getAudioTracks", vec![])
                .get_property("0")
                .get_property("label")
                .to_js_string(),
            "Other Microphone"
        );

        let mismatch = audio(Value::object(HashMap::from([(
            "deviceId".to_string(),
            Value::object(HashMap::from([(
                "exact".to_string(),
                Value::string("missing"),
            )])),
        )])));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![mismatch]));
        assert!(!ok);
        assert_eq!(error.get_property("constraint").to_js_string(), "deviceId");

        let processing = audio(Value::object(HashMap::from([(
            "echoCancellation".to_string(),
            Value::object(HashMap::from([("exact".to_string(), Value::Bool(true))])),
        )])));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![processing]));
        assert!(!ok);
        assert_eq!(
            error.get_property("name").to_js_string(),
            "OverconstrainedError"
        );
        assert_eq!(
            error.get_property("constraint").to_js_string(),
            "echoCancellation"
        );

        let wrong_rate = audio(Value::object(HashMap::from([(
            "sampleRate".to_string(),
            Value::object(HashMap::from([(
                "exact".to_string(),
                Value::Number(16_000.0),
            )])),
        )])));
        let (ok, error) = settle(media.call_method("getUserMedia", vec![wrong_rate]));
        assert!(!ok);
        assert_eq!(
            error.get_property("constraint").to_js_string(),
            "sampleRate"
        );

        let ideal_rate = audio(Value::object(HashMap::from([(
            "sampleRate".to_string(),
            Value::object(HashMap::from([(
                "ideal".to_string(),
                Value::Number(16_000.0),
            )])),
        )])));
        let (ok, ideal_stream) = settle(media.call_method("getUserMedia", vec![ideal_rate]));
        assert!(
            ok,
            "{}",
            ideal_stream.get_property("message").to_js_string()
        );
        assert_eq!(
            ideal_stream
                .call_method("getAudioTracks", vec![])
                .get_property("0")
                .call_method("getSettings", vec![])
                .get_property("sampleRate")
                .to_number(),
            8_000.0
        );

        let both = Value::object(HashMap::from([
            ("audio".to_string(), Value::Bool(true)),
            ("video".to_string(), Value::Bool(true)),
        ]));
        let before = crate::audio_input::live_track_count();
        let (ok, error) = settle(media.call_method("getUserMedia", vec![both]));
        assert!(!ok);
        assert_eq!(error.get_property("name").to_js_string(), "NotFoundError");
        assert_eq!(crate::audio_input::live_track_count(), before);

        track.call_method("stop", vec![]);
        cloned.call_method("stop", vec![]);
        assert_eq!(track.get_property("readyState").to_js_string(), "ended");
        assert!(crate::audio_input::source_for_track(&track_id).is_none());

        set_devices(devices());
        let (_, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert_eq!(
            listed.get_property("length").to_number(),
            devices().len() as f64
        );
        let labels = (0..listed.get_property("length").to_u32())
            .map(|index| {
                listed
                    .get_property(&index.to_string())
                    .get_property("label")
                    .to_js_string()
            })
            .collect::<Vec<_>>();
        assert!(!labels.iter().any(|label| label == "Fixture Microphone"));

        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn platform_speakers_enumerate_behind_permission() {
        reset();
        crate::capability_gate::reset();
        crate::audio_device::set_output_override(Some(vec![crate::audio_device::OutputDevice {
            label: "Fixture Speakers".into(),
            device_key: "media-test:speakers".into(),
            group_key: "media-test:group".into(),
            is_default: true,
        }]));
        let media = media_devices_value();
        let (ok, listed) = settle(media.call_method("enumerateDevices", vec![]));
        assert!(ok);
        assert_eq!(listed.get_property("length").to_number(), 1.0);
        let hidden = listed.get_property("0");
        assert_eq!(hidden.get_property("kind").to_js_string(), "audiooutput");
        assert_eq!(hidden.get_property("label").to_js_string(), "");
        assert_eq!(hidden.get_property("deviceId").to_js_string(), "");

        crate::capability_gate::grant("speaker-selection");
        let (_, listed) = settle(media.call_method("enumerateDevices", vec![]));
        let device = listed.get_property("0");
        assert_eq!(
            device.get_property("label").to_js_string(),
            "Fixture Speakers"
        );
        let device_id = device.get_property("deviceId").to_js_string();
        assert_eq!(device_id.len(), 64);
        assert!(audio_output_id_is_known(&device_id));
        assert_eq!(
            audio_output_device_key(&device_id).as_deref(),
            Some("media-test:speakers")
        );

        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn devicechange_fires_only_when_the_host_device_set_changes() {
        reset();
        crate::capability_gate::reset();
        let media = media_devices_value();
        let fired = Rc::new(Cell::new(0usize));
        let fired_for_listener = Rc::clone(&fired);
        media.call_method(
            "addEventListener",
            vec![
                Value::string("devicechange"),
                Value::function(move |_, _| {
                    fired_for_listener.set(fired_for_listener.get() + 1);
                    Value::Undefined
                }),
            ],
        );
        assert_eq!(poll_media_devices(), 0);
        crate::camera::set_devices(Some(vec![mock_camera(
            "Front Camera",
            "mock:front",
            crate::camera::Facing::User,
            vec![crate::camera::VideoMode::discrete(320, 240, 15.0)],
        )]));
        assert!(poll_media_devices() >= 1);
        assert_eq!(fired.get(), 1);
        assert_eq!(poll_media_devices(), 0);
        assert_eq!(fired.get(), 1);
        crate::camera::set_devices(Some(vec![
            mock_camera(
                "Front Camera",
                "mock:front",
                crate::camera::Facing::User,
                vec![crate::camera::VideoMode::discrete(320, 240, 15.0)],
            ),
            mock_camera(
                "Back Camera",
                "mock:back",
                crate::camera::Facing::Environment,
                vec![crate::camera::VideoMode::discrete(640, 480, 30.0)],
            ),
        ]));
        assert!(poll_media_devices() >= 1);
        assert_eq!(fired.get(), 2);
        crate::camera::set_devices(Some(Vec::new()));
        assert!(poll_media_devices() >= 1);
        assert_eq!(fired.get(), 3);
        reset();
    }

    #[test]
    fn video_src_object_paints_real_camera_frames_and_rejects_a_non_stream() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        reset();
        crate::capability_gate::grant("camera");
        let camera = mock_camera(
            "Front Camera",
            "mock:preview",
            crate::camera::Facing::User,
            vec![crate::camera::VideoMode::discrete(2, 2, 30.0)],
        );
        crate::camera::set_devices(Some(vec![camera]));
        crate::camera::push_frame(
            "mock:preview",
            2,
            2,
            vec![
                10, 20, 30, 255, 11, 21, 31, 255, 12, 22, 32, 255, 13, 23, 33, 255,
            ],
        );
        let media = media_devices_value();
        let (ok, stream) =
            settle(media.call_method("getUserMedia", vec![video(Value::Bool(true))]));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let video_el = crate::jsdom::document_value()
            .call_method("createElement", vec![Value::string("video")]);
        video_el.set_property("srcObject", stream.clone());
        assert_eq!(video_el.get_property("videoWidth").to_u32(), 2);
        assert_eq!(video_el.get_property("videoHeight").to_u32(), 2);
        assert_eq!(video_el.get_property("readyState").to_u32(), 4);
        let (played, _) = settle(video_el.call_method("play", vec![]));
        assert!(played);
        assert!(!video_el.get_property("paused").to_bool());
        let node = crate::jsdom::node_id_of(&video_el).expect("video node");
        let decoded = crate::image_loader::get_or_load(&format!("w3cos-camera-preview:{node}"))
            .expect("preview pixels");
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(&decoded.data[..4], &[10, 20, 30, 255]);
        crate::camera::push_frame(
            "mock:preview",
            2,
            2,
            vec![1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255],
        );
        assert!(poll_media_devices() >= 1);
        let decoded = crate::image_loader::get_or_load(&format!("w3cos-camera-preview:{node}"))
            .expect("updated preview");
        assert_eq!(&decoded.data[..4], &[1, 2, 3, 255]);
        video_el.set_property("srcObject", Value::Null);
        assert_eq!(video_el.get_property("videoWidth").to_u32(), 0);
        let (played, play_error) = settle(video_el.call_method("play", vec![]));
        assert!(!played);
        assert_eq!(
            play_error.get_property("name").to_js_string(),
            "NotSupportedError"
        );
        assert!(
            crate::image_loader::get_or_load(&format!("w3cos-camera-preview:{node}")).is_none()
        );
        let thrown = w3cos_core::catch_js(|| {
            video_el.set_property("srcObject", Value::string("not a stream"));
            Value::Undefined
        });
        assert_eq!(
            thrown.unwrap_err().get_property("name").to_js_string(),
            "TypeError"
        );
        stream
            .call_method("getVideoTracks", vec![])
            .get_property("0")
            .call_method("stop", vec![]);
        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn audio_src_object_queues_real_microphone_pcm_for_playback() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        reset();
        crate::capability_gate::reset();
        crate::audio_input::reset_tracks();
        crate::audio_input::reset_overrides();
        let mic = fixture_mic("media-test:audio-el", "Element Microphone", true);
        crate::audio_input::set_microphone_override(Some(vec![mic.clone()]));
        crate::audio_input::push_microphone_samples(&mic.device_key, &[0.25, -0.5, 0.125, -0.125]);
        crate::capability_gate::grant("microphone");
        let (ok, stream) = settle(media_devices_value().call_method(
            "getUserMedia",
            vec![Value::object(HashMap::from([(
                "audio".into(),
                Value::Bool(true),
            )]))],
        ));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        let audio_el = crate::jsdom::document_value()
            .call_method("createElement", vec![Value::string("audio")]);
        audio_el.set_property("srcObject", stream.clone());
        assert_eq!(audio_el.get_property("readyState").to_u32(), 4);
        let node = crate::jsdom::node_id_of(&audio_el).expect("audio node");
        assert_eq!(
            element_queued_playback(node).as_deref(),
            Some(&[0.25, -0.5, 0.125, -0.125][..])
        );
        let (played, _) = settle(audio_el.call_method("play", vec![]));
        assert!(played);
        assert!(!audio_el.get_property("paused").to_bool());
        crate::audio_input::push_microphone_samples(&mic.device_key, &[0.5]);
        assert!(poll_media_devices() >= 1);
        assert_eq!(
            element_queued_playback(node).as_deref(),
            Some(&[0.25, -0.5, 0.125, -0.125, 0.5][..])
        );
        audio_el.set_property("srcObject", Value::Null);
        assert_eq!(audio_el.get_property("readyState").to_u32(), 0);
        assert!(element_queued_playback(node).is_none());
        let (played, play_error) = settle(audio_el.call_method("play", vec![]));
        assert!(!played);
        assert_eq!(
            play_error.get_property("name").to_js_string(),
            "NotSupportedError"
        );
        stream
            .call_method("getAudioTracks", vec![])
            .get_property("0")
            .call_method("stop", vec![]);
        crate::audio_input::reset_tracks();
        crate::audio_input::reset_overrides();
        crate::capability_gate::reset();
        reset();
    }

    #[test]
    fn audio_src_object_plays_destination_node_pcm_and_does_not_invent_audio() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        reset();
        crate::audio_input::reset_tracks();
        crate::audio_input::reset_overrides();
        let context = w3cos_core::class::construct(
            &crate::audio_web::class_for("OfflineAudioContext"),
            vec![Value::Number(1.0), Value::Number(4.0), Value::Number(8.0)],
        );
        let source = context.call_method("createConstantSource", Vec::new());
        source
            .get_property("offset")
            .set_property("value", Value::Number(0.5));
        let dest = context.call_method("createMediaStreamDestination", Vec::new());
        source.call_method("connect", vec![dest.clone()]);
        source.call_method("start", Vec::new());
        let rendered = Rc::new(RefCell::new(Value::Undefined));
        let slot = Rc::clone(&rendered);
        context
            .call_method("startRendering", Vec::new())
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    *slot.borrow_mut() = args.first().cloned().unwrap_or(Value::Undefined);
                    Value::Undefined
                })],
            );
        crate::jsdom::drain_microtasks();
        assert!(!rendered.borrow().is_undefined());
        let audio_el = crate::jsdom::document_value()
            .call_method("createElement", vec![Value::string("audio")]);
        audio_el.set_property("srcObject", dest.get_property("stream"));
        let node = crate::jsdom::node_id_of(&audio_el).expect("audio node");
        let queued = element_queued_playback(node).expect("destination pcm");
        assert!(
            !queued.is_empty() && queued.iter().all(|sample| (*sample - 0.5).abs() < 1e-5),
            "{queued:?}"
        );

        let video_only = stream_value(vec![track_value("video", "no camera")]);
        let silent = crate::jsdom::document_value()
            .call_method("createElement", vec![Value::string("audio")]);
        silent.set_property("srcObject", video_only);
        let silent_node = crate::jsdom::node_id_of(&silent).expect("silent audio node");
        assert!(element_queued_playback(silent_node).is_none());
        let (played, play_error) = settle(silent.call_method("play", vec![]));
        assert!(!played);
        assert_eq!(
            play_error.get_property("name").to_js_string(),
            "NotSupportedError"
        );

        set_devices(devices());
        crate::capability_gate::grant("microphone");
        let (ok, host_stream) = settle(media_devices_value().call_method(
            "getUserMedia",
            vec![Value::object(HashMap::from([(
                "audio".into(),
                Value::Bool(true),
            )]))],
        ));
        assert!(ok, "{}", host_stream.get_property("message").to_js_string());
        let host_track = host_stream
            .call_method("getAudioTracks", vec![])
            .get_property("0");
        assert!(
            crate::audio_input::source_for_track(&host_track.get_property("id").to_js_string())
                .is_none()
        );
        let host_el = crate::jsdom::document_value()
            .call_method("createElement", vec![Value::string("audio")]);
        host_el.set_property("srcObject", host_stream);
        let host_node = crate::jsdom::node_id_of(&host_el).expect("host audio node");
        assert!(element_queued_playback(host_node).is_none());
        let (played, play_error) = settle(host_el.call_method("play", vec![]));
        assert!(!played);
        assert_eq!(
            play_error.get_property("name").to_js_string(),
            "NotSupportedError"
        );
        crate::audio_input::reset_tracks();
        crate::audio_input::reset_overrides();
        crate::capability_gate::reset();
        reset();
    }
}
