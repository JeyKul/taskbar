//! tb-search: instant whole-drive file name search (Everything-style).
//!
//! Runs elevated (volume access) from a logon task that `--install` creates, indexes
//! every fixed NTFS drive from its MFT, follows the USN journals, and answers queries
//! on `\\.\pipe\tb-search` (only the current user and SYSTEM may connect).
//!
//! Protocol: client writes one line `max<TAB>flags<TAB>query`, server writes one path
//! per line (directories end with `\`) and closes. flags: `h` = include hidden/system.
//!
//! Flags: `--install`, `--uninstall`, `--query TEXT` (client, for testing).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod index;

use common::{slog, wide};
use index::Volume;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub const PIPE: &str = r"\\.\pipe\tb-search";
const TASK: &str = "TbSearch";

type Vols = Arc<Vec<Mutex<Volume>>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    common::log::init("search");
    match args.first().map(String::as_str) {
        Some("--install") => std::process::exit(install()),
        Some("--uninstall") => std::process::exit(uninstall()),
        Some("--query") => {
            let q = args[1..].join(" ");
            let t = std::time::Instant::now();
            match common::search::query(&q, 20, false) {
                Some(v) => {
                    for p in &v {
                        println!("{p}");
                    }
                    println!("{} results in {} ms", v.len(), t.elapsed().as_millis());
                }
                None => println!("tb-search is not running"),
            }
            return;
        }
        _ => {}
    }
    let Some(_inst) = common::single_instance("search") else {
        slog!("already running");
        return;
    };
    let vols: Vols = Arc::new(
        index::ntfs_drives()
            .into_iter()
            .filter_map(Volume::open)
            .map(Mutex::new)
            .collect(),
    );
    if vols.is_empty() {
        slog!("nothing to index (not elevated, or no NTFS drive)");
        return;
    }
    for i in 0..vols.len() {
        let v = vols.clone();
        std::thread::spawn(move || follow(v, i));
    }
    serve(vols);
}

/// Applies journal changes of volume `i` as they happen.
fn follow(vols: Vols, i: usize) {
    loop {
        let r = vols[i].lock().unwrap().reader();
        match Volume::wait_changes(r, 2000) {
            Some(buf) => vols[i].lock().unwrap().apply(&buf),
            None => {
                slog!("journal read failed; re-reading volume");
                std::thread::sleep(std::time::Duration::from_secs(5));
                let letter = vols[i].lock().unwrap().letter;
                if let Some(v) = Volume::open(letter) {
                    *vols[i].lock().unwrap() = v;
                }
            }
        }
    }
}

/// Security descriptor: current user + SYSTEM; medium integrity may write
/// (we run elevated, the clients do not).
fn pipe_security() -> Option<(SECURITY_ATTRIBUTES, PSECURITY_DESCRIPTOR)> {
    unsafe {
        let mut tok: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let mut buf = vec![0u8; 256];
        let mut len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenUser,
            buf.as_mut_ptr() as _,
            buf.len() as u32,
            &mut len,
        );
        CloseHandle(tok);
        if ok == 0 {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        let sddl = wide(&format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})S:(ML;;NW;;;ME)"));
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return None;
        }
        Some((
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
            sd,
        ))
    }
}

fn serve(vols: Vols) {
    let Some((sa, _sd)) = pipe_security() else {
        slog!("pipe security failed");
        return;
    };
    let name = wide(PIPE);
    slog!("serving {} volumes", vols.len());
    loop {
        // PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS
        let h = unsafe { CreateNamedPipeW(name.as_ptr(), 3, 0x8, 255, 64 * 1024, 4096, 0, &sa) };
        if h == INVALID_HANDLE_VALUE {
            slog!("CreateNamedPipe failed");
            std::thread::sleep(std::time::Duration::from_secs(1));
            continue;
        }
        let ok = unsafe { ConnectNamedPipe(h, null_mut()) } != 0
            || std::io::Error::last_os_error().raw_os_error() == Some(535); // PIPE_CONNECTED
        if !ok {
            unsafe { CloseHandle(h) };
            continue;
        }
        let v = vols.clone();
        let f = unsafe { std::fs::File::from_raw_handle(h as _) };
        std::thread::spawn(move || {
            let mut f = f;
            let mut req = Vec::new();
            let mut b = [0u8; 1024];
            while !req.contains(&b'\n') && req.len() < 4096 {
                match f.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&b[..n]),
                }
            }
            let req = String::from_utf8_lossy(&req);
            let mut it = req.trim_end_matches(['\r', '\n']).splitn(3, '\t');
            let max = it
                .next()
                .and_then(|m| m.parse().ok())
                .unwrap_or(50usize)
                .min(1000);
            let hidden = it.next().is_some_and(|f| f.contains('h'));
            let q = it.next().unwrap_or("");
            let mut out = String::new();
            for p in search(&v, q, max, hidden) {
                out.push_str(&p);
                out.push('\n');
            }
            let _ = f.write_all(out.as_bytes());
            let _ = f.flush();
            // File drop closes the handle; the client reads to EOF.
        });
    }
}

/// Ranked results: exact name, then prefix, then word start, then anywhere; shorter
/// names first; system/app-data locations last.
fn search(vols: &Vols, q: &str, max: usize, hidden: bool) -> Vec<String> {
    let ql = q.trim().to_lowercase();
    let words: Vec<Vec<u8>> = ql
        .split_whitespace()
        .map(|w| w.as_bytes().to_vec())
        .collect();
    if words.is_empty() {
        return Vec::new();
    }
    let t = std::time::Instant::now();
    let mut scored: Vec<(u32, usize, usize, u32, bool)> = Vec::new(); // score, name len, vol, rec, dir
    for (vi, v) in vols.iter().enumerate() {
        let v = v.lock().unwrap();
        let mut hits = Vec::new();
        v.find(&words, hidden, &mut hits, 200_000);
        for (rec, dir) in hits {
            let name = v.name(rec).to_lowercase();
            let stem = name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s);
            let score = if name == ql || stem == ql {
                0
            } else if name.starts_with(&ql) {
                1
            } else if name
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(&ql))
            {
                2
            } else {
                3
            };
            scored.push((score, name.len(), vi, rec, dir));
        }
    }
    scored.sort_unstable();
    let mut top: Vec<(u32, usize, String)> = scored
        .iter()
        .take(max * 4)
        .map(|&(score, nlen, vi, rec, dir)| {
            let v = vols[vi].lock().unwrap();
            let mut p = v.path(rec);
            let pl = p.to_lowercase();
            let noisy = pl.contains("\\appdata\\")
                || pl.contains("\\windows\\winsxs")
                || pl.contains("\\$recycle.bin")
                || pl.contains("\\programdata\\")
                || pl.contains("\\windows\\servicing");
            if dir {
                p.push('\\');
            }
            (score + if noisy { 4 } else { 0 }, nlen, p)
        })
        .collect();
    top.sort();
    top.truncate(max);
    slog!(
        "query {q:?}: {} hits, {} ms",
        scored.len(),
        t.elapsed().as_millis()
    );
    top.into_iter().map(|(_, _, p)| p).collect()
}

fn install() -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        return 1;
    };
    let user = std::env::var("USERDOMAIN").unwrap_or_default()
        + "\\"
        + &std::env::var("USERNAME").unwrap_or_default();
    // XML for what schtasks flags cannot say: no 3-day time limit, run on battery.
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Taskbar: instant file search index</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command></Exec></Actions>
</Task>"#,
        exe.display()
    );
    let file = std::env::temp_dir().join("tb-search-task.xml");
    let utf16: Vec<u8> = std::iter::once(0xFEFFu16)
        .chain(xml.encode_utf16())
        .flat_map(|c| c.to_le_bytes())
        .collect();
    if std::fs::write(&file, utf16).is_err() {
        return 1;
    }
    let ok = std::process::Command::new("schtasks")
        .args(["/Create", "/TN", TASK, "/XML"])
        .arg(&file)
        .arg("/F")
        .status()
        .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&file);
    if !ok {
        slog!("install failed (needs an elevated prompt)");
        return 1;
    }
    let _ = std::process::Command::new("schtasks")
        .args(["/Run", "/TN", TASK])
        .status();
    slog!("installed task {TASK}");
    0
}

fn uninstall() -> i32 {
    let _ = std::process::Command::new("schtasks")
        .args(["/End", "/TN", TASK])
        .status();
    let ok = std::process::Command::new("schtasks")
        .args(["/Delete", "/TN", TASK, "/F"])
        .status()
        .is_ok_and(|s| s.success());
    (!ok) as i32
}

#[allow(dead_code)]
fn unused() {
    let _ = null::<u8>();
}
