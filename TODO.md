# TODO

Plans for the shell, in rough order. Finished items move to `docs/TESTING.md`
(results) and get removed here. Details and notes: `docs/BACKLOG.md`.

## Next up
- [ ] Aero Peek: while hovering a window preview, fade all other windows (show only that one).
- [ ] Own Alt+Tab (W7 style, live DWM thumbnails); without Explorer Windows falls back to the classic switcher.
- [ ] Tray system icons: battery, input language.
- [ ] Computer page: group headers ("Hard Disk Drives", "Devices with Removable Storage") like W7.

## Taskbar
- [ ] Jump lists / recent items per program (right-click on a button, Start menu).
- [ ] ITaskbarList3/4: progress on buttons, overlay icons, thumbnail toolbar buttons.
- [ ] Tray balloons / toasts (NIF_INFO).
- [ ] AppBar server in shell mode (SHAppBarMessage via WM_COPYDATA 0, icon rect query 3).
- [ ] Multi-monitor bars, auto-hide, task button overflow paging.
- [ ] Host: one WaitForMultipleObjects thread instead of one waiter thread per child.
- [ ] RAM: launch programs via a helper if shell32 load (+1.3 MB) gets tight.

## Explorer (tb-files)
- [ ] More of the W7 look: content-area header on Libraries, preview pane, help button.
- [ ] Dark mode (together with the Aero/theme work).

## Desktop
- [ ] Drop icons onto folders (move into), drag image with labels.

## File operations (tb-fileops)
- [ ] IPC: submit/progress/pause/cancel jobs (host relays between files and fileops).
- [ ] Progress window: W11 look (rounded, Mica, light/dark) with W7 shimmer, live speed graph,
      time left, items/bytes left, current file, Pause/Resume/Cancel, conflict prompt.
- [ ] Copy directory symlinks/junctions, restore folder timestamps, Recycle Bin for delete.
- [ ] Sign release builds (Defender scans unsigned exes, slows small-file copies).

## Settings
- [ ] Native pages (display, sound, network, personalization, apps) instead of opening
      Windows Settings / Control Panel.

## Search (tb-search)
- [ ] Search page in Explorer (search box uses the index for "whole drive" scope).
- [ ] Settings: which drives to index, hidden/system files toggle.

## Ideas for later
- [ ] Tablet mode: touch-friendly bar and Start (bigger targets, full-screen Start), automatic
      on convertibles without keyboard or by toggle.
- [ ] Wi-Fi glyph check on real hardware (VM has only Ethernet).
