#!/bin/sh
# certbot against Pebble, for tests/internet/tls.sh (compose.tls-test.yml):
# what examples/relay/certbot.sh does, with Pebble in place of Let's Encrypt
# and the standalone challenge in place of Cloudflare's DNS. Renewals are
# made by the test (`certbot renew --force-renewal`).
set -eu
: "${RELAY_DOMAIN:?RELAY_DOMAIN}"
until certbot certonly --non-interactive --agree-tos --register-unsafely-without-email \
  --server https://pebble:14000/dir --no-verify-ssl --standalone \
  --key-type ecdsa --cert-name "$RELAY_DOMAIN" -d "$RELAY_DOMAIN"; do
  sleep 2
done
echo "certbot: issued for $RELAY_DOMAIN"
exec sleep infinity
