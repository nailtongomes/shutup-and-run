# Contributing

shutup-and-run stays a single static binary: one machine, a slot limit, no queue and no workflow engine.

- Run `cargo test` and `cargo fmt` before sending a change. Agents: read [AGENTS.md](AGENTS.md) first.
- Prefer a smaller patch. If a behavior needs a shortcut, mark it in the code as `// shortcut: <limit>, <when to upgrade>`.
- Do not add another web UI (what there is, and why, is in [AGENTS.md](AGENTS.md)), a database besides the one SQLite history file, cross-machine coordination, or automatic restarts of failed containers.
- Keep examples generic. No private hostnames, addresses, or image names.
- The HTTP API is root-equivalent. See `SECURITY.md`.
- The docs: the README leads to them and stays short; [docs/README.md](docs/README.md) lists them. A page in both languages changes in both. `bash scripts/lint-config.sh` checks every link and anchor.

## Testing

`scripts/smoke.sh` checks a running instance through its API, twelve scenarios, safe on a live machine. On the machine, as root:

```bash
sudo SMOKE_LOCAL=1 SMOKE_IMAGE=ghcr.io/you/worker SMOKE_RESTART_CMD="systemctl restart shutup-and-run" bash scripts/smoke.sh
```

From another machine:

```bash
SMOKE_URL=https://203.0.113.10:8787 SMOKE_TOKEN=... SMOKE_FINGERPRINT=AA:BB:... SMOKE_IMAGE=ghcr.io/you/worker bash scripts/smoke.sh
```

The image needs `sh` and `sleep`; the default is `ghcr.io/nailtongomes/shutup-and-run-smoke`, built from `examples/smoke-image`. A check that needs something you did not give is `SKIP`, with the reason. The header of the script lists every variable.

`scripts/accept.sh` is the developer's test: its own instance against a real Docker daemon, the per-job limits on the container included, and the first-run commands (`demo`, `job validate`, `demo sign` with a mounted certificate). CI runs it and `smoke.sh` on every push, a pull cycle against `tests/poll-mock`, and `smoke.sh` again against a service installed by `install.sh`. A hand test of a Windows PC and a Linux server, step by step, is [docs/TESTING.md](docs/TESTING.md).

## Development

```bash
cargo fmt --all -- --check
```

```bash
cargo clippy --all-targets --locked -- -D warnings
```

```bash
cargo test --locked
```

The static binary that releases ship:

```bash
rustup target add x86_64-unknown-linux-musl && sudo apt-get install -y musl-tools build-essential && CC_x86_64_unknown_linux_musl=musl-gcc cargo build --release --locked --target x86_64-unknown-linux-musl
```

On an ARM machine, `aarch64-unknown-linux-musl` in both places, with `CC_aarch64_unknown_linux_musl=musl-gcc`.

The pictures of the local page in [CLIENT-PC.md](docs/CLIENT-PC.md) come from `bash scripts/screenshots.sh`: a demo worker on its own history, three jobs against Docker, and Playwright in both languages, light, dark and on a phone. Run it again after a change to the page.

A release is a new `version` in `Cargo.toml` reaching `main` (`scripts/bump.sh X.Y.Z`): the workflow makes the tag `v<version>`, attaches the Linux binaries (x86_64 and aarch64), the Windows `.exe`, the Android one and `SHA256SUMS`, publishes the images for amd64 and arm64, then runs the one-line install and the smoke test on a fresh runner.
