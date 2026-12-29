# Install the shutup-and-run worker on Windows 11 (WSL2).
#
# In PowerShell, as the user who will stay logged on:
#   $env:SHUTUP_AND_RUN_POLL_TOKEN = "<token>"   # optional: without it the machine makes its own and waits for approval
#   irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
#   shutup-and-run wsl install --poll-url https://orchestrator.example/poll
#
# Or in one go:
#   $env:SHUTUP_AND_RUN_POLL_URL = "https://orchestrator.example/poll"
#   irm .../install.ps1 | iex
#
# What it does: downloads the .exe of the latest release and SHA256SUMS,
# checks the hash, puts the .exe in %ProgramData%\shutup-and-run, adds that
# folder to the user's PATH, and, when SHUTUP_AND_RUN_POLL_URL is set, runs
# `shutup-and-run wsl install`. Everything else (the WSL distribution,
# Docker, the Linux binary, the logon task) is done by the .exe. Remove it
# all with `shutup-and-run wsl uninstall --purge`.
#
# Over an installed worker it is the update: it stops the worker
# (`shutup-and-run wsl stop`, then ends what is left of that one .exe), swaps
# the .exe, and runs `shutup-and-run wsl update`, which puts the Linux binary
# of the same version in the distribution and starts the worker again. The
# config, the poll token and the job history are kept. On any failure the
# previous .exe is put back and started, and no download is left behind.
#
# Internet sharing (no administrator, no WSL needed), alone or beside the
# worker:
#   $env:SHUTUP_AND_RUN_RELAY = "relay.example.com:7000"
#   $env:SHUTUP_AND_RUN_RELAY_TOKEN = "<token>"        # only when the relay asks for one
#   $env:SHUTUP_AND_RUN_RELAY_TLS = "1"                # a relay with a certificate (0.2.46)
#   $env:SHUTUP_AND_RUN_RELAY_PIN = "<sha256>"         # only for a self-signed one
#   $env:SHUTUP_AND_RUN_INTERNET_LOGIN = "<id>:<password>"   # optional: what the operator chose
#   irm .../install.ps1 | iex
# runs `shutup-and-run internet on --relay ... --wait 60`. With
# SHUTUP_AND_RUN_POLL_URL as well it also installs the worker, when this PC
# has WSL2 (`shutup-and-run fit`); without WSL2 it lends the internet now
# and says what the worker needs. An update over it starts the task
# shutup-and-run-internet again.
#
# The owner's monitor (`shutup-and-run monitor on`) is updated too, when its
# task is there: the same `monitor on`, with the new .exe.
#
# Or the one-line invitation the owner's monitor makes (Relays, New PC). It
# means this machine only lends the internet: no worker, no `fit`:
#   $env:SHUTUP_AND_RUN_JOIN = "sars://<id>:<password>@relay.example.com:7000?token=<token>"
#   irm .../install.ps1 | iex
# A relay's public invitation is "sar://relay.example.com:7000" alone: the
# PC makes its own password and waits for the owner's approval (0.2.44).
# On a machine no one logs on to (a virtual machine), in PowerShell as an
# administrator, add $env:SHUTUP_AND_RUN_AT_BOOT = "1": it starts at boot as
# SYSTEM (`internet on --at-boot`). Update it the same way, as an administrator.
# A machine no one sits at should not wait for a "presentation" (a full-screen
# window, or Windows' answer for a Remote Desktop): add
# $env:SHUTUP_AND_RUN_LEND_ON_PRESENTING = "1" (`internet on --lend-on-presenting`;
# the monitor's line for a Windows VM has it).
#
# A Windows server (0.2.51, docs/SERVER.md): the .exe itself takes jobs that
# are scripts, with no WSL and no Docker, on a VM of yours that stays logged
# on. In PowerShell, as that user (no administrator):
#   $env:SHUTUP_AND_RUN_PROFILE = "server"
#   $env:SHUTUP_AND_RUN_ALLOWLIST = "https://scripts.example.com/rpa/"   # addresses, comma-separated
#   $env:SHUTUP_AND_RUN_REACH = "sars://<id>:<password>@relay.example.com:7000?token=<servers token>"
#   $env:SHUTUP_AND_RUN_API_TOKEN = "<the token the monitor keeps>"
#   irm .../install.ps1 | iex
# REACH and API_TOKEN are the monitor's "+ New server" line; without REACH
# the API answers on this machine only (127.0.0.1:8787, plain HTTP). Also:
# SHUTUP_AND_RUN_PYTHON (a venv's python.exe), SHUTUP_AND_RUN_MAX_SLOTS,
# SHUTUP_AND_RUN_PORT. It writes %LOCALAPPDATA%\shutup-and-run\server\config.json
# once (an existing one is kept; API_TOKEN and REACH are set in it), and the
# logon task shutup-and-run-server, and checks /health. Run it again to
# update or to restart on a changed config: it ends the server, and the
# scripts running then are reported `interrupted`.
# To run the scripts this machine already has (0.3.16), add
# $env:SHUTUP_AND_RUN_LOCAL_SCRIPTS = "C:\robos\scripts": your own folder, made
# if it is not there. The same line on a server already here changes it.
# To open this machine's desktop from the owner's web panel (0.3.12), add
# $env:SHUTUP_AND_RUN_DESKTOP = "1": it installs TightVNC as a service that
# only this machine itself reaches (127.0.0.1:5900), with a password of its
# own kept in config.json, and turns `desktop_view` on. Windows asks for an
# administrator. A VNC server already here is left as it is.
#
# Or let the poll URL say where the relay is (docs/INTEGRATION-CONTRACT.md,
# "Internet discovery"): the person's yes, and the URL, nothing else:
#   $env:SHUTUP_AND_RUN_POLL_URL = "https://orchestrator.example/poll"
#   $env:SHUTUP_AND_RUN_LEND_INTERNET = "1"
#   irm .../install.ps1 | iex
# runs `shutup-and-run internet on --discover <poll URL> --wait 60`.
#
# For the worker it needs WSL2 already enabled: `wsl --install --no-distribution` as
# administrator, then a reboot. This script does not need administrator.

$ErrorActionPreference = "Stop"
# Windows PowerShell draws its progress bar for every piece of a download, and
# then takes tens of seconds for what takes one.
$ProgressPreference = "SilentlyContinue"

$Repo = "nailtongomes/shutup-and-run"
$Asset = "shutup-and-run-x86_64-pc-windows-msvc.exe"
$Url = if ($env:SHUTUP_AND_RUN_EXE_URL) { $env:SHUTUP_AND_RUN_EXE_URL } else { "https://github.com/$Repo/releases/latest/download/$Asset" }
$Dir = Join-Path $env:ProgramData "shutup-and-run"
$Exe = Join-Path $Dir "shutup-and-run.exe"
$Old = "$Exe.old"
$Failed = "$Exe.failed"
$Tmp = Join-Path $Dir "$Asset.tmp"
$Sums = Join-Path $Dir "SHA256SUMS"
$Help = "https://github.com/$Repo/blob/main/docs/WINDOWS.md#update-and-repair"
$ServerTask = "shutup-and-run-server"
$ServerConfig = Join-Path $env:LOCALAPPDATA "shutup-and-run\server\config.json"
$Port = if ($env:SHUTUP_AND_RUN_PORT) { $env:SHUTUP_AND_RUN_PORT } else { "8787" }

# An exit code as Windows writes it, with what the common ones mean. A program
# that cannot start prints nothing, so the code is all there is to go on.
function Describe-Exit([int]$Code) {
    $Hex = "0x{0:X8}" -f ([int64]$Code -band 0xFFFFFFFFL)
    $Hint = switch ($Hex) {
        "0xC0000135" { "a DLL it needs is missing on this PC. Send this line to support." }
        "0xC000007B" { "it is not a program for this kind of Windows (it needs 64-bit x86)." }
        "0xC0000005" { "it crashed while starting." }
        "0xC0000409" { "it crashed while starting." }
        default { "" }
    }
    if ($Hint) { return "$Code ($Hex): $Hint" }
    return "$Code ($Hex)"
}

# Native commands go through cmd: with $ErrorActionPreference = "Stop",
# Windows PowerShell 5.1 turns the stderr of a native command redirected with
# 2> into an error, and a task that does not exist would end this script.
function Test-Task([string]$Name = "shutup-and-run") {
    cmd.exe /c "schtasks.exe /Query /TN $Name >nul 2>&1"
    return ($LASTEXITCODE -eq 0)
}

# Internet sharing runs this same .exe; Stop-Worker ended it with the rest.
function Start-Internet {
    if ($Internet) { cmd.exe /c "schtasks.exe /Run /TN shutup-and-run-internet >nul 2>&1" }
}

# Stop the worker this folder runs: the clean way first (the task ends, each
# job gets SIGTERM and 10 seconds, the distribution stops), then whatever is
# still running from this very .exe. `schtasks /End` alone leaves the
# supervisor alive under its console host, holding the file. No other
# process is touched. A Windows server has no distribution: its task ends,
# then its process, and with it the Job Object of every script it ran.
function Stop-Worker {
    if ($Server) { cmd.exe /c "schtasks.exe /End /TN $ServerTask >nul 2>&1" }
    elseif (Test-Path $Exe) { cmd.exe /c "`"$Exe`" wsl stop >nul 2>&1" }
    $Left = @(Get-Process -Name shutup-and-run -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $Exe })
    if ($Left.Count -gt 0) {
        Write-Host "ending $($Left.Count) process(es) still running $Exe"
        $Left | Stop-Process -Force -ErrorAction SilentlyContinue
        $Left | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
    }
}

# Hex of a few random bytes: a token, a password.
function New-Secret([int]$Bytes) {
    $B = New-Object byte[] $Bytes
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($B)
    return -join ($B | ForEach-Object { $_.ToString("x2") })
}

# TightVNC, for `desktop_view`: this release, checked, and no other.
$VncUrl = "https://www.tightvnc.com/download/2.8.91/tightvnc-2.8.91-gpl-setup-64bit.msi"
$VncSha = "1e62d0c6a61ea0cbe8427c1ed4a926e84c53b0da85bf97056bd2261a88ac8bf8"

# The desktop of a Windows server (SHUTUP_AND_RUN_DESKTOP=1), before the
# server starts on the config it changes. TightVNC runs as a service, so it
# shows the sign-in and the lock screen and an administrator's prompt too; it
# listens on loopback only, with no firewall exception and no web page.
# Run again, it finishes or repairs: a service stopped is started, one that is
# gone is installed again, with the password config.json has, and one of
# before 0.3.13 is told to show a session of Remote Desktop.
function Install-Desktop {
    $Cfg = Get-Content -Raw $ServerConfig | ConvertFrom-Json
    $Service = Get-Service tvnserver -ErrorAction SilentlyContinue
    $Owners = @(Get-NetTCPConnection -State Listen -LocalPort 5900 -ErrorAction SilentlyContinue |
        ForEach-Object { $Id = $_.OwningProcess; $P = Get-Process -Id $Id -ErrorAction SilentlyContinue; if ($P) { $P.ProcessName } else { "process $Id" } } |
        Select-Object -Unique)
    $Busy = $Owners.Count -gt 0
    $Others = @($Owners | Where-Object { $_ -ne "tvnserver" })
    if ($Service -or $Busy) {
        if (-not $Cfg.desktop_view -and -not $Cfg.desktop_password) {
            # Not of an install of this: that writes the password first.
            Write-Host "desktop: a VNC server is here already (TightVNC's service, or port 5900), and was left as it is. To use it:"
            Write-Host "  let it take connections from this machine (loopback only), then"
            Write-Host "  shutup-and-run config set desktop_password ITS_PASSWORD"
            Write-Host "  shutup-and-run config set desktop_view true --apply"
            return
        }
        if ($Others.Count -gt 0) {
            # What answers there is not what was installed: never opened to
            # the panel, nor given the password, by this line (#151).
            Write-Host "WARNING: the desktop was not repaired: port 5900 is taken by $($Others -join ', '), not by TightVNC, and nothing was changed."
            Write-Host "  End that program and run this install line again. If it is a VNC server of yours to use instead:"
            Write-Host "  shutup-and-run config set desktop_password ITS_PASSWORD"
            Write-Host "  shutup-and-run config set desktop_view true --apply"
            return
        }
        try {
            Enable-Desktop
            if ($Service) { Repair-TightVnc $Service }
        } catch {
            Write-Host "WARNING: the desktop was not repaired: $_"
        }
        return
    }
    $Msi = Join-Path ([IO.Path]::GetTempPath()) ("tightvnc-" + [Guid]::NewGuid().ToString("N") + ".msi")
    try {
        Write-Host "downloading $VncUrl"
        Invoke-WebRequest -Uri $VncUrl -OutFile $Msi -UseBasicParsing
        $Actual = (Get-FileHash -Algorithm SHA256 $Msi).Hash.ToLower()
        if ($Actual -ne $VncSha) { throw "checksum mismatch for TightVNC (expected $VncSha, got $Actual): it was not installed" }
        # Eight characters, the most VNC takes: letters and digits. In
        # config.json before TightVNC has it, so an install cut short is
        # finished by the next one.
        $Password = "$($Cfg.desktop_password)"
        if ($Password -notmatch "^[A-Za-z0-9]{8}$") {
            $B = New-Object byte[] 6
            [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($B)
            $Password = [Convert]::ToBase64String($B).Replace("+", "x").Replace("/", "y")
            & $Exe config set desktop_password $Password | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "shutup-and-run config set desktop_password exited $LASTEXITCODE" }
        }
        $Options = @("/i", "`"$Msi`"", "/quiet", "/norestart", "ADDLOCAL=Server",
            "SERVER_REGISTER_AS_SERVICE=1", "SERVER_ADD_FIREWALL_EXCEPTION=0", "SERVER_ALLOW_SAS=1",
            "SET_USEVNCAUTHENTICATION=1", "VALUE_OF_USEVNCAUTHENTICATION=1",
            "SET_PASSWORD=1", "VALUE_OF_PASSWORD=$Password",
            "SET_ALLOWLOOPBACK=1", "VALUE_OF_ALLOWLOOPBACK=1",
            "SET_LOOPBACKONLY=1", "VALUE_OF_LOOPBACKONLY=1",
            "SET_ACCEPTHTTPCONNECTIONS=1", "VALUE_OF_ACCEPTHTTPCONNECTIONS=0",
            # Somebody in by Remote Desktop: their session, not the sign-in.
            "SET_CONNECTRDP=1", "VALUE_OF_CONNECTRDP=1",
            "SET_REMOVEWALLPAPER=1", "VALUE_OF_REMOVEWALLPAPER=0")
        $Code = Start-AsAdmin (Join-Path $env:WINDIR "System32\msiexec.exe") $Options "install TightVNC"
        # 3010: installed, and a restart is due some time.
        if ($null -ne $Code -and $Code -ne 0 -and $Code -ne 3010) { throw "TightVNC's installer exited $Code" }
        # Whatever it said, and it may say nothing to a user it was elevated for.
        if (-not (Get-Service tvnserver -ErrorAction SilentlyContinue)) { throw "TightVNC's installer ended and left no service" }
        Enable-Desktop
        Write-Host "desktop: TightVNC installed, on this machine's loopback only; the web panel opens it"
    } catch {
        # The server is worth more than its desktop: said, and the install goes on.
        Write-Host "WARNING: the desktop was not turned on: $_"
        Write-Host "  run this install line again, with `$env:SHUTUP_AND_RUN_DESKTOP = `"1`"."
    } finally {
        Remove-Item -Force -ErrorAction SilentlyContinue $Msi
    }
}

# Starts TightVNC's service when it is stopped, and has it show a session of
# Remote Desktop, which an install before 0.3.13 did not (#151). Both in one
# question to Windows. Only an administrator can read TightVNC's settings, so
# where they cannot be read the setting is written again.
function Repair-TightVnc($Service) {
    $Key = "HKLM\SOFTWARE\TightVNC\Server"
    $Rdp = try { (Get-ItemProperty -Path "Registry::HKEY_LOCAL_MACHINE\SOFTWARE\TightVNC\Server" -ErrorAction Stop).ConnectToRdp } catch { $null }
    $Stopped = "$($Service.Status)" -ne "Running"
    if ($Rdp -eq 1 -and -not $Stopped) { return }
    if ($Stopped) { Write-Host "desktop: TightVNC's service is $($Service.Status): starting it" }
    try {
        $Line = "reg add $Key /v ConnectToRdp /t REG_DWORD /d 1 /f /reg:64 & net stop tvnserver & net start tvnserver"
        $Code = Start-AsAdmin (Join-Path $env:WINDIR "System32\cmd.exe") @("/d", "/c", "`"$Line`"") "start TightVNC, and let it show a session of Remote Desktop"
        if ($null -ne $Code -and $Code -ne 0) { throw "starting TightVNC's service exited $Code" }
        Write-Host "desktop: TightVNC shows a session of Remote Desktop when there is one"
    } catch {
        if ($Stopped) { throw }
        Write-Host "desktop: TightVNC was left as it is ($_)."
        Write-Host "  To see a session of Remote Desktop, tick Connect to RDP session in TightVNC Service - Offline Configuration,"
        Write-Host "  or run this line again and accept the administrator's question."
    }
}

function Enable-Desktop {
    & $Exe config set desktop_view true | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "shutup-and-run config set desktop_view exited $LASTEXITCODE" }
}

# Runs a program as an administrator, asking Windows for one when this is not,
# and gives its exit code: $null when Windows does not tell.
function Start-AsAdmin([string]$File, [string[]]$Arguments, [string]$What) {
    $Admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    $How = @{ FilePath = $File; ArgumentList = $Arguments; Wait = $true; PassThru = $true; WindowStyle = "Hidden" }
    if (-not $Admin) {
        Write-Host "desktop: Windows asks for an administrator, to $What"
        $How.Verb = "RunAs"
    }
    return (Start-Process @How).ExitCode
}

# What the desktop says once the server is up: the doctor's own check, tried
# while TightVNC's service starts, less a password refused, which it counts.
function Show-Desktop {
    for ($i = 0; $i -lt 10; $i++) {
        $Check = $null
        try {
            $Doctor = ((& $Exe doctor --json) -join "`n") | ConvertFrom-Json
            $Check = $Doctor.checks | Where-Object { $_.name -eq "desktop" } | Select-Object -First 1
        } catch { }
        if (-not $Check -or $Check.status -eq "ok" -or $Check.code -eq "DESKTOP_PASSWORD_REFUSED") { break }
        Start-Sleep -Seconds 1
    }
    if (-not $Check) { Write-Host "  desktop:       off"; return }
    if ($Check.status -eq "ok") { Write-Host "  desktop:       ready"; return }
    Write-Host "  desktop:       NOT READY, $($Check.code): $($Check.detail)"
    Write-Host "                 $($Check.hint)"
}

# A Windows server: its config.json once, its logon task, /health. The .exe
# checks every value (`config validate`, `config set`) and prints no secret.
function Install-Server {
    $Placeholder = $false
    if (-not (Test-Path $ServerConfig)) {
        New-Item -ItemType Directory -Force -Path (Split-Path $ServerConfig) | Out-Null
        # As install.sh's server: slots of 1 CPU and 1.5 GiB, the memory less
        # what Windows keeps (a sixteenth, 4 to 8 GiB), the CPUs half again.
        $Cpus = [Environment]::ProcessorCount
        $MemGb = [int][math]::Floor((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)
        $Reserve = [math]::Min(8, [math]::Max(4, [int][math]::Floor($MemGb / 16)))
        $Slots = [math]::Min([int][math]::Floor(($MemGb - $Reserve) * 2 / 3), [int][math]::Floor($Cpus * 3 / 2))
        $Slots = [math]::Max(1, [math]::Min(256, $Slots))
        if ($env:SHUTUP_AND_RUN_MAX_SLOTS) { $Slots = [int]$env:SHUTUP_AND_RUN_MAX_SLOTS }
        Write-Host "server profile: max_slots=$Slots ($Cpus CPUs, $MemGb GiB RAM, shared by the scripts: at least 1 CPU and 1.5 GiB each)"
        $Allow = @(("$env:SHUTUP_AND_RUN_ALLOWLIST" -split ",") | ForEach-Object { $_.Trim() } | Where-Object { $_ })
        $Placeholder = $Allow.Count -eq 0
        if ($Placeholder) { $Allow = @("https://scripts.example.com/rpa/") }
        $Config = [ordered]@{
            listen           = "127.0.0.1:$Port"
            http             = $true
            token            = if ($env:SHUTUP_AND_RUN_API_TOKEN) { $env:SHUTUP_AND_RUN_API_TOKEN } else { New-Secret 32 }
            max_slots        = [int]$Slots
            allowlist        = [string[]]$Allow
            resource_profile = "server"
            status_page      = $true
            admin_password   = New-Secret 16
        }
        if ($env:SHUTUP_AND_RUN_PYTHON) { $Config.python = $env:SHUTUP_AND_RUN_PYTHON }
        # UTF-8 without a byte-order mark, which Windows PowerShell's
        # Set-Content would write. The user's profile is the user's alone.
        [IO.File]::WriteAllText($ServerConfig, ($Config | ConvertTo-Json), (New-Object Text.UTF8Encoding $false))
        & $Exe config validate
        if ($LASTEXITCODE -ne 0) {
            Remove-Item -Force $ServerConfig
            throw "the server's config was refused (the line above says why), and not kept"
        }
    } else {
        Write-Host "kept existing $ServerConfig"
        if ($env:SHUTUP_AND_RUN_API_TOKEN) {
            & $Exe config set token $env:SHUTUP_AND_RUN_API_TOKEN | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "SHUTUP_AND_RUN_API_TOKEN was refused: shutup-and-run config set token exited $LASTEXITCODE" }
        }
    }
    # The monitor's line, read by the .exe: it refuses one it cannot read.
    if ($env:SHUTUP_AND_RUN_REACH) {
        & $Exe config set reach $env:SHUTUP_AND_RUN_REACH | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "SHUTUP_AND_RUN_REACH was refused: shutup-and-run config set reach exited $LASTEXITCODE" }
    }

    # The owner's own folder of scripts, read by the .exe too.
    if ($env:SHUTUP_AND_RUN_LOCAL_SCRIPTS) {
        & $Exe config set local_scripts $env:SHUTUP_AND_RUN_LOCAL_SCRIPTS | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "SHUTUP_AND_RUN_LOCAL_SCRIPTS was refused: shutup-and-run config set local_scripts exited $LASTEXITCODE" }
        New-Item -ItemType Directory -Force -Path $env:SHUTUP_AND_RUN_LOCAL_SCRIPTS | Out-Null
    }

    if ($env:SHUTUP_AND_RUN_DESKTOP -eq "1") { Install-Desktop }

    # At the logon of this user, under a console host with no window, as the
    # WSL worker's task: `schtasks /SC ONLOGON` would need an administrator.
    $User = $env:USERDOMAIN + "\" + $env:USERNAME
    $Action = New-ScheduledTaskAction -Execute (Join-Path $env:WINDIR "System32\conhost.exe") -Argument "--headless `"$Exe`" serve"
    $Trigger = New-ScheduledTaskTrigger -AtLogOn -User $User
    $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew `
        -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1)
    Register-ScheduledTask -TaskName $ServerTask -Action $Action -Trigger $Trigger -Settings $Settings -RunLevel Limited -Force | Out-Null
    cmd.exe /c "schtasks.exe /Run /TN $ServerTask >nul 2>&1"
    if ($LASTEXITCODE -ne 0) { throw "schtasks /Run /TN $ServerTask exited $LASTEXITCODE" }

    $Cfg = Get-Content -Raw $ServerConfig | ConvertFrom-Json
    $Local = "http://127.0.0.1:" + ($Cfg.listen -split ":")[-1]
    $Health = "not checked (not plain HTTP): shutup-and-run doctor"
    if ($Cfg.http) {
        $Health = $null
        for ($i = 0; ($i -lt 60) -and -not $Health; $i++) {
            try {
                Invoke-WebRequest -Uri "$Local/health" -Headers @{ Authorization = "Bearer $($Cfg.token)" } -UseBasicParsing -TimeoutSec 2 | Out-Null
                $Health = "ok"
            } catch { Start-Sleep -Milliseconds 500 }
        }
        if (-not $Health) { throw "the server does not answer on $Local/health; run ``shutup-and-run serve`` in a terminal to see why" }
    }

    Write-Host ""
    Write-Host "shutup-and-run server"
    if ($Cfg.reach) {
        # sars://ID:PASSWORD@HOST:PORT?... -> https://HOST:PORT/s/ID
        $Id = ($Cfg.reach -replace "^[a-z]+://", "") -replace ":.*$", ""
        $Host_ = ($Cfg.reach -replace "^[^@]*@", "") -replace "\?.*$", ""
        $Scheme = if ($Cfg.reach -like "sar://*") { "http" } else { "https" }
        Write-Host "  url:           ${Scheme}://$Host_/s/$Id  (through the relay)"
    }
    Write-Host "  local:         $Local"
    Write-Host "  token:         shutup-and-run config get token --reveal"
    Write-Host "  config:        $ServerConfig"
    Write-Host "  allowlist:     $($Cfg.allowlist -join ' ')"
    if ($Cfg.local_scripts) { Write-Host "  own scripts:   $($Cfg.local_scripts)" }
    Write-Host "  health:        $Health"
    Write-Host "  status page:   $Local/  (admin / shutup-and-run config get admin_password --reveal)"
    if ($env:SHUTUP_AND_RUN_DESKTOP -eq "1") { Show-Desktop }
    Write-Host "  check it:      shutup-and-run doctor"
    Write-Host "It runs while $User is logged on (task $ServerTask): keep the VM logged on."
    if (-not $Cfg.reach) {
        Write-Host "To reach it from elsewhere, run this again with the line of your monitor's + New server."
    }
    if ($Placeholder -and -not $Cfg.local_scripts) {
        Write-Host ""
        Write-Host "WARNING: SHUTUP_AND_RUN_ALLOWLIST was not set. The allowlist is the placeholder"
        Write-Host "  https://scripts.example.com/rpa/, which is not yours. No job of yours will start"
        Write-Host "  (fine for a machine that is here only for its desktop)."
        Write-Host "  shutup-and-run config set allowlist https://your-scripts.example/rpa/, then run this install line again."
    }
}

$Profile_ = "$env:SHUTUP_AND_RUN_PROFILE"
if ($Profile_ -and $Profile_ -ne "server") { throw "SHUTUP_AND_RUN_PROFILE must be server, or unset" }
# A server's config already here makes this run its update.
$Server = ($Profile_ -eq "server") -or (Test-Path $ServerConfig)
if ($env:SHUTUP_AND_RUN_DESKTOP -eq "1" -and -not $Server) {
    throw "SHUTUP_AND_RUN_DESKTOP goes with SHUTUP_AND_RUN_PROFILE=server: this machine is not a server yet. In the monitor, on the relay's card, press + New server, tick Windows and its desktop, and paste here the whole line it gives. Nothing was installed."
}
if (($env:SHUTUP_AND_RUN_REACH -or $env:SHUTUP_AND_RUN_API_TOKEN) -and -not $Server) {
    throw "SHUTUP_AND_RUN_REACH and SHUTUP_AND_RUN_API_TOKEN go with SHUTUP_AND_RUN_PROFILE=server"
}
if ($env:SHUTUP_AND_RUN_LOCAL_SCRIPTS -and -not $Server) {
    throw "SHUTUP_AND_RUN_LOCAL_SCRIPTS goes with SHUTUP_AND_RUN_PROFILE=server"
}
if ($Server -and $env:SHUTUP_AND_RUN_POLL_URL) {
    throw "SHUTUP_AND_RUN_POLL_URL is not for a server: it takes pushes only (POST /v1/jobs)"
}
# The .exe's commands are the server's once its config is here: the WSL
# worker's config, jobs and doctor would be out of reach.
if ($Server -and (Test-Task)) {
    throw "this PC runs the WSL worker (task shutup-and-run); a Windows server is a machine of its own. Nothing was installed."
}

New-Item -ItemType Directory -Force -Path $Dir | Out-Null
$Had = Test-Path $Exe
$Task = $Had -and (Test-Task)
$Internet = $Had -and (Test-Task "shutup-and-run-internet")
$ServerHad = $Had -and $Server -and (Test-Task $ServerTask)
$Stopped = $false
$Swapped = $false
try {
    Write-Host "downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $Tmp -UseBasicParsing
    $SumsUrl = $Url.Substring(0, $Url.LastIndexOf("/")) + "/SHA256SUMS"
    Invoke-WebRequest -Uri $SumsUrl -OutFile $Sums -UseBasicParsing

    # "<hash>  <name>" or "<hash> *<name>". Match the base name, as install.sh does.
    $Expected = $null
    foreach ($Line in Get-Content $Sums) {
        $Parts = $Line -split "\s+", 2
        if ($Parts.Count -lt 2) { continue }
        $Name = $Parts[1].TrimStart("*")
        $Name = $Name.Substring($Name.LastIndexOfAny(@("/", "\")) + 1)
        if ($Name -eq $Asset) { $Expected = $Parts[0].ToLower(); break }
    }
    if (-not $Expected) { throw "SHA256SUMS does not list $Asset. Nothing was installed." }
    $Actual = (Get-FileHash -Algorithm SHA256 $Tmp).Hash.ToLower()
    if ($Actual -ne $Expected) {
        throw "checksum mismatch for $Asset (expected $Expected, got $Actual). Nothing was installed."
    }

    if ($Had) {
        Write-Host "stopping the worker"
        $Stopped = $true
        Stop-Worker
        # Windows renames a file a process still runs, and refuses to
        # overwrite it, so the old .exe moves aside instead of being replaced.
        Move-Item -Force $Exe $Old
    }
    Move-Item -Force $Tmp $Exe
    $Swapped = $true
    Write-Host "installed $Exe"

    # Does it start at all?
    cmd.exe /c "`"$Exe`" --help >nul 2>&1"
    if ($LASTEXITCODE -ne 0) {
        throw "$Exe did not start: exit code $(Describe-Exit $LASTEXITCODE)"
    }

    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not ($UserPath -split ";" | Where-Object { $_ -eq $Dir })) {
        [Environment]::SetEnvironmentVariable("Path", "$UserPath;$Dir", "User")
        Write-Host "added $Dir to your PATH (open a new terminal to use it)"
    }
    if (-not ($env:Path -split ";" | Where-Object { $_ -eq $Dir })) { $env:Path = "$env:Path;$Dir" }

    # `shur`, the short name (0.2.64): a one-line .cmd beside the .exe, made
    # only where no other `shur` answers on the PATH.
    $Shur = Join-Path $Dir "shur.cmd"
    $Other = @(Get-Command shur -ErrorAction SilentlyContinue | Where-Object { $_.Source -ne $Shur })
    if ($Other.Count -gt 0) {
        Write-Host "$($Other[0].Source) is another shur: the short name was not made; shutup-and-run works as always"
    } elseif (-not (Test-Path $Shur)) {
        [IO.File]::WriteAllText($Shur, "@`"%~dp0shutup-and-run.exe`" %*`r`n", (New-Object Text.ASCIIEncoding))
        Write-Host "short name: shur ($Shur)"
    }

    $Join = $env:SHUTUP_AND_RUN_JOIN
    $Relay = if ($Join) { $null } else { $env:SHUTUP_AND_RUN_RELAY }
    # The person's yes to lending the internet; the poll URL says where.
    $Discover = (-not $Join) -and (-not $Relay) -and ($env:SHUTUP_AND_RUN_LEND_INTERNET -eq "1") -and [bool]$env:SHUTUP_AND_RUN_POLL_URL
    $Lend = [bool]$Join -or [bool]$Relay -or $Discover
    if (($env:SHUTUP_AND_RUN_LEND_INTERNET -eq "1") -and -not $Lend) {
        Write-Host "SHUTUP_AND_RUN_LEND_INTERNET needs SHUTUP_AND_RUN_POLL_URL (or SHUTUP_AND_RUN_RELAY): the internet is not lent"
    }
    if ($Lend) {
        if ($Join) {
            # The relay, the login and the token are all in it.
            $On = @("internet", "on", "--join", $Join, "--wait", "60")
        } elseif ($Discover) {
            $On = @("internet", "on", "--discover", $env:SHUTUP_AND_RUN_POLL_URL, "--wait", "60")
        } else {
            $On = @("internet", "on", "--relay", $Relay, "--wait", "60")
        }
        if (-not $Join -and $env:SHUTUP_AND_RUN_RELAY_TOKEN) { $On += @("--token", $env:SHUTUP_AND_RUN_RELAY_TOKEN) }
        if ($Relay -and ($env:SHUTUP_AND_RUN_RELAY_TLS -eq "1")) { $On += @("--tls") }
        if ($Relay -and $env:SHUTUP_AND_RUN_RELAY_PIN) { $On += @("--pin", $env:SHUTUP_AND_RUN_RELAY_PIN) }
        if (-not $Join -and $env:SHUTUP_AND_RUN_INTERNET_LOGIN) { $On += @("--login", $env:SHUTUP_AND_RUN_INTERNET_LOGIN) }
        if ($env:SHUTUP_AND_RUN_AT_BOOT -eq "1") { $On += @("--at-boot") }
        if ($env:SHUTUP_AND_RUN_LEND_ON_PRESENTING -eq "1") { $On += @("--lend-on-presenting") }
        & $Exe @On
        # Exit 1 is on but not connected yet: the line above says why, and it
        # keeps trying by itself. Not a reason to undo the install.
        if ($LASTEXITCODE -eq 2) { throw "shutup-and-run internet on: exit code 2 (usage)" }
        if (-not $Join -and -not $env:SHUTUP_AND_RUN_INTERNET_LOGIN -and -not $Discover) {
            Write-Host "give the operator what this prints: shutup-and-run internet credentials"
        }
    }
    # Containers too only where WSL2 is already there and the PC has room:
    # enabling WSL2 needs an administrator and a restart, which an install
    # that lends the internet does not wait for.
    # An invitation says what this machine is for: only the internet.
    $Worker = if ($Join) { $null } else { $env:SHUTUP_AND_RUN_POLL_URL }
    if ($Lend -and $Worker) {
        $Fit = (& $Exe fit --json) | ConvertFrom-Json
        if (-not $Fit.containers) {
            $Worker = $null
            Write-Host "the worker waits: $($Fit.checks[0].detail)"
            Write-Host "hint: $($Fit.checks[0].hint) Then run this install again."
        }
    }
    if ($Server) {
        Install-Server
    } elseif ($Worker) {
        & $Exe wsl install --poll-url $Worker
        if ($LASTEXITCODE -ne 0) { throw "shutup-and-run wsl install failed: exit code $(Describe-Exit $LASTEXITCODE)" }
    } elseif ($Had -and ($Task -or (-not $Internet -and -not $Lend))) {
        & $Exe wsl update
        # Exit 2 is the usage: a release older than `wsl update`. Its install
        # keeps the config and puts in the Linux binary of its own version.
        if ($LASTEXITCODE -eq 2) { & $Exe wsl install }
        if ($LASTEXITCODE -ne 0) { throw "shutup-and-run wsl update failed: exit code $(Describe-Exit $LASTEXITCODE)" }
    } elseif (-not $Lend) {
        Write-Host ""
        Write-Host "next (set SHUTUP_AND_RUN_POLL_TOKEN first if your orchestrator issued one):"
        Write-Host "  shutup-and-run wsl install --poll-url https://orchestrator.example/poll"
        Write-Host "or, to only check this machine (no polling, smoke test only):"
        Write-Host "  shutup-and-run wsl install"
    }
    Start-Internet
    # The owner's monitor runs its own copy of the .exe: `monitor on` ends
    # it, copies this version over it and starts it. A monitor that did not
    # start again is said, and does not undo the install.
    if (Test-Task "shutup-and-run-monitor") {
        & $Exe monitor on
        if ($LASTEXITCODE -ne 0) { Write-Host "the monitor was not updated: run shutup-and-run monitor on" }
    }
    # The old file can stay locked for a moment after its process ended.
    for ($i = 0; ($i -lt 10) -and (Test-Path $Old); $i++) {
        Remove-Item -Force -ErrorAction SilentlyContinue $Old
        if (Test-Path $Old) { Start-Sleep -Seconds 1 }
    }
} catch {
    $Why = $_
    if ($Stopped) {
        if ($Swapped -and (Test-Path $Old)) {
            Write-Host "putting back the previous $Exe"
            Stop-Worker
            # Renamed aside, like the old one was: the file of a process just
            # ended can stay locked for a moment.
            Move-Item -Force $Exe $Failed
            Move-Item -Force $Old $Exe
        } elseif (-not (Test-Path $Exe) -and (Test-Path $Old)) {
            Move-Item -Force $Old $Exe
        }
        if ($Task) {
            cmd.exe /c "schtasks.exe /Run /TN shutup-and-run >nul 2>&1"
            Write-Host "started the previous version again"
        }
        if ($ServerHad) {
            cmd.exe /c "schtasks.exe /Run /TN $ServerTask >nul 2>&1"
            Write-Host "started the previous version of the server again"
        }
        Start-Internet
    }
    Write-Host "hint: nothing of the new version was left behind; read the error below, then follow $Help"
    throw $Why
} finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $Tmp, $Sums
    for ($i = 0; ($i -lt 10) -and (Test-Path $Failed); $i++) {
        Remove-Item -Force -ErrorAction SilentlyContinue $Failed
        if (Test-Path $Failed) { Start-Sleep -Seconds 1 }
    }
}
