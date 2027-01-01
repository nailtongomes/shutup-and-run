# Agents

Notes for an AI coding agent in this repository. Decisions live in [docs/DECISIONS.md](docs/DECISIONS.md). What the operator agrees to lives in [docs/CONVENTIONS.md](docs/CONVENTIONS.md). Behavior for callers is in [docs/API.md](docs/API.md) and [docs/CONFIGURATION.md](docs/CONFIGURATION.md); [docs/README.md](docs/README.md) lists every page.

## Rules by area

The rules of one area are in its own file. They bind as much as the ones here: read the file whole before you change what it covers, and write a new rule there. What holds everywhere is below, under **Keep it this shape**.

| Read | Before changing |
|---|---|
| [docs/agents/build.md](docs/agents/build.md) | a build for Windows, Android, musl or ARM; a CI job; a hand test |
| [docs/agents/worker.md](docs/agents/worker.md) | `src/launcher*`, `src/api*`, `src/status*`, `src/screen.rs`, `src/jobs*`, `src/joblogs.rs`, `src/managed*`, `src/certificate.rs` |
| [docs/agents/client-pc.md](docs/agents/client-pc.md) | `src/safety*`, `src/lending.rs`, `src/memory.rs`, `src/resources.rs`, `src/host.rs`, `src/wsl*` |
| [docs/agents/server.md](docs/agents/server.md) | `src/repeat*.rs`, `src/cron.rs`, `src/diagnostics.rs`, `src/upgrade.rs`, `src/capacity.rs`, `src/native*`, `src/desktop*`, `src/reach.rs`, `src/usage.rs`, `src/quick.rs`, `src/permits.rs`, `src/apps.rs`, `src/apps/`, `images/python/`, `scripts/install.*` |
| [docs/agents/internet.md](docs/agents/internet.md) | `src/internet*`, `src/relay*`, `src/tls*`, `src/android.rs`, `examples/relay/` |
| [docs/agents/monitor.md](docs/agents/monitor.md) | `src/monitor.rs`, `src/monitor/`, `src/observe*` |
| [docs/agents/web-panel.md](docs/agents/web-panel.md) | `src/webpanel.rs`, `src/webpanel/`, `src/monitor/web/`, `src/beats.rs`, `src/watch.rs`, `src/analysis.rs`, `src/viewonly.rs`, `src/rfb.rs`, `src/guides.rs` |

**Find the file first.** A big file `src/NAME.rs` keeps what its parts share, and each part is below it, `src/NAME/PART.rs`, with what it does in its first lines: `head -n 3 src/NAME/*.rs`, and `head -n 3 src/monitor/page/*.js` for the monitor's page. Read that one part, not the whole. Tests are in `tests.rs` beside it.

## Build and test

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
shellcheck scripts/*.sh
bash scripts/lint-config.sh
```

`scripts/lint-config.sh` (seconds, in CI's first job) reads every JSON file, resolves the compose files with `examples/relay/.env.example`, checks that every variable `compose.yml` reads is named there, that every picture a Markdown or HTML file names is there and every link between Markdown files leads to a heading that exists, builds the project's page (`site/`, `scripts/build-site.sh`), checks that every Action is named by its commit and that no workflow writes by default, tries what starts a micro app from its code (`tests/apps/start.py`), and parses the monitor's scripts as modules (`node --check`) and holds the parts of its page to what they import (`tests/monitor/imports.mjs`). CI also runs `actionlint` on the workflows and `cargo-deny` (`deny.toml`: RustSec advisories, permissive licenses, crates.io only); `audit.yml` runs the advisories daily, and Dependabot proposes updates monthly. A new advisory that does not apply goes in `deny.toml`'s `ignore`, with its id and why. `ci.yml` runs once a commit, in the pull request and on `main` (where its first job ends the run when the pull request's already passed on exactly these files: `scripts/ci-tested.sh`, which answers no when in doubt), and builds each binary once (`build-*`), for test jobs that run side by side: a new test goes in the shortest job that has what it needs, never at the end of the longest. `release.yml` publishes nothing before `ci.yml` passed on the same commit (`scripts/wait-ci.sh`, the job `ci` that `publish` needs); it builds while it waits. The project's page is `site/` (English at `/`, Portuguese at `/pt/`), with the README's pictures, published by `pages.yml` from `main`; it is for people who will never read the README: no claim there that the README or the docs do not back.

`docs/INTEGRATION-CONTRACT.md` and `docs/schemas/*.schema.json` are the public contract. `src/contract.rs` holds them to the code: it sends every file in `docs/schemas/examples` through the real router, poll parser and callback, and checks what the runner emits against the schemas. A change to a request field, an answer body, a status code or a poll answer form changes the schema, an example and the document in the same patch. `jsonschema` is a development dependency only. `examples/n8n/*.json` were checked by hand against a local n8n; CI does not run n8n.

## Accept and smoke

Needs Docker, and no other container labeled `shutup-and-run=1`.

```bash
cargo build --release --locked
sudo bash scripts/accept.sh target/release/shutup-and-run
```

`SHUTUP_AND_RUN_SMOKE=1` runs all of `scripts/smoke.sh` on that instance. `accept.sh` starts its own process. It does not touch a production `shutup-and-run.service`. Without systemd it runs the binary in the background.

Against an instance that is already up:

```bash
SMOKE_URL=https://127.0.0.1:8787 SMOKE_TOKEN=... bash scripts/smoke.sh
sudo SMOKE_LOCAL=1 bash scripts/smoke.sh
```

Micro apps and the robots' folders on a real Docker, each on a server of its own (with no other micro app or job on the machine), and the apps from the web panel's page (Playwright, `CHROMIUM` for a browser of yours):

```bash
sudo bash scripts/apps.sh target/debug/shutup-and-run
sudo bash scripts/files.sh target/debug/shutup-and-run
sudo -E python3 tests/monitor/apps.py target/debug/shutup-and-run
```

## Keep it this shape

- One machine, one bearer token. An allowlist entry is one repository. `repo` allows `repo:tag` and `repo@digest`. It does not allow `repo-evil`, a wildcard, or someone else's image. Do not loosen that match. On a Windows server ([docs/agents/server.md](docs/agents/server.md)) an entry is a script's address, or a folder of them ending in `/`, matched on the address in its plain form (`native::parse`: no `..`, `%`, query or login), never by a looser rule (what a person puts in the machine's own folder with `POST /v1/scripts/fetch` may come from any address, 0.4.1: [docs/agents/server.md](docs/agents/server.md)); `local:NAME` (0.3.16) is a script of the one folder named at that machine (`local_scripts`, `src/local.rs`), never a path. There are two ways around the list: `poll_any_image`, which applies to a polled task only, never to a push, and needs `poll_url`; and `quick_scripts` (0.4.10), the project's own light image, by push, on a server only ([docs/agents/server.md](docs/agents/server.md)). Do not widen either.
- The runner executes; it does not orchestrate jobs from outside (a server's `repeat`, [docs/agents/server.md](docs/agents/server.md), is its one request started again). A job that was interrupted (`reason` `interrupted`: its container is gone, or stopped non-zero while the worker was not running) is reported once through its own `callback_url` and never started again. A callback is the same body sent until one `2xx` or one hour; do not add a second callback field, a retry of the job, or workflow state.
- A request sets image, env, command, timeout, cpu, memory, shm, and a `concurrency_key` (on a server, also `repeat`). `files` (1.1.0, a push to a server; on by default since 1.3.0) asks for the folder of its robot, which the machine names and places. It does not set mounts, ports, privileged, capabilities, or a network mode. Do not add those fields. A manifest is that same request, fetched once from `manifest_url`; it cannot point at another manifest.
- A worker polls every 30 seconds at the fastest. `config::MIN_POLL_INTERVAL_SECS` is the one number, also the default. A write of a lower value is refused; a load of one runs on the minimum and warns, and never fails. Do not add a way under it, a test switch included: the scripts wait for real polls.
- The poll body is who is asking and what it could lend: `worker`, `os`, `arch`, `version`, `max_slots`, `free_slots`, `cpus`, `memory_bytes`. Do not put the machine's config, tokens, job history, or a self-reported address in it. The only requests to the poll URL besides a poll are the probe of `config check` (the same body with `free_slots` 0 and no token) and the one of `internet on --discover`, sent once when the person turns internet sharing on, which asks where the relay is (`"lend": "internet"`, schemas `internet-discovery-*`).
- A Linux machine is the owner's and trusted, but a client's VM that is a server ([docs/RECEITA-VM-CLIENTE.pt-BR.md](docs/RECEITA-VM-CLIENTE.pt-BR.md), 0.3.1: a recipe, no mode of its own; its line joins the relay as its own id only). A Windows machine is a client's PC and is not (a Windows server, [docs/agents/server.md](docs/agents/server.md), is the owner's): assume its user can read the poll token and every task's env. The poll URL decides which machines get work.
- No `schema_version` and no register call. A request is not versioned; the poll body's `version` is how a server tells releases apart. Enrollment is the first poll with a token the server has not seen.
- Unknown JSON fields and unknown TOML fields stay rejected. A machine has one config source: `config.json` (every key, tokens included, mode 600, no environment on top), or `config.toml` plus environment. `poll_token` is not a TOML key; on a `config.toml` machine it is `SHUTUP_AND_RUN_POLL_TOKEN` only.
- `config.json` is written only through `config::save_json`, which validates first. Nothing invalid reaches the disk, and a file damaged some other way must not stop the service (`Settings::load_json` falls back). A new key goes in `config::KEYS`, in `docs/schemas/worker-config.schema.json`, and gets a place: the open form, the locked form, or CLI only.
- The agent CLI (`config`, `status`, `doctor`, `jobs`, `managed`, `pause`, `resume`) never asks a question, takes `--json`, and keeps its exit codes: 0, 1 failed, 2 usage, 3 invalid. A line that is not ok carries one next step, `hint` (also printed as `fix`, its name until 0.2.9; one sentence, never two). Nothing it prints, and nothing in `doctor --report`, may carry a secret, or a value of the poll URL's query (`config::mask_query`): those may be a person's tax id or e-mail.
- Every error and warning code has a hint in `src/hints.rs`, in English and Portuguese, and a row in `docs/FOR-AGENTS.md`. A new code gets both in the same patch; a test fails otherwise. The hint is the only place a next step is written: a check names its code and, when the sentence needs it, one detail (`.with(...)` fills the `{}`).
- No queue, no scheduler beyond the three managed policies, no web UI beyond that one local page (and internet sharing's, with its pause and stop, and the monitor's, and the web panel), no access to them from the network but the web panel's, no second database, no cross-machine coordination, and no automatic restart of a container that exits other than a managed `always` one and a micro app (1.5.0, [docs/agents/server.md](docs/agents/server.md)).
- The README says what the project is for and leads to the rest; it is not the reference. A new feature goes in the page of its area, a command people type often in `docs/COMMANDS.md`, a new use case or a step that changed in `docs/runbooks/`. `README`, `COMMANDS`, `MONITOR`, `CLIENT-PC`, `CONFIGURATION`, `API` and `docs/README` are in English and Portuguese: change both in the same patch. The runbooks are in Portuguese only, and name the buttons as the page does.
- No secrets, tokens, or credentials in the repo, in examples, or in logs. Do not print `SHUTUP_AND_RUN_TOKEN`.
- Nobody enters each server for a new feature (1.3.0, the owner's rule). What a server gains works from the update on, with the least limit that is useful and safe, and its limits are changed from the panel, in force at once. A key that only the machine sets is for a path, a token or an address, or for what would open the machine to who holds the token; say in `docs/DECISIONS.md` which one it is.
- A file that has grown past about 2,000 lines without its tests gives its next part a file of its own, below it (`src/webpanel/gate.rs`), and a `mod tests` as long as that is `tests.rs` there: `use super::*`, and what the parent needs `pub(super)`. A new page part goes in `PAGE_SCRIPTS` (`src/monitor/pages.rs`). The move is a patch of its own, with no other change in it.
- Prefer a smaller patch. A shortcut in code is marked `// shortcut: <limit>, <when to upgrade>`.
- A choice a later reader would second-guess goes in `docs/DECISIONS.md`: context, the decision, and what it costs.
- A release is a new `version` in `Cargo.toml` reaching `main`: the `release` workflow builds, creates the tag `v<version>` and publishes. `scripts/bump.sh X.Y.Z` changes it everywhere it is named (`Cargo.toml`, `Cargo.lock`, the example compose files' images). Nobody pushes a tag by hand. So a version bump is the release: bump only when the owner asked for one. Since 1.0.0 ([docs/RELEASES.md](docs/RELEASES.md)) no `1.x` breaks the contract or a config: a patch fixes, a minor adds, a break is `2.0.0`. A release is never marked a pre-release, since `install.sh` and `upgrade` follow the latest release. `install.sh` on `main` is what that release's one-line install fetches.
