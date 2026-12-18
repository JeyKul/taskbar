//! Network locations: SMB shares (browse `\\host`, connect with or without a drive
//! letter), WebDAV drives, and FTP folders (WinINet; browse, download, upload, rename,
//! delete). Credentials go to Windows' Credential Manager, never to our own files:
//! SMB as a domain credential for the host (Windows then uses it by itself), FTP as a
//! generic credential `Taskbar:ftp://user@host`.

use crate::model::Entry;
use common::wide;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{GetLastError, FILETIME};
use windows_sys::Win32::NetworkManagement::WNet::{
    WNetAddConnection2W, WNetCancelConnection2W, CONNECT_UPDATE_PROFILE, NETRESOURCEW,
    RESOURCETYPE_DISK,
};
use windows_sys::Win32::Networking::WinInet::*;
use windows_sys::Win32::Security::Credentials::{
    CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_DOMAIN_PASSWORD, CRED_TYPE_GENERIC,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, WIN32_FIND_DATAW};

pub fn is_ftp(p: &Path) -> bool {
    p.to_string_lossy()
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("ftp://"))
}

/// `\\host` (no share): lists the host's shares.
pub fn server_of(p: &Path) -> Option<String> {
    let s = p.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?.trim_end_matches('\\');
    (!rest.is_empty() && !rest.contains('\\')).then(|| rest.to_string())
}

fn err_text(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

// ---------- SMB ----------

/// Disk shares of `host` (hidden `$` shares left out).
pub fn shares(host: &str) -> Result<Vec<Entry>, String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, MAX_PREFERRED_LENGTH,
    };
    use windows_sys::Win32::Storage::FileSystem::{NetShareEnum, SHARE_INFO_1};
    let server = wide(&format!(r"\\{host}"));
    let mut buf: *mut u8 = null_mut();
    let (mut read, mut total, mut resume) = (0u32, 0u32, 0u32);
    let r = unsafe {
        NetShareEnum(
            server.as_ptr(),
            1,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            &mut resume,
        )
    };
    if r != 0 {
        let pre = if crate::model::is_auth(r) {
            crate::model::AUTH
        } else {
            ""
        };
        return Err(format!("{pre}{}", err_text(r)));
    }
    let mut v = Vec::new();
    unsafe {
        let items = std::slice::from_raw_parts(buf as *const SHARE_INFO_1, read as usize);
        for it in items {
            let name = pwstr(it.shi1_netname);
            if it.shi1_type & 0xFF == 0 && !name.ends_with('$') {
                v.push(Entry::share(name));
            }
        }
        NetApiBufferFree(buf as _);
    }
    Ok(v)
}

unsafe fn pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let n = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// Connects `remote` (`\\host\share` or a WebDAV `https://...` URL). `letter` like "Z:"
/// maps a drive (Windows-wide); None only opens the session. `persist`: reconnect at sign-in.
pub fn connect(
    remote: &str,
    letter: Option<&str>,
    user: &str,
    pass: &str,
    persist: bool,
) -> Result<(), String> {
    let r = wide(remote);
    let l = letter.map(wide);
    let mut nr: NETRESOURCEW = unsafe { std::mem::zeroed() };
    nr.dwType = RESOURCETYPE_DISK;
    nr.lpRemoteName = r.as_ptr() as *mut u16;
    nr.lpLocalName = l.as_ref().map_or(null_mut(), |l| l.as_ptr() as *mut u16);
    let (u, p) = (wide(user), wide(pass));
    let flags = if persist { CONNECT_UPDATE_PROFILE } else { 0 };
    let e = unsafe {
        WNetAddConnection2W(
            &nr,
            if pass.is_empty() { null() } else { p.as_ptr() },
            if user.is_empty() { null() } else { u.as_ptr() },
            flags,
        )
    };
    match e {
        0 => Ok(()),
        1219 => Ok(()), // ERROR_SESSION_CREDENTIAL_CONFLICT: already connected as someone
        _ => Err(err_text(e)),
    }
}

pub fn disconnect(name: &str) -> Result<(), String> {
    let n = wide(name);
    match unsafe { WNetCancelConnection2W(n.as_ptr(), CONNECT_UPDATE_PROFILE, 1) } {
        0 => Ok(()),
        e => Err(err_text(e)),
    }
}

/// Host part of `\\host\...` or `scheme://[user@]host[:port]/...`.
pub fn host_of(url: &str) -> String {
    let s = url.trim_start_matches('\\');
    let s = s.split_once("://").map_or(s, |(_, r)| r);
    let s = s.rsplit_once('@').map_or(s, |(_, r)| r);
    s.split(['\\', '/'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_string()
}

/// Saves a credential: SMB hosts as a Windows domain credential (used automatically by
/// every program, like "Remember my credentials"), anything else as a generic one.
pub fn save_cred(target: &str, smb: bool, user: &str, pass: &str) -> bool {
    let t = wide(target);
    let u = wide(user);
    let blob: Vec<u8> = pass.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut c: CREDENTIALW = unsafe { std::mem::zeroed() };
    c.Type = if smb {
        CRED_TYPE_DOMAIN_PASSWORD
    } else {
        CRED_TYPE_GENERIC
    };
    c.TargetName = t.as_ptr() as *mut u16;
    c.UserName = u.as_ptr() as *mut u16;
    c.CredentialBlobSize = blob.len() as u32;
    c.CredentialBlob = blob.as_ptr() as *mut u8;
    c.Persist = CRED_PERSIST_LOCAL_MACHINE;
    unsafe { CredWriteW(&c, 0) != 0 }
}

/// (user, password) of a generic credential.
pub fn read_cred(target: &str) -> Option<(String, String)> {
    let t = wide(target);
    let mut p: *mut CREDENTIALW = null_mut();
    unsafe {
        if CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) == 0 || p.is_null() {
            return None;
        }
        let c = &*p;
        let user = pwstr(c.UserName);
        let b = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let w: Vec<u16> = b
            .chunks_exact(2)
            .map(|x| u16::from_le_bytes([x[0], x[1]]))
            .collect();
        CredFree(p as _);
        Some((user, String::from_utf16_lossy(&w)))
    }
}

/// Drive letters not in use, Z: first (like Explorer's Map network drive).
pub fn free_letters() -> Vec<String> {
    let used = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    (b'D'..=b'Z')
        .rev()
        .filter(|c| used & (1 << (c - b'A')) == 0)
        .map(|c| format!("{}:", c as char))
        .collect()
}

// ---------- FTP ----------

pub struct Ftp {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Path on the server, always starting with '/'.
    pub path: String,
}

pub fn parse_ftp(url: &str) -> Option<Ftp> {
    let rest = url.get(6..)?.replace('\\', "/");
    let (auth, path) = match rest.find('/') {
        Some(i) => (rest[..i].to_string(), rest[i..].to_string()),
        None => (rest.clone(), "/".into()),
    };
    let (user, hostport) = match auth.rsplit_once('@') {
        Some((u, h)) => (u.to_string(), h.to_string()),
        None => (String::new(), auth),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport, 21),
    };
    if host.is_empty() {
        return None;
    }
    let path = if path.len() > 1 {
        path.trim_end_matches('/').to_string()
    } else {
        path
    };
    Some(Ftp {
        host,
        port,
        user,
        path,
    })
}

impl Ftp {
    /// `ftp://[user@]host[:port]` (no path).
    pub fn root(&self) -> String {
        let u = if self.user.is_empty() {
            String::new()
        } else {
            format!("{}@", self.user)
        };
        let p = if self.port == 21 {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        format!("ftp://{u}{}{p}", self.host)
    }
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.root(), path)
    }
    pub fn cred_target(&self) -> String {
        format!("Taskbar:{}", self.root())
    }
}

/// Child URL of an FTP folder URL.
pub fn ftp_join(dir: &Path, name: &str) -> PathBuf {
    let d = dir.to_string_lossy();
    PathBuf::from(format!("{}/{}", d.trim_end_matches('/'), name))
}

/// Parent FTP URL; None at the server root.
pub fn ftp_parent(p: &Path) -> Option<PathBuf> {
    let f = parse_ftp(&p.to_string_lossy())?;
    if f.path == "/" {
        return None;
    }
    let up = f
        .path
        .rsplit_once('/')
        .map(|(a, _)| if a.is_empty() { "/" } else { a })
        .unwrap_or("/");
    Some(PathBuf::from(f.url(up)))
}

struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { InternetCloseHandle(self.0) };
        }
    }
}

fn last_err() -> String {
    let e = unsafe { GetLastError() };
    if e == ERROR_INTERNET_EXTENDED_ERROR {
        let mut code = 0u32;
        let mut buf = vec![0u16; 1024];
        let mut n = buf.len() as u32;
        unsafe { InternetGetLastResponseInfoW(&mut code, buf.as_mut_ptr(), &mut n) };
        return String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())])
            .trim()
            .to_string();
    }
    match e {
        12014 => "The user name or password is wrong.".into(),
        12007 => "The server name could not be resolved.".into(),
        12029 | 12030 => "Could not connect to the server.".into(),
        12002 => "The server did not answer in time.".into(),
        _ => format!("FTP error {e}"),
    }
}

/// Opens a session (anonymous unless a user is given; the password comes from the
/// credential store).
fn session(f: &Ftp) -> Result<(Handle, Handle), String> {
    let agent = wide("Taskbar Files");
    let inet = Handle(unsafe {
        InternetOpenW(
            agent.as_ptr(),
            INTERNET_OPEN_TYPE_PRECONFIG,
            null(),
            null(),
            0,
        )
    });
    if inet.0.is_null() {
        return Err(last_err());
    }
    let timeout: u32 = 15000;
    unsafe {
        InternetSetOptionW(
            inet.0,
            INTERNET_OPTION_CONNECT_TIMEOUT,
            &timeout as *const u32 as _,
            4,
        )
    };
    let pass = if f.user.is_empty() {
        String::new()
    } else {
        read_cred(&f.cred_target()).map(|c| c.1).unwrap_or_default()
    };
    let (h, u, p) = (wide(&f.host), wide(&f.user), wide(&pass));
    let conn = Handle(unsafe {
        InternetConnectW(
            inet.0,
            h.as_ptr(),
            f.port,
            if f.user.is_empty() {
                null()
            } else {
                u.as_ptr()
            },
            if f.user.is_empty() {
                null()
            } else {
                p.as_ptr()
            },
            INTERNET_SERVICE_FTP,
            INTERNET_FLAG_PASSIVE,
            0,
        )
    });
    if conn.0.is_null() {
        return Err(last_err());
    }
    Ok((inet, conn))
}

fn ft(t: FILETIME) -> u64 {
    (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64
}

pub fn ftp_list(url: &Path) -> Result<Vec<Entry>, String> {
    let f = parse_ftp(&url.to_string_lossy()).ok_or("Not a valid FTP address.")?;
    let (_i, c) = session(&f)?;
    let pat = wide(&format!("{}/*", f.path.trim_end_matches('/')));
    let mut fd: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let find = unsafe { FtpFindFirstFileW(c.0, pat.as_ptr(), &mut fd, INTERNET_FLAG_RELOAD, 0) };
    let mut v = Vec::new();
    if find.is_null() {
        // ERROR_NO_MORE_FILES: empty folder.
        return if unsafe { GetLastError() } == 18 {
            Ok(v)
        } else {
            Err(last_err())
        };
    }
    let find = Handle(find);
    loop {
        let n = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(0);
        let name = String::from_utf16_lossy(&fd.cFileName[..n]);
        if name != "." && name != ".." && !name.is_empty() {
            let dir = fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
            let size = (fd.nFileSizeHigh as u64) << 32 | fd.nFileSizeLow as u64;
            v.push(Entry::remote(name, dir, size, ft(fd.ftLastWriteTime)));
        }
        if unsafe { InternetFindNextFileW(find.0, &mut fd as *mut _ as _) } == 0 {
            break;
        }
    }
    Ok(v)
}

/// Downloads an FTP file to `local`.
pub fn ftp_get(url: &Path, local: &Path) -> Result<(), String> {
    let f = parse_ftp(&url.to_string_lossy()).ok_or("Not a valid FTP address.")?;
    let (_i, c) = session(&f)?;
    let (r, l) = (wide(&f.path), wide(&local.to_string_lossy()));
    if unsafe {
        FtpGetFileW(
            c.0,
            r.as_ptr(),
            l.as_ptr(),
            0,
            0x80,
            FTP_TRANSFER_TYPE_BINARY | INTERNET_FLAG_RELOAD,
            0,
        )
    } == 0
    {
        return Err(last_err());
    }
    Ok(())
}

/// Uploads local files into the FTP folder `dir` (folders are skipped).
pub fn ftp_put(dir: &Path, files: &[PathBuf]) -> Result<(), String> {
    let f = parse_ftp(&dir.to_string_lossy()).ok_or("Not a valid FTP address.")?;
    let (_i, c) = session(&f)?;
    for p in files.iter().filter(|p| p.is_file()) {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (l, r) = (
            wide(&p.to_string_lossy()),
            wide(&format!("{}/{}", f.path.trim_end_matches('/'), name)),
        );
        if unsafe { FtpPutFileW(c.0, l.as_ptr(), r.as_ptr(), FTP_TRANSFER_TYPE_BINARY, 0) } == 0 {
            return Err(last_err());
        }
    }
    Ok(())
}

pub fn ftp_mkdir(url: &Path) -> Result<(), String> {
    let f = parse_ftp(&url.to_string_lossy()).ok_or("Not a valid FTP address.")?;
    let (_i, c) = session(&f)?;
    let r = wide(&f.path);
    if unsafe { FtpCreateDirectoryW(c.0, r.as_ptr()) } == 0 {
        return Err(last_err());
    }
    Ok(())
}

pub fn ftp_rename(url: &Path, new_name: &str) -> Result<PathBuf, String> {
    let f = parse_ftp(&url.to_string_lossy()).ok_or("Not a valid FTP address.")?;
    let (_i, c) = session(&f)?;
    let parent = f.path.rsplit_once('/').map(|(a, _)| a).unwrap_or("");
    let to = format!("{parent}/{new_name}");
    let (a, b) = (wide(&f.path), wide(&to));
    if unsafe { FtpRenameFileW(c.0, a.as_ptr(), b.as_ptr()) } == 0 {
        return Err(last_err());
    }
    Ok(PathBuf::from(f.url(&to)))
}

/// Deletes files and (empty) folders.
pub fn ftp_delete(items: &[(PathBuf, bool)]) -> Result<(), String> {
    let Some(first) = items.first() else {
        return Ok(());
    };
    let f = parse_ftp(&first.0.to_string_lossy()).ok_or("Not a valid FTP address.")?;
    let (_i, c) = session(&f)?;
    for (u, dir) in items {
        let Some(x) = parse_ftp(&u.to_string_lossy()) else {
            continue;
        };
        let r = wide(&x.path);
        let ok = unsafe {
            if *dir {
                FtpRemoveDirectoryW(c.0, r.as_ptr())
            } else {
                FtpDeleteFileW(c.0, r.as_ptr())
            }
        };
        if ok == 0 {
            return Err(last_err());
        }
    }
    Ok(())
}

/// Windows-wide network location (Explorer's "Add a network location"): a folder in
/// `Network Shortcuts` whose target.lnk points at the address. Shows in This PC of
/// Explorer and in every Open/Save dialog.
pub fn add_windows_location(name: &str, url: &str) -> Result<(), String> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellLinkW, SHParseDisplayName, ShellLink};
    let base = PathBuf::from(std::env::var_os("APPDATA").ok_or("No APPDATA")?)
        .join(r"Microsoft\Windows\Network Shortcuts")
        .join(name);
    unsafe {
        let mut pidl = null_mut();
        SHParseDisplayName(&HSTRING::from(url), None, &mut pidl, 0, None)
            .map_err(|e| format!("Windows can't open '{url}': {}", e.message()))?;
        let sl: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        let r = sl.SetIDList(pidl);
        windows::Win32::System::Com::CoTaskMemFree(Some(pidl as _));
        r.map_err(|e| e.message())?;
        std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        let pf: IPersistFile = sl.cast().map_err(|e| e.message())?;
        pf.Save(
            &HSTRING::from(base.join("target.lnk").to_string_lossy().as_ref()),
            true,
        )
        .map_err(|e| e.message())?;
    }
    let ini = "[.ShellClassInfo]\r\nCLSID2={0AFACED1-E828-11D1-9187-B532F1E9575D}\r\nFlags=2\r\n";
    std::fs::write(base.join("desktop.ini"), ini).map_err(|e| e.to_string())?;
    // A "network location" folder is read-only + has desktop.ini (system, hidden).
    let set = |p: &Path, a: u32| unsafe {
        windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(
            wide(&p.to_string_lossy()).as_ptr(),
            a,
        )
    };
    set(&base.join("desktop.ini"), 0x2 | 0x4);
    set(&base, 0x1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ftp_urls() {
        let f = parse_ftp("ftp://jey@nas:2121/a/b/").unwrap();
        assert_eq!(
            (f.host.as_str(), f.port, f.user.as_str(), f.path.as_str()),
            ("nas", 2121, "jey", "/a/b")
        );
        assert_eq!(f.url("/x"), "ftp://jey@nas:2121/x");
        let r = parse_ftp("ftp://host").unwrap();
        assert_eq!((r.path.as_str(), r.port), ("/", 21));
        assert_eq!(
            ftp_parent(Path::new("ftp://h/a/b")).unwrap(),
            PathBuf::from("ftp://h/a")
        );
        assert_eq!(
            ftp_parent(Path::new("ftp://h/a")).unwrap(),
            PathBuf::from("ftp://h/")
        );
        assert!(ftp_parent(Path::new("ftp://h/")).is_none());
        assert_eq!(
            ftp_join(Path::new("ftp://h/"), "x"),
            PathBuf::from("ftp://h/x")
        );
    }
    #[test]
    fn hosts() {
        assert_eq!(host_of(r"\\192.168.1.2\share"), "192.168.1.2");
        assert_eq!(host_of("ftp://u@h:21/x"), "h");
        assert_eq!(server_of(Path::new(r"\\nas")), Some("nas".into()));
        assert_eq!(server_of(Path::new(r"\\nas\share")), None);
    }
}
