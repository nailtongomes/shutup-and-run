#!/usr/bin/env bash
# The web panel's image as examples/monitor/compose.yml runs it (read only,
# a volume on /data, loopback only), with a static binary: no credential
# yet, the credential made in the container, a wrong one refused, a server
# added, a client link made and opened, the client's view (and nothing of
# the administrator's), the link rotated, and the access log. In CI (the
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
docker run -d --name "$name" --read-only --init -p "127.0.0.1:${port}:8789" \
  -v "${volume}:/data" shutup-and-run-monitor:ci >/dev/null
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

[[ $(call GET "$link") == 303 ]] || fail "the link did not open"
grep -qi '^location: /view' "$work/headers" || fail "the link did not go to /view"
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

[[ $(call POST /api/web/shares/rotate "$admin" "{\"id\":\"$id\"}") == 200 ]] || fail "rotating"
[[ $(call GET /view/api/state "$view") == 401 ]] || fail "the rotated link still opens the view"

[[ $(call GET /api/web/access "$admin") == 200 ]] || fail "the access log"
python3 - "$work/body" "$credential" "${link#/v/}" <<'PY'
import json, sys
log = json.load(open(sys.argv[1]))
whats = [e["what"] for e in log["entries"]]
for want in ("login", "login_refused", "link_opened", "view"):
    assert want in whats, (want, whats)
text = json.dumps(log)
assert sys.argv[2] not in text and sys.argv[3] not in text, "a secret in the access log"
PY
echo "ok: the web panel's image (credential, link, client view, rotation, access log)"
