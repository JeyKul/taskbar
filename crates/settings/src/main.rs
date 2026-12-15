//! tb-settings: one place for every setting. Each entry opens either a modern
//! Settings page (ms-settings:), a classic Control Panel applet (control /name,
//! .cpl), or an admin console (.msc). Categories on the left, searchable list on
//! the right, like the Windows 7 Control Panel "All items" view.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use common::wide;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontIndirectW, COLOR_WINDOW, HFONT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    ImageList_Create, ImageList_ReplaceIcon, InitCommonControlsEx, SetWindowTheme, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES,
    INITCOMMONCONTROLSEX, LVCOLUMNW, NMHDR, NMLVDISPINFOW, ILC_COLOR32,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows_sys::Win32::UI::Shell::{ExtractIconExW, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Modern,  // ms-settings: URI
    Classic, // control.exe argument (/name X or file.cpl[,@n])
    Console, // .msc or other program
}

struct Item {
    cat: &'static str,
    name: &'static str,
    kind: Kind,
    target: &'static str,
    words: &'static str,
}

const fn m(cat: &'static str, name: &'static str, target: &'static str, words: &'static str) -> Item {
    Item { cat, name, kind: Kind::Modern, target, words }
}
const fn c(cat: &'static str, name: &'static str, target: &'static str, words: &'static str) -> Item {
    Item { cat, name, kind: Kind::Classic, target, words }
}
const fn x(cat: &'static str, name: &'static str, target: &'static str, words: &'static str) -> Item {
    Item { cat, name, kind: Kind::Console, target, words }
}

const CATS: &[&str] = &[
    "All items",
    "System and Security",
    "Network and Internet",
    "Hardware and Sound",
    "Programs",
    "User Accounts",
    "Appearance and Personalization",
    "Clock, Language, and Region",
    "Ease of Access",
    "Administrative Tools",
];

static ITEMS: &[Item] = &[
    // System and Security
    c("System and Security", "System (advanced: performance, env vars)", "sysdm.cpl", "computer name environment variables performance virtual memory startup recovery"),
    m("System and Security", "About this PC", "ms-settings:about", "system info rename pc specs"),
    c("System and Security", "Security and Maintenance", "/name Microsoft.ActionCenter", "action center messages troubleshoot"),
    m("System and Security", "Windows Security", "windowsdefender:", "defender antivirus virus firewall protection"),
    c("System and Security", "Windows Defender Firewall", "firewall.cpl", "firewall allow app port"),
    m("System and Security", "Windows Update", "ms-settings:windowsupdate", "updates patch"),
    c("System and Security", "Power Options", "powercfg.cpl", "power plan sleep battery lid"),
    m("System and Security", "Power & battery", "ms-settings:powersleep", "sleep screen timeout energy"),
    c("System and Security", "File History", "/name Microsoft.FileHistory", "backup restore"),
    c("System and Security", "Backup and Restore (Windows 7)", "/name Microsoft.BackupAndRestoreCenter", "backup image"),
    c("System and Security", "BitLocker Drive Encryption", "/name Microsoft.BitLockerDriveEncryption", "encrypt drive"),
    c("System and Security", "Storage Spaces", "/name Microsoft.StorageSpaces", "pool raid"),
    m("System and Security", "Storage", "ms-settings:storagesense", "disk space cleanup storage sense"),
    c("System and Security", "Recovery", "/name Microsoft.Recovery", "restore point reset"),
    m("System and Security", "Recovery (reset this PC)", "ms-settings:recovery", "reset advanced startup"),
    m("System and Security", "Activation", "ms-settings:activation", "product key license"),
    m("System and Security", "Remote Desktop", "ms-settings:remotedesktop", "rdp remote"),
    m("System and Security", "For developers", "ms-settings:developers", "developer mode sudo"),
    m("System and Security", "Notifications", "ms-settings:notifications", "toast focus do not disturb"),
    m("System and Security", "Multitasking", "ms-settings:multitasking", "snap alt tab virtual desktops"),
    m("System and Security", "Clipboard", "ms-settings:clipboard", "history copy paste"),
    m("System and Security", "Privacy & security", "ms-settings:privacy", "permissions camera microphone location"),
    // Network and Internet
    c("Network and Internet", "Network and Sharing Center", "/name Microsoft.NetworkAndSharingCenter", "network sharing"),
    c("Network and Internet", "Network Connections (adapters)", "ncpa.cpl", "adapter ip dns ethernet ipv4"),
    m("Network and Internet", "Network & internet", "ms-settings:network", "status"),
    m("Network and Internet", "Wi-Fi", "ms-settings:network-wifi", "wireless wlan"),
    m("Network and Internet", "Ethernet", "ms-settings:network-ethernet", "lan cable"),
    m("Network and Internet", "VPN", "ms-settings:network-vpn", "vpn"),
    m("Network and Internet", "Proxy", "ms-settings:network-proxy", "proxy"),
    m("Network and Internet", "Airplane mode", "ms-settings:network-airplanemode", "flight"),
    c("Network and Internet", "Internet Options", "inetcpl.cpl", "internet explorer certificates proxy"),
    m("Network and Internet", "Advanced network settings", "ms-settings:network-advancedsettings", "reset adapters"),
    // Hardware and Sound
    c("Hardware and Sound", "Devices and Printers", "/name Microsoft.DevicesAndPrinters", "printer device"),
    m("Hardware and Sound", "Bluetooth & devices", "ms-settings:bluetooth", "bluetooth pair"),
    m("Hardware and Sound", "Printers & scanners", "ms-settings:printers", "printer scanner"),
    c("Hardware and Sound", "Sound (playback/recording devices)", "mmsys.cpl", "audio speakers microphone volume"),
    m("Hardware and Sound", "Sound", "ms-settings:sound", "audio volume output input"),
    c("Hardware and Sound", "Mouse", "main.cpl", "pointer cursor double click wheel"),
    m("Hardware and Sound", "Mouse settings", "ms-settings:mousetouchpad", "pointer speed scroll"),
    c("Hardware and Sound", "Keyboard", "main.cpl @1", "repeat delay cursor blink"),
    m("Hardware and Sound", "Display", "ms-settings:display", "resolution scale monitor brightness night light hdr"),
    c("Hardware and Sound", "AutoPlay", "/name Microsoft.AutoPlay", "removable media"),
    c("Hardware and Sound", "Game Controllers", "joy.cpl", "gamepad joystick"),
    x("Hardware and Sound", "Device Manager", "devmgmt.msc", "drivers hardware"),
    c("Hardware and Sound", "Color Management", "/name Microsoft.ColorManagement", "icc profile"),
    m("Hardware and Sound", "Pen & Windows Ink", "ms-settings:pen", "stylus"),
    // Programs
    c("Programs", "Programs and Features", "appwiz.cpl", "uninstall programs"),
    m("Programs", "Installed apps", "ms-settings:appsfeatures", "uninstall apps"),
    m("Programs", "Default apps", "ms-settings:defaultapps", "file association open with browser"),
    m("Programs", "Optional features", "ms-settings:optionalfeatures", "capabilities"),
    c("Programs", "Turn Windows features on or off", "/name Microsoft.ProgramsAndFeatures /page ::{D450A8A1-9568-45C7-9C0E-B4F9FB4537BD}", "hyper-v wsl features"),
    m("Programs", "Startup apps", "ms-settings:startupapps", "autostart login"),
    // User Accounts
    c("User Accounts", "User Accounts", "/name Microsoft.UserAccounts", "account password uac"),
    x("User Accounts", "Advanced user accounts (netplwiz)", "netplwiz", "autologon users groups"),
    m("User Accounts", "Your info", "ms-settings:yourinfo", "account picture microsoft account"),
    m("User Accounts", "Sign-in options", "ms-settings:signinoptions", "pin password hello"),
    m("User Accounts", "Other users", "ms-settings:otherusers", "family add user"),
    c("User Accounts", "Credential Manager", "/name Microsoft.CredentialManager", "passwords vault"),
    x("User Accounts", "User Account Control settings", "UserAccountControlSettings.exe", "uac prompt"),
    // Appearance and Personalization
    m("Appearance and Personalization", "Personalization", "ms-settings:personalization", "theme"),
    m("Appearance and Personalization", "Background", "ms-settings:personalization-background", "wallpaper"),
    m("Appearance and Personalization", "Colors", "ms-settings:colors", "accent dark mode light"),
    m("Appearance and Personalization", "Themes", "ms-settings:themes", "theme desktop icons"),
    m("Appearance and Personalization", "Lock screen", "ms-settings:lockscreen", "lock"),
    m("Appearance and Personalization", "Taskbar (Windows)", "ms-settings:taskbar", "tray"),
    c("Appearance and Personalization", "File Explorer Options", "/name Microsoft.FolderOptions", "folder options hidden files extensions"),
    c("Appearance and Personalization", "Fonts", "/name Microsoft.Fonts", "font install"),
    c("Appearance and Personalization", "Desktop icon settings", "desk.cpl,,@Web", "computer recycle bin icons"),
    x("Appearance and Personalization", "Performance options (visual effects)", "SystemPropertiesPerformance.exe", "animations shadows visual effects"),
    // Clock, Language, and Region
    c("Clock, Language, and Region", "Date and Time", "timedate.cpl", "clock time zone internet time"),
    m("Clock, Language, and Region", "Date & time", "ms-settings:dateandtime", "time zone sync"),
    c("Clock, Language, and Region", "Region (formats)", "intl.cpl", "format date number currency locale"),
    m("Clock, Language, and Region", "Language & region", "ms-settings:regionlanguage", "language display keyboard"),
    m("Clock, Language, and Region", "Typing", "ms-settings:typing", "autocorrect"),
    c("Clock, Language, and Region", "Speech Recognition", "/name Microsoft.SpeechRecognition", "voice"),
    // Ease of Access
    c("Ease of Access", "Ease of Access Center", "/name Microsoft.EaseOfAccessCenter", "accessibility"),
    m("Ease of Access", "Accessibility", "ms-settings:easeofaccess", "accessibility"),
    m("Ease of Access", "Text size", "ms-settings:easeofaccess-display", "bigger text"),
    m("Ease of Access", "Magnifier", "ms-settings:easeofaccess-magnifier", "zoom"),
    m("Ease of Access", "Narrator", "ms-settings:easeofaccess-narrator", "screen reader"),
    m("Ease of Access", "Contrast themes", "ms-settings:easeofaccess-highcontrast", "high contrast"),
    m("Ease of Access", "Mouse pointer and touch", "ms-settings:easeofaccess-mousepointer", "cursor size"),
    m("Ease of Access", "Keyboard (sticky keys)", "ms-settings:easeofaccess-keyboard", "sticky filter keys on-screen keyboard"),
    // Administrative Tools
    c("Administrative Tools", "Windows Tools", "/name Microsoft.AdministrativeTools", "administrative tools"),
    x("Administrative Tools", "Computer Management", "compmgmt.msc", "management"),
    x("Administrative Tools", "Disk Management", "diskmgmt.msc", "partition format volume"),
    x("Administrative Tools", "Services", "services.msc", "service start stop"),
    x("Administrative Tools", "Event Viewer", "eventvwr.msc", "logs errors"),
    x("Administrative Tools", "Task Scheduler", "taskschd.msc", "scheduled tasks"),
    x("Administrative Tools", "Local Group Policy Editor", "gpedit.msc", "policy gpo"),
    x("Administrative Tools", "Local Security Policy", "secpol.msc", "security policy"),
    x("Administrative Tools", "Registry Editor", "regedit.exe", "registry"),
    x("Administrative Tools", "System Configuration", "msconfig.exe", "boot startup"),
    x("Administrative Tools", "System Information", "msinfo32.exe", "hardware info"),
    x("Administrative Tools", "Task Manager", "taskmgr.exe", "processes"),
    x("Administrative Tools", "Resource Monitor", "resmon.exe", "cpu disk network"),
    x("Administrative Tools", "Performance Monitor", "perfmon.msc", "counters"),
    x("Administrative Tools", "Windows Defender Firewall with Advanced Security", "wf.msc", "firewall rules inbound outbound"),
    x("Administrative Tools", "Certificates (current user)", "certmgr.msc", "certificate"),
    x("Administrative Tools", "Disk Cleanup", "cleanmgr.exe", "free space"),
    x("Administrative Tools", "Defragment and Optimize Drives", "dfrgui.exe", "defrag trim"),
    x("Administrative Tools", "ODBC Data Sources", "odbcad32.exe", "database"),
    x("Administrative Tools", "Environment variables", "rundll32.exe sysdm.cpl,EditEnvironmentVariables", "path env"),
];

const ID_CATS: i32 = 10;
const ID_LIST: i32 = 11;
const ID_SEARCH: i32 = 12;
const LB_ADDSTRING: u32 = 0x180;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const LB_SETITEMHEIGHT: u32 = 0x1A0;
const LBN_SELCHANGE: u32 = 1;
const LBS_NOTIFY: u32 = 1;
const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
const EN_CHANGE: u32 = 0x300;
const EM_SETCUEBANNER: u32 = 0x1501;
const LVM_SETIMAGELIST: u32 = 0x1003;
const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_SETITEMCOUNT: u32 = 0x102F;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVN_GETDISPINFOW: i32 = -177;
const LVN_ITEMACTIVATE: i32 = -114;
const LVS_REPORT: u32 = 1;
const LVS_SINGLESEL: u32 = 4;
const LVS_SHOWSELALWAYS: u32 = 8;
const LVS_OWNERDATA: u32 = 0x1000;
const LVIF_TEXT: u32 = 1;
const LVIF_IMAGE: u32 = 2;
const LVNI_SELECTED: isize = 2;

struct App {
    cats: HWND,
    list: HWND,
    search: HWND,
    font: HFONT,
    dpi: u32,
    cat: usize,
    view: Vec<usize>,
}

static mut APP: Option<App> = None;

#[allow(static_mut_refs)]
fn app() -> &'static mut App {
    unsafe { APP.as_mut().unwrap() }
}

fn s(dpi: u32, v: i32) -> i32 {
    v * dpi as i32 / 96
}

fn get_text(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) } as usize;
    let mut b = vec![0u16; n + 1];
    unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n])
}

fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Modern => "Settings",
        Kind::Classic => "Control Panel",
        Kind::Console => "Tool",
    }
}

fn filter(a: &mut App) {
    let q = get_text(a.search).to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    a.view = (0..ITEMS.len())
        .filter(|&i| {
            let it = &ITEMS[i];
            (a.cat == 0 || !words.is_empty() || it.cat == CATS[a.cat])
                && words.iter().all(|w| {
                    it.name.to_lowercase().contains(w) || it.words.contains(w) || it.target.to_lowercase().contains(w) || it.cat.to_lowercase().contains(w)
                })
        })
        .collect();
    a.view.sort_by_key(|&i| ITEMS[i].name.to_lowercase());
    unsafe {
        SendMessageW(a.list, LVM_SETITEMCOUNT, a.view.len(), 0);
        windows_sys::Win32::Graphics::Gdi::InvalidateRect(a.list, null(), 1);
    }
}

fn launch(h: HWND, it: &Item) {
    let (file, args) = match it.kind {
        Kind::Modern => (it.target.to_string(), String::new()),
        Kind::Classic => ("control.exe".to_string(), it.target.to_string()),
        Kind::Console => match it.target.split_once(' ') {
            Some((f, a)) => (f.to_string(), a.to_string()),
            None => (it.target.to_string(), String::new()),
        },
    };
    let (f, a, verb) = (wide(&file), wide(&args), wide("open"));
    let r = unsafe { ShellExecuteW(h, verb.as_ptr(), f.as_ptr(), if args.is_empty() { null() } else { a.as_ptr() }, null(), SW_SHOWNORMAL) };
    if (r as isize) <= 32 {
        let msg = wide(&format!("Could not open \"{}\" ({} {}). Error {}.", it.name, file, args, r as isize));
        let t = wide("Settings");
        unsafe { MessageBoxW(h, msg.as_ptr(), t.as_ptr(), MB_ICONERROR) };
    }
}

fn layout(h: HWND) {
    let a = app();
    let mut r: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut r) };
    let (p, lw, sh) = (s(a.dpi, 8), s(a.dpi, 230), s(a.dpi, 26));
    unsafe {
        MoveWindow(a.search, r.right - p - s(a.dpi, 280), p, s(a.dpi, 280), sh, 1);
        MoveWindow(a.cats, p, p * 2 + sh, lw, r.bottom - p * 3 - sh, 1);
        MoveWindow(a.list, p * 2 + lw, p * 2 + sh, r.right - p * 3 - lw, r.bottom - p * 3 - sh, 1);
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE if APP_READY => {
            layout(h);
            0
        }
        WM_COMMAND if APP_READY => {
            let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            let a = app();
            if id == ID_CATS && code == LBN_SELCHANGE {
                a.cat = SendMessageW(a.cats, LB_GETCURSEL, 0, 0).max(0) as usize;
                filter(a);
            } else if id == ID_SEARCH && code == EN_CHANGE {
                filter(a);
            } else if id == 1 {
                // IDOK from IsDialogMessage: Enter in the list opens the selection.
                let row = SendMessageW(a.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED);
                if let Some(&i) = a.view.get(row as usize) {
                    launch(h, &ITEMS[i]);
                }
            }
            0
        }
        WM_NOTIFY if APP_READY => {
            let nm = &*(lp as *const NMHDR);
            let a = app();
            if nm.idFrom == ID_LIST as usize {
                match nm.code as i32 {
                    LVN_GETDISPINFOW => {
                        let di = &mut *(lp as *mut NMLVDISPINFOW);
                        if let Some(&i) = a.view.get(di.item.iItem as usize) {
                            let it = &ITEMS[i];
                            if di.item.mask & LVIF_IMAGE != 0 {
                                di.item.iImage = it.kind as i32;
                            }
                            if di.item.mask & LVIF_TEXT != 0 && !di.item.pszText.is_null() {
                                let t = match di.item.iSubItem {
                                    0 => it.name,
                                    1 => kind_label(it.kind),
                                    2 => it.cat,
                                    _ => it.target,
                                };
                                let w: Vec<u16> = t.encode_utf16().take(di.item.cchTextMax.max(1) as usize - 1).collect();
                                std::ptr::copy_nonoverlapping(w.as_ptr(), di.item.pszText, w.len());
                                *di.item.pszText.add(w.len()) = 0;
                            }
                        }
                        return 0;
                    }
                    LVN_ITEMACTIVATE => {
                        let row = SendMessageW(a.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED);
                        if let Some(&i) = a.view.get(row as usize) {
                            launch(h, &ITEMS[i]);
                        }
                        return 0;
                    }
                    _ => {}
                }
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        WM_SETFOCUS if APP_READY => {
            SetFocus(app().search);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

static mut APP_READY: bool = false;

fn main() {
    unsafe {
        CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _);
        let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES };
        InitCommonControlsEx(&icc);
        let inst = GetModuleHandleW(null());
        let cls = wide("TbSettings");
        let mut big = null_mut();
        let mut small = null_mut();
        let shell32 = wide("shell32.dll");
        ExtractIconExW(shell32.as_ptr(), 21, &mut big, &mut small, 1);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: cls.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: big,
            hIconSm: small,
            hbrBackground: (COLOR_WINDOW + 1) as usize as _,
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let title = wide("All Settings");
        let h = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, null_mut(), null_mut(), inst, null());
        let dpi = GetDpiForWindow(h).max(96);
        SetWindowPos(h, null_mut(), 0, 0, s(dpi, 1000), s(dpi, 640), SWP_NOMOVE | SWP_NOZORDER);
        let mut ncm: NONCLIENTMETRICSW = zeroed();
        ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as _, 0, dpi);
        let font = CreateFontIndirectW(&ncm.lfMessageFont);
        let mk = |class: &str, style: u32, ex: u32, id: i32| {
            let c = wide(class);
            let ch = CreateWindowExW(ex, c.as_ptr(), null(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | style, 0, 0, 0, 0, h, id as usize as _, inst, null());
            SendMessageW(ch, WM_SETFONT, font as usize, 1);
            ch
        };
        let search = mk("Edit", 0x80, WS_EX_CLIENTEDGE, ID_SEARCH);
        let cue = wide("Search all settings");
        SendMessageW(search, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
        let cats = mk("ListBox", LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | WS_VSCROLL, 0, ID_CATS);
        SendMessageW(cats, LB_SETITEMHEIGHT, 0, s(dpi, 26) as isize);
        for c in CATS {
            let w = wide(c);
            SendMessageW(cats, LB_ADDSTRING, 0, w.as_ptr() as isize);
        }
        SendMessageW(cats, LB_SETCURSEL, 0, 0);
        let list = mk("SysListView32", LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_OWNERDATA, 0, ID_LIST);
        let ex = wide("Explorer");
        SetWindowTheme(list, ex.as_ptr(), null());
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (0x20 | 0x10000) as isize); // full row, double buffer
        let px = s(dpi, 16);
        let il = ImageList_Create(px, px, ILC_COLOR32, 3, 0);
        let imageres = wide("imageres.dll");
        for (file, idx) in [(&imageres, 114), (&shell32, 21), (&imageres, 109)] {
            let mut sm = null_mut();
            ExtractIconExW(file.as_ptr(), idx, null_mut(), &mut sm, 1);
            ImageList_ReplaceIcon(il, -1, sm);
        }
        SendMessageW(list, LVM_SETIMAGELIST, 1, il as isize);
        for (i, (name, w)) in [("Name", 380), ("Kind", 110), ("Category", 220), ("Opens", 260)].iter().enumerate() {
            let t = wide(name);
            let mut col: LVCOLUMNW = zeroed();
            col.mask = 1 | 2 | 4;
            col.cx = s(dpi, *w);
            col.pszText = t.as_ptr() as *mut u16;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as isize);
        }
        APP = Some(App { cats, list, search, font, dpi, cat: 0, view: Vec::new() });
        APP_READY = true;
        filter(app());
        layout(h);
        ShowWindow(h, SW_SHOWNORMAL);
        SetFocus(search);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            // Enter in the search box opens the first match; Down moves into the list.
            if m.message == WM_KEYDOWN && m.hwnd == search {
                let a = app();
                if m.wParam == 0x0D {
                    if let Some(&i) = a.view.first() {
                        launch(h, &ITEMS[i]);
                    }
                    continue;
                }
                if m.wParam == 0x28 {
                    SetFocus(a.list);
                    continue;
                }
            }
            if IsDialogMessageW(h, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        let _ = app().font;
    }
}
