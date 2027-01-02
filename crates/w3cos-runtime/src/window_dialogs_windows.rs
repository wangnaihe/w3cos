//! Windows `MessageBoxW` / Win32 prompt adapter for window dialogs.
//!
//! Alert and confirm use `MessageBoxW`. Prompt uses a small modal window
//! with an edit control so cancel is distinct from an empty string. A
//! failed `MessageBoxW` or window creation is unsupported, never a
//! fabricated confirmation or typed value.

use std::ffi::c_void;
use std::ptr;

use super::DialogError;

const TITLE: &str = "W3COS";
const MB_OK: u32 = 0x0000_0000;
const MB_OKCANCEL: u32 = 0x0000_0001;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const MB_ICONQUESTION: u32 = 0x0000_0020;
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const ID_EDIT: i32 = 101;
const ID_MESSAGE: i32 = 102;
const WS_OVERLAPPED: u32 = 0x0000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_BORDER: u32 = 0x0080_0000;
const ES_AUTOHSCROLL: u32 = 0x0080;
const SS_LEFT: u32 = 0x0000;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const BS_PUSHBUTTON: u32 = 0x0000;
const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_COMMAND: u32 = 0x0111;
const WM_SETFONT: u32 = 0x0030;
const CW_USEDEFAULT: i32 = i32::MIN;
const DEFAULT_GUI_FONT: i32 = 17;
const COLOR_WINDOW: i32 = 5;
const SW_SHOW: i32 = 5;

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: *mut c_void,
    icon: *mut c_void,
    cursor: *mut c_void,
    background: *mut c_void,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    x: i32,
    y: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn ShowWindow(hwnd: *mut c_void, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: *mut c_void) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn PostQuitMessage(code: i32);
    fn SetWindowTextW(hwnd: *mut c_void, text: *const u16) -> i32;
    fn GetWindowTextLengthW(hwnd: *mut c_void) -> i32;
    fn GetWindowTextW(hwnd: *mut c_void, text: *mut u16, max: i32) -> i32;
    fn GetDlgItem(hwnd: *mut c_void, id: i32) -> *mut c_void;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, w_param: usize, l_param: isize) -> isize;
    fn GetSysColorBrush(index: i32) -> *mut c_void;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetStockObject(index: i32) -> *mut c_void;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn message_box(message: &str, style: u32) -> Result<i32, DialogError> {
    let text = wide(message);
    let caption = wide(TITLE);
    let result = unsafe { MessageBoxW(ptr::null_mut(), text.as_ptr(), caption.as_ptr(), style) };
    if result == 0 {
        Err(DialogError::Unsupported(
            "MessageBoxW failed to show a native window dialog",
        ))
    } else {
        Ok(result)
    }
}

pub(super) fn alert(message: &str) -> Result<(), DialogError> {
    message_box(message, MB_OK | MB_ICONINFORMATION).map(|_| ())
}

pub(super) fn confirm(message: &str) -> Result<bool, DialogError> {
    match message_box(message, MB_OKCANCEL | MB_ICONQUESTION)? {
        IDOK => Ok(true),
        IDCANCEL => Ok(false),
        _ => Err(DialogError::Unsupported(
            "MessageBoxW returned an unexpected confirm result",
        )),
    }
}

struct PromptState {
    accepted: bool,
    text: String,
}

static mut PROMPT: *mut PromptState = ptr::null_mut();

unsafe fn prompt_state<'a>() -> Option<&'a mut PromptState> {
    unsafe { PROMPT.as_mut() }
}

fn set_font(hwnd: *mut c_void) {
    let font = unsafe { GetStockObject(DEFAULT_GUI_FONT) };
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
    }
}

fn child(
    parent: *mut c_void,
    class: &[u16],
    title: &[u16],
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    instance: *mut c_void,
) -> *mut c_void {
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            id as *mut c_void,
            instance,
            ptr::null_mut(),
        )
    }
}

unsafe extern "system" fn prompt_proc(
    hwnd: *mut c_void,
    msg: u32,
    w_param: usize,
    l_param: isize,
) -> isize {
    match msg {
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_COMMAND => {
            let id = (w_param & 0xFFFF) as i32;
            if id == IDOK {
                let edit = unsafe { GetDlgItem(hwnd, ID_EDIT) };
                if !edit.is_null()
                    && let Some(state) = unsafe { prompt_state() }
                {
                    let len = unsafe { GetWindowTextLengthW(edit) }.max(0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let copied =
                        unsafe { GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32) };
                    if copied >= 0 {
                        buf.truncate(copied as usize);
                        state.text = String::from_utf16_lossy(&buf);
                    }
                    state.accepted = true;
                }
                unsafe { DestroyWindow(hwnd) };
            } else if id == IDCANCEL {
                unsafe { DestroyWindow(hwnd) };
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) },
    }
}

pub(super) fn prompt(message: &str, default: &str) -> Result<Option<String>, DialogError> {
    let class_name = wide("W3COSPromptDialog");
    let instance = unsafe { GetModuleHandleW(ptr::null()) };
    if instance.is_null() {
        return Err(DialogError::Unsupported(
            "GetModuleHandleW failed for window.prompt",
        ));
    }
    let class = WndClassW {
        style: 0,
        wnd_proc: Some(prompt_proc),
        cls_extra: 0,
        wnd_extra: 0,
        instance,
        icon: ptr::null_mut(),
        cursor: ptr::null_mut(),
        background: unsafe { GetSysColorBrush(COLOR_WINDOW) },
        menu_name: ptr::null(),
        class_name: class_name.as_ptr(),
    };
    unsafe { RegisterClassW(&class) };

    let mut state = PromptState {
        accepted: false,
        text: String::new(),
    };
    unsafe { PROMPT = &mut state };

    let title = wide(TITLE);
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            420,
            180,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        unsafe { PROMPT = ptr::null_mut() };
        return Err(DialogError::Unsupported(
            "CreateWindowExW failed for window.prompt",
        ));
    }

    let static_class = wide("STATIC");
    let edit_class = wide("EDIT");
    let button_class = wide("BUTTON");
    let message_w = wide(message);
    let default_w = wide(default);
    let ok_w = wide("OK");
    let cancel_w = wide("Cancel");
    let empty = wide("");

    let message_hwnd = child(
        hwnd,
        &static_class,
        &message_w,
        SS_LEFT,
        12,
        12,
        380,
        40,
        ID_MESSAGE,
        instance,
    );
    let edit = child(
        hwnd,
        &edit_class,
        &empty,
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
        12,
        60,
        380,
        24,
        ID_EDIT,
        instance,
    );
    let ok = child(
        hwnd,
        &button_class,
        &ok_w,
        BS_DEFPUSHBUTTON | WS_TABSTOP,
        216,
        100,
        80,
        28,
        IDOK,
        instance,
    );
    let cancel = child(
        hwnd,
        &button_class,
        &cancel_w,
        BS_PUSHBUTTON | WS_TABSTOP,
        308,
        100,
        80,
        28,
        IDCANCEL,
        instance,
    );
    if message_hwnd.is_null() || edit.is_null() || ok.is_null() || cancel.is_null() {
        unsafe {
            DestroyWindow(hwnd);
            PROMPT = ptr::null_mut();
        }
        return Err(DialogError::Unsupported(
            "window.prompt could not create its host controls",
        ));
    }
    unsafe { SetWindowTextW(edit, default_w.as_ptr()) };
    set_font(message_hwnd);
    set_font(edit);
    set_font(ok);
    set_font(cancel);
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
    }

    let mut msg = Msg {
        hwnd: ptr::null_mut(),
        message: 0,
        w_param: 0,
        l_param: 0,
        time: 0,
        x: 0,
        y: 0,
    };
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    unsafe { PROMPT = ptr::null_mut() };
    if state.accepted {
        Ok(Some(state.text))
    } else {
        Ok(None)
    }
}
