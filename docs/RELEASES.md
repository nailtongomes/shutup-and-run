# Releases and versions

A release is a new `version` in `Cargo.toml` reaching `main`: the `release` workflow builds the binaries, creates the tag `v<version>` and publishes them with the images. `scripts/bump.sh X.Y.Z` changes the version everywhere it is named. Nobody pushes a tag by hand, and the owner decides when there is a release.

## Phases

| Versions | Phase | What it means |
|---|---|---|
| `0.1.x` to `0.2.68` | alpha | Anything could change from one release to the next. |
| `0.3.0` to `0.4.14` | beta | In production on the owner's servers. The contract and the configs held within a minor line. |
| `1.0.0` and on | **stable** | Plain semantic versioning: what is below. |

## From 1.0.0 on

- **No `1.x` breaks an integration or a config.** [The integration contract](INTEGRATION-CONTRACT.md), its schemas, the config's keys and the commands' `--json` keep working. A field may be added to an answer; none is removed or changes meaning. Servers, the monitor and PCs of any `1.x` work together in any mix.
- **A patch (`1.0.1`)** fixes; **a minor (`1.1.0`)** adds. A default may change in a minor, and is said here.
- **A break is `2.0.0`,** and so is an update that must happen in an order (servers before the monitor, for instance). Its news on the site and its release say what to do.
- **A version names one release only.** A fix after a release is the next patch, never the same version again. A release is never marked a pre-release on GitHub: `install.sh`, `install.ps1` and `shutup-and-run upgrade` follow GitHub's latest release, which skips pre-releases.

What each one changes:

- **`1.3.0` breaks nothing**, and turns on by itself what `1.1.0` left off: [the folders a server keeps for its robots](SERVER.md#files-a-robot-keeps-110), with 512 MiB for all of them. No robot gets one without `files` in its request. The panel changes the limit and the days, or turns it off, with nothing to run at the machine. A `robot_files` written in the config stays as it is, on or off. Update the panel first, then the servers from it. Going back: an older server forgets what the panel set, and has it off unless its config says so.
- **`1.2.0` breaks nothing**, and changes the panel and the monitor only: servers on `1.1.0` need no update. [A link for one file](MONITOR-WEB.md#a-link-for-one-file-120) of a robot, and [a repeat that moves with its files](MONITOR-WEB.md#move-a-repeat-to-another-server-0414), which `1.1.0` refused. Going back: the links stop working, and end the moves that go on first.
- **`1.1.0` breaks nothing**, and adds what is off until you turn it on: [the folders a server keeps for its robots](SERVER.md#files-a-robot-keeps-110). They need the server on `1.1.0`; an older panel does not show them. Update the panel first, then the servers. Going back: turn `robot_files` off before installing an older release, which refuses a `config.json` with its keys (it then runs on the last copy, or idle), and stop the repeats that use `files`.
- **`1.0.0` breaks nothing** that worked on `0.4.14`, and changes what a server does by itself ([SERVER.md](SERVER.md#what-keeps-the-disk-from-filling-100)). The cleanup runs every day at 01:00 and 13:00, with jobs running, instead of Sundays on an idle server; a `cleanup_hours` you set stays. On Linux, **the log of another container that is past 500 MiB with no limit is cut 10 minutes after the update**: its last 10 MiB stay, read with `docker logs --tail`. If you do not want it, run `shutup-and-run config set container_log_limit 0 --apply` right after the update. The cleanup's route no longer answers `409` `JOBS_RUNNING`. The web panel's notices gain `disk_full`, `cleaned` and `log_cut`, and the event `solved`. Going back: an older server refuses a config with `container_log_limit` (unset it first).

## The beta

- **`0.3.x` and `0.4.x`, a patch:** features and fixes that keep [the integration contract](INTEGRATION-CONTRACT.md), its schemas and every config working. A field may be added to an answer; none is removed or changes meaning. Servers, the monitor and PCs of one minor line work together in any mix, and an older server keeps answering a newer monitor.
- **`0.4.1` breaks nothing.** The owner chose the number; there is no `0.3.17` nor `0.4.0`. A `0.3.x` server, monitor or PC works with it in any mix, and updates to it as to any patch.
- **`0.4.2` changes two defaults of a Windows server** (what a script may use, and the memory kept free: [SERVER.md](SERVER.md#what-a-script-may-use-and-what-the-server-takes-042)). A value set in its config stays.
- **`0.4.3` breaks nothing**, and changes the web panel only: no server needs the update. Going back is another matter: a panel older than `0.4.3` does not open a `web-shares.json` with a link by name, and drops the agents' keys of a `web-agents.json` with a tick or a client's key (it keeps the file aside as `.bad`).
- **`0.4.4` breaks nothing**, and changes the web panel only: its limits by address hold for IPv6, and one address cannot use up the OAuth sign-in of the others.
- **`0.4.5` breaks nothing**, and changes the web panel only. An owner's agent key, one made before it too, can ask for a screenshot; untick it on `/web` for a key that should not. A panel older than `0.4.5` drops the agents' keys of a `web-agents.json` whose ticks were saved by it (it keeps the file aside as `.bad`).
- **`0.4.6` breaks nothing**, and changes the web panel (what an agent's key may ask) and a Windows server: jobs that start together and fetch the same new script no longer fail with `failed to pull image`, nor may one of them run a script half written. The new ticks are off, for the keys already made too. A panel older than `0.4.6` drops the agents' keys of a `web-agents.json` whose ticks were saved by it (it keeps the file aside as `.bad`).
- **`0.4.7` breaks nothing**, and changes the monitor and the web panel only: a way back from a removal, a name typed before what costs most, and the access log says on what. Every page of theirs is headed `ShuR`. A monitor older than `0.4.7` ignores `copies/` and `stopped.json`.
- **`0.4.8` breaks nothing.** A process that got stuck ends itself and is started again; a damaged `monitor.json` opens from its newest copy; a pause may have an end; the web panel keeps you signed in through an update, with the same credential, and can send notices to an address of yours (off). A pause with an end needs the server on `0.4.8`: on an older one the page asks the question it asked before. Coming from `0.4.7`, the panel asks for the credential once more, the same one.
- **`0.4.9` breaks nothing, and changes two defaults of a Linux server:** a job that names no `memory` reserves what its task usually uses instead of its whole limit, and a machine of up to 8 GiB keeps 1 GiB free instead of 2 ([SERVER.md](SERVER.md#four-slots-and-only-two-jobs-049)). A `min_free_memory` set in the config stays. A holder of a server's token may now set its slots and two memories, on by default; `SHUTUP_AND_RUN_REMOTE_MAX_SLOTS=0` turns that off. An older server shows its slots only.
- **`0.4.10` breaks nothing.** The web panel can run small Python scripts on your servers (`POST /api/run`), and nothing runs until you write the label `scripts` on a server and make a key for it. A server updated to `0.4.10` does take that one image from whoever holds its token, with no allowlist entry; `quick_scripts = false` refuses it. Going back: a monitor older than `0.4.10` does not open a `monitor.json` or a snapshot with labels (take them off first), and a panel drops the agents' keys of a `web-agents.json` with a key for scripts (it keeps the file aside as `.bad`).
- **`0.4.11` breaks nothing.** An owner's agent key can find a job by words of its name; the rest of [the operations agent](MONITOR-WEB.md#an-operations-agent-0411) is behind ticks, off for the keys already made. A job with a `callback_url` finds it in `CALLBACK_URL`, and a push whose `job_key` ran before answers with `logs`. A server before it gives only a log's last 200 lines. Going back: a panel older than `0.4.11` drops the agents' keys of a `web-agents.json` where one has a new tick (it keeps the file aside as `.bad`); without one it opens it.
- **`0.4.12` breaks nothing.** The panel remembers for a day, through a restart, where each `job_key` of `POST /api/run` went; a run's status can wait for the end and give its whole output; a server's labels are chips. The callback of a small script gains `run`, from a server of `0.4.12`. A script finds `JOB_KEY` in its env, and `SCRIPT_MARK`, which is the panel's: a request that names `SCRIPT_MARK` itself is refused. Going back: an older panel ignores `web-runs.jsonl`.
- **`0.4.13` breaks nothing.** A `memory` in which no job starts (below 6 MiB, such as `"2"`, which is 2 bytes) is refused at once with `400`; before, it was taken and the job ended as `start_failed`. `1,7g` is read as `1.7g`. A Windows script's live output is its last 256 KiB instead of 1 MiB, what its saved log always was.
- **`0.4.14` breaks nothing.** **Move** takes a repeat to another server, and needs the monitor and both servers on `0.4.14`; an older server shows the button off. A push may make a repeat `paused`, and a holder of a server's token can read a repeat's whole request, secrets included (`GET /v1/repeats/{id}/request`), as it already could its environment. The servers on the page keep a fixed order. Going back: an older monitor ignores `moves.json`; finish the moves first, or a repeat being tested stays paused where it was.
- **The release's name on GitHub carried the phase:** `v0.3.0 (beta)`, with the tag `v0.3.0`.

## What every release has

- The binaries for Linux (x86_64 and aarch64, static), Windows (x86_64) and Android (aarch64), and `SHA256SUMS`.
- The images `ghcr.io/nailtongomes/shutup-and-run`, `-relay` and `-monitor`, at the release's version and `latest`.
- A line on the project's page (`site/`) for a change a person would notice.

Only the three newest releases are kept on GitHub; an older one goes with its tag.
