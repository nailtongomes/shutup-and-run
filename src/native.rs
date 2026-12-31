//! A Windows server without WSL or Docker (0.2.51): `resource_profile =
//! "server"` on the Windows `.exe` itself. A job's `image` is the address of
//! a script (`https://HOST/PATH/NAME.py`, `.ps1`, `.cmd`, `.bat` or `.exe`),
//! allowed by an allowlist entry that is that address or a folder of it.
//! The script is kept in `scripts_dir`, in a folder named after its address,
//! and fetched again only when the server says it changed (`If-None-Match`,
//! `If-Modified-Since`); `#sha256=HEX` at the end of the address pins it, and
//! a copy that matches is run without asking the network. The job is a
//! process of the logged-on user, in a Job Object of its own: its memory
//! and CPU limits are the Job Object's, and when the script ends, times out
//! or is cancelled, every process it started ends with it. Everything above
//! the runtime (the API and its token, admission, the history, the logs,
//! callbacks, `/metrics`, the relay, the monitor) is the Linux server's.
//!
//! On Linux and in the tests the same runtime runs a script in a process
//! group of its own, which the kill ends; only the Windows build uses it in
//! `serve`.

use crate::runtime::{Applied, Inspected, Progress, Runtime, RuntimeError, StartSpec, Stats};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a script may be: the extension picks the program that runs it.
pub const EXTENSIONS: &[&str] = &["py", "ps1", "cmd", "bat", "exe"];
/// The largest script fetched. A bigger one is refused, never cut.
pub const MAX_SCRIPT_BYTES: u64 = 64 * 1024 * 1024;
/// The exit code of a job its server ended (a timeout, a cancel), like a
/// container's after SIGKILL.
pub const KILLED: i64 = 137;
/// A job whose memory peaked this close to its limit is said to have hit it.
const NEAR_LIMIT: u64 = 32 * 1024 * 1024;
/// How long one fetch of a script may take. The launcher's own pull limit
/// is longer.
const FETCH_SECS: u64 = 120;
/// How much of what a job prints is kept while it runs: its end, in memory.
/// A script that prints in a loop costs this and no disk.
const KEEP_OUTPUT: usize = crate::joblogs::MAX_BYTES;
/// How long the end of the output is waited for once every process of the
/// job is gone. It is there at once; this only keeps a pipe that something
/// else holds from holding the job.
const DRAIN: Duration = Duration::from_secs(2);
/// Variables of the server that a script never sees: the token is one.
const OWN_ENV_PREFIX: &str = "SHUTUP_AND_RUN_";

/// A Windows server's own folder: `%LOCALAPPDATA%\shutup-and-run\server`,
/// the logged-on user's, where its config.json, history, logs and scripts
/// live. Not the WSL worker's, which keeps them inside its distribution.
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("shutup-and-run")
        .join("server")
}

/// `config.json` of a Windows server. Its presence is what makes the
/// `.exe`'s commands (`config`, `jobs`, `doctor`, ...) this server's
/// rather than the WSL worker's.
pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// This Windows `.exe` is a server's: its config is here, or named.
pub fn here() -> bool {
    cfg!(windows) && (std::env::var_os("SHUTUP_AND_RUN_CONFIG").is_some() || config_path().exists())
}

/// A script's address, checked: the canonical form only, so that what the
/// allowlist matched is what is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptUrl {
    /// The address without `#sha256=...`: what is fetched and matched.
    pub url: String,
    /// The pin, 64 lowercase hex characters.
    pub sha256: Option<String>,
    /// The folder of its host (`host`, or `host_port`) under `scripts_dir`.
    host: String,
    segments: Vec<String>,
    pub extension: String,
}

fn bad(why: &str) -> String {
    format!("the script's address is invalid: {why}")
}

/// The address without its `#sha256=HEX`, and that pin.
fn pinned(raw: &str) -> Result<(&str, Option<String>), String> {
    let Some((address, fragment)) = raw.split_once('#') else {
        return Ok((raw, None));
    };
    let hex = fragment
        .strip_prefix("sha256=")
        .ok_or_else(|| bad("the only part after # is sha256=HEX"))?;
    if hex.len() != 64 || !hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(bad("sha256= takes 64 lowercase hex characters"));
    }
    Ok((address, Some(hex.to_string())))
}

/// `https://HOST[:PORT]/PATH/NAME.EXT[#sha256=HEX]`, or `http://` to a
/// loopback host. Each path segment is letters, digits, `.`, `_`, `-` or
/// `~`; no query, no login, no `..`, no percent sign.
pub fn parse(raw: &str) -> Result<ScriptUrl, String> {
    if raw.is_empty() || raw.len() > 512 {
        return Err(bad("it is empty or longer than 512 characters"));
    }
    let (address, sha256) = pinned(raw)?;
    if address
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '%' | '?' | '@'))
    {
        return Err(bad("no spaces, backslash, %, ? or @"));
    }
    let parsed = reqwest::Url::parse(address).map_err(|_| bad("it is not a URL"))?;
    // Url::parse resolves `..` and lowercases the host: the address must be
    // written as it will be fetched.
    if parsed.as_str() != address {
        return Err(bad(&format!("write it as {}", parsed.as_str())));
    }
    let host = parsed.host_str().ok_or_else(|| bad("it has no host"))?;
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    match parsed.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(bad("https://, or http:// to this machine only")),
    }
    let segments: Vec<String> = parsed
        .path_segments()
        .map(|segments| segments.map(str::to_string).collect())
        .unwrap_or_default();
    for segment in &segments {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || !segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '~'))
        {
            return Err(bad(
                "each part of the path is letters, digits, '.', '_', '-' or '~'",
            ));
        }
    }
    let name = segments.last().ok_or_else(|| bad("it names no file"))?;
    let extension = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .filter(|ext| EXTENSIONS.contains(&ext.as_str()))
        .ok_or_else(|| bad("the file ends in .py, .ps1, .cmd, .bat or .exe"))?;
    let folder = match parsed.port() {
        Some(port) => format!("{host}_{port}"),
        None => host.to_string(),
    };
    Ok(ScriptUrl {
        url: address.to_string(),
        sha256,
        host: folder.replace([':', '[', ']'], "_"),
        segments,
        extension,
    })
}

/// An address a person gives for one download to the machine's own folder
/// (0.4.1): any `http` or `https` one, a query included, and never one with
/// a login in it. Nothing of it becomes a path: the name is checked apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnyUrl {
    url: reqwest::Url,
    sha256: Option<String>,
}

impl AnyUrl {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() || raw.len() > 2048 || raw.chars().any(|c| c.is_control() || c == ' ') {
            return Err(bad("it is empty, has a space or is over 2048 characters"));
        }
        let (address, sha256) = pinned(raw)?;
        let url = reqwest::Url::parse(address).map_err(|_| bad("it is not a URL"))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(bad("https:// or http://, and a host"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(bad("no login in it"));
        }
        Ok(Self { url, sha256 })
    }

    /// The last part of its path, which may be a script's name.
    pub fn file(&self) -> String {
        let last = self.url.path().rsplit('/').next().unwrap_or_default();
        percent_encoding::percent_decode_str(last)
            .decode_utf8_lossy()
            .into_owned()
    }

    /// For a log line: no query, which may be a signature or a token.
    pub fn shown(&self) -> String {
        let mut url = self.url.clone();
        url.set_query(None);
        url.to_string()
    }
}

/// What the address answered is a web page: the page about a script (a
/// repository's, a login's), not the script.
pub fn is_web_page(body: &[u8]) -> bool {
    let start = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    let start = String::from_utf8_lossy(&start[..start.len().min(512)]).to_ascii_lowercase();
    let start = start.trim_start();
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

/// An allowlist entry of a Windows server: a script's address, or a folder
/// (ending in `/`) whose scripts are all allowed.
pub fn validate_entry(entry: &str) -> Result<(), String> {
    if entry.contains('#') {
        return Err(format!(
            "allowlist entry {entry}: no #sha256= in the allowlist; a job's address carries it"
        ));
    }
    let probe = if entry.ends_with('/') {
        format!("{entry}a.py")
    } else {
        entry.to_string()
    };
    parse(&probe)
        .map(|_| ())
        .map_err(|err| format!("allowlist entry {entry}: {err}"))
}

/// The entry is the address, or a folder that holds it. The checks of
/// [`parse`] leave no `..` that could climb out of the folder.
pub fn allowed(script: &ScriptUrl, allowlist: &[String]) -> bool {
    allowlist.iter().any(|entry| {
        script.url == *entry || (entry.ends_with('/') && script.url.starts_with(entry.as_str()))
    })
}

/// Where the script is kept: `scripts_dir\HOST\PATH\NAME.EXT`.
pub fn local_path(dir: &Path, script: &ScriptUrl) -> PathBuf {
    let mut path = dir.join(&script.host);
    for segment in &script.segments {
        path.push(segment);
    }
    path
}

/// What the last fetch was told, to ask "changed since?" the next time.
fn meta_path(local: &Path) -> PathBuf {
    let mut name = local.file_name().unwrap_or_default().to_os_string();
    name.push(".download.json");
    local.with_file_name(name)
}

/// The program and its arguments for a script: Python for `.py` (the
/// machine's `python` setting), Windows PowerShell for `.ps1`, the file
/// itself for `.exe`, `.cmd` and `.bat`: the standard library runs a batch
/// file with `cmd.exe /d /c` and quotes its arguments for `cmd`, so a `&`
/// in one is text and never a second command. The job's `command` follows,
/// as the script's arguments.
pub fn command_for(
    local: &Path,
    extension: &str,
    python: &str,
    args: &[String],
) -> (String, Vec<String>) {
    let script = local.to_string_lossy().into_owned();
    let (program, mut argv) = match extension {
        "py" => (python.to_string(), vec![script]),
        "ps1" => (
            "powershell.exe".to_string(),
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ]
            .iter()
            .map(|s| s.to_string())
            .chain([script])
            .collect(),
        ),
        _ => (script, Vec::new()),
    };
    argv.extend(args.iter().cloned());
    (program, argv)
}

/// The environment of a script: the logged-on user's (its `PATH`, `TEMP`,
/// profile), less every variable of the server's own (`SHUTUP_AND_RUN_*`,
/// the token among them, in any case: Windows' names ignore it), then
/// [`PYTHON_ENV`] where the user set none, then the job's `env` on top.
pub fn job_env(
    inherited: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    job: &[String],
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut env: Vec<_> = inherited
        .into_iter()
        .filter(|(name, _)| {
            !name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with(OWN_ENV_PREFIX)
        })
        .collect();
    for (name, value) in PYTHON_ENV {
        if !env
            .iter()
            .any(|(set, _)| set.to_string_lossy().eq_ignore_ascii_case(name))
        {
            env.push((name.into(), value.into()));
        }
    }
    for pair in job {
        if let Some((name, value)) = pair.split_once('=') {
            env.push((name.into(), value.into()));
        }
    }
    env
}

/// What a Python script prints reaches the log as it prints it, not when it
/// ends, and in UTF-8, not in the Windows code page. Files it opens are read
/// and written as before.
const PYTHON_ENV: [(&str, &str); 2] = [("PYTHONUNBUFFERED", "1"), ("PYTHONIOENCODING", "utf-8")];

fn sha256_of(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// The copy here can run as it is: it exists, and matches the pin if any.
/// What fetches a script: https after a redirect, and a limit of time.
fn fetcher() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(FETCH_SECS))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || attempt.url().scheme() != "https" {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .user_agent(concat!("shutup-and-run/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| format!("http client: {err}"))
}

/// A script's body that did not come whole, or is not what it should be.
enum Broken {
    Cut(String),
    Refused(String),
}

async fn read_body(
    mut response: reqwest::Response,
    pin: Option<&str>,
    progress: &Progress<'_>,
) -> Result<Vec<u8>, Broken> {
    let total = response.content_length().unwrap_or(0);
    if total > MAX_SCRIPT_BYTES {
        return Err(Broken::Refused(format!(
            "the script is {total} bytes, over the {MAX_SCRIPT_BYTES} this server fetches"
        )));
    }
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                body.extend_from_slice(&chunk);
                if body.len() as u64 > MAX_SCRIPT_BYTES {
                    return Err(Broken::Refused(format!(
                        "the script is over the {MAX_SCRIPT_BYTES} bytes this server fetches"
                    )));
                }
                progress(body.len() as u64, total.max(body.len() as u64));
            }
            Ok(None) => break,
            Err(err) => return Err(Broken::Cut(err.without_url().to_string())),
        }
    }
    if let Some(pin) = pin {
        let got = sha256_hex(&body);
        if got != pin {
            return Err(Broken::Refused(format!(
                "the script fetched has sha256 {got}, not the {pin} its address pins"
            )));
        }
    }
    Ok(body)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The script an address answers now, whole, for the machine's own folder.
pub(crate) async fn download(script: &AnyUrl) -> Result<Vec<u8>, String> {
    let response = fetcher()?
        .get(script.url.clone())
        .send()
        .await
        .map_err(|err| err.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("the address answered {}", response.status()));
    }
    let body = read_body(response, script.sha256.as_deref(), &|_, _| {})
        .await
        .map_err(|err| {
            let (Broken::Cut(why) | Broken::Refused(why)) = err;
            why
        })?;
    if body.is_empty() {
        return Err("the address answered an empty file".into());
    }
    if is_web_page(&body) {
        return Err("the address answered a web page, not a script: on GitHub, use the address of its Raw button".into());
    }
    Ok(body)
}

fn present(local: &Path, script: &ScriptUrl) -> bool {
    match &script.sha256 {
        Some(pin) => sha256_of(local).as_deref() == Some(pin.as_str()),
        None => local.is_file(),
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Meta {
    etag: Option<String>,
    last_modified: Option<String>,
}

/// One running or ended script.
struct Run {
    image: String,
    tree: Arc<tree::Tree>,
    deadline_unix: u64,
    exit: Arc<Mutex<Option<i64>>>,
    output: Arc<Output>,
    applied: Applied,
    memory_limit: Option<u64>,
}

pub struct ProcessRuntime {
    scripts: PathBuf,
    /// `local_scripts`: the machine's own.
    local: Option<PathBuf>,
    python: String,
    client: reqwest::Client,
    /// One script is written at a time: two jobs may fetch the same one.
    writing: Mutex<()>,
    jobs: Mutex<HashMap<String, Run>>,
    /// The light image's scripts (0.4.10).
    quick: crate::quick::Environment,
    exits: tokio::sync::mpsc::UnboundedSender<(String, i64)>,
    receiver: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<(String, i64)>>>,
}

impl ProcessRuntime {
    /// `scripts` keeps the scripts. `runs` is where a server before 0.3.16
    /// wrote what a job printed: what a crash left there goes.
    pub fn new(scripts: PathBuf, runs: PathBuf, python: String) -> Result<Self, RuntimeError> {
        std::fs::create_dir_all(&scripts).map_err(|err| {
            RuntimeError::new(format!("could not create {}: {err}", scripts.display()))
        })?;
        forget_old_runs(&runs);
        let client = fetcher().map_err(RuntimeError::new)?;
        let (exits, receiver) = tokio::sync::mpsc::unbounded_channel();
        Ok(Self {
            quick: crate::quick::Environment::new(&scripts, &python),
            scripts,
            local: None,
            python,
            client,
            writing: Mutex::new(()),
            jobs: Mutex::new(HashMap::new()),
            exits,
            receiver: Mutex::new(Some(receiver)),
        })
    }

    /// The folder of the machine's own scripts, if it named one.
    pub fn with_local(mut self, folder: Option<PathBuf>) -> Self {
        self.local = folder;
        self
    }

    /// The file of `local:NAME`.
    fn own_script(&self, image: &str) -> Result<(String, PathBuf), RuntimeError> {
        let script = crate::local::parse(image).map_err(RuntimeError::new)?;
        let folder = self
            .local
            .as_deref()
            .ok_or_else(|| RuntimeError::new("local_scripts is not set"))?;
        let path = crate::local::resolve(folder, &script).map_err(RuntimeError::new)?;
        Ok((script.extension, path))
    }

    fn script(&self, image: &str) -> Result<(ScriptUrl, PathBuf), RuntimeError> {
        let script = parse(image).map_err(RuntimeError::new)?;
        let local = local_path(&self.scripts, &script);
        Ok((script, local))
    }

    /// Fetches the script unless the copy here is the one asked for. A
    /// network failure or a 5xx with a copy here runs that copy (a warning
    /// in the log); a 404 or a 403 is the server's answer and fails.
    async fn fetch(
        &self,
        script: &ScriptUrl,
        local: &Path,
        progress: &Progress<'_>,
    ) -> Result<(), RuntimeError> {
        if script.sha256.is_some() && present(local, script) {
            return Ok(());
        }
        let here = local.is_file();
        let meta: Meta = if here {
            std::fs::read(meta_path(local))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        } else {
            Meta::default()
        };
        let mut request = self.client.get(&script.url);
        if here && script.sha256.is_none() {
            if let Some(etag) = &meta.etag {
                request = request.header(reqwest::header::IF_NONE_MATCH, etag);
            }
            if let Some(date) = &meta.last_modified {
                request = request.header(reqwest::header::IF_MODIFIED_SINCE, date);
            }
        }
        let fallback = |why: String| {
            if here && script.sha256.is_none() {
                tracing::warn!(script = %script.url, %why, "running the copy kept here");
                Ok(())
            } else {
                Err(RuntimeError::new(format!(
                    "could not fetch the script: {why}"
                )))
            }
        };
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => return fallback(err.without_url().to_string()),
        };
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED && here {
            return Ok(());
        }
        if status.is_server_error() {
            return fallback(format!("the server answered {status}"));
        }
        if !status.is_success() {
            return Err(RuntimeError::new(format!(
                "could not fetch the script: the server answered {status}"
            )));
        }
        let header = |name| {
            response
                .headers()
                .get(name)
                .and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok())
                .map(str::to_string)
        };
        let fresh = Meta {
            etag: header(reqwest::header::ETAG),
            last_modified: header(reqwest::header::LAST_MODIFIED),
        };
        let body = match read_body(response, script.sha256.as_deref(), progress).await {
            Ok(body) => body,
            Err(Broken::Cut(why)) => return fallback(why),
            Err(Broken::Refused(why)) => return Err(RuntimeError::new(why)),
        };
        let _writing = self.writing.lock().expect("writing");
        let folder = local.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder).map_err(|err| {
            RuntimeError::new(format!("could not create {}: {err}", folder.display()))
        })?;
        // The same script, which a job that started with this one just wrote,
        // stays: that job may be opening it, and Windows would refuse.
        if std::fs::read(local).ok().as_deref() != Some(body.as_slice()) {
            let mut part = local.as_os_str().to_os_string();
            part.push(".part");
            let part = PathBuf::from(part);
            std::fs::write(&part, &body).map_err(|err| {
                RuntimeError::new(format!("could not write {}: {err}", part.display()))
            })?;
            // A running .exe cannot be replaced on Windows: the job fails, and
            // the next one fetches it again.
            if let Err(err) = std::fs::rename(&part, local) {
                let _ = std::fs::remove_file(&part);
                return Err(RuntimeError::new(format!(
                    "could not replace {} (a job may be running it): {err}",
                    local.display()
                )));
            }
        }
        if let Ok(bytes) = serde_json::to_vec(&fresh) {
            let _ = std::fs::write(meta_path(local), bytes);
        }
        Ok(())
    }

    /// The exits of the scripts, for [`spawn_exit_watcher`]. Taken once.
    fn take_exits(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<(String, i64)>> {
        self.receiver.lock().expect("receiver").take()
    }

    fn running(&self, id: &str) -> Option<bool> {
        let jobs = self.jobs.lock().expect("jobs");
        let run = jobs.get(id)?;
        let ended = run.exit.lock().expect("exit").is_some();
        Some(!ended)
    }
}

/// The launcher hears of a script's end as it hears of a container's.
pub fn spawn_exit_watcher(runtime: Arc<ProcessRuntime>, launcher: Arc<crate::launcher::Launcher>) {
    let Some(exits) = runtime.take_exits() else {
        return;
    };
    let exits = Arc::new(tokio::sync::Mutex::new(exits));
    crate::alive::keep("scripts' ends", move || {
        let (exits, launcher) = (exits.clone(), launcher.clone());
        async move {
            let mut exits = exits.lock().await;
            while let Some((id, code)) = exits.recv().await {
                launcher.on_exit(&id, code).await;
            }
        }
    });
}

/// The end of what a job printed, at most [`KEEP_OUTPUT`] bytes, and when it
/// last printed (Unix seconds, 0 before the first byte).
#[derive(Default)]
struct Output(
    Mutex<std::collections::VecDeque<u8>>,
    std::sync::atomic::AtomicI64,
);

impl Output {
    fn push(&self, bytes: &[u8]) {
        let mut kept = self.0.lock().expect("output");
        let bytes = &bytes[bytes.len().saturating_sub(KEEP_OUTPUT)..];
        let over = (kept.len() + bytes.len()).saturating_sub(KEEP_OUTPUT);
        kept.drain(..over);
        // Never more room than what is kept: it doubles on its own.
        let room = KEEP_OUTPUT.min(2 * (kept.len() + bytes.len()));
        let more = room - kept.len();
        kept.reserve_exact(more);
        kept.extend(bytes);
        self.1.store(
            crate::status::now_unix(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    fn last_at(&self) -> Option<i64> {
        Some(self.1.load(std::sync::atomic::Ordering::Relaxed)).filter(|at| *at > 0)
    }

    fn tail(&self, max_bytes: usize) -> Vec<u8> {
        let kept = self.0.lock().expect("output");
        let start = kept.len().saturating_sub(max_bytes);
        kept.range(start..).copied().collect()
    }

    /// Reads until every process that holds the other end is gone.
    fn fill(&self, mut from: impl std::io::Read) {
        let mut buffer = [0u8; 64 * 1024];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => self.push(&buffer[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }
}

/// Deletes the `*.out` files of a server before 0.3.16, and the folder once
/// it is empty. Nothing else in it is touched.
fn forget_old_runs(runs: &Path) {
    let Ok(entries) = std::fs::read_dir(runs) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().is_some_and(|ext| ext == "out") {
            let _ = std::fs::remove_file(path);
        }
    }
    let _ = std::fs::remove_dir(runs);
}

#[async_trait]
impl Runtime for ProcessRuntime {
    async fn pull(&self, image: &str, progress: &Progress<'_>) -> Result<(), RuntimeError> {
        if crate::local::is(image) {
            return self.own_script(image).map(|_| ());
        }
        if crate::quick::is(image) {
            return self.quick.prepare().await;
        }
        let (script, local) = self.script(image)?;
        self.fetch(&script, &local, progress).await
    }

    async fn has_image(&self, image: &str) -> bool {
        if crate::local::is(image) {
            return self.own_script(image).is_ok();
        }
        if crate::quick::is(image) {
            return self.quick.is_ready();
        }
        self.script(image)
            .map(|(script, local)| present(&local, &script))
            .unwrap_or(false)
    }

    async fn running_ids(&self) -> Result<Vec<String>, RuntimeError> {
        let jobs = self.jobs.lock().expect("jobs");
        Ok(jobs
            .iter()
            .filter(|(_, run)| run.exit.lock().expect("exit").is_none())
            .map(|(id, _)| id.clone())
            .collect())
    }

    async fn start(&self, id: &str, spec: &StartSpec) -> Result<(), RuntimeError> {
        if !spec.binds.is_empty() {
            return Err(RuntimeError::new("a Windows server mounts nothing"));
        }
        let quick = crate::quick::is(&spec.image).then(|| self.quick.command());
        let (extension, local) = if let Some((_, runner)) = &quick {
            ("py".to_string(), runner.clone())
        } else if crate::local::is(&spec.image) {
            self.own_script(&spec.image)?
        } else {
            let (script, local) = self.script(&spec.image)?;
            if !present(&local, &script) {
                return Err(RuntimeError::new(format!(
                    "the script is not here: {}",
                    local.display()
                )));
            }
            (script.extension, local)
        };
        let pipe = |err: std::io::Error| RuntimeError::new(format!("a pipe: {err}"));
        let (printed, stdout) = std::io::pipe().map_err(pipe)?;
        let stderr = stdout.try_clone().map_err(pipe)?;
        let args = spec.command.clone().unwrap_or_default();
        let python = match &quick {
            Some((python, _)) => python.to_string_lossy().into_owned(),
            None => self.python.clone(),
        };
        let (program, argv) = command_for(&local, &extension, &python, &args);
        let mut command = std::process::Command::new(&program);
        command
            .args(&argv)
            .current_dir(local.parent().unwrap_or(Path::new(".")))
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        command
            .env_clear()
            .envs(job_env(std::env::vars_os(), &spec.env));
        let memory_limit = spec
            .memory_bytes
            .filter(|bytes| *bytes > 0)
            .map(|bytes| bytes as u64);
        let cpus = spec.nano_cpus.map(|nano| nano as f64 / 1e9);
        let (tree, mut child) = tree::Tree::spawn(command, memory_limit, cpus)
            .map_err(|err| RuntimeError::new(format!("could not start {program}: {err}")))?;
        let tree = Arc::new(tree);
        let exit = Arc::new(Mutex::new(None));
        // `spawn` took the command, and with it this side's writing end: the
        // reader ends when the last process of the job does.
        let output = Arc::new(Output::default());
        let (drained, all_read) = std::sync::mpsc::channel();
        let filling = output.clone();
        std::thread::spawn(move || {
            filling.fill(printed);
            let _ = drained.send(());
        });
        let applied = Applied {
            nano_cpus: spec.nano_cpus.unwrap_or(0),
            memory_bytes: spec.memory_bytes.unwrap_or(0),
            memory_swap: spec.memory_bytes.unwrap_or(0),
        };
        self.jobs.lock().expect("jobs").insert(
            id.to_string(),
            Run {
                image: spec.image.clone(),
                tree: tree.clone(),
                deadline_unix: spec.deadline_unix,
                exit: exit.clone(),
                output,
                applied,
                memory_limit,
            },
        );
        let exits = self.exits.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.code().map(i64::from).unwrap_or(KILLED),
                Err(_) => KILLED,
            };
            // What the script left running (a browser, its driver, Excel)
            // ends with it.
            tree.kill();
            let _ = all_read.recv_timeout(DRAIN);
            *exit.lock().expect("exit") = Some(code);
            let _ = exits.send((id, code));
        });
        Ok(())
    }

    async fn inspect(&self, id: &str) -> Result<Inspected, RuntimeError> {
        let jobs = self.jobs.lock().expect("jobs");
        Ok(match jobs.get(id) {
            None => Inspected::NotFound,
            Some(run) => match *run.exit.lock().expect("exit") {
                None => Inspected::Running,
                Some(exit_code) => Inspected::Exited { exit_code },
            },
        })
    }

    async fn applied(&self, id: &str) -> Result<Option<Applied>, RuntimeError> {
        Ok(self
            .jobs
            .lock()
            .expect("jobs")
            .get(id)
            .map(|run| run.applied))
    }

    async fn list_expired(&self, now_unix: u64) -> Result<Vec<String>, RuntimeError> {
        let jobs = self.jobs.lock().expect("jobs");
        Ok(jobs
            .iter()
            .filter(|(_, run)| {
                run.deadline_unix != 0
                    && run.deadline_unix <= now_unix
                    && run.exit.lock().expect("exit").is_none()
            })
            .map(|(id, _)| id.clone())
            .collect())
    }

    async fn kill(&self, id: &str) -> Result<(), RuntimeError> {
        let tree = self
            .jobs
            .lock()
            .expect("jobs")
            .get(id)
            .map(|run| run.tree.clone());
        match tree {
            Some(tree) => {
                tree.kill();
                Ok(())
            }
            None => Err(RuntimeError::new(format!("no job {id} here"))),
        }
    }

    async fn tail_logs(&self, id: &str, lines: usize) -> Result<String, RuntimeError> {
        let Some(output) = self
            .jobs
            .lock()
            .expect("jobs")
            .get(id)
            .map(|run| run.output.clone())
        else {
            return Ok(String::new());
        };
        let text = String::from_utf8_lossy(&output.tail(KEEP_OUTPUT)).into_owned();
        let all: Vec<&str> = text.lines().collect();
        Ok(all[all.len().saturating_sub(lines)..].join("\n"))
    }

    fn last_output_at(&self, id: &str) -> Option<i64> {
        let jobs = self.jobs.lock().expect("jobs");
        jobs.get(id).and_then(|run| run.output.last_at())
    }

    async fn output(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, RuntimeError> {
        Ok(self
            .jobs
            .lock()
            .expect("jobs")
            .get(id)
            .map(|run| run.output.tail(max_bytes))
            .unwrap_or_default())
    }

    async fn remove(&self, id: &str) -> Result<(), RuntimeError> {
        if self.running(id) == Some(true) {
            return Err(RuntimeError::new(format!("job {id} is still running")));
        }
        self.jobs.lock().expect("jobs").remove(id);
        Ok(())
    }

    async fn list_stopped(&self) -> Result<Vec<String>, RuntimeError> {
        let jobs = self.jobs.lock().expect("jobs");
        Ok(jobs
            .iter()
            .filter(|(_, run)| run.exit.lock().expect("exit").is_some())
            .map(|(id, _)| id.clone())
            .collect())
    }

    async fn image_in_use(&self, image: &str) -> Result<bool, RuntimeError> {
        // The person's own file is never the cleanup's.
        if crate::local::is(image) {
            return Ok(true);
        }
        let jobs = self.jobs.lock().expect("jobs");
        Ok(jobs
            .values()
            .any(|run| run.image == image && run.exit.lock().expect("exit").is_none()))
    }

    async fn remove_image(&self, image: &str) -> Result<(), RuntimeError> {
        if crate::local::is(image) {
            return Err(RuntimeError::new("a script of the machine's own stays"));
        }
        if crate::quick::is(image) {
            self.quick.remove().await;
            return Ok(());
        }
        let (_, local) = self.script(image)?;
        let _ = std::fs::remove_file(meta_path(&local));
        match std::fs::remove_file(&local) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(RuntimeError::new(format!(
                "could not remove {}: {err}",
                local.display()
            ))),
        }
    }

    async fn cleanup_created(&self) -> Result<usize, RuntimeError> {
        Ok(0)
    }

    /// The Job Object's peak came within [`NEAR_LIMIT`] of its limit: an
    /// allocation was most likely refused.
    /// shortcut: the peak, not the job's own notice; one allocation bigger
    /// than what was left is not seen. Upgrade to a completion port
    /// (`JOB_OBJECT_MSG_JOB_MEMORY_LIMIT`) if the history must catch it.
    async fn oom_killed(&self, id: &str) -> Result<bool, RuntimeError> {
        let jobs = self.jobs.lock().expect("jobs");
        let Some(run) = jobs.get(id) else {
            return Ok(false);
        };
        Ok(match (run.memory_limit, run.tree.peak_memory()) {
            (Some(limit), Some(peak)) => peak.saturating_add(NEAR_LIMIT) >= limit,
            _ => false,
        })
    }

    /// CPU time and the peak of memory committed, from the Job Object.
    async fn stats(&self, id: &str) -> Result<Option<Stats>, RuntimeError> {
        let jobs = self.jobs.lock().expect("jobs");
        let Some(run) = jobs.get(id) else {
            return Ok(None);
        };
        Ok(Some(Stats {
            throttling: None,
            cpu_ns: run.tree.cpu_ns(),
            memory_bytes: run.tree.peak_memory(),
            network_bytes: None,
        }))
    }
}

#[cfg(windows)]
mod tree {
    //! A Job Object per job. `KILL_ON_JOB_CLOSE`: when its handle closes
    //! (the job is removed, or the server process ends), what is left of
    //! the tree ends too. The process starts suspended and is resumed only
    //! once it is in the job, so nothing it starts escapes.
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;

    // As the other declarations of these functions in the crate have it.
    type Handle = isize;

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const LIMIT_JOB_MEMORY: u32 = 0x0000_0200;
    const LIMIT_DIE_ON_UNHANDLED_EXCEPTION: u32 = 0x0000_0400;
    const LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const BASIC_ACCOUNTING: i32 = 1;
    const EXTENDED_LIMIT: i32 = 9;
    const CPU_RATE_CONTROL: i32 = 15;
    const CPU_RATE_ENABLE: u32 = 0x1;
    const CPU_RATE_HARD_CAP: u32 = 0x4;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimit {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimit {
        basic: BasicLimit,
        io: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Accounting {
        total_user_time: i64,
        total_kernel_time: i64,
        this_period_user_time: i64,
        this_period_kernel_time: i64,
        page_faults: u32,
        total_processes: u32,
        active_processes: u32,
        terminated_processes: u32,
    }

    #[repr(C)]
    struct CpuRate {
        control_flags: u32,
        cpu_rate: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: i32, info: *mut c_void, len: u32) -> i32;
        fn QueryInformationJobObject(
            job: Handle,
            class: i32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn TerminateJobObject(job: Handle, exit_code: u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtResumeProcess(process: Handle) -> i32;
    }

    pub struct Tree {
        job: Handle,
    }

    // SAFETY: a Job Object handle may be used from any thread; the calls
    // made on it here are thread-safe Win32 calls.
    unsafe impl Send for Tree {}
    unsafe impl Sync for Tree {}

    impl Drop for Tree {
        fn drop(&mut self) {
            // SAFETY: the handle is ours and closed once, here.
            unsafe {
                CloseHandle(self.job);
            }
        }
    }

    fn last_error(what: &str) -> std::io::Error {
        let err = std::io::Error::last_os_error();
        std::io::Error::new(err.kind(), format!("{what}: {err}"))
    }

    impl Tree {
        pub fn spawn(
            mut command: std::process::Command,
            memory_limit: Option<u64>,
            cpus: Option<f64>,
        ) -> std::io::Result<(Tree, std::process::Child)> {
            // SAFETY: no attributes and no name: a new anonymous job.
            let job = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
            if job == 0 {
                return Err(last_error("CreateJobObject"));
            }
            let tree = Tree { job };
            let mut limits = ExtendedLimit::default();
            limits.basic.limit_flags = LIMIT_KILL_ON_JOB_CLOSE | LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            if let Some(bytes) = memory_limit {
                limits.basic.limit_flags |= LIMIT_JOB_MEMORY;
                limits.job_memory_limit = usize::try_from(bytes).unwrap_or(usize::MAX);
            }
            // SAFETY: the documented JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            // ours, with its own size.
            if unsafe {
                SetInformationJobObject(
                    job,
                    EXTENDED_LIMIT,
                    (&mut limits as *mut ExtendedLimit).cast(),
                    std::mem::size_of::<ExtendedLimit>() as u32,
                )
            } == 0
            {
                return Err(last_error("SetInformationJobObject (limits)"));
            }
            if let Some(cpus) = cpus {
                let machine = std::thread::available_parallelism()
                    .map(|n| n.get() as f64)
                    .unwrap_or(1.0);
                // Hundredths of a percent of the whole machine.
                let rate = (cpus / machine * 10_000.0).round();
                if rate < 10_000.0 {
                    let mut control = CpuRate {
                        control_flags: CPU_RATE_ENABLE | CPU_RATE_HARD_CAP,
                        cpu_rate: rate.max(1.0) as u32,
                    };
                    // SAFETY: the documented JOBOBJECT_CPU_RATE_CONTROL_INFORMATION.
                    if unsafe {
                        SetInformationJobObject(
                            job,
                            CPU_RATE_CONTROL,
                            (&mut control as *mut CpuRate).cast(),
                            std::mem::size_of::<CpuRate>() as u32,
                        )
                    } == 0
                    {
                        return Err(last_error("SetInformationJobObject (cpu)"));
                    }
                }
            }
            command.creation_flags(CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
            let mut child = command.spawn()?;
            let process = child.as_raw_handle() as Handle;
            // SAFETY: both handles are open: the job's is ours, the
            // process's belongs to `child`, which outlives the calls.
            unsafe {
                if AssignProcessToJobObject(job, process) == 0 {
                    let err = last_error("AssignProcessToJobObject");
                    let _ = child.kill();
                    return Err(err);
                }
                if NtResumeProcess(process) < 0 {
                    let _ = child.kill();
                    return Err(std::io::Error::other("NtResumeProcess failed"));
                }
            }
            Ok((tree, child))
        }

        /// Every process of the job ends now.
        pub fn kill(&self) {
            // SAFETY: the job's handle is open while `self` lives.
            unsafe {
                TerminateJobObject(self.job, super::KILLED as u32);
            }
        }

        pub fn cpu_ns(&self) -> Option<u64> {
            let mut info = Accounting::default();
            // SAFETY: the documented JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.job,
                    BASIC_ACCOUNTING,
                    (&mut info as *mut Accounting).cast(),
                    std::mem::size_of::<Accounting>() as u32,
                    std::ptr::null_mut(),
                ) != 0
            };
            // 100-nanosecond units.
            ok.then(|| {
                (info.total_user_time.max(0) as u64 + info.total_kernel_time.max(0) as u64)
                    .saturating_mul(100)
            })
        }

        pub fn peak_memory(&self) -> Option<u64> {
            let mut info = ExtendedLimit::default();
            // SAFETY: the documented JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.job,
                    EXTENDED_LIMIT,
                    (&mut info as *mut ExtendedLimit).cast(),
                    std::mem::size_of::<ExtendedLimit>() as u32,
                    std::ptr::null_mut(),
                ) != 0
            };
            ok.then_some(info.peak_job_memory_used as u64)
        }
    }
}

#[cfg(unix)]
mod tree {
    //! A process group per job, for the tests and for Linux: the kill ends
    //! the group. No memory or CPU limit here.
    use std::os::unix::process::CommandExt;

    pub struct Tree {
        group: i32,
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            self.kill();
        }
    }

    impl Tree {
        pub fn spawn(
            mut command: std::process::Command,
            _memory_limit: Option<u64>,
            _cpus: Option<f64>,
        ) -> std::io::Result<(Tree, std::process::Child)> {
            command.process_group(0);
            let child = command.spawn()?;
            let group = child.id() as i32;
            Ok((Tree { group }, child))
        }

        pub fn kill(&self) {
            // SAFETY: a signal to the group this job's process leads.
            unsafe {
                libc::kill(-self.group, libc::SIGKILL);
            }
        }

        pub fn cpu_ns(&self) -> Option<u64> {
            None
        }

        pub fn peak_memory(&self) -> Option<u64> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_a_person_gives_is_any_one_but_a_login() {
        for good in [
            "https://scripts.example.com/rpa/x.py",
            "http://192.0.2.7:8080/a%20b.bat?sig=a%2Fb&e=1",
            "https://scripts.example.com/download?id=7",
        ] {
            assert!(AnyUrl::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "x.py",
            "C:/robos/x.py",
            "file:///C:/robos/x.py",
            "ftp://scripts.example.com/x.py",
            "https://user:pass@scripts.example.com/x.py",
            "https://scripts.example.com/x y.py",
            "https://scripts.example.com/x.py#top",
        ] {
            assert!(AnyUrl::parse(bad).is_err(), "{bad}");
        }
        let signed = AnyUrl::parse("https://a.example/m%C3%AAs%201.py?sig=s3cret").unwrap();
        assert_eq!(signed.file(), "mês 1.py");
        assert!(!signed.shown().contains("s3cret"));
    }

    #[test]
    fn a_web_page_is_not_a_script() {
        for page in ["<!DOCTYPE html>", "\u{feff} \n<html lang=pt>"] {
            assert!(is_web_page(page.as_bytes()), "{page}");
        }
        for script in ["print('<html>')", "@echo off", "MZ\u{0}"] {
            assert!(!is_web_page(script.as_bytes()), "{script}");
        }
    }

    #[test]
    fn an_address_is_canonical_https_with_a_known_extension() {
        let script = parse("https://scripts.example.com/rpa/nfe.py").unwrap();
        assert_eq!(script.url, "https://scripts.example.com/rpa/nfe.py");
        assert_eq!(script.extension, "py");
        assert_eq!(script.sha256, None);
        let pin = "a".repeat(64);
        let pinned = parse(&format!("https://h.example/a/b.PS1#sha256={pin}")).unwrap();
        assert_eq!(pinned.extension, "ps1");
        assert_eq!(pinned.sha256.as_deref(), Some(pin.as_str()));
        assert!(parse("http://127.0.0.1:8000/x.cmd").is_ok());
        for wrong in [
            "",
            "http://scripts.example.com/a.py",
            "ftp://scripts.example.com/a.py",
            "https://Scripts.example.com/a.py",
            "https://scripts.example.com/a/../b.py",
            "https://scripts.example.com/a/%2e%2e/b.py",
            "https://scripts.example.com/a.py?token=x",
            "https://user:pw@scripts.example.com/a.py",
            "https://scripts.example.com/a b.py",
            "https://scripts.example.com\\a.py",
            "https://scripts.example.com/a.sh",
            "https://scripts.example.com/",
            "https://scripts.example.com//a.py",
            "https://scripts.example.com/a.py#top",
            "https://scripts.example.com/a.py#sha256=ABC",
            "https://scripts.example.com:443/a.py",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_allowlist_takes_a_folder_or_one_address_and_nothing_beside_them() {
        let list = vec![
            "https://scripts.example.com/rpa/".to_string(),
            "https://other.example.com/one.ps1".to_string(),
        ];
        let ok = |url: &str| allowed(&parse(url).unwrap(), &list);
        assert!(ok("https://scripts.example.com/rpa/nfe.py"));
        assert!(ok("https://scripts.example.com/rpa/sub/nfe.py"));
        assert!(ok(&format!(
            "https://scripts.example.com/rpa/nfe.py#sha256={}",
            "0".repeat(64)
        )));
        assert!(ok("https://other.example.com/one.ps1"));
        assert!(!ok("https://scripts.example.com/rpa-evil/nfe.py"));
        assert!(!ok("https://scripts.example.com/nfe.py"));
        assert!(!ok("https://other.example.com/two.ps1"));
        assert!(!ok("https://scripts.example.com.evil.example/rpa/nfe.py"));
        assert!(validate_entry("https://scripts.example.com/rpa/").is_ok());
        assert!(validate_entry("https://other.example.com/one.ps1").is_ok());
        assert!(validate_entry("alpine").is_err());
        assert!(validate_entry("https://scripts.example.com/rpa").is_err());
        assert!(validate_entry("https://h.example/a.py#sha256=00").is_err());
    }

    #[test]
    fn a_script_is_kept_in_a_folder_named_after_its_address() {
        let script = parse("http://127.0.0.1:8000/rpa/nfe.py").unwrap();
        let path = local_path(Path::new("scripts"), &script);
        assert_eq!(
            path,
            Path::new("scripts")
                .join("127.0.0.1_8000")
                .join("rpa")
                .join("nfe.py")
        );
        assert_eq!(
            meta_path(&path).file_name().unwrap(),
            "nfe.py.download.json"
        );
    }

    #[test]
    fn the_extension_picks_the_program() {
        let path = Path::new("s.py");
        let args = vec!["--day".to_string(), "1".to_string()];
        assert_eq!(
            command_for(path, "py", "C:\\venv\\python.exe", &args),
            (
                "C:\\venv\\python.exe".to_string(),
                vec!["s.py".to_string(), "--day".to_string(), "1".to_string()]
            )
        );
        let (program, argv) = command_for(Path::new("s.ps1"), "ps1", "python", &[]);
        assert_eq!(program, "powershell.exe");
        assert_eq!(argv.last().unwrap(), "s.ps1");
        assert!(argv.contains(&"Bypass".to_string()));
        let (program, argv) = command_for(Path::new("s.bat"), "bat", "python", &args);
        // By itself: the standard library adds cmd.exe and the quoting.
        assert_eq!((program.as_str(), argv), ("s.bat", args.clone()));
        let (program, argv) = command_for(Path::new("s.exe"), "exe", "python", &args);
        assert_eq!((program.as_str(), argv), ("s.exe", args));
    }

    #[test]
    fn a_script_never_sees_the_servers_own_variables() {
        let inherited = vec![
            ("PATH".into(), "C:\\Windows".into()),
            ("SHUTUP_AND_RUN_TOKEN".into(), "do-not-pass".into()),
            ("Shutup_And_Run_Reach".into(), "do-not-pass".into()),
            ("TEMP".into(), "C:\\Temp".into()),
        ];
        let env = job_env(
            inherited,
            &["GREETING=hi".to_string(), "PATH=D:\\bin".into()],
        );
        let names: Vec<String> = env
            .iter()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "PATH",
                "TEMP",
                "PYTHONUNBUFFERED",
                "PYTHONIOENCODING",
                "GREETING",
                "PATH"
            ]
        );
        // What the user of the machine set stays.
        let env = job_env(vec![("PythonIOEncoding".into(), "cp1252".into())], &[]);
        assert_eq!(env[0].1, "cp1252");
        assert_eq!(env.len(), 2);
        assert!(env.iter().all(|(_, value)| value != "do-not-pass"));
    }

    #[test]
    fn a_job_keeps_the_end_of_what_it_printed_and_a_crash_leaves_no_file() {
        let output = Output::default();
        assert_eq!(output.last_at(), None, "a script that prints nothing");
        output.fill(&vec![b'x'; 3 * KEEP_OUTPUT][..]);
        output.fill(&b"the end"[..]);
        assert_eq!(output.0.lock().unwrap().len(), KEEP_OUTPUT);
        assert!((crate::status::now_unix() - output.last_at().unwrap()).abs() < 5);
        assert_eq!(output.tail(7), b"the end");
        assert_eq!(output.tail(usize::MAX).len(), KEEP_OUTPUT);

        let dir = temp_dir("runs");
        let runs = dir.join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        std::fs::write(runs.join("abc.out"), "left").unwrap();
        std::fs::write(runs.join("note.txt"), "a person's").unwrap();
        forget_old_runs(&runs);
        assert!(!runs.join("abc.out").exists());
        assert!(runs.join("note.txt").exists());
        std::fs::remove_file(runs.join("note.txt")).unwrap();
        forget_old_runs(&runs);
        assert!(!runs.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `print` without a flush is in the log while the script runs, accents
    /// included, and a flood neither blocks it nor loses its end.
    #[tokio::test]
    async fn what_a_script_prints_is_read_while_it_runs() {
        if !has_python() {
            eprintln!("no python here: skipped");
            return;
        }
        let server = scripts().await;
        server.bodies.lock().unwrap().insert(
            "talks.py".into(),
            "import os, sys, time\nprint('ação €')\nwhile not os.path.exists('go'): time.sleep(0.05)\nfor _ in range(5000): print('x' * 1023)\nprint('the end')\n".into(),
        );
        let dir = temp_dir("talks");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let mut exits = runtime.take_exits().unwrap();
        let url = format!("{}talks.py", server.base);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        runtime.start("job-t", &spec(&url, &[], &[])).await.unwrap();
        let mut seen = String::new();
        for _ in 0..300 {
            seen = runtime.tail_logs("job-t", 10).await.unwrap();
            if !seen.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(seen, "ação €");
        std::fs::write(
            local_path(&dir.join("scripts"), &parse(&url).unwrap()).with_file_name("go"),
            "",
        )
        .unwrap();
        assert_eq!(ended(&mut exits).await.1, 0);
        assert_eq!(runtime.tail_logs("job-t", 1).await.unwrap(), "the end");
        assert_eq!(
            runtime.output("job-t", usize::MAX).await.unwrap().len(),
            KEEP_OUTPUT
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An argument of a batch file is text: what follows a `&` in it is
    /// never a command of its own.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_argument_of_a_batch_file_never_becomes_a_command() {
        let server = scripts().await;
        server.bodies.lock().unwrap().insert(
            "args.bat".into(),
            "@echo off\r\necho first %1\r\necho second %2\r\nexit /b 5\r\n".into(),
        );
        let dir = temp_dir("bat");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let mut exits = runtime.take_exits().unwrap();
        let url = format!("{}args.bat", server.base);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        let escaped = dir.join("escaped.txt");
        let hostile = format!("a&echo x>{}", escaped.display());
        runtime
            .start("job-bat", &spec(&url, &[], &[&hostile, "two words"]))
            .await
            .unwrap();
        assert_eq!(ended(&mut exits).await.1, 5);
        let logs = runtime.tail_logs("job-bat", 10).await.unwrap();
        assert!(logs.contains("second \"two words\""), "{logs}");
        assert!(!escaped.exists(), "{logs}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sar-native-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn python() -> String {
        if cfg!(windows) { "python" } else { "python3" }.to_string()
    }

    fn has_python() -> bool {
        std::process::Command::new(python())
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    }

    /// A server of scripts on loopback: `/rpa/NAME` answers the body set for
    /// it, with an ETag, and 304 to an `If-None-Match` that matches. It
    /// counts the requests and the conditional ones.
    struct Scripts {
        base: String,
        bodies: Arc<Mutex<HashMap<String, String>>>,
        hits: Arc<Mutex<(u32, u32)>>,
    }

    async fn scripts() -> Scripts {
        use axum::extract::{Path as UrlPath, State};
        use axum::http::{HeaderMap, StatusCode};
        type Shared = (Arc<Mutex<HashMap<String, String>>>, Arc<Mutex<(u32, u32)>>);
        async fn serve(
            State((bodies, hits)): State<Shared>,
            UrlPath(name): UrlPath<String>,
            headers: HeaderMap,
        ) -> axum::response::Response {
            use axum::response::IntoResponse;
            let body = bodies.lock().unwrap().get(&name).cloned();
            let Some(body) = body else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let etag = format!("\"{}\"", body.len());
            let mut hits = hits.lock().unwrap();
            hits.0 += 1;
            if let Some(asked) = headers.get("if-none-match") {
                hits.1 += 1;
                if asked.to_str().unwrap() == etag {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
            }
            ([("etag", etag)], body).into_response()
        }
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        let hits = Arc::new(Mutex::new((0, 0)));
        let app = axum::Router::new()
            .route("/rpa/{name}", axum::routing::get(serve))
            .with_state((bodies.clone(), hits.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!(
            "http://127.0.0.1:{}/rpa/",
            listener.local_addr().unwrap().port()
        );
        tokio::spawn(async move { axum::serve(listener, app).await });
        Scripts { base, bodies, hits }
    }

    fn spec(image: &str, env: &[&str], command: &[&str]) -> StartSpec {
        StartSpec {
            image: image.to_string(),
            env: env.iter().map(|s| s.to_string()).collect(),
            command: Some(command.iter().map(|s| s.to_string()).collect()),
            deadline_unix: 0,
            nano_cpus: None,
            memory_bytes: None,
            shm_bytes: None,
            binds: Vec::new(),
        }
    }

    async fn ended(
        exits: &mut tokio::sync::mpsc::UnboundedReceiver<(String, i64)>,
    ) -> (String, i64) {
        tokio::time::timeout(Duration::from_secs(60), exits.recv())
            .await
            .expect("the script ended in time")
            .expect("an exit")
    }

    /// 0.3.16: a script of the machine's own folder runs where it is, and is
    /// never fetched, cleaned or looked for outside the folder.
    #[tokio::test]
    async fn a_script_of_the_machines_folder_runs_where_it_is() {
        let dir = temp_dir("own");
        let folder = dir.join("robots");
        std::fs::create_dir_all(folder.join("day 1")).unwrap();
        std::fs::write(
            folder.join("day 1/say.py"),
            "import os, sys\nprint(os.path.basename(os.getcwd()), *sys.argv[1:])\nsys.exit(4)\n",
        )
        .unwrap();
        std::fs::write(dir.join("outside.py"), "print(1)").unwrap();
        let new = || ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let image = "local:day 1/say.py";
        assert!(!new().has_image(image).await, "no folder named");
        let runtime = new().with_local(Some(folder.clone()));
        let mut exits = runtime.take_exits().unwrap();
        assert!(runtime.has_image(image).await);
        assert!(!runtime.has_image("local:gone.py").await);
        assert!(!runtime.has_image("local:../outside.py").await);
        runtime.pull(image, &|_, _| {}).await.unwrap();
        runtime
            .start("job-own", &spec(image, &[], &["a", "b c"]))
            .await
            .unwrap();
        assert_eq!(ended(&mut exits).await.1, 4);
        let logs = runtime.tail_logs("job-own", 10).await.unwrap();
        assert!(logs.contains("day 1 a b c"), "{logs}");
        assert!(runtime.image_in_use(image).await.unwrap());
        assert!(runtime.remove_image(image).await.is_err());
        assert!(folder.join("day 1/say.py").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_script_is_fetched_once_asked_again_only_if_changed_and_run_with_its_env() {
        if !has_python() {
            eprintln!("no python here: skipped");
            return;
        }
        let server = scripts().await;
        server.bodies.lock().unwrap().insert(
            "hello.py".into(),
            "import os, sys\nprint(os.environ.get('GREETING'), *sys.argv[1:])\nprint('cwd', os.path.basename(os.getcwd()))\nsys.exit(3)\n".into(),
        );
        let dir = temp_dir("fetch");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let mut exits = runtime.take_exits().unwrap();
        let url = format!("{}hello.py", server.base);
        assert!(!runtime.has_image(&url).await);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        assert!(runtime.has_image(&url).await);
        // The copy here is current: the server is asked, and answers 304.
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        assert_eq!(*server.hits.lock().unwrap(), (2, 1));

        runtime
            .start("job-1", &spec(&url, &["GREETING=hi"], &["a", "b"]))
            .await
            .unwrap();
        assert_eq!(ended(&mut exits).await, ("job-1".to_string(), 3));
        assert_eq!(
            runtime.inspect("job-1").await.unwrap(),
            Inspected::Exited { exit_code: 3 }
        );
        let logs = runtime.tail_logs("job-1", 10).await.unwrap();
        assert!(logs.contains("hi a b"), "{logs}");
        // It runs in the folder it is kept in.
        assert!(logs.contains("cwd rpa"), "{logs}");
        assert_eq!(runtime.list_stopped().await.unwrap(), ["job-1"]);
        runtime.remove("job-1").await.unwrap();
        assert_eq!(runtime.inspect("job-1").await.unwrap(), Inspected::NotFound);

        // Changed on the server: fetched again.
        server
            .bodies
            .lock()
            .unwrap()
            .insert("hello.py".into(), "print('second')\n".into());
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        runtime.start("job-2", &spec(&url, &[], &[])).await.unwrap();
        assert_eq!(ended(&mut exits).await.1, 0);
        assert!(runtime
            .tail_logs("job-2", 10)
            .await
            .unwrap()
            .contains("second"));
        runtime.remove("job-2").await.unwrap();

        // Gone from the server: its 404 is an answer, not a network failure.
        server.bodies.lock().unwrap().clear();
        assert!(runtime.pull(&url, &|_, _| {}).await.is_err());
        runtime.remove_image(&url).await.unwrap();
        assert!(!runtime.has_image(&url).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 0.4.6: jobs that start together fetch the same new script together.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn jobs_that_fetch_one_script_together_each_get_it_whole() {
        let server = scripts().await;
        let body = format!("{}print('whole')\n", "# x\n".repeat(250_000));
        let dir = temp_dir("together");
        let runtime =
            Arc::new(ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap());
        for round in 0..10 {
            let name = format!("new{round}.py");
            server
                .bodies
                .lock()
                .unwrap()
                .insert(name.clone(), body.clone());
            let image = format!("{}{name}", server.base);
            let pulls: Vec<_> = (0..8)
                .map(|_| {
                    let (runtime, image) = (runtime.clone(), image.clone());
                    tokio::spawn(async move {
                        runtime.pull(&image, &|_, _| {}).await?;
                        Ok::<_, RuntimeError>(std::fs::read(runtime.script(&image)?.1))
                    })
                })
                .collect();
            for pull in pulls {
                let kept = pull.await.unwrap().unwrap().unwrap();
                assert!(kept == body.as_bytes(), "{} bytes kept", kept.len());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_pinned_script_runs_from_its_copy_and_a_wrong_one_is_never_kept() {
        let server = scripts().await;
        let body = "print('pinned')\n";
        server
            .bodies
            .lock()
            .unwrap()
            .insert("p.py".into(), body.into());
        let pin: String = Sha256::digest(body.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = temp_dir("pin");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let url = format!("{}p.py#sha256={pin}", server.base);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        // The copy matched its pin: the second asked nobody.
        assert_eq!(server.hits.lock().unwrap().0, 1);
        assert!(runtime.has_image(&url).await);

        let wrong = format!("{}p.py#sha256={}", server.base, "0".repeat(64));
        let err = runtime.pull(&wrong, &|_, _| {}).await.unwrap_err();
        assert!(err.to_string().contains("not the"), "{err}");
        assert!(!runtime.has_image(&wrong).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_killed_script_takes_what_it_started_with_it() {
        if !has_python() {
            eprintln!("no python here: skipped");
            return;
        }
        let server = scripts().await;
        // The script starts a child that would outlive it, writes the
        // child's pid, and waits.
        server.bodies.lock().unwrap().insert(
            "tree.py".into(),
            "import subprocess, sys, time\nchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)'])\nopen('child.pid', 'w').write(str(child.pid))\nprint('started', flush=True)\ntime.sleep(600)\n".into(),
        );
        let dir = temp_dir("tree");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let mut exits = runtime.take_exits().unwrap();
        let url = format!("{}tree.py", server.base);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        let mut job = spec(&url, &[], &[]);
        job.deadline_unix = 1;
        runtime.start("job-tree", &job).await.unwrap();
        let pid_file =
            local_path(&dir.join("scripts"), &parse(&url).unwrap()).with_file_name("child.pid");
        let mut pid = None;
        // 30 s: a Windows runner busy with the rest of the suite has taken
        // more than 10 to start Python twice.
        for _ in 0..300 {
            if let Some(read) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
            {
                pid = Some(read);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let pid = pid.expect("the child started");
        assert_eq!(runtime.running_ids().await.unwrap(), ["job-tree"]);
        // Past its deadline: the launcher's reaper would kill it now.
        assert_eq!(runtime.list_expired(2).await.unwrap(), ["job-tree"]);
        runtime.kill("job-tree").await.unwrap();
        assert_eq!(ended(&mut exits).await, ("job-tree".to_string(), KILLED));
        assert!(alive(pid).is_some(), "the check works here");
        let mut gone = false;
        for _ in 0..50 {
            if alive(pid) == Some(false) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "the child {pid} outlived the job");
        runtime.remove("job-tree").await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn what_a_script_left_running_ends_when_it_ends() {
        if !has_python() {
            eprintln!("no python here: skipped");
            return;
        }
        let server = scripts().await;
        server.bodies.lock().unwrap().insert(
            "leaves.py".into(),
            "import subprocess, sys\nchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(600)'])\nopen('left.pid', 'w').write(str(child.pid))\n".into(),
        );
        let dir = temp_dir("leaves");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let mut exits = runtime.take_exits().unwrap();
        let url = format!("{}leaves.py", server.base);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        runtime
            .start("job-leaves", &spec(&url, &[], &[]))
            .await
            .unwrap();
        assert_eq!(ended(&mut exits).await.1, 0);
        let pid: u32 = std::fs::read_to_string(
            local_path(&dir.join("scripts"), &parse(&url).unwrap()).with_file_name("left.pid"),
        )
        .unwrap()
        .trim()
        .parse()
        .unwrap();
        let mut gone = false;
        for _ in 0..50 {
            if alive(pid) == Some(false) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "the process {pid} the script left outlived it");
        runtime.remove("job-leaves").await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Job Object's memory limit holds: a script that grows past it is
    /// refused the memory (512 MiB asked, 128 MiB allowed), and the job is
    /// said to have reached it.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_script_over_its_memory_limit_is_refused_the_memory() {
        if !has_python() {
            eprintln!("no python here: skipped");
            return;
        }
        let server = scripts().await;
        server.bodies.lock().unwrap().insert(
            "big.py".into(),
            "blocks = []\nfor _ in range(64):\n    blocks.append(bytearray(8 * 1024 * 1024))\nprint('allocated', flush=True)\n".into(),
        );
        let dir = temp_dir("memory");
        let runtime = ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap();
        let mut exits = runtime.take_exits().unwrap();
        let url = format!("{}big.py", server.base);
        runtime.pull(&url, &|_, _| {}).await.unwrap();
        let mut job = spec(&url, &[], &[]);
        job.memory_bytes = Some(128 * 1024 * 1024);
        runtime.start("job-big", &job).await.unwrap();
        let (_, code) = ended(&mut exits).await;
        assert_ne!(code, 0);
        let logs = runtime.tail_logs("job-big", 20).await.unwrap();
        assert!(!logs.contains("allocated"), "{logs}");
        assert!(runtime.oom_killed("job-big").await.unwrap());
        let stats = runtime.stats("job-big").await.unwrap().unwrap();
        assert!(stats.cpu_ns.is_some());
        runtime.remove("job-big").await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole of a Windows server above the runtime: admission with the
    /// allowlist of addresses, the fetch (`pull_policy` always), the run,
    /// the exit through the watcher, the row and the log file.
    #[tokio::test]
    async fn a_server_of_scripts_runs_a_job_end_to_end() {
        use crate::launcher::{LaunchError, LaunchOutcome, LaunchRequest, Launcher};
        if !has_python() {
            eprintln!("no python here: skipped");
            return;
        }
        let server = scripts().await;
        server.bodies.lock().unwrap().insert(
            "job.py".into(),
            "import sys\nprint('ran', *sys.argv[1:])\nsys.exit(3)\n".into(),
        );
        let dir = temp_dir("launcher");
        let mut settings = crate::config::Settings::from_toml_and_env(
            &format!(
                "token = \"test-token-value-ok\"\nmax_slots = 2\nallowlist = [\"alpine\"]\nhistory_path = '{}'\nresource_profile = \"none\"\n",
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::new(),
        )
        .unwrap();
        settings.scripts = true;
        settings.allowlist = vec![server.base.clone()];
        let runtime =
            Arc::new(ProcessRuntime::new(dir.join("scripts"), dir.join("runs"), python()).unwrap());
        let launcher = Launcher::new(settings, runtime.clone()).unwrap();
        spawn_exit_watcher(runtime, launcher.clone());
        let request = |image: &str| LaunchRequest {
            image: image.into(),
            env: HashMap::new(),
            timeout_secs: Some(60),
            cpu: None,
            memory_bytes: None,
            shm_bytes: None,
            command: Some(vec!["--day".into(), "1".into()]),
            job_key: None,
            callback_url: None,
            concurrency_key: None,
            files: false,
        };
        assert!(matches!(
            launcher.launch(request("alpine")).await,
            Err(LaunchError::BadRequest(_))
        ));
        assert!(matches!(
            launcher
                .launch(request("https://elsewhere.example/rpa/job.py"))
                .await,
            Err(LaunchError::Forbidden)
        ));
        let url = format!("{}job.py", server.base);
        let id = match launcher.launch(request(&url)).await.unwrap() {
            LaunchOutcome::Created(job) => job.id,
            LaunchOutcome::Existing(_) => panic!("a new job"),
        };
        let mut row = None;
        for _ in 0..300 {
            let job = launcher.job(&id, true).await.unwrap().unwrap();
            if job.ended_at.is_some() {
                row = Some(job);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let row = row.expect("the job ended");
        assert_eq!(row.exit_code, Some(3));
        assert!(row.logs.unwrap_or_default().contains("ran --day 1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whether a process is still there. None where this cannot be told.
    fn alive(pid: u32) -> Option<bool> {
        #[cfg(unix)]
        {
            // SAFETY: signal 0 only asks whether the process exists. A
            // zombie of ours would still answer, but the child's parent
            // was the script, which is gone.
            Some(unsafe { libc::kill(pid as i32, 0) } == 0)
        }
        #[cfg(windows)]
        {
            let out = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH"])
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()))
        }
    }
}
