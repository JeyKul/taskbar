//! Master volume via Core Audio (COM, `windows` crate) and the W7-style slider flyout.
//! Change notifications come from the audio service on its own thread and are
//! posted to the bar as WM_VOLCHANGED; no polling.

use common::wide;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect, InvalidateRect, SetBkMode,
    SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, LoadCursorW, PostMessageW, RegisterClassExW,
    SetForegroundWindow, ShowWindow, IDC_ARROW, SW_SHOW, WM_ACTIVATE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_USER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

pub const WM_VOLCHANGED: u32 = WM_USER + 2;
const STEP: f32 = 0.02;

#[windows::core::implement(IAudioEndpointVolumeCallback)]
struct VolCb(isize);

impl IAudioEndpointVolumeCallback_Impl for VolCb_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        unsafe { PostMessageW(self.0 as HWND, WM_VOLCHANGED, 0, 0) };
        let f = FLYOUT.load(Ordering::Relaxed);
        if f != 0 {
            unsafe { InvalidateRect(f as HWND, null(), 0) };
        }
        Ok(())
    }
}

struct Volume {
    ep: IAudioEndpointVolume,
    cb: IAudioEndpointVolumeCallback,
}

impl Drop for Volume {
    fn drop(&mut self) {
        unsafe {
            let _ = self.ep.UnregisterControlChangeNotify(&self.cb);
        }
    }
}

thread_local! {
    static VOL: RefCell<Option<Volume>> = const { RefCell::new(None) };
}
static FLYOUT: AtomicIsize = AtomicIsize::new(0);

/// (Re)bind to the current default render device. Call on the UI thread (STA).
pub fn open(notify: HWND) {
    let v = unsafe {
        (|| -> windows::core::Result<Volume> {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let dev = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let ep: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None)?;
            let cb: IAudioEndpointVolumeCallback = VolCb(notify as isize).into();
            ep.RegisterControlChangeNotify(&cb)?;
            Ok(Volume { ep, cb })
        })()
    };
    if let Err(e) = &v {
        common::slog!("volume open: {e}");
    }
    VOL.with(|c| *c.borrow_mut() = v.ok());
}

/// (level 0..1, muted), None if no audio device.
pub fn get() -> Option<(f32, bool)> {
    VOL.with(|c| {
        let b = c.borrow();
        let v = b.as_ref()?;
        unsafe {
            let l = v.ep.GetMasterVolumeLevelScalar().ok()?;
            let m = v.ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            Some((l, m))
        }
    })
}

pub fn set(level: f32) {
    VOL.with(|c| {
        if let Some(v) = c.borrow().as_ref() {
            unsafe {
                let _ = v.ep.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), null());
                if level > 0.0 {
                    let _ = v.ep.SetMute(BOOL::from(false), null());
                }
            }
        }
    });
}

pub fn step(up: bool) {
    if let Some((l, _)) = get() {
        set(l + if up { STEP } else { -STEP });
    }
}

thread_local! {
    static WHEEL_ACC: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Mouse wheel: one STEP per WHEEL_DELTA (120). Keeps the remainder for
/// high-resolution wheels/touchpads; multi-notch deltas are not lost.
pub fn wheel(wp: WPARAM) {
    let delta = ((wp >> 16) & 0xffff) as u16 as i16 as i32;
    let notches = WHEEL_ACC.with(|a| {
        let t = a.get() + delta;
        a.set(t % 120);
        t / 120
    });
    if notches != 0 {
        if let Some((l, _)) = get() {
            set(l + STEP * notches as f32);
        }
    }
}

pub fn toggle_mute() {
    let Some((_, m)) = get() else { return };
    VOL.with(|c| {
        if let Some(v) = c.borrow().as_ref() {
            unsafe {
                let _ = v.ep.SetMute(BOOL::from(!m), null());
            }
        }
    });
}

pub fn text() -> String {
    match get() {
        Some((_, true)) => "Speakers: muted".into(),
        Some((l, false)) => format!("Speakers: {}%", (l * 100.0).round() as i32),
        None => "No audio device".into(),
    }
}

// ---- flyout ----

const FW: i32 = 64;
const FH: i32 = 250;

fn px(h: HWND, v: i32) -> i32 {
    v * unsafe { GetDpiForWindow(h) }.max(96) as i32 / 96
}

/// Track rect inside the flyout client area.
fn track(h: HWND) -> RECT {
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut rc) };
    let cx = (rc.left + rc.right) / 2;
    RECT { left: cx - px(h, 3), top: rc.top + px(h, 36), right: cx + px(h, 3), bottom: rc.bottom - px(h, 52) }
}

fn mute_rect(h: HWND) -> RECT {
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(h, &mut rc) };
    RECT { left: rc.left, top: rc.bottom - px(h, 44), right: rc.right, bottom: rc.bottom - px(h, 8) }
}

fn level_at(h: HWND, y: i32) -> f32 {
    let t = track(h);
    1.0 - (y - t.top) as f32 / (t.bottom - t.top).max(1) as f32
}

fn fill(dc: windows_sys::Win32::Graphics::Gdi::HDC, r: &RECT, c: u32) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, r, b);
        DeleteObject(b);
    }
}

unsafe extern "system" fn flyout_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let y = ((lp >> 16) & 0xffff) as u16 as i16 as i32;
    match m {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(h, &mut rc);
            fill(dc, &rc, 0x00F0_F0F0);
            let b = CreateSolidBrush(0x00AA_A096);
            FrameRect(dc, &rc, b);
            DeleteObject(b);
            let (l, muted) = get().unwrap_or((0.0, true));
            let t = track(h);
            fill(dc, &t, 0x00D2_CDC8);
            let fy = t.bottom - ((t.bottom - t.top) as f32 * l) as i32;
            fill(dc, &RECT { top: fy, ..t }, if muted { 0x0099_9999 } else { 0x00FF_9933 });
            let th = px(h, 8);
            let thumb = RECT { left: t.left - px(h, 8), top: fy - th / 2, right: t.right + px(h, 8), bottom: fy + th / 2 };
            fill(dc, &thumb, 0x00FF_FFFF);
            let b = CreateSolidBrush(0x0070_6A64);
            FrameRect(dc, &thumb, b);
            DeleteObject(b);
            SetBkMode(dc, TRANSPARENT as _);
            SetTextColor(dc, 0x0020_2020);
            let s = wide(&format!("{}", (l * 100.0).round() as i32));
            let mut tr = RECT { bottom: rc.top + px(h, 30), ..rc };
            DrawTextW(dc, s.as_ptr(), -1, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            crate::sys::draw_speaker(dc, &mute_rect(h), px(h, 24), l, muted, 0x0040_4040);
            EndPaint(h, &ps);
            return 0;
        }
        WM_LBUTTONDOWN => {
            let mr = mute_rect(h);
            if y >= mr.top {
                toggle_mute();
            } else {
                SetCapture(h);
                set(level_at(h, y));
            }
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_MOUSEMOVE if wp & 0x0001 != 0 => {
            set(level_at(h, y));
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            return 0;
        }
        WM_MOUSEWHEEL => {
            wheel(wp);
            InvalidateRect(h, null(), 0);
            return 0;
        }
        WM_KEYDOWN if wp == 0x1B => {
            DestroyWindow(h);
            return 0;
        }
        // Click anywhere else deactivates us: close like W7.
        WM_ACTIVATE if wp & 0xffff == 0 => {
            DestroyWindow(h);
            return 0;
        }
        WM_DESTROY => {
            FLYOUT.store(0, Ordering::Relaxed);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, m, wp, lp)
}

/// Show the slider above (`above`) or below the anchor point (screen coords, center x).
pub fn flyout(x: i32, y: i32, above: bool, dpi: u32) {
    let old = FLYOUT.load(Ordering::Relaxed);
    if old != 0 {
        unsafe { DestroyWindow(old as HWND) };
        return; // second click on the icon closes it
    }
    unsafe {
        let class = wide("Tb_VolumeFlyout");
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(flyout_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc); // fails harmlessly when already registered
        let (w, hgt) = (FW * dpi as i32 / 96, FH * dpi as i32 / 96);
        let top = if above { y - hgt } else { y };
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            null(),
            WS_POPUP,
            x - w / 2,
            top,
            w,
            hgt,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return;
        }
        FLYOUT.store(h as isize, Ordering::Relaxed);
        common::anim::fade_in(h, 120);
        ShowWindow(h, SW_SHOW);
        SetForegroundWindow(h);
    }
}
