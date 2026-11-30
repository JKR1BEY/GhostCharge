//! Small shared helpers (no allocations on the hot path beyond what is needed).
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_GetProductString, HidD_GetSerialNumberString,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn clamp100(v: i32) -> i32 {
    v.clamp(0, 100)
}

pub struct Deadline(Instant);
impl Deadline {
    pub fn in_ms(ms: u64) -> Self {
        Self(Instant::now() + Duration::from_millis(ms))
    }
    pub fn passed(&self) -> bool {
        Instant::now() >= self.0
    }
}

pub fn hex4(v: u16) -> String {
    format!("{v:04X}")
}

/// Best-effort device type from the product name. Used only when the HID descriptor does not say.
pub fn guess_kind(name: &str) -> crate::devices::DeviceKind {
    use crate::devices::DeviceKind::*;
    let n = name.to_ascii_lowercase();
    if ["mouse", "maus", "souris"].iter().any(|k| n.contains(k)) {
        Mouse
    } else if ["keyboard", "tastatur", "clavier"].iter().any(|k| n.contains(k)) {
        Keyboard
    } else if ["headset", "headphone", "earbud", "buds", "wh-", "aria", "nari", "virtuoso", "kraken", "cloud"].iter().any(|k| n.contains(k)) {
        Headset
    } else if ["controller", "gamepad", "pad", "dualshock", "dualsense", "switch pro"].iter().any(|k| n.contains(k)) {
        Gamepad
    } else {
        Other
    }
}

/// Product / serial string of a HID collection. Opens the device with zero access, which works
/// even while another program owns the input pipe.
pub fn hid_string(path: &str, serial: bool) -> String {
    unsafe {
        let h = CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
            .ok()
            .filter(|h: &HANDLE| !h.is_invalid());
        let Some(h) = h else { return String::new() };
        let mut buf = [0u16; 128];
        let ok = if serial {
            HidD_GetSerialNumberString(h, buf.as_mut_ptr() as *mut core::ffi::c_void, (buf.len() * 2) as u32)
        } else {
            HidD_GetProductString(h, buf.as_mut_ptr() as *mut core::ffi::c_void, (buf.len() * 2) as u32)
        };
        let _ = CloseHandle(h);
        if ok { from_wide(&buf) } else { String::new() }
    }
}

/// Linear interpolation helper used for voltage -> percent curves.
pub fn interpolate(v: i32, xs: &[i32], ys: &[i32]) -> i32 {
    if xs.is_empty() || xs.len() != ys.len() || v <= *xs.first().unwrap() {
        return *ys.first().unwrap_or(&0);
    }
    if v >= *xs.last().unwrap() {
        return *ys.last().unwrap_or(&0);
    }
    for i in 1..xs.len() {
        if v <= xs[i] {
            let d = xs[i] - xs[i - 1];
            if d == 0 {
                return ys[i];
            }
            return ys[i - 1] + (v - xs[i - 1]) * (ys[i] - ys[i - 1]) / d;
        }
    }
    *ys.last().unwrap_or(&0)
}
