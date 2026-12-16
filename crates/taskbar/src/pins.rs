//! Pinned programs (Windows 7 style): the shortcuts in Windows' own pinned folder
//! `%APPDATA%\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar`, so pins
//! made under Explorer show up here too. Launching goes through ShellExecute on the
//! .lnk, which honors its "Run as administrator" flag.

use crate::startmenu;
use std::path::PathBuf;
use std::time::SystemTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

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
    // The "File Explorer" pin opens our file manager (explorer.exe started while we
    // are the shell would make itself the shell).
    let explorer = p.exe.ends_with("\\explorer.exe") || p.exe.starts_with("::{52205fd8-5dfb-447d-801a-d0b52f2e83e1}");
    if explorer && verb.is_none() && common::shell::sibling("tb-files.exe").is_some() {
        common::shell::open_folder(std::path::Path::new(""));
        return;
    }
    common::shell::exec(&p.path.to_string_lossy(), "", verb, None);
}

/// First run: pin a handful of basic programs (once; the user may unpin them).
/// Skips anything already pinned, so existing pins are never duplicated.
pub fn seed() {
    let marker = common::data_dir().join("pins-seeded");
    if marker.exists() {
        return;
    }
    let Some(dir) = folder() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let have: Vec<String> = stamp().iter().filter_map(|(p, _)| common::shell::link_target(p)).map(|t| t.to_string_lossy().to_lowercase()).collect();
    let has = |needle: &str| have.iter().any(|t| t.ends_with(needle));
    let win = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let sys = format!(r"{win}\System32");
    let wt = std::env::var("LOCALAPPDATA").map(|l| format!(r"{l}\Microsoft\WindowsApps\wt.exe")).unwrap_or_default();
    let term = if std::path::Path::new(&wt).exists() { wt } else { format!(r"{sys}\cmd.exe") };
    let files = common::shell::sibling("tb-files.exe").map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let explorer = has("explorer.exe") || has("tb-files.exe") || have.iter().any(|t| t.starts_with("::{52205fd8"));
    let mut list: Vec<(&str, String)> = Vec::new();
    if !explorer && !files.is_empty() {
        list.push(("Files", files));
    }
    list.push(("Notepad", format!(r"{win}\notepad.exe")));
    list.push(("Terminal", term));
    list.push(("Task Manager", format!(r"{sys}\Taskmgr.exe")));
    list.push(("Calculator", format!(r"{sys}\calc.exe")));
    if let Some(p) = common::shell::sibling("tb-settings.exe") {
        list.push(("Control Panel", p.to_string_lossy().into_owned()));
    }
    for (name, target) in list {
        let t = std::path::Path::new(&target);
        let exe = t.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !t.exists() || has(&format!("\\{exe}")) {
            continue;
        }
        common::shell::make_link(t, &dir.join(format!("{name}.lnk")));
    }
    let _ = std::fs::create_dir_all(common::data_dir());
    let _ = std::fs::write(marker, "1");
}