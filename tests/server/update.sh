#!/usr/bin/env bash
# install.sh as an update (0.2.53), on a machine with systemd and Docker (CI's
# musl job, x86_64 and aarch64): a worker and a server, each installed fresh
# and then updated by the plain line, with the profile said, with stray
# configs beside it, and with a binary that does not start. Every update must
# keep the profile, the token, the certificate, the config and the history,
# and answer /health with the token it already had.
#
#   sudo bash tests/server/update.sh target/release/shutup-and-run
#
# It removes any install of this machine first (--uninstall --purge), and
# again at the end. No token is printed.
set -euo pipefail

bin=$(realpath "$1")
root=$(cd "$(dirname "$0")/../.." && pwd)
ETC=/etc/shutup-and-run
UNIT=/etc/systemd/system/shutup-and-run.service
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
  echo "FAIL: $*" >&2
  journalctl -u shutup-and-run -n 40 --no-pager >&2 || true
  exit 1
}
ok() { echo "ok: $*"; }
# install.sh with the binary of this build; extra NAME=value pairs first.
run() { env SHUTUP_AND_RUN_BIN="$bin" SHUTUP_AND_RUN_NO_UFW=1 "$@" bash "$root/scripts/install.sh"; }
purge() { bash "$root/scripts/install.sh" --uninstall --purge >/dev/null; }
unit_config() { sed -n 's/^Environment=SHUTUP_AND_RUN_CONFIG=//p' "$UNIT"; }
json_token() { sed -n 's/^ *"token": *"\([^"]*\)".*/\1/p' "$ETC/config.json" | head -n 1; }
env_token() { sed -n 's/^SHUTUP_AND_RUN_TOKEN=//p' "$ETC/env" | head -n 1; }
health() {
  curl -s -o /dev/null -w '%{http_code}' --cacert "$ETC/cert.pem" \
    -H "Authorization: Bearer $1" https://127.0.0.1:8787/health || true
}
api() { curl -fsS --cacert "$ETC/cert.pem" -H "Authorization: Bearer $(json_token)" "$@"; }
fingerprint() { openssl x509 -in "$ETC/cert.pem" -noout -fingerprint -sha256; }
sum() { sha256sum "$1" | awk '{ print $1 }'; }
ended() { api "https://127.0.0.1:8787/v1/jobs?state=ended&limit=500" | jq '.jobs | length'; }

purge || true
docker pull -q hello-world >/dev/null

# 1. A worker, fresh: config.toml and env, its token answers.
run SHUTUP_AND_RUN_ALLOWLIST=hello-world >"$work/out" 2>&1 || { cat "$work/out"; fail "fresh worker install"; }
[[ "$(unit_config)" == "$ETC/config.toml" ]] || fail "a fresh worker runs on $(unit_config)"
[[ ! -e "$ETC/config.json" ]] || fail "a fresh worker wrote config.json"
token=$(env_token)
[[ "$(health "$token")" == 200 ]] || fail "a fresh worker does not answer its token"
ok "fresh worker"

# 2. The worker updated by the plain line, then with the profile said.
fp=$(fingerprint)
toml=$(sum "$ETC/config.toml")
for profile in "" worker; do
  run SHUTUP_AND_RUN_PROFILE="$profile" >"$work/out" 2>&1 || { cat "$work/out"; fail "worker update (profile '${profile}')"; }
  [[ "$(unit_config)" == "$ETC/config.toml" ]] || fail "the worker's update moved it to $(unit_config)"
  [[ "$(env_token)" == "$token" ]] || fail "the worker's update changed its token"
  [[ "$(fingerprint)" == "$fp" ]] || fail "the worker's update changed its certificate"
  [[ "$(sum "$ETC/config.toml")" == "$toml" ]] || fail "the worker's update changed config.toml"
  [[ ! -e "$ETC/config.json" ]] || fail "the worker's update wrote config.json"
  [[ "$(health "$token")" == 200 ]] || fail "the updated worker does not answer its token"
done
ok "worker updated, profile unset and worker"

purge

# 3. A server, fresh: config.json only, Restart=always.
run SHUTUP_AND_RUN_PROFILE=server SHUTUP_AND_RUN_ALLOWLIST=hello-world SHUTUP_AND_RUN_MAX_SLOTS=3 \
  >"$work/out" 2>&1 || { cat "$work/out"; fail "fresh server install"; }
[[ "$(unit_config)" == "$ETC/config.json" ]] || fail "a fresh server runs on $(unit_config)"
[[ ! -e "$ETC/config.toml" && ! -e "$ETC/env" ]] || fail "a fresh server wrote a worker's config.toml or env"
grep -q '^Restart=always$' "$UNIT" || fail "a fresh server is not Restart=always"
token=$(json_token)
[[ "$(health "$token")" == 200 ]] || fail "a fresh server does not answer its token"
# One job in its history.
api -H 'Content-Type: application/json' -d '{"image":"hello-world"}' https://127.0.0.1:8787/v1/jobs >/dev/null
for _ in $(seq 1 60); do
  [[ "$(ended)" -ge 1 ]] && break
  sleep 1
done
jobs=$(ended)
[[ "$jobs" -ge 1 ]] || fail "the server's job did not end"
ok "fresh server, ${jobs} job in its history"

# 4. The server updated by the plain line, then with the profile said.
fp=$(fingerprint)
json=$(sum "$ETC/config.json")
check_server() {
  [[ "$(unit_config)" == "$ETC/config.json" ]] || fail "$1: the server now runs on $(unit_config)"
  grep -q '^Restart=always$' "$UNIT" || fail "$1: the server is no longer Restart=always"
  [[ "$(json_token)" == "$token" ]] || fail "$1: the server's token changed"
  [[ "$(fingerprint)" == "$fp" ]] || fail "$1: the server's certificate changed"
  [[ "$(sum "$ETC/config.json")" == "$json" ]] || fail "$1: config.json changed"
  [[ "$(health "$token")" == 200 ]] || fail "$1: the server does not answer its token"
  [[ "$(SHUTUP_AND_RUN_CONFIG=$ETC/config.json /usr/local/bin/shutup-and-run config get max_slots)" == 3 ]] ||
    fail "$1: max_slots was not kept"
  [[ "$(ended)" == "$jobs" ]] || fail "$1: the history lost jobs"
}
run >"$work/out" 2>&1 || { cat "$work/out"; fail "server update by the plain line"; }
grep -q "updating the server profile" "$work/out" || fail "the plain line did not say it updates a server"
[[ ! -e "$ETC/config.toml" && ! -e "$ETC/env" ]] || fail "the plain line wrote a worker's config.toml or env on a server"
check_server "plain line"
run SHUTUP_AND_RUN_PROFILE=server >"$work/out" 2>&1 || { cat "$work/out"; fail "server update with the profile"; }
check_server "SHUTUP_AND_RUN_PROFILE=server"
ok "server updated, profile unset and server"

# 5. SHUTUP_AND_RUN_PROFILE=worker on a server: refused, nothing changed.
before=$(sum /usr/local/bin/shutup-and-run)
if run SHUTUP_AND_RUN_PROFILE=worker >"$work/out" 2>&1; then
  fail "SHUTUP_AND_RUN_PROFILE=worker turned a server into a worker"
fi
grep -q "would turn it into a worker" "$work/out" || { cat "$work/out"; fail "the refusal does not say why"; }
[[ ! -e "$ETC/config.toml" && ! -e "$ETC/env" ]] || fail "the refusal wrote config.toml or env"
[[ "$(sum /usr/local/bin/shutup-and-run)" == "$before" ]] || fail "the refusal replaced the binary"
check_server "after the refusal of worker"
ok "worker refused on a server"

# 6. A worker's config.toml and env beside the server's config.json, as an
# update before 0.2.53 left them: the plain line keeps the server and says so.
# What that install.sh wrote (a worker's config.toml, TLS, the same history).
cat >"$ETC/config.toml" <<EOF
listen = "0.0.0.0:8787"
max_slots = 1
allowlist = [
  "hello-world",
]
tls_cert = "$ETC/cert.pem"
tls_key = "$ETC/key.pem"
history_path = "/var/lib/shutup-and-run/jobs.sqlite"
EOF
printf 'SHUTUP_AND_RUN_TOKEN=%s\n' "$(openssl rand -hex 32)" >"$ETC/env"
chmod 600 "$ETC/config.toml" "$ETC/env"
run >"$work/out" 2>&1 || { cat "$work/out"; fail "server update beside a stray config.toml"; }
grep -q "CONFIG_FILES_BOTH" "$work/out" || fail "the update did not name the second config"
[[ -e "$ETC/config.toml" && -e "$ETC/env" ]] || fail "the update removed a file"
check_server "beside a stray config.toml"
doctor=$(/usr/local/bin/shutup-and-run doctor --json || true)
jq -e '.checks[] | select(.code == "CONFIG_FILES_BOTH")' <<<"$doctor" >/dev/null ||
  fail "doctor does not warn CONFIG_FILES_BOTH"
ok "stray config.toml and env kept, named, server kept"

# 7. The state that update left: the unit on config.toml, so the server's
# token gets 401. The plain line changes nothing and says which to choose;
# SHUTUP_AND_RUN_PROFILE=server puts the server back.
sed -i "s|^Environment=SHUTUP_AND_RUN_CONFIG=.*|Environment=SHUTUP_AND_RUN_CONFIG=$ETC/config.toml|" "$UNIT"
systemctl daemon-reload
systemctl reset-failed shutup-and-run >/dev/null 2>&1 || true
systemctl restart shutup-and-run
# One wrong token, under the ban's three: what the monitor met.
code=000
for _ in $(seq 1 50); do
  code=$(health "$token")
  [[ "$code" != 000 ]] && break
  sleep 0.2
done
[[ "$code" == 401 ]] || fail "the broken state was not reproduced (${code})"
if run >"$work/out" 2>&1; then
  fail "the plain line chose a profile with two configs and the unit on config.toml"
fi
grep -q "SHUTUP_AND_RUN_PROFILE=server" "$work/out" || { cat "$work/out"; fail "the refusal does not name the choice"; }
[[ "$(unit_config)" == "$ETC/config.toml" ]] || fail "the refusal changed the unit"
run SHUTUP_AND_RUN_PROFILE=server >"$work/out" 2>&1 || { cat "$work/out"; fail "repair with SHUTUP_AND_RUN_PROFILE=server"; }
check_server "repaired"
ok "two configs: refused, then repaired by the profile"
rm -f "$ETC/config.toml" "$ETC/env"

# 8. A binary that does not start: the previous binary and unit come back.
printf '#!/bin/sh\nexit 1\n' >"$work/broken"
chmod 755 "$work/broken"
before=$(sum /usr/local/bin/shutup-and-run)
if env SHUTUP_AND_RUN_BIN="$work/broken" SHUTUP_AND_RUN_NO_UFW=1 bash "$root/scripts/install.sh" >"$work/out" 2>&1; then
  fail "an update to a binary that does not start succeeded"
fi
grep -q "rolled back" "$work/out" || { cat "$work/out"; fail "the failed update did not roll back"; }
[[ "$(sum /usr/local/bin/shutup-and-run)" == "$before" ]] || fail "the previous binary is not back"
for _ in $(seq 1 50); do
  [[ "$(health "$token")" == 200 ]] && break
  sleep 0.2
done
check_server "after the rollback"
ok "broken binary rolled back"

# 9. `shutup-and-run upgrade` (0.2.62): the same update by name. A setting
# of the caller's shell that would change what the machine is does not reach
# the script: the server stays a server.
SHUTUP_AND_RUN_PROFILE=worker SHUTUP_AND_RUN_NO_UFW=1 /usr/local/bin/shutup-and-run upgrade \
  --bin "$bin" --script "$root/scripts/install.sh" >"$work/out" 2>&1 || { cat "$work/out"; fail "upgrade of a server"; }
grep -q "updating the server profile" "$work/out" || { cat "$work/out"; fail "upgrade did not update the server"; }
check_server "upgrade"
ok "upgrade keeps the server"

purge

# 10. A machine with the relay only: upgrade replaces the binary and starts
# the relay again, and installs no worker, no Docker step, no config.
env SHUTUP_AND_RUN_BIN="$bin" SHUTUP_AND_RUN_NO_UFW=1 SHUTUP_AND_RUN_RELAY_SERVER=1 \
  SHUTUP_AND_RUN_RELAY_AGENTS=127.0.0.1:17000 SHUTUP_AND_RUN_RELAY_PROXY=127.0.0.1:18080 \
  bash "$root/scripts/install.sh" >"$work/out" 2>&1 || { cat "$work/out"; fail "relay install"; }
relay_unit=$(sum /etc/systemd/system/shutup-and-run-relay.service)
started=$(systemctl show -p ActiveEnterTimestampMonotonic --value shutup-and-run-relay)
SHUTUP_AND_RUN_NO_UFW=1 /usr/local/bin/shutup-and-run upgrade --bin "$bin" --script "$root/scripts/install.sh" \
  >"$work/out" 2>&1 || { cat "$work/out"; fail "upgrade of a relay"; }
grep -q "^upgraded: " "$work/out" || { cat "$work/out"; fail "the relay's upgrade did not say so"; }
[[ ! -e "$UNIT" ]] || fail "upgrade installed a worker on a relay"
[[ ! -e "$ETC/config.toml" && ! -e "$ETC/config.json" ]] || fail "upgrade wrote a worker's config on a relay"
[[ "$(sum /etc/systemd/system/shutup-and-run-relay.service)" == "$relay_unit" ]] || fail "upgrade changed the relay's unit"
systemctl is-active --quiet shutup-and-run-relay || fail "the relay does not run after the upgrade"
[[ "$(systemctl show -p ActiveEnterTimestampMonotonic --value shutup-and-run-relay)" != "$started" ]] ||
  fail "the relay was not started again on the new binary"
ok "upgrade of a relay only"

# 11. Nothing installed: nothing to upgrade, said so.
purge
if "$bin" upgrade --bin "$bin" --script "$root/scripts/install.sh" >"$work/out" 2>&1; then
  fail "upgrade with nothing installed succeeded"
fi
grep -q "nothing to upgrade" "$work/out" || { cat "$work/out"; fail "upgrade with nothing installed did not say why"; }
ok "nothing to upgrade"

purge
echo "update: all passed ($(uname -m))"
