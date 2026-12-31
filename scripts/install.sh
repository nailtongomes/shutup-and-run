#!/usr/bin/env bash
# Install shutup-and-run on Ubuntu, x86_64 or ARM (aarch64: Oracle's Ampere,
# AWS Graviton; 0.2.45). The release's binary for `uname -m`.
#
# Online:
#   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo bash
#
# Offline, with a binary you already have:
#   sudo SHUTUP_AND_RUN_BIN=./shutup-and-run bash scripts/install.sh
#
# Allowlist on first install (comma-separated; later, edit config.toml):
#   curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/you/worker bash
#
# Show the token once:  sudo SHUTUP_AND_RUN_SHOW_TOKEN=1 bash scripts/install.sh
# Skip ufw:             sudo SHUTUP_AND_RUN_NO_UFW=1 bash scripts/install.sh
# Lend the internet connection too, through the operator's relay (made-up values):
#   curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_RELAY=relay.example.com:7000 SHUTUP_AND_RUN_RELAY_TLS=1 \
#     SHUTUP_AND_RUN_RELAY_TOKEN=<token> SHUTUP_AND_RUN_INTERNET_LOGIN=<id>:<password> bash
# (SHUTUP_AND_RUN_RELAY_TLS=1 for a relay with a certificate, 0.2.46; SHUTUP_AND_RUN_RELAY_PIN for a self-signed one.)
# Or let your poll URL say where the relay is (docs/INTEGRATION-CONTRACT.md):
#   curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_LEND_INTERNET=1 \
#     SHUTUP_AND_RUN_POLL_URL=https://orchestrator.example/poll bash
# Only the internet connection, no Docker and no worker: add SHUTUP_AND_RUN_INTERNET_ONLY=1.
# Or the one-line invitation the monitor makes (Relays, New PC), which means
# only the internet connection:
#   curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_JOIN='sars://<id>:<password>@relay.example.com:7000?token=<token>' bash
# or a relay's public invitation, 'sar://relay.example.com:7000' (0.2.44).
# The operator's relay for internet sharing, as the systemd unit shutup-and-run-relay
# (no Docker needed; PCs dial in on 7000, containers use the proxy on Docker's
# bridge address, 172.17.0.1:8080; docs/SERVIDOR.pt-BR.md). With TLS (0.2.46),
# the certificate's two PEM files; without them it runs --plain, said so:
#   curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_RELAY_SERVER=1 \
#     SHUTUP_AND_RUN_RELAY_TLS_CERT=/etc/letsencrypt/live/relay.example.com/fullchain.pem \
#     SHUTUP_AND_RUN_RELAY_TLS_KEY=/etc/letsencrypt/live/relay.example.com/privkey.pem bash
# (examples/relay/compose.yml issues and renews that certificate with Docker.)
# Run the plain line too, before or after, for a worker on the same server.
# A server that only runs jobs, many at once (docs/SERVER.md: config.json,
# resource_profile "server", Restart=always, journald capped at 1 GiB unless
# the machine sets its own limit or SHUTUP_AND_RUN_NO_JOURNALD=1):
#   curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_PROFILE=server \
#     SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/you/worker SHUTUP_AND_RUN_ALLOW_FROM=203.0.113.20 bash
# Optional there: SHUTUP_AND_RUN_MAX_SLOTS, SHUTUP_AND_RUN_BIND (default 0.0.0.0).
# Reached through your relay, with no public address, domain or open port
# (0.2.50): the monitor's "+ New server" gives the whole line, with
#   SHUTUP_AND_RUN_REACH='sars://<id>:<password>@relay.example.com:7000?token=<servers token>'
#   SHUTUP_AND_RUN_API_TOKEN=<the token the monitor keeps>
# The API then listens on 127.0.0.1 only (SHUTUP_AND_RUN_BIND to change it).
# Update (0.2.53): the plain online line, whatever is installed. It keeps the
# profile the service runs (a server stays a server), the token, the
# certificate, the config and the history; then checks /health with the
# token of that config, and puts the previous binary and unit back if it
# does not answer. SHUTUP_AND_RUN_PROFILE=worker is a worker said by name.
# Or, once installed (0.2.62), the same update by name, which also updates a
# machine with only the relay or only internet sharing:
#   sudo shutup-and-run upgrade
# Remove it:           sudo bash scripts/install.sh --uninstall
# Remove config too:    sudo bash scripts/install.sh --uninstall --purge
set -euo pipefail

PREFIX=/usr/local/bin
NAME=shutup-and-run
# A short name for the same binary (0.2.64): a link, never a second copy.
ALIAS=shur
ETC=/etc/shutup-and-run
LIB=/var/lib/shutup-and-run
UNIT=/etc/systemd/system/shutup-and-run.service
RELAY_UNIT=/etc/systemd/system/shutup-and-run-relay.service
INTERNET_UNIT=/etc/systemd/system/shutup-and-run-internet.service
JOURNALD=/etc/systemd/journald.conf.d/shutup-and-run.conf
PORT="${SHUTUP_AND_RUN_PORT:-8787}"
server=
profile="${SHUTUP_AND_RUN_PROFILE:-}"
case "$profile" in
  "" | worker) ;;
  server) server=1 ;;
  *)
    echo "SHUTUP_AND_RUN_PROFILE must be server, worker, or unset" >&2
    exit 2
    ;;
esac

reach="${SHUTUP_AND_RUN_REACH:-}"
api_token="${SHUTUP_AND_RUN_API_TOKEN:-}"
# Never echoed: both carry secrets.
reach_shape='^sars?://[A-Za-z0-9._-]+:[A-Za-z0-9._-]+@[^?@/[:space:]]+[?][A-Za-z0-9._=&-]+$'
if [[ -n "$reach" && ! "$reach" =~ $reach_shape ]]; then
  echo "SHUTUP_AND_RUN_REACH is not the monitor's line: sars://ID:PASSWORD@HOST:PORT?token=TOKEN" >&2
  exit 2
fi
if [[ -n "$api_token" && ! "$api_token" =~ ^[A-Za-z0-9._-]{16,512}$ ]]; then
  echo "SHUTUP_AND_RUN_API_TOKEN: 16 to 512 letters, digits, '.', '_' or '-'" >&2
  exit 2
fi

if [[ "$(id -u)" -ne 0 ]]; then
  echo "run as root (sudo)" >&2
  exit 1
fi

if [[ "${1:-}" == "--uninstall" ]]; then
  if [[ -x "$PREFIX/$NAME" ]]; then
    "$PREFIX/$NAME" internet off >/dev/null 2>&1 || true
  fi
  systemctl disable --now "$NAME" "$NAME-relay" >/dev/null 2>&1 || true
  # The micro apps (1.5.0) have no one to look after them any more; their
  # folders stay where they are.
  apps="$(docker ps -aq --filter label=shutup-and-run-app 2>/dev/null || true)"
  if [[ -n "$apps" ]]; then
    echo "$apps" | xargs docker rm -f >/dev/null
    docker network rm shutup-and-run-apps >/dev/null 2>&1 || true
    echo "removed the micro apps' containers. kept their folders (robot_files_dir, /srv/shur-storage/apps when not set)"
  fi
  # The short name goes only when it is ours.
  if [[ "$(readlink "$PREFIX/$ALIAS" 2>/dev/null || true)" == "$PREFIX/$NAME" ]]; then
    rm -f "$PREFIX/$ALIAS"
  fi
  rm -f "$UNIT" "$RELAY_UNIT" "$PREFIX/$NAME"
  if [[ -f "$JOURNALD" ]]; then
    rm -f "$JOURNALD"
    systemctl restart systemd-journald >/dev/null 2>&1 || true
  fi
  systemctl daemon-reload >/dev/null 2>&1 || true
  if [[ "${2:-}" == "--purge" ]]; then
    rm -rf "$ETC" "$LIB"
    echo "removed $NAME, its config, and its data"
  else
    echo "removed $NAME. kept $ETC and $LIB (pass --purge to delete them)"
  fi
  exit 0
fi

# `shutup-and-run upgrade` (0.2.62): an update of what is here, and nothing
# more. It sets SHUTUP_AND_RUN_UPGRADE=1 and no other setting. A worker or a
# server is updated by the plain line, below; a machine with only the relay
# or only internet sharing gets the new binary and its services started
# again on it. With none of them here there is nothing to update.
upgrade=
if [[ "${SHUTUP_AND_RUN_UPGRADE:-}" == 1 ]]; then
  upgrade=1
  unset SHUTUP_AND_RUN_JOIN SHUTUP_AND_RUN_RELAY SHUTUP_AND_RUN_LEND_INTERNET \
    SHUTUP_AND_RUN_INTERNET_ONLY SHUTUP_AND_RUN_RELAY_SERVER
  if [[ ! -f "$UNIT" && ! -f "$RELAY_UNIT" && ! -f "$INTERNET_UNIT" ]]; then
    echo "no service of shutup-and-run here (worker, server, relay or internet sharing): nothing to upgrade. To install it, run the install line (README)." >&2
    exit 1
  fi
fi

# The person's yes to lending the internet: a relay given, or the poll URL
# to ask for one.
lend=
if [[ -n "${SHUTUP_AND_RUN_JOIN:-}" ]]; then
  lend="join"
elif [[ -n "${SHUTUP_AND_RUN_RELAY:-}" ]]; then
  lend=relay
elif [[ "${SHUTUP_AND_RUN_LEND_INTERNET:-}" == 1 && -n "${SHUTUP_AND_RUN_POLL_URL:-}" ]]; then
  lend=discover
fi
internet_only=
if [[ -n "$lend" && "${SHUTUP_AND_RUN_INTERNET_ONLY:-}" == 1 || "$lend" == join ]]; then
  internet_only=1
fi
relay_server=
if [[ "${SHUTUP_AND_RUN_RELAY_SERVER:-}" == 1 ]]; then
  relay_server=1
fi
# An upgrade of a machine with no worker: the binary only, no Docker.
if [[ -n "$upgrade" && ! -f "$UNIT" ]]; then
  internet_only=1
fi

# An update keeps the profile the service runs (0.2.53): the plain line is
# also a server's update. The unit names the config the service reads; a
# config.json with resource_profile "server" is a server's. Without a unit,
# the files say it. Two configs of different kinds and nothing to tell
# which one is meant: nothing is changed, and it says why.
unit_config=
if [[ -f "$UNIT" ]]; then
  unit_config=$(sed -n 's/^Environment=SHUTUP_AND_RUN_CONFIG=//p' "$UNIT" | head -n 1)
fi
server_json() {
  [[ -f "$1" ]] && grep -Eq '"resource_profile"[[:space:]]*:[[:space:]]*"server"' "$1"
}
was=
ambiguous=
if [[ "$unit_config" == *.json ]] && server_json "$unit_config"; then
  was=server
elif [[ -n "$unit_config" ]]; then
  was=worker
  # The service on config.toml, a server's config.json beside it: what an
  # update before 0.2.53 left on a server run without the profile.
  if server_json "$ETC/config.json"; then ambiguous=1; fi
elif server_json "$ETC/config.json"; then
  was=server
  if [[ -f "$ETC/config.toml" ]]; then ambiguous=1; fi
elif [[ -f "$ETC/config.toml" ]]; then
  was=worker
fi
if [[ -z "$internet_only" && -z "$relay_server" ]]; then
  if [[ -z "$profile" && -n "$ambiguous" ]]; then
    echo "this machine has two configs: ${ETC}/config.json (a server's) and ${ETC}/config.toml (a worker's)${unit_config:+; the service reads ${unit_config}}." >&2
    echo "Nothing was changed. Run this again with SHUTUP_AND_RUN_PROFILE=server to keep the server (config.json and its token), or SHUTUP_AND_RUN_PROFILE=worker to keep the worker (config.toml and env)." >&2
    exit 1
  fi
  if [[ "$profile" == worker && "$was" == server && -z "$ambiguous" ]]; then
    echo "this machine is a server (${unit_config:-${ETC}/config.json}); SHUTUP_AND_RUN_PROFILE=worker would turn it into a worker." >&2
    echo "Nothing was changed. To update it, leave SHUTUP_AND_RUN_PROFILE out. To make it a worker, run this with --uninstall, move ${ETC}/config.json away, then run it again." >&2
    exit 1
  fi
  if [[ -z "$profile" && "$was" == server ]]; then
    server=1
    echo "updating the server profile (${unit_config:-${ETC}/config.json})"
  fi
fi
if [[ -n "$reach" || -n "$api_token" ]] && [[ -z "$server" ]]; then
  echo "SHUTUP_AND_RUN_REACH and SHUTUP_AND_RUN_API_TOKEN go with SHUTUP_AND_RUN_PROFILE=server" >&2
  exit 2
fi

# Each step says what it does before it starts, so a slow one is never
# mistaken for a stuck one.
step() { printf '\n==> %s\n' "$*"; }

# Only what is missing is installed: a Docker already here (Docker CE, a
# pinned version) is never replaced by the distribution's docker.io.
step "Checking dependencies"
export DEBIAN_FRONTEND=noninteractive
missing=()
command -v curl >/dev/null 2>&1 || missing+=(curl ca-certificates)
if [[ -z "$internet_only" && -z "$relay_server" ]]; then
  command -v openssl >/dev/null 2>&1 || missing+=(openssl)
  command -v docker >/dev/null 2>&1 || missing+=(docker.io)
fi
if [[ "${#missing[@]}" -gt 0 ]]; then
  echo "installing: ${missing[*]}"
  # A Docker that is new here starts with a limit on every container's log:
  # its own default has none. One that is already here is its owner's.
  if [[ " ${missing[*]} " == *" docker.io "* && ! -e /etc/docker/daemon.json ]]; then
    install -d /etc/docker
    printf '%s\n' '{"log-driver": "json-file", "log-opts": {"max-size": "50m", "max-file": "3"}}' \
      >/etc/docker/daemon.json
    echo "each container keeps at most 150 MB of its log (/etc/docker/daemon.json)"
  fi
  apt-get update
  apt-get install -y "${missing[@]}"
else
  echo "nothing to install"
fi
# Docker's service is started only when it is not running; one that runs
# and does not answer is not restarted (its containers would stop with it):
# the install stops and says what Docker said.
if [[ -z "$internet_only" && -z "$relay_server" ]]; then
  step "Checking Docker"
  docker_info() { timeout 30 docker info --format '{{.ServerVersion}}' 2>&1; }
  if ! docker_said=$(docker_info); then
    if systemctl is-active --quiet docker; then
      [[ -z "$docker_said" ]] && docker_said="no answer in 30 seconds"
      echo "Docker's service runs, but \`docker info\` failed: $(printf '%s' "$docker_said" | head -n 1)" >&2
      echo "Nothing was changed, and Docker was not restarted. Check \`sudo docker info\` and \`systemctl status docker\`, then run this again." >&2
      exit 1
    fi
    echo "Docker's service is not running: starting it"
    systemctl enable --now docker
    docker_said=$(docker_info) || {
      echo "Docker does not answer after its start: $(printf '%s' "$docker_said" | head -n 1)" >&2
      exit 1
    }
  fi
  echo "Docker ${docker_said} answers"
fi

# A slow link is fine; a link that stalls is not: under 1 KiB/s for 60
# seconds is a stall, and curl tries again (3 times), from where it stopped.
# The bar shows size, progress and speed on a terminal.
fetch() {
  local shown=(-sS)
  if [[ "${3:-}" != quiet && -t 2 ]]; then shown=(--progress-bar); fi
  curl -fL "${shown[@]}" --connect-timeout 20 --speed-limit 1024 --speed-time 60 \
    --retry 3 --retry-delay 3 --retry-connrefused -C - -o "$2" "$1"
}
install_bin() {
  step "Installing the binary"
  if [[ -n "${SHUTUP_AND_RUN_BIN:-}" ]]; then
    install -m 0755 "$SHUTUP_AND_RUN_BIN" "$PREFIX/$NAME"
    echo "installed ${SHUTUP_AND_RUN_BIN} (SHUTUP_AND_RUN_BIN: no download, no checksum): $("$PREFIX/$NAME" --version 2>/dev/null || echo 'its version did not answer')"
    return
  fi
  local url asset dir tmp expected actual arch shown began code host
  arch=$(uname -m)
  case "$arch" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *)
      echo "no release binary for ${arch}: x86_64 and aarch64 only; build one and pass SHUTUP_AND_RUN_BIN" >&2
      exit 1
      ;;
  esac
  url="${SHUTUP_AND_RUN_URL:-https://github.com/nailtongomes/shutup-and-run/releases/latest/download/shutup-and-run-${arch}-unknown-linux-musl}"
  asset=$(basename "$url")
  # The address as printed: no login, no query.
  shown=$(sed -e 's/[?#].*//' -e 's#://[^/@]*@#://#' <<<"$url")
  dir=$(mktemp -d)
  tmp="$dir/$asset"
  echo "checksums: ${shown%/*}/SHA256SUMS"
  if ! fetch "${url%/*}/SHA256SUMS" "$dir/SHA256SUMS" quiet; then
    host=${shown#*//}
    echo "could not download SHA256SUMS from ${host%%/*}: check that this machine reaches it" >&2
    rm -rf "$dir"
    exit 1
  fi
  # GNU sha256sum writes "<hash>  <filename>". v0.1.0 recorded the path
  # dist/<filename> because the hash was taken from outside dist/. Match the
  # base name so that release still installs. A wrong hash still stops us.
  expected=$(awk -v asset="$asset" '
    {
      name = $2
      sub(/^.*\//, "", name)
      if (name == asset) { print $1; exit }
    }
  ' "$dir/SHA256SUMS")
  if [[ -z "$expected" ]]; then
    echo "SHA256SUMS has no line for ${asset}" >&2
    rm -rf "$dir"
    exit 1
  fi
  # Run again after a later step failed: that release's binary is here.
  if [[ -x "$PREFIX/$NAME" && "$(sha256sum "$PREFIX/$NAME" | awk '{ print $1 }')" == "$expected" ]]; then
    echo "already installed, and it matches SHA256SUMS: not downloaded again ($("$PREFIX/$NAME" --version 2>/dev/null || echo "$asset"))"
    rm -rf "$dir"
    return
  fi
  echo "downloading ${shown}"
  began=$SECONDS
  code=0
  fetch "$url" "$tmp" || code=$?
  if [[ "$code" -ne 0 ]]; then
    echo "the download failed (curl exit ${code}) after $((SECONDS - began)) s. On a slow link, download the file apart and install it with SHUTUP_AND_RUN_BIN (docs/SERVER.md, \"A slow link\")." >&2
    rm -rf "$dir"
    exit 1
  fi
  echo "downloaded $(($(stat -c %s "$tmp") / 1024 / 1024)) MiB in $((SECONDS - began)) s; checking it against SHA256SUMS"
  actual=$(sha256sum "$tmp" | awk '{ print $1 }')
  if [[ "$expected" != "$actual" ]]; then
    echo "checksum mismatch for ${asset}" >&2
    rm -rf "$dir"
    exit 1
  fi
  install -m 0755 "$tmp" "$PREFIX/$NAME"
  rm -rf "$dir"
  echo "checksum ok; installed $("$PREFIX/$NAME" --version 2>/dev/null || echo "$asset")"
}
# `shur`: a link to the binary, made where the name is free or already this
# link. A file of that name, another link, or a `shur` earlier or later on
# the PATH is someone else's: left alone, and said once.
link_alias() {
  local link="$PREFIX/$ALIAS" other
  if [[ -e "$link" || -L "$link" ]]; then
    if [[ "$(readlink "$link" 2>/dev/null || true)" != "$PREFIX/$NAME" ]]; then
      echo "${link} is something else: the short name ${ALIAS} was not made; ${NAME} works as always"
    fi
    return 0
  fi
  other=$(type -P "$ALIAS" 2>/dev/null || true)
  if [[ -n "$other" ]]; then
    echo "${other} is another ${ALIAS}: the short name was not made; ${NAME} works as always"
    return 0
  fi
  ln -s "$PREFIX/$NAME" "$link" && echo "short name: ${ALIAS} (${link} -> ${PREFIX}/${NAME})"
}
# An update of the service keeps the binary and the unit it replaces, to
# put them back if the new one does not answer (below).
previous=
if [[ -z "$internet_only" && -z "$relay_server" && -f "$UNIT" && -x "$PREFIX/$NAME" ]]; then
  previous="$LIB/previous"
  mkdir -p "$previous"
  chmod 700 "$LIB" "$previous"
  cp -p "$PREFIX/$NAME" "$previous/$NAME"
  cp -p "$UNIT" "$previous/unit"
fi
replaced=
rolled_back=
rollback() {
  rolled_back=1
  install -m 0755 "$previous/$NAME" "$PREFIX/$NAME"
  cp -p "$previous/unit" "$UNIT"
  systemctl daemon-reload
  systemctl reset-failed "$NAME" >/dev/null 2>&1 || true
  systemctl restart "$NAME" || true
  if [[ -f "$RELAY_UNIT" ]]; then systemctl restart "$NAME-relay" || true; fi
  if [[ -f "$INTERNET_UNIT" ]]; then systemctl restart "$NAME-internet" || true; fi
  echo "rolled back: the previous binary and unit run again. The config files were not changed by the rollback." >&2
}
# Any later step that fails puts them back too.
on_exit() {
  local code=$?
  if [[ "$code" -ne 0 && -n "$replaced" && -n "$previous" && -z "$rolled_back" ]]; then
    echo "update failed (exit ${code})" >&2
    rollback
  fi
  exit "$code"
}
trap on_exit EXIT
install_bin
replaced=1
link_alias || true
# The relay runs this same binary: an update starts it again on the new one.
if [[ -f "$RELAY_UNIT" && -z "$relay_server" ]]; then
  systemctl restart "$NAME-relay" || true
fi
# So does internet sharing (0.2.62; before, it ran the old one until a reboot).
if [[ -f "$INTERNET_UNIT" && -z "$lend" ]]; then
  systemctl restart "$NAME-internet" || true
fi
if [[ -n "$upgrade" && ! -f "$UNIT" ]]; then
  for unit in "$NAME-relay" "$NAME-internet"; do
    if [[ -f "/etc/systemd/system/${unit}.service" ]]; then
      echo "${unit}: $(systemctl is-active "$unit" 2>/dev/null || true)"
    fi
  done
  echo "upgraded: $("$PREFIX/$NAME" --version 2>/dev/null || echo "$NAME")"
  exit 0
fi

# The operator's relay: a token, a unit, and what to tell the clients.
if [[ -n "$relay_server" ]]; then
  mkdir -p "$ETC"
  chmod 700 "$ETC"
  # The PCs' token, and the operator's (the monitor's), which differ.
  for file in relay_token relay_admin_token; do
    if [[ ! -s "$ETC/$file" ]]; then
      umask 077
      head -c 24 /dev/urandom | base64 | tr -d '/+=\n' >"$ETC/$file"
      chmod 600 "$ETC/$file"
    fi
  done
  # The proxy on Docker's bridge: the worker's containers reach it, the
  # internet does not. Without Docker yet, on loopback: run this again
  # after installing the worker.
  bridge=$(ip -4 -o addr show docker0 2>/dev/null | awk '{ split($4, a, "/"); print a[1]; exit }' || true)
  if [[ -z "$bridge" ]] && command -v docker >/dev/null 2>&1; then
    bridge=$(docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}' 2>/dev/null || true)
  fi
  proxy="${SHUTUP_AND_RUN_RELAY_PROXY:-${bridge:-127.0.0.1}:8080}"
  agents="${SHUTUP_AND_RUN_RELAY_AGENTS:-0.0.0.0:7000}"
  run=("$PREFIX/$NAME" relay --agents "$agents" --proxy "$proxy" --token-file "$ETC/relay_token"
    --admin-token-file "$ETC/relay_admin_token")
  cert="${SHUTUP_AND_RUN_RELAY_TLS_CERT:-}"
  key="${SHUTUP_AND_RUN_RELAY_TLS_KEY:-}"
  if [[ -n "$cert" && -n "$key" ]]; then
    run+=(--tls-cert "$cert" --tls-key "$key")
    scheme=sars
  else
    run+=(--plain)
    scheme=sar
  fi
  if [[ -d /run/systemd/system ]]; then
    cat >"$RELAY_UNIT" <<UNIT_END
[Unit]
Description=shutup-and-run relay: PCs lend their internet connection
After=network-online.target docker.service
Wants=network-online.target

[Service]
ExecStart=${run[*]}
Restart=always
RestartSec=5
# Two files per stream.
LimitNOFILE=65536
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
UNIT_END
    systemctl daemon-reload
    systemctl enable "$NAME-relay" >/dev/null
    systemctl restart "$NAME-relay"
  else
    echo "no systemd here: keep this running: ${run[*]}"
  fi
  if [[ "${SHUTUP_AND_RUN_NO_UFW:-}" != 1 ]] && command -v ufw >/dev/null 2>&1; then
    if ufw status | grep -q 'Status: active'; then
      ufw allow "${agents##*:}/tcp" || true
    fi
  fi
  public=$(curl -fsS --max-time 5 https://api.ipify.org 2>/dev/null || echo SERVER_ADDRESS)
  if [[ "${SHUTUP_AND_RUN_SHOW_TOKEN:-}" == 1 ]]; then
    token_text=$(cat "$ETC/relay_token")
  else
    token_text=TOKEN
  fi
  echo
  echo "shutup-and-run relay"
  echo "  PCs dial in:   ${public}:${agents##*:}   (open this port in the provider's firewall too)"
  echo "  proxy:         ${proxy}   (for the worker's containers; never publish it)"
  echo "  token files:   $ETC/relay_token (PCs), $ETC/relay_admin_token (your monitor)"
  if [[ "$scheme" == sar ]]; then
    echo "  PLAIN, no TLS: passwords cross in the clear. For TLS run this again with"
    echo "  SHUTUP_AND_RUN_RELAY_TLS_CERT and SHUTUP_AND_RUN_RELAY_TLS_KEY (docs/INTERNET.md, TLS)."
  fi
  echo "  logs:          journalctl -u $NAME-relay -f"
  echo
  # With TLS the invitation names the certificate's host, not the address.
  host="$public"
  if [[ "$scheme" == sars ]]; then
    host="RELAY_NAME"
  fi
  echo "On a client's Windows PC (PowerShell, no administrator; made-up login):"
  echo "  \$env:SHUTUP_AND_RUN_JOIN = \"${scheme}://pc-client-01:a-password-of-16-or-more@${host}:${agents##*:}?token=${token_text}\""
  echo "  irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex"
  if [[ "$scheme" == sars ]]; then
    echo "RELAY_NAME is the name on the certificate (relay.example.com)."
  fi
  if [[ "$token_text" == TOKEN ]]; then
    echo "TOKEN is in $ETC/relay_token (sudo cat it, or run this again with SHUTUP_AND_RUN_SHOW_TOKEN=1)."
  fi
  echo
  echo "Simpler: the monitor on your PC (shutup-and-run monitor on), Relays: it lists the"
  echo "PCs, makes one install line per new PC and the env for your containers."
  echo
  echo "In a task:   HTTPS_PROXY=http://pc-client-01:PASSWORD@${proxy}"
  echo "Is it there: curl http://pc-client-01:PASSWORD@${proxy}/status"
  if [[ "$proxy" == 127.0.0.1:* ]]; then
    echo
    echo "No Docker here yet, so the proxy is on loopback: install the worker (the plain"
    echo "install line), then run this one again to move it to Docker's bridge."
  fi
  exit 0
fi

# Internet sharing: `internet on` waits up to 60 s for the relay. Not
# connected yet is not a failed install: it says why and keeps trying.
if [[ -n "$lend" ]]; then
  if [[ "$lend" == join ]]; then
    on=(internet on --join "$SHUTUP_AND_RUN_JOIN" --wait 60)
  elif [[ "$lend" == relay ]]; then
    on=(internet on --relay "$SHUTUP_AND_RUN_RELAY" --wait 60)
    if [[ "${SHUTUP_AND_RUN_RELAY_TLS:-}" == 1 ]]; then on+=(--tls); fi
    if [[ -n "${SHUTUP_AND_RUN_RELAY_PIN:-}" ]]; then on+=(--pin "$SHUTUP_AND_RUN_RELAY_PIN"); fi
  else
    on=(internet on --discover "$SHUTUP_AND_RUN_POLL_URL" --wait 60)
  fi
  if [[ "$lend" != join && -n "${SHUTUP_AND_RUN_RELAY_TOKEN:-}" ]]; then
    on+=(--token "$SHUTUP_AND_RUN_RELAY_TOKEN")
  fi
  if [[ "$lend" != join && -n "${SHUTUP_AND_RUN_INTERNET_LOGIN:-}" ]]; then
    on+=(--login "$SHUTUP_AND_RUN_INTERNET_LOGIN")
  fi
  set +e
  "$PREFIX/$NAME" "${on[@]}"
  code=$?
  set -e
  if [[ "$code" == 2 ]]; then
    exit 2
  fi
  if [[ -n "$internet_only" ]]; then
    exit 0
  fi
fi

step "Writing the config"
cpus=$(nproc)
mem_kb=$(awk '/MemTotal:/ {print $2}' /proc/meminfo)
mem_gb=$((mem_kb / 1024 / 1024))
by_cpu=$cpus
if [[ "$cpus" -gt 1 ]]; then
  by_cpu=$((cpus - 1))
fi
by_mem=$((mem_gb / 2))
if [[ "$by_mem" -lt 1 ]]; then
  by_mem=1
fi
slots=$by_cpu
if [[ "$by_mem" -lt "$slots" ]]; then
  slots=$by_mem
fi
if [[ "$slots" -lt 1 ]]; then
  slots=1
fi
if [[ "$slots" -gt 16 ]]; then
  slots=16
fi
if [[ -n "$server" ]]; then
  # 1 CPU and 1.5 GiB per job: the memory less what the server keeps for
  # itself (a sixteenth, 2 to 8 GiB), and the CPUs half again, since a
  # browser job waits on pages most of the time. 128 GiB, 48 CPUs: 72.
  reserve=$((mem_gb / 16))
  if [[ "$reserve" -lt 2 ]]; then reserve=2; fi
  if [[ "$reserve" -gt 8 ]]; then reserve=8; fi
  by_mem=$(((mem_gb - reserve) * 2 / 3))
  by_cpu=$((cpus * 3 / 2))
  slots=$by_mem
  if [[ "$by_cpu" -lt "$slots" ]]; then slots=$by_cpu; fi
  if [[ "$slots" -lt 1 ]]; then slots=1; fi
  if [[ "$slots" -gt 256 ]]; then slots=256; fi
fi
if [[ -n "${SHUTUP_AND_RUN_MAX_SLOTS:-}" ]]; then
  slots=$SHUTUP_AND_RUN_MAX_SLOTS
fi
if [[ -n "$server" ]]; then
  echo "server profile: max_slots=${slots} (${cpus} CPUs, ${mem_gb} GiB RAM; 1 CPU and 1.5 GiB per job)"
else
  echo "suggested max_slots=${slots} (${cpus} CPUs, ${mem_gb} GiB RAM; about 1 CPU and 2 GiB per slot)"
fi
# The count is of the whole machine: what else runs on it is not taken out.
others=$(($(docker ps -q 2>/dev/null | wc -l) - $(docker ps -q --filter label=shutup-and-run=1 2>/dev/null | wc -l) - $(docker ps -q --filter label=shutup-and-run-app 2>/dev/null | wc -l)))
if [[ "$others" -gt 0 ]]; then
  echo "note: ${others} other containers run here, and max_slots counts the whole machine. Leave them room: SHUTUP_AND_RUN_MAX_SLOTS, or later \`config set max_slots N --apply\` and \`config set min_free_memory 4g --apply\` (docs/SERVER.md, \"On a machine with other services\")."
fi

mkdir -p "$ETC" "$LIB"
chmod 700 "$ETC" "$LIB"

# The file the service reads: a server's config.json; a worker's config.toml,
# or the config.json its unit already names (kept as it is).
config="$ETC/config.toml"
if [[ -n "$server" ]]; then
  config="$ETC/config.json"
elif [[ "$unit_config" == *.json ]]; then
  config="$unit_config"
fi

if [[ "$config" == *.toml ]] && { [[ ! -f "$ETC/env" ]] || ! grep -q '^SHUTUP_AND_RUN_TOKEN=.\+' "$ETC/env"; }; then
  umask 077
  printf 'SHUTUP_AND_RUN_TOKEN=%s\n' "$(openssl rand -hex 32)" >"$ETC/env"
  chmod 600 "$ETC/env"
fi

ip=$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for (i = 1; i <= NF; i++) if ($i == "src") { print $(i + 1); exit }}' || true)
if [[ -z "${ip}" ]]; then
  ip=127.0.0.1
fi

if [[ ! -f "$ETC/cert.pem" || ! -f "$ETC/key.pem" ]]; then
  cat >"$ETC/openssl.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = v3
prompt = no
[dn]
CN = shutup-and-run
[v3]
subjectAltName = DNS:localhost,IP:127.0.0.1,IP:${ip}
basicConstraints = CA:FALSE
keyUsage = digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth
EOF
  openssl req -x509 -newkey rsa:2048 \
    -keyout "$ETC/key.pem" -out "$ETC/cert.pem" \
    -days 825 -nodes -config "$ETC/openssl.cnf" >/dev/null 2>&1
  chmod 600 "$ETC/key.pem"
  chmod 644 "$ETC/cert.pem"
fi
fingerprint=$(openssl x509 -in "$ETC/cert.pem" -noout -fingerprint -sha256 | sed 's/^[^=]*=//')

# The service does not see this variable. It only fills the first config.
if [[ -z "${SHUTUP_AND_RUN_ALLOWLIST:-}" ]]; then
  placeholder=1
fi
# The allowlist as array lines, joined here with no comma after the last:
# the same text is valid JSON and TOML. Nothing is trimmed inside the
# heredocs below, since bash before 5.2 leaves a $'\n' in a heredoc's
# ${var%pattern} as it is (0.2.54 wrote a trailing comma there).
allowlist_lines() {
  local image images sep='' lines=''
  IFS=',' read -ra images <<<"$1"
  for image in "${images[@]}"; do
    image="${image//[[:space:]]/}"
    [[ -z "$image" ]] && continue
    if [[ ! "$image" =~ ^[a-z0-9._:/@-]+$ ]]; then
      echo "SHUTUP_AND_RUN_ALLOWLIST: invalid image name: ${image}" >&2
      return 1
    fi
    lines+="${sep}    \"${image}\""
    sep=$',\n'
  done
  if [[ -z "$lines" ]]; then
    echo "SHUTUP_AND_RUN_ALLOWLIST names no image" >&2
    return 1
  fi
  printf '%s\n' "$lines"
}
allow=$(allowlist_lines "${SHUTUP_AND_RUN_ALLOWLIST:-ghcr.io/owner/selenium-worker}") || exit 1
# Reached through the relay: nothing listens on the network.
if [[ -n "$reach" ]]; then
  bind="${SHUTUP_AND_RUN_BIND:-127.0.0.1}"
else
  bind="${SHUTUP_AND_RUN_BIND:-0.0.0.0}"
fi
if [[ ! "$bind" =~ ^[0-9.]+$ ]]; then
  echo "SHUTUP_AND_RUN_BIND must be an IPv4 address, like 0.0.0.0 or 127.0.0.1" >&2
  exit 2
fi
if [[ -n "$server" && -f "$ETC/config.toml" && ! -f "$ETC/config.json" ]]; then
  echo "this machine has $ETC/config.toml; the server profile is config.json." >&2
  echo "Move config.toml away (keep its token and allowlist), then run this again." >&2
  exit 1
elif [[ -n "$server" && ! -f "$ETC/config.json" ]]; then
  # config.json: the file `shutup-and-run config` and the local page edit,
  # every key in it, mode 600. The token and the page's admin password are
  # made here and stay in it.
  # Written beside it and checked by the binary first: config.json only
  # appears once it is valid, so a run that stops here leaves nothing.
  umask 077
  cat >"$ETC/config.new.json" <<JSON_END
{
  "listen": "${bind}:${PORT}",
  "token": "${api_token:-$(openssl rand -hex 32)}",
  "max_slots": ${slots},
  "allowlist": [
${allow}
  ],
  "resource_profile": "server",
  "tls_cert": "${ETC}/cert.pem",
  "tls_key": "${ETC}/key.pem",
  "history_path": "${LIB}/jobs.sqlite",
  "status_page": true,
  "admin_password": "$(openssl rand -hex 16)"
}
JSON_END
  chmod 600 "$ETC/config.new.json"
  if ! said=$(SHUTUP_AND_RUN_CONFIG="$ETC/config.new.json" "$PREFIX/$NAME" config validate 2>&1 >/dev/null); then
    rm -f "$ETC/config.new.json"
    echo "the config.json this install made is not valid, so nothing was written:" >&2
    printf '%s\n' "$said" | grep -v '^hint:' >&2 || true
    echo "Report it with that line, this binary's version ($("$PREFIX/$NAME" --version 2>/dev/null)) and bash ${BASH_VERSION}; none of them is a secret." >&2
    exit 1
  fi
  mv "$ETC/config.new.json" "$ETC/config.json"
  echo "wrote $ETC/config.json (validated)"
elif [[ -n "$server" ]]; then
  echo "kept existing $ETC/config.json"
  if [[ -n "$api_token" ]]; then
    "$PREFIX/$NAME" config set token "$api_token" >/dev/null
  fi
elif [[ "$config" != *.toml ]]; then
  echo "kept existing $config"
elif [[ ! -f "$ETC/config.toml" ]]; then
  umask 077
  cat >"$ETC/config.toml" <<EOF
listen = "0.0.0.0:${PORT}"
max_slots = ${slots}
allowlist = [
${allow}
]
tls_cert = "${ETC}/cert.pem"
tls_key = "${ETC}/key.pem"
history_path = "${LIB}/jobs.sqlite"
EOF
  chmod 600 "$ETC/config.toml"
else
  echo "kept existing $ETC/config.toml"
fi
# Another config beside it is left where it is, and named.
for other in "$ETC/config.json" "$ETC/config.toml"; do
  if [[ "$other" != "$config" && -f "$other" ]]; then
    echo "note: ${other} is here too, and the service does not read it: it reads ${config}. Nothing was removed (doctor: CONFIG_FILES_BOTH)." >&2
  fi
done
if [[ "$config" == *.json ]] && grep -q '^SHUTUP_AND_RUN_TOKEN=' "$ETC/env" 2>/dev/null; then
  echo "note: ${ETC}/env holds a worker's token, which ${config} does not use: the token is the one in ${config}." >&2
fi

# Its line from the monitor, checked by the binary (`config set` refuses a
# line it cannot read, and prints no secret).
if [[ -n "$reach" ]]; then
  "$PREFIX/$NAME" config set reach "$reach" >/dev/null
fi

step "Starting the service"
# A server comes back whatever stopped it, and its journal is capped. The
# cap is the whole machine's journal, so it is not written over a limit the
# machine already sets, nor with SHUTUP_AND_RUN_NO_JOURNALD=1; journald is
# restarted only when the file changed.
restart="on-failure"
if [[ -n "$server" ]]; then
  restart=always
  journal_own=$(grep -lsE '^[[:space:]]*(SystemMaxUse|MaxRetentionSec)=' \
    /etc/systemd/journald.conf /etc/systemd/journald.conf.d/*.conf | grep -vxF "$JOURNALD" | head -n 1 || true)
  journal_cap=$'[Journal]\nSystemMaxUse=1G\nMaxRetentionSec=1month'
  if [[ "${SHUTUP_AND_RUN_NO_JOURNALD:-}" == 1 ]]; then
    echo "journald: not changed (SHUTUP_AND_RUN_NO_JOURNALD=1)"
  elif [[ -n "$journal_own" ]]; then
    echo "journald: not changed, this machine sets its own limit in ${journal_own}"
  elif [[ "$(cat "$JOURNALD" 2>/dev/null)" != "$journal_cap" ]]; then
    mkdir -p "$(dirname "$JOURNALD")"
    printf '%s\n' "$journal_cap" >"$JOURNALD"
    systemctl restart systemd-journald || true
    echo "journald: the machine's journal capped at 1 GiB and a month (${JOURNALD})"
  else
    echo "journald: capped at 1 GiB and a month, as before (${JOURNALD})"
  fi
fi

cat >"$UNIT" <<EOF
[Unit]
Description=shutup-and-run — on-demand container slots
After=docker.service
Requires=docker.service
# However often it falls, it is started again.
StartLimitIntervalSec=0

[Service]
Type=simple
ExecStart=${PREFIX}/${NAME}
Environment=SHUTUP_AND_RUN_CONFIG=${config}
Environment=HOME=/root
EnvironmentFile=-${ETC}/env
Restart=${restart}
RestartSec=2
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable "$NAME" >/dev/null
# An install is a restart asked for: systemd's limit of starts in a row
# (several runs of this line in a minute) does not refuse it.
systemctl reset-failed "$NAME" >/dev/null 2>&1 || true
systemctl restart "$NAME"

if [[ -n "$reach" && "$bind" == 127.* ]]; then
  : # Reached through the relay: no port to open.
elif [[ "${SHUTUP_AND_RUN_NO_UFW:-}" != 1 ]] && command -v ufw >/dev/null 2>&1; then
  if ufw status | grep -q 'Status: active'; then
    if [[ -n "${SHUTUP_AND_RUN_ALLOW_FROM:-}" ]]; then
      # Only the orchestrator's addresses reach the API.
      IFS=',' read -ra sources <<<"$SHUTUP_AND_RUN_ALLOW_FROM"
      for source in "${sources[@]}"; do
        ufw allow from "${source//[[:space:]]/}" to any port "$PORT" proto tcp || true
      done
    else
      ufw allow "${PORT}/tcp" || true
    fi
  fi
fi

step "Checking the service"
# After the restart: running, on the file meant, and answering /health with
# the token of that file. A 401 is a failed update, never an ok one.
if [[ "$config" == *.json ]]; then
  token=$(sed -n 's/^ *"token": *"\([^"]*\)".*/\1/p' "$config" | head -n 1)
else
  token=$(sed -n 's/^SHUTUP_AND_RUN_TOKEN=//p' "$ETC/env" | head -n 1)
fi
# The address the config listens on; on every address, loopback.
listen=$(sed -n 's/^ *"\{0,1\}listen"\{0,1\} *[:=] *"\([^"]*\)".*/\1/p' "$config" | head -n 1)
check_port=${listen##*:}
check_host=${listen%:*}
if [[ ! "$check_port" =~ ^[0-9]+$ ]]; then check_port=$PORT; fi
if [[ -z "$check_host" || "$check_host" == 0.0.0.0 || "$check_host" == "[::]" || "$check_host" == "$listen" ]]; then check_host=127.0.0.1; fi
# Plain HTTP only where the operator took TLS out (behind a proxy of theirs).
scheme=https
if ! grep -q '^ *"\{0,1\}tls_cert' "$config" && { [[ "$config" == *.json ]] || ! grep -q '^SHUTUP_AND_RUN_TLS_CERT=.' "$ETC/env" 2>/dev/null; }; then
  scheme=http
fi
health=000
for _ in $(seq 1 50); do
  set +e
  health=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 5 --cacert "$ETC/cert.pem" \
    -H "Authorization: Bearer ${token}" "${scheme}://${check_host}:${check_port}/health" 2>/dev/null)
  curl_code=$?
  set -e
  # A certificate the operator replaced with one not for this address:
  # the token is not sent unchecked, so the answer is unknown, not bad.
  if [[ "$curl_code" == 60 || "$curl_code" == 51 ]]; then health=tls; break; fi
  if [[ "$health" == 200 || "$health" == 401 || "$health" == 403 ]]; then break; fi
  sleep 0.2
done
problem=
if ! systemctl is-active --quiet "$NAME"; then
  problem="the service is not running (journalctl -u ${NAME} -n 40)"
elif ! systemctl show -p Environment "$NAME" | grep -q "SHUTUP_AND_RUN_CONFIG=${config}\( \|\$\)"; then
  problem="the service does not run on ${config} (systemctl cat ${NAME})"
elif [[ "$health" == 401 || "$health" == 403 ]]; then
  problem="/health answered ${health} to the token in ${config##*/}: the service is not reading that file"
elif [[ "$health" != 200 && "$health" != tls ]]; then
  problem="/health is not answering on ${check_host}:${check_port} (journalctl -u ${NAME} -n 40)"
fi
if [[ -n "$problem" && -n "$previous" ]]; then
  echo "update failed: ${problem}" >&2
  rollback
  exit 1
fi
# Answering here is not reached through the relay: that is the doctor's
# relay check, read from what the running service says (20 seconds at most).
relay_state=
if [[ -z "$problem" && "$config" == *.json ]] && grep -q '^ *"reach": *"' "$config"; then
  echo "waiting for the relay's answer"
  deadline=$((SECONDS + 20))
  while :; do
    relay_state=$(SHUTUP_AND_RUN_CONFIG="$config" timeout 20 "$PREFIX/$NAME" doctor --json 2>/dev/null |
      grep -oE '"(RELAY_OK|REACH_REFUSED|REACH_NOT_CONNECTED)"' | head -n 1 | tr -d '"' || true)
    if [[ "$relay_state" == RELAY_OK || "$relay_state" == REACH_REFUSED || "$SECONDS" -ge "$deadline" ]]; then break; fi
    sleep 2
  done
fi

echo
echo "shutup-and-run"
if [[ -n "$reach" ]]; then
  # sars://ID:PASSWORD@HOST:PORT?... -> https://HOST:PORT/s/ID
  reach_id=${reach#*://}
  reach_id=${reach_id%%:*}
  reach_host=${reach#*@}
  reach_host=${reach_host%%[?]*}
  reach_scheme=https
  [[ "$reach" == sar://* ]] && reach_scheme=http
  echo "  url:           ${reach_scheme}://${reach_host}/s/${reach_id}  (through the relay)"
  echo "  local:         https://127.0.0.1:${PORT}"
else
  echo "  url:           https://${ip}:${PORT}"
fi
if [[ "$config" == *.json ]]; then
  echo "  token:         sudo ${NAME} config get token --reveal"
else
  echo "  token file:    ${ETC}/env"
fi
echo "  certificate:   ${ETC}/cert.pem"
echo "  fingerprint:   ${fingerprint}"
echo "  config:        ${config}"
if [[ "$config" == *.json ]]; then
  echo "  allowlist:     $(SHUTUP_AND_RUN_CONFIG="$config" "$PREFIX/$NAME" config get allowlist 2>/dev/null | tr '\n' ' ')"
else
  echo "  allowlist:     $(tr -d '\n"' <"$ETC/config.toml" | sed -n 's/.*allowlist = \[ *\([^]]*[^], ]\)[, ]*\].*/\1/p' | tr -s ' ')"
fi
if [[ -n "$problem" ]]; then
  echo "  health:        ${problem}"
  exit 1
elif [[ "$health" == tls ]]; then
  echo "  health:        not checked: ${ETC}/cert.pem is not the certificate it serves on ${check_host}"
else
  echo "  health:        ok"
fi
case "$relay_state" in
  RELAY_OK) echo "  relay:         connected: the monitor reaches it through the relay" ;;
  REACH_REFUSED) echo "  relay:         refused this server (REACH_REFUSED): sudo ${NAME} doctor says why" ;;
  REACH_NOT_CONNECTED) echo "  relay:         not connected yet; it keeps dialing (REACH_NOT_CONNECTED): sudo ${NAME} doctor" ;;
  *) [[ -z "$reach" ]] || echo "  relay:         no word yet from the service: sudo ${NAME} doctor" ;;
esac
if [[ "${placeholder:-}" == 1 ]]; then
  echo
  echo "WARNING: SHUTUP_AND_RUN_ALLOWLIST was not set. The allowlist is the placeholder"
  echo "  ghcr.io/owner/selenium-worker, which is not yours. No job of yours will start."
  if [[ -n "$server" ]]; then
    echo "  sudo ${NAME} config set allowlist ghcr.io/you/worker --apply"
  else
    echo "  Edit ${ETC}/config.toml, then: sudo systemctl restart ${NAME}"
  fi
fi
if [[ "${SHUTUP_AND_RUN_SHOW_TOKEN:-}" == 1 ]]; then
  echo "  token:         ${token}"
fi
if [[ -n "$server" ]]; then
  echo
  echo "Status page (slots, running jobs), from your computer:"
  echo "  ssh -N -L 8787:127.0.0.1:${PORT} root@${ip}   then open https://127.0.0.1:8787/"
  echo "  admin login: admin / sudo ${NAME} config get admin_password --reveal"
  echo "Check it:      sudo ${NAME} doctor --json"
  echo "Jobs run only prepared images (pull_policy never). Prepare one, once a day:"
  echo "  curl -s --cacert ${ETC}/cert.pem -H \"Authorization: Bearer \$TOKEN\" -d '{\"image\":\"IMAGE\"}' https://127.0.0.1:${PORT}/v1/images/pull"
fi
echo
echo "Pin the fingerprint, or trust ${ETC}/cert.pem."
echo "Kestra: options.ssl.insecureTrustAllCertificates: true"
echo "n8n: allowUnauthorizedCerts: true on the HTTP Request node"
