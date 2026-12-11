# A task from a person, an agent or n8n

The worker's bearer-token API is the automation interface. The monitor web
panel is an administrator's session, not another public automation credential.
Use the same job request JSON in both. The server remains a single-machine
runner: routing a client's task to a machine and keeping a business task's
identity belong to your caller.

## Validate, submit, observe, cancel

1. On the selected server, prepare the allowlisted image with
   `POST /v1/images/pull`, then read `GET /v1/images/pull?image=...` until ready.
   A `server` defaults to `pull_policy = "never"`: submission does not pull.
2. Use `shutup-and-run job validate task.json --json` on that machine for
   admission validation. The monitor's **Check** uses its current readings and
   checks image readiness. Neither reserves a slot.
3. Submit `POST /v1/jobs` once with a stable `job_key`, and keep the returned
   job id **and selected server**. Use the same key and same server to recover
   from a lost response. Do not move a retry to another machine automatically.
4. Read `GET /v1/jobs/ID` until `status = "exited"`, or receive the existing
   `callback_url` callback. A callback can be delivered again: deduplicate it
   by server and job id. `202` means accepted, not completed. `exited` alone
   does not mean success: check `exit_code` and `reason`.
5. Cancel one run with `DELETE /v1/jobs/ID`. Remove a repeat and stop its
   current run with `DELETE /v1/repeats/ID`; those are different operations.

Example request (illustrative image; replace it with your allowlisted robot):

```json
{
  "image": "ghcr.io/your-org/robot:1.2.3",
  "job_key": "client-42-task-9001",
  "env": {"TASK_ID": "9001", "API_KEY": "REPLACE_SECURELY"},
  "timeout_secs": 900,
  "cpu": 1,
  "memory": "1g",
  "callback_url": "https://your-orchestrator.example/task-finished"
}
```

Do not place real keys in source code, shell history or logs. The runner
passes environment strings directly to Docker, without a shell expansion or
trimming. A command such as `sh -c` can itself expand variables; your image
and application can also reinterpret them.

### n8n

Use the panel's **Copy n8n** as the HTTP Request node's starting point; it
copies placeholders, not stored secrets. Configure its bearer credential in
n8n. Map `job_key` from the incoming business task's stable id, not a timestamp
created on every retry. Map secrets from your credential/secret store.

After the HTTP Request node, branch on status: `202` accepted, `200` an
existing key, `429` or `503` a refusal. Preserve `Retry-After` for the caller's
next attempt. For a lost connection or a proxy `502`, reconcile the same
server/key before deciding to submit again. Do not enable blind node retries
for all POST requests. For `401`/`403`, stop and fix authentication instead of retrying into a ban.
A retained `job_key` prevents duplicates only on that worker and within its
history retention; make the business operation idempotent too. A schedule
answers `201`: registered, with no run yet.
Use polling or a Webhook node for completion; an HTTP
success response is not the business result. No new queue is kept by the worker.

## Verify environment delivery (0.3.2)

On the monitor's task form, choose the server and image, fill `env` directly
or with `{{kv.NAME}}`, then **Verify environment in container**. Confirm the
short diagnostic job. The image must be prepared/allowlisted and must run
`python3` as the supplied command on Linux (an incompatible ENTRYPOINT may
prevent it). This consumes one ordinary slot under the same resource rules.

The diagnostic resolves `{i}` as `1`, assigns its own `{run}`, and then resolves
KV references through the same helpers as a normal push. Stored values are
not interpolated a second time. It retains the image, env and explicit CPU,
memory and shm limits; replaces the command; uses its own unique key and a
30-second timeout; and sends **no repeat, callback or watch link**.

A short-lived random HMAC key is given to the container. It fingerprints each
variable's actual environment bytes; the monitor compares against the bytes
it intended to send. Results show names and `equal`, `different` or `missing`.
Neither values nor fingerprints appear in the result. The job's normal log
contains keyed fingerprints only; the key and values are not logged by the
diagnostic. The monitor keeps expected fingerprints in memory for five
minutes, never in `pushed.json` or the analysis snapshot. A monitor restart
expires the check. The reserved variable is `SHUR_ENV_PROBE_KEY`.

The authenticated panel endpoints are `POST /api/env/check` with
`{"name":"SERVER","request":{"image":"IMAGE","env":{"KEY":"{{kv.KEY}}"}}}`,
then `POST /api/env/result` with `{"name":"SERVER","id":"RETURNED_JOB_ID"}`.
These follow the normal panel session/origin gates and are not exposed to
client links. A pending result is a read, not a reason to launch another job.
If a result read fails, **Check result again** reads the same diagnostic, without
starting another container.

The check does not prove an external API accepts the key, nor that an
untrusted image reports its environment honestly. It adds no network test.

## Required environment and preview

Templates can carry optional monitor metadata `required_env`, a map of
variable name to **allow empty**:

```json
{"required_env":{"API_KEY":false,"OPTIONAL_NOTE":true}}
```

Edit it in the form when saving/loading a template. **Send** includes it beside
`request` in `POST /api/push`. Missing/non-string values fail; empty values fail
unless explicitly allowed. Values containing unresolved `{{...}}` fail. This
validation runs after normal KV resolution and before any copy is submitted.
The metadata is not a worker job field and must not be inserted in `/v1/jobs`.
Old templates default to no requirements. External callers should perform the
same validation on their own resolved request.

The send confirmation lists server, image, limits, repetition, variable names,
KV names and configured proxy variable names. It does not reveal values or
claim that a configured proxy was tested.

## Errors and uncertain cancellation

The shared panel transport handles HTML, malformed JSON, interrupted bodies,
network errors and a 30-second browser timeout. It never inserts a proxy's
HTML in a toast and never retries a write automatically. Transport codes are
`HTTP_INVALID_RESPONSE`, `HTTP_NETWORK_ERROR`, `HTTP_TIMEOUT`; HTTP errors
without a more specific server code use `HTTP_ERROR` (with numeric `status`).

Panel JSON errors add `request_id`, `outcome` (`refused` or `unknown`),
`retryable` (transient failure, **not** permission to repeat a write), and
`safe_to_retry` (read-only request). When observed, they preserve
`upstream_status`, numeric `retry_after` and `cf_ray`. A front proxy that
answers before the panel is handled in the browser using its status and
`CF-Ray`. Keep those references when asking for help. The same `X-Request-ID`
is sent from browser to panel to worker and returned by the application;
worker response bodies, including an empty banned `403`, are unchanged.

After cancelling a repeat the panel independently reads its authoritative
state and the running jobs. It distinguishes repeat removed, run ended, and
outcome unknown. `POST /api/repeats/check` with `{"name":"SERVER","id":"ID"}`
is read-only on the worker. It never repeats DELETE. A confirmed removal does
not imply its current run ended. If the worker is unavailable, no success is
invented; refresh or check its state before trying again.

The worker's DELETE is safe to repeat for the same repeat id. It keeps no
request retry queue: the ordinary history's last run is used if a prior
request removed the repeat but failed to end that run. Already absent repeats
answer `stopped:true, already_removed:true`; `job_ended:null` means the old run's
end could not be confirmed. This does not revive the repeat or cancel another
repeat by its business key.

## Know which image ran

The job API and the administrator's running/ended tables add `image_id`:
the immutable Docker **image configuration digest** inspected on the actual
container after start. It is not the registry manifest digest or the tag's
current target. Old/unmeasured rows have no identity (`null` in lists).
Callbacks and the public analysis/client-link payloads do not gain this field.
This helps distinguish machines whose identical-looking tags run different
builds, without pulling or changing any image.
