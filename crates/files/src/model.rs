//! Folder contents: enumeration (worker thread), sorting, display text, icons.

use common::wide;
use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Globalization::{
    GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileTimeToLocalFileTime, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    GetVolumeInformationW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_SYSTEM,
};
use windows_sys::Win32::System::Time::FileTimeToSystemTime;
use windows_sys::Win32::UI::Shell::{
    SHGetFileInfoW, StrCmpLogicalW, SHFILEINFOW, SHGFI_SYSICONINDEX, SHGFI_TYPENAME,
    SHGFI_USEFILEATTRIBUTES,
};

/// Prefix of an error text that means "log on first" (network paths).
pub const AUTH: &str = "\u{1}auth\u{1}";

/// Access denied, bad password, not authenticated, guest access blocked.
pub fn is_auth(code: u32) -> bool {
    matches!(code, 5 | 86 | 1326 | 1244 | 1272 | 2202)
}

pub struct Entry {
    pub name: String,
    /// NUL-terminated wide name (display, StrCmpLogicalW).
    pub w: Vec<u16>,
    pub dir: bool,
    pub size: u64,
    pub mtime: u64,
    pub attrs: u32,
    /// System image list index, -1 = not loaded yet.
    pub icon: i32,
    /// Drives only: total/free bytes and type text.
    pub drive: Option<(u64, u64, &'static str)>,
}

impl Entry {
    fn new(name: String, dir: bool, size: u64, mtime: u64, attrs: u32) -> Entry {
        let w = wide(&name);
        Entry {
            name,
            w,
            dir,
            size,
            mtime,
            attrs,
            icon: -1,
            drive: None,
        }
    }
    /// A share of a server (`\\host`).
    pub fn share(name: String) -> Entry {
        Entry::new(name, true, 0, 0, FILE_ATTRIBUTE_DIRECTORY)
    }
    /// An item of a remote (FTP) folder.
    pub fn remote(name: String, dir: bool, size: u64, mtime: u64) -> Entry {
        Entry::new(
            name,
            dir,
            size,
            mtime,
            if dir {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            },
        )
    }
    /// Name as shown: without the extension when extensions are hidden (files only).
    pub fn display(&self, ext: bool) -> &str {
        if ext || self.dir || self.drive.is_some() {
            return &self.name;
        }
        match self.name.rfind('.') {
            Some(i) if i > 0 => &self.name[..i],
            _ => &self.name,
        }
    }
    pub fn hidden(&self) -> bool {
        self.attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
    }
}

/// Full path of an entry in folder `dir` (empty = Computer: entry names are drive roots).
pub fn join(dir: &Path, e: &Entry) -> PathBuf {
    if crate::net::is_ftp(dir) {
        return crate::net::ftp_join(dir, &e.name);
    }
    if dir.as_os_str().is_empty() {
        PathBuf::from(format!(
            "{}\\",
            &e.name[e.name.len().saturating_sub(3)..e.name.len().saturating_sub(1)]
        ))
    } else {
        dir.join(&e.name)
    }
}

/// Lists a folder. Empty path = Computer (drives).
pub fn list(dir: &Path, show_hidden: bool) -> Result<Vec<Entry>, String> {
    if dir.as_os_str().is_empty() {
        return Ok(drives());
    }
    if crate::net::is_ftp(dir) {
        return crate::net::ftp_list(dir);
    }
    if let Some(host) = crate::net::server_of(dir) {
        return crate::net::shares(&host);
    }
    let rd = std::fs::read_dir(dir).map_err(|e| {
        let unc = dir.to_string_lossy().starts_with(r"\\");
        match e.raw_os_error() {
            Some(c) if unc && is_auth(c as u32) => format!("{AUTH}{e}"),
            _ => e.to_string(),
        }
    })?;
    let mut v = Vec::with_capacity(256);
    for e in rd.flatten() {
        let Ok(m) = e.metadata() else { continue }; // from the find data: no extra I/O
        let attrs = m.file_attributes();
        let ent = Entry::new(
            e.file_name().to_string_lossy().into_owned(),
            attrs & FILE_ATTRIBUTE_DIRECTORY != 0,
            m.file_size(),
            m.last_write_time(),
            attrs,
        );
        if show_hidden || !ent.hidden() {
            v.push(ent);
        }
    }
    Ok(v)
}

/// Drive letters and their kind only: no disk I/O, never blocks on a sleeping or
/// disconnected drive. Labels and sizes come later from `drives()` on a worker thread.
pub fn drives_quick() -> Vec<(PathBuf, String)> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| {
            let l = (b'A' + i as u8) as char;
            let root = format!("{l}:\\");
            let rw = wide(&root);
            let kind = match unsafe { GetDriveTypeW(rw.as_ptr()) } {
                2 => "Removable Disk",
                4 => "Network Drive",
                5 => "CD Drive",
                _ => "Local Disk",
            };
            (PathBuf::from(root), format!("{kind} ({l}:)"))
        })
        .collect()
}

/// True if the drive of `p` (a letter path) is no longer there, or its media was removed.
pub fn drive_gone(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return false;
    }
    let i = (b[0].to_ascii_uppercase() - b'A') as u32;
    let mask = unsafe { GetLogicalDrives() };
    if mask & (1 << i) == 0 {
        return true;
    }
    // The letter stays when a CD is ejected or a card pulled: ask whether the drive still
    // has a volume. Only for CD and removable drives (fast "not ready"), never network.
    let root = wide(&format!("{}:\\", b[0].to_ascii_uppercase() as char));
    let t = unsafe { GetDriveTypeW(root.as_ptr()) };
    if t != 2 && t != 5 {
        return false;
    }
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    ok == 0
}

/// Bit per drive letter: CD and removable drives that have a medium in them right now.
/// Asks the drive itself (IOCTL_STORAGE_CHECK_VERIFY2: no spin-up, no file system), with a
/// handle that is closed at once so a USB stick can still be removed safely.
pub fn media_mask() -> u32 {
    use windows_sys::Win32::Storage::FileSystem::CreateFileW;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = 0;
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let l = (b'A' + i as u8) as char;
        let root = wide(&format!("{l}:\\"));
        let t = unsafe { GetDriveTypeW(root.as_ptr()) };
        if t != 2 && t != 5 {
            continue;
        }
        let dev = wide(&format!(r"\\.\{l}:"));
        unsafe {
            let h = CreateFileW(
                dev.as_ptr(),
                0,
                3,
                std::ptr::null(),
                3, /* OPEN_EXISTING */
                0,
                std::ptr::null_mut(),
            );
            if h == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                continue;
            }
            let mut n = 0u32;
            let ok = windows_sys::Win32::System::IO::DeviceIoControl(
                h,
                0x2D_0800,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut n,
                std::ptr::null_mut(),
            );
            windows_sys::Win32::Foundation::CloseHandle(h);
            if ok != 0 {
                out |= 1 << i;
            }
        }
    }
    out
}

/// The file system on drive `l` can be read (disc spun up and mounted).
pub fn volume_ready(l: char) -> bool {
    let root = wide(&format!("{l}:\\"));
    let mut total = 0u64;
    // A volume can answer before it is mounted; its size shows up only once it is.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            root.as_ptr(),
            std::ptr::null_mut(),
            &mut total,
            std::ptr::null_mut(),
        )
    };
    ok != 0 && total > 0
}

/// A CD or removable drive letter that exists but has nothing inserted.
pub fn no_media(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return false;
    }
    let i = (b[0].to_ascii_uppercase() - b'A') as u32;
    let mask = unsafe { GetLogicalDrives() };
    mask & (1 << i) != 0 && drive_gone(p)
}

pub fn drives() -> Vec<Entry> {
    let mask = unsafe { GetLogicalDrives() };
    let mut v = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let rw = wide(&root);
        let mut label = [0u16; 261];
        let has = unsafe {
            GetVolumeInformationW(
                rw.as_ptr(),
                label.as_mut_ptr(),
                261,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        } != 0;
        let n = label.iter().position(|&c| c == 0).unwrap_or(0);
        let kind: &'static str = match unsafe { GetDriveTypeW(rw.as_ptr()) } {
            2 => "Removable Disk",
            4 => "Network Drive",
            5 => "CD Drive",
            _ => "Local Disk",
        };
        let lab = if has && n > 0 {
            String::from_utf16_lossy(&label[..n])
        } else {
            kind.to_string()
        };
        let (mut free, mut total) = (0u64, 0u64);
        unsafe { GetDiskFreeSpaceExW(rw.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
        let mut e = Entry::new(
            format!("{lab} ({}:)", (b'A' + i as u8) as char),
            true,
            total,
            0,
            FILE_ATTRIBUTE_DIRECTORY,
        );
        e.drive = Some((total, free, kind));
        v.push(e);
    }
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Col {
    Name,
    Date,
    Type,
    Size,
}

pub const COLS: [Col; 4] = [Col::Name, Col::Date, Col::Type, Col::Size];

/// Sort indices: folders first, then by column; names in Explorer's logical order.
pub fn sort(all: &[Entry], idx: &mut [usize], col: Col, desc: bool, types: &mut Types) {
    // Computer: hard disks first, then removable, CD, network; each by letter (W7).
    if idx.iter().all(|&i| all[i].drive.is_some()) {
        let key = |e: &Entry| {
            let rank = match e.drive.map(|d| d.2) {
                Some("Local Disk") => 0,
                Some("Removable Disk") => 1,
                Some("CD Drive") => 2,
                _ => 3,
            };
            let letter = e
                .name
                .rsplit_once('(')
                .map(|(_, l)| l.to_string())
                .unwrap_or_default();
            (rank, letter)
        };
        idx.sort_by_key(|&i| key(&all[i]));
        return;
    }
    if col == Col::Type {
        for &i in idx.iter() {
            types.get(&all[i]);
        }
    }
    idx.sort_by(|&a, &b| {
        let (x, y) = (&all[a], &all[b]);
        if x.dir != y.dir {
            return y.dir.cmp(&x.dir);
        }
        let by_name = || unsafe { StrCmpLogicalW(x.w.as_ptr(), y.w.as_ptr()) }.cmp(&0);
        let o = match col {
            Col::Name => by_name(),
            Col::Date => x.mtime.cmp(&y.mtime).then_with(by_name),
            Col::Size => x.size.cmp(&y.size).then_with(by_name),
            Col::Type => types.peek(x).cmp(types.peek(y)).then_with(by_name),
        };
        if desc {
            o.reverse()
        } else {
            o
        }
    });
}

/// "Type" column text, cached per extension.
#[derive(Default)]
pub struct Types(HashMap<String, String>);

fn ext_key(e: &Entry) -> String {
    if e.drive.is_some() {
        return "<drive>".into();
    }
    if e.dir {
        return "<dir>".into();
    }
    Path::new(&e.name)
        .extension()
        .map(|x| x.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

impl Types {
    pub fn get(&mut self, e: &Entry) -> &str {
        if let Some((_, _, k)) = e.drive {
            return k;
        }
        let key = ext_key(e);
        self.0.entry(key).or_insert_with(|| {
            let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
            let attr = if e.dir {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            };
            unsafe {
                SHGetFileInfoW(
                    e.w.as_ptr(),
                    attr,
                    &mut fi,
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
                )
            };
            let n = fi.szTypeName.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&fi.szTypeName[..n])
        })
    }
    fn peek(&self, e: &Entry) -> &str {
        if let Some((_, _, k)) = e.drive {
            return k;
        }
        self.0.get(&ext_key(e)).map(String::as_str).unwrap_or("")
    }
}

/// Icon index in the system image list. Per-file icons (exe, lnk, ...) need the real
/// file; everything else is shared per extension (fast, no disk access).
#[derive(Default)]
pub struct Icons(HashMap<String, i32>);

const OWN_ICON: [&str; 9] = [
    "exe",
    "lnk",
    "ico",
    "url",
    "cpl",
    "msc",
    "scr",
    "appref-ms",
    "msi",
];

impl Icons {
    pub fn get(&mut self, dir: &Path, e: &mut Entry) -> i32 {
        if e.icon >= 0 {
            return e.icon;
        }
        let key = ext_key(e);
        let own = e.drive.is_some() || OWN_ICON.contains(&key.as_str());
        e.icon = if own {
            sys_icon(&join(dir, e), 0, false)
        } else {
            let attr = if e.dir {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            };
            let name = e.name.clone();
            *self
                .0
                .entry(key)
                .or_insert_with(|| sys_icon(Path::new(&name), attr, true))
        };
        e.icon
    }
}

pub fn sys_icon(p: &Path, attr: u32, fake: bool) -> i32 {
    let w = wide(&p.to_string_lossy());
    let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let f = SHGFI_SYSICONINDEX | if fake { SHGFI_USEFILEATTRIBUTES } else { 0 };
    unsafe {
        SHGetFileInfoW(
            w.as_ptr(),
            attr,
            &mut fi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            f,
        )
    };
    fi.iIcon
}

/// Explorer-style size: "0 KB" .. "1,234 KB" for files (rounded up), GB/TB for drives.
pub fn fmt_size_kb(b: u64) -> String {
    let kb = b.div_ceil(1024);
    format!("{} KB", group(kb))
}

pub fn fmt_bytes(b: u64) -> String {
    let u = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < u.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{} bytes", group(b))
    } else if v < 10.0 {
        format!("{v:.2} {}", u[i])
    } else if v < 100.0 {
        format!("{v:.1} {}", u[i])
    } else {
        format!("{v:.0} {}", u[i])
    }
}

pub fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// Local date + time in the user's locale.
pub fn fmt_time(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    let utc = FILETIME {
        dwLowDateTime: ft as u32,
        dwHighDateTime: (ft >> 32) as u32,
    };
    let mut l = utc;
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        FileTimeToLocalFileTime(&utc, &mut l);
        FileTimeToSystemTime(&l, &mut st);
    }
    let mut d = [0u16; 64];
    let mut t = [0u16; 64];
    let dn = unsafe {
        GetDateFormatEx(
            std::ptr::null(),
            DATE_SHORTDATE,
            &st,
            std::ptr::null(),
            d.as_mut_ptr(),
            64,
            std::ptr::null(),
        )
    };
    let tn = unsafe {
        GetTimeFormatEx(
            std::ptr::null(),
            TIME_NOSECONDS,
            &st,
            std::ptr::null(),
            t.as_mut_ptr(),
            64,
        )
    };
    format!(
        "{} {}",
        String::from_utf16_lossy(&d[..(dn.max(1) - 1) as usize]),
        String::from_utf16_lossy(&t[..(tn.max(1) - 1) as usize])
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(fmt_size_kb(0), "0 KB");
        assert_eq!(fmt_size_kb(1), "1 KB");
        assert_eq!(fmt_size_kb(1_500_000), "1.465 KB");
        assert_eq!(group(1234567), "1.234.567");
        assert_eq!(fmt_bytes(512), "512 bytes");
        assert_eq!(fmt_bytes(1536), "1.50 KB");
    }

    #[test]
    fn logical_sort_dirs_first() {
        let mut v = vec![
            Entry::new("file10.txt".into(), false, 1, 0, 0),
            Entry::new("file2.txt".into(), false, 1, 0, 0),
            Entry::new("zdir".into(), true, 0, 0, 16),
        ];
        v[2].attrs = FILE_ATTRIBUTE_DIRECTORY;
        let mut idx: Vec<usize> = (0..3).collect();
        sort(&v, &mut idx, Col::Name, false, &mut Types::default());
        assert_eq!(idx, vec![2, 1, 0]);
    }

    #[test]
    fn drive_join() {
        let mut e = Entry::new("Local Disk (C:)".into(), true, 0, 0, 16);
        e.drive = Some((0, 0, "Local Disk"));
        assert_eq!(join(Path::new(""), &e), PathBuf::from("C:\\"));
    }
}
