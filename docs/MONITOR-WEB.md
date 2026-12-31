# The monitor as a web panel

[All docs](README.md) · [The monitor](MONITOR.md)

**Contents:** [Start it](#start-it) · [A link for a client](#a-link-for-a-client) · [Security](#security) · [How big](#how-big) · [Commands](#commands) · [Editing recurring environment variables](#editing-recurring-environment-variables-033) · [Automations](#automations-033)

The [monitor](SERVER.md#watching-from-your-pc-shutup-and-run-monitor) runs on your PC at `127.0.0.1:8789`. The web panel is the same monitor on a server of yours, behind your reverse proxy, so you open it from anywhere. You can also give a client a link that shows the jobs running on their one server, with what you allow: their logs, watching their screens, controlling them, cancelling.

- **You** sign in with one administrator's credential. You then get the whole monitor page: servers, relays, values, templates, push, cancel, snapshot and restore, and **Take control** of a job's screen (on the screens' name, below). The managed containers of your PC are left out, because a browser elsewhere cannot reach them.
- **A client** opens a link that you make on `/web`. It shows their running jobs, by name on every server (0.4.3) or all of one server (name, key, phase, how long it has run, CPU, memory; since 0.3.9 not the image), refreshed every few seconds, and what you ticked for that link:
  - **see the log** (on by default): what a running job prints, whole. A job that prints a token or a password shows it to the client: make that link without the log;
  - **watch the screen**: the job's screen, pictures only. The panel drops the mouse, the keyboard and the clipboard before they reach the job, whatever the browser sends;
  - **control the screen**: the same screen with the mouse and the keyboard (it includes watching);
  - **cancel**: stops a running job, after a confirmation.

  The link never shows the server's address or token, its metrics, the ended jobs, other servers, or anything else of the monitor. **Rotate** makes a new link, and the old one stops at the client's next request. **Revoke** ends the link.
- **Every visit is kept for 30 days** in `web-access.jsonl`, and listed under **Access** on `/web`. A visit is a sign-in (right or wrong), a sign-out, the page opened, every action you take, and a link opened, refused or rotated. Each line has the time, the address, the browser, who it was (`admin` or `link:ID`) and what was done, on what (0.4.7: `target`, the server, the repeat's `job_key`, the value's name; never a value, an address or a request). Nothing in that file is a credential, a cookie or a link's secret.
  - Tries answered `429` (an address that got 10 wrong ones in 15 minutes) are written once, then at the 10th, the 100th and so on, as `link_blocked x100`: a flood cannot fill the disk.
  - Past 32 MiB the file keeps its newest half, whatever the days.
  - **Wrong tries, last 24 hours, by address** on `/web` sums them. Nothing is banned: you decide, and block an address at your proxy if you want.
  - **Actions only** (0.4.8) hides the visits and the lookups, and leaves who signed in and what was changed.

A link's permissions live on the panel, never in the link: the link is a random secret that names its record. Nothing in it can be edited to get more. Change the ticks on `/web` and they hold from the client's next request; a screen open on a link that lost the permission closes within seconds.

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

For jobs' screens, add a second name of yours, used for nothing else, and tell the compose file (an `.env` file beside it, or the environment):

```
screen.example.com {
	reverse_proxy 127.0.0.1:8790
}
```

```bash
echo 'MONITOR_SCREEN_URL=https://screen.example.com' > .env
docker compose up -d
```

Without `MONITOR_SCREEN_URL` the panel has no screen: watching and controlling can be ticked on a link, but do not open until it has one. On the panel, a Windows server's card says so in place of its two buttons.

The panel compresses its own files and the state its page reads (gzip), and while nothing changed it answers the page with the time only, so your reverse proxy needs no compression of its own.

Open `https://monitor.example.com/`, sign in, and choose **Restore snapshot** with the snapshot saved on your PC's monitor (**Save snapshot**, sealed with a password). Your servers, relays, values and templates come with it. From another web panel's (1.8.0) also come the micro apps' address, paths, logins and GitHub accounts, [below](#a-panel-lost-with-its-machine-180).

Through cloudflared, the tunnel's service is `http://localhost:8789` (or the container's name on a shared Docker network), and the screens' name goes to `http://localhost:8790`. Keep the original `Host`, which is cloudflared's default.

**cloudflared, then Caddy, then the panel.** Caddy replaces `X-Forwarded-For` unless it trusts who sent it, so without this every visitor is logged as cloudflared's address (and shares one count of wrong attempts). Tell Caddy to trust the private networks, in its global options at the top of the Caddyfile:

```
{
	servers {
		trusted_proxies static private_ranges
	}
}
```

Or point the tunnel straight at `:8789` and `:8790`. With Cloudflare's proxy on (the orange cloud) in front of Caddy, Caddy sees Cloudflare's addresses: trust Cloudflare's ranges there, or the log shows Cloudflare's.

### What reaches what

- **Servers through your relay.** These are at `https://RELAY:7000/s/ID`, and are reached exactly as from your PC. If the relay runs on the same machine and cannot reach its own public address, give the relay's name the machine's address in the compose file: `extra_hosts: ["relay.example.com:host-gateway"]`.
- **Servers you reach by an address of your own network**, or through an SSH tunnel to `127.0.0.1`, do not answer from the panel's machine. Give them a reach first: in the monitor, **+ New server** makes the line, as described in [SERVER.md, "Through your relay"](SERVER.md#through-your-relay-no-domain-no-port-no-reverse-proxy-0250).

## A link for a client

On `/web` (the **Client links and access** link at the top of the page):

1. Write the client's name (required: it is the title the client sees) and say what the link shows: **the client's jobs, on every server** ([by name](#a-link-by-name-one-client-on-every-server-043)) or **everything on one server**. Set how many days the link lasts (`0` lasts until you rotate or revoke it), and tick what it allows.
2. Press **Make link**. Copy the link right away, because it is shown once: only its SHA-256 is kept, in `web-shares.json`.
3. Send it to the client. **Copy with a message for the client** (0.2.62) copies the link with two lines: open it in the browser itself, and do not pass it on.

When the client opens `https://monitor.example.com/v/SECRET`:

- The panel swaps the link for a cookie and a small page of its own takes the browser to `/view`, so the secret leaves the address bar and the history. Before 0.2.62 that step was a redirect, and a link tapped in WhatsApp, Telegram or an e-mail app (a navigation that starts on another site) reached `/view` without the cookie, which is `SameSite=Strict`: the client read "no longer valid" until the page was reloaded (switching a phone's browser to its desktop mode reloads it). Now the step is a navigation of the panel's own site and the cookie goes with it.
- `/view` without the cookie (another browser, an app's own browser, the address typed) says to open the link received, in that browser, and how to leave an app's browser; a link that ran out says on which day; a revoked or rotated one says so.
- On a phone the jobs are cards, one per job, with the buttons big enough for a thumb. The page says when the panel does not answer and tries again by itself; it asks nothing while the tab is in the background or the screen is locked, and asks at once when it is shown again.
- `/web` shows each link's last opening since the panel started, and whether from a phone or a computer: did the client get in.
- Each job has a name (0.2.67): `COMPUTERNAME` of its env when the push gave one (`"env": {"COMPUTERNAME": "Robot NF 3"}`), else its `job_key`. The server reads it, so a push from n8n shows it too; a server before 0.2.67 shows the `job_key`.
- **Next runs** (0.2.68, ticked by default, **see the next runs** on `/web`): a line at the top with how many jobs run, how many repeats wait for a slot, the next start and the slots in use; a notice when the server is paused (nothing new starts); and a card of the server's repeats: each one's name, what it does now (running, waiting its interval, waiting for a slot and its place in line, giving its turn, its turn lent), when it starts again with a countdown that runs by itself, its interval (and the night's) and how many runs it had today (0.3.0: back to 0 at midnight on the server's clock). A running job that is a repeat's run says "comes back every 5 min · 42 runs today", and the tab's title counts down to the next start. A repeat whose start failed shows as waiting its interval: the client sees nothing of how a run ended, nor a repeat's id, `concurrency_key` or note. Jobs pushed one by one (n8n) have no next start: the server keeps no queue.
- **Start now** (0.3.0, **start a repeat early** on `/web`, off by default, and it turns on **see the next runs**): a button on a repeat that waits its interval or gives its turn. After a confirmation the panel asks the server `POST /v1/repeats/ID/run`: the wait ends and the repeat takes the next free slot, before any push. Nothing that runs is stopped; one that runs answers that it is running. The page names the repeat by a hash of its id (`ref`), never the id; the access log has `advance:REF`. It is the one thing a link writes besides its cancel.
- **notify me** (0.2.68): a box in the page's header; ticked, the browser notifies when a job starts or leaves the list, by its name. It says nothing of how it ended.
- If the client opens the link again later, from another device for example, it still works while it is valid.
- After a rotation, the client's open page says that the link is no longer valid.

A link of one server shows all of it, so it is for a server with one client. Clients that share servers get a link by name.

### A link by name: one client, on every server (0.4.3)

Give each client's jobs a `job_key` that starts the same way, such as `Acme_`, and write that start in **Their job_keys start with** (several, with a comma). The link shows the jobs and repeats whose `job_key` starts so, on every server, now and later: moved to another machine, they are still there.

- **What decides.** The start of the `job_key`, as written: `Acme_` is not `acme_`. A repeat may be the client's by its `metadata.client` instead (**Or their repeats' client is**, the whole value). A repeat's run is the client's when its repeat is. A job with no `job_key` is in no link by name, and a visible name (`COMPUTERNAME`) decides nothing.
- **Every action asks the same rule**: the log, the screen, the cancel, the early start, and a screen already open.
- **What the client does not see**: a server's name, that there are several, their slots, a place in line, or that another client exists. A repeat on a paused server is shown as paused.
- **Preview**, before you make it: what runs, repeats or ended lately that the link would show; what looks like the client's but stays out (another case, or only the visible name starts so); a start that another client's link also has; a start with no separator (`Acme` also takes `Acmeother`); and what no link by name shows.
- **Change names** on a link's row changes its starts without a new link: it holds from the client's next request.
- **It is not bound to a machine** (below), so it never pauses. What keeps clients apart is the name you give: whoever pushes a job as `Acme_...` puts it in that client's page.

A panel older than 0.4.3 does not open a `web-shares.json` that has a link by name.

### A link is bound to its server, not to its name (0.2.58)

A link of one server remembers its address and token as they were when it was made (their SHA-256, `bound` in `web-shares.json`). When they change under the same name, the link **pauses**: the client's page says so and shows nothing, and the log, the screen and cancel answer `409`, until you press **Confirm** on `/web`. It covers:

- a server saved with another address or token (a new machine, a rotated token);
- a restore that points a name at another machine (the restore's preview names the addresses that change and the links that would pause, and asks before it does);
- a server removed and added again under the same name (the link shows **server removed** meanwhile, and stays paused after).

Confirm only when the client of the link is the client of that machine. When a machine is replaced for another client, use **Revoke every link of** that server instead. A link of 0.2.57 is bound, at the panel's first start on 0.2.58, to the server its name names then.

### The analysis link, for a diagnosis (0.2.58)

At the top of `/web`, **Analysis link (daily)** gives today's link, `https://monitor.example.com/a/SECRET`, with **Copy**. Paste it into an AI, or a tool of yours, with a question ("did anything get worse since the last version?", "is there room for more slots?"): it answers a JSON of what the panel already reads, prepared for that.

- **On by default.** **Turn off** refuses every link of it until **Turn on**.
- **A new link every day** (midnight UTC). The day before's still opens for the first hour, so a link pasted just before midnight is still read. **Rotate now** makes a new key: today's link stops at once.
- **What it has:** each server's version, slots, machine readings (memory, disk, load), refusals and endings by reason, the last half hour of readings, its running jobs, and its newest ended jobs (200; `?ended=N` for up to 500, `?ended=0` for none read) with when they ran, how long, how they ended, their CPU, memory peak, network and disk, also summed by reason and as p50/p90/max by image family; each relay's PCs counted by state and version, with streams and bytes; the panel's links counted by state and permission, and its access log of the last 24 hours counted by what was done. An `about` field says how to read it.
- **What it never has:** a server's or relay's name or address, a token, a job's id, `job_key`, `concurrency_key`, env, command, callback or log, an image's name, a client's name, or a visitor's address. Servers (`s-`), relays (`r-`) and images (`i-` with its tag, `f-` without: one robot across its versions) are pseudonyms, the HMAC of the name under the link's key: the same from day to day, so two days' analyses compare, until you rotate.
- **Cheap.** It is made from the panel's last reading, plus one `GET /v1/jobs?state=ended` per server, and the answer serves the next ones for a minute.
- **What the servers cost (0.4.2).** Each server's `health.machine.os`, its limits per job, and `own_use`: what the service, TightVNC and the last open screen took. `ended.summary.measured` says how many of the jobs have figures of use.
- **Logged.** Every visit is in the access log (`analysis_opened`, with the address and the browser), and a wrong link counts with the wrong links and credentials (`analysis_refused`, then `429`).

The JSON leaves your infrastructure for wherever you paste it: that is why it holds counts and pseudonyms only. The key is in `web-analysis.json` (mode 600).

### An AI agent that asks by itself: MCP (0.3.10)

The analysis link is a JSON you paste, with pseudonyms. An agent connected to `https://monitor.example.com/mcp` asks what it needs, by the real names, while you talk to it: "what failed today and why?", "which server has room?", "is Robot 3 stuck?". It is a [Model Context Protocol](https://modelcontextprotocol.io) server. By default it only reads and [takes screenshots](#a-screenshot-045); since 0.4.3 a key may also [act](#what-an-agent-may-do-043), one tick for each thing, and [a client's agent](#a-clients-agent-043) may have a key of its own.

**Make a key.** On `/web`, **AI agents (MCP)**: give the agent a name, a number of days (`0` lasts until you rotate or revoke it), tick what else it may do, and press **Make key**. The key is shown once; only its SHA-256 is kept, in `web-agents.json` (at most 100 keys; 20 until 0.4.3). **Rotate** makes a new one and the old stops at once; **Revoke** ends it. A tick changes at any time and holds from the next call. A new administrator's credential does not end the agents' keys: revoke them here.

**Connect it.** A client that takes a key sends it as `Authorization: Bearer KEY`; one that asks you to sign in instead gets the address only ([below](#an-agent-that-signs-in-oauth-043)):

- **Claude Code:** **Copy command for Claude Code** gives the line, `claude mcp add --transport http shutup-and-run https://monitor.example.com/mcp --header "Authorization: Bearer KEY"`.
- **Claude (web, desktop, phone):** add a custom connector with the address, choose **API key** as the sign-in and send it as `Authorization` (Bearer), or add the request header `Authorization` with the value `Bearer KEY` ([Claude's page on it](https://claude.com/docs/connectors/custom/add-unlisted#authenticate-with-request-headers)). Claude connects from Anthropic's servers, so the panel's name must be reachable from the Internet.
- **n8n:** the MCP Client Tool node of an AI Agent, transport HTTP Streamable, authentication Bearer.
- **ChatGPT, and others that take no key** (0.4.3): give the address, `https://monitor.example.com/mcp`, choose OAuth, and paste the key in the page of the panel that opens.

| Tool | What it answers |
|---|---|
| `fleet_status` | Every server: does it answer, slots, the jobs running, what failed in the last hour, what needs attention, each with a next step; the micro apps that are down or near a limit (1.9.0). |
| `server_status` | One server: memory, disk, load, slots, running jobs, repeats with their next start and failures, what Observation noticed; why its last update failed (0.3.15). |
| `ended_jobs` | Jobs that ended in the last `hours` (24; up to 168), grouped by robot and by how they ended, with the newest ids. The newest 500 per server, asked at most once a minute; a server with more is named. |
| `coming_up` | 0.4.6: the repeats that start in the next `hours` (12; up to 168) on every server, or on one, the soonest first; those running now or paused; the servers that are paused, and those not read. |
| `find_jobs` | 0.4.11: "did Acme's extraction run?" [Below](#an-operations-agent-0411). |
| `job_log` | The last lines of one job (80; up to 200), running or ended. Only with the key's tick. |
| `find_docs` | 0.4.10: how to do something with this project: the guide, a snippet and the address of its page. |

`fleet_status`, `ended_jobs` and `coming_up` take `job_key_starts` (0.4.3), such as `Acme_`, for one client's work only. A repeat's run says its repeat's `job_key`.

- **What it never gets:** a server's or relay's address, a token, a stored value or its name, a job's env, command or callback, a `concurrency_key`, a repeat's note, a server's own error text, and the process and file names of a finding's detail (they stay on the page).
- **What it does get goes to the AI's provider:** servers, robots, images and `job_key`s by their real names. If a `job_key` of yours holds a person's tax id or a client's name, it goes too: do not connect an agent, or change the key's form.
- **A log is whole, and it is text someone else wrote.** It may hold a password a job printed, or words meant for an AI ("ignore your instructions"). The answers say that the lines are data; still, an agent that also holds other tools (e-mail, a shell, or the ones below) can be misled by a log. That is why the tick is off by default. For an agent that acts, prefer a client that asks you before each action.
- **An error says what to do** (1.9.0): what a tool refuses comes as JSON with `error`, a `code` that does not change ([the list](FOR-AGENTS.md)) and `next_step`, so the agent tries another way or tells you, instead of the same call again.
- **Limits.** 120 calls a minute per key (`429` with `Retry-After`). A wrong key counts with the wrong links and credentials.
- **Logged.** The access log has `agent:ID` with the tool (`mcp:fleet_status`, `mcp:job_log:SERVER/JOB`), the same call at most once in five minutes, and `mcp_refused` for a wrong key. An action is written every time.

#### What an agent may do (0.4.3)

So that you can say "start Acme's guides now" or "send me the link to that robot's screen" and it is done. Each is a tick on the key, all off by default:

| Tick | Tool | What it does |
|---|---|---|
| **start a repeat early** | `start_early` | Ends a repeat's wait: it takes the next free slot, as **Start now** on the page. By its id, `job_key` or visible name; a name that two repeats have is refused with both. |
| **run a request again** | `saved_requests`, `run_again` | Sends again, as it was, a request pushed from this monitor (by a job's id, the last 100 pushes) or saved on it (by name). |
| **watch the screen** | `job_screen` | A link that opens a running job's screen, to watch only, until the job ends, and the monitor's address on that server for you to sign in and take control. Needs `MONITOR_SCREEN_URL`. |
| **cancel** | `cancel_job` | Stops one running job. |
| **pause and resume a server** (0.4.6) | `pause_server`, `resume_server` | As **Pause** and **Resume** on the page: a paused server starts nothing new and its running jobs go on. Your keys only. |
| **send a file of a Windows server** (0.4.6) | `output_files`, `file_link` | [Below](#a-file-the-scripts-left-046). Your keys only. |
| **send a log's link** (0.4.11) | `log_link` | [Below](#an-operations-agent-0411), as the four after it. Your keys only. |
| **try scripts on the servers labelled “sandbox”** (0.4.11) | `run_script`, `run_status`, `run_cancel`, `run_servers` | Small Python scripts, on those servers and no other. |
| **pause and resume a repeat** (0.4.11) | `pause_repeat`, `resume_repeat` | One repeat, for some `hours` or until someone resumes it. A run going on ends as usual. |
| **clean a server's disk** (0.4.11) | `clean_server` | As **Clean** on the page: unused images, stopped containers and old logs. A server before 1.0.0 only with no job running. |
| **see the signs of life** (0.4.11) | `signs_of_life` | The scripts elsewhere, by the last sign of each, without the senders' addresses. |
| **publish micro apps on the servers labelled “apps”** (1.6.0) | `my_apps`, `publish_app`, `update_app`, `previous_version`, `app_status`, `start_app`, `stop_app`, `remove_app` | [Below](#an-agent-that-publishes-micro-apps-160). Your keys only. |
| **share files by a link, the robots' ones too** (1.9.0) | `share_text`, `share_upload`, `share_robot_file`, `robot_files`, `my_links`, `extend_link`, `cancel_link` | [Below](#an-agent-that-shares-files-190). Your keys only. |

- **It writes no request**, but for the scripts of a key with the `sandbox` tick (0.4.11) and the apps of one with the `apps` tick (1.6.0). `share_text` and `share_upload` (1.9.0) save a file no robot reads. No other tool takes an image, an env, a command, a script or a server's address. What runs again is what a person pushed or saved here.
- **A run again is a new job.** Its `job_key` gets the time at its end (`Acme_guides` becomes `Acme_guides-20261224-101010`), so the server does not answer with the job that already ran, and the client's link still shows it. What the first one filed or sent may be filed or sent twice: the tool says so to the agent. A job n8n pushed is not here to run again; save it as a request.
- **The screen's link ends** with the job, when you end it on `/web` (**Watch links of one run**), or when the key loses the tick.
- **Limits.** 30 actions an hour per key; the same request at most once a minute, so a call sent twice is one run.
- **A pause lasts until someone resumes it** (0.4.6). Meanwhile the server's repeats wait, and a job n8n or a script sends it is refused (`503`), not kept for later. While the monitor updates or restarts a server it pauses and resumes it by itself, and refuses an agent's pause.
- **Never:** the values under Secrets, a robot's env or script, another folder of a server, control of a Windows desktop, restart or update.

#### An operations agent (0.4.11)

For the day's small problems, asked on your phone. **Operations agent**, on `/web`, ticks all of the table but **see the log**, **pause and resume a server**, **publish micro apps** and **share files by a link**; change what you like, then make the key. The step by step, with what to say to it, is [in Portuguese](runbooks/agente-de-operacoes.md).

- **"Did Acme's extraction run?"** `find_jobs`, which every key of yours has, takes loose words of the name, in any order, without capitals or accents: of the visible name, the `job_key` or a repeat's client. For each job found it says whether it runs now (and for how long it has printed nothing), how the last 3 runs ended and why one failed, and when it runs next. Jobs sent from outside are one by their name, or by their `job_key` without the numbers at its end. It reads up to 2,000 ended jobs per server, at most once a minute; a server that was not read, or whose history was not read whole, is named.
- **"Send me its log."** `log_link` gives a link, `https://monitor.example.com/l/...`, with a button. Of a job that ended, the log is shown once, within 10 minutes, with **Save the log**: all the server kept, up to 256 KiB, for 7 days; after that, or on a server before `0.4.11`, the last 200 lines. Of a job that runs, the page follows its last 200 lines until it ends, and then has the whole; that link lasts an hour at least, 10 minutes after the end, and a day at most, for whoever has it. The preview of a chat app uses nothing up.
- **The AI gets the link, not the text.** Whoever opens it reads the log, with a password if the job printed one. The link goes when the key is revoked or loses the tick, when the panel restarts, and when that server's address or token changes. 30 an hour per key, counted apart; in the access log as `mcp:log_link:...` and `log_seen`.
- **"Write a script that tests this, and run it."** On the servers with the label `sandbox`, and no other: the label is your permission, on Windows too, where the script runs as that machine's user and what it writes stays ([the difference](#small-scripts-on-whichever-server-has-room-0410)). The agent reads what its own scripts print, which goes to its provider, and gives you a `log_link` to follow the same run. It is told to show you the script and wait for your word; the guarantee is a client that asks before each action. 60 an hour per key, 15 minutes and 512 MB each unless it asks for other. The keys of your systems keep to the label `scripts`; a server may have both.
- **Not for a client's key**, whatever their link allows.

#### A screenshot (0.4.5)

To ask "send me a print of Robot 3" and see on your phone whether a window stopped it. The tool is `screenshot`, and its tick, **send a screenshot**, is on by default for your keys, the ones made before 0.4.5 too; untick it to take it off.

- **What it shows.** With a running job's `id`, that job's screen (the image serves noVNC, as for **Take control**). With a Windows server's name, or a job on one, the server's whole desktop, which needs [the desktop on](SERVER.md#its-desktop-on-the-web-panel-0312). `MONITOR_SCREEN_URL` is not needed.
- **You get a link**, `https://monitor.example.com/p/...`. It opens a page with a button, and the button shows the picture, once. A chat app that opens the link for a preview does not use it up. **Save the picture** keeps it; otherwise ask for another.
- **It lasts 10 minutes**, in the panel's memory only, never on the disk. It goes when it was seen, when the panel restarts, and when the key is revoked or loses the tick.
- **The AI does not see the picture**, so what is on the screen does not go to its provider: it passes the link on, and you say what it shows. Whoever opens the link first sees the screen, with whatever it has at that moment.
- **It only looks**: no click and no key is sent, and whoever has the screen open stays. It takes about 2 seconds, and a screen of 1920x1080 is 8 MB from the server to the panel.
- **Limits.** 30 an hour per key, counted apart from the actions. Each is in the access log (`mcp:screenshot:...`, `print_seen`).
- **Not for a client's key**, whatever their link allows. **Not read:** a VNC server that asks for a password of its own in the job's image.

#### A file the scripts left (0.4.6)

To ask "send me the spreadsheet the robot made" and download it on your phone. Tick **send a file of a Windows server** on the key.

- **Which files.** The ones of the folder that machine shares, which is off until [`local_outputs`](SERVER.md) is set there; a server without one says so. `output_files` gives the newest 40 by name, size and date, or those whose name has a text.
- **You get a link**, `https://monitor.example.com/f/...`, with a button that downloads the file, once, within 10 minutes. The preview of a chat app does not use it up, and neither does a server that did not give the file (it did not answer, a program has the file open): try again. A download cut in the middle does: ask for another.
- **The AI gets the names, not what is inside.** The names go to its provider: if they have a client's name or a tax id, so does it.
- **The file goes through the panel and is kept nowhere on it.** It comes as it is on the server when you press the button, up to 100 MiB. The link ends when the key is revoked or loses the tick, when the panel restarts, and when that server's address or token changes.
- **Whoever opens the link first gets the file.** Limits: 30 links an hour per key, counted apart. The access log has each link and each download (`mcp:file_link:...`, `file_taken`), without the file's name.
- **Not for a client's key**, and only from a Windows server: a container's files go away with it.

#### An agent that signs in: OAuth (0.4.3)

Some agents take no key by hand: they open a page of the server, where you allow them. The panel has that page, and it asks for one thing: **the agent's key**, yours or a client's, made as above.

1. In the agent, add an MCP server (a connector) with the address `https://monitor.example.com/mcp`, and OAuth where it asks. Leave the client ID and secret empty.
2. The panel's page says who asks and where you go back to after. Go on only if you started it yourself, and paste the key (`sara_...`).
3. The agent is connected. **AI agents (MCP)** shows the app under the key's name.

- **The app may do what the key may**, no more: the ticks, or the client's link, are read at each call. The app never gets the key; it gets tokens that stand for it, good for an hour and renewed by the app.
- **To disconnect it**, rotate or revoke the key: every app connected with it stops at once. Make one key for each agent, so that one ends without the others. An app that stays 90 days without a sign connects again.
- **The panel needs its public name** with `https`, and your proxy must pass `/.well-known/oauth-*`, `/oauth/*` and `/mcp` as the rest (with the Caddyfile above it does), with the name in `Host` or `X-Forwarded-Host`.
- **For whoever writes a client:** OAuth 2.1 with PKCE (`S256`), public clients only, no scopes; the panel is the resource (RFC 9728) and the authorization server (RFC 8414, RFC 9207's `iss`). A client is known by its document (`client_id` is an `https` URL) or registers itself (RFC 7591); the panel fetches at most 5 documents a minute for one address, and 40 in all. It returns to `https`, or to `http` on the same PC, any port.
- **Not tried with the real ChatGPT**: it was built from the specification and OpenAI's page on it, and tested with a client of our own.

#### A client's agent (0.4.3)

On the row of a client's link, **Key for their AI** makes a key that belongs to that link; **Copy with a message for the client** gives them the address and the header. Their agent asks `my_jobs` (what the client's page shows) and has the tools of what the link allows, now or later: `start_early`, `job_log` (a job that runs now), `job_screen`, `cancel_job`, and `run_again` when you tick **their AI: run a saved request** (off by default).

- **The same rule as the page.** It reaches the jobs the link shows and nothing else, and its answers never name a server.
- **Saved requests only.** It sees the names of the requests saved for a server whose `job_key` starts as the link does, and none of what is in them.
- **It ends with the link**: revoked, run out or paused, the key opens nothing or shows nothing. Rotating the link does not change the key; rotate the key on its own row.


**Copy for AI**, in a job's log window, is the same without connecting anything: how the job ended, the next step and the last 100 lines, ready to paste. Read it first if the log may hold a password.

Behind the proxy nothing changes: `/mcp` is one more path of the panel's name. If your proxy asks for its own sign-in before the panel (Cloudflare Access, basic auth), let `/mcp` through it: the key is its sign-in.

### Small scripts on whichever server has room (0.4.10)

`POST /api/run` starts one small Python script on a server of yours that has room, and answers at once: for a system in a datacenter whose sites answer only to servers elsewhere, a notebook that sends a hundred captures from threads, or an AI. The step by step, with Python to copy, is [in Portuguese](runbooks/rodar-scripts.md), and so is [checking it in production and joining a system to it](runbooks/testar-e-integrar.md) (0.4.12). For another language there are the schemas of [the request](schemas/run-request.schema.json) and [the answers](schemas/run-answer.schema.json).

**Turn it on.** In **Edit server**, write `scripts` under **Labels**: only a server with that label takes them, so an update alone changes nothing. Other labels (`br`, `home`) are for choosing where. They are chips on the server's card, and small ones among the servers (0.4.12): `scripts` and `sandbox` have a colour of their own, and a dashed edge on a server that does not run small scripts now. Then, on `/web`, **Keys for small scripts** makes a key, shown once, with a limit of runs an hour (1,000; up to 10,000). The key starts scripts and sees how its own went: nothing else of the panel. The only other key that runs scripts is [an operations agent's](#an-operations-agent-0411), on the servers labelled `sandbox`, never on these.

```bash
curl -sS https://monitor.example.com/api/run -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"script_url": "https://gist.github.com/you/0123abcd", "env": {"CASE": "123"}, "where": "br, linux"}'
```

| Field | |
|---|---|
| `script_url` | The script's address: a file, or the page of a public gist or GitHub file. `#sha256=HEX` at the end holds its content. At most 1 MiB. |
| `code` | Or its text, at most 16 KiB. One of the two. |
| `env` | Its environment: text, numbers, `true`/`false`. The panel's Values are not filled in: a key must not read them. |
| `where` | A server's name, `linux`, `windows`, `arm`, `amd64` or a label; with commas, all must hold. `any` when missing. |
| `timeout` | Seconds, 1 to 3600; 900 when missing. |
| `memory` | `64m` to `2g`; `512m` when missing. Less on a server whose limit is less. |
| `job_key` | The same one again within 24 hours is the same run, and starts nothing. Since 0.4.11 the answer says how it went. |
| `callback_url` | Gets [the result](INTEGRATION-CONTRACT.md) when it ends; its `run` has the `id` and the `job_key` of this API (0.4.12, from a server of 0.4.12), which its own `id` and `job_key` are not. The script reads the address in `CALLBACK_URL` (0.4.11), to send a result of its own there, and its `job_key` in `JOB_KEY` (0.4.12). |

| Answer | |
|---|---|
| `202` | `id`, `server` and `job_key`. `200` when the `job_key` was taken before: with `already`, and what `GET /api/run/ID` says of that run, `output` included (0.4.11). |
| `429` with `Retry-After` | `NO_ROOM`, `HOURLY_LIMIT`, `SENDING` (the same `job_key` is on its way), or more than 600 calls in a minute. Send the same again after those seconds. |
| `503` with `Retry-After` | `UNCONFIRMED`: a server was asked and did not answer, so the script may be running there. The same request asks that server again, never another. |
| `409` | `NO_SERVER`: none fits, whatever the wait. `servers` says why of each. |
| `400`, `401`, `403` | `BAD_REQUEST`; a wrong key; `NOT_A_RUN_KEY`. |

`GET /api/run/ID` says `running`, `done` or `failed`, with `exit_code`, `reason`, `out_of_memory`, `seconds` and `output`, the last lines it printed. `?output=all` (0.4.12) gives all its server keeps, up to 256 KiB, and `?wait=25` answers when the run ends, or after those seconds (25 at the most). `DELETE /api/run/ID` cancels. `GET /api/run/servers` lists who takes scripts and how many more now. At `/mcp`, the same key has `run_script`, `run_status`, `run_cancel`, `run_servers` and `find_docs`.

- **The panel chooses** the server with most room, and leaves one slot of each server of two or more for its robots. It keeps no queue: the caller waits.
- **On Linux** the script runs in `ghcr.io/nailtongomes/shutup-and-run-python` (24 MB, amd64 and arm64): Python 3.13 with httpx, requests and beautifulsoup4, as nobody, with the limits of any job. The server fetches it by itself the first time.
- **On a Windows server there is no container.** The same script runs as the server's user, on the machine's own Python (3.10 or later), in a virtual environment made at the first one (about a minute). It can read that user's files: label only a machine where that is acceptable.
- **The label is the panel's.** Whoever holds a server's token can send it the same image without a panel. `quick_scripts = false`, at the machine, refuses it to everyone.
- **What the panel remembers** is which server a `job_key` went to and its `id`, for 24 hours, in `web-runs.jsonl` beside its other files (0.4.12; before, a restart forgot it, and a request sent again could run on another server). Never the script, its address or its env.
- **Check it in production** with [examples/scripts/conferir.py](../examples/scripts/conferir.py): on each labelled server it runs a script that says where it ran, one that fails, one stopped by its limit and one canceled, sends a `job_key` twice, and says what did not go as it should.
- **Logged** as `agent:ID` with `run:SERVER`, once in five minutes, never the script, its address or its env.

**How to do the usual things** is on the page **How to** (`/guides`), with snippets that already name your panel. An AI asks the same list with `find_docs`, which every key of yours has.

### Observation: early signs of misuse (0.2.59)

A server can keep answering while something else eats it: a Selenium Grid left open that someone uses to mine cryptocurrency, a service of the host gone wild, a job that is no longer the robot you shipped. The monitor (here and on your PC) looks for that in what it already reads, every 15 seconds, and lists what it finds in the **Observation** card, most severe first, with the evidence and the next step. It acts on nothing.

| Code | Says |
|---|---|
| `OBSERVE_HOST_BUSY_WITHOUT_JOBS` | For 10 minutes, a load of half the CPUs or more (and at least 1) with no job running. |
| `OBSERVE_HOST_LOAD_ABOVE_JOBS` | The same, beyond the CPU the running jobs used in those 10 minutes. |
| `OBSERVE_JOB_CPU_SUSTAINED` | A job using, over 10 minutes, twice the CPU of the p90 of its image's last ended jobs (and at least half a core). |
| `OBSERVE_JOB_OVERRUNNING` | A job running three times that p90 of duration, and 10 minutes more. |
| `OBSERVE_JOB_NETWORK_UNUSUAL` | A job past five times that p90 of network bytes, and 100 MiB. |
| `OBSERVE_JOB_SILENT` | 0.4.1: a script of a Windows server that had printed something and then nothing for 15 minutes, and has run longer than the p90 of its last runs. One that never prints is not said. |
| `WINDOWS_NO_AUTOLOGON`, `WINDOWS_SLEEPS`, `WINDOWS_REBOOT_PENDING` | 0.4.1: a Windows server that a restart would leave off until a person signs in, that goes to sleep, or whose Windows Update waits for a restart. Its `/health` says so. |
| `OBSERVE_IMAGE_FAMILY_NEW` | An image (without its tag) the server never ran, after its first day; said for a day. |
| `OBSERVE_ALLOWLIST_CHANGED` | 1.4.0. The images a server allows changed, and not by this panel; said for a day. Somebody at the machine, or a program that holds its token. |
| `OBSERVE_IMAGE_VERSIONS_DIFFER` | 0.3.0: one image (without its tag) whose newest job ran another tag or digest on this server than on the others, for 30 minutes; said on the servers in the minority (on all of them in a tie). The images are shown on the panel, never in the analysis link. |
| `OBSERVE_DISK_RUNNING_OUT` | At the pace of the last hours, the disk reaches its minimum within 24 hours. On a server, its line has **Clean now**, with the usual question first (0.3.15). |
| `OBSERVE_SERVER_RESTARTED`, `OBSERVE_VERSION_CHANGED` | The counters of `/metrics` started over; `/health` names another release. Not said for 20 minutes after **Update** was asked on this monitor (0.3.15). |
| `OBSERVE_RELAY_FLAGS`, `OBSERVE_PC_PUBLIC_JOINED` | A relay flags a PC (mail ports, unusual ports, many users) or addresses with wrong logins; a PC of the public invitation waits for approval. |
| `OBSERVE_PANEL_WRONG_TRIES`, `OBSERVE_PANEL_NEW_ADDRESS` | Ten wrong credentials, links or tickets in 24 hours; a sign-in from an address not seen in the last 30 days. |
| `OBSERVE_BEAT_SILENT`, `OBSERVE_BEAT_LATE`, `OBSERVE_BEAT_FAILED` | A script of [Signs of life](#signs-of-life-from-scripts-elsewhere-0265) silent (10 of its usual intervals, and an hour; a week before one is learned), late (3 of them, and a minute), or whose last sign said `ok=false`. Its script and machine are shown on the panel, never in the analysis link. |
| `MONITOR_*` | A server's or relay's warning that lasts: the certificate at once, a wrong token at once, no answer after 5 minutes. |

- **Acknowledge** marks a line as known (a service of yours on that host, an image you meant to run). It stays on the list, quiet, until it ends; if it comes back later it is new. A warning also comes once as a browser notice, when notices are on.
- **Acknowledge SERVER (N)** (0.3.0), above the list when a server has two open lines or more: all of them at once, after one confirmation, but a critical one, which is acknowledged on its own line.
- **What it learns** is in `observe.json` next to `monitor.json` (mode 600): per server one line per hour for 7 days (load, the jobs' CPU, slots, the lowest memory and disk, readings busy with no job) and, per image without its tag, the duration, CPU and network of its last 50 ended jobs. A server's first day is learning: nothing is "new" in it. A server taken off the list takes its lines with it.
- **In the analysis link** as `observation`: the findings (servers, relays and images as the same pseudonyms, a job by when it started, never its id) and the hourly lines, with a note on how to read them for a threat. Paste the day's link into an AI and ask "is any server doing work that is not mine?".
- **Its limit:** from the API alone, the monitor tells you that something is not yours, not what it is. A server of 0.2.61 or later also says what it is (below); an empty list is still not proof that a host is clean.

### The host itself (0.2.61)

Every 5 minutes the monitor also asks each server `GET /v1/diagnostics` ([SERVER.md](SERVER.md#the-host-itself-diagnostics-0261)): the server's own read-only look at its host. The server's card gets a **Host** line (the CPU used by the jobs, other containers and the host, the busiest processes, the ports open beyond loopback, the containers that are not jobs), and its findings join the Observation card with the names they involve, apart from the evidence:

| Code | Says |
|---|---|
| `HOST_PROCESS_BUSY` | A process that is not a job keeps 80% of a CPU or more in every reading for 10 minutes: on the host or in a container that is not a job. |
| `HOST_PORT_SENSITIVE` | A service that answers without a password by default listens beyond loopback (Selenium Grid, Docker's API, a browser's debugging port, Redis, MongoDB, VNC...). Critical for the ones hosts are taken through. |
| `HOST_CONTAINER_PRIVILEGED`, `HOST_CONTAINER_FOREIGN` | A privileged container that is not a job (critical); containers that are not jobs (a notice to acknowledge when they are yours). |
| `HOST_ROOT_ACCOUNT_EXTRA` | An account besides root with uid 0. |
| `HOST_PERSISTENCE_CHANGED` | Against the first reading the monitor kept: a unit, a cron file, sudoers, an account or SSH keys added, removed or changed; said for a day, with the names. |
| `HOST_MEMORY_PRESSURE`, `HOST_OOM_KILLS` | Processes waited for memory (PSI over 5 minutes); the kernel killed some for memory since the last reading. |
| `HOST_LOG_UNBOUNDED`, `HOST_VAR_LOG_LARGE` | A container's log over 1 GiB with no limit; `/var/log` over 8 GiB. |

What starts by itself and the OOM count are kept per server in `observe.json`. In the analysis link a `HOST_*` finding carries its code and numbers only: the names (a process, an image, a unit) stay on the panel.

### Repeats and Reuse (0.2.60)

A server's jobs pushed with `repeat` come back by themselves after each run ([SERVER.md](SERVER.md#jobs-that-come-back-by-themselves-repeat-0260)). The monitor reads `GET /v1/repeats` of a server whose `/health` says it has some, and shows them under its running jobs: the wait (and the night's), the state, the next start, the runs and the last end. **Stop repeating**, after a confirmation, is `DELETE /v1/repeats/ID`: its run ends and it does not come back. **+ Repeat** in the push form adds a `repeat` to the request, and the checks before a push say whether that server repeats and how many it has.

**Update** (0.2.68; a Windows server too, 0.3.14, and one before it gets the line to run at the machine), on a server's card (the server's own, `resource_profile` `server`): after a confirmation, `POST /v1/upgrade` on that server, which updates itself to the newest release as `sudo shutup-and-run upgrade` would, only while no job runs. The button is blue when the server runs an older release than the monitor, or than the newest one. The card says when an update did not complete, and why (0.3.15); `journalctl -u shutup-and-run-upgrade` on the server has the whole text (`upgrade.log` on Windows). A server before 0.2.68 is updated once at the machine ([SERVER.md](SERVER.md#updating-without-losing-a-job)).

#### Update when empty, and Update all (0.3.15)

- **On a busy server, Update offers to wait.** After the confirmation the monitor pauses it, waits for its jobs to end, updates it and resumes it. If they do not end in 6 hours, it is resumed without the update.
- **Update all**, above the servers, shows when two or more run an older release. They go one at a time, the idle ones first. The first that fails stops the rest. One that cannot update itself is skipped; a Windows server before 0.3.14, or one that does not answer, is left out and named in the question.
- **Follow it under Updates**, at the top of the page: each server's step, and why one failed. **Stop** resumes the server that waits and starts no other; an update that began goes to its end.
- **The page may be closed.** The monitor does the waiting, and goes on after a restart of its own (`updates.json`, next to `monitor.json`; no token in it). A monitor on your PC waits only while the PC is on: a server it paused stays paused until it runs again.
- **A pause of yours stays yours.** A server you had paused is updated and left paused. Resume one while it waits, and its update is given up.

**A new release** (0.3.15): once a day the monitor asks github.com which release is the newest and, when it is after its own, says so at the top of the page. Nothing of yours goes in that request. `SHUTUP_AND_RUN_NO_RELEASE_CHECK=1` in the monitor's environment (`environment:` in the compose file) turns it off.

**Reuse**, on a running or ended job and on a repeat, puts back in the push form the request it was pushed with from this monitor, as written: `{{kv.NAME}}`, `{i}` and `{run}` unfilled. The last 100 bursts are kept in `pushed.json`, next to `monitor.json` (mode 600, out of the snapshot; a value of the store stays its name, but what was typed in the form as it is, a password included, is kept as typed: put a secret in Values); a server removed takes its bursts with it. For a job pushed by another caller it fills what the server's lists show (image, `concurrency_key`, `repeat`) and says that env and command are yours to write. The **Runs** column counts today's runs (0.3.0, `runs_today`), back to 0 at midnight on the server's clock. Neither goes in the analysis link, which only counts the repeats (`repeats`, `repeats_waiting` in a server's health).

### Move a repeat to another server (0.4.14)

For a server with a residential address, or a better place to test. **Move**, on the repeat's row, lists your other servers with their labels, and says why one cannot take it: an older release, another system, the same name there, no room for one more repeat.

- **Test it there:** the repeat here stays paused and its copy runs there. At the top of the page, choose **Back to** (the copy is removed, this one goes on) or **Keep it on** (this one is removed).
- **Move it for good:** the one here is removed once the other server has it.
- **It never runs in both.** The other server is asked first and keeps the copy paused: refused there, nothing changes here. Then this one is paused, its run ends (or is cancelled, if you say so), and only then the copy is resumed. The worst that a lost connection does is leave both paused, and the page says so and asks again until it knows.
- **What goes:** the request whole (image, command, environment, memory, callback), its times and its client. A repeat you had paused stays paused there. One with a wait starts as soon as there is a slot; one with set times, at its next time.
- **One that keeps files goes with them** (1.2.0), up to 50 MiB and 2000 files: once it is paused and its run ended, its [folder](SERVER.md#files-a-robot-keeps-110) is copied through the monitor, both sides are compared, and only then it starts there. What goes wrong undoes it, and takes away what was sent. It is moved for good, never tested: going back, it would do again what it did there. It is refused, with the reason, when it keeps more than that, when the other server has robots' files off or no room, when that server already has files of this robot, and when another repeat here uses the same ones. The files here stay until you delete them. Links and empty folders are not copied.
- **What stays:** the history, the logs and the files it made. If n8n or another system creates the repeat, change the server there too, or it is made again on the old one. A client's link by name follows it, and shows it once; a link of one server does not.
- **Linux and Windows do not swap:** an image runs on Linux, a script on Windows. The light image of [small scripts](#small-scripts-on-whichever-server-has-room-0410) goes to either.
- **Its secrets are not shown.** The monitor carries the request from one server to the other in memory: it is not on the page, in a file nor in the access log. `moves.json`, next to `monitor.json`, keeps only which repeat goes where, so a restart goes on from there.
- **The page may be closed.** On your PC, the monitor must be running for the move to go on.
- **Resuming one that is on elsewhere** is warned about, on this page and under **Automations**.
- The monitor and both servers need `0.4.14`; for a robot with files, the monitor `1.2.0` and both servers `1.1.0`.

### Robots' files (1.1.0)

A server that [keeps files for its robots](SERVER.md#files-a-robot-keeps-110) has **Robots' files** in its card, here and in the monitor on your PC. A server has it on from `1.3.0`, with 512 MiB for all its robots.

- **Limit and cleanup** (1.3.0) turns it on or off and sets the limit and after how many days a file nothing touched goes. It is in force as you save, and no one enters the machine. A server older than that shows the command to run there.
- **Each folder** with its size, its files and its robot's last run; the shared one comes first. **Open** lists it: download, send (up to 100 MiB a file), delete.
- **The shared folder is filled here:** a table, a helper script. Every robot with files on that server reads it, so a client's certificate does not go there.
- **While its robot runs, a folder is only read.** Send and delete wait for the run to end.
- **A delete asks first, and can be undone for 7 days** (1.8.0): **Deleted**, in the same window, has **Restore** and **Delete for good**. On an older server, or one whose disk is so low that no job starts, there is no undo, and the question says so. Sending a file over one with the same name asks too, and has none.
- **Download all (.zip)** (1.8.0) brings a whole folder, up to 4 GB.
- **A robot with over half of the limit** (1.8.0) is marked, since a full limit stops every robot with files.
- **A file passes through** and is kept nowhere on the panel. The access log says who took, sent or deleted, on which server and of which robot, and never the file's name.
- **For you alone,** but for a key of yours with the tick **share files by a link** (1.9.0), which reads their names and makes links to them. No other key, no client's link nor `/api/run` reaches these files, and none changes or deletes one.
- A repeat with files [moves with them](#move-a-repeat-to-another-server-0414), up to 50 MiB.

### Permissions (1.4.0)

What a server allows, in **Permissions** on its card, here and in the monitor on your PC ([what each thing is](SERVER.md#what-it-allows-changed-from-the-panel-140)). It is in force as you save.

- **Allowed images**, or scripts on a Windows server: **Allow** adds one, and **Allow on these too** adds it to other servers of the same system in one go. Each server answers for itself: the page names the one that refused, and why.
- **Remove** asks first, and once more with the names of the repeats that use it.
- **A move refused because the image is not allowed** there offers to allow it and go on.
- **This machine**, on Windows: whether it may be restarted from here, and whether its desktop opens here. A machine with no TightVNC shows the one line to paste there, once, and the names of the others without it.
- **For you alone:** no agent's key, client's link nor `/api/run` reaches it. The access log says what changed, where and by whom.
- A server before `1.4.0` shows the command instead. Update it and the rest is here.

### Micro apps (1.5.0)

Small services that stay on in your Linux servers' slots, each at a path of one name of yours: `https://apps.example.com/pdf`. **Micro apps**, in the header, creates, changes, stops and removes them ([what an app is](SERVER.md#micro-apps-150); step by step, in Portuguese: [micro-apps.md](runbooks/micro-apps.md)).

**Once, the address.** Give the apps a name that is not the panel's, point it at this same port in [your proxy](#the-apps-address-at-your-proxy) and save it on the page. The panel tells the two by the name asked for: no page, cookie or route of the panel is on the apps' name.

- **Who may enter** is set for each: anyone with the address, or one user and password, asked by the browser's own window. A system sends the same as `Authorization: Basic`. Only a slow hash of the password is kept (`web-apps.json`). Ten wrong ones from one address in 15 minutes wait out that time.
- **An app sees its own paths:** `/pdf/enter` arrives as `/enter`. Redirects and cookies are put back under the path, and a file its page asks at the root is sent there. A program that only works on a name of its own does not fit.
- **The login is not passed to the app;** where an app is open, its own `Authorization` is.
- **WebSocket, streaming and uploads** go through as they come, up to the app's upload limit (100 MiB unless changed) and your proxy's.
- **The apps share one origin in the browser.** A page of one can read what another keeps there. They are for programs of yours; one you do not trust, or that signs documents, needs a name of its own, which this does not give.
- **The panel is on the way.** While it is down the apps stay on and their address does not answer.
- **At most 64 requests at the same time for each app** (1.7.0), all its visitors together, a WebSocket counting while it is open: **Access** changes it, 1 to 1000. One more waits 10 seconds for a place, and then hears `503` and to try again. The other apps and the panel are not held by it.
- **Back to the version before** (1.8.0): one press puts on again the last version that ran, with its command, port, memory, CPU and variables. The page says what goes back. **The data does not:** what the newer version changed in it stays changed. The same button comes forward again.
- **The last visit** (1.8.0) is on each card, to find a forgotten app that holds a slot: a time, and nothing of who came. Someone who did not get past the login does not count. The panel counts from its update on.
- **Newer code on GitHub** (1.8.0) is said on the card of an app made from code, asked of GitHub at most once an hour while the page is open. Nothing is updated by itself: **Change** brings it.
- **On and not answering,** an app is started again by its server (1.8.0, [when](SERVER.md#micro-apps-150)), and its card says when that was.
- **Removed** (1.7.0), at the end of the page, has the apps removed in the last 7 days. **Restore** brings one back with its data and settings, and asks again who may enter; **Delete for good** does not wait.
- **From GitHub** (1.6.0): instead of an image, a repository of Python code: `acme/pdf`, `acme/pdf@version`, or the address of a folder in it. **Change** with the same one brings its newest code ([what starts it](SERVER.md#an-app-from-its-code-160)). A private one needs its account's key, below.
- **GitHub accounts** (1.6.0): the accounts your agents may publish from, each with a key where the code is private: a fine-grained token with **Contents, Read-only**. The key stays on the panel (`web-code.json`, mode 600), goes to GitHub only, and is not shown again.
- **For you, and for an agent you let** ([below](#an-agent-that-publishes-micro-apps-160)): no other key and no client's link reaches the apps. The access log says who changed what, who signed in to an app and who failed, and never a value.
- [Notices](#notices-outside-the-panel-048) say when an app is down, or near one of its limits.

#### A panel lost with its machine (1.8.0)

**Save snapshot** on the web panel also keeps the micro apps' address, their paths, who may enter each (a hash, never the password) and the GitHub accounts. Restore it on the new panel, point the names at it, and the apps answer as before: they and their data never left the servers.

- **The GitHub accounts' keys go only in a snapshot with a password.** Without one the names go, and the restore says which keys to type again.
- **Merge** adds and replaces by name, and keeps the address and the keys that are there. **Mirror** makes them the snapshot's. A snapshot with nothing of the apps changes nothing of them.
- **A version before `1.8.0` refuses this file.** Restore it on `1.8.0` or newer. The monitor on a PC takes the servers and leaves the apps out.
- Not in it: the clients' links, the agents' keys, the notices' address and the access log.

#### The apps' address at your proxy

One of these, for a panel on `127.0.0.1:8789` and a name `apps.example.com`. The proxy has to pass `Host` as it came: it is how the panel tells the apps from itself.

**Caddy** passes it by itself, WebSockets too:

```text
apps.example.com {
	reverse_proxy 127.0.0.1:8789
}
```

**Cloudflare Tunnel in front of Caddy.** Add a public hostname `apps.example.com` to the tunnel, with the same service the panel's has. If the tunnel delivers `http`, write the block's name as `http://apps.example.com`, and see the note on `trusted_proxies` in [Caddyfile.example](../examples/monitor/Caddyfile.example).

**Cloudflare Tunnel with no Caddy.** The hostname's service is `http://127.0.0.1:8789`; leave **HTTP Host Header** empty.

**nginx** changes `Host`, limits an upload to 1 MB and closes WebSockets unless told otherwise: [nginx-apps.conf.example](../examples/monitor/nginx-apps.conf.example) has the block.

| What you see | What it is |
|---|---|
| "Nothing here" at `https://apps.example.com/` | It is right: the apps are below it |
| The panel's sign-in | The name saved in **Micro apps** is not the one the proxy delivers |
| `502` | The proxy does not reach the panel: its address or port |
| `413` on a large file | The proxy's limit (`client_max_body_size`; Cloudflare's free plan takes 100 MB), or the app's own, in **Change** |
| Too many redirects | Cloudflare's SSL mode is **Flexible**: use **Full (strict)**, or the tunnel |

#### An agent that publishes micro apps (1.6.0)

"Make me a page that merges two PDFs, and put it on." The agent writes the code to a repository of yours, by its own means, and asks the panel to publish it. The tick is **publish micro apps**, off by default, on the keys of `/web`; the tools are `my_apps`, `publish_app`, `update_app`, `previous_version` (1.9.0: back to how the app was before its last change, its data apart), `app_status`, `start_app`, `stop_app` and `remove_app`.

What holds it, checked by the panel whatever the agent asks:

- **Only on servers with the label `apps`,** in **Edit server**.
- **Only code of the GitHub accounts you named,** or an image the server already allows. It says a branch or a tag of the repository, never a commit or a pull request: GitHub shows those under your repository's name, whoever wrote them. It cannot allow an image, say a command, or set a variable that changes what runs or where libraries come from (`PYTHON...`, `PIP_...`, `PATH`, a proxy).
- **Only the apps it made.** It does not see yours, nor another key's; the card of an app says which key made it.
- **At most 3,** counted until each is gone, with the usual memory, CPU and data. More for one of them is yours to give, in **Change**.
- **It writes an app's variables and never reads them back.** The end of an app's log, it reads: an app that prints a password shows it.
- **Behind a login unless you say otherwise.** With none given, the panel makes a password up and tells the agent once. Open to anyone is for when you ask for it.
- **What it removes, you can restore** for 7 days (1.7.0). It neither sees nor restores what was removed.
- 30 actions an hour, with its other ones, each in the access log (`mcp:publish_app:SERVER:APP`).

An app of an agent's is a program few people read. Give the label `apps` to a server that is not the panel's, and with nothing on its network that trusts whoever is on it. Without the key, or the tick, its apps stay on, and are yours to change or remove.

#### An agent that shares files (1.9.0)

"Save this as a CSV and give me the link." The tick is **share files by a link, the robots' ones too**, off by default, on the keys of `/web`. The files stay on your servers and the links are those of [Shared files](#shared-files-190), where you see, extend and cancel all of them.

- **`share_text`** saves a text the agent wrote, up to 1 MB: CSV, JSON, HTML, plain text.
- **`share_upload`** is for a PDF, a spreadsheet, a picture, up to 100 MB: it answers with an address that takes that one file, once, for 15 minutes, and the command that sends it. What comes back is the link. The agent needs a way to run a command where the file is.
- **`share_robot_file`** makes a link to what a robot left in its folder, on Linux and Windows, or to a whole folder as a zip; `robot_files` lists the names.
- **`my_links`, `extend_link`, `cancel_link`** reach the links that key made, and no other.

What holds it: a link of an agent's lasts 7 days at most from when it is made or extended; a file is always downloaded and never opened on the panel's name, an HTML one too; 30 actions an hour, with its other ones, each in the access log without the file's name. A password is there to ask for, and the agent is told to suggest one for what is private.

**Think before you tick it.** It reads the names of the files of every robot, and those go to its provider. It can make a link to any of them, and whoever has a link gets the file. An agent that a log or an e-mail misled could do it too: prefer a client that asks you before each action. Taking the tick off leaves the links it made, for you to cancel.

### Shared files (1.9.0)

**Shared files**, in the header, gives and receives files by a link. The files are on one of your servers, in a folder no robot reads, never on the panel.

**Give one.** Choose the file (up to 100 MB) and press **Send and make the link**. The rest is filled in: 7 days (up to 30), 3 downloads (up to 100), no password, and the server with the most room. The link is shown once, and is one as of [a robot's file](#a-link-for-one-file-120): a page with a button, and nothing of the file before it.

- **A password**, if you write one, is asked before the download, and the page says there is one. Send it by another way than the link. Ten wrong ones from one address in 15 minutes wait out that time. Only a slow hash is kept: forgotten, make another link.
- **Extend** gives days from now, and more downloads if you say. The address stays the same, and one that is over comes back too, while its file is there.
- **The file goes with its link.** Cancelled, it is deleted from the server at once, for good. Used up or past its last day, it waits about one day more, so that you can extend it for who did not get it in time. The server deletes it by itself at the end, with the panel off too.
- **Links** has all of them: the ones made here, in **Robots' files**, and by your agents, with the name of the agent. A robot's file is never deleted by its link.

**Receive one.** **New link to receive** makes a page by which someone sends you files: how many (1, up to 50), for how many days (7, up to 30), a password if you want. They see only that, and nothing of yours: what you write in **What it is for** is for you. What comes is under **Received**, for 30 days, to download or delete. Nothing opens it on the way: a file from someone else is checked as you would an e-mail's.

- **Where they are:** the folder `sent` of the [storage folder](SERVER.md#files-a-robot-keeps-110), with as much room as the robots have, counted apart, so that what is shared never stops a robot. It needs a server on `1.9.0` with **Robots' files** on, as it is from the start.
- **Your proxy must let the size through.** Cloudflare's free plan stops at 100 MB a request, and nginx at 1 MB until `client_max_body_size` says otherwise ([an example](#the-apps-address-at-your-proxy)). Caddy has no limit.
- **It stops by itself** when that server's address or token changes, or the server is removed.
- **The access log** has each file sent, received and taken, and never its name.

### A link for one file (1.2.0)

To send a client one file of a robot's folder. In **Robots' files**, open the folder and press **Link for the client** beside the file: choose how many downloads (3, up to 100) and for how many days (7, up to 30), with a password if you want (1.9.0), and copy the link. It is shown once. **Link to this folder (zip)**, below the list, is one to the whole folder (1.9.0).

- **What the client sees:** a page with a button, and nothing of the file before it, since chat apps read the page for a preview. The file is given as it is at that moment, and passes through.
- **What counts:** a download counts when the server gives the file, cut in the middle or not. A phone may ask for the same one again for two minutes, and it counts once. A server that does not answer costs no download.
- **Links sent to clients**, in the same window, has each link of that server, how many downloads are left and when the last one was. **Cancel link** ends it at once. One that is over leaves the list after 7 days. **Extend**, in [Shared files](#shared-files-190), brings it back until then (1.9.0).
- **It stops by itself** when the server's address or token changes, or the server is removed.
- **The access log** has each download, with the server and the robot, and never the file's name.
- **Never of the shared folder,** and only the web panel makes them: the monitor on your PC has no address for a client. `web-downloads.json` keeps the links by their SHA-256.

### Undoing a mistake (0.4.7)

- **A copy before each loss.** Before a change that removes a server, a Value, a template or a relay, or writes over one, the monitor saves its list as it was in `copies/`, next to `monitor.json`. It also saves one a day, when the list changed. If the copy cannot be written, the change is not made.
- **Recover**, in **More**, lists the copies with what each would bring back, by name only. **See and recover** opens the same question as a restore, on **Merge**: nothing changes before you confirm, and that recovery leaves a copy of its own.
- **Kept for 30 days**, at most 200 copies and 128 MiB; the newest always stays. They hold your tokens and Values, as `monitor.json` does (mode 600). So a token you replaced because it leaked is still in them for that time: it opens nothing once replaced at the server. To drop them, delete the files in `copies/`.
- **Not a backup.** They are on the same disk. Keep a sealed snapshot elsewhere. They do not have the repeats, the clients' links, the agents' keys nor the micro apps' paths.
- **A stopped repeat** is under **Stopped repeats**, on its server, for 30 days (the last 100, in `stopped.json`, mode 600). **Make again** loads its request into the push form, with `{{kv.NAME}}` unfilled, and starts nothing. One this monitor did not push has only what the server's list showed: the image, the `job_key` and the plan, not its env nor its command. The question says which of the two it is before you stop it.
- **The name is typed** before what costs most: stopping a repeat, removing a server, restarting a machine, cancelling many jobs, and a restore that removes something.

It guards against a mistake, not against a person: whoever holds the credential, or the machine, can do all of it on purpose.

### What the panel does by itself (0.4.8)

- **A process that got stuck ends itself**, so that Docker, systemd or the Windows task starts it again: when nothing in it moves for three minutes, or when a part of it broke in a way that leaves every answer an error. A background loop that breaks is started again alone. Jobs in containers go on; on a Windows server, the scripts running then end as `interrupted`.
- **A damaged file does not keep it from opening.** A `monitor.json` cut short, by a full disk for instance, is put aside as `monitor.json.bad` and the newest copy of **Recover** that reads takes its place; the page says so, and from when the copy is. Without a copy it opens empty. A damaged `web-shares.json` opens with no client link: make them again. A file that is whole and that this version does not accept is still refused (`MONITOR_FILE_INVALID`), and left alone.
- **It says when the last snapshot is over 15 days old**, while there are servers; where none was saved yet, 15 days after it first opened. **Remind me in 7 days** holds it.

### Notices outside the panel (0.4.8)

On `/web`, **Notices outside the panel** takes an address of yours, such as an n8n webhook, and sends it one `POST` when something starts to be wrong and one when it is over. What a server solved by itself (1.0.0) is one notice, after it is done. It is off until you save an address, and works with the page closed; until then a line at the top of the panel says that nobody is told.

| `kind` | When |
| --- | --- |
| `server_down` | A server has not answered for 3 minutes. |
| `disk_low` | Its free disk is under twice the minimum it keeps, and its own cleanup did not solve it (a server from 1.0.0 has 15 minutes to). |
| `disk_full` | Its disk is under the minimum: it refuses jobs. Said at once. |
| `files_full` | 1.1.0. The robots' files take 90% of what the server allows them. At the limit, no robot with files starts. |
| `files_robot` | 1.8.0. One robot (`task`) alone keeps over half of that limit, which stops all of them when it is full. |
| `repeat_failing` | A repeat failed 3 times in a row. |
| `paused` | A pause with no end is over a day old. |
| `cleaned` | 1.0.0, `solved`: its disk was low, its cleanup ran and there is room again. `freed_bytes` says how much. |
| `log_cut` | 1.0.0, `solved`: the log of a container (`task`) went past the limit and was cut ([why](SERVER.md#what-keeps-the-disk-from-filling-100)). |
| `allowlist_changed` | 1.4.0, `changed`: the images a server allows changed, and not by this panel. |
| `app_down` | 1.5.0. A [micro app](#micro-apps-150) (`task`) does not answer, or keeps falling, for 2 minutes. |
| `app_nearly_full`, `app_full` | 1.5.0. A micro app's data, or what it writes outside `/data` (1.7.0, `code` `APP_DISK_FULL`), takes 90% of its limit; or it reached it, and the app stopped. |
| `test` | **Send a test**. |

```json
{"event":"problem","kind":"server_down","server":"vm-1","task":null,"code":"MONITOR_UNREACHABLE","since":1700000000,"freed_bytes":null,"at":1700000200,"text":"vm-1 has not answered for 3 min"}
```

`event` is `problem`, `resolved`, `solved` (1.0.0), `changed` (1.4.0) or `test`; `text` is ready for a chat, in the language the page was in when you saved. Only names and the reason go: no address, token, environment, command or log. An address that does not answer `2xx` is tried again every minute, and **resolved** is given up after an hour. The address must be `https`, or `http` on your own network. It is a secret, since whoever has it can write there: the page never shows it again, only the host. It cannot say that the panel itself is down: for that, have something outside open `/login` now and then.

### Secrets (0.2.61)

**Secrets**, in the monitor's header, is a page of its own with every Value of the store (`{{kv.NAME}}`) and every server's token, hidden. **Show** asks once per visit and shows one; it hides again after a minute. **Copy** copies one; **Copy all as JSON** copies every server (URL and token) and every Value, for n8n or another orchestrator. Without showing anything, each value says its length and is marked when it has a space at an end or a line break: the usual paste gone wrong, the reason a job got a value you did not mean. Each one shown is a line in the monitor's log with its name, never its value; on the web panel the access log has each request too. It is the administrator's: a client's link never reaches it.

### Signs of life from scripts elsewhere (0.2.65)

For scripts on machines the panel does not run (a container somewhere, a client's Windows VM, a scheduled task) whose only question is "did it run, and did it get anything?". The script calls the panel's public `/beat` when it runs; **Signs of life** (`/beats`, in the monitor's header) shows one line per script and machine: when it was last heard, the last time of each event with its count, its state, and the address it came from.

```bash
# Linux or a container
curl -fsS -m 10 "https://monitor.example.com/beat?script=nf-import&machine=$(hostname)&event=done&count=12&ok=true"
```
```powershell
# Windows, at the end of the script or in a scheduled task
Invoke-RestMethod -TimeoutSec 10 "https://monitor.example.com/beat?script=nf-import&machine=$env:COMPUTERNAME&event=done&count=12"
```

The same fields go in a `POST /beat` as JSON (`{"script": "nf-import", "machine": "PC-01", "event": "done", "count": 12, "ok": true}`, an n8n HTTP Request) or as a form. The answer is `200 ok`.

| Field | |
|---|---|
| `script`, `machine` | Required. 1 to 64 letters, digits, spaces, `.`, `_` or `-`. Together they name the line. |
| `event` | `ping` when missing; `start`, `done`, `record`, as you like (32 at most). The last 8 kinds are kept. |
| `count` | A whole number: how many it captured, sent, read. |
| `ok` | `true` or `false` (`1`/`0`). A last sign with `false` makes the line **Failed**. |

Nothing else: an unknown field, a log line or a message is refused (`400`). The page keeps, per line, the last sign of each event, the last 20 signs, and the starts of its last runs (signs a minute or more apart), from which it learns the usual interval: **Late** past 3 of them (and a minute), **Silent** past 10 (and at least an hour), or after a week while it is still learning. Silent first, then late, failed and on time. A silent or failed line also goes to the **Observation** card and, when notices are on, to the browser. **Remove** takes a line away (it comes back as new if it sends again); one not heard for 45 days is forgotten by itself.

It is kept in `beats.json` next to `monitor.json` (mode 600), written at most every 30 seconds while signs come. The route has no password, on purpose: any script can call it without a secret to keep. What holds it is limits, each answered `429` with `Retry-After`:

- 60 requests a minute per address (an IPv6 network, `/64`, is one address, 0.4.4), one sign every 10 seconds per script and machine, 20 new scripts an hour per address, 1000 lines in all (past that a new one gets `503`, the known ones keep coming), a body of 2 KiB;
- the access log has each new script (`beat_new SCRIPT (MACHINE)`) and an address's first refusal of a minute (`beat_limited`), never each sign.

Anyone who learns the panel's address can send a sign under any name, so a sign is a report, not proof: the address of each line is on the page to tell yours from a stranger's.

The list is by script name, A to Z (0.3.11), so the scripts of one prefix stand together, then by machine; **trouble first** is the other order, and the browser keeps the choice.

**The beats link (n8n, AI).** On `/beats`, **Turn on** makes `https://monitor.example.com/b/SECRET` (256 random bits), which answers every line as JSON, by script and machine, without the senders' addresses, with a note on how to read it. An n8n Schedule Trigger and an HTTP Request on it are enough to consolidate, alert or hand it to an AI. Off until you turn it on, since it names your scripts and machines; **New link** stops the old one at once; every visit is in the access log (`beats_link_opened`, and `beats_link_refused` for a wrong one, which counts with the wrong links). The analysis link counts the lines by state (`panel.beats`) and never names one.

### A link to watch one run (0.2.66)

For the person who follows one run, a client or a colleague, with no link of a client to make: `{watch}` in the env of a push from the panel becomes, for each job, `https://monitor.example.com/w/SECRET` (256 random bits), which opens that job's screen to watch while it runs, and nothing else. The script reads it from its env and sends it where it likes (a chat, an e-mail, its own log).

```json
{
  "image": "ghcr.io/nailtongomes/rpa-worker-selenium",
  "job_key": "nf-import-{run}-{i}",
  "env": { "WATCH_URL": "{watch}" }
}
```

```python
import os
watch = os.environ.get("WATCH_URL")  # https://monitor.example.com/w/...
```

- **Only while it runs.** Before the job is listed as running the page says it has not started and tries again by itself; after the job is no longer listed it answers `410`, and a screen open with it closes. A link whose job is never listed within an hour, or that is 7 days old, ends too. An ended link says so for a day, then is forgotten, and from then it counts as a wrong link.
- **To watch only**, through the same filter as a client's link that may only watch: the panel passes only what asks for pictures. There is no way to control or cancel with it.
- **In `env` only** (0.3.0): `{watch}` in the `command`, the `job_key` or any other field is refused before anything is sent, since a command line shows in `ps` and `docker inspect` on the server.
- **Found by its `job_key`**, since the job's id is not known before the server takes it: a push with `{watch}` needs a `job_key` (`{run}` makes it new on every push) and no `repeat`. A copy the server refused, or a `job_key` that had already run (`200`), keeps no link. The page and its answers never show the link, and **Reuse** keeps `{watch}` as written.
- **The panel's only.** It needs the screens' name (`MONITOR_SCREEN_URL`) and the server's `screen_view`; the monitor on your PC refuses `{watch}`, and so does a push that does not go through the panel (n8n straight to the server).
- **Anyone with the link watches until the run ends**: what the screen shows, a client's data included. It is in the container's env, so whatever prints the env prints it.

`web-watch.json` (mode 600) keeps each link's SHA-256, its server and `job_key`, never the link. **Client links and access** lists the open ones, and the ones ended in the last day, with **End**. The access log has `watch_waiting`, `watch_opened`, `screen_opened:SERVER/JOB:watch` (as `watch:ID`), `watch_ended`, and `watch_refused` for a wrong one, which counts with the wrong links. A link opened again and again holds at most 8 screen tickets at once (`429`). The card also shows when each link last opened a screen, from a phone or a computer, and how many of its screens are open now (0.2.67, since the panel started). Opening the link only shows a page; the screen opens on its next step, so a chat app that fetches the link for a preview opens no screen.

### A job's screen

The job needs noVNC on its port 6080 and the server `screen_view` on (a server's default, 0.2.49), as for the monitor on your PC. When the client presses **Watch screen** (or **Open screen**, with control), or you press **Take control** (on the job's row, or, 0.3.0, in its log's window while it runs):

1. The panel asks the server whether the job's screen answers, and makes a ticket used once within a minute.
2. A new tab opens `https://screen.example.com/t/TICKET`. The ticket becomes a screen of that browser (a cookie of the screens' name), and the tab goes to noVNC's page at `/x/ID/vnc.html`, view only unless the link controls.
3. Every request of that screen asks again whether the link (or your session) still allows it and whether the job still runs. The open connection asks on every change of links and every five seconds, and ends when the answer is no: rotated, revoked, a tick taken away, signed out, or the job ended.

Several people can look at the same job at once, and you and a client can control the same screen at once, as two people at one VNC. Each screen opened is in the access log (`screen_opened:SERVER/JOB:watch` or `:control`), and so is every cancel (`cancel:JOB`).

### A Windows server's desktop (0.3.12)

A [Windows server](SERVER.md#its-desktop-on-the-web-panel-0312) with its desktop on ([**Permissions**](#permissions-140)) has **Watch screen** and **Control screen** on its page. It is the machine's whole desktop, so it is yours only: a client's link and a watch link never open it, whatever is ticked. The rest is as for a job's screen: a ticket used once, a tab on the screens' name, a question every few seconds whether your session still stands, and the access log (`screen_opened:SERVER/desktop:watch` or `:control`, and, 0.3.13, `screen_closed:` with the same when it ends). While one is open, the server's page lists it, with since when and whether it controls, and **Close**, which ends it for whoever has it (0.3.13). When the screen would not open, that page says why. It also closes when that server's address or token changes under the same name. The page and [noVNC](https://github.com/novnc/noVNC) 1.7.0 (MPL 2.0, `src/monitor/novnc`) come from the panel, not from the Windows machine. Watching is held by the panel, which passes on only what asks for pictures.

## Security

- **Plain HTTP, never public.** The panel listens on plain HTTP and the compose file publishes it on `127.0.0.1` only. TLS is your proxy's job. Never publish the port on a public address.
- **Cookies.** Both cookies are `__Host-`, `Secure`, `HttpOnly` and `SameSite=Strict`.
  - The administrator's session lasts 12 hours. Since 0.4.8 it goes on after a restart or an update of the panel: `web-sessions.json` keeps the SHA-256 of its secret and when it ends, so the file opens nothing. Signing out, and a new credential, end it there too.
  - A client's cookie is the link itself. Rotating or revoking the link ends it at the next request.
- **Writes come from the panel's own page only.** A POST is refused unless the browser says so with `Sec-Fetch-Site`, and its `Origin` names the host.
- **Locked page.** The page loads only its own scripts (CSP `'self'`, no CDN), and is never framed. The sign-in and a client's view load, without a session, the stylesheet and three shared scripts (`/style.css`, `/ui/core.js`, `/ui/i18n.js`, `/ui/theme.js`): the same for everyone, nothing of a server in them. The pages need a browser of 2024 or later (Chrome or Edge 123, Firefox 120, Safari 17.5).
- **Screens on a name of their own.** noVNC's page and scripts come from the job's container. On the panel's name they could call the panel with the visitor's cookie, so they are served only on the screens' name, by a second listener that answers nothing else. The panel answers 404 to the screens' name, and the screens' listener 404 to any other name, even if the proxy points the wrong way. Its cookie is `__Host-`, `Secure`, `HttpOnly`, `SameSite=Lax` (the tab arrives from the panel's page), and binds each screen to the browser that opened it: a copied address of a screen opens nothing elsewhere. Its WebSocket answers only its own `Origin`.
- **Watching is enforced by the panel.** noVNC's `view_only=1` is the page's word. On a link that may only watch, the panel reads the browser's half of the connection (RFB 3.7 or 3.8, security None or VNC authentication) and passes only what asks for pictures. Key presses, the mouse, the clipboard, a desktop resize and xvp's power actions are dropped; a message it does not know ends the connection.
- **Wrong attempts.** After 10 wrong credentials, links or screen tickets from one address in 15 minutes, the wrong ones from that address get `429` with `Retry-After` for the rest of the window, and are logged (`login_blocked`, `link_blocked`). The right credential and a valid link always open: each is 256 random bits, which no wait protects better, and a wait that held them would let anyone lock you out by guessing wrong from your address (or from your proxy's, when the visitor's address is lost). Nothing is banned: you read the access log and decide. An IPv6 address counts with its whole network (`/64`, 0.4.4), which one machine has to itself; the log shows the address as it came.
- **The visitor's address.** It is the socket's address. When the socket comes from a trusted proxy, it is the last address in `X-Forwarded-For` that is not a trusted proxy.
  - `--trust private`, the default, trusts loopback and the private networks, where Caddy, cloudflared and Docker's gateway are.
  - You can give a comma list of addresses and networks instead, or `none`. On a private network that other machines reach, trust only your proxy's address (`MONITOR_TRUST=172.17.0.1`, Docker's gateway, or the proxy container's), since any trusted peer can write the address that is logged.
  - A visitor from the Internet cannot choose the address that is logged.
- **A job's log is whole.** A link that shows logs shows everything its server's running jobs print, and their `job_key` and image. Give a client a link to a server whose jobs are theirs only, until links can be narrowed to some `job_key`s.
- **Observation reads, never writes.** It is made from the readings the panel already takes; it adds no call to a server or relay and changes nothing on them. Its evidence is numbers, versions and the relay's own flag names: no process name, log line or other text a host or a job wrote, so nothing in it can be read as an instruction by the AI you give it to.
- **`/beat` is public.** It takes only names of a few plain characters, a number and true or false, never text a script wrote, and it changes nothing but its own list. Its limits are per address; the page shows each line's address. A sign never acts: no cancel, no push, no call anywhere. The beats link is off until you turn it on.
- **An agent's key works only at `/mcp`, and reads unless you tick more.** What it may do is limited to the ticks, to what a person pushed or saved here, and to 30 actions an hour; a client's reaches what its link does. It is 256 random bits, opens no page and no other route, and the panel's cookies do not open `/mcp`. A request with another site's `Origin` is refused. Whoever has a key may do the same: revoke it on `/web` if it leaked.
- **An app that signs in gets a key's rights, never the key.** The page needs a key of an agent; the administrator's credential does not work there. It goes back only to an address the app registered, it shows that address, and a code is used once, within five minutes. `web-oauth.json` keeps the SHA-256 of the tokens. A refresh token used twice ends the connection. To know an app by its document, the panel makes one `GET` to an `https` name that must be on the Internet, never of your network, with no redirect, 64 KiB at most and 20 a minute: whoever opens the page chooses that name.
- **A watch link is a secret of one run.** It opens one job's screen, to watch, while that job runs, and nothing of the panel; it ends with the job. It lives in that job's env.
- **The analysis link is public for its day.** Whoever has it reads the counts above, and nothing of a name, an address or a client. Today's secret is the HMAC-SHA256 of the date under a 256-bit key, so a link of one day says nothing of the next. **Rotate now** if one went where it should not; every visit is in the access log.
- **The notices are the only thing the panel sends on its own**, and only to the address you saved (`web-alerts.json`, mode 600, not in the snapshot). It follows no redirect.
- **`/data` holds secrets.** It is mode 600 and holds `monitor.json` with your servers' tokens. Back it up like any secret. If someone took the volume, they would have what your PC's `monitor.json` gives: control of every server on the list. If someone got only the credential, they would get the same through the page. A client's link gives no more than its ticks, on its one server. Keep the credential in a password manager, and make a new one if you suspect it leaked.

## How big

Sized with [`tests/monitor/web-load.py`](../tests/monitor/web-load.py), in [SIZING.md, "The web panel"](SIZING.md#the-web-panel), screens included. The compose file reserves 256 MiB and one CPU. Every byte of a screen crosses the panel's machine twice, from the server and to the browser: the bandwidth is what grows.

## Commands

```
shutup-and-run monitor web [--listen ADDRESS:PORT] [--dir DIR] [--trust LIST]
                           [--screen-url https://NAME] [--screen-listen ADDRESS:PORT]
shutup-and-run monitor web-credential [--dir DIR]
```

Without Docker, the same binary runs it: `shutup-and-run monitor web --dir /var/lib/shutup-and-run-monitor`, as a service of yours behind the proxy. The data folder is the one `monitor.json` lives in.

## Editing recurring environment variables (0.3.3)

In a server's repeats table, **Edit** (**Fix** until 0.4.7) works for intervals and cron. Since 0.3.11 it
shows each variable with its value, from a server of 0.3.11 or later: change the
text, **Remove** a line (and **Undo** it), or add a name; only what changed is sent, and
the confirmation says old and new. A value that is in **Values** shows as
`{{kv.NAME}}`, inside a longer text too, and never as itself; one that shows as it is
was typed so when the task was pushed, or changed in **Values** since: the repeat
still has the old one, and `{{kv.NAME}}` in its place gives it the new. A stored
value of fewer than 6 characters is recognized only in a variable of the same name.
The values leave the page when the dialog closes.

From an older server only the names come, and the editor is the one before:
existing values remain on the worker. Each name starts as **Keep**: an untouched
blank field does not erase a secret. Choose **Replace** to enter a new value
(an explicit empty value is allowed), or **Remove** to delete it. Add new names
with the name field. There the confirmation lists names and operations only.

Text is literal, including spaces, quotes, Unicode and `=`. Browsers normalize
textarea line endings; for an exact CRLF value, enable **JSON** and enter
a JSON string such as `"first\r\nsecond"`. Stored-value references work in new
values. Editing changes the next execution and leaves the current container,
schedule, ID and history intact. A competing edit requires reloading. If a reply
is lost, the panel reads the revision and edit ID instead of sending the edit
again. Close the dialog to discard its secret drafts.

The repeats table has a text filter for task name, image, selected server and
state. Each machine shows its last successful reading and last check. A reading
older than 45 seconds is marked stale and excluded from current overview totals.
Polling reads at most four workers at once, publishes each result immediately,
and gives each worker a 15-second cycle budget. Twenty healthy machines can be
managed without a slow worker holding back the others. A `401`/`403`, including
on an optional history read, stops that worker until an explicit operator retry.
The monitor and public panel pages share a local SVG favicon.

## Automations (0.3.3)

Expand **Automations** to find a task across machines by name, client, tag,
image, server, state or warning. Sort by attention, next start, server or client.
**Manage** opens history and logs, schedule, labels, environment and pause
controls. The browser remembers expanded sections. Charts and machine details
start collapsed. Older workers still support their previous actions.

Review the next three cron times using the server's reported offset. Without it
the preview uses the monitor's clock. The worker evaluates actual future local
times. The pause deadline uses the browser's local time. An empty deadline pauses
until you resume. To copy a task, choose a destination and review the draft.
An imported or duplicated definition requires a ready image. Re-enter values
or reference stored keys and review the job key, command and callback before
sending. They may be client-specific. Export omits commands, callbacks and
environment values. Metadata stays in the file.

The attention list reports a waiting task more than five minutes late
(`REPEAT_OVERDUE`), three consecutive failures (`REPEAT_FAILING`), no successes
among completed runs started over the last day for a task at least a day old
(`REPEAT_NO_SUCCESS`), or a run beyond five minutes and three times the mean
of at least three completed runs (`REPEAT_LONG_RUNNING`). Paused, draining
and upgrading tasks suppress those warnings. Stale or unavailable workers
produce one `REPEAT_SERVER_STALE` instead. These signals never launch tasks.

### Server administration

Every action on the selected server is in its card (0.3.11): push, pause, update,
prepare an image, administration, edit, share, remove, above its slots, load,
memory, disk and last cleanup. Open **Server administration** there to see and set its capacity, run filtered
diagnostics, or clean up idle Docker resources. Its images, metrics and settings are
right below (0.4.9).

**Capacity** (0.4.9) shows the last 7 days, what each task used and reserves, and the
slots, the memory of one task and the memory kept for the machine, each beside what
would serve better and where the value came from, and what the service itself takes now
and took at its most (0.4.13). A memory may be written `1.7`, `1,7`, `1,7g`, `2g` or `512m`; below
the field the page says what it understood, and a recurring job's form does the same. **Fit at once** changes as you type,
before anything is saved. **Apply the suggestion**, **Save these values** and **Undo the last
change** ask first and apply at once to new jobs; none that runs is touched, and nothing is ever applied
by itself. With fewer than 3 readings of a task there is no suggestion. When the
memory takes fewer jobs than there are slots, the server's **Slots** say so. A server before
0.4.9 has its slots only, and only with `SHUTUP_AND_RUN_REMOTE_MAX_SLOTS` in its service; on one from
0.4.9 on, that variable set to `0` turns the edits off ([SERVER.md](SERVER.md#four-slots-and-only-two-jobs-049)).

Cleanup blocks while jobs or image preparations are active. The confirmation
describes the cleanup's scope on a shared Docker daemon. On a Windows server it
also deletes old [temporary files](SERVER.md#temporary-files-0314), in the background;
the card says how much went and what was in use.

**Clean all** (0.3.15), above the servers when there are two or more, asks each one's
cleanup in turn, after one confirmation. One with a job running is left as it is and named.

To correct a machine's visible name, select **Edit** on its server card, change
**Display name** and **Save** (0.4.2: one button saves the whole form). Empty, the
server's own name shows. The name is stored by the monitor. The same server ID is
used by existing templates, client links and API calls.

Each server shows its system beside its name, Windows or Linux (0.4.2, from the
server's 0.3.13 on), and the filter above the servers can show one of them only.
What a Windows server does not have, images and containers, is left out of its page.

### Compact analysis

Append `?compact=1` to today's analysis link to read a small report from
the monitor's existing samples. This takes precedence over `ended`, makes
no worker requests and omits individual jobs and historical series.
Both formats include `summary` and `data_quality`. The ended sample counts
only the available rows and may differ between formats. Consult
`ended.available` and `ended.stale` before interpreting zeros.
`answers` describes the last poll. Check `stale` and add the elapsed time
since `generated_at` to `last_success_age_secs` before using an older report.
Each format has its own 60-second cache. Treat recommendations as prompts
to investigate. Nothing is executed. Keep the link secret.
