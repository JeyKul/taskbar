//! PC summary for the Home page: name, model, OS, CPU, RAM, GPU, system drive, uptime.
//! Registry and plain Win32 only (no WMI): all of it takes a few milliseconds.

use common::wide;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW, GetSystemInfo, GetTickCount64,
    GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};

#[derive(Default, Clone)]
pub struct Specs {
    pub name: String,
    pub model: String,
    pub os: String,
    pub version: String,
    pub cpu: String,
    pub ram: String,
    pub gpu: String,
    pub disk: String,
    pub uptime: String,
}

fn reg_sz(key: &str, val: &str) -> String {
    let (k, v) = (wide(key), wide(val));
    let mut buf = [0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr() as _,
            &mut size,
        )
    };
    if r != 0 {
        return String::new();
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..n]).trim().to_string()
}

fn reg_dw(key: &str, val: &str) -> Option<u32> {
    let (k, v) = (wide(key), wide(val));
    let mut d = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut d as *mut _ as _,
            &mut size,
        )
    };
    (r == 0).then_some(d)
}

pub fn gb(b: u64) -> String {
    let g = b as f64 / (1u64 << 30) as f64;
    if g >= 100.0 {
        format!("{g:.0} GB")
    } else {
        format!("{g:.1} GB")
    }
}

pub fn read() -> Specs {
    let mut s = Specs::default();
    unsafe {
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        if GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &mut n) != 0 {
            s.name = String::from_utf16_lossy(&buf[..n as usize]);
        }
    }
    let bios = r"HARDWARE\DESCRIPTION\System\BIOS";
    let (maker, product) = (
        reg_sz(bios, "SystemManufacturer"),
        reg_sz(bios, "SystemProductName"),
    );
    s.model = [maker, product]
        .into_iter()
        .filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("System manufacturer"))
        .collect::<Vec<_>>()
        .join(" ");

    let cv = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build: u32 = reg_sz(cv, "CurrentBuild").parse().unwrap_or(0);
    let mut os = reg_sz(cv, "ProductName");
    if build >= 22000 {
        os = os.replace("Windows 10", "Windows 11"); // ProductName was never updated for 11
    }
    s.os = os;
    let disp = reg_sz(cv, "DisplayVersion");
    let ubr = reg_dw(cv, "UBR")
        .map(|u| format!(".{u}"))
        .unwrap_or_default();
    s.version = if disp.is_empty() {
        format!("Build {build}{ubr}")
    } else {
        format!("{disp} (build {build}{ubr})")
    };

    let cpu = reg_sz(
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    );
    let mut si: SYSTEM_INFO = unsafe { zeroed() };
    unsafe { GetSystemInfo(&mut si) };
    s.cpu = format!(
        "{} ({} threads)",
        cpu.split_whitespace().collect::<Vec<_>>().join(" "),
        si.dwNumberOfProcessors
    );

    let mut ms: MEMORYSTATUSEX = unsafe { zeroed() };
    ms.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut ms) } != 0 {
        s.ram = format!(
            "{} ({} in use)",
            gb(ms.ullTotalPhys),
            gb(ms.ullTotalPhys - ms.ullAvailPhys)
        );
    }

    let mut gpus: Vec<String> = Vec::new();
    for i in 0..16 {
        let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
        dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) } == 0 {
            break;
        }
        let n = dd.DeviceString.iter().position(|&c| c == 0).unwrap_or(0);
        let g = String::from_utf16_lossy(&dd.DeviceString[..n]);
        if !g.is_empty() && !gpus.contains(&g) {
            gpus.push(g);
        }
    }
    s.gpu = gpus.join(", ");

    let root = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + "\\";
    let (mut free, mut total) = (0u64, 0u64);
    let w = wide(&root);
    if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), null_mut(), &mut total, &mut free) } != 0 {
        s.disk = format!(
            "{} free of {} ({})",
            gb(free),
            gb(total),
            root.trim_end_matches('\\')
        );
    }

    let up = unsafe { GetTickCount64() } / 1000;
    let (d, h, m) = (up / 86400, up / 3600 % 24, up / 60 % 60);
    s.uptime = if d > 0 {
        format!("{d} d {h} h {m} min")
    } else {
        format!("{h} h {m} min")
    };
    s
}

impl Specs {
    pub fn rows(&self) -> [(&'static str, &str); 8] {
        [
            ("Processor", &self.cpu),
            ("Installed RAM", &self.ram),
            ("Graphics", &self.gpu),
            ("Storage", &self.disk),
            ("Edition", &self.os),
            ("Version", &self.version),
            (
                "Device",
                if self.model.is_empty() {
                    "-"
                } else {
                    &self.model
                },
            ),
            ("Up time", &self.uptime),
        ]
    }

    pub fn text(&self) -> String {
        let mut t = format!("Device name\t{}\r\n", self.name);
        for (k, v) in self.rows() {
            t += &format!("{k}\t{v}\r\n");
        }
        t
    }
}
