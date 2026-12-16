//! "Taskbar options" window: three checkboxes, applied as soon as they are clicked.

use common::tbopts::{self, Opts};
use common::wide;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateFontW, GetStockObject, WHITE_BRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const BOXES: [(i32, &str); 3] = [
    (1, "Show a taskbar on all displays"),
    (2, "Show all open windows on every taskbar"),
    (3, "Show pinned programs on every taskbar"),
];
const ID_CLOSE: i32 = 9;
const BM_GETCHECK: u32 = 0xF0;
const BM_SETCHECK: u32 = 0xF1;

fn checked(h: HWND, id: i32) -> bool {
    unsafe { SendMessageW(GetDlgItem(h, id), BM_GETCHECK, 0, 0) == 1 }
}

fn apply(h: HWND) {
    let o = Opts { all_displays: checked(h, 1), all_windows: checked(h, 2), pins_everywhere: checked(h, 3) };
    if !tbopts::save(&o) {
        let (m, t) = (wide("Could not save the taskbar options."), wide("Taskbar"));
        unsafe { MessageBoxW(h, m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
        return;
    }
    let (cls, msg) = (wide("Shell_TrayWnd"), wide(tbopts::CHANGED_MSG));
    unsafe {
        let bar = FindWindowW(cls.as_ptr(), null());
        if !bar.is_null() {
            PostMessageW(bar, RegisterWindowMessageW(msg.as_ptr()), 0, 0);
        }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND => {
            let id = (wp & 0xffff) as i32;
            if id == ID_CLOSE {
                DestroyWindow(h);
            } else if (1..=3).contains(&id) {
                apply(h);
            }
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            windows_sys::Win32::Graphics::Gdi::SetBkMode(wp as _, 1); // TRANSPARENT
            GetStockObject(WHITE_BRUSH) as LRESULT
        }
        WM_CLOSE => {
            DestroyWindow(h);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Runs the window with its own message loop (tb-settings --taskbar).
pub fn run() {
    unsafe {
        let inst = GetModuleHandleW(null());
        let cls = wide("TbTaskbarOptions");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: cls.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(inst, 1 as _),
            hbrBackground: GetStockObject(WHITE_BRUSH) as _,
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let title = wide("Taskbar options");
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let h = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT, 10, 10, null_mut(), null_mut(), inst, null());
        if h.is_null() {
            return;
        }
        let d = GetDpiForWindow(h).max(96) as i32;
        let s = |v: i32| v * d / 96;
        let face = wide("Segoe UI");
        let font = CreateFontW(-s(12), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr());
        let o = tbopts::load();
        let on = [o.all_displays, o.all_windows, o.pins_everywhere];
        let button = wide("Button");
        let mut y = s(16);
        for (k, (id, text)) in BOXES.iter().enumerate() {
            let t = wide(text);
            let c = CreateWindowExW(0, button.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | 3 /* BS_AUTOCHECKBOX */, s(18), y, s(330), s(24), h, *id as usize as _, inst, null());
            SendMessageW(c, WM_SETFONT, font as usize, 1);
            SendMessageW(c, BM_SETCHECK, on[k] as usize, 0);
            y += s(30);
        }
        let hint = wide("Applied right away. A window stays on the taskbar of its display when the second option is off; the main taskbar always shows all.");
        let stc = wide("Static");
        let c = CreateWindowExW(0, stc.as_ptr(), hint.as_ptr(), WS_CHILD | WS_VISIBLE, s(18), y + s(4), s(330), s(48), h, null_mut(), inst, null());
        SendMessageW(c, WM_SETFONT, font as usize, 1);
        y += s(60);
        let t = wide("Close");
        let c = CreateWindowExW(0, button.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | 1 /* BS_DEFPUSHBUTTON */, s(268), y, s(80), s(28), h, ID_CLOSE as usize as _, inst, null());
        SendMessageW(c, WM_SETFONT, font as usize, 1);
        // Client size -> window size.
        let mut rc = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: s(366), bottom: y + s(44) };
        windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut rc, style, 0, 0, d as u32);
        SetWindowPos(h, null_mut(), 0, 0, rc.right - rc.left, rc.bottom - rc.top, SWP_NOMOVE | SWP_NOZORDER);
        ShowWindow(h, SW_SHOWNORMAL);
        SetForegroundWindow(h);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(h, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
