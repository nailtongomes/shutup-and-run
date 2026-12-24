# Windows 11

[All docs](README.md) · [Everyday commands](COMMANDS.md)

**Contents:** [What is on the machine](#what-is-on-the-machine) · [Install](#install) · [Sharing the PC](#sharing-the-pc) · [Certificate passthrough](#certificate-passthrough) · [Check it](#check-it) · [Day to day](#day-to-day) · [Update and repair](#update-and-repair) · [What the poll URL gets](#what-the-poll-url-gets) · [For the person at the PC](#for-the-person-at-the-pc) · [Shutdown, restart, sign-out](#shutdown-restart-sign-out) · [The machine is not yours](#the-machine-is-not-yours) · [When the .exe cannot run](#when-the-exe-cannot-run) · [Limits](#limits)

The Windows worker is the same product in pull mode. A Windows 11 machine, usually one a client lends, asks your orchestrator for work and runs it as a container inside WSL2. Nothing is pushed to it, and no port is opened on it.

Tested target: Windows 11 Pro 25H2 with WSL2. Windows 10 is not a target.

## What is on the machine

```text
 Windows                                   WSL2 distribution "shutup-and-run"
 -------                                   ----------------------------------
 shutup-and-run.exe wsl serve   --------->  /usr/local/bin/shutup-and-run serve   (the Linux musl binary)
   scheduled task at logon                    polls your URL, listens on 127.0.0.1:8787 only
   restarts the service if it exits           Docker Engine (docker.io), started by systemd in it  
   writes %ProgramData%\shutup-and-run\       /etc/shutup-and-run/config.json (600)
     supervisor.log                           containers, images, jobs.sqlite
```

The `.exe` never starts a container itself. It is a supervisor: it checks WSL, imports an Ubuntu 24.04 rootfs as a distribution of its own, installs Docker Engine and the Linux binary from the same release inside it, writes a pull-only config there, registers a logon task, and runs the doctor. Docker Desktop is not needed and not used, so there is no Docker Desktop licence on the client's machine.

The distribution mounts no Windows drive and cannot launch Windows programs (`/etc/wsl.conf`: `automount` and `interop` off). A container sees that distribution, its network, and nothing of `C:`.

## Install

WSL2 must be enabled once, as administrator, then reboot:

```powershell
wsl --install --no-distribution
```

Then, as the user who will stay logged on:

```powershell
$env:SHUTUP_AND_RUN_POLL_URL = "https://orchestrator.example/poll"
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

`install.ps1` downloads the `.exe` of the latest release, checks it against `SHA256SUMS`, puts it in `%ProgramData%\shutup-and-run`, adds that folder to the user's `PATH`, and runs `shutup-and-run wsl install`. That takes a few minutes: about 340 MiB for the rootfs, then `apt-get install docker.io` inside it. It ends with the doctor's table.

The install ends with exit 0 when everything it does on this PC worked, also when the poll URL did not answer at that minute. That is someone else's server: the doctor's `poll` line says so, a `note:` repeats it, and the worker keeps trying. The desktop shortcut is written to the folder Windows reports, accents included (`C:\Users\...\OneDrive\Área de Trabalho`).

Without the one-liner, with an `.exe` you already have:

```powershell
$env:SHUTUP_AND_RUN_POLL_TOKEN = "<token>"
shutup-and-run.exe wsl install --poll-url https://orchestrator.example/poll --max-slots 2 --worker-name DESK-07
```

| Option | |
| --- | --- |
| `--poll-url URL` | Or `SHUTUP_AND_RUN_POLL_URL`. Without it the worker is installed idle, see below. |
| `--max-slots N` | Containers at once. Default 1. |
| `--poll-interval-secs N` | Seconds between polls. Default 30, and not less: a lower number is refused. An upgrade that finds a lower value in the kept config raises it to 30. |
| `--worker-name NAME` | What the poll body calls this machine. Default: the computer name. |
| `--smoke-image IMAGE` | The image the doctor runs. Default `hello-world`. |
| `--wsl-memory 4GB`, `--wsl-processors 2` | The limits of the whole WSL2 VM. Default: 40% of the PC's RAM and half its processors. See [Sharing the PC](#sharing-the-pc). |
| `--rootfs PATH`, `--bin PATH` | Skip the downloads. For an offline machine or a mirror. |
| `--no-task` | Do not register the logon task. |

The poll token, given or made, is written to `/etc/shutup-and-run/config.json` inside the distribution, mode 600, with the rest of the config. It is never on a command line. The API token for the localhost listener is generated and written beside it. A copy of that file is kept in `%ProgramData%\shutup-and-run\config.backup.json`, which is what `wsl reset` and a later install put back. `SHUTUP_AND_RUN_URL` and `SHUTUP_AND_RUN_ROOTFS_URL` point the downloads at a mirror; `SHA256SUMS` is fetched from the same directory either way.

**Enrollment.** With no `SHUTUP_AND_RUN_POLL_TOKEN` set, the install makes a random token for this machine, or keeps the one a previous install left, and starts polling with it. Your poll URL has never seen that token, so it records the machine as pending (token, `worker`, the address of the connection, what the body says) and answers `403` or nothing until you approve it. The worker keeps asking, at most every five minutes while refused. If your orchestrator issues tokens instead, set `SHUTUP_AND_RUN_POLL_TOKEN` before the install and that one is used.

**Without a poll URL** the install does everything except give the machine work: no token is needed, nothing is polled, and the only container that runs is the doctor's smoke test. Use it to check a machine before your orchestrator exists. Run `wsl install --poll-url ...` again, with the token set, to turn polling on.

The task runs `shutup-and-run.exe wsl serve --background` when that user logs on. It may run on battery and has no time limit; the install changes those two task defaults with PowerShell and says so if it could not.

**One instance.** A second `wsl serve` while one is running prints `another shutup-and-run is already running` and exits 1. The service inside the distribution does the same. The service is up while the user is logged on. A machine that nobody logs on to after a reboot runs nothing; that is the trade for not needing administrator rights or a stored password.

## Sharing the PC

The person who owns the PC is working on it. Their work comes first, and three layers keep the worker out of the way. All three are set by the install.

| Layer | Default | Where |
| --- | --- | --- |
| The WSL2 VM | 40% of the PC's RAM, half its logical processors | `%UserProfile%\.wslconfig` |
| Each job | 1 CPU, 1.5 GiB of memory, no swap beyond it; one job at a time | `config.json`: `max_job_cpus`, `max_job_memory`, `max_slots` |
| Starting a job | not while the VM has under 1.5 GiB of memory or 5 GiB of disk free | `config.json`: `min_free_memory`, `min_free_disk` |
| Jobs at once, by memory | not while the memory limits of the jobs running, plus the new one's, pass the VM's memory less `min_free_memory` | `config.json`: `max_job_memory`, `min_free_memory` |
| Starting a job, optional | only after the PC was not used for some time (off by default) | `config.json`: `min_idle_secs` |
| Starting a job, optional | only inside the hours agreed with the owner, like `mon-fri 19-07; sat,sun` (any time by default) | `config.json`: `lend_hours` |
| Starting a job | not on the battery below 60%, not while the person presents or has a program in full screen | fixed |
| Starting a job | not on a metered network, unless the person accepts it | `config.json`: `lend_on_metered` |
| Starting a job | not while a program is in full screen, unless the machine is one no one sits at (a virtual machine) | `config.json`: `lend_on_presenting` |

The figures follow the PC:

| PC | WSL2 VM | One job gets | A job starts with |
| --- | --- | --- | --- |
| 32 GiB, 16 processors | 13107 MB, 8 | 1 CPU, 1.5 GiB | 1.5 GiB free |
| 16 GiB, 8 processors | 6553 MB, 4 | 1 CPU, 1.5 GiB | 1.5 GiB free |
| 8 GiB, 4 processors | 3276 MB, 2 | 1 CPU, 1.5 GiB | 1.5 GiB free |
| 4 GiB, 2 processors | 2048 MB, 1 | 1 CPU, about 1 GiB | about 1 GiB free |

Below 3 GiB in the VM, the two memory figures are half of what the VM has, so a small PC is not asked for a 1.5 GiB job it cannot hold. A browser job of the usual image runs in about 1 GiB and peaks near 1.3 GiB, so it fits an 8 GiB PC; a job may ask for less than the limit (`"memory": "1.2g"`) and gets what it asked. The doctor and the page's **Computer resources** say where each figure came from: `(default of the profile shared-pc)`, or `(half of this machine's memory: it has less than 3.0 GiB)`.

**`.wslconfig` belongs to the user and covers every WSL2 distribution**, Docker Desktop and a developer's own Ubuntu included. So the install is careful with it:

- No file, and no other distribution on the PC: the install writes `[wsl2]`, `memory=` and `processors=`.
- No file, but other distributions exist: nothing is written. The install says what it would set and how.
- A file exists: it is never changed by the install. If it lets WSL2 take more than the budget, the install and the doctor say so.

`shutup-and-run wsl limits` shows the PC, the budget and the file. `--apply` writes the two keys under `[wsl2]`, keeps every other line, and saves the old file as `.wslconfig.bak`. `--memory 4GB --processors 2` sets other figures. `--json` is for an agent; exit 1 means the file lets WSL2 take more than the budget.

```powershell
shutup-and-run wsl limits
shutup-and-run wsl limits --apply
```

**A change to `.wslconfig` takes effect when WSL restarts**: at the next restart of the PC, or after `wsl --shutdown`. That command stops every WSL distribution of the user, so this program never runs it. Run it when no job and no other WSL work is open. Until then the doctor's `wsl-limits` line says `not in effect yet`.

The per-job limits and the two free-space checks are in `config.json` and change like any other key. `shutup-and-run config show` prints the values in force under the file, defaults included, and the local page has them under Advanced settings. `resource_profile` is `shared-pc` on every Windows worker, also on one installed before 0.2.6; its config needs no change.

```powershell
shutup-and-run config set max_job_memory 1g --apply
shutup-and-run config set min_free_disk 10g --apply
shutup-and-run status --json     # "limits" and "waiting_for"
```

**Only while the PC is not in use (optional).** `shutup-and-run config set min_idle_secs 300 --apply` makes a new job wait until nobody touched the keyboard or mouse for five minutes. `0`, the default, starts jobs at any time. The supervisor reads the idle time from Windows (`GetLastInputInfo`) and hands it to the service every ten seconds; the service only compares two numbers when a job asks to start. A job that is already running is never stopped when the person comes back. While waiting, the worker does not ask for work, `status` shows `waiting_for: the PC is in use`, and the status page says so. If the supervisor stops reporting for 45 seconds, the wait is dropped rather than held forever. A video or a presentation with no keyboard or mouse input counts as idle here; the full-screen wait below covers it.

**Only at agreed hours (optional).** `shutup-and-run config set lend_hours "mon-fri 19-07; sat,sun" --apply` lends the PC on weekday nights and all weekend. Windows are split by `;`; each is `[days] HH[:MM]-HH[:MM]`, or days alone for the whole day; days are `mon` to `sun`, as a range (`mon-fri`) or a list (`sat,sun`). A window whose end is before its start runs past midnight and belongs to the day it starts: `fri 19-07` ends Saturday at 7. The clock is the Windows one the person sees: the supervisor sends its offset from UTC every ten seconds, daylight saving included, whatever zone WSL2 was given (without that reading, the clock inside WSL2). The page and `doctor` show it next to the window ("now wed 14:05, UTC-03:00"), so a wrong zone is easy to see. The supervisor also sends the Windows time, and the service sets the WSL2 clock back to it when it drifts 5 seconds or more, as it does after the PC sleeps (`CLOCK_SKEW` in `doctor` if it cannot). Outside the window no new job starts, the worker does not ask for work, the page says **WAITING**, and a running job goes on.

**Not on a low battery, not during a presentation.** The supervisor also tells the service whether the PC runs on its battery and how full it is (`GetSystemPowerStatus`), and whether the person presents or has a program in full screen (`SHQueryUserNotificationState`: presentation mode, a full-screen program, a game or video in exclusive full screen). On the battery below 60%, or while presenting, no new job starts and the worker does not ask for work, until the PC is plugged in or the presentation ends. On the battery at 60% or more jobs start, and the page shows **This PC is on its battery** with the charge. A call in a window, without full screen, is not seen as a presentation. Windows is asked only in a session someone is at (0.2.51): not in session 0 and not in a Remote Desktop session left disconnected, where it answers "busy" for a screen nobody sees. On a machine no one sits at, such as a virtual machine reached by Remote Desktop, `shutup-and-run config set lend_on_presenting true --apply` (or the box on the local page) lets jobs start during a full screen too; the battery, the hours, the metered network and the pause still hold. 60% is fixed, like the safety thresholds. A reading Windows does not give (a desktop has no battery) is not a reason to wait.

**Not on a phone's hotspot.** The supervisor also asks Windows what the network costs (`GetNetworkConnectivityHint`). On a metered network (a phone's hotspot, a mobile plan, a connection set as metered, roaming or over its data limit) no new job starts and the worker does not ask for work, so neither a pull nor a job spends the person's data; a running job goes on. `shutup-and-run config set lend_on_metered true --apply` lets jobs start there too, when the person at the PC agrees. Where Windows does not know the cost, nothing waits.

A job that asks for more `cpu` or `memory` than the machine's limit is refused, and the supervisor log says `poll task rejected`. While memory or disk is short the worker does not ask for work; `status` shows `waiting_for`, and it resumes by itself.

**The PC itself is watched before a job starts, and its owner is asked when it is a risk.** Every ten seconds the supervisor tells the service what only Windows knows: the PC's memory and how much is available, how busy its processors were, and the free space on the drive that holds the WSL2 disk. Before a job starts the service puts that next to its own view of the VM and decides:

| | When | What the person sees |
| --- | --- | --- |
| Blocked | The PC has under 10% of its memory, or under 1 GiB, available; its processors are 95% busy; under 2 GiB of disk is free; the VM is at its own floor; a reading is missing; or three jobs were killed for memory in half an hour. | The page says **NEW JOBS BLOCKED FOR SAFETY** and why. It ends by itself, a little above the line it started at. Nobody can override it, the owner included. |
| The owner is asked | The PC is small (under 7 GiB, so a PC sold with 8 GB, which Windows reports as 7.6 to 7.9 GiB, is not; or 2 processors or fewer), has under 20% of memory available, its processors are 75% busy, or Windows is not reporting it. | The page says **WAITING FOR YOUR AUTHORIZATION**. "Safety of this computer" lists the risks with their numbers, explains what can happen and what the worker does about it, and has one box and one button. |
| Healthy | Otherwise. | Jobs start; nothing is asked. |

The yes is asked once and kept (in the job history, with the date, the version of the notice and the risks it covered). A risk that was not on the list when the person agreed asks again; so does a new version of the notice. The person can withdraw it on the same page. It is not behind the admin login, because that password is the operator's and the decision is the person's at the PC; and it cannot be given from anywhere else: not by the poll URL, not by a config key, not by an API field.

**When the owner already agreed in the contract**, the install can record that consent, so the PC is ready the moment it is installed and nobody has to open the page: `shutup-and-run wsl install --poll-url URL --owner-consent`. It covers every warning of the current notice (small PC, memory low, processors busy, Windows not reporting) with the channel `contract`, and the page and `shutup-and-run safety` show it as given on the contract. It never lifts a block, and a new version of the notice asks again. On a machine already installed: `shutup-and-run safety authorize --owner-consent`. The owner can still withdraw it on the page. A running job is never stopped by any of this: only new ones wait.

A job that reaches its memory limit is stopped by that limit, and `shutup-and-run jobs` and the page say it was for memory, as Docker recorded it, and not a plain kill. After three in half an hour new jobs pause for fifteen minutes.

**What this does not do.** It is not a guarantee that the PC stays responsive. The readings are taken when a job starts, and every ten seconds from Windows; a PC that gets busy a minute into a job is not noticed until the next job. The thresholds are conservative starting points, not measurements of any one PC: on a small one, measure before trusting them ([TESTING.md](TESTING.md#a-small-windows-pc-2-processors-5-gb)). Disk and network use of a job are not limited. Nothing watches the keyboard or the mouse, and a running job is never stopped to make room. The pause button on the local page is how the person at the PC says "not now".

## Certificate passthrough

Optional and off by default. The owner of the PC can let jobs use a digital certificate that is on the PC: a PKCS#12 file (`.pfx` or `.p12`) and its password.

> When enabled, every container executed by this worker can access the configured certificate and its password. Read-only mounting protects the original file from modification but does not prevent copying, exporting, or using its private key. Enable this feature only if you trust every workload that may run on this machine.

There is no list of images that may use it. That is the decision: every job, or none.

**On the local page.** `http://127.0.0.1:8787/`, Settings, Advanced settings, **Certificate**. Choose the file, type its password, tick the confirmation, **Enable certificate passthrough**. **Validate certificate** checks it, **Test PDF signing** runs a container that signs a made-up PDF with it, and the two **Disable** buttons turn it off, one of them deleting the imported copy. The password is never shown again.

**From a terminal**, with the password in a variable or on stdin, never as an argument:

```powershell
$env:SHUTUP_AND_RUN_CERT_PASSWORD = Read-Host "Certificate password"
shutup-and-run certificate set --file "C:\Users\Ana\Documents\Meu Certificado.pfx" --accept-risk --apply
Remove-Item Env:SHUTUP_AND_RUN_CERT_PASSWORD
shutup-and-run certificate status
shutup-and-run certificate validate
shutup-and-run demo sign --configured
shutup-and-run certificate disable --forget --apply
```

**How it gets from Windows into a container.** The WSL2 distribution mounts no Windows drive, so the service cannot open `C:\...` and a job cannot be handed a Windows path. Instead:

1. The `.exe` (or the browser, on the local page) reads the file you chose and hands its bytes and the password to the service inside the distribution, on stdin or in the form. Nothing goes over the network and nothing is put on a command line.
2. The service checks it with openssl (it opens with that password, it has a private key, it has not expired) and only then keeps a copy in `/etc/shutup-and-run/certificate/`, mode 600, with the password in a file of its own beside it. The original on `C:` is only read, never changed. Its path is not kept, only its file name.
3. When a job starts, the service puts copies for that one job in `/run/shutup-and-run/jobs/<id>/` (memory, not disk) and Docker mounts them read-only into the container:

| In every container | |
| --- | --- |
| `/run/shutup-and-run/certificate/client.pfx` | The certificate. The same path whatever the file was called. Also in `SHUTUP_AND_RUN_CERT_PATH`. |
| `/run/shutup-and-run/secrets/certificate-password` | The password, the only content of the file. Also in `SHUTUP_AND_RUN_CERT_PASSWORD_FILE`. |

4. When the job ends, by itself, at its timeout or because it failed to start, its copies are deleted. Copies of jobs that ended while the service was down are deleted when it starts. A restart of WSL empties `/run` anyway.

In Python, inside a job:

```python
import os
pfx = open(os.environ["SHUTUP_AND_RUN_CERT_PATH"], "rb").read()
password = open(os.environ["SHUTUP_AND_RUN_CERT_PASSWORD_FILE"]).read()
```

A task cannot ask for the certificate, move it, or mount anything: there is no such field, and its own values for those two variables are dropped. It is given to every job or to none. Enabling, disabling or replacing the certificate restarts the service and leaves running containers alone: they keep what they started with, and the next job gets the new state.

**What you are accepting.**

- Any job can copy the certificate and the password and use them elsewhere. Read-only stops a job from changing the file, nothing more.
- The imported copy and its password are plain files inside the distribution, readable by root there, and the PC's user is root there. Windows' own credential store is not used: the service that needs the password at every job start runs inside WSL, where that store does not reach.
- The copy is included in `%ProgramData%\shutup-and-run\vhd`, the distribution's disk. `certificate disable --forget` deletes the files; it does not erase their blocks from that disk. `shutup-and-run wsl uninstall` deletes the whole disk.
- `wsl reset` rebuilds the distribution and the certificate is gone with it: the install turns passthrough off and says so, and you import it again. It is not in the Windows-side config backup, on purpose.
- The password is not in `config.json`, in `status.json`, in the supervisor log, in the job history, in a callback, in `doctor --report`, or in the poll request. The orchestrator never receives it and cannot turn the feature on.
- A valid certificate here is one openssl can open and use. Whether a court's system accepts it is decided there. The signing test makes a basic PDF signature (`adbe.pkcs7.detached`); it is not PAdES and is not checked against ICP-Brasil.

## Check it

```powershell
shutup-and-run wsl doctor
```

```text
ok   wsl                    Default Version: 2
ok   distribution           shutup-and-run (Running)
ok   docker                 engine 27.5.1
ok   container              hello-world ran: Hello from Docker!
ok   binary                 /usr/local/bin/shutup-and-run
ok   config                 /etc/shutup-and-run/config.json
ok   service                answers on 127.0.0.1:8787: {"status":"ok","draining":false,...}
ok   resources              profile shared-pc; per job: cpu 1, memory 2.0 GiB; a new job needs free memory 2.0 GiB, free disk 5.0 GiB; free now: memory 5.1 GiB, disk 230.4 GiB
ok   task                   shutup-and-run is registered
ok   wsl-limits             this PC: 15.8 GiB, 8 processors; budget for WSL2: 6553MB, 4 processors; the VM now has 6.2 GiB, 4 processors
the worker is ready
```

The doctor stops at the first hard failure and exits 1. `service`, `task`, `resources` and `wsl-limits` are soft: they say the service is not running yet, the task was skipped, the machine is short of memory or disk, or `.wslconfig` lets WSL2 take more than the budget, and do not fail the doctor. `wsl install` is stricter: when it registered the task, the service must answer or the install fails.

After the Windows-side checks, the doctor runs `shutup-and-run doctor` inside the distribution: the config file, the service (from its status file), a forgotten pause, bans, and whether the poll URL's host can be reached. It sends no token anywhere. Every failed line is followed by a `fix:` line, `--json` prints the same as one object, and `--report` adds a report without secrets and a link that opens a GitHub issue.

From a Linux shell inside the distribution, the API is the same as on a server:

```powershell
wsl -d shutup-and-run -u root -- sh -c 'curl -s -H "Authorization: Bearer $(shutup-and-run config get token --reveal)" http://127.0.0.1:8787/health'
```

## Day to day

| | |
| --- | --- |
| `shutup-and-run wsl logs` | The end of `%ProgramData%\shutup-and-run\supervisor.log`: the supervisor's lines and the service's own log. `--lines 500` for more. The file rotates once at 10 MiB. |
| `shutup-and-run wsl stop` | Ends the task, stops the service, gives each running container SIGTERM and 10 seconds, then terminates the distribution. On a Linux server, stopping the service leaves containers alone; here the VM goes away with the service. |
| `shutup-and-run wsl start` | Starts the task again. |
| `shutup-and-run wsl uninstall` | Deletes the task and the distribution, with its images and job history. `--purge` also removes `%ProgramData%\shutup-and-run`. `%UserProfile%\.wslconfig` is removed only when the install wrote it, it is unchanged since (its sha256 is in `%ProgramData%\shutup-and-run\wslconfig.sha256`) and no other WSL distribution is left; any other is left as it is: delete it, or its `memory=` and `processors=` lines, to give WSL2 back its defaults. |
| `shutup-and-run wsl limits` | How much of the PC WSL2 may take. See [Sharing the PC](#sharing-the-pc). |
| `shutup-and-run jobs logs --last` | What the last job printed. `jobs logs ID` for another one (the start of the id is enough), `--tail 50` for its end, `--json` for an agent. |
| `wsl -d shutup-and-run -u root` | A root shell in the distribution. `docker ps`. |

To change the config, use the CLI or the local page. Nothing is edited by hand, and nothing needs a re-install:

```powershell
shutup-and-run config show
shutup-and-run config set poll_url "https://queue.example/poll?user=ana" --apply
shutup-and-run status
shutup-and-run doctor
```

`config`, `jobs`, `pause`, `resume` and `bans` run inside the distribution; the `.exe` forwards them. The page is `http://127.0.0.1:8787/`, and the install puts a `shutup-and-run` shortcut to it on the desktop. [FOR-AGENTS.md](FOR-AGENTS.md) lists the known problems and their fixes.

**What a job printed.** Docker removes a job's container when it ends, so `docker ps -a` is empty. Its output is kept instead: the last 256 KiB of stdout and stderr, one file per job, in `/var/lib/shutup-and-run/logs/` inside the distribution, for 7 days. Nothing in it is masked. `shutup-and-run jobs logs --last` prints it, and the local page lists the last ones under "Job output (logs)", each with a link to open it in the browser and one to download it.

**What the worker leaves on the PC.** Once a day the service removes the images no job used for 30 days, and the images no tag points at any more (an image pulled again leaves its old copy behind), then trims the distribution's disk. Job logs go after 7 days and finished jobs after `history_days` (30 by default). Neither the 30 days nor the pass can be turned off: the PC is the client's. The page has a **Cleanup** row and `doctor` a `cleanup` line with the last pass, what it removed and about how much it freed; `status.json` has `cleanup`.

### Give the WSL2 disk's space back

What the cleanup frees is free again inside WSL2 at once, but the disk file on Windows, `%ProgramData%\shutup-and-run\vhd\ext4.vhdx`, does not shrink by itself. `shutup-and-run wsl doctor` has a `wsl-disk` line with its size and what is in use, and says `WSL_DISK_TO_COMPACT` when the file is twice what is in use and holds 5 GiB more. Recent WSL versions turned off the sparse disk that would hand the space back by itself, over a risk of corrupting it, so the worker does not make its disk sparse; it is compacted by hand. With no job running and the owner agreeing, in a PowerShell run as administrator:

```powershell
shutup-and-run wsl stop
wsl --shutdown
@"
select vdisk file="$env:ProgramData\shutup-and-run\vhd\ext4.vhdx"
attach vdisk readonly
compact vdisk
detach vdisk
"@ | Set-Content -Encoding ASCII "$env:TEMP\compact-wsl.txt"
diskpart /s "$env:TEMP\compact-wsl.txt"
shutup-and-run wsl start
```

`wsl --shutdown` stops every WSL2 distribution on the PC, not only this one. The worker never runs it, and never compacts by itself.

When the machine itself broke (a power cut, a damaged distribution), `shutup-and-run wsl reset` deletes the distribution and installs it again, keeping the config and the machine's poll token. `--factory` forgets those too.

To update to a new release, see [Update and repair](#update-and-repair). `wsl install` run again is a re-install: it keeps the distribution, its job history and the whole config, the poll token included, and changes only the options you pass. An install from 0.2.4 or earlier has its `config.toml` and env file carried over into `config.json`. A worker that was paused with no end resumes; a pause for a while keeps its end.

A re-install replaces the running worker, and checks that it did:

- It ends the logon task and waits for the supervisor to be gone. One that is still there, a `wsl serve` left open in a terminal for instance, is ended with `taskkill`. If that does not work the install stops before it changes anything and says so.
- It stops the service inside the distribution and waits until that process is gone before it writes the new config and env.
- It makes a new API token for the localhost listener, and after starting the task it waits up to a minute for the service to answer that token. Only a service started on the new files can. If none does, the install ends with an error and not with `done`.
- It lifts a ban on `127.0.0.1` that an install before this fix may have left.

Jobs that are running when you re-install are ended: the distribution is restarted. Their callbacks are sent when the service comes back, with a non-zero or missing `exit_code`. Pause the worker from its status page and wait for it to be idle first, if that matters.

## Update and repair

### Update

The install line, in PowerShell, as the user who installed. No administrator.

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

Over an installed worker this is the update:

1. It downloads the `.exe` of the latest release and `SHA256SUMS`, and checks the hash. A wrong hash changes nothing.
2. It stops the worker with `shutup-and-run wsl stop`: the task ends, each running job gets SIGTERM and 10 seconds (its callback then reports how it ended), and the distribution stops. A process still running `C:\ProgramData\shutup-and-run\shutup-and-run.exe` after that is ended, with a 30 second wait. No other process is touched.
3. It moves the old `.exe` aside to `shutup-and-run.exe.old` and puts the new one in its place.
4. It runs `shutup-and-run wsl update`: the Linux binary of the same version goes into the distribution, the task starts again, and the update waits up to a minute for the service to write its status with the new version. Then it prints the doctor. Only the binary changes. No apt, and the config, the poll token, the job history, a pause and the owner's safety authorization stay as they are.
5. It removes `.old`, the download and `SHA256SUMS`.

If any step fails, the previous `.exe` is put back and its task started again, nothing downloaded is left in the folder, and the last line is a `hint:`. If the new Linux binary does not start, `wsl update` puts the previous one back first. With `SHUTUP_AND_RUN_POLL_URL` set in that terminal the script runs `wsl install --poll-url` instead of `wsl update`, which takes a few minutes longer (apt runs).

If a running job matters, pause the worker on the local page first and wait until it is idle.

### Which version runs

| Where | Command | What it says |
| --- | --- | --- |
| The `.exe` | `shutup-and-run version --json` | `"version"` |
| The service in the distribution | `shutup-and-run status --json`, or `C:\ProgramData\shutup-and-run\status.json` | `"version"`, written by the running service; `"state"` should be `idle` or `active` |
| Both | `shutup-and-run doctor` | the `version` line: `<version> on Windows and in shutup-and-run`, or `VERSION_MISMATCH` |
| The newest release | `shutup-and-run doctor` | the `update` line, from GitHub's `releases/latest` (5 seconds at most, no line without an answer): `<version> is the newest release`, or `UPDATE_AVAILABLE` with the install line to run |

### When it goes wrong

| What you see | What to do |
| --- | --- |
| `Move-Item` fails with `IOException`, "Cannot create a file when that file already exists" ("Não é possível criar um arquivo já existente"). An `install.ps1` from before this section stopped only the task, and the supervisor kept the `.exe` open. | [By hand](#by-hand), below. |
| `shutup-and-run-x86_64-pc-windows-msvc.exe.tmp`, `SHA256SUMS`, `shutup-and-run.exe.old` or `shutup-and-run.exe.failed` left in `C:\ProgramData\shutup-and-run` | Run the install line again; it replaces or removes them. To finish by hand instead, see [By hand](#by-hand). |
| The doctor says `VERSION_MISMATCH`, or `status.json` has an older `version` than `version --json` | `shutup-and-run wsl update` |
| After the update the worker does not come back: `status.json` says `stopped` or `failed`, or its `updated_at` is more than a minute old | `shutup-and-run wsl logs`, then `shutup-and-run wsl start`. If it still does not answer, `shutup-and-run wsl install` with no options: it keeps the config. Then `shutup-and-run doctor`. |
| After the update the page says "WAITING FOR YOUR AUTHORIZATION", or `safety` says `AUTHORIZATION_REQUIRED` | From 0.2.13 a PC with under 7 GiB of memory (under 8 GiB in earlier releases) or 2 processors or fewer starts work only after its owner said yes. The person at the PC opens `http://127.0.0.1:8787/`, then "Safety of this computer", reads it and confirms; or types `shutup-and-run safety authorize` in a terminal. An AI agent or a script must not do this for them. See [Sharing the PC](#sharing-the-pc). |

### By hand

For a person following instructions, one command at a time, in PowerShell as the user who installed. Each step says what to look for.

1. See what runs from the install folder:

   ```powershell
   Get-CimInstance Win32_Process -Filter "Name='shutup-and-run.exe'" | Select-Object ProcessId, ExecutablePath, CommandLine
   ```

   The worker's supervisor is the line with `C:\ProgramData\shutup-and-run\shutup-and-run.exe` and `wsl serve --background`.
2. Stop it the clean way: `shutup-and-run wsl stop`. Run step 1 again. If that line is still there, end only that process, with the number from the `ProcessId` column: `Stop-Process -Id 1234 -Force`.
3. Check the download that was left. Both commands print a hash; they must be the same (upper or lower case does not matter):

   ```powershell
   (Get-FileHash "$env:ProgramData\shutup-and-run\shutup-and-run-x86_64-pc-windows-msvc.exe.tmp").Hash
   Select-String -Path "$env:ProgramData\shutup-and-run\SHA256SUMS" -Pattern "windows-msvc.exe"
   ```

   If they differ, or either file is missing: delete both (`Remove-Item`), run the install line again, and stop here.
4. Put it in place and remove the list:

   ```powershell
   Move-Item -Force "$env:ProgramData\shutup-and-run\shutup-and-run-x86_64-pc-windows-msvc.exe.tmp" "$env:ProgramData\shutup-and-run\shutup-and-run.exe"
   Remove-Item "$env:ProgramData\shutup-and-run\SHA256SUMS"
   ```

5. Bring the distribution to the same version and start the worker: `shutup-and-run wsl update`. If it prints the list of `wsl` commands instead, the `.exe` is older than that command: run `shutup-and-run wsl install`, with no options; it keeps the config and takes a few minutes.
6. Check: `shutup-and-run version --json` and `Get-Content "$env:ProgramData\shutup-and-run\status.json"` show the same `version`, `state` is `idle` or `active`, and `shutup-and-run doctor` has no `VERSION_MISMATCH`.

## What the poll URL gets

Each poll is a `POST` with the token and this body:

```json
{"worker": "DESK-07", "os": "windows", "arch": "x86_64", "version": "0.2.18", "max_slots": 1, "free_slots": 1, "cpus": 4, "memory_bytes": 4110753792}
```

`cpus` and `memory_bytes` are what the WSL2 VM has, which is what the machine lends. The body has no address, because the worker only knows the VM's private one and could claim any other. The server takes the public address from the connection.

**The server decides.** Check the token before answering with anything. An unknown token is a pending machine, not a caller: record it, answer `403` (or `204`), and never put a task, an image name or a secret in that answer. Store a hash of the token, not the token. To retire a machine, stop serving its token.

The answer is a task (the same JSON as `POST /v1/jobs`), `{"task": {...}}`, nothing, or `{"manifest_url": "https://..."}`. A manifest is fetched once with a `GET` and must be a task. The full contract, with schemas, is [INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md), and a poll URL built in n8n is [examples/n8n](../examples/n8n/README.md).

**There is no allowlist on a Windows worker.** `wsl install` writes `poll_any_image = true` and an empty allowlist: the image is whatever the manifest names. The orchestrator is the one source of work for these machines, and it is yours, so the list would only repeat what it already decides. A pushed job is still refused on this config, because the listener is on localhost and the empty allowlist matches nothing. The image name is still validated. The machine's owner is trusting your orchestrator, and that is written down in [CONVENTIONS.md](CONVENTIONS.md).

## For the person at the PC

**No window.** The worker runs with no console or terminal window, at logon and after `wsl start`. To check, with no terminal of your own open on the worker:

```powershell
Get-Process wsl, shutup-and-run, conhost, WindowsTerminal, OpenConsole -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Format-Table Name, Id, MainWindowTitle
```

The terminal you type that in is listed; nothing titled `wsl.exe` or `shutup-and-run` should be.

**Status page.** `http://127.0.0.1:8787/` in a browser on the PC shows whether the worker is running, how many jobs are running, whether the PC can be turned off, the last job, and the version. Under **Computer resources** it lists, each on its own line: the PC's processors and memory as Windows reports them, what the WSL2 VM has (its limit) and has free, the limit of each job, running jobs against the maximum, how long the PC has not been used, whether it runs on its battery, the hours it lends itself and the time now, the programs using the most memory (only while the PC's memory is tight), how long new jobs waited for memory, the hours memory ran short in the last 7 days, whether a new job could start and why not, how many jobs were interrupted, and callbacks still waiting or given up. A figure that was not read says "not reported". The CPU and memory a running container is using right now are not shown: asking Docker takes about a second per container, and the page asks nothing that slow; what each job used, its CPU time and its memory peak, is in the jobs table once it ends. When memory keeps the next job from starting, a box says about how much to free and which programs hold the most; the list never leaves the PC. After the last job ends, the WSL2 VM drops the cache that job filled so `vmmemWSL` gives the memory back to Windows, and `wsl limits --apply` sets `autoMemoryReclaim=dropcache` in `.wslconfig` for the time between jobs. One button pauses or resumes taking new work; three more pause for 1 hour, 3 hours or the rest of the day, and the worker takes work again by itself then. It opens only on that PC and shows no token. Ask for a screenshot of it when someone needs support.

**Status file.** The same facts are in `C:\ProgramData\shutup-and-run\status.json`, written by the supervisor, so a script can read it without HTTP and without an administrator. `state` is `idle`, `active`, `draining`, `failed`, or `stopped`. If `updated_at` is more than 60 seconds ago, the worker is dead. After `wsl stop` the state is `stopped`.

```powershell
(Get-Content C:\ProgramData\shutup-and-run\status.json -Raw | ConvertFrom-Json).state
```

`scripts/shutup-and-run.bat` is a desktop shortcut for the machine's user. Double-clicked, it starts the worker if it is stopped and answers two questions in two lines: is it running, and can the PC be turned off. With a job running it says not to, and `P` stops the worker with the 10 second grace first. It reads nothing but the process list and `docker ps` inside the distribution.

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/shutup-and-run.bat -OutFile "$env:USERPROFILE\Desktop\shutup-and-run.bat"
```

A full hand test of a Windows PC and a Linux server is in [TESTING.md](TESTING.md).

## Shutdown, restart, sign-out

**With no job running**, Windows shuts down, restarts or signs out as usual.

**With a job running**, Windows shows its own "this app is preventing shutdown" screen with `shutup-and-run` and the sentence "A job is running on this PC. It will be interrupted if you shut down now." (in Portuguese when `language` is `pt`). The person chooses:

- **Cancel**: nothing was stopped, the job goes on.
- **Shut down anyway** (or sign out anyway): Windows ends the supervisor and the WSL2 VM, and the job with them.

The supervisor does this with a window that is never shown (Windows only asks programs that have one), answering from the last status line of the service, so the answer does not wait on WSL or Docker. It has no dialog, notification or service of its own. A shutdown that does not ask (`shutdown /f`, the power button held, a power cut, a crash, some Windows Update restarts) is not held by anything: do not rely on this to protect a job.

When the session ends without asking and there is time, the supervisor stops the service and gives each running container SIGTERM and **three seconds** before it is killed; Windows allows about five in all. `wsl stop` gives ten. A job that needs longer is cut.

**Afterwards.** Nothing is left behind and nothing is started again. When the service next starts it finds each job it was running, closes its row with `reason` `interrupted` (with the exit code Docker kept, or none if the container is gone), removes the container, and sends the callback of that job, if it had one. A callback nobody answers is tried again once a minute for an hour. `shutup-and-run jobs` shows such a job as `interrupted`, and the status page counts them. The orchestrator decides whether to offer the work again, under a new `job_key`. Tasks should be safe to run twice.

## The machine is not yours

Treat a Windows worker as a computer you do not control. Its user is administrator of the VM: they can read the poll token, every task's `env` (`docker inspect`), the image layers, and what the container writes. So:

- One token per machine, and the server knows which machine it is.
- A task sent there carries only secrets you can afford that client to see: short-lived, scoped to that one task.
- What comes back (callback, results, exit code) is a claim by that machine. Check it where it matters.
- Keep work that needs real secrets on your own Linux machines. The queue behind the poll URL makes that choice, using what the poll body says.

## When the .exe cannot run

A machine without virtualization cannot start WSL2, so `shutup-and-run.exe` cannot run. [`scripts/windows/sar-launcher.bat`](../scripts/windows/sar-launcher.bat) is the fallback: a `cmd` script you edit and start yourself. It is not the product. It does not poll, it does not take pushes, and what it runs is a Python process, not a container. The allowlist, slots, timeouts, and callbacks of the binary do not apply.

It downloads `MAIN_SCRIPT` and the names in `HELPERS`, then runs the script with `py -3`, or with `python` if `py` is absent. Each URL is `BASE_URL`, a slash, the file name, then `URL_SUFFIX`. The sample config fetches `https://www.domain.example/files/smoke_test.py/0.0/0`. A file newer than its TTL stays as it is. A failed download is retried, then the previous local copy is used. If the main script is missing even locally, the launcher exits 1. A helper that fails is a warning. The script sees `RUN_MODE` and `BOT_TASK` in the environment. Its exit code is the launcher's exit code.

| Variable | |
| --- | --- |
| `RUN_MODE`, `BOT_TASK` | Passed through to the Python process. `BOT_TASK` is also the lock file name. |
| `BASE_DIR` | Directory for the scripts and the lock. Created if missing. |
| `BASE_URL` | No trailing slash. HTTPS, on a host you control. |
| `URL_SUFFIX` | Appended after the file name. Include the leading slash when the suffix is a path. |
| `MAIN_SCRIPT` | `.py` or `.pyc`. |
| `HELPERS`, `HELPER_EXT` | Space-separated helper names, same URL pattern. Extension `py` or `pyc`. |
| `TTL_MAIN`, `TTL_HELPER` | Minutes to keep a cached file before downloading it again. |
| `LOCK_TTL` | Minutes. A newer lock means the task is already running (exit 2). An older lock is stale and is taken. A killed window leaves the lock until then. The file does not store a process id. |
| `RETRIES`, `TIMEOUT_SEC` | Download attempts, and the timeout of each attempt. The wait between tries is 2 seconds times the attempt number. |

The lock is deleted when the launcher exits after taking it: Python missing, main script missing, or the script finished. It is not deleted when another run still holds it. The check is the file's last write time, so a stale lock is detectable without reading the file.

**Security.** The file downloads those URLs and runs the bytes. There is no checksum and no allowlist. Anyone who can change the files at that URL, or redirect it, runs code on the PC. Use HTTPS and a host you control. Do not point it at a URL you do not administer.

Prefer the `.exe` whenever WSL2 works.

## Limits

- Resource limits (`cpu`, `memory`, `shm`) and the free-memory check apply inside the WSL2 VM. The VM itself takes up to half the machine's RAM unless `.wslconfig` says otherwise. See [Sharing the PC](#sharing-the-pc) for what is and is not protected.
- The service runs only while the installing user is logged on. Lock the screen, do not sign out.
- The `.exe` is not code signed. SmartScreen shows "Windows protected your PC" the first time; "More info", "Run anyway". The hash check in `install.ps1` is the integrity check.
- `wsl --install --no-distribution` and the reboot need an administrator once. Nothing else does.
- There is no script mode in the binary. A job of the service is a container. The `.bat` in [When the .exe cannot run](#when-the-exe-cannot-run) is a fallback for a PC that cannot run the `.exe`, and it is not that mode. [ROADMAP-windows-macos.md](history/ROADMAP-windows-macos.md) keeps the open questions.
- Docker inside the distribution is started by systemd, which needs WSL 0.67.6 or newer. `wsl --update` brings an older one up to date.
- Docker Desktop may be installed on the same PC. This worker has its own distribution, `shutup-and-run`, and always names it; it does not use or change `docker-desktop`, the default distribution, or Docker Desktop's engine. The one shared file is `%UserProfile%\.wslconfig`, which caps every WSL2 VM. With Docker Desktop on the PC the install does not write it; `shutup-and-run wsl limits --apply` does, when the owner agrees.
- A Windows machine without virtualization (some VMs, some corporate images) cannot run WSL2 and cannot run the `.exe`. That section is the other option.
