# Configuration and commands

[Português](CONFIGURATION.pt-BR.md) · [All docs](README.md)

Every key, the first-run checks, the installers' options and the limits. The commands you type every day are in [COMMANDS.md](COMMANDS.md).

**Contents:** [Configuration](#configuration) · [First run without an orchestrator](#first-run-without-an-orchestrator) · [For an AI agent](#for-an-ai-agent) · [Installers](#installers) · [Limits](#limits)

## Configuration

A machine has one config source.

**`config.json`** holds every setting, tokens included, mode 600, with no environment on top. It is `/etc/shutup-and-run/config.json`; on Windows that path is inside the WSL distribution, and the same commands reach it. The Windows install writes it. It changes only through the CLI or the local page. Schema: [docs/schemas/worker-config.schema.json](schemas/worker-config.schema.json).

```
shutup-and-run config show                      # the whole file, secrets as ***
shutup-and-run config keys                      # every key, its type, where it is edited
shutup-and-run config get max_slots
shutup-and-run config set poll_url "https://queue.example/poll?user=ana" --apply
shutup-and-run config unset max_job_memory --apply
shutup-and-run config validate                  # exit 3 and the reason when invalid
shutup-and-run config apply                     # restart on the file; containers are left alone
shutup-and-run config reset                     # factory config; tokens, name and address kept
shutup-and-run status                           # idle, active, draining, failed, stopped
shutup-and-run doctor [--report]                # every failed line has a hint
shutup-and-run pause [--for 2h|day | --until 08:00] | resume   # it takes work again by itself then
shutup-and-run jobs [--limit N]                 # the last jobs: status, exit code, duration, why it failed
```

All are non-interactive and take `--json`. Every failure, and every doctor line that is not ok, has a `hint` with the next step, in English or Portuguese (`config set language pt`; the page follows it). `status` says when the worker last asked for work (`last_poll_at`, `last_poll_status`). The values of the poll URL's query print as `***` (`config get poll_url --reveal` shows them). Exit codes: `0` done, `1` failed or unhealthy, `2` wrong command line, `3` invalid config or value (nothing written). An invalid value is never saved, and a file damaged some other way does not stop the service: it runs on the copy from the last save, or on idle defaults, and says so.

**`config.toml` plus environment** is what the Linux installer still writes: `/etc/shutup-and-run/config.toml`, or the file named by `SHUTUP_AND_RUN_CONFIG`. Environment variables override the file. After a change: `sudo systemctl restart shutup-and-run`; running jobs survive. On such a machine `shutup-and-run config` refuses and says so; `status`, `doctor`, `pause`, `resume` and `bans` work. A Linux machine uses `config.json` instead when that file exists and `SHUTUP_AND_RUN_CONFIG` does not name a TOML file. There is no converter.

The keys are the same in both. An unknown key is refused.

| Key | Environment | Meaning |
| --- | --- | --- |
| `listen` | `SHUTUP_AND_RUN_LISTEN` | `ip:port`. Default `127.0.0.1:8787`. The Linux installer writes `0.0.0.0:8787`. |
| `token` | `SHUTUP_AND_RUN_TOKEN` | Required. At least 16 characters. The Linux installer keeps it in `/etc/shutup-and-run/env`. |
| `max_slots` | `SHUTUP_AND_RUN_MAX_SLOTS` | Required. 1 to 256. Windows installs 1. The Linux installer suggests one per CPU and 2 GiB. |
| `allowlist` | `SHUTUP_AND_RUN_ALLOWLIST` | Images that may run. Required unless `poll_any_image`. Comma-separated in the environment. |
| `resource_profile` | `SHUTUP_AND_RUN_RESOURCE_PROFILE` | `shared-pc` or `none`. Default `shared-pc` when `worker_os` is `windows`, otherwise `none`. See [Protecting the PC](CLIENT-PC.md#protecting-the-pc). |
| `max_job_cpus` | `SHUTUP_AND_RUN_MAX_JOB_CPUS` | Most CPU per job, and the default: `"1"`, `"0.5"`. Unset under `none`: no limit. |
| `max_job_memory` | `SHUTUP_AND_RUN_MAX_JOB_MEMORY` | The same for memory: `"1.5g"` (or `"1,5g"`, 0.4.13), `"512m"`. A number with no unit is bytes. On a server, the web panel can set this one, `max_slots` and `min_free_memory` too ([SERVER.md](SERVER.md#four-slots-and-only-two-jobs-049)). |
| `min_free_memory` | `SHUTUP_AND_RUN_MIN_FREE_MEMORY` | No new job below this much available memory. `"0"`: not checked. |
| `min_free_disk` | `SHUTUP_AND_RUN_MIN_FREE_DISK` | The same for the disk Docker writes to: its `data-root` in `/etc/docker/daemon.json`, else `/var/lib/docker`. |
| `min_idle_secs` | `SHUTUP_AND_RUN_MIN_IDLE_SECS` | Windows only: a new job waits until the PC was not used for this many seconds. `0` (the default): off. |
| `lend_hours` | `SHUTUP_AND_RUN_LEND_HOURS` | When the machine lends itself, on its clock (on Windows, the Windows clock the person sees): `"19-07"`, `"mon-fri 19-07; sat,sun"`, `"mon-fri 12:00-13:30"`. A night window belongs to the day it starts. Outside it no new job starts and the worker does not poll; the page, `status` and `status.json` (`lending.resumes_at`) say when the next window opens. Unset: any time. |
| `lend_on_metered` | `SHUTUP_AND_RUN_LEND_ON_METERED` | Windows only. `false` (the default): on a metered network (a phone's hotspot, a mobile plan, a connection set as metered) no new job starts and the worker does not poll. `true`: the person at the PC accepts that jobs spend that data. |
| `lend_on_presenting` | `SHUTUP_AND_RUN_LEND_ON_PRESENTING` | Windows only. `false` (the default): while the person presents or a program is in full screen, no new job starts and the worker does not poll. `true`: for a machine no one sits at, such as a virtual machine reached by Remote Desktop. |
| `default_timeout_secs` | `SHUTUP_AND_RUN_DEFAULT_TIMEOUT_SECS` | Default 3600. |
| `max_timeout_secs` | `SHUTUP_AND_RUN_MAX_TIMEOUT_SECS` | Default 21600. At most 7 days. |
| `poll_url` | `SHUTUP_AND_RUN_POLL_URL` | Optional. Turns pull mode on. |
| `poll_interval_secs` | `SHUTUP_AND_RUN_POLL_INTERVAL_SECS` | Seconds between polls. Default 30, minimum 30, at most 3600. A lower value is refused (exit 3). One left in a config by an older release still loads and runs as 30, with a warning in `doctor`. |
| `poll_token` (JSON only) | `SHUTUP_AND_RUN_POLL_TOKEN` | Who this machine is to the poll URL. Not a TOML key. |
| `poll_any_image` | `SHUTUP_AND_RUN_POLL_ANY_IMAGE` | A polled task may name any image. Needs `poll_url`. Lets `allowlist` be empty. Never applies to a push. |
| `worker_name`, `worker_os` | `SHUTUP_AND_RUN_WORKER_NAME`, `_WORKER_OS` | Sent in the poll body. Defaults: the hostname, the build OS. |
| `status_page` | `SHUTUP_AND_RUN_STATUS_PAGE` | The local page. Default false. |
| `admin_user`, `admin_password` (JSON only) | | The login of the page's advanced settings. |
| `http` | `SHUTUP_AND_RUN_HTTP` | `true` serves plaintext. For localhost only. |
| `tls_cert`, `tls_key` | `SHUTUP_AND_RUN_TLS_CERT`, `_TLS_KEY` | PEM files. Required unless `http = true`. |
| `auth_failures`, `ban_hours` | `SHUTUP_AND_RUN_AUTH_FAILURES`, `_BAN_HOURS` | Wrong tokens before a ban (3), and its length (48). |
| `trust_x_forwarded_for` | `SHUTUP_AND_RUN_TRUST_X_FORWARDED_FOR` | Only behind a proxy you control. Default false. |
| `history_path`, `history_days` | `SHUTUP_AND_RUN_HISTORY_PATH`, `_HISTORY_DAYS` | The SQLite file, and how long finished jobs are kept (30). |
| `log_lines` | `SHUTUP_AND_RUN_LOG_LINES` | Log lines kept per job. Default 200. |
| `prune_interval_secs` | `SHUTUP_AND_RUN_PRUNE_INTERVAL_SECS` | Remove finished containers and unused images this often. Default 0, off. Apart from it, the images no job used for 30 days are removed once a day, always. |
| `reaper_interval_secs`, `purge_interval_secs` | `SHUTUP_AND_RUN_REAPER_INTERVAL_SECS`, `_PURGE_INTERVAL_SECS` | How often timeouts are enforced (2) and old history deleted (3600). |
| `docker_config` | `SHUTUP_AND_RUN_DOCKER_CONFIG` | Path to Docker's `config.json`, for private images. |
| `certificate_enabled`, `certificate_consent`, `certificate_name` (JSON only) | | Certificate passthrough. Written by `shutup-and-run certificate set`, not by hand. Default off. |
| `screen_view` | | A running job's screen, when its image serves noVNC on port 6080: on the page, to watch or control, and through the API with the token, for the monitor. Default off; on under `resource_profile = "server"`. No environment variable: it is set on the machine. |
| `cleanup_hours` | `SHUTUP_AND_RUN_CLEANUP_HOURS` | Only with `resource_profile = "server"`. When the server cleans up by itself, on its own clock: once each time a window opens, with jobs running, and when it is back if it was off then. Default `01-02; 13-14`; `sun 01-03` for Sundays only ([what it removes](SERVER.md#what-keeps-the-disk-from-filling-100)). |
| `container_log_limit` | `SHUTUP_AND_RUN_CONTAINER_LOG_LIMIT` | 1.0.0, a Linux server only. The log of a container that is not a job, with no limit of its own, gives its space back past this size, all but the last 10 MiB ([how to read it after](SERVER.md#what-keeps-the-disk-from-filling-100)). At least `50m`, default `500m`, `0` never. |
| `robot_files` | | 1.1.0. Only with `resource_profile = "server"`. A robot whose request says `files` keeps a folder of its own between runs, and reads a shared one. Default on since 1.3.0 (off before). The panel changes this, the limit and the days ([SERVER.md](SERVER.md#files-a-robot-keeps-110)); a later change here is the last word. No environment variable, for this and the three below: they are set on the machine. [How it works](SERVER.md#files-a-robot-keeps-110). |
| `robot_files_dir` | | Where the folders are. A full path. Default `/srv/shur-storage`, and `C:\Users\Public\shur-storage` on Windows. |
| `robot_files_max` | | The most the robots of this server keep, together: a size (`100g`), or a part of the disk's free room (`20%`, never under 512 MiB). Default `512m` since 1.3.0; `20%` where `robot_files` is written here. |
| `robot_files_days` | | A file nothing touched for this many days is deleted, but in a folder `keep`. Default `60`, `0` never. |
| `quick_scripts` | | 0.4.10. Small Python scripts the web panel sends (`POST /api/run`): one image, `ghcr.io/nailtongomes/shutup-and-run-python`, taken by push with no entry on the allowlist. On under `resource_profile = "server"`, refused elsewhere; `false` turns it off for whoever holds the token too. No environment variable: it is set on the machine. [What it runs](MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410). |

**Allowlist.** `ghcr.io/you/worker` allows any tag or digest of that repository and nothing else: not `ghcr.io/you/worker-evil`, not `ghcr.io/you/other`. An entry with a tag allows exactly that string. On a server the panel adds and removes them ([Permissions](SERVER.md#what-it-allows-changed-from-the-panel-140), 1.4.0); a later change here is the last word. A Windows worker has `poll_any_image` instead: its one source of work is your poll URL.

**Private images.** `sudo docker login ghcr.io -u YOU` on the machine. A task cannot supply registry credentials.

**Logs.** Linux: `journalctl -u shutup-and-run -f`. Windows: `shutup-and-run wsl logs`. The token and job environment are never logged.

## First run without an orchestrator

Five commands, all non-interactive, all with `--json`. None changes the worker's config or its job history.

```
shutup-and-run version --json                # the build, platform, runtime (docker or wsl2), API version
shutup-and-run config check                  # preflight: config, Docker, storage, limits, allowlist, poll host
shutup-and-run demo                          # one container through the worker's own path
shutup-and-run job validate task.json        # would this machine accept this task? Nothing runs
shutup-and-run demo sign                     # a container signs a made-up PDF; the signature is verified
```

- **`demo`** starts `hello-world` (or `--image`) the way a task starts: the allowlist, the per-job limits and admission all apply. It checks that the container exited 0, that Docker really applied the CPU and memory limits, and that nothing is left. An image the machine may not run is a failure with the command that allows it, not something the demo works around.
- **`job validate`** runs the same check as `POST /v1/jobs` on a file with a task (`-` for stdin, `--poll` to check it as a polled task). Exit 3 with a code (`JOB_INVALID_JSON`, `JOB_INVALID_FIELD`, `JOB_IMAGE_NOT_ALLOWED`) when the API would answer `400` or `403`. It does not pull, take a slot or write history, and a valid task can still be refused later: slots, a pause, free memory and disk, and the image pull are checked only when it is sent.
- **`config check`** exits 3 when the config itself is invalid and 1 when something around it is wrong. A poll URL whose host does not answer in 8 seconds is a warning (`POLL_UNREACHABLE`), not an invalid config.
- **`demo sign`** needs the openssl program and the image `python:3.12-slim` on the allowlist. It uses a throwaway certificate unless `--configured`. The signed PDF is written to `--out` (default `shutup-and-run-demo-signed.pdf`).
- **`doctor --json`** gives every check a stable `code` beside `name`, `status`, `detail` and `hint`: `DOCKER_UNAVAILABLE`, `CONFIG_INVALID`, `SERVICE_NOT_RUNNING`, `POLL_NOT_APPROVED`, `LOW_MEMORY`, and `NAME_OK` for a check that passed. The list is in [docs/FOR-AGENTS.md](FOR-AGENTS.md#codes-and-hints).

## For an AI agent

[docs/FOR-AGENTS.md](FOR-AGENTS.md) is the guide: install, the known problems and their fixes. What the doctor answers on a machine whose last job failed (on Windows, the same lines come after the WSL and Docker checks):

```text
$ shutup-and-run doctor
ok   config                 /etc/shutup-and-run/config.json
ok   docker                 answers
ok   service                running (active), listening on 127.0.0.1:8787
ok   resources              profile shared-pc; per job: cpu 1, memory 1.5 GiB (default of the profile shared-pc); a new job needs free memory 1.5 GiB (default of the profile shared-pc), free disk 5.0 GiB; free now: memory 15.1 GiB, disk 5.2 GiB
ok   safety                 healthy: nothing in the way of a new job
--   last-job               job c914c6e4bfec26c1e58959f054a3d01c (alpine): the container exited with code 3
                            hint: Read what it printed: `shutup-and-run jobs logs c914c6e4bfec26c1e58959f054a3d01c`.
ok   poll                   https://queue.example/poll?user=*** answers the service
the worker is ready

$ shutup-and-run jobs logs c914 --tail 2
opening the portal
Traceback: timeout waiting for login
```

The whole loop on a Windows PC, with no question asked and nothing edited by hand:

```powershell
# 1. Install. Exit 0 only when the worker runs.
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
shutup-and-run wsl install --poll-url "https://queue.example/poll?user=ana"

# 2. Configure. Exit 3 and a reason on an invalid value; nothing is written then.
shutup-and-run config set max_job_memory 1g --apply --json

# 2b. Prove it works before any orchestrator sends work.
shutup-and-run config check --json  # exit 3: the config; exit 1: Docker, storage, or the poll host
shutup-and-run demo --json          # one container, limits checked, nothing left behind
shutup-and-run job validate task.json --json   # exit 3 and a code when the task would be refused

# 3. Inspect what is in force.
shutup-and-run status --json        # state, slots, limits, waiting_for, poll_error
shutup-and-run wsl limits --json    # the PC, the WSL2 budget, .wslconfig

# 4. Diagnose. checks[] has status ok|warn|fail, detail, and fix for each problem.
shutup-and-run doctor --json

# 5. Repair with the command in "fix", then run the doctor again. Still stuck:
shutup-and-run doctor --report      # a report with secrets masked, and an issue link

# 6. Factory reset, from mild to complete.
shutup-and-run config reset         # the config only; tokens kept
shutup-and-run wsl reset            # rebuild the distribution; config kept
shutup-and-run wsl reset --factory  # forget the config too; needs approval again
```

On Linux the same `status`, `doctor`, `pause`, `resume` and `config` commands run as root. Secrets print as `***` everywhere, `doctor --report` included.

## Installers

**Linux**, `scripts/install.sh`:

| Variable | |
| --- | --- |
| `SHUTUP_AND_RUN_ALLOWLIST` | Images for the first `config.toml`. Without it the installer writes a placeholder and warns. |
| `SHUTUP_AND_RUN_MAX_SLOTS` | Overrides the suggested slot count. |
| `SHUTUP_AND_RUN_PORT` | Default 8787. |
| `SHUTUP_AND_RUN_NO_UFW=1` | Do not open the port in ufw. |
| `SHUTUP_AND_RUN_SHOW_TOKEN=1` | Print the token. |
| `SHUTUP_AND_RUN_BIN=./shutup-and-run` | Install a binary you already have. No download, no checksum: for a slow link, [download it apart](SERVER.md#a-slow-link). |
| `SHUTUP_AND_RUN_NO_JOURNALD=1` | Server profile: do not cap the machine's journal. |

**Short name** (0.2.64): every installer also makes `shur`, the same program under a name that is quicker to type (`shur status`, `sudo shur upgrade`): a link to the binary on Linux and in Termux, a one-line `shur.cmd` beside the `.exe` on Windows. It is made only where no other `shur` is on the PATH, and goes with `--uninstall` (on Windows with `wsl uninstall --purge`). Services, tasks and docs keep the full name.

**Update** (0.2.62): `sudo shutup-and-run upgrade`, on any Linux machine it installed (worker, server, relay, internet sharing). It is the install line's own update, with none of your shell's settings that would change what the machine is; `upgrade --check` only says whether a newer release exists. On Windows and on a phone it prints their install line, which is the update there. [docs/SERVER.md](SERVER.md#install-over-ssh).

Each step says what it does before it starts. The download shows its progress on a terminal, tries again from where it stopped when the link stalls (under 1 KiB/s for a minute), and is checked against `SHA256SUMS` of the same release; a binary already installed that matches it is not downloaded again. Only missing packages are installed: a Docker already there is kept, and a running Docker is never restarted. Running it again upgrades the binary and keeps the token, certificate and config. `--uninstall` removes the service and the binary; `--uninstall --purge` also removes `/etc/shutup-and-run` and `/var/lib/shutup-and-run`. A container image, `ghcr.io/nailtongomes/shutup-and-run`, exists for people who run everything under Docker; it needs the host's Docker socket, which is root on the host. The systemd install is the supported path.

**Windows 11**, `scripts/install.ps1`, then `shutup-and-run wsl install`:

| Command | |
| --- | --- |
| `wsl install [--poll-url URL] [--max-slots N] [--worker-name NAME] [--wsl-memory 4GB] [--wsl-processors 2]` | Install or upgrade. Keeps the config; changes only the options given. |
| `wsl update` | After a new `.exe`: the Linux binary of the same version, and the worker restarted. `install.ps1` runs it. [Update and repair](WINDOWS.md#update-and-repair). |
| `wsl doctor`, `doctor` | Check everything, with a fix for each problem. |
| `wsl limits [--apply]` | What WSL2 may take of the PC. |
| `wsl start`, `wsl stop`, `wsl logs` | The logon task and the supervisor log. |
| `wsl reset [--factory]` | Rebuild a broken distribution. |
| `wsl uninstall [--purge]` | Remove the task and the distribution, and the `.wslconfig` the install wrote when nobody changed it and no other distribution is left. |

No Docker Desktop and no administrator, apart from enabling WSL2 once. The worker runs while the installing user is logged on. Everything else is in [docs/WINDOWS.md](WINDOWS.md). A PC that cannot run WSL2 cannot run the `.exe`; the [shell fallback](WINDOWS.md#when-the-exe-cannot-run) is a different, weaker thing.

## Limits

- One process per Docker daemon. Two can exceed `max_slots`.
- On Linux, stopping the service does not stop containers, and while it is stopped nothing enforces timeouts.
- A timeout is SIGTERM, then SIGKILL 10 seconds later; the job's `exit_code` is 137 either way.
- `job_key` is per machine. Another machine does not know it.
- No queue, no retry of a job that failed. A managed container has no cron expression, no dependencies and no output capture; an `always` one that keeps failing is retried every 15 minutes until someone stops or disables it.
- Managed mode and push/pull are exclusive on a machine. A machine that should do both needs two machines.
- Managed definitions, their secrets and the mode are in the job history file. On Windows `shutup-and-run wsl reset` rebuilds the distribution and that file with it: keep the definition files (`managed show NAME` prints one) and apply them again.
- In pull mode the server is never told that a task was refused or dropped; the worker's own log is. See [the contract's limits](INTEGRATION-CONTRACT.md#9-limits-of-the-current-contract).
- Resource protection is admission control and container limits, not a guarantee. See [Protecting the PC](CLIENT-PC.md#protecting-the-pc).
- Windows runs the Linux service inside WSL2, pull mode only, while the installing user is logged on. Stopping it, signing out or shutting down ends the containers. macOS is planned: [docs/ROADMAP-windows-macos.md](history/ROADMAP-windows-macos.md).
