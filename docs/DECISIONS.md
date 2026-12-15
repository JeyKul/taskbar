# Decisions log

| date | decision | reason |
|---|---|---|
| 2026-12-15 | Name: Taskbar (user choice); crates/exes prefixed `tb-` | avoids `taskbar-taskbar.exe`; data dir `%LOCALAPPDATA%\Taskbar` |
| 2026-12-15 | `windows-sys` 0.59 for host/common, `windows` crate later only for COM-heavy parts | raw FFI, smaller compile, no wrapper overhead |
| 2026-12-15 | Overlapped pipe handles on both ends | sync handles serialize read+write on one file object; a blocked reader would deadlock replies |
| 2026-12-15 | One thread per pipe client, blocking waits, no polling | ≤ 6 clients; zero idle CPU; 64–128 KiB stacks |
| 2026-12-15 | files + fileops start on demand | fast logon, lower idle RAM |
| 2026-12-15 | Host trusts `GetNamedPipeClientProcessId`, not the PID in Hello | spoof resistance |
| 2026-12-15 | Static CRT (`+crt-static`) | no VC++ redist dependency on test machines |
| 2026-12-15 | Builds run in GitHub Actions; binaries are CI artifacts | dev machine stays untouched |

## Benchmarks
None yet. Format: component | native | custom | machine | verdict.
