//! Win key handling in shell mode (Explorer normally does this): a low-level
//! keyboard hook on the bar thread. Win alone toggles the Start menu; Win+E/R/D/S
//! are taken over, Win+Shift+S opens screen snipping. Other Win combos pass through.
//! A lone Win release is masked with a dummy key so Windows' own Start menu stays shut.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_APP,
    WM_KEYDOWN, WM_SYSKEYDOWN,
};

/// Posted to the bar: wParam = 0 (Win alone) or the virtual key pressed with Win
/// (0x153 = Win+Shift+S).
pub const WM_WINKEY: u32 = WM_APP + 40;

/// dwExtraInfo of the keys we inject ourselves.
const MASK_TAG: usize = 0x7442_4B48;

static BAR: AtomicIsize = AtomicIsize::new(0);
static WIN: AtomicBool = AtomicBool::new(false);
static OTHER: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn proc_(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 {
        let k = &*(lp as *const KBDLLHOOKSTRUCT);
        if k.dwExtraInfo == MASK_TAG {
            // Our own mask keys pass untouched (other injected input, e.g. remote desktop, is handled).
            return CallNextHookEx(std::ptr::null_mut(), code, wp, lp);
        }
        let down = wp as u32 == WM_KEYDOWN || wp as u32 == WM_SYSKEYDOWN;
        let bar = BAR.load(Ordering::Relaxed) as HWND;
        match k.vkCode {
            0x5B | 0x5C => {
                if down {
                    if !WIN.swap(true, Ordering::Relaxed) {
                        OTHER.store(false, Ordering::Relaxed);
                    }
                } else if WIN.swap(false, Ordering::Relaxed) && !OTHER.load(Ordering::Relaxed) {
                    PostMessageW(bar, WM_WINKEY, 0, 0);
                    // Replay as Win, unassigned key, Win up: no other app sees a lone Win tap.
                    let key = |vk: u16, up: bool| INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                wScan: 0,
                                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 }
                                    | if vk == 0xE8 { 0 } else { KEYEVENTF_EXTENDEDKEY },
                                time: 0,
                                dwExtraInfo: MASK_TAG,
                            },
                        },
                    };
                    let seq = [
                        key(0xE8, false),
                        key(0xE8, true),
                        key(k.vkCode as u16, true),
                    ];
                    if SendInput(3, seq.as_ptr(), size_of::<INPUT>() as i32) == 3 {
                        return 1;
                    }
                }
            }
            vk if down && WIN.load(Ordering::Relaxed) => {
                OTHER.store(true, Ordering::Relaxed);
                if matches!(vk, 0x45 | 0x52 | 0x44 | 0x53) {
                    // E, R, D, S (Shift+S: snip)
                    let shift = GetAsyncKeyState(0x10) < 0;
                    PostMessageW(
                        bar,
                        WM_WINKEY,
                        vk as usize | if shift { 0x100 } else { 0 },
                        0,
                    );
                    return 1;
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wp, lp)
}

pub fn install(bar: HWND) {
    BAR.store(bar as isize, Ordering::Relaxed);
    let h = unsafe {
        SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(proc_),
            GetModuleHandleW(std::ptr::null()),
            0,
        )
    };
    if h.is_null() {
        common::slog!("keyhook: SetWindowsHookExW failed");
    }
}
