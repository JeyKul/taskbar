# Original spec (verbatim, name filled in)

Rebuild the Windows 11 taskbar, Explorer and desktop from scratch as an open-source shell replacement. Name: Taskbar.

Scope: Windows 7-inspired taskbar, Explorer and desktop, very lightweight and fast. Use Rust (windows-rs), as it is the safest, fastest and most RAM-efficient practical option. No frameworks (no Electron, .NET or WebView).

Native behavior: Act like the original components. Apps and users must be able to treat it as the real taskbar and Explorer, so the external contracts stay compatible: Shell_NotifyIcon and the TaskbarCreated broadcast, ITaskbarList3/4 (progress, overlays, thumbnail buttons), AppBar/work area, shell window classes and messages (Progman/WorkerW), and shell namespace extensions and context menu handlers.

Internals are free: use native APIs by default, but replace any native component with a custom implementation if it is measurably more efficient (RAM, latency, CPU) and stays compatible. Examples: custom folder enumeration instead of IShellFolder where faster, a custom icon/thumbnail cache, a custom virtualized list, a custom file copy engine instead of IFileOperation. Benchmark native vs custom before replacing, keep the native path as fallback, and document the result.

Research the Windows 7 Human Interface Guidelines and match the W7 feel: spacing, animations, hover/press states, keyboard shortcuts, and context menus.

Architecture: 5 crash-isolated processes talking over versioned named-pipe IPC:
- shell-host: tiny supervisor registered as the shell (Winlogon Shell, HKCU first, fallback to original explorer.exe). Restarts crashed parts and stores session state. Also performs shell startup duties: Run/RunOnce keys, Startup folders, shell-ready signals, TaskbarCreated broadcast.
- taskbar: Start launcher (own start menu with program and file search, since the Win11 one is undocumented), grouped task list, tray, clock, thumbnails.
- files: Explorer replacement. Folder views, navigation, address bar, search, IContextMenu, drag&drop. Priority is very fast folder open and file launch (async enumeration, virtualized list, lazy icons, cache).
- desktop: owns the desktop. Progman/WorkerW-compatible windows (so wallpaper tools can attach), wallpaper rendering (IDesktopWallpaper, multi-monitor, slideshow), desktop icons from the user and public Desktop folders via the shared folder-view code of files, with selection, drag&drop, rename, sort/grid-snap, context menu, persisted icon positions, Recycle Bin / This PC icons, show desktop, per-monitor DPI, and SHChangeNotify updates.
- fileops: headless copy/move/delete service with a disk journal. It resumes after a crash, writes to temp files then renames, supports pause/cancel, and keeps running if files crashes.

Copy engine (as fast as possible, multicore):
- Parallel worker pool sized to cores and device type. Many small files: several files in parallel. Large files: chunked parallel read/write with overlapped I/O or IOCP, optionally IoRing on Win11.
- Same-volume move: rename only. Same-volume copy on ReFS/Dev Drive: block cloning (FSCTL_DUPLICATE_EXTENTS_TO_FILE). Network shares: server-side copy (FSCTL_SRV_COPYCHUNK) when supported.
- Large aligned buffers, unbuffered I/O for big files, sequential-scan hints, destination preallocation, no cache pollution.
- Adaptive tuning: detect SSD/NVMe vs HDD (HDD: sequential, few threads) and benchmark thread count and chunk size at runtime.
- Fast directory scanning (NtQueryDirectoryFile with large buffers) so copying starts before the scan finishes.
- Preserve ACLs, timestamps, attributes, ADS, symlinks, long paths. Optional hash verification.
- Benchmark against Explorer, robocopy and TeraCopy; report MB/s and files/s (small files, large file, mixed, HDD, network).

Crash recovery: shell-host atomically persists per-window state (path, tabs, view, sort, scroll, selection, rect). After an unclean death (no "closed" IPC message), it reopens the same windows and falls back to the nearest existing parent if the path is gone. Add restart-loop limits. The taskbar re-registers tray icons and restores pinned state. The desktop restores icon positions from a persisted layout file.

Design phases:
1. Working prototype with a flat W7-style look and a data-driven theme system.
2. Aero glass (DWM blur/acrylic plus custom rendering) as a theme.
3. Win8/10/11 themes.

Goals: idle RAM under 10 MB per process, fast start, minimal dependencies, LTO, panic=abort.

Environment: Win11 VM via SSH. First verify SSH and the MSVC Rust toolchain, and take a snapshot. Snapshot again before any shell registry change. Never touch the host.

Process:
1. Short architecture, IPC protocol and risk list.
2. Cargo workspace.
3. MVP order: shell-host, desktop (wallpaper + icons, so the session is usable), taskbar, fileops, files, theme system.
After each step, build, run in the VM, and report RAM and crashes. Ask only when blocked; otherwise decide and document.

## Amendment (2026-12-15, user)
No VM available yet. The dev machine must stay untouched (repo only). The user runs tests on a
separate machine and reports back. Push everything to GitHub immediately. Stay token efficient.
