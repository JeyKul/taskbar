//! Native pages: each builds a list of cards and reacts to clicks, toggles, sliders and
//! choices. Category pages list our pages first, then the Windows pages and tools from the
//! catalogue (they open outside, marked with the open-outside glyph).

mod apps;
mod devices;
mod misc;
mod network;
mod personal;
mod system;

use crate::items::{Kind, ITEMS, LOOKS};
use crate::ui::*;
use windows_sys::Win32::Foundation::HWND;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum P {
    Home,
    /// A navigation section (index into LOOKS).
    Cat(usize),
    Search,
    Display,
    Sound,
    Power,
    Storage,
    About,
    Bluetooth,
    Mouse,
    Keyboard,
    Network,
    Wifi,
    Colors,
    Background,
    Taskbar,
    Installed,
    Startup,
    Info,
    DateTime,
}

pub struct Meta {
    pub p: P,
    /// Section (index into LOOKS).
    pub cat: usize,
    pub title: &'static str,
    pub glyph: char,
    pub sub: &'static str,
    pub words: &'static str,
    /// Name for `--page` (Windows' ms-settings name where there is one).
    pub name: &'static str,
}

const fn meta(
    p: P,
    cat: usize,
    title: &'static str,
    glyph: char,
    sub: &'static str,
    words: &'static str,
    name: &'static str,
) -> Meta {
    Meta {
        p,
        cat,
        title,
        glyph,
        sub,
        words,
        name,
    }
}

pub static PAGES: &[Meta] = &[
    meta(
        P::Display,
        0,
        "Display",
        '\u{E7F4}',
        "Monitors, resolution, refresh rate, brightness",
        "screen monitor resolution refresh hz brightness",
        "display",
    ),
    meta(
        P::Sound,
        0,
        "Sound",
        '\u{E767}',
        "Output, input, volume mixer",
        "audio speakers headphones microphone volume mixer",
        "sound",
    ),
    meta(
        P::Power,
        0,
        "Power",
        '\u{E7E8}',
        "Power plan, screen and sleep",
        "power plan sleep screen timeout battery energy",
        "powersleep",
    ),
    meta(
        P::Storage,
        0,
        "Storage",
        '\u{EDA2}',
        "Drives and free space",
        "disk drive space free storage",
        "storagesense",
    ),
    meta(
        P::About,
        0,
        "About",
        '\u{E946}',
        "Device specs, rename this PC",
        "specs info pc name rename cpu ram windows version",
        "about",
    ),
    meta(
        P::Bluetooth,
        1,
        "Bluetooth",
        '\u{E702}',
        "Devices, pair, remove",
        "bluetooth pair devices headphones",
        "bluetooth",
    ),
    meta(
        P::Mouse,
        1,
        "Mouse",
        '\u{E962}',
        "Buttons, pointer speed, scrolling",
        "mouse pointer cursor speed scroll wheel double click",
        "mousetouchpad",
    ),
    meta(
        P::Keyboard,
        1,
        "Keyboard",
        '\u{E765}',
        "Repeat delay and rate, cursor blink",
        "keyboard repeat delay rate cursor blink",
        "keyboard",
    ),
    meta(
        P::Network,
        2,
        "Status",
        '\u{E839}',
        "Connection, adapters",
        "network ethernet status ip adapters internet",
        "network",
    ),
    meta(
        P::Wifi,
        2,
        "Wi-Fi",
        '\u{E701}',
        "Networks, saved networks",
        "wifi wlan wireless known networks forget",
        "network-wifi",
    ),
    meta(
        P::Colors,
        3,
        "Colors",
        '\u{E790}',
        "Light or dark mode, transparency",
        "dark mode light theme transparency accent color",
        "colors",
    ),
    meta(
        P::Background,
        3,
        "Background",
        '\u{E91B}',
        "Wallpaper and fit",
        "wallpaper background picture fit desktop",
        "personalization-background",
    ),
    meta(
        P::Taskbar,
        3,
        "Taskbar",
        '\u{E7C4}',
        "Displays, open windows, pinned programs",
        "taskbar multiple monitors displays second screen pins",
        "taskbar",
    ),
    meta(
        P::Installed,
        4,
        "Installed apps",
        '\u{E71D}',
        "Uninstall programs",
        "uninstall programs installed apps size remove",
        "appsfeatures",
    ),
    meta(
        P::Startup,
        4,
        "Startup",
        '\u{E7B5}',
        "Apps that start when you sign in",
        "startup autostart login run",
        "startupapps",
    ),
    meta(
        P::Info,
        5,
        "Your info",
        '\u{E77B}',
        "Your account",
        "user account name administrator",
        "yourinfo",
    ),
    meta(
        P::DateTime,
        6,
        "Date & time",
        '\u{E775}',
        "Time zone, clock",
        "date time zone clock",
        "dateandtime",
    ),
];

pub fn meta_of(p: P) -> Option<&'static Meta> {
    PAGES.iter().find(|m| m.p == p)
}

/// `--page` argument to a page: our names, Windows' ms-settings names, or a section.
pub fn from_name(n: &str) -> P {
    let n = n.trim().trim_start_matches("ms-settings:").to_lowercase();
    if n.is_empty() || n == "home" {
        return P::Home;
    }
    if let Some(m) = PAGES.iter().find(|m| m.name == n) {
        return m.p;
    }
    let alias = [
        ("personalization", P::Cat(3)),
        ("system", P::Cat(0)),
        ("devices", P::Cat(1)),
        ("apps", P::Cat(4)),
        ("accounts", P::Cat(5)),
        ("time", P::Cat(6)),
        ("easeofaccess", P::Cat(7)),
        ("privacy", P::Cat(8)),
        ("windowsupdate", P::Cat(9)),
        ("network-status", P::Network),
        ("network-ethernet", P::Network),
        ("startup", P::Startup),
        ("mouse", P::Mouse),
        ("power", P::Power),
        ("storage", P::Storage),
        ("wifi", P::Wifi),
    ];
    alias
        .iter()
        .find(|a| a.0 == n)
        .map(|a| a.1)
        .unwrap_or(P::Home)
}

pub enum Act {
    Click,
    /// Second button of a two-button card.
    Click2,
    Toggle(bool),
    /// Value and whether the drag ended.
    Slide(f32, bool),
    Choose(usize),
}

pub enum Go {
    None,
    Refresh,
    Open(P),
}

pub trait Page {
    fn rows(&mut self) -> Vec<Row>;
    fn act(&mut self, _id: u32, _a: Act, _h: HWND) -> Go {
        Go::None
    }
    /// Called once a second while `ticks` is true; true = repaint.
    fn tick(&mut self) -> bool {
        false
    }
    fn ticks(&self) -> bool {
        false
    }
}

pub fn make(p: P, query: &str) -> Box<dyn Page> {
    match p {
        P::Cat(i) => Box::new(Cat {
            i,
            inline: misc::inline(i),
        }),
        P::Search => Box::new(Search {
            q: query.to_lowercase(),
        }),
        P::Display => Box::new(system::Display::new()),
        P::Sound => Box::new(system::Sound::new()),
        P::Power => Box::new(system::Power::new()),
        P::Storage => Box::new(system::Storage::new()),
        P::About => Box::new(system::About::new()),
        P::Bluetooth => Box::new(devices::Bluetooth::new()),
        P::Mouse => Box::new(devices::Mouse::new()),
        P::Keyboard => Box::new(devices::Keyboard::new()),
        P::Network => Box::new(network::Status::new()),
        P::Wifi => Box::new(network::Wifi::new()),
        P::Colors => Box::new(personal::Colors),
        P::Background => Box::new(personal::Background),
        P::Taskbar => Box::new(personal::Taskbar),
        P::Installed => Box::new(apps::Installed::new()),
        P::Startup => Box::new(apps::Startup::new()),
        P::Info => Box::new(misc::Info),
        P::DateTime => Box::new(misc::DateTime::new()),
        P::Home => Box::new(Empty),
    }
}

struct Empty;
impl Page for Empty {
    fn rows(&mut self) -> Vec<Row> {
        Vec::new()
    }
}

/// Ids: below 10_000 the inline page's own; then our pages; then catalogue items.
const GO_BASE: u32 = 10_000;
const ITEM_BASE: u32 = 20_000;

fn kind_sub(k: Kind) -> &'static str {
    match k {
        Kind::Modern => "Opens Windows Settings",
        Kind::Classic => "Opens Control Panel",
        Kind::Console => "Opens a Windows tool",
    }
}

fn item_card(i: usize) -> Row {
    let it = &ITEMS[i];
    let g = if it.kind == Kind::Console {
        '\u{E90F}'
    } else {
        '\u{E713}'
    };
    card(
        ITEM_BASE + i as u32,
        g,
        it.name,
        kind_sub(it.kind),
        Ctl::Ext,
    )
}

fn page_card(k: usize) -> Row {
    let m = &PAGES[k];
    card(GO_BASE + k as u32, m.glyph, m.title, m.sub, Ctl::Go)
}

fn common_act(id: u32, h: HWND) -> Go {
    if id >= ITEM_BASE {
        if let Some(it) = ITEMS.get((id - ITEM_BASE) as usize) {
            crate::launch(h, it);
        }
        Go::None
    } else if id >= GO_BASE {
        PAGES
            .get((id - GO_BASE) as usize)
            .map_or(Go::None, |m| Go::Open(m.p))
    } else {
        Go::None
    }
}

struct Cat {
    i: usize,
    inline: Option<Box<dyn Page>>,
}

impl Page for Cat {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = Vec::new();
        for (k, m) in PAGES.iter().enumerate() {
            if m.cat == self.i {
                r.push(page_card(k));
            }
        }
        if let Some(p) = &mut self.inline {
            r.extend(p.rows());
        }
        let cat = LOOKS[self.i].cat;
        let items: Vec<usize> = (0..ITEMS.len()).filter(|&k| ITEMS[k].cat == cat).collect();
        if !items.is_empty() {
            r.push(head("More settings"));
            let mut items = items;
            items.sort_by_key(|&k| ITEMS[k].name.to_lowercase());
            r.extend(items.into_iter().map(item_card));
        }
        r
    }
    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        if id >= GO_BASE {
            return common_act(id, h);
        }
        self.inline.as_mut().map_or(Go::None, |p| p.act(id, a, h))
    }
}

struct Search {
    q: String,
}

impl Page for Search {
    fn rows(&mut self) -> Vec<Row> {
        let words: Vec<&str> = self.q.split_whitespace().collect();
        let hit = |hay: &str| words.iter().all(|w| hay.contains(w));
        let mut r = Vec::new();
        for (k, m) in PAGES.iter().enumerate() {
            if hit(
                &format!("{} {} {} {}", m.title, m.sub, m.words, LOOKS[m.cat].label).to_lowercase(),
            ) {
                r.push(page_card(k));
            }
        }
        for (k, l) in LOOKS.iter().enumerate() {
            if hit(&format!("{} {}", l.label, l.sub).to_lowercase()) {
                r.push(card(
                    GO_BASE + 1000 + k as u32,
                    l.glyph,
                    l.label,
                    l.sub,
                    Ctl::Go,
                ));
            }
        }
        let mut items: Vec<usize> = (0..ITEMS.len())
            .filter(|&k| {
                let it = &ITEMS[k];
                hit(&format!("{} {} {} {}", it.name, it.words, it.target, it.cat).to_lowercase())
            })
            .collect();
        items.sort_by_key(|&k| ITEMS[k].name.to_lowercase());
        if !items.is_empty() {
            r.push(head("In Windows"));
            r.extend(items.into_iter().map(item_card));
        }
        if r.is_empty() {
            r.push(note("Nothing found. Try another word."));
        }
        r
    }
    fn act(&mut self, id: u32, _a: Act, h: HWND) -> Go {
        if (GO_BASE + 1000..ITEM_BASE).contains(&id) {
            return Go::Open(P::Cat((id - GO_BASE - 1000) as usize));
        }
        common_act(id, h)
    }
}

/// First result of a search (Enter in the search box).
pub fn first_result(q: &str) -> Option<u32> {
    let mut s = Search {
        q: q.to_lowercase(),
    };
    s.rows().into_iter().find_map(|r| match r {
        Row::Card(c) => Some(c.id),
        _ => None,
    })
}

/// Run an action on a fresh search page (used for Enter).
pub fn search_act(q: &str, id: u32, h: HWND) -> Go {
    Search {
        q: q.to_lowercase(),
    }
    .act(id, Act::Click, h)
}

// ---- small shared helpers for pages

/// Percent label for a 0..1 value.
pub fn pct(v: f32) -> String {
    format!("{}", (v * 100.0).round() as i32)
}

pub fn exec(target: &str) {
    if let Some((f, a)) = target.split_once(' ') {
        common::shell::exec(f, a, Some("open"), None);
    } else {
        common::shell::exec(target, "", Some("open"), None);
    }
}

pub fn msg(h: HWND, text: &str, flags: u32) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW;
    let (t, c) = (common::wide(text), common::wide("Settings"));
    unsafe { MessageBoxW(h, t.as_ptr(), c.as_ptr(), flags) }
}

/// Tell running programs a system setting changed (theme, mouse, ...).
pub fn broadcast(what: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let w = common::wide(what);
    let mut res = 0usize;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            w.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            200,
            &mut res,
        )
    };
}

/// SystemParametersInfo get of a u32.
pub fn spi_get(action: u32) -> u32 {
    let mut v = 0u32;
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            action,
            0,
            &mut v as *mut u32 as _,
            0,
        )
    };
    v
}

/// SystemParametersInfo set (value in uiParam), saved and broadcast.
pub fn spi_set(action: u32, v: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
    };
    unsafe {
        SystemParametersInfoW(
            action,
            v,
            std::ptr::null_mut(),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        ) != 0
    }
}

/// SystemParametersInfo set (value passed as pvParam), saved and broadcast.
pub fn spi_set_pv(action: u32, v: usize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
    };
    unsafe { SystemParametersInfoW(action, 0, v as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) != 0 }
}
