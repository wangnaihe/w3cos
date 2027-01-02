//! MediaRecorder and ImageCapture compatibility surfaces.
//!
//! Camera `MediaRecorder` encodes real captured frames as uncompressed AVI
//! (`video/x-msvideo`). Audio-only recording encodes live PCM as uncompressed
//! WAV (`audio/wav`). Unsupported MIME types, a missing camera/display-capture
//! adapter, and an audio track without a real PCM source fail explicitly
//! instead of emitting silence or empty recordings.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use w3cos_core::Value;

use crate::jsdom::{
    WeakRealmObject, realm_function, register_weak_realm_object, reset_realm_class,
    upgrade_realm_object,
};

const MAX_RECORDED_FRAMES: usize = 16;
const MAX_RECORDED_AUDIO_FRAMES: usize = 48_000;
const DEFAULT_MIME: &str = "video/x-msvideo";
const DEFAULT_AUDIO_MIME: &str = "audio/wav";

#[derive(Clone)]
struct RecordedFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    timestamp_us: f64,
}

enum RecorderSession {
    Video {
        track_id: String,
        last_timestamp: f64,
        frames: Vec<RecordedFrame>,
    },
    Audio {
        track_id: String,
        cursor: Option<u64>,
        samples: Vec<f32>,
        channels: u16,
        sample_rate: u32,
    },
}

thread_local! {
    static MEDIA_RECORDER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static IMAGE_CAPTURE_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CAPTURE_CONTROLLER_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static CROP_TARGET_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static RESTRICTION_TARGET_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static BROWSER_CAPTURE_TRACK_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static WARNING_EMITTED: Cell<bool> = const { Cell::new(false) };
    static MEDIA_RECORDERS: RefCell<Vec<WeakRealmObject>> = const { RefCell::new(Vec::new()) };
    static IMAGE_CAPTURES: RefCell<Vec<WeakRealmObject>> = const { RefCell::new(Vec::new()) };
    static CAPTURE_CONTROLLERS: RefCell<Vec<WeakRealmObject>> = const { RefCell::new(Vec::new()) };
    static RECORDER_SESSIONS: RefCell<HashMap<u64, RecorderSession>> = RefCell::new(HashMap::new());
    static NEXT_RECORDER: Cell<u64> = const { Cell::new(1) };
}

fn realm_recording_function(f: impl Fn(Value, Vec<Value>) -> Value + 'static) -> Value {
    realm_function(crate::jsdom::realm_generation(), f)
}

fn warning() {
    WARNING_EMITTED.with(|warned| {
        if !warned.replace(true) {
            eprintln!(
                "[w3cos] warning: MediaRecorder timeslice chunks wait for requestData/stop; \
                 encoded audio and WebM/MP4 still require a host codec adapter"
            );
        }
    });
}

fn type_error(message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::error_instance(
        "TypeError",
        vec![Value::string(message)],
    ))
}

fn invalid_state(message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::web::dom_exception_instance(
        message,
        "InvalidStateError",
    ))
}

fn dispatch(target: &Value, event_type: &str, data: Option<Value>) {
    let event = if let Some(data) = data {
        w3cos_core::class::construct(
            &crate::web_events::event_subclass_class("BlobEvent"),
            vec![
                Value::string(event_type),
                Value::object(HashMap::from([("data".into(), data)])),
            ],
        )
    } else {
        w3cos_core::class::construct(
            &crate::web_events::event_class(),
            vec![Value::string(event_type)],
        )
    };
    target.call_method("dispatchEvent", vec![event]);
}

fn captured_photo_blob(track: &Value) -> Option<Value> {
    let (_, _, png) =
        crate::media_devices_web::captured_frame(&track.get_property("id").to_js_string())?;
    let buffer = w3cos_core::binary::array_buffer_value(png);
    let view = w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Uint8Array"),
        vec![buffer],
    );
    Some(w3cos_core::class::construct(
        &crate::files::blob_class(),
        vec![
            Value::array(vec![view]),
            Value::object(HashMap::from([("type".into(), Value::string("image/png"))])),
        ],
    ))
}

fn captured_image_data(track: &Value) -> Option<Value> {
    let (width, height, png) =
        crate::media_devices_web::captured_frame(&track.get_property("id").to_js_string())?;
    let image = image::load_from_memory(&png).ok()?;
    let rgba = image.to_rgba8();
    let (decoded_width, decoded_height) = rgba.dimensions();
    let buffer = w3cos_core::binary::array_buffer_value(rgba.into_raw());
    let data = w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Uint8ClampedArray"),
        vec![buffer],
    );
    Some(w3cos_core::web::image_data_value(
        data,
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
        "srgb",
    ))
}

fn empty_blob(mime_type: &str) -> Value {
    w3cos_core::class::construct(
        &crate::files::blob_class(),
        vec![
            Value::array(Vec::new()),
            Value::object(HashMap::from([("type".into(), Value::string(mime_type))])),
        ],
    )
}

fn blob_from_bytes(bytes: Vec<u8>, mime_type: &str) -> Value {
    if bytes.is_empty() {
        return empty_blob(mime_type);
    }
    let buffer = w3cos_core::binary::array_buffer_value(bytes);
    let view = w3cos_core::class::construct(
        &w3cos_core::binary::typed_array_class("Uint8Array"),
        vec![buffer],
    );
    w3cos_core::class::construct(
        &crate::files::blob_class(),
        vec![
            Value::array(vec![view]),
            Value::object(HashMap::from([("type".into(), Value::string(mime_type))])),
        ],
    )
}

fn mime_base(mime_type: &str) -> String {
    mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn is_avi_mime(mime_type: &str) -> bool {
    matches!(
        mime_base(mime_type).as_str(),
        "video/x-msvideo" | "video/avi"
    )
}

fn is_wav_mime(mime_type: &str) -> bool {
    matches!(mime_base(mime_type).as_str(), "audio/wav" | "audio/x-wav")
}

fn is_supported_mime(mime_type: &str) -> bool {
    is_avi_mime(mime_type) || is_wav_mime(mime_type)
}

fn selected_mime(requested: &str, stream: &Value) -> Option<String> {
    if requested.is_empty() {
        if crate::media_devices_web::stream_is_audio_only(stream) {
            Some(DEFAULT_AUDIO_MIME.to_string())
        } else {
            Some(DEFAULT_MIME.to_string())
        }
    } else if is_supported_mime(requested) {
        Some(mime_base(requested))
    } else {
        None
    }
}

fn recorder_id(recorder: &Value) -> u64 {
    recorder.get_property("__w3cos_recorder_id").to_u32() as u64
}

fn collect_recorder_frame(session: &mut RecorderSession) {
    let RecorderSession::Video {
        track_id,
        last_timestamp,
        frames,
    } = session
    else {
        return;
    };
    let Some((width, height, rgba, timestamp)) =
        crate::media_devices_web::latest_video_rgba(track_id)
    else {
        return;
    };
    if timestamp == *last_timestamp && !frames.is_empty() {
        return;
    }
    *last_timestamp = timestamp;
    if frames.len() >= MAX_RECORDED_FRAMES {
        frames.remove(0);
    }
    frames.push(RecordedFrame {
        width,
        height,
        rgba,
        timestamp_us: timestamp,
    });
}

fn collect_recorder_pcm(session: &mut RecorderSession) {
    let RecorderSession::Audio {
        track_id,
        cursor,
        samples,
        channels,
        sample_rate,
    } = session
    else {
        return;
    };
    let Some(frame) = crate::audio_input::drain_pcm(track_id, cursor) else {
        return;
    };
    if *sample_rate != 0 && (frame.channels != *channels || frame.sample_rate != *sample_rate) {
        return;
    }
    if *sample_rate == 0 {
        *channels = frame.channels;
        *sample_rate = frame.sample_rate;
    }
    samples.extend_from_slice(&frame.samples);
    let channel_count = (*channels).max(1) as usize;
    let max_samples = MAX_RECORDED_AUDIO_FRAMES.saturating_mul(channel_count);
    if samples.len() > max_samples {
        let mut drop_n = samples.len() - max_samples;
        drop_n -= drop_n % channel_count;
        samples.drain(..drop_n);
    }
}

fn collect_session(session: &mut RecorderSession) {
    match session {
        RecorderSession::Video { .. } => collect_recorder_frame(session),
        RecorderSession::Audio { .. } => collect_recorder_pcm(session),
    }
}

fn encoded_blob(recorder: &Value) -> Value {
    let mime_type = recorder.get_property("mimeType").to_js_string();
    let id = recorder_id(recorder);
    if is_wav_mime(&mime_type) {
        let captured = RECORDER_SESSIONS.with(|sessions| {
            sessions.borrow_mut().get_mut(&id).and_then(|session| {
                collect_session(session);
                match session {
                    RecorderSession::Audio {
                        samples,
                        channels,
                        sample_rate,
                        ..
                    } => Some((samples.clone(), *channels, *sample_rate)),
                    RecorderSession::Video { .. } => None,
                }
            })
        });
        let Some((samples, channels, sample_rate)) = captured else {
            return empty_blob(&mime_type);
        };
        if samples.is_empty() {
            return empty_blob(&mime_type);
        }
        match encode_wav(sample_rate, channels, &samples) {
            Ok(bytes) => blob_from_bytes(bytes, &mime_type),
            Err(message) => {
                dispatch_error(recorder, message);
                empty_blob(&mime_type)
            }
        }
    } else {
        let frames = RECORDER_SESSIONS.with(|sessions| {
            sessions
                .borrow_mut()
                .get_mut(&id)
                .map(|session| {
                    collect_session(session);
                    match session {
                        RecorderSession::Video { frames, .. } => frames.clone(),
                        RecorderSession::Audio { .. } => Vec::new(),
                    }
                })
                .unwrap_or_default()
        });
        if frames.is_empty() {
            return empty_blob(&mime_type);
        }
        match encode_avi(&frames) {
            Ok(bytes) => blob_from_bytes(bytes, &mime_type),
            Err(message) => {
                dispatch_error(recorder, message);
                empty_blob(&mime_type)
            }
        }
    }
}

fn dispatch_error(target: &Value, message: String) {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_class(),
        vec![Value::string("error")],
    );
    event.set_property(
        "error",
        w3cos_core::web::dom_exception_instance(&message, "NotSupportedError"),
    );
    target.call_method("dispatchEvent", vec![event]);
}

fn not_supported(message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::web::dom_exception_instance(
        message,
        "NotSupportedError",
    ))
}

fn write_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_fourcc(out: &mut Vec<u8>, tag: &[u8; 4]) {
    out.extend_from_slice(tag);
}

fn dib_stride(width: u32) -> usize {
    ((width as usize * 3 + 3) / 4) * 4
}

fn rgba_to_dib(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = dib_stride(width);
    let mut dib = vec![0u8; stride.saturating_mul(height as usize)];
    for y in 0..height as usize {
        let src_row = (height as usize - 1 - y) * width as usize * 4;
        let dst_row = y * stride;
        for x in 0..width as usize {
            let src = src_row + x * 4;
            let dst = dst_row + x * 3;
            if src + 2 >= rgba.len() || dst + 2 >= dib.len() {
                continue;
            }
            dib[dst] = rgba[src + 2];
            dib[dst + 1] = rgba[src + 1];
            dib[dst + 2] = rgba[src];
        }
    }
    dib
}

fn encode_avi(frames: &[RecordedFrame]) -> Result<Vec<u8>, String> {
    let first = frames
        .first()
        .ok_or_else(|| "no camera frames to encode".to_string())?;
    let width = first.width;
    let height = first.height;
    if width == 0 || height == 0 {
        return Err("camera frame has zero size".into());
    }
    if frames
        .iter()
        .any(|frame| frame.width != width || frame.height != height)
    {
        return Err("camera frames changed size during recording".into());
    }
    let frame_bytes = frames
        .iter()
        .map(|frame| rgba_to_dib(width, height, &frame.rgba))
        .collect::<Vec<_>>();
    let sample_size = frame_bytes.first().map(Vec::len).unwrap_or(0) as u32;
    let fps = if frames.len() >= 2 {
        let delta = (frames[1].timestamp_us - frames[0].timestamp_us).abs();
        if delta > 1.0 {
            (1_000_000.0 / delta).round().clamp(1.0, 120.0) as u32
        } else {
            30
        }
    } else {
        30
    };
    let nframes = frames.len() as u32;
    let strh_size = 56u32;
    let strf_size = 40u32;
    let strl_payload = 8 + strh_size + 8 + strf_size;
    let avih_size = 56u32;
    let hdrl_payload = 4 + 8 + avih_size + 8 + strl_payload;
    let movi_payload = 4 + nframes.saturating_mul(8 + sample_size);
    let idx_payload = nframes.saturating_mul(16);
    let riff_payload = 4 + 8 + hdrl_payload + 8 + movi_payload + 8 + idx_payload;

    let mut out = Vec::with_capacity(8 + riff_payload as usize);
    write_fourcc(&mut out, b"RIFF");
    write_u32(&mut out, riff_payload);
    write_fourcc(&mut out, b"AVI ");
    write_fourcc(&mut out, b"LIST");
    write_u32(&mut out, hdrl_payload);
    write_fourcc(&mut out, b"hdrl");
    write_fourcc(&mut out, b"avih");
    write_u32(&mut out, avih_size);
    write_u32(&mut out, 1_000_000 / fps.max(1));
    write_u32(&mut out, sample_size.saturating_mul(fps));
    write_u32(&mut out, 0);
    write_u32(&mut out, 0x10);
    write_u32(&mut out, nframes);
    write_u32(&mut out, 0);
    write_u32(&mut out, 1);
    write_u32(&mut out, sample_size);
    write_u32(&mut out, width);
    write_u32(&mut out, height);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    write_fourcc(&mut out, b"LIST");
    write_u32(&mut out, strl_payload);
    write_fourcc(&mut out, b"strl");
    write_fourcc(&mut out, b"strh");
    write_u32(&mut out, strh_size);
    write_fourcc(&mut out, b"vids");
    write_fourcc(&mut out, b"DIB ");
    write_u32(&mut out, 0);
    write_u16(&mut out, 0);
    write_u16(&mut out, 0);
    write_u32(&mut out, 0);
    write_u32(&mut out, 1);
    write_u32(&mut out, fps.max(1));
    write_u32(&mut out, 0);
    write_u32(&mut out, nframes);
    write_u32(&mut out, sample_size);
    write_u32(&mut out, u32::MAX);
    write_u32(&mut out, 0);
    write_u16(&mut out, 0);
    write_u16(&mut out, 0);
    write_u16(&mut out, width as u16);
    write_u16(&mut out, height as u16);
    write_fourcc(&mut out, b"strf");
    write_u32(&mut out, strf_size);
    write_u32(&mut out, 40);
    write_u32(&mut out, width);
    write_u32(&mut out, height);
    write_u16(&mut out, 1);
    write_u16(&mut out, 24);
    write_u32(&mut out, 0);
    write_u32(&mut out, sample_size);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    write_u32(&mut out, 0);
    write_fourcc(&mut out, b"LIST");
    write_u32(&mut out, movi_payload);
    write_fourcc(&mut out, b"movi");
    for frame in &frame_bytes {
        write_fourcc(&mut out, b"00db");
        write_u32(&mut out, frame.len() as u32);
        out.extend_from_slice(frame);
    }
    write_fourcc(&mut out, b"idx1");
    write_u32(&mut out, idx_payload);
    for (index, frame) in frame_bytes.iter().enumerate() {
        write_fourcc(&mut out, b"00db");
        write_u32(&mut out, 0x10);
        write_u32(&mut out, 4 + index as u32 * (8 + sample_size));
        write_u32(&mut out, frame.len() as u32);
    }
    Ok(out)
}

fn f32_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn encode_wav(sample_rate: u32, channels: u16, samples: &[f32]) -> Result<Vec<u8>, String> {
    if sample_rate == 0 || channels == 0 {
        return Err("audio recording has invalid format".into());
    }
    let channel_count = channels as usize;
    if !samples.len().is_multiple_of(channel_count) {
        return Err("audio recording is not a whole number of frames".into());
    }
    let pcm: Vec<i16> = samples.iter().copied().map(f32_to_i16).collect();
    let data_len = pcm.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    write_fourcc(&mut out, b"RIFF");
    write_u32(&mut out, 36 + data_len as u32);
    write_fourcc(&mut out, b"WAVE");
    write_fourcc(&mut out, b"fmt ");
    write_u32(&mut out, 16);
    write_u16(&mut out, 1);
    write_u16(&mut out, channels);
    write_u32(&mut out, sample_rate);
    write_u32(
        &mut out,
        sample_rate
            .saturating_mul(u32::from(channels))
            .saturating_mul(2),
    );
    write_u16(&mut out, channels.saturating_mul(2));
    write_u16(&mut out, 16);
    write_fourcc(&mut out, b"data");
    write_u32(&mut out, data_len as u32);
    for sample in pcm {
        write_u16(&mut out, sample as u16);
    }
    Ok(out)
}

fn session_len(session: &RecorderSession) -> usize {
    match session {
        RecorderSession::Video { frames, .. } => frames.len(),
        RecorderSession::Audio { samples, .. } => samples.len(),
    }
}

/// Pull new camera frames or PCM into any active recorders.
pub fn poll_recorders() -> usize {
    let mut collected = 0;
    let ids =
        RECORDER_SESSIONS.with(|sessions| sessions.borrow().keys().copied().collect::<Vec<_>>());
    if ids.is_empty() {
        return 0;
    }
    MEDIA_RECORDERS.with(|recorders| {
        for recorder in recorders.borrow().iter().filter_map(upgrade_realm_object) {
            if recorder.get_property("state").to_js_string() != "recording" {
                continue;
            }
            let id = recorder_id(&recorder);
            RECORDER_SESSIONS.with(|sessions| {
                if let Some(session) = sessions.borrow_mut().get_mut(&id) {
                    let before = session_len(session);
                    collect_session(session);
                    if session_len(session) > before {
                        collected += 1;
                    }
                }
            });
        }
    });
    collected
}

pub fn media_recorder_class() -> Value {
    MEDIA_RECORDER_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_recording_function(|this, args| {
            crate::web_events::event_target_class().call(this.clone(), Vec::new());
            let stream = args.first().cloned().unwrap_or(Value::Undefined);
            if !w3cos_core::class::instance_of(
                &stream,
                &crate::media_devices_web::media_stream_class(),
            ) {
                type_error("MediaRecorder requires a MediaStream");
            }
            let options = args.get(1).cloned().unwrap_or(Value::Undefined);
            let requested_mime = options.get_property("mimeType");
            let requested = if requested_mime.is_undefined() || requested_mime.is_null() {
                String::new()
            } else {
                requested_mime.to_js_string()
            };
            let Some(mime_type) = selected_mime(&requested, &stream) else {
                not_supported("MediaRecorder mimeType is not supported");
            };
            let recorder_key = NEXT_RECORDER.with(|next| {
                let id = next.get();
                next.set(id.saturating_add(1));
                id
            });
            this.set_property("__w3cos_recorder_id", Value::Number(recorder_key as f64));
            for (name, value) in [
                ("stream", stream),
                ("mimeType", Value::string(&mime_type)),
                ("state", Value::string("inactive")),
                ("audioBitrateMode", Value::string("variable")),
                (
                    "audioBitsPerSecond",
                    Value::Number(options.get_property("audioBitsPerSecond").to_u32() as f64),
                ),
                (
                    "videoBitsPerSecond",
                    Value::Number(options.get_property("videoBitsPerSecond").to_u32() as f64),
                ),
                ("ondataavailable", Value::Null),
                ("onerror", Value::Null),
                ("onpause", Value::Null),
                ("onresume", Value::Null),
                ("onstart", Value::Null),
                ("onstop", Value::Null),
            ] {
                this.set_property(name, value);
            }
            let start_target = this.clone();
            this.set_property(
                "start",
                realm_recording_function(move |_, args| {
                    if start_target.get_property("state").to_js_string() != "inactive" {
                        invalid_state("MediaRecorder is already recording");
                    }
                    let stream = start_target.get_property("stream");
                    let mime_type = start_target.get_property("mimeType").to_js_string();
                    let session = if is_wav_mime(&mime_type) {
                        let Some(track_id) =
                            crate::media_devices_web::live_pcm_track_id(&stream)
                        else {
                            not_supported(
                                "MediaRecorder requires a live audio track with PCM",
                            );
                        };
                        let Some(source) = crate::audio_input::source_for_track(&track_id) else {
                            not_supported(
                                "MediaRecorder requires a live audio track with PCM",
                            );
                        };
                        RecorderSession::Audio {
                            track_id,
                            cursor: None,
                            samples: Vec::new(),
                            channels: source.channels,
                            sample_rate: source.sample_rate,
                        }
                    } else {
                        let Some(track_id) =
                            crate::media_devices_web::live_camera_track_id(&stream)
                        else {
                            not_supported(
                                "MediaRecorder requires a live camera or display-capture video track",
                            );
                        };
                        RecorderSession::Video {
                            track_id,
                            last_timestamp: -1.0,
                            frames: Vec::new(),
                        }
                    };
                    if args.first().is_some_and(|slice| slice.to_number() > 0.0) {
                        warning();
                    }
                    let id = recorder_id(&start_target);
                    RECORDER_SESSIONS.with(|sessions| {
                        sessions.borrow_mut().insert(id, session);
                    });
                    RECORDER_SESSIONS.with(|sessions| {
                        if let Some(session) = sessions.borrow_mut().get_mut(&id) {
                            collect_session(session);
                        }
                    });
                    start_target.set_property("state", Value::string("recording"));
                    dispatch(&start_target, "start", None);
                    Value::Undefined
                }),
            );
            let pause_target = this.clone();
            this.set_property(
                "pause",
                realm_recording_function(move |_, _| {
                    if pause_target.get_property("state").to_js_string() != "recording" {
                        invalid_state("MediaRecorder is not recording");
                    }
                    pause_target.set_property("state", Value::string("paused"));
                    dispatch(&pause_target, "pause", None);
                    Value::Undefined
                }),
            );
            let resume_target = this.clone();
            this.set_property(
                "resume",
                realm_recording_function(move |_, _| {
                    if resume_target.get_property("state").to_js_string() != "paused" {
                        invalid_state("MediaRecorder is not paused");
                    }
                    resume_target.set_property("state", Value::string("recording"));
                    dispatch(&resume_target, "resume", None);
                    Value::Undefined
                }),
            );
            let request_target = this.clone();
            this.set_property(
                "requestData",
                realm_recording_function(move |_, _| {
                    if request_target.get_property("state").to_js_string() == "inactive" {
                        invalid_state("MediaRecorder is inactive");
                    }
                    dispatch(
                        &request_target,
                        "dataavailable",
                        Some(encoded_blob(&request_target)),
                    );
                    Value::Undefined
                }),
            );
            let stop_target = this.clone();
            this.set_property(
                "stop",
                realm_recording_function(move |_, _| {
                    if stop_target.get_property("state").to_js_string() == "inactive" {
                        invalid_state("MediaRecorder is inactive");
                    }
                    let blob = encoded_blob(&stop_target);
                    RECORDER_SESSIONS.with(|sessions| {
                        sessions.borrow_mut().remove(&recorder_id(&stop_target));
                    });
                    stop_target.set_property("state", Value::string("inactive"));
                    dispatch(&stop_target, "dataavailable", Some(blob));
                    dispatch(&stop_target, "stop", None);
                    Value::Undefined
                }),
            );
            register_weak_realm_object(&MEDIA_RECORDERS, &this);
            Value::Undefined
        });
        class.set_property("name", Value::string("MediaRecorder"));
        class.set_property(
            "isTypeSupported",
            realm_recording_function(|_, args| {
                let mime_type = args.first().map(Value::to_js_string).unwrap_or_default();
                Value::Bool(is_supported_mime(&mime_type))
            }),
        );
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "audioBitrateMode",
            "audioBitsPerSecond",
            "mimeType",
            "ondataavailable",
            "onerror",
            "onpause",
            "onresume",
            "onstart",
            "onstop",
            "pause",
            "requestData",
            "resume",
            "start",
            "state",
            "stop",
            "stream",
            "videoBitsPerSecond",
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

pub fn image_capture_class() -> Value {
    IMAGE_CAPTURE_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_recording_function(|this, args| {
            let track = args.first().cloned().unwrap_or(Value::Undefined);
            if !w3cos_core::class::instance_of(
                &track,
                &crate::media_devices_web::media_stream_track_class(),
            ) || track.get_property("kind").to_js_string() != "video"
            {
                type_error("ImageCapture requires a video MediaStreamTrack");
            }
            this.set_property("track", track);
            for method in ["getPhotoCapabilities", "getPhotoSettings"] {
                this.set_property(
                    method,
                    realm_recording_function(|_, _| {
                        warning();
                        w3cos_core::promise::resolve(vec![Value::object(HashMap::new())])
                    }),
                );
            }
            this.set_property(
                "takePhoto",
                realm_recording_function(|this, _| {
                    if let Some(blob) = captured_photo_blob(&this.get_property("track")) {
                        return w3cos_core::promise::resolve(vec![blob]);
                    }
                    warning();
                    w3cos_core::promise::resolve(vec![empty_blob("image/png")])
                }),
            );
            this.set_property(
                "grabFrame",
                realm_recording_function(|this, _| {
                    if let Some(frame) = captured_image_data(&this.get_property("track")) {
                        return w3cos_core::promise::resolve(vec![frame]);
                    }
                    warning();
                    w3cos_core::promise::reject(vec![w3cos_core::web::dom_exception_instance(
                        "No native video frame provider is registered",
                        "NotSupportedError",
                    )])
                }),
            );
            register_weak_realm_object(&IMAGE_CAPTURES, &this);
            Value::Undefined
        });
        class.set_property("name", Value::string("ImageCapture"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "getPhotoCapabilities",
            "getPhotoSettings",
            "grabFrame",
            "takePhoto",
            "track",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

fn element_target_class(
    slot: &'static std::thread::LocalKey<RefCell<Option<Value>>>,
    name: &'static str,
) -> Value {
    slot.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_recording_function(move |_, _| {
            type_error(&format!("Illegal constructor: {name}"))
        });
        class.set_property("name", Value::string(name));
        class.set_property(
            "fromElement",
            realm_recording_function(move |_, args| {
                let element = args.first().cloned().unwrap_or(Value::Undefined);
                if element.get_property("nodeType").to_u32() != 1 {
                    return w3cos_core::promise::reject(vec![w3cos_core::error_instance(
                        "TypeError",
                        vec![Value::string("fromElement requires an Element")],
                    )]);
                }
                let target = Value::object(HashMap::from([("__w3cos_element".into(), element)]));
                w3cos_core::class::set_prototype_of(
                    &target,
                    &if name == "CropTarget" {
                        crop_target_class()
                    } else {
                        restriction_target_class()
                    }
                    .get_property("prototype"),
                );
                w3cos_core::promise::resolve(vec![target])
            }),
        );
        let prototype = Value::object(HashMap::from([("constructor".into(), class.clone())]));
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn crop_target_class() -> Value {
    element_target_class(&CROP_TARGET_CLASS, "CropTarget")
}

pub fn restriction_target_class() -> Value {
    element_target_class(&RESTRICTION_TARGET_CLASS, "RestrictionTarget")
}

pub fn capture_controller_class() -> Value {
    CAPTURE_CONTROLLER_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_recording_function(|this, _| {
            crate::web_events::event_target_class().call(this.clone(), Vec::new());
            this.set_property("zoomLevel", Value::Number(100.0));
            this.set_property("onzoomlevelchange", Value::Null);
            for method in [
                "decreaseZoomLevel",
                "forwardWheel",
                "increaseZoomLevel",
                "resetZoomLevel",
                "setFocusBehavior",
            ] {
                this.set_property(
                    method,
                    realm_recording_function(|_, _| {
                        warning();
                        w3cos_core::promise::reject(vec![w3cos_core::web::dom_exception_instance(
                            "Display capture control requires a host adapter",
                            "NotSupportedError",
                        )])
                    }),
                );
            }
            this.set_property(
                "getSupportedZoomLevels",
                realm_recording_function(|_, _| {
                    warning();
                    w3cos_core::promise::resolve(vec![Value::array(Vec::new())])
                }),
            );
            register_weak_realm_object(&CAPTURE_CONTROLLERS, &this);
            Value::Undefined
        });
        class.set_property("name", Value::string("CaptureController"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "decreaseZoomLevel",
            "forwardWheel",
            "getSupportedZoomLevels",
            "increaseZoomLevel",
            "onzoomlevelchange",
            "resetZoomLevel",
            "setFocusBehavior",
            "zoomLevel",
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

pub fn browser_capture_media_stream_track_class() -> Value {
    BROWSER_CAPTURE_TRACK_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = realm_recording_function(|_, _| {
            type_error("Illegal constructor: BrowserCaptureMediaStreamTrack")
        });
        class.set_property("name", Value::string("BrowserCaptureMediaStreamTrack"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for method in ["cropTo", "restrictTo"] {
            prototype.set_property(method, Value::Undefined);
        }
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::media_devices_web::media_stream_track_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn reset() {
    MEDIA_RECORDERS.with(|recorders| {
        for recorder in recorders
            .borrow_mut()
            .drain(..)
            .filter_map(|recorder| upgrade_realm_object(&recorder))
        {
            recorder.set_property("state", Value::string("inactive"));
            recorder.set_property("stream", Value::Undefined);
            for callback in [
                "ondataavailable",
                "onerror",
                "onpause",
                "onresume",
                "onstart",
                "onstop",
            ] {
                recorder.set_property(callback, Value::Null);
            }
            for method in ["pause", "requestData", "resume", "start", "stop"] {
                recorder.set_property(method, Value::Undefined);
            }
        }
    });
    IMAGE_CAPTURES.with(|captures| {
        for capture in captures
            .borrow_mut()
            .drain(..)
            .filter_map(|capture| upgrade_realm_object(&capture))
        {
            capture.set_property("track", Value::Undefined);
            for method in [
                "getPhotoCapabilities",
                "getPhotoSettings",
                "grabFrame",
                "takePhoto",
            ] {
                capture.set_property(method, Value::Undefined);
            }
        }
    });
    CAPTURE_CONTROLLERS.with(|controllers| {
        for controller in controllers
            .borrow_mut()
            .drain(..)
            .filter_map(|controller| upgrade_realm_object(&controller))
        {
            controller.set_property("onzoomlevelchange", Value::Null);
            for method in [
                "decreaseZoomLevel",
                "forwardWheel",
                "getSupportedZoomLevels",
                "increaseZoomLevel",
                "resetZoomLevel",
                "setFocusBehavior",
            ] {
                controller.set_property(method, Value::Undefined);
            }
        }
    });
    reset_realm_class(&MEDIA_RECORDER_CLASS);
    reset_realm_class(&IMAGE_CAPTURE_CLASS);
    reset_realm_class(&CAPTURE_CONTROLLER_CLASS);
    reset_realm_class(&CROP_TARGET_CLASS);
    reset_realm_class(&RESTRICTION_TARGET_CLASS);
    reset_realm_class(&BROWSER_CAPTURE_TRACK_CLASS);
    RECORDER_SESSIONS.with(|sessions| sessions.borrow_mut().clear());
    NEXT_RECORDER.with(|next| next.set(1));
    WARNING_EMITTED.with(|warned| warned.set(false));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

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

    fn mock_camera() -> crate::camera::CameraDevice {
        crate::camera::CameraDevice {
            label: "Front Camera".into(),
            device_key: "mock:recorder".into(),
            group_key: "group:mock:recorder".into(),
            path: std::path::PathBuf::new(),
            facing: crate::camera::Facing::User,
            modes: vec![crate::camera::VideoMode::discrete(2, 2, 30.0)],
            index: 0,
            backend: crate::camera::Backend::Mock,
        }
    }

    fn live_camera_stream() -> Value {
        crate::capability_gate::grant("camera");
        crate::camera::set_devices(Some(vec![mock_camera()]));
        crate::camera::push_frame(
            "mock:recorder",
            2,
            2,
            vec![
                10, 20, 30, 255, 11, 21, 31, 255, 12, 22, 32, 255, 13, 23, 33, 255,
            ],
        );
        let media = crate::media_devices_web::media_devices_value();
        let (ok, stream) = settle(media.call_method(
            "getUserMedia",
            vec![Value::object(HashMap::from([(
                "video".into(),
                Value::Bool(true),
            )]))],
        ));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        stream
    }

    fn thrown_name(run: impl FnOnce() -> Value) -> String {
        w3cos_core::catch_js(run)
            .unwrap_err()
            .get_property("name")
            .to_js_string()
    }

    #[test]
    fn recorder_rejects_empty_audio_and_unsupported_mime() {
        crate::media_devices_web::reset();
        let empty = crate::media_devices_web::stream_value(Vec::new());
        let recorder = w3cos_core::class::construct(&media_recorder_class(), vec![empty]);
        assert_eq!(
            recorder.get_property("mimeType").to_js_string(),
            DEFAULT_MIME
        );
        assert_eq!(
            thrown_name(|| recorder.call_method("start", Vec::new())),
            "NotSupportedError"
        );
        assert_eq!(recorder.get_property("state").to_js_string(), "inactive");

        let audio =
            crate::media_devices_web::stream_value(vec![crate::media_devices_web::track_value(
                "audio", "mic",
            )]);
        let audio_recorder = w3cos_core::class::construct(&media_recorder_class(), vec![audio]);
        assert_eq!(
            audio_recorder.get_property("mimeType").to_js_string(),
            DEFAULT_AUDIO_MIME
        );
        assert_eq!(
            thrown_name(|| audio_recorder.call_method("start", Vec::new())),
            "NotSupportedError"
        );
        assert_eq!(
            audio_recorder.get_property("state").to_js_string(),
            "inactive"
        );

        let stream = crate::media_devices_web::stream_value(Vec::new());
        assert_eq!(
            thrown_name(|| {
                w3cos_core::class::construct(
                    &media_recorder_class(),
                    vec![
                        stream,
                        Value::object(HashMap::from([(
                            "mimeType".into(),
                            Value::string("video/webm"),
                        )])),
                    ],
                )
            }),
            "NotSupportedError"
        );
        for unsupported in ["audio/webm", "audio/ogg", "video/webm", "video/mp4"] {
            let stream = crate::media_devices_web::stream_value(Vec::new());
            assert_eq!(
                thrown_name(|| {
                    w3cos_core::class::construct(
                        &media_recorder_class(),
                        vec![
                            stream,
                            Value::object(HashMap::from([(
                                "mimeType".into(),
                                Value::string(unsupported),
                            )])),
                        ],
                    )
                }),
                "NotSupportedError",
                "{unsupported}"
            );
            assert!(
                !media_recorder_class()
                    .call_method("isTypeSupported", vec![Value::string(unsupported)])
                    .to_bool(),
                "{unsupported}"
            );
        }
        assert!(
            !media_recorder_class()
                .call_method("isTypeSupported", vec![Value::string("")])
                .to_bool()
        );
        assert!(
            media_recorder_class()
                .call_method("isTypeSupported", vec![Value::string("video/x-msvideo")])
                .to_bool()
        );
        assert!(
            media_recorder_class()
                .call_method("isTypeSupported", vec![Value::string("video/avi")])
                .to_bool()
        );
        assert!(
            media_recorder_class()
                .call_method("isTypeSupported", vec![Value::string("audio/wav")])
                .to_bool()
        );
        assert!(
            media_recorder_class()
                .call_method("isTypeSupported", vec![Value::string("audio/x-wav")])
                .to_bool()
        );
        assert!(
            media_recorder_class()
                .call_method("isTypeSupported", vec![Value::string("AUDIO/WAV")])
                .to_bool()
        );
        assert!(
            media_recorder_class()
                .call_method(
                    "isTypeSupported",
                    vec![Value::string("audio/wav; codecs=1")]
                )
                .to_bool()
        );
        crate::media_devices_web::reset();
        crate::capability_gate::reset();
    }

    #[test]
    fn camera_recorder_encodes_real_avi_from_captured_frames() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::media_devices_web::reset();
        reset();
        let stream = live_camera_stream();
        let recorder = w3cos_core::class::construct(&media_recorder_class(), vec![stream.clone()]);
        let chunks = Rc::new(RefCell::new(Vec::new()));
        let chunks_for_listener = Rc::clone(&chunks);
        recorder.call_method(
            "addEventListener",
            vec![
                Value::string("dataavailable"),
                Value::function(move |_, args| {
                    chunks_for_listener
                        .borrow_mut()
                        .push(args[0].get_property("data").clone());
                    Value::Undefined
                }),
            ],
        );
        recorder.call_method("start", Vec::new());
        assert_eq!(recorder.get_property("state").to_js_string(), "recording");
        crate::camera::push_frame(
            "mock:recorder",
            2,
            2,
            vec![1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255, 1, 2, 3, 255],
        );
        assert!(poll_recorders() >= 1);
        recorder.call_method("stop", Vec::new());
        assert_eq!(recorder.get_property("state").to_js_string(), "inactive");
        assert_eq!(chunks.borrow().len(), 1);
        let blob = chunks.borrow()[0].clone();
        assert_eq!(blob.get_property("type").to_js_string(), DEFAULT_MIME);
        let bytes = crate::files::blob_bytes(&blob).expect("avi bytes");
        assert!(bytes.len() > 16);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
        assert!(bytes.windows(4).any(|window| window == b"00db"));
        stream
            .call_method("getVideoTracks", vec![])
            .get_property("0")
            .call_method("stop", vec![]);
        crate::capability_gate::reset();
        crate::media_devices_web::reset();
    }

    fn wav_fields(bytes: &[u8]) -> (u16, u32, u16, u32, u16) {
        assert!(bytes.len() >= 44, "{}", bytes.len());
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(&bytes[36..40], b"data");
        let format = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
        let sample_rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let byte_rate = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
        let block_align = u16::from_le_bytes(bytes[32..34].try_into().unwrap());
        let bits = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
        let data_len = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
        let riff_len = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(format, 1);
        assert_eq!(bits, 16);
        assert_eq!(byte_rate, sample_rate * u32::from(channels) * 2);
        assert_eq!(block_align, channels * 2);
        assert_eq!(riff_len, 36 + data_len);
        assert_eq!(data_len as usize, bytes.len() - 44);
        (channels, sample_rate, bits, data_len, block_align)
    }

    fn pcm_i16(bytes: &[u8]) -> Vec<i16> {
        bytes[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| i16::from_le_bytes(*chunk))
            .collect()
    }

    fn collect_blobs(recorder: &Value) -> Rc<RefCell<Vec<Value>>> {
        let chunks = Rc::new(RefCell::new(Vec::new()));
        let chunks_for_listener = Rc::clone(&chunks);
        recorder.call_method(
            "addEventListener",
            vec![
                Value::string("dataavailable"),
                Value::function(move |_, args| {
                    chunks_for_listener
                        .borrow_mut()
                        .push(args[0].get_property("data").clone());
                    Value::Undefined
                }),
            ],
        );
        chunks
    }

    fn fixture_mic(key: &str) -> crate::audio_input::MicrophoneInfo {
        crate::audio_input::MicrophoneInfo {
            label: "Recorder Microphone".into(),
            device_key: key.into(),
            group_key: format!("group:{key}"),
            sample_rate: 8_000,
            channels: 1,
            is_default: true,
        }
    }

    fn live_microphone_stream(key: &str, samples: &[f32]) -> Value {
        crate::capability_gate::grant("microphone");
        let mic = fixture_mic(key);
        crate::audio_input::set_microphone_override(Some(vec![mic.clone()]));
        crate::audio_input::push_microphone_samples(&mic.device_key, samples);
        let media = crate::media_devices_web::media_devices_value();
        let (ok, stream) = settle(media.call_method(
            "getUserMedia",
            vec![Value::object(HashMap::from([(
                "audio".into(),
                Value::Bool(true),
            )]))],
        ));
        assert!(ok, "{}", stream.get_property("message").to_js_string());
        stream
    }

    fn destination_stream() -> Value {
        let context = w3cos_core::class::construct(
            &crate::audio_web::class_for("OfflineAudioContext"),
            vec![
                Value::Number(1.0),
                Value::Number(4.0),
                Value::Number(8_000.0),
            ],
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
        dest.get_property("stream")
    }

    #[test]
    fn audio_recorder_encodes_real_wav_from_injected_pcm() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::media_devices_web::reset();
        reset();
        let stream =
            live_microphone_stream("media-test:recorder-wav", &[0.25, -0.5, 0.125, -0.125]);
        let recorder = w3cos_core::class::construct(&media_recorder_class(), vec![stream.clone()]);
        assert_eq!(
            recorder.get_property("mimeType").to_js_string(),
            DEFAULT_AUDIO_MIME
        );
        let chunks = collect_blobs(&recorder);
        let stopped = Rc::new(Cell::new(false));
        let stopped_for_listener = Rc::clone(&stopped);
        recorder.call_method(
            "addEventListener",
            vec![
                Value::string("stop"),
                Value::function(move |_, _| {
                    stopped_for_listener.set(true);
                    Value::Undefined
                }),
            ],
        );
        recorder.call_method("start", Vec::new());
        assert_eq!(recorder.get_property("state").to_js_string(), "recording");
        recorder.call_method("pause", Vec::new());
        assert_eq!(recorder.get_property("state").to_js_string(), "paused");
        recorder.call_method("resume", Vec::new());
        assert_eq!(recorder.get_property("state").to_js_string(), "recording");
        crate::audio_input::push_microphone_samples("media-test:recorder-wav", &[0.5]);
        assert!(poll_recorders() >= 1);
        recorder.call_method("requestData", Vec::new());
        recorder.call_method("stop", Vec::new());
        assert_eq!(recorder.get_property("state").to_js_string(), "inactive");
        assert!(stopped.get());
        assert_eq!(chunks.borrow().len(), 2);
        let blob = chunks.borrow()[1].clone();
        assert_eq!(blob.get_property("type").to_js_string(), DEFAULT_AUDIO_MIME);
        let bytes = crate::files::blob_bytes(&blob).expect("wav bytes");
        let (channels, sample_rate, _, data_len, _) = wav_fields(&bytes);
        assert_eq!(channels, 1);
        assert_eq!(sample_rate, 8_000);
        assert!(data_len > 0);
        let pcm = pcm_i16(&bytes);
        assert!(pcm.iter().any(|sample| *sample != 0), "{pcm:?}");
        stream
            .call_method("getAudioTracks", vec![])
            .get_property("0")
            .call_method("stop", vec![]);
        crate::capability_gate::reset();
        crate::media_devices_web::reset();
    }

    #[test]
    fn audio_recorder_encodes_destination_node_pcm_as_x_wav() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::media_devices_web::reset();
        reset();
        let stream = destination_stream();
        let recorder = w3cos_core::class::construct(
            &media_recorder_class(),
            vec![
                stream,
                Value::object(HashMap::from([(
                    "mimeType".into(),
                    Value::string("audio/x-wav"),
                )])),
            ],
        );
        assert_eq!(
            recorder.get_property("mimeType").to_js_string(),
            "audio/x-wav"
        );
        let chunks = collect_blobs(&recorder);
        recorder.call_method("start", Vec::new());
        recorder.call_method("stop", Vec::new());
        assert_eq!(chunks.borrow().len(), 1);
        let blob = chunks.borrow()[0].clone();
        assert_eq!(blob.get_property("type").to_js_string(), "audio/x-wav");
        let bytes = crate::files::blob_bytes(&blob).expect("wav bytes");
        let (channels, sample_rate, _, data_len, _) = wav_fields(&bytes);
        assert!(channels >= 1);
        assert_eq!(sample_rate, 8_000);
        assert!(data_len > 0);
        assert!(pcm_i16(&bytes).iter().any(|sample| *sample != 0));
        crate::media_devices_web::reset();
    }

    #[test]
    fn audio_recorder_does_not_invent_pcm_for_host_audioinput() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::media_devices_web::reset();
        reset();
        crate::media_devices_web::set_devices(vec![crate::media_devices_web::MediaDevice {
            device_id: "mic".into(),
            kind: "audioinput".into(),
            label: "Virtual microphone".into(),
            group_id: "virtual".into(),
        }]);
        crate::capability_gate::grant("microphone");
        let (ok, stream) = settle(crate::media_devices_web::media_devices_value().call_method(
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
        assert!(
            crate::audio_input::source_for_track(&track.get_property("id").to_js_string())
                .is_none()
        );
        let recorder = w3cos_core::class::construct(&media_recorder_class(), vec![stream]);
        assert_eq!(
            recorder.get_property("mimeType").to_js_string(),
            DEFAULT_AUDIO_MIME
        );
        assert_eq!(
            thrown_name(|| recorder.call_method("start", Vec::new())),
            "NotSupportedError"
        );
        crate::capability_gate::reset();
        crate::media_devices_web::reset();
    }

    #[test]
    fn encode_wav_writes_pcm16_riff_from_real_samples() {
        let bytes = encode_wav(8_000, 1, &[0.5, -0.5, 0.25, -0.25]).expect("wav");
        let (channels, sample_rate, bits, data_len, block_align) = wav_fields(&bytes);
        assert_eq!(
            (channels, sample_rate, bits, data_len, block_align),
            (1, 8_000, 16, 8, 2)
        );
        let pcm = pcm_i16(&bytes);
        assert_eq!(pcm[0], f32_to_i16(0.5));
        assert_eq!(pcm[1], f32_to_i16(-0.5));
        assert!(pcm.iter().any(|sample| *sample != 0));
    }

    #[test]
    fn encode_avi_writes_uncompressed_rgb24_from_real_pixels() {
        let frame = RecordedFrame {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 40, 50, 60, 255],
            timestamp_us: 0.0,
        };
        let bytes = encode_avi(&[frame]).expect("avi");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"AVI ");
        let chunk = bytes
            .windows(4)
            .position(|window| window == b"00db")
            .expect("frame chunk");
        let payload = &bytes[chunk + 8..];
        assert_eq!(&payload[0..3], &[30, 20, 10]);
        assert_eq!(&payload[3..6], &[60, 50, 40]);
    }

    #[test]
    fn crop_targets_are_branded_from_real_elements() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        let element =
            crate::jsdom::document_value().call_method("createElement", vec![Value::string("div")]);
        let target = std::rc::Rc::new(RefCell::new(Value::Undefined));
        let target_for_callback = std::rc::Rc::clone(&target);
        crop_target_class()
            .call_method("fromElement", vec![element])
            .call_method(
                "then",
                vec![Value::function(move |_, args| {
                    *target_for_callback.borrow_mut() = args[0].clone();
                    Value::Undefined
                })],
            );
        w3cos_core::promise::drain_microtasks();
        assert!(w3cos_core::class::instance_of(
            &target.borrow(),
            &crop_target_class()
        ));
    }

    #[test]
    fn recorder_capture_controller_callbacks_and_tracks_are_realm_owned() {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        reset();

        let old_recorder_class = media_recorder_class();
        let old_capture_class = image_capture_class();
        let old_controller_class = capture_controller_class();
        let stream = crate::media_devices_web::stream_value(Vec::new());
        let stream_weak = crate::jsdom::weak_realm_object(&stream);
        let recorder = w3cos_core::class::construct(&old_recorder_class, vec![stream.clone()]);
        drop(stream);
        let track = crate::media_devices_web::track_value("video", "camera");
        let capture = w3cos_core::class::construct(&old_capture_class, vec![track]);
        let controller = w3cos_core::class::construct(&old_controller_class, Vec::new());

        let recorder_marker = std::rc::Rc::new(());
        let recorder_marker_weak = std::rc::Rc::downgrade(&recorder_marker);
        recorder.set_property(
            "ondataavailable",
            Value::function(move |_, _| {
                let _ = &recorder_marker;
                Value::Undefined
            }),
        );
        let controller_marker = std::rc::Rc::new(());
        let controller_marker_weak = std::rc::Rc::downgrade(&controller_marker);
        controller.set_property(
            "onzoomlevelchange",
            Value::function(move |_, _| {
                let _ = &controller_marker;
                Value::Undefined
            }),
        );
        let _ = w3cos_core::catch_js(|| recorder.call_method("start", Vec::new()));

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        reset();

        assert!(!old_recorder_class.strict_eq(&media_recorder_class()));
        assert!(!old_capture_class.strict_eq(&image_capture_class()));
        assert!(!old_controller_class.strict_eq(&capture_controller_class()));
        for class in [old_recorder_class, old_capture_class, old_controller_class] {
            assert!(class.call(Value::Undefined, Vec::new()).is_undefined());
        }
        assert!(recorder.get_property("state").is_undefined());
        assert!(recorder.get_property("stream").is_undefined());
        assert!(recorder.get_property("ondataavailable").is_undefined());
        assert!(recorder.call_method("start", Vec::new()).is_undefined());
        assert!(capture.get_property("track").is_undefined());
        assert!(capture.call_method("takePhoto", Vec::new()).is_undefined());
        assert!(controller.get_property("onzoomlevelchange").is_undefined());
        assert!(
            controller
                .call_method("increaseZoomLevel", Vec::new())
                .is_undefined()
        );
        assert!(stream_weak.upgrade().is_none());
        assert!(recorder_marker_weak.upgrade().is_none());
        assert!(controller_marker_weak.upgrade().is_none());
    }
}
