//! `shutup-and-run monitor`: a page on the owner's own PC that watches their
//! servers (`resource_profile = "server"`) through the API those servers
//! already have, `/health`, `/v1/jobs?state=running` and `/metrics`, with the
//! servers' tokens. It asks two things of a server, each after the person
//! confirms it on the page: cancel a job (`DELETE /v1/jobs/{id}`), and take
//! a burst (`POST /v1/jobs` N times, each job once, nothing kept or sent
//! again), whose request may be a managed container of this PC.
//!
//! It is a process of its own (`monitor serve`, or the logon task
//! `shutup-and-run-monitor` on Windows), apart from the worker and from
//! internet sharing, with its own page on 127.0.0.1:8789 behind
//! `status::local_only`. It talks to the servers it lists and to nothing
//! else: no proxy, no CDN, no other service. Its list is `monitor.json`
//! (mode 600, in the user's own folder), written only by the page; the page
//! never shows a token again once it is saved, and the snapshot (sealed
//! with the person's password when one is given) is the one place a token
//! leaves the file. What it reads is kept in memory only: the
//! last answers and 30 minutes of slots and memory.
//!
//! A server's certificate is self-signed, so it is pinned by its SHA-256
//! fingerprint, the one the install prints; nothing is sent when it does
//! not match. A `401` stops the polling of that server until the person
//! changes the token or asks again, so a wrong token never reaches the
//! server's ban (`auth_failures`); a `403` (this PC is banned) stops it too.

mod book;
mod command;
mod kept;
mod pages;
mod requests;
mod servers;
mod talk;
mod upkeep;

pub(crate) mod automation;
pub(crate) mod copies;
mod env_check;
mod moves;
mod permits;
mod push;
mod relays;
mod repeat_edit;
mod robot_files;
mod rollout;
mod screens;
mod snapshot;

pub(crate) use push::numbered;
use push::*;
use relays::*;
pub use relays::{RelayServer, MAX_RELAYS, RELAY_PROXY_DEFAULT};
pub use screens::*;
pub(crate) use snapshot::changes;
pub(crate) use snapshot::Extra;
use snapshot::*;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use book::*;
pub use command::*;
use kept::*;
pub(crate) use pages::*;
pub use requests::*;
pub(crate) use servers::*;
pub use talk::*;
use upkeep::*;

/// The page: http://127.0.0.1:8789/.
pub const PORT: u16 = 8789;
/// How often each server is read: three small GETs.
pub const POLL_SECS: u64 = 15;
const POLL_PARALLEL: usize = 4;
pub const STALE_SECS: i64 = 45;
/// A server's diagnostics of its host (`GET /v1/diagnostics`, 0.2.61) are
/// read this often: they sample the CPU for two seconds there.
pub const DIAGNOSTICS_SECS: i64 = 300;
/// How far back the charts go. In memory only.
const HISTORY_SECS: i64 = 30 * 60;
const MAX_SERVERS: usize = 32;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A server's answer is a few KiB; more is not one.
const MAX_ANSWER: usize = 2 * 1024 * 1024;
/// The most jobs one push from the page sends: a server's burst is ~200.
pub const MAX_BURST: u32 = 500;
/// Requests in flight at once during a burst.
const BURST_PARALLEL: usize = 8;
pub const TASK_NAME: &str = "shutup-and-run-monitor";
const FILE: &str = "monitor.json";
const LOG_FILE: &str = "monitor.log";
const SHORTCUT_FILE: &str = "shutup-and-run monitor.url";
const SOURCE_URL: &str = "https://github.com/nailtongomes/shutup-and-run";

/// The server does not answer: no connection, a timeout, a reset.
pub const UNREACHABLE: &str = "MONITOR_UNREACHABLE";
/// `401`: the token is wrong. Polling stops.
pub const TOKEN_REJECTED: &str = "MONITOR_TOKEN_REJECTED";
/// `403`: the server banned this PC's address. Polling stops.
pub const BANNED: &str = "MONITOR_BANNED";
/// The server presents a certificate whose fingerprint is not the pinned one.
pub const CERT_CHANGED: &str = "MONITOR_CERT_CHANGED";
/// Any other answer that is not a `2xx`, such as `503` docker is unavailable.
pub const SERVER_ERROR: &str = "MONITOR_SERVER_ERROR";
/// `monitor.json` cannot be read; nothing overwrites it.
pub const FILE_INVALID: &str = "MONITOR_FILE_INVALID";
/// `monitor on` started this version and another one, or nothing, answers
/// on its port.
pub const NOT_STARTED: &str = "MONITOR_NOT_STARTED";
/// The command line of a running monitor, as a PowerShell `-match` pattern:
/// `monitor serve ...`, `monitor --port ...`, or `monitor` alone.
pub const PROCESS: &str = r"\smonitor(\s+serve|\s+--|\s*$)";
/// A relay's port for PCs does not answer `GET /pcs`.
pub const RELAY_UNREACHABLE: &str = "MONITOR_RELAY_UNREACHABLE";
/// A relay answers `GET /pcs` with no list: a wrong token, or none set.
pub const RELAY_REFUSED: &str = "MONITOR_RELAY_REFUSED";

// ---------------------------------------------------------------------------
// The list of servers

#[derive(Clone, Copy, Debug, Serialize)]
struct Point {
    at: i64,
    slots_used: u64,
    slots_total: u64,
    memory_available: u64,
    memory_total: u64,
    min_free_memory: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
struct Seen {
    code: Option<&'static str>,
    detail: String,
    /// After a 401 or a 403: not read again until the person asks.
    stopped: bool,
    checked_at: Option<i64>,
    ok_at: Option<i64>,
    failing_since: Option<i64>,
    health: Option<Value>,
    jobs: Option<Value>,
    metrics: Option<Metrics>,
    ended: Option<Value>,
    ended_mark: Option<String>,
    ended_at: Option<i64>,
    ended_failed: bool,
    ended_attempt: Option<i64>,
    repeats_at: Option<i64>,
    repeats_failed: bool,
    diagnostics_at: Option<i64>,
    diagnostics_failed: bool,
    repeats: Option<Value>,
    diagnostics: Option<Value>,
    /// When the diagnostics were last asked for, answered or not.
    diagnosed_at: Option<i64>,
    history: VecDeque<Point>,
}

impl Seen {
    /// Returns the line for the log when the state changed.
    fn apply(&mut self, result: Result<Answer, Fail>, now: i64) -> Option<String> {
        let before = self.code;
        self.checked_at = Some(now);
        match result {
            Ok(answer) => {
                let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
                let machine = answer.health.get("machine").cloned().unwrap_or_default();
                self.history.push_back(Point {
                    at: now,
                    slots_used: n(&answer.health, "slots_used"),
                    slots_total: n(&answer.health, "slots_total"),
                    memory_available: n(&machine, "memory_available_bytes"),
                    memory_total: n(&machine, "memory_total_bytes"),
                    min_free_memory: n(&machine, "min_free_memory_bytes"),
                });
                while self
                    .history
                    .front()
                    .is_some_and(|p| p.at < now - HISTORY_SECS)
                {
                    self.history.pop_front();
                }
                self.code = None;
                self.detail.clear();
                self.ok_at = Some(now);
                self.failing_since = None;
                self.health = Some(answer.health);
                self.jobs = Some(answer.jobs);
                self.metrics = Some(answer.metrics);
                if let Some(ended) = answer.ended {
                    self.ended_attempt = Some(now);
                    self.ended_failed = true;
                    if let Some(list) = ended.filter(|e| e["jobs"].is_array()) {
                        self.ended_failed = false;
                        self.ended = Some(list);
                        self.ended_at = Some(now);
                    }
                    self.ended_mark = Some(answer.ended_mark);
                }
                let list = answer.repeats.filter(|v| v["repeats"].is_array());
                self.repeats_failed = self
                    .health
                    .as_ref()
                    .is_some_and(|h| h["repeats"].as_u64().unwrap_or_default() > 0)
                    && list.is_none();
                if !self.repeats_failed {
                    self.repeats = list;
                    self.repeats_at = Some(now);
                }
                if let Some(diagnostics) = answer.diagnostics {
                    self.diagnosed_at = Some(now);
                    self.diagnostics_failed = diagnostics.is_none();
                    if diagnostics.is_some() {
                        self.diagnostics = diagnostics;
                        self.diagnostics_at = Some(now);
                    }
                }
            }
            Err(Fail::Stop(code, detail)) => {
                self.fail(code, detail, now);
                self.stopped = true;
            }
            Err(Fail::Keep(code, detail)) => self.fail(code, detail, now),
        }
        (before != self.code).then(|| match self.code {
            None => "ok".to_string(),
            Some(code) => format!("{code}: {}", self.detail),
        })
    }

    fn fail(&mut self, code: &'static str, detail: String, now: i64) {
        self.code = Some(code);
        self.detail = detail;
        self.failing_since.get_or_insert(now);
    }
}

/// The last reading of one server, as `Monitor::last_reading` gives it.
pub(crate) struct Reading {
    pub checked_at: Option<i64>,
    pub ok_at: Option<i64>,
    pub answers: bool,
    /// `GET /v1/jobs?state=running` as the server answered it.
    pub jobs: Option<Value>,
    /// `/health`, and `GET /v1/repeats` when it counts some (0.2.68: for a
    /// client's link, `webpanel::scope`).
    pub health: Option<Value>,
    pub repeats: Option<Value>,
    /// The last list of repeats that was read, `repeats` or an older one:
    /// whose run a job is does not change (0.4.3).
    pub known_repeats: Option<Value>,
}

pub struct Monitor {
    dir: PathBuf,
    // Lock order: `book`, then `seen`.
    book: Mutex<Book>,
    seen: Mutex<HashMap<String, Seen>>,
    /// What reads each server, by name. Dropped when a reading fails.
    readers: Mutex<HashMap<String, Reader>>,
    /// The last `GET /pcs` of each relay, by name.
    relays_seen: Mutex<HashMap<String, RelaySeen>>,
    wake: tokio::sync::Notify,
    log: Option<crate::wsl::Logger>,
    /// The one job whose screen this PC has taken: its server's name and
    /// its id. Memory only.
    screen: Mutex<Option<(String, String)>>,
    /// Moved on each take and each close: the WebSocket joined for the job
    /// before ends.
    screen_turn: tokio::sync::watch::Sender<u64>,
    /// The port of the screen's own listener on 127.0.0.1 (`serve_screen`).
    screen_port: std::sync::OnceLock<u16>,
    /// Served as the web panel (`monitor web`, `src/webpanel.rs`): no
    /// tasks of this machine, which a browser elsewhere cannot reach, and a
    /// screen only on the panel's second name (`web_screen`).
    pub(crate) web: std::sync::atomic::AtomicBool,
    /// The web panel has a name for screens (`--screen-url`, 0.2.57).
    pub(crate) web_screen: std::sync::atomic::AtomicBool,
    /// The web panel has no address for its notices (1.0.0): the page says
    /// so until there is one.
    pub(crate) no_alerts: std::sync::atomic::AtomicBool,
    /// The web panel's part of a snapshot (1.8.0).
    pub(crate) extra: std::sync::OnceLock<std::sync::Weak<dyn Extra>>,
    /// The desktops of Windows servers open on the panel now (0.3.13).
    pub(crate) desktops: Mutex<Vec<OpenDesktop>>,
    /// The web panel's links of a server (0.2.58).
    pub(crate) links: std::sync::OnceLock<LinksOf>,
    /// Where this page itself listens: a server at that address would be
    /// the monitor reading itself.
    pub(crate) own: std::sync::OnceLock<SocketAddr>,
    /// What it notices in what it reads (`src/observe.rs`, 0.2.59).
    observe: Mutex<crate::observe::Observer>,
    /// The newest release, when it is after this one (0.3.15).
    latest: Mutex<Option<String>>,
    /// The updates asked for when each server empties (0.3.15).
    rollout: Mutex<Vec<rollout::Step>>,
    moves: Mutex<Vec<moves::Move>>,
    moves_wake: tokio::sync::Notify,
    /// The bursts this monitor sent, newest last (`SENT_FILE`).
    sent: Mutex<Vec<Sent>>,
    /// The repeats stopped from here (`copies::STOPPED_FILE`), newest last.
    stopped_repeats: Mutex<Vec<copies::Stopped>>,
    /// Scripts being asked for with `alone`, each by server and name.
    asking: Mutex<HashSet<(String, String)>>,
    probes: Mutex<HashMap<String, env_check::Pending>>,
    poll_gate: tokio::sync::Mutex<()>,
    /// The web panel's own findings, from its access log (0.2.59).
    pub(crate) panel_findings: std::sync::OnceLock<PanelFindings>,
    /// The web panel's watch links of one run (`{watch}`, 0.2.66): set
    /// only on a panel with a name for screens.
    pub(crate) watch_links: std::sync::OnceLock<Box<dyn WatchLinks>>,
}

pub(crate) type PanelFindings = Box<dyn Fn(i64) -> Vec<crate::observe::Finding> + Send + Sync>;

/// What a push asks of the web panel for `{watch}` (`crate::watch`).
pub(crate) trait WatchLinks: Send + Sync {
    /// A link for the job `job_key` about to be pushed to `server`: its id
    /// and its address.
    /// `origin` is the panel's own, as the browser that pushed named it.
    fn make(&self, origin: &str, server: &str, job_key: &str) -> Result<(String, String), String>;
    /// The links of pushes not taken are gone; the rest are written.
    fn settle(&self, unused: &[String]);
}

/// The placeholder of a push that becomes a watch link of that job.
pub const WATCH: &str = "{watch}";

impl Monitor {
    pub(crate) fn open(
        dir: &Path,
        log: Option<crate::wsl::Logger>,
    ) -> Result<Arc<Monitor>, String> {
        Ok(Arc::new(Monitor {
            dir: dir.to_path_buf(),
            book: Mutex::new(copies::open_book(dir)?),
            seen: Mutex::new(HashMap::new()),
            readers: Mutex::new(HashMap::new()),
            relays_seen: Mutex::new(HashMap::new()),
            wake: tokio::sync::Notify::new(),
            log,
            probes: Mutex::new(HashMap::new()),
            poll_gate: tokio::sync::Mutex::new(()),
            screen: Mutex::new(None),
            screen_turn: tokio::sync::watch::channel(0).0,
            screen_port: std::sync::OnceLock::new(),
            web: std::sync::atomic::AtomicBool::new(false),
            web_screen: std::sync::atomic::AtomicBool::new(false),
            no_alerts: std::sync::atomic::AtomicBool::new(false),
            extra: std::sync::OnceLock::new(),
            desktops: Mutex::new(Vec::new()),
            latest: Mutex::new(None),
            rollout: Mutex::new(rollout::read(dir)),
            moves: Mutex::new(moves::read(dir)),
            moves_wake: tokio::sync::Notify::new(),
            links: std::sync::OnceLock::new(),
            own: std::sync::OnceLock::new(),
            observe: Mutex::new(crate::observe::Observer::open(dir)),
            sent: Mutex::new(read_sent(dir)),
            stopped_repeats: Mutex::new(copies::read_stopped(dir)),
            asking: Mutex::new(HashSet::new()),
            panel_findings: std::sync::OnceLock::new(),
            watch_links: std::sync::OnceLock::new(),
        }))
    }

    /// Read non-stopped servers with bounded parallelism; publish each result immediately.
    pub async fn poll_all(&self) {
        let _cycle = self.poll_gate.lock().await;
        use futures_util::StreamExt;
        env_check::expire(self);
        let started = crate::status::now_unix();
        let (servers, plan): (Vec<Server>, Vec<(bool, Before)>) = {
            let book = self.book.lock().expect("book");
            let seen = self.seen.lock().expect("seen");
            book.servers
                .iter()
                .filter(|s| !seen.get(&s.name).is_some_and(|x| x.stopped))
                .map(|s| {
                    let kept = seen.get(&s.name);
                    let due = kept
                        .and_then(|x| x.diagnosed_at)
                        .is_none_or(|at| started - at >= DIAGNOSTICS_SECS);
                    let before = kept.map_or_else(Before::default, |x| Before {
                        ended_mark: x.ended_mark.clone(),
                        ended_at: if x.ended_failed {
                            x.ended_attempt
                        } else {
                            x.ended_at
                        },
                    });
                    (s.clone(), (due, before))
                })
                .unzip()
        };
        let relays: Vec<RelayServer> = self.book.lock().expect("book").relays.clone();
        let server_reads = futures_util::stream::iter(servers.into_iter().zip(plan))
            .map(|(server, (due, before))| async move {
                let result = match self.reader(&server) {
                    Ok(reader) => tokio::time::timeout(
                        Duration::from_secs(POLL_SECS),
                        read(reader, &server, due, before, started),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(Fail::Keep(
                            UNREACHABLE,
                            "server read exceeded its time budget".into(),
                        ))
                    }),
                    Err(e) => Err(Fail::Keep(UNREACHABLE, e)),
                };
                if result.is_err() {
                    self.forget_reader(&server.name);
                }
                self.apply_server(&server, result, crate::status::now_unix());
            })
            .buffer_unordered(POLL_PARALLEL)
            .collect::<Vec<_>>();
        let relay_reads = async {
            let mut pending = futures_util::stream::iter(relays)
                .map(read_relay_owned)
                .buffer_unordered(2);
            let mut results: Vec<(RelayServer, RelayAnswer)> = Vec::new();
            while let Some(result) = pending.next().await {
                results.push(result);
            }
            results
        };
        let (_, relay_results) = futures_util::future::join(server_reads, relay_reads).await;
        let now = crate::status::now_unix();
        // (relay, PC, when it was last seen connected) to keep in monitor.json.
        let mut sightings: Vec<(String, String, i64)> = Vec::new();
        let mut again: Vec<(RelayServer, String)> = Vec::new();
        {
            let book = self.book.lock().expect("book");
            let mut seen = self.relays_seen.lock().expect("relays");
            for (relay, result) in relay_results {
                if !book.relays.contains(&relay) {
                    continue;
                }
                let s = seen.entry(relay.name.clone()).or_default();
                s.checked_at = Some(now);
                match result {
                    Ok((pcs, suspects, certificate, servers)) => {
                        s.servers = servers;
                        // Suspended here and not on the relay: it restarted.
                        for pc in pcs.as_array().into_iter().flatten() {
                            if let Some(id) = pc["id"].as_str() {
                                if relay.suspended.contains(id) && pc["suspended"] == false {
                                    again.push((relay.clone(), id.to_string()));
                                }
                            }
                        }
                        s.suspects = suspects;
                        s.certificate = certificate;
                        let up = connected_ids(&pcs);
                        for id in up.difference(&s.up) {
                            sightings.push((relay.name.clone(), id.clone(), now));
                        }
                        // Connected at the last answer and not now: that
                        // answer is when it was last seen.
                        let before = s.ok_at.unwrap_or(now);
                        for id in s.up.difference(&up) {
                            sightings.push((relay.name.clone(), id.clone(), before));
                        }
                        s.up = up;
                        s.ok_at = Some(now);
                        s.code = None;
                        s.detail.clear();
                        s.pcs = pcs;
                    }
                    Err((code, detail)) => {
                        if s.code != Some(code) {
                            if let Some(log) = &self.log {
                                log.raw(&format!("monitor: relay {}: {code} {detail}", relay.name));
                            }
                        }
                        s.code = Some(code);
                        s.detail = detail;
                    }
                }
            }
        }
        for (relay, id) in again {
            let path = format!("/pcs/{id}/suspend");
            let done = ask_relay(&relay, reqwest::Method::POST, &path).await;
            if let Some(log) = &self.log {
                log.raw(&format!(
                    "monitor: relay {}: PC {id} suspended again{}",
                    relay.name,
                    done.err().map(|e| format!(": {e}")).unwrap_or_default()
                ));
            }
        }
        if !sightings.is_empty() {
            let kept = self.change(|book| {
                for (name, id, at) in &sightings {
                    if let Some(relay) = book.relays.iter_mut().find(|r| &r.name == name) {
                        relay.seen.insert(id.clone(), *at);
                    }
                }
                Ok(())
            });
            if let (Err(e), Some(log)) = (kept, &self.log) {
                log.raw(&format!("monitor: keeping the PCs seen: {e}"));
            }
        }
        self.observe_tick(crate::status::now_unix());
    }

    fn apply_server(&self, server: &Server, result: Result<Answer, Fail>, now: i64) {
        let book = self.book.lock().expect("book");
        if !book.servers.contains(server) {
            return;
        }
        let mut seen = self.seen.lock().expect("seen");
        let line = seen
            .entry(server.name.clone())
            .or_default()
            .apply(result, now);
        if let (Some(line), Some(log)) = (line, &self.log) {
            log.raw(&format!("monitor: {}: {line}", server.name));
        }
    }

    /// One pass of `src/observe.rs` over what was just read.
    fn observe_tick(&self, now: i64) {
        let state = self.state_core(crate::hints::Lang::En);
        let lines = self.observe.lock().expect("observe").tick(&state, now);
        if let Some(log) = &self.log {
            for line in lines {
                log.raw(&format!("monitor: {line}"));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn observe_now(&self, now: i64) {
        self.observe_tick(now);
    }

    /// The findings, the panel's own among them, and each one's next step.
    pub(crate) fn observation(&self, lang: crate::hints::Lang) -> Value {
        let mut view = self.observe.lock().expect("observe").view(lang);
        if let Some(panel) = self.panel_findings.get() {
            let now = crate::status::now_unix();
            if let Some(list) = view["findings"].as_array_mut() {
                for f in panel(now) {
                    let mut v = serde_json::to_value(&f).unwrap_or_default();
                    v["hint"] = json!(crate::hints::hint_in(f.code, lang));
                    v["ackable"] = json!(false);
                    list.push(v);
                }
            }
        }
        view
    }

    /// The findings and the hourly base, for the analysis link.
    pub(crate) fn observed(&self) -> (Vec<crate::observe::Finding>, BTreeMap<String, Value>) {
        let observe = self.observe.lock().expect("observe");
        (observe.findings().to_vec(), observe.base())
    }

    /// What the monitor does by itself, each part started again when it
    /// breaks, and the process ended when it cannot go on (`src/alive.rs`).
    pub(crate) fn start(self: &Arc<Self>, log: &crate::wsl::Logger) {
        let log = log.clone();
        crate::alive::guard(move |text| log.raw(&format!("monitor: {text}")));
        let monitor = self.clone();
        crate::alive::keep("readings", move || monitor.clone().run());
        let monitor = self.clone();
        crate::alive::keep("releases", move || monitor.clone().watch_releases());
        let monitor = self.clone();
        crate::alive::keep("copies", move || monitor.clone().keep_copies());
        let monitor = self.clone();
        crate::alive::keep("updates", move || monitor.clone().run_rollout());
        let monitor = self.clone();
        crate::alive::keep("moves", move || monitor.clone().run_moves());
    }

    pub async fn run(self: Arc<Self>) {
        loop {
            self.poll_all().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(POLL_SECS)) => {}
                _ = self.wake.notified() => {}
            }
        }
    }

    /// Asks github.com once a day which release is the newest (0.3.15), for
    /// a line on the page: nothing of this machine or its servers goes with
    /// it. `SHUTUP_AND_RUN_NO_RELEASE_CHECK=1` turns it off.
    pub async fn watch_releases(self: Arc<Self>) {
        if std::env::var_os("SHUTUP_AND_RUN_NO_RELEASE_CHECK").is_some_and(|v| v == "1") {
            return;
        }
        loop {
            let known = newest_release().await;
            let wait = match &known {
                Some(_) => 86_400,
                None => 3_600,
            };
            if let Some(location) = known {
                *self.latest.lock().expect("latest") = crate::upgrade::newer_release(&location);
            }
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    }

    fn state(&self, lang: crate::hints::Lang) -> Value {
        let mut state = self.state_core(lang);
        state["observe"] = self.observation(lang);
        state["recovered"] = self.recovered();
        state["snapshot"] = snapshot::reminder(self);
        state["operations"] = automation::summary(&state);
        for server in state["servers"].as_array_mut().into_iter().flatten() {
            if let Some(name) = server["name"].as_str() {
                server["binding"] = json!(self.server_identity(name));
            }
        }
        state
    }

    fn state_core(&self, lang: crate::hints::Lang) -> Value {
        let book = self.book.lock().expect("book");
        let seen = self.seen.lock().expect("seen");
        let servers: Vec<Value> = book
            .servers
            .iter()
            .map(|server| {
                let s = seen.get(&server.name).cloned().unwrap_or_default();
                json!({
                    "name": server.name,
                    "display_name": server.display_name,
                    "labels": server.labels,
                    "url": server.url,
                    "fingerprint": server.fingerprint,
                    "code": s.code,
                    "hint": s.code.map(|code| crate::hints::hint_in(code, lang)),
                    "detail": s.detail,
                    "stopped": s.stopped,
                    "checked_at": s.checked_at,
                    "ok_at": s.ok_at,
                    "stale": s.ok_at.is_none_or(|at| crate::status::now_unix() - at > STALE_SECS),
                    "failing_since": s.failing_since,
                    "health": s.health,
                    "desktop_hint": s.health.as_ref()
                        .and_then(|h| desktop_code(&h["desktop_state"]))
                        .map(|code| crate::hints::hint_in(code, lang)),
                    "jobs": s.jobs,
                    "metrics": s.metrics,
                    "ended": s.ended,
                    "ended_at": s.ended_at,
                    "ended_failed": s.ended_failed,
                    "ended_unsupported": s.health.as_ref().and_then(|h| h["version"].as_str()).and_then(version_of).is_some_and(|v| v < vec![0,2,38]),
                    "repeats_at": s.repeats_at,
                    "repeats_failed": s.repeats_failed,
                    "diagnostics_at": s.diagnostics_at,
                    "diagnostics_failed": s.diagnostics_failed,
                    "stopped_repeats": self.stopped_of(&server.name, s.repeats.as_ref()),
                    "repeats": s.repeats,
                    "diagnostics": s.diagnostics,
                    "history": s.history,
                })
            })
            .collect();
        let relays_seen = self.relays_seen.lock().expect("relays");
        let relays: Vec<Value> = book
            .relays
            .iter()
            .map(|relay| {
                let s = relays_seen.get(&relay.name).cloned().unwrap_or_default();
                json!({
                    "name": relay.name,
                    "address": relay.address,
                    "proxy": relay.proxy,
                    "tls": relay.tls,
                    "fingerprint": relay.fingerprint,
                    "has_join_token": !relay.join_token.is_empty(),
                    "certificate": s.certificate,
                    "invited": relay.pcs,
                    "seen": relay.seen,
                    "suspended": relay.suspended,
                    "suspects": s.suspects,
                    "code": s.code,
                    "hint": s.code.map(|code| crate::hints::hint_in(code, lang)),
                    "detail": s.detail,
                    "checked_at": s.checked_at,
                    "ok_at": s.ok_at,
                    "pcs": s.pcs,
                    "servers": s.servers,
                })
            })
            .collect();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "updates": self.rollout_view(),
            "moves": self.moves_view(),
            "latest": *self.latest.lock().expect("latest"),
            "now": crate::status::now_unix(),
            "poll_secs": POLL_SECS,
            "history_secs": HISTORY_SECS,
            "file": self.dir.join(FILE).display().to_string(),
            "source": SOURCE_URL,
            "servers": servers,
            "kv": book.kv.keys().collect::<Vec<_>>(),
            "templates": book.templates,
            "relays": relays,
            "screen": self.screen.lock().expect("screen").as_ref().map(|(name, id)| json!({"name": name, "id": id})),
            "web": self.is_web(),
            "web_screen": self.web_screen.load(std::sync::atomic::Ordering::Relaxed),
            "no_alerts": self.no_alerts.load(std::sync::atomic::Ordering::Relaxed),
            "desktops": *self.desktops.lock().expect("desktops"),
        })
    }

    /// What the page's state holds, for the web panel's analysis link
    /// (`crate::analysis`, which takes from it field by field).
    pub(crate) fn analysis_state(&self) -> Value {
        self.state_core(crate::hints::Lang::En)
    }

    /// The same with what the repeats ask for, for the panel's notices.
    pub(crate) fn alert_state(&self) -> Value {
        let mut state = self.analysis_state();
        state["operations"] = automation::summary(&state);
        state["observe"] = self.observation(crate::hints::Lang::En);
        state
    }

    pub(crate) fn is_web(&self) -> bool {
        self.web.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The names of the servers on the list.
    pub(crate) fn server_names(&self) -> Vec<String> {
        let book = self.book.lock().expect("book");
        book.servers.iter().map(|s| s.name.clone()).collect()
    }

    /// The servers with one of these labels (0.4.10).
    pub(crate) fn labelled(&self, labels: &[&str]) -> Vec<Labelled> {
        let book = self.book.lock().expect("book");
        book.servers
            .iter()
            .filter(|s| s.labels.iter().any(|l| labels.contains(&l.as_str())))
            .map(|s| Labelled {
                name: s.name.clone(),
                display_name: s.display_name.clone(),
                labels: s.labels.clone(),
            })
            .collect()
    }

    /// One small script to one server (`src/webpanel/run.rs`): once, as it
    /// is, with no stored value put in, and nothing of it kept.
    pub(crate) async fn push_run(&self, name: &str, body: &Value) -> RunSent {
        let Some(server) = self.server(name) else {
            return RunSent::Never;
        };
        if self.stopped(name).is_some() {
            return RunSent::Never;
        }
        let Ok(client) = client(&server.url, &server.fingerprint, Arc::new(Mutex::new(None)))
        else {
            return RunSent::Never;
        };
        let sent = client
            .post(format!("{}/v1/jobs", server.url))
            .bearer_auth(&server.token)
            .header("x-request-id", crate::request_id::current())
            .json(body)
            .send()
            .await;
        let answer = match sent {
            Ok(answer) => answer,
            Err(e) if e.is_connect() => return RunSent::Never,
            Err(_) => return RunSent::Unknown,
        };
        let status = answer.status().as_u16();
        let retry = answer
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        let body = answer.json::<Value>().await;
        // The relay in the middle, or a cut answer: not the server's word.
        if status >= 500 && status != 503 || (status < 300 && body.is_err()) {
            return RunSent::Unknown;
        }
        let body = body.unwrap_or(Value::Null);
        match status {
            401 => self.mark(name, TOKEN_REJECTED, "/v1/jobs".to_string()),
            403 if body.is_null() => self.mark(name, BANNED, "/v1/jobs".to_string()),
            _ => {}
        }
        if status == 202 {
            self.wake.notify_one();
        }
        RunSent::Answer(status, retry, body)
    }

    /// What the last reading of one server said, for a client's view:
    /// when it was read, whether it answered, and its running jobs.
    pub(crate) fn last_reading(&self, name: &str) -> Option<Reading> {
        self.server(name)?;
        let seen = self.seen.lock().expect("seen");
        let s = seen.get(name).cloned().unwrap_or_default();
        Some(Reading {
            checked_at: s.checked_at,
            ok_at: s.ok_at,
            answers: s.code.is_none() && s.ok_at.is_some(),
            jobs: s.jobs,
            health: s.health,
            repeats: if s.repeats_failed {
                None
            } else {
                s.repeats.clone()
            },
            known_repeats: s.repeats,
        })
    }

    /// What reads this server: the one kept, while its address and its pin
    /// are the same.
    fn reader(&self, server: &Server) -> Result<Asking, String> {
        let mut readers = self.readers.lock().expect("readers");
        if let Some(kept) = readers
            .get(&server.name)
            .filter(|r| r.url == server.url && r.fingerprint == server.fingerprint)
        {
            return Ok((kept.client.clone(), kept.seen.clone()));
        }
        let seen = Arc::new(Mutex::new(None));
        let client = client_builder(&server.url, &server.fingerprint, seen.clone())?
            .pool_idle_timeout(KEPT_IDLE)
            .pool_max_idle_per_host(2)
            .build()
            .map_err(|e| e.to_string())?;
        readers.insert(
            server.name.clone(),
            Reader {
                url: server.url.clone(),
                fingerprint: server.fingerprint.clone(),
                client: client.clone(),
                seen: seen.clone(),
            },
        );
        Ok((client, seen))
    }

    /// `send`: a GET by what reads this server, anything else on a
    /// connection of its own. The outer error is a client that could not
    /// be made.
    async fn send_to(
        &self,
        server: &Server,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Result<(u16, Option<u64>, Vec<u8>), Fail>, String> {
        let reads = method == reqwest::Method::GET;
        let (client, seen) = if reads {
            self.reader(server)?
        } else {
            let seen = Arc::new(Mutex::new(None));
            let client = client(&server.url, &server.fingerprint, seen.clone())?;
            (client, seen)
        };
        let answer = send(&client, server, method, path, body, &seen).await;
        if reads && answer.is_err() {
            self.forget_reader(&server.name);
        }
        Ok(answer)
    }

    /// The next reading starts from nothing: a new connection, a new
    /// handshake, and the certificate checked again.
    fn forget_reader(&self, name: &str) {
        self.readers.lock().expect("readers").remove(name);
    }

    /// One GET to a server, with its token, its pin and the same stop on a
    /// `401` or `403` as the page's calls: the status and the JSON body.
    pub(crate) async fn get_json(&self, name: &str, path: &str) -> Result<(u16, Value), String> {
        self.call_json(name, reqwest::Method::GET, path, None).await
    }

    /// The same for any method, with a body.
    pub(crate) async fn call_json(
        &self,
        name: &str,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(u16, Value), String> {
        let server = self
            .server(name)
            .ok_or_else(|| format!("no server named {name:?}"))?;
        if self.stopped(&server.name).is_some() {
            return Err("this server is not read until its token is fixed".to_string());
        }
        match self.send_to(&server, method, path, body.as_ref()).await? {
            Ok((status, _, body)) => {
                let code = match status {
                    401 => Some(TOKEN_REJECTED),
                    403 => Some(BANNED),
                    _ => None,
                };
                if let Some(code) = code {
                    self.mark(&server.name, code, path.to_string());
                }
                Ok((
                    status,
                    serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
                ))
            }
            Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
                Err(format!("{code}: {detail}"))
            }
        }
    }

    /// A micro app's code to its server, as it came (`crate::apps`).
    pub(crate) async fn send_code(
        &self,
        name: &str,
        pack: Vec<u8>,
    ) -> Result<(u16, Value), String> {
        let server = self
            .server(name)
            .ok_or_else(|| format!("no server named {name:?}"))?;
        if self.stopped(&server.name).is_some() {
            return Err("this server is not read until its token is fixed".to_string());
        }
        let client = client(&server.url, &server.fingerprint, Arc::new(Mutex::new(None)))?;
        let sent = client
            .post(format!("{}/v1/app-code", server.url))
            .bearer_auth(&server.token)
            .timeout(CODE_TIMEOUT)
            .body(pack)
            .send()
            .await
            .map_err(|e| format!("the code was not sent: {}", e.without_url()))?;
        let status = sent.status().as_u16();
        Ok((status, sent.json().await.unwrap_or(Value::Null)))
    }

    #[cfg(test)]
    pub(crate) fn book_url(&self, name: &str) -> String {
        self.server(name).expect("a server").url
    }

    #[cfg(test)]
    pub(crate) fn set_reading(&self, name: &str, jobs: Value) {
        let mut seen = self.seen.lock().expect("seen");
        let s = seen.entry(name.to_string()).or_default();
        let now = crate::status::now_unix();
        s.checked_at = Some(now);
        s.ok_at = Some(now);
        s.code = None;
        s.jobs = Some(jobs);
    }

    /// A test's `/health` and `/v1/repeats` of a server (0.2.68).
    #[cfg(test)]
    pub(crate) fn set_upcoming(&self, name: &str, health: Value, repeats: Value) {
        let mut seen = self.seen.lock().expect("seen");
        let s = seen.entry(name.to_string()).or_default();
        s.health = Some(health);
        s.repeats = Some(repeats);
    }

    /// A server that does not answer since `since`, for a test.
    #[cfg(test)]
    pub(crate) fn set_down(&self, name: &str, since: i64) {
        let mut seen = self.seen.lock().expect("seen");
        let s = seen.entry(name.to_string()).or_default();
        s.code = Some(UNREACHABLE);
        s.failing_since = Some(since);
    }

    /// A burst as if it had been pushed, for a test.
    #[cfg(test)]
    pub(crate) fn note_sent_for_test(
        &self,
        server: &str,
        ids: &[&str],
        count: u32,
        request: Value,
    ) {
        self.note_sent(Sent {
            required_env: RequiredEnv::new(),
            server: server.into(),
            at: 0,
            request,
            count,
            ids: ids.iter().map(|id| id.to_string()).collect(),
        });
    }

    /// A test's list of repeats that did not read, after one that did.
    #[cfg(test)]
    pub(crate) fn fail_repeats(&self, name: &str) {
        let mut seen = self.seen.lock().expect("seen");
        seen.entry(name.to_string()).or_default().repeats_failed = true;
    }

    fn server(&self, name: &str) -> Option<Server> {
        let book = self.book.lock().expect("book");
        book.servers.iter().find(|s| s.name == name).cloned()
    }

    /// The identity of the server of that name now (`Server::identity`).
    pub(crate) fn server_identity(&self, name: &str) -> Option<String> {
        self.server(name).map(|s| s.identity())
    }

    /// The client links of `name` that work now and would pause if its
    /// identity became `next` (`None`: the server is removed).
    fn pausing(&self, name: &str, now: Option<&str>, next: Option<&str>) -> Vec<String> {
        let (Some(links), Some(now)) = (self.links.get(), now) else {
            return Vec::new();
        };
        if next == Some(now) {
            return Vec::new();
        }
        links(name)
            .into_iter()
            .filter(|(_, bound)| bound == now)
            .map(|(label, _)| label)
            .collect()
    }

    /// Whether `url` is this page's own address.
    fn is_own(&self, url: &str) -> bool {
        let Some(own) = self.own.get() else {
            return false;
        };
        let rest = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .unwrap_or(url);
        let host_port = rest.split('/').next().unwrap_or("");
        let Some((host, port)) = host_port.rsplit_once(':') else {
            return false;
        };
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let local = matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | "::")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip == own.ip());
        local && port.parse::<u16>() == Ok(own.port())
    }

    /// Writes the list with `change` applied, or leaves both as they were.
    fn change<T>(&self, change: impl FnOnce(&mut Book) -> Result<T, String>) -> Result<T, String> {
        let mut book = self.book.lock().expect("book");
        let mut next = book.clone();
        let out = change(&mut next)?;
        if next.servers.len() > MAX_SERVERS {
            return Err(format!("at most {MAX_SERVERS} servers"));
        }
        if next.relays.len() > MAX_RELAYS {
            return Err(format!("at most {MAX_RELAYS} relays"));
        }
        if next.kv.len() > MAX_KV || next.templates.len() > MAX_TEMPLATES {
            return Err(format!(
                "at most {MAX_KV} values and {MAX_TEMPLATES} templates"
            ));
        }
        copies::before_change(&self.dir, &book, &next)?;
        write_book(&self.dir, &next)?;
        *book = next;
        Ok(out)
    }

    /// A server is read again from scratch when its address changes;
    /// otherwise it keeps its charts and only forgets its last error.
    fn forget(&self, name: &str, everything: bool) {
        let mut seen = self.seen.lock().expect("seen");
        if everything {
            seen.remove(name);
            self.forget_reader(name);
        } else if let Some(s) = seen.get_mut(name) {
            s.code = None;
            s.detail.clear();
            s.stopped = false;
            s.failing_since = None;
        }
        self.wake.notify_one();
    }

    /// A server whose polling stopped on its token gets nothing more, from
    /// any route, until the person changes the token or asks again.
    fn stopped(&self, name: &str) -> Option<Response> {
        let code = {
            let seen = self.seen.lock().expect("seen");
            seen.get(name).and_then(|s| s.stopped.then_some(s.code))?
        };
        let code = code.unwrap_or(TOKEN_REJECTED);
        Some(
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "code": code,
                    "hint": crate::hints::hint(code),
                    "error": "this server is not read until its token is fixed: nothing was sent",
                })),
            )
                .into_response(),
        )
    }

    fn mark(&self, name: &str, code: &'static str, detail: String) {
        let mut seen = self.seen.lock().expect("seen");
        let s = seen.entry(name.to_string()).or_default();
        s.fail(code, detail, crate::status::now_unix());
        s.stopped = true;
    }
}

// ---------------------------------------------------------------------------
// The page and its calls: loopback only, a POST only from its own origin

pub fn router(monitor: Arc<Monitor>) -> Router {
    routes()
        .layer(axum::middleware::from_fn(locked_down))
        .layer(axum::middleware::from_fn(crate::status::local_only))
        .with_state(monitor)
}

/// Every route of the page, without the gate in front: loopback here, the
/// administrator's session on the web panel (`src/webpanel.rs`).
pub(crate) fn routes() -> Router<Arc<Monitor>> {
    use axum::routing::{get, post};
    Router::new()
        .route("/", get(page))
        .route("/docs", get(docs))
        .route("/app.js", get(app_js))
        .route("/guides", get(guides_page))
        .route("/guides.js", get(guides_js))
        .route("/api/guides", get(guides_list))
        .route("/secrets", get(secrets_page))
        .route("/secrets.js", get(secrets_js))
        .route("/api/secrets", get(secrets_list))
        .route("/api/secrets/reveal", post(reveal_secret))
        .merge(assets())
        .merge(page_scripts())
        .route("/api/state", get(state))
        .route("/api/automations", get(automation::report))
        .route("/api/automations/validate", post(automation::validate))
        .route("/api/automations/manage", post(automation::manage))
        .route("/api/observe/ack", post(acknowledge))
        .route("/api/observe/ack-server", post(acknowledge_server))
        .route("/api/servers", post(save_server))
        .route("/api/servers/remove", post(remove_server))
        .route("/api/servers/retry", post(retry_server))
        .route("/api/fingerprint", post(read_fingerprint))
        .route("/api/cancel", post(cancel))
        .route("/api/repeats/stop", post(stop_repeat))
        .route("/api/repeats/stopped", post(copies::again))
        .route("/api/copies", get(copies::list))
        .route("/api/repeats/check", post(check_repeat))
        .route("/api/repeats/environment", post(repeat_edit::metadata))
        .route("/api/repeats/environment/save", post(repeat_edit::save))
        .route("/api/repeats/run", post(run_repeat))
        .route("/api/cron", post(cron_preview))
        .route("/api/reuse", post(reuse))
        .route("/api/push", post(push))
        .route("/api/env/check", post(env_check::start))
        .route("/api/env/result", post(env_check::result))
        .route("/api/local/tasks", post(local_tasks))
        .route("/api/local/task", post(local_task))
        .route("/api/kv", post(set_kv))
        .route("/api/kv/remove", post(remove_kv))
        .route("/api/templates", post(save_template))
        .route("/api/templates/remove", post(remove_template))
        .route("/api/images/pull", post(prepare_image))
        .route("/api/images/state", post(image_state))
        .route("/api/drain", post(set_drain))
        .route("/api/upgrade", post(upgrade_server))
        .route("/api/repeats/move", post(moves::start))
        .route("/api/repeats/move/act", post(moves::act))
        .route("/api/rollout", post(rollout::start))
        .route("/api/rollout/stop", post(rollout::stop))
        .route("/api/server-admin", post(server_admin))
        .route("/api/scripts", post(scripts))
        .route("/api/scripts/fetch", post(script_fetch))
        .route("/api/outputs", post(outputs))
        .route("/api/outputs/file", post(output_file))
        .route("/api/permissions", post(permits::read))
        .route("/api/permissions/set", post(permits::set))
        .route("/api/files", post(robot_files::summary))
        .route("/api/files/settings", post(robot_files::settings))
        .route("/api/files/set", post(robot_files::set))
        .route("/api/files/list", post(robot_files::list))
        .route("/api/files/file", post(robot_files::give))
        .route("/api/files/put", post(robot_files::put))
        .route("/api/files/delete", post(robot_files::delete))
        .route("/api/files/deleted", post(robot_files::deleted))
        .route("/api/files/zip", post(robot_files::zip))
        .route("/api/scripts/undo", post(script_undo))
        .route("/api/log", post(job_log))
        .route("/api/ended", post(ended_jobs))
        .route("/api/relays", post(save_relay))
        .route("/api/relays/remove", post(remove_relay))
        .route("/api/relays/invite", post(invite_pc))
        .route("/api/relays/server", post(new_server))
        .route("/api/relays/forget", post(forget_pc))
        .route("/api/relays/approve", post(approve_pc))
        .route("/api/relays/suspend", post(suspend_pc))
        .route("/api/relays/resume", post(resume_pc))
        .route("/api/relays/public", post(public_invite))
        .route("/api/relays/env", post(relay_env))
        .route("/api/screen", post(take_screen))
        .route("/api/screen/close", post(close_screen))
        .route("/api/export", post(export))
        .route(
            "/api/import",
            post(import).layer(DefaultBodyLimit::max(SNAPSHOT_MAX_BYTES)),
        )
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(axum::middleware::from_fn(crate::request_id::correlate))
}

#[cfg(test)]
pub(crate) mod tests;
