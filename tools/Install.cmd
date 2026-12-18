@echo off
setlocal
rem Taskbar installer: per user, no admin rights. Run again to update.
set "DEST=%LOCALAPPDATA%\Programs\Taskbar"
set "SRC=%~dp0"
if not exist "%SRC%tb-host.exe" (
  echo tb-host.exe not found next to this file. Unzip the whole download first.
  pause
  exit /b 1
)

set RUNNING=0
tasklist /fi "imagename eq tb-host.exe" 2>nul | find /i "tb-host.exe" >nul && set RUNNING=1

echo Installing Taskbar to %DEST% ...
if not exist "%DEST%" mkdir "%DEST%"
del /q "%DEST%\*.old" >nul 2>&1
rem Running programs cannot be overwritten, but they can be renamed out of the way.
for %%F in ("%DEST%\tb-*.exe") do ren "%%F" "%%~nxF.%RANDOM%.old" >nul 2>&1
copy /y "%SRC%tb-*.exe" "%DEST%\" >nul || goto :fail
copy /y "%SRC%Uninstall.cmd" "%DEST%\" >nul
rem Downloaded files carry a "from the internet" mark; drop it so Windows starts them quietly.
powershell -NoProfile -Command "Get-ChildItem -LiteralPath '%DEST%' | Unblock-File" >nul 2>&1

"%DEST%\tb-host.exe" --register || goto :fail

rem Optional: instant whole-drive file search (an index that needs admin rights once).
schtasks /query /tn TbSearch >nul 2>&1
if errorlevel 1 (
  echo.
  echo Instant file search indexes your drives like "Everything" does.
  echo It needs administrator rights once; without it, search uses Windows Search.
  choice /m "Set up instant file search"
  if not errorlevel 2 powershell -NoProfile -Command "Start-Process -Verb RunAs -Wait -FilePath '%DEST%\tb-search.exe' -ArgumentList '--install'" >nul 2>&1
)

if "%RUNNING%"=="1" (
  echo Restarting Taskbar on the new version ...
  "%DEST%\tb-host.exe" --stop >nul 2>&1
  echo.
  echo Updated.
  pause
  exit /b 0
)

echo.
echo Installed. Taskbar starts the next time you sign in.
echo.
echo To go back to Windows Explorer at any time:
echo   - run Uninstall.cmd in %DEST%
echo   - or, if the screen is broken: Ctrl+Alt+Del, Task Manager, "Run new task":
echo       "%DEST%\Uninstall.cmd"
echo.
choice /m "Sign out now"
if errorlevel 2 exit /b 0
shutdown /l
exit /b 0

:fail
echo.
echo Something went wrong. Nothing was changed for your sign-in.
pause
exit /b 1
