# The monitor: your servers and relays on one page

[Português](MONITOR.pt-BR.md) · [All docs](README.md)

`shutup-and-run monitor` is a page on your own PC (`http://127.0.0.1:8789`) that reads your servers with their tokens and your relays with the operator's. Nothing is opened on a server for it. The same page on a server of yours, behind your reverse proxy, is the [web panel](MONITOR-WEB.md).

```
shutup-and-run monitor        # in the foreground; Ctrl+C stops it
shutup-and-run monitor on     # Windows: now and at every logon, with a shortcut
shutup-and-run monitor off
```

![The monitor: the fleet's figures, each server's work on its card, the selected one with the jobs running now and its repeats; the ended jobs folded in one line](screenshots/en-monitor.png)

## What you do on it

| To | Use |
| --- | --- |
| See every server at once | The cards keep their place: Linux first, then Windows, by name (0.4.14). No server chosen: what runs on all of them, and what failed in the last hour. A figure at the top filters the servers. |
| Send a job, or many | **Push job** on a server's card. A template keeps a request for next time; **Reuse** brings back the one a job was pushed with. |
| Keep a job coming back | **+ Repeat** (after each run) or **+ Schedule (cron)** (at set times) in the push form. |
| Change a repeat | **Edit** (0.4.8, one button): times and client, or image, command, limits and environment, at its next run or now, without stopping it. **Pause**, beside it, holds it for an hour, four, until tomorrow or until you resume. |
| See, take, send or delete the files robots keep | **Robots' files**, in the server's card (1.1.0). On the web panel, also a link for a client to one file (1.2.0) or a folder (1.9.0). [What it does](MONITOR-WEB.md#robots-files-110). |
| Send a file of yours by a link, or receive one | **Shared files**, in the web panel's header (1.9.0): days, downloads and a password, all filled in or optional. [How](MONITOR-WEB.md#shared-files-190). |
| Move a repeat to another server | **Move**, on its row (0.4.14): test it there and choose later which one stays, or move it for good. [How it goes](MONITOR-WEB.md#move-a-repeat-to-another-server-0414). |
| Pause a server | **Pause server**, for 1 hour, 4 hours, until tomorrow or until someone resumes (0.4.8). With an end, it resumes by itself. |
| Fit more jobs on a server, or give them more memory | **Server administration**, **Capacity** (0.4.9): what each task used in 7 days, how many fit at once, and a suggestion to apply, change by hand (`1.7`, `1,7g`, `512m`: the page says what it understood, 0.4.13) or undo. No restart. |
| Find how to do something | **How to** (0.4.10), at the top: what people do most, with snippets to copy and the page of each. |
| Ask an AI whether a robot ran, and get its log by a link | **Operations agent**, where an agent's key is made on the web panel (0.4.11). [What it does](MONITOR-WEB.md#an-operations-agent-0411). |
| Choose who takes small scripts, and see it at a glance | **Labels**, in **Edit server** on the web panel (0.4.10). They are chips on the server's card, `scripts` and `sandbox` each in its colour (0.4.12). [Small scripts](MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410). |
| Read what a job printed | **Log**, live while it runs, with **Copy for AI**. |
| Pass a captcha, a second factor or a dialog | **Take control** of the job's screen. The image serves noVNC: `rpa-worker-selenium` with `USE_XVFB=1`, `USE_VNC=1`, `USE_NOVNC=1` in its env. |
| Add a machine with no open port | **+ New server** on a relay's card gives the install line, Linux or Windows. |
| Update a server | **Update** on its card, with no job running. A Windows server before 0.3.14 gets the line to run once at the machine. |
| Keep secrets out of requests | **Values**: a request says `{{kv.NAME}}`. |
| Undo a mistake | **Recover**, in **More**: a copy of the list before each removal or replacement, and one a day, for 30 days. A repeat stopped from here is under **Stopped repeats**. [What it keeps](MONITOR-WEB.md#undoing-a-mistake-047). |
| Move to another PC | **Save snapshot**, with a password, and **Restore snapshot** there. |
| Give a client their own monitor | **Share with its client**: one file with that server, its token and its templates, sealed with a password. |

Give each robot a name with `COMPUTERNAME` in its env: it is how the monitor and a client's link show it.

What each part reads and writes, and its security: [SERVER.md](SERVER.md#watching-from-your-pc-shutup-and-run-monitor). Its codes and next steps: [FOR-AGENTS.md](FOR-AGENTS.md#codes-and-hints).

## Scripts of a Windows server

On a Windows server that named a folder of its own scripts ([SERVER.md](SERVER.md#the-machines-own-scripts-0316)), **Scripts** on its card lists them with date and size (0.3.16). The folder is any you choose: **Use another folder** makes the line to run on that machine, and this browser remembers the path for the next one.

- **Run…** asks for the arguments, a time limit and the servers. Tick several to run the same script on each; every one shows its own result and its log. A script already running on a server is not started there again, unless you tick **Allow another run at the same time** (0.4.1).
- Each script, and each saved command, says when it last ran and how it ended (0.4.1). Click it for the log.
- **Save command** keeps the script, arguments, servers and a note under a name, in this monitor. It is under **Saved commands** the next time, on any of those servers.
- **More options** takes it to **Push job**, for a schedule, env or limits.
- **Download a script to the folder** takes any address the server reaches (on GitHub, the one of the **Raw** button) and puts the script in the folder of each server ticked. When a server has one by that name, the question says which (0.4.2): the version it has stays beside the new one as `.bak`, until you delete it. **Replace…**, on the list, fills in the name. **Undo** goes back to the version before.
- **Files its scripts left** lists the newest files of one folder the machine gives, and downloads one at a time (0.4.1). It is off until you name the folder at that machine ([SERVER.md](SERVER.md#the-files-its-scripts-leave-041)).

A script starts at once, as the user signed in on the machine. Cancel, history and log are those of any task. Client links and AI agents do not have it.

**Restart machine** (0.4.1), on the card of a Windows server that turned it on, restarts the VM when it empties and resumes it when it is back ([SERVER.md](SERVER.md#restarting-the-machine-from-the-monitor-041)).

## Internet relays

The page also lists the PCs that lend their connection: where each connects from, how many containers use it, which waits and which is down, with a one-line install for a new PC ([INTERNET.md](INTERNET.md#the-monitor-relays-new-pcs-and-the-env)).

![Internet relays in the monitor: four PCs, three connected with their address, connections, containers and bytes, one down for 26 hours](screenshots/en-monitor-relays.png)

## The web panel

The monitor on a server of yours, to open from anywhere ([MONITOR-WEB.md](MONITOR-WEB.md)). You sign in with one administrator's credential, and every visit is kept 30 days. It adds:

- **A link for a client**: their running jobs on every server, by how the `job_key` starts, or all of one server, with what you tick for it: next runs, starting one early, the log, watching or controlling the screen, cancelling. No install and no token in their hands.
- **A Windows server's desktop**: watch it or control it, for the administrator only.
- **AI agents**: an MCP server at `/mcp`, so Claude, Claude Code or n8n answers "what failed today and why?" and, with the ticks you give its key, starts a repeat early, runs a request again, gives you the link to a job's screen or to a file a Windows server's scripts left, pauses a server or cancels a job. A client's agent gets a key that reaches their jobs only.
- **Signs of life**: scripts on machines you do not run say they are alive with one line.
- **A link to watch one run**: `{watch}` in a push's env becomes a link of that job alone.
- **An analysis link**: a new one each day, with counts and pseudonyms, for a tool or an AI.

On both, **Observation** says early what a server that still answers may hide (CPU no job explains, a disk running out, an image never seen, a Windows script that stopped printing, a VM that would not come back from a restart), and **Secrets** shows and copies each Value and each server's token on demand.

The pictures come from a made-up scene, `scripts/monitor-screenshots.sh`.
