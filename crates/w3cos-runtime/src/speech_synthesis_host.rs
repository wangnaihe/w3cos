//! Desktop host adapter for `window.speechSynthesis`.
//!
//! The JavaScript queue, utterance events, and `speaking` / `pending` /
//! `paused` flags live in [`crate::speech_synthesis_web`]. This module talks
//! to a native engine when one is actually present:
//!
//! - Linux: Speech Dispatcher over its SSIP unix socket, then `espeak-ng`
//!   (or `espeak`) as a process fallback. No `libspeechd` / `libespeak` link.
//! - macOS: `AVSpeechSynthesizer`.
//! - Windows: SAPI `ISpVoice`.
//!
//! A missing daemon, binary, or voice list is empty voices plus
//! `synthesis-unavailable`. Tests and compiled-JS fixtures inject voices
//! through [`install_mock`]; unit tests never open the host engine unless
//! `W3COS_TTS_DEVICE_TESTS=1`.
//!
//! The desktop adapter is the `host-speech-synthesis` feature. It is part of
//! the crate `default` set and of `w3cos-shell`. Ordinary AOT linkage leaves
//! it off (`W3COS_RUNTIME_FEATURES=host-speech-synthesis` for a generated
//! app).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceInfo {
    pub name: String,
    pub lang: String,
    pub voice_uri: String,
    pub local_service: bool,
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpeakRequest {
    pub text: String,
    pub lang: String,
    pub voice_uri: String,
    pub rate: f64,
    pub pitch: f64,
    pub volume: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeakEvent {
    Start,
    End,
    Error { code: &'static str },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeakError {
    Unavailable,
    Failed(&'static str),
}

impl SpeakError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable => "synthesis-unavailable",
            Self::Failed(code) => code,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackendKind {
    Platform,
    Mock,
    Unavailable,
}

struct Mock {
    voices: Vec<VoiceInfo>,
    events: VecDeque<SpeakEvent>,
    speaking: bool,
    paused: bool,
    started: bool,
    last_request: Option<SpeakRequest>,
}

thread_local! {
    static KIND: RefCell<BackendKind> = const { RefCell::new(BackendKind::Platform) };
    static MOCK: RefCell<Mock> = const { RefCell::new(Mock {
        voices: Vec::new(),
        events: VecDeque::new(),
        speaking: false,
        paused: false,
        started: false,
        last_request: None,
    }) };
}

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-speech-synthesis",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "speech-dispatcher"
    }
    #[cfg(all(feature = "host-speech-synthesis", target_os = "macos"))]
    {
        "AVSpeechSynthesizer"
    }
    #[cfg(all(feature = "host-speech-synthesis", target_os = "windows"))]
    {
        "SAPI"
    }
    #[cfg(not(all(
        feature = "host-speech-synthesis",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

pub fn platform_enabled() -> bool {
    if !desktop_adapter() {
        return false;
    }
    #[cfg(test)]
    {
        std::env::var_os("W3COS_TTS_DEVICE_TESTS").is_some_and(|value| value == "1")
    }
    #[cfg(not(test))]
    {
        true
    }
}

fn desktop_adapter() -> bool {
    #[cfg(all(
        feature = "host-speech-synthesis",
        any(
            all(target_os = "linux", not(target_env = "ohos")),
            target_os = "macos",
            target_os = "windows"
        )
    ))]
    {
        true
    }
    #[cfg(not(all(
        feature = "host-speech-synthesis",
        any(
            all(target_os = "linux", not(target_env = "ohos")),
            target_os = "macos",
            target_os = "windows"
        )
    )))]
    {
        false
    }
}

pub fn install_mock(voices: Vec<VoiceInfo>) {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Mock);
    MOCK.with(|mock| {
        *mock.borrow_mut() = Mock {
            voices,
            events: VecDeque::new(),
            speaking: false,
            paused: false,
            started: false,
            last_request: None,
        };
    });
}

pub fn install_unavailable() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Unavailable);
    MOCK.with(|mock| {
        *mock.borrow_mut() = Mock {
            voices: Vec::new(),
            events: VecDeque::new(),
            speaking: false,
            paused: false,
            started: false,
            last_request: None,
        };
    });
}

pub fn last_mock_request() -> Option<SpeakRequest> {
    MOCK.with(|mock| mock.borrow().last_request.clone())
}

pub fn reset() {
    KIND.with(|kind| *kind.borrow_mut() = BackendKind::Platform);
    MOCK.with(|mock| {
        *mock.borrow_mut() = Mock {
            voices: Vec::new(),
            events: VecDeque::new(),
            speaking: false,
            paused: false,
            started: false,
            last_request: None,
        };
    });
    platform::reset();
}

pub fn list_voices() -> Vec<VoiceInfo> {
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Mock => MOCK.with(|mock| mock.borrow().voices.clone()),
        BackendKind::Unavailable => Vec::new(),
        BackendKind::Platform => {
            if platform_enabled() {
                platform::list_voices()
            } else {
                Vec::new()
            }
        }
    }
}

pub fn speak(request: SpeakRequest) -> Result<(), SpeakError> {
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Unavailable => Err(SpeakError::Unavailable),
        BackendKind::Mock => {
            MOCK.with(|mock| {
                let mut mock = mock.borrow_mut();
                mock.last_request = Some(request);
                mock.speaking = true;
                mock.paused = false;
                mock.started = false;
                mock.events.clear();
            });
            Ok(())
        }
        BackendKind::Platform => {
            if !platform_enabled() {
                return Err(SpeakError::Unavailable);
            }
            platform::speak(request)
        }
    }
}

pub fn cancel() {
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Mock | BackendKind::Unavailable => {
            MOCK.with(|mock| {
                let mut mock = mock.borrow_mut();
                mock.speaking = false;
                mock.paused = false;
                mock.started = false;
                mock.events.clear();
            });
        }
        BackendKind::Platform => platform::cancel(),
    }
}

pub fn pause() {
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Mock => {
            MOCK.with(|mock| mock.borrow_mut().paused = true);
        }
        BackendKind::Unavailable => {}
        BackendKind::Platform => platform::pause(),
    }
}

pub fn resume() {
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Mock => {
            MOCK.with(|mock| mock.borrow_mut().paused = false);
        }
        BackendKind::Unavailable => {}
        BackendKind::Platform => platform::resume(),
    }
}

pub fn poll_events() -> Vec<SpeakEvent> {
    match KIND.with(|kind| *kind.borrow()) {
        BackendKind::Mock => MOCK.with(|mock| {
            let mut mock = mock.borrow_mut();
            if mock.speaking && !mock.started {
                mock.started = true;
                mock.events.push_back(SpeakEvent::Start);
            }
            if mock.speaking && mock.started && !mock.paused {
                mock.speaking = false;
                mock.events.push_back(SpeakEvent::End);
            }
            mock.events.drain(..).collect()
        }),
        BackendKind::Unavailable => Vec::new(),
        BackendKind::Platform => platform::poll_events(),
    }
}

pub fn next_deadline() -> Option<Instant> {
    let mock_busy = KIND.with(|kind| *kind.borrow()) == BackendKind::Mock
        && MOCK.with(|mock| mock.borrow().speaking);
    if mock_busy || platform::busy() {
        Some(Instant::now() + Duration::from_millis(50))
    } else {
        None
    }
}

pub(crate) fn clamp_rate(value: f64) -> f64 {
    if !value.is_finite() {
        1.0
    } else {
        value.clamp(0.1, 10.0)
    }
}

pub(crate) fn clamp_pitch(value: f64) -> f64 {
    if !value.is_finite() {
        1.0
    } else {
        value.clamp(0.0, 2.0)
    }
}

pub(crate) fn clamp_volume(value: f64) -> f64 {
    if !value.is_finite() {
        1.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

#[cfg(all(
    feature = "host-speech-synthesis",
    target_os = "linux",
    not(target_env = "ohos")
))]
#[path = "speech_synthesis_linux.rs"]
mod platform;

#[cfg(all(feature = "host-speech-synthesis", target_os = "macos"))]
#[path = "speech_synthesis_macos.rs"]
mod platform;

#[cfg(all(feature = "host-speech-synthesis", target_os = "windows"))]
#[path = "speech_synthesis_windows.rs"]
mod platform;

#[cfg(not(all(
    feature = "host-speech-synthesis",
    any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )
)))]
mod platform {
    use super::{SpeakError, SpeakEvent, SpeakRequest, VoiceInfo};

    pub(super) fn list_voices() -> Vec<VoiceInfo> {
        Vec::new()
    }

    pub(super) fn speak(_request: SpeakRequest) -> Result<(), SpeakError> {
        Err(SpeakError::Unavailable)
    }

    pub(super) fn cancel() {}
    pub(super) fn pause() {}
    pub(super) fn resume() {}
    pub(super) fn poll_events() -> Vec<SpeakEvent> {
        Vec::new()
    }
    pub(super) fn reset() {}
    pub(super) fn busy() -> bool {
        false
    }
}

/// Shared flags for a native speak worker. The platform modules post events
/// here; the JavaScript thread drains them.
#[allow(dead_code)]
pub(crate) struct NativeJob {
    pub events: std::sync::Mutex<VecDeque<SpeakEvent>>,
    pub pause: AtomicBool,
    pub cancel: AtomicBool,
    pub running: AtomicBool,
}

#[allow(dead_code)]
impl NativeJob {
    pub fn new() -> Self {
        Self {
            events: std::sync::Mutex::new(VecDeque::new()),
            pause: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            running: AtomicBool::new(false),
        }
    }

    pub fn push(&self, event: SpeakEvent) {
        if let Ok(mut events) = self.events.lock() {
            events.push_back(event);
        }
    }

    pub fn take(&self) -> Vec<SpeakEvent> {
        self.events
            .lock()
            .map(|mut events| events.drain(..).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-speech-synthesis",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "speech-dispatcher");
        #[cfg(all(feature = "host-speech-synthesis", target_os = "macos"))]
        assert_eq!(backend_name(), "AVSpeechSynthesizer");
        #[cfg(all(feature = "host-speech-synthesis", target_os = "windows"))]
        assert_eq!(backend_name(), "SAPI");
        #[cfg(not(all(
            feature = "host-speech-synthesis",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn mock_voices_and_auto_complete_do_not_need_a_daemon() {
        reset();
        install_mock(vec![VoiceInfo {
            name: "W3COS Test".into(),
            lang: "en-US".into(),
            voice_uri: "mock:w3cos".into(),
            local_service: true,
            default: true,
        }]);
        let voices = list_voices();
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].name, "W3COS Test");
        speak(SpeakRequest {
            text: "hello".into(),
            lang: "en-US".into(),
            voice_uri: "mock:w3cos".into(),
            rate: 1.0,
            pitch: 1.0,
            volume: 1.0,
        })
        .expect("mock speak");
        assert_eq!(
            last_mock_request().map(|request| request.text),
            Some("hello".into())
        );
        assert_eq!(poll_events(), vec![SpeakEvent::Start, SpeakEvent::End]);
        reset();
    }

    #[test]
    fn unavailable_injection_has_no_voices_and_refuses_speak() {
        reset();
        install_unavailable();
        assert!(list_voices().is_empty());
        assert_eq!(
            speak(SpeakRequest {
                text: "hello".into(),
                lang: String::new(),
                voice_uri: String::new(),
                rate: 1.0,
                pitch: 1.0,
                volume: 1.0,
            }),
            Err(SpeakError::Unavailable)
        );
        reset();
    }

    #[test]
    fn unit_tests_do_not_open_the_host_engine() {
        reset();
        assert!(list_voices().is_empty() || !platform_enabled());
        if !platform_enabled() {
            assert_eq!(
                speak(SpeakRequest {
                    text: "hello".into(),
                    lang: String::new(),
                    voice_uri: String::new(),
                    rate: 1.0,
                    pitch: 1.0,
                    volume: 1.0,
                }),
                Err(SpeakError::Unavailable)
            );
        }
        reset();
    }
}
