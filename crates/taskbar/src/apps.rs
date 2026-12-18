//! Packaged (Store/MSIX) apps from `shell:AppsFolder`: Settings, Notepad, Terminal,
//! Paint, Calculator... They have no .lnk in the Start Menu folders. Enumerated on a
//! worker thread (a few hundred ms), cached, refreshed each time the menu opens.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::SIZE;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, IShellItemImageFactory,
    SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIIGBF_ICONONLY,
};
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

/// Launch/parse prefix: `shell:AppsFolder\<AUMID>`.
pub const PREFIX: &str = "shell:AppsFolder\\";

static APPS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static BUSY: AtomicBool = AtomicBool::new(false);

/// (display name, AUMID) of every packaged app, from the last enumeration.
pub fn list() -> Vec<(String, String)> {
    APPS.lock().map(|v| v.clone()).unwrap_or_default()
}

pub fn name_of(aumid: &str) -> Option<String> {
    APPS.lock()
        .ok()?
        .iter()
        .find(|a| a.1.eq_ignore_ascii_case(aumid))
        .map(|a| a.0.clone())
}

pub fn refresh() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        let v = enumerate();
        if !v.is_empty() {
            if let Ok(mut g) = APPS.lock() {
                *g = v;
            }
        }
        BUSY.store(false, Ordering::Release);
    });
}

unsafe fn name(it: &IShellItem, kind: windows::Win32::UI::Shell::SIGDN) -> Option<String> {
    let p = it.GetDisplayName(kind).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s
}

fn enumerate() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(
            &HSTRING::from("shell:AppsFolder"),
            None,
        ) else {
            return out;
        };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
            return out;
        };
        loop {
            let mut arr = [None];
            let mut n = 0u32;
            if en.Next(&mut arr, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(it) = arr[0].take() else { break };
            let (Some(disp), Some(id)) = (
                name(&it, SIGDN_NORMALDISPLAY),
                name(&it, SIGDN_PARENTRELATIVEPARSING),
            ) else {
                continue;
            };
            // Packaged apps only ("Family!App"); desktop apps come from the .lnk folders.
            if id.contains('!') && !disp.is_empty() {
                out.push((disp, id));
            }
        }
    }
    out
}

/// Icon for an app at `size` px (caller owns it). Null on failure.
pub fn icon(aumid: &str, size: i32) -> *mut c_void {
    unsafe {
        let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
            &HSTRING::from(format!("{PREFIX}{aumid}")),
            None,
        ) else {
            return null_mut();
        };
        let Ok(f) = item.cast::<IShellItemImageFactory>() else {
            return null_mut();
        };
        let Ok(bmp) = f.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY) else {
            return null_mut();
        };
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        let ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: bmp.0 as _,
        };
        let ic = CreateIconIndirect(&ii);
        DeleteObject(bmp.0 as _);
        DeleteObject(mask);
        ic
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn enumerates_packaged_apps() {
        let v = super::enumerate();
        eprintln!(
            "{} apps, e.g. {:?}",
            v.len(),
            v.iter().take(5).collect::<Vec<_>>()
        );
    }
}
