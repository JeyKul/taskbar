//! Network adapters that are up (IP Helper).

use crate::pwstr;
use std::ptr::null_mut;

pub struct Adapter {
    pub name: String,
    pub kind: &'static str,
    pub desc: String,
    pub ip: String,
    pub speed: String,
    pub mac: String,
    /// Has a default gateway (carries internet traffic).
    pub main: bool,
}

impl Adapter {
    pub fn sub(&self) -> String {
        let mut parts = vec![if self.main {
            "Connected".to_string()
        } else {
            "No gateway".to_string()
        }];
        for s in [&self.ip, &self.speed] {
            if !s.is_empty() {
                parts.push(s.clone());
            }
        }
        parts.join("  \u{00B7}  ")
    }
}

fn speed(bps: u64) -> String {
    match bps {
        0 | u64::MAX => String::new(),
        b if b >= 1_000_000_000 => format!("{} Gbps", b as f64 / 1e9),
        b => format!("{} Mbps", b / 1_000_000),
    }
}

/// Up adapters with a gateway, or physical (Ethernet / Wi-Fi) ones; main first.
pub fn adapters() -> Vec<Adapter> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe {
            GetAdaptersAddresses(
                2,
                0x2 | 0x4 | 0x8 | 0x80,
                null_mut(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if r == 0 {
            break;
        }
        if r != 111 {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !p.is_null() {
        let a = unsafe { &*p };
        p = a.Next;
        if a.OperStatus != 1 || a.IfType == 24 || a.IfType == 131 {
            continue;
        }
        let gw = !a.FirstGatewayAddress.is_null();
        let desc = pwstr(a.Description);
        let virt =
            desc.contains("Virtual") || desc.contains("Hyper-V") || desc.contains("Loopback");
        if !gw && (virt || (a.IfType != 6 && a.IfType != 71)) {
            continue;
        }
        let mut ip = String::new();
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() && ip.is_empty() {
            let sa = unsafe { (*u).Address.lpSockaddr };
            if !sa.is_null() && unsafe { (*sa).sa_family } == 2 {
                let b = unsafe { &(*sa).sa_data };
                ip = format!(
                    "{}.{}.{}.{}",
                    b[2] as u8, b[3] as u8, b[4] as u8, b[5] as u8
                );
            }
            u = unsafe { (*u).Next };
        }
        let n = (a.PhysicalAddressLength as usize).min(8);
        let mac = a.PhysicalAddress[..n]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join("-");
        out.push(Adapter {
            name: pwstr(a.FriendlyName),
            kind: if a.IfType == 71 { "Wi-Fi" } else { "Ethernet" },
            desc,
            ip,
            speed: speed(a.TransmitLinkSpeed),
            mac,
            main: gw,
        });
    }
    out.sort_by_key(|a| !a.main);
    out
}
