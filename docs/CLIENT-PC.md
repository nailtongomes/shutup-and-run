# The worker on a client's PC

[Português](CLIENT-PC.pt-BR.md) · [All docs](README.md)

How a machine that someone else uses is lent, what protects that person's work, and what they see. Installing the Windows worker is in [WINDOWS.md](WINDOWS.md); short answers are in the [FAQ](FAQ.md).

**Contents:** [Ways to lend a PC](#ways-to-lend-a-pc) · [Protecting the PC](#protecting-the-pc) · [The local page](#the-local-page) · [Job output](#job-output) · [Managed containers](#managed-containers) · [Certificate passthrough](#certificate-passthrough-optional)

## Ways to lend a PC

| Mode | For | The client (or their AI agent) | You |
| --- | --- | --- | --- |
| **Containers, pulled** | A PC with WSL2 and room (`shutup-and-run fit` says `both`) | The install line with your poll URL. Nothing to open on the PC | Answer the poll with a task ([contract](INTEGRATION-CONTRACT.md#3-poll)) |
| **Containers, pushed** | A Linux server of yours that you can reach | `install.sh` | `POST /v1/jobs` with the token. Not for a client's PC behind a router |
| **Managed containers** | A machine that runs its own containers, with no URL | `managed apply` once | Nothing ([managed containers](CLIENT-PC.md#managed-containers)) |
| **Only the internet** | A weak PC, or one with no WSL2 (`fit` says `internet`) | The install line with your relay, or `SHUTUP_AND_RUN_LEND_INTERNET=1` and your poll URL says where it is | A relay: one `docker run` or one line ([your server](SERVIDOR.pt-BR.md)). Your tasks anywhere use `HTTPS_PROXY` ([examples](INTERNET.md#examples-curl-requests-selenium-playwright-puppeteer-node-n8n)) |
| **Both** | A PC that runs containers and lends its connection to your other machines | The install line with the poll URL and `SHUTUP_AND_RUN_LEND_INTERNET=1` | Both of the above; a task that does not fit the PC goes to your server, out through the PC's connection |

An AI agent's steps for all of them: [docs/FOR-AGENTS.md](FOR-AGENTS.md#a-task-from-the-operator-run-it-here-lend-the-internet-or-both).

## Protecting the PC

The customer's interactive work has priority over job throughput. On a shared PC these layers enforce that:

| Layer | `shared-pc` default | Set with |
| --- | --- | --- |
| The WSL2 VM (Windows only) | about 40% of the RAM, half the logical processors | `%UserProfile%\.wslconfig`, through `shutup-and-run wsl limits` |
| Each job | 1 CPU, 1.5 GiB of memory, no swap beyond it | `max_job_cpus`, `max_job_memory` |
| Jobs at once | 1 | `max_slots` |
| Starting a job | only with 1.5 GiB of memory and 5 GiB of disk free | `min_free_memory`, `min_free_disk` |
| Jobs at once, by memory | the memory limits of the jobs running, plus the new one's, within the machine's memory less `min_free_memory` (`JOBS_MEMORY_COMMITTED`) | `max_job_memory`, `min_free_memory` |
| Starting a job (Windows, optional) | only after the PC was not used for N seconds; off by default | `min_idle_secs` |
| Starting a job, when (optional) | only inside the hours the machine lends itself, like `mon-fri 19-07; sat,sun`; any time by default | `lend_hours` |
| Starting a job (Windows) | not on the battery below 60%, not while the person presents or has a program in full screen; on the battery above 60% jobs start and the page says so | not configurable |
| Starting a job (Windows) | not on a metered network (a phone's hotspot, a mobile plan), unless the person at the PC accepts spending its data | `lend_on_metered` |
| Starting a job (Windows) | not during a presentation or full screen, unless the machine is one no one sits at (a virtual machine) | `lend_on_presenting` |
| Starting a job, the computer's safety | never while memory, disk or processor are critical; on a small or busy computer, only after its owner authorized it | not configurable; the owner decides on the local page |

- The limits are enforced by Docker (`NanoCpus`, `Memory`, `MemorySwap`), on a pushed job and on a pulled one. A task that names no `cpu` or `memory` gets the machine's limit; one that names less gets what it asked; one that names more is refused with the limit in the answer.
- Outside `lend_hours`, on the battery below 60%, while the person presents or has a program in full screen, or on a metered network, a push is answered `503` `not lending now` and a pull worker does not ask for work. A job already running goes on in every case.
- While memory or disk is short, a push is answered `503` `insufficient resources` and a pull worker simply does not ask for work, so no task is claimed and then dropped. It resumes by itself. `status` shows `waiting_for`.
- Before every job the worker also judges the computer itself, on Windows the PC and not only the WSL2 VM: **healthy**, **warning** or **blocked**. Blocked (under 10% of memory or 2 GiB of disk, processors saturated, a reading that could not be taken, three jobs killed for memory in half an hour) starts nothing, answers a push with `503` `blocked for safety`, and clears by itself. A warning (under 7 GiB of memory, so a PC sold with 8 GB is not small, or 2 processors or fewer, memory under 20%, processors busy) starts a job only after the owner of the computer read the risks and said yes, once, on the local page or with `shutup-and-run safety authorize` at a terminal; until then a push gets `503` `authorization required`. When the owner already agreed in the contract, whoever installs records that consent at the machine with `shutup-and-run wsl install --owner-consent` (or `shutup-and-run safety authorize --owner-consent`), and the PC is ready at once. No config key or API field says yes, and the yes never lifts a block. `shutup-and-run safety` shows the state; a job killed for memory is reported as such (`oom_killed`). The thresholds and what is not covered are in [docs/WINDOWS.md](WINDOWS.md#sharing-the-pc).
- Where the service sees under 3 GiB, the two memory figures are half of what it sees, so a small PC is not asked for a job it cannot hold. An 8 GiB PC gives WSL2 about 3.2 GiB, which holds the full 1.5 GiB. The doctor, `status`, `config show` and the local page say where each figure came from: `(default of the profile shared-pc)`, or `(half of this machine's memory: it has less than 3.0 GiB)`; a figure the config sets has no note.
- The `shared-pc` profile is the default on Windows, also for a worker installed before 0.2.6. On a Linux desktop: `shutup-and-run config set resource_profile shared-pc --apply`. A Linux server is unchanged unless you set it.
- `.wslconfig` belongs to the user and covers every WSL2 distribution. The install writes it only when it does not exist and the PC has no other distribution. An existing file is changed only by `shutup-and-run wsl limits --apply`, which keeps every other line and a backup. A change takes effect when WSL restarts; this program never runs `wsl --shutdown`.

```
shutup-and-run status --json          # "limits" in force, and "waiting_for"
shutup-and-run doctor                 # the "resources" line; on Windows also "wsl-limits"
shutup-and-run config set max_job_memory 1g --apply
shutup-and-run wsl limits             # Windows: the PC, the budget, what .wslconfig says
```

**This reduces the risk; it does not remove it.** Free memory is measured inside the WSL2 VM, which is not the same as free memory on the Windows host, and only at the moment a job starts. Disk and network use of a job are not limited. There is no monitoring daemon, and a running job is never stopped to make room or because the person came back. With a job running, Windows asks before it shuts down or signs out; "shut down anyway" and a power cut still end the job, which is then reported as `interrupted` and not run again. A PC can still get slow. The pause button on the local page, or `shutup-and-run pause`, is how the person at the PC says "not now"; it can also pause for 1 hour, 3 hours or the rest of the day (`pause --for 2h`, `--for day`, `--until 08:00`) and take work again by itself. More: [docs/WINDOWS.md](WINDOWS.md#sharing-the-pc).

## The local page

With `status_page = true` (the Windows install turns it on; a Linux install does not), the service answers a browser **on the machine itself** at `http://127.0.0.1:8787/`, the address in `listen`. On Windows the install puts a `shutup-and-run` shortcut to it on the desktop.

![The local page of a worker running one job: the state on top, the facts, the last jobs with their logs](screenshots/en-status.png)

The other pages:

| Waiting for the owner | Jobs and logs |
| --- | --- |
| ![A small PC waits for its owner's authorization; the risk and the button to decide are on top](screenshots/en-authorization.png) | ![Jobs and logs: each job with its status, start, duration, exit code and log](screenshots/en-jobs.png) |
| **Advanced settings** | **Dark theme** |
| ![Advanced settings: grouped, each field with its help, protected fields marked](screenshots/en-advanced.png) | ![The status page in the dark theme](screenshots/en-dark.png) |

<img src="screenshots/en-phone.png" alt="The status page on a phone" width="260" align="right">

It follows the system's light or dark theme and works on a phone, with no network: one stylesheet in the binary, no font, no framework. Times are shown in the computer's own time zone.

<br clear="right">

| Page | What is there | Login |
| --- | --- | --- |
| `/` | The state in one word and colour: running and idle, working, paused, waiting for your authorization, blocked, Docker down. Under it, anything that needs a person, each with its button: authorize, resume, give a managed container its secret. Then whether the PC can be turned off, jobs now, the last job, the queue, the last jobs with their logs, and the computer's resources. Reloads every 10 seconds | none |
| Jobs and logs (`/local/logs`) | The last 100 jobs: status, image, start in local time, duration, exit code, and what each printed, to open or download | none |
| A job's screen (`/local/screen/JOB_ID`, on a port of its own) | With `screen_view` on: what a running job shows on its screen, live, when its image serves noVNC on port 6080. The job lists and the managed containers link to it while it answers: **View screen** to watch, **Control** to use its mouse and keyboard | none |
| Safety (`/local/safety`) | Whether this computer is healthy, warned or blocked, and why. Where the owner reads the risks and authorizes, or withdraws an authorization | none: the owner's own decision |
| Settings (`/local/config`) | Poll URL, poll interval, jobs at once, machine name | none |
| Advanced settings (`/local/advanced`) | Allowed images, any-image, time limits, the resource limits, both tokens, the admin login | `admin` / `admin` until changed |
| Managed containers (`/local/managed`) | [Managed containers](#managed-containers): the list with state and last run; Start, Stop, Enable, Disable | none for the buttons; the same login for the editor, removing, and the mode |
| Certificate (`/local/certificate`) | Optional [certificate passthrough](#certificate-passthrough-optional): import a `.pfx` and its password, validate it, test PDF signing, turn it off. The password is never shown | the same login, and a confirmation |

- The page edits the same `config.json` as the CLI, through the same validation. A saved change restarts the service on the new file; running containers are left alone. An invalid value is refused and nothing is written.
- Change the admin password with `shutup-and-run config set admin_password "NEW" --apply`.
- The resource limits (`resource_profile`, `max_job_cpus`, `max_job_memory`, `min_free_memory`, `min_free_disk`) are under Advanced settings. A field left empty uses the profile's default, shown in grey. `shutup-and-run config show` prints the same values under "in force", and in `effective` with `--json`.
- The remaining keys are CLI only. `shutup-and-run config keys` says where each key can be edited.
- It is in English or Portuguese, one at a time; a link switches and the choice is remembered.

**Watching a job's screen.** An image that runs a browser on a virtual display can serve it with noVNC (for example `ghcr.io/nailtongomes/rpa-worker-selenium` with `USE_XVFB=1`, `USE_VNC=1` and `USE_NOVNC=1`: noVNC on port 6080, no password). With `shutup-and-run config set screen_view true --apply` (or Advanced settings, behind the admin login; a server has it on), the page opens noVNC connected, to watch or to control, for as long as the job runs, on a listener of its own on `127.0.0.1` (a port the system gives: noVNC's page comes from the container and never shares the page's origin). From your PC, the [monitor](MONITOR.md) takes control of a server's job (`GET /v1/jobs/{id}/screen/...` with the token). The address is the job's container on Docker's bridge, from Docker; a request cannot name a port or another container, and nothing changes for the task: no port, no network field. The person at the PC sees whatever the job shows. noVNC itself has no password, so another container on the same bridge reaches that port too. On Windows the page's `127.0.0.1:8787` is WSL2's forwarding of a TCP port, which carries the WebSocket like any other connection. `doctor` says `SCREEN_VIEW_NO_PAGE` when the setting is on and the page is off. `tests/screen/linux.sh` is the hand test.

Security of the page, plainly. It needs no token, so it answers only a loopback connection that names a loopback host, and accepts a form only from its own origin. It never shows a token or a job's env; it does show what jobs printed (their logs, below); the editor of a managed container, behind the admin login, shows that container's plain env and never a secret's value. The admin login keeps a curious person out and is **not** a security boundary: whoever uses the PC can read the config file. Nothing on it is reachable from the network, and it is not meant to be put behind a proxy. On a machine set up with `config.toml` the page shows status only.

### Job output

Each job that ran a container leaves what it printed on the machine: the last 256 KiB of stdout and stderr, one file per job in `logs/` next to the history (`/var/lib/shutup-and-run/logs/`, inside the WSL distribution on Windows), deleted after 7 days. Push, pull and managed jobs alike, whatever way they ended. Nothing is masked. `shutup-and-run jobs logs ID` (or `--last`, `--tail N`, `--json`) prints one, `jobs --json` says which jobs have one, and the local page lists them at `/local/logs` to open or download. A job still running has no file yet: `jobs logs ID` and the page's **so far** link read what it printed until now from Docker. Docker itself keeps at most 10 MB of a container's output (two files of 5 MB), so a job or a managed container that prints for days does not fill the disk. When the last job failed, `doctor` names the command for its log.

Each job also records what it used: its CPU time, the most memory it held, the bytes it received and sent on the network, and what it wrote inside its container (`cpu_ms`, `memory_peak_bytes`, `network_bytes` and `disk_bytes` in `jobs --json`, a `used:` line in `jobs`, a column on the page). The pull of its image is not in `network_bytes`. While the image downloads, `jobs` says `downloading the image: 120 MiB of 450 MiB` instead of `used:` (`pull` in `jobs --json`, the same column on the page, `pulling` in `status.json`); the second number is what Docker has named of the layers so far, so it can grow. They come from the reading taken every 30 seconds while it runs, and show while it runs too (`so far`), so a job shorter than that may have none, and a short peak can be missed. The disk is read once, as the container is removed. `shutup-and-run jobs --summary` sums up the last 20: the highest and the average memory peak, and how many processors they kept busy, then the same per image, with its network and disk per job and the `memory` a request for that image could ask for (twice its highest peak, from three jobs measured). With five jobs measured or more and room on the machine, it names a `max_job_memory` (twice the highest peak, rounded up to 256 MiB) and the `max_slots` that would fit at that size, and `doctor` says the same as `ROOM_FOR_MORE_SLOTS`. Neither changes a limit.

**When memory is short.** The page and `doctor` (`MEMORY_TO_FREE`) say about how much memory to free before the next job can start, and where: the PC, or the WSL2 VM the jobs run in. On Windows they also name the programs holding the most of the PC's memory, added up per program; Windows' own processes, the antivirus, WSL and the worker are left out, and nothing is ever closed for the person. That list is read only while the PC's memory is tight and stays on the PC: not in `status.json`, a log, `doctor --report`, a callback or the poll body. The worker also counts how long new jobs waited for memory, today and over 7 days, and keeps the lowest memory of each hour of the week; when memory ran short inside the hours it lends itself, `doctor` suggests a `lend_hours` that keeps out of them (`MEMORY_SHORT_HOURS`), once three days of hours have a reading. After the last job on a Windows PC ends, the WSL2 VM drops the cache it filled, so Windows gets that memory back at once; `wsl limits --apply` also sets `autoMemoryReclaim=dropcache` in `.wslconfig` (`WSL_MEMORY_NOT_RECLAIMED` while it is missing). See [docs/FAQ.md](FAQ.md#what-should-i-close-when-memory-is-short).

## Managed containers

For work that recurs and needs no orchestrator, such as a Selenium RPA that runs every fifteen minutes, the worker can start containers by itself from definitions kept on the machine. It is not a second Compose or Kubernetes: a definition is the same request a job is (image, command, env, CPU, memory, shm, time limit), plus when to run it.

| Policy | When it runs |
| --- | --- |
| `once` | Only when someone presses Start (or `managed start NAME`) |
| `interval` | Again every `interval_secs` (60 or more), counted from start to start. Never two at a time: a run still going when the next is due is followed by it. After the service was down, one run, not one per missed interval. A failed run is not retried early |
| `always` | Started again whenever it ends. The wait is 30 s, and doubles up to 15 min while its runs last under a minute; a run that lasted a minute clears it. With no `timeout_secs` it gets `max_timeout_secs`, and is started again after that |

**One way of working at a time.** Managed containers run only in **managed mode**. In managed mode the worker does not poll, and `POST /v1/jobs` answers `409` `{"error":"managed mode","code":"MANAGED_MODE"}`. Outside it, no managed container starts. The mode changes only while nothing is running or starting; otherwise the change is refused (`MANAGED_BUSY`) and nothing is interrupted. It is kept across restarts.

```bash
sudo shutup-and-run managed apply examples/managed/rpa-selenium.json
printf '%s' "$API_TOKEN" | sudo shutup-and-run managed secret rpa-selenium API_TOKEN
printf '%s' "$CERTIFICATE_ID" | sudo shutup-and-run managed secret rpa-selenium CERTIFICATE_ID
sudo shutup-and-run managed mode on
sudo shutup-and-run managed list
```

Or on the local page: **Managed containers** lists them with state, policy, last run and Start, Stop, Enable and Disable; the editor and the mode switch ask for the admin login.

- **Every run is an ordinary job.** It needs an allowlisted image, takes one of the `max_slots`, gets the machine's CPU and memory limits, obeys a pause, the free-memory and disk checks, `min_idle_secs` and the owner's safety checks, has its time limit, and appears in `shutup-and-run jobs`. When the machine refuses, the start **waits** and is tried again 30 seconds later; that is never counted as a failure of the container.
- **Secrets.** `secret_env` values are stored in the worker's history file (mode 600) and reach only the container's env. No command, page, log or status file prints them. In a file, `"API_TOKEN": null` means "the value this machine already has", so a definition can live in a repository. A container with a secret that has no value does not start.
- **Stop and disable.** Stop kills the container now, and it stays stopped until someone starts it. Disable starts nothing new and lets a run in progress finish.
- **Restarts.** A running container is found again by its job row, so a restarted worker starts no second one. A container that ended while the worker or Docker was down is recorded as `interrupted` and the policy decides what follows.
- A definition cannot mount, publish ports or run privileged, like a job. An edit applies to the next run.

## Certificate passthrough (optional)

Off by default. Some jobs sign documents with the owner's digital certificate, a PKCS#12 file (`.pfx`, `.p12`) and its password. The owner of the machine can import one, and from then on **every container this machine starts** can read both. There is no per-image list, by decision: the owner trusts every job, or leaves it off.

> When enabled, every container executed by this worker can access the configured certificate and its password. Read-only mounting protects the original file from modification but does not prevent copying, exporting, or using its private key. Enable this feature only if you trust every workload that may run on this machine.

```
SHUTUP_AND_RUN_CERT_PASSWORD='...' shutup-and-run certificate set --file "C:\Users\Ana\cert.pfx" --accept-risk --apply
shutup-and-run certificate status          # on or off, and which file was imported
shutup-and-run certificate validate        # opens with the password, has a key, not expired
shutup-and-run demo sign --configured      # sign a made-up PDF with it, in a container
shutup-and-run certificate disable --forget --apply
```

The same is on the local page, under Advanced settings, **Certificate**: choose the file, type the password, tick the confirmation. The password is never shown again, and never taken as a command-line argument: it comes from `SHUTUP_AND_RUN_CERT_PASSWORD` or, with `--password-stdin`, from stdin.

What a container gets, whatever the original file was called:

| | |
| --- | --- |
| `/run/shutup-and-run/certificate/client.pfx` | The certificate, read-only. Also in `SHUTUP_AND_RUN_CERT_PATH`. |
| `/run/shutup-and-run/secrets/certificate-password` | The password, as the file's only content, read-only. Also in `SHUTUP_AND_RUN_CERT_PASSWORD_FILE`. |

The two variables hold paths, never the password. A task cannot change either path, has no field that mounts anything, and its own values for those two variables are dropped.

How it is kept. `certificate set` checks the file first (it must open with the password, hold a private key and not be expired) and then copies it beside the config, in `/etc/shutup-and-run/certificate/`, mode 600, with the password in a file of its own. Neither is in `config.json`, in a log, in the job history, in a callback, in a report, or in anything sent to the poll URL. The original file is only read. Each job gets its own copies in `/run/shutup-and-run/jobs/<id>/`, which is memory and not disk, and they are deleted when the job ends, also after a timeout, a failed start or a restart. A change of certificate applies to the next job; a running one keeps what it started with.

What this is not. It is not isolation and not a vault. The imported password is a plain file that root on the machine can read; on Windows that machine is the WSL2 distribution, and its user is root there. Deleting a file does not erase it from the disk. `certificate validate` says the file is usable, not that a court's or a bank's system accepts it. `demo sign` makes a basic PDF signature (`adbe.pkcs7.detached`) and verifies it with openssl; it is not PAdES and says nothing about ICP-Brasil.
