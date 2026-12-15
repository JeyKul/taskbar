# Backlog (taskbar)

Found in testing or deferred. Top = next.

## fileops (next)
- IPC: job submit/progress/pause/cancel messages (host relays files <-> fileops).
- Progress window (user spec): Windows 11 look (rounded, Mica, light/dark) + W7-style animated progress shimmer. Informative: live speed graph (MB/s over time), time left, items/bytes left, current file name, Pause/Resume + Cancel, conflict prompt (skip/overwrite/keep both). Custom GDI/D2D drawing, no comctl32 progress bar.
- Small-file throughput: done (fast path, folder interleave). Rest is Defender cost of an unsigned exe: sign release builds (BACKLOG release).
- Copy dir symlinks/junctions, restore directory timestamps after copy, Recycle Bin for delete.

## taskbar
- Taskbar RAM after a launch via ShellExecute: +1.3 MB, Run box +0.4 MB (shell32 one-time). Consider launching via a helper if budget gets tight.
- More system icons: battery, input language (volume + network done).
- Tray balloons/toasts (NIF_INFO), overflow chevron for hidden icons (tooltips done).
- AppBar server in shell mode: WM_COPYDATA dwData=0 (SHAppBarMessage), Shell_NotifyIconGetRect (dwData=3).
- Own Alt+Tab (W7 style, DWM thumbnails); without explorer Windows falls back to the classic win32k switcher.
- Task grouping by AppUserModelID, pinned items, jump lists.
- ITaskbarList3/4 (progress, overlay, thumbnail buttons). Live thumbnails on hover: done; Aero Peek (fade other windows while hovering a preview): todo.
- Start menu: recent items per program (jump lists). File search: done (tb-search).
- Multi-monitor bars, auto-hide, task button overflow paging.
- Host: one WaitForMultipleObjects thread instead of one waiter thread per child.

- Settings: native in-app pages (display, sound, network, personalization, apps...) instead of opening Windows Settings/Control Panel (user request 2026-12-15).
- Files and Settings: dark mode (with the Aero theme work).

- Tablet mode (idea from user, 2026-12-15): touch-friendly bar/Start (bigger targets, full-screen Start), auto when no keyboard (convertible) or by toggle.
- Desktop: drop icons onto folders (move into), drag image with labels.
