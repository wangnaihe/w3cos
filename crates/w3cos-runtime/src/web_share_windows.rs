//! Windows `DataTransferManager` adapter for `navigator.share`.
//!
//! Desktop Win32 hosts use `IDataTransferManagerInterop` with
//! `ShowShareUIForWindow`. The `DataRequested` handler fills title, text,
//! web link, and temporary `StorageFile` items. `TargetApplicationChosen`
//! is a completed share. If the share UI window appears and then closes
//! without a target, that is a user cancel. A missing HWND, factory, or
//! show call is unsupported. Success is never reported without the OS UI.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::ApplicationModel::DataTransfer::{
    DataPackage, DataRequestedEventArgs, DataTransferManager, TargetApplicationChosenEventArgs,
};
use windows::Foundation::{TypedEventHandler, Uri};
use windows::Storage::StorageFile;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::IDataTransferManagerInterop;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetForegroundWindow, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};
use windows::core::{HSTRING, Interface, Result as WinResult};

use super::{ShareError, ShareRequest, sanitize_file_name};

struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, ShareError> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|_| ShareError::Unsupported("COM is unavailable for the Windows share UI"))?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Pending,
    Completed,
    Aborted,
    Failed,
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

fn fill_package(package: &DataPackage, request: &ShareRequest) -> WinResult<()> {
    let properties = package.Properties()?;
    if let Some(title) = request.title.as_deref().filter(|value| !value.is_empty()) {
        properties.SetTitle(&HSTRING::from(title))?;
    } else if let Some(text) = request.text.as_deref().filter(|value| !value.is_empty()) {
        properties.SetTitle(&HSTRING::from(text))?;
    } else {
        properties.SetTitle(&HSTRING::from("Share"))?;
    }
    if let Some(text) = request.text.as_deref().filter(|value| !value.is_empty()) {
        package.SetText(&HSTRING::from(text))?;
    }
    if let Some(url) = request.url.as_deref().filter(|value| !value.is_empty()) {
        let uri = Uri::CreateUri(&HSTRING::from(url))?;
        package.SetWebLink(&uri)?;
    }
    let paths = write_files(request).unwrap_or_default();
    if !paths.is_empty() {
        let mut items = Vec::new();
        for path in paths {
            if let Ok(operation) = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_str()))
                && let Ok(file) = operation.get()
            {
                items.push(file);
            }
        }
        if !items.is_empty() {
            let _ = package.SetStorageItems(&items, false);
        }
    }
    Ok(())
}

fn pump_once() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

struct HwndSearch {
    pid: u32,
    found: HWND,
}

unsafe extern "system" fn enum_share_hwnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut HwndSearch) };
    if window_pid(hwnd) == search.pid && unsafe { IsWindowVisible(hwnd) }.as_bool() {
        search.found = hwnd;
        BOOL(0)
    } else {
        BOOL(1)
    }
}

fn process_hwnd() -> Result<HWND, ShareError> {
    let pid = std::process::id();
    let foreground = unsafe { GetForegroundWindow() };
    if !foreground.is_invalid() && window_pid(foreground) == pid {
        return Ok(foreground);
    }
    let mut search = HwndSearch {
        pid,
        found: HWND::default(),
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_share_hwnd),
            LPARAM(&mut search as *mut _ as isize),
        )
    };
    if search.found.is_invalid() {
        Err(ShareError::Unsupported(
            "no window is available for the Windows share UI",
        ))
    } else {
        Ok(search.found)
    }
}

pub(super) fn share(request: &ShareRequest) -> Result<(), ShareError> {
    let _com = ComGuard::new()?;
    let hwnd = process_hwnd()?;
    let interop = windows::core::factory::<DataTransferManager, IDataTransferManagerInterop>()
        .map_err(|_| ShareError::Unsupported("IDataTransferManagerInterop is unavailable"))?;
    let manager: DataTransferManager = unsafe { interop.GetForWindow(hwnd) }
        .map_err(|_| ShareError::Unsupported("DataTransferManager could not attach to a window"))?;

    let outcome = Arc::new(Mutex::new(Outcome::Pending));
    let filled = Arc::new(Mutex::new(false));
    let request = request.clone();
    let filled_for_data = Arc::clone(&filled);
    let data_handler = TypedEventHandler::<DataTransferManager, DataRequestedEventArgs>::new(
        move |_sender, args: windows::core::Ref<'_, DataRequestedEventArgs>| {
            if let Some(args) = args.as_ref()
                && let Ok(request_args) = args.Request()
                && let Ok(package) = request_args.Data()
            {
                let _ = fill_package(&package, &request);
                if let Ok(mut filled) = filled_for_data.lock() {
                    *filled = true;
                }
            }
            Ok(())
        },
    );
    let outcome_for_target = Arc::clone(&outcome);
    let target_handler =
        TypedEventHandler::<DataTransferManager, TargetApplicationChosenEventArgs>::new(
            move |_sender, _args| {
                if let Ok(mut outcome) = outcome_for_target.lock() {
                    *outcome = Outcome::Completed;
                }
                Ok(())
            },
        );
    manager.DataRequested(&data_handler).map_err(|_| {
        ShareError::Unsupported("DataTransferManager.DataRequested could not be registered")
    })?;
    manager
        .TargetApplicationChosen(&target_handler)
        .map_err(|_| {
            ShareError::Unsupported(
                "DataTransferManager.TargetApplicationChosen could not be registered",
            )
        })?;

    unsafe { interop.ShowShareUIForWindow(hwnd) }
        .map_err(|_| ShareError::Unsupported("the Windows share UI could not be shown"))?;

    let before = unsafe { GetForegroundWindow() };
    let deadline = Instant::now() + Duration::from_secs(600);
    let mut share_hwnd = HWND::default();
    let mut saw_ui = false;
    while Instant::now() < deadline {
        pump_once();
        let current = *outcome.lock().unwrap_or_else(|err| err.into_inner());
        if current != Outcome::Pending {
            break;
        }
        let foreground = unsafe { GetForegroundWindow() };
        if !saw_ui && foreground != before && !foreground.is_invalid() {
            share_hwnd = foreground;
            saw_ui = true;
        } else if saw_ui && !unsafe { IsWindow(share_hwnd) }.as_bool() {
            let filled = *filled.lock().unwrap_or_else(|err| err.into_inner());
            if filled {
                *outcome.lock().unwrap_or_else(|err| err.into_inner()) = Outcome::Aborted;
            } else {
                *outcome.lock().unwrap_or_else(|err| err.into_inner()) = Outcome::Failed;
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }

    match *outcome.lock().unwrap_or_else(|err| err.into_inner()) {
        Outcome::Completed => Ok(()),
        Outcome::Aborted => Err(ShareError::Aborted),
        Outcome::Pending => Err(ShareError::Unsupported(
            "the Windows share UI did not complete",
        )),
        Outcome::Failed => Err(ShareError::Unsupported(
            "the Windows share UI failed before a share target was chosen",
        )),
    }
}
