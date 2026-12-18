//! Pipe server: one accept thread, one blocking reader thread per client.

use crate::supervisor::Ev;
use common::pipe::Pipe;
use common::proto::PROTO_MINOR;
use common::{slog, Msg, Role};
use std::io;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub fn start(tx: Sender<Ev>) -> io::Result<()> {
    let name = common::host_pipe_name();
    // First instance with FILE_FLAG_FIRST_PIPE_INSTANCE: fails if someone squats the name.
    let first = Pipe::server(&name, true)?;
    thread::Builder::new()
        .name("ipc-accept".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut next = Some(first);
            loop {
                let p = match next.take() {
                    Some(p) => p,
                    None => match Pipe::server(&name, false) {
                        Ok(p) => p,
                        Err(e) => {
                            slog!("pipe create: {e}");
                            thread::sleep(Duration::from_secs(1));
                            continue;
                        }
                    },
                };
                if let Err(e) = p.accept() {
                    slog!("pipe accept: {e}");
                    continue;
                }
                let p = Arc::new(p);
                let tx = tx.clone();
                let _ = thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn(move || conn(p, tx));
            }
        })?;
    Ok(())
}

fn conn(pipe: Arc<Pipe>, tx: Sender<Ev>) {
    // Trust the kernel's PID, not the one in Hello.
    let pid = pipe.client_pid();
    let role = match pipe.recv() {
        Ok(Some(Msg::Hello { role, .. })) if role != Role::Host => role,
        _ => return,
    };
    if pipe.send(&Msg::Welcome { minor: PROTO_MINOR }).is_err() {
        return;
    }
    if role != Role::Ctl
        && tx
            .send(Ev::Connected {
                role,
                pid,
                pipe: pipe.clone(),
            })
            .is_err()
    {
        return;
    }
    loop {
        match pipe.recv() {
            Ok(Some(msg)) => {
                if tx
                    .send(Ev::Msg {
                        role,
                        pid,
                        msg,
                        pipe: pipe.clone(),
                    })
                    .is_err()
                {
                    return;
                }
            }
            Ok(None) => {}
            Err(_) => {
                if role != Role::Ctl {
                    let _ = tx.send(Ev::Gone { role, pid });
                }
                return;
            }
        }
    }
}
