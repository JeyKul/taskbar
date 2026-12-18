//! tb-desktop: the desktop in shell mode: wallpaper and icons.
//!
//! Same window structure as Explorer (`Progman` > `SHELLDLL_DefView` > `SysListView32`
//! "FolderView"), because apps and tools look for it. The wallpaper is painted with
//! PaintDesktop (the list view asks its parent for the background). Icons: the user's
//! and the public Desktop folders, plus Computer / Recycle Bin following Explorer's own
//! "Desktop icon settings". Positions are kept in `%LOCALAPPDATA%\Taskbar\desktop-layout.txt`.
//! When Explorer is running (dev mode) this process only answers the host.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod wallpaper;

#[allow(dead_code)]
#[path = "../../files/src/ctx.rs"]
mod ctx;
#[allow(dead_code)]
#[path = "../../files/src/ops.rs"]
mod ops;

use common::{shell, slog, wide, Msg, Role};
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, HDC};
use windows_sys::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Threading::WaitForMultipleObjects;
use windows_sys::Win32::UI::Controls::{
    ImageList_BeginDrag, ImageList_Destroy, ImageList_DragEnter, ImageList_DragLeave,
    ImageList_DragMove, ImageList_EndDrag, ImageList_Merge, InitCommonControlsEx,
    ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVITEMW, NMHDR, NMLISTVIEW, NMLVDISPINFOW,
    NMLVKEYDOWN,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ComputerFolder, FOLDERID_Desktop, FOLDERID_PublicDesktop, FOLDERID_RecycleBinFolder,
    SHEmptyRecycleBinW, SHGetFileInfoW, SHGetImageList, SHGetKnownFolderIDList,
    SHGetKnownFolderPath, SHFILEINFOW, SHGFI_OVERLAYINDEX, SHGFI_PIDL, SHGFI_SYSICONINDEX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_RELOAD: u32 = WM_APP + 1;
const TIMER_RELOAD: usize = 1;
const WM_EDIT: u32 = WM_APP + 2;
/// wParam of the host's WM_CLOSE (Alt+F4 on the desktop must not close it).
const CLOSE_TOKEN: usize = 0x7462;

const LVM_SETBKCOLOR: u32 = 0x1001;
const LVM_SETIMAGELIST: u32 = 0x1003;
const LVM_DELETEALLITEMS: u32 = 0x1009;
const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_GETITEMPOSITION: u32 = 0x1010;
const LVM_HITTEST: u32 = 0x1012;
const LVM_ENSUREVISIBLE: u32 = 0x1013;
const LVM_GETEDITCONTROL: u32 = 0x1018;
const LVM_SETTEXTCOLOR: u32 = 0x1024;
const LVM_SETTEXTBKCOLOR: u32 = 0x1026;
const LVM_SETITEMSTATE: u32 = 0x102B;
const LVM_SETITEMPOSITION32: u32 = 0x1031;
const LVM_GETITEMSPACING: u32 = 0x1033;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_INSERTITEMW: u32 = 0x104D;
const LVM_EDITLABELW: u32 = 0x1076;
const LVN_ITEMACTIVATE: i32 = -114;
const LVN_BEGINDRAG: i32 = -109;
const LVN_KEYDOWN: i32 = -155;
const LVN_BEGINLABELEDITW: i32 = -175;
const LVN_ENDLABELEDITW: i32 = -176;
const NM_RCLICK: i32 = -5;
const LVS_ICON: u32 = 0;
const LVS_AUTOARRANGE: u32 = 0x100;
const LVS_EDITLABELS: u32 = 0x200;
const LVS_ALIGNLEFT: u32 = 0x800;
const LVS_SHAREIMAGELISTS: u32 = 0x40;
const LVS_NOSCROLL: u32 = 0x2000;
const LVS_EX_DOUBLEBUFFER: usize = 0x10000;
const LVS_EX_TRANSPARENTBKGND: usize = 0x400000;
const LVS_EX_TRANSPARENTSHADOWTEXT: usize = 0x800000;
const LVIF_TEXT: u32 = 1;
const LVIF_IMAGE: u32 = 2;
const LVIF_PARAM: u32 = 4;
const LVIF_STATE: u32 = 8;
const LVIS_SELECTED: u32 = 2;
const LVIS_OVERLAYMASK: u32 = 0xF00;
const LVNI_FOCUSED: isize = 1;
const LVNI_SELECTED: isize = 2;
const LVSIL_NORMAL: usize = 0;
const CLR_NONE: isize = 0xFFFF_FFFF;
const SHIL_LARGE: i32 = 0;
const SHIL_EXTRALARGE: i32 = 2;
const IID_IIMAGELIST: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);
const EM_SETSEL: u32 = 0xB1;

#[derive(Clone, Copy, PartialEq)]
enum Special {
    No,
    Computer,
    Recycle,
}

struct Item {
    name: String,
    path: PathBuf,
    special: Special,
}

struct St {
    list: HWND,
    items: Vec<Item>,
    pos: HashMap<String, (i32, i32)>,
    dirs: Vec<PathBuf>,
    small: bool,
    auto: bool,
    /// Show icon names at all, and the icons whose name is hidden anyway.
    names: bool,
    nonames: std::collections::HashSet<String>,
    /// Drag image while moving icons.
    drag_img: isize,
    /// Items being moved: (item, offset from the cursor), and the start point.
    moving: Option<(Vec<(usize, POINT)>, POINT)>,
    /// A new folder: its name (to start renaming) and where it goes.
    pending: Option<(String, (i32, i32))>,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn send(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, m, w, l) }
}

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

/// Explorer's "Desktop icon settings": HideDesktopIcons\NewStartPanel\{clsid} = 0 shows it.
fn shown(clsid: &str, default: bool) -> bool {
    let key =
        wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel");
    let val = wide(clsid);
    let mut d = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut d as *mut _ as _,
            &mut size,
        )
    };
    if r == 0 {
        d == 0
    } else {
        default
    }
}

/// (system image list index, overlay index) for an item.
fn icon_of(item: &Item) -> (i32, u32) {
    unsafe {
        let mut fi: SHFILEINFOW = zeroed();
        let flags = SHGFI_SYSICONINDEX | SHGFI_OVERLAYINDEX;
        match item.special {
            Special::No => {
                let w = wide(&item.path.to_string_lossy());
                SHGetFileInfoW(
                    w.as_ptr(),
                    0,
                    &mut fi,
                    size_of::<SHFILEINFOW>() as u32,
                    flags,
                );
            }
            s => {
                let id = if s == Special::Computer {
                    &FOLDERID_ComputerFolder
                } else {
                    &FOLDERID_RecycleBinFolder
                };
                let mut pidl = null_mut();
                if SHGetKnownFolderIDList(id, 0, null_mut(), &mut pidl) >= 0 {
                    SHGetFileInfoW(
                        pidl as _,
                        0,
                        &mut fi,
                        size_of::<SHFILEINFOW>() as u32,
                        flags | SHGFI_PIDL,
                    );
                    CoTaskMemFree(pidl as _);
                }
            }
        }
        (fi.iIcon & 0x00FF_FFFF, ((fi.iIcon as u32) >> 24) & 0xF)
    }
}

fn list_items(dirs: &[PathBuf]) -> Vec<Item> {
    let mut v = Vec::new();
    if shown("{20D04FE0-3AEA-1069-A2D8-08002B30309D}", false) {
        v.push(Item {
            name: "Computer".into(),
            path: PathBuf::new(),
            special: Special::Computer,
        });
    }
    if shown("{645FF040-5081-101B-9F08-00AA002F954E}", true) {
        v.push(Item {
            name: "Recycle Bin".into(),
            path: PathBuf::new(),
            special: Special::Recycle,
        });
    }
    let mut files: Vec<Item> = Vec::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else {
            continue;
        };
        for e in rd.flatten() {
            use std::os::windows::fs::MetadataExt;
            let name = e.file_name().to_string_lossy().into_owned();
            let attrs = e.metadata().map(|m| m.file_attributes()).unwrap_or(0);
            if attrs & 0x6 != 0 || name.eq_ignore_ascii_case("desktop.ini") {
                continue; // hidden / system
            }
            let p = e.path();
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
            if !files.iter().any(|i| i.name.eq_ignore_ascii_case(&disp)) {
                files.push(Item {
                    name: disp,
                    path: p,
                    special: Special::No,
                });
            }
        }
    }
    files.sort_by_key(|i| i.name.to_lowercase());
    v.extend(files);
    v
}

fn layout_file() -> PathBuf {
    common::data_dir().join("desktop-layout.txt")
}
fn load_layout() -> HashMap<String, (i32, i32)> {
    std::fs::read_to_string(layout_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut it = l.split('\t');
            let (n, x, y) = (
                it.next()?,
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
            );
            Some((n.to_string(), (x, y)))
        })
        .collect()
}

impl St {
    fn spacing(&self) -> (i32, i32) {
        let s = send(self.list, LVM_GETITEMSPACING, 0, 0) as u32;
        (((s & 0xFFFF) as i32).max(40), ((s >> 16) as i32).max(40))
    }

    fn work_area(&self) -> RECT {
        let mut r: RECT = unsafe { zeroed() };
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as _, 0) };
        let mut tl = POINT {
            x: r.left,
            y: r.top,
        };
        let mut br = POINT {
            x: r.right,
            y: r.bottom,
        };
        unsafe {
            ScreenToClient(self.list, &mut tl);
            ScreenToClient(self.list, &mut br);
        }
        RECT {
            left: tl.x,
            top: tl.y,
            right: br.x,
            bottom: br.y,
        }
    }

    /// Snap a list-client point to the icon grid of the monitor it is on (nearest
    /// monitor when it is in a gap between screens), fully inside that work area.
    /// `at`: the point that picks the monitor (the cursor when dropping; else the icon's center).
    fn snap(&self, x: i32, y: i32, at: Option<POINT>) -> (i32, i32) {
        use windows_sys::Win32::Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoW, MonitorFromPoint, MONITORINFO,
            MONITOR_DEFAULTTONEAREST,
        };
        let (sx, sy) = self.spacing();
        let mut pt = at.unwrap_or(POINT {
            x: x + sx / 2,
            y: y + sy / 2,
        });
        unsafe { ClientToScreen(self.list, &mut pt) };
        let mut mi: MONITORINFO = unsafe { zeroed() };
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        let wa = unsafe {
            let m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(m, &mut mi) == 0 {
                return (x, y);
            }
            let mut tl = POINT {
                x: mi.rcWork.left,
                y: mi.rcWork.top,
            };
            let mut br = POINT {
                x: mi.rcWork.right,
                y: mi.rcWork.bottom,
            };
            ScreenToClient(self.list, &mut tl);
            ScreenToClient(self.list, &mut br);
            RECT {
                left: tl.x,
                top: tl.y,
                right: br.x,
                bottom: br.y,
            }
        };
        let cols = ((wa.right - wa.left) / sx).max(1);
        let rows = ((wa.bottom - wa.top) / sy).max(1);
        // The position is the icon's; a wide label sticks out left of it. Keep it on screen.
        let pad = if self.items.is_empty() {
            0
        } else {
            let (px, _) = self.item_pos(0);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            }; // LVIR_BOUNDS
            send(self.list, 0x100E, 0, &mut rc as *mut _ as isize); // LVM_GETITEMRECT
            (px - rc.left).clamp(0, sx / 2)
        };
        let cx = ((x - pad - wa.left + sx / 2).div_euclid(sx)).clamp(0, cols - 1);
        let cy = ((y - wa.top + sy / 2).div_euclid(sy)).clamp(0, rows - 1);
        (wa.left + pad + cx * sx, wa.top + cy * sy)
    }

    fn item_pos(&self, i: usize) -> (i32, i32) {
        let mut p = POINT { x: 0, y: 0 };
        send(self.list, LVM_GETITEMPOSITION, i, &mut p as *mut _ as isize);
        (p.x, p.y)
    }

    fn remember(&mut self) {
        for i in 0..self.items.len() {
            let p = self.item_pos(i);
            self.pos.insert(self.items[i].name.clone(), p);
        }
    }

    fn save_layout(&mut self) {
        self.remember();
        let _ = std::fs::create_dir_all(common::data_dir());
        let mut v: Vec<_> = self.pos.iter().collect();
        v.sort();
        let s: String = v
            .iter()
            .map(|(n, (x, y))| format!("{n}\t{x}\t{y}\n"))
            .collect();
        let _ = std::fs::write(layout_file(), s);
    }

    /// Rebuild the list from disk, keeping positions by name.
    fn reload(&mut self) {
        self.remember();
        if let Some((n, p)) = &self.pending {
            self.pos.insert(n.clone(), *p);
        }
        self.items = list_items(&self.dirs);
        send(self.list, LVM_DELETEALLITEMS, 0, 0);
        let (sx, sy) = self.spacing();
        let wa = self.work_area();
        let rows = ((wa.bottom - wa.top) / sy).max(1);
        let cell = |x: i32, y: i32| ((x - wa.left) / sx, (y - wa.top) / sy);
        let mut used: Vec<(i32, i32)> = if self.auto {
            Vec::new()
        } else {
            self.items
                .iter()
                .filter_map(|it| self.pos.get(&it.name))
                .map(|&(x, y)| cell(x, y))
                .collect()
        };
        let mut next = 0i32;
        for (i, it) in self.items.iter().enumerate() {
            let (icon, overlay) = icon_of(it);
            let label = if self.names && !self.nonames.contains(&it.name) {
                it.name.as_str()
            } else {
                ""
            };
            let text = wide(label);
            let mut lv: LVITEMW = unsafe { zeroed() };
            lv.mask = LVIF_TEXT | LVIF_IMAGE | LVIF_PARAM | LVIF_STATE;
            lv.iItem = i as i32;
            lv.pszText = text.as_ptr() as *mut u16;
            lv.iImage = icon;
            lv.lParam = i as isize;
            lv.state = overlay << 8;
            lv.stateMask = LVIS_OVERLAYMASK;
            send(self.list, LVM_INSERTITEMW, 0, &lv as *const _ as isize);
            let (x, y) = match self.pos.get(&it.name) {
                Some(&(x, y)) if !self.auto => self.snap(x, y, None),
                _ => loop {
                    // Next free grid cell: top to bottom, then the next column.
                    let c = (next / rows, next % rows);
                    next += 1;
                    if !used.contains(&c) {
                        used.push(c);
                        break (wa.left + c.0 * sx, wa.top + c.1 * sy);
                    }
                },
            };
            let p = POINT { x, y };
            send(self.list, LVM_SETITEMPOSITION32, i, &p as *const _ as isize);
        }
        if let Some((n, _)) = self.pending.take() {
            let found = self.items.iter().position(|it| it.name == n);
            slog!("new folder {n}: {found:?}");
            if let Some(i) = found {
                // Posted: the edit notifications need this state, which is borrowed now.
                unsafe { PostMessageW(GetParent(self.list), WM_EDIT, i, 0) };
            }
        }
    }

    fn selected(&self) -> Vec<usize> {
        let mut v = Vec::new();
        let mut i = -1isize;
        loop {
            i = send(self.list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED);
            if i < 0 {
                break;
            }
            v.push(i as usize);
        }
        v
    }

    fn sel_paths(&self) -> Vec<PathBuf> {
        self.selected()
            .into_iter()
            .filter(|&i| self.items[i].special == Special::No)
            .map(|i| self.items[i].path.clone())
            .collect()
    }

    fn desktop_dir(&self) -> PathBuf {
        self.dirs.first().cloned().unwrap_or_default()
    }

    fn set_icons(&mut self) {
        let mut p = null_mut();
        unsafe {
            SHGetImageList(
                if self.small {
                    SHIL_LARGE
                } else {
                    SHIL_EXTRALARGE
                },
                &IID_IIMAGELIST,
                &mut p,
            )
        };
        send(self.list, LVM_SETIMAGELIST, LVSIL_NORMAL, p as isize);
    }
}

fn open_item(special: Special, path: &Path, h: HWND) {
    match special {
        Special::Computer => shell::open_folder(Path::new("")),
        Special::Recycle => {
            let _ = h;
            shell::exec("shell:RecycleBinFolder", "", None, None);
        }
        Special::No if path.is_dir() => shell::open_folder(path),
        Special::No => {
            shell::allow_foreground();
            ops::open(h, path);
        }
    }
}

fn popup(h: HWND, items: &[(usize, &str, bool)], x: i32, y: i32) -> usize {
    unsafe {
        let m = CreatePopupMenu();
        for &(id, t, checked) in items {
            if id == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
            } else {
                AppendMenuW(
                    m,
                    MF_STRING | if checked { MF_CHECKED } else { 0 },
                    id,
                    wide(t).as_ptr(),
                );
            }
        }
        common::menuicon::apply(m);
        SetForegroundWindow(GetAncestor(h, GA_ROOT));
        let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, h, null());
        DestroyMenu(m);
        c.max(0) as usize
    }
}

fn exec(t: &str) {
    shell::exec(t, "", None, None);
}

fn background_menu(h: HWND, x: i32, y: i32) {
    let Some((small, auto, names, list)) = with(|s| (s.small, s.auto, s.names, s.list)) else {
        return;
    };
    let mut items: Vec<(usize, &str, bool)> = vec![
        (1, "Medium icons", !small),
        (2, "Small icons", small),
        (3, "Auto arrange icons", auto),
        (4, "Show icon names", names),
        (0, "", false),
        (5, "Refresh", false),
        (0, "", false),
    ];
    if ops::can_paste() {
        items.push((6, "Paste", false));
    }
    items.extend([
        (7, "New folder", false),
        (0, "", false),
        (8, "Screen resolution", false),
        (9, "Personalize", false),
    ]);
    match popup(h, &items, x, y) {
        c @ (1 | 2) => {
            with(|s| {
                s.small = c == 2;
                s.set_icons();
                s.reload();
                s.save_settings();
            });
        }
        3 => {
            with(|s| {
                s.auto = !s.auto;
                let st = unsafe { GetWindowLongW(s.list, GWL_STYLE) } as u32;
                let st = if s.auto {
                    st | LVS_AUTOARRANGE
                } else {
                    st & !LVS_AUTOARRANGE
                };
                unsafe { SetWindowLongW(s.list, GWL_STYLE, st as i32) };
                s.reload();
                s.save_layout();
                s.save_settings();
            });
        }
        4 => {
            with(|s| {
                s.names = !s.names;
                s.reload();
                s.save_settings();
            });
        }
        5 => {
            with(|s| s.reload());
        }
        6 => {
            if let (Some((paths, cut)), Some(d)) =
                (ops::get_clipboard(h), with(|s| s.desktop_dir()))
            {
                ops::transfer(&paths, &d, cut);
            }
        }
        7 => {
            let Some(dir) = with(|s| s.desktop_dir()) else {
                return;
            };
            if let Some(name) = ops::new_folder(&dir) {
                let mut p = POINT { x, y };
                unsafe { ScreenToClient(list, &mut p) };
                with(|s| {
                    s.pending = Some((name, (p.x, p.y)));
                    s.reload();
                });
            }
        }
        8 => exec("ms-settings:display"),
        9 => exec("ms-settings:personalization"),
        _ => {}
    }
}

fn item_menu(h: HWND, x: i32, y: i32) {
    let Some((sel, first, paths, list, hidden)) = with(|s| {
        let sel = s.selected();
        let first = sel
            .first()
            .map(|&i| (s.items[i].special, s.items[i].path.clone()));
        // Name toggle state of the selection: hidden if all selected names are hidden.
        let hidden = !sel.is_empty() && sel.iter().all(|&i| s.nonames.contains(&s.items[i].name));
        (sel, first, s.sel_paths(), s.list, hidden)
    }) else {
        return;
    };
    let name_item = if hidden { "Show name" } else { "Hide name" };
    if let (1, Some((special, path))) = (sel.len(), &first) {
        if *special != Special::No {
            let mut items = vec![(1, "Open", false)];
            if *special == Special::Recycle {
                items.push((2, "Empty Recycle Bin", false));
            }
            items.extend([(0, "", false), (3, name_item, false)]);
            match popup(h, &items, x, y) {
                1 => open_item(*special, path, h),
                3 => toggle_names(&sel, hidden),
                2 => unsafe {
                    SHEmptyRecycleBinW(h, null(), 0);
                },
                _ => {}
            }
            return;
        }
    }
    if paths.is_empty() {
        return;
    }
    let ext = unsafe { GetKeyState(0x10) } < 0;
    match ctx::show_with(h as isize, &paths, x, y, ext, &[(1, name_item)]) {
        ctx::Action::Extra(1) => toggle_names(&sel, hidden),
        ctx::Action::Open | ctx::Action::OpenNew => {
            for p in paths.iter().filter(|p| p.is_dir()) {
                shell::open_folder(p);
            }
        }
        ctx::Action::Cut => ops::set_clipboard(h, &paths, true),
        ctx::Action::Copy => ops::set_clipboard(h, &paths, false),
        ctx::Action::Paste => {
            if let (Some((src, cut)), true) =
                (ops::get_clipboard(h), paths.len() == 1 && paths[0].is_dir())
            {
                ops::transfer(&src, &paths[0], cut);
            }
        }
        ctx::Action::Delete => ops::delete(h, &paths, ext),
        ctx::Action::Rename => {
            send(list, LVM_EDITLABELW, sel[0], 0);
        }
        _ => {}
    }
}

/// Show or hide the names of the selected icons (`show` = they are hidden now).
fn toggle_names(sel: &[usize], show: bool) {
    with(|s| {
        for &i in sel {
            let n = s.items[i].name.clone();
            if show {
                s.nonames.remove(&n);
            } else {
                s.nonames.insert(n);
            }
        }
        s.reload();
        s.save_settings();
    });
}

fn notify(h: HWND, nm: &NMHDR, lp: LPARAM) -> Option<LRESULT> {
    match nm.code as i32 {
        LVN_ITEMACTIVATE => {
            let v: Vec<(Special, PathBuf)> = with(|s| {
                s.selected()
                    .into_iter()
                    .map(|i| (s.items[i].special, s.items[i].path.clone()))
                    .collect()
            })
            .unwrap_or_default();
            for (sp, p) in v {
                open_item(sp, &p, h);
            }
            Some(0)
        }
        NM_RCLICK => {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            let on_item = with(|s| {
                // LVHITTESTINFO: pt, flags, iItem, iSubItem, iGroup
                let mut ht = [0i32; 6];
                let mut c = pt;
                unsafe { ScreenToClient(s.list, &mut c) };
                ht[0] = c.x;
                ht[1] = c.y;
                send(s.list, LVM_HITTEST, 0, ht.as_mut_ptr() as isize) >= 0
                    && !s.selected().is_empty()
            })
            .unwrap_or(false);
            if on_item {
                item_menu(h, pt.x, pt.y);
            } else {
                background_menu(h, pt.x, pt.y);
            }
            Some(0)
        }
        LVN_BEGINDRAG => {
            // Move icons: remember each selected item's offset from the cursor.
            let nl = unsafe { &*(lp as *const NMLISTVIEW) };
            let start = nl.ptAction;
            with(|s| {
                let v = s.selected().into_iter().map(|i| {
                    let (x, y) = s.item_pos(i);
                    (
                        i,
                        POINT {
                            x: x - start.x,
                            y: y - start.y,
                        },
                    )
                });
                s.moving = Some((v.collect(), start));
                s.drag_img = drag_image(s);
            });
            unsafe {
                SetCapture(h);
                ImageList_DragEnter(h, start.x, start.y);
            }
            Some(0)
        }
        LVN_KEYDOWN => {
            let kd = unsafe { &*(lp as *const NMLVKEYDOWN) };
            let ctrl = unsafe { GetKeyState(0x11) } < 0;
            let shift = unsafe { GetKeyState(0x10) } < 0;
            let Some((paths, list, dir)) = with(|s| (s.sel_paths(), s.list, s.desktop_dir()))
            else {
                return Some(0);
            };
            match (kd.wVKey, ctrl) {
                (0x2E, _) => ops::delete(h, &paths, shift),
                (0x71, _) => {
                    let f = send(list, LVM_GETNEXTITEM, usize::MAX, LVNI_FOCUSED);
                    if f >= 0 {
                        send(list, LVM_EDITLABELW, f as usize, 0);
                    }
                }
                (0x74, _) => {
                    with(|s| s.reload());
                }
                (0x41, true) => {
                    let mut it: LVITEMW = unsafe { zeroed() };
                    it.state = LVIS_SELECTED;
                    it.stateMask = LVIS_SELECTED;
                    send(list, LVM_SETITEMSTATE, usize::MAX, &it as *const _ as isize);
                }
                (0x43, true) => ops::set_clipboard(h, &paths, false),
                (0x58, true) => ops::set_clipboard(h, &paths, true),
                (0x56, true) => {
                    if let Some((src, cut)) = ops::get_clipboard(h) {
                        ops::transfer(&src, &dir, cut);
                    }
                }
                _ => {}
            }
            Some(0)
        }
        LVN_BEGINLABELEDITW => {
            let di = unsafe { &*(lp as *const NMLVDISPINFOW) };
            let Some((special, path, list, name, hidden)) = with(|s| {
                s.items.get(di.item.iItem as usize).map(|it| {
                    (
                        it.special,
                        it.path.clone(),
                        s.list,
                        it.name.clone(),
                        !s.names || s.nonames.contains(&it.name),
                    )
                })
            })
            .flatten() else {
                return Some(1);
            };
            if special != Special::No {
                return Some(1);
            }
            if hidden {
                // The label is empty: edit the real name.
                let ed = send(list, LVM_GETEDITCONTROL, 0, 0) as HWND;
                let w = wide(&name);
                unsafe { SetWindowTextW(ed, w.as_ptr()) };
            }
            // Select the name without the extension, like Explorer.
            let shown_ext = !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"));
            if !path.is_dir() && shown_ext {
                if let Some(stem) = path.file_stem() {
                    let n = stem.to_string_lossy().encode_utf16().count();
                    let ed = send(list, LVM_GETEDITCONTROL, 0, 0) as HWND;
                    unsafe { PostMessageW(ed, EM_SETSEL, 0, n as isize) };
                }
            }
            Some(0)
        }
        LVN_ENDLABELEDITW => {
            let di = unsafe { &*(lp as *const NMLVDISPINFOW) };
            if di.item.pszText.is_null() {
                return Some(0);
            }
            let n = (0..)
                .take_while(|&i| unsafe { *di.item.pszText.add(i) } != 0)
                .count();
            let mut new =
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(di.item.pszText, n) });
            let idx = di.item.iItem as usize;
            let Some((from, old, at)) = with(|s| {
                s.items
                    .get(idx)
                    .map(|it| (it.path.clone(), it.name.clone(), s.item_pos(idx)))
            })
            .flatten() else {
                return Some(0);
            };
            // Shortcuts show without .lnk: keep the extension on rename.
            if let Some(e) = from
                .extension()
                .filter(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url"))
            {
                new = format!("{new}.{}", e.to_string_lossy());
            }
            match ops::rename(&from, &new) {
                Ok(to) => {
                    let shown_name = if to.extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url")
                    }) {
                        to.file_stem()
                    } else {
                        to.file_name()
                    }
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                    let keep_hidden = with(|s| {
                        s.pos.remove(&old);
                        s.pos.insert(shown_name.clone(), at);
                        let hidden = s.nonames.remove(&old);
                        if hidden {
                            s.nonames.insert(shown_name.clone());
                            s.save_settings();
                        }
                        if let Some(it) = s.items.get_mut(idx) {
                            it.name = shown_name;
                            it.path = to;
                        }
                        s.save_layout();
                        hidden || !s.names
                    });
                    // 1 = take the typed text as the label; not when names are hidden.
                    Some(if keep_hidden == Some(true) { 0 } else { 1 })
                }
                Err(e) => {
                    let (m, t) = (wide(&e), wide("Rename"));
                    unsafe { MessageBoxW(h, m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
                    Some(0)
                }
            }
        }
        _ => None,
    }
}

/// End of an icon move: every moved item goes to cursor + its offset, snapped to the grid.
fn finish_move(x: i32, y: i32) {
    with(|s| {
        let Some((items, start)) = s.moving.take() else {
            return;
        };
        if (x - start.x).abs() < 3 && (y - start.y).abs() < 3 {
            return;
        }
        for (i, off) in items {
            let (nx, ny) = s.snap(x + off.x, y + off.y, Some(POINT { x, y }));
            let p = POINT { x: nx, y: ny };
            send(s.list, LVM_SETITEMPOSITION32, i, &p as *const _ as isize);
        }
        s.save_layout();
    });
}

unsafe extern "system" fn view_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_ERASEBKGND | WM_PRINTCLIENT => {
            wallpaper::paint(wp as HDC);
            return 1;
        }
        WM_NOTIFY => {
            let nm = &*(lp as *const NMHDR);
            if let Some(r) = notify(h, nm, lp) {
                return r;
            }
        }
        WM_LBUTTONUP if with(|s| s.moving.is_some()) == Some(true) => {
            let x = (lp & 0xFFFF) as i16 as i32;
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            end_drag_image(h);
            finish_move(x, y);
            ReleaseCapture();
            return 0;
        }
        WM_CAPTURECHANGED => {
            end_drag_image(h);
            with(|s| s.moving = None);
        }
        WM_MOUSEMOVE if with(|s| s.drag_img != 0) == Some(true) => {
            ImageList_DragMove(
                (lp & 0xFFFF) as i16 as i32,
                ((lp >> 16) & 0xFFFF) as i16 as i32,
            );
            return 0;
        }
        // Files dropped from Explorer/Files onto the desktop.
        WM_DROPFILES => {
            use windows_sys::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};
            let hd = wp as HDROP;
            let n = DragQueryFileW(hd, u32::MAX, null_mut(), 0);
            let mut srcs = Vec::new();
            for i in 0..n {
                let len = DragQueryFileW(hd, i, null_mut(), 0) as usize;
                let mut b = vec![0u16; len + 1];
                if len > 0 && DragQueryFileW(hd, i, b.as_mut_ptr(), b.len() as u32) as usize == len
                {
                    srcs.push(std::path::PathBuf::from(String::from_utf16_lossy(
                        &b[..len],
                    )));
                }
            }
            DragFinish(hd);
            if let Some(dir) = with(|s| s.desktop_dir()) {
                srcs.retain(|p| p.parent() != Some(dir.as_path()));
                if !srcs.is_empty() {
                    let root = |p: &std::path::Path| {
                        p.components()
                            .next()
                            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                    };
                    let (ctrl, shift) = (GetKeyState(0x11) < 0, GetKeyState(0x10) < 0);
                    let mv = shift || (!ctrl && root(&srcs[0]) == root(&dir));
                    ops::transfer(&srcs, &dir, mv);
                }
            }
            return 0;
        }
        WM_TIMER if wp == TIMER_RELOAD => {
            KillTimer(h, TIMER_RELOAD);
            // Not while renaming: rebuilding the list would cancel the edit.
            if with(|s| send(s.list, LVM_GETEDITCONTROL, 0, 0) != 0) == Some(true) {
                SetTimer(h, TIMER_RELOAD, 500, None);
                return 0;
            }
            with(|s| s.reload());
            return 0;
        }
        WM_RELOAD => {
            SetTimer(h, TIMER_RELOAD, 300, None);
            return 0;
        }
        WM_EDIT => {
            if let Some(l) = with(|s| s.list) {
                SetForegroundWindow(GetAncestor(h, GA_ROOT));
                SetFocus(l);
                send(l, LVM_ENSUREVISIBLE, wp, 0);
                send(l, LVM_EDITLABELW, wp, 0);
            }
            return 0;
        }
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
            if let Some(r) = ctx::handle_msg(m, wp, lp) {
                return r;
            }
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

unsafe extern "system" fn progman_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_SIZE if wp == 1 => {
            // SIZE_MINIMIZED: the desktop never stays minimized.
            ShowWindowAsync(h, SW_SHOWNOACTIVATE);
            return 0;
        }
        // Always the bottom-most window.
        WM_WINDOWPOSCHANGING => {
            let p = &mut *(lp as *mut WINDOWPOS);
            p.hwndInsertAfter = HWND_BOTTOM;
            return 0;
        }
        WM_ERASEBKGND => {
            wallpaper::paint(wp as HDC);
            return 1;
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
            wallpaper::reset();
            fit(h);
            if let Some(l) = with(|s| s.list) {
                InvalidateRect(l, null(), 1);
            }
            InvalidateRect(h, null(), 1);
        }
        WM_SETFOCUS => {
            if let Some(l) = with(|s| s.list) {
                SetFocus(l);
            }
            return 0;
        }
        WM_CLOSE => {
            if wp != CLOSE_TOKEN {
                return 0;
            }
            with(|s| s.save_layout());
            DestroyWindow(h);
            return 0;
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

/// Cover the whole virtual screen.
fn fit(progman: HWND) {
    unsafe {
        let (x, y) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        );
        let (w, hh) = (
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );
        SetWindowPos(progman, HWND_BOTTOM, x, y, w, hh, SWP_NOACTIVATE);
        let view = GetWindow(progman, GW_CHILD);
        if !view.is_null() {
            MoveWindow(view, 0, 0, w, hh, 1);
            let list = GetWindow(view, GW_CHILD);
            if !list.is_null() {
                MoveWindow(list, 0, 0, w, hh, 1);
            }
        }
    }
}

fn register(name: &str, proc_: WNDPROC) {
    unsafe {
        let n = wide(name);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc_,
            hInstance: GetModuleHandleW(null()),
            lpszClassName: n.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            style: CS_DBLCLKS,
            ..zeroed()
        };
        RegisterClassExW(&wc);
    }
}

/// Change notifications for the desktop folders -> WM_RELOAD (debounced there).
fn watch(dirs: Vec<PathBuf>, view: HWND) {
    let v = view as usize;
    std::thread::spawn(move || unsafe {
        let mut hs: Vec<HANDLE> = Vec::new();
        for d in &dirs {
            let w = wide(&d.to_string_lossy());
            let c = FindFirstChangeNotificationW(w.as_ptr(), 0, 0x1 | 0x2 | 0x8 | 0x10);
            if c != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                hs.push(c);
            }
        }
        while !hs.is_empty() {
            let r = WaitForMultipleObjects(hs.len() as u32, hs.as_ptr(), 0, u32::MAX) as usize;
            if r >= hs.len() {
                break;
            }
            PostMessageW(v as HWND, WM_RELOAD, 0, 0);
            if FindNextChangeNotification(hs[r]) == 0 {
                break;
            }
        }
        for c in hs {
            FindCloseChangeNotification(c);
        }
    });
}

/// SetShellWindow: makes us GetShellWindow() (apps use it, e.g. to start unelevated).
fn set_shell_window(h: HWND) {
    unsafe {
        let u = GetModuleHandleW(wide("user32.dll").as_ptr());
        if let Some(f) = GetProcAddress(u, c"SetShellWindow".as_ptr() as _) {
            let f: unsafe extern "system" fn(HWND) -> i32 = std::mem::transmute(f);
            if f(h) == 0 {
                slog!("SetShellWindow failed");
            }
        }
    }
}

fn ipc(progman: usize) {
    std::thread::spawn(move || loop {
        let p = common::child::connect_retry(Role::Desktop);
        let _ = p.send(&Msg::Event {
            name: "desktop.ready".into(),
        });
        loop {
            match p.recv() {
                Ok(Some(Msg::Shutdown)) => {
                    let _ = p.send(&Msg::Closing);
                    unsafe { PostMessageW(progman as HWND, WM_CLOSE, CLOSE_TOKEN, 0) };
                    return;
                }
                Ok(Some(Msg::Ping)) => {
                    let _ = p.send(&Msg::Pong);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
}

fn main() {
    // Explorer is the shell (dev mode): its desktop stays; just answer the host.
    let force = std::env::args().any(|a| a == "--force");
    // (ShellAppRuntime's hidden Progman does not count.)
    if !force && common::apphost::explorer_has("Progman") {
        common::child::run_stub(Role::Desktop);
    }
    common::apphost::hide_its_windows();
    common::log::init("desktop");
    let Some(_inst) = common::single_instance("desktop") else {
        std::process::exit(common::child::EXIT_DUP);
    };
    unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _,
        );
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES,
        };
        InitCommonControlsEx(&icc);
        register("Progman", Some(progman_proc));
        register("SHELLDLL_DefView", Some(view_proc));
        let inst = GetModuleHandleW(null());
        let progman = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            wide("Progman").as_ptr(),
            wide("Program Manager").as_ptr(),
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
        let view = CreateWindowExW(
            0,
            wide("SHELLDLL_DefView").as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            progman,
            null_mut(),
            inst,
            null(),
        );
        windows_sys::Win32::UI::Shell::DragAcceptFiles(view, 1);
        let list = CreateWindowExW(
            0,
            wide("SysListView32").as_ptr(),
            wide("FolderView").as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | LVS_ICON
                | LVS_EDITLABELS
                | LVS_ALIGNLEFT
                | LVS_SHAREIMAGELISTS
                | LVS_NOSCROLL,
            0,
            0,
            0,
            0,
            view,
            1usize as _,
            inst,
            null(),
        );
        send(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_DOUBLEBUFFER | LVS_EX_TRANSPARENTBKGND | LVS_EX_TRANSPARENTSHADOWTEXT) as isize,
        );
        // Explorer's desktop font: the icon title font, smoothed (ClearType).
        let mut lf: windows_sys::Win32::Graphics::Gdi::LOGFONTW = zeroed();
        SystemParametersInfoW(
            SPI_GETICONTITLELOGFONT,
            size_of::<windows_sys::Win32::Graphics::Gdi::LOGFONTW>() as u32,
            &mut lf as *mut _ as _,
            0,
        );
        lf.lfQuality = 5; // CLEARTYPE_QUALITY
        let font = windows_sys::Win32::Graphics::Gdi::CreateFontIndirectW(&lf);
        send(list, WM_SETFONT, font as usize, 1);
        send(list, LVM_SETBKCOLOR, 0, CLR_NONE);
        send(list, LVM_SETTEXTBKCOLOR, 0, CLR_NONE);
        send(list, LVM_SETTEXTCOLOR, 0, 0x00FF_FFFF);
        let dirs: Vec<PathBuf> = [known(&FOLDERID_Desktop), known(&FOLDERID_PublicDesktop)]
            .into_iter()
            .flatten()
            .collect();
        let cfg = Settings::load();
        ST.with(|c| {
            *c.borrow_mut() = Some(St {
                list,
                items: Vec::new(),
                pos: load_layout(),
                dirs: dirs.clone(),
                small: cfg.small,
                auto: cfg.auto,
                names: cfg.names,
                nonames: cfg.nonames,
                drag_img: 0,
                moving: None,
                pending: None,
            })
        });
        if cfg.auto {
            let st = GetWindowLongW(list, GWL_STYLE) as u32 | LVS_AUTOARRANGE;
            SetWindowLongW(list, GWL_STYLE, st as i32);
        }
        fit(progman);
        with(|s| {
            s.set_icons();
            s.reload();
        });
        ShowWindow(progman, SW_SHOWNOACTIVATE);
        set_shell_window(progman);
        watch(dirs, view);
        ipc(progman as usize);
        slog!("desktop up, {} items", with(|s| s.items.len()).unwrap_or(0));
        // Startup touched a lot (shell icon code, GDI+): give those pages back.
        windows_sys::Win32::System::Threading::SetProcessWorkingSetSize(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
        );
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// View options, kept in `%LOCALAPPDATA%\Taskbar\desktop-settings.txt`.
struct Settings {
    small: bool,
    auto: bool,
    names: bool,
    nonames: std::collections::HashSet<String>,
}

impl Settings {
    fn file() -> PathBuf {
        common::data_dir().join("desktop-settings.txt")
    }

    fn load() -> Settings {
        let mut s = Settings {
            small: false,
            auto: false,
            names: true,
            nonames: Default::default(),
        };
        for l in std::fs::read_to_string(Self::file())
            .unwrap_or_default()
            .lines()
        {
            match l.split_once('=') {
                Some(("small", v)) => s.small = v == "1",
                Some(("auto", v)) => s.auto = v == "1",
                Some(("names", v)) => s.names = v != "0",
                Some(("noname", v)) => {
                    s.nonames.insert(v.to_string());
                }
                _ => {}
            }
        }
        s
    }
}

impl St {
    fn save_settings(&self) {
        let b = |v: bool| if v { "1" } else { "0" };
        let mut out = format!(
            "small={}\nauto={}\nnames={}\n",
            b(self.small),
            b(self.auto),
            b(self.names)
        );
        let mut v: Vec<_> = self.nonames.iter().collect();
        v.sort();
        for n in v {
            out += &format!("noname={n}\n");
        }
        let _ = std::fs::create_dir_all(common::data_dir());
        let _ = std::fs::write(Settings::file(), out);
    }
}

const LVM_CREATEDRAGIMAGE: u32 = 0x1021;

/// Image of the selected icons (up to 16) for the move, as Explorer shows it under
/// the cursor. Started with the hotspot at the cursor's offset into it.
fn drag_image(s: &St) -> isize {
    let Some((items, start)) = &s.moving else {
        return 0;
    };
    let mut base: (isize, POINT) = (0, POINT { x: 0, y: 0 });
    for &(i, _) in items.iter().take(16) {
        let mut p = POINT { x: 0, y: 0 };
        let img = send(s.list, LVM_CREATEDRAGIMAGE, i, &mut p as *mut _ as isize);
        if img == 0 {
            continue;
        }
        if base.0 == 0 {
            base = (img, p);
            continue;
        }
        // Merge into one image; the merged list grows to the left/up as needed.
        let (dx, dy) = (p.x - base.1.x, p.y - base.1.y);
        let merged = unsafe { ImageList_Merge(base.0 as _, 0, img as _, 0, dx, dy) } as isize;
        unsafe { ImageList_Destroy(img as _) };
        if merged != 0 {
            unsafe { ImageList_Destroy(base.0 as _) };
            base = (
                merged,
                POINT {
                    x: base.1.x.min(p.x),
                    y: base.1.y.min(p.y),
                },
            );
        }
    }
    if base.0 != 0 {
        unsafe { ImageList_BeginDrag(base.0 as _, 0, start.x - base.1.x, start.y - base.1.y) };
    }
    base.0
}

fn end_drag_image(h: HWND) {
    if let Some(img) = with(|s| std::mem::take(&mut s.drag_img)) {
        if img != 0 {
            unsafe {
                ImageList_DragLeave(h);
                ImageList_EndDrag();
                ImageList_Destroy(img as _);
            }
        }
    }
}
