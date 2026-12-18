//! Wi-Fi via wlanapi: interfaces, radio, networks, scan, connect to saved profiles.
//! Listing networks needs Windows location access; without it callers only scan when the
//! user asks, so Windows' consent prompt is the user's action.

use crate::{pwstr, wide};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::NetworkManagement::WiFi::*;

pub struct Iface {
    pub guid: windows_sys::core::GUID,
    pub connected: bool,
    pub radio_on: bool,
}

#[derive(Clone)]
pub struct Net {
    pub ssid: String,
    pub profile: String,
    pub signal: u32,
    pub secure: bool,
    pub connected: bool,
    pub iface: windows_sys::core::GUID,
}

/// Location access allowed for desktop apps (no prompt when we scan).
pub fn location_allowed() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let base = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\location";
    crate::reg::sz(HKEY_LOCAL_MACHINE, base, "Value") == "Allow"
        && crate::reg::sz(HKEY_CURRENT_USER, base, "Value") == "Allow"
        && crate::reg::sz(HKEY_CURRENT_USER, &format!("{base}\\NonPackaged"), "Value") == "Allow"
}

pub struct Handle(*mut c_void);
impl Handle {
    pub fn open() -> Option<Self> {
        let (mut ver, mut h) = (0u32, null_mut());
        (unsafe { WlanOpenHandle(2, null(), &mut ver, &mut h) } == 0).then_some(Handle(h))
    }

    pub fn ifaces(&self) -> Vec<Iface> {
        let mut out = Vec::new();
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
            if WlanEnumInterfaces(self.0, null(), &mut list) != 0 || list.is_null() {
                return out;
            }
            let n = (*list).dwNumberOfItems as usize;
            for it in std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n) {
                let mut radio_on = true;
                let (mut sz, mut data) = (0u32, null_mut());
                if WlanQueryInterface(
                    self.0,
                    &it.InterfaceGuid,
                    wlan_intf_opcode_radio_state,
                    null(),
                    &mut sz,
                    &mut data,
                    null_mut(),
                ) == 0
                    && !data.is_null()
                {
                    let rs = &*(data as *const WLAN_RADIO_STATE);
                    if rs.dwNumberOfPhys > 0 {
                        radio_on = rs.PhyRadioState[0].dot11SoftwareRadioState
                            == dot11_radio_state_on
                            && rs.PhyRadioState[0].dot11HardwareRadioState == dot11_radio_state_on;
                    }
                    WlanFreeMemory(data);
                }
                out.push(Iface {
                    guid: it.InterfaceGuid,
                    connected: it.isState == wlan_interface_state_connected,
                    radio_on,
                });
            }
            WlanFreeMemory(list as _);
        }
        out
    }

    /// Visible networks, one per SSID, connected first then by signal.
    pub fn networks(&self, ifs: &[Iface], max: usize) -> Vec<Net> {
        let mut out: Vec<Net> = Vec::new();
        for i in ifs.iter().filter(|i| i.radio_on) {
            unsafe {
                let mut nl: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
                if WlanGetAvailableNetworkList(self.0, &i.guid, 0, null(), &mut nl) != 0
                    || nl.is_null()
                {
                    continue;
                }
                let k = (*nl).dwNumberOfItems as usize;
                for w in std::slice::from_raw_parts((*nl).Network.as_ptr(), k) {
                    let len = (w.dot11Ssid.uSSIDLength as usize).min(32);
                    let ssid = String::from_utf8_lossy(&w.dot11Ssid.ucSSID[..len]).into_owned();
                    if ssid.is_empty() {
                        continue;
                    }
                    let connected = w.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
                    let profile = if w.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 {
                        pwstr(w.strProfileName.as_ptr())
                    } else {
                        String::new()
                    };
                    if let Some(o) = out.iter_mut().find(|o| o.ssid == ssid) {
                        o.connected |= connected;
                        o.signal = o.signal.max(w.wlanSignalQuality);
                        if o.profile.is_empty() {
                            o.profile = profile;
                        }
                        continue;
                    }
                    out.push(Net {
                        ssid,
                        profile,
                        signal: w.wlanSignalQuality,
                        secure: w.bSecurityEnabled != 0,
                        connected,
                        iface: i.guid,
                    });
                }
                WlanFreeMemory(nl as _);
            }
        }
        out.sort_by_key(|w| (!w.connected, std::cmp::Reverse(w.signal)));
        out.truncate(max);
        out
    }

    pub fn scan(&self, ifs: &[Iface]) {
        for i in ifs.iter().filter(|i| i.radio_on) {
            unsafe { WlanScan(self.0, &i.guid, null(), null(), null()) };
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WlanCloseHandle(self.0, null()) };
    }
}

/// Connect to a saved network, or disconnect the connected one.
pub fn toggle(w: &Net) {
    let Some(h) = Handle::open() else { return };
    let r = unsafe {
        if w.connected {
            WlanDisconnect(h.0, &w.iface, null())
        } else {
            let p = wide(&w.profile);
            let cp = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: wlan_connection_mode_profile,
                strProfile: p.as_ptr(),
                pDot11Ssid: null_mut(),
                pDesiredBssidList: null_mut(),
                dot11BssType: dot11_BSS_type_any,
                dwFlags: 0,
            };
            WlanConnect(h.0, &w.iface, &cp, null())
        }
    };
    if r != 0 {
        crate::slog!("wlan connect/disconnect: {r}");
    }
}

/// Software radio on/off for every Wi-Fi interface.
pub fn set_radio(on: bool) {
    let Some(h) = Handle::open() else { return };
    for i in h.ifaces() {
        let st = WLAN_PHY_RADIO_STATE {
            dwPhyIndex: 0,
            dot11SoftwareRadioState: if on {
                dot11_radio_state_on
            } else {
                dot11_radio_state_off
            },
            dot11HardwareRadioState: dot11_radio_state_on,
        };
        let r = unsafe {
            WlanSetInterface(
                h.0,
                &i.guid,
                wlan_intf_opcode_radio_state,
                size_of::<WLAN_PHY_RADIO_STATE>() as u32,
                &st as *const _ as _,
                null(),
            )
        };
        if r != 0 {
            crate::slog!("wlan radio: {r}");
        }
    }
}

/// Saved profiles on every interface (name only).
pub fn profiles() -> Vec<String> {
    let mut out = Vec::new();
    let Some(h) = Handle::open() else { return out };
    for i in h.ifaces() {
        unsafe {
            let mut pl: *mut WLAN_PROFILE_INFO_LIST = null_mut();
            if WlanGetProfileList(h.0, &i.guid, null(), &mut pl) != 0 || pl.is_null() {
                continue;
            }
            for p in std::slice::from_raw_parts(
                (*pl).ProfileInfo.as_ptr(),
                (*pl).dwNumberOfItems as usize,
            ) {
                let n = pwstr(p.strProfileName.as_ptr());
                if !out.contains(&n) {
                    out.push(n);
                }
            }
            WlanFreeMemory(pl as _);
        }
    }
    out
}

/// Forget a saved network on every interface.
pub fn forget(profile: &str) {
    let Some(h) = Handle::open() else { return };
    let p = wide(profile);
    for i in h.ifaces() {
        unsafe { WlanDeleteProfile(h.0, &i.guid, p.as_ptr(), null()) };
    }
}
