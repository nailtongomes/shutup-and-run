//! Small scripts from the web panel's `POST /api/run` (0.4.10, approved by
//! the owner): one light image with Python, httpx, requests and
//! beautifulsoup4, which a server runs with no entry on its allowlist while
//! `quick_scripts` is on.
//!
//! The request is the same for every server: that image, and the script in
//! `env`, by address (`SCRIPT_URL`) or as text (`SCRIPT_CODE`). A Linux
//! server runs the image. A Windows server, which has no containers, runs
//! the same `run.py` with its own Python, in a virtual environment beside
//! its scripts with the same libraries, made at the first use: the machine's
//! Python stays as it is.

use crate::runtime::RuntimeError;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const IMAGE: &str = "ghcr.io/nailtongomes/shutup-and-run-python";
/// The tag the panel asks for. A change in `images/python` is the next
/// number: a server that has this one does not ask the registry again.
pub const TAG: &str = "1";

/// Where the script goes in a request's `env`.
pub const URL_ENV: &str = "SCRIPT_URL";
pub const CODE_ENV: &str = "SCRIPT_CODE";
/// The panel's mark of the server it sent the script to (0.4.12): the end of
/// the run's id there, so that the callback can say that id. It travels in
/// `env` because a server before 0.4.12 refuses a field it does not know.
pub const MARK_ENV: &str = "SCRIPT_MARK";

/// How the `job_key` of a panel's run starts, before the caller's own.
pub fn key_start(agent: &str) -> String {
    format!("run:{agent}:")
}

/// The panel's mark in a request of a small script.
pub fn mark(image: &str, env: &HashMap<String, String>) -> Option<String> {
    let mark = env.get(MARK_ENV).filter(|_| is(image))?;
    (mark.len() == 8 && mark.chars().all(|c| c.is_ascii_hexdigit())).then(|| mark.clone())
}

/// The id and the `job_key` a panel's caller knows a run by.
pub fn known_as(job: &crate::store::JobRecord) -> Option<(String, &str)> {
    let mark = job.run_mark.as_deref()?;
    let (_, key) = job
        .job_key
        .as_deref()?
        .strip_prefix("run:")?
        .split_once(':')?;
    Some((format!("{}-{mark}", job.id), key))
}

const RUNNER: &str = include_str!("../images/python/run.py");
const LIBRARIES: &str = include_str!("../images/python/requirements.txt");

/// How long an environment that answered is taken to answer still.
const TRUSTED: Duration = Duration::from_secs(600);

/// The light image, by a tag or none: never a neighbour of its name, and
/// never by a digest, which a Windows server could not honour.
pub fn is(image: &str) -> bool {
    match image.strip_prefix(IMAGE) {
        Some("") => true,
        Some(rest) => rest.strip_prefix(':').is_some_and(|tag| {
            !tag.is_empty()
                && tag.len() <= 128
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        }),
        None => false,
    }
}

/// The same image by any name of its own, a digest too: for who may not use
/// it.
pub fn is_any(image: &str) -> bool {
    let image = image.to_ascii_lowercase();
    let rest = image.strip_prefix(IMAGE);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '@']))
}

pub fn image() -> String {
    format!("{IMAGE}:{TAG}")
}

/// The virtual environment of a Windows server's small scripts.
pub struct Environment {
    /// `scripts_dir\.python`; no host name starts with a dot.
    base: PathBuf,
    python: String,
    /// When it last answered. Held while it is made: one job makes it, the
    /// others wait.
    answered: tokio::sync::Mutex<Option<Instant>>,
}

impl Environment {
    pub fn new(scripts: &Path, python: &str) -> Self {
        Environment {
            base: scripts.join(".python"),
            python: python.to_string(),
            answered: tokio::sync::Mutex::new(None),
        }
    }

    /// One folder per content: a new release with other libraries makes its
    /// own, and the old one goes.
    fn folder(&self) -> PathBuf {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(format!("{RUNNER}\n{LIBRARIES}"));
        let name: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
        self.base.join(name)
    }

    fn program(folder: &Path) -> PathBuf {
        if cfg!(windows) {
            folder.join("Scripts").join("python.exe")
        } else {
            folder.join("bin").join("python")
        }
    }

    fn runner(folder: &Path) -> PathBuf {
        folder.join("run.py")
    }

    /// Made whole: `run.py` is written last.
    pub fn is_ready(&self) -> bool {
        Self::runner(&self.folder()).is_file()
    }

    /// What starts a script here.
    pub fn command(&self) -> (PathBuf, PathBuf) {
        let folder = self.folder();
        (Self::program(&folder), Self::runner(&folder))
    }

    /// Makes the environment if it is not here, or no longer answers (the
    /// machine's Python was replaced).
    pub async fn prepare(&self) -> Result<(), RuntimeError> {
        let mut answered = self.answered.lock().await;
        if self.is_ready() && answered.is_some_and(|at| at.elapsed() < TRUSTED) {
            return Ok(());
        }
        let folder = self.folder();
        let program = Self::program(&folder);
        if self.is_ready() && run(&program, &["-c", "import httpx"]).await.is_ok() {
            *answered = Some(Instant::now());
            return Ok(());
        }
        *answered = None;
        let wrote = |err: std::io::Error| {
            RuntimeError::new(format!("could not prepare {}: {err}", folder.display()))
        };
        if folder.exists() {
            std::fs::remove_dir_all(&folder).map_err(wrote)?;
        }
        std::fs::create_dir_all(&self.base).map_err(wrote)?;
        tracing::info!(folder = %folder.display(), "making the Python environment of the small scripts");
        run(
            Path::new(&self.python),
            &["-m", "venv", &folder.to_string_lossy()],
        )
        .await
        .map_err(|why| RuntimeError::new(format!("{} -m venv: {why}", self.python)))?;
        let list = folder.join("requirements.txt");
        std::fs::write(&list, LIBRARIES).map_err(wrote)?;
        run(
            &program,
            &[
                "-m",
                "pip",
                "install",
                "--quiet",
                "--disable-pip-version-check",
                "--no-input",
                "--require-hashes",
                "--only-binary=:all:",
                "-r",
                &list.to_string_lossy(),
            ],
        )
        .await
        .map_err(|why| RuntimeError::new(format!("pip install: {why}")))?;
        std::fs::write(Self::runner(&folder), RUNNER).map_err(wrote)?;
        for old in std::fs::read_dir(&self.base)
            .into_iter()
            .flatten()
            .flatten()
        {
            if old.path() != folder {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        *answered = Some(Instant::now());
        Ok(())
    }

    pub async fn remove(&self) {
        *self.answered.lock().await = None;
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// Runs one step with the environment a script gets (no variable of the
/// server's own, the token among them), to its end or this future's.
async fn run(program: &Path, args: &[&str]) -> Result<(), String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(crate::native::job_env(std::env::vars_os(), &[]))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = command.output().await.map_err(|err| err.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let last = said
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("no message");
    Err(format!(
        "{}: {}",
        out.status,
        last.chars().take(300).collect::<String>()
    ))
}

/// Whether the Python of a Windows server answers, asked again after
/// [`TRUSTED`]: a server without one is not offered small scripts.
pub async fn python_answers(python: &str) -> bool {
    static LAST: tokio::sync::Mutex<Option<(Instant, bool)>> = tokio::sync::Mutex::const_new(None);
    let mut last = LAST.lock().await;
    if let Some((at, answer)) = *last {
        if at.elapsed() < TRUSTED {
            return answer;
        }
    }
    let ask = run(Path::new(python), &["--version"]);
    let answer = matches!(
        tokio::time::timeout(Duration::from_secs(5), ask).await,
        Ok(Ok(()))
    );
    *last = Some((Instant::now(), answer));
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that has `TAG` does not ask for it again: another content
    /// under the same number would reach nobody.
    #[test]
    fn a_change_in_the_image_is_the_next_tag() {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(format!(
            "{RUNNER}\n{LIBRARIES}\n{}",
            include_str!("../images/python/Dockerfile")
        ));
        let now: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            (TAG, now.as_str()),
            ("1", "bca7c190675e"),
            "images/python changed: give TAG the next number, and this test the new hash"
        );
    }

    #[test]
    fn only_the_light_image_by_its_exact_name() {
        assert!(is(IMAGE));
        assert!(is(&image()));
        for other in [
            "ghcr.io/nailtongomes/shutup-and-run-python-evil:1",
            "ghcr.io/nailtongomes/shutup-and-run-python:",
            "ghcr.io/nailtongomes/shutup-and-run-python:1/evil",
            "ghcr.io/nailtongomes/shutup-and-run-python:1@sha256:ab",
            "ghcr.io/nailtongomes/shutup-and-run-python@sha256:ab",
            "ghcr.io/nailtongomes/shutup-and-run-python:5000/x",
            "ghcr.io/nailtongomes/shutup-and-run",
            "evil/ghcr.io/nailtongomes/shutup-and-run-python",
        ] {
            assert!(!is(other), "{other}");
        }
    }

    /// Every library is held by its hash and is pure Python for any system.
    #[test]
    fn every_library_is_pinned() {
        for line in LIBRARIES.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            assert!(line.contains("=="), "{line}");
            assert_eq!(line.matches("--hash=sha256:").count(), 1, "{line}");
        }
    }
}
