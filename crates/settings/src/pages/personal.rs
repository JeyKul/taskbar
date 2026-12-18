//! Personalization: Colors, Background, Taskbar.

use super::{broadcast, exec, msg, spi_set_pv, Act, Go, Page};
use crate::ui::*;
use common::{reg, tbopts, wide};
use std::ptr::null;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER as HKCU;

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const DWM: &str = r"Software\Microsoft\Windows\DWM";
const DESKTOP: &str = r"Control Panel\Desktop";

// ---------------------------------------------------------------- Colors

pub struct Colors;

thread_local! {
    /// Liquid knob being dragged (card id, value 0..=100): saved on release.
    static DRAG: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}

fn light(name: &str) -> bool {
    reg::dw(HKCU, PERSONALIZE, name).unwrap_or(1) != 0
}

impl Page for Colors {
    fn rows(&mut self) -> Vec<Row> {
        let (sys, apps) = (light("SystemUsesLightTheme"), light("AppsUseLightTheme"));
        let mode = match (sys, apps) {
            (true, true) => 0,
            (false, false) => 1,
            _ => 2,
        };
        let lt = || vec!["Light".to_string(), "Dark".to_string()];
        let mut r = vec![card(
            1,
            '\u{E790}',
            "Choose your mode",
            "Light or dark for Windows and apps",
            Ctl::Choice(vec!["Light".into(), "Dark".into(), "Custom".into()], mode),
        )];
        if mode == 2 {
            r.push(card(
                2,
                '\u{E7F8}',
                "Choose your default Windows mode",
                "",
                Ctl::Choice(lt(), !sys as usize),
            ));
            r.push(card(
                3,
                '\u{E71D}',
                "Choose your default app mode",
                "",
                Ctl::Choice(lt(), !apps as usize),
            ));
        }
        r.push(card(
            4,
            '\u{E727}',
            "Transparency effects",
            "Windows and surfaces appear translucent",
            Ctl::Toggle(reg::dw(HKCU, PERSONALIZE, "EnableTransparency").unwrap_or(1) != 0),
        ));
        r.push(card(
            5,
            '\u{E737}',
            "Show accent color on title bars and window borders",
            "",
            Ctl::Toggle(reg::dw(HKCU, DWM, "ColorPrevalence").unwrap_or(0) != 0),
        ));
        let (mut c, mut op) = (0u32, 0i32);
        let accent = if unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut c, &mut op)
        } == 0
        {
            format!("#{:06X}", c & 0xFFFFFF)
        } else {
            String::new()
        };
        r.push(card(
            6,
            '\u{E790}',
            "Accent color",
            "Opens Windows Settings to pick another",
            Ctl::Value(accent),
        ));
        let (look, aero) = crate::ui::look();
        r.push(head("Taskbar apps"));
        r.push(card(
            9,
            '\u{E771}',
            "App theme",
            "Settings, Files and the copy window",
            Ctl::Choice(
                vec!["Same as Windows".into(), "Light".into(), "Dark".into()],
                look as usize,
            ),
        ));
        r.push(card(
            10,
            '\u{E81E}',
            "Aero glass",
            "Blurred see-through background behind the cards",
            Ctl::Toggle(aero),
        ));
        if aero {
            let o = crate::ui::look_opacity();
            r.push(card(
                11,
                '\u{E793}',
                "Card opacity",
                "How much of the glass shows through the cards",
                Ctl::Slider(o as f32 / 100.0, format!("{o}%")),
            ));
            let t = common::look::tint();
            r.push(card(
                12,
                '\u{E790}',
                "Glass tint",
                "Theme colour over the blur behind everything",
                Ctl::Slider(t as f32 / 100.0, format!("{t}%")),
            ));
            let solid = common::look::inactive_solid();
            r.push(card(
                13,
                '\u{E737}',
                "When not focused",
                "Fade to the solid theme or stay glass",
                Ctl::Choice(
                    vec!["Fade to solid".into(), "Keep glass".into()],
                    (!solid) as usize,
                ),
            ));
            let list = common::look::shaders();
            let cur = common::look::text("shader");
            let names = list
                .iter()
                .map(|s| match s.as_str() {
                    "" => "Windows acrylic".to_string(),
                    "aero" => "Aero (Windows 7)".to_string(),
                    "liquid" => "Liquid glass".to_string(),
                    n => n.to_string(),
                })
                .collect();
            r.push(card(
                14,
                '\u{E81E}',
                "Glass style",
                "Own styles: .hlsl files in %LOCALAPPDATA%\\Taskbar\\shaders",
                Ctl::Choice(names, list.iter().position(|s| *s == cur).unwrap_or(0)),
            ));
            if !cur.is_empty() {
                r.push(card(
                    19,
                    '\u{E7F4}',
                    "Glass mode",
                    "Normal shows the windows behind; Performance shows only the wallpaper",
                    Ctl::Choice(
                        vec!["Normal".into(), "Performance".into()],
                        common::look::wallpaper_backdrop() as usize,
                    ),
                ));
            }
            if !cur.is_empty() {
                r.push(card(
                    20,
                    '\u{E950}',
                    "Glass GPU",
                    "Power saving uses the integrated graphics (laptops: longer battery)",
                    Ctl::Choice(
                        vec!["Default".into(), "Power saving".into()],
                        (common::look::text("compositor_gpu") == "power") as usize,
                    ),
                ));
            }
            if cur == "aero" {
                let mut k = common::look::aero_knobs();
                if let Some((id, v)) = DRAG.with(|d| d.get()).filter(|d| d.0 >= 21) {
                    k[(id - 21) as usize] = v;
                }
                let rows = [
                    (
                        21,
                        '\u{E790}',
                        "Frost",
                        "How solid the glass looks (less see-through)",
                    ),
                    (22, '\u{E727}', "Blur", "How soft the background looks"),
                ];
                for (n, (id, icon, t, sub)) in rows.into_iter().enumerate() {
                    r.push(card(
                        id,
                        icon,
                        t,
                        sub,
                        Ctl::Slider(k[n] as f32 / 100.0, format!("{}%", k[n])),
                    ));
                }
            }
            if cur == "liquid" {
                let mut k = common::look::liquid();
                if let Some((id, v)) = DRAG.with(|d| d.get()).filter(|d| d.0 <= 18) {
                    k[(id - 15) as usize] = v;
                }
                let rows = [
                    (
                        15,
                        '\u{E81E}',
                        "Refraction",
                        "How strongly the edges bend what is behind",
                    ),
                    (
                        16,
                        '\u{E740}',
                        "Edge width",
                        "How far the lens reaches in from the window edge",
                    ),
                    (17, '\u{E706}', "Edge light", "Highlight along the edge"),
                    (18, '\u{E727}', "Blur", "How soft the background looks"),
                ];
                for (n, (id, icon, t, sub)) in rows.into_iter().enumerate() {
                    r.push(card(
                        id,
                        icon,
                        t,
                        sub,
                        Ctl::Slider(k[n] as f32 / 100.0, format!("{}%", k[n])),
                    ));
                }
            }
        }
        r.push(head("Related"));
        r.push(card(
            7,
            '\u{E771}',
            "Themes",
            "Opens Windows Settings",
            Ctl::Ext,
        ));
        r.push(card(
            8,
            '\u{E7F4}',
            "Contrast themes",
            "Opens Windows Settings",
            Ctl::Ext,
        ));
        r
    }

    fn act(&mut self, id: u32, a: Act, _h: HWND) -> Go {
        let set = |name: &str, light: bool| reg::set_dw(HKCU, PERSONALIZE, name, light as u32);
        match (id, a) {
            (1, Act::Choose(i)) => match i {
                0 | 1 => {
                    set("SystemUsesLightTheme", i == 0);
                    set("AppsUseLightTheme", i == 0);
                }
                // Custom: dark Windows, light apps (the usual mix); both adjustable below.
                _ => {
                    set("SystemUsesLightTheme", false);
                    set("AppsUseLightTheme", true);
                }
            },
            (2, Act::Choose(i)) => {
                set("SystemUsesLightTheme", i == 0);
            }
            (3, Act::Choose(i)) => {
                set("AppsUseLightTheme", i == 0);
            }
            (4, Act::Toggle(on)) => {
                reg::set_dw(HKCU, PERSONALIZE, "EnableTransparency", on as u32);
            }
            (5, Act::Toggle(on)) => {
                reg::set_dw(HKCU, DWM, "ColorPrevalence", on as u32);
            }
            (6, _) => {
                exec("ms-settings:colors");
                return Go::None;
            }
            (7, _) => {
                exec("ms-settings:themes");
                return Go::None;
            }
            (8, _) => {
                exec("ms-settings:easeofaccess-highcontrast");
                return Go::None;
            }
            (9, Act::Choose(i)) => {
                crate::ui::set_look(i.min(2) as u32, crate::ui::look().1);
                crate::retheme_later();
                return Go::Refresh;
            }
            (12, Act::Slide(v, done)) => {
                crate::ui::set_tint((v * 100.0).round() as u32, done);
                return Go::Refresh;
            }
            (14, Act::Choose(i)) => {
                let s = common::look::shaders().get(i).cloned().unwrap_or_default();
                common::look::set("shader", s);
                common::look::notify();
                crate::retheme_later();
                return Go::Refresh;
            }
            (20, Act::Choose(i)) => {
                common::look::set("compositor_gpu", if i == 1 { "power" } else { "default" });
                // The apps re-attach on the notify; the compositor then switches GPU.
                common::look::notify();
                crate::retheme_later();
                return Go::Refresh;
            }
            (19, Act::Choose(i)) => {
                common::look::set("backdrop_src", if i == 1 { "wallpaper" } else { "windows" });
                common::look::notify();
                crate::retheme_later();
                return Go::Refresh;
            }
            (21..=22, Act::Slide(v, done)) => {
                let val = (v * 100.0).round().clamp(0.0, 100.0) as u32;
                DRAG.with(|d| d.set((!done).then_some((id, val))));
                if done {
                    common::look::set(["aero_frost", "aero_blur"][(id - 21) as usize], val);
                    common::look::notify();
                    crate::retheme_later();
                }
                return Go::Refresh;
            }
            (15..=18, Act::Slide(v, done)) => {
                let val = (v * 100.0).round().clamp(0.0, 100.0) as u32;
                DRAG.with(|d| d.set((!done).then_some((id, val))));
                if done {
                    let key = [
                        "liquid_refract",
                        "liquid_rim",
                        "liquid_light",
                        "liquid_blur",
                    ][(id - 15) as usize];
                    common::look::set(key, val);
                    common::look::notify();
                    crate::retheme_later();
                }
                return Go::Refresh;
            }
            (13, Act::Choose(i)) => {
                crate::ui::set_inactive_solid(i == 0);
                return Go::Refresh;
            }
            (11, Act::Slide(v, done)) => {
                crate::ui::set_opacity((v * 100.0).round() as u32, done);
                return Go::Refresh;
            }
            (10, Act::Toggle(on)) => {
                crate::ui::set_look(crate::ui::look().0, on);
                crate::retheme_later();
                return Go::Refresh;
            }
            _ => return Go::None,
        }
        broadcast("ImmersiveColorSet");
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Background

pub struct Background;

/// (label, WallpaperStyle, TileWallpaper)
const FITS: [(&str, &str, &str); 6] = [
    ("Fill", "10", "0"),
    ("Fit", "6", "0"),
    ("Stretch", "2", "0"),
    ("Tile", "0", "1"),
    ("Center", "0", "0"),
    ("Span", "22", "0"),
];

fn current() -> String {
    reg::sz(HKCU, DESKTOP, "WallPaper")
}

fn set_wallpaper(path: &str) -> bool {
    let w = wide(path);
    spi_set_pv(0x14 /* SPI_SETDESKWALLPAPER */, w.as_ptr() as usize)
}

fn history() -> Vec<String> {
    let k = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Wallpapers";
    (0..5)
        .map(|i| reg::sz(HKCU, k, &format!("BackgroundHistoryPath{i}")))
        .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
        .collect()
}

fn file_name(p: &str) -> String {
    std::path::Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

/// Windows' file picker for pictures.
fn pick(h: HWND) -> Option<String> {
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let mut buf = vec![0u16; 1024];
    let filter: Vec<u16> =
        "Pictures\0*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff;*.jfif\0All files\0*.*\0\0"
            .encode_utf16()
            .collect();
    let title = wide("Choose a picture");
    let mut of: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    of.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    of.hwndOwner = h;
    of.lpstrFilter = filter.as_ptr();
    of.lpstrFile = buf.as_mut_ptr();
    of.nMaxFile = buf.len() as u32;
    of.lpstrTitle = title.as_ptr();
    of.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER;
    (unsafe { GetOpenFileNameW(&mut of) } != 0).then(|| common::pwstr(buf.as_ptr()))
}

impl Page for Background {
    fn rows(&mut self) -> Vec<Row> {
        let cur = current();
        let style = reg::sz(HKCU, DESKTOP, "WallpaperStyle");
        let tile = reg::sz(HKCU, DESKTOP, "TileWallpaper");
        let fit = FITS
            .iter()
            .position(|f| f.1 == style && (f.2 == tile || f.0 != "Tile" && tile != "1"))
            .unwrap_or(0);
        let mut r = vec![
            card(
                1,
                '\u{E91B}',
                "Current picture",
                if cur.is_empty() {
                    "None (solid color)".to_string()
                } else {
                    cur.clone()
                },
                Ctl::Button("Browse photos".into()),
            ),
            card(
                2,
                '\u{E740}',
                "Choose a fit for your desktop image",
                "",
                Ctl::Choice(FITS.iter().map(|f| f.0.to_string()).collect(), fit),
            ),
        ];
        let hist: Vec<String> = history()
            .into_iter()
            .filter(|p| !p.eq_ignore_ascii_case(&cur))
            .collect();
        if !hist.is_empty() {
            r.push(head("Recent pictures"));
            for (i, p) in hist.iter().enumerate() {
                r.push(card(
                    100 + i as u32,
                    '\u{EB9F}',
                    file_name(p),
                    p.clone(),
                    Ctl::Button("Use".into()),
                ));
            }
        }
        r.push(head("Related"));
        r.push(card(
            3,
            '\u{E713}',
            "Slideshow, solid color, Spotlight",
            "Opens Windows Settings",
            Ctl::Ext,
        ));
        r
    }

    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, _) => {
                if let Some(p) = pick(h) {
                    if !set_wallpaper(&p) {
                        msg(h, "Could not set that picture as the background.", 0x30);
                    }
                }
            }
            (2, Act::Choose(i)) => {
                let Some(f) = FITS.get(i) else {
                    return Go::None;
                };
                reg::set_sz(HKCU, DESKTOP, "WallpaperStyle", f.1);
                reg::set_sz(HKCU, DESKTOP, "TileWallpaper", f.2);
                set_wallpaper(&current());
            }
            (3, _) => {
                exec("ms-settings:personalization-background");
                return Go::None;
            }
            (k, _) if k >= 100 => {
                let cur = current();
                let hist: Vec<String> = history()
                    .into_iter()
                    .filter(|p| !p.eq_ignore_ascii_case(&cur))
                    .collect();
                if let Some(p) = hist.get((k - 100) as usize) {
                    set_wallpaper(p);
                }
            }
            _ => return Go::None,
        }
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Taskbar (ours)

pub struct Taskbar;

/// Tell the running taskbar to re-read its options.
fn notify_taskbar() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, PostMessageW, RegisterWindowMessageW,
    };
    let (cls, m) = (wide("Shell_TrayWnd"), wide(tbopts::CHANGED_MSG));
    unsafe {
        let bar = FindWindowW(cls.as_ptr(), null());
        if !bar.is_null() {
            PostMessageW(bar, RegisterWindowMessageW(m.as_ptr()), 0, 0);
        }
    }
}

impl Page for Taskbar {
    fn rows(&mut self) -> Vec<Row> {
        let o = tbopts::load();
        vec![
            head("Multiple displays"),
            card(1, '\u{E7F4}', "Show my taskbar on all displays", "Off: only the main display has a taskbar", Ctl::Toggle(o.all_displays)),
            card(2, '\u{E737}', "Show all open windows on every taskbar", "Off: a window shows on the taskbar of its display (the main taskbar always shows all)", Ctl::Toggle(o.all_windows)),
            card(3, '\u{E718}', "Show pinned programs on every taskbar", "", Ctl::Toggle(o.pins_everywhere)),
            head("Related"),
            card(4, '\u{E713}', "Notification area icons", "Opens Windows Settings", Ctl::Ext),
            card(5, '\u{E7E7}', "Notifications", "Opens Windows Settings", Ctl::Ext),
        ]
    }

    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1..=3, Act::Toggle(on)) => {
                let mut o = tbopts::load();
                match id {
                    1 => o.all_displays = on,
                    2 => o.all_windows = on,
                    _ => o.pins_everywhere = on,
                }
                if !tbopts::save(&o) {
                    msg(h, "Could not save the taskbar options.", 0x30);
                }
                notify_taskbar();
                Go::Refresh
            }
            (4, _) => {
                exec("ms-settings:taskbar");
                Go::None
            }
            (5, _) => {
                exec("ms-settings:notifications");
                Go::None
            }
            _ => Go::None,
        }
    }
}
