@echo off
setlocal
rem Back to Windows Explorer. Works even when Taskbar is broken
rem (Ctrl+Alt+Del, Task Manager, "Run new task", then this file).
set "HERE=%~dp0"
if exist "%HERE%tb-host.exe" "%HERE%tb-host.exe" --unregister
if exist "%HERE%tb-host.exe" "%HERE%tb-host.exe" --stop >nul 2>&1
taskkill /im tb-taskbar.exe /im tb-desktop.exe /im tb-files.exe >nul 2>&1
timeout /t 3 /nobreak >nul
tasklist /fi "imagename eq explorer.exe" 2>nul | find /i "explorer.exe" >nul || start "" explorer.exe
echo.
echo Windows Explorer is back.
echo You can now delete the folder %LOCALAPPDATA%\Programs\Taskbar
echo (your settings are in %LOCALAPPDATA%\Taskbar).
pause
