#!/usr/bin/env bash
# The monitor's pictures, for the README, docs/MONITOR.md and the project's page:
# docs/screenshots/{en,pt}-monitor.png and {en,pt}-monitor-relays.png.
#
#   bash scripts/monitor-screenshots.sh [BIN]
#
# BIN is a built binary (default target/release/shutup-and-run, built when
# missing). It runs `monitor serve` on 127.0.0.1 with a list of its own, in a
# temporary folder, against scripts/monitor-scene.py: two servers and a
# relay that are made up (names, addresses of the documentation ranges, and
# a demonstration token). No Docker. It waits five minutes so the charts of
# the last 30 minutes have a line (SCREENSHOTS_WAIT, in seconds, to change it).
#
# Set CHROMIUM to use an installed Chromium executable.
# Needs python3 and node with the playwright package and its Chromium, like
# scripts/screenshots.sh. Pillow, when python3 has it, makes the files smaller.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:-$ROOT/target/release/shutup-and-run}
OUT=$ROOT/docs/screenshots
PORT=${SCREENSHOTS_PORT:-18795}
SCENE=$((PORT + 10))
WAIT=${SCREENSHOTS_WAIT:-300}
TOKEN=demo-token-for-screenshots-0123456789

if [[ ! -x "$BIN" ]]; then
  (cd "$ROOT" && cargo build --release --locked)
fi
node -e "require('playwright')" 2>/dev/null || {
  echo "FAIL: node cannot load playwright (npm install playwright && npx playwright install chromium)" >&2
  exit 1
}

WORK=$(mktemp -d)
PIDS=()
cleanup() {
  for pid in "${PIDS[@]}"; do
    kill "$pid" 2>/dev/null || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT

python3 -I "$ROOT/scripts/monitor-scene.py" "$SCENE" "$TOKEN" &
PIDS+=($!)

mkdir -p "$WORK/shutup-and-run"
cat > "$WORK/shutup-and-run/monitor.json" <<EOF
{
  "servers": [
    {"name": "rpa-server", "url": "http://127.0.0.1:${SCENE}", "token": "${TOKEN}"},
    {"name": "office-box", "url": "http://127.0.0.1:$((SCENE + 1))", "token": "${TOKEN}"}
  ],
  "relays": [
    {"name": "relay", "address": "127.0.0.1:$((SCENE + 2))", "token": "${TOKEN}",
     "proxy": "127.0.0.1:8080",
     "seen": {"office-pc-01": 1, "shop-laptop": 1, "reception-pc": 1, "warehouse-pc": $(( $(date +%s) - 26 * 3600 ))}}
  ]
}
EOF
chmod 600 "$WORK/shutup-and-run/monitor.json"

XDG_CONFIG_HOME=$WORK HOME=$WORK "$BIN" monitor serve --port "$PORT" > "$WORK/monitor.log" 2>&1 &
PIDS+=($!)
for _ in $(seq 1 50); do
  curl -fsS --noproxy '*' -o /dev/null "http://127.0.0.1:$PORT/" 2>/dev/null && break
  sleep 0.2
done
curl -fsS --noproxy '*' -o /dev/null "http://127.0.0.1:$PORT/" || {
  cat "$WORK/monitor.log" >&2
  exit 1
}
echo "monitor on http://127.0.0.1:$PORT/; waiting ${WAIT}s for the charts"
sleep "$WAIT"

mkdir -p "$OUT"
OUT=$OUT URL="http://127.0.0.1:$PORT/" node - <<'EOF'
const { chromium } = require("playwright");
(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined });
  for (const lang of ["en", "pt"]) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, deviceScaleFactor: 1, colorScheme: "light" });
    await context.addInitScript((l) => {
      localStorage.setItem("monitor.lang", l);
      localStorage.setItem("monitor.selected", "rpa-server");
    }, lang);
    const page = await context.newPage();
    await page.goto(process.env.URL);
    await page.waitForSelector("#active-work [data-cancel]");
    await page.waitForTimeout(1500);
    // The home page: the servers, what runs, and the ended jobs closed.
    const box = await page.locator("#ended-card").boundingBox();
    await page.screenshot({ path: `${process.env.OUT}/${lang}-monitor.png`, clip: { x: 0, y: 0, width: 1280, height: Math.ceil(box.y + box.height + 16) }, fullPage: true });
    // The relay and the PCs that lend their internet.
    await page.evaluate(() => { document.getElementById("relays-card").open = true; });
    await page.waitForTimeout(500);
    await page.locator("#relays-card").screenshot({ path: `${process.env.OUT}/${lang}-monitor-relays.png` });
    await context.close();
  }
  await browser.close();
})().catch((e) => { console.error(e); process.exit(1); });
EOF

if python3 -c "import PIL" 2>/dev/null; then
  for f in "$OUT"/{en,pt}-monitor*.png; do
    python3 -c 'import sys; from PIL import Image; i = Image.open(sys.argv[1]); i.convert("RGB").quantize(256).save(sys.argv[1], optimize=True)' "$f"
  done
fi
ls -l "$OUT"/{en,pt}-monitor*.png
