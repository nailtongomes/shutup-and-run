//! `shutup-and-run upgrade` (0.2.62): the update by a name easy to remember.
//!
//! On Linux it is the install line's own update, nothing else: it fetches
//! `scripts/install.sh` from `main` (what the one-line install runs) and
//! runs it with `SHUTUP_AND_RUN_UPGRADE=1` and no other setting of this
//! shell, so a worker stays a worker, a server a server (with its token,
//! certificate, config and history, and the rollback when `/health` does
//! not answer), and a machine with only the relay or only internet sharing
//! gets the new binary and its services started again. The script has the
//! rules; this command adds none of its own.
//!
//! On a Windows server (0.3.14) it is that server's install line, run by a
//! task of its own, since `install.ps1` ends every process of this .exe. On
//! a client's PC and on a phone the update is their own install line, which
//! this prints.

use std::process::{Command, ExitCode, Stdio};

const SCRIPT_URL: &str =
    "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.sh";
const WINDOWS_LINE: &str =
    "irm https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1 | iex";
const TERMUX_LINE: &str =
    "curl -fsSL https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install-termux.sh | bash";

/// The settings of the caller's shell that reach the script: the ones that
/// say what not to touch, and where the release is (a mirror on a slow
/// link). Every other `SHUTUP_AND_RUN_*` is left out, so an upgrade never
/// changes what this machine is.
const KEPT: [&str; 3] = [
    "SHUTUP_AND_RUN_NO_UFW",
    "SHUTUP_AND_RUN_NO_JOURNALD",
    "SHUTUP_AND_RUN_URL",
];

pub fn usage() -> &'static str {
    "\
shutup-and-run upgrade [--check] [--force] [--script FILE] [--bin FILE]
    update this machine to the newest release, as root (sudo): the install
    line's own update, which keeps what the machine is (worker, server,
    relay, internet sharing), its token, certificate, config and history.
    --check   only say whether a newer release exists
    --force   run the update even when this is the newest release
    --script  run this install.sh instead of the one on main
    --bin     install this binary (no download, no version check)
    On a Windows server it starts the update as a task and returns; the
    scripts running end with it. On a client's PC and on a phone it prints
    their install line, which is the update there."
}

/// The tag a `releases/latest` redirect names: `.../releases/tag/v0.2.62`.
fn tag_of(url: &str) -> Option<String> {
    let tag = url.trim().rsplit_once("/releases/tag/")?.1;
    let version = tag.trim_start_matches('v');
    version_of(version).map(|_| version.to_string())
}

fn version_of(v: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = v.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() == 3)
}

/// Whether `latest` is a release after `this`.
fn newer(latest: &str, this: &str) -> bool {
    match (version_of(latest), version_of(this)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Where GitHub answers with a redirect to the newest release.
pub const LATEST_URL: &str = "https://github.com/nailtongomes/shutup-and-run/releases/latest";

/// The newest release after this one that a redirect of `LATEST_URL` names.
pub fn newer_release(location: &str) -> Option<String> {
    tag_of(location).filter(|tag| newer(tag, env!("CARGO_PKG_VERSION")))
}

/// The newest release, asked of GitHub's redirect (no API, no token).
fn latest() -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "-fsSI",
            "--max-time",
            "20",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{redirect_url}",
        ])
        .arg(LATEST_URL)
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    let url = String::from_utf8_lossy(&out.stdout);
    tag_of(&url).ok_or_else(|| {
        let said = String::from_utf8_lossy(&out.stderr);
        let said = said.trim();
        if said.is_empty() {
            "github.com did not name the newest release".to_string()
        } else {
            format!("github.com: {said}")
        }
    })
}

#[cfg(unix)]
fn root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(not(unix))]
fn root() -> bool {
    false
}

pub fn cli(args: &[String]) -> ExitCode {
    let mut check = false;
    let mut force = false;
    let mut script: Option<String> = None;
    let mut bin: Option<String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--force" => force = true,
            "--script" | "--bin" => {
                let Some(value) = it.next() else {
                    eprintln!("{arg} needs a file\n\n{}", usage());
                    return ExitCode::from(2);
                };
                if arg == "--script" {
                    script = Some(value.clone());
                } else {
                    bin = Some(value.clone());
                }
            }
            "-h" | "--help" => {
                println!("{}", usage());
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}\n\n{}", usage());
                return ExitCode::from(2);
            }
        }
    }
    if cfg!(windows) && !crate::native::here() {
        println!("On Windows the update is the install line, in PowerShell (as the user who installed it):\n  {WINDOWS_LINE}");
        return ExitCode::from(2);
    }
    if crate::android::PHONE {
        println!("On the phone the update is the install line, in Termux:\n  {TERMUX_LINE}");
        return ExitCode::from(2);
    }
    let this = env!("CARGO_PKG_VERSION");
    if bin.is_none() {
        match latest() {
            Ok(newest) if check => {
                if newer(&newest, this) {
                    let sudo = if cfg!(windows) { "" } else { "sudo " };
                    println!("{this} here; {newest} is the newest: {sudo}shutup-and-run upgrade");
                } else {
                    println!("{this} here: the newest release");
                }
                return ExitCode::SUCCESS;
            }
            Ok(newest) if !newer(&newest, this) && !force => {
                println!("{this} here: the newest release, nothing to update (--force runs the update anyway)");
                return ExitCode::SUCCESS;
            }
            Ok(newest) => println!("{this} here; updating to {newest}"),
            Err(e) if check => {
                eprintln!("could not learn the newest release: {e}");
                return ExitCode::from(1);
            }
            // The script downloads the latest release by itself.
            Err(e) => println!("could not learn the newest release ({e}); updating to the latest"),
        }
    } else if check {
        eprintln!("--check asks GitHub; it does not go with --bin");
        return ExitCode::from(2);
    }
    if cfg!(windows) {
        if bin.is_some() {
            eprintln!("--bin is for Linux; here the release comes from its address");
            return ExitCode::from(2);
        }
        return match windows::start(script.as_deref()).and_then(|()| windows::run()) {
            Ok(()) => {
                println!("the update runs in the background (task {REMOTE_UNIT}); the server answers again in about a minute. What it said: {}", windows::log().display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(1)
            }
        };
    }
    if !root() {
        eprintln!("run it as root: sudo shutup-and-run upgrade");
        return ExitCode::from(1);
    }
    let dir = match tempfile_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    let path = match script {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let path = dir.join("install.sh");
            let got = Command::new("curl")
                .args(["-fsSL", "--retry", "3", "--connect-timeout", "20", "-o"])
                .arg(&path)
                .arg(SCRIPT_URL)
                .status();
            if !got.is_ok_and(|s| s.success()) {
                eprintln!("could not download install.sh from raw.githubusercontent.com: check that this machine reaches it");
                let _ = std::fs::remove_dir_all(&dir);
                return ExitCode::from(1);
            }
            path
        }
    };
    let mut command = Command::new("bash");
    command.arg(&path);
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("SHUTUP_AND_RUN_") && !KEPT.contains(&name.as_ref()) {
            command.env_remove(name.as_ref());
        }
    }
    command.env("SHUTUP_AND_RUN_UPGRADE", "1");
    if let Some(bin) = &bin {
        command.env("SHUTUP_AND_RUN_BIN", bin);
    }
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();
    let _ = std::fs::remove_dir_all(&dir);
    match status {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(e) => {
            eprintln!("bash: {e}");
            ExitCode::from(1)
        }
    }
}

/// A folder of its own, mode 700, for the downloaded script.
fn tempfile_dir() -> Result<std::path::PathBuf, String> {
    let dir = std::env::temp_dir().join(format!("shutup-and-run-upgrade-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    #[cfg(not(unix))]
    let builder = &mut builder;
    builder
        .create(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// The update asked through a server's API (`POST /v1/upgrade`, 0.2.68):
/// the same `shutup-and-run upgrade`, run by systemd in a unit of its own,
/// so the restart of the service it causes does not end it. Never the
/// firewall or the journal's limit: those stay as the install left them.
/// On a Windows server the unit is a scheduled task of the same name.
pub const REMOTE_UNIT: &str = "shutup-and-run-upgrade";
/// How long a remote update holds admission at most: an update that hangs
/// gives the machine back after this.
pub const REMOTE_HOLD_SECS: i64 = 900;
const SERVICE_UNIT: &str = "/etc/systemd/system/shutup-and-run.service";

/// What a remote update would do here.
#[derive(Debug, PartialEq)]
pub enum Remote {
    /// This machine cannot update itself, and why.
    Unavailable(&'static str),
    /// GitHub did not say which release is the newest.
    Unknown(String),
    /// This is the newest release.
    Current(String),
    /// This newer release exists.
    Newer(String),
}

/// Asked before a remote update: a Linux server that `install.sh` made a
/// systemd service of, run as root, with `systemd-run`, or a Windows server
/// that `install.ps1` made a logon task of; then the newest release.
/// Blocking (GitHub, up to 20 seconds).
pub fn remote_check() -> Remote {
    let unavailable = if cfg!(windows) {
        windows::unavailable()
    } else {
        linux_unavailable()
    };
    if let Some(why) = unavailable {
        return Remote::Unavailable(why);
    }
    match latest() {
        Ok(newest) if newer(&newest, env!("CARGO_PKG_VERSION")) => Remote::Newer(newest),
        Ok(newest) => Remote::Current(newest),
        Err(e) => Remote::Unknown(e),
    }
}

/// A remote update that has begun.
pub struct Running(Option<std::process::Child>);

impl Running {
    pub fn start() -> Result<Self, String> {
        if cfg!(windows) {
            return windows::start(None).map(|()| Self(None));
        }
        let args = remote_command(&this_exe());
        Command::new(&args[0])
            .args(&args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|child| Self(Some(child)))
            .map_err(|e| format!("systemd-run: {e}"))
    }

    /// Waits for it, and says why it failed: one that goes well ends this
    /// process first. Blocking, `REMOTE_HOLD_SECS` at most on Windows.
    pub fn wait(self) -> String {
        match self.0 {
            Some(mut child) => match child.wait() {
                Ok(_) => linux_said(),
                Err(e) => e.to_string(),
            },
            None => match windows::run().and_then(|()| windows::wait()) {
                Ok(_) => windows::said(),
                Err(e) => e,
            },
        }
    }
}

/// The last lines that say why, of what an update printed, for `/health`
/// and the panel (0.3.15): nobody has to enter the machine to read them.
/// Without what PowerShell and systemd put around them, the person's name in
/// a path, or a line that speaks of a token.
fn reason(text: &str) -> String {
    const AROUND: &[&str] = &[
        "At ",
        "+ ",
        "Started ",
        "Starting ",
        "Finished ",
        "Running as unit",
        "shutup-and-run-upgrade.service: ",
    ];
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let line: String = line.chars().filter(|c| !c.is_control()).collect();
        let line = line.trim();
        if line.is_empty()
            || AROUND.iter().any(|start| line.starts_with(start))
            || line.to_ascii_lowercase().contains("token")
        {
            continue;
        }
        lines.push(without_home(line));
    }
    let last = lines.split_off(lines.len().saturating_sub(3)).join(" · ");
    let from = last.chars().count().saturating_sub(300);
    last.chars().skip(from).collect()
}

/// `C:\Users\NAME\...` and `/home/NAME/...` without the name.
fn without_home(line: &str) -> String {
    let mut out = line.to_string();
    for root in [r"\Users\", "/home/"] {
        if let Some(at) = out.find(root).map(|i| i + root.len()) {
            let end = out[at..].find(['\\', '/']).map_or(out.len(), |i| at + i);
            out.replace_range(at..end, "...");
        }
    }
    out
}

/// What systemd kept of the last update: from its start on.
fn linux_journal() -> String {
    let text = Command::new("journalctl")
        .args(["-u", REMOTE_UNIT, "-o", "cat", "--no-pager", "-n", "200"])
        .args(["--since", "-30min"])
        .stdin(Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    last_run(&text).to_string()
}

fn last_run(journal: &str) -> &str {
    journal
        .rfind("\nStarted ")
        .map_or(journal, |at| &journal[at..])
}

fn linux_said() -> String {
    reason(&linux_journal())
}

fn linux_active() -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", REMOTE_UNIT])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// A Linux server that starts while its update runs waits for its end, and
/// says why when systemd marks it failed.
fn linux_failed_since() -> Option<String> {
    if linux_unavailable().is_some() || !linux_active() {
        return None;
    }
    for _ in 0..REMOTE_HOLD_SECS / 2 {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if !linux_active() {
            let journal = linux_journal();
            return journal
                .contains("Failed with result")
                .then(|| reason(&journal));
        }
    }
    Some("the update did not end in time".into())
}

/// A server that starts while its update has not ended: it is the new
/// release, or the one before, put back. Why it failed, when it did, so that
/// `/health` says so without anybody at the machine. Blocking.
pub fn failed_since() -> Option<String> {
    if !cfg!(windows) {
        return linux_failed_since();
    }
    if !windows::pending() {
        return None;
    }
    match windows::wait() {
        Ok(code) if code == "0" => None,
        Ok(_) => Some(windows::said()),
        Err(e) => Some(e),
    }
}

fn linux_unavailable() -> Option<&'static str> {
    remote_unavailable(
        cfg!(target_os = "linux") && !crate::android::PHONE,
        root(),
        std::path::Path::new(SERVICE_UNIT).exists(),
        || {
            Command::new("systemd-run")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        },
    )
}

fn remote_unavailable(
    linux: bool,
    root: bool,
    unit: bool,
    systemd_run: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if !linux {
        return Some(
            "only a server installed by install.sh or install.ps1 updates itself when asked: update this one at the machine, with its install line",
        );
    }
    if !unit {
        return Some("no systemd service of install.sh here (/etc/systemd/system/shutup-and-run.service): update it at the machine");
    }
    if !root {
        return Some("the service does not run as root: update it at the machine, sudo shutup-and-run upgrade");
    }
    if !systemd_run() {
        return Some("systemd-run is not on this machine: update it at the machine, sudo shutup-and-run upgrade");
    }
    None
}

/// The program and arguments of a remote update: `exe upgrade` in the
/// transient unit `REMOTE_UNIT`, waited for, outside the service.
pub fn remote_command(exe: &str) -> Vec<String> {
    [
        "systemd-run",
        "--unit",
        REMOTE_UNIT,
        "--collect",
        "--quiet",
        "--wait",
        "--setenv=SHUTUP_AND_RUN_NO_UFW=1",
        "--setenv=SHUTUP_AND_RUN_NO_JOURNALD=1",
        exe,
        "upgrade",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// A Windows server's update: `install.ps1` from `main`, the line's own
/// update with its rollback, run by a task with no trigger, as the user of
/// the server. A child of the server would end with it.
mod windows {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    const SCRIPT_URL: &str =
        "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts/install.ps1";
    /// The logon task `install.ps1` makes.
    const SERVER_TASK: &str = "shutup-and-run-server";

    fn dir() -> PathBuf {
        crate::native::data_dir().join("upgrade")
    }

    /// What the last update printed. No secret: `install.ps1` prints none.
    pub fn log() -> PathBuf {
        dir().join("upgrade.log")
    }

    pub fn said() -> String {
        let text = std::fs::read(log()).unwrap_or_default();
        reason(&String::from_utf8_lossy(&text))
    }

    pub fn unavailable() -> Option<&'static str> {
        let task = Command::new("schtasks.exe")
            .args(["/Query", "/TN", SERVER_TASK])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        (!task || !crate::native::config_path().exists()).then_some(
            "no logon task of install.ps1 here (shutup-and-run-server): update it at the machine, with its install line",
        )
    }

    /// What the task runs. The names are its folder's own (`%~dp0`), so no
    /// path is written in it. `SHUTUP_AND_RUN_*` of the user's environment
    /// would change what the machine is: cleared, less where the release is.
    pub fn batch(script: Option<&str>, release: Option<&str>) -> Result<String, String> {
        for value in [script, release].into_iter().flatten() {
            if value.contains(['"', '%', '\r', '\n']) {
                return Err(format!("not a name this can use: {value}"));
            }
        }
        let fetch = match script {
            Some(path) => format!("copy /y \"{path}\" install.ps1 >upgrade.log 2>&1"),
            None => format!("curl.exe -fsSL --retry 3 --connect-timeout 20 -o install.ps1 {SCRIPT_URL} >upgrade.log 2>&1"),
        };
        let release = release.map_or(String::new(), |url| {
            format!("set \"SHUTUP_AND_RUN_EXE_URL={url}\"\n")
        });
        Ok(format!(
            "@echo off\n\
             cd /d \"%~dp0\"\n\
             for /f \"delims==\" %%v in ('set SHUTUP_AND_RUN_ 2^>nul') do set \"%%v=\"\n\
             {release}{fetch}\n\
             if errorlevel 1 goto end\n\
             powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"$ProgressPreference = 'SilentlyContinue'; & .\\install.ps1\" >>upgrade.log 2>&1 <nul\n\
             :end\n\
             >done echo %ERRORLEVEL%\n"
        )
        .replace('\n', "\r\n"))
    }

    /// Writes what the task runs. Quick: the download is the task's.
    pub fn start(script: Option<&str>) -> Result<(), String> {
        let script = script
            .map(|path| std::path::absolute(path).map(|p| p.display().to_string()))
            .transpose()
            .map_err(|e| e.to_string())?;
        let release = std::env::var("SHUTUP_AND_RUN_EXE_URL").ok();
        let batch = batch(script.as_deref(), release.as_deref())?;
        let dir = dir();
        let said = |e: std::io::Error| format!("{}: {e}", dir.display());
        std::fs::create_dir_all(&dir).map_err(said)?;
        let _ = std::fs::remove_file(dir.join("done"));
        std::fs::write(dir.join("run.cmd"), batch).map_err(said)
    }

    /// Registers the task, with no trigger, and runs it.
    pub fn run() -> Result<(), String> {
        // The path goes in the environment: a user's name may hold a quote.
        let script = format!(
            "$ErrorActionPreference = 'Stop'; \
             $a = New-ScheduledTaskAction -Execute (Join-Path $env:WINDIR 'System32\\conhost.exe') \
                -Argument ('--headless cmd.exe /d /c \"\"' + $env:SAR_UPGRADE + '\"\"'); \
             $s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries \
                -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Seconds {REMOTE_HOLD_SECS}); \
             Register-ScheduledTask -TaskName {REMOTE_UNIT} -Action $a -Settings $s -RunLevel Limited -Force | Out-Null; \
             Start-ScheduledTask -TaskName {REMOTE_UNIT}"
        );
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("SAR_UPGRADE", dir().join("run.cmd"))
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("powershell.exe: {e}"))?;
        match out.status.success() {
            true => Ok(()),
            false => Err(format!(
                "the task {REMOTE_UNIT} did not start: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
        }
    }

    /// An update began in the last `REMOTE_HOLD_SECS` and has not ended.
    pub fn pending() -> bool {
        let began = std::fs::metadata(dir().join("run.cmd")).and_then(|m| m.modified());
        !dir().join("done").exists()
            && began.is_ok_and(|at| {
                at.elapsed()
                    .is_ok_and(|ago| ago.as_secs() < REMOTE_HOLD_SECS as u64)
            })
    }

    /// The exit code the task left, once it did.
    pub fn wait() -> Result<String, String> {
        let done = dir().join("done");
        for _ in 0..REMOTE_HOLD_SECS / 2 {
            if let Some(code) = std::fs::read_to_string(&done)
                .ok()
                .filter(|code| !code.trim().is_empty())
            {
                return Ok(code.trim().to_string());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        Err("the update did not end in time".into())
    }
}

/// This program's path, as `/proc/self/exe` names it: after an install
/// replaced the file, Linux adds " (deleted)".
pub fn this_exe() -> String {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/usr/local/bin/shutup-and-run".to_string());
    exe.strip_suffix(" (deleted)").unwrap_or(&exe).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_release_is_read_from_the_redirect() {
        assert_eq!(
            tag_of("https://github.com/nailtongomes/shutup-and-run/releases/tag/v0.2.62")
                .as_deref(),
            Some("0.2.62")
        );
        assert_eq!(tag_of("https://github.com/x/y/releases/tag/v1.0"), None);
        assert_eq!(tag_of(""), None);
        assert_eq!(tag_of("https://github.com/x/y/releases"), None);
    }

    #[test]
    fn only_a_later_release_is_newer() {
        assert!(newer("0.2.62", "0.2.61"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(!newer("0.2.61", "0.2.61"));
        assert!(!newer("0.2.60", "0.2.61"));
        assert!(!newer("nonsense", "0.2.61"));
    }

    #[test]
    fn only_the_settings_that_hold_back_reach_the_script() {
        for kept in KEPT {
            assert!(kept.starts_with("SHUTUP_AND_RUN_"));
        }
        // What would change what this machine is never goes through.
        for left in [
            "SHUTUP_AND_RUN_PROFILE",
            "SHUTUP_AND_RUN_JOIN",
            "SHUTUP_AND_RUN_RELAY_SERVER",
            "SHUTUP_AND_RUN_ALLOWLIST",
            "SHUTUP_AND_RUN_REACH",
            "SHUTUP_AND_RUN_BIN",
        ] {
            assert!(!KEPT.contains(&left), "{left}");
        }
    }

    #[test]
    fn a_remote_update_needs_a_linux_service_of_install_sh_as_root() {
        let ok = || true;
        assert_eq!(remote_unavailable(true, true, true, ok), None);
        assert!(remote_unavailable(false, true, true, ok)
            .unwrap()
            .contains("install.ps1"));
        assert!(remote_unavailable(true, true, false, ok)
            .unwrap()
            .contains("systemd service"));
        assert!(remote_unavailable(true, false, true, ok)
            .unwrap()
            .contains("root"));
        assert!(remote_unavailable(true, true, true, || false)
            .unwrap()
            .contains("systemd-run"));
    }

    #[test]
    fn why_an_update_failed_is_its_last_lines_with_no_token_nor_name() {
        // As install.ps1 left it on a Windows runner.
        let windows = "installed C:\\ProgramData\\shutup-and-run\\shutup-and-run.exe\r\n\
            the token is in C:\\Users\\Maria\\x\r\n\
            putting back the previous C:\\Users\\Maria Silva\\a.exe\r\n\
            started the previous version of the server again\r\n\
            the server did not answer /health\r\n\
            At C:\\Users\\Maria\\install.ps1:539 char:9\r\n\
            + throw $why\r\n    + CategoryInfo          : OperationStopped\r\n\r\n";
        assert_eq!(
            reason(windows),
            "putting back the previous C:\\Users\\...\\a.exe · started the previous version of the server again · the server did not answer /health"
        );
        let journal = "SHA256SUMS does not match\nshutup-and-run-upgrade.service: Failed with result 'exit-code'.\n\
            Started shutup-and-run-upgrade.service.\ncurl: (6) Could not resolve host: github.com\n\
            shutup-and-run-upgrade.service: Main process exited, code=exited, status=1/FAILURE\n";
        assert_eq!(
            reason(last_run(journal)),
            "curl: (6) Could not resolve host: github.com"
        );
        assert_eq!(reason(""), "");
        assert_eq!(reason(&"é".repeat(900)).chars().count(), 300);
    }

    #[test]
    fn a_release_is_new_only_when_it_is_after_this_one() {
        let at = |v: &str| LATEST_URL.replace("latest", &format!("tag/v{v}"));
        assert_eq!(newer_release(&at("99.0.1")).as_deref(), Some("99.0.1"));
        assert_eq!(newer_release(&at(env!("CARGO_PKG_VERSION"))), None);
        assert_eq!(newer_release(&at("0.1.0")), None);
        assert_eq!(newer_release("https://example.com/"), None);
    }

    #[test]
    fn a_windows_servers_update_is_its_line_with_no_setting_of_the_users() {
        let batch = windows::batch(None, None).unwrap();
        let lines: Vec<_> = batch.split("\r\n").collect();
        let at = |what: &str| lines.iter().position(|l| l.contains(what)).unwrap();
        assert!(at("do set \"%%v=\"") < at("curl.exe"));
        assert!(at("curl.exe") < at("goto end") && at("goto end") < at("& .\\install.ps1"));
        assert!(batch.contains("/main/scripts/install.ps1 >upgrade.log"));
        // `echo 0>done` would be a redirection of handle 0.
        assert!(batch.ends_with(">done echo %ERRORLEVEL%\r\n"), "{batch}");
        assert!(!batch.contains("EXE_URL"));
        let batch = windows::batch(Some(r"C:\a b\i.ps1"), Some("http://127.0.0.1/x")).unwrap();
        assert!(batch.contains("copy /y \"C:\\a b\\i.ps1\" install.ps1"));
        assert!(batch.contains("set \"SHUTUP_AND_RUN_EXE_URL=http://127.0.0.1/x\"\r\n"));
        for bad in ["a\"b", "%PATH%", "a\nb"] {
            assert!(windows::batch(Some(bad), None).is_err());
            assert!(windows::batch(None, Some(bad)).is_err());
        }
    }

    #[test]
    fn a_remote_update_runs_in_its_own_unit_and_touches_no_firewall_or_journal() {
        let cmd = remote_command("/usr/local/bin/shutup-and-run");
        assert_eq!(cmd[0], "systemd-run");
        assert!(cmd.windows(2).any(|w| w == ["--unit", REMOTE_UNIT]));
        assert!(cmd.contains(&"--wait".to_string()));
        assert!(cmd.contains(&"--setenv=SHUTUP_AND_RUN_NO_UFW=1".to_string()));
        assert!(cmd.contains(&"--setenv=SHUTUP_AND_RUN_NO_JOURNALD=1".to_string()));
        assert_eq!(
            cmd[cmd.len() - 2..],
            ["/usr/local/bin/shutup-and-run", "upgrade"]
        );
        // Both settings reach the script: `upgrade` keeps them.
        assert!(KEPT.contains(&"SHUTUP_AND_RUN_NO_UFW"));
        assert!(KEPT.contains(&"SHUTUP_AND_RUN_NO_JOURNALD"));
    }
}
