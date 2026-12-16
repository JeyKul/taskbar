//! tb-settings: every setting in one window, laid out like Windows 10/11 Settings.
//! Left: search and categories. Home: PC summary card plus category tiles.
//! Category or search: one list mixing Settings pages, Control Panel applets and tools.
//! (Pages still open the Windows page/applet; native in-app pages come later.)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod items;
mod tbopts;
mod specs;

use common::wide;
use items::{Item, Kind, ITEMS, LOOKS};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Controls::{
    ImageList_Create, ImageList_ReplaceIcon, InitCommonControlsEx, SetWindowTheme, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES, ILC_COLOR32,
    INITCOMMONCONTROLSEX, LVCOLUMNW, NMHDR, NMLVDISPINFOW,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_LIST: i32 = 11;
const ID_SEARCH: i32 = 12;
const EN_CHANGE: u32 = 0x300;
const EM_SETCUEBANNER: u32 = 0x1501;
const LVM_SETIMAGELIST: u32 = 0x1003;
const LVM_GETNEXTITEM: u32 = 0x100C;
const LVM_SETITEMCOUNT: u32 = 0x102F;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_SETBKCOLOR: u32 = 0x1001;
const LVM_SETTEXTBKCOLOR: u32 = 0x1026;
const LVN_GETDISPINFOW: i32 = -177;
const LVN_ITEMACTIVATE: i32 = -114;
const LVS_REPORT: u32 = 1;
const LVS_SINGLESEL: u32 = 4;
const LVS_SHOWSELALWAYS: u32 = 8;
const LVS_OWNERDATA: u32 = 0x1000;
const LVIF_TEXT: u32 = 1;
const LVIF_IMAGE: u32 = 2;
const LVNI_SELECTED: isize = 2;
const WM_MOUSELEAVE: u32 = 0x2A3;

const fn rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}
const BG: u32 = rgb(0xF3F3F3);
const CARD: u32 = rgb(0xFFFFFF);
const CARD_HOT: u32 = rgb(0xF9F9F9);
const BORDER: u32 = rgb(0xE5E5E5);
const NAV_HOT: u32 = rgb(0xEAEAEA);
const NAV_SEL: u32 = rgb(0xE5E5E5);
const ACCENT: u32 = rgb(0x0067C0);
const TEXT: u32 = rgb(0x1A1A1A);
const TEXT2: u32 = rgb(0x5F5F5F);

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    None,
    Nav(usize), // 0 = Home, n = LOOKS[n-1]
    Tile(usize),
    Copy,
    Rename,
}

struct Fonts {
    body: HFONT,
    small: HFONT,
    sub: HFONT,
    head: HFONT,
    title: HFONT,
    glyph: HFONT,
    glyph_big: HFONT,
}

struct App {
    h: HWND,
    list: HWND,
    search: HWND,
    f: Fonts,
    dpi: u32,
    page: usize, // 0 = Home, n = LOOKS[n-1]
    view: Vec<usize>,
    hot: Hit,
    tracking: bool,
    scroll: i32,
    specs: specs::Specs,
    white: HBRUSH,
}

static mut APP: Option<App> = None;
static mut READY: bool = false;

#[allow(static_mut_refs)]
fn app() -> &'static mut App {
    unsafe { APP.as_mut().unwrap() }
}

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: rr, bottom: b }
}
fn inside(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn font(dpi: u32, px: i32, weight: i32, face: &str) -> HFONT {
    let f = wide(face);
    unsafe { CreateFontW(-(px * dpi as i32 / 96), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr()) }
}

fn fonts(dpi: u32) -> Fonts {
    let ui = "Segoe UI Variable Text";
    Fonts {
        body: font(dpi, 14, 400, ui),
        small: font(dpi, 12, 400, ui),
        sub: font(dpi, 14, 600, ui),
        head: font(dpi, 20, 600, "Segoe UI Variable Display"),
        title: font(dpi, 28, 600, "Segoe UI Variable Display"),
        glyph: font(dpi, 16, 400, "Segoe Fluent Icons"),
        glyph_big: font(dpi, 24, 400, "Segoe Fluent Icons"),
    }
}

impl App {
    fn s(&self, v: i32) -> i32 {
        v * self.dpi as i32 / 96
    }
    fn client(&self) -> (i32, i32) {
        let mut rc: RECT = unsafe { zeroed() };
        unsafe { GetClientRect(self.h, &mut rc) };
        (rc.right, rc.bottom)
    }
    fn nav_w(&self) -> i32 {
        self.s(290)
    }
    fn searching(&self) -> bool {
        !get_text(self.search).trim().is_empty()
    }
    fn home(&self) -> bool {
        self.page == 0 && !self.searching()
    }
    fn search_rect(&self) -> RECT {
        r(self.s(16), self.s(56), self.nav_w() - self.s(16), self.s(90))
    }
    fn nav_rect(&self, i: usize) -> RECT {
        let y = self.s(106) + i as i32 * self.s(38);
        r(self.s(8), y, self.nav_w() - self.s(8), y + self.s(36))
    }
    fn content_x(&self) -> (i32, i32) {
        let (cw, _) = self.client();
        (self.nav_w() + self.s(16), (cw - self.s(32)).max(self.nav_w() + self.s(200)))
    }
    fn body_top(&self) -> i32 {
        self.s(76)
    }
    fn card(&self) -> RECT {
        let (x0, x1) = self.content_x();
        let y = self.body_top() - self.scroll;
        r(x0, y, x1, y + self.s(96) + 4 * self.s(48) + self.s(12))
    }
    fn btn(&self, which: Hit) -> RECT {
        let c = self.card();
        let (w, h) = (self.s(128), self.s(32));
        let top = c.top + self.s(28);
        match which {
            Hit::Copy => r(c.right - self.s(20) - w, top, c.right - self.s(20), top + h),
            _ => r(c.right - self.s(28) - 2 * w, top, c.right - self.s(28) - w, top + h),
        }
    }
    fn tiles_top(&self) -> i32 {
        self.card().bottom + self.s(56)
    }
    fn cols(&self) -> i32 {
        let (x0, x1) = self.content_x();
        ((x1 - x0 + self.s(8)) / (self.s(300) + self.s(8))).clamp(1, 4)
    }
    fn tile(&self, i: usize) -> RECT {
        let (x0, x1) = self.content_x();
        let cols = self.cols();
        let gap = self.s(8);
        let w = (x1 - x0 - gap * (cols - 1)) / cols;
        let h = self.s(76);
        let (c, row) = (i as i32 % cols, i as i32 / cols);
        let x = x0 + c * (w + gap);
        let y = self.tiles_top() + row * (h + gap);
        r(x, y, x + w, y + h)
    }
    fn content_h(&self) -> i32 {
        self.tile(LOOKS.len() - 1).bottom + self.scroll + self.s(24)
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        for i in 0..=LOOKS.len() {
            if inside(&self.nav_rect(i), x, y) {
                return Hit::Nav(i);
            }
        }
        if !self.home() || x < self.nav_w() {
            return Hit::None;
        }
        if inside(&self.btn(Hit::Copy), x, y) {
            return Hit::Copy;
        }
        if inside(&self.btn(Hit::Rename), x, y) {
            return Hit::Rename;
        }
        for i in 0..LOOKS.len() {
            if inside(&self.tile(i), x, y) {
                return Hit::Tile(i);
            }
        }
        Hit::None
    }

    fn layout(&mut self) {
        let (_, ch) = self.client();
        let (x0, x1) = self.content_x();
        let sr = self.search_rect();
        unsafe {
            MoveWindow(self.search, sr.left + self.s(12), sr.top + self.s(8), sr.right - sr.left - self.s(44), sr.bottom - sr.top - self.s(14), 1);
            MoveWindow(self.list, x0, self.body_top(), x1 - x0, ch - self.body_top() - self.s(16), 1);
            ShowWindow(self.list, if self.home() { SW_HIDE } else { SW_SHOW });
        }
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let (_, ch) = self.client();
        let max = (self.content_h() - ch).max(0);
        self.scroll = self.scroll.clamp(0, max);
    }

    fn set_page(&mut self, p: usize) {
        self.page = p;
        if p != 0 || self.searching() {
            unsafe { SetWindowTextW(self.search, wide("").as_ptr()) };
        }
        self.scroll = 0;
        self.filter();
    }

    fn filter(&mut self) {
        let q = get_text(self.search).to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let cat = if self.page == 0 { None } else { Some(LOOKS[self.page - 1].cat) };
        self.view = (0..ITEMS.len())
            .filter(|&i| {
                let it = &ITEMS[i];
                if words.is_empty() {
                    return cat.is_some_and(|c| it.cat == c);
                }
                words.iter().all(|w| {
                    it.name.to_lowercase().contains(w) || it.words.contains(w) || it.target.to_lowercase().contains(w) || it.cat.to_lowercase().contains(w)
                })
            })
            .collect();
        self.view.sort_by_key(|&i| ITEMS[i].name.to_lowercase());
        unsafe {
            SendMessageW(self.list, LVM_SETITEMCOUNT, self.view.len(), 0);
            InvalidateRect(self.list, null(), 1);
        }
        self.layout();
        unsafe { InvalidateRect(self.h, null(), 0) };
    }

    fn copy_specs(&self) {
        let t: Vec<u16> = self.specs.text().encode_utf16().chain(Some(0)).collect();
        unsafe {
            if OpenClipboard(self.h) == 0 {
                return;
            }
            EmptyClipboard();
            let g = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2);
            if !g.is_null() {
                let p = GlobalLock(g) as *mut u16;
                std::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len());
                GlobalUnlock(g);
                SetClipboardData(13 /* CF_UNICODETEXT */, g as _);
            }
            CloseClipboard();
        }
    }

    fn click(&mut self, h: Hit) {
        match h {
            Hit::Nav(i) => self.set_page(i),
            Hit::Tile(i) => self.set_page(i + 1),
            Hit::Copy => self.copy_specs(),
            Hit::Rename => launch(self.h, &Item { cat: "", name: "Rename this PC", kind: Kind::Console, target: "SystemPropertiesComputerName.exe", words: "" }),
            Hit::None => {}
        }
    }

    // ---- painting ----
    fn paint(&self, dc: HDC, cw: i32, ch: i32) {
        fill(dc, r(0, 0, cw, ch), BG);
        unsafe { SetBkMode(dc, TRANSPARENT as _) };
        let f = &self.f;
        let one = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;

        // Nav: title, search box, entries.
        text(dc, f.glyph, ACCENT, "\u{E713}", r(self.s(20), self.s(14), self.s(48), self.s(42)), one);
        text(dc, f.sub, TEXT, "Settings", r(self.s(50), self.s(14), self.nav_w(), self.s(42)), one);
        let sr = self.search_rect();
        round(dc, sr, self.s(4), CARD, BORDER);
        fill(dc, r(sr.left + self.s(1), sr.bottom - self.s(2), sr.right - self.s(1), sr.bottom - self.s(1)), if unsafe { GetFocus() } == self.search { ACCENT } else { rgb(0x868686) });
        text(dc, f.glyph, TEXT2, "\u{E721}", r(sr.right - self.s(30), sr.top, sr.right - self.s(8), sr.bottom), one);
        for i in 0..=LOOKS.len() {
            let rc = self.nav_rect(i);
            let sel = i == self.page && !self.searching();
            if sel || self.hot == Hit::Nav(i) {
                round(dc, rc, self.s(4), if sel { NAV_SEL } else { NAV_HOT }, if sel { NAV_SEL } else { NAV_HOT });
            }
            if sel {
                let m = (rc.top + rc.bottom) / 2;
                round(dc, r(rc.left, m - self.s(8), rc.left + self.s(3), m + self.s(8)), self.s(1), ACCENT, ACCENT);
            }
            let (g, label) = if i == 0 { ('\u{E80F}', "Home") } else { (LOOKS[i - 1].glyph, LOOKS[i - 1].label) };
            text(dc, f.glyph, TEXT, &g.to_string(), r(rc.left + self.s(14), rc.top, rc.left + self.s(40), rc.bottom), one);
            text(dc, f.body, TEXT, label, r(rc.left + self.s(48), rc.top, rc.right, rc.bottom), one);
        }

        // Content title.
        let (x0, x1) = self.content_x();
        let title = if self.searching() {
            format!("Results for \u{201C}{}\u{201D}", get_text(self.search).trim())
        } else if self.page == 0 {
            "Home".to_string()
        } else {
            LOOKS[self.page - 1].label.to_string()
        };
        if !self.home() {
            text(dc, f.title, TEXT, &title, r(x0, self.s(16), x1, self.s(64)), one);
            return;
        }

        unsafe { IntersectClipRect(dc, self.nav_w(), 0, cw, ch) };
        let tt = self.s(16) - self.scroll;
        text(dc, f.title, TEXT, &title, r(x0, tt, x1, tt + self.s(48)), one);

        // PC card.
        let c = self.card();
        round(dc, c, self.s(8), CARD, BORDER);
        text(dc, f.glyph_big, ACCENT, "\u{E7F8}", r(c.left + self.s(20), c.top + self.s(20), c.left + self.s(64), c.top + self.s(64)), one | DT_CENTER);
        let tx = c.left + self.s(76);
        let bl = self.btn(Hit::Rename).left - self.s(8);
        text(dc, f.head, TEXT, &self.specs.name, r(tx, c.top + self.s(18), bl, c.top + self.s(46)), one);
        let line2 = [self.specs.model.as_str(), self.specs.os.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("  \u{00B7}  ");
        text(dc, f.small, TEXT2, &line2, r(tx, c.top + self.s(46), bl, c.top + self.s(66)), one);
        for (b, label) in [(Hit::Rename, "Rename this PC"), (Hit::Copy, "Copy specs")] {
            let rc = self.btn(b);
            round(dc, rc, self.s(4), if self.hot == b { CARD_HOT } else { rgb(0xFBFBFB) }, BORDER);
            text(dc, f.body, TEXT, label, rc, one | DT_CENTER);
        }
        fill(dc, r(c.left + self.s(20), c.top + self.s(90), c.right - self.s(20), c.top + self.s(91)), BORDER);
        let colw = (c.right - c.left - self.s(40)) / 2;
        for (k, (label, val)) in self.specs.rows().iter().enumerate() {
            let (col, row) = ((k % 2) as i32, (k / 2) as i32);
            let x = c.left + self.s(20) + col * colw;
            let y = c.top + self.s(100) + row * self.s(48);
            text(dc, f.small, TEXT2, label, r(x, y, x + colw - self.s(16), y + self.s(18)), one);
            text(dc, f.body, TEXT, val, r(x, y + self.s(18), x + colw - self.s(16), y + self.s(40)), one);
        }

        // Category tiles.
        let ht = self.tiles_top() - self.s(36);
        text(dc, f.sub, TEXT, "All settings", r(x0, ht, x1, ht + self.s(28)), one);
        for (i, l) in LOOKS.iter().enumerate() {
            let rc = self.tile(i);
            round(dc, rc, self.s(8), if self.hot == Hit::Tile(i) { CARD_HOT } else { CARD }, BORDER);
            text(dc, f.glyph_big, ACCENT, &l.glyph.to_string(), r(rc.left + self.s(16), rc.top, rc.left + self.s(56), rc.bottom), one | DT_CENTER);
            let lx = rc.left + self.s(68);
            text(dc, f.sub, TEXT, l.label, r(lx, rc.top + self.s(14), rc.right - self.s(48), rc.top + self.s(36)), one);
            text(dc, f.small, TEXT2, l.sub, r(lx, rc.top + self.s(36), rc.right - self.s(12), rc.top + self.s(56)), one);
            text(dc, f.small, TEXT2, &items::count(l.cat).to_string(), r(rc.right - self.s(48), rc.top + self.s(14), rc.right - self.s(28), rc.top + self.s(36)), one | DT_RIGHT);
            text(dc, f.glyph, TEXT2, "\u{E76C}", r(rc.right - self.s(28), rc.top, rc.right - self.s(8), rc.bottom), one);
        }
    }
}

fn get_text(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) } as usize;
    let mut b = vec![0u16; n + 1];
    unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n])
}

fn fill(dc: HDC, rc: RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &rc, b);
        DeleteObject(b);
    }
}
fn round(dc: HDC, rc: RECT, rad: i32, f: u32, l: u32) {
    unsafe {
        let b = CreateSolidBrush(f);
        let p = CreatePen(PS_SOLID, 1, l);
        let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
        RoundRect(dc, rc.left, rc.top, rc.right, rc.bottom, rad * 2, rad * 2);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        DeleteObject(b);
        DeleteObject(p);
    }
}
fn text(dc: HDC, font: HFONT, c: u32, s: &str, mut rc: RECT, f: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        SetTextColor(dc, c);
        DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, f);
        SelectObject(dc, o);
    }
}

fn kind_label(k: Kind) -> &'static str {
    match k {
        Kind::Modern => "Settings",
        Kind::Classic => "Control Panel",
        Kind::Console => "Tool",
    }
}

/// Our own switch: open folders in tb-files instead of Windows Explorer.
fn toggle_files_default(h: HWND) {
    let on = !common::assoc::is_default();
    let ok = common::shell::sibling("tb-files.exe").is_some_and(|f| common::assoc::set_default(on, &f));
    let msg = match (ok, on) {
        (false, _) => "Could not change the default folder handler (tb-files.exe missing?).",
        (true, true) => "Folders, drives and \"File Explorer\" now open in Files.\n\nRun this item again to go back to Windows Explorer.",
        (true, false) => "Folders open in Windows Explorer again.",
    };
    let (m, t) = (wide(msg), wide("Default file manager"));
    unsafe { MessageBoxW(h, m.as_ptr(), t.as_ptr(), if ok { MB_ICONINFORMATION } else { MB_ICONERROR }) };
}

fn launch(h: HWND, it: &Item) {
    if it.target == "tb:taskbar" {
        if let Ok(me) = std::env::current_exe() {
            common::shell::exec(&me.to_string_lossy(), "--taskbar", None, None);
        }
        return;
    }
    if it.target == "tb:files-default" {
        toggle_files_default(h);
        return;
    }
    let (file, args) = match it.kind {
        Kind::Modern => (it.target.to_string(), String::new()),
        Kind::Classic => ("control.exe".to_string(), it.target.to_string()),
        Kind::Console => match it.target.split_once(' ') {
            Some((f, a)) => (f.to_string(), a.to_string()),
            None => (it.target.to_string(), String::new()),
        },
    };
    if !common::shell::exec(&file, &args, Some("open"), None) {
        let msg = wide(&format!("Could not open \"{}\" ({} {}).", it.name, file, args));
        let t = wide("Settings");
        unsafe { MessageBoxW(h, msg.as_ptr(), t.as_ptr(), MB_ICONERROR) };
    }
}

fn open_selected(a: &App) {
    let row = unsafe { SendMessageW(a.list, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED) };
    if let Some(&i) = a.view.get(row as usize) {
        launch(a.h, &ITEMS[i]);
    }
}

#[allow(static_mut_refs)]
unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !READY {
        return DefWindowProcW(h, msg, wp, lp);
    }
    let a = app();
    let xy = || ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
    match msg {
        WM_SIZE => {
            a.layout();
            InvalidateRect(h, null(), 0);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let (cw, ch) = a.client();
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, cw.max(1), ch.max(1));
            let ob = SelectObject(mem, bmp);
            a.paint(mem, cw, ch);
            BitBlt(dc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
            SelectObject(mem, ob);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(h, &ps);
            0
        }
        WM_MOUSEMOVE => {
            if !a.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                a.tracking = TrackMouseEvent(&mut t) != 0;
            }
            let (x, y) = xy();
            let hot = a.hit(x, y);
            if hot != a.hot {
                a.hot = hot;
                SetCursor(LoadCursorW(null_mut(), if hot == Hit::None { IDC_ARROW } else { IDC_HAND }));
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT && a.hot != Hit::None => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            1
        }
        WM_MOUSELEAVE => {
            a.tracking = false;
            a.hot = Hit::None;
            InvalidateRect(h, null(), 0);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy();
            let hit = a.hit(x, y);
            a.click(hit);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy();
            if inside(&a.search_rect(), x, y) {
                SetFocus(a.search);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            ScreenToClient(h, &mut pt);
            if a.home() && pt.x >= a.nav_w() {
                let d = ((wp >> 16) & 0xFFFF) as i16 as i32;
                a.scroll -= d * a.s(48) / 120;
                a.clamp_scroll();
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_COMMAND => {
            let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            if id == ID_SEARCH && code == EN_CHANGE {
                a.filter();
            } else if id == ID_SEARCH && (code == 0x100 || code == 0x200) {
                InvalidateRect(h, null(), 0); // focus line under the search box
            } else if id == 1 {
                open_selected(a);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            SetTextColor(wp as HDC, TEXT);
            SetBkColor(wp as HDC, CARD);
            a.white as LRESULT
        }
        WM_NOTIFY => {
            let nm = &*(lp as *const NMHDR);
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
                                let label = LOOKS.iter().find(|l| l.cat == it.cat).map_or(it.cat, |l| l.label);
                                let t = match di.item.iSubItem {
                                    0 => it.name,
                                    1 => kind_label(it.kind),
                                    2 => label,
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
                        open_selected(a);
                        return 0;
                    }
                    _ => {}
                }
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        WM_SETFOCUS => {
            SetFocus(a.search);
            0
        }
        WM_DPICHANGED => {
            a.dpi = ((wp >> 16) & 0xFFFF) as u32;
            a.f = fonts(a.dpi);
            for c in [a.list, a.search] {
                SendMessageW(c, WM_SETFONT, a.f.body as usize, 1);
            }
            let rc = &*(lp as *const RECT);
            SetWindowPos(h, null_mut(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

fn main() {
    if std::env::args().any(|a| a == "--taskbar") {
        tbopts::run();
        return;
    }
    unsafe {
        CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _);
        let icc = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES };
        InitCommonControlsEx(&icc);
        let specs = specs::read();
        let inst = GetModuleHandleW(null());
        let cls = wide("TbSettings");
        let shell32 = wide("shell32.dll");
        // Our own icon (resource 1); shell32's as a fallback.
        let mut big = LoadIconW(inst, 1 as _);
        let mut small = big;
        if big.is_null() {
            ExtractIconExW(shell32.as_ptr(), 21, &mut big, &mut small, 1);
        }
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: cls.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: big,
            hIconSm: small,
            ..zeroed()
        };
        RegisterClassExW(&wc);
        let title = wide("Settings");
        let h = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, null_mut(), null_mut(), inst, null());
        let dpi = GetDpiForWindow(h).max(96);
        SetWindowPos(h, null_mut(), 0, 0, dpi as i32 * 1120 / 96, dpi as i32 * 780 / 96, SWP_NOMOVE | SWP_NOZORDER);
        let f = fonts(dpi);
        let mk = |class: &str, style: u32, id: i32| {
            let c = wide(class);
            let ch = CreateWindowExW(0, c.as_ptr(), null(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | style, 0, 0, 0, 0, h, id as usize as _, inst, null());
            SendMessageW(ch, WM_SETFONT, f.body as usize, 1);
            ch
        };
        let search = mk("Edit", 0x80, ID_SEARCH);
        let cue = wide("Find a setting");
        SendMessageW(search, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
        let list = mk("SysListView32", LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_OWNERDATA, ID_LIST);
        let ex = wide("Explorer");
        SetWindowTheme(list, ex.as_ptr(), null());
        SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, (0x20 | 0x10000) as isize);
        SendMessageW(list, LVM_SETBKCOLOR, 0, BG as isize);
        SendMessageW(list, LVM_SETTEXTBKCOLOR, 0, BG as isize);
        let px = dpi as i32 * 16 / 96;
        let il = ImageList_Create(px, px, ILC_COLOR32, 3, 0);
        let imageres = wide("imageres.dll");
        for (file, idx) in [(&imageres, 114), (&shell32, 21), (&imageres, 109)] {
            let mut sm = null_mut();
            ExtractIconExW(file.as_ptr(), idx, null_mut(), &mut sm, 1);
            ImageList_ReplaceIcon(il, -1, sm);
        }
        SendMessageW(list, LVM_SETIMAGELIST, 1, il as isize);
        for (i, (name, w)) in [("Name", 360), ("Opens in", 120), ("Category", 170), ("Target", 260)].iter().enumerate() {
            let t = wide(name);
            let mut col: LVCOLUMNW = zeroed();
            col.mask = 1 | 2 | 4;
            col.cx = dpi as i32 * w / 96;
            col.pszText = t.as_ptr() as *mut u16;
            SendMessageW(list, LVM_INSERTCOLUMNW, i, &col as *const _ as isize);
        }
        APP = Some(App { h, list, search, f, dpi, page: 0, view: Vec::new(), hot: Hit::None, tracking: false, scroll: 0, specs, white: CreateSolidBrush(CARD) });
        READY = true;
        app().filter();
        ShowWindow(h, SW_SHOWNORMAL);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_KEYDOWN && m.hwnd == search {
                let a = app();
                match m.wParam {
                    0x0D => {
                        if let Some(&i) = a.view.first() {
                            launch(h, &ITEMS[i]);
                        }
                        continue;
                    }
                    0x28 if !a.home() => {
                        SetFocus(a.list);
                        continue;
                    }
                    0x1B => {
                        SetWindowTextW(search, wide("").as_ptr());
                        continue;
                    }
                    _ => {}
                }
            }
            if IsDialogMessageW(h, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
