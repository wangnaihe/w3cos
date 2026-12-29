//! Windows System Media Transport Controls adapter for `navigator.mediaSession`.
//!
//! Desktop Win32 hosts use `ISystemMediaTransportControlsInterop::GetForWindow`
//! on a process-owned HWND. Metadata goes through the display updater; media
//! keys arrive as `ButtonPressed`. A missing HWND, factory, or SMTC object is
//! unsupported, never a fabricated host success.

use std::sync::{Mutex, OnceLock};

use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsDisplayUpdater, SystemMediaTransportControlsTimelineProperties,
};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{HSTRING, Interface};

use super::{HostAction, HostSnapshot, queue_action};

struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, &'static str> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|_| "COM is unavailable for SystemMediaTransportControls")?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

struct HwndSearch {
    pid: u32,
    found: HWND,
}

unsafe extern "system" fn enum_media_hwnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut HwndSearch) };
    if window_pid(hwnd) == search.pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        search.found = hwnd;
        BOOL(0)
    } else {
        BOOL(1)
    }
}

fn process_hwnd() -> Result<HWND, &'static str> {
    let pid = std::process::id();
    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.is_invalid() && window_pid(foreground) == pid {
        return Ok(foreground);
    }
    let mut search = HwndSearch {
        pid,
        found: HWND::default(),
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_media_hwnd),
            LPARAM(&mut search as *mut _ as isize),
        )
    };
    if search.found.is_invalid() {
        Err("no window is available for SystemMediaTransportControls")
    } else {
        Ok(search.found)
    }
}

fn playback_status(snapshot: &HostSnapshot) -> MediaPlaybackStatus {
    match snapshot.playback_state.as_str() {
        "playing" => MediaPlaybackStatus::Playing,
        "paused" => MediaPlaybackStatus::Paused,
        _ => MediaPlaybackStatus::Stopped,
    }
}

fn timespan_from_seconds(seconds: f64) -> TimeSpan {
    TimeSpan {
        Duration: (seconds.max(0.0) * 10_000_000.0) as i64,
    }
}

fn apply_display(
    updater: &SystemMediaTransportControlsDisplayUpdater,
    snapshot: &HostSnapshot,
) -> Result<(), &'static str> {
    updater
        .SetType(MediaPlaybackType::Music)
        .map_err(|_| "SystemMediaTransportControls display type could not be set")?;
    let music = updater
        .MusicProperties()
        .map_err(|_| "SystemMediaTransportControls music properties are unavailable")?;
    music
        .SetTitle(&HSTRING::from(snapshot.title.as_str()))
        .map_err(|_| "SystemMediaTransportControls title could not be set")?;
    music
        .SetArtist(&HSTRING::from(snapshot.artist.as_str()))
        .map_err(|_| "SystemMediaTransportControls artist could not be set")?;
    music
        .SetAlbumTitle(&HSTRING::from(snapshot.album.as_str()))
        .map_err(|_| "SystemMediaTransportControls album could not be set")?;
    updater
        .Update()
        .map_err(|_| "SystemMediaTransportControls display updater failed")?;
    Ok(())
}

fn apply_timeline(smtc: &SystemMediaTransportControls, snapshot: &HostSnapshot) {
    let Ok(props) = SystemMediaTransportControlsTimelineProperties::new() else {
        return;
    };
    let duration = snapshot.duration.unwrap_or(0.0).max(0.0);
    let position = snapshot.position.unwrap_or(0.0).max(0.0);
    let _ = props.SetStartTime(timespan_from_seconds(0.0));
    let _ = props.SetMinSeekTime(timespan_from_seconds(0.0));
    let _ = props.SetPosition(timespan_from_seconds(position));
    let _ = props.SetEndTime(timespan_from_seconds(duration));
    let _ = props.SetMaxSeekTime(timespan_from_seconds(duration));
    let _ = smtc.UpdateTimelineProperties(&props);
}

fn apply_buttons(smtc: &SystemMediaTransportControls, snapshot: &HostSnapshot) {
    let _ = smtc.SetIsEnabled(true);
    let _ = smtc.SetIsPlayEnabled(snapshot.can_play());
    let _ = smtc.SetIsPauseEnabled(snapshot.can_pause());
    let _ = smtc.SetIsStopEnabled(snapshot.can_stop());
    let _ = smtc.SetIsNextEnabled(snapshot.can_go_next());
    let _ = smtc.SetIsPreviousEnabled(snapshot.can_go_previous());
    let _ = smtc.SetPlaybackRate(snapshot.rate());
    let _ = smtc.SetPlaybackStatus(playback_status(snapshot));
}

fn map_button(button: SystemMediaTransportControlsButton) -> Option<HostAction> {
    match button {
        SystemMediaTransportControlsButton::Play => Some(HostAction::named("play")),
        SystemMediaTransportControlsButton::Pause => Some(HostAction::named("pause")),
        SystemMediaTransportControlsButton::Stop => Some(HostAction::named("stop")),
        SystemMediaTransportControlsButton::Next => Some(HostAction::named("nexttrack")),
        SystemMediaTransportControlsButton::Previous => Some(HostAction::named("previoustrack")),
        SystemMediaTransportControlsButton::FastForward => Some(HostAction {
            name: "seekforward".into(),
            seek_offset: Some(10.0),
            seek_time: None,
        }),
        SystemMediaTransportControlsButton::Rewind => Some(HostAction {
            name: "seekbackward".into(),
            seek_offset: Some(10.0),
            seek_time: None,
        }),
        _ => None,
    }
}

struct Session {
    _com: ComGuard,
    smtc: SystemMediaTransportControls,
}

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();

fn session_slot() -> &'static Mutex<Option<Session>> {
    SESSION.get_or_init(|| Mutex::new(None))
}

fn ensure_session() -> Result<SystemMediaTransportControls, &'static str> {
    let mut slot = session_slot()
        .lock()
        .map_err(|_| "the Windows media-session lock was poisoned")?;
    if let Some(session) = slot.as_ref() {
        return Ok(session.smtc.clone());
    }
    let com = ComGuard::new()?;
    let hwnd = process_hwnd()?;
    let interop = windows::core::factory::<
        SystemMediaTransportControls,
        ISystemMediaTransportControlsInterop,
    >()
    .map_err(|_| "ISystemMediaTransportControlsInterop is unavailable")?;
    let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }
        .map_err(|_| "SystemMediaTransportControls could not attach to a window")?;
    let handler = TypedEventHandler::<
        SystemMediaTransportControls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(
        |_sender,
         args: windows::core::Ref<'_, SystemMediaTransportControlsButtonPressedEventArgs>| {
            if let Some(args) = args.as_ref()
                && let Ok(button) = args.Button()
                && let Some(action) = map_button(button)
            {
                queue_action(action);
            }
            Ok(())
        },
    );
    smtc.ButtonPressed(&handler)
        .map_err(|_| "SystemMediaTransportControls.ButtonPressed could not be registered")?;
    let clone = smtc.clone();
    *slot = Some(Session { _com: com, smtc });
    Ok(clone)
}

pub(super) fn publish(snapshot: &HostSnapshot) -> Result<(), &'static str> {
    let smtc = ensure_session()?;
    apply_buttons(&smtc, snapshot);
    apply_timeline(&smtc, snapshot);
    let updater = smtc
        .DisplayUpdater()
        .map_err(|_| "SystemMediaTransportControls display updater is unavailable")?;
    apply_display(&updater, snapshot)?;
    Ok(())
}

pub(super) fn shutdown() {
    if let Ok(mut slot) = session_slot().lock()
        && let Some(session) = slot.take()
    {
        let _ = session.smtc.SetIsEnabled(false);
        let _ = session.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
    }
}
