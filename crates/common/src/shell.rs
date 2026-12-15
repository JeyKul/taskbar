//! Shell glue shared by the taskbar, Start menu and Files: open folders in tb-files,
//! create shortcuts, pin/unpin. Pins live in Windows' own pinned folders, so they
//! survive switching between this shell and Explorer.

use crate::wide;
use std::path::{Path, PathBuf};
use windows::core::{Interface, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowW, PostMessageW, RegisterWindowMessageW};

/// `name` next to the running exe, if present (all tb-*.exe ship in one folder).
pub fn sibling(name: &str) -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name(name);
    p.exists().then_some(p)
}

/// Lets the process we are about to start (or signal) take the foreground.
pub fn allow_foreground() {
    unsafe { AllowSetForegroundWindow(u32::MAX) }; // ASFW_ANY
}

/// Opens a folder in tb-files (empty path = Computer); Explorer if tb-files is missing.
pub fn open_folder(p: &Path) {
    allow_foreground();
    if let Some(exe) = sibling("tb-files.exe") {
        let mut c = std::process::Command::new(exe);
        if !p.as_os_str().is_empty() {
            c.arg(p);
        }
        if c.spawn().is_ok() {
            return;
        }
    }
    let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
}

/// Writes a .lnk at `link` pointing to `target`.
pub fn make_link(target: &Path, link: &Path) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(sl) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
        if sl.SetPath(&HSTRING::from(target.to_string_lossy().as_ref())).is_err() {
            return false;
        }
        if let Some(d) = target.parent() {
            let _ = sl.SetWorkingDirectory(&HSTRING::from(d.to_string_lossy().as_ref()));
        }
        let Ok(pf) = sl.cast::<IPersistFile>() else { return false };
        pf.Save(&HSTRING::from(link.to_string_lossy().as_ref()), true).is_ok()
    }
}

fn pinned(kind: &str) -> Option<PathBuf> {
    let a = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(a).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned").join(kind))
}

/// `...\User Pinned\TaskBar`
pub fn taskbar_pins() -> Option<PathBuf> {
    pinned("TaskBar")
}

/// `...\User Pinned\StartMenu`
pub fn start_pins() -> Option<PathBuf> {
    pinned("StartMenu")
}

/// Shortcut name a pin of `src` gets: the .lnk's own name, else "<stem>.lnk".
fn link_name(src: &Path) -> String {
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Shortcut".into());
    format!("{stem}.lnk")
}

pub fn is_pinned(dir: &Path, src: &Path) -> bool {
    if src.parent() == Some(dir) {
        return true;
    }
    dir.join(link_name(src)).exists()
}

/// Pin `src` (a .lnk is copied, anything else gets a new shortcut) into `dir`.
pub fn pin(dir: &Path, src: &Path) -> bool {
    let _ = std::fs::create_dir_all(dir);
    let dst = dir.join(link_name(src));
    let ok = if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        std::fs::copy(src, &dst).is_ok()
    } else {
        make_link(src, &dst)
    };
    notify_pins_changed();
    ok
}

pub fn unpin(dir: &Path, src: &Path) {
    let p = if src.parent() == Some(dir) { src.to_path_buf() } else { dir.join(link_name(src)) };
    let _ = std::fs::remove_file(p);
    notify_pins_changed();
}

/// Tells our taskbar (either class name) to reload pins now.
pub fn notify_pins_changed() {
    unsafe {
        let m = RegisterWindowMessageW(wide("TbPinsChanged").as_ptr());
        for c in ["Shell_TrayWnd", "Tb_TrayWnd"] {
            let h = FindWindowW(wide(c).as_ptr(), std::ptr::null());
            if !h.is_null() {
                PostMessageW(h, m, 0, 0);
            }
        }
    }
}

/// Is `p` something you can pin (a program or shortcut)?
pub fn pinnable(p: &Path) -> bool {
    p.extension().is_some_and(|e| ["exe", "lnk", "bat", "cmd", "msc"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}
