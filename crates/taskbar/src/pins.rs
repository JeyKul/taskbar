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
        let explorer = self.exe.ends_with("\\explorer.exe")
            || self
                .exe
                .starts_with("::{52205fd8-5dfb-447d-801a-d0b52f2e83e1}");
        self.exe == exe
            || (explorer && (exe.ends_with("\\tb-files.exe") || exe.ends_with("\\explorer.exe")))
    }
}

pub fn folder() -> Option<PathBuf> {
    let a = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(a).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"))
}

/// Folder listing used to notice changes (name + modified time).
pub type Stamp = Vec<(PathBuf, Option<SystemTime>)>;

pub fn stamp() -> Stamp {
    let Some(dir) = folder() else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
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
            name: p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            icon: startmenu::file_icon(p, icon_px),
            exe: common::shell::link_target(p)
                .map(|t| t.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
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
    let explorer = p.exe.ends_with("\\explorer.exe")
        || p.exe
            .starts_with("::{52205fd8-5dfb-447d-801a-d0b52f2e83e1}");
    if explorer && verb.is_none() && common::shell::sibling("tb-files.exe").is_some() {
        common::shell::open_folder(std::path::Path::new(""));
        return;
    }
    common::shell::exec(&p.path.to_string_lossy(), "", verb, None);
}

/// The program Windows opens `what` with ("http", ".mp4"): (friendly name, exe).
fn default_app(what: &str) -> Option<(String, String)> {
    use windows_sys::Win32::UI::Shell::AssocQueryStringW;
    let q = |kind: i32| -> Option<String> {
        let w = common::wide(what);
        let verb = common::wide("open");
        let mut b = [0u16; 520];
        let mut n = b.len() as u32;
        let r = unsafe {
            AssocQueryStringW(0, kind, w.as_ptr(), verb.as_ptr(), b.as_mut_ptr(), &mut n)
        };
        if r != 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&b[..(n as usize).saturating_sub(1)]);
        (!s.is_empty()).then_some(s)
    };
    let exe = q(2)?; // ASSOCSTR_EXECUTABLE
                     // Store apps have no plain exe to pin.
    if exe.to_lowercase().contains("\\windowsapps\\") || !std::path::Path::new(&exe).exists() {
        return None;
    }
    let name = q(4).unwrap_or_else(|| {
        std::path::Path::new(&exe)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }); // FRIENDLYAPPNAME
    Some((name, exe))
}

/// First run: pin the basics: Files, the default browser, the default media player
/// (once; the user may unpin them). Anything already pinned is skipped.
pub fn seed() {
    let marker = common::data_dir().join("pins-seeded-2");
    if marker.exists() {
        return;
    }
    let Some(dir) = folder() else { return };
    let _ = std::fs::create_dir_all(&dir);
    // The first version also pinned tools that belong in the Start menu: take back
    // exactly the links it made (same name, same target).
    if common::data_dir().join("pins-seeded").exists() {
        for (name, exe) in [
            ("Notepad", "notepad.exe"),
            ("Terminal", "wt.exe"),
            ("Terminal", "cmd.exe"),
            ("Task Manager", "taskmgr.exe"),
            ("Calculator", "calc.exe"),
            ("Control Panel", "tb-settings.exe"),
        ] {
            let l = dir.join(format!("{name}.lnk"));
            if common::shell::link_target(&l)
                .is_some_and(|t| t.to_string_lossy().to_lowercase().ends_with(exe))
            {
                let _ = std::fs::remove_file(&l);
            }
        }
        common::shell::notify_pins_changed();
    }
    let have: Vec<String> = stamp()
        .iter()
        .filter_map(|(p, _)| common::shell::link_target(p))
        .map(|t| t.to_string_lossy().to_lowercase())
        .collect();
    let has = |needle: &str| have.iter().any(|t| t.ends_with(needle));
    let files = common::shell::sibling("tb-files.exe")
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let explorer = has("explorer.exe")
        || has("tb-files.exe")
        || have.iter().any(|t| t.starts_with("::{52205fd8"));
    let mut list: Vec<(String, String)> = Vec::new();
    if !explorer && !files.is_empty() {
        list.push(("Files".into(), files));
    }
    for what in ["http", ".mp4"] {
        if let Some(app) = default_app(what) {
            list.push(app);
        }
    }
    for (name, target) in list {
        let t = std::path::Path::new(&target);
        let exe = t
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !t.exists() || has(&format!("\\{exe}")) {
            continue;
        }
        common::shell::make_link(t, &dir.join(format!("{name}.lnk")));
    }
    let _ = std::fs::create_dir_all(common::data_dir());
    let _ = std::fs::write(marker, "2");
}
