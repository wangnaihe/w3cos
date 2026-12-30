//! macOS Dock badge for `navigator.setAppBadge`.
//!
//! Sets `NSApplication.sharedApplication.dockTile.badgeLabel`. A missing
//! AppKit application object is unsupported, never a fabricated host success.
//! Flag badges use a bullet; numeric badges use the decimal contents;
//! `clearAppBadge` passes a nil label.

use super::Badge;
use std::ffi::{CString, c_char, c_void};

#[link(name = "AppKit", kind = "framework")]
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_release(object: *mut c_void);
    fn objc_msgSend(object: *mut c_void, selector: *mut c_void) -> *mut c_void;
}

type MsgSendPtr = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;

unsafe fn msg_send(object: *mut c_void, selector: *mut c_void) -> *mut c_void {
    unsafe { objc_msgSend(object, selector) }
}

unsafe fn msg_send_ptr(
    object: *mut c_void,
    selector: *mut c_void,
    arg: *mut c_void,
) -> *mut c_void {
    let send: MsgSendPtr = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { send(object, selector, arg) }
}

fn sel(name: &str) -> *mut c_void {
    let name = CString::new(name).expect("selector names are not empty");
    unsafe { sel_registerName(name.as_ptr()) }
}

fn class(name: &str) -> *mut c_void {
    let name = CString::new(name).expect("class names are not empty");
    unsafe { objc_getClass(name.as_ptr()) }
}

fn ns_string(value: &str) -> Result<*mut c_void, &'static str> {
    let class = class("NSString");
    if class.is_null() {
        return Err("NSString is unavailable; no AppKit badge adapter");
    }
    let alloc = unsafe { msg_send(class, sel("alloc")) };
    if alloc.is_null() {
        return Err("NSString alloc failed; no AppKit badge adapter");
    }
    let c_value =
        CString::new(value).map_err(|_| "badge label must not contain interior NUL bytes")?;
    let string = unsafe {
        msg_send_ptr(
            alloc,
            sel("initWithUTF8String:"),
            c_value.as_ptr() as *mut c_void,
        )
    };
    if string.is_null() {
        unsafe { objc_release(alloc) };
        return Err("NSString initWithUTF8String failed");
    }
    Ok(string)
}

fn badge_label(badge: Badge) -> String {
    match badge {
        Badge::Flag => "•".to_string(),
        Badge::Number(value) => value.to_string(),
    }
}

pub(super) fn apply(badge: Option<Badge>) -> Result<(), &'static str> {
    let ns_app = class("NSApplication");
    if ns_app.is_null() {
        return Err("NSApplication is unavailable; no Dock badge adapter");
    }
    let app = unsafe { msg_send(ns_app, sel("sharedApplication")) };
    if app.is_null() {
        return Err("NSApplication.sharedApplication returned nil");
    }
    let tile = unsafe { msg_send(app, sel("dockTile")) };
    if tile.is_null() {
        return Err("NSDockTile is unavailable");
    }
    let label = match badge {
        Some(badge) => Some(ns_string(&badge_label(badge))?),
        None => None,
    };
    unsafe {
        msg_send_ptr(
            tile,
            sel("setBadgeLabel:"),
            label.unwrap_or(std::ptr::null_mut()),
        );
        msg_send(tile, sel("display"));
        if let Some(label) = label {
            objc_release(label);
        }
    }
    Ok(())
}
