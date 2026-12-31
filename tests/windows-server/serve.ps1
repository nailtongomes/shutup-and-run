# A Windows server without WSL (0.2.51), on a Windows machine with Python:
# the .exe itself serves the API on loopback with resource_profile = "server",
# its jobs are scripts fetched from a local web server of scripts, each in a
# Job Object. Checks: a job runs with its env and arguments and its exit code
# and output come back; a script outside the allowlist is 403 and a container
# image 400; a cancel ends the script and the process it started; the token
# never reaches the script; what a script prints shows while it runs, accents
# included; an argument of a batch file is never a command (0.3.16); what a
# robot keeps is there in its next run, comes as a zip and back after a delete
# (1.8.0); the doctor runs here, not in WSL. Runs in CI on
# windows-latest (pwsh):
#
#   pwsh tests/windows-server/serve.ps1 target\release\shutup-and-run.exe
#
# It removes everything on exit.
param([Parameter(Mandatory = $true)][string]$Exe)
$ErrorActionPreference = "Stop"

$Exe = (Resolve-Path $Exe).Path
$work = Join-Path ([IO.Path]::GetTempPath()) ("sar-winserver-" + [Guid]::NewGuid().ToString("N"))
$scripts = Join-Path $work "published\rpa"
New-Item -ItemType Directory -Force -Path $scripts | Out-Null
$filesPort = 18797
$apiPort = 18798
$token = [Guid]::NewGuid().ToString("N") + [Guid]::NewGuid().ToString("N")
$base = "http://127.0.0.1:$apiPort"
$headers = @{ Authorization = "Bearer $token" }
$failed = 0
function Pass($what) { Write-Host "PASS: $what" }
function Bad($what) { Write-Host "FAIL: $what"; $script:failed = 1 }

Set-Content -Encoding ascii -Path (Join-Path $scripts "hello.py") -Value @'
import os, sys
print(os.environ.get("GREETING"), *sys.argv[1:])
print("token seen:", any(k.upper().startswith("SHUTUP_AND_RUN_") for k in os.environ))
sys.exit(3)
'@
Set-Content -Encoding ascii -Path (Join-Path $scripts "tree.py") -Value @'
import subprocess, sys, time
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
open("child.pid", "w").write(str(child.pid))
print("started", flush=True)
time.sleep(600)
'@

Set-Content -Encoding ascii -Path (Join-Path $scripts "talks.py") -Value @'
import time
print("a\u00e7\u00e3o \u20ac")
time.sleep(600)
'@
Set-Content -Encoding ascii -Path (Join-Path $scripts "args.bat") -Value "@echo off`r`necho first %1`r`necho second %~2`r`nexit /b 5"

$files = Start-Process -PassThru -WindowStyle Hidden python -ArgumentList @("-m", "http.server", "$filesPort", "--bind", "127.0.0.1", "--directory", (Join-Path $work "published"))
$config = Join-Path $work "server\config.json"
New-Item -ItemType Directory -Force -Path (Split-Path $config) | Out-Null
$own = Join-Path $work "own scripts"
New-Item -ItemType Directory -Force -Path (Join-Path $own "day 1") | Out-Null
Set-Content -Encoding ascii -Path (Join-Path $own "day 1/say it.bat") -Value "@echo off`r`necho in %CD%`r`necho said %~1`r`nexit /b 6"
Set-Content -Encoding ascii -Path (Join-Path $own "where.py") -Value "import os, sys; print('py in', os.path.basename(os.getcwd()), *sys.argv[1:])"
Set-Content -Encoding ascii -Path (Join-Path $own "where.ps1") -Value 'Write-Output "ps in $((Get-Location).Path) $args"'
Set-Content -Encoding ascii -Path (Join-Path $work "outside.py") -Value "print('no')"
cmd /c mklink /J "$own\out" "$work" | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $work "results\day") | Out-Null
$history = (Join-Path $work "server\jobs.sqlite").Replace("\", "/")
@"
{
  "listen": "127.0.0.1:$apiPort",
  "http": true,
  "token": "$token",
  "max_slots": 2,
  "resource_profile": "server",
  "allowlist": ["http://127.0.0.1:$filesPort/rpa/"],
  "local_scripts": "$($own.Replace("\", "/"))",
  "local_outputs": "$((Join-Path $work "results").Replace("\", "/"))",
  "min_free_disk": "0",
  "min_free_memory": "0",
  "history_path": "$history"
}
"@ | Set-Content -Encoding ascii -Path $config

$env:SHUTUP_AND_RUN_CONFIG = $config
$server = Start-Process -PassThru -WindowStyle Hidden -FilePath $Exe -ArgumentList "serve" `
  -RedirectStandardOutput (Join-Path $work "out.log") -RedirectStandardError (Join-Path $work "err.log")

function Api($method, $path, $body) {
  $call = @{ Method = $method; Uri = "$base$path"; Headers = $headers; SkipHttpErrorCheck = $true; TimeoutSec = 15 }
  if ($null -ne $body) { $call.Body = ($body | ConvertTo-Json -Compress -Depth 5); $call.ContentType = "application/json" }
  $response = Invoke-WebRequest @call
  $json = $null
  if ($response.Content) { try { $json = $response.Content | ConvertFrom-Json } catch {} }
  return @{ Status = [int]$response.StatusCode; Json = $json }
}

function Ended($id) {
  for ($i = 0; $i -lt 120; $i++) {
    $job = (Api GET "/v1/jobs/${id}?logs=true" $null).Json
    if ($null -ne $job.ended_at) { return $job }
    Start-Sleep -Milliseconds 500
  }
  return $null
}

try {
  $up = $false
  for ($i = 0; $i -lt 60; $i++) {
    try { if ((Api GET "/health" $null).Status -eq 200) { $up = $true; break } } catch {}
    Start-Sleep -Milliseconds 500
  }
  if (-not $up) { throw "the server did not answer on $base" }
  Pass "the .exe serves as a server, with no WSL and no Docker"
  # The web server of scripts too: Python may take longer to start than the .exe.
  for ($i = 0; ; $i++) {
    try { Invoke-WebRequest -Uri "http://127.0.0.1:$filesPort/rpa/hello.py" -TimeoutSec 5 | Out-Null; break }
    catch { if ($i -ge 60 -or $files.HasExited) { throw "the web server of scripts did not answer on ${filesPort}: $_" }; Start-Sleep -Milliseconds 500 }
  }

  $job = Api POST "/v1/jobs" @{ image = "http://127.0.0.1:$filesPort/rpa/hello.py"; command = @("a", "b"); env = @{ GREETING = "hi" } }
  if ($job.Status -ne 202) { throw "POST /v1/jobs answered $($job.Status): $($job.Json | ConvertTo-Json -Compress)" }
  $done = Ended $job.Json.id
  if ($null -ne $done -and $done.exit_code -eq 3 -and $done.logs -match "hi a b") { Pass "a script runs with its env and arguments; exit 3 and its output come back" }
  else { Bad "the job: $($done | ConvertTo-Json -Compress)" }
  if ($done.logs -match "token seen: False") { Pass "the script sees none of the server's variables" } else { Bad "the script saw SHUTUP_AND_RUN_*" }

  if ((Api POST "/v1/jobs" @{ image = "https://elsewhere.example/rpa/hello.py" }).Status -eq 403) { Pass "an address off the allowlist: 403" } else { Bad "an address off the allowlist was not refused" }
  if ((Api POST "/v1/jobs" @{ image = "alpine" }).Status -eq 400) { Pass "a container image: 400" } else { Bad "a container image was not refused" }

  $tree = Api POST "/v1/jobs" @{ image = "http://127.0.0.1:$filesPort/rpa/tree.py" }
  $pidFile = Join-Path $work "server\scripts\127.0.0.1_$filesPort\rpa\child.pid"
  for ($i = 0; $i -lt 60 -and -not (Test-Path $pidFile); $i++) { Start-Sleep -Milliseconds 500 }
  $child = [int](Get-Content $pidFile)
  if (Get-Process -Id $child -ErrorAction SilentlyContinue) { Pass "the script started a child ($child)" } else { Bad "no child" }
  $cancel = Api DELETE "/v1/jobs/$($tree.Json.id)" $null
  $ended = Ended $tree.Json.id
  Start-Sleep -Seconds 1
  if ($cancel.Status -lt 300 -and $null -ne $ended -and -not (Get-Process -Id $child -ErrorAction SilentlyContinue)) { Pass "a cancel ends the script and the process it started" }
  else { Bad "after the cancel ($($cancel.Status)): $($ended | ConvertTo-Json -Compress); child alive: $([bool](Get-Process -Id $child -ErrorAction SilentlyContinue))" }

  $talks = Api POST "/v1/jobs" @{ image = "http://127.0.0.1:$filesPort/rpa/talks.py" }
  $live = ""
  for ($i = 0; $i -lt 60 -and -not $live; $i++) { Start-Sleep -Milliseconds 500; $live = (Api GET "/v1/jobs/$($talks.Json.id)?logs=true" $null).Json.logs }
  if ($live -match "a\u00e7\u00e3o \u20ac") { Pass "what a script prints is read while it runs, accents included" } else { Bad "the live log: '$live'" }
  Api DELETE "/v1/jobs/$($talks.Json.id)" $null | Out-Null

  $escaped = Join-Path $work "escaped.txt"
  $bat = Api POST "/v1/jobs" @{ image = "http://127.0.0.1:$filesPort/rpa/args.bat"; command = @("a&echo x>$escaped", "two words") }
  $done = Ended $bat.Json.id
  if ($done.exit_code -eq 5 -and $done.logs -match "second two words" -and -not (Test-Path $escaped)) { Pass "an argument of a batch file is text, never a command" }
  else { Bad "the batch file: $($done | ConvertTo-Json -Compress); escaped: $(Test-Path $escaped)" }

  # The machine's own scripts (0.3.16).
  $names = (Api GET "/v1/scripts" $null).Json.scripts.image -join "|"
  if ($names -eq "local:day 1/say it.bat|local:where.ps1|local:where.py") { Pass "the folder's scripts are listed, not a junction's" } else { Bad "the list: $names" }
  $done = Ended (Api POST "/v1/jobs" @{ image = "local:day 1/say it.bat"; command = @("two words") }).Json.id
  if ($done.exit_code -eq 6 -and $done.logs -match "own scripts\\day 1" -and $done.logs -match "said two words") { Pass "a batch file of the folder runs where it is" } else { Bad "own .bat: $($done | ConvertTo-Json -Compress)" }
  $done = Ended (Api POST "/v1/jobs" @{ image = "local:where.py"; command = @("a") }).Json.id
  if ($done.exit_code -eq 0 -and $done.logs -match "py in own scripts a") { Pass "a Python script of the folder runs where it is" } else { Bad "own .py: $($done | ConvertTo-Json -Compress)" }
  $done = Ended (Api POST "/v1/jobs" @{ image = "local:where.ps1"; command = @("b") }).Json.id
  if ($done.exit_code -eq 0 -and $done.logs -match "own scripts b") { Pass "a PowerShell script of the folder runs where it is" } else { Bad "own .ps1: $($done | ConvertTo-Json -Compress)" }
  $refused = @((Api POST "/v1/jobs" @{ image = "local:../outside.py" }).Status, (Api POST "/v1/jobs" @{ image = "local:out/outside.py" }).Status, (Api POST "/v1/jobs" @{ image = "local:gone.py" }).Status) -join " "
  if ($refused -eq "400 409 409") { Pass "nothing outside the folder runs, not through a junction" } else { Bad "outside the folder: $refused" }

  # A script put in that folder from the allowlist, and put back (0.3.16).
  $where = "http://127.0.0.1:$filesPort/rpa/where.py"
  $before = Get-Content -Raw (Join-Path $own "where.py")
  Set-Content -Encoding ascii -Path (Join-Path $scripts "where.py") -Value "import time; print('new one', flush=True); time.sleep(600)"
  $put = Api POST "/v1/scripts/fetch" @{ url = $where }
  $kept = Join-Path $own "where.py.bak"
  if ($put.Json.kept -eq "where.py.bak" -and (Test-Path $kept) -and (Get-Content -Raw $kept) -eq $before) { Pass "the version a fetch replaced is beside it, as .bak" } else { Bad "the .bak: $($put.Json | ConvertTo-Json -Compress)" }
  $job = Api POST "/v1/jobs" @{ image = "local:where.py" }
  $live = ""
  for ($i = 0; $i -lt 60 -and -not $live; $i++) { Start-Sleep -Milliseconds 500; $live = (Api GET "/v1/jobs/$($job.Json.id)?logs=true" $null).Json.logs }
  if ($put.Status -eq 200 -and $live -match "new one") { Pass "a script fetched to the folder is what the next job runs" } else { Bad "the fetch: $($put.Status) $($put.Json | ConvertTo-Json -Compress); '$live'" }
  $printed = ((Api GET "/v1/jobs?state=running" $null).Json.jobs | Where-Object { $_.id -eq $job.Json.id }).last_output_at
  if ($printed -and [math]::Abs([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() - $printed) -lt 60) { Pass "a running script says when it last printed" } else { Bad "last_output_at: '$printed'" }
  $busy = Api POST "/v1/scripts/undo" @{ image = "local:where.py" }
  Api DELETE "/v1/jobs/$($job.Json.id)" $null | Out-Null
  Ended $job.Json.id | Out-Null
  $undone = Api POST "/v1/scripts/undo" @{ image = "local:where.py" }
  if ($busy.Json.code -eq "SCRIPT_IN_USE" -and $undone.Status -eq 200 -and (Get-Content -Raw (Join-Path $own "where.py")) -eq $before) { Pass "undo waits for the job, then the version before is back" } else { Bad "undo: $($busy.Status) then $($undone.Status) $($undone.Json | ConvertTo-Json -Compress)" }
  $refused = @((Api POST "/v1/scripts/fetch" @{ url = "ftp://127.0.0.1:$filesPort/elsewhere/where.py" }).Status, (Api POST "/v1/scripts/fetch" @{ url = $where; image = "local:out/where.py" }).Status) -join " "
  if ($refused -eq "400 409" -and -not (Test-Path (Join-Path $work "where.py"))) { Pass "no fetch but from http or https, nor through a junction" } else { Bad "the refused fetches: $refused" }

  # The files scripts leave: one written by a job, listed and given whole.
  Set-Content -Encoding ascii -Path (Join-Path $own "report.py") -Value "import sys; open(sys.argv[1], 'wb').write(bytes(range(256)) * 2000)"
  $job = Api POST "/v1/jobs" @{ image = "local:report.py"; command = @((Join-Path $work "results\day\report 1.bin")) }
  Ended $job.Json.id | Out-Null
  $found = @((Api GET "/v1/outputs" $null).Json.files)
  $copy = Join-Path $work "copy.bin"
  Invoke-WebRequest -Uri "$base/v1/outputs/file?name=day/report%201.bin" -Headers $headers -OutFile $copy -TimeoutSec 30
  $same = (Get-FileHash $copy).Hash -eq (Get-FileHash (Join-Path $work "results\day\report 1.bin")).Hash
  if ($found.Count -eq 1 -and $found[0].name -eq "day/report 1.bin" -and $same) { Pass "a file a script left is listed and given whole" } else { Bad "outputs: $($found | ConvertTo-Json -Compress), same: $same" }
  $refused = @("../server/jobs.sqlite", "..%5Cserver%5Cjobs.sqlite", "C:/Windows/win.ini", "nul", "day/report%201.bin::%24DATA") | ForEach-Object { (Api GET "/v1/outputs/file?name=$_" $null).Status }
  if ((@($refused) | Select-Object -Unique) -join " " -eq "404") { Pass "no other file of the machine is given" } else { Bad "the refused files: $refused" }

  # What a robot keeps from one run to the next (1.1.0, held here since 1.8.0),
  # and what a person does with its folder from the panel.
  Set-Content -Encoding ascii -Path (Join-Path $own "keeps.py") -Value @'
import os
folder = os.environ["SHUR_FILES_DIR"]
mark = os.path.join(folder, "day 1", "mark.txt")
if os.path.exists(mark):
    print("found", open(mark).read(), "shared", open(os.path.join(os.environ["SHUR_SHARED_DIR"], "table.csv")).read())
else:
    os.makedirs(os.path.dirname(mark))
    open(mark, "w").write("41")
    print("wrote")
'@
  $robot = "ACME-VM01-INVOICES"
  $keeps = @{ image = "local:keeps.py"; files = $true; env = @{ COMPUTERNAME = $robot } }
  $sent = Invoke-WebRequest -Method PUT -Uri "$base/v1/files/file?shared=true&path=table.csv" -Headers $headers -ContentType "application/octet-stream" -Body ([Text.Encoding]::ASCII.GetBytes("a;b")) -SkipHttpErrorCheck -TimeoutSec 15
  $ran = @(1, 2) | ForEach-Object { $job = Api POST "/v1/jobs" $keeps; if ($job.Json.id) { (Ended $job.Json.id).logs } else { "refused: $($job.Json | ConvertTo-Json -Compress)" } }
  if ($sent.StatusCode -lt 300 -and $ran[0] -match "wrote" -and $ran[1] -match "found 41 shared a;b") { Pass "what a robot writes in one run it reads in the next, and the shared folder too" } else { Bad "the robot's files: sent $($sent.StatusCode), ran $ran" }
  $zip = Join-Path $work "robot.zip"
  $got = Invoke-WebRequest -Uri "$base/v1/files/zip?robot=$robot" -Headers $headers -OutFile $zip -PassThru -SkipHttpErrorCheck -TimeoutSec 30
  $inside = ""
  if ($got.StatusCode -eq 200) { Expand-Archive -Path $zip -DestinationPath (Join-Path $work "unzipped"); $inside = Get-Content -Raw (Join-Path $work "unzipped\day 1\mark.txt") }
  if ($inside -eq "41") { Pass "its folder comes as one zip" } else { Bad "the zip: $($got.StatusCode), inside '$inside'" }
  $gone = Api DELETE "/v1/files?robot=$robot" $null
  $empty = (Api GET "/v1/files" $null).Json
  $back = Api POST "/v1/files/deleted/$($gone.Json.id)" $null
  $job = Api POST "/v1/jobs" $keeps
  $after = (Ended $job.Json.id).logs
  if ($gone.Json.undo_days -eq 7 -and @($empty.robots).Count -eq 0 -and @($empty.deleted).Count -eq 1 -and $back.Status -eq 200 -and $after -match "found 41") { Pass "what was deleted comes back, and the robot finds it" } else { Bad "the undo: $($gone.Json | ConvertTo-Json -Compress), $($empty | ConvertTo-Json -Compress -Depth 5), $($back.Status) $($back.Json | ConvertTo-Json -Compress), '$after'" }

  # Small scripts of the panel (0.4.10): the light image's name, run by this
  # machine's Python in an environment of its own, made at the first one.
  $light = "ghcr.io/nailtongomes/shutup-and-run-python:1"
  $health = (Api GET "/health" $null).Json
  if ($health.quick_scripts -eq $true -and $health.machine.arch -eq "x86_64") { Pass "it says that it takes small scripts" } else { Bad "quick_scripts '$($health.quick_scripts)', arch '$($health.machine.arch)'" }
  function Small($with) {
    $started = Api POST "/v1/jobs" @{ image = $light; env = $with }
    if ($started.Status -ne 202) { return $started.Json }
    for ($n = 0; $n -lt 4; $n++) { $done = Ended $started.Json.id; if ($done) { return $done } }
  }
  $code = "import os, sys, httpx, requests, bs4`nprint('small', os.environ['CASE'], sys.prefix != sys.base_prefix, any(k.startswith('SHUTUP') for k in os.environ))`nsys.exit(4)"
  $watch = [Diagnostics.Stopwatch]::StartNew()
  $done = Small @{ SCRIPT_CODE = $code; CASE = "one" }
  $first = [int]$watch.Elapsed.TotalSeconds
  if ($done.exit_code -eq 4 -and $done.logs -match "small one True False") { Pass "a small script runs with the libraries, in $first s the first time" } else { Bad "the small script: $($done | ConvertTo-Json -Compress)" }
  $watch.Restart()
  $done = Small @{ SCRIPT_URL = "http://127.0.0.1:$filesPort/rpa/hello.py"; GREETING = "by address" }
  if ($done.exit_code -eq 3 -and $done.logs -match "by address" -and $done.logs -match "token seen: False" -and $watch.Elapsed.TotalSeconds -lt 20) { Pass "and one by its address, in $([int]$watch.Elapsed.TotalSeconds) s" } else { Bad "the small script by address: $($done | ConvertTo-Json -Compress)" }
  # 0.4.11: told where its result goes; the same job_key answers with its log.
  $told = @{ image = $light; job_key = "told-once"; callback_url = "http://127.0.0.1:$filesPort/told"; env = @{ SCRIPT_CODE = "import os`nprint('to', os.environ['CALLBACK_URL'])" } }
  $started = Api POST "/v1/jobs" $told
  Ended $started.Json.id | Out-Null
  $again = Api POST "/v1/jobs" $told
  $whole = (Api GET "/v1/jobs/$($started.Json.id)?logs=all" $null).Json
  if ($again.Status -eq 200 -and $again.Json.id -eq $started.Json.id -and $again.Json.logs -match "to http://127.0.0.1:$filesPort/told" -and $whole.logs_from -eq "file" -and $whole.logs -match "/told") { Pass "a script knows its callback_url, and the same job_key answers with its log" } else { Bad "asked again: $($again.Status) $($again.Json | ConvertTo-Json -Compress); whole: $($whole | ConvertTo-Json -Compress)" }
  $started = Api POST "/v1/jobs" @{ image = $light; env = @{ SCRIPT_CODE = "import time`nprint('waits', flush=True)`ntime.sleep(600)" } }
  for ($i = 0; $i -lt 60 -and (Api GET "/v1/jobs/$($started.Json.id)?logs=true" $null).Json.logs -notmatch "waits"; $i++) { Start-Sleep -Milliseconds 500 }
  Api DELETE "/v1/jobs/$($started.Json.id)" $null | Out-Null
  Ended $started.Json.id | Out-Null
  $left = @(Get-CimInstance Win32_Process -Filter "Name='python.exe'" | Where-Object { $_.CommandLine -match "sar-script-" })
  if ($left.Count -eq 0) { Pass "a cancelled one leaves no process" } else { Bad "left: $($left.CommandLine)" }
  if ((Api POST "/v1/jobs" @{ image = "$($light.Replace(':1', '-other:1'))" }).Status -ge 400) { Pass "no other image runs here" } else { Bad "another image was taken" }

  # The scripts a person checks production with (0.4.12), from a panel here.
  python (Join-Path $PSScriptRoot "..\server\conferir.py") $Exe $base $token | Out-Host
  if ($LASTEXITCODE -eq 0) { Pass "conferir.py and integrar.py do what they say" } else { Bad "conferir.py ended with $LASTEXITCODE" }

  # What the panel changes of a server (1.4.0). A restart is on by default: it
  # is asked for only once it is known to be off, or this machine would go.
  $asked = "http://127.0.0.1:$filesPort/other/hi.py"
  New-Item -ItemType Directory -Force -Path (Join-Path $work "published\other") | Out-Null
  Set-Content -Encoding ascii -Path (Join-Path $work "published\other\hi.py") -Value "print('hi')"
  $before = Api POST "/v1/jobs" @{ image = $asked }
  $set = Api PUT "/v1/permissions" @{ add = @("http://127.0.0.1:$filesPort/other/"); remote_restart = $false }
  $after = Api POST "/v1/jobs" @{ image = $asked }
  if ($after.Json.id) { Ended $after.Json.id | Out-Null }
  if ($before.Status -eq 403 -and $set.Status -eq 200 -and $after.Status -eq 202) { Pass "a folder allowed from the panel runs at once" } else { Bad "permissions: $($before.Status) $($set.Status) $($after.Status)" }
  $desktop = Api PUT "/v1/permissions" @{ desktop_view = $true }
  if ($desktop.Status -eq 409 -and $desktop.Json.code -eq "DESKTOP_NOT_PREPARED") { Pass "a desktop with no VNC server set up here is not opened from outside" } else { Bad "desktop: $($desktop.Status) $($desktop.Json | ConvertTo-Json -Compress)" }
  if ($set.Status -eq 200 -and $set.Json.remote_restart -eq $false) {
    $restart = Api POST "/v1/restart" $null
    if ($restart.Status -eq 409 -and $restart.Json.code -eq "RESTART_OFF") { Pass "the machine is not restarted once the panel said so" } else { Bad "restart: $($restart.Status) $($restart.Json | ConvertTo-Json -Compress)" }
  } else { Bad "the restart was not turned off, and is not asked for: $($set.Status)" }
  $up = (Api GET "/health" $null).Json.uptime_secs
  if ($up -gt 0) { Pass "it says how long the machine is up" } else { Bad "uptime_secs: '$up'" }

  # examples/windows/clean-leftovers.ps1, run as an owner would: from the
  # folder, by Windows PowerShell. A stand-in chromedriver.exe that only waits.
  Copy-Item (Join-Path $PSScriptRoot "..\..\examples\windows\clean-leftovers.ps1") (Join-Path $own "clean.ps1")
  Set-Content -Encoding ascii -Path (Join-Path $own "stays.py") -Value "import time; print('here', flush=True); time.sleep(600)"
  $driver = Join-Path $work "chromedriver.exe"
  powershell.exe -NoProfile -Command "Add-Type -OutputType ConsoleApplication -OutputAssembly '$driver' -TypeDefinition 'class P { static void Main() { System.Threading.Thread.Sleep(600000); } }'"
  function Alive($id) { [bool](Get-Process -Id $id -ErrorAction SilentlyContinue) }
  $used = Start-Process -PassThru -WindowStyle Hidden $driver
  Start-Process -WindowStyle Hidden cmd.exe -ArgumentList "/d /c start `"`" /b `"$driver`""
  $orphan = $null
  for ($i = 0; $i -lt 40 -and -not $orphan; $i++) {
    Start-Sleep -Milliseconds 500
    $orphan = Get-Process chromedriver -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $used.Id } | Select-Object -First 1
  }
  $stuck = Start-Process -PassThru -WindowStyle Hidden python -ArgumentList @("-c", "`"import time; time.sleep(600)`"")
  $stays = Api POST "/v1/jobs" @{ image = "local:stays.py" }
  $live = ""
  for ($i = 0; $i -lt 60 -and -not $live; $i++) { Start-Sleep -Milliseconds 500; $live = (Api GET "/v1/jobs/$($stays.Json.id)?logs=true" $null).Json.logs }
  function Clean($arguments) { Ended (Api POST "/v1/jobs" @{ image = "local:clean.ps1"; command = $arguments }).Json.id }
  $done = Clean @("-Minutes", "0", "-PythonHours", "0.0001", "-DryRun")
  if ($done.exit_code -eq 0 -and $done.logs -match "would end chromedriver.exe $($orphan.Id)," -and $done.logs -match "would end python.exe $($stuck.Id)," -and (Alive $orphan.Id) -and (Alive $stuck.Id)) { Pass "the cleanup's dry run says what it would end, and ends nothing" } else { Bad "the dry run: $($done | ConvertTo-Json -Compress)" }
  $done = Clean @()
  if ($done.exit_code -eq 0 -and $done.logs -match "0 ended, 0 could not" -and (Alive $orphan.Id) -and (Alive $stuck.Id)) { Pass "a new driver and any Python stay unless asked" } else { Bad "the plain cleanup: $($done | ConvertTo-Json -Compress)" }
  $done = Clean @("-Minutes", "0")
  if ($done.exit_code -eq 0 -and -not (Alive $orphan.Id) -and (Alive $used.Id) -and (Alive $stuck.Id)) { Pass "a driver left behind ends, one in use stays" } else { Bad "the drivers: $($done | ConvertTo-Json -Compress); in use alive: $(Alive $used.Id)" }
  $done = Clean @("-PythonHours", "0.0001")
  $job = (Api GET "/v1/jobs/$($stays.Json.id)" $null).Json
  if ($done.exit_code -eq 0 -and -not (Alive $stuck.Id) -and $live -match "here" -and $null -eq $job.ended_at -and (Api GET "/health" $null).Status -eq 200) { Pass "a stuck Python ends; the server and the script it runs stay" } else { Bad "the Pythons: $($done | ConvertTo-Json -Compress); the server's script: $($job | ConvertTo-Json -Compress)" }
  Api DELETE "/v1/jobs/$($stays.Json.id)" $null | Out-Null
  Ended $stays.Json.id | Out-Null

  $doctor = (& $Exe doctor --json) -join "`n"
  # What the runner is does not matter: the two must say the same.
  $said = (Api GET "/health" $null).Json.windows_attention
  $codes = @("WINDOWS_NO_AUTOLOGON", "WINDOWS_SLEEPS", "WINDOWS_REBOOT_PENDING") | Where-Object { $doctor -match $_ }
  if ($null -ne $said -and (@($said) -join " ") -eq (@($codes) -join " ") -and $doctor -match '"autologon"') { Pass "it says whether the machine comes back by itself: $(@($said) -join ' ')" } else { Bad "windows_attention '$(@($said) -join ' ')', the doctor '$(@($codes) -join ' ')'" }
  if ($doctor -match '"python"' -and $doctor -notmatch '"wsl"') { Pass "the doctor runs here and checks Python" } else { Bad "doctor: $doctor" }
  if ($doctor -match [regex]::Escape($token)) { Bad "the doctor printed the token" }
  foreach ($log in "out.log", "err.log") {
    if ((Get-Content -Raw (Join-Path $work $log)) -match [regex]::Escape($token)) { Bad "$log carries the token" }
  }
}
finally {
  foreach ($p in $server, $files, $used, $orphan, $stuck) { if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } }
  Start-Sleep -Seconds 1
  if ($failed -ne 0) { Get-Content (Join-Path $work "err.log") -Tail 30 -ErrorAction SilentlyContinue }
  cmd /c rmdir "$own\out" 2>$null
  Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
if ($failed -ne 0) { exit 1 }
Write-Host "all passed"
