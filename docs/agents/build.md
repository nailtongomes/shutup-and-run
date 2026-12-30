# Building and testing beyond Linux

Rules for an AI coding agent, as binding as those of [AGENTS.md](../../AGENTS.md): the Windows `.exe`, the Android binary, the musl and ARM releases, and the hand tests.

`scripts/install.ps1` and `scripts/shutup-and-run.bat` have no linter in CI. The `.bat` is ASCII with CRLF line ends (`.gitattributes`). Keep it short and keep its checksum logic the same shape as `install.sh`.

The Windows `.exe` (`src/wsl.rs`, the WSL2 supervisor) is built on `windows-latest` in CI with the MSVC toolchain. From Linux it cross-compiles for a check, with `rustup target add x86_64-pc-windows-gnu` and `apt-get install gcc-mingw-w64-x86-64`:

```bash
cargo clippy --all-targets --locked --target x86_64-pc-windows-gnu -- -D warnings
cargo build --release --locked --target x86_64-pc-windows-gnu
```

The parts of `src/wsl.rs` that shell out to `wsl.exe` and `schtasks.exe` can only run on Windows 11 with WSL2. Their pure parts (flag parsing, `wsl --list` decoding, the rendered config, checksum matching) are unit tested everywhere. `tests/poll-mock/poll_mock.py` is a stand-in poll URL for tests, and `tests/poll-mock/cycle.sh` runs it against a worker in CI. `tests/windows-sandbox/run.ps1` is a hand test in Windows Sandbox, as a user who is not an administrator, of `install.ps1` and the logon task; it cannot run WSL2. `shutup-and-run wsl doctor` on a machine without WSL must stop at its first line and exit 1; CI checks that on a Windows runner.

The Android binary (a phone in Termux: internet sharing only, `src/android.rs`) links Android's own C library, never a static one: a static binary has no DNS there. It is built with the NDK (`ANDROID_NDK_LATEST_HOME` on GitHub's runners); `tests/internet/termux.sh` runs the x86_64 build in termux/termux-docker, with `scripts/install-termux.sh`, in CI too:

```bash
rustup target add aarch64-linux-android x86_64-linux-android
export $(bash scripts/android-ndk.sh PATH_TO_NDK)
cargo clippy --all-targets --locked --target aarch64-linux-android -- -D warnings
cargo build --release --locked --target x86_64-linux-android
bash tests/internet/termux.sh target/x86_64-linux-android/release/shutup-and-run
```

The release binary is static musl. SQLite is bundled, so the link needs a C compiler and `musl-gcc`:

```bash
rustup target add x86_64-unknown-linux-musl
sudo apt-get install -y musl-tools build-essential
CC_x86_64_unknown_linux_musl=musl-gcc cargo build --release --locked --target x86_64-unknown-linux-musl
```

The release also has `aarch64-unknown-linux-musl`, for an ARM server, built natively on GitHub's ARM runner (`ubuntu-24.04-arm`): the `build-musl`, `musl` and `relay-tls` jobs of CI are a matrix of the two, each installed by `install.sh` and smoked, and the aarch64 `musl` also runs `cargo test`. `install.sh` picks the asset by `uname -m`; the images are amd64 and arm64, one tag per architecture and the plain tag listing both. Windows stays x86_64. The aarch64 binary is built on ARM, not cross-compiled, and the images only copy a release binary into scratch, so no emulator is needed: keep a `RUN` out of those Dockerfiles.

The GitHub-hosted image already has shellcheck. CI installs `musl-tools` with `scripts/ci-apt.sh`. Each `apt-get` is capped. If it fails, the script leaves `azure.archive.ubuntu.com` and retries against `archive.ubuntu.com`, then `mirrors.kernel.org`.

`tests/server/ram.py` (Python 3, 0.4.13) is the service's own peak of memory, case by case, on Linux and Windows: over 100 MiB fails.

`tests/windows-server/estresse.py` (Python 3, standard library) loads a Windows server of its own, on a temporary folder, port and token: bursts, short jobs, crashes, hostile requests, the folder of scripts. CI runs it short, in `windows-tests`; [RUNBOOK-ESTRESSE.pt-BR.md](../RUNBOOK-ESTRESSE.pt-BR.md) is the long form, for an agent on a test VM. An `OK`/`FALHA` line is a rule of the service: a new limit gets one there. On Linux it needs a build with `config::WINDOWS_EXE` true, which is never committed.

`tests/internet/relay-load.py` (Python 3, a hand test, not CI) sends a burst of streams through a real relay from simulated PCs, or freezes one PC of a login of several (`--scenario fall`), and prints what opened, how fast, and the relay's memory, files and CPU; its numbers are in docs/INTERNET.md, "How many at once".

The scratch image is the Dockerfile with the musl binary copied to `./shutup-and-run` first. `scripts/size.sh` measures the launcher's RAM and CPU. It is not part of CI. Neither is `scripts/screenshots.sh`, which makes the pictures of the local page (docs/CLIENT-PC.md) again (Docker, and node with Playwright); a change to the page runs it. `scripts/monitor-screenshots.sh` does the same for the monitor's, against a made-up scene (`scripts/monitor-scene.py`: documentation addresses, a demo token, no Docker); a change to the monitor's page runs it. The numbers and the reservation to make for the process are in [docs/SIZING.md](../SIZING.md).

A workflow takes an Action by its full commit with the version in a comment, sets `permissions: contents: read` at the top and asks for more in the job that needs it, and checks out with `persist-credentials: false` (`scripts/lint-config.sh` holds the three). A job that writes to the repository does not build. A new Action: read what its commit is with `git ls-remote`, never from a page. `dtolnay/rust-toolchain` is a commit of its `master`, with `toolchain:` said.
