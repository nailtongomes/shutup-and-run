#!/usr/bin/env bash
# The files CI does not otherwise read until late, read in seconds:
# - every JSON file of the repository parses;
# - the compose files resolve (`docker compose config`, no daemon needed),
#   the relay's with its .env.example, so a variable it requires and the
#   example does not give is found here, not on the operator's server;
# - every variable compose.yml names is in .env.example, set or commented;
# - every picture a Markdown or HTML file names by a relative path is there,
#   and the project's page (site/, scripts/build-site.sh) builds whole;
# - every link between Markdown files leads to a file and a heading that exist;
# - every file of rules in docs/agents/ is named in AGENTS.md;
# - a release is not published before its commit's CI passed;
# - every Action is pinned to a commit, and no workflow writes by default.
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

# Every picture a Markdown or HTML file of the repository names by a
# relative path is there (the README's, the docs', the project's page).
python3 -I - <<'PY' || fail "a picture is missing"
import pathlib, re, sys
bad = 0
pattern = re.compile(r'(?:\]\(|src=")([^)"\s]+\.(?:png|jpe?g|gif|svg|webp))', re.I)
for doc in pathlib.Path(".").rglob("*"):
    # site/ takes its pictures at build time: build-site.sh checks it below.
    if doc.suffix not in (".md", ".html") or any(p in doc.parts for p in ("target", ".git", "node_modules", "site")):
        continue
    for ref in pattern.findall(doc.read_text(encoding="utf-8", errors="replace")):
        if "://" in ref or ref.startswith(("data:", "/", "${")):
            continue
        if not (doc.parent / ref.split("#")[0]).is_file():
            print(f"lint-config: {doc} shows {ref}, which is not there", file=sys.stderr)
            bad = 1
sys.exit(bad)
PY

# Every link a Markdown file makes to a file or heading of the repository
# leads somewhere: the headings are GitHub's anchors.
python3 -I - <<'PY' || fail "a link leads nowhere"
import functools, pathlib, re, subprocess, sys, unicodedata, urllib.parse

def slug(heading):
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", heading).strip().lower()
    return "".join(c for c in text if c in " -_" or c.isalnum() or unicodedata.category(c) == "Mn").replace(" ", "-")

def prose(path):
    return re.sub(r"^( *)```.*?^\1```", "", path.read_text(encoding="utf-8"), flags=re.M | re.S)

@functools.cache
def anchors(path):
    seen, out = {}, set()
    for heading in re.findall(r"^#{1,6} +(.+?) *$", prose(path), re.M):
        name = slug(heading)
        n = seen.get(name, 0)
        seen[name] = n + 1
        out.add(f"{name}-{n}" if n else name)
    return out

bad = 0
for name in subprocess.check_output(["git", "ls-files", "-co", "--exclude-standard", "*.md"], text=True).split("\n"):
    doc = pathlib.Path(name)
    if not name or not doc.is_file():
        continue
    for ref in re.findall(r"\]\(([^)\s]+)\)", re.sub(r"`[^`\n]*`", "", prose(doc))):
        if re.match(r"[a-z]+:", ref):
            continue
        path, _, anchor = urllib.parse.unquote(ref).partition("#")
        target = doc.parent / path if path else doc
        if not target.exists():
            print(f"lint-config: {doc} links {ref}, which is not there", file=sys.stderr)
            bad = 1
        elif anchor and target.suffix == ".md" and anchor not in anchors(target.resolve()):
            print(f"lint-config: {doc} links {ref}: no such heading", file=sys.stderr)
            bad = 1
sys.exit(bad)
PY

# AGENTS.md is the index of the rules by area: one it does not name is not read.
for file in docs/agents/*.md; do
  grep -qF "($file)" AGENTS.md || fail "AGENTS.md does not name $file"
done

# A release is built while main's CI runs; only this `needs` holds its publishing.
release=.github/workflows/release.yml
if ! grep -A1 -E '^  publish:$' "$release" | grep -qE 'needs: \[.*\bci\b.*\]' \
  || ! grep -A20 -E '^  ci:$' "$release" | grep -q 'scripts/wait-ci.sh'; then
  fail "$release: publish does not wait for this commit's CI"
fi

# A tag of an Action can be moved to other code by whoever takes its repository;
# a commit cannot. The comment says which version it is. And a step that is
# taken finds no token that writes: none by default, none left by checkout.
python3 -I - <<'PY' || fail "a workflow takes an Action by a name that can move, or writes by default"
import pathlib, re, sys
bad = 0
for path in sorted(pathlib.Path(".github/workflows").glob("*.y*ml")):
    text = path.read_text(encoding="utf-8")
    def say(what):
        global bad
        print(f"lint-config: {path}: {what}", file=sys.stderr)
        bad = 1
    for ref in re.findall(r"^\s*(?:- )?uses:\s*(.+?)\s*$", text, re.M):
        if not ref.startswith("./") and not re.fullmatch(r"[\w./-]+@[0-9a-f]{40} # \S+", ref):
            say(f"{ref} is not a full commit with its version in a comment")
    top = re.search(r"^permissions:\n((?:  .+\n)+)", text, re.M)
    if not top or "write" in top[1]:
        say("the workflow's own `permissions` are missing, or write: a job asks for what it needs")
    if text.count("actions/checkout@") != len(re.findall(r"persist-credentials: false$", text, re.M)):
        say("a checkout without `persist-credentials: false`")
sys.exit(bad)
PY

start=$(python3 -B tests/apps/start.py 2>&1) || {
  echo "$start" >&2
  fail "a micro app's start (src/apps/start.py) is not what its test says"
}

site=$(mktemp -d)
bash scripts/build-site.sh "$site/out" >/dev/null || fail "the project's page names a file it lacks"
rm -rf "$site"

# The monitor's and the web panel's scripts are modules served as they are,
# with no build step: a syntax error would reach the page.
if command -v node >/dev/null 2>&1; then
  for js in src/monitor/*.js src/monitor/page/*.js src/monitor/ui/*.js src/monitor/web/*.js; do
    node --check --input-type=module <"$js" >/dev/null 2>&1 || fail "$js does not parse as a module"
  done
  # A name one part of the page uses and does not import fails only at a click.
  node tests/monitor/imports.mjs || fail "a part of the monitor's page names what it does not import"
else
  echo "lint-config: node is not installed; the monitor's scripts were not checked" >&2
fi

if [ "$failed" -ne 0 ]; then
  exit 1
fi
echo "lint-config: JSON, compose files, .env.example, pictures and links agree"
