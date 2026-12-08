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
}
