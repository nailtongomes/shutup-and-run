# The monitor as a web panel (0.2.56)

The [monitor](SERVER.md#watching-from-your-pc-shutup-and-run-monitor) runs on your PC at `127.0.0.1:8789`. The web panel is the same monitor on a server of yours, behind your reverse proxy, so you open it from anywhere. You can also give a client a link that shows the jobs running on their one server.

- **You** sign in with one administrator's credential. You then get the whole monitor page: servers, relays, values, templates, push, cancel, and snapshot and restore. Two things are left out because a browser elsewhere cannot reach them: a job's screen, and the managed containers of your PC.
- **A client** opens a link that you make on `/web`. It shows one server's running jobs (job, key, image, phase, how long it has run, CPU, memory) and the log of each, refreshed every few seconds. It is read only. The link never shows the server's address or token, its metrics, the ended jobs, other servers, or anything else of the monitor. **Rotate** makes a new link, and the old one stops at the client's next request. **Revoke** ends the link.
- **Every visit is kept for 30 days** in `web-access.jsonl`, and listed under **Access** on `/web`. A visit is a sign-in (right or wrong), a sign-out, the page opened, every action you take, and a link opened, refused or rotated. Each line has the time, the address, the browser, who it was (`admin` or `link:ID`) and what was done. Nothing in that file is a credential, a cookie or a link's secret.

The screen is not in this release. You still take control of a job from the monitor on your PC. On the panel, the screen is planned behind a second name of its own, because noVNC's page comes from the job's container and must never share the panel's origin.

## Start it

On the machine with Caddy (or cloudflared), for example the relay's:

```bash
mkdir monitor && cd monitor
curl -fsSLO https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/examples/monitor/compose.yml
docker compose up -d
docker compose exec monitor /shutup-and-run monitor web-credential --dir /data
```

The last command prints the credential once. Keep it in your password manager. Only its SHA-256 is stored, in `web-admin.json`. Running the command again makes a new credential and ends every open session.

Then add your name to Caddy, as in [`examples/monitor/Caddyfile.example`](../examples/monitor/Caddyfile.example):

```
monitor.example.com {
	reverse_proxy 127.0.0.1:8789
}
```

Open `https://monitor.example.com/`, sign in, and choose **Restore snapshot** with the snapshot saved on your PC's monitor (**Save snapshot**, sealed with a password). Your servers, relays, values and templates come with it.

Through cloudflared, the tunnel's service is `http://localhost:8789` (or the container's name on a shared Docker network). Keep the original `Host`, which is cloudflared's default.

### What reaches what

- **Servers through your relay.** These are at `https://RELAY:7000/s/ID`, and are reached exactly as from your PC. If the relay runs on the same machine and cannot reach its own public address, give the relay's name the machine's address in the compose file: `extra_hosts: ["relay.example.com:host-gateway"]`.
- **Servers you reach by an address of your own network**, or through an SSH tunnel to `127.0.0.1`, do not answer from the panel's machine. Give them a reach first: in the monitor, **+ New server** makes the line, as described in [SERVER.md, "Through your relay"](SERVER.md#through-your-relay-no-domain-no-port-no-reverse-proxy-0250).

## A link for a client

On `/web` (the **Client links and access** link at the top of the page):

1. Choose the server, write the client's name, and set how many days the link lasts (`0` lasts until you rotate or revoke it).
2. Press **Make link**. Copy the link right away, because it is shown once: only its SHA-256 is kept, in `web-shares.json`.
3. Send it to the client.

When the client opens `https://monitor.example.com/v/SECRET`:

- The panel swaps the link for a cookie and sends the browser to `/view`, so the secret leaves the address bar and the history.
- If the client opens the link again later, from another device for example, it still works while it is valid.
- After a rotation, the client's open page says that the link is no longer valid.

If a server's jobs should be seen by only one client, that server gets one link. Showing only some `job_key`s is a later step.

## Security

- **Plain HTTP, never public.** The panel listens on plain HTTP and the compose file publishes it on `127.0.0.1` only. TLS is your proxy's job. Never publish the port on a public address.
- **Cookies.** Both cookies are `__Host-`, `Secure`, `HttpOnly` and `SameSite=Strict`.
  - The administrator's session is kept in memory. It lasts 12 hours, and a restart of the panel ends it.
  - A client's cookie is the link itself. Rotating or revoking the link ends it at the next request.
- **Writes come from the panel's own page only.** A POST is refused unless the browser says so with `Sec-Fetch-Site`, and its `Origin` names the host.
- **Locked page.** The page loads only its own scripts (CSP `'self'`, no CDN), and is never framed.
- **Wrong attempts.** After 10 wrong credentials or links from one address in 15 minutes, that address waits out the rest of the window (`429` with `Retry-After`).
- **The visitor's address.** It is the socket's address. When the socket comes from a trusted proxy, it is the last address in `X-Forwarded-For` that is not a trusted proxy.
  - `--trust private`, the default, trusts loopback and the private networks, where Caddy, cloudflared and Docker's gateway are.
  - You can give a comma list of addresses and networks instead, or `none`.
  - A visitor from the Internet cannot choose the address that is logged.
- **`/data` holds secrets.** It is mode 600 and holds `monitor.json` with your servers' tokens. Back it up like any secret. If someone took the volume, they would have what your PC's `monitor.json` gives: control of every server on the list. If someone got only the credential, they would get the same through the page. Keep the credential in a password manager, and make a new one if you suspect it leaked.

## How big

Sized with [`tests/monitor/web-load.py`](../tests/monitor/web-load.py), in [SIZING.md, "The web panel"](SIZING.md#the-web-panel). The compose file reserves 256 MiB and one CPU.

## Commands

```
shutup-and-run monitor web [--listen ADDRESS:PORT] [--dir DIR] [--trust LIST]
shutup-and-run monitor web-credential [--dir DIR]
```

Without Docker, the same binary runs it: `shutup-and-run monitor web --dir /var/lib/shutup-and-run-monitor`, as a service of yours behind the proxy. The data folder is the one `monitor.json` lives in.
