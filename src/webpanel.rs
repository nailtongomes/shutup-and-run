//! `shutup-and-run monitor web`: the owner's monitor served to a browser
//! anywhere, behind the owner's own reverse proxy (Caddy, cloudflared), as
//! the image `ghcr.io/nailtongomes/shutup-and-run-monitor` (0.2.56).
//!
//! Two kinds of visitor:
//!
//! - The administrator: one credential, made by `monitor web-credential`
//!   and printed once at that terminal; only its SHA-256 is kept
//!   (`web-admin.json`). It opens a session (a cookie, memory only, 12
//!   hours) on the whole monitor page, the same routes as on the PC
//!   (`monitor::routes`) less this machine's tasks. A new credential ends
//!   every session.
//! - A client: a link `/v/SECRET`, one per client, made on `/web`; only its
//!   SHA-256 is kept (`web-shares.json`), with what it allows (`Can`,
//!   0.2.57): the running jobs of one server, or its own by name on every
//!   server (`scope`, 0.4.3), and, as ticked, what they print, their
//!   screens to watch or to control, and their cancel; never a server's
//!   address, token, metrics, other jobs or anything of the monitor. Rotating the link, revoking it or
//!   taking a tick away holds at the next request.
//!
//! And an AI agent, with a key of its own made on `/web`: `/mcp` (`mcp`,
//! 0.3.10), read only unless the key's ticks let it act (`actions`, 0.4.3).
//!
//! A job's screen is served only on a second name (`--screen-url`), by a
//! listener of its own (`screen_router`), never on the panel's origin.
//!
//! Every visit is written to `web-access.jsonl` (time, address, browser,
//! who, what; never a credential or a link's secret) and kept 30 days.
//! Ten wrong credentials or links from one address in 15 minutes and that
//! address waits the rest of them.
//!
//! The address is the socket's, or the one a proxy on a trusted address
//! (loopback and private networks, `--trust`) put in `X-Forwarded-For`.
//! TLS is the proxy's: this listens on plain HTTP, never published to the
//! Internet by itself. Cookies are `Secure`, `HttpOnly`, `SameSite=Strict`;
//! a POST needs its own origin.

use crate::monitor::{self, Monitor, Shown};
use axum::extract::{ConnectInfo, Path as UrlPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod actions;
mod alerts;
mod app_tools;
mod apps;
mod code;
mod desktop;
mod downloads;
mod fault;
mod files;
mod kept_apps;
mod logs;
mod mcp;
mod novnc;
mod oauth;
mod ops;
mod prints;
mod run;
mod run_tools;
mod scope;
mod share_tools;
mod shared;
mod visits;

/// Where the image listens; the compose file publishes it on loopback only.
pub const LISTEN: &str = "127.0.0.1:8789";
/// Where the screens' name is served unless `--screen-listen` says.
pub const SCREEN_LISTEN: &str = "127.0.0.1:8790";
const ADMIN_FILE: &str = "web-admin.json";
const SHARES_FILE: &str = "web-shares.json";
const SESSIONS_FILE: &str = "web-sessions.json";
const ACCESS_FILE: &str = "web-access.jsonl";
const ADMIN_COOKIE: &str = "__Host-sar_admin";
const VIEW_COOKIE: &str = "__Host-sar_view";
/// An administrator's session, from the credential.
const SESSION_SECS: i64 = 12 * 3600;
/// How long the access log keeps a visit.
pub const ACCESS_DAYS: i64 = 30;
/// Wrong credentials or links from one address before it waits.
const MAX_FAILURES: u32 = 10;
const FAILURE_WINDOW_SECS: i64 = 15 * 60;
/// Addresses a list of tries keeps, here and in `beats`.
pub(crate) const MAX_COUNTED: usize = 10_000;
const MAX_SHARES: usize = 200;
const MAX_SESSIONS: usize = 64;
/// A job's output read for clients is kept this long, so ten clients
/// looking at one job ask its server once.
const LOG_CACHE: Duration = Duration::from_secs(5);
/// The screens' cookie, on the screens' own name.
const SCREEN_COOKIE: &str = "__Host-sar_screen";
/// A ticket from the panel's page to the screens' name is used once,
/// within this.
const TICKET_SECS: i64 = 60;
/// A screen opened lasts at most this, and always less than the link or
/// the session that opened it.
const SCREEN_SECS: i64 = 12 * 3600;
/// Screens and tickets held at once.
const MAX_SCREENS: usize = 256;
/// How often an open screen's right to stay open is asked again, besides
/// every change of links and sessions.
const SCREEN_CHECK: Duration = Duration::from_secs(5);
/// The most lines of the access log read back for the page.
const ACCESS_PAGE: usize = 1000;
/// How much of the end of the access log the page reads (0.2.58).
const ACCESS_TAIL_BYTES: u64 = 256 * 1024;
/// The access log keeps its newest half past this (0.2.58): 30 days, or
/// less when wrong tries from many addresses fill it.
pub const ACCESS_MAX_BYTES: u64 = 32 * 1024 * 1024;
/// The analysis link's key, and whether it is off (0.2.58).
const ANALYSIS_FILE: &str = "web-analysis.json";
/// One answer of the analysis link serves the next ones this long: the
/// servers are asked their ended jobs at most once a minute through it.
const ANALYSIS_CACHE: Duration = Duration::from_secs(60);
/// The beats link's secret, and whether it is off (0.2.65): off until the
/// administrator turns it on, since it names scripts and machines.
const BEATS_LINK_FILE: &str = "web-beats.json";

// ---------------------------------------------------------------------------
// Files

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdminFile {
    sha256: String,
    created: i64,
}

/// The daily analysis link (`crate::analysis`, 0.2.58): on unless the
/// administrator turned it off on `/web`. The key makes each day's secret
/// and the pseudonyms; a new key ends both.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalysisFile {
    key: String,
    #[serde(default)]
    off: bool,
    #[serde(default)]
    since: i64,
}

impl AnalysisFile {
    fn new(now: i64) -> Result<Self, String> {
        Ok(AnalysisFile {
            key: random_hex(32)?,
            off: false,
            since: now,
        })
    }
}

/// The analysis link's file, made with a new key when it is missing or
/// unreadable: a new key only means a new link and new pseudonyms.
fn read_analysis(dir: &Path, now: i64) -> Result<AnalysisFile, String> {
    let path = dir.join(ANALYSIS_FILE);
    if let Ok(text) = std::fs::read_to_string(&path) {
        match serde_json::from_str::<AnalysisFile>(&text) {
            Ok(file) if file.key.len() == 64 => return Ok(file),
            _ => tracing::warn!("web panel: {} unreadable: a new key", path.display()),
        }
    }
    let file = AnalysisFile::new(now)?;
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())? + "\n";
    write_private(dir, ANALYSIS_FILE, &text)?;
    Ok(file)
}

/// The beats link (`/b/SECRET`, 0.2.65): every script's signs by name, for
/// the owner's n8n or AI. Kept as is, like the analysis key, so `/beats`
/// can show it to the administrator.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BeatsLink {
    #[serde(default)]
    secret: String,
    #[serde(default = "yes")]
    off: bool,
    #[serde(default)]
    since: i64,
}

fn yes() -> bool {
    true
}

/// The beats link's file: off with no secret when it is missing or does
/// not read.
fn read_beats_link(dir: &Path) -> BeatsLink {
    let off = BeatsLink {
        secret: String::new(),
        off: true,
        since: 0,
    };
    let Ok(text) = std::fs::read_to_string(dir.join(BEATS_LINK_FILE)) else {
        return off;
    };
    match serde_json::from_str::<BeatsLink>(&text) {
        Ok(link) if link.secret.is_empty() || link.secret.len() == 64 => link,
        _ => {
            tracing::warn!("web panel: {BEATS_LINK_FILE} unreadable: the beats link is off");
            off
        }
    }
}

/// One client's link: the server it shows, or the names (0.4.3), and the
/// SHA-256 of its secret.
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Share {
    pub id: String,
    /// Empty: a link by name (0.4.3, `scope`), on every server.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
    /// Of a link by name: how its client's `job_key`s start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prefixes: Vec<String>,
    /// And its repeats' `metadata.client`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    client: String,
    #[serde(default)]
    pub label: String,
    sha256: String,
    pub created: i64,
    #[serde(default)]
    pub rotated: Option<i64>,
    /// Unix seconds; `None` until it is revoked or rotated.
    #[serde(default)]
    pub expires: Option<i64>,
    /// What it allows besides the list of running jobs (0.2.57; a link of
    /// 0.2.56 shows the logs only).
    #[serde(default)]
    pub can: Can,
    /// The identity of the server it was made or confirmed for
    /// (`Server::identity`, 0.2.58). Another machine or another token
    /// under the same name pauses it until the administrator confirms.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    bound: String,
}

/// What a client's link allows, besides its server's running jobs. Kept
/// on the panel, never in the link: the link names its record, and a
/// change here holds from the client's next request.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields, default)]
pub struct Can {
    /// What a running job prints.
    pub logs: bool,
    /// Watch a running job's screen: pictures only, the proxy drops the
    /// mouse and the keyboard (`crate::viewonly`).
    pub screen: bool,
    /// The screen with the mouse and the keyboard; implies `screen`.
    pub control: bool,
    /// Cancel a running job (`DELETE /v1/jobs/{id}`).
    pub cancel: bool,
    /// What comes next (0.2.68): the server's repeats, when each starts
    /// again, its slots in use and a pause. On unless the owner turns it
    /// off; a link of before has it on.
    pub upcoming: bool,
    /// Start a waiting repeat early (0.3.0, `POST /v1/repeats/{id}/run`):
    /// the one write of a link besides its cancel. Off unless the owner
    /// ticks it; implies `upcoming`, where its button is.
    pub advance: bool,
    /// Run a request saved for them again (0.4.3, `actions`): their AI
    /// agent's only, the page has no button. Off unless the owner ticks it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub rerun: bool,
}

impl Default for Can {
    fn default() -> Self {
        Can {
            logs: true,
            screen: false,
            control: false,
            cancel: false,
            upcoming: true,
            advance: false,
            rerun: false,
        }
    }
}

impl Can {
    fn normal(mut self) -> Self {
        self.screen |= self.control;
        self.upcoming |= self.advance;
        self
    }
}

pub(crate) fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn same_hash(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// `bytes` random bytes from the system, as lowercase hex.
fn random_hex(bytes: usize) -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut buf = vec![0u8; bytes];
    ring::rand::SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| "no random source".to_string())?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Writes `text` to `name` in `dir` through a temporary file, mode 600.
fn write_private(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(name);
    let tmp = dir.join(format!("{name}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        let mut file = options.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, &path)
    };
    write().map_err(|e| format!("{}: {e}", path.display()))
}

fn read_admin(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(ADMIN_FILE)).ok()?;
    let file: AdminFile = serde_json::from_str(&text).ok()?;
    (file.sha256.len() == 64).then_some(file.sha256)
}

/// A new administrator's credential: written as its hash, given back once.
pub fn new_credential(dir: &Path) -> Result<String, String> {
    let credential = format!("sarw_{}", random_hex(32)?);
    let file = AdminFile {
        sha256: sha256_hex(&credential),
        created: crate::status::now_unix(),
    };
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())? + "\n";
    write_private(dir, ADMIN_FILE, &text)?;
    Ok(credential)
}

/// The last `bytes` of a file, from the start of a whole line.
fn read_tail(path: &Path, bytes: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(bytes);
    let mut buf = Vec::new();
    if file.seek(SeekFrom::Start(from)).is_err() || file.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf);
    if from == 0 {
        return text.into_owned();
    }
    text.find('\n')
        .map_or(String::new(), |i| text[i + 1..].to_string())
}

fn read_shares(dir: &Path) -> Result<Vec<Share>, String> {
    let path = dir.join(SHARES_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// The panel

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    /// The credential's hash when it opened: a new credential ends it.
    credential: String,
    until: i64,
}

/// The sessions still open when the panel stopped (0.4.8): an update does
/// not ask for the credential again. By the SHA-256 of each cookie, so the
/// file opens nothing; one that does not read is no session.
fn read_sessions(dir: &Path, now: i64) -> HashMap<String, Session> {
    let kept = std::fs::read(dir.join(SESSIONS_FILE)).ok();
    let kept = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let mut sessions: HashMap<String, Session> = kept.unwrap_or_default();
    sessions.retain(|_, s| s.until > now);
    sessions
}

/// The panel's second name, for screens only (`--screen-url`): noVNC's page
/// comes from the job's container and must never share the panel's origin.
pub struct ScreenName {
    /// `https://screen.example.com`, as the browser's `Origin` says it.
    origin: String,
    /// `screen.example.com`, as its `Host` says it.
    host: String,
}

/// `https://NAME[:PORT]`, nothing after it; empty is no screen.
pub fn parse_screen_url(text: &str) -> Result<Option<ScreenName>, String> {
    let text = text.trim().trim_end_matches('/');
    if text.is_empty() {
        return Ok(None);
    }
    let host = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .unwrap_or("");
    let ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if !ok {
        return Err(format!(
            "--screen-url: {text:?} is not https://NAME, such as https://screen.example.com"
        ));
    }
    Ok(Some(ScreenName {
        origin: text.to_ascii_lowercase(),
        host: host.to_ascii_lowercase(),
    }))
}

/// Who opened a screen, and so whose right it lasts on.
#[derive(Clone)]
enum Who {
    /// The SHA-256 of the administrator's session cookie.
    Admin(String),
    /// A link's id.
    Link(String),
    /// A watch link's id (`crate::watch`, 0.2.66): to watch, never control.
    Watch(String),
}

#[derive(Clone)]
struct Grant {
    who: Who,
    server: String,
    shown: Shown,
    /// Which server the desktop is of (`Monitor::server_identity`): another
    /// one put under the same name closes it. Empty for a job's screen.
    identity: String,
    control: bool,
}

impl Grant {
    fn label(&self) -> String {
        match &self.who {
            Who::Admin(_) => "admin".to_string(),
            Who::Link(id) => format!("link:{id}"),
            Who::Watch(id) => format!("watch:{id}"),
        }
    }

    /// The screen's name in the log: a job's id, or `desktop`.
    fn what(&self) -> &str {
        match &self.shown {
            Shown::Job(id) => id,
            Shown::Desktop => "desktop",
        }
    }
}

struct ScreenSession {
    grant: Grant,
    /// The SHA-256 of the screens' cookie of the browser that opened it.
    browser: String,
    until: i64,
}

struct Screens {
    name: ScreenName,
    /// By the SHA-256 of the ticket.
    tickets: Mutex<HashMap<String, (Grant, i64)>>,
    /// By the screen's id, the second part of its path.
    sessions: Mutex<HashMap<String, ScreenSession>>,
    /// Moved on every change of links and sessions: each open screen asks
    /// again whether it may stay.
    turn: tokio::sync::watch::Sender<u64>,
}

pub struct Web {
    monitor: Arc<Monitor>,
    dir: PathBuf,
    trusted: Vec<(IpAddr, u8)>,
    screens: Option<Screens>,
    /// By the SHA-256 of the cookie.
    sessions: Mutex<HashMap<String, Session>>,
    alerts: alerts::Alerts,
    /// The micro apps' address and logins (1.5.0).
    apps: apps::Apps,
    code: code::Code,
    /// By address: wrong tries in the window, its start, and the tries
    /// answered `429` in it.
    failures: Mutex<HashMap<IpAddr, (u32, i64, u64)>>,
    shares: Mutex<Vec<Share>>,
    access: Mutex<()>,
    logs: Mutex<HashMap<(String, String), (Instant, Value)>>,
    analysis: Mutex<AnalysisFile>,
    /// The last answer of the analysis link: for which key, day and number
    /// of ended jobs, when, and its body.
    analysis_cache: [Mutex<Option<(String, Instant, String)>>; 2],
    started: i64,
    /// By link: when its client last opened the view, and whether from a
    /// phone (0.2.62). In memory only: since the panel started.
    seen: Mutex<HashMap<String, (i64, bool)>>,
    /// The screen of each desktop of `Monitor::desktops`, by its number.
    desktop_screens: Mutex<HashMap<u64, String>>,
    /// Signs of life (`crate::beats`, 0.2.65).
    beats: Mutex<crate::beats::Beats>,
    beats_link: Mutex<BeatsLink>,
    /// Watch links of one run (`crate::watch`, 0.2.66).
    watches: Mutex<crate::watch::Watches>,
    /// By watch link (0.2.67), in memory only: its last screen opened,
    /// when and whether from a phone, and its screens open now (their
    /// WebSockets).
    watch_seen: Mutex<HashMap<String, (i64, bool)>>,
    watching: Mutex<HashMap<String, usize>>,
    /// AI agents (`mcp`, 0.3.10): their keys, and what `/mcp` counts.
    mcp: mcp::Mcp,
    /// What agents did lately (`actions`, 0.4.3).
    done: actions::Done,
    /// Small scripts on whichever server has room (`run`, 0.4.10).
    runs: run::Runs,
    prints: prints::Prints,
    files: files::Files,
    /// Files sent to a client (`downloads`, 1.2.0).
    downloads: downloads::Downloads,
    /// Files to share, and those someone sent (`shared`, 1.9.0).
    shared: shared::Shared,
    log_links: logs::Logs,
    ops: ops::Ops,
    /// Apps that signed in to `/mcp` (`oauth`, 0.4.3).
    oauth: oauth::Oauth,
}

/// Who a request is, once the gate let it through.
#[derive(Clone)]
enum Visitor {
    /// The SHA-256 of the session's cookie.
    Admin(String),
    Client(Share),
}

impl Web {
    pub fn open(
        monitor: Arc<Monitor>,
        dir: &Path,
        trusted: Vec<(IpAddr, u8)>,
        screen: Option<ScreenName>,
    ) -> Result<Arc<Web>, String> {
        monitor
            .web
            .store(true, std::sync::atomic::Ordering::Relaxed);
        monitor
            .web_screen
            .store(screen.is_some(), std::sync::atomic::Ordering::Relaxed);
        // Damaged, it opens with no link: none is let in by mistake (0.4.8).
        if monitor::copies::aside_if_damaged(dir, SHARES_FILE) {
            monitor::copies::note_recovered(dir, SHARES_FILE, None);
        }
        // A link of 0.2.57 is bound to the server its name names today.
        let mut shares = read_shares(dir)?;
        let mut bound = false;
        for share in shares.iter_mut().filter(|s| s.bound.is_empty()) {
            if let Some(identity) = monitor.server_identity(&share.server) {
                share.bound = identity;
                bound = true;
            }
        }
        let now = crate::status::now_unix();
        let analysis = read_analysis(dir, now)?;
        let web = Arc::new(Web {
            monitor: monitor.clone(),
            dir: dir.to_path_buf(),
            trusted,
            screens: screen.map(|name| Screens {
                name,
                tickets: Mutex::new(HashMap::new()),
                sessions: Mutex::new(HashMap::new()),
                turn: tokio::sync::watch::channel(0).0,
            }),
            sessions: Mutex::new(read_sessions(dir, now)),
            alerts: alerts::Alerts::open(dir),
            apps: apps::Apps::open(dir),
            code: code::Code::open(dir),
            failures: Mutex::new(HashMap::new()),
            shares: Mutex::new(shares),
            access: Mutex::new(()),
            logs: Mutex::new(HashMap::new()),
            analysis: Mutex::new(analysis),
            analysis_cache: Default::default(),
            started: now,
            seen: Mutex::new(HashMap::new()),
            desktop_screens: Mutex::new(HashMap::new()),
            beats: Mutex::new(crate::beats::Beats::open(dir)),
            beats_link: Mutex::new(read_beats_link(dir)),
            watches: Mutex::new(crate::watch::Watches::open(dir)),
            watch_seen: Mutex::new(HashMap::new()),
            watching: Mutex::new(HashMap::new()),
            mcp: mcp::Mcp::open(dir),
            done: actions::Done::default(),
            runs: run::Runs::open(dir, now),
            prints: prints::Prints::default(),
            files: files::Files::default(),
            downloads: downloads::Downloads::open(dir),
            shared: shared::Shared::open(dir),
            log_links: logs::Logs::default(),
            ops: ops::Ops::default(),
            oauth: oauth::Oauth::open(dir),
        });
        web.tell_no_alerts();
        if bound {
            let shares = web.shares.lock().expect("shares").clone();
            web.save_shares(&shares)?;
        }
        let weak = Arc::downgrade(&web);
        let _ = monitor.links.set(Box::new(move |server: &str| {
            let Some(web) = weak.upgrade() else {
                return Vec::new();
            };
            let shares = web.shares.lock().expect("shares");
            shares
                .iter()
                .filter(|s| s.server == server)
                .map(|s| (s.label_or_id().to_string(), s.bound.clone()))
                .collect()
        }));
        let weak: std::sync::Weak<Web> = Arc::downgrade(&web);
        let _ = monitor.extra.set(weak);
        let weak = Arc::downgrade(&web);
        let _ = monitor.panel_findings.set(Box::new(move |now: i64| {
            weak.upgrade()
                .map(|web| {
                    let mut found = crate::observe::panel(&web.access_tail(), now);
                    found.extend(web.beats.lock().expect("beats").findings(now));
                    found
                })
                .unwrap_or_default()
        }));
        if web.screens.is_some() {
            let _ = monitor
                .watch_links
                .set(Box::new(WatchHook(Arc::downgrade(&web))));
        }
        Ok(web)
    }

    /// Where a link stands: `live`, `paused` (its server's address or
    /// token changed since it was made or confirmed), `removed` (no server
    /// of that name) or `expired`.
    fn state_of(&self, share: &Share, now: i64) -> &'static str {
        if share.expires.is_some_and(|at| at <= now) {
            return "expired";
        }
        // By name: it follows the names, not a machine.
        if share.by_name() {
            return "live";
        }
        match self.monitor.server_identity(&share.server) {
            None => "removed",
            Some(identity) if !share.bound.is_empty() && same_hash(&identity, &share.bound) => {
                "live"
            }
            Some(_) => "paused",
        }
    }

    fn trusts(&self, ip: IpAddr) -> bool {
        self.trusted
            .iter()
            .any(|(net, bits)| in_net(ip, *net, *bits))
    }

    /// The visitor's address: the socket's, or the last address in
    /// `X-Forwarded-For` that is not a trusted proxy, when the socket is one.
    fn client_ip(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let peer = canonical(peer);
        if !self.trusts(peer) {
            return peer;
        }
        let forwarded: Vec<IpAddr> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .filter_map(|part| part.trim().parse::<IpAddr>().ok())
            .map(canonical)
            .collect();
        forwarded
            .iter()
            .rev()
            .find(|ip| !self.trusts(**ip))
            .copied()
            .unwrap_or(peer)
    }

    fn waiting(&self, ip: IpAddr, now: i64) -> Option<i64> {
        let failures = self.failures.lock().expect("failures");
        let (count, since, _) = failures.get(&counted(ip)).copied()?;
        let left = since + FAILURE_WINDOW_SECS - now;
        (count >= MAX_FAILURES && left > 0).then_some(left)
    }

    fn failed(&self, ip: IpAddr, now: i64) {
        let mut failures = self.failures.lock().expect("failures");
        make_room(&mut failures, |(_, since, _)| {
            *since + FAILURE_WINDOW_SECS > now
        });
        let entry = failures.entry(counted(ip)).or_insert((0, now, 0));
        if entry.1 + FAILURE_WINDOW_SECS <= now {
            *entry = (0, now, 0);
        }
        entry.0 += 1;
    }

    /// One more try answered `429` from `ip`: the line to write, or none.
    /// The first of a window is written, then the 10th, the 100th and so
    /// on, with the count: a flood of wrong tries cannot fill the disk
    /// (issue #106), and the log still says it happened and how much.
    fn blocked_line(&self, ip: IpAddr, what: &str) -> Option<String> {
        let mut failures = self.failures.lock().expect("failures");
        let entry = failures.get_mut(&counted(ip))?;
        entry.2 += 1;
        let n = entry.2;
        if n == 1 {
            return Some(what.to_string());
        }
        let mut power = 10;
        while power < n {
            power *= 10;
        }
        (power == n).then(|| format!("{what} x{n}"))
    }

    /// One line of the access log. Never a credential, a cookie or a secret.
    fn note(&self, ip: IpAddr, headers: &HeaderMap, who: &str, what: &str) {
        self.note_on(ip, headers, who, what, None);
    }

    /// The same, with what the action was on (`target_of`).
    fn note_on(
        &self,
        ip: IpAddr,
        headers: &HeaderMap,
        who: &str,
        what: &str,
        target: Option<&str>,
    ) {
        let agent: String = headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .chars()
            .take(200)
            .collect();
        let mut line = json!({
            "at": crate::status::now_unix(),
            "ip": ip.to_string(),
            "who": who,
            "what": what,
            "agent": agent,
        });
        if let Some(target) = target {
            line["target"] = json!(target);
        }
        let line = line.to_string() + "\n";
        let _guard = self.access.lock().expect("access");
        let mut options = std::fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let written = options
            .open(self.dir.join(ACCESS_FILE))
            .and_then(|mut file| {
                use std::io::Write;
                file.write_all(line.as_bytes())?;
                Ok(file.metadata()?.len())
            });
        match written {
            Ok(len) if len > ACCESS_MAX_BYTES => self.trim_access(),
            Ok(_) => {}
            Err(e) => tracing::warn!("web panel: the access log: {e}"),
        }
    }

    /// Keeps the newest half of an access log that passed
    /// `ACCESS_MAX_BYTES`. Called with `access` held.
    fn trim_access(&self) {
        let path = self.dir.join(ACCESS_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let keep = (ACCESS_MAX_BYTES / 2) as usize;
        let mut start = text.len().saturating_sub(keep);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        // From the start of a whole line.
        let start = text[start..]
            .find('\n')
            .map_or(text.len(), |i| start + i + 1);
        let dropped = text[..start].lines().count();
        match write_private(&self.dir, ACCESS_FILE, &text[start..]) {
            Ok(()) => tracing::warn!(
                "web panel: the access log passed {} MiB: its {dropped} oldest lines were dropped",
                ACCESS_MAX_BYTES >> 20
            ),
            Err(e) => tracing::warn!("web panel: trimming the access log: {e}"),
        }
    }

    /// Drops the visits older than `ACCESS_DAYS`. Returns how many are kept.
    pub fn prune_access(&self, now: i64) -> usize {
        let _guard = self.access.lock().expect("access");
        let path = self.dir.join(ACCESS_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return 0;
        };
        let cut = now - ACCESS_DAYS * 86_400;
        let kept: Vec<&str> = text
            .lines()
            .filter(|line| {
                serde_json::from_str::<Value>(line)
                    .ok()
                    .and_then(|v| v["at"].as_i64())
                    .is_some_and(|at| at >= cut)
            })
            .collect();
        if kept.len() != text.lines().count() {
            let body = kept.iter().map(|l| format!("{l}\n")).collect::<String>();
            if let Err(e) = write_private(&self.dir, ACCESS_FILE, &body) {
                tracing::warn!("web panel: pruning the access log: {e}");
            }
        }
        kept.len()
    }

    /// Every visit in the end of the file the page reads, oldest first.
    fn access_tail(&self) -> Vec<Value> {
        let _guard = self.access.lock().expect("access");
        let text = read_tail(&self.dir.join(ACCESS_FILE), ACCESS_TAIL_BYTES);
        text.lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// The newest visits, newest first: only the end of the file is read.
    fn access_page(&self, actions: bool) -> Vec<Value> {
        let _guard = self.access.lock().expect("access");
        let text = read_tail(&self.dir.join(ACCESS_FILE), ACCESS_TAIL_BYTES);
        text.lines()
            .rev()
            .filter_map(|line| serde_json::from_str(line).ok())
            .filter(|e| !actions || acted(e))
            .take(ACCESS_PAGE)
            .collect()
    }

    /// The SHA-256 of the administrator's session cookie, while it is valid.
    fn admin_session(&self, headers: &HeaderMap, now: i64) -> Option<String> {
        let key = sha256_hex(cookie(headers, ADMIN_COOKIE)?);
        self.admin_key_ok(&key, now).then_some(key)
    }

    fn admin_key_ok(&self, key: &str, now: i64) -> bool {
        let Some(current) = read_admin(&self.dir) else {
            return false;
        };
        let mut sessions = self.sessions.lock().expect("sessions");
        match sessions.get(key) {
            Some(s) if s.until > now && same_hash(&s.credential, &current) => true,
            Some(_) => {
                sessions.remove(key);
                false
            }
            None => false,
        }
    }

    /// Whether the last reading of `server` lists `job` as running.
    fn running(&self, server: &str, job: &str) -> bool {
        self.monitor
            .last_reading(server)
            .and_then(|r| r.jobs)
            .and_then(|j| j["jobs"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .any(|j| j["id"].as_str() == Some(job))
    }

    fn desktops(&self) -> std::sync::MutexGuard<'_, Vec<monitor::OpenDesktop>> {
        self.monitor.desktops.lock().expect("desktops")
    }

    /// Whether a screen may still be open: its session or its link, with
    /// the right to it, and its job still running.
    fn grant_ok(&self, grant: &Grant, now: i64) -> bool {
        let who = match &grant.who {
            Who::Admin(key) => self.admin_key_ok(key, now),
            Who::Link(id) => {
                let share = self
                    .shares
                    .lock()
                    .expect("shares")
                    .iter()
                    .find(|s| &s.id == id)
                    .cloned();
                share.is_some_and(|s| {
                    // Its server, and by name its job there, still the link's.
                    matches!(&grant.shown, Shown::Job(id) if self.job_of(&s, id).as_ref() == Some(&grant.server))
                        && self.state_of(&s, now) == "live"
                        && s.can.screen
                        && (s.can.control || !grant.control)
                })
            }
            Who::Watch(id) => {
                let watch = self.watches.lock().expect("watches").by_id(id).cloned();
                !grant.control
                    && watch.is_some_and(|w| {
                        w.server == grant.server && w.ended.is_none() && self.watch_bound(&w)
                    })
            }
        };
        who && match &grant.shown {
            Shown::Job(id) => self.running(&grant.server, id),
            // The whole machine: the administrator's, whatever asked for it.
            Shown::Desktop => {
                matches!(grant.who, Who::Admin(_))
                    && self.monitor.server_identity(&grant.server).as_ref() == Some(&grant.identity)
            }
        }
    }

    /// Every open screen asks again whether it may stay.
    fn screens_moved(&self) {
        if let Some(screens) = &self.screens {
            screens.turn.send_modify(|turn| *turn += 1);
        }
    }

    /// A ticket for the screens' name, used once within `TICKET_SECS`: the
    /// address the page opens.
    fn ticket(&self, grant: Grant) -> Result<String, Box<Response>> {
        let Some(screens) = &self.screens else {
            return Err(Box::new(no_screens()));
        };
        let Ok(ticket) = random_hex(32) else {
            return Err(Box::new(refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                "no random source",
            )));
        };
        let now = crate::status::now_unix();
        let mut tickets = screens.tickets.lock().expect("tickets");
        tickets.retain(|_, (_, until)| *until > now);
        if tickets.len() >= MAX_SCREENS {
            return Err(Box::new(refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "too many screens being opened at once: try again in a minute",
            )));
        }
        tickets.insert(sha256_hex(&ticket), (grant, now + TICKET_SECS));
        Ok(format!("{}/t/{ticket}", screens.name.origin))
    }

    /// The link a secret opens, while it is valid.
    fn share_of(&self, secret: &str, now: i64) -> Option<Share> {
        if secret.len() > 128 {
            return None;
        }
        let hash = sha256_hex(secret);
        let shares = self.shares.lock().expect("shares");
        shares
            .iter()
            .find(|s| same_hash(&s.sha256, &hash))
            .filter(|s| s.expires.is_none_or(|at| at > now))
            .cloned()
    }

    /// When the link of this secret ran out, if it is one that did.
    fn expired_at(&self, secret: &str, now: i64) -> Option<i64> {
        if secret.len() > 128 {
            return None;
        }
        let hash = sha256_hex(secret);
        let shares = self.shares.lock().expect("shares");
        shares
            .iter()
            .find(|s| same_hash(&s.sha256, &hash))
            .and_then(|s| s.expires)
            .filter(|at| *at <= now)
    }

    /// Its client opened the view: when, and whether from a phone.
    fn saw(&self, id: &str, headers: &HeaderMap, now: i64) {
        let phone = is_phone(headers);
        let mut seen = self.seen.lock().expect("seen");
        // At most one entry per link: the map is bounded by MAX_SHARES.
        if seen.len() >= MAX_SHARES * 2 {
            let shares = self.shares.lock().expect("shares");
            seen.retain(|id, _| shares.iter().any(|s| &s.id == id));
        }
        seen.insert(id.to_string(), (now, phone));
    }

    /// Not written, a session only ends with this process.
    fn keep_sessions(&self) {
        let sessions = self.sessions.lock().expect("sessions");
        let written = serde_json::to_string(&*sessions)
            .map_err(|e| e.to_string())
            .and_then(|text| write_private(&self.dir, SESSIONS_FILE, &text));
        if let Err(e) = written {
            tracing::warn!("web panel: {e}");
        }
    }

    fn save_shares(&self, shares: &[Share]) -> Result<(), String> {
        let text = serde_json::to_string_pretty(shares).map_err(|e| e.to_string())? + "\n";
        write_private(&self.dir, SHARES_FILE, &text)
    }

    /// What one running job printed, for a client: only a job the last
    /// reading lists as running and its link shows, and only its lines.
    async fn client_log(&self, share: &Share, id: &str) -> Result<Value, (StatusCode, String)> {
        let Some(server) = self.job_of(share, id) else {
            return Err((StatusCode::NOT_FOUND, "this job is not running now".into()));
        };
        let key = (server.clone(), id.to_string());
        if let Some((at, value)) = self.logs.lock().expect("logs").get(&key) {
            if at.elapsed() < LOG_CACHE {
                return Ok(value.clone());
            }
        }
        let (status, answer) = self
            .monitor
            .get_json(&server, &format!("/v1/jobs/{id}?logs=true"))
            .await
            .map_err(|_| {
                (
                    StatusCode::BAD_GATEWAY,
                    "the server does not answer now".to_string(),
                )
            })?;
        if status != 200 {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("the server answered {status}"),
            ));
        }
        let logs = match &answer["logs"] {
            v @ (Value::Array(_) | Value::String(_)) => v.clone(),
            _ => Value::Null,
        };
        let value = json!({"id": id, "logs": logs, "state": answer["state"].as_str()});
        let mut cache = self.logs.lock().expect("logs");
        cache.retain(|_, (at, _)| at.elapsed() < LOG_CACHE);
        cache.insert(key, (Instant::now(), value.clone()));
        Ok(value)
    }
}

impl Share {
    fn label_or_id(&self) -> &str {
        if self.label.is_empty() {
            &self.id
        } else {
            &self.label
        }
    }

    fn label_or_server(&self) -> &str {
        if self.label.is_empty() {
            &self.server
        } else {
            &self.label
        }
    }

    fn public(&self, now: i64, state: &str) -> Value {
        json!({
            "state": state,
            "id": self.id,
            "server": self.server,
            "prefixes": self.prefixes,
            "client": self.client,
            "label": self.label,
            "created": self.created,
            "rotated": self.rotated,
            "expires": self.expires,
            "valid": self.expires.is_none_or(|at| at > now),
            "can": self.can,
        })
    }
}

/// A repeat as a client's link names it (0.3.0): a hash of its id, so the
/// link can ask to start it early without the id.
fn repeat_ref(id: &str) -> String {
    sha256_hex(&format!("repeat:{id}"))[..16].to_string()
}

/// The fields of a running job a client sees; never its env, command,
/// callback or concurrency key (the server does not send the first three).
fn client_job(job: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in [
        "id",
        "job_key",
        "label",
        "phase",
        "started_at",
        "cpu_ms",
        "memory_peak_bytes",
        "pull_done_bytes",
        "pull_total_bytes",
    ] {
        out.insert(
            key.to_string(),
            job.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    Value::Object(out)
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// What tries are counted by: an IPv4 address, or the /64 of an IPv6 one.
/// One machine has a whole /64, and would never wait with each address of
/// it counted apart. What is shown and logged is the address as it came.
pub(crate) fn counted(ip: IpAddr) -> IpAddr {
    match canonical(ip) {
        IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
        v4 => v4,
    }
}

/// Before one more is counted: a full list loses what is over, and all of
/// it when that leaves it half full. So a flood from many networks neither
/// grows it nor makes every try read it whole.
pub(crate) fn make_room<T>(list: &mut HashMap<IpAddr, T>, holds: impl Fn(&T) -> bool) {
    if list.len() >= MAX_COUNTED {
        list.retain(|_, one| holds(one));
        if list.len() > MAX_COUNTED / 2 {
            list.clear();
        }
    }
}

fn in_net(ip: IpAddr, net: IpAddr, bits: u8) -> bool {
    match (canonical(ip), net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let bits = bits.min(32);
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let bits = bits.min(128);
            let mask = if bits == 0 {
                0
            } else {
                u128::MAX << (128 - bits)
            };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// `private` (loopback and private networks), `none`, or a comma list of
/// addresses and networks (`172.18.0.0/16,10.0.0.5`).
pub fn parse_trust(text: &str) -> Result<Vec<(IpAddr, u8)>, String> {
    let mut out = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part {
            "none" => {}
            "private" => {
                for (net, bits) in [
                    ("127.0.0.0", 8),
                    ("10.0.0.0", 8),
                    ("172.16.0.0", 12),
                    ("192.168.0.0", 16),
                    ("::1", 128),
                    ("fc00::", 7),
                ] {
                    out.push((net.parse().expect("network"), bits));
                }
            }
            _ => {
                let (addr, bits) = part.split_once('/').unwrap_or((part, ""));
                let ip: IpAddr = addr
                    .parse()
                    .map_err(|_| format!("--trust: {part:?} is not an address or a network"))?;
                let max = if ip.is_ipv4() { 32 } else { 128 };
                let bits = if bits.is_empty() {
                    max
                } else {
                    bits.parse::<u8>()
                        .ok()
                        .filter(|b| *b <= max)
                        .ok_or_else(|| format!("--trust: {part:?} has a wrong prefix length"))?
                };
                out.push((ip, bits));
            }
        }
    }
    Ok(out)
}

/// What the panel says at start about `--trust`: whose `X-Forwarded-For`
/// it believes, and a warning when that is every private network.
fn trust_line(trusted: &[(IpAddr, u8)]) -> String {
    if trusted.is_empty() {
        return "monitor web: --trust none: the visitor's address is the socket's".to_string();
    }
    let list: Vec<String> = trusted
        .iter()
        .map(|(ip, bits)| format!("{ip}/{bits}"))
        .collect();
    let private = trusted.contains(&(IpAddr::from([10, 0, 0, 0]), 8));
    format!(
        "monitor web: X-Forwarded-For believed from {}{}",
        list.join(", "),
        if private {
            " (--trust private: any container on those networks may name a visitor's address; give the proxy's address alone, MONITOR_TRUST, when others share them)"
        } else {
            ""
        }
    )
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
        .filter(|v| !v.is_empty() && v.len() <= 256)
}

fn set_cookie(name: &str, value: &str, max_age: i64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict"
    ))
    .expect("cookie")
}

/// A POST from this panel's own page: the browser says so with
/// `Sec-Fetch-Site`, and its `Origin` names the host it asked for.
fn own_origin(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        if site != "same-origin" {
            return false;
        }
    }
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let forwarded = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(|o| {
            o.strip_prefix("https://")
                .or_else(|| o.strip_prefix("http://"))
        })
        .is_some_and(|o| !o.is_empty() && (o == host || o == forwarded))
}

fn refused(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({"ok": false, "error": error.into()}))).into_response()
}

fn no_screens() -> Response {
    refused(
        StatusCode::NOT_FOUND,
        "this panel has no name for screens: start it with --screen-url (MONITOR_SCREEN_URL in the compose file)",
    )
}

/// The name a request asked for: `Host`, or the proxy's `X-Forwarded-Host`.
fn hosts(headers: &HeaderMap) -> impl Iterator<Item = String> + '_ {
    [header::HOST.as_str(), "x-forwarded-host"]
        .into_iter()
        .filter_map(|name| headers.get(name).and_then(|v| v.to_str().ok()))
        .map(|v| v.trim().to_ascii_lowercase())
}

fn peer(request: &Request) -> IpAddr {
    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::from([0, 0, 0, 0]))
}

// ---------------------------------------------------------------------------
// Watch links of one run (`crate::watch`, 0.2.66)

/// The monitor's way to the panel's watch links, without holding it.
struct WatchHook(std::sync::Weak<Web>);

impl monitor::WatchLinks for WatchHook {
    fn make(&self, origin: &str, server: &str, job_key: &str) -> Result<(String, String), String> {
        let web = self.0.upgrade().ok_or("the panel is stopping")?;
        let bound = web
            .monitor
            .server_identity(server)
            .ok_or_else(|| format!("no server named {server:?}"))?;
        let id = random_hex(8)?;
        let secret = random_hex(32)?;
        let now = crate::status::now_unix();
        web.watches.lock().expect("watches").make(
            server,
            &bound,
            job_key,
            id.clone(),
            &secret,
            now,
        )?;
        Ok((id, format!("{}/w/{secret}", origin.trim_end_matches('/'))))
    }

    fn settle(&self, unused: &[String]) {
        if let Some(web) = self.0.upgrade() {
            let mut watches = web.watches.lock().expect("watches");
            watches.unmake(unused);
            watches.save();
        }
    }
}

/// Live tickets of one watch link at once: a link pasted where a robot
/// opens it again and again does not fill the screens' room.
const WATCH_TICKETS: usize = 8;

/// Where a watch link's secret stands now.
enum WatchAt {
    Wrong,
    Ended(crate::watch::Watch),
    Waiting(crate::watch::Watch),
    /// With its job's id.
    Running(crate::watch::Watch, String),
}

impl Web {
    /// Whether the link's server is still the machine it was made for, and
    /// the agent that asked for it, if one did, still may.
    fn watch_bound(&self, watch: &crate::watch::Watch) -> bool {
        self.monitor
            .server_identity(&watch.server)
            .is_some_and(|identity| same_hash(&identity, &watch.bound))
            && self.agent_watch_ok(watch, crate::status::now_unix())
    }

    /// The job of a link in the last reading of its server: `None` when
    /// that reading says nothing (no answer), else its id if listed.
    fn watch_job(&self, watch: &crate::watch::Watch) -> Option<Option<String>> {
        if !self.watch_bound(watch) {
            return Some(None);
        }
        let reading = self.monitor.last_reading(&watch.server)?;
        if !reading.answers {
            return None;
        }
        let jobs = reading.jobs?;
        Some(
            jobs["jobs"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|j| match &watch.job {
                    Some(id) => j["id"] == *id,
                    None => j["job_key"].as_str() == Some(watch.job_key.as_str()),
                })
                .and_then(|j| j["id"].as_str())
                .map(String::from),
        )
    }

    fn watch_at(&self, secret: &str) -> WatchAt {
        let Some(watch) = self.watches.lock().expect("watches").find(secret) else {
            return WatchAt::Wrong;
        };
        if watch.ended.is_some() || !self.watch_bound(&watch) {
            return WatchAt::Ended(watch);
        }
        match self.watch_job(&watch).flatten() {
            Some(job) => WatchAt::Running(watch, job),
            None => WatchAt::Waiting(watch),
        }
    }

    /// One look at every open watch link against the last readings; the
    /// screens of the ones that ended close.
    pub fn sweep_watches(&self, now: i64) {
        let ended = {
            let mut watches = self.watches.lock().expect("watches");
            let ended = watches.sweep(now, |w| self.watch_job(w).map(|job| job.is_some()));
            watches.save();
            ended
        };
        if ended {
            self.screens_moved();
        }
    }

    /// A wrong watch link, or a screenshot's: it counts with the wrong links.
    fn link_wrong(&self, ip: IpAddr, headers: &HeaderMap, now: i64, of: &str) -> Response {
        if self.waiting(ip, now).is_some() {
            if let Some(what) = self.blocked_line(ip, &format!("{of}_blocked")) {
                self.note(ip, headers, of, &what);
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Html(message_page(
                    "Too many wrong links from this address. Try again later.",
                    "Muitos links errados deste endereço. Tente mais tarde.",
                )),
            )
                .into_response();
        }
        self.failed(ip, now);
        self.note(ip, headers, of, &format!("{of}_refused"));
        (
            StatusCode::NOT_FOUND,
            Html(message_page(
                "This link is not valid.",
                "Este link não é válido.",
            )),
        )
            .into_response()
    }
}

/// Whether a browser says it is a phone's.
fn is_phone(headers: &HeaderMap) -> bool {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|agent| agent.contains("Mobi") || agent.contains("Android"))
}

/// One screen of a watch link open now: counted while it lives.
struct Watching(Arc<Web>, String);

impl Watching {
    fn new(web: &Arc<Web>, id: &str) -> Self {
        *web.watching
            .lock()
            .expect("watching")
            .entry(id.to_string())
            .or_insert(0) += 1;
        Watching(web.clone(), id.to_string())
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let mut watching = self.0.watching.lock().expect("watching");
        if let Some(n) = watching.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                watching.remove(&self.1);
            }
        }
    }
}

fn watch_ended_page() -> Response {
    (
        StatusCode::GONE,
        Html(message_page(
            "This run has ended: there is nothing more to watch.",
            "Esta execução terminou: não há mais nada para acompanhar.",
        )),
    )
        .into_response()
}

/// A page that goes to `url` after `secs`, by itself.
fn refresh_page(url: &str, secs: u32, en: &str, pt: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta http-equiv=\"refresh\" content=\"{secs};url={url}\"><title>shutup-and-run</title></head>\
<body><p>{en}</p><p lang=\"pt-BR\">{pt}</p><p><a href=\"{url}\">Open / Abrir</a></p></body></html>"
    )
}

/// `/w/SECRET`: the run's state, and on to its screen while it runs. Not
/// the screen itself: a chat app that fetches the link for a preview
/// opens no screen.
async fn open_watch(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.watch_at(&secret) {
        WatchAt::Wrong => web.link_wrong(ip, &headers, now, "watch"),
        WatchAt::Ended(w) => {
            web.note(ip, &headers, &format!("watch:{}", w.id), "watch_ended");
            watch_ended_page()
        }
        WatchAt::Waiting(w) => {
            web.note(ip, &headers, &format!("watch:{}", w.id), "watch_waiting");
            Html(refresh_page(
                &format!("/w/{secret}"),
                20,
                "This run has not started yet. This page tries again by itself.",
                "Esta execução ainda não começou. Esta página tenta de novo sozinha.",
            ))
            .into_response()
        }
        WatchAt::Running(..) => Html(refresh_page(
            &format!("/w/{secret}/open"),
            0,
            "Opening the screen…",
            "Abrindo a tela…",
        ))
        .into_response(),
    }
}

/// `/w/SECRET/open`: a ticket to the job's screen, to watch.
async fn open_watch_screen(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let (watch, job) = match web.watch_at(&secret) {
        WatchAt::Wrong => return web.link_wrong(ip, &headers, now, "watch"),
        WatchAt::Ended(_) => return watch_ended_page(),
        WatchAt::Waiting(_) => return Redirect::to(&format!("/w/{secret}")).into_response(),
        WatchAt::Running(watch, job) => (watch, job),
    };
    let Some(screens) = &web.screens else {
        return no_screens();
    };
    let open = screens
        .tickets
        .lock()
        .expect("tickets")
        .values()
        .filter(|(g, until)| *until > now && matches!(&g.who, Who::Watch(id) if *id == watch.id))
        .count();
    if open >= WATCH_TICKETS {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, HeaderValue::from(TICKET_SECS as u64))],
            Html(message_page(
                "This screen is being opened too often. Try again in a minute.",
                "Esta tela está sendo aberta vezes demais. Tente de novo em um minuto.",
            )),
        )
            .into_response();
    }
    if web
        .monitor
        .probe_screen(&watch.server, &Shown::Job(job.clone()))
        .await
        .is_err()
    {
        return (
            StatusCode::BAD_GATEWAY,
            Html(message_page(
                "This run shows no screen now. Try again in a moment.",
                "Esta execução não mostra tela agora. Tente de novo daqui a pouco.",
            )),
        )
            .into_response();
    }
    let grant = Grant {
        who: Who::Watch(watch.id.clone()),
        server: watch.server.clone(),
        shown: Shown::Job(job),
        identity: String::new(),
        control: false,
    };
    match web.ticket(grant) {
        Ok(url) => {
            web.note(ip, &headers, &format!("watch:{}", watch.id), "watch_opened");
            let mut seen = web.watch_seen.lock().expect("watch seen");
            // Bounded by the links there are.
            if seen.len() >= crate::watch::MAX * 2 {
                let watches = web.watches.lock().expect("watches");
                seen.retain(|id, _| watches.by_id(id).is_some());
            }
            seen.insert(watch.id.clone(), (now, is_phone(&headers)));
            (StatusCode::SEE_OTHER, [(header::LOCATION, url)]).into_response()
        }
        Err(answer) => *answer,
    }
}

async fn list_watches(State(web): State<Arc<Web>>) -> Response {
    let mut watches = web.watches.lock().expect("watches").list();
    {
        let seen = web.watch_seen.lock().expect("watch seen");
        let watching = web.watching.lock().expect("watching");
        for w in &mut watches {
            let id = w["id"].as_str().unwrap_or_default().to_string();
            if let Some((at, phone)) = seen.get(&id) {
                w["opened"] = json!({"at": at, "phone": phone});
            }
            w["watching"] = json!(watching.get(&id).copied().unwrap_or(0));
        }
    }
    Json(json!({
        "ok": true,
        "screen": web.screens.is_some(),
        "start_secs": crate::watch::START_SECS,
        "watches": watches,
    }))
    .into_response()
}

async fn end_watch(State(web): State<Arc<Web>>, Json(form): Json<JobId>) -> Response {
    let ended = {
        let mut watches = web.watches.lock().expect("watches");
        let ended = watches.end(&form.id, crate::status::now_unix());
        watches.save();
        ended
    };
    if !ended {
        return refused(StatusCode::NOT_FOUND, "no open watch link of that id");
    }
    web.screens_moved();
    Json(json!({"ok": true})).into_response()
}

// ---------------------------------------------------------------------------
// Routes

pub fn router(web: Arc<Web>) -> Router {
    use axum::routing::{get, post};
    let admin_monitor = monitor::routes().with_state(web.monitor.clone());
    let panel = Router::new()
        .route("/login", get(login_page))
        .route(
            "/login.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/login.js"))
            }),
        )
        .route(
            "/web.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/web.js"))
            }),
        )
        .route(
            "/view.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/view.js"))
            }),
        )
        .route("/api/web/login", post(login))
        .route("/api/web/logout", post(logout))
        .route("/v/{secret}", get(open_link))
        .route("/view", get(view_page))
        .route("/view/api/state", get(view_state))
        .route("/view/api/log/{id}", get(view_log))
        .route("/view/api/screen", post(view_screen))
        .route("/view/api/cancel", post(view_cancel))
        .route("/view/api/advance", post(view_advance))
        .route("/api/screen", post(admin_screen))
        .route("/api/desktop", post(desktop::open))
        .route("/api/desktop/close", post(desktop::close))
        .route("/web", get(web_page))
        .route("/api/web/shares", get(list_shares).post(new_share))
        .route("/api/web/shares/rotate", post(rotate_share))
        .route("/api/web/shares/revoke", post(revoke_share))
        .route("/api/web/shares/revoke-server", post(revoke_server_shares))
        .route("/api/web/shares/preview", post(scope::preview))
        .route("/api/web/shares/names", post(scope::rename))
        .route("/api/web/shares/confirm", post(confirm_share))
        .route("/api/web/shares/permissions", post(share_permissions))
        .route("/api/web/access", get(access_log))
        .route("/api/web/alerts", get(alerts::show).post(alerts::save))
        .route("/api/web/alerts/test", post(alerts::test))
        .route("/a/{secret}", get(open_analysis))
        .route(
            "/api/web/analysis",
            get(analysis_info).post(analysis_switch),
        )
        .route("/api/web/analysis/rotate", post(analysis_rotate))
        .route(
            "/beat",
            get(take_beat)
                .post(take_beat)
                .layer(axum::extract::DefaultBodyLimit::max(crate::beats::MAX_BODY)),
        )
        .route("/beats", get(beats_page))
        .route(
            "/beats.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/beats.js"))
            }),
        )
        .route("/api/web/beats", get(beats_list))
        .route("/api/web/beats/remove", post(beats_remove))
        .route("/api/web/beats/link", post(beats_link_switch))
        .route("/api/web/beats/link/rotate", post(beats_link_rotate))
        .route("/b/{secret}", get(open_beats))
        .route("/w/{secret}", get(open_watch))
        .route("/w/{secret}/open", get(open_watch_screen))
        .route("/p/{secret}", get(prints::page).post(prints::show))
        .route("/f/{secret}", get(files::page).post(files::take))
        .route("/d/{secret}", get(downloads::page).post(downloads::ask))
        .route("/d/{secret}/{ticket}", get(downloads::take))
        .route(
            "/api/web/downloads",
            get(downloads::list).post(downloads::make),
        )
        .route("/api/web/downloads/end", post(downloads::end))
        .route("/api/web/downloads/extend", post(downloads::extend))
        .route(
            "/download.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/download.js"))
            }),
        )
        .route("/l/{secret}", get(logs::page).post(logs::show))
        .route(
            "/log.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/log.js"))
            }),
        )
        .route(
            "/file.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/file.js"))
            }),
        )
        .route(
            "/print.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/print.js"))
            }),
        )
        .route("/api/web/watches", get(list_watches))
        .route("/api/web/watches/end", post(end_watch))
        .route(
            "/mcp",
            post(mcp::serve).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route(
            "/api/run",
            post(run::start).layer(axum::extract::DefaultBodyLimit::max(run::MAX_BODY)),
        )
        .route("/api/run/servers", get(run::servers))
        .route("/api/run/{id}", get(run::status).delete(run::cancel))
        // OAuth for an agent that takes no key by hand (0.4.3).
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::server),
        )
        .route("/oauth/authorize", get(oauth::page))
        .route(
            "/oauth.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("monitor/web/oauth.js"))
            }),
        )
        .route("/api/oauth/ask", post(oauth::ask))
        .route(
            "/oauth/register",
            post(oauth::register).layer(axum::extract::DefaultBodyLimit::max(oauth::MAX_BODY)),
        )
        .route(
            "/oauth/token",
            post(oauth::token).layer(axum::extract::DefaultBodyLimit::max(oauth::MAX_BODY)),
        )
        .route("/api/web/agents", get(mcp::list).post(mcp::create))
        .route("/api/web/agents/rotate", post(mcp::rotate))
        .route("/api/web/agents/revoke", post(mcp::revoke))
        .route("/api/web/agents/permissions", post(mcp::permissions))
        .merge(apps::routes())
        .merge(shared::routes())
        .with_state(web.clone());
    panel
        .fallback_service(admin_monitor)
        .layer(axum::middleware::from_fn_with_state(web.clone(), gate))
        .layer(axum::middleware::from_fn(monitor::locked_down))
        // The micro apps' own name (1.5.0), before all of the panel's.
        .layer(axum::middleware::from_fn_with_state(web, apps::front))
}

/// Every request: who it is, whether it may, and the line of the log.
/// The largest body read for the access log's target: a snapshot is not.
const TARGET_MAX_BYTES: usize = 256 * 1024;

/// What an action of the administrator is on, for the access log: the names
/// in its body, by the few fields that only ever hold a name or an id, never
/// a value, a token, a request or an address.
async fn target_of(monitor: &Monitor, request: Request) -> (Request, Option<String>) {
    if ["/api/files/put", "/api/web/share/put"].contains(&request.uri().path()) {
        // The body is a file (1.1.0): who and where are in the query.
        let url = reqwest::Url::parse("http://x/").expect("a fixed URL");
        let asked = request.uri().query().unwrap_or_default();
        let asked = url.join(&format!("?{asked}"));
        let mut body = json!({});
        for (key, value) in asked.iter().flat_map(|url| url.query_pairs()) {
            match key.as_ref() {
                "name" | "robot" | "server" => body[key.as_ref()] = json!(value),
                "shared" => body["shared"] = json!(value == "true"),
                _ => {}
            }
        }
        let target = target_in(monitor, &body);
        return (request, target);
    }
    let length = axum::body::HttpBody::size_hint(request.body()).upper();
    if request.method() != Method::POST
        || length.is_none_or(|n| n == 0 || n > TARGET_MAX_BYTES as u64)
    {
        return (request, None);
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, TARGET_MAX_BYTES).await else {
        // Cut on its way: the route gets nothing to act on.
        return (Request::from_parts(parts, axum::body::Body::empty()), None);
    };
    let target = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|body| target_in(monitor, &body));
    (
        Request::from_parts(parts, axum::body::Body::from(bytes)),
        target,
    )
}

fn target_in(monitor: &Monitor, body: &Value) -> Option<String> {
    let plain = |v: &Value| {
        v.as_str()
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .map(|s| s.chars().take(80).collect::<String>())
    };
    let mut said: Vec<String> = ["relay", "server", "name", "robot"]
        .iter()
        .filter_map(|key| plain(&body[*key]))
        .collect();
    if let Some(id) = plain(&body["id"]) {
        let name = body["name"]
            .as_str()
            .and_then(|server| monitor.name_of(server, &id))
            .and_then(|name| plain(&json!(name)));
        let id: String = id.chars().take(12).collect();
        said.push(match name {
            Some(name) => format!("{name} ({id})"),
            None => id,
        });
    }
    said.extend(plain(&body["to"]).map(|to| format!("→ {to}")));
    said.extend(plain(&body["copy"]));
    for key in ["names", "ids"] {
        let all = body[key].as_array().into_iter().flatten();
        said.extend(all.filter_map(plain).take(20));
    }
    if let Some(on) = body["draining"].as_bool() {
        said.push(if on { "pause" } else { "resume" }.into());
    }
    if let Some(act) = body["act"].as_str() {
        said.extend(
            ["back", "keep", "close"]
                .iter()
                .find(|known| **known == act)
                .map(|a| a.to_string()),
        );
    }
    if body["edit"].is_object() {
        said.push("edit".into());
    }
    // Permissions (1.4.0): an image or a script's address, which has no
    // query and no login in it; what is not one is not written.
    for (key, sign) in [("add", "+"), ("remove", "-")] {
        let all = body[key].as_array().into_iter().flatten();
        let named = |c: char| c.is_ascii_alphanumeric() || "._:/@-~".contains(c);
        let known = all.filter_map(Value::as_str).filter(|text| {
            let login = text.contains("//") && text.contains('@');
            !text.is_empty() && text.len() <= 200 && text.chars().all(named) && !login
        });
        said.extend(known.take(20).map(|text| format!("{sign}{text}")));
    }
    for key in ["remote_restart", "desktop_view"] {
        if let Some(on) = body[key].as_bool() {
            said.push(format!("{key} {}", if on { "on" } else { "off" }));
        }
    }
    // A file's name may be a client's: the robot, or the shared folder.
    for flag in ["restart", "preview", "replace", "shared"] {
        if body[flag] == true {
            said.push(flag.into());
        }
    }
    (!said.is_empty()).then(|| said.join(" · "))
}

async fn gate(State(web): State<Arc<Web>>, mut request: Request, next: Next) -> Response {
    let now = crate::status::now_unix();
    let ip = web.client_ip(peer(&request), request.headers());
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if let Some(screens) = &web.screens {
        // The screens' name never reaches the panel, even when the proxy is
        // pointed at the wrong port: a job's page would share its origin.
        if hosts(request.headers()).any(|h| h == screens.name.host) {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    request.extensions_mut().insert(ip);
    if path == "/beat" {
        // Signs of life (0.2.65): public, from scripts on other machines,
        // held by its own limits (`crate::beats`), never logged in.
        return next.run(request).await;
    }
    if path == "/api/run" || path.starts_with("/api/run/") {
        // A system that runs small scripts (0.4.10): its own key, asked by
        // the route, as `/mcp` below.
        return next.run(request).await;
    }
    if matches!(
        path.as_str(),
        "/mcp"
            | "/oauth/register"
            | "/oauth/token"
            | "/.well-known/oauth-protected-resource"
            | "/.well-known/oauth-protected-resource/mcp"
            | "/.well-known/oauth-authorization-server"
    ) {
        // An AI agent (0.3.10): its own key, asked by the route itself,
        // never a cookie; it sends no origin. And its app's sign-in.
        return next.run(request).await;
    }
    if method == Method::POST && !own_origin(request.headers()) {
        return refused(StatusCode::FORBIDDEN, "not from this panel's page");
    }
    let public = matches!(
        path.as_str(),
        "/login"
            | "/login.js"
            | "/view.js"
            | "/api/web/login"
            | "/oauth/authorize"
            | "/oauth.js"
            | "/api/oauth/ask"
            | "/print.js"
            | "/file.js"
            | "/download.js"
            | "/upload.js"
            | "/log.js"
    ) || monitor::ASSETS.contains(&path.as_str())
        || path.starts_with("/v/")
        || path.starts_with("/a/")
        || path.starts_with("/b/")
        || path.starts_with("/w/")
        || path.starts_with("/p/")
        || path.starts_with("/f/")
        || path.starts_with("/d/")
        || path.starts_with("/u/")
        || path.starts_with("/l/");
    if public {
        return next.run(request).await;
    }
    if path == "/view" || path.starts_with("/view/") {
        let secret = cookie(request.headers(), VIEW_COOKIE);
        let share = secret.and_then(|secret| web.share_of(secret, now));
        let Some(share) = share else {
            if path == "/view" {
                return Html(no_view_page(secret.map(|s| web.expired_at(s, now)))).into_response();
            }
            return refused(StatusCode::UNAUTHORIZED, "this link is no longer valid");
        };
        if path == "/view" {
            web.saw(&share.id, request.headers(), now);
            web.note(ip, request.headers(), &format!("link:{}", share.id), "view");
        } else if web.state_of(&share, now) != "live" {
            // Its server is another machine now, or is gone: nothing of it
            // reaches this client until the administrator confirms.
            return (
                StatusCode::CONFLICT,
                Json(json!({"ok": false, "paused": true, "error": "this link is paused: its server changed, and its owner must confirm it"})),
            )
                .into_response();
        }
        request.extensions_mut().insert(Visitor::Client(share));
        return next.run(request).await;
    }
    let Some(key) = web.admin_session(request.headers(), now) else {
        if method == Method::GET && PAGES.contains(&path.as_str()) {
            // Back to the page asked for once signed in (0.4.8).
            let to = match path.as_str() {
                "/" => "/login".to_string(),
                page => format!("/login?to={page}"),
            };
            return Redirect::to(&to).into_response();
        }
        return refused(
            StatusCode::UNAUTHORIZED,
            "sign in with the credential at /login",
        );
    };
    if (method == Method::GET && PAGES.contains(&path.as_str())) || method == Method::POST {
        let what = if method == Method::POST {
            format!("POST {path}")
        } else {
            format!("GET {path}")
        };
        let target;
        (request, target) = target_of(&web.monitor, request).await;
        web.note_on(ip, request.headers(), "admin", &what, target.as_deref());
    }
    request.extensions_mut().insert(Visitor::Admin(key));
    next.run(request).await
}

/// The administrator's pages: a stranger is sent to sign in and back.
const PAGES: [&str; 7] = [
    "/", "/web", "/secrets", "/beats", "/guides", "/apps", "/share",
];

const JS: &str = "text/javascript; charset=utf-8";

fn lang_of(headers: &HeaderMap) -> &'static str {
    let accept = headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if accept.trim_start().to_ascii_lowercase().starts_with("pt") {
        "pt"
    } else {
        "en"
    }
}

fn message_page(en: &str, pt: &str) -> String {
    monitor::shell(
        "en",
        "shutup-and-run",
        "",
        &format!("<main class=\"card narrow\"><p>{en}</p><p lang=\"pt-BR\">{pt}</p></main>"),
    )
}

async fn login_page(headers: HeaderMap) -> Html<String> {
    Html(monitor::shell(
        lang_of(&headers),
        "ShuR monitor",
        "/login.js",
        include_str!("monitor/web/login.html"),
    ))
}

async fn view_page(headers: HeaderMap) -> Html<String> {
    Html(monitor::shell(
        lang_of(&headers),
        "shutup-and-run",
        "/view.js",
        include_str!("monitor/web/view.html"),
    ))
}

async fn web_page(headers: HeaderMap) -> Html<String> {
    let lang = if crate::hints::lang() == crate::hints::Lang::Pt {
        "pt"
    } else {
        lang_of(&headers)
    };
    Html(monitor::shell(
        lang,
        "ShuR monitor: links",
        "/web.js",
        include_str!("monitor/web/web.html"),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginForm {
    credential: String,
}

async fn login(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<LoginForm>,
) -> Response {
    let now = crate::status::now_unix();
    let Some(current) = read_admin(&web.dir) else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "no credential yet: run `shutup-and-run monitor web-credential` where the panel runs",
        );
    };
    // The credential is 256 random bits: the wait slows nobody's guess
    // that matters, so it never holds the right one (issue #100). It only
    // answers the wrong ones with 429 and keeps them out of the count.
    if !same_hash(&sha256_hex(form.credential.trim()), &current) {
        if let Some(left) = web.waiting(ip, now) {
            if let Some(what) = web.blocked_line(ip, "login_blocked") {
                web.note(ip, &headers, "admin", &what);
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, left.to_string())],
                Json(json!({"ok": false, "error": "too many wrong attempts from this address: wait"})),
            )
                .into_response();
        }
        web.failed(ip, now);
        web.note(ip, &headers, "admin", "login_refused");
        return refused(StatusCode::UNAUTHORIZED, "wrong credential");
    }
    let Ok(cookie_value) = random_hex(32) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    {
        let mut sessions = web.sessions.lock().expect("sessions");
        sessions.retain(|_, s| s.until > now && same_hash(&s.credential, &current));
        if sessions.len() >= MAX_SESSIONS {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, s)| s.until)
                .map(|(k, _)| k.clone())
            {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            sha256_hex(&cookie_value),
            Session {
                credential: current,
                until: now + SESSION_SECS,
            },
        );
    }
    web.keep_sessions();
    web.note(ip, &headers, "admin", "login");
    (
        [(
            header::SET_COOKIE,
            set_cookie(ADMIN_COOKIE, &cookie_value, SESSION_SECS),
        )],
        Json(json!({"ok": true})),
    )
        .into_response()
}

async fn logout(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
) -> Response {
    if let Some(value) = cookie(&headers, ADMIN_COOKIE) {
        web.sessions
            .lock()
            .expect("sessions")
            .remove(&sha256_hex(value));
        web.keep_sessions();
        web.screens_moved();
    }
    web.note(ip, &headers, "admin", "logout");
    (
        [(header::SET_COOKIE, set_cookie(ADMIN_COOKIE, "", 0))],
        Json(json!({"ok": true})),
    )
        .into_response()
}

/// `/v/SECRET`: the link becomes a cookie, and the address bar loses it.
async fn open_link(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    // A link that ran out says when (0.2.62): it is not a guess.
    if let Some(at) = web.expired_at(&secret, now) {
        web.note(ip, &headers, "link", "link_expired");
        return (StatusCode::NOT_FOUND, Html(no_view_page(Some(Some(at))))).into_response();
    }
    let Some(share) = web.share_of(&secret, now) else {
        // A valid link opens even while its address waits, as the
        // credential does: only the wrong ones wait.
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "link_blocked") {
                web.note(ip, &headers, "link", &what);
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Html(message_page(
                    "Too many wrong links from this address. Try again later.",
                    "Muitos links errados deste endereço. Tente mais tarde.",
                )),
            )
                .into_response();
        }
        web.failed(ip, now);
        web.note(ip, &headers, "link", "link_refused");
        return (
            StatusCode::NOT_FOUND,
            Html(message_page(
                "This link is no longer valid. Ask for a new one.",
                "Este link não vale mais. Peça um novo.",
            )),
        )
            .into_response();
    };
    // A paused link still opens its page, which says so: the log says it
    // too, so the owner knows the client came (0.2.58).
    let what = match web.state_of(&share, now) {
        "paused" => "link_opened_paused",
        _ => "link_opened",
    };
    web.note(ip, &headers, &format!("link:{}", share.id), what);
    let max_age = share.expires.map_or(400 * 86_400, |at| (at - now).max(0));
    // Not a redirect (0.2.62): a link tapped in a chat app starts on
    // another site, and a browser sends no `SameSite=Strict` cookie on any
    // step of a redirect that started there, so `/view` saw no cookie and
    // said the link was no longer valid. This page goes on to `/view` by
    // itself, a navigation of this site, and the cookie goes with it.
    (
        StatusCode::OK,
        [
            (
                header::SET_COOKIE,
                set_cookie(VIEW_COOKIE, &secret, max_age),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Html(HOP_PAGE),
    )
        .into_response()
}

/// The step from `/v/SECRET` to `/view`, a navigation of this site. Its
/// link is for a browser that does not follow the refresh.
const HOP_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta http-equiv=\"refresh\" content=\"0;url=/view\"><title>shutup-and-run</title></head>\
<body><p><a href=\"/view\">Open / Abrir</a></p></body></html>";

/// `/view` with no valid link: no cookie at all (another browser, an app's
/// own browser, `/view` typed), or the cookie of a link that ran out, or
/// one that was revoked or replaced.
fn no_view_page(link: Option<Option<i64>>) -> String {
    match link {
        None => message_page(
            "This page opens from the link you received, in this same browser. Tap that link again. \
             If it opened inside an app (WhatsApp, Telegram, Instagram, e-mail), use its menu, \
             Open in browser, and tap the link again there.",
            "Esta página abre pelo link que você recebeu, neste mesmo navegador. Toque nele de novo. \
             Se abriu dentro de um app (WhatsApp, Telegram, Instagram, e-mail), use o menu dele, \
             Abrir no navegador, e toque no link de novo lá.",
        ),
        Some(Some(at)) => {
            let day = crate::analysis::date_of(crate::analysis::day_of(at));
            message_page(
                &format!("This link expired on {day} (UTC). Ask for a new one."),
                &format!("Este link venceu em {day} (UTC). Peça um novo."),
            )
        }
        Some(None) => message_page(
            "This link was revoked or replaced. Ask for a new one.",
            "Este link foi revogado ou trocado. Peça um novo.",
        ),
    }
}

async fn view_state(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
) -> Response {
    match visitor {
        Visitor::Client(share) => Json(web.client_state(&share)).into_response(),
        Visitor::Admin(_) => refused(StatusCode::UNAUTHORIZED, "a client's link only"),
    }
}

async fn view_log(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let Visitor::Client(share) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "a client's link only");
    };
    if !share.can.logs {
        return refused(StatusCode::FORBIDDEN, "this link does not show logs");
    }
    if !job_id_ok(&id) {
        return refused(StatusCode::BAD_REQUEST, "not a job id");
    }
    match web.client_log(&share, &id).await {
        Ok(value) => Json(value).into_response(),
        Err((status, error)) => refused(status, error),
    }
}

fn job_id_ok(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobId {
    id: String,
}

/// A client's own job, running now, that its link may `act` on: the link
/// and the job's server; or the refusal.
fn client_job_of(
    web: &Web,
    visitor: Visitor,
    id: &str,
    allowed: impl Fn(&Can) -> bool,
    act: &str,
) -> Result<(Share, String), Box<Response>> {
    let Visitor::Client(share) = visitor else {
        return Err(Box::new(refused(
            StatusCode::UNAUTHORIZED,
            "a client's link only",
        )));
    };
    if !allowed(&share.can) {
        return Err(Box::new(refused(
            StatusCode::FORBIDDEN,
            format!("this link does not allow {act}"),
        )));
    }
    if !job_id_ok(id) {
        return Err(Box::new(refused(StatusCode::BAD_REQUEST, "not a job id")));
    }
    match web.job_of(&share, id) {
        Some(server) => Ok((share, server)),
        None => Err(Box::new(refused(
            StatusCode::NOT_FOUND,
            "this job is not running now",
        ))),
    }
}

/// `POST /view/api/screen`: a ticket to the job's screen, watched or with
/// control as the link allows.
async fn view_screen(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    headers: HeaderMap,
    Json(form): Json<JobId>,
) -> Response {
    let (share, server) = match client_job_of(&web, visitor, &form.id, |c| c.screen, "the screen") {
        Ok(found) => found,
        Err(answer) => return *answer,
    };
    if web.screens.is_none() {
        return no_screens();
    }
    if let Err(answer) = web
        .monitor
        .probe_screen(&server, &Shown::Job(form.id.clone()))
        .await
    {
        return *answer;
    }
    let grant = Grant {
        who: Who::Link(share.id.clone()),
        server,
        shown: Shown::Job(form.id.clone()),
        identity: String::new(),
        control: share.can.control,
    };
    match web.ticket(grant) {
        Ok(url) => {
            web.note(
                ip,
                &headers,
                &format!("link:{}", share.id),
                &format!("screen:{}", form.id),
            );
            Json(json!({"ok": true, "url": url, "control": share.can.control})).into_response()
        }
        Err(answer) => *answer,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepeatRef {
    #[serde(rename = "ref")]
    key: String,
}

/// `POST /view/api/advance` (0.3.0): `POST /v1/repeats/{id}/run` when
/// the link allows it, for a repeat the last reading lists, the link shows
/// and that is not running: its wait ends and it is owed the
/// next slot. Nothing that runs is stopped.
async fn view_advance(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    headers: HeaderMap,
    Json(form): Json<RepeatRef>,
) -> Response {
    let Visitor::Client(share) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "a client's link only");
    };
    if !share.can.advance {
        return refused(
            StatusCode::FORBIDDEN,
            "this link does not allow starting a repeat early",
        );
    }
    let Some((server, repeat)) = web.repeat_of(&share, &form.key) else {
        return refused(StatusCode::NOT_FOUND, "no such repeat");
    };
    if matches!(repeat["state"].as_str(), Some("running" | "ended")) {
        return refused(StatusCode::CONFLICT, "it is running now");
    }
    let id = repeat["id"].as_str().unwrap_or_default();
    web.note(
        ip,
        &headers,
        &format!("link:{}", share.id),
        &format!("advance:{}", form.key),
    );
    let status = web.monitor.run_repeat_now(&server, id).await;
    if (200..300).contains(&status) {
        Json(json!({"ok": true})).into_response()
    } else {
        // The server's words are the administrator's: the client gets the
        // status only.
        refused(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            "the server did not start it early",
        )
    }
}

/// `POST /view/api/cancel`: `DELETE /v1/jobs/{id}` on the link's server,
/// when the link allows it.
async fn view_cancel(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    headers: HeaderMap,
    Json(form): Json<JobId>,
) -> Response {
    let (share, server) = match client_job_of(&web, visitor, &form.id, |c| c.cancel, "cancelling") {
        Ok(found) => found,
        Err(answer) => return *answer,
    };
    web.note(
        ip,
        &headers,
        &format!("link:{}", share.id),
        &format!("cancel:{}", form.id),
    );
    let answer = web.monitor.cancel_job(&server, &form.id).await;
    if answer.status().is_success() {
        Json(json!({"ok": true})).into_response()
    } else {
        // The server's words are the administrator's: the client gets the
        // status only.
        refused(answer.status(), "the server did not cancel the job")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenForm {
    name: String,
    id: String,
}

/// `POST /api/screen` on the panel: the administrator's Take control, on
/// the screens' name, with the mouse and the keyboard.
async fn admin_screen(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    Json(form): Json<ScreenForm>,
) -> Response {
    let Visitor::Admin(key) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "the administrator only");
    };
    if web.screens.is_none() {
        return no_screens();
    }
    if let Err(answer) = web
        .monitor
        .probe_screen(&form.name, &Shown::Job(form.id.clone()))
        .await
    {
        return *answer;
    }
    let grant = Grant {
        who: Who::Admin(key),
        server: form.name,
        shown: Shown::Job(form.id),
        identity: String::new(),
        control: true,
    };
    match web.ticket(grant) {
        Ok(url) => Json(json!({"ok": true, "url": url})).into_response(),
        Err(answer) => *answer,
    }
}

async fn list_shares(State(web): State<Arc<Web>>) -> Response {
    let now = crate::status::now_unix();
    // Cloned first: the state reads the monitor's list, and the monitor
    // reads the links while it holds it (lock order: list, then links).
    let shares = web.shares.lock().expect("shares").clone();
    let seen = web.seen.lock().expect("seen").clone();
    let shares: Vec<Value> = shares
        .iter()
        .map(|s| {
            let mut public = s.public(now, web.state_of(s, now));
            if let Some((at, phone)) = seen.get(&s.id) {
                public["seen"] = json!({"at": at, "phone": phone});
            }
            public
        })
        .collect();
    Json(json!({"ok": true, "shares": shares, "servers": web.monitor.server_names(), "access_days": ACCESS_DAYS, "screen": web.screens.is_some()}))
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewShare {
    /// One server, whole; or none and `prefixes` or `client` (0.4.3).
    #[serde(default)]
    server: String,
    #[serde(default)]
    prefixes: Vec<String>,
    #[serde(default)]
    client: String,
    #[serde(default)]
    label: String,
    /// 0: until rotated or revoked.
    #[serde(default)]
    days: u32,
    #[serde(default)]
    can: Can,
}

fn label_ok(label: &str) -> bool {
    label.chars().count() <= 60 && !label.chars().any(char::is_control)
}

async fn new_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<NewShare>,
) -> Response {
    let names = scope::Names {
        prefixes: form.prefixes,
        client: form.client,
    };
    let (names, bound) = if !form.server.is_empty() {
        if names != scope::Names::default() {
            return refused(StatusCode::BAD_REQUEST, "a server or names, not both");
        }
        let Some(bound) = web.monitor.server_identity(&form.server) else {
            return refused(
                StatusCode::NOT_FOUND,
                format!("no server named {:?}", form.server),
            );
        };
        (names, bound)
    } else {
        match names.checked() {
            Ok(names) => (names, String::new()),
            Err(e) => return refused(StatusCode::BAD_REQUEST, e),
        }
    };
    // The client's name is what the client sees as the title: without it
    // the view would show the server's own name (0.2.58).
    let label = form.label.trim().to_string();
    if label.is_empty() || !label_ok(&label) || form.days > 3650 {
        return refused(
            StatusCode::BAD_REQUEST,
            "the client's name (1 to 60 characters), and 0 to 3650 days",
        );
    }
    let (Ok(id), Ok(secret)) = (random_hex(4), random_hex(32)) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    let now = crate::status::now_unix();
    let share = Share {
        id: id.clone(),
        server: form.server,
        prefixes: names.prefixes,
        client: names.client,
        label,
        sha256: sha256_hex(&secret),
        created: now,
        rotated: None,
        expires: (form.days > 0).then(|| now + i64::from(form.days) * 86_400),
        can: form.can.normal(),
        bound,
    };
    let mut shares = web.shares.lock().expect("shares");
    if shares.len() >= MAX_SHARES {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("at most {MAX_SHARES} links"),
        );
    }
    let mut next = shares.clone();
    next.push(share.clone());
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.note(ip, &headers, "admin", &format!("link_new:{id}"));
    Json(json!({"ok": true, "share": share.public(now, "live"), "path": format!("/v/{secret}")}))
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareId {
    id: String,
}

async fn rotate_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ShareId>,
) -> Response {
    let Ok(secret) = random_hex(32) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    let now = crate::status::now_unix();
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id) else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    share.sha256 = sha256_hex(&secret);
    share.rotated = Some(now);
    let changed = share.clone();
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    let public = changed.public(now, web.state_of(&changed, now));
    web.screens_moved();
    web.note(ip, &headers, "admin", &format!("link_rotated:{}", form.id));
    Json(json!({"ok": true, "share": public, "path": format!("/v/{secret}")})).into_response()
}

/// `POST /api/web/shares/confirm`: a paused link is bound to the server
/// its name names now, after the administrator saw which address that is.
async fn confirm_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ShareId>,
) -> Response {
    let now = crate::status::now_unix();
    let Some(server) = web
        .shares
        .lock()
        .expect("shares")
        .iter()
        .find(|s| s.id == form.id)
        .map(|s| s.server.clone())
    else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    let Some(identity) = web.monitor.server_identity(&server) else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {server:?} now: revoke the link, or add the server again"),
        );
    };
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id) else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    share.bound = identity;
    let changed = share.clone();
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.screens_moved();
    web.note(
        ip,
        &headers,
        "admin",
        &format!("link_confirmed:{}", form.id),
    );
    let public = changed.public(now, web.state_of(&changed, now));
    Json(json!({"ok": true, "share": public})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerName {
    server: String,
}

/// `POST /api/web/shares/revoke-server`: every link of one server, as when
/// its machine is replaced.
async fn revoke_server_shares(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ServerName>,
) -> Response {
    let mut shares = web.shares.lock().expect("shares");
    let next: Vec<Share> = shares
        .iter()
        .filter(|s| s.by_name() || s.server != form.server)
        .cloned()
        .collect();
    let revoked = shares.len() - next.len();
    if revoked > 0 {
        if let Err(e) = web.save_shares(&next) {
            return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        *shares = next;
    }
    drop(shares);
    if revoked > 0 {
        web.drop_client_agents();
        web.screens_moved();
        web.note(
            ip,
            &headers,
            "admin",
            &format!("links_revoked:{}:{revoked}", form.server),
        );
    }
    Json(json!({"ok": true, "revoked": revoked})).into_response()
}

async fn revoke_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ShareId>,
) -> Response {
    let mut shares = web.shares.lock().expect("shares");
    let next: Vec<Share> = shares.iter().filter(|s| s.id != form.id).cloned().collect();
    if next.len() == shares.len() {
        return refused(StatusCode::NOT_FOUND, "no such link");
    }
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.drop_client_agents();
    web.screens_moved();
    web.note(ip, &headers, "admin", &format!("link_revoked:{}", form.id));
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    id: String,
    can: Can,
}

/// `POST /api/web/shares/permissions`: what a link allows, from the
/// client's next request; a screen it no longer allows closes.
async fn share_permissions(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<Permissions>,
) -> Response {
    let now = crate::status::now_unix();
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id) else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    share.can = form.can.normal();
    let changed = share.clone();
    let can = share.can;
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    let public = changed.public(now, web.state_of(&changed, now));
    web.screens_moved();
    let flags: Vec<&str> = [
        ("logs", can.logs),
        ("screen", can.screen),
        ("control", can.control),
        ("cancel", can.cancel),
        ("upcoming", can.upcoming),
        ("advance", can.advance),
        ("rerun", can.rerun),
    ]
    .iter()
    .filter(|(_, on)| *on)
    .map(|(name, _)| *name)
    .collect();
    web.note(
        ip,
        &headers,
        "admin",
        &format!("link_permissions:{}:{}", form.id, flags.join("+")),
    );
    Json(json!({"ok": true, "share": public})).into_response()
}

/// A line of the access log that changed something or let someone in, and
/// not one that only looked (0.4.8).
fn acted(entry: &Value) -> bool {
    const LOOKS: [&str; 24] = [
        "/api/automations/validate",
        "/api/cron",
        "/api/ended",
        "/api/env/check",
        "/api/env/result",
        "/api/files",
        "/api/files/list",
        "/api/files/settings",
        "/api/fingerprint",
        "/api/images/state",
        "/api/log",
        "/api/outputs",
        "/api/permissions",
        "/api/repeats/check",
        "/api/repeats/environment",
        "/api/reuse",
        "/api/scripts",
        "/api/servers/retry",
        "/api/web/shares/preview",
        "view",
        "link_opened",
        "link_opened_paused",
        "analysis_opened",
        "beats_link_opened",
    ];
    let what = entry["what"].as_str().unwrap_or("");
    let said = entry["target"].as_str().unwrap_or("");
    if what.starts_with("GET ") || what.starts_with("watch_") {
        return false;
    }
    if let Some(call) = what.strip_prefix("mcp:") {
        return mcp::acts(call);
    }
    if what.starts_with("run:") || what.starts_with("run_cancel:") {
        return true;
    }
    let path = what.strip_prefix("POST ").unwrap_or(what);
    match path {
        "/api/import" => !said.split(" · ").any(|s| s == "preview"),
        // Opening one to edit it, and saving it, are the same route.
        "/api/automations/manage" => said.split(" · ").any(|s| s == "edit"),
        path => !LOOKS.contains(&path),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccessQuery {
    /// `actions`: without the pages and links opened, and what only read.
    only: Option<String>,
}

async fn access_log(State(web): State<Arc<Web>>, Query(query): Query<AccessQuery>) -> Response {
    let entries = web.access_page(false);
    let wrong = wrong_by_address(&entries, crate::status::now_unix() - 86_400);
    let entries = match query.only.as_deref() {
        Some("actions") => web.access_page(true),
        _ => entries,
    };
    Json(json!({"ok": true, "days": ACCESS_DAYS, "entries": entries, "wrong": wrong}))
        .into_response()
}

/// Wrong credentials, links and tickets since `since`, by address, most
/// first: what the administrator reads to decide (nothing is banned). A
/// `*_blocked xN` line says N tries were answered `429` in its window.
fn wrong_by_address(entries: &[Value], since: i64) -> Vec<Value> {
    let mut by: HashMap<String, (u64, u64, i64)> = HashMap::new();
    for e in entries {
        let (Some(ip), Some(what), Some(at)) =
            (e["ip"].as_str(), e["what"].as_str(), e["at"].as_i64())
        else {
            continue;
        };
        if at < since {
            continue;
        }
        let (kind, n) = what.split_once(" x").unwrap_or((what, "1"));
        let n: u64 = n.parse().unwrap_or(1);
        let entry = by.entry(ip.to_string()).or_insert((0, 0, at));
        if kind.ends_with("_refused") {
            entry.0 += 1;
        } else if kind.ends_with("_blocked") {
            entry.1 = entry.1.max(n);
        } else {
            continue;
        }
        entry.2 = entry.2.max(at);
    }
    let mut out: Vec<(String, u64, u64, i64)> = by
        .into_iter()
        .filter(|(_, (refused, blocked, _))| refused + blocked > 0)
        .map(|(ip, (refused, blocked, last))| (ip, refused, blocked, last))
        .collect();
    out.sort_by(|a, b| (b.1 + b.2).cmp(&(a.1 + a.2)).then(b.3.cmp(&a.3)));
    out.into_iter()
        .take(10)
        .map(|(ip, refused, blocked, last)| json!({"ip": ip, "refused": refused, "blocked": blocked, "last": last}))
        .collect()
}

// ---------------------------------------------------------------------------
// The daily analysis link (0.2.58)
//
// `GET /a/SECRET`: a JSON for a diagnosis, made by `crate::analysis` from
// what the panel already reads. Public, like a client's link: the secret
// changes every day, and every try, right or wrong, is in the access log.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalysisQuery {
    /// Ended jobs per server, read for this answer: 0 takes the page's
    /// last reading only.
    ended: Option<usize>,
    compact: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalysisSwitch {
    on: bool,
}

impl Web {
    /// The key, unless the link is off.
    fn analysis_key(&self) -> Option<String> {
        let file = self.analysis.lock().expect("analysis");
        (!file.off).then(|| file.key.clone())
    }

    /// What `/web` shows of the link: today's path while it is on.
    fn analysis_public(&self, now: i64) -> Value {
        let file = self.analysis.lock().expect("analysis").clone();
        let day = crate::analysis::day_of(now);
        json!({
            "ok": true,
            "on": !file.off,
            "path": (!file.off).then(|| format!("/a/{}", crate::analysis::secret_of(file.key.as_bytes(), day))),
            "date": crate::analysis::date_of(day),
            "rotates_at": (day + 1) * 86_400,
            "grace_secs": crate::analysis::GRACE_SECS,
            "since": file.since,
            "ended_default": crate::analysis::ENDED_DEFAULT,
            "ended_max": crate::analysis::ENDED_MAX,
        })
    }

    fn save_analysis(&self, file: AnalysisFile) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())? + "\n";
        write_private(&self.dir, ANALYSIS_FILE, &text)?;
        *self.analysis.lock().expect("analysis") = file;
        for cache in &self.analysis_cache {
            *cache.lock().expect("analysis cache") = None;
        }
        Ok(())
    }

    /// The answer, from the cache while it is fresh.
    async fn analysis_body(&self, key: &str, ended: usize, now: i64, compact: bool) -> String {
        let cache = &self.analysis_cache[usize::from(compact)];
        let cached = format!(
            "{}|{}|{ended}",
            sha256_hex(key),
            crate::analysis::day_of(now)
        );
        if let Some((k, at, body)) = &*cache.lock().expect("analysis cache") {
            if *k == cached && at.elapsed() < ANALYSIS_CACHE {
                return body.clone();
            }
        }
        let body = self.analysis(key, ended, now, compact).await.to_string();
        *cache.lock().expect("analysis cache") = Some((cached, Instant::now(), body.clone()));
        body
    }

    async fn analysis(&self, key: &str, ended: usize, now: i64, compact: bool) -> Value {
        use crate::analysis;
        let p = analysis::Pseudo::new(key.as_bytes());
        let state = self.monitor.analysis_state();
        let servers: Vec<Value> = state["servers"].as_array().cloned().unwrap_or_default();
        let path = format!("/v1/jobs?state=ended&limit={ended}");
        let reads = futures_util::future::join_all(servers.iter().map(|s| {
            let name = s["name"].as_str().unwrap_or("").to_string();
            let skip = ended == 0 || s["stopped"] == true;
            let path = path.clone();
            async move {
                if skip {
                    return None;
                }
                match self.monitor.get_json(&name, &path).await {
                    Ok((200, body)) if body["jobs"].is_array() => Some(body),
                    _ => None,
                }
            }
        }))
        .await;
        let servers: Vec<Value> = servers
            .iter()
            .zip(&reads)
            .map(|(s, read)| {
                let mut row = analysis::server(&p, s, read.as_ref());
                row["last_success_age_secs"] =
                    json!(s["ok_at"].as_i64().map(|at| (now - at).max(0)));
                row["ended"]["available"] = json!(read.is_some() || s["ended"]["jobs"].is_array());
                row["ended"]["stale"] = json!(
                    read.is_none()
                        && ((ended > 0 && s["ended_unsupported"] != true)
                            || (s["ended_failed"] == true && s["ended_unsupported"] != true)
                            || row["stale"] == true
                            || !s["code"].is_null())
                );
                row
            })
            .collect();
        let relays: Vec<Value> = state["relays"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| analysis::relay(&p, r))
            .collect();

        // Links: counted by where they stand and what they allow.
        let shares = self.shares.lock().expect("shares").clone();
        let mut states = std::collections::BTreeMap::<&str, u64>::new();
        let mut can = std::collections::BTreeMap::<&str, u64>::new();
        for share in &shares {
            *states.entry(self.state_of(share, now)).or_default() += 1;
            for (name, on) in [
                ("logs", share.can.logs),
                ("screen", share.can.screen),
                ("control", share.can.control),
                ("cancel", share.can.cancel),
                ("upcoming", share.can.upcoming),
                ("advance", share.can.advance),
            ] {
                if on {
                    *can.entry(name).or_default() += 1;
                }
            }
        }
        let expiring = shares
            .iter()
            .filter(|s| {
                s.expires
                    .is_some_and(|at| at > now && at <= now + 7 * 86_400)
            })
            .count();
        let since = now - 86_400;
        let entries = self.access_tail();
        let wrong: std::collections::HashSet<&str> = entries
            .iter()
            .filter(|e| e["at"].as_i64() >= Some(since))
            .filter(|e| {
                let what = e["what"].as_str().unwrap_or("");
                let what = what.split(' ').next().unwrap_or(what);
                what.ends_with("_refused") || what.ends_with("_blocked")
            })
            .filter_map(|e| e["ip"].as_str())
            .collect();
        let (findings, base) = self.monitor.observed();
        let (beats, mut panel) = {
            let beats = self.beats.lock().expect("beats");
            (beats.counts(now), beats.findings(now))
        };
        panel.extend(crate::observe::panel(&entries, now));
        let observation = analysis::observation(&p, &findings, &panel, &base);
        let report = crate::monitor::automation::summary(&state);
        let summary = analysis::overview(&report, &observation, &servers);
        let quality = json!({
            "partial":report["data_quality"]["complete"]!=true || servers.iter().any(|s| s["ended"]["stale"]==true),
            "cache_ttl_secs":ANALYSIS_CACHE.as_secs(),"stale_after_secs":crate::monitor::STALE_SECS
        });
        if compact {
            return json!({"generated_at":now,"summary":summary,"data_quality":quality,
                "servers":servers.iter().map(analysis::compact_server).collect::<Vec<_>>(),
                "findings":observation["findings"]});
        }
        json!({
            "summary":summary,"data_quality":quality,
            "about": analysis::ABOUT,
            "generated_at": now,
            "date": analysis::date_of(analysis::day_of(now)),
            "version": env!("CARGO_PKG_VERSION"),
            "panel": {
                "started_at": self.started,
                "poll_secs": state["poll_secs"],
                "history_secs": state["history_secs"],
                "screens": self.screens.is_some(),
                "values": state["kv"].as_array().map_or(0, Vec::len),
                "templates": state["templates"].as_array().map_or(0, Vec::len),
                "links": {
                    "total": shares.len(),
                    "by_state": states,
                    "allowing": can,
                    "expiring_in_7_days": expiring,
                },
                "access_24h": analysis::access_counts(&entries, since),
                "wrong_addresses_24h": wrong.len(),
                "beats": beats,
            },
            "servers": servers,
            "relays": relays,
            "observation": observation,
        })
    }
}

/// `/a/SECRET`: today's analysis (or the day before's, for its first hour).
async fn open_analysis(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
    axum::extract::Query(query): axum::extract::Query<AnalysisQuery>,
) -> Response {
    let now = crate::status::now_unix();
    let key = web.analysis_key().filter(|key| {
        secret.len() == 64
            && crate::analysis::secrets_at(key.as_bytes(), now)
                .iter()
                .any(|s| same_hash(s, &secret))
    });
    let Some(key) = key else {
        // As a client's link: a right one opens even while its address
        // waits; only the wrong ones wait.
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "analysis_blocked") {
                web.note(ip, &headers, "analysis", &what);
            }
            return refused(
                StatusCode::TOO_MANY_REQUESTS,
                "too many wrong links from this address: try again later",
            );
        }
        web.failed(ip, now);
        web.note(ip, &headers, "analysis", "analysis_refused");
        return refused(
            StatusCode::NOT_FOUND,
            "this analysis link is not valid: copy today's from /web",
        );
    };
    let ended = query
        .ended
        .unwrap_or(crate::analysis::ENDED_DEFAULT)
        .min(crate::analysis::ENDED_MAX);
    web.note(ip, &headers, "analysis", "analysis_opened");
    let compact = query.compact == Some(1);
    let body = web
        .analysis_body(&key, if compact { 0 } else { ended }, now, compact)
        .await;
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::HeaderName::from_static("x-robots-tag"),
                "noindex, nofollow",
            ),
        ],
        body,
    )
        .into_response()
}

async fn analysis_info(State(web): State<Arc<Web>>) -> Response {
    Json(web.analysis_public(crate::status::now_unix())).into_response()
}

/// On or off. Off, every link of it is refused, today's included.
async fn analysis_switch(
    State(web): State<Arc<Web>>,
    Json(form): Json<AnalysisSwitch>,
) -> Response {
    let mut file = web.analysis.lock().expect("analysis").clone();
    file.off = !form.on;
    if let Err(e) = web.save_analysis(file) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(web.analysis_public(crate::status::now_unix())).into_response()
}

/// A new key: today's link and the day before's stop now, and the
/// pseudonyms change.
async fn analysis_rotate(State(web): State<Arc<Web>>) -> Response {
    let now = crate::status::now_unix();
    let off = web.analysis.lock().expect("analysis").off;
    let file = match AnalysisFile::new(now) {
        Ok(file) => AnalysisFile { off, ..file },
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    if let Err(e) = web.save_analysis(file) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(web.analysis_public(now)).into_response()
}

// ---------------------------------------------------------------------------
// Signs of life (0.2.65, `crate::beats`)
//
// `/beat` is public: a script elsewhere sends its name, its machine's and,
// if it likes, an event, a count and whether it went well, in the query,
// a JSON body or a form. Its limits are its only gate. `/beats` shows them
// to the administrator, with the sender's address; `/b/SECRET`, off until
// the administrator turns it on, gives them by name, without addresses, to
// the owner's n8n or AI.

impl Web {
    /// Forgets what was not heard for `beats::PURGE_DAYS` and writes the
    /// file when it is due (or now, with `force`).
    fn keep_beats(&self, now: i64, force: bool) {
        let mut beats = self.beats.lock().expect("beats");
        let purged = beats.purge(now);
        if purged > 0 {
            tracing::info!(
                "web panel: {purged} scripts not heard for {} days forgotten",
                crate::beats::PURGE_DAYS
            );
        }
        if let Err(e) = beats.save(now, force) {
            tracing::warn!("web panel: {e}");
        }
    }

    fn beats_link_public(&self) -> Value {
        let link = self.beats_link.lock().expect("beats link").clone();
        let on = !link.off && !link.secret.is_empty();
        json!({
            "on": on,
            "path": on.then(|| format!("/b/{}", link.secret)),
            "since": link.since,
        })
    }

    fn save_beats_link(&self, link: BeatsLink) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&link).map_err(|e| e.to_string())? + "\n";
        write_private(&self.dir, BEATS_LINK_FILE, &text)?;
        *self.beats_link.lock().expect("beats link") = link;
        Ok(())
    }
}

fn beat_refused(refusal: &crate::beats::Refused) -> Response {
    use crate::beats::Refused;
    let status = match refusal {
        Refused::Full => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::TOO_MANY_REQUESTS,
    };
    let mut response = refused(status, refusal.reason());
    if let Some(secs) = refusal.retry_after() {
        if let Ok(value) = HeaderValue::from_str(&secs.max(1).to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

/// The fields of a sign: the query's, then the body's (JSON or a form).
fn beat_fields(query: Option<&str>, body: &[u8]) -> Result<Vec<(String, String)>, String> {
    let mut fields: Vec<(String, String)> = match query {
        Some(q) => {
            serde_urlencoded::from_str(q).map_err(|_| "the query does not read".to_string())?
        }
        None => Vec::new(),
    };
    let text = body.trim_ascii();
    if text.starts_with(b"{") {
        fields.extend(crate::beats::json_fields(text)?);
    } else if !text.is_empty() {
        let form: Vec<(String, String)> = serde_urlencoded::from_bytes(text)
            .map_err(|_| "the body is neither JSON nor a form".to_string())?;
        fields.extend(form);
    }
    Ok(fields)
}

/// `GET` or `POST /beat`: one sign of life.
async fn take_beat(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> Response {
    let now = crate::status::now_unix();
    let admitted = {
        let mut beats = web.beats.lock().expect("beats");
        beats
            .admit(ip, now)
            .map_err(|refusal| (beats.first_refusal(ip), refusal))
    };
    if let Err((first, refusal)) = admitted {
        // Once per address and minute: a flood does not fill the log.
        if first {
            web.note(ip, &headers, "beat", "beat_limited");
        }
        return beat_refused(&refusal);
    }
    let beat = match beat_fields(uri.query(), &body).and_then(|f| crate::beats::parse(&f)) {
        Ok(beat) => beat,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let taken = web.beats.lock().expect("beats").take(ip, &beat, now);
    match taken {
        Ok(new) => {
            if new {
                web.note(
                    ip,
                    &headers,
                    "beat",
                    &format!("beat_new {} ({})", beat.script, beat.machine),
                );
            }
            (
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                "ok\n",
            )
                .into_response()
        }
        Err(refusal) => beat_refused(&refusal),
    }
}

async fn beats_page(headers: HeaderMap) -> Html<String> {
    let lang = if crate::hints::lang() == crate::hints::Lang::Pt {
        "pt"
    } else {
        lang_of(&headers)
    };
    Html(monitor::shell(
        lang,
        "ShuR monitor: signs of life",
        "/beats.js",
        include_str!("monitor/web/beats.html"),
    ))
}

async fn beats_list(State(web): State<Arc<Web>>) -> Response {
    use crate::beats;
    let now = crate::status::now_unix();
    let list = web.beats.lock().expect("beats").list(now, true);
    Json(json!({
        "ok": true,
        "now": now,
        "beats": list,
        "link": web.beats_link_public(),
        "limits": {
            "purge_days": beats::PURGE_DAYS,
            "max_sources": beats::MAX_SOURCES,
            "per_minute": beats::PER_MINUTE,
            "new_per_hour": beats::NEW_PER_HOUR,
            "min_gap_secs": beats::MIN_GAP_SECS,
            "recent": beats::RECENT,
        },
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BeatName {
    script: String,
    machine: String,
}

async fn beats_remove(State(web): State<Arc<Web>>, Json(form): Json<BeatName>) -> Response {
    let removed = web
        .beats
        .lock()
        .expect("beats")
        .remove(&form.script, &form.machine);
    web.keep_beats(crate::status::now_unix(), true);
    Json(json!({"ok": true, "removed": removed})).into_response()
}

/// On (a secret made the first time) or off.
async fn beats_link_switch(
    State(web): State<Arc<Web>>,
    Json(form): Json<AnalysisSwitch>,
) -> Response {
    let mut link = web.beats_link.lock().expect("beats link").clone();
    if form.on && link.secret.is_empty() {
        match random_hex(32) {
            Ok(secret) => link.secret = secret,
            Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
        link.since = crate::status::now_unix();
    }
    link.off = !form.on;
    if let Err(e) = web.save_beats_link(link) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({"ok": true, "link": web.beats_link_public()})).into_response()
}

/// A new secret: the old link stops now.
async fn beats_link_rotate(State(web): State<Arc<Web>>) -> Response {
    let off = web.beats_link.lock().expect("beats link").off;
    let secret = match random_hex(32) {
        Ok(secret) => secret,
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let link = BeatsLink {
        secret,
        off,
        since: crate::status::now_unix(),
    };
    if let Err(e) = web.save_beats_link(link) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({"ok": true, "link": web.beats_link_public()})).into_response()
}

/// `/b/SECRET`: every script's signs, by name, without addresses.
async fn open_beats(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let right = {
        let link = web.beats_link.lock().expect("beats link");
        !link.off && link.secret.len() == 64 && same_hash(&link.secret, &secret)
    };
    if !right {
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "beats_link_blocked") {
                web.note(ip, &headers, "beats", &what);
            }
            return refused(
                StatusCode::TOO_MANY_REQUESTS,
                "too many wrong links from this address: try again later",
            );
        }
        web.failed(ip, now);
        web.note(ip, &headers, "beats", "beats_link_refused");
        return refused(
            StatusCode::NOT_FOUND,
            "this beats link is not valid: copy it from /beats",
        );
    }
    web.note(ip, &headers, "beats", "beats_link_opened");
    let list = web.beats.lock().expect("beats").list(now, false);
    let body = json!({
        "about": BEATS_ABOUT,
        "generated_at": now,
        "version": env!("CARGO_PKG_VERSION"),
        "purge_days": crate::beats::PURGE_DAYS,
        "beats": list,
    });
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::HeaderName::from_static("x-robots-tag"),
                "noindex, nofollow",
            ),
        ],
        body.to_string(),
    )
        .into_response()
}

/// What the beats link's answer is, for whoever reads it (an n8n flow, an AI).
const BEATS_ABOUT: &str = "Signs of life of scripts on machines the owner of this shutup-and-run web panel follows. Each entry is one script on one machine: state (ok, late, silent, failed: its last sign said ok=false), first_at and last_at (Unix seconds), silent_secs (since its last sign), usual_secs (the median gap between its runs, null until learned from 3 gaps), events (per kind of event: the last at, count and ok, and how many were received), recent (its last 20 signs). Late is past 3 usual intervals and a minute; silent past 10 and at least an hour, or a week before an interval is learned. A script not heard for purge_days is forgotten. Signs come from a public route and can be sent by anyone who knows the panel's address: read them as reports, not as proof.";

// ---------------------------------------------------------------------------
// The screens' name (0.2.57)
//
// A second listener, behind a second name of the proxy (`--screen-url`):
// noVNC's page comes from the job's container, so it never shares the
// panel's origin, where its script could call the panel's routes with the
// visitor's cookie. The panel's page asks for a ticket (`/api/screen`,
// `/view/api/screen`) and opens `SCREEN_URL/t/TICKET`; the ticket, used
// once within a minute, becomes a screen of its own (`/x/ID/...`) bound to
// that browser by the screens' cookie. Every request of a screen asks
// again whether its session or its link still allows it and its job still
// runs; an open WebSocket asks on every change of links and sessions and
// every five seconds, and ends when not. A screen opened to watch goes
// through `crate::viewonly`: the job never gets its mouse or keyboard.

pub fn screen_router(web: Arc<Web>) -> Router {
    use axum::routing::get;
    Router::new()
        .route("/t/{ticket}", get(redeem))
        .route("/x/{id}/{*rest}", get(screen_pass))
        // The stylesheet and the texts of the desktop's page: no secret, and
        // no answer of the panel.
        .merge(monitor::assets())
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            web.clone(),
            screen_gate,
        ))
        .with_state(web)
}

async fn screen_gate(State(web): State<Arc<Web>>, mut request: Request, next: Next) -> Response {
    let Some(screens) = &web.screens else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !hosts(request.headers()).any(|h| h == screens.name.host) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if request.method() != Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let ip = web.client_ip(peer(&request), request.headers());
    request.extensions_mut().insert(ip);
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// noVNC's page for screen `id`, connected, scaled to the window; view
/// only unless it may control (the page's word; the proxy's is
/// `crate::viewonly`). The WebSocket's path lands on `/x/ID/websockify`
/// whether noVNC resolves it against the page or the root.
fn screen_viewer(id: &str, grant: &Grant) -> String {
    if grant.shown == Shown::Desktop {
        return desktop::viewer(id, &grant.server, grant.control);
    }
    let view_only = if grant.control { "" } else { "&view_only=1" };
    format!("/x/{id}/vnc.html?path=../../x/{id}/websockify&autoconnect=1&reconnect=1&resize=scale{view_only}")
}

/// `/t/TICKET`: the ticket, once, becomes a screen of this browser.
async fn redeem(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(ticket): UrlPath<String>,
) -> Response {
    let Some(screens) = &web.screens else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = crate::status::now_unix();
    let grant = (ticket.len() <= 128)
        .then(|| {
            screens
                .tickets
                .lock()
                .expect("tickets")
                .remove(&sha256_hex(&ticket))
        })
        .flatten()
        .filter(|(_, until)| *until > now)
        .map(|(grant, _)| grant)
        .filter(|grant| web.grant_ok(grant, now));
    let Some(grant) = grant else {
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "screen_blocked") {
                web.note(ip, &headers, "screen", &what);
            }
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
        web.failed(ip, now);
        web.note(ip, &headers, "screen", "screen_refused");
        return (
            StatusCode::NOT_FOUND,
            Html(message_page(
                "This screen's address was used already or is no longer valid. Open the screen again from the page.",
                "Este endereço de tela já foi usado ou não vale mais. Abra a tela de novo pela página.",
            )),
        )
            .into_response();
    };
    // The browser's screens' cookie, kept when it has one: `__Host-` means
    // only this name set it.
    let browser = match cookie(&headers, SCREEN_COOKIE)
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        Some(value) => value.to_string(),
        None => match random_hex(32) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
    };
    let Ok(id) = random_hex(16) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    {
        let mut sessions = screens.sessions.lock().expect("screens");
        sessions.retain(|_, s| s.until > now);
        if sessions.len() >= MAX_SCREENS {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, s)| s.until)
                .map(|(k, _)| k.clone())
            {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            id.clone(),
            ScreenSession {
                grant: grant.clone(),
                browser: sha256_hex(&browser),
                until: now + SCREEN_SECS,
            },
        );
    }
    let how = if grant.control { "control" } else { "watch" };
    web.note(
        ip,
        &headers,
        &grant.label(),
        &format!("screen_opened:{}/{}:{how}", grant.server, grant.what()),
    );
    let cookie = HeaderValue::from_str(&format!(
        "{SCREEN_COOKIE}={browser}; Path=/; Max-Age={SCREEN_SECS}; HttpOnly; Secure; SameSite=Lax"
    ))
    .expect("cookie");
    let Ok(location) = HeaderValue::from_str(&screen_viewer(&id, &grant)) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response()
}

/// `/x/ID/...`: that path of the job's screen, while it may stay open.
async fn screen_pass(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    UrlPath((id, rest)): UrlPath<(String, String)>,
    request: Request,
) -> Response {
    let Some(screens) = &web.screens else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = crate::status::now_unix();
    let browser = cookie(request.headers(), SCREEN_COOKIE).map(sha256_hex);
    let grant = screens
        .sessions
        .lock()
        .expect("screens")
        .get(&id)
        .filter(|s| s.until > now && browser.as_deref().is_some_and(|b| same_hash(b, &s.browser)))
        .map(|s| (s.grant.clone(), s.until));
    let Some((grant, until)) = grant.filter(|(g, _)| web.grant_ok(g, now)) else {
        return (
            StatusCode::NOT_FOUND,
            "This screen is closed: open it again from the page.",
        )
            .into_response();
    };
    let websocket = crate::screen::is_websocket(request.headers());
    if grant.shown == Shown::Desktop && !websocket {
        return desktop::file(request.headers(), &rest);
    }
    if websocket {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase);
        if origin.as_deref() != Some(screens.name.origin.as_str()) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    // The raw path, still percent-encoded, less `/x/ID`.
    let prefix = format!("/x/{id}");
    let path = request
        .uri()
        .path()
        .strip_prefix(&prefix)
        .unwrap_or("/")
        .to_string();
    if crate::apps::proxy::climbs(&path) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let close: Option<crate::screen::Until> = websocket.then(|| {
        // A watch link's screen is counted while its WebSocket lives.
        let counted = match &grant.who {
            Who::Watch(id) => Some(Watching::new(&web, id)),
            _ => None,
        };
        let asked = (grant.shown == Shown::Desktop).then(|| desktop::Asked {
            web: web.clone(),
            screen: id.clone(),
            server: grant.server.clone(),
            control: grant.control,
            ip,
            headers: request.headers().clone(),
            who: grant.label(),
        });
        let web = web.clone();
        let grant = grant.clone();
        let mut turn = web.screens.as_ref().map(|s| s.turn.subscribe());
        let stop: crate::screen::Until = Box::pin(async move {
            let _counted = counted;
            // First polled when the server has answered: a desktop is on
            // the page's list from then on, and the page may close it.
            let listed = asked.map(desktop::Asked::enter);
            loop {
                match turn.as_mut() {
                    Some(turn) => {
                        tokio::select! {
                            _ = turn.changed() => {}
                            _ = tokio::time::sleep(SCREEN_CHECK) => {}
                        }
                    }
                    None => tokio::time::sleep(SCREEN_CHECK).await,
                }
                let now = crate::status::now_unix();
                let closed = listed.as_ref().is_some_and(|l| !l.open());
                if now >= until || closed || !web.grant_ok(&grant, now) {
                    return;
                }
            }
        });
        stop
    });
    let view_only = (!grant.control).then(crate::viewonly::ViewOnly::new);
    web.monitor
        .screen_request(
            &grant.server,
            &grant.shown,
            &path,
            request,
            close,
            view_only,
        )
        .await
}

// ---------------------------------------------------------------------------
// The command

pub fn usage() -> &'static str {
    "\
shutup-and-run monitor web [--listen ADDRESS:PORT] [--dir DIR] [--trust LIST]
                           [--screen-url https://NAME] [--screen-listen ADDRESS:PORT]
    the monitor as a web panel, behind your reverse proxy (it speaks plain
    HTTP; TLS is the proxy's). The administrator signs in with the
    credential below; a client opens a link made on /web and sees the
    running jobs of one server, with what the link allows: logs, watching
    a screen, controlling it, cancelling. Every visit is kept 30 days in
    DIR/web-access.jsonl. --listen is 127.0.0.1:8789 unless given; --dir is
    the folder of monitor.json; --trust is who may set X-Forwarded-For:
    `private` (loopback and private networks, the default), `none`, or
    addresses and networks, comma-separated. --screen-url is the second
    name of your proxy for jobs' screens, never the panel's; its proxy goes
    to --screen-listen (127.0.0.1:8790 unless given). Without it, no screen.

shutup-and-run monitor web-credential [--dir DIR]
    a new administrator's credential, printed once here. Only its hash is
    kept; every open session ends."
}

pub async fn cli(args: &[String], credential: bool) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(
        args,
        &[
            "--listen",
            "--dir",
            "--trust",
            "--screen-url",
            "--screen-listen",
        ],
        &[],
    )
    .map_err(|e| e.0)?;
    let dir = flags.get("--dir").map_or_else(monitor::dir, PathBuf::from);
    if credential {
        if ["--listen", "--trust", "--screen-url", "--screen-listen"]
            .iter()
            .any(|f| flags.get(f).is_some())
        {
            return Err("web-credential takes --dir only".to_string());
        }
        let value = new_credential(&dir)?;
        println!("{value}");
        eprintln!(
            "the administrator's credential of the web panel in {}: shown this once, only its hash is kept; every open session ended. It stays the same when the panel is updated: keep it in your password manager and run this again only to change it",
            dir.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    let listen: SocketAddr = flags
        .get("--listen")
        .unwrap_or(LISTEN)
        .parse()
        .map_err(|_| "--listen is ADDRESS:PORT, such as 0.0.0.0:8789".to_string())?;
    let trusted = parse_trust(flags.get("--trust").unwrap_or("private"))?;
    let screen = parse_screen_url(flags.get("--screen-url").unwrap_or(""))?;
    let screen_listen: SocketAddr = flags
        .get("--screen-listen")
        .unwrap_or(SCREEN_LISTEN)
        .parse()
        .map_err(|_| "--screen-listen is ADDRESS:PORT, such as 0.0.0.0:8790".to_string())?;
    if screen.is_some() && screen_listen.port() == listen.port() {
        return Err("--screen-listen needs a port of its own, not --listen's".to_string());
    }
    serve(
        &dir,
        listen,
        trusted,
        screen.map(|name| (name, screen_listen)),
    )
    .await
}

pub async fn serve(
    dir: &Path,
    listen: SocketAddr,
    trusted: Vec<(IpAddr, u8)>,
    screen: Option<(ScreenName, SocketAddr)>,
) -> Result<ExitCode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let (monitor, log) = monitor::open_for_web(dir)?;
    let (screen, screen_listen) = match screen {
        Some((name, listen)) => (Some(name), Some(listen)),
        None => (None, None),
    };
    let web = Web::open(monitor.clone(), dir, trusted, screen)?;
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("{listen}: {e}"))?;
    let _ = monitor.own.set(listen);
    log.raw(&format!(
        "monitor web: {} on http://{listen}/, {} servers, {} client links, data in {}",
        env!("CARGO_PKG_VERSION"),
        monitor.server_names().len(),
        web.shares.lock().expect("shares").len(),
        dir.display()
    ));
    log.raw(&trust_line(&web.trusted));
    match (screen_listen, &web.screens) {
        (Some(address), Some(screens)) => {
            let listener = tokio::net::TcpListener::bind(address)
                .await
                .map_err(|e| format!("{address}: {e}"))?;
            log.raw(&format!(
                "monitor web: jobs' screens for {} on http://{address}/",
                screens.name.origin
            ));
            let app =
                screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, app).await {
                    tracing::warn!("web panel: the screens' listener stopped: {e}");
                }
            });
        }
        _ => {
            log.raw("monitor web: no name for jobs' screens (--screen-url): no screen on the panel")
        }
    }
    if read_admin(dir).is_none() {
        log.raw("monitor web: no administrator's credential yet: run `shutup-and-run monitor web-credential` (in the image: docker compose exec monitor /shutup-and-run monitor web-credential --dir /data)");
    }
    let pruner = web.clone();
    crate::alive::keep("access log", move || {
        let web = pruner.clone();
        async move {
            loop {
                web.prune_access(crate::status::now_unix());
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        }
    });
    let saver = web.clone();
    crate::alive::keep("signs of life", move || {
        let web = saver.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(crate::beats::SAVE_SECS as u64)).await;
                web.keep_beats(crate::status::now_unix(), false);
            }
        }
    });
    let sweeper = web.clone();
    crate::alive::keep("links", move || {
        let web = sweeper.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(monitor::POLL_SECS)).await;
                let now = crate::status::now_unix();
                web.sweep_watches(now);
                web.prints.sweep(now);
                web.sweep_downloads(now).await;
                web.sweep_got(now);
            }
        }
    });
    let alerting = web.clone();
    crate::alive::keep("notices", move || {
        let web = alerting.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(monitor::POLL_SECS)).await;
                let now = crate::status::now_unix();
                web.apps.visits.keep(&web.dir, now, false);
                web.look_for_alerts(now).await;
            }
        }
    });
    let last = web.clone();
    monitor.start(&log);
    let served = axum::serve(
        listener,
        router(web).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|e| e.to_string());
    last.keep_beats(crate::status::now_unix(), true);
    (last.apps.visits).keep(&last.dir, crate::status::now_unix(), true);
    served?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    pub(super) fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sar-web-{name}-{}-{}",
            std::process::id(),
            crate::launcher::random_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A panel over a monitor.json with two servers, nothing running.
    pub(super) fn panel(name: &str) -> (Arc<Web>, PathBuf) {
        let dir = temp_dir(name);
        std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [
                {"name": "s1", "url": "https://203.0.113.10:8787", "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)},
                {"name": "s2", "url": "https://203.0.113.11:8787", "token": "TOKEN-TWO-0123456789", "fingerprint": "AA".repeat(32)}
            ]})
            .to_string(),
        )
        .unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap();
        (web, dir)
    }

    pub(super) struct Call<'a> {
        method: &'a str,
        path: &'a str,
        cookie: Option<String>,
        body: Option<Value>,
        pub(super) origin: bool,
        peer: &'a str,
        forwarded: Option<&'a str>,
    }

    impl<'a> Call<'a> {
        pub(super) fn get(path: &'a str) -> Self {
            Call {
                method: "GET",
                path,
                cookie: None,
                body: None,
                origin: false,
                peer: "198.51.100.7",
                forwarded: None,
            }
        }
        pub(super) fn post(path: &'a str, body: Value) -> Self {
            Call {
                method: "POST",
                path,
                cookie: None,
                body: Some(body),
                origin: true,
                peer: "198.51.100.7",
                forwarded: None,
            }
        }
        pub(super) fn cookie(mut self, cookie: &str) -> Self {
            self.cookie = Some(cookie.to_string());
            self
        }
    }

    pub(super) async fn call(
        web: &Arc<Web>,
        c: Call<'_>,
    ) -> (StatusCode, HeaderMap, Value, String) {
        let mut request = Request::builder()
            .method(c.method)
            .uri(c.path)
            .header(header::HOST, "panel.example.com")
            .header(header::USER_AGENT, "test-agent");
        if c.origin {
            request = request
                .header(header::ORIGIN, "https://panel.example.com")
                .header("sec-fetch-site", "same-origin");
        }
        if let Some(cookie) = &c.cookie {
            request = request.header(header::COOKIE, cookie);
        }
        if let Some(f) = c.forwarded {
            request = request.header("x-forwarded-for", f);
        }
        let body = match &c.body {
            Some(b) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let mut request = request.body(body).unwrap();
        let peer = SocketAddr::new(c.peer.parse().unwrap(), 50000);
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = router(web.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes).to_string();
        (
            status,
            headers,
            serde_json::from_str(&text).unwrap_or(Value::Null),
            text,
        )
    }

    pub(super) fn cookie_from(headers: &HeaderMap) -> String {
        let set = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
        assert!(
            set.contains("HttpOnly") && set.contains("Secure") && set.contains("SameSite=Strict"),
            "{set}"
        );
        set.split(';').next().unwrap().to_string()
    }

    /// A raw request to `/beat`, as a script sends it: no origin, no cookie.
    async fn beat_call(
        web: &Arc<Web>,
        method: &str,
        path: &str,
        body: &str,
        peer: &str,
    ) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "panel.example.com")
            .header(header::USER_AGENT, "curl/8");
        if body.starts_with('{') {
            request = request.header(header::CONTENT_TYPE, "application/json");
        } else if !body.is_empty() {
            request = request.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        }
        let mut request = request.body(Body::from(body.to_string())).unwrap();
        let peer: SocketAddr = format!("{peer}:50000").parse().unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        let response = router(web.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).to_string())
    }

    #[tokio::test]
    async fn beats_come_to_a_public_route_and_only_the_administrator_reads_them() {
        let (web, dir) = panel("beats");
        // A GET with the query, a POST of JSON with no origin, a form.
        let (status, headers, text) = beat_call(
            &web,
            "GET",
            "/beat?script=coleta-nf&machine=PC-LOJA2&event=cadastro&count=12",
            "",
            "203.0.113.7",
        )
        .await;
        assert_eq!((status, text.as_str()), (StatusCode::OK, "ok\n"));
        assert!(headers.get(header::SET_COOKIE).is_none());
        assert!(headers.get("access-control-allow-origin").is_none());
        let (status, _, _) = beat_call(
            &web,
            "POST",
            "/beat",
            r#"{"script":"backup-y","machine":"VM-FIN","ok":false}"#,
            "198.51.100.4",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = beat_call(
            &web,
            "POST",
            "/beat",
            "script=ps1&machine=WIN-01&event=inicio",
            "198.51.100.4",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Free text, a field it does not know, a body too big.
        let (status, _, text) = beat_call(
            &web,
            "GET",
            "/beat?script=x&machine=y&note=hello",
            "",
            "203.0.113.7",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
        let big = format!(r#"{{"script":"{}"}}"#, "a".repeat(3000));
        let (status, _, _) = beat_call(&web, "POST", "/beat", &big, "203.0.113.7").await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        // The same script again at once: wait.
        let (status, headers, _) = beat_call(
            &web,
            "GET",
            "/beat?script=coleta-nf&machine=PC-LOJA2",
            "",
            "203.0.113.7",
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(headers.get(header::RETRY_AFTER).is_some());

        // Without a session nothing is read; the page sends to /login.
        let (status, _, _, _) = call(&web, Call::get("/api/web/beats")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, headers, _, _) = call(&web, Call::get("/beats")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers.get(header::LOCATION).unwrap(), "/login?to=/beats");

        let cookie = admin(&web).await;
        let (status, _, page, _) = call(&web, Call::get("/api/web/beats").cookie(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        let beats = page["beats"].as_array().unwrap();
        assert_eq!(beats.len(), 3);
        assert_eq!(beats[0]["state"], "failed");
        let nf = beats.iter().find(|b| b["script"] == "coleta-nf").unwrap();
        assert_eq!(nf["from"], "203.0.113.7");
        assert_eq!(nf["events"]["cadastro"]["count"], 12);
        assert_eq!(page["link"]["on"], false);
        let (status, _, html, _) = call(&web, Call::get("/beats").cookie(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{html}");

        // The Observation card names the one that failed, on the page only.
        let found = web.monitor.observation(crate::hints::Lang::En);
        let failed = found["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["code"] == crate::observe::BEAT_FAILED)
            .unwrap();
        assert_eq!(failed["detail"]["script"], "backup-y");

        // The access log: a new script, never every sign.
        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert_eq!(log.matches("beat_new").count(), 3, "{log}");

        // Removed, it is gone; the file is written at once.
        let (status, _, removed, _) = call(
            &web,
            Call::post(
                "/api/web/beats/remove",
                json!({"script": "ps1", "machine": "WIN-01"}),
            )
            .cookie(&cookie),
        )
        .await;
        assert_eq!(
            (status, removed["removed"].as_bool()),
            (StatusCode::OK, Some(true))
        );
        let file = std::fs::read_to_string(dir.join(crate::beats::FILE)).unwrap();
        assert!(file.contains("backup-y") && !file.contains("WIN-01"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_beats_link_is_off_until_turned_on_and_gives_names_without_addresses() {
        let (web, dir) = panel("beats-link");
        beat_call(
            &web,
            "GET",
            "/beat?script=coleta-nf&machine=PC-LOJA2&count=3",
            "",
            "203.0.113.7",
        )
        .await;
        let wrong = format!("/b/{}", "0".repeat(64));
        let (status, _, _, _) = call(&web, Call::get(&wrong)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let cookie = admin(&web).await;
        let (status, _, on, _) = call(
            &web,
            Call::post("/api/web/beats/link", json!({"on": true})).cookie(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let path = on["link"]["path"].as_str().unwrap().to_string();
        assert!(path.starts_with("/b/") && path.len() == 3 + 64);
        let (status, headers, feed, _) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(feed["beats"][0]["script"], "coleta-nf");
        assert_eq!(feed["beats"][0]["machine"], "PC-LOJA2");
        assert!(!feed.to_string().contains("203.0.113.7"));
        assert!(feed["about"].as_str().unwrap().contains("public route"));

        // The analysis link counts them, and never names them.
        let key = web.analysis_key().unwrap();
        let analysis = web
            .analysis(&key, 0, crate::status::now_unix(), false)
            .await;
        assert_eq!(analysis["panel"]["beats"]["total"], 1);
        let text = analysis.to_string();
        assert!(!text.contains("coleta-nf") && !text.contains("PC-LOJA2"));

        // A new secret stops the old one; off stops it all.
        let (_, _, rotated, _) = call(
            &web,
            Call::post("/api/web/beats/link/rotate", json!({})).cookie(&cookie),
        )
        .await;
        let new_path = rotated["link"]["path"].as_str().unwrap().to_string();
        assert_ne!(new_path, path);
        assert_eq!(call(&web, Call::get(&path)).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&web, Call::get(&new_path)).await.0, StatusCode::OK);
        call(
            &web,
            Call::post("/api/web/beats/link", json!({"on": false})).cookie(&cookie),
        )
        .await;
        assert_eq!(
            call(&web, Call::get(&new_path)).await.0,
            StatusCode::NOT_FOUND
        );
        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(log.contains("beats_link_refused") && log.contains("beats_link_opened"));
        assert!(!log.contains(&new_path[3..]), "the secret is never logged");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn beats_from_one_address_are_held_past_the_minute_limit() {
        let (web, dir) = panel("beats-rate");
        let mut last = StatusCode::OK;
        for i in 0..=crate::beats::PER_MINUTE {
            let path = format!("/beat?script=s{}&machine=m", i % 5);
            last = beat_call(&web, "GET", &path, "", "203.0.113.9").await.0;
        }
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
        // Another address is not held.
        let (status, _, _) = beat_call(
            &web,
            "GET",
            "/beat?script=other&machine=m",
            "",
            "198.51.100.9",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert_eq!(log.matches("beat_limited").count(), 1, "{log}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    pub(super) async fn admin(web: &Arc<Web>) -> String {
        let credential = new_credential(&web.dir).unwrap();
        let (status, headers, _, _) = call(
            web,
            Call::post("/api/web/login", json!({"credential": credential})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        cookie_from(&headers)
    }

    /// An update of the panel (0.4.8): the credential and who is signed in
    /// stay; the file opens nothing, and a new credential still ends all.
    #[tokio::test]
    async fn a_session_goes_on_after_a_restart_and_ends_with_the_credential() {
        let (web, dir) = panel("sessions");
        let session = admin(&web).await;
        let kept = std::fs::read_to_string(dir.join(SESSIONS_FILE)).unwrap();
        assert!(!kept.contains(session.split('=').nth(1).unwrap()));
        let again = |dir: &Path| {
            let monitor = Monitor::open(dir, None).unwrap();
            Web::open(monitor, dir, Vec::new(), None).unwrap()
        };
        let web = again(&dir);
        let (status, ..) = call(&web, Call::get("/api/state").cookie(&session)).await;
        assert_eq!(status, StatusCode::OK);
        // Signed out stays signed out.
        let other = {
            let (_, headers, ..) = call(&web, Call::get("/web")).await;
            headers[header::LOCATION].to_str().unwrap().to_string()
        };
        assert_eq!(other, "/login?to=/web");
        call(
            &web,
            Call::post("/api/web/logout", json!({})).cookie(&session),
        )
        .await;
        let (status, ..) = call(&again(&dir), Call::get("/api/state").cookie(&session)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // A new credential ends the ones that were kept, and a file in
        // pieces is nobody signed in.
        let session = admin(&web).await;
        new_credential(&dir).unwrap();
        let (status, ..) = call(&again(&dir), Call::get("/api/state").cookie(&session)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        std::fs::write(dir.join(SESSIONS_FILE), "{\"ab").unwrap();
        assert!(again(&dir).sessions.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_access_log_tells_an_action_from_a_look() {
        let line = |what: &str, target: &str| acted(&json!({"what": what, "target": target}));
        for (what, target) in [
            ("GET /", ""),
            ("GET /web", ""),
            ("POST /api/reuse", "s1"),
            ("POST /api/import", "preview"),
            ("POST /api/automations/manage", "s1 · Robot (ab)"),
            ("view", ""),
            ("mcp:fleet_status", ""),
        ] {
            assert!(!line(what, target), "{what}");
        }
        for (what, target) in [
            ("login", ""),
            ("login_refused", ""),
            ("POST /api/cancel", "s1"),
            ("POST /api/import", "replace"),
            ("POST /api/automations/manage", "s1 · Robot (ab) · edit"),
            ("POST /api/web/alerts", ""),
            ("cancel:ab", ""),
            ("mcp:pause_server:s1", ""),
        ] {
            assert!(line(what, target), "{what}");
        }
    }

    #[tokio::test]
    async fn the_administrator_signs_in_with_the_credential_and_nothing_else() {
        let (web, dir) = panel("admin");
        // No credential yet: nobody gets in.
        let (status, _, _, _) = call(
            &web,
            Call::post("/api/web/login", json!({"credential": "x"})),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let (status, headers, _, _) = call(&web, Call::get("/")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], "/login");
        let (status, _, _, _) = call(&web, Call::get("/api/state")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // What the sign-in and a client's page load is open; the monitor's
        // own script is not.
        for path in monitor::ASSETS
            .into_iter()
            .chain(["/login", "/login.js", "/view.js"])
        {
            let (status, _, _, _) = call(&web, Call::get(path)).await;
            assert_eq!(status, StatusCode::OK, "{path}");
        }
        for path in [
            "/api/automations",
            "/api/scripts",
            "/app.js",
            "/web.js",
            "/docs",
            "/api/guides",
            "/secrets.js",
            "/api/secrets",
        ] {
            let (status, _, _, _) = call(&web, Call::get(path)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        }
        let (_, headers, _, _) = call(&web, Call::get("/guides")).await;
        assert_eq!(headers[header::LOCATION], "/login?to=/guides");
        // The secrets page sends a stranger to the sign-in.
        let (status, headers, _, _) = call(&web, Call::get("/secrets")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], "/login?to=/secrets");

        let credential = new_credential(&dir).unwrap();
        let kept = std::fs::read_to_string(dir.join(ADMIN_FILE)).unwrap();
        assert!(!kept.contains(&credential), "only the hash is kept");
        let (status, _, _, _) = call(
            &web,
            Call::post("/api/web/login", json!({"credential": "sarw_wrong"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, headers, _, _) = call(
            &web,
            Call::post("/api/web/login", json!({"credential": credential})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let session = cookie_from(&headers);
        let (status, _, state, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state["web"], true);
        assert_eq!(state["servers"].as_array().unwrap().len(), 2);
        let (status, _, page, text) = call(&web, Call::get("/").cookie(&session)).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert!(text.contains("id=\"web-link\""));
        // No screen from the web panel.
        let (status, _, _, _) = call(
            &web,
            Call::post("/api/screen", json!({"name": "s1", "id": "abc"})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // This machine's tasks are not the owner's PC's.
        for path in ["/api/local/tasks", "/api/local/task"] {
            let (status, ..) = call(
                &web,
                Call::post(path, json!({"name": "x"})).cookie(&session),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        // A POST from elsewhere is refused, session or not.
        let mut foreign =
            Call::post("/api/drain", json!({"name": "s1", "draining": true})).cookie(&session);
        foreign.origin = false;
        let (status, _, _, _) = call(&web, foreign).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // A new credential ends the session.
        new_credential(&dir).unwrap();
        let (status, _, _, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn ten_wrong_attempts_make_the_wrong_ones_wait_never_the_right_one() {
        let (web, dir) = panel("wait");
        let credential = new_credential(&dir).unwrap();
        for _ in 0..MAX_FAILURES {
            let (status, _, _, _) = call(
                &web,
                Call::post("/api/web/login", json!({"credential": "sarw_wrong"})),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, headers, _, _) = call(
            &web,
            Call::post("/api/web/login", json!({"credential": "sarw_wrong"})),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(headers.contains_key(header::RETRY_AFTER));
        // The right credential is never held: nobody can lock the
        // administrator out by guessing wrong from the same address.
        let (status, ..) = call(
            &web,
            Call::post("/api/web/login", json!({"credential": credential})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // Another address is not held.
        let mut other = Call::post("/api/web/login", json!({"credential": credential}));
        other.peer = "198.51.100.8";
        assert_eq!(call(&web, other).await.0, StatusCode::OK);
        // Wrong links count too.
        let mut link = Call::get("/v/0000");
        link.peer = "198.51.100.9";
        for _ in 0..MAX_FAILURES {
            let (status, ..) = call(
                &web,
                Call {
                    peer: "198.51.100.9",
                    ..Call::get("/v/0000")
                },
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        link.path = "/v/1111";
        assert_eq!(call(&web, link).await.0, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn an_ipv6_network_waits_as_one_address() {
        let (web, dir) = panel("wait-v6");
        let credential = new_credential(&dir).unwrap();
        let from = |peer: &'static str, credential: &str| Call {
            peer,
            ..Call::post("/api/web/login", json!({"credential": credential}))
        };
        let one = [
            "2001:db8:1:1::1",
            "2001:db8:1:1::2",
            "2001:db8:1:1:ffff::3",
            "2001:db8:1:1:a:b:c:d",
            "2001:db8:1:1:8000::",
        ];
        for i in 0..MAX_FAILURES as usize {
            let (status, ..) = call(&web, from(one[i % one.len()], "sarw_wrong")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        // A new address of the same /64 is no new start.
        let (status, ..) = call(&web, from("2001:db8:1:1:9::9", "sarw_wrong")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        // The right one still opens there, and the next network is not held.
        let (status, ..) = call(&web, from("2001:db8:1:1:9::9", &credential)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, ..) = call(&web, from("2001:db8:1:2::1", "sarw_wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // The log keeps the address as it came.
        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(log.contains("2001:db8:1:1:a:b:c:d"));
    }

    #[test]
    fn what_counts_as_one_address() {
        let of = |s: &str| counted(s.parse().unwrap()).to_string();
        assert_eq!(of("203.0.113.7"), "203.0.113.7");
        assert_eq!(of("::ffff:203.0.113.7"), "203.0.113.7");
        assert_eq!(of("2001:db8:1:1:a:b:c:d"), "2001:db8:1:1::");
        assert_eq!(of("2001:db8:1:2:a:b:c:d"), "2001:db8:1:2::");
    }

    #[test]
    fn a_flood_from_many_networks_keeps_a_short_list() {
        let (web, _) = panel("wait-many");
        for i in 0..(MAX_COUNTED as u32 * 2 + 10) {
            web.failed(IpAddr::V4(std::net::Ipv4Addr::from(i)), 1000);
            assert!(web.failures.lock().unwrap().len() <= MAX_COUNTED);
        }
    }

    #[tokio::test]
    async fn a_client_link_shows_the_running_jobs_of_one_server_and_nothing_else() {
        let (web, dir) = panel("view");
        let session = admin(&web).await;
        web.monitor.set_reading(
            "s1",
            json!({"state": "running", "slots_total": 4, "slots_used": 1, "jobs": [{
                "id": "job-1", "image": "ghcr.io/owner/selenium-worker:1", "job_key": "k-1",
                "label": "Robot 1", "concurrency_key": "secret-ish", "phase": "running", "started_at": 1700000000,
                "cpu_ms": 1200, "memory_peak_bytes": 1048576, "network_bytes": 10,
                "pull_done_bytes": null, "pull_total_bytes": null, "env": {"PASSWORD": "never"}
            }]}),
        );
        web.monitor
            .set_reading("s2", json!({"jobs": [{"id": "other-job"}]}));
        // What comes next (0.2.68): its slots, a pause, its repeats.
        web.monitor.set_upcoming(
            "s1",
            json!({"slots_total": 4, "slots_used": 1, "repeats_waiting": 2, "draining": false, "version": "0.2.68"}),
            json!({"repeats": [
                {"id": "rep-secret-id", "job_key": "queue-a", "label": "Robot 1", "image": "ghcr.io/owner/selenium-worker:1",
                 "concurrency_key": "secret-ish", "state": "running", "runs": 41, "runs_today": 7, "failures": 0, "job": "job-1",
                 "last_exit_code": 3, "last_reason": "exited", "next_at": null, "note": "never-note",
                 "repeat": {"after_secs": 300, "night_hours": "23-04", "night_after_secs": 900}},
                {"id": "rep-2", "job_key": "queue-b", "label": null, "image": "ghcr.io/owner/selenium-worker:1",
                 "state": "waiting", "runs": 3, "failures": 0, "job": "old-job", "next_at": 1700000100,
                 "repeat": {"after_secs": 60}},
                {"id": "rep-3", "job_key": "queue-c", "state": "backoff", "runs": 2, "failures": 4,
                 "next_at": 1700000900, "repeat": {"after_secs": 60}},
                {"id": "rep-4", "job_key": "queue-d", "state": "waiting", "runs": 1, "next_at": 1700000200,
                 "repeat": {"after_secs": 60}}
            ]}),
        );
        let (status, _, made, _) = call(
            &web,
            Call::post(
                "/api/web/shares",
                json!({"server": "s1", "label": "Client A"}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        let path = made["path"].as_str().unwrap().to_string();
        let secret = path.trim_start_matches("/v/").to_string();
        let kept = std::fs::read_to_string(dir.join(SHARES_FILE)).unwrap();
        assert!(!kept.contains(&secret), "only the hash is kept");

        // Not a redirect (0.2.62): a page of this site that goes on to
        // /view, so a link tapped in a chat app still sends the cookie.
        let (status, headers, _, hop) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(hop.contains("http-equiv=\"refresh\" content=\"0;url=/view\""));
        assert!(!hop.contains(&secret));
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let view = cookie_from(&headers);
        let (status, _, _, text) = call(&web, Call::get("/view").cookie(&view)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("view.js"));
        // The panel saw it opened, from what kind of browser.
        let (_, _, listed, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
        assert!(listed["shares"][0]["seen"]["at"].is_i64(), "{listed}");
        // Without a cookie, /view says how to open it, not that it is gone.
        let (status, _, _, text) = call(&web, Call::get("/view")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("Abrir no navegador"), "{text}");
        let (status, _, state, text) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
        assert_eq!(status, StatusCode::OK);
        let mut keys: Vec<&str> = state
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "answers",
                "can",
                "checked_at",
                "expires",
                "jobs",
                "known",
                "now",
                "ok_at",
                "poll_secs",
                "screen",
                "server",
                "upcoming"
            ]
        );
        assert_eq!(state["server"], "Client A");
        let up = &state["upcoming"];
        assert_eq!(
            (
                &up["slots_total"],
                &up["slots_used"],
                &up["repeats_waiting"],
                &up["draining"]
            ),
            (&json!(4), &json!(1), &json!(2), &json!(false))
        );
        let reps = up["repeats"].as_array().unwrap();
        let mut keys: Vec<&str> = reps[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "after_secs",
                "cron",
                "job",
                "job_key",
                "label",
                "next_at",
                "night_after_secs",
                "night_hours",
                "place",
                "ref",
                "runs_today",
                "state"
            ]
        );
        // Today's runs (0.3.0), never the count since it was made.
        assert_eq!(reps[0]["runs_today"], 7);
        assert_eq!(reps[0]["ref"], repeat_ref("rep-secret-id").as_str());
        assert_eq!(
            (&reps[0]["state"], &reps[0]["job"]),
            (&json!("running"), &json!("job-1"))
        );
        // Waiting: its place for the next slot; its last run is not named.
        assert_eq!(
            (&reps[1]["place"], &reps[1]["job"]),
            (&json!(1), &Value::Null)
        );
        // A start that failed is shown as its wait, never as a failure.
        assert_eq!(reps[2]["state"], "interval");
        assert_eq!(reps[3]["place"], 2);
        let job = state["jobs"][0].as_object().unwrap();
        let mut keys: Vec<&str> = job.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "cpu_ms",
                "id",
                "job_key",
                "label",
                "memory_peak_bytes",
                "phase",
                "pull_done_bytes",
                "pull_total_bytes",
                "started_at"
            ]
        );
        assert_eq!(job["label"], "Robot 1", "its name, for the client (0.2.67)");
        for never in [
            "TOKEN-ONE",
            "203.0.113",
            "s2",
            "other-job",
            "secret-ish",
            "never",
            "rep-secret-id",
            "old-job",
            "failures",
            "last_exit_code",
            "exited",
            "0.2.68",
        ] {
            assert!(!text.contains(never), "{never} in {text}");
        }
        // Starting a repeat early (0.3.0): not without the tick; then only a
        // repeat of its server that is not running.
        let advance =
            |key: &str| Call::post("/view/api/advance", json!({"ref": key})).cookie(&view);
        let waiting = repeat_ref("rep-2");
        assert_eq!(call(&web, advance(&waiting)).await.0, StatusCode::FORBIDDEN);
        let share_id = made["share"]["id"].as_str().unwrap();
        let (status, ..) = call(
            &web,
            Call::post(
                "/api/web/shares/permissions",
                json!({"id": share_id, "can": {"logs": true, "upcoming": false, "advance": true}}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
        assert_eq!(
            state["can"]["upcoming"], true,
            "advance shows what comes next"
        );
        assert_eq!(state["can"]["advance"], true);
        for (key, want) in [
            ("rep-2".to_string(), StatusCode::NOT_FOUND),
            (repeat_ref("rep-secret-id"), StatusCode::CONFLICT),
            (repeat_ref("rep-of-another-server"), StatusCode::NOT_FOUND),
        ] {
            let (status, _, answer, _) = call(&web, advance(&key)).await;
            assert_eq!(status, want, "{key}: {answer}");
            assert!(answer.get("paused").is_none(), "{answer}");
        }
        // Turned off on /web: nothing of what comes next.
        let (status, ..) = call(
            &web,
            Call::post(
                "/api/web/shares/permissions",
                json!({"id": share_id, "can": {"logs": true, "upcoming": false}}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
        assert!(state.get("upcoming").is_none(), "{state}");
        assert_eq!(state["can"]["upcoming"], false);
        // The link opens nothing of the administrator's.
        for path in [
            "/api/state",
            "/",
            "/web",
            "/api/web/shares",
            "/api/web/access",
        ] {
            let (status, ..) = call(&web, Call::get(path).cookie(&view)).await;
            assert!(
                status == StatusCode::UNAUTHORIZED || status == StatusCode::SEE_OTHER,
                "{path}: {status}"
            );
        }
        // Only a job running on its server.
        let (status, ..) = call(&web, Call::get("/view/api/log/other-job").cookie(&view)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Rotated: the old link and its cookie stop at once.
        let id = made["share"]["id"].as_str().unwrap();
        let (status, _, rotated, _) = call(
            &web,
            Call::post("/api/web/shares/rotate", json!({"id": id})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(rotated["path"], made["path"]);
        let (status, ..) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, ..) = call(
            &web,
            Call {
                peer: "198.51.100.20",
                ..Call::get(&path)
            },
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, headers, ..) = call(&web, Call::get(rotated["path"].as_str().unwrap())).await;
        assert_eq!(status, StatusCode::OK);
        let view = cookie_from(&headers);
        // Revoked: gone.
        let (status, ..) = call(
            &web,
            Call::post("/api/web/shares/revoke", json!({"id": id})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, ..) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Every visit is in the log, never a secret or a cookie.
        let (status, _, log, text) =
            call(&web, Call::get("/api/web/access").cookie(&session)).await;
        assert_eq!(status, StatusCode::OK);
        let whats: Vec<&str> = log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["what"].as_str())
            .collect();
        for what in ["login", "link_opened", "view", "link_refused"] {
            assert!(whats.contains(&what), "{what} not in {whats:?}");
        }
        assert!(whats.iter().any(|w| w.starts_with("link_rotated:")));
        assert!(whats.iter().any(|w| w.starts_with("link_revoked:")));
        let file = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(!file.contains(&secret));
        assert!(!file.contains(session.split('=').nth(1).unwrap()));
        assert!(!text.contains(&secret));
    }

    /// A raw request to the screens' listener: the head and body read so
    /// far, and the socket, still open after a 101.
    pub(super) async fn raw(host: &str, text: &str) -> (String, tokio::net::TcpStream) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
        socket.write_all(text.as_bytes()).await.unwrap();
        let mut seen = Vec::new();
        let mut buffer = [0u8; 1024];
        loop {
            let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            seen.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&seen).to_string();
            if read == 0
                || text.contains("RFB 003.008\n")
                || (!text.contains(" 101 ") && text.contains("\r\n\r\n") && read < buffer.len())
            {
                return (text, socket);
            }
        }
    }

    pub(super) fn header_of<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.split("\r\n").find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    /// What the job got through the proxy: the fake noVNC sends back every
    /// byte it is given.
    async fn echoed(socket: &mut tokio::net::TcpStream, want: usize) -> Vec<u8> {
        use tokio::io::AsyncReadExt;
        let mut got = Vec::new();
        let mut buffer = [0u8; 256];
        while got.len() < want {
            let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            assert!(read > 0, "closed after {got:?}");
            got.extend_from_slice(&buffer[..read]);
        }
        got
    }

    #[tokio::test]
    async fn a_link_watches_a_screen_on_its_own_name_and_never_drives_it() {
        use crate::viewonly::tests::{browser, payloads, HANDSHAKE, KEY, POINTER, UPDATE};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (url, launcher, mock) =
            crate::monitor::tests::worker_with(30, "screen_view = true").await;
        let novnc = crate::api::tests::fake_novnc().await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let job: Value = http
            .post(format!("{url}/v1/jobs"))
            .bearer_auth(crate::monitor::tests::TOKEN)
            .json(&json!({"image": "alpine", "command": ["sleep", "30"]}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let job = job["id"].as_str().unwrap().to_string();
        launcher.settled().await;
        mock.set_screen(&job, novnc).await;

        let dir = temp_dir("screen");
        std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [{"name": "s1", "url": url, "token": crate::monitor::tests::TOKEN}]})
                .to_string(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shost = listener.local_addr().unwrap().to_string();
        let name = parse_screen_url(&format!("http://{shost}/")).unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), name).unwrap();
        let app = screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await });
        web.monitor
            .set_reading("s1", json!({"jobs": [{"id": job, "image": "alpine"}]}));

        let session = admin(&web).await;
        let (status, _, state, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(state["web_screen"], true);
        let (status, _, made, _) = call(
            &web,
            Call::post(
                "/api/web/shares",
                json!({"server": "s1", "label": "Client A", "can": {"logs": true, "screen": true}}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        assert_eq!(
            made["share"]["can"],
            json!({"logs": true, "screen": true, "control": false, "cancel": false, "upcoming": true, "advance": false})
        );
        let share = made["share"]["id"].as_str().unwrap().to_string();
        let (_, headers, ..) = call(&web, Call::get(made["path"].as_str().unwrap())).await;
        let view = cookie_from(&headers);
        let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
        assert_eq!(state["screen"], true);
        assert_eq!(state["can"]["control"], false);
        // Environment names and edits belong only to the administrator.
        for path in [
            "/api/automations/manage",
            "/api/automations/validate",
            "/api/repeats/environment",
            "/api/repeats/environment/save",
        ] {
            for request in [
                Call::post(path, json!({})),
                Call::post(path, json!({})).cookie(&view),
            ] {
                assert_eq!(
                    call(&web, request).await.0,
                    StatusCode::UNAUTHORIZED,
                    "{path}"
                );
            }
        }

        // Not allowed: cancelling, and a job that is not running there.
        let (status, ..) = call(
            &web,
            Call::post("/view/api/cancel", json!({"id": job})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, ..) = call(
            &web,
            Call::post("/view/api/screen", json!({"id": "other"})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let ticket = |view: String| {
            let web = web.clone();
            let job = job.clone();
            async move {
                let (status, _, made, _) = call(
                    &web,
                    Call::post("/view/api/screen", json!({"id": job})).cookie(&view),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{made}");
                made["url"].as_str().unwrap().to_string()
            }
        };
        let url_of = ticket(view.clone()).await;
        let path = url_of
            .strip_prefix(&format!("http://{shost}"))
            .unwrap()
            .to_string();
        assert!(path.starts_with("/t/"), "{url_of}");
        let get = |path: &str, cookie: &str| {
            format!(
                "GET {path} HTTP/1.1\r\nHost: {shost}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            )
        };
        // Only on the screens' name.
        let (head, _) = raw(
            &shost,
            &format!("GET {path} HTTP/1.1\r\nHost: panel.example.com\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let request = Request::builder()
            .uri("/api/state")
            .header(header::HOST, &shost)
            .header(header::COOKIE, &session)
            .body(Body::empty())
            .unwrap();
        let response = router(web.clone()).oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "the panel is never on the screens' name"
        );

        // The ticket, once.
        let (head, _) = raw(&shost, &get(&path, "")).await;
        assert!(head.starts_with("HTTP/1.1 303"), "{head}");
        let set = header_of(&head, "set-cookie").unwrap().to_string();
        assert!(
            set.starts_with("__Host-sar_screen=")
                && set.contains("HttpOnly")
                && set.contains("Secure"),
            "{set}"
        );
        let screen_cookie = set.split(';').next().unwrap().to_string();
        let location = header_of(&head, "location").unwrap().to_string();
        assert!(location.contains("view_only=1"), "{location}");
        let id = location.split('/').nth(2).unwrap().to_string();
        let (head, _) = raw(&shost, &get(&path, "")).await;
        assert!(head.starts_with("HTTP/1.1 404"), "used once: {head}");

        // noVNC's files, for this browser only, never out of the job's screen.
        let file = format!("/x/{id}/app/ui.js");
        let (head, _) = raw(&shost, &get(&file, "")).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let (head, _) = raw(&shost, &get(&file, "__Host-sar_screen=00")).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let (head, _) = raw(&shost, &get(&file, &screen_cookie)).await;
        assert!(
            head.starts_with("HTTP/1.1 200") && head.ends_with("novnc /app/ui.js"),
            "{head}"
        );
        let (head, _) = raw(
            &shost,
            &get(&format!("/x/{id}/%2e%2e/%2e%2e/health"), &screen_cookie),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 400"), "{head}");

        let upgrade = |id: &str, origin: &str| {
            format!(
                "GET /x/{id}/websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: {origin}\r\n\
                 Cookie: {screen_cookie}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Protocol: binary\r\n\r\n"
            )
        };
        let (head, _) = raw(&shost, &upgrade(&id, "https://panel.example.com")).await;
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        let (head, mut socket) = raw(&shost, &upgrade(&id, &format!("http://{shost}"))).await;
        assert!(
            head.starts_with("HTTP/1.1 101") && head.ends_with("RFB 003.008\n"),
            "{head}"
        );
        // The mouse and the keyboard never reach the job.
        let mut sent = HANDSHAKE.to_vec();
        sent.extend(KEY);
        sent.extend(UPDATE);
        sent.extend(POINTER);
        socket.write_all(&browser(0x2, &sent)).await.unwrap();
        let mut want = HANDSHAKE.to_vec();
        want.extend(UPDATE);
        let got = echoed(&mut socket, 6 + want.len()).await;
        assert_eq!(payloads(&got), vec![(0x2, want)]);

        // The link no longer allows the screen: the connection ends.
        let (status, ..) = call(
            &web,
            Call::post(
                "/api/web/shares/permissions",
                json!({"id": share, "can": {"logs": true, "cancel": true}}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let mut buffer = [0u8; 16];
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap_or(0);
        assert_eq!(read, 0, "the screen closes");
        let (head, _) = raw(&shost, &get(&file, &screen_cookie)).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let (status, ..) = call(
            &web,
            Call::post("/view/api/screen", json!({"id": job})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // With control: what the browser sends reaches the job as it is.
        let (status, ..) = call(
            &web,
            Call::post(
                "/api/web/shares/permissions",
                json!({"id": share, "can": {"control": true, "cancel": true}}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let path = ticket(view.clone())
            .await
            .strip_prefix(&format!("http://{shost}"))
            .unwrap()
            .to_string();
        let (head, _) = raw(&shost, &get(&path, &screen_cookie)).await;
        assert!(
            header_of(&head, "set-cookie")
                .unwrap()
                .starts_with(&screen_cookie),
            "{head}"
        );
        let location = header_of(&head, "location").unwrap().to_string();
        assert!(!location.contains("view_only"), "{location}");
        let id = location.split('/').nth(2).unwrap().to_string();
        let (head, mut socket) = raw(&shost, &upgrade(&id, &format!("http://{shost}"))).await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        let frame = browser(0x2, &sent);
        socket.write_all(&frame).await.unwrap();
        assert_eq!(echoed(&mut socket, frame.len()).await, frame);

        // The administrator takes control too, on the same name.
        let (status, _, made, _) = call(
            &web,
            Call::post("/api/screen", json!({"name": "s1", "id": job})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        assert!(made["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("http://{shost}/t/")));

        // Cancel, now allowed; the administrator's words stay theirs.
        let (status, _, answer, _) = call(
            &web,
            Call::post("/view/api/cancel", json!({"id": job})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (_, _, log, _) = call(&web, Call::get("/api/web/access").cookie(&session)).await;
        let whats: Vec<String> = log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["what"].as_str().map(str::to_string))
            .collect();
        for want in [
            format!("screen:{job}"),
            format!("screen_opened:s1/{job}:watch"),
            format!("screen_opened:s1/{job}:control"),
            format!("cancel:{job}"),
            format!("link_permissions:{share}:logs+cancel+upcoming"),
            "screen_refused".to_string(),
        ] {
            assert!(whats.contains(&want), "{want} not in {whats:?}");
        }
        let file = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(!file.contains(screen_cookie.split('=').nth(1).unwrap()));
        assert!(!file.contains(path.trim_start_matches("/t/")));
        assert!(!file.contains(crate::monitor::tests::TOKEN));
    }

    #[tokio::test]
    async fn a_watch_link_opens_its_runs_screen_only_while_it_runs() {
        let (url, launcher, mock) =
            crate::monitor::tests::worker_with(30, "screen_view = true").await;
        let novnc = crate::api::tests::fake_novnc().await;
        let dir = temp_dir("watch");
        std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [{"name": "s1", "url": url, "token": crate::monitor::tests::TOKEN}]})
                .to_string(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shost = listener.local_addr().unwrap().to_string();
        let name = parse_screen_url(&format!("http://{shost}/")).unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), name).unwrap();
        let app = screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let session = admin(&web).await;
        let push = |request: Value| {
            let web = web.clone();
            let session = session.clone();
            async move {
                call(
                    &web,
                    Call::post("/api/push", json!({"name": "s1", "request": request}))
                        .cookie(&session),
                )
                .await
            }
        };

        // Refused before anything is sent: no job_key, a repeat, the key.
        for (request, word) in [
            (
                json!({"image": "alpine", "env": {"W": "{watch}"}}),
                "job_key",
            ),
            (
                json!({"image": "alpine", "job_key": "r-{run}", "env": {"W": "{watch}"}, "repeat": {"after_secs": 60}}),
                "repeat",
            ),
            (
                json!({"image": "alpine", "job_key": "r-{watch}"}),
                "env only",
            ),
            // 0.3.0: nor in the command, which ps and docker inspect show.
            (
                json!({"image": "alpine", "job_key": "r-1", "command": ["sh", "-c", "echo {watch}"]}),
                "not in the command",
            ),
        ] {
            let (status, _, answer, _) = push(request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            assert!(answer["error"].as_str().unwrap().contains(word), "{answer}");
        }
        assert_eq!(mock.start_count().await, 0);

        let request = json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "run-once",
            "env": {"WATCH_URL": "{watch}", "OTHER": "plain"}});
        let (status, _, pushed, _) = push(request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{pushed}");
        assert_eq!(pushed["accepted"], 1, "{pushed}");
        assert!(
            !pushed.to_string().contains("/w/"),
            "the page never gets it"
        );
        let job = pushed["jobs"][0]["id"].as_str().unwrap().to_string();
        launcher.settled().await;
        mock.set_screen(&job, novnc).await;
        let env = mock.specs().await.last().unwrap().env.clone();
        let link = env
            .iter()
            .find_map(|e| e.strip_prefix("WATCH_URL="))
            .unwrap()
            .to_string();
        let secret = link
            .strip_prefix("https://panel.example.com/w/")
            .unwrap()
            .to_string();
        assert_eq!(secret.len(), 64, "{link}");
        let path = format!("/w/{secret}");
        // Reuse keeps `{watch}`, never the link.
        let sent = std::fs::read_to_string(dir.join(crate::monitor::SENT_FILE)).unwrap();
        assert!(sent.contains("{watch}") && !sent.contains(&secret));
        let file = std::fs::read_to_string(dir.join(crate::watch::FILE)).unwrap();
        assert!(!file.contains(&secret));
        // The same job_key again is the job that ran: no second link.
        let (_, _, again, _) = push(request).await;
        assert_eq!(again["already_there"], 1, "{again}");
        let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
        assert_eq!(listed["watches"].as_array().unwrap().len(), 1, "{listed}");
        assert!(!listed.to_string().contains(&secret));

        // Not listed as running yet: it waits, and opens nothing.
        web.monitor.set_reading("s1", json!({"jobs": []}));
        let (status, _, _, text) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains("not started yet"), "{text}");
        let (status, headers, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], path.as_str());

        // Running: on to its screen, to watch only.
        web.monitor.set_reading(
            "s1",
            json!({"jobs": [{"id": job, "image": "alpine", "job_key": "run-once"}]}),
        );
        web.sweep_watches(crate::status::now_unix());
        let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
        assert_eq!(listed["watches"][0]["state"], "running", "{listed}");
        let (status, _, _, text) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(text.contains(&format!("url={path}/open")), "{text}");
        let (status, headers, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let ticket = headers[header::LOCATION].to_str().unwrap().to_string();
        let ticket = ticket
            .strip_prefix(&format!("http://{shost}"))
            .unwrap()
            .to_string();
        assert!(ticket.starts_with("/t/"), "{ticket}");
        let (head, _) = raw(
            &shost,
            &format!("GET {ticket} HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 303"), "{head}");
        let location = header_of(&head, "location").unwrap().to_string();
        assert!(location.contains("view_only=1"), "{location}");
        let cookie = header_of(&head, "set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let id = location.split('/').nth(2).unwrap().to_string();
        let file = format!("/x/{id}/app/ui.js");
        let get = |cookie: &str| {
            format!(
                "GET {file} HTTP/1.1\r\nHost: {shost}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
            )
        };
        let (head, _) = raw(&shost, &get(&cookie)).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        // Its screen open now: the list says when and how many (0.2.67).
        let upgrade = format!(
            "GET /x/{id}/websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: http://{shost}\r\n\
             Cookie: {cookie}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        let (head, mut socket) = raw(&shost, &upgrade).await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
        assert_eq!(listed["watches"][0]["watching"], 1, "{listed}");
        assert!(listed["watches"][0]["opened"]["at"].is_i64(), "{listed}");
        assert_eq!(listed["watches"][0]["opened"]["phone"], false);

        // A robot opening it again and again: a few tickets at once, no more.
        let mut held = 0;
        for _ in 0..WATCH_TICKETS + 2 {
            let (status, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
            if status == StatusCode::TOO_MANY_REQUESTS {
                held += 1;
            }
        }
        assert_eq!(held, 2, "{WATCH_TICKETS} live tickets at most");

        // The job ends: the link ends, and its screen closes.
        web.monitor.set_reading("s1", json!({"jobs": []}));
        web.sweep_watches(crate::status::now_unix());
        let (status, ..) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::GONE);
        let (status, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
        assert_eq!(status, StatusCode::GONE);
        let (head, _) = raw(&shost, &get(&cookie)).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        use tokio::io::AsyncReadExt;
        let mut buffer = [0u8; 64];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::timeout_at(deadline, socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap_or(0)
            > 0
        {}
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
        assert_eq!(listed["watches"][0]["state"], "ended", "{listed}");
        assert_eq!(
            listed["watches"][0]["watching"], 0,
            "the screen closed: {listed}"
        );

        // A wrong one counts with the wrong links.
        let (status, ..) = call(&web, Call::get(&format!("/w/{}", "0".repeat(64)))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, _, log, _) = call(&web, Call::get("/api/web/access").cookie(&session)).await;
        let whats: Vec<String> = log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{} {}",
                    e["who"].as_str().unwrap(),
                    e["what"].as_str().unwrap()
                )
            })
            .collect();
        let wid = listed["watches"][0]["id"].as_str().unwrap();
        for want in [
            format!("watch:{wid} watch_waiting"),
            format!("watch:{wid} watch_opened"),
            format!("watch:{wid} screen_opened:s1/{job}:watch"),
            format!("watch:{wid} watch_ended"),
            "watch watch_refused".to_string(),
        ] {
            assert!(whats.contains(&want), "{want} not in {whats:?}");
        }
        let access = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(!access.contains(&secret));
    }

    #[tokio::test]
    async fn watch_is_refused_where_there_is_no_screen() {
        let (web, _dir) = panel("watch-none");
        let session = admin(&web).await;
        let (status, _, answer, _) = call(
            &web,
            Call::post(
                "/api/push",
                json!({"name": "s1", "request": {"image": "alpine", "job_key": "k-{run}", "env": {"W": "{watch}"}}}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert!(answer["error"].as_str().unwrap().contains("--screen-url"));
        let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
        assert_eq!(listed["screen"], false);
    }

    #[tokio::test]
    async fn an_expired_link_opens_nothing() {
        let (web, _dir) = panel("expired");
        let session = admin(&web).await;
        let (_, _, made, _) = call(
            &web,
            Call::post("/api/web/shares", json!({"server": "s1", "days": 1})).cookie(&session),
        )
        .await;
        assert!(
            made["error"].as_str().unwrap().contains("client's name"),
            "{made}"
        );
        let (_, _, made, _) = call(
            &web,
            Call::post(
                "/api/web/shares",
                json!({"server": "s1", "label": "A", "days": 1}),
            )
            .cookie(&session),
        )
        .await;
        let path = made["path"].as_str().unwrap().to_string();
        let (_, headers, ..) = call(&web, Call::get(&path)).await;
        let view = cookie_from(&headers);
        web.shares.lock().unwrap()[0].expires = Some(crate::status::now_unix() - 1);
        let (status, _, _, text) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(text.contains("venceu em"), "{text}");
        // The browser that opened it before is told the same.
        let (_, _, _, text) = call(&web, Call::get("/view").cookie(&view)).await;
        assert!(text.contains("expired on"), "{text}");
        let (status, ..) = call(
            &web,
            Call::post("/api/web/shares", json!({"server": "nope"})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn the_address_is_the_proxys_word_only_from_a_trusted_proxy() {
        let monitor = Monitor::open(&temp_dir("ip"), None).unwrap();
        let web = Web::open(
            monitor,
            &temp_dir("ip2"),
            parse_trust("private").unwrap(),
            None,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.5, 10.0.0.2".parse().unwrap());
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(web.client_ip(ip("127.0.0.1"), &headers), ip("203.0.113.5"));
        assert_eq!(
            web.client_ip(ip("::ffff:172.18.0.3"), &headers),
            ip("203.0.113.5")
        );
        // From the Internet, the header is the visitor's own word.
        assert_eq!(
            web.client_ip(ip("198.51.100.1"), &headers),
            ip("198.51.100.1")
        );
        // A forged first entry does not win over what the proxy appended.
        headers.insert("x-forwarded-for", "10.9.9.9, 198.51.100.2".parse().unwrap());
        assert_eq!(web.client_ip(ip("127.0.0.1"), &headers), ip("198.51.100.2"));
        assert!(parse_trust("10.0.0.0/33").is_err());
        assert_eq!(parse_trust("none").unwrap(), vec![]);
        assert_eq!(parse_trust("172.18.0.0/16, 10.0.0.5").unwrap().len(), 2);
    }

    #[test]
    fn the_access_log_keeps_thirty_days() {
        let (web, dir) = panel("prune");
        let now = 1_800_000_000;
        let old = json!({"at": now - 31 * 86_400, "ip": "198.51.100.1", "who": "admin", "what": "login", "agent": ""});
        let new = json!({"at": now - 29 * 86_400, "ip": "198.51.100.1", "who": "admin", "what": "login", "agent": ""});
        std::fs::write(dir.join(ACCESS_FILE), format!("{old}\n{new}\nnot json\n")).unwrap();
        assert_eq!(web.prune_access(now), 1);
        let text = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains(&(now - 29 * 86_400).to_string()));
    }

    /// Issue #106: a link is bound to its server's address and token, not
    /// to its name. A save, a restore or a removal that changes them pauses
    /// it, says so first, and only the administrator's confirm resumes it.
    #[tokio::test]
    async fn a_link_pauses_when_its_server_changes_until_it_is_confirmed() {
        let (web, _dir) = panel("bound");
        let session = admin(&web).await;
        web.monitor
            .set_reading("s1", json!({"jobs": [{"id": "s1-job"}]}));
        web.monitor
            .set_reading("s2", json!({"jobs": [{"id": "s2-job"}]}));
        let (_, _, made, _) = call(
            &web,
            Call::post(
                "/api/web/shares",
                json!({"server": "s1", "label": "Client A", "can": {"logs": true, "cancel": true}}),
            )
            .cookie(&session),
        )
        .await;
        let id = made["share"]["id"].as_str().unwrap().to_string();
        assert_eq!(made["share"]["state"], "live");
        let (_, headers, _, _) = call(&web, Call::get(made["path"].as_str().unwrap())).await;
        let view = cookie_from(&headers);
        let state = |web: Arc<Web>, view: String| async move {
            call(&web, Call::get("/view/api/state").cookie(&view)).await
        };
        assert_eq!(state(web.clone(), view.clone()).await.0, StatusCode::OK);

        // A restore that points the name s1 at s2's machine: the preview
        // says which links would pause, before anything changes.
        let (_, _, plain, _) =
            call(&web, Call::post("/api/export", json!({})).cookie(&session)).await;
        let mut swapped = plain.clone();
        let s2_url = plain["servers"][1]["url"].clone();
        let s2_token = plain["servers"][1]["token"].clone();
        swapped["servers"][0]["url"] = s2_url;
        swapped["servers"][0]["token"] = s2_token;
        let (status, _, preview, _) = call(
            &web,
            Call::post(
                "/api/import",
                json!({"file": swapped, "replace": true, "preview": true}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        assert_eq!(preview["moved"], json!(["s1"]));
        assert_eq!(preview["links_paused"], json!(["Client A (s1)"]));
        let (status, _, done, _) = call(
            &web,
            Call::post("/api/import", json!({"file": swapped, "replace": true})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{done}");

        // The old client sees nothing of the new machine, and cancels nothing.
        web.monitor
            .set_reading("s1", json!({"jobs": [{"id": "s2-job"}]}));
        let (status, _, answer, _) = state(web.clone(), view.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(answer["paused"], true);
        let (status, ..) = call(
            &web,
            Call::post("/view/api/cancel", json!({"id": "s2-job"})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, ..) = call(&web, Call::get("/view/api/log/s2-job").cookie(&view)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        // The page itself still opens: it says why and waits.
        assert_eq!(
            call(&web, Call::get("/view").cookie(&view)).await.0,
            StatusCode::OK
        );
        let (_, _, list, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
        assert_eq!(list["shares"][0]["state"], "paused");

        // The administrator confirms it for the address the name has now.
        let (status, _, confirmed, _) = call(
            &web,
            Call::post("/api/web/shares/confirm", json!({"id": id})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        assert_eq!(confirmed["share"]["state"], "live");
        assert_eq!(state(web.clone(), view.clone()).await.0, StatusCode::OK);

        // A save with another token pauses it again, and says so.
        let (status, _, saved, _) = call(
            &web,
            Call::post(
                "/api/servers",
                json!({"name": "s1", "url": "https://203.0.113.11:8787", "token": "TOKEN-NEW-0123456789", "fingerprint": "AA".repeat(32)}),
            )
            .cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["links_paused"], json!(["Client A"]));
        assert_eq!(
            state(web.clone(), view.clone()).await.0,
            StatusCode::CONFLICT
        );

        // Removed: nothing to confirm it to; a new s1 does not resume it.
        let (_, _, removed, _) = call(
            &web,
            Call::post("/api/servers/remove", json!({"name": "s1"})).cookie(&session),
        )
        .await;
        assert_eq!(removed["links_paused"], json!([]), "already paused");
        // 0.4.7: the access log says on what each action was, by name.
        let log = std::fs::read_to_string(web.dir.join(ACCESS_FILE)).unwrap();
        let on: Vec<(String, String)> = log
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|l| l["target"].is_string())
            .map(|l| {
                let said = |k: &str| l[k].as_str().unwrap().to_string();
                (said("what"), said("target"))
            })
            .collect();
        let has = |what: &str, target: &str| on.contains(&(what.into(), target.into()));
        assert!(has("POST /api/servers", "s1"), "{on:?}");
        assert!(has("POST /api/servers/remove", "s1"), "{on:?}");
        assert!(!log.contains("TOKEN-NEW") && !log.contains("203.0.113.11"));
        let (_, _, list, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
        assert_eq!(list["shares"][0]["state"], "removed");
        let (status, ..) = call(
            &web,
            Call::post("/api/web/shares/confirm", json!({"id": id})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        call(
            &web,
            Call::post(
                "/api/servers",
                json!({"name": "s1", "url": "https://203.0.113.10:8787", "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)}),
            )
            .cookie(&session),
        )
        .await;
        let (_, _, list, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
        assert_eq!(list["shares"][0]["state"], "paused");

        // Every link of a server, at once.
        let (_, _, gone, _) = call(
            &web,
            Call::post("/api/web/shares/revoke-server", json!({"server": "s1"})).cookie(&session),
        )
        .await;
        assert_eq!(gone["revoked"], 1);
        assert_eq!(
            state(web.clone(), view.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
    }

    /// A link of 0.2.57 has no identity: it is bound to the server its
    /// name names when the panel starts.
    #[test]
    fn a_link_of_0_2_57_is_bound_at_the_first_start() {
        let (web, dir) = panel("bound-old");
        let old = json!([
            {"id": "aaaa0001", "server": "s1", "label": "A", "sha256": "0".repeat(64), "created": 1, "can": {"logs": true, "screen": false, "control": false, "cancel": false}},
            {"id": "aaaa0002", "server": "gone", "label": "B", "sha256": "1".repeat(64), "created": 1}
        ]);
        drop(web);
        std::fs::write(dir.join(SHARES_FILE), old.to_string()).unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, Vec::new(), None).unwrap();
        let shares = web.shares.lock().unwrap().clone();
        let now = crate::status::now_unix();
        assert_eq!(web.state_of(&shares[0], now), "live");
        assert_eq!(web.state_of(&shares[1], now), "removed");
        let kept = std::fs::read_to_string(dir.join(SHARES_FILE)).unwrap();
        assert!(kept.contains("\"bound\""));
        assert!(!kept.contains("TOKEN-ONE"), "a hash, never the token");
    }

    /// 0.4.7: names and ids only, whatever else the body holds.
    #[test]
    fn an_actions_target_is_the_names_in_it_and_never_a_value() {
        let (web, dir) = panel("target");
        web.monitor.set_upcoming(
            "s1",
            json!({}),
            json!({"repeats": [{"id": "0123456789abcdef", "job_key": "acme_daily"}]}),
        );
        let on = |body: Value| target_in(&web.monitor, &body);
        for (body, said) in [
            (
                json!({"name": "s1", "id": "0123456789abcdef"}),
                "s1 · acme_daily (0123456789ab)",
            ),
            (json!({"name": "s1", "id": "ffff"}), "s1 · ffff"),
            (json!({"name": "s1", "draining": true}), "s1 · pause"),
            (
                json!({"name": "s1", "id": "ffff", "to": "s2", "test": true}),
                "s1 · ffff · → s2",
            ),
            (
                json!({"name": "s1", "id": "ffff", "act": "keep"}),
                "s1 · ffff · keep",
            ),
            (
                json!({"names": ["s1", "s2"], "restart": true}),
                "s1 · s2 · restart",
            ),
            (json!({"name": "PORTAL", "value": "fake-secret"}), "PORTAL"),
            (
                json!({"name": "s1", "robot": "ACME-1", "path": "fake-secret.pdf"}),
                "s1 · ACME-1",
            ),
            (
                json!({"name": "s1", "shared": true, "path": "x"}),
                "s1 · shared",
            ),
            (json!({"copy": "1700000000-change"}), "1700000000-change"),
            (
                json!({"copy": "1700000000-change", "preview": true}),
                "1700000000-change · preview",
            ),
            (
                json!({"name": "s1", "url": "https://203.0.113.9", "token": "fake-secret",
                    "request": {"env": {"A": "fake-secret"}}, "password": "fake-secret"}),
                "s1",
            ),
        ] {
            assert_eq!(on(body).as_deref(), Some(said));
        }
        assert_eq!(on(json!({"password": "fake-secret", "file": {}})), None);
        assert_eq!(on(json!({"name": "a\nb"})), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue #106: wrong tries cannot fill the disk. A blocked address
    /// writes its first `429` and then the 10th, 100th...; the file keeps
    /// its newest half past `ACCESS_MAX_BYTES`; the page reads its end.
    #[tokio::test]
    async fn wrong_links_cannot_fill_the_access_log() {
        let (web, dir) = panel("flood");
        for _ in 0..2000 {
            call(&web, Call::get(&format!("/v/{}", "f".repeat(64)))).await;
        }
        let text = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        let whats: Vec<String> = text
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["what"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(
            whats.iter().filter(|w| *w == "link_refused").count(),
            MAX_FAILURES as usize
        );
        let blocked: Vec<&String> = whats
            .iter()
            .filter(|w| w.starts_with("link_blocked"))
            .collect();
        assert_eq!(
            blocked,
            [
                "link_blocked",
                "link_blocked x10",
                "link_blocked x100",
                "link_blocked x1000"
            ]
        );
        let wrong = wrong_by_address(&web.access_page(false), 0);
        assert_eq!(wrong.len(), 1);
        assert_eq!(wrong[0]["refused"], MAX_FAILURES);
        assert_eq!(wrong[0]["blocked"], 1000);

        // Past the cap, the newest half stays, from a whole line.
        let line = json!({"at": crate::status::now_unix(), "ip": "198.51.100.9", "who": "link", "what": "link_refused", "agent": "x".repeat(150)}).to_string() + "\n";
        let lines = (ACCESS_MAX_BYTES as usize / line.len()) + 10;
        std::fs::write(dir.join(ACCESS_FILE), line.repeat(lines)).unwrap();
        web.note(
            "198.51.100.10".parse().unwrap(),
            &HeaderMap::new(),
            "admin",
            "login",
        );
        let len = std::fs::metadata(dir.join(ACCESS_FILE)).unwrap().len();
        assert!(len <= ACCESS_MAX_BYTES / 2 + 1024, "{len}");
        let text = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(text
            .lines()
            .all(|l| serde_json::from_str::<Value>(l).is_ok()));
        assert!(
            text.ends_with("\"login\",\"who\":\"admin\"}\n") || text.contains("\"what\":\"login\"")
        );
        // The page reads only the end: its newest line first.
        let page = web.access_page(false);
        assert_eq!(page[0]["what"], "login");
        assert!(page.len() <= ACCESS_PAGE);
        assert!(read_tail(&dir.join(ACCESS_FILE), 1000).len() <= 1000);
    }

    /// The compose file names the image of this release, not `latest`, as
    /// the relay's does (`relay::tests`): an update is the operator's.
    #[test]
    fn the_compose_file_names_this_release() {
        let compose = include_str!("../examples/monitor/compose.yml");
        let image = format!(
            "ghcr.io/nailtongomes/shutup-and-run-monitor:{}",
            env!("CARGO_PKG_VERSION")
        );
        assert!(
            compose.contains(&image),
            "examples/monitor/compose.yml: {image}"
        );
    }

    #[tokio::test]
    async fn the_analysis_link_is_on_changes_every_day_and_names_nothing() {
        let (web, dir) = panel("analysis");
        // On from the first start, with a key of its own, mode 600.
        let file: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ANALYSIS_FILE)).unwrap())
                .unwrap();
        assert_eq!(file["key"].as_str().unwrap().len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(ANALYSIS_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Only the administrator sees today's link.
        let (status, _, _, _) = call(&web, Call::get("/api/web/analysis")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let session = admin(&web).await;
        let (_, _, info, _) = call(&web, Call::get("/api/web/analysis").cookie(&session)).await;
        assert_eq!(info["on"], true);
        let path = info["path"].as_str().unwrap().to_string();
        assert_eq!(path.len(), "/a/".len() + 64);
        let now = crate::status::now_unix();
        let key = file["key"].as_str().unwrap();
        assert_eq!(
            path,
            format!(
                "/a/{}",
                crate::analysis::secret_of(key.as_bytes(), crate::analysis::day_of(now))
            )
        );

        web.monitor.set_reading(
            "s1",
            json!({"jobs": [{"id": "s1-job", "job_key": "CPF-000.000.000-00", "concurrency_key": "client-a",
                "image": "ghcr.io/acme/robot:1", "phase": "running", "started_at": now - 60}]}),
        );
        let (_, _, made, _) = call(
            &web,
            Call::post(
                "/api/web/shares",
                json!({"server": "s1", "label": "Cliente Acme", "can": {"logs": true, "cancel": true}}),
            )
            .cookie(&session),
        )
        .await;
        assert!(made["path"].is_string());

        // `?ended=0`: the page's last reading only, no call to a server.
        let today = format!("{path}?ended=0");
        let (status, headers, body, text) = call(&web, Call::get(&today)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers["x-robots-tag"], "noindex, nofollow");
        for secret in [
            "203.0.113.",
            "TOKEN-ONE",
            "TOKEN-TWO",
            "Cliente Acme",
            "CPF-",
            "client-a",
            "s1-job",
            "acme",
            "\"s1\"",
            "\"s2\"",
            key,
            &path[3..],
            "198.51.100.",
        ] {
            assert!(!text.contains(secret), "{secret} in the analysis");
        }
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
        let servers = body["servers"].as_array().unwrap();
        assert_eq!(servers.len(), 2);
        assert!(servers[0]["id"].as_str().unwrap().starts_with("s-"));
        assert_ne!(servers[0]["id"], servers[1]["id"]);
        assert_eq!(servers[0]["running"]["rows"].as_array().unwrap().len(), 1);
        let (status, _, small, compact_text) =
            call(&web, Call::get(&format!("{path}?compact=1"))).await;
        assert_eq!(status, StatusCode::OK);
        for report in [&small, &body] {
            crate::contract::check_value_schema("analysis-report.schema.json", report);
        }
        assert_eq!(small["summary"], body["summary"]);
        assert_eq!(small["servers"][0]["id"], servers[0]["id"]);
        assert!(!compact_text.contains("rows"));
        for secret in [
            "TOKEN-ONE",
            "Cliente Acme",
            "s1-job",
            "acme",
            "203.0.113.",
            key,
        ] {
            assert!(!compact_text.contains(secret));
        }
        assert_eq!(body["panel"]["links"]["total"], 1);
        assert_eq!(body["panel"]["links"]["by_state"]["live"], 1);
        assert_eq!(body["panel"]["links"]["allowing"]["cancel"], 1);
        assert!(body["about"].as_array().unwrap().len() > 3);
        // What the panel noticed rides along, pseudonymous like the rest.
        let observation = &body["observation"];
        assert!(observation["findings"].is_array(), "{observation}");
        assert_eq!(observation["hour_columns"][0], "hour");
        assert_eq!(observation["base_days"], crate::observe::BASE_DAYS);
        // Every visit is in the access log, as "analysis", never the secret.
        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(log.contains("\"what\":\"analysis_opened\""));
        assert!(!log.contains(&path[3..]));
        // The pseudonyms hold while the key does.
        let (_, _, again, _) = call(&web, Call::get(&today)).await;
        assert_eq!(again["servers"][0]["id"], servers[0]["id"]);

        // A new key: the old link stops at once, and the pseudonyms change.
        let (_, _, rotated, _) = call(
            &web,
            Call::post("/api/web/analysis/rotate", json!({})).cookie(&session),
        )
        .await;
        let new_path = rotated["path"].as_str().unwrap().to_string();
        assert_ne!(new_path, path);
        assert_eq!(call(&web, Call::get(&today)).await.0, StatusCode::NOT_FOUND);
        let (status, _, fresh, _) = call(&web, Call::get(&format!("{new_path}?ended=0"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(fresh["servers"][0]["id"], servers[0]["id"]);

        // Off: refused, today's included; on again: the same link.
        let (_, _, off, _) = call(
            &web,
            Call::post("/api/web/analysis", json!({"on": false})).cookie(&session),
        )
        .await;
        assert_eq!(off["on"], false);
        assert!(off["path"].is_null());
        let fresh_path = format!("{new_path}?ended=0");
        assert_eq!(
            call(&web, Call::get(&fresh_path)).await.0,
            StatusCode::NOT_FOUND
        );
        call(
            &web,
            Call::post("/api/web/analysis", json!({"on": true})).cookie(&session),
        )
        .await;
        assert_eq!(call(&web, Call::get(&fresh_path)).await.0, StatusCode::OK);

        // Wrong ones count with the links' and the credential's: ten from
        // one address, and the next wrong one waits; a right one still opens.
        let mut wrong =
            Call::get("/a/0000000000000000000000000000000000000000000000000000000000000000");
        wrong.peer = "198.51.100.99";
        let wrong_path = wrong.path;
        for _ in 0..MAX_FAILURES - 1 {
            let mut c = Call::get(wrong_path);
            c.peer = "198.51.100.99";
            assert_eq!(call(&web, c).await.0, StatusCode::NOT_FOUND);
        }
        assert_eq!(call(&web, wrong).await.0, StatusCode::NOT_FOUND);
        let mut c = Call::get(wrong_path);
        c.peer = "198.51.100.99";
        assert_eq!(call(&web, c).await.0, StatusCode::TOO_MANY_REQUESTS);
        let mut right = Call::get(&fresh_path);
        right.peer = "198.51.100.99";
        assert_eq!(call(&web, right).await.0, StatusCode::OK);
        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(log.contains("analysis_refused") && log.contains("analysis_blocked"));
    }

    /// The ended jobs are asked of the server for the answer, at most once
    /// a minute through the link, with the server's own token.
    #[tokio::test]
    async fn the_analysis_reads_ended_jobs_once_a_minute() {
        use axum::extract::RawQuery;
        let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let stub = Router::new().route(
            "/v1/jobs",
            axum::routing::get(move |headers: HeaderMap, RawQuery(q): RawQuery| {
                let seen = seen.clone();
                async move {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer TOKEN-ONE-0123456789");
                    seen.lock().unwrap().push(q.unwrap_or_default());
                    Json(json!({"state": "ended", "jobs": [
                        {"id": "job-a", "job_key": "CPF-000.000.000-00", "image": "ghcr.io/acme/robot:1",
                         "started_at": 10, "ended_at": 70, "duration_secs": 60, "exit_code": 1,
                         "reason": "exited", "oom_killed": false, "cpu_ms": 5, "memory_peak_bytes": 100,
                         "network_bytes": 1, "disk_bytes": 2}
                    ]}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, stub).await });

        let dir = temp_dir("analysis-ended");
        std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [{"name": "s1", "url": format!("http://127.0.0.1:{port}"), "token": "TOKEN-ONE-0123456789", "fingerprint": ""}]})
                .to_string(),
        )
        .unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap();
        let path = web.analysis_public(crate::status::now_unix())["path"]
            .as_str()
            .unwrap()
            .to_string();
        let (status, _, body, text) = call(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(!text.contains("CPF-") && !text.contains("job-a") && !text.contains("127.0.0.1"));
        let ended = &body["servers"][0]["ended"];
        assert_eq!(ended["source"], "read now");
        assert_eq!(ended["rows"].as_array().unwrap().len(), 1);
        assert_eq!(ended["summary"]["reasons"]["exited"], 1);
        assert_eq!(
            asked.lock().unwrap().as_slice(),
            [format!(
                "state=ended&limit={}",
                crate::analysis::ENDED_DEFAULT
            )]
        );
        let (_, _, compact, _) =
            call(&web, Call::get(&format!("{path}?compact=1&ended=500"))).await;
        assert_eq!(compact["summary"]["ended_sample"]["jobs"], 0);
        assert_eq!(asked.lock().unwrap().len(), 1);
        // Again within the minute: the same answer, nothing asked.
        let (_, _, again, _) = call(&web, Call::get(&path)).await;
        assert_eq!(again["generated_at"], body["generated_at"]);
        assert_eq!(asked.lock().unwrap().len(), 1);
        // More than the most: the most.
        call(&web, Call::get(&format!("{path}?ended=9999"))).await;
        assert_eq!(
            asked.lock().unwrap().last().unwrap(),
            &format!("state=ended&limit={}", crate::analysis::ENDED_MAX)
        );
    }
}
