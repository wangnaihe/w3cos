//! Desktop host adapter for `EyeDropper.open()`.
//!
//! A successful pick returns a spec `#rrggbb` sRGB string sampled from the
//! screen. Nothing here invents a color: cancel is [`ColorPickError::Aborted`],
//! and a missing display, grab, or adapter is [`ColorPickError::Unsupported`].
//!
//! - Linux uses the existing X11 connection (`XGrabPointer` + 1×1 `XGetImage`).
//!   Wayland without `DISPLAY` (no XWayland) is unsupported.
//! - macOS samples through CoreGraphics (`CGWindowListCreateImage`). A missing
//!   screen-recording grant is unsupported, never a black pixel.
//! - Windows uses `GetCursorPos` / `GetPixel` from the screen DC.
//!
//! Tests and headless CI inject a result with [`set_eyedropper_color`] /
//! [`set_eyedropper_aborted`] so `cargo test` never grabs the pointer. Unit
//! tests do not open the native picker unless `W3COS_EYEDROPPER_DEVICE_TESTS=1`.
//!
//! The desktop adapter is the `host-eyedropper` feature. It is part of the
//! crate `default` set and of `w3cos-shell`. Builds with
//! `default-features = false` leave it off unless the feature is named
//! explicitly (`W3COS_RUNTIME_FEATURES=host-eyedropper` for a generated
//! app). Ordinary AOT linkage probes keep it off. No extra crates are linked.

use std::cell::RefCell;

#[cfg(all(feature = "host-eyedropper", target_os = "macos"))]
#[path = "eyedropper_macos.rs"]
mod platform;

#[cfg(all(feature = "host-eyedropper", target_os = "windows"))]
#[path = "eyedropper_windows.rs"]
mod platform;

#[cfg(all(
    feature = "host-eyedropper",
    target_os = "linux",
    not(target_env = "ohos")
))]
mod platform {
    pub(super) fn pick_screen_color() -> Result<String, super::ColorPickError> {
        match crate::platform_host::native_eyedropper_pick() {
            Ok(Some(hex)) => Ok(hex),
            Ok(None) => Err(super::ColorPickError::Aborted),
            Err(message) => Err(super::ColorPickError::Unsupported(message)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColorPickError {
    Aborted,
    Unsupported(&'static str),
}

thread_local! {
    static OVERRIDE: RefCell<Option<Result<String, ColorPickError>>> =
        const { RefCell::new(None) };
}

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-eyedropper",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "X11"
    }
    #[cfg(all(feature = "host-eyedropper", target_os = "macos"))]
    {
        "CoreGraphics"
    }
    #[cfg(all(feature = "host-eyedropper", target_os = "windows"))]
    {
        "GetPixel"
    }
    #[cfg(not(all(
        feature = "host-eyedropper",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

pub fn native_adapter_enabled() -> bool {
    cfg!(all(
        feature = "host-eyedropper",
        any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        ),
        not(target_env = "ohos")
    ))
}

/// True when this process can reasonably sample a screen pixel.
///
/// Linux needs `DISPLAY` (X11 or XWayland). `WAYLAND_DISPLAY` alone is not
/// enough: there is no color-picker portal in this runtime. macOS and Windows
/// report available at compile time; a later capture failure is still
/// `NotSupportedError`, never a fabricated color.
pub fn display_available() -> bool {
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        std::env::var_os("DISPLAY").is_some()
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        true
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        all(target_os = "linux", not(target_env = "ohos"))
    )))]
    {
        false
    }
}

fn native_calls_allowed() -> bool {
    #[cfg(test)]
    {
        std::env::var_os("W3COS_EYEDROPPER_DEVICE_TESTS").is_some_and(|value| value == "1")
    }
    #[cfg(not(test))]
    {
        true
    }
}

pub fn reset() {
    OVERRIDE.with(|slot| *slot.borrow_mut() = None);
}

/// Inject the next `EyeDropper.open()` result without opening a picker.
///
/// `Some(Ok(hex))` must be `#rrggbb`. Anything else is treated as unsupported
/// rather than a successful color. `Some(Err(Aborted))` is user cancel.
pub fn set_eyedropper_override(result: Option<Result<String, ColorPickError>>) {
    OVERRIDE.with(|slot| *slot.borrow_mut() = result);
}

/// Inject a successful `#rrggbb` pick, or clear the override with `None`.
pub fn set_eyedropper_color(hex: Option<&str>) {
    set_eyedropper_override(hex.map(|hex| Ok(hex.to_string())));
}

/// Force the next `open()` to reject `AbortError` (user cancellation).
pub fn set_eyedropper_aborted(aborted: bool) {
    if aborted {
        set_eyedropper_override(Some(Err(ColorPickError::Aborted)));
    } else {
        set_eyedropper_override(None);
    }
}

pub(crate) fn format_srgb_hex(red: u8, green: u8, blue: u8) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

pub(crate) fn normalize_srgb_hex(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return None;
    }
    if !bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    Some(value.to_ascii_lowercase())
}

pub fn pick_screen_color() -> Result<String, ColorPickError> {
    if let Some(result) = OVERRIDE.with(|slot| slot.borrow().clone()) {
        return match result {
            Ok(hex) => normalize_srgb_hex(&hex).ok_or(ColorPickError::Unsupported(
                "eyedropper override is not a spec #rrggbb color",
            )),
            Err(error) => Err(error),
        };
    }
    if !native_adapter_enabled() {
        return Err(ColorPickError::Unsupported(
            "EyeDropper has no host screen-color sampler in this build",
        ));
    }
    if !native_calls_allowed() {
        return Err(ColorPickError::Unsupported(
            "EyeDropper is unavailable without a host screen-color sampler",
        ));
    }
    if !display_available() {
        return Err(ColorPickError::Unsupported(
            "no display is available for EyeDropper",
        ));
    }
    platform::pick_screen_color()
}

#[cfg(not(all(
    feature = "host-eyedropper",
    any(
        all(target_os = "linux", not(target_env = "ohos")),
        target_os = "macos",
        target_os = "windows"
    )
)))]
mod platform {
    use super::ColorPickError;

    pub(super) fn pick_screen_color() -> Result<String, ColorPickError> {
        Err(ColorPickError::Unsupported(
            "EyeDropper has no host screen-color sampler in this build",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-eyedropper",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "X11");
        #[cfg(all(feature = "host-eyedropper", target_os = "macos"))]
        assert_eq!(backend_name(), "CoreGraphics");
        #[cfg(all(feature = "host-eyedropper", target_os = "windows"))]
        assert_eq!(backend_name(), "GetPixel");
        #[cfg(not(all(
            feature = "host-eyedropper",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn unit_tests_do_not_grab_the_pointer() {
        reset();
        assert!(matches!(
            pick_screen_color(),
            Err(ColorPickError::Unsupported(_))
        ));
    }

    #[test]
    fn host_injection_resolves_spec_hex_and_normalizes_case() {
        reset();
        set_eyedropper_color(Some("#CC33Aa"));
        assert_eq!(pick_screen_color().unwrap(), "#cc33aa");
        set_eyedropper_color(Some("red"));
        assert!(matches!(
            pick_screen_color(),
            Err(ColorPickError::Unsupported(_))
        ));
        set_eyedropper_aborted(true);
        assert_eq!(pick_screen_color(), Err(ColorPickError::Aborted));
        reset();
        assert!(matches!(
            pick_screen_color(),
            Err(ColorPickError::Unsupported(_))
        ));
    }

    #[test]
    fn format_srgb_hex_is_lowercase_six_digits() {
        assert_eq!(format_srgb_hex(0, 15, 255), "#000fff");
        assert_eq!(normalize_srgb_hex("#AbCdEf").as_deref(), Some("#abcdef"));
        assert_eq!(normalize_srgb_hex("#fff"), None);
        assert_eq!(normalize_srgb_hex("ff0000"), None);
    }

    #[test]
    fn native_adapter_follows_the_host_eyedropper_feature() {
        assert_eq!(
            native_adapter_enabled(),
            cfg!(all(
                feature = "host-eyedropper",
                any(
                    target_os = "macos",
                    target_os = "linux",
                    target_os = "windows"
                ),
                not(target_env = "ohos")
            ))
        );
        #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
        {
            assert_eq!(display_available(), std::env::var_os("DISPLAY").is_some());
        }
    }
}
