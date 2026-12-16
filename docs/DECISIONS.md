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
| 2026-12-16 | Real PC (Win11 Pro 29648, 4 monitors) is now also a dev+test machine; agent may install tools, build, deploy to C:\tb, restart the shell, push | user decision |
| 2026-12-16 | Local toolchain = rustup + `xwin` CRT/SDK libs + rust-lld (user `~/.cargo/config.toml`); manifests embedded as .res from build.rs instead of /MANIFEST:EMBED (no mt.exe) | VS Build Tools installer fails with "Certificate is invalid" on both machines; .res works with link.exe (CI) and lld |
| 2026-12-16 | Shell mode starts `ShellAppRuntime.exe` before our parts (Win11; marks `RunStuffHasBeenRun` first); our desktop hides its Progman. Costs ~45 MB private (Windows' process) | without it every Store app (Settings, ms-settings: links, Calculator...) starts without a window: activation fails 0x80040900 and looks hung. It only starts while nobody owns the shell window |
| 2026-12-16 | All launches from taskbar/start/desktop/files/settings go through `tb-host --exec` (short-lived helper) | ShellExecute on a UI thread froze the bar for the length of a slow launch; frozen windows also block installers that broadcast WM_SETTINGCHANGE with SendMessage |
| 2026-12-16 | Control Panel `/name` pages and Explorer-hosted .cpl pages (appwiz, ncpa, firewall, powercfg) map to Settings pages or standalone tools; Start "Control Panel" opens tb-settings | those pages are hosted inside explorer.exe; plain .cpl dialogs (mouse, sound, region...) still run standalone |
| 2026-12-16 | Multi-monitor: secondary bars show only windows on their monitor; primary bar shows all (Windows' "main taskbar and taskbar where window is open") | keeps the primary bar unchanged; no per-monitor state in bar.rs |
## Benchmarks
Format: component | native | custom | machine | verdict.
| start menu icons (62 items, private bytes delta) | SHGetFileInfo +3.0 MB | .lnk parse + PrivateExtractIconsW +0.23 MB | VM, Win11 26200 | custom; SHGetFileInfo kept as fallback |
| 2026-12-15 | fileops copies files <= 1 MB with its own read/write (CopyFile2 for ADS, encrypted, compressed, sparse, reparse, > 1 MB) | 40% faster single-thread; keeps Zone.Identifier via fallback |
| 2026-12-15 | Remaining small-file gap vs robocopy /MT is Defender (4x more scan CPU for our unsigned exe). Fix = code signing for releases, not code | measured MsMpEng CPU per run; confirmed: with Defender off ours is ~40% faster than robocopy /MT:8 |
| 2026-12-16 | Files settings in `files.ini` (hidden files + extensions shown by default, views, Favorites, network places) | one small text file next to the logs; no registry |
| 2026-12-16 | Network: SMB/WebDAV "mounted" = drive letter (WNetAddConnection2), FTP "mounted" = Windows network location; unmounted = place in Files only. Passwords in Credential Manager, FTP via WinINet | uses what Windows already has, no own protocol code, no passwords in our files |
| 2026-12-16 | "Open folders in Files" = HKCU Directory/Drive verb + File Explorer CLSID override, off by default | reversible per user; `explorer.exe <path>` started directly by other programs is not redirected (would need HKLM IFEO) |
| 2026-12-16 | App icons drawn by `tools/make-icons.ps1`, embedded as RT_GROUP_ICON 1 by `tools/manifest_res.rs` | own artwork (Explorer-like shapes, different colours), no rc.exe needed |
| 2026-12-16 | Tray flyouts (volume+mixer+device switch, network, clock+calendar) share one owner-drawn popup (`flyout.rs`); default device set via IPolicyConfig (undocumented, used by every audio switcher) | one small window class instead of three; no public API exists to change the default device |
| 2026-12-16 | Network flyout lists Wi-Fi networks only when location access is already allowed; otherwise a "Show networks" row scans on click (Windows then asks). New networks go to `ms-availablenetworks:` for the password | Wi-Fi scan APIs trigger the Windows location prompt; it should only come from a user click |
| 2026-12-16 | Desktop icons: no LVS_EX_SNAPTOGRID; our snap picks the monitor under the cursor and keeps the label inside its work area | the list view's own grid is global, so icons on monitors not aligned to it went past the edge |
| 2026-12-16 | Bluetooth: own tray icon + flyout (not in the network one), paired devices via bthprops, no device inquiry; pairing and on/off go to Windows Settings | basic, no WinRT; inquiry would scan the radio for seconds each time |
| 2026-12-16 | Default taskbar pins: Files, default browser (http), default media player (.mp4) only; tools from the first version (Notepad, Terminal, Task Manager, Calculator, Control Panel) removed once | user: tools belong in the Start menu |
| 2026-12-16 | Settings pages: the exec helper moves the (single) Windows Settings window to the monitor that was clicked and to the front | it reused its old window on another monitor behind others, so it looked like nothing opened |
| 2026-12-16 | Bluetooth "Add a device" = DevicePairingWizard.exe; the flyout searches (inquiry, ~5 s, own thread) on open and every 15 s while open, none while closed; click a found device to pair (Windows pairing UI) | `ms-settings-connectabledevices:` did nothing here |
| 2026-12-16 | Taskbar options in `taskbar.ini` (all displays, all windows everywhere, pins everywhere); tb-settings writes, posts `TbTaskbarOptionsChanged`, taskbar rebuilds after 300 ms | basic, live, no registry |
| 2026-12-16 | tb-settings rebuilt as Windows 11-style pages (System, Devices, Network, Personalization, Apps, Accounts, Time, Accessibility, Privacy) with own owner-drawn cards; Windows Settings only for what we don't do yet; audio/wifi/bt/net/reg code moved to common and shared with the taskbar flyouts | user: one standalone settings/control panel, everything inside |
| 2026-12-16 | Lone Win press: replay as Win down, unassigned VK 0xE8, Win up (tagged dwExtraInfo) so Windows' own Start never sees a lone tap; Win+Shift+S opens ms-screenclip: | Win key opened the Windows 11 Start menu; our Win+S grab ate Win+Shift+S |
| 2026-12-16 | Drop from Explorer: DragAcceptFiles/WM_DROPFILES (no OLE drop target) in Files and on the desktop; same drive moves, other copies, Ctrl copies, Shift moves | basic, no COM object, no RAM cost |
| 2026-12-16 | Paste into the folder the files came from = copy with "(2)" names (--keep-both), like Explorer | it asked a conflict question for every file |
| 2026-12-16 | Bluetooth pairing via WinRT DeviceInformationPairing.PairAsync (classic, then LE), the bthprops dialog only as fallback; tray glyph gets a dot each side while a device is connected (re-read on DBT_DEVNODES_CHANGED, 800 ms debounce) | old dialog was odd and didn't set up services; user wanted connection visible |
| 2026-12-16 | Drag out of Files = shell data object (GetUIObjectOf) + SHDoDragDrop (shell drag image and drop source, no own COM objects); Files uses OleInitialize; drops onto our own tree/Favorites arrive as WM_DROPFILES | dragging files into other apps (chat, mail) did nothing |
| 2026-12-16 | fileops plan: unreadable folders/entries are skipped (listed), not fatal; a job that cannot start with --ui shows a message box | copying System32 failed silently on 3 access-denied folders (config\BFS, LogFiles\WMI\RtBackup, WebThreatDefSvc) |
| 2026-12-16 | Task icons at the bar's exact pixel size: window icon if it already matches, else CopyImage(LR_COPYFROMRESOURCE), else the exe's icon (SHDefExtractIcon; not for script/DLL hosts), else the window icon; UWP frames (ApplicationFrameHost) get the app logo via PKEY_AppUserModel_ID -> shell:AppsFolder item image | DrawIconEx shrinking 32 px icons to 30 px looked rough; UWP frames have no icon |
| 2026-12-16 | Cut in Files: LVIS_CUT callback state plus grey text via custom draw while cut items are on the clipboard (checked by clipboard sequence number) | cut items looked like copied ones |
| 2026-12-16 | Bluetooth connected mark = small outward triangles left and right of the glyph (Samsung style) | user's S24 shows it that way |
| 2026-12-16 | Tray icons (and task icons with no exact-size source) are resampled once to the tray/bar size with our own area-average/bilinear filter on premultiplied alpha, then drawn 1:1 | DrawIconEx stretching (16->20, 32->20 px at 125 %) looked jagged; no WIC/GDI+ dependency |
| 2026-12-16 | tb-settings theme: colours are runtime (light/dark from AppsUseLightTheme or look.ini override, accent from AccentPalette: Dark1 on light, Light2 on dark), live on ImmersiveColorSet / colorization change; dark title bar via DWMWA_USE_IMMERSIVE_DARK_MODE | Windows 11 look in both modes |
| 2026-12-16 | Aero = DWM acrylic (DWMWA_SYSTEMBACKDROP_TYPE 3) with the frame extended over the client; paint into a 32-bit DIB, background-coloured pixels -> alpha 0, rest opaque; the search Edit becomes a layered child so its GDI text stays opaque. Option in %LOCALAPPDATA%\Taskbar\look.ini (theme, aero), shared with our other apps later | glass look without own compositor; small halo on text drawn directly on glass in light mode accepted |
| 2026-12-16 | Rounded shapes anti-aliased: straight parts filled, corners 4x4 supersampled and AlphaBlended; dropdowns are owner-drawn menu items in theme colours | GDI RoundRect/Ellipse edges looked jagged, system menus didn't match |
| 2026-12-16 | Aero cards are translucent layers: each frame painted over black and over white, alpha = 1 - (white - black), colour = over-black (premultiplied); surfaces are (tint, opacity) pairs (light: white 55-80 %, dark: white 6-10 %); menus and the search box use the solid colours | user: solid blocks on glass looked wrong; exact per-pixel alpha incl. anti-aliased text |
