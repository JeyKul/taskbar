# Local dev loop on a machine where Taskbar is the shell:
#   build (optional) -> tb-host --stop (graceful) -> copy exes -> start tb-host --shell again.
# The host is started through a one-shot scheduled task, so it runs in the normal desktop
# context even when this script runs from a sandboxed/packaged terminal.
# Usage: powershell -ExecutionPolicy Bypass -File tools\dev-deploy.ps1 [-Dest C:\tb] [-NoBuild]
param([string]$Dest = "C:\tb", [switch]$NoBuild)
$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot -Parent

if (-not $NoBuild) {
    Push-Location $repo
    cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { Pop-Location; throw "build failed" }
    Pop-Location
}

$host_exe = Join-Path $Dest "tb-host.exe"
# Leftovers of the last run (renamed while still running).
Get-ChildItem $Dest -Filter "*.exe.old" -ErrorAction SilentlyContinue | ForEach-Object { Remove-Item $_.FullName -ErrorAction SilentlyContinue }

# A running exe cannot be overwritten, but it can be renamed: move the old ones aside,
# copy the new build in, then stop the shell. Winlogon (AutoRestartShell) restarts
# tb-host on the new build; if it does not, we start it ourselves below.
$old = Get-Process tb-host -ErrorAction SilentlyContinue
foreach ($e in Get-ChildItem (Join-Path $repo "target\release\tb-*.exe")) {
    $t = Join-Path $Dest $e.Name
    if (Test-Path $t) {
        try { Copy-Item $e.FullName $t -Force -ErrorAction Stop; continue } catch { }
        Rename-Item $t "$($e.Name).$(Get-Random).exe.old" -Force
    }
    Copy-Item $e.FullName $t -Force
}
Copy-Item (Join-Path $repo "tools\mem.ps1") $Dest -Force
Write-Host "copied to $Dest"

if ($old) {
    Write-Host "stopping running shell (tb-host --stop)"
    & $host_exe --stop | Out-Null
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Process -Id $old.Id -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 250 }
    if (Get-Process -Id $old.Id -ErrorAction SilentlyContinue) { throw "tb-host $($old.Id) still running after --stop" }
    Start-Sleep 3
}

if (-not (Get-Process tb-host -ErrorAction SilentlyContinue)) {
    Write-Host "starting tb-host --shell"
    $name = "TaskbarDevStart"
    $action = New-ScheduledTaskAction -Execute $host_exe -Argument "--shell"
    $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
    Register-ScheduledTask -TaskName $name -Action $action -Settings $settings -Principal $principal -Force | Out-Null
    Start-ScheduledTask -TaskName $name
    Start-Sleep 2
    Unregister-ScheduledTask -TaskName $name -Confirm:$false
}
Get-Process tb-* -ErrorAction SilentlyContinue | Select-Object Name, Id, Path