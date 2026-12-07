#!/usr/bin/env bash
# The version of a release, in every file that names it: Cargo.toml,
# Cargo.lock, and the images of the example compose files (relay and web
# panel), which a test holds to Cargo.toml. Then the advisories, when
# cargo-deny is here. It commits nothing: the owner asks for a release.
#
#   bash scripts/bump.sh 0.2.59
set -euo pipefail

new="${1:-}"
if [[ ! "${new}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "usage: bash scripts/bump.sh X.Y.Z" >&2
  exit 2
fi
cd "$(dirname "$0")/.."
old="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
if [[ "${old}" == "${new}" ]]; then
  echo "Cargo.toml is ${old} already" >&2
  exit 1
fi

sed -i "0,/^version = \"${old}\"$/s//version = \"${new}\"/" Cargo.toml
cargo update --offline --precise "${new}" -p shutup-and-run >/dev/null 2>&1 \
  || cargo update --offline -p shutup-and-run >/dev/null
for file in examples/relay/compose.yml examples/relay/compose.dev.yml examples/monitor/compose.yml; do
  sed -i -E "s#(ghcr\.io/nailtongomes/shutup-and-run-(relay|monitor)):[0-9]+\.[0-9]+\.[0-9]+#\1:${new}#" "${file}"
done

grep -q "^name = \"shutup-and-run\"" Cargo.lock
grep -A1 '^name = "shutup-and-run"$' Cargo.lock | grep -q "version = \"${new}\"" \
  || { echo "Cargo.lock still names another version" >&2; exit 1; }
if grep -rn "shutup-and-run-\(relay\|monitor\):${old}" examples/; then
  echo "an example still names ${old}" >&2
  exit 1
fi
echo "${old} -> ${new}: Cargo.toml, Cargo.lock, examples/relay, examples/monitor"

if command -v cargo-deny >/dev/null; then
  cargo deny check advisories
else
  echo "cargo-deny is not here: CI checks the advisories"
fi
