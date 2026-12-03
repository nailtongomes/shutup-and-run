#!/usr/bin/env bash
# A server reached through the relay (0.2.50) on one Linux machine: a relay
# of TLS on loopback (a self-signed certificate, pinned), a worker with
# resource_profile = "server" that listens on loopback only and dials the
# relay with its `reach` line, and curl at https://RELAY/s/ID/... with the
# server's token. Also: a wrong token is the server's 401, the servers'
# token is the only one that lets a server in, a server is listed apart from
# the PCs and is no proxy, a suspended one answers 403, and the relay
# restarted is reached again. Run as root (the Docker socket).
#
#   cargo build --release --locked
#   sudo bash tests/server/reach.sh target/release/shutup-and-run
#
# It removes everything on exit.
set -euo pipefail

BIN="$(readlink -f "${1:?usage: reach.sh <binary>}")"
WORK="$(mktemp -d)"
AGENTS=127.0.0.1:17010
PROXY=127.0.0.1:18090
API_PORT=18796
ID=vm-test-1
RELAY_URL="https://${AGENTS}"
URL="${RELAY_URL}/s/${ID}"
rand() { head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
PCS_TOKEN="$(rand)"
ADMIN="$(rand)"
SECRET="$(rand)"
API_TOKEN="$(rand)"
# The servers' token: HMAC-SHA256 of a fixed text under the operator's
# token (relay::servers_token), what the monitor puts in the line.
SERVERS_TOKEN="$(printf 'shutup-and-run servers 1' | openssl dgst -sha256 -hmac "$ADMIN" | sed 's/^.*= //')"

RELAY_PID=""
WORKER_PID=""
# shellcheck disable=SC2317,SC2329
cleanup() {
  for pid in "$WORKER_PID" "$RELAY_PID"; do
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; fi
  done
  wait 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail=0
pass() { echo "PASS: $1"; }
bad() {
  echo "FAIL: $1"
  fail=1
}

printf '%s\n' "$PCS_TOKEN" >"$WORK/token"
printf '%s\n' "$ADMIN" >"$WORK/admin_token"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 2 \
  -subj /CN=relay.local -addext subjectAltName=IP:127.0.0.1 \
  -keyout "$WORK/key.pem" -out "$WORK/cert.pem" 2>/dev/null
PIN="$(openssl x509 -in "$WORK/cert.pem" -noout -fingerprint -sha256 | sed 's/^[^=]*=//; s/://g')"

start_relay() {
  "$BIN" relay --agents "$AGENTS" --proxy "$PROXY" --token-file "$WORK/token" \
    --admin-token-file "$WORK/admin_token" --tls-cert "$WORK/cert.pem" --tls-key "$WORK/key.pem" \
    >>"$WORK/relay.log" 2>&1 &
  RELAY_PID=$!
}

start_worker() {
  local reach="$1"
  SHUTUP_AND_RUN_CONFIG="$WORK/config.toml" SHUTUP_AND_RUN_TOKEN="$API_TOKEN" \
    SHUTUP_AND_RUN_REACH="$reach" "$BIN" serve >>"$WORK/worker.log" 2>&1 &
  WORKER_PID=$!
}

stop_worker() {
  kill "$WORKER_PID" 2>/dev/null || true
  wait "$WORKER_PID" 2>/dev/null || true
  WORKER_PID=""
}

# curl through the relay, with the relay's certificate: prints the status code.
code() {
  curl -s -o "$WORK/body" -w '%{http_code}' --max-time 15 --cacert "$WORK/cert.pem" "$@" || true
}

reached() {
  for _ in $(seq 1 30); do
    if [[ "$(code -H "Authorization: Bearer ${API_TOKEN}" "${URL}/health")" == 200 ]]; then
      return 0
    fi
    sleep 1
  done
  return 1
}

cat >"$WORK/config.toml" <<TOML
listen = "127.0.0.1:${API_PORT}"
http = true
resource_profile = "server"
max_slots = 2
max_job_memory = "64m"
min_free_memory = "256m"
min_free_disk = "1g"
default_job_shm = "0"
allowlist = ["alpine"]
history_path = "${WORK}/jobs.sqlite"
TOML

start_relay
sleep 1

# The PCs' token does not make a server.
start_worker "sars://${ID}:${SECRET}@${AGENTS}?token=${PCS_TOKEN}&pin=${PIN}"
sleep 4
if [[ "$(code -H "Authorization: Bearer ${API_TOKEN}" "${URL}/health")" == 503 ]]; then
  pass "a server with the PCs' token is refused; its route answers 503"
else
  bad "a server joined with the PCs' token"
fi
if grep -q "servers' token" "$WORK/relay.log"; then
  pass "the relay says why"
else
  bad "the relay's log does not say it wants the servers' token"
fi
if grep -q -- "$PCS_TOKEN\|$SECRET" "$WORK/relay.log" "$WORK/worker.log"; then
  bad "a log carries a secret"
fi
stop_worker

REACH="sars://${ID}:${SECRET}@${AGENTS}?token=${SERVERS_TOKEN}&pin=${PIN}"
start_worker "$REACH"
if reached; then
  pass "GET /s/${ID}/health through the relay"
else
  bad "the server is not reached through the relay"
  tail -n 20 "$WORK/relay.log" "$WORK/worker.log" || true
  exit 1
fi

if [[ "$(code "${URL}/v1/jobs?state=running")" == 401 ]]; then
  pass "no token: the server's own 401"
else
  bad "a request without the token was not refused"
fi
if [[ "$(code -H "Authorization: Bearer wrong-token-0000" "${URL}/v1/jobs?state=running")" == 401 ]]; then
  pass "a wrong token: 401"
else
  bad "a wrong token was not refused"
fi
if [[ "$(code -H "Authorization: Bearer ${API_TOKEN}" "${URL}/v1/jobs?state=running")" == 200 ]]; then
  pass "GET /v1/jobs?state=running with the token"
else
  bad "the job list did not answer through the relay"
fi
# A push: the image is not prepared and the server's pull policy is never.
if [[ "$(code -X POST -H "Authorization: Bearer ${API_TOKEN}" -H 'Content-Type: application/json' \
  --data '{"image":"alpine:3.20","command":["true"]}' "${URL}/v1/jobs")" == 409 ]] \
  && grep -q IMAGE_NOT_PRESENT "$WORK/body"; then
  pass "a push is answered by the server (409 IMAGE_NOT_PRESENT)"
else
  bad "a push did not get the server's answer"
fi
# Ten at once: each takes one of the server's connections.
many=()
for i in $(seq 1 10); do
  code -H "Authorization: Bearer ${API_TOKEN}" "${URL}/health" >"$WORK/many.$i" &
  many+=("$!")
done
for pid in "${many[@]}"; do wait "$pid" || true; done
if [[ "$(cat "$WORK"/many.* | tr -d '\n')" == "$(printf '200%.0s' $(seq 1 10))" ]]; then
  pass "ten requests at once"
else
  bad "ten requests at once: $(cat "$WORK"/many.* | tr '\n' ' ')"
fi

if [[ "$(code -H "Authorization: Bearer ${ADMIN}" "${RELAY_URL}/pcs")" == 200 ]] \
  && grep -q "\"servers\":\[{[^]]*\"id\":\"${ID}\"" "$WORK/body" \
  && ! grep -q "\"pcs\":\[{[^]]*\"id\":\"${ID}\"" "$WORK/body"; then
  pass "/pcs lists the server apart from the PCs"
else
  bad "/pcs: $(cat "$WORK/body")"
fi
if [[ "$(code -H "Authorization: Bearer ${ADMIN}" "${RELAY_URL}/pcs/${ID}/secret")" == 404 ]]; then
  pass "a server's secret is not given"
else
  bad "the relay gave a server's secret"
fi
proxied="$(curl -s -o /dev/null -w '%{http_connect}' --max-time 10 --noproxy '' --proxy-cacert "$WORK/cert.pem" \
  -x "https://${ID}:${SECRET}@${PROXY}" https://example.com/ || true)"
if [[ "$proxied" == 407 ]]; then
  pass "a server is no proxy"
else
  bad "the proxy answered a server's login with ${proxied}"
fi

code -X POST -H "Authorization: Bearer ${ADMIN}" "${RELAY_URL}/pcs/${ID}/suspend" >/dev/null
if [[ "$(code -H "Authorization: Bearer ${API_TOKEN}" "${URL}/health")" == 403 ]]; then
  pass "suspended: 403"
else
  bad "a suspended server was reached"
fi
code -X POST -H "Authorization: Bearer ${ADMIN}" "${RELAY_URL}/pcs/${ID}/resume" >/dev/null

kill "$RELAY_PID" 2>/dev/null || true
wait "$RELAY_PID" 2>/dev/null || true
start_relay
if reached; then
  pass "reached again after the relay restarted"
else
  bad "not reached after the relay restarted"
fi

if SHUTUP_AND_RUN_CONFIG="$WORK/config.toml" SHUTUP_AND_RUN_TOKEN="$API_TOKEN" SHUTUP_AND_RUN_REACH="$REACH" \
  "$BIN" doctor --json >"$WORK/doctor.json" 2>/dev/null || true; then
  if grep -q -- "$SECRET\|$SERVERS_TOKEN" "$WORK/doctor.json" "$WORK/relay.log" "$WORK/worker.log"; then
    bad "the doctor or a log carries the reach line's secret"
  else
    pass "no secret of the reach line in the doctor or the logs"
  fi
fi

if [[ "$fail" -ne 0 ]]; then
  tail -n 30 "$WORK/relay.log" "$WORK/worker.log" || true
  exit 1
fi
echo "all passed"
