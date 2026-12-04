#!/usr/bin/env bash
# The allowlist install.sh writes into config.json and config.toml, rendered
# by the install's own function and heredocs, then read as JSON and TOML.
# Bash 5.1 (Ubuntu 22.04) wrote a trailing comma there in 0.2.54 (#95), and
# CI's runner has bash 5.2, so it runs here and in a container too:
#
#   bash tests/server/allowlist.sh                 # the bash of this machine
#   bash tests/server/allowlist.sh ubuntu:22.04    # bash 5.1, in Docker
#
# Needs python3 3.11 or later (tomllib). Nothing is installed.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
install="$root/scripts/install.sh"
image="${1:-}"

fn=$(sed -n '/^allowlist_lines() {$/,/^}$/p' "$install")
json=$(sed -n '/<<JSON_END$/,/^JSON_END$/p' "$install" | sed '1d;$d')
# shellcheck disable=SC2016 # "$ETC" is the text of install.sh
toml=$(sed -n '/cat >"$ETC\/config.toml" <<EOF$/,/^EOF$/p' "$install" | sed '1d;$d')
if [[ -z "$fn" || -z "$json" || -z "$toml" ]]; then
  echo "FAIL: the allowlist function or a config heredoc is not where this test looks in install.sh" >&2
  exit 1
fi

# The config.json and the config.toml a fresh install would write for one
# SHUTUP_AND_RUN_ALLOWLIST, with a line "===" between them.
render() {
  local script
  script=$(
    cat <<SCRIPT
set -euo pipefail
openssl() { echo 0123456789abcdef; }
$fn
ETC=/etc/shutup-and-run LIB=/var/lib/shutup-and-run bind=127.0.0.1 PORT=8787 slots=4 api_token=
allow=\$(allowlist_lines "\$1") || exit 1
cat <<JSON_END
$json
JSON_END
echo ===
cat <<EOF
$toml
EOF
SCRIPT
  )
  if [[ -n "$image" ]]; then
    docker run --rm -i "$image" bash -s -- "$1" <<<"$script"
  else
    bash -s -- "$1" <<<"$script"
  fi
}

failed=0
# The images both files must list, comma-separated, in order.
expect() {
  local out
  if ! out=$(render "$1" 2>&1); then
    echo "FAIL: '$1' was refused: $out"
    failed=1
    return
  fi
  if python3 -c '
import json, sys, tomllib
text = sys.stdin.read()
first, second = text.split("\n===\n")
want = sys.argv[1].split(",")
got = json.loads(first)["allowlist"], tomllib.loads(second)["allowlist"]
if got != (want, want):
    sys.exit(f"JSON {got[0]}, TOML {got[1]}, wanted {want}")
' "$2" <<<"$out"; then
    echo "ok: '$1'"
  else
    echo "FAIL: '$1'; what was written:"
    printf '%s\n' "$out"
    failed=1
  fi
}
refused() {
  if render "$1" >/dev/null 2>&1; then
    echo "FAIL: '$1' was written"
    failed=1
  else
    echo "ok: '$1' refused"
  fi
}

bash_version=$(if [[ -n "$image" ]]; then docker run --rm "$image" bash -c 'echo $BASH_VERSION'; else bash -c 'echo $BASH_VERSION'; fi)
echo "bash ${bash_version}${image:+ in ${image}}"
expect "ghcr.io/nailtongomes/rpa-worker-selenium" "ghcr.io/nailtongomes/rpa-worker-selenium"
expect "ghcr.io/owner/selenium-worker" "ghcr.io/owner/selenium-worker"
expect "ghcr.io/a/one,ghcr.io/b/two:1.0,hello-world" "ghcr.io/a/one,ghcr.io/b/two:1.0,hello-world"
expect " ghcr.io/a/one , ghcr.io/b/two " "ghcr.io/a/one,ghcr.io/b/two"
expect "ghcr.io/a/one,,ghcr.io/b/two" "ghcr.io/a/one,ghcr.io/b/two"
expect "ghcr.io/a/one," "ghcr.io/a/one"
expect ",ghcr.io/a/one" "ghcr.io/a/one"
expect "ghcr.io/a/one@sha256:0123456789abcdef" "ghcr.io/a/one@sha256:0123456789abcdef"
refused ","
refused "   "
refused "GHCR.io/A/One"
refused 'ghcr.io/a/one"x'
exit "$failed"
