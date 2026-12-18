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

## Step 3: tray + show desktop
Dev mode (explorer running): only S1 works; tray icons still go to explorer.
| # | do | expect |
|---|---|---|
| S1 | click the thin strip at the far right of our bar, then again | all windows minimize; second click restores them |

Shell mode (the tray only works when we ARE the shell). **VM/test machine only. Take a snapshot first.**
Wallpaper/desktop icons do not exist yet: the desktop is black. That is expected.
1. Copy the binaries to a fixed folder, e.g. `C:\tb\`.
2. Run `C:\tb\tb-host.exe --register`, then sign out and sign in.
3. Emergency exits, if anything goes wrong:
   - Hold **Shift** while signing in: explorer starts instead.
   - Ctrl+Alt+Del > Task Manager > Run new task: `C:\tb\tb-host.exe --unregister`, then `explorer.exe`.
   - Revert the snapshot.

| # | do | expect |
|---|---|---|
| S2 | sign in | bar at bottom within ~2 s; startup apps with tray icons (OneDrive, Defender, audio...) appear right of tasks |
| S3 | left-click / right-click a tray icon (e.g. volume, Defender, any app) | app reacts / its context menu opens and gets focus |
| S4 | start an app with a tray icon, then quit it | icon appears / disappears |
| S5 | `Stop-Process -Name tb-taskbar -Force` (from start > Command Prompt: `taskkill /f /im tb-taskbar.exe`) | bar comes back, tray icons come back (TaskbarCreated) |
| S6 | Alt+Tab, open/close windows | task buttons update (shell hook in shell mode) |
| S7 | maximize a window | it stops above the bar (work area) |
| S8 | `.\mem.ps1` after 1 min | report all rows |
| S9 | finally: start > Command Prompt > `C:\tb\tb-host.exe --unregister`, sign out/in | explorer is back |

Report: pass/fail per row, mem.ps1, `host.log` + `taskbar.log`, screenshot of the bar.
Known gaps: no tray tooltips/balloons yet, no overflow chevron, no wallpaper, apps using AppBars (SHAppBarMessage) not handled in shell mode yet.

## Results
| date | build | test | result |
|---|---|---|---|
| 2026-12-15 | 756735a | T1/T2 (exes started by hand, host adopted them) | pass. host 1.69 MB private / 8.18 MB WS / 14 threads; each stub ~0.5 MB private / 3.9 MB WS / 1 thread |
| 2026-12-15 | 36e5443 | B1–B10 (user: "looks ok, very fast") | pass. taskbar 2.08 MB private / 16.08 MB WS / 4 threads; host 1.36 MB / 6 threads |
| 2026-12-15 | 19dd5b2 | S8 mem (user: "good so far") | taskbar 1.82 MB private / 9.98 MB WS / 2 threads; host 2.04 MB / 6 threads; taskbar started 2 min after host (restart) |
| 2026-12-15 | 26171cc | S1–S7 shell mode | pass. No volume icon (expected: explorer-internal system icon, not Shell_NotifyIcon). Alt+Tab = classic win32k fallback (Win11 Alt+Tab UI lives in explorer) |
| 2026-12-15 | a3c9384 | V1–V7, V9 dev mode (agent-run on VM) | V1–V4 pass. V2 gap: packaged (AppX) apps like Notepad absent (no .lnk). V5 text pass ("Not connected" → "No internet, local network only" → "Internet access"); red cross not verified visually. V6 flyout/slider/mute/Esc pass; **wheel bug**: multi-notch delta counted as one step (fixed in a0cb94e, verified: 5 notches = +10%). V7 menu shows 3 items; actions not exercised. V9 taskbar 9.23 MB private / 54 MB WS / 7 threads after start menu (2 MB before); 8.87 MB after repeated use, so no leak: one-time shell32 cost of SHGetFileInfo. Near the 10 MB budget. V8 not run |
## Step 4: start menu, network/volume icons, tooltips
Dev mode works for V1–V7. V8 needs shell mode (snapshot, `--register`, Shift-at-logon fallback).
| # | do | expect |
|---|---|---|
| V1 | click start | classic menu: Programs ▸, Settings ▸, Command Prompt, Run..., Sign out/Restart/Shut down |
| V2 | Programs ▸ | cascading folders + apps (user + all-users merged), small icons; launching works |
| V3 | Run... | classic Run box; `notepad` starts |
| V4 | hover task / tray / clock / show desktop | tooltip after ~0.5 s: window title / app tip / long date / "Show desktop" |
| V5 | network icon: hover, pull the cable or disable the adapter | text matches; icon goes dim with a red cross |
| V6 | volume icon: click, drag slider, click speaker, wheel over icon | flyout opens; level/mute change; icon waves follow; closes on click outside or Esc |
| V7 | volume icon right-click | Volume mixer / Sound settings / Mute work |
| V8 | (shell mode) hardware volume keys | volume changes, icon updates |
| V9 | `.\mem.ps1` after start menu used + 1 min idle | report tb-taskbar row |

| 2026-12-15 | 3be5605 | start menu RAM (agent, VM) | fresh 2.09 MB; after Programs + Accessories opened 2.32 MB (was +3.0 MB with SHGetFileInfo). Icons visually unchanged |

## fileops (agent-run on VM, 4 vCPU, SATA virtual disk, Defender on)
Test data: 100 dirs x 200 files x 4 KB (78 MB) + one 2 GB file. CLI: `tb-fileops copy|move|delete [--threads N] [--overwrite] [--ui] SRC... DST`. IPC: `tb-host --job copy SRC... DST`.
| date | commit | test | result |
|---|---|---|---|
| 2026-12-15 | b1774ce | copy small+big, MD5 compare | 20,001/20,001 identical |
| 2026-12-15 | fceeb44 | kill CLI mid 2 GB copy, start service | resumed 1 item, identical |
| 2026-12-15 | fceeb44 | kill CLI after 8,211 small files, start service | resumed 11,808 items, 0 failed, 20,000 identical |
| 2026-12-15 | fceeb44 | IPC job via tb-host --job | copied, identical |
| 2026-12-15 | dd7376a | benchmark small files (noisy VM) | tb-fileops 8 thr ~3.9-4.4 s; robocopy /MT:8 ~2.8-3.1 s; robocopy single ~6.4-6.6 s |
| 2026-12-15 | dd7376a | benchmark 2 GB file | tb-fileops 1.7-2.2 s; robocopy /MT:8 1.8-2.9 s; single 1.8-2.2 s |
| 2026-12-15 | af366b1 | progress window | dark theme, graph, sweep, Pause holds (counters frozen), Resume, auto-close at end |
| 2026-12-15 | 6d07039 | folder timestamps after copy (3 levels, dated 2020) | all 3 copies keep 2020-01-02 03:04:05 |
| 2026-12-15 | 6d07039 | `delete` folder + file | both in Recycle Bin, "deleted from C:\bench" |
| 2026-12-15 | cafb4c1 | copy onto existing files with --ask: Keep both + "for all" | prompt shown with sizes/dates; f (2).txt written, 2nd conflict auto-answered, originals untouched |
| 2026-12-15 | 113e1c4 | small files, 1 thread: fast path / CopyFile2 / robocopy | 3.8 s / 6.1-6.3 s / 6.1-6.5 s (fast path ~40% faster) |
| 2026-12-15 | 113e1c4 | small files, 8 thr ours vs robocopy /MT:8 | 3.4-3.6 s vs 2.6-2.8 s; Defender CPU per run: ours ~8.5 s, robocopy ~2.0 s. Gap = Defender scanning our unsigned exe harder, not copy code. md5 + mtimes identical |
| 2026-12-15 | 5e1f2e5 | pinned programs in shell mode | Claude (Admin), File Explorer, Edge pins shown left of tasks with icons; launch-as-admin not clicked by agent (UAC) |
| 2026-12-15 | ef63f46 | Defender real-time OFF: small 8thr ours vs robocopy /MT:8 | 1.64-1.75 s vs 2.68-2.96 s (ours ~40% faster; robocopy unchanged vs Defender on) |
| 2026-12-15 | ef63f46 | Defender OFF: small 1thr ours vs robocopy | 3.2-3.5 s vs 5.2-5.6 s |
| 2026-12-15 | ef63f46 | Defender OFF: 2 GB file | ours 1.3 / 3.0 s, robocopy 1.9 / 1.2 s (disk noise, on par). md5 identical |
| 2026-12-15 | 23068b8 | tb-files: open C:\Users\admin, double-click into code\taskbar, Back | Tree (Favorites/Libraries/Computer), breadcrumbs, folders-first sort, types, sizes, item count all shown; Back returns to code. Context menu, rename, paste, conflict flow not yet clicked through |
| 2026-12-15 | 27758b7 | tb-settings: Home, category page, search | Home card shows name, QEMU model, Windows 11 Pro for Workstations 25H2 build 26200.6584, i7-13700K 4 threads, 7.9 GB RAM, VirtIO GPU, 99.4 of 128 GB free, uptime; 9 tiles with counts. Network page lists 10 items; "mouse" finds 3 across categories. Launching items not clicked |
| 2026-12-15 | 27758b7 | tb-files: scroll System32, open a subfolder, Alt+Up | Same scroll position, previous folder selected |

| date | commit | what | result |
|---|---|---|---|
| 2026-12-15 | (this) | shell mode installed at C:\tb (`--register`) | taskbar + desktop up; Explorer may auto-restart until next sign-in (Winlogon restarts the shell it started) |
| 2026-12-15 | (this) | pinned + running merged (Claude Store app via alias reparse data) | pass |
| 2026-12-15 | (this) | network glyph: Ethernet in VM | pass (Wi-Fi arcs untested: no Wi-Fi adapter in VM) |
| 2026-12-15 | (this) | desktop: menu icons, Show icon names, per-icon Hide name, drag image | pass |
| 2026-12-15 | (this) | tray: hide by dragging off bar, chevron popup, drag back | pass |
| 2026-12-15 | (this) | tb-search: index C: (274k) 556 ms / 12.6 MB; query 5-12 ms; Start menu file results whole-drive | pass |
| 2026-12-15 | (this) | RAM idle (private): host 1.4, taskbar 5.0, desktop 3.9 MB | pass (<10 MB) |
| 2026-12-15 | (this) | Hover thumbnails: live previews of grouped windows, click switches, x closes, list follows to next button, hides on leave | pass |
| 2026-12-15 | (this) | Tray: network+volume same glyph font/size, wider cells; hover fades; popups fade in; Explorer W7 frame (sky title bar, glossy orbs, address icon) | pass (visual) |
| 2026-12-15 | (this) | Computer page: drive tiles with usage bars (free of total), W7 selection, disks first | pass |

## Real PC session 2026-12-16 (Win11 Pro 29648, 4 monitors incl. negative coordinates, 125% primary)
Deploy loop: `powershell -ExecutionPolicy Bypass -File tools\dev-deploy.ps1` (build, rename running exes, copy to C:\tb, `tb-host --stop`; Winlogon or a one-shot scheduled task restarts the shell).

| date | commit | what | result |
|---|---|---|---|
| 2026-12-16 | a6ac3b9 | wallpaper on 4 monitors (Fill) | each monitor shows the whole picture (was one image cut across the virtual screen) |
| 2026-12-16 | a6ac3b9 | secondary taskbars | 3 `Shell_SecondaryTrayWnd` bars, work area reserved, buttons for that monitor's windows, clock; Start on a secondary opens the menu on that monitor |
| 2026-12-16 | (this) | `ms-settings:display` before fix | SystemSettings starts without window, 0x80040900 (also from a normal-context scheduled task) |
| 2026-12-16 | (this) | ShellAppRuntime started by host | owns shell window after ~100 ms; Settings opens; our desktop/taskbar unchanged |
| 2026-12-16 | (this) | desktop right-click > Screen resolution | Windows Settings > Display |
| 2026-12-16 | (this) | Start > Control Panel; tb-settings > Personalization > Background | tb-settings opens; Windows Settings navigates to Background |
| 2026-12-16 | (this) | launches via `tb-host --exec` | helper exits after hand-off, no leftover processes |
| 2026-12-16 | (this) | windows minimized before start | moved off-screen (elevated windows excepted: UIPI) |
| 2026-12-16 | (this) | RAM private: host 1.8, taskbar 6.4 (4 bars), desktop 6.0, settings 2.8 MB; ShellAppRuntime 45 MB | pass (<10 MB for ours) |

Still to test by the user: Store apps from Start (Calculator, Store), an MSI install end to end, hot-plugging a monitor (bars rebuilt on WM_DISPLAYCHANGE), sign-out/sign-in (ShellAppRuntime started at logon before our desktop).

### Real PC 2026-12-16, second batch
| date | commit | test | result |
|---|---|---|---|
| 2026-12-16 | (this) | default pins | Notepad, Terminal, Task Manager, Calculator, Control Panel added once; existing pins kept |
| 2026-12-16 | (this) | right-click pin / task / empty bar / clock / Start row | new menus shown; Properties opens the sheet via `tb-host --exec properties` |
| 2026-12-16 | (this) | Files: Computer | monitor icon, PC info (name, OS, workgroup, RAM, CPU) when nothing is selected; Views menu works there (remembered) |
| 2026-12-16 | (this) | Files: Organize > hidden files / extensions | both on by default; extensions off hides them, rename keeps them |
| 2026-12-16 | (this) | drag a folder onto Favorites; right-click > Remove | added at top / removed, kept in files.ini |
| 2026-12-16 | (this) | `\\192.168.1.183` (needs login) | "access denied" opens the Connect dialog pre-filled |
| 2026-12-16 | (this) | `ftp://ftp.gnu.org/gnu` | 387 items, subfolder, Download to Downloads ok |
| 2026-12-16 | (this) | Organize > Open folders in Files on / off | HKCU keys written, folder from shell opens Files; off removes them |
| 2026-12-16 | (this) | desktop icon dropped on the taskbar | lands inside a work area; monitor = where the cursor is |

To test by the user: Ctrl+mouse wheel in Files (the test tool can't hold Ctrl while scrolling), SMB with your user/password (with and without drive letter), an FTP server with login, WebDAV.

### Real PC 2026-12-16, tray flyouts
| date | commit | test | result |
|---|---|---|---|
| 2026-12-16 | (this) | lower display: drag icon to the far left | stays fully visible (label too); was 64 px past the edge |
| 2026-12-16 | (this) | click speaker | flyout: output devices, device volume, per-app sliders (Firefox, System sounds), links; switching device both ways works |
| 2026-12-16 | (this) | click network icon | Ethernet, IP, link speed, settings links; no location prompt |
| 2026-12-16 | (this) | click clock (primary and secondary bar) | time with seconds, long date, month calendar (navigates), date/time settings link |

To test by the user: app sliders while music plays, mute buttons, mouse wheel over a slider, a PC with Wi-Fi.
| 2026-12-16 | (this) | network flyout with Wi-Fi adapter (Intel AX211, not connected) | Wi-Fi on/off row, 5 networks with signal, saved one marked; not connected/disconnected in test (would change your network) |
| 2026-12-16 | (this) | Bluetooth icon left of network | shown while a radio is on; flyout: On, paired devices (none here, matches PnP), add device / send files / settings |
| 2026-12-16 | (this) | network flyout while scanning | header "Wi-Fi - scanning for networks..." for 5 s after each scan; rescans every 15 s while open |
| 2026-12-16 | (this) | Settings link while Windows Settings is open on another monitor | moves to the clicked monitor, in front |
| 2026-12-16 | (this) | default pins migration | Notepad/Terminal/Task Manager/Calculator/Control Panel removed; Windows Media Player Legacy (.mp4 default) added; own pins kept |
| 2026-12-16 | (this) | Bluetooth flyout | "searching nearby..." then found device listed ("click to pair"); Add a device opens the wizard |
| 2026-12-16 | (this) | tb-settings > Taskbar / Personalization > Taskbar options | 3 options apply live: bars off on other displays (work area freed), back on, pins + all windows on lower bar; rapid clicks OK |
| 2026-12-16 | (this) | fileops progress window when a copy runs long enough to paint (conflict prompt) | crashed in user32 (DrawTextW given a dangling pointer for an empty string); fixed, window shows the prompt |
| 2026-12-16 | (this) | copy into the source folder (--keep-both) | a (2).txt created |
| 2026-12-16 | (this) | Win key | our Start menu opens; Windows 11 Start no longer |
| 2026-12-16 | (this) | Win+Shift+S | screen clip overlay (ScreenClippingHost) opens |
| 2026-12-16 | (this) | tb-settings home, System pages, second launch with --page | one window, navigates; sound/display/startup pages filled |

To test by the user: drag files from Explorer into Files (folder, tree folder, empty area) and onto the desktop; Ctrl+C/Ctrl+V in Files in the same and another folder; pair a Bluetooth device from the flyout and from tb-settings > Bluetooth; tray icon shows dots while it is connected.
| 2026-12-16 | (this) | drag a file from Files over an AyuGram chat | AyuGram shows 'Drop files here' with the file image; cancelled without sending |

To test by the user: drop a file into a chat/mail; drag folders onto Favorites and tree folders; drag from Files into Explorer (move on same drive).
| 2026-12-16 | (this) | System32 walk | 19559 items, 3 unreadable folders: now skipped instead of aborting. To test by the user: Ctrl+C System32, Ctrl+V into D:\ (progress window, speed graph). |
| 2026-12-16 | (this) | taskbar icons at 125 % | crisp; Windows Settings (UWP) and Windows Security show their icons; taskbar 7.2 MB after trim |
| 2026-12-16 | (this) | Ctrl+X in Files | cut file shown grey until pasted / clipboard changes |
| 2026-12-16 | (this) | tray icons at 125 % | smooth (OBS, G HUB, Steam, Krita) |

To test by the user: connect the Buds3 Pro -> Bluetooth tray glyph gets a triangle on each side within ~1 s; disconnect -> they go.
| 2026-12-16 | 6f7d7ba | Buds3 Pro connected | Bluetooth tray glyph shows the triangles (confirmed by user) |
| 2026-12-16 | (this) | tb-settings dark (Windows apps dark), Aero glass on, switch to light | follows live, glass shows blurred desktop, toggles smooth; window opens at full size on the cursor's monitor |

To test by the user: sliders (Sound) and dropdowns in light/dark/Aero; App theme Light/Dark override.
| 2026-12-16 | (this) | tb-settings light + Aero | cards translucent, wallpaper colours show through, text crisp; inactive window falls back to solid (Windows acrylic behaviour) |
| 2026-12-16 | (this) | Colors > Card opacity, drag 0..100 in dark and light | live update, 100 = solid cards, 0 = clear |
| 2026-12-16 | (this) | Colors: App theme Light/Dark/Windows, Aero on/off, Card opacity, Glass tint, When not focused | Settings, Files and the copy window switch live; unfocused window fades to solid (or stays glass); context menus follow dark/light |
| 2026-12-18 | (this) | Plug in / pull a USB stick or disconnect a mapped network drive with Files open on it; open a new window while a drive spins up | drive appears/disappears in the sidebar without restart, window on it moves to Computer, new window opens at once |
| 2026-12-18 | (this) | Kill an app with a tray icon in Task Manager; restart an app that re-adds its icon | icon disappears within a second, no hover needed; no duplicate icon |
| 2026-12-18 | (this) | Over Remote Desktop: open Files, Settings, Start, tray flyouts | windows appear drawn at once, no fade, no glass |
| 2026-12-18 | (this) | VM: unzip a release, run Install.cmd, sign out/in; run Install.cmd again from a newer zip; run Uninstall.cmd (also via Task Manager > Run new task) | Taskbar starts after sign-in; update restarts on the new version; Explorer comes back |
| 2026-12-18 | (this) | Fresh VM: install, type a file name in Start before Windows Search finished indexing; with and without tb-search set up | results appear within ~1 s |
| 2026-12-18 | (this) | Open a CD/DVD in Files, eject it; open the empty drive | window moves to Computer, drive shows as empty; 'Insert a disc or medium into drive G:' |
| 2026-12-18 | (this) | With Files on Computer: insert a disc / plug a card; with Files inside the disc: eject | label + size appear once mounted; window goes to Computer within ~2 s |
| 2026-12-18 | (this) | Aero on, light and dark, accent-on-title-bars on and off: Settings and Files over a colourful wallpaper; click another window with 'Fade to solid' and with 'Keep glass'; RDP | wallpaper blurred behind (not one flat colour); fade -> solid / keep -> still glass; sidebar fully drawn; RDP solid |
| 2026-12-18 | proto/shader-backdrop | look.ini: aero=1, shader=aero (or liquid); open Settings, drag it over windows and between monitors, play a video behind it | blurred backdrop follows smoothly, no lag on drag, no yellow capture border; report RAM and GPU % in Task Manager |
| 2026-12-18 | proto/shader-backdrop | look.ini aero=1 + shader=aero/liquid; open Settings (tb-compositor starts), drag across monitors, resize, play a video behind; kill tb-compositor; close Settings and wait 30 s | backdrop follows, no lag; after kill: normal glass; compositor exits; report RAM of both and GPU % |

### Shader backdrops in Files and the copy window (branch proto/shader-backdrop)
1. look.ini: `aero=1`, `shader=aero`. Open Files and Settings, start a big copy. Expect: accent-tinted blurred glass, a soft diagonal sheen that stays put as you move the window (moves slightly).
2. `shader=liquid`: glass looks like a lens, the edges magnify the background.
3. Several Files windows at once: each gets its own backdrop. Report tb-compositor RAM (`tools/mem.ps1`).
4. End tb-compositor in Task Manager: every window falls back to normal glass, nothing crashes.
5. Settings > Personalization > Colors, Aero glass on: "Glass style" lists Windows acrylic, Aero (Windows 7), Liquid glass and any .hlsl in `%LOCALAPPDATA%\Taskbar\shaders`. Switching changes Settings, Files and the copy window at once. Liquid: corners look like the rest of the edge.
6. Glass style = Liquid glass: four sliders appear (Refraction, Edge width, Edge light, Blur). Releasing a slider updates Settings, Files and the copy window. Corners bend smoothly, no diagonal line.
7. Glass shows = Wallpaper only: Print Screen / Snipping Tool show Settings, Files and the copy window with their glass. Change the wallpaper: the glass follows within a second. Glass shows = Live screen: windows behind show through, screenshots hide our windows (expected).
8. Glass mode Normal vs Performance: drag a Files window around quickly in both; Performance should feel the same with lower CPU (Task Manager, tb-compositor). Normal shows windows behind; Performance only the wallpaper.
9. Glass mode Normal: put Settings partly over a Files window. Settings' glass must show Files behind it (blurred), and a normal window (e.g. Notepad) between them must hide that part of Files.
10. Glass mode Normal, nothing moving: tb-compositor 0% CPU and 0% GPU in Task Manager. Drag a glass window: light load. Glass GPU > Power saving: same on the integrated GPU (compositor.log says gpu: Intel...).
11. Glass mode Normal: glass windows show in OBS, Snipping Tool and Print screen. A window behind (move it, type in it, play a video) shows live in the glass. Nothing moving: 0% CPU/GPU for tb-compositor.
12. Colors > Glass style Aero: Frost and Blur sliders appear; dragging and letting go makes the glass more solid / softer in Settings, Files and the copy window.
