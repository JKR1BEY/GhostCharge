//! Left-click flyout: a native owner-drawn popup menu. Instant dismissal on outside click / Esc,
//! no animation, no hidden overlay windows. Ultra-compact: version header + device rows only.
use std::cell::Cell;
use std::cell::RefCell;
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetMonitorInfoW, MonitorFromPoint, Rectangle, SelectObject, SetBkMode, SetTextColor, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_NORMAL, HFONT, MONITOR_DEFAULTTONEAREST, MONITORINFO, OUT_TT_PRECIS, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODT_MENU, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, InsertMenuItemW, PostMessageW, SetForegroundWindow, TrackPopupMenuEx, MENU_ITEM_MASK, MENU_ITEM_STATE, MFS_DISABLED, MFT_OWNERDRAW, MIIM_DATA, MIIM_ID, MIIM_STATE, MIIM_TYPE, MENUITEMINFOW, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_TOPALIGN, WM_NULL,
};

use crate::devices::DeviceView;
use crate::tray::Tray;
use crate::util::wide;

const ROW_H: f32 = 40.0;
const HEADER_H: f32 = 28.0;
const STATUS_H: f32 = 38.0;
const LOG_BTN_H: f32 = 30.0;
const MENU_W: f32 = 320.0;
const HEADER_DATA: usize = usize::MAX - 1;
const STATUS_DATA: usize = usize::MAX - 2;
const OPEN_LOG_DATA: usize = usize::MAX - 3;

thread_local! {
    static ROWS: RefCell<Vec<DeviceView>> = const { RefCell::new(Vec::new()) };
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
}

pub static REFRESH_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn take_refresh_requested() -> bool {
    REFRESH_REQUESTED.swap(false, Ordering::SeqCst)
}

fn open_debug_log() {
    let path = std::env::temp_dir().join("ghostcharge_debug.log");
    if !path.exists() {
        let _ = fs::write(&path, "");
    }
    let _ = Command::new("notepad.exe").arg(&path).spawn();
}

fn scaled(v: f32) -> u32 {
    (v * SCALE.get()).round().max(1.0) as u32
}

pub fn measure(lparam: isize) {
    unsafe {
        let m = &mut *(lparam as *mut MEASUREITEMSTRUCT);
        if m.CtlType != ODT_MENU {
            return;
        }
        m.itemWidth = scaled(MENU_W);
        m.itemHeight = match m.itemData {
            HEADER_DATA => scaled(HEADER_H),
            STATUS_DATA => scaled(STATUS_H),
            OPEN_LOG_DATA => scaled(LOG_BTN_H),
            _ => scaled(ROW_H),
        };
    }
}

pub fn draw(lparam: isize, low_pct: i32) {
    unsafe {
        let d = &*(lparam as *mut DRAWITEMSTRUCT);
        if d.CtlType != ODT_MENU || d.hDC.is_invalid() {
            return;
        }
        let hdc = d.hDC;
        let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
        let bg = CreateSolidBrush(if selected { COLORREF(0x003A_3A3A) } else { COLORREF(0x0021_2121) });
        let _ = FillRect(hdc, &d.rcItem, bg);
        let _ = DeleteObject(bg.into());
        let _ = SetBkMode(hdc, TRANSPARENT);
        let s = SCALE.get();

        if d.itemData == HEADER_DATA {
            let font = font(11, true);
            let old = SelectObject(hdc, font.into());
            let _ = SetTextColor(hdc, COLORREF(0x00B5_B5B5));
            let mut r = d.rcItem;
            r.left += (12.0 * s) as i32;
            let mut text = wide(concat!("GhostCharge v", env!("CARGO_PKG_VERSION")));
            let _ = DrawTextW(hdc, &mut text, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            // Refresh glyph on the right acts as a crisp manual refresh button.
            let _ = SetTextColor(hdc, COLORREF(0x00D8_D8D8));
            let mut rr = d.rcItem;
            rr.right -= (12.0 * s) as i32;
            let mut glyph = wide("↻");
            let _ = DrawTextW(hdc, &mut glyph, &mut rr, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
            return;
        }

        if d.itemData == OPEN_LOG_DATA {
            let font = font(11, false);
            let old = SelectObject(hdc, font.into());
            let _ = SetTextColor(hdc, COLORREF(0x009A_9A9A));
            let mut r = d.rcItem;
            r.left += (12.0 * s) as i32;
            let mut text = wide("Open debug log");
            let _ = DrawTextW(hdc, &mut text, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
            return;
        }

        if d.itemData == STATUS_DATA {
            let font = font(12, false);
            let old = SelectObject(hdc, font.into());
            let _ = SetTextColor(hdc, COLORREF(0x0095_9595));
            let mut r = d.rcItem;
            r.left += (12.0 * s) as i32;
            let mut text = wide("No wireless devices detected");
            let _ = DrawTextW(hdc, &mut text, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            let hint = crate::devices::razer_hint();
            if !hint.is_empty() && hint != "Razer HID: none" {
                let _ = SetTextColor(hdc, COLORREF(0x0070_7070));
                let mut r2 = d.rcItem;
                r2.left += (12.0 * s) as i32;
                r2.top += (16.0 * s) as i32;
                let mut h = wide(&format!("Razer HID: {hint}"));
                let _ = DrawTextW(hdc, &mut h, &mut r2, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            }
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
            return;
        }

        let Some(dev) = ROWS.with(|r| r.borrow().get(d.itemData).cloned()) else { return };
        let bx = d.rcItem.left + (12.0 * s) as i32;
        let by = d.rcItem.top + ((d.rcItem.bottom - d.rcItem.top) - (14.0 * s) as i32) / 2;
        let bw = (30.0 * s) as i32;
        let bh = (14.0 * s) as i32;

        let old_pen = SelectObject(hdc, CreatePen(PS_SOLID, 1, COLORREF(0x0090_9090)).into());
        let old_brush = SelectObject(hdc, CreateSolidBrush(COLORREF(0x0017_1717)).into());
        let _ = Rectangle(hdc, bx, by, bx + bw, by + bh);
        let _ = DeleteObject(SelectObject(hdc, old_brush));
        let _ = DeleteObject(SelectObject(hdc, old_pen));

        if dev.percent > 0 && !dev.dimmed() {
            let fill_w = ((bw - 4) * dev.percent.clamp(0, 100) / 100).max(2);
            let color = if dev.is_low(low_pct) {
                COLORREF(0x0000_5CE1)
            } else if dev.charging {
                COLORREF(0x0000_E060)
            } else {
                COLORREF(0x00D0_D0D0)
            };
            let fill_brush = CreateSolidBrush(color);
            let r = RECT { left: bx + 2, top: by + 2, right: bx + 2 + fill_w, bottom: by + bh - 2 };
            let _ = FillRect(hdc, &r, fill_brush);
            let _ = DeleteObject(fill_brush.into());
        }

        let name_font = font((12.0 * s) as i32, true);
        let old_font = SelectObject(hdc, name_font.into());
        let _ = SetTextColor(hdc, if dev.dimmed() { COLORREF(0x0080_8080) } else { COLORREF(0x00F0_F0F0) });
        let mut name_rect = RECT {
            left: bx + (40.0 * s) as i32,
            top: d.rcItem.top,
            right: d.rcItem.right - (84.0 * s) as i32,
            bottom: d.rcItem.bottom,
        };
        let label = format!("{} · {}", dev.name, dev.connection.label());
        let mut label_wide = wide(&label);
        let _ = DrawTextW(hdc, &mut label_wide, &mut name_rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        let _ = SetTextColor(hdc, if dev.is_low(low_pct) { COLORREF(0x0000_5CE1) } else if dev.charging { COLORREF(0x0000_E060) } else { COLORREF(0x00F0_F0F0) });
        let mut status_rect = RECT {
            left: d.rcItem.right - (84.0 * s) as i32,
            top: d.rcItem.top,
            right: d.rcItem.right - (12.0 * s) as i32,
            bottom: d.rcItem.bottom,
        };
        let mut status = dev.status();
        if dev.charging {
            status.push_str(" +");
        }
        let mut status_wide = wide(&status);
        let _ = DrawTextW(hdc, &mut status_wide, &mut status_rect, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(name_font.into());
    }
}

fn font(height: i32, bold: bool) -> HFONT {
    unsafe {
        CreateFontW(-height, 0, 0, 0, if bold { 700 } else { FW_NORMAL.0 as i32 }, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY, 0, w!("Segoe UI"))
    }
}

/// Anchors the menu directly above the tray icon, on the monitor where the user clicked.
fn place(tray: &Tray, height: u32) -> (i32, i32) {
    let mut cursor = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cursor) };
    let anchor = tray.rect().unwrap_or(RECT { left: cursor.x, top: cursor.y, right: cursor.x, bottom: cursor.y });
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut mi) };
    let work = mi.rcWork;

    let w = scaled(MENU_W) as i32;
    let h = height as i32;
    let icon_center = (anchor.left + anchor.right) / 2;
    let mut x = icon_center - w / 2;
    let mut y = anchor.top - h - (8.0 * SCALE.get()) as i32;
    if y < work.top {
        y = anchor.bottom + (8.0 * SCALE.get()) as i32;
    }
    if work.right - work.left < w {
        x = work.left;
    } else {
        x = x.clamp(work.left + 2, work.right - w - 2);
    }
    if work.bottom - work.top < h {
        y = work.top;
    } else {
        y = y.clamp(work.top + 2, work.bottom - h - 2);
    }
    (x, y)
}

fn owner_item(id: u32, data: usize, disabled: bool) -> MENUITEMINFOW {
    MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_ID | MIIM_TYPE | MIIM_DATA | if disabled { MIIM_STATE } else { MENU_ITEM_MASK(0) },
        fType: MFT_OWNERDRAW,
        fState: if disabled { MFS_DISABLED } else { MENU_ITEM_STATE(0) },
        wID: id,
        dwItemData: data,
        ..Default::default()
    }
}

/// Shows the compact flyout. There is deliberately no footer / options line.
pub fn show(hwnd: HWND, tray: &Tray, devices: &[DeviceView], low_pct: i32) {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    SCALE.set(dpi as f32 / 96.0);
    ROWS.with(|r| *r.borrow_mut() = devices.to_vec());
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        let header = owner_item(1998, HEADER_DATA, false);
        let _ = InsertMenuItemW(menu, 0, true, &header);

        let body_height = if devices.is_empty() {
            let status = owner_item(1997, STATUS_DATA, true);
            let _ = InsertMenuItemW(menu, 1, true, &status);
            let log_btn = owner_item(1996, OPEN_LOG_DATA, false);
            let _ = InsertMenuItemW(menu, 2, true, &log_btn);
            scaled(STATUS_H) + scaled(LOG_BTN_H)
        } else {
            for (i, _) in devices.iter().enumerate() {
                let item = owner_item(2000 + i as u32, i, false);
                let _ = InsertMenuItemW(menu, 1 + i as u32, true, &item);
            }
            scaled(ROW_H) * devices.len() as u32
        };

        let height = scaled(HEADER_H) + body_height;
        let (x, y) = place(tray, height);
        let _ = low_pct; // consumed during WM_DRAWITEM
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenuEx(menu, (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY).0, x, y, hwnd, None);
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
        match picked.0 as u32 {
            1998 => REFRESH_REQUESTED.store(true, Ordering::SeqCst),
            1996 => open_debug_log(),
            _ => {}
        }
    }
}
