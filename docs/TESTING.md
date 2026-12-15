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

## Step 2: taskbar (dev mode, explorer keeps running)
Start only `.\tb-host.exe`. Our bar docks at the TOP (explorer's stays at the bottom).
| # | do | expect |
|---|---|---|
| B1 | look at top edge | dark bar 40 px: blue start square left, icons of open windows, clock+date right; maximized windows stop below it |
| B2 | open/close Notepad | icon appears/disappears within ~0.5 s |
| B3 | click a non-active icon / click the active one | window activates / minimizes; again restores |
| B4 | right-click icon > Close window | window closes |
| B5 | click start square | menu: Command Prompt, Task Manager, Settings, Sign out, Restart, Shut down. Test only the first 3 |
| B6 | wait for the minute to change | clock updates |
| B7 | `Stop-Process -Name tb-taskbar -Force` | bar reappears within ~1 s, work area restored |
| B8 | `.\tb-host.exe --stop` | bar disappears, top work area released |
| B9 | `.\mem.ps1` after 1 min idle | report tb-taskbar private/WS |
| B10 | 150 % scaling (if possible) | bar 60 px, sharp text |

Report: pass/fail per row, mem.ps1 output, `taskbar.log` + screenshot if something looks wrong.

## Not yet
Do NOT run `--register` yet: no desktop/wallpaper and no tray yet.

## Results
| date | build | test | result |
|---|---|---|---|
| 2026-12-15 | 756735a | T1/T2 (exes started by hand, host adopted them) | pass. host 1.69 MB private / 8.18 MB WS / 14 threads; each stub ~0.5 MB private / 3.9 MB WS / 1 thread |
| 2026-12-15 | 36e5443 | B1–B10 (user: "looks ok, very fast") | pass. taskbar 2.08 MB private / 16.08 MB WS / 4 threads; host 1.36 MB / 6 threads |
