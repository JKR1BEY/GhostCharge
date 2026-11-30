//! Silent GitHub Releases updater. Uses WinHTTP (system DLL) and a detached, windowless helper
//! process for the executable swap — no console, no PowerShell, no installer UI.
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::time::Duration;

use windows::core::{HSTRING, PCWSTR, w};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReceiveResponse, WinHttpReadData, WinHttpSendRequest, WINHTTP_ACCESS_TYPE, WINHTTP_OPEN_REQUEST_FLAGS,
};
use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

// WinHTTP constants (kept local so the module needs no extra feature flags).
const ACCESS_AUTOMATIC_PROXY: u32 = 4;
const FLAG_SECURE: u32 = 0x0080_0000;
const QUERY_STATUS_CODE: u32 = 19;
const QUERY_LOCATION: u32 = 29;
const QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

const CREATE_NO_WINDOW: u32 = 0x0000_0008;
const DETACHED_PROCESS: u32 = 0x0000_0400;

/// Repository checked by the updater. Override with `GHOSTCHARGE_REPO=owner/repo`.
pub const GH_REPO: &str = "JKR1BEY/GhostCharge";
/// Messages prefixed with this make the app close so the helper can swap the executable.
pub const UPDATE_STARTED: &str = "UPDATE_STARTED|";

pub fn repo() -> String {
    std::env::var("GHOSTCHARGE_REPO").unwrap_or_else(|_| GH_REPO.to_string())
}

#[derive(Debug, Clone)]
pub struct Release {
    pub tag: String,
    pub page: String,
    pub asset_name: String,
    pub asset_url: String,
}

fn version_parts(s: &str) -> [u32; 3] {
    let s = s.trim().trim_start_matches(|c: char| c == 'v' || c == 'V');
    let mut out = [0u32; 3];
    for (i, p) in s.split('.').take(3).enumerate() {
        out[i] = p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0);
    }
    out
}

fn newer(remote: &str, local: &str) -> bool {
    version_parts(remote) > version_parts(local)
}

/// Extracts a JSON string field. Enough for the GitHub releases payload; avoids pulling a JSON
/// crate into the idle process.
fn json_string(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut at = 0;
    while let Some(pos) = text[at..].find(&needle) {
        let mut i = at + pos + needle.len();
        let rest = &text[i..];
        let colon = rest.find(':')?;
        i += colon + 1;
        let i2 = text[i..].find('"')?;
        i += i2 + 1;
        let bytes = text.as_bytes();
        let mut out = String::new();
        while i < bytes.len() {
            match bytes[i] {
                b'"' => return Some(out),
                b'\\' if i + 1 < bytes.len() => {
                    i += 1;
                    match bytes[i] {
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' if i + 4 < bytes.len() => {
                            if let Some(hex) = text.get(i + 1..i + 5) {
                                if let Ok(v) = u32::from_str_radix(hex, 16) {
                                    if let Some(ch) = char::from_u32(v) {
                                        out.push(ch);
                                    }
                                }
                            }
                            i += 4;
                        }
                        c => out.push(c as char),
                    }
                }
                c if c < 0x80 => out.push(c as char),
                _ => {
                    let ch = text[i..].chars().next()?;
                    out.push(ch);
                    i += ch.len_utf8() - 1;
                }
            }
            i += 1;
        }
        at += pos + needle.len();
    }
    None
}

fn parse_url(url: &str) -> Option<(String, u16, String, bool)> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let (authority, path) = rest.split_once('/').map(|(a, p)| (a, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => (h.to_string(), p.parse().unwrap_or(80)),
        _ => (authority.to_string(), if secure { 443 } else { 80 }),
    };
    Some((host, port, path, secure))
}

/// GET with redirects (GitHub sends release assets to objects.githubusercontent.com).
fn http_get(url: &str) -> Option<Vec<u8>> {
    let (host, port, path, secure) = parse_url(url)?;
    let agent = HSTRING::from(concat!("GhostCharge/", env!("CARGO_PKG_VERSION")));
    let host_w = HSTRING::from(&host);
    let path_w = HSTRING::from(&path);
    unsafe {
        let session = WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE(ACCESS_AUTOMATIC_PROXY), PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return None;
        }
        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), port, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return None;
        }
        let req = WinHttpOpenRequest(connect, w!("GET"), PCWSTR(path_w.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_OPEN_REQUEST_FLAGS(if secure { FLAG_SECURE } else { 0 }));
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return None;
        }
        let sent = WinHttpSendRequest(req, None, None, 0, 0, 0).is_ok()
            && WinHttpReceiveResponse(req, std::ptr::null_mut()).is_ok();
        if !sent {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return None;
        }
        let mut status = 0u32;
        let mut len = 4u32;
        let mut index = 0u32;
        let _ = WinHttpQueryHeaders(req, QUERY_STATUS_CODE | QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut len, &mut index);
        if (300..400).contains(&status) {
            let mut buf = [0u16; 1024];
            let mut n = (buf.len() * 2) as u32;
            let mut index = 0u32;
            let location = if WinHttpQueryHeaders(req, QUERY_LOCATION, PCWSTR::null(), Some(buf.as_mut_ptr() as *mut c_void), &mut n, &mut index).is_ok() {
                String::from_utf16_lossy(&buf[..(n as usize / 2).min(buf.len())])
            } else {
                String::new()
            };
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return if location.is_empty() { None } else { http_get(&location) };
        }
        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read = 0u32;
            if WinHttpReadData(req, chunk.as_mut_ptr() as *mut c_void, avail, &mut read).is_err() || read == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }
        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        (status == 200).then_some(out)
    }
}

pub fn check(repo: &str) -> Option<Release> {
    let body = http_get(&format!("https://api.github.com/repos/{repo}/releases/latest"))?;
    let text = String::from_utf8_lossy(&body);
    let tag = json_string(&text, "tag_name")?;
    let page = json_string(&text, "html_url").unwrap_or_default();

    // Prefer the exact GhostCharge.exe asset; fall back to any .exe.
    let mut assets: Vec<(String, String)> = Vec::new();
    let mut at = 0;
    while let Some(pos) = text[at..].find("\"browser_download_url\"") {
        if let Some(url) = json_string(&text[at + pos..], "browser_download_url") {
            let name = url.rsplit('/').next().unwrap_or("").to_string();
            if name.to_ascii_lowercase().ends_with(".exe") {
                assets.push((name, url));
            }
        }
        at += pos + 22;
    }
    let picked = assets
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("GhostCharge.exe"))
        .or_else(|| assets.first())
        .cloned()
        .unwrap_or_default();
    Some(Release { tag, page, asset_name: picked.0, asset_url: picked.1 })
}

/// Hidden helper entry point. Called as:
///   GhostCharge.exe --apply-update <downloaded.exe> <running.exe> <parent pid>
/// It waits for the parent to exit, replaces the executable, then relaunches it — all with no
/// console or visible window.
pub fn try_apply_update_from_args() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 || args[1] != "--apply-update" {
        return false;
    }
    let source = PathBuf::from(&args[2]);
    let target = PathBuf::from(&args[3]);
    let parent_pid: u32 = args[4].parse().unwrap_or(0);

    wait_for_exit(parent_pid);
    for _ in 0..40 {
        if fs::copy(&source, &target).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = fs::remove_file(&source);
    let _ = std::process::Command::new(&target)
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn();
    true
}

fn wait_for_exit(pid: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        for _ in 0..300 {
            let mut code = 0u32;
            if GetExitCodeProcess(handle, &mut code).is_err() || code != 259 {
                let _ = CloseHandle(handle);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = CloseHandle(handle);
    }
}

fn download_path(tag: &str) -> PathBuf {
    let name = format!("GhostCharge-{}-{}.exe", tag.trim_start_matches('v'), std::process::id());
    std::env::temp_dir().join(name)
}

/// Checks GitHub, downloads the exe asset and starts the silent self-swap.
/// `quiet` suppresses balloon messages for routine startup checks.
pub fn check_and_download(repo: &str, current: &str, quiet: bool) -> String {
    let release = match check(repo) {
        Some(r) => r,
        None => return if quiet { String::new() } else { "Update check failed: repository or network unavailable.".into() },
    };
    if !newer(&release.tag, current) {
        return if quiet { String::new() } else { format!("Up to date (v{current}).") };
    }
    if release.asset_url.is_empty() {
        return if quiet { String::new() } else { format!("v{} available but has no .exe asset: {}", release.tag, release.page) };
    }
    let bytes = match http_get(&release.asset_url) {
        Some(b) if b.len() > 2 && &b[..2] == b"MZ" => b,
        _ => return if quiet { String::new() } else { "Download failed.".into() },
    };
    let path = download_path(&release.tag);
    if fs::File::create(&path).and_then(|mut f| f.write_all(&bytes)).is_err() {
        return "Could not save the downloaded executable.".into();
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("GhostCharge.exe"));
    let Some(exe_str) = exe.to_str() else { return "Unexpected executable path.".into() };
    let Some(path_str) = path.to_str() else { return "Unexpected download path.".into() };
    let pid = std::process::id().to_string();
    let child = std::process::Command::new(&exe)
        .args(["--apply-update", path_str, exe_str, &pid])
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn();
    if child.is_err() {
        return format!("v{} downloaded to {}", release.tag, path.display());
    }
    format!("{UPDATE_STARTED}v{} ({}) — restarting silently…", release.tag, release.asset_name)
}

pub fn open_page(url: &str) {
    if url.is_empty() {
        return;
    }
    let _ = std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}
