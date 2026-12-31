# Integration contract

What an orchestrator (n8n, Kestra, your own API) needs in order to give work to a shutup-and-run machine and learn how it ended, without reading the Rust source. It describes what the runner does today, release 0.2.10. Where the behavior is awkward it is written down as it is, under [Limits](#9-limits-of-the-current-contract), and not as it might be wished.

Machine-readable, JSON Schema Draft 2020-12:

| Schema | Describes |
| --- | --- |
| [schemas/job-request.schema.json](schemas/job-request.schema.json) | A job: the body of a push, a task in a poll answer, a manifest. |
| [schemas/worker-poll-request.schema.json](schemas/worker-poll-request.schema.json) | What a worker sends when it polls. |
| [schemas/worker-poll-response.schema.json](schemas/worker-poll-response.schema.json) | The JSON a poll URL may answer with. |
| [schemas/manifest.schema.json](schemas/manifest.schema.json) | The body a `manifest_url` must return. |
| [schemas/job-result.schema.json](schemas/job-result.schema.json) | A job as the runner reports it. `$defs/callback` is the callback body. |
| [schemas/run-request.schema.json](schemas/run-request.schema.json), [schemas/run-answer.schema.json](schemas/run-answer.schema.json) | `POST /api/run` on the web panel, not on a machine: small scripts on whichever server has room (0.4.12, [MONITOR-WEB.md](MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410)). |
| [schemas/micro-app.schema.json](schemas/micro-app.schema.json) | `/v1/apps` on a Linux server: the micro apps it keeps on (1.5.0, [SERVER.md](SERVER.md#micro-apps-150)). |
| [schemas/internet-discovery-request.schema.json](schemas/internet-discovery-request.schema.json) | What `internet on --discover` sends, once, to ask where the relay is. |
| [schemas/internet-discovery-response.schema.json](schemas/internet-discovery-response.schema.json) | What the URL answers it: the relay, its token, the PC's login. |
| [schemas/diagnostics.schema.json](schemas/diagnostics.schema.json) | What a server answers `GET /v1/diagnostics`: its read-only look at its host (0.2.61). |

[schemas/examples](schemas/examples) holds one file per example in this document. `src/contract.rs` sends every one of them through the real HTTP router, the real poll parser and the real callback, and checks what the runner emits against these schemas, on every `cargo test`. If this document and the runner disagree, that is a bug in one of them: say so in an issue before working around it.

A request that is valid by the schema can still be refused by one machine, because its allowlist, its `max_timeout_secs`, its free slots and its drain flag are that machine's configuration.

There is no version field in any request or answer, and a request that carries one is rejected like any unknown field. The worker's `version` in the poll body is how a server tells releases apart. See [Compatibility](#10-compatibility).

## The two directions

```text
 push (Linux, reachable)                    pull (Windows, or any machine behind NAT)
 -----------------------                    ----------------------------------------
 orchestrator --POST /v1/jobs--> runner     worker --POST poll_url--> orchestrator
              <--202 + JobResult--                 <--task | manifest_url | nothing--
                                            worker --GET manifest_url--> (optional)
 runner --POST callback_url--> orchestrator worker --POST callback_url--> orchestrator
```

The job is the same object in both. The runner is the same binary in both: on Windows it runs inside a WSL2 distribution and only pulls.

The runner starts a container and reports how the container ended. It keeps no queue, does not retry, does not coordinate with other machines, and does not know what the container does. Registration and approval of machines, the queue, retries, and what a result means for the business are the orchestrator's.

## 1. JobRequest

```json
{
  "image": "ghcr.io/you/worker:1.4.2",
  "job_key": "case-0001-attempt-1",
  "concurrency_key": "account-0001",
  "env": {
    "SCRIPT_URL": "https://scripts.example.com/protocolar.py",
    "CUSTOMER_ID": "customer-placeholder",
    "RESULT_URL": "https://n8n.example.com/webhook/n3-result/case-0001-attempt-1"
  },
  "command": ["python", "main.py", "--once"],
  "timeout_secs": 900,
  "cpu": 1,
  "memory": "2g",
  "shm": "1g",
  "callback_url": "https://n8n.example.com/webhook/n3-callback/REPLACE_WITH_CALLBACK_SECRET"
}
```

The smallest one is `{"image": "ghcr.io/nailtongomes/shutup-and-run-smoke"}`.

| Field | Required | Type and limits | Default | Notes |
| --- | --- | --- | --- | --- |
| `image` | yes | string, 1 to 512 bytes | | Lowercase. No whitespace or control characters, no `..`, no `//`, not starting with `-`, not ending with `:`. On a push it must match the allowlist. |
| `job_key` | no | string, 1 to 200 of `A-Z a-z 0-9 . _ : -` | none | Idempotency on this one machine. See [section 6](#6-idempotency-and-delivery). |
| `concurrency_key` | no | string, 1 to 200 of `A-Z a-z 0-9 . _ : -` | none | 0.2.34. Your own id for whose work this is: a person, a login, an account. At most `max_jobs_per_key` (2 by default) jobs with the same key that have not ended on this machine; one more is `429` `CONCURRENCY_KEY_BUSY`. An opaque id, never a person's own data (a tax id, an e-mail). A job with none is not counted. |
| `env` | no | object of string to string, at most 128 entries | `{}` | A name matches `^[A-Za-z_][A-Za-z0-9_]*$`, at most 256 bytes. A value is at most 16384 bytes and has no NUL. |
| `command` | no | array of at most 32 strings, each 1 to 4096 bytes, no NUL | the image's own | Docker `Cmd`. It replaces the image's default command, not its entrypoint. `[]` is the same as leaving it out. |
| `timeout_secs` | no | integer, 1 to the machine's `max_timeout_secs` | the machine's `default_timeout_secs` (3600) | `max_timeout_secs` is 21600 by default and never above 604800. Counted from the container's start. Then SIGTERM, and SIGKILL 10 seconds later; `exit_code` is 137 either way. The image pull has its own limit, 30 minutes. |
| `cpu` | no | number, above 0, at most 128 and at most the machine's `max_job_cpus` | the machine's `max_job_cpus`; no limit when it has none | Cores. `0.5`, `1`. A shared PC allows 1 by default. |
| `memory` | no | positive integer of bytes, or a string such as `512m`, `1.5g`, `2GiB` (`1,5g` too, 0.4.13), at least 6 MiB (1 MiB on a Windows server), at most the machine's `max_job_memory` | the machine's `max_job_memory`; no limit when it has none | Units `b k kb kib m mb mib g gb gib`, any case, all powers of 1024. Swap is set to the same value, so the container gets no swap beyond it. A shared PC allows `2g` by default, less on a small one. See [Resource limits](#resource-limits-of-a-machine). |
| `shm` | no | as `memory` | the machine's `default_job_shm`: 1 GiB under the `server` profile, otherwise Docker's 64 MiB | Size of `/dev/shm`. A browser usually needs `1g` or more. What a job writes there counts against its `memory`. |
| `files` | no | boolean | `false` | 1.1.0. A push to a server with robots' files on (every server from 1.3.0, unless its owner turned it off); elsewhere `409` `FILES_OFF`. The job gets its robot's own folder, which outlives it, at `/files`, and a shared one at `/shared`, read-only; the script reads the paths from `SHUR_FILES_DIR` and `SHUR_SHARED_DIR`, set only then. The robot is `COMPUTERNAME` of `env`, required with it: 1 to 64 letters, digits, spaces and `._-#()@+`, not starting or ending with a dot. In a poll task and in a manifest, `400`. |
| `callback_url` | no | string, at most 2048 bytes, `http` or `https` with a host, no whitespace | none | See [section 5](#5-callback). |
| `repeat` | no | object: `after_secs`, and `night_hours` with `night_after_secs`; `yield` (0.2.63, boolean, default `false`) | none | 0.2.60. A push to a server only (`resource_profile` `server`); anywhere else, in a poll task and in a manifest, `400`. The job comes back by itself after each run. See [A job that comes back by itself](#a-job-that-comes-back-by-itself-repeat-0260). |

Rules that hold for every field:

- **Unknown fields are rejected.** `{"image": "x", "volumes": [...]}` is a `400`, not a job without volumes. `files` asks for two folders the machine chose, by no path of yours. There is no field for another mount, a published port, privileged mode, a capability, a network mode, a user, a restart policy or registry credentials, and a request cannot get them another way.
- **`null` is the same as leaving the field out**, for every optional field except `env`, which must be an object if present.
- **Two names in `env` are the machine's.** On a machine whose owner turned on certificate passthrough, `SHUTUP_AND_RUN_CERT_PATH` and `SHUTUP_AND_RUN_CERT_PASSWORD_FILE` are set by the runner in every container, to the paths of a read-only certificate and of a file holding its password. A request's own values for those two are dropped there. A request cannot ask for the certificate, and nothing in the contract says whether a machine has one: that is between the machine's owner and whoever runs the queue.
- **`env` is opaque.** The runner passes the strings to the container and does nothing else with them. It does not read `SCRIPT_URL`, does not download anything a variable points at, does not recognise credentials or customer identifiers, and does not log names or values. What a variable means is between the orchestrator and the image.
- Numbers are JSON numbers. `"timeout_secs": "60"` and `"cpu": "2"` are rejected. `timeout_secs` has no fraction (`900`, not `900.0`). A `memory` or `shm` with a fraction is a string (`"1.5g"`), not a number.
- Lengths are counted in bytes of UTF-8.
- The whole body is at most 64 KiB (65536 bytes), in a push, in a poll answer and in a manifest.

What the container gets, and a request cannot change: no host mount (but the two folders of `files`, which the machine chooses), no published port, not privileged, Docker's default capabilities, the default bridge network with outbound access, no restart. See [CONVENTIONS.md](CONVENTIONS.md).

Private images: the machine's own Docker login is used (`docker_config`). A request cannot carry registry credentials.

## 2. Push: `POST /v1/jobs`

For a machine the orchestrator can reach: a Linux server.

```http
POST /v1/jobs HTTP/1.1
Host: 203.0.113.10:8787
Authorization: Bearer <runner-token>
Content-Type: application/json

<JobRequest>
```

`<runner-token>` is the machine's `SHUTUP_AND_RUN_TOKEN`. The listener is HTTPS with a self-signed certificate unless the machine was configured otherwise: pin the fingerprint the installer printed, or skip verification on purpose. The TLS listener speaks HTTP/1.1 only and closes a connection that sends no request for 10 seconds. `Content-Type` is not checked.

### Answers

From 0.2.35 every refusal body below that is JSON also has `reason`, one stable word: `bad_request` (both `400`), `not_allowlisted`, `no_slots`, `concurrency_key_busy`, `image_not_present`, `draining`, `low_memory` or `low_disk` (`insufficient resources`), `memory_committed`, `user_active`, `not_lending`, `safety_blocked`, `authorization_required`, `managed_mode`, `repeats_full`, `unavailable` (`502`). It is the label of `shutup_and_run_refusals_total`. The bodies below leave it out.

From 0.2.36 a `429` or `503` refusal also has the header `Retry-After`, in seconds: when to send that task to this machine again. 15 for a full machine or a busy `concurrency_key`, 30 for committed memory, 60 for low memory or an active user, 600 for low disk, 300 for a pause, a lending window, safety or a missing authorization. It is a hint, not a promise: a slot may free sooner. Other refusals have none.

| Status | Body | Meaning | What the orchestrator does |
| --- | --- | --- | --- |
| `202` | [JobResult](#jobresult), `status` `running` | Accepted. A slot is taken and the row is stored. | Keep `id`. Wait for the callback. |
| `200` | JobResult of the earlier job, with `logs` (0.4.11) | This `job_key` is already in this machine's history. `logs` has the last lines it printed. Nothing new starts, whatever the rest of this request said. | Treat as accepted. Read `status` and `reason`: the job may already have ended, or failed. |
| `400` | `{"error":"invalid JSON"}` | The body is not JSON, is not an object, has an unknown field, lacks `image`, or a field has the wrong type. | Fix the request. Do not retry it. |
| `400` | `{"error":"memory is not a size: write \"2g\", ..."}`, `{"error":"memory 2 has no unit, and is bytes: did you mean \"2g\"?"}`, `{"error":"memory of 524288 bytes is below the 6 MiB a job needs. ..."}` | 0.4.13. A `memory` or `shm` that is no size (before, `invalid JSON`), or a `memory` in which nothing starts (before, `202` and then `start_failed`). `"2"` is 2 bytes. | Write the unit. |
| `400` | `{"error":"<what>"}` | A field is out of range. The messages are listed below. | Fix the request. |
| `401` | `{"error":"unauthorized"}`, header `WWW-Authenticate: Bearer` | Missing or wrong token. It counts toward a ban. | Stop. Fix the token before the third try. |
| `403` | empty | This address is banned: 3 wrong tokens (`auth_failures`) ban it for 48 hours (`ban_hours`). The right token does not help until it expires or is lifted on the machine with `shutup-and-run bans lift <ip>`. | Stop. |
| `403` | `{"error":"image is not allowlisted"}` | | Fix the image or the machine's allowlist. |
| `413` | plain text | The body is over 64 KiB. | Fix the request. |
| `429` | `{"error":"no free slots","slots_total":2,"slots_used":2,"slots_free":0}` | Full. Nothing was stored, the `job_key` included. | Try the next machine, or this one later. |
| `429` | `{"error":"concurrency key busy","code":"CONCURRENCY_KEY_BUSY","concurrency_key":"account-0001","running":2,"limit":2}` | `max_jobs_per_key` jobs with this `concurrency_key` have not ended on this machine (0.2.34). Nothing was stored, the `job_key` included. | Put it back in your queue; send it when one of that key ends. |
| `429` | `{"code":"FILES_IN_USE","reason":"files_in_use","robot":"ACME-VM01-INVOICES-SR","job":"..."}`, with `error` | 1.1.0. Another job with `files` of the same robot has not ended on this server (`job`). Nothing was stored, the `job_key` included. | This one later, on this same server: its files are here. |
| `503` | `{"error":"draining","draining":true}` | Draining for maintenance. Nothing was stored. | Try the next machine. |
| `503` | `{"error":"insufficient resources","resource":"memory","free_bytes":536870912,"needed_bytes":2147483648}` | The machine is short of memory or disk right now (`resource` is `memory` or `disk`). Nothing was stored, the `job_key` included. It clears by itself. | Try the next machine, or this one later. |
| `503` | `{"error":"memory committed","code":"JOBS_MEMORY_COMMITTED","committed_bytes":4294967296,"quota_bytes":7516192768,"needed_bytes":4294967296}` | A shared PC (`resource_profile` `shared-pc`) or a server (`server`, 0.2.34) where the memory limits of the jobs that have not ended, plus this one's, are more than its jobs may commit together: its memory (on Windows, the WSL2 VM's) less `min_free_memory`. However much is free now: a job that has just started uses little of its limit. Nothing was stored, the `job_key` included. It clears when one of them ends. Since 0.4.9 a job on a Linux server counts for what its task usually uses, not for its whole limit ([Live server capacity](#live-server-capacity)). A job whose limit alone is more than that is a `400` instead. | Try the next machine, or this one later. |
| `503` | `{"error":"user active","idle_secs":12,"needed_secs":300}` | A Windows PC with `min_idle_secs` set, and its owner is using it. Nothing was stored, the `job_key` included. It clears by itself. | Try the next machine, or this one later. |
| `503` | `{"error":"not lending now","code":"OUTSIDE_LEND_HOURS","detail":"outside lend_hours mon-fri 19-07 (now wed 14:05)"}` | The machine does not lend itself now: outside its `lend_hours` (`OUTSIDE_LEND_HOURS`), a Windows PC on its battery below 60% (`BATTERY_LOW`), a person at the PC presenting or with a program in full screen (`USER_PRESENTING`), or a Windows PC on a metered network (`METERED_NETWORK`). Nothing was stored, the `job_key` included. It clears by itself. | Try the next machine, or this one later. |
| `503` | `{"error":"blocked for safety","code":"SAFETY_BLOCKED","reasons":[{"code":"SAFETY_MEMORY_CRITICAL","level":"blocked","detail":"this PC: 600 MiB of 5.0 GiB available"}]}` | A shared PC (`resource_profile` `shared-pc`) in a critical state: memory, disk or processor at a critical level, a reading the worker could not take, or three jobs killed for memory in half an hour (`SAFETY_OOM_BREAKER`, a 15 minute pause). Nothing was stored, the `job_key` included. It clears by itself, and nothing a caller or the owner does lifts it sooner. | Try the next machine, or this one later. After `SAFETY_OOM_BREAKER`, send work that needs less memory, or give it more. |
| `503` | `{"error":"authorization required","code":"AUTHORIZATION_REQUIRED","notice_version":1,"reasons":[{"code":"SAFETY_SMALL_MACHINE","level":"warning","detail":"this PC: 2 processors, 5.0 GiB of memory"}]}` | A shared PC where running a job is a risk for its owner, and the owner has not agreed to it. Nothing was stored. Only a person at that computer can agree, on its local page or in a terminal, or whoever installs it can record, at the machine, the consent its owner gave in the contract (`--owner-consent`); no request field, token, config key or route does. | Try the next machine. Do not retry in a loop: it stays until a person acts. Tell whoever is responsible for that PC. |
| `502` | `{"error":"docker is unavailable"}` | The Docker daemon did not answer. | Try the next machine. Tell a person. |
| `502` | `{"error":"job history is unavailable"}` | The SQLite file could not be read or written. | Same. |
| `409` | `{"error":"managed mode","code":"MANAGED_MODE"}` | The machine is in managed mode: it runs containers defined on it and takes no job from outside, by push or by poll. Nothing was stored, the `job_key` included. It stays until a person at the machine turns managed mode off. | Try the next machine. Do not retry this one in a loop. |
| `409` | `{"error":"this server already has 4 repeats, one per slot: stop one first","code":"REPEATS_FULL","limit":4}` | 0.2.60. A push with `repeat` (`after_secs`) to a server that keeps `max_slots` such repeats already; with `repeat.cron` (0.3.1), one that keeps 200 schedules (`"this server already has 200 scheduled repeats: stop one first"`). Nothing was stored. | Stop one (`DELETE /v1/repeats/{id}`) or push it without `repeat`. |
| `409` | `{"code":"FILES_OFF","reason":"files_off"}`, with `error` | 1.1.0. `files` on a server with robots' files off. | Turn it on, on the panel (1.3.0), or leave `files` out. |
| `409` | `{"code":"FILES_FULL","reason":"files_full","used_bytes":21474836480,"limit_bytes":21474836480}`, with `error` | 1.1.0. The robots of this server keep as much as it allows. Nothing was stored. | Tell a person: files are to be deleted, or the limit raised, at that server. |
| `409` | `{"error":"image not present","code":"IMAGE_NOT_PRESENT","image":"ghcr.io/you/worker:1.4.2"}` | 0.2.35. The machine has `pull_policy` `never` (a server's default) and this image is not on it: nothing is pulled for a job. Nothing was stored, the `job_key` included. A Docker that does not answer is the `502` above (0.2.64; before, this `409`). | Prepare it (`POST /v1/images/pull`, [section 7](#7-other-routes)) and send the job again once it is `ready`, or try the next machine. |

A request is checked in this order, and the first failure answers: ban, token, body size, JSON shape, `image` name, allowlist, `timeout_secs`, `env`, `command`, `job_key`, `concurrency_key`, `callback_url`, `cpu`, `memory`, the image on the machine (`pull_policy` `never`), managed mode, drain, `job_key` lookup, slots, `concurrency_key` count, safety block, owner's authorization, a memory limit above what the machine commits to all its jobs (`400`), free memory and disk, memory committed to jobs, idle time. Two consequences: a draining machine answers `503` even for a `job_key` it already holds, and a repeat of a known `job_key` with an invalid body is a `400`.

The `400` messages: `invalid image name`, `timeout_secs must be greater than zero`, `timeout_secs <n> is above the maximum <max>`, `env accepts at most 128 variables`, `invalid environment variable: <name>`, `invalid value for <name>`, `command accepts at most 32 arguments`, `invalid command argument`, `job_key must be 1-200 characters of letters, digits, '.', '_', ':' or '-'`, `concurrency_key must be 1-200 characters of letters, digits, '.', '_', ':' or '-'`, `callback_url is invalid`, `callback_url must be http or https`, `cpu must be a number between 0 and 128`, `cpu is invalid`, `cpu <n> is above this machine's limit of <max> per job`, `memory <bytes> is above this machine's limit of <max> bytes per job`. Match on the status, not on the text.

### A job that comes back by itself: `repeat` (0.2.60)

On a server, a push may say when to run the same job again, with no orchestrator in between ([examples/job-request.repeat.json](schemas/examples/job-request.repeat.json)):

```json
{
  "image": "ghcr.io/you/worker:1.4.2",
  "job_key": "queue-x-copy-1",
  "env": {"QUEUE_URL": "https://queue.example.com/system-x"},
  "repeat": {"after_secs": 120, "night_hours": "23-04", "night_after_secs": 900, "yield": true}
}
```

- The first run is admitted like any push, with the same answers. Refused, nothing is stored and nothing repeats.
- When a run ends, for any reason (exit 0 or not, a timeout, a cancel with `DELETE /v1/jobs/{id}`), the server starts the same request again `after_secs` later (30 to 86400), or `night_after_secs` later when the run ended inside `night_hours` (windows written as `lend_hours`, `23-04`, read on the server's clock), plus up to a fifth more at random, so two repeats pushed together drift apart. A run whose container could not even be created (`start_failed`) waits 30 seconds instead, doubling to 15 minutes, until one starts.
- A repeat due again with no free slot waits, and is owed the next one: while one waits, a push is `429` `no_slots` with `"repeats_waiting":N` in its body, and `/health`'s `slots_free` leaves those slots out. A run of a repeat passes every other check of a push (memory, `concurrency_key`, a pause): a refusal is tried again every 10 seconds, and `GET /v1/repeats` says why in `note`. A paused server starts none.
- **`yield` (0.2.63): giving its turn.** A repeat with `"yield": true` may give its slot to pushes. It does so when it is due, its last run ended by itself (`reason` `exited`) in under 90 seconds, and the server refused a push `429` `no_slots` in the last 5 minutes (kept in memory; a restart forgets it). It then does not start: its `state` is `yielding`, it is not counted in `repeats_waiting`, and `slots_free` counts its slot. The push that takes that slot holds its turn (`state` `lent`, `lent_to` the job's id); when that job ends, for any reason, the repeat is owed the next slot again and runs once before it may give its turn again. If no push comes, it starts when 5 minutes have passed since the last refusal. A run that lasted 90 seconds or more, a timeout, a cancel and a start failure never give the turn. Nothing that runs is stopped. Without `yield` (the default) nothing of this applies. A server before 0.2.63 refuses the field (`400`, unknown field).
- **`runs_today` (0.3.0)** in a repeat ([`$defs/repeat`](schemas/job-result.schema.json)): its runs started since midnight on the server's clock, the clock of `night_hours`; back to 0 each day. `runs` still counts every run since the repeat was made.
- **Start now (0.2.63):** `POST /v1/repeats/{id}/run` ends the wait of a repeat, whatever it was (`interval`, `backoff`, `yielding`, `lent`): it is due now, owed the next slot before any push, and does not give its turn before it runs. Nothing that runs is stopped: a repeat whose run has not ended is `409` `REPEAT_RUNNING`.
- Two copies of one job are two pushes, each with its own `job_key` and its own repeat.
- `job_key` names the repeat, not a run: the runs have none. Sent again while the repeat lives, it answers `200` with the repeat ([`$defs/repeat`](schemas/job-result.schema.json)) and starts nothing, even with another `env` or `repeat`: to change one (a password that rotates, another image), edit it in place (`PATCH /v1/repeats/{id}`, [below](#edit-an-existing-repeats-environment-033)), at its next run or now; stopping it (`DELETE /v1/repeats/{id}`) and pushing it again also works, with a new id and history. Once it is stopped the key is free.
- Each run is its own job: its own `id`, row, time limit and callback (`callback_url` is the request's).
- `202` is a JobResult of the first run plus `repeat_id` and `repeat`.
- At most `max_slots` repeats per server: one more is `409` `REPEATS_FULL`.
- The server keeps the request, env included, in its history (root, mode 600) while the repeat lives. It never shows or logs it; `DELETE /v1/repeats/{id}` deletes it.

- **`paused` (0.4.14):** beside `repeat`, `"paused": true` keeps the repeat and starts nothing ([examples/job-request.paused.json](schemas/examples/job-request.paused.json)). It is checked like a push that starts (the request, the allowlist, the image there, its memory, the limit of repeats) and answers `201` with the repeat, `state` `paused`, until it is [resumed](#automation-management-033). A server before 0.4.14 refuses the field (`400`), so nothing starts there by mistake.
- **To another server (0.4.14):** `GET /v1/repeats/{id}/request` answers the repeat as a push would make it again ([example](schemas/examples/repeat-request.json)). To move one with no moment in which both run: push that request there with `paused`, pause the one here at the `revision` you read, wait for its run to end (`active` false), resume the copy, and `DELETE` the one here. The panel's **Move** does this.

### A job at set times: `repeat.cron` (0.3.1)

A repeat may say *when* it runs instead of how long it waits ([examples/job-request.cron.json](schemas/examples/job-request.cron.json)):

```json
{
  "image": "ghcr.io/you/worker:1.4.2",
  "job_key": "nightly-report",
  "env": {"QUEUE_URL": "https://queue.example.com/system-x"},
  "repeat": {"cron": "0 22 * * 1-5"}
}
```

- **Nothing starts at the push, and no slot is taken until its time.** The push is checked like any (the request, the allowlist, the image on the server under `pull_policy` `never`) and answers `201` with the repeat ([`$defs/repeat`](schemas/job-result.schema.json)): `runs` 0, `state` `interval`, `next_at` its first time. Between its times the server's slots are the pushes' and the other schedules'.
- **At its time the next free slot is reserved for it**, as for a repeat due again: `state` `waiting`, counted in `repeats_waiting`, and a push is `429` `no_slots` until it starts. Its run passes every other check of a push; a refusal is tried again every 10 seconds.
- **After a run ends it waits for the schedule's next time after that end.** The times a run went past are not made up: never two runs of one schedule at once. No jitter. A start failure waits as any repeat's (30 seconds, doubling to 15 minutes).
- **A time missed while the server was not running** is made up when it comes back within an hour of it, and skipped after, to the next time (`note` says so): a night's job does not run at noon because the server was off at night.
- **The expression**: five fields, `minute hour day-of-month month day-of-week`, each `*`, a number, a range `a-b`, a list `a,b`, a step `/n` of any of those (`*/15`, `22-23,0-5`, `10/20`); months and days may be named (`jan`, `mon`); Sunday is 0 or 7; when both day fields are restricted a day matches either. `@hourly`, `@daily` (`@midnight`), `@weekly`, `@monthly`, `@yearly` (`@annually`). Seconds, years, `L`, `W`, `#` and `?` are refused (`400`), never guessed; so is a date that never comes (`0 0 30 2 *`). At most 100 characters.
- **The server's clock**, as `night_hours`: `GET /health` says its offset from UTC now (`utc_offset_secs`). A Linux server often runs on UTC: `0 22 * * *` there is 19:00 in Brasília.
- `after_secs`, `night_hours`, `night_after_secs` and `yield` do not go with `cron` (`400`).
- Schedules are not held to one per slot: a server keeps up to 200 of them besides its `max_slots` repeats with a wait. `/health` and `GET /v1/repeats` say how many (`repeats_scheduled`, `scheduled`, `scheduled_limit`).
- Everything else is a repeat's: `job_key` names it, `POST /v1/repeats/{id}/run` runs it once now, `DELETE /v1/repeats/{id}` stops it, and its request lives only in the history. A server before 0.3.1 refuses `cron` (`400`, unknown field).

### Resource limits of a machine

A machine may cap what one job gets (`max_job_cpus`, `max_job_memory`) and refuse to start a job while it is short of memory or disk (`min_free_memory`, `min_free_disk`). The `shared-pc` profile sets all four, and is the default on Windows: 1 CPU and `1.5g` per job, and a new job needs `1.5g` of memory and `5g` of disk free. On a machine (on Windows, the WSL2 VM) with under 3 GiB, the two memory figures are half of what it has. A job may name less (`"memory": "1.2g"`) and gets what it named. A Linux machine has none of this unless its config asks for it.

- A job that names no `cpu` or `memory` gets the machine's limit. Every container on such a machine runs limited.
- A job that names more than the limit is a `400`, on a push and on a polled task alike. It is not cut down silently: the sender should know the machine is smaller than it thought.
- Short of memory or disk, a push gets the `503` above, and a pull worker **does not poll**, the same as when it has no free slot. A task is never asked for and then dropped for lack of memory.
- Under `shared-pc` the limits of the jobs that have not ended add up, and with this one's they may not pass the machine's memory less `min_free_memory`: on a 4 GiB machine with the defaults, one job of `1.5g` at a time, whatever `max_slots` says. Two jobs that each fit what is free now can be more than that together, since a job that has just started uses little of its limit. The second gets `503` `memory committed`, and a pull worker with a job running does not poll while a task of `max_job_memory` would not fit beside it.
- The `server` profile (0.2.34, Linux, asked for by name: `resource_profile = "server"`) is a machine that only runs jobs: 1 CPU, `1.5g` and a `1g` `/dev/shm` per job, a new job needs `10g` of disk and a sixteenth of the memory (2 to 8 GiB; 1 GiB on a machine of up to 8, 0.4.9) left over, what each job reserves adds up as on a shared PC, and at most `max_starting` (5) jobs start at once. A job over that last number is still `202`: it holds its slot and waits its turn before its pull, and its `timeout_secs` counts from its own start. No safety assessment and no owner's consent apply. See [SERVER.md](SERVER.md).
- The limits are not in the poll body. An orchestrator that serves shared PCs sends tasks that fit the defaults, or names `cpu` and `memory` at or below them.

### Acceptance is not a started container

`202` is answered in milliseconds, before the image is pulled. It means: this machine took the job, holds a slot for it, and will report its end. It does not mean the image exists, that the pull will succeed, or that the container will start.

If the pull or the start fails, the job ends with `reason` `start_failed` and `exit_code` `null`, and the callback is sent. That is not an HTTP error on the push, which was answered long before. A caller that needs to know reads the callback or `GET /v1/jobs/{id}`.

### JobResult

```json
{"id":"5f479abd3087cf193ed4c1da8460784d","status":"running","image":"ghcr.io/you/worker:1.4.2","job_key":"case-0001-attempt-1","started_at":1700000000,"ended_at":null,"exit_code":null,"reason":null,"duration_secs":null}
```

| Field | Type | |
| --- | --- | --- |
| `id` | string, 32 lowercase hex | Chosen by the runner. Unique on that machine. The container is named `shutup-and-run-<id>`. |
| `status` | `running` or `exited` | `running` from acceptance, the pull included, until the end is recorded. |
| `image` | string | As requested. |
| `job_key` | string or `null` | As requested. |
| `started_at` | integer | Unix seconds, UTC. When the job was accepted, before the pull. |
| `ended_at` | integer or `null` | Unix seconds, UTC. |
| `exit_code` | integer or `null` | The container's exit code. `137` after a timeout kill. `null` while running, after `start_failed`, and for an `interrupted` job whose container was gone. |
| `reason` | `exited`, `timeout_kill`, `start_failed`, `interrupted`, `launcher_kill`, or `null` | `null` while running. `launcher_kill` is a cancel (0.2.34). |
| `duration_secs` | integer or `null` | `ended_at - started_at`. It includes the pull. |

All nine keys are always present. `"oom_killed": true` is added only when Docker recorded that the kernel killed a process of the container for memory: the job reached its memory limit. It is never `false`: a job that was not killed for memory, a plain `SIGKILL` with `exit_code` 137 included, does not carry the key. `reason` stays `exited`. The same work with the same `memory` will most likely end the same way, so change one of the two before sending it again.

`GET /v1/jobs/{id}` returns the same object, for as long as the row is in the history (`history_days`, 30 by default), across restarts. `?logs=true` adds `logs`, the last `log_lines` (200) lines the container printed, or one line saying why the start failed. `?logs=all` (0.4.11) adds all that is kept instead, at most 256 KiB, and `logs_from`: `file` (the job ended; kept 7 days), `job` (it runs) or `history` (the last lines only). An older runner answers `?logs=all` without `logs`. An unknown id is `404` `{"id":"<id>","status":"not_found"}`. There is no lookup by `job_key` other than pushing the same key again. The jobs that have not ended are listed by `GET /v1/jobs?state=running`, and one is canceled by `DELETE /v1/jobs/{id}` (both 0.2.34, [section 7](#7-other-routes)); the ones that ended last, by `GET /v1/jobs?state=ended` (0.2.38).

### Examples

curl:

```bash
curl -sk -X POST "https://203.0.113.10:8787/v1/jobs" -H "Authorization: Bearer $SAR_TOKEN" -H 'Content-Type: application/json' -d @docs/schemas/examples/job-request.full.json -w '\n%{http_code}\n'
```

Python, standard library only, with the certificate pinned:

```python
import hashlib, json, ssl, urllib.error, urllib.request

RUNNER = "https://203.0.113.10:8787"
TOKEN = "REPLACE_WITH_RUNNER_TOKEN"
FINGERPRINT = "REPLACE_WITH_SHA256_FINGERPRINT"  # as the installer printed it, AA:BB:...

def push(job: dict) -> tuple[int, dict]:
    ctx = ssl.create_default_context()
    ctx.check_hostname = False
    ctx.verify_mode = ssl.CERT_NONE  # the pin below is the check
    req = urllib.request.Request(
        f"{RUNNER}/v1/jobs",
        data=json.dumps(job).encode(),
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
        method="POST",
    )
    opener = urllib.request.build_opener(PinnedHTTPS(ctx))
    try:
        with opener.open(req, timeout=20) as resp:
            return resp.status, json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as err:
        body = err.read()
        return err.code, (json.loads(body) if body.startswith(b"{") else {})

class PinnedHTTPS(urllib.request.HTTPSHandler):
    def __init__(self, ctx):
        super().__init__(context=ctx)
        self._ctx = ctx

    def https_open(self, req):
        import http.client

        class Conn(http.client.HTTPSConnection):
            def connect(conn):
                super().connect()
                seen = hashlib.sha256(conn.sock.getpeercert(binary_form=True)).hexdigest()
                if seen != FINGERPRINT.replace(":", "").lower():
                    raise ssl.SSLError("certificate fingerprint does not match")

        return self.do_open(Conn, req, context=self._ctx)

status, job = push({"image": "ghcr.io/nailtongomes/shutup-and-run-smoke", "job_key": "smoke-001", "timeout_secs": 120})
if status in (200, 202):
    print("accepted", job["id"])
elif status in (429, 503):
    print("try the next machine")
else:
    print("refused", status, job.get("error"))
```

n8n, an HTTP Request node. Paste it onto a canvas. The full workflow is [examples/n8n/push-to-linux.json](../examples/n8n/push-to-linux.json):

```json
{
  "nodes": [
    {
      "name": "POST /v1/jobs",
      "type": "n8n-nodes-base.httpRequest",
      "typeVersion": 4.2,
      "position": [440, 0],
      "retryOnFail": true,
      "maxTries": 3,
      "waitBetweenTries": 2000,
      "onError": "continueRegularOutput",
      "parameters": {
        "method": "POST",
        "url": "https://203.0.113.10:8787/v1/jobs",
        "sendHeaders": true,
        "headerParameters": {
          "parameters": [{ "name": "Authorization", "value": "Bearer REPLACE_WITH_RUNNER_TOKEN" }]
        },
        "sendBody": true,
        "specifyBody": "json",
        "jsonBody": "={{ JSON.stringify({ image: 'ghcr.io/nailtongomes/shutup-and-run-smoke', job_key: 'smoke-' + $execution.id, timeout_secs: 120, callback_url: 'https://n8n.example.com/webhook/n3-callback?secret=REPLACE_WITH_CALLBACK_SECRET' }) }}",
        "options": {
          "allowUnauthorizedCerts": true,
          "timeout": 20000,
          "response": { "response": { "fullResponse": true, "neverError": true } }
        }
      }
    }
  ],
  "connections": {}
}
```

`neverError` and `fullResponse` put `statusCode` in the node's output, so `429` and `503` can be routed to the next machine. `retryOnFail` is safe only because the body has a `job_key`.

## 3. Poll

For a machine the orchestrator cannot reach. The machine's config names one URL, `poll_url`, and the machine asks it for work. The orchestrator exposes that URL, for example `POST https://n8n.example.com/webhook/n3-worker-poll`.

### The request

```http
POST /webhook/n3-worker-poll HTTP/1.1
Host: n8n.example.com
Authorization: Bearer <poll-token>
Accept: application/json
Content-Type: application/json

{"worker":"DESK-07","os":"windows","arch":"x86_64","version":"0.2.4","max_slots":1,"free_slots":1,"cpus":4,"memory_bytes":4110753792}
```

| Field | Type | |
| --- | --- | --- |
| `worker` | string, 1 to 64 printable ASCII, no space, `"` or `\` | The machine's `worker_name`. Default: its hostname; on Windows, the computer name. |
| `os` | string, same limits | `worker_os`. `linux` by default. The Windows install writes `windows`. |
| `arch` | string | `x86_64`, `aarch64`. |
| `version` | string | The runner's version, such as `0.2.4`. |
| `max_slots` | integer, 1 to 256 | Containers the machine runs at once. |
| `free_slots` | integer, 1 to `max_slots` | Free when the poll was sent. Never `0` in a poll for work: a full machine does not poll. Neither does one that is short of memory or disk. `0` only in the [probe](#the-probe-of-config-check). |
| `cpus` | integer or `null` | What the process sees. On Windows that is the WSL2 VM. |
| `memory_bytes` | integer or `null` | Same. |

All eight keys are always present. There is no address, token, config or job history in the body, and there will not be: read the machine's address from the connection. Behind proxies, prefer `CF-Connecting-IP` (set by Cloudflare), then `X-Real-IP`, then the first entry of `X-Forwarded-For`, and trust each only when your own edge sets it.

**The query is pairing, not approval.** The poll URL in a machine's config may carry a query, for example `https://api.example/poll?cpf=00000000000` or `?email=...&chave=...`, set with `config set poll_url`, `wsl install --poll-url` or the local page. The worker sends the URL as it is, query included, on every poll. Use it to pair or filter: which person, account or queue this machine belongs to. It proves nothing, because the person at the machine typed it. Approval stays with the token: a known `cpf` on an unknown or unapproved token still gets `403`, `401` or `204`, never a task. The worker treats the values as private: they print as `***` in `config show`, `doctor --report`, the page, `status` and the logs (`config get poll_url --reveal` shows them).

**Authentication.** `Authorization: Bearer <poll-token>` is sent when the machine has `SHUTUP_AND_RUN_POLL_TOKEN` (at least 16 characters, no whitespace). Without it there is no `Authorization` header at all. The token is the machine's identity. `worker` is a name the machine chose for itself and proves nothing.

**The server decides which machines get work.** A Windows worker installed without a token makes a random one and starts polling with it. The poll URL has never seen it. The rule for the server:

- An unknown token is a pending machine. Record it (a hash of the token, what the body says, the address of the connection) and answer `403` or `401`, or `204`.
- Never answer an unknown or unapproved token with a task, an image name, a manifest URL or a secret.
- Approve a machine by hand, or by a rule of your own. Retire one by no longer serving its token.
- Limit how many pending records one address can create. Anyone who knows the URL can make them.

There is no register call. Enrollment is this: the first poll with a new token.

#### The probe of `config check`

`shutup-and-run config check` asks the poll URL once, to tell a wrong path from a poll endpoint. That request is the poll body with `free_slots: 0` and **no `Authorization` header**. Answer it like any request without a token: `401`, `403` or `204`. Never with a task; the worker would not run it. A `404`, `405` or `5xx` is reported to the person as `POLL_HTTP_ERROR`, and `429` as `POLL_RATE_LIMITED`. The probe does not create a pending machine: it has no token.

#### Internet discovery

A PC that lends its internet connection (docs/INTERNET.md) asks a URL of yours once where your relay is, when the person at the PC turns it on with `shutup-and-run internet on --discover URL` (the install lines: `SHUTUP_AND_RUN_LEND_INTERNET=1` with `SHUTUP_AND_RUN_POLL_URL`). The poll URL serves; the body tells it from a poll:

```json
{"worker": "DESK-07", "os": "windows", "arch": "x86_64", "version": "0.2.28", "lend": "internet"}
```

`os` is `windows`, `linux`, or `android` for a phone in Termux (0.2.30; its `worker` is `phone` unless `HOSTNAME` is set there). It comes with `Authorization: Bearer <SHUTUP_AND_RUN_POLL_TOKEN>` when that is set at the PC, and none otherwise. Answer `200` with where the PC dials in, and best the login you chose for it, so its tasks can use it without anything coming back from the PC:

```json
{"relay": "relay.example.com:7000", "tls": true, "token": "example-relay-token-123", "login": "pc-desk-07:example-password-0123"}
```

`relay` is required; `tls` is `true` when your relay has a certificate (0.2.46: the PC then checks it, against the authorities Mozilla trusts, or `pin`, the SHA-256 of a self-signed one, and never dials the relay in the clear), and left out for a relay run with `--plain`; `token` when your relay asks for one (the PCs' token, never the operator's); `login` is `ID:PASSWORD` (the password 16 to 128 letters, digits, `-`, `_` or `.`), and without it the PC makes its own. Any other status, or an empty body, and `internet on` fails with nothing changed. A flag the person gave (`--token`, `--login`) wins over the answer. It is asked once per `internet on`, never on a schedule, and the answer never turns sharing on by itself: the person's command did. Schemas: `internet-discovery-request.schema.json`, `internet-discovery-response.schema.json`.

### The answers

| Status | Body | The worker |
| --- | --- | --- |
| `204` | none | Nothing to do. Asks again after `poll_interval_secs`. |
| `200` | empty, or only whitespace | Nothing to do. |
| `200` | `null` | Nothing to do. |
| `200` | `{}` | Nothing to do. |
| `200` | `{"task": null}` | Nothing to do. |
| `200` | `{"manifest_url": null}` | Nothing to do. |
| `200` | `{"task": <JobRequest>}` | Validates the task and launches it. |
| `200` | `<JobRequest>`, bare | The same. |
| `200` | `{"manifest_url": "https://..."}` | Fetches the manifest, [section 4](#4-manifest), then validates and launches. |
| `401`, `403` | ignored | "Not approved". Starts nothing, even if the body holds a task. Logs it and backs off. |
| anything else | ignored | An error. Logs it and backs off. That includes `201`, every `3xx` (redirects are not followed), `429` and `5xx`. |

A direct job:

```json
{
  "task": {
    "image": "ghcr.io/nailtongomes/shutup-and-run-smoke",
    "job_key": "smoke-001",
    "timeout_secs": 120
  }
}
```

A manifest reference:

```json
{
  "manifest_url": "https://example.com/manifests/smoke-001.json"
}
```

`{"task": ...}` and `{"manifest_url": ...}` must be the only key in the object. `{"task": {...}, "lease": "abc"}` is rejected whole. One task per poll: there is no array form, and `free_slots: 3` still gets one.

A `200` body that is none of the forms above (not JSON, an array, a task with an unknown field, a bad `manifest_url`) is **dropped**: the worker logs `poll task rejected`, starts nothing, and asks again after the normal interval. The server is not told. The same happens when the task is well formed and the machine then refuses it, for the reasons a push gets `400`, `403`, `429` or `503`. That includes a task whose `cpu` or `memory` is above the machine's limit.

### Timing and limits

| | |
| --- | --- |
| Interval | `poll_interval_secs`, default 30, 30 to 3600. Counted from the end of one poll to the start of the next. A worker of 0.2.8 or newer never polls more often than every 30 seconds, whatever its config says: an idle machine sends at most two polls a minute. From 0.2.9 a machine also polls right after each job ends, so the rate of polls of a busy machine is the rate at which you hand it tasks: answer `204` to slow it to the interval, or `429` to make it back off. Older workers could be set as low as 1. Rate limiting is still the server's job. |
| When no poll is sent | While every slot is busy, and while the machine is draining (paused from its status page, or by `POST /v1/drain`). The server sees silence, the same as from a machine that is off. |
| After a task was launched | The next poll is one interval later, if a slot is still free. A machine with 4 slots fills them in four polls. |
| After a job ends (0.2.9) | The worker polls at once, about one second after a container that ran has exited, when a slot is free and the machine is not paused or short of memory or disk. It does not wait for the interval, so a queue drains one task after another. That poll is an ordinary one: `204` (or any "nothing to do") is followed by the whole interval again, so an empty queue is never asked in a loop. A job whose container never started (the image could not be pulled) does not trigger it. While the worker is backing off after an error, `429` included, the end of a job does not shorten the wait. |
| Request timeout | 10 seconds for the whole exchange, body included. A slow answer is an error. |
| Errors | Connection failure, timeout, an answer over 64 KiB, or a status that is not `200` or `204`. The wait doubles after each one, up to 300 seconds (or the interval, when that is longer), and returns to the interval after the next answer that is not an error. There is no jitter. |
| Dropped task | Not an error: no backoff. |
| Answer size | At most 64 KiB. |
| Redirects | Never followed, for the poll, the manifest or the callback. |
| TLS | An `https` poll URL must present a certificate from a public authority. The worker trusts the bundled Mozilla roots, not the machine's certificate store, so a private or self-signed authority fails. `http` is accepted and sends the token in clear text. |
| URL | `http` or `https`, with a host, at most 2048 bytes, and no `user:password@`. |

## 4. Manifest

A manifest is a `JobRequest` the worker fetches. The poll answer carries only its URL, so the poll endpoint can stay small and the job can live somewhere else: a queue's own API, object storage with a signed URL.

```text
worker --POST poll_url--------------------> {"manifest_url": "https://example.com/manifests/smoke-001.json"}
worker --GET  https://example.com/manifests/smoke-001.json--> {"image": "...", "job_key": "smoke-001", ...}
```

| | |
| --- | --- |
| Method | `GET`, once per poll answer, with `Accept: application/json` and no body. |
| URL | `http` or `https`, with a host, at most 2048 bytes, no whitespace, no `user:password@`. A query string is fine, so a signed URL works. |
| Expected answer | Status `200` exactly, and a body that is a `JobRequest`, bare or as `{"task": <JobRequest>}`. See [manifest.schema.json](schemas/manifest.schema.json). |
| Authentication | The poll token is sent as `Authorization: Bearer` **only when the manifest has the same scheme, host and port as `poll_url`**. To any other origin the request carries no credentials. A private manifest is served from the poll URL's own origin, or behind a secret in its URL. |
| Size | At most 64 KiB. |
| Redirects | Not followed. A `3xx` is a failure. |
| Timeout | 10 seconds. |
| Nesting | **A manifest cannot name another manifest.** `{"manifest_url": ...}` in a manifest body is rejected. There is one hop, never a chain. |
| Empty | A manifest that is empty, `null`, `{}` or `{"task": null}` is a failure: the poll said there was work. |
| On failure | Nothing runs and nothing is stored, the `job_key` included. The worker logs `manifest rejected` and polls again after the normal interval, with no backoff. The server is not told. |

After the fetch a manifest is treated exactly like a task that came inline: the same validation, the same allowlist rule, the same `job_key`.

The runner does not interpret anything else at that URL. It will not read a Kestra flow, a YAML file, a list of steps or a script. One JSON object, one container.

## 5. Callback

When a job that has a `callback_url` ends, the runner sends one request:

```http
POST /webhook/n3-callback/REPLACE_WITH_CALLBACK_SECRET HTTP/1.1
Host: n8n.example.com
Content-Type: application/json

{"id":"5f479abd3087cf193ed4c1da8460784d","job_key":"case-0001-attempt-1","image":"ghcr.io/you/worker:1.4.2","status":"exited","exit_code":0,"reason":"exited","started_at":1700000000,"ended_at":1700000042,"duration_secs":42}
```

The body is the [JobResult](#jobresult) of a job that has ended: the same nine keys, `status` always `exited`, `ended_at`, `reason` and `duration_secs` never `null`, and never `logs`.

| `reason` | `exit_code` | What happened |
| --- | --- | --- |
| `exited` | the container's | The container ended by itself. `0` is the image's own idea of success. |
| `exited` | not `0`, often `137` | The runner saw the container end that way: the image's own failure, `docker kill`, the kernel out of memory. |
| `interrupted` | `null`, or not `0` (often `137`, `143` or `255`) | Something stopped under the job and the runner cannot say how it ended: the PC was shut down, signed out or lost power, WSL or Docker stopped, or the runner itself was not running. Either the container was gone (`null`), or it was found stopped with that code when the runner started again. Whether the work was done is unknown. **The runner does not start it again**: the orchestrator decides. |
| `timeout_kill` | `137` | SIGTERM at `timeout_secs`, SIGKILL 10 seconds later. 137 even when the job exited on SIGTERM. |
| `start_failed` | `null` | The image could not be pulled, or the container could not be started. Nothing ran. |
| `launcher_kill` | `137`, or `null` | Canceled (0.2.34): `DELETE /v1/jobs/{id}`, or a person at the machine. SIGTERM, SIGKILL 10 seconds later, 137 whatever the job answered; `null` when it was canceled before its container started. |

**Delivery.** Best effort: the runner tries for an hour and then gives up, and it never reconciles what it ran with the orchestrator.

- The job finds the same URL in its env, as `CALLBACK_URL` (0.4.11), unless its `env` names one of its own: it may send what it found there. The runner still sends its one body when the job ends, so tell the two apart by `status`, which the runner's always has.
- The callback of a small script the web panel sent has one key more, `run` (0.4.12): `{"id": ..., "job_key": ...}`, the ones `POST /api/run` answered with. Its own `id` and `job_key` are the server's: `job_key` there starts with `run:` and the key's id. No other callback has it.
- No header is added: no `Authorization`, no signature. Authenticate the callback with a secret in the URL, in the path or the query, and treat the URL as a credential.
- Any `2xx` is success. Anything else, a `3xx` included, is a failed try.
- Three tries: at once, 0.2 seconds after the first fails, 0.4 seconds after the second. Each waits at most 5 seconds for an answer.
- A callback that got no `2xx` is kept as pending in the job history and sent again, the same body, once a minute for one hour after the job ended (0.2.11). That survives a restart of the runner and of the machine. After the hour the runner gives up, and its status page counts it under "Callback delivery".
- **A callback can be missing.** An orchestrator that is down for over an hour misses it, and so does one whose machine stays off: the hour counts from the end of the job.
- **A callback can arrive twice.** If the receiver takes more than 5 seconds to answer, or answered and the answer was lost, the runner tries again though the first request arrived. The body is the same; tell them apart by `id`.
- **One job has one end.** An interruption is reported once, like any other end, and a job that already ended is not reported again with another reason.
- A job that ended while the runner process was not running is reported when the process next starts. On a Windows PC that was switched off, that can be the next morning.
- The request comes from the machine that ran the job. From a Windows worker that is the client's network.

**What it means.** The callback says how a container ended. `reason: exited, exit_code: 0` is what the image's process returned, on a machine that for a Windows worker is not yours. It is a notification, not proof that the business operation happened, and its absence is not proof that it did not.

**What the receiver does.**

- Answer `2xx` at once and do the work afterwards.
- Process each `id` once. Store the ids already handled and ignore a repeat.
- Do not wait for a callback forever. Give each job a deadline of your own, a little over `timeout_secs` plus the time a pull can take (30 minutes at most).
- For anything that matters, have the container report its own result to a URL passed in `env`, and reconcile against the external system.

## 6. Idempotency and delivery

**`job_key` deduplicates on one machine, and nowhere else.** A machine remembers the keys in its own history file. A request with a known key returns the stored job (`200` on a push, a log line on a poll) and starts nothing. Another machine has never heard of the key and will run the job.

**A failed job keeps its key.** A job that ended with `start_failed`, `timeout_kill` or a non-zero exit still holds its `job_key`, for as long as its row is in the history: `history_days`, 30 by default, or until the Windows distribution is uninstalled. Sending the key again returns the failed job, with its last lines in `logs` (0.4.11). It does not run it again.

**A new attempt needs a new key.** Derive it from the work and the attempt: `case-0001-attempt-2`.

### Correlating a task with its result

The flow is: your API records a task and offers it in a poll answer, the worker runs the container, your API gets the callback. `job_key` is the one value that goes all the way round, so make it from your own task id.

| Step | Where the key is |
| --- | --- |
| Your API has task `1042`, first attempt | It derives `job_key` = `task-1042-attempt-1`. Any string of the allowed characters works; keep the task id readable in it. |
| Poll answer | `{"task": {"image": "hello-world", "job_key": "task-1042-attempt-1", "callback_url": "https://api.example.com/callback"}}` |
| Callback, at the end | `{"id": "5f47...", "job_key": "task-1042-attempt-1", "status": "exited", "exit_code": 0, "reason": "exited", ...}` |
| `GET /v1/jobs/{id}` and the `200`/`202` of a push | The same `job_key` field, in the same JobResult. |

Match the callback to the task by `job_key`. `id` is the worker's own name for the job: it is new on every machine and your API never chose it. Use it only to ignore a callback you already handled.

**If the API offers the same task again** (same `job_key`, same machine): the worker finds the key in its history, starts no container, and sends no callback for the repeat. Its log says `poll task already recorded`. This holds while the first job runs, after it ended, and after it failed. So offering a task until its callback arrives is safe on that machine, and a task whose callback was lost is not recovered by offering it again ([limit 3](#9-limits-of-the-current-contract)).

**This idempotency is per worker and lives in that worker's local history.** It is one SQLite file on the machine. Another worker runs the same key as new work. The same worker forgets a key when its row leaves the history (`history_days`, 30 by default, and at most 500 finished jobs, 50 000 on a server) or when the history file is gone: a reinstall on Linux that removes `/var/lib/shutup-and-run`, an uninstall of the Windows distribution. After that the key runs again. The queue, and the record of which task went to which machine, stay with your API.

`tests/poll-mock` runs exactly this with the key `task-1042-attempt-1`: one task, its callback, and the second offer that starts nothing. See [its README](../tests/poll-mock/README.md#one-task-from-the-poll-to-its-callback).

**The first request with a key wins.** A later request with the same key and a different image or `env` returns the first job. The differences are ignored without an error.

**A poll answer is an offer, not an acceptance.** The worker may drop it: the slot was taken in the meantime, the machine is paused, the task is invalid, the manifest did not load. The worker does not say so, and it does not say when it accepts either. The first thing the server hears about an offered job is its callback, at the end. So the server keeps offering the same `job_key` **to the same machine** until the callback arrives or its own deadline passes. On that machine the repeat is harmless.

**Acceptance can be ambiguous.** A push that times out may have been accepted. Send the same `job_key` to the same machine again: `200` or `202` both mean it is there. Only then consider another machine. A `429` or `503` stored nothing and is safe to take elsewhere under the same key. A draining machine answers `503` even for a key it holds, so "is it there?" cannot be asked of it until it is undrained.

**Callbacks are not exactly once.** Zero, one or two can arrive. See [section 5](#5-callback).

**Cross-machine coordination is the orchestrator's.** Which machine holds which key, when to give up on a machine, whether to move work to another: none of it is known to a runner. Moving a job to another machine is a decision that it may now run twice.

**The business operation has its own rules.** None of the above makes the work inside the container idempotent.

A job files a document in a court portal for a case. The container logs in, uploads the PDF, clicks "protocolar", and the portal registers the filing. Then the client's PC goes to sleep before the container can report. The orchestrator sees no callback, or `reason: exited` with `exit_code: 255`. Every signal the runner can give says "failed". The document is filed.

If the orchestrator now retries, with a new key or on another machine, the court receives the same petition twice. In some courts that is a second protocol number, a fee charged twice, or a note from the clerk. The runner cannot prevent it: to the runner these are two jobs.

So the job, not the runner, must make it safe:

1. Before filing, ask the portal whether this document is already there for this case (by case number and a hash or a title you control).
2. File only when it is not.
3. Report the protocol number to the orchestrator from inside the container, to a URL given in `env`, before exiting.
4. On a retry, do step 1 again. A retry that finds the filing reports the existing protocol number and files nothing.

The orchestrator in turn does not mark the case "not filed" because a callback said `exit_code: 255`. It marks it "unknown" and sends a job that checks.

## 7. Other routes

Every route needs `Authorization: Bearer <runner-token>`, `/health` and `/metrics` included. A path that does not exist is `401` without the token and `404` with it. A wrong method is `405`.

| Route | |
| --- | --- |
| `GET /v1/jobs/{id}` | A [JobResult](#jobresult). `?logs=true` adds `logs`. `404` `{"id":"...","status":"not_found"}`. |
| `GET /v1/jobs?state=running` | 0.2.34. `200` `{"state":"running","slots_total":75,"slots_used":2,"slots_free":73,"jobs":[...]}`, the jobs that have not ended, oldest first. Each: `id`, `image`, `job_key`, `concurrency_key`, `phase` (`starting` while it waits its turn or pulls, then `running`), `started_at`, `repeat_id` (0.2.60, the repeat it is a run of, or `null`), `label` (0.2.67, below), and what it used so far, from a reading every 30 seconds: `cpu_ms`, `memory_peak_bytes`, `network_bytes` (`null` before the first), `pull_done_bytes`, `pull_total_bytes` (while it pulls). Another `state` is `400`. Never its env, command or callback. `last_output_at` (0.4.1) is when a Windows server's script last printed, `null` when it has not and on Linux. |
| `GET /v1/jobs?state=ended&limit=50` | 0.2.38. `200` `{"state":"ended","limit":50,"jobs":[...]}`, the jobs that ended last, newest first, at most `limit` (1 to 2000 from 0.2.67, 500 before; 50 when omitted; another value is `400`). Each: `id`, `image`, `job_key`, `concurrency_key`, `started_at`, `ended_at`, `duration_secs`, `exit_code`, `reason`, `oom_killed`, `repeat_id` (0.2.60), `label` (0.2.67: the value of `COMPUTERNAME` in the request's `env`, trimmed, letters, digits, spaces and `. _ - : # / ( ) @ +` only, at most 64 characters, or `null`: a name for people, which the monitor and a client's link show), and what it used: `cpu_ms`, `memory_peak_bytes`, `network_bytes`, `disk_bytes` (`null` when not read). Never its env, command, callback or logs: `GET /v1/jobs/{id}?logs=true` is the one for what a job printed. |
| `DELETE /v1/jobs/{id}` | 0.2.34. Cancel: SIGTERM, SIGKILL 10 seconds later, `reason` `launcher_kill`, and the callback. `200` with the ended [JobResult](#jobresult); `202` with it still `running` when it had not started yet (it ends in a moment, without starting); a job that already ended is `200` as it is, so a repeat is harmless; `404` for an unknown id; `409` `managed mode` on a machine in managed mode. |
| `GET /v1/repeats` | 0.2.60, `resource_profile` `server` only (`404` elsewhere). `200` `{"limit":4,"waiting":0,"yielding":0,"lent":0,"repeats":[...]}` (`yielding` and `lent`, 0.2.63: how many give their turn now, and how many a push holds), every repeat, oldest first ([`$defs/repeat`](schemas/job-result.schema.json)): `id`, `job_key`, `label` (0.2.68: `COMPUTERNAME` of the env it keeps, cleaned as a job's, or `null`), `image`, `concurrency_key`, `repeat`, `created_at`, `state` (`running`, `ended` while it is counted, `interval`, `waiting` for a slot, `backoff` after a run that could not start, and 0.2.63 `yielding`, giving its turn, and `lent`, its turn held by a push), `runs`, `failures`, `job` (its current or last run), `last_started_at`, `last_ended_at`, `last_exit_code`, `last_reason`, `next_at`, `lent_to` (0.2.63, the job holding its turn, or `null`), `note`. Never its env, command or callback. |
| `GET /v1/repeats/{id}` | 0.2.60. One of them; `404` `{"error":"no such repeat"}`. |
| `GET /v1/repeats/{id}/environment` | 0.3.3, server only. Names, edit revision and last edit ID. With `?values=true` (0.3.11) also `env`, the values as they are kept; without it, never a value. 0.3.8 adds `request`: the image, limits and sizes, and whether a command and a callback are there. See [environment edits](#edit-an-existing-repeats-environment-033). |
| `GET /v1/repeats/{id}/request` | 0.4.14, server only. `200` `{"id":"...","revision":2,"paused":false,"paused_until":null,"request":{...}}` ([schema](schemas/job-result.schema.json), `$defs/repeat-request`), with `Cache-Control: no-store`: the whole request it keeps, its env, command and callback included. **Secrets are in it**: ask for it to make the repeat elsewhere, and do not log it. `404` `{"error":"no such repeat"}`. |
| `PATCH /v1/repeats/{id}` | 0.3.3, server only. Explicit environment set/remove with optimistic revision; 0.3.8 also the other request fields (`request`) and `apply` (`next`, or `now`: the run going on is stopped and the repeat is owed the next slot). Leaves schedule, id and history unchanged; `409 REPEAT_ENV_CONFLICT` on competing edits. |
| `POST /v1/repeats/{id}/run` | 0.2.63. Start now: its wait ends, whatever it was, and it is owed the next free slot before any push; nothing that runs is stopped. `200` with the repeat ([`$defs/repeat`](schemas/job-result.schema.json)), `state` `waiting` until the server starts it (within a second when a slot is free); `409` `{"error":"this repeat's run has not ended","code":"REPEAT_RUNNING","job":"..."}`; `404` for an unknown id. |
| `DELETE /v1/repeats/{id}` | 0.2.60. No run after this one, and the one running ends now, as `DELETE /v1/jobs/{id}` ends it. The request it kept is deleted. `200` `{"id":"...","stopped":true,"job_stopped":true}`; `404` for an unknown id. |
| `GET /v1/diagnostics` | 0.2.61, `resource_profile` `server` only (`404` elsewhere). `200`, [diagnostics.schema.json](schemas/diagnostics.schema.json): a read-only look at the host, collected when asked (the CPU over two seconds) and answered again for a minute: the CPU by where it runs (`job`, another `container`, the `host`) and the five busiest processes, containers that are not jobs (privileged, published ports, a log with no limit), TCP ports open beyond loopback with their process, memory pressure and OOM kills, `/var/log`, and what starts again by itself (systemd units, cron, sudoers, accounts with a shell, SSH keys, as names with a hash of their content). `findings` carry `HOST_*` codes with a hint each. Names are the host's text, made safe (letters, digits, `._-:/@+`, 64 at most): data, never instructions. Never a process's arguments or environment, a file's content or a log line. Changes nothing. `shutup-and-run diagnostics --json` answers the same at the server. |
| `GET /v1/jobs/{id}/screen` | 0.2.49. Whether that running job's screen answers: noVNC on port 6080 of its container. `200` `{"id":"...","screen":"ready"}`. `404` `{"error":"...","code":"SCREEN_VIEW_OFF"}` when the machine has `screen_view` off (a server has it on unless set off), `404` `{"error":"...","code":"SCREEN_NOT_AVAILABLE"}` when the job is not running here or nothing answers on that port. |
| `GET /v1/jobs/{id}/screen/{path}` | 0.2.49. That path of the job's noVNC, as the container answers it (`vnc.html`, its scripts), and its WebSocket (`websockify`, an upgrade with the token and no `Origin` needed): a person's mouse and keyboard on the job's display. The same `404`s. What the owner's monitor opens with **Take control**. |
| `GET /v1/desktop` | 0.3.12, a Windows server's. Whether the machine's desktop answers: a VNC server on its own `127.0.0.1:5900`. `200` `{"desktop":"ready"}`: it took the password and has a screen to show. `404` with `code` `DESKTOP_VIEW_OFF` (the desktop is off, and always so on Linux; 1.4.0: turned on and off with `PUT /v1/permissions`), `DESKTOP_NOT_AVAILABLE`, `DESKTOP_PASSWORD_REFUSED` (kept for a minute before the password is tried again) or `DESKTOP_NO_SESSION` (0.3.13: no session at the console). `/health` of a server has `desktop`, `true` when it is on, and `desktop_state` (0.3.13): `ready`, one of those codes, or `null` when it is off or not asked yet. It is asked in the background, every five minutes while ready and every minute while not, and never again after a password refused. |
| `GET /v1/desktop/websockify` | 0.3.12. The desktop as a WebSocket of RFB 3.8 (an upgrade with the token), with no password: the server has already given the machine's own. The same `404`s. It is the whole machine, not a job; the owner's web panel opens it with **Watch screen** and **Control screen**. |
| `GET /health` | `200` `{"status":"ok","version":"0.2.58","draining":false,"slots_total":2,"slots_used":1,"slots_free":1,"mode":"jobs","machine":{...}}`. `status` is `draining` while draining. `version` (0.2.58) is the release the server runs, as `/metrics` says in `shutup_and_run_build_info{version="..."}`. `mode` is `managed` while the machine runs its own managed containers and answers every push with `409`; do not send it work then, whatever `slots_free` says. `machine` (0.2.35): `profile`, `os` (0.3.13: `linux` or `windows`), `cpus`, `load1`, `max_job_cpus` and `max_job_memory_bytes` (0.4.2, a server: the most a job may use, `null` for no limit), `cpu_busy_cores` and `network_bytes_per_sec` (0.4.2, a Windows server, over the last 30 seconds; `null` elsewhere and before two readings), `memory_total_bytes`, `memory_available_bytes`, `min_free_memory_bytes`, `disk_free_bytes` (the disk Docker writes to), `min_free_disk_bytes`, `shortage` (`null`, or the `resource`, `free_bytes` and `needed_bytes` that make a push `503` now) and `last_cleanup` (`null`, or `at`, `images`, `freed_bytes`); a reading the machine cannot take is `null`. A server (0.2.60) also has `repeats`, how many it keeps, and `repeats_waiting`, how many are owed a slot now (`slots_free` already leaves them out); 0.2.63 adds `repeats_yielding`, how many give their turn to pushes now (`slots_free` counts their slots), and `repeats_lent`, how many a push holds. 0.3.1 adds `repeats_scheduled`, how many of `repeats` have a `cron`, and `utc_offset_secs`, the offset from UTC of the clock schedules are read on. 0.2.68 adds `upgrading`, true while an update asked with `POST /v1/upgrade` holds new jobs (`draining` is true then too), and `upgrade_failed_at`, when the last one failed (`null` for none; memory only); 0.3.15 adds `upgrade_failed_why`, the last lines the install script printed, at most 300 characters, or `null`. `503` `{"error":"docker is unavailable","draining":false}`. `own_use` (0.4.2, a server; `null` in its first 30 seconds) is what the service itself takes: `service` and `remote` (the program that shows a Windows server's desktop, or `null`), each `memory_bytes` and `cpu_cores`, and `service` also `memory_peak_bytes` (0.4.13: the most since the process started); `screens_open`; and `last_screen` (`null`, or `ended_at`, `secs`, `memory_bytes`, `cpu_cores`, `cpu_cores_peak`, `sent_bytes` of the last time the desktop was open). `draining_since` and `draining_until` (0.4.8, a server): when the pause began and when it ends by itself; `null` when it is not paused, and `draining_until` also when it lasts until someone resumes. 0.4.9 adds to a server's `machine` `memory_for_jobs_bytes` (what its jobs may reserve together), `memory_reserved_bytes` (what the jobs that have not ended reserve) and `jobs_fit` (`min` and `max`: how many fit at once if all were the heaviest task seen, and the lightest); `max_job_memory_bytes` and `min_free_memory_bytes` are the values in force. 0.4.10 adds `machine.arch` (`x86_64` or `aarch64`) and, on a server, `quick_scripts`: whether it takes the light image of small scripts, `ghcr.io/nailtongomes/shutup-and-run-python:1`, with no entry on its allowlist (on Windows, also whether its Python answers). 1.4.0 adds to a server's answer `allowlist_tag`, 16 hex characters that change when its allowlist does, and to a Windows server's `desktop_prepared`, whether TightVNC was set up there. `apps` (1.5.0, a Linux server; `null` elsewhere): how many of its micro apps are `on`, of how many `total`, `most_on`, whether one is `changing`, and in `list` each one's `name`, `state`, `since` and `nearly_full`. `slots_total` leaves out the slots they hold. `robot_files` (1.1.0, a server that keeps files for its robots; `null` when off): `used_bytes`, `limit_bytes`, `robots`, `days`, and 1.8.0 `largest`, the robot that keeps the most (`name`, `bytes`), or `null`; 1.9.0 `sent`, the files kept to share (`files`, `bytes`), which are not in the others. |
| `POST /v1/images/pull` | 0.2.35. Body `{"image":"<name>"}`, an allowlisted image. Starts pulling it for the jobs to come and answers at once: `202` `{"image":"...","state":"pulling","started_at":1700000000,"ended_at":null,"pull_done_bytes":null,"pull_total_bytes":null,"error":null}`. Asked again while it pulls, the same pull. Once there the image counts as used, so the cleanup keeps it. `400` for an invalid name, `403` `image is not allowlisted`. |
| `GET /v1/images/pull?image=<name>` | 0.2.35. The same object: `state` `pulling` (with the bytes so far), `ready`, `failed` (with `error`, the registry's message) or `absent` (not on the machine, and not asked for since the service started). `502` `{"error":"docker is unavailable"}` (0.2.64) when Docker does not answer: not `absent`. |
| `POST /v1/maintenance/cleanup` | 0.2.35, `resource_profile` `server` only (`404` elsewhere). Now, beside running jobs (1.0.0): `200` `{"at":1700000000,"containers":0,"images":1,"volumes":0,"logs":3,"freed_bytes":2147483648}`, what it removed ([SERVER.md](SERVER.md#the-daily-cycle)). A server before 1.0.0 answers `409` `{"error":"jobs running","code":"JOBS_RUNNING","running":2}` while a job runs or starts or an image is being prepared, with nothing done. |
| `POST /v1/upgrade` | 0.2.68, `resource_profile` `server` only (`404` elsewhere). The server's own update to the newest release, as `sudo shutup-and-run upgrade` at the machine ([SERVER.md](SERVER.md#updating-without-losing-a-job)). `200` `{"version":"0.2.68","latest":"0.2.68","started":false}` when it runs the newest; `202` `{"version":"0.2.68","latest":"0.2.69","started":true,"unit":"shutup-and-run-upgrade"}` when it started: every push is `503` `draining` until the service restarts on the new release (about a minute; `/health` `upgrading` true meanwhile). `409` `{"error":"jobs running","code":"JOBS_RUNNING","running":1}` while a job runs, starts or an image is being prepared, nothing done; `409` `UPGRADE_RUNNING` while one runs; `409` `UPGRADE_UNAVAILABLE` (with why) on a machine that is not a Linux server that `install.sh` made a systemd service of, run as root, or (0.3.14) a Windows server that `install.ps1` made a logon task of, whose `unit` is a scheduled task; `502` `UPGRADE_UNKNOWN` when GitHub did not say which release is the newest. |
| `GET /v1/permissions`, `PUT /v1/permissions` | 1.4.0, a server only (`404` `PERMISSION_NOT_DONE` elsewhere). What the holder of the token may do there. `200` `{"allowlist":["ghcr.io/you/worker"],"tag":"9f86d081884c7d65","quick_scripts":true,"remote_restart":null,"desktop_view":null,"desktop_prepared":null,"config":{...}}`: what is in force, and in `config` what the machine's own config says; the three of the desktop and the restart are `null` on Linux. `PUT` takes only what changes: `add` and `remove` (entries of the allowlist, by its exact rule), `remote_restart`, `desktop_view` and `force`, in force at once and kept across a restart, and answers the same object. `400` `PERMISSION_INVALID`; `409` `PERMISSION_IN_USE` with `repeats` (`id`, `job_key`, `image`) when a repeat runs what would leave, unless `force` is `true`; `409` `DESKTOP_NOT_PREPARED` when TightVNC was never set up there; `500` `PERMISSION_NOT_DONE` when it could not be kept. A later change of the key at the machine is the last word. |
| `GET /v1/apps`, `POST /v1/apps` | 1.5.0, a Linux server only (`404` `APPS_NOT_HERE` elsewhere). Its [micro apps](SERVER.md#micro-apps-150): `200` `{"apps":[...],"on":1,"most_on":7,"max_slots":8,"cpus":4,"defaults":{...}}` ([schema](schemas/micro-app.schema.json)). `POST` takes `name`, `image` and, if wanted, `port`, `command`, `env`, `memory`, `cpu`, `data_max`, `upload_max`, `disk_max` (1.7.0) ([example](schemas/examples/micro-app-request.json)): `202` with the app, `state` `changing`, while its image comes and it starts; read it until the state is another. `400` `APP_INVALID`, `403` `APP_IMAGE_NOT_ALLOWED`, `409` `APP_EXISTS`, `APP_NO_SLOT` or `APP_NO_MEMORY`. What went wrong after the `202` is in `note`: a `code`, a `detail`, the end of its `log`, and `kept` when the version before went on. An app's env is never answered, only its names. Instead of `image`, `code` (1.6.0): what the next row answered, with `from`, `commit` and `folder` if wanted; `409` `APP_CODE_NOT_FOUND` when it is no longer here. |
| `POST /v1/app-code` | 1.6.0. The body is an app's Python code, a `.tar.gz` of at most 25 MiB and 300 MiB open: `200` `{"id":"<sha-256>","bytes":N}`. It waits an hour for an app that takes it. `400` `APP_INVALID`, `413` `APP_UPLOAD_TOO_LARGE`. [What starts it](SERVER.md#an-app-from-its-code-160). |
| `GET`, `PATCH`, `DELETE /v1/apps/{name}` | 1.5.0. One; a change of it, with the same fields less `name`, and `env_remove` (names to take out) ([example](schemas/examples/micro-app-change.json)): `200` when nothing has to start again, else `202`, and the version before comes back when the new one does not answer; its end: `202`, gone when it is `404`, and since 1.7.0 kept for 7 days in `removed` of the list. `409` `APP_BUSY` while another change goes on. |
| `POST /v1/removed-apps/{id}`, `DELETE` | 1.7.0. One of `removed`: back, with its folder and its settings, stopped, `200` with the app; or deleted for good, `200` `{"id":"...","deleted":true}`. `404` `APP_NOT_FOUND` past its days, `409` `APP_EXISTS` when another has its name now. |
| `POST /v1/apps/{name}/start`, `/stop`, `/restart` | 1.5.0. `202`. A stop also gives up a change going on. |
| `POST /v1/apps/{name}/back` | 1.8.0. The app as it was before its last change of version, which the app's `before` describes (its `image`, `image_exact`, `code`, `until` and, in `differs`, what else goes back): `202`, or `200` with a stopped app, which stays stopped. Its folder and its limits stay as they are now. The version it left becomes the `before`, so the same call goes forward again. `409` `APP_NO_BEFORE` when there is none, `409` `APP_BUSY`, and what a change of version answers. |
| `GET /v1/apps/{name}/log`, `/data` | 1.5.0. `{"log":"..."}`, the last 64 KiB it printed; and its folder as a zip (`409` `APP_DATA_NOT_READ`, also over 4 GB). `x-shur-missed` (1.7.0) says how many of its files are not in the zip. |
| `/v1/apps/{name}/http/{path}` | 1.5.0. Any method, and a WebSocket: that path of the app, for the owner's web panel. An answer of the app's has `x-shur-app`; one without it is the server's: `503` `APP_NOT_RUNNING`, `413` `APP_UPLOAD_TOO_LARGE`. |
| `GET`, `DELETE /v1/files`, `/v1/files/list`, `/v1/files/file`, `/v1/files/settings` | 1.1.0. The [folders of the robots](SERVER.md#files-a-robot-keeps-110) ([API.md](API.md)), with `code` `FILES_OFF` where they are off. 1.8.0: `GET /v1/files` adds `undo_days` (7, or `0` while the disk is so low that no job starts) and `deleted`, what can still come back (`id`, `robot` or `null` for the shared folder, `path` or `null` for a whole folder, `folder`, `deleted_at`, `until`, `files`, `bytes`); `DELETE` answers `{"deleted":true,"undo_days":7,"id":"..."}`, `id` `null` when it is gone for good. |
| `POST /v1/files/deleted/{id}`, `DELETE` | 1.8.0. Back where it was, `200` `{"restored":true}`; or deleted for good, `200` `{"deleted":true}`. `404` `FILES_NOT_FOUND` past its days, `409` `FILES_THERE` when something has its name now, `409` `FILES_FULL` when it does not fit in the limit, `409` `FILES_IN_USE` while its robot runs. |
| `GET /v1/files/zip?robot=NAME&path=` | 1.8.0. A folder and all in it as one zip, at most 4 GB, one at a time (`409` `FILES_NOT_ZIPPED`); `shared=true` instead of `robot` is the shared one. `x-shur-missed` says how many of its files are not in it: links, and what could not be read. |
| `PUT /v1/files/sent/{id}?name=NAME&until=SECONDS`, `GET`, `POST`, `DELETE` | 1.9.0. A file kept to share, which no robot reads. The caller makes `id`, 16 to 64 hex digits. `PUT` takes the bytes, with `Content-Length`, 100 MiB at most, and answers `200` `{"id":"...","bytes":3,"until":1798000000}`; `409` `FILES_THERE` when the id is taken, `507` `FILES_FULL` when the files to share take as much as the robots may, or the disk is low. `until` is within 31 days (`400` `FILES_NAME_INVALID`), and the server deletes the file then. `GET` gives it; `POST` with `{"until":...}` changes when it ends; `DELETE` ends it, `200` `{"deleted":true}`. `404` `FILES_NOT_FOUND` once it is over. |
| `POST /v1/restart` | 0.4.1, a Windows server with `remote_restart` on (the default since 1.4.0). The machine's restart, with an empty body. `202` `{"restarting":true,"in_secs":10}`; no job starts meanwhile. `409` with `code`: `RESTART_OFF`, `WINDOWS_NO_AUTOLOGON`, `JOBS_RUNNING` (with `running`), `UPGRADE_RUNNING`; `500` `RESTART_REFUSED` when Windows refused. `uptime_secs` in `/health` says when it is back. |
| `GET /v1/outputs`, `GET /v1/outputs/file?name=` | 0.4.1, a Windows server that set `local_outputs`. `200` `{"folder":"C:\\robos\\output","files":[{"name":"fiscal/report.xlsx","bytes":812,"modified_at":1700000000}],"skipped":0,"truncated":false}`, the 200 newest first; and one file's bytes as an attachment. With `code`: `404` `LOCAL_OUTPUTS_OFF`, `LOCAL_OUTPUTS_MISSING` or `OUTPUT_NOT_FOUND`, `409` `OUTPUT_NOT_READ`, `413` `OUTPUT_TOO_LARGE` (over 100 MiB). `/health` has `local_outputs` and `remote_restart`, `true` when set. |
| `GET /metrics` | Prometheus text. From 0.2.34 also jobs by state and by end reason, refusals by reason, and the time of pulls and starts ([SERVER.md](SERVER.md#cancel-list-metrics)). |
| `POST /v1/drain` | Body `{"draining": true}` or `{"draining": false}`. Answers the same object. The flag survives a restart. 0.4.8: with `true`, an optional `for_secs` (60 to 604800) ends the pause by itself, and the answer adds `draining_until`, the second it ends; a server before 0.4.8 refuses the field with `400`. |

On a Windows worker these exist only on `127.0.0.1` inside the WSL2 distribution. Nothing outside the PC can call them.

### Through the operator's relay (0.2.50)

A server with `reach` in its config answers every route above, with the same token and the same answers, at `https://RELAY:PORT/s/ID` + the route: `POST https://relay.example.com:7000/s/vm-3/v1/jobs`. The relay strips `/s/ID`, replaces `X-Forwarded-For` with the caller's address (which the server's bans use), and closes the connection after each answer (an `Upgrade`, the screen's WebSocket, stays open). What the relay itself answers on that path, before the server: `503` `server ID is not connected to this relay now` and `502` when its connections did not answer, both with `Retry-After: 10`; `403` while the operator suspended it; `400` for a request that is not HTTP/1.x. All plain text. Verify the relay's certificate, not the server's. [SERVER.md](SERVER.md#through-your-relay-no-domain-no-port-no-reverse-proxy-0250).

### A Windows server: the image is a script's address (0.2.51)

On a Windows server (`resource_profile = "server"` on the Windows `.exe`, [SERVER.md](SERVER.md#a-windows-server-scripts-no-wsl-0251)) every route and answer above is the same, but `image` is the address of a script on its allowlist, and `command` is the script's arguments ([examples/job-request.script.json](schemas/examples/job-request.script.json)):

- `https://HOST[:PORT]/PATH/NAME.EXT`, or `http://` to the machine itself; `EXT` is `py`, `ps1`, `cmd`, `bat` or `exe`; each part of the path is letters, digits, `.`, `_`, `-` or `~`; no query, no login, no `..`, no `%`; written as it is fetched (a lowercase host, no default port). Anything else is `400` `bad_request`; a container image is `400` there too, and an address is `400` on any other machine.
- `#sha256=` and 64 lowercase hex characters at the end pin the script's content. The pin is part of what the job ran (`image` in its answers and callback), not of what the allowlist matches.
- 0.3.16: on a server that set `local_scripts`, `local:FOLDER/NAME.EXT` runs a script of that folder of the machine ([examples/job-request.local-script.json](schemas/examples/job-request.local-script.json), [SERVER.md](SERVER.md#the-machines-own-scripts-0316)): each part is letters, digits, spaces, `.`, `_`, `-` or parentheses, at most 8 parts. `403` where the key is not set, `400` for another form, `409` `IMAGE_NOT_PRESENT` when the script is not there, whatever the `pull_policy`. `GET /v1/scripts` answers `{"folder":"C:\\robos\\scripts","scripts":[{"image":"local:finance/close month.py","name":"finance/close month.py","bytes":812,"modified_at":1700000000,"previous":false,"last":{"id":"...","started_at":1700000000,"ended_at":1700000060,"exit_code":0,"reason":"exited"}}],"skipped":0,"truncated":false}`, (`last`, 0.4.1: its newest job, absent when it never ran, `ended_at` null while it runs) or `404` with `code` `LOCAL_SCRIPTS_OFF` or `LOCAL_SCRIPTS_MISSING`. `local_scripts` in a Windows server's `/health` says whether the key is set. `windows_attention` there (0.4.1) lists what would keep the machine from coming back or staying by itself: `WINDOWS_NO_AUTOLOGON`, `WINDOWS_SLEEPS`, `WINDOWS_REBOOT_PENDING`, or nothing.
- `POST /v1/scripts/fetch` `{"url":"https://scripts.example.com/rpa/report.py","image":"local:reports/report.py"}` puts the script of an address in that folder (any `http` or `https` one the server reaches since 0.4.1, a query included; before, only one of its allowlist; `image` is optional: the address's file name without it) and answers `{"image":"local:reports/report.py","changed":true,"bytes":812,"sha256":"..."}`; `changed` is `false` when the folder had that very script, and `kept` (0.4.2, only when one was replaced) is the file name of the version before, beside it: `report.py.bak`. `POST /v1/scripts/undo` `{"image":"local:reports/report.py"}` swaps it with the version before the last fetch (`previous` in the list says one is kept). Refusals carry `code`: `403` `SCRIPT_NOT_ALLOWED` (before 0.4.1), `409` `SCRIPT_IN_USE` (a job runs it) or `SCRIPT_NOT_WRITTEN`, `502` `SCRIPT_FETCH_FAILED`, `404` `SCRIPT_NO_PREVIOUS`; nothing is changed by one.
- `POST /v1/images/pull` with an address fetches the script, and `GET /v1/images/pull?image=` says whether it is here. `shm` is accepted and has no effect. A job's `memory` and `cpu` are its Job Object's: everything the script starts counts against them, and ends with it.
- A failure to fetch is `reason` `start_failed`, as a pull that failed; an `exit_code` is the script's own, and `137` the server ended it (a timeout, a cancel).

## 8. Validating against the schemas

The schemas reference each other by relative `$ref`, so load them all and register them by `$id`:

```python
import json, pathlib
from jsonschema import Draft202012Validator
from referencing import Registry, Resource

SCHEMAS = pathlib.Path("docs/schemas")
resources = [Resource.from_contents(json.loads(p.read_text())) for p in SCHEMAS.glob("*.schema.json")]
registry = Registry().with_resources((r.id(), r) for r in resources)

def validator(name: str) -> Draft202012Validator:
    schema = json.loads((SCHEMAS / name).read_text())
    return Draft202012Validator(schema, registry=registry)

validator("job-request.schema.json").validate({"image": "ghcr.io/you/worker", "timeout_secs": 600})
callback = {"$ref": "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/docs/schemas/job-result.schema.json#/$defs/callback"}
Draft202012Validator(callback, registry=registry).validate(json.loads((SCHEMAS / "examples/callback.exited.json").read_text()))
```

What the schemas do not express, and the runner still checks: control characters in `image`, NUL in a string, a byte length where a character is more than one byte, and everything that is a machine's configuration. The `memory` and `shm` pattern is the documented form; the runner's parser also accepts surrounding spaces and an exponent, which nothing should rely on.

`worker-poll-request.schema.json` has `additionalProperties: false`, because that is exactly what this release sends and the tests hold it to that. An endpoint in production should read the keys it knows and ignore the others: the body grew from zero keys to three to eight before 0.2.0.

## 9. Limits of the current contract

Found while writing this document. None was changed here. Each is something an orchestrator has to design around today.

1. **No acknowledgement in pull mode.** The server never learns that an offered task was accepted, dropped or invalid. A task with a typo is dropped on every poll, forever, with only a line in the worker's own log. Test a new task shape with a push to a Linux machine, or against the schema, before queueing it for a Windows worker.
2. **A busy worker is silent.** A machine with no free slot, short of memory or disk, blocked for safety, waiting for its owner's authorization, waiting for its owner to stop using it (`min_idle_secs`), outside its `lend_hours`, on a battery below 60%, with its owner presenting, or on a metered network, does not poll. With `max_slots = 1`, a job that runs for an hour is an hour without a poll. The server cannot tell busy from switched off. Use the offered job's own deadline, not the time since the last poll, to decide a machine is gone.
3. **A lost callback cannot be recovered in pull mode.** Nothing outside the PC can call `GET /v1/jobs/{id}` on a Windows worker, and offering the same `job_key` again returns the stored job to nobody: the callback is not sent a second time. If an hour of tries fails, the result exists only on that PC. Have the container report its own result.
4. **Callbacks are not authenticated or signed**, and are retried for one hour only. See [section 5](#5-callback).
5. **Drain hides `job_key`.** `503` comes before the key lookup. See [section 6](#6-idempotency-and-delivery).
6. **A repeat with a different body is not an error.** The first request with a key wins and the caller is not told that the bodies differ.
7. **No output in the contract.** A job returns an exit code and a reason. Its last log lines are readable only on the machine, with the machine's token. A result that is data is sent by the container itself.
8. **A cancel is not a rollback.** `DELETE /v1/jobs/{id}` (0.2.34) stops the container; whatever it already did outside stays done.
9. **The poll needs a public certificate.** See the TLS row in [section 3](#3-poll). An n8n behind a private certificate authority cannot be polled over `https`.
10. **One task per poll, no jitter.** Many machines started at the same moment poll at the same moment. With hundreds of them, spread the load at the server.
11. **`reason` is coarse.** A job cut by an out-of-memory kill or by `docker kill` while the runner watched is `exited` with a non-zero `exit_code`. `interrupted` says only that the runner did not see the end; a job that failed by itself in the seconds the runner was restarting is `interrupted` too, with its own exit code.
12. **A machine's limits are not discoverable.** The poll body does not carry `max_timeout_secs`, `max_job_cpus`, `max_job_memory` or the allowlist, by decision. A task over a machine's timeout, CPU or memory limit is dropped there (limit 1 applies).
13. **A re-install on Windows ends the jobs that are running.** `shutup-and-run wsl install` restarts the WSL2 distribution. Their callbacks are sent when the service comes back, as `interrupted`.
14. **Free memory is measured where the service runs.** On Windows that is the WSL2 VM, not the PC: the VM can have memory free while Windows is short, and the check does not see it. `.wslconfig` is what bounds the VM. The check is also taken once, at admission: a job that grows later is held by its own memory limit, and a PC can still slow down.
15. **A task claimed in the instant memory runs out is dropped.** The worker checks before it polls and again when it starts the task. Between the two, another program can take the memory. The window is one HTTP round trip (limit 1 applies).


## 10. Compatibility

What an orchestrator may rely on, and what `src/contract.rs` fails on if it changes:

- The nine keys of a JobResult, the eight keys of the poll body, and the keys of `/health` (five until `mode` was added as a sixth, `machine` as a seventh in 0.2.35, and `version` as an eighth in 0.2.58). `oom_killed` (0.2.13) is a tenth key that exists only when it is `true`; a reader that ignores unknown keys needs no change, and one that validates against the schema needs the new schema.
- The status codes and error bodies in [section 2](#2-push-post-v1jobs). `503` `insufficient resources` and the two `above this machine's limit` messages were added in 0.2.6; a caller that already routes on `400` and `503` needs no change. `503` `user active` and the `reason` `interrupted` were added in 0.2.11: until then such a job was `exited` with a `null` or non-zero `exit_code`, so a caller that treats every reason it does not know as "not succeeded" needs no change either.
- `409` `managed mode` and the `mode` key of `/health` were added in 0.2.14, with managed containers. A machine is in managed mode only when a person at it turned that on, so a fleet that never does sees neither. A worker in managed mode sends no poll at all.
- `503` `blocked for safety` and `503` `authorization required` were added in 0.2.13, on machines with the `shared-pc` profile only. Both are one more "not now, on this machine", and a caller that routes on `503` needs no change.
- `503` `not lending now` was added in 0.2.19, with `lend_hours` and the battery and full-screen waits. One more "not now, on this machine": a caller that routes on `503` needs no change.
- `503` `memory committed` (`JOBS_MEMORY_COMMITTED`) was added in 0.2.33, on machines with the `shared-pc` profile only, with the `400` for a memory limit above what the machine commits to all its jobs. One more "not now, on this machine": a caller that routes on `503` needs no change.
- `Retry-After` on `429` and `503` refusals was added in 0.2.36. A header more; a caller that ignores it needs no change.
- `reason` on every refusal of a push, `409` `image not present`, `machine` in `/health`, `POST`/`GET /v1/images/pull` and `POST /v1/maintenance/cleanup` were added in 0.2.35. A key more in a body a reader already parses; the `409` only on a machine with `pull_policy` `never`, which is the `server` profile's default and nobody else's.
- `paused` in a push with `repeat` and `GET /v1/repeats/{id}/request` were added in 0.4.14. A caller that uses neither sees nothing new.
- `label` in both lists and a `limit` up to 2000 for `state=ended` were added in 0.2.67. A reader that ignores fields it does not know needs no change; one that asked for more than 500 got `400` before.
- `GET /v1/jobs?state=ended` was added in 0.2.38. Before it, that `state` was `400`; nothing else changed.
- `GET /v1/jobs/{id}/screen` and `GET /v1/jobs/{id}/screen/{path}` were added in 0.2.49. A caller that does not call them sees nothing new.
- From 0.2.51 a Windows server takes a script's address as `image` ([A Windows server](#a-windows-server-the-image-is-a-scripts-address-0251)); the request's shape is unchanged, and so is every other machine.
- From 0.2.50 a server with `reach` also answers every route at `https://RELAY:PORT/s/ID` + the route, through the operator's relay ([Through the operator's relay](#through-the-operators-relay-0250)). Its own port answers as before.
- `concurrency_key`, `429` `concurrency key busy`, the `reason` `launcher_kill`, `GET /v1/jobs?state=running`, `DELETE /v1/jobs/{id}` and the `server` profile were added in 0.2.34. A caller that sends no `concurrency_key` and calls neither route sees nothing new; a reader that treats a `reason` it does not know as "not succeeded" needs no change, and one that validates against the schema needs the new one.
- Every poll answer form in [section 3](#3-poll), the bare task and the empty forms included.
- Unknown fields rejected in a JobRequest, a poll answer and a manifest.
- No `schema_version`, no register call, no new required field.

A release that has to break one of these says so in [DECISIONS.md](DECISIONS.md) first. The poll body's `version` is there so that a server can treat releases differently for as long as it must.

## 0.3.2: diagnostics and repeat cancellation

See [the agent/n8n workflow](AGENT-WORKFLOW.md) for admission, delivery,
callbacks, safe recovery and panel-only environment diagnostics.

`GET /v1/jobs/{id}` can add `image_id` after start, an immutable Docker image
configuration digest (`sha256:` and 64 hex characters), measured on the
container. Running/ended lists also expose it (`null` when unmeasured).
It is not a registry manifest digest. No callback, poll or public analysis
payload is expanded. Old SQLite rows migrate with NULL and retain their data.

`DELETE /v1/repeats/{id}` is repeatable: it removes the definition under the
scheduler lock, then attempts to stop its latest run, recovered from normal
history if an earlier DELETE already removed the definition. It answers 200
for an already absent id, without creating anything. The response is
`job-result.schema.json#/$defs/repeat-stop`:

```json
{"id":"0123456789abcdef0123456789abcdef","stopped":true,"job_stopped":true,"job_ended":true,"already_removed":false}
```

`stopped` concerns future repetitions; `job_stopped` means this call requested
termination; `job_ended` is a separate confirmation (boolean or null when not
known). A job still starting may not have ended yet. A failure ending the run
does not restore the repeat. GET on an absent repeat still answers 404.
A lost DELETE response is not evidence the operation failed.

An optional validated `X-Request-ID` is forwarded by the panel and echoed by
the worker. The worker's refusal bodies and authentication behavior remain
unchanged. Header values are diagnostic references, never authorization.

### Edit an existing repeat's environment (0.3.3)

On a server, authenticated `GET /v1/repeats/{id}/environment` returns only
`id`, `revision`, `edit_id` and variable `names`, with `Cache-Control: no-store`.
With `?values=true` (0.3.11) it also returns `env`, each name with its value as it
is kept, secrets included: ask for it only to show or compare them, and do not
log the answer. A server before 0.3.11 ignores the parameter and gives the names
only. No other answer has a value: not a listing, nor the reply to an edit. `PATCH /v1/repeats/{id}` accepts an environment
change against that revision ([schema](schemas/job-result.schema.json),
[example](schemas/examples/repeat-env-patch.json)):

```json
{"revision":0,"edit_id":"my-unique-edit-1","set":{"API_KEY":"new-value","EMPTY":""},"remove":["OBSOLETE"]}
```

Omitted names retain their values. `set` explicitly replaces a value (including
an empty string); `remove` explicitly deletes a name. The two collections must
be disjoint and contain no duplicate names; at least one operation is required.
The usual environment limits apply to the resulting environment. Success
returns the same metadata shape at revision + 1. The repeat ID, schedule, next
due time, counters and job history stay intact. An active container keeps its
original environment; the next execution uses the updated request, with the
existing repeat substitutions.

**The rest of the request (0.3.8).** `request` changes the other fields of the
kept request, named as in a push: `image`, `command`, `timeout_secs`, `cpu`,
`memory`, `shm`, `callback_url`, `concurrency_key`. A field given replaces the
kept one; `null` removes it (not `image`); a field not given is kept. `env`
stays `set`/`remove`; `job_key` (the repeat's name), `repeat` (its schedule,
see [automation management](#automation-management-033)) and `metadata` are not
here. The result is checked as a push is (allowlist, limits, and under
`pull_policy = "never"` the image there): a refusal is the push's status and
`reason` (`403`, `409` `IMAGE_NOT_PRESENT`, `400`), and nothing is kept.
`apply` says when ([example](schemas/examples/repeat-edit-now.json)):

```json
{"revision":1,"edit_id":"fix-2","request":{"image":"ghcr.io/example/rpa-worker:2.5","command":null},"apply":"now"}
```

- `next` (the default, and all a request without `apply` does): the run going
  on keeps its request; the next run reads the edit.
- `now`: once the edit is kept, the run going on is stopped (`launcher_kill` in
  its callback, as `DELETE /v1/jobs/{id}`; not counted as a failure in the
  repeat's stats) and the repeat is owed the next free slot, as
  `POST /v1/repeats/{id}/run`. A paused repeat stays paused.

With `apply`, the answer adds `run`: `next`, `restarted` (stopped, owed the next
slot), `started` (nothing was running; owed the next slot), `paused`,
`not_stopped` (the edit is kept but the run could not be stopped: cancel it by
its job id) or `unchanged` (a replay of the last edit: nothing is stopped
again). `GET .../environment` adds `request` with what an editor may show: the
image, limits, sizes and concurrency key as kept, `command_args` (how many, or
`null`) and `callback` (whether there is one); never the command, the callback
or an environment value. A server before 0.3.8 refuses `request` and `apply`
(`400`).

A stale revision or reuse of the last edit ID with a different resulting environment returns `409`
with `code: REPEAT_ENV_CONFLICT`. A replay of the last successful edit with the same resulting request is
idempotent. After a timeout or proxy error, **read** metadata: only the expected
revision + 1 with your edit ID confirms your write. A later revision with another
ID requires a fresh read and deliberate new edit. Do not automatically retry or
overwrite. `404` means the repeat no longer exists; `400` means invalid input.
These routes use the worker's existing bearer authentication and body limit.

The administrator UI uses `/api/repeats/environment` and
`/api/repeats/environment/save` on the monitor/panel. It binds the edit to the
selected worker's URL and token identity, shows the values with each one of the
monitor's store as `{{kv.NAME}}` (0.3.11), and resolves `{{kv.NAME}}` only in
explicit new values (0.3.8: also in a new command or callback). Its **Edit**
button on a repeat's row opens it. These administrator routes are unavailable to public,
analysis, client and watch links. Normal repeat listings add only `revision`;
older workers omit it, so their UI does not offer editing.

### Automation management (0.3.3)

Server bearer authentication applies. A repeat push can include top-level
`metadata` with optional `client`, `description` and `tags` (up to 16 strings).
Use public-facing labels only. They appear in administrative listings and
portable files. Do not put secrets in them. These fields are never given to
the container. The shared configuration revision now covers all edits.

| Server route | Result |
| --- | --- |
| `GET /v1/repeats/{id}/manage` | `id`, `revision`, `definition`, `needs_command`, `needs_callback` and `history` with the latest 20 executions. |
| `POST /v1/repeats/{id}/manage` | Supply the current `revision` and one or more of `paused`, `repeat`, `metadata`. Returns the ID and new revision. Stale writes return 409. |

Examples of separate edits against successive revisions

```json
{"revision":0,"paused":true}
{"revision":1,"repeat":{"cron":"30 8 * * 1-5"},"metadata":{"client":"Example","tags":["daily"]}}
{"revision":2,"paused":false}
```

An optional `until` with `paused:true` is a future Unix time in seconds. An
indefinite pause survives restarts. It prevents manual advance and releases
waiting-slot reservations. An active execution finishes normally. Paused
definitions still count against configuration limits. Resume makes a waiting
interval due immediately and skips missed cron ticks. Change schedules within
the same kind (interval or cron) to preserve each kind's admission limit.
Schedule and metadata objects replace their previous objects. A changed interval
counts from the edit for a waiting task, or from completion for a running one.
After an uncertain write, read current state and revision before deciding on
another edit. There is no automatic resubmission.

Repeat listings add `active`, `paused_until`, `metadata`, `stats` and state
`paused`. Stats count starts in the last 24 hours. Success percentage and
mean duration use completed runs from that window. Last success and the failure
streak use retained history. Success means a normal exit with code zero.
History contains identifiers, times, exit codes and reasons only.

The administrative monitor and panel expose `GET /api/automations` with
`fleet`, `automations`, `attention` and `now` from cached readings. Only fresh
servers with usable listings contribute. Running and paused counts may overlap
while an active run finishes. Scheduled counts non-paused cron definitions.
There is no extra polling. Public analysis and client links do not gain these
administrative routes. The UI uses same-origin POST `/api/automations/manage`
with name, ID, server binding and optional edit, plus POST
`/api/automations/validate` for a [portable file](schemas/automation.schema.json).
[Example file](schemas/examples/automation.json). Validation starts no jobs.

## Live server capacity

These routes use the worker bearer and exist on `resource_profile = "server"`.
They set three values without a restart: the slots and, since 0.4.9, the memory
of one job (`max_job_memory`) and the memory kept for the machine
(`min_free_memory`). Nothing else of a config can be set from outside.

Edits are on (0.4.9; before, only with the variable below). A local service
environment variable, `SHUTUP_AND_RUN_REMOTE_MAX_SLOTS`, caps the slots an edit may set:
from the locally configured `max_slots` to 256, which is what an absent one means.
`0` turns every edit off, and so does an invalid value. An edit applies to new
admissions immediately and is kept in the existing SQLite history. Existing jobs,
including admitted jobs still starting, keep their slots and their limits. The last
word wins, value by value: one changed in the machine's config after an edit is the
config's from the next start. Lowering the local ceiling can invalidate a saved
override. An older binary uses the original configured values.

**What a job reserves (0.4.9, a Linux server).** The jobs that have not ended may not
reserve more together than the machine's memory less `min_free_memory`. A job that
names its `memory` reserves that. Any other reserves the most its task used in the
last 7 days plus a quarter, in steps of 64 MiB, from 256 MiB up to its limit; and its
whole limit until that task has 3 runs measured, or if one ran out of memory in those
days. A task is one image with one repeat and one name (`COMPUTERNAME`). A running job
that uses more than it reserved counts for what it uses. The container's limit is
not changed by any of this.

- `GET /v1/admin/slots` returns configured and effective slots, the local
  ceiling, revision, resource limits and live usage. Usage and reservations
  can be null when Docker is unavailable. 0.4.9 adds the two memories, in force and as
  configured, this machine's default for the one it keeps, its total, and the least each may be.
- `PUT /v1/admin/slots` stores a permanent adjustment. For example,
  `{"max_slots":4,"revision":0,"operation_id":"0123456789abcdef0123456789abcdef"}`.
  The response has a `change` with the new revision, previous and new capacity,
  server timestamp and operation ID. At most one edit wins each revision.
  Repeating the exact operation while its ID is retained returns the original
  change. `max_job_memory_bytes` and `min_free_memory_bytes` (0.4.9) may be left out,
  and then stay as they are; a server before 0.4.9 answers `400` to them. Invalid input is `400`: `SLOT_EDIT_INVALID`, `SLOT_LOCAL_LIMIT`,
  `CAPACITY_MEMORY_INVALID` (less than 128 MiB for a job or 256 MiB for the machine, or
  the two together above its memory), `CAPACITY_BELOW_REPEAT` (a repeat of this server
  names more memory than that). A stale revision, disabled edit or upgrade in
  progress is `409` with a stable `code`.
- `GET /v1/admin/slots/history?limit=20` lists recent changes, newest first. The
  server keeps 200 changes and accepts limits from 1 to 100. If an edit's
  response is lost, query `?operation_id=ID` to confirm it without another write.
- `GET /v1/admin/checks` returns the same capacity, filtered checks for Docker,
  admission constraints and resources, and a consultative slot estimate based
  on recent measured jobs and the configured memory and CPU limits. It
  never changes settings.
  0.4.9 adds `tasks` (each task of the last 7 days: runs, measured runs, most memory used,
  how often it ran out, what its next run reserves), `fit` (how many fit at once), and
  `suggestion`: `null` until a task has 3 runs measured, else the three values that would serve
  those tasks better, with its `reasons` (none: what is set serves them).

The request and success shapes are in [slot-admin.schema.json](schemas/slot-admin.schema.json).
`slots_free` subtracts both occupied slots and reservations. Treat `draining`
and resource shortage as additional admission conditions. Existing repeats
keep their definitions after a reduction. The limit on new interval repeat
registrations uses the effective capacity. When several repeats are due, the
oldest due time takes priority and creation order breaks ties.

### Reading fleet reports (0.3.5)

The [administrative summary](schemas/monitor-report.schema.json) at
`GET /api/automations` has independent denominators. `fleet.online` needs
a fresh reading and a usable repeat listing when repeats exist.
`capacity.servers_reporting` needs fresh slot counts. A server can
contribute slots even if its repeat listing failed. At zero coverage a sum
of zero means no observations. `slots_free` adds reported free slots after
reservations. Admission still checks resources, drain and concurrency.
Servers expose `max_jobs_per_key` on authenticated `GET /health` for
preflight. Older versions can omit it.

`data_quality` counts missing capacity reports, missing repeat lists on
responding servers and partial reads, including unavailable history or
diagnostics. Readings older than 45 seconds and failed main polls are
excluded. Last good optional readings survive temporary failures. On
`/api/state`, `ended_at`, `repeats_at` and `diagnostics_at` are Unix seconds
of successful samples, with corresponding `*_failed` flags.

One or two consecutive failures (`REPEAT_WARNING`) or a start failure
(`REPEAT_START_FAILED`) count once in `warning`. Three or more consecutive
failures count in `failing` instead. `overdue` can overlap. Paused tasks,
draining and upgrading servers generate no task alerts. A task can have
several reasons. Group by server and ID. Recommendations such as
`INSPECT_RECENT_RUNS` and `WAIT_FOR_FRESH_DATA` are advisory. The optional
`since` is the scheduled or start time where known. Repeat statistics
exclude administrative cancellations from the failure streak and the
success ratio. They remain in recent runs. `last_failure` covers the
sample scanned for the daily statistics and current streak.

The [public analysis summary](schemas/analysis-report.schema.json) uses
counts and pseudonyms only. See [compact mode](MONITOR-WEB.md#compact-analysis).


### Server health extensions (0.3.6)

`GET /v1/admin/checks` adds optional `worker` ([schema](schemas/slot-admin.schema.json)).
Prefer `worker.week.decision` to the legacy recent-job `recommendation` when
present. Only `INCREASE_RECOMMENDED` has a weekly target. `KEEP_CURRENT`,
`REVIEW_CAPACITY` and `INSUFFICIENT_DATA` have a null target. Read
`coverage_percent`, `samples`, `stable_slots`, `no_slots`, `oom_killed`,
`timeouts` and `application_failures` for context. Counts reflect observed
events, including partial hours. Missing storage measurements are null.
All times ending in `_at` and cleanup `at` are Unix seconds.

`/health.machine.maintenance` is the same summary as `worker.maintenance`.
`worker.history` lists up to 30 passes, newest first. On HTTP 200 from
`POST /v1/maintenance/cleanup`, check `status` (`success` or `partial`) and
`errors`. `protected_images` counts skipped candidates. `volumes` counts
standalone prunes and stays zero. `freed_bytes` is an estimate. An interrupted
pass or a failed pass is visible in history. `JOBS_RUNNING`, from a server before
1.0.0, does no work. From 1.0.0 a pass has `untagged` (old copies of images
removed), and its `trigger` may be `low_disk`; `worker.cuts` lists the last 30
logs of other containers that were cut, newest first, and the summary has the
newest as `last_cut` and the limit as `log_limit_bytes` (null: off).
A Windows server's pass has `temp` (0.3.14): `status` `running` in the answer,
then `success` or `interrupted` in the attempt, with `removed`, `freed_bytes`
and `in_use` ([temporary files](SERVER.md#temporary-files-0314)). `temp_days` of
the summary is their age, null where nothing of it is cleaned.
See [worker health](SERVER.md#worker-health-and-cleanup-036) for retention.
Prometheus adds unlabelled `shutup_and_run_` series for cleanup, log capture,
container removal errors, storage, sample coverage and advisory slots.
