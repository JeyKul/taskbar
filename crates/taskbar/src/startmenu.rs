//! Classic (Win98-style) start menu: cascading popup menus built from the user and
//! common `Start Menu\Programs` folders, merged by name, with lazily loaded small icons.
//! Rebuilt on every open (cheap, always current). Icons are drawn via HBMMENU_CALLBACK.

use crate::lnk;
use common::wide;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{HBITMAP, HDC};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Shutdown::{ExitWindowsEx, EWX_LOGOFF};
use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_SMALLICON};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, DrawIconEx, PrivateExtractIconsW,
    SetMenuItemInfoW, DI_NORMAL, HICON, HMENU, MENUITEMINFOW, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MIIM_BITMAP, MIIM_ID,
};

const ID_RUN: usize = 1;
const ID_CMD: usize = 2;
const ID_TASKMGR: usize = 3;
const ID_SETTINGS: usize = 4;
const ID_CONTROL: usize = 5;
const ID_SIGNOUT: usize = 10;
const ID_RESTART: usize = 11;
const ID_SHUTDOWN: usize = 12;
const ID_FIRST_ENTRY: usize = 1000;
const ODT_MENU: u32 = 1;

/// Callback bitmap: the menu asks us to measure/draw the item's image.
fn hbm_callback() -> HBITMAP {
    -1isize as HBITMAP
}

/// MEASUREITEMSTRUCT / DRAWITEMSTRUCT, declared locally (x64 layout).
#[repr(C)]
pub struct MeasureItem {
    pub ctl_type: u32,
    pub ctl_id: u32,
    pub item_id: u32,
    pub item_width: u32,
    pub item_height: u32,
    pub item_data: usize,
}
#[repr(C)]
pub struct DrawItem {
    pub ctl_type: u32,
    pub ctl_id: u32,
    pub item_id: u32,
    pub item_action: u32,
    pub item_state: u32,
    pub hwnd_item: HWND,
    pub hdc: HDC,
    pub rc_item: RECT,
    pub item_data: usize,
}

struct Open {
    root: HMENU,
    /// index = id - ID_FIRST_ENTRY
    entries: Vec<PathBuf>,
    icons: Vec<Option<HICON>>,
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            for h in self.icons.iter().flatten() {
                if !h.is_null() {
                    DestroyIcon(*h);
                }
            }
            DestroyMenu(self.root); // destroys submenus too
        }
    }
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

pub fn programs_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = std::env::var_os("APPDATA") {
        v.push(PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(d) = std::env::var_os("ProgramData") {
        v.push(PathBuf::from(d).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    v
}

pub fn hidden(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(p)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
        .unwrap_or(true)
}

fn set_item(menu: HMENU, pos: u32, id: Option<usize>) {
    unsafe {
        let mut mi: MENUITEMINFOW = zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_BITMAP | if id.is_some() { MIIM_ID } else { 0 };
        mi.hbmpItem = hbm_callback();
        if let Some(id) = id {
            mi.wID = id as u32;
        }
        SetMenuItemInfoW(menu, pos, 1, &mi);
    }
}

/// Build one level from all `dirs` (same relative folder in user + common), merged by name.
fn build(dirs: &[PathBuf], entries: &mut Vec<PathBuf>) -> HMENU {
    // name (lowercase) -> (display, folders, first file)
    let mut folders: BTreeMap<String, (String, Vec<PathBuf>)> = BTreeMap::new();
    let mut files: BTreeMap<String, (String, PathBuf)> = BTreeMap::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") || hidden(&p) {
                continue;
            }
            if p.is_dir() {
                folders
                    .entry(name.to_lowercase())
                    .or_insert_with(|| (name.clone(), Vec::new()))
                    .1
                    .push(p);
            } else {
                let ext = p
                    .extension()
                    .map(|x| x.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let disp = if ext == "lnk" || ext == "url" {
                    p.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or(name)
                } else {
                    name
                };
                files.entry(disp.to_lowercase()).or_insert((disp, p));
            }
        }
    }
    unsafe {
        let menu = CreatePopupMenu();
        let mut pos = 0u32;
        for (_, (disp, paths)) in folders {
            let sub = build(&paths, entries);
            let id = ID_FIRST_ENTRY + entries.len();
            entries.push(paths[0].clone());
            AppendMenuW(menu, MF_POPUP, sub as usize, wide(&disp).as_ptr());
            set_item(menu, pos, Some(id));
            pos += 1;
        }
        for (_, (disp, path)) in files {
            let id = ID_FIRST_ENTRY + entries.len();
            entries.push(path);
            AppendMenuW(menu, MF_STRING, id, wide(&disp).as_ptr());
            set_item(menu, pos, None);
            pos += 1;
        }
        if pos == 0 {
            AppendMenuW(
                menu,
                MF_STRING | 0x0001, /* MF_GRAYED */
                0,
                wide("(Empty)").as_ptr(),
            );
        }
        menu
    }
}

/// Build the whole start menu; returns its handle (owned until `run` or the next build).
pub fn build_root() -> HMENU {
    let mut entries = Vec::new();
    let programs = build(&programs_dirs(), &mut entries);
    unsafe {
        let root = CreatePopupMenu();
        let settings = CreatePopupMenu();
        AppendMenuW(settings, MF_STRING, ID_SETTINGS, wide("Settings").as_ptr());
        AppendMenuW(
            settings,
            MF_STRING,
            ID_CONTROL,
            wide("Control Panel").as_ptr(),
        );
        AppendMenuW(
            settings,
            MF_STRING,
            ID_TASKMGR,
            wide("Task Manager").as_ptr(),
        );

        AppendMenuW(
            root,
            MF_POPUP,
            programs as usize,
            wide("&Programs").as_ptr(),
        );
        AppendMenuW(
            root,
            MF_POPUP,
            settings as usize,
            wide("&Settings").as_ptr(),
        );
        AppendMenuW(root, MF_STRING, ID_CMD, wide("&Command Prompt").as_ptr());
        AppendMenuW(root, MF_STRING, ID_RUN, wide("&Run...").as_ptr());
        AppendMenuW(root, MF_SEPARATOR, 0, null());
        AppendMenuW(root, MF_STRING, ID_SIGNOUT, wide("Sign &out").as_ptr());
        AppendMenuW(root, MF_STRING, ID_RESTART, wide("R&estart").as_ptr());
        AppendMenuW(root, MF_STRING, ID_SHUTDOWN, wide("Sh&ut down").as_ptr());
        let n = entries.len();
        OPEN.with(|o| {
            *o.borrow_mut() = Some(Open {
                root,
                entries,
                icons: vec![None; n],
            })
        });
        root
    }
}

/// Small icon for an entry, loaded on first draw.
fn icon(id: u32, size: i32) -> Option<HICON> {
    let i = (id as usize).checked_sub(ID_FIRST_ENTRY)?;
    OPEN.with(|o| {
        let mut g = o.try_borrow_mut().ok()?;
        let open = g.as_mut()?;
        let path = open.entries.get(i)?.clone();
        let slot = open.icons.get_mut(i)?;
        if slot.is_none() {
            *slot = Some(light_icon(&path, size).unwrap_or_else(|| shell_icon(&path)));
        }
        (*slot).filter(|h| !h.is_null())
    })
}

/// %VAR% expansion; None on failure.
fn expand(s: &str) -> Option<Vec<u16>> {
    let src = wide(s);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) }
        as usize;
    if n == 0 || n > buf.len() {
        return None;
    }
    buf.truncate(n); // n includes the NUL
    Some(buf)
}

fn extract(file: &str, index: i32, size: i32) -> Option<HICON> {
    let f = expand(file)?;
    let mut h: HICON = null_mut();
    let n =
        unsafe { PrivateExtractIconsW(f.as_ptr(), index, size, size, &mut h, null_mut(), 1, 0) };
    (n == 1 && !h.is_null()).then_some(h)
}

/// Cheap path: folder icon from shell32, .lnk parsed directly, .exe/.ico extracted.
/// Avoids SHGetFileInfo's shell caches (~3 MB private, see DECISIONS.md).
fn light_icon(path: &Path, size: i32) -> Option<HICON> {
    if path.is_dir() {
        return extract(r"%SystemRoot%\System32\shell32.dll", 3, size);
    }
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    match ext.as_str() {
        "lnk" => {
            let meta = std::fs::metadata(path).ok()?;
            if meta.len() > 64 * 1024 {
                return None;
            }
            let link = lnk::parse(&std::fs::read(path).ok()?)?;
            let (file, index) = link.icon_source()?;
            extract(file, index, size)
        }
        "exe" | "ico" => extract(&path.to_string_lossy(), 0, size),
        _ => None,
    }
}

/// Icon for any file (cheap path first). Caller owns it (DestroyIcon).
pub fn file_icon(path: &Path, size: i32) -> HICON {
    light_icon(path, size).unwrap_or_else(|| shell_icon(path))
}

/// Fallback for what the cheap path cannot resolve (advertised MSI links, .url, ...).
fn shell_icon(path: &Path) -> HICON {
    let mut fi: SHFILEINFOW = unsafe { zeroed() };
    let w = wide(&path.to_string_lossy());
    unsafe {
        SHGetFileInfoW(
            w.as_ptr(),
            0,
            &mut fi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_SMALLICON,
        )
    };
    fi.hIcon
}

/// WM_MEASUREITEM for menu callback bitmaps. Returns true if handled.
pub fn measure(mi: &mut MeasureItem, dpi: u32) -> bool {
    if mi.ctl_type != ODT_MENU {
        return false;
    }
    let s = 16 * dpi / 96;
    mi.item_width = s;
    mi.item_height = s;
    true
}

/// WM_DRAWITEM for menu callback bitmaps. Returns true if handled.
pub fn draw(di: &DrawItem, dpi: u32) -> bool {
    if di.ctl_type != ODT_MENU {
        return false;
    }
    let s = (16 * dpi / 96) as i32;
    if let Some(ic) = icon(di.item_id, s) {
        let r = di.rc_item;
        unsafe {
            DrawIconEx(
                di.hdc,
                r.left,
                r.top + (r.bottom - r.top - s) / 2,
                ic,
                s,
                s,
                0,
                null_mut(),
                DI_NORMAL,
            )
        };
    }
    true
}

fn shell_open(target: &str, args: Option<&str>) {
    common::shell::exec(target, args.unwrap_or(""), Some("open"), None);
}

/// shell32 #61 RunFileDlg: the classic Run box, works without explorer.
pub fn run_dialog(owner: HWND) {
    unsafe {
        let shell32 = LoadLibraryW(wide("shell32.dll").as_ptr());
        if shell32.is_null() {
            return;
        }
        if let Some(f) = GetProcAddress(shell32, 61usize as *const u8) {
            let f: unsafe extern "system" fn(HWND, HICON, *const u16, *const u16, *const u16, u32) =
                std::mem::transmute(f);
            f(owner, null_mut(), null(), null(), null(), 0);
        }
    }
}

/// Execute the chosen command and free the menu. Folders open in tb-files once it exists.
pub fn run(owner: HWND, cmd: usize) {
    let target = OPEN.with(|o| {
        let open = o.borrow_mut().take();
        let t = cmd
            .checked_sub(ID_FIRST_ENTRY)
            .and_then(|i| open.as_ref()?.entries.get(i).cloned());
        drop(open);
        t
    });
    match cmd {
        ID_RUN => run_dialog(owner),
        ID_CMD => shell_open("cmd.exe", None),
        ID_TASKMGR => shell_open("taskmgr.exe", None),
        ID_SETTINGS => shell_open("ms-settings:", None),
        ID_CONTROL => match common::shell::sibling("tb-settings.exe") {
            Some(p) => shell_open(&p.to_string_lossy(), None),
            None => shell_open("control.exe", None),
        },
        ID_SIGNOUT => unsafe {
            ExitWindowsEx(EWX_LOGOFF, 0);
        },
        ID_RESTART => {
            let _ = Command::new("shutdown.exe").args(["/r", "/t", "0"]).spawn();
        }
        ID_SHUTDOWN => {
            let _ = Command::new("shutdown.exe")
                .args(["/s", "/hybrid", "/t", "0"])
                .spawn();
        }
        _ => {
            if let Some(p) = target {
                if !p.is_dir() {
                    shell_open(&p.to_string_lossy(), None);
                }
            }
        }
    }
}
