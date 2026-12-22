#!/usr/bin/env bash
# The web panel's image as examples/monitor/compose.yml runs it (read only,
# a volume on /data, loopback only), with a static binary: no credential
# yet, the credential made in the container, a wrong one refused, a server
# added, a client link made and opened, the client's view (and nothing of
# the administrator's), its permissions changed, the screens' name kept
# apart from the panel's, the link rotated, and the access log. In CI (the
# musl job) and by hand:
#
#   bash tests/monitor/web-image.sh target/x86_64-unknown-linux-musl/release/shutup-and-run
set -euo pipefail

bin=$(realpath "$1")
root=$(cd "$(dirname "$0")/../.." && pwd)
port=${PORT:-18789}
base="http://127.0.0.1:${port}"
name=sar-web-ci
volume=sar-web-ci
work=$(mktemp -d)
cleanup() {
  docker logs "$name" 2>&1 | tail -n 20 || true
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker volume rm "$volume" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }

cp "$root/examples/monitor/Dockerfile" "$work/"
cp "$bin" "$work/shutup-and-run"
docker build -q -t shutup-and-run-monitor:ci "$work" >/dev/null
docker rm -f "$name" >/dev/null 2>&1 || true
docker volume rm "$volume" >/dev/null 2>&1 || true
sport=$((port + 1))
screens="http://127.0.0.1:${sport}"
docker run -d --name "$name" --read-only --init -p "127.0.0.1:${port}:8789" \
  -p "127.0.0.1:${sport}:8790" -v "${volume}:/data" shutup-and-run-monitor:ci \
  --listen=0.0.0.0:8789 --dir=/data --screen-listen=0.0.0.0:8790 "--screen-url=${screens}" >/dev/null
for _ in $(seq 1 50); do curl -fsS -o /dev/null "$base/login" 2>/dev/null && break; sleep 0.2; done

# A request the way the panel's page sends it, with its cookie: prints the
# status, then the body; the headers go to $work/headers.
call() {
  local method=$1 path=$2 cookie=${3:-} body=${4:-}
  local args=(-sS -o "$work/body" -D "$work/headers" -w '%{http_code}' -X "$method")
  [[ -n "$cookie" ]] && args+=(-H "cookie: $cookie")
  if [[ -n "$body" ]]; then
    args+=(-H 'content-type: application/json' -H "origin: $base" -H 'sec-fetch-site: same-origin' --data "$body")
  fi
  curl "${args[@]}" "$base$path"
}
cookie_of() { grep -i '^set-cookie:' "$work/headers" | head -n1 | sed -E 's/^[^:]+: *([^;]+);.*/\1/' | tr -d '\r'; }

[[ $(call POST /api/web/login "" '{"credential":"sarw_x"}') == 503 ]] || fail "a login before any credential was not 503"
[[ $(call GET /api/state) == 401 ]] || fail "/api/state without a session was not 401"
credential=$(docker exec "$name" /shutup-and-run monitor web-credential --dir /data 2>/dev/null)
[[ $credential == sarw_* ]] || fail "no credential printed"
docker logs "$name" 2>&1 | grep -qF "$credential" && fail "the credential is in the container's log"
[[ $(call POST /api/web/login "" '{"credential":"sarw_wrong"}') == 401 ]] || fail "a wrong credential was not 401"
[[ $(call POST /api/web/login "" "{\"credential\":\"$credential\"}") == 200 ]] || fail "the credential was refused"
admin=$(cookie_of)
[[ $admin == __Host-sar_admin=* ]] || fail "no session cookie: $admin"

[[ $(call POST /api/servers "$admin" '{"name":"vm-1","url":"http://127.0.0.1:9","token":"ci-made-up-token-0123456789"}') == 200 ]] || fail "adding a server: $(cat "$work/body")"
[[ $(call POST /api/web/shares "$admin" '{"server":"vm-1","label":"Client A","days":7}') == 200 ]] || fail "making a link: $(cat "$work/body")"
link=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["path"])' "$work/body")
id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["share"]["id"])' "$work/body")

# A page of the panel's own that goes on to /view (0.2.62), not a redirect:
# a link tapped in a chat app would lose its SameSite=Strict cookie on one.
[[ $(call GET "$link") == 200 ]] || fail "the link did not open"
grep -q 'http-equiv="refresh" content="0;url=/view"' "$work/body" || fail "the link did not go to /view"
view=$(cookie_of)
[[ $(call GET /view "$view") == 200 ]] || fail "the client's page"
grep -q 'view.js' "$work/body" || fail "the client's page has no script"
[[ $(call GET /view/api/state "$view") == 200 ]] || fail "the client's state"
python3 - "$work/body" <<'PY'
import json, sys
state = json.load(open(sys.argv[1]))
assert state["server"] == "Client A", state
assert state["jobs"] == [], state
text = json.dumps(state)
for never in ("ci-made-up-token", "127.0.0.1", "vm-1"):
    assert never not in text, (never, text)
PY
for path in /api/state /api/web/shares /api/web/access; do
  [[ $(call GET "$path" "$view") == 401 ]] || fail "the client's cookie opened $path"
done

# Permissions: the default link shows logs only; the screen is the screens' name's.
[[ $(call POST /view/api/cancel "$view" '{"id":"job-1"}') == 403 ]] || fail "a default link may cancel"
[[ $(call POST /api/web/shares/permissions "$admin" "{\"id\":\"$id\",\"can\":{\"control\":true}}") == 200 ]] || fail "changing permissions: $(cat "$work/body")"
grep -q '"screen":true' "$work/body" || fail "control does not imply watching: $(cat "$work/body")"
[[ $(call POST /view/api/screen "$view" '{"id":"job-1"}') == 404 ]] || fail "a screen of a job not running"
[[ $(call GET /api/state "$admin") == 200 ]] || fail "the administrator's state"
grep -q '"web_screen":true' "$work/body" || fail "the panel does not say it has screens"
code=$(curl -sS -o /dev/null -w '%{http_code}' "$screens/t/0000")
[[ $code == 404 ]] || fail "a made-up ticket was $code"
code=$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: 127.0.0.1:${port}" "$screens/t/0000")
[[ $code == 404 ]] || fail "the screens' listener answered the panel's name: $code"
code=$(curl -sS -o /dev/null -w '%{http_code}' -H "Host: 127.0.0.1:${sport}" -H "cookie: $admin" "$base/api/state")
[[ $code == 404 ]] || fail "the panel answered the screens' name: $code"

[[ $(call POST /api/web/shares/rotate "$admin" "{\"id\":\"$id\"}") == 200 ]] || fail "rotating"
[[ $(call GET /view/api/state "$view") == 401 ]] || fail "the rotated link still opens the view"

# Signs of life (0.2.65): a public route, with no cookie and no origin;
# only the administrator reads them, and the beats link once it is on.
code=$(curl -sS -o /dev/null -w '%{http_code}' "$base/beat?script=ci-script&machine=ci-vm&event=done&count=3")
[[ $code == 200 ]] || fail "a sign of life was $code"
code=$(curl -sS -o /dev/null -w '%{http_code}' -X POST -H 'content-type: application/json' \
  --data '{"script":"ci-ps","machine":"WIN-01","ok":false}' "$base/beat")
[[ $code == 200 ]] || fail "a sign of life in JSON was $code"
code=$(curl -sS -o /dev/null -w '%{http_code}' "$base/beat?script=ci-script&machine=ci-vm&note=free-text")
[[ $code == 400 ]] || fail "a sign with free text was $code"
[[ $(call GET /api/web/beats) == 401 ]] || fail "the signs without a session"
[[ $(call GET /api/web/beats "$admin") == 200 ]] || fail "the signs: $(cat "$work/body")"
python3 - "$work/body" <<'PY'
import json, sys
page = json.load(open(sys.argv[1]))
beats = {b["script"]: b for b in page["beats"]}
assert set(beats) == {"ci-script", "ci-ps"}, beats
assert beats["ci-ps"]["state"] == "failed", beats
assert beats["ci-script"]["events"]["done"]["count"] == 3, beats
assert page["link"]["on"] is False, page
PY
[[ $(call POST /api/web/beats/link "$admin" '{"on":true}') == 200 ]] || fail "turning the beats link on"
beats_link=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["link"]["path"])' "$work/body")
[[ $(call GET "$beats_link") == 200 ]] || fail "the beats link"
python3 - "$work/body" <<'PY'
import json, sys
feed = json.load(open(sys.argv[1]))
assert {b["machine"] for b in feed["beats"]} == {"ci-vm", "WIN-01"}, feed
assert all("from" not in b for b in feed["beats"]), feed
PY

# Watch links of one run (0.2.66): a made-up one is refused, and the
# administrator's list answers, with screens on this panel.
[[ $(call GET "/w/$(printf '0%.0s' {1..64})") == 404 ]] || fail "a made-up watch link"
[[ $(call GET /api/web/watches) == 401 ]] || fail "the watch links without a session"
[[ $(call GET /api/web/watches "$admin") == 200 ]] || fail "the watch links: $(cat "$work/body")"
grep -q '"screen":true' "$work/body" || fail "the watch links do not see the screens' name"

# An AI agent (0.3.10): a key of its own at /mcp, read only; the session is
# no key, the key is no session, and a revoked one stops.
mcp() {
  local key=$1 body=$2
  curl -sS -o "$work/body" -w '%{http_code}' -H "authorization: Bearer $key" \
    -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
    --data "$body" "$base/mcp"
}
hello='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"ci","version":"1"}}}'
status='{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fleet_status","arguments":{}}}'
[[ $(call POST /mcp "$admin" "$hello") == 401 ]] || fail "the administrator's cookie opened /mcp"
[[ $(mcp sara_wrong "$hello") == 401 ]] || fail "a wrong agent key was not 401"
[[ $(call POST /api/web/agents "" '{"label":"CI"}') == 401 ]] || fail "an agent key without a session"
[[ $(call POST /api/web/agents "$admin" '{"label":"CI"}') == 200 ]] || fail "making an agent key: $(cat "$work/body")"
agent_key=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["key"])' "$work/body")
agent_id=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["agent"]["id"])' "$work/body")
[[ $(mcp "$agent_key" "$hello") == 200 ]] || fail "initialize: $(cat "$work/body")"
grep -q '"protocolVersion":"2025-11-25"' "$work/body" || fail "initialize answered $(cat "$work/body")"
[[ $(mcp "$agent_key" "$status") == 200 ]] || fail "fleet_status: $(cat "$work/body")"
python3 - "$work/body" <<'PY'
import json, sys
result = json.load(open(sys.argv[1]))["result"]
assert result["isError"] is False, result
fleet = json.loads(result["content"][0]["text"])
assert [s["server"] for s in fleet["servers"]] == ["vm-1"], fleet
assert fleet["servers"][0]["state"] == "not_answering", fleet
text = json.dumps(fleet)
for never in ("ci-made-up-token", "127.0.0.1"):
    assert never not in text, (never, text)
PY
code=$(curl -sS -o /dev/null -w '%{http_code}' -H "authorization: Bearer $agent_key" "$base/api/state")
[[ $code == 401 ]] || fail "the agent's key opened /api/state: $code"
[[ $(call POST /api/web/agents/revoke "$admin" "{\"id\":\"$agent_id\"}") == 200 ]] || fail "revoking an agent key"
[[ $(mcp "$agent_key" "$hello") == 401 ]] || fail "a revoked agent key still opens /mcp"

[[ $(call GET /api/web/access "$admin") == 200 ]] || fail "the access log"
python3 - "$work/body" "$credential" "${link#/v/}" "${beats_link#/b/}" "$agent_key" <<'PY'
import json, sys
log = json.load(open(sys.argv[1]))
whats = [e["what"] for e in log["entries"]]
for want in ("login", "login_refused", "link_opened", "view", "screen_refused", "beats_link_opened", "watch_refused", "mcp:fleet_status", "mcp_refused"):
    assert want in whats, (want, whats)
assert "beat_new ci-script (ci-vm)" in whats, whats
text = json.dumps(log)
assert sys.argv[2] not in text and sys.argv[3] not in text, "a secret in the access log"
assert sys.argv[4] not in text, "the beats link's secret in the access log"
assert sys.argv[5] not in text, "an agent's key in the access log"
PY
echo "ok: the web panel's image (credential, link, client view, permissions, screens' name, rotation, signs of life, watch links, an agent's key, access log)"
