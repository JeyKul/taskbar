//! ShellAppRuntime.exe: on Windows 11 the host of the "immersive" shell side that Store
//! apps (Settings, Calculator, ms-settings: links...) need to activate. Explorer starts
//! it at sign-in. Without it, packaged apps start but never get a window (activation
//! fails with 0x80040900) and look hung.
//!
//! It only starts while no other process owns the shell window (`GetShellWindow`), and
//! then owns it itself with a `Progman` window. So the host starts it before our desktop,
//! and our desktop hides that window and draws its own. On builds without the exe
//! (Windows 10) nothing happens.

use crate::wide;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_VOLATILE,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetShellWindow, GetWindowThreadProcessId, ShowWindowAsync, SW_HIDE,
};

pub const EXE: &str = "shellappruntime.exe";

/// Lowercased file name of the process that owns `h`.
pub fn owner_exe(h: HWND) -> Option<String> {
    if h.is_null() {
        return None;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(hp);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..n as usize]);
        Some(path.rsplit('\\').next().unwrap_or_default().to_lowercase())
    }
}

/// Top-level windows of `class`.
pub fn windows_of_class(class: &str) -> Vec<HWND> {
    let c = wide(class);
    let mut v = Vec::new();
    let mut h: HWND = null_mut();
    loop {
        h = unsafe { FindWindowExW(null_mut(), h, c.as_ptr(), std::ptr::null()) };
        if h.is_null() || v.len() > 64 {
            return v;
        }
        v.push(h);
    }
}

/// Is there a window of `class` that belongs to explorer.exe (dev mode: Explorer is the shell)?
/// Windows of ShellAppRuntime with the same class do not count.
pub fn explorer_has(class: &str) -> bool {
    windows_of_class(class)
        .into_iter()
        .any(|h| owner_exe(h).as_deref() == Some("explorer.exe"))
}

/// Hide ShellAppRuntime's own desktop/taskbar windows (we draw ours).
pub fn hide_its_windows() {
    for class in ["Progman", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
        for h in windows_of_class(class) {
            if owner_exe(h).as_deref() == Some(EXE) {
                unsafe { ShowWindowAsync(h, SW_HIDE) };
            }
        }
    }
}

pub fn shell_window_owner() -> Option<String> {
    owner_exe(unsafe { GetShellWindow() })
}

/// Explorer remembers per logon session that the Run keys ran; ShellAppRuntime checks the
/// same volatile key. Our host runs them, so mark them done before starting it.
pub fn mark_run_done() {
    let path = wide(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\SessionInfo\{}\RunStuffHasBeenRun",
        crate::session_id()
    ));
    unsafe {
        let mut k: HKEY = null_mut();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            null_mut(),
            REG_OPTION_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut k,
            null_mut(),
        ) == 0
        {
            RegCloseKey(k);
        }
    }
}
