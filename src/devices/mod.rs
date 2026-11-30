//! Device model, poll orchestration and the background monitor thread.
pub mod bluetooth;
pub mod hid;
pub mod logitech;
pub mod razer;
pub mod xinput;

pub fn razer_hint() -> String {
    razer::last_hint()
}

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_DEVICES_UPDATED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Mouse,
    Keyboard,
    Headset,
    Earbuds,
    Gamepad,
    Phone,
    Other,
}

impl DeviceKind {
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Mouse => "Mouse",
            DeviceKind::Keyboard => "Keyboard",
            DeviceKind::Headset => "Headset",
            DeviceKind::Earbuds => "Earbuds",
            DeviceKind::Gamepad => "Controller",
            DeviceKind::Phone => "Phone",
            DeviceKind::Other => "Device",
        }
    }

}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Bluetooth,
    Dongle24,
    Usb,
    Hid,
    XboxWireless,
}

impl Connection {
    pub fn label(self) -> &'static str {
        match self {
            Connection::Bluetooth => "BT",
            Connection::Dongle24 => "2.4G",
            Connection::Usb => "USB",
            Connection::Hid => "HID",
            Connection::XboxWireless => "XBOX",
        }
    }
}

/// One row in the popup. Everything needed for the UI is computed once per poll.
#[derive(Clone, Debug)]
pub struct DeviceView {
    pub key: String,
    pub name: String,
    pub percent: i32,
    pub charging: bool,
    pub full: bool,
    pub asleep: bool,
    pub connected: bool,
    pub kind: DeviceKind,
    pub connection: Connection,
    pub detail: String,
}

impl DeviceView {
    pub fn new(key: &str, name: &str, kind: DeviceKind, connection: Connection) -> Self {
        Self {
            key: key.to_string(),
            name: name.to_string(),
            percent: -1,
            charging: false,
            full: false,
            asleep: false,
            connected: true,
            kind,
            connection,
            detail: String::new(),
        }
    }

    pub fn is_low(&self, threshold: i32) -> bool {
        self.connected && (0..=threshold).contains(&self.percent) && !self.charging
    }

    pub fn status(&self) -> String {
        if !self.connected {
            return if self.percent >= 0 { format!("off · {}%", self.percent) } else { "off".into() };
        }
        let mut s = if self.percent >= 0 {
            format!("{}%", self.percent)
        } else {
            "?".into()
        };
        if self.full {
            s.push_str(" full");
        } else if self.charging {
            s.push_str(" charging");
        }
        if self.asleep {
            s.push_str(" asleep");
        }
        s
    }

    pub fn dimmed(&self) -> bool {
        !self.connected || self.asleep
    }
}

/// Parameters shared by the individual drivers during one poll.
pub struct Collector {
    pub out: Vec<DeviceView>,
    claimed: HashSet<(u16, u16)>,
}

impl Collector {
    fn new() -> Self {
        Self { out: Vec::new(), claimed: HashSet::new() }
    }

    pub fn claim(&mut self, vid: u16, pid: u16) {
        self.claimed.insert((vid, pid));
    }

    pub fn is_claimed(&self, vid: u16, pid: u16) -> bool {
        self.claimed.contains(&(vid, pid))
    }

    pub fn add(&mut self, d: DeviceView, hw: Option<(u16, u16)>) {
        if let Some(id) = hw {
            self.claim(id.0, id.1);
        }
        self.out.push(d);
    }
}

/// One full device scan. Drivers are ordered by specificity; each claims the hardware ids it
/// handled so the generic readers do not report the same device twice.
pub fn collect() -> Vec<DeviceView> {
    let colls = hid::enumerate();
    let mut ctx = Collector::new();
    razer::poll(&mut ctx, &colls);
    logitech::poll(&mut ctx, &colls);
    bluetooth::poll(&mut ctx, &colls);
    hid::poll(&mut ctx, &colls);
    xinput::poll(&mut ctx);

    let mut seen = HashSet::new();
    ctx.out.retain(|d| seen.insert(d.key.clone()));
    ctx.out.sort_by(|a, b| {
        let rank = |v: &DeviceView| match v.kind {
            DeviceKind::Mouse => 0,
            DeviceKind::Keyboard => 1,
            DeviceKind::Headset | DeviceKind::Earbuds => 2,
            DeviceKind::Gamepad => 3,
            DeviceKind::Phone => 4,
            DeviceKind::Other => 5,
        };
        (rank(a), &a.name).cmp(&(rank(b), &b.name))
    });
    ctx.out
}

pub struct SharedState {
    pub devices: Vec<DeviceView>,
    pub last_poll: Instant,
    pub signature: u64,
}

pub struct Monitor {
    pub state: Arc<Mutex<SharedState>>,
    wake: Arc<Condvar>,
    force: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
}

impl Monitor {
    /// Starts the polling worker. `hwnd_bits` is the tray window handle as a usize so the handle
    /// never has to cross a thread boundary as a Win32 type.
    pub fn start(hwnd_bits: usize, interval: Arc<AtomicU32>) -> Self {
        let state = Arc::new(Mutex::new(SharedState { devices: Vec::new(), last_poll: Instant::now(), signature: 0 }));
        let wake = Arc::new(Condvar::new());
        let force = Arc::new(AtomicBool::new(true));
        let running = Arc::new(AtomicBool::new(true));
        let (s, w, f, r) = (state.clone(), wake.clone(), force.clone(), running.clone());
        std::thread::Builder::new()
            .name("ghostcharge-poll".into())
            .spawn(move || worker(hwnd_bits, interval, s, w, f, r))
            .expect("failed to start poll thread");
        Self { state, wake, force, running }
    }

    pub fn refresh(&self) {
        self.force.store(true, Ordering::SeqCst);
        self.wake.notify_all();
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.wake.notify_all();
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn signature() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    hid::interface_paths().hash(&mut h);
    bluetooth::connection_signature().hash(&mut h);
    h.finish()
}

fn worker(hwnd_bits: usize, interval: Arc<AtomicU32>, state: Arc<Mutex<SharedState>>, wake: Arc<Condvar>, force: Arc<AtomicBool>, running: Arc<AtomicBool>) {
    // Windows Gaming Input / SetupAPI like to warm up; do the first scan immediately and then
    // settle into a cheap signature check every two seconds.
    let mut last_seen: HashMap<String, (DeviceView, Instant)> = HashMap::new();
    let mut next_sig_check = Instant::now();
    while running.load(Ordering::SeqCst) {
        let secs = interval.load(Ordering::SeqCst).max(5);
        let due = {
            let s = state.lock().unwrap();
            s.last_poll + Duration::from_secs(secs as u64)
        };
        let now = Instant::now();
        let wait = if force.load(Ordering::SeqCst) || now >= due {
            Duration::ZERO
        } else {
            next_sig_check.saturating_duration_since(now).min(due.saturating_duration_since(now))
        };
        if wait != Duration::ZERO {
            let (guard, _) = wake.wait_timeout(state.lock().unwrap(), wait).unwrap();
            drop(guard);
            if !running.load(Ordering::SeqCst) {
                break;
            }
        }

        let sig = signature();
        let changed = {
            let s = state.lock().unwrap();
            sig != s.signature
        };
        if !force.load(Ordering::SeqCst) && !changed && Instant::now() < due {
            next_sig_check = Instant::now() + Duration::from_secs(2);
            continue;
        }
        force.store(false, Ordering::SeqCst);

        let fresh = collect();
        // Keep the last known level of a device that just went to sleep or disconnected, dimmed,
        // instead of making the row vanish. Old entries age out after a day.
        let shown = fresh;
        let now = Instant::now();
        for d in &shown {
            last_seen.insert(d.key.clone(), (d.clone(), now));
        }
        let mut merged = shown.clone();
        for (key, (old, at)) in &last_seen {
            if now.duration_since(*at) > Duration::from_secs(86_400) {
                continue;
            }
            if !shown.iter().any(|d| &d.key == key) {
                let mut dim = old.clone();
                dim.connected = false;
                dim.asleep = true;
                merged.push(dim);
            }
        }
        merged.sort_by(|a, b| a.name.cmp(&b.name));

        {
            let mut s = state.lock().unwrap();
            s.devices = merged;
            s.last_poll = Instant::now();
            s.signature = sig;
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_bits as *mut core::ffi::c_void)), WM_DEVICES_UPDATED, WPARAM(0), LPARAM(0));
        }
        next_sig_check = Instant::now() + Duration::from_secs(2);
    }
}
