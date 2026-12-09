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
//! On Windows and on a phone the update is their own install line, which
//! this prints.

use std::process::{Command, ExitCode, Stdio};

const REPO: &str = "nailtongomes/shutup-and-run";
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
    On Windows and on a phone it prints their install line, which is the
    update there."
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

/// The newest release, asked of GitHub's redirect (no API, no token).
fn latest() -> Result<String, String> {
    let out = Command::new("curl")
        .args([
            "-fsSI",
            "--max-time",
            "20",
            "-o",
            "/dev/null",
            "-w",
            "%{redirect_url}",
        ])
        .arg(format!("https://github.com/{REPO}/releases/latest"))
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
    if cfg!(windows) {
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
                    println!("{this} here; {newest} is the newest: sudo shutup-and-run upgrade");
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
/// systemd service of, run as root, with `systemd-run`; then the newest
/// release. Blocking (GitHub, up to 20 seconds).
pub fn remote_check() -> Remote {
    if let Some(why) = remote_unavailable(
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
    ) {
        return Remote::Unavailable(why);
    }
    match latest() {
        Ok(newest) if newer(&newest, env!("CARGO_PKG_VERSION")) => Remote::Newer(newest),
        Ok(newest) => Remote::Current(newest),
        Err(e) => Remote::Unknown(e),
    }
}

fn remote_unavailable(
    linux: bool,
    root: bool,
    unit: bool,
    systemd_run: impl FnOnce() -> bool,
) -> Option<&'static str> {
    if !linux {
        return Some(
            "only a Linux server installed by install.sh updates itself when asked: update this one at the machine, with its install line",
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
            .contains("Linux"));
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
