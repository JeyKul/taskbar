# Decisions log

| date | decision | reason |
|---|---|---|
| 2026-12-15 | Name: Taskbar (user choice); crates/exes prefixed `tb-` | avoids `taskbar-taskbar.exe`; data dir `%LOCALAPPDATA%\Taskbar` |
| 2026-12-15 | `windows-sys` 0.59 for host/common, `windows` crate later only for COM-heavy parts | raw FFI, smaller compile, no wrapper overhead |
| 2026-12-15 | Stay on windows-sys 0.59 for now (latest 0.101); upgrade together with adding the `windows` crate | user OK; no local compiler, 0.59 API known best, FFI decls have no runtime cost |
| 2026-12-15 | Overlapped pipe handles on both ends | sync handles serialize read+write on one file object; a blocked reader would deadlock replies |
| 2026-12-15 | One thread per pipe client, blocking waits, no polling | ≤ 6 clients; zero idle CPU; 64–128 KiB stacks |
| 2026-12-15 | files + fileops start on demand | fast logon, lower idle RAM |
| 2026-12-15 | Host trusts `GetNamedPipeClientProcessId`, not the PID in Hello | spoof resistance |
| 2026-12-15 | Static CRT (`+crt-static`) | no VC++ redist dependency on test machines |
| 2026-12-15 | Builds run in GitHub Actions; binaries are CI artifacts | dev machine stays untouched |
| 2026-12-15 | MVP order: host, taskbar, fileops, files, theme, desktop | user request: desktop last |
| 2026-12-15 | Taskbar detects shell mode by absence of `Shell_TrayWnd`; dev mode uses class `Tb_TrayWnd`, docks top via SHAppBarMessage | coexist with explorer while testing |
| 2026-12-15 | Shell mode sets work area via `SPI_SETWORKAREA`; AppBar server (WM_COPYDATA from SHAppBarMessage) is a later step | SHAppBarMessage would call ourselves |
| 2026-12-15 | Task buttons: one per window, icon only, 62x40 px, 24 px icons (W7 large-icon layout); grouping later | MVP |
| 2026-12-15 | `windows` 0.58 + `windows-core` 0.58 for COM (Core Audio) | same generation as windows-sys 0.59; `#[implement]` for the volume callback |
| 2026-12-15 | Tooltips and system glyphs (network, speaker) custom-drawn with GDI | no comctl32 dependency; scales with DPI; themeable later |
| 2026-12-15 | Start menu rebuilt on each open; icons lazy via HBMMENU_CALLBACK + SHGetFileInfoW | always current, icons only for visible items |
| 2026-12-15 | Network state via NotifyNetworkConnectivityHintChange | event-driven, no COM, no polling |
| 2026-12-15 | fileops writes files directly to the destination (no temp + rename); a `B` journal record before each copy marks dst as ours for resume | user decision; spec said temp+rename |
| 2026-12-15 | fileops owns its progress window (not files) | progress + pause survive a files crash; Explorer does the same |
| 2026-12-15 | fileops is exempt from the 10 MB RAM budget while a job runs (idle budget still applies) | user decision: copy buffers/threads need memory |
| 2026-12-15 | User: this VM is now dev + test machine; agent may install tools, build locally, run binaries, test via screen control | faster loop than CI-only; CI still the gate |

## Benchmarks
Format: component | native | custom | machine | verdict.
| start menu icons (62 items, private bytes delta) | SHGetFileInfo +3.0 MB | .lnk parse + PrivateExtractIconsW +0.23 MB | VM, Win11 26200 | custom; SHGetFileInfo kept as fallback |
| 2026-12-15 | fileops copies files <= 1 MB with its own read/write (CopyFile2 for ADS, encrypted, compressed, sparse, reparse, > 1 MB) | 40% faster single-thread; keeps Zone.Identifier via fallback |
| 2026-12-15 | Remaining small-file gap vs robocopy /MT is Defender (4x more scan CPU for our unsigned exe). Fix = code signing for releases, not code | measured MsMpEng CPU per run; confirmed: with Defender off ours is ~40% faster than robocopy /MT:8 |
