//! "Open folders in Files instead of Windows Explorer": per-user (HKCU) verbs, the same
//! way other file managers do it, so any program that opens a folder, a drive or
//! "File Explorer" through the shell gets tb-files. Turning it off deletes exactly the
//! keys written here; HKLM and Explorer itself are never touched.

use crate::wide;
use std::path::Path;
use std::ptr::null_mut;
use windows_sys::Win32::System::Registry::*;

const VERB: &str = "openinfiles";
/// "File Explorer" (Win+E, the File Explorer pin, `shell:::{...}`).
const EXPLORER_CLSID: &str =
    r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow";

fn set_str(root: &str, name: Option<&str>, val: &str) -> bool {
    let k = wide(root);
    let n = name.map(wide);
    let v = wide(val);
    unsafe {
        let mut h: HKEY = null_mut();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut h,
            null_mut(),
        ) != 0
        {
            return false;
        }
        let r = RegSetValueExW(
            h,
            n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
            0,
            REG_SZ,
            v.as_ptr() as *const u8,
            (v.len() * 2) as u32,
        );
        RegCloseKey(h);
        r == 0
    }
}

fn get_str(key: &str, name: Option<&str>) -> Option<String> {
    let k = wide(key);
    let n = name.map(wide);
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr() as _,
            &mut len,
        )
    };
    if r != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&buf[..n]))
}

fn delete_tree(key: &str) {
    let k = wide(key);
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
}

fn delete_value(key: &str, name: Option<&str>) {
    let k = wide(key);
    let n = name.map(wide);
    unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()),
        )
    };
}

/// Is tb-files the default for folders?
pub fn is_default() -> bool {
    get_str(r"Software\Classes\Directory\shell", None).is_some_and(|v| v == VERB)
}

/// Make `files_exe` the folder handler (on) or restore Windows' defaults (off).
pub fn set_default(on: bool, files_exe: &Path) -> bool {
    let exe = files_exe.to_string_lossy();
    let mut ok = true;
    for class in ["Directory", "Drive"] {
        let shell = format!(r"Software\Classes\{class}\shell");
        if on {
            ok &= set_str(&format!(r"{shell}\{VERB}"), None, "Open in Files");
            ok &= set_str(
                &format!(r"{shell}\{VERB}\command"),
                None,
                &format!("\"{exe}\" \"%1\""),
            );
            ok &= set_str(&shell, None, VERB);
        } else {
            delete_tree(&format!(r"{shell}\{VERB}"));
            if get_str(&shell, None).is_some_and(|v| v == VERB) {
                delete_value(&shell, None);
            }
        }
    }
    if on {
        ok &= set_str(
            &format!(r"{EXPLORER_CLSID}\command"),
            None,
            &format!("\"{exe}\""),
        );
        ok &= set_str(
            &format!(r"{EXPLORER_CLSID}\command"),
            Some("DelegateExecute"),
            "",
        );
    } else {
        delete_tree(EXPLORER_CLSID);
    }
    // Tell the shell the associations changed (SHCNE_ASSOCCHANGED).
    unsafe {
        windows_sys::Win32::UI::Shell::SHChangeNotify(
            0x0800_0000,
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    ok
}
