//! Pinned programs (Windows 7 style): the shortcuts in Windows' own pinned folder
//! `%APPDATA%\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar`, so pins
//! made under Explorer show up here too. Launching goes through ShellExecute on the
//! .lnk, which honors its "Run as administrator" flag.

use crate::startmenu;
use common::wide;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::time::SystemTime;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON, SW_SHOWNORMAL};

pub struct Pin {
    pub path: PathBuf,
    pub name: String,
    pub icon: HICON,
    /// Lowercased exe the shortcut starts; windows of it merge into this button.
    pub exe: String,
}

impl Pin {
    /// Whether a window of process `exe` belongs to this pin.
    pub fn owns(&self, exe: &str) -> bool {
        if self.exe.is_empty() || exe.is_empty() {
            return false;
        }
        // A "File Explorer" pin also stands for our own file manager.
        // (Its shortcut has no file target, only the shell's Explorer CLSID.)
        let explorer = self.exe.ends_with("\\explorer.exe") || self.exe.starts_with("::{52205fd8-5dfb-447d-801a-d0b52f2e83e1}");
        self.exe == exe || (explorer && (exe.ends_with("\\tb-files.exe") || exe.ends_with("\\explorer.exe")))
    }
}

pub fn folder() -> Option<PathBuf> {
    let a = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(a).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"))
}

/// Folder listing used to notice changes (name + modified time).
pub type Stamp = Vec<(PathBuf, Option<SystemTime>)>;

pub fn stamp() -> Stamp {
    let Some(dir) = folder() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Stamp = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .map(|p| {
            let t = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, t)
        })
        .collect();
    v.sort();
    v
}

pub fn load(st: &Stamp, icon_px: i32) -> Vec<Pin> {
    st.iter()
        .map(|(p, _)| Pin {
            name: p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            icon: startmenu::file_icon(p, icon_px),
            exe: common::shell::link_target(p).map(|t| t.to_string_lossy().to_lowercase()).unwrap_or_default(),
            path: p.clone(),
        })
        .collect()
}

pub fn free(pins: &mut Vec<Pin>) {
    for p in pins.drain(..) {
        if !p.icon.is_null() {
            unsafe { DestroyIcon(p.icon) };
        }
    }
}

/// `verb`: None = default (honors the link's own run-as flag), Some("runas") = elevate.
pub fn launch(p: &Pin, verb: Option<&str>) {
    let f = wide(&p.path.to_string_lossy());
    let v = verb.map(wide);
    unsafe { ShellExecuteW(null_mut(), v.as_ref().map_or(null(), |v| v.as_ptr()), f.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

/// Unpin = remove the shortcut from the pinned folder (only that .lnk).
pub fn unpin(p: &Pin) {
    let _ = std::fs::remove_file(&p.path);
}
