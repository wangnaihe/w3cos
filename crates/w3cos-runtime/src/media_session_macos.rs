//! macOS Now Playing adapter for `navigator.mediaSession`.
//!
//! Publishes title/artist/album/position through `MPNowPlayingInfoCenter` and
//! delivers media keys from `MPRemoteCommandCenter`. A missing MediaPlayer
//! class is unsupported, never a fabricated host success.

use std::ffi::CString;
use std::sync::{Mutex, OnceLock};

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_foundation::{NSObject, NSObjectProtocol};

use super::{HostAction, HostSnapshot, queue_action};

#[link(name = "MediaPlayer", kind = "framework")]
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

const PLAYING: isize = 1;
const PAUSED: isize = 2;
const STOPPED: isize = 3;
const COMMAND_SUCCESS: isize = 0;

struct CommandIvars;

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = CommandIvars]
    struct W3cosMediaCommandTarget;

    unsafe impl NSObjectProtocol for W3cosMediaCommandTarget {}

    impl W3cosMediaCommandTarget {
        #[unsafe(method(handlePlay:))]
        fn handle_play(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction::named("play"));
            COMMAND_SUCCESS
        }

        #[unsafe(method(handlePause:))]
        fn handle_pause(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction::named("pause"));
            COMMAND_SUCCESS
        }

        #[unsafe(method(handleStop:))]
        fn handle_stop(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction::named("stop"));
            COMMAND_SUCCESS
        }

        #[unsafe(method(handleNext:))]
        fn handle_next(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction::named("nexttrack"));
            COMMAND_SUCCESS
        }

        #[unsafe(method(handlePrevious:))]
        fn handle_previous(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction::named("previoustrack"));
            COMMAND_SUCCESS
        }

        #[unsafe(method(handleToggle:))]
        fn handle_toggle(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction::named("play"));
            COMMAND_SUCCESS
        }

        #[unsafe(method(handleSeekForward:))]
        fn handle_seek_forward(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction {
                name: "seekforward".into(),
                seek_offset: Some(10.0),
                seek_time: None,
            });
            COMMAND_SUCCESS
        }

        #[unsafe(method(handleSeekBackward:))]
        fn handle_seek_backward(&self, _event: *mut AnyObject) -> isize {
            queue_action(HostAction {
                name: "seekbackward".into(),
                seek_offset: Some(10.0),
                seek_time: None,
            });
            COMMAND_SUCCESS
        }

        #[unsafe(method(handleSeekTo:))]
        fn handle_seek_to(&self, event: *mut AnyObject) -> isize {
            let time: f64 = if event.is_null() {
                0.0
            } else {
                unsafe { msg_send![&*event, positionTime] }
            };
            queue_action(HostAction {
                name: "seekto".into(),
                seek_time: Some(time),
                seek_offset: None,
            });
            COMMAND_SUCCESS
        }
    }
);

impl W3cosMediaCommandTarget {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(CommandIvars);
        unsafe { msg_send![super(this), init] }
    }
}

fn ns_string(value: &str) -> Option<Retained<AnyObject>> {
    let value = CString::new(value).ok()?;
    let class = AnyClass::get(c"NSString")?;
    let string: *mut AnyObject = unsafe { msg_send![class, stringWithUTF8String: value.as_ptr()] };
    unsafe { Retained::retain(string) }
}

fn ns_number(value: f64) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"NSNumber")?;
    let number: *mut AnyObject = unsafe { msg_send![class, numberWithDouble: value] };
    unsafe { Retained::retain(number) }
}

fn set_dict(dict: &AnyObject, key: &str, value: &AnyObject) {
    if let Some(key) = ns_string(key) {
        unsafe {
            let _: () = msg_send![dict, setObject: value, forKey: &*key];
        }
    }
}

fn now_playing_info(snapshot: &HostSnapshot) -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"NSMutableDictionary")?;
    let dict: *mut AnyObject = unsafe { msg_send![class, dictionary] };
    let dict = unsafe { Retained::retain(dict) }?;
    if !snapshot.title.is_empty()
        && let Some(title) = ns_string(&snapshot.title)
    {
        set_dict(&dict, "title", &title);
    }
    if !snapshot.artist.is_empty()
        && let Some(artist) = ns_string(&snapshot.artist)
    {
        set_dict(&dict, "artist", &artist);
    }
    if !snapshot.album.is_empty()
        && let Some(album) = ns_string(&snapshot.album)
    {
        set_dict(&dict, "albumTitle", &album);
    }
    if let Some(duration) = snapshot.duration
        && let Some(number) = ns_number(duration)
    {
        set_dict(&dict, "playbackDuration", &number);
    }
    if let Some(position) = snapshot.position
        && let Some(number) = ns_number(position)
    {
        set_dict(&dict, "elapsedPlaybackTime", &number);
    }
    if let Some(number) = ns_number(snapshot.rate()) {
        set_dict(&dict, "playbackRate", &number);
    }
    Some(dict)
}

fn playback_state(snapshot: &HostSnapshot) -> isize {
    match snapshot.playback_state.as_str() {
        "playing" => PLAYING,
        "paused" => PAUSED,
        _ => STOPPED,
    }
}

fn command_center() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"MPRemoteCommandCenter")?;
    let center: *mut AnyObject = unsafe { msg_send![class, sharedCommandCenter] };
    unsafe { Retained::retain(center) }
}

fn now_playing_center() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"MPNowPlayingInfoCenter")?;
    let center: *mut AnyObject = unsafe { msg_send![class, defaultCenter] };
    unsafe { Retained::retain(center) }
}

struct Session {
    target: Retained<W3cosMediaCommandTarget>,
}

static SESSION: OnceLock<Mutex<Option<Session>>> = OnceLock::new();

fn session_slot() -> &'static Mutex<Option<Session>> {
    SESSION.get_or_init(|| Mutex::new(None))
}

fn bind_command(command: *mut AnyObject, handler: &str, enabled: bool, target: &AnyObject) {
    if command.is_null() {
        return;
    }
    let handler = match handler {
        "handlePlay:" => sel!(handlePlay:),
        "handlePause:" => sel!(handlePause:),
        "handleStop:" => sel!(handleStop:),
        "handleNext:" => sel!(handleNext:),
        "handlePrevious:" => sel!(handlePrevious:),
        "handleToggle:" => sel!(handleToggle:),
        "handleSeekForward:" => sel!(handleSeekForward:),
        "handleSeekBackward:" => sel!(handleSeekBackward:),
        "handleSeekTo:" => sel!(handleSeekTo:),
        _ => return,
    };
    unsafe {
        let _: () = msg_send![&*command, removeTarget: target];
        if enabled {
            let _: *mut AnyObject = msg_send![&*command, addTarget: target, action: handler];
        }
        let _: () = msg_send![&*command, setEnabled: enabled];
    }
}

fn ensure_commands(
    snapshot: &HostSnapshot,
) -> Result<Retained<W3cosMediaCommandTarget>, &'static str> {
    let mut slot = session_slot()
        .lock()
        .map_err(|_| "the macOS media-session lock was poisoned")?;
    if slot.is_none() {
        *slot = Some(Session {
            target: W3cosMediaCommandTarget::new(),
        });
    }
    let target = slot
        .as_ref()
        .map(|session| session.target.clone())
        .ok_or("MPRemoteCommandCenter target could not be created")?;
    let center = command_center().ok_or("MPRemoteCommandCenter is unavailable")?;
    unsafe {
        bind_command(
            msg_send![&*center, playCommand],
            "handlePlay:",
            snapshot.can_play(),
            &target,
        );
        bind_command(
            msg_send![&*center, pauseCommand],
            "handlePause:",
            snapshot.can_pause(),
            &target,
        );
        bind_command(
            msg_send![&*center, stopCommand],
            "handleStop:",
            snapshot.can_stop(),
            &target,
        );
        bind_command(
            msg_send![&*center, nextTrackCommand],
            "handleNext:",
            snapshot.can_go_next(),
            &target,
        );
        bind_command(
            msg_send![&*center, previousTrackCommand],
            "handlePrevious:",
            snapshot.can_go_previous(),
            &target,
        );
        bind_command(
            msg_send![&*center, togglePlayPauseCommand],
            "handleToggle:",
            snapshot.can_play() || snapshot.can_pause(),
            &target,
        );
        bind_command(
            msg_send![&*center, seekForwardCommand],
            "handleSeekForward:",
            snapshot.has_action("seekforward") || snapshot.can_seek(),
            &target,
        );
        bind_command(
            msg_send![&*center, seekBackwardCommand],
            "handleSeekBackward:",
            snapshot.has_action("seekbackward") || snapshot.can_seek(),
            &target,
        );
        bind_command(
            msg_send![&*center, changePlaybackPositionCommand],
            "handleSeekTo:",
            snapshot.has_action("seekto"),
            &target,
        );
    }
    Ok(target)
}

pub(super) fn publish(snapshot: &HostSnapshot) -> Result<(), &'static str> {
    let center = now_playing_center().ok_or("MPNowPlayingInfoCenter is unavailable")?;
    let info =
        now_playing_info(snapshot).ok_or("could not build MPNowPlayingInfoCenter metadata")?;
    unsafe {
        let _: () = msg_send![&*center, setNowPlayingInfo: &*info];
        let _: () = msg_send![&*center, setPlaybackState: playback_state(snapshot)];
    }
    let _ = ensure_commands(snapshot)?;
    Ok(())
}

pub(super) fn shutdown() {
    if let Ok(mut slot) = session_slot().lock() {
        if let Some(session) = slot.take()
            && let Some(center) = command_center()
        {
            unsafe {
                let commands: [*mut AnyObject; 9] = [
                    msg_send![&*center, playCommand],
                    msg_send![&*center, pauseCommand],
                    msg_send![&*center, stopCommand],
                    msg_send![&*center, nextTrackCommand],
                    msg_send![&*center, previousTrackCommand],
                    msg_send![&*center, togglePlayPauseCommand],
                    msg_send![&*center, seekForwardCommand],
                    msg_send![&*center, seekBackwardCommand],
                    msg_send![&*center, changePlaybackPositionCommand],
                ];
                for command in commands {
                    if !command.is_null() {
                        let _: () = msg_send![&*command, removeTarget: &*session.target];
                        let _: () = msg_send![&*command, setEnabled: false];
                    }
                }
            }
        }
        if let Some(center) = now_playing_center() {
            unsafe {
                let _: () = msg_send![
                    &*center,
                    setNowPlayingInfo: std::ptr::null_mut::<AnyObject>()
                ];
                let _: () = msg_send![&*center, setPlaybackState: STOPPED];
            }
        }
    }
}
