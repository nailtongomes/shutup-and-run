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
mod tests;
