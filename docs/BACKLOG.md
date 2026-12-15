# Backlog (taskbar)

Found in testing or deferred. Top = next.
- System tray icons explorer hosts itself (not Shell_NotifyIcon): volume (Core Audio, COM), network, battery, input language. Needs `windows` crate.
- Tray tooltips (NIF_TIP / NIF_SHOWTIP), balloons/toasts (NIF_INFO), overflow chevron for hidden icons.
- AppBar server in shell mode: WM_COPYDATA dwData=0 (SHAppBarMessage), Shell_NotifyIconGetRect (dwData=3).
- Own Alt+Tab (W7 style, DWM thumbnails); without explorer Windows falls back to the classic win32k switcher.
- Task grouping by AppUserModelID, pinned items, jump lists.
- ITaskbarList3/4 (progress, overlay, thumbnail buttons), live thumbnails on hover (DwmRegisterThumbnail).
- Real start menu: programs + file search.
- Multi-monitor bars, auto-hide, task button overflow paging.
- Host: one WaitForMultipleObjects thread instead of one waiter thread per child.
