# Backlog (taskbar)

Found in testing or deferred. Top = next.
- Start menu RAM: first open costs ~7 MB private (shell32 caches via SHGetFileInfo), taskbar ~9 MB vs 10 MB budget. Try: extract icons with PrivateExtractIconsW/IShellLink target icon only, or load icons in a short-lived helper.
- Start menu: packaged (AppX/MSIX) apps missing (Notepad, Settings, Terminal). Enumerate shell:AppsFolder.
- More system icons: battery, input language (volume + network done).
- Tray balloons/toasts (NIF_INFO), overflow chevron for hidden icons (tooltips done).
- AppBar server in shell mode: WM_COPYDATA dwData=0 (SHAppBarMessage), Shell_NotifyIconGetRect (dwData=3).
- Own Alt+Tab (W7 style, DWM thumbnails); without explorer Windows falls back to the classic win32k switcher.
- Task grouping by AppUserModelID, pinned items, jump lists.
- ITaskbarList3/4 (progress, overlay, thumbnail buttons), live thumbnails on hover (DwmRegisterThumbnail).
- Start menu: file search, recent items (classic Programs menu done).
- Multi-monitor bars, auto-hide, task button overflow paging.
- Host: one WaitForMultipleObjects thread instead of one waiter thread per child.
