//! Smaller pages: Your info, Date & time, and the controls shown inline on the Apps,
//! Accessibility and Privacy sections.

use super::{broadcast, exec, msg, spi_get, spi_set_pv, Act, Go, Page};
use crate::ui::*;
use common::{reg, wide};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER as HKCU, HKEY_LOCAL_MACHINE as HKLM};

pub fn inline(cat: usize) -> Option<Box<dyn Page>> {
    match cat {
        4 => Some(Box::new(AppsInline)),
        7 => Some(Box::new(Access)),
        8 => Some(Box::new(Privacy)),
        _ => None,
    }
}

// ---------------------------------------------------------------- Apps (inline)

struct AppsInline;

impl Page for AppsInline {
    fn rows(&mut self) -> Vec<Row> {
        vec![
            card(1, '\u{E8B7}', "Open folders in Files", "Folders, drives and \"File Explorer\" open in our Files app instead of Windows Explorer", Ctl::Toggle(common::assoc::is_default())),
            card(2, '\u{E7AC}', "Default apps", "Opens Windows Settings", Ctl::Ext),
        ]
    }
    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, Act::Toggle(on)) => {
                let ok = common::shell::sibling("tb-files.exe")
                    .is_some_and(|f| common::assoc::set_default(on, &f));
                if !ok {
                    msg(
                        h,
                        "Could not change the default folder handler (tb-files.exe missing?).",
                        0x30,
                    );
                }
                Go::Refresh
            }
            (2, _) => {
                exec("ms-settings:defaultapps");
                Go::None
            }
            _ => Go::None,
        }
    }
}

// ---------------------------------------------------------------- Accessibility (inline)

struct Access;

const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
const SPI_SETCLIENTAREAANIMATION: u32 = 0x1043;
const SPI_GETCARETWIDTH: u32 = 0x2006;
const SPI_SETCARETWIDTH: u32 = 0x2007;
const SPI_GETMESSAGEDURATION: u32 = 0x2016;
const SPI_SETMESSAGEDURATION: u32 = 0x2017;
const DURATIONS: [u32; 6] = [5, 7, 15, 30, 60, 300];
const ACCESS: &str = r"Control Panel\Accessibility";

fn sticky() -> windows_sys::Win32::UI::Accessibility::STICKYKEYS {
    use windows_sys::Win32::UI::Accessibility::STICKYKEYS;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETSTICKYKEYS};
    let mut s: STICKYKEYS = unsafe { zeroed() };
    s.cbSize = size_of::<STICKYKEYS>() as u32;
    unsafe { SystemParametersInfoW(SPI_GETSTICKYKEYS, s.cbSize, &mut s as *mut _ as _, 0) };
    s
}

impl Page for Access {
    fn rows(&mut self) -> Vec<Row> {
        let dur = spi_get(SPI_GETMESSAGEDURATION);
        let width = spi_get(SPI_GETCARETWIDTH).clamp(1, 20);
        vec![
            head("Vision"),
            card(
                1,
                '\u{E916}',
                "Animation effects",
                "Windows and menus animate when they open and close",
                Ctl::Toggle(spi_get(SPI_GETCLIENTAREAANIMATION) != 0),
            ),
            card(
                2,
                '\u{EC8F}',
                "Always show scroll bars",
                "",
                Ctl::Toggle(reg::dw(HKCU, ACCESS, "DynamicScrollbars") == Some(0)),
            ),
            card(
                3,
                '\u{E8D2}',
                "Text cursor thickness",
                "",
                Ctl::Slider((width - 1) as f32 / 19.0, width.to_string()),
            ),
            card(
                4,
                '\u{E7E7}',
                "Dismiss notifications after this amount of time",
                "",
                Ctl::Choice(
                    DURATIONS
                        .iter()
                        .map(|d| {
                            if *d < 60 {
                                format!("{d} seconds")
                            } else {
                                format!("{} minute{}", d / 60, if *d == 60 { "" } else { "s" })
                            }
                        })
                        .collect(),
                    DURATIONS
                        .iter()
                        .position(|&d| d == dur)
                        .unwrap_or(usize::MAX),
                ),
            ),
            head("Interaction"),
            card(
                5,
                '\u{E765}',
                "Sticky keys",
                "Press Shift, Ctrl, Alt or Windows one at a time for shortcuts",
                Ctl::Toggle(sticky().dwFlags & 1 != 0),
            ),
        ]
    }
    fn act(&mut self, id: u32, a: Act, _h: HWND) -> Go {
        match (id, a) {
            (1, Act::Toggle(on)) => {
                spi_set_pv(SPI_SETCLIENTAREAANIMATION, on as usize);
            }
            (2, Act::Toggle(on)) => {
                reg::set_dw(HKCU, ACCESS, "DynamicScrollbars", !on as u32);
                broadcast("Control Panel\\Accessibility");
            }
            (3, Act::Slide(v, done)) => {
                if done {
                    spi_set_pv(SPI_SETCARETWIDTH, 1 + (v * 19.0).round() as usize);
                }
            }
            (4, Act::Choose(i)) => {
                if let Some(&d) = DURATIONS.get(i) {
                    spi_set_pv(SPI_SETMESSAGEDURATION, d as usize);
                }
            }
            (5, Act::Toggle(on)) => {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETSTICKYKEYS,
                };
                let mut s = sticky();
                s.dwFlags = if on { s.dwFlags | 1 } else { s.dwFlags & !1 };
                unsafe {
                    SystemParametersInfoW(
                        SPI_SETSTICKYKEYS,
                        s.cbSize,
                        &mut s as *mut _ as _,
                        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                    )
                };
            }
            _ => return Go::None,
        }
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Privacy (inline)

struct Privacy;

const CONSENT: &str =
    r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore";
const CAPS: [(&str, &str, char); 3] = [
    ("location", "Location", '\u{E81D}'),
    ("webcam", "Camera", '\u{E722}'),
    ("microphone", "Microphone", '\u{E720}'),
];

fn allowed(root: windows_sys::Win32::System::Registry::HKEY, key: &str) -> bool {
    reg::sz(root, key, "Value") != "Deny"
}

impl Page for Privacy {
    fn rows(&mut self) -> Vec<Row> {
        let mut r = vec![head("App permissions")];
        for (i, (cap, label, g)) in CAPS.iter().enumerate() {
            let k = format!(r"{CONSENT}\{cap}");
            let sys = allowed(HKLM, &k);
            let on = sys && allowed(HKCU, &k) && allowed(HKCU, &format!(r"{k}\NonPackaged"));
            let sub = if sys {
                format!("Let apps use your {}", label.to_lowercase())
            } else {
                "Turned off for this PC by an administrator".into()
            };
            r.push(card(1 + i as u32, *g, *label, sub, Ctl::Toggle(on)));
        }
        r
    }
    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        let Act::Toggle(on) = a else { return Go::None };
        let Some((cap, _, _)) = CAPS.get(id.wrapping_sub(1) as usize) else {
            return Go::None;
        };
        let k = format!(r"{CONSENT}\{cap}");
        if !allowed(HKLM, &k) && on {
            msg(h, "An administrator turned this off for the whole PC. Change it in Windows Settings as administrator.", 0x30);
            return Go::None;
        }
        let v = if on { "Allow" } else { "Deny" };
        reg::set_sz(HKCU, &k, "Value", v);
        reg::set_sz(HKCU, &format!(r"{k}\NonPackaged"), "Value", v);
        Go::Refresh
    }
}

// ---------------------------------------------------------------- Your info

pub struct Info;

fn account_type() -> &'static str {
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevationType, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return "";
        }
        let mut t = 0i32;
        let mut n = 0u32;
        let ok =
            GetTokenInformation(tok, TokenElevationType, &mut t as *mut i32 as _, 4, &mut n) != 0;
        windows_sys::Win32::Foundation::CloseHandle(tok);
        match (ok, t) {
            (true, 2 | 3) => "Administrator",
            _ if windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 => "Administrator",
            _ => "Standard user",
        }
    }
}

impl Page for Info {
    fn rows(&mut self) -> Vec<Row> {
        let user = std::env::var("USERNAME").unwrap_or_default();
        let dom = std::env::var("USERDOMAIN").unwrap_or_default();
        vec![
            card(
                0,
                '\u{E77B}',
                user,
                format!("Local account on {dom}  \u{00B7}  {}", account_type()),
                Ctl::None,
            ),
            head("Account settings"),
            card(
                1,
                '\u{E713}',
                "Account picture and Microsoft account",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            card(
                2,
                '\u{E8D7}',
                "Sign-in options",
                "Password, PIN, Windows Hello",
                Ctl::Ext,
            ),
            card(
                3,
                '\u{E716}',
                "Other users",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            card(
                4,
                '\u{E77B}',
                "Advanced user accounts",
                "Users, groups, automatic sign-in (netplwiz)",
                Ctl::Ext,
            ),
            card(
                5,
                '\u{E8D7}',
                "Credential Manager",
                "Saved passwords for websites, network shares",
                Ctl::Ext,
            ),
            card(
                6,
                '\u{E7BA}',
                "User Account Control",
                "When Windows asks before changes",
                Ctl::Ext,
            ),
        ]
    }
    fn act(&mut self, id: u32, _a: Act, _h: HWND) -> Go {
        match id {
            1 => exec("ms-settings:yourinfo"),
            2 => exec("ms-settings:signinoptions"),
            3 => exec("ms-settings:otherusers"),
            4 => exec("netplwiz"),
            5 => exec("rundll32.exe keymgr.dll,KRShowKeyMgr"),
            6 => exec("UserAccountControlSettings.exe"),
            _ => {}
        }
        Go::None
    }
}

// ---------------------------------------------------------------- Date & time

pub struct DateTime {
    zones: Vec<(String, String, i32)>,
}

impl DateTime {
    pub fn new() -> Self {
        DateTime { zones: zones() }
    }
}

fn fmt_now(date: bool) -> String {
    use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_LONGDATE};
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut now = zeroed();
        GetLocalTime(&mut now);
        let mut b = [0u16; 128];
        let n = if date {
            GetDateFormatEx(
                null(),
                DATE_LONGDATE,
                &now,
                null(),
                b.as_mut_ptr(),
                128,
                null(),
            )
        } else {
            GetTimeFormatEx(null(), 0, &now, null(), b.as_mut_ptr(), 128)
        };
        String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
    }
}

/// (key name, display name, bias) of every time zone, west to east.
fn zones() -> Vec<(String, String, i32)> {
    use windows_sys::Win32::System::Time::{
        EnumDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION,
    };
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let mut z: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { zeroed() };
        if unsafe { EnumDynamicTimeZoneInformation(i, &mut z) } != 0 {
            break;
        }
        i += 1;
        let key = common::pwstr(z.TimeZoneKeyName.as_ptr());
        let disp = reg::sz(
            HKLM,
            &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Time Zones\{key}"),
            "Display",
        );
        out.push((
            key.clone(),
            if disp.is_empty() { key } else { disp },
            z.Bias,
        ));
    }
    out.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
    out
}

fn current_zone() -> String {
    use windows_sys::Win32::System::Time::{
        GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION,
    };
    let mut z: DYNAMIC_TIME_ZONE_INFORMATION = unsafe { zeroed() };
    unsafe { GetDynamicTimeZoneInformation(&mut z) };
    common::pwstr(z.TimeZoneKeyName.as_ptr())
}

/// Needs SeTimeZonePrivilege, which every user has but must switch on.
fn set_zone(key: &str) -> bool {
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::System::Time::{
        EnumDynamicTimeZoneInformation, SetDynamicTimeZoneInformation,
        DYNAMIC_TIME_ZONE_INFORMATION,
    };
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut tok,
        ) != 0
        {
            let mut tp: TOKEN_PRIVILEGES = zeroed();
            let name = wide("SeTimeZonePrivilege");
            if LookupPrivilegeValueW(null(), name.as_ptr(), &mut tp.Privileges[0].Luid) != 0 {
                tp.PrivilegeCount = 1;
                tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
                AdjustTokenPrivileges(tok, 0, &tp, 0, null_mut(), null_mut());
            }
            windows_sys::Win32::Foundation::CloseHandle(tok);
        }
        let mut i = 0;
        loop {
            let mut z: DYNAMIC_TIME_ZONE_INFORMATION = zeroed();
            if EnumDynamicTimeZoneInformation(i, &mut z) != 0 {
                return false;
            }
            i += 1;
            if common::pwstr(z.TimeZoneKeyName.as_ptr()) == key {
                return SetDynamicTimeZoneInformation(&z) != 0;
            }
        }
    }
}

impl Page for DateTime {
    fn rows(&mut self) -> Vec<Row> {
        let cur = current_zone();
        let sel = self
            .zones
            .iter()
            .position(|z| z.0 == cur)
            .unwrap_or(usize::MAX);
        vec![
            Row::Big(fmt_now(false)),
            note(fmt_now(true)),
            card(
                1,
                '\u{E909}',
                "Time zone",
                "",
                Ctl::Choice(self.zones.iter().map(|z| z.1.clone()).collect(), sel),
            ),
            card(
                2,
                '\u{E895}',
                "Set the time automatically, sync now",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            head("Related"),
            card(
                3,
                '\u{E775}',
                "Date, time and number formats",
                "Region (Control Panel)",
                Ctl::Ext,
            ),
            card(
                4,
                '\u{E8C1}',
                "Language & region",
                "Opens Windows Settings",
                Ctl::Ext,
            ),
            card(
                5,
                '\u{E787}',
                "Additional clocks, internet time",
                "Date and Time (Control Panel)",
                Ctl::Ext,
            ),
        ]
    }
    fn act(&mut self, id: u32, a: Act, h: HWND) -> Go {
        match (id, a) {
            (1, Act::Choose(i)) => {
                if let Some(z) = self.zones.get(i) {
                    if !set_zone(&z.0) {
                        msg(h, "Could not change the time zone.", 0x30);
                    }
                }
                return Go::Refresh;
            }
            (2, _) => exec("ms-settings:dateandtime"),
            (3, _) => exec("intl.cpl"),
            (4, _) => exec("ms-settings:regionlanguage"),
            (5, _) => exec("timedate.cpl"),
            _ => {}
        }
        Go::None
    }
    fn ticks(&self) -> bool {
        true
    }
    fn tick(&mut self) -> bool {
        true
    }
}
