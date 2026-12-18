//! Windows 11 style settings cards: drawing, layout and hit testing for a list of rows.
//! Everything is owner-drawn GDI (no XAML, no controls), so a page costs a few KB.

use common::wide;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;

pub const fn rgb(c: u32) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

/// Colours of the current look (COLORREF values). Light/dark follow Windows' app mode
/// unless look.ini says otherwise; `aero` = glass (DWM acrylic) behind the background.
#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub aero: bool,
    pub bg: u32,
    pub card: u32,
    pub card_hot: u32,
    /// Inputs and buttons.
    pub ctl: u32,
    pub border: u32,
    pub nav_hot: u32,
    pub nav_sel: u32,
    pub accent: u32,
    pub text: u32,
    pub text2: u32,
    pub track: u32,
    pub red: u32,
    /// Slider thumb disc and the knob of a switched-on toggle.
    pub thumb: u32,
    pub knob: u32,
}

const LIGHT: Theme = Theme {
    dark: false,
    aero: false,
    bg: rgb(0xF3F3F3),
    card: rgb(0xFBFBFB),
    card_hot: rgb(0xF6F6F6),
    ctl: rgb(0xFFFFFF),
    border: rgb(0xE5E5E5),
    nav_hot: rgb(0xEAEAEA),
    nav_sel: rgb(0xE5E5E5),
    accent: rgb(0x0067C0),
    text: rgb(0x1A1A1A),
    text2: rgb(0x5F5F5F),
    track: rgb(0x8A8A8A),
    red: rgb(0xC42B1C),
    thumb: rgb(0xFFFFFF),
    knob: rgb(0xFFFFFF),
};

const DARK: Theme = Theme {
    dark: true,
    aero: false,
    bg: rgb(0x202020),
    card: rgb(0x2B2B2B),
    card_hot: rgb(0x323232),
    ctl: rgb(0x2D2D2D),
    border: rgb(0x1C1C1C),
    nav_hot: rgb(0x2D2D2D),
    nav_sel: rgb(0x2D2D2D),
    accent: rgb(0x4CC2FF),
    text: rgb(0xFFFFFF),
    text2: rgb(0xC5C5C5),
    track: rgb(0x9A9A9A),
    red: rgb(0xFF99A4),
    thumb: rgb(0x454545),
    knob: rgb(0x000000),
};

static THEME: std::sync::RwLock<Theme> = std::sync::RwLock::new(LIGHT);

/// Aero paints every frame twice, over black (pass 0) and over white (pass 1); the
/// difference gives each pixel's alpha. Surfaces are composited over that backdrop here.
static PASS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_pass(p: u8) {
    PASS.store(p, std::sync::atomic::Ordering::Relaxed);
}

/// The look's colours without glass (menus, the search box: opaque windows).
pub fn solid() -> Theme {
    let mut t = THEME.read().map(|t| *t).unwrap_or(LIGHT);
    t.aero = false;
    t
}

/// The current colours. With Aero, surfaces are translucent layers (tint, opacity)
/// composited over the pass backdrop, so cards and hovers let the glass through.
pub fn th() -> Theme {
    let t = THEME.read().map(|t| *t).unwrap_or(LIGHT);
    if !t.aero {
        return t;
    }
    let behind = if PASS.load(std::sync::atomic::Ordering::Relaxed) == 1 {
        255.0
    } else {
        0.0
    };
    // Opacity slider: 0 -> clear glass, 50 -> the designed layer, 100 -> the solid theme colour.
    // Focus fade: everything moves toward the solid theme while the window is inactive.
    use common::look::{lerp, over, scale_alpha};
    let op = OPACITY.load(std::sync::atomic::Ordering::Relaxed);
    let f = fade();
    let comp = |tint: u32, a: f32, solid: u32| {
        let hi = ((op as f32 / 100.0 - 0.5) * 2.0).max(0.0);
        let g = over(tint, scale_alpha(a, op.min(50)), behind);
        lerp(lerp(g, solid, hi), solid, f)
    };
    let mut g = t;
    let ta = TINT.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0;
    g.bg = lerp(over(t.bg, ta, behind), t.bg, f);
    let (w, b) = (rgb(0xFFFFFF), rgb(0x000000));
    if t.dark {
        g.card = comp(w, 0.06, t.card);
        g.card_hot = comp(w, 0.10, t.card_hot);
        g.ctl = comp(w, 0.08, t.ctl);
        g.border = comp(b, 0.22, t.border);
        g.nav_hot = comp(w, 0.06, t.nav_hot);
        g.nav_sel = comp(w, 0.09, t.nav_sel);
    } else {
        g.card = comp(w, 0.55, t.card);
        g.card_hot = comp(w, 0.75, t.card_hot);
        g.ctl = comp(w, 0.80, t.ctl);
        g.border = comp(b, 0.07, t.border);
        g.nav_hot = comp(b, 0.05, t.nav_hot);
        g.nav_sel = comp(b, 0.07, t.nav_sel);
    }
    g
}

/// look.ini: `theme=0|1|2` (same as Windows, light, dark), `aero=0|1`. Shared by our apps.
pub fn look() -> (u32, bool) {
    (common::look::mode(), common::look::aero())
}

/// Glass layer opacity 0..=100 (0 = clear glass, 50 = default, 100 = solid cards).
pub fn look_opacity() -> u32 {
    common::look::opacity()
}

fn write_look(theme: u32, aero: bool, opacity: u32) {
    common::look::set("theme", theme);
    common::look::set("aero", aero as u32);
    common::look::set("opacity", opacity);
    common::look::notify();
}

/// Glass tint, live while dragging; save stores it and tells the other apps.
pub fn set_tint(v: u32, save: bool) {
    TINT.store(v.min(100), std::sync::atomic::Ordering::Relaxed);
    if save {
        common::look::set("tint", v.min(100));
        common::look::notify();
    }
}

pub fn set_inactive_solid(on: bool) {
    common::look::set("inactive", (!on) as u32);
    common::look::notify();
}

static TINT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(50);
/// Focus fade of the window, f32 bits (0 = glass, 1 = solid).
static FADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn fade() -> f32 {
    f32::from_bits(FADE.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set_fade(f: f32) {
    FADE.store(f.to_bits(), std::sync::atomic::Ordering::Relaxed);
}
pub fn set_look(theme: u32, aero: bool) {
    write_look(theme, aero, look_opacity());
}

/// Live while dragging (no file write); save stores it.
pub fn set_opacity(v: u32, save: bool) {
    OPACITY.store(v.min(100), std::sync::atomic::Ordering::Relaxed);
    if save {
        let (t, a) = look();
        write_look(t, a, v.min(100));
    }
}

static OPACITY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(50);

/// Re-read Windows' app mode, accent palette and look.ini; returns the new theme.
pub fn reload_theme() -> Theme {
    let (mode, aero) = look();
    OPACITY.store(look_opacity(), std::sync::atomic::Ordering::Relaxed);
    TINT.store(common::look::tint(), std::sync::atomic::Ordering::Relaxed);
    let _ = mode;
    let dark = common::look::dark();
    common::look::menus(dark);
    let mut t = if dark { DARK } else { LIGHT };
    t.aero = aero;
    // Windows 11 uses a darker accent shade on light, a lighter one on dark.
    if let Some(a) = common::look::accent(dark) {
        t.accent = a;
    }
    if let Ok(mut g) = THEME.write() {
        *g = t;
    }
    t
}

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
    unsafe {
        CreateFontW(
            -(px * dpi as i32 / 96),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            f.as_ptr(),
        )
    }
}

impl Fonts {
    pub fn new(dpi: u32) -> Fonts {
        let ui = "Segoe UI Variable Text";
        let icons = if common::shell::font_exists("Segoe Fluent Icons") {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        };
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
        for f in [
            self.body,
            self.small,
            self.sub,
            self.head,
            self.title,
            self.glyph,
            self.glyph_big,
            self.glyph_small,
        ] {
            unsafe { DeleteObject(f) };
        }
    }
}

pub fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT {
        left: l,
        top: t,
        right: rr,
        bottom: b,
    }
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
/// Rounded rectangle, fill `f` and 1 px outline `l`, with anti-aliased corners:
/// straight parts are plain fills, only the four corners are blended in (cheap).
pub fn round(dc: HDC, rc: RECT, rad: i32, f: u32, l: u32) {
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let rad = rad.min(w / 2).min(h / 2).max(0);
    let edge = l != f;
    if rad < 2 {
        fill(dc, rc, if edge { l } else { f });
        if edge && w > 2 && h > 2 {
            fill(
                dc,
                r(rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1),
                f,
            );
        }
        return;
    }
    let (o, i) = (if edge { 1 } else { 0 }, rad);
    // Body: middle column full height, side columns between the corners.
    fill(
        dc,
        r(rc.left + i, rc.top + o, rc.right - i, rc.bottom - o),
        f,
    );
    fill(
        dc,
        r(rc.left + o, rc.top + i, rc.left + i, rc.bottom - i),
        f,
    );
    fill(
        dc,
        r(rc.right - i, rc.top + i, rc.right - o, rc.bottom - i),
        f,
    );
    if edge {
        fill(dc, r(rc.left + i, rc.top, rc.right - i, rc.top + 1), l);
        fill(
            dc,
            r(rc.left + i, rc.bottom - 1, rc.right - i, rc.bottom),
            l,
        );
        fill(dc, r(rc.left, rc.top + i, rc.left + 1, rc.bottom - i), l);
        fill(dc, r(rc.right - 1, rc.top + i, rc.right, rc.bottom - i), l);
    }
    for (x, y, mx, my) in [
        (rc.left, rc.top, false, false),
        (rc.right - rad, rc.top, true, false),
        (rc.left, rc.bottom - rad, false, true),
        (rc.right - rad, rc.bottom - rad, true, true),
    ] {
        unsafe { corner(dc, x, y, rad, f, if edge { Some(l) } else { None }, mx, my) };
    }
}

/// One rad x rad corner of a rounded rect, 4x4 supersampled, alpha-blended onto `dc`.
unsafe fn corner(dc: HDC, x: i32, y: i32, rad: i32, f: u32, l: Option<u32>, mx: bool, my: bool) {
    let n = rad as usize;
    let mut px = vec![0u32; n * n];
    let rf = rad as f32;
    let ch = |c: u32, s: u32| ((c >> s) & 0xFF) as f32;
    for j in 0..n {
        for i in 0..n {
            // Distance measured from the corner's inner centre, mirrored per corner.
            let (ci, cj) = (
                if mx { n - 1 - i } else { i },
                if my { n - 1 - j } else { j },
            );
            let (mut r_, mut g_, mut b_, mut a_) = (0f32, 0f32, 0f32, 0f32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let (px_, py_) = (
                        ci as f32 + (sx as f32 + 0.5) / 4.0,
                        cj as f32 + (sy as f32 + 0.5) / 4.0,
                    );
                    let d = ((rf - px_).powi(2) + (rf - py_).powi(2)).sqrt();
                    if d <= rf {
                        let c = match l {
                            Some(l) if d > rf - 1.0 => l,
                            _ => f,
                        };
                        r_ += ch(c, 0);
                        g_ += ch(c, 8);
                        b_ += ch(c, 16);
                        a_ += 1.0;
                    }
                }
            }
            // Premultiplied BGRA.
            let k = 1.0 / 16.0;
            px[j * n + i] = ((a_ * k * 255.0) as u32) << 24
                | ((r_ * k) as u32) << 16
                | ((g_ * k) as u32) << 8
                | (b_ * k) as u32;
        }
    }
    blit_argb(dc, x, y, rad, rad, &px);
}

/// Alpha-blend a premultiplied top-down BGRA buffer onto `dc`.
unsafe fn blit_argb(dc: HDC, x: i32, y: i32, w: i32, h: i32, px: &[u32]) {
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..std::mem::zeroed()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        return;
    }
    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
    let mem = CreateCompatibleDC(dc);
    let ob = SelectObject(mem, bmp);
    let bf = BLENDFUNCTION {
        BlendOp: 0,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: 1,
    };
    GdiAlphaBlend(dc, x, y, w, h, mem, 0, 0, w, h, bf);
    SelectObject(mem, ob);
    DeleteDC(mem);
    DeleteObject(bmp);
}
pub fn text(dc: HDC, font: HFONT, c: u32, s: &str, mut rc: RECT, f: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        SetTextColor(dc, c);
        DrawTextW(
            dc,
            if w.is_empty() {
                [0u16].as_ptr()
            } else {
                w.as_ptr()
            },
            w.len() as i32,
            &mut rc,
            f,
        );
        SelectObject(dc, o);
    }
}
/// Height of wrapped text in a given width.
pub fn text_h(dc: HDC, font: HFONT, s: &str, w: i32) -> i32 {
    let mut rc = r(0, 0, w, 0);
    let v: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        DrawTextW(
            dc,
            if v.is_empty() {
                [0u16].as_ptr()
            } else {
                v.as_ptr()
            },
            v.len() as i32,
            &mut rc,
            DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
        );
        SelectObject(dc, o);
    }
    rc.bottom
}
pub fn text_w(dc: HDC, font: HFONT, s: &str) -> i32 {
    let mut rc = r(0, 0, 0, 0);
    let v: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let o = SelectObject(dc, font);
        DrawTextW(
            dc,
            if v.is_empty() {
                [0u16].as_ptr()
            } else {
                v.as_ptr()
            },
            v.len() as i32,
            &mut rc,
            DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX,
        );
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
pub fn card(
    id: u32,
    glyph: char,
    title: impl Into<String>,
    sub: impl Into<String>,
    ctl: Ctl,
) -> Row {
    Row::Card(Card {
        id,
        glyph,
        title: title.into(),
        sub: sub.into(),
        ctl,
        meter: None,
    })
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
    r(
        rc.right - px.s(16) - px.s(240),
        m - px.s(16),
        rc.right - px.s(16),
        m + px.s(16),
    )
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
        Ctl::Button(b) if inside(&button_box(dc, f, px, rc, b, rc.right - px.s(16)), x, y) => {
            Part::Ctl
        }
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
        Row::Head(s) => text(
            dc,
            f.sub,
            th().text,
            s,
            r(
                rc.left + px.s(2),
                rc.top + px.s(14),
                rc.right,
                rc.bottom - px.s(2),
            ),
            ONE,
        ),
        Row::Note(s) => text(
            dc,
            f.body,
            th().text2,
            s,
            r(rc.left + px.s(2), rc.top + px.s(4), rc.right, rc.bottom),
            DT_WORDBREAK | DT_NOPREFIX,
        ),
        Row::Big(s) => text(
            dc,
            f.title,
            th().text,
            s,
            r(rc.left + px.s(2), rc.top, rc.right, rc.bottom),
            ONE,
        ),
        Row::Card(c) => paint_card(dc, f, px, c, rc, hot),
    }
}

fn paint_card(dc: HDC, f: &Fonts, px: Px, c: &Card, rc: RECT, hot: Option<Part>) {
    let clickable = matches!(c.ctl, Ctl::Go | Ctl::Ext | Ctl::Toggle(_) | Ctl::Choice(..));
    let bg = if clickable && hot.is_some() {
        th().card_hot
    } else {
        th().card
    };
    round(dc, rc, px.s(4), bg, th().border);
    let muted = matches!(c.ctl, Ctl::Slider(..)) && c.glyph == '\u{E74F}';
    let gc = if hot == Some(Part::Glyph) {
        th().accent
    } else if muted {
        th().text2
    } else {
        th().text
    };
    text(
        dc,
        f.glyph,
        gc,
        &c.glyph.to_string(),
        r(rc.left + px.s(18), rc.top, rc.left + px.s(44), rc.bottom),
        ONE | DT_CENTER,
    );
    // Room for the control on the right.
    let ctl_w = match &c.ctl {
        Ctl::None => 0,
        Ctl::Go | Ctl::Ext => px.s(40),
        Ctl::Toggle(_) => px.s(110),
        Ctl::Slider(..) => px.s(300),
        Ctl::Choice(..) => px.s(270),
        Ctl::Button(b) => text_w(dc, f.body, b).max(px.s(64)) + px.s(56),
        Ctl::Buttons(a, b) => {
            text_w(dc, f.body, a).max(px.s(64)) + text_w(dc, f.body, b).max(px.s(64)) + px.s(110)
        }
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
        text(
            dc,
            f.body,
            th().text,
            &c.title,
            r(tx, rc.top, tr, rc.bottom),
            ONE,
        );
    } else {
        text(
            dc,
            f.body,
            th().text,
            &c.title,
            r(tx, title_y, tr, title_y + px.s(22)),
            ONE,
        );
        text(
            dc,
            f.small,
            th().text2,
            &c.sub,
            r(tx, sub_y, tr, sub_y + px.s(20)),
            ONE,
        );
    }
    if let Some(m) = c.meter {
        let y = rc.top + px.s(60);
        let bar = r(tx, y, tr.max(tx + px.s(100)), y + px.s(6));
        round(dc, bar, px.s(3), th().border, th().border);
        let w = ((bar.right - bar.left) as f32 * m.clamp(0.0, 1.0)) as i32;
        if w > 0 {
            let col = if m > 0.9 { th().red } else { th().accent };
            round(
                dc,
                r(bar.left, bar.top, bar.left + w, bar.bottom),
                px.s(3),
                col,
                col,
            );
        }
    }
    let m = (rc.top + rc.bottom) / 2;
    let right = rc.right - px.s(16);
    match &c.ctl {
        Ctl::None => {}
        Ctl::Go => text(
            dc,
            f.glyph_small,
            th().text,
            "\u{E76C}",
            r(right - px.s(20), rc.top, right, rc.bottom),
            ONE | DT_CENTER,
        ),
        Ctl::Ext => text(
            dc,
            f.glyph_small,
            th().text,
            "\u{E8A7}",
            r(right - px.s(20), rc.top, right, rc.bottom),
            ONE | DT_CENTER,
        ),
        Ctl::Value(v) => text(
            dc,
            f.body,
            th().text2,
            v,
            r(tr, rc.top, right, rc.bottom),
            ONE | DT_RIGHT,
        ),
        Ctl::Toggle(on) => {
            let sw = r(right - px.s(40), m - px.s(10), right, m + px.s(10));
            if *on {
                round(dc, sw, px.s(10), th().accent, th().accent);
                let k = r(
                    sw.right - px.s(17),
                    m - px.s(7),
                    sw.right - px.s(3),
                    m + px.s(7),
                );
                unsafe { draw_dot(dc, k, th().knob) };
            } else {
                round(dc, sw, px.s(10), th().ctl, th().text2);
                let k = r(
                    sw.left + px.s(5),
                    m - px.s(5),
                    sw.left + px.s(15),
                    m + px.s(5),
                );
                unsafe { draw_dot(dc, k, th().text2) };
            }
            text(
                dc,
                f.body,
                th().text,
                if *on { "On" } else { "Off" },
                r(sw.left - px.s(60), rc.top, sw.left - px.s(12), rc.bottom),
                ONE | DT_RIGHT,
            );
        }
        Ctl::Slider(v, label) => {
            let t = slider_track(px, &rc);
            let (l, rr) = (t.left + px.s(10), t.right - px.s(10));
            let x = l + ((rr - l) as f32 * v.clamp(0.0, 1.0)) as i32;
            round(
                dc,
                r(l, m - px.s(2), rr, m + px.s(2)),
                px.s(2),
                th().track,
                th().track,
            );
            round(
                dc,
                r(l, m - px.s(2), x.max(l + 1), m + px.s(2)),
                px.s(2),
                th().accent,
                th().accent,
            );
            unsafe {
                draw_dot(
                    dc,
                    r(x - px.s(10), m - px.s(10), x + px.s(10), m + px.s(10)),
                    if th().dark { th().thumb } else { th().border },
                );
                draw_dot(
                    dc,
                    r(x - px.s(9), m - px.s(9), x + px.s(9), m + px.s(9)),
                    th().thumb,
                );
                let k = if hot == Some(Part::Ctl) { 7 } else { 5 };
                draw_dot(
                    dc,
                    r(x - px.s(k), m - px.s(k), x + px.s(k), m + px.s(k)),
                    th().accent,
                );
            }
            text(
                dc,
                f.body,
                th().text2,
                label,
                r(t.right + px.s(8), rc.top, right, rc.bottom),
                ONE | DT_RIGHT,
            );
        }
        Ctl::Choice(opts, sel) => {
            let b = choice_box(px, &rc);
            round(
                dc,
                b,
                px.s(4),
                if hot == Some(Part::Ctl) {
                    th().card_hot
                } else {
                    th().ctl
                },
                th().border,
            );
            let s = opts.get(*sel).map(|s| s.as_str()).unwrap_or("");
            text(
                dc,
                f.body,
                th().text,
                s,
                r(b.left + px.s(12), b.top, b.right - px.s(34), b.bottom),
                ONE,
            );
            text(
                dc,
                f.glyph_small,
                th().text2,
                "\u{E70D}",
                r(b.right - px.s(30), b.top, b.right - px.s(10), b.bottom),
                ONE | DT_CENTER,
            );
        }
        Ctl::Button(label) => button(
            dc,
            f,
            px,
            button_box(dc, f, px, &rc, label, right),
            label,
            hot == Some(Part::Ctl),
        ),
        Ctl::Buttons(a, b) => {
            let (ra, rb) = buttons(dc, f, px, &rc, a, b);
            button(dc, f, px, ra, a, hot == Some(Part::Ctl));
            button(dc, f, px, rb, b, hot == Some(Part::Ctl2));
        }
    }
}

fn button(dc: HDC, f: &Fonts, px: Px, b: RECT, label: &str, hot: bool) {
    round(
        dc,
        b,
        px.s(4),
        if hot { th().card_hot } else { th().ctl },
        th().border,
    );
    text(dc, f.body, th().text, label, b, ONE | DT_CENTER);
}

/// Anti-aliased filled circle in a square `rc`.
unsafe fn draw_dot(dc: HDC, rc: RECT, c: u32) {
    let d = (rc.right - rc.left).min(rc.bottom - rc.top);
    round(dc, r(rc.left, rc.top, rc.left + d, rc.top + d), d / 2, c, c);
}
