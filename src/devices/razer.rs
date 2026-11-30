//! Razer wireless mice (VID 0x1532) over 2.4 GHz dongles and direct HID links.
//!
//! The vendor protocol uses a 90/91-byte feature report. We try every matching HID interface and
//! every known transaction id, with a valid XOR checksum, because Synapse / Windows may hold one
//! interface while another one answers. All attempts are written to %TEMP%\ghostcharge_debug.log.
use std::collections::HashSet;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::HSTRING;
use windows::Win32::Devices::HumanInterfaceDevice::{HidD_GetFeature, HidD_GetInputReport, HidD_SetFeature, HidD_SetOutputReport};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};

use std::sync::Mutex;

use super::hid::HidColl;
use super::{Collector, Connection, DeviceKind, DeviceView};

static HINT: Mutex<String> = Mutex::new(String::new());

pub fn last_hint() -> String {
    HINT.lock().map(|g| g.clone()).unwrap_or_default()
}

const VID_RAZER: u16 = 0x1532;
const CLASS_BATTERY: u8 = 0x07;
const CMD_LEVEL: u8 = 0x80;
const CMD_CHARGING: u8 = 0x84;
const DATA_SIZE: u8 = 0x02;
const TX_IDS: [u8; 3] = [0x1F, 0xFF, 0x3F];
const CHECKSUM_INDEX: usize = 88; // relative to the payload (after an optional report id)

fn stamp() -> String {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0).to_string()
}

/// Diagnostic log: every Razer-relevant HID interface and every response, for immediate verification.
pub fn debug_log(line: &str) {
    let path = std::env::temp_dir().join("ghostcharge_debug.log");
    if fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {}", stamp(), line);
    }
}

fn open(path: &str) -> Option<HANDLE> {
    // Zero desired access + read/write share: feature reports still work while Synapse or Windows
    // holds the device's input pipe open.
    unsafe {
        CreateFileW(&HSTRING::from(path), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
            .ok()
            .filter(|h: &HANDLE| !h.is_invalid())
    }
}

fn checksum_index(len: usize, has_report_id: bool) -> usize {
    let idx = if has_report_id { CHECKSUM_INDEX + 1 } else { CHECKSUM_INDEX };
    idx.min(len.saturating_sub(2))
}

fn build_report(c: &HidColl, command: u8, tx: u8) -> (Vec<u8>, bool) {
    let len = c.feature_len.max(90) as usize;
    let has_report_id = len >= 91;
    let prefix = usize::from(has_report_id);
    let mut report = vec![0u8; len];
    if has_report_id {
        report[0] = 0x00; // report ID
    }
    report[prefix] = tx;
    report[prefix + 1] = CLASS_BATTERY;
    report[prefix + 2] = command;
    report[prefix + 3] = DATA_SIZE;
    let ci = checksum_index(len, has_report_id);
    let checksum = report[prefix..ci].iter().fold(0u8, |a, b| a ^ b);
    report[ci] = checksum;
    (report, has_report_id)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// Sends a report and waits 40 ms before reading. Retries up to three times while the status byte
/// is not 0x02. Returns the raw battery/status byte plus the full response for logging.
fn query(c: &HidColl, command: u8, tx: u8) -> Option<(u8, Vec<u8>)> {
    let (request, has_report_id) = build_report(c, command, tx);
    let len = request.len();
    let Some(h) = open(&c.path) else {
        debug_log(&format!("  open failed err={}", unsafe { windows::Win32::Foundation::GetLastError().0 }));
        return None;
    };
    let mut result = None;
    for attempt in 1..=3 {
        let mut req = request.clone();
        let sent = unsafe { HidD_SetFeature(h, req.as_mut_ptr() as *mut c_void, len as u32) };
        if !sent {
            debug_log(&format!("  set_feature failed cmd={command:02X} tx={tx:02X} try={attempt}"));
            continue;
        }
        std::thread::sleep(Duration::from_millis(40));
        let mut response = vec![0u8; len];
        let got = unsafe { HidD_GetFeature(h, response.as_mut_ptr() as *mut c_void, len as u32) };
        if !got {
            debug_log(&format!("  get_feature failed cmd={command:02X} tx={tx:02X} try={attempt}"));
            continue;
        }
        debug_log(&format!("  RESP cmd={command:02X} tx={tx:02X} try={attempt} bytes={}", hex(&response)));
        let status_ok = response.get(1).copied() == Some(0x02) || response.get(2).copied() == Some(0x02);
        let value_at = if has_report_id { 9 } else { 8 };
        if !status_ok {
            continue;
        }
        if let Some(&value) = response.get(value_at) {
            if value != 0 {
                result = Some((value, response));
                break;
            }
        }
    }
    let _ = unsafe { CloseHandle(h) };
    result
}

/// Output (interrupt) report path used by some dongles/mice that do not answer feature reports.
fn query_output(c: &HidColl, command: u8, tx: u8, report_id: u8) -> Option<(u8, Vec<u8>)> {
    let len = c.out_len.max(90) as usize;
    if len < 90 {
        return None;
    }
    let Some(h) = open(&c.path) else {
        debug_log(&format!("  output open failed err={}", unsafe { windows::Win32::Foundation::GetLastError().0 }));
        return None;
    };
    let has_report_id = len >= 91;
    let prefix = usize::from(has_report_id);
    let mut request = vec![0u8; len];
    if has_report_id {
        request[0] = report_id;
    }
    request[prefix] = tx;
    request[prefix + 1] = CLASS_BATTERY;
    request[prefix + 2] = command;
    request[prefix + 3] = DATA_SIZE;
    let ci = checksum_index(len, has_report_id);
    let checksum = request[prefix..ci].iter().fold(0u8, |a, b| a ^ b);
    request[ci] = checksum;

    let mut result = None;
    for attempt in 1..=3 {
        let sent = unsafe { HidD_SetOutputReport(h, request.as_ptr() as *const c_void, len as u32) };
        if !sent {
            debug_log(&format!("  set_output failed cmd={command:02X} tx={tx:02X} rid={report_id:02X} try={attempt} err={}", unsafe { windows::Win32::Foundation::GetLastError().0 }));
            continue;
        }
        std::thread::sleep(Duration::from_millis(40));
        let mut response = vec![0u8; len];
        let got = unsafe { HidD_GetInputReport(h, response.as_mut_ptr() as *mut c_void, len as u32) };
        if !got {
            debug_log(&format!("  get_input failed cmd={command:02X} tx={tx:02X} rid={report_id:02X} try={attempt} err={}", unsafe { windows::Win32::Foundation::GetLastError().0 }));
            continue;
        }
        debug_log(&format!("  OUTRESP cmd={command:02X} tx={tx:02X} rid={report_id:02X} try={attempt} bytes={}", hex(&response)));
        let status_ok = response.get(1).copied() == Some(0x02) || response.get(2).copied() == Some(0x02);
        let value_at = if has_report_id { 9 } else { 8 };
        if status_ok {
            if let Some(&value) = response.get(value_at) {
                if value != 0 {
                    result = Some((value, response));
                    break;
                }
            }
        }
    }
    let _ = unsafe { CloseHandle(h) };
    result
}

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
        Connection::Dongle24
    }
}

pub fn poll(ctx: &mut Collector, colls: &[HidColl]) {
    let mut added: HashSet<(u16, u16)> = HashSet::new();
    let interfaces: Vec<&HidColl> = colls.iter().filter(|c| c.vid == VID_RAZER).collect();
    let hint = if interfaces.is_empty() {
        "Razer HID: none".to_string()
    } else {
        interfaces
            .iter()
            .map(|c| format!("1532:{:04X}", c.pid))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Ok(mut g) = HINT.lock() {
        *g = hint;
    }
    if interfaces.is_empty() {
        return;
    }
    debug_log(&format!("--- Razer scan: {} HID interfaces ---", interfaces.len()));
    for c in interfaces {
        debug_log(&format!(
            "IFACE vid={:04X} pid={:04X} page={:04X} usage={:04X} feature_len={} path={}",
            c.vid, c.pid, c.usage_page, c.usage_id, c.feature_len, c.path
        ));
        if c.feature_len < 90 {
            debug_log("  skipped: feature report too short");
            continue;
        }
        // Try every transaction id and both report ids; never stop after the first interface of a PID.
        'txloop: for tx in TX_IDS {
            let found = query(c, CMD_LEVEL, tx)
                .or_else(|| query_output(c, CMD_LEVEL, tx, 0x00))
                .or_else(|| query_output(c, CMD_LEVEL, tx, 0x02));
            let Some((raw, _)) = found else { continue };
            let percent = (raw as i32 * 100 / 255).clamp(0, 100);
            let charging = query(c, CMD_CHARGING, tx)
                .or_else(|| query_output(c, CMD_CHARGING, tx, 0x00))
                .or_else(|| query_output(c, CMD_CHARGING, tx, 0x02))
                .is_some_and(|(v, _)| v != 0);
            debug_log(&format!("  BATTERY pid={:04X} tx={:02X} raw={} pct={} charging={}", c.pid, tx, raw, percent, charging));
            if added.insert((c.vid, c.pid)) {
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
            }
            break 'txloop;
        }
    }
}
