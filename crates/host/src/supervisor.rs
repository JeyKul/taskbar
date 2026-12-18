//! Single-threaded event loop: spawns, adopts, restarts and shuts down parts.
//! All other threads only send `Ev`s here; no shared mutable state.

use crate::state::Store;
use crate::{server, startup, win};
use common::child::EXIT_DUP;
use common::pipe::Pipe;
use common::{slog, Msg, Role};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const CRASH_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS: usize = 5;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const KILL_TIMEOUT: Duration = Duration::from_secs(5);
const SMALL_STACK: usize = 64 * 1024;

pub enum Ev {
    Exited {
        role: Role,
        pid: u32,
        code: u32,
    },
    Connected {
        role: Role,
        pid: u32,
        pipe: Arc<Pipe>,
    },
    Msg {
        role: Role,
        pid: u32,
        msg: Msg,
        pipe: Arc<Pipe>,
    },
    Gone {
        role: Role,
        pid: u32,
    },
    Respawn {
        role: Role,
    },
    StartupTimer,
    Kill,
}

#[derive(Default)]
struct Slot {
    pid: u32,
    alive: bool,
    pipe: Option<Arc<Pipe>>,
    closing: bool,
    crashes: Vec<Instant>,
    failed: bool,
    pending: bool,
    queue: Vec<Msg>,
}

/// Desktop and taskbar must always run; files/fileops are on demand.
fn always(r: Role) -> bool {
    matches!(r, Role::Taskbar | Role::Desktop)
}

fn timer(tx: &Sender<Ev>, d: Duration, ev: Ev) {
    let tx = tx.clone();
    let _ = thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            thread::sleep(d);
            let _ = tx.send(ev);
        });
}

/// Wait on a process we did not spawn (adopted after a host restart).
fn watch_pid(tx: &Sender<Ev>, role: Role, pid: u32) {
    let tx = tx.clone();
    let _ = thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || match win::wait_pid(pid) {
            Some(code) => {
                let _ = tx.send(Ev::Exited { role, pid, code });
            }
            None => slog!("cannot watch {} pid {pid}", role.name()),
        });
}

struct Sup {
    tx: Sender<Ev>,
    slots: HashMap<Role, Slot>,
    store: Store,
    shell: bool,
    exe_dir: PathBuf,
    ready_taskbar: bool,
    ready_desktop: bool,
    started: bool,
    shutting: bool,
    fallback: bool,
}

pub fn run(shell: bool, no_children: bool) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    server::start(tx.clone())?;
    let exe_dir = std::env::current_exe()?
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut s = Sup {
        tx,
        slots: HashMap::new(),
        store: Store::open(),
        shell,
        exe_dir,
        ready_taskbar: false,
        ready_desktop: false,
        started: false,
        shutting: false,
        fallback: false,
    };
    slog!("host up shell={shell} session={}", common::session_id());
    if shell && !no_children {
        win::start_app_runtime();
    }
    if !no_children {
        s.spawn(Role::Desktop, false);
        s.spawn(Role::Taskbar, false);
        if s.store.has("files.session") {
            s.spawn(Role::Files, true);
        }
        if s.store.journal_pending() {
            s.spawn(Role::FileOps, false);
        }
    }
    timer(&s.tx, STARTUP_TIMEOUT, Ev::StartupTimer);
    for ev in rx {
        s.handle(ev);
        if s.shutting && s.slots.values().all(|x| !x.alive) {
            break;
        }
    }
    slog!("host exit");
    Ok(())
}

impl Sup {
    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Exited { role, pid, code } => self.exited(role, pid, code),
            Ev::Connected { role, pid, pipe } => self.connected(role, pid, pipe),
            Ev::Gone { role, pid } => {
                let s = self.slots.entry(role).or_default();
                if s.pid == pid {
                    s.pipe = None;
                }
            }
            Ev::Msg {
                role,
                pid,
                msg,
                pipe,
            } => self.message(role, pid, msg, pipe),
            Ev::Respawn { role } => {
                let shutting = self.shutting;
                let s = self.slots.entry(role).or_default();
                s.pending = false;
                if !shutting && !s.failed && !s.alive {
                    self.spawn(role, role == Role::Files);
                }
            }
            Ev::StartupTimer => self.check_ready(true),
            Ev::Kill => {
                for s in self.slots.values().filter(|s| s.alive) {
                    slog!("killing pid {}", s.pid);
                    win::terminate(s.pid);
                }
            }
        }
    }

    fn spawn(&mut self, role: Role, restore: bool) {
        let path = self.exe_dir.join(role.exe());
        let mut cmd = Command::new(&path);
        if restore {
            cmd.arg("--restore");
        }
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                let s = self.slots.entry(role).or_default();
                s.pid = pid;
                s.alive = true;
                s.closing = false;
                s.pipe = None;
                slog!("spawned {} pid {pid} restore={restore}", role.name());
                let tx = self.tx.clone();
                let _ = thread::Builder::new()
                    .stack_size(SMALL_STACK)
                    .spawn(move || {
                        let code = child.wait().ok().and_then(|st| st.code()).unwrap_or(-1) as u32;
                        let _ = tx.send(Ev::Exited { role, pid, code });
                    });
            }
            Err(e) => {
                slog!("spawn {} failed: {e}", path.display());
                self.crashed(role);
            }
        }
    }

    fn exited(&mut self, role: Role, pid: u32, code: u32) {
        let shutting = self.shutting;
        let s = self.slots.entry(role).or_default();
        if s.pid != pid || !s.alive {
            return; // stale: duplicate instance or already replaced
        }
        s.alive = false;
        s.pipe = None;
        slog!("{} pid {pid} exited code {code:#x}", role.name());
        if shutting || code == EXIT_DUP as u32 {
            return; // duplicate: the running instance will reconnect and be adopted
        }
        let clean = s.closing || code == 0;
        if always(role) || !clean {
            self.crashed(role);
        }
    }

    /// Record a crash and schedule a restart with backoff, or give up.
    fn crashed(&mut self, role: Role) {
        let now = Instant::now();
        let s = self.slots.entry(role).or_default();
        s.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        s.crashes.push(now);
        let n = s.crashes.len();
        if n > MAX_RESTARTS {
            s.failed = true;
            slog!(
                "{}: {n} restarts in {CRASH_WINDOW:?}, giving up",
                role.name()
            );
            if self.shell && always(role) {
                self.fallback_explorer();
            }
            return;
        }
        s.pending = true;
        let delay = Duration::from_millis(250u64 << (n - 1).min(6));
        timer(&self.tx, delay, Ev::Respawn { role });
    }

    fn connected(&mut self, role: Role, pid: u32, pipe: Arc<Pipe>) {
        let shutting = self.shutting;
        let s = self.slots.entry(role).or_default();
        if s.pid != pid || !s.alive {
            slog!("{}: adopting pid {pid}", role.name());
            s.pid = pid;
            s.alive = true;
            s.closing = false;
            watch_pid(&self.tx, role, pid);
        }
        for m in s.queue.drain(..) {
            let _ = pipe.send(&m);
        }
        if shutting {
            let _ = pipe.send(&Msg::Shutdown);
        }
        s.pipe = Some(pipe);
    }

    fn message(&mut self, role: Role, pid: u32, msg: Msg, pipe: Arc<Pipe>) {
        match msg {
            Msg::StateSave { key, data } => {
                if let Err(e) = self.store.save(&key, &data) {
                    slog!("state save {key:?} from {}: {e}", role.name());
                }
            }
            Msg::StateLoad { key } => {
                let data = self.store.load(&key);
                let _ = pipe.send(&Msg::StateData { key, data });
            }
            Msg::Closing => {
                let s = self.slots.entry(role).or_default();
                if s.pid == pid {
                    s.closing = true;
                }
            }
            Msg::Ensure { role: r } => self.ensure(r),
            Msg::Open { path } => self.route(Role::Files, Msg::Open { path }),
            m @ Msg::Job { .. } => self.route(Role::FileOps, m),
            Msg::Event { name } => self.event(&name),
            Msg::Shutdown if role == Role::Ctl => self.shutdown(),
            Msg::Ping => {
                let _ = pipe.send(&Msg::Pong);
            }
            _ => {}
        }
    }

    /// Deliver to a part, starting it on demand and queueing until it connects.
    fn route(&mut self, role: Role, msg: Msg) {
        let s = self.slots.entry(role).or_default();
        match s.pipe.clone() {
            Some(p) => {
                let _ = p.send(&msg);
            }
            None => {
                s.queue.push(msg);
                self.ensure(role);
            }
        }
    }

    fn ensure(&mut self, role: Role) {
        if self.shutting || matches!(role, Role::Host | Role::Ctl) {
            return;
        }
        let now = Instant::now();
        let s = self.slots.entry(role).or_default();
        if s.failed {
            // An explicit request retries once the crash window has passed.
            s.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            if !s.crashes.is_empty() {
                return;
            }
            s.failed = false;
        }
        if s.alive || s.pending {
            return;
        }
        self.spawn(role, false);
    }

    fn event(&mut self, name: &str) {
        match name {
            "taskbar.ready" => {
                self.ready_taskbar = true;
                if self.shell {
                    // Every (re)start of the taskbar: apps re-add their tray icons.
                    win::broadcast_taskbar_created();
                }
            }
            "desktop.ready" => self.ready_desktop = true,
            _ => {}
        }
        self.check_ready(false);
    }

    fn check_ready(&mut self, timeout: bool) {
        if self.started || !(timeout || (self.ready_taskbar && self.ready_desktop)) {
            return;
        }
        self.started = true;
        slog!("shell ready (timeout={timeout})");
        if self.shell {
            win::signal_shell_ready();
            startup::run();
        }
    }

    fn shutdown(&mut self) {
        if self.shutting {
            return;
        }
        self.shutting = true;
        slog!("shutdown");
        for s in self.slots.values() {
            if let Some(p) = &s.pipe {
                let _ = p.send(&Msg::Shutdown);
            }
        }
        timer(&self.tx, KILL_TIMEOUT, Ev::Kill);
    }

    fn fallback_explorer(&mut self) {
        if self.fallback {
            return;
        }
        self.fallback = true;
        slog!("critical part failed: falling back to explorer.exe");
        self.shutdown();
        win::spawn_explorer();
    }
}
