//! tb-fileops: stub. Connects to host, answers Shutdown/Ping. Real implementation follows MVP order.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    common::child::run_stub(common::Role::FileOps)
}
