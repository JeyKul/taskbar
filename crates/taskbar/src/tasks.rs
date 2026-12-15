//! Which top-level windows get a task button, and their icons.

use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassLongPtrW, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible, LoadIconW,
    SendMessageTimeoutW, GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE, GW_OWNER, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2,
    IDI_APPLICATION, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_GETICON, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

pub struct Task {
    pub hwnd: HWND,
    pub icon: HICON,
    /// Lowercased exe path of the owning process (to merge with its pin).
    pub exe: String,
}

fn is_task(h: HWND) -> bool {
    unsafe {
        if IsWindowVisible(h) == 0 || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app = ex & WS_EX_APPWINDOW != 0;
        if !app && (ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0 || !GetWindow(h, GW_OWNER).is_null()) {
            return false;
        }
        // UWP/virtual-desktop ghosts are cloaked.
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as _, &mut cloaked as *mut u32 as *mut c_void, 4);
        cloaked == 0
    }
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> i32 {
    let v = &mut *(lp as *mut Vec<HWND>);
    if is_task(h) {
        v.push(h);
    }
    1
}

/// Keep existing order (stable buttons), drop dead windows, append new ones.
pub fn refresh(list: &mut Vec<Task>) {
    let mut now: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut now as *mut Vec<HWND> as LPARAM) };
    list.retain(|t| now.contains(&t.hwnd));
    for h in now.into_iter().rev() {
        if !list.iter().any(|t| t.hwnd == h) {
            list.push(Task { hwnd: h, icon: icon_of(h), exe: crate::tray::exe_of(h).unwrap_or_default().to_lowercase() });
        }
    }
}

/// App-owned icon; never destroyed by us.
pub fn icon_of(h: HWND) -> HICON {
    unsafe {
        for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
            let mut r: usize = 0;
            let ok = SendMessageTimeoutW(h, WM_GETICON, kind as usize, 0, SMTO_ABORTIFHUNG | SMTO_BLOCK, 100, &mut r);
            if ok != 0 && r != 0 {
                return r as HICON;
            }
        }
        for idx in [GCLP_HICON, GCLP_HICONSM] {
            let r = GetClassLongPtrW(h, idx);
            if r != 0 {
                return r as HICON;
            }
        }
        LoadIconW(null_mut(), IDI_APPLICATION)
    }
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
