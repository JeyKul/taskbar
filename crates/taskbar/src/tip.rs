//! Tiny custom tooltip: one reusable popup, click-through, never activated.

use common::wide;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, GetDC,
    ReleaseDC, SelectObject, SetBkMode, SetTextColor, DT_CALCRECT, DT_LEFT, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetSystemMetrics, RegisterClassExW,
    SetWindowPos, ShowWindow, HWND_TOPMOST, SM_CXSCREEN, SWP_NOACTIVATE, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_PAINT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

struct Tip {
    hwnd: HWND,
    text: Vec<u16>,
    font: HFONT,
}

thread_local! {
    static TIP: RefCell<Option<Tip>> = const { RefCell::new(None) };
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if m == WM_PAINT {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut rc: RECT = zeroed();
        GetClientRect(h, &mut rc);
        let b = CreateSolidBrush(0x00FF_FFFF);
        FillRect(dc, &rc, b);
        DeleteObject(b);
        let b = CreateSolidBrush(0x0076_7676);
        FrameRect(dc, &rc, b);
        DeleteObject(b);
        TIP.with(|t| {
            if let Ok(t) = t.try_borrow() {
                if let Some(t) = t.as_ref() {
                    let old = SelectObject(dc, t.font);
                    SetBkMode(dc, TRANSPARENT as _);
                    SetTextColor(dc, 0x0050_5050);
                    let mut r = RECT {
                        left: rc.left + 6,
                        ..rc
                    };
                    DrawTextW(
                        dc,
                        t.text.as_ptr(),
                        -1,
                        &mut r,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    SelectObject(dc, old);
                }
            }
        });
        EndPaint(h, &ps);
        return 0;
    }
    DefWindowProcW(h, m, wp, lp)
}

pub fn init(font: HFONT) {
    unsafe {
        let class = wide("Tb_Tip");
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(proc_),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class.as_ptr(),
            null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if !h.is_null() {
            TIP.with(|t| {
                *t.borrow_mut() = Some(Tip {
                    hwnd: h,
                    text: Vec::new(),
                    font,
                })
            });
        }
    }
}

pub fn set_font(font: HFONT) {
    TIP.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.font = font;
        }
    });
}

/// Show `text` centered on screen x `cx`, its edge at `y` (above if `above`).
pub fn show(text: &str, cx: i32, y: i32, above: bool) {
    if text.is_empty() {
        hide();
        return;
    }
    TIP.with(|t| {
        let Ok(mut g) = t.try_borrow_mut() else {
            return;
        };
        let Some(t) = g.as_mut() else { return };
        t.text = wide(text);
        unsafe {
            let dc = GetDC(t.hwnd);
            let old = SelectObject(dc, t.font);
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            DrawTextW(
                dc,
                t.text.as_ptr(),
                -1,
                &mut r,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            ReleaseDC(t.hwnd, dc);
            let w = r.right + 14;
            let h = r.bottom + 8;
            // Keep it on the monitor it belongs to (monitors left of the primary are negative).
            let (ml, mr) = crate::multimon::at(cx, y)
                .map_or((0, GetSystemMetrics(SM_CXSCREEN)), |m| {
                    (m.rect.left, m.rect.right)
                });
            let x = (cx - w / 2).clamp(ml, (mr - w).max(ml));
            let top = if above { y - h - 4 } else { y + 4 };
            SetWindowPos(t.hwnd, HWND_TOPMOST, x, top, w, h, SWP_NOACTIVATE);
            common::anim::fade_in(t.hwnd, 120);
            ShowWindow(t.hwnd, SW_SHOWNOACTIVATE);
            windows_sys::Win32::Graphics::Gdi::InvalidateRect(t.hwnd, null(), 1);
        }
    });
}

pub fn hide() {
    TIP.with(|t| {
        if let Ok(g) = t.try_borrow() {
            if let Some(t) = g.as_ref() {
                unsafe { ShowWindow(t.hwnd, SW_HIDE) };
            }
        }
    });
}
