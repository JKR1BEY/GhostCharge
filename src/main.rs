//! GhostCharge — a quiet, tray-only battery monitor for wireless peripherals on Windows.
//! No console window, no taskbar strip, no PowerShell.
#![windows_subsystem = "windows"]

mod app;
mod config;
mod devices;
mod icon;
mod popup;
mod tray;
mod updater;
mod util;

use windows::core::w;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, WNDCLASSW, WS_EX_NOACTIVATE, WS_POPUP,
};

use app::{wndproc, App};

fn main() {
    // Per-monitor DPI awareness keeps tray coordinates and menu placement on the same monitor.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Hidden helper mode used by the silent self-updater. It never creates a console.
    if updater::try_apply_update_from_args() {
        return;
    }

    // One copy only. A named mutex is per-session when prefixed with Local\.
    let mutex_name = w!("Local\\GhostChargeSingleInstance");
    let mutex = unsafe { CreateMutexW(None, true, mutex_name) }.unwrap_or_default();
    let already_running = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
    if mutex.is_invalid() || already_running {
        return;
    }

    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("GhostChargeWindow"),
            hbrBackground: Default::default(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            let _ = ReleaseMutex(mutex);
            return;
        }
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("GhostChargeWindow"),
            w!("GhostCharge"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap_or_default();
        if hwnd.is_invalid() {
            let _ = ReleaseMutex(mutex);
            return;
        }
        let state = Box::into_raw(Box::new(App::start(hwnd))) as isize;
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA, state);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
        let _ = state;
        let _ = ReleaseMutex(mutex);
    }
}
