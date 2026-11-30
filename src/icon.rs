//! Tray icons are drawn in memory with GDI: no .ico resource, no image crate, no disk access.
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreateSolidBrush, DeleteDC, DeleteObject, FillRect, GetDC, ReleaseDC, SelectObject};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

const SIZE: i32 = 32;

fn brush(color: u32) -> windows::Win32::Graphics::Gdi::HBRUSH {
    unsafe { CreateSolidBrush(COLORREF(color)) }
}

/// A small battery glyph. Colour reflects the lowest device: red when low, green while charging,
/// white otherwise; the fill tracks the level.
pub fn make(percent: i32, charging: bool, low: bool) -> Option<HICON> {
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, SIZE, SIZE);
        let old = SelectObject(dc, bmp.into());
        // White background, then the battery outline and fill.
        let white = brush(0x00F5_F5_F5);
        let dark = brush(0x00_2B2B2B);
        let accent = brush(if low { 0x0000_5CE1 } else if charging { 0x0000_E060 } else { 0x00D0_D0D0 }); // COLORREF is BGR
        let empty = brush(0x00_4A4A4A);
        let bg = RECT { left: 0, top: 0, right: SIZE, bottom: SIZE };
        let _ = FillRect(dc, &bg, white);
        // Body outline: a dark rectangle with an inset empty area.
        let body = RECT { left: 4, top: 9, right: 28, bottom: 24 };
        let _ = FillRect(dc, &body, dark);
        let inner = RECT { left: 6, top: 11, right: 26, bottom: 22 };
        let _ = FillRect(dc, &inner, empty);
        let pct = if percent < 0 { 0 } else { percent.min(100) };
        if pct > 0 {
            let w = ((inner.right - inner.left) * pct / 100).max(1);
            let fill = RECT { left: inner.left, top: inner.top, right: inner.left + w, bottom: inner.bottom };
            let _ = FillRect(dc, &fill, accent);
        }
        // Positive terminal.
        let cap = RECT { left: 28, top: 13, right: 31, bottom: 20 };
        let _ = FillRect(dc, &cap, dark);
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(white.into());
        let _ = DeleteObject(dark.into());
        let _ = DeleteObject(accent.into());
        let _ = DeleteObject(empty.into());
        let _ = DeleteDC(dc);
        let _ = ReleaseDC(None, screen);

        // AND mask: all zero bits => fully opaque icon. A 1-bpp 32px row is exactly 4 bytes.
        let mask_bits = vec![0u8; (SIZE as usize / 8) * SIZE as usize];
        let mask = CreateBitmap(SIZE, SIZE, 1, 1, Some(mask_bits.as_ptr() as *const core::ffi::c_void));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: bmp,
        };
        CreateIconIndirect(&info).ok()
    }
}
