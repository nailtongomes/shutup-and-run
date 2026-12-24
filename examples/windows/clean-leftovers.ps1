# Ends what scripts left running on a Windows server (docs/runbooks/vm-windows.md):
#
#   - a browser driver (chromedriver, geckodriver, msedgedriver) whose script is
#     gone, with the browser it opened;
#   - a browser opened by a driver that is gone. One a person opened is not
#     touched;
#   - with -PythonHours N, a Python that has run for more than N hours.
#
# Never shutup-and-run, a script it is running, what started this script, or
# another user's session. It chooses by process, not by name alone: conhost.exe
# and "everything of this user" would take the server down with them.
#
#   -DryRun         say what would end, and end nothing
#   -Minutes 10     leave alone a driver or a browser younger than this
#   -PythonHours 0  0 leaves Python alone
#
# Needs nothing but Windows PowerShell 5.1, and no administrator.
param([double]$Minutes = 10, [double]$PythonHours = 0, [switch]$DryRun)
$ErrorActionPreference = "Stop"

$now = Get-Date
$all = @{}
foreach ($p in Get-CimInstance Win32_Process) { $all[$p.ProcessId] = $p }
$session = $all[[uint32]$PID].SessionId

# The process that started it, if it is still there: Windows gives a number
# again, so one that started later is somebody else.
function Get-Starter($p) {
    $up = $all[$p.ParentProcessId]
    if (-not $up -or $up.ProcessId -eq $p.ProcessId) { return $null }
    if ($up.CreationDate -and $p.CreationDate -and $up.CreationDate -gt $p.CreationDate) { return $null }
    return $up
}

function Test-OfServer($p) {
    for ($i = 0; $p -and $i -lt 64; $i++) {
        if ($p.Name -eq "shutup-and-run.exe") { return $true }
        $p = Get-Starter $p
    }
    return $false
}

# What started the server or this script stays: ending it would end them too.
$keep = @{}
foreach ($p in $all.Values) {
    if ($p.Name -ne "shutup-and-run.exe" -and $p.ProcessId -ne $PID) { continue }
    for ($i = 0; $p -and $i -lt 64; $i++) { $keep[$p.ProcessId] = $true; $p = Get-Starter $p }
}

$found = @(foreach ($p in $all.Values) {
    if ($p.SessionId -ne $session -or $keep[$p.ProcessId] -or -not $p.CreationDate) { continue }
    $age = $now - $p.CreationDate
    $driver = $p.Name -match '^(chromedriver|geckodriver|msedgedriver)\.exe$'
    $browser = $p.Name -match '^(chrome|msedge|firefox)\.exe$' -and
        $p.CommandLine -match '--enable-automation|--test-type=webdriver|-marionette'
    $why = $null
    if (($driver -or $browser) -and $age.TotalMinutes -ge $Minutes -and -not (Get-Starter $p)) {
        $why = "what started it is gone"
    } elseif ($PythonHours -gt 0 -and $p.Name -match '^pythonw?[\d.]*\.exe$' -and $age.TotalHours -ge $PythonHours) {
        $why = "running for too long"
    }
    if ($why -and -not (Test-OfServer $p)) {
        [pscustomobject]@{ Id = $p.ProcessId; Name = $p.Name; Since = $p.CreationDate; Why = $why }
    }
})

$ended = 0; $left = 0
foreach ($p in @($found | Sort-Object Since)) {
    # The arguments are not said: they may carry a password.
    $line = "$($p.Name) $($p.Id), since $($p.Since.ToString('yyyy-MM-dd HH:mm')): $($p.Why)"
    if ($DryRun) { Write-Output "would end $line"; continue }
    # Gone with the one before, or its number is another process by now.
    $still = Get-CimInstance Win32_Process -Filter "ProcessId=$($p.Id)"
    if (-not $still -or $still.CreationDate -ne $p.Since) { continue }
    cmd.exe /d /c "taskkill /F /T /PID $($p.Id) >nul 2>&1"
    if ($LASTEXITCODE -eq 0) { $ended++; Write-Output "ended $line" }
    else { $left++; Write-Output "could not end $line" }
}
if ($DryRun) { Write-Output "dry run: $($found.Count) found, nothing ended" }
else { Write-Output "$ended ended, $left could not be ended" }
exit 0
