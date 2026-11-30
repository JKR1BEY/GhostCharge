//! Bluetooth fallback: Windows stores the level it reads over HFP (classic) or the GATT Battery
//! Service (LE) in a device property — the same value Settings > Bluetooth & devices shows.
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW, CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_SUCCESS, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPROPTYPE, DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING, DEVPROP_TYPE_STRING_LIST,
};
use windows::Win32::System::Com::StringFromGUID2;

use super::{Collector, Connection, DeviceKind, DeviceView};
use crate::util::from_wide;

pub const fn prop_key(d1: u32, d2: u16, d3: u16, d4: [u8; 8], pid: u32) -> windows::Win32::Foundation::DEVPROPKEY {
    windows::Win32::Foundation::DEVPROPKEY {
        fmtid: GUID { data1: d1, data2: d2, data3: d3, data4: d4 },
        pid,
    }
}

/// Bluetooth battery level from HFP / GATT Battery Service.
const BT_BATTERY: windows::Win32::Foundation::DEVPROPKEY = prop_key(0x104EA319, 0x6EE2, 0x4701, [0xBD, 0x47, 0x8D, 0xDB, 0xF4, 0x25, 0xBB, 0xE5], 2);
const IS_CONNECTED: windows::Win32::Foundation::DEVPROPKEY = prop_key(0x83DA6326, 0x97A6, 0x4088, [0x94, 0x53, 0xA1, 0x92, 0x3F, 0x57, 0x3B, 0x29], 15);

struct DevSet(HDEVINFO);
impl DevSet {
    fn present(enumerator: &str) -> Option<Self> {
        let e = HSTRING::from(enumerator);
        unsafe { SetupDiGetClassDevsW(None, PCWSTR(e.as_ptr()), None, DIGCF_ALLCLASSES | DIGCF_PRESENT).ok().map(Self) }
    }
}
impl Drop for DevSet {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

struct Node<'a> {
    set: &'a DevSet,
    data: SP_DEVINFO_DATA,
    instance: String,
}

impl Node<'_> {
    fn raw(&self, key: &windows::Win32::Foundation::DEVPROPKEY, buf: &mut [u8]) -> Option<DEVPROPTYPE> {
        let mut t = DEVPROPTYPE::default();
        unsafe { SetupDiGetDevicePropertyW(self.set.0, &self.data, key, &mut t, Some(buf), None, 0) }.ok().map(|_| t)
    }
    fn string(&self, key: &windows::Win32::Foundation::DEVPROPKEY) -> Option<String> {
        let mut buf = [0u8; 512];
        let t = self.raw(key, &mut buf[..510])?;
        if t != DEVPROP_TYPE_STRING && t != DEVPROP_TYPE_STRING_LIST {
            return None;
        }
        let w = buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>();
        let s = from_wide(&w);
        (!s.is_empty()).then_some(s)
    }
    fn byte(&self, key: &windows::Win32::Foundation::DEVPROPKEY) -> Option<u8> {
        let mut buf = [0u8; 1];
        (self.raw(key, &mut buf)? == DEVPROP_TYPE_BYTE).then_some(buf[0])
    }
    fn boolean(&self, key: &windows::Win32::Foundation::DEVPROPKEY) -> Option<bool> {
        let mut buf = [0u8; 1];
        (self.raw(key, &mut buf)? == DEVPROP_TYPE_BOOLEAN).then_some(buf[0] != 0)
    }
    fn container(&self) -> Option<String> {
        let mut buf = [0u8; 16];
        if self.raw(&DEVPKEY_Device_ContainerId, &mut buf)? != DEVPROP_TYPE_GUID {
            return None;
        }
        let g = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const GUID) };
        let mut wide = [0u16; 64];
        unsafe { StringFromGUID2(&g, &mut wide) };
        Some(from_wide(&wide))
    }
}

fn is_root(inst: &str) -> bool {
    inst.starts_with("BTHENUM\\DEV_") || inst.starts_with("BTHLE\\DEV_")
}

fn node_connected(instance_id: &str) -> Option<bool> {
    let id = HSTRING::from(instance_id);
    let mut node = 0;
    if unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return None;
    }
    let (mut ty, mut value, mut size) = (DEVPROPTYPE::default(), 0u8, 1u32);
    let ok = unsafe { CM_Get_DevNode_PropertyW(node, &IS_CONNECTED, &mut ty, Some(&mut value), &mut size, 0) } == CR_SUCCESS;
    (ok && ty == DEVPROP_TYPE_BOOLEAN).then_some(value != 0)
}

fn node_ids(enumerator: &str) -> Vec<String> {
    let filter = HSTRING::from(enumerator);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    for _ in 0..3 {
        let mut len = 0u32;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, PCWSTR(filter.as_ptr()), flags) } != CR_SUCCESS {
            break;
        }
        let mut buf = vec![0u16; len as usize];
        if unsafe { CM_Get_Device_ID_ListW(PCWSTR(filter.as_ptr()), &mut buf, flags) } == CR_SUCCESS {
            return buf.split(|&c| c == 0).filter(|id| !id.is_empty()).map(|id| String::from_utf16_lossy(id)).collect();
        }
    }
    Vec::new()
}

/// Cheap hash of which paired Bluetooth devices are connected. Connecting a Bluetooth headset does
/// not add / remove device nodes, so Windows sends no device notification for it — comparing this
/// every couple of seconds catches it.
pub fn connection_signature() -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for e in ["BTHENUM", "BTHLE"] {
        for id in node_ids(e).into_iter().filter(|id| is_root(id)) {
            id.hash(&mut h);
            node_connected(&id).hash(&mut h);
        }
    }
    h.finish()
}

fn kind_from_name(name: &str) -> DeviceKind {
    let n = name.to_ascii_lowercase();
    if ["mouse", "mx ", "anywhere", "master"].iter().any(|k| n.contains(k)) {
        DeviceKind::Mouse
    } else if ["keyboard", "keys", "k380", "k780"].iter().any(|k| n.contains(k)) {
        DeviceKind::Keyboard
    } else if ["earbud", "buds", "airpods"].iter().any(|k| n.contains(k)) {
        DeviceKind::Earbuds
    } else if ["headset", "headphone", "speaker"].iter().any(|k| n.contains(k)) {
        DeviceKind::Headset
    } else if ["controller", "gamepad", "dualsense", "dualshock", "xbox"].iter().any(|k| n.contains(k)) {
        DeviceKind::Gamepad
    } else if ["phone", "iphone", "android"].iter().any(|k| n.contains(k)) {
        DeviceKind::Phone
    } else {
        DeviceKind::Other
    }
}

fn strip_suffix(mut n: String) -> String {
    for s in [" Hands-Free AG", " Hands-Free", " Avrcp Transport", " Stereo", " Audio Gateway"] {
        if n.len() > s.len() && n.ends_with(s) {
            n.truncate(n.len() - s.len());
            break;
        }
    }
    n
}

pub fn poll(ctx: &mut Collector, _colls: &[super::hid::HidColl]) {
    let mut by_container: HashMap<String, (String, u8, bool, DeviceKind)> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    for enumerator in ["BTHENUM", "BTHLE"] {
        let Some(set) = DevSet::present(enumerator) else { continue };
        let mut i = 0;
        loop {
            let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if unsafe { SetupDiEnumDeviceInfo(set.0, i, &mut data) }.is_err() {
                break;
            }
            i += 1;
            let mut id_buf = [0u16; 512];
            if unsafe { SetupDiGetDeviceInstanceIdW(set.0, &data, Some(&mut id_buf), None) }.is_err() {
                continue;
            }
            let node = Node { set: &set, data, instance: from_wide(&id_buf) };
            if !is_root(&node.instance) {
                continue;
            }
            let Some(pct) = node.byte(&BT_BATTERY) else { continue };
            if pct > 100 {
                continue;
            }
            let connected = node.boolean(&IS_CONNECTED).unwrap_or(true);
            crate::devices::razer::debug_log(&format!("BTBATT inst={} pct={} connected={}", node.instance, pct, connected));
            let name = node.string(&DEVPKEY_Device_FriendlyName)
                .or_else(|| node.string(&DEVPKEY_Device_DeviceDesc))
                .unwrap_or_else(|| node.instance.clone());
            let id = node.container().unwrap_or_else(|| node.instance.clone());
            // Prefer a live node when a container has both a classic and an LE node.
            if seen.contains(&id) && !connected {
                continue;
            }
            seen.insert(id.clone());
            let kind = kind_from_name(&name);
            by_container.insert(id, (strip_suffix(name), pct, connected, kind));
        }
    }
    for (id, (name, pct, connected, kind)) in by_container {
        let mut d = DeviceView::new(&format!("bt:{id}"), &name, kind, Connection::Bluetooth);
        d.percent = pct as i32;
        d.connected = connected;
        d.asleep = !connected;
        ctx.add(d, None);
    }
}
