#!/usr/bin/env bash
# The project's page (GitHub Pages, .github/workflows/pages.yml): site/ plus
# the README's pictures in img/, put together in OUT. It fails when a page
# names a local file (a picture, a stylesheet, another page) that OUT lacks,
# so CI (scripts/lint-config.sh) catches a broken picture before it is live.
#
#   bash scripts/build-site.sh OUT
set -euo pipefail
cd "$(dirname "$0")/.."
out="${1:?the folder to build into}"
rm -rf "$out"
mkdir -p "$out/img"
cp -R site/. "$out/"
cp docs/screenshots/en-*.png docs/screenshots/pt-*.png "$out/img/"
python3 -I - "$out" <<'PY'
import pathlib, re, sys
out = pathlib.Path(sys.argv[1])
bad = 0
for page in out.rglob("*.html"):
    for ref in re.findall(r'(?:src|href)="([^"#]+)', page.read_text(encoding="utf-8")):
        if "://" in ref or ref.startswith(("data:", "mailto:")):
            continue
        target = (page.parent / ref).resolve()
        if target.is_dir():
            target = target / "index.html"
        if not target.is_file():
            print(f"build-site: {page.relative_to(out)} names {ref}, which is not there", file=sys.stderr)
            bad = 1
sys.exit(bad)
PY
echo "build-site: $(find "$out" -type f | wc -l) files in $out"
