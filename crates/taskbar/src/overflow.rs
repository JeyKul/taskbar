//! "Show hidden icons" popup (Windows 7 notification area overflow): a small grid of
//! the tray icons the user hid. Click = the app gets the click; right-click = its menu;
//! drag an icon onto the taskbar = show it there again.

use crate::bar;
use crate::theme::W7_FLAT;
use common::wide;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "TbTrayOverflow";

struct St {
    h: HWND,
    dpi: u32,
    items: Vec<(usize, HICON, String)>,
    hot: Option<usize>,
    /// (cell, start point, moved)
    drag: Option<(usize, POINT, bool)>,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

const COLS: usize = 4;

impl St {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }
    fn cell(&self) -> i32 {
        self.s(32)
    }
    fn cell_rect(&self, k: usize) -> RECT {
        let (c, pad) = (self.cell(), self.s(6));
        let x = pad + (k % COLS) as i32 * c;
        let y = pad + (k / COLS) as i32 * c;
        RECT {
            left: x,
            top: y,
            right: x + c,
            bottom: y + c,
        }
    }
    fn size(&self) -> (i32, i32) {
        let n = self.items.len().max(1);
        let cols = n.min(COLS) as i32;
        let rows = n.div_ceil(COLS) as i32;
        (
            cols * self.cell() + 2 * self.s(6),
            rows * self.cell() + 2 * self.s(6),
        )
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.items.len()).find(|&k| {
            let r = self.cell_rect(k);
            x >= r.left && x < r.right && y >= r.top && y < r.bottom
        })
    }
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
            wide("Hidden icons").as_ptr(),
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
        if h.is_null() {
            return false;
        }
        let corner: u32 = 2;
        DwmSetWindowAttribute(h, 33, &corner as *const _ as _, 4);
        ST.with(|c| {
            *c.borrow_mut() = Some(St {
                h,
                dpi,
                items: Vec::new(),
                hot: None,
                drag: None,
            })
        });
        true
    }
}

pub fn hide() {
    if let Some(h) = with(|s| s.h) {
        unsafe { ShowWindow(h, SW_HIDE) };
    }
}

/// Chevron click. `chev`: chevron in screen coordinates; `bottom`: bar at the bottom.
pub fn toggle(chev: RECT, bottom: bool, dpi: u32) {
    if ST.with(|c| c.borrow().is_none()) && !create(dpi) {
        return;
    }
    if with(|s| unsafe { IsWindowVisible(s.h) != 0 }) == Some(true) {
        hide();
        return;
    }
    let items = bar::overflow_items();
    if items.is_empty() {
        return;
    }
    let Some((h, w, ht)) = with(|s| {
        s.dpi = dpi;
        s.items = items;
        s.hot = None;
        s.drag = None;
        let (w, ht) = s.size();
        (s.h, w, ht)
    }) else {
        return;
    };
    let gap = dpi as i32 * 8 / 96;
    let x = (chev.left + chev.right) / 2 - w / 2;
    let y = if bottom {
        chev.top - ht - gap
    } else {
        chev.bottom + gap
    };
    unsafe {
        common::anim::fade_in(h, 120);
        SetWindowPos(h, HWND_TOPMOST, x, y, w, ht, SWP_SHOWWINDOW);
        SetForegroundWindow(h);
    }
}

fn refresh_or_hide() {
    let items = bar::overflow_items();
    if items.is_empty() {
        hide();
        return;
    }
    if let Some((h, w, ht)) = with(|s| {
        s.items = items;
        let (w, ht) = s.size();
        (s.h, w, ht)
    }) {
        unsafe {
            SetWindowPos(
                h,
                null_mut(),
                0,
                0,
                w,
                ht,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            InvalidateRect(h, null(), 0);
        }
    }
}

fn fill(dc: HDC, r: &RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let xy = || {
        (
            (lp & 0xFFFF) as i16 as i32,
            ((lp >> 16) & 0xFFFF) as i16 as i32,
        )
    };
    let t = &W7_FLAT;
    match m {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(h, &mut rc);
            with(|s| {
                fill(dc, &rc, t.bg);
                let ic = s.s(t.tray_icon);
                for (k, (_, icon, _)) in s.items.iter().enumerate() {
                    let r = s.cell_rect(k);
                    if s.hot == Some(k) {
                        let p = s.s(2);
                        fill(
                            dc,
                            &RECT {
                                left: r.left + p,
                                top: r.top + p,
                                right: r.right - p,
                                bottom: r.bottom - p,
                            },
                            t.hover,
                        );
                    }
                    DrawIconEx(
                        dc,
                        r.left + (r.right - r.left - ic) / 2,
                        r.top + (r.bottom - r.top - ic) / 2,
                        *icon,
                        ic,
                        ic,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                }
            });
            EndPaint(h, &ps);
            return 0;
        }
        WM_ACTIVATE if (wp & 0xFFFF) == 0 => {
            hide();
            return 0;
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy();
            with(|s| {
                let hot = s.hit(x, y);
                if hot != s.hot {
                    s.hot = hot;
                    InvalidateRect(h, null(), 0);
                }
                let th = s.s(4);
                if let Some(d) = &mut s.drag {
                    if (x - d.1.x).abs() > th || (y - d.1.y).abs() > th {
                        d.2 = true;
                        SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL));
                    }
                }
            });
            return 0;
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy();
            if with(|s| {
                s.drag = s.hit(x, y).map(|k| (k, POINT { x, y }, false));
                s.drag.is_some()
            }) == Some(true)
            {
                SetCapture(h);
            }
            return 0;
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            let Some(Some(((k, _, moved), i))) = with(|s| {
                let d = s.drag.take()?;
                Some((d, s.items.get(d.0)?.0))
            }) else {
                return 0;
            };
            let _ = k;
            if moved {
                // Dropped on the bar: show it there again.
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                if GetAncestor(WindowFromPoint(pt), GA_ROOT) == bar::hwnd() {
                    bar::unhide(i);
                    refresh_or_hide();
                }
            } else {
                hide();
                bar::tray_click(i, WM_LBUTTONDOWN);
                bar::tray_click(i, WM_LBUTTONUP);
            }
            return 0;
        }
        WM_RBUTTONUP => {
            let (x, y) = xy();
            if let Some(Some(i)) = with(|s| s.hit(x, y).and_then(|k| s.items.get(k)).map(|it| it.0))
            {
                hide();
                bar::tray_click(i, WM_RBUTTONDOWN);
                bar::tray_click(i, WM_RBUTTONUP);
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}
