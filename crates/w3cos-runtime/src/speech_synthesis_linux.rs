//! Linux speechSynthesis backend.
//!
//! Prefers Speech Dispatcher over its documented SSIP unix socket so this
//! crate does not link `libspeechd`. When that socket is missing, `espeak-ng`
//! (or `espeak`) is spawned as a process. Neither path invents a voice.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use super::{NativeJob, SpeakError, SpeakEvent, SpeakRequest, VoiceInfo};

const IO_TIMEOUT: Duration = Duration::from_millis(400);
const SPEAK_POLL: Duration = Duration::from_millis(80);

struct Session {
    job: Arc<NativeJob>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

static SESSION: OnceLock<Session> = OnceLock::new();
static ESPEAK_VOICES: OnceLock<Option<Vec<VoiceInfo>>> = OnceLock::new();

fn session() -> &'static Session {
    SESSION.get_or_init(|| Session {
        job: Arc::new(NativeJob::new()),
        worker: Mutex::new(None),
    })
}

pub(super) fn list_voices() -> Vec<VoiceInfo> {
    if let Some(voices) = speechd_voices() {
        if !voices.is_empty() {
            return voices;
        }
    }
    espeak_voices().unwrap_or_default()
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
    let result = if request.voice_uri.starts_with("espeak:") || speechd_socket().is_none() {
        speak_espeak(&job, &request)
    } else {
        match speak_speechd(&job, &request) {
            Err(SpeakError::Unavailable) => speak_espeak(&job, &request),
            other => other,
        }
    };
    if let Err(error) = result {
        job.push(SpeakEvent::Error { code: error.code() });
    }
    job.running
        .store(false, std::sync::atomic::Ordering::SeqCst);
}

fn speechd_socket() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SPEECHD_SOCK") {
        let path = PathBuf::from(path);
        return path.exists().then_some(path);
    }
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = PathBuf::from(runtime).join("speech-dispatcher/speechd.sock");
        if path.exists() {
            return Some(path);
        }
    }
    // SAFETY: getuid is a POSIX query with no preconditions.
    let uid = unsafe { libc::getuid() };
    let path = PathBuf::from(format!("/run/user/{uid}/speech-dispatcher/speechd.sock"));
    path.exists().then_some(path)
}

fn connect_speechd() -> Result<UnixStream, SpeakError> {
    let path = speechd_socket().ok_or(SpeakError::Unavailable)?;
    let stream = UnixStream::connect(path).map_err(|_| SpeakError::Unavailable)?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
    Ok(stream)
}

struct Ssip {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
}

impl Ssip {
    fn open() -> Result<Self, SpeakError> {
        let writer = connect_speechd()?;
        let reader = writer
            .try_clone()
            .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
        let mut ssip = Self {
            writer,
            reader: BufReader::new(reader),
        };
        let (code, _) = ssip.read_response()?;
        if code / 100 != 2 {
            return Err(SpeakError::Unavailable);
        }
        ssip.command("SET SELF CLIENT_NAME w3cos:runtime:tts")?;
        let _ = ssip.command("SET SELF NOTIFICATION ALL ON");
        Ok(ssip)
    }

    fn command(&mut self, line: &str) -> Result<(u16, Vec<String>), SpeakError> {
        self.writer
            .write_all(line.as_bytes())
            .and_then(|_| self.writer.write_all(b"\r\n"))
            .and_then(|_| self.writer.flush())
            .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
        self.read_response()
    }

    fn read_response(&mut self) -> Result<(u16, Vec<String>), SpeakError> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let read = self
                .reader
                .read_line(&mut line)
                .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
            if read == 0 {
                return Err(SpeakError::Unavailable);
            }
            let line = line.trim_end_matches(['\r', '\n']).to_string();
            if line.len() < 3 {
                continue;
            }
            let code = line[..3].parse::<u16>().unwrap_or(0);
            let rest = line.get(4..).unwrap_or("").to_string();
            let sep = line.as_bytes().get(3).copied().unwrap_or(b' ');
            lines.push(rest);
            if sep == b' ' {
                return Ok((code, lines));
            }
        }
    }

    fn speak_text(&mut self, text: &str) -> Result<(), SpeakError> {
        let (code, _) = self.command("SPEAK")?;
        if code != 202 {
            return Err(SpeakError::Failed("synthesis-failed"));
        }
        let payload = text.replace("\r\n", " ").replace('\n', " ");
        let payload = if payload.trim().is_empty() {
            " "
        } else {
            payload.as_str()
        };
        for line in payload.split('\n') {
            if line == "." {
                self.writer
                    .write_all(b"..\r\n")
                    .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
            } else {
                self.writer
                    .write_all(line.as_bytes())
                    .and_then(|_| self.writer.write_all(b"\r\n"))
                    .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
            }
        }
        self.writer
            .write_all(b".\r\n")
            .and_then(|_| self.writer.flush())
            .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
        let (code, _) = self.read_response()?;
        if code / 100 != 2 {
            return Err(SpeakError::Failed("synthesis-failed"));
        }
        Ok(())
    }
}

fn speechd_voices() -> Option<Vec<VoiceInfo>> {
    let mut ssip = Ssip::open().ok()?;
    let (code, lines) = ssip.command("LIST VOICES").ok()?;
    if code / 100 != 2 {
        return None;
    }
    let mut voices = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.is_empty() || line.starts_with("OK") {
            continue;
        }
        let mut parts = line.split('\t');
        let name = parts.next().unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let lang = parts.next().unwrap_or("en").trim();
        voices.push(VoiceInfo {
            name: name.to_string(),
            lang: if lang.is_empty() {
                "en".into()
            } else {
                lang.replace('_', "-")
            },
            voice_uri: format!("speechd:{name}"),
            local_service: true,
            default: index == 0,
        });
    }
    Some(voices)
}

fn speak_speechd(job: &NativeJob, request: &SpeakRequest) -> Result<(), SpeakError> {
    let mut ssip = Ssip::open()?;
    let rate = speechd_param(request.rate, 1.0, 0.1, 10.0);
    let pitch = speechd_param(request.pitch, 1.0, 0.0, 2.0);
    let volume = speechd_param(request.volume, 1.0, 0.0, 1.0);
    let _ = ssip.command(&format!("SET SELF RATE {rate}"));
    let _ = ssip.command(&format!("SET SELF PITCH {pitch}"));
    let _ = ssip.command(&format!("SET SELF VOLUME {volume}"));
    if let Some(name) = request.voice_uri.strip_prefix("speechd:") {
        let _ = ssip.command(&format!("SET SELF SYNTHESIS_VOICE {name}"));
    }
    if !request.lang.is_empty() {
        let lang = request.lang.replace('-', "_");
        let _ = ssip.command(&format!("SET SELF LANGUAGE {lang}"));
    }
    ssip.speak_text(&request.text)?;
    job.push(SpeakEvent::Start);
    wait_speechd(job, &mut ssip)
}

fn wait_speechd(job: &NativeJob, ssip: &mut Ssip) -> Result<(), SpeakError> {
    let mut paused = false;
    loop {
        if job.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = ssip.command("STOP SELF");
            return Ok(());
        }
        let want_pause = job.pause.load(std::sync::atomic::Ordering::SeqCst);
        if want_pause != paused {
            let _ = ssip.command(if want_pause {
                "PAUSE SELF"
            } else {
                "RESUME SELF"
            });
            paused = want_pause;
        }
        ssip.writer
            .set_read_timeout(Some(SPEAK_POLL))
            .map_err(|_| SpeakError::Failed("synthesis-failed"))?;
        match ssip.read_response() {
            Ok((code, _)) => {
                if code == 701 || code == 702 {
                    if code == 701 {
                        job.push(SpeakEvent::End);
                    }
                    return Ok(());
                }
            }
            Err(_) => {
                // Timed out waiting for a notification; keep polling flags.
            }
        }
    }
}

fn speechd_param(value: f64, default: f64, min: f64, max: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let clamped = value.clamp(min, max);
    let mapped = if clamped >= default {
        if (max - default).abs() < f64::EPSILON {
            0.0
        } else {
            (clamped - default) / (max - default) * 100.0
        }
    } else if (default - min).abs() < f64::EPSILON {
        0.0
    } else {
        (clamped - default) / (default - min) * 100.0
    };
    mapped.round().clamp(-100.0, 100.0) as i32
}

fn espeak_bin() -> Option<&'static str> {
    static BIN: OnceLock<Option<&'static str>> = OnceLock::new();
    *BIN.get_or_init(|| {
        for name in ["espeak-ng", "espeak"] {
            if Command::new(name)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok()
            {
                return Some(name);
            }
        }
        None
    })
}

fn espeak_voices() -> Option<Vec<VoiceInfo>> {
    ESPEAK_VOICES
        .get_or_init(|| {
            let bin = espeak_bin()?;
            let output = Command::new(bin)
                .arg("--voices")
                .stdin(Stdio::null())
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut voices = Vec::new();
            for line in stdout.lines().skip(1) {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let _pty = parts.next()?;
                let lang = parts.next()?.replace('_', "-");
                let _age = parts.next()?;
                let rest: Vec<&str> = parts.collect();
                if rest.is_empty() {
                    continue;
                }
                // `File` is the identifier passed to `-v`. It is the last
                // path-like token before optional "(other languages)" groups.
                let file = rest
                    .iter()
                    .find(|token| token.contains('/') || token.starts_with("mb"))
                    .copied()
                    .or_else(|| rest.last().copied())?;
                if file.starts_with('(') {
                    continue;
                }
                let name_end = rest.iter().position(|token| *token == file).unwrap_or(0);
                let name = if name_end == 0 {
                    file.to_string()
                } else {
                    rest[..name_end].join(" ")
                };
                let default = voices.is_empty();
                voices.push(VoiceInfo {
                    name,
                    lang,
                    voice_uri: format!("espeak:{file}"),
                    local_service: true,
                    default,
                });
            }
            if voices.is_empty() {
                None
            } else {
                Some(voices)
            }
        })
        .clone()
}

fn speak_espeak(job: &NativeJob, request: &SpeakRequest) -> Result<(), SpeakError> {
    let bin = espeak_bin().ok_or(SpeakError::Unavailable)?;
    let rate = (175.0 * request.rate).round().clamp(80.0, 450.0) as i32;
    let pitch = (50.0 * request.pitch).round().clamp(0.0, 99.0) as i32;
    let volume = (100.0 * request.volume).round().clamp(0.0, 200.0) as i32;
    let mut command = Command::new(bin);
    if let Some(voice) = request.voice_uri.strip_prefix("espeak:") {
        command.arg("-v").arg(voice);
    } else if !request.lang.is_empty() {
        command.arg("-v").arg(&request.lang);
    }
    let mut child = command
        .arg("-s")
        .arg(rate.to_string())
        .arg("-p")
        .arg(pitch.to_string())
        .arg("-a")
        .arg(volume.to_string())
        .arg("--")
        .arg(&request.text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| SpeakError::Unavailable)?;
    job.push(SpeakEvent::Start);
    wait_espeak(job, &mut child)
}

fn wait_espeak(job: &NativeJob, child: &mut Child) -> Result<(), SpeakError> {
    let pid = child.id() as i32;
    let mut paused = false;
    loop {
        if job.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        let want_pause = job.pause.load(std::sync::atomic::Ordering::SeqCst);
        if want_pause != paused {
            let sig = if want_pause {
                libc::SIGSTOP
            } else {
                libc::SIGCONT
            };
            // SAFETY: `pid` is the live child from `Command::spawn`.
            unsafe {
                libc::kill(pid, sig);
            }
            paused = want_pause;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    job.push(SpeakEvent::End);
                    return Ok(());
                }
                return Err(SpeakError::Failed("audio-hardware"));
            }
            Ok(None) => std::thread::sleep(SPEAK_POLL),
            Err(_) => return Err(SpeakError::Failed("synthesis-failed")),
        }
    }
}
