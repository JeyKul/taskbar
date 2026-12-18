//! Windows 7 thumbnail list: hovering a task button shows live previews (DWM
//! thumbnails) of its windows above the bar. Click = switch to that window, the x or a
//! middle click = close it. Leaves when the mouse leaves both the button and the list.

use crate::tasks;
use crate::theme::W7_FLAT;
use common::wide;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "TbThumbs";
const TIMER_LEAVE: usize = 1;
// DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY
const TNP: u32 = 0x1 | 0x4 | 0x8 | 0x10;

struct Cell {
    win: HWND,
    thumb: isize,
    title: String,
}

struct St {
    h: HWND,
    dpi: u32,
    cells: Vec<Cell>,
    /// Size of one preview area (all cells the same).
    tw: i32,
    th: i32,
    hot: Option<usize>,
    hot_close: bool,
    /// Task button in screen coordinates: the list stays while the mouse is here.
    anchor: RECT,
    active: HWND,
    font: HFONT,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl St {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }
    fn pad(&self) -> i32 {
        self.s(8)
    }
    fn title_h(&self) -> i32 {
        self.s(24)
    }
    fn cell_w(&self) -> i32 {
        self.tw + self.s(16)
    }
    fn cell_h(&self) -> i32 {
        self.title_h() + self.th + self.s(12)
    }
    fn cell_rect(&self, i: usize) -> RECT {
        let l = self.pad() + i as i32 * (self.cell_w() + self.s(4));
        RECT {
            left: l,
            top: self.pad(),
            right: l + self.cell_w(),
            bottom: self.pad() + self.cell_h(),
        }
    }
    fn close_rect(&self, i: usize) -> RECT {
        let c = self.cell_rect(i);
        let z = self.s(20);
        RECT {
            left: c.right - z - self.s(4),
            top: c.top + self.s(2),
            right: c.right - self.s(4),
            bottom: c.top + self.s(2) + z,
        }
    }
    /// Where the thumbnail goes inside cell `i`, keeping the window's aspect ratio.
    fn thumb_rect(&self, i: usize) -> RECT {
        let c = self.cell_rect(i);
        let area = RECT {
            left: c.left + self.s(8),
            top: c.top + self.title_h(),
            right: c.right - self.s(8),
            bottom: c.top + self.title_h() + self.th,
        };
        let mut sz = SIZE { cx: 0, cy: 0 };
        if self.cells[i].thumb != 0 {
            unsafe { DwmQueryThumbnailSourceSize(self.cells[i].thumb, &mut sz) };
        }
        if sz.cx <= 0 || sz.cy <= 0 {
            return area;
        }
        let (aw, ah) = (area.right - area.left, area.bottom - area.top);
        let k = (aw as f32 / sz.cx as f32)
            .min(ah as f32 / sz.cy as f32)
            .min(1.0);
        let (w, h) = ((sz.cx as f32 * k) as i32, (sz.cy as f32 * k) as i32);
        let l = area.left + (aw - w) / 2;
        let t = area.top + (ah - h) / 2;
        RECT {
            left: l,
            top: t,
            right: l + w,
            bottom: t + h,
        }
    }
    fn size(&self) -> (i32, i32) {
        let n = self.cells.len() as i32;
        (
            self.pad() * 2 + n * self.cell_w() + (n - 1).max(0) * self.s(4),
            self.pad() * 2 + self.cell_h(),
        )
    }
    fn hit(&self, x: i32, y: i32) -> Option<(usize, bool)> {
        let inside = |r: RECT| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        (0..self.cells.len())
            .find(|&i| inside(self.cell_rect(i)))
            .map(|i| (i, inside(self.close_rect(i))))
    }
    fn unregister(&mut self) {
        for c in self.cells.drain(..) {
            if c.thumb != 0 {
                unsafe { DwmUnregisterThumbnail(c.thumb) };
            }
        }
    }
    fn place_thumbs(&self) {
        for (i, c) in self.cells.iter().enumerate() {
            if c.thumb == 0 {
                continue;
            }
            let p = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: TNP,
                rcDestination: self.thumb_rect(i),
                opacity: 255,
                fVisible: 1,
                fSourceClientAreaOnly: 0,
                ..unsafe { zeroed() }
            };
            unsafe { DwmUpdateThumbnailProperties(c.thumb, &p) };
        }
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
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            wide("Window previews").as_ptr(),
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
        let mut ncm: NONCLIENTMETRICSW = zeroed();
        ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            ncm.cbSize,
            &mut ncm as *mut _ as _,
            0,
        );
        let mut lf = ncm.lfMessageFont;
        lf.lfHeight = -(12 * dpi as i32 / 96);
        lf.lfQuality = CLEARTYPE_QUALITY as u8;
        let font = CreateFontIndirectW(&lf);
        ST.with(|c| {
            *c.borrow_mut() = Some(St {
                h,
                dpi,
                cells: Vec::new(),
                tw: 0,
                th: 0,
                hot: None,
                hot_close: false,
                anchor: zeroed(),
                active: null_mut(),
                font,
            })
        });
        true
    }
}

pub fn visible() -> bool {
    with(|s| unsafe { IsWindowVisible(s.h) != 0 }).unwrap_or(false)
}

pub fn hide() {
    with(|s| {
        unsafe {
            KillTimer(s.h, TIMER_LEAVE);
            ShowWindow(s.h, SW_HIDE);
        }
        s.unregister();
    });
}

/// Shows previews of `windows` for the button `anchor` (screen coordinates).
/// `above`: the bar is at the bottom of the screen.
pub fn show(windows: &[HWND], anchor: RECT, above: bool, active: HWND, dpi: u32) {
    if windows.is_empty() {
        hide();
        return;
    }
    if ST.with(|c| c.borrow().is_none()) && !create(dpi) {
        return;
    }
    // Work area of the bar's monitor: the list must fit on it.
    let mon = unsafe {
        let m = windows_sys::Win32::Graphics::Gdi::MonitorFromPoint(
            POINT {
                x: anchor.left,
                y: anchor.top,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(m, &mut mi);
        mi.rcMonitor
    };
    let Some((h, w, ht)) = with(|s| {
        s.unregister();
        s.dpi = dpi;
        s.anchor = anchor;
        s.active = active;
        s.hot = None;
        s.hot_close = false;
        // Previews up to 200 x 120; smaller when many windows would not fit.
        let n = windows.len() as i32;
        let avail = (mon.right - mon.left) - s.s(40);
        let per = (avail - s.pad() * 2) / n - s.s(20);
        s.tw = per.clamp(s.s(80), s.s(200));
        s.th = s.tw * 3 / 5;
        for &win in windows {
            let mut thumb = 0isize;
            if unsafe { DwmRegisterThumbnail(s.h, win, &mut thumb) } != 0 {
                thumb = 0;
            }
            s.cells.push(Cell {
                win,
                thumb,
                title: tasks::title(win),
            });
        }
        let (w, ht) = s.size();
        (s.h, w.min(avail), ht)
    }) else {
        return;
    };
    let gap = dpi as i32 * 6 / 96;
    let mut x = (anchor.left + anchor.right) / 2 - w / 2;
    x = x.clamp(mon.left + gap, (mon.right - w - gap).max(mon.left));
    let y = if above {
        anchor.top - ht - gap
    } else {
        anchor.bottom + gap
    };
    unsafe {
        common::anim::fade_in(h, 130);
        SetWindowPos(
            h,
            HWND_TOPMOST,
            x,
            y,
            w,
            ht,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        InvalidateRect(h, null(), 0);
        SetTimer(h, TIMER_LEAVE, 100, None);
    }
    with(|s| s.place_thumbs());
}

fn paint(h: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut rc: RECT = zeroed();
        GetClientRect(h, &mut rc);
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, rc.right, rc.bottom);
        let ob = SelectObject(mem, bmp);
        let t = &W7_FLAT;
        let fill = |r: &RECT, c: u32| {
            let b = CreateSolidBrush(c);
            FillRect(mem, r, b);
            DeleteObject(b);
        };
        fill(&rc, t.bg);
        with(|s| {
            SetBkMode(mem, TRANSPARENT as i32);
            let of = SelectObject(mem, s.font);
            for (i, c) in s.cells.iter().enumerate() {
                let r = s.cell_rect(i);
                let hot = s.hot == Some(i);
                if hot || c.win == s.active {
                    fill(&r, if hot { t.hover } else { t.running });
                    let pen = CreatePen(PS_SOLID, 1, if hot { t.border } else { t.running_border });
                    let op = SelectObject(mem, pen);
                    let obr = SelectObject(mem, GetStockObject(NULL_BRUSH));
                    Rectangle(mem, r.left, r.top, r.right, r.bottom);
                    SelectObject(mem, obr);
                    SelectObject(mem, op);
                    DeleteObject(pen);
                }
                // Title row: small icon + title.
                let isz = s.s(16);
                let ic = tasks::plain_icon(c.win);
                let iy = r.top + (s.title_h() - isz) / 2 + s.s(2);
                if !ic.is_null() {
                    DrawIconEx(
                        mem,
                        r.left + s.s(8),
                        iy,
                        ic,
                        isz,
                        isz,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                }
                let right = if hot {
                    s.close_rect(i).left - s.s(2)
                } else {
                    r.right - s.s(8)
                };
                let mut tr = RECT {
                    left: r.left + s.s(30),
                    top: r.top + s.s(2),
                    right,
                    bottom: r.top + s.title_h() + s.s(2),
                };
                let w: Vec<u16> = c.title.encode_utf16().collect();
                SetTextColor(mem, t.text);
                DrawTextW(
                    mem,
                    if w.is_empty() {
                        [0u16].as_ptr()
                    } else {
                        w.as_ptr()
                    },
                    w.len() as i32,
                    &mut tr,
                    DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                if c.thumb == 0 {
                    // No preview (minimized without a snapshot): the big icon instead.
                    let a = s.thumb_rect(i);
                    let z = s.s(32);
                    if !ic.is_null() {
                        DrawIconEx(
                            mem,
                            (a.left + a.right - z) / 2,
                            (a.top + a.bottom - z) / 2,
                            ic,
                            z,
                            z,
                            0,
                            null_mut(),
                            DI_NORMAL,
                        );
                    }
                }
                if hot {
                    let cr = s.close_rect(i);
                    if s.hot_close {
                        fill(&cr, 0x0023_11C4); // red (BGR)
                    }
                    let pen = CreatePen(PS_SOLID, s.s(1).max(1), t.text);
                    let op = SelectObject(mem, pen);
                    let k = s.s(5);
                    let (cx, cy) = ((cr.left + cr.right) / 2, (cr.top + cr.bottom) / 2);
                    MoveToEx(mem, cx - k, cy - k, null_mut());
                    LineTo(mem, cx + k + 1, cy + k + 1);
                    MoveToEx(mem, cx + k, cy - k, null_mut());
                    LineTo(mem, cx - k - 1, cy + k + 1);
                    SelectObject(mem, op);
                    DeleteObject(pen);
                }
            }
            SelectObject(mem, of);
        });
        BitBlt(dc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, ob);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(h, &ps);
    }
}

fn switch_to(w: HWND) {
    unsafe {
        if IsIconic(w) != 0 {
            ShowWindow(w, SW_RESTORE);
        }
        SetForegroundWindow(w);
    }
}

fn lo(l: LPARAM) -> i32 {
    (l & 0xffff) as u16 as i16 as i32
}
fn hi(l: LPARAM) -> i32 {
    ((l >> 16) & 0xffff) as u16 as i16 as i32
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_PAINT => {
            paint(h);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_MOUSEMOVE => {
            let n = with(|s| s.hit(lo(lp), hi(lp)));
            let changed = with(|s| {
                let (hot, close) = match n.flatten() {
                    Some((i, c)) => (Some(i), c),
                    None => (None, false),
                };
                let c = hot != s.hot || close != s.hot_close;
                s.hot = hot;
                s.hot_close = close;
                c
            });
            if changed == Some(true) {
                InvalidateRect(h, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let Some(Some((i, close))) = with(|s| s.hit(lo(lp), hi(lp))) else {
                return 0;
            };
            let Some(win) = with(|s| s.cells.get(i).map(|c| c.win)).flatten() else {
                return 0;
            };
            if close || m == WM_MBUTTONUP {
                PostMessageW(win, WM_CLOSE, 0, 0);
                // Drop that preview; hide when it was the last.
                let rest: Option<Vec<HWND>> = with(|s| {
                    s.cells
                        .iter()
                        .map(|c| c.win)
                        .filter(|&w| w != win)
                        .collect()
                });
                let args = with(|s| (s.anchor, s.active, s.dpi));
                if let (Some(rest), Some((a, act, dpi))) = (rest, args) {
                    let above = below_middle(a);
                    show(&rest, a, above, act, dpi);
                }
            } else {
                hide();
                switch_to(win);
            }
            return 0;
        }
        WM_TIMER if wp == TIMER_LEAVE => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let mut wr: RECT = zeroed();
            GetWindowRect(h, &mut wr);
            let inside =
                |r: &RECT| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
            // The gap between button and list counts as inside.
            let keep = with(|s| {
                let a = s.anchor;
                let bridge = RECT {
                    left: a.left.min(wr.left),
                    top: a.top.min(wr.bottom),
                    right: a.right.max(wr.right),
                    bottom: a.bottom.max(wr.top),
                };
                inside(&wr) || inside(&a) || (inside(&bridge) && pt.x >= a.left && pt.x < a.right)
            });
            if keep != Some(true) {
                hide();
            } else {
                // Windows closed meanwhile.
                let gone = with(|s| s.cells.iter().any(|c| IsWindow(c.win) == 0));
                if gone == Some(true) {
                    let rest: Option<Vec<HWND>> = with(|s| {
                        s.cells
                            .iter()
                            .map(|c| c.win)
                            .filter(|&w| IsWindow(w) != 0)
                            .collect()
                    });
                    let args = with(|s| (s.anchor, s.active, s.dpi));
                    if let (Some(rest), Some((a, act, dpi))) = (rest, args) {
                        show(&rest, a, below_middle(a), act, dpi);
                    }
                }
            }
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

/// Anchor in the lower half of its monitor: the list opens upwards.
fn below_middle(a: RECT) -> bool {
    match crate::multimon::at(a.left, a.top) {
        Some(m) => a.top > (m.rect.top + m.rect.bottom) / 2,
        None => a.top > unsafe { GetSystemMetrics(SM_CYSCREEN) } / 2,
    }
}
