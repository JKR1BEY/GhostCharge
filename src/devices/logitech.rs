//! Logitech HID++ (VID 046D): Unifying / Bolt / LIGHTSPEED receivers and direct USB / Bluetooth
//! devices. Features are discovered via the root feature, so no per-model table is needed.
//!
//! Message: [report][device index][feature index][function<<4 | sw id][params...]
//!   report 0x10 = short (7 bytes), 0x11 = long (20 bytes)
//! Battery features: 0x1004 unified battery, 0x1000 battery level, 0x1001 battery voltage,
//! 0x1F20 ADC measurement (headsets). HID++ 1.0 fallback: register 0x0D.
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{Collector, Connection, DeviceKind, DeviceView, hid::HidColl, hid::HidDev};
use crate::util::{Deadline, hex4, interpolate};

const SW_IDS: [u8; 4] = [0x0D, 0x0E, 0x0C, 0x09];
fn sw_id() -> u8 {
    static TURN: AtomicUsize = AtomicUsize::new(0);
    SW_IDS[TURN.fetch_add(1, Ordering::Relaxed) % SW_IDS.len()]
}

fn is_receiver(pid: u16) -> bool {
    matches!(pid, 0xC52B | 0xC526 | 0xC532 | 0xC539 | 0xC53A | 0xC541 | 0xC548 | 0xC54F)
}

enum Reply {
    Ok(Vec<u8>),
    Err,
    None,
}

struct Hidpp {
    short: Option<HidDev>,
    long: Option<HidDev>,
}

impl Hidpp {
    fn open(short: Option<&HidColl>, long: Option<&HidColl>) -> Option<Self> {
        let s = short.and_then(HidDev::open);
        let l = long.and_then(HidDev::open);
        (s.is_some() || l.is_some()).then_some(Self { short: s, long: l })
    }

    fn request(&self, idx: u8, b2: u8, b3: u8, params: &[u8], timeout_ms: u64) -> Reply {
        let use_long = self.long.is_some();
        let Some(dev) = (if use_long { self.long.as_ref() } else { self.short.as_ref() }) else {
            return Reply::None;
        };
        let mut msg = vec![0u8; if use_long { 20 } else { 7 }];
        msg[0] = if use_long { 0x11 } else { 0x10 };
        msg[1] = idx;
        msg[2] = b2;
        msg[3] = b3;
        for (i, v) in params.iter().enumerate().take(msg.len() - 4) {
            msg[4 + i] = *v;
        }
        if !dev.write(&msg, 400) {
            return Reply::None;
        }
        let end = Deadline::in_ms(timeout_ms);
        while !end.passed() {
            for d in [self.long.as_ref(), self.short.as_ref()].into_iter().flatten() {
                let Some(r) = d.read(12) else { continue };
                if r.len() < 6 || (r[0] != 0x10 && r[0] != 0x11) || r[1] != idx {
                    continue;
                }
                if r[2] == b2 && r[3] == b3 {
                    return Reply::Ok(r[4..].to_vec());
                }
                if (r[2] == 0xFF || r[2] == 0x8F) && r[3] == b2 && r[4] == b3 {
                    return Reply::Err;
                }
            }
        }
        Reply::None
    }

    fn call(&self, idx: u8, feature: u8, func: u8, params: &[u8], timeout_ms: u64) -> Option<Vec<u8>> {
        match self.request(idx, feature, (func << 4) | sw_id(), params, timeout_ms) {
            Reply::Ok(p) => Some(p),
            _ => None,
        }
    }

    fn feature_index(&self, idx: u8, id: u16, timeout_ms: u64) -> u8 {
        self.call(idx, 0x00, 0, &[(id >> 8) as u8, id as u8], timeout_ms)
            .and_then(|p| p.first().copied())
            .unwrap_or(0)
    }
}

fn li_ion_percent(mv: i32) -> i32 {
    interpolate(mv, &[4186, 4067, 3989, 3922, 3859, 3811, 3778, 3751, 3717, 3671, 3646, 3579, 3500], &[100, 90, 80, 70, 60, 50, 40, 30, 20, 10, 5, 2, 0])
}

fn headset_percent(mv: i32) -> i32 {
    interpolate(mv, &[4100, 3850, 3780, 3730, 3650, 3300], &[100, 60, 40, 20, 10, 0])
}

/// Fills battery fields from whichever battery feature the device has.
fn read_battery20(h: &Hidpp, idx: u8, pid: u16) -> Option<(i32, bool, bool)> {
    let t = 350; // a sleeping device must not hold the poll for seconds
    let f = h.feature_index(idx, 0x1004, t);
    if f != 0 {
        if let Some(p) = h.call(idx, f, 1, &[], t) {
            if p.len() >= 3 {
                let (soc, level, st) = (p[0] as i32, p[1], p[2]);
                let pct = if (1..=100).contains(&soc) {
                    soc
                } else if level & 8 != 0 {
                    100
                } else if level & 4 != 0 {
                    60
                } else if level & 2 != 0 {
                    20
                } else if level & 1 != 0 {
                    5
                } else {
                    -1
                };
                return Some((pct, (1..=3).contains(&st), st == 3));
            }
        }
    }
    let f = h.feature_index(idx, 0x1000, t);
    if f != 0 {
        if let Some(p) = h.call(idx, f, 0, &[], t) {
            if p.len() >= 3 {
                let st = p[2];
                let pct = if p[0] <= 100 { p[0] as i32 } else { -1 };
                return Some((pct, (1..=4).contains(&st), st == 3));
            }
        }
    }
    let f = h.feature_index(idx, 0x1001, t);
    if f != 0 {
        if let Some(p) = h.call(idx, f, 0, &[], t) {
            if p.len() >= 3 {
                let mv = ((p[0] as i32) << 8) | p[1] as i32;
                if mv > 0 {
                    return Some((li_ion_percent(mv), p[2] & 0x80 != 0, false));
                }
            }
        }
    }
    let f = h.feature_index(idx, 0x1F20, t);
    if f != 0 {
        if let Some(p) = h.call(idx, f, 0, &[], t) {
            if p.len() >= 3 {
                let mv = ((p[0] as i32) << 8) | p[1] as i32;
                if mv > 0 {
                    return Some((headset_percent(mv), p[2] == 0x03, false));
                }
            }
        }
    }
    let _ = pid;
    None
}

/// HID++ 1.0 register 0x0D: [reg, level/flags, charging, ...].
fn read_battery10(h: &Hidpp, idx: u8) -> Option<(i32, bool, bool)> {
    match h.request(idx, 0x83, 0x0D, &[], 250) {
        Reply::Ok(p) if p.len() >= 2 => {
            let level = p[1] as i32;
            let pct = if level > 0 && level <= 100 { level } else { -1 };
            Some((pct, p.get(2).is_some_and(|v| v & 0x01 != 0), level == 100))
        }
        _ => None,
    }
}

/// Wireless product id and device kind from receiver register 0xB5, sub-register 0x20 + n - 1.
fn pairing(h: &Hidpp, n: u8, bolt: bool) -> Option<(u16, u8)> {
    let sub = if bolt { 0x50 + n } else { 0x20 + n - 1 };
    match h.request(0xFF, 0x83, 0xB5, &[sub], 350) {
        Reply::Ok(p) if p.len() >= 8 && p[0] == sub => {
            let wpid = if bolt { ((p[3] as u16) << 8) | p[4] as u16 } else { ((p[3] as u16) << 8) | p[4] as u16 };
            ((wpid != 0 && wpid != 0xFFFF) && p[7] != 0).then_some((wpid, p[7] & 0x0F))
        }
        _ => None,
    }
}

fn kind_from_type(t: u8) -> DeviceKind {
    match t {
        0x00 | 0x02 => DeviceKind::Keyboard,
        0x03..=0x05 => DeviceKind::Mouse,
        0x08 => DeviceKind::Headset,
        0x0B | 0x0C => DeviceKind::Gamepad,
        _ => DeviceKind::Other,
    }
}

fn push(ctx: &mut Collector, key: String, name: String, kind: DeviceKind, pid: u16, idx: u8, reading: (i32, bool, bool), asleep: bool, connection: Connection) {
    let mut d = DeviceView::new(&key, &name, kind, connection);
    d.percent = reading.0;
    d.charging = reading.1;
    d.full = reading.2;
    d.asleep = asleep;
    d.detail = format!("HID++ device {idx}, PID {}", hex4(pid));
    ctx.add(d, Some((0x046D, pid)));
}

pub fn poll(ctx: &mut Collector, colls: &[HidColl]) {
    let mut groups: Vec<(u16, u16, Vec<&HidColl>)> = Vec::new();
    for c in colls.iter().filter(|c| c.vid == 0x046D && c.usage_page == 0xFF00) {
        if let Some(g) = groups.iter_mut().find(|g| g.0 == c.vid && g.1 == c.pid) {
            g.2.push(c);
        } else {
            groups.push((c.vid, c.pid, vec![c]));
        }
    }
    for (vid, pid, cs) in groups {
        let short = cs.iter().find(|c| c.usage_id == 0x01).copied();
        let long = cs.iter().find(|c| c.usage_id == 0x02).copied();
        let Some(h) = Hidpp::open(short, long) else { continue };
        let receiver = is_receiver(pid);
        let bolt = pid == 0xC548;
        let indices: Vec<u8> = if receiver { (1..=6).collect() } else { vec![0] };
        let mut found = false;
        for idx in indices {
            let reading = read_battery20(&h, idx, pid).or_else(|| read_battery10(&h, idx));
            let Some(reading) = reading else { continue };
            found = true;
            let (kind, name) = if receiver {
                let (wpid, ty) = pairing(&h, idx, bolt).unwrap_or((0, 0));
                let kind = kind_from_type(ty);
                let name = if wpid != 0 { format!("Logitech {} ({:04X})", kind.label(), wpid) } else { format!("Logitech {} #{}", kind.label(), idx) };
                (kind, name)
            } else {
                let mut name = crate::util::hid_string(&cs[0].path, false);
                if name.is_empty() {
                    name = format!("Logitech device {}", hex4(pid));
                }
                (DeviceKind::Other, name)
            };
            let con = if receiver { Connection::Dongle24 } else { Connection::Hid };
            let key = format!("logi:{vid:04x}:{pid:04x}:{idx}");
            push(ctx, key, name, kind, pid, idx, reading, false, con);
        }
        if !found && !receiver {
            // A paired device that is asleep still has a name; show it dimmed with its last level.
            let name = crate::util::hid_string(&cs[0].path, false);
            if !name.is_empty() {
                let mut d = DeviceView::new(&format!("logi:{vid:04x}:{pid:04x}:0"), &name, DeviceKind::Other, Connection::Hid);
                d.percent = -1;
                d.asleep = true;
                d.detail = "asleep".into();
                ctx.add(d, Some((vid, pid)));
            }
        }
    }
}
