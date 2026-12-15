# Report RAM of all Taskbar processes. Usage: .\mem.ps1   (paste output into the chat)
Get-Process tb-* -ErrorAction SilentlyContinue |
  Select-Object Name, Id,
    @{n='WorkingSetMB';e={[math]::Round($_.WorkingSet64/1MB,2)}},
    @{n='PrivateMB';e={[math]::Round($_.PrivateMemorySize64/1MB,2)}},
    @{n='Threads';e={$_.Threads.Count}}, StartTime |
  Format-Table -AutoSize
