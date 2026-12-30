//! Browser-shaped Web Speech synthesis queue.
//!
//! Queue state, `speaking` / `pending` / `paused`, and utterance events are
//! preserved on every target. Audible output is delegated to
//! [`crate::speech_synthesis_host`]: a real desktop engine when the
//! `host-speech-synthesis` adapter can reach one, a test mock, or a truthful
//! `SpeechSynthesisErrorEvent` (`synthesis-unavailable`) when no voice exists.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Once;

use w3cos_core::Value;

use crate::speech_synthesis_host::{self, SpeakEvent, SpeakRequest, VoiceInfo};

thread_local! {
    static SYNTHESIS_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static UTTERANCE_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static VOICE_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static SYNTHESIS_VALUE: RefCell<Option<Value>> = const { RefCell::new(None) };
    static QUEUED: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static CURRENT: RefCell<Option<Value>> = const { RefCell::new(None) };
    static PAUSED: Cell<bool> = const { Cell::new(false) };
    static VOICESCHANGED_SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static VOICE_CACHE: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

fn illegal_class(
    slot: &'static std::thread::LocalKey<RefCell<Option<Value>>>,
    name: &'static str,
    members: &'static [&'static str],
    event_target: bool,
) -> Value {
    slot.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = Value::function(move |_, _| {
            w3cos_core::throw_value(w3cos_core::error_instance(
                "TypeError",
                vec![Value::string(&format!("Illegal constructor: {name}"))],
            ))
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in members {
            prototype.set_property(member, Value::Undefined);
        }
        if event_target {
            w3cos_core::class::set_prototype_of(
                &prototype,
                &crate::web_events::event_target_class().get_property("prototype"),
            );
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn speech_synthesis_class() -> Value {
    illegal_class(
        &SYNTHESIS_CLASS,
        "SpeechSynthesis",
        &[
            "cancel",
            "getVoices",
            "onvoiceschanged",
            "pause",
            "paused",
            "pending",
            "resume",
            "speak",
            "speaking",
        ],
        true,
    )
}

pub fn speech_synthesis_voice_class() -> Value {
    illegal_class(
        &VOICE_CLASS,
        "SpeechSynthesisVoice",
        &["default", "lang", "localService", "name", "voiceURI"],
        false,
    )
}

pub fn speech_synthesis_utterance_class() -> Value {
    UTTERANCE_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let class = Value::function(|this, args| {
            crate::web_events::event_target_class().call(this.clone(), vec![]);
            this.set_property(
                "text",
                Value::string(&args.first().map(Value::to_js_string).unwrap_or_default()),
            );
            this.set_property("lang", Value::string(""));
            this.set_property("pitch", Value::Number(1.0));
            this.set_property("rate", Value::Number(1.0));
            this.set_property("volume", Value::Number(1.0));
            this.set_property("voice", Value::Null);
            for handler in [
                "onboundary",
                "onend",
                "onerror",
                "onmark",
                "onpause",
                "onresume",
                "onstart",
            ] {
                this.set_property(handler, Value::Null);
            }
            Value::Undefined
        });
        class.set_property("name", Value::string("SpeechSynthesisUtterance"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "lang",
            "onboundary",
            "onend",
            "onerror",
            "onmark",
            "onpause",
            "onresume",
            "onstart",
            "pitch",
            "rate",
            "text",
            "voice",
            "volume",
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

fn synthesis_event(utterance: &Value, event_type: &str) {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_subclass_class("SpeechSynthesisEvent"),
        vec![
            Value::string(event_type),
            Value::object(HashMap::from([
                ("utterance".into(), utterance.clone()),
                ("charIndex".into(), Value::Number(0.0)),
                ("charLength".into(), Value::Number(0.0)),
                ("elapsedTime".into(), Value::Number(0.0)),
                ("name".into(), Value::string("")),
            ])),
        ],
    );
    utterance.call_method("dispatchEvent", vec![event]);
}

fn synthesis_error_event(utterance: &Value, code: &str) {
    let event = w3cos_core::class::construct(
        &crate::web_events::event_subclass_class("SpeechSynthesisErrorEvent"),
        vec![
            Value::string("error"),
            Value::object(HashMap::from([
                ("utterance".into(), utterance.clone()),
                ("charIndex".into(), Value::Number(0.0)),
                ("charLength".into(), Value::Number(0.0)),
                ("elapsedTime".into(), Value::Number(0.0)),
                ("name".into(), Value::string("")),
                ("error".into(), Value::string(code)),
            ])),
        ],
    );
    event.set_property("utterance", utterance.clone());
    event.set_property("error", Value::string(code));
    utterance.call_method("dispatchEvent", vec![event]);
}

fn voice_value(voice: &VoiceInfo) -> Value {
    let value = Value::object(HashMap::from([
        ("default".into(), Value::Bool(voice.default)),
        ("lang".into(), Value::string(&voice.lang)),
        ("localService".into(), Value::Bool(voice.local_service)),
        ("name".into(), Value::string(&voice.name)),
        ("voiceURI".into(), Value::string(&voice.voice_uri)),
    ]));
    w3cos_core::class::set_prototype_of(
        &value,
        &speech_synthesis_voice_class().get_property("prototype"),
    );
    value
}

fn speak_request(utterance: &Value) -> SpeakRequest {
    let voice = utterance.get_property("voice");
    let mut lang = utterance.get_property("lang").to_js_string();
    let mut voice_uri = String::new();
    if voice.is_object() {
        voice_uri = voice.get_property("voiceURI").to_js_string();
        if lang.is_empty() {
            lang = voice.get_property("lang").to_js_string();
        }
    }
    SpeakRequest {
        text: utterance.get_property("text").to_js_string(),
        lang,
        voice_uri,
        rate: speech_synthesis_host::clamp_rate(utterance.get_property("rate").to_number()),
        pitch: speech_synthesis_host::clamp_pitch(utterance.get_property("pitch").to_number()),
        volume: speech_synthesis_host::clamp_volume(utterance.get_property("volume").to_number()),
    }
}

fn finish_current(code: Option<&str>) {
    let Some(utterance) = CURRENT.with(|current| current.borrow_mut().take()) else {
        return;
    };
    if let Some(code) = code {
        synthesis_error_event(&utterance, code);
    } else {
        synthesis_event(&utterance, "end");
    }
    schedule_next();
}

fn schedule_next() {
    if PAUSED.with(Cell::get) || CURRENT.with(|current| current.borrow().is_some()) {
        return;
    }
    let next = QUEUED.with(|queued| {
        let mut queued = queued.borrow_mut();
        if queued.is_empty() {
            None
        } else {
            Some(queued.remove(0))
        }
    });
    let Some(utterance) = next else {
        return;
    };
    CURRENT.with(|current| *current.borrow_mut() = Some(utterance.clone()));
    match speech_synthesis_host::speak(speak_request(&utterance)) {
        Ok(()) => {}
        Err(error) => {
            let code = error.code();
            crate::jsdom::queue_microtask_value(Value::function(move |_, _| {
                let still_current =
                    CURRENT.with(|current| current.borrow().as_ref() == Some(&utterance));
                if still_current {
                    finish_current(Some(code));
                }
                Value::Undefined
            }));
        }
    }
}

fn schedule_voiceschanged(synthesis: &Value) {
    if VOICESCHANGED_SCHEDULED.with(Cell::get) {
        return;
    }
    VOICESCHANGED_SCHEDULED.with(|flag| flag.set(true));
    let synthesis = synthesis.clone();
    crate::jsdom::queue_microtask_value(Value::function(move |_, _| {
        let event = w3cos_core::class::construct(
            &crate::web_events::event_class(),
            vec![Value::string("voiceschanged")],
        );
        synthesis.call_method("dispatchEvent", vec![event]);
        Value::Undefined
    }));
}

fn get_voices_array(synthesis: &Value) -> Value {
    let voices = speech_synthesis_host::list_voices();
    if voices.is_empty() {
        static WARNING: Once = Once::new();
        WARNING.call_once(|| {
            if speech_synthesis_host::backend_name() == "none" {
                eprintln!(
                    "[w3cos] warning: speechSynthesis.getVoices() is empty until the \
                     host-speech-synthesis adapter is enabled"
                );
            } else {
                eprintln!(
                    "[w3cos] warning: speechSynthesis.getVoices() is empty; no native \
                     speech engine or voice is available on this host"
                );
            }
        });
    }
    let values: Vec<Value> = voices.iter().map(voice_value).collect();
    VOICE_CACHE.with(|cache| *cache.borrow_mut() = values.clone());
    schedule_voiceschanged(synthesis);
    Value::array(values)
}

pub fn speech_synthesis_value() -> Value {
    SYNTHESIS_VALUE.with(|slot| {
        if let Some(value) = slot.borrow().clone() {
            return value;
        }
        let value = Value::object(HashMap::from([("onvoiceschanged".into(), Value::Null)]));
        crate::web_events::event_target_class().call(value.clone(), vec![]);
        value.set_property(
            "__w3cos_getter_pending",
            Value::function(|_, _| Value::Bool(QUEUED.with(|queued| !queued.borrow().is_empty()))),
        );
        value.set_property(
            "__w3cos_getter_speaking",
            Value::function(|_, _| Value::Bool(CURRENT.with(|current| current.borrow().is_some()))),
        );
        value.set_property(
            "__w3cos_getter_paused",
            Value::function(|_, _| Value::Bool(PAUSED.with(Cell::get))),
        );
        value.set_property(
            "getVoices",
            Value::function(|this, _| get_voices_array(&this)),
        );
        value.set_property(
            "speak",
            Value::function(|_, args| {
                let utterance = args.first().cloned().unwrap_or_default();
                if !w3cos_core::class::instance_of(&utterance, &speech_synthesis_utterance_class())
                {
                    w3cos_core::throw_value(w3cos_core::error_instance(
                        "TypeError",
                        vec![Value::string(
                            "speechSynthesis.speak requires a SpeechSynthesisUtterance",
                        )],
                    ));
                }
                QUEUED.with(|queued| queued.borrow_mut().push(utterance));
                schedule_next();
                Value::Undefined
            }),
        );
        value.set_property(
            "pause",
            Value::function(|_, _| {
                PAUSED.with(|paused| paused.set(true));
                speech_synthesis_host::pause();
                if let Some(current) = CURRENT.with(|current| current.borrow().clone()) {
                    synthesis_event(&current, "pause");
                }
                Value::Undefined
            }),
        );
        value.set_property(
            "resume",
            Value::function(|_, _| {
                let was_paused = PAUSED.with(|paused| paused.replace(false));
                if was_paused {
                    speech_synthesis_host::resume();
                    if let Some(current) = CURRENT.with(|current| current.borrow().clone()) {
                        synthesis_event(&current, "resume");
                    }
                    schedule_next();
                }
                Value::Undefined
            }),
        );
        value.set_property(
            "cancel",
            Value::function(|_, _| {
                QUEUED.with(|queued| queued.borrow_mut().clear());
                CURRENT.with(|current| *current.borrow_mut() = None);
                PAUSED.with(|paused| paused.set(false));
                speech_synthesis_host::cancel();
                Value::Undefined
            }),
        );
        w3cos_core::class::set_prototype_of(
            &value,
            &speech_synthesis_class().get_property("prototype"),
        );
        *slot.borrow_mut() = Some(value.clone());
        value
    })
}

/// Drain native utterance events onto the current SpeechSynthesisUtterance.
pub fn poll_js_events() -> usize {
    let mut dispatched = 0;
    loop {
        let events = speech_synthesis_host::poll_events();
        if events.is_empty() {
            break;
        }
        for event in events {
            let Some(utterance) = CURRENT.with(|current| current.borrow().clone()) else {
                return dispatched;
            };
            match event {
                SpeakEvent::Start => {
                    synthesis_event(&utterance, "start");
                    dispatched += 1;
                }
                SpeakEvent::End => {
                    finish_current(None);
                    dispatched += 1;
                }
                SpeakEvent::Error { code } => {
                    finish_current(Some(code));
                    dispatched += 1;
                }
            }
        }
    }
    dispatched
}

pub fn reset() {
    QUEUED.with(|queued| queued.borrow_mut().clear());
    CURRENT.with(|current| *current.borrow_mut() = None);
    PAUSED.with(|paused| paused.set(false));
    VOICESCHANGED_SCHEDULED.with(|flag| flag.set(false));
    VOICE_CACHE.with(|cache| cache.borrow_mut().clear());
    speech_synthesis_host::reset();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn test_voice() -> VoiceInfo {
        VoiceInfo {
            name: "W3COS Test".into(),
            lang: "en-US".into(),
            voice_uri: "mock:w3cos".into(),
            local_service: true,
            default: true,
        }
    }

    #[test]
    fn unavailable_host_dispatches_synthesis_unavailable() {
        reset();
        speech_synthesis_host::install_unavailable();
        let synthesis = speech_synthesis_value();
        let utterance = w3cos_core::class::construct(
            &speech_synthesis_utterance_class(),
            vec![Value::string("hello")],
        );
        let events = Rc::new(RefCell::new(Vec::new()));
        for event_type in ["start", "end", "error"] {
            let events_for_listener = Rc::clone(&events);
            utterance.call_method(
                "addEventListener",
                vec![
                    Value::string(event_type),
                    Value::function(move |_, args| {
                        let event = args[0].clone();
                        events_for_listener.borrow_mut().push((
                            event.get_property("type").to_js_string(),
                            event.get_property("error").to_js_string(),
                        ));
                        Value::Undefined
                    }),
                ],
            );
        }
        synthesis.call_method("speak", vec![utterance.clone()]);
        assert!(synthesis.get_property("speaking").to_bool());
        assert_eq!(
            synthesis
                .call_method("getVoices", vec![])
                .get_property("length")
                .to_u32(),
            0
        );
        crate::jsdom::drain_microtasks();
        assert_eq!(
            events.borrow().as_slice(),
            [("error".to_string(), "synthesis-unavailable".to_string())]
        );
        assert!(!synthesis.get_property("speaking").to_bool());
        let error = w3cos_core::class::construct(
            &crate::web_events::event_subclass_class("SpeechSynthesisErrorEvent"),
            vec![
                Value::string("error"),
                Value::object(HashMap::from([(
                    "error".into(),
                    Value::string("synthesis-unavailable"),
                )])),
            ],
        );
        assert!(w3cos_core::class::instance_of(
            &error,
            &crate::web_events::event_subclass_class("SpeechSynthesisErrorEvent")
        ));
        reset();
    }

    #[test]
    fn get_voices_dispatches_voiceschanged() {
        reset();
        speech_synthesis_host::install_mock(vec![test_voice()]);
        let synthesis = speech_synthesis_value();
        let events = Rc::new(RefCell::new(Vec::new()));
        let events_for_listener = Rc::clone(&events);
        synthesis.call_method(
            "addEventListener",
            vec![
                Value::string("voiceschanged"),
                Value::function(move |_, args| {
                    events_for_listener
                        .borrow_mut()
                        .push(args[0].get_property("type").to_js_string());
                    Value::Undefined
                }),
            ],
        );
        assert_eq!(
            synthesis
                .call_method("getVoices", vec![])
                .get_property("length")
                .to_u32(),
            1
        );
        crate::jsdom::drain_microtasks();
        assert_eq!(&*events.borrow(), &["voiceschanged"]);
        reset();
    }

    #[test]
    fn mock_voices_are_enumerated_and_branded() {
        reset();
        speech_synthesis_host::install_mock(vec![test_voice()]);
        let synthesis = speech_synthesis_value();
        let voices = synthesis.call_method("getVoices", vec![]);
        assert_eq!(voices.get_property("length").to_u32(), 1);
        let voice = voices.get_property("0");
        assert_eq!(voice.get_property("name").to_js_string(), "W3COS Test");
        assert_eq!(voice.get_property("lang").to_js_string(), "en-US");
        assert!(voice.get_property("localService").to_bool());
        assert!(voice.get_property("default").to_bool());
        assert!(w3cos_core::class::instance_of(
            &voice,
            &speech_synthesis_voice_class()
        ));
        crate::jsdom::drain_microtasks();
        reset();
    }

    #[test]
    fn mock_utterances_are_queued_and_emit_start_end_events() {
        reset();
        speech_synthesis_host::install_mock(vec![test_voice()]);
        let synthesis = speech_synthesis_value();
        let utterance = w3cos_core::class::construct(
            &speech_synthesis_utterance_class(),
            vec![Value::string("hello")],
        );
        let events = Rc::new(RefCell::new(Vec::new()));
        for event_type in ["start", "end"] {
            let events_for_listener = Rc::clone(&events);
            utterance.call_method(
                "addEventListener",
                vec![
                    Value::string(event_type),
                    Value::function(move |_, args| {
                        events_for_listener
                            .borrow_mut()
                            .push(args[0].get_property("type").to_js_string());
                        Value::Undefined
                    }),
                ],
            );
        }
        synthesis.call_method("speak", vec![utterance.clone()]);
        assert!(synthesis.get_property("speaking").to_bool());
        crate::jsdom::drain_microtasks();
        assert_eq!(&*events.borrow(), &["start", "end"]);
        assert!(!synthesis.get_property("speaking").to_bool());
        assert!(w3cos_core::class::instance_of(
            &utterance,
            &crate::web_events::event_target_class()
        ));
        reset();
    }

    #[test]
    fn pause_resume_and_cancel_honor_queue_state() {
        reset();
        speech_synthesis_host::install_mock(vec![test_voice()]);
        let synthesis = speech_synthesis_value();
        let first = w3cos_core::class::construct(
            &speech_synthesis_utterance_class(),
            vec![Value::string("one")],
        );
        let second = w3cos_core::class::construct(
            &speech_synthesis_utterance_class(),
            vec![Value::string("two")],
        );
        let events = Rc::new(RefCell::new(Vec::new()));
        for event_type in ["start", "pause", "resume", "end"] {
            let events_for_listener = Rc::clone(&events);
            first.call_method(
                "addEventListener",
                vec![
                    Value::string(event_type),
                    Value::function(move |_, args| {
                        events_for_listener
                            .borrow_mut()
                            .push(args[0].get_property("type").to_js_string());
                        Value::Undefined
                    }),
                ],
            );
        }
        synthesis.call_method("speak", vec![first.clone()]);
        synthesis.call_method("speak", vec![second]);
        assert!(synthesis.get_property("pending").to_bool());
        synthesis.call_method("pause", vec![]);
        assert!(synthesis.get_property("paused").to_bool());
        assert!(synthesis.get_property("speaking").to_bool());
        crate::jsdom::drain_microtasks();
        assert!(events.borrow().contains(&"start".to_string()));
        assert!(events.borrow().contains(&"pause".to_string()));
        assert!(!events.borrow().contains(&"end".to_string()));
        synthesis.call_method("resume", vec![]);
        crate::jsdom::drain_microtasks();
        assert!(events.borrow().contains(&"resume".to_string()));
        assert!(events.borrow().contains(&"end".to_string()));
        synthesis.call_method("cancel", vec![]);
        assert!(!synthesis.get_property("speaking").to_bool());
        assert!(!synthesis.get_property("pending").to_bool());
        assert!(!synthesis.get_property("paused").to_bool());
        reset();
    }

    #[test]
    fn speak_forwards_lang_voice_rate_pitch_and_volume() {
        reset();
        speech_synthesis_host::install_mock(vec![test_voice()]);
        let synthesis = speech_synthesis_value();
        let utterance = w3cos_core::class::construct(
            &speech_synthesis_utterance_class(),
            vec![Value::string("hello")],
        );
        utterance.set_property("lang", Value::string("en-GB"));
        utterance.set_property("rate", Value::Number(1.5));
        utterance.set_property("pitch", Value::Number(0.5));
        utterance.set_property("volume", Value::Number(0.25));
        let voices = synthesis.call_method("getVoices", vec![]);
        utterance.set_property("voice", voices.get_property("0"));
        synthesis.call_method("speak", vec![utterance]);
        let request = speech_synthesis_host::last_mock_request().expect("request");
        assert_eq!(request.text, "hello");
        assert_eq!(request.lang, "en-GB");
        assert_eq!(request.voice_uri, "mock:w3cos");
        assert_eq!(request.rate, 1.5);
        assert_eq!(request.pitch, 0.5);
        assert_eq!(request.volume, 0.25);
        crate::jsdom::drain_microtasks();
        reset();
    }

    #[test]
    fn feature_off_backend_is_none_on_non_desktop_builds() {
        if speech_synthesis_host::backend_name() == "none" {
            reset();
            let synthesis = speech_synthesis_value();
            let voices = synthesis.call_method("getVoices", vec![]);
            assert_eq!(voices.get_property("length").to_u32(), 0);
            reset();
        }
    }

    #[test]
    fn speak_rejects_non_utterance() {
        reset();
        let synthesis = speech_synthesis_value();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            synthesis.call_method("speak", vec![Value::string("hello")]);
        }));
        assert!(result.is_err());
        reset();
    }
}
