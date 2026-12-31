# Everyday commands

[Português](COMMANDS.pt-BR.md) · [All docs](README.md)

What you type every week, by machine. Everything takes `--json`, nothing asks a question, and `shur` is the same program under a short name.

**Where are you?** [Linux server](#linux-server) · [Windows server](#windows-server) · [A client's Windows PC](#a-clients-windows-pc-wsl) · [A machine that lends its internet](#a-machine-that-lends-its-internet) · [Relay](#relay) · [Web panel](#web-panel) · [From afar, with curl](#from-afar-with-curl)

**Not sure what is wrong?** Always start here. Each line with a problem has the next step in `hint:`.

```bash
shutup-and-run doctor        # on Linux, with sudo
```

## Linux server

| To | Command |
| --- | --- |
| See its state | `sudo shutup-and-run status` |
| Find the problem | `sudo shutup-and-run doctor` |
| See the last jobs | `sudo shutup-and-run jobs --limit 20` |
| Read what a job printed | `sudo shutup-and-run jobs logs --last` or `jobs logs ID --tail 50` |
| Pause and resume | `sudo shutup-and-run pause --for 2h` · `sudo shutup-and-run resume` |
| Update | `sudo shutup-and-run upgrade` (`--check` only asks) |
| Change the slots | `sudo shutup-and-run config set max_slots 8 --apply` |
| Let robots keep files between runs | On from `1.3.0`: the limit is in **Robots' files**, on the panel. An older server: `sudo shutup-and-run config set robot_files true --apply` |
| Change the allowed images | **Permissions**, on the server's card (1.4.0), or `sudo shutup-and-run config set allowlist ghcr.io/you/robot,ghcr.io/you/other --apply` |
| Put a small service on, at a path of your domain | **Micro apps**, on the web panel (1.5.0), from an image or from Python code on GitHub (1.6.0): [how](MONITOR-WEB.md#micro-apps-150) |
| See the config, no secrets | `sudo shutup-and-run config show` |
| Read the token | `sudo shutup-and-run config get token --reveal` |
| Let a banned address in | `sudo shutup-and-run bans` · `sudo shutup-and-run bans lift 203.0.113.5` |
| Read the service's log | `journalctl -u shutup-and-run -n 100` (`-f` follows) |
| Restart the service | `sudo systemctl restart shutup-and-run` (jobs keep running) |
| Use a private image | `sudo docker login ghcr.io -u YOU` |

`config set allowlist` replaces the whole list: write every image, separated by commas.

On a plain install (`install.sh` without `SHUTUP_AND_RUN_PROFILE=server` and without the monitor's line), the config is `/etc/shutup-and-run/config.toml` and the token is in `/etc/shutup-and-run/env`: edit the file and restart the service ([recipes](RECIPES.md#change-the-allowlist-or-the-slot-count)).

## Windows server

In PowerShell, as the user who stays signed in. No `sudo`.

| To | Command |
| --- | --- |
| See its state | `shutup-and-run status` |
| Find the problem | `shutup-and-run doctor` |
| See jobs and logs | `shutup-and-run jobs` · `shutup-and-run jobs logs --last` |
| Pause and resume | `shutup-and-run pause --for 2h` · `shutup-and-run resume` |
| Change the slots | `shutup-and-run config set max_slots 2 --apply` |
| Run the VM's own scripts from the monitor | `shutup-and-run config set local_scripts C:\robos\scripts --apply` |
| Download from the monitor the files its scripts leave | `shutup-and-run config set local_outputs C:\robos\output --apply` |
| Restart the VM from the monitor, when it empties | On from `1.4.0`: **Restart machine**, on its card. An older server: `shutup-and-run config set remote_restart true --apply` |
| End the drivers and Pythons other scripts left | [`clean-leftovers.ps1`](../examples/windows/clean-leftovers.ps1) `-DryRun` first: [what a cleanup may end](SERVER.md#cleanup-scripts-of-your-own) |
| Change the allowed scripts | **Permissions**, on the server's card (1.4.0), or `shutup-and-run config set allowlist https://scripts.example.com/rpa/ --apply` |
| Update | **Update** in the monitor, or `shutup-and-run upgrade`, with the server empty: it ends the scripts running |
| Update one older than 0.3.14 | the line below, once |

```powershell
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

Turn on its desktop on the web panel, on a server **already installed**:

```powershell
$env:SHUTUP_AND_RUN_DESKTOP = "1"
irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex
```

On a new machine the line comes from the monitor's **+ New server** ([A Windows server](SERVER.md#a-windows-server-scripts-no-wsl-0251)).

## A client's Windows PC (WSL)

| To | Command |
| --- | --- |
| See its state | `shutup-and-run status` |
| Find the problem | `shutup-and-run doctor` |
| Read what the last job printed | `shutup-and-run jobs logs --last` |
| Pause and resume | `shutup-and-run pause --for 2h` · `--for day` · `--until 08:00` · `resume` |
| Lend only at some hours | `shutup-and-run config set lend_hours "mon-fri 19-07; sat,sun" --apply` |
| Restart the worker | `shutup-and-run wsl stop`, then `shutup-and-run wsl start` |
| Read the worker's log | `shutup-and-run wsl logs` |
| How much of the PC WSL may use | `shutup-and-run wsl limits` |
| Update | the same `irm … \| iex` line as above |
| Rebuild a broken worker, keeping its config | `shutup-and-run wsl reset` |
| Remove | `shutup-and-run wsl uninstall --purge` |

`wsl stop` ends the jobs that are running. The person at the PC does most of this on the page `http://127.0.0.1:8787/`.

## A machine that lends its internet

On Linux, with `sudo`.

| To | Command |
| --- | --- |
| Turn on | the line of **+ New PC** in the monitor |
| See whether it is connected | `shutup-and-run internet status` |
| Pause and resume | `shutup-and-run internet pause --for 1h` · `internet resume` |
| Turn off | `shutup-and-run internet off` (`--forget` forgets the password too) |

## Relay

In the compose folder, `/opt/relay` for example.

| To | Command |
| --- | --- |
| See whether it is up | `sudo docker compose ps` |
| Read its log | `sudo docker compose logs relay --tail 50` |
| See the certificate's renewal | `sudo docker compose logs certbot --tail 20` |
| Update | change the version in `image:` and run `sudo docker compose up -d` |
| Read a new certificate now | `sudo docker compose kill -s HUP relay` |

Is a PC connected? (it answers `"connected":true`)

```bash
curl https://ID:PASSWORD@relay.example.com:8080/status
```

## Web panel

In the panel's compose folder.

| To | Command |
| --- | --- |
| Read its log | `docker compose logs monitor --tail 50` |
| Update | change the version in `image:` and run `docker compose up -d` |
| Change the administrator's credential | `docker compose exec monitor /shutup-and-run monitor web-credential --dir /data` |

A new credential ends every open session.

## From afar, with curl

Prefer the monitor. For a script, set once:

```bash
SAR=https://relay.example.com:7000/s/my-server    # or https://IP:8787 with --cacert sar-cert.pem
AUTH="Authorization: Bearer $SAR_TOKEN"
```

```bash
curl -s -H "$AUTH" $SAR/health                                  # state and slots
curl -s -H "$AUTH" "$SAR/v1/jobs?state=running"                 # what runs now
curl -s -H "$AUTH" "$SAR/v1/jobs?state=ended&limit=20"          # what ended
curl -s -H "$AUTH" "$SAR/v1/jobs/ID?logs=true"                  # one job and its log
curl -s -H "$AUTH" -X DELETE $SAR/v1/jobs/ID                    # cancel
curl -s -H "$AUTH" $SAR/v1/repeats                              # repeats and schedules
curl -s -H "$AUTH" -X POST $SAR/v1/repeats/ID/run               # start a repeat now
curl -s -H "$AUTH" -X POST -d '{"draining":true}'  $SAR/v1/drain   # pause (false resumes)
curl -s -H "$AUTH" -X POST -d '{"draining":true,"for_secs":3600}' $SAR/v1/drain   # for 1 hour, then it resumes by itself (0.4.8)
curl -s -H "$AUTH" -X POST $SAR/v1/upgrade                      # update an empty server
```

Push a job:

```bash
curl -s -H "$AUTH" -H 'Content-Type: application/json' $SAR/v1/jobs \
  -d '{"image":"ghcr.io/you/robot:1.0","job_key":"order-1001","timeout_secs":900,"env":{"COMPUTERNAME":"Invoice robot"}}'
```

`202` accepted, `200` that `job_key` already ran here, `429` full, `503` paused or short of memory or disk. More: [the API in short](API.md).
