//! Application window: owns the tray icon, the message loop handlers and all menu actions.
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetWindowLongPtrW, GWLP_USERDATA, MF_CHECKED, MF_DISABLED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenuEx, WM_APP, WM_COMMAND, WM_DESTROY, WM_DEVICECHANGE, WM_DRAWITEM, WM_MEASUREITEM, WM_NCDESTROY, WM_NULL,
};

use crate::config::Settings;
use crate::devices::{DeviceView, Monitor, WM_DEVICES_UPDATED};
use crate::icon;
use crate::tray::{Tray, WM_TRAYICON};
use crate::{popup, updater};

pub const WM_UPDATE_RESULT: u32 = WM_APP + 3;
pub const APP_TITLE: &str = concat!("GhostCharge v", env!("CARGO_PKG_VERSION"));

const ID_REFRESH: u32 = 1001;
const ID_INTERVAL: u32 = 1100;
const ID_AUTOSTART: u32 = 1200;
const ID_UPDATE: u32 = 1201;
const ID_WEBSITE: u32 = 1202;
const ID_EXIT: u32 = 1203;

const INTERVALS: [u32; 4] = [60, 300, 900, 1800];

pub struct App {
    hwnd: HWND,
    tray: Tray,
    icons: [windows::Win32::UI::WindowsAndMessaging::HICON; 3],
    settings: Arc<Mutex<Settings>>,
    monitor: Monitor,
}

impl App {
    pub fn start(hwnd: HWND) -> Self {
        let settings = Arc::new(Mutex::new(Settings::load()));
        let icons = [
            icon::make(-1, false, false).unwrap_or_default(),
            icon::make(10, false, true).unwrap_or_default(),
            icon::make(100, true, false).unwrap_or_default(),
        ];
        let tray = Tray::new(hwnd, icons[0]);
        let bits = hwnd.0 as usize;
        let interval = Arc::new(std::sync::atomic::AtomicU32::new(settings.lock().unwrap().poll_secs));
        let monitor = Monitor::start(bits, interval);
        let app = Self { hwnd, tray, icons, settings, monitor };
        // Best effort: Windows 10/11 dark menu theme for the native context menu.
        unsafe {
            let _ = SetWindowTheme(hwnd, windows::core::w!("DarkMode_Explorer"), windows::core::w!(""));
        }
        // Silent, non-blocking update check on every startup.
        app.spawn_update(true);
        app
    }

    fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    fn spawn_update(&self, startup: bool) {
        let hwnd = self.hwnd.0 as usize;
        let repo = updater::repo();
        std::thread::Builder::new()
            .name("ghostcharge-update".into())
            .spawn(move || {
                if startup {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                let message = updater::check_and_download(&repo, env!("CARGO_PKG_VERSION"), startup);
                let boxed = Box::new(message);
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(HWND(hwnd as *mut core::ffi::c_void)),
                        WM_UPDATE_RESULT,
                        WPARAM(0),
                        LPARAM(Box::into_raw(boxed) as isize),
                    );
                }
            })
            .ok();
    }

    fn snapshot(&self) -> Vec<DeviceView> {
        self.monitor.state.lock().unwrap().devices.clone()
    }

    fn on_devices_updated(&mut self) {
        let devices = self.snapshot();
        let threshold = self.settings().low_pct;
        let mut min = 101;
        let mut low = false;
        let mut charging = false;
        for d in &devices {
            if !d.connected {
                continue;
            }
            if d.charging {
                charging = true;
            }
            if d.is_low(threshold) {
                low = true;
            }
            if d.percent >= 0 {
                min = min.min(d.percent);
            }
        }
        let idx = if low { 1 } else if charging { 2 } else { 0 };
        self.tray.set_icon(self.icons[idx]);
        let mut tip = format!("{APP_TITLE}\n");
        if devices.is_empty() {
            tip.push_str("No wireless devices detected");
        } else {
            let rows = devices
                .iter()
                .take(6)
                .map(|d| format!("{}: {}", d.name, d.status()))
                .collect::<Vec<_>>()
                .join("\n");
            tip.push_str(&rows);
        }
        let tip: String = tip.chars().take(120).collect();
        self.tray.set_tip(&tip);
    }

    fn on_tray(&mut self, msg: u32) {
        if msg == WM_LBUTTON_UP {
            let devices = self.snapshot();
            let low = self.settings().low_pct;
            popup::show(self.hwnd, &self.tray, &devices, low);
            if popup::take_refresh_requested() {
                self.monitor.refresh();
            }
        } else if msg == WM_RBUTTON_UP {
            self.context_menu();
        }
    }

    fn context_menu(&mut self) {
        unsafe {
            let menu = CreatePopupMenu().unwrap_or_default();
            let s = self.settings();
            let autostart = crate::config::autostart_enabled();
            let title = windows::core::HSTRING::from(APP_TITLE);
            let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED, 1990, windows::core::PCWSTR(title.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::w!(""));
            let _ = AppendMenuW(menu, MF_STRING, ID_REFRESH as usize, windows::core::w!("Refresh now"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::w!(""));
            let sub = CreatePopupMenu().unwrap_or_default();
            for (i, secs) in INTERVALS.iter().enumerate() {
                let label = format!("{} minute{}", secs / 60, if *secs == 60 { "" } else { "s" });
                let flag = MF_STRING | if s.poll_secs == *secs { MF_CHECKED } else { MF_UNCHECKED };
                let w = windows::core::HSTRING::from(&label);
                let _ = AppendMenuW(sub, flag, (ID_INTERVAL + i as u32) as usize, windows::core::PCWSTR(w.as_ptr()));
            }
            let _ = AppendMenuW(menu, MF_STRING, ID_INTERVAL as usize, windows::core::w!("Polling interval"));
            let _ = windows::Win32::UI::WindowsAndMessaging::SetMenuItemInfoW(
                menu,
                ID_INTERVAL,
                false,
                &windows::Win32::UI::WindowsAndMessaging::MENUITEMINFOW {
                    cbSize: size_of::<windows::Win32::UI::WindowsAndMessaging::MENUITEMINFOW>() as u32,
                    fMask: windows::Win32::UI::WindowsAndMessaging::MIIM_SUBMENU,
                    hSubMenu: sub,
                    ..Default::default()
                },
            );
            let flag = MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, flag, ID_AUTOSTART as usize, windows::core::w!("Start with Windows"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::w!(""));
            let _ = AppendMenuW(menu, MF_STRING, ID_UPDATE as usize, windows::core::w!("Check for updates"));
            let _ = AppendMenuW(menu, MF_STRING, ID_WEBSITE as usize, windows::core::w!("Open GitHub page"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::w!(""));
            let _ = AppendMenuW(menu, MF_STRING, ID_EXIT as usize, windows::core::w!("Exit"));

            let mut p = windows::Win32::Foundation::POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(self.hwnd);
            let r = TrackPopupMenuEx(menu, (TPM_LEFTALIGN | TPM_RETURNCMD).0, p.x, p.y, self.hwnd, None);
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            if r.0 != 0 {
                self.command(r.0 as u32);
            }
        }
    }

    fn command(&mut self, id: u32) {
        match id {
            ID_REFRESH => self.monitor.refresh(),
            ID_INTERVAL..=ID_INTERVAL_ADD => {
                let idx = (id - ID_INTERVAL) as usize;
                if let Some(&secs) = INTERVALS.get(idx) {
                    let mut s = self.settings();
                    s.poll_secs = secs;
                    *self.settings.lock().unwrap() = s.clone();
                    s.save();
                    self.monitor.refresh();
                }
            }
            ID_AUTOSTART => {
                let enabled = !crate::config::autostart_enabled();
                let ok = crate::config::set_autostart(enabled);
                self.tray.balloon("GhostCharge", if ok && enabled { "Will start with Windows." } else if ok { "Start with Windows disabled." } else { "Could not change autostart." });
            }
            ID_UPDATE => self.spawn_update(false),
            ID_WEBSITE => updater::open_page(&format!("https://github.com/{}", updater::repo())),
            ID_EXIT => unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(self.hwnd), WM_DESTROY, WPARAM(0), LPARAM(0));
            },
            _ => {}
        }
    }
}

const ID_INTERVAL_ADD: u32 = ID_INTERVAL + 3;

pub unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // BEWARE of state access before the pointer is installed during CreateWindowExW.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr == 0 {
        return unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let app = &mut *(ptr as *mut App);
    match msg {
        WM_TRAYICON => {
            let m = (lparam.0 as u32) & 0xFFFF;
            app.on_tray(m);
            LRESULT(0)
        }
        WM_DEVICES_UPDATED => {
            app.on_devices_updated();
            LRESULT(0)
        }
        WM_UPDATE_RESULT => {
            let text = unsafe { Box::from_raw(lparam.0 as *mut String) };
            if text.is_empty() {
                return LRESULT(0);
            }
            if let Some(detail) = text.strip_prefix(updater::UPDATE_STARTED) {
                app.tray.balloon("GhostCharge update", detail);
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(hwnd), WM_DESTROY, WPARAM(0), LPARAM(0));
                }
            } else {
                app.tray.balloon("GhostCharge update", &text);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            app.command((wparam.0 as u32) & 0xFFFF);
            LRESULT(0)
        }
        WM_MEASUREITEM => {
            popup::measure(lparam.0);
            LRESULT(0)
        }
        WM_DRAWITEM => {
            let low = app.settings().low_pct;
            popup::draw(lparam.0, low);
            LRESULT(1)
        }
        WM_DEVICECHANGE => {
            app.monitor.refresh();
            unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DESTROY => {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr as *mut App));
            }
            LRESULT(0)
        }
        _ => unsafe { windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

const WM_LBUTTON_UP: u32 = windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP;
const WM_RBUTTON_UP: u32 = windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP;
