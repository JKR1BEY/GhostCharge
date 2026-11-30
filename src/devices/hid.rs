//! Thin Win32 HID layer. Paths / report buffers follow hidapi conventions: data[0] is a report id
//! (0 when the device does not number reports); the buffer is zero padded to the report length.
use std::ffi::c_void;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid, HidD_GetInputReport, HidD_GetPreparsedData, HidP_Feature, HidP_GetCaps, HidP_GetUsageValue, HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::{Collector, Connection, DeviceKind, DeviceView};
use crate::devices::razer;
use crate::util::{clamp100, guess_kind, hex4, hid_string};

#[derive(Clone, Debug, Default)]
pub struct HidColl {
    pub path: String,
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage_id: u16,
    pub in_len: u16,
    pub out_len: u16,
    pub feature_len: u16,
    pub n_input_value_caps: u16,
    pub n_feature_value_caps: u16,
}

fn open(path: &str, access: u32, overlapped: bool) -> Option<HANDLE> {
    let flags = if overlapped { FILE_FLAG_OVERLAPPED } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
    unsafe {
        CreateFileW(&HSTRING::from(path), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, flags, None)
            .ok()
            .filter(|h| !h.is_invalid())
    }
}

/// Cheap list of interface paths. Used to notice plug / unplug between two battery reads without
/// opening a single device.
pub fn interface_paths() -> Vec<String> {
    let guid = unsafe { HidD_GetHidGuid() };
    let mut out = Vec::new();
    for _ in 0..3 {
        let mut len = 0u32;
        if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &guid, PCWSTR::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } != CR_SUCCESS {
            break;
        }
        let mut buf = vec![0u16; len as usize];
        if unsafe { CM_Get_Device_Interface_ListW(&guid, PCWSTR::null(), &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } == CR_SUCCESS {
            out.extend(buf.split(|&c| c == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf16_lossy(p)));
            break;
        }
    }
    out.sort();
    out
}

pub fn enumerate() -> Vec<HidColl> {
    let mut out = Vec::new();
    unsafe {
        let guid = HidD_GetHidGuid();
        let Ok(di) = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) else {
            return out;
        };
        let mut ifd = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        let mut i = 0;
        while SetupDiEnumDeviceInterfaces(di, None, &guid, i, &mut ifd).is_ok() {
            i += 1;
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(di, &ifd, None, 0, Some(&mut need), None);
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u32; (need as usize).div_ceil(4)];
            let det = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*det).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(di, &ifd, Some(det), need, None, None).is_err() {
                continue;
            }
            let path = PCWSTR((*det).DevicePath.as_ptr()).to_string().unwrap_or_default();
            let Some(h) = open(&path, 0, false) else { continue };
            let mut c = HidColl { path, ..Default::default() };
            let mut a = HIDD_ATTRIBUTES { Size: size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
            if HidD_GetAttributes(h, &mut a) {
                c.vid = a.VendorID;
                c.pid = a.ProductID;
            }
            let mut pp = PHIDP_PREPARSED_DATA::default();
            if HidD_GetPreparsedData(h, &mut pp) {
                let mut caps = HIDP_CAPS::default();
                let _ = HidP_GetCaps(pp, &mut caps);
                c.usage_page = caps.UsagePage;
                c.usage_id = caps.Usage;
                c.in_len = caps.InputReportByteLength;
                c.out_len = caps.OutputReportByteLength;
                c.feature_len = caps.FeatureReportByteLength;
                c.n_input_value_caps = caps.NumberInputValueCaps;
                c.n_feature_value_caps = caps.NumberFeatureValueCaps;
                let _ = HidD_FreePreparsedData(pp);
            }
            let _ = CloseHandle(h);
            out.push(c);
        }
        let _ = SetupDiDestroyDeviceInfoList(di);
    }
    out
}

fn is_battery_usage(page: u16, usage: u16) -> bool {
    (page == 0x06 && usage == 0x20) || (page == 0x85 && usage == 0x65) || (page == 0x85 && usage == 0x20)
}

/// Read a standard HID battery usage from a feature or input report. Uses the HID parser, so the
/// report id, bit offset, logical range and collection are all handled by Windows.
pub fn read_battery(c: &HidColl) -> Option<i32> {
    unsafe {
        let h = open(&c.path, 0, false)?;
        let mut pp = PHIDP_PREPARSED_DATA::default();
        if !HidD_GetPreparsedData(h, &mut pp) {
            let _ = CloseHandle(h);
            return None;
        }
        let mut pct = None;
        let kinds: [(HIDP_REPORT_TYPE, u16, u16); 2] =
            [(HidP_Feature, c.n_feature_value_caps, c.feature_len), (HidP_Input, c.n_input_value_caps, c.in_len)];
        'outer: for (ty, count, len) in kinds {
            if count == 0 || len == 0 {
                continue;
            }
            let mut n = count;
            let mut vc = vec![HIDP_VALUE_CAPS::default(); n as usize];
            if HidP_GetValueCaps(ty, vc.as_mut_ptr(), &mut n, pp) != HIDP_STATUS_SUCCESS {
                continue;
            }
            for v in &vc[..n as usize] {
                let usage = if v.IsRange { v.Anonymous.Range.UsageMin } else { v.Anonymous.NotRange.Usage };
                if !is_battery_usage(v.UsagePage, usage) {
                    continue;
                }
                let mut buf = vec![0u8; len as usize];
                buf[0] = v.ReportID;
                let got = if ty == HidP_Feature {
                    HidD_GetFeature(h, buf.as_mut_ptr() as *mut c_void, len as u32)
                } else {
                    HidD_GetInputReport(h, buf.as_mut_ptr() as *mut c_void, len as u32)
                };
                if !got {
                    continue;
                }
                let mut val = 0u32;
                if HidP_GetUsageValue(ty, v.UsagePage, Some(v.LinkCollection), usage, &mut val, pp, &buf) != HIDP_STATUS_SUCCESS {
                    continue;
                }
                let p = if c.vid == 0x05AC && val <= 100 {
                    // Apple declares 0-255 but reports a plain percentage.
                    val as i32
                } else if v.LogicalMax > v.LogicalMin {
                    clamp100(((val as i32) - v.LogicalMin) * 100 / (v.LogicalMax - v.LogicalMin))
                } else if val <= 100 {
                    val as i32
                } else {
                    continue;
                };
                pct = Some(p);
                break 'outer;
            }
        }
        let _ = HidD_FreePreparsedData(pp);
        let _ = CloseHandle(h);
        pct
    }
}

fn guess_connection(c: &HidColl) -> Connection {
    let p = c.path.to_ascii_lowercase();
    if p.contains("bthenum") || p.contains("bthle") {
        Connection::Bluetooth
    } else if p.contains("&mi_") {
        let name = hid_string(&c.path, false).to_ascii_lowercase();
        if ["receiver", "dongle", "lightspeed", "unifying", "bolt", "2.4"].iter().any(|k| name.contains(k)) {
            Connection::Dongle24
        } else {
            Connection::Usb
        }
    } else {
        Connection::Hid
    }
}

pub fn poll(ctx: &mut Collector, colls: &[HidColl]) {
    // Digitizer buttons have been observed to change axis behaviour when read by a battery poll.
    let digitizers: Vec<(u16, u16)> = colls.iter().filter(|c| c.usage_page == 0x0D).map(|c| (c.vid, c.pid)).collect();
    for c in colls {
        if ctx.is_claimed(c.vid, c.pid) || matches!(c.usage_page, 0x84 | 0x85) {
            continue; // claimed, or a UPS / power supply
        }
        if digitizers.contains(&(c.vid, c.pid)) || (c.n_feature_value_caps == 0 && c.n_input_value_caps == 0) {
            continue;
        }
        let pct = read_battery(c);
        razer::debug_log(&format!(
            "HIDBATT try vid={:04X} pid={:04X} page={:04X} usage={:04X} -> {:?}",
            c.vid, c.pid, c.usage_page, c.usage_id, pct
        ));
        let Some(pct) = pct else { continue };
        let mut name = hid_string(&c.path, false);
        if name.is_empty() {
            name = "Wireless device".into();
        }
        let mut kind = kind_from_collections(colls, c.vid, c.pid);
        if kind == DeviceKind::Other {
            kind = guess_kind(&name);
        }
        let mut d = DeviceView::new(&format!("hid:{}:{}", hex4(c.vid), hex4(c.pid)), &name, kind, guess_connection(c));
        d.percent = pct;
        ctx.add(d, Some((c.vid, c.pid)));
    }
}

pub fn kind_from_collections(colls: &[HidColl], vid: u16, pid: u16) -> DeviceKind {
    for c in colls.iter().filter(|c| c.vid == vid && c.pid == pid) {
        if c.usage_page != 0x01 {
            continue;
        }
        match c.usage_id {
            0x02 => return DeviceKind::Mouse,
            0x06 => return DeviceKind::Keyboard,
            0x04 | 0x05 => return DeviceKind::Gamepad,
            _ => {}
        }
    }
    DeviceKind::Other
}

/// An open HID collection for vendor protocols that need write + interrupt read.
pub struct HidDev {
    h: HANDLE,
    coll: HidColl,
}

unsafe impl Send for HidDev {}

struct Event(HANDLE);
impl Event {
    fn new() -> Option<Self> {
        unsafe { CreateEventW(None, true, false, PCWSTR::null()).ok().map(Self) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Drop for HidDev {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.h);
        }
    }
}

impl HidDev {
    pub fn open(c: &HidColl) -> Option<Self> {
        open(&c.path, GENERIC_READ.0 | GENERIC_WRITE.0, true).map(|h| Self { h, coll: c.clone() })
    }

    /// Writes one report; returns true only if the write completed (an unconfirmed overlapped write
    /// may still have reached the device, so callers treat it as "unknown").
    pub fn write(&self, data: &[u8], timeout_ms: u32) -> bool {
        let len = self.coll.out_len as usize;
        if len == 0 || data.is_empty() {
            return false;
        }
        let mut buf = vec![0u8; len];
        let n = data.len().min(len);
        buf[..n].copy_from_slice(&data[..n]);
        let Some(ev) = Event::new() else { return false };
        let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
        unsafe {
            let r = WriteFile(self.h, Some(&buf), None, Some(&mut ov));
            if r.is_err() && GetLastError() != ERROR_IO_PENDING {
                return false;
            }
            wait_io(self.h, &mut ov, ev.0, timeout_ms).is_some()
        }
    }

    pub fn read(&self, timeout_ms: u32) -> Option<Vec<u8>> {
        let len = self.coll.in_len as usize;
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len];
        let ev = Event::new()?;
        let mut ov = OVERLAPPED { hEvent: ev.0, ..Default::default() };
        unsafe {
            let r = ReadFile(self.h, Some(&mut buf), None, Some(&mut ov));
            if r.is_err() && GetLastError() != ERROR_IO_PENDING {
                return None;
            }
            let n = wait_io(self.h, &mut ov, ev.0, timeout_ms)? as usize;
            if n == 0 {
                return None;
            }
            // hidapi convention: a leading zero is a placeholder for unnumbered reports.
            let off = if buf[0] == 0 { 1 } else { 0 };
            Some(buf[off..n.min(len)].to_vec())
        }
    }
}

unsafe fn wait_io(h: HANDLE, ov: &mut OVERLAPPED, ev: HANDLE, timeout_ms: u32) -> Option<u32> {
    let mut n = 0u32;
    unsafe {
        if timeout_ms > 0 && WaitForSingleObject(ev, timeout_ms) == WAIT_OBJECT_0 {
            return GetOverlappedResult(h, ov, &mut n, false).ok().map(|_| n);
        }
        let _ = CancelIoEx(h, Some(ov as *const OVERLAPPED));
        match GetOverlappedResult(h, ov, &mut n, true) {
            Ok(()) => Some(n),
            Err(e) if e.code() == ERROR_OPERATION_ABORTED.to_hresult() => None,
            Err(_) => None,
        }
    }
}
