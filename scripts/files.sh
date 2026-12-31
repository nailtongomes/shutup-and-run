#!/usr/bin/env bash
# The robots' folders (src/robotfiles.rs) on a real Docker, under a minute: an
# instance of its own on 127.0.0.1 and one robot that runs twice. What no mock
# can say: that the second run finds what the first left, that the shared
# folder is not written to, by root nor by another user, and that a job that
# did not ask has neither.
#
#   sudo bash scripts/files.sh target/debug/shutup-and-run
#
# Needs no other container labeled shutup-and-run=1: it says so and stops.
set -euo pipefail

BIN="$(realpath "${1:-target/debug/shutup-and-run}")"
PORT="${FILES_PORT:-18796}"
URL="http://127.0.0.1:$PORT"
TOKEN="files-check-token-0123456789"
IMAGE="shur-files-check"

if [[ -n "$(docker ps -aq --filter label=shutup-and-run=1)" ]]; then
  echo "jobs are on this machine already: this check could remove them" >&2
  exit 1
fi

WORK="$(mktemp -d)"
pid=""
cleanup() {
  code=$?
  [[ -z "$pid" ]] || kill "$pid" 2>/dev/null || true
  [[ $code -eq 0 ]] || tail -n 30 "$WORK/log" >&2 || true
  docker ps -aq --filter label=shutup-and-run=1 | xargs -r docker rm -f >/dev/null
  docker rmi -f "$IMAGE:root" "$IMAGE:user" >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

is() {
  if [[ "$2" != "$3" ]]; then
    echo "FAIL: $1: $2, and not $3" >&2
    exit 1
  fi
  echo "ok: $1"
}
ask() {
  curl -sS --max-time 30 -X "$1" -H "authorization: Bearer $TOKEN" "$URL$2" "${@:3}"
}

echo 'FROM alpine' | docker build -q -t "$IMAGE:root" - >/dev/null
printf 'FROM alpine\nUSER 1234\n' | docker build -q -t "$IMAGE:user" - >/dev/null

mkdir "$WORK/state"
cat >"$WORK/state/config.json" <<JSON
{"token": "$TOKEN", "http": true, "listen": "127.0.0.1:$PORT", "max_slots": 2,
 "allowlist": ["$IMAGE"], "resource_profile": "server", "max_job_memory": "100m",
 "min_free_memory": "100m", "history_path": "$WORK/state/jobs.sqlite",
 "robot_files_dir": "$WORK/storage"}
JSON
SHUTUP_AND_RUN_CONFIG="$WORK/state/config.json" "$BIN" serve >"$WORK/log" 2>&1 &
pid=$!
for _ in $(seq 1 50); do
  if ask GET /health >/dev/null 2>&1; then break; fi
  sleep 0.2
done

# Runs one job to its end and prints what it printed. $1 image, $2 files, $3 script.
job() {
  local id said
  id="$(python3 -c 'import json,sys; print(json.dumps({"image": sys.argv[1], "memory": "32m",
    "files": sys.argv[2] == "true", "command": ["sh", "-c", sys.argv[3]],
    "env": {"COMPUTERNAME": "ACME-VM01-INVOICES-SR"}}))' "$IMAGE:$1" "$2" "$3" |
    ask POST /v1/jobs --data-binary @- |
    python3 -c 'import json,sys; v=json.load(sys.stdin); print(v.get("id") or v)')"
  for _ in $(seq 1 120); do
    said="$(ask GET "/v1/jobs/$id?logs=true")"
    if [[ "$said" != *'"status":"running"'* && "$said" != *'"status":"starting"'* ]]; then break; fi
    sleep 0.25
  done
  python3 -c 'import json,sys; v=json.loads(sys.argv[1]); print((v.get("logs") or str(v)).strip())' "$said"
}
# shellcheck disable=SC2016 # the variables are the container's
{
  is "a first run writes in its folder" \
    "$(job root true 'echo one > "$SHUR_FILES_DIR/checkpoint"; cat "$SHUR_FILES_DIR/checkpoint"')" one
  is "the next one finds it, and adds to it" \
    "$(job root true 'echo two >> "$SHUR_FILES_DIR/checkpoint"; tr "\n" " " < "$SHUR_FILES_DIR/checkpoint"')" "one two"
  is "it is in the robot's folder of the server" \
    "$(tr '\n' ' ' <"$WORK/storage/robots/ACME-VM01-INVOICES-SR/checkpoint")" "one two "

  is "a file is put in the shared folder" "$(ask PUT "/v1/files/file?shared=true&path=table.csv" \
    --data-binary "a;b" -o /dev/null -w '%{http_code}')" 200
  try='cat "$SHUR_SHARED_DIR/table.csv"; echo x 2>/dev/null > "$SHUR_SHARED_DIR/table.csv" || echo " refused"'
  is "every robot reads it, and root does not write there" "$(job root true "$try")" "a;b refused"
  is "nor does another user" "$(job user true "$try")" "a;b refused"
  is "who is not root writes in its own" \
    "$(job user true 'id -u > "$SHUR_FILES_DIR/who" && cat "$SHUR_FILES_DIR/who"')" 1234
  is "a job that did not ask has neither" \
    "$(job root false 'echo "[$SHUR_FILES_DIR$SHUR_SHARED_DIR]"; ls -d /files /shared 2>/dev/null || true')" "[]"
}
is "its disk was asked whether it keeps reads" "$(ask GET /v1/files |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["reads_kept"] in (True, False))')" True
ask GET "/v1/files/zip?robot=ACME-VM01-INVOICES-SR" -o "$WORK/robot.zip"
is "a robot's folder comes as a zip" "$(python3 -c '
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1]); print(z.testzip(), *z.read("checkpoint").decode().split(), *sorted(z.namelist()))' \
  "$WORK/robot.zip")" "None one two checkpoint who"
gone="$(ask DELETE "/v1/files?robot=ACME-VM01-INVOICES-SR" |
  python3 -c 'import json,sys; v=json.load(sys.stdin); print(v["id"] if v["undo_days"] == 7 else v)')"
is "deleted, it is out of the way" "$(ls "$WORK/storage/robots")" ""
is "and comes back" "$(ask POST "/v1/files/deleted/$gone")" '{"restored":true}'
# shellcheck disable=SC2016 # the variable is the container's
is "with what the robot kept" "$(job root true 'tr "\n" " " < "$SHUR_FILES_DIR/checkpoint"')" "one two"
# A file shared by a link (1.9.0): no robot sees it.
sent="/v1/files/sent/00112233445566778899aabbccddeeff"
is "a file to share is kept" "$(ask PUT "$sent?name=report.csv&until=$(($(date +%s) + 3600))" \
  --data-binary "a;b" -o /dev/null -w '%{http_code}')" 200
is "and given as it came" "$(ask GET "$sent")" "a;b"
is "out of every robot's reach" "$(job root true 'grep -rl "a;b" /files /shared 2>/dev/null || true')" "/shared/table.csv"
is "ended, it is gone" "$(ask DELETE "$sent")$(ls "$WORK/storage/sent")" '{"deleted":true}'
echo "all of it passed"
