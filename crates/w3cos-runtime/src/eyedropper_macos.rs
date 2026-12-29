//! macOS CoreGraphics screen-color sampler for `EyeDropper.open()`.
//!
//! Waits for a left-button click (or Escape) using HID event-source state,
//! then captures a 1×1 image at the cursor through `CGWindowListCreateImage`.
//! Screen Recording permission is required; a missing grant or empty image is
//! [`super::ColorPickError::Unsupported`], never a black placeholder.

use super::{ColorPickError, format_srgb_hex};
use std::ffi::c_void;
use std::time::Duration;

const HID_STATE: u32 = 1;
const MOUSE_LEFT: u32 = 0;
const MOUSE_RIGHT: u32 = 1;
const VK_ESCAPE: u16 = 0x35;
const WINDOW_ON_SCREEN_ONLY: u32 = 1;

#[repr(C)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *mut c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
    fn CGEventSourceButtonState(state_id: u32, button: u32) -> u8;
    fn CGEventSourceKeyState(state_id: u32, key: u16) -> u8;
    fn CGWindowListCreateImage(
        screen_bounds: CGRect,
        list_option: u32,
        window_id: u32,
        image_option: u32,
    ) -> *mut c_void;
    fn CGImageGetWidth(image: *mut c_void) -> usize;
    fn CGImageGetHeight(image: *mut c_void) -> usize;
    fn CGImageGetBitsPerPixel(image: *mut c_void) -> usize;
    fn CGImageGetBytesPerRow(image: *mut c_void) -> usize;
    fn CGImageGetDataProvider(image: *mut c_void) -> *mut c_void;
    fn CGImageRelease(image: *mut c_void);
    fn CGDataProviderCopyData(provider: *mut c_void) -> *mut c_void;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFRelease(cf: *const c_void);
}

fn button_down(button: u32) -> bool {
    unsafe { CGEventSourceButtonState(HID_STATE, button) != 0 }
}

fn escape_down() -> bool {
    unsafe { CGEventSourceKeyState(HID_STATE, VK_ESCAPE) != 0 }
}

fn wait_until_idle() {
    while button_down(MOUSE_LEFT) || button_down(MOUSE_RIGHT) || escape_down() {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn cursor_point() -> Result<CGPoint, ColorPickError> {
    let event = unsafe { CGEventCreate(std::ptr::null_mut()) };
    if event.is_null() {
        return Err(ColorPickError::Unsupported(
            "CGEventCreate failed; no display adapter is available",
        ));
    }
    let point = unsafe { CGEventGetLocation(event) };
    unsafe {
        CFRelease(event);
    }
    Ok(point)
}

fn sample_pixel() -> Result<String, ColorPickError> {
    let point = cursor_point()?;
    let rect = CGRect {
        origin: CGPoint {
            x: point.x.floor(),
            y: point.y.floor(),
        },
        size: CGSize {
            width: 1.0,
            height: 1.0,
        },
    };
    let image = unsafe { CGWindowListCreateImage(rect, WINDOW_ON_SCREEN_ONLY, 0, 0) };
    if image.is_null() {
        return Err(ColorPickError::Unsupported(
            "CGWindowListCreateImage failed; screen recording may be denied",
        ));
    }
    let width = unsafe { CGImageGetWidth(image) };
    let height = unsafe { CGImageGetHeight(image) };
    let bpp = unsafe { CGImageGetBitsPerPixel(image) };
    let stride = unsafe { CGImageGetBytesPerRow(image) };
    let provider = unsafe { CGImageGetDataProvider(image) };
    if width == 0 || height == 0 || bpp < 24 || provider.is_null() {
        unsafe {
            CGImageRelease(image);
        }
        return Err(ColorPickError::Unsupported(
            "CGWindowListCreateImage returned an empty pixel",
        ));
    }
    let data = unsafe { CGDataProviderCopyData(provider) };
    unsafe {
        CGImageRelease(image);
    }
    if data.is_null() {
        return Err(ColorPickError::Unsupported(
            "CGDataProviderCopyData failed for the sampled pixel",
        ));
    }
    let len = unsafe { CFDataGetLength(data) };
    let ptr = unsafe { CFDataGetBytePtr(data) };
    if ptr.is_null() || len < 3 {
        unsafe {
            CFRelease(data);
        }
        return Err(ColorPickError::Unsupported("sampled pixel buffer is empty"));
    }
    // CoreGraphics window images are BGRA on little-endian macOS.
    let (red, green, blue) = if bpp >= 32 && stride >= 4 {
        unsafe { (*ptr.add(2), *ptr.add(1), *ptr) }
    } else {
        unsafe { (*ptr, *ptr.add(1), *ptr.add(2)) }
    };
    unsafe {
        CFRelease(data);
    }
    Ok(format_srgb_hex(red, green, blue))
}

pub(super) fn pick_screen_color() -> Result<String, ColorPickError> {
    wait_until_idle();
    loop {
        if escape_down() || button_down(MOUSE_RIGHT) {
            wait_until_idle();
            return Err(ColorPickError::Aborted);
        }
        if button_down(MOUSE_LEFT) {
            let color = sample_pixel();
            wait_until_idle();
            return color;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
