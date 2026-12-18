//! tb-taskbar: Shell_TrayWnd-compatible bar. Step 1: dock, start menu, task buttons, clock.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod bar;
mod flyout;
mod keyhook;
mod lnk;
mod multimon;
mod overflow;
mod panels;
mod pins;
mod search;
#[allow(dead_code)]
#[path = "../../settings/src/items.rs"]
mod settings_items;
mod start7;
mod startmenu;
mod sys;
mod tasks;
mod theme;
mod thumbs;
mod tip;
mod tray;
mod volume;

use common::{child, slog, Msg, Role};

fn main() {
    common::log::init("taskbar");
    let Some(_inst) = common::single_instance("taskbar") else {
        std::process::exit(child::EXIT_DUP);
    };
    let Some(hwnd) = bar::create() else {
        slog!("bar create failed");
        std::process::exit(1);
    };
    let h = hwnd as isize;
    let _ = std::thread::Builder::new()
        .name("ipc".into())
        .stack_size(128 * 1024)
        .spawn(move || ipc(h));
    std::process::exit(bar::run());
}

/// IPC on its own thread; UI thread only sees posted messages.
fn ipc(h: isize) {
    loop {
        let p = child::connect_retry(Role::Taskbar);
        let _ = p.send(&Msg::Event {
            name: "taskbar.ready".into(),
        });
        loop {
            match p.recv() {
                Ok(Some(Msg::Shutdown)) => {
                    let _ = p.send(&Msg::Closing);
                    bar::post_close(h);
                    return;
                }
                Ok(Some(Msg::Ping)) => {
                    let _ = p.send(&Msg::Pong);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        slog!("host gone, reconnecting");
    }
}
