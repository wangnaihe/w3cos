//! macOS `AVSpeechSynthesizer` backend for `speechSynthesis`.
//!
//! Voices come from `AVSpeechSynthesisVoice.speechVoices`. A missing class
//! or an empty list is `synthesis-unavailable`. The synthesizer runs on a
//! worker thread; the JavaScript thread only polls `isSpeaking` / `isPaused`.

use std::ffi::{CStr, CString};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use objc2_06::runtime::{AnyClass, AnyObject};
use objc2_06::{msg_send, rc::Retained};

use super::{NativeJob, SpeakError, SpeakEvent, SpeakRequest, VoiceInfo};

const POLL: Duration = Duration::from_millis(50);

struct Session {
    job: Arc<NativeJob>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

static SESSION: OnceLock<Session> = OnceLock::new();

fn session() -> &'static Session {
    SESSION.get_or_init(|| Session {
        job: Arc::new(NativeJob::new()),
        worker: Mutex::new(None),
    })
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

fn ns_string(value: &str) -> Option<Retained<AnyObject>> {
    let value = CString::new(value).ok()?;
    let class = AnyClass::get(c"NSString")?;
    let string: *mut AnyObject = unsafe { msg_send![class, stringWithUTF8String: value.as_ptr()] };
    unsafe { Retained::retain(string) }
}

fn rust_string(value: *mut AnyObject) -> String {
    if value.is_null() {
        return String::new();
    }
    let bytes: *const std::ffi::c_char = unsafe { msg_send![&*value, UTF8String] };
    if bytes.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(bytes) }
        .to_string_lossy()
        .into_owned()
}

pub(super) fn list_voices() -> Vec<VoiceInfo> {
    let Some(class) = AnyClass::get(c"AVSpeechSynthesisVoice") else {
        return Vec::new();
    };
    let voices: *mut AnyObject = unsafe { msg_send![class, speechVoices] };
    if voices.is_null() {
        return Vec::new();
    }
    let count: usize = unsafe { msg_send![&*voices, count] };
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let voice: *mut AnyObject = unsafe { msg_send![&*voices, objectAtIndex: index] };
        if voice.is_null() {
            continue;
        }
        let name: *mut AnyObject = unsafe { msg_send![&*voice, name] };
        let lang: *mut AnyObject = unsafe { msg_send![&*voice, language] };
        let identifier: *mut AnyObject = unsafe { msg_send![&*voice, identifier] };
        let name = rust_string(name);
        let lang = rust_string(lang);
        let identifier = rust_string(identifier);
        if name.is_empty() && identifier.is_empty() {
            continue;
        }
        out.push(VoiceInfo {
            name: if name.is_empty() {
                identifier.clone()
            } else {
                name
            },
            lang,
            voice_uri: if identifier.is_empty() {
                format!("avspeech:{index}")
            } else {
                identifier
            },
            local_service: true,
            default: index == 0,
        });
    }
    out
}

pub(super) fn speak(request: SpeakRequest) -> Result<(), SpeakError> {
    if AnyClass::get(c"AVSpeechSynthesizer").is_none() || list_voices().is_empty() {
        return Err(SpeakError::Unavailable);
    }
    cancel();
    let job = Arc::clone(&session().job);
    job.pause.store(false, std::sync::atomic::Ordering::SeqCst);
    job.cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    job.running.store(true, std::sync::atomic::Ordering::SeqCst);
    let worker = std::thread::Builder::new()
        .name("w3cos-tts".into())
        .spawn(move || run_speak(job, request))
        .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
    *session()
        .worker
        .lock()
        .expect("speech synthesis worker mutex poisoned") = Some(worker);
    Ok(())
}

pub(super) fn cancel() {
    let session = session();
    session
        .job
        .cancel
        .store(true, std::sync::atomic::Ordering::SeqCst);
    session
        .job
        .running
        .store(false, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut worker) = session.worker.lock()
        && let Some(handle) = worker.take()
    {
        let _ = handle.join();
    }
    let _ = session.job.take();
}

pub(super) fn pause() {
    session()
        .job
        .pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
}

pub(super) fn resume() {
    session()
        .job
        .pause
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

pub(super) fn poll_events() -> Vec<SpeakEvent> {
    session().job.take()
}

pub(super) fn reset() {
    cancel();
}

pub(super) fn busy() -> bool {
    session()
        .job
        .running
        .load(std::sync::atomic::Ordering::SeqCst)
}

fn run_speak(job: Arc<NativeJob>, request: SpeakRequest) {
    if let Err(error) = speak_av(&job, &request) {
        job.push(SpeakEvent::Error { code: error.code() });
    }
    job.running
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

fn speak_av(job: &NativeJob, request: &SpeakRequest) -> Result<(), SpeakError> {
    let synth_class = AnyClass::get(c"AVSpeechSynthesizer").ok_or(SpeakError::Unavailable)?;
    let utterance_class = AnyClass::get(c"AVSpeechUtterance").ok_or(SpeakError::Unavailable)?;
    let text = ns_string(&request.text).ok_or(SpeakError::Failed("invalid-argument"))?;
    let utterance: *mut AnyObject =
        unsafe { msg_send![utterance_class, speechUtteranceWithString: &*text] };
    let utterance =
        unsafe { Retained::retain(utterance) }.ok_or(SpeakError::Failed("synthesis-failed"))?;
    let rate = av_rate(request.rate);
    let pitch = request.pitch.clamp(0.5, 2.0) as f32;
    let volume = request.volume.clamp(0.0, 1.0) as f32;
    unsafe {
        let _: () = msg_send![&*utterance, setRate: rate];
        let _: () = msg_send![&*utterance, setPitchMultiplier: pitch];
        let _: () = msg_send![&*utterance, setVolume: volume];
    }
    if let Some(voice) = select_voice(&request.voice_uri, &request.lang) {
        let _: () = unsafe { msg_send![&*utterance, setVoice: &*voice] };
    }
    let synth: *mut AnyObject = unsafe { msg_send![synth_class, new] };
    let synth = unsafe { Retained::from_raw(synth) }.ok_or(SpeakError::Unavailable)?;
    let _: () = unsafe { msg_send![&*synth, speakUtterance: &*utterance] };
    job.push(SpeakEvent::Start);
    let mut paused = false;
    loop {
        if job.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            let _: bool = unsafe { msg_send![&*synth, stopSpeakingAtBoundary: 0usize] };
            return Ok(());
        }
        let want_pause = job.pause.load(std::sync::atomic::Ordering::SeqCst);
        if want_pause && !paused {
            let _: bool = unsafe { msg_send![&*synth, pauseSpeakingAtBoundary: 0usize] };
            paused = true;
        } else if !want_pause && paused {
            let _: bool = unsafe { msg_send![&*synth, continueSpeaking] };
            paused = false;
        }
        let speaking: bool = unsafe { msg_send![&*synth, isSpeaking] };
        let is_paused: bool = unsafe { msg_send![&*synth, isPaused] };
        if !speaking && !is_paused {
            job.push(SpeakEvent::End);
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
}

fn av_rate(web_rate: f64) -> f32 {
    let web_rate = web_rate.clamp(0.1, 10.0);
    if web_rate >= 1.0 {
        (0.5 + (web_rate - 1.0) / 9.0 * 0.5) as f32
    } else {
        (0.5 * web_rate) as f32
    }
}

fn select_voice(voice_uri: &str, lang: &str) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"AVSpeechSynthesisVoice")?;
    if !voice_uri.is_empty() {
        if let Some(identifier) = ns_string(voice_uri) {
            let voice: *mut AnyObject =
                unsafe { msg_send![class, voiceWithIdentifier: &*identifier] };
            if let Some(voice) = unsafe { Retained::retain(voice) } {
                return Some(voice);
            }
        }
    }
    if !lang.is_empty()
        && let Some(language) = ns_string(lang)
    {
        let voice: *mut AnyObject = unsafe { msg_send![class, voiceWithLanguage: &*language] };
        return unsafe { Retained::retain(voice) };
    }
    None
}
