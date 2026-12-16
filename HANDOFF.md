# Handoff — state on 2026-12-15

Update 2026-12-15 (later): VM now runs in shell mode (Winlogon Shell = C:\Users\admin\Taskbar\tb-host.exe --shell; update with C:\Users\admin\Taskbar\update.ps1 from a real terminal). fileops: Recycle Bin delete, folder times, conflict prompt done. VM is dev+test machine (agent installs, runs, tests). Taskbar V1–V7/V9 run, wheel fix, start menu icons -3 MB. fileops built: journal (crash-resume verified), parallel CopyFile2 engine (direct writes, user decision), IPC Job (minor 1) + `tb-host --job`, progress window (Win11 + W7 sweep, pause/cancel). Next: small-file speed gap vs robocopy /MT, conflict prompt, then files (Explorer). Local MSVC install fails (cert error); CI builds.

Update 2026-12-16: now also developing on the user's real PC (4 monitors). Local build works (rustup + xwin + rust-lld, see DECISIONS); deploy with `tools\dev-deploy.ps1`. Branch `fix/real-pc-issues`: multi-monitor bars + per-monitor wallpaper, ShellAppRuntime for Store apps/Settings, launches via `tb-host --exec`, Control Panel pages -> Settings.

Read first: `CLAUDE.md` (rules), then `docs/ARCHITECTURE.md`, `docs/DECISIONS.md`, `docs/BACKLOG.md`, `docs/TESTING.md`.

## Where things stand
- Repo: github.com/JeyKul/taskbar (public), branch `main`. Last green CI: `a3c9384` (code), docs after it.
- Build: GitHub Actions `windows-latest` only. The dev machine has no Rust, must stay untouched. Artifact `taskbar-<sha>` = flat folder of `tb-*.exe` + `mem.ps1`.
- Testing: done by the user on a separate machine/VM. Logs `%LOCALAPPDATA%\Taskbar\logs`, state `%LOCALAPPDATA%\Taskbar\state`.

## Done
| part | status |
|---|---|
| `common` | IPC v1 (framed, versioned, overlapped named pipes), logging, single-instance, child reconnect. Unit-tested. |
| `host` | Supervisor: spawn/adopt/restart with backoff and limit, explorer fallback, Shift-at-logon fallback, atomic state store, Run/RunOnce/Startup folders once per logon, ShellReadyEvent, TaskbarCreated broadcast, `--register/--unregister/--stop`. Tested T1/T2 (+ shell mode). |
| `taskbar` | Bar (dev mode: top AppBar; shell mode: bottom `Shell_TrayWnd`, sets work area), task buttons via shell hook, Shell_NotifyIcon tray server, show desktop, clock, classic start menu (cascading Programs with icons, Run box), network + volume icons, volume flyout and keys, tooltips. B1–B10 and S1–S7 passed; step 4 (V1–V9) NOT yet tested. |
| `desktop`, `files`, `fileops` | Stubs (connect to host, answer Shutdown/Ping). |

RAM measured: host ~1.4–2 MB private, taskbar ~2 MB private (budget 10 MB).

## Next
1. Get V1–V9 results from the user, fix, record in `docs/TESTING.md` Results.
2. Optional taskbar items from `docs/BACKLOG.md` (balloons, overflow chevron, AppBar server, Alt+Tab, grouping, ITaskbarList3).
3. MVP order continues: **fileops** (copy engine + journal), then files, theme system, desktop (last, per user).

## Gotchas
- `windows-sys` 0.59 + `windows`/`windows-core` 0.58 pinned on purpose (APIs known, compile blind). Upgrade later, together.
- Some constants are not where expected in 0.59 (e.g. `WM_MOUSELEAVE` defined locally, `ScreenToClient` is in Gdi). Read the CI log: `/actions/runs/<id>/job/<job>` page text; the annotations API only shows the exit code.
- Bar state is a thread-local accessed via `try_borrow_mut` (`with`): never hold it across calls that pump messages (TrackPopupMenu, SetForegroundWindow, SendMessage to our own window).
- Do not react to `WM_SETTINGCHANGE` in the bar: our own `SPI_SETWORKAREA` broadcast would loop.
- Never launch `explorer.exe` for folders while we are the shell (it would start as the full shell).
- Before any `--register` on the test machine: tell the user to snapshot.
