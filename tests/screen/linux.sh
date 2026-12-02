#!/usr/bin/env bash
# A job's screen against a real worker and a real Docker, on Linux: a
# managed container of an image that serves noVNC on 6080; the page's "View
# screen" and "Control" links, to the screen's own listener on 127.0.0.1;
# noVNC's page through /local/screen/ID/ there, and its WebSocket from that
# listener's origin only (not the page's, not another site's); the same
# through the API with the token (/v1/jobs/ID/screen/); the monitor taking
# control of it and closing it; and every route gone once the container
# ends. Run as root (the Docker socket).
#
#   sudo bash tests/screen/linux.sh target/release/shutup-and-run [IMAGE | fake[=IMAGE]]
#
# IMAGE defaults to ghcr.io/nailtongomes/rpa-worker-selenium:latest (about
# 1.5 GB to download). `fake` runs tests/screen/fake-novnc.py instead, a
# stand-in that answers like noVNC for 90 s, in any image with python3
# (python:3.13-alpine unless `fake=IMAGE`; CI gives it the Selenium probe
# image it already built, which keeps Docker Hub out of the test). With SHUTUP_AND_RUN_SCREEN_SHOT=FILE.png and node with
# Playwright, it also saves what the viewer shows (the real image only). It
# starts its own worker on a temporary config and history, with a random
# token, and removes everything on exit.
set -euo pipefail

BIN="$(readlink -f "${1:?usage: linux.sh <binary> [image]}")"
IMAGE="${2:-ghcr.io/nailtongomes/rpa-worker-selenium:latest}"
FAKE=""
if [[ "$IMAGE" == fake || "$IMAGE" == fake=* ]]; then
  IMAGE="${IMAGE#fake}"
  IMAGE="${IMAGE#=}"
  IMAGE="${IMAGE:-python:3.13-alpine}"
  FAKE="$(base64 -w0 "$(dirname "$0")/fake-novnc.py")"
fi
REPO="${IMAGE%:*}"
WORK="$(mktemp -d)"
PORT=18795
HOST="127.0.0.1:${PORT}"
# Over TLS, as a server is: the WebSocket must cross it too.
URL="https://${HOST}"
TOKEN="$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=127.0.0.1" \
  -addext "subjectAltName=IP:127.0.0.1" -keyout "$WORK/key.pem" -out "$WORK/cert.pem" 2>/dev/null
FINGERPRINT="$(openssl x509 -in "$WORK/cert.pem" -noout -fingerprint -sha256 | cut -d= -f2)"

cat >"$WORK/config.toml" <<TOML
listen = "${HOST}"
tls_cert = "${WORK}/cert.pem"
tls_key = "${WORK}/key.pem"
status_page = true
screen_view = true
max_slots = 1
allowlist = ["${REPO}"]
default_timeout_secs = 900
max_timeout_secs = 900
history_path = "${WORK}/jobs.sqlite"
resource_profile = "none"
TOML
export SHUTUP_AND_RUN_CONFIG="$WORK/config.toml" SHUTUP_AND_RUN_TOKEN="$TOKEN"

WORKER_PID=""
MONITOR_PID=""
# shellcheck disable=SC2317,SC2329
cleanup() {
  if [[ -n "$WORKER_PID" ]]; then kill "$WORKER_PID" 2>/dev/null || true; fi
  if [[ -n "$MONITOR_PID" ]]; then kill "$MONITOR_PID" 2>/dev/null || true; fi
  wait 2>/dev/null || true
  docker ps -aq --filter label=shutup-and-run=1 | xargs -r docker rm -f >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail=0
check() { if "$@"; then echo "PASS: $DESC"; else echo "FAIL: $DESC"; fail=1; fi; }
# shellcheck disable=SC2329 # called through check
is() { [[ "$1" == "$2" ]] || { echo "      got: $1"; echo "   wanted: $2"; return 1; }; }
# shellcheck disable=SC2329
has() { grep -q -- "$2" <<<"$1" || { echo "      no '$2' in: ${1:0:300}"; return 1; }; }
page() { curl -sSk -H "Host: $HOST" "$URL$1"; }
code() { curl -sSk -o /dev/null -w '%{http_code}' "$@"; }
# The first bytes of an upgrade: the 101 and what the VNC server says first.
upgrade() { # full URL, then curl's own header options
  local url="$1"
  shift
  curl -sSk -i -N --http1.1 --max-time 4 "$@" -H "Upgrade: websocket" -H "Connection: Upgrade" \
    -H "Sec-WebSocket-Key: c2NyZWVuLXZpZXctdGVzdA==" -H "Sec-WebSocket-Version: 13" \
    -H "Sec-WebSocket-Protocol: binary" "$url" 2>/dev/null | head -c 600 | tr -d '\0' || true
}
AUTH=(-H "Authorization: Bearer $TOKEN")

"$BIN" serve >>"$WORK/worker.log" 2>&1 &
WORKER_PID=$!
for _ in $(seq 1 100); do
  curl -fsSk -o /dev/null -H "Authorization: Bearer $TOKEN" "$URL/health" 2>/dev/null && break
  sleep 0.1
done

"$BIN" managed mode on --json >/dev/null
if [[ -n "$FAKE" ]]; then
  echo '{"name":"tela","image":"'"$IMAGE"'",
    "command":["python3","-c","import base64,os; exec(base64.b64decode(os.environ[\"FAKE_NOVNC\"]))"],
    "env":{"FAKE_NOVNC":"'"$FAKE"'","FAKE_SECS":"90"},
    "cpu":1,"memory":"256m","timeout_secs":900,"policy":"once","enabled":true}'
else
  echo '{"name":"tela","image":"'"$IMAGE"'",
    "command":["python","/app/preflight.py"],
    "env":{"USE_XVFB":"1","USE_OPENBOX":"1","USE_VNC":"1","USE_NOVNC":"1"},
    "cpu":1,"memory":"2g","shm":"1g","timeout_secs":900,"policy":"once","enabled":true}'
fi | "$BIN" managed apply - --json >/dev/null
"$BIN" managed start tela --json >/dev/null

ID=""
for _ in $(seq 1 300); do
  ID="$(page /local/managed | grep -o '/local/screen/[0-9a-f]*' | head -1 | cut -d/ -f4 || true)"
  [[ -n "$ID" ]] && break
  sleep 1
done
DESC="the managed list links to the screen once noVNC answers"
check test -n "$ID"
[[ -n "$ID" ]] || { tail -20 "$WORK/worker.log"; exit 1; }

# The screen's own listener: another port, so another origin than the page's.
SPORT="$(page /local/managed | grep -o 'http://127.0.0.1:[0-9]*/local/screen/' | head -1 | cut -d: -f3 | cut -d/ -f1)"
SURL="http://127.0.0.1:${SPORT}"
DESC="the links go to the screen's own listener, not the page's port"
check test -n "$SPORT" -a "$SPORT" != "$PORT"

DESC="the status page and the jobs list link to it too, to watch and to control"
check has "$(page /)$(page /local/logs)" "$SURL/local/screen/$ID?control=1\""

DESC="the link opens noVNC connected, view only"
check has "$(curl -sS -o /dev/null -w '%{redirect_url}' "$SURL/local/screen/$ID")" \
  "/local/screen/$ID/vnc.html?path=../../../local/screen/$ID/websockify&autoconnect=1&view_only=1&resize=scale"

DESC="the control link opens it with the mouse and the keyboard"
check has "$(curl -sS -o /dev/null -w '%{redirect_url}' "$SURL/local/screen/$ID?control=1")" \
  "/local/screen/$ID/vnc.html?path=../../../local/screen/$ID/websockify&autoconnect=1&resize=scale"

DESC="noVNC's page comes through the proxy"
check has "$(curl -sS "$SURL/local/screen/$ID/vnc.html")" "noVNC"

DESC="the WebSocket from the screen's origin reaches the VNC server"
check has "$(upgrade "$SURL/local/screen/$ID/websockify" -H "Origin: $SURL")" "RFB 00"

DESC="a WebSocket from another site, or from the page's origin, is refused"
check is "$(code -H "Origin: http://evil.example" -H "Upgrade: websocket" -H "Connection: Upgrade" \
  "$SURL/local/screen/$ID/websockify") $(code -H "Origin: $URL" -H "Upgrade: websocket" -H "Connection: Upgrade" \
  "$SURL/local/screen/$ID/websockify")" "403 403"

DESC="another job id, and the page's port, do not reach it"
check is "$(code "$SURL/local/screen/0123456789abcdef/vnc.html") \
$(code "${AUTH[@]}" "$URL/local/screen/$ID/vnc.html") \
$(code -H "Host: 203.0.113.9:$SPORT" "$SURL/local/screen/$ID/vnc.html")" \
  "404 404 404"

DESC="through the API: the token first, then the screen is ready"
check is "$(code "$URL/v1/jobs/$ID/screen") $(curl -sSk "${AUTH[@]}" "$URL/v1/jobs/$ID/screen")" \
  "401 {\"id\":\"$ID\",\"screen\":\"ready\"}"

DESC="through the API: noVNC's page, with the token"
check has "$(curl -sSk "${AUTH[@]}" "$URL/v1/jobs/$ID/screen/vnc.html")" "noVNC"
DESC="through the API: its WebSocket, with the token and no origin"
check has "$(upgrade "$URL/v1/jobs/$ID/screen/websockify" "${AUTH[@]}")" "RFB 00"

# The owner's monitor on this machine, with this worker as its server.
MPORT=$((PORT + 2))
MURL="http://127.0.0.1:${MPORT}"
mkdir -p "$WORK/monitor/shutup-and-run"
cat >"$WORK/monitor/shutup-and-run/monitor.json" <<JSON
{"servers": [{"name": "s1", "url": "${URL}", "token": "${TOKEN}", "fingerprint": "${FINGERPRINT}"}]}
JSON
chmod 600 "$WORK/monitor/shutup-and-run/monitor.json"
XDG_CONFIG_HOME="$WORK/monitor" HOME="$WORK/monitor" "$BIN" monitor serve --port "$MPORT" >>"$WORK/monitor.log" 2>&1 &
MONITOR_PID=$!
for _ in $(seq 1 50); do
  curl -fsS -o /dev/null "$MURL/api/state" 2>/dev/null && break
  sleep 0.2
done
take="$(curl -sS -H "Origin: $MURL" -H "Content-Type: application/json" \
  -d "{\"name\":\"s1\",\"id\":\"$ID\"}" "$MURL/api/screen")"
MSCREEN="$(grep -o 'http://127.0.0.1:[0-9]*' <<<"$take" | head -1 || true)"
DESC="the monitor takes control of the job's screen through the server"
check test -n "$MSCREEN" -a "$MSCREEN" != "$MURL"
[[ -n "$MSCREEN" ]] || echo "      $take"

DESC="the monitor's screen: noVNC's page, through the server"
check has "$(curl -sS "$MSCREEN/vnc.html")" "noVNC"
DESC="the monitor's screen: its WebSocket, from its own origin"
check has "$(upgrade "$MSCREEN/websockify" -H "Origin: $MSCREEN")" "RFB 00"

DESC="the monitor's screen refuses the monitor page's origin, and a way out of the job"
check is "$(code -H "Origin: $MURL" -H "Upgrade: websocket" -H "Connection: Upgrade" "$MSCREEN/websockify") \
$(curl -sS -o /dev/null -w '%{http_code}' --path-as-is "$MSCREEN/%2e%2e/%2e%2e/%2e%2e/health")" "403 400"

DESC="HTTP/2 by prior knowledge: no answer, and closed by the first request's deadline"
check is "$(python3 -I "$(dirname "$0")/h2-prior.py" "$PORT")" "closed"

DESC="closed on the monitor's page, nothing is shown"
curl -sS -o /dev/null -H "Origin: $MURL" -X POST "$MURL/api/screen/close"
check is "$(code "$MSCREEN/vnc.html")" "404"

if [[ -n "${SHUTUP_AND_RUN_SCREEN_SHOT:-}" && -z "$FAKE" ]]; then
  SHOT="$(readlink -f "$SHUTUP_AND_RUN_SCREEN_SHOT")"
  node -e '
    const { chromium } = require("playwright");
    (async () => {
      const browser = await chromium.launch();
      const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
      await page.goto(process.argv[1]);
      await page.waitForTimeout(8000);
      await page.screenshot({ path: process.argv[2] });
      await browser.close();
    })();' "$SURL/local/screen/$ID" "$SHOT"
  echo "saved $SHOT"
fi

DESC="once the container ends, the screen is gone"
for _ in $(seq 1 900); do
  [[ "$(docker ps -q --filter label=shutup-and-run=1 | wc -l)" == 0 ]] && break
  sleep 1
done
sleep 2
check is "$(code "$SURL/local/screen/$ID/vnc.html") $(code "${AUTH[@]}" "$URL/v1/jobs/$ID/screen")" "404 404"

exit "$fail"
