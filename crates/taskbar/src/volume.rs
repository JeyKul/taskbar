//! Master volume via Core Audio (COM, `windows` crate) and the W7-style slider flyout.
//! Change notifications come from the audio service on its own thread and are
//! posted to the bar as WM_VOLCHANGED; no polling.

use std::cell::RefCell;
use std::ptr::null;
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator, AUDIO_VOLUME_NOTIFICATION_DATA,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows_sys::Win32::Foundation::{HWND, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_USER};
pub const WM_VOLCHANGED: u32 = WM_USER + 2;
const STEP: f32 = 0.02;

#[windows::core::implement(IAudioEndpointVolumeCallback)]
struct VolCb(isize);

impl IAudioEndpointVolumeCallback_Impl for VolCb_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        unsafe { PostMessageW(self.0 as HWND, WM_VOLCHANGED, 0, 0) };
        crate::flyout::poke();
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
                let _ =
                    v.ep.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), null());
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
