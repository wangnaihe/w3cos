//! Windows GDI screen-color sampler for `EyeDropper.open()`.
//!
//! Waits for a left-button click (or Escape / right-click) through
//! `GetAsyncKeyState`, then reads `GetPixel` from the screen DC at
//! `GetCursorPos`. A missing DC or `CLR_INVALID` is unsupported, never a
//! fabricated color.

use super::{ColorPickError, format_srgb_hex};
use std::ffi::c_void;
use std::time::Duration;

const VK_LBUTTON: i32 = 0x01;
const VK_RBUTTON: i32 = 0x02;
const VK_ESCAPE: i32 = 0x1B;
const CLR_INVALID: u32 = 0xFFFF_FFFF;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
unsafe extern "C" {
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "C" {
    fn GetPixel(hdc: *mut c_void, x: i32, y: i32) -> u32;
}

fn key_down(vkey: i32) -> bool {
    unsafe { GetAsyncKeyState(vkey) as u16 & 0x8000 != 0 }
}

fn wait_until_idle() {
    while key_down(VK_LBUTTON) || key_down(VK_RBUTTON) || key_down(VK_ESCAPE) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn sample_pixel() -> Result<String, ColorPickError> {
    let mut point = Point { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return Err(ColorPickError::Unsupported(
            "GetCursorPos failed; no display adapter is available",
        ));
    }
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return Err(ColorPickError::Unsupported(
            "GetDC failed; no screen device context is available",
        ));
    }
    let color = unsafe { GetPixel(hdc, point.x, point.y) };
    unsafe {
        ReleaseDC(std::ptr::null_mut(), hdc);
    }
    if color == CLR_INVALID {
        return Err(ColorPickError::Unsupported(
            "GetPixel failed for the cursor location",
        ));
    }
    let red = (color & 0xff) as u8;
    let green = ((color >> 8) & 0xff) as u8;
    let blue = ((color >> 16) & 0xff) as u8;
    Ok(format_srgb_hex(red, green, blue))
}

pub(super) fn pick_screen_color() -> Result<String, ColorPickError> {
    wait_until_idle();
    loop {
        if key_down(VK_ESCAPE) || key_down(VK_RBUTTON) {
            wait_until_idle();
            return Err(ColorPickError::Aborted);
        }
        if key_down(VK_LBUTTON) {
            let color = sample_pixel();
            wait_until_idle();
            return color;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
