# Architecture

## Processes
| exe | role | lifetime | restart policy |
|---|---|---|---|
| tb-host | supervisor, shell entry point, state store, startup duties | whole logon | Winlogon (AutoRestartShell) |
| tb-desktop | Progman/WorkerW, wallpaper, desktop icons | always | always, backoff |
| tb-taskbar | Shell_TrayWnd, start menu, tasks, tray, clock | always | always, backoff; host re-broadcasts `TaskbarCreated` on each `taskbar.ready` |
| tb-files | Explorer windows | on demand | only after unclean exit, with `--restore` |
| tb-fileops | copy/move/delete with journal | on demand, or at boot if journal not empty | only after unclean exit |

- Restart backoff 250 ms doubling to 16 s. More than 5 restarts in 60 s marks the part failed.
  If desktop or taskbar fail in shell mode, host shuts down its parts and starts `explorer.exe`.
- Every child is single-instance per session (mutex `Local\Taskbar.<role>`, exit code 3 if duplicate).
- Children reconnect to the host pipe if it disappears. A restarted host adopts running children by
  the client PID of the pipe (`GetNamedPipeClientProcessId`) and waits on their process handle.
- Holding **Shift** at logon (shell mode) starts `explorer.exe` instead. Safety net.

## IPC protocol v1
Pipe: `\\.\pipe\taskbar.<session-id>.host`, byte mode, overlapped, `PIPE_REJECT_REMOTE_CLIENTS`.
Host is the only server. Clients open with `SECURITY_IDENTIFICATION` (no impersonation).

Frame (little endian): `u32 payload_len | u16 major | u16 kind | payload`. Max payload 8 MiB.
Different `major` = hard error. Unknown `kind` = skipped (forward compatible). `minor` is
exchanged in Hello/Welcome for feature negotiation.

Encoding: `str` = `u32 len + UTF-8`, `bytes` = `u32 len + data`, `role` = `u8`.

| kind | msg | dir | payload |
|---|---|---|---|
| 1 | Hello | c→h | role, u32 pid, u16 minor |
| 2 | Welcome | h→c | u16 minor |
| 3 | Shutdown | h→c, ctl→h | – |
| 4 | Closing | c→h | – (clean exit follows; no restart, no restore) |
| 5 | StateSave | c→h | str key, bytes data (empty = delete) |
| 6 | StateLoad | c→h | str key |
| 7 | StateData | h→c | str key, u8 present, bytes |
| 8 | Ensure | c→h | role (start a part on demand) |
| 9 | Open | c→h→files | str path |
| 10 | Event | c→h | str name (`taskbar.ready`, `desktop.ready`) |
| 11 | Ping | h→c, c→h | – |
| 12 | Pong | reply | – |
| 13 | Job (minor 1) | c→h→fileops | u8 op (0 copy, 1 move, 2 permanent delete, 3 delete to Recycle Bin), u8 conflict (0 skip, 1 overwrite), u32 n, n × str source, str dest. Absolute paths; fileops validates and canonicalizes. Test: `tb-host --job copy SRC... DST` |
| 11/12 | Ping/Pong | any | – |

State keys: `[a-z0-9._-]{1,64}`, stored as `%LOCALAPPDATA%\Taskbar\state\<key>.bin`, written
tmp + fsync + rename (atomic). Files writes `files.session` (all open windows) on every change and
deletes it when the last window closes cleanly. If it exists at host start or after a files crash,
files is started with `--restore`.

## Shell startup duties (shell mode only, once per logon)
1. desktop + taskbar send `*.ready` (or 10 s timeout) → set `msgina: ShellReadyEvent`.
2. RunOnce HKLM (wait, admin only), RunOnce HKCU, Run HKLM 64/32, Run HKCU, Startup folders.
   `StartupApproved` disabled entries skipped. Safe mode skips all. "Once per logon" = volatile key
   `HKCU\Software\TaskbarShellVolatile`, so a host restart does not relaunch startup apps.
3. Registration: `tb-host --register` writes `HKCU\...\Winlogon\Shell`; `--unregister` removes it.

## Risk list
| risk | mitigation |
|---|---|
| Black screen / unusable session after registering | Shift-at-logon fallback, explorer fallback on crash loop, snapshot before registry change, `--unregister` via Task Manager > Run |
| HKCU Winlogon Shell ignored on some builds | test early; fallback doc for HKLM (admin) |
| Pipe name squatting by another user | `FILE_FLAG_FIRST_PIPE_INSTANCE`; TODO: verify server PID owner in client |
| Host main thread blocked by slow child write | small messages, 64 KiB buffers; TODO: per-client writer queue |
| Undocumented explorer contracts (ShellReadyEvent, tray internals, WorkerW spawn msg 0x052C) | research + per-feature compat tests with real apps |
| ITaskbarList3 needs explorer-side COM object (`CLSID_TaskbarList` talks to taskbar via messages) | implement the private window messages on Shell_TrayWnd; verify with test app |
| Shell extensions crash in-process (files/desktop) | crash isolation + restore; later: optional out-of-proc handler host |
| 10 MB RAM goal vs COM/shell DLL load | lazy-load shell32/COM only when needed, measure per step |
| Win11 updates change private APIs | feature-detect, never hard-fail |

## tb-search (instant file search)

Elevated logon task `TbSearch` (`tb-search --install`, `--uninstall`). Reads the MFT of
every fixed NTFS drive with FSCTL_ENUM_USN_DATA, then follows the USN journal
(FSCTL_READ_USN_JOURNAL, blocking) to stay current. Index: records by MFT record
number (12 bytes) + one UTF-8 name arena. Queries on `\\.\pipe\tb-search` (DACL:
current user + SYSTEM, medium integrity may write): `max<TAB>flags<TAB>query`, one path
per line back. Client: `common::search::query`. The Start menu uses it first and falls
back to the Windows Search index, then a short folder walk.

Measured (VM, C: 274k entries): full index 556 ms, 12.6 MB; query 5-12 ms.

Note for agents testing from the Claude desktop app: its shell runs inside the app's
package container, so %LOCALAPPDATA% writes of processes started from there go to
`%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Local`. Read the real folder via
`\\localhost\c$\Users\<user>\AppData\Local\Taskbar`.
