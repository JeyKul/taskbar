//! "Connect to a network location" dialog: SMB share, FTP server or WebDAV folder,
//! either mounted in Windows (SMB/WebDAV: a drive letter; FTP: a Windows network
//! location) or only kept as a place in Files. The connection runs on a worker thread
//! so a slow or dead server never freezes the window.

use crate::net;
use crate::prefs::{self, Place};
use crate::view::s;
use common::wide;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, HFONT};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "TbNetDlg";
const WM_DONE: u32 = WM_APP + 30;
const ID_TYPE: i32 = 10;
const ID_ADDR: i32 = 11;
const ID_NAME: i32 = 12;
const ID_USER: i32 = 13;
const ID_PASS: i32 = 14;
const ID_MOUNT: i32 = 15;
const ID_LETTER: i32 = 16;
const ID_RECON: i32 = 17;
const ID_OK: i32 = 1;
const ID_CANCEL: i32 = 2;
const ID_HINT: i32 = 20;
const ID_STATUS: i32 = 21;
const CB_ADDSTRING: u32 = 0x143;
const CB_GETCURSEL: u32 = 0x147;
const CB_SETCURSEL: u32 = 0x14E;
const CB_GETLBTEXT: u32 = 0x148;
const CBN_SELCHANGE: u32 = 1;
const BM_GETCHECK: u32 = 0xF0;
const BM_SETCHECK: u32 = 0xF1;
const BN_CLICKED: u32 = 0;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Smb,
    Ftp,
    Dav,
}

struct Dlg {
    h: HWND,
    font: HFONT,
    busy: bool,
    /// Where to go once connected.
    result: Option<PathBuf>,
    done: bool,
}

struct Job {
    kind: Kind,
    addr: String,
    name: String,
    user: String,
    pass: String,
    mount: bool,
    letter: String,
    reconnect: bool,
}

fn item(h: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(h, id) }
}

fn text(h: HWND, id: i32) -> String {
    let c = item(h, id);
    let n = unsafe { GetWindowTextLengthW(c) } as usize;
    let mut b = vec![0u16; n + 1];
    unsafe { GetWindowTextW(c, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n]).trim().to_string()
}

fn set(h: HWND, id: i32, t: &str) {
    unsafe { SetWindowTextW(item(h, id), wide(t).as_ptr()) };
}

fn checked(h: HWND, id: i32) -> bool {
    unsafe { SendMessageW(item(h, id), BM_GETCHECK, 0, 0) == 1 }
}

fn kind(h: HWND) -> Kind {
    match unsafe { SendMessageW(item(h, ID_TYPE), CB_GETCURSEL, 0, 0) } {
        1 => Kind::Ftp,
        2 => Kind::Dav,
        _ => Kind::Smb,
    }
}

/// Texts that depend on the chosen kind.
fn update(h: HWND) {
    let k = kind(h);
    let (hint, mount) = match k {
        Kind::Smb => (
            r"Example: \\192.168.1.10\share   or   \\server  (all its shares)",
            "Map as a drive letter in Windows:",
        ),
        Kind::Ftp => (
            "Example: ftp.example.com/folder   (port: host:2121)",
            "Add to Windows' network locations",
        ),
        Kind::Dav => (
            "Example: https://cloud.example.com/remote.php/webdav",
            "Map as a drive letter in Windows:",
        ),
    };
    set(h, ID_HINT, hint);
    set(h, ID_MOUNT, mount);
    let m = checked(h, ID_MOUNT);
    unsafe {
        EnableWindow(item(h, ID_LETTER), (k != Kind::Ftp && m) as i32);
        ShowWindow(
            item(h, ID_LETTER),
            if k == Kind::Ftp { SW_HIDE } else { SW_SHOW },
        );
        EnableWindow(item(h, ID_RECON), (k != Kind::Ftp && m) as i32);
    }
}

/// `\\host\share` from what people type (`host/share`, `smb://host/share`, ...).
pub fn norm_unc(a: &str) -> String {
    let a = a.trim();
    let a = a
        .strip_prefix("smb://")
        .or_else(|| a.strip_prefix("SMB://"))
        .unwrap_or(a);
    let a = a.replace('/', "\\");
    format!(r"\\{}", a.trim_start_matches('\\').trim_end_matches('\\'))
}

fn norm_ftp(a: &str, user: &str) -> String {
    let a = a.trim();
    let rest = if a.len() >= 6 && a[..6].eq_ignore_ascii_case("ftp://") {
        &a[6..]
    } else {
        a
    };
    let rest = rest.replace('\\', "/");
    let rest = rest.trim_end_matches('/');
    if user.is_empty() || rest.contains('@') {
        format!("ftp://{rest}")
    } else {
        format!("ftp://{user}@{rest}")
    }
}

/// UNC form of a WebDAV URL (WebClient redirector): https://h/p -> \\h@SSL\DavWWWRoot\p
fn dav_unc(url: &str) -> String {
    let (ssl, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else {
        (false, url.strip_prefix("http://").unwrap_or(url))
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = if ssl {
        format!("{host}@SSL")
    } else {
        host.to_string()
    };
    let path = path.replace('/', "\\");
    format!(r"\\{host}\DavWWWRoot\{}", path.trim_end_matches('\\'))
        .trim_end_matches('\\')
        .to_string()
}

/// Does the work; Ok(path to open).
fn run(j: Job) -> Result<PathBuf, String> {
    if j.addr.is_empty() {
        return Err("Type the address of the server.".into());
    }
    match j.kind {
        Kind::Smb | Kind::Dav => {
            let remote = if j.kind == Kind::Smb {
                norm_unc(&j.addr)
            } else {
                j.addr.clone()
            };
            let host = net::host_of(&remote);
            if j.mount {
                if j.kind == Kind::Smb && net::server_of(std::path::Path::new(&remote)).is_some() {
                    return Err(r"A drive letter needs a share: \\server\share".into());
                }
                net::connect(&remote, Some(&j.letter), &j.user, &j.pass, j.reconnect)?;
                return Ok(PathBuf::from(format!("{}\\", j.letter)));
            }
            let unc = if j.kind == Kind::Dav {
                dav_unc(&remote)
            } else {
                remote.clone()
            };
            if !j.user.is_empty() {
                // Remember for this host: Windows then logs on by itself, for us and for
                // every other program (like "Remember my credentials" in Explorer).
                net::save_cred(&host, true, &j.user, &j.pass);
                let session = if j.kind == Kind::Smb {
                    format!(r"\\{host}\IPC$")
                } else {
                    unc.clone()
                };
                net::connect(&session, None, &j.user, &j.pass, false)?;
            }
            let p = PathBuf::from(&unc);
            if net::server_of(&p).is_some() {
                net::shares(&host)?;
            } else {
                std::fs::read_dir(&p).map_err(|e| e.to_string())?;
            }
            add_place(&j.name, &unc);
            Ok(p)
        }
        Kind::Ftp => {
            let url = norm_ftp(&j.addr, &j.user);
            let f = net::parse_ftp(&url).ok_or("Not a valid FTP address.")?;
            if !f.user.is_empty() {
                net::save_cred(&f.cred_target(), false, &f.user, &j.pass);
            }
            net::ftp_list(std::path::Path::new(&url))?;
            if j.mount {
                let name = if j.name.is_empty() {
                    f.host.clone()
                } else {
                    j.name.clone()
                };
                net::add_windows_location(&name, &url)?;
            }
            add_place(&j.name, &url);
            Ok(PathBuf::from(url))
        }
    }
}

fn add_place(name: &str, url: &str) {
    let name = if name.is_empty() {
        url.trim_start_matches('\\')
            .trim_start_matches("ftp://")
            .to_string()
    } else {
        name.to_string()
    };
    let url = url.to_string();
    prefs::update(|p| {
        if !p.places.iter().any(|x| x.url.eq_ignore_ascii_case(&url)) {
            p.places.push(Place { name, url });
        }
    });
}

unsafe fn state<'a>(h: HWND) -> Option<&'a mut Dlg> {
    (GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Dlg).as_mut()
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(d) = state(h) else {
        return DefWindowProcW(h, m, wp, lp);
    };
    match m {
        WM_COMMAND => {
            let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            match (id, code) {
                (ID_TYPE, CBN_SELCHANGE) | (ID_MOUNT, BN_CLICKED) => update(h),
                (ID_CANCEL, _) if !d.busy => d.done = true,
                (ID_OK, _) if !d.busy => {
                    let lt = item(h, ID_LETTER);
                    let sel = SendMessageW(lt, CB_GETCURSEL, 0, 0);
                    let mut b = [0u16; 8];
                    if sel >= 0 {
                        SendMessageW(lt, CB_GETLBTEXT, sel as usize, b.as_mut_ptr() as isize);
                    }
                    let letter =
                        String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
                    let job = Job {
                        kind: kind(h),
                        addr: text(h, ID_ADDR),
                        name: text(h, ID_NAME),
                        user: text(h, ID_USER),
                        pass: text(h, ID_PASS),
                        mount: checked(h, ID_MOUNT),
                        letter,
                        reconnect: checked(h, ID_RECON),
                    };
                    d.busy = true;
                    set(h, ID_STATUS, "Connecting...");
                    EnableWindow(item(h, ID_OK), 0);
                    let hh = h as usize;
                    std::thread::spawn(move || {
                        let r = Box::new(run(job));
                        PostMessageW(hh as HWND, WM_DONE, 0, Box::into_raw(r) as isize);
                    });
                }
                _ => {}
            }
            0
        }
        WM_DONE => {
            let r = Box::from_raw(lp as *mut Result<PathBuf, String>);
            d.busy = false;
            EnableWindow(item(h, ID_OK), 1);
            match *r {
                Ok(p) => {
                    d.result = Some(p);
                    d.done = true;
                }
                Err(e) => set(h, ID_STATUS, &e),
            }
            0
        }
        WM_CLOSE => {
            if !d.busy {
                d.done = true;
            }
            0
        }
        WM_CTLCOLORSTATIC => {
            let dc = wp as windows_sys::Win32::Graphics::Gdi::HDC;
            if lp as HWND == item(h, ID_STATUS) {
                windows_sys::Win32::Graphics::Gdi::SetTextColor(dc, 0x1C2BC4);
            }
            windows_sys::Win32::Graphics::Gdi::SetBkMode(dc, 1);
            windows_sys::Win32::Graphics::Gdi::GetSysColorBrush(15) as LRESULT // COLOR_BTNFACE
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Shows the dialog (modal to `owner`). Returns the place to open after connecting.
pub fn show(owner: HWND, addr: Option<&str>) -> Option<PathBuf> {
    unsafe {
        let inst = crate::instance();
        let cls = wide(CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: inst,
            lpszClassName: cls.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (15 + 1) as _, // COLOR_BTNFACE + 1
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let dpi = GetDpiForWindow(owner).max(96);
        let (w, hgt) = (s(dpi, 520), s(dpi, 340));
        let mut or: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut or);
        let x = or.left + ((or.right - or.left) - w) / 2;
        let y = or.top + ((or.bottom - or.top) - hgt) / 3;
        let title = wide("Connect to a network location");
        let h = CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            x,
            y,
            w,
            hgt,
            owner,
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return None;
        }
        let face = wide("Segoe UI");
        let font = CreateFontW(
            -s(dpi, 12),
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
        let d = Box::into_raw(Box::new(Dlg {
            h,
            font,
            busy: false,
            result: None,
            done: false,
        }));
        SetWindowLongPtrW(h, GWLP_USERDATA, d as isize);
        let mk = |cls: &str, t: &str, style: u32, x: i32, y: i32, cw: i32, ch: i32, id: i32| {
            let c = CreateWindowExW(
                if cls == "Edit" { WS_EX_CLIENTEDGE } else { 0 },
                wide(cls).as_ptr(),
                wide(t).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                s(dpi, x),
                s(dpi, y),
                s(dpi, cw),
                s(dpi, ch),
                h,
                id as usize as _,
                inst,
                null(),
            );
            SendMessageW(c, WM_SETFONT, font as usize, 1);
            c
        };
        let label = |t: &str, y: i32| mk("Static", t, 0, 16, y + 3, 90, 20, -1);
        label("Type:", 14);
        let ty = mk(
            "ComboBox",
            "",
            WS_TABSTOP | 3 /* CBS_DROPDOWNLIST */ | WS_VSCROLL,
            110,
            12,
            380,
            200,
            ID_TYPE,
        );
        for t in [
            "Windows share (SMB)",
            "FTP server",
            "WebDAV folder (http/https)",
        ] {
            SendMessageW(ty, CB_ADDSTRING, 0, wide(t).as_ptr() as isize);
        }
        SendMessageW(ty, CB_SETCURSEL, 0, 0);
        label("Address:", 46);
        mk("Edit", "", WS_TABSTOP | 0x80, 110, 44, 380, 24, ID_ADDR);
        mk("Static", "", 0, 110, 70, 380, 18, ID_HINT);
        label("Name:", 94);
        mk("Edit", "", WS_TABSTOP | 0x80, 110, 92, 380, 24, ID_NAME);
        label("User name:", 126);
        mk("Edit", "", WS_TABSTOP | 0x80, 110, 124, 170, 24, ID_USER);
        mk("Static", "Password:", 0, 290, 129, 70, 20, -1);
        mk(
            "Edit",
            "",
            WS_TABSTOP | 0x80 | 0x20, /* ES_PASSWORD */
            360,
            124,
            130,
            24,
            ID_PASS,
        );
        let mount = mk(
            "Button",
            "",
            WS_TABSTOP | 3, /* BS_AUTOCHECKBOX */
            16,
            166,
            260,
            22,
            ID_MOUNT,
        );
        let _ = mount;
        let lt = mk(
            "ComboBox",
            "",
            WS_TABSTOP | 3 | WS_VSCROLL,
            290,
            165,
            70,
            300,
            ID_LETTER,
        );
        for l in net::free_letters() {
            SendMessageW(lt, CB_ADDSTRING, 0, wide(&l).as_ptr() as isize);
        }
        SendMessageW(lt, CB_SETCURSEL, 0, 0);
        let rc = mk(
            "Button",
            "Reconnect at sign-in",
            WS_TABSTOP | 3,
            36,
            192,
            260,
            22,
            ID_RECON,
        );
        SendMessageW(rc, BM_SETCHECK, 1, 0);
        mk(
            "Static",
            "Without mounting, the place is listed under Network in Files only.",
            0,
            16,
            222,
            480,
            20,
            -1,
        );
        mk("Static", "", 0, 16, 252, 300, 40, ID_STATUS);
        mk(
            "Button",
            "Connect",
            WS_TABSTOP | 1, /* BS_DEFPUSHBUTTON */
            320,
            262,
            84,
            28,
            ID_OK,
        );
        mk("Button", "Cancel", WS_TABSTOP, 410, 262, 84, 28, ID_CANCEL);
        if let Some(a) = addr {
            if a.to_lowercase().starts_with("ftp://") {
                SendMessageW(ty, CB_SETCURSEL, 1, 0);
            }
            set(h, ID_ADDR, a);
            set(
                h,
                ID_STATUS,
                "This location needs a user name and password.",
            );
        }
        update(h);
        EnableWindow(owner, 0);
        ShowWindow(h, SW_SHOW);
        SetFocus(item(h, if addr.is_some() { ID_USER } else { ID_ADDR }));
        let mut msg: MSG = std::mem::zeroed();
        while !(*d).done && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(h, &msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        EnableWindow(owner, 1);
        SetForegroundWindow(owner);
        DestroyWindow(h);
        let d = Box::from_raw(d);
        DeleteObject(d.font);
        let _ = d.h;
        d.result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        assert_eq!(norm_unc("192.168.1.2/share/"), r"\\192.168.1.2\share");
        assert_eq!(norm_unc(r"\\nas"), r"\\nas");
        assert_eq!(norm_unc("smb://nas/x"), r"\\nas\x");
        assert_eq!(norm_ftp("ftp.x.org/pub/", ""), "ftp://ftp.x.org/pub");
        assert_eq!(norm_ftp("FTP://h", "u"), "ftp://u@h");
        assert_eq!(dav_unc("https://h/a/b/"), r"\\h@SSL\DavWWWRoot\a\b");
        assert_eq!(dav_unc("http://h"), r"\\h\DavWWWRoot");
    }
}
