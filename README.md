# shutup-and-run

[Português](README.pt-BR.md)

[![CI](https://img.shields.io/github/actions/workflow/status/nailtongomes/shutup-and-run/ci.yml?branch=main&label=CI)](https://github.com/nailtongomes/shutup-and-run/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/nailtongomes/shutup-and-run)](https://github.com/nailtongomes/shutup-and-run/releases/latest)

**Run your automations' robots on the machines you already have, or on your clients' PCs, and follow all of it on one page.**

It is one small program that sits on each machine. You (or your n8n, Kestra or API) hand it a task; it starts the container, keeps it inside limits, stops it at its time limit and says how it ended. The monitor brings every machine to one page, on your PC or on a web panel of yours.

![The monitor: the fleet's figures, each server's work on its card, the selected one with the jobs running now and its repeats](docs/screenshots/en-monitor.png)

**Shortcuts:** [Everyday commands](docs/COMMANDS.md) · [All docs](docs/README.md) · [FAQ](docs/FAQ.md) · [In one page, with pictures](https://nailtongomes.github.io/shutup-and-run/)

## What do you want to do?

The step-by-step runbooks are in [Portuguese](docs/runbooks/README.md); this table points at the English pages.

| I want to | Go to |
| --- | --- |
| Run robots on a Linux server of mine | [A dedicated Linux server](docs/SERVER.md#install-over-ssh) |
| Run scripts on a Windows VM, the ones already on it too, and open its screen in the browser | [A Windows server](docs/SERVER.md#a-windows-server-scripts-no-wsl-0251), [its desktop](docs/SERVER.md#its-desktop-on-the-web-panel-0312) |
| Ask an AI on my phone whether a client's robot ran, and get its log | [An operations agent](docs/MONITOR-WEB.md#an-operations-agent-0411) |
| Run a small Python script on whichever server has room, from my system or a notebook | [Small scripts](docs/MONITOR-WEB.md#small-scripts-on-whichever-server-has-room-0410) |
| Put a small service or a prototype on, at a path of my domain | [Micro apps](docs/SERVER.md#micro-apps-150) |
| Repeat or schedule a robot | [Jobs that come back](docs/SERVER.md#jobs-that-come-back-by-themselves-repeat-0260), [at set times](docs/SERVER.md#jobs-at-set-times-repeatcron-031) |
| See every machine, read logs, take a job's screen | [The monitor](docs/MONITOR.md) |
| Open it from anywhere and give a client a link | [The web panel](docs/MONITOR-WEB.md) |
| Reach a site from a client's home IP | [Internet sharing](docs/INTERNET.md) |
| Run tasks on a PC a client uses, without getting in the way | [The Windows worker](docs/WINDOWS.md), [how the PC is protected](docs/CLIENT-PC.md) |
| Update the machines | [Everyday commands](docs/COMMANDS.md) |
| Connect n8n, Kestra or my own API | [The API in short](docs/API.md), [examples](examples/README.md) |

## How it works

```text
   you, n8n, Kestra or your API                  the monitor (your PC or web panel)
          |                                               |
          |  POST /v1/jobs, with the token                |  reads, pushes, cancels, opens screens
          v                                               v
   +----------------------+    +----------------------+    +--------------------------+
   | Linux server         |    | Windows VM of yours  |    | A client's Windows PC    |
   | tasks = containers   |    | tasks = scripts      |    | tasks = containers       |
   +----------------------+    +----------------------+    | it asks a URL of yours   |
          \                        /                       | for work                 |
           \__  no open port:   __/                        +--------------------------+
                through your relay
```

- **A task** is an image (or a script, on Windows) with its variables, time limit, and CPU and memory limits. Only what is on the machine's allowlist runs.
- **Each machine has slots.** When it is full it says no at once: it keeps no queue. Your orchestrator, or you, decide where to send the work.
- **A task can come back by itself** on a server: after each run, or at set times.
- **Nothing needs an open port.** A server can be reached through your [relay](docs/SERVER.md#through-your-relay-no-domain-no-port-no-reverse-proxy-0250); a client's PC only dials out.
- **On a client's PC the person comes first:** one job at a time, CPU and memory limits, and the pause button is theirs.

## Quick start

### Linux server

With a relay on the monitor, press **+ New server** and paste the line it gives. Without one, on an Ubuntu with a public address (put your image, and the address that will push the jobs):

```bash
curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh \
  | sudo SHUTUP_AND_RUN_PROFILE=server \
         SHUTUP_AND_RUN_ALLOWLIST=ghcr.io/you/robot \
         SHUTUP_AND_RUN_ALLOW_FROM=203.0.113.20 bash
```

```bash
sudo shutup-and-run doctor
```

### The monitor on your Windows PC

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
shutup-and-run monitor on
```

Open `http://127.0.0.1:8789` and add the server.

### A Windows VM of yours

The line comes from the monitor: **+ New server**, tick that it is a Windows machine and, to open its screen from the web panel, its desktop. [Step by step](docs/SERVER.md#a-windows-server-scripts-no-wsl-0251).

### A client's Windows PC

It needs WSL2 and a URL of yours that hands out the work:

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
shutup-and-run wsl install --poll-url "https://orchestrator.example/poll?user=ana"
```

[Step by step](docs/WINDOWS.md#install).

## Everyday commands

On Linux, with `sudo`. `shur` is the short name of the same program.

| To | Command |
| --- | --- |
| See its state | `shutup-and-run status` |
| Find the problem, with the next step | `shutup-and-run doctor` |
| See the last jobs | `shutup-and-run jobs` |
| Read what the last job printed | `shutup-and-run jobs logs --last` |
| Pause and resume | `shutup-and-run pause --for 2h` · `shutup-and-run resume` |
| Change a setting | `shutup-and-run config set max_slots 8 --apply` |
| Update a Linux machine | `shutup-and-run upgrade` |
| Update a Windows machine | `irm …/install.ps1 \| iex`, the install line |

The whole list, by machine and with curl: [Everyday commands](docs/COMMANDS.md).

## Security, the essentials

- **A server's token is its root password.** Keep it in a secret store, never in code.
- **Three wrong tokens ban the address for 48 hours.** `sudo shutup-and-run bans lift IP` lets it in again.
- **A task is not sandboxed.** It cannot mount the machine's folders, publish ports or run privileged, but it has a network and Docker's default privileges. Run only your own images.
- **A client's PC is not yours.** Whoever uses it can read the poll token and every task's variables. Send only short-lived secrets.
- **The machine's owner decides.** Lending, internet sharing and the certificate are turned on at the machine only.

More: [SECURITY.md](SECURITY.md) and [what the operator accepts](docs/CONVENTIONS.md).

## What it does not do

It has no queue, does not chain tasks, does not retry one that failed and does not choose the machine: that is your orchestrator's. It does not return a task's files or data: the task sends them itself; what it printed stays on the machine for 7 days. It does not run on macOS. The whole list is in [Limits](docs/CONFIGURATION.md#limits).

If you need a control plane that places work across a cluster, look at **Nomad** or **HTCondor**. For a workflow engine with a queue, **Tork**. For CI jobs, the **GitLab** and **GitHub Actions** runners.

## More

- [All docs](docs/README.md), by subject.
- An AI agent that installs or repairs a machine starts at [FOR-AGENTS.md](docs/FOR-AGENTS.md). Every command takes `--json`, asks no question and has a fixed exit code.
- To change the code: [CONTRIBUTING.md](CONTRIBUTING.md). From 1.0.0 on, no `1.x` breaks your integrations or configs ([releases](docs/RELEASES.md)).

MIT license.
