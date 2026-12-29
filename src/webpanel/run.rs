//! Small Python scripts on whichever server has room (0.4.10, approved by
//! the owner): `/api/run` for a system, `run_*` on `/mcp` for an AI agent,
//! both with a key of its own kind (`Agent::run`) that does nothing else.
//!
//! Only a server the person labelled `scripts` takes one. The panel reads
//! those servers' `/health`, picks the one with most room and pushes one
//! job of the light image (`crate::quick`) to it; a refusal goes to the
//! next. There is no queue: without room the caller hears `429` with
//! `Retry-After` and asks again. Nothing of a run is kept here but which
//! `job_key` went where, for a day (`KEPT_FILE`, 0.4.12): the server's
//! history has the rest, and the job's own `job_key` there says whose it is.

use super::mcp::{plain, Agent};
use super::*;
use crate::quick::key_start;
use std::collections::{BTreeMap, HashSet};

/// The label that makes a server take small scripts.
pub(super) const LABEL: &str = "scripts";
/// What makes one take those an operations agent tries (0.4.11), and how
/// many of them one key starts in an hour.
pub(super) const SANDBOX: &str = "sandbox";
const SANDBOX_HOUR: u32 = 60;
pub(super) const PER_HOUR: u32 = 1_000;
pub(super) const PER_HOUR_MAX: u32 = 10_000;
/// Calls of one key in a minute: a batch sends from many threads.
pub(super) const PER_MINUTE: u32 = 600;
pub(super) const MAX_BODY: usize = 256 * 1024;

const TIMEOUT: u64 = 900;
const TIMEOUT_MAX: u64 = 3_600;
const MEMORY: u64 = 512 * 1024 * 1024;
const MEMORY_MIN: u64 = 64 * 1024 * 1024;
const MEMORY_MAX: u64 = 2 * 1024 * 1024 * 1024;
const CODE_MAX: usize = 16 * 1024;
/// A `job_key` answers for the same run this long.
const KEPT_SECS: i64 = 86_400;
/// Where each `job_key` went, one line for each thing learned: a restart of
/// the panel must not start a script a second time (0.4.12). Never the
/// script, its address or its env.
const KEPT_FILE: &str = "web-runs.jsonl";
/// Lines the file takes, at the least, before it is written anew without the
/// old ones.
const KEPT_LINES: usize = 20_000;
/// The longest `?wait=` holds an answer: under a proxy's usual minute.
const WAIT_MAX: u64 = 25;
/// One reading of the servers serves every request that long.
const ROOM_FRESH: Duration = Duration::from_secs(2);
const ROOM_WAIT: Duration = Duration::from_secs(5);
/// `Retry-After` when no server said.
const RETRY_SECS: u64 = 10;
/// `Retry-After` of a `job_key` that is being sent.
const SAME_SECS: u64 = 3;
/// What an agent reads of the output; `/api/run` gives all the server does.
const AGENT_OUTPUT: usize = 24 * 1024;

/// Where a `job_key` went.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    server: String,
    /// `None`: sent, and no answer came: it may be running.
    job: Option<String>,
    at: i64,
}

/// A line of [`KEPT_FILE`]; without the rest, the `job_key` is forgotten.
#[derive(Serialize, Deserialize)]
struct Line {
    key: String,
    #[serde(flatten)]
    kept: Option<Kept>,
}

/// Every `job_key` of the last day, here and in the file.
#[derive(Default)]
struct Memory {
    dir: PathBuf,
    all: HashMap<String, Kept>,
    /// Lines written since the file was last written anew.
    added: usize,
}

impl Memory {
    /// A line that does not read is skipped: the last one, when the machine
    /// went down.
    fn open(dir: &Path, now: i64) -> Memory {
        let text = std::fs::read(dir.join(KEPT_FILE)).unwrap_or_default();
        let mut memory = Memory {
            dir: dir.to_path_buf(),
            ..Default::default()
        };
        for line in String::from_utf8_lossy(&text).lines() {
            match serde_json::from_str::<Line>(line) {
                Ok(Line {
                    key,
                    kept: Some(kept),
                }) => memory.all.insert(key, kept),
                Ok(Line { key, kept: None }) => memory.all.remove(&key),
                Err(_) => None,
            };
        }
        if !text.is_empty() {
            memory.write_anew(now);
        }
        memory
    }

    fn get(&self, key: &str, now: i64) -> Option<Kept> {
        let kept = self.all.get(key)?;
        (kept.at + KEPT_SECS > now).then(|| kept.clone())
    }

    fn put(&mut self, key: &str, kept: Kept) {
        let now = kept.at;
        self.all.insert(key.to_string(), kept.clone());
        self.append(key, Some(kept));
        if self.added >= KEPT_LINES.max(self.all.len()) {
            self.write_anew(now);
        }
    }

    fn forget(&mut self, key: &str) {
        self.all.remove(key);
        self.append(key, None);
    }

    /// Before the request goes out. A disk that does not take it is no
    /// reason to refuse the run: it is remembered here until a restart.
    fn append(&mut self, key: &str, kept: Option<Kept>) {
        let key = key.to_string();
        let line = serde_json::to_string(&Line { key, kept }).expect("a line") + "\n";
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let wrote = options.open(self.dir.join(KEPT_FILE)).and_then(|mut file| {
            use std::io::Write;
            file.write_all(line.as_bytes())
        });
        match wrote {
            Ok(()) => self.added += 1,
            Err(e) => tracing::warn!("web panel: {KEPT_FILE}: {e}"),
        }
    }

    fn write_anew(&mut self, now: i64) {
        self.all.retain(|_, kept| kept.at + KEPT_SECS > now);
        let mut text = String::new();
        for (key, kept) in &self.all {
            let (key, kept) = (key.clone(), Some(kept.clone()));
            text += &serde_json::to_string(&Line { key, kept }).expect("a line");
            text.push('\n');
        }
        self.added = 0;
        if let Err(e) = write_private(&self.dir, KEPT_FILE, &text) {
            tracing::warn!("web panel: {e}");
        }
    }
}

#[derive(Default)]
struct Load {
    /// Sent and not answered yet.
    flying: u64,
    /// Accepted since the server was last read.
    landed: Vec<Instant>,
}

#[derive(Default)]
struct Room {
    /// When the reading began, and when it was whole: a server that does not
    /// answer takes [`ROOM_WAIT`] of it.
    at: Option<(Instant, Instant)>,
    health: Vec<Read>,
}

type Labelled = crate::monitor::Labelled;
/// A server and its `/health`, when it answered.
type Read = (Labelled, Option<Value>);

#[derive(Default)]
pub(super) struct Runs {
    room: tokio::sync::Mutex<Room>,
    load: Mutex<HashMap<String, Load>>,
    kept: Mutex<Memory>,
    /// The `job_key`s being sent now.
    sending: Mutex<HashSet<String>>,
    /// By key: when each run of the last hour was taken.
    hour: Mutex<HashMap<String, Vec<i64>>>,
}

impl Runs {
    pub(super) fn open(dir: &Path, now: i64) -> Runs {
        Runs {
            kept: Mutex::new(Memory::open(dir, now)),
            ..Default::default()
        }
    }
}

/// What a caller asks for: only the script is a must.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Ask {
    script_url: Option<String>,
    code: Option<String>,
    #[serde(default)]
    env: BTreeMap<String, Value>,
    r#where: Option<String>,
    timeout: Option<u64>,
    memory: Option<String>,
    job_key: Option<String>,
    callback_url: Option<String>,
}

/// What of a run's output is read: none, its last lines, or all its server
/// keeps.
#[derive(Clone, Copy, PartialEq)]
enum Logs {
    No,
    End,
    All,
}

/// Why nothing was started. `retry` says it is worth asking again.
#[derive(Debug)]
pub(super) struct Refused {
    pub(super) status: StatusCode,
    pub(super) code: &'static str,
    pub(super) error: String,
    pub(super) retry: Option<u64>,
    pub(super) servers: Vec<Value>,
    pub(super) job_key: Option<String>,
}

fn no(status: StatusCode, code: &'static str, error: impl Into<String>) -> Refused {
    Refused {
        status,
        code,
        error: error.into(),
        retry: None,
        servers: Vec::new(),
        job_key: None,
    }
}

fn bad(error: impl Into<String>) -> Refused {
    no(StatusCode::BAD_REQUEST, "BAD_REQUEST", error)
}

impl Refused {
    pub(super) fn body(&self) -> Value {
        let mut out = json!({"ok": false, "code": self.code, "error": self.error});
        if let Some(retry) = self.retry {
            out["retry_after"] = json!(retry);
        }
        if !self.servers.is_empty() {
            out["servers"] = json!(self.servers);
        }
        if let Some(key) = &self.job_key {
            out["job_key"] = json!(key);
        }
        out
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(self.body())).into_response();
        if let Some(retry) = self.retry {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(retry));
        }
        response
    }
}

/// An `Ask` that can be sent.
#[derive(Debug)]
struct Checked {
    env: serde_json::Map<String, Value>,
    wanted: Vec<String>,
    timeout: u64,
    memory: u64,
    memory_named: bool,
    job_key: Option<String>,
    callback_url: Option<String>,
}

fn checked(ask: Ask) -> Result<Checked, Refused> {
    let url = ask
        .script_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty());
    let code = ask.code.as_deref().filter(|c| !c.trim().is_empty());
    let (name, script) = match (url, code) {
        (Some(url), None) => {
            if !(url.starts_with("https://") || url.starts_with("http://"))
                || url.len() > 2_048
                || url.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(bad("script_url is the http(s) address of a Python script"));
            }
            (crate::quick::URL_ENV, url)
        }
        (None, Some(code)) => {
            if code.len() > CODE_MAX || code.contains('\0') {
                return Err(bad(format!(
                    "code is at most {CODE_MAX} bytes: put a longer script at an address and send script_url"
                )));
            }
            (crate::quick::CODE_ENV, code)
        }
        _ => return Err(bad("give script_url or code, one of them")),
    };
    if ask.env.len() > 100 {
        return Err(bad("env takes at most 100 variables"));
    }
    let mut env = serde_json::Map::new();
    for (key, value) in ask.env {
        let named = key.len() <= 256
            && key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let ours = [
            crate::quick::URL_ENV,
            crate::quick::CODE_ENV,
            crate::quick::MARK_ENV,
        ];
        if !named || ours.contains(&key.as_str()) {
            return Err(bad(format!(
                "env: {:?} is not a name a script can have",
                plain(&key, 60)
            )));
        }
        // An agent writes a number as a number: the script reads text.
        let text = match value {
            Value::String(text) => text,
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => return Err(bad(format!("env {key}: a text, a number or true/false"))),
        };
        if text.len() > 16 * 1024 || text.contains('\0') {
            return Err(bad(format!("env {key}: at most 16 KiB of text")));
        }
        env.insert(key, json!(text));
    }
    env.insert(name.into(), json!(script));
    let timeout = ask.timeout.unwrap_or(TIMEOUT);
    if !(1..=TIMEOUT_MAX).contains(&timeout) {
        return Err(bad(format!("timeout is 1 to {TIMEOUT_MAX} seconds")));
    }
    let memory = match &ask.memory {
        None => MEMORY,
        Some(text) => crate::bytesize::parse_qty(text)
            .ok()
            .and_then(|n| u64::try_from(n).ok())
            .filter(|n| (MEMORY_MIN..=MEMORY_MAX).contains(n))
            .ok_or_else(|| bad("memory is from 64m to 2g, such as 512m"))?,
    };
    if let Some(key) = &ask.job_key {
        let ok = (1..=120).contains(&key.len())
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'));
        if !ok {
            return Err(bad(
                "job_key is 1 to 120 letters, digits, '.', '_', ':' or '-'",
            ));
        }
    }
    if let Some(url) = &ask.callback_url {
        crate::callback::validate_callback_url(url).map_err(bad)?;
        // A server gives it since 0.4.11: here, so that any does.
        env.entry("CALLBACK_URL").or_insert_with(|| json!(url));
    }
    let wanted = ask
        .r#where
        .unwrap_or_default()
        .split(',')
        .map(|w| w.trim().to_lowercase())
        .filter(|w| !w.is_empty() && w != "any")
        .collect();
    Ok(Checked {
        env,
        wanted,
        timeout,
        memory,
        memory_named: ask.memory.is_some(),
        job_key: ask.job_key,
        callback_url: ask.callback_url,
    })
}

/// Whether a server is what `where` asks: its name, its system, its
/// processor or a label, and every one of them when several are given. One
/// that does not answer now may be of any system and processor.
fn suits(server: &Labelled, health: Option<&Value>, wanted: &[String]) -> bool {
    let is_system = |word: &str| match health {
        Some(health) => system(health) == word,
        None => matches!(word, "linux" | "windows"),
    };
    let is_arch = |word: &str| {
        let named = match word {
            "arm" | "arm64" | "aarch64" => "arm",
            "amd64" | "x86_64" | "x64" => "amd64",
            _ => return false,
        };
        health.is_none_or(|health| arch(health) == named)
    };
    wanted.iter().all(|word| {
        server.name.to_lowercase() == *word
            || server.display_name.to_lowercase() == *word
            || server.labels.iter().any(|l| l == word)
            || is_system(word)
            || is_arch(word)
    })
}

fn system(health: &Value) -> &str {
    match health["machine"]["os"].as_str() {
        Some("windows") => "windows",
        _ => "linux",
    }
}

fn arch(health: &Value) -> &str {
    match health["machine"]["arch"].as_str() {
        Some("aarch64") => "arm",
        Some("x86_64") => "amd64",
        _ => "",
    }
}

/// Why a server takes no small script at all, whatever its room.
fn cannot(health: &Value) -> Option<&'static str> {
    if health.get("quick_scripts").is_none() {
        Some("its shutup-and-run is older than 0.4.10, or it is not a server: update it")
    } else if health["quick_scripts"] != true {
        Some("quick_scripts is off there, or its Python does not answer")
    } else if health["mode"] == "managed" {
        Some("it is in managed mode")
    } else {
        None
    }
}

/// How many more small scripts it takes now. One slot is left for the
/// robots where there are two or more.
fn room(health: &Value, load: Option<&Load>, read_at: Instant, memory: u64) -> u64 {
    let m = &health["machine"];
    if health["draining"] == true || health["upgrading"] == true || !m["shortage"].is_null() {
        return 0;
    }
    let sent = load.map_or(0, |l| {
        l.flying + l.landed.iter().filter(|at| **at >= read_at).count() as u64
    });
    let left = u64::from(health["slots_total"].as_u64().unwrap_or(0) >= 2);
    let slots = health["slots_free"]
        .as_u64()
        .unwrap_or(0)
        .saturating_sub(sent + left);
    let fits = match (
        m["memory_for_jobs_bytes"].as_u64(),
        m["memory_reserved_bytes"].as_u64(),
    ) {
        (Some(all), Some(held)) => (all.saturating_sub(held) / memory.max(1)).saturating_sub(sent),
        _ => slots,
    };
    slots.min(fits)
}

/// The server's part of a run's id: from its name, so a new token or
/// address keeps it.
pub(super) fn server_mark(name: &str) -> String {
    sha256_hex(name)[..8].to_string()
}

/// Takes the flight back when the request ends, however it does.
struct Flight<'a> {
    runs: &'a Runs,
    server: String,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        if let Some(load) = self.runs.load.lock().expect("load").get_mut(&self.server) {
            load.flying = load.flying.saturating_sub(1);
        }
    }
}

/// One `job_key` on its way: until it ends, the same one waits outside.
struct Sending<'a> {
    runs: &'a Runs,
    key: String,
}

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        self.runs.sending.lock().expect("sending").remove(&self.key);
    }
}

/// The label a key's scripts need, and its runs an hour. The two never mix:
/// an agent that tries things reaches no server of the systems', and a
/// system's key no sandbox.
fn place(agent: &Agent) -> (&'static str, u32) {
    match agent.run {
        Some(run) => (LABEL, run.per_hour),
        None => (SANDBOX, SANDBOX_HOUR),
    }
}

fn labelled(rooms: Vec<Read>, label: &str) -> Vec<Read> {
    rooms
        .into_iter()
        .filter(|(server, _)| server.labels.iter().any(|l| l == label))
        .collect()
}

impl Web {
    /// The labelled servers and what each said of itself, at most
    /// [`ROOM_FRESH`] old: requests that come together share one reading.
    async fn rooms(&self) -> (Instant, Vec<Read>) {
        let mut room = self.runs.room.lock().await;
        if let Some((at, _)) = room.at.filter(|(_, whole)| whole.elapsed() < ROOM_FRESH) {
            return (at, room.health.clone());
        }
        let at = Instant::now();
        let servers = self.monitor.labelled(&[LABEL, SANDBOX]);
        room.health = futures_util::future::join_all(servers.into_iter().map(|server| async {
            let read = self.monitor.get_json(&server.name, "/health");
            let health = match tokio::time::timeout(ROOM_WAIT, read).await {
                Ok(Ok((200, health))) if health.is_object() => Some(health),
                _ => None,
            };
            (server, health)
        }))
        .await;
        room.at = Some((at, Instant::now()));
        for load in self.runs.load.lock().expect("load").values_mut() {
            load.landed.retain(|landed| *landed >= at);
        }
        (at, room.health.clone())
    }

    /// `run_servers` and `GET /api/run/servers`.
    pub(super) async fn run_servers(&self, agent: &Agent) -> Value {
        let (label, _) = place(agent);
        let (at, servers) = self.rooms().await;
        let servers = labelled(servers, label);
        let load = self.runs.load.lock().expect("load");
        let mut free = 0;
        let servers: Vec<Value> = servers
            .iter()
            .map(|(server, health)| {
                let mut out = json!({
                    "server": server.name,
                    "labels": server.labels,
                });
                if !server.display_name.is_empty() {
                    out["name"] = json!(server.display_name);
                }
                let Some(h) = health else {
                    out["free"] = json!(0);
                    out["why"] = json!("it does not answer now");
                    return out;
                };
                out["os"] = json!(system(h));
                if !arch(h).is_empty() {
                    out["arch"] = json!(arch(h));
                }
                if let Some(why) = cannot(h) {
                    out["free"] = json!(0);
                    out["why"] = json!(why);
                    return out;
                }
                let n = room(h, load.get(&server.name), at, MEMORY);
                free += n;
                out["free"] = json!(n);
                if h["draining"] == true {
                    out["why"] = json!("it is paused");
                }
                out
            })
            .collect();
        json!({
            "ok": true,
            "free": free,
            "servers": servers,
            "note": format!("free: how many small scripts of the usual memory start now. A server takes them while it has the label {label}."),
        })
    }

    /// Finds room and starts one run. `Ok`: the answer and its server.
    pub(super) async fn run_start(
        &self,
        agent: &Agent,
        ask: Ask,
        now: i64,
    ) -> Result<(StatusCode, Value, String), Refused> {
        let mut asked = checked(ask)?;
        let start = key_start(&agent.id);
        let named = asked.job_key.take();
        let key = match &named {
            Some(key) => format!("{start}{key}"),
            None => format!(
                "{start}{}",
                random_hex(8).map_err(|e| no(StatusCode::INTERNAL_SERVER_ERROR, "PANEL", e))?
            ),
        };
        let shown = key[start.len()..].to_string();
        // Two at once would each choose a server.
        if !self
            .runs
            .sending
            .lock()
            .expect("sending")
            .insert(key.clone())
        {
            return Err(Refused {
                retry: Some(SAME_SECS),
                job_key: Some(shown),
                ..no(
                    StatusCode::TOO_MANY_REQUESTS,
                    "SENDING",
                    "this job_key is being sent now: ask again for its answer",
                )
            });
        }
        let _sending = Sending {
            runs: &self.runs,
            key: key.clone(),
        };
        let before = self.runs.kept.lock().expect("kept").get(&key, now);
        if let Some(Kept {
            server,
            job: Some(job),
            ..
        }) = &before
        {
            let id = format!("{job}-{}", server_mark(server));
            let out = self.last_run(agent, id, server, shown).await;
            return Ok((StatusCode::OK, out, server.clone()));
        }
        self.within_hour(agent, now)?;

        let (label, _) = place(agent);
        let (read_at, servers) = self.rooms().await;
        let servers = labelled(servers, label);
        if servers.is_empty() {
            return Err(no(
                StatusCode::CONFLICT,
                "NO_SERVER",
                format!("no server has the label {label}: the person puts it on the monitor, in the server's form"),
            ));
        }
        let mut why = Vec::new();
        let mut able = Vec::new();
        let mut waits: Option<u64> = None;
        for (server, health) in servers {
            // One that may have started it is the only one asked again.
            if before.as_ref().is_some_and(|k| k.server != server.name) {
                continue;
            }
            let mut no = |text: &str| why.push(json!({"server": server.name, "why": text}));
            let Some(health) = health else {
                // Its system is not known now; its name and labels are.
                if suits(&server, None, &asked.wanted) {
                    waits.get_or_insert(RETRY_SECS);
                }
                no("it does not answer now");
                continue;
            };
            if !suits(&server, Some(&health), &asked.wanted) {
                no("it is not what `where` asks for");
            } else if let Some(text) = cannot(&health) {
                no(text);
            } else if asked.memory_named
                && health["machine"]["max_job_memory_bytes"]
                    .as_u64()
                    .is_some_and(|max| asked.memory > max)
            {
                no("a job there has less memory than was asked");
            } else {
                able.push((server, health));
            }
        }
        let mut tried: Vec<String> = Vec::new();
        loop {
            let picked = {
                let mut loads = self.runs.load.lock().expect("load");
                let best = able
                    .iter()
                    .filter(|(s, _)| !tried.contains(&s.name))
                    .map(|(s, h)| {
                        // One asked before may hold it already: room or not.
                        let n = room(h, loads.get(&s.name), read_at, asked.memory);
                        let n = n.max(u64::from(before.is_some()));
                        let memory = h["machine"]["memory_available_bytes"].as_u64();
                        (n, memory.unwrap_or(0), s, h)
                    })
                    .filter(|(n, ..)| *n > 0)
                    .max_by_key(|(n, memory, ..)| (*n, *memory));
                best.map(|(_, _, s, h)| {
                    loads.entry(s.name.clone()).or_default().flying += 1;
                    (
                        Flight {
                            runs: &self.runs,
                            server: s.name.clone(),
                        },
                        h["machine"]["max_job_memory_bytes"].as_u64(),
                    )
                })
            };
            let Some((flight, max)) = picked else { break };
            let server = flight.server.clone();
            tried.push(server.clone());
            let memory = asked.memory.min(max.unwrap_or(asked.memory));
            let mut env = asked.env.clone();
            // The name people see on the monitor, unless the script has one.
            env.entry("COMPUTERNAME")
                .or_insert_with(|| json!(agent.label()));
            // For what the script itself posts, and for the callback.
            env.entry("JOB_KEY").or_insert_with(|| json!(shown));
            env.insert(crate::quick::MARK_ENV.into(), json!(server_mark(&server)));
            let mut body = json!({
                "image": crate::quick::image(),
                "env": env,
                "timeout_secs": asked.timeout,
                "memory": memory.to_string(),
                "job_key": key,
            });
            if let Some(url) = &asked.callback_url {
                body["callback_url"] = json!(url);
            }
            self.keep(&key, &server, None, now);
            // Whether an earlier send may have started it there.
            let mut doubt = before.is_some();
            let mut answer = self.monitor.push_run(&server, &body).await;
            if matches!(answer, crate::monitor::RunSent::Unknown) {
                // The same job_key to the same server is the same job.
                doubt = true;
                answer = self.monitor.push_run(&server, &body).await;
            }
            let unconfirmed = |why: &str| {
                Refused {
                retry: Some(RETRY_SECS),
                job_key: Some(shown.clone()),
                servers: vec![json!({"server": server, "why": why})],
                ..no(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "UNCONFIRMED",
                    "it was sent and may have started: ask again with the same job_key, which never runs twice",
                )
            }
            };
            let (status, retry, body) = match answer {
                crate::monitor::RunSent::Answer(status, retry, body) => (status, retry, body),
                crate::monitor::RunSent::Never if doubt => {
                    return Err(unconfirmed("it does not answer now"))
                }
                crate::monitor::RunSent::Never => {
                    self.runs.kept.lock().expect("kept").forget(&key);
                    waits.get_or_insert(RETRY_SECS);
                    why.push(json!({"server": server, "why": "it does not answer now"}));
                    continue;
                }
                crate::monitor::RunSent::Unknown => {
                    return Err(unconfirmed("it did not answer in time"))
                }
            };
            if let (200 | 202, Some(job)) = (status, body["id"].as_str()) {
                self.keep(&key, &server, Some(job.to_string()), now);
                if status == 202 {
                    self.runs
                        .load
                        .lock()
                        .expect("load")
                        .entry(server.clone())
                        .or_default()
                        .landed
                        .push(Instant::now());
                    let mut hour = self.runs.hour.lock().expect("hour");
                    hour.entry(agent.id.clone()).or_default().push(now);
                }
                let id = format!("{job}-{}", server_mark(&server));
                if status == 200 {
                    let out = self.last_run(agent, id, &server, shown).await;
                    return Ok((StatusCode::OK, out, server));
                }
                let out = json!({"ok": true, "id": id, "server": server, "job_key": shown});
                return Ok((StatusCode::ACCEPTED, out, server));
            }
            // A full server looks for the job_key first; a paused one does
            // not, and may hold the job of an earlier send.
            if doubt && status != 429 {
                return Err(unconfirmed("it takes nothing now"));
            }
            // Refused: nothing started there.
            self.runs.kept.lock().expect("kept").forget(&key);
            let text = match status {
                429 | 503 => {
                    let after = retry.unwrap_or(RETRY_SECS);
                    waits = Some(waits.map_or(after, |w| w.min(after)));
                    "no room there now"
                }
                400 => "it refused the request: more time or memory than its limits, or a field it does not take",
                403 => "it does not take small scripts",
                401 => "it refused the panel's token",
                409 => "it takes no job from outside now",
                _ => "it could not take it",
            };
            why.push(json!({"server": server, "why": text}));
        }
        for (s, _) in &able {
            if !tried.contains(&s.name) {
                waits.get_or_insert(RETRY_SECS);
                why.push(json!({"server": s.name, "why": "no room there now"}));
            }
        }
        if before.is_some() && tried.is_empty() {
            // Gone, or silent, since it was sent there.
            return Err(Refused {
                retry: Some(RETRY_SECS),
                job_key: Some(shown),
                servers: why,
                ..no(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "UNCONFIRMED",
                    "this job_key was sent to a server that does not answer now and may have run it: ask again later, or use another job_key",
                )
            });
        }
        Err(match waits {
            Some(after) => Refused {
                retry: Some(after.clamp(3, 30)),
                servers: why,
                ..no(
                    StatusCode::TOO_MANY_REQUESTS,
                    "NO_ROOM",
                    "no room now: ask again after retry_after seconds",
                )
            },
            None => Refused {
                servers: why,
                ..no(
                    StatusCode::CONFLICT,
                    "NO_SERVER",
                    "no server takes this request: waiting does not change it",
                )
            },
        })
    }

    /// The answer to a `job_key` that ran before (0.4.11): how that run went
    /// and what it printed; without them when its server does not say now.
    async fn last_run(&self, agent: &Agent, id: String, server: &str, key: String) -> Value {
        let mut out = match self.run_status(agent, &id).await {
            Ok(status) => status,
            Err(_) => json!({"ok": true, "id": id, "server": server}),
        };
        out["job_key"] = json!(key);
        out["already"] = json!(true);
        out
    }

    fn keep(&self, key: &str, server: &str, job: Option<String>, now: i64) {
        self.runs.kept.lock().expect("kept").put(
            key,
            Kept {
                server: server.to_string(),
                job,
                at: now,
            },
        );
    }

    fn within_hour(&self, agent: &Agent, now: i64) -> Result<(), Refused> {
        let (_, most) = place(agent);
        let mut hour = self.runs.hour.lock().expect("hour");
        let mine = hour.entry(agent.id.clone()).or_default();
        mine.retain(|at| *at + 3_600 > now);
        // Those on their way, this one among them, may start too.
        let start = key_start(&agent.id);
        let sending = self.runs.sending.lock().expect("sending");
        let on_the_way = sending.iter().filter(|k| k.starts_with(&start)).count();
        if mine.len() + on_the_way <= most as usize {
            return Ok(());
        }
        let wait = match mine.first() {
            Some(at) if mine.len() >= most as usize => (at + 3_600 - now).max(1),
            _ => SAME_SECS as i64,
        };
        Err(Refused {
            retry: Some(wait as u64),
            ..no(
                StatusCode::TOO_MANY_REQUESTS,
                "HOURLY_LIMIT",
                format!("this key started {most} runs in the last hour, its limit"),
            )
        })
    }

    /// The server and the job of a run's id, when it is this key's.
    async fn run_of(
        &self,
        agent: &Agent,
        id: &str,
        logs: Logs,
    ) -> Result<(String, String, Value), Refused> {
        let unknown = || {
            no(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "no run of this key has that id",
            )
        };
        let (job, mark) = id.split_once('-').ok_or_else(unknown)?;
        if !job_id_ok(job) {
            return Err(unknown());
        }
        let server = self
            .monitor
            .server_names()
            .into_iter()
            .find(|name| server_mark(name) == mark)
            .ok_or_else(unknown)?;
        let query = match logs {
            Logs::No => "",
            Logs::End => "?logs=true",
            Logs::All => "?logs=all",
        };
        let path = format!("/v1/jobs/{job}{query}");
        match self.monitor.get_json(&server, &path).await {
            // One before 0.4.11 does not know `all`.
            Ok((200, body)) if logs == Logs::All && body["logs"].is_null() => {
                Box::pin(self.run_of(agent, id, Logs::End)).await
            }
            Ok((200, body)) => {
                let key = body["job_key"].as_str().unwrap_or("");
                if !key.starts_with(&key_start(&agent.id)) {
                    return Err(unknown());
                }
                Ok((server, job.to_string(), body))
            }
            Ok((404, _)) => Err(unknown()),
            _ => Err(Refused {
                retry: Some(RETRY_SECS),
                ..no(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "SERVER_SILENT",
                    "its server does not answer now",
                )
            }),
        }
    }

    /// Returns when the run ended, or after `secs` (0.4.12): a caller that
    /// waits asks once instead of every few seconds.
    async fn run_wait(&self, agent: &Agent, id: &str, secs: u64) -> Result<(), Refused> {
        let began = Instant::now();
        let most = Duration::from_secs(secs.min(WAIT_MAX));
        while began.elapsed() < most {
            let (.., job) = self.run_of(agent, id, Logs::No).await?;
            if !job["ended_at"].is_null() {
                break;
            }
            let gone = began.elapsed();
            let pause = Duration::from_secs(if gone.as_secs() < 5 { 1 } else { 2 });
            tokio::time::sleep(pause.min(most.saturating_sub(gone))).await;
        }
        Ok(())
    }

    pub(super) async fn run_status(&self, agent: &Agent, id: &str) -> Result<Value, Refused> {
        self.run_told(agent, id, Logs::End).await
    }

    async fn run_told(&self, agent: &Agent, id: &str, logs: Logs) -> Result<Value, Refused> {
        let (server, _, job) = self.run_of(agent, id, logs).await?;
        let ended = !job["ended_at"].is_null();
        let secs = match (job["started_at"].as_i64(), job["ended_at"].as_i64()) {
            (Some(from), Some(to)) => Some((to - from).max(0)),
            _ => None,
        };
        let worked = ended && job["exit_code"] == 0;
        let start = key_start(&agent.id);
        Ok(json!({
            "ok": true,
            "id": id,
            "server": server,
            "job_key": job["job_key"].as_str().and_then(|k| k.strip_prefix(&start)),
            "status": if !ended { "running" } else if worked { "done" } else { "failed" },
            "exit_code": job["exit_code"],
            // `timeout`, `launcher_kill` (cancelled), `start_failed`...
            "reason": if ended { job["reason"].clone() } else { Value::Null },
            "out_of_memory": job["oom_killed"] == true,
            "started_at": job["started_at"],
            "ended_at": job["ended_at"],
            "seconds": secs,
            "output": job["logs"].as_str().unwrap_or(""),
        }))
    }

    pub(super) async fn run_cancel(&self, agent: &Agent, id: &str) -> Result<Value, Refused> {
        let (server, job, body) = self.run_of(agent, id, Logs::No).await?;
        if !body["ended_at"].is_null() {
            return Ok(json!({"ok": true, "id": id, "server": server, "status": "ended"}));
        }
        let answer = self.monitor.cancel_job(&server, &job).await;
        if !answer.status().is_success() {
            return Err(Refused {
                retry: Some(RETRY_SECS),
                ..no(
                    StatusCode::BAD_GATEWAY,
                    "NOT_CANCELLED",
                    "its server did not cancel it: look at its status",
                )
            });
        }
        Ok(json!({"ok": true, "id": id, "server": server, "status": "cancelling"}))
    }
}

/// The end of the output, for an agent.
pub(super) fn short_output(mut status: Value) -> Value {
    let text = status["output"].as_str().unwrap_or("");
    if text.len() > AGENT_OUTPUT {
        let mut from = text.len() - AGENT_OUTPUT;
        while !text.is_char_boundary(from) {
            from += 1;
        }
        status["output"] = json!(text[from..]);
        status["output_cut"] = json!(true);
    }
    status
}

// ---------------------------------------------------------------------------
// The routes: the key alone, never a cookie

fn asker(web: &Web, ip: IpAddr, headers: &HeaderMap, now: i64) -> Result<Agent, Box<Response>> {
    if headers.contains_key(header::ORIGIN) && !own_origin(headers) {
        return Err(Box::new(refused(
            StatusCode::FORBIDDEN,
            "not from another site's page: call it from a server",
        )));
    }
    let agent = web.agent_from(ip, headers, now)?;
    if agent.run.is_none() {
        return Err(Box::new(
            no(
                StatusCode::FORBIDDEN,
                "NOT_A_RUN_KEY",
                "this key reads the monitor: running scripts takes a key made for it on the panel's /web page",
            )
            .into_response(),
        ));
    }
    Ok(agent)
}

pub(super) async fn start(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let now = crate::status::now_unix();
    let agent = match asker(&web, ip, &headers, now) {
        Ok(agent) => agent,
        Err(answer) => return *answer,
    };
    let ask = match serde_json::from_slice::<Ask>(&body) {
        Ok(ask) => ask,
        Err(e) => {
            return bad(format!("the body is JSON: {}", plain(&e.to_string(), 200))).into_response()
        }
    };
    match web.run_start(&agent, ask, now).await {
        Ok((status, answer, server)) => {
            web.note_agent(ip, &headers, &agent.id, &format!("run:{server}"), now);
            (status, Json(answer)).into_response()
        }
        Err(refusal) => refusal.into_response(),
    }
}

pub(super) async fn servers(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
) -> Response {
    match asker(&web, ip, &headers, crate::status::now_unix()) {
        Ok(agent) => Json(web.run_servers(&agent).await).into_response(),
        Err(answer) => *answer,
    }
}

/// How a run's status is asked (0.4.12).
#[derive(Deserialize)]
pub(super) struct StatusQuery {
    /// Seconds to wait for the end, at most [`WAIT_MAX`].
    wait: Option<u64>,
    output: Option<String>,
}

pub(super) async fn status(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    UrlPath(id): UrlPath<String>,
    Query(asked): Query<StatusQuery>,
    headers: HeaderMap,
) -> Response {
    let agent = match asker(&web, ip, &headers, crate::status::now_unix()) {
        Ok(agent) => agent,
        Err(answer) => return *answer,
    };
    let logs = match asked.output.as_deref() {
        None => Logs::End,
        Some("all") => Logs::All,
        Some(_) => return bad("output is `all`, or is not given").into_response(),
    };
    if let Err(refusal) = web.run_wait(&agent, &id, asked.wait.unwrap_or(0)).await {
        return refusal.into_response();
    }
    match web.run_told(&agent, &id, logs).await {
        Ok(answer) => Json(answer).into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

pub(super) async fn cancel(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Response {
    let now = crate::status::now_unix();
    let agent = match asker(&web, ip, &headers, now) {
        Ok(agent) => agent,
        Err(answer) => return *answer,
    };
    match web.run_cancel(&agent, &id).await {
        Ok(answer) => {
            let server = answer["server"].as_str().unwrap_or("").to_string();
            web.note_agent(
                ip,
                &headers,
                &agent.id,
                &format!("run_cancel:{server}"),
                now,
            );
            Json(answer).into_response()
        }
        Err(refusal) => refusal.into_response(),
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
