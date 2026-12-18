//! tb-settings: every setting in one window, laid out like Windows 11 Settings.
//! Left: back, search and sections. Home: PC summary plus section tiles. Sections and pages
//! are our own native pages (cards with switches, sliders, choices); what we do not cover
//! yet is listed under "More settings" and opens the Windows page, applet or tool.
//! One window: a second start (`--page sound`) hands its page to the open window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod items;
mod pages;
mod specs;
mod ui;

use common::backdrop;
use common::wide;
use items::{Item, Kind, LOOKS};
use pages::{Act, Go, Page, P};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use ui::*;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{
    CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData, COPYDATASTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, DRAWITEMSTRUCT, ICC_STANDARD_CLASSES, INITCOMMONCONTROLSEX,
    MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_SEARCH: i32 = 12;
const EN_CHANGE: u32 = 0x300;
const EM_SETCUEBANNER: u32 = 0x1501;
const WM_MOUSELEAVE: u32 = 0x2A3;
const WM_POKE: u32 = WM_APP + 1;
const TIMER_TICK: usize = 1;
/// Focus fade animation (runs only while fading).
const TIMER_FADE: usize = 2;
const CLASS: &str = "TbSettings";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    Nav(usize), // 0 = Home, n = LOOKS[n-1]
    Tile(usize),
    Copy,
    Rename,
    Back,
    Crumb,
    Row(usize, Part),
}

struct App {
    h: HWND,
    search: HWND,
    f: Fonts,
    dpi: u32,
    page: P,
    cur: Box<dyn Page>,
    rows: Vec<Row>,
    /// Row tops (content coordinates, before scrolling) and heights.
    tops: Vec<i32>,
    hs: Vec<i32>,
    back: Vec<P>,
    hot: Hit,
    tracking: bool,
    scroll: i32,
    /// Row whose slider is being dragged.
    drag: Option<usize>,
    specs: specs::Specs,
    white: HBRUSH,
    ticking: bool,
}

static mut APP: Option<App> = None;
static mut READY: bool = false;
static mut MAIN: HWND = null_mut();

#[allow(static_mut_refs)]
fn app() -> &'static mut App {
    unsafe { APP.as_mut().unwrap() }
}

const WM_RETHEME: u32 = WM_APP + 2;

/// Re-read the look (light/dark/aero) and repaint; posted, so callable from a page.
pub fn retheme_later() {
    unsafe {
        if !MAIN.is_null() {
            PostMessageW(MAIN, WM_RETHEME, 0, 0);
        }
    }
}

/// Apply the current look to the window: dark title bar, Aero = DWM acrylic behind a
/// frame extended over the whole client area (background pixels are painted see-through).
fn solid_aero() -> bool {
    th().aero
}

unsafe fn retheme(h: HWND, search: HWND) {
    let t = reload_theme();
    common::look::title_bar(h, t.dark);
    // Shader backdrop (tb-compositor) instead of DWM glass when asked for and available.
    let shader = common::look::shader();
    let shaded = t.aero && !shader.is_empty() && backdrop::start(h, &shader, t.dark);
    if !shaded {
        backdrop::stop(h);
    }
    common::look::glass(h, t.aero && !shaded, t.dark);
    // Inactive look after a change: start where focus says.
    let inactive = GetForegroundWindow() != h;
    set_fade(if inactive && common::look::inactive_solid() {
        1.0
    } else {
        0.0
    });
    // The search box draws itself with GDI (no alpha): on glass it becomes its own opaque layer.
    if !search.is_null() {
        let ex = GetWindowLongPtrW(search, GWL_EXSTYLE) as u32;
        let ex = if t.aero {
            ex | WS_EX_LAYERED
        } else {
            ex & !WS_EX_LAYERED
        };
        SetWindowLongPtrW(search, GWL_EXSTYLE, ex as isize);
        if t.aero {
            SetLayeredWindowAttributes(search, solid().ctl, 255, LWA_COLORKEY);
        }
        InvalidateRect(search, null(), 1);
    }
    #[allow(static_mut_refs)]
    if let Some(a) = APP.as_mut() {
        DeleteObject(a.white);
        a.white = CreateSolidBrush(solid().ctl);
    }
    InvalidateRect(h, null(), 0);
}

/// Ask the window to rebuild the current page (from any thread).
pub fn poke() {
    unsafe {
        if !MAIN.is_null() {
            PostMessageW(MAIN, WM_POKE, 0, 0);
        }
    }
}

impl App {
    fn px(&self) -> Px {
        Px(self.dpi)
    }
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
    fn home(&self) -> bool {
        self.page == P::Home
    }
    fn back_rect(&self) -> RECT {
        r(self.s(8), self.s(10), self.s(44), self.s(46))
    }
    fn search_rect(&self) -> RECT {
        r(
            self.s(16),
            self.s(56),
            self.nav_w() - self.s(16),
            self.s(90),
        )
    }
    fn nav_rect(&self, i: usize) -> RECT {
        let y = self.s(106) + i as i32 * self.s(38);
        r(self.s(8), y, self.nav_w() - self.s(8), y + self.s(36))
    }
    fn content_x(&self) -> (i32, i32) {
        let (cw, _) = self.client();
        let x0 = self.nav_w() + self.s(16);
        let x1 = (cw - self.s(32)).max(x0 + self.s(200));
        (x0, x1.min(x0 + self.s(1000)))
    }
    fn body_top(&self) -> i32 {
        self.s(76)
    }
    /// Section shown as selected in the nav.
    fn nav_sel(&self) -> Option<usize> {
        match self.page {
            P::Home => Some(0),
            P::Search => None,
            P::Cat(i) => Some(i + 1),
            p => pages::meta_of(p).map(|m| m.cat + 1),
        }
    }

    // ---- Home layout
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
            _ => r(
                c.right - self.s(28) - 2 * w,
                top,
                c.right - self.s(28) - w,
                top + h,
            ),
        }
    }
    fn tiles_top(&self) -> i32 {
        self.card().bottom + self.s(56)
    }
    fn cols(&self) -> i32 {
        let (x0, x1) = self.content_x();
        ((x1 - x0 + self.s(8)) / (self.s(300) + self.s(8))).clamp(1, 3)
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

    // ---- page layout
    fn row_rect(&self, i: usize) -> RECT {
        let (x0, x1) = self.content_x();
        let y = self.body_top() - self.scroll + self.tops[i];
        r(x0, y, x1, y + self.hs[i])
    }
    fn content_h(&self) -> i32 {
        if self.home() {
            self.tile(LOOKS.len() - 1).bottom + self.scroll + self.s(24)
        } else {
            self.body_top()
                + self.tops.last().copied().unwrap_or(0)
                + self.hs.last().copied().unwrap_or(0)
                + self.s(24)
        }
    }
    fn layout(&mut self) {
        let sr = self.search_rect();
        unsafe {
            MoveWindow(
                self.search,
                sr.left + self.s(12),
                sr.top + self.s(8),
                sr.right - sr.left - self.s(44),
                sr.bottom - sr.top - self.s(14),
                1,
            )
        };
        let (x0, x1) = self.content_x();
        let dc = unsafe { GetDC(self.h) };
        self.hs = ui::heights(dc, &self.f, self.px(), &self.rows, x1 - x0);
        unsafe { ReleaseDC(self.h, dc) };
        self.tops.clear();
        let mut y = 0;
        for (i, row) in self.rows.iter().enumerate() {
            self.tops.push(y);
            y += self.hs[i];
            if matches!(row, Row::Card(_)) {
                y += self.s(GAP);
            }
        }
        self.clamp_scroll();
    }
    fn clamp_scroll(&mut self) {
        let (_, ch) = self.client();
        let max = (self.content_h() - ch).max(0);
        self.scroll = self.scroll.clamp(0, max);
    }

    /// Rebuild the current page's rows.
    fn refresh(&mut self) {
        self.rows = self.cur.rows();
        self.layout();
        unsafe { InvalidateRect(self.h, null(), 0) };
    }

    fn open(&mut self, p: P, push: bool) {
        if push && p != self.page && self.page != P::Search {
            self.back.push(self.page);
            if self.back.len() > 50 {
                self.back.remove(0);
            }
        }
        if p != P::Search && !get_text(self.search).is_empty() {
            self.page = p; // keeps EN_CHANGE from reopening Search
            unsafe { SetWindowTextW(self.search, wide("").as_ptr()) };
        }
        self.page = p;
        self.cur = pages::make(p, get_text(self.search).trim());
        self.scroll = 0;
        self.drag = None;
        self.hot = Hit::None;
        let tick = self.cur.ticks();
        unsafe {
            if tick && !self.ticking {
                SetTimer(self.h, TIMER_TICK, 1000, None);
            } else if !tick && self.ticking {
                KillTimer(self.h, TIMER_TICK);
            }
        }
        self.ticking = tick;
        self.refresh();
    }

    fn go_back(&mut self) {
        if let Some(p) = self.back.pop() {
            self.open(p, false);
        }
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        if !self.back.is_empty() && inside(&self.back_rect(), x, y) {
            return Hit::Back;
        }
        for i in 0..=LOOKS.len() {
            if inside(&self.nav_rect(i), x, y) {
                return Hit::Nav(i);
            }
        }
        if x < self.nav_w() {
            return Hit::None;
        }
        if self.home() {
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
            return Hit::None;
        }
        if y < self.body_top() {
            if let Some(m) = pages::meta_of(self.page) {
                let (x0, _) = self.content_x();
                let dc = unsafe { GetDC(self.h) };
                let w = text_w(dc, self.f.title, LOOKS[m.cat].label);
                unsafe { ReleaseDC(self.h, dc) };
                if x >= x0 && x < x0 + w && y >= self.s(16) && y < self.s(64) {
                    return Hit::Crumb;
                }
            }
            return Hit::None;
        }
        let dc = unsafe { GetDC(self.h) };
        let mut out = Hit::None;
        for (i, row) in self.rows.iter().enumerate() {
            let rc = self.row_rect(i);
            if rc.top > y {
                break;
            }
            if let Row::Card(c) = row {
                if let Some(p) = ui::hit(dc, &self.f, self.px(), c, &rc, x, y) {
                    out = Hit::Row(i, p);
                    break;
                }
            }
        }
        unsafe { ReleaseDC(self.h, dc) };
        out
    }

    fn result(&mut self, g: Go) {
        match g {
            Go::None => {}
            Go::Refresh => self.refresh(),
            Go::Open(p) => self.open(p, true),
        }
    }

    fn click(&mut self, hit: Hit) {
        match hit {
            Hit::Back => self.go_back(),
            Hit::Nav(0) => self.open(P::Home, true),
            Hit::Nav(i) => self.open(P::Cat(i - 1), true),
            Hit::Tile(i) => self.open(P::Cat(i), true),
            Hit::Crumb => {
                if let Some(m) = pages::meta_of(self.page) {
                    self.open(P::Cat(m.cat), true);
                }
            }
            Hit::Copy => {
                copy_text(self.h, &self.specs.text());
            }
            Hit::Rename => launch(
                self.h,
                &Item {
                    cat: "",
                    name: "Rename this PC",
                    kind: Kind::Console,
                    target: "SystemPropertiesComputerName.exe",
                    words: "",
                },
            ),
            Hit::Row(i, part) => {
                let Some(Row::Card(c)) = self.rows.get(i) else {
                    return;
                };
                let id = c.id;
                let act = match (&c.ctl, part) {
                    (Ctl::Toggle(on), _) => Act::Toggle(!on),
                    (Ctl::Choice(opts, sel), _) => {
                        let rc = ui::choice_rect(self.px(), &self.row_rect(i));
                        match choose(self.h, opts, *sel, &rc) {
                            Some(k) => Act::Choose(k),
                            None => return,
                        }
                    }
                    (Ctl::Slider(..), Part::Ctl) => return,
                    (_, Part::Ctl2) => Act::Click2,
                    _ => Act::Click,
                };
                let g = self.cur.act(id, act, self.h);
                self.result(g);
            }
            Hit::None => {}
        }
    }

    fn slide(&mut self, i: usize, x: i32, done: bool) {
        let Some(Row::Card(c)) = self.rows.get(i) else {
            return;
        };
        let v = ui::slider_value(self.px(), &self.row_rect(i), x);
        let id = c.id;
        let g = self.cur.act(id, Act::Slide(v, done), self.h);
        match g {
            Go::None => self.refresh(),
            g => self.result(g),
        }
    }

    // ---- painting
    fn paint(&self, dc: HDC, cw: i32, ch: i32) {
        fill(dc, r(0, 0, cw, ch), th().bg);
        unsafe { SetBkMode(dc, TRANSPARENT as _) };
        let f = &self.f;
        let px = self.px();

        // Nav: back, title, search box, sections.
        let mut tx = self.s(20);
        if !self.back.is_empty() {
            let b = self.back_rect();
            if self.hot == Hit::Back {
                round(dc, b, self.s(4), th().nav_hot, th().nav_hot);
            }
            text(dc, f.glyph, th().text, "\u{E72B}", b, ONE | DT_CENTER);
            tx = b.right + self.s(6);
        }
        text(
            dc,
            f.glyph,
            th().accent,
            "\u{E713}",
            r(tx, self.s(14), tx + self.s(28), self.s(42)),
            ONE,
        );
        text(
            dc,
            f.sub,
            th().text,
            "Settings",
            r(tx + self.s(30), self.s(14), self.nav_w(), self.s(42)),
            ONE,
        );
        let sr = self.search_rect();
        round(dc, sr, self.s(4), th().ctl, th().border);
        fill(
            dc,
            r(
                sr.left + self.s(1),
                sr.bottom - self.s(2),
                sr.right - self.s(1),
                sr.bottom - self.s(1),
            ),
            if unsafe { GetFocus() } == self.search {
                th().accent
            } else {
                rgb(0x868686)
            },
        );
        text(
            dc,
            f.glyph,
            th().text2,
            "\u{E721}",
            r(
                sr.right - self.s(30),
                sr.top,
                sr.right - self.s(8),
                sr.bottom,
            ),
            ONE,
        );
        let sel = self.nav_sel();
        for i in 0..=LOOKS.len() {
            let rc = self.nav_rect(i);
            let on = sel == Some(i);
            if on || self.hot == Hit::Nav(i) {
                let c = if on { th().nav_sel } else { th().nav_hot };
                round(dc, rc, self.s(4), c, c);
            }
            if on {
                let m = (rc.top + rc.bottom) / 2;
                round(
                    dc,
                    r(rc.left, m - self.s(8), rc.left + self.s(3), m + self.s(8)),
                    self.s(1),
                    th().accent,
                    th().accent,
                );
            }
            let (g, label) = if i == 0 {
                ('\u{E80F}', "Home")
            } else {
                (LOOKS[i - 1].glyph, LOOKS[i - 1].label)
            };
            text(
                dc,
                f.glyph,
                th().text,
                &g.to_string(),
                r(
                    rc.left + self.s(14),
                    rc.top,
                    rc.left + self.s(40),
                    rc.bottom,
                ),
                ONE,
            );
            text(
                dc,
                f.body,
                th().text,
                label,
                r(rc.left + self.s(48), rc.top, rc.right, rc.bottom),
                ONE,
            );
        }

        let (x0, x1) = self.content_x();
        unsafe { IntersectClipRect(dc, self.nav_w(), 0, cw, ch) };
        if self.home() {
            self.paint_home(dc, x0, x1);
            return;
        }

        // Title (breadcrumb for pages inside a section).
        let ty = r(x0, self.s(16), x1, self.s(64));
        match self.page {
            P::Search => text(
                dc,
                f.title,
                th().text,
                &format!(
                    "Results for \u{201C}{}\u{201D}",
                    get_text(self.search).trim()
                ),
                ty,
                ONE,
            ),
            P::Cat(i) => text(dc, f.title, th().text, LOOKS[i].label, ty, ONE),
            p => {
                if let Some(m) = pages::meta_of(p) {
                    let sec = LOOKS[m.cat].label;
                    let w = text_w(dc, f.title, sec);
                    text(
                        dc,
                        f.title,
                        if self.hot == Hit::Crumb {
                            th().text
                        } else {
                            th().text2
                        },
                        sec,
                        ty,
                        ONE,
                    );
                    let sep = r(
                        x0 + w + self.s(8),
                        ty.top + self.s(4),
                        x0 + w + self.s(36),
                        ty.bottom,
                    );
                    text(dc, f.glyph, th().text2, "\u{E76C}", sep, ONE | DT_CENTER);
                    text(
                        dc,
                        f.title,
                        th().text,
                        m.title,
                        r(sep.right + self.s(4), ty.top, x1, ty.bottom),
                        ONE,
                    );
                }
            }
        }

        // Rows, clipped below the title.
        unsafe { IntersectClipRect(dc, self.nav_w(), self.body_top() - self.s(4), cw, ch) };
        for (i, row) in self.rows.iter().enumerate() {
            let rc = self.row_rect(i);
            if rc.bottom < self.body_top() - self.s(4) {
                continue;
            }
            if rc.top > ch {
                break;
            }
            let hot = match self.hot {
                Hit::Row(k, p) if k == i => Some(p),
                _ => None,
            };
            let hot = if self.drag == Some(i) {
                Some(Part::Ctl)
            } else {
                hot
            };
            ui::paint_row(dc, f, px, row, rc, hot);
        }
    }

    fn paint_home(&self, dc: HDC, x0: i32, x1: i32) {
        let f = &self.f;
        let tt = self.s(16) - self.scroll;
        text(
            dc,
            f.title,
            th().text,
            "Home",
            r(x0, tt, x1, tt + self.s(48)),
            ONE,
        );
        let c = self.card();
        round(dc, c, self.s(8), th().ctl, th().border);
        text(
            dc,
            f.glyph_big,
            th().accent,
            "\u{E7F8}",
            r(
                c.left + self.s(20),
                c.top + self.s(20),
                c.left + self.s(64),
                c.top + self.s(64),
            ),
            ONE | DT_CENTER,
        );
        let tx = c.left + self.s(76);
        let bl = self.btn(Hit::Rename).left - self.s(8);
        text(
            dc,
            f.head,
            th().text,
            &self.specs.name,
            r(tx, c.top + self.s(18), bl, c.top + self.s(46)),
            ONE,
        );
        let line2 = [self.specs.model.as_str(), self.specs.os.as_str()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("  \u{00B7}  ");
        text(
            dc,
            f.small,
            th().text2,
            &line2,
            r(tx, c.top + self.s(46), bl, c.top + self.s(66)),
            ONE,
        );
        for (b, label) in [(Hit::Rename, "Rename this PC"), (Hit::Copy, "Copy specs")] {
            let rc = self.btn(b);
            round(
                dc,
                rc,
                self.s(4),
                if self.hot == b {
                    th().card_hot
                } else {
                    th().card
                },
                th().border,
            );
            text(dc, f.body, th().text, label, rc, ONE | DT_CENTER);
        }
        fill(
            dc,
            r(
                c.left + self.s(20),
                c.top + self.s(90),
                c.right - self.s(20),
                c.top + self.s(91),
            ),
            th().border,
        );
        let colw = (c.right - c.left - self.s(40)) / 2;
        for (k, (label, val)) in self.specs.rows().iter().enumerate() {
            let (col, row) = ((k % 2) as i32, (k / 2) as i32);
            let x = c.left + self.s(20) + col * colw;
            let y = c.top + self.s(100) + row * self.s(48);
            text(
                dc,
                f.small,
                th().text2,
                label,
                r(x, y, x + colw - self.s(16), y + self.s(18)),
                ONE,
            );
            text(
                dc,
                f.body,
                th().text,
                val,
                r(x, y + self.s(18), x + colw - self.s(16), y + self.s(40)),
                ONE,
            );
        }
        let ht = self.tiles_top() - self.s(36);
        text(
            dc,
            f.sub,
            th().text,
            "All settings",
            r(x0, ht, x1, ht + self.s(28)),
            ONE,
        );
        for (i, l) in LOOKS.iter().enumerate() {
            let rc = self.tile(i);
            round(
                dc,
                rc,
                self.s(8),
                if self.hot == Hit::Tile(i) {
                    th().card_hot
                } else {
                    th().ctl
                },
                th().border,
            );
            text(
                dc,
                f.glyph_big,
                th().accent,
                &l.glyph.to_string(),
                r(
                    rc.left + self.s(16),
                    rc.top,
                    rc.left + self.s(56),
                    rc.bottom,
                ),
                ONE | DT_CENTER,
            );
            let lx = rc.left + self.s(68);
            text(
                dc,
                f.sub,
                th().text,
                l.label,
                r(
                    lx,
                    rc.top + self.s(14),
                    rc.right - self.s(32),
                    rc.top + self.s(36),
                ),
                ONE,
            );
            text(
                dc,
                f.small,
                th().text2,
                l.sub,
                r(
                    lx,
                    rc.top + self.s(36),
                    rc.right - self.s(12),
                    rc.top + self.s(56),
                ),
                ONE,
            );
            text(
                dc,
                f.glyph_small,
                th().text2,
                "\u{E76C}",
                r(
                    rc.right - self.s(28),
                    rc.top,
                    rc.right - self.s(8),
                    rc.bottom,
                ),
                ONE,
            );
        }
    }
}

thread_local! {
    /// Options of the open choice popup (owner-drawn items read them) and the selected one.
    static MENU: std::cell::RefCell<(Vec<String>, usize)> = const { std::cell::RefCell::new((Vec::new(), usize::MAX)) };
}

/// Popup list for a choice card, drawn like the cards (theme colours, accent mark on the
/// current option); returns the picked index.
fn choose(h: HWND, opts: &[String], sel: usize, rc: &RECT) -> Option<usize> {
    MENU.with(|m| *m.borrow_mut() = (opts.to_vec(), sel));
    unsafe {
        let m = CreatePopupMenu();
        let bg = CreateSolidBrush(solid().card);
        let mi = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_STYLE,
            dwStyle: MNS_NOCHECK,
            cyMax: 0,
            hbrBack: bg,
            dwContextHelpID: 0,
            dwMenuData: 0,
        };
        SetMenuInfo(m, &mi);
        for k in 0..opts.len() {
            AppendMenuW(m, MF_OWNERDRAW, k + 1, k as *const u16);
        }
        let mut pt = POINT {
            x: rc.left,
            y: rc.bottom + 2,
        };
        ClientToScreen(h, &mut pt);
        let r = TrackPopupMenu(
            m,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            h,
            null(),
        );
        DestroyMenu(m);
        DeleteObject(bg);
        (r > 0).then(|| r as usize - 1)
    }
}

unsafe fn draw_menu_item(a: &App, di: &DRAWITEMSTRUCT) {
    let t = solid();
    let k = di.itemData;
    let (label, sel) = MENU.with(|m| {
        let m = m.borrow();
        (m.0.get(k).cloned().unwrap_or_default(), m.1 == k)
    });
    let rc = di.rcItem;
    fill(di.hDC, rc, t.card);
    SetBkMode(di.hDC, TRANSPARENT as _);
    let inner = r(
        rc.left + a.s(4),
        rc.top + a.s(2),
        rc.right - a.s(4),
        rc.bottom - a.s(2),
    );
    if di.itemState & ODS_SELECTED != 0 || sel {
        round(di.hDC, inner, a.s(4), t.nav_hot, t.nav_hot);
    }
    if sel {
        let m = (rc.top + rc.bottom) / 2;
        round(
            di.hDC,
            r(inner.left, m - a.s(8), inner.left + a.s(3), m + a.s(8)),
            a.s(1),
            t.accent,
            t.accent,
        );
    }
    text(
        di.hDC,
        a.f.body,
        t.text,
        &label,
        r(inner.left + a.s(14), rc.top, rc.right - a.s(8), rc.bottom),
        ONE,
    );
}

fn get_text(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) } as usize;
    let mut b = vec![0u16; n + 1];
    unsafe { GetWindowTextW(h, b.as_mut_ptr(), b.len() as i32) };
    String::from_utf16_lossy(&b[..n])
}

pub fn copy_text(h: HWND, s: &str) {
    let t: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(h) == 0 {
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

/// Open a catalogue entry (Windows page, applet or tool).
pub fn launch(h: HWND, it: &Item) {
    let (file, args) = match it.kind {
        Kind::Modern => (it.target.to_string(), String::new()),
        Kind::Classic => ("control.exe".to_string(), it.target.to_string()),
        Kind::Console => match it.target.split_once(' ') {
            Some((f, a)) => (f.to_string(), a.to_string()),
            None => (it.target.to_string(), String::new()),
        },
    };
    if !common::shell::exec(&file, &args, Some("open"), None) {
        pages::msg(
            h,
            &format!("Could not open \"{}\" ({} {}).", it.name, file, args),
            MB_ICONERROR,
        );
    }
}

/// Center a window of the given size (at 96 dpi) on the monitor under the cursor.
fn place_on_cursor_monitor(h: HWND, w96: i32, h96: i32, force: bool) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, 0, &mut dx, &mut dy);
        let wa = mi.rcWork;
        let w = (w96 * dx as i32 / 96).min(wa.right - wa.left);
        let ht = (h96 * dx as i32 / 96).min(wa.bottom - wa.top);
        let mut cur: RECT = zeroed();
        GetWindowRect(h, &mut cur);
        let same = inside(&wa, (cur.left + cur.right) / 2, (cur.top + cur.bottom) / 2);
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        }
        if !same || force {
            SetWindowPos(
                h,
                null_mut(),
                wa.left + (wa.right - wa.left - w) / 2,
                wa.top + (wa.bottom - wa.top - ht) / 2,
                w,
                ht,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

#[allow(static_mut_refs)]
unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if !READY {
        return DefWindowProcW(h, msg, wp, lp);
    }
    let a = app();
    let xy = || {
        (
            (lp & 0xFFFF) as i16 as i32,
            ((lp >> 16) & 0xFFFF) as i16 as i32,
        )
    };
    match msg {
        WM_SIZE => {
            a.layout();
            InvalidateRect(h, null(), 0);
            0
        }
        WM_ERASEBKGND => 1,
        backdrop::WM_BACKDROP_DUMP => {
            backdrop::dump(h);
            0
        }
        // tb-compositor ended: DWM glass again (a look change tries the backdrop again).
        backdrop::WM_BACKDROP_LOST => {
            backdrop::stop(h);
            common::look::glass(h, th().aero, th().dark);
            InvalidateRect(h, null(), 0);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let (cw, ch) = a.client();
            let mem = CreateCompatibleDC(dc);
            let (w, hh) = (cw.max(1), ch.max(1));
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -hh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..zeroed() };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let ob = SelectObject(mem, bmp);
            if solid_aero() && !bits.is_null() {
                // Glass: paint over black, then over white; per pixel, alpha = 1 - (white - black)
                // and the over-black colour is already premultiplied. Translucent layers, crisp text.
                let mut bits2 = null_mut();
                let bmp2 = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits2, null_mut(), 0);
                set_pass(0);
                a.paint(mem, cw, ch);
                if !bits2.is_null() {
                    let o2 = SelectObject(mem, bmp2);
                    SelectClipRgn(mem, null_mut()); // paint() clips; start the second pass clean
                    set_pass(1);
                    a.paint(mem, cw, ch);
                    set_pass(0);
                    SelectObject(mem, o2);
                    GdiFlush();
                    let n = (w * hh) as usize;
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
                a.paint(mem, cw, ch);
            }
            let shaded = solid_aero() && !bits.is_null() && backdrop::active(h);
            if !(shaded && backdrop::present_content(h, bits as *const u32, w as u32, hh as u32)) {
                if shaded {
                    common::look::glass(h, true, th().dark); // backdrop failed: DWM glass again
                }
                BitBlt(dc, 0, 0, cw, ch, mem, 0, 0, SRCCOPY);
            }
            SelectObject(mem, ob);
            DeleteObject(bmp);
            DeleteDC(mem);
            EndPaint(h, &ps);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy();
            if let Some(i) = a.drag {
                a.slide(i, x, false);
                return 0;
            }
            if !a.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                a.tracking = TrackMouseEvent(&mut t) != 0;
            }
            let hot = a.hit(x, y);
            if hot != a.hot {
                a.hot = hot;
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
            if a.drag.is_none() {
                a.hot = Hit::None;
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = xy();
            if inside(&a.search_rect(), x, y) {
                SetFocus(a.search);
                return 0;
            }
            if let Hit::Row(i, Part::Ctl) = a.hit(x, y) {
                if matches!(a.rows.get(i), Some(Row::Card(Card { ctl: Ctl::Slider(..), .. }))) {
                    a.drag = Some(i);
                    SetCapture(h);
                    a.slide(i, x, false);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = xy();
            if let Some(i) = a.drag.take() {
                ReleaseCapture();
                a.slide(i, x, true);
                return 0;
            }
            let hit = a.hit(x, y);
            a.click(hit);
            0
        }
        WM_XBUTTONUP => {
            if (wp >> 16) & 0xFFFF == 1 {
                a.go_back();
            }
            1
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
            ScreenToClient(h, &mut pt);
            if pt.x >= a.nav_w() {
                let d = ((wp >> 16) & 0xFFFF) as i16 as i32;
                a.scroll -= d * a.s(64) / 120;
                a.clamp_scroll();
                let hot = a.hit(pt.x, pt.y);
                a.hot = hot;
                InvalidateRect(h, null(), 0);
            }
            0
        }
        WM_TIMER if wp == TIMER_TICK => {
            if a.drag.is_none() && a.cur.tick() {
                a.refresh();
            }
            0
        }
        WM_POKE => {
            if a.drag.is_none() {
                a.refresh();
            }
            0
        }
        WM_TIMER if wp == TIMER_FADE => {
            let target = if GetForegroundWindow() == h || !common::look::inactive_solid() { 0.0 } else { 1.0 };
            let f = common::look::fade_step(fade(), target);
            set_fade(f);
            if f == target {
                KillTimer(h, TIMER_FADE);
            }
            InvalidateRect(h, null(), 0);
            0
        }
        // "Keep glass": DWM turns the system backdrop off for inactive frames; keep ours active.
        0x0086 /* WM_NCACTIVATE */ if solid_aero() && !common::look::inactive_solid() => DefWindowProcW(h, 0x0086, 1, lp),
        WM_ACTIVATE => {
            if th().aero {
                SetTimer(h, TIMER_FADE, 16, None);
            }
            // Back in front: pick up changes made elsewhere (volume keys, other apps).
            if wp & 0xFFFF != 0 && !a.home() && a.drag.is_none() {
                a.refresh();
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        WM_COPYDATA => {
            let cd = &*(lp as *const COPYDATASTRUCT);
            let n = (cd.cbData as usize / 2).min(256);
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(cd.lpData as *const u16, n));
            place_on_cursor_monitor(h, 1120, 780, false);
            a.open(pages::from_name(&s), true);
            SetForegroundWindow(h);
            1
        }
        WM_COMMAND => {
            let (id, code) = ((wp & 0xFFFF) as i32, ((wp >> 16) & 0xFFFF) as u32);
            if id == ID_SEARCH && code == EN_CHANGE {
                let q = get_text(a.search);
                if !q.trim().is_empty() {
                    if a.page != P::Search {
                        a.back.push(a.page);
                    }
                    a.page = P::Search;
                    a.cur = pages::make(P::Search, q.trim());
                    a.scroll = 0;
                    a.refresh();
                } else if a.page == P::Search {
                    a.go_back();
                }
            } else if id == ID_SEARCH && (code == 0x100 || code == 0x200) {
                InvalidateRect(h, null(), 0); // focus line under the search box
            }
            0
        }
        WM_CTLCOLOREDIT => {
            SetTextColor(wp as HDC, solid().text);
            SetBkColor(wp as HDC, solid().ctl);
            a.white as LRESULT
        }
        WM_RETHEME => {
            retheme(h, a.search);
            a.refresh();
            0
        }
        // Windows switched light/dark or the accent colour: follow it.
        WM_SETTINGCHANGE if common::look::is_change(lp) => {
            retheme(h, a.search);
            0
        }
        0x320 /* WM_DWMCOLORIZATIONCOLORCHANGED */ => {
            retheme(h, a.search);
            0
        }
        WM_MEASUREITEM => {
            let mi = &mut *(lp as *mut MEASUREITEMSTRUCT);
            if mi.CtlType == ODT_MENU {
                mi.itemWidth = (a.s(240) - a.s(8)) as u32;
                mi.itemHeight = a.s(36) as u32;
                return 1;
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        WM_DRAWITEM => {
            let di = &*(lp as *const DRAWITEMSTRUCT);
            if di.CtlType == ODT_MENU {
                draw_menu_item(a, di);
                return 1;
            }
            DefWindowProcW(h, msg, wp, lp)
        }
        WM_SETFOCUS => {
            SetFocus(a.search);
            0
        }
        WM_DPICHANGED => {
            a.dpi = ((wp >> 16) & 0xFFFF) as u32;
            a.f = Fonts::new(a.dpi);
            SendMessageW(a.search, WM_SETFONT, a.f.body as usize, 1);
            let rc = &*(lp as *const RECT);
            SetWindowPos(h, null_mut(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            a.layout();
            0
        }
        WM_DESTROY => {
            backdrop::stop(h);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

/// The page asked for on the command line (`--page sound`; `--taskbar` = taskbar page).
fn start_page() -> String {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--taskbar") {
        return "taskbar".into();
    }
    args.iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1).cloned())
        .unwrap_or_default()
}

fn main() {
    let page = start_page();
    let cls = wide(CLASS);
    unsafe {
        // Already open: hand over the page and step back.
        let other = FindWindowW(cls.as_ptr(), null());
        if !other.is_null() {
            let w: Vec<u16> = page.encode_utf16().collect();
            let cd = COPYDATASTRUCT {
                dwData: 1,
                cbData: (w.len() * 2) as u32,
                lpData: w.as_ptr() as _,
            };
            let mut pid = 0;
            GetWindowThreadProcessId(other, &mut pid);
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
            SendMessageW(other, WM_COPYDATA, 0, &cd as *const _ as LPARAM);
            SetForegroundWindow(other);
            return;
        }
        common::log::init("settings");
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _,
        );
        let icc = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
        let specs = specs::read();
        let inst = GetModuleHandleW(null());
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
        let h = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            0,
            0,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return;
        }
        MAIN = h;
        place_on_cursor_monitor(h, 1120, 780, true);
        let dpi = GetDpiForWindow(h).max(96);
        let f = Fonts::new(dpi);
        let edit = wide("Edit");
        let search = CreateWindowExW(
            0,
            edit.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | 0x80,
            0,
            0,
            0,
            0,
            h,
            ID_SEARCH as usize as _,
            inst,
            null(),
        );
        SendMessageW(search, WM_SETFONT, f.body as usize, 1);
        let cue = wide("Find a setting");
        SendMessageW(search, EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
        APP = Some(App {
            h,
            search,
            f,
            dpi,
            page: P::Home,
            cur: pages::make(P::Home, ""),
            rows: Vec::new(),
            tops: Vec::new(),
            hs: Vec::new(),
            back: Vec::new(),
            hot: Hit::None,
            tracking: false,
            scroll: 0,
            drag: None,
            specs,
            white: CreateSolidBrush(solid().ctl),
            ticking: false,
        });
        READY = true;
        retheme(h, search);
        let p = pages::from_name(&page);
        app().open(p, false);
        ShowWindow(h, SW_SHOWNORMAL);
        windows_sys::Win32::Graphics::Gdi::UpdateWindow(h);
        SetForegroundWindow(h);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if m.message == WM_KEYDOWN && m.hwnd == search {
                match m.wParam {
                    0x0D => {
                        let q = get_text(search);
                        if let Some(id) = pages::first_result(q.trim()) {
                            let g = pages::search_act(q.trim(), id, h);
                            app().result(g);
                        }
                        continue;
                    }
                    0x1B => {
                        SetWindowTextW(search, wide("").as_ptr());
                        continue;
                    }
                    _ => {}
                }
            }
            // Alt+Left: back.
            if m.message == WM_SYSKEYDOWN && m.wParam == 0x25 {
                app().go_back();
                continue;
            }
            if IsDialogMessageW(h, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}
