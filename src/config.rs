//! Settings and Start-with-Windows, stored per user in the registry.
use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::PCWSTR;

use crate::util::wide;

const APP_KEY: &str = r"Software\GhostCharge";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "GhostCharge";
const OK: WIN32_ERROR = WIN32_ERROR(0);

#[derive(Clone, Debug)]
pub struct Settings {
    pub poll_secs: u32,
    pub low_pct: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { poll_secs: 60, low_pct: 15 }
    }
}

fn open_or_create(path: &str) -> Option<HKEY> {
    let name = wide(path);
    let key = PCWSTR(name.as_ptr());
    let mut h = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_READ | KEY_WRITE, &mut h) == OK {
            return Some(h);
        }
        if RegCreateKeyExW(HKEY_CURRENT_USER, key, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_READ | KEY_WRITE, None, &mut h, None) == OK {
            return Some(h);
        }
    }
    None
}

fn read_dword(h: HKEY, name: &str) -> Option<u32> {
    let n = wide(name);
    let mut buf = [0u8; 4];
    let mut len = 4u32;
    let mut kind = REG_VALUE_TYPE::default();
    let code = unsafe { RegQueryValueExW(h, PCWSTR(n.as_ptr()), None, Some(&mut kind), Some(buf.as_mut_ptr()), Some(&mut len)) };
    (code == OK && kind == REG_DWORD && len >= 4).then(|| u32::from_le_bytes(buf))
}

fn write_dword(h: HKEY, name: &str, value: u32) {
    let n = wide(name);
    let bytes = value.to_le_bytes();
    unsafe {
        let _ = RegSetValueExW(h, PCWSTR(n.as_ptr()), None, REG_DWORD, Some(&bytes));
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        let Some(h) = open_or_create(APP_KEY) else { return s };
        if let Some(v) = read_dword(h, "PollSeconds") {
            s.poll_secs = v.clamp(5, 86_400);
        }
        if let Some(v) = read_dword(h, "LowPercent") {
            s.low_pct = v.min(100) as i32;
        }
        unsafe {
            let _ = RegCloseKey(h);
        }
        s
    }

    pub fn save(&self) {
        let Some(h) = open_or_create(APP_KEY) else { return };
        write_dword(h, "PollSeconds", self.poll_secs);
        write_dword(h, "LowPercent", self.low_pct as u32);
        unsafe {
            let _ = RegCloseKey(h);
        }
    }
}

pub fn autostart_enabled() -> bool {
    let name = wide(RUN_KEY);
    let value = wide(RUN_VALUE);
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(name.as_ptr()), None, KEY_READ, &mut h) != OK {
            return false;
        }
        let mut kind = REG_VALUE_TYPE::default();
        let mut buf = [0u8; 1024];
        let mut len = buf.len() as u32;
        let code = RegQueryValueExW(h, PCWSTR(value.as_ptr()), None, Some(&mut kind), Some(buf.as_mut_ptr()), Some(&mut len));
        let _ = RegCloseKey(h);
        code == OK && kind == REG_SZ
    }
}

pub fn set_autostart(enabled: bool) -> bool {
    let name = wide(RUN_KEY);
    let value = wide(RUN_VALUE);
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(name.as_ptr()), None, KEY_READ | KEY_WRITE, &mut h) != OK {
            return false;
        }
        let code = if enabled {
            let exe = std::env::current_exe().unwrap_or_default();
            let cmd = format!("\"{}\"", exe.to_string_lossy()).encode_utf16().chain([0]).collect::<Vec<_>>();
            let bytes = bytemuck_u16(&cmd);
            RegSetValueExW(h, PCWSTR(value.as_ptr()), None, REG_SZ, Some(bytes))
        } else {
            RegDeleteValueW(h, PCWSTR(value.as_ptr()))
        };
        let _ = RegCloseKey(h);
        code == OK
    }
}

/// SAFE reinterpretation of a u16 slice as bytes (all bit patterns are valid for u8).
fn bytemuck_u16(s: &[u16]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(s.as_ptr() as *const u8, s.len() * 2) }
}
