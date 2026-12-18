//! Small icons for our own popup menus: glyphs of the Windows icon font (Segoe Fluent
//! Icons, or Segoe MDL2 Assets on Windows 10) rendered into 32-bit alpha bitmaps and
//! set as the items' bitmaps. The glyph is picked from the item's text.

use crate::wide;
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMenuItemCount, GetMenuItemInfoW, SetMenuItemInfoW, HMENU, MENUITEMINFOW, MFS_CHECKED,
    MIIM_BITMAP, MIIM_ID, MIIM_STATE, MIIM_STRING,
};

thread_local! {
    static CACHE: RefCell<HashMap<u16, HBITMAP>> = RefCell::new(HashMap::new());
}

/// Glyph for a menu item by its (English) text.
pub fn glyph_for(text: &str) -> Option<u16> {
    let t = text.to_lowercase().replace('&', "");
    let has = |s: &str| t.contains(s);
    Some(if has("shut down") {
        0xE7E8
    } else if has("restart") {
        0xE777
    } else if has("sleep") {
        0xE708
    } else if t == "lock" {
        0xE72E
    } else if has("sign out") {
        0xE748
    } else if has("unpin") {
        0xE77A
    } else if has("pin ") || t.starts_with("pin") {
        0xE718
    } else if has("administrator") {
        0xE7EF
    } else if has("close") {
        0xE8BB
    } else if has("empty recycle") || has("delete") {
        0xE74D
    } else if has("medium icons") || has("large icons") {
        0xE80A
    } else if has("small icons") {
        0xE8FD
    } else if has("arrange") {
        0xE8CB
    } else if has("names") || has("name") {
        0xE8D2
    } else if has("refresh") {
        0xE72C
    } else if has("paste") {
        0xE77F
    } else if has("new folder") {
        0xE8F4
    } else if has("resolution") || has("display") {
        0xE7F4
    } else if has("personalize") {
        0xE771
    } else if has("files") || has("file location") {
        0xEC50
    } else if has("programs") {
        0xE8FD
    } else if has("mixer") {
        0xE767
    } else if has("mute") {
        0xE74F
    } else if has("settings") {
        0xE713
    } else if has("open") {
        0xE8E5
    } else if has("remove") {
        0xE711
    } else if has("run") {
        0xE768
    } else {
        return None;
    })
}

fn font_name() -> &'static str {
    static NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        unsafe extern "system" fn found(
            _: *const LOGFONTW,
            _: *const TEXTMETRICW,
            _: u32,
            lp: isize,
        ) -> i32 {
            *(lp as *mut bool) = true;
            0
        }
        let mut lf: LOGFONTW = unsafe { zeroed() };
        lf.lfCharSet = DEFAULT_CHARSET as u8;
        for (i, c) in "Segoe Fluent Icons".encode_utf16().enumerate() {
            lf.lfFaceName[i] = c;
        }
        let mut ok = false;
        unsafe {
            let dc = GetDC(null_mut());
            EnumFontFamiliesExW(dc, &lf, Some(found), &mut ok as *mut bool as isize, 0);
            ReleaseDC(null_mut(), dc);
        }
        if ok {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        }
    })
}

/// 16x16 (scaled by DPI) premultiplied ARGB bitmap of `ch` in the menu text color.
fn bitmap(ch: u16) -> HBITMAP {
    if let Some(b) = CACHE.with(|c| c.borrow().get(&ch).copied()) {
        return b;
    }
    unsafe {
        let screen = GetDC(null_mut());
        let px = 16 * GetDeviceCaps(screen, LOGPIXELSY as i32) / 96;
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = px;
        bi.bmiHeader.biHeight = -px;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut bits: *mut std::ffi::c_void = null_mut();
        let bmp = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        ReleaseDC(null_mut(), screen);
        if bmp.is_null() {
            return bmp;
        }
        // White glyph on black with grayscale smoothing; its brightness becomes alpha.
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, bmp);
        let mut lf: LOGFONTW = zeroed();
        lf.lfHeight = -px;
        lf.lfQuality = ANTIALIASED_QUALITY as u8;
        for (i, c) in font_name().encode_utf16().enumerate() {
            lf.lfFaceName[i] = c;
        }
        let font = CreateFontIndirectW(&lf);
        let of = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00FF_FFFF);
        let mut r = RECT {
            left: 0,
            top: 0,
            right: px,
            bottom: px,
        };
        DrawTextW(
            dc,
            &ch,
            1,
            &mut r,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        GdiFlush();
        let color = windows_sys::Win32::Graphics::Gdi::GetSysColor(COLOR_MENUTEXT);
        let (cr, cg, cb) = (color & 0xFF, (color >> 8) & 0xFF, (color >> 16) & 0xFF);
        let px_count = (px * px) as usize;
        let data = std::slice::from_raw_parts_mut(bits as *mut u32, px_count);
        for v in data.iter_mut() {
            let a = *v & 0xFF; // blue channel of the white glyph
            *v = (a << 24) | ((cr * a / 255) << 16) | ((cg * a / 255) << 8) | (cb * a / 255);
        }
        SelectObject(dc, of);
        DeleteObject(font);
        SelectObject(dc, old);
        DeleteDC(dc);
        CACHE.with(|c| c.borrow_mut().insert(ch, bmp));
        bmp
    }
}

/// Give every item of `menu` with a known text its icon.
pub fn apply(menu: HMENU) {
    unsafe {
        let n = GetMenuItemCount(menu);
        for i in 0..n.max(0) {
            let mut buf = [0u16; 128];
            let mut mi: MENUITEMINFOW = zeroed();
            mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
            mi.fMask = MIIM_STRING | MIIM_ID | MIIM_STATE;
            mi.dwTypeData = buf.as_mut_ptr();
            mi.cch = buf.len() as u32;
            // Toggles keep their check mark (a bitmap would replace it).
            if GetMenuItemInfoW(menu, i as u32, 1, &mut mi) == 0
                || mi.cch == 0
                || mi.fState & MFS_CHECKED != 0
            {
                continue;
            }
            let text = String::from_utf16_lossy(&buf[..mi.cch as usize]);
            if let Some(ch) = glyph_for(&text) {
                let mut set: MENUITEMINFOW = zeroed();
                set.cbSize = size_of::<MENUITEMINFOW>() as u32;
                set.fMask = MIIM_BITMAP;
                set.hbmpItem = bitmap(ch);
                SetMenuItemInfoW(menu, i as u32, 1, &set);
            }
        }
    }
    let _ = (null::<u8>(), wide(""));
}
