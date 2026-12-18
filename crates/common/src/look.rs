//! Shared look of our apps: `%LOCALAPPDATA%\Taskbar\look.ini` with
//! `theme=0|1|2` (same as Windows, light, dark), `aero=0|1`, `opacity=0..100`.
//! Changes are announced with WM_SETTINGCHANGE "TbLook" (Windows itself sends
//! "ImmersiveColorSet" when the app mode or accent changes).

use crate::{reg, wide};
use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER as HKCU;

pub const CHANGED: &str = "TbLook";

pub fn path() -> std::path::PathBuf {
    crate::data_dir().join("look.ini")
}

pub fn val(k: &str) -> Option<u32> {
    let s = read();
    s.lines().find_map(|l| {
        l.trim()
            .strip_prefix(k)?
            .strip_prefix('=')?
            .trim()
            .parse::<u32>()
            .ok()
    })
}

/// A text value (`key=text`), trimmed; empty when missing.
pub fn text(k: &str) -> String {
    let s = read();
    s.lines()
        .find_map(|l| {
            Some(
                l.trim()
                    .strip_prefix(k)?
                    .strip_prefix('=')?
                    .trim()
                    .to_string(),
            )
        })
        .unwrap_or_default()
}

/// Shader backdrop (prototype): "" = off (DWM glass), "aero" / "liquid" built in, or the
/// name of `<data>\shaders\<name>.hlsl`. Only with Aero on, never in remote sessions.
/// Liquid glass knobs, 0..=100 each: refraction, edge width, edge light, blur.
pub fn liquid() -> [u32; 4] {
    let n = |k: &str, d: u32| text(k).parse::<u32>().unwrap_or(d).min(100);
    [
        n("liquid_refract", 60),
        n("liquid_rim", 40),
        n("liquid_light", 40),
        n("liquid_blur", 25),
    ]
}

/// Aero glass knobs 0..=100: frost (how solid the glass is), blur.
pub fn aero_knobs() -> [u32; 2] {
    let n = |k: &str, d: u32| text(k).parse::<u32>().unwrap_or(d).min(100);
    [n("aero_frost", 0), n("aero_blur", 8)]
}

/// Shader backdrops from the wallpaper (shows in screenshots) instead of the live screen.
/// look.ini text; a byte-order mark (editors add one) would hide the first key.
fn read() -> String {
    let s = std::fs::read_to_string(path()).unwrap_or_default();
    s.strip_prefix('\u{feff}').map(String::from).unwrap_or(s)
}

pub fn wallpaper_backdrop() -> bool {
    text("backdrop_src") == "wallpaper"
}

/// `backdrop_src=screen`: the old whole-screen capture (glass windows then hide from capture).
pub fn screen_backdrop() -> bool {
    text("backdrop_src") == "screen"
}

pub fn shader() -> String {
    if !aero() {
        return String::new();
    }
    text("shader")
}

pub fn mode() -> u32 {
    val("theme").unwrap_or(0).min(2)
}

pub fn aero() -> bool {
    val("aero").unwrap_or(0) != 0 && !crate::remote()
}

pub fn opacity() -> u32 {
    val("opacity").unwrap_or(50).min(100)
}

/// Windows' own app mode.
pub fn system_dark() -> bool {
    reg::dw(
        HKCU,
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    )
    .unwrap_or(1)
        == 0
}

/// Our apps' mode: the override from look.ini, else Windows'.
pub fn dark() -> bool {
    match mode() {
        1 => false,
        2 => true,
        _ => system_dark(),
    }
}

/// Windows 11 accent shade: darker on light backgrounds, lighter on dark (COLORREF).
pub fn accent(dark: bool) -> Option<u32> {
    let p = reg::bin(
        HKCU,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent",
        "AccentPalette",
    )
    .filter(|p| p.len() >= 32)?;
    let i = if dark { 1 } else { 4 } * 4;
    Some(p[i] as u32 | (p[i + 1] as u32) << 8 | (p[i + 2] as u32) << 16)
}

/// Glass tint 0..=100: how much of the theme colour lies over the blur (default 50).
pub fn tint() -> u32 {
    val("tint").unwrap_or(50).min(100)
}

/// When the window loses focus: true = fade to the solid theme colour (default), false = stay glass.
pub fn inactive_solid() -> bool {
    val("inactive").unwrap_or(0) == 0
}

/// Set one key, keeping the others.
/// Glass styles: "" (Windows acrylic), the built-in shaders, then `<data>\shaders\*.hlsl`.
pub fn shaders() -> Vec<String> {
    let mut v = vec![String::new(), "aero".to_string(), "liquid".to_string()];
    if let Ok(d) = std::fs::read_dir(crate::data_dir().join("shaders")) {
        let mut own: Vec<String> = d
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                (p.extension()? == "hlsl").then(|| p.file_stem()?.to_str().map(String::from))?
            })
            .filter(|n| crate::backdrop::valid_shader(n) && !v.contains(n))
            .collect();
        own.sort();
        v.extend(own);
    }
    v
}

pub fn set(key: &str, v: impl std::fmt::Display) {
    let s = read();
    let mut out: Vec<String> = s
        .lines()
        .filter(|l| !l.trim().is_empty() && l.split('=').next().map(str::trim) != Some(key))
        .map(String::from)
        .collect();
    out.push(format!("{key}={v}"));
    let _ = std::fs::create_dir_all(crate::data_dir());
    let _ = std::fs::write(path(), out.join("\r\n") + "\r\n");
}

#[repr(C)]
struct AccentPolicy {
    state: i32,
    flags: i32,
    color: u32,
    anim: i32,
}

#[repr(C)]
struct CompositionData {
    attr: i32,
    data: *mut core::ffi::c_void,
    size: usize,
}

/// Blurred glass behind the whole window (or off). Per-pixel alpha comes from the frame
/// extended over the client area; the app paints its own tint and inactive look.
pub fn glass(h: windows_sys::Win32::Foundation::HWND, on: bool, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    unsafe {
        let m = windows_sys::Win32::UI::Controls::MARGINS {
            cxLeftWidth: if on { -1 } else { 0 },
            cxRightWidth: 0,
            cyTopHeight: 0,
            cyBottomHeight: 0,
        };
        DwmExtendFrameIntoClientArea(h, &m);
        // Windows 11 22H2+: the system acrylic backdrop. Current builds ignore the accent
        // blur below and paint the flat frame colour instead (accent colour when "show
        // accent colour on title bars" is on), so it is only the fallback for older Windows.
        let kind: i32 = if on {
            3 /* DWMSBT_TRANSIENTWINDOW */
        } else {
            0
        };
        let system = DwmSetWindowAttribute(h, 38, &kind as *const i32 as _, 4) == 0;
        if system && on {
            set_accent(h, false, dark);
            return;
        }
        set_accent(h, on, dark);
    }
}

/// Accent-policy blur (Windows 10 / early 11).
fn set_accent(h: windows_sys::Win32::Foundation::HWND, on: bool, dark: bool) {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    unsafe {
        let u = GetModuleHandleW(wide("user32.dll").as_ptr());
        if u.is_null() {
            return;
        }
        let Some(f) = GetProcAddress(u, b"SetWindowCompositionAttribute\0".as_ptr()) else {
            return;
        };
        let set: unsafe extern "system" fn(
            windows_sys::Win32::Foundation::HWND,
            *mut CompositionData,
        ) -> i32 = std::mem::transmute(f);
        // Tint alpha 1: almost clear; the app paints the real tint (alpha 0 disables the blur).
        let mut a = AccentPolicy {
            state: if on {
                3 /* ACCENT_ENABLE_BLURBEHIND */
            } else {
                0
            },
            flags: 2,
            color: if dark { 0x0120_2020 } else { 0x01F3_F3F3 },
            anim: 0,
        };
        let mut d = CompositionData {
            attr: 19, /* WCA_ACCENT_POLICY */
            data: &mut a as *mut _ as _,
            size: size_of::<AccentPolicy>(),
        };
        if set(h, &mut d) == 0 {
            crate::log::write(format_args!(
                "accent policy failed: {}",
                windows_sys::Win32::Foundation::GetLastError()
            ));
        }
    }
}

/// One step of the focus fade (0 = glass, 1 = solid). Returns the new value; the caller
/// keeps a timer running while it differs from the target.
pub fn fade_step(cur: f32, target: f32) -> f32 {
    let d = target - cur;
    if d.abs() <= 0.1 {
        target
    } else {
        cur + d * 0.35
    }
}

/// Composite helpers for two-pass glass: a colour at opacity a over the pass backdrop
/// (behind = 0 or 255), then faded toward the solid colour by fade.
pub fn over(c: u32, a: f32, behind: f32) -> u32 {
    let one = |s: u32| {
        ((((c >> s) & 0xFF) as f32 * a + behind * (1.0 - a))
            .round()
            .clamp(0.0, 255.0) as u32)
            << s
    };
    one(0) | one(8) | one(16)
}

/// Two-pass glass: `black` was painted over black, `white` over white. Per pixel,
/// alpha = 1 - (white - black); the over-black colour is already premultiplied.
pub fn extract_alpha(black: &mut [u32], white: &[u32]) {
    for (b, &wt) in black.iter_mut().zip(white) {
        let ch = |v: u32, s: u32| ((v >> s) & 0xFF) as i32;
        let d = (0..3)
            .map(|k| (ch(wt, k * 8) - ch(*b, k * 8)).clamp(0, 255))
            .sum::<i32>()
            / 3;
        let al = (255 - d) as u32;
        let c = |s: u32| (ch(*b, s) as u32).min(al) << s;
        *b = al << 24 | c(0) | c(8) | c(16);
    }
}

pub fn lerp(a: u32, b: u32, t: f32) -> u32 {
    let one = |s: u32| {
        let (x, y) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((x + (y - x) * t).round().clamp(0.0, 255.0) as u32) << s
    };
    one(0) | one(8) | one(16)
}

/// Slider mapping shared by our apps: 0 clear, 50 the designed opacity a, 100 solid.
pub fn scale_alpha(a: f32, opacity: u32) -> f32 {
    let v = opacity as f32 / 100.0;
    if v <= 0.5 {
        a * v * 2.0
    } else {
        a + (1.0 - a) * (v - 0.5) * 2.0
    }
}

/// Tell our other apps (and windows) that the look changed.
pub fn notify() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let s = wide(CHANGED);
    unsafe {
        let mut r = 0;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            s.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            500,
            &mut r,
        );
    }
}

/// True for a WM_SETTINGCHANGE lParam that means "re-read the look".
pub fn is_change(lp: isize) -> bool {
    if lp == 0 {
        return false;
    }
    let s = crate::pwstr(lp as *const u16);
    s == CHANGED || s == "ImmersiveColorSet"
}

/// Context menus and scroll bars of this process in the matching mode
/// (uxtheme's unnamed SetPreferredAppMode #135 and FlushMenuThemes #136, Windows 10 1903+).
pub fn menus(dark: bool) {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let m = LoadLibraryW(wide("uxtheme.dll").as_ptr());
        if m.is_null() {
            return;
        }
        if let Some(f) = GetProcAddress(m, 135 as *const u8) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(if dark {
                2 /* ForceDark */
            } else {
                3 /* ForceLight */
            });
        }
        if let Some(f) = GetProcAddress(m, 136 as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

/// Dark or light title bar for a window.
pub fn title_bar(h: windows_sys::Win32::Foundation::HWND, dark: bool) {
    let v: i32 = dark as i32;
    unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(h, 20, &v as *const i32 as _, 4);
    }
}
