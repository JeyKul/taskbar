//! Small registry helpers (strings and DWORDs).

use crate::{pwstr, wide};
use std::ptr::null_mut;
use windows_sys::Win32::System::Registry::*;

pub fn sz(root: HKEY, key: &str, val: &str) -> String {
    let (k, v) = (wide(key), wide(val));
    let mut b = vec![0u16; 1024];
    let mut n = (b.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            null_mut(),
            b.as_mut_ptr() as _,
            &mut n,
        )
    };
    if r != 0 {
        return String::new();
    }
    pwstr(b.as_ptr())
}

pub fn dw(root: HKEY, key: &str, val: &str) -> Option<u32> {
    let (k, v) = (wide(key), wide(val));
    let mut d = 0u32;
    let mut n = 4u32;
    let r = unsafe {
        RegGetValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut d as *mut u32 as _,
            &mut n,
        )
    };
    (r == 0).then_some(d)
}

pub fn set_dw(root: HKEY, key: &str, val: &str, d: u32) -> bool {
    let (k, v) = (wide(key), wide(val));
    unsafe {
        RegSetKeyValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            REG_DWORD,
            &d as *const u32 as _,
            4,
        ) == 0
    }
}

pub fn set_sz(root: HKEY, key: &str, val: &str, s: &str) -> bool {
    let (k, v, w) = (wide(key), wide(val), wide(s));
    unsafe {
        RegSetKeyValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            REG_SZ,
            w.as_ptr() as _,
            (w.len() * 2) as u32,
        ) == 0
    }
}

pub fn set_bin(root: HKEY, key: &str, val: &str, data: &[u8]) -> bool {
    let (k, v) = (wide(key), wide(val));
    unsafe {
        RegSetKeyValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            REG_BINARY,
            data.as_ptr() as _,
            data.len() as u32,
        ) == 0
    }
}

pub fn bin(root: HKEY, key: &str, val: &str) -> Option<Vec<u8>> {
    let (k, v) = (wide(key), wide(val));
    let mut b = vec![0u8; 256];
    let mut n = b.len() as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            b.as_mut_ptr() as _,
            &mut n,
        )
    };
    (r == 0).then(|| {
        b.truncate(n as usize);
        b
    })
}

pub fn delete(root: HKEY, key: &str, val: &str) -> bool {
    let (k, v) = (wide(key), wide(val));
    unsafe { RegDeleteKeyValueW(root, k.as_ptr(), v.as_ptr()) == 0 }
}

/// Names of the subkeys of a key.
pub fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let k = wide(key);
    let mut h: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(root, k.as_ptr(), 0, KEY_READ, &mut h) } != 0 {
        return out;
    }
    let mut i = 0;
    loop {
        let mut b = [0u16; 256];
        let mut n = b.len() as u32;
        if unsafe {
            RegEnumKeyExW(
                h,
                i,
                b.as_mut_ptr(),
                &mut n,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        } != 0
        {
            break;
        }
        out.push(String::from_utf16_lossy(&b[..n as usize]));
        i += 1;
    }
    unsafe { RegCloseKey(h) };
    out
}

/// Names of the values of a key.
pub fn values(root: HKEY, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let k = wide(key);
    let mut h: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(root, k.as_ptr(), 0, KEY_READ, &mut h) } != 0 {
        return out;
    }
    let mut i = 0;
    loop {
        let mut b = [0u16; 512];
        let mut n = b.len() as u32;
        if unsafe {
            RegEnumValueW(
                h,
                i,
                b.as_mut_ptr(),
                &mut n,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        } != 0
        {
            break;
        }
        out.push(String::from_utf16_lossy(&b[..n as usize]));
        i += 1;
    }
    unsafe { RegCloseKey(h) };
    out
}
