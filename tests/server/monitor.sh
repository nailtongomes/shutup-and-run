#!/usr/bin/env bash
# `shutup-and-run monitor` against a real server over TLS: a worker with
# resource_profile = "server" and a self-signed certificate made here, and a
# monitor on loopback with its own HOME. The fingerprint is read and pinned;
# a wrong one sends nothing (MONITOR_CERT_CHANGED); the right one shows the
# slots and a running job, which the monitor cancels; the same job_key says
# it already ran and {run} makes a new one; a burst takes what fits and is
# safe to send again; a wrong token stops
# the polling before the server's ban; the export carries the list and the
# file is mode 600; a snapshot sealed with a password restores the monitor
# on a second one (a new PC). Run as root (the Docker socket).
#
#   sudo bash tests/server/monitor.sh target/release/shutup-and-run
#
# It removes everything on exit. alpine:latest comes from Docker Hub when it
# answers, else from the machine.
set -euo pipefail

BIN="$(readlink -f "${1:?usage: monitor.sh <binary>}")"
WORK="$(mktemp -d)"
PORT=18797
MPORT=18798
URL="https://127.0.0.1:${PORT}"
MON="http://127.0.0.1:${MPORT}"
MPORT2=18799
MON2="http://127.0.0.1:${MPORT2}"
TOKEN="$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"

openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=monitor-test" \
  -addext "subjectAltName = IP:127.0.0.1" \
  -keyout "$WORK/key.pem" -out "$WORK/cert.pem" >/dev/null 2>&1
FP="$(openssl x509 -in "$WORK/cert.pem" -noout -fingerprint -sha256 | sed 's/^[^=]*=//')"

cat >"$WORK/config.toml" <<TOML
listen = "127.0.0.1:${PORT}"
tls_cert = "${WORK}/cert.pem"
tls_key = "${WORK}/key.pem"
resource_profile = "server"
max_slots = 2
max_job_memory = "64m"
min_free_memory = "256m"
min_free_disk = "1g"
default_job_shm = "0"
allowlist = ["alpine"]
auth_failures = 2
history_path = "${WORK}/jobs.sqlite"
TOML

WORKER_PID=""
MONITOR_PID=""
MONITOR2_PID=""
# shellcheck disable=SC2317,SC2329
cleanup() {
  for pid in "$WORKER_PID" "$MONITOR_PID" "$MONITOR2_PID"; do
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; fi
  done
  wait 2>/dev/null || true
  docker ps -aq --filter label=shutup-and-run=1 | xargs -r docker rm -f >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail=0
check() { if "$@"; then echo "PASS: $DESC"; else echo "FAIL: $DESC"; fail=1; fi; }
# shellcheck disable=SC2329 # called through check
is() { [[ "$1" == "$2" ]] || { echo "      got: $1"; echo "   wanted: $2"; return 1; }; }
# The page's own calls: loopback, and its own Origin on a POST.
mon() { # path [json]
  if [[ $# -gt 1 ]]; then
    curl -sS -H "Origin: $MON" -H 'Content-Type: application/json' -d "$2" "$MON$1"
  else
    curl -sS "$MON$1"
  fi
}
server() { mon /api/state | jq -c '.servers[0]'; }
until_state() { # jq filter, seconds
  for _ in $(seq 1 "$2"); do
    [[ "$(server | jq -r "$1")" == true ]] && return 0
    sleep 1
  done
  return 1
}
api() { curl -sS --cacert "$WORK/cert.pem" -H "Authorization: Bearer $TOKEN" "$@"; }

docker pull -q alpine:latest >/dev/null 2>&1 || docker image inspect alpine:latest >/dev/null

SHUTUP_AND_RUN_CONFIG="$WORK/config.toml" SHUTUP_AND_RUN_TOKEN="$TOKEN" \
  "$BIN" serve >>"$WORK/worker.log" 2>&1 &
WORKER_PID=$!
mkdir -p "$WORK/home"
env -u XDG_CONFIG_HOME HOME="$WORK/home" "$BIN" monitor serve --port "$MPORT" >>"$WORK/monitor.log" 2>&1 &
MONITOR_PID=$!
for _ in $(seq 1 100); do
  api -o /dev/null -f "$URL/health" 2>/dev/null && curl -fsS -o /dev/null "$MON/" 2>/dev/null && break
  sleep 0.1
done

DESC="the page, its script and the manual load"
check is "$(for p in / /app.js /style.css /docs; do curl -s -o /dev/null -w '%{http_code} ' "$MON$p"; done)" "200 200 200 200 "
DESC="a POST from another origin is refused"
check is "$(curl -s -o /dev/null -w '%{http_code}' -H 'Origin: https://evil.example' -X POST "$MON/api/export")" 403

DESC="'read from the server' gives the fingerprint openssl gives"
check is "$(mon /api/fingerprint "{\"url\":\"$URL\"}" | jq -r .fingerprint)" "$FP"

WRONG="$(printf '00:%.0s' $(seq 1 31))00"
mon /api/servers "{\"name\":\"s1\",\"url\":\"$URL\",\"token\":\"$TOKEN\",\"fingerprint\":\"$WRONG\"}" >/dev/null
DESC="a wrong fingerprint: MONITOR_CERT_CHANGED, and it keeps trying"
check until_state '.code == "MONITOR_CERT_CHANGED" and .stopped == false' 20

mon /api/servers "{\"name\":\"s1\",\"url\":\"$URL\",\"token\":\"$TOKEN\",\"fingerprint\":\"$FP\"}" >/dev/null
DESC="the pinned fingerprint: health, profile server and 2 slots"
check until_state '.code == null and .health.slots_total == 2 and .health.machine.profile == "server"' 20
DESC="the state never carries the token"
check is "$(mon /api/state | grep -c "$TOKEN" || true)" 0

pushed="$(api -H 'Content-Type: application/json' -d '{"image":"alpine:latest","command":["sleep","60"],"job_key":"monitor-1"}' "$URL/v1/jobs")"
id="$(jq -r '.id // empty' <<<"$pushed")"
DESC="the server takes a job"
check test -n "$id" || echo "      the answer: $pushed"
mon /api/servers/retry '{"name":"s1"}' >/dev/null
DESC="the running job is in the table, with its job_key"
check until_state "[.jobs.jobs[] | select(.id == \"$id\" and .job_key == \"monitor-1\")] | length == 1" 20
DESC="the monitor cancels it (DELETE through the pinned connection)"
check is "$(mon /api/cancel "{\"name\":\"s1\",\"id\":\"$id\"}" | jq -r .ok)" true
DESC="the slot is free again"
check until_state '.health.slots_used == 0' 30
DESC="the cancelled job is in the ended list, launcher_kill"
check until_state "[.ended.jobs[] | select(.id == \"$id\" and .reason == \"launcher_kill\")] | length == 1" 20
DESC="its log through the monitor (GET /v1/jobs/{id}?logs=true)"
check is "$(mon /api/log "{\"name\":\"s1\",\"id\":\"$id\"}" | jq -r '.ok and (.answer.logs | type == "string")')" true
again_key="$(mon /api/push '{"name":"s1","request":{"image":"alpine:latest","command":["sleep","60"],"job_key":"monitor-1"}}')"
DESC="the same job_key again: 200, and the monitor says it already ran (launcher_kill)"
check is "$(jq -r '"\(.already_there) \(.already_ended) \(.jobs[0].job_status) \(.jobs[0].job_reason)"' <<<"$again_key")" "1 1 exited launcher_kill"
fresh="$(mon /api/push '{"name":"s1","request":{"image":"alpine:latest","command":["sleep","60"],"job_key":"monitor-1-{run}"}}')"
DESC="{run} in the job_key: a new job, its key the run's UTC time"
check is "$(jq -r '"\(.accepted) \(.jobs[0].job_key == "monitor-1-\(.run)") \(.run | test("^[0-9]{8}-[0-9]{6}$"))"' <<<"$fresh")" "1 true true"
fresh_id="$(jq -r '.jobs[0].id // empty' <<<"$fresh")"
if [[ -n "$fresh_id" ]]; then api -o /dev/null -X DELETE "$URL/v1/jobs/$fresh_id"; fi
DESC="more of the ended list on request (limit 100)"
check is "$(mon /api/ended '{"name":"s1","limit":100}' | jq -r --arg id "$id" '.answer.limit == 100 and ([.answer.jobs[] | select(.id == $id)] | length == 1)')" true
DESC="an image that is not there: image_not_present, for the page's 'prepare' button"
check is "$(mon /api/push '{"name":"s1","request":{"image":"alpine:0.0-not-here","command":["true"]}}' | jq -r .first_problem.reason)" image_not_present
DESC="the charts have points"
check until_state '(.history | length) >= 2' 20
DESC="the slots are free before the burst"
check until_state '.health.slots_used == 0' 30

VALUE="fictitious-$RANDOM-value"
mon /api/kv "{\"name\":\"MON_VALUE\",\"value\":\"$VALUE\"}" >/dev/null
REQ='{"name":"s1","count":4,"request":{"image":"alpine:latest","command":["sleep","60"],"job_key":"burst-{i}","env":{"N":"{i}","V":"{{kv.MON_VALUE}}"}}}'
burst="$(mon /api/push "$REQ")"
DESC="a burst of 4 to 2 slots: 2 accepted, 2 refused no_slots with Retry-After"
check is "$(jq -r '"\(.accepted) \(.by_answer["429 no_slots"]) \(.retry_after)"' <<<"$burst")" "2 2 15"
DESC="the stored value reached the container, numbered copies apart"
first="$(jq -r '.jobs[0].id' <<<"$burst")"
# 202 comes before the container exists: wait for it.
env_of_first=""
for _ in $(seq 1 60); do
  env_of_first="$(docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "shutup-and-run-$first" 2>/dev/null | grep -E '^(N|V)=' | sort | tr '\n' ' ' || true)"
  [[ -n "$env_of_first" ]] && break
  sleep 0.5
done
check is "$env_of_first" "N=1 V=$VALUE "
DESC="the value is in no answer, state or log of the monitor"
check is "$(printf '%s' "$burst" | grep -c "$VALUE"; mon /api/state | grep -c "$VALUE"; grep -c "$VALUE" "$WORK/monitor.log")" "$(printf '0\n0\n0')"
again="$(mon /api/push "$REQ")"
DESC="the same burst again: the 2 are already there, nothing new"
check is "$(jq -r '"\(.accepted) \(.already_there)"' <<<"$again")" "0 2"
for bid in $(jq -r '.jobs[] | .id // empty' <<<"$burst"); do api -o /dev/null -X DELETE "$URL/v1/jobs/$bid"; done
DESC="the burst's jobs cancelled, the slots free"
check until_state '.health.slots_used == 0' 30

DESC="paused through the monitor: a push is refused 503 draining"
mon /api/drain '{"name":"s1","draining":true}' >/dev/null
check is "$(api -s -o /dev/null -w '%{http_code}' -H 'Content-Type: application/json' -d '{"image":"alpine:latest","command":["true"]}' "$URL/v1/jobs")" 503
mon /api/drain '{"name":"s1","draining":false}' >/dev/null
DESC="resumed through the monitor"
check until_state '.health.draining == false' 20

mon /api/servers "{\"name\":\"s1\",\"url\":\"$URL\",\"token\":\"wrong-token-0123456789\",\"fingerprint\":\"$FP\"}" >/dev/null
DESC="a wrong token: MONITOR_TOKEN_REJECTED, and the polling stops"
check until_state '.code == "MONITOR_TOKEN_REJECTED" and .stopped == true' 20
sleep 17 # more than one round of polling
DESC="no second try: the server (auth_failures = 2) did not ban this address"
check is "$(api -s -o /dev/null -w '%{http_code}' "$URL/health")" 200

mon /api/servers "{\"name\":\"s1\",\"url\":\"$URL\",\"token\":\"$TOKEN\",\"fingerprint\":\"$FP\"}" >/dev/null
DESC="the right token again: it reads at once"
check until_state '.code == null and .stopped == false' 20
DESC="the export is the backup, token included"
check is "$(mon /api/export '{}' | jq -r --arg t "$TOKEN" '.servers[0].token == $t' 2>/dev/null || true)" true
DESC="monitor.json is mode 600"
check is "$(stat -c %a "$WORK/home/.config/shutup-and-run/monitor.json")" 600

PASS="fictitious-pass-$RANDOM"
sealed="$(mon /api/export "{\"password\":\"$PASS\",\"page\":{\"monitor.lang\":\"pt\"}}")"
DESC="a snapshot sealed with a password: no token, no value, no address in the clear"
check is "$(grep -c -e "$TOKEN" -e "$VALUE" -e "127.0.0.1" <<<"$sealed" || true) $(jq -r .snapshot <<<"$sealed")" "0 shutup-and-run monitor snapshot"
mkdir -p "$WORK/home2"
env -u XDG_CONFIG_HOME HOME="$WORK/home2" "$BIN" monitor serve --port "$MPORT2" >>"$WORK/monitor2.log" 2>&1 &
MONITOR2_PID=$!
for _ in $(seq 1 100); do curl -fsS -o /dev/null "$MON2/" 2>/dev/null && break; sleep 0.1; done
mon2() { curl -sS -H "Origin: $MON2" -H 'Content-Type: application/json' -d "$2" "$MON2$1"; }
restore() { # password preview
  jq -c --arg p "$1" --argjson v "$2" '{file: ., password: $p, replace: true, preview: $v}' <<<"$sealed"
}
DESC="on a new PC, without the password: it asks for it"
check is "$(mon2 /api/import "$(restore "" true)" | jq -r .needs_password)" true
DESC="the preview names what comes, changes nothing"
check is "$(mon2 /api/import "$(restore "$PASS" true)" | jq -c '[.changes.servers.add, .changes.values.add, .page]'; curl -sS "$MON2/api/state" | jq '.servers | length')" "$(printf '[["s1"],["MON_VALUE"],{"monitor.lang":"pt"}]\n0')"
mon2 /api/import "$(restore "$PASS" false)" >/dev/null
DESC="restored: the new monitor reads the server with the same token and pin"
for _ in $(seq 1 20); do
  [[ "$(curl -sS "$MON2/api/state" | jq -r '.servers[0].health.slots_total // empty')" == 2 ]] && break
  sleep 1
done
check is "$(curl -sS "$MON2/api/state" | jq -r '"\(.servers[0].name) \(.servers[0].code) \(.servers[0].health.slots_total) \(.kv | join(","))"')" "s1 null 2 MON_VALUE"
DESC="the restored monitor.json is the same list, mode 600"
check is "$(cmp -s "$WORK/home/.config/shutup-and-run/monitor.json" "$WORK/home2/.config/shutup-and-run/monitor.json" && echo same) $(stat -c %a "$WORK/home2/.config/shutup-and-run/monitor.json")" "same 600"

if [[ "$fail" != 0 ]]; then
  echo "--- monitor log"; tail -n 40 "$WORK/monitor.log"
  echo "--- worker log"; grep -v status-file "$WORK/worker.log" | tail -n 40
  exit 1
fi
echo "monitor: all passed"
