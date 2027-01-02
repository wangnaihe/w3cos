//! macOS `NSAlert` adapter for `window.alert` / `confirm` / `prompt`.
//!
//! Alert and confirm use a modal `NSAlert`. Prompt installs an
//! `NSTextField` accessory so the returned string is the field value, not
//! a fabricated default. A missing AppKit class is unsupported. The second
//! button is a user cancel.

use std::ffi::{CStr, CString, c_char};

use objc2_06::encode::{Encode, Encoding};
use objc2_06::msg_send;
use objc2_06::rc::Retained;
use objc2_06::runtime::{AnyClass, AnyObject};

use super::DialogError;

const TITLE: &str = "W3COS";
const NS_ALERT_FIRST_BUTTON: isize = 1000;
const NS_ALERT_SECOND_BUTTON: isize = 1001;

type CGFloat = f64;

#[repr(C)]
struct NSPoint {
    x: CGFloat,
    y: CGFloat,
}

unsafe impl Encode for NSPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[CGFloat::ENCODING, CGFloat::ENCODING]);
}

#[repr(C)]
struct NSSize {
    width: CGFloat,
    height: CGFloat,
}

unsafe impl Encode for NSSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[CGFloat::ENCODING, CGFloat::ENCODING]);
}

#[repr(C)]
struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

unsafe impl Encode for NSRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[NSPoint::ENCODING, NSSize::ENCODING]);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

fn cstring(value: &str) -> Result<CString, DialogError> {
    CString::new(value.replace('\0', "")).map_err(|_| {
        DialogError::Unsupported("the native window dialog message could not be encoded")
    })
}

fn ns_string(value: &str) -> Result<Retained<AnyObject>, DialogError> {
    let value = cstring(value)?;
    let class = AnyClass::get(c"NSString").ok_or(DialogError::Unsupported(
        "NSString is unavailable for window dialogs",
    ))?;
    let string: *mut AnyObject = unsafe { msg_send![class, stringWithUTF8String: value.as_ptr()] };
    unsafe { Retained::retain(string) }.ok_or(DialogError::Unsupported(
        "NSString could not be created for window dialogs",
    ))
}

fn rust_string(value: *mut AnyObject) -> String {
    if value.is_null() {
        return String::new();
    }
    let bytes: *const c_char = unsafe { msg_send![&*value, UTF8String] };
    if bytes.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(bytes) }
        .to_string_lossy()
        .into_owned()
}

fn alert_object() -> Result<Retained<AnyObject>, DialogError> {
    let class = AnyClass::get(c"NSAlert").ok_or(DialogError::Unsupported(
        "NSAlert is unavailable for window dialogs",
    ))?;
    let alloc: *mut AnyObject = unsafe { msg_send![class, alloc] };
    let alert: *mut AnyObject = unsafe { msg_send![alloc, init] };
    unsafe { Retained::retain(alert) }.ok_or(DialogError::Unsupported(
        "NSAlert could not be created for window dialogs",
    ))
}

fn configure(alert: &AnyObject, message: &str) -> Result<(), DialogError> {
    let title = ns_string(TITLE)?;
    let text = ns_string(message)?;
    unsafe {
        let _: () = msg_send![alert, setMessageText: &*title];
        let _: () = msg_send![alert, setInformativeText: &*text];
    }
    Ok(())
}

fn add_button(alert: &AnyObject, title: &str) -> Result<(), DialogError> {
    let title = ns_string(title)?;
    unsafe {
        let _: *mut AnyObject = msg_send![alert, addButtonWithTitle: &*title];
    }
    Ok(())
}

pub(super) fn alert(message: &str) -> Result<(), DialogError> {
    let alert = alert_object()?;
    configure(&alert, message)?;
    add_button(&alert, "OK")?;
    let result: isize = unsafe { msg_send![&*alert, runModal] };
    if result == 0 {
        Err(DialogError::Unsupported(
            "NSAlert failed to show window.alert",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn confirm(message: &str) -> Result<bool, DialogError> {
    let alert = alert_object()?;
    configure(&alert, message)?;
    add_button(&alert, "OK")?;
    add_button(&alert, "Cancel")?;
    let result: isize = unsafe { msg_send![&*alert, runModal] };
    match result {
        NS_ALERT_FIRST_BUTTON => Ok(true),
        NS_ALERT_SECOND_BUTTON => Ok(false),
        _ => Err(DialogError::Unsupported(
            "NSAlert failed to show window.confirm",
        )),
    }
}

pub(super) fn prompt(message: &str, default: &str) -> Result<Option<String>, DialogError> {
    let alert = alert_object()?;
    configure(&alert, message)?;
    add_button(&alert, "OK")?;
    add_button(&alert, "Cancel")?;
    let field_class = AnyClass::get(c"NSTextField").ok_or(DialogError::Unsupported(
        "NSTextField is unavailable for window.prompt",
    ))?;
    let rect = NSRect {
        origin: NSPoint { x: 0.0, y: 0.0 },
        size: NSSize {
            width: 280.0,
            height: 24.0,
        },
    };
    let alloc: *mut AnyObject = unsafe { msg_send![field_class, alloc] };
    let field: *mut AnyObject = unsafe { msg_send![alloc, initWithFrame: rect] };
    let field = unsafe { Retained::retain(field) }.ok_or(DialogError::Unsupported(
        "NSTextField could not be created for window.prompt",
    ))?;
    let default = ns_string(default)?;
    unsafe {
        let _: () = msg_send![&*field, setStringValue: &*default];
        let _: () = msg_send![&*alert, setAccessoryView: &*field];
        let _: () = msg_send![&*field, setEditable: true];
    }
    let result: isize = unsafe { msg_send![&*alert, runModal] };
    match result {
        NS_ALERT_FIRST_BUTTON => {
            let value: *mut AnyObject = unsafe { msg_send![&*field, stringValue] };
            Ok(Some(rust_string(value)))
        }
        NS_ALERT_SECOND_BUTTON => Ok(None),
        _ => Err(DialogError::Unsupported(
            "NSAlert failed to show window.prompt",
        )),
    }
}
