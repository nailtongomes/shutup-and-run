# Internet sharing: lend only the PC's connection

[All docs](README.md) · [Everyday commands](COMMANDS.md)

**Contents:** [The choice](#the-choice) · [The operator: the relay](#the-operator-the-relay) · [TLS and certificates](#tls-and-certificates) · [The client's PC](#the-clients-pc) · [Android: a phone in Termux](#android-a-phone-in-termux) · [What it respects](#what-it-respects) · [Bytes](#bytes) · [Reconnection and what keeps it working](#reconnection-and-what-keeps-it-working) · [How many at once](#how-many-at-once) · [A task that goes out through a client's connection](#a-task-that-goes-out-through-a-clients-connection) · [Examples: curl, requests, Selenium, Playwright, Puppeteer, Node, n8n](#examples-curl-requests-selenium-playwright-puppeteer-node-n8n) · [A test from another network](#a-test-from-another-network) · [Risks and what is left out](#risks-and-what-is-left-out) · [Next, for security](#next-for-security)

A PC that cannot run containers (no WSL, too little memory, a weak machine) can still lend its **internet connection**. The operator's containers run in a datacenter; their requests and their Chrome leave through the client's home connection, so a court's or a site's system sees the client's residential IP, not the datacenter's.

```
container (datacenter) --HTTPS proxy--> relay (operator's server) <--TLS, opened by the PC-- PC (client's home) --> site
```

The PC dials out to a relay the operator runs and keeps 16 idle connections open to it (Chrome opens 10 to 30 for one page). Nothing is opened on the PC or its router, so it works behind NAT and CGNAT. When a container asks the relay's proxy for `host:port`, the relay sends that line down one idle connection; the PC resolves the name with its own DNS, dials the site and copies the bytes both ways. No Docker and no WSL: the `.exe` alone does it, and the same binary does it on Linux.

Alpha. Read [Risks](#risks-and-what-is-left-out) before turning it on for a client.

## The choice

| Option | Why not, or why |
| --- | --- |
| Windows' own OpenSSH, `ssh -R 1080` (a SOCKS proxy on the server) | No code, encrypted. But `ssh.exe` is an optional feature that may be missing, needs a key per PC and an `sshd` with `GatewayPorts` on the server, gives a SOCKS proxy Chrome cannot log in to, and counts no bytes. Supervising and restarting it after sleep is code anyway. |
| chisel, frp, gost, rathole | Ready and fast, but a second program on the client's PC, its own update path, and Defender flags several of them as HackTool. A client finding a "hack tool" alert is worse than any saving. |
| WebSocket or TCP with multiplexing (yamux, HTTP/2) | Fewer connections, but a framing layer, flow control and a new crate on both sides. |
| **A reverse connection pool in the binary (chosen)** | One TCP connection per stream, no multiplexing: an idle connection waits for one `C host:port` line, then becomes the stream, and `tokio::io::copy_bidirectional` does the rest. About 1,600 lines of Rust on both sides (the CLI and the page included, the tests apart), no new crate, nothing more to install, bytes counted where they cross, and reconnection is the same loop as the first connection. The relay is the same binary: `shutup-and-run relay`. |

The relay speaks HTTP proxy (`CONNECT` for HTTPS, `http://` URLs for plain HTTP), inside TLS since 0.2.46 (an HTTPS proxy, `https://ID:SECRET@relay.example.com:8080`), which `requests`, `httpx`, `curl` and Chrome all use. The PC is chosen by the proxy login: user = the PC's id, password = its secret. Chrome takes no proxy login on its command line, so the relay can also open a port with no login that always goes out through one PC (`--open PORT=ID:SECRET`).

## The operator: the relay

A step-by-step guide in Portuguese, with the topology, the server's size and a two-minute test: [SERVIDOR.pt-BR.md](SERVIDOR.pt-BR.md).

On an Ubuntu server the PCs can reach on one TCP port, in one line, no Docker needed:

```bash
curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh | sudo SHUTUP_AND_RUN_RELAY_SERVER=1 bash
```

It makes the token (`/etc/shutup-and-run/relay_token`), the systemd unit `shutup-and-run-relay` with PCs on `0.0.0.0:7000` and the proxy on Docker's bridge address (`172.17.0.1:8080`, loopback until Docker is there; `SHUTUP_AND_RUN_RELAY_PROXY` for a VPN address), and prints what to give the clients. Install the worker first if its jobs run on the same server. The plain install line restarts the relay on the new binary; `--uninstall` removes it.

Or with Docker Compose, the release's image (about 20 MB, `ghcr.io/nailtongomes/shutup-and-run-relay`, pushed as each version and `latest`, amd64 and arm64), **with TLS and a Let's Encrypt certificate it issues and renews by itself** ([TLS and certificates](#tls-and-certificates), below, step by step):

```bash
cd examples/relay
cp .env.example .env && chmod 600 .env   # your DNS name, two tokens, a Cloudflare DNS token
docker compose up -d                     # certbot issues, then the relay starts
docker compose logs -f relay             # "TLS, certificate sha256 ...", "PC <id> connected from <ip>", a line per stream
```

The compose file names this release's image (an update is changing that version and `docker compose up -d`), runs Docker's init so a stop takes a moment instead of 10 s, and gives the relay 512 MB, 65536 open files (two per stream; a container's default of 1024 stops at about 450 streams) and a log kept to 30 MB. Give the PCs a **DNS name** for the relay (`relay.example.com:7000`), not its address: the certificate names it, and moving the relay to another machine is then this folder, its `.env` and the name, and no PC is invited again. The relay raises its own limit of open files to what the system allows when it starts (0.2.42) and says so in its log when that is under 16384; the systemd unit of `install.sh` asks for 65536. Without TLS, on a private network or for a test: `compose.dev.yml` (`--plain`, said in the relay's first line).

- **Two tokens** (0.2.46): the PCs' token (`RELAY_TOKEN`, `SHUTUP_AND_RUN_RELAY_TOKEN` or `--token-file`) keeps unknown PCs out and goes in the private invitations (`sars://ID:PASSWORD@relay.example.com:7000?token=TOKEN`, or your poll URL hands it out with `internet on --discover`, [contract](INTEGRATION-CONTRACT.md#internet-discovery)); the operator's token (`RELAY_ADMIN_TOKEN`, `SHUTUP_AND_RUN_RELAY_ADMIN_TOKEN` or `--admin-token-file`) alone opens `/pcs` and below: the list, a PC's password, suspensions. A PC never holds it. With TLS both are required and must differ; without TLS the operator's is optional, and the PCs' token opens `/pcs` as before.

- `7000` is published: the PCs dial in there, over TLS, with the token. Open it in the server's firewall.
- `8080` is the HTTPS proxy. The compose file publishes it for any address (`RELAY_PROXY_FROM=any`): a container anywhere uses `https://ID:SECRET@relay.example.com:8080`. A container on the relay's own server uses the same name, so the certificate matches, without leaving the machine: `extra_hosts: ["relay.example.com:host-gateway"]` in its compose file. `install.sh` without a certificate keeps the proxy on Docker's bridge address, `172.17.0.1:8080`, plain, which the jobs of a worker on the same server reach and the internet does not.
- **Who the proxy answers** (0.2.44): private addresses (loopback, 10/8, 172.16/12, 192.168/16, 100.64/10 as Tailscale uses, fc00::/7: this server's containers, Docker's networks, a VPN), and those of `--proxy-from` (`SHUTUP_AND_RUN_RELAY_PROXY_FROM`, `RELAY_PROXY_FROM` in the compose's `.env`): `any`, every address, which is the compose file's default, so a container anywhere (another server, AWS Fargate, any serverless) uses `https://ID:SECRET@relay.example.com:8080` with no VPN; or a list, `198.51.100.20,198.51.100.32/28`. Every other address gets `403` before any login is read, counted once a minute in the log (`relay: proxy refused 12 connection(s) from public addresses not in --proxy-from, the last from 192.0.2.9`); the first line says which (`proxy on 0.0.0.0:8080 (any address, with a PC's password)`). Until 0.2.43 the proxy answered any address that reached it, and the docs kept it off the internet. A port of `--open` (no login) answers private addresses only, whatever the list. Docker keeps a published port's source address, which is what the relay reads; behind something that does not (a provider's proxy, Docker's userland proxy for IPv6), every connection seems to come from inside, so with a list check that an outside address gets `403`.
- **The public invitation** (0.2.44): with `--public` (`SHUTUP_AND_RUN_RELAY_PUBLIC=1`, `RELAY_PUBLIC`, on in the compose file; it needs a token), a PC may join without the token. The line is `sars://relay.example.com:7000` (`sar://` without TLS), no login and no token (`internet on --join`, `SHUTUP_AND_RUN_JOIN`), and can be published: the PC makes its own id and password, and `GET /pcs` marks it `"public": true`. Nobody can use it until the operator takes its password with the operator's token, `GET /pcs/ID/secret` (the monitor's **Approve**), because nobody else has it. A PC that sends a wrong token is still refused.
- **Flags and suspension** (0.2.44): the relay refuses nothing on its own. `GET /pcs` has, per PC, `flags` (`mail_ports`: a stream to 25, 465, 587 or 2525; `unusual_ports`: to another port that is not 80 or 443; `many_users`: more than 20 addresses used it in the last hour), `ports` (streams by such port, since the relay started) and `users_hour`; and, for the relay, `suspects`: addresses with 20 or more wrong proxy logins in the last hour (`from`, `wrong_logins`, `last_secs_ago`). Each first time is a log line, `relay: flag: ...`. `POST /pcs/ID/suspend` (with the operator's token) sends no new stream through that PC (`403 PC ID is suspended by the operator`; a login of several skips it) while it stays connected; `POST /pcs/ID/resume` ends that. The relay keeps suspensions in memory; the monitor keeps them and sends them again after a restart.
- **Servers reached through the relay** (0.2.50): a worker with `resource_profile = "server"` and `reach` in its config dials the PCs' port as a server, with **its own token** (0.3.1: HMAC-SHA256 of `shutup-and-run server 1 ID` under the operator's token, which joins as that id only; lines before 0.3.1 carry the servers' token, HMAC-SHA256 of `shutup-and-run servers 1`, which any id may use and the relay still takes; the monitor makes it, a PC never holds it), and its API answers at `https://relay.example.com:7000/s/ID/...`: the relay takes one of its connections per request, says who asks (`H ADDRESS`), and passes the request on with that path, `X-Forwarded-For` replaced and `Connection: close` (or the WebSocket of a job's screen). `GET /pcs` lists them under `servers`; they are no proxy, a server's secret is never given, and `POST /pcs/ID/suspend` answers `403` on its route. A relay without the operator's token takes no servers; one with `--plain` answers the route on private addresses only. Step by step: [SERVER.md](SERVER.md#through-your-relay-no-domain-no-port-no-reverse-proxy-0250).
- For Chrome with no login, on the relay's own server: `--open=8101=ID:SECRET` (in the relay service, `command: [--agents=0.0.0.0:7000, --proxy=0.0.0.0:8080, "--open=8101=${PC_ID}:${PC_SECRET}"]`, `PC_ID` and `PC_SECRET` in `.env`, and `- "172.17.0.1:8101:8101"` under `ports`); Chrome uses `--proxy-server=http://172.17.0.1:8101`. That port stays plain, with or without TLS, and answers private addresses only. From elsewhere, see [Chromium and Selenium](#chromium-and-selenium-the-proxys-login).

The image is the release's own musl binary on `scratch` (`examples/relay/Dockerfile`), so what the relay speaks is what that release's PCs speak. A 0.2.27 relay refuses 0.2.26 PCs (`update it`): update the PCs with the relay. To run a build of your own, copy a musl binary (AGENTS.md) beside the Dockerfile as `shutup-and-run` and `docker build`.

The relay keeps nothing on disk but reads its certificate. A restart drops every stream; the PCs come back by themselves within seconds. Once a minute the log has a line per PC whose numbers changed: `relay: PC <id>: 64 idle, 2 open`, and `, 3 refused at 140 streams` once it refused any (0.2.32) ("How many at once"), and `relay: PC <id> disconnected, last heard 40s ago` when one is gone (0.2.42), or `relay: PC <id> waits: INTERNET_PAUSED` when it began to wait (0.2.43).

**Connected** (0.2.42) means heard from in the last 15 seconds (each idle connection pings every 10 s), or all of its idle connections taken by a burst within the last 3 seconds while it dials the next ones. A PC whose home lost its internet sends nothing, and its connections stay open on the relay until they time out: within 15 s it is no longer connected, and at once when one of them fails to answer a claim. Until 0.2.41 a PC was connected while it had any idle connection, for up to 35 s after its internet fell.

**Which PCs are there.** `GET /pcs` on the proxy port, with the operator's token as a bearer, lists every PC the relay knows, connected first: `id`, `connected`, `from` (0.2.42: the address its newest connection came from, in most homes the address its streams leave from), `connected_secs` (0.2.42: connected for how long, `null` when it is not), `users` (0.2.42: how many addresses, the operator's containers, have a stream open through it now), `idle`, `open` (streams now), `streams` (0.2.32: places taken of the 140, streams still being set up included), `busy` (streams refused for the 140, since the relay started), `busy_secs_ago` (0.2.33: how long ago the last of those was, `null` for none), `seen_secs_ago` (for a PC that is not connected, how long it has been gone), `sent_bytes` and `received_bytes` (the containers', since the relay started), `version` (0.2.43: the release the PC runs, `null` for one older than 0.2.43) and `waiting` (0.2.43: while a PC is not connected because it waits, `{"code": "INTERNET_PAUSED", "resumes_secs": 3540}`; `null` otherwise). Never a password. With TLS (0.2.46) the answer also has `certificate`: `expires`, `days_left` and `sha256` of the one in use. A relay without a token answers `404`.

**A PC that waits is not down** (0.2.43). When the person at the PC pauses it, a laptop is on its battery under 60%, someone presents or plays full screen, the network is metered, it is outside its `--hours` or its day's data is used, the PC closes its idle connections, as before, and keeps one more that only says why: its greeting ends with `v=0.2.43,w=INTERNET_PAUSED,r=3540` (the code of the wait and the seconds until it ends, when known). The relay never gives that connection to a container; `GET /pcs` shows the PC not connected and `waiting`, and the monitor shows it in yellow, not as down. Every greeting of a 0.2.43 PC ends with its version, `v=0.2.43`. A relay older than 0.2.43 refuses that fifth word (`not a shutup-and-run PC`); the PC greets it again without the word and connects as before, and its waits show there as down: update the relay first.

```bash
curl -s -H "Authorization: Bearer $ADMIN_TOKEN" https://relay.example.com:7000/pcs
# {"pcs":[{"busy":0,"busy_secs_ago":null,"connected":true,"connected_secs":5400,"from":"203.0.113.7","id":"pc-cliente-01","idle":64,"open":3,"received_bytes":5120334,"seen_secs_ago":2,"sent_bytes":80211,"streams":3,"users":2}]}
```

The same `GET /pcs` answers on the PCs' port too (0.2.41), `7000`, which is open to the internet where the proxy is not: that is where the owner's monitor reads it ([The monitor](#the-monitor-relays-new-pcs-and-the-env)). Only the operator's routes, with the operator's token; anything else there is a PC's greeting. With a certificate those routes never answer in the clear, not even on an `--open` port.

By hand: `shutup-and-run relay --tls-cert fullchain.pem --tls-key privkey.pem --agents 0.0.0.0:7000 --proxy 0.0.0.0:8080 --token-file FILE --admin-token-file FILE2`, with `--proxy-from ADDRESS,...` for who may use the proxy; or `--plain` in place of the two files, on a private network.

### Several PCs behind one login: when one connection drops, the next (0.2.41)

PCs that share one password can be named together, in the order to use them: user `vm-1+vm-2+phone` (up to 16). Each new stream goes out through the first of them that is connected and has a place among its 140; while `vm-1` is up, the site always sees `vm-1`'s IP. When `vm-1` drops, sleeps, waits (its hours, a battery, a pause) or is full, the next stream takes `vm-2`, and back to `vm-1` once it returns. A stream already open stays on its PC and ends with it, so a site sees the IP change at that moment. When none is there, the proxy waits up to 10 seconds, then `503`.

```bash
curl -x "https://vm-1+vm-2+phone:PASSWORD@relay.example.com:8080" https://api.ipify.org
curl -s "https://vm-1+vm-2+phone:PASSWORD@relay.example.com:8080/status"
# {"connected":true,"id":"vm-1+vm-2+phone","pcs":[...],"using":"vm-1"}
```

When a home's internet falls, its connections on the relay say nothing: the first stream to try one of them waits 3 s for its answer, then goes out through the next PC, and the PC is left out of the next streams until it is heard from again (0.2.42). Measured with `tests/internet/relay-load.py --scenario fall`, 20 streams of `vm-1+vm-2` one second after `vm-1`'s internet fell: with a 0.2.41 relay none opened (`503` after 16 s; in another run `502` after 9 s, for up to 35 s); with 0.2.42 all 20 opened through `vm-2` in 3.1 s, and those 10 s later in 0.1 s. And a burst that takes all of `vm-1`'s idle connections waits a round trip for it to dial more, instead of spilling onto `vm-2` (another home, another address) while `vm-1` still has places: a burst of 500 streams on `vm-1+vm-2+vm-3+phone` went 140, 140, 123 and 97 with 0.2.41, and 140, 140, 140 and 80 with 0.2.42.

Every PC of the login that the relay knows must have that password; one it has not seen since it started is passed over. `--open 8101=vm-1+vm-2:PASSWORD` does the same for Chrome. Give the PCs one password with the same `--login ...:PASSWORD`, or as one group in the monitor. No PC on the PC side changes: this is the relay's choice, per stream.

### The monitor: relays, new PCs and the env

The owner's monitor (`shutup-and-run monitor`, on their own PC, [its docs](../src/monitor/docs.en.html)) has **Internet relays**: add a relay with the address its PCs dial (`relay.example.com:7000`), **TLS** ticked, the operator's token, the PCs' token and where the containers reach its proxy (with TLS, `relay.example.com:8080` by default; a self-signed certificate also needs its fingerprint). It reads over https and checks the certificate, and says when it expires within 14 days. Every 15 seconds it reads `GET /pcs` there and lists each PC: connected for how long or **down for how long**, the address it comes from, streams of 140, how many containers use it, refused at 140, bytes. The relay's line sums it up (`3 of 4 connected · 57 streams · 5 containers`) and names the PCs that are down, and so does the card's title, closed or not, and the page's tab (`(1)`): a client's PC that is turned off or lost its internet shows there within about 30 seconds. A PC that waits (paused at the PC, its battery, a presentation, a metered network, its hours or its day's data) shows in yellow with the reason and when it resumes, and is not counted as down (0.2.43, with relay and PC of 0.2.43). A **version** column names each PC's release, in yellow when it is not the monitor's, and "before 0.2.43" for an older one: run the client's line again to update it. The monitor remembers every PC it saw connected (in `monitor.json`): when the relay restarts, which forgets its PCs, one that was off then still shows as down instead of leaving the list (0.2.43). **Forget** takes a PC off the list.

- **+ New PC** asks an id, a group and the kind of machine, makes a password (or takes the group's: PCs of one group share it) and keeps it in the monitor's Values as `INTERNET_<GROUP>`, then shows, once, the one line that installs that machine: Windows, a Windows VM no one logs on to, Android (Termux) or Linux. The line carries the password and the relay's token; the page shows it only then. **Copy a message for the client** copies the line with what it does, where to paste it, how to pause it, and a link to [INTERNET-CLIENT.md](INTERNET-CLIENT.md), written for the client or the client's AI assistant ([in Portuguese](INTERNET-CLIENTE.pt-BR.md)).
- **Public invitation** (0.2.44), a button of the relay: the line with the relay's address only, to publish. A PC that runs it shows as **waiting for approval**; **Approve** takes its password from the relay into Values (`INTERNET_<ID>`), and it is then like an invited PC. Each PC has **Suspend** and **Release**, and the flags of `GET /pcs` (mail ports, unusual ports, many addresses) and the addresses with wrong logins are in red on the relay's line, the card and the tab's title.
- **A container elsewhere** (0.2.44), the last kind of machine in the same dialog: `EGRESS_PROXY_URL=https://ID:PASSWORD@PROXY` (`http://` without TLS), the relay's proxy address with that PC's password, for an orchestrator the monitor does not push (a secret of an AWS task). Shown with the install line, only then.
- **Env for containers**: tick PCs in the order to use them; it writes `HTTPS_PROXY`, `HTTP_PROXY`, `PROXY_STATUS_URL` and `EGRESS_PROXY_URL` (0.2.44: read by images with a forwarder of their own, such as [rpa-worker-selenium](https://github.com/nailtongomes/rpa-worker-selenium), which sends Chrome, Firefox and Java through it too and stops before running when the PC is not there) with `{{kv.INTERNET_<GROUP>}}` in place of the password. "Put in the push" adds them to the burst's request (the monitor puts the value in when it pushes); "Copy as JSON" is for an orchestrator of your own, which puts its own secret there.

### One client's connection for several containers

A client's PC has an id, its alias on the relay: `ajus`, `ajus-office`. Any number of containers use it at once with the same login, `https://ajus:PASSWORD@relay.example.com:8080`, up to 140 streams together (about 7 browsers, many more `curl` or `requests` clients); the monitor shows how many containers use it now. A client with several machines gets one id each, in one group (one password), and a container names them in order, `ajus-1+ajus-2`. There is no alias on the relay apart from the ids: the login is the list.

## TLS and certificates

Since 0.2.46 the relay speaks TLS on both its ports, with `rustls` (as the rest of the program), and the protocol inside is the one it was: a PC's greeting, the pings, `C host:port`, the proxy's `CONNECT`. What it covers:

| Link | Over TLS | Checked by |
| --- | --- | --- |
| PC → relay (`7000`) | the PC's id and password, the PCs' token, every site's name, plain-`http://` pages | the PC: the authorities Mozilla trusts (built in, `webpki-roots`: nothing to install on the PC), or a pin |
| Container → relay (`8080`) | the proxy's login, `CONNECT host:port`, plain-`http://` pages | the container's own client (curl, Python, Chrome): the system's authorities |
| Monitor → relay (`7000`) | the operator's token, the list, a PC's password at Approve | the monitor: Mozilla's authorities, or the fingerprint |

HTTPS sites stay encrypted end to end inside that, as before. No mTLS and no certificate per PC: a PC proves itself with its id, password and the PCs' token, inside TLS. **Never a fallback to plain**: a PC with `sars://` (`relay_tls` in `internet.json`) that cannot check the certificate does not connect (`INTERNET_RELAY_CERTIFICATE`), and a relay with a certificate answers nothing in the clear on its two ports. The plain mode is said by name: `relay --plain` (`SHUTUP_AND_RUN_RELAY_PLAIN=1`), `sar://` on the PC; a relay with neither a certificate nor `--plain` does not start. A TLS handshake has 10 seconds, and the first line or request after it 15, on both ports: a client that opens a port and says nothing holds it no longer.

### A Let's Encrypt certificate, with Docker Compose

On a Linux server with Docker, the two ports reachable from the internet, and a domain whose DNS is at Cloudflare. Nothing of the server's other services changes: no Caddy, cloudflared or ports 80 and 443 are needed, because the certificate is proved by a DNS record (the DNS-01 challenge).

1. **DNS.** An `A` record for the relay's name (say `relay.example.com`) to the server's public IP, **DNS only** (the grey cloud): Cloudflare's proxy carries HTTP, not these ports.
2. **A Cloudflare API token** for the challenge: My Profile, API Tokens, Create Token, the template "Edit zone DNS", limited to that one zone. It stays in the server's `.env`; only the `certbot` service reads it.
3. **The folder.** `examples/relay` of this repository on the server (`compose.yml`, `certbot.sh`, `.env.example`). `cp .env.example .env`, `chmod 600 .env`, and fill in `RELAY_DOMAIN`, `RELAY_TOKEN` and `RELAY_ADMIN_TOKEN` (two different ones: `head -c 24 /dev/urandom | base64 | tr -d '/+='`), `CLOUDFLARE_API_TOKEN` and, optionally, `LETSENCRYPT_EMAIL`. Nothing of your deployment is written in the compose file: it reads `.env`.
4. **Start.** `docker compose up -d`. The `certbot` service (`certbot/dns-cloudflare`) asks Let's Encrypt for an ECDSA certificate for `RELAY_DOMAIN`, writes the challenge's record, waits 30 s for it to spread, and stores the result in the volume `letsencrypt`; once it is there the relay starts with it. The first time takes a minute or two. `CERTBOT_SERVER=https://acme-staging-v02.api.letsencrypt.org/directory` in `.env` makes a trial run against Let's Encrypt's staging (its certificates are not trusted: remove the volume, `docker compose down -v`, before the real one).
5. **Check.** `docker compose logs relay` starts with `TLS, certificate sha256 ..., expires ...`; from any machine, `curl -s -H "Authorization: Bearer $RELAY_ADMIN_TOKEN" https://relay.example.com:7000/pcs` answers the list, with `certificate.days_left`; the monitor's relay, with TLS ticked, shows it.

**Renewal.** `certbot.sh` runs `certbot renew` every 12 hours, which renews 30 days before the certificate ends (Let's Encrypt's are valid 90 days, or less as their policy changes: nothing here assumes a length). certbot writes the new files beside the old ones in `archive/` and moves the links in `live/`, which is what the relay reads (`/certs/live/NAME/fullchain.pem` and `privkey.pem`, read-only). The relay looks at those files every 10 minutes, and at once on `docker compose kill -s HUP relay`:

- a new pair that loads, with the key that is its certificate's and not expired, takes the place of the old one for **the connections that follow**. Open streams and the PCs' idle connections keep the session they have; nothing is cut, no PC reconnects. The log says `relay: certificate reloaded, sha256 ..., expires ...`.
- a pair that does not load (half written, the wrong key, expired, garbage) **changes nothing**: the certificate in use stays, and the log says `relay: kept the certificate in use (expires ...): the new one does not load: ...`. That pair is not tried again until the files change again.
- a renewal that fails (Cloudflare's token revoked, Let's Encrypt down) leaves `live/` as it was: certbot tries again 12 hours later. From 14 days before the end, the relay says so once a day in its log, and the monitor in red on the relay's line and the card's title. A certificate that does expire is refused by every PC and every container: they stop, and nothing falls back to plain.

No restart is needed for a renewal. A restart of the relay (an update, `docker compose restart relay`) cuts every open stream, as before: the PCs come back by themselves within seconds, and the monitor sends again the suspensions it keeps.

### Without Docker, or a certificate of your own

- **install.sh** (`SHUTUP_AND_RUN_RELAY_SERVER=1`): with `SHUTUP_AND_RUN_RELAY_TLS_CERT` and `SHUTUP_AND_RUN_RELAY_TLS_KEY` (the paths of the PEM files, such as certbot's on the host), the systemd unit runs the relay with them; without them it runs `--plain` and says so. It makes both tokens, `/etc/shutup-and-run/relay_token` (PCs) and `relay_admin_token` (monitor). Renew with certbot on the host as usual; `systemctl kill -s HUP shutup-and-run-relay` reads at once.
- **Any PEM certificate** works: a full chain and its key (RSA or ECDSA, PKCS#8, PKCS#1 or SEC1). A certificate Mozilla's authorities did not sign needs a **pin** at each PC and in the monitor: the SHA-256 of the certificate (`openssl x509 -in cert.pem -noout -fingerprint -sha256`), for a self-signed one; or of the authority that signed it, then the chain and the name are checked too and its renewals keep the same pin (a private authority). The invitation carries it, `sars://...?token=TOKEN&pin=AB12...`, as does `internet on --relay HOST:7000 --tls --pin AB12...` and the discovery answer's `pin`. A container then trusts that certificate itself (`curl --proxy-cacert`, `SSL_CERT_FILE` for Python). For the internet, Let's Encrypt is simpler: nothing to give anyone.

A self-signed certificate for a test:

```bash
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 365 \
  -subj /CN=relay.example.com -addext subjectAltName=DNS:relay.example.com \
  -keyout privkey.pem -out fullchain.pem
openssl x509 -in fullchain.pem -noout -fingerprint -sha256   # the pin
```

### From 0.2.45 or before

No relay of this project was public before 0.2.46 by design, so there is no period with both: the relay, its PCs and the monitor change together.

1. Server: update the image (or `install.sh`), and either set up the certificate as above (`compose.yml`, `.env` from `.env.example`: the old `RELAY_TOKEN` can stay the PCs' token; add a new `RELAY_ADMIN_TOKEN`) or say `--plain` (`compose.dev.yml`, or `SHUTUP_AND_RUN_RELAY_PLAIN=1`): a relay with neither stops at once and says why.
2. Monitor: update it; edit the relay: tick TLS, the address with the certificate's name, the operator's token as the relay token and the old one as the PCs' token.
3. PCs: a PC of 0.2.45 cannot speak TLS. Give each a new line from the monitor (**+ New PC** with its id and group keeps its password), which updates it and joins with `sars://`. A PC that is not reinvited keeps trying the old way and is refused; nothing of its connection is used meanwhile.
4. Containers: `http://ID:SECRET@...:8080` becomes `https://ID:SECRET@relay.example.com:8080` (the monitor's env says it). A forwarder of its own, like rpa-worker-selenium's `EGRESS_PROXY_URL`, takes `https://` as it is.

### Cost

One TLS handshake per proxy connection of a container (one more round trip to the relay, and an ECDSA signature: a fraction of a millisecond of the relay's CPU). The PCs' handshakes happen when they open their idle connections, before any container asks, so a stream does not open slower on that side. The bytes are encrypted twice at the relay (in from one side, out to the other), with AES-GCM or ChaCha20 at gigabytes a second per core on x86 and ARM alike: the home's upload stays the limit. What it costs in memory and CPU, measured, is in [SIZING.md](SIZING.md#the-relay) (`tests/internet/relay-load.py --tls`).

### Chromium and Selenium: the proxy's login

`https://ID:SECRET@relay.example.com:8080` works as it is in `HTTPS_PROXY` for curl (7.52 or later), Python requests (urllib3 1.26 or later) and httpx, which log in with it. **Chromium does not**: `--proxy-server` takes no user or password, and a proxy that asks for one (`407`) stops a headless browser. What works, simplest first:

- **A forwarder in the image**: rpa-worker-selenium's `EGRESS_PROXY_URL=https://ID:SECRET@relay.example.com:8080` runs a local proxy on `127.0.0.1:3128` with no login that logs in to the relay, and points Chrome, Firefox, Python and Java at it by policy. Tested in CI with that image, amd64 and arm64 (`tests/internet/tls.sh`): Python, Chrome, SeleniumBase UC and Firefox all go out through the PC.
- **Playwright and Puppeteer** log in by themselves (`proxy: {server, username, password}`, `page.authenticate`); give the server as `https://relay.example.com:8080`.
- **SeleniumBase** (`proxy="ID:SECRET@relay.example.com:8080"`) builds an extension that logs in; Chrome for Testing and Chromium load it, Google Chrome's own build stopped loading extensions from its command line in version 137.
- **On the relay's server**, the `--open` port with no login, for that server's containers only.

Selenium's own BiDi login hung in our test, as before.

## The client's PC

**In one line, with the monitor's invitation (0.2.41).** When you already know the machine only lends its internet, the monitor's **+ New PC** gives one line with the relay, the login and the token inside (`sars://ID:PASSWORD@HOST:7000?token=TOKEN`; `sar://` for a relay run with `--plain`). No `fit`, no worker:

```powershell
$env:SHUTUP_AND_RUN_JOIN = "sars://vm-1:PASSWORD@relay.example.com:7000?token=TOKEN"; irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

A Windows machine no one logs on to, such as a virtual machine on Proxmox: the same in PowerShell **as an administrator**, with `$env:SHUTUP_AND_RUN_AT_BOOT = "1"` too. `internet on --at-boot` registers the task to start at boot as SYSTEM instead of at a person's logon, and the battery is read as on any PC. Presenting and full screen are asked of Windows only in a session someone is at (0.2.51): never in session 0, where SYSTEM runs (there `SHQueryUserNotificationState` answered "busy" and a virtual machine waited for ever), nor in a Remote Desktop session left disconnected. The monitor's line for a Windows VM also sets `$env:SHUTUP_AND_RUN_LEND_ON_PRESENTING = "1"` (`internet on --lend-on-presenting`): a machine no one sits at does not wait for a full screen either, as when you are connected to it by Remote Desktop. To change that on a machine already lending, without a new password: `shutup-and-run internet on --lend-on-presenting` (as an administrator for `--at-boot`) keeps the relay, the id, the password, the token and TLS, and takes the conditions given now (add `--hours`, `--metered`, `--max-day` again if it had them); `shutup-and-run internet on` alone turns it back off. Update it the same way, as an administrator. `internet off` removes it. Termux: `curl -fsSL .../install-termux.sh | SHUTUP_AND_RUN_JOIN='sars://...' bash`. Linux: `curl -fsSL .../install.sh | sudo SHUTUP_AND_RUN_JOIN='sars://...' bash` (internet only, no Docker). By hand: `shutup-and-run internet on --join 'sars://...' --wait 60`.

The operator tells the client, or the client's AI agent, one line. Windows (PowerShell, as the user, no administrator, no WSL needed), with the `.exe` downloaded from the [latest release](https://github.com/nailtongomes/shutup-and-run/releases/latest):

```powershell
$env:SHUTUP_AND_RUN_RELAY = "relay.example.com:7000"
$env:SHUTUP_AND_RUN_RELAY_TOKEN = "TOKEN"     # only when the relay asks for one
$env:SHUTUP_AND_RUN_INTERNET_LOGIN = "ID:PASSWORD"   # optional: the login the operator chose for this PC
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

The install line downloads the `.exe`, checks it against `SHA256SUMS`, puts it on the PATH and runs `shutup-and-run internet on --relay ... --token ... --login ... --wait 60`: it returns once the PC is connected, or says why not (and keeps trying). With `$env:SHUTUP_AND_RUN_POLL_URL` too, it also installs the worker, where `shutup-and-run fit` says this PC can run containers (WSL2 already there, 8 GiB and more than 2 processors); elsewhere it lends the internet now and prints what the worker needs. Run again, it is the update, and it starts internet sharing again on the new `.exe`. `internet on` itself copies the `.exe` to `C:\ProgramData\shutup-and-run\`, registers the logon task `shutup-and-run-internet` (under `conhost --headless`, no window) and starts it. On a PC that already runs the worker, the same `.exe` does it; the worker and this mode are independent.

A phone (Android, in Termux, no root): [Android](#android-a-phone-in-termux).

Linux (root): `shutup-and-run internet on --relay relay.example.com:7000` writes and starts the systemd unit `shutup-and-run-internet`. Without systemd, keep `shutup-and-run internet serve` running. `install.sh` takes the same `SHUTUP_AND_RUN_RELAY`, `SHUTUP_AND_RUN_RELAY_TOKEN` and `SHUTUP_AND_RUN_INTERNET_LOGIN`, beside the worker it installs, or alone with `SHUTUP_AND_RUN_INTERNET_ONLY=1` (no Docker).

**The login from the operator's backend.** `--login ID:PASSWORD` (the password 16 to 128 letters, digits, `-`, `_` or `.`) sets the id and the password the operator chose, so nothing has to come back from the PC: the task is created with `HTTPS_PROXY=https://ID:PASSWORD@relay.example.com:8080`, and the backend asks the relay's `GET /status` with the same login whether that PC is connected. Without it, the PC makes its own and `internet credentials` shows them. An agent sets it up in one command: `internet on --relay HOST:7000 --tls --token TOKEN --login ID:PASSWORD --wait 60 --json`.

| Command | What it does |
| --- | --- |
| `fit [--json]` | before anything: `both` (containers and the internet) or `internet`, and why |
| `internet on (--relay HOST:PORT [--tls [--pin SHA256]] \| --discover URL \| --join sars://...) [--login ID:PASSWORD \| --id NAME] [--token TOKEN] [--hours "mon-fri 19-07"] [--max-day 5g] [--metered] [--at-boot] [--wait SECONDS]` | turn on, or change; keeps the id, the password and the token of a previous `on`. `--discover` asks your URL (the poll URL serves) for the relay, the token and the login, once ([contract](INTEGRATION-CONTRACT.md#internet-discovery)). `--join` takes all three from the monitor's one line (`sars://` is TLS, `sar://` plain TCP). `--tls`: the relay has a certificate, checked against the authorities Mozilla trusts or `--pin`; never plain instead, and kept by later `on`s to the same relay. `--at-boot` (Windows, as an administrator): at boot as SYSTEM, kept by later `on`s until `off`. `--wait` returns once connected, or exits 1 with the code and the hint |
| `internet pause [--for 1h]`, `internet resume` | new streams wait (30m, 2h, 1d, `day`), or stop waiting; open ones go on |
| `internet status [--json]` | `ok`, or why not, with a `hint`; bytes carried, and today's against `--max-day`. Exit 1 when on and not working |
| `internet credentials [--json \| --env]` | the proxy address with the password, for the operator; `--env` as `HTTPS_PROXY=` and `HTTP_PROXY=` lines, for a task's env |
| `internet off [--forget]` | stop and remove the task or unit; `--forget` also deletes the id and password. `wsl uninstall` does both |
| `http://127.0.0.1:8788/` | the same, on a page, refreshed every 10 seconds, with two buttons for the person at the PC: pause 1 hour (or resume) and stop sharing |

`doctor` and `status` show the same `internet` line on a machine where it was turned on; `status --json` has it as `internet`, and on a PC with no worker says `"worker": "not installed"`. Codes: `INTERNET_NOT_RUNNING`, `INTERNET_RELAY_UNREACHABLE`, `INTERNET_REFUSED`, `INTERNET_WAITING` (hints in [FOR-AGENTS.md](FOR-AGENTS.md#codes-and-hints)).

The files are in `C:\ProgramData\shutup-and-run\` on Windows and `/var/lib/shutup-and-run/` on Linux: `internet.json` (the relay, the id, the password, the hours; mode 600 on Linux), `internet-status.json` (written every 5 to 30 seconds), `internet.log` (rotated at 10 MB, two files). `internet off --forget` deletes them. An `internet.json` that does not read (a write cut by a power loss, a hand edit) is `INTERNET_SETTINGS_UNREADABLE` (0.2.47): `status` and the doctor say so, `internet on` refuses to make a new id and password over it, and a running `serve` keeps the settings it has; fix the file, or `internet off --forget` and join again as a new PC.

## Android: a phone in Termux

A phone can lend its connection too (0.2.30): the home's Wi-Fi, or its mobile data when the person allows it. It is the same program, built for Android (`shutup-and-run-aarch64-linux-android` in each release), run in [Termux](https://termux.dev), a terminal app. No root, no app of ours, no store. Only internet sharing runs there: the worker needs Docker, and the commands that need it, WSL or systemd answer `ANDROID_NO_CONTAINERS` and exit 1. The choice and what an app of our own would take: [DECISIONS.md](DECISIONS.md#a-phone-shares-its-connection-from-termux-0230).

What is different from a PC:

- **Wi-Fi only, unless the person allows mobile data.** Every 5 seconds the phone reads which network its traffic leaves through: the address the kernel picks for the default route, and the interface that has it. `wlan0` is Wi-Fi; `rmnet_data0`, `ccmni0`, `seth_lte0` and the like are mobile data. On mobile data new connections wait (`INTERNET_NOT_ON_WIFI`) unless `--mobile-data`. A network it cannot name (a VPN's `tun0`, a maker's own name) counts as mobile data: the cost would fall on the person. `internet status` and the page show it: `network: Wi-Fi (wlan0); shares only on Wi-Fi`.
- **A new network dials the relay at once.** When the interface or the address changes (Wi-Fi to mobile data, another Wi-Fi, the carrier gives a new IP, the signal comes back), the idle connections are closed and dialed again at once, and those waiting to retry stop waiting. Android itself closes the connections of a network that goes away. A stream open at that moment ends with its network, and the consumer's request fails; there is no failover.
- **The battery, with Termux:API (0.2.32).** With the **Termux:API** app and Termux's `termux-api` package (`pkg install termux-api`), the phone reads its battery once a minute (`termux-battery-status`, a Java process each time, so not every 5 seconds): off its charger and under 60%, new connections wait (`BATTERY_LOW`), as on a Windows laptop. `internet status` and the page show it: `battery: 72%, on a charger`. Without Termux:API there is no reading, and no reading never holds: keep it on its charger. Since 0.2.33 `internet status` and the page say so (`TERMUX_API_MISSING`: no `termux-battery-status`; `TERMUX_API_NO_ANSWER`: it gave no reading in 15 seconds, so the app is missing or stopped), as something to know, not a failure. A reading older than 3 minutes counts as none.
- **What it does not read.** Presenting and Windows' metered flag come from Windows. `--hours`, `--max-day`, `pause` and the page's buttons work as on a PC.
- **Files.** `~/.shutup-and-run/` in Termux (`internet.json` mode 600, the status, the log). Uninstalling Termux deletes them.

The binary is for 64-bit ARM, which nearly every phone sold since 2017 is (`uname -m` says `aarch64`). It links only Android's own C library, never a static one: a static binary resolves names from `/etc/resolv.conf`, which Android does not have.

### Install, once

1. Install **Termux** from [F-Droid](https://f-droid.org/packages/com.termux/) or its [GitHub releases](https://github.com/termux/termux-app/releases), not from Google Play: the Play build is another one, and these steps were written for the F-Droid and GitHub builds. Install **Termux:Boot** from the same place, and open it once, so Android lets it start at boot. For the battery, **Termux:API** from the same place too, and `pkg install termux-api` in Termux. In Portuguese, step by step for the person with the phone: [ANDROID.pt-BR.md](ANDROID.pt-BR.md).
2. In Termux, one line installs it and turns it on (0.2.31):

   ```sh
   curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install-termux.sh \
     | SHUTUP_AND_RUN_RELAY=relay.example.com:7000 SHUTUP_AND_RUN_RELAY_TOKEN=TOKEN bash
   ```

   Or with the monitor's line: `SHUTUP_AND_RUN_JOIN='sars://ID:PASSWORD@relay.example.com:7000?token=TOKEN'` in place of the relay and the token.

   It downloads the Android binary and `SHA256SUMS` of the latest release, refuses a binary whose sum does not match, installs it as `$PREFIX/bin/shutup-and-run` and runs `internet on ... --wait 60`, which returns once the phone is connected or says why not. `SHUTUP_AND_RUN_INTERNET_LOGIN=ID:PASSWORD` passes the operator's login, `SHUTUP_AND_RUN_MOBILE_DATA=1` allows mobile data and `SHUTUP_AND_RUN_MAX_DAY=2g` caps a day. Without `SHUTUP_AND_RUN_RELAY` it only installs. The same line is the update: `internet on` stops the process of the old version and starts the new one.

   By hand, the same steps: `curl -fLO` the asset `shutup-and-run-aarch64-linux-android` and `SHA256SUMS` from the [latest release](https://github.com/nailtongomes/shutup-and-run/releases/latest), `grep ' shutup-and-run-aarch64-linux-android$' SHA256SUMS | sha256sum -c -` (it must say `OK`), `install -m 755 shutup-and-run-aarch64-linux-android "$PREFIX/bin/shutup-and-run"`.

### Turn it on, look, turn it off

```sh
shutup-and-run internet on --relay relay.example.com:7000 --token TOKEN --wait 60
```

with `--login ID:PASSWORD` when the operator chose the login, and `--mobile-data` (best with `--max-day 2g`) only when the person agrees to spend mobile data. It writes `~/.shutup-and-run/internet.json`, starts `internet serve` in the background, takes Termux's wake lock (`termux-wake-lock`: Termux's notification says so, and Android may ask to let Termux ignore battery optimization; allow it) and writes `~/.termux/boot/shutup-and-run-internet`, which Termux:Boot runs at every boot. Run again, it changes the settings and keeps the id, the password and the token.

| On the phone | |
| --- | --- |
| `shutup-and-run internet status` | connected or why not, the network, the bytes |
| `shutup-and-run internet credentials` | the proxy login, for the operator |
| `http://127.0.0.1:8788/` in the phone's browser | the same page as on a PC, with pause 1 hour and stop |
| `shutup-and-run internet pause --for 2h`, `internet resume` | new connections wait, or stop waiting |
| `shutup-and-run internet off` | stops within 5 seconds, removes the boot script, releases the wake lock; `--forget` also deletes the id and the password |

### With the screen off, after a reboot, and the battery savers

Termux keeps running with the screen off while it holds the wake lock (a CPU lock and a Wi-Fi lock) and its notification is there. What stops it is the phone's own battery saving, which differs by maker ([dontkillmyapp.com](https://dontkillmyapp.com) has every model):

- **Every phone:** Settings, Apps, Termux, Battery: **Unrestricted** (or "Don't optimize"). The same for Termux:Boot. Do not swipe Termux away, and do not tap "Exit" on its notification.
- **Samsung:** Settings, Battery, Background usage limits, **Never sleeping apps**: add Termux and Termux:Boot.
- **Xiaomi, Redmi, POCO:** the app's settings: **Autostart** on, Battery saver **No restrictions**; in recent apps, hold Termux and lock it.
- **Huawei, Honor:** Settings, Battery, App launch, Termux: manage manually, with the three switches on.
- **OnePlus, OPPO, realme:** the app's Battery: **Allow background activity**, and **Auto launch** on.
- **Android 12 and later** may kill programs started from Termux ("phantom processes"). On Android 14 and later: Developer options, **Disable child process restrictions**. On 12L and 13, once, from a computer with adb: `adb shell settings put global settings_enable_monitor_phantom_procs false`. On 12: `adb shell device_config set_sync_disabled_for_tests persistent` and `adb shell device_config put activity_manager max_phantom_processes 2147483647`.

After a reboot, Termux:Boot starts it once the phone is unlocked for the first time; `internet status` says `connected` within a minute. A process that ends with an error, or is killed alone, starts again a minute later: the boot script runs it in a loop until it ends well (`off`). If a battery saver killed Termux itself, `internet status` says `INTERNET_NOT_RUNNING`, and `internet on` with the same relay starts it again.

### Risks on a phone

The [risks](#risks-and-what-is-left-out) of a PC, and:

- **The carrier's IP changes and is shared.** On mobile data the address is usually the carrier's (CGNAT): it changes when the phone reconnects, and many of the carrier's customers share it, so a site may already limit or block it, and a session tied to one IP may end when it changes.
- **Mobile data costs money.** Every byte a consumer loads crosses the phone twice: about twice the traffic on the plan. Roaming costs more. `--mobile-data` is the person's choice, at the phone; `--max-day` caps it.
- **Battery and heat.** The wake lock keeps the phone awake. On its charger, in a ventilated place.
- **Anyone with the phone unlocked** can read the password in Termux, as on a PC.
- **The network is guessed from the interface's name.** A Wi-Fi that is itself another phone's hotspot is still Wi-Fi to it, and a maker's unusual name is `unknown` until `--mobile-data`.

### Testing it on a phone

`tests/internet/termux.sh` runs in CI: the Android build in termux/termux-docker (Android's C library and Termux's files, on x86_64), with `fit`, the worker's commands refused, `on --wait`, `status` with the network, curl over HTTP and HTTPS through the relay, the bytes, the container's network removed (offline) and back (dialed again, curl works), its interface renamed `rmnet0` (mobile data: new connections wait, then `--mobile-data` shares), without Termux:API (`TERMUX_API_MISSING` in `status`), a `termux-battery-status` that says 45% off the charger (`BATTERY_LOW`, then on a charger it shares again), a new version, `kill -9` and `off`. It cannot test a phone's radio, battery savers or IP. On a phone, with a relay on the server (the `docker run` above, `--open=8101=ID:PASSWORD` and `-p 172.17.0.1:8101:8101` for Chrome):

1. Phone on Wi-Fi. In Termux: `curl https://api.ipify.org` prints the home's IP, `IP_WIFI`. `internet on --relay SERVER:7000 --token TOKEN --wait 60` says connected; `internet status` says `network: Wi-Fi (wlan0)`.
2. Server: `curl https://api.ipify.org` prints the datacenter's IP. Through the phone, `docker run --rm curlimages/curl -s -x https://ID:PASSWORD@relay.example.com:8080 https://api.ipify.org` prints `IP_WIFI`.
3. Selenium through the phone: `docker run -d --name chrome -p 127.0.0.1:4444:4444 --shm-size 2g selenium/standalone-chromium`, then

   ```python
   from selenium import webdriver
   options = webdriver.ChromeOptions()
   options.add_argument("--proxy-server=http://172.17.0.1:8101")
   options.add_argument("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
   driver = webdriver.Remote("http://127.0.0.1:4444", options=options)
   driver.get("https://api.ipify.org")
   print(driver.find_element("tag name", "body").text)  # IP_WIFI
   driver.quit()
   ```

4. Wi-Fi off on the phone: within 10 seconds `internet status` says `INTERNET_NOT_ON_WIFI` and `network: mobile data (...)`; step 2 answers `503` after 10 seconds.
5. `internet on --relay SERVER:7000 --mobile-data --max-day 1g --wait 60`: connected. Termux's `curl https://api.ipify.org` prints the carrier's IP, `IP_MOBILE`; steps 2 and 3 print `IP_MOBILE`.
6. On the server, `while sleep 5; do curl -s -m 20 -x https://ID:PASSWORD@relay.example.com:8080 https://api.ipify.org; echo; done`, and turn Wi-Fi on: `IP_MOBILE`, a few failures for at most about 20 seconds, then `IP_WIFI`. `~/.shutup-and-run/internet.log` has `network mobile data (...) -> Wi-Fi (wlan0)`. Airplane mode for a minute and off again: `offline`, then back the same way.
7. Screen off for 30 minutes, on the charger and then on the battery: the loop goes on. If it stops, the battery section above. With Termux:API, `internet status` says `battery: ..%, on its battery`; under 60% off the charger, step 2 answers `503`, and on the charger it works again within about a minute.
8. Reboot the phone and unlock it without opening Termux: within a minute the loop prints the IP again.
9. `internet status` counts the bytes; the operator's `GET /pcs` too. `internet off`: Termux's wake lock notification goes, and `/pcs` says `"connected":false`.

Write down the phone's maker, model and Android version with the result; never the IPs.

## What it respects

| Control | In this mode |
| --- | --- |
| Owner's consent | Turning it on at the PC is the consent; `consent_at` in `internet.json` records when. Nothing remote turns it on. |
| `pause` of the worker | Yes: while the worker is paused (`status.json` says `draining`), new streams wait. Not a server's pause (0.3.1): that is the operator's drain, and its machine's connection is what carries the work elsewhere meanwhile. |
| Its own pause | `internet pause --for 1h`, or the page's button: new streams wait until then (`INTERNET_PAUSED`). `internet resume`, or `on` again, ends it. |
| Hours | Yes, its own: `--hours`, in the syntax of `lend_hours`, on the Windows clock. |
| Battery under 60% | Yes (Windows). |
| Presenting or full screen | Yes (Windows), in a session someone is at: it waits unless `--lend-on-presenting` (a virtual machine). |
| Metered network | Yes (Windows): it waits unless `--metered`. |
| Wi-Fi only | Yes (Android): a phone waits on mobile data unless `--mobile-data`. |
| Data a day | Yes, its own: `--max-day 5g`. Past it, new streams wait until midnight on the PC's clock (`INTERNET_DAILY_LIMIT`). Off unless set. |
| Memory, disk, CPU limits, `safety` | No: this mode takes a few MB of memory and no disk, and is meant for the PC that cannot lend those. |
| `min_idle_secs` | No. |

A wait closes the idle connections, so the relay answers `503` (or `502`, for a request already on its way) until it ends. **A stream already open is never cut** by any of them, as a running job is not.

The PC dials a site's IPv4 addresses first, 3 seconds each, and its IPv6 ones only when no IPv4 answers: a home with broken IPv6 costs no delay, and the address a site sees is the one `api.ipify.org` shows (`api64.ipify.org` shows the IPv6 one).

Every stream to the PC's own network is refused: loopback, `10/8`, `172.16/12`, `192.168/16`, link-local, the carrier's `100.64/10`, IPv6 ULA and link-local. The PC checks the address it dials, not the name, so a name that resolves to the router cannot get through. The operator never reaches the client's router, printer, NAS or the worker's own page.

## Bytes

The PC counts what crosses the site's side of each stream: `bytes_received` (from the sites) and `bytes_sent` (to the sites), kept across restarts since `counting_since`, in `internet status --json`, the page and `internet-status.json`. The PC's network card sees about twice that: each byte comes in from one side and goes out on the other. The relay logs the same per stream.

## Reconnection and what keeps it working

- The relay closes or restarts: each idle connection sees the end at once and dials again after 1 s, doubling up to 30 s, with up to 1 s at random so they do not knock together.
- A phone moves to another network or gets a new address: the idle connections are dialed again at once ([Android](#android-a-phone-in-termux)).
- The PC sleeps, its Wi-Fi changes, the internet drops: an idle connection pings every 10 s and the relay echoes; 30 s without a word and the PC drops it and dials again (the relay drops its end after 35 s).
- A login of several PCs moves a new stream to the next PC 3 s after the first one's connection fails to answer, and leaves that PC out until it is heard from again (0.2.42).
- In between, the relay may still hold connections that are dead. It tries first the one heard from in the last 15 s, and a claimed connection must answer `A` within 3 s; one that does not is skipped for the next, up to 3, so a request right after a wake costs a few seconds, not a `502`.
- A stream with no byte either way for 10 minutes is closed on both sides: after a sleep its other end is gone, and it would hold one of the PC's 512 places for good.
- An id keeps its password on the relay for 10 minutes after its last connection is gone: a PC that slept gets its id back, not whoever connected first. A relay restart forgets it; the token is what keeps others out then.
- The process itself: the logon task (Windows), which is also set to start it again a minute after a failure, up to 999 times (whether Windows takes a killed process for one was not checked); `Restart=on-failure` (systemd). The process exits cleanly only when it is turned off, so the page's stop is not undone.

`cargo test relay::` runs these against a real relay in the process: one that restarts on the same port, one that greets and then goes silent, a dead connection skipped for a live one, an id kept while its PC is away, and a wait that closes and reopens.

## How many at once

A PC keeps 64 idle connections to the relay (32 until 0.2.41) and carries up to 512 streams at once. The relay lets one PC carry **140 streams at once** (0.2.31): 7 consumers at the same time (containers, Selenium or Playwright browsers), at about 20 streams each, which is what one headless Chromium held at most while loading pages. One more stream waits up to 10 seconds for one to end, then gets `503` (`PC <id> carries 140 streams at once`). A client's home or phone upload is shared by all of them, and one consumer out of control must not take it all. A browser opens 10 to 30 streams for one page and keeps some open a while, so the limit counts streams, not consumers: `curl` and `requests` take one per request.

Measured with `SHUTUP_AND_RUN_LOAD=1 tests/internet/local.sh` (relay and PC on one Linux server in a datacenter, 10 headless Chromium at once, each opening five sites three times):

| PC | runs | pages | failed | median page | 95% under | most streams open at once |
| --- | --- | --- | --- | --- | --- | --- |
| 32 idle, 512 streams (0.2.29) | 2 | 150 each | 0 | 1.5 and 1.7 s | 5.2 and 5.9 s | 192 and 191 |
| 16 idle, 256 streams (up to 0.2.28) | 1 | 150 | 0 | 1.8 s | 5.9 s | 192 |

With the relay's limit (0.2.31), same server:

| Relay limit | browsers | pages | failed | median page | 95% under | most streams open at once |
| --- | --- | --- | --- | --- | --- | --- |
| none | 1 | 15 | 0 | 0.3 s | 1.0 s | 20 |
| none | 3 | 45 | 0 | 0.5 s | 1.6 s | 58 |
| 7 streams | 1 | 15 | 13 | | | 7 |
| 140 streams | 7 | 105 | 0 | 1.1 s | 4.0 s | 135 |
| 140 streams | 10 | 150 | 1 (`503`) | 1.3 s | 8.6 s | 140 |

Seven streams were not enough for one browser: Chrome keeps several tunnels open between pages, and the next ones waited and failed. 140 carried seven browsers with no failure; ten went past it and one page of 150 got the `503`. Whether 140 is enough for real tasks shows on the relay: `streams` and `busy` in `GET /pcs`, and the log line's `refused at 140 streams`. A `busy` that grows means more consumers than the PC carries; send them to another PC. `busy_secs_ago` says whether that is now or was days ago.

**The relay itself** (0.2.42, `tests/internet/relay-load.py`: the relay and simulated PCs with 64 idle connections on one 4-core machine, a 50 ms round trip to the PCs, each stream a CONNECT, one 32 KiB answer, then held 5 s):

| Burst | PCs | Opened | Median / 95% to open | Relay memory, CPU |
| --- | --- | --- | --- | --- |
| 50 | 1 | all | 0.11 / 0.11 s | 10 MiB |
| 140 | 1 | all | 0.21 / 0.28 s | 12 MiB |
| 300, each held 15 s | 1 | 140; 160 got `503` after 10 s | 0.22 / 0.30 s | 14 MiB |
| 500 | 4 (`vm-1+vm-2+vm-3+phone`) | all: 140, 140, 140, 80 | 0.33 / 1.15 s | 27 MiB, 0.1 s |
| 900, each held 8 s | 4 | all; past the 560 places they waited for one | 0.44 / 8.8 s | 33 MiB, 0.3 s |
| 2000, 120 ms, held 3 s | 4 | 1723; 277 got `503` after 10 s | 4.1 / 7.6 s | 45 MiB, 0.6 s |

The relay is not what limits: about 20 KB a stream, under a second of CPU for 2000. What limits is 140 streams per PC, the 10 s a stream waits for a place, and the homes' upload. With a limit of 1024 open files (a systemd unit or a container that does not ask for more), a burst of 900 took 16 s of CPU in a loop of failed `accept`s and 28 s to open; 0.2.42 raises the limit and pauses 100 ms after a failed `accept`.

Before the limit, both carried 10 browsers with no failure and in about the same time: more idle connections did not make pages faster here. What changed is the margin: 10 browsers held up to 192 streams at once, three quarters of the old 256, past which a PC starts no new idle connection; 512 leaves room for heavier pages or a few more consumers. On a client's PC the limit that counts is the home connection's upload: every page a consumer loads leaves the relay as the PC's download and comes back as its upload. A 10 Mbit/s upload is about 1 MB/s for all of them together; ten browsers on heavy pages share that. The relay's own cost is small: an idle connection is a socket and a ping every 10 s.

## A task that goes out through a client's connection

The case this is for: an agent or a person makes a task where the client works, and the client's PC cannot run it. The task goes to a worker of the operator, anywhere (a server in Germany will do), and still reaches the court from the client's home address. A request has no proxy field, and needs none: the address goes in the task's `env`.

1. On the client's PC, once: `internet on` (or the install line above), then `shutup-and-run internet credentials --env` prints

   ```
   HTTPS_PROXY=https://ID:SECRET@relay.example.com:8080
   HTTP_PROXY=https://ID:SECRET@relay.example.com:8080
   ```

   with the relay's host as the PC knows it. Replace it with the address the worker's containers reach the proxy at (below).
2. The agent sends the task to the operator's worker with those in `env`, as any push or poll task:

   ```json
   {"image": "registry.example.com/court-robot:1",
    "env": {"HTTPS_PROXY": "https://ID:SECRET@relay.example.com:8080",
            "HTTP_PROXY": "https://ID:SECRET@relay.example.com:8080",
            "PROXY_STATUS_URL": "https://ID:SECRET@relay.example.com:8080/status"},
    "timeout_secs": 1800}
   ```

   `requests`, `httpx`, `curl` and most HTTP libraries read `HTTPS_PROXY` by themselves. Chrome does not: the image starts it with `--proxy-server` (the relay's `--open` port for that PC), or logs in from Playwright, Puppeteer or SeleniumBase. [Examples](#examples-curl-requests-selenium-playwright-puppeteer-node-n8n) has each.
3. When the worker starts it, the task can first ask whether the PC is there: `curl -s $PROXY_STATUS_URL` answers `{"id":"ID","connected":true,"idle":16,"open":0,"seen_secs_ago":4}`, or `401` for a wrong login. Not connected: the proxy answers `503` for 10 seconds per request; the task waits and tries again, or ends and is sent again later. The worker does not retry a job.

The worker's containers must reach the proxy port. On the relay's own host, the relay's install line and the compose file put it on Docker's bridge, and the worker's containers there use `172.17.0.1:8080`. On another server, put the relay and the worker on a VPN (WireGuard, Tailscale) and bind the proxy on the VPN address, or publish it for that server's fixed public address only (`--proxy-from`, 0.2.44). Or, with the compose file, nothing: its proxy takes any address with a PC's login, over TLS (0.2.46); with `--plain` the password crosses in the clear between them.

The proxy password then sits in the job's env on the worker. A Linux worker is the operator's and trusted; never send it to a task on another client's PC.

## Examples: curl, requests, Selenium, Playwright, Puppeteer, Node, n8n

The values are made up. `ID:PASSWORD` is the PC's login (`internet credentials`, or the `--login` the operator chose). `PROXY_HOST:8080` is the relay's proxy by the name on its certificate, `relay.example.com:8080` (0.2.46: `https://`, an HTTPS proxy); a relay run with `--plain` takes the same examples with `http://`. Each example was run against a relay and a PC from this repository (0.2.27, Python 3.13, Node 22, Chrome 153, through the plain proxy), except the ones marked *not tested here*. Through the HTTPS proxy, CI runs curl, Python requests and httpx, and rpa-worker-selenium's forwarder with Chrome, SeleniumBase UC and Firefox (`tests/internet/tls.sh`); Playwright, Puppeteer and Node with `https://` are *not tested here* (Chrome accepts an `https://` proxy server; check yours once).

**Is the PC there?** Before a long task: `curl -s https://ID:PASSWORD@PROXY_HOST:8080/status` answers `{"connected":true,...}`. While the PC is away (asleep, paused, outside its hours), the proxy answers `503` after 10 seconds: wait and try again, as for any flaky site.

### Without code: the task's env

```json
"env": {"HTTPS_PROXY": "https://ID:PASSWORD@PROXY_HOST:8080",
        "HTTP_PROXY": "https://ID:PASSWORD@PROXY_HOST:8080"}
```

`curl`, `wget`, Python's `requests` and `httpx`, and Go's `net/http` read these by themselves. Node's built-in `fetch` reads them only with `NODE_USE_ENV_PROXY=1` in the env too (it worked on Node 22.23, with a warning that it is experimental). Chrome, Selenium, Playwright and Puppeteer do not read them: below. If the image or the machine also sets the lowercase `https_proxy`, that one wins in `curl` and `requests`: set both, or neither.

### curl

```bash
curl -x https://ID:PASSWORD@PROXY_HOST:8080 https://api.ipify.org
```

### Python: requests and httpx

```python
import requests, httpx

proxy = "https://ID:PASSWORD@PROXY_HOST:8080"
print(requests.get("https://api.ipify.org", proxies={"https": proxy, "http": proxy}, timeout=60).text)

with httpx.Client(proxy=proxy, timeout=60) as client:
    print(client.get("https://api.ipify.org").text)
```

With `HTTPS_PROXY` in the env, plain `requests.get(url)` and `httpx.get(url)` go the same way.

### Selenium (Chrome)

Chrome's `--proxy-server` takes no login. Use the relay's port with no login for that PC (`relay --open 8101=ID:PASSWORD`, kept on a private network):

```python
from selenium import webdriver

options = webdriver.ChromeOptions()
options.add_argument("--headless=new")
options.add_argument("--proxy-server=http://PROXY_HOST:8101")
options.add_argument("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
driver = webdriver.Chrome(options=options)
driver.get("https://api.ipify.org")
print(driver.find_element("tag name", "body").text)  # the PC's IP
driver.quit()
```

Or SeleniumBase, which logs in by itself (*not tested here*):

```python
from seleniumbase import SB

with SB(proxy="ID:PASSWORD@PROXY_HOST:8080", headless2=True) as sb:
    sb.open("https://api.ipify.org")
    print(sb.get_text("body"))
```

Selenium's own BiDi login (`driver.network.add_auth_handler`) hung on the first page in our test; do not rely on it. For a new robot, Playwright or Puppeteer log in with no extra port.

### Playwright

Node:

```js
import { chromium } from "playwright";

const browser = await chromium.launch({
  proxy: { server: "https://PROXY_HOST:8080", username: "ID", password: "PASSWORD" },
  args: ["--force-webrtc-ip-handling-policy=disable_non_proxied_udp"],
});
const page = await browser.newPage();
await page.goto("https://api.ipify.org");
console.log(await page.textContent("body"));
await browser.close();
```

Python is the same call, `p.chromium.launch(proxy={"server": "https://PROXY_HOST:8080", "username": "ID", "password": "PASSWORD"})` (*not tested here*; the Node one was).

### Puppeteer

```js
import puppeteer from "puppeteer";

const browser = await puppeteer.launch({
  args: ["--proxy-server=https://PROXY_HOST:8080",
         "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"],
});
const page = await browser.newPage();
await page.authenticate({ username: "ID", password: "PASSWORD" });
await page.goto("https://api.ipify.org");
console.log(await page.$eval("body", (b) => b.innerText));
await browser.close();
```

### Node: fetch, axios, node:https

```js
import { ProxyAgent, fetch } from "undici";          // npm i undici
import { HttpsProxyAgent } from "https-proxy-agent"; // npm i https-proxy-agent
import axios from "axios";

const proxy = "https://ID:PASSWORD@PROXY_HOST:8080";

const res = await fetch("https://api.ipify.org", { dispatcher: new ProxyAgent(proxy) });
console.log(await res.text());

const agent = new HttpsProxyAgent(proxy);            // also for https.get(url, { agent }, ...)
const { data } = await axios.get("https://api.ipify.org", { httpsAgent: agent, proxy: false });
console.log(data);
```

axios's own `proxy: {host, port, auth}` option also went through in our test; the agent is the form that works the same with every Node HTTP library.

### n8n (*not tested here*)

- **HTTP Request node**: Options, Add option, **Proxy**: `https://ID:PASSWORD@PROXY_HOST:8080`. Only that node goes out through the client's PC.
- `HTTPS_PROXY` and `HTTP_PROXY` on the n8n container send every request of every workflow through the PC, the calls to your own APIs and credentials included. Prefer the node option.
- An n8n that runs in a client's container (a task on a worker) is the same: the node option, with the address that container reaches.

### Browsers: what does not go through

UDP does not cross the relay. Chrome falls back from QUIC to TCP by itself; WebRTC would show the datacenter's IP unless `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`, as in the examples above. Name resolution happens on the PC, so a site's DNS answer is the one the client's home gets.

## A test from another network

The proof that matters: from a container in the datacenter, the site sees the PC's IP.

1. Server: the relay (`docker compose up -d` in `examples/relay`, [TLS and certificates](#tls-and-certificates)), with `7000` and `8080` open.
2. PC: `internet on --relay relay.example.com:7000 --tls --token TOKEN` (the PCs' token), or the monitor's `sars://` line, then `internet status` says `ok ... connected`. `internet credentials` gives `ID` and `SECRET`.
3. PC: `curl https://api.ipify.org` (Windows: `curl.exe`) prints the PC's public IP, say `177.x.y.z`.
4. Server, the datacenter's IP for comparison: `curl https://api.ipify.org`.
5. Server, through the PC:

   ```bash
   docker run --rm --add-host relay.example.com:host-gateway curlimages/curl -s \
     -x https://ID:SECRET@relay.example.com:8080 https://api.ipify.org
   ```

   prints `177.x.y.z`, the PC's IP, not step 4's.
6. Chrome headless, through the port with no login (`--open=8101=ID:SECRET` and `-p 172.17.0.1:8101:8101`, above):

   ```bash
   docker run --rm zenika/alpine-chrome \
     --no-sandbox --proxy-server=http://172.17.0.1:8101 \
     --force-webrtc-ip-handling-policy=disable_non_proxied_udp \
     --dump-dom https://api.ipify.org
   ```

   prints the same IP inside `<body>`. With Selenium:

   ```python
   from selenium import webdriver
   options = webdriver.ChromeOptions()
   options.add_argument("--headless=new")
   options.add_argument("--proxy-server=http://172.17.0.1:8101")
   options.add_argument("--force-webrtc-ip-handling-policy=disable_non_proxied_udp")
   driver = webdriver.Chrome(options=options)
   driver.get("https://api.ipify.org")
   print(driver.find_element("tag name", "body").text)  # the PC's IP
   ```

   And with `requests`: `requests.get(url, proxies={"https": "https://ID:SECRET@relay.example.com:8080", "http": "https://ID:SECRET@relay.example.com:8080"})`.
7. Back on the PC, `internet status` counts the bytes, and the relay's log has a line per stream.
8. Reconnection: restart the relay (`docker compose restart relay`), or put the PC to sleep for two minutes and wake it. Within a minute `internet status` is `ok` again and step 5 works, with nothing done on the PC.

   Or rpa-worker-selenium, which logs Chrome in by itself: `docker run --rm --shm-size 2g -e USE_XVFB=1 -e EGRESS_PROXY_URL=https://ID:SECRET@relay.example.com:8080 ghcr.io/nailtongomes/rpa-worker-selenium:latest python /app/egress_check.py` (`:latest-arm64` on ARM) checks Python, Chrome, SeleniumBase UC and Firefox.

On one Linux machine, `sudo bash tests/internet/local.sh target/release/shutup-and-run` runs steps 2, 5 (curl) and the reconnection against a local relay of TLS. It proves the path, not the IP: both ends have the same one. `sudo bash tests/internet/tls.sh` (CI, with a static binary) runs the relay by Docker Compose with a certificate from certbot, a PC with `sars://`, curl, requests, httpx and rpa-worker-selenium through the HTTPS proxy, refusals (wrong password, an untrusted certificate, the clear), a renewal read without a restart, and the PC back after the relay restarts.

## Risks and what is left out

The client accepted these in the contract; this is the list to point at.

- **The client's IP is on every request.** A site that blocks or reports the traffic blocks or reports the client's address. The client's ISP may forbid sharing the connection in its terms. Nothing here limits which sites are reached (no allowlist of destinations).
- **The relay sees what it carries.** TLS (0.2.46) ends at the relay: the operator's server reads each PC's id and password, the names of the sites and any plain-`http://` page, as it did; HTTPS sites stay encrypted end to end. A relay run with `--plain` sends all of that across the internet readable, on purpose and said: an observer could copy a password and use the client's connection.
- **The certificate is the one check of the relay.** A PC and the monitor trust the authorities Mozilla trusts (or a pin): whoever gets a certificate for the relay's name (the name's DNS, the Cloudflare token on the server, the server itself) can stand in for it. The Cloudflare token can edit the whole zone's DNS: limit it to that zone, keep `.env` at mode 600; a zone of its own for the relay narrows it further. A certificate that expires stops every PC and container: the renewal runs by itself, and the relay and the monitor say so 14 days before.
- **Without a PCs' token, the relay accepts any PC.** Anyone who finds port 7000 can connect a PC under an id that is not in use. They cannot take an id that is connected with another password, or was in the last 10 minutes, and a container only reaches a PC with its exact password. After a relay restart, the first to connect sets an id's password. The token closes that; with TLS it is required. A PCs' token that leaks lets someone join PCs, nothing more: it opens none of the operator's routes.
- **The proxy port is the client's connection.** With the password, anyone who reaches `8080` uses it, and the compose file publishes it for any address: the password (16 to 128 characters, random from the monitor or the PC) is the guard, and with TLS it crosses encrypted between a container and the relay. It is a fixed secret: one that leaks from a container's env or logs works until the operator changes it (a new line for that PC) or suspends the PC. The relay counts what usually means abuse (mail ports, many addresses on one PC, addresses trying passwords) and the operator suspends a PC; it blocks nothing by itself. An `--open` port needs no password and answers private addresses only. `--proxy-from` with a list closes the proxy to the rest.
- **The public invitation lets anyone lend a PC**, under an id of their choosing. Nobody uses it until the operator approves it. One that joins under the id of an invited PC that is offline takes that id until it leaves: the invited PC is refused (`id in use`), and containers get `407` (another password). The relay's log and `GET /pcs` (`public`) show it.
- **The operator's token opens the operator's routes**: the list, every PC's password (`GET /pcs/ID/secret`) and suspensions. It is in the monitor and the server's `.env` only, never in an invitation (0.2.46; before, the one token was in the private invitations too), and those routes never answer in the clear on a relay with a certificate.
- **Chrome may leak the datacenter's IP through WebRTC** (UDP is not carried). `--force-webrtc-ip-handling-policy=disable_non_proxied_udp` stops that. UDP and QUIC do not go through the PC.
- **The password is readable on the PC** (`internet.json`, the page, `internet credentials`). Anyone at the PC can read it, as they can the poll token.
- **A login of several PCs shares one password** among them: whoever has it uses any of them. And a stream moves to the next PC only when it starts, so a site that ties a session to one IP sees it change after a failover.
- **The relay knows each PC's address**, as any server knows who connects to it: its log and `GET /pcs` (`from`) show it to the operator, and the monitor shows it on the owner's PC.
- **The invitation line carries a PC's password and the PCs' token**: paste it on that machine only.
- **Chromium logs in to no proxy by itself.** A forwarder in the image (rpa-worker-selenium's `EGRESS_PROXY_URL`), Playwright, Puppeteer or SeleniumBase does it ([Chromium and Selenium](#chromium-and-selenium-the-proxys-login)); an `--open` port does on the relay's own server.
- **With `--login` the operator's backend holds every PC's password**, and the install line carries it in an environment variable of that PowerShell session. Keep it with the poll tokens, out of logs and tickets.

Left out on purpose: an allowlist of destinations, strong authentication (mTLS, certificates per PC, roles), several operators or tenants, billing, and balancing load between PCs (a login of several takes them in its order, the first that is there).

## Next, for security

In this order, each a small patch:

1. ~~TLS on the link~~: done, 0.2.46 ([TLS and certificates](#tls-and-certificates)), with the operator's token apart from the PCs'.
2. ~~A relay token~~: done, `relay --token-file` and `internet on --token`.
3. A password per container instead of per PC, issued by the relay, and the `--open` ports bound to one container's network.
4. ~~Per-PC streams at once on the relay~~: done, 140 (0.2.31). A list of destinations if the contract asks for one. (Bytes a day are limited on the PC: `--max-day`.)
5. Suspensions kept on the relay's disk (today in its memory, sent again by the monitor while the monitor runs), and the PC refusing a few more addresses of its own network (IPv6 forms that carry a private IPv4, its own public address). Proposed, not done: each a small patch when asked.
