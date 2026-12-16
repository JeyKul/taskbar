# Taskbar — agent guide

## Idea
Taskbar is an open-source Windows 11 shell replacement in Rust: Windows 7-style taskbar,
Explorer and desktop. Tiny, fast, crash-isolated. External contracts stay compatible with
explorer.exe (tray, ITaskbarList3/4, AppBar, Progman/WorkerW, shell extensions), internals are free.
Full original spec: `docs/SPEC.md`. Architecture, IPC, risks: `docs/ARCHITECTURE.md`.
Decisions and benchmarks: `docs/DECISIONS.md`. Manual test plan: `docs/TESTING.md`.

## Processes (crates/)
- `common` — IPC protocol (versioned frames), overlapped named pipes, logging, single-instance, child helpers.
- `host` (tb-host.exe) — supervisor registered as shell; restarts parts; state store; startup duties.
- `taskbar`, `desktop`, `files`, `fileops` — one exe each. Stubs until implemented.

## Hard rules for the agent
0. **Exception (2026-12-15):** on the user's throwaway VM the agent may install tools, build
   locally, run binaries and test via screen control. Same since 2026-12-16 for the user's real PC
   (no deleting non-project files, no partition changes, no data loss). Rules 1–2 still apply elsewhere.
1. **The dev machine stays untouched.** Only the repo folder changes. No installs, no registry
   writes, no running Taskbar binaries here. No Rust toolchain exists here: CI (GitHub Actions,
   windows-latest) builds and tests. Read CI results before claiming something compiles.
2. **Testing happens on the user's test machine/VM, done by the user.** After each step, append
   concrete test steps to `docs/TESTING.md` and tell the user what to run and what to report
   (RAM via `tools/mem.ps1`, crashes, logs in `%LOCALAPPDATA%\Taskbar\logs`).
   Before any shell registry change on the test machine: tell the user to snapshot.
3. **Push after every finished step.** Small commits, Conventional Commits style.
4. **Token efficient.** Terse replies. No recaps. Read only the files needed.
5. **Ask only when blocked.** Otherwise decide, and record the decision in `docs/DECISIONS.md`
   (one line: date, decision, reason).
6. **Replace native components only with benchmark proof.** Keep the native path as fallback,
   record numbers in `docs/DECISIONS.md`.

## Code rules
- Rust stable, edition 2021, MSVC target. No frameworks (no Electron/.NET/WebView).
- `windows-sys` for plain Win32; `windows` crate only where COM is needed (taskbar, files, desktop).
- Minimal deps. Release: LTO fat, codegen-units 1, panic=abort, static CRT.
- Budget: idle RAM < 10 MB per process (fileops exempt while copying). No polling loops; block on handles/messages.
- Every `unsafe` FFI call: check the return value. Never trust IPC input (validate keys, sizes).
- MVP order: host, taskbar, fileops, files, theme system, desktop (user: desktop last). Then Aero theme, then Win8/10/11 themes.
