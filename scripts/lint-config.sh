#!/usr/bin/env bash
# The files CI does not otherwise read until late, read in seconds:
# - every JSON file of the repository parses;
# - the compose files resolve (`docker compose config`, no daemon needed),
#   the relay's with its .env.example, so a variable it requires and the
#   example does not give is found here, not on the operator's server;
# - every variable compose.yml names is in .env.example, set or commented.
# The workflows are read by actionlint, in the same CI job.
set -euo pipefail
cd "$(dirname "$0")/.."

failed=0
fail() {
  echo "lint-config: $*" >&2
  failed=1
}

while IFS= read -r -d '' file; do
  python3 -c 'import json, sys; json.load(open(sys.argv[1], encoding="utf-8"))' "$file" \
    || fail "$file is not valid JSON"
done < <(find . -name '*.json' -not -path './target/*' -not -path './.git/*' -print0)

relay=examples/relay
docker compose -f "$relay/compose.yml" --env-file "$relay/.env.example" config -q \
  || fail "$relay/compose.yml does not resolve with $relay/.env.example"
RELAY_TOKEN=a-pcs-token-0123 docker compose -f "$relay/compose.dev.yml" config -q \
  || fail "$relay/compose.dev.yml does not resolve"
TLS_TEST_DIR=/tmp docker compose --env-file "$relay/.env.example" \
  -f "$relay/compose.yml" -f tests/internet/compose.tls-test.yml config -q \
  || fail "tests/internet/compose.tls-test.yml does not resolve over $relay/compose.yml"

while IFS= read -r name; do
  grep -Eq "^#? ?${name}=" "$relay/.env.example" \
    || fail "$relay/compose.yml reads ${name}, which $relay/.env.example does not name"
done < <(grep -oE '[$][{][A-Z_]+' "$relay/compose.yml" | cut -c3- | sort -u)

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "lint-config: JSON, compose files and .env.example agree"
