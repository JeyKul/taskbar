//! Which top-level windows get a task button, and their icons.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CopyImage, DestroyIcon, EnumWindows, GetClassLongPtrW, GetWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, IsWindowVisible, LoadIconW, SendMessageTimeoutW,
    GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE, GW_OWNER, HICON, ICON_BIG, ICON_SMALL, ICON_SMALL2,
    IDI_APPLICATION, IMAGE_ICON, LR_COPYFROMRESOURCE, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_GETICON,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

pub struct Task {
    pub hwnd: HWND,
    pub icon: HICON,
    /// Lowercased exe path of the owning process (to merge with its pin).
    pub exe: String,
    /// `icon` was made by us (exact size, UWP logo) and is destroyed with the task.
    owned: bool,
}

impl Task {
    pub fn new(h: HWND) -> Task {
        let exe = crate::tray::exe_of(h).unwrap_or_default().to_lowercase();
        let (icon, owned) = icon_of(h, &exe);
        Task {
            hwnd: h,
            icon,
            exe,
            owned,
        }
    }
    /// The window changed its icon.
    pub fn reload_icon(&mut self) {
        let (icon, owned) = icon_of(self.hwnd, &self.exe);
        self.free();
        self.icon = icon;
        self.owned = owned;
    }
    fn free(&mut self) {
        if self.owned && !self.icon.is_null() {
            unsafe { DestroyIcon(self.icon) };
        }
        self.owned = false;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.free();
    }
}

/// Task icon size in pixels (set by the bar when it paints; DPI-scaled).
pub static ICON_PX: AtomicI32 = AtomicI32::new(0);

fn icon_px() -> i32 {
    match ICON_PX.load(Ordering::Relaxed) {
        0 => unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() as i32 * 24 / 96 },
        n => n,
    }
}

fn is_task(h: HWND) -> bool {
    unsafe {
        if IsWindowVisible(h) == 0 || GetWindowTextLengthW(h) == 0 {
            return false;
        }
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let app = ex & WS_EX_APPWINDOW != 0;
        if !app
            && (ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) != 0
                || !GetWindow(h, GW_OWNER).is_null())
        {
            return false;
        }
        // UWP/virtual-desktop ghosts are cloaked.
        let mut cloaked = 0u32;
        DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED as _,
            &mut cloaked as *mut u32 as *mut c_void,
            4,
        );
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
            list.push(Task::new(h));
        }
    }
}

/// Icon for a task button at the bar's exact size (rescaling by DrawIconEx looks rough):
/// UWP frames -> the app's logo by its AppUserModelID; otherwise the window's icon if it
/// already has that size, else reloaded from its resource, else the exe's icon, else the
/// window's icon as is. Returns (icon, owned by us).
fn icon_of(h: HWND, exe: &str) -> (HICON, bool) {
    let px = icon_px();
    let win = window_icon(h);
    if exe.ends_with("\\applicationframehost.exe") || win.is_none() {
        if let Some(i) = aumid_icon(h, px) {
            return (i, true);
        }
    }
    unsafe {
        if let Some(w) = win {
            if icon_size(w) == px {
                return (w, false);
            }
            let c = CopyImage(w as _, IMAGE_ICON, px, px, LR_COPYFROMRESOURCE);
            if !c.is_null() {
                return (c as HICON, true);
            }
        }
        // Script/DLL hosts share one exe icon: keep their window icon.
        let host = [
            "\\rundll32.exe",
            "\\dllhost.exe",
            "\\mmc.exe",
            "\\java.exe",
            "\\javaw.exe",
            "\\python.exe",
            "\\pythonw.exe",
            "\\wscript.exe",
            "\\applicationframehost.exe",
        ]
        .iter()
        .any(|x| exe.ends_with(x));
        if !exe.is_empty() && !host {
            let w = common::wide(exe);
            let mut big: HICON = null_mut();
            if windows_sys::Win32::UI::Shell::SHDefExtractIconW(
                w.as_ptr(),
                0,
                0,
                &mut big,
                null_mut(),
                px as u32,
            ) == 0
                && !big.is_null()
            {
                return (big, true);
            }
        }
        let w = win.unwrap_or_else(|| LoadIconW(null_mut(), IDI_APPLICATION));
        match crate::sys::fit_icon(w, px) {
            Some(f) => (f, true),
            None => (w, false),
        }
    }
}

/// Width of an icon's color bitmap (0 if unknown).
fn icon_size(i: HICON) -> i32 {
    use windows_sys::Win32::Graphics::Gdi::{DeleteObject, GetObjectW, BITMAP};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};
    unsafe {
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(i, &mut ii) == 0 {
            return 0;
        }
        let mut bm: BITMAP = std::mem::zeroed();
        let src = if ii.hbmColor.is_null() {
            ii.hbmMask
        } else {
            ii.hbmColor
        };
        let w = if GetObjectW(src, size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as _) != 0 {
            bm.bmWidth
        } else {
            0
        };
        DeleteObject(ii.hbmColor);
        DeleteObject(ii.hbmMask);
        w
    }
}

/// Logo of the app behind a window with an AppUserModelID (UWP), as an icon of `px`.
fn aumid_icon(h: HWND, px: i32) -> Option<HICON> {
    use windows::core::{HSTRING, PROPVARIANT};
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow, PROPERTYKEY,
    };
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY,
    };
    const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
        pid: 5,
    };
    unsafe {
        let ps: IPropertyStore =
            SHGetPropertyStoreForWindow(windows::Win32::Foundation::HWND(h as _)).ok()?;
        let v: PROPVARIANT = ps.GetValue(&PKEY_APPUSERMODEL_ID).ok()?;
        let id = v.to_string();
        if id.is_empty() {
            return None;
        }
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{id}")), None)
                .ok()?;
        let bmp = item
            .GetImage(SIZE { cx: px, cy: px }, SIIGBF_ICONONLY)
            .ok()?;
        let color = bmp.0 as windows_sys::Win32::Graphics::Gdi::HBITMAP;
        let zero = vec![0u8; ((px as usize + 15) / 16 * 2) * px as usize];
        let mask =
            windows_sys::Win32::Graphics::Gdi::CreateBitmap(px, px, 1, 1, zero.as_ptr() as _);
        let ii = windows_sys::Win32::UI::WindowsAndMessaging::ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = windows_sys::Win32::UI::WindowsAndMessaging::CreateIconIndirect(&ii);
        windows_sys::Win32::Graphics::Gdi::DeleteObject(color);
        windows_sys::Win32::Graphics::Gdi::DeleteObject(mask);
        (!icon.is_null()).then_some(icon)
    }
}

/// The window's icon or the default one; app-owned, never destroyed (thumbnail headers).
pub fn plain_icon(h: HWND) -> HICON {
    window_icon(h).unwrap_or_else(|| unsafe { LoadIconW(null_mut(), IDI_APPLICATION) })
}

/// The window's own icon (app-owned; never destroyed by us).
fn window_icon(h: HWND) -> Option<HICON> {
    unsafe {
        for kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
            let mut r: usize = 0;
            let ok = SendMessageTimeoutW(
                h,
                WM_GETICON,
                kind as usize,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                100,
                &mut r,
            );
            if ok != 0 && r != 0 {
                return Some(r as HICON);
            }
        }
        for idx in [GCLP_HICON, GCLP_HICONSM] {
            let r = GetClassLongPtrW(h, idx);
            if r != 0 {
                return Some(r as HICON);
            }
        }
        None
    }
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
