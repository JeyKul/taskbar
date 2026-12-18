//! tb-files: the file manager (Windows 7 Explorer layout). One process, many windows.
//! `tb-files [PATH]` opens a window; a second launch hands its path to the running
//! instance. When started by tb-host it also takes `Open` requests over IPC.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ctx;
mod model;
mod net;
mod netdlg;
mod ops;
mod prefs;
mod view;

use common::{wide, Msg, Role};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES, ICC_TREEVIEW_CLASSES,
    INITCOMMONCONTROLSEX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const MSG_CLASS: &str = "TbFilesMsg";
const WM_OPEN: u32 = WM_APP + 10;
const WM_QUIT_ALL: u32 = WM_APP + 11;
const COPY_OPEN: usize = 0x7462_6F70; // "tbop"

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

fn arg_path() -> PathBuf {
    std::env::args()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Hands the path to a running instance. True if one took it.
fn forward(path: &std::path::Path) -> bool {
    unsafe {
        let c = wide(MSG_CLASS);
        let h = FindWindowExW(HWND_MESSAGE, null_mut(), c.as_ptr(), null());
        if h.is_null() {
            return false;
        }
        // We were just started by the user: pass the foreground right on to the running instance.
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        AllowSetForegroundWindow(pid);
        let p: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
        let cd = COPYDATASTRUCT {
            dwData: COPY_OPEN,
            cbData: (p.len() * 2) as u32,
            lpData: p.as_ptr() as *mut _,
        };
        SendMessageW(h, WM_COPYDATA, 0, &cd as *const _ as isize) != 0
    }
}

unsafe extern "system" fn msg_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA => {
            let cd = &*(lp as *const COPYDATASTRUCT);
            if cd.dwData != COPY_OPEN {
                return 0;
            }
            let s = if cd.cbData == 0 {
                &[][..]
            } else {
                std::slice::from_raw_parts(cd.lpData as *const u16, cd.cbData as usize / 2)
            };
            view::open_window(PathBuf::from(String::from_utf16_lossy(s)));
            1
        }
        WM_OPEN => {
            let p = Box::from_raw(lp as *mut PathBuf);
            view::open_window(*p);
            0
        }
        WM_QUIT_ALL => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Host connection (only while the host runs): Open requests, Shutdown, Ping.
fn ipc(msg_wnd: usize) {
    std::thread::spawn(move || loop {
        let Ok(p) = common::child::connect(Role::Files) else {
            std::thread::sleep(std::time::Duration::from_secs(3));
            continue;
        };
        let _ = p.send(&Msg::Event {
            name: "files.ready".into(),
        });
        loop {
            match p.recv() {
                Ok(Some(Msg::Shutdown)) => {
                    let _ = p.send(&Msg::Closing);
                    unsafe { PostMessageW(msg_wnd as HWND, WM_QUIT_ALL, 0, 0) };
                    return;
                }
                Ok(Some(Msg::Ping)) => {
                    let _ = p.send(&Msg::Pong);
                }
                Ok(Some(Msg::Open { path })) => {
                    let b = Box::into_raw(Box::new(PathBuf::from(path)));
                    unsafe { PostMessageW(msg_wnd as HWND, WM_OPEN, 0, b as isize) };
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
}

fn register(name: &str, proc_: WNDPROC, cursor: bool) {
    unsafe {
        let n = wide(name);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc_,
            hInstance: instance(),
            lpszClassName: n.as_ptr(),
            hCursor: if cursor {
                LoadCursorW(null_mut(), IDC_ARROW)
            } else {
                null_mut()
            },
            hIcon: LoadIconW(instance(), 1 as _), // our icon (resource 1)
            style: CS_HREDRAW | CS_VREDRAW,
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
    }
}

fn main() {
    common::log::init("files");
    let path = arg_path();
    let inst = common::single_instance("files");
    if inst.is_none() && forward(&path) {
        return;
    }
    run(path);
    drop(inst);
}

fn run(path: PathBuf) {
    unsafe {
        // OLE (not just COM): drag and drop needs it.
        if windows::Win32::System::Ole::OleInitialize(None).is_err() {
            CoInitializeEx(
                null(),
                (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _,
            );
        }
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_TREEVIEW_CLASSES | ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
        register(view::CLASS, Some(view::wndproc), true);
        register(MSG_CLASS, Some(msg_proc), false);
        let c = wide(MSG_CLASS);
        let mw = CreateWindowExW(
            0,
            c.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            instance(),
            null(),
        );
        ipc(mw as usize);
        // Started by the host with --restore and no path: wait for Open requests.
        if !(std::env::args().any(|a| a == "--restore") && path.as_os_str().is_empty()) {
            view::open_window(path);
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if view::pre_translate(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
