//! macOS `NSSharingServicePicker` adapter for `navigator.share`.
//!
//! Items are `NSString` (title/text), `NSURL` (url and file URLs), then the
//! picker is shown relative to a tiny key window. The picker delegate reports
//! cancel (`service == nil`) as abort. A chosen service's share delegate
//! reports completion or failure. An empty service list, a missing AppKit
//! class, or a picker that cannot be shown is unsupported. Nothing invents a
//! successful share.

use std::ffi::{CString, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSObject, NSObjectProtocol};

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

use super::{ShareError, ShareRequest, sanitize_file_name};

const OUTCOME_PENDING: u8 = 0;
const OUTCOME_COMPLETED: u8 = 1;
const OUTCOME_ABORTED: u8 = 2;
const OUTCOME_FAILED: u8 = 3;
const NS_USER_CANCELLED: isize = 3072;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(
        mode: *const c_void,
        seconds: f64,
        return_after_source_handled: u8,
    ) -> i32;
}

struct ShareIvars {
    outcome: Arc<AtomicU8>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = ShareIvars]
    struct W3cosShareDelegate;

    unsafe impl NSObjectProtocol for W3cosShareDelegate {}

    impl W3cosShareDelegate {
        #[unsafe(method(sharingServicePicker:didChooseSharingService:))]
        fn picker_did_choose(&self, _picker: &AnyObject, service: *mut AnyObject) {
            if service.is_null() {
                self.ivars()
                    .outcome
                    .store(OUTCOME_ABORTED, Ordering::SeqCst);
                return;
            }
            unsafe {
                let _: () = msg_send![&*service, setDelegate: self];
            }
        }

        #[unsafe(method(sharingService:didShareItems:))]
        fn did_share(&self, _service: &AnyObject, _items: &AnyObject) {
            self.ivars()
                .outcome
                .store(OUTCOME_COMPLETED, Ordering::SeqCst);
        }

        #[unsafe(method(sharingService:didFailToShareItems:error:))]
        fn did_fail(&self, _service: &AnyObject, _items: &AnyObject, error: *mut AnyObject) {
            let cancelled = !error.is_null() && unsafe {
                let code: isize = msg_send![&*error, code];
                code == NS_USER_CANCELLED
            };
            self.ivars().outcome.store(
                if cancelled {
                    OUTCOME_ABORTED
                } else {
                    OUTCOME_FAILED
                },
                Ordering::SeqCst,
            );
        }
    }
);

impl W3cosShareDelegate {
    fn new(outcome: Arc<AtomicU8>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ShareIvars { outcome });
        unsafe { msg_send![super(this), init] }
    }
}

fn ns_string(value: &str) -> Option<Retained<AnyObject>> {
    let value = CString::new(value).ok()?;
    let class = AnyClass::get(c"NSString")?;
    let string: *mut AnyObject = unsafe { msg_send![class, stringWithUTF8String: value.as_ptr()] };
    unsafe { Retained::retain(string) }
}

fn ns_url(value: &str) -> Option<Retained<AnyObject>> {
    let string = ns_string(value)?;
    let class = AnyClass::get(c"NSURL")?;
    let url: *mut AnyObject = unsafe { msg_send![class, URLWithString: &*string] };
    unsafe { Retained::retain(url) }
}

fn ns_file_url(path: &str) -> Option<Retained<AnyObject>> {
    let string = ns_string(path)?;
    let class = AnyClass::get(c"NSURL")?;
    let url: *mut AnyObject = unsafe { msg_send![class, fileURLWithPath: &*string] };
    unsafe { Retained::retain(url) }
}

fn ns_mutable_array() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"NSMutableArray")?;
    let array: *mut AnyObject = unsafe { msg_send![class, array] };
    unsafe { Retained::retain(array) }
}

fn add_object(array: &AnyObject, object: &AnyObject) {
    unsafe {
        let _: () = msg_send![array, addObject: object];
    }
}

fn write_files(request: &ShareRequest) -> Result<Vec<String>, ShareError> {
    if request.files.is_empty() {
        return Ok(Vec::new());
    }
    let dir = std::env::temp_dir().join(format!("w3cos-share-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|_| {
        ShareError::Unsupported("could not write a temporary file for navigator.share")
    })?;
    let mut paths = Vec::new();
    for file in &request.files {
        let path = dir.join(sanitize_file_name(&file.name));
        std::fs::write(&path, &file.bytes).map_err(|_| {
            ShareError::Unsupported("could not write a temporary file for navigator.share")
        })?;
        paths.push(path.to_string_lossy().into_owned());
    }
    Ok(paths)
}

fn share_items(request: &ShareRequest) -> Result<Retained<AnyObject>, ShareError> {
    let array = ns_mutable_array().ok_or(ShareError::Unsupported(
        "NSMutableArray is unavailable for navigator.share",
    ))?;
    if let Some(title) = request.title.as_deref().filter(|value| !value.is_empty())
        && let Some(string) = ns_string(title)
    {
        add_object(&array, &string);
    }
    if let Some(text) = request.text.as_deref().filter(|value| !value.is_empty())
        && let Some(string) = ns_string(text)
    {
        add_object(&array, &string);
    }
    if let Some(url) = request.url.as_deref().filter(|value| !value.is_empty())
        && let Some(nsurl) = ns_url(url)
    {
        add_object(&array, &nsurl);
    }
    for path in write_files(request)? {
        let nsurl = ns_file_url(&path).ok_or(ShareError::Unsupported(
            "NSURL fileURLWithPath failed for navigator.share",
        ))?;
        add_object(&array, &nsurl);
    }
    let count: usize = unsafe { msg_send![&*array, count] };
    if count == 0 {
        return Err(ShareError::Unsupported(
            "navigator.share has no items for NSSharingServicePicker",
        ));
    }
    Ok(array)
}

fn services_for_items(items: &AnyObject) -> Result<usize, ShareError> {
    let class = AnyClass::get(c"NSSharingService")
        .ok_or(ShareError::Unsupported("NSSharingService is unavailable"))?;
    let services: *mut AnyObject = unsafe { msg_send![class, sharingServicesForItems: items] };
    if services.is_null() {
        return Err(ShareError::Unsupported(
            "macOS reported no share targets for this payload",
        ));
    }
    let count: usize = unsafe { msg_send![&*services, count] };
    if count == 0 {
        Err(ShareError::Unsupported(
            "macOS reported no share targets for this payload",
        ))
    } else {
        Ok(count)
    }
}

fn ns_app() -> Result<Retained<AnyObject>, ShareError> {
    let class = AnyClass::get(c"NSApplication").ok_or(ShareError::Unsupported(
        "NSApplication is unavailable for the share picker",
    ))?;
    let app: *mut AnyObject = unsafe { msg_send![class, sharedApplication] };
    unsafe { Retained::retain(app) }.ok_or(ShareError::Unsupported(
        "NSApplication.sharedApplication is unavailable for the share picker",
    ))
}

fn key_window(app: &AnyObject) -> Result<Retained<AnyObject>, ShareError> {
    let existing: *mut AnyObject = unsafe { msg_send![app, keyWindow] };
    if let Some(window) = unsafe { Retained::retain(existing) } {
        return Ok(window);
    }
    let class = AnyClass::get(c"NSWindow").ok_or(ShareError::Unsupported(
        "NSWindow is unavailable for the share picker",
    ))?;
    let rect = NSRect {
        origin: NSPoint { x: 0.0, y: 0.0 },
        size: NSSize {
            width: 8.0,
            height: 8.0,
        },
    };
    let alloc: *mut AnyObject = unsafe { msg_send![class, alloc] };
    // NSWindowStyleMaskBorderless = 0, NSBackingStoreBuffered = 2.
    let window: *mut AnyObject = unsafe {
        msg_send![
            alloc,
            initWithContentRect: rect,
            styleMask: 0u64,
            backing: 2u64,
            defer: false
        ]
    };
    let window = unsafe { Retained::retain(window) }.ok_or(ShareError::Unsupported(
        "no key window is available for NSSharingServicePicker",
    ))?;
    unsafe {
        let _: () = msg_send![&*window, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
    }
    Ok(window)
}

pub(super) fn share(request: &ShareRequest) -> Result<(), ShareError> {
    let items = share_items(request)?;
    services_for_items(&items)?;
    let app = ns_app()?;
    let window = key_window(&app)?;
    let content: *mut AnyObject = unsafe { msg_send![&*window, contentView] };
    let view = unsafe { Retained::retain(content) }.ok_or(ShareError::Unsupported(
        "the key window has no content view for NSSharingServicePicker",
    ))?;

    let outcome = Arc::new(AtomicU8::new(OUTCOME_PENDING));
    let delegate = W3cosShareDelegate::new(Arc::clone(&outcome));
    let picker_class = AnyClass::get(c"NSSharingServicePicker").ok_or(ShareError::Unsupported(
        "NSSharingServicePicker is unavailable",
    ))?;
    let picker: *mut AnyObject = unsafe { msg_send![picker_class, alloc] };
    let picker: *mut AnyObject = unsafe { msg_send![picker, initWithItems: &*items] };
    let picker = unsafe { Retained::retain(picker) }.ok_or(ShareError::Unsupported(
        "NSSharingServicePicker could not be created",
    ))?;
    unsafe {
        let _: () = msg_send![&*picker, setDelegate: &*delegate];
        // NSRect of the view bounds; pass the view and NSMinYEdge (1).
        let rect = NSRect {
            origin: NSPoint { x: 0.0, y: 0.0 },
            size: NSSize {
                width: 1.0,
                height: 1.0,
            },
        };
        // NSMinYEdge = 1.
        let _: () = msg_send![
            &*picker,
            showRelativeToRect: rect,
            ofView: &*view,
            preferredEdge: 1u64
        ];
    }

    let deadline = Instant::now() + Duration::from_secs(600);
    while outcome.load(Ordering::SeqCst) == OUTCOME_PENDING {
        if Instant::now() > deadline {
            return Err(ShareError::Unsupported(
                "NSSharingServicePicker did not complete",
            ));
        }
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 1);
        }
    }
    match outcome.load(Ordering::SeqCst) {
        OUTCOME_COMPLETED => Ok(()),
        OUTCOME_ABORTED => Err(ShareError::Aborted),
        _ => Err(ShareError::Unsupported(
            "NSSharingService failed to share the payload",
        )),
    }
}
