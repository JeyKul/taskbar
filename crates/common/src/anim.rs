//! Small UI animations shared by the shell windows.

use std::cell::RefCell;
use std::time::Instant;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, IsWindowVisible, KillTimer, SetLayeredWindowAttributes, SetTimer,
    SetWindowLongW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
};

const FADE_TIMER: usize = 0xFADE;

struct Fade {
    h: HWND,
    start: Instant,
    ms: f32,
    /// We made it layered (and undo that at the end).
    added: bool,
}

thread_local! {
    static FADES: RefCell<Vec<Fade>> = const { RefCell::new(Vec::new()) };
}

/// Fades `h` in over `ms` milliseconds. Call right before showing the window; a
/// window that is already visible is left alone (no flicker on repositioning).
pub fn fade_in(h: HWND, ms: u32) {
    unsafe {
        if IsWindowVisible(h) != 0 || crate::remote() {
            return;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let added = ex & WS_EX_LAYERED == 0;
        if added {
            SetWindowLongW(h, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as i32);
        }
        SetLayeredWindowAttributes(h, 0, 0, LWA_ALPHA);
        FADES.with(|f| {
            let mut f = f.borrow_mut();
            f.retain(|x| x.h != h);
            f.push(Fade {
                h,
                start: Instant::now(),
                ms: ms.max(1) as f32,
                added,
            });
        });
        SetTimer(h, FADE_TIMER, 10, Some(tick));
    }
}

unsafe extern "system" fn tick(h: HWND, _: u32, _: usize, _: u32) {
    let done = FADES.with(|f| {
        let mut f = f.borrow_mut();
        let Some(i) = f.iter().position(|x| x.h == h) else {
            return true;
        };
        // Ease out: fast start, soft landing.
        let t = (f[i].start.elapsed().as_secs_f32() * 1000.0 / f[i].ms).min(1.0);
        let e = 1.0 - (1.0 - t) * (1.0 - t);
        SetLayeredWindowAttributes(h, 0, (e * 255.0) as u8, LWA_ALPHA);
        if t >= 1.0 {
            let x = f.remove(i);
            if x.added {
                let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
                SetWindowLongW(h, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
            }
            return true;
        }
        false
    });
    if done {
        KillTimer(h, FADE_TIMER);
    }
}
