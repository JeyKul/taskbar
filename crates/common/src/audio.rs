//! Audio devices, default device, master volume and per-app volume (Core Audio).
//! Shared by the taskbar mixer flyout and the Settings Sound page. COM must be initialised.

use std::ffi::c_void;
use std::ptr::null;
use windows::core::{Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eMultimedia, eRender, AudioSessionStateExpired, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};

mod policy {
    #![allow(non_snake_case)]
    use super::*;
    /// Undocumented but stable since Vista: the only way to change the default device.
    #[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: windows::core::IUnknown {
        fn GetMixFormat(&self, a: PCWSTR, b: *mut *mut c_void) -> HRESULT;
        fn GetDeviceFormat(&self, a: PCWSTR, b: i32, c: *mut *mut c_void) -> HRESULT;
        fn ResetDeviceFormat(&self, a: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(&self, a: PCWSTR, b: *mut c_void, c: *mut c_void) -> HRESULT;
        fn GetProcessingPeriod(&self, a: PCWSTR, b: i32, c: *mut i64, d: *mut i64) -> HRESULT;
        fn SetProcessingPeriod(&self, a: PCWSTR, b: *mut i64) -> HRESULT;
        fn GetShareMode(&self, a: PCWSTR, b: *mut c_void) -> HRESULT;
        fn SetShareMode(&self, a: PCWSTR, b: *mut c_void) -> HRESULT;
        fn GetPropertyValue(&self, a: PCWSTR, b: *const c_void, c: *mut c_void) -> HRESULT;
        fn SetPropertyValue(&self, a: PCWSTR, b: *const c_void, c: *const c_void) -> HRESULT;
        fn SetDefaultEndpoint(&self, id: PCWSTR, role: i32) -> HRESULT;
        fn SetEndpointVisibility(&self, id: PCWSTR, visible: i32) -> HRESULT;
    }
    pub unsafe fn set_default(pc: &IPolicyConfig, id: PCWSTR, role: i32) -> HRESULT {
        pc.SetDefaultEndpoint(id, role)
    }
}
const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

pub struct Device {
    pub id: Vec<u16>,
    pub name: String,
}

/// One app's audio sessions on the default output device.
pub struct AppVol {
    pub name: String,
    vols: Vec<ISimpleAudioVolume>,
}

impl AppVol {
    pub fn level(&self) -> (f32, bool) {
        let v = &self.vols[0];
        unsafe {
            (
                v.GetMasterVolume().unwrap_or(0.0),
                v.GetMute().map(|b| b.as_bool()).unwrap_or(false),
            )
        }
    }
    pub fn set(&self, level: f32) {
        for v in &self.vols {
            unsafe {
                let _ = v.SetMasterVolume(level.clamp(0.0, 1.0), null());
                if level > 0.0 {
                    let _ = v.SetMute(false, null());
                }
            }
        }
    }
    pub fn set_mute(&self, m: bool) {
        for v in &self.vols {
            unsafe {
                let _ = v.SetMute(m, null());
            }
        }
    }
}

unsafe fn dev_id(d: &IMMDevice) -> Vec<u16> {
    let Ok(p) = d.GetId() else { return Vec::new() };
    let v = p.as_wide().to_vec();
    CoTaskMemFree(Some(p.0 as *const c_void));
    v
}

unsafe fn dev_name(d: &IMMDevice) -> String {
    d.OpenPropertyStore(STGM_READ)
        .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
        .map(|v| {
            v.to_string()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .replace("( ", "(")
                .replace(" )", ")")
        })
        .unwrap_or_else(|_| "Audio device".into())
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Active output (or input) devices and the id of the default one.
pub fn devices(capture: bool) -> (Vec<Device>, Vec<u16>) {
    let flow = if capture { eCapture } else { eRender };
    let mut out = Vec::new();
    let mut def = Vec::new();
    let r = unsafe {
        (|| -> windows::core::Result<()> {
            let en = enumerator()?;
            let col = en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..col.GetCount()? {
                let d = col.Item(i)?;
                out.push(Device {
                    id: dev_id(&d),
                    name: dev_name(&d),
                });
            }
            def = dev_id(&en.GetDefaultAudioEndpoint(flow, eMultimedia)?);
            Ok(())
        })()
    };
    if let Err(e) = r {
        crate::slog!("audio devices: {e}");
    }
    (out, def)
}

/// Make a device the default for all roles (console, multimedia, communications).
pub fn set_default(id: &[u16]) {
    let mut z = id.to_vec();
    z.push(0);
    unsafe {
        match CoCreateInstance::<_, policy::IPolicyConfig>(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL) {
            Ok(pc) => {
                for role in 0..3 {
                    let _ = policy::set_default(&pc, PCWSTR(z.as_ptr()), role);
                }
            }
            Err(e) => crate::slog!("policy config: {e}"),
        }
    }
}

fn process_name(pid: u32) -> String {
    let p = crate::shell::exe_of(pid);
    if p.is_empty() {
        return format!("Process {pid}");
    }
    let stem = std::path::Path::new(&p)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(p);
    let mut c = stem.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Apps playing on the default output device, by name; System sounds last.
pub fn sessions() -> Vec<AppVol> {
    let mut apps: Vec<AppVol> = Vec::new();
    let r = unsafe {
        (|| -> windows::core::Result<()> {
            let d = enumerator()?.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let sm: IAudioSessionManager2 = d.Activate(CLSCTX_ALL, None)?;
            let se = sm.GetSessionEnumerator()?;
            for i in 0..se.GetCount()? {
                let Ok(c) = se.GetSession(i) else { continue };
                if c.GetState()
                    .map(|s| s == AudioSessionStateExpired)
                    .unwrap_or(true)
                {
                    continue;
                }
                let Ok(c2) = c.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let Ok(v) = c.cast::<ISimpleAudioVolume>() else {
                    continue;
                };
                let name = if c2.IsSystemSoundsSession() == HRESULT(0) {
                    "System sounds".to_string()
                } else {
                    process_name(c2.GetProcessId().unwrap_or(0))
                };
                match apps.iter_mut().find(|a| a.name == name) {
                    Some(a) => a.vols.push(v),
                    None => apps.push(AppVol {
                        name,
                        vols: vec![v],
                    }),
                }
            }
            Ok(())
        })()
    };
    if let Err(e) = r {
        crate::slog!("audio sessions: {e}");
    }
    apps.sort_by_key(|a| (a.name == "System sounds", a.name.to_lowercase()));
    apps
}

/// Volume of the default output (or input) device.
pub fn endpoint(capture: bool) -> Option<IAudioEndpointVolume> {
    unsafe {
        let d = enumerator()
            .ok()?
            .GetDefaultAudioEndpoint(if capture { eCapture } else { eRender }, eMultimedia)
            .ok()?;
        d.Activate(CLSCTX_ALL, None).ok()
    }
}

pub fn level(capture: bool) -> Option<(f32, bool)> {
    let e = endpoint(capture)?;
    unsafe {
        Some((
            e.GetMasterVolumeLevelScalar().ok()?,
            e.GetMute().ok()?.as_bool(),
        ))
    }
}

pub fn set_level(capture: bool, v: f32) {
    if let Some(e) = endpoint(capture) {
        unsafe {
            let _ = e.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), null());
            if v > 0.0 {
                let _ = e.SetMute(false, null());
            }
        }
    }
}

pub fn set_mute(capture: bool, m: bool) {
    if let Some(e) = endpoint(capture) {
        unsafe {
            let _ = e.SetMute(m, null());
        }
    }
}
