//! Overlapped named pipe. Overlapped on purpose: on a synchronous handle a pending
//! ReadFile blocks WriteFile from another thread (same file object), which deadlocks replies.

use crate::proto::{self, Msg, HEADER};
use crate::wide;
use std::io;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, WaitNamedPipeW,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

pub struct Pipe {
    h: HANDLE,
    wlock: Mutex<()>,
}

// SAFETY: the handle is owned exclusively; overlapped I/O is thread-safe per operation,
// writes are serialized by `wlock`, reads happen on one thread by contract.
unsafe impl Send for Pipe {}
unsafe impl Sync for Pipe {}

impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

/// Run one overlapped operation to completion. `ok_err` is a GetLastError value
/// treated as immediate success (e.g. ERROR_PIPE_CONNECTED), 0 for none.
fn overlapped(h: HANDLE, ok_err: u32, f: impl FnOnce(*mut OVERLAPPED) -> i32) -> io::Result<u32> {
    unsafe {
        let ev = CreateEventW(null(), 1, 0, null());
        if ev.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = ev;
        let r = f(&mut ov);
        let e = if r != 0 { 0 } else { GetLastError() };
        let res = if r != 0 || e == ERROR_IO_PENDING {
            let mut n = 0u32;
            if GetOverlappedResult(h, &ov, &mut n, 1) != 0 {
                Ok(n)
            } else {
                Err(io::Error::last_os_error())
            }
        } else if ok_err != 0 && e == ok_err {
            Ok(0)
        } else {
            Err(io::Error::from_raw_os_error(e as i32))
        };
        CloseHandle(ev);
        res
    }
}

impl Pipe {
    fn from_raw(h: HANDLE) -> Pipe {
        Pipe {
            h,
            wlock: Mutex::new(()),
        }
    }

    /// Create a server instance. `first` = fail if the name already exists (anti-squatting).
    pub fn server(name: &str, first: bool) -> io::Result<Pipe> {
        let w = wide(name);
        let mut open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let h = unsafe {
            CreateNamedPipeW(
                w.as_ptr(),
                open,
                mode,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                null(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Pipe::from_raw(h))
    }

    /// Block until a client connects.
    pub fn accept(&self) -> io::Result<()> {
        overlapped(self.h, ERROR_PIPE_CONNECTED, |ov| unsafe {
            ConnectNamedPipe(self.h, ov)
        })
        .map(|_| ())
    }

    /// Connect as client. Identification-level impersonation only.
    pub fn client(name: &str) -> io::Result<Pipe> {
        let w = wide(name);
        loop {
            let h = unsafe {
                CreateFileW(
                    w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                return Ok(Pipe::from_raw(h));
            }
            let e = unsafe { GetLastError() };
            if e != ERROR_PIPE_BUSY {
                return Err(io::Error::from_raw_os_error(e as i32));
            }
            if unsafe { WaitNamedPipeW(w.as_ptr(), 2000) } == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }

    /// Real PID of the connected client (server side).
    pub fn client_pid(&self) -> u32 {
        let mut pid = 0u32;
        unsafe { GetNamedPipeClientProcessId(self.h, &mut pid) };
        pid
    }

    /// Returns 0 on EOF / broken pipe.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        let p = buf.as_mut_ptr();
        match overlapped(self.h, 0, |ov| unsafe {
            ReadFile(self.h, p, len, null_mut(), ov)
        }) {
            Ok(n) => Ok(n as usize),
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub fn read_exact(&self, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read(buf)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let len = buf.len().min(u32::MAX as usize) as u32;
            let p = buf.as_ptr();
            let n = overlapped(self.h, 0, |ov| unsafe {
                WriteFile(self.h, p, len, null_mut(), ov)
            })?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            buf = &buf[n as usize..];
        }
        Ok(())
    }

    /// Send one message. Thread-safe.
    pub fn send(&self, m: &Msg) -> io::Result<()> {
        let f = proto::encode(m);
        let _g = self.wlock.lock().unwrap_or_else(|e| e.into_inner());
        self.write_all(&f)
    }

    /// Receive one message. Call from one thread only. `Ok(None)` = unknown kind, skipped.
    pub fn recv(&self) -> io::Result<Option<Msg>> {
        let mut h = [0u8; HEADER];
        self.read_exact(&mut h)?;
        let (len, kind) = proto::parse_header(&h)?;
        let mut p = vec![0u8; len];
        self.read_exact(&mut p)?;
        proto::decode(kind, &p)
    }
}
