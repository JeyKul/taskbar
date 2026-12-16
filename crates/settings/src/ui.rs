//! Windows 11 style settings cards: drawing, layout and hit testing for a list of rows.
//! Everything is owner-drawn GDI (no XAML, no controls), so a page costs a few KB.

use common::wide;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

pub const fn rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}
pub const BG: u32 = rgb(0xF3F3F3);
pub const CARD: u32 = rgb(0xFBFBFB);
pub const CARD_HOT: u32 = rgb(0xF6F6F6);
pub const WHITE: u32 = rgb(0xFFFFFF);
pub const BORDER: u32 = rgb(0xE5E5E5);
pub const NAV_HOT: u32 = rgb(0xEAEAEA);
pub const NAV_SEL: u32 = rgb(0xE5E5E5);
pub const ACCENT: u32 = rgb(0x0067C0);
pub const TEXT: u32 = rgb(0x1A1A1A);
pub const TEXT2: u32 = rgb(0x5F5F5F);
pub const RED: u32 = rgb(0xC42B1C);

pub struct Fonts {
    pub body: HFONT,
    pub small: HFONT,
    pub sub: HFONT,
    pub head: HFONT,
    pub title: HFONT,
    pub glyph: HFONT,
    pub glyph_big: HFONT,
    pub glyph_small: HFONT,
}

fn font(dpi: u32, px: i32, weight: i32, face: &str) -> HFONT {
    let f = wide(face);
    unsafe { CreateFontW(-(px * dpi as i32 / 96), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, f.as_ptr()) }
}

impl Fonts {
    pub fn new(dpi: u32) -> Fonts {
        let ui = "Segoe UI Variable Text";
        let icons = if common::shell::font_exists("Segoe Fluent Icons") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
        Fonts {
            body: font(dpi, 14, 400, ui),
            small: font(dpi, 12, 400, ui),
            sub: font(dpi, 14, 600, ui),
            head: font(dpi, 20, 600, "Segoe UI Variable Display"),
            title: font(dpi, 28, 600, "Segoe UI Variable Display"),
            glyph: font(dpi, 16, 400, icons),
            glyph_big: font(dpi, 24, 400, icons),
            glyph_small: font(dpi, 12, 400, icons),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.body, self.small, self.sub, self.head, self.title, self.glyph, self.glyph_big, self.glyph_small] {
            unsafe { DeleteObject(f) };
        }
    }
}

pub fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: rr, bottom: b }
}
pub fn inside(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

pub fn fill(dc: HDC, rc: RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &rc, b);
        DeleteObject(b);
    }
}
pub fn round(dc: HDC, rc: RECT, rad: i32, f: u32, l: u32) {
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
pub fn text(dc: HDC, font: HFONT, c: u32, s: &str, mut rc: RECT, f: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        SetTextColor(dc, c);
        DrawTextW(dc, if w.is_empty() { [0u16].as_ptr() } else { w.as_ptr() }, w.len() as i32, &mut rc, f);
        SelectObject(dc, o);
    }
}
/// Height of wrapped text in a given width.
pub fn text_h(dc: HDC, font: HFONT, s: &str, w: i32) -> i32 {
    let mut rc = r(0, 0, w, 0);
    let v: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        DrawTextW(dc, if v.is_empty() { [0u16].as_ptr() } else { v.as_ptr() }, v.len() as i32, &mut rc, DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX);
        SelectObject(dc, o);
    }
    rc.bottom
}
pub fn text_w(dc: HDC, font: HFONT, s: &str) -> i32 {
    let mut rc = r(0, 0, 0, 0);
    let v: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        DrawTextW(dc, if v.is_empty() { [0u16].as_ptr() } else { v.as_ptr() }, v.len() as i32, &mut rc, DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX);
        SelectObject(dc, o);
    }
    rc.right
}

pub const ONE: u32 = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;

/// What sits at the right of a card.
pub enum Ctl {
    None,
    /// Opens a page of ours.
    Go,
    /// Opens something outside (Windows page, applet, program).
    Ext,
    Toggle(bool),
    /// 0.0..=1.0 and the text shown beside it.
    Slider(f32, String),
    /// Options and the selected one (usize::MAX = none).
    Choice(Vec<String>, usize),
    Button(String),
    /// Two buttons; the second reports as a click on id + 1.
    Buttons(String, String),
    Value(String),
}

pub struct Card {
    pub id: u32,
    pub glyph: char,
    pub title: String,
    pub sub: String,
    pub ctl: Ctl,
    /// Usage bar under the text (storage), 0.0..=1.0.
    pub meter: Option<f32>,
}

pub enum Row {
    /// Section title.
    Head(String),
    Card(Card),
    /// Plain wrapped text.
    Note(String),
    /// A big line (the clock on Date & time).
    Big(String),
}

/// Shorthand constructors for pages.
pub fn card(id: u32, glyph: char, title: impl Into<String>, sub: impl Into<String>, ctl: Ctl) -> Row {
    Row::Card(Card { id, glyph, title: title.into(), sub: sub.into(), ctl, meter: None })
}
pub fn head(s: impl Into<String>) -> Row {
    Row::Head(s.into())
}
pub fn note(s: impl Into<String>) -> Row {
    Row::Note(s.into())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    Body,
    Ctl,
    /// Second button of `Ctl::Buttons`.
    Ctl2,
    /// The icon (slider cards: mute).
    Glyph,
}

/// Scale helper bound to a DPI.
#[derive(Clone, Copy)]
pub struct Px(pub u32);
impl Px {
    pub fn s(self, v: i32) -> i32 {
        v * self.0 as i32 / 96
    }
}

/// Row heights (layout) for a content width.
pub fn heights(dc: HDC, f: &Fonts, px: Px, rows: &[Row], w: i32) -> Vec<i32> {
    rows.iter()
        .map(|row| match row {
            Row::Head(_) => px.s(44),
            Row::Note(s) => text_h(dc, f.body, s, w) + px.s(12),
            Row::Big(_) => px.s(64),
            Row::Card(c) => {
                if c.meter.is_some() {
                    px.s(84)
                } else if c.sub.is_empty() {
                    px.s(56)
                } else {
                    px.s(70)
                }
            }
        })
        .collect()
}

pub const GAP: i32 = 4;

fn slider_track(px: Px, rc: &RECT) -> RECT {
    let w = px.s(220);
    let right = rc.right - px.s(64);
    let m = (rc.top + rc.bottom) / 2;
    r(right - w, m - px.s(10), right, m + px.s(10))
}

fn choice_box(px: Px, rc: &RECT) -> RECT {
    let m = (rc.top + rc.bottom) / 2;
    r(rc.right - px.s(16) - px.s(240), m - px.s(16), rc.right - px.s(16), m + px.s(16))
}

fn button_box(dc: HDC, f: &Fonts, px: Px, rc: &RECT, label: &str, right: i32) -> RECT {
    let m = (rc.top + rc.bottom) / 2;
    let w = (text_w(dc, f.body, label) + px.s(32)).max(px.s(96));
    r(right - w, m - px.s(16), right, m + px.s(16))
}

fn buttons(dc: HDC, f: &Fonts, px: Px, rc: &RECT, a: &str, b: &str) -> (RECT, RECT) {
    let second = button_box(dc, f, px, rc, b, rc.right - px.s(16));
    let first = button_box(dc, f, px, rc, a, second.left - px.s(8));
    (first, second)
}

/// The slider value for a client x on a card.
pub fn slider_value(px: Px, rc: &RECT, x: i32) -> f32 {
    let t = slider_track(px, rc);
    let (l, rr) = (t.left + px.s(10), t.right - px.s(10));
    ((x - l) as f32 / (rr - l).max(1) as f32).clamp(0.0, 1.0)
}

/// Which part of a card a point hits (`rc` = card rectangle in client space).
pub fn hit(dc: HDC, f: &Fonts, px: Px, c: &Card, rc: &RECT, x: i32, y: i32) -> Option<Part> {
    if !inside(rc, x, y) {
        return None;
    }
    let glyph = r(rc.left, rc.top, rc.left + px.s(56), rc.bottom);
    Some(match &c.ctl {
        Ctl::Slider(..) if inside(&glyph, x, y) => Part::Glyph,
        Ctl::Slider(..) if inside(&slider_track(px, rc), x, y) => Part::Ctl,
        Ctl::Slider(..) | Ctl::Value(_) | Ctl::None => return None,
        Ctl::Button(b) if inside(&button_box(dc, f, px, rc, b, rc.right - px.s(16)), x, y) => Part::Ctl,
        Ctl::Button(_) => return None,
        Ctl::Buttons(a, b) => {
            let (ra, rb) = buttons(dc, f, px, rc, a, b);
            if inside(&ra, x, y) {
                Part::Ctl
            } else if inside(&rb, x, y) {
                Part::Ctl2
            } else {
                return None;
            }
        }
        Ctl::Choice(..) => Part::Ctl,
        _ => Part::Body,
    })
}

/// Rectangle of a card's choice box (popup anchor).
pub fn choice_rect(px: Px, rc: &RECT) -> RECT {
    choice_box(px, rc)
}

/// Paint one row. `hot` = the part under the mouse.
pub fn paint_row(dc: HDC, f: &Fonts, px: Px, row: &Row, rc: RECT, hot: Option<Part>) {
    match row {
        Row::Head(s) => text(dc, f.sub, TEXT, s, r(rc.left + px.s(2), rc.top + px.s(14), rc.right, rc.bottom - px.s(2)), ONE),
        Row::Note(s) => text(dc, f.body, TEXT2, s, r(rc.left + px.s(2), rc.top + px.s(4), rc.right, rc.bottom), DT_WORDBREAK | DT_NOPREFIX),
        Row::Big(s) => text(dc, f.title, TEXT, s, r(rc.left + px.s(2), rc.top, rc.right, rc.bottom), ONE),
        Row::Card(c) => paint_card(dc, f, px, c, rc, hot),
    }
}

fn paint_card(dc: HDC, f: &Fonts, px: Px, c: &Card, rc: RECT, hot: Option<Part>) {
    let clickable = matches!(c.ctl, Ctl::Go | Ctl::Ext | Ctl::Toggle(_) | Ctl::Choice(..));
    let bg = if clickable && hot.is_some() { CARD_HOT } else { CARD };
    round(dc, rc, px.s(4), bg, BORDER);
    let muted = matches!(c.ctl, Ctl::Slider(..)) && c.glyph == '\u{E74F}';
    let gc = if hot == Some(Part::Glyph) { ACCENT } else if muted { TEXT2 } else { TEXT };
    text(dc, f.glyph, gc, &c.glyph.to_string(), r(rc.left + px.s(18), rc.top, rc.left + px.s(44), rc.bottom), ONE | DT_CENTER);
    // Room for the control on the right.
    let ctl_w = match &c.ctl {
        Ctl::None => 0,
        Ctl::Go | Ctl::Ext => px.s(40),
        Ctl::Toggle(_) => px.s(110),
        Ctl::Slider(..) => px.s(300),
        Ctl::Choice(..) => px.s(270),
        Ctl::Button(b) => text_w(dc, f.body, b).max(px.s(64)) + px.s(56),
        Ctl::Buttons(a, b) => text_w(dc, f.body, a).max(px.s(64)) + text_w(dc, f.body, b).max(px.s(64)) + px.s(110),
        Ctl::Value(v) => text_w(dc, f.body, v).min((rc.right - rc.left) / 2) + px.s(24),
    };
    let tx = rc.left + px.s(56);
    let tr = rc.right - ctl_w - px.s(8);
    let (title_y, sub_y) = if c.meter.is_some() {
        (rc.top + px.s(12), rc.top + px.s(34))
    } else if c.sub.is_empty() {
        (rc.top, 0)
    } else {
        (rc.top + px.s(13), rc.top + px.s(35))
    };
    if c.sub.is_empty() && c.meter.is_none() {
        text(dc, f.body, TEXT, &c.title, r(tx, rc.top, tr, rc.bottom), ONE);
    } else {
        text(dc, f.body, TEXT, &c.title, r(tx, title_y, tr, title_y + px.s(22)), ONE);
        text(dc, f.small, TEXT2, &c.sub, r(tx, sub_y, tr, sub_y + px.s(20)), ONE);
    }
    if let Some(m) = c.meter {
        let y = rc.top + px.s(60);
        let bar = r(tx, y, tr.max(tx + px.s(100)), y + px.s(6));
        round(dc, bar, px.s(3), BORDER, BORDER);
        let w = ((bar.right - bar.left) as f32 * m.clamp(0.0, 1.0)) as i32;
        if w > 0 {
            let col = if m > 0.9 { RED } else { ACCENT };
            round(dc, r(bar.left, bar.top, bar.left + w, bar.bottom), px.s(3), col, col);
        }
    }
    let m = (rc.top + rc.bottom) / 2;
    let right = rc.right - px.s(16);
    match &c.ctl {
        Ctl::None => {}
        Ctl::Go => text(dc, f.glyph_small, TEXT, "\u{E76C}", r(right - px.s(20), rc.top, right, rc.bottom), ONE | DT_CENTER),
        Ctl::Ext => text(dc, f.glyph_small, TEXT, "\u{E8A7}", r(right - px.s(20), rc.top, right, rc.bottom), ONE | DT_CENTER),
        Ctl::Value(v) => text(dc, f.body, TEXT2, v, r(tr, rc.top, right, rc.bottom), ONE | DT_RIGHT),
        Ctl::Toggle(on) => {
            let sw = r(right - px.s(40), m - px.s(10), right, m + px.s(10));
            if *on {
                round(dc, sw, px.s(10), ACCENT, ACCENT);
                let k = r(sw.right - px.s(17), m - px.s(7), sw.right - px.s(3), m + px.s(7));
                unsafe { draw_dot(dc, k, WHITE) };
            } else {
                round(dc, sw, px.s(10), WHITE, TEXT2);
                let k = r(sw.left + px.s(5), m - px.s(5), sw.left + px.s(15), m + px.s(5));
                unsafe { draw_dot(dc, k, TEXT2) };
            }
            text(dc, f.body, TEXT, if *on { "On" } else { "Off" }, r(sw.left - px.s(60), rc.top, sw.left - px.s(12), rc.bottom), ONE | DT_RIGHT);
        }
        Ctl::Slider(v, label) => {
            let t = slider_track(px, &rc);
            let (l, rr) = (t.left + px.s(10), t.right - px.s(10));
            let x = l + ((rr - l) as f32 * v.clamp(0.0, 1.0)) as i32;
            round(dc, r(l, m - px.s(2), rr, m + px.s(2)), px.s(2), rgb(0x8A8A8A), rgb(0x8A8A8A));
            round(dc, r(l, m - px.s(2), x.max(l + 1), m + px.s(2)), px.s(2), ACCENT, ACCENT);
            unsafe {
                draw_dot(dc, r(x - px.s(10), m - px.s(10), x + px.s(10), m + px.s(10)), BORDER);
                draw_dot(dc, r(x - px.s(9), m - px.s(9), x + px.s(9), m + px.s(9)), WHITE);
                let k = if hot == Some(Part::Ctl) { 7 } else { 5 };
                draw_dot(dc, r(x - px.s(k), m - px.s(k), x + px.s(k), m + px.s(k)), ACCENT);
            }
            text(dc, f.body, TEXT2, label, r(t.right + px.s(8), rc.top, right, rc.bottom), ONE | DT_RIGHT);
        }
        Ctl::Choice(opts, sel) => {
            let b = choice_box(px, &rc);
            round(dc, b, px.s(4), if hot == Some(Part::Ctl) { CARD_HOT } else { WHITE }, BORDER);
            let s = opts.get(*sel).map(|s| s.as_str()).unwrap_or("");
            text(dc, f.body, TEXT, s, r(b.left + px.s(12), b.top, b.right - px.s(34), b.bottom), ONE);
            text(dc, f.glyph_small, TEXT2, "\u{E70D}", r(b.right - px.s(30), b.top, b.right - px.s(10), b.bottom), ONE | DT_CENTER);
        }
        Ctl::Button(label) => button(dc, f, px, button_box(dc, f, px, &rc, label, right), label, hot == Some(Part::Ctl)),
        Ctl::Buttons(a, b) => {
            let (ra, rb) = buttons(dc, f, px, &rc, a, b);
            button(dc, f, px, ra, a, hot == Some(Part::Ctl));
            button(dc, f, px, rb, b, hot == Some(Part::Ctl2));
        }
    }
}

fn button(dc: HDC, f: &Fonts, px: Px, b: RECT, label: &str, hot: bool) {
    round(dc, b, px.s(4), if hot { CARD_HOT } else { WHITE }, BORDER);
    text(dc, f.body, TEXT, label, b, ONE | DT_CENTER);
}

unsafe fn draw_dot(dc: HDC, rc: RECT, c: u32) {
    let b = CreateSolidBrush(c);
    let p = CreatePen(PS_SOLID, 1, c);
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    Ellipse(dc, rc.left, rc.top, rc.right, rc.bottom);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(b);
    DeleteObject(p);
}
