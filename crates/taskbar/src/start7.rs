//! Windows 7 style Start menu.
//!
//! Left (white): pinned programs, frequently used programs, "All Programs" (an inline
//! tree of the Start Menu\Programs folders) and the search box. Typing searches
//! programs, settings (the tb-settings catalogue) and files (search.rs, on a worker
//! thread). Right (dark): user folders, Computer, Control Panel, Devices and Printers,
//! Run, and the Shut down button with its arrow menu.
//!
//! State is in a thread-local, borrowed only for short sections: anything that can
//! send a message back to this window (SetWindowText, ShowWindow, menus, launching)
//! runs outside the borrow.

use crate::{apps, search, settings_items as si, startmenu};
use common::{shell, wide};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Shutdown::{ExitWindowsEx, LockWorkStation, EWX_LOGOFF};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, SHGetKnownFolderPath,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "TbStartMenu";
const W: i32 = 400;
const H: i32 = 540;
const LW: i32 = 252;
const WM_FILES: u32 = WM_APP + 1;
const TIMER_SEARCH: usize = 1;
const EN_CHANGE: u32 = 0x300;
const EM_SETCUEBANNER: u32 = 0x1501;
const WM_MOUSELEAVE: u32 = 0x2A3;

const fn rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}
const GLASS_TOP: u32 = rgb(0x2C5179);
const GLASS_BOT: u32 = rgb(0x132840);
const EDGE: u32 = rgb(0x0B1828);
const PANEL_LINE: u32 = rgb(0x8FA6BF);
const SEL_FILL: u32 = rgb(0xDCEBFC);
const SEL_LINE: u32 = rgb(0x7DA2CE);
const TEXT: u32 = rgb(0x000000);
const HEAD: u32 = rgb(0x1E395B);
const SEP: u32 = rgb(0xD6DFE8);
const LINK_FILL: u32 = rgb(0x3D6A98);
const LINK_LINE: u32 = rgb(0x7FA7D0);
const WHITE: u32 = rgb(0xFFFFFF);

#[derive(Clone)]
enum Act {
    File(PathBuf),
    Folder(PathBuf),
    Setting(usize),
    Cmd(String, String),
    Run,
}

#[derive(Clone, Default)]
struct Row {
    text: String,
    act: Option<Act>,
    icon: Option<PathBuf>,
    big: bool,
    header: bool,
    sep: bool,
    depth: i32,
    /// All Programs folder row: key into `expanded`.
    tree: Option<PathBuf>,
    frequent: bool,
    /// Dim prefix before the text (file results: the last two folders).
    hint: String,
}

impl Row {
    fn item(text: String, act: Act, icon: Option<PathBuf>, big: bool) -> Row {
        Row {
            text,
            act: Some(act),
            icon,
            big,
            ..Default::default()
        }
    }
    fn header(text: &str) -> Row {
        Row {
            text: text.into(),
            header: true,
            ..Default::default()
        }
    }
    fn sep() -> Row {
        Row {
            sep: true,
            ..Default::default()
        }
    }
    fn selectable(&self) -> bool {
        !self.header && !self.sep
    }
    fn path(&self) -> Option<&Path> {
        match &self.act {
            Some(Act::File(p)) => Some(p),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Home,
    All,
    Search,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    None,
    Row(usize),
    Toggle,
    Link(usize),
    Power,
    Arrow,
}

struct Node {
    name: String,
    path: PathBuf,
    dir: bool,
    kids: Vec<Node>,
}

struct St {
    h: HWND,
    edit: HWND,
    dpi: u32,
    font: HFONT,
    bold: HFONT,
    big: HFONT,
    glyph: HFONT,
    mode: Mode,
    rows: Vec<Row>,
    sel: Option<usize>,
    hot: Hit,
    tracking: bool,
    scroll: i32,
    tree: Vec<Node>,
    expanded: HashSet<PathBuf>,
    progs: Vec<(String, PathBuf)>,
    files: Vec<PathBuf>,
    gen: u32,
    query: String,
    icons: HashMap<(PathBuf, i32), HICON>,
    links: Vec<(String, Act)>,
    hidden_at: u64,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT {
        left: l,
        top: t,
        right: rr,
        bottom: b,
    }
}
fn inside(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

// ---------- data ----------

fn known(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    let mut p = null_mut();
    unsafe {
        if SHGetKnownFolderPath(id, 0, null_mut(), &mut p) < 0 || p.is_null() {
            return None;
        }
        let n = (0..).take_while(|&i| *p.add(i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        CoTaskMemFree(p as _);
        Some(PathBuf::from(s))
    }
}

/// Name shown for a program path.
fn disp(p: &Path) -> String {
    if let Some(id) = p.to_str().and_then(|s| s.strip_prefix(apps::PREFIX)) {
        return apps::name_of(id).unwrap_or_else(|| id.to_string());
    }
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ext == "exe" {
        match stem.to_lowercase().as_str() {
            "tb-files" => return "Files".into(),
            "tb-settings" => return "Settings".into(),
            "cmd" => return "Command Prompt".into(),
            "notepad" => return "Notepad".into(),
            "taskmgr" => return "Task Manager".into(),
            "regedit" => return "Registry Editor".into(),
            "mspaint" => return "Paint".into(),
            _ => {}
        }
    }
    if ext == "lnk" || ext == "url" || ext == "exe" {
        stem
    } else {
        p.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

fn build_tree(dirs: &[PathBuf]) -> Vec<Node> {
    let mut folders: Vec<(String, Vec<PathBuf>)> = Vec::new();
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") || startmenu::hidden(&p) {
                continue;
            }
            if p.is_dir() {
                match folders.iter_mut().find(|f| f.0.eq_ignore_ascii_case(&name)) {
                    Some(f) => f.1.push(p),
                    None => folders.push((name, vec![p])),
                }
            } else {
                let n = disp(&p);
                if !files.iter().any(|f| f.0.eq_ignore_ascii_case(&n)) {
                    files.push((n, p));
                }
            }
        }
    }
    files.sort_by_key(|f| f.0.to_lowercase());
    folders.sort_by_key(|f| f.0.to_lowercase());
    let mut out: Vec<Node> = files
        .into_iter()
        .map(|(name, path)| Node {
            name,
            path,
            dir: false,
            kids: Vec::new(),
        })
        .collect();
    for (name, paths) in folders {
        let kids = build_tree(&paths);
        out.push(Node {
            name,
            path: paths[0].clone(),
            dir: true,
            kids,
        });
    }
    out
}

fn collect(nodes: &[Node], out: &mut Vec<(String, PathBuf)>) {
    for n in nodes {
        if n.dir {
            collect(&n.kids, out);
        } else if !out.iter().any(|o| o.0.eq_ignore_ascii_case(&n.name)) {
            out.push((n.name.clone(), n.path.clone()));
        }
    }
}

fn flatten(nodes: &[Node], depth: i32, expanded: &HashSet<PathBuf>, rows: &mut Vec<Row>) {
    for n in nodes {
        if n.dir {
            let open = expanded.contains(&n.path);
            rows.push(Row {
                text: n.name.clone(),
                icon: Some(n.path.clone()),
                depth,
                tree: Some(n.path.clone()),
                ..Default::default()
            });
            if open {
                flatten(&n.kids, depth + 1, expanded, rows);
            }
        } else {
            let mut row = Row::item(
                n.name.clone(),
                Act::File(n.path.clone()),
                Some(n.path.clone()),
                false,
            );
            row.depth = depth;
            rows.push(row);
        }
    }
}

fn mru_file() -> PathBuf {
    common::data_dir().join("start-mru.txt")
}
fn mru_load() -> Vec<(u32, PathBuf)> {
    std::fs::read_to_string(mru_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (c, p) = l.split_once('\t')?;
            Some((c.parse().ok()?, PathBuf::from(p)))
        })
        .collect()
}
fn mru_save(v: &[(u32, PathBuf)]) {
    let _ = std::fs::create_dir_all(common::data_dir());
    let s: String = v
        .iter()
        .map(|(c, p)| format!("{c}\t{}\n", p.display()))
        .collect();
    let _ = std::fs::write(mru_file(), s);
}
fn mru_bump(p: &Path) {
    let mut v = mru_load();
    match v.iter_mut().find(|e| e.1 == p) {
        Some(e) => e.0 += 1,
        None => v.push((1, p.to_path_buf())),
    }
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.truncate(40);
    mru_save(&v);
}
fn mru_remove(p: &Path) {
    let mut v = mru_load();
    v.retain(|e| e.1 != p);
    mru_save(&v);
}

fn is_program(p: &Path) -> bool {
    if is_app(p) {
        return true;
    }
    p.extension().is_some_and(|e| {
        ["lnk", "exe", "msc", "bat", "cmd"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}

fn is_app(p: &Path) -> bool {
    p.to_str().is_some_and(|s| s.starts_with(apps::PREFIX))
}

fn sys_dir() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()))
}

fn home_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    let mut pinned: Vec<PathBuf> = Vec::new();
    if let Some(dir) = shell::start_pins() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            pinned = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")))
                .collect();
        }
    }
    pinned.sort_by_key(|p| disp(p).to_lowercase());
    for p in &pinned {
        rows.push(Row::item(
            disp(p),
            Act::File(p.clone()),
            Some(p.clone()),
            true,
        ));
    }
    let mut freq: Vec<PathBuf> = mru_load()
        .into_iter()
        .map(|e| e.1)
        .filter(|p| is_app(p) || p.exists())
        .collect();
    if freq.is_empty() {
        freq = [
            shell::sibling("tb-files.exe"),
            shell::sibling("tb-settings.exe"),
            Some(sys_dir().join(r"System32\cmd.exe")),
            Some(sys_dir().join(r"System32\notepad.exe")),
        ]
        .into_iter()
        .flatten()
        .filter(|p| p.exists())
        .collect();
    }
    let names: Vec<String> = pinned.iter().map(|p| disp(p).to_lowercase()).collect();
    let freq: Vec<PathBuf> = freq
        .into_iter()
        .filter(|p| !names.contains(&disp(p).to_lowercase()))
        .take(10)
        .collect();
    if !pinned.is_empty() && !freq.is_empty() {
        rows.push(Row::sep());
    }
    for p in freq {
        let mut row = Row::item(disp(&p), Act::File(p.clone()), Some(p), true);
        row.frequent = true;
        rows.push(row);
    }
    rows
}

fn links() -> Vec<(String, Act)> {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "User".into());
    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut v = vec![(user, Act::Folder(profile))];
    for (name, id) in [
        ("Documents", &FOLDERID_Documents),
        ("Pictures", &FOLDERID_Pictures),
        ("Music", &FOLDERID_Music),
        ("Downloads", &FOLDERID_Downloads),
    ] {
        if let Some(p) = known(id) {
            v.push((name.into(), Act::Folder(p)));
        }
    }
    v.push(("Computer".into(), Act::Folder(PathBuf::new())));
    v.push((
        "Control Panel".into(),
        match shell::sibling("tb-settings.exe") {
            Some(p) => Act::File(p),
            None => Act::Cmd("control.exe".into(), String::new()),
        },
    ));
    v.push((
        "Devices and Printers".into(),
        Act::Cmd("ms-settings:devices".into(), String::new()),
    ));
    v.push(("Run...".into(), Act::Run));
    v
}

/// Group gaps in the right column: before Computer, before Control Panel, before Run.
fn link_gap_before(label: &str) -> bool {
    matches!(label, "Computer" | "Control Panel" | "Run...")
}

fn score(name: &str, words: &[String]) -> Option<u32> {
    let low = name.to_lowercase();
    if !words.iter().all(|w| low.contains(w.as_str())) {
        return None;
    }
    let first = &words[0];
    Some(if low.starts_with(first.as_str()) {
        0
    } else if low
        .split(|c: char| !c.is_alphanumeric())
        .any(|t| t.starts_with(first.as_str()))
    {
        1
    } else {
        2
    })
}

impl St {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }

    // ---- layout ----
    fn panel(&self) -> RECT {
        r(self.s(6), self.s(6), self.s(LW), self.s(H - 46))
    }
    fn list_rect(&self) -> RECT {
        let p = self.panel();
        r(
            p.left + self.s(4),
            p.top + self.s(5),
            p.right - self.s(4),
            p.bottom - self.s(44),
        )
    }
    fn toggle_rect(&self) -> RECT {
        let p = self.panel();
        r(
            p.left + self.s(5),
            p.bottom - self.s(38),
            p.right - self.s(5),
            p.bottom - self.s(8),
        )
    }
    fn search_rect(&self) -> RECT {
        r(self.s(10), self.s(H - 38), self.s(LW), self.s(H - 10))
    }
    fn link_rect(&self, i: usize) -> RECT {
        let mut y = self.s(10);
        for k in 0..i {
            y += self.s(if k == 0 { 40 } else { 30 });
            if self.links.get(k + 1).is_some_and(|l| link_gap_before(&l.0)) {
                y += self.s(10);
            }
        }
        let h = self.s(if i == 0 { 36 } else { 28 });
        r(self.s(LW + 10), y, self.s(W - 10), y + h)
    }
    fn power_rect(&self) -> RECT {
        r(
            self.s(LW + 14),
            self.s(H - 38),
            self.s(LW + 96),
            self.s(H - 10),
        )
    }
    fn arrow_rect(&self) -> RECT {
        let p = self.power_rect();
        r(p.right, p.top, p.right + self.s(24), p.bottom)
    }
    fn row_h(&self, row: &Row) -> i32 {
        self.s(if row.sep {
            9
        } else if row.big {
            40
        } else {
            24
        })
    }
    fn row_top(&self, i: usize) -> i32 {
        self.rows[..i].iter().map(|r| self.row_h(r)).sum::<i32>()
    }
    fn row_rect(&self, i: usize) -> RECT {
        let l = self.list_rect();
        let y = l.top + self.row_top(i) - self.scroll;
        r(l.left, y, l.right, y + self.row_h(&self.rows[i]))
    }
    fn content_h(&self) -> i32 {
        self.row_top(self.rows.len())
    }
    fn clamp_scroll(&mut self) {
        let l = self.list_rect();
        let max = (self.content_h() - (l.bottom - l.top)).max(0);
        self.scroll = self.scroll.clamp(0, max);
    }
    fn ensure_visible(&mut self, i: usize) {
        let l = self.list_rect();
        let top = self.row_top(i);
        let h = self.row_h(&self.rows[i]);
        if top < self.scroll {
            self.scroll = top;
        } else if top + h > self.scroll + (l.bottom - l.top) {
            self.scroll = top + h - (l.bottom - l.top);
        }
        self.clamp_scroll();
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        let l = self.list_rect();
        if inside(&l, x, y) {
            for i in 0..self.rows.len() {
                if self.rows[i].selectable() && inside(&self.row_rect(i), x, y) {
                    return Hit::Row(i);
                }
            }
            return Hit::None;
        }
        if self.mode != Mode::Search && inside(&self.toggle_rect(), x, y) {
            return Hit::Toggle;
        }
        for i in 0..self.links.len() {
            if inside(&self.link_rect(i), x, y) {
                return Hit::Link(i);
            }
        }
        if inside(&self.power_rect(), x, y) {
            return Hit::Power;
        }
        if inside(&self.arrow_rect(), x, y) {
            return Hit::Arrow;
        }
        Hit::None
    }

    // ---- modes ----
    fn set_rows(&mut self, rows: Vec<Row>, sel_first: bool) {
        self.rows = rows;
        self.scroll = 0;
        self.sel = if sel_first {
            self.rows.iter().position(Row::selectable)
        } else {
            None
        };
        unsafe { InvalidateRect(self.h, null(), 0) };
    }

    fn rebuild(&mut self) {
        match self.mode {
            Mode::Home => self.set_rows(home_rows(), false),
            Mode::All => {
                let mut rows = Vec::new();
                flatten(&self.tree, 0, &self.expanded, &mut rows);
                let sel = self.sel;
                let scroll = self.scroll;
                self.set_rows(rows, false);
                self.sel = sel.filter(|&i| i < self.rows.len());
                self.scroll = scroll;
                self.clamp_scroll();
            }
            Mode::Search => {
                let rows = self.search_rows();
                self.set_rows(rows, true);
            }
        }
    }

    fn search_rows(&self) -> Vec<Row> {
        let words: Vec<String> = self
            .query
            .to_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let mut rows = Vec::new();
        if words.is_empty() {
            return rows;
        }
        // Programs: Start menu entries, plus `<query>.exe` from System32 / Windows.
        let mut progs: Vec<(u32, &String, &PathBuf)> = self
            .progs
            .iter()
            .filter_map(|(n, p)| {
                // Store apps also match on their app id ("Editor" is Microsoft.WindowsNotepad).
                let by_id = || {
                    p.to_str()
                        .filter(|_| is_app(p))
                        .and_then(|id| score(id, &words))
                        .map(|s| s + 3)
                };
                score(n, &words).or_else(by_id).map(|s| (s, n, p))
            })
            .collect();
        progs.sort_by_key(|(s, n, _)| (*s, n.to_lowercase()));
        let mut prog_rows: Vec<Row> = progs
            .iter()
            .take(10)
            .map(|(_, n, p)| {
                Row::item(
                    (*n).clone(),
                    Act::File((*p).clone()),
                    Some((*p).clone()),
                    false,
                )
            })
            .collect();
        if words.len() == 1 && words[0].chars().all(|c| c.is_ascii_alphanumeric()) {
            for d in [sys_dir().join("System32"), sys_dir()] {
                let exe = d.join(format!("{}.exe", words[0]));
                if exe.exists() {
                    prog_rows.insert(
                        0,
                        Row::item(
                            format!("{}.exe", words[0]),
                            Act::File(exe.clone()),
                            Some(exe),
                            false,
                        ),
                    );
                    break;
                }
            }
        }
        if !prog_rows.is_empty() {
            rows.push(Row::header(&format!("Programs ({})", prog_rows.len())));
            rows.extend(prog_rows);
        }
        // Settings.
        let cp = sys_dir().join(r"System32\control.exe");
        let mut sets: Vec<(u32, usize)> = si::ITEMS
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                let hay = format!("{} {}", it.name, it.words);
                score(&hay, &words).map(|s| (s.min(score(it.name, &words).unwrap_or(9)), i))
            })
            .collect();
        sets.sort_by_key(|&(s, i)| (s, si::ITEMS[i].name));
        if !sets.is_empty() {
            rows.push(Row::header(&format!("Control Panel ({})", sets.len())));
            for (_, i) in sets.into_iter().take(6) {
                rows.push(Row::item(
                    si::ITEMS[i].name.into(),
                    Act::Setting(i),
                    Some(cp.clone()),
                    false,
                ));
            }
        }
        // Files (arrive asynchronously).
        if !self.files.is_empty() {
            rows.push(Row::header(&format!("Files ({})", self.files.len())));
            for p in &self.files {
                let act = if p.is_dir() {
                    Act::Folder(p.clone())
                } else {
                    Act::File(p.clone())
                };
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut row = Row::item(name, act, Some(p.clone()), false);
                row.hint = short_dir(p);
                rows.push(row);
            }
        }
        if rows.is_empty() {
            rows.push(Row::header("No items match your search."));
        }
        rows
    }

    fn icon(&mut self, p: &Path, size: i32) -> HICON {
        let key = (p.to_path_buf(), size);
        if let Some(&h) = self.icons.get(&key) {
            return h;
        }
        let h = match p.to_str().and_then(|s| s.strip_prefix(apps::PREFIX)) {
            Some(id) => apps::icon(id, size),
            None => startmenu::file_icon(p, size),
        };
        self.icons.insert(key, h);
        h
    }

    fn move_sel(&mut self, down: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let mut i = match self.sel {
            Some(i) => i as isize,
            None if down => -1,
            None => n as isize,
        };
        loop {
            i += if down { 1 } else { -1 };
            if i < 0 || i >= n as isize {
                return;
            }
            if self.rows[i as usize].selectable() {
                self.sel = Some(i as usize);
                self.ensure_visible(i as usize);
                unsafe { InvalidateRect(self.h, null(), 0) };
                return;
            }
        }
    }

    // ---- paint ----
    fn paint(&mut self, dc: HDC, cw: i32, ch: i32) {
        unsafe {
            vgrad(dc, r(0, 0, cw, ch), GLASS_TOP, GLASS_BOT);
            frame(dc, r(0, 0, cw, ch), EDGE);
            SetBkMode(dc, TRANSPARENT as _);
            let one = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;

            // Left panel.
            let p = self.panel();
            round(dc, p, self.s(3), WHITE, PANEL_LINE);
            let l = self.list_rect();
            let saved = SaveDC(dc);
            IntersectClipRect(dc, l.left, l.top, l.right, l.bottom);
            for i in 0..self.rows.len() {
                let rc = self.row_rect(i);
                if rc.bottom < l.top || rc.top > l.bottom {
                    continue;
                }
                let row = self.rows[i].clone();
                if row.sep {
                    let m = (rc.top + rc.bottom) / 2;
                    fill(
                        dc,
                        r(rc.left + self.s(8), m, rc.right - self.s(8), m + 1),
                        SEP,
                    );
                    continue;
                }
                if row.header {
                    text(
                        dc,
                        self.bold,
                        HEAD,
                        &row.text,
                        r(rc.left + self.s(6), rc.top, rc.right, rc.bottom),
                        one,
                    );
                    fill(
                        dc,
                        r(
                            rc.left + self.s(6),
                            rc.bottom - self.s(3),
                            rc.right - self.s(6),
                            rc.bottom - self.s(2),
                        ),
                        SEP,
                    );
                    continue;
                }
                if self.sel == Some(i) || self.hot == Hit::Row(i) {
                    round(
                        dc,
                        r(rc.left, rc.top + 1, rc.right, rc.bottom - 1),
                        self.s(3),
                        SEL_FILL,
                        SEL_LINE,
                    );
                }
                let size = self.s(if row.big { 32 } else { 16 });
                let ix = rc.left + self.s(6) + row.depth * self.s(16);
                if let Some(ip) = &row.icon {
                    let ic = self.icon(ip, size);
                    if !ic.is_null() {
                        DrawIconEx(
                            dc,
                            ix,
                            rc.top + (rc.bottom - rc.top - size) / 2,
                            ic,
                            size,
                            size,
                            0,
                            null_mut(),
                            DI_NORMAL,
                        );
                    }
                }
                let mut left = ix + size + self.s(8);
                let right = rc.right - self.s(4);
                if !row.hint.is_empty() {
                    // `parent\folder\` dimmed, then the name. The name always shows in full;
                    // the folder part gets what is left (shortened with '...').
                    let nw = text_width(dc, self.font, &row.text);
                    let hw = text_width(dc, self.font, &row.hint).min((right - left - nw).max(0));
                    text(
                        dc,
                        self.font,
                        HINT,
                        &row.hint,
                        r(left, rc.top, left + hw, rc.bottom),
                        (one & !DT_END_ELLIPSIS) | DT_PATH_ELLIPSIS,
                    );
                    left += hw;
                }
                text(
                    dc,
                    self.font,
                    TEXT,
                    &row.text,
                    r(left, rc.top, right, rc.bottom),
                    one,
                );
            }
            RestoreDC(dc, saved);

            // All Programs / Back.
            if self.mode != Mode::Search {
                let t = self.toggle_rect();
                fill(
                    dc,
                    r(t.left, t.top - self.s(5), t.right, t.top - self.s(4)),
                    SEP,
                );
                if self.hot == Hit::Toggle {
                    round(dc, t, self.s(3), SEL_FILL, SEL_LINE);
                }
                let (g, label) = if self.mode == Mode::All {
                    ("\u{E76B}", "Back")
                } else {
                    ("\u{E76C}", "All Programs")
                };
                let gl = r(t.left + self.s(6), t.top, t.left + self.s(26), t.bottom);
                let tl = r(t.left + self.s(28), t.top, t.right, t.bottom);
                if self.mode == Mode::All {
                    text(dc, self.glyph, TEXT, g, gl, one);
                    text(dc, self.font, TEXT, label, tl, one);
                } else {
                    text(
                        dc,
                        self.font,
                        TEXT,
                        label,
                        r(t.left + self.s(10), t.top, t.right, t.bottom),
                        one,
                    );
                    text(
                        dc,
                        self.glyph,
                        TEXT,
                        g,
                        r(t.right - self.s(26), t.top, t.right - self.s(6), t.bottom),
                        one,
                    );
                }
            }

            // Search box.
            let sr = self.search_rect();
            round(dc, sr, self.s(3), WHITE, PANEL_LINE);
            text(
                dc,
                self.glyph,
                rgb(0x5A6E86),
                "\u{E721}",
                r(
                    sr.right - self.s(24),
                    sr.top,
                    sr.right - self.s(6),
                    sr.bottom,
                ),
                one,
            );

            // Right column.
            for i in 0..self.links.len() {
                let rc = self.link_rect(i);
                if self.hot == Hit::Link(i) {
                    round(dc, rc, self.s(3), LINK_FILL, LINK_LINE);
                }
                let f = if i == 0 { self.big } else { self.font };
                text(
                    dc,
                    f,
                    WHITE,
                    &self.links[i].0.clone(),
                    r(
                        rc.left + self.s(10),
                        rc.top,
                        rc.right - self.s(6),
                        rc.bottom,
                    ),
                    one,
                );
            }
            let pr = self.power_rect();
            let ar = self.arrow_rect();
            round(
                dc,
                r(pr.left, pr.top, ar.right, ar.bottom),
                self.s(3),
                if self.hot == Hit::Power || self.hot == Hit::Arrow {
                    LINK_FILL
                } else {
                    rgb(0x23466E)
                },
                LINK_LINE,
            );
            if self.hot == Hit::Arrow {
                round(dc, ar, self.s(3), rgb(0x4E7DAE), LINK_LINE);
            }
            fill(
                dc,
                r(
                    ar.left,
                    ar.top + self.s(4),
                    ar.left + 1,
                    ar.bottom - self.s(4),
                ),
                LINK_LINE,
            );
            text(dc, self.font, WHITE, "Shut down", pr, one | DT_CENTER);
            text(dc, self.glyph, WHITE, "\u{E76C}", ar, one | DT_CENTER);
        }
    }
}

// ---------- GDI helpers ----------

fn fill(dc: HDC, rc: RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &rc, b);
        DeleteObject(b);
    }
}
fn frame(dc: HDC, rc: RECT, c: u32) {
    fill(dc, r(rc.left, rc.top, rc.right, rc.top + 1), c);
    fill(dc, r(rc.left, rc.bottom - 1, rc.right, rc.bottom), c);
    fill(dc, r(rc.left, rc.top, rc.left + 1, rc.bottom), c);
    fill(dc, r(rc.right - 1, rc.top, rc.right, rc.bottom), c);
}
fn vgrad(dc: HDC, rc: RECT, a: u32, b: u32) {
    let v = |x: i32, y: i32, c: u32| TRIVERTEX {
        x,
        y,
        Red: ((c & 0xFF) << 8) as u16,
        Green: (c & 0xFF00) as u16,
        Blue: ((c >> 8) & 0xFF00) as u16,
        Alpha: 0,
    };
    let vs = [v(rc.left, rc.top, a), v(rc.right, rc.bottom, b)];
    let m = GRADIENT_RECT {
        UpperLeft: 0,
        LowerRight: 1,
    };
    unsafe {
        GradientFill(
            dc,
            vs.as_ptr(),
            2,
            &m as *const _ as _,
            1,
            GRADIENT_FILL_RECT_V,
        )
    };
}
fn round(dc: HDC, rc: RECT, rad: i32, f: u32, l: u32) {
    unsafe {
        let b = CreateSolidBrush(f);
        let p = CreatePen(PS_SOLID, 1, l);
        let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
        RoundRect(dc, rc.left, rc.top, rc.right, rc.bottom, rad * 2, rad * 2);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }
}
fn text(dc: HDC, font: HFONT, c: u32, s: &str, mut rc: RECT, f: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        SetTextColor(dc, c);
        DrawTextW(
            dc,
            if w.is_empty() {
                [0u16].as_ptr()
            } else {
                w.as_ptr()
            },
            w.len() as i32,
            &mut rc,
            f,
        );
        SelectObject(dc, o);
    }
}
fn font(dpi: u32, px: i32, weight: i32, face: &str) -> HFONT {
    let f = wide(face);
    unsafe {
        CreateFontW(
            -(px * dpi as i32 / 96),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            f.as_ptr(),
        )
    }
}

// ---------- actions ----------

/// Handed to a helper process (never blocks the menu); true = launch handed off.
fn shell_exec(file: &str, args: &str, verb: Option<&str>) -> bool {
    shell::exec(file, args, verb, None)
}

fn launch_setting(i: usize) {
    let it = &si::ITEMS[i];
    match it.kind {
        si::Kind::Modern => shell_exec(it.target, "", None),
        si::Kind::Classic => shell_exec("control.exe", it.target, None),
        si::Kind::Console => match it.target.split_once(' ') {
            Some((f, a)) => shell_exec(f, a, None),
            None => shell_exec(it.target, "", None),
        },
    };
}

fn run_act(a: &Act) {
    match a {
        Act::File(p) => {
            if p.is_dir() {
                shell::open_folder(p);
            } else if shell_exec(&p.to_string_lossy(), "", None) && is_program(p) {
                mru_bump(p);
            }
        }
        Act::Folder(p) => shell::open_folder(p),
        Act::Setting(i) => launch_setting(*i),
        Act::Cmd(f, a) => {
            shell_exec(f, a, None);
        }
        Act::Run => startmenu::run_dialog(null_mut()),
    }
}

/// Hide, then run the action (so the launched window can take the foreground).
fn activate(a: Act) {
    hide();
    run_act(&a);
}

fn power(cmd: usize) {
    hide();
    match cmd {
        1 => unsafe {
            ExitWindowsEx(EWX_LOGOFF, 0);
        },
        2 => unsafe {
            LockWorkStation();
        },
        3 => {
            let _ = std::process::Command::new("rundll32.exe")
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .spawn();
        }
        4 => {
            let _ = std::process::Command::new("shutdown.exe")
                .args(["/r", "/t", "0"])
                .spawn();
        }
        5 => {
            let _ = std::process::Command::new("shutdown.exe")
                .args(["/s", "/hybrid", "/t", "0"])
                .spawn();
        }
        _ => {}
    }
}

fn popup(h: HWND, items: &[(usize, &str)]) -> usize {
    unsafe {
        let m = CreatePopupMenu();
        for &(id, t) in items {
            if id == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
            } else {
                AppendMenuW(m, MF_STRING, id, wide(t).as_ptr());
            }
        }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        common::menuicon::apply(m);
        let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, h, null());
        DestroyMenu(m);
        c.max(0) as usize
    }
}

/// Right-click on a program/file row.
fn row_menu(h: HWND, row: Row) {
    let Some(p) = row.path().map(Path::to_path_buf) else {
        if let Some(Act::Folder(f)) = &row.act {
            if popup(h, &[(1, "Open")]) == 1 {
                activate(Act::Folder(f.clone()));
            }
        } else if let Some(t) = &row.tree {
            if popup(h, &[(1, "Open")]) == 1 {
                activate(Act::Folder(t.clone()));
            }
        }
        return;
    };
    let prog = is_program(&p);
    let tb = shell::taskbar_pins();
    let sm = shell::start_pins();
    let on_tb = tb.as_deref().is_some_and(|d| shell::is_pinned(d, &p));
    let on_sm = sm.as_deref().is_some_and(|d| shell::is_pinned(d, &p));
    let mut items: Vec<(usize, &str)> = vec![(1, "Open")];
    if prog {
        items.push((2, "Run as administrator"));
    }
    items.push((3, "Open file location"));
    if prog {
        items.push((0, ""));
        items.push(if on_tb {
            (5, "Unpin from taskbar")
        } else {
            (4, "Pin to taskbar")
        });
        items.push(if on_sm {
            (7, "Unpin from Start menu")
        } else {
            (6, "Pin to Start menu")
        });
    }
    items.push((0, ""));
    items.push((9, "Copy"));
    items.push((10, "Create shortcut on desktop"));
    if row.frequent {
        items.push((8, "Remove from this list"));
    }
    items.push((0, ""));
    items.push((11, "Properties"));
    match popup(h, &items) {
        9 => copy_path(h, &p),
        10 => {
            if let Some(d) = desktop_dir() {
                let stem = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Shortcut".into());
                let dst = d.join(format!("{stem}.lnk"));
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                    let _ = std::fs::copy(&p, dst);
                } else {
                    shell::make_link(&p, &dst);
                }
            }
        }
        11 => {
            hide();
            shell_exec(&p.to_string_lossy(), "", Some("properties"));
        }
        1 => activate(Act::File(p)),
        2 => {
            hide();
            shell_exec(&p.to_string_lossy(), "", Some("runas"));
        }
        3 => activate(Act::Folder(
            p.parent().map(Path::to_path_buf).unwrap_or_default(),
        )),
        4 => {
            if let Some(d) = tb {
                shell::pin(&d, &p);
            }
        }
        5 => {
            if let Some(d) = tb {
                shell::unpin(&d, &p);
            }
        }
        6 | 7 => {
            if let Some(d) = sm {
                if on_sm {
                    shell::unpin(&d, &p);
                } else {
                    shell::pin(&d, &p);
                }
                with(|s| {
                    if s.mode == Mode::Home {
                        s.rebuild();
                    }
                });
            }
        }
        8 => {
            mru_remove(&p);
            with(|s| s.rebuild());
        }
        _ => {}
    }
}

/// Click on a row: launch, or open/close a folder in All Programs.
fn click_row(i: usize) {
    let act = with(|s| {
        let row = s.rows.get(i)?.clone();
        if let Some(t) = row.tree {
            if !s.expanded.remove(&t) {
                s.expanded.insert(t);
            }
            s.sel = Some(i);
            s.rebuild();
            return None;
        }
        row.act
    })
    .flatten();
    if let Some(a) = act {
        activate(a);
    }
}

fn set_query(q: &str) {
    let h = with(|s| {
        s.query = q.to_string();
        s.gen = s.gen.wrapping_add(1);
        s.files.clear();
        if q.trim().is_empty() {
            s.mode = Mode::Home;
            s.rebuild();
            unsafe { KillTimer(s.h, TIMER_SEARCH) };
            None
        } else {
            s.mode = Mode::Search;
            s.rebuild();
            Some(s.h)
        }
    })
    .flatten();
    if let Some(h) = h {
        unsafe { SetTimer(h, TIMER_SEARCH, 60, None) };
    }
}

fn start_file_search() {
    let Some((h, gen, q)) = with(|s| (s.h as usize, s.gen, s.query.clone())) else {
        return;
    };
    std::thread::spawn(move || {
        let v = Box::new(search::files(&q, 10));
        unsafe {
            if PostMessageW(h as HWND, WM_FILES, gen as usize, Box::into_raw(v) as isize) == 0 {
                // Window gone: nothing to free it; leak is bounded and rare.
            }
        }
    });
}

fn set_edit(text: &str) {
    if let Some(e) = with(|s| s.edit) {
        unsafe { SetWindowTextW(e, wide(text).as_ptr()) };
    }
}

pub fn visible() -> bool {
    with(|s| unsafe { IsWindowVisible(s.h) != 0 }).unwrap_or(false)
}

pub fn hide() {
    hide_why(false);
}

/// `lost_focus`: hidden because another window activated (maybe by clicking Start,
/// which must then not reopen it).
fn hide_why(lost_focus: bool) {
    let Some(h) = with(|s| {
        if lost_focus {
            s.hidden_at = unsafe { GetTickCount64() };
        }
        s.h
    }) else {
        return;
    };
    unsafe { ShowWindow(h, SW_HIDE) };
    set_edit("");
}

fn create(dpi: u32) -> bool {
    unsafe {
        let inst = GetModuleHandleW(null());
        let cls = wide(CLASS);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            cls.as_ptr(),
            wide("Start menu").as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return false;
        }
        let corner: u32 = 2; // DWMWCP_ROUND
        DwmSetWindowAttribute(h, 33, &corner as *const _ as _, 4);
        let edit = CreateWindowExW(
            0,
            wide("Edit").as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | 0x80,
            0,
            0,
            0,
            0,
            h,
            1usize as _,
            inst,
            null(),
        );
        SendMessageW(
            edit,
            EM_SETCUEBANNER,
            1,
            wide("Search programs and files").as_ptr() as isize,
        );
        let st = St {
            h,
            edit,
            dpi: 0,
            font: null_mut(),
            bold: null_mut(),
            big: null_mut(),
            glyph: null_mut(),
            mode: Mode::Home,
            rows: Vec::new(),
            sel: None,
            hot: Hit::None,
            tracking: false,
            scroll: 0,
            tree: Vec::new(),
            expanded: HashSet::new(),
            progs: Vec::new(),
            files: Vec::new(),
            gen: 0,
            query: String::new(),
            icons: HashMap::new(),
            links: Vec::new(),
            hidden_at: 0,
        };
        ST.with(|c| *c.borrow_mut() = Some(st));
        set_dpi(dpi);
        true
    }
}

fn set_dpi(dpi: u32) {
    let Some((edit, f)) = with(|s| {
        if s.dpi == dpi {
            return None;
        }
        unsafe {
            for f in [s.font, s.bold, s.big, s.glyph] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
        s.dpi = dpi;
        s.font = font(dpi, 12, 400, "Segoe UI");
        s.bold = font(dpi, 12, 700, "Segoe UI");
        s.big = font(dpi, 15, 600, "Segoe UI");
        s.glyph = font(dpi, 12, 400, "Segoe Fluent Icons");
        for (_, ic) in s.icons.drain() {
            if !ic.is_null() {
                unsafe { DestroyIcon(ic) };
            }
        }
        Some((s.edit, s.font))
    })
    .flatten() else {
        return;
    };
    unsafe { SendMessageW(edit, WM_SETFONT, f as usize, 1) };
}

/// Start button / Win key. `button` is the Start button in screen coordinates;
/// `bottom`: the bar is at the bottom of the screen (menu opens upwards).
pub fn toggle(button: RECT, bottom: bool, dpi: u32) {
    if ST.with(|c| c.borrow().is_none()) && !create(dpi) {
        return;
    }
    if visible() {
        hide();
        return;
    }
    // The click that deactivated (and so hid) the menu must not reopen it.
    if with(|s| unsafe { GetTickCount64() } - s.hidden_at < 250) == Some(true) {
        return;
    }
    set_dpi(dpi);
    let Some((h, edit, w, ht)) = with(|s| {
        apps::refresh();
        let mut tree = build_tree(&startmenu::programs_dirs());
        for (name, id) in apps::list() {
            if !tree
                .iter()
                .any(|n| !n.dir && n.name.eq_ignore_ascii_case(&name))
            {
                tree.push(Node {
                    name,
                    path: PathBuf::from(format!("{}{id}", apps::PREFIX)),
                    dir: false,
                    kids: Vec::new(),
                });
            }
        }
        tree.sort_by_key(|n| (n.dir, n.name.to_lowercase()));
        s.tree = tree;
        s.progs.clear();
        let mut progs = Vec::new();
        collect(&s.tree, &mut progs);
        for exe in ["tb-files.exe", "tb-settings.exe"] {
            if let Some(p) = shell::sibling(exe) {
                progs.push((disp(&p), p));
            }
        }
        s.progs = progs;
        s.links = links();
        s.mode = Mode::Home;
        s.expanded.clear();
        s.query.clear();
        s.files.clear();
        s.hot = Hit::None;
        s.rebuild();
        let sr = s.search_rect();
        unsafe {
            MoveWindow(
                s.edit,
                sr.left + s.s(8),
                sr.top + s.s(6),
                sr.right - sr.left - s.s(36),
                sr.bottom - sr.top - s.s(11),
                0,
            )
        };
        (s.h, s.edit, s.s(W), s.s(H))
    }) else {
        return;
    };
    let x = button.left;
    let y = if bottom {
        button.top - ht
    } else {
        button.bottom
    };
    unsafe {
        common::anim::fade_in(h, 140);
        SetWindowPos(h, HWND_TOPMOST, x, y, w, ht, SWP_SHOWWINDOW);
        force_foreground(h);
        SetFocus(edit);
    }
}

/// SetForegroundWindow with the input-attach workaround (opened from a hook/hotkey).
unsafe fn force_foreground(h: HWND) {
    let fg = GetForegroundWindow();
    let ft = GetWindowThreadProcessId(fg, null_mut());
    let me = GetCurrentThreadId();
    if ft != 0 && ft != me {
        AttachThreadInput(me, ft, 1);
        SetForegroundWindow(h);
        AttachThreadInput(me, ft, 0);
    } else {
        SetForegroundWindow(h);
    }
}

/// Keyboard handling for the search box (called from the bar's message loop).
pub fn pre_translate(m: &MSG) -> bool {
    if m.message != WM_KEYDOWN {
        return false;
    }
    let Some((h, edit, mode, empty)) = with(|s| (s.h, s.edit, s.mode, s.query.is_empty())) else {
        return false;
    };
    if m.hwnd != edit && m.hwnd != h {
        return false;
    }
    if m.wParam == 0x41 && unsafe { GetKeyState(0x11) } < 0 {
        unsafe {
            SendMessageW(edit, 0xB1 /* EM_SETSEL */, 0, -1)
        };
        return true;
    }
    match m.wParam as u16 {
        0x28 => {
            with(|s| s.move_sel(true));
        }
        0x26 => {
            with(|s| s.move_sel(false));
        }
        0x0D => {
            let sel = with(|s| s.sel).flatten();
            match sel {
                Some(i) => click_row(i),
                None if mode == Mode::Home && empty => {}
                None => return true,
            }
        }
        0x1B => {
            if !empty {
                set_edit("");
            } else if mode == Mode::All {
                with(|s| {
                    s.mode = Mode::Home;
                    s.rebuild();
                });
            } else {
                hide();
            }
        }
        0x27 | 0x25 if mode == Mode::All && empty => {
            let open = m.wParam == 0x27;
            with(|s| {
                if let Some(t) = s.sel.and_then(|i| s.rows[i].tree.clone()) {
                    if open {
                        s.expanded.insert(t);
                    } else {
                        s.expanded.remove(&t);
                    }
                    s.rebuild();
                }
            });
        }
        _ => return false,
    }
    true
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let xy = || {
        (
            (lp & 0xFFFF) as i16 as i32,
            ((lp >> 16) & 0xFFFF) as i16 as i32,
        )
    };
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(h, &mut rc);
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, rc.right.max(1), rc.bottom.max(1));
            let ob = SelectObject(mem, bmp);
            with(|s| s.paint(mem, rc.right, rc.bottom));
            BitBlt(dc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
            SelectObject(mem, ob);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(h, &ps);
            return 0;
        }
        WM_ACTIVATE if (wp & 0xFFFF) == 0 => {
            hide_why(true);
            return 0;
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy();
            let start = with(|s| {
                let hit = s.hit(x, y);
                if hit != s.hot {
                    s.hot = hit;
                    if let Hit::Row(i) = hit {
                        s.sel = Some(i);
                    }
                    InvalidateRect(h, null(), 0);
                }
                let st = !s.tracking;
                s.tracking = true;
                st
            });
            if start == Some(true) {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut t);
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            with(|s| {
                s.tracking = false;
                s.hot = Hit::None;
            });
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_LBUTTONUP => {
            let (x, y) = xy();
            let Some(hit) = with(|s| s.hit(x, y)) else {
                return 0;
            };
            match hit {
                Hit::Row(i) => click_row(i),
                Hit::Toggle => {
                    with(|s| {
                        s.mode = if s.mode == Mode::All {
                            Mode::Home
                        } else {
                            Mode::All
                        };
                        s.sel = None;
                        s.scroll = 0;
                        s.rebuild();
                    });
                }
                Hit::Link(i) => {
                    if let Some(a) = with(|s| s.links[i].1.clone()) {
                        activate(a);
                    }
                }
                Hit::Power => power(5),
                Hit::Arrow => {
                    let c = popup(
                        h,
                        &[
                            (1, "Sign out"),
                            (2, "Lock"),
                            (0, ""),
                            (3, "Sleep"),
                            (4, "Restart"),
                            (5, "Shut down"),
                        ],
                    );
                    power(c);
                }
                Hit::None => {}
            }
            return 0;
        }
        WM_RBUTTONUP => {
            let (x, y) = xy();
            if let Some(Hit::Row(i)) = with(|s| s.hit(x, y)) {
                if let Some(row) = with(|s| s.rows[i].clone()) {
                    row_menu(h, row);
                }
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            let d = ((wp >> 16) & 0xFFFF) as i16 as i32;
            with(|s| {
                s.scroll -= d * s.s(72) / 120;
                s.clamp_scroll();
            });
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
            let e = lp as HWND;
            let n = GetWindowTextLengthW(e) as usize;
            let mut b = vec![0u16; n + 1];
            GetWindowTextW(e, b.as_mut_ptr(), b.len() as i32);
            set_query(&String::from_utf16_lossy(&b[..n]));
            return 0;
        }
        WM_TIMER if wp == TIMER_SEARCH => {
            KillTimer(h, TIMER_SEARCH);
            start_file_search();
            return 0;
        }
        WM_FILES => {
            let v = Box::from_raw(lp as *mut Vec<std::path::PathBuf>);
            with(|s| {
                if wp as u32 == s.gen && s.mode == Mode::Search {
                    let sel = s.sel;
                    s.files = *v;
                    let rows = s.search_rows();
                    s.rows = rows;
                    s.sel = sel
                        .filter(|&i| i < s.rows.len() && s.rows[i].selectable())
                        .or_else(|| s.rows.iter().position(Row::selectable));
                    s.clamp_scroll();
                    InvalidateRect(h, null(), 0);
                }
            });
            return 0;
        }
        WM_CTLCOLOREDIT => {
            SetBkColor(wp as HDC, WHITE);
            SetTextColor(wp as HDC, TEXT);
            return GetStockObject(WHITE_BRUSH) as LRESULT;
        }
        WM_SETFOCUS => {
            if let Some(e) = with(|s| s.edit) {
                SetFocus(e);
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

/// Dim location text.
const HINT: u32 = 0x0080_7870;

fn text_width(dc: HDC, font: HFONT, s: &str) -> i32 {
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        let o = SelectObject(dc, font);
        DrawTextW(
            dc,
            if w.is_empty() {
                [0u16].as_ptr()
            } else {
                w.as_ptr()
            },
            w.len() as i32,
            &mut rc,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, o);
    }
    rc.right
}

/// The last two folders above `p`, as a prefix: `drivers\etc\`.
fn short_dir(p: &std::path::Path) -> String {
    let Some(dir) = p.parent() else {
        return String::new();
    };
    use std::path::Component;
    let parts: Vec<String> = dir
        .components()
        .rev()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            Component::Prefix(p) => Some(p.as_os_str().to_string_lossy().into_owned()),
            _ => None,
        })
        .take(2)
        .collect();
    parts.iter().rev().map(|s| format!("{s}\\")).collect()
}

fn desktop_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(|u| std::path::PathBuf::from(u).join("Desktop"))
        .filter(|d| d.is_dir())
}

/// Puts `p` on the clipboard as a file (CF_HDROP), like Explorer's Copy.
fn copy_path(h: HWND, p: &Path) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::UI::Shell::DROPFILES;
    let mut list: Vec<u16> = p.to_string_lossy().encode_utf16().collect();
    list.extend([0, 0]);
    let head = std::mem::size_of::<DROPFILES>();
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, head + list.len() * 2);
        if g.is_null() {
            return;
        }
        let m = GlobalLock(g) as *mut u8;
        let df = DROPFILES {
            pFiles: head as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        std::ptr::copy_nonoverlapping(&df as *const DROPFILES as *const u8, m, head);
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, m.add(head), list.len() * 2);
        GlobalUnlock(g);
        if OpenClipboard(h) != 0 {
            EmptyClipboard();
            SetClipboardData(15 /* CF_HDROP */, g);
            CloseClipboard();
        }
    }
}
