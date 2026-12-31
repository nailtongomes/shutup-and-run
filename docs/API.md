# The API in short

[Português](API.pt-BR.md) · [All docs](README.md)

What an orchestrator needs to push a job or answer a poll. The whole contract, with JSON Schemas, every status code and the callback, is [INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md); a server's own routes, with examples in curl, are in [SERVER.md](SERVER.md).

## Routes

Every route needs `Authorization: Bearer <token>`. The one exception is the local page.

| Route | |
| --- | --- |
| `POST /v1/jobs` | Start a job. `202` accepted, `200` this `job_key` is already here, `429` full, `503` draining or short of memory or disk, `400` invalid or above the machine's limits, `403` image not allowed. |
| `GET /v1/jobs/{id}` | Status, exit code, reason. `?logs=true` adds the last log lines, `?logs=all` (0.4.11) all that is kept, up to 256 KiB. |
| `DELETE /v1/jobs/{id}` | Cancel: SIGTERM, then SIGKILL 10 seconds later. |
| `GET /v1/jobs?state=running` | What runs now. `?state=ended&limit=20`: what ended last. |
| `GET /health` | `{"status":"ok","version":"0.3.13","draining":false,"slots_total":2,"slots_used":1,"slots_free":1}` |
| `GET /metrics` | Prometheus text. |
| `POST /v1/drain` | `{"draining": true}` refuses new jobs and lets running ones finish; `false` takes them again. `{"draining": true, "for_secs": 3600}` (0.4.8, 60 to 604800) resumes by itself. |
| `POST /v1/images/pull` | Prepare an image. `GET /v1/images/pull?image=NAME` says whether it is ready. |

On a server (`resource_profile = "server"`) also:

| Route | |
| --- | --- |
| `GET /v1/repeats` | The jobs that come back by themselves or at set times. |
| `POST /v1/repeats/{id}/run`, `PATCH`, `DELETE /v1/repeats/{id}` | Start one now, change it in place, end it. |
| `GET /v1/repeats/{id}/request` | The whole request of one, its secrets included, to make it on another server (0.4.14). |
| `POST /v1/maintenance/cleanup` | Clean images, containers and logs now, beside running jobs; on a Windows server, old temporary files too. |
| `GET /v1/files` | 1.1.0, with `robot_files` on: each robot's folder, its size and last run, and the limit. `GET` and `PUT /v1/files/settings` (1.3.0) read and set `{"on":true,"max":"100g","days":60}`, on or off, in force at once. `/v1/files/list?robot=NAME&path=` lists one, `GET` and `PUT /v1/files/file` take and send a file (up to 100 MiB sent), `DELETE /v1/files?robot=NAME&path=` deletes; `shared=true` instead of `robot` is the shared folder. 1.8.0: `GET /v1/files/zip?robot=NAME&path=` is a folder as one zip, and what was deleted is kept 7 days, in `deleted` of the first answer: `POST /v1/files/deleted/{id}` brings it back, `DELETE` ends it. 1.9.0: `PUT /v1/files/sent/{id}?name=&until=` keeps a file to share, out of the robots' reach and limit, until that time (31 days at most); `GET` gives it, `POST` with `{"until":...}` keeps it longer, `DELETE` ends it. The caller makes the id: 16 to 64 hex digits. |
| `GET /v1/permissions`, `PUT` | 1.4.0, a server's. What it allows: `allowlist` and, on Windows, `remote_restart` and `desktop_view`. A change is `{"add":["ghcr.io/you/worker"],"remove":[]}` and is in force at once. |
| `GET /v1/apps`, `POST` | 1.5.0, a Linux server's [micro apps](SERVER.md#micro-apps-150). A new one is `{"name":"pdf","image":"ghcr.io/you/pdf:1.0"}`, answered `202` while it starts. `GET`, `PATCH` and `DELETE /v1/apps/{name}`, `POST .../start`, `/stop`, `/restart`, `/back` (1.8.0, to the version before), `GET .../log` and `/data` (a zip). What was removed is kept 7 days (1.7.0): `POST /v1/removed-apps/{id}` brings it back, `DELETE` ends it. `POST /v1/app-code` (1.6.0) takes [an app's code](SERVER.md#an-app-from-its-code-160), a `.tar.gz` of at most 25 MiB, and answers the `id` to send as `"code":{"id":"..."}` instead of `image`. |
| `GET /v1/diagnostics`, `GET /v1/admin/checks` | The host itself; the week's capacity and cleanups. |
| `POST /v1/upgrade` | Update the server to the newest release, with no job running. |

## A task

The same JSON on a push, in a poll answer, and in a manifest:

```json
{
  "image": "ghcr.io/you/worker:1.4.2",
  "job_key": "order-1001",
  "env": {"JOB_NAME": "example"},
  "command": ["python", "main.py"],
  "timeout_secs": 3600,
  "cpu": 1,
  "memory": "1.2g",
  "shm": "1g",
  "callback_url": "https://n8n.example/webhook/done"
}
```

Only `image` is required. A job may ask for less than the machine's `max_job_memory` (here `1.2g` under a shared PC's 1.5 GiB) and gets what it asked; one that asks for more is refused, never cut down. Write a size with its unit: `"2g"`, `"1.7g"` (`"1,7g"` too, 0.4.13) or `"512m"`; `"2"` is 2 bytes, and is refused. Unknown fields are refused. `job_key` makes a retry safe on that one machine: the same key returns the same job, with the last lines it printed (0.4.11), and starts nothing. `reason` in the result is `exited`, `timeout_kill`, `start_failed`, `interrupted` (the machine, WSL, Docker or the worker stopped under the job; it is not run again) or `launcher_kill` (canceled).

**A job** is one container. `202` means the machine took it and holds a slot; the image is pulled afterwards, with 30 minutes at most for the pull, and its timeout counts from the container's start. An image named by its digest (`repo@sha256:...`) that is already on the machine is not asked of the registry again. When it ends, by itself, at its timeout, or because it could not start, the result is POSTed to the task's `callback_url`, and sent again for up to an hour if nobody answers.

## Pull

With `poll_url` set, the machine POSTs to it every `poll_interval_secs` (30 seconds, and never less), only when it has a free slot, is not paused and is not short of memory or disk:

```json
{"worker": "DESK-07", "os": "windows", "arch": "x86_64", "version": "0.2.18", "max_slots": 1, "free_slots": 1, "cpus": 4, "memory_bytes": 3435973836}
```

The answer is nothing (`204`), a task, `{"task": {...}}`, or `{"manifest_url": "https://..."}`, which is fetched once and must be a task. `401` or `403` means "not approved yet": the worker starts nothing and keeps asking, backing off to five minutes. The server decides which machines get work; the worker's token is its identity.

Field limits, every status code, the callback, idempotency, and what is not guaranteed: [docs/INTEGRATION-CONTRACT.md](INTEGRATION-CONTRACT.md).

The life of one task in pull mode, the Windows way:

```mermaid
sequenceDiagram
    participant O as Your orchestrator
    participant W as shutup-and-run on the PC
    participant D as Docker
    W->>O: POST poll_url: who I am, free slots, CPUs, memory
    O-->>W: one task: image, env, timeout, callback_url, job_key
    Note over W: allowlist, free slot, memory and disk,<br/>the owner's consent on a small PC
    W->>D: start the container, CPU and memory limited
    D-->>W: it exits, or is killed at its time limit
    Note over W: keep the last 256 KiB it printed, 7 days
    W->>O: POST callback_url: status, exit code, job_key
```

In push mode the first two steps are one `POST /v1/jobs` from your orchestrator to the worker, answered `202`.

## `status.json`

It has the same facts as the local page, for a script that should not call HTTP: `state` (`idle`, `active`, `draining`, `failed`, `stopped`), `slots_total`, `slots_used`, `job_ids`, `pulling` (the jobs still downloading their image: `id`, `done_bytes`, `total_bytes`; up to 30 seconds old), `last_job_at`, `last_error`, `poll_error`, `waiting_for`, `paused_until` (the end of a pause for a while), `cleanup` (the last daily pass over images no job used for 30 days: `at`, `images`, `freed_bytes`), `memory` (`short_of`, `to_free_bytes`, `waiting_since`, `waited_today_secs`, `waited_week_secs`, `short_hours`, `suggested_lend_hours`; never program names), `lending` (`lend_hours`, the time on its clock, the wait there is now, `resumes_at` when the next window of `lend_hours` opens, `battery_percent` while on the battery, `metered_network` on Windows), `callbacks` (interrupted jobs, callbacks pending and given up), `limits`, `config_warning`, `version`, `pid`, `started_at`, `updated_at`. Linux: beside the history file, `/var/lib/shutup-and-run/status.json`, root only. Windows: `C:\ProgramData\shutup-and-run\status.json`, readable by the user. If `updated_at` is more than 60 seconds old, the worker is dead. `shutup-and-run status --json` reads it for you; `shutup-and-run status` prints the same in a few lines, each only when it has something to say (a download, a pause with an end, `lend_hours`, a wait, the battery, memory to free, the last cleanup).
