//! Apps: Installed apps (uninstall) and Startup (Task Manager compatible on/off).

use super::{exec, msg, Act, Go, Page};
use crate::ui::*;
use common::reg;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER as HKCU, HKEY_LOCAL_MACHINE as HKLM,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_YESNO};

// ---------------------------------------------------------------- Installed apps

struct App {
    name: String,
    publisher: String,
    version: String,
    size_kb: u32,
    uninstall: String,
}

pub struct Installed {
    apps: Vec<App>,
    by_size: bool,
}

const UNINSTALL: [(HKEY, &str); 3] = [
    (HKLM, r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
    (
        HKLM,
        r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ),
    (HKCU, r"Software\Microsoft\Windows\CurrentVersion\Uninstall"),
];

fn load_apps() -> Vec<App> {
    let mut out: Vec<App> = Vec::new();
    for (root, base) in UNINSTALL {
        for sk in reg::subkeys(root, base) {
            let k = format!(r"{base}\{sk}");
            let name = reg::sz(root, &k, "DisplayName");
            let uninstall = reg::sz(root, &k, "UninstallString");
            if name.is_empty()
                || uninstall.is_empty()
                || reg::dw(root, &k, "SystemComponent") == Some(1)
                || !reg::sz(root, &k, "ParentKeyName").is_empty()
            {
                continue;
            }
            let rt = reg::sz(root, &k, "ReleaseType");
            if rt == "Update" || rt == "Hotfix" || rt == "Security Update" {
                continue;
            }
            if out.iter().any(|a| a.name == name) {
                continue;
            }
            out.push(App {
                name,
                publisher: reg::sz(root, &k, "Publisher"),
                version: reg::sz(root, &k, "DisplayVersion"),
                size_kb: reg::dw(root, &k, "EstimatedSize").unwrap_or(0),
                uninstall,
            });
        }
    }
    out
}

fn size(kb: u32) -> String {
    match kb {
        0 => String::new(),
        k if k >= 1024 * 1024 => format!("{:.1} GB", k as f64 / 1048576.0),
        k if k >= 1024 => format!("{:.0} MB", k as f64 / 1024.0),
        k => format!("{k} KB"),
    }
}

/// Split a command line into program and arguments.
pub fn split_cmd(c: &str) -> (String, String) {
    let c = c.trim();
    if let Some(rest) = c.strip_prefix('"') {
        if let Some(e) = rest.find('"') {
            return (rest[..e].to_string(), rest[e + 1..].trim().to_string());
        }
    }
    let low = c.to_lowercase();
    if let Some(e) = low.find(".exe") {
        return (c[..e + 4].to_string(), c[e + 4..].trim().to_string());
    }
    match c.split_once(' ') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (c.to_string(), String::new()),
    }
}

impl Installed {
    pub fn new() -> Self {
        let mut s = Installed {
            apps: load_apps(),
            by_size: false,
        };
        s.sort();
        s
    }
    fn sort(&mut self) {
        if self.by_size {
            self.apps.sort_by(|a, b| b.size_kb.cmp(&a.size_kb));
        } else {
            self.apps.sort_by_key(|a| a.name.to_lowercase());
        }
    }
}

impl Page for Installed {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![
            card(
                1,
                '\u{E8CB}',
                "Sort by",
                format!("{} apps", self.apps.len()),
                Ctl::Choice(vec!["Name".into(), "Size".into()], self.by_size as usize),
            ),
            card(
                2,
                '\u{E713}',
                "Store apps and optional features",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            head("Apps"),
        ];
        for (i, a) in self.apps.iter().enumerate() {
            let sub = [a.publisher.as_str(), a.version.as_str(), &size(a.size_kb)]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("  \u{00B7}  ");
            r.push(card(
                100 + i as u32,
                '\u{E71D}',
                a.name.clone(),
                sub,
                Ctl::Button("Uninstall".into()),
            ));
        }
        r
    }

    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, Act::Choose(i)) => {
                self.by_size = i == 1;
                self.sort();
                Go::Refresh
            }
            (2, _) => {
                exec("ms-settings:appsfeatures");
                Go::None
            }
            (k, Act::Click) if k >= 100 => {
                let Some(app) = self.apps.get((k - 100) as usize) else {
                    return Go::None;
                };
                if msg(
                    h,
                    &format!(
                        "Uninstall \"{}\"?\n\nIts own uninstaller opens next.",
                        app.name
                    ),
                    MB_YESNO | MB_ICONQUESTION,
                ) == IDYES
                {
                    let (f, args) = split_cmd(&app.uninstall);
                    if !common::shell::exec(&f, &args, Some("open"), None) {
                        msg(h, "Could not start the uninstaller.", 0x30);
                    }
                }
                Go::None
            }
            _ => Go::None,
        }
    }
}

// ---------------------------------------------------------------- Startup

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";

struct Entry {
    name: String,
    cmd: String,
    /// StartupApproved subkey and the hive the item lives in.
    sub: &'static str,
    root: HKEY,
}

pub struct Startup {
    items: Vec<Entry>,
}

fn enabled(e: &Entry) -> bool {
    // Disabled = odd first byte in either hive (what Task Manager writes; our host reads both).
    for root in [HKCU, HKLM] {
        if let Some(b) = reg::bin(root, &format!(r"{APPROVED}\{}", e.sub), &e.name) {
            if b.first().is_some_and(|x| x & 1 != 0) {
                return false;
            }
        }
    }
    true
}

fn set_enabled(e: &Entry, on: bool) -> bool {
    let mut data = [0u8; 12];
    data[0] = if on { 2 } else { 3 };
    if !on {
        let mut ft = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut ft) };
        let v = (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64;
        data[4..].copy_from_slice(&v.to_le_bytes());
    }
    let key = format!(r"{APPROVED}\{}", e.sub);
    // The item's own hive first (HKLM needs admin), then the user's hive.
    let _ = reg::set_bin(e.root, &key, &e.name, &data);
    if on {
        if reg::bin(HKCU, &key, &e.name).is_some() {
            reg::set_bin(HKCU, &key, &e.name, &data);
        }
    } else if enabled(e) {
        reg::set_bin(HKCU, &key, &e.name, &data);
    }
    enabled(e) == on
}

fn load_startup() -> Vec<Entry> {
    let mut out = Vec::new();
    for (root, key, sub) in [
        (HKCU, RUN, "Run"),
        (HKLM, RUN, "Run"),
        (HKLM, RUN32, "Run32"),
    ] {
        for name in reg::values(root, key) {
            if name.is_empty() {
                continue;
            }
            let cmd = reg::sz(root, key, &name);
            out.push(Entry {
                name,
                cmd,
                sub,
                root,
            });
        }
    }
    for (var, root) in [("APPDATA", HKCU), ("ProgramData", HKLM)] {
        let Some(d) = std::env::var_os(var) else {
            continue;
        };
        let dir =
            std::path::PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for f in rd.flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            out.push(Entry {
                name,
                cmd: f.path().to_string_lossy().into_owned(),
                sub: "StartupFolder",
                root,
            });
        }
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

impl Startup {
    pub fn new() -> Self {
        Startup {
            items: load_startup(),
        }
    }
}

impl Page for Startup {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![note("Apps that start when you sign in. Turning one off here is the same as in Task Manager.")];
        if self.items.is_empty() {
            r.push(note("No startup apps."));
        }
        for (i, e) in self.items.iter().enumerate() {
            let title = e.name.trim_end_matches(".lnk").to_string();
            r.push(card(
                100 + i as u32,
                '\u{E7B5}',
                title,
                e.cmd.clone(),
                Ctl::Toggle(enabled(e)),
            ));
        }
        r.push(head("Related"));
        r.push(card(1, '\u{E8B7}', "Open the Startup folder", "", Ctl::Ext));
        r
    }
    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, _) => {
                exec("shell:startup");
                Go::None
            }
            (k, Act::Toggle(on)) if k >= 100 => {
                if let Some(e) = self.items.get((k - 100) as usize) {
                    if !set_enabled(e, on) {
                        msg(
                            h,
                            "Could not change this one (it may need administrator rights).",
                            0x30,
                        );
                    }
                }
                Go::Refresh
            }
            _ => Go::None,
        }
    }
}
