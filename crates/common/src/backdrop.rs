//! Shader backdrop protocol between apps and tb-compositor.
//!
//! The compositor owns a message-only window (`CLASS`). An app window registers with
//! WM_COPYDATA (`CD_ATTACH`, an `Attach`), after creating a shared-memory section
//! (`mapping_name`) of w * h premultiplied BGRA pixels (top-down). The reply is a
//! composition surface handle already duplicated into the app; the app shows it with
//! DirectComposition and needs no GPU device itself. After each paint the app copies its
//! pixels into the section and posts `WM_CONTENT`. New size = new section (`gen` + 1) and
//! `CD_RESIZE`. The compositor follows window moves itself (WinEvent hook).

use crate::wide;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, HWND_MESSAGE, WM_APP};

pub const CLASS: &str = "TbCompositor";
pub const VERSION: u32 = 1;
/// WM_COPYDATA dwData values.
pub const CD_ATTACH: usize = 0x7442_0001;
pub const CD_RESIZE: usize = 0x7442_0002;
/// wParam = app window: new pixels in its section.
pub const WM_CONTENT: u32 = WM_APP + 1;
/// wParam = app window: stop drawing for it.
pub const WM_DETACH: u32 = WM_APP + 2;
/// wParam = app window: test aid, writes `<data>\logs\backdrop.bmp`.
pub const WM_DUMP: u32 = WM_APP + 9;
/// Largest accepted side (px).
pub const MAX_SIDE: u32 = 16384;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Attach {
    pub version: u32,
    pub hwnd: u64,
    pub w: u32,
    pub h: u32,
    pub gen: u32,
    pub dark: u32,
    /// Shader name, NUL padded: "aero", "liquid" or `<data>\shaders\<name>.hlsl`.
    pub shader: [u16; 32],
}

pub fn mapping_name(hwnd: u64, gen: u32) -> String {
    format!(r"Local\Taskbar.backdrop.{hwnd:x}.{gen}")
}

/// The running compositor's window, or null.
pub fn find() -> HWND {
    let c = wide(CLASS);
    unsafe { FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), c.as_ptr(), std::ptr::null()) }
}

/// Shader names are file names: letters, digits, '-' and '_' only.
pub fn valid_shader(s: &str) -> bool {
    !s.is_empty() && s.len() < 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
