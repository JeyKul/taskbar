# Manual test plan (run on the TEST machine, never on the dev machine)

## Get binaries
GitHub > Actions > latest green `ci` run > artifact `taskbar-<sha>` > unzip to e.g. `C:\tb\` (flat: all `tb-*.exe` + `mem.ps1`).
If a script is blocked: `powershell -ExecutionPolicy Bypass -File .\mem.ps1`.
Logs: `%LOCALAPPDATA%\Taskbar\logs\*.log`. RAM: `.\mem.ps1`.

## Step 1: host + stubs (dev mode, explorer keeps running, no registry change)
Run in PowerShell in `C:\tb\`:
| # | do | expect |
|---|---|---|
| T1 | `.\tb-host.exe` | tb-host, tb-desktop, tb-taskbar running (`.\mem.ps1`) |
| T2 | `.\mem.ps1` after 30 s idle | each < 10 MB private; report numbers |
| T3 | `Stop-Process -Name tb-taskbar -Force` | restarted within ~1 s, new PID |
| T4 | kill tb-taskbar 7× within 60 s | after 6th crash: not restarted, host.log says `giving up` |
| T5 | restart host: `.\tb-host.exe --stop`, then `.\tb-host.exe` | all exit within 5 s; then start fresh |
| T6 | `Stop-Process -Name tb-host -Force`, wait 5 s, `.\tb-host.exe` | children survive, host.log says `adopting pid` |
| T7 | start `.\tb-host.exe` twice | second exits at once, log `host already running` |
| T8 | `.\tb-host.exe --stop` | everything exits, `Get-Process tb-*` empty |

Report: mem.ps1 output from T2, pass/fail per test, `host.log` if anything fails.

## Not yet
Do NOT run `--register` yet: desktop/taskbar are stubs, the session would be a black screen.
