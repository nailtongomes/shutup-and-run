#!/usr/bin/env bash
# Micro apps (src/apps.rs) on a real Docker, two minutes: an instance of
# its own on 127.0.0.1, two small apps, and what no mock can say. That one
# app does not reach another nor a job, that Docker starts again what falls,
# that they stay up while the service restarts, that a bad version gives way
# to the one before, and that /data outlives them.
#
#   sudo bash scripts/apps.sh target/debug/shutup-and-run
#
# Needs no other micro app on this machine: it says so and stops.
set -euo pipefail

BIN="$(realpath "${1:-target/debug/shutup-and-run}")"
WORK="$(mktemp -d)"
PORT="${APPS_PORT:-18797}"
URL="http://127.0.0.1:$PORT"
TOKEN="apps-check-token-0123456789"
IMAGE="shur-apps-check"
LABEL="shutup-and-run-app"
pid=""

if [[ -n "$(docker ps -aq --filter "label=$LABEL")" ]]; then
  echo "micro apps are on this machine already: this check would remove them" >&2
  exit 1
fi

cleanup() {
  code=$?
  [[ -z "$pid" ]] || kill "$pid" 2>/dev/null || true
  if [[ $code -ne 0 ]]; then
    tail -n 30 "$WORK/log" >&2 || true
    docker ps -a >&2 || true
  fi
  docker ps -aq --filter "label=$LABEL" | xargs -r docker rm -f >/dev/null
  docker rm -f shur-apps-robot >/dev/null 2>&1 || true
  docker network rm shutup-and-run-apps >/dev/null 2>&1 || true
  docker rmi -f "$IMAGE:1" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
ok() { echo "ok: $*"; }

mkdir "$WORK/image" "$WORK/state"
cat >"$WORK/image/server.py" <<'PY'
import http.server, os, socket, sys

VERSION = os.environ.get("VERSION", "1")
if VERSION == "bad":
    print("no KEY was given")
    sys.exit(4)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        parts = self.path.split("/")
        if parts[1] == "die":
            os._exit(1)
        if parts[1] == "write":
            with open("/data/kept", "a") as kept:
                kept.write("x")
        if parts[1] == "reach":
            try:
                socket.create_connection((parts[2], int(parts[3])), 2)
                said = "open"
            except OSError:
                said = "closed"
        else:
            size = os.path.getsize("/data/kept") if os.path.exists("/data/kept") else 0
            said = f"version={VERSION} path={self.path} kept={size} under={os.environ['SHUR_APP_PATH']}"
        said = said.encode()
        self.send_response(200)
        self.send_header("content-length", str(len(said)))
        self.end_headers()
        self.wfile.write(said)


http.server.ThreadingHTTPServer(("0.0.0.0", int(os.environ["PORT"])), Handler).serve_forever()
PY
cat >"$WORK/image/Dockerfile" <<'DOCKER'
FROM python:3-alpine
EXPOSE 9000/tcp
COPY server.py /server.py
CMD ["python3", "-u", "/server.py"]
DOCKER
docker build -q -t "$IMAGE:1" "$WORK/image" >/dev/null

cat >"$WORK/state/config.json" <<JSON
{"token": "$TOKEN", "http": true, "listen": "127.0.0.1:$PORT", "max_slots": 3,
 "allowlist": ["$IMAGE"], "resource_profile": "server", "max_job_memory": "100m",
 "min_free_memory": "100m", "history_path": "$WORK/state/jobs.sqlite",
 "robot_files_dir": "$WORK/storage"}
JSON

serve() {
  SHUTUP_AND_RUN_CONFIG="$WORK/state/config.json" "$BIN" serve >>"$WORK/log" 2>&1 &
  pid=$!
  for _ in $(seq 1 50); do
    if ask GET /health >/dev/null 2>&1; then return; fi
    sleep 0.2
  done
  fail "the service did not answer"
}
ask() {
  curl -sS --max-time 30 -X "$1" -H "authorization: Bearer $TOKEN" "$URL$2" "${@:3}"
}
# One field of an app, when what is going on with it ended.
field() {
  local app
  for _ in $(seq 1 240); do
    app="$(ask GET "/v1/apps/$1")"
    if [[ "$app" != *'"state":"changing"'* ]]; then
      python3 -c 'import json,sys; v=json.loads(sys.argv[1])
for k in sys.argv[2].split("."): v=(v or {}).get(k)
print(v)' "$app" "$2"
      return
    fi
    sleep 0.25
  done
  fail "$1 is still changing"
}
is() {
  [[ "$2" == "$3" ]] || fail "$1: $2, and not $3"
  ok "$1"
}

serve
for name in one two; do
  ask POST /v1/apps -d "{\"name\":\"$name\",\"image\":\"$IMAGE:1\",\"memory\":\"64m\"}" >/dev/null
  is "$name is on" "$(field "$name" state)" ok
done
is "the image said the port" "$(field one port)" 9000
is "it answers on its path" "$(ask GET /v1/apps/one/http/a/b)" \
  "version=1 path=/a/b kept=0 under=/one"
is "one slot is left for the jobs" "$(ask GET /health |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["slots_total"])')" 1

address() {
  docker inspect "$1" --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}'
}
docker run -d --rm --name shur-apps-robot python:3-alpine python3 -m http.server 7000 >/dev/null
two="$(address shutup-and-run-app-two)"
robot="$(address shur-apps-robot)"
is "an app reaches itself" "$(ask GET /v1/apps/two/http/reach/127.0.0.1/9000)" open
is "one app does not reach another" "$(ask GET "/v1/apps/one/http/reach/$two/9000")" closed
is "an app does not reach a job" "$(ask GET "/v1/apps/one/http/reach/$robot/7000")" closed
is "a job does not reach an app" "$(docker exec shur-apps-robot python3 -c "
import socket
try:
    socket.create_connection(('$two', 9000), 2); print('open')
except OSError:
    print('closed')")" closed

ask GET /v1/apps/one/http/write >/dev/null
ask GET /v1/apps/one/http/die >/dev/null 2>&1 || true
back=""
for _ in $(seq 1 40); do
  back="$(ask GET /v1/apps/one/http/ || true)"
  if [[ "$back" == version=* ]]; then break; fi
  sleep 0.25
done
is "what fell is back, with its folder" "$back" "version=1 path=/ kept=1 under=/one"

kill "$pid"
wait "$pid" || true
since="$(docker inspect shutup-and-run-app-two --format '{{.State.StartedAt}}')"
serve
is "they stay up while the service restarts" \
  "$(docker inspect shutup-and-run-app-two --format '{{.State.StartedAt}}')" "$since"
is "and answer after it" "$(ask GET /v1/apps/two/http/)" "version=1 path=/ kept=0 under=/two"

ask PATCH /v1/apps/one -d '{"env":{"VERSION":"bad"}}' >/dev/null
is "a version that ends by itself is not taken" "$(field one note.code)" APP_START_FAILED
is "its log says why" "$(field one note.log | tr -d '\n' | grep -o 'no KEY was given' | head -n 1)" \
  "no KEY was given"
is "the one before is back" "$(ask GET /v1/apps/one/http/)" "version=1 path=/ kept=1 under=/one"
ask PATCH /v1/apps/one -d '{"env":{"VERSION":"2"}}' >/dev/null
is "a good one is taken" "$(field one note)" None
is "with the same folder" "$(ask GET /v1/apps/one/http/)" "version=2 path=/ kept=1 under=/one"
ask POST /v1/apps/one/back >/dev/null
is "one press is back on the version before" "$(field one note) $(ask GET /v1/apps/one/http/)" \
  "None version=1 path=/ kept=1 under=/one"
ask POST /v1/apps/one/back >/dev/null
is "and one more on the newer" "$(field one note) $(ask GET /v1/apps/one/http/)" \
  "None version=2 path=/ kept=1 under=/one"
is "nothing is left of the others" "$(docker ps -aq --filter "label=$LABEL" | wc -l)" 2

ask GET /v1/apps/one/data -o "$WORK/one.zip"
is "its folder comes as a zip" "$(python3 -c '
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1]); print(z.testzip(), z.read("kept").decode())' "$WORK/one.zip")" "None x"
is "and it goes on after the copy" "$(ask GET /v1/apps/one/http/)" \
  "version=2 path=/ kept=1 under=/one"

is "what it may use is what it was given" "$(docker inspect shutup-and-run-app-one --format \
  '{{.HostConfig.Memory}} {{.HostConfig.MemorySwap}} {{.HostConfig.Privileged}} {{.HostConfig.SecurityOpt}} {{.HostConfig.PortBindings}}')" \
  "67108864 67108864 false [no-new-privileges:true] map[]"

ask POST /v1/apps/one/stop >/dev/null
is "it stops" "$(field one state)" off
is "stopped, it stays stopped" \
  "$(docker inspect shutup-and-run-app-one --format '{{.State.Running}}')" false
ask DELETE /v1/apps/one >/dev/null
is "it is gone" "$(field one code)" APP_NOT_FOUND
[[ ! -e "$WORK/storage/apps/one" ]] || fail "its folder is still there"
removed="$(ask GET /v1/apps | python3 -c 'import json,sys; print(json.load(sys.stdin)["removed"][0]["id"])')"
ask POST "/v1/removed-apps/$removed" >/dev/null
is "removed, it comes back stopped" "$(field one state)" off
ask POST /v1/apps/one/start >/dev/null
is "and starts again" "$(field one state)" ok
is "with what it kept" "$(ask GET /v1/apps/one/http/)" "version=2 path=/ kept=1 under=/one"

# Past what it may write outside /data it stops, and starts clean.
ask PATCH /v1/apps/one -d '{"disk_max":"64m"}' >/dev/null
docker exec shutup-and-run-app-one dd if=/dev/zero of=/var/tmp/much bs=1M count=80 2>/dev/null
state=""
for _ in $(seq 1 100); do
  state="$(field one state)"
  [[ "$state" != full ]] || break
  sleep 1
done
is "it stops past its disk limit" "$state $(field one note.code)" "full APP_DISK_FULL"
ask POST /v1/apps/one/start >/dev/null
is "it starts with none of it" "$(field one state) $(docker exec shutup-and-run-app-one ls /var/tmp)" "ok "
is "and with its folder" "$(ask GET /v1/apps/one/http/)" "version=2 path=/ kept=1 under=/one"
ask DELETE /v1/apps/one >/dev/null
is "removed again" "$(field one code)" APP_NOT_FOUND

# From code, with no image of its own: in the light one, with no entry on
# the list. $1 is the version it says, and none is one that does not start.
send() {
  rm -rf "$WORK/code"
  mkdir -p "$WORK/code/acme-notes-0a1b2c3"
  if [[ -n "$1" ]]; then
    sed "s/^VERSION = .*/VERSION = \"$1\"/" "$WORK/image/server.py" \
      >"$WORK/code/acme-notes-0a1b2c3/main.py"
  fi
  tar -C "$WORK/code" -czf "$WORK/code.tar.gz" acme-notes-0a1b2c3
  ask POST /v1/app-code --data-binary "@$WORK/code.tar.gz" |
    python3 -c 'import json,sys; print(json.dumps({"id": json.load(sys.stdin)["id"], "from": "acme/notes"}))'
}
ask POST /v1/apps -d "{\"name\":\"notes\",\"memory\":\"64m\",\"code\":$(send code-1)}" >/dev/null
is "one made of code is on" "$(field notes state)" ok
is "it answers, and writes in its folder" "$(ask GET /v1/apps/notes/http/write)" \
  "version=code-1 path=/write kept=1 under=/notes"
is "it is not root" "$(docker exec shutup-and-run-app-notes id -u)" 65534
ask PATCH /v1/apps/notes -d "{\"code\":$(send "")}" >/dev/null
is "code with nothing to start is not taken" "$(field notes note.code)" APP_START_FAILED
is "and says how it ended" "$(field notes note.detail | grep -c "code 0")" 0
is "its log says why" "$(field notes note.log | grep -c 'give the file that starts it one of these names' | sed 's/^[1-9].*/yes/')" yes
is "the code before is back" "$(ask GET /v1/apps/notes/http/)" "version=code-1 path=/ kept=1 under=/notes"
ask PATCH /v1/apps/notes -d "{\"code\":$(send code-2)}" >/dev/null
is "good code is taken" "$(field notes note)" None
is "with the same folder still" "$(ask GET /v1/apps/notes/http/)" "version=code-2 path=/ kept=1 under=/notes"
ask POST /v1/apps/notes/restart >/dev/null
is "it starts again with no new download" "$(field notes state)" ok
is "and says the same" "$(ask GET /v1/apps/notes/http/)" "version=code-2 path=/ kept=1 under=/notes"

# As after the machine restarts. Only where nothing else uses this Docker:
# APPS_DOCKER_RESTART is the command that restarts it.
if [[ -n "${APPS_DOCKER_RESTART:-}" ]]; then
  bash -c "$APPS_DOCKER_RESTART"
  for name in two notes; do
    back=""
    for _ in $(seq 1 120); do
      back="$(ask GET "/v1/apps/$name/http/" || true)"
      if [[ "$back" == version=* ]]; then break; fi
      sleep 0.5
    done
    is "$name is back after Docker restarts" "${back%% *}" "version=$([[ $name == two ]] && echo 1 || echo code-2)"
  done
fi
echo "all of it passed"
