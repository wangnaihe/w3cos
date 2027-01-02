//! Linux zenity / kdialog adapter for `window.alert` / `confirm` / `prompt`.
//!
//! There is no XDG Desktop Portal for these modal dialogs. The host UI is
//! the same process dialog rfd uses for messages (`zenity`, then
//! `kdialog`). This module does not link GTK. A missing binary, display, or
//! non-cancel failure is unsupported. Exit status 1 is a user cancel.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::DialogError;

const TITLE: &str = "W3COS";

enum Tool {
    Zenity(PathBuf),
    Kdialog(PathBuf),
}

fn find_bin(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let candidate = dir.join(name);
        candidate.is_file().then_some(candidate)
    })
}

fn tool() -> Result<Tool, DialogError> {
    if let Some(path) = find_bin("zenity") {
        Ok(Tool::Zenity(path))
    } else if let Some(path) = find_bin("kdialog") {
        Ok(Tool::Kdialog(path))
    } else {
        Err(DialogError::Unsupported(
            "no zenity or kdialog binary is available for window dialogs",
        ))
    }
}

fn run(mut command: Command) -> Result<Output, DialogError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|_| DialogError::Unsupported("could not start the native window dialog"))
}

fn map_status(output: &Output, cancel_is_ok: bool) -> Result<bool, DialogError> {
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) if cancel_is_ok => Ok(false),
        Some(1) => Err(DialogError::Unsupported(
            "the native window dialog was dismissed without a usable result",
        )),
        _ => Err(DialogError::Unsupported(
            "the native window dialog failed to show",
        )),
    }
}

fn zenity(path: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(path);
    command.arg("--title").arg(TITLE);
    command.arg("--no-markup");
    command.args(args);
    command
}

fn kdialog(path: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(path);
    command.arg("--title").arg(TITLE);
    command.args(args);
    command
}

pub(super) fn alert(message: &str) -> Result<(), DialogError> {
    let output = match tool()? {
        Tool::Zenity(path) => run(zenity(&path, &["--info", "--text", message]))?,
        Tool::Kdialog(path) => run(kdialog(&path, &["--msgbox", message]))?,
    };
    match output.status.code() {
        Some(0) | Some(1) => Ok(()),
        _ => Err(DialogError::Unsupported(
            "the native window dialog failed to show",
        )),
    }
}

pub(super) fn confirm(message: &str) -> Result<bool, DialogError> {
    let output = match tool()? {
        Tool::Zenity(path) => run(zenity(
            &path,
            &[
                "--question",
                "--ok-label=OK",
                "--cancel-label=Cancel",
                "--text",
                message,
            ],
        ))?,
        Tool::Kdialog(path) => run(kdialog(&path, &["--yesno", message]))?,
    };
    map_status(&output, true)
}

pub(super) fn prompt(message: &str, default: &str) -> Result<Option<String>, DialogError> {
    let output = match tool()? {
        Tool::Zenity(path) => run(zenity(
            &path,
            &["--entry", "--text", message, "--entry-text", default],
        ))?,
        Tool::Kdialog(path) => run(kdialog(&path, &["--inputbox", message, default]))?,
    };
    match map_status(&output, true)? {
        false => Ok(None),
        true => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
            Ok(Some(text))
        }
    }
}
