//! Notification area server: the `Shell_NotifyIcon` side of explorer.
//!
//! shell32 sends WM_COPYDATA (dwData = 1) to `Shell_TrayWnd` with
//! `{ u32 signature, u32 NIM_*, NOTIFYICONDATAW32 }`. Handles inside are 32-bit
//! on every platform. Layout offsets below are relative to the NOTIFYICONDATA.

use std::collections::HashSet;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, POINT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CopyIcon, DestroyIcon, GetWindowThreadProcessId, IsWindow,
    PostMessageW, HICON, WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP, WM_USER,
};

pub const SIGNATURE: u32 = 0x3475_3423;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETFOCUS: u32 = 3;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;
const NIF_STATE: u32 = 0x08;
const NIF_GUID: u32 = 0x20;
const NIS_HIDDEN: u32 = 0x01;
const NIN_SELECT: u32 = WM_USER;

// NOTIFYICONDATAW32 offsets
const O_HWND: usize = 4;
const O_ID: usize = 8;
const O_FLAGS: usize = 12;
const O_CALLBACK: usize = 16;
const O_ICON: usize = 20;
const O_TIP: usize = 24; // 128 WCHAR
const O_STATE: usize = 280;
const O_STATEMASK: usize = 284;
const O_VERSION: usize = 800; // union with uTimeout
const O_GUID: usize = 936;

pub struct TrayIcon {
    pub hwnd: u32,
    pub id: u32,
    pub guid: Option<[u8; 16]>,
    pub callback: u32,
    pub icon: HICON,
    pub tip: String,
    pub hidden: bool,
    pub version: u32,
    /// Stable identity for "keep hidden": GUID, else owner exe + icon id.
    pub key: String,
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if !self.icon.is_null() {
            unsafe { DestroyIcon(self.icon) };
        }
    }
}

impl TrayIcon {
    /// 32-bit handle to native (LongToHandle sign-extends).
    pub fn owner(&self) -> HWND {
        self.hwnd as i32 as isize as HWND
    }
    pub fn alive(&self) -> bool {
        unsafe { IsWindow(self.owner()) != 0 }
    }
}

struct Nid<'a>(&'a [u8]);

impl Nid<'_> {
    fn u32(&self, o: usize) -> Option<u32> {
        let b = self.0.get(o..o + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn wstr(&self, o: usize, chars: usize) -> Option<String> {
        let b = self.0.get(o..o + chars * 2)?;
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = u.iter().position(|&c| c == 0).unwrap_or(u.len());
        Some(String::from_utf16_lossy(&u[..end]))
    }
    fn guid(&self) -> Option<[u8; 16]> {
        let b = self.0.get(O_GUID..O_GUID + 16)?;
        let mut g = [0u8; 16];
        g.copy_from_slice(b);
        Some(g)
    }
}

/// Tray icon size in pixels (set by the bar when it paints).
pub static TRAY_PX: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

fn tray_px() -> i32 {
    match TRAY_PX.load(std::sync::atomic::Ordering::Relaxed) {
        0 => unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                windows_sys::Win32::UI::WindowsAndMessaging::SM_CXSMICON,
            )
        },
        n => n,
    }
}

/// Posted to the bar when a tray owner's process exits (wParam = pid).
pub const WM_TRAY_PRUNE: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 42;

static BAR: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
/// Owner processes being waited on: pid -> (process handle, wait handle), as isize.
static WATCHED: std::sync::Mutex<Vec<(u32, isize, isize)>> = std::sync::Mutex::new(Vec::new());

pub fn set_bar(h: HWND) {
    BAR.store(h as isize, std::sync::atomic::Ordering::Relaxed);
}

unsafe extern "system" fn owner_exited(ctx: *mut core::ffi::c_void, _timeout: u8) {
    let bar = BAR.load(std::sync::atomic::Ordering::Relaxed) as HWND;
    if !bar.is_null() {
        PostMessageW(bar, WM_TRAY_PRUNE, ctx as usize, 0);
    }
}

/// Wait (no polling) for the owner's process to end, so its icons go away even when
/// it never sent NIM_DELETE (crash, kill).
fn watch_owner(hwnd: HWND) {
    use windows_sys::Win32::System::Threading::{
        RegisterWaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE, WT_EXECUTEONLYONCE,
    };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    let Ok(mut w) = WATCHED.lock() else { return };
    if pid == 0 || w.iter().any(|e| e.0 == pid) {
        return;
    }
    unsafe {
        let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if p.is_null() {
            return;
        }
        let mut wait = null_mut();
        if RegisterWaitForSingleObject(
            &mut wait,
            p,
            Some(owner_exited),
            pid as usize as _,
            INFINITE,
            WT_EXECUTEONLYONCE,
        ) == 0
        {
            CloseHandle(p);
            return;
        }
        w.push((pid, p as isize, wait as isize));
    }
}

/// An owner process ended: stop waiting on it and drop every icon whose window is gone.
pub fn prune(list: &mut Vec<TrayIcon>, pid: u32) {
    if let Ok(mut w) = WATCHED.lock() {
        if let Some(i) = w.iter().position(|e| e.0 == pid) {
            let (_, p, wait) = w.remove(i);
            unsafe {
                windows_sys::Win32::System::Threading::UnregisterWait(wait as _);
                CloseHandle(p as _);
            }
        }
    }
    list.retain(|t| t.alive());
}

fn apply(t: &mut TrayIcon, nid: &Nid, flags: u32) {
    if flags & NIF_MESSAGE != 0 {
        t.callback = nid.u32(O_CALLBACK).unwrap_or(0);
    }
    if flags & NIF_ICON != 0 {
        // Own a copy: the app may DestroyIcon right after the call.
        let h = nid.u32(O_ICON).unwrap_or(0) as i32 as isize as HICON;
        // Resampled to the tray size once here (smooth), else a plain copy.
        let c = if h.is_null() {
            null_mut()
        } else {
            crate::sys::fit_icon(h, tray_px()).unwrap_or_else(|| unsafe { CopyIcon(h) })
        };
        if !t.icon.is_null() {
            unsafe { DestroyIcon(t.icon) };
        }
        t.icon = c;
    }
    if flags & NIF_TIP != 0 {
        t.tip = nid.wstr(O_TIP, 128).unwrap_or_default();
    }
    if flags & NIF_STATE != 0 {
        let (st, mask) = (
            nid.u32(O_STATE).unwrap_or(0),
            nid.u32(O_STATEMASK).unwrap_or(0),
        );
        if mask & NIS_HIDDEN != 0 {
            t.hidden = st & NIS_HIDDEN != 0;
        }
    }
}

/// Handle one WM_COPYDATA (dwData = 1) payload. Return value goes back to Shell_NotifyIcon.
pub fn handle(list: &mut Vec<TrayIcon>, data: &[u8]) -> bool {
    if data.len() < 8 + O_ICON + 4
        || u32::from_le_bytes([data[0], data[1], data[2], data[3]]) != SIGNATURE
    {
        return false;
    }
    let msg = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    let rest = &data[8..];
    let cb = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
    let nid = Nid(&rest[..cb.clamp(O_ICON + 4, rest.len())]);
    let (Some(hwnd), Some(id), Some(flags)) = (nid.u32(O_HWND), nid.u32(O_ID), nid.u32(O_FLAGS))
    else {
        return false;
    };
    let guid = if flags & NIF_GUID != 0 {
        nid.guid()
    } else {
        None
    };
    // Icons whose owner window is gone are ghosts: drop them before matching.
    if !cfg!(test) {
        list.retain(|t| t.alive()); // tests use made-up window handles
    }
    // Same icon by GUID, else by (window, id) when one side has no GUID: apps that mix
    // both forms must not end up with two icons.
    let pos = guid
        .and_then(|g| list.iter().position(|t| t.guid == Some(g)))
        .or_else(|| {
            list.iter()
                .position(|t| t.hwnd == hwnd && t.id == id && (guid.is_none() || t.guid.is_none()))
        });
    match (msg, pos) {
        (NIM_ADD, None) => {
            let key = match guid {
                Some(g) => g.iter().map(|b| format!("{b:02x}")).collect(),
                None => format!(
                    "{}#{id}",
                    exe_of(hwnd as i32 as isize as HWND)
                        .unwrap_or_default()
                        .to_lowercase()
                ),
            };
            let mut t = TrayIcon {
                hwnd,
                id,
                guid,
                callback: 0,
                icon: null_mut(),
                tip: String::new(),
                hidden: false,
                version: 0,
                key,
            };
            apply(&mut t, &nid, flags);
            list.push(t);
            watch_owner(hwnd as i32 as isize as HWND);
            true
        }
        // Re-added (often after TaskbarCreated): update the existing one, never a second.
        (NIM_ADD, Some(i)) => {
            if guid.is_some() {
                list[i].guid = guid;
            }
            apply(&mut list[i], &nid, flags);
            true
        }
        (NIM_MODIFY, Some(i)) => {
            apply(&mut list[i], &nid, flags);
            true
        }
        (NIM_DELETE, Some(i)) => {
            list.remove(i);
            true
        }
        (NIM_SETVERSION, Some(i)) => {
            list[i].version = nid.u32(O_VERSION).unwrap_or(0);
            true
        }
        (NIM_SETFOCUS, Some(_)) => true,
        _ => false,
    }
}

/// Full path of the program owning window `w`.
pub fn exe_of(w: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(hp);
        ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn hidden_file() -> std::path::PathBuf {
    common::data_dir().join("tray-hidden.txt")
}

/// Keys of icons the user moved into the overflow popup.
pub fn load_hidden() -> HashSet<String> {
    std::fs::read_to_string(hidden_file())
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

pub fn save_hidden(set: &HashSet<String>) {
    let _ = std::fs::create_dir_all(common::data_dir());
    let mut v: Vec<&String> = set.iter().collect();
    v.sort();
    let s: String = v.iter().map(|k| format!("{k}\n")).collect();
    let _ = std::fs::write(hidden_file(), s);
}

fn makelong(lo: i32, hi: i32) -> u32 {
    (lo as u32 & 0xffff) | ((hi as u32 & 0xffff) << 16)
}

/// Forward a mouse event to the icon owner, in v3 or v4 callback format.
pub fn notify(t: &TrayIcon, mouse: u32, pt: POINT) {
    if t.callback == 0 {
        return;
    }
    let h = t.owner();
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid != 0 {
            AllowSetForegroundWindow(pid); // so its menu can take focus
        }
        let post = |m: u32| {
            let (wp, lp) = if t.version >= 4 {
                (
                    makelong(pt.x, pt.y) as usize,
                    makelong(m as i32, t.id as i32) as isize,
                )
            } else {
                (t.id as usize, m as isize)
            };
            PostMessageW(h, t.callback, wp, lp);
        };
        post(mouse);
        if t.version >= 4 {
            match mouse {
                WM_LBUTTONUP => post(NIN_SELECT),
                WM_RBUTTONUP => post(WM_CONTEXTMENU),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(msg: u32, hwnd: u32, id: u32, flags: u32) -> Vec<u8> {
        let mut nid = vec![0u8; 956];
        nid[0..4].copy_from_slice(&956u32.to_le_bytes());
        nid[O_HWND..O_HWND + 4].copy_from_slice(&hwnd.to_le_bytes());
        nid[O_ID..O_ID + 4].copy_from_slice(&id.to_le_bytes());
        nid[O_FLAGS..O_FLAGS + 4].copy_from_slice(&flags.to_le_bytes());
        nid[O_CALLBACK..O_CALLBACK + 4].copy_from_slice(&0x8001u32.to_le_bytes());
        for (i, c) in "hi".encode_utf16().enumerate() {
            nid[O_TIP + i * 2..O_TIP + i * 2 + 2].copy_from_slice(&c.to_le_bytes());
        }
        let mut d = SIGNATURE.to_le_bytes().to_vec();
        d.extend_from_slice(&msg.to_le_bytes());
        d.extend_from_slice(&nid);
        d
    }

    #[test]
    fn add_modify_delete() {
        let mut l = Vec::new();
        assert!(handle(
            &mut l,
            &frame(NIM_ADD, 10, 1, NIF_MESSAGE | NIF_TIP)
        ));
        assert!(handle(&mut l, &frame(NIM_ADD, 10, 1, 0))); // re-add = modify
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].tip, "hi");
        assert_eq!(l[0].callback, 0x8001);
        assert!(handle(&mut l, &frame(NIM_MODIFY, 10, 1, NIF_STATE)));
        assert!(!handle(&mut l, &frame(NIM_MODIFY, 10, 2, 0)));
        assert!(handle(&mut l, &frame(NIM_DELETE, 10, 1, 0)));
        assert!(l.is_empty());
    }

    #[test]
    fn rejects_garbage() {
        let mut l = Vec::new();
        assert!(!handle(&mut l, &[0u8; 10]));
        assert!(!handle(&mut l, &[0u8; 64]));
        let mut f = frame(NIM_ADD, 1, 1, 0);
        f[8..12].copy_from_slice(&u32::MAX.to_le_bytes()); // absurd cbSize
        assert!(handle(&mut l, &f));
    }
}
