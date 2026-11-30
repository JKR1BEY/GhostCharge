# GhostCharge v0.0.3

A lightweight, **tray-first** battery monitor for wireless peripherals on Windows. It is inspired by
[BatteryHub](https://github.com/ferloom/Wireless-Device-Battery-Monitor) but deliberately has **no
taskbar strip**: one quiet tray icon, a click-to-open battery list, and a right-click menu.

- Single system-tray icon (native `Shell_NotifyIcon`), no inline taskbar widget.
- Razer diagnostics: every VID/PID interface and raw Razer response is written to
  `%TEMP%\ghostcharge_debug.log`.
- Left-click opens a dark owner-drawn popup with a permanent **Devices** section (header shows
  `GhostCharge v0.0.1`): battery %, charging, low-battery warning (≤ 15% by default), asleep/off
  state, and connection type (BT / 2.4G / USB / HID / XBOX). When nothing is detected it shows a
  disabled "No wireless devices detected" item instead of hiding the section.
- Right-click menu: **Refresh now**, **Polling interval**, **Start with Windows**, **Check for
  updates**, **Open GitHub page**, **Exit**.
- Background polling on its own thread with a cheap plug/unplug signature check every 2 seconds;
  the UI thread only draws. No console window and no PowerShell at any point.
- **Silent self-updater:** checks `https://api.github.com/repos/JKR1BEY/GhostCharge/releases/latest`
  in a non-blocking thread on startup and on demand, downloads `GhostCharge.exe`, swaps the running
  executable with a detached `CREATE_NO_WINDOW` helper, and relaunches automatically.

## Build (Windows)

Install the [Rust toolchain](https://rustup.rs) (MSVC or GNU target), then:

```powershell
cargo build --release
Copy-Item target\release\GhostCharge.exe .\GhostCharge.exe
```

The executable is `target\release\GhostCharge.exe` (copy it to `GhostCharge.exe` for releases). It
runs with no console window (`#![windows_subsystem = "windows"]`). No elevation is required.

## Updater configuration

`src/updater.rs` has `pub const GH_REPO = "JKR1BEY/GhostCharge"`. Override it without recompiling by
setting `GHOSTCHARGE_REPO=owner/repo`. A release must include an asset named `GhostCharge.exe`
(any `.exe` works as a fallback). Version comparison handles tags like `v0.0.2` and `0.0.2`.

The self-update helper is the same binary invoked as:

```
GhostCharge.exe --apply-update <downloaded.exe> <running.exe> <parent pid>
```

It waits for the parent to exit, replaces the executable, and relaunches it. Both the parent spawn
and the helper use `CREATE_NO_WINDOW | DETACHED_PROCESS`.

## Device support

- Razer mice (VID `0x1532`) on 2.4 GHz dongles and direct HID links: 90-byte vendor feature reports,
  class `0x07`, commands `0x80` (level) and `0x84` (charging). Known PIDs get clean names, unknown
  ones fall back to "Razer Wireless Mouse".
- Logitech HID++ / HID++ 2.0 (Unifying, Bolt, LIGHTSPEED): features `0x1004`, `0x1000`, `0x1001`,
  `0x1F20`, plus HID++ 1.0 register `0x0D`.
- Xbox controllers and controller headsets through XInput (coarse levels).
- Bluetooth classic / LE devices through the battery level property Windows uses (including the
  GATT Battery Service `0x180F`).
- Standard HID battery usages `06:20`, `85:65`, `85:20`.

## Layout

```
src/main.rs          entry, self-update helper mode, mutex, message loop
src/app.rs           window procedure, tray events, menus, actions
src/tray.rs          Shell_NotifyIcon wrapper (icon, tooltip, balloon, icon position)
src/popup.rs         owner-drawn left-click flyout and GDI row rendering
src/icon.rs          in-memory GDI tray icon
src/config.rs        registry settings + Start with Windows
src/updater.rs       GitHub Releases check / download / silent self-swap
src/devices/         device model, poll thread, HID / Razer / Logitech / Bluetooth / XInput readers
src/util.rs          small shared helpers
.github/workflows/   automated release workflow
```

## Automated releases

`.github/workflows/release.yml` runs on every push to `main` (and manually via `workflow_dispatch`):
it bumps the patch version in `Cargo.toml`, commits with `[skip ci]` to avoid a loop, builds the
release binary, and publishes a GitHub release with `GhostCharge.exe` attached. The initial
`v0.0.1` release is published manually.
