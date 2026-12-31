# Decisions

Short records of choices that are easy to second-guess later. Each one is context, the decision, and what it costs.

## Push, no queue

Orchestrators already know the list of machines. shutup-and-run accepts a job or refuses. It does not queue, retry across hosts, or elect a leader. A full machine is `429`. A draining machine is `503`. The caller moves on.

## Slots come from Docker labels

A slot is a running container labeled `shutup-and-run=1`. The count is a Docker list, not a counter in memory, so a restart does not forget work that is still running. The check and the create share one process mutex. Two processes on the same daemon can still go over `max_slots`.

A job that was accepted and is still pulling its image also holds a slot. That part is a set in memory, because no container exists yet. See the next record.

## 202 before the pull

`POST /v1/jobs` used to pull the image and start the container before it answered. A slow registry made Kestra and n8n wait, and a full machine pulled before it said `429`.

Now the request takes the slot, writes the row, and answers `202` at once. The pull and the start happen afterwards. The job runs either way. If the pull or the start fails, the job ends with reason `start_failed`, its stored log line says which, and the callback is sent. That is no longer a `502`. The pull has a limit of its own, 30 minutes (`launcher::PULL_LIMIT_SECS`; until 0.2.24 it was the job's `timeout_secs`), and the container's timeout starts when the container does.

To answer before a container exists, the launcher picks the job id itself and names the container `shutup-and-run-<id>`.

The cost: `202` no longer proves the image exists, so a caller that needs to know must read the callback or the job. And a job accepted but not yet started lives only in this process. On shutdown the process waits up to 30 seconds for such jobs to become containers. One that is still pulling after that is recorded as ended when the process comes back.

## No cancel call (until 0.2.34)

There was no `DELETE /v1/jobs/{id}`. The owner decided against it. A job ended by itself, by its timeout, or because someone with a shell on the machine killed the container named `shutup-and-run-<id>`. One fewer thing a stolen token can do, and one fewer state to reason about. In 0.2.34 the owner asked for it, for a server whose orchestrator must take a job back; see the last record.

## SQLite for history, logs, and bans

One file. Job rows keep id, image, `job_key`, start, end, exit code, and reason, so `GET /v1/jobs/{id}` works after a restart. The last log lines are stored before the container is removed. Bans live in the same file. Finished rows older than `history_days` (default 30) are deleted on a timer. There is no other database.

## Idempotency is `job_key`, on one machine

The same key returns the existing row and does not start another container, including while it is running. A retry of the same URL is safe. The key is not shared with other machines. A job whose pull or start fails still holds the key; a new attempt needs a new key.

## Callback when the job ends

An optional `callback_url` receives status, exit code, duration, and reason. Three tries, no redirects, and it does not hold a slot. The container still writes its own result wherever it already does. The callback is only a nudge to Kestra or n8n.

## Drain

`POST /v1/drain` with `{"draining": true}` refuses new work with `503` and lets running jobs finish. The flag is in SQLite, so a restart stays drained.

## Every route requires the bearer token

Including `/health` and `/metrics`. A missing or wrong token is `401`. Nothing on the port is anonymous.

## Three failures, then 48 hours

Three `401`s from the same TCP peer ban that IP for 48 hours. Both numbers are config. The ban is `403` with an empty body, even if the next request has the right token, and it survives a restart. A later success clears the failure count. The peer is the socket address. `X-Forwarded-For` counts only when `trust_x_forwarded_for` is set. `shutup-and-run bans` and `shutup-and-run bans lift <ip>` fix a lock-out over SSH.

## Public IP and TLS in the binary

One owner, one host, a public address. The token must not cross the internet in clear text, so the binary serves HTTPS with rustls. The installer makes a self-signed certificate and prints its SHA-256 fingerprint. Clients pin it or skip verification on purpose. Plain HTTP is an explicit `http = true`, for localhost or a network that is already private.

## Connection deadlines on the TLS listener

The 2026-11-11 review held about a thousand idle TLS connections open from one host. The process ran out of file descriptors, stopped answering, and could not reach Docker to enforce timeouts. No token was sent, so nothing was banned.

The TLS listener now speaks HTTP/1.1 only. The first request must arrive within 10 seconds, and so must the headers of each later request on a kept-alive connection. HTTP/2 is off because an idle HTTP/2 connection has no such deadline in the server library. The systemd unit sets `LimitNOFILE=65536`.

The cost is no HTTP/2, which no caller here needs, and a client that waits more than 10 seconds between requests reconnects. A flood that keeps reconnecting is still possible. The answer to that is a firewall rule, not more code. The plain HTTP listener is unchanged, because it is for localhost.

## One owner

There is no user database and no per-tenant token. One token is the whole ACL.

## A machine someone else lends

The owner runs jobs on idle machines, including machines a client offers. That does not change the model: the token holder is still the single caller, and the token is still root on that machine. What changes is that the person who owns the hardware is not the person who holds the token.

So the risk is shared knowingly, and it is written down. The client installs the service, chooses the allowlist and `max_slots`, can watch every job, and can stop everything with two commands. [CONVENTIONS.md](CONVENTIONS.md) says what each side accepts, and [RECIPES.md](RECIPES.md) has the commands. No code enforces any of it.

## Timeouts are SIGKILL

A container past its deadline is killed with SIGKILL. There is no SIGTERM grace and no restart of a container that exits on its own.

## No volumes, published ports, or privileged

The request can set image, env, command, timeout, cpu, memory, and shm. It cannot mount the host, publish a port, or run privileged. The image's own entrypoint is what runs.

## MIT

The license is MIT. It is short, it is what operators expect to copy onto a server, and it does not need a NOTICE file. SQLite, which is bundled, is public domain.

## CI on every push and pull request

The repo is public at github.com/nailtongomes/shutup-and-run. GitHub Actions runs `cargo fmt --check`, `clippy -D warnings`, `cargo test`, and shellcheck, and a separate job runs `scripts/accept.sh` against the runner's Docker daemon. A musl job checks that the release binary stays static. The cost is minutes of CI, and the acceptance job needs sudo and a real dockerd.

## Apt in CI does not depend on one mirror

GitHub-hosted Ubuntu installs packages from `azure.archive.ubuntu.com`, sometimes through `mirror+file:/etc/apt/apt-mirrors.txt`. When that name does not resolve, `apt-get` retries for many minutes and the ci, image, and release jobs die before they compile. `Acquire::Retries` made the wait longer. It did not add a mirror that could succeed.

`scripts/ci-apt.sh` caps each `apt-get` at 90 seconds. If that fails, it leaves the Azure mirror and tries `https://archive.ubuntu.com/ubuntu`, then `https://mirrors.kernel.org/ubuntu`. The workflow step itself is capped at 10 minutes. The compiler stays `musl-gcc` from Ubuntu, the same one a local release build uses. The check job does not call apt: `shellcheck` is already on the GitHub-hosted image, and installing it was the step that died when every Ubuntu mirror was quiet. The cost is a couple of minutes when the Azure mirror is down, and one script the musl jobs share. A different musl toolchain would have avoided apt, and would also have made the release binary something we do not build locally.

## GHCR image

`ghcr.io/nailtongomes/shutup-and-run` is the static musl binary on `scratch`. `:edge` tracks `main`. Each release is pushed as `v<version>` and `latest` by the release workflow, from the release's own binary (the tags that workflow creates with `GITHUB_TOKEN` start no other workflow, so `image.yml` on `v*` stopped at v0.2.9). linux/amd64 only. The systemd installer stays the way to put it on a machine. The image exists for people who already run everything under Docker. Publishing uses `GITHUB_TOKEN` with `packages: write`. The first push may create a private package; the owner has to switch it to public once if anonymous pulls should work.

## GitHub release

A `v*` tag builds `shutup-and-run-x86_64-unknown-linux-musl`, writes `SHA256SUMS`, and attaches both to the GitHub release. `install.sh` downloads that exact asset from `releases/latest` and checks it against `SHA256SUMS` before installing. `SHUTUP_AND_RUN_BIN` skips the download. No release tag, no one-line install.

v0.1.0's `SHA256SUMS` named the file `dist/shutup-and-run-x86_64-unknown-linux-musl`, because `sha256sum` was run on that path. The installer matches the base name, so a sums file in that shape still matches, and a different hash still refuses. Later tags hash from inside `dist/` and record the base name only. The v0.1.0 tag and its GitHub release were removed. Install from `releases/latest`.

## Pull, optional

Some machines cannot accept an inbound connection. The orchestrator already has the list of hosts for the ones that can. Adding a queue inside this process would throw away the "accept or refuse" decision above.

When `poll_url` is unset, nothing calls out. When it is set, the process asks that URL for one task every `poll_interval_secs` (default 30), and only when a slot is free and the process is not draining. The returned object, if any, is the same JSON as `POST /v1/jobs` and goes through `launch`: allowlist, `job_key`, limits, `callback_url`. Empty responses and errors are logged. Errors back off, up to five minutes. The process does not exit. The poll body is capped at the same 64 KiB as a POST. Redirects are not followed.

`SHUTUP_AND_RUN_POLL_TOKEN` is environment only. A `poll_token` field in the TOML is an unknown field and startup fails. The URL is not logged, only its host. Credentials in the URL userinfo are rejected.

The cost is an outbound request to whatever URL the operator configured, and a task that can be dropped if the slot disappears between the check and the launch. A refused task does not store `job_key`. An accepted one does, even if its image then fails to pull. The server should offer the same key again until the callback arrives. There is still no queue.

## Security is a convention

The process does not know what the container does. It starts the image it was given. Sandboxes, signature checks, a secret store, and per-tenant tokens would be a second product, and the owner does not want that product.

Operator obligations live in [CONVENTIONS.md](CONVENTIONS.md): a dedicated machine, allowlist entries that are repositories they own, secrets only in the task env, firewall and bind address, token rotation, and the short list of host settings a request cannot override because those fields do not exist on the request. No enforcement code was added for rules a person can follow. The request schema already rejects unknown fields, and the container host config is still built only from image, env, command, cpu, memory, shm, and a deadline.

The cost is that a deployer who skips the document is running whatever image the token holder names, as the image's user, with Docker's default capabilities, on the default bridge. This repository will not stop them.

## Windows and macOS: the same product

Decided 2026-11-11. Windows was built on 2026-11-12, below. macOS is still only the roadmap.

Windows and macOS get the same Rust binary and the same contract: accept a pushed job or poll for one, enforce slots and a timeout, keep history, call back. It is not a separate client.

On macOS a job is a container, as on Linux.

On Windows a job is a container too, inside WSL2. The 2026-11-11 idea of a script mode, where the binary downloads a script and runs it with no container around it, is deferred: it needs an integrity answer (sha256 or a signature) that nobody has given, and the owner chose WSL on 2026-11-12. [ROADMAP-windows-macos.md](history/ROADMAP-windows-macos.md) keeps the idea and its open questions.

## Windows is the Linux service inside WSL2

Decided 2026-11-12. The owner's Windows machines are lent by clients and only pull work; nothing is pushed to them.

Docker on Windows 11 is either Docker Desktop or Docker Engine inside a WSL2 distribution. Docker Desktop needs a licence above a company size, is installed per user, and would make the `.exe` a second Docker client. The choice is Docker Engine inside a distribution of our own, named `shutup-and-run`, imported from the Ubuntu 24.04 WSL rootfs that Canonical publishes with a `SHA256SUMS`. The Linux musl binary runs inside it unchanged. The `.exe` (`src/wsl.rs`) is a supervisor: `wsl install` provisions the distribution, `wsl doctor` checks it and runs one container, `wsl serve` keeps the service up and restarts it with backoff, and a scheduled task runs `wsl serve --background` at logon. The distribution mounts no Windows drive and has interop off, so a container, and the token holder, see only the VM.

The listener stays on, but on `127.0.0.1:8787` inside the distribution with `http = true`: the doctor and a shell use it, nothing outside can. The API token for it is generated at install and written beside the poll token in `/etc/shutup-and-run/env`, mode 600, inside the distribution. Neither token is passed on a command line.

The `.exe` downloads the musl binary of its own version from the GitHub release, so the two halves never disagree about the poll contract, and checks it against that release's `SHA256SUMS`. `install.ps1` does the same for the `.exe`. The release carries both binaries and one `SHA256SUMS`.

The costs. The service runs only while the installing user is logged on; a service account or a stored password would need administrator rights and was not worth it for the first version. `wsl stop` terminates the VM, so the containers end with it (after a 10 second grace since v0.2.0), unlike a Linux server where the service and the containers are independent. The rootfs is a 340 MiB download and `apt-get install docker.io` runs on the client's machine. The `.exe` is not code signed, so SmartScreen warns once. And CI can build the `.exe` but cannot run WSL2 on a GitHub runner, so the install path is tested by hand on a Windows 11 machine, not by a workflow.

## One instance, by a file lock

Decided 2026-11-12, for v0.2.0. A second `serve` used to run until its bind failed, after it had already reconciled and started polling, and with another port it kept running. On Windows a second supervisor restarted its failing service forever.

The service now takes an exclusive lock on `jobs.lock` beside the history file before it touches Docker, and the Windows supervisor takes one on `%ProgramData%\shutup-and-run\supervisor.lock`. A second start says so and exits 1. The OS drops the lock when the process dies, so nothing goes stale. It is `File::try_lock` from the standard library, which raised `rust-version` to 1.89.

The cost: the lock follows `history_path`. Two services with two configs and two history files on one Docker daemon are still possible, which is what `scripts/accept.sh` does on purpose.

## Windows for v0.2.0: what was left out

Decided 2026-11-12. This is an internal tool, and the Windows half cannot be tested in CI, so only what keeps a lent machine predictable went in.

- `wsl install` without `--poll-url` installs an idle worker: no token, no poll, the smoke image as the one allowlist entry, and the doctor as the only container.
- `wsl stop` stops the service and runs `docker stop -t 10` on our containers inside the distribution before it terminates the VM.
- The logon task's battery and 72 hour defaults are turned off with `Set-ScheduledTask` after `schtasks /Create`. It is a soft step, because it has not run in CI.
- No tray icon. It would be a window message loop in `unsafe` Win32 that no workflow can run. `wsl doctor` and `wsl logs` answer "is it working".
- No grace at sign-out or shutdown (v0.2.3 added three seconds of it, see "The Windows worker shows no window"). Windows gives a process about five seconds there, and catching it needs the same hidden window. The job is killed, its row is closed at the next start with its exit code, and the callback is sent; there is no separate `reason` for it. Tasks sent to a lent machine must be safe to run twice.

The cost is that the person at the machine sees nothing on screen, and a job cut by a shutdown looks like a job that failed.

## Windows shell fallback when the .exe cannot run

Decided 2026-11-12. Some client PCs have no virtualization, so WSL2 cannot start and `shutup-and-run.exe` cannot run. [`scripts/windows/sar-launcher.bat`](../scripts/windows/sar-launcher.bat) is that case: `cmd` downloads a Python script and helpers from a URL the operator sets, caches them, takes a lock file, and runs the script.

It is not the script mode deferred above. The binary still does not download or run a script. This file does not speak the HTTP API, does not use the allowlist, and does not check a checksum. The integrity requirement in [ROADMAP-windows-macos.md](history/ROADMAP-windows-macos.md) still stands before any of that behavior moves into the binary. Use HTTPS and a host you control.

A lock younger than `LOCK_TTL` minutes counts as held (exit 2) and is not deleted. An older lock is stale and is replaced. The file does not record a PID, so a crashed run is abandoned only when the lock ages out. Every exit after the lock was taken deletes it. CI cannot run `cmd.exe`. [`scripts/windows/check-sar-launcher.py`](../scripts/windows/check-sar-launcher.py) checks that the file stayed ASCII, CRLF, and in that shape.

The cost is remote code execution with no integrity check, on a machine whose user can already read anything the script writes, and a second Windows path that is easy to confuse with the product.

## Docker in the Windows distribution is started by systemd

Decided 2026-11-12, for v0.2.1. The first install on a real Windows 11 machine stopped at step 4. `/etc/wsl.conf` had `[boot] command = "service docker start"`, and the install ran the same command after apt. Ubuntu 24.04's `docker.io` ships a systemd unit and no init script, and the distribution had no systemd, so nothing could start `dockerd`. The error blamed apt and printed the first line of its output, which was the part that had worked.

`/etc/wsl.conf` now says `[boot] systemd = true`, the install runs `systemctl enable --now docker` and waits for `docker info`, and the serve script uses `systemctl start docker`. That is how the Linux server starts Docker too. The service itself is still run by the Windows supervisor, not by a unit: the supervisor is what restarts it and holds the log. A failed step now prints the command and its last 20 lines.

The cost: systemd in WSL needs WSL 0.67.6 or newer (`wsl --update`), and it is a few more processes in the VM. The install says so when `/run/systemd/system` is missing.

## The logon task is registered for one user, without an administrator

Decided 2026-11-12, for v0.2.2. On a real Windows 11 account that is not an administrator, step 7 failed with "Access is denied". `schtasks /Create /SC ONLOGON` makes a trigger for any user's logon, and that needs an administrator even with `/RL LIMITED`.

The task is now registered with `Register-ScheduledTask` and a logon trigger tied to the installing user, which a standard user may create for themselves. The same call carries the settings that used to be a second, soft step (no battery rule, no 72 hour limit, ignore a second instance). `schtasks /Run` still starts it. `shutup-and-run wsl task register|remove` runs just that step, so CI and a Windows Sandbox can test it without WSL.

`install.ps1` ended a task that might not exist with `schtasks ... 2>$null`. Under `$ErrorActionPreference = "Stop"`, Windows PowerShell 5.1 turns that stderr into an error, so an update on a machine without the task stopped before it replaced the `.exe`. It goes through `cmd /c` now.

The cost: the install depends on the ScheduledTasks PowerShell module, which Windows 11 has. CI's runner is an administrator, so the non-administrator path is only tested by hand, in `tests/windows-sandbox`, which cannot run WSL2.

## The Windows worker shows no window

Decided 2026-11-12, for v0.2.3. On a real PC the logon task opened a Windows Terminal window titled `wsl.exe`, and closing it killed the worker. The `.exe` is a console program. The task started it with a console, `--background` detached from that console, and the `wsl.exe` child, a console program left with none, was given a new one.

Three things changed. The task's action is `conhost.exe --headless <exe> wsl serve --background`, which the owner tested: the process has a console and nobody sees it. Every child process is created with `CREATE_NO_WINDOW`; their output was already piped. And `--background` no longer detaches, because the console is now what delivers the sign-out and shutdown events: on those the supervisor stops the service and gives the containers SIGTERM and three seconds, inside the five Windows allows.

The `.exe` stays one console program. A GUI-subsystem build, with `AttachConsole` for the command line, was weighed and left out: PowerShell and cmd do not wait for a GUI program and do not set `$LASTEXITCODE` for it, which would break `install.ps1`, the doctor's exit code and CI. A second, GUI binary would be one more release asset and checksum for the same result. There is still no tray icon.

The cost: `conhost --headless` is not a documented switch, though Windows Terminal and others rely on it. The session-end handler cannot be tested in CI, and five seconds is what Windows gives, so a job that needs longer to finish cleanly still does not get it.

## The Windows .exe links the C runtime statically

Decided 2026-11-12, for v0.2.3. In Windows Sandbox the `.exe` exited with `0xC0000135` and printed nothing: it imported `vcruntime140.dll`, which comes with the Visual C++ Redistributable and is not on a clean Windows 11. The owner's PC and the CI runner both have it, which hid this.

`.cargo/config.toml` sets `+crt-static` for `x86_64-pc-windows-msvc`. CI reads the built file and fails if it mentions `vcruntime140` or `msvcp140`, and checks that its PE subsystem is console. `install.ps1` now runs `--help` after installing and reports an exit code in hexadecimal with a hint.

The cost is a slightly larger `.exe`.

## A local status page, off by default

Decided 2026-11-12, for v0.2.3. The person at a lent PC, and support asking them for a screenshot, need to see whether the worker is running and whether the PC may be turned off. The owner asked for a page at `http://127.0.0.1:8787/`.

`status_page = true` adds `GET /`: state, slots, the last job (image, status, reason, exit code, age), the machine's name and the version, with one button that pauses or resumes taking work, which is the drain flag. No token, env or log is on it. The Windows install turns it on; a Linux server leaves it off.

It is the one thing on the port without the bearer token, so it is fenced: the socket peer must be loopback, the `Host` header must name loopback, and the button's POST must carry the page's own `Origin`. Otherwise it is a 404 or a 403, and it never counts as an authentication failure. `/favicon.ico` is answered too, because a browser asks for it by itself and three unanswered asks would ban the machine's own address.

The cost: "every route requires the token" now has an exception, and "no web UI" has one page. Anyone who can open a browser on that machine can pause the worker, which the person lending the PC could already do. Do not turn it on behind a reverse proxy on the same host that forwards `Host: localhost`.

## A status file beside the page

Decided 2026-11-12. Scripts on the machine need the same answer as the status page without opening HTTP. The page and `status.json` are built from one snapshot: slots, whether new work is refused, the running job ids, and the last job.

On Linux the service writes it next to the history file (`/var/lib/shutup-and-run/status.json` by default) at least every 30 seconds and within a second of a change, as a temp file renamed over the previous one. A graceful stop writes `stopped` last. The directory stays root-only, like the history file.

On Windows the distribution does not mount the Windows disk, so the service cannot write `C:\ProgramData`. The supervisor copies each status line from the service into `C:\ProgramData\shutup-and-run\status.json`. When the service or the distribution is gone, the supervisor writes `failed` and the reason itself. `wsl stop` and the end of the Windows session write `stopped` after that, so the file does not stay on `failed`.

The cost: a reader that looks only at `state` will trust a dead process until it also checks `updated_at`. Older than 60 seconds means dead. The Windows file lags the service by whatever it takes the log line to arrive, and the supervisor log gains one JSON line per rewrite.

## The poll body names the worker

Decided 2026-11-12. The poll used to send `{}`; the server told machines apart only by their bearer token.

With Windows workers spread across clients, one URL serves many machines and the server wants to know who is asking before it chooses a task. The body is now `{"worker": ..., "os": ..., "free_slots": n}`: `worker_name` (default: the hostname), `worker_os` (default: the build OS; the Windows worker says `windows`), and the slots the machine could fill. Nothing else: not the config, not the history, not a token. A server that ignored the old `{}` ignores this too.

The cost is a contract change for anyone who validated the body as empty, and two more config keys.

## The poll body says what the machine is, and the server enrolls it

Decided 2026-11-12, for v0.2.0. The owner's Linux machines are his own. The Windows machines are clients' PCs that he sets up over remote access and leaves running, so they are not trusted, and the queue must know a machine before it serves it.

The body grew from three keys to eight: `worker`, `os`, `arch`, `version`, `max_slots`, `free_slots`, `cpus`, `memory_bytes`. That is identity and capacity. Still no config, token or history. There is no IP in it: inside WSL2 the worker sees a private address, and an untrusted machine could claim any address, so the server reads the public one from the connection.

Enrollment is the token. `wsl install` with a URL and no `SHUTUP_AND_RUN_POLL_TOKEN` keeps the token already in the distribution or makes a random one. The poll URL sees an unknown token, records a pending machine, and refuses until the owner approves. A `401` or `403` is logged as "not approved" and backs off like any poll error. There is no separate register call and no new state on the worker.

The cost: anyone who knows the poll URL can create pending records, so the server must rate-limit them and must never answer an unapproved token with a task. A token made on the client's PC is readable by that client; it identifies the machine, it does not prove who is using it. And the poll contract changed again for a server that validated the body strictly.

## A poll answer may be a manifest URL

Decided 2026-11-12. A poll answer is a task inline, or `{"manifest_url": "..."}`. The machine fetches that URL once with a `GET` and the body must be a task in the same shape as `POST /v1/jobs`. A manifest cannot point at another manifest, so there is one hop, never a chain. Same 64 KiB cap, no redirects, same validation.

The poll token is sent with the manifest request only when the manifest is on the same scheme, host and port as `poll_url`. A manifest on object storage or a CDN is fetched without it, so the worker's token does not land in a third party's access log. The orchestrator that wants a private manifest serves it from its own origin.

The cost is a second request per task and one more URL the operator's orchestrator is trusted to choose.

## `poll_any_image`: no allowlist on a machine with one source of work

Decided 2026-11-12. The owner's Windows workers run whatever the orchestrator names; keeping an allowlist on each client machine in sync with the orchestrator was work with no reader.

`poll_any_image = true` makes a polled task's image whatever the poll answer says. It applies to a task from `poll_url` only; a pushed job is still matched against the allowlist, which may now be empty, and then matches nothing. The image name is still validated. The flag needs `poll_url`, so it cannot be set by accident on a push-only server. The allowlist matcher itself is unchanged: there is no wildcard entry, and `repo` still does not allow `repo-evil`.

The cost is that on such a machine the orchestrator, not a file on the lender's disk, decides what runs. That is said in [CONVENTIONS.md](CONVENTIONS.md), and the Windows installer turns the flag on.

## A re-install on Windows replaces the running service, and proves it

Decided 2026-11-12. Two defects from re-installing on real PCs.

`wsl install` on a machine that already had a worker could end with the old service still running on the old config. Ending the scheduled task did not always end the supervisor (one started by hand in a terminal is not the task's), the supervisor restarted the old service in the middle of apt, and that service was still there after the new files were written. The new supervisor then found the lock taken and left. The doctor's `service` line was soft, so the install said `done`.

And the install makes a new API token every time. The doctor read it from the new env file and asked the old service for `/health` with it, up to 20 times. Three refusals ban an address for 48 hours, the address was `127.0.0.1`, and the ban is in SQLite, so it outlived the restart that would have fixed everything else.

The install now takes the supervisor's own lock after ending the task and holds it until step 7. Halfway through the wait it runs `taskkill` on every other `shutup-and-run.exe`; if the lock still cannot be taken it stops with an error before step 3. Before step 6 writes the config and env, the service inside the distribution gets SIGTERM and the install waits until no such process is left. After step 7 the service must answer the new token within 60 seconds, or the install fails: the token is new with each install, so a service that accepts it was started after the files were written. The doctor asks until something answers and stops at the first `401` or `403`, with a line that says which it was and what to do. And step 6 runs `shutup-and-run bans lift 127.0.0.1` inside the distribution, for a machine an earlier install had already locked out.

The ban rule itself did not change. Loopback is not exempt, the count and the 48 hours are the same for every address, and the lift is the documented `bans lift`, run as root inside a distribution whose listener is on localhost. A test starts the real router with the default limits and checks that a doctor with the wrong token is one failure, that the right token still works after it, and that three wrong ones still ban.

The cost: a doctor run against a service with an older token is still one counted failure each time, so three such runs in a row, with no success between them, ban the address. The doctor now says to restart the service, and the next install lifts the ban. A re-install ends the jobs that were running, as before: step 3 restarts the distribution. `taskkill` by image name also ends a `shutup-and-run.exe` doing something else, a doctor in another terminal for instance. None of the `wsl.exe`, `schtasks.exe` and `taskkill.exe` steps can run in CI.

## The contract is a document, schemas, and tests that hold them to the code

Decided 2026-11-12. An orchestrator had to be written by reading `src/api.rs` and `src/poll.rs`.

[INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md) is the specification, and `docs/schemas` holds JSON Schema Draft 2020-12 for the job, the poll request, the poll answer, the manifest and the job result. They describe what the runner did already. Nothing in the API changed: no `schema_version`, no register call, no new field. `src/contract.rs` sends every example file under `docs/schemas/examples` through the real router, poll parser and callback, checks what the runner emits against the schemas, and for a list of invalid bodies checks that the schema and the runner both refuse them.

Limits found on the way are listed in the document and were left as they are: a polled task is never acknowledged, a busy worker is silent, a lost callback cannot be asked for again in pull mode, and a draining machine answers `503` before it looks up a `job_key`. Each would be a contract change with its own record here.

The cost: `jsonschema` is a development dependency, about forty crates that the release binary does not link. A change to an answer or to a validation rule now has to change a schema, an example and the document in the same patch, which is the point.

## One config file, an agent CLI, and a page that edits

Until 0.2.4 the rule was "no web UI beyond one status page", and a Windows worker's config changed only by installing again. That stopped fitting how the product is used. The machines are clients' PCs, set up and repaired remotely, and now mostly by an AI agent. The poll URL changes often, because it carries a per-user filter. An agent that has to re-run an installer, or edit a TOML file inside a WSL distribution, or ask a person, is slow and makes mistakes. And a person who knows the project had no way to look at or change a setting without a terminal.

So the premise changed, narrowly:

- **One file.** `config.json` holds every setting of a machine, both tokens included, mode 600. With it there is no environment on top and no second file. `docs/schemas/worker-config.schema.json` documents it, and a test keeps the schema and the code's key list equal. A `config.toml` machine keeps working as before and is not converted; `poll_token` stays out of TOML, which is a file people commit, while `config.json` is machine state the tool writes.
- **Never down for bad config.** Every write validates the whole config first with the service's own rules, so nothing invalid is saved. A file damaged another way (a power cut, a hand edit) falls back to the copy made by the last save, then to built-in defaults that idle, and the page, `status.json` and the doctor say so.
- **Apply without a service manager.** `config apply`, and Save on the page, make the service stop as it does on SIGTERM and then exec itself. The pid stays, so systemd and the Windows supervisor see nothing, and containers are left alone as in any restart.
- **A CLI for agents.** `config show|get|set|unset|validate|apply|reset|keys`, `status`, `doctor`, `pause`, `resume`: no questions, `--json`, exit codes 0/1/2/3. On Windows the `.exe` forwards them into the distribution, so there is one implementation. The doctor reads files and the job history and opens one TCP connection to the poll URL's host; it sends no token anywhere, so it cannot ban the machine or enroll it. Each failed line has a `fix`. `doctor --report` prints a report with secrets masked and a prefilled new-issue URL, so no GitHub login is needed on the machine.
- **The page edits.** Still loopback only, still one page family under `/` and `/local/`. Everyday keys are open: `poll_url`, `poll_interval_secs`, `max_slots`, `worker_name`, and pause. Dangerous keys ask for HTTP Basic credentials (`admin`/`admin` until `config set admin_password`): `allowlist` and `poll_any_image` decide which images run; `default_timeout_secs` and `max_timeout_secs` bound how long a job holds the PC; `token` opens the API; `poll_token` is the machine's identity at the queue; and the admin login itself. `listen`, TLS, paths and the rest are CLI only: a wrong value there takes the page itself away. A form reads only its own group's keys, so the open form cannot carry a dangerous one. The login is a BIOS password, not security: the PC's user can read the file. The page is in English or Portuguese, never both; a link switches, a ten-year cookie remembers, and the browser's language is the default.
- **A pause does not outlive a restart where the page is on.** A pause forgotten before a reboot or a re-install left a machine lending nothing. With `status_page` the flag is cleared at start. Without it (a Linux server) the drain flag persists, as the Drain record says.
- **Factory reset.** A client's PC loses power, disk and network at any time. `config reset` rewrites the config (tokens and identity kept when readable). `wsl reset` deletes and rebuilds the distribution; the config returns from a copy the supervisor keeps in `%ProgramData%`, so the machine keeps its poll token and needs no new approval. `--factory` forgets that too. A re-install keeps the config and changes only the options given.

What it costs. The tokens are now in a file a re-install does not rotate, on a machine whose user could always read them. The page is more code on a port, guarded by loopback, Host and Origin checks, and its "login" must never be mistaken for a control. A changed port needs the desktop shortcut rewritten, which `config apply` does on Windows. Linux gets the CLI and the page only with `config.json`; `install.sh` still writes `config.toml`, and there is no converter. Lease, heartbeat and idempotency are not part of this.

## A shared PC: limits on every job, and no job into a full machine

A Windows worker is a client's everyday computer, and a job used to run there with no limit unless the task named one. One browser job could take all the memory of the WSL2 VM, and the VM half the PC's RAM. The rule now is that the person at the PC comes first and throughput second.

There are three layers, and each is something that already existed. The WSL2 VM is bounded by `.wslconfig` (40% of the RAM, half the processors). Each container is bounded by Docker's own `NanoCpus`, `Memory` and `MemorySwap`, which the runtime already set when a task asked: the `shared-pc` profile gives a default and a ceiling (`max_job_cpus` 1, `max_job_memory` 2g). And a job is not admitted while `MemAvailable` or the free disk is under a floor (`min_free_memory` 2g, `min_free_disk` 5g), checked inside the same lock that counts slots.

- **One figure is both the default and the maximum.** A job that names nothing gets the machine's limit, and a job may ask for less. Two keys per resource (default and maximum) would be a second thing to get wrong for no case we have.
- **A request above the limit is refused, not cut down.** A browser given half the memory it asked for fails later and in a stranger way. A `400` with the limit in it tells the sender now.
- **The profile is the default on Windows only, by `worker_os`.** A worker installed before this gets the limits when its binary is replaced, with no config change. A Linux machine is the owner's server and keeps running as before unless `resource_profile = shared-pc` is set. The cost: a Windows worker whose tasks asked for more than 1 CPU or 2g starts refusing them after the upgrade, until the tasks or the keys change.
- **Memory defaults shrink on a small machine**: half of `MemTotal` under 4 GiB. An 8 GiB PC gives WSL2 about 3.2 GiB, and a 2 GiB job plus a 2 GiB floor would never start there.
- **A pull worker that is short does not poll.** The poll body stays at its eight keys and the protocol has no "busy" answer. Not asking is what a full worker already did. It cannot claim a task and then drop it, except in the one round trip between the check before the poll and the check at the start.
- **`.wslconfig` is the user's file.** The install writes it only when it does not exist and the PC has no other distribution. Otherwise it reports, and `wsl limits --apply` is the explicit step: it replaces two keys, keeps every other line and leaves a `.wslconfig.bak`. Nothing runs `wsl --shutdown`, which would stop the user's other distributions; the doctor says `not in effect yet` until WSL restarts by itself.

What it costs, and what it is not. The free-memory figure is the VM's, not Windows': the PC can be short while the VM looks fine. It is read once, at admission, not while the job runs. Disk and network use are not limited. There is no idle detection, no monitor, no resizing, and no job is killed for pressure; each of those is a daemon and a policy this project does not want yet. The four size keys are strings (`"2g"`, `"1"`) so the CLI and the file read the same, which makes `max_job_cpus` a quoted number in TOML.

## Certificate passthrough: the owner's key, to every job or to none

Some of the work these machines do is signing with the client's own A1 certificate, which lives on the client's PC and must not live on the orchestrator. The request was explicit: when the owner enables it, every container gets the certificate and the password, with no per-image list.

- **It is a machine setting, never a request field.** A request still cannot set a mount. `StartSpec.binds` is filled only by `certificate::stage`, from two fixed files to two fixed paths, read-only. The orchestrator cannot turn it on, and never receives the certificate or the password.
- **No per-image list.** A list would look like a control and be one only as strong as the orchestrator that picks the image, which on a Windows worker is already trusted with `poll_any_image`. Saying "every job" is the honest description, and the owner confirms exactly that sentence.
- **An imported copy, not a mount of the original.** The WSL2 distribution mounts no Windows drive, by an earlier decision that keeps containers away from `C:`. So the supervisor or the browser reads the file once and the service keeps a copy. The requirement to mount the original read-only is met in spirit: the original is never written, and the container's view is read-only. It costs a second copy of the key on disk.
- **The password is a 600 file beside the config, not in the Windows credential store.** The service that needs it at every job start runs as root inside WSL, where DPAPI does not reach, and the supervisor would have to hand it over at every start and keep it in memory. The PC's user is root in that distribution either way, so the store would add a moving part and no protection against the one person who could read it. It is kept out of `config.json` so that `config show`, the page, the backup copy on the Windows side and every report cannot carry it.
- **Per-job copies under `/run`.** A container that does not run as root has to read the files, so they are mode 444 inside a directory only root can enter, one directory per job, deleted at the job's end. Binding the stored 600 files directly would fail for exactly the browser images these jobs use.
- **openssl, not a crate.** Parsing PKCS#12 and X.509 in the binary would add a cryptography dependency tree to check a file a few times a year. The `openssl` program is already on every machine the service runs on (the Windows install now names it). The demo signs with it inside `python:3.12-slim` and verifies with it outside the container.
- **The demo's claims are small on purpose.** `demo sign` produces `adbe.pkcs7.detached` and verifies the digest and the signer's key. It does not build PAdES, does not judge the chain, and does not mention ICP-Brasil as satisfied.

## First-run commands reuse the worker's own path

`demo`, `job validate` and `config check` exist so that a person or an agent can prove a machine works before an orchestrator is wired to it. Each could have been a shortcut around the worker. None is.

- `job validate` calls `launcher::check_request`, the function `launch_from` now also calls. There is one copy of the rules. A test sends the same bodies to both and requires the same verdict.
- `demo` builds a `Launcher` on the machine's Docker with the machine's settings and a history file in a temporary folder. The allowlist, the limits, the slots and the memory check apply. An image that is not allowed fails the demo with the command that allows it. The worker's own history and config are not opened for writing.
- `config check` is the doctor's config and Docker checks plus four that need no running service. It writes nothing; storage is asked of the kernel with `access`.
- Diagnostic codes are a field added to each check. `name`, `status`, `detail`, `fix` and the exit codes are as they were.

The cost: a demo container carries the worker's label, so a running service counts it against `max_slots` for the seconds it lives, and a service with pruning on could remove it first.

## The poll interval has a floor of 30 seconds

`poll_interval_secs` could be set to 1. The poll URL is one server for every worker, most of them clients' PCs configured by someone else, and a few machines at 2 seconds are a flood the server did not ask for. From 0.2.8 the minimum is 30 seconds and so is the default (it was 15). It is one constant, `config::MIN_POLL_INTERVAL_SECS`.

- **Loading never fails on it.** A config written by an older release with a lower value still starts the worker, which polls every 30 seconds and says so: a `POLL_INTERVAL_RAISED` warning in `doctor` and `config check`, a `warning` in `config validate`, and `effective` in `config show`. Refusing to start would turn an upgrade into an outage on a PC nobody is sitting at.
- **Writing a lower value is refused**, exit 3, by `config set`, the page and the install option, and the file is left as it was.
- **The service does not rewrite the file.** `config.json` is written only by `config::save_json`, on a person's or an agent's command, and a service that edits its own config at start is a second writer with no one to report to. The migration happens at the first write instead: a save that finds the old low value still in the file raises it to 30 in that same write, and so does a re-install. Without that, an old install could not change any other key until someone fixed this one.
- **It costs throughput.** A worker takes one task per poll, so a machine with four slots fills them in two minutes, not eight seconds. That is the trade the owner asked for. Rate limiting stays the orchestrator's job; this only removes the easy way to cause the problem.

The tests paid for it too: the smoke test's poll check and the mock cycle now wait for real 30 second polls, about two more minutes of CI.

Two fixes from the first run of 0.2.7 on a real PC ride along. An install whose poll URL does not answer at that minute ends with 0 and a note, because everything the install does on the PC worked and the URL is another machine. And the desktop folder is read from PowerShell as base64 of UTF-8: printed as text it came through the console code page, and `Área de Trabalho` became a folder that does not exist.

## Hints, a jobs command, a poll right after a job, and a masked query (0.2.9)

The worker goes to the PCs of the clients of a petition-filing service. Whoever installs and supports it is an AI that may have a shell or may only tell a person what to type, and the container posts its result to the service itself, so the worker's side of "did it run?" is all there is to ask the machine.

- **A `hint` beside every code.** Every failure of the CLI and every check that is not ok carries `hint`: one short next step with the command, in `language` (`en` or `pt`, a config key). `fix` stays: it is the exact command for this machine, in English. The catalogue is one table in `src/hints.rs`; a test finds every code-shaped string in the sources and fails when one has no hint, and another keeps `docs/FOR-AGENTS.md` equal to it. A failure with no code of its own gets one from its exit code (`USAGE`, `INVALID_VALUE`, `FAILED`).
- **`jobs`** reads the SQLite history that was already there. It prints when, how long, the exit code and one sentence of why, and never the env, command, callback, key or logs. The history gained a ceiling of 500 finished rows beside `history_days`.
- **A poll right after a job ends**, when a slot is free, so a queue drains without 30 seconds of idle between tasks. It is one ordinary poll: "nothing" is followed by the interval, a failed poll (429 included) keeps its backoff, and a job that never started does not trigger it, so a task whose image cannot be pulled is not asked for in a loop. One second at least separates two polls.
- **The query of the poll URL is masked.** It pairs the machine with a person (a tax id, an e-mail, a key). 0.2.5 said it was not a secret and showed it; it is still not what approves a machine, but it identifies someone, so `config show`, `config get`, the page, the doctor, the report and the poll error print `***` for its values. `--reveal` shows it. The page's form shows the masked URL and keeps the real one when it is sent back unchanged.
- **`config check` asks the poll URL once**, with no token and `free_slots: 0`, so that a 404 is not called reachable. A request that could be answered with a task would lose that task, which is why it carries no token.

The cost: `config get poll_url` no longer prints the usable URL without `--reveal`, which a script written for 0.2.5 may depend on. A poll server now sees one request with no token per `config check`, and more polls from a busy machine than two a minute.

## One next step per code, and a release without a hand-pushed tag (0.2.10)

- **`fix` and `hint` were two sentences for one thing.** 0.2.9 added `hint` beside `fix`: `fix` was written where the check was, in English, with the machine's own detail; `hint` came from the catalogue, in the configured language, without it. Now there is one: the catalogue's sentence, and a check hands it the one detail it needs (the address to unban, the image to allow, the slot count that fits), which fills the `{}`. The JSON still has `fix`, with the same text as `hint`, so a reader of 0.2.8 keeps working; the text output has only `hint:`. The cost: a few `fix` texts were longer than the hint that replaced them.
- **One language setting.** The page followed a cookie and the browser, the CLI followed `language`. The page now opens in `language` unless the person pressed its button, and `wsl install --language pt` sets the key.
- **`last_poll_at` and `last_poll_status`** in `status.json`. "Is it asking for work?" could only be guessed from `poll_error` being null. Only a request that was sent counts.
- **The doctor asks the poll URL itself when no service is running** to say how its polls go, with the probe of `config check` (no token, no free slot).
- **Unit tests run as a Linux server on every platform.** With no `worker_os`, a test's machine is `linux` (`cfg!(test)` in `config.rs`). Twice a fixture that named no OS took the Windows defaults on the Windows runner and failed there only.
- **The release workflow runs when `Cargo.toml` on `main` has a version with no release**, creates the tag and publishes. Tags were pushed by hand, from the owner's machine, after every merge. The cost: merging a version bump publishes, so the bump is the decision to release.

## Idle wait, a shutdown question, interrupted jobs and callbacks that are kept (0.2.11)

The worker is on shared Windows PCs with 8 to 12 GiB, running one container of about 1.3 GiB that files documents with a browser. Four things the owner asked for, each on something that was already there.

- **`min_idle_secs`, off by default.** The record for 0.2.6 said "no idle detection". It was the daemon that was refused, and there is still none: the Windows supervisor, which was already running in the person's session, reads `GetLastInputInfo` and writes one line every ten seconds to the stdin of the service it started, which was `NUL` until now. The service keeps the last line and compares two numbers at admission, beside the memory and disk reads. No file crosses the WSL boundary and the service never calls Windows. A feed older than 45 seconds is forgotten and the wait is dropped: a supervisor that hangs must not park the worker. A running job is never stopped when the person comes back. The cost: "idle" is keyboard and mouse only, so a film counts as idle; a push to such a machine can now be answered `503` `user active`; and on Linux the key is accepted and does nothing.
- **Windows asks before it ends a session with a job running.** The supervisor creates a top-level window that is never shown and answers `WM_QUERYENDSESSION` with no, and a reason, while the last status line of the service says a job holds a slot. Windows then shows its own screen, and the person cancels or goes on. The answer reads one atomic flag: nothing in a window message calls WSL or Docker. The jobs are stopped only at `WM_ENDSESSION` with the session really ending, so a cancelled shutdown costs nothing. Loading user32 means Windows no longer sends this process the console's logoff and shutdown events, which is how the supervisor heard them before; the console handler stays for a closed console. The cost: "the worker never shows a window" now reads "never shows one on screen"; a forced shutdown, a power cut and "shut down anyway" still end the job; and the status line is about a second old, so a job accepted in that instant is not protected.
- **`interrupted` is a reason.** After a restart the service already closed the rows whose containers had stopped and sent their callbacks, as `exited` with a `null` or non-zero code, which an orchestrator could not tell from a job that failed by itself. Now a job whose container is gone, or that was found stopped with a non-zero code when the service started, ends as `interrupted`. A non-zero exit the service saw happen is `exited`, as before, and so is an exit `0` found after a restart. Nothing is started again: the orchestrator decides. The cost: a job that failed by itself in the seconds the service was restarting (a config save, an upgrade) is `interrupted` too, with its own exit code; and a caller that matched `reason == "exited"` with a `null` code to mean "gone" has to match the new value.
- **A callback nobody answered is kept.** The three quick tries were all there was, and a PC that comes back from a shutdown often has no network yet, which is exactly when an interruption is reported. The job's row gained one column, `callback_state` (`pending`, `delivered`, `failed`); the maintenance loop that already runs sends each pending one again once a minute, for one hour after the job ended, then gives up. No second table, no queue, and the body is the stored job, so a retry cannot say something else. The cost: a receiver can get the same body more than twice, up to an hour late, where before it got it within twenty seconds or never.
- **"Computer resources" on the local page** shows what was read and nothing else: the PC's processors and memory from the supervisor's feed, the VM's from `/proc/meminfo`, the limits from the config, slots, idle time, whether a job could start, interrupted jobs and callbacks. The CPU and memory a running container uses are not there: Docker's stats call takes about a second per container, and the page would need a sampler to show it.

## Smoke test against a running instance

`scripts/accept.sh` starts its own instance. `scripts/smoke.sh` tests one that is already installed, through the API only, with the URL and token from the environment. It is safe on a live machine: its jobs echo and sleep under a short `timeout_secs`, it undrains what it drained, and it sends wrong tokens from `127.0.0.2`, never from the caller. What it cannot do from where it runs, it skips and says why.

CI runs it twice: after `accept.sh` on the same instance, and against a service that `install.sh` installed from a local copy of the release assets. The release workflow runs it a third time after the real one-line install.

The cost is that the instance must allowlist an image for the test. The owner chose two: a small Python image built from `examples/smoke-image` and published as `ghcr.io/nailtongomes/shutup-and-run-smoke`, which is the default, and Docker's `hello-world`, which has no shell and so runs a reduced set. A worker image of your own works too if it has `sh` and `sleep`. There is no cancel call in the API, so cleanup is waiting for the test's jobs to end.

## The name

The owner named it `shutup-and-run`. It is the whole product: send a job, get a container, or get a refusal. Earlier nautical names (`berth`, `kedge`, `cleat`, and others) were already used by other Docker tools.

## The doctor says whose fault it is (0.2.12)

**Context.** On a client's PC the worker ran `hello-world` and served its page while the configured poll URL answered 404. The doctor said `"ok": false` and "something is wrong", and an agent reading that went looking for a fault on a machine that had none.

**Decision.** `doctor --json` and `config check --json` gain three fields computed from the checks they already had: `worker_ready`, `poll_endpoint_ok` (true, false or null) and `poll_endpoint` (`ok`, `error`, `disabled`, `not_checked`). `ok`, the exit codes and the check codes do not change: a poll URL that answers 404 to the service is still exit 1. The text output, when `poll` is the only failed check, ends by saying the worker is ready and the fault is at the poll URL. `tests/poll-mock/cycle.sh ... one` is the flow an integrator needs to see once: one task, the callback with its `job_key`, and a second offer that starts nothing.

**Cost.** `worker_ready` is "no check but `poll` failed", so a paused worker, or one short of memory, is `true` with a warning beside it. The word for the poll URL is in two fields, a boolean for a quick `if` and a string for why it is null. The one-task run takes a minute and a half of CI, because the 30 second poll interval is not shortened for tests.

## The owner's computer comes before the job: assessment, consent, incidents (0.2.13)

**Context.** The shared-PC profile already capped every container and made a new job wait for free memory and disk. Four things were missing. The free-memory read was the WSL2 VM's, so a Windows PC out of memory looked fine from inside. A reading that failed counted as fine. Nothing looked at the processor. And a 2-processor, 5 GB PC started jobs exactly like a 16-core one, without its owner ever being told what that costs. A container killed for memory was "exit 137", the same as a `docker kill`, and the next task could do it again at once.

**Decision.**

- `src/safety.rs` assesses the machine at every admission under `shared-pc`, from reads that were already there (`/proc/meminfo`, one `statvfs`) plus `/proc/loadavg` and, on Windows, three more fields on the supervisor's line: the PC's CPU use (`GetSystemTimes`, the difference between two lines) and the free space of the drive that holds the WSL2 disk (`GetDiskFreeSpaceExW`), beside the memory it already sent. The answer is healthy, warning or blocked. Critical lines latch until a recovery line, so admission does not flap.
- Blocked is mandatory. The thresholds are constants, not config keys: on a client's PC the operator who can edit the config is not the person the limit protects.
- A missing reading is never healthy. One the worker takes itself (memory, disk, load) blocks; the Windows side going quiet is a warning, because the VM's own readings still stand and a supervisor that hangs must not park the machine with no way out for its owner.
- A warning needs the owner's consent, once. It is stored in the history's `meta` table with the notice version, the codes it covered, the time and the channel, and it is asked again when a warning appears that was not covered or the notice changes. It is given on the local page or at a terminal, by a person; `--json`, a missing terminal, the API, the poll URL and the config cannot give it, and answer `AUTHORIZATION_REQUIRED` instead of waiting. The page is not behind the admin login: that password is the operator's.
- `State.OOMKilled` is read when a job ends. The job's `reason` stays `exited`; the row, `jobs`, the JobResult and the callback gain `oom_killed` only when true. Three in thirty minutes stop new jobs for fifteen: a pause with an end, since the worker cannot know which task is at fault and must not lock a machine for good.
- CPU throttling is read once per running job every 30 seconds (one-shot `docker stats`) and recorded when the job ends if it was held back in half its periods. It changes nothing else: throttling is the limit working.
- Incidents (OOM, throttling, blocked, recovered, authorization given or withdrawn) go to an `incidents` table capped at 200 rows, and the last five to `status.json` and the page. Nothing is sent anywhere.
- A job's own memory limit, when it is above `min_free_memory`, is what has to be free for it to start.
- Profile `none` is not assessed. A Linux server its owner dedicated to jobs behaves as before.

**Cost.** A Windows PC with under 8 GiB or two processors stops taking work after the update until its owner authorizes on the page; that is the point, and it is also a fleet that goes quiet until people click. A PC that crosses a warning line for a minute, with an owner who never authorized, reports `authorization_required` for that minute. A determined program on the machine can imitate the page or a terminal; the record says which channel was used, and nothing more is claimed. The Windows readings are compiled and unit tested for their arithmetic and have not run on a Windows PC. The thresholds are chosen, not measured. The one-task-in-flight CPU sample is a small loop where there was none. Throttling of a job shorter than 30 seconds is never seen. Host readings are ten seconds old at worst, and a job is not stopped when the PC gets busy after it started.

## Managed containers: the worker starts its own work, in a mode of its own (0.2.14)

**Context.** A recurring RPA (a Selenium worker every fifteen minutes on a client's PC) needed Kestra or n8n and a poll URL only to say "run this again". The rule until now was "no scheduler, and no automatic restart of a container that exits", and the owner asked for both, small.

**Decision.**

- A managed container is a job request (image, command, env, cpu, memory, shm, timeout) plus a policy: `once`, `interval`, `always`. It has no field a job does not have. `src/managed.rs` decides only what to start and when; a run goes through `Launcher::launch_managed`, the same admission as a push (`check_request`, the allowlist, the slots, a pause, memory and disk, idle time, the owner's safety, the certificate), and is a row in `jobs` with a new `managed` column. Managed runs share `max_slots` with nothing else to share them with, because of the next point.
- The machine works one way at a time. `mode` is a row in the history's `meta` table, like the pause, not a config key: it must change without a restart, from the page or the CLI, and only while no job row is unfinished. That condition and the write are one SQL statement, and so are "this row is a managed run" and "the mode is managed" in `insert_running`, so the CLI in another process cannot slip between a check and a write. A push in managed mode is `409`, not `503`: it does not clear by itself.
- The mode is explicit, not derived from "some definition is enabled". A derived mode would change when the last container is disabled, which is exactly when one may still be running.
- Definitions and their state live in the history file, table `managed`. What a person wants (enabled, start, stop) is written there by the page and the CLI; a pass every 10 seconds, woken at once by the page and by a job's end, reads it and acts. So the CLI needs no HTTP, and a restart loses nothing. Which run belongs to a definition is the job row itself, so a worker killed between starting a container and noting it still finds it, and never starts a second one.
- JSON, not YAML: requests and `config.json` are JSON and there is no YAML parser in the binary. The page has a form.
- Secrets are `secret_env`: values in their own column of the history file (mode 600, where callback URLs already are), never in the stored definition, and no code path reads that column except the one that builds the container's env. `null` in a file means "the value this machine has".
- `interval` counts from start to start, never overlaps, runs once after any number of missed intervals, and does not retry a failure early. `always` waits 30 s, doubling to 15 min while runs last under a minute, whatever their exit code. It never gives up: a PC that was offline for a day should resume without a person. A start the machine refused is a wait of 30 s, not a failure.
- Stop is a person's word and holds until a person starts it again. Disable starts nothing new and kills nothing, like every other protection here: a running job is not interrupted by a setting.
- Start, stop, enable and disable are open on the local page, like the pause. What a container is, removing it and the mode are behind the admin login. There is no API route for any of it: the bearer token is the orchestrator's, and this is the feature for machines without one.

**Cost.** The runner now has a scheduler, a small one: no cron expressions, no dependencies, no catch-up. A machine cannot serve a queue and run managed containers at once. The CLI's start and stop take up to 10 seconds to happen and say so. An `always` container that can never work is retried every 15 minutes forever and shows its count of failures. Secrets are plain text in a root-only file, as the tokens in `config.json` are; on a Windows PC its user can read them, as the rule about Windows machines already says. `demo` runs on a history of its own and so still runs in managed mode. On Windows `wsl reset` deletes the history, and with it the definitions, secrets and mode; only `config.json` has a copy on the host. Each pass inspects each running managed container once (one local Docker call per container per 10 s).

## An update replaces both halves, or neither (Windows, 0.2.15)

**Context.** On a client's PC `install.ps1` over a running worker failed at `Move-Item`: `schtasks /End` showed the task as ready while `wsl serve --background` still ran under its console host and held the `.exe`. The script left the download and `SHA256SUMS` in the folder. Once the `.exe` was swapped by hand, the Linux binary in the distribution was still the old release until `wsl install` ran again.

**Decision.**

- `install.ps1` over an installed `.exe` stops the worker with `wsl stop` (the jobs get SIGTERM, as a stop always gave them), then ends a process still running that one path, and only that path. It renames the old `.exe` instead of overwriting it, which Windows allows even while it runs, so a process that refuses to die does not stop the update.
- The Linux half is `wsl update`, not `wsl install`: only the binary changes, so no apt, no `wsl.conf`, no config written. It keeps the old binary until the new service has written a status with the new version, and puts it back otherwise. The script keeps the old `.exe` until `wsl update` succeeds, and puts it back otherwise. Download, `SHA256SUMS` and `.old` are removed on every path.
- The doctor fails on a `.exe` and a distribution of different versions (`VERSION_MISMATCH`). They are one release; the host feed and the commands the `.exe` forwards assume so.
- With no WSL or no distribution, `wsl update` has nothing to update and exits 0, so a PC with only the `.exe` updates too.

**Cost.** An update ends running jobs, as a re-install did. The rollback of the `.exe` and of the binary are two steps in two places; a power cut between them leaves a `VERSION_MISMATCH`, which the doctor names and `wsl update` fixes. CI installs the latest release in WSL2 on the Windows runner, updates it with this build and rolls back from an `.exe` that does not start. Until a release differs from the build, the two versions there are the same, so the swap is real but the numbers do not change; a PC with jobs, pause and authorization is still a hand test.

## A job's output is kept on the machine, unmasked, for 7 days (0.2.16)

**Context.** The container is removed when a job ends, and with it what the job printed. A managed job on a Windows PC ended with exit 0 and left nothing to read: `docker ps -a` was empty, and `wsl logs` has only the worker's own lines. The history row kept the last `log_lines` lines for `GET /v1/jobs/{id}?logs=true`, which neither the owner nor an agent at the PC uses. The rule until now was that `jobs` and the local page never show a job's output; the owner asked for it.

**Decision.**

- Just before the container is removed, the last 256 KiB of stdout and stderr go to `logs/<job id>.log` next to the history: mode 600, the folder 700, written through a temporary file. The cut drops the partial first line. One place, `Launcher::complete`, in the branch that closed the row, so every mode and every ending goes through it. A job that never started a container has no file. A failure to read or write is a warning; the job and the worker go on.
- Files older than 7 days go at each purge pass. Size and age are constants, not settings.
- `jobs logs ID|--last [--tail N] [--json]` reads them with no service running, like `jobs`. `jobs --json` gives each job's `log` (path, size, command). The doctor warns about a last job that did not end well, with the exact command. The local page lists them and serves one as text, to open or download; the id must be a worker id, so no other file can be named.
- Nothing is masked: masking that is not complete is worse than none, and the owner asked for the output as it was.

**Cost.** Up to 256 KiB per job for 7 days on disk: with `max_slots` 1 and a job a minute, about 2.5 GiB at most. A job that prints a secret leaves it in a file readable by root, and on a client's PC by whoever uses it, as the rule about Windows machines already assumes; the local page shows it to anyone at the PC. Output is read once at the end, all of it streamed from Docker and only the end held: a job that printed gigabytes costs that read. There is no live view. stdout and stderr are in the order Docker read them, which is not always the order the job wrote them.

## The local page: one stylesheet, the state first (0.2.17)

**Context.** The page worked and was hard to read: a person sent to it, by the owner or by an AI, could not tell in a few seconds whether the worker was fine, busy, waiting for them or broken, nor what to do next.

**Decision.**

- The top of every status page is the state in one word, coloured by what it asks of the person (ready, working, waiting for you, blocked, error), one sentence under it, and the machine and its last poll. Anything that needs a person comes next, one box each, with its one action: authorize, resume, give a managed container its secret, fix the config, look at the poll URL. Then the facts, the last jobs, the resources.
- One stylesheet in the binary (`PAGE_CSS`), no font, no framework, no request anywhere: the page works offline. Light and dark follow the system. Surfaces are told apart by a step in tone; lines only inside tables and fields. Text and status colours keep 4.5:1 or more on their grounds in both themes.
- Times are UTC in the markup and become local time through eight lines of inline script; without it the page still reads.
- The settings are grouped by subject, each field with a short label and one line of help. Fields behind the admin login are marked as protected. The list of jobs is the history's last 100 jobs with their logs, plus any log whose job the history no longer has.
- Nothing else changed: the routes, the forms and their field names, the rules of the page, the config and the contract.

**Cost.** About 43 KB more in the binary. The page is longer on a phone, where tables become stacked rows. The screenshots in `docs/screenshots/local-page/` show it at 0.2.16 data and will age; the README's own come from `scripts/screenshots.sh`, which makes them again.

## The first host-feed line waits a second for the CPU reading (0.2.18)

**Context.** The PC's CPU use is the difference between two readings of the totals `GetSystemTimes` keeps. The supervisor took both readings back to back for its first line, so that line never had a CPU figure. The safety assessment reads a missing figure as "Windows did not report CPU use" (`SAFETY_HOST_UNKNOWN`), a warning, and every install, update and restart asked the owner for an authorization for about ten seconds, until the next line. The doctor that closes an install showed it on every Windows CI run.

**Decision.** The first line is sent one second after the first reading (`CPU_FIRST_SAMPLE`), with the CPU use of that second. Every later line is the same as before, ten seconds apart. The rule that a missing reading warns, never passes, is unchanged.

**Cost.** The service gets its first line from Windows one second later.


## When the PC lends itself, what a job used, and the owner's consent from the contract (0.2.19)

**Context.** The safety assessment (0.2.13) answers whether the PC has room and whether a risk was agreed to. Three more things decide whether a customer's PC should lend itself at all, and the contracts under which PCs are lent already name them: the hours agreed with the owner, a laptop away from the mains, and a person in a meeting or a presentation, where a spike hurts most. The operator also wants to know what a job used, to size the next ones. And on a small PC every install ended waiting for someone to authorize on the page, though the owner had agreed in the contract before anything was installed.

**Decision.**

- **Three waits, in `src/lending.rs`.** Outside `lend_hours`, on the battery below 60%, and while the person presents or has a program in full screen, no new job starts, the worker does not poll, and a push gets `503` `not lending now` with the code (`OUTSIDE_LEND_HOURS`, `BATTERY_LOW`, `USER_PRESENTING`). A running job goes on, as with every other admission check. On the battery at 60% or more a job starts; the page and the doctor say so (`ON_BATTERY`). The battery and the full-screen state come on the host feed, from `GetSystemPowerStatus` and `SHQueryUserNotificationState`; a reading that is missing or stale does not hold, like `min_idle_secs`, because these are about the person's comfort and a hung supervisor must not park the worker. 60% is a constant, like the safety thresholds.
- **`lend_hours` is a condition, not a scheduler.** One string, `[days] HH[:MM]-HH[:MM]` windows split by `;`. A window past midnight belongs to the day it starts. The clock is the machine's local time from the C library (`TZ`, else `/etc/localtime`, which WSL sets from Windows). The key is on the open form: narrowing it protects the owner, like `min_idle_secs`.
- **CPU time and memory peak per job.** The 30-second reading that already took each running job's CPU throttling now also keeps its CPU time and its memory (`usage` minus `inactive_file`, as `docker stats` shows it); at the end the last CPU time and the highest memory go into the job's row (`cpu_ms`, `memory_peak`). `jobs`, `jobs --json` and the page show them. They do not go into the callback: the contract is unchanged.
- **`--owner-consent`.** `shutup-and-run wsl install --owner-consent`, and `shutup-and-run safety authorize --owner-consent` on a machine already installed, record the owner's consent to every warning of the current notice (`safety::WARNING_CODES`) with the channel `contract`, without asking. It is a flag on a command run at the machine by whoever installs it, because that is where the contract is put into effect; there is still no config key, env var, API field or route that grants consent. A block is still a block, a new `NOTICE_VERSION` asks again, and the owner can withdraw it on the page.

**Cost.** A machine whose WSL2 clock is in the wrong zone lends at the wrong hours; the page shows the time next to the window so it is seen. A meeting in a window, not in full screen, is not noticed. The usage figures miss the last seconds of a job and peaks shorter than 30 seconds, and a job under 30 seconds may have none. The consent from the contract is only as good as the contract: the worker cannot tell whether the owner read it, and the page is the place where the owner can still say no.

## lend_hours on the Windows clock, a pause for a while, a suggested capacity, three releases kept (0.2.20)

**Context.** `lend_hours` was read on the clock inside WSL2. WSL sets that zone from Windows when the distribution starts, so a zone changed later in Windows, or a distribution that did not get one, moves every window by hours without a word. A pause lasted until someone resumed or the PC restarted, and the person who pauses for a meeting wants to forget it. Each job records what it used (0.2.19), and turning that into "how many fit" was left to arithmetic. The releases piled up: every patch version was kept, with no one installing an old one.

**Decision.**

- The supervisor sends the Windows offset from UTC on the host feed (`GetTimeZoneInformation`, daylight saving included), and `lend_hours` is read on it; without that reading, on the clock inside WSL2. The page, `doctor` and `status.json` show the time with its zone. A `CLOCK_ZONE_MISMATCH` warning was the first idea; following the Windows clock removes the mismatch instead of reporting it.
- `pause --for 30m|2h|1d` (a minute to a week) and the page's **1 hour**, **3 hours** and **rest of the day** (to midnight on that same clock) store the second the pause ends in the same `meta` row. It is over when that second passes, with nothing to clear, and it outlasts a restart, which still ends a pause with no end.
- `jobs --summary` and the doctor's `ROOM_FOR_MORE_SLOTS` suggest twice the highest memory peak of the last 20 jobs, rounded up to 256 MiB and never above the limit in force, and the slots that fit in this worker's memory and processors at that size. Only from five jobs measured, only when that is more slots than now, and never applied by itself.
- The `release` workflow keeps the three newest releases and deletes the others with their tags, after each release and when it is run by hand.

**Cost.** A PC whose Windows clock is wrong lends at the wrong hours, as the person sees them. A suggestion from 20 jobs is only as good as the next jobs are alike; a short peak between two readings is missed, which the factor of two is there for. An old version can no longer be installed from GitHub, and a supervisor older than three releases cannot fetch its own Linux binary for a repair: it has to be updated first.

## Memory: what to close, how much, and what WSL2 gives back (0.2.20)

**Context.** On a client's PC the usual reason no job starts is memory, and "low on memory" told nobody what to do. A Windows PC's memory goes to the person's programs, and to the WSL2 VM, which keeps as cache what a job read and wrote until WSL restarts, so `vmmemWSL` looks like it holds the memory after the job is gone.

**Decision.**

- While the PC's memory is tight (under 20% available, or under 1.5 GiB), the supervisor adds the five programs holding the most memory to its line on the service's stdin. They are added up per program; each process counts as the smaller of its working set and its private bytes, which is close to the memory only it holds. Windows' own processes, the antivirus, WSL and the worker are never listed. The list goes to the local page and the local doctor; it never goes to `status.json` (which the service also logs), `doctor --report`, a callback or the poll body.
- The amount to free is the gap to the line at which a new job can start: a block's recovery line (15%, at least 1.5 GiB on the PC), the 20% warning line while the owner has not agreed to it, or the free memory the VM needs for a job.
- The service keeps the lowest memory of each hour of the week (168 rows, a row older than two hours replaced on the next pass of that hour) and the seconds new jobs waited for memory per day. An hour under 20% is short. When short hours fall inside `lend_hours` (or any hour, without it), the doctor suggests the `lend_hours` that remains without them, written by the same parser's rules. It is a suggestion: `lend_hours` may be in the contract.
- When the last job on a Windows PC ends, the service writes `1` to `/proc/sys/vm/drop_caches` (and asks for compaction), so the VM hands the memory back to Windows at once. `wsl limits --apply` adds `autoMemoryReclaim=dropcache` under `[experimental]` when no value is set, for the rest of the VM's idle time; an owner's own value, `disabled` included, is kept. `dropcache` rather than `gradual`: it is the simpler of the two (drop the cache once the VM is idle) and matches what the service does after a job.

**Cost.** The program list is a guess at what closing a program frees: shared memory is not counted, and a process of another user or of the system cannot be read. The hour map shows the last seven days, not a typical week. Dropping the cache makes the next job read its image from disk again. `autoMemoryReclaim` is an experimental WSL key; a WSL that moves or drops it ignores the line.

## The WSL2 clock follows Windows, and what Windows testing found (0.2.21)

**Context.** A hand test on a Windows notebook found the clock inside WSL2 35 seconds ahead of Windows, which is a known WSL2 drift after the PC sleeps; times on the page, `lend_hours` and the end of a pause were off by that much. The page wrote its times in UTC until JavaScript changed them, so a script or an agent reading the page saw UTC under a footer that says the PC's time. The doctor said `ok, authorized` and a minute later `AUTHORIZATION_REQUIRED`, both true: another warning had come up, and nothing said which was already agreed to. A day of memory readings was enough for a `lend_hours` suggestion, since an hour never read counted as one with memory to spare.

**Decision.**

- The supervisor's line carries the Windows time (`unix_ms`). The service, root in its distribution, sets the VM's clock to it with `clock_settime` when they are 5 seconds or more apart, as `hwclock -s` would; the clock belongs to the WSL2 VM and is shared by its distributions, and Windows' time is the one the person sees. When it cannot, `status.json` has `lending.clock_skew_secs` and the doctor `CLOCK_SKEW`.
- The page writes a time on the PC's clock with its zone (`2026-11-18 15:30 UTC-03:00`) from the offset on the feed; the browser still turns it into its own local time.
- A wait for authorization names the warnings already covered.
- `MEMORY_SHORT_HOURS` names the short hours from the first reading and suggests a `lend_hours` only once 72 hours of the week have one (`memory::MIN_SAMPLED_HOURS`).
- `pause --for day` and `pause --until HH:MM` end on the PC's clock, read from `lending.utc_offset_secs` in `status.json`, since the CLI inside WSL2 does not get the feed.
- A running job's readings go to its row as they come, so its CPU time and memory show while it runs (`so far`).

**Cost.** The service changes a clock other distributions on the PC also read; it only ever moves it toward Windows'. A Windows clock that is wrong is now wrong inside WSL2 too. Three days of readings is a short week.

## The worker cleans up after itself; the WSL2 disk is compacted by a person (0.2.22)

**Context.** Images were removed only with `prune_interval_secs`, off by default, and then every image of every finished job, so the next job pulled it again. On a client's PC the images of jobs that stopped coming stayed for good, and so did the old copy an image pulled again under the same tag leaves behind. On Windows the WSL2 disk file grows with them and never shrinks: what is deleted inside is free for WSL2, not for Windows. The owner wants a worker that does not pile up leftovers on someone else's PC.

**Decision.**

- The history keeps each image's last use (`images`: the start of its last job; filled from the jobs on the first start of 0.2.22). Once a day the service removes the images unused for 30 days that no container uses, and forgets them. 30 days is a constant, always on, like the 7 days of job logs. On a Windows PC, where the distribution and its Docker are the worker's own, it also removes the untagged images and runs `fstrim /`; on Linux the daemon is the owner's, and so are its untagged images. `status.json` (`cleanup`), the page (**Cleanup**) and `doctor` (`cleanup`) say when it last ran and about how much it freed: free disk after minus before, which other writes can blur.
- The WSL2 disk file is not made sparse. A sparse disk would hand freed space back to Windows by itself, but recent WSL versions refuse it without `--allow-unsafe`, over a risk of corrupting the disk, and the worker does not take that risk on a client's PC. `wsl doctor` shows the file's size next to what is in use and says `WSL_DISK_TO_COMPACT` when the file is twice that and 5 GiB more; compacting needs `wsl --shutdown` and an administrator's `diskpart`, so a person does it (docs/WINDOWS.md).
- `status` prints the rest of `status.json` that has something to say. `jobs --summary` adds one line per image, with the `memory` to ask for it from three jobs measured.
- `tests/windows-round/check.ps1` runs the part of a Windows hand test no person is needed for and writes a Markdown table; CI only checks that it parses.

**Cost.** An image used once a month is pulled again each time. An image pulled before 0.2.22 whose jobs were already purged from the history is not known, and stays. Until someone compacts it, the disk file on Windows keeps its largest size.

## Not on a metered network; network per job; a running job's output (0.2.23)

**Context.** A notebook on a phone's hotspot pulled images of hundreds of MB and ran jobs on the person's data plan. Nobody could tell how much data a job of an image moves. And what a job printed was only readable after it ended, so a job that seemed stuck could not be looked into.

**Decision.**

- A fourth wait in `src/lending.rs`: `METERED_NETWORK`. The supervisor reads `GetNetworkConnectivityHint` and sends `metered` on the host feed: a fixed or variable cost, roaming, or over the data limit. Like the others it stops admission and the poll, never a running job, and an unknown cost does not hold. Unlike the battery, it can be lifted: `lend_on_metered`, on the open form, because the data is the person's and some have a plan that does not care. Off by default.
- The 30-second `docker stats` reading also gives the bytes received and sent on the container's networks; the most a reading saw is `network_bytes` in the row, in `jobs`, on the page and per image in `jobs --summary`. The pull is the daemon's and is not counted; a job shorter than 30 seconds has no number.
- `jobs logs ID` and the page read a running job's output from Docker at that moment (`live: true`); the file is still written only when the job ends. Same content, same readers, nothing kept.

**Cost.** A Wi-Fi that Windows does not know is a phone's hotspot counts as unmetered unless the person marks it. A job that only waits on a metered network waits until the PC changes network. The network number misses up to 30 seconds of traffic at the end of a job.

## The pull's own limit, Docker's log capped, disk per job, digests not pulled again, when lending resumes (0.2.24)

**Context.** The pull had the job's `timeout_secs` as its limit. A short job of a big image on a slow line ended `start_failed` ("image pull timed out") before it ran, and failed the same way every time (CI's smoke test hit it with a 2-second job); a 6-hour job let a stuck pull hold its slot for 6 hours. Docker kept everything a container printed, so a chatty job or a managed `always` container could fill the WSL2 disk, which does not give space back to Windows by itself. A job that wrote 30 GB inside its container went unseen: `min_free_disk` is read only at admission. An image named by its digest was still asked of the registry on every job. And outside `lend_hours` the page said the PC waited, not until when.

**Decision.**

- The pull has a fixed limit of 30 minutes (`launcher::PULL_LIMIT_SECS`), apart from `timeout_secs`, which still counts from the container's start. A constant, not a setting.
- Every container is created with the `json-file` log driver, `max-size` 5m and `max-file` 2: at most 10 MB of output per container, read by `docker logs` and by the job's log file as before. It also overrides another driver an owner set on a Linux daemon, for the worker's containers only.
- Before a finished container is removed, the worker asks Docker its `SizeRw` (what it wrote to its own layer, bounded at 20 seconds) and keeps it as `disk_bytes`: in `jobs`, on the page and per image in `jobs --summary`. A number, not a limit.
- An image named `repo@sha256:...` that is already on the machine starts without asking the registry. A tag is still pulled every time.
- Outside `lend_hours`, the wait says when the next window opens: `; next window wed 19:00` in its detail, the time on the page's state line, and `lending.resumes_at` in `status.json`. The other waits have no known end and say nothing new.

**Cost.** A pull that really needs more than 30 minutes now fails where a long job used to let it finish. A job that prints more than 10 MB keeps only the last part in Docker (the log file kept 256 KiB anyway). Sizing the layer walks it, which on a job that wrote many files takes a while at its end. A digest is trusted to be what is on the machine.

## SIGTERM before SIGKILL, process limit and init, no leftover volumes or journal, spread-out retries (0.2.24)

**Context.** A timeout or a stop was SIGKILL at once, so a job could not write its result or close its browser, and a Chrome profile was left half written. Nothing limited a container's processes: a job that forked without end slowed the whole PC down within its CPU and memory limits, and the zombies a browser leaves piled up. A container was removed without its anonymous volumes, so every job of an image with a `VOLUME` left one on the WSL2 disk for good. The distribution's systemd journal could grow to 4 GB. And after an outage of the poll URL every PC retried on the same doubling schedule, so a fleet came back in waves on the same second.

**Decision.**

- A timeout and a stop send SIGTERM (or the image's `STOPSIGNAL`) through `docker stop`, and SIGKILL 10 seconds later (`bollard_rt::KILL_GRACE_SECS`). The row keeps `exit_code` 137 for `timeout_kill` and `launcher_kill` whatever the job answered, so a caller that reads 137 as killed does not change.
- Every container gets `PidsLimit` 4096 and Docker's `init` as its first process, under any profile: a constant, not a setting, and not a request field. `docker.io` on Ubuntu ships `docker-init`.
- A container is removed with `v`, so its anonymous volumes go with it. Named volumes cannot exist: a request has no mounts.
- `wsl install` and `wsl update` write `/etc/systemd/journald.conf.d/shutup-and-run.conf` (`SystemMaxUse=100M`) in the distribution; a failure is a warning.
- After a failed poll each machine waits the doubled time plus up to a quarter more at random. A success goes back to the plain interval from where it landed, so the fleet stays spread. Never under the 30-second minimum.

**Cost.** A job past its time holds its slot up to 10 seconds longer, and a stop on the page answers up to 10 seconds later. A job that really needs more than 4096 processes fails. The row's 137 hides that the job ended cleanly on SIGTERM; its log says so. A retry after an outage can come up to a quarter later.

## Download progress, Docker's data-root, a capped credential helper, an update notice, the .wslconfig on uninstall (0.2.25)

**Context.** A job whose image was downloading looked the same as one running: nothing said how far the pull was, and a 2 GB image on a slow line looked stuck. The free-disk reads assumed `/var/lib/docker`, so a machine whose Docker keeps its images on another disk was measured on the wrong one. A credential helper that hung (a keyring waiting for a prompt nobody sees) held the pull until its 30-minute limit. A PC on an old release had no way to hear of a new one but the operator. And `wsl uninstall` left the `.wslconfig` the install had written, so WSL2 stayed capped after the worker was gone.

**Decision.**

- While a pull lasts, Docker's per-layer messages are summed (bytes so far, size of the layers named so far) and written to the job's row at most every 3 seconds (`pull_done`, `pull_total`), cleared when the pull ends however it ended. `jobs`, the page and `status` show `downloading the image: X of Y`; `status.json` has `pulling`, which does not by itself make the file rewritten, so it is at most 30 seconds old. Not in the callback or the poll body.
- The disk checks read `data-root` (or the old `graph`) from `/etc/docker/daemon.json`, then `/var/lib/docker`. A `--data-root` on dockerd's command line is not looked up (a shortcut).
- A credential helper has 5 seconds; then it is killed and the pull goes on anonymously, as on any helper failure.
- `wsl doctor` asks GitHub where `releases/latest` points (a HEAD, no redirect followed, 5 seconds) and warns `UPDATE_AVAILABLE` when that is newer than the `.exe`. No answer, no line. Only `doctor` asks; nothing updates by itself.
- The install records the sha256 of the `.wslconfig` it writes. `wsl uninstall` removes that file only when it still has that hash and no other WSL distribution is left; any other file stays.

**Cost.** One more write to the history every few seconds while an image downloads. The second number can grow during the pull, since Docker names layers as it goes. The doctor makes one request to github.com. A `.wslconfig` that `wsl limits --apply` rewrote after the install no longer matches and stays.

## Internet sharing: a reverse connection pool in the binary (alpha, 0.2.26)

**Context.** Many clients' PCs are too weak for containers or cannot run WSL2, but the operator's automations still need to reach courts and sites from the client's residential address, not the datacenter's. The PC is behind NAT or CGNAT, so the connection has to start from it. Chrome takes no SOCKS5 login and no proxy login on its command line. Security was explicitly not a goal of the first version: the client accepts the risks in the contract.

**Decision.**

- A mode of its own, `internet on|off|status|credentials|serve`, apart from the worker: its own file `internet.json` beside the supervisor's files (Windows) or the history (Linux), its own process run by a logon task or a systemd unit, and a read-only page on 127.0.0.1:8788. It must run on a PC with no worker, no WSL and no Docker, and while the worker lends nothing.
- The PC keeps 4 idle TCP connections to the operator's relay (`shutup-and-run relay`, the same binary). One connection per stream, no multiplexing: the relay sends `C host:port`, the PC dials the site and both copy bytes. Pings every 20 s; 60 s of silence and the connection is dialed again, with a backoff from 1 to 30 s.
- The relay is an HTTP proxy (`CONNECT` and `http://`) whose login names the PC; `--open PORT=ID:SECRET` gives Chrome a port with no login. It keeps nothing on disk.
- The PC refuses destinations on its own network, on the address it dials.
- New streams wait like new jobs for the worker's pause, hours, battery, presenting and a metered network; never for memory or the safety levels, which this mode does not load. An open stream is never cut.
- Bytes are counted on the site's side of each stream, kept across restarts in the status file.
- OpenSSH's `ssh -R`, chisel, frp, gost and rathole were weighed in docs/INTERNET.md: a second program, a key per PC, no byte count, and Defender's HackTool alerts cost more than about 1,600 lines of Rust with no new crate.

**Cost.** Plain TCP between the PC and the relay: the password and the names of the sites can be read on the way; HTTPS content cannot. Any PC can connect to the relay, and after a relay restart the first to connect sets an id's password. One TCP connection per stream means one round trip to the relay before each stream, and four idle connections per PC on the relay. UDP, QUIC and WebRTC do not go through. A second page and a second file to keep in step with the worker's, and `doctor` on a Windows PC without WSL still fails on its first line (`internet status` is the check there).

## Internet sharing: a dead link skipped, IPv4 first, a token, a limit a day, one-line install (0.2.27)

**Context.** In the first days of the alpha: right after a PC woke or changed its Wi-Fi, the relay handed a request to a connection that was already dead and answered `502` after 15 seconds. A home with broken IPv6 spent up to 10 seconds per stream on it, and a site could see an IPv6 address other than the one a test showed. Four idle connections were too few for one Chrome page. An id lost its password the moment its PC slept past a minute. A crash of the process waited for the next logon. After a sleep, streams whose far end was gone stayed open for good. And a client had to download the `.exe` by hand.

**Decision.**

- A claimed connection answers `A` at once; without it in 3 s the relay tries the next one, up to 3. The relay tries first the connection heard from in the last 15 s. The greeting is now `SAR2`; a 0.2.26 PC is told to update.
- Pings every 10 s, a link silent for 30 s (35 s on the relay) is dropped.
- IPv4 first, 3 s per address, IPv6 only when no IPv4 answers.
- 16 idle connections per PC.
- An id keeps its password 10 minutes after its last connection.
- `relay --token-file`: only PCs that send that token connect (`internet on --token`).
- A stream with no byte either way for 10 minutes is closed, on the PC and on the relay.
- `--max-day`: past it, new streams wait until midnight on the PC's clock.
- The logon tasks (the worker's and this one) restart a process that ended with an error a minute later, up to 999 times.
- `install.ps1` with `SHUTUP_AND_RUN_RELAY` runs `internet on`, and restarts internet sharing after an update. `wsl uninstall` removes it too.
- `GET /status` on the proxy port, with a PC's login, says whether it is connected; once a minute the relay logs each PC whose numbers changed.
- A task goes out through a PC by its `env` (`HTTPS_PROXY`); the request has no proxy field.

**Cost.** One more round trip before each stream. A 0.2.26 PC stops connecting until it is updated. A site reached only over IPv6 waits for the IPv4 attempts first, 3 s each. A WebSocket or a long poll silent for 10 minutes is closed. An id whose PC changed its password waits 10 minutes. A task that keeps failing at once restarts every minute instead of stopping.

## Internet sharing beside the worker: one command for an agent, a login from the operator, a pause and a stop on the page (0.2.27)

**Context.** The PCs are clients the operator trusts, who trust the operator; their own AI agent sets things up. The agent had to combine three documents, run `on`, poll `status` until connected, and send the generated password back to the operator's backend. The install line lent either the internet or containers, never both. A PC that only lent its internet had no pause, and the person at it could stop it only from a terminal.

**Decision.**

- `fit --json`: `both` or `internet`, from what the doctor and the safety levels already read: WSL2 on Windows (`WSL_UNAVAILABLE`), and a PC above the small-machine line (`SAFETY_SMALL_MACHINE`, which would need the owner's authorization for jobs). No new code.
- `internet on --login ID:PASSWORD`: the operator's backend chooses the login, so nothing comes back from the PC; the backend checks the PC with the relay's `GET /status`. `--wait SECONDS` returns once connected, or exits 1 with the code and the hint (`INTERNET_REFUSED`, `INTERNET_WAITING`, `INTERNET_RELAY_UNREACHABLE`). It takes only a status written after it began, and for a new login a connection made after it began.
- The install lines (`install.ps1`, `install.sh`) do both: `SHUTUP_AND_RUN_RELAY` turns on the internet, and `SHUTUP_AND_RUN_POLL_URL` the worker too, on Windows only where `fit` says containers. Not connected within 60 s is not a failed install. `install.sh` gets `SHUTUP_AND_RUN_INTERNET_ONLY=1` (no Docker).
- `status` shows the internet line and an `internet` section; with no worker it says `"worker": "not installed"` and takes the internet's exit code.
- Its own pause (`internet pause --for`, `internet resume`, `paused_until` in `internet.json`), and on the page two buttons: pause 1 hour (or resume) and stop sharing, behind the same loopback and same-origin check as the worker's page. The stop deletes the task or unit without ending the process, which sees the file and exits cleanly; the systemd unit is now `Restart=on-failure`, so a clean exit stays stopped.
- Nothing was cut: `--open` ports, the page, plain TCP and a relay without a token stay as options, with their risks in docs/INTERNET.md.

**Cost.** The page is no longer read-only: anyone at the PC can stop the sharing, which is the point. The backend holds every PC's password (`--login`). An older binary refuses an `internet.json` with `paused_until` (unknown fields stay refused), so going back a version after a pause needs `internet on` again. `fit` on Linux does not look for Docker: the install puts it there.

## The relay in one line, its proxy on Docker's bridge

**Context.** An operator had to read `examples/relay`, install Docker and write a token by hand to have a relay. And the compose file published the proxy only on its own network `egress`, which the jobs of a shutup-and-run worker on the same server never join: a request cannot choose a network, so those jobs could not reach the proxy at all.

**Decision.** `install.sh` with `SHUTUP_AND_RUN_RELAY_SERVER=1` installs the binary, makes `/etc/shutup-and-run/relay_token`, and writes the systemd unit `shutup-and-run-relay`: PCs on `0.0.0.0:7000`, the proxy on Docker's bridge address (read from `docker0` or `docker network inspect`; loopback until Docker exists; `SHUTUP_AND_RUN_RELAY_PROXY` for a VPN address). It prints what to give the clients, the token only with `SHUTUP_AND_RUN_SHOW_TOKEN=1`. The plain install line restarts the relay on the new binary, and `--uninstall` removes it. The compose file also publishes the proxy on `172.17.0.1:8080`. docs/SERVIDOR.pt-BR.md walks an operator through it.

**Cost.** Every container on that server's default Docker network reaches the proxy, not only the worker's jobs; the PC's login still guards it. A relay installed before Docker sits on loopback until its line runs again. The unit runs as root, with `ProtectSystem=strict`; the relay writes nothing.

## The poll URL says where the relay is; the relay as an image (0.2.28)

**Context.** Every client had to be told the relay's address, token and login, and an operator with a server already running Docker had to clone the repository and build an image to run a relay.

**Decision.**

- `internet on --discover URL` (the install lines: `SHUTUP_AND_RUN_LEND_INTERNET=1` with `SHUTUP_AND_RUN_POLL_URL`) sends one `POST` to the operator's URL, the poll URL serving, with `"lend": "internet"` and the poll token when set, and takes `relay`, `token` and `login` from a `200` answer. It is the person's own command, so it is the same consent as `--relay`; the URL only says where. It is asked once per `on`, not on a schedule, and nothing else from the poll touches internet sharing. Two schemas, `internet-discovery-request` and `-response`, held by `src/contract.rs`.
- The release workflow builds `ghcr.io/nailtongomes/shutup-and-run-relay` from the release's own musl binary (checked against `SHA256SUMS`) and pushes it as the version and `latest`: a relay pulled is the same release as the PCs. The relay takes its token from `SHUTUP_AND_RUN_RELAY_TOKEN` when there is no `--token-file`, so a `docker run` or a compose service is one line of env. `examples/relay/compose.yml` uses the image, fails without a token, and is a service to paste into a compose file that exists.
- The READMEs open with the ways to lend a PC, one row each.

**Cost.** A PC told by the URL keeps that relay until the next `internet on --discover`: moving the relay means running the install line again on each PC. The poll URL learns which PCs lend their internet. The image is built only after a release (or "Run workflow" on main for the newest one), not on every push. A relay with no token in its env accepts any PC, as before.

## The operator's list of PCs, room for 10 consumers, the worker image per release, n8n as the hub (0.2.29)

**Context.** The operator's backend could ask the relay about one PC at a time, with that PC's login. Ten browsers at once through one PC went near its 256 streams. The worker image had no version tag since v0.2.9. And a server with a relay still needed a backend to answer the discovery and to send a job through a chosen PC.

**Decision.**

- `GET /pcs` on the relay's proxy port, with the relay's token as a bearer, lists every PC the relay knows: id, connected, idle, open, seen, and bytes since the relay started. No password, no address. A relay without a token has no list (`404`): the token is the operator's, the PCs' logins are not. It is on the proxy port, which only the operator's containers reach.
- A PC keeps 32 idle connections and up to 512 streams. 10 Chromium at once held up to 192 streams, three quarters of the old 256; the old numbers were as fast, so this is margin, not speed (`tests/internet/local.sh` with `SHUTUP_AND_RUN_LOAD=1`, numbers in docs/INTERNET.md). Constants, like the rest.
- The release workflow's `images` job pushes the worker image as `v<version>` and `latest` beside the relay's, from the same checked binary.
- `examples/n8n/worker-orchestrator.json` answers the discovery (a login per PC, made by a Crypto node and kept) and queues a job `via_internet`, which puts that PC's proxy in the task's `env`. The queue stays in the orchestrator, as before; the relay and the worker get no queue.
- CI runs internet sharing on the Windows runner: `install.ps1` with a relay, `curl.exe` through the PC, `/status` and `/pcs`, the page's pause, resume and stop.

**Cost.** Anyone with the relay's token reads which PCs are there and how much they carried; the PCs hold that token too, but reach only port 7000, not the proxy. 32 idle connections are 32 sockets on the PC and the relay per PC, and a ping each every 10 s. The n8n flow answers any discovery that reaches it, without approval, up to 200 PCs: a stranger with the URL can lend you a connection you never use. The Windows CI step proves the path on a runner, not on a home PC behind NAT.

## A running job's screen on the local page, through the page (0.2.29)

**Context.** Jobs that drive a browser run it on a virtual display, and an image like `rpa-worker-selenium` serves that display with noVNC on port 6080, without a password. The person at the PC, or support on a call with them, wants to see what the job is doing. A request has no port or network field, on purpose, and the page is the one thing on the worker's port without the token.

**Decision.**

- `screen_view`, a machine setting, off by default, behind the admin login on the page or `config set` at a terminal, like the certificate passthrough. No request, poll answer, manifest or API call sets it, and the request gains no field.
- `/local/screen/JOB_ID/...` is a reverse proxy, HTTP and WebSocket, to port 6080 of that job's container. Its address comes from Docker's inspect (`Runtime::screen_address`), only while the job's row is unfinished and its container runs; the job id only picks a job of this machine's history. One port, a constant. A push, a pull and a managed job alike.
- The page's gate as it is (a loopback peer naming a loopback host), plus the page's own `Origin` on the WebSocket, since a browser lets any site open one to `127.0.0.1`. The link (**View screen**) shows only while the container answers on the port, probed for 300 ms when a list is drawn; it opens noVNC connected, `view_only=1`, scaled.
- The upgrade is passed on by hand: the request's key, version and protocol go to the container, its 101 comes back, and the two sockets are joined byte for byte (`hyper::upgrade`, already in the tree through axum). No WebSocket library and no frame is read.
- On Windows the service, Docker and the container are all inside the WSL2 VM, where the bridge address is reachable, and the browser reaches the page through WSL2's forwarding of `127.0.0.1:8787`, a TCP forward that carries the upgraded connection like any other.

**Cost.** The person at the PC sees what the job shows on its screen: a site the job logged in to, a document it opened. They could already read every task's env on a Windows PC; the screen adds what the job saw. `view_only` is noVNC's own option, in the page's link: the person can change it in noVNC's settings and type into the job's browser. noVNC has no password, so any other container on the same Docker bridge reaches its port 6080, as it could before this change. An open viewer keeps its connection until the container stops; a new one is refused once the job's row is finished. The probe adds up to 300 ms to drawing a list with a running job. Confirmed by hand on Linux with Docker (`tests/screen/linux.sh`); on Windows by reasoning about WSL2's forwarding, not yet on a PC (docs/WINDOWS-PENDING.md).

## A phone shares its connection from Termux (0.2.30)

Context: an operator wants a client's phone to lend its home Wi-Fi or its mobile data, like a PC. There was no way to run `internet on` on Android. Alpha: the client accepted the risks; a container that cannot use the tunnel stops, with no failover.

Decision: the same binary, built for `aarch64-linux-android` against Android's own C library (API 24, Termux's minimum), published with each release and run in Termux (`src/android.rs`). On a phone only `internet`, `fit`, `status`, `version` and `relay` run; the worker's commands answer `ANDROID_NO_CONTAINERS`. `internet on` starts `internet serve` in its own process group, takes `termux-wake-lock` and writes a Termux:Boot script; `off` undoes the three. The files are in `~/.shutup-and-run`. A phone shares only on Wi-Fi (or a cable) unless `--mobile-data`, given at the phone, like `--metered`: nothing remote sets it. The network is read without root every 5 seconds: the source address of a UDP socket "connected" to a documentation address (nothing is sent), and the interface that has it (`getifaddrs`), named by prefix. A network it cannot name holds like mobile data. A change of interface or address closes the idle links and wakes the ones in backoff (`Shared::network_changed`), on a phone only. `File::try_lock` is unsupported on Android, so the lock there is `flock` itself. CI builds and lints the aarch64 binary, checks it needs only `libc`, `libm` and `libdl`, and runs the x86_64 build through `tests/internet/termux.sh` in termux/termux-docker.

Alternatives:

- `aarch64-unknown-linux-musl`, static like the Linux asset: it runs in Termux, but musl resolves names from `/etc/resolv.conf`, which Android does not have, so it asks `127.0.0.1:53` and every site fails. Working around it means a DNS client of our own with fixed servers, which a site would see instead of the carrier's.
- A static Android binary: Android's C library resolves through its `netd` daemon by loading a library at run time, which a static binary cannot.
- Termux:API (`termux-wifi-connectioninfo`, `termux-battery-status`): exact Wi-Fi state and the battery, but a second app and package to install, and a Java process per reading. A later step if the interface names prove wrong on some phones.
- A Linux in proot (UserLAnd, `proot-distro`): the musl binary with a `resolv.conf`, but hundreds of MB and the same battery limits.
- An app of our own (APK), left out of this patch. It would take: the Rust core as a library through JNI (`cargo-ndk`); a foreground service with a permanent notification (`FOREGROUND_SERVICE` plus a declared type, `specialUse` from Android 14, and the notification permission from 13); `ConnectivityManager.NetworkCallback` for Wi-Fi and mobile data exactly, and `Network.bindSocket` to choose which one carries a stream; `RECEIVE_BOOT_COMPLETED`; asking to ignore battery optimization; signing keys, an update channel and installs from outside a store. Google Play and Play Protect treat apps that sell or share a connection as unwanted software, so distribution would be by hand too, and the makers' battery savers still apply.

Cost: Termux from F-Droid or GitHub, installed by the person, and two apps (Termux, Termux:Boot) to keep alive against each maker's battery saver, documented per maker in docs/INTERNET.md. The network kind is a guess from the interface's name; a VPN or an unusual name holds sharing until `--mobile-data`. A phone reads no battery, presenting or metered flag. Android 12 and later may kill the process ("phantom processes") unless a setting is changed once with adb or in Developer options. Now the boot script runs the process in a loop, a minute after each error, and `internet on` stops a process of another version before it starts its own; a process killed with Termux itself waits for the next boot or `internet on`. The Android build adds a CI job (two builds and the container test) and a release job.

## The relay carries 140 streams per PC; a phone installs in one line and starts again by itself; two hand tests in CI (0.2.31)

Context: the owner asked for a limit of 7 simultaneous connections per PC on the relay, so one consumer out of control cannot take a client's home or phone connection. Measured on one server (`tests/internet/load.mjs`, headless Chromium): one browser loading pages held up to 20 streams at once, three held 58; with a limit of 7 streams one browser failed 13 pages of 15 (`ERR_TUNNEL_CONNECTION_FAILED`), because Chrome keeps several tunnels open between pages. The owner then chose 7 consumers.

Decision: `relay::PC_STREAMS` is 7 × 20 = 140, a constant. A semaphore per PC, taken before the claim and held until the stream ends; one more waits up to 10 seconds (`CLAIM_WAIT`, as for an idle connection) and then gets `503`. With it, 7 browsers loaded 105 pages of 105; 10 loaded 149 of 150, the other got the `503`. Also: `scripts/install-termux.sh`, the Termux one-liner (checksum, install, `internet on` from the same variables as the Windows install), and the phone's boot script now runs `internet serve` until it ends well, a minute after each error; on a phone, `serve` ends well when another one runs, and `internet on` stops a fresh process of another version first. CI now runs `tests/internet/local.sh` and `tests/screen/linux.sh` (with `tests/screen/fake-novnc.py` in the probe image it builds, so Docker Hub is not in the test), and `tests/internet/termux.sh` covers the install, the update and a `kill -9`.

Cost: a consumer that holds more than 20 streams, or more than 7 consumers at once, sees `503` after a 10-second wait, and the operator sees nothing but that answer (the relay's log has a line per stream). The number is a constant; changing it is a patch. The stand-in for noVNC tests the proxy and the WebSocket, not noVNC's own page.

## What the relay refused, a phone's battery, and the Wi-Fi rule tested in CI (0.2.32)

Context: with 140 streams per PC the operator saw a refusal only as a `503` at the consumer; whether 7 consumers are enough could only be measured by hand. A phone read no battery, so a phone off its charger shared until it died. The Wi-Fi rule had only unit tests, and the person with the phone had steps only in English.

Decision: the relay counts, per PC, the places taken of the 140 (`streams`) and the streams it refused for them (`busy`), in `GET /pcs`, the PC's `/status` and the minute's log line (`, 3 refused at 140 streams`). A phone with Termux:API reads its battery with `termux-battery-status` once a minute, on a thread of its own with a 15-second limit (the program waits forever when the package is there and the app is not), and gives it to the same wait as a Windows laptop (`lending::hold`, `BATTERY_LOW` under 60% off the charger); `internet status` and the page show it. `tests/internet/termux.sh` renames the container's interface `rmnet0` from the host (`nsenter`) and checks the wait and `--mobile-data`, and puts a `termux-battery-status` that prints 45% in Termux's `bin`. `docs/ANDROID.pt-BR.md` is the step by step in Portuguese. On a phone, `internet on` that stopped a process of another version removes the status that process wrote: `--wait` took it as the answer when it was written in the same second, and `termux.sh` now writes it so. A file committed by mistake (`shot.bin`) is gone.

Cost: Termux:API is a third app and a package; without it nothing changes, and no reading never holds. A reading is a Java process a minute, and the wait can start up to a minute late; one older than 3 minutes counts as none. The battery test makes `termux.sh` about two minutes longer. `busy` counts since the relay started and is not kept across a restart.

## Memory committed to jobs, apart from memory free now; a phone says it reads no battery; actions on Node 24 (0.2.33)

Context: admission on a shared PC compared the memory free now with the new job's limit. A job that has just started uses little of its limit, so on a WSL2 VM of 8 GiB with 1 GiB kept for its owner, a job of 4 GiB started, and a second of 4 GiB found 7.3 GiB free and started too: 8 GiB promised in 7. When both came to use what they asked, the VM's kernel killed one (`oom_killed`), and three of those in half an hour pause the machine. The check said whether the machine has room now, not whether the jobs fit together. Also: a phone without Termux:API showed no battery line, and the person could not tell that the 60% wait was off; the relay's `busy` grew from its start and did not say whether the 140 pinch now; and every CI run warned that its actions run on Node 20.

Decision: two separate checks, in the slot lock. The memory free now stays as it was (`LOW_MEMORY`). Then, on a shared PC, the memory limits of the jobs that have not ended (`memory_limit`, a new column written at insert), plus the new one's, may not pass the machine's memory (the WSL2 VM's on Windows) less `min_free_memory`: the push gets `503` `memory committed` (`JOBS_MEMORY_COMMITTED`), and a pull worker with a job running does not poll while a task of `max_job_memory` would not fit beside it. A job whose limit alone passes that is a `400`, before the memory free is looked at, so it never waits for what cannot come. No new key: the quota comes from the two numbers there are. CPU is not summed: too many processors only make jobs slower. `ROOM_FOR_MORE_SLOTS` divides the same quota, so it no longer suggests slots that would wait. A phone that reads no battery says why in `internet status` and on the page (`TERMUX_API_MISSING`, `TERMUX_API_NO_ANSWER`), as a soft check that never holds. `GET /pcs` has `busy_secs_ago`. `actions/checkout@v7`, `upload-artifact@v7`, `download-artifact@v8`, `docker/build-push-action@v7`, `docker/login-action@v4` and `softprops/action-gh-release@v3`, all on Node 24 with the inputs used here unchanged.

Cost: a shared PC runs fewer jobs at once when they ask for much memory: with the defaults on a 4 GiB VM, one job of 2 GiB at a time, whatever `max_slots` says, where two started before and one of them was likely to be killed. A job's limit is counted from its acceptance, while its image downloads too. Rows written before 0.2.33 have no limit and count as none until they end. A job whose container ended while the worker was not looking still counts until the worker notices. `TERMUX_API_NO_ANSWER` cannot tell a missing app from one Android stopped. The new action majors are taken on their notes and inputs, and the release workflow is proved only by the next release.

## A server profile: many jobs on one Linux machine, started a few at a time; a key per caller; cancel and list (0.2.34)

Context: the owner wanted the same binary on a dedicated Linux server (48 cores, 128 GiB, NVMe, native Docker) running one Selenium container per request for one orchestrator, a Flask API that pushes about a thousand jobs a day for about 200 people. Everything that sized a Linux machine was a PC's choice or none at all. Without the `shared-pc` profile, a job got no limit and the memory it may come to use was not summed. With it, the safety assessment and the owner's consent applied to a machine that nobody sits at. The installer suggested at most 16 slots. The history kept 500 finished jobs, half a day. Seventy browsers pushed in the same second all started in that second. Two sessions of one login knocked each other out. And the orchestrator could not take a job back or ask what was running.

Decision:

- **A third value of the key there is.** `resource_profile = "server"`, asked for by name and refused with `worker_os = "windows"`. It is not a subcommand or a Cargo feature: those would be a second admission path and a second build for what is a set of defaults on the one path. It sets 1 CPU, 1.5 GiB and a 1 GiB `/dev/shm` per job (`default_job_shm`, a new key, for every profile), 10 GiB of disk, a sixteenth of the memory (2 to 8 GiB) kept, the memory limits summed as on a shared PC (`Settings::commits_memory`), at most 5 jobs starting at once (`max_starting`), and 50 000 finished rows in the history. Safety and consent stay off: they protect the person at a PC from the operator, and here the operator owns the machine.
- **Starting a few at a time.** A start is an accepted job until 20 seconds after its container started (`launcher::STARTING_SECS`, a constant): a semaphore of `max_starting` permits, taken before the pull. A job over the number is still `202`, holds its slot, and waits its turn; its timeout counts from its own start. This is not a queue: the job was admitted, and the wait is seconds. A refusal would have made every burst a retry loop at the orchestrator. A pull worker does not poll while every permit is taken.
- **`concurrency_key`**, a request field, the one new field of a request: at most `max_jobs_per_key` (2, a new key) unfinished rows with the same value, counted in the slot lock, one more `429` `CONCURRENCY_KEY_BUSY`. The orchestrator could count its own leases, but only the server knows when a job really ended. A job without it is not counted, so no caller sees a change.
- **`DELETE /v1/jobs/{id}`** is the stop a person on the machine already had (`Launcher::stop`, `reason` `launcher_kill`, now in the contract), and **`GET /v1/jobs?state=running`** lists the unfinished rows with their key and the usage the 30-second readings wrote. That usage goes to the token holder, the operator; it stays out of the callback and the poll body.
- **`pull_policy`** (`always`, the default everywhere, or `missing`): with `missing` an image already on the machine is not asked of the registry again.
- **`/metrics`** adds jobs by state and by end reason, refusals by reason, and the time of pulls and of starts, counted in memory since the process started.
- **The install.** `SHUTUP_AND_RUN_PROFILE=server` writes config.json, not config.toml: config.json is the file `config set`, `config validate` and `doctor` read from an SSH shell without the service's environment, and the page edits, so an agent installs and checks it with commands only. Also `Restart=always`, journald capped at 1 GiB, `ufw` open to `SHUTUP_AND_RUN_ALLOW_FROM` only, and a generated admin password. The doctor adds a cgroup line (`CGROUP_V1`) and, on a server, compares slots with the memory the jobs may commit. The local page's buttons now accept the page's own `https://` origin, since a server's listener has TLS and the page is reached through an SSH tunnel.
- **Left to the orchestrator.** A faster or batched poll: this machine is reached by push, and the 30-second minimum stays for those that poll. A queue, retries, a later start of a refused job, and which server got which task. The page stays loopback only. The agreed exit code for "try again later" (75) is a convention between the image and the orchestrator; the runner reports it and does nothing else with it.

Cost: a burst of 75 jobs reaches its last start about five minutes after the first. A job waiting its turn holds a slot and counts its memory as committed. The memory committed and the free memory refusals stay `503`, as on a PC, not `429`: one status per meaning across profiles, so a caller that treats `429` and `503` alike needs nothing more. A cancel while a job waits or pulls answers `202` and ends it a quarter of a second later. `missing` does not follow a tag that moves. The refusal and timing counters start again at zero at each restart. The history of a server can grow to 50 000 rows in one SQLite file, which is small. A stolen token can now cancel jobs and see their keys.

## A server takes pushes only, runs prepared images, and cleans up when idle (0.2.35)

Context: the server's daily cycle, as the owner runs it: once a day the orchestrator prepares the image; every four minutes it sends up to 200 pushes, each a disposable worker with its env, `job_key` and `concurrency_key`; the server takes what fits and refuses the rest at once; the next burst repeats them. Under 0.2.34 a job whose image was not there pulled it while holding its slot, in the middle of a burst; a server could still be given a `poll_url`; its cleanup was a PC's (once a day, images unused for 30 days, untagged ones left); `/health` said nothing of the disk; a refusal's reason was in `error`'s text, and in `code` for only some.

Decision:

- **Push only.** A config with `resource_profile = "server"` and a `poll_url`, from the file or the environment, is refused when it is read. There is no way to turn the poll on there; the 30-second minimum is untouched for the machines that poll.
- **`pull_policy = "never"`**, a third value, the server's default. A job whose image is not on the machine is refused before the slot lock, `409` `IMAGE_NOT_PRESENT` (`reason` `image_not_present`); nothing is pulled for a job. `POST /v1/images/pull` starts a pull and answers `202` at once, `GET /v1/images/pull?image=` says how it goes; a pull runs once per image at a time, and the image counts as used when it is there, so the cleanup keeps it. The state of a preparation is in memory: after a restart the machine says `ready` or `absent` from Docker. `409`, not `503`: it does not clear by waiting, only by the step the orchestrator skipped. An allowlist by prefix was asked as optional and left out: an entry already allows every tag and digest of its repository, and a prefix would allow `repo-evil`.
- **`reason` on every refusal of a push**, the label `/metrics` already counted refusals by. One stable word per refusal; `error` and `code` stay as they were.
- **The server's cleanup** (when it runs changed in 1.0.0, last entry). Inside `cleanup_hours` (a server's key, the `lend_hours` form, `sun 01-03` by default), at most once in six hours, after 30 minutes with no job running or starting and no image being prepared (`launcher::CLEANUP_IDLE_SECS`): stopped containers of this worker whose job ended, the images no job used or prepared for 30 days, the untagged images, the anonymous volumes no container uses (the filter `all=false`; an older Docker that would also remove named volumes refuses it, and nothing goes), and job logs older than 7 days. `POST /v1/maintenance/cleanup` runs it now or answers `409` `JOBS_RUNNING` with nothing done; it holds the slot lock, so no job is admitted while it runs. The route exists on a server only: elsewhere the daemon's untagged images and volumes are the owner's. A PC's daily cleanup is unchanged.
- **`machine` in `/health`**: memory, disk, CPUs and load, the minimums, what is short now and the last cleanup, read fresh on each call.
- **A job's env** goes into its container and nowhere else: not a row, an answer, a metric, a log line or a callback; an error names the variable, never its value. The `Debug` of a request and of a container's spec print the names only, so a log line added later cannot print a value. A test sends a fictitious value through every route and the log and looks for it.
- **Tested as a day**: 200 concurrent pushes against 20 slots starting 5 at a time, on the mock runtime. Docker in CI runs the accept script, not this burst: two hundred real containers do not fit a hosted runner.

Cost: a burst answers in turn, one admission at a time, plus one Docker call per push for the image before the lock. A prepared image Docker already removed by hand reads `ready` until asked again. The cleanup can wait a whole week on a server that is never idle for 30 minutes inside its window; the manual route is the way then. The callback stays best effort, an hour of tries, and the runner never reconciles: the orchestrator's database is the record.

## When to try again, what to alert on, one Docker question per burst (0.2.36)

Context: after 0.2.35 a server refused a burst's surplus at once, but the orchestrator guessed how long to wait; Prometheus could alert on refusals and nothing else (the disk and memory were in `/health` only, and a failed daily preparation left no trace); each push of a burst asked Docker whether its image was there, two hundred inspects for one image; nothing warned before the disk refused jobs or when the cleanup never found its idle half hour; and the burst was tested against the mock runtime only.

Decision:

- **`Retry-After`** on every `429` and `503` refusal of a push, a fixed number of seconds per `reason` (`launcher::retry_after_secs`): short where a job's end lifts it, long for disk and windows. None on `409`, `400`, `403` or `502`: waiting does not lift those. Constants, not settings.
- **Gauges in `/metrics`**: disk free and memory available now, their minimums, the time each image was last prepared and a counter of failed preparations. The preparation time lives in memory, like the other counters.
- **The image answer is remembered for 30 seconds** (`launcher::IMAGE_SEEN_SECS`) under `pull_policy = "never"`, only when the image is there, behind one lock so the pushes of a burst wait for the first answer. An absent image is asked every time, so a job sent the moment its preparation ends is admitted. A cleanup that removes an image forgets it.
- **Two doctor warnings on a server**: `DISK_NEAR_MINIMUM` under twice `min_free_disk`, `CLEANUP_OVERDUE` when the last cleanup is 8 days old. Soft, like the other waits; never before the first cleanup.
- **The burst against a real Docker in CI** (`tests/server/burst.sh`, in the accept job): 40 pushes to 6 slots, the repeat, `DELETE`, the cleanup refused while busy and then removing an anonymous volume and keeping a named one. Scaled down: a hosted runner does not hold 200 containers.
- **Slots counted by id.** That test found a 7th job admitted to 6 slots: the slots were Docker's running count, then the jobs starting, read in that order; a container that finished starting between the two reads was in neither, and a slot looked free. Now the starting set is read first and Docker's list after, by job id, and a job in both counts once (`Runtime::running_ids`, in place of a count). A job that fails to start between the reads counts for that one reading: refusing one push too many is the safe side.

Cost: an image removed by hand (`docker rmi`) still reads as here for up to 30 seconds; its job then fails at the start instead of a `409`. `Retry-After` is a guess that ignores how long the running jobs have left. A server whose cleanup never ran has no `CLEANUP_OVERDUE`, whatever its age.

## A monitor of servers on the owner's PC (0.2.37)

Context: a server is reached by its orchestrator through the API and by a person through SSH. The owner wanted to watch one server or several from their own PC without SSH: the slots, memory and disk against the minimums, the jobs running, refusals, and a way to cancel a job, plus a manual and the commands to intervene. The worker's local page answers loopback only and edits the config; putting it on the network was ruled out. A plain HTML file opened from disk would need CORS on every server and the browser to trust each self-signed certificate.

Decision:

- **`shutup-and-run monitor`**, a process of its own on the owner's PC with a page on `127.0.0.1:8789` behind `status::local_only`, like internet sharing's: apart from the worker, needing neither Docker nor WSL, started in a terminal or, on Windows, by the logon task `shutup-and-run-monitor` (`monitor on`, with a desktop shortcut; `monitor off`). It runs a copy of the `.exe` in its own folder, not the worker's, so `wsl uninstall --purge` does not break it.
- **The servers' API as it is.** It reads `/health`, `/v1/jobs?state=running` and `/metrics` every 15 seconds (`monitor::POLL_SECS`), and its one write is `DELETE /v1/jobs/{id}` after a confirmation on the page. No route of a server changes, and no CORS is added: the browser talks to this process only.
- **The fingerprint is pinned.** A server's certificate is accepted when its SHA-256 is the one the install printed, whatever it names, and the token is sent only then. "Read from the server" makes a handshake that is always refused, so nothing reaches HTTP, and asks the person to compare. Plain `http` only to loopback (an SSH tunnel).
- **A `401` or a `403` stops the polling of that server** until the person changes the token or presses "Try again": three wrong tokens ban the PC's address for 48 hours, and a monitor would spend them in 45 seconds.
- **The list is `monitor.json`** in the user's own folder (`%LOCALAPPDATA%\shutup-and-run`, `~/.config/shutup-and-run`), mode 600, written only by the page. The page never shows a token again; the export, a download the person confirms, is the one way a token leaves the file, and the import takes it back on another PC. What it reads lives in memory: the last answers and 30 minutes of slots and memory for the charts.
- **The page runs its own script only**: a Content-Security-Policy of `'self'`, no inline script, no library or CDN, so a job key or an image name a server sends cannot become code, and `connect-src 'self'` keeps the page from reaching out. A manual at `/docs`, in the page's language, with the API and SSH commands and the link to the source.

Cost: one more listener on the PC, loopback only. The tokens of the owner's servers sit on that PC, in one file of the user's; a person who can read the user's files can read them, as they could an SSH key. The charts start empty after a restart. A version the monitor runs is the one copied at the last `monitor on`. The server's ban counts the monitor's one failed try with a wrong token.

## The monitor pushes a burst, and a task of the PC can be its request (0.2.37)

Context: the owner's n8n will push the daily work to the servers, and the owner watches from the monitor. They also wanted to push a burst by hand from the monitor, and to send a server a task already set up to run on the PC (a managed container), without retyping it.

Decision:

- **`POST /api/push` on the monitor**: one request as `POST /v1/jobs` takes it, sent `count` times (at most `monitor::MAX_BURST`, 500), every `{i}` in its strings becoming 1 to `count`. With more than one copy, a `job_key` must have `{i}`, or the copies would be one job. The first is sent alone; an answer every copy would get (`400`, `403`, `409`, `401`, no answer) stops the burst there. The rest go eight at a time.
- **Each job is sent once.** The answer lists what was accepted, what was already there (`200`, the same `job_key`) and what was refused, by `reason`, with the largest `Retry-After`. Nothing is kept or sent again by itself: a burst sent again is how a person retries, and `job_key` makes that safe. The monitor stays a window on the server, not a queue in front of it.
- **A task of this PC** is read through the worker's own CLI (`managed list --json`, `managed show NAME --json`), run as a child with no window, which on Windows goes into the distribution as at a terminal. Its definition becomes a request without its policy, with `job_key` of its name and `{i}`. Its secrets come by name with an empty value, since `managed show` never prints one: the person types them, and they go to the server in that request only. The monitor keeps no request, env or secret; the page's request box is not saved.

Cost: a burst is as slow as the server's admission, one at a time there; 500 pushes take a few seconds. A secret typed for a server is in the browser's memory and in that one request, as it would be in any client of the API. The managed list needs the worker on the same PC; on Linux the monitor's user must be able to run `managed list`.

## The monitor keeps values and templates, copies a request for n8n, prepares images and pauses a server (0.2.38)

Context: the owner pushes the same kinds of burst again and again, some with a secret in their env, and builds the daily flow in n8n. Typing a secret into each request, or keeping it in a template, would spread it; a burst whose image was not prepared stopped at `409` and needed curl; pausing a server needed SSH or curl.

Decision:

- **A store of values in the monitor**, `kv` in `monitor.json` (mode 600, in the export). A request names one as `{{kv.NAME}}`; the monitor puts the value in at send time, after numbering `{i}`, so a value is never rewritten, and a name not in the store refuses the burst before anything is sent. The page and every answer show names only. It is local on purpose: a store on the server would be a second database there, and the point is that a request or a template holds no secret.
- **Templates**: a named request, count and server, in the same file and the export. A managed container of the PC comes with its secrets as `{{kv.NAME}}`, and the page names the ones missing.
- **Copy for n8n**, made in the page from the request on screen: a curl for n8n's Import cURL (`{i}` as 1) and an HTTP Request node to paste on the canvas (`{i}` as `{{ $json.i }}`, full response, never error, certificate check off). The token is a placeholder and each value `REPLACE_ME_NAME`: nothing secret is copied.
- **Two more writes**, after a confirmation: `POST /v1/images/pull` (the page follows the state) and `POST /v1/drain`. The routes are the server's own; nothing on the server changes.
- **Alerts**: the browser's Notification API, off until the person turns them on, when a server's state turns to a problem or its disk nears twice its minimum.

Cost: the values sit on the PC next to the tokens, readable by whoever reads the user's files, and travel in the export. A value with `{{kv.` inside is put in as it is. The copied node needs a credential and the `REPLACE_ME_` fields filled in by hand. Alerts show only while the page is open in a tab.

## The jobs that ended, through the API; a job's log in the monitor (0.2.38)

Context: from the monitor the owner saw only what runs now. A job that failed a minute ago left a trace only in `jobs` on the server, over SSH, and a quick look at what it printed needed SSH too.

Decision:

- **`GET /v1/jobs?state=ended&limit=N`**: the rows that ended last, newest first, at most 500 (50 by default), with how they ended and what they used. Like the running list: for the token holder, never env, command, callback or logs. Another `state` is still `400`, and `state=running` does not change.
- **A job's log** is the route that already exists, `GET /v1/jobs/{id}?logs=true` (the last `log_lines` lines, running or ended). The monitor opens it on demand in a dialog, read only, so no confirmation. Nothing new on the server for logs.
- **The monitor reads the ended list** with its other reads, 20 rows; from a server before 0.2.38 the `400` is not an error, the table is just not there.

Cost: one more small read per server every 15 seconds. A log is not masked: a job that prints a secret shows it to whoever holds the token, as `?logs=true` always did.

## `{run}` in the monitor, not a reusable `job_key` on the server (0.2.39)

Context: the owner pushed a test with `job_key` `teste`, it ended, and pushing it again started nothing: the server answered `200` with the job that ran. That is the contract (a `job_key` starts at most one container while its row is in the history), and it is what lets n8n send a task again until its callback arrives. Freeing a key once its job ended would make that repeat run the task twice.

Decision:

- **The server does not change.** A `job_key` stays one job per server for `history_days`.
- **`{run}` in the monitor's burst**: like `{i}`, every `{run}` in the request's strings becomes one value per push, the UTC time (`20261130-142205`), made by the monitor process. A `job_key` with it is a new job on every push; one without it keeps the safe repeat. The page's example is `teste-{run}-{i}`; a task of this PC keeps `NAME-{i}`. The copy for n8n turns it into `{{ $execution.id }}`, the curl into the time of the copy.
- **A `200` says what it found**: the push answer carries, for each `200`, the job's `status`, `reason`, `exit_code` and `ended_at`, and `already_ended` counts the ones that had ended. The page says the key already ran and offers "Push as a new run", which adds `{run}` to `job_key` and pushes again after the same confirmation.
- **Following the person's burst, filtering the ended list, a live log and a one-click fix**, all from reads the monitor already makes: the burst's jobs are matched in the running and ended lists, the ended list is asked with a larger `limit` (at most 500, once per round of polling) while the person shows 100 or 500 or a burst still has jobs not seen; the live log reads `?logs=true` every 5 seconds only while its dialog is open on a running job; a refusal `image_not_present` or `draining` shows the existing prepare or resume button, behind its confirmation. A job ending in failure is one more browser alert.
- **A server whose token was refused gets nothing more from any route of the monitor**, not only the polling and the burst, until the person changes the token or asks again: a live log or the ended list repeating a `401` would reach the ban.

Cost: two pushes in the same second share a `{run}` and the second answers `200`. With `{run}` a repeated burst is not harmless: the accepted jobs run again. The UTC time in a key may read oddly next to local time. A burst of 500 followed for a while is one read of up to 500 ended rows every 15 seconds.

## A snapshot of the monitor, sealed with a password; checks, bulk cancel and summaries from what it already reads (0.2.40)

Context: the owner sets the monitor up once (servers with tokens and pins, a store of values, templates) and wants to move it to a new notebook as one restores n8n or Kestra from an export: point at a file and have the same panel. The export of 0.2.38 carried the list in the clear and only merged it. They also asked for five quick wins: know before pushing whether a burst fits, cancel a burst or a `concurrency_key` at once, find the error in a log, see every server at a glance, and a summary at the end of a burst.

Decision:

- **A snapshot is the export, whole**: the servers, the values, the templates and the page's own preferences (language, chosen server, ended-list filters, alerts; a fixed list of keys, `PAGE_KEYS`), marked `"snapshot": "shutup-and-run monitor snapshot"` with the version and the time. It stays the one way a token leaves `monitor.json`.
- **Sealed with a password, optional and recommended**: AES-256-GCM under a key from PBKDF2-HMAC-SHA256, 600,000 rounds and a random salt, with `ring`, already in the build through `rustls`, so no new crate is compiled. A file's rounds are read within 100,000 to 10,000,000. The password is never stored, logged or repeated in an error, and a lost one cannot be recovered. A file without one is accepted, with a warning on the page, because a person may keep it in a vault of their own.
- **A restore looks before it changes**: a preview lists what would be added, replaced or removed, by name only, never a value. Mirror (the monitor becomes the file) or merge (add and replace by name), all of it or none, through `Monitor::change`. The page's preferences go back to the browser. An export of 0.2.38 and 0.2.39 (the list without the mark) is still read.
- **No CLI for it.** A second writer of `monitor.json` beside the running monitor would be overwritten by the monitor's copy in memory; the page is where the person already is, and the empty page offers the restore.
- **The checks before a push are the page's**: Values missing, the server's state, the free slots, the jobs of the same `concurrency_key`, and one read of the image's state, the route the Check button already used. They estimate; the server decides, and its `max_jobs_per_key` and committed memory are not in its answers.
- **Cancelling several jobs is several `DELETE`s** after one confirmation that names the count, one after another, stopping at a token, certificate or connection failure. No new route on the server or the monitor.
- **The burst summary, the CSV, the overview, the log filter and the error marks** are made in the page from the lists it already reads. A line "looks like an error" by a word list; it is a mark for the eye, nothing acts on it.

Cost: a sealed snapshot is as safe as its password; PBKDF2 slows a guess, it does not stop a weak password. A file in the clear carries every token and value. The checks can say "fits" and the server still refuse (`max_jobs_per_key`, memory committed by others in the meantime). Cancelling 200 jobs is 200 calls. The error marks miss errors in other words and mark lines that only mention one.

## Lending the internet in one line, failover by a login of several PCs, and the relays in the monitor (0.2.41)

Context: the owner lends the internet of three Windows VMs on one Proxmox host and an old phone, each on another connection, and already knows what each machine is for. Setting one up took three values (relay, token, login), a `fit` the install ran when a poll URL was there, and `internet credentials` to collect the password. The VMs start with no one logged on, and the task ran only at a logon. They wanted the monitor to show the relay's PCs and give what goes in a container, and a container to go on through another connection when one drops.

Decision:

- **An invitation**, `sar://ID:PASSWORD@HOST:PORT?token=TOKEN`: `internet on --join` and `SHUTUP_AND_RUN_JOIN` in the three install scripts. It is the three flags in one value, run at the machine, so the consent is the same; it means "this machine only lends", so no worker and no `fit`. An error about it never repeats it.
- **`--at-boot`** (Windows, as an administrator): the same task, triggered at startup as SYSTEM. The logon task stays the default for a person's PC. SYSTEM has no desktop, so presenting and full screen are not read: a missing reading never holds, which is right for a VM. Kept by later `on`s while it stays on, so `on --hours` does not move it back to a logon. Autologon was the other way, with no code, and leaves a session open with a password in the registry.
- **A login of several PCs, `vm-1+vm-2+phone`**, all with one password: each new stream takes the first one, in that order, that is connected with a place among its 140; while the first is up the IP does not change. No relay configuration, no new state: the container's env says the order. A relay-side named pool would keep one password per PC but need a restart to change; a container trying several proxies itself would need code in every robot.
- **`GET /pcs` on the PCs' port too**: the proxy port is on Docker's bridge on purpose, and the owner's monitor is elsewhere. The first line of a connection there is a PC's greeting or `GET `; only `/pcs` with the token is answered. A separate admin port would be one more thing to open; a tunnel, one more thing to keep up.
- **The monitor's Internet relays**: a relay is an address, its token and the proxy as the containers reach it, kept in `monitor.json` and in the snapshot. A new PC's password comes from the system's random source, or is the group's, and is kept as a value `INTERNET_<GROUP>`; the install line, which carries it and the token, is shown once, as it is made, like a generated credential, and the page shows only names after that. The env for containers names the value, `{{kv.INTERNET_<GROUP>}}`, so it can go to a burst or an outside orchestrator with no secret in it.

Cost: PCs of one group share a password, so one leaked opens them all. A stream open on a PC that drops fails; only the next one moves, and a site that ties a session to an IP sees it change. The monitor's read of `/pcs` sends the relay's token in the clear, as the PCs do, until TLS. The invitation line is a secret on the screen for as long as the dialog is open. A task at boot as SYSTEM needs an administrator to install and to update.

## When a PC is connected, the failover of a login of several, and what the relay shows of a PC (0.2.42)

Context: before putting the relay in production, a load test (`tests/internet/relay-load.py`) found three things. A PC counted as connected while the relay held any of its idle connections, and when a home's internet falls those stay open and silent for up to 35 s: every stream of `vm-1+vm-2` in that time claimed one, waited 3 s three times for its answer and got `502`, instead of going out through `vm-2`. In a burst, a PC whose idle connections were all taken for a moment was passed over while it still had places, so streams spilled onto the next PC of the login, another home and another address, often the phone that should be the last. And the relay ran with the 1024 open files a systemd unit or a container gets: a burst over about 450 streams made `accept` fail in a loop that burned a core. The owner also wanted to see, in the monitor, where each PC connects from and how many containers use it, and to know when a client's PC drops.

Decision:

- **Connected is heard from lately**: an idle connection heard from in the last 15 s (`FRESH_MS`, PCs ping every 10 s), or all of them taken by a claim in the last 3 s (`REFILL_MS`) while the PC is heard from; and not after one of its connections failed a claim, until it is heard from again (`Pool::alive`). The relay's list, `GET /status`, the monitor and the choice of a login of several all use it.
- **A login of several moves on at the first silent connection**: one claim per PC, with `ACK_TIMEOUT` (3 s) to answer and to wait for a refill; then the next PC of the login, and the silent one is left out of the next streams. A login of one PC keeps its three attempts: it has nowhere else to go.
- **`from`, `connected_secs`, `users` in `GET /pcs`**: the address of the PC's newest connection (the relay's log already printed it), how long it is connected, and how many addresses have a stream through it now. The rule "never an address" of 0.2.32 was about the PC's address leaving the operator's hands; this is the operator's own relay showing the operator who connects to it, on a route that needs the relay's token, and in the monitor on the owner's own PC. A container never sees another container's address, only a count.
- **Open files**: the relay and `internet serve` raise their soft limit to the hard one at start and say when it stays low; the relay's systemd unit and the internet unit ask for 65536, the compose file too; a failed `accept` pauses 100 ms and is logged once a minute.
- **A PC keeps 64 idle connections** (32 before), and the relay takes up to 128 of one PC: a burst of 140 opened within 0.5 s instead of 0.8 s at an 80 ms round trip. Nothing is in production yet, so the relay and the PCs move together.
- **The compose file names its release** (a test holds it to `Cargo.toml`), runs Docker's init (a stop took 10 s: the relay is PID 1 on `scratch`, which ignores `SIGTERM`), and has 512 MB (socket buffers count in the container's memory) and a log of 30 MB.
- **The monitor** shows each PC's state with its time (connected for, down for), its address, its containers, and the PCs that are down in the relay's line, the card's title and the tab's title. **Copy a message for the client** wraps the one-time line in what it does and a link to `docs/INTERNET-CLIENT.md`, a page for the client and the client's AI assistant. No alias on the relay apart from the PC's id: a client's PC is `ajus`, and any number of containers use that login.

Cost: a PC whose idle connections are all claimed and that stops answering in that moment holds a stream of a login of several for up to 3 s more. A PC whose one connection failed a claim is left out until its next ping (10 s at most), even if only that connection was dead. `from` is the address the relay sees: behind a VPN or a proxy of the client's, not the one its streams leave from. A relay of 0.2.42 with PCs of 0.2.41 works (they keep 32); a relay of 0.2.41 takes at most 64 connections of one PC, which a 0.2.42 PC fills, so one dead connection not yet noticed there gets the next one refused with `too many connections` for a while: update the relay first. The monitor's alert is on its page only: no e-mail or push, which would need a way out of the owner's PC that it does not have.

## Restarting the monitor on Windows, a PC that waits, its version, and the PCs the monitor remembers (0.2.43)

Context: before the first relay in production, the owner found that `shutup-and-run monitor on` on Windows did not replace a monitor already running: `schtasks /End` leaves a process started under `conhost --headless` alive, so the copy of the new `.exe` was "kept", the old version held port 8789, and the new task failed to bind every minute. The worker's update had met the same thing and ended every `shutup-and-run.exe` with `taskkill`, the owner's monitor and internet sharing included. On the relay, a PC whose person paused it, or whose laptop went under 60%, closed its connections and looked down, the same as one whose home lost its internet; a relay that restarted forgot the PCs that were off at that moment, so they left the monitor's list instead of showing as down; and nothing said which release each client ran.

Decision: `monitor on` and `monitor off` end the processes whose command line is a monitor's (`end_processes`: PowerShell and `Win32_Process`, never this process, never another user's), then copy, start, and read the version that answers on 8789 (`MONITOR_NOT_STARTED` when it is not this one). The worker's update ends only command lines of `wsl serve` (and, as before, processes whose command line it cannot read). `install.ps1` runs `monitor on` when the monitor's task is there. A PC that waits keeps one connection that greets the relay with a last word, `v=0.2.43,w=CODE,r=SECS`; the relay keeps it apart and never claims it, and `GET /pcs` has `waiting` and `version`. Every greeting of a 0.2.43 PC ends with `v=`. A relay older than 0.2.43 refuses a fifth word; the PC then greets that relay without it until it restarts or the relay changes. The word has an `=`, which no token has, so a relay never reads it as one. The monitor keeps in `monitor.json`, per relay, each PC it saw connected and when it was last seen so (written when it connects and when it drops, not at every read), shows one that is missing from the relay's list as down, and lets Forget remove it.

Cost: one PowerShell start (about a second) in `monitor on`, `monitor off` and the worker's update. A waiting PC holds one connection on the relay. A PC of 0.2.43 with a relay of 0.2.42 and no token sends the word as if it were a token, which that relay ignores; its waiting connection is then an idle one that answers a claim with `NO`, and a login of several leaves it for the next PC: update the relay first, as the docs say. A PC seen once stays on the list, down, until Forget, the load script's `load-` PCs too. `monitor.json` is written a few times a day more. The version column compares with the monitor's own version, not the relay's.

## The proxy for containers anywhere, the public invitation, and abuse observed rather than prevented (0.2.44)

Context: the owner is putting the relay in production on a VPS whose other services go out through cloudflared and Caddy. Their daily job pushes dozens of containers to a dedicated machine and, when it has no slot, to serverless workers of any provider; any of them must use a client's connection with no VPN, no fixed address and no configuration on the relay. They also want clients to join from a public invitation, approved in the monitor, and abuse watched with flags and a provisional suspension that a person lifts, without friction before any threat shows up. Until 0.2.43 the proxy answered any address that reached it, and the docs kept it off the internet (a VPN for another datacenter). The owner's image, rpa-worker-selenium, reads `EGRESS_PROXY_URL` and sends Chrome, Firefox and Java through a forwarder of its own; with only `HTTPS_PROXY`, which the monitor wrote, its Chrome went out through the datacenter.

Decision:

- **Who the proxy answers**: private addresses, and those of `--proxy-from`, which takes `any`. The compose file sets `any` and publishes 8080, so the PC's password (16 to 128 characters, random) is the guard; a list (`IP,IP/28`) closes it for those who want to. `install.sh` and the `docker run` line keep the proxy on Docker's bridge. A port of `--open` has no login and answers private addresses only, whatever the list. "Private" is `internet::is_public` turned around, the test a PC uses for destinations.
- **The public invitation**: with `--public` (on in the compose file, and only with a token), a PC may join with no token, marked `public` in `GET /pcs`. The line is `sar://HOST:PORT`, with no login and no token, so it can be published. No approval state on the relay: an unapproved PC needs no gate, because nobody but the PC and the relay has its password; Approve in the monitor takes it (`GET /pcs/ID/secret`, with the token) into a value `INTERNET_<ID>`. The token stays the operator's key and the private invitations'.
- **Flags, not blocks**: the relay counts, per PC, streams to mail ports and to ports other than 80 and 443, and the addresses that used it in the last hour (more than 20 is a flag), and, per address, wrong proxy logins in the last hour (20 or more is a suspect). They are in `GET /pcs`, in the log once, and in red in the monitor and its tab's title. Nothing is refused for them.
- **Suspension**: `POST /pcs/ID/suspend` and `/resume`, with the token, from the monitor's Suspend and Release. A suspended PC stays connected and carries no new stream. The relay keeps it in memory (it keeps nothing on disk); the monitor keeps it in `monitor.json` and sends it again when the relay's list says that PC is not suspended.
- **The monitor's env** writes `EGRESS_PROXY_URL` beside `HTTPS_PROXY`, and the invitation dialog has one more kind of machine, a container elsewhere, `EGRESS_PROXY_URL=http://ID:PASSWORD@PROXY`, shown once with the install line, which already carries that password.
- **The domain is DNS only**: ports 7000 and 8080 are not HTTP sites, so neither the cloudflared tunnel nor Caddy carry them.

Cost: the proxy's password and the sites' names cross between a container and the relay readable, and anyone with a PC's password uses it from anywhere until the operator notices a flag and suspends it; the flags see volume and ports, not intent. A relay restart lifts every suspension until the monitor, which runs on the owner's PC, reads the relay again. The relay's token now also gives every PC's password, and crosses in the clear to port 7000. A public PC can take the id of an invited PC that is offline, which blocks it until one of them leaves (no hijack: the passwords differ). The flag thresholds are constants. A relay of 0.2.43 ignores `RELAY_PUBLIC` and `RELAY_PROXY_FROM`, and its proxy answers every address.

## ARM servers (0.2.45)

Context: the owner has an ARM server (4 vCPU, 24 GB, Oracle's Ampere) and their main job image, rpa-worker-selenium, is built for ARM too. The code had nothing tied to x86 (the Android aarch64 build compiled all of it), but the release had one Linux binary, x86_64, `install.sh` always fetched it, and both images were amd64 only.

Decision: the release adds `shutup-and-run-aarch64-unknown-linux-musl`, built natively on GitHub's ARM runner (free for a public repository), listed in the same `SHA256SUMS` after the x86_64 line, which stays first. `install.sh` picks the asset by `uname -m` (`x86_64`/`amd64`, `aarch64`/`arm64`) and stops with a message for any other. CI's `musl` job is a matrix of both, each with the same install from a local release and smoke (pushed and polled tasks), and the ARM one also runs the tests. The worker's and the relay's images are one image per architecture, from that architecture's release binary (the Dockerfiles copy it into scratch and run nothing, so no emulator), pushed as `<tag>-amd64` and `<tag>-arm64`, and `<tag>` and `latest` are an index of both made by `docker buildx imagetools create`. Windows stays x86_64 (its `.exe` fetches the x86_64 musl asset for WSL2).

Cost: two more tags per release in each package, and an ARM leg in every CI run, which the Windows update job waits for. A release fails if the ARM runner is unavailable. The aarch64 binary is not checked on a real Oracle machine by CI, only on GitHub's ARM runner. Windows on ARM is not covered.

## TLS on the relay, two tokens, and certbot beside it (0.2.46)

Context: the relay goes on the internet: PCs in homes, containers anywhere (another VPS, AWS Fargate, serverless), the owner's monitor on a notebook. Until 0.2.45 every link was plain TCP: a PC's password, the relay's one token and the sites' names crossed readable, and the one token both joined PCs and opened every PC's password. The consumers cannot depend on a VPN, fixed addresses or software of ours, and the operator's server already runs Caddy and cloudflared, which carry HTTP only and are not to be changed.

Decision:

- **TLS in the binary, around the same protocol.** `rustls` with `ring`, `tokio-rustls` and `webpki-roots`, all already in the lock through `reqwest` and `axum-server`: no new crate. A connection is a boxed stream (`tls::Stream`), so the greeting, the pings, the claim and the splice are unchanged. Both ports speak TLS when the relay has a certificate; the `--open` ports stay plain (private addresses only). A sidecar (stunnel, haproxy) would have needed no Rust on the relay, but it hides the client's address, which the flags of abuse read, unless the relay learns the PROXY protocol; and the PC and the monitor needed code anyway.
- **No silent plain.** The relay starts with a certificate or with `--plain`, said in its first line, never by default. A PC with `sars://` (`relay_tls`) never dials in the clear, and `on` keeps it for the same relay. The operator's routes never answer in the clear on a relay with a certificate. A mixed port (sniffing TLS by its first byte) was offered for a migration and declined: no relay was in production.
- **Trust**: the authorities Mozilla trusts, built in, so a Let's Encrypt certificate needs nothing on the PC; or a pin, the SHA-256 of the certificate (self-signed) or of a private authority it presented, which then checks the chain and the name and survives renewals. No mTLS and no certificate per PC: a PC proves itself inside TLS with its id, password and the PCs' token.
- **Two tokens.** The PCs' token joins PCs and goes in the private invitations; the operator's token alone opens `/pcs` and below. With TLS both are required and must differ; without TLS the operator's is optional and the old single token keeps working. No roles, OAuth or JWT.
- **Certificates by certbot, not by the binary.** The compose file has a `certbot` service (`certbot/dns-cloudflare`, DNS-01: no port 80 or 443, nothing of Caddy) that issues on the first start and renews twice a day when due, ECDSA. The relay reads the files again every 10 minutes (or on `SIGHUP`) through certbot's `live/` links, and takes a new pair only when it loads, matches its key and has not expired: a failed or half-written renewal keeps the certificate in use. A restart after renewal was acceptable but cuts every stream and, until the monitor resends them, forgets suspensions; the reload is about 30 lines and a test. An ACME client in the binary would have saved one service and added a protocol, a DNS provider's API and its secrets to every relay.
- **Chromium logs in to no proxy.** Not solved in the relay: rpa-worker-selenium's own forwarder (`EGRESS_PROXY_URL=https://...`), Playwright, Puppeteer and SeleniumBase do it, and CI runs that image on amd64 and arm64 against the HTTPS proxy (`tests/internet/tls.sh`). An address remembered after a login was considered and left out: a new kind of authorization.

Cost: every PC must be updated and invited again (`sars://`); a 0.2.45 PC cannot reach a TLS relay. The relay spends about half a millisecond of CPU per handshake and some 15 KB more per connection (docs/SIZING.md). A certificate that expires stops every PC and container, by design: the relay's log and the monitor warn 14 days before. The Cloudflare token on the server can edit the zone's DNS. The relay still sees what it carries, as the end of the TLS. Suspensions stay in the relay's memory, and the PC's refusal of its own network keeps its current list; both are proposed as separate patches.

## Checks that fail early, secrets that fail closed, and a page for people (0.2.47)

Context: the project grew to three workflows, three compose files, a contract of JSON files and a monitor the owner uses every day. Some mistakes only showed late: `release.yml` and `image.yml` run on `main` only, so a mistake in them appeared on release day; a compose file or `.env.example` that drifted apart appeared on the operator's server. A release was built from the merge commit while CI ran on it in parallel, never waiting for it. Nothing read RustSec. And an `internet.json` that did not read (a write cut by a power loss, a hand edit) was taken as "never turned on": the next `internet on`, which an update runs too, made a new id and password, so the PC came back to the relay as a stranger and its containers got 407, with nothing saying why.

Decision:
- **An unreadable `internet.json` is said, never written over.** `load_settings` tells missing from unreadable. Unreadable is `INTERNET_SETTINGS_UNREADABLE` in `status`, the doctor and the page's status; `on`, `pause`, `credentials` and the page's stop refuse; `serve` keeps the settings it runs with and says so once; `off --forget` is the way to start over. Its message names the file and the kind of fault (broken, cut short, a wrong field) and a line and column, never serde's own text, which can quote a value, and a value there can be the password.
- **Secrets fail closed.** `internet.json` is written mode 600 from its first byte (`config::write_private`), not 644 and then 600. The certificate passthrough's folder modes and its deletion return their errors: a job does not start with world-readable copies in a folder whose `chmod` failed, and `certificate disable --forget` says when a file stayed.
- **A release waits for its own CI**: `scripts/wait-ci.sh` in `release.yml`'s first job polls `ci.yml`'s run on the same commit and stops the release unless it passed. CI red: fix or re-run it, then "Run workflow". A release now takes CI's time (about 40 minutes) before it builds.
- **Fast checks in CI's first job**: `scripts/lint-config.sh`, `actionlint`, `cargo-deny`. Dependabot monthly and grouped, the relay's own image excluded (the release bumps it).
- **The monitor's ended jobs fold** into one line, how many and how many failed, closed by default and remembered: the home page is the servers and what runs now.
- **A page for people who will not read the README**: `site/`, two static pages without a script or anything from outside, the README's pictures, published by `pages.yml`. The monitor's pictures come from a made-up scene, so nothing of a real deployment is in them.

Cost: a release starts about 40 minutes after the merge. A RustSec advisory published on any day turns the next CI red until it is updated or written into `deny.toml`'s `ignore`. `actionlint` and `cargo-deny` are downloaded by CI at a fixed version. The page is a second place to keep true; `site/` is short on purpose, and every claim on it is one the README makes. GitHub Pages is turned on once in the repository's settings (Source: GitHub Actions); the workflow cannot do it with its own token.

## Taking control of a job's screen from the monitor, one at a time (0.2.49)

**Context.** On a server running 15 browser jobs with noVNC, a job stuck on a captcha, a second factor or an unexpected dialog needs a person for a minute. Until now the screen was only on the server's own page, view only, through an SSH tunnel, one link at a time; taking control meant changing noVNC's own setting. The owner wants it from the monitor on their PC, without setup, one job at a time. And the person at a PC running jobs locally may want to watch and control them too: the service is theirs. Looking at it, one more thing: noVNC's page comes from the job's container and was served on the local page's origin, where its script could post to the page (the owner's authorization, a pause) while someone watched.

**Decision.**

- **The API reaches a job's screen with the token**: `GET /v1/jobs/{id}/screen` says whether its noVNC answers (`200` `{"id","screen":"ready"}`, or `404` `SCREEN_VIEW_OFF` / `SCREEN_NOT_AVAILABLE`), and `GET /v1/jobs/{id}/screen/...` is the same proxy as the page's, files and the WebSocket. The same address from Docker's inspect, the same one port; a request still has no port, network or mount field.
- **`screen_view` is on by default under `resource_profile = "server"`**: the machine and its jobs are the owner's. Off elsewhere until the owner turns it on at the machine; set off on a server, it stays off.
- **The monitor takes one job's screen** after a confirmation (**Take control** on a running job): it asks the server, then serves that job's screen on a listener of its own on 127.0.0.1, a port the system gives, and opens it in one tab. Every request there is that path of `/v1/jobs/{id}/screen` on the server, with the token, over the pinned certificate; the browser never holds the token. Taking another job's screen, or **Close** on the bar the page shows, ends the joined WebSocket. A path with `..`, `%2e` or a backslash is refused: the URL library would resolve it, and the job's page could reach the server's other routes with the token.
- **The worker's TLS port serves upgrades.** It was `http1_only()`, and with it axum-server serves a connection without upgrades: the screen's WebSocket never crossed TLS, on the page of a server either. Now its auto mode, with ALPN offering only http/1.1 as before; a client that speaks HTTP/2 anyway, by prior knowledge, gets no stream (`max_concurrent_streams(0)`), so no request is dispatched and the first request's deadline closes it, the bound that `http1_only()` was there for (`tests/screen/h2-prior.py`).
- **The local page links to watch and to control**, and the screen moved off the page's port to a listener of its own on 127.0.0.1 (`screen::serve_local`), a WebSocket only from that listener's origin. The page's and the monitor's origins never serve a container's page.

**Cost.** Whoever holds a server's token, the orchestrator included, can see and use a running job's screen: a site the job logged in to, a document it opened. That token could already run any allowlisted image with any env, so the reach grows by what a job shows, not by a new kind of power; a server can set `screen_view` off. The screen's listeners take a port the system gives, so a person reaching the page through an SSH tunnel no longer gets the screen links working through it: the monitor is the way from another PC. noVNC still has no password, and another container on the same Docker bridge still reaches its port 6080. Every file of noVNC crosses the network once per tab, with the token, over TLS; the WebSocket is joined byte for byte, as on the page. Tested against a real Docker in CI (`tests/screen/linux.sh`, a stand-in for noVNC), not yet against a real noVNC on Windows (docs/WINDOWS-PENDING.md).

## A server reached through the relay, with no domain and no open port (0.2.50)

**Context.** A new server meant a domain, a certificate and a reverse proxy (Caddy) in front of it, or a port opened to the orchestrator's address. Some machines the owner runs jobs on are a client's, behind the client's VPN or NAT, where nothing can be opened. The owner already runs a relay for internet sharing, which PCs dial out to and keep connections on, and wants one monitor for every machine.

**Decision.** The same relay reaches servers. A worker with `resource_profile = "server"` and `reach` dials the relay's PCs' port as a server and keeps 8 connections open; `https://RELAY:7000/s/ID/...` on the relay takes one per request, says who asks (`H ADDRESS`), strips the prefix, replaces `X-Forwarded-For`, adds `Connection: close`, and splices the two. The worker serves its own API there, with its own token and bans; the local page is never on it. A server joins with the servers' token, an HMAC of a fixed text under the operator's token, which the monitor computes and no PC holds; the PCs' token and the public invitation never make a server, a server is no proxy, and its secret is never handed out. The monitor's **+ New server** makes the install line and adds the server, its URL on the relay and pinned to the relay's certificate. ngrok and other tunnels were weighed: a third party in the path of every job, a paid tier for stable names, and one more account per client; the relay was already ours.

**What it costs.** The relay terminates TLS: it reads every request, its body and the server's token, so it is as trusted as the monitor; a relay `--plain` answers the route on private addresses only. One request per connection, and no keep-alive (`// shortcut` in `to_server`: a burst waits a round trip for the next connection; multiplexing when a burst needs it). Whoever holds the operator's token can make a server's line, and a server registered under an id holds it as a PC does (`RESERVE`, 10 minutes) against another secret. A server's bans see the caller's address as the relay reports it, and a monitor on the relay's own machine shows as `0.0.0.0`, never as local.


## A Windows server that runs scripts, without WSL (0.2.51)

**Context.** Some of the owner's work needs Windows itself: a desktop program, Office, a certificate in a token. It runs today on Windows VMs he keeps logged on, from `.bat` files and the Task Scheduler, where a script that does not close leaves Python, Chrome, its driver or Excel behind, logs are scattered and nothing outside the VM sees what ran. Several of those VMs are behind a client's VPN. The rules said a Windows machine is a client's PC, a job there is a container in WSL2, the `.exe` never runs scripts, and `server` is refused on Windows. The owner approved an exception for this case and chose its shape: a script's URL in the request, a local folder that keeps the scripts and fetches one again only when it changed, the logged-on session, and the relay to reach it.

**Decision.** `resource_profile = "server"` on the Windows `.exe` itself is a Windows server. Only the runtime changes: `native::ProcessRuntime` implements the same `Runtime` as Docker, so admission, slots, `concurrency_key`, the history, the logs, callbacks, `/metrics`, `reach` and the monitor are the Linux server's. A job's `image` is a script's address (`.py`, `.ps1`, `.cmd`, `.bat`, `.exe`) and `command` its arguments; the allowlist lists addresses and folders of them, matched on the plain form of the address. "Pull" is a conditional GET into `scripts_dir` (`pull_policy` `always`, the default there: one round trip that answers `304`), a `#sha256=` pin runs a matching copy without the network, and a failed fetch with a copy here runs that copy. The process starts suspended in a Job Object of its own (memory limit, CPU hard cap, `KILL_ON_JOB_CLOSE`) and is resumed once inside, so nothing it starts escapes; when it ends, the rest of the job is ended too. The server's own variables never reach the script.

Reusing `image` for the address, rather than a new field, keeps every caller as it is: the monitor's burst, its "prepare" (`POST /v1/images/pull` fetches a script), n8n's nodes, the poll-free push. The address cannot be taken for an image: a container image is `400` on a Windows server and an address is `400` elsewhere.

**What it costs.** Whoever holds the server's token runs any script under the allowlisted folders as the logged-on user, with that user's files and network: the VM is the owner's, and the allowlist is what bounds it, so a folder entry should be one the owner controls. A restart or an update of the server ends the scripts then running (the Job Object ends with its handle); they are reported `interrupted`, never run again. `oom_killed` is a reading of the peak against the limit, not Windows' own notice (`// shortcut` in `oom_killed`). No `/dev/shm`, no screen through the API (RDP or the hypervisor's console show the session), no network or disk figures per job. A running `.exe` script cannot be replaced while it runs, so a new version of it fails the job that wanted it until the old one ends. Reaching an address whose server needs a login (a private repository) is not there yet: the address carries no login by design. Its installer came in 0.2.52 (below).

## No presentation in a session no one is at, and a way to lend through one (0.2.51)

Context: a Windows VM in the owner's datacenter, reached by Remote Desktop and lending only its internet (installed with the monitor's line for a Windows VM: `internet on --at-boot`, as SYSTEM), waited for ever with `USER_PRESENTING`. `SHQueryUserNotificationState` was read as if a person sat at the screen; in session 0 (SYSTEM, the at-boot task) it answers S_OK with a "busy" state, and a Remote Desktop session left disconnected has no screen anyone sees either. We had written that SYSTEM had no reading at all; it has a wrong one.

Decision: the reading is asked only in a session someone is at (`wsl::session_active`: not session 0, and `WTSQuerySessionInformationW` says `WTSActive`); outside one, nobody presents. A state Windows does not give keeps the reading, so a person's PC is never less careful. On top of that, an explicit acceptance, like `lend_on_metered`: `lend_on_presenting` for the worker (a config key, the local page's open form, `config set`), `internet on --lend-on-presenting` for internet sharing, both `lending::Accepts`, off by default; the battery, the hours, the metered network and the pauses still hold. The monitor's line for a Windows VM sets it (`SHUTUP_AND_RUN_LEND_ON_PRESENTING=1`), the line for a person's PC does not. `internet on` with no relay given runs again on the relay already set, keeping the id, the password, the token and TLS, so the setting changes on a machine already lending without a new password or a reinstall; like every `on`, it takes the conditions given now. No change to the relay's protocol.

Cost: a person who presents through an active Remote Desktop session is still seen as presenting, and a VM whose owner keeps such a session open needs the setting. A machine set with it lends during a real full screen too; that is the owner's call, said by name.

## The env for containers with the real password, on an explicit ask (0.2.51)

Context: the monitor's Env for containers wrote `{{kv.INTERNET_<GROUP>}}` for the password, and the page never showed a value. An orchestrator outside the monitor (Kestra, n8n, the owner's API) needs the real value, and copying it by hand from the invitation, shown once, was the only way.

Decision: two buttons, **Copy ENV with the password** and **Copy JSON with the password**, after a confirmation, ask `POST /api/relays/env` (the monitor's page only, loopback and its own origin), which builds the same four variables with the password of the PCs ticked, from Values. The default stays the placeholder. The page copies the text and keeps nothing.

Cost: the one answer of the monitor that carries a value. It is narrowed to the proxy password of PCs on that relay's list (the same the invitation and "A container elsewhere" already show), never a server's token, the relay's tokens or another value.

## The Windows server's install line (0.2.52)

Context: a Windows server (0.2.51) was set up by hand: a config.json in the user's profile, a logon task, and the update was a guess (`install.ps1` over it ran `wsl update`, which fails where there is no WSL, and put the old `.exe` back).

Decision: `install.ps1` with `SHUTUP_AND_RUN_PROFILE=server`, the same variable as `install.sh`, and the same ones for the monitor's line (`SHUTUP_AND_RUN_REACH`, `SHUTUP_AND_RUN_API_TOKEN`). It writes config.json once, as `install.sh` does (the `.exe` then validates it, and an invalid one is removed), with `listen` on loopback in plain HTTP; `reach` is the way in from elsewhere. It registers `shutup-and-run-server` as the WSL worker's task is registered (`Register-ScheduledTask`, a logon trigger for this user, no elevation, restarted on failure), and checks `/health`. A config already there makes the plain line the server's update. It refuses a PC with the WSL worker's task, and a poll URL.

Cost: no certificate is made: PowerShell 5.1 cannot write a PEM key without a library, and a server on the network in plain HTTP would carry its token in the clear. A server reached directly, not through the relay, gets its certificate and `listen` by hand. `config set ... --apply` did not restart a Windows server until 0.3.13 (it signals a Linux process); the install line does. Memory for Windows itself is 4 to 8 GiB, where Linux keeps 2 to 8.

## A server shared with its client's monitor (0.2.52)

Context: the owner watches every server from one monitor. A client whose bots run on a server of the owner's wants to watch and drive them too, from their own PC, while the owner keeps supervising.

Decision: **Share with its client** on a server's card exports a snapshot narrowed to that server, its token and the templates bound to it (`POST /api/export` with `server`), always sealed with a password, marked `share` in the clear so the client's **Restore snapshot** merges it by default. The same file format and import as a whole snapshot: no new route, no new file kind, nothing on the server.

Cost: the client holds the server's one token, so they can do on it all the owner can through the API (one machine, one bearer token: no read-only or per-person token). Taking it back is changing the token on the server and in the owner's monitor. Two monitors poll the same server, each every few seconds; a server's bans count both. Templates may name Values the client does not have; they fill them in on their side.

## An update keeps the profile the service runs (0.2.53)

Context: a server (`resource_profile = "server"`, config.json) updated with the plain install line, without `SHUTUP_AND_RUN_PROFILE`, became a worker: `install.sh` decided the profile from that variable alone, so it wrote a worker's `env` with a new token and a `config.toml`, and pointed the unit at `config.toml`. The service then took only the new token; the CLI, which reads config.json when it exists, still showed the old one; the monitor got `401`. The installer's own check passed, because it asked with the new token.

Decision: without the variable, `install.sh` takes the profile of what is installed: the config the unit names (`SHUTUP_AND_RUN_CONFIG`) and that config's `resource_profile`; with no unit, the files. A config.json beside a config.toml with nothing to tell which is meant (the state that update left: the unit on config.toml, a server's config.json) changes nothing: it says to run again with `SHUTUP_AND_RUN_PROFILE=server` or `worker`, a value said by name that it now takes. `worker` on a server is refused. No file is removed; a second config is named in the install's output and by the doctor (`CONFIG_FILES_BOTH`). After the restart the install checks that the service is active, runs on the file meant, and answers `/health` with the token of that file; a `401` is a failed update. An update keeps the binary and unit it replaces in `/var/lib/shutup-and-run/previous/` and puts them back when the check or a later step fails. `tests/server/update.sh` (CI, x86_64 and aarch64) runs both profiles through fresh installs, updates, stray configs, that broken state and a binary that does not start.

Cost: the rollback covers the binary and the unit, not the config: an update writes the config only when asked (`SHUTUP_AND_RUN_API_TOKEN`, `SHUTUP_AND_RUN_REACH`), and `config set` keeps its own `.bak`. A certificate the operator replaced with one that does not name the address the service listens on cannot be checked without sending the token unverified, so `/health` is then reported as not checked rather than failed. Changing a server into a worker takes an uninstall and moving config.json away.

## The install on someone else's server (0.2.55)

Context: the server profile was installed on a third party's Ubuntu 22.04, reached over a VPN, with 29 containers of other services (#95). The download of the binary was slow and silent, so it looked stuck; then the install stopped with `config.json is not JSON: trailing comma`. Bash before 5.2 leaves a `$'\n'` inside a heredoc's `${allow%,$'\n'}` as it is, so the allowlist kept its last comma; CI's runner has bash 5.2 and never saw it. On the way, the operator found that a missing `curl` would have installed `docker.io` over Docker CE, and that the journal cap is the whole machine's.

Decision: the allowlist is joined with no comma after the last, outside the heredocs, and `tests/server/allowlist.sh` reads what both heredocs write as JSON and TOML, under the runner's bash and bash 5.1 in `ubuntu:22.04` (CI's first job). The config is written beside `config.json` and put in place only after the binary validates it, with the one error line, the binary's version and bash's. Each step is named before it starts; the download shows its progress on a terminal and treats a stall (under 1 KiB/s for 60 seconds) as the failure, retried three times from where it stopped, never a total time limit; a binary already installed that matches `SHA256SUMS` is not downloaded again. Only missing packages are installed; Docker's service is started only when it is not running, and one that runs and does not answer `docker info` in 30 seconds stops the install untouched. The journal cap is written only when the machine sets no `SystemMaxUse` or `MaxRetentionSec` of its own, not with `SHUTUP_AND_RUN_NO_JOURNALD=1`, and journald restarts only when that file changes. The summary adds the relay's answer, read from the doctor (`RELAY_OK`, `REACH_*`) for 20 seconds at most.

Cost: a machine with its own journal limit keeps it, which may be more than 1 GiB. The install does not reserve memory for the other services by itself: it says how many other containers run, and `min_free_memory` and `max_slots` are the operator's to set (docs/SERVER.md, "On a machine with other services"). The server's cleanup still removes the machine's untagged images and unused anonymous volumes, other projects' included; that is written down, not changed here.

## The monitor as a web panel, and a link for a client (0.2.56)

Context: the owner runs the monitor on a Windows PC and wants it from anywhere, on the machine where the relay, Caddy and cloudflared already run. A client, who in practice has one server, should follow its running jobs and their logs without installing anything. **Share with its client** (0.2.52) hands the client the server's one token, so the client can do everything with it, and the client needs a PC with the monitor.

Decision:
- **The panel.** `monitor web` serves the same routes as the monitor (`monitor::routes`), behind the owner's proxy, as the image `shutup-and-run-monitor`. It is the binary, in scratch, built and pushed by the release workflow beside the relay's. Its data is a volume on `/data`: monitor.json comes from a restored snapshot.
- **The owner's access.** There are no accounts. One administrator's credential, made at the machine's terminal and printed once, opens a 12-hour session kept in memory. Only the credential's SHA-256 is on disk, and a new credential ends every session. The screen and the PC's managed containers are left out of the panel.
- **A client's link.** It is a random secret per client and server, and only its SHA-256 is kept. The link becomes a cookie, so it leaves the address bar. It shows the running jobs of its server, field by field, and the log of a job that is running there. Rotation and revocation take effect at the next request. A link is read only. The server's token stays in the panel.
- **The access log.** Every sign-in, page, action and link goes to a JSON-lines file, kept 30 days and shown on `/web`. Ten wrong attempts from one address in 15 minutes make that address wait.
- **Sizing.** `tests/monitor/web-load.py` sizes it, and its numbers are in SIZING.md. `tests/monitor/web-image.sh` (CI) runs the image.

Cost:
- **What a leak would give.** The panel's volume and the credential each give what the PC's monitor gives: control of every server on the list. The panel holds the servers' tokens on a machine that answers the Internet through the proxy. It is only as safe as the credential, the proxy and the machine.
- **Plain HTTP.** The panel trusts the proxy for TLS and for `X-Forwarded-For`. A port published on a public address would expose it in the clear, and the compose file publishes it on loopback only.
- **Sessions and limits.** A restart signs the administrator out, and the wait after wrong attempts restarts with it.
- **What a link cannot do.** A link cannot yet watch or take a screen: the screen needs an origin of its own behind the proxy. A link cannot narrow to some `job_key`s. A client who keeps the link can read until it is rotated.

## A client's link with permissions, and screens on a name of their own (0.2.57)

Context: a client wants to see the automation itself, not only its log, and sometimes to stop it or take over. The owner wants to choose that per link. The screen cannot be served on the panel's origin: noVNC's page comes from the job's container, and there its script would call the panel with the visitor's cookie (0.2.49 kept the monitor's screen on a listener of its own for the same reason). noVNC's `view_only=1` is a word of the page, which the client controls.

Decision:
- **Permissions on the panel, not in the link.** Each link has four ticks: logs (the default, as in 0.2.56), watch the screen, control it (which includes watching), cancel. They are kept with the link's record in `web-shares.json`; the link stays a random secret. That is a signed link without the signature: nothing the client holds can be edited into more, and a change, a rotation or a revocation holds at the next request without sending a new link. A link of 0.2.56 reads as logs only.
- **A second name for screens.** `--screen-url` (`MONITOR_SCREEN_URL`) names it, and a second listener serves it, answering nothing but screens and only to that name; the panel answers nothing to it. The panel's page gets a ticket (random, used once, a minute), the new tab opens it on the screens' name, and it becomes a screen of that browser: an id in the path and a `__Host-` cookie that must match. `SameSite=Lax`, since the tab arrives from the panel's page on another name.
- **Asked again, always.** Every request of a screen checks the link or the administrator's session, the tick, and that the job still runs in the last reading. The open WebSocket checks on every change of links and sessions and every five seconds, and closes.
- **Watching enforced by the proxy.** A screen opened to watch passes the browser's half through `src/viewonly.rs`: it reads the WebSocket frames and the RFB messages and forwards only SetPixelFormat, SetEncodings, FramebufferUpdateRequest, EnableContinuousUpdates and ClientFence. Keys, pointer, clipboard, SetDesktopSize and xvp are dropped. RFB 3.3, another security type, a text or compressed frame, or an unknown message end the connection.
- **The wait never holds a right secret** (issue #100). Ten wrong credentials, links or tickets from one address in 15 minutes still get `429` and a line in the access log, but the right credential and a valid link open during the wait. Each is 256 random bits, so the wait protects nothing a guess could reach, and holding the right one let anyone lock the owner out from a shared address (behind a proxy that loses the visitor's, every visitor shares one). Nothing is banned by itself: the owner reads the log and decides, as with the relay.
- **Cancel** for a link is the monitor's own `DELETE /v1/jobs/{id}`, after a confirmation on the page, for a job its server's last reading lists as running. The server's answer stays the administrator's; the client gets ok or a status.

Cost:
- **Screens share one origin with each other.** A job's page could read another screen open in the same browser. For a client that is their own server's jobs. For the administrator it is any server's: a job's page sees the other screens the administrator has open at that moment.
- **The filter knows noVNC's protocol as noVNC speaks it.** A VNC client that negotiates RFB 3.3 or VeNCrypt cannot watch through a view-only link, only through one that controls. A new client message in noVNC would close a view-only screen until the filter learns it.
- **Bandwidth.** Every screen crosses the panel's machine twice. The CPU is small (SIZING.md); the link of the machine is what grows.
- **No `job_key` filter yet.** A link still shows every running job of its server.

## A shared PC's job is 1.5 GiB, and a PC sold with 8 GB is not small

Context: under `shared-pc` a job got 2 GiB, and a new one needed 2 GiB free (`SHARED_PC_MEMORY`, half of the machine under 4 GiB). The owner's browser image runs in about 1 GiB and peaks near 1.3 GiB (rpa-worker-selenium's own sizing), and the `server` profile already gives 1.5 GiB. Separately, a PC with under 8 GiB was small (`SAFETY_SMALL_MACHINE`), so its owner had to authorize jobs. A PC sold with 8 GB reports 7.6 to 7.9 GiB to Windows, because the firmware and the graphics keep the rest, so every one of them asked.

Decision:
- **1.5 GiB per job and free for a new one**, the server's figure. The memory is half of the machine under 3 GiB. An 8 GiB PC's VM (3276 MB) gets the full 1.5 GiB, and a 16 GiB PC's VM (6553 MB, less the 1.5 GiB kept) commits three jobs where it committed two of 2 GiB, once `max_slots` allows them (Windows installs 1). A job that asks for more is refused, as before. A config that sets `max_job_memory` or `min_free_memory` keeps its value.
- **Small is under 7 GiB** (`safety::SMALL_MEMORY`), not 8. A 1.5 GiB job is 21% of 7 GiB, less than the 25% a 2 GiB job was of the 8 GiB that passed before. Two processors or fewer is still small. The memory readings still warn under 20% available and block under 10% (or 1 GiB) on a PC in use. The notice the owner agrees to names no figure, so `NOTICE_VERSION` stays and a consent given stays valid.
- **The figure says where it came from.** The doctor, `status`, `config show` (`effective.max_job_memory_default`) and the local page put `(default of the profile shared-pc)` or `(half of this machine's memory: it has less than 3.0 GiB)` beside a memory figure the config does not set. `status.json` carries `max_job_memory_default` and `min_free_memory_default` only when set, and an older one still reads.

Cost:
- **A job that needs 2 GiB on a shared PC now asks for it by config:** `max_job_memory` and `min_free_memory` of `2g`, on that machine. A task that names `memory` of `2g` gets a `400` from a PC left at the defaults.
- **A PC of 7 to 8 GiB with more than 2 processors starts jobs without its owner's yes.** That is the point. It is also a PC where a job is a fifth of the memory. The memory checks are what protect the person there now, not the consent.

## The monitor's pages: one source, modern browsers, nothing that blocks

Context: the monitor's page grew one feature at a time, and the web panel added three pages (sign-in, links, a client's view). Each page had its own dictionary of texts in its own script, its own `$`, `esc`, `fmt` and request code, and its own way to show an error. Questions were the browser's `confirm()` and `prompt()`: they stop the page, its refresh and its timers, they cannot say which button does what, and a browser may stop showing them after a few. The people who use these pages are IT technicians, not the public, on browsers they keep up to date.

Decision:
- **Browsers of 2024 on:** Chrome and Edge 123, Firefox 120, Safari 17.5. The CSS uses cascade layers, nesting, `light-dark()` and `color-mix()`; the scripts are ES modules with `<dialog>`. Nothing is built: the files under `src/monitor/` are what the browser gets, embedded in the binary.
- **One source for each thing.** The texts of every page are `src/monitor/ui/i18n.json` (`common` and one section per page), served as `/ui/i18n.js`. What the pages share (formats, a request that never throws, notices, the confirmation, the theme and language buttons) is `/ui/core.js`. Every page is made by one `monitor::shell`, the panel's too. A test reads the scripts and pages and fails on a text they name that is not in both languages, or on an English and a Portuguese string with a different number of `{}`. `lint-config.sh` parses every script as a module.
- **Nothing blocks.** A confirmation is a dialog of the page that names its action (**Cancel the job**, **Keep running**), starts on the safe button when the action cannot be undone, and leaves the refresh running. An answer is a notice in a corner: one that went well goes by itself, a warning or an error stays until closed. What the person must read in place stays in place (the sign-in's error, a link shown once).
- **The theme** follows the system, with a button that cycles system, light and dark, kept in the browser (`monitor.theme`, carried by the snapshot like the language). It is set before the page paints.
- **Only the common part was extracted.** `app.js` stays one file; splitting it by area is a later change, if it is needed.

Cost:
- **An older browser gets a broken page**, not a plainer one: no fallback styles, no transpiling. Safari before 17.5 lacks `light-dark()`.
- **The sign-in and a client's view load four files instead of two** (the stylesheet, the core, the texts, the theme). They are small and the gate lets them through without a session; none carries anything of a server.

## A client's link is bound to its server's machine, and wrong tries cannot fill the disk (issue #106)

Context: the end-to-end test of 0.2.57 (issue #106) found two holes before links go to different clients. A link named its server by name only, so a name reused for another machine (a new server, a restore from another PC, a name removed and added again) showed that machine's jobs to the old client, and let it cancel them. And every wrong try was a line of `web-access.jsonl`, including those already answered `429`: anyone without a login could write about 1.6 MB a second to the disk, and `/web` read the whole file.

Decision:
- **A link keeps the SHA-256 of its server's address and token** (`bound`). Every request of the client compares it with the server of that name now. Another address or token, or no server, and the link pauses: `409`, a page that says so, screens closed. Nothing resumes it but **Confirm** on `/web`, which binds it to the server as it is. A save, a removal and a restore's preview name the links they would pause, and the restore asks before. Links of 0.2.57 are bound at the first start to the server their name names then.
- **Not the URL alone:** the same address may be another machine after a reinstall, and the token is what the server itself trusts. **Not by suspending on every save:** a save that keeps the address and the token keeps the links.
- **The access log writes an address's `429`s at the 1st, 10th, 100th... of its window**, with the count (`link_blocked x100`), keeps its newest half past 32 MiB, and `/web` reads its last 256 KiB. Still no ban: `/web` sums wrong tries by address for the last 24 hours, and the owner decides.
- With it, smaller things the test asked for: the client's name is required (the title the client sees, instead of the owner's name for the server); the log tick says the log is whole; a restore from a later release says so; one button revokes every link of a server; the panel says at start whose `X-Forwarded-For` it believes; a server at the monitor's own address is refused.

Cost:
- **Rotating a server's token pauses its links** until a click per link. That is the point when the machine changed; when it did not, it is a click.
- **The SHA-256 of address and token is on the panel's disk.** The token is random and long, so the hash does not give it back; `web-shares.json` was already a secret file (mode 600).
- **A flood loses detail.** Between the 10th and the 100th blocked try of one address, the log has no line, only the count at the next power of ten. Past 32 MiB, the oldest days go before their 30.

## The web panel has a public analysis link, on by default, a new one every day

Context: production data is what tells a regression or a missing slot early, and the owner wants to give it to an AI without signing in to a server and running commands. The panel already reads every server and relay every few seconds.

Decision:
- **`GET /a/SECRET` answers a JSON for a diagnosis** (`src/analysis.rs`), made from what the panel already holds plus one `GET /v1/jobs?state=ended` per server (200 rows by default, at most 500), cached a minute. It carries counts, codes, times, sizes and versions; ended jobs as rows (columns named once) and summed by reason, with p50/p90/max of duration and memory peak, by image family; an `about` that says how to read it.
- **Pseudonyms, not names.** Servers, relays and images are the HMAC of their name under the link's key: stable across days, so two analyses compare, and meaningless without the key. An image keeps two pseudonyms, with and without its tag, so a new version of one robot shows as such.
- **Fields are chosen one by one**, never copied wholesale: a name, an address, a token, a job's id, `job_key`, `concurrency_key`, env, command, callback, log, an image's name, a client's label or a visitor's address never goes in, and the tests look for each.
- **Public for one day, on by default.** The secret is the HMAC-SHA256 of the date (UTC) under a 256-bit key in `web-analysis.json`; the day before's opens for the first hour, for a link pasted just before midnight. **Rotate now** (a new key) and **Turn off** are on `/web`. Every visit is in the access log, and wrong ones count with the wrong links and credentials.
- **Not behind the administrator's session**, because an AI cannot sign in; **not a fixed token**, because one that leaks once leaks forever.
- With it, smaller things: `version` in `/health` and `shutup_and_run_build_info` in `/metrics` (the analysis and the monitor need to know which release each server runs), the monitor marks a server whose release is not its own, `/web` counts the paused links, a paused link's opening is logged (`link_opened_paused`), `scripts/bump.sh`, the advisories checked daily.

Cost:
- **Whoever holds a day's link reads that day's counts.** They say how many servers and PCs there are, how busy, how jobs end and which releases run: nothing that names a client or reaches a machine. Rotate when in doubt.
- **The JSON leaves the owner's infrastructure** for wherever it is pasted. That is why it is counts and pseudonyms; a pseudonym can be matched to a name only with the key.
- **An opening costs one call per server** each minute at most: a flood of right links is the cache's, a flood of wrong ones the `429`'s.
- **Midnight is UTC**, not the owner's clock: in Brazil the link changes at 21:00, with the hour of grace after it.

## The monitor notices misuse from what it already reads, and says so; it does not act

Context: a Selenium Grid of the owner's was used to mine cryptocurrency with no alert: the machine kept answering. Issue #110 asks for early signs of a threat or of misuse, readable by an AI. The monitor already reads every server and relay every 15 seconds, and the web panel's analysis link already gives that to an AI.

Decision:
- **Rules over the monitor's own state** (`src/observe.rs`), not a new reading: CPU the jobs do not explain (the load's lowest in 10 minutes against the jobs' CPU in that time), a running job against the p90 of its image's last ended jobs (CPU, time, network), an image never seen, a disk's fall, a restart (the counters of `/metrics` start over), a version, a relay's flags, the web panel's access log. Each is a code with a hint, a severity and its evidence.
- **A baseline on disk, small and bounded:** `observe.json`, one line per hour per server for 7 days and the last 50 ended jobs per image family, so "usual" and "new" survive a restart. A server's first day is learning.
- **Advice only.** No finding cancels, drains, suspends or retries anything; the person decides. **Acknowledge** quiets a line until it ends, so a known service of the owner's on a host does not cry wolf every day.
- **No text from a host in it.** Evidence is numbers, versions and the relay's fixed flag names; image families are already the monitor's. An AI reading the analysis link reads nothing an attacker wrote.
- **The monitor only, for now.** It sees what the API says: that some CPU is not the jobs', not whose it is. Reading the host itself (processes, containers that are not jobs, ports) is a later change on the server, which the owner wants next.

Cost:
- **Load is not CPU.** A host waiting on its disk shows load too; the threshold (half the CPUs, at least 1, for 10 minutes) and Acknowledge keep that quiet, and a short peak says nothing.
- **A miner inside a new image is found as a new image**, not by its CPU: a family needs 5 ended jobs before its jobs are compared.
- **The baseline knows only what the monitor saw.** Hours it was off are missing; the ended jobs it learns from are the 20 it reads each time.
- **No webhook.** The monitor connects to nothing but its servers and relays; outside the page there is a browser notice and the daily analysis link. A push to n8n or a chat is a later decision (taken in 0.4.8, below).


## A job pushed to a server may come back by itself (repeat)

Context: the owner's filing tasks run on servers with spare slots: two containers waiting for work for system x, two for system y. With no work a container ends in about 40 seconds, and the outside orchestrator is slow to push the next one, or fails to; the slots meant for that steady work sit empty. The owner wants some slots kept in repetition at an interval, the night's longer, and the rest left to the orchestrator's pushes when there is demand. Copies of a definition and definitions kept on the server were weighed and set aside: a job that comes back is enough.

Decision:
- **`repeat` in a push, on a server only:** `after_secs`, and optionally `night_hours` with `night_after_secs`. The request, env included, is kept in a `repeats` row of the history, and when a run ends, for any reason, the same request starts again after that wait, plus up to 20% so repeats pushed together drift apart. A run whose container could not be created backs off as a managed container does.
- **Every run is an ordinary job:** the same admission, row, time limit, callback and cancel. The pass that starts what is due is the managed loop's, every 10 seconds and at each job's end.
- **A repeat that is due is owed the next slot.** While one waits, a push is refused `429`, so the orchestrator's demand cannot starve it; a run of a repeat does not wait behind the others. At most `max_slots` repeats, so what waits is never more than the machine.
- **`job_key` names the repeat**, so a push of the same key again answers with the repeat, and is free once it is stopped. `DELETE /v1/repeats/{id}` stops it and ends its run.
- **The monitor shows them, stops them, and reuses a request.** **Reuse** fills the push form from `pushed.json`, the bursts this monitor sent as written, so a running or ended job can be pushed again with its `{{kv.NAME}}` intact.

Cost:
- **The server keeps a request's env** for as long as the repeat lives, in the history (root, mode 600). A push alone never did. It goes only into the run's container.
- **The server starts jobs nobody pushed just then.** That is the scheduler this project did not have, kept to one rule: the same request, after a wait.
- **A server with repeats never stays idle** for the 30 minutes its cleanup waits for; `cleanup_hours` or `POST /v1/maintenance/cleanup` between runs does it.
- **A waiting repeat refuses pushes** for up to the 10 seconds the pass takes to start it. That is the priority the owner asked for; an orchestrator retries on `429`.
- **No copies, cron or start time.** Two slots in repetition are two pushes; a time of day is only a longer wait.

## A server looks at its own host; the monitor shows its secrets on demand (0.2.61, issue #110)

Context: issue #110 asked for early signs that a server is being misused or taken, readable by an AI. 0.2.59 did what the monitor could from the API: it says some CPU is not the jobs', not whose. The owner rents servers and is lent others, and wants to know none of them is contaminated: observing is enough, acting is not wanted. Separately, jobs failed on a Value that was not what the owner thought it had saved, and connecting n8n needs each server's token, which the monitor never showed again.

Decision:
- **The server reads its host, on demand, read only** (`src/diagnostics.rs`, `GET /v1/diagnostics`, `shutup-and-run diagnostics`): `/proc` (processes and their cgroup, `net/tcp*`, `meminfo`, `pressure/memory`, `vmstat`), Docker's container list (and an inspect of the containers that are not jobs), a few names under `/etc` and the home folders. Collected when asked, at most once a minute; no collector in the background, no history on the server.
- **Where a process runs** comes from its cgroup: a job's container, another container, or the host. That is what tells a miner from a job.
- **Names go out, short and plain.** A process's name is what found the Selenium miner; it is also text an attacker chooses. So a name passes `diagnostics::clean` (ASCII letters, digits, `._-:/@+`, 64 at most) and sits in `detail`, never in `evidence`; never a process's arguments or environment, a file's content or a log line. A file is said by its name and a hash of its content.
- **The baseline is the monitor's**, not the server's: what starts by itself and the OOM count are kept in `observe.json`. A host that is taken could rewrite its own baseline; the monitor's is elsewhere.
- **Advice only.** No finding kills, stops, closes a port or fixes anything. A sensitive port is "open beyond loopback", not "reachable from the internet": the server cannot see its firewall from inside, and says so (`reachable_from_outside: not checked`).
- **Servers only.** A client's PC (`shared-pc`) is someone else's machine; reading its processes is not ours to do.
- **Secrets, on its own page.** The monitor's Values and servers' tokens are shown and copied on `/secrets` when asked: Show asks once per visit and hides after a minute; the list gives each value's length and marks a space at an end or a line break without showing it; each shown is a log line by name. On the web panel it sits behind the administrator's session like every write.

Cost:
- **A taken host can lie.** Root on the host can hide a process from `/proc` or name it anything. This finds the careless and the common (an open Grid, a miner in plain sight, a new cron line), not a rootkit; an empty list is not proof.
- **Two seconds per collection** while the CPU is sampled, every 5 minutes per server from the monitor; the reads themselves are milliseconds.
- **Package updates change what starts by itself**: a new unit or cron file from `apt` is a `HOST_PERSISTENCE_CHANGED` to acknowledge.
- **Port to process needs root**; the service runs as root. Run as another user, ports show without their process (`coverage.listeners: partial`).
- **The web panel can now show tokens.** A session stolen from the administrator reads them all; it could already push jobs with them. Sessions stay 12 hours, cookies `__Host-`, `HttpOnly`, `SameSite=Strict`, and every request is in the access log.


## A client's link steps to its view through a page, and `upgrade` is the install line by name (0.2.62)

Context: in the owner's tests a client's link said "no longer valid" now and then, mostly on a phone, and worked after switching the phone's browser to its desktop mode. Reproduced with a Chromium phone: a link typed in the address bar opened the view; the same link tapped from another site's page (what WhatsApp, Telegram or an e-mail app does) did not. `/v/SECRET` set the cookie and answered `303` to `/view`; the cookie is `SameSite=Strict`, and a browser sends no such cookie on any step of a redirect that started on another site. The desktop mode reloads the page, a navigation of the browser's own, and then the cookie went. The owner also asked for an update by a name easy to remember, on servers where he downloads `install.sh` again.

Decision:
- **`/v/SECRET` answers a page of its own** that sets the cookie and goes to `/view` by a `meta refresh`: a navigation of the panel's own site, so the `Strict` cookie goes with it. The cookie stays `Strict`; `Lax` would also work, and would let the cookie go on every navigation from any site.
- **`/view` with no valid link says which case it is**: no cookie (open the link received, in this browser; how to leave an app's browser), a link that ran out (the day), a revoked or rotated one. An expired link at `/v/` is not counted as a wrong try.
- **What helps the owner see it worked**: `/web` shows each link's last opening and whether from a phone, in memory only; **Copy with a message for the client** puts two lines around the link.
- **Pages ask less**: none while hidden; the client's view says when the panel does not answer; the page's files answer `304` with an ETag; the monitor asks a server for its ended jobs only when `/metrics` counts another one (or after two minutes), and for diagnostics only from 0.2.61 on.
- **`shutup-and-run upgrade` runs `install.sh` from `main`** with `SHUTUP_AND_RUN_UPGRADE=1` and none of the caller's other settings but `NO_UFW`, `NO_JOURNALD` and `URL`. The script stays the one place with the rules of an update (the profile kept, `/health`, the rollback). It learns the newest release from GitHub's `releases/latest` redirect, with no API and no token, and does nothing when it is already there. A machine with only the relay or only internet sharing gets the binary and those services started again; before, the plain line would have installed a worker there.

Cost:
- **The link takes one more page**, an instant, with a link of its own for a browser that does not follow the refresh.
- **The last opening is lost at a restart** of the panel: it is a hint, not a record (the access log is the record).
- **The ended jobs can be up to two minutes late** when a job ends and another leaves the history at once (the count by reason does not change).
- **`upgrade` runs a script from `main`**, as the one-line install does; whoever can push to `main` can change what it does. It is the same trust as the install line, said by name.
- **`upgrade` on Windows and a phone only prints their line**: replacing the `.exe` that runs it, or Termux's binary, is the install line's job there.

## An idle repeat may give its turn to pushes; a repeat may be started now (0.2.63)

Context: the owner keeps every slot of a server with repeats, workers that look at a queue, find nothing and end in under a minute. While they cycle, the orchestrator's pushes are all refused: the slots are held by runs that do nothing, or owed to repeats due again. Nothing works and nothing new gets in. He also wanted to end a repeat's wait from the monitor, without waiting for its interval.

Decision:
- **`"yield": true` in `repeat`, per repeat, off by default.** The owner chooses which repeats give their turn; the others keep it whatever comes, so a few always watch their queues. Without it nothing changed.
- **It gives its turn only when two things are true**: its last run ended by itself in under 90 seconds (`repeat::IDLE_RUN_SECS`: it found nothing; a timeout, a cancel or a start failure is not idle), and a push was refused `no_slots` in the last 5 minutes (`repeat::DEMAND_SECS`, `Launcher::demand`). The demand is what the server sees of the orchestrator: it has no queue of pushes, so a refusal is the only sign of one, and 5 minutes covers an orchestrator that sends every 4. Then the repeat is not owed a slot (`yielding`) and the orchestrator's next try finds it free.
- **The push that takes it holds the repeat's turn** (`lent_to`); when that job ends, for any reason, the repeat is owed the next slot again, before any push, and runs once before it may give its turn again (`may_yield` cleared). Between two borrowed jobs its queue is looked at.
- **Nothing that runs is stopped.** An idle run in progress is not cut to make room; the turn given is the next one.
- **The demand is kept in memory.** A restart forgets it, and the repeats take their turns as before until the next refusal.
- **`POST /v1/repeats/{id}/run`** ends a repeat's wait, whatever it is, and makes it owed the next slot; it is the monitor's **Start now**, after a confirmation. A run that has not ended is `409` `REPEAT_RUNNING`: there is no second run of a repeat at once.
- **Fixed numbers, as the owner set them**: 90 seconds and 5 minutes, constants, no keys.

Cost:
- **A repeat that gives its turn can wait as long as the job that took it runs**, its timeout at most. That is the trade the owner asked for; marking only some repeats bounds it.
- **A slot given may stay empty** for up to 5 minutes when the orchestrator stops sending: the repeat was idle anyway.
- **"Idle" is a guess from the run's length.** A worker that does real work in under 90 seconds looks idle; one that waits 2 minutes for nothing does not. The number is the owner's, from his workers.
- **A server before 0.2.63 refuses `yield`** (`400`, unknown field): a monitor or orchestrator sending it must know the server's version.

## `shur`, a short name; and what issue #116 found (0.2.64)

Context: the owner wanted a name quicker to type than `shutup-and-run`. Issue #116, a test of 0.2.61 against a fake Docker, found three small bugs and a few rough edges.

Decision:
- **`shur` is a link to the binary, not a second program.** `sar` was the first idea and is sysstat's. The installers make it only where the name is free on the PATH (a file, another link, or another `shur` anywhere on the PATH are someone else's and left alone); `--uninstall` removes it only when it is that link. On Windows it is a one-line `shur.cmd` beside the `.exe`, in the folder the install puts on the PATH; `wsl uninstall --purge` removes the folder with it. Services, tasks, process names (`pgrep`, `Get-Process`) and every message keep `shutup-and-run`: the binary resolves its own path, never the name it was called by.
- **A Docker that does not answer is not an absent image.** Under `pull_policy` `never` an image Docker could not be asked about used to be `409` `IMAGE_NOT_PRESENT`, and a repeat went to backoff with a note telling to prepare the image. Now the launcher asks Docker once more when an image looks absent: no answer is `502` `unavailable`, a retry, and the repeat's note says Docker is unavailable. The warning about it is written once a minute at most.
- **The history is private from its first start, and a stopped repeat leaves no env behind.** `jobs.sqlite` is created mode 600 before SQLite opens it, the `-wal` and `-shm` files are set to 600 too, `secure_delete` zeroes what a delete frees, and `DELETE /v1/repeats/{id}` truncates the WAL, where the request's env was still in clear.
- **A busy process is told apart by its pid too**, so acknowledging one `python3` does not quiet another; and a sensitive port whose process the server could not see is a warning named "by port number only", not critical.
- **Not taken from the issue**: a retry of a pushed job (a repeat is the one request started again), a webhook from the monitor (a finding goes to the page, a browser notice and the analysis link only), a maintenance window (no scheduler; `POST /v1/drain` is the pause), and days on which a repeat may run (`night_hours` changes only the wait, as documented).

Cost:
- **Two names for one program** in a person's shell history. Docs and scripts keep the long one, which is always there; `shur` may not be.
- **`shur.cmd` is a batch file**: Ctrl+C in it asks "Terminate batch job?" after the program has stopped.
- **A Docker that does not answer costs one more call** on the path of a push that would have been refused anyway.
- **A WAL truncated at each stopped repeat** is a write the size of the WAL; stopping a repeat is rare.
- **The pid in a busy process's subject** makes a restarted process a new line, which a person acknowledges again.

## Signs of life: a public route on the web panel (0.2.65)

Context: the owner follows scripts on machines he does not run (a container elsewhere, a client's Windows VM, a scheduled task) and only needs to know whether each one ran, when, and whether it got anything. He asked for a route without a secret, held by limits, a page that says who went silent, a purge, and a way for n8n or an AI to read it.

Decision:
- **`/beat` on the web panel, no secret.** A script sends `script`, `machine` and, if it likes, `event`, `count` and `ok`, by `GET` with a query or by `POST` with JSON or a form; the panel keeps, per script and machine, the last sign of each event (8 kinds), the last 20 signs and its last run starts (`src/beats.rs`, `beats.json`, mode 600, written at most every 30 seconds). A secret per script would be one more thing to keep on a machine the owner does not control, for little: the signs name nothing secret and act on nothing.
- **What holds it is limits and shape, not trust.** 60 requests a minute per address, one sign every 10 seconds per script and machine, 20 new names an hour per address, 1000 lines, 2 KiB; names of letters, digits, spaces, `.`, `_` and `-`, a number, true or false, and no other field: no log line, message or free text, so nothing in it can carry a script's output or be read as an instruction by an AI. The access log has new names and an address's first refusal of a minute, never each sign.
- **The usual interval is learned, not configured.** The median gap between run starts (signs a minute or more apart), once there are three; late past 3 of them and a minute, silent past 10 and an hour, or a week while still learning. One setting less per script, and a script that runs at 08:00 and 17:00 still reads right after a few days.
- **It shows and tells, never acts.** `/beats` for the administrator, with each line's address; silent, late and failed lines in the Observation card (`OBSERVE_BEAT_*`, the names in `detail`, on the panel only) and the browser's notices. A line not heard for 45 days is forgotten.
- **For n8n or an AI, a link to read, not a webhook.** `/b/SECRET` (256 bits, off until turned on, rotated or turned off on `/beats`) answers every line by name, without addresses; the analysis link only counts them by state. The monitor still opens no connection but to its servers and relays: a webhook would be its first, with a retry policy to choose, and an n8n Schedule Trigger on the link does the same. (0.4.8 sends notices of the servers to one address, below; a sign of life still sends nothing.)

Cost:
- **Anyone who knows the panel's address can send signs under any name**, and fill the list up to its limit from many addresses. The addresses on the page tell them apart, **Remove** takes a line away, and the purge clears the rest; a sign is a report, not proof.
- **A late or silent alarm comes as late as the page reads it**: there is no push, and the browser notice needs the monitor's page open.
- **A script whose runs are irregular** (sometimes hourly, sometimes daily) may read late when it is not; the median keeps a few outliers from moving it.
- **The beats link names scripts and machines**, unlike the analysis link: who has it reads them. It is off by default, and every visit is logged.

## A link to watch one run (0.2.66)

Context: the owner runs `rpa-worker-selenium` jobs whose screen someone outside wants to follow, a client or a colleague, one run at a time. A client's link (`/v/`) is per server and lasts until rotated; he asked for a link made with the container, read-only, unique per run, that ends with it, which the script itself hands out.

Decision:
- **`{watch}` in a push from the web panel**, put in like `{i}` and `{run}`, after them and before the Values: for each copy the panel makes a secret (256 bits), keeps its SHA-256 with the server, the server's identity and the copy's `job_key` (`src/watch.rs`, `web-watch.json`, mode 600), and writes `https://PANEL/w/SECRET` into the request. The panel's address is the `Origin` of the push, which its gate checked. The page and the push's answer never show it; `pushed.json` keeps `{watch}` as written.
- **Found by `job_key`, not by id.** The env is written before the server takes the job and gives its id; the key is known, unique on a server, and in its list of running jobs. So `{watch}` needs a `job_key` and refuses `repeat`, whose runs list no key of their own. A copy the server did not start (a refusal, or `200` for a key that already ran) loses its link at once.
- **Only while the job is listed as running**, from the readings the monitor already takes: before, a page that tries again; after, `410`, and an open screen closes as a client's does when its right goes. A link never seen running within an hour, or 7 days old, ends too. An ended link is remembered a day so it says so instead of counting as wrong.
- **To watch only, through `crate::viewonly`**, with the screens' name, ticket and cookie of a client's link (`Who::Watch`); never control, a log or a cancel. Opening `/w/SECRET` is a page that goes on to `/w/SECRET/open`, so a chat app's preview opens no screen; at most 8 live tickets per link.
- **The panel's only.** The PC's monitor has no public name, and a push that does not go through the panel (n8n to the server) has no one to make the link. A way for n8n would be a credential for it on the panel: not until asked.

Cost:
- **The link is a secret in the container's env**: the script, its logs and whoever reads the env see it, and anyone with it watches the screen, a client's data included, until the run ends.
- **It opens up to one monitor reading late** (15 seconds) after the job starts and closes up to that late after it ends.
- **No link for n8n's pushes, nor for repeats**, until there is a reason to give n8n a credential on the panel.

## A job's name from `COMPUTERNAME`; the ended list up to 2000 for a CSV (0.2.67)

Context: a client's link showed a running job by its image and `job_key`, and many pushes (n8n's above all) send no key; the owner's robots already name themselves in `COMPUTERNAME`. The monitor's ended list stopped at 500, and the owner wanted more for a spreadsheet, not on the page.

Decision:
- **`label`, one variable of the env, read by the server.** At the push the server takes `COMPUTERNAME` of the request's env, keeps only letters, digits, spaces and `. _ - : # / ( ) @ +`, at most 64 characters (`launcher::job_label`), and writes it to the job's row. `GET /v1/jobs?state=running` and `state=ended` list it; the monitor shows it above the `job_key`, and a client's link shows it as the job's name, else the `job_key`. The server, not the panel, because the panel never sees the env of a push that did not go through it, and the name has to outlive a restart of the panel. Never for a managed container's run, whose env may hold its secrets. No other variable: the lists stay "never env".
- **Up to 2000 ended jobs, on demand only.** The server's `limit` goes from 500 to 2000 (the history is indexed by `ended_at`). The monitor asks for 2000 only when **CSV** is pressed, with the card's filters, and 500 of a server before 0.2.67, saying why; the page still shows 20, 100 or 500, so the polling costs what it did.
- **The ended card filters and sorts what it has**: a period, a reason, an image, a column's header, a key or an image clicked, and a line with the success rate, median, p90 and the highest memory peak. All in the page, from rows it already read.
- **A watch link's last opening and its screens open now**, on `/web`, in memory only: the count follows the WebSockets of its screens, so a tab closed is no longer counted, unlike the 12-hour screen session.

Cost:
- **`COMPUTERNAME` is a name others see**: the owner's monitor, and the client of a link to that server. A script that puts something private there shows it. Older servers send no `label`; their jobs show the `job_key` as before.
- **One CSV of 2000 is one request of perhaps a megabyte** through the relay when the server is reached that way.
- **What `/web` says of who watches is lost at the panel's restart**, like a client link's last opening.

## What comes next, on a client's link (0.2.68)

Context: a client who opens `/view` saw only what runs now. The owner's servers run most work as repeats, and the client's question was "when does the next one start?" and "why is mine not running?". The panel already reads the answers every 15 seconds: `/health` (slots, repeats waiting, a pause) and `GET /v1/repeats` (each repeat's state and next start).

Decision:
- **A card of the server's repeats on `/view`, and a summary line**, built field by field on the panel (`webpanel::client_upcoming`) from the readings it already takes: no new call to a server. Each repeat's `job_key`, its name (`label`: `COMPUTERNAME` of the env the server keeps, cleaned as a job's, added to `GET /v1/repeats`), image, state, place among those waiting (the server gives the next slot to the oldest), next start, interval, night interval and runs. The countdown runs in the browser on the panel's clock and is put right at each reading.
- **Nothing of how a run ended.** A client sees no ended job: not a repeat's `failures`, `last_exit_code` or `last_reason`, and `backoff` (its container could not be created) shows as `interval`. Not its id, `concurrency_key` or `note` (the server's free text).
- **A permission of the link, on by default** (`Can.upcoming`), so a link made before sees it and the owner can hide it from one client. The pause notice and the slots go with it.
- **A browser notice when a job starts or leaves the list**, asked for on the page, from the list the page already reads; it does not say how a job ended.
- **No time for a job pushed by n8n**: the server keeps no queue, so only repeats have a next start.

Cost:
- **A client sees how busy its server is** (slots in use and total, repeats waiting) and the names and images of every repeat on it, not only its own: a server shared by two clients shows each the other's repeats. Untick **see the next runs** for such a link.
- **Up to 15 seconds late**, like the rest of the page; "any moment now" covers the gap between a countdown's end and the reading that shows the run.

## A server updates itself when asked (0.2.68)

Context: the owner updated each server by logging in to it and running `sudo shutup-and-run upgrade`. He asked for the web panel to send a signal that makes the binary update itself.

Decision:
- **`POST /v1/upgrade` on the server, with its token, and a button on the monitor's server card**, which the web panel has too (the administrator's; never a client's link). No push from the panel to an agent and no channel of its own: the monitor already writes to a server with its token after a confirmation, and this is one more such write.
- **The request chooses nothing.** It runs the same `shutup-and-run upgrade` as at the machine: `install.sh` from `main` and the newest release, with its checks and its rollback. No version, URL, script or flag in the request, so the token cannot make a server run anything but the project's own release.
- **On an idle machine only**, checked in the slot lock (`409` `JOBS_RUNNING`, as the cleanup), and new jobs are held (`503` `draining`) until the service restarts, in memory: the restart ends the hold; an update that fails or hangs gives it back (at most 15 minutes) and `/health` says when it failed. Running containers would survive a restart, but a job starting at that moment would not, and a client's job is worth more than an update now.
- **In a systemd unit of its own** (`systemd-run --unit shutup-and-run-upgrade --wait`): `install.sh` restarts the service, which ends every process in its cgroup; the transient unit is outside it. Its output is in `journalctl -u shutup-and-run-upgrade`.
- **Never the firewall or the journal's limit**: `SHUTUP_AND_RUN_NO_UFW=1` and `SHUTUP_AND_RUN_NO_JOURNALD=1`, so an update asked from afar does not open the API's port to the world on a machine whose install was told not to.
- **Only a Linux server that `install.sh` made a systemd service of, run as root**; a Windows server, a PC or a hand-made service answers `409` `UPGRADE_UNAVAILABLE` and is updated at the machine.

Cost:
- **Whoever holds a server's token can restart it onto the newest release**, at a moment of their choosing, while it is idle. The token already lets them run any allowlisted image; this adds a restart, not a new program.
- **The update trusts GitHub and `main` as the install line does**; a bad release reaches every server updated from the monitor as it would from the machine, and the rollback covers only a service that does not answer.
- **A server before 0.2.68 has no route**: each is updated once at the machine.


## Beta, and what the client and the administrator may do from the panel (0.3.0)

Context: the owner's servers run the project in production, and he asked for a new way to number releases now that it leaves the alpha. He also asked for: taking control of a job from its log's window on the administrator's panel; today's runs of a repeat instead of a count that grows without end; a client who may start a repeat early from `/view`; `{watch}` kept out of a command line; an observation when servers run different versions of one image; a next step for each way a job ends; and acknowledging a server's findings at once.

Decision:
- **Beta from 0.3.0** ([RELEASES.md](RELEASES.md)): a patch (`0.3.x`) keeps the contract and the configs; a break is the next minor. The phase goes in the release's name on GitHub (`v0.3.0 (beta)`), never as a pre-release, because the installers and `upgrade` follow GitHub's latest release, which skips pre-releases. The version itself stays `X.Y.Z`: `bump.sh`, the images' tags and every comparison of versions read three numbers.
- **`runs_today` beside `runs`** in a repeat: the runs started since midnight on the server's clock (`repeat::local_midnight`, the clock of `night_hours`), counted from the job rows (`jobs.repeat`, with an index) at each listing. `runs` stays in the contract and keeps feeding the jitter; the pages show today's.
- **A client starts a repeat early only when its link has `advance`**, off by default and implying `upcoming`: `/view/api/advance` with a hash of the repeat's id (`ref`), never the id, for a repeat the last reading lists on the link's server and that is not running; the panel sends `POST /v1/repeats/{id}/run` and gives the client the status only. It is the second write a link has, after its cancel, and in the access log as `advance:REF`.
- **Take control in the log's window** of the administrator (the monitor and the panel), with the same confirmation and the same `/api/screen` as the job's row; not on `/view`, as the owner asked.
- **`{watch}` in `env` only**: a link in the command is in `ps` and `docker inspect` of the server for anyone on the host.
- **`OBSERVE_IMAGE_VERSIONS_DIFFER`** from what the monitor already reads: the full image of each family's newest job per server (`Family::image` in `observe.json`), said after 30 minutes on the servers in the minority. The images go in `detail`, so the analysis link keeps numbers only.
- **A next step per end reason** in the monitor's texts (the ended list's reason, the log's window) and one line of `about` in the analysis link, made from the reasons the server already gives.
- **Acknowledge a server's findings at once, but not a critical one**, which keeps its own confirmation.

Cost:
- **A client with `advance` can make its repeats jump the line** of its server's pushes, once per run: on a server shared by two clients, one can delay the other's pushes. The owner ticks it per link.
- **`runs_today` is a count over the history at each `GET /v1/repeats`**, one indexed query per repeat; a server whose clock is UTC turns its day at 21:00 in Brazil.
- **`{watch}` in a command, which passed before, is now refused** (`400` from the panel before sending): a script that read the link from its command line reads it from its env.

## A client's machine as a server, in a VM, with its connection (0.3.1)

Context: a new kind of client lends a machine to run its own tasks, and its home connection with it. The owner pushes and repeats on it from the monitor, gives the client a link of the web panel, and, when its VM has no free slot or is down, runs the same task on another server of his through that client's connection. He protects his scripts and their values his own way, and asked for a recipe that a person or an AI agent with SSH can follow in one go.

Decision:
- **A recipe, not a new mode** ([RECEITA-VM-CLIENTE.pt-BR.md](RECEITA-VM-CLIENTE.pt-BR.md)): a Multipass VM (one command on Windows, macOS and Linux) is a server reached through the relay (`reach`, nothing open on the machine), and the machine itself lends its connection (internet sharing, outside the VM wherever there is a binary for the host: Windows and Linux; inside it on macOS). Everything it uses already exists: **+ New server**, **+ New PC**, the client's link, **Env for containers**.
- **A server's line carries that server's own token** (`relay::server_token`, HMAC-SHA256 of a fixed text and its id under the operator's token): it joins as that id only. With the servers' token of 0.2.50, any id joins, so a machine that is not the owner's could take the id of one of his servers while it is away (a restart) and read the requests meant for it, that server's token in `Authorization` included. The relay still takes the servers' token, so the lines already installed keep working; the monitor makes only the new kind.
- **A server's pause does not hold its machine's connection**: internet sharing waits for a worker's `draining` when `status.json` names another profile than `server`. A worker's pause is the person at the PC; a server's is the operator's drain, usually remote, and nothing remote pauses internet sharing (AGENTS.md). Pausing the client's server to move its work elsewhere is when its connection is needed.

Cost:
- **The client's machine is not the owner's, and it runs the owner's work**: whoever administers it reads the images, scripts, env and that server's token. This is the one server of the project that is not assumed trusted; the token per id keeps it to its own server, and the owner chose to protect the rest outside the project.
- **A relay before 0.3.1 refuses the new lines** (`REACH_REFUSED`): the relay is updated before the monitor.
- **The recipe's Multipass and start-at-boot steps are not run by CI**; they were written from Multipass's own commands, and the agent's report says whether the VM came back after a restart.

## A repeat at set times: `repeat.cron` (0.3.1)

Context: some of the owner's jobs only need to run at night, or on some days of the week. A repeat with `after_secs` holds its slot for good (one per slot, owed the next one after each wait), so a job that runs once a night cost a slot all day. He asked for a cron expression on the repeat, a slot reserved at its time and free the rest of the day, so one server can carry many such jobs at different times, and shortcuts in the monitor for the usual ones. AGENTS.md said a repeat was not a schedule; the owner changed that.

Decision:
- **`cron` in place of `after_secs`, in the same `repeat`** (`src/cron.rs`, the five fields of cron with ranges, lists, steps, names and the `@` shorthands; no crate). It is still a repeat: the same row, `job_key`, list, **Start now**, stop, and admission through `Launcher::admit`. What changes is when it is due: made with no run (`201`, nothing checked against the slots), due at its next time, and after a run, the next time after that run's end.
- **The slot is reserved at its time, not before**: when due it is owed the next free slot like a repeat due again (`repeats_waiting`, pushes `429`). Between its times it counts nowhere, so schedules are not held to one per slot: `repeat::MAX_SCHEDULED` (200) only keeps a server's history small.
- **The server's clock**, as `night_hours`, with its offset on `/health` (`utc_offset_secs`) so the monitor can show the next starts on that clock before the push, read by the server's own parser (`POST /api/cron`): no second copy of the rule in the page.
- **No catching up**: the times a run went past are skipped (never two runs of one schedule at once). A time missed while the server was not running (before this process started) is made up within an hour and skipped after: a night's job should not run at noon because the server was off at night. A time that passed while it waited for a slot is never skipped: that wait is the reservation.
- **No jitter**: a schedule is asked to run at a time.
- `after_secs`, `night_*` and `yield` do not go with `cron`: the schedule says when, and giving its turn belongs to repeats that hold a slot.

Cost:
- **Many schedules at one time wait for each other**: ten at 23:00 on four slots run four, then the next as slots free, and pushes are refused until the last has started. Spread them over the minutes, or the servers.
- **A Linux server often runs on UTC**: `0 22 * * *` there is 19:00 in Brasília. The monitor shows the next starts on the server's clock, and SERVER.md says how to set its zone.
- **A server before 0.3.1 refuses `cron`** (`400`, unknown field); the monitor says so before the push.

## 0.3.2 — Verify delivery through an ordinary job; reconcile writes

The owner requested environment delivery diagnostics, resilient cancellation
and templates for humans and agents. A diagnostic is a normal allowlisted,
resource-limited Linux job with a fixed Python command, not host exec or an
endpoint that reveals container environment. It uses an ephemeral HMAC key;
only expected fingerprints remain in monitor memory for five minutes. This
requires a compatible prepared image, consumes a slot, and trusts that image.
No value or stable key fingerprint goes to a result or analysis link.

A proxy error cannot say whether a write happened. The browser displays a
bounded transport error and independently reads repeat/running-job state;
it never automatically resends DELETE. An explicit repeat DELETE can recover
its latest run from existing history after its definition was removed. No
second database or retry queue is added. Worker error bodies stay compatible,
especially the empty banned 403. Correlation uses headers, with structured
metadata on panel errors only.

Image identity is the actual container's Docker configuration digest, rather
than the current target of a mutable tag; NULL explicitly means unmeasured.
One nullable history column preserves old rows and keeps the measurement
useful after the container is removed. Callbacks and public views stay narrow.

## Environment-only edits of repeats (0.3.3)

The owner needs to rotate credentials without deleting interval or cron tasks.
Store the existing launch request with two additive SQLite columns: an edit
revision (legacy rows start at zero) and the last edit ID. A scheduler lock plus
an atomic revision comparison changes only that request and those columns.
Scheduler bookkeeping does not advance the edit revision; running containers
are immutable. Names-only metadata plus explicit set/remove operations avoids
loading old secrets into the browser or confusing an untouched blank with an
empty replacement. The cost is an explicit reload after competing edits and no
full secret-value editor. Last-edit identity permits read-only reconciliation
of a lost reply without blindly resubmitting a mutation. Request reuse still
uses the original pushed request and warns if the recurring environment changed.

Read worker state in bounded groups of four with a per-worker time budget,
applying results as they finish. The scope is roughly twenty connected machines;
there is no shared queue or external coordination. Cached readings older than
45 seconds are visibly stale, with separate last-check and last-success times.

## Automation management (0.3.3)

Use one SQLite configuration revision across agenda, labels, pause and
environment edits to avoid overwriting concurrent changes. Durable pauses
gate admission, manual starts and slot lending. Keep cron and interval limits
separate by editing within each type. Use the existing indexed job history
for statistics and fetch recent executions only on demand. The monitor
summarizes cached results and stores layout preferences only in the browser.
A portable JSON definition deliberately omits environment values, command
arguments and callback URLs. The cost is manual configuration before sending
a copy. No automatic retries or cross-machine scheduling are introduced.

### 0.3.5 — Independent reading ages

A failed optional endpoint can coexist with usable capacity. Keep the last
good sample in memory, mark it stale and exclude stale repeats from alerts
and client actions. A compact analysis uses the same anonymized projections
and a second single-entry cache. This costs one small response in memory
and prevents compact readers from evicting the full report and triggering
extra worker requests.


## 0.3.6 — Maintenance on shared Docker hosts

Server cleanup supersedes the older daemon-wide prune policy. Removing a job
with Docker's volume flag handles its own ephemeral data. A global prune
cannot establish ownership. Keep ambiguous resources and show the operator
when recovery is needed. A bounded SQLite checkpoint reuses the worker's
sampling loop and keeps weekly advice independent of the monitor's uptime.
No admission, retry or automatic resizing policy is added.

## 0.3.7 — The fleet's work on one screen

With about twenty servers the monitor's home page answered "which server?"
before "what is running, what failed, what needs me?". With no server chosen,
it now lists the running jobs of every server that answers, each row's Log,
screen and Cancel aimed at that server with the usual confirmation, and the
failures of the last hour grouped by job and ending. A job that Observation
marks (`OBSERVE_JOB_*`) is shown as above usual and listed first. Cards show
the work (names, the longest run, the next start, failures) instead of load,
RAM and disk, which appear only near their minimum. Every summary figure is a
filter or a way to its list. "Needs attention" sits beside the servers, one
line per server and cause. Pushing starts from the chosen server, not from
each of twenty cards, and a phone starts with one line per server. Nothing is
read or written that the page did not already read or write: the lists are
made from `/api/state`. The cost is a longer page when no server is chosen,
and a page that leaves out a server without a current reading, which it says.

## 0.3.8 — What the fleet page counts, said plainly

A review of 0.3.7 with twenty servers (issue #137) found the counts loose. The
failures of the last hour came from the last 20 ended jobs of each server, so
a busy server's hour was undercounted without a word: the monitor now reads
the last 100 (the server gives up to 2000) and, when all of them ended within
the hour, shows the count as "≥ N". It does not page back through the
history for an exact number: one more read per busy server every two
minutes for a figure that only has to say "many". "Above usual" marked every
Observation finding about a job, notices too, and most rows went to the top:
only a warning or a critical marks now. Two figures shared the name "Needs
attention" (servers and lines); they are "Servers needing attention" and
"Attention items". On a phone the failures come before the jobs, which show
the first eight (marked, then longest) and the rest on asking, and every
control is at least 32 px tall. The server's card in a server's details is
twice as wide on a computer, for its address and five buttons. The warning
colour of the light theme is a shade darker, for a contrast above 4.5:1 on
the page's background.

## 0.3.8 — Fix a repeat in place, at its next run or now

Operators changed a running repeat by stopping it, finding its run among the
ended jobs, **Reuse**, and pushing again: four steps that lose the repeat's id,
history and statistics and invite a push to the wrong server. The environment
could already be edited in place (0.3.3), at the next run only, from inside
another dialog. `PATCH /v1/repeats/{id}` now also takes the other fields of the
kept request (image, command, limits, sizes, callback, concurrency key), checked
as a push is before anything is kept, and `apply`: `next` as before, or `now`,
which stops the run going on and owes the repeat the next slot, as **Start
now** does. The repeat's row in the monitor has **Fix**, one dialog for the
request and the environment, whose confirmation lists what changes by name
(the shown fields with their old and new value; the command, the callback and
the environment by operation only). The stopped run ends `launcher_kill`, which
the repeat's stats already do not count as a failure, and its callback says so.
`job_key` and the schedule stay out: the first names the repeat, the second has
its own route (`/manage`). The editor shows the image, limits and sizes, which
were never secret, and of the command and callback only whether they are
there. A replay of the last edit answers `unchanged` and stops nothing again: a
lost answer is read back, never resent, as before. The cost: "now" is a stop
the operator asked for, not a graceful hand-over; a job that must not be cut
waits for `next`.

## 0.3.9 — A lighter page for many servers, and a client's view without the image

**Take control** sat inside the job's details, under its image, and on a phone
the job's **Log** was hidden with them: to watch a robot one had to open a
summary first, or could not at all. Both are now on the job's row, beside
**Cancel**, and **Take control** shows only once the job runs (not while it
starts or its image downloads, when there is no screen yet), on the server's
card, the fleet's list and the client's view alike. The server's jobs follow
the fleet's order: the marked first, then the longest running.

A client's link no longer receives the image of a job or a repeat
(`client_job`, `client_upcoming`): the client watches its robots by name, the
image is the operator's detail. The job's short id leaves the table too, kept
as the name's tip; the actions go last; **Log** scrolls to the log.

For many servers: the search finds a server by a job it runs (its label or
`job_key`), `/` goes to it and Esc clears it; the filter is kept between visits
(the search is not: a stale search would hide servers without saying so), and
says "5 of 20" while it narrows; a server card says "outdated" when its
version is older than the monitor's; the server's card in Machine details drops
Edit and Pause, already at the top. Confirmations name a job, not its 64
characters, and the server as the page shows it. A repeat's next start shows
on a phone, and a disabled **Start now** says why.

The cost: a client who told robots apart by their image now needs a label or a
`job_key`; and "outdated" compares with the monitor's own release, so
a monitor older than its servers says nothing.

## 0.3.10 — An AI agent reads the panel over MCP, with a key of its own

The routes written for agents in 0.3.8 answer on the owner's PC only: on the web
panel they need the administrator's session, which also opens Secrets, pushes
and cancels, and no agent should hold it. The analysis link is safe to give away
and so has no names and no log: an AI reads that `f-3a9` failed twelve times and
cannot say which robot, or why. The owner approved a second kind of credential
for this, and real names.

- **MCP inside the panel, not a chat.** A chat in the page would need an AI
  provider's key in the panel, a bill, and the first connection of the monitor
  to something that is not a server or relay of the owner's. With MCP the agent
  the owner already uses comes to the panel.
- **By hand, no crate.** The 2026-07-28 revision has no session and no stream:
  one POST, one JSON. Clients that still open with `initialize` are answered
  too, from the same route; the cost is two eras in one function until the
  older clients are gone.
- **Read only.** A log is text someone else wrote and may try to steer the
  agent. With nothing to act with here, the worst is a wrong answer. A tool
  that cancels or starts is a later decision, with a tick of its own.
- **Logs are a tick per key, off.** A job may print a password. To a key
  without it `job_log` does not exist, rather than being refused.
- **A finding's `detail` stays on the page**: it has names from a host's
  processes and files, and from `/beat`, which anyone may write to.
- **Answers as text, not also as `structuredContent`**: some clients give the
  model both, and it would pay twice for the same rows. Lists stop at 40 rows
  and say how many were left out.
- **The access log has a call once in five minutes**, not every call: an agent
  that asks all day would push the sign-ins out of a file that keeps its newest
  half.

The cost: whoever holds a key reads the fleet by name until it is revoked, and
names reach the AI's provider; a `job_key` with a person's tax id goes with
them. The page says so where the key is made.

## 0.3.11 — A repeat's environment is shown to who fixes it

Since 0.3.3 the editor of a repeat had only the names of its variables: old
secrets stayed out of the browser, and the owner could replace a value but not
see which one was wrong. In use, that hid the very mistake the editor was opened
to find, and most values there are `{{kv.NAME}}`, whose name is no secret. The owner
asked for the values to show.

- **Only when asked.** The server gives them with `?values=true`. Without it the
  route answers names as before, so a tool that logs that answer today does not
  start to log secrets with an update.
- **A stored value stays off the page.** The server keeps the value put in at
  send time, not the reference. The monitor compares each one with its store and
  puts `{{kv.NAME}}` back, inside a longer text too. This also tells the case that
  matters: a value changed in **Values** since no longer matches, and shows. Below 6
  characters (8 inside a text) a match is chance and is left alone, unless the
  variable has the stored value's name.
- **Not the command and the callback.** They keep Replace and Remove; nobody
  asked, and a callback often has a key in its address.
- **Short runs out of the ended list, not out of the counts.** A run under 60
  seconds found nothing to do or never started. The list says how many it hides
  and how many of them failed; the summary and the fleet's failures count them.

The cost: a value typed in a push as it is shows on the page to whoever has the
administrator's session or this PC, as **Secrets** already does for the store, and
the server's token now reads what its holder once sent.

## CI in parallel, once a commit, and a release that builds while it waits (December 2026)

On 0.3.11 a commit's CI took 19 to 22 minutes and ran twice, for the push and
for the pull request; a replaced commit's runs went on to their end; and the
release took 30 more, 22 of them waiting for `main`'s CI before it built
anything. The time was in two chains: `accept`, eleven tests one after the
other, and `windows` or `musl` followed by `windows-update`.

- **Once a commit.** A pull request's run is on its merge with `main`, which is
  what will be there. A new commit cancels the run of the one before, in a pull
  request only.
- **Build once, test side by side.** The `build-*` jobs upload the binary and the
  tests take it. No test was dropped or shortened. More machines, less compiling.
- **The longest jobs split again (0.3.15).** On 0.3.14 a commit took 17 minutes:
  `build-windows`, then `windows`, whose Windows server install was 5 of its 8.
  That install is now `windows-server`, and the browser tests `accept-browser`,
  each beside the job it was in. The same steps, moved whole.
- **The gate of a release is before `publish`, not before the build** (it was
  before the build since 0.2.47). What must never happen is publishing what did
  not pass; a build nobody can download costs only its minutes.
  `scripts/lint-config.sh` fails when `publish` does not need the gate.
- **No cache of compiled dependencies.** It would be one more thing that can make
  a green run mean less, and a release must not use it. To weigh again if
  compiling is what is left.

The cost: a branch without a pull request has no CI until someone runs the
workflow by hand, and so does one that conflicts with `main`; a red CI on `main`
wastes the release's builds; and `ci.yml` is longer.

## A Windows server's desktop, through VNC on its own loopback (0.3.12)

The owner has Windows VMs whose robots open visible browsers, and entered each
with AnyDesk or TeamViewer to pass a login or see why one stopped. AGENTS.md
said a Windows server had no screen. The owner asked for that rule to change.

- **The machine's desktop, not a job's.** On Windows the jobs share one desktop,
  so a "job's screen" would be the same picture under a false name. It is a
  button on the server, and the administrator's only: a client's link that could
  open it would open the machine.
- **TightVNC, not a screen capture of ours.** The lock screen, the sign-in and an
  administrator's prompt are on desktops that only a service may read. TightVNC
  does that and can be held to loopback. It is GPL: the install downloads it from
  its own site, by SHA-256, and the project ships none of it.
- **The server signs in to VNC.** VNC's password is eight characters under DES.
  It guards one thing, another user of the same machine reaching port 5900. The
  bridge gives it there and greets the browser with no password, behind the API
  token, the relay's TLS and the panel's session. `des` is a dependency for that.
- **noVNC and the page are the panel's.** 54 files unchanged (MPL 2.0) in the
  binary, about 580 KB. Serving them from each server would put a page of the
  Windows machine in the administrator's browser, and tie its look to its version.
- **Turned on at the machine only** (`OnPage::No`, no API). The token already
  runs scripts there, but looking at a person's desktop is another thing to agree
  to.
- **The web panel only.** The PC's monitor would need the same page on its own
  screen listener. Nobody asked; it can come later.

The cost: a second program on the VM, with its own updates to follow. Its
password is on the installer's command line for seconds. A session open by RDP
is not the console, so VNC shows the sign-in screen then. Before a logon there is
no server, so no desktop: the hypervisor's console stays the way in.

## A desktop is ready when it has a screen (0.3.13)

Issue #146: tested on a real Windows 11, `GET /v1/desktop` said `ready` in a
session of Remote Desktop, where TightVNC took the password and then sent no
screen, and the browser waited on nothing.

- **The check goes up to `ServerInit`.** The server sends `ClientInit` itself,
  sharing, and replays what comes back to the browser. A screen that will not
  come fails before the browser is told yes, as `DESKTOP_NO_SESSION`.
- **A session of Remote Desktop is shown.** TightVNC has it off because it may
  show somebody else's session instead of the console. On these VMs the one who
  is in by RDP is the same owner, and the console then shows a sign-in screen.
- **`/health` has the last answer, not a new one at each reading.** TightVNC locks
  an address out for up to an hour after wrong passwords, and here every address
  is 127.0.0.1. A right password clears its count (read in its source), so only
  a refused one stops the asking. It is asked again once a minute, ready or not
  (0.3.14; five minutes when ready hid a session that had ended, issue #151).
- **The page lists what is open, and closes it.** By a number that is not the
  screen's id, for the administrator only. No limit of screens open at once: they
  are all the administrator's.
- **No link for an agent.** An agent's key reads text about the servers. A
  picture of the whole machine is another thing to give, and nobody needs it yet.

The cost: opening a screen may take up to 9 seconds to say no. After the RDP
window closes, TightVNC stays on that session until the screen is opened again.

## Less to send, and what a Windows server's card says (0.3.13)

The panel sent the whole fleet's state every 5 seconds, 137 KB with 20 servers,
although each server is read every 15. Three things on a Windows server's card
or terminal answered only that they do not work there.

- **The state has a tag.** The page sends back the one it holds (`since`) and
  gets `same` and the time when nothing else changed. It is a hash of the answer
  without `now`, not a version number: nothing has to remember to raise it.
- **gzip in the binary (`flate2`), for our files and the state only.** Asking
  every owner to set it up in a reverse proxy leaves the PC's monitor and most
  panels without it. An answer that can hold a secret is not compressed, so its
  size says nothing about it; nor is a screen, which is compressed already.
- **`--apply` on a Windows server waits for no script.** A restart there ends the
  scripts (their Job Objects are the server's), so with one running the key is
  saved and the restart is refused. Ending a robot halfway to change a number is
  not what the person asked for. `install.ps1` still ends them, as an update does.
- **Update on a Windows server gives the line to run there.** The rule that only
  a Linux server updates itself when asked stays.
- **`AGENTS.md` is an index and the rules of every area.** It was 64 KB, read
  whole by each agent at each session. The rules of one area moved, word for
  word, to `docs/agents/`. The cost: an agent that does not open the file of the
  area it changes misses its rules, so the table is the first thing it reads.
- **CI's relay test was slow because certbot sleeps up to 8 minutes** before a
  renewal without a terminal. The test turns that sleep off, and only the test.

The cost: one dependency, and `/health` has one more field (`machine.os`).

## A short README, everyday commands and a runbook per use case

The README had 11,000 words in each language. It was the first page and the whole
reference at once, each release added a sentence to the same paragraph, and the
operator could not find the command of the day in it.

- **The README leads, it does not explain.** What the project is for, a table from
  "I want to" to a page, four installs, eight commands, the essentials of
  security. The reference moved to `docs/CLIENT-PC.md`, `CONFIGURATION.md`,
  `MONITOR.md` and `API.md`, nearly word for word.
- **`docs/COMMANDS.md` is by machine**, because the first question of a person with
  a problem is where they are, not which feature it is.
- **A runbook is one case:** when, the steps, how to check, what to do when it
  fails. It repeats commands on purpose, so nobody follows five links to update a
  server.
- **The runbooks are in Portuguese only.** They are the operator's, who reads
  Portuguese; the English pages they come from exist. Two copies of steps that
  name buttons would drift.
- **`lint-config.sh` checks every link and heading.** The move changed dozens of
  them, and it found some that were already broken.

The cost: links from elsewhere to a section of the old README land at its top, and
a step that changes in the page now changes in its runbook too.

## A Windows server's cleanup deletes old temporary files

A VM that runs browsers gains 5 to 10 GB of temporary files a week, and **Clean
now** removed only what was the worker's own.

- **The folders are in the code, not in a setting.** A path in a request or a key
  would be a remote delete of any folder. The four are the logged-on user's, where
  programs already accept that files vanish.
- **Whole or not at all.** Deleting what can be deleted, file by file, would take
  the data files of a packed Python program that has run for days, since only its
  libraries are held open. So a folder with anything newer inside stays, and an
  old one is renamed first: Windows refuses that while something in it is open.
- **Three days, by the newest of the changed and created dates.** A file unpacked
  today keeps the date of its package.
- **After the answer.** The monitor waits 10 seconds for a server, and a slot held
  for minutes would refuse robots. Nothing it deletes belongs to a job that starts
  now.
- **In the weekly cleanup too**, which the owner approved with the button.

The cost: a folder one program touches every day keeps its old files, and what
needs an administrator (`C:\Windows\Temp`) stays.

## A Windows server updates itself when asked (0.3.14)

Entering each VM to paste a line was most of the work of a release. The decision
of 0.2.68 left Windows out; the owner asked for it.

- **The same request, the same rules:** `POST /v1/upgrade` with the token, on an
  empty server, choosing nothing. It runs `install.ps1` from `main`, the update of
  the machine's own line, with its checksum and its rollback.
- **In a scheduled task with no trigger.** `install.ps1` ends every process of the
  `.exe`, the server first, and its task's children with it. A task of its own
  stands where the systemd unit does on Linux. It needs no administrator.
- **The user's `SHUTUP_AND_RUN_*` are cleared**, so an update never changes what
  the machine is, nor asks for an administrator to repair a desktop.
- **A failure is told by the release that came back.** The task leaves its exit
  code in a file; a server that starts while an update has not ended reads it, and
  `/health` has `upgrade_failed_at`.

The cost: a server before 0.3.14 is updated once by hand. If neither release
starts, somebody enters by the hypervisor, as with the line.

## Old documents go to `docs/history/`, whole (0.3.15)

The first handoff, the security review of November 2026 and the plan for Windows
and macOS were listed beside the living pages, and said things no longer true.
They hold reasons nobody wrote elsewhere, so they moved with a line on top that
says so, instead of being cut or deleted. Nobody updates them. The list of what
to test on a real Windows is now by kind of machine, the server first; no item
was dropped, since none was reported as passed.

## What an update says, and who hears of a release (0.3.15)

- **Why an update failed reaches the panel.** The card named a log on the server,
  so somebody had to enter it, which the remote update was meant to avoid. The
  last three lines of the install script go in `/health`, at most 300 characters,
  without lines that speak of a token and without the person's name in a path.
  The agent over MCP gets them too: they are the project's own script's words,
  not a host's or a job's. A Linux server that comes back after a rollback now
  says so as well; before, the process that knew had been restarted.
- **The monitor asks github.com once a day** which release is the newest. It is
  the first request to anything but the servers and relays listed. It holds
  nothing of the machine, and an environment variable turns it off. Without it
  a fleet all on one old release looked up to date.
- **An update asked on a monitor is no finding there.** Asked on another monitor,
  or by who holds the token, it is still said: that is the case the finding
  exists for.

## Updating many servers is the monitor's wait, not the server's (0.3.15)

- **The monitor holds the list**, not the page and not each server. A page is
  closed in the hours a job may take. A server that updates itself when it
  empties would need a new contract, and nobody would stop the others when a
  release is bad. One at a time, and the first failure ends it.
- **The update is asked before the pause.** An idle server updates at once with no
  pause, and one that cannot update itself says so before its work is held.
- **A pause made here is undone here**, on every way out: done, failed, stopped,
  the monitor restarted. What it costs: a monitor on a PC that is turned off in
  the middle leaves that one server paused until the PC is back. The person's own
  **Resume** always wins.
- **Six hours** is the default `max_timeout_secs` of a job. A server whose jobs
  may run longer is given back without the update, rather than held for days.

## What a stress test of the Windows server changed (0.3.16)

A script that pushes hundreds of jobs, floods the log, sends hostile arguments
and kills the server found four things.

- **An ended job is no longer starting.** Each start held one of the five
  `max_starting` turns for 20 seconds even when the job was over in one: 4 slots
  of one-second scripts ran 25 a minute, and 930 without the limit. The turn is
  now given back when the job ends. A browser that stays open still counts for
  its 20 seconds, which is what the limit is for.
- **A batch file's arguments are quoted for `cmd`.** They were passed to `cmd.exe
  /c` quoted as for any program, and a `&` in one began a command: a job could
  run what is not on the allowlist. The standard library knows the rules of
  `cmd`, so it runs the file. The cost: an argument with a space or a symbol
  arrives in quotes, and a script that compared `%1` must use `%~1`.
- **The output of a script is 1 MiB of memory, not a file.** The file had no
  limit, so a loop filled the disk, and a crash left it behind. Only its end was
  ever kept.
- **Python prints at once and in UTF-8.** Into a pipe it held its lines until it
  ended, so the live log was empty, and wrote accents in the Windows code page.
  `PYTHONUTF8` was not used: it would also change how the script reads its files.

## A Windows server runs scripts of a folder of its own (0.3.16)

**Context.** The owner's VMs already have their scripts, updated by hand, and running
one from afar meant a remote desktop to each VM. A Windows server ran only what it
fetched from an address on its allowlist, by rule.

**Decision.** `local_scripts` names one folder, at the machine, and a job names a
script in it as `local:FOLDER/NAME.EXT`. It is the same job as any other: same
admission, Job Object, log, history and schedule. The monitor lists the folder and
sends one job per server ticked. A terminal in the page was refused: it would run
anything, leave no history and bypass every limit.

**What it costs.** With the key set, the server's token can start anything in that
folder, not only what an address on the allowlist publishes, so whoever can write
to the folder decides what runs. That is why it is off, set only at the machine,
and one folder. The job's history keeps the script's name, not its content: two
runs of one name may be two versions.

**A download never invents trust** (until 0.4.1, below). A script got into the
folder only from an address the machine already accepted, so the token could not
plant content of its own. Sending the file itself from the page was refused for that reason. One version is
kept, not a history: the owner's repository of scripts is the history.

## A script is downloaded to the folder from any address (0.4.1)

**Context.** Each new address had to be added to each VM's allowlist, at the VM, before
the monitor could download a script from it: the visit the download was made to spare.

**Decision.** The owner lifted the rule for `POST /v1/scripts/fetch` alone. The monitor
asks for a confirmation naming the address and the servers, and warns when it is
`http://`. The allowlist still holds for a job's `image`, which a program sends.

**What it costs.** On a server with `local_scripts` set, whoever holds the token can now
put any script there and run it. The server cannot tell the monitor from another holder,
so a token of such a server is as good as a seat at the machine. The key stays off by
default and is set at the machine only.

## Main does not test again what the pull request tested (0.4.1)

**Context.** A merge ran the whole of `ci.yml` a second time on files that had just
passed it, and the release waited about eight minutes more for it.

**Decision.** The first job of `ci.yml` on `main` asks GitHub whether the pull request's
last commit has the same tree, already held the commit `main` was on, and passed. Only
then are the other jobs skipped, and the run ends in success, which `wait-ci.sh` reads
as before. Anything else, an answer that does not come included, runs everything.

**What it costs.** A test that fails one time in many has one chance to show it, not two.

## Files out of a Windows server, and its restart, only where the machine says so (0.4.1)

**Context.** What still took a remote desktop to a VM was fetching a report a script
wrote, and restarting Windows for its updates.

**Decision.** Two keys, both set at the machine only and off by default. `local_outputs`
names one folder whose files the token may read, never write. `remote_restart` lets the
token restart the machine, only when it is empty and only when Windows signs in by
itself after. The monitor drives the restart with the list it already had for updates.

**What it costs.** With the first, a token reads files that may hold a client's data, so
the folder must hold nothing else. With the second, a token can close whatever a person
left open on that machine. A shutdown was left out: nothing here could turn it on again.

## A client is a name, not a server (0.4.3)

**Context.** A client's link showed one server whole, so a client needed a server of
their own. The owner's jobs already start with the client's name (`Acme_...`), and
several clients share servers.

**Decision.** A link may be by name: the start of the `job_key`, exactly as written, or a
repeat's `metadata.client`. The panel filters, with what the servers already list, so no
server needs an update. One module decides and every action asks it. The preview shows,
before the link exists, what it would show, what almost matches and what meets another
client's. The visible name (`COMPUTERNAME`) was left out of the rule: it is free text for
people, and two robots may share it.

**What it costs.** What keeps two clients apart is a naming habit. A job pushed with the
wrong start is seen by the wrong client, and nothing here can know. The match counts
capitals, so a slip hides a job from its client rather than showing it to another. A link
by name is not bound to a machine, so it does not pause when a server's address or token
changes: the names decide there too.

## An agent acts on what a person already wrote (0.4.3)

**Context.** Since 0.3.10 an AI agent reads the panel and answers, and the person then
clicks. The owner asked for the click too: start a repeat early, run something again, get
the link to a robot's screen, for their own agent and for each client's.

**Decision.** Four actions, each a tick on the key and off by default. The agent names a
job, a repeat or a saved request; it never writes one. So a log line that fools it can at
most repeat what a person already sent, start a repeat before its time or stop a job, 30
times an hour, all in the access log, and cannot make a server run something new. Running
again always makes a new job (the time goes at the end of the `job_key`): with the old key
the server would answer with the job that ran, and the person would be told it ran again.
A client's key has no permissions of its own; it reads its link's at each call, so there
is one place to change and one to revoke.

**What it costs.** A second run may file the same document twice, and nothing here can
know: the tool tells the agent, and the tick asks first. A job pushed by n8n cannot run
again from here, since its env is kept nowhere. Whether the person confirms each action is
the choice of the client they talk to; the tools say honestly which of them change
something.

## An app signs in with an agent's key (0.4.3)

**Context.** ChatGPT connects to an MCP server by OAuth and takes no key typed by hand;
other agents do the same. The panel has one administrator and no accounts, on purpose.

**Decision.** The panel is its own authorization server, and what a person proves on its
page is that they hold an agent's key. So the owner and each client connect the same way,
with no sign-in of the administrator on a client's screen, and there is one list of
permissions and one place to end them. The app's tokens stand for the key and die with it.
Registration is open, as the protocol needs, so it stores nothing: the `client_id` is what
the app said, signed. An app known by its document makes the panel fetch an address a
stranger chose; the fetch goes only to the Internet and is small and rare.

**What it costs.** The person pastes a long key once per app. An app that registers itself
gives itself a name, and the page says nobody checked it; what protects is the address
shown and the question whether you started this. Apps of one key end together.

## A limit by address counts an IPv6 network as one

**Context.** Attacking 0.4.3 on a local panel found two limits that did not hold. Ten wrong
tries made an IPv4 address wait, but a machine with IPv6 has a whole `/64` and never waited:
200 wrong keys from one network all got `401`, and the list of addresses grew with them. And
20 made-up app documents asked for by a stranger refused the sign-in of every other app for
a minute.

**Decision.** Tries are counted by IPv4 address or by IPv6 `/64`, in the sign-in, the links,
the keys and the signs of life. The lists hold 10,000 addresses; a full one drops what is
over, and starts again when that is not enough. An app's document has a quota by address
under the one in all. The wait still never holds a right secret (issue #100), so one
counter for the sign-in and the agents is enough: nobody is locked out by another's wrong key.

**What it costs.** Neighbors in one `/64` share a wait, for wrong tries only. A flood from
over 5,000 networks in 15 minutes makes the panel forget the counts; each try is still a
guess at 256 random bits. Someone with 8 networks can still use up the documents of a minute.

## A screenshot is a link seen once, not a picture for the AI (0.4.5)

**Context.** A robot stops because a window opened, and the owner is on the phone. They
asked to tell their agent "send me a print" and see it, for a container on Linux and for a
Windows VM: short-lived, simple, on by default.

**Decision.** The panel joins the screen as a browser would, takes one picture and answers
with a link. MCP could carry the picture itself, but then all that is on a client's screen
goes to the AI's provider at each request; the link shows it to the person alone. It opens
once, for 10 minutes, and the picture is never on the disk. The page has a button because
a chat app fetches every link for its preview, and that would be the one time. The tick is
on by default, unlike the ones that act, by the owner's word; a client's key does not
have it. The reader asks for raw pixels only, which every VNC server must speak, so it is
one small file and no new crate.

**What it costs.** The AI cannot say what is on the screen; the person tells it. A key made
before this gets the tool on the update. Raw pixels are 8 MB for a 1920x1080 screen, a wait
behind a slow link. The picture may come about 1.5 seconds late on purpose, in case the VNC
server begins with an old one.

## An agent pauses a server, says what comes next, and links to a file (0.4.6)

**Context.** The owner operates from the phone through an AI agent, and asked for what
took a sign-in on the page: holding a server while they work on it, "what runs tonight?"
across the servers, and the spreadsheet a robot made. An agent that sees the screenshot
was offered and declined.

**Decision.** `coming_up` needs no tick: it is what `server_status` already says, put
together. The pause has one tick for both ways, off: the same `POST /v1/drain` as the page's
button. It is refused while the monitor updates that server, because the monitor would
resume it at the end, whoever had asked for the pause. A file is a link that works once, as
the screenshot is: what is in it does not go to the AI's provider. Unlike the picture, it is
read when the button is pressed and not kept, since 100 MiB in the panel's memory is
more than all the rest; so the link is used up only by a file the server gave. The files are
the ones of the folder the machine's owner already chose to share (`local_outputs`), and
no other. All of it is the owner's keys only: a server and its folder are not one client's.

**What it costs.** A resume by the agent may undo a pause someone else made for a reason; the
tool says so and nothing checks it. A paused server refuses the jobs an orchestrator sends,
and nothing resumes it by itself. The names of the files go to the AI's provider. A download
cut in the middle uses up the link.

## A way back from a mistake, and a guide for who comes next (0.4.7)

**Context.** One person runs everything, and someone else will take over one day. Until now a
server or a Value removed from the monitor was gone unless a snapshot had been saved, a
stopped repeat was gone from everywhere (it is in no snapshot), every confirmation was the
same two buttons, and the access log said `POST /api/repeats/stop` without which one.

**Decision.** The monitor copies its list before a change that loses something, and once a
day, for 30 days, and does not make the change if it cannot copy. The way back is the
restore that was already there, on Merge, so there is one path to trust and not two. A
repeat stopped from here keeps the request it was pushed with, and making it again goes
through the push form, which the person reads and sends. Five actions ask for the name to
be typed; the others keep their two buttons, because a guard on everything is read by
no one. The guide is in `docs/runbooks/`, reviewed as the code is, and not in GitHub's
wiki; what is the owner's alone (clients, machines, where each password is) is a blank
page here, to be filled in elsewhere, since this repository is public.

**What it costs.** A leaked secret that was replaced stays up to 30 days in the copies, on a
disk that already held it. The copies share the panel's disk, so they are no backup. A
repeat pushed from elsewhere cannot be made again from here. And none of it stops someone
who holds the credential and means harm: that needs a login per person with less power,
which is not in this version, and a snapshot kept out of their reach.

## It recovers by itself, and says so outside the page (0.4.8)

**Context.** One person runs everything, and is not at the page most of the day. A lock left
broken by a panic made every answer an error with the process alive, so nothing restarted it;
a loop that panicked was gone without a word; a `monitor.json` cut short kept the panel from
opening at all. A pause was forgotten for days. And everything the monitor noticed was on a
page nobody had open. The records of 0.2.59 and 0.2.65 left a webhook for later: this is later.

**Decision.**

- **Ending is the repair.** Docker, systemd and the Windows task already start the process
  again, and what matters is on disk, so a stuck process exits with code 70 instead of trying
  to mend itself in memory: at once on a broken lock, after three minutes with no turn of the
  runtime. A loop that panics is started again alone, a second later, then slower. The jobs'
  containers do not depend on it. systemd's limit of starts is off for the unit, so a bad
  minute does not leave the service down for good.
- **Only a file that is not JSON is replaced**, by the newest copy that reads. A whole file
  this version does not accept is another version's or a hand's: writing over it would lose
  it, so it is still refused. A client link is never guessed: without its file, no link opens.
- **A pause may have an end**, sent by the owner on `POST /v1/drain` (`for_secs`). It is the
  row `pause --for` already wrote. Still no schedule of pauses.
- **One address, one `POST`, two events.** Fixed fields and a ready sentence; names and the
  reason only. What was told is kept, so a restart does not repeat it, and an address that
  refuses is tried each minute. No template, no channel of our own, no list of addresses: n8n
  does that. It is the panel's only, never the PC's monitor, which is off half the time.
- **The session is on disk by its hash.** An update of the panel used to ask for the
  credential, which read as if the credential had changed. It did not and does not.

**What it costs.** On a Windows server the scripts are children of the process, so ending it
ends them; it was not answering anyway. A session outlives a restart, so ending every one now
takes a new credential, not a restart. The panel opens a connection of its own for the first
time, to an address the administrator typed: whoever holds the credential can make it `POST`
those fixed fields to a machine of its network. And it cannot tell of its own end.

## Actions by commit, and a token that only reads (2026-12-28)

**Context.** What the workflows build runs as root on every server and on clients' PCs. They
named 73 uses of Actions by a tag, which whoever takes an Action's repository can move: in
March 2026 that happened to 76 of the 77 tags of a security scanner's, and those who named a
commit were not touched ([the advisory](https://github.com/aquasecurity/trivy/security/advisories/GHSA-69fq-xp46-6x23)).
The release's job for the Linux binaries also held a token that could write to the
repository while it compiled every dependency. The review of 2026-11-11 had asked for both
(L4, M6).

**Decision.**

- **Every `uses:` is a full commit, with its version in a comment.** The commits are the ones
  the last green runs had taken. `dtolnay/rust-toolchain` is a commit of its `master`, as its
  README asks, and so is told `toolchain: stable`.
- **A workflow reads; a job asks for more.** Only `publish` and `prune` may write to the
  repository, and no checkout leaves its token on the disk.
- **`scripts/lint-config.sh` holds the three**, so a new step cannot forget one.
- **Not GitHub's lockfile** (`.github/workflows/actions.lock`), which GitHub now puts above
  this, since it also holds the Actions an Action uses: its tool must make the file, and was
  not at hand. It may replace the commits later.
- **A pushed `v*` tag still publishes**, by the owner's choice.

**What it costs.** A fix of an Action arrives with Dependabot's monthly pull request, not by
itself, and GitHub sends no alert for one named by commit. An Action that takes another by a
tag still does. And none of it covers the owner's account, nor `main`: the installers trust both.

## What a job reserves follows what its task uses (2026-12-28, 0.4.9)

**Context.** A server of 6 GiB and 4 CPUs was meant for four jobs at once. With
`max_job_memory` at 1.5g it took two: that one key was both the most a job may use and what
each job reserved, and 2 GiB were kept for the machine. Some tasks used 1 GiB, one needed 2,
and raising the key for that one left room for even fewer. It could be changed only at the server.

**Decision.**

- **Two figures.** The limit stays the container's, enforced by Docker. The reservation is the
  most the task used in 7 days plus a quarter. A request that names `memory` is taken at its word.
- **When in doubt, the whole limit:** fewer than 3 readings, or a run out of memory in those days.
  A job that passes its reservation counts for what it uses.
- **1 GiB kept on a machine of up to 8**, where 2 was a third of the memory.
- **The panel sets three values, and suggests.** Slots and two memories, through the revision,
  the operation id and the history the slots already had. It is on by default: who holds the
  token can already run any allowed image there. The variable that enabled slot edits now caps
  or turns them off.
- **Nothing is applied by itself**, and the suggestion never lowers a job's limit nor what the
  machine keeps: a limit that shrank alone would stop a job that ran yesterday.
- **The last word wins.** An edit remembers what the config said; a value changed there since is
  the config's.
- **Not for a Windows server's scripts nor for PCs.** A script's limit there is a share of the VM, and a
  client's PC keeps the stricter count.

**What it costs.** Use is read every 30 seconds, so a shorter peak escapes the figure. The
jobs may together pass what the machine has if several go beyond their usual use at once:
Docker stops one at its limit, not at its reservation, and the kernel may have to choose. The
quarter, the memory kept and the check of what is really free make that rare, not impossible.
A task whose use grows is known only after it has run. And the config at the machine no longer
says everything in force: the panel shows where each value came from.

## Small scripts on whichever server has room (2026-12-29, 0.4.10)

**Context.** The owner writes systems and notebooks that need a small Python script run on a
server of theirs, often because a site answers only to some countries: a few requests, under
two minutes. Each took an image of its own, an entry on every allowlist, each server's token
in the caller, and the caller's own choice of server. What was asked for is what a cloud's
functions give: send the script, be told it started, or when to try again.

**Decision.**

- **The panel chooses, and keeps no queue.** It is the only part that sees every server. A
  request that finds no room gets `Retry-After`. The last slot of a server is not given.
- **One image of the project's, one request for every server.** The script travels in `env`,
  by address or as text. A server takes that exact name with no allowlist entry, by push only,
  while `quick_scripts` is on. The allowlist protects from someone else's image; whoever holds
  a server's token could already run Python there in any allowed one.
- **A label opts a server in**, a word typed in its form instead of one more switch. An update
  alone exposes nothing through the panel.
- **A key of its own**, that runs scripts and nothing else, and never with the reading rights:
  it sits in another system, and what leaks with it should be small. The panel's Values are not
  filled in for it.
- **A doubt never moves.** When a server was asked and did not answer, the same `job_key` goes
  to that server only, until it says. Twice is worse than late.
- **Whose a run is, without a list.** The key's id is in the job's `job_key` at the server, and
  the server in the run's id: the panel stores nothing, and a restart loses only the memory of
  which server a `job_key` went to.
- **Windows runs it too, without isolation**, by the owner's choice: its scripts always ran as
  that user. The libraries go in a virtual environment, so the machine's Python stays as it is.
- **Three libraries.** Not a browser, not `pip install` at each run: that is an image.

**What it costs.** An exception to the allowlist, the first for a push. A key that leaks runs
code on the labelled servers until it is revoked. The image is one more thing to publish, by a
number of its own that must move when it changes (a test holds it). And a restart of the panel
between two sendings of one request may run it twice.

## An operations agent: links for people, scripts where a label says (2026-12-29, 0.4.11)

**Context.** Clients ask whether their robot ran, and the owner answers by opening pages. They
wanted to ask an AI by part of a name, get the log or a picture on the phone, and have the
agent try a small script while they watch.

**Decision.**

- **A log is a link too.** As a screenshot, it is for the person: the text does not go to the
  AI's provider. A job that runs is followed on the same page, so its link is not spent by the
  first look; it ends with the job, a while later.
- **One key may read the fleet and run scripts, on a label of its own.** 0.4.10 kept the two
  apart because a system's key sits in another system. This one sits with the owner's agent, by
  the owner's word. It reaches `sandbox` and never `scripts`, and a system's key the opposite,
  so neither gains the other's machines.
- **The label is the permission, Windows included.** The owner chose no second confirmation:
  who writes `sandbox` on a machine without a container accepts that a script acts as its user
  and that its files stay.
- **What the agent reads is what it ran.** Its own scripts' output, not the robots'.
- **"Did it run?" never becomes "no" by silence.** A server that was not read is named, and how
  far back a busy one was read is said.
- **A repeated `job_key` answers with the log**, instead of a new route by `job_key`: the caller
  sends what it already has.
- **`CALLBACK_URL` is the same address**, not a second one. The runner still says how the job
  ended, once, whatever the job sent.

**What it costs.** An agent misled by a name it reads could write a script for the sandbox: the
instructions, the limit an hour and a client that asks before acting are what hold it. The
callback's address, with a secret if it has one, is now in the job's env, where the job's code,
and the user of a client's PC, can read it. Two posts may reach one address, told apart by
their bodies.

## Checking production, and a run its caller can follow (2026-12-29, 0.4.12)

**Context.** The owner is joining a system of his own to `POST /api/run`, and wanted harmless
scripts to see in production that Linux and Windows do what they should. Writing them showed two
faults: the callback named the run by the server's `id` and `job_key`, which the caller never saw,
and a restart of the panel forgot where a `job_key` went, so that a request sent again could run
twice.

**Decision.**

- **The checker is a caller like any other**: a key for scripts, the public API, scripts by their
  address. It proves the path a system will use, not one of its own, and CI runs the same file on
  Linux and Windows. It is a file to run, not a button nor a job of GitHub's with a production key.
- **`run` in the callback, beside what was there.** Changing `job_key` would break who reads it
  now. The panel's mark travels in `env`, since a server before 0.4.12 refuses an unknown field.
- **A file of lines for what the panel remembers**, one added before each push. A push must not
  wait for a whole file to be written, and SQLite would be a second database. It holds names, not
  scripts: the server's history is still where a run is.
- **A status that waits, at most 25 seconds.** One question instead of one every few seconds, under
  the minute a proxy usually gives. The panel asks the server meanwhile; there is still no queue.
- **Labels are chips, and two have a colour.** `scripts` and `sandbox` open a server to code from
  outside, which is worth seeing without opening it. The word is always there: the colour only helps.

**What it costs.** A `job_key` stays in a file for up to a day, or until the panel next opens. Two
names more in a script's env. The scripts are fetched from this repository's `main`: who checks
production runs what is there that day.

## A size as people write it, and a peak with a limit (2026-12-30, 0.4.13)

**Context.** The owner did not know whether a memory is `1.7`, `1,7` or `2g`, and each place took a
different one: the Capacity screen a bare number of GiB, the request `1.7g`, and `"2"` was 2 bytes,
taken with a `202` and dead a second later. He also asked how much memory the service may take, to
know what to leave to it. Measured, the peak was not the jobs: it was the history, whose list read
two thousand rows whole, each with its log, and built a tree of values from them.

**Decision.**

- **The page reads every form and says what it understood.** `1,7` is GiB, as the number a person
  has in mind; a bare number of bytes is still taken, since requests hold them; what falls between
  is refused. The request takes the comma, but a bare number there is still bytes: other systems
  send it.
- **Below what a container needs is refused at the door**, with the likely `"2g"`. No request that
  ran is refused.
- **The list is written as the rows come from the database**, without the logs. No cache, no page
  by page: the same answer for less.
- **A Windows script's output is kept at 256 KiB while it runs**, the size its log is cut to when
  it ends.
- **CI measures the peak on both systems and fails above 100 MiB**, the figure the owner is told to
  leave. A promise nobody measures goes stale: SIZING.md still said 10 MiB.
- **The panel keeps one client per server for readings.** A server closes an idle connection after
  10 seconds and the relay after each request, so what is really reused is the TLS session: a third
  of the server's CPU for a handshake (1.29 ms to 0.45). Pushes and changes keep a connection of
  their own: a library that sends a request again on a broken one must never have a job to send.

**What it costs.** A `.bat` that needs less than 1 MiB is refused. `max_job_memory` written
`1,7g` is kept as `1.7g`. A connection stays up to 6 seconds more on a server that is reached with
no relay.

## A repeat goes to another server (2026-12-30, 0.4.14)

**Context.** The owner has servers with something the others lack, such as a residential address,
and wanted to take a repeat there, to stay or to try. By hand it is five steps with a password in
the middle, and the likely mistake is the worst one: the same robot running in two places.

**Decision.**

- **The copy is made first, and paused.** What refuses it (the allowlist, the image, the memory, a
  name already there) says so before anything changes here. The order is: copy paused, this one
  paused, its run ended, copy resumed, this one removed. Between any two steps at most one is on.
- **The monitor does it, not the servers.** Servers do not know each other and hold no token of
  another. This is not coordination between machines in the runner: it is a person's clicks, done in
  order, kept in `moves.json` so a restart goes on. The page asks a server only what the API has.
- **`paused` at the top of a push, not inside `repeat`.** An older server refuses an unknown field,
  so a copy is never started by one that did not understand. `repeat` is the plan, and is stored.
- **A route that gives the whole request.** The environment could already be read with the token
  (0.3.11); the command and the callback could not, and a copy without them is another job. It is
  its own route, `no-store`, and the monitor never sends it to the page nor writes it.
- **An answer that did not come is asked for, never guessed.** Each step first reads how things are.
  What a person changed meanwhile wins: resumed, edited or removed by hand, the move is undone and
  says why.
- **A test has no time limit.** It waits for the person. What ends a trial is a decision, and a
  clock would take it at night.
- **Not for an agent's key**, and one at a time. An agent may pause and resume; it is refused to
  resume a repeat that is being moved or tested.
- **The cards have one order, by system and name.** They were sorted by state, so a card moved
  when its server got busy: the person's memory of where things are is worth more. What needs
  attention has its own figure at the top.

**What it costs.** Three requests more to the code of a server. A monitor on a PC that is turned off
halfway leaves the repeat paused in both until it is back. The history does not follow.

## A server takes care of its disk, and 1.0.0 (2026-12-30)

**Context.** The disk of a server filled up and everything on it stopped with nobody told (issue
#184): the log of a container that is not a job had grown for weeks with no limit, and the cleanup
ran on Sundays, only on a server idle for 30 minutes, which one with repeats never is. The owner
asked for a soft and frequent cleanup, a cut of logs past 500 MB, the same care on Windows, and for
the project to leave its beta.

**Decision.**

- **Every 12 hours, beside jobs.** The rule of the idle server protected against removing an image a
  job was about to use. The slot lock, taken for one image at a time, protects against the same with
  nobody waiting. No new key: the default of `cleanup_hours` changed, and a value set by a person is
  theirs.
- **A window missed is made up, one that passed before an update is not.** An update by day must not
  start a cleanup the owner did not expect.
- **The space of a log is freed in place, and the file is not truncated.** The first version emptied
  it, which is the usual advice, and plain `docker logs` worked. But Docker 29 keeps the size of the
  file in memory: `docker logs --tail` then never ended, and held a CPU of the daemon after the
  command was gone and the container restarted. So a hole is punched up to the last 10 MiB and the
  size stays: `--tail` and `-f` answer, and nothing printed meanwhile is lost. Docker's own way, a
  limit, only takes effect on a container that is recreated, and recreating somebody's gateway is
  not the runner's to do. So the server cuts, and `doctor` gives the lines that solve it for good.
- **Only what is certain is cut:** the driver is `json-file`, Docker says there is no `max-size`, the
  file is where Docker keeps it and is not a link. Anything else is left and `HOST_LOG_UNBOUNDED`
  says so.
- **Untagged images one by one, after a week.** Docker's own prune calls an image pulled by digest
  dangling too. The server lists them, remembers when it first saw each one so, and skips a digest
  the history or a repeat names.
- **People's folders are not cache.** Downloads, Documents, the recycle bin, a browser's profile and
  Outlook's attachments may hold the only copy of something. pip's and npm's downloads do not.
- **Notices say who has to act.** "Solved by itself" is said once, after it is done; "needs you" only
  after the server's own cleanup had its 15 minutes, but at once when it refuses jobs. Without an
  address nothing leaves the panel, and the page says so until there is one.
- **1.0.0 is a promise, not a feature:** no `1.x` breaks an integration or a config.

**What it costs.** What was in a log before its last 10 MiB is gone, and `docker logs` with neither
`--tail` nor `-f` shows nothing for that container until it is recreated. A log can pass the limit by what is written in 10 minutes. An image used
less than once in 30 days is fetched again; with a disk near its minimum, once in 7. The panel names
only the newest cut of each look; the others are in the server's list. An image without a name that
somebody else keeps on purpose, with no container on it, goes after a week: give it a tag.

## A robot keeps its files on its server (2026-12-31, 1.1.0)

**Context.** Every job starts in an empty container, so a robot that must go on from where it
stopped had to keep its state elsewhere (issue #185). The owner asked for a private folder, for a
common one with helpers and tables, for the variable that tells the script about them, for a limit
of 20% of the disk's room and for a cleanup of what nobody uses.

**Decision.**

- **`files` is a yes, and the machine does the rest.** The request names no path, no size and no
  other robot. This is the one new mount since the certificate, and the rule against mounts in a
  request stands: what is mounted, and where, is the server's.
- **The robot is `COMPUTERNAME`.** It is the name people already give a robot, on the page and in the
  links. A name that would need cleaning is refused: two names must never become one folder.
- **One job at a time in a folder, and only when both use it.** Two of the same robot writing the
  same checkpoint is the accident this would create. Without `files` nothing changes. A push is told
  at once (`429`), since the caller has the queue; a repeat waits with no slot held.
- **A limit for all together, and no run is stopped by it.** A quota on each folder needs a file
  system set up for it. Sizes are measured apart, after each run and every 10 minutes for the ones
  that run, so a robot can pass the limit in between; the disk's own minimum still stands.
- **What nobody touched for 60 days goes,** by the newest of written, read and changed, so that a
  file a robot copied in with an old date is not old. `keep` and the shared folder stay: a cleanup
  must have a way to say no.
- **No link is followed.** A container may run as root and leave a link in its folder to a file of
  the machine. Each level is opened with no link followed, and what is under it is named by the open
  folder, so that swapping one in between leads nowhere. Links are listed as skipped.
- **A repeat with files does not move.** Elsewhere it would start with nothing and do again what it
  had done. The page says so instead of doing it.
- **Off, and turned on at the machine.** Whoever holds the token can read and delete these files:
  the owner of the machine decides that, not the panel.
- **On Windows it is convenience, not separation.** Scripts run as one user. The folder is under
  `Public` and no user's folder is touched.

**What it costs.** A robot with files is tied to its server, and nothing copies the folder: a lost
disk loses it. A `noatime` disk does not record reads, so there a file only read for 60 days went,
unless it was in `keep`, until 1.7.0 (below). The shared folder is read by every robot with files on that server. The panel
gains `reqwest`'s `stream`, to pass a file on without holding it.

## A robot's file for a client, and a move that takes files along (2026-12-31, 1.2.0)

**Context.** 1.1.0 kept a robot's files on its server and refused to move its repeat. The owner asked
for two things with the same request: a link to send a client one file, with a limit of downloads, and
a move when the files are few, about 50 MB.

**Decision.**

- **A link is of one file, of a robot, for some days and some downloads.** Not of a folder, nor of the
  shared one, whose files are every client's. Only the administrator makes one, so an agent that reads
  a file's name cannot send the file away.
- **A download is what the server gave,** not what arrived: the panel cannot know that a phone saved
  it. Three by default leaves room for a cut one. The button gets an address of two minutes that the
  browser downloads by itself, up to three asks counted as one, because a page that holds the file in
  memory fails with a large one, and a phone's download manager asks again.
- **The move copies through the panel,** which already reaches both servers. The servers do not learn
  each other's address or token.
- **Copied after the last run, into an empty folder, compared, and only then started.** A folder with
  something in it is refused, so an undone move can delete what it sent and never what was there.
- **Names, sizes and times are compared, not contents.** Each file is taken whole or not at all, by its
  size, on both ends, and the connection itself checks its bytes.
- **No test with files.** The copy there would go on from the checkpoint, and going back would do that
  work twice.
- **The old files stay.** Deleting is the person's, or the cleanup's after 60 days.

**What it costs.** Moving back asks for the old folder to be deleted first. Two repeats of one robot
do not move while both are there. Two thousand files are some thousand requests, one after the other.
Whoever has a link may pass it on: the count, the days and **Cancel link** are the answer to that.

## Robots' files on by default, and set from the panel (2026-12-31, 1.3.0)

**Context.** 1.1.0 left robots' files off until a command at each machine, since whoever holds the
token can read those files. With several servers and client PCs the owner found that unworkable, and
asked for a rule: what is new works from the update on, with a least limit, and is changed remotely.

**Decision.**

- **On from the start, with 512 MiB for all the robots of a server.** It is the least a limit may be.
  Nothing is written for a robot that does not ask. A `robot_files` already written stays as it was,
  with its 20%.
- **The panel sets on or off, the limit and the days.** They are kept as the capacity is, on top of the
  config and beside what it said then: a later change at the machine is the last word. The file with
  the token is not written from outside.
- **Never the folder.** A path chosen from outside could be any of the machine's.
- **A size over what the disk has is refused,** and the page shows how much that is.
- **The administrator's only.** No agent, client's link or `/api/run`.

**What it costs.** The holder of a server's token can now turn on what the machine never asked for.
That token already runs the owner's images there, and reads what they leave. Every server gets an
empty folder, `/srv/shur-storage` or `C:\Users\Public\shur-storage`.

## What a server allows, set from the panel (2026-12-31, 1.4.0)

**Context.** After 1.3.0 three things still sent the owner to each machine: a new image on the
allowlist, the restart of a Windows VM and its desktop. The allowlist had been kept out of the panel on
purpose, as what limits the holder of the token. The owner has several servers, is the only one with
their tokens, and asked for no visit per feature.

**Decision.**

- **The holder of the token changes the allowlist, by the same exact rule.** One repository or address
  an entry, no pattern. A change is a list of what to add and remove, in force at once, kept in the
  server's database on top of the config. The config's file, which has the token, is not written from
  outside, and a later change there is the last word.
- **A restart is on by default on a Windows server.** It keeps its guards: no job running, automatic
  logon, the name typed on the panel. `remote_restart = false` in a config stays off.
- **The desktop goes on and off from the panel only where TightVNC was set up by `install.ps1`.** The
  service is not an administrator and cannot install it; a VNC server of somebody else's is not opened
  from outside. A new Windows server comes with it ticked.
- **A change made elsewhere is said.** `/health` has a short mark of the list; the panel knows its own
  changes and says the others for a day, and outside once.
- **The administrator's only.** No agent, client's link or `/api/run`. A client's PC has none of it.

**What it costs.** The allowlist no longer limits whoever steals a server's token, or an orchestrator
that holds it: they can add an image, or restart a Windows VM. The notice says it afterwards; it does
not stop it. The token must be kept as the machine's password, which it already nearly was. Anyone who wants
the old limit has no switch for it: until one is asked for, the relay's or firewall's own list of who may
reach the server is what is left.

## Micro apps in a server's slots (2026-12-31, 1.5.0)

**Context.** The owner writes prototypes, often with an AI agent, and each one asked for a Compose file,
a block in Caddy and a hostname in the tunnel. They asked for a place where a published image becomes a
small service at a path of one domain, each apart from the others, in the servers they already have.

**Decision.**

- **An app is not a job and not a managed container.** It has a label and a table of its own, so nothing
  that counts, times, interrupts or cleans jobs touches it. Docker's `unless-stopped` starts it again; the
  service only makes one that is gone, and says which one does not answer.
- **It takes a slot, and one always stays the jobs'.** Its memory limit is set aside whole: it does not end,
  so its use at one moment says little.
- **A path of one name, not a name for each.** One DNS record and one block of the proxy, once. The panel
  is the way to all of them, by the servers' API, so it works through the relay and opens no port.
- **The apps' name is told apart from the panel's before anything of the panel runs.** No route, cookie or
  page is on both.
- **HTTP Basic, one user an app.** The browser has the window, a script has `curl -u`, and there is no
  account, session or mail to keep.
- **A new version replaces, and the one before comes back when it does not answer.** Two at once would
  write to one database, and would need two slots.
- **Published images only.** Building on the server would take its CPU and disk from the robots.

**What it costs.** The panel is on the way of every app: down, no app answers. A path shares the browser's
origin, so apps can read each other there, and some programs do not work under a path. Going back a
version does not bring its data back. An app has a free way out to the internet and to the server's network,
as a job has. The person who holds a server's token can now leave a program running on it, which an
allowlisted managed container already let the owner do at the machine only.

## Micro apps from GitHub, and by an agent (2026-12-31, 1.6.0)

**Context.** The owner wants an AI agent to put a prototype on the air, and an image is a step too many
for a page of Python: a Dockerfile, a registry, a build.

**Decision.**

- **Python only, in the light image that is already there.** Its code is unpacked and its libraries
  installed inside the app's container, by `src/apps/start.py`, at its first start. Another language comes
  as an image. No builder, no cache and no toolchain on the server.
- **The panel fetches, the server receives.** A key of GitHub's is in one place, and a server that is taken
  over has none. The code goes by the way every request goes, so it works through the relay too.
- **An account is what is trusted, not a repository.** An agent makes a repository for each idea; asking
  the owner to name each one would be the step this takes away.
- **An agent says no command and no script.** Either would run code that is in no account. For the same reason
  it says a branch or a tag and never a commit or a pull request, which GitHub answers under the name of the
  repository whoever wrote them, and none of the variables that make Python or pip run something else. The
  person may say all of these. What it may do is checked in `src/webpanel/app_tools.rs`, not in the words it is
  told.
- **A repository that moved is refused,** for the person too: it may have another owner now.
- **Its tools are of apps, not of the page.** Another key's app, and the owner's, are answered as one that
  does not exist.

**What it costs.** What runs is what the repository and PyPI hold at the time: two publications of one
commit may differ, unless `requirements.txt` pins its versions. A library with no wheel for Alpine does not
install. The start of a version takes as long as its libraries take, with the app off meanwhile. The
person's word that an agent asked before publishing is the agent's; the panel holds only how far it goes. The
list of variables is of names known today: an image you allow may read another of its own as a command.

## Small repairs to the robots' files and the micro apps (2026-12-31, 1.7.0)

**Context.** A review of what 1.1.0 to 1.6.0 added, after it ran. The owner approved eleven small ones; these
are the choices in them.

**Decision.**

- **A disk is asked, not guessed.** Windows Server and `noatime` do not keep when a file was read. The service
  reads a file of its own with an old date and looks. Where reads are not kept, a robot that ran within its days
  keeps all of its files: a file kept too long costs room, one deleted may be a certificate.
- **2 GiB outside `/data`, and only of new versions.** An app that was there before goes on, over it or not, and
  the panel says so: an update must not take a service off the air. Docker's own limit of disk needs a file system
  most servers do not have, so it is measured, every ten minutes: a program that writes fast passes the limit
  before it is stopped, and `min_free_disk` still holds the jobs.
- **Its container goes with what filled it,** or it would never start again. Its log is kept in the note.
- **64 requests at once, held by the panel.** The connections to lose are the panel's. A place is held to the end
  of the answer, so a slow download or a WebSocket counts, as it should.
- **Removed is a folder set aside, 7 days.** The one act with no way back becomes one with. It returns stopped and
  with no address: a slot and who may enter are asked again. An agent can remove and cannot restore. When the disk
  is so low that no job starts, the oldest goes first: robots come before what was thrown away.

**What it costs.** For 7 days the data and the variables of a removed app are still on the server, and
**Delete for good** is there for when that matters. An older server does not show what was removed, and keeps it.

## Ways back for the micro apps and the robots' files (2026-12-31, 1.8.0)

**Context.** The owner approved nine small ones after 1.7.0. Two were left out by the owner: a copy of an app's
data before each version, and sending data back to an app.

**Decision.**

- **One version before, not a history.** The last that ran and was replaced, with everything that makes it run,
  its variables included. Its image is kept by its exact digest, so a tag that moved does not lie. Going back is a
  change of version like any other, and is undone by itself. The data and its limits stay: a limit of today is
  about the machine, not the version.
- **Silent is asked, not guessed.** Before, an app was known by its port, which a hung program still accepts. Now
  the server asks for `GET /`, and any HTTP answer is life. Five minutes, because some programs are slow at first;
  three times an hour, because starting again what is broken helps nobody. A visitor's long request holds it.
- **What a person deletes waits 7 days; what the cleanup deletes does not.** The 60 days were already the wait.
  It is outside the robots' limit, or deleting would free nothing, and it gives way to the jobs when the disk is
  low, as a removed app does.
- **The last visit is a time in the panel,** which is the only way to an app. Written every ten minutes: a panel
  that falls loses minutes, and the disk is not written at each request.
- **Newer code is said and never brought.** The panel asks for one commit's name, hourly and only with the page
  open. An update by itself would put on the air what nobody looked at.
- **The snapshot carries the panel's side of the apps by a hook** (`monitor::Extra`), not in `Book`: a PC's monitor
  has no apps, and a file of before must restore. A key of GitHub's goes only sealed, since the person may save the
  file anywhere.

**What it costs.** A version before `1.8.0` refuses a snapshot that has apps. An app that logs its requests has a line more every
five minutes. A program that does work at `GET /` does it that often. For 7 days what was deleted takes disk.

## Files shared by a link, by a person and by an agent (2026-12-31, 1.9.0)

**Context.** The owner sends files to people, and asks an agent for them. Until now a link was only to a file a
robot had left, and an agent could give one only from a Windows server. The owner approved eleven small ones,
with days, downloads and a password optional and filled in.

**Decision.**

- **The file waits on a server, not on the panel.** The panel's disk is small and may be anywhere; the servers
  already have a folder, a limit and a cleanup. `sent` is a folder beside the robots', which no container mounts, with
  the same limit again and counted apart: what a person shares never stops a robot. No key turns it on: it opens
  nothing that who holds the token could not do, and goes with **Robots' files**.
- **The server deletes at the end by itself.** The panel tells it when, and deletes sooner when a link is
  cancelled. If the panel is lost, nothing stays for ever. One that is over waits about a day more, since
  "it says it is finished" is what a client writes, and **Extend** answers it with the same address.
- **The caller makes the id.** An answer lost on the way leaves a file the panel can still name and end.
- **One kind of link.** A sent file, a robot's file and a folder are one list with one page, limits and log. The
  secret of one with a password is kept under another prefix, so a panel of before does not find it, instead of
  giving it without asking.
- **To receive is a link too, that says nothing.** The person sees a page to send and no name of the owner's. What
  comes is only downloaded. It is 30 days and up to 50 files, since a page open to the world fills a disk.
- **An agent's file does not pass through the agent's words.** A text up to 1 MB does. A PDF would cost its whole
  size twice in what the model reads and writes, so it gets an address that takes one file, once, for 15 minutes, and
  its own program sends it.
- **The agent's tick reaches the files of every robot.** Per robot would be a table to fill for each new one, and
  nobody would. It is one tick, off, and its text says so before it is on. It makes links of 7 days at most, touches only
  its own, and neither writes nor deletes what a robot has.
- **An agent's error has a code.** It read a sentence and tried the same call again. Now it reads what to do next,
  in the same list as every other code.

**What it costs.** Whoever has a link has the file: a password is a second lock, not a user. The room of a server for files is
up to twice the limit set. An agent that compared an error with a sentence sees JSON. Nothing scans what is received.
