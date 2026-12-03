# A job of the Windows server's sandbox test (tests/windows-sandbox/server.ps1):
# prints its env and arguments, how many of the server's own variables it
# sees (it must see none), and exits 3.
Write-Output "greeting=$env:GREETING args=$($args -join ' ')"
$own = @(Get-ChildItem env: | Where-Object { $_.Name -like "SHUTUP_AND_RUN_*" }).Count
Write-Output "server variables seen: $own"
exit 3
