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
use analysis_link::*;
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

use {beats_link::*, client::*, gate::*, screens::*, shares::*, watches::*};

pub use command::{cli, serve, usage};
pub use screens::screen_router;

mod actions;
mod alerts;
mod analysis_link;
mod app_tools;
mod apps;
mod beats_link;
mod client;
mod code;
mod command;
mod desktop;
mod downloads;
mod fault;
mod files;
mod gate;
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
mod screens;
mod share_tools;
mod shared;
mod shares;
mod visits;
mod watches;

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

#[cfg(test)]
mod tests;
