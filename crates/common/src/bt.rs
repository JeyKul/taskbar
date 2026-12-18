//! Bluetooth (bthprops): radio present, paired/nearby devices, pair, remove.

use std::ptr::null_mut;
use windows_sys::Win32::Devices::Bluetooth::*;

/// A Bluetooth radio is present and on (Windows hides off radios from this API).
pub fn radio() -> bool {
    let p = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut radio = null_mut();
    let f = unsafe { BluetoothFindFirstRadio(&p, &mut radio) };
    if f.is_null() {
        return false;
    }
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(radio);
        BluetoothFindRadioClose(f);
    }
    true
}

#[derive(Clone)]
pub struct Dev {
    pub name: String,
    pub addr: u64,
    pub connected: bool,
    pub paired: bool,
    /// Class of device, major class (bits 8..12): 1 computer, 2 phone, 4 audio, 5 peripheral.
    pub major: u32,
}

/// Paired devices, plus (with `inquiry`) devices in pairing mode nearby. The inquiry
/// blocks ~5 s: call it off the UI thread.
pub fn devices(inquiry: bool) -> Vec<Dev> {
    let mut out: Vec<Dev> = Vec::new();
    unsafe {
        let mut q: BLUETOOTH_DEVICE_SEARCH_PARAMS = std::mem::zeroed();
        q.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
        q.fReturnAuthenticated = 1;
        q.fReturnRemembered = 1;
        q.fReturnConnected = 1;
        if inquiry {
            q.fReturnUnknown = 1;
            q.fIssueInquiry = 1;
            q.cTimeoutMultiplier = 4; // 4 x 1.28 s
        }
        let mut d: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
        d.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        let f = BluetoothFindFirstDevice(&q, &mut d);
        if f.is_null() {
            return out;
        }
        loop {
            let n = d
                .szName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(d.szName.len());
            let name = String::from_utf16_lossy(&d.szName[..n]);
            let addr = d.Address.Anonymous.ullLong;
            if !name.is_empty() && !out.iter().any(|o| o.addr == addr) {
                out.push(Dev {
                    name,
                    addr,
                    connected: d.fConnected != 0,
                    paired: d.fAuthenticated != 0 || d.fRemembered != 0,
                    major: (d.ulClassofDevice >> 8) & 0x1F,
                });
            }
            if BluetoothFindNextDevice(f, &mut d) == 0 {
                break;
            }
        }
        BluetoothFindDeviceClose(f);
    }
    out.sort_by_key(|d| (!d.connected, !d.paired, d.name.to_lowercase()));
    out
}

/// Any paired device connected right now (cheap: no inquiry).
pub fn any_connected() -> bool {
    devices(false).iter().any(|d| d.connected)
}

/// Pair with a found device the way Windows Settings does (WinRT pairing: Windows shows
/// its own confirm/PIN prompt, then installs and connects the device's services).
/// Classic devices first, then Bluetooth LE; the old bthprops dialog as last resort.
/// Runs on its own thread; done(paired) is called there when it ends.
pub fn pair(addr: u64, done: impl FnOnce(bool) + Send + 'static) {
    std::thread::spawn(move || {
        use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
        use windows::Devices::Enumeration::{DeviceInformation, DevicePairingResultStatus};
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_MULTITHREADED,
            );
        }
        let run = |info: windows::core::Result<DeviceInformation>| -> windows::core::Result<bool> {
            let p = info?.Pairing()?;
            if p.IsPaired()? {
                return Ok(true);
            }
            let s = p.PairAsync()?.get()?.Status()?;
            crate::slog!("bt pair {addr:012X}: {}", s.0);
            Ok(s == DevicePairingResultStatus::Paired
                || s == DevicePairingResultStatus::AlreadyPaired)
        };
        let classic = || {
            BluetoothDevice::FromBluetoothAddressAsync(addr)?
                .get()?
                .DeviceInformation()
        };
        let le = || {
            BluetoothLEDevice::FromBluetoothAddressAsync(addr)?
                .get()?
                .DeviceInformation()
        };
        let ok = match run(classic()) {
            Ok(ok) => ok,
            Err(_) => match run(le()) {
                Ok(ok) => ok,
                Err(e) => {
                    crate::slog!("bt pair winrt: {e}; legacy dialog");
                    unsafe {
                        let mut d: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
                        d.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
                        d.Address.Anonymous.ullLong = addr;
                        BluetoothAuthenticateDeviceEx(
                            null_mut(),
                            null_mut(),
                            &mut d,
                            null_mut(),
                            MITMProtectionNotRequiredGeneralBonding,
                        ) == 0
                    }
                }
            },
        };
        done(ok);
    });
}

/// Remove (unpair) a device. Returns true on success.
pub fn remove(addr: u64) -> bool {
    let a = BLUETOOTH_ADDRESS {
        Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: addr },
    };
    let r = unsafe { BluetoothRemoveDevice(&a) };
    crate::slog!("bt remove: {r}");
    r == 0
}

/// Glyph (Segoe Fluent Icons) for a device class.
pub fn glyph(major: u32) -> char {
    match major {
        1 => '\u{E7F8}',
        2 => '\u{E8EA}',
        4 => '\u{E7F6}',
        5 => '\u{E765}',
        _ => '\u{E702}',
    }
}
