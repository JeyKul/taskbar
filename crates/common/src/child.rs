//! Client side helpers for child processes.

use crate::pipe::Pipe;
use crate::proto::{Msg, Role, PROTO_MINOR};
use crate::{host_pipe_name, single_instance, slog};
use std::io;
use std::time::Duration;

/// Exit code of a duplicate instance. Host waits for the running one to reconnect.
pub const EXIT_DUP: i32 = 3;

/// Connect and handshake.
pub fn connect(role: Role) -> io::Result<Pipe> {
    let p = Pipe::client(&host_pipe_name())?;
    p.send(&Msg::Hello {
        role,
        pid: std::process::id(),
        minor: PROTO_MINOR,
    })?;
    match p.recv()? {
        Some(Msg::Welcome { .. }) => Ok(p),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "no welcome")),
    }
}

/// Connect, retrying with backoff (100 ms .. 2 s) until the host is up.
pub fn connect_retry(role: Role) -> Pipe {
    let mut d = 100u64;
    loop {
        match connect(role) {
            Ok(p) => return p,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(d));
                d = (d * 2).min(2000);
            }
        }
    }
}

/// Placeholder main for parts not implemented yet.
pub fn run_stub(role: Role) -> ! {
    run(role, |_| {})
}

/// Standard child loop: connect, answer Shutdown/Ping, hand every other message to `on`.
pub fn run(role: Role, mut on: impl FnMut(Msg)) -> ! {
    crate::log::init(role.name());
    let Some(_inst) = single_instance(role.name()) else {
        slog!("already running");
        std::process::exit(EXIT_DUP);
    };
    slog!("stub start");
    loop {
        let p = connect_retry(role);
        let _ = p.send(&Msg::Event {
            name: format!("{}.ready", role.name()),
        });
        loop {
            match p.recv() {
                Ok(Some(Msg::Shutdown)) => {
                    let _ = p.send(&Msg::Closing);
                    slog!("shutdown");
                    std::process::exit(0);
                }
                Ok(Some(Msg::Ping)) => {
                    let _ = p.send(&Msg::Pong);
                }
                Ok(Some(m)) => on(m),
                Ok(None) => {}
                Err(_) => break,
            }
        }
        slog!("host gone, reconnecting");
    }
}
