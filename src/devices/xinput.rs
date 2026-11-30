//! Xbox controllers via XInput. XInput reports coarse levels (empty / low / medium / full), which
//! is enough to show a controller or a headset plugged into one.
use windows::Win32::UI::Input::XboxController::{
    BATTERY_DEVTYPE_GAMEPAD, BATTERY_DEVTYPE_HEADSET, BATTERY_LEVEL_EMPTY, BATTERY_LEVEL_LOW, BATTERY_LEVEL_MEDIUM, BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_UNKNOWN, BATTERY_TYPE_WIRED, XINPUT_BATTERY_INFORMATION, XINPUT_STATE, XInputGetBatteryInformation, XInputGetState,
};

use super::{Collector, Connection, DeviceKind, DeviceView};

fn query(user: u32, ty: windows::Win32::UI::Input::XboxController::BATTERY_DEVTYPE) -> Option<XINPUT_BATTERY_INFORMATION> {
    let mut bi = XINPUT_BATTERY_INFORMATION::default();
    let ok = unsafe { XInputGetBatteryInformation(user, ty, &mut bi) } == 0;
    (ok && !matches!(bi.BatteryType, BATTERY_TYPE_DISCONNECTED | BATTERY_TYPE_WIRED | BATTERY_TYPE_UNKNOWN)).then_some(bi)
}

pub fn poll(ctx: &mut Collector) {
    for user in 0..4u32 {
        let mut state = XINPUT_STATE::default();
        if unsafe { XInputGetState(user, &mut state) } != 0 {
            continue;
        }
        let pad = query(user, BATTERY_DEVTYPE_GAMEPAD);
        for (ty, name, kind) in [
            (BATTERY_DEVTYPE_GAMEPAD, format!("Xbox controller {}", user + 1), DeviceKind::Gamepad),
            (BATTERY_DEVTYPE_HEADSET, "Xbox headset".to_string(), DeviceKind::Headset),
        ] {
            let bi = if ty == BATTERY_DEVTYPE_GAMEPAD { pad.clone() } else { query(user, ty) };
            let Some(bi) = bi else { continue };
            let (pct, text) = if bi.BatteryLevel == BATTERY_LEVEL_EMPTY {
                (5, "empty")
            } else if bi.BatteryLevel == BATTERY_LEVEL_LOW {
                (25, "low")
            } else if bi.BatteryLevel == BATTERY_LEVEL_MEDIUM {
                (60, "medium")
            } else {
                (100, "full")
            };
            let ty_id = ty.0;
            let mut d = DeviceView::new(&format!("xinput:{user}:{ty_id}"), &name, kind, Connection::XboxWireless);
            d.percent = pct;
            d.detail = text.into();
            ctx.add(d, None);
        }
    }
}
