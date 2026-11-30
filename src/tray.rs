//! Native notification-area icon (Shell_NotifyIcon) with balloon tips and icon-position lookup.
use windows::core::GUID;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Shell::{
    NIF_GUID, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{HICON, WM_APP};

use crate::util::wide;

pub const WM_TRAYICON: u32 = WM_APP + 1;
/// Stable guid so Windows keeps the icon's position across restarts.
pub const TRAY_GUID: GUID = GUID::from_u128(0x6F2B_8D14_4C7A_4E21_B93F_0A7D_5C2E_91F3);

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
    tip: String,
    used_guid: bool,
}

impl Tray {
    pub fn new(hwnd: HWND, icon: HICON) -> Self {
        let mut nid = Self::base(hwnd, icon);
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_GUID;
        nid.uCallbackMessage = WM_TRAYICON;
        let mut used_guid = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        // Some shells refuse NIF_GUID; fall back to the classic uID-based icon.
        if !used_guid {
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            used_guid = false;
            let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        }
        let mut s = Self { hwnd, icon, tip: String::new(), used_guid };
        s.set_tip(concat!("GhostCharge v", env!("CARGO_PKG_VERSION")));
        s
    }

    fn base(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW::default();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.guidItem = TRAY_GUID;
        nid.hIcon = icon;
        nid
    }

    pub fn set_tip(&mut self, text: &str) {
        if text == self.tip {
            return;
        }
        self.tip = text.to_string();
        let mut nid = Self::base(self.hwnd, self.icon);
        nid.uFlags = NIF_TIP;
        let t = wide(&text.chars().take(120).collect::<String>());
        let n = t.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&t[..n]);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    pub fn set_icon(&mut self, icon: HICON) {
        self.icon = icon;
        let mut nid = Self::base(self.hwnd, icon);
        nid.uFlags = NIF_ICON;
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    pub fn balloon(&self, title: &str, text: &str) {
        let mut nid = Self::base(self.hwnd, self.icon);
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        let t = wide(&text.chars().take(250).collect::<String>());
        let n = t.len().min(nid.szInfo.len());
        nid.szInfo[..n].copy_from_slice(&t[..n]);
        let h = wide(&title.chars().take(60).collect::<String>());
        let m = h.len().min(nid.szInfoTitle.len());
        nid.szInfoTitle[..m].copy_from_slice(&h[..m]);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    pub fn rect(&self) -> Option<RECT> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            guidItem: TRAY_GUID,
        };
        unsafe { Shell_NotifyIconGetRect(&id).ok() }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let mut nid = Self::base(self.hwnd, self.icon);
        nid.uFlags = if self.used_guid { NIF_GUID } else { windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS(0) };
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }
}
