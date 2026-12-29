//! Windows taskbar overlay badge for `navigator.setAppBadge`.
//!
//! Draws a small overlay icon and applies it with
//! `ITaskbarList3::SetOverlayIcon` on a visible top-level window owned by
//! this process. No window, failed COM, or a failed overlay is unsupported,
//! never a fabricated host success. `clearAppBadge` passes a null icon.

use super::Badge;
use std::ffi::c_void;

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const S_OK: i32 = 0;
const RPC_E_CHANGED_MODE: i32 = -2147417850; // 0x8001_0106
const DIB_RGB_COLORS: u32 = 0;
const BI_RGB: u32 = 0;
const GW_OWNER: u32 = 4;
const ICON_SIZE: i32 = 16;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels: i32,
    y_pels: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
}

#[repr(C)]
struct IconInfo {
    icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    mask: *mut c_void,
    color: *mut c_void,
}

const CLSID_TASKBAR_LIST: Guid = Guid {
    data1: 0x56FDF344,
    data2: 0xFD6D,
    data3: 0x11D0,
    data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
};

const IID_ITASKBAR_LIST3: Guid = Guid {
    data1: 0xEA1AFB91,
    data2: 0x9E28,
    data3: 0x4B86,
    data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
};

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        clsid: *const Guid,
        outer: *mut c_void,
        context: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(
        callback: unsafe extern "system" fn(*mut c_void, isize) -> i32,
        lparam: isize,
    ) -> i32;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn GetWindow(hwnd: *mut c_void, cmd: u32) -> *mut c_void;
    fn CreateIconIndirect(info: *const IconInfo) -> *mut c_void;
    fn DestroyIcon(icon: *mut c_void) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateDIBSection(
        hdc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut u8,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn CreateBitmap(
        width: i32,
        height: i32,
        planes: u32,
        bit_count: u32,
        bits: *const u8,
    ) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
}

struct EnumCtx {
    pid: u32,
    hwnd: *mut c_void,
}

unsafe extern "system" fn enum_callback(hwnd: *mut c_void, lparam: isize) -> i32 {
    let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != ctx.pid {
        return 1;
    }
    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return 1;
    }
    if !unsafe { GetWindow(hwnd, GW_OWNER) }.is_null() {
        return 1;
    }
    ctx.hwnd = hwnd;
    0
}

fn process_hwnd() -> Result<*mut c_void, &'static str> {
    let mut ctx = EnumCtx {
        pid: unsafe { GetCurrentProcessId() },
        hwnd: std::ptr::null_mut(),
    };
    unsafe {
        EnumWindows(enum_callback, &mut ctx as *mut EnumCtx as isize);
    }
    if ctx.hwnd.is_null() {
        Err("no visible process window for the taskbar overlay")
    } else {
        Ok(ctx.hwnd)
    }
}

const GLYPHS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b001, 0b001, 0b001],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

fn put_pixel(bits: &mut [u8], x: i32, y: i32, b: u8, g: u8, r: u8, a: u8) {
    if !(0..ICON_SIZE).contains(&x) || !(0..ICON_SIZE).contains(&y) {
        return;
    }
    let i = ((y * ICON_SIZE + x) * 4) as usize;
    bits[i] = b;
    bits[i + 1] = g;
    bits[i + 2] = r;
    bits[i + 3] = a;
}

fn draw_glyph(bits: &mut [u8], origin_x: i32, origin_y: i32, digit: u8) {
    let glyph = GLYPHS[digit as usize];
    for (row, pattern) in glyph.iter().enumerate() {
        for col in 0..3 {
            if pattern & (1 << (2 - col)) != 0 {
                put_pixel(
                    bits,
                    origin_x + col,
                    origin_y + row as i32,
                    255,
                    255,
                    255,
                    255,
                );
            }
        }
    }
}

fn paint_overlay(badge: Badge) -> [u8; (ICON_SIZE * ICON_SIZE * 4) as usize] {
    let mut bits = [0u8; (ICON_SIZE * ICON_SIZE * 4) as usize];
    let center = (ICON_SIZE - 1) as f32 / 2.0;
    let radius = 7.2_f32;
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            if dx * dx + dy * dy <= radius * radius {
                put_pixel(&mut bits, x, y, 20, 20, 220, 255);
            }
        }
    }
    if let Badge::Number(value) = badge {
        let shown = value.min(99);
        if shown >= 10 {
            let tens = (shown / 10) as u8;
            let ones = (shown % 10) as u8;
            draw_glyph(&mut bits, 4, 5, tens);
            draw_glyph(&mut bits, 8, 5, ones);
        } else {
            draw_glyph(&mut bits, 6, 5, shown as u8);
        }
    }
    bits
}

fn overlay_icon(badge: Badge) -> Result<*mut c_void, &'static str> {
    let pixels = paint_overlay(badge);
    let info = BitmapInfo {
        header: BitmapInfoHeader {
            size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            width: ICON_SIZE,
            height: -ICON_SIZE,
            planes: 1,
            bit_count: 32,
            compression: BI_RGB,
            size_image: 0,
            x_pels: 0,
            y_pels: 0,
            clr_used: 0,
            clr_important: 0,
        },
    };
    let mut bits: *mut u8 = std::ptr::null_mut();
    let color = unsafe {
        CreateDIBSection(
            std::ptr::null_mut(),
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if color.is_null() || bits.is_null() {
        return Err("CreateDIBSection failed for the taskbar overlay");
    }
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits, pixels.len());
    }
    let mask = unsafe { CreateBitmap(ICON_SIZE, ICON_SIZE, 1, 1, std::ptr::null()) };
    if mask.is_null() {
        unsafe { DeleteObject(color) };
        return Err("CreateBitmap failed for the taskbar overlay mask");
    }
    let icon_info = IconInfo {
        icon: 1,
        x_hotspot: 0,
        y_hotspot: 0,
        mask,
        color,
    };
    let icon = unsafe { CreateIconIndirect(&icon_info) };
    unsafe {
        DeleteObject(color);
        DeleteObject(mask);
    }
    if icon.is_null() {
        Err("CreateIconIndirect failed for the taskbar overlay")
    } else {
        Ok(icon)
    }
}

unsafe fn vtable_slot(object: *mut c_void, index: usize) -> *mut c_void {
    let vtable = unsafe { *(object as *mut *mut *mut c_void) };
    unsafe { *vtable.add(index) }
}

pub(super) fn apply(badge: Option<Badge>) -> Result<(), &'static str> {
    let hwnd = process_hwnd()?;
    let icon = match badge {
        Some(badge) => Some(overlay_icon(badge)?),
        None => None,
    };
    let init = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
    if init < 0 && init != RPC_E_CHANGED_MODE {
        if let Some(icon) = icon {
            unsafe { DestroyIcon(icon) };
        }
        return Err("CoInitializeEx failed for the taskbar overlay");
    }
    let mut taskbar: *mut c_void = std::ptr::null_mut();
    let created = unsafe {
        CoCreateInstance(
            &CLSID_TASKBAR_LIST,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITASKBAR_LIST3,
            &mut taskbar,
        )
    };
    let result = if created != S_OK || taskbar.is_null() {
        Err("ITaskbarList3 is unavailable")
    } else {
        type HrInit = unsafe extern "system" fn(*mut c_void) -> i32;
        type SetOverlay =
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *const u16) -> i32;
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        let hr_init: HrInit = unsafe { std::mem::transmute(vtable_slot(taskbar, 3)) };
        let set_overlay: SetOverlay = unsafe { std::mem::transmute(vtable_slot(taskbar, 18)) };
        let release: Release = unsafe { std::mem::transmute(vtable_slot(taskbar, 2)) };
        let applied = if unsafe { hr_init(taskbar) } != S_OK {
            Err("ITaskbarList3::HrInit failed")
        } else {
            let hr = unsafe {
                set_overlay(
                    taskbar,
                    hwnd,
                    icon.unwrap_or(std::ptr::null_mut()),
                    std::ptr::null(),
                )
            };
            if hr == S_OK {
                Ok(())
            } else {
                Err("ITaskbarList3::SetOverlayIcon failed")
            }
        };
        unsafe { release(taskbar) };
        applied
    };
    if let Some(icon) = icon {
        unsafe { DestroyIcon(icon) };
    }
    if init == S_OK {
        unsafe { CoUninitialize() };
    }
    result
}
