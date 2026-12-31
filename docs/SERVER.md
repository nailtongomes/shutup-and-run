# A dedicated Linux server

[All docs](README.md) · [Everyday commands](COMMANDS.md)

**Contents:** [The daily cycle](#the-daily-cycle) · [What the profile changes](#what-the-profile-changes) · [Install over SSH](#install-over-ssh) · [Reaching the API](#reaching-the-api) · [Pushing a job](#pushing-a-job) · [State, checkpoints and the callback](#state-checkpoints-and-the-callback) · [Jobs that come back by themselves: repeat](#jobs-that-come-back-by-themselves-repeat-0260) · [Jobs at set times: repeat.cron](#jobs-at-set-times-repeatcron-031) · [The host itself: diagnostics](#the-host-itself-diagnostics-0261) · [Cancel, list, metrics](#cancel-list-metrics) · [Shared memory (/dev/shm)](#shared-memory-devshm) · [Updating without losing a job](#updating-without-losing-a-job) · [Watching from your PC: shutup-and-run monitor](#watching-from-your-pc-shutup-and-run-monitor) · [A Windows server: scripts, no WSL](#a-windows-server-scripts-no-wsl-0251) · [What is not in the binary, and why](#what-is-not-in-the-binary-and-why) · [Worker health and cleanup](#worker-health-and-cleanup-036)

One Linux machine that does nothing but run jobs, many at once, for one orchestrator that pushes them. For example: a Flask API with a queue for about 200 people, about 1000 jobs a day, one Selenium container per job (1 CPU, 1.5 GiB, about 5 minutes), on a 48-core, 128 GiB server with an NVMe disk and native Docker.

This is the `server` resource profile (0.2.34; push only, prepared images and the cleanup since 0.2.35). A client's PC (Windows, WSL2, `shared-pc`) is unchanged by it, and so is a Linux machine that does not ask for it. A Windows VM of your own can be one too, running scripts instead of containers ([below](#a-windows-server-scripts-no-wsl-0251)).

The orchestrator decides what runs and when, keeps the queue, the state and the retries. The server starts a container, says no at once when it cannot, and reports how each job ended. Everything below follows from that split. The containers are workers that know nothing of each other: one per request, it starts, runs and is removed. When the server is full, the orchestrator sends the rest elsewhere (a serverless overflow, outside this repository).

## The daily cycle

```text
once a day        POST /v1/images/pull {"image": ...}     GET /v1/images/pull?image=... until "ready"
every ~4 minutes  up to 200 x POST /v1/jobs                 202 accepted / 200 already here / 429, 409, 503 refused
01:00 and 13:00   the cleanup, by itself, with jobs running (or POST /v1/maintenance/cleanup)
any time          GET /health                               slots, disk, memory, what is short, the last cleanup
```

1. **Prepare the image once a day.** `POST /v1/images/pull` starts the download and answers `202` at once. `GET /v1/images/pull?image=NAME` says `pulling`, `ready`, `failed` (with `error`) or `absent`. Under the server's `pull_policy` `never`, a job never pulls: a job whose image is not on the machine is refused with `409` `IMAGE_NOT_PRESENT`, so a burst never waits on a registry. Preparing a moving tag (`:latest`) every day is how the jobs follow it. Retagging leaves the old copy with no name: the cleanup takes it a week later.
2. **Bursts.** The orchestrator sends what it has queued, up to 200 pushes at once, every few minutes. Each has `image`, `env`, `job_key` (the task and its attempt) and `concurrency_key` (whose work it is: the lawyer). The server accepts while it has free slots and answers the rest at once with the reason; it keeps no queue of its own. Answers may take a moment in a burst: admission is one at a time.
3. **The repeat is harmless.** The next burst sends the same tasks again. A `job_key` already here answers `200` with its job and starts nothing; a new attempt of a lawyer whose two jobs still run is `429` `CONCURRENCY_KEY_BUSY`; a full machine is `429` `no free slots`. Nothing is stored for a refusal.
4. **Cleanup.** At 01:00 and 13:00 of the server's clock (`cleanup_hours`, `01-02; 13-14` unless set), with jobs running too: stopped containers of jobs that ended, the server's images unused for 30 days, old copies of images with no name for 7 days, and job logs older than 7 days. `POST /v1/maintenance/cleanup` does the same now. A Windows server's also deletes old [temporary files](#temporary-files-0314). What it never touches, a disk near its minimum and the logs of other containers: [below](#what-keeps-the-disk-from-filling-100).

The tests in `src/api/tests.rs` run that day on a fake Docker: 200 concurrent pushes against 20 slots that start 5 at a time are exactly 20 accepted and 180 refused with a reason, no slot counted twice, the same burst again starts nothing, every slot comes back after the cancels, and the env values reach the container and no answer, metric, log line or callback.

## What the profile changes

| | `none` (Linux default) | `shared-pc` (Windows default) | `server` |
| --- | --- | --- | --- |
| CPU per job (`max_job_cpus`) | no limit | 1 | 1 (a Windows server: [by its slots](#what-a-script-may-use-and-what-the-server-takes-042)) |
| Memory per job (`max_job_memory`) | no limit | 1.5g | 1.5g (a Windows server: by its slots) |
| `/dev/shm` of a job that names none (`default_job_shm`) | Docker's 64m | Docker's 64m | 1g |
| Memory a new job needs free (`min_free_memory`) | not checked | 1.5g | a sixteenth of the memory, 2g to 8g (8g of 128), and 1g on a machine of up to 8g (0.4.9); a Windows server, a tenth, 512m to 2g |
| Disk a new job needs free (`min_free_disk`) | not checked | 5g | 10g |
| Memory limits of the jobs that have not ended add up (`JOBS_MEMORY_COMMITTED`) | no | yes | yes |
| Jobs starting at once (`max_starting`) | no limit | no limit | 5 |
| Jobs at once per `concurrency_key` (`max_jobs_per_key`) | 2 | 2 | 2 |
| Finished jobs kept in the history | 500 | 500 | 50 000 |
| Safety assessment and the owner's consent | no | yes | no: nobody uses the machine |
| A job's image (`pull_policy`) | `always` pulled | `always` pulled | `never`: prepared ahead, else `409` |
| Small scripts of the web panel (`quick_scripts`, 0.4.10) | refused | refused | taken by push, with no allowlist entry ([what they are](MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410)) |
| Poll URL (`poll_url`) | allowed | allowed | refused: push only |
| Cleanup | once a day, images unused for 30 days | once a day, also untagged images, then `fstrim` | every 12 hours (`cleanup_hours`), when the disk is near its minimum, and `POST /v1/maintenance/cleanup` |

Each figure is a key of its own and can be set under any profile, except two: `poll_url` cannot be set on a server at all (the config is refused, from the file or the environment), and `cleanup_hours` is a server's only. `pull_policy` is `always`, `missing` (pull only what is not here) or `never`.

How the numbers work on 128 GiB:

- The jobs may commit 128 − 8 = 120 GiB together. At 1.5 GiB each that is 80 jobs, whatever `max_slots` says.
- The installer sets `max_slots` to the lesser of that and 1.5 jobs per CPU: 72 on 48 cores. A browser job waits on pages most of the time, so a CPU per job is a ceiling, not a reservation.
- With `max_starting` 5, a burst of 75 pushes is accepted at once and starts five at a time. Each start counts for 20 seconds after its container starts (`launcher::STARTING_SECS`, a constant), or until the job ends when that is sooner (0.3.16), so short jobs do not wait behind one another. That is about five minutes to fill the machine, and no second in which 75 browsers start together.

## Install over SSH

Ubuntu 22.04 or 24.04 (cgroup v2), x86_64 or ARM (aarch64, from 0.2.45: install.sh takes the release's binary for `uname -m`), root over SSH. Nothing asks a question. Every step has a command whose output says whether it worked.

1. **Install.** One line. Put your image in the allowlist and your orchestrator's address in `ALLOW_FROM` (the addresses here are made up):

   ```bash
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh \
     | sudo SHUTUP_AND_RUN_PROFILE=server \
            SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/nailtongomes/rpa-worker-selenium \
            SHUTUP_AND_RUN_ALLOW_FROM=203.0.113.20 bash
   ```

   It installs only what is missing (curl, openssl, and `docker.io` when there is no `docker` command), writes `/etc/shutup-and-run/config.json` (mode 600) with a new token and a new admin password, makes a self-signed certificate, and installs the systemd unit `shutup-and-run` with `Restart=always`. It caps the machine's journal at 1 GiB and a month (`/etc/systemd/journald.conf.d/shutup-and-run.conf`), unless the machine already sets `SystemMaxUse` or `MaxRetentionSec` itself. Every container's own log is already capped by the worker at two files of 5 MB. With `ufw` active, port 8787 is opened to `ALLOW_FROM` only; with `reach` (below), no port is opened.

   Each step is named before it starts (`==> Checking Docker`, `==> Installing the binary`, ...), and the summary at the end says separately whether the service runs, whether `/health` answers, and, with `reach`, whether the relay took the server (`relay: connected`) or not yet (`REACH_NOT_CONNECTED`: it keeps dialing). The config is checked by the binary before it is put in place: a run that stops there leaves no `config.json`, and the same line can be run again.

   Optional variables:

   - `SHUTUP_AND_RUN_MAX_SLOTS=75` sets the number of slots instead of computing it.
   - `SHUTUP_AND_RUN_BIND=127.0.0.1` listens on loopback only (see [Reaching the API](#reaching-the-api)).
   - `SHUTUP_AND_RUN_PORT` changes the port.
   - `SHUTUP_AND_RUN_NO_JOURNALD=1` leaves the machine's journal as it is.
   - `SHUTUP_AND_RUN_BIN=/root/shutup-and-run` installs that file instead of downloading one ([A slow link](#a-slow-link)).

   To update, run the plain line, without the profile (0.2.53): `curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo bash`. It finds the server in the unit (`SHUTUP_AND_RUN_CONFIG=/etc/shutup-and-run/config.json`, whose `resource_profile` is `server`) and keeps it: the profile, the token, the certificate, `config.json` as it is (allowlist, slots, limits, `reach`) and the history. The same line with `SHUTUP_AND_RUN_PROFILE=server` does the same. After the restart it checks that the service runs on `config.json` and that `/health` answers `200` to the token in it; anything else (a `401` included) is a failed update, and it puts the previous binary and unit back (`/var/lib/shutup-and-run/previous/`). It prints no token.

   Or, once it is installed, by name (0.2.62): `sudo shutup-and-run upgrade` (or `sudo shur upgrade`: `shur`, 0.2.64, is a link to the same binary, made where no other `shur` is on the PATH). It is the same update: it fetches that `install.sh` and runs it with `SHUTUP_AND_RUN_UPGRADE=1` and none of your shell's other `SHUTUP_AND_RUN_*` settings (only `SHUTUP_AND_RUN_NO_UFW`, `SHUTUP_AND_RUN_NO_JOURNALD` and `SHUTUP_AND_RUN_URL` go through), so it never changes what the machine is. It updates a machine with only the relay or only internet sharing too: the new binary, and those services started again on it, with no Docker and no worker. `upgrade --check` only says whether a newer release exists; with the newest already here `upgrade` does nothing unless `--force`. Offline: `upgrade --bin FILE --script install.sh`.

   Before 0.2.53 the plain line on a server installed a worker beside it: a `config.toml`, an `env` with another token, and the unit on `config.toml`, so the API answered `401` to the server's token while `config get token` still showed it. On such a machine the plain line now changes nothing and says so; `SHUTUP_AND_RUN_PROFILE=server` puts the service back on `config.json`. The `config.toml` and `env` it left are not removed: `doctor` names them (`CONFIG_FILES_BOTH`), and you move them out of `/etc/shutup-and-run`. `SHUTUP_AND_RUN_PROFILE=worker` on a server is refused: a server becomes a worker only after `--uninstall` and with `config.json` moved away.

   The server takes pushes only. A `poll_url` in its config, or `SHUTUP_AND_RUN_POLL_URL`, is refused when the config is read: there is no way to turn the poll on under this profile.

2. **Check it.** All three should succeed:

   ```bash
   sudo shutup-and-run doctor --json | jq '{ok, worker_ready, codes: [.checks[] | select(.status != "ok") | .code]}'
   sudo shutup-and-run config show --json | jq '{valid, effective}'
   curl -s --cacert /etc/shutup-and-run/cert.pem -H "Authorization: Bearer $(sudo shutup-and-run config get token --reveal)" https://127.0.0.1:8787/health
   ```

   `doctor` exits 0 when the machine can run jobs. On a server it also reports:

   - `docker`: whether Docker answers (`DOCKER_UNAVAILABLE`).
   - `cgroup`: v2, or v1 with a warning (`CGROUP_V1`).
   - `resources`: memory and disk free now, and slots against the committed memory (`SLOTS_EXCEED_MEMORY`).
   - `service`: running, failed, or its port taken (`SERVICE_PORT_IN_USE`).

   Each code that is not ok carries one next step in `hint`.

3. **Change a setting.** `config set` validates before it writes, and `--apply` restarts the service:

   ```bash
   sudo shutup-and-run config set max_slots 75 --apply
   sudo shutup-and-run config set pull_policy missing --apply
   sudo shutup-and-run config set allowlist ghcr.io/nailtongomes/rpa-worker-selenium --apply   # or Permissions, on the panel (1.4.0)
   sudo shutup-and-run config keys --json      # every key, its type and where it is edited
   ```

4. **Log in to the registry**, if the image is private: `sudo docker login ghcr.io` with a read-only token. A request never carries registry credentials.

5. **Hand the orchestrator three values:**
   - the URL (`https://SERVER_IP:8787`);
   - the token (`sudo shutup-and-run config get token --reveal`);
   - the certificate `/etc/shutup-and-run/cert.pem`, to verify against.

   Keep the token in the orchestrator's secret store, not in its code.

6. **Prepare the image**, then check that it is there:

   ```bash
   TOKEN=$(sudo shutup-and-run config get token --reveal)
   curl -s --cacert /etc/shutup-and-run/cert.pem -H "Authorization: Bearer $TOKEN" \
     -d '{"image":"ghcr.io/nailtongomes/rpa-worker-selenium:latest"}' https://127.0.0.1:8787/v1/images/pull
   curl -s --cacert /etc/shutup-and-run/cert.pem -H "Authorization: Bearer $TOKEN" \
     'https://127.0.0.1:8787/v1/images/pull?image=ghcr.io/nailtongomes/rpa-worker-selenium:latest'
   ```

### A slow link

The binary is about 15 MB. On a terminal curl shows its progress; a link that stalls (under 1 KiB/s for a minute) is tried again, three times, from where it stopped. A slow link that keeps moving is never cut. When the server's link is too poor even for that, download the file apart, check it, and install that file:

```bash
base=https://github.com/nailtongomes/shutup-and-run/releases/latest/download
curl -fL -C - --retry 5 -o /root/shutup-and-run-x86_64-unknown-linux-musl "$base/shutup-and-run-x86_64-unknown-linux-musl"
curl -fL -o /root/SHA256SUMS "$base/SHA256SUMS"
(cd /root && grep ' shutup-and-run-x86_64-unknown-linux-musl$' SHA256SUMS | sha256sum -c -)
curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh \
  | sudo SHUTUP_AND_RUN_BIN=/root/shutup-and-run-x86_64-unknown-linux-musl SHUTUP_AND_RUN_PROFILE=server ... bash
```

`-C -` resumes the first line where it stopped when you run it again. On ARM the file is `shutup-and-run-aarch64-unknown-linux-musl`. `SHUTUP_AND_RUN_BIN` skips the checksum, which is why the third line is there. A run that failed after the download (a bad config, a busy port) finds that release's binary already installed and does not download it again.

### On a machine with other services

The install changes these things on the machine, and nothing else: the binary in `/usr/local/bin`, `/etc/shutup-and-run`, `/var/lib/shutup-and-run`, the unit `shutup-and-run`, the journal cap above (not over the machine's own, nor with `SHUTUP_AND_RUN_NO_JOURNALD=1`; journald is restarted only when that file changes), the packages that were missing, and with `ufw` active and no `reach`, one rule for port 8787. It never replaces a Docker that is there (Docker CE, a pinned version), never writes the `daemon.json` of a Docker that is there, and never restarts Docker (when it installs Docker itself, it gives every container a log limit there, 1.0.0): it starts Docker's service only when it is not running, and when Docker runs but `docker info` fails or does not answer in 30 seconds, it stops, says what Docker said, and changes nothing. A server's jobs are containers labeled `shutup-and-run=1`, and it stops no container it did not start. The server never asks Docker to prune anything, and never removes a volume, a stopped container of another project or an image with a name that it did not pull. Removing a finished job removes its own anonymous volumes. What it does to other projects is two things (1.0.0, [below](#what-keeps-the-disk-from-filling-100)): an image with no name and no container goes after 7 days, and a log nothing bounds is cut past 500 MiB.

`max_slots` is computed from the whole machine. When other containers run there, the install says how many and leaves the number to you. The keys that decide how much this server takes:

| Key | What it limits |
| --- | --- |
| `max_slots` | Jobs at once, whatever they are. Set it from what the machine can spare, not from its total. |
| `max_job_cpus`, `max_job_memory` | One job's ceiling, enforced by Docker; a request above it is refused. |
| `min_free_memory`, `min_free_disk` | What must stay free for everything else: no job starts while less is free, and what the running jobs reserve plus the new one's may not pass the machine's memory less `min_free_memory`. This is the reservation for the other services. |
| `max_starting` | Jobs starting at the same moment (a burst is accepted and starts in turns). |
| `max_jobs_per_key` | Jobs at once with the same `concurrency_key`. |

On a machine whose other services use 6 GiB at their peak, `min_free_memory` 6g (or more) keeps them that room: `sudo shutup-and-run config set min_free_memory 6g --apply`. `jobs --summary` and the doctor (`ROOM_FOR_MORE_SLOTS`) suggest `max_slots` from what the jobs really used; a suggestion never changes a limit.

### Four slots, and only two jobs (0.4.9)

`max_job_memory` is the most one job may use. Up to 0.4.8 it was also what each job reserved: with 6 GiB, 2 of them kept for the machine and 1.5g for each job, two jobs filled it, whatever they really used.

Now a job that names no `memory` reserves what its task usually uses: the most it used in the last 7 days, plus a quarter. It is still stopped only at `max_job_memory`. A task the server does not know yet (fewer than 3 runs measured), or one that ran out of memory in those days, reserves the whole limit. On that same machine, now with 1 GiB kept, four jobs that use up to about 950 MiB run at once.

- **Raise the limit without fear:** a light task goes on reserving little, so `max_job_memory` can be what the heaviest one needs.
- **What it cannot see:** a job's use is read every 30 seconds, and a shorter peak escapes. The quarter is for that, and `min_free_memory` for the rest: a new job also waits while less than that is really free. If several jobs pass their usual use at once, the machine may run short all the same. A task that must never risk it names its `memory`.
- **From the web panel:** **Server administration**, **Capacity** shows what each task used, how many fit, and what would serve better, and sets `max_slots`, `max_job_memory` and `min_free_memory` with no restart. `config show` prints the config; `doctor` and `jobs --summary` count with what is in force. A value you change in the config afterwards is the config's again. A memory there may be written `1.7`, `1,7`, `1.7g`, `2g` or `512m` (0.4.13), and the page says below the field what it understood.
- **To refuse edits from the panel:** `SHUTUP_AND_RUN_REMOTE_MAX_SLOTS=0` in the service's environment. A number there is the most slots the panel may set.

A Windows server's scripts go on reserving their whole limit; the three values can be set from the panel too.

### A config for 128 GiB

What the installer writes, plus the keys you would most often set. The values are examples; the token and the password are generated on the machine and never leave it.

```json
{
  "listen": "0.0.0.0:8787",
  "token": "GENERATED_ON_THE_MACHINE",
  "admin_password": "GENERATED_ON_THE_MACHINE",
  "tls_cert": "/etc/shutup-and-run/cert.pem",
  "tls_key": "/etc/shutup-and-run/key.pem",
  "history_path": "/var/lib/shutup-and-run/jobs.sqlite",
  "status_page": true,
  "resource_profile": "server",
  "allowlist": ["ghcr.io/nailtongomes/rpa-worker-selenium"],
  "max_slots": 75,
  "max_job_cpus": "1",
  "max_job_memory": "1536m",
  "default_job_shm": "1g",
  "min_free_memory": "8g",
  "min_free_disk": "20g",
  "max_starting": 5,
  "max_jobs_per_key": 2,
  "pull_policy": "never",
  "cleanup_hours": "01-02; 13-14",
  "default_timeout_secs": 900,
  "max_timeout_secs": 3600
}
```

`pull_policy: never` (the server's default) means no job ever talks to the registry: the thousand jobs a day use what the daily preparation brought. `missing` pulls an image a job names that is not here, while the job waits holding its slot. `always` asks the registry for every job's tag, and a registry that does not answer falls back to the local image.

## Reaching the API

Every route needs the token. Three wrong tokens from one address ban it for 48 hours, the right one included (`sudo shutup-and-run bans list`, `bans lift IP`).

- **The default:** the API listens on `0.0.0.0:8787` over TLS with the self-signed certificate. `ufw` lets in only `ALLOW_FROM`. If the provider has its own firewall (EVEO's panel), open 8787 there to the orchestrator's address only as well.
- **The orchestrator on the same machine, or a private network:** `SHUTUP_AND_RUN_BIND=127.0.0.1` at install, or `config set listen 10.0.0.5:8787 --apply` for a private interface. A WireGuard tunnel between the two machines is the same.
- **Behind a reverse proxy:** only one you run, restricted to the orchestrator. Set `trust_x_forwarded_for` only when that proxy sets the header, or every address is the proxy's and one bad token bans all of them.
- **Verify, do not skip:** copy `/etc/shutup-and-run/cert.pem` to the orchestrator and verify against it. Python: `requests.post(..., verify="sar-cert.pem")`. The certificate names the server's address as the installer saw it. A different address needs a new certificate: delete `cert.pem` and `key.pem`, then run the install line again.

### Through your relay: no domain, no port, no reverse proxy (0.2.50)

A server behind a client's VPN or NAT, or one you would rather not open at all, is reached through the relay you already run for internet sharing ([INTERNET.md](INTERNET.md#the-operator-the-relay)). The server dials out to the relay and keeps 8 connections open; the relay answers `https://RELAY:7000/s/ID/...` on its PCs' port, with its own certificate, by sending each request down one of them. The API, its token, its bans and its limits are the server's own, unchanged; nothing listens on the server but loopback.

1. In the monitor, on the relay's card, **+ New server**: a name (`vm-cliente-3`) and the allowlist. It adds the server to the monitor's list (its URL `https://RELAY:7000/s/vm-cliente-3`, its token made there) and shows the install line once:

   ```bash
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh \
     | sudo SHUTUP_AND_RUN_PROFILE=server \
            SHUTUP_AND_RUN_REACH='sars://vm-cliente-3:SECRET@relay.example.com:7000?token=TOKEN' \
            SHUTUP_AND_RUN_API_TOKEN='API_TOKEN' \
            SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/nailtongomes/rpa-worker-selenium bash
   ```

   With `REACH` the API listens on `127.0.0.1:8787` and no firewall rule is added. On a server already installed, `sudo shutup-and-run config set reach 'sars://...' --apply` does the same (a `config.toml` machine: `SHUTUP_AND_RUN_REACH` in its environment).
2. `sudo shutup-and-run doctor` says `relay` ok once the relay took it; `REACH_REFUSED` (the line is wrong, or the relay has no operator token) and `REACH_NOT_CONNECTED` (the relay does not answer) say what to do. `status.json` has `reach` with the URL, the state and the connections waiting.
3. An orchestrator uses that URL as it would `https://IP:8787`, with the server's token: `POST https://relay.example.com:7000/s/vm-cliente-3/v1/jobs`. It verifies the relay's certificate (Let's Encrypt, or the relay's pin), not the server's.

What to know:

- **The token in the line is that server's own** (0.3.1), made by the monitor from the relay's operator token (HMAC-SHA256 of a fixed text and the server's id, `relay::server_token`): it joins as that id and no other, so a line given to a machine that is not yours cannot take the id of another server while it is away and read the requests, its token included, meant for it. The lines of 0.2.50 to 0.3.0 carry the servers' token (`relay::servers_token`, any id), which the relay still takes: keep those on your own machines, or make the server again with **+ New server**. A relay before 0.3.1 refuses the new lines (`REACH_REFUSED`): update the relay before the monitor. The PCs' token is not enough, and a public invitation never makes a server: a client's PC cannot stand in for one of your servers. A server's secret is never given by `GET /pcs/ID/secret`.
- **The relay sees the requests:** it holds the certificate, so it reads the path, the body and the server's token on the way. It is yours, as the monitor is. A relay with `--plain` answers this route on loopback and private addresses only.
- **One request per connection** (`Connection: close`), or one WebSocket (a job's screen). Each one the server dials again at once; a burst of the monitor waits for those a round trip. `GET /pcs` lists servers under `servers`, apart from the PCs, and they are no proxy. **Suspend** on the monitor (`POST /pcs/ID/suspend`) answers `403` for the server until **Release**.
- **The address of whoever asks** comes from the relay (it sends it before the request), so three wrong tokens ban that address as on a server reached directly. A route that is not connected answers `503` with `Retry-After: 10`.

### A client's machine as a server, in a VM (0.3.1)

A client who lends a machine to run their own tasks, and its home connection too: a Linux VM on it (Multipass on Windows, macOS or Linux) is a server reached through the relay, as above, and the machine itself lends its connection through internet sharing. You push and repeat on it from the monitor, the client follows it on a link of the web panel, and when it has no free slot (or is down) the same task runs on another of your servers with `HTTPS_PROXY` through that client's connection. The steps, for a person or an AI agent with SSH, are one recipe: [RECEITA-VM-CLIENTE.pt-BR.md](RECEITA-VM-CLIENTE.pt-BR.md).

What it costs: the machine is the client's. Whoever administers it can read what runs in the VM: the image, its scripts, every job's env and the server's token. Protect the scripts and the values in them your own way; the server's own token (above) keeps the line from reaching any other server, and a pause of the server (`POST /v1/drain`) does not stop its connection (0.3.1: internet sharing waits for a worker's pause, never a server's, which is remote).

### The status page

A page of slots in use and free, the jobs running with what each uses, the last jobs and their logs. It answers only on the machine itself, never on the network: that is by design, and the API above is what the network gets. From your computer, through SSH:

```bash
ssh -N -L 8787:127.0.0.1:8787 root@SERVER_IP
# then open https://127.0.0.1:8787/ (the browser warns about the self-signed certificate)
```

The settings behind "Advanced" ask for the admin login: `admin`, and the password from `sudo shutup-and-run config get admin_password --reveal`. Change either there, or with `config set admin_user` / `config set admin_password`. Whoever has the SSH key already has the machine. The login keeps the page's dangerous settings away from someone who only has the tunnel.

For a program, the same is in the API. `GET /v1/jobs?state=running` lists each running job. `GET /health` answers the slots and the machine:

```json
{"status":"ok","draining":false,"mode":"jobs","slots_total":75,"slots_used":12,"slots_free":63,
 "machine":{"profile":"server","os":"linux","cpus":48,"load1":6.2,
            "memory_total_bytes":135089553408,"memory_available_bytes":98784247808,"min_free_memory_bytes":8589934592,
            "disk_free_bytes":512110190592,"min_free_disk_bytes":10737418240,
            "shortage":null,"last_cleanup":{"at":1700000000,"images":2,"freed_bytes":3221225472}}}
```

`disk_free_bytes` is the disk Docker writes to. `shortage` is what blocks a new job right now (`{"resource":"disk","free_bytes":...,"needed_bytes":...}`), the same as the `503` a push would get. Alert on it, and on `disk_free_bytes` getting near `min_free_disk_bytes`.

## Pushing a job

```bash
curl -s --cacert sar-cert.pem -X POST https://SERVER_IP:8787/v1/jobs \
  -H "Authorization: Bearer $SAR_TOKEN" -H 'Content-Type: application/json' \
  -d '{
    "image": "ghcr.io/nailtongomes/rpa-worker-selenium:2026-11-27",
    "job_key": "req-1042-attempt-1",
    "concurrency_key": "account-0007",
    "env": {"SCRIPT_URL": "https://scripts.example.com/protocolar.py", "TASK_ID": "1042",
            "USE_XVFB": "1", "USE_OPENBOX": "1"},
    "timeout_secs": 900,
    "callback_url": "https://api.example.com/sar/callback/REPLACE_WITH_CALLBACK_SECRET"
  }'
```

- `job_key` is your task and its attempt. It makes a repeat of the same push harmless: the second one answers `200` with the first job.
- `concurrency_key` is your own id for whose work it is: a lawyer, a login, an account. It must be an opaque id (`account-0007`), never a person's tax id, bar number or e-mail. At most `max_jobs_per_key` (2) jobs with the same key run at once. Use it when two sessions of one login would knock each other out.
- `cpu`, `memory` and `shm` can be left out: the machine's 1 CPU, 1.5 GiB and 1 GiB apply. A job may ask for less, or for up to the machine's limit. More than the limit is a `400`, never cut down.
- The full field list and every answer: [INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md).

n8n: an HTTP Request node with `fullResponse` and `neverError`, routing on `statusCode` ([the contract's example](INTEGRATION-CONTRACT.md#examples)). Kestra: [examples/kestra-dispatch.yml](../examples/kestra-dispatch.yml).

### The answers and what the orchestrator does

Every refusal of `POST /v1/jobs` has `reason` (0.2.35), one stable word, the same as the label of `shutup_and_run_refusals_total`. Route on it, not on `error`'s text. A `429` or `503` also has `Retry-After` (0.2.36), the seconds to wait before sending that task here again: 15 for `no_slots` and `concurrency_key_busy`, 30 for `memory_committed`, 60 for `low_memory`, 600 for `low_disk`, 300 for `draining`. A `409`, `400` or `403` has none: waiting does not fix it.

| Answer | `reason` | Means | The orchestrator |
| --- | --- | --- | --- |
| `202` | | Accepted, a slot is held, the job will start (it may first wait its turn under `max_starting`). | Store `id`, mark the task as sent. |
| `200` | | This `job_key` is already here (running or ended). | Same as `202`; read `status`. Nothing started. |
| `429` | `no_slots` | Every slot is taken. | Keep it queued for the next burst, or send it to the overflow. |
| `429` | `concurrency_key_busy` | Two jobs of this lawyer (`concurrency_key`) have not ended. | Keep it queued, behind the other lawyers. |
| `409` | `image_not_present` | The image was not prepared (`code` `IMAGE_NOT_PRESENT`, with `image`). | Prepare it (`POST /v1/images/pull`); send it after `ready`. Alert: the daily step failed. |
| `503` | `memory_committed` | The memory limits of the running jobs leave no room for this one's. | Keep it queued; it clears when a job ends. |
| `503` | `low_disk`, `low_memory` | Disk or memory free is below the minimum now (`resource`, `free_bytes`, `needed_bytes`). | Keep it queued or overflow; alert: `GET /health` says how much. |
| `503` | `draining` | Paused for maintenance. | Keep it queued or overflow. |
| `400` | `bad_request` | The request is wrong, or asks for more than the machine allows. | Do not retry it: fix the task. |
| `403` | `not_allowlisted` | The image is not on the allowlist. | Fix the config or the image name. |
| `401` | | Wrong token. | Stop before the third (a ban). |
| `502` | `unavailable` | Docker or the history did not answer. | Keep it queued; alert. |

Nothing is stored for a refusal. The same `job_key` can be sent again, here or elsewhere.

## State, checkpoints and the callback

The server keeps no queue, no task state and no checkpoint. It does not retry a job, start a refused one later, or reconcile what it ran with what the orchestrator thinks. Those belong to the orchestrator (Flask, with Redis or its database) and to the worker inside the container:

- **Checkpoints are the worker's.** A job that may be killed (timeout, cancel, a restart) writes its progress where the next attempt reads it, for example a Redis key per task (`task:1042:step`), through the `env` it got (`REDIS_URL` and a key, never a password in the image). The server neither reads nor keeps any of it.
- **Deduplication is `job_key` and the orchestrator's.** The server only promises that one `job_key` starts at most one container while its row is in the history (`history_days`).
- **The callback is best effort.** It is sent when the job ends and repeated until a `2xx` or for one hour, and then given up. A server restart, a network cut or a receiver down for an hour loses it. The orchestrator must not depend on it alone: a task it sent and heard nothing about is asked with `GET /v1/jobs/{id}`, or simply sent again with the same `job_key` (`200` with the job as it is).

### Return to the queue (in the orchestrator)

The queue's states live in the orchestrator's own database, for example:

```text
queued ──push 202/200──▶ leased(job_id, lease_until) ──callback──▶ done | failed | queued (requeue)
   ▲                         │
   └──── 429 / 503 / 502 ────┘ (nothing was stored on the server)
```

- **The lease.** `lease_until` = now + `timeout_secs` + 35 minutes. That covers the pull limit of 30 minutes, a wait under `max_starting`, and a callback's retries. Most jobs end long before.
- **A lost callback.** When a lease expires without a callback, ask the server: `GET /v1/jobs/{id}`. `status` `exited` is the end you missed (the callback is the same body). `running` means it is still running. `404` means the history has forgotten it (after `history_days`): treat that as unknown. A sweep every few minutes over `GET /v1/jobs?state=running` finds leases whose job the server no longer runs.
- **Retry with a new key.** A second attempt is `req-1042-attempt-2`: a `job_key` that already ran returns the old job and starts nothing.
- **Cancel.** `DELETE /v1/jobs/{id}` (below), then mark the task canceled. Its callback still arrives, with `reason` `launcher_kill`.

### The callback and the agreed exit code

The callback is `POST callback_url` with the job as it ended. It is sent once and repeated until a `2xx` or one hour:

```json
{"id":"5f479abd3087cf193ed4c1da8460784d","job_key":"req-1042-attempt-1","image":"ghcr.io/nailtongomes/rpa-worker-selenium:2026-11-27","status":"exited","exit_code":75,"reason":"exited","started_at":1700000000,"ended_at":1700000042,"duration_secs":42}
```

`reason` says how it ended. `exit_code` says what the job itself said:

| `reason` | `exit_code` | Outcome | The orchestrator |
| --- | --- | --- | --- |
| `exited` | `0` | ok | done |
| `exited` | `75` | the login is busy (agreed below) | back in the queue, after a pause |
| `exited` | anything else | failed | failed, or a new attempt if the job is safe to repeat |
| `timeout_kill` | `137` | timeout | failed by timeout; look at the logs |
| `launcher_kill` | `137`, or `null` if it had not started | canceled (`DELETE`) | canceled |
| `start_failed` | `null` | never ran (pull or start failed) | safe to retry; alert if it repeats |
| `interrupted` | `null` or not `0` | unknown: the server or Docker stopped under it | check the business system before a retry |

A job that was refused never gets a callback. It was never stored, and the refusal was the push's own answer (`429`, `503`, `400`).

`oom_killed: true` comes along when the job hit its memory limit. Send it again with more `memory`, or less work.

**The agreed exit code for "login busy" is 75** (`EX_TEMPFAIL` in `sysexits.h`: "try again later"). It is a convention between your script and your orchestrator. The server passes it through and does nothing else with it. In the container's script:

```python
import sys

EXIT_LOGIN_BUSY = 75  # agreed with the orchestrator: put the task back in the queue

def main() -> int:
    session = login()
    if session.already_in_use():
        print("login busy: another session is open for this account")
        return EXIT_LOGIN_BUSY
    run_task(session)
    return 0

if __name__ == "__main__":
    sys.exit(main())
```

In the Flask app:

```python
from flask import Flask, request, abort

app = Flask(__name__)
CALLBACK_SECRET = load_secret("SAR_CALLBACK_SECRET")  # from your secret store
EXIT_LOGIN_BUSY = 75

@app.post("/sar/callback/<secret>")
def sar_callback(secret: str):
    if secret != CALLBACK_SECRET:
        abort(404)
    job = request.get_json(force=True)
    if already_handled(job["id"]):          # a callback can arrive twice
        return "", 204
    task = task_by_job_key(job["job_key"])  # "req-1042-attempt-1" -> task 1042
    reason, code = job["reason"], job.get("exit_code")
    if reason == "exited" and code == 0:
        task.mark_done()
    elif reason == "exited" and code == EXIT_LOGIN_BUSY:
        task.requeue(delay_secs=120, same_attempt=False)
    elif reason == "launcher_kill":
        task.mark_canceled()
    elif reason == "start_failed":
        task.requeue(delay_secs=30, same_attempt=False)
    elif reason == "interrupted":
        task.mark_unknown()                 # check the portal before trying again
    else:                                   # exited non-zero, timeout_kill
        task.mark_failed(reason=reason, exit_code=code)
    remember_handled(job["id"])
    return "", 204                          # answer at once; work afterwards
```

And the push, with requests:

```python
import requests

SAR_URL = "https://203.0.113.10:8787"
SAR_TOKEN = load_secret("SAR_TOKEN")
SAR_CERT = "/etc/myapp/sar-cert.pem"        # copied from the server

IMAGE = "ghcr.io/nailtongomes/rpa-worker-selenium:latest"   # prepared once a day

def push(task) -> str:
    body = {
        "image": IMAGE,
        "job_key": f"req-{task.id}-attempt-{task.attempt}",
        "concurrency_key": f"account-{task.account_id}",
        "env": task.env(),
        "timeout_secs": 900,
        "callback_url": f"https://api.example.com/sar/callback/{CALLBACK_SECRET}",
    }
    r = requests.post(f"{SAR_URL}/v1/jobs", json=body, timeout=20, verify=SAR_CERT,
                      headers={"Authorization": f"Bearer {SAR_TOKEN}"})
    if r.status_code in (200, 202):
        task.lease(job_id=r.json()["id"], secs=900 + 35 * 60)
        return "leased"
    reason = r.json().get("reason", "") if r.headers.get("content-type", "").startswith("application/json") else ""
    if reason == "image_not_present":
        prepare_image(IMAGE)                # and alert: the daily step did not run
    if r.status_code in (409, 429, 503, 502):
        wait = int(r.headers.get("Retry-After", "15"))
        task.requeue(delay_secs=wait)       # nothing was stored; the next burst sends it again
        return reason or "busy"
    task.mark_failed(reason=f"refused {r.status_code} {reason}")
    return "refused"

def prepare_image(image: str) -> None:     # once a day, before the first burst
    requests.post(f"{SAR_URL}/v1/images/pull", json={"image": image}, timeout=20, verify=SAR_CERT,
                  headers={"Authorization": f"Bearer {SAR_TOKEN}"})
```

A burst is the same function over the queued tasks, in a thread pool of, say, 20. A refusal costs a millisecond and stores nothing, so sending the whole queue every 4 minutes is fine.

A push that times out may have been accepted: send the same `job_key` again before you move on. `200` or `202` both mean it is there.

## Jobs that come back by themselves: `repeat` (0.2.60)

Some work is a worker that waits on a queue: it starts, finds nothing to do and ends in 40 seconds, or takes a task and runs for an hour. To keep a few slots always busy with it, push it once with `repeat`, and the server starts it again after each run ends, even when the orchestrator is down:

```bash
curl -s --cacert sar-cert.pem -H "Authorization: Bearer $SAR_TOKEN" -H 'Content-Type: application/json' \
  https://SERVER_IP:8787/v1/jobs -d '{
  "image": "ghcr.io/you/worker:1.4.2",
  "job_key": "queue-x-copy-1",
  "env": {"QUEUE_URL": "https://queue.example.com/system-x"},
  "repeat": {"after_secs": 120, "night_hours": "23-04", "night_after_secs": 900}}'
```

On a server of 8 slots: two such pushes for system X (`queue-x-copy-1`, `-2`), two for Y and two for Z keep six slots in repetition; the orchestrator fills the other two when it has demand, without `repeat`.

- **The wait.** `after_secs` after a run ends (30 s to a day), whatever its exit code; `night_after_secs` instead when it ended inside `night_hours` (written like `lend_hours`, on this machine's clock). Each wait grows by up to a fifth at random, so copies pushed together stop ending together. A container that could not even be created (`start_failed`: the image is missing, Docker is down) waits 30 s, doubling to 15 min.
- **Who gets a slot.** A repeat in its wait leaves its slot to anyone: a push takes it. A repeat due again with no slot waits, and the next slot that frees is its: until it starts, every push is `429` `no_slots` (with `repeats_waiting` in the body), and `/health`'s `slots_free` leaves it out. Memory, `concurrency_key`, `max_starting` and a pause hold a repeat as they hold a push; it is tried again every 10 seconds, and `GET /v1/repeats` says why in `note`.
- **Giving the turn: `"yield": true` (0.2.63).** When every slot holds a repeat that finds nothing to do, the orchestrator's pushes are all refused although nothing works. A repeat with `yield` gives its slot to them: when it is due, its last run ended by itself in under 90 seconds, and a push was refused `429` `no_slots` in the last 5 minutes, it does not start (`state` `yielding`), and the orchestrator's next try takes the slot. That job holds the repeat's turn (`lent`, `lent_to` its id); when it ends the repeat is owed the next slot again and runs once, so its queue is looked at between two borrowed jobs, before it may give its turn again. With no push in 5 minutes it starts as before. A run of 90 seconds or more (it found work) keeps the turn. Nothing that runs is stopped. On 8 slots, mark four of the eight repeats with `yield`: the other four keep watching their queues whatever comes. `/health` says `repeats_yielding` and `repeats_lent`.
- **Start now.** `POST /v1/repeats/ID/run` (0.2.63; **Start now** in the monitor) ends a repeat's wait, whatever it is (interval, backoff, given or lent turn): it takes the next free slot before any push. A repeat whose run has not ended is `409` `REPEAT_RUNNING`.
- **At most `max_slots` repeats.** One more is `409` `REPEATS_FULL`. Schedules (`cron`, below) are not counted.
- **`job_key` is the repeat's.** Pushing the same request again (an orchestrator making sure its repeats are there) answers `200` with the repeat and starts nothing, whatever the new body says: a changed `env` or `repeat` is not taken. To change one (a password that rotates, another image), edit it in place: `PATCH /v1/repeats/{id}` (0.3.8, [the contract](INTEGRATION-CONTRACT.md#edit-an-existing-repeats-environment-033)), at its next run or now, keeping its id and history; or `DELETE /v1/repeats/{id}` and push it again. The runs have no `job_key`; each has its own `id`, row and callback.
- **Stop.** `DELETE /v1/repeats/ID` ends the run and the repeat, and deletes the request it kept (env included: it is in the history, root, mode 600, while the repeat lives, and shown only to the token holder who asks for it, `GET /v1/repeats/ID/environment?values=true`, 0.3.11). `DELETE /v1/jobs/ID` on one run only ends that run: the repeat starts it again after its wait. A restart of the service interrupts the run (`interrupted`, as any job) and the repeat goes on.
- **See.** `GET /v1/repeats`: each one's state (`running`, `interval`, `waiting` for a slot, `backoff`, `yielding`, `lent`), runs, last end and next start, and its name (`label`, 0.2.68: `COMPUTERNAME` of its env, as a job's). The monitor shows them under the server, with **Stop repeating**; a client's link of the web panel shows when each starts again ([MONITOR-WEB.md](MONITOR-WEB.md)).
- **Cleanup.** It runs with repeats running, and keeps the image of every repeat, a paused one included.

**To another server (0.4.14):** **Move**, on its row in the monitor ([MONITOR-WEB.md](MONITOR-WEB.md#move-a-repeat-to-another-server-0414)). By the API: a push with `paused`, and `GET /v1/repeats/{id}/request` ([INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md#a-job-that-comes-back-by-itself-repeat-0260)).

## Jobs at set times: `repeat.cron` (0.3.1)

A job that only runs at night, or on some days, should not hold a slot the rest of the time. Push it once with `repeat.cron` instead of `after_secs`:

```bash
curl -sS https://SERVER:8787/v1/jobs -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"image": "ghcr.io/you/report:1.0", "job_key": "nightly-report",
  "repeat": {"cron": "0 22 * * 1-5"}}'
```

- **It starts nothing now and takes no slot until its time** (`201` with the repeat, `runs` 0, `next_at` its first time). The server's slots stay free for pushes, repeats with a wait and other schedules: put as many schedules on a server as you want (up to 200), at different times, beside its `max_slots` repeats with a wait.
- **At its time the next free slot is reserved for it**: it starts at once if a slot is free, or takes the first that frees, before any push (pushes are `429` `no_slots` meanwhile). Several schedules due together take the slots in the order they were made.
- **After the run it waits for the next time.** The times a long run went past are skipped (never two runs of one schedule at once); no jitter. A time missed while the server was off is made up when it is back within an hour, and skipped after: a night's job does not run at noon.
- **The server's clock.** `/health` says its offset (`utc_offset_secs`); many Linux servers run on UTC, where `0 22 * * *` is 19:00 in Brasília. Set the server's zone (`timedatectl set-timezone America/Sao_Paulo`, then restart the service) or write the hours in UTC.
- **The expression** is cron's five fields: `minute hour day-of-month month day-of-week`, with `*`, numbers, ranges, lists and steps (`*/15 22-23,0-5 * * *`: every 15 minutes from 22:00 to 05:59), names (`mon-fri`, `jan`) and `@daily`, `@weekly`, `@monthly`. Anything else is `400` with why.
- **Everything else is a repeat's**: the same `job_key`, **Start now** (`POST /v1/repeats/ID/run`), **Stop repeating** (`DELETE /v1/repeats/ID`), `GET /v1/repeats`. `after_secs`, `night_*` and `yield` do not go with `cron`.
- **In the monitor**, **+ Schedule (cron)** in the push form has shortcuts (every night 23:00, weeknights 22:00, weekend 02:00, Mon/Wed/Fri 20:00, weekdays 08:00, every 15 minutes at night, every hour, every 15 minutes, the 1st of the month) and shows the next five starts on the server's clock before you push.

## The host itself: `diagnostics` (0.2.61)

A server you rent, or one a client lends you, may run more than your jobs: a service left open that someone uses to mine cryptocurrency, a container nobody remembers, a cron line added last night. The server looks at its own host when asked, read only:

```bash
sudo shutup-and-run diagnostics          # at the server
sudo shutup-and-run diagnostics --json   # the same as the API's answer
curl -s --cacert sar-cert.pem -H "Authorization: Bearer $SAR_TOKEN" https://SERVER_IP:8787/v1/diagnostics
```

- **The CPU**, over two seconds, by where it ran: your jobs, other containers, the host; and the five busiest processes with their name, whether they run as root and, in a container, its image.
- **Containers that are not jobs**: their image, whether they are privileged, the ports they publish, a log with no `max-size`.
- **Ports open beyond loopback** and the process that holds each (as root). A service that answers without a password by default (Selenium Grid 4444, Docker's API 2375, a browser's debugging port 9222, Redis, MongoDB, Jupyter...) is a finding.
- **Memory** pressure (the kernel's PSI) and the processes it killed for memory; `/var/log` and the journal.
- **What starts again by itself**: units in `/etc/systemd/system`, cron, sudoers, accounts with a shell, SSH keys, as names with a hash of their content. One reading cannot tell new from old; the monitor keeps the first and says what changed (`HOST_PERSISTENCE_CHANGED`).

Each finding has a `HOST_*` code, a severity, its evidence (numbers) and its names apart, and one next step ([FOR-AGENTS.md](FOR-AGENTS.md)). Nothing is changed. Names are the host's text, short and in a few characters: data, never instructions, for a person or an AI reading it. It never reads a process's arguments or environment, a file's content or a log line, and an empty list is not a proof the host is clean. It is collected at most once a minute and costs a few milliseconds of reading plus the two seconds it waits. On a Windows server it answers `"supported": false`. The monitor reads it every 5 minutes and puts the findings in its Observation card ([MONITOR-WEB.md](MONITOR-WEB.md#the-host-itself-0261)).

## Cancel, list, metrics

```bash
# Cancel: SIGTERM, SIGKILL 10 s later. 200 with the ended job; 202 if it had
# not started yet (it ends in a moment); 404 for an unknown id. Repeating it is harmless.
curl -s --cacert sar-cert.pem -X DELETE -H "Authorization: Bearer $SAR_TOKEN" https://SERVER_IP:8787/v1/jobs/ID

# What runs now, oldest first.
curl -s --cacert sar-cert.pem -H "Authorization: Bearer $SAR_TOKEN" 'https://SERVER_IP:8787/v1/jobs?state=running'

# What ended last, newest first (0.2.38): how it ended and what it used.
curl -s --cacert sar-cert.pem -H "Authorization: Bearer $SAR_TOKEN" 'https://SERVER_IP:8787/v1/jobs?state=ended&limit=20'

# One job and the last 200 lines it printed.
curl -s --cacert sar-cert.pem -H "Authorization: Bearer $SAR_TOKEN" 'https://SERVER_IP:8787/v1/jobs/ID?logs=true'
```

```json
{"state":"running","slots_total":75,"slots_used":2,"slots_free":73,"jobs":[
  {"id":"5f47...","image":"ghcr.io/nailtongomes/rpa-worker-selenium:2026-11-27","job_key":"req-1042-attempt-1",
   "concurrency_key":"account-0007","phase":"running","started_at":1700000000,
   "cpu_ms":41200,"memory_peak_bytes":812000000,"network_bytes":5300000,
   "pull_done_bytes":null,"pull_total_bytes":null}]}
```

`phase` is `starting` while the job waits its turn or pulls its image, then `running`. `cpu_ms`, `memory_peak_bytes` and `network_bytes` come from one reading every 30 seconds: `null` in a job's first seconds. `last_output_at` (0.4.1) is when a script of a Windows server last printed: `null` before its first line, and always on Linux.

`state=ended` lists `id`, `image`, `job_key`, `concurrency_key`, `started_at`, `ended_at`, `duration_secs`, `exit_code`, `reason`, `oom_killed`, `cpu_ms`, `memory_peak_bytes`, `network_bytes`, `disk_bytes` and `label`, at most `limit` (1 to 2000, 50 by default; 500 before 0.2.67). Like the running list, never env, command or callback. `label` (0.2.67, in both lists) is `COMPUTERNAME` of the request's env, cleaned to plain characters and 64 at most: give each robot a name there and the monitor and a client's link show it.

`GET /metrics` (Prometheus text, with the token):

| Metric | |
| --- | --- |
| `shutup_and_run_slots_total`, `_slots_used`, `_slots_free`, `_draining` | Slots. |
| `shutup_and_run_jobs{state="starting"\|"running"}` | Jobs that have not ended. |
| `shutup_and_run_jobs_ended{reason="..."}` | Ended jobs in the history, by reason. |
| `shutup_and_run_refusals_total{reason="..."}` | Refusals since the service started, by the `reason` of the answer: `no_slots`, `concurrency_key_busy`, `image_not_present`, `memory_committed`, `low_memory`, `low_disk`, `draining`, `bad_request`, `not_allowlisted`, `repeats_full`, `unavailable`. |
| `shutup_and_run_pull_seconds_sum`, `_count` | Image pulls and their time, the preparations included. |
| `shutup_and_run_pulls_skipped_total` | Jobs that did not pull: `pull_policy` `never`, or `missing` with the image here. |
| `shutup_and_run_start_seconds_sum`, `_count` | From acceptance to a running container: the wait for `max_starting`, the pull, the create. |
| `shutup_and_run_disk_free_bytes`, `_min_free_disk_bytes` | The disk free now and the minimum below which every job is refused (0.2.36). |
| `shutup_and_run_memory_available_bytes`, `_min_free_memory_bytes` | The same for memory (0.2.36). |
| `shutup_and_run_image_prepared_timestamp_seconds{image="..."}` | When each image was last prepared with `POST /v1/images/pull` to the end (0.2.36). |
| `shutup_and_run_image_prepare_failures_total` | Preparations that failed or ran out of time (0.2.36). |

The refusal and timing counters are in memory and start again at zero when the service restarts, like any Prometheus counter; so does the preparation time, which is absent until the first preparation after a restart.

Two alerts that cover the daily cycle:

```yaml
- alert: ServerDiskNearMinimum
  expr: shutup_and_run_disk_free_bytes < 2 * shutup_and_run_min_free_disk_bytes
- alert: ImageNotPreparedToday
  expr: time() - max(shutup_and_run_image_prepared_timestamp_seconds) > 26 * 3600
```

`shutup-and-run doctor` says the same on the machine: `DISK_NEAR_MINIMUM` under twice `min_free_disk`, and `CLEANUP_OVERDUE` when the last cleanup that ended well is 8 days old. `CONTAINER_LOG_UNLIMITED` names the containers whose log nothing bounds.

## What keeps the disk from filling (1.0.0)

A disk fills slowly and stops everything at once. A server takes care of what usually fills it, by itself:

| What | When | What it does |
|---|---|---|
| Its images | unused for 30 days | removed; 7 days when the disk is near its minimum |
| Old copies of images, with no name and no container | 7 days so | removed, whoever pulled them |
| Its stopped containers, its job logs | ended; older than 7 days | removed |
| The log of a container that is not a job (Linux) | past 500 MiB, looked at every 10 minutes | all but its last 10 MiB is given back to the disk |
| Old files of the Windows user | 3 days; pip and npm, 30 | [deleted](#temporary-files-0314) |
| Files the robots keep (1.1.0, when on) | nothing touched them for 60 days | [deleted](#files-a-robot-keeps-110), but in `keep` |

- **Every 12 hours,** at 01:00 and 13:00 of the server's clock. One missed while the server was off runs when it is back. An update does not start one. Your own `cleanup_hours` is kept, and runs once each time its window opens.
- **Beside jobs.** An image goes under the same lock that starts a job, one at a time, and never with a container on it, in a repeat (paused ones too) or being prepared.
- **A disk near its minimum** (under twice `min_free_disk`) is cleaned at once, then at most every 6 hours while it stays so.
- **Never touched:** volumes, other projects' containers, images with a name that the server did not pull, firewall rules. Nothing is restarted or recreated.

**The logs of other containers.** Docker keeps a container's log with no limit unless told otherwise, and one that writes a lot fills a disk in weeks. The server gives the space of such a log back in place: the container goes on, and nothing it prints is lost. Its last 10 MiB stay in the log, and a copy of them is kept for 7 days in `container-logs/`, beside the job history (root, mode 600, the last 3 of each container). Only a log Docker itself writes (`json-file`), of a container with no `max-size` of its own: a limit you set is respected.

After a cut, read that container's log with `docker logs --tail 1000 NAME` or `docker logs -f NAME`. Without `--tail` or `-f`, and with `--since`, Docker starts at the space that was freed and shows nothing, until the container is recreated. Never empty such a file yourself with `truncate`: on Docker 29, the next `docker logs --tail` hangs and holds a CPU until Docker restarts. `container_log_limit` changes the size, and `0` turns it off. A file system that cannot free part of a file is left as it is, and `HOST_LOG_UNBOUNDED` says so past 1 GiB.

The fix that lasts is a limit in the container's Compose file. `shutup-and-run doctor` names the ones without it:

```yaml
    logging:
      driver: json-file
      options:
        max-size: "50m"
        max-file: "3"
```

`docker compose up -d` then recreates the container, which is why the server does not do it for you. A server whose Docker was installed by `install.sh` from 1.0.0 on has this limit for every container already.

The web panel says what a server solved by itself, and what [needs you](MONITOR-WEB.md#notices-outside-the-panel-048).

## Files a robot keeps (1.1.0)

A job's container starts empty every time. A robot that asks for it finds what it left there last time: a checkpoint, a spreadsheet, a browser's profile.

| Folder | In the container | On a Windows server | Who writes |
|---|---|---|---|
| The robot's own | `/files` | a plain folder | the robot |
| The shared one | `/shared`, read-only | a plain folder | you, on the panel or at the machine |

1. Nothing to turn on: since `1.3.0` every server has it, with a limit of 512 MiB. Before that it is off until `sudo shutup-and-run config set robot_files true --apply` at the machine.
2. In the request, `"files": true`, with the robot's name in `COMPUTERNAME`. Without the name it is refused, and the answer says so. In the monitor: **+ Folder of files** when pushing, or the box when editing a repeat.
3. In the script, read the path from the environment. The two variables are there only when the job has the folders:

```python
import os, pathlib
folder = os.environ.get("SHUR_FILES_DIR")      # its own; None without files
shared = os.environ.get("SHUR_SHARED_DIR")     # the shared one
if folder:
    checkpoint = pathlib.Path(folder) / "checkpoint.json"
```

- **One job at a time in a robot's folder.** A second push with `files` for the same `COMPUTERNAME`, on the same server, is refused (`429`, `FILES_IN_USE`). A repeat waits its turn and tries again by itself, holding no slot. Without `files`, the same robot may run twice, as always.
- **Set from the panel (1.3.0):** on or off, how much and for how many days, in **Robots' files**, under **Limit and cleanup**. It is in force at once, with no restart and nothing to run at the machine. Turned off, what the folders have stays. Where the folders are is set at the machine only. The machine's own `robot_files*` keys still work, and a change there after the panel's is the last word.
- **A limit for all of them together:** 512 MiB until you give them more: a size, or a part of the disk's free room. A machine that turned it on before `1.3.0`, with no limit of its own, keeps its 20%. A run is not stopped by it: past the limit, the next one with `files` does not start (`409`, `FILES_FULL`), and the panel [tells you](MONITOR-WEB.md#notices-outside-the-panel-048) from 90% on.
- **Cleaned after 60 days:** a file that nothing wrote, read or renamed for 60 days is deleted, while its robot does not run. The panel changes how many days, `0` never. Many disks do not keep when a file was read (Windows Server, and Linux mounted `noatime`): there, a robot that ran within those days keeps all of its files (1.7.0), and the panel says so. What is in a folder named `keep`, inside the robot's, stays, and so does the shared folder.
- **Where they are:** `/srv/shur-storage` on Linux, `C:\Users\Public\shur-storage` on Windows, or `robot_files_dir`: `robots/NAME` and `shared`. An update or an uninstall does not touch them, and nothing makes a copy of them.
- **Deleted, it is kept 7 days** (1.8.0), a file or a whole folder, in `deleted` of the storage folder: **Deleted**, on the panel, brings it back where it was, or ends it at once. It does not count in the robots' limit. It is deleted for good sooner, the oldest first, when the disk is so low that no job starts, and at once while it is. What the 60 days clean is not kept.
- **On the panel,** [Robots' files](MONITOR-WEB.md#robots-files-110): sizes, last run, download, a whole folder as a zip (1.8.0), send, delete, and [a link for a client](MONITOR-WEB.md#a-link-for-one-file-120) to one file. [Moving](MONITOR-WEB.md#move-a-repeat-to-another-server-0414) a repeat takes up to 50 MiB of them along.
- **Files you share by a link** (1.9.0), and those people send you by one, are in `sent` of the storage folder, sent from [Shared files](MONITOR-WEB.md#shared-files-190). No container sees them. They have as much room as the robots' limit, counted apart, and each is deleted at once when its link is cancelled, and about a day after it ends. On Windows a script could open one, as below.
- **Linux keeps robots apart, Windows does not.** A container sees its own folder and the shared one. On Windows every script runs as the same user and can open any of them.
- **The shared folder is for what every robot there may read.** A client's certificate does not belong in it: any robot with `files` on that server could read it.

## Shared memory (`/dev/shm`)

Chrome keeps its rendering buffers in `/dev/shm`, and Docker's 64 MiB makes tabs crash ("Aw, Snap!", `session deleted because of page crash`). The server gives every job 1 GiB unless the request names `shm`.

- The pages written to `/dev/shm` count against the job's memory limit: 1 GiB of shm used inside a 1.5 GiB job leaves 0.5 GiB for everything else. A browser rarely fills it. A job that does needs `memory` of 2g, or Chrome's `--disable-dev-shm-usage` (it then writes to `/tmp`, on the container's disk).
- `shm` is not part of the committed memory sum; `memory` is the ceiling that includes it.
- `default_job_shm` sets the default for the machine (`"0"`: Docker's 64m). A request's `shm` wins, with no ceiling of its own beyond `memory`.

## Updating without losing a job

```bash
curl -s --cacert sar-cert.pem -X POST -H "Authorization: Bearer $SAR_TOKEN" -d '{"draining":true}' https://SERVER_IP:8787/v1/drain
# wait for slots_used 0 in /health, then on the server:
sudo shutup-and-run upgrade   # 0.2.62; before it, the install line with SHUTUP_AND_RUN_PROFILE=server
curl -s --cacert sar-cert.pem -X POST -H "Authorization: Bearer $SAR_TOKEN" -d '{"draining":false}' https://SERVER_IP:8787/v1/drain
# or a pause that ends by itself, from 60 seconds to 7 days (0.4.8)
curl -s --cacert sar-cert.pem -X POST -H "Authorization: Bearer $SAR_TOKEN" -d '{"draining":true,"for_secs":3600}' https://SERVER_IP:8787/v1/drain
```

**From the monitor, without logging in to the server (0.2.68; a Windows server too, 0.3.14):** **Update** on the server's card. When jobs run, the monitor pauses the server, waits for them to end, updates it and resumes it (0.3.15, [Update when empty](MONITOR-WEB.md#update-when-empty-and-update-all-0315)). The update itself is `POST /v1/upgrade` with the token:

```bash
curl -s --cacert sar-cert.pem -X POST -H "Authorization: Bearer $SAR_TOKEN" https://SERVER_IP:8787/v1/upgrade
```

The server asks GitHub for the newest release; with it already here it answers `200` `{"started":false}` and does nothing. Otherwise, only while no job runs, starts or is being prepared (`409` `JOBS_RUNNING` with nothing done), it holds every new job (`503` `draining`, `/health` `upgrading` true) and runs `shutup-and-run upgrade` in a systemd unit of its own, `shutup-and-run-upgrade`, so the restart of the service does not end it: `202` `{"started":true,"version":"0.2.68","latest":"0.2.69"}`. The update is the same as at the machine, with the rollback when `/health` does not answer, and never touches the firewall or the journal's limit (`SHUTUP_AND_RUN_NO_UFW=1`, `SHUTUP_AND_RUN_NO_JOURNALD=1`). The service comes back in about a minute on the new release, or on the one before when the update fails; then `/health` has `upgrade_failed_at` and, since 0.3.15, `upgrade_failed_why`, the last lines of the install script, which the server's card shows (without the lines that speak of a token), and `journalctl -u shutup-and-run-upgrade` on the server says why. A hold that is never released (an update that hangs) ends after 15 minutes. A Windows server (0.3.14) does the same with its own `install.ps1`, from a scheduled task named `shutup-and-run-upgrade`, since the update ends the server; its output is in `%LOCALAPPDATA%\shutup-and-run\server\upgrade\upgrade.log`, and after a failure the previous `.exe` is back and `upgrade_failed_at` says so. Only a Linux server that `install.sh` made a systemd service of, running as root, or a Windows server with `install.ps1`'s logon task, updates itself; anywhere else `409` `UPGRADE_UNAVAILABLE` says why. A server before 0.2.68 has no route (`404`), and a Windows server before 0.3.14 answers `UPGRADE_UNAVAILABLE`: update it once at the machine. A pause stays after the update: resume it.

A drain answers every push `503` `draining`, so the orchestrator keeps its tasks queued. A restart without a drain also keeps running containers: the service finds them again when it comes back, and only enforces their timeouts again from then on.

## Watching from your PC: `shutup-and-run monitor`

The same binary on your own PC (the Windows `.exe` too) serves a page on `http://127.0.0.1:8789/` that watches one server or several through this API, with their tokens: slots, draining, profile, load, memory and disk against the minimums, the last cleanup, the running jobs with a cancel button that asks first, charts of the slots and memory for the last 30 minutes, the images prepared and the refusals by reason. A server that does not answer, a wrong token or a changed certificate says so on the page, with the next step. Its `/docs` is the manual: the commands of the API and of the server, and the codes.

```bash
shutup-and-run monitor        # in the foreground; Ctrl+C stops it
shutup-and-run monitor on     # Windows: now and at every logon, with a desktop shortcut
```

On Windows `monitor on` is also the update and the restart: it ends the monitor that runs (0.2.43; before, it went on running the old version and holding the port), puts this `.exe` in its place, starts it and says `monitor 0.2.43 running`, or `MONITOR_NOT_STARTED` with what answers instead. The Windows install line (`install.ps1`) runs it by itself when the monitor's task is there. `monitor off` ends it too.

Add a server on the page with its address (`https://IP:8787`), its token and its certificate's fingerprint, the one the install printed (`sudo openssl x509 -in /etc/shutup-and-run/cert.pem -noout -fingerprint -sha256`). Let your PC's address in on 8787 (`sudo ufw allow from YOUR_IP to any port 8787 proto tcp`). Or, with a relay on the monitor's list, **+ New server** on its card makes the server and its install line at once, reached through the relay: nothing to open on the server ([above](#through-your-relay-no-domain-no-port-no-reverse-proxy-0250)).

- It reads `/health`, `/v1/jobs?state=running` and `/metrics` every 15 seconds. It writes two things, after a confirmation: `DELETE /v1/jobs/{id}`, and a burst of `POST /v1/jobs`: one request sent N times, each `{i}` becoming 1 to N, each job once, the refused ones listed with their reason and `Retry-After`. A managed container of the PC can be the request: its policy stays on the PC, its secrets come by name and are typed for the server. It talks to the servers listed and nothing else.
- Its `/docs` shows how to push a job and a burst with curl and with Python `requests`, honoring `Retry-After`.
- It lists the jobs that ended last (`GET /v1/jobs?state=ended`, from a 0.2.38 server) and shows a job's log (`GET /v1/jobs/{id}?logs=true`), running or ended.
- A `job_key` runs once on a server; sent again it answers `200` with the job that ran, and the monitor says so. `{run}` in it (`teste-{run}-{i}`) is a new value on every push, for a test run again on purpose. After a push it follows each job of the burst to its end, filters the ended list (only failures, a search, a period, a reason, an image, 100 or 500 rows; a column's header sorts it, a key or an image clicked searches it, a line above sums it up), downloads up to 2000 of them as CSV when asked (0.2.67), shows a running job's log live every 5 seconds, and offers to prepare the image or resume the server when that is what refused the burst.
- It also prepares an image (`POST /v1/images/pull`) and pauses or resumes the server (`POST /v1/drain`), after a confirmation. A local store of values (`{{kv.NAME}}`) keeps secrets out of requests and templates; a template is a named burst. "Copy as curl" and "Copy as n8n node" turn the request into an n8n HTTP Request node, with no token or value in it. Alerts are the browser's own notifications, off until turned on.
- **Take control** on a running job opens its screen in a tab of its own, with your mouse and keyboard, one job at a time (0.2.49): the job's image serves noVNC on port 6080 (`rpa-worker-selenium` with `USE_XVFB=1`, `USE_VNC=1` and `USE_NOVNC=1` in its `env`, not `VNC_VIEW_ONLY=1`). The server's `screen_view` is on by default on this profile (`sudo shutup-and-run config set screen_view false --apply` turns it off). The monitor reaches it through `GET /v1/jobs/{id}/screen/...` with the token, over the pinned certificate; nothing else to open on the server. A bar on the page says whose screen is open; **Close**, or taking another job's, ends it.
- With no server chosen (0.3.7), the page lists the running jobs of every server that answers, each with its Log, screen and Cancel aimed at its own server, a job Observation finds above usual first, and the failures of the last hour grouped by job and ending. Each card shows its server's work (what runs, the longest run, the next start, failures in the last hour); the figures at the top filter the servers or open their list. It reads nothing more for it.
- The fingerprint is pinned: unless it matches, nothing is sent (`MONITOR_CERT_CHANGED`).
- A `401` stops the polling of that server until you change the token or press "Try again" (`MONITOR_TOKEN_REJECTED`), so a wrong token never reaches the ban.
- Before a push it checks what it knows (Values missing, paused, free slots, the same `concurrency_key`, the image ready) and, at the end of a burst, sums it up (ok, failed, median and longest duration, reasons) with a CSV. It cancels a burst or a `concurrency_key` after one confirmation, one `DELETE` per job. A log marks the lines that look like errors and filters lines. With two servers or more, one table shows them all.
- The list is `monitor.json` in your user folder (`%LOCALAPPDATA%\shutup-and-run`, `~/.config/shutup-and-run`), mode 600. "Save snapshot" downloads it whole (servers, tokens, Values, templates, the page's preferences), sealed with a password if you give one (AES-256-GCM, PBKDF2); "Restore snapshot" on another PC shows what changes and then mirrors or merges it.
- **Share with its client** (0.2.52), on a server's card: one file with that server, its token and the templates bound to it, for the client's own monitor, so the client watches, pushes and cancels on their server while you keep watching it on yours. Nothing else of your monitor goes: no other server, no Values (the templates' `{{kv.NAME}}` are filled in on the client's side), no relays, no page preferences. It is always sealed with a password; send the password by another channel than the file. On the client's PC: install, `shutup-and-run monitor on`, **Restore snapshot**, which picks **Merge** for a shared server. The client holds the server's one token, with all it can do; to take that back, change the token on the server (`shutup-and-run config set token ...`) and in your monitor.

## A Windows server: scripts, no WSL (0.2.51)

Some work needs Windows itself: a desktop program, Office, a certificate in a token, a DLL. For that a Windows VM that you own and keep logged on can be a server too: the Windows `.exe` itself, with `resource_profile = "server"`, with no WSL and no Docker. Everything above the job is the Linux server's: the API and its token, the bans, admission and slots, `concurrency_key`, the history, the logs, callbacks, `/metrics`, the relay (`reach`) and the monitor. What changes is what a job is.

**A job is a script.** Its `image` is the script's address, and `command` is the script's arguments:

```json
{"image": "https://scripts.example.com/rpa/import-invoices.py",
 "command": ["--day", "2026-01-31"], "env": {"CUSTOMER": "example-customer"},
 "timeout_secs": 1800, "memory": "1g", "concurrency_key": "import-invoices"}
```

- **The allowlist lists addresses.** An entry is one script (`https://scripts.example.com/rpa/import-invoices.py`) or a folder ending in `/` (`https://scripts.example.com/rpa/`), whose scripts are all allowed. An address is written in its plain form only: `https://`, or `http://` to the machine itself; each part of its path is letters, digits, `.`, `_`, `-` or `~`; no query, no login, no `..`, no percent sign. Anything else is `400`; an address off the list, `403`. A container image is `400` there.
- **The extension picks the program:** `.py` runs with `python` (a setting: a name on the `PATH` or a virtual environment's `python.exe`), `.ps1` with Windows PowerShell (`-NoProfile -ExecutionPolicy Bypass -File`), `.cmd` and `.bat` with `cmd.exe /d /c`, `.exe` by itself. The arguments of a batch file are quoted for `cmd` (0.3.16): `&`, `|` and `%` in one are text, never a second command, and one with a line break is refused (the job is `start_failed`). An argument with a space or a symbol reaches the script in quotes: `%~1` takes them off.
- **The script is kept** in `scripts_dir`, in a folder named after its address (`scripts\scripts.example.com\rpa\import-invoices.py`), and runs from that folder: what it downloads or writes next to itself stays there for the next run. Each job asks the address whether it changed (`If-None-Match`, `If-Modified-Since`, the server's default `pull_policy` `always`) and fetches it only if so. If the address does not answer, or answers `5xx`, the copy kept here runs (a warning in the log); a `404` or `403` is an answer, and the job fails. `#sha256=` and 64 hex characters at the end of the address pin the content: a copy that matches runs without asking anyone, and a fetch that does not match is refused and never kept. `missing` runs the copy here without asking; `never` runs only what `POST /v1/images/pull` with the address prepared. Up to 64 MiB a script.
- **A Job Object per job.** The script runs as the logged-on user, with that user's environment (its `PATH`, profile and `TEMP`) less every `SHUTUP_AND_RUN_*` variable (the token among them), plus the job's `env`. Its `memory` limit is the Job Object's, for everything it starts together: an allocation past it is refused (the script sees an out-of-memory error; `oom_killed` when the peak came within 32 MiB of the limit). `cpu` is a hard cap on the share of the machine. **When the script ends, times out or is cancelled (`DELETE /v1/jobs/{id}`), every process it started ends with it**: the browser, its driver, Excel. No orphan is left to hold a file or a port for the next run.
- **What it printed** is kept as on Linux (`jobs logs`, `?logs=true`, the monitor's dialog), while it runs too: the last 256 KiB, held in memory, as much as the log that is kept after it ends (0.4.13; 1 MiB since 0.3.16, a file with no limit before). A Python script's `print` shows at once and in UTF-8: `PYTHONUNBUFFERED=1` and `PYTHONIOENCODING=utf-8` are set unless the user of the machine or the job's `env` sets them.
- **Not here:** `shm` (no `/dev/shm`), a job's own screen (`screen_view` is off; the machine's whole desktop opens on the web panel, [below](#its-desktop-on-the-web-panel-0312)), mounts. A restart of the server, or its update, ends the scripts running then, and each is reported once as `interrupted`: a Job Object ends with the process that holds it, so no script ever runs without a server watching it.

### The machine's own scripts (0.3.16)

Scripts that already live on the VM can be run from the monitor, or by the API, with no web server for them. Name their folder once, at the VM:

```powershell
shutup-and-run config set local_scripts C:\robos\scripts --apply
```

- **Off until you set it, and set only there.** Any folder of yours: the install line takes it too (`$env:SHUTUP_AND_RUN_LOCAL_SCRIPTS`, which the monitor's **+ New server** fills in, and which makes the folder), and **Scripts** > **Use another folder** in the monitor writes the line above with your path. No request changes it. It is a folder's full path: not a drive's root, not a network share. The user the server runs as must be able to read it.
- **A job names a script in it:** `"image": "local:finance/close month.py"`, with `/` between folders, plus `command`, `env`, `timeout_secs` and the rest as always. The name takes letters, digits, spaces, `.`, `_`, `-` and parentheses. Nothing outside the folder runs, not through `..` and not through a link. Without `local_scripts` it is `403`; a script that is not there is `409` `IMAGE_NOT_PRESENT`.
- **It runs in its own folder, as it is now.** Nothing is copied or fetched, so an edit made on the VM is what the next job runs. The cleanup never deletes these files. Everything else is as above: the Job Object, the log, the time limit, a cancel that ends what it started, the history, `repeat`.
- **The list** is `GET /v1/scripts`: up to 500 scripts, three folders deep, with size and date, and each one's newest run (0.4.1): when, and how it ended. Links, folders that start with `.` or `_`, `node_modules` and Python virtual environments are left out.
- **A script can be put there from an address** (**Download a script to the folder** in the monitor, or `POST /v1/scripts/fetch` with `url` and, to choose where, `image`). The server downloads it itself, from any `http` or `https` address it reaches (0.4.1; before, only one on its `allowlist`), a query included, never one with a login in it; `#sha256=` at the end pins it. An answer that is a web page is refused: on GitHub, the address is the one of the **Raw** button. The version it replaces stays beside it as `NAME.EXT.bak` (0.4.2; before, one per script in the folder's `.previous`), and **Undo** (`POST /v1/scripts/undo`) swaps the two. A `.bak` that is there already takes the date and time into its name (`report.py.20261224-203158.bak`), so no version is lost; no `.bak` runs, is listed or is deleted by the server: delete them when you want. A script a job is running is refused, not replaced. It never checks the address again by itself.
- **Who can:** whoever holds the server's token, the monitor's owner. That person can put any script there and run it, so share a token only with someone you would let use the machine. A script of this folder may do anything the signed-in user can, so keep in it only what you would run by hand. Client links and AI agents see none of this.

In the monitor it is **Scripts** on the server's card ([MONITOR.md](MONITOR.md#scripts-of-a-windows-server)).

### The files its scripts leave (0.4.1)

A report or a spreadsheet a script wrote can be downloaded from the monitor, with no remote desktop. Name one folder, at the VM:

```powershell
shutup-and-run config set local_outputs C:\robos\output --apply
```

- **Off until you set it, and set only there.** Whoever holds the server's token then reads every file in that folder, so have the scripts write in it only what may leave the machine: these files often carry a client's data. It cannot be a drive's root, a network share, or a folder that holds, or is inside, the one of the server's own config and history.
- **Read only.** `GET /v1/outputs` lists the 200 newest files, four folders deep; `GET /v1/outputs/file?name=fiscal/report.xlsx` gives one, up to 100 MiB. Nothing deletes, renames or writes there. A name that leaves the folder, a link that does, hidden files and Windows' device names are not found.
- **Where:** **Scripts** on the server's card, **Files its scripts left**. The web panel keeps no copy. The log says a file was given and its size, never its name. Client links and AI agents see none of this.

### Restarting the machine from the monitor (0.4.1)

The server's card has **Restart machine** (`POST /v1/restart`). It is on from `1.4.0`; turn it off, or back on, in **Permissions** on that card. `remote_restart = false` written in the config keeps it off, until the panel turns it on. An older server has it off until `shutup-and-run config set remote_restart true --apply` at the VM.

- **When it empties.** The monitor pauses the server, waits for its jobs to end (6 hours at most), restarts the machine and resumes it when it answers again. The server itself refuses while a job runs (`409` `JOBS_RUNNING`).
- **Only when it comes back by itself.** Without Windows' automatic logon it is refused (`WINDOWS_NO_AUTOLOGON`): the server starts at logon, and nobody would be there.
- **It closes everything.** Windows closes every program open there, unsaved work included. Updates of Windows that wait for a restart may be installed on the way; the monitor waits up to 45 minutes.
- On Windows Server, a user who is not an administrator may not restart the machine: `RESTART_REFUSED` says what to change. There is no remote shutdown.

### Temporary files (0.3.14)

Browsers, drivers and packed Python programs leave gigabytes in the user's `Temp`. The cleanup of a Windows server, by itself inside `cleanup_hours` or with **Clean now**, also deletes them:

- **Where:** `%LOCALAPPDATA%\Temp`, `CrashDumps` and Windows' error reports (`Microsoft\Windows\WER`), of the user the server runs as. The folders are fixed in the program; no request, key or page names one.
- **What:** what nothing changed for 3 days. A folder goes whole or stays whole: anything newer inside keeps all of it. `Temp\gen_py` always stays: Python's Office automation breaks without it.
- **Downloads of pip and npm (1.0.0):** in `pip\Cache` and `npm-cache` (only `_cacache` and `_logs`), file by file, what nothing changed for 30 days. Both fetch it again when they need it.
- **In use, it stays.** Before a folder goes it is renamed, which Windows refuses while a program has something in it open. That is counted (`in_use`), not an error.
- **Links and junctions** are not followed. A `Temp` that is itself a junction is left alone.
- **It goes on after the answer.** Gigabytes take minutes, so the call answers with `temp.status` `running`, no slot is held and jobs start meanwhile. The result (`removed`, `freed_bytes`, `in_use`) is in `/health` `machine.maintenance.last_attempt.temp` and in the monitor. One cut short by a restart is finished by the next.

It leaves `C:\Windows\Temp` and Windows Update alone (they need an administrator, and the server is not one): use Windows' Storage Sense. It also leaves Downloads, Documents and the Desktop, the recycle bin, browser profiles, the browsers of Playwright and Selenium, and `INetCache`, where Outlook opens attachments. A client's PC is never cleaned this way.

### Cleanup scripts of your own

A script that ends processes on the VM may end the server too, and with it the relay connection and the desktop on the web panel. What each does:

| It ends | What happens |
|---|---|
| `python.exe`, `cmd.exe`, `powershell.exe` | The server stays. Every job running on that program ends, and so does the cleanup if it is one. |
| `chromedriver.exe`, `chrome.exe` | The server stays. A script using that browser fails. |
| `conhost.exe` | Do not. The server runs under one with no window, and is expected to go down with it. |
| `shutup-and-run.exe`, every process of the user, or the session | The server goes down. The scripts it was running end, are reported `interrupted` when it is back, and are not started again. |

Do not count on Windows to start a killed server again: the logon task asks for it a minute after a failure, and whether a killed process is one to it was not checked here. To bring it back, sign in at the hypervisor's console and run `schtasks /Run /TN shutup-and-run-server`.

**Scripts the server runs need no cleanup:** when one ends, every process it started ends with it. For what other schedulers leave, [`examples/windows/clean-leftovers.ps1`](../examples/windows/clean-leftovers.ps1) ends the drivers whose script is gone, with their browsers, and, only with `-PythonHours N`, a Python running for longer than that. It never touches the server, a script the server is running or another user's session. `-DryRun` says what it would end.

### The session and the install

**The session.** The server runs in the session of the logged-on user, so a script that opens windows (a visible browser, Excel, a program driven by its interface) has the desktop. A locked screen keeps it running; what clicks on the screen by coordinates (pyautogui) needs it unlocked. Keep the VM logged on (automatic logon), and start the server at logon.

**Installing it** (0.2.52). In PowerShell, as the user who stays logged on (no administrator), with the line of the monitor's **+ New server** for `REACH` and `API_TOKEN`:

```powershell
$env:SHUTUP_AND_RUN_PROFILE = "server"
$env:SHUTUP_AND_RUN_ALLOWLIST = "https://scripts.example.com/rpa/"
$env:SHUTUP_AND_RUN_REACH = "sars://vm-client-3:SECRET@relay.example.com:7000?token=TOKEN"
$env:SHUTUP_AND_RUN_API_TOKEN = "REPLACE_WITH_THE_TOKEN_THE_MONITOR_KEEPS"
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

It puts the `.exe` in `%ProgramData%\shutup-and-run` (checked against `SHA256SUMS`, as every install), writes `%LOCALAPPDATA%\shutup-and-run\server\config.json` once, registers the logon task `shutup-and-run-server` (this user, no elevation, started again a minute after it fails, by Windows' own count of a failure: [a server that something killed](#cleanup-scripts-of-your-own) may stay down until the next logon), starts it and checks `/health` with the token. Its presence makes the `.exe`'s `config`, `jobs`, `doctor`, `pause` and `bans` this server's, not WSL's, so a PC with the WSL worker is refused. Also: `SHUTUP_AND_RUN_PYTHON` (a virtual environment's `python.exe`), `SHUTUP_AND_RUN_MAX_SLOTS` (otherwise 1 CPU and 1.5 GiB per job, as on Linux, less 4 to 8 GiB for Windows) and `SHUTUP_AND_RUN_PORT` (8787). The file it writes:

```json
{
  "listen": "127.0.0.1:8787",
  "http": true,
  "token": "...",
  "max_slots": 2,
  "allowlist": ["https://scripts.example.com/rpa/"],
  "resource_profile": "server",
  "status_page": true,
  "admin_password": "...",
  "reach": "sars://vm-client-3:SECRET@relay.example.com:7000?token=TOKEN"
}
```

The API answers on loopback, in plain HTTP: `reach` is how it is reached from elsewhere, with nothing open on the VM. Without `SHUTUP_AND_RUN_REACH` it answers on the VM only; run the line again with it. A key of your own (`python`, `scripts_dir`, a certificate) is `shutup-and-run config set KEY VALUE --apply`: it ends the server and runs its logon task again (0.3.13), and while a script runs it saves the key, restarts nothing and says so, since the scripts end with the server; `config apply` later. Before 0.3.13 the install line restarts it. The same line with no variables is the update, as are **Update** in the monitor and `shutup-and-run upgrade` there (0.3.14): it keeps the config and the token, ends the server (the scripts running then are reported `interrupted`), swaps the `.exe`, starts it and checks `/health`, and puts the previous `.exe` back if the new one does not answer. To remove it: `schtasks /Delete /TN shutup-and-run-server /F`, end `shutup-and-run.exe`, and delete `%LOCALAPPDATA%\shutup-and-run\server`.

`shutup-and-run doctor` also says whether the machine comes back and stays by itself (0.4.1): automatic logon (`WINDOWS_NO_AUTOLOGON`), sleep (`WINDOWS_SLEEPS`) and a restart Windows Update waits for (`WINDOWS_REBOOT_PENDING`). `/health` gives the same codes in `windows_attention`, and the monitor lists them in **Observation**. They are read, never changed.

`shutup-and-run doctor` checks the config and that `python` answers (`PYTHON_NOT_FOUND` otherwise; scripts of `.ps1`, `.cmd` and `.exe` need none). In the monitor it is a server like the others: its URL, its token, the relay's pin.

### What a script may use, and what the server takes (0.4.2)

A Windows VM is often small, and one script may open three browsers. So the limits follow the machine, not a Linux server's 1 CPU and 1.5 GiB:

- **Kept free** (`min_free_memory`): a tenth of the memory, 512 MiB to 2 GiB. Below it a new script waits or is refused; none that runs is touched.
- **Each script** (`max_job_cpus`, `max_job_memory`): what is left, shared by `max_slots`, and never under 1 CPU and 1.5 GiB. A VM of 5 GiB with 2 processors and one slot gives its script 2 CPUs and 4.5 GiB; with two slots, 1 CPU and 2.2 GiB each. It is a ceiling, not a reservation. Read when the server starts: after changing `max_slots` or the VM's memory, restart it.
- A value set in `config.json` wins, as always. `shutup-and-run doctor` prints the ones in force, and `/health` has them in `machine` (`max_job_cpus`, `max_job_memory_bytes`).

What the service itself costs is measured, not promised. `GET /health` says it in `own_use`, and the monitor shows it in the server's settings and beside **Watch screen**:

- `service`: this process, its memory (Task Manager's figure) and CPU, in cores, over the last 30 seconds, and the most memory it held since it started (`memory_peak_bytes`, 0.4.13: the whole working set, what it shares with Windows included). The panel's **Capacity** shows both; [SIZING.md](SIZING.md#what-to-reserve) says how much to leave.
- `remote`: TightVNC, all its processes. It runs all the time, with the screen closed too.
- `last_screen`: the last time the desktop was open for 10 seconds or more: the most memory both held, their CPU on average and at most (5 seconds at a time), the bytes sent, how long. It survives a restart of the server. Look at it, and at the memory available now, before opening the screen beside a heavy script.
- `machine.cpu_busy_cores` and `machine.network_bytes_per_sec`: the whole VM, over the same 30 seconds. Windows has no load average, so the first takes its place in the maintenance advice too.

What each script used (CPU, peak memory) is read when it ends, however short it was. Its network is not measured on Windows.

### Its desktop on the web panel (0.3.12)

The [web panel](MONITOR-WEB.md) can show this machine's desktop and take its mouse and keyboard, for the times a person has to look: a login the robot cannot pass, a browser stuck on a dialog, a script to fix. It goes through the relay like everything else, so the VM still has no port open. TightVNC has to be installed once at the machine, since Windows asks for an administrator; the monitor's **+ New server** has it ticked for Windows, so a new VM needs nothing else. After that you turn the desktop off and on in **Permissions**, on the server's card (1.4.0), which also names the VMs that have no TightVNC yet:

```powershell
$env:SHUTUP_AND_RUN_DESKTOP = "1"
```

before the install line above (the monitor's **+ New server** writes it unless you untick the desktop). On a server that is already installed, that and `irm ... | iex` are enough. Windows asks for an administrator once. The line installs [TightVNC](https://www.tightvnc.com/) 2.8.91 (GPL, downloaded from its site and checked by SHA-256, not part of this project) as a service that takes connections from the machine itself only (`127.0.0.1:5900`), with no firewall rule and no web page of its own, makes a random password, and writes `desktop_password` and `desktop_view` to config.json. A VNC server that is already there is not touched: the line says how to use it.

Run again, the same line repairs it (0.3.13): it starts TightVNC's service when it is stopped, installs it again when it is gone, and finishes an install that was cut short, with the password config.json already has. An install from before 0.3.13 is also told to show a session of Remote Desktop (0.3.14; Windows asks for an administrator, since only one can read or change TightVNC's settings). When another program has port 5900, it names the program and changes nothing. It ends with `desktop: ready`, or with why not and what to do.

Then open the server on the web panel: **Watch screen** (the panel drops your mouse, keyboard and clipboard) or **Control screen** (asks first). It needs the panel's second name, `MONITOR_SCREEN_URL`, as a job's screen does. The page has Ctrl+Alt+Del, full screen, and a box to send text, to the clipboard or typed key by key.

- **It is the whole machine**, with everything the signed-in user has open, not one job. Whoever controls it controls the machine. So it is for the administrator of the panel only: no client's link and no watch link opens it, and no job or poll answer turns it on. Since 1.4.0 the holder of the server's token can, and only where `install.ps1` set TightVNC up (`DESKTOP_NOT_PREPARED` elsewhere). The PC's own monitor (`127.0.0.1:8789`) does not have the button.
- **Your mouse is the robot's.** Selenium does not care, but a script that clicks by coordinates shares the pointer with you.
- **The session it shows.** The console's, what the hypervisor's screen shows. While somebody is in by Remote Desktop, an install since 0.3.13 shows that session instead (TightVNC's **Connect to RDP session**; on an older install, run the line above again). When the RDP window closes, the picture stops: open the screen again. With no session to show it does not open, and says so (`DESKTOP_NO_SESSION`). Automatic logon keeps one there; `tscon` sends an RDP session back to the console.
- **The server starts at logon**, so before a logon (a reboot with no automatic logon) there is no desktop to open. The hypervisor's console is the way in then.
- **No sound and no file transfer.** To update a script, change it at its address, or paste it.
- **The password** never leaves the machine: the server signs in to VNC itself and gives the panel a connection with none. While the install runs, a few seconds, the password is on the command lines of TightVNC's installer and of `config set`, which that user and an administrator of that machine can read.

`shutup-and-run doctor` tries the VNC server and says what is wrong (`DESKTOP_NOT_AVAILABLE`, `DESKTOP_PASSWORD_REFUSED`, `DESKTOP_NO_SESSION`); the web panel's page and an agent's `server_status` say it too (0.3.13). To turn it off: **Permissions** on the panel, or `shutup-and-run config set desktop_view false --apply` at the machine; what is open closes at once. To take it away for good, also uninstall TightVNC in Windows' own list of programs.

## What it allows, changed from the panel (1.4.0)

**Permissions**, on the server's card, sets what a server lets the holder of its token do, with nothing to run at the machine and no restart:

- **Allowed images** (a Windows server's script addresses): add and remove, one repository a line, by the same exact rule. `*` and a name that is not whole are refused. An addition can go to several servers at once.
- **An image that a repeat uses** is not removed until you confirm, with the names of those repeats (`409` `PERMISSION_IN_USE`). What runs goes on; the next run is refused.
- **On Windows,** whether [the machine may be restarted](#restarting-the-machine-from-the-monitor-041) and whether [its desktop opens](#its-desktop-on-the-web-panel-0312).

It is kept in the server's own database, on top of the config, whose file is not written. A later change of the same key at the machine (`config set`) is the last word. `config get` shows what the file says; `GET /v1/permissions` what is in force. Tokens, passwords, folders and addresses are still set only at the machine, and a client's PC has none of this: nobody connects to it.

It is the holder of the token who may do this, your orchestrator included. When the list changes and not by the panel, the panel says so for a day (`OBSERVE_ALLOWLIST_CHANGED`) and sends [a notice](MONITOR-WEB.md#notices-outside-the-panel-048).

## Micro apps (1.5.0)

A small service that stays on, in a slot of a Linux server: a converter, a page, a prototype's API. The [web panel](MONITOR-WEB.md#micro-apps-150) creates it and gives it an address; nothing is run at the machine. Step by step, in Portuguese: [micro-apps.md](runbooks/micro-apps.md).

- **A slot of the server's.** An app that is on takes one slot and its memory limit from what the jobs have. One slot always stays the jobs': a server with 8 has at most 7 apps on. A stopped app holds none.
- **It comes back by itself.** Docker starts it again when it falls and when the machine restarts. An update of this service, a pause and the cleanup leave it on.
- **On and not answering, it is started again** (1.8.0), after 5 minutes of silence and at most 3 times an hour; past that the panel only tells you. With no visitor to notice it first, it is up to 5 minutes more until the silence is noticed. The server asks it for `GET /` every 5 minutes, which an app that logs its requests shows, with `shutup-and-run` as `User-Agent`; any answer counts, an error too. One that takes long over a visitor's request is left to finish it.
- **An image already published,** on the same [allowlist](#what-it-allows-changed-from-the-panel-140) as the jobs', or [Python code](#an-app-from-its-code-160). No image is built on the server.
- **Apart from the rest.** Its own container, with its memory (512 MiB unless changed), CPU (1) and no gain of privileges, on a network where no app reaches another nor a robot. It reaches the internet and the machine's own network, as a job does. No port of the machine is opened: the panel reaches it through the server's API.
- **`/data` is its folder,** kept across restarts and versions, outside the robots' files and their 60 days. At its limit (512 MiB unless changed) the app stops, and says so. The panel downloads it as a zip, with the app held still while it is read; links, and what cannot be read, stay out, and `NOT-IN-THIS-COPY.txt` inside it names them (1.7.0). It is in `apps/NAME` of the storage folder.
- **Outside `/data` it writes up to 2 GiB** (1.7.0), its libraries included; the panel changes how much. Past it the app stops, and what it wrote there goes when you start it again. It is measured every ten minutes or so. An app made before `1.7.0` is not stopped: the panel tells you when it is over, and the limit holds from its next version, or from when you set one.
- **Removed, it is kept 7 days** (1.7.0): off the air, with no slot, its data in `apps-removed` of the storage folder and its variables in the server's history. **Restore**, on the panel, brings it back stopped. Then it is deleted for good; sooner, the oldest first, when the disk is so low that no job starts.
- **What it is given:** `PORT`, `SHUR_DATA_DIR` (`/data`) and `SHUR_APP_PATH` (`/pdf`), and `X-Forwarded-Prefix`, `-Host`, `-Proto` and `-For` on each request. It listens on `0.0.0.0`, on the one port its image exposes, or 8000.
- **A new version** stops the one before, starts the new one and waits up to 90 seconds for its port to answer. If it does not, the one before is put back, and the reason and the end of the log are kept. The data is one: a version that changed the database changed it for the one before too.
- **Back to the version before, later** (1.8.0). The last version that ran is kept, with its exact image or code, its command, port, memory, CPU and variables, and **Back to the version before**, on the panel, puts it on again. Its data stays as it is now, and so do its limits of data and disk. The same button comes forward again. An image the registry no longer has cannot come back once the cleanup took it from the machine, which it does not do while an app may go back to it.
- **Uninstalling the service** removes the apps' containers and keeps their folders.

### An app from its code (1.6.0)

Python with no Dockerfile and no image to publish. The panel fetches the code from GitHub and sends it here; a server never has a key of GitHub's.

- **What starts it.** The code goes in a container of [the light image](MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410) (Python 3.13), which unpacks it, installs `requirements.txt` (or `dependencies` of `[project]` in `pyproject.toml`; Poetry's own list is not read, and the log says so) and runs the first of `main.py`, `app.py`, `server.py`, `app/main.py` and `src/main.py`. A FastAPI, Starlette or Litestar `app` is served by uvicorn, which is installed if missing, a Flask one by Flask's own server, and any other file by `python`. The `command` of the app is what runs instead, in the code's folder.
- **Not as root, and its code is not to be written to.** What it keeps goes in `/data`.
- **Libraries with a ready build only.** The image has no compiler. One that has no wheel for Alpine does not install, and the log says which: use an image of your own for it.
- **It has six minutes to answer,** libraries included. Started again, it installs nothing: what it installed stays in its container until the next version.
- **It asks for no entry on the allowlist,** since the image is the project's own; `quick_scripts = false` refuses it, unless the image is listed.
- **At most 25 MiB packed and 300 MiB open.** The pack is kept in `app-code` of the storage folder while an app uses it.

The routes are in [the contract](INTEGRATION-CONTRACT.md). A Windows server and a client's PC have none of it.

## What is not in the binary, and why

- **A poll, faster or not.** Polling is for a machine the orchestrator cannot reach. This one it reaches, and a push is answered in milliseconds. A server refuses `poll_url`; the 30-second minimum stays for the machines that do poll.
- **An allowlist by prefix.** An entry is one repository and already allows all its tags and digests (`ghcr.io/nailtongomes/rpa-worker-selenium` allows `:latest`, `:2026-11-27` and `@sha256:...`). A prefix would also allow `ghcr.io/nailtongomes/rpa-worker-selenium-evil`; list each repository instead. (A Windows server's folder entry is a folder: it ends in `/`, so `.../rpa/` never allows `.../rpa-evil/x.py`.)
- **A guaranteed callback, reconciliation, leases.** The callback is best effort (above). The orchestrator's database is the record of what it sent; the server's history is a help for a person, not a second source of truth.
- **A queue, retries, a later start of a refused job.** The orchestrator's queue already exists. A second one on the server would disagree with it after the first crash.
- **Several servers, autoscaling, billing.** Out of scope. Each server is its own `job_key` namespace; which server got which task is the orchestrator's record.
- **The status page on the network.** It edits the config. The API with its token is what the network gets; the page is reached through SSH. To watch servers from your own PC, run the monitor there (below).


## Worker health and cleanup (0.3.6)

In the monitor open **Server administration → Run checks**. For automation use the
authenticated `GET /v1/admin/checks`. The compact `/health` summary includes
`machine.maintenance`. Check the last **successful** time as well as the status
of the latest attempt. A pass runs beside jobs (1.0.0), and one missed while the
server was off is made up when it is back. A partial pass leaves the last
success intact and is tried again six hours later.
Free-space gains are observations on the sampled filesystem, affected by
other writes. The disk estimate requires declining daily lows and is advisory.

The reaper can collect stopped leftovers even while other jobs run. It requires
a matching finished record and skips jobs still saving output. The full pass
checks the ID recorded after a worker pull against Docker, skips images used
by containers or any recurring definition (including paused schedules), and
avoids forced removal. Older images without proof of a pull are retained.
A shared daemon cannot prove another application's future need for a tag.
Keep shared images under separate tags: one with a name that the server did not
pull is never removed. The logs it cut are listed below the passes.

The worker stores up to 168 hourly aggregates and 30 full cleanup attempts
in SQLite. The normal checkpoint interval is ten minutes. A crash can lose
recent samples. The series starts on upgrade. No new service or task retry
is involved. Job output still has a 256 KiB tail and seven-day retention.
Recurring definitions still need their saved execution parameters.

An increase needs at least 80% coverage, five observed days, stable slots,
CPU measurements, demand (a slot refusal or at least 10% full samples),
and memory, CPU and disk headroom. Job CPU comes from sampled container
counters, host load is separate. Pressure, OOM and resource refusals can
veto an increase. The suggestion is capped at 25% extra (rounded down)
and respects a configured local ceiling. Only an administrator changes slots.
Check the weekly decision before using the older recent-job estimate.
