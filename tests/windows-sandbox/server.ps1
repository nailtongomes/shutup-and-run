# Runs inside Windows Sandbox at logon, as the Sandbox's own user, who is
# logged on at its desktop: the user a Windows server runs as (0.2.52). It
# installs the latest release with install.ps1 as a server, runs the scripts
# of tests/windows-sandbox/scripts (fetched from GitHub, as a real server
# fetches its scripts), updates it with a job running, and reads how
# internet sharing sees a full-screen window in this session. One line per
# item in results.txt: PASS, FAIL or INFO (a reading to send back, not a
# verdict). Started by run.ps1 -Suite server. docs/RUNBOOK-SANDBOX.pt-BR.md.
#
# The server's token stays in this throwaway VM: every file written to the
# host has it replaced by ***.
$ErrorActionPreference = "Continue"

$Results = "C:\sar-sandbox-results"
$Work = "C:\sar-test"
$Out = Join-Path $Work "out"
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$ResultFile = Join-Path $Out "results.txt"
$Installed = Join-Path $env:ProgramData "shutup-and-run\shutup-and-run.exe"
$Config = Join-Path $env:LOCALAPPDATA "shutup-and-run\server\config.json"
$Folder = "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/tests/windows-sandbox/scripts/"
$Port = 8787
$Base = "http://127.0.0.1:$Port"
$Token = ""

# Each item also goes to the host as it comes (partial.txt, token masked), so
# a Sandbox that ends early still leaves what it had.
function Item([string]$Word, [string]$Name, [string]$Detail) {
    Add-Content -Encoding utf8 -Path $ResultFile -Value "$Word  $Name  $Detail"
    Add-Content -Encoding utf8 -Path (Join-Path $Results "partial.txt") -Value (Clean "$Word  $Name  $Detail") -ErrorAction SilentlyContinue
}
function Check([bool]$Ok, [string]$Name, [string]$Detail) {
    $word = if ($Ok) { "PASS" } else { "FAIL" }
    Item $word $Name $Detail
}
function Clean([string]$Text) {
    if ($Token -and $Text) { return $Text.Replace($Token, "***") }
    return $Text
}
# A file for the host, with the token masked.
function Keep([string]$Name, [string]$Text) {
    Set-Content -Encoding utf8 -Path (Join-Path $Out $Name) -Value (Clean $Text)
}
# A child process with its output in log files, redirected by the OS.
function Run([string]$Log, [string]$File, [string[]]$Arguments) {
    $p = Start-Process $File -ArgumentList $Arguments -Wait -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $Out "$Log.stdout.log") `
        -RedirectStandardError (Join-Path $Out "$Log.stderr.log")
    return $p.ExitCode
}
function Api([string]$Method, [string]$Path, $Body) {
    $call = @{ Method = $Method; Uri = "$Base$Path"; Headers = @{ Authorization = "Bearer $Token" }; UseBasicParsing = $true; TimeoutSec = 30 }
    if ($null -ne $Body) { $call.Body = ($Body | ConvertTo-Json -Compress -Depth 5); $call.ContentType = "application/json" }
    $code = 0; $text = ""
    try {
        $r = Invoke-WebRequest @call
        $code = [int]$r.StatusCode; $text = $r.Content
    } catch {
        $resp = $_.Exception.Response
        if ($resp) {
            $code = [int]$resp.StatusCode
            $text = (New-Object IO.StreamReader($resp.GetResponseStream())).ReadToEnd()
        } else { $text = $_.Exception.Message }
    }
    $json = $null
    if ($text) { try { $json = $text | ConvertFrom-Json } catch { } }
    return @{ Status = $code; Json = $json; Text = $text }
}
function Ended([string]$Id, [int]$Seconds = 120) {
    for ($i = 0; $i -lt $Seconds; $i++) {
        $job = (Api GET "/v1/jobs/${Id}?logs=true" $null).Json
        if ($null -ne $job -and $null -ne $job.ended_at) { return $job }
        Start-Sleep -Seconds 1
    }
    return $null
}
function Push($Body) { return Api POST "/v1/jobs" $Body }
function Summary($Job) {
    if ($null -eq $Job) { return "did not end" }
    return "status=$($Job.status) exit=$($Job.exit_code) reason=$($Job.reason) oom=$($Job.oom_killed)"
}
function Alive([int]$ProcessId) { return [bool](Get-Process -Id $ProcessId -ErrorAction SilentlyContinue) }

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Item "INFO" "windows" "$([Environment]::OSVersion.Version), user $env:USERDOMAIN\$env:USERNAME, session $((Get-Process -Id $PID).SessionId)"

    # 1. The install line as a server.
    $env:SHUTUP_AND_RUN_PROFILE = "server"
    $env:SHUTUP_AND_RUN_ALLOWLIST = $Folder
    $code = Run "install-server" "powershell.exe" @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\sar-repo\scripts\install.ps1")
    Check ($code -eq 0) "server-install" "exit $code (install-server.stdout.log)"
    $Token = (Get-Content -Raw $Config | ConvertFrom-Json).token
    $version = (& $Installed --version) -join " "
    Item "INFO" "version" $version
    $task = Get-ScheduledTask -TaskName shutup-and-run-server -ErrorAction SilentlyContinue
    $who = if ($task) { "logon task for $($task.Triggers[0].UserId), run level $($task.Principal.RunLevel)" } else { "no task shutup-and-run-server" }
    Check ($null -ne $task -and $task.Triggers[0].UserId) "server-task" $who
    Check ((Api GET "/health" $null).Status -eq 200) "server-health" "GET /health with the token"

    # 2. Scripts of each kind.
    $r = Push @{ image = "${Folder}hello.ps1"; command = @("a", "b c"); env = @{ GREETING = "hi" } }
    $job = if ($r.Status -eq 202) { Ended $r.Json.id } else { $null }
    Check ($null -ne $job -and $job.exit_code -eq 3 -and $job.logs -match "greeting=hi args=a b c") "ps1-runs" "$(Summary $job)"
    Check ($null -ne $job -and $job.logs -match "server variables seen: 0") "ps1-sees-no-server-variable" ""
    Keep "job-hello-ps1.txt" ($job | ConvertTo-Json -Depth 5)

    $r = Push @{ image = "${Folder}hello.cmd"; command = @("x", "y"); env = @{ GREETING = "oi" } }
    $job = if ($r.Status -eq 202) { Ended $r.Json.id } else { $null }
    Check ($null -ne $job -and $job.exit_code -eq 0 -and $job.logs -match "greeting=oi args=x y") "cmd-runs" "$(Summary $job)"

    # The second run asks GitHub whether the script changed and runs the copy.
    $r = Push @{ image = "${Folder}hello.ps1" }
    $job = if ($r.Status -eq 202) { Ended $r.Json.id } else { $null }
    Check ($null -ne $job -and $job.exit_code -eq 3) "ps1-runs-again-from-its-copy" "$(Summary $job)"

    Check ((Push @{ image = "https://elsewhere.example/rpa/x.ps1" }).Status -eq 403) "off-the-allowlist-403" ""
    Check ((Push @{ image = "alpine" }).Status -eq 400) "a-container-image-400" ""

    # 3. A cancel ends the script and what it started.
    $r = Push @{ image = "${Folder}tree.ps1" }
    $child = 0
    for ($i = 0; $i -lt 60 -and $child -eq 0; $i++) {
        Start-Sleep -Seconds 1
        $seen = (Api GET "/v1/jobs/$($r.Json.id)?logs=true" $null).Json
        if ($seen.logs -match "started child (\d+)") { $child = [int]$Matches[1] }
    }
    $before = Alive $child
    $cancel = Api DELETE "/v1/jobs/$($r.Json.id)" $null
    $job = Ended $r.Json.id 60
    Start-Sleep -Seconds 2
    Check ($before -and -not (Alive $child)) "cancel-ends-the-child" "child $child alive before: $before, after: $(Alive $child); DELETE $($cancel.Status); $(Summary $job)"

    # 4. A visible browser, like a robot: every msedge.exe it started ends.
    $edgeBefore = @(Get-Process msedge -ErrorAction SilentlyContinue).Count
    $r = Push @{ image = "${Folder}edge.ps1" }
    Start-Sleep -Seconds 15
    $edgeDuring = @(Get-Process msedge -ErrorAction SilentlyContinue).Count
    $cancel = Api DELETE "/v1/jobs/$($r.Json.id)" $null
    $job = Ended $r.Json.id 60
    Start-Sleep -Seconds 3
    $edgeAfter = @(Get-Process msedge -ErrorAction SilentlyContinue).Count
    Check ($edgeDuring -gt $edgeBefore -and $edgeAfter -le $edgeBefore) "cancel-closes-edge" "msedge before $edgeBefore, during $edgeDuring, after $edgeAfter; $(Summary $job)"

    # 5. The memory limit.
    $r = Push @{ image = "${Folder}hog.ps1"; memory = "256m" }
    $job = if ($r.Status -eq 202) { Ended $r.Json.id 120 } else { $null }
    $refused = if ($job.logs -match "refused at (\d+) MiB") { $Matches[1] } else { "?" }
    # The limit held: the script was refused (exit 1) or the Job Object saw it
    # reach its limit (oom_killed), and it never held all it asked for.
    Check ($null -ne $job -and ($job.exit_code -ne 0 -or $job.oom_killed -eq $true) -and $job.logs -notmatch "never refused") "memory-limit-refuses" "$(Summary $job); refused at $refused MiB"
    Keep "job-hog.txt" ($job | ConvertTo-Json -Depth 5)

    # 6. What the agent CLI says, here and not in WSL.
    Keep "doctor.json" ((& $Installed doctor --json) -join "`n")
    Keep "jobs.json" ((& $Installed jobs --json) -join "`n")
    Keep "status.json" ((& $Installed status --json) -join "`n")
    $doctor = Get-Content -Raw (Join-Path $Out "doctor.json")
    Check ($doctor -match '"python"' -and $doctor -notmatch [regex]::Escape($Token)) "doctor-is-the-servers" "python checked, no token printed"

    # 7. The update with a job running: the job is reported once, interrupted.
    $r = Push @{ image = "${Folder}tree.ps1" }
    $running = $r.Json.id
    Start-Sleep -Seconds 5
    Remove-Item Env:SHUTUP_AND_RUN_PROFILE, Env:SHUTUP_AND_RUN_ALLOWLIST
    $code = Run "install-update" "powershell.exe" @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\sar-repo\scripts\install.ps1")
    $tokenKept = (Get-Content -Raw $Config | ConvertFrom-Json).token -eq $Token
    Check ($code -eq 0 -and $tokenKept -and (Api GET "/health" $null).Status -eq 200) "server-update" "exit $code, token kept: $tokenKept"
    $job = Ended $running 60
    Check ($null -ne $job -and $job.reason -eq "interrupted") "update-interrupts-the-running-job" "$(Summary $job)"

    # 8. Internet sharing, and how this session's full screen is read: a
    # relay on loopback, as in CI, then Edge in full screen.
    $relayToken = "sandbox-relay-token-" + [guid]::NewGuid().ToString("N").Substring(0, 8)
    $tokenFile = Join-Path $Work "relay_token"
    Set-Content -Encoding ascii -Path $tokenFile -Value $relayToken
    $relay = Start-Process $Installed -ArgumentList "relay", "--plain", "--agents", "127.0.0.1:17000", "--proxy", "127.0.0.1:18080", "--token-file", $tokenFile -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 2
    $login = "sandbox-pc:" + [guid]::NewGuid().ToString("N")
    $code = Run "internet-on" $Installed @("internet", "on", "--relay", "127.0.0.1:17000", "--token", $relayToken, "--login", $login, "--wait", "60")
    function Sharing { ((& $Installed internet status --json) -join "" | ConvertFrom-Json) }
    $s = Sharing
    Check ($s.status.state -eq "connected") "internet-connected" "exit $code, state $($s.status.state)"
    $full = Start-Process msedge.exe -ArgumentList "--kiosk", "about:blank", "--edge-kiosk-type=fullscreen", "--no-first-run" -PassThru
    Start-Sleep -Seconds 40
    $s = Sharing
    Item "INFO" "full-screen-without-the-setting" "state $($s.status.state), $(($s.status | ConvertTo-Json -Compress -Depth 4))"
    Keep "internet-status-full-screen.json" ($s | ConvertTo-Json -Depth 6)
    $code = Run "internet-on-presenting" $Installed @("internet", "on", "--lend-on-presenting", "--wait", "60")
    Start-Sleep -Seconds 10
    $s = Sharing
    Check ($s.status.state -eq "connected") "full-screen-with-lend-on-presenting" "exit $code, state $($s.status.state)"
    Get-Process msedge -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    & $Installed internet off --forget | Out-Null
    Stop-Process -Id $relay.Id -Force -ErrorAction SilentlyContinue

    # 9. The desktop (0.3.12): TightVNC with a screen to show, in this session
    # which is one of Remote Desktop, then repaired by the same line (0.3.13).
    $env:SHUTUP_AND_RUN_DESKTOP = "1"
    foreach ($turn in "desktop-install", "desktop-repair") {
        $code = Run $turn "powershell.exe" @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\sar-repo\scripts\install.ps1")
        $said = "$(@(Select-String -Path (Join-Path $Out "$turn.stdout.log") -Pattern "^  desktop:").Line)"
        $r = Api GET "/v1/desktop" $null
        Check ($code -eq 0 -and $r.Json.desktop -eq "ready") $turn "exit $code, said '$said', /v1/desktop $($r.Status) $($r.Json.code)"
        Stop-Service tvnserver -Force -ErrorAction SilentlyContinue
    }
} catch {
    Item "FAIL" "harness" (Clean $_.Exception.Message)
}

# Every log goes to the host with the token masked.
Get-ChildItem $Out -File | ForEach-Object {
    $text = Get-Content -Raw $_.FullName -ErrorAction SilentlyContinue
    Set-Content -Encoding utf8 -Path (Join-Path $Results $_.Name) -Value (Clean $text)
}
$Lines = @(Get-Content $ResultFile -ErrorAction SilentlyContinue)
$Failed = @($Lines | Where-Object { $_ -like "FAIL*" }).Count
$Lines += ""
$Lines += "server suite: $Failed item(s) failed"
Set-Content -Encoding utf8 -Path (Join-Path $Results "summary.txt") -Value $Lines
Set-Content -Encoding ascii -Path (Join-Path $Results "done.txt") -Value "done"

# The host reads the results, then this VM turns itself off: one killed from
# the host leaves its folders locked for minutes (Windows 11 24H2).
shutdown.exe /s /f /t 10 | Out-Null
