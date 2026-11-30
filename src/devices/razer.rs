//! Razer wireless mice (VID 0x1532) over 2.4 GHz dongles and direct HID links.
//!
//! Razer exposes battery information through a vendor feature report:
//!   request: [0x00, 0x07, 0x80|0x84, 0x00, ...]  (90 bytes total)
//!   answer:  [report_id, 0x07, command, value, ...]
//! Command 0x80 -> level 0..255 (scaled to 0..100%), command 0x84 -> charging state.
use std::collections::HashSet;
use std::ffi::c_void;

use windows::core::HSTRING;
use windows::Win32::Devices::HumanInterfaceDevice::{HidD_GetFeature, HidD_SetFeature};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};

use super::hid::HidColl;
use super::{Collector, Connection, DeviceKind, DeviceView};

const VID_RAZER: u16 = 0x1532;
const REPORT_LEN: usize = 90;
const CLASS_BATTERY: u8 = 0x07;
const CMD_LEVEL: u8 = 0x80;
const CMD_CHARGING: u8 = 0x84;

fn open(path: &str) -> Option<HANDLE> {
    unsafe {
        CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
            .ok()
            .filter(|h| !h.is_invalid())
    }
}

/// Sends a 90-byte Razer feature report and reads the answer. `None` on any error or when the
/// device answers with a zeroed/unrecognised frame.
fn query(c: &HidColl, command: u8) -> Option<u8> {
    let h = open(&c.path)?;
    let len = c.feature_len.max(REPORT_LEN as u16) as usize;
    let mut request = vec![0u8; len];
    request[0] = 0; // unnumbered report placeholder
    request[1] = CLASS_BATTERY;
    request[2] = command;
    let mut response = vec![0u8; len];
    let ok = unsafe {
        HidD_SetFeature(h, request.as_mut_ptr() as *mut c_void, len as u32)
            && HidD_GetFeature(h, response.as_mut_ptr() as *mut c_void, len as u32)
    };
    let _ = unsafe { CloseHandle(h) };
    if !ok || response.len() < 4 || response[1] != CLASS_BATTERY || response[2] != command {
        return None;
    }
    // Most mice put the value at byte 3; a few receivers shift it by one.
    let value = if response[3] != 0 { response[3] } else { response.get(4).copied().unwrap_or(0) };
    (value != 0).then_some(value)
}

/// Friendly names for common Razer peripheral PIDs. Unknown IDs fall back to a clean generic name.
fn name_for_pid(pid: u16) -> &'static str {
    match pid {
        0x0032 | 0x0036 | 0x0042 | 0x0067 | 0x0084 | 0x00A0 => "Razer DeathAdder",
        0x0085 | 0x0086 | 0x0201 => "Razer Viper Ultimate",
        0x0059 | 0x006A | 0x0088 | 0x00AB | 0x0206 => "Razer Basilisk X HyperSpeed",
        0x00A3 | 0x00A5 | 0x0244 => "Razer Cobra",
        0x00C2 | 0x00C4 | 0x00F5 | 0x0180 => "Razer Naga",
        0x00F4 | 0x00F6 | 0x0247 => "Razer Orochi V2",
        0x0202 | 0x0205 => "Razer Viper V2 Pro",
        0x0203 | 0x0204 => "Razer DeathAdder V3 Pro",
        0x0207 | 0x0208 => "Razer Basilisk V3",
        _ => "Razer Wireless Mouse",
    }
}

fn connection(c: &HidColl) -> Connection {
    let p = c.path.to_ascii_lowercase();
    if p.contains("bthenum") || p.contains("bthle") {
        Connection::Bluetooth
    } else {
        // A USB receiver on a composite device shows up as MI_xx; a simple dongle as a plain HID.
        Connection::Dongle24
    }
}

pub fn poll(ctx: &mut Collector, colls: &[HidColl]) {
    let mut handled: HashSet<(u16, u16)> = HashSet::new();
    for c in colls.iter().filter(|c| c.vid == VID_RAZER) {
        if handled.contains(&(c.vid, c.pid)) || c.feature_len < REPORT_LEN as u16 {
            continue;
        }
        let Some(raw) = query(c, CMD_LEVEL) else { continue };
        let percent = (raw as i32 * 100 / 255).clamp(0, 100);
        let charging = query(c, CMD_CHARGING).is_some_and(|v| v != 0);
        let mut name = name_for_pid(c.pid).to_string();
        if name == "Razer Wireless Mouse" {
            let product = crate::util::hid_string(&c.path, false);
            if !product.is_empty() && !product.eq_ignore_ascii_case("razer wireless mouse") {
                name = format!("Razer {product}");
            }
        }
        let mut d = DeviceView::new(&format!("razer:{:04x}:{:04x}", c.vid, c.pid), &name, DeviceKind::Mouse, connection(c));
        d.percent = percent;
        d.charging = charging;
        d.full = charging && percent >= 100;
        ctx.add(d, Some((c.vid, c.pid)));
        handled.insert((c.vid, c.pid));
    }
}
