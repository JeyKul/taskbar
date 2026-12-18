//! One Explorer window, laid out like Windows 7: navigation bar (back/forward,
//! breadcrumb address, refresh, search), command bar (Organize, Open, New folder,
//! Views), navigation tree, virtual list view, details pane.
//! Own drawing for the bars (no system artwork), system controls for tree and list.

use crate::model::{self, Col, Entry, Icons, Types, COLS};
use crate::{ctx, net, netdlg, ops, prefs};
use common::wide;
use std::collections::HashSet;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleDC, CreateFontIndirectW, CreateFontW,
    CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetStockObject, GradientFill, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor,
    DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    GRADIENT_FILL_RECT_V, GRADIENT_RECT, HDC, HFONT, LOGFONTW, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT, TRIVERTEX,
};
use windows_sys::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects};
use windows_sys::Win32::UI::Controls::{
    ImageList_Draw, SetWindowTheme, HDITEMW, LVCOLUMNW, NMCUSTOMDRAW, NMHDR, NMITEMACTIVATE,
    NMLISTVIEW, NMLVDISPINFOW, NMLVFINDITEMW, NMLVKEYDOWN, NMTREEVIEWW, TVINSERTSTRUCTW, TVITEMW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos,
    SHGetImageList, SHGetKnownFolderPath,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const WM_LOADED: u32 = WM_APP + 1;
pub const WM_CHANGED: u32 = WM_APP + 2;
pub const WM_NAV: u32 = WM_APP + 4;
/// Drive labels/icons read on a worker: Box<(u32 gen, Vec<(PathBuf, String, i32)>)>.
const WM_DRIVES: u32 = WM_APP + 8;
/// The open folder's drive or disc went away: Box<PathBuf> (the path that was checked).
const WM_GONE: u32 = WM_APP + 9;
/// A disc or card came, went or finished mounting.
const WM_MEDIA: u32 = WM_APP + 12;

thread_local! {
    /// Media state from the last check (see `media_tick`).
    static MEDIA: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Without Explorer, Windows only notices an inserted or ejected disc when something asks
/// the drive (no WM_DEVICECHANGE otherwise). So while Files has windows open, ask the CD
/// and removable drives every 2 s and tell the windows when that changes. One timer for
/// the process, a handful of tiny IOCTLs; recorded as a deliberate exception to no-polling.
fn start_media_watch() {
    MEDIA.with(|m| m.set(model::media_mask()));
    unsafe { SetTimer(null_mut(), 0, 2000, Some(media_tick)) };
}

unsafe extern "system" fn media_tick(_: HWND, _: u32, _: usize, _: u32) {
    let now = model::media_mask();
    let prev = MEDIA.with(|m| m.replace(now));
    if now == prev {
        return;
    }
    let tid = windows_sys::Win32::System::Threading::GetCurrentThreadId();
    EnumThreadWindows(tid, Some(post_media), 0);
    let added = now & !prev;
    if added != 0 {
        // A disc is readable only once it has spun up and mounted (often 10+ s later):
        // wait for that off the window thread, then refresh again.
        std::thread::spawn(move || {
            for _ in 0..30 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if (0..26)
                    .filter(|i| added & (1 << i) != 0)
                    .all(|i| model::volume_ready((b'A' + i as u8) as char))
                {
                    break;
                }
            }
            unsafe { EnumThreadWindows(tid, Some(post_media), 0) };
        });
    }
}

unsafe extern "system" fn post_media(h: HWND, added: LPARAM) -> i32 {
    if state(h).is_some() && is_files_window(h) {
        PostMessageW(h, WM_MEDIA, added as usize, 0);
    }
    1
}

fn is_files_window(h: HWND) -> bool {
    let mut buf = [0u16; 64];
    let n = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW(h, buf.as_mut_ptr(), 64)
    } as usize;
    String::from_utf16_lossy(&buf[..n]) == CLASS
}
pub const CLASS: &str = "TbFilesWindow";

// WM_NAV codes (keyboard shortcuts from the message loop).
pub const NAV_BACK: usize = 0;
pub const NAV_FWD: usize = 1;
pub const NAV_UP: usize = 2;
pub const NAV_REFRESH: usize = 3;
pub const NAV_ADDR: usize = 4;
pub const NAV_SEARCH: usize = 5;
pub const NAV_NEWWIN: usize = 6;
pub const NAV_CLOSE: usize = 7;
pub const NAV_ADDR_GO: usize = 8;
pub const NAV_ADDR_CANCEL: usize = 9;
pub const NAV_SEARCH_CLEAR: usize = 10;

pub const ID_LIST: i32 = 100;
pub const ID_TREE: i32 = 101;
pub const ID_ADDR: i32 = 102;
pub const ID_SEARCH: i32 = 103;
const TIMER_CHANGED: usize = 1;
/// Focus fade of the glass (runs only while fading).
const TIMER_FADE: usize = 7;

thread_local! {
    /// Fade of the window being painted (0 = glass, 1 = solid); `pal` reads it.
    static CUR_FADE: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

// Common controls messages/notifications (numeric: stable Win32 ABI).
const LVM_SETIMAGELIST: u32 = 0x1003;
const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_ENSUREVISIBLE: u32 = 0x1013;
const LVM_GETITEMRECT: u32 = 0x100E;
const LVM_SCROLL: u32 = 0x1014;
const LVM_GETTOPINDEX: u32 = 0x1027;
const LVM_GETEDITCONTROL: u32 = 0x1018;
const LVM_GETHEADER: u32 = 0x101F;
const LVM_SETITEMSTATE: u32 = 0x102B;
const LVM_GETITEMSTATE: u32 = 0x102C;
const LVM_GETHOTITEM: u32 = 0x103D;
const LVM_SETITEMCOUNT: u32 = 0x102F;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_EDITLABELW: u32 = 0x1076;
const LVM_SETVIEW: u32 = 0x108E;
const LVN_ITEMCHANGED: i32 = -101;
const LVN_ITEMACTIVATE: i32 = -114;
const LVN_COLUMNCLICK: i32 = -108;
const LVN_KEYDOWN: i32 = -155;
const LVN_BEGINLABELEDITW: i32 = -175;
const LVN_ENDLABELEDITW: i32 = -176;
const LVN_GETDISPINFOW: i32 = -177;
const LVN_ODFINDITEMW: i32 = -179;
const NM_RCLICK: i32 = -5;
const LVS_REPORT: u32 = 1;
const LVS_SHOWSELALWAYS: u32 = 8;
const LVS_SHAREIMAGELISTS: u32 = 0x40;
const LVS_EDITLABELS: u32 = 0x200;
const LVS_OWNERDATA: u32 = 0x1000;
const LVS_EX_FULLROWSELECT: usize = 0x20;
const LVS_EX_HEADERDRAGDROP: usize = 0x10;
const LVS_EX_LABELTIP: usize = 0x4000;
const LVS_EX_DOUBLEBUFFER: usize = 0x10000;
const LVIF_TEXT: u32 = 1;
const LVIF_IMAGE: u32 = 2;
const LVIS_FOCUSED: u32 = 1;
const LVIS_SELECTED: u32 = 2;
const LVNI_FOCUSED: usize = 1;
const LVNI_SELECTED: usize = 2;
const LVSIL_NORMAL: usize = 0;
const LVSIL_SMALL: usize = 1;
const LVCF_FMT: u32 = 1;
const LVCF_WIDTH: u32 = 2;
const LVCF_TEXT: u32 = 4;
const LVCFMT_RIGHT: i32 = 1;
const LVFI_STRING: u32 = 2;
const LVFI_PARTIAL: u32 = 8;
const LVSICF_NOSCROLL: isize = 2;
const LV_VIEW_ICON: usize = 0;
const LV_VIEW_DETAILS: usize = 1;
const LV_VIEW_SMALLICON: usize = 2;
const LV_VIEW_LIST: usize = 3;
const LV_VIEW_TILE: usize = 4;
const HDM_GETITEMW: u32 = 0x120B;
const HDM_SETITEMW: u32 = 0x120C;
const HDI_FORMAT: u32 = 4;
const HDF_SORTDOWN: i32 = 0x200;
const HDF_SORTUP: i32 = 0x400;
const TVS_HASBUTTONS: u32 = 1;
const TVS_SHOWSELALWAYS: u32 = 0x20;
const TVS_TRACKSELECT: u32 = 0x200;
const TVS_FULLROWSELECT: u32 = 0x1000;
const TVS_NOHSCROLL: u32 = 0x8000;
const TVS_EX_DOUBLEBUFFER: usize = 4;
const TVS_EX_AUTOHSCROLL: usize = 0x20;
const TVS_EX_FADEINOUTEXPANDOS: usize = 0x40;
const TVM_INSERTITEMW: u32 = 0x1132;
const TVM_EXPAND: u32 = 0x1102;
const TVM_SETIMAGELIST: u32 = 0x1109;
const TVM_SETEXTENDEDSTYLE: u32 = 0x112C;
const TVM_SETITEMHEIGHT: u32 = 0x111B;
const TVN_SELCHANGEDW: i32 = -451;
const TVN_ITEMEXPANDINGW: i32 = -454;
const TVE_EXPAND: usize = 2;
const TVIF_TEXT: u32 = 1;
const TVIF_IMAGE: u32 = 2;
const TVIF_PARAM: u32 = 4;
const TVIF_STATE: u32 = 8;
const TVIF_SELECTEDIMAGE: u32 = 0x20;
const TVIF_CHILDREN: u32 = 0x40;
const TVIS_BOLD: u32 = 0x10;
const TVI_LAST: isize = -0xFFFE;
const EM_SETSEL: u32 = 0xB1;
const EM_SETCUEBANNER: u32 = 0x1501;
const EN_CHANGE: u32 = 0x300;
const EN_KILLFOCUS: u32 = 0x200;
const SHIL_LARGE: i32 = 0;
const SHIL_SMALL: i32 = 1;
const SHIL_EXTRALARGE: i32 = 2;
const IID_IIMAGELIST: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);
const ILD_TRANSPARENT: u32 = 1;
const WM_MOUSELEAVE: u32 = 0x2A3;

const fn rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}
/// Window colours. Light = Windows 7 "Sky" (own values), dark = the same layout in
/// slate. With Aero the frame bands are translucent (see pal).
#[derive(Clone, Copy)]
struct Pal {
    dark: bool,
    aero: bool,
    frame: u32,
    nav_top: u32,
    nav_bot: u32,
    frame_edge: u32,
    cmd_top: u32,
    cmd_bot: u32,
    line: u32,
    text: u32,
    text_dim: u32,
    hot_fill: u32,
    hot_line: u32,
    btn_on: u32,
    btn_hot: u32,
    btn_off: u32,
    det_top: u32,
    det_bot: u32,
    white: u32,
    sel_top: u32,
    sel_bot: u32,
    sel_line: u32,
    hov_top: u32,
    hov_bot: u32,
    hov_line: u32,
    bar_top: u32,
    bar_bot: u32,
    bar_line: u32,
    sep: u32,
    det_line: u32,
    err: u32,
}

const LIGHT: Pal = Pal {
    dark: false,
    aero: false,
    frame: rgb(0xCCDDF1),
    nav_top: rgb(0xCCDDF1),
    nav_bot: rgb(0xBDD1EA),
    frame_edge: rgb(0x8EA7C7),
    cmd_top: rgb(0xF6F9FD),
    cmd_bot: rgb(0xDFE8F4),
    line: rgb(0xA0B4CC),
    text: rgb(0x1E395B),
    text_dim: rgb(0x5A6E86),
    hot_fill: rgb(0xE6F0FB),
    hot_line: rgb(0x8EB3DC),
    btn_on: rgb(0x3874B5),
    btn_hot: rgb(0x4C90D8),
    btn_off: rgb(0xB9C6D6),
    det_top: rgb(0xF3F7FB),
    det_bot: rgb(0xE2EAF4),
    white: rgb(0xFFFFFF),
    sel_top: rgb(0xDCEBFC),
    sel_bot: rgb(0xC1DBFC),
    sel_line: rgb(0x7DA2CE),
    hov_top: rgb(0xFAFBFD),
    hov_bot: rgb(0xEBF3FD),
    hov_line: rgb(0xB8D6FB),
    bar_top: rgb(0xE6E6E6),
    bar_bot: rgb(0xF5F5F5),
    bar_line: rgb(0xBCBCBC),
    sep: rgb(0xD5DFE5),
    det_line: rgb(0xC5D3E3),
    err: rgb(0xC42B1C),
};

const DARK: Pal = Pal {
    dark: true,
    aero: false,
    frame: rgb(0x1F2631),
    nav_top: rgb(0x1F2631),
    nav_bot: rgb(0x1A2029),
    frame_edge: rgb(0x3A4656),
    cmd_top: rgb(0x2A313B),
    cmd_bot: rgb(0x232A33),
    line: rgb(0x3E4A5A),
    text: rgb(0xE6EEF8),
    text_dim: rgb(0xA3B1C2),
    hot_fill: rgb(0x2F3B4B),
    hot_line: rgb(0x4F6F96),
    btn_on: rgb(0x4C90D8),
    btn_hot: rgb(0x6AA8EA),
    btn_off: rgb(0x4A5563),
    det_top: rgb(0x262D36),
    det_bot: rgb(0x20262E),
    white: rgb(0x191C21),
    sel_top: rgb(0x2E4A6E),
    sel_bot: rgb(0x27405F),
    sel_line: rgb(0x4D79AD),
    hov_top: rgb(0x283444),
    hov_bot: rgb(0x243040),
    hov_line: rgb(0x3F5A7C),
    bar_top: rgb(0x3A3F46),
    bar_bot: rgb(0x33383F),
    bar_line: rgb(0x555B63),
    sep: rgb(0x2E3640),
    det_line: rgb(0x36414E),
    err: rgb(0xFF99A4),
};

static PAL: std::sync::RwLock<Pal> = std::sync::RwLock::new(LIGHT);
static OPACITY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(50);
/// Aero paints twice (over black = 0, over white = 1); alpha comes from the difference.
static PASS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Re-read the look (light/dark/aero) for all Files windows.
fn reload_pal() -> Pal {
    let mut p = if common::look::dark() { DARK } else { LIGHT };
    p.aero = common::look::aero();
    OPACITY.store(
        common::look::opacity(),
        std::sync::atomic::Ordering::Relaxed,
    );
    common::look::menus(p.dark);
    if let Ok(mut g) = PAL.write() {
        *g = p;
    }
    p
}

/// Colours without glass (native controls, edits).
fn solid_aero() -> bool {
    PAL.read().map(|p| p.aero).unwrap_or(false)
}

fn solid() -> Pal {
    let mut p = PAL.read().map(|p| *p).unwrap_or(LIGHT);
    p.aero = false;
    p
}

/// Current colours. With Aero, the frame bands are their colour at a given opacity over
/// the pass backdrop (Win7: the glass frame flows into the address and command bars).
fn pal() -> Pal {
    let p = PAL.read().map(|p| *p).unwrap_or(LIGHT);
    if !p.aero {
        return p;
    }
    let behind = if PASS.load(std::sync::atomic::Ordering::Relaxed) == 1 {
        255.0
    } else {
        0.0
    };
    let v = OPACITY.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0;
    let glass = |c: u32, a: f32| {
        // Slider: 0 clear, 50 designed, 100 solid.
        let a = if v <= 0.5 {
            a * v * 2.0
        } else {
            a + (1.0 - a) * (v - 0.5) * 2.0
        };
        let one =
            |s: u32| ((((c >> s) & 0xFF) as f32 * a + behind * (1.0 - a)).round() as u32) << s;
        one(0) | one(8) | one(16)
    };
    let f = CUR_FADE.with(|c| c.get());
    let glass = |c: u32, a: f32| common::look::lerp(glass(c, a), c, f);
    let mut g = p;
    g.frame = glass(p.frame, 0.25);
    g.nav_top = glass(p.nav_top, 0.25);
    g.nav_bot = glass(p.nav_bot, 0.35);
    g.cmd_top = glass(p.cmd_top, 0.55);
    g.cmd_bot = glass(p.cmd_bot, 0.65);
    g.det_top = glass(p.det_top, 0.55);
    g.det_bot = glass(p.det_bot, 0.65);
    g.det_line = glass(p.det_line, 0.8);
    g.frame_edge = glass(p.frame_edge, 0.6);
    g
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hot {
    None,
    Back,
    Fwd,
    Refresh,
    Address,
    Crumb(usize),
    Organize,
    Open,
    NewFolder,
    Views,
}

pub struct Win {
    h: HWND,
    /// Focus fade of the glass: 0 = glass, 1 = solid.
    fade: f32,
    list: HWND,
    tree: HWND,
    addr: HWND,
    search: HWND,
    dpi: u32,
    font: HFONT,
    bold: HFONT,
    big: HFONT,
    glyph: HFONT,
    path: PathBuf,
    hist: Vec<PathBuf>,
    hi: usize,
    all: Vec<Entry>,
    view: Vec<usize>,
    filter: String,
    sort: Col,
    desc: bool,
    gen: u32,
    watch_stop: usize,
    types: Types,
    icons: Icons,
    error: Option<String>,
    loading: bool,
    hot: Hot,
    tracking: bool,
    crumbs: Vec<(String, PathBuf)>,
    crumb_rects: Vec<RECT>,
    keep_sel: Vec<String>,
    rename_after: Option<String>,
    tree_paths: Vec<Option<PathBuf>>,
    tree_filled: HashSet<isize>,
    show_hidden: bool,
    il: [isize; 3],
    /// View chosen for folders (Computer always shows drive tiles).
    mode: (usize, bool),
    scroll: std::collections::HashMap<PathBuf, i32>,
    show_ext: bool,
    /// Computer view (the Views menu and Ctrl+wheel work there too).
    cmode: (usize, bool),
    fav_root: isize,
    net_root: isize,
    comp_root: isize,
    /// Computer's drive nodes in the tree, for label updates and removal.
    drive_items: Vec<(PathBuf, isize)>,
    drives_gen: u32,
    comp_icon: i32,
    net_icon: i32,
    /// Folders being dragged with the mouse (to Favorites or onto a tree folder).
    drag: Option<Vec<PathBuf>>,
    drop_hi: isize,
    pc_info: Option<[String; 4]>,
}

const TVM_DELETEITEM: u32 = 0x1101;
const TVM_GETNEXTITEM: u32 = 0x110A;
const TVM_SELECTITEM: u32 = 0x110B;
const TVM_HITTEST: u32 = 0x1111;
const TVM_GETITEMW: u32 = 0x113E;
const TVGN_PARENT: usize = 3;
const TVGN_DROPHILITE: usize = 8;
const TVI_ROOT: isize = -0x10000;
const LVN_BEGINDRAG: i32 = -109;
const TVN_BEGINDRAGW: i32 = -456;
const NAV_ZOOM_IN: usize = 11;
const NAV_ZOOM_OUT: usize = 12;
const WM_AUTH: u32 = WM_APP + 6;
/// View steps for Ctrl+mouse wheel, smallest to largest.
const ZOOM: [(usize, bool); 6] = [
    (LV_VIEW_DETAILS, false),
    (LV_VIEW_LIST, false),
    (LV_VIEW_SMALLICON, false),
    (LV_VIEW_TILE, true),
    (LV_VIEW_ICON, false),
    (LV_VIEW_ICON, true),
];

/// System image list index of a shell folder (Computer, Network).
fn folder_icon(id: &windows_sys::core::GUID) -> i32 {
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHGetKnownFolderIDList, SHFILEINFOW, SHGFI_PIDL, SHGFI_SYSICONINDEX,
    };
    unsafe {
        let mut pidl = null_mut();
        if SHGetKnownFolderIDList(id, 0, null_mut(), &mut pidl) != 0 || pidl.is_null() {
            return model::sys_icon(Path::new("C:\\"), 0, false);
        }
        let mut fi: windows_sys::Win32::UI::Shell::SHFILEINFOW = zeroed();
        SHGetFileInfoW(
            pidl as *const u16,
            0,
            &mut fi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_PIDL | SHGFI_SYSICONINDEX,
        );
        CoTaskMemFree(pidl as _);
        fi.iIcon
    }
}

/// Computer facts for the details pane (Computer, nothing selected), like Windows 7:
/// name, OS, workgroup/domain + memory, processor.
fn pc_info() -> [String; 4] {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    let reg = |key: &str, name: &str| -> String {
        let (k, n) = (wide(key), wide(name));
        let mut buf = vec![0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr() as _,
                &mut len,
            )
        };
        if r != 0 {
            return String::new();
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        String::from_utf16_lossy(&buf[..n]).trim().to_string()
    };
    let mut name = [0u16; 256];
    let mut n = name.len() as u32;
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, name.as_mut_ptr(), &mut n) };
    let host = String::from_utf16_lossy(&name[..n as usize]).to_uppercase();
    let nt = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build: u32 = reg(nt, "CurrentBuild").parse().unwrap_or(0);
    let mut product = reg(nt, "ProductName");
    if build >= 22000 {
        product = product.replace("Windows 10", "Windows 11");
    }
    let ver = reg(nt, "DisplayVersion");
    let os = format!("{product} {ver} (build {build})").replace("  ", " ");
    let mut ms: MEMORYSTATUSEX = unsafe { zeroed() };
    ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    unsafe { GlobalMemoryStatusEx(&mut ms) };
    let mut kb = 0u64;
    unsafe {
        windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory(&mut kb)
    };
    let mem = if kb > 0 {
        model::fmt_bytes(kb * 1024)
    } else {
        model::fmt_bytes(ms.ullTotalPhys)
    };
    let group = unsafe {
        use windows_sys::Win32::NetworkManagement::NetManagement::{
            NetApiBufferFree, NetGetJoinInformation, NETSETUP_JOIN_STATUS,
        };
        let mut p: *mut u16 = null_mut();
        let mut st: NETSETUP_JOIN_STATUS = 0;
        if NetGetJoinInformation(null(), &mut p, &mut st) == 0 && !p.is_null() {
            let n = (0..).take_while(|&i| *p.add(i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            NetApiBufferFree(p as _);
            let kind = if st == 3 { "Domain" } else { "Workgroup" };
            format!("{kind}: {s}")
        } else {
            String::new()
        }
    };
    let cpu = reg(
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    );
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    [
        host,
        os,
        format!("{group}        Memory: {mem}"),
        format!("Processor: {cpu}  ({cores} threads)"),
    ]
}

pub fn s(dpi: u32, v: i32) -> i32 {
    v * dpi as i32 / 96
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

fn image_list(kind: i32) -> isize {
    let mut p = null_mut();
    unsafe { SHGetImageList(kind, &IID_IIMAGELIST, &mut p) };
    p as isize
}

fn send(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, m, w, l) }
}

fn get_text(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) } as usize;
    let mut b = vec![0u16; n + 1];
    unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n])
}

fn set_text(h: HWND, t: &str) {
    let w = wide(t);
    unsafe { SetWindowTextW(h, w.as_ptr()) };
}

fn fonts(dpi: u32) -> (HFONT, HFONT, HFONT, HFONT) {
    unsafe {
        let mut ncm: NONCLIENTMETRICSW = zeroed();
        ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS,
            ncm.cbSize,
            &mut ncm as *mut _ as _,
            0,
            dpi,
        );
        let lf: LOGFONTW = ncm.lfMessageFont;
        let mut b = lf;
        b.lfWeight = 700;
        let mut g = lf;
        g.lfHeight = lf.lfHeight * 5 / 4;
        let face = wide("Segoe Fluent Icons");
        let glyph = CreateFontW(
            -s(dpi, 14),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            face.as_ptr(),
        );
        (
            CreateFontIndirectW(&lf),
            CreateFontIndirectW(&b),
            CreateFontIndirectW(&g),
            glyph,
        )
    }
}

impl Win {
    fn s(&self, v: i32) -> i32 {
        s(self.dpi, v)
    }

    fn client(&self) -> (i32, i32) {
        let mut r: RECT = unsafe { zeroed() };
        unsafe { GetClientRect(self.h, &mut r) };
        (r.right, r.bottom)
    }

    // ---- layout ----
    /// Light/dark/glass for this window: frame, native controls, menus.
    unsafe fn apply_look(&mut self) {
        use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
        let p = reload_pal();
        let h = self.h;
        common::look::title_bar(h, p.dark);
        // W7 frame: title bar in the band colour, no title text (the address bar says
        // where you are), a matching border. On glass DWM draws the frame itself.
        let d = 0xFFFF_FFFFu32; // DWMWA_COLOR_DEFAULT
        let (cap, txt, edge) = if p.aero {
            (d, d, d)
        } else {
            (p.frame, p.frame, p.frame_edge)
        };
        for (attr, c) in [(35u32, cap), (36, txt), (34, edge)] {
            DwmSetWindowAttribute(h, attr, &c as *const u32 as _, 4);
        }
        // Shader backdrop (tb-compositor) instead of DWM glass when asked for and available.
        let shader = if p.aero {
            common::look::shader()
        } else {
            String::new()
        };
        let shaded = !shader.is_empty() && common::backdrop::start(h, &shader, p.dark);
        if !shaded {
            common::backdrop::stop(h);
        }
        common::look::glass(h, p.aero && !shaded, p.dark);
        let th = wide(if p.dark {
            "DarkMode_Explorer"
        } else {
            "Explorer"
        });
        SetWindowTheme(self.list, th.as_ptr(), null());
        SetWindowTheme(self.tree, th.as_ptr(), null());
        let hdr = send(self.list, 0x101F /* LVM_GETHEADER */, 0, 0) as HWND;
        if !hdr.is_null() {
            let ht = wide("DarkMode_ItemsView");
            SetWindowTheme(hdr, if p.dark { ht.as_ptr() } else { null() }, null());
        }
        let (bk, fg) = if p.dark {
            (p.white as isize, p.text as isize)
        } else {
            (p.white as isize, 0)
        };
        send(self.list, 0x1001 /* LVM_SETBKCOLOR */, 0, bk);
        send(self.list, 0x1026 /* LVM_SETTEXTBKCOLOR */, 0, bk);
        send(self.list, 0x1024 /* LVM_SETTEXTCOLOR */, 0, fg);
        send(
            self.tree,
            0x111D, /* TVM_SETBKCOLOR */
            0,
            if p.dark { bk } else { -1 },
        );
        send(
            self.tree,
            0x111E, /* TVM_SETTEXTCOLOR */
            0,
            if p.dark { fg } else { -1 },
        );
        // The tree's buffered paint leaves alpha 0 under GDI text and fills: black holes on
        // glass. As a layered window it is buffered anyway.
        send(
            self.tree,
            TVM_SETEXTENDEDSTYLE,
            TVS_EX_DOUBLEBUFFER,
            if p.aero {
                0
            } else {
                TVS_EX_DOUBLEBUFFER as isize
            },
        );
        // GDI-drawn children have no alpha: on glass each becomes its own opaque layer.
        for c in [self.list, self.tree, self.search, self.addr] {
            let ex = GetWindowLongPtrW(c, GWL_EXSTYLE) as u32;
            let ex = if p.aero {
                ex | WS_EX_LAYERED
            } else {
                ex & !WS_EX_LAYERED
            };
            SetWindowLongPtrW(c, GWL_EXSTYLE, ex as isize);
            if p.aero {
                SetLayeredWindowAttributes(c, 0, 255, LWA_ALPHA);
            }
        }
        let inactive = GetForegroundWindow() != h;
        self.fade = if inactive && common::look::inactive_solid() {
            1.0
        } else {
            0.0
        };
        windows_sys::Win32::Graphics::Gdi::RedrawWindow(
            h,
            null(),
            null_mut(),
            0x1 | 0x4 | 0x80 | 0x400, /* INVALIDATE|ERASE|ALLCHILDREN|FRAME */
        );
        self.repaint_children();
    }

    /// Layered children are their own surfaces: the parent's ALLCHILDREN redraw does not
    /// reach them, and one that misses its first paint stays see-through.
    fn repaint_children(&self) {
        for c in [self.list, self.tree, self.search, self.addr] {
            unsafe { InvalidateRect(c, null(), 1) };
        }
    }

    fn nav_h(&self) -> i32 {
        self.s(40)
    }
    fn cmd_h(&self) -> i32 {
        self.s(32)
    }
    fn det_h(&self) -> i32 {
        self.s(64)
    }
    fn tree_w(&self) -> i32 {
        self.s(210)
    }
    fn back_rect(&self) -> RECT {
        let (x, y, d) = (self.s(8), self.s(7), self.s(26));
        RECT {
            left: x,
            top: y,
            right: x + d,
            bottom: y + d,
        }
    }
    fn fwd_rect(&self) -> RECT {
        let b = self.back_rect();
        RECT {
            left: b.right + self.s(4),
            right: b.right + self.s(4) + (b.right - b.left),
            ..b
        }
    }
    fn addr_rect(&self) -> RECT {
        let (cw, _) = self.client();
        RECT {
            left: self.s(72),
            top: self.s(8),
            right: cw - self.s(256),
            bottom: self.s(32),
        }
    }
    fn refresh_rect(&self) -> RECT {
        let a = self.addr_rect();
        RECT {
            left: a.right - self.s(26),
            ..a
        }
    }
    fn search_rect(&self) -> RECT {
        let (cw, _) = self.client();
        RECT {
            left: cw - self.s(248),
            top: self.s(8),
            right: cw - self.s(8),
            bottom: self.s(32),
        }
    }
    fn cmd_rect(&self, h: Hot) -> RECT {
        let (cw, _) = self.client();
        let (top, bot) = (
            self.nav_h() + self.s(4),
            self.nav_h() + self.cmd_h() - self.s(4),
        );
        let mut x = self.s(8);
        for (b, w) in [(Hot::Organize, 86), (Hot::Open, 60), (Hot::NewFolder, 86)] {
            if b == Hot::Open && !self.can_open() {
                continue;
            }
            let r = RECT {
                left: x,
                top,
                right: x + self.s(w),
                bottom: bot,
            };
            if b == h {
                return r;
            }
            x = r.right + self.s(4);
        }
        if h == Hot::Views {
            return RECT {
                left: cw - self.s(52),
                top,
                right: cw - self.s(8),
                bottom: bot,
            };
        }
        RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        }
    }

    fn layout(&mut self) {
        let (cw, ch) = self.client();
        let top = self.nav_h() + self.cmd_h();
        let bot = ch - self.det_h();
        let tw = self.tree_w();
        unsafe {
            MoveWindow(self.tree, 0, top, tw, (bot - top).max(0), 1);
            MoveWindow(
                self.list,
                tw + 1,
                top,
                (cw - tw - 1).max(0),
                (bot - top).max(0),
                1,
            );
            let sr = self.search_rect();
            let inset = self.s(4);
            MoveWindow(
                self.search,
                sr.left + inset,
                sr.top + inset,
                sr.right - sr.left - 2 * inset,
                sr.bottom - sr.top - 2 * inset,
                1,
            );
            let ar = self.addr_rect();
            MoveWindow(
                self.addr,
                ar.left + inset,
                ar.top + inset,
                ar.right - ar.left - self.s(30) - inset,
                ar.bottom - ar.top - 2 * inset,
                1,
            );
        }
    }

    fn hit(&self, x: i32, y: i32) -> Hot {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if inside(self.back_rect()) {
            return Hot::Back;
        }
        if inside(self.fwd_rect()) {
            return Hot::Fwd;
        }
        if inside(self.refresh_rect()) {
            return Hot::Refresh;
        }
        for (i, r) in self.crumb_rects.iter().enumerate() {
            if inside(*r) {
                return Hot::Crumb(i);
            }
        }
        if inside(self.addr_rect()) {
            return Hot::Address;
        }
        for b in [Hot::Organize, Hot::Open, Hot::NewFolder, Hot::Views] {
            if inside(self.cmd_rect(b)) {
                return b;
            }
        }
        Hot::None
    }

    // ---- data ----
    fn selected(&self) -> Vec<usize> {
        let mut v = Vec::new();
        let mut i = -1isize;
        loop {
            i = send(
                self.list,
                LVM_GETNEXTITEM,
                i as usize,
                LVNI_SELECTED as isize,
            );
            if i < 0 {
                break;
            }
            if let Some(&k) = self.view.get(i as usize) {
                v.push(k);
            }
        }
        v
    }
    /// Ctrl+C / Ctrl+X: clipboard, then repaint so cut items dim (or undim).
    fn clip(&mut self, cut: bool) {
        ops::set_clipboard(self.h, &self.sel_paths(), cut);
        unsafe { InvalidateRect(self.list, null(), 0) };
    }

    fn sel_paths(&self) -> Vec<PathBuf> {
        self.selected()
            .into_iter()
            .map(|k| model::join(&self.path, &self.all[k]))
            .collect()
    }
    fn can_open(&self) -> bool {
        !self.selected().is_empty()
    }
    fn in_folder(&self) -> bool {
        !self.path.as_os_str().is_empty()
    }

    fn build_crumbs(&mut self) {
        if let Some(f) = net::parse_ftp(&self.path.to_string_lossy()).filter(|_| self.remote()) {
            let mut c = vec![(f.host.clone(), PathBuf::from(f.url("/")))];
            let mut acc = String::new();
            for seg in f.path.split('/').filter(|s| !s.is_empty()) {
                acc = format!("{acc}/{seg}");
                c.push((seg.to_string(), PathBuf::from(f.url(&acc))));
            }
            self.crumbs = c;
            return;
        }
        if let Some(host) = net::server_of(&self.path) {
            self.crumbs = vec![
                ("Network".to_string(), PathBuf::new()),
                (host, self.path.clone()),
            ];
            return;
        }
        let mut c = vec![("Computer".to_string(), PathBuf::new())];
        let mut acc = PathBuf::new();
        for comp in self.path.components() {
            use std::path::Component;
            match comp {
                Component::Prefix(p) => {
                    let s = p.as_os_str().to_string_lossy().into_owned();
                    acc.push(format!("{s}\\"));
                    if let Some(host) = s
                        .strip_prefix(r"\\")
                        .and_then(|r| r.split('\\').next())
                        .filter(|h| !h.is_empty())
                    {
                        // \\host\share: the server first, then the share.
                        c.push((host.to_string(), PathBuf::from(format!(r"\\{host}"))));
                        let share = s.rsplit('\\').next().unwrap_or(&s).to_string();
                        c.push((share, acc.clone()));
                    } else {
                        c.push((s, acc.clone()));
                    }
                }
                Component::RootDir => {}
                Component::Normal(n) => {
                    acc.push(n);
                    c.push((n.to_string_lossy().into_owned(), acc.clone()));
                }
                _ => {}
            }
        }
        self.crumbs = c;
    }

    fn folder_name(&self) -> String {
        self.crumbs
            .last()
            .map(|c| c.0.clone())
            .unwrap_or_else(|| "Computer".into())
    }

    pub fn navigate(&mut self, p: PathBuf, push: bool) {
        let unc = p.to_string_lossy().starts_with(r"\\");
        if !p.as_os_str().is_empty() && !net::is_ftp(&p) && !unc && !p.is_dir() {
            if p.exists() {
                ops::open(self.h, &p);
            } else {
                let s = p.to_string_lossy();
                let text = if model::no_media(&p) {
                    format!("Insert a disc or medium into drive {}.", &s[..2])
                } else {
                    format!(
                        "Windows can't find '{}'. Check the spelling and try again.",
                        p.display()
                    )
                };
                let m = wide(&text);
                let t = wide("Files");
                unsafe { MessageBoxW(self.h, m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
            }
            return;
        }
        // Remember where this folder was scrolled to, for Up and Back.
        let top = send(self.list, LVM_GETTOPINDEX, 0, 0) as i32;
        self.scroll.insert(self.path.clone(), top);
        if push {
            self.hist.truncate(self.hi + 1);
            if self.hist.last() != Some(&p) {
                self.hist.push(p.clone());
            }
            self.hi = self.hist.len() - 1;
        }
        self.path = p;
        self.build_crumbs();
        self.filter.clear();
        set_text(self.search, "");
        let cue = wide(&format!("Search {}", self.folder_name()));
        send(self.search, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
        set_text(self.h, &self.folder_name());
        self.keep_sel.clear();
        self.all.clear();
        self.view.clear();
        send(self.list, LVM_SETITEMCOUNT, 0, 0);
        self.apply_mode();
        self.reload();
        self.watch();
        unsafe { InvalidateRect(self.h, null(), 0) };
    }

    /// Re-list the folder on a worker thread; results come back as WM_LOADED.
    fn reload(&mut self) {
        self.gen = self.gen.wrapping_add(1);
        self.loading = true;
        let (gen, path, hidden, h) = (
            self.gen,
            self.path.clone(),
            self.show_hidden,
            self.h as usize,
        );
        std::thread::spawn(move || {
            let r = Box::new(model::list(&path, hidden));
            unsafe {
                PostMessageW(
                    h as HWND,
                    WM_LOADED,
                    gen as usize,
                    Box::into_raw(r) as isize,
                )
            };
        });
    }

    /// Folder change watcher: posts WM_CHANGED; replaced on every navigation.
    fn watch(&mut self) {
        if self.watch_stop != 0 {
            unsafe { SetEvent(self.watch_stop as HANDLE) };
        }
        self.watch_stop = 0;
        if !self.in_folder() {
            return;
        }
        let stop = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop.is_null() {
            return;
        }
        self.watch_stop = stop as usize;
        let (path, h, stop) = (
            wide(&self.path.to_string_lossy()),
            self.h as usize,
            stop as usize,
        );
        std::thread::spawn(move || unsafe {
            // FILE_NOTIFY_CHANGE_FILE_NAME | DIR_NAME | ATTRIBUTES | SIZE | LAST_WRITE
            let c = FindFirstChangeNotificationW(path.as_ptr(), 0, 0x1 | 0x2 | 0x4 | 0x8 | 0x10);
            if c == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                CloseHandle(stop as HANDLE);
                return;
            }
            let hs = [c, stop as HANDLE];
            loop {
                let r = WaitForMultipleObjects(2, hs.as_ptr(), 0, u32::MAX);
                if r != 0 {
                    break;
                }
                PostMessageW(h as HWND, WM_CHANGED, 0, 0);
                if FindNextChangeNotification(c) == 0 {
                    break;
                }
            }
            FindCloseChangeNotification(c);
            CloseHandle(stop as HANDLE);
        });
    }

    fn apply_view(&mut self) {
        let f = self.filter.to_lowercase();
        self.view = (0..self.all.len())
            .filter(|&i| f.is_empty() || self.all[i].name.to_lowercase().contains(&f))
            .collect();
        model::sort(
            &self.all,
            &mut self.view,
            self.sort,
            self.desc,
            &mut self.types,
        );
        send(
            self.list,
            LVM_SETITEMCOUNT,
            self.view.len(),
            LVSICF_NOSCROLL,
        );
        unsafe { InvalidateRect(self.list, null(), 0) };
        self.sort_arrows();
    }

    fn sort_arrows(&self) {
        let hdr = send(self.list, LVM_GETHEADER, 0, 0) as HWND;
        for (i, c) in COLS.iter().enumerate() {
            let mut it: HDITEMW = unsafe { zeroed() };
            it.mask = HDI_FORMAT;
            send(hdr, HDM_GETITEMW, i, &mut it as *mut _ as isize);
            it.fmt &= !(HDF_SORTUP | HDF_SORTDOWN);
            if *c == self.sort {
                it.fmt |= if self.desc { HDF_SORTDOWN } else { HDF_SORTUP };
            }
            send(hdr, HDM_SETITEMW, i, &it as *const _ as isize);
        }
    }

    fn select_names(&mut self, names: &[String], edit: bool) {
        let mut first = None;
        for (row, &k) in self.view.iter().enumerate() {
            if names
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&self.all[k].name))
            {
                self.set_state(
                    row as isize,
                    LVIS_SELECTED | LVIS_FOCUSED,
                    LVIS_SELECTED | LVIS_FOCUSED,
                );
                first.get_or_insert(row);
            }
        }
        if let Some(r) = first {
            send(self.list, LVM_ENSUREVISIBLE, r, 0);
            if edit {
                unsafe { SetFocus(self.list) };
                send(self.list, LVM_EDITLABELW, r, 0);
            }
        }
    }

    fn set_state(&self, row: isize, state: u32, mask: u32) {
        let mut it: windows_sys::Win32::UI::Controls::LVITEMW = unsafe { zeroed() };
        it.state = state;
        it.stateMask = mask;
        send(
            self.list,
            LVM_SETITEMSTATE,
            row as usize,
            &it as *const _ as isize,
        );
    }

    fn on_loaded(&mut self, gen: u32, r: Box<Result<Vec<Entry>, String>>) {
        if gen != self.gen {
            return;
        }
        self.loading = false;
        match *r {
            Ok(v) => {
                self.all = v;
                self.error = None;
            }
            Err(e) => {
                self.all.clear();
                if let Some(msg) = e.strip_prefix(model::AUTH) {
                    self.error = Some(msg.to_string());
                    unsafe { PostMessageW(self.h, WM_AUTH, 0, 0) };
                } else {
                    self.error = Some(e);
                }
            }
        }
        self.apply_view();
        if let Some(top) = self.scroll.remove(&self.path) {
            self.scroll_to(top);
        }
        let keep = std::mem::take(&mut self.keep_sel);
        if let Some(n) = self.rename_after.take() {
            self.select_names(&[n], true);
        } else if !keep.is_empty() {
            self.select_names(&keep, false);
        }
        unsafe { InvalidateRect(self.h, null(), 0) };
    }

    fn scroll_to(&self, top: i32) {
        if top <= 0 {
            return;
        }
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        }; // LVIR_BOUNDS
        send(self.list, LVM_GETITEMRECT, 0, &mut r as *mut _ as isize);
        let h = (r.bottom - r.top).max(1);
        send(self.list, LVM_SCROLL, 0, (top * h) as isize);
    }

    fn refresh(&mut self) {
        self.keep_sel = self
            .selected()
            .into_iter()
            .map(|k| self.all[k].name.clone())
            .collect();
        self.reload();
    }

    fn cell(&mut self, k: usize, col: i32) -> String {
        let e = &self.all[k];
        match COLS.get(col as usize) {
            Some(Col::Name) => e.display(self.show_ext).to_string(),
            Some(Col::Date) => model::fmt_time(e.mtime),
            Some(Col::Type) => {
                let e = &self.all[k];
                self.types.get(e).to_string()
            }
            Some(Col::Size) => match e.drive {
                Some((total, free, _)) if total > 0 => format!(
                    "{} free of {}",
                    model::fmt_bytes(free),
                    model::fmt_bytes(total)
                ),
                Some(_) => String::new(),
                None if e.dir => String::new(),
                None => model::fmt_size_kb(e.size),
            },
            None => String::new(),
        }
    }

    // ---- actions ----
    fn open_selected(&mut self) {
        let sel = self.selected();
        if sel.len() == 1 && self.all[sel[0]].dir {
            let p = model::join(&self.path, &self.all[sel[0]]);
            self.navigate(p, true);
            return;
        }
        for k in sel {
            if !self.all[k].dir {
                let p = model::join(&self.path, &self.all[k]);
                if self.remote() {
                    // FTP: download to a temp folder, then open.
                    let tmp = std::env::temp_dir().join("Taskbar-FTP");
                    self.ftp_download(p, tmp, true);
                } else {
                    ops::open(self.h, &p);
                }
            }
        }
    }

    fn back(&mut self) {
        if self.hi > 0 {
            self.hi -= 1;
            let p = self.hist[self.hi].clone();
            self.navigate(p, false);
        }
    }
    fn forward(&mut self) {
        if self.hi + 1 < self.hist.len() {
            self.hi += 1;
            let p = self.hist[self.hi].clone();
            self.navigate(p, false);
        }
    }
    fn up(&mut self) {
        if !self.in_folder() {
            return;
        }
        let up = if self.remote() {
            net::ftp_parent(&self.path).unwrap_or_default()
        } else {
            match self.path.parent() {
                Some(p) => p.to_path_buf(),
                // \\host\share -> \\host (its shares)
                None => {
                    let s = self.path.to_string_lossy();
                    let host = net::host_of(&s);
                    if s.starts_with(r"\\")
                        && net::server_of(&self.path).is_none()
                        && !host.is_empty()
                    {
                        PathBuf::from(format!(r"\\{host}"))
                    } else {
                        PathBuf::new()
                    }
                }
            }
        };
        let from = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        self.navigate(up, true);
        if let Some(n) = from {
            self.keep_sel = vec![n];
        }
    }

    fn paste(&self) {
        if self.read_only() {
            return;
        }
        if self.remote() {
            if let Some((paths, _)) = ops::get_clipboard(self.h) {
                let dir = self.path.clone();
                self.ftp_job(move || net::ftp_put(&dir, &paths));
            }
            return;
        }
        if let Some((paths, cut)) = ops::get_clipboard(self.h) {
            ops::transfer(&paths, &self.path, cut);
        }
    }

    fn new_folder(&mut self) {
        if self.read_only() {
            return;
        }
        if self.remote() {
            let taken: Vec<String> = self.all.iter().map(|e| e.name.to_lowercase()).collect();
            let name = (1..1000)
                .map(|i| {
                    if i == 1 {
                        "New folder".to_string()
                    } else {
                        format!("New folder ({i})")
                    }
                })
                .find(|n| !taken.contains(&n.to_lowercase()))
                .unwrap_or_default();
            let url = net::ftp_join(&self.path, &name);
            self.rename_after = Some(name);
            self.ftp_job(move || net::ftp_mkdir(&url));
            return;
        }
        if let Some(n) = ops::new_folder(&self.path) {
            self.rename_after = Some(n);
            self.reload();
        }
    }

    fn rename_focused(&self) {
        let r = send(
            self.list,
            LVM_GETNEXTITEM,
            usize::MAX,
            LVNI_FOCUSED as isize,
        );
        if r >= 0 {
            unsafe { SetFocus(self.list) };
            send(self.list, LVM_EDITLABELW, r as usize, 0);
        }
    }

    fn delete(&self, permanent: bool) {
        if self.remote() {
            let items: Vec<(PathBuf, bool)> = self
                .selected()
                .into_iter()
                .map(|k| (model::join(&self.path, &self.all[k]), self.all[k].dir))
                .collect();
            if items.is_empty() {
                return;
            }
            let msg = wide(&format!(
                "Delete {} item(s) on the FTP server? This can't be undone.",
                items.len()
            ));
            if unsafe {
                MessageBoxW(
                    self.h,
                    msg.as_ptr(),
                    wide("Delete").as_ptr(),
                    MB_YESNO | MB_ICONWARNING,
                )
            } == IDYES
            {
                self.ftp_job(move || net::ftp_delete(&items));
            }
            return;
        }
        if !self.read_only() {
            ops::delete(self.h, &self.sel_paths(), permanent);
        }
    }

    fn set_view_mode(&mut self, mode: usize, xl: bool) {
        if self.in_folder() {
            self.mode = (mode, xl);
        } else {
            self.cmode = (mode, xl);
        }
        let (m, c) = (self.mode, self.cmode);
        prefs::update(|p| {
            p.mode = m;
            p.cmode = c;
        });
        self.apply_mode();
        unsafe { InvalidateRect(self.list, null(), 1) };
    }

    /// Ctrl+wheel: next smaller/larger view.
    fn zoom(&mut self, bigger: bool) {
        let cur = if self.in_folder() {
            self.mode
        } else {
            self.cmode
        };
        let i = ZOOM.iter().position(|&z| z == cur).unwrap_or(0);
        let j = if bigger {
            (i + 1).min(ZOOM.len() - 1)
        } else {
            i.saturating_sub(1)
        };
        if i != j {
            self.set_view_mode(ZOOM[j].0, ZOOM[j].1);
        }
    }

    /// Icon of the current place (address bar, details pane).
    fn place_icon(&self) -> i32 {
        if !self.in_folder() {
            self.comp_icon
        } else if self.remote() || net::server_of(&self.path).is_some() {
            self.net_icon
        } else {
            model::sys_icon(&self.path, 0, false)
        }
    }

    fn remote(&self) -> bool {
        net::is_ftp(&self.path)
    }

    /// Places where files can't be created (Computer, a server's share list).
    fn read_only(&self) -> bool {
        !self.in_folder() || net::server_of(&self.path).is_some()
    }

    /// Folder view, or drive tiles with usage bars on Computer (W7).
    fn apply_mode(&self) {
        let (mode, xl) = if self.in_folder() {
            self.mode
        } else {
            self.cmode
        };
        send(
            self.list,
            LVM_SETIMAGELIST,
            LVSIL_NORMAL,
            if xl { self.il[2] } else { self.il[1] },
        );
        if mode == LV_VIEW_TILE {
            #[repr(C)]
            struct TileInfo {
                cb: u32,
                mask: u32,
                flags: u32,
                size: SIZE,
                lines: i32,
                margin: RECT,
            }
            let ti = TileInfo {
                cb: std::mem::size_of::<TileInfo>() as u32,
                mask: 1,
                flags: 3,
                size: SIZE {
                    cx: self.s(270),
                    cy: self.s(64),
                },
                lines: 2,
                margin: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
            };
            send(self.list, 0x10A2, 0, &ti as *const _ as isize); // LVM_SETTILEVIEWINFO
        }
        send(self.list, LVM_SETVIEW, mode, 0);
    }

    /// One drive tile: icon, name, usage bar, "X free of Y".
    fn draw_drive(&mut self, dc: HDC, i: usize) {
        let Some(&k) = self.view.get(i) else { return };
        let Some((total, free, _)) = self.all[k].drive else {
            return;
        };
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        send(self.list, LVM_GETITEMRECT, i, &mut r as *mut _ as isize);
        let st = send(self.list, LVM_GETITEMSTATE, i, 0x3) as u32; // focused | selected
        let hot = send(self.list, LVM_GETHOTITEM, 0, 0) == i as isize;
        let b = RECT {
            left: r.left + self.s(2),
            top: r.top + self.s(2),
            right: r.right - self.s(2),
            bottom: r.bottom - self.s(2),
        };
        fill(dc, r, pal().white);
        if st & 0x2 != 0 {
            vgrad(dc, b, pal().sel_top, pal().sel_bot);
            frame(dc, b, pal().sel_line);
        } else if hot {
            vgrad(dc, b, pal().hov_top, pal().hov_bot);
            frame(dc, b, pal().hov_line);
        }
        let path = self.path.clone();
        let icon = self.icons.get(&path, &mut self.all[k]);
        let ic = self.s(48);
        unsafe {
            ImageList_Draw(
                self.il[2],
                icon,
                dc,
                b.left + self.s(6),
                b.top + (b.bottom - b.top - ic) / 2,
                ILD_TRANSPARENT,
            )
        };
        let tx = b.left + ic + self.s(14);
        let right = b.right - self.s(10);
        let f = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
        unsafe { SetBkMode(dc, TRANSPARENT as _) };
        let name = self.all[k].name.clone();
        let lh = self.s(17);
        let y0 = b.top + self.s(4);
        text(
            dc,
            self.font,
            pal().text,
            &name,
            RECT {
                left: tx,
                top: y0,
                right,
                bottom: y0 + lh,
            },
            f,
        );
        if total > 0 {
            // Usage bar: blue, red when over 90 % full (W7).
            let bar = RECT {
                left: tx,
                top: y0 + lh + self.s(2),
                right,
                bottom: y0 + lh + self.s(2) + self.s(13),
            };
            vgrad(dc, bar, pal().bar_top, pal().bar_bot);
            let used = total.saturating_sub(free) as f64 / total as f64;
            let w = ((bar.right - bar.left - 2) as f64 * used) as i32;
            let full = used > 0.9;
            let (c1, c2) = if full {
                (rgb(0xE5505A), rgb(0xC6131E))
            } else {
                (rgb(0x37B0EB), rgb(0x1C87C9))
            };
            vgrad(
                dc,
                RECT {
                    left: bar.left + 1,
                    top: bar.top + 1,
                    right: bar.left + 1 + w,
                    bottom: bar.bottom - 1,
                },
                c1,
                c2,
            );
            frame(dc, bar, pal().bar_line);
            let s = format!(
                "{} free of {}",
                model::fmt_bytes(free),
                model::fmt_bytes(total)
            );
            let ty = bar.bottom + self.s(2);
            text(
                dc,
                self.font,
                pal().text_dim,
                &s,
                RECT {
                    left: tx,
                    top: ty,
                    right,
                    bottom: ty + lh,
                },
                f,
            );
        }
    }

    fn edit_address(&self) {
        let t = if self.in_folder() {
            self.path.to_string_lossy().into_owned()
        } else {
            "Computer".into()
        };
        set_text(self.addr, &t);
        unsafe {
            ShowWindow(self.addr, SW_SHOW);
            SetFocus(self.addr);
        }
        send(self.addr, EM_SETSEL, 0, -1);
    }

    fn address_go(&mut self) {
        let t = get_text(self.addr).trim().trim_matches('"').to_string();
        unsafe {
            ShowWindow(self.addr, SW_HIDE);
            SetFocus(self.list);
        }
        if t.eq_ignore_ascii_case("computer") || t.eq_ignore_ascii_case("this pc") {
            self.navigate(PathBuf::new(), true);
            return;
        }
        let expanded = expand_env(&t);
        let low = expanded.to_lowercase();
        if expanded.starts_with(r"\\") || low.starts_with("ftp://") || low.starts_with("smb://") {
            let p = if low.starts_with("smb://") {
                PathBuf::from(netdlg::norm_unc(&expanded))
            } else {
                PathBuf::from(expanded.trim_end_matches('\\'))
            };
            self.navigate(p, true);
            return;
        }
        let p = if Path::new(&expanded).is_absolute() {
            PathBuf::from(&expanded)
        } else {
            self.path.join(&expanded)
        };
        if p.exists() || p.as_os_str().is_empty() {
            self.navigate(p, true);
        } else {
            // Not a path: let the shell try (URLs, shell: folders, programs).
            ops::open(self.h, Path::new(&expanded));
        }
    }

    // ---- menus ----
    fn popup(&self, items: &[(usize, &str)], x: i32, y: i32) -> usize {
        self.popup_checked(items, &[], x, y)
    }

    fn popup_checked(&self, items: &[(usize, &str)], checked: &[usize], x: i32, y: i32) -> usize {
        unsafe {
            let m = CreatePopupMenu();
            for &(id, t) in items {
                if t.is_empty() {
                    AppendMenuW(m, MF_SEPARATOR, 0, null());
                } else {
                    let w = wide(t);
                    AppendMenuW(
                        m,
                        MF_STRING | if checked.contains(&id) { MF_CHECKED } else { 0 },
                        id,
                        w.as_ptr(),
                    );
                }
            }
            let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, self.h, null());
            DestroyMenu(m);
            c as usize
        }
    }

    fn organize(&mut self) {
        let r = self.cmd_rect(Hot::Organize);
        let mut pt = POINT {
            x: r.left,
            y: r.bottom,
        };
        unsafe { ClientToScreen(self.h, &mut pt) };
        let p = prefs::get();
        let mut on = Vec::new();
        if p.show_hidden {
            on.push(20);
        }
        if p.show_ext {
            on.push(21);
        }
        if common::assoc::is_default() {
            on.push(23);
        }
        let c = self.popup_checked(
            &[
                (1, "Cut"),
                (2, "Copy"),
                (3, "Paste"),
                (0, ""),
                (4, "Select all"),
                (0, ""),
                (5, "Delete"),
                (6, "Rename"),
                (7, "Properties"),
                (0, ""),
                (20, "Show hidden files and folders"),
                (21, "Show file name extensions"),
                (0, ""),
                (22, "Connect to a network location..."),
                (23, "Open folders in Files instead of Windows Explorer"),
                (0, ""),
                (8, "Close"),
            ],
            &on,
            pt.x,
            pt.y,
        );
        self.command(c);
    }

    fn command(&mut self, c: usize) {
        match c {
            1 => self.clip(true),
            2 => self.clip(false),
            3 => self.paste(),
            4 => self.set_state(-1, LVIS_SELECTED, LVIS_SELECTED),
            5 => self.delete(false),
            6 => self.rename_focused(),
            7 => {
                let p = self.sel_paths();
                let target = p.first().cloned().unwrap_or_else(|| self.path.clone());
                if !target.as_os_str().is_empty() {
                    ops::properties(self.h, &target);
                }
            }
            8 => unsafe {
                DestroyWindow(self.h);
            },
            20 => {
                self.show_hidden = !self.show_hidden;
                let v = self.show_hidden;
                prefs::update(|p| p.show_hidden = v);
                self.refresh();
            }
            21 => {
                self.show_ext = !self.show_ext;
                let v = self.show_ext;
                prefs::update(|p| p.show_ext = v);
                unsafe { InvalidateRect(self.list, null(), 1) };
            }
            22 => self.connect_dialog(None),
            23 => {
                let on = !common::assoc::is_default();
                let ok = std::env::current_exe()
                    .map(|e| common::assoc::set_default(on, &e))
                    .unwrap_or(false);
                if !ok {
                    let m = wide("Could not change the default folder handler.");
                    let t = wide("Files");
                    unsafe { MessageBoxW(self.h, m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
                }
            }
            _ => {}
        }
    }

    fn connect_dialog(&mut self, addr: Option<&str>) {
        if let Some(p) = netdlg::show(self.h, addr) {
            self.build_tree();
            self.navigate(p, true);
        }
    }

    /// Adds folders to Favorites before favorite `at` (None = at the end).
    fn add_favorites(&mut self, dirs: &[PathBuf], at: Option<usize>) {
        prefs::update(|p| {
            p.favs.retain(|f| !dirs.contains(f));
            let i = at.unwrap_or(p.favs.len()).min(p.favs.len());
            for (k, d) in dirs.iter().enumerate() {
                p.favs.insert(i + k, d.clone());
            }
        });
        self.build_tree();
    }

    fn remove_favorite(&mut self, p: &Path) {
        prefs::update(|x| x.favs.retain(|f| f != p));
        self.build_tree();
    }

    fn remove_place(&mut self, url: &Path) {
        let u = url.to_string_lossy().into_owned();
        prefs::update(|x| x.places.retain(|pl| pl.url != u));
        self.build_tree();
    }

    fn views_menu(&mut self) {
        let r = self.cmd_rect(Hot::Views);
        let mut pt = POINT {
            x: r.left,
            y: r.bottom,
        };
        unsafe { ClientToScreen(self.h, &mut pt) };
        let cur = if self.in_folder() {
            self.mode
        } else {
            self.cmode
        };
        let on = match cur {
            (LV_VIEW_ICON, true) => 1,
            (LV_VIEW_ICON, false) => 2,
            (LV_VIEW_SMALLICON, _) => 3,
            (LV_VIEW_LIST, _) => 4,
            (LV_VIEW_DETAILS, _) => 5,
            _ => 6,
        };
        let c = self.popup_checked(
            &[
                (1, "Large icons"),
                (2, "Medium icons"),
                (3, "Small icons"),
                (4, "List"),
                (5, "Details"),
                (6, "Tiles"),
            ],
            &[on],
            pt.x,
            pt.y,
        );
        match c {
            1 => self.set_view_mode(LV_VIEW_ICON, true),
            2 => self.set_view_mode(LV_VIEW_ICON, false),
            3 => self.set_view_mode(LV_VIEW_SMALLICON, false),
            4 => self.set_view_mode(LV_VIEW_LIST, false),
            5 => self.set_view_mode(LV_VIEW_DETAILS, false),
            6 => self.set_view_mode(LV_VIEW_TILE, true),
            _ => {}
        }
    }

    fn background_menu(&mut self, x: i32, y: i32) {
        let paste = if ops::can_paste() && self.in_folder() {
            "Paste"
        } else {
            ""
        };
        let mut items = vec![(10, "Refresh"), (0, "")];
        if !paste.is_empty() {
            items.push((3, paste));
            items.push((0, ""));
        }
        if !self.read_only() {
            items.push((11, "New folder"));
            items.push((0, ""));
        }
        if self.in_folder() && !self.remote() {
            items.push((12, "Add to Favorites"));
        } else {
            items.push((13, "Connect to a network location..."));
        }
        items.push((0, ""));
        items.push((7, "Properties"));
        match self.popup(&items, x, y) {
            10 => self.refresh(),
            12 => {
                let p = self.path.clone();
                self.add_favorites(&[p], None);
            }
            13 => self.connect_dialog(None),
            11 => self.new_folder(),
            3 => self.paste(),
            7 => {
                if self.in_folder() {
                    ops::properties(self.h, &self.path.clone());
                }
            }
            _ => {}
        }
    }

    fn context_menu(&mut self, item: i32) {
        let mut pt: POINT = unsafe { zeroed() };
        unsafe { GetCursorPos(&mut pt) };
        if item < 0 {
            self.background_menu(pt.x, pt.y);
            return;
        }
        let paths = self.sel_paths();
        if paths.is_empty() {
            return;
        }
        if self.remote() {
            self.ftp_menu(&paths, pt.x, pt.y);
            return;
        }
        let ext = unsafe { GetKeyState(0x10) } < 0;
        let sel = self.selected();
        let dirs = sel.iter().all(|&k| self.all[k].dir);
        let net_drive = sel.len() == 1
            && self.all[sel[0]]
                .drive
                .is_some_and(|d| d.2 == "Network Drive");
        let mut extra: Vec<(u32, &str)> = Vec::new();
        if dirs {
            extra.push((1, "Add to Favorites"));
        }
        if net_drive {
            extra.push((2, "Disconnect"));
        }
        match ctx::show_with(self.h as isize, &paths, pt.x, pt.y, ext, &extra) {
            ctx::Action::Open => self.open_selected(),
            ctx::Action::OpenNew => {
                for p in paths.iter().filter(|p| p.is_dir()) {
                    open_window(p.clone());
                }
            }
            ctx::Action::Extra(1) => self.add_favorites(&paths, None),
            ctx::Action::Extra(2) => {
                let name = paths[0]
                    .to_string_lossy()
                    .trim_end_matches('\\')
                    .to_string();
                if let Err(e) = net::disconnect(&name) {
                    let m = wide(&e);
                    let t = wide("Disconnect");
                    unsafe { MessageBoxW(self.h, m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
                }
                self.refresh();
            }
            ctx::Action::Cut => {
                ops::set_clipboard(self.h, &paths, true);
                unsafe { InvalidateRect(self.list, null(), 0) };
            }
            ctx::Action::Copy => {
                ops::set_clipboard(self.h, &paths, false);
                unsafe { InvalidateRect(self.list, null(), 0) };
            }
            ctx::Action::Paste => {
                // Paste onto a folder pastes into it.
                if let (Some((src, cut)), true) = (
                    ops::get_clipboard(self.h),
                    paths.len() == 1 && paths[0].is_dir(),
                ) {
                    ops::transfer(&src, &paths[0], cut);
                }
            }
            ctx::Action::Delete => self.delete(ext),
            ctx::Action::Rename => self.rename_focused(),
            ctx::Action::None | ctx::Action::Extra(_) => {}
        }
    }

    /// Context menu for FTP items (no shell menu exists for them).
    fn ftp_menu(&mut self, paths: &[PathBuf], x: i32, y: i32) {
        let sel = self.selected();
        let one_file = sel.len() == 1 && !self.all[sel[0]].dir;
        let mut items = vec![(1, "Open")];
        if one_file {
            items.push((2, "Download to Downloads"));
        }
        items.extend([
            (0, ""),
            (3, "Rename"),
            (4, "Delete"),
            (0, ""),
            (5, "Copy address"),
        ]);
        match self.popup(&items, x, y) {
            1 => self.open_selected(),
            2 => {
                let dl = known(&FOLDERID_Downloads).unwrap_or_else(std::env::temp_dir);
                self.ftp_download(paths[0].clone(), dl, false);
            }
            3 => self.rename_focused(),
            4 => self.delete(false),
            5 => {
                let t = paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                set_clipboard_text(self.h, &t);
            }
            _ => {}
        }
    }

    /// Downloads an FTP file into `dir` on a worker thread; opens it when `open`.
    fn ftp_download(&self, url: PathBuf, dir: PathBuf, open: bool) {
        let name = url
            .to_string_lossy()
            .rsplit('/')
            .next()
            .unwrap_or("download")
            .to_string();
        let h = self.h as usize;
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let local = dir.join(&name);
            match net::ftp_get(&url, &local) {
                Ok(()) if open => {
                    common::shell::exec(
                        &local.to_string_lossy(),
                        "",
                        None,
                        Some(&dir.to_string_lossy()),
                    );
                }
                Ok(()) => common::shell::open_folder(&dir),
                Err(e) => unsafe {
                    MessageBoxW(
                        h as HWND,
                        wide(&e).as_ptr(),
                        wide("FTP").as_ptr(),
                        MB_ICONERROR,
                    );
                },
            }
        });
    }

    /// Runs an FTP change on a worker thread, then refreshes (or shows the error).
    fn ftp_job(&self, job: impl FnOnce() -> Result<(), String> + Send + 'static) {
        let h = self.h as usize;
        std::thread::spawn(move || {
            if let Err(e) = job() {
                unsafe {
                    MessageBoxW(
                        h as HWND,
                        wide(&e).as_ptr(),
                        wide("FTP").as_ptr(),
                        MB_ICONERROR,
                    )
                };
            }
            unsafe { PostMessageW(h as HWND, WM_CHANGED, 0, 0) };
        });
    }

    fn tree_item_param(&self, item: isize) -> Option<PathBuf> {
        let mut it: TVITEMW = unsafe { zeroed() };
        it.mask = TVIF_PARAM;
        it.hItem = item;
        if send(self.tree, TVM_GETITEMW, 0, &mut it as *mut _ as isize) == 0 {
            return None;
        }
        self.tree_paths.get(it.lParam as usize).cloned().flatten()
    }

    fn tree_at_cursor(&self) -> isize {
        #[repr(C)]
        struct HitTest {
            pt: POINT,
            flags: u32,
            item: isize,
        }
        let mut ht = HitTest {
            pt: POINT { x: 0, y: 0 },
            flags: 0,
            item: 0,
        };
        unsafe {
            GetCursorPos(&mut ht.pt);
            windows_sys::Win32::Graphics::Gdi::ScreenToClient(self.tree, &mut ht.pt);
        }
        send(self.tree, TVM_HITTEST, 0, &mut ht as *mut _ as isize);
        ht.item
    }

    fn tree_parent(&self, item: isize) -> isize {
        send(self.tree, TVM_GETNEXTITEM, TVGN_PARENT, item)
    }

    /// Index of a favorite among Favorites' children.
    fn fav_index(&self, item: isize) -> Option<usize> {
        let p = self.tree_item_param(item)?;
        prefs::get().favs.iter().position(|f| *f == p)
    }

    fn tree_menu(&mut self) {
        let item = self.tree_at_cursor();
        if item == 0 {
            return;
        }
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        let parent = self.tree_parent(item);
        let path = self.tree_item_param(item);
        if item == self.fav_root {
            if self.in_folder()
                && !self.remote()
                && self.popup(&[(1, "Add current folder to Favorites")], pt.x, pt.y) == 1
            {
                let p = self.path.clone();
                self.add_favorites(&[p], None);
            }
            return;
        }
        if item == self.net_root {
            if self.popup(&[(1, "Connect to a network location...")], pt.x, pt.y) == 1 {
                self.connect_dialog(None);
            }
            return;
        }
        let Some(p) = path else { return };
        let mut items = vec![(1, "Open"), (2, "Open in new window")];
        if parent == self.fav_root {
            items.extend([(0, ""), (3, "Remove from Favorites")]);
        } else if parent == self.net_root {
            items.extend([(0, ""), (4, "Remove from Network")]);
        } else if !p.as_os_str().is_empty() {
            items.extend([(0, ""), (5, "Add to Favorites")]);
        }
        match self.popup(&items, pt.x, pt.y) {
            1 => self.navigate(p, true),
            2 => open_window(p),
            3 => self.remove_favorite(&p),
            4 => self.remove_place(&p),
            5 => self.add_favorites(&[p], None),
            _ => {}
        }
    }

    // ---- mouse drag of folders: onto Favorites (add/reorder) or onto a tree folder ----
    fn begin_drag(&mut self, paths: Vec<PathBuf>) {
        let dirs: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| !p.as_os_str().is_empty() && !net::is_ftp(p))
            .collect();
        if dirs.is_empty() {
            return;
        }
        self.drag = Some(dirs);
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(self.h);
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
        }
    }

    fn drag_move(&mut self) {
        let item = self.tree_at_cursor();
        if item != self.drop_hi {
            send(self.tree, TVM_SELECTITEM, TVGN_DROPHILITE, item);
            self.drop_hi = item;
        }
        unsafe {
            SetCursor(LoadCursorW(
                null_mut(),
                if item != 0 { IDC_HAND } else { IDC_NO },
            ))
        };
    }

    fn end_drag(&mut self, drop: bool) {
        let Some(paths) = self.drag.take() else {
            return;
        };
        send(self.tree, TVM_SELECTITEM, TVGN_DROPHILITE, 0);
        self.drop_hi = 0;
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture() };
        if !drop {
            return;
        }
        let item = self.tree_at_cursor();
        if item == 0 {
            return;
        }
        if item == self.fav_root {
            let dirs: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_dir()).collect();
            self.add_favorites(&dirs, Some(0));
        } else if self.tree_parent(item) == self.fav_root {
            let at = self.fav_index(item);
            let dirs: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_dir()).collect();
            self.add_favorites(&dirs, at);
        } else if let Some(dest) = self.tree_item_param(item).filter(|d| d.is_dir()) {
            // Onto a folder: move on the same drive, copy across drives (W7); Ctrl copies.
            let srcs: Vec<PathBuf> = paths
                .into_iter()
                .filter(|p| p.parent() != Some(dest.as_path()) && *p != dest)
                .collect();
            if srcs.is_empty() {
                return;
            }
            let root = |p: &Path| {
                p.components()
                    .next()
                    .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            };
            let ctrl = unsafe { GetKeyState(0x11) } < 0;
            let mv = !ctrl && root(&srcs[0]) == root(&dest);
            ops::transfer(&srcs, &dest, mv);
        }
    }

    /// Files dropped from Explorer (or any app): onto a tree folder, a listed folder or the
    /// open folder. Same drive moves, other drives copy (W7); Ctrl copies, Shift moves.
    fn drop_files(&mut self, hd: windows_sys::Win32::UI::Shell::HDROP) {
        use windows_sys::Win32::UI::Shell::{DragFinish, DragQueryFileW};
        let n = unsafe { DragQueryFileW(hd, u32::MAX, null_mut(), 0) };
        let mut srcs = Vec::new();
        for i in 0..n {
            let len = unsafe { DragQueryFileW(hd, i, null_mut(), 0) } as usize;
            let mut b = vec![0u16; len + 1];
            if len > 0
                && unsafe { DragQueryFileW(hd, i, b.as_mut_ptr(), b.len() as u32) } as usize == len
            {
                srcs.push(PathBuf::from(String::from_utf16_lossy(&b[..len])));
            }
        }
        unsafe { DragFinish(hd) };
        let item = self.tree_at_cursor();
        // Folders onto Favorites: add (at that place).
        if item != 0 && (item == self.fav_root || self.tree_parent(item) == self.fav_root) {
            let at = if item == self.fav_root {
                Some(0)
            } else {
                self.fav_index(item)
            };
            let dirs: Vec<PathBuf> = srcs.into_iter().filter(|p| p.is_dir()).collect();
            if !dirs.is_empty() {
                self.add_favorites(&dirs, at);
            }
            return;
        }
        let dest = if item != 0 {
            self.tree_item_param(item)
        } else {
            self.list_dir_at_cursor()
        }
        .or_else(|| {
            (self.in_folder() && !self.read_only() && !self.remote()).then(|| self.path.clone())
        });
        let Some(dest) = dest.filter(|d| d.is_dir()) else {
            return;
        };
        srcs.retain(|p| p.parent() != Some(dest.as_path()) && *p != dest);
        if srcs.is_empty() {
            return;
        }
        let root = |p: &Path| {
            p.components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        };
        let (ctrl, shift) = unsafe { (GetKeyState(0x11) < 0, GetKeyState(0x10) < 0) };
        let mv = shift || (!ctrl && root(&srcs[0]) == root(&dest));
        ops::transfer(&srcs, &dest, mv);
    }

    /// Folder row under the mouse in the file list.
    fn list_dir_at_cursor(&self) -> Option<PathBuf> {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut pt);
            windows_sys::Win32::Graphics::Gdi::ScreenToClient(self.list, &mut pt);
        }
        // LVHITTESTINFO: pt, flags, iItem, iSubItem, iGroup
        let mut ht = [pt.x, pt.y, 0, 0, 0, 0];
        let i = send(
            self.list,
            0x1012, /* LVM_HITTEST */
            0,
            ht.as_mut_ptr() as isize,
        );
        let e = &self.all[*self.view.get(usize::try_from(i).ok()?)?];
        e.dir.then(|| model::join(&self.path, e))
    }

    // ---- tree ----
    fn tree_add(
        &mut self,
        parent: isize,
        text: &str,
        path: Option<PathBuf>,
        icon: i32,
        children: bool,
        bold: bool,
    ) -> isize {
        let w = wide(text);
        self.tree_paths.push(path);
        let mut ins: TVINSERTSTRUCTW = unsafe { zeroed() };
        ins.hParent = parent;
        ins.hInsertAfter = TVI_LAST;
        let mut it: TVITEMW = unsafe { zeroed() };
        it.mask =
            TVIF_TEXT | TVIF_IMAGE | TVIF_SELECTEDIMAGE | TVIF_PARAM | TVIF_CHILDREN | TVIF_STATE;
        it.pszText = w.as_ptr() as *mut u16;
        it.iImage = icon;
        it.iSelectedImage = icon;
        it.cChildren = i32::from(children);
        it.lParam = (self.tree_paths.len() - 1) as isize;
        if bold {
            it.state = TVIS_BOLD;
            it.stateMask = TVIS_BOLD;
        }
        ins.Anonymous.item = it;
        send(self.tree, TVM_INSERTITEMW, 0, &ins as *const _ as isize)
    }

    /// Computer's drives in the tree: letters at once (no I/O), labels and icons from a
    /// worker (a sleeping disk or a dead network drive must not freeze the window).
    fn fill_drives(&mut self) {
        for (_, it) in self.drive_items.drain(..) {
            send(self.tree, TVM_DELETEITEM, 0, it);
        }
        let generic = model::sys_icon(Path::new("C:\\"), 0x10, true);
        for (p, name) in model::drives_quick() {
            let it = self.tree_add(self.comp_root, &name, Some(p.clone()), generic, true, false);
            self.drive_items.push((p, it));
        }
        self.drives_gen = self.drives_gen.wrapping_add(1);
        let (gen, h) = (self.drives_gen, self.h as usize);
        std::thread::spawn(move || {
            let v: Vec<(PathBuf, String, i32)> = model::drives()
                .into_iter()
                .map(|d| {
                    let p = model::join(Path::new(""), &d);
                    let ic = model::sys_icon(&p, 0, false);
                    (p, d.name, ic)
                })
                .collect();
            let b = Box::new((gen, v));
            unsafe { PostMessageW(h as HWND, WM_DRIVES, 0, Box::into_raw(b) as isize) };
        });
    }

    fn on_drives(&mut self, b: Box<(u32, Vec<(PathBuf, String, i32)>)>) {
        if b.0 != self.drives_gen {
            return;
        }
        for (p, name, ic) in b.1 {
            let Some(&(_, it)) = self.drive_items.iter().find(|(q, _)| *q == p) else {
                continue;
            };
            let w = wide(&name);
            let mut tv: TVITEMW = unsafe { zeroed() };
            tv.mask = TVIF_TEXT | TVIF_IMAGE | TVIF_SELECTEDIMAGE;
            tv.hItem = it;
            tv.pszText = w.as_ptr() as *mut u16;
            tv.iImage = ic;
            tv.iSelectedImage = ic;
            send(
                self.tree,
                0x113F, /* TVM_SETITEMW */
                0,
                &tv as *const _ as isize,
            );
        }
    }

    /// A drive came or went: refresh Computer, and leave a folder whose drive is gone.
    fn on_drives_changed(&mut self) {
        self.fill_drives();
        if self.path.as_os_str().is_empty() {
            self.reload();
        } else {
            self.check_gone();
        }
    }

    /// Ask a worker whether the open folder's drive or disc is gone: a disc that is still
    /// spinning up can block that question for seconds, never on the window's thread.
    fn check_gone(&self) {
        let (p, h) = (self.path.clone(), self.h as usize);
        std::thread::spawn(move || {
            if model::drive_gone(&p) {
                let b = Box::new(p);
                unsafe { PostMessageW(h as HWND, WM_GONE, 0, Box::into_raw(b) as isize) };
            }
        });
    }

    fn on_gone(&mut self, p: PathBuf) {
        let letter = |q: &Path| q.to_string_lossy().get(..2).map(str::to_ascii_uppercase);
        let l = letter(&p);
        if letter(&self.path) != l {
            return; // moved elsewhere meanwhile
        }
        self.hist.retain(|q| letter(q) != l);
        self.hi = self.hist.len().saturating_sub(1);
        self.navigate(PathBuf::new(), true);
    }

    fn build_tree(&mut self) {
        send(self.tree, TVM_DELETEITEM, 0, TVI_ROOT);
        self.tree_paths.clear();
        self.tree_filled.clear();
        let folder_icon = model::sys_icon(Path::new("x"), 0x10, true);
        let p = prefs::get();
        let fav = self.tree_add(0, "Favorites", None, folder_icon, !p.favs.is_empty(), true);
        self.fav_root = fav;
        for f in &p.favs {
            let name = f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| f.to_string_lossy().into_owned());
            let ic = if f.exists() {
                model::sys_icon(f, 0, false)
            } else {
                folder_icon
            };
            self.tree_add(fav, &name, Some(f.clone()), ic, f.is_dir(), false);
        }
        let lib = self.tree_add(0, "Libraries", None, folder_icon, true, true);
        for (name, id) in [
            ("Documents", &FOLDERID_Documents),
            ("Music", &FOLDERID_Music),
            ("Pictures", &FOLDERID_Pictures),
            ("Videos", &FOLDERID_Videos),
        ] {
            if let Some(p) = known(id) {
                let ic = model::sys_icon(&p, 0, false);
                self.tree_add(lib, name, Some(p), ic, true, false);
            }
        }
        let comp = self.tree_add(
            0,
            "Computer",
            Some(PathBuf::new()),
            self.comp_icon,
            true,
            true,
        );
        self.comp_root = comp;
        self.fill_drives();
        self.tree_filled.insert(comp);
        let net = self.tree_add(
            0,
            "Network",
            None,
            self.net_icon,
            !p.places.is_empty(),
            true,
        );
        self.net_root = net;
        for pl in &p.places {
            self.tree_add(
                net,
                &pl.name,
                Some(PathBuf::from(&pl.url)),
                self.net_icon,
                false,
                false,
            );
        }
        for h in [fav, lib, comp, net] {
            self.tree_filled.insert(h);
            send(self.tree, TVM_EXPAND, TVE_EXPAND, h);
        }
    }

    fn tree_expand(&mut self, item: isize, param: isize) {
        if self.tree_filled.contains(&item) {
            return;
        }
        self.tree_filled.insert(item);
        let Some(Some(p)) = self.tree_paths.get(param as usize).cloned() else {
            return;
        };
        if p.as_os_str().is_empty() {
            return;
        }
        let mut dirs: Vec<Entry> = model::list(&p, false)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.dir)
            .collect();
        let mut idx: Vec<usize> = (0..dirs.len()).collect();
        model::sort(&dirs, &mut idx, Col::Name, false, &mut self.types);
        let fi = model::sys_icon(Path::new("x"), 0x10, true);
        for k in idx {
            let e = &mut dirs[k];
            let child = p.join(&e.name);
            let name = e.name.clone();
            self.tree_add(item, &name, Some(child), fi, true, false);
        }
    }

    // ---- painting ----
    fn paint(&mut self, dc: HDC, cw: i32, ch: i32) {
        unsafe {
            fill(
                dc,
                RECT {
                    left: 0,
                    top: 0,
                    right: cw,
                    bottom: ch,
                },
                pal().white,
            );
            let nav = RECT {
                left: 0,
                top: 0,
                right: cw,
                bottom: self.nav_h(),
            };
            vgrad(dc, nav, pal().nav_top, pal().nav_bot);
            let cmd = RECT {
                left: 0,
                top: nav.bottom,
                right: cw,
                bottom: nav.bottom + self.cmd_h(),
            };
            vgrad(dc, cmd, pal().cmd_top, pal().cmd_bot);
            fill(
                dc,
                RECT {
                    top: cmd.bottom - 1,
                    ..cmd
                },
                pal().line,
            );
            SetBkMode(dc, TRANSPARENT as _);

            // Back / forward: round blue buttons.
            for (hot, r, on, g) in [
                (Hot::Back, self.back_rect(), self.hi > 0, "\u{E72B}"),
                (
                    Hot::Fwd,
                    self.fwd_rect(),
                    self.hi + 1 < self.hist.len(),
                    "\u{E72A}",
                ),
            ] {
                let c = if !on {
                    pal().btn_off
                } else if self.hot == hot {
                    pal().btn_hot
                } else {
                    pal().btn_on
                };
                circle(dc, r, c);
                text(
                    dc,
                    self.glyph,
                    pal().white,
                    g,
                    r,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            // Address box with breadcrumbs.
            let a = self.addr_rect();
            fill(dc, a, pal().white);
            frame(
                dc,
                a,
                if self.hot == Hot::Address {
                    pal().hot_line
                } else {
                    pal().line
                },
            );
            self.crumb_rects.clear();
            if IsWindowVisible(self.addr) == 0 {
                // W7: small icon of the place, then '>', then the crumbs.
                let isz = self.s(16);
                let icon = self.place_icon();
                ImageList_Draw(
                    self.il[0],
                    icon,
                    dc,
                    a.left + self.s(5),
                    a.top + (a.bottom - a.top - isz) / 2,
                    ILD_TRANSPARENT,
                );
                let lead = RECT {
                    left: a.left + self.s(23),
                    top: a.top,
                    right: a.left + self.s(37),
                    bottom: a.bottom,
                };
                text(
                    dc,
                    self.glyph,
                    pal().text_dim,
                    "\u{E76C}",
                    lead,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                let mut x = lead.right;
                let limit = self.refresh_rect().left - self.s(20);
                // Drop leading crumbs that do not fit (W7 shows the tail).
                let widths: Vec<i32> = self
                    .crumbs
                    .iter()
                    .map(|c| measure(dc, self.font, &c.0) + self.s(22))
                    .collect();
                let mut start = 0;
                while start + 1 < self.crumbs.len()
                    && widths[start..].iter().sum::<i32>() > limit - x
                {
                    start += 1;
                }
                self.crumb_rects = vec![
                    RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0
                    };
                    start
                ];
                for (i, c) in self.crumbs.iter().enumerate().skip(start) {
                    let w = widths[i] - self.s(14);
                    let r = RECT {
                        left: x,
                        top: a.top + 2,
                        right: (x + w).min(limit),
                        bottom: a.bottom - 2,
                    };
                    if self.hot == Hot::Crumb(i) {
                        fill(dc, r, pal().hot_fill);
                        frame(dc, r, pal().hot_line);
                    }
                    text(
                        dc,
                        self.font,
                        pal().text,
                        &c.0,
                        RECT {
                            left: r.left + self.s(4),
                            ..r
                        },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );
                    self.crumb_rects.push(r);
                    x = r.right;
                    if i + 1 < self.crumbs.len() {
                        let sr = RECT {
                            left: x,
                            top: a.top,
                            right: x + self.s(14),
                            bottom: a.bottom,
                        };
                        text(
                            dc,
                            self.glyph,
                            pal().text_dim,
                            "\u{E76C}",
                            sr,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        x = sr.right;
                    }
                }
            }
            // History drop-down arrow left of refresh (W7).
            let rr = self.refresh_rect();
            let dd = RECT {
                left: rr.left - self.s(18),
                right: rr.left,
                ..rr
            };
            text(
                dc,
                self.glyph,
                pal().text_dim,
                "\u{E70D}",
                RECT {
                    top: dd.top + self.s(1),
                    ..dd
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            if self.hot == Hot::Refresh {
                fill(
                    dc,
                    RECT {
                        left: rr.left + 1,
                        top: rr.top + 1,
                        right: rr.right - 1,
                        bottom: rr.bottom - 1,
                    },
                    pal().hot_fill,
                );
            }
            fill(
                dc,
                RECT {
                    left: rr.left,
                    top: rr.top + self.s(4),
                    right: rr.left + 1,
                    bottom: rr.bottom - self.s(4),
                },
                pal().line,
            );
            text(
                dc,
                self.glyph,
                pal().text,
                "\u{E72C}",
                rr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Search box frame (edit control sits inside).
            let sr = self.search_rect();
            fill(dc, sr, pal().white);
            frame(dc, sr, pal().line);

            // Command bar.
            for (b, label) in [
                (Hot::Organize, "Organize \u{25BE}"),
                (Hot::Open, "Open"),
                (Hot::NewFolder, "New folder"),
                (Hot::Views, ""),
            ] {
                let r = self.cmd_rect(b);
                if r.right == 0 {
                    continue;
                }
                if self.hot == b {
                    round(dc, r, self.s(3), pal().hot_fill, pal().hot_line);
                }
                if b == Hot::Views {
                    text(
                        dc,
                        self.glyph,
                        pal().text,
                        "\u{E8FD}  \u{E70D}",
                        r,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                } else {
                    text(
                        dc,
                        self.font,
                        pal().text,
                        label,
                        r,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }
            }

            // Separator between tree and list.
            let top = cmd.bottom;
            let bot = ch - self.det_h();
            fill(
                dc,
                RECT {
                    left: self.tree_w(),
                    top,
                    right: self.tree_w() + 1,
                    bottom: bot,
                },
                pal().sep,
            );

            self.paint_details(
                dc,
                RECT {
                    left: 0,
                    top: bot,
                    right: cw,
                    bottom: ch,
                },
            );
        }
    }

    fn paint_details(&mut self, dc: HDC, r: RECT) {
        unsafe {
            vgrad(dc, r, pal().det_top, pal().det_bot);
            fill(
                dc,
                RECT {
                    bottom: r.top + 1,
                    ..r
                },
                pal().det_line,
            );
            let sel = self.selected();
            let ic = self.s(48);
            let ix = r.left + self.s(16);
            let iy = r.top + (r.bottom - r.top - ic) / 2;
            let tx = ix + ic + self.s(16);
            let (p8, p17, p16) = (self.s(8), self.s(17), self.s(16));
            let line = move |i: i32| RECT {
                left: tx,
                top: r.top + p8 + i * p17,
                right: r.right - p16,
                bottom: r.top + p8 + (i + 1) * p17,
            };
            let f = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
            if let Some(e) = &self.error {
                text(dc, self.font, pal().err, e, line(1), f);
                return;
            }
            match sel.len() {
                0 if !self.in_folder() && self.error.is_none() => {
                    let info = self.pc_info.get_or_insert_with(pc_info).clone();
                    ImageList_Draw(self.il[2], self.comp_icon, dc, ix, iy, ILD_TRANSPARENT);
                    text(dc, self.bold, pal().text, &info[0], line(0), f);
                    let mut os = line(0);
                    os.left += self.s(200);
                    text(dc, self.font, pal().text_dim, &info[1], os, f);
                    text(dc, self.font, pal().text, &info[2], line(1), f);
                    text(dc, self.font, pal().text, &info[3], line(2), f);
                }
                0 => {
                    let icon = self.place_icon();
                    ImageList_Draw(self.il[2], icon, dc, ix, iy, ILD_TRANSPARENT);
                    let n = self.view.len();
                    let what = if self.loading && n == 0 {
                        "Working on it...".to_string()
                    } else {
                        format!(
                            "{} item{}",
                            model::group(n as u64),
                            if n == 1 { "" } else { "s" }
                        )
                    };
                    text(
                        dc,
                        self.big,
                        pal().text,
                        &what,
                        RECT {
                            top: line(0).top,
                            bottom: line(1).bottom,
                            ..line(0)
                        },
                        f,
                    );
                }
                1 => {
                    let k = sel[0];
                    let path = self.path.clone();
                    let icon = self.icons.get(&path, &mut self.all[k]);
                    ImageList_Draw(self.il[2], icon, dc, ix, iy, ILD_TRANSPARENT);
                    let e = &self.all[k];
                    let (name, dir, mtime, size, drive) =
                        (e.name.clone(), e.dir, e.mtime, e.size, e.drive);
                    text(dc, self.bold, pal().text, &name, line(0), f);
                    let ty = self.types.get(&self.all[k]).to_string();
                    text(dc, self.font, pal().text_dim, &ty, line(1), f);
                    if let Some((total, free, _)) = drive {
                        text(
                            dc,
                            self.font,
                            pal().text,
                            &format!(
                                "Space free: {}     Total size: {}",
                                model::fmt_bytes(free),
                                model::fmt_bytes(total)
                            ),
                            line(2),
                            f,
                        );
                    } else {
                        text(
                            dc,
                            self.font,
                            pal().text,
                            &format!("Date modified: {}", model::fmt_time(mtime)),
                            line(2),
                            f,
                        );
                        if !dir {
                            let mut r3 = line(2);
                            r3.left += self.s(260);
                            text(
                                dc,
                                self.font,
                                pal().text,
                                &format!("Size: {}", model::fmt_bytes(size)),
                                r3,
                                f,
                            );
                        }
                    }
                }
                n => {
                    let total: u64 = sel
                        .iter()
                        .filter(|&&k| !self.all[k].dir)
                        .map(|&k| self.all[k].size)
                        .sum();
                    ImageList_Draw(
                        self.il[2],
                        model::sys_icon(Path::new("x"), 0x80, true),
                        dc,
                        ix,
                        iy,
                        ILD_TRANSPARENT,
                    );
                    text(
                        dc,
                        self.bold,
                        pal().text,
                        &format!("{} items selected", model::group(n as u64)),
                        line(0),
                        f,
                    );
                    text(
                        dc,
                        self.font,
                        pal().text,
                        &format!("Size: {}", model::fmt_bytes(total)),
                        line(1),
                        f,
                    );
                }
            }
        }
    }

    // ---- notifications ----
    fn notify(&mut self, nm: &NMHDR, lp: LPARAM) -> Option<LRESULT> {
        let code = nm.code as i32;
        if nm.idFrom == ID_TREE as usize {
            let tv = unsafe { &*(lp as *const NMTREEVIEWW) };
            match code {
                TVN_ITEMEXPANDINGW => self.tree_expand(tv.itemNew.hItem, tv.itemNew.lParam),
                NM_RCLICK => {
                    self.tree_menu();
                    return Some(1);
                }
                TVN_BEGINDRAGW => {
                    if let Some(Some(p)) = self.tree_paths.get(tv.itemNew.lParam as usize).cloned()
                    {
                        self.begin_drag(vec![p]);
                    }
                }
                TVN_SELCHANGEDW if tv.action != 0 => {
                    if let Some(Some(p)) = self.tree_paths.get(tv.itemNew.lParam as usize).cloned()
                    {
                        self.navigate(p, true);
                    }
                }
                _ => {}
            }
            return None;
        }
        if nm.idFrom != ID_LIST as usize {
            return None;
        }
        if code == -12 && !self.in_folder() && self.cmode.0 == LV_VIEW_TILE {
            // NM_CUSTOMDRAW: Computer tiles are drawn by us.
            let cd = unsafe { &*(lp as *const NMCUSTOMDRAW) };
            return Some(match cd.dwDrawStage {
                0x1 => 0x20, // CDDS_PREPAINT -> CDRF_NOTIFYITEMDRAW
                0x10001 => {
                    // CDDS_ITEMPREPAINT -> CDRF_SKIPDEFAULT
                    self.draw_drive(cd.hdc, cd.dwItemSpec);
                    0x4
                }
                _ => 0,
            });
        }
        if code == -12 && self.in_folder() && ops::cut_pending() {
            // NM_CUSTOMDRAW while something is cut: grey text for cut items (Explorer look).
            let cd = unsafe { &mut *(lp as *mut windows_sys::Win32::UI::Controls::NMLVCUSTOMDRAW) };
            return Some(match cd.nmcd.dwDrawStage {
                0x1 => 0x20, // CDDS_PREPAINT -> CDRF_NOTIFYITEMDRAW
                0x10001 => {
                    let cut = self
                        .view
                        .get(cd.nmcd.dwItemSpec)
                        .is_some_and(|&k| ops::is_cut(&model::join(&self.path, &self.all[k])));
                    if cut {
                        cd.clrText = unsafe {
                            windows_sys::Win32::Graphics::Gdi::GetSysColor(
                                17, /* COLOR_GRAYTEXT */
                            )
                        };
                        0x2 // CDRF_NEWFONT
                    } else {
                        0
                    }
                }
                _ => 0,
            });
        }
        match code {
            LVN_GETDISPINFOW => unsafe {
                let di = &mut *(lp as *mut NMLVDISPINFOW);
                let Some(&k) = self.view.get(di.item.iItem as usize) else {
                    return Some(0);
                };
                // LVIS_CUT is a callback state: dim items that were cut, like Explorer.
                if di.item.mask & 0x8 /* LVIF_STATE */ != 0 {
                    di.item.stateMask |= 4;
                    if ops::cut_pending() && ops::is_cut(&model::join(&self.path, &self.all[k])) {
                        di.item.state |= 4;
                    }
                }
                if di.item.mask & LVIF_IMAGE != 0 {
                    let path = self.path.clone();
                    di.item.iImage = self.icons.get(&path, &mut self.all[k]);
                }
                if di.item.mask & LVIF_TEXT != 0
                    && !di.item.pszText.is_null()
                    && di.item.cchTextMax > 0
                {
                    let s = self.cell(k, di.item.iSubItem);
                    let w: Vec<u16> = s
                        .encode_utf16()
                        .take(di.item.cchTextMax as usize - 1)
                        .collect();
                    std::ptr::copy_nonoverlapping(w.as_ptr(), di.item.pszText, w.len());
                    *di.item.pszText.add(w.len()) = 0;
                }
                Some(0)
            },
            LVN_ODFINDITEMW => unsafe {
                let fi = &*(lp as *const NMLVFINDITEMW);
                if fi.lvfi.flags & (LVFI_STRING | LVFI_PARTIAL) == 0 || fi.lvfi.psz.is_null() {
                    return Some(-1);
                }
                let n = (0..).take_while(|&i| *fi.lvfi.psz.add(i) != 0).count();
                let needle = String::from_utf16_lossy(std::slice::from_raw_parts(fi.lvfi.psz, n))
                    .to_lowercase();
                let len = self.view.len();
                let start = (fi.iStart.max(0) as usize).min(len);
                let found = (0..len).map(|i| (start + i) % len).find(|&row| {
                    self.all[self.view[row]]
                        .name
                        .to_lowercase()
                        .starts_with(&needle)
                });
                Some(found.map_or(-1, |r| r as isize))
            },
            LVN_ITEMACTIVATE => {
                self.open_selected();
                Some(0)
            }
            LVN_ITEMCHANGED => {
                let det = {
                    let (cw, ch) = self.client();
                    RECT {
                        left: 0,
                        top: ch - self.det_h(),
                        right: cw,
                        bottom: ch,
                    }
                };
                let cmd = RECT {
                    left: 0,
                    top: self.nav_h(),
                    right: self.client().0,
                    bottom: self.nav_h() + self.cmd_h(),
                };
                unsafe {
                    InvalidateRect(self.h, &det, 0);
                    InvalidateRect(self.h, &cmd, 0);
                }
                let _ = unsafe { &*(lp as *const NMLISTVIEW) };
                Some(0)
            }
            LVN_COLUMNCLICK => {
                let lv = unsafe { &*(lp as *const NMLISTVIEW) };
                let c = COLS.get(lv.iSubItem as usize).copied().unwrap_or(Col::Name);
                if c == self.sort {
                    self.desc = !self.desc;
                } else {
                    self.sort = c;
                    self.desc = matches!(c, Col::Date | Col::Size);
                }
                self.keep_sel = self
                    .selected()
                    .into_iter()
                    .map(|k| self.all[k].name.clone())
                    .collect();
                for r in 0..self.view.len() {
                    self.set_state(r as isize, 0, LVIS_SELECTED | LVIS_FOCUSED);
                }
                self.apply_view();
                let keep = std::mem::take(&mut self.keep_sel);
                self.select_names(&keep, false);
                Some(0)
            }
            LVN_BEGINDRAG => {
                // OLE drag: out to any app, onto our tree/Favorites (WM_DROPFILES) or Explorer.
                if !self.remote() && self.in_folder() && !self.selected().is_empty() {
                    ctx::drag(self.h as isize, &self.sel_paths());
                }
                Some(0)
            }
            NM_RCLICK => {
                let ia = unsafe { &*(lp as *const NMITEMACTIVATE) };
                self.context_menu(ia.iItem);
                Some(0)
            }
            LVN_KEYDOWN => {
                let kd = unsafe { &*(lp as *const NMLVKEYDOWN) };
                let ctrl = unsafe { GetKeyState(0x11) } < 0;
                let shift = unsafe { GetKeyState(0x10) } < 0;
                match (kd.wVKey, ctrl, shift) {
                    (0x2E, _, sh) => self.delete(sh),      // Delete
                    (0x71, _, _) => self.rename_focused(), // F2
                    (0x08, _, _) => self.back(),           // Backspace (W7: back)
                    (0x41, true, _) => self.set_state(-1, LVIS_SELECTED, LVIS_SELECTED),
                    (0x43, true, _) => self.clip(false),
                    (0x58, true, _) => self.clip(true),
                    (0x56, true, _) => self.paste(),
                    (0x4E, true, true) => self.new_folder(),
                    (0x48, true, _) => {
                        self.show_hidden = !self.show_hidden;
                        self.refresh();
                    }
                    _ => {}
                }
                Some(0)
            }
            LVN_BEGINLABELEDITW => {
                if self.read_only() {
                    return Some(1);
                }
                // Select the name without the extension, like Explorer.
                let di = unsafe { &*(lp as *const NMLVDISPINFOW) };
                if let Some(&k) = self.view.get(di.item.iItem as usize) {
                    let e = &self.all[k];
                    if !e.dir && self.show_ext {
                        if let Some(dot) = e.name.rfind('.') {
                            let n = e.name[..dot].encode_utf16().count();
                            let ed = send(self.list, LVM_GETEDITCONTROL, 0, 0) as HWND;
                            unsafe { PostMessageW(ed, EM_SETSEL, 0, n as isize) };
                        }
                    }
                }
                Some(0)
            }
            LVN_ENDLABELEDITW => {
                let di = unsafe { &*(lp as *const NMLVDISPINFOW) };
                if di.item.pszText.is_null() {
                    return Some(0);
                }
                let Some(&k) = self.view.get(di.item.iItem as usize) else {
                    return Some(0);
                };
                let n = (0..)
                    .take_while(|&i| unsafe { *di.item.pszText.add(i) } != 0)
                    .count();
                let mut new = String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(di.item.pszText, n)
                });
                let e = &self.all[k];
                if !self.show_ext && !e.dir {
                    // The extension was hidden while editing: keep it.
                    if let Some(x) = Path::new(&e.name).extension() {
                        new = format!("{}.{}", new.trim(), x.to_string_lossy());
                    }
                }
                let from = model::join(&self.path, &self.all[k]);
                if self.remote() {
                    let n2 = new.trim().to_string();
                    self.ftp_job(move || net::ftp_rename(&from, &n2).map(|_| ()));
                    return Some(0);
                }
                match ops::rename(&from, &new) {
                    Ok(to) => {
                        self.keep_sel = vec![to
                            .file_name()
                            .map(|x| x.to_string_lossy().into_owned())
                            .unwrap_or_default()];
                        self.reload();
                    }
                    Err(e) => {
                        let m = wide(&e);
                        let t = wide("Rename");
                        unsafe { MessageBoxW(self.h, m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
                    }
                }
                Some(0)
            }
            _ => None,
        }
    }

    fn nav(&mut self, code: usize) {
        match code {
            NAV_BACK => self.back(),
            NAV_FWD => self.forward(),
            NAV_UP => self.up(),
            NAV_REFRESH => self.refresh(),
            NAV_ADDR => self.edit_address(),
            NAV_SEARCH => unsafe {
                SetFocus(self.search);
                send(self.search, EM_SETSEL, 0, -1);
            },
            NAV_NEWWIN => {
                let p = self.path.clone();
                open_window(p);
            }
            NAV_CLOSE => unsafe {
                DestroyWindow(self.h);
            },
            NAV_ADDR_GO => self.address_go(),
            NAV_ADDR_CANCEL => unsafe {
                ShowWindow(self.addr, SW_HIDE);
                SetFocus(self.list);
                InvalidateRect(self.h, null(), 0);
            },
            NAV_ZOOM_IN => self.zoom(true),
            NAV_ZOOM_OUT => self.zoom(false),
            NAV_SEARCH_CLEAR => {
                set_text(self.search, "");
                unsafe { SetFocus(self.list) };
            }
            _ => {}
        }
    }

    fn click(&mut self, hot: Hot) {
        match hot {
            Hot::Back => self.back(),
            Hot::Fwd => self.forward(),
            Hot::Refresh => self.refresh(),
            Hot::Crumb(i) => {
                if let Some(p) = self.crumbs.get(i).map(|c| c.1.clone()) {
                    self.navigate(p, true);
                }
            }
            Hot::Address => self.edit_address(),
            Hot::Organize => self.organize(),
            Hot::Open => self.open_selected(),
            Hot::NewFolder => self.new_folder(),
            Hot::Views => self.views_menu(),
            Hot::None => {}
        }
    }
}

fn expand_env(s: &str) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    let src = wide(s);
    let mut buf = vec![0u16; 2048];
    let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) }
        as usize;
    if n == 0 || n > buf.len() {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..n - 1])
}

// ---- GDI helpers ----
fn fill(dc: HDC, r: RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &r, b);
        DeleteObject(b);
    }
}
fn frame(dc: HDC, r: RECT, c: u32) {
    fill(
        dc,
        RECT {
            bottom: r.top + 1,
            ..r
        },
        c,
    );
    fill(
        dc,
        RECT {
            top: r.bottom - 1,
            ..r
        },
        c,
    );
    fill(
        dc,
        RECT {
            right: r.left + 1,
            ..r
        },
        c,
    );
    fill(
        dc,
        RECT {
            left: r.right - 1,
            ..r
        },
        c,
    );
}
fn vgrad(dc: HDC, r: RECT, a: u32, b: u32) {
    let v = |x: i32, y: i32, c: u32| TRIVERTEX {
        x,
        y,
        Red: ((c & 0xFF) << 8) as u16,
        Green: (c & 0xFF00) as u16,
        Blue: ((c >> 8) & 0xFF00) as u16,
        Alpha: 0,
    };
    let vs = [v(r.left, r.top, a), v(r.right, r.bottom, b)];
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
fn circle(dc: HDC, r: RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        let p = CreatePen(PS_SOLID, 1, c);
        let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
        Ellipse(dc, r.left, r.top, r.right, r.bottom);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }
}
fn round(dc: HDC, r: RECT, rad: i32, f: u32, l: u32) {
    unsafe {
        let b = CreateSolidBrush(f);
        let p = CreatePen(PS_SOLID, 1, l);
        let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
        RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }
}
fn text(dc: HDC, font: HFONT, c: u32, s: &str, mut r: RECT, f: u32) {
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
            &mut r,
            f | DT_NOPREFIX,
        );
        SelectObject(dc, o);
    }
}
fn measure(dc: HDC, font: HFONT, s: &str) -> i32 {
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT {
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
            &mut r,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, o);
    }
    r.right - r.left
}

unsafe fn state<'a>(h: HWND) -> Option<&'a mut Win> {
    (GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Win).as_mut()
}

thread_local! {
    static COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Opens a new window on `path` (empty = Computer).
pub fn open_window(path: PathBuf) {
    unsafe {
        let class = wide(CLASS);
        let title = wide("Files");
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            null_mut(),
            null_mut(),
            crate::instance(),
            null(),
        );
        if h.is_null() {
            return;
        }
        let dpi = GetDpiForWindow(h).max(96);
        SetWindowPos(
            h,
            null_mut(),
            0,
            0,
            s(dpi, 980),
            s(dpi, 640),
            SWP_NOMOVE | SWP_NOZORDER,
        );

        let (font, bold, big, glyph) = fonts(dpi);
        let mk = |cls: &str, style: u32, ex: u32, id: i32| {
            let c = wide(cls);
            CreateWindowExW(
                ex,
                c.as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | style,
                0,
                0,
                0,
                0,
                h,
                id as usize as _,
                crate::instance(),
                null(),
            )
        };
        let list = mk(
            "SysListView32",
            LVS_REPORT
                | LVS_SHOWSELALWAYS
                | LVS_EDITLABELS
                | LVS_OWNERDATA
                | LVS_SHAREIMAGELISTS
                | WS_TABSTOP,
            0,
            ID_LIST,
        );
        let tree = mk(
            "SysTreeView32",
            TVS_HASBUTTONS
                | TVS_SHOWSELALWAYS
                | TVS_TRACKSELECT
                | TVS_FULLROWSELECT
                | TVS_NOHSCROLL
                | WS_TABSTOP,
            0,
            ID_TREE,
        );
        let search = mk("Edit", 0x80 /* ES_AUTOHSCROLL */ | WS_TABSTOP, 0, ID_SEARCH);
        let addr = mk("Edit", 0x80, 0, ID_ADDR);
        ShowWindow(addr, SW_HIDE);
        let ex = wide("Explorer");
        SetWindowTheme(list, ex.as_ptr(), null());
        SetWindowTheme(tree, ex.as_ptr(), null());
        for c in [list, tree, search, addr] {
            SendMessageW(c, WM_SETFONT, font as usize, 1);
        }
        send(
            list, 0x100B, /* LVM_SETCALLBACKMASK */
            4,      /* LVIS_CUT */
            0,
        );
        send(
            list,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            0,
            (LVS_EX_FULLROWSELECT | LVS_EX_HEADERDRAGDROP | LVS_EX_LABELTIP | LVS_EX_DOUBLEBUFFER)
                as isize,
        );
        send(
            tree,
            TVM_SETEXTENDEDSTYLE,
            0,
            (TVS_EX_DOUBLEBUFFER | TVS_EX_AUTOHSCROLL | TVS_EX_FADEINOUTEXPANDOS) as isize,
        );
        send(tree, TVM_SETITEMHEIGHT, s(dpi, 22) as usize, 0);
        let il = [
            image_list(SHIL_SMALL),
            image_list(SHIL_LARGE),
            image_list(SHIL_EXTRALARGE),
        ];
        send(list, LVM_SETIMAGELIST, LVSIL_SMALL, il[0]);
        send(list, LVM_SETIMAGELIST, LVSIL_NORMAL, il[1]);
        send(tree, TVM_SETIMAGELIST, 0, il[0]);
        for (i, (name, w, right)) in [
            ("Name", 260, false),
            ("Date modified", 150, false),
            ("Type", 150, false),
            ("Size", 100, true),
        ]
        .iter()
        .enumerate()
        {
            let t = wide(name);
            let mut c: LVCOLUMNW = zeroed();
            c.mask = LVCF_TEXT | LVCF_WIDTH | LVCF_FMT;
            c.cx = s(dpi, *w);
            c.fmt = if *right { LVCFMT_RIGHT } else { 0 };
            c.pszText = t.as_ptr() as *mut u16;
            send(list, LVM_INSERTCOLUMNW, i, &c as *const _ as isize);
        }
        let w = Box::new(Win {
            h,
            fade: 0.0,
            list,
            tree,
            addr,
            search,
            dpi,
            font,
            bold,
            big,
            glyph,
            path: PathBuf::new(),
            hist: Vec::new(),
            hi: 0,
            all: Vec::new(),
            view: Vec::new(),
            filter: String::new(),
            sort: Col::Name,
            desc: false,
            gen: 0,
            watch_stop: 0,
            types: Types::default(),
            icons: Icons::default(),
            error: None,
            loading: false,
            hot: Hot::None,
            tracking: false,
            crumbs: Vec::new(),
            crumb_rects: Vec::new(),
            keep_sel: Vec::new(),
            rename_after: None,
            tree_paths: Vec::new(),
            tree_filled: HashSet::new(),
            show_hidden: prefs::get().show_hidden,
            il,
            mode: prefs::get().mode,
            scroll: Default::default(),
            show_ext: prefs::get().show_ext,
            cmode: prefs::get().cmode,
            fav_root: 0,
            net_root: 0,
            comp_root: 0,
            drive_items: Vec::new(),
            drives_gen: 0,
            comp_icon: folder_icon(&windows_sys::Win32::UI::Shell::FOLDERID_ComputerFolder),
            net_icon: folder_icon(&windows_sys::Win32::UI::Shell::FOLDERID_NetworkFolder),
            drag: None,
            drop_hi: 0,
            pc_info: None,
        });
        let wp = Box::into_raw(w);
        SetWindowLongPtrW(h, GWLP_USERDATA, wp as isize);
        if COUNT.with(|c| c.replace(c.get() + 1)) == 0 {
            start_media_watch();
        }
        let w = &mut *wp;
        windows_sys::Win32::UI::Shell::DragAcceptFiles(h, 1);
        w.apply_look();
        w.fade = 0.0;
        w.build_tree();
        w.layout();
        w.navigate(path, true);
        ShowWindow(h, SW_SHOWNORMAL);
        w.repaint_children();
        windows_sys::Win32::Graphics::Gdi::UpdateWindow(h); // paint now, not when the queue idles
        SetForegroundWindow(h);
        SetFocus(list);
    }
}

pub unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(r) = ctx::handle_msg(m, wp, lp) {
        if matches!(
            m,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            return r;
        }
    }
    let Some(w) = state(h) else {
        return DefWindowProcW(h, m, wp, lp);
    };
    match m {
        WM_SIZE => {
            w.layout();
            InvalidateRect(h, null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let (cw, ch) = w.client();
            let mem = CreateCompatibleDC(dc);
            let (bw, bh) = (cw.max(1), ch.max(1));
            let mut bi: windows_sys::Win32::Graphics::Gdi::BITMAPINFO = zeroed();
            bi.bmiHeader.biSize = size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = bw;
            bi.bmiHeader.biHeight = -bh;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bmp = windows_sys::Win32::Graphics::Gdi::CreateDIBSection(dc, &bi, 0, &mut bits, null_mut(), 0);
            let ob = SelectObject(mem, bmp);
            CUR_FADE.with(|c| c.set(w.fade));
            if solid_aero() && !bits.is_null() {
                // Glass: paint over black, then over white; alpha = 1 - (white - black),
                // the over-black colour is already premultiplied.
                let mut bits2 = null_mut();
                let bmp2 = windows_sys::Win32::Graphics::Gdi::CreateDIBSection(dc, &bi, 0, &mut bits2, null_mut(), 0);
                PASS.store(0, std::sync::atomic::Ordering::Relaxed);
                w.paint(mem, cw, ch);
                if !bits2.is_null() {
                    let o2 = SelectObject(mem, bmp2);
                    windows_sys::Win32::Graphics::Gdi::SelectClipRgn(mem, null_mut());
                    PASS.store(1, std::sync::atomic::Ordering::Relaxed);
                    w.paint(mem, cw, ch);
                    PASS.store(0, std::sync::atomic::Ordering::Relaxed);
                    SelectObject(mem, o2);
                    windows_sys::Win32::Graphics::Gdi::GdiFlush();
                    let n = (bw * bh) as usize;
                    let p0 = std::slice::from_raw_parts_mut(bits as *mut u32, n);
                    let p1 = std::slice::from_raw_parts(bits2 as *const u32, n);
                    for (b, &wt) in p0.iter_mut().zip(p1) {
                        let ch = |v: u32, s: u32| ((v >> s) & 0xFF) as i32;
                        let d = (0..3).map(|k| (ch(wt, k * 8) - ch(*b, k * 8)).clamp(0, 255)).sum::<i32>() / 3;
                        let al = (255 - d) as u32;
                        let c = |s: u32| (ch(*b, s) as u32).min(al) << s;
                        *b = al << 24 | c(0) | c(8) | c(16);
                    }
                }
                DeleteObject(bmp2);
            } else {
                w.paint(mem, cw, ch);
            }
            let shaded = solid_aero() && !bits.is_null() && common::backdrop::active(h);
            if !(shaded && common::backdrop::present_content(h, bits as *const u32, bw as u32, bh as u32)) {
                if shaded {
                    common::look::glass(h, true, pal().dark); // backdrop failed: DWM glass again
                }
                BitBlt(dc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
            }
            SelectObject(mem, ob);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(h, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_DRIVES => {
            w.on_drives(Box::from_raw(lp as *mut (u32, Vec<(PathBuf, String, i32)>)));
            0
        }
        // DBT_DEVICEARRIVAL / DBT_DEVICEREMOVECOMPLETE (volumes, incl. mapped network drives).
        WM_GONE => {
            w.on_gone(*Box::from_raw(lp as *mut PathBuf));
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_DEVICECHANGE if wp == 0x8000 || wp == 0x8004 => {
            1
        }
        WM_DROPFILES => {
            w.drop_files(wp as _);
            0
        }
        WM_MOUSEMOVE if w.drag.is_some() => {
            w.drag_move();
            0
        }
        WM_MOUSEMOVE => {
            if !w.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                w.tracking = TrackMouseEvent(&mut t) != 0;
            }
            let hot = w.hit((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            if hot != w.hot {
                w.hot = hot;
                let r = RECT { left: 0, top: 0, right: w.client().0, bottom: w.nav_h() + w.cmd_h() };
                InvalidateRect(h, &r, 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            w.tracking = false;
            w.hot = Hot::None;
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP if w.drag.is_some() => {
            w.end_drag(true);
            0
        }
        WM_CAPTURECHANGED if w.drag.is_some() => {
            w.end_drag(false);
            0
        }
        WM_AUTH => {
            let a = w.path.to_string_lossy().into_owned();
            w.connect_dialog(Some(&a));
            0
        }
        WM_LBUTTONUP => {
            let hot = w.hit((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
            w.click(hot);
            0
        }
        WM_NOTIFY => {
            let nm = &*(lp as *const NMHDR);
            match w.notify(nm, lp) {
                Some(r) => r,
                None => DefWindowProcW(h, m, wp, lp),
            }
        }
        WM_COMMAND => {
            let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            if id == ID_SEARCH && code == EN_CHANGE {
                w.filter = get_text(w.search);
                w.apply_view();
                InvalidateRect(h, null(), 0);
            } else if id == ID_ADDR && code == EN_KILLFOCUS {
                ShowWindow(w.addr, SW_HIDE);
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let dc = wp as HDC;
            let p = solid();
            SetTextColor(dc, if p.dark { p.text } else { rgb(0x000000) });
            windows_sys::Win32::Graphics::Gdi::SetBkColor(dc, p.white);
            windows_sys::Win32::Graphics::Gdi::SetDCBrushColor(dc, p.white);
            GetStockObject(18 /* DC_BRUSH */) as LRESULT
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE if common::look::is_change(lp) => {
            w.apply_look();
            DefWindowProcW(h, m, wp, lp)
        }
        // "Keep glass": DWM turns the system backdrop off for inactive frames; keep ours active.
        0x0086 /* WM_NCACTIVATE */ if solid_aero() && !common::look::inactive_solid() => DefWindowProcW(h, 0x0086, 1, lp),
        windows_sys::Win32::UI::WindowsAndMessaging::WM_ACTIVATE => {
            if solid_aero() {
                SetTimer(h, TIMER_FADE, 16, None);
            }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_TIMER if wp == TIMER_FADE => {
            let target = if GetForegroundWindow() == h || !common::look::inactive_solid() { 0.0 } else { 1.0 };
            w.fade = common::look::fade_step(w.fade, target);
            if w.fade == target {
                KillTimer(h, TIMER_FADE);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LOADED => {
            let r = Box::from_raw(lp as *mut Result<Vec<Entry>, String>);
            w.on_loaded(wp as u32, r);
            0
        }
        WM_CHANGED => {
            SetTimer(h, TIMER_CHANGED, 250, None);
            0
        }
        WM_MEDIA => {
            w.on_drives_changed();
            0
        }
        WM_TIMER if wp == TIMER_CHANGED => {
            KillTimer(h, TIMER_CHANGED);
            // Disc ejected / card pulled under this folder: leave it like a removed drive.
            if !w.path.as_os_str().is_empty() {
                w.check_gone();
            }
            w.refresh();
            0
        }
        WM_NAV => {
            w.nav(wp);
            0
        }
        WM_SETFOCUS => {
            SetFocus(w.list);
            0
        }
        WM_DPICHANGED => {
            w.dpi = ((wp >> 16) & 0xFFFF) as u32;
            for f in [w.font, w.bold, w.big, w.glyph] {
                DeleteObject(f);
            }
            (w.font, w.bold, w.big, w.glyph) = fonts(w.dpi);
            for c in [w.list, w.tree, w.search, w.addr] {
                SendMessageW(c, WM_SETFONT, w.font as usize, 1);
            }
            let r = &*(lp as *const RECT);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            0
        }
        common::backdrop::WM_BACKDROP_DUMP => {
            common::backdrop::dump(h);
            0
        }
        // tb-compositor ended: DWM glass again (a look change tries the backdrop again).
        common::backdrop::WM_BACKDROP_LOST => {
            common::backdrop::stop(h);
            common::look::glass(h, pal().aero, pal().dark);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_DESTROY => {
            common::backdrop::stop(h);
            if w.watch_stop != 0 {
                SetEvent(w.watch_stop as HANDLE);
            }
            for f in [w.font, w.bold, w.big, w.glyph] {
                DeleteObject(f);
            }
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            drop(Box::from_raw(w as *mut Win));
            let left = COUNT.with(|c| {
                c.set(c.get().saturating_sub(1));
                c.get()
            });
            if left == 0 {
                PostQuitMessage(0);
            }
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Keyboard shortcuts that work anywhere in a Files window (called from the message loop).
/// Returns true if the message was consumed.
pub fn pre_translate(msg: &MSG) -> bool {
    unsafe {
        let root = GetAncestor(msg.hwnd, GA_ROOT);
        if root.is_null() || state(root).is_none() {
            return false;
        }
        let id = GetDlgCtrlID(msg.hwnd);
        let ctrl = GetKeyState(0x11) < 0;
        let code = match msg.message {
            WM_SYSKEYDOWN => match msg.wParam {
                0x25 => Some(NAV_BACK),
                0x27 => Some(NAV_FWD),
                0x26 => Some(NAV_UP),
                0x44 => Some(NAV_ADDR), // Alt+D
                _ => None,
            },
            WM_KEYDOWN => match (msg.wParam, ctrl, id) {
                (0x0D, _, ID_ADDR) => Some(NAV_ADDR_GO),
                (0x1B, _, ID_ADDR) => Some(NAV_ADDR_CANCEL),
                (0x1B, _, ID_SEARCH) => Some(NAV_SEARCH_CLEAR),
                (0x0D, _, ID_SEARCH) => {
                    let w = state(root).unwrap();
                    SetFocus(w.list);
                    return true;
                }
                (0xA6, _, _) => Some(NAV_BACK),
                (0xA7, _, _) => Some(NAV_FWD),
                (0x74, _, _) => Some(NAV_REFRESH), // F5
                (0x73, _, _) | (0x4C, true, _) => Some(NAV_ADDR), // F4, Ctrl+L
                (0x72, _, _) | (0x45, true, _) | (0x46, true, _) => Some(NAV_SEARCH), // F3, Ctrl+E, Ctrl+F
                (0x4E, true, _) if GetKeyState(0x10) >= 0 => Some(NAV_NEWWIN),        // Ctrl+N
                (0x57, true, _) => Some(NAV_CLOSE),                                   // Ctrl+W
                _ => None,
            },
            WM_MOUSEWHEEL if ctrl || msg.wParam & 0x8 != 0 => {
                Some(if ((msg.wParam >> 16) & 0xFFFF) as i16 > 0 {
                    NAV_ZOOM_IN
                } else {
                    NAV_ZOOM_OUT
                })
            }
            WM_XBUTTONUP => match (msg.wParam >> 16) & 0xFFFF {
                1 => Some(NAV_BACK),
                2 => Some(NAV_FWD),
                _ => None,
            },
            _ => None,
        };
        match code {
            Some(c) => {
                SendMessageW(root, WM_NAV, c, 0);
                true
            }
            None => false,
        }
    }
}

/// Plain text on the clipboard.
fn set_clipboard_text(h: HWND, t: &str) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    let w = wide(t);
    unsafe {
        let g = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if g.is_null() {
            return;
        }
        std::ptr::copy_nonoverlapping(w.as_ptr(), GlobalLock(g) as *mut u16, w.len());
        GlobalUnlock(g);
        if OpenClipboard(h) != 0 {
            EmptyClipboard();
            SetClipboardData(13 /* CF_UNICODETEXT */, g);
            CloseClipboard();
        }
    }
}
