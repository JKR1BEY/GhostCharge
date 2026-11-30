//! Left-click flyout: a native popup menu with owner-drawn rows. A native menu gives instant
//! dismissal on outside click / Esc (no animation, no hook, no hidden windows) while still letting
//! us draw dark, compact battery rows.
use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetMonitorInfoW, MonitorFromRect, Rectangle, SelectObject, SetBkMode, SetTextColor, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_NORMAL, HFONT, MONITOR_DEFAULTTONEAREST, MONITORINFO, OUT_TT_PRECIS, PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODT_MENU, ODS_SELECTED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, InsertMenuItemW, PostMessageW, SetForegroundWindow, TrackPopupMenuEx, MENU_ITEM_MASK, MENU_ITEM_STATE, MFS_DISABLED, MFT_OWNERDRAW, MIIM_DATA, MIIM_ID, MIIM_STATE, MIIM_TYPE, MENUITEMINFOW, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_TOPALIGN, WM_NULL,
};

use crate::devices::DeviceView;
use crate::tray::Tray;
use crate::util::wide;

const ROW_H: u32 = 54;
const HEADER_H: u32 = 26;
const STATUS_H: u32 = 42;
const FOOTER_H: u32 = 26;
const MENU_W: u32 = 336;
const FOOTER_DATA: usize = usize::MAX;
const HEADER_DATA: usize = usize::MAX - 1;
const STATUS_DATA: usize = usize::MAX - 2;

thread_local! {
    static ROWS: RefCell<Vec<DeviceView>> = const { RefCell::new(Vec::new()) };
}

pub fn measure(lparam: isize) {
    unsafe {
        let m = &mut *(lparam as *mut MEASUREITEMSTRUCT);
        if m.CtlType != ODT_MENU {
            return;
        }
        m.itemWidth = MENU_W;
        m.itemHeight = match m.itemData {
            FOOTER_DATA => FOOTER_H,
            HEADER_DATA => HEADER_H,
            STATUS_DATA => STATUS_H,
            _ => ROW_H,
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

        // The "Devices" section is always present, even when nothing is detected.
        if d.itemData == HEADER_DATA {
            let font = font(11, true);
            let old = SelectObject(hdc, font.into());
            let _ = SetTextColor(hdc, COLORREF(0x00B5_B5B5));
            let mut r = d.rcItem;
            r.left += 12;
            let mut text = wide(concat!("GhostCharge v", env!("CARGO_PKG_VERSION"), "  ·  DEVICES"));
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
            r.left += 12;
            let mut text = wide("No wireless devices detected");
            let _ = DrawTextW(hdc, &mut text, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
            return;
        }

        if d.itemData == FOOTER_DATA {
            let font = font(11, false);
            let old = SelectObject(hdc, font.into());
            let _ = SetTextColor(hdc, COLORREF(0x0090_9090));
            let mut r = d.rcItem;
            r.left += 12;
            let mut text = wide("Right-click the tray icon for options");
            let _ = DrawTextW(hdc, &mut text, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
            let _ = SelectObject(hdc, old);
            let _ = DeleteObject(font.into());
            return;
        }

        let device = ROWS.with(|r| r.borrow().get(d.itemData).cloned());
        let Some(dev) = device else { return };
        let old_pen = SelectObject(hdc, CreatePen(PS_SOLID, 1, COLORREF(0x0090_9090)).into());
        let old_brush = SelectObject(hdc, CreateSolidBrush(COLORREF(0x0017_1717)).into());
        let bx = d.rcItem.left + 12;
        let by = d.rcItem.top + 12;
        let _ = Rectangle(hdc, bx, by, bx + 30, by + 14);
        let _ = DeleteObject(SelectObject(hdc, old_brush));
        let _ = DeleteObject(SelectObject(hdc, old_pen));
        if dev.percent > 0 && !dev.dimmed() {
            let w = (26 * dev.percent.clamp(0, 100) / 100).max(2);
            let color = if dev.is_low(low_pct) {
                COLORREF(0x0000_5CE1)
            } else if dev.charging {
                COLORREF(0x0000_E060)
            } else {
                COLORREF(0x00D0_D0D0)
            };
            let fill = CreateSolidBrush(color);
            let r = RECT { left: bx + 2, top: by + 2, right: bx + 2 + w, bottom: by + 12 };
            let _ = FillRect(hdc, &r, fill);
            let _ = DeleteObject(fill.into());
        }

        let bold = font(14, true);
        let small = font(11, false);
        let old_font = SelectObject(hdc, bold.into());
        let dim = dev.dimmed();
        let _ = SetTextColor(hdc, if dim { COLORREF(0x0080_8080) } else { COLORREF(0x00F0_F0F0) });
        let mut r = RECT { left: bx + 40, top: d.rcItem.top + 5, right: d.rcItem.right - 90, bottom: d.rcItem.top + 26 };
        let mut name = wide(&dev.name);
        let _ = DrawTextW(hdc, &mut name, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

        let _ = SetTextColor(hdc, if dev.is_low(low_pct) { COLORREF(0x0000_5CE1) } else if dev.charging { COLORREF(0x0000_E060) } else { COLORREF(0x00F0_F0F0) });
        let mut sr = RECT { left: d.rcItem.right - 90, top: d.rcItem.top + 5, right: d.rcItem.right - 12, bottom: d.rcItem.top + 26 };
        let mut status = dev.status();
        if dev.charging {
            status.push_str(" +");
        }
        let mut s = wide(&status);
        let _ = DrawTextW(hdc, &mut s, &mut sr, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);

        let _ = SelectObject(hdc, small.into());
        let _ = SetTextColor(hdc, COLORREF(0x009A_9A9A));
        let mut r2 = RECT { left: bx + 40, top: d.rcItem.top + 27, right: d.rcItem.right - 12, bottom: d.rcItem.top + 48 };
        let mut detail = format!("{} · {}", dev.kind.label(), dev.connection.label());
        if !dev.detail.is_empty() {
            detail.push_str(" · ");
            detail.push_str(&dev.detail);
        }
        let mut t = wide(&detail);
        let _ = DrawTextW(hdc, &mut t, &mut r2, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(bold.into());
        let _ = DeleteObject(small.into());
    }
}

fn font(height: i32, bold: bool) -> HFONT {
    unsafe {
        CreateFontW(-height, 0, 0, 0, if bold { 700 } else { FW_NORMAL.0 as i32 }, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY, 0, w!("Segoe UI"))
    }
}

fn place(hwnd: HWND, tray: &Tray, height: u32) -> (i32, i32) {
    let rect = tray.rect().unwrap_or_else(|| {
        let mut p = windows::Win32::Foundation::POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        RECT { left: p.x, top: p.y, right: p.x, bottom: p.y }
    });
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(monitor, &mut mi) };
    let work = mi.rcWork;
    let w = MENU_W as i32;
    let h = height as i32;
    let mut x = rect.left - w + 16;
    let mut y = rect.top - h - 6;
    if y < work.top {
        y = rect.bottom + 6;
    }
    x = x.clamp(work.left + 2, work.right - w - 2);
    y = y.clamp(work.top + 2, work.bottom - h - 2);
    let _ = hwnd;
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

/// Shows the flyout. Returns true if the footer was chosen (open the context menu).
/// The Devices section is always present: an empty state replaces the rows when nothing is found.
pub fn show(hwnd: HWND, tray: &Tray, devices: &[DeviceView], _low_pct: i32) -> bool {
    ROWS.with(|r| *r.borrow_mut() = devices.to_vec());
    unsafe {
        let menu = CreatePopupMenu().unwrap_or_default();
        let mut pos = 0u32;
        let header = owner_item(1998, HEADER_DATA, true);
        let _ = InsertMenuItemW(menu, pos, true, &header);
        pos += 1;

        let body_height = if devices.is_empty() {
            let status = owner_item(1997, STATUS_DATA, true);
            let _ = InsertMenuItemW(menu, pos, true, &status);
            STATUS_H
        } else {
            for i in 0..devices.len() {
                let item = owner_item(2000 + i as u32, i, false);
                let _ = InsertMenuItemW(menu, pos, true, &item);
                pos += 1;
            }
            devices.len() as u32 * ROW_H
        };

        let footer = owner_item(1999, FOOTER_DATA, false);
        let _ = InsertMenuItemW(menu, pos, true, &footer);

        let height = HEADER_H + body_height + FOOTER_H;
        let (x, y) = place(hwnd, tray, height);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenuEx(menu, (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY).0, x, y, hwnd, None);
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(Some(hwnd), WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
        picked.0 == 1999
    }
}
