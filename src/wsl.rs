//! Windows 11 supervisor. `shutup-and-run.exe wsl ...` puts the Linux
//! service inside a WSL2 distribution of its own and keeps it running.
//!
//! The .exe does not start containers itself. It imports an Ubuntu rootfs as
//! the distribution `shutup-and-run`, installs Docker Engine and the musl
//! binary inside it, writes a pull-only config there, and runs that binary
//! with `wsl.exe` as a scheduled task at logon. Docker Desktop is not used.
//!
//! Every command here is a thin shell-out to `wsl.exe` or `schtasks.exe`.
//! The functions that build command lines, parse `wsl.exe` output and render
//! config files are pure and tested on any platform. The commands that need
//! Windows say so when `wsl.exe` is not found.

mod doctor;
mod download;
mod install;
mod limits;
mod supervise;
mod tasks;
mod update;

mod readings;

use crate::cli::{check, report, soft, Check};
use crate::config::JsonMap;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

pub(crate) use readings::host_feed;
use readings::*;
#[cfg(windows)]
pub(crate) use readings::{host_cpu_times, own_memory_peak};

pub(crate) use doctor::*;
pub(crate) use download::*;
pub(crate) use install::*;
pub(crate) use limits::*;
#[cfg(windows)]
use supervise::session;
pub(crate) use supervise::*;
pub(crate) use tasks::*;
pub use update::*;

/// The WSL distribution this supervisor owns. Nothing else lives in it.
pub const DISTRO: &str = "shutup-and-run";
/// The scheduled task that runs `wsl serve --background` at logon.
pub const TASK_NAME: &str = "shutup-and-run";

const ROOTFS_FILE: &str = "ubuntu-noble-wsl-amd64-24.04lts.rootfs.tar.gz";
const ROOTFS_URL: &str =
    "https://cloud-images.ubuntu.com/wsl/releases/24.04/current/ubuntu-noble-wsl-amd64-24.04lts.rootfs.tar.gz";
const MUSL_ASSET: &str = "shutup-and-run-x86_64-unknown-linux-musl";
const RELEASE_URL: &str = "https://github.com/nailtongomes/shutup-and-run/releases/download";

const INNER_BIN: &str = "/usr/local/bin/shutup-and-run";
const INNER_SERVE: &str = "/usr/local/bin/shutup-and-run-serve";
const INNER_CONFIG: &str = "/etc/shutup-and-run/config.json";
/// What installs up to 0.2.4 wrote. Read once, to carry the settings over.
const OLD_CONFIG: &str = "/etc/shutup-and-run/config.toml";
const INNER_STATUS: &str = "/var/lib/shutup-and-run/status.json";
const HOST_BACKUP: &str = "config.backup.json";
const SHORTCUT_FILE: &str = "shutup-and-run.url";
const INNER_ENV: &str = "/etc/shutup-and-run/env";
const INNER_LISTEN: &str = "127.0.0.1:8787";

/// The service's process name inside the distribution, as `pgrep -x` sees it.
const SERVICE_PROCESS: &str = "shutup-and-run";
const SUPERVISOR_LOCK: &str = "supervisor.lock";

const DEFAULT_SMOKE_IMAGE: &str = "hello-world";
const LOG_FILE: &str = "supervisor.log";
const LOG_ROTATE_BYTES: u64 = 10 * 1024 * 1024;
const RESTART_MIN: Duration = Duration::from_secs(5);
const RESTART_MAX: Duration = Duration::from_secs(60);

/// Step 4 of the install, in order. Ubuntu's docker.io has a systemd unit and
/// no init script, so the daemon is started by systemd, which `/etc/wsl.conf`
/// turns on. Each script is safe to run again on a machine that has it all.
const DOCKER_STEPS: &[(&str, &str)] = &[
    (
        "apt-get update",
        "DEBIAN_FRONTEND=noninteractive apt-get update -q",
    ),
    (
        "apt-get install docker.io",
        "DEBIAN_FRONTEND=noninteractive apt-get install -y -q docker.io curl ca-certificates openssl",
    ),
    (
        "creating the config and data directories",
        "mkdir -p /etc/shutup-and-run /var/lib/shutup-and-run",
    ),
    (
        "starting docker with systemd",
        "if [ ! -d /run/systemd/system ]; then \
         echo 'systemd is not running in this distribution, so nothing can start docker.' >&2; \
         echo 'It needs WSL 0.67.6 or newer: run `wsl --update`, then this install again.' >&2; \
         exit 1; fi; \
         systemctl enable --now docker 2>&1; \
         i=0; until docker info >/dev/null 2>&1; do i=$((i + 1)); \
         if [ \"$i\" -ge 60 ]; then \
         echo 'dockerd did not answer within 60s' >&2; \
         systemctl status docker --no-pager -l 2>&1 | tail -n 12; \
         journalctl -u docker --no-pager -n 12 2>&1; \
         exit 1; fi; sleep 1; done",
    ),
];

/// The systemd journal of the distribution (dockerd, systemd) keeps up to
/// 10% of the disk, 4 GB, by default. On a client's PC it keeps 100 MB, the
/// oldest going first. Written by the install and by every update, so a PC
/// installed before has it too; a failure is a warning.
pub(crate) const JOURNAL_CAP_SCRIPT: &str = "mkdir -p /etc/systemd/journald.conf.d && \
     printf '[Journal]\\nSystemMaxUse=100M\\nRuntimeMaxUse=50M\\n' \
     > /etc/systemd/journald.conf.d/shutup-and-run.conf && \
     systemctl restart systemd-journald";

fn cap_journal() {
    match sh_in_distro(JOURNAL_CAP_SCRIPT, None, SHORT) {
        Ok(out) if out.ok() => println!("    the system journal keeps 100 MB at most"),
        _ => println!("    warning: could not cap the system journal; it keeps its default size"),
    }
}

/// Run inside the distribution before the VM goes away: by `wsl stop` with
/// 10 seconds, and at sign-out or shutdown with the 3 that Windows leaves.
/// The service goes first so it takes no new task.
pub(crate) fn graceful_stop_script(grace_secs: u32) -> String {
    format!(
        "pkill -TERM -x shutup-and-run; \
         ids=$(docker ps -q --filter label=shutup-and-run=1 2>/dev/null); \
         [ -z \"$ids\" ] || docker stop -t {grace_secs} $ids >/dev/null"
    )
}

/// Run inside the distribution before a re-install writes the new config and
/// env: the service that read the old ones must be gone first, so the next
/// start is the only process there is and it reads the new files. SIGTERM
/// leaves the containers alone, and the service may take 30 seconds to settle
/// a job that is still pulling, so SIGKILL waits for 35.
pub(crate) fn stop_service_script(process: &str) -> String {
    format!(
        "pkill -TERM -x {process}; i=0; \
         while pgrep -x {process} >/dev/null; do i=$((i + 1)); \
         [ $i -eq 35 ] && pkill -KILL -x {process}; \
         [ $i -ge 40 ] && exit 1; sleep 1; done"
    )
}

const FAIL_LINES: usize = 20;
const SERVICE_WAIT_SECS: u32 = 20;
/// After an install the service must answer, so it gets longer than a doctor
/// run by hand: dockerd may still be starting.
const INSTALL_SERVICE_WAIT_SECS: u32 = 60;
const LOCK_TRIES: u32 = 20;
const SHORT: Duration = Duration::from_secs(30);
const DISTRO_START: Duration = Duration::from_secs(120);
const APT: Duration = Duration::from_secs(20 * 60);
const SMOKE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct WslError(pub String);

type WslResult<T> = Result<T, WslError>;

fn err(msg: impl Into<String>) -> WslError {
    WslError(msg.into())
}

pub fn usage() -> &'static str {
    "\
shutup-and-run wsl doctor [--smoke-image IMAGE] [--json] [--report]
    check WSL2, the shutup-and-run distribution, Docker inside it, run one
    container as a smoke test, then the config, the service, a forgotten
    pause, bans and the poll URL. Every failed line has a `hint:`. --report
    adds a report without secrets and a link that opens a GitHub issue.
    Exit 1 when something is wrong. `shutup-and-run doctor` is the same.

shutup-and-run wsl install [--poll-url URL] [options]
    create the distribution, install Docker and the Linux binary in it, write
    config.json, register the logon task, put a shortcut to the local page on
    the desktop, and run the doctor. Safe to run again: a re-install keeps
    the config the machine has and changes only the options given here.
    Without a poll URL the worker is idle: only the doctor's smoke test runs.
    SHUTUP_AND_RUN_POLL_TOKEN is the token the poll URL knows this machine
    by. Unset, the machine keeps the one it has or makes its own, and the
    poll URL decides whether to serve it.
    Afterwards the config changes with `shutup-and-run config set`, not here.
      --max-slots N              containers at once (default 1)
      --poll-interval-secs N     default 30, and not less
      --language en|pt           language of the hints and of the local page (default en)
      --worker-name NAME         default: the computer name
      --smoke-image IMAGE        default hello-world
      --rootfs PATH              a downloaded Ubuntu WSL rootfs (skips the download)
      --bin PATH                 the musl binary (skips the download)
      --wsl-memory SIZE          the WSL2 memory limit, like 4GB (default: 40% of the RAM)
      --wsl-processors N         the WSL2 processor limit (default: half of them)
                                 Both go to %UserProfile%\\.wslconfig when that file does
                                 not exist. A file that exists is never changed here,
                                 and without these options none is written on a PC
                                 that has other WSL distributions: see `wsl limits`.
      --no-task                  do not register the scheduled task
      --owner-consent            the owner of this PC agreed in the contract to lend it
                                 under every safety warning: record that consent, so a
                                 small or busy PC does not wait for someone to authorize
                                 on its page. Blocked conditions still block.

shutup-and-run wsl update [--bin PATH]
    after a new .exe: put the Linux binary of the same version in the
    distribution and restart the service on it. The config, the poll token,
    the job history and Docker are not touched. A binary that does not start
    is put back, and the command exits 1. install.ps1 runs this when it
    updates a machine. With no distribution there is nothing to update.

shutup-and-run wsl reset [--factory] [install options]
    factory reset for a machine that broke: delete the distribution with its
    containers, images and job history, and install it again. The config
    (poll URL, slots, this machine's poll token) is kept. --factory forgets
    it too: the machine comes back idle, with a new poll token that the poll
    URL has to approve again.

shutup-and-run wsl serve [--background]
    run the service inside the distribution and restart it if it exits.
    --background writes only to the log. The logon task runs it under a
    headless console host, so no window opens.

shutup-and-run wsl start | stop
    start or end the scheduled task. stop gives running containers SIGTERM
    and 10 seconds, then terminates the distribution.

shutup-and-run wsl logs [--lines N]
    print the end of the supervisor log (default 100 lines).

shutup-and-run wsl uninstall [--purge]
    delete the task and the distribution. --purge also removes the data folder.

shutup-and-run wsl limits [--memory SIZE] [--processors N] [--apply] [--json]
    how much of this PC WSL2 may take. Prints the PC's RAM and processors,
    the budget (40% of the RAM, half the processors, or what the flags say)
    and what %UserProfile%\\.wslconfig says. Exit 1 when the file lets WSL2
    take more. --apply writes memory= and processors= under [wsl2], keeps
    every other line and saves the old file as .wslconfig.bak. .wslconfig
    covers every WSL2 distribution of this user, and a change takes effect
    when WSL restarts; this program never runs `wsl --shutdown`.

shutup-and-run wsl task register | remove
    only the logon task: what install and uninstall do with it. Needs no WSL."
}

pub async fn cli(args: &[String]) -> ExitCode {
    let (sub, rest) = match args.split_first() {
        Some((sub, rest)) => (sub.as_str(), rest),
        None => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    let result = match sub {
        "doctor" => doctor_cli(rest).await,
        "install" => install_cli(rest).await,
        "update" => update_cli(rest).await,
        "reset" => reset_cli(rest).await,
        "serve" => serve_cli(rest),
        "start" => start_cli(),
        "stop" => stop_cli(),
        "logs" => logs_cli(rest),
        "uninstall" => uninstall_cli(rest),
        "task" => task_cli(rest),
        "limits" => limits_cli(rest),
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("shutup-and-run wsl: {e}");
            eprintln!("hint: {}", crate::hints::hint("FAILED"));
            ExitCode::from(1)
        }
    }
}

// ---------------------------------------------------------------------------
// Flags

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    values: HashMap<String, String>,
    switches: Vec<String>,
}

impl Flags {
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.switches.iter().any(|s| s == key)
    }
}

/// `--key value` pairs for `valued`, bare `--key` for `switches`. Anything
/// else is an error, so a typo does not silently install with defaults.
pub(crate) fn parse_flags(args: &[String], valued: &[&str], switches: &[&str]) -> WslResult<Flags> {
    let mut flags = Flags::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v.to_string())),
            _ => (arg, None),
        };
        if switches.contains(&key) {
            if inline.is_some() {
                return Err(err(format!("{key} takes no value")));
            }
            flags.switches.push(key.to_string());
            i += 1;
        } else if valued.contains(&key) {
            let value = match inline {
                Some(v) => v,
                None => {
                    i += 1;
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| err(format!("{key} needs a value")))?
                }
            };
            if value.is_empty() {
                return Err(err(format!("{key} is empty")));
            }
            flags.values.insert(key.to_string(), value);
            i += 1;
        } else {
            return Err(err(format!("unknown argument {arg}")));
        }
    }
    Ok(flags)
}

fn parse_count(
    flags: &Flags,
    key: &str,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) -> WslResult<u64> {
    match flags.get(key) {
        None => Ok(default),
        Some(raw) => {
            let n: u64 = raw
                .parse()
                .map_err(|_| err(format!("{key} is not a number")))?;
            if !range.contains(&n) {
                return Err(err(format!(
                    "{key} must be between {} and {}",
                    range.start(),
                    range.end()
                )));
            }
            Ok(n)
        }
    }
}

// ---------------------------------------------------------------------------
// Paths

/// Where the supervisor keeps the rootfs, the vhd, the log and a copy of the .exe.
pub(crate) fn data_dir() -> PathBuf {
    if let Ok(base) = std::env::var("ProgramData") {
        if !base.trim().is_empty() {
            return PathBuf::from(base).join("shutup-and-run");
        }
    }
    if cfg!(windows) {
        PathBuf::from(r"C:\ProgramData\shutup-and-run")
    } else {
        // Not a Windows machine: only here so the paths exist in tests.
        std::env::temp_dir().join("shutup-and-run-wsl")
    }
}

fn log_path() -> PathBuf {
    data_dir().join(LOG_FILE)
}

/// The sha256 of the `.wslconfig` the install wrote, kept next to the
/// config. Only a file that still has it is removed by the uninstall.
const WSLCONFIG_MARK: &str = "wslconfig.sha256";

fn wslconfig_path() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(|p| PathBuf::from(p).join(".wslconfig"))
}

// ---------------------------------------------------------------------------
// Running commands

#[derive(Debug)]
struct Output {
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    fn ok(&self) -> bool {
        self.status == Some(0)
    }

    fn text(&self) -> String {
        let mut text = decode_console(&self.stdout);
        let errors = decode_console(&self.stderr);
        if !errors.trim().is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&errors);
        }
        text
    }

    fn one_line(&self) -> String {
        let text = self.text();
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .to_string();
        match self.status {
            Some(0) => line,
            Some(code) => format!("exit {code}: {line}"),
            None => format!("timed out: {line}"),
        }
    }

    /// For a step that failed: how it ended and the end of what it printed,
    /// stdout then stderr. The end, because the start is the part that worked.
    fn tail(&self, lines: usize) -> String {
        let text = self.text();
        let all: Vec<&str> = text
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .collect();
        let ended = match self.status {
            Some(code) => format!("exit {code}"),
            None => "timed out".to_string(),
        };
        let mut out = ended;
        for line in &all[all.len().saturating_sub(lines)..] {
            out.push_str("\n    ");
            out.push_str(line);
        }
        out
    }
}

/// The error of a failed step: what it was, the command, and its last lines.
fn step_failed(what: &str, command: &str, out: &Output) -> WslError {
    err(format!(
        "{what} failed\n  command: {command}\n  {}",
        out.tail(FAIL_LINES)
    ))
}

/// `wsl.exe` writes UTF-16LE to a pipe for `--list` and `--status`, and UTF-8
/// for what a Linux process prints. A NUL byte in the first bytes tells them apart.
pub(crate) fn decode_console(bytes: &[u8]) -> String {
    let looks_utf16 = bytes.len() >= 2 && bytes.iter().take(64).any(|b| *b == 0);
    if looks_utf16 {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
    } else {
        String::from_utf8_lossy(bytes).replace("\r\n", "\n")
    }
}

/// This program again, as a child with no window: the monitor asks the
/// worker's own CLI what it has (`managed list --json`, `managed show`).
/// Whether it exited 0, and its stdout.
pub(crate) fn run_self(args: &[&str], timeout: Duration) -> Result<(bool, String), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let out = run(&exe.to_string_lossy(), args, None, timeout).map_err(|e| e.0)?;
    Ok((out.ok(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// Run a command with a deadline. Stdin, when given, is written on its own
/// thread, so a file can be piped into the distribution.
fn run(
    program: &str,
    args: &[&str],
    stdin: Option<Vec<u8>>,
    timeout: Duration,
) -> WslResult<Output> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut command);
    let mut child = command.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            err(format!(
                "{program} was not found. This command runs on Windows 11 with WSL."
            ))
        } else {
            err(format!("{program}: {e}"))
        }
    })?;
    if let Some(bytes) = stdin {
        if let Some(mut pipe) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
            });
        }
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = std::thread::spawn(move || read_all(stdout));
    let err_thread = std::thread::spawn(move || read_all(stderr));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(err(format!("{program}: {e}"))),
        }
    };
    Ok(Output {
        status,
        stdout: out_thread.join().unwrap_or_default(),
        stderr: err_thread.join().unwrap_or_default(),
    })
}

fn read_all<R: Read>(reader: Option<R>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(mut reader) = reader {
        let _ = reader.read_to_end(&mut buf);
    }
    buf
}

/// `wsl.exe -d shutup-and-run -u root -e <args>`. `-e` runs the program
/// directly, with no login shell in between to re-split the arguments.
pub(crate) fn wsl_exec_args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec!["-d", DISTRO, "-u", "root", "-e"];
    v.extend_from_slice(args);
    v
}

fn in_distro(args: &[&str], stdin: Option<Vec<u8>>, timeout: Duration) -> WslResult<Output> {
    run("wsl.exe", &wsl_exec_args(args), stdin, timeout)
}

fn sh_in_distro(script: &str, stdin: Option<Vec<u8>>, timeout: Duration) -> WslResult<Output> {
    in_distro(&["sh", "-c", script], stdin, timeout)
}

/// Write `bytes` to `path` inside the distribution with `mode`, through stdin.
/// The Windows drives are not mounted in there, so this is the only way in.
fn put_file(path: &str, mode: &str, bytes: Vec<u8>) -> WslResult<()> {
    let script = format!(
        "umask 077 && mkdir -p $(dirname {path}) && cat > {path}.tmp && chmod {mode} {path}.tmp && mv {path}.tmp {path}"
    );
    let out = sh_in_distro(&script, Some(bytes), DISTRO_START)?;
    if !out.ok() {
        return Err(step_failed(&format!("writing {path}"), &script, &out));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// wsl.exe state

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Distro {
    pub name: String,
    pub state: String,
    pub version: String,
    pub default: bool,
}

/// Parse `wsl.exe --list --verbose`. The header and the state column are
/// localized ("Em Execução" on a Portuguese Windows), so a line is a
/// distribution when its last column is a WSL version, the name is the first
/// column, and the state is whatever lies between. A `*` marks the default.
pub(crate) fn parse_distros(text: &str) -> Vec<Distro> {
    text.lines()
        .filter_map(|line| {
            let default = line.trim_start().starts_with('*');
            let body = line.trim_start().trim_start_matches('*').trim_start();
            let parts: Vec<&str> = body.split_whitespace().collect();
            let (name, rest) = parts.split_first()?;
            let (version, state) = rest.split_last()?;
            if *version != "1" && *version != "2" {
                return None;
            }
            Some(Distro {
                name: (*name).to_string(),
                state: state.join(" "),
                version: (*version).to_string(),
                default,
            })
        })
        .collect()
}

fn wsl_status() -> WslResult<Output> {
    run("wsl.exe", &["--status"], None, SHORT)
}

/// WSL2 answers `wsl --status`, or what it said instead: the doctor's
/// first line, for `fit`.
pub(crate) fn wsl_ready() -> Result<(), String> {
    match wsl_status() {
        Ok(out) if out.ok() => Ok(()),
        Ok(out) => Err(out.one_line()),
        Err(e) => Err(e.to_string()),
    }
}

fn list_distros() -> WslResult<Vec<Distro>> {
    // With no distribution at all wsl.exe prints a localized message and
    // exits non-zero. That parses as no distributions, which is the answer.
    // A broken WSL was already caught by `--status`.
    let out = run("wsl.exe", &["--list", "--verbose"], None, SHORT)?;
    Ok(parse_distros(&out.text()))
}

fn our_distro() -> WslResult<Option<Distro>> {
    Ok(list_distros()?
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(DISTRO)))
}

// ---------------------------------------------------------------------------
// Files rendered into the distribution

/// `/etc/wsl.conf`. Docker starts with the distribution. The Windows drives
/// are not mounted and Windows programs cannot be launched from inside, so a
/// container, and the token holder, see only this distribution.
pub(crate) fn render_wsl_conf() -> String {
    "[boot]\n\
     systemd = true\n\
     \n\
     [automount]\n\
     enabled = false\n\
     \n\
     [interop]\n\
     enabled = false\n\
     appendWindowsPath = false\n"
        .to_string()
}

/// The script `wsl serve` runs. It waits for dockerd, loads the env file,
/// and becomes the service, so the supervisor sees the service's exit code.
pub(crate) fn render_serve_script() -> String {
    format!(
        "#!/bin/sh\n\
         # Started by shutup-and-run.exe wsl serve. Keeps the distribution up while it runs.\n\
         # stdin is the supervisor's feed (idle time, the PC's memory): only the service reads it.\n\
         i=0\n\
         until docker info </dev/null >/dev/null 2>&1; do\n\
         \x20 [ \"$i\" -eq 0 ] && systemctl start docker </dev/null >/dev/null 2>&1\n\
         \x20 i=$((i + 1))\n\
         \x20 if [ \"$i\" -ge 60 ]; then echo 'dockerd did not answer within 60s' >&2; exit 1; fi\n\
         \x20 sleep 1\n\
         done\n\
         exec {INNER_BIN} serve\n"
    )
}

/// What `wsl install` was asked for. None leaves the config as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InstallOptions {
    pub poll_url: Option<String>,
    pub poll_interval_secs: Option<u64>,
    pub max_slots: Option<u64>,
    pub worker_name: Option<String>,
    pub poll_token: Option<String>,
    /// `en` or `pt`: the language of the hints and the page's default.
    pub language: Option<String>,
}

/// config.json for this machine: the config it already has, or the factory
/// one, with the options of this install on top. The listener stays on
/// localhost inside the distribution, for the local page.
///
/// A poll URL given here turns `poll_any_image` on unless the config already
/// says otherwise: the poll URL decides the image. The factory allowlist is
/// the smoke image, because the service wants one entry.
pub(crate) fn install_config(
    old: Option<&JsonMap>,
    options: &InstallOptions,
    computer: &str,
    smoke_image: &str,
) -> JsonMap {
    use serde_json::{json, Value};
    let mut map = old.cloned().unwrap_or_default();
    let mut default = |key: &str, value: Value| {
        map.entry(key.to_string()).or_insert(value);
    };
    default("listen", json!(INNER_LISTEN));
    default("max_slots", json!(1));
    default("allowlist", json!([smoke_image]));
    default("worker_name", json!(computer));
    default("history_path", json!("/var/lib/shutup-and-run/jobs.sqlite"));
    default("token", json!(crate::launcher::random_id()));
    map.insert("http".into(), json!(true));
    map.insert("status_page".into(), json!(true));
    map.insert("worker_os".into(), json!("windows"));
    if let Some(n) = options.max_slots {
        map.insert("max_slots".into(), json!(n));
    }
    if let Some(n) = options.poll_interval_secs {
        map.insert("poll_interval_secs".into(), json!(n));
    }
    if let Some(name) = &options.worker_name {
        map.insert("worker_name".into(), json!(name));
    }
    if let Some(url) = &options.poll_url {
        map.insert("poll_url".into(), json!(url));
        map.entry("poll_any_image".to_string())
            .or_insert(json!(true));
    }
    if let Some(token) = &options.poll_token {
        map.insert("poll_token".into(), json!(token));
    }
    if let Some(language) = &options.language {
        map.insert("language".into(), json!(language));
    }
    // An install is a write: an interval kept from a release that allowed
    // less than the minimum is raised here, once.
    if map
        .get("poll_interval_secs")
        .and_then(Value::as_u64)
        .is_some_and(|n| n < crate::config::MIN_POLL_INTERVAL_SECS)
    {
        map.insert(
            "poll_interval_secs".into(),
            json!(crate::config::MIN_POLL_INTERVAL_SECS),
        );
    }
    map
}

/// The settings of an install up to 0.2.4, which kept them in config.toml
/// and the tokens in an env file. The keys have the same names.
pub(crate) fn config_from_toml(text: &str, poll_token: Option<String>) -> Option<JsonMap> {
    let value: toml::Value = toml::from_str(text).ok()?;
    let mut map = match serde_json::to_value(value).ok()? {
        serde_json::Value::Object(map) => map,
        _ => return None,
    };
    if let Some(token) = poll_token {
        map.insert("poll_token".into(), serde_json::Value::String(token));
    }
    Some(map)
}

/// The desktop shortcut: a link the person clicks to see whether the PC is
/// in use. A wildcard listen address is opened as localhost.
pub(crate) fn shortcut_text(listen: &str) -> String {
    let port = listen.rsplit(':').next().unwrap_or("8787");
    format!("[InternetShortcut]\r\nURL=http://127.0.0.1:{port}/\r\n")
}

fn validate_wsl_memory(raw: &str) -> WslResult<String> {
    let value = raw.trim();
    let digits = value.trim_end_matches(['G', 'M', 'g', 'm', 'B', 'b']);
    if digits.is_empty() || digits.parse::<u64>().is_err() || value.len() > 8 {
        return Err(err("--wsl-memory looks like 4GB or 512MB"));
    }
    Ok(value.to_string())
}

// ---------------------------------------------------------------------------
// The WSL2 budget of a shared PC

/// The desktop folder, asked of PowerShell as base64 of UTF-8. Printed as
/// text it comes through the console's code page, and "Área de Trabalho"
/// arrives as a folder that does not exist (error 3).
pub(crate) fn desktop_dir() -> WslResult<PathBuf> {
    let out = run(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes([Environment]::GetFolderPath('Desktop')))",
        ],
        None,
        SHORT,
    )?;
    out.ok()
        .then(|| path_from_base64(&out.text()))
        .flatten()
        .ok_or_else(|| err("the desktop folder was not found"))
}

/// A path PowerShell printed as base64 of its UTF-8 bytes.
pub(crate) fn path_from_base64(text: &str) -> Option<PathBuf> {
    use base64::Engine;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(line)
        .ok()?;
    let path = String::from_utf8(bytes).ok()?;
    (!path.trim().is_empty()).then(|| PathBuf::from(path.trim()))
}

fn write_shortcut(listen: &str) -> WslResult<PathBuf> {
    let path = desktop_dir()?.join(SHORTCUT_FILE);
    std::fs::write(&path, shortcut_text(listen))
        .map_err(|e| err(format!("{}: {e}", path.display())))?;
    Ok(path)
}

fn remove_shortcut() {
    if let Ok(dir) = desktop_dir() {
        let _ = std::fs::remove_file(dir.join(SHORTCUT_FILE));
    }
}

/// `config`, `pause`, `resume` and `bans` run inside the distribution, where
/// the file, the job history and the service are. Output and exit code are
/// the inner command's own.
pub fn forward(args: &[String]) -> ExitCode {
    let as_json = args.iter().any(|a| a == "--json");
    let wants_help = args.iter().any(|a| a == "--help" || a == "-h");
    let fail = |msg: String| {
        if as_json {
            let code = if msg.contains("is not installed") {
                "NOT_INSTALLED"
            } else {
                "FAILED"
            };
            println!("{}", crate::cli::failure_json(code, &msg));
        } else {
            eprintln!("shutup-and-run: {msg}");
        }
        ExitCode::from(1)
    };
    if wants_help {
        println!("{}", crate::cli::usage());
        return ExitCode::SUCCESS;
    }
    match our_distro() {
        Ok(Some(_)) => {}
        Ok(None) => {
            return fail(format!(
                "the worker is not installed on this PC ({DISTRO} is not a WSL distribution). \
                 Run `shutup-and-run wsl install`."
            ))
        }
        Err(e) => return fail(e.to_string()),
    }
    let mut inner: Vec<&str> = vec![INNER_BIN];
    inner.extend(args.iter().map(String::as_str));
    let out = match in_distro(&inner, None, DISTRO_START) {
        Ok(out) => out,
        Err(e) => return fail(e.to_string()),
    };
    print!("{}", String::from_utf8_lossy(&out.stdout));
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    if out.ok() && args.first().map(String::as_str) == Some("config") {
        let changes = args
            .iter()
            .any(|a| matches!(a.as_str(), "set" | "unset" | "apply" | "reset"));
        if args.iter().any(|a| a == "reset") {
            // The factory config of a Linux machine says linux.
            let _ = in_distro(
                &[
                    INNER_BIN,
                    "config",
                    "set",
                    "worker_os",
                    "windows",
                    "--apply",
                ],
                None,
                DISTRO_START,
            );
        }
        if changes {
            if let Some(map) = refresh_host_backup() {
                if let Some(listen) = map.get("listen").and_then(|l| l.as_str()) {
                    let _ = write_shortcut(listen);
                }
            }
        }
    }
    ExitCode::from(out.status.unwrap_or(1).clamp(0, 255) as u8)
}

/// `job validate FILE`, `demo sign` and `certificate set --file` on Windows.
/// The service is inside the distribution, which mounts no Windows drive, so
/// a file named on the Windows side is read here and handed over on stdin,
/// and the signed PDF of the demo is written here from the answer.
pub fn forward_with_files(args: &[String]) -> ExitCode {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let as_json = args.iter().any(|a| a == "--json");
    let fail = |msg: String| {
        if as_json {
            let code = if msg.contains("is not installed") {
                "NOT_INSTALLED"
            } else {
                "FAILED"
            };
            println!("{}", crate::cli::failure_json(code, &msg));
        } else {
            eprintln!("shutup-and-run: {msg}");
        }
        ExitCode::from(1)
    };
    let value_of = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut inner: Vec<String> = vec![INNER_BIN.to_string()];
    let mut stdin = None;
    let mut pdf_out = None;
    match words[..] {
        ["job", "validate", file, ..] if file != "-" && !file.starts_with("--") => {
            match std::fs::read(file) {
                Ok(bytes) => stdin = Some(bytes),
                Err(e) => return fail(format!("{file}: {e}")),
            }
            inner.extend(args.iter().map(|a| {
                if a == file {
                    "-".to_string()
                } else {
                    a.clone()
                }
            }));
        }
        ["managed", "apply", file, ..] if file != "-" && !file.starts_with("--") => {
            match std::fs::read(file) {
                Ok(bytes) => stdin = Some(bytes),
                Err(e) => return fail(format!("{file}: {e}")),
            }
            inner.extend(args.iter().map(|a| {
                if a == file {
                    "-".to_string()
                } else {
                    a.clone()
                }
            }));
        }
        // The value of a secret is read here and crosses on stdin only.
        ["managed", "secret", ..] if !args.iter().any(|a| a == "--unset") => {
            use std::io::Read;
            let mut value = Vec::new();
            if let Err(e) = std::io::stdin().take(64 * 1024).read_to_end(&mut value) {
                return fail(format!("could not read the secret from stdin: {e}"));
            }
            stdin = Some(value);
            inner.extend(args.iter().cloned());
        }
        ["demo", "sign", ..] if !args.iter().any(|a| a == "--help" || a == "-h") => {
            pdf_out =
                Some(PathBuf::from(value_of("--out").unwrap_or_else(|| {
                    "shutup-and-run-demo-signed.pdf".to_string()
                })));
            let mut skip = false;
            for arg in args {
                if std::mem::take(&mut skip) {
                    continue;
                }
                match arg.as_str() {
                    "--out" => skip = true,
                    "--json" | "--inline" => {}
                    _ => inner.push(arg.clone()),
                }
            }
            inner.extend(["--json".to_string(), "--inline".to_string()]);
        }
        ["certificate", "set", ..] if value_of("--file").is_some() => {
            let file = value_of("--file").unwrap_or_default();
            let pfx = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(e) => return fail(format!("{file}: {e}")),
            };
            let password = if args.iter().any(|a| a == "--password-stdin") {
                let mut line = String::new();
                if let Err(e) = std::io::stdin().read_line(&mut line) {
                    return fail(format!("could not read the password from stdin: {e}"));
                }
                line.trim_end_matches(['\n', '\r']).to_string()
            } else {
                match std::env::var("SHUTUP_AND_RUN_CERT_PASSWORD") {
                    Ok(password) => password,
                    Err(_) => return fail(
                        "the certificate password is not given: set SHUTUP_AND_RUN_CERT_PASSWORD, \
                             or pass --password-stdin and write it on stdin"
                            .to_string(),
                    ),
                }
            };
            let name = Path::new(&file)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            stdin = Some(
                serde_json::json!({"name": name, "pfx_base64": b64.encode(pfx), "password": password})
                    .to_string()
                    .into_bytes(),
            );
            let mut skip = false;
            for arg in args {
                if std::mem::take(&mut skip) {
                    continue;
                }
                match arg.as_str() {
                    "--file" => skip = true,
                    "--password-stdin" => {}
                    _ => inner.push(arg.clone()),
                }
            }
            inner.push("--stdin-json".to_string());
        }
        _ => inner.extend(args.iter().cloned()),
    }
    match our_distro() {
        Ok(Some(_)) => {}
        Ok(None) => {
            return fail(format!(
                "the worker is not installed on this PC ({DISTRO} is not a WSL distribution). \
                 Run `shutup-and-run wsl install`."
            ))
        }
        Err(e) => return fail(e.to_string()),
    }
    let inner: Vec<&str> = inner.iter().map(String::as_str).collect();
    // A demo pulls an image the first time.
    let out = match in_distro(&inner, stdin, APT) {
        Ok(out) => out,
        Err(e) => return fail(e.to_string()),
    };
    let code = ExitCode::from(out.status.unwrap_or(1).clamp(0, 255) as u8);
    let Some(pdf_out) = pdf_out else {
        print!("{}", String::from_utf8_lossy(&out.stdout));
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        if out.ok() && words.first() == Some(&"certificate") {
            let _ = refresh_host_backup();
        }
        return code;
    };
    // The signed PDF comes back inside the JSON and is written on this side.
    let Ok(mut answer) = serde_json::from_str::<serde_json::Value>(out.text().trim()) else {
        print!("{}", String::from_utf8_lossy(&out.stdout));
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        return code;
    };
    let pdf = answer
        .as_object_mut()
        .and_then(|o| o.remove("signed_pdf_base64"))
        .and_then(|v| v.as_str().and_then(|s| b64.decode(s).ok()));
    let mut wrote = String::new();
    if let Some(pdf) = pdf {
        match std::fs::write(&pdf_out, pdf) {
            Ok(()) => {
                answer["output"] = serde_json::json!(pdf_out);
                wrote = format!("wrote {}\n", pdf_out.display());
            }
            Err(e) => wrote = format!("could not write {}: {e}\n", pdf_out.display()),
        }
    }
    if as_json {
        println!("{answer}");
    } else {
        let checks = crate::cli::checks_from_json(&answer["checks"]);
        print!("{}{wrote}", report(&checks).0);
        println!(
            "{}",
            if answer["ok"] == true {
                "signing demo passed"
            } else {
                "signing demo failed: follow the `hint:` under each FAIL"
            }
        );
    }
    code
}

/// `wsl reset`: the distribution is deleted and installed again. The config
/// comes back from the Windows-side copy, unless `--factory` forgets it.
async fn reset_cli(args: &[String]) -> WslResult<ExitCode> {
    let factory = args.iter().any(|a| a == "--factory");
    let rest: Vec<String> = args.iter().filter(|a| *a != "--factory").cloned().collect();
    if factory {
        let _ = std::fs::remove_file(data_dir().join(HOST_BACKUP));
        println!("reset: forgetting the config (--factory)");
    } else if our_distro()?.is_some() && refresh_host_backup().is_some() {
        println!("reset: kept a copy of the config");
    } else if host_backup().is_some() {
        println!("reset: the distribution's config is unreadable; using the last copy kept");
    } else {
        println!("reset: no config to keep; the worker comes back with the factory one");
    }
    remove_task();
    if our_distro()?.is_some() {
        let _ = sh_in_distro(&graceful_stop_script(10), None, DISTRO_START);
        let _ = run("wsl.exe", &["--terminate", DISTRO], None, SHORT);
        let out = run("wsl.exe", &["--unregister", DISTRO], None, APT)?;
        if !out.ok() {
            return Err(step_failed("wsl --unregister", "wsl --unregister", &out));
        }
        println!("reset: deleted {DISTRO}; installing it again");
    }
    mark_stopped();
    install_cli(&rest).await
}

/// What a token we wrote looks like. Anything else in that file is not reused.
pub(crate) fn is_token(s: &str) -> bool {
    (16..=256).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn host_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "the poll URL".to_string())
}

fn start_cli() -> WslResult<ExitCode> {
    let out = run("schtasks.exe", &["/Run", "/TN", TASK_NAME], None, SHORT)?;
    if !out.ok() {
        return Err(step_failed("schtasks /Run", "schtasks /Run", &out));
    }
    println!("started {TASK_NAME}");
    Ok(ExitCode::SUCCESS)
}

fn stop_cli() -> WslResult<ExitCode> {
    let ended = run("schtasks.exe", &["/End", "/TN", TASK_NAME], None, SHORT)?;
    if !ended.ok() {
        println!("schtasks /End: {}", ended.one_line());
    }
    // Terminating the VM would kill the containers with no warning. Stop the
    // service first so it takes no new task, then give each job SIGTERM and
    // 10 seconds. The rows are closed when the service next starts.
    if our_distro()?.is_some() {
        match sh_in_distro(&graceful_stop_script(10), None, DISTRO_START) {
            Ok(out) if out.ok() => {}
            Ok(out) => println!("graceful stop: {}", out.one_line()),
            Err(e) => println!("graceful stop: {e}"),
        }
    }
    let out = run("wsl.exe", &["--terminate", DISTRO], None, SHORT)?;
    if !out.ok() {
        return Err(step_failed("wsl --terminate", "wsl --terminate", &out));
    }
    mark_stopped();
    println!("stopped {TASK_NAME} and terminated {DISTRO}; its containers were stopped");
    Ok(ExitCode::SUCCESS)
}

/// `status.json` on the Windows side. The bytes are the service's own
/// document, copied from its log line, so the host file and the page match.
fn publish_host_status(json: &str) {
    JOBS_RUNNING.store(jobs_running_in(json), std::sync::atomic::Ordering::SeqCst);
    let path = data_dir().join("status.json");
    let mut bytes = json.as_bytes().to_vec();
    if !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    if let Err(e) = crate::status::write_atomic(&path, &bytes) {
        if let Some(log) = SESSION_LOG.get() {
            log.line(&format!("status file: {e}"));
        }
    }
}

fn mark_stopped() {
    let path = data_dir().join("status.json");
    let _ = crate::status::write_atomic(&path, &crate::status::stopped_bytes());
}

fn logs_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(args, &["--lines"], &[])?;
    let lines = parse_count(&flags, "--lines", 100, 1..=100_000)? as usize;
    let path = log_path();
    let text =
        std::fs::read_to_string(&path).map_err(|e| err(format!("{}: {e}", path.display())))?;
    for line in tail(&text, lines) {
        println!("{line}");
    }
    Ok(ExitCode::SUCCESS)
}

/// The last warnings and errors of the supervisor log, for the report. The
/// log never holds a token or a job's env, and the report is scrubbed again.
fn recent_log_problems() -> Vec<String> {
    let text = std::fs::read_to_string(log_path()).unwrap_or_default();
    problems_in(&text, 400, 12)
}

pub(crate) fn problems_in(text: &str, window: usize, keep: usize) -> Vec<String> {
    let found: Vec<&str> = tail(text, window)
        .into_iter()
        .filter(|line| line.contains("WARN") || line.contains("ERROR") || line.contains("failed"))
        .collect();
    found[found.len().saturating_sub(keep)..]
        .iter()
        .map(|line| line.chars().take(300).collect())
        .collect()
}

pub(crate) fn tail(text: &str, lines: usize) -> Vec<&str> {
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].to_vec()
}

fn uninstall_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(args, &[], &["--purge"])?;
    remove_task();
    remove_shortcut();
    // Internet sharing runs from the same folder: it goes too, before WSL is
    // asked anything, so a PC without WSL is cleaned as well.
    for line in crate::internet::remove_if_installed() {
        println!("{line}");
    }
    if our_distro()?.is_some() {
        let _ = run("wsl.exe", &["--terminate", DISTRO], None, SHORT);
        let out = run("wsl.exe", &["--unregister", DISTRO], None, APT)?;
        if !out.ok() {
            return Err(step_failed("wsl --unregister", "wsl --unregister", &out));
        }
        println!("unregistered {DISTRO}; its containers, images and job history are gone");
    } else {
        println!("{DISTRO} was not registered");
    }
    remove_our_wslconfig();
    if flags.has("--purge") {
        let data = data_dir();
        match std::fs::remove_dir_all(&data) {
            Ok(()) => println!("removed {}", data.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // The running .exe may be inside; Windows keeps it until it exits.
            Err(e) => println!(
                "{}: {e} (delete it after this command ends)",
                data.display()
            ),
        }
    } else {
        println!(
            "kept {} with a copy of the config, which the next install uses (pass --purge to delete it)",
            data_dir().display()
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// The `.wslconfig` goes with the worker when the install wrote it, nobody
/// changed it since, and no other WSL distribution is left for it to limit.
/// Any other file is the user's and stays.
fn remove_our_wslconfig() {
    let mark = data_dir().join(WSLCONFIG_MARK);
    let (Some(path), Ok(recorded)) = (wslconfig_path(), std::fs::read_to_string(&mark)) else {
        return;
    };
    let others =
        list_distros().map(|list| list.iter().any(|d| !d.name.eq_ignore_ascii_case(DISTRO)));
    match std::fs::read(&path) {
        Ok(text) if !wslconfig_is_ours(&text, &recorded) => {
            println!(
                "kept {}: it changed after the install wrote it",
                path.display()
            )
        }
        Ok(_) if others.as_ref().map_or(true, |&any| any) => println!(
            "kept {}: other WSL distributions are under it",
            path.display()
        ),
        Ok(_) => match std::fs::remove_file(&path) {
            Ok(()) => println!("removed {}, which the install wrote", path.display()),
            Err(e) => println!("{}: {e}", path.display()),
        },
        Err(_) => {}
    }
    if !path.exists() {
        let _ = std::fs::remove_file(&mark);
    }
}

/// True when `text` is the file whose sha256 the install recorded.
pub(crate) fn wslconfig_is_ours(text: &[u8], recorded: &str) -> bool {
    hex(&Sha256::digest(text)) == recorded.trim()
}

#[cfg(test)]
mod tests;
