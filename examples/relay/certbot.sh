#!/bin/sh
# The relay's certificate, in the `certbot` service of compose.yml: issued on
# the first start with Let's Encrypt's DNS-01 challenge on Cloudflare, then
# renewed when due (30 days before it ends), looked at twice a day. certbot
# writes a renewal to new files in archive/ and moves the links in live/;
# the relay reads them within 10 minutes. A failed attempt changes nothing
# in live/: the certificate in use stays.
#
# The Cloudflare token comes from the environment and is written only inside
# this container (/tmp, mode 600), never to the volume or the log.
set -eu

: "${RELAY_DOMAIN:?RELAY_DOMAIN}"
: "${CLOUDFLARE_API_TOKEN:?CLOUDFLARE_API_TOKEN}"
live="/etc/letsencrypt/live/$RELAY_DOMAIN/fullchain.pem"

umask 077
ini=/tmp/cloudflare.ini
printf 'dns_cloudflare_api_token = %s\n' "$CLOUDFLARE_API_TOKEN" >"$ini"

set -- --non-interactive --agree-tos \
  --dns-cloudflare --dns-cloudflare-credentials "$ini" \
  --dns-cloudflare-propagation-seconds "${PROPAGATION_SECONDS:-30}"
if [ -n "${LETSENCRYPT_EMAIL:-}" ]; then
  set -- "$@" --email "$LETSENCRYPT_EMAIL"
else
  set -- "$@" --register-unsafely-without-email
fi
if [ -n "${CERTBOT_SERVER:-}" ]; then
  set -- "$@" --server "$CERTBOT_SERVER"
fi

while :; do
  if [ ! -s "$live" ]; then
    # ECDSA: hundreds of PCs reconnect at once after a restart, and an
    # ECDSA handshake costs the relay a fraction of an RSA one.
    if certbot certonly "$@" --key-type ecdsa --cert-name "$RELAY_DOMAIN" -d "$RELAY_DOMAIN"; then
      echo "certbot: issued for $RELAY_DOMAIN"
    else
      # Let's Encrypt allows 5 failed validations an hour: try again later.
      echo "certbot: not issued for $RELAY_DOMAIN; trying again in 30 minutes"
      sleep 1800
      continue
    fi
  else
    # Only what is due; a failure leaves live/ as it was.
    certbot renew "$@" || echo "certbot: renewal failed; the certificate in use stays, the next try is in 12 hours"
  fi
  sleep 43200
done
