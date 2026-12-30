//! Windows SAPI `ISpVoice` backend for `speechSynthesis`.
//!
//! Voices are enumerated from the SAPI token category. A missing COM class
//! or an empty token list is `synthesis-unavailable`. Pause and resume use
//! `ISpVoice::Pause` / `Resume`; completion is `WaitUntilDone(0)`.

use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Media::Speech::{
    IEnumSpObjectTokens, ISpObjectToken, ISpObjectTokenCategory, ISpVoice, SPCAT_VOICES, SPF_ASYNC,
    SPF_IS_NOT_XML, SPF_IS_XML, SPF_PURGEBEFORESPEAK, SpObjectTokenCategory, SpVoice,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::{Interface, PCWSTR, PWSTR, w};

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

struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, SpeakError> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|_| SpeakError::Unavailable)?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_pwstr(value: PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    unsafe { value.to_string() }.unwrap_or_default()
}

pub(super) fn list_voices() -> Vec<VoiceInfo> {
    enumerate_voices().unwrap_or_default()
}

fn enumerate_voices() -> Result<Vec<VoiceInfo>, SpeakError> {
    let _com = ComGuard::new()?;
    unsafe {
        let category: ISpObjectTokenCategory =
            CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)
                .map_err(|_| SpeakError::Unavailable)?;
        category
            .SetId(PCWSTR(SPCAT_VOICES.as_ptr()), false)
            .map_err(|_| SpeakError::Unavailable)?;
        let enumerator: IEnumSpObjectTokens = category
            .EnumTokens(PCWSTR::null(), PCWSTR::null())
            .map_err(|_| SpeakError::Unavailable)?;
        let mut voices = Vec::new();
        loop {
            let mut token: Option<ISpObjectToken> = None;
            enumerator
                .Next(1, &mut token, None)
                .map_err(|_| SpeakError::Unavailable)?;
            let Some(token) = token else {
                break;
            };
            let mut id = PWSTR::null();
            if token.GetId(&mut id).is_ok() {
                let voice_uri = from_pwstr(id);
                if !id.is_null() {
                    CoTaskMemFree(Some(id.0.cast()));
                }
                let display = token.GetStringValue(PCWSTR::null()).ok().map(|value| {
                    let text = from_pwstr(value);
                    if !value.is_null() {
                        CoTaskMemFree(Some(value.0.cast()));
                    }
                    text
                });
                let lang = token_lang(&token).unwrap_or_else(|| "en-US".into());
                let default = voices.is_empty();
                voices.push(VoiceInfo {
                    name: display
                        .filter(|value| !value.is_empty())
                        .unwrap_or_else(|| {
                            voice_uri.rsplit('\\').next().unwrap_or("SAPI").to_string()
                        }),
                    lang,
                    voice_uri,
                    local_service: true,
                    default,
                });
            }
        }
        Ok(voices)
    }
}

fn token_lang(token: &ISpObjectToken) -> Option<String> {
    unsafe {
        let mut value = PWSTR::null();
        token.GetStringValue(w!("Language")).ok()?;
        let _ = token.GetStringValue(w!("Language")).ok().map(|raw| {
            value = raw;
        });
        if value.is_null() {
            return None;
        }
        let text = from_pwstr(value);
        CoTaskMemFree(Some(value.0.cast()));
        if text.is_empty() { None } else { Some(text) }
    }
}

pub(super) fn speak(request: SpeakRequest) -> Result<(), SpeakError> {
    if list_voices().is_empty() {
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
    if let Err(error) = speak_sapi(&job, &request) {
        job.push(SpeakEvent::Error { code: error.code() });
    }
    job.running
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

fn speak_sapi(job: &NativeJob, request: &SpeakRequest) -> Result<(), SpeakError> {
    let _com = ComGuard::new()?;
    unsafe {
        let voice: ISpVoice =
            CoCreateInstance(&SpVoice, None, CLSCTX_ALL).map_err(|_| SpeakError::Unavailable)?;
        let rate = (((request.rate - 1.0) / 0.9) * 10.0)
            .round()
            .clamp(-10.0, 10.0) as i32;
        let volume = (request.volume * 100.0).round().clamp(0.0, 100.0) as u16;
        let _ = voice.SetRate(rate);
        let _ = voice.SetVolume(volume);
        if !request.voice_uri.is_empty() {
            if let Ok(category) = CoCreateInstance::<_, ISpObjectTokenCategory>(
                &SpObjectTokenCategory,
                None,
                CLSCTX_ALL,
            ) {
                if category.SetId(PCWSTR(SPCAT_VOICES.as_ptr()), false).is_ok() {
                    if let Ok(enumerator) = category.EnumTokens(PCWSTR::null(), PCWSTR::null()) {
                        loop {
                            let mut token: Option<ISpObjectToken> = None;
                            if enumerator.Next(1, &mut token, None).is_err() {
                                break;
                            }
                            let Some(token) = token else { break };
                            let mut id = PWSTR::null();
                            if token.GetId(&mut id).is_ok() {
                                let uri = from_pwstr(id);
                                if !id.is_null() {
                                    CoTaskMemFree(Some(id.0.cast()));
                                }
                                if uri == request.voice_uri {
                                    let _ = voice.SetVoice(&token);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        let pitch_mid = ((request.pitch - 1.0) * 10.0).round().clamp(-10.0, 10.0) as i32;
        let escaped = request
            .text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let payload = if pitch_mid == 0 {
            request.text.clone()
        } else {
            format!("<pitch absmiddle=\"{pitch_mid}\">{escaped}</pitch>")
        };
        let flags = if pitch_mid == 0 {
            SPF_ASYNC.0 | SPF_IS_NOT_XML.0 | SPF_PURGEBEFORESPEAK.0
        } else {
            SPF_ASYNC.0 | SPF_IS_XML.0 | SPF_PURGEBEFORESPEAK.0
        };
        let text = wide(&payload);
        voice
            .Speak(PCWSTR(text.as_ptr()), flags as u32, None)
            .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
        job.push(SpeakEvent::Start);
        let mut paused = false;
        loop {
            if job.cancel.load(std::sync::atomic::Ordering::SeqCst) {
                let empty = wide("");
                let _ = voice.Speak(
                    PCWSTR(empty.as_ptr()),
                    (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32,
                    None,
                );
                return Ok(());
            }
            let want_pause = job.pause.load(std::sync::atomic::Ordering::SeqCst);
            if want_pause && !paused {
                let _ = voice.Pause();
                paused = true;
            } else if !want_pause && paused {
                let _ = voice.Resume();
                paused = false;
            }
            match voice.WaitUntilDone(0) {
                Ok(()) => {
                    job.push(SpeakEvent::End);
                    return Ok(());
                }
                Err(_) => std::thread::sleep(POLL),
            }
        }
    }
}
