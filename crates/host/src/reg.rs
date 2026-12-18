//! Registry helpers and shell registration.

use common::{slog, wide};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteValueW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_CREATED_NEW_KEY, REG_OPTION_VOLATILE, REG_SZ,
};

const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    pub fn open(root: HKEY, path: &str, sam: u32) -> Option<Key> {
        let w = wide(path);
        let mut h: HKEY = null_mut();
        (unsafe { RegOpenKeyExW(root, w.as_ptr(), 0, sam, &mut h) } == ERROR_SUCCESS)
            .then_some(Key(h))
    }

    /// All values: (name, type, data).
    pub fn values(&self) -> Vec<(String, u32, Vec<u8>)> {
        let mut out = Vec::new();
        let mut name = vec![0u16; 16384];
        let mut data = vec![0u8; 65536];
        for i in 0.. {
            let mut nl = name.len() as u32;
            let mut dl = data.len() as u32;
            let mut ty = 0u32;
            let r = unsafe {
                RegEnumValueW(
                    self.0,
                    i,
                    name.as_mut_ptr(),
                    &mut nl,
                    null_mut(),
                    &mut ty,
                    data.as_mut_ptr(),
                    &mut dl,
                )
            };
            if r == ERROR_MORE_DATA {
                continue;
            }
            if r != ERROR_SUCCESS {
                if r != ERROR_NO_MORE_ITEMS {
                    slog!("RegEnumValueW: {r}");
                }
                break;
            }
            out.push((
                String::from_utf16_lossy(&name[..nl as usize]),
                ty,
                data[..dl as usize].to_vec(),
            ));
        }
        out
    }

    pub fn get(&self, name: &str) -> Option<(u32, Vec<u8>)> {
        let w = wide(name);
        let (mut ty, mut n) = (0u32, 0u32);
        unsafe {
            if RegQueryValueExW(self.0, w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut n)
                != ERROR_SUCCESS
            {
                return None;
            }
            let mut buf = vec![0u8; n as usize];
            if RegQueryValueExW(
                self.0,
                w.as_ptr(),
                null_mut(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut n,
            ) != ERROR_SUCCESS
            {
                return None;
            }
            buf.truncate(n as usize);
            Some((ty, buf))
        }
    }

    pub fn delete_value(&self, name: &str) -> bool {
        unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) == ERROR_SUCCESS }
    }
}

/// REG_SZ bytes to String (stops at first NUL).
pub fn sz(data: &[u8]) -> String {
    let u: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = u.iter().position(|&c| c == 0).unwrap_or(u.len());
    String::from_utf16_lossy(&u[..end])
}

/// True only for the first host start in this logon (volatile key dies at logoff).
pub fn first_run_this_logon() -> bool {
    let w = wide(r"Software\TaskbarShellVolatile");
    let mut h: HKEY = null_mut();
    let mut disp = 0u32;
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            w.as_ptr(),
            0,
            null(),
            REG_OPTION_VOLATILE,
            KEY_READ,
            null(),
            &mut h,
            &mut disp,
        )
    };
    if r != ERROR_SUCCESS {
        return true;
    }
    unsafe { RegCloseKey(h) };
    disp == REG_CREATED_NEW_KEY
}

/// `HKCU\...\Winlogon\Shell = "<exe>" --shell`
pub fn register() -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        return 1;
    };
    let v = wide(&format!("\"{}\" --shell", exe.display()));
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(WINLOGON).as_ptr(),
            wide("Shell").as_ptr(),
            REG_SZ,
            v.as_ptr().cast(),
            (v.len() * 2) as u32,
        )
    };
    slog!("register shell: {r}");
    (r != ERROR_SUCCESS) as i32
}

pub fn unregister() -> i32 {
    let r = unsafe {
        RegDeleteKeyValueW(
            HKEY_CURRENT_USER,
            wide(WINLOGON).as_ptr(),
            wide("Shell").as_ptr(),
        )
    };
    slog!("unregister shell: {r}");
    (r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND) as i32
}
