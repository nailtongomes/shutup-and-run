#!/usr/bin/env bash
# The relay of TLS as an operator runs it (0.2.46), on one Linux machine:
#
# - examples/relay/compose.yml with Docker Compose, its relay image built
#   from this binary, and certbot issuing for real from Pebble, Let's
#   Encrypt's test server (compose.tls-test.yml), with certbot's live/
#   links into archive/;
# - a PC that joins with sars://, pinning Pebble's authority;
# - the operator's list over TLS with the operator's token, refused to the
#   PCs' token;
# - the HTTPS proxy with a PC's login from curl, Python requests and httpx;
#   refused with a wrong password, without the authority, or in the clear;
# - rpa-worker-selenium (amd64 or arm64, as this machine) with
#   EGRESS_PROXY_URL=https://...: its own check of Python, Chrome,
#   SeleniumBase UC and Firefox going out through the relay;
# - a renewal by certbot, read by the relay without a restart, the PC
#   still connected; then the relay restarted, and the PC back by itself.
#
# Every site is on the internet (a PC never carries a stream to its own
# network): https://api.ipify.org. CI runs it in the musl job, as root:
#
#   sudo bash tests/internet/tls.sh target/x86_64-unknown-linux-musl/release/shutup-and-run
#
# TLS_TEST_SAME_IP=0 skips comparing the address seen through the PC
# with this machine's (both are this machine's here). TLS_TEST_RPA=0 leaves out rpa-worker-selenium (a big image); RPA_IMAGE
# names another one. Leaves nothing behind.
set -euo pipefail

bin=$(realpath "${1:?usage: tls.sh PATH_TO_STATIC_BINARY}")
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
chmod 755 "$work"
export TLS_TEST_DIR="$work"
project=sar-tls-test
domain=relay.test
pcs_token=ci-pcs-token-0123
admin_token=ci-operator-token-0123
login=ci-pc:ci-pc-password-0123456789
agents_port=17443
proxy_port=18443
proxy="https://$login@$domain:$proxy_port"
compose=(docker compose -p "$project" --env-file "$work/.env"
  -f "$repo/examples/relay/compose.yml" -f "$here/compose.tls-test.yml")
serve_pid=

# A registry that drops a download midway (ghcr.io answers EOF at times) is
# not what this test is about: each image is pulled up to four times.
pull() {
  local n
  for n in 1 2 3 4; do
    docker pull -q "$1" >/dev/null && return 0
    echo "pull of $1 failed (try $n of 4)" >&2
    sleep $((n * 5))
  done
  return 1
}

fail() {
  echo "FAIL: $*" >&2
  "${compose[@]}" logs --no-color --tail 60 relay certbot >&2 || true
  exit 1
}
finish() {
  "$bin" internet off --forget >/dev/null 2>&1 || true
  [ -n "$serve_pid" ] && kill "$serve_pid" 2>/dev/null || true
  "${compose[@]}" down -v --remove-orphans >/dev/null 2>&1 || true
  sed -i "/ $domain # tls.sh\$/d" /etc/hosts || true
  rm -rf "$work"
}
trap finish EXIT

in_log() {
  "${compose[@]}" logs --no-color relay >"$work/relay.log" 2>&1
  grep -q "$1" "$work/relay.log"
}
served() {
  openssl s_client -connect "127.0.0.1:$agents_port" -servername "$domain" </dev/null 2>/dev/null |
    openssl x509 -noout -fingerprint -sha256 | sed 's/^[^=]*=//'
}

echo "== the relay by Docker Compose, its certificate from certbot"
cp "$bin" "$work/shutup-and-run"
cp "$repo/examples/relay/Dockerfile" "$work/"
docker build -q -t shutup-and-run-relay:tls-test "$work" >/dev/null
cp "$here/certbot-test.sh" "$work/"
cat >"$work/.env" <<ENV
RELAY_DOMAIN=$domain
RELAY_TOKEN=$pcs_token
RELAY_ADMIN_TOKEN=$admin_token
CLOUDFLARE_API_TOKEN=not-used-here
RELAY_BIND=127.0.0.1
RELAY_AGENTS_PORT=$agents_port
RELAY_PROXY_PORT=$proxy_port
ENV
# A machine that allows fewer open files than the compose file asks.
hard=$(ulimit -Hn)
if [ "$hard" != unlimited ] && [ "$hard" -lt 65536 ]; then
  printf 'services:\n  relay:\n    ulimits:\n      nofile: %s\n' "$hard" >"$work/nofile.yml"
  compose+=(-f "$work/nofile.yml")
fi
for image in $("${compose[@]}" config --images); do
  [ "$image" = shutup-and-run-relay:tls-test ] && continue
  pull "$image" || fail "docker pull $image"
done
"${compose[@]}" up -d --quiet-pull || fail "docker compose up"
echo "127.0.0.1 $domain # tls.sh" >>/etc/hosts
for _ in $(seq 1 60); do
  [ -n "$(served)" ] && break
  sleep 1
done
first=$(served)
[ -n "$first" ] || fail "no TLS on $agents_port"
echo "serving sha256 $first"
curl -sfk --noproxy '*' https://127.0.0.1:15000/roots/0 >"$work/root.pem" || fail "Pebble's root"
curl -sfk --noproxy '*' https://127.0.0.1:15000/intermediates/0 >"$work/authority.pem" || fail "Pebble's authority"
pin=$(openssl x509 -in "$work/authority.pem" -noout -fingerprint -sha256 | sed 's/^[^=]*=//')
in_log "TLS, certificate sha256" || fail "the relay does not say TLS"

echo "== a PC joins with sars://, pinning the authority"
join="sars://$login@$domain:$agents_port?token=$pcs_token&pin=${pin//:/}"
"$bin" internet on --join "$join" >/dev/null
if ! pgrep -f "internet serve" >/dev/null; then
  "$bin" internet serve >"$work/serve.log" 2>&1 &
  serve_pid=$!
fi
connected() {
  for _ in $(seq 1 60); do
    "$bin" internet status --json | grep -q '"state":"connected"' && return 0
    sleep 1
  done
  "$bin" internet status || true
  return 1
}
connected || fail "the PC did not connect over TLS"
"$bin" internet credentials --json | grep -q "\"proxy\":\"https://ci-pc:" || fail "credentials are not https"

echo "== the operator's list: the operator's token, not the PCs'"
list() { curl -s --noproxy '*' --cacert "$work/root.pem" -H "Authorization: Bearer $1" -o "$work/list" -w '%{http_code}' "https://$domain:$agents_port/pcs"; }
[ "$(list "$admin_token")" = 200 ] || fail "the operator's token was refused"
grep -q '"id":"ci-pc"' "$work/list" || fail "the PC is not on the list"
grep -q '"days_left":' "$work/list" || fail "no certificate on the list"
[ "$(list "$pcs_token")" = 401 ] || fail "the PCs' token opened the list"

echo "== the HTTPS proxy: curl"
direct=$(curl -sf https://api.ipify.org) || fail "no internet here"
through=$(curl -sf --proxy "$proxy" --proxy-cacert "$work/root.pem" https://api.ipify.org) || fail "curl through the proxy"
echo "direct $direct, through the PC $through"
# Behind a pool of egress addresses (some sandboxes) they differ: TLS_TEST_SAME_IP=0.
if [ "${TLS_TEST_SAME_IP:-1}" = 1 ]; then
  [ "$through" = "$direct" ] || fail "not this PC's address"
fi
in_log "relay: ci-pc api.ipify.org:443" || fail "no stream on the relay's log"
code=$(curl -s -o /dev/null -w '%{http_connect}' --proxy "https://ci-pc:wrong-password-0123456@$domain:$proxy_port" \
  --proxy-cacert "$work/root.pem" https://api.ipify.org || true)
[ "$code" = 407 ] || fail "a wrong password got $code"
if curl -sf --max-time 10 --proxy "$proxy" https://api.ipify.org >/dev/null 2>&1; then
  fail "curl went through without trusting the authority"
fi
if curl -sf --max-time 10 --proxy "http://$login@$domain:$proxy_port" https://api.ipify.org >/dev/null 2>&1; then
  fail "the proxy answered in the clear"
fi

arch_tag=
if [ "$(uname -m)" = aarch64 ]; then arch_tag=-arm64; fi
rpa_image=${RPA_IMAGE:-ghcr.io/nailtongomes/rpa-worker-selenium:latest$arch_tag}
if [ "${TLS_TEST_RPA:-1}" = 1 ]; then
  echo "== $rpa_image: Python requests and httpx"
  # The authority of the test, beside the system's: Python reads SSL_CERT_FILE.
  mkdir -p "$work/ca"
  # TLS_TEST_EXTRA_CA: an authority that intercepts this machine's HTTPS (a sandbox's).
  cat /etc/ssl/certs/ca-certificates.crt "$work/root.pem" ${TLS_TEST_EXTRA_CA:+"$TLS_TEST_EXTRA_CA"} >"$work/ca/bundle.pem"
  chmod -R a+rX "$work/ca"
  pull "$rpa_image" || fail "docker pull $rpa_image"
  rpa=(docker run --rm --network host --add-host "$domain:127.0.0.1" --shm-size 2g
    -v "$work/ca:/ca:ro" -e SSL_CERT_FILE=/ca/bundle.pem -e REQUESTS_CA_BUNDLE=/ca/bundle.pem -e USE_XVFB=1)
  "${rpa[@]}" -i -e PROXY="$proxy" -e DIRECT="$direct" -e SAME_IP="${TLS_TEST_SAME_IP:-1}" "$rpa_image" python - <<'PY' || fail "requests or httpx"
import os, ssl, httpx, requests
proxy, direct, bundle = os.environ["PROXY"], os.environ["DIRECT"], os.environ["SSL_CERT_FILE"]
r = requests.get("https://api.ipify.org", proxies={"https": proxy, "http": proxy}, verify=bundle, timeout=60)
same = os.environ.get("SAME_IP", "1") == "1"
assert r.ok and (r.text.strip() == direct or not same), ("requests", r.text)
print("requests:", r.text.strip())
ctx = ssl.create_default_context(cafile=bundle)
with httpx.Client(proxy=httpx.Proxy(proxy, ssl_context=ctx), verify=ctx, timeout=60) as c:
    t = c.get("https://api.ipify.org").text.strip()
assert t and (t == direct or not same), ("httpx", t)
print("httpx:", t)
PY
  echo "== $rpa_image: EGRESS_PROXY_URL=https://..., Chrome, SeleniumBase UC and Firefox"
  # RPA_CHECK_ARGS: more of egress_check.py's options (--insecure in a sandbox that intercepts HTTPS).
  read -ra expected <<<"${RPA_CHECK_ARGS:-}"
  if [ "${TLS_TEST_SAME_IP:-1}" = 1 ]; then expected+=(--expected-ip "$direct"); fi
  "${rpa[@]}" -e EGRESS_PROXY_URL="$proxy" "$rpa_image" \
    python /app/egress_check.py "${expected[@]}" || fail "rpa-worker-selenium's egress check"
  in_log "relay: ci-pc api.ipify.org:443" || fail "no stream of the image on the relay's log"
fi

echo "== a renewal by certbot: read without a restart"
# With no terminal certbot first sleeps up to 8 minutes, to spread the
# renewals of the world over Let's Encrypt: here there is only Pebble.
since=$("$bin" internet status --json | sed -n 's/.*"connected_since":"\([^"]*\)".*/\1/p')
"${compose[@]}" exec -T certbot certbot renew --force-renewal --no-verify-ssl --no-random-sleep-on-renew >/dev/null 2>&1 || fail "certbot renew"
"${compose[@]}" exec -T certbot sh -c "readlink /etc/letsencrypt/live/$domain/fullchain.pem" | grep -q 'fullchain2.pem' ||
  fail "certbot did not move its link"
"${compose[@]}" kill -s HUP relay >/dev/null
for _ in $(seq 1 20); do
  [ "$(served)" != "$first" ] && break
  sleep 1
done
second=$(served)
[ "$second" != "$first" ] || fail "the relay still serves the old certificate"
in_log "certificate reloaded" || fail "no reload on the relay's log"
echo "now serving sha256 $second"
curl -sf --proxy "$proxy" --proxy-cacert "$work/root.pem" https://api.ipify.org >/dev/null || fail "the proxy after the renewal"
now=$("$bin" internet status --json | sed -n 's/.*"connected_since":"\([^"]*\)".*/\1/p')
[ -n "$since" ] && [ "$now" = "$since" ] || fail "the PC reconnected for a renewal ($since, $now)"

echo "== the relay restarted: the PC comes back by itself"
"${compose[@]}" restart relay >/dev/null
again=
for i in $(seq 1 60); do
  again=$(curl -sf --proxy "$proxy" --proxy-cacert "$work/root.pem" https://api.ipify.org || true)
  if [ -n "$again" ]; then
    echo "after the restart, through the PC again in about $i s"
    break
  fi
  sleep 1
done
[ -n "$again" ] || fail "nothing through the PC within 60 s of the restart"
echo "ok"
