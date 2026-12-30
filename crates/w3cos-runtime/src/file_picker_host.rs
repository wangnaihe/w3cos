//! Native file and directory picker adapter for File System Access.
//!
//! Desktop builds talk to the operating system through the `rfd` crate:
//!
//! - Linux uses the XDG Desktop Portal FileChooser interface (`ashpd`).
//!   That is the same portal GTK and other toolkits call. This runtime does
//!   not link GTK. A missing display, session bus, or portal is an error.
//! - macOS uses `NSOpenPanel` / `NSSavePanel`.
//! - Windows uses `IFileDialog`.
//!
//! A missing adapter, a cancelled dialog, or a host that cannot show a
//! picker returns an error. Callers reject that error. They do not invent a
//! path or a grant. Tests and headless CI inject paths with
//! [`crate::file_system_web::set_native_directory`] (and the other host
//! overrides) so `cargo test` never opens a panel.
//!
//! The desktop adapter is the `host-file-picker` feature. It is part of the
//! crate `default` set and of `w3cos-shell`. Builds with
//! `default-features = false` leave it off unless the feature is named
//! explicitly (`W3COS_RUNTIME_FEATURES=host-file-picker` for a generated
//! app). Ordinary AOT linkage probes keep it off so `rfd` / `ashpd` do not
//! enter the size-audit closure.

use std::path::PathBuf;

use crate::dialog::{OpenDialogOptions, SaveDialogOptions};

/// Name of the adapter this build will call. `"none"` has no host backend.
pub fn backend_name() -> &'static str {
    #[cfg(all(
        feature = "host-file-picker",
        target_os = "linux",
        not(target_env = "ohos")
    ))]
    {
        "XDG Desktop Portal"
    }
    #[cfg(all(feature = "host-file-picker", target_os = "macos"))]
    {
        "NSOpenPanel"
    }
    #[cfg(all(feature = "host-file-picker", target_os = "windows"))]
    {
        "IFileDialog"
    }
    #[cfg(not(all(
        feature = "host-file-picker",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        not(target_env = "ohos")
    )))]
    {
        "none"
    }
}

pub fn native_adapter_enabled() -> bool {
    cfg!(all(
        feature = "host-file-picker",
        any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        ),
        not(target_env = "ohos")
    ))
}

/// True when this process can reasonably show a desktop file panel.
///
/// Linux needs `DISPLAY` or `WAYLAND_DISPLAY`. macOS and Windows report
/// available at compile time; a later panel failure is still a cancellation
/// or `NotSupportedError`, never a fabricated path.
pub fn display_available() -> bool {
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerError {
    Aborted,
    Unsupported(&'static str),
}

fn native_calls_allowed() -> bool {
    !cfg!(test) || std::env::var_os("W3COS_FILE_PICKER_DEVICE_TESTS").is_some()
}

fn refuse_native() -> Result<(), PickerError> {
    if !native_adapter_enabled() {
        return Err(PickerError::Unsupported(
            "showOpenFilePicker has no native file picker adapter in this build",
        ));
    }
    if !native_calls_allowed() {
        return Err(PickerError::Aborted);
    }
    if !display_available() {
        return Err(PickerError::Unsupported(
            "no display or XDG Desktop Portal is available for the file picker",
        ));
    }
    Ok(())
}

pub fn pick_open(options: OpenDialogOptions, multiple: bool) -> Result<Vec<PathBuf>, PickerError> {
    refuse_native()?;
    if multiple {
        let files = crate::dialog::show_open_multiple(options)
            .wait()
            .unwrap_or_default();
        if files.is_empty() {
            Err(PickerError::Aborted)
        } else {
            Ok(files)
        }
    } else {
        match crate::dialog::show_open(options).wait() {
            Some(Some(path)) => Ok(vec![path]),
            _ => Err(PickerError::Aborted),
        }
    }
}

pub fn pick_save(options: SaveDialogOptions) -> Result<PathBuf, PickerError> {
    refuse_native()?;
    match crate::dialog::show_save(options).wait() {
        Some(Some(path)) => Ok(path),
        _ => Err(PickerError::Aborted),
    }
}

pub fn pick_directory(options: OpenDialogOptions) -> Result<PathBuf, PickerError> {
    refuse_native()?;
    match crate::dialog::show_open_directory(options).wait() {
        Some(Some(path)) => Ok(path),
        _ => Err(PickerError::Aborted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::{OpenDialogOptions, SaveDialogOptions};

    #[test]
    fn backend_name_matches_the_compiled_adapter() {
        #[cfg(all(
            feature = "host-file-picker",
            target_os = "linux",
            not(target_env = "ohos")
        ))]
        assert_eq!(backend_name(), "XDG Desktop Portal");
        #[cfg(all(feature = "host-file-picker", target_os = "macos"))]
        assert_eq!(backend_name(), "NSOpenPanel");
        #[cfg(all(feature = "host-file-picker", target_os = "windows"))]
        assert_eq!(backend_name(), "IFileDialog");
        #[cfg(not(all(
            feature = "host-file-picker",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            not(target_env = "ohos")
        )))]
        assert_eq!(backend_name(), "none");
    }

    #[test]
    fn unit_tests_do_not_open_a_native_panel() {
        assert!(matches!(
            pick_open(OpenDialogOptions::default(), false),
            Err(PickerError::Aborted | PickerError::Unsupported(_))
        ));
        assert!(matches!(
            pick_save(SaveDialogOptions::default()),
            Err(PickerError::Aborted | PickerError::Unsupported(_))
        ));
        assert!(matches!(
            pick_directory(OpenDialogOptions::default()),
            Err(PickerError::Aborted | PickerError::Unsupported(_))
        ));
    }
}
