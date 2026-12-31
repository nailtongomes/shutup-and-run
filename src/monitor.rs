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
pub(crate) use screens::*;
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

/// One server: its address, its token and its certificate's fingerprint.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    pub url: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    /// Words the person gives it (0.4.10): `scripts` makes it take small
    /// scripts from the web panel, any other says where one may run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

/// A server with a label, for the web panel's small scripts.
#[derive(Clone, Debug)]
pub(crate) struct Labelled {
    pub(crate) name: String,
    pub(crate) display_name: String,
    pub(crate) labels: Vec<String>,
}

const MAX_LABELS: usize = 12;

/// Lowercase, one of each: letters, digits, `-` and `_`.
fn labels_checked(labels: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for label in labels {
        let label = label.trim().to_lowercase();
        if label.is_empty() || out.contains(&label) {
            continue;
        }
        if label.chars().count() > 24
            || !label
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(format!(
                "label {label:?}: 1 to 24 letters, digits, '-' or '_'"
            ));
        }
        out.push(label);
    }
    if out.len() > MAX_LABELS {
        return Err(format!("at most {MAX_LABELS} labels"));
    }
    Ok(out)
}

/// How one push of a small script went.
#[derive(Debug)]
pub(crate) enum RunSent {
    /// Its status, its `Retry-After` and its body.
    Answer(u16, Option<u64>, Value),
    /// The connection was not made: nothing was sent.
    Never,
    /// Sent, and no whole answer came.
    Unknown,
}

impl Server {
    /// What a web panel's client link is bound to (0.2.58): the address
    /// and the token, hashed. The same name on another machine, or with
    /// another token, is another server, and a link of the old one pauses.
    pub(crate) fn identity(&self) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(format!("{}\n{}", self.url, self.token).as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// The web panel's client links of one server, for the monitor to say
/// which would pause: each one's label (or id) and the identity it is
/// bound to. Set by the web panel; the PC's monitor has none.
pub(crate) type LinksOf = Box<dyn Fn(&str) -> Vec<(String, String)> + Send + Sync>;

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("name", &self.name)
            .field("url", &self.url)
            .field("token", &"***")
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

impl Server {
    /// The same server with its URL and fingerprint in one spelling, or why
    /// not. An error never repeats the token.
    pub fn checked(mut self) -> Result<Server, String> {
        self.name = self.name.trim().to_string();
        let name_ok = (1..=40).contains(&self.name.chars().count())
            && self
                .name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '));
        if !name_ok {
            return Err(format!(
                "name {:?}: 1 to 40 letters, digits, spaces, '-', '_' or '.'",
                self.name
            ));
        }
        self.display_name = checked_display_name(&self.display_name)?;
        self.labels = labels_checked(&self.labels)?;
        self.url = origin(&self.url)?;
        self.token = self.token.trim().to_string();
        if !(16..=512).contains(&self.token.len())
            || !self.token.chars().all(|c| c.is_ascii_graphic())
        {
            return Err(
                "the token is 16 to 512 visible characters, the server's SHUTUP_AND_RUN_TOKEN"
                    .to_string(),
            );
        }
        if self.url.starts_with("https://") && route_of(&self.url).is_some() {
            // Through a relay (0.2.50): the relay's certificate, checked
            // against the authorities Mozilla trusts, or pinned like a
            // relay's when it is self-signed.
            self.fingerprint = match self.fingerprint.trim() {
                "" => String::new(),
                raw => normalize_fingerprint(raw).ok_or(
                    "the relay's certificate fingerprint is 64 hex digits, or empty for a certificate of a public authority",
                )?,
            };
        } else if self.url.starts_with("https://") {
            self.fingerprint = normalize_fingerprint(&self.fingerprint).ok_or(
                "an https server needs its certificate's SHA-256 fingerprint, 64 hex digits, as its install printed it",
            )?;
        } else {
            self.fingerprint.clear();
        }
        Ok(self)
    }
}

/// `monitor.json`.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book {
    #[serde(default)]
    pub servers: Vec<Server>,
    /// Named values a request takes as `{{kv.NAME}}`, put in at send time.
    /// The page shows the names, never a value again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kv: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<Template>,
    /// The relays of internet sharing: their PCs, read from `GET /pcs`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relays: Vec<RelayServer>,
}

impl std::fmt::Debug for Book {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Book")
            .field("servers", &self.servers)
            .field("kv", &self.kv.keys().collect::<Vec<_>>())
            .field("templates", &self.templates)
            .field("relays", &self.relays)
            .finish()
    }
}

/// Optional template contract: `true` explicitly permits an empty value.
/// The names go to the panel; values never do.
pub type RequiredEnv = BTreeMap<String, bool>;
fn required_env_checked(required: &RequiredEnv) -> Result<(), String> {
    if required.len() > 100
        || required.keys().any(|n| {
            n.is_empty()
                || n.len() > 128
                || !n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || n.as_bytes()[0].is_ascii_digit()
        })
    {
        return Err("required_env: at most 100 valid environment variable names".into());
    }
    Ok(())
}
fn require_env(request: &Value, required: &RequiredEnv) -> Result<(), String> {
    required_env_checked(required)?;
    for (name, allow_empty) in required {
        let value = request
            .get("env")
            .and_then(|e| e.get(name))
            .and_then(Value::as_str);
        match value {
            None => return Err(format!("required environment variable {name} is missing")),
            Some("") if !allow_empty => {
                return Err(format!("required environment variable {name} is empty"))
            }
            Some(value) if value.contains("{{") => {
                return Err(format!(
                    "required environment variable {name} has an unresolved reference"
                ))
            }
            _ => {}
        }
    }
    Ok(())
}

/// A burst kept by name: its request, its count and, if any, its server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub required_env: RequiredEnv,
    pub name: String,
    pub request: Value,
    #[serde(default = "one")]
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// A command for several servers (0.3.16): their names, `server` unset.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<String>,
    /// A script that may run twice at once on one server (0.4.1).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlap: bool,
    /// What it is for, in the person's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 1 to `max` letters, digits, spaces, '-', '_' or '.'.
fn plain_name(name: &str, max: usize) -> bool {
    (1..=max).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
}

pub const MAX_KV: usize = 200;
pub const MAX_TEMPLATES: usize = 200;
const MAX_KV_VALUE: usize = 64 * 1024;

/// `API_TOKEN`, `cliente.acme`: what `{{kv.NAME}}` can name.
fn valid_kv_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn kv_checked(name: &str, value: &str) -> Result<(), String> {
    if !valid_kv_name(name) {
        return Err(format!(
            "name {name:?}: 1 to 64 letters, digits, '_', '-' or '.'"
        ));
    }
    if value.is_empty() || value.len() > MAX_KV_VALUE {
        return Err(format!("the value of {name} is 1 byte to 64 KiB"));
    }
    Ok(())
}

impl Template {
    fn checked(mut self) -> Result<Template, String> {
        required_env_checked(&self.required_env)?;
        self.name = self.name.trim().to_string();
        let name_ok = (1..=60).contains(&self.name.chars().count())
            && self
                .name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '));
        if !name_ok {
            return Err(format!(
                "template name {:?}: 1 to 60 letters, digits, spaces, '-', '_' or '.'",
                self.name
            ));
        }
        burst_checked(&self.request, self.count)
            .map_err(|e| format!("template {}: {e}", self.name))?;
        self.server = self.server.filter(|s| !s.trim().is_empty());
        if self.servers.len() > MAX_SERVERS || self.servers.iter().any(|s| !plain_name(s, 40)) {
            return Err(format!(
                "template {}: servers are the names of at most {MAX_SERVERS} servers",
                self.name
            ));
        }
        self.note = self
            .note
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());
        if self.note.as_ref().is_some_and(|n| n.chars().count() > 300) {
            return Err(format!(
                "template {}: the note is at most 300 characters",
                self.name
            ));
        }
        Ok(self)
    }
}

impl Book {
    fn checked(self) -> Result<Book, String> {
        let mut servers: Vec<Server> = Vec::new();
        for server in self.servers {
            let server = server.checked()?;
            if servers.iter().any(|s| s.name == server.name) {
                return Err(format!("{:?} is there twice", server.name));
            }
            servers.push(server);
        }
        if servers.len() > MAX_SERVERS {
            return Err(format!("at most {MAX_SERVERS} servers"));
        }
        for (name, value) in &self.kv {
            kv_checked(name, value)?;
        }
        if self.kv.len() > MAX_KV {
            return Err(format!("at most {MAX_KV} values"));
        }
        let mut templates: Vec<Template> = Vec::new();
        for template in self.templates {
            let template = template.checked()?;
            if templates.iter().any(|t| t.name == template.name) {
                return Err(format!("template {:?} is there twice", template.name));
            }
            templates.push(template);
        }
        if templates.len() > MAX_TEMPLATES {
            return Err(format!("at most {MAX_TEMPLATES} templates"));
        }
        let mut relays: Vec<RelayServer> = Vec::new();
        for relay in self.relays {
            let relay = relay.checked()?;
            if relays.iter().any(|r| r.name == relay.name) {
                return Err(format!("relay {:?} is there twice", relay.name));
            }
            relays.push(relay);
        }
        if relays.len() > MAX_RELAYS {
            return Err(format!("at most {MAX_RELAYS} relays"));
        }
        Ok(Book {
            servers,
            kv: self.kv,
            templates,
            relays,
        })
    }
}

/// The user's own folder: `%LOCALAPPDATA%\shutup-and-run` on Windows,
/// `~/.config/shutup-and-run` elsewhere. Not the worker's: these are the
/// tokens of other machines, and only this user reads them.
pub fn dir() -> PathBuf {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(|base| PathBuf::from(base).join("shutup-and-run"))
            .unwrap_or_else(crate::wsl::data_dir);
    }
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(base).join("shutup-and-run");
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(".config")
        .join("shutup-and-run")
}

pub fn read_book(dir: &Path) -> Result<Book, String> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Book>(&bytes)
            .map_err(|e| e.to_string())
            .and_then(Book::checked)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Book::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Mode 600, through a temporary file, so a half-written list never stays.
fn write_book(dir: &Path, book: &Book) -> Result<(), String> {
    let text = serde_json::to_string_pretty(book).map_err(|e| e.to_string())? + "\n";
    write_private(dir, FILE, &text)
}

/// A file of this user's folder, mode 600, through a temporary file.
pub(crate) fn write_private(dir: &Path, name: &str, text: &str) -> Result<(), String> {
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

/// `https://host:port`: the address only, nothing a token could hide in.
/// Plain `http` only to this PC, an SSH tunnel.
fn origin(raw: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|e| format!("URL {:?}: {e}", raw.trim()))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the URL carries no user or password: the token has its own field".into());
    }
    let only = "the URL is the server's address only, such as https://203.0.113.10:8787, or its route on your relay, https://relay.example.com:7000/s/ID";
    if url.query().is_some() || url.fragment().is_some() {
        return Err(only.into());
    }
    // A server reached through the operator's relay (0.2.50): its route.
    let route = match url.path() {
        "/" => String::new(),
        path => match path.strip_prefix("/s/").map(|id| id.trim_end_matches('/')) {
            Some(id) if crate::internet::valid_word(id, 1..=64) => format!("/s/{id}"),
            _ => return Err(only.into()),
        },
    };
    let host = url.host_str().ok_or("the URL has no host")?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(host) => {}
        "http" => {
            return Err(
                "plain http only to this PC (an SSH tunnel to http://127.0.0.1:PORT): the token would cross the network in clear"
                    .into(),
            )
        }
        other => return Err(format!("{other}: the URL starts with https://")),
    }
    let port = url.port_or_known_default().unwrap_or(443);
    Ok(format!("{}://{host}:{port}{route}", url.scheme()))
}

/// The route of a server reached through a relay, `/s/ID`, in a URL that
/// `origin` gave; `None` for a server's own address.
fn route_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.find('/').map(|i| &rest[i..])
}

/// `host:port` of a URL that `origin` gave.
fn address_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "[::1]")
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `AB:CD:...` from what a person pastes: the install's line, `openssl
/// x509 -fingerprint -sha256` (`sha256 Fingerprint=AB:CD...`), with or
/// without colons, either case.
pub fn normalize_fingerprint(raw: &str) -> Option<String> {
    let hex: String = raw
        .rsplit('=')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !matches!(c, ':' | ' ' | '-'))
        .collect::<String>()
        .to_ascii_uppercase();
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| {
        hex.as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect::<Vec<_>>()
            .join(":")
    })
}

// ---------------------------------------------------------------------------
// Talking to a server

/// How long a reading's connection waits for the next one. Less than the 10
/// seconds after which a server closes one that says nothing
/// (`HEADER_READ_TIMEOUT` in `src/main.rs`): a request sent on a connection
/// that is being closed fails.
const KEPT_IDLE: Duration = Duration::from_secs(6);

/// What reads one server again and again (0.4.13): the same client, so that
/// a page's calls share a connection and a later reading resumes the TLS
/// session, which costs the server a third of a new one, through a relay
/// (one request per connection) too. Never for what starts or changes
/// something: that goes on a connection of its own, as ever.
struct Reader {
    url: String,
    fingerprint: String,
    client: reqwest::Client,
    seen: Arc<Mutex<Option<String>>>,
}

/// A client, and where it notes the certificate a server showed.
type Asking = (reqwest::Client, Arc<Mutex<Option<String>>>);

/// Straight to the server: no proxy from the environment, no redirect.
fn client(
    url: &str,
    fingerprint: &str,
    seen: Arc<Mutex<Option<String>>>,
) -> Result<reqwest::Client, String> {
    client_builder(url, fingerprint, seen)?
        .build()
        .map_err(|e| e.to_string())
}

fn client_builder(
    url: &str,
    fingerprint: &str,
    seen: Arc<Mutex<Option<String>>>,
) -> Result<reqwest::ClientBuilder, String> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!(
            "shutup-and-run-monitor/",
            env!("CARGO_PKG_VERSION")
        ));
    if url.starts_with("https://") && fingerprint.is_empty() && route_of(url).is_some() {
        // Through a relay with a certificate of a public authority.
        let config = crate::tls::client_config(None)?;
        builder = builder.use_preconfigured_tls((*config).clone());
    } else if url.starts_with("https://") {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(crate::tls::Pinned::new(fingerprint, seen)))
            .with_no_client_auth();
        builder = builder.use_preconfigured_tls(config);
    }
    Ok(builder)
}

/// Where GitHub sends `upgrade::LATEST_URL`. Not through `client`, whose
/// certificates are the servers': public authorities, and the proxy of the
/// environment, when there is one.
async fn newest_release() -> Option<String> {
    let config = crate::tls::client_config(None).ok()?;
    let answer = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .user_agent("shutup-and-run")
        .use_preconfigured_tls((*config).clone())
        .build()
        .ok()?
        .head(crate::upgrade::LATEST_URL)
        .send()
        .await
        .ok()?;
    let location = answer.headers().get(header::LOCATION)?;
    location.to_str().ok().map(str::to_string)
}

/// Why a read failed, and whether to keep reading.
#[derive(Clone, Debug, PartialEq)]
enum Fail {
    Stop(&'static str, String),
    Keep(&'static str, String),
}

struct Answer {
    health: Value,
    jobs: Value,
    metrics: Metrics,
    /// `GET /v1/jobs?state=ended`, 0.2.38: None when not asked this time
    /// (`/metrics` counts no other ended job, 0.2.62); Some(None) from a
    /// server before 0.2.38.
    ended: Option<Option<Value>>,
    ended_mark: String,
    /// `GET /v1/repeats`, 0.2.60: read only when `/health` says the server
    /// has some.
    repeats: Option<Value>,
    /// `GET /v1/diagnostics`, 0.2.61: None when not asked this time;
    /// Some(None) when asked and a server before 0.2.61 had none.
    diagnostics: Option<Option<Value>>,
}

/// One request with the token, its answer read up to `MAX_ANSWER`: the
/// status, `Retry-After` and the body.
async fn send(
    client: &reqwest::Client,
    server: &Server,
    method: reqwest::Method,
    path: &str,
    json: Option<&Value>,
    seen: &Mutex<Option<String>>,
) -> Result<(u16, Option<u64>, Vec<u8>), Fail> {
    let mut request = client
        .request(method, format!("{}{path}", server.url))
        .bearer_auth(&server.token)
        .header("x-request-id", crate::request_id::current());
    if let Some(json) = json {
        request = request.json(json);
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| send_failed(&e, server, seen))?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if status >= 400 {
        crate::request_id::upstream(
            status,
            retry_after,
            response
                .headers()
                .get("cf-ray")
                .and_then(|v| v.to_str().ok()),
        );
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| send_failed(&e, server, seen))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_ANSWER {
            return Err(Fail::Keep(
                SERVER_ERROR,
                format!("{path}: an answer over {MAX_ANSWER} bytes"),
            ));
        }
    }
    Ok((status, retry_after, body))
}

async fn call(
    client: &reqwest::Client,
    server: &Server,
    method: reqwest::Method,
    path: &str,
    seen: &Mutex<Option<String>>,
) -> Result<Vec<u8>, Fail> {
    let (status, _, body) = send(client, server, method, path, None, seen).await?;
    match status {
        200..=299 => Ok(body),
        401 => Err(Fail::Stop(TOKEN_REJECTED, format!("{path}: 401"))),
        403 => Err(Fail::Stop(BANNED, format!("{path}: 403"))),
        _ => Err(Fail::Keep(
            SERVER_ERROR,
            format!("{path}: {status} {}", error_text(&body)),
        )),
    }
}

fn send_failed(e: &reqwest::Error, server: &Server, seen: &Mutex<Option<String>>) -> Fail {
    if let Some(got) = seen.lock().expect("seen").clone() {
        if got != server.fingerprint {
            return Fail::Keep(
                CERT_CHANGED,
                format!(
                    "the server presents {got}; this monitor has {}",
                    server.fingerprint
                ),
            );
        }
    }
    Fail::Keep(UNREACHABLE, chain(e))
}

/// The error and its causes on one line: "connection refused" is in there.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let line = cause.to_string();
        if !text.contains(&line) {
            text.push_str(": ");
            text.push_str(&line);
        }
        source = cause.source();
    }
    text.chars().take(300).collect()
}

/// A refusal's `error`, else the start of the body.
fn error_text(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(String::from))
        .filter(|text| !text.contains('<'))
        .unwrap_or_else(|| {
            "upstream returned an invalid response; check the task state before retrying".into()
        })
        .chars()
        .take(200)
        .collect()
}

// Older workers may lack optional routes. Authentication failures still stop
// this machine immediately, including when its token expires during a cycle.
async fn optional_json(
    client: &reqwest::Client,
    server: &Server,
    path: &str,
    seen: &Mutex<Option<String>>,
) -> Result<Option<Value>, Fail> {
    match call(client, server, reqwest::Method::GET, path, seen).await {
        Ok(body) => Ok(serde_json::from_slice(&body).ok()),
        Err(fail @ Fail::Stop(..)) => Err(fail),
        Err(Fail::Keep(..)) => Ok(None),
    }
}

/// The last ended jobs are asked again only when `/metrics` counts another
/// one, or after this many seconds (0.2.62): one request less per server
/// every 15 seconds, and a query less on the server.
const ENDED_AGAIN_SECS: i64 = 120;

/// What the last reading of one server already holds: the mark of its
/// ended jobs and when they were read.
#[derive(Clone, Default)]
struct Before {
    ended_mark: Option<String>,
    ended_at: Option<i64>,
}

async fn read(
    (client, seen): Asking,
    server: &Server,
    diagnose: bool,
    before: Before,
    now: i64,
) -> Result<Answer, Fail> {
    let json = |bytes: Vec<u8>, path: &str| {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| Fail::Keep(SERVER_ERROR, format!("{path}: not JSON: {e}")))
    };
    let get = reqwest::Method::GET;
    let health = json(
        call(&client, server, get.clone(), "/health", &seen).await?,
        "/health",
    )?;
    let jobs_path = "/v1/jobs?state=running";
    let jobs = json(
        call(&client, server, get.clone(), jobs_path, &seen).await?,
        jobs_path,
    )?;
    let metrics = parse_metrics(&String::from_utf8_lossy(
        &call(&client, server, get.clone(), "/metrics", &seen).await?,
    ));
    let mark = ended_mark(&metrics);
    let same = before.ended_mark.as_deref() == Some(mark.as_str())
        && before
            .ended_at
            .is_some_and(|at| now - at < ENDED_AGAIN_SECS);
    // A server before 0.2.38 answers 400 here: the rest still stands.
    let ended = if same {
        None
    } else {
        Some(optional_json(&client, server, ENDED_PATH, &seen).await?)
    };
    let diagnose = diagnose && has_diagnostics(&health);
    let repeats = if health["repeats"].as_u64().unwrap_or(0) > 0 {
        optional_json(&client, server, "/v1/repeats", &seen).await?
    } else {
        None
    };
    let diagnostics = if diagnose {
        Some(
            optional_json(&client, server, "/v1/diagnostics", &seen)
                .await?
                .filter(Value::is_object),
        )
    } else {
        None
    };
    Ok(Answer {
        health,
        jobs,
        metrics,
        ended,
        ended_mark: mark,
        repeats,
        diagnostics,
    })
}

/// The last jobs that ended, for the page's table (its first 20) and the
/// failures of the last hour (0.3.8: 100, so that a busy server's hour is
/// covered; the page says when it is not, `hourPartial` in app.js).
const ENDED_PATH: &str = "/v1/jobs?state=ended&limit=100";

/// The few lines of `/metrics` the page shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Metrics {
    /// Refusals since the server's process started, by reason.
    pub refusals: BTreeMap<String, f64>,
    /// Jobs in the server's history that have ended, by reason.
    pub ended: BTreeMap<String, f64>,
    /// When each image was last prepared, since the process started.
    pub images: BTreeMap<String, f64>,
    pub prepare_failures: f64,
    pub pulls: f64,
    pub pull_secs: f64,
    pub starts: f64,
    pub start_secs: f64,
}

pub fn parse_metrics(text: &str) -> Metrics {
    let mut m = Metrics::default();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((left, value)) = line.rsplit_once(' ') else {
            continue;
        };
        let Ok(value) = value.parse::<f64>() else {
            continue;
        };
        let (name, labels) = left.split_once('{').map_or((left, ""), |(name, rest)| {
            (name, rest.trim_end_matches('}'))
        });
        let label = |key: &str| -> Option<String> {
            let start = labels.find(&format!("{key}=\""))? + key.len() + 2;
            let end = labels[start..].find('"')? + start;
            Some(labels[start..end].to_string())
        };
        match name {
            "shutup_and_run_refusals_total" => {
                if let Some(reason) = label("reason") {
                    m.refusals.insert(reason, value);
                }
            }
            "shutup_and_run_jobs_ended" => {
                if let Some(reason) = label("reason") {
                    m.ended.insert(reason, value);
                }
            }
            "shutup_and_run_image_prepared_timestamp_seconds" => {
                if let Some(image) = label("image") {
                    m.images.insert(image, value);
                }
            }
            "shutup_and_run_image_prepare_failures_total" => m.prepare_failures = value,
            "shutup_and_run_pull_seconds_count" => m.pulls = value,
            "shutup_and_run_pull_seconds_sum" => m.pull_secs = value,
            "shutup_and_run_start_seconds_count" => m.starts = value,
            "shutup_and_run_start_seconds_sum" => m.start_secs = value,
            _ => {}
        }
    }
    m
}

// ---------------------------------------------------------------------------
// What the monitor has seen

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

/// The page runs only its own script and talks only to this process, so a
/// name or an image a server sends cannot become code that reaches out.
pub(crate) async fn locked_down(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    lock_down(response.headers_mut());
    response
}

/// What every page of ours answers with: nothing from outside, in no frame.
pub(crate) fn lock_down(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
             img-src 'self' data:; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    // A file of the page keeps its own (`static_file`); the rest is never kept.
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
}

/// A file of the page that changes only with the binary (0.2.62): an ETag
/// of its content and `no-cache`, so a browser asks again and gets a `304`
/// with no body when it has it already; a phone does not download the
/// stylesheet, the scripts and the texts (about 100 KB) at every visit.
/// Compressed for a browser that takes it (0.3.13), once per file.
pub(crate) fn static_file(request: &HeaderMap, kind: &'static str, body: &'static str) -> Response {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut hasher);
    let hash = hasher.finish();
    let gzip = takes_gzip(request) && body.len() >= GZIP_MIN;
    // Each form of the file has its own tag.
    let form = if gzip { "-gz" } else { "" };
    let tag = format!("\"{}-{hash:016x}{form}\"", env!("CARGO_PKG_VERSION"));
    // A proxy that compresses by itself makes the tag a weak one.
    let fresh = request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|t| t.trim().trim_start_matches("W/") == tag)
        });
    let kept = [
        (header::ETAG, tag),
        (header::CACHE_CONTROL, "no-cache".to_string()),
        (header::VARY, "Accept-Encoding".to_string()),
    ];
    if fresh {
        return (StatusCode::NOT_MODIFIED, kept).into_response();
    }
    let kind = [(header::CONTENT_TYPE, kind)];
    if !gzip {
        return (kept, kind, body).into_response();
    }
    static FILES: Mutex<BTreeMap<u64, axum::body::Bytes>> = Mutex::new(BTreeMap::new());
    let packed = FILES
        .lock()
        .expect("files")
        .entry(hash)
        .or_insert_with(|| gzipped(body.as_bytes(), 9).into())
        .clone();
    (kept, kind, [(header::CONTENT_ENCODING, "gzip")], packed).into_response()
}

/// Below this a body goes as it is: compressing it saves no packet.
const GZIP_MIN: usize = 1024;

/// Whether `Accept-Encoding` names gzip, and not to refuse it (`q=0`).
fn takes_gzip(request: &HeaderMap) -> bool {
    let accepted = request
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    accepted.split(',').any(|one| {
        let mut parts = one.split(';').map(str::trim);
        parts.next() == Some("gzip")
            && !parts.any(|p| {
                p.strip_prefix("q=")
                    .is_some_and(|q| q.parse::<f32>().is_ok_and(|q| q == 0.0))
            })
    })
}

fn gzipped(body: &[u8], level: u32) -> Vec<u8> {
    use std::io::Write;
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(level));
    // Writing to memory does not fail.
    let _ = out.write_all(body);
    out.finish().unwrap_or_default()
}

fn pt() -> bool {
    crate::hints::lang() == crate::hints::Lang::Pt
}

/// The one document every page is, the monitor's and the web panel's: the
/// stylesheet, the theme set before the page paints, then the page's own
/// module. `body` is the page's markup, its header included.
pub(crate) fn shell(lang: &str, title: &str, script: &str, body: &str) -> String {
    let html_lang = if lang == "pt" { "pt-BR" } else { "en" };
    let script = if script.is_empty() {
        String::new()
    } else {
        format!("<script type=\"module\" src=\"{script}\"></script>\n")
    };
    format!(
        "<!doctype html>\n<html lang=\"{html_lang}\" data-lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"color-scheme\" content=\"light dark\">\n<title>{title}</title>\n\
         <link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">\n\
         <link rel=\"stylesheet\" href=\"/style.css\">\n<script src=\"/ui/theme.js\"></script>\n{script}\
         </head>\n<body>\n{}\n</body>\n</html>\n",
        body.replace("{{VERSION}}", env!("CARGO_PKG_VERSION"))
    )
}

/// What every page loads besides its own script: one stylesheet, the
/// shared module, its texts (`ui/i18n.json`, the one source of them) and the
/// theme. No secret in any of them, so the web panel serves them to anyone.
pub(crate) fn assets<S: Clone + Send + Sync + 'static>() -> Router<S> {
    use axum::routing::get;
    const JS: &str = "text/javascript; charset=utf-8";
    static I18N_JS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        format!(
            "export default {};\n",
            include_str!("monitor/ui/i18n.json").trim_end()
        )
    });
    let asset = |kind: &'static str, body: &'static str| {
        get(move |headers: HeaderMap| async move { static_file(&headers, kind, body) })
    };
    Router::new()
        .route(
            "/style.css",
            asset(
                "text/css; charset=utf-8",
                include_str!("monitor/ui/style.css"),
            ),
        )
        .route("/ui/core.js", asset(JS, include_str!("monitor/ui/core.js")))
        .route("/ui/net.js", asset(JS, include_str!("monitor/ui/net.js")))
        .route(
            "/ui/repeat-env.js",
            asset(JS, include_str!("monitor/ui/repeat-env.js")),
        )
        .route("/favicon.svg", get(favicon))
        .route("/favicon.ico", get(favicon))
        .route(
            "/ui/theme.js",
            asset(JS, include_str!("monitor/ui/theme.js")),
        )
        .route("/ui/i18n.js", asset(JS, I18N_JS.as_str()))
}

pub(crate) async fn favicon(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "image/svg+xml",
        include_str!("monitor/favicon.svg"),
    )
}

/// Every asset `assets` serves: the web panel lets them through its gate.
pub(crate) const ASSETS: [&str; 8] = [
    "/favicon.svg",
    "/favicon.ico",
    "/ui/repeat-env.js",
    "/ui/net.js",
    "/style.css",
    "/ui/core.js",
    "/ui/theme.js",
    "/ui/i18n.js",
];

async fn page(State(monitor): State<Arc<Monitor>>) -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    let web = if monitor.is_web() {
        r#"<a id="web-link" href="/web"></a> <a id="beats-link" href="/beats"></a> <a id="apps-link" href="/apps"></a> <a id="share-link" href="/share"></a>"#
    } else {
        ""
    };
    Html(shell(
        lang,
        "ShuR monitor",
        "/app.js",
        &include_str!("monitor/page.html").replace("{{WEB_NAV}}", web),
    ))
}

#[derive(Deserialize)]
struct LangQuery {
    lang: Option<String>,
}

/// In the page's language: `?lang=` from its EN/PT button, else the worker's.
async fn docs(axum::extract::Query(query): axum::extract::Query<LangQuery>) -> Html<String> {
    let pt = query.lang.as_deref().map_or_else(pt, |lang| lang == "pt");
    let body = if pt {
        include_str!("monitor/docs.pt.html")
    } else {
        include_str!("monitor/docs.en.html")
    };
    Html(shell(
        if pt { "pt" } else { "en" },
        "ShuR monitor: docs",
        "/ui/core.js",
        &body
            .replace("{{SOURCE}}", SOURCE_URL)
            .replace("{{PORT}}", &PORT.to_string()),
    ))
}

// ---------------------------------------------------------------------------
// The page How to (0.4.10): what people do most, a snippet for each and its
// page in the repository

async fn guides_page() -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    Html(shell(
        lang,
        "ShuR monitor: how to",
        "/guides.js",
        include_str!("monitor/guides.html"),
    ))
}

async fn guides_js(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "text/javascript; charset=utf-8",
        include_str!("monitor/guides.js"),
    )
}

/// `web`: whether this monitor is the panel the snippets name.
async fn guides_list(State(monitor): State<Arc<Monitor>>) -> Json<Value> {
    Json(json!({"ok": true, "web": monitor.is_web(), "guides": crate::guides::all()}))
}

// ---------------------------------------------------------------------------
// The secrets page (0.2.61): the Values and the servers' tokens, for the
// person who saved them, one at a time and only when asked

async fn secrets_page() -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    Html(shell(
        lang,
        "ShuR monitor: secrets",
        "/secrets.js",
        include_str!("monitor/secrets.html"),
    ))
}

async fn secrets_js(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "text/javascript; charset=utf-8",
        include_str!("monitor/secrets.js"),
    )
}

/// What a value looks like without showing it: its length, and whether it
/// has spaces at its ends or a line break, the usual paste gone wrong.
fn shape(value: &str) -> Value {
    json!({
        "length": value.chars().count(),
        "edges": value.trim() != value,
        "lines": value.trim().contains(['\n', '\r']),
    })
}

/// `GET /api/secrets`: the names, never a value.
async fn secrets_list(State(monitor): State<Arc<Monitor>>) -> Response {
    let book = monitor.book.lock().expect("book");
    let with = |mut v: Value, name: &str, value: &str| {
        let shape = shape(value);
        v["name"] = json!(name);
        for key in ["length", "edges", "lines"] {
            v[key] = shape[key].clone();
        }
        v
    };
    let servers: Vec<Value> = book
        .servers
        .iter()
        .map(|s| with(json!({"url": s.url}), &s.name, &s.token))
        .collect();
    let values: Vec<Value> = book
        .kv
        .iter()
        .map(|(name, value)| with(json!({}), name, value))
        .collect();
    Json(json!({"ok": true, "servers": servers, "values": values})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevealForm {
    kind: String,
    /// Not asked of `all` (#116).
    #[serde(default)]
    name: String,
}

/// `POST /api/secrets/reveal`: one Value (`kv`), one server's token
/// (`server`), or `all` of them as JSON for an orchestrator. Each is a line
/// in the monitor's log with what was shown, never the value; on the web
/// panel the access log has the request too.
async fn reveal_secret(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<RevealForm>,
) -> Response {
    let book = monitor.book.lock().expect("book").clone();
    let value = match form.kind.as_str() {
        "kv" => book.kv.get(&form.name).map(|v| json!(v)),
        "server" => book
            .servers
            .iter()
            .find(|s| s.name == form.name)
            .map(|s| json!(s.token)),
        "all" => Some(json!({
            "servers": book.servers.iter().map(|s| (s.name.clone(), json!({"url": s.url, "token": s.token}))).collect::<serde_json::Map<String, Value>>(),
            "values": book.kv,
        })),
        _ => return refused(StatusCode::BAD_REQUEST, "kind is kv, server or all"),
    };
    let Some(value) = value else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no {} named {:?}", form.kind, form.name),
        );
    };
    if let Some(log) = &monitor.log {
        log.raw(&format!(
            "monitor: secret shown: {} {}",
            form.kind,
            form.name.chars().take(64).collect::<String>()
        ));
    }
    Json(json!({"ok": true, "value": value})).into_response()
}

async fn app_js(headers: HeaderMap) -> Response {
    static_file(
        &headers,
        "text/javascript; charset=utf-8",
        include_str!("monitor/app.js"),
    )
}

/// The hints in the page's language, which its EN/PT button may have changed.
///
/// `since` is the `tag` of the state the page holds (0.3.13): with nothing
/// changed the answer is `same` and the time, not the whole fleet again. The
/// page asks every few seconds and a server is read every `POLL_SECS`.
/// Compressed: it names servers and jobs, and carries no token or value.
async fn state(
    State(monitor): State<Arc<Monitor>>,
    axum::extract::Query(query): axum::extract::Query<StateQuery>,
    headers: HeaderMap,
) -> Response {
    use std::hash::{Hash, Hasher};
    let lang = match query.lang.as_deref() {
        Some("pt") => crate::hints::Lang::Pt,
        Some("en") => crate::hints::Lang::En,
        _ => crate::hints::lang(),
    };
    let mut state = monitor.state(lang);
    // Both clocks out of the tag: they change every second.
    let now = state["now"].take();
    let report_now = state["operations"]["now"].take();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    state.to_string().hash(&mut hasher);
    let tag = format!("{:016x}", hasher.finish());
    if query.since.as_deref() == Some(&tag) {
        return Json(json!({"same": true, "tag": tag, "now": now})).into_response();
    }
    state["now"] = now;
    state["operations"]["now"] = report_now;
    state["tag"] = json!(tag);
    if !takes_gzip(&headers) {
        return Json(state).into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_ENCODING, "gzip"),
            (header::VARY, "Accept-Encoding"),
        ],
        gzipped(state.to_string().as_bytes(), 4),
    )
        .into_response()
}

#[derive(Deserialize)]
struct StateQuery {
    lang: Option<String>,
    since: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AckForm {
    key: String,
}

/// The person says a finding is known (`Observer::acknowledge`).
async fn acknowledge(State(monitor): State<Arc<Monitor>>, Json(form): Json<AckForm>) -> Response {
    let done = monitor
        .observe
        .lock()
        .expect("observe")
        .acknowledge(&form.key);
    match done {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AckServerForm {
    server: String,
}

/// Every open finding of one server but a critical one, after the page's
/// confirmation (0.3.0, `Observer::acknowledge_server`).
async fn acknowledge_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<AckServerForm>,
) -> Response {
    let done = monitor
        .observe
        .lock()
        .expect("observe")
        .acknowledge_server(&form.server);
    match done {
        Ok(n) => Json(json!({"ok": true, "acknowledged": n})).into_response(),
        Err(e) => refused(StatusCode::CONFLICT, e),
    }
}

fn refused(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({"ok": false, "error": error.into()}))).into_response()
}

fn checked_display_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("display name must be at most 80 printable characters".into());
    }
    Ok(name.to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerForm {
    name: String,
    url: String,
    /// Empty when an existing server keeps its token.
    #[serde(default)]
    token: String,
    #[serde(default)]
    fingerprint: String,
    /// The name the page shows; without it, the one kept stays.
    display_name: Option<String>,
    /// The same (0.4.10).
    labels: Option<Vec<String>>,
}

async fn save_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ServerForm>,
) -> Response {
    let name = form.name.trim().to_string();
    if monitor.is_own(form.url.trim()) {
        return refused(
            StatusCode::BAD_REQUEST,
            "that is this monitor's own address: give a server's",
        );
    }
    let before = monitor.server_identity(&name);
    let result = monitor.change(|book| {
        let old = book.servers.iter().position(|s| s.name == name);
        let token = match (form.token.trim(), old) {
            ("", Some(i)) => book.servers[i].token.clone(),
            ("", None) => return Err("the token is missing".to_string()),
            (token, _) => token.to_string(),
        };
        let server = Server {
            name: name.clone(),
            display_name: form
                .display_name
                .or_else(|| old.map(|i| book.servers[i].display_name.clone()))
                .unwrap_or_default(),
            labels: form
                .labels
                .or_else(|| old.map(|i| book.servers[i].labels.clone()))
                .unwrap_or_default(),
            url: form.url,
            token,
            fingerprint: form.fingerprint,
        }
        .checked()?;
        let moved = match old {
            Some(i) => {
                let moved = book.servers[i].url != server.url;
                book.servers[i] = server;
                moved
            }
            None => {
                book.servers.push(server);
                true
            }
        };
        Ok(moved)
    });
    match result {
        Ok(moved) => {
            monitor.forget(&name, moved);
            let after = monitor.server_identity(&name);
            let paused = monitor.pausing(&name, before.as_deref(), after.as_deref());
            Json(json!({"ok": true, "links_paused": paused})).into_response()
        }
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
}

async fn remove_server(State(monitor): State<Arc<Monitor>>, Json(form): Json<Named>) -> Response {
    let before = monitor.server_identity(&form.name);
    let result = monitor.change(|book| {
        let before = book.servers.len();
        book.servers.retain(|s| s.name != form.name);
        if book.servers.len() == before {
            return Err(format!("no server named {:?}", form.name));
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            monitor.forget(&form.name, true);
            let paused = monitor.pausing(&form.name, before.as_deref(), None);
            Json(json!({"ok": true, "links_paused": paused})).into_response()
        }
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

/// After a 401 or a 403 the person asks again by hand, knowing that each
/// wrong try counts toward the server's ban.
async fn retry_server(State(monitor): State<Arc<Monitor>>, Json(form): Json<Named>) -> Response {
    if monitor.server(&form.name).is_none() {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {:?}", form.name),
        );
    }
    monitor.forget(&form.name, false);
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UrlForm {
    url: String,
}

/// The fingerprint a server presents, read with a handshake that is always
/// refused: nothing reaches its HTTP side, no token included. The page
/// asks the person to compare it with what the install printed.
async fn read_fingerprint(Json(form): Json<UrlForm>) -> Response {
    // Of the address only: through a relay, the relay's certificate.
    let url = match origin(&form.url) {
        Ok(url) if url.starts_with("https://") => format!("https://{}", address_of(&url)),
        Ok(_) => return refused(StatusCode::BAD_REQUEST, "plain http has no certificate"),
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&url, "", seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let sent = client.get(format!("{url}/health")).send().await;
    let got = seen.lock().expect("seen").clone();
    match (got, sent) {
        (Some(fingerprint), _) => {
            Json(json!({"ok": true, "fingerprint": fingerprint})).into_response()
        }
        (None, Err(e)) => refused(StatusCode::BAD_GATEWAY, chain(&e)),
        (None, Ok(_)) => refused(StatusCode::BAD_GATEWAY, "no certificate was presented"),
    }
}

// ---------------------------------------------------------------------------
// Reuse: the request a job was pushed with, from this monitor

/// `pushed.json` (mode 600, next to `monitor.json`): the last `MAX_SENT`
/// bursts this monitor sent, as the person wrote them (`{{kv.NAME}}`,
/// `{i}` and `{run}` unfilled, never a value of the store), with the ids
/// the servers gave: what **Reuse** puts back in the push form.
pub const SENT_FILE: &str = "pushed.json";
pub const MAX_SENT: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub required_env: RequiredEnv,
    pub server: String,
    pub at: i64,
    pub request: Value,
    pub count: u32,
    /// The jobs it started and the repeats it made.
    pub ids: Vec<String>,
}

fn read_sent(dir: &Path) -> Vec<Sent> {
    std::fs::read_to_string(dir.join(SENT_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

impl Monitor {
    fn note_sent(&self, sent: Sent) {
        let servers: Vec<String> = {
            let book = self.book.lock().expect("book");
            book.servers.iter().map(|s| s.name.clone()).collect()
        };
        let mut all = self.sent.lock().expect("sent");
        // A server taken off the list takes its bursts with it.
        all.retain(|s| servers.contains(&s.server));
        all.push(sent);
        let over = all.len().saturating_sub(MAX_SENT);
        all.drain(..over);
        let text = serde_json::to_string(&*all).unwrap_or_default();
        drop(all);
        if let Err(e) = write_private(&self.dir, SENT_FILE, &text) {
            tracing::warn!(error = %e, "monitor: could not keep the burst for Reuse");
        }
    }

    /// The request of the newest burst that started job or repeat `id` on
    /// `server`.
    fn sent_with(&self, server: &str, id: &str) -> Option<Sent> {
        self.sent_as(Some(server), id)
    }

    /// The same, on any server for `None`.
    pub(crate) fn sent_as(&self, server: Option<&str>, id: &str) -> Option<Sent> {
        let all = self.sent.lock().expect("sent");
        all.iter()
            .rev()
            .find(|s| server.is_none_or(|n| s.server == n) && s.ids.iter().any(|x| x == id))
            .cloned()
    }

    /// The requests saved by name.
    pub(crate) fn templates(&self) -> Vec<Template> {
        self.book.lock().expect("book").templates.clone()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReuseForm {
    name: String,
    /// A job's id or a repeat's.
    ids: Vec<String>,
}

/// `POST /api/reuse`: the request a job (or its repeat) was pushed with
/// from here. `found: false` when another caller pushed it: the page then
/// fills what the server's lists show.
async fn reuse(State(monitor): State<Arc<Monitor>>, Json(form): Json<ReuseForm>) -> Response {
    let found = form
        .ids
        .iter()
        .take(4)
        .find_map(|id| monitor.sent_with(&form.name, id));
    match found {
        Some(sent) => Json(json!({
            "ok": true,
            "found": true,
            "at": sent.at,
            "request": sent.request,
            "count": sent.count,
            "required_env": sent.required_env,
        }))
        .into_response(),
        None => Json(json!({"ok": true, "found": false})).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelForm {
    name: String,
    id: String,
}

/// The one change the monitor asks of a server: `DELETE /v1/jobs/{id}`.
async fn cancel(State(monitor): State<Arc<Monitor>>, Json(form): Json<CancelForm>) -> Response {
    monitor.cancel_job(&form.name, &form.id).await
}

impl Monitor {
    /// `DELETE /v1/jobs/{id}` on the server named `name`: the page's
    /// Cancel, and a web panel's link allowed to cancel.
    pub(crate) async fn cancel_job(&self, name: &str, id: &str) -> Response {
        cancel_on(self, name, id).await
    }

    /// `POST /v1/repeats/{id}/run` on the server named `name` for a web
    /// panel's link allowed to start a repeat early (0.3.0): the server's
    /// status only, its words are the administrator's. A `401` or `403`
    /// stops that server's calls, as any of the monitor's.
    pub(crate) async fn run_repeat_now(&self, name: &str, id: &str) -> u16 {
        if !job_id_ok(id) {
            return 400;
        }
        self.post_for(name, &format!("/v1/repeats/{id}/run"), None)
            .await
    }

    /// `POST /v1/drain` on the server named `name` for an agent's key that
    /// may pause (0.4.6), the page's Pause and Resume: its status only.
    pub(crate) async fn drain(&self, name: &str, draining: bool) -> u16 {
        let body = json!({"draining": draining});
        self.post_for(name, "/v1/drain", Some(&body)).await
    }

    /// `POST /v1/repeats/{id}/manage` for an agent's key that may hold a
    /// repeat (0.4.11): its status only.
    pub(crate) async fn manage_repeat(&self, name: &str, id: &str, edit: &Value) -> u16 {
        if !job_id_ok(id) {
            return 400;
        }
        self.post_for(name, &format!("/v1/repeats/{id}/manage"), Some(edit))
            .await
    }

    /// The page's Clean of one server, for an agent's key (0.4.11).
    pub(crate) async fn clean(&self, name: &str) -> Response {
        let Some(server) = self.server(name) else {
            return refused(StatusCode::NOT_FOUND, "unknown server");
        };
        let path = "/v1/maintenance/cleanup";
        let answer = relay_server(self, server, reqwest::Method::POST, path, None).await;
        self.wake.notify_one();
        answer
    }

    async fn post_for(&self, name: &str, path: &str, body: Option<&Value>) -> u16 {
        let Some(server) = self.server(name) else {
            return 404;
        };
        if self.stopped(&server.name).is_some() {
            return 503;
        }
        let seen = Arc::new(Mutex::new(None));
        let Ok(client) = client(&server.url, &server.fingerprint, seen.clone()) else {
            return 502;
        };
        let answer = send(&client, &server, reqwest::Method::POST, path, body, &seen).await;
        self.wake.notify_one();
        match answer {
            Ok((status, _, body)) => {
                let code = match status {
                    401 => Some(TOKEN_REJECTED),
                    403 if serde_json::from_slice::<Value>(&body).is_err() => Some(BANNED),
                    _ => None,
                };
                if let Some(code) = code {
                    self.mark(&server.name, code, path.to_string());
                }
                status
            }
            Err(_) => 502,
        }
    }
}

/// Read authoritative state after an uncertain cancellation; never resend DELETE.
async fn check_repeat(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if let Some(response) = monitor.stopped(&form.name) {
        return response;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(c) => c,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let answer = send(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/v1/repeats/{}", form.id),
        None,
        &seen,
    )
    .await;
    let removed = match answer {
        Ok((404, _, body))
            if serde_json::from_slice::<Value>(&body)
                .ok()
                .is_some_and(|v| v["error"] == "no such repeat") =>
        {
            Some(true)
        }
        Ok((200, _, body))
            if serde_json::from_slice::<Value>(&body)
                .ok()
                .is_some_and(|v| v["id"] == form.id) =>
        {
            Some(false)
        }
        Ok((status @ (401 | 403), _, _)) => {
            monitor.mark(
                &form.name,
                if status == 401 {
                    TOKEN_REJECTED
                } else {
                    BANNED
                },
                "repeat state".into(),
            );
            return refused(
                StatusCode::BAD_GATEWAY,
                "authentication stopped; cancellation outcome unknown",
            );
        }
        _ => None,
    };
    let jobs = call(
        &client,
        &server,
        reqwest::Method::GET,
        "/v1/jobs?state=running",
        &seen,
    )
    .await;
    let job_ended = match jobs {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
            v["jobs"]
                .as_array()
                .map(|rows| !rows.iter().any(|r| r["repeat_id"] == form.id))
        }),
        Err(Fail::Stop(code, detail)) => {
            monitor.mark(&form.name, code, detail);
            None
        }
        _ => None,
    };
    Json(json!({"ok":true, "repeat_removed":removed, "job_ended":job_ended})).into_response()
}

/// `POST /api/repeats/stop`: `DELETE /v1/repeats/{id}` on the server
/// named `name`, after the page's confirmation: no run after this one,
/// and this one ends now.
async fn stop_repeat(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    monitor.note_stopped(&form.name, &form.id);
    delete_on(&monitor, &form.name, &format!("/v1/repeats/{}", form.id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CronForm {
    cron: String,
    #[serde(default)]
    name: Option<String>,
}

/// `POST /api/cron` (0.3.1): a schedule read by the server's own parser
/// (`src/cron.rs`), and its next five starts, on the clock of the server
/// named when its last `/health` says it (`utc_offset_secs`), else on this
/// PC's. Asks nothing of the server.
async fn cron_preview(State(monitor): State<Arc<Monitor>>, Json(form): Json<CronForm>) -> Response {
    let cron = match crate::cron::Cron::parse(&form.cron) {
        Ok(cron) => cron,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let server = form
        .name
        .as_deref()
        .and_then(|name| monitor.last_reading(name))
        .and_then(|r| r.health)
        .and_then(|h| h["utc_offset_secs"].as_i64());
    let offset = |at: i64| server.unwrap_or_else(|| crate::lending::offset_secs(None, at));
    let mut at = crate::status::now_unix();
    let mut next = Vec::new();
    while next.len() < 5 {
        match cron.next_after(at, offset) {
            Some(t) => {
                next.push(json!({"at": t, "offset_secs": offset(t)}));
                at = t;
            }
            None => break,
        }
    }
    Json(json!({"ok": true, "next": next, "server_clock": server.is_some()})).into_response()
}

/// `POST /api/repeats/run` (0.2.63): `POST /v1/repeats/{id}/run` on the
/// server named `name`, after the page's confirmation: its wait ends and
/// it is owed the next slot. Nothing that runs is stopped.
async fn run_repeat(State(monitor): State<Arc<Monitor>>, Json(form): Json<CancelForm>) -> Response {
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    let path = format!("/v1/repeats/{}/run", form.id);
    relay(&monitor, &form.name, reqwest::Method::POST, &path, None).await
}

async fn cancel_on(monitor: &Monitor, name: &str, id: &str) -> Response {
    if !job_id_ok(id) {
        return refused(StatusCode::BAD_REQUEST, "not a job id");
    }
    delete_on(monitor, name, &format!("/v1/jobs/{id}")).await
}

async fn delete_on(monitor: &Monitor, name: &str, path: &str) -> Response {
    let Some(server) = monitor.server(name) else {
        return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
    };
    if let Some(answer) = monitor.stopped(&server.name) {
        return answer;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let answer = call(&client, &server, reqwest::Method::DELETE, path, &seen).await;
    monitor.wake.notify_one();
    match answer {
        Ok(body) => Json(json!({
            "ok": true,
            "job": serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
        }))
        .into_response(),
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
            if code == TOKEN_REJECTED || code == BANNED {
                monitor.mark(&server.name, code, detail.clone());
            }
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "code": code,
                    "hint": crate::hints::hint(code),
                    "error": detail,
                })),
            )
                .into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// A task of this PC, as a request for a server

const LOCAL_TIMEOUT: Duration = Duration::from_secs(60);

/// Asks this PC's worker through its own CLI, never its files: on Windows
/// that goes into the distribution, as at a terminal.
async fn local_cli(args: Vec<String>) -> Result<Value, String> {
    let out = tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::wsl::run_self(&args, LOCAL_TIMEOUT)
    })
    .await
    .map_err(|e| e.to_string())??;
    let json: Value = serde_json::from_str(out.1.trim())
        .map_err(|_| "this PC's worker did not answer: is it installed here?".to_string())?;
    if json.get("ok") == Some(&Value::Bool(false)) {
        let text = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or_default();
        return Err(format!("{} {}", text("error"), text("hint"))
            .trim()
            .to_string());
    }
    Ok(json)
}

/// The managed containers of this PC, by name. Not on the web panel: the
/// machine it runs on is not the owner's PC.
async fn local_tasks(State(monitor): State<Arc<Monitor>>) -> Response {
    if monitor.is_web() {
        return refused(
            StatusCode::NOT_FOUND,
            "the web panel has no tasks of this machine",
        );
    }
    match local_cli(vec!["managed".into(), "list".into(), "--json".into()]).await {
        Ok(json) => {
            let names: Vec<Value> = json
                .get("containers")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|c| c.get("name").cloned()).collect())
                .unwrap_or_default();
            Json(json!({"ok": true, "names": names})).into_response()
        }
        Err(e) => refused(StatusCode::BAD_GATEWAY, e),
    }
}

/// One managed container's definition as a request for `POST /v1/jobs`.
/// Its secrets come by name, as `{{kv.NAME}}`: `managed show` never prints
/// a value, and the person keeps the server's in the monitor's store.
async fn local_task(State(monitor): State<Arc<Monitor>>, Json(form): Json<Named>) -> Response {
    if monitor.is_web() {
        return refused(
            StatusCode::NOT_FOUND,
            "the web panel has no tasks of this machine",
        );
    }
    let name_ok = (1..=64).contains(&form.name.len())
        && form
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !name_ok {
        return refused(StatusCode::BAD_REQUEST, "not a managed container's name");
    }
    let args = vec![
        "managed".into(),
        "show".into(),
        form.name.clone(),
        "--json".into(),
    ];
    match local_cli(args).await {
        Ok(json) => {
            let (request, secrets) = request_of(&json["definition"]);
            let kv = monitor.book.lock().expect("book").kv.clone();
            let missing: Vec<&String> = secrets.iter().filter(|k| !kv.contains_key(*k)).collect();
            Json(json!({"ok": true, "request": request, "secrets": secrets, "missing": missing}))
                .into_response()
        }
        Err(e) => refused(StatusCode::BAD_GATEWAY, e),
    }
}

/// A managed definition without its policy, as a job: the same fields, a
/// `job_key` of its name and `{i}`, and each secret as `{{kv.NAME}}`, a
/// value of this monitor's store, never the PC's.
fn request_of(definition: &Value) -> (Value, Vec<String>) {
    let mut env = definition
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let secrets: Vec<String> = definition
        .get("secret_env")
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    for key in &secrets {
        env.insert(key.clone(), Value::String(format!("{{{{kv.{key}}}}}")));
    }
    let name = definition
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("task");
    let mut request = serde_json::Map::new();
    request.insert(
        "image".into(),
        definition.get("image").cloned().unwrap_or_default(),
    );
    request.insert("job_key".into(), json!(format!("{name}-{{i}}")));
    for key in ["command", "cpu", "memory", "shm", "timeout_secs"] {
        if let Some(value) = definition.get(key).filter(|v| !v.is_null()) {
            request.insert(key.into(), value.clone());
        }
    }
    if !env.is_empty() {
        request.insert("env".into(), Value::Object(env));
    }
    (Value::Object(request), secrets)
}

// ---------------------------------------------------------------------------
// The store of values and the templates

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KvForm {
    name: String,
    value: String,
}

/// Set a value. The answer and the page never carry it back.
async fn set_kv(State(monitor): State<Arc<Monitor>>, Json(form): Json<KvForm>) -> Response {
    let name = form.name.trim().to_string();
    if let Err(e) = kv_checked(&name, &form.value) {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    match monitor.change(|book| {
        book.kv.insert(name.clone(), form.value);
        Ok(())
    }) {
        Ok(()) => Json(json!({"ok": true, "name": name})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

async fn remove_kv(State(monitor): State<Arc<Monitor>>, Json(form): Json<Named>) -> Response {
    match monitor.change(|book| {
        book.kv
            .remove(&form.name)
            .map(|_| ())
            .ok_or_else(|| format!("no value named {:?}", form.name))
    }) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

/// Save a template, or replace the one of the same name.
async fn save_template(
    State(monitor): State<Arc<Monitor>>,
    Json(template): Json<Template>,
) -> Response {
    let template = match template.checked() {
        Ok(template) => template,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let name = template.name.clone();
    match monitor.change(|book| {
        book.templates.retain(|t| t.name != template.name);
        book.templates.push(template);
        book.templates.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }) {
        Ok(()) => Json(json!({"ok": true, "name": name})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

async fn remove_template(State(monitor): State<Arc<Monitor>>, Json(form): Json<Named>) -> Response {
    match monitor.change(|book| {
        let before = book.templates.len();
        book.templates.retain(|t| t.name != form.name);
        if book.templates.len() == before {
            return Err(format!("no template named {:?}", form.name));
        }
        Ok(())
    }) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

// ---------------------------------------------------------------------------
// Preparing an image, pausing a server: one call each, after a confirmation

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageForm {
    name: String,
    image: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DrainForm {
    name: String,
    draining: bool,
    /// 0.4.8: the server resumes by itself after this many seconds.
    #[serde(default)]
    for_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameForm {
    name: String,
}

/// One call to a server on the person's behalf, its answer passed on: the
/// status and the body, which for these routes holds no secret.
async fn relay(
    monitor: &Monitor,
    name: &str,
    method: reqwest::Method,
    path: &str,
    json: Option<Value>,
) -> Response {
    let Some(server) = monitor.server(name) else {
        return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
    };
    let answer = relay_server(monitor, server, method, path, json).await;
    monitor.wake.notify_one();
    answer
}

/// The status the server itself answered, for who asked through
/// `relay_server`: the page's answer is always `200`.
#[derive(Clone, PartialEq)]
struct Answered(u16);

async fn relay_server(
    monitor: &Monitor,
    server: Server,
    method: reqwest::Method,
    path: &str,
    json: Option<Value>,
) -> Response {
    if let Some(answer) = monitor.stopped(&server.name) {
        return answer;
    }
    let answer = match monitor.send_to(&server, method, path, json.as_ref()).await {
        Ok(answer) => answer,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    match answer {
        Ok((status, _, body)) => {
            let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            let code = match status {
                401 => Some(TOKEN_REJECTED),
                403 if body.is_null() => Some(BANNED),
                _ => None,
            };
            if let Some(code) = code {
                monitor.mark(&server.name, code, path.to_string());
            }
            if (200..300).contains(&status) {
                permits::noted(monitor, &server.name, path, &body);
            }
            // What the folder of a server's own scripts answers has a next step.
            let own = body["code"]
                .as_str()
                .filter(|code| {
                    crate::local::CODES.contains(code)
                        || crate::outputs::CODES.contains(code)
                        || crate::robotfiles::CODES.contains(code)
                        || crate::permits::CODES.contains(code)
                });
            let hint = code.or(own).map(crate::hints::hint);
            let mut answer = Json(json!({
                "ok": (200..300).contains(&status),
                "status": status,
                "answer": body,
                "error": (!(200..300).contains(&status)).then(|| error_text(&serde_json::to_vec(&body).unwrap_or_default())),
                "code": code,
                "hint": hint,
            }))
            .into_response();
            answer.extensions_mut().insert(Answered(status));
            answer
        }
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "code": code, "hint": crate::hints::hint(code), "error": detail})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum AdminAction {
    Checks,
    History {
        operation_id: Option<String>,
    },
    Slots {
        max_slots: usize,
        /// 0.4.9; left out for a server before it, which knows neither.
        max_job_memory_bytes: Option<u64>,
        min_free_memory_bytes: Option<u64>,
        revision: i64,
        operation_id: String,
    },
    Cleanup,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdminForm {
    name: String,
    binding: String,
    command: AdminAction,
}

async fn server_admin(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<AdminForm>,
) -> Response {
    use reqwest::Method;
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if server.identity() != form.binding {
        return refused(StatusCode::CONFLICT, "server identity changed");
    }
    let (method, path, body) = match form.command {
        AdminAction::Checks => (Method::GET, "/v1/admin/checks".to_owned(), None),
        AdminAction::History { operation_id } => {
            let mut path = "/v1/admin/slots/history".to_owned();
            if let Some(id) = operation_id {
                if !crate::capacity::operation_ok(&id) {
                    return refused(StatusCode::BAD_REQUEST, "invalid operation id");
                }
                path.push_str("?operation_id=");
                path.push_str(&id);
            }
            (Method::GET, path, None)
        }
        AdminAction::Slots {
            max_slots,
            max_job_memory_bytes,
            min_free_memory_bytes,
            revision,
            operation_id,
        } => {
            let mut edit = json!({ "max_slots": max_slots, "revision": revision, "operation_id": operation_id });
            for (key, value) in [
                ("max_job_memory_bytes", max_job_memory_bytes),
                ("min_free_memory_bytes", min_free_memory_bytes),
            ] {
                if let Some(value) = value {
                    edit[key] = json!(value);
                }
            }
            (Method::PUT, "/v1/admin/slots".to_owned(), Some(edit))
        }
        AdminAction::Cleanup => (Method::POST, "/v1/maintenance/cleanup".to_owned(), None),
    };
    let changed = method != Method::GET;
    let answer = relay_server(&monitor, server, method, &path, body).await;
    if changed {
        monitor.wake.notify_one();
    }
    answer
}

/// `POST /v1/images/pull`: the server starts the pull and answers at once.
async fn prepare_image(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ImageForm>,
) -> Response {
    let image = form.image.trim().to_string();
    if image.is_empty() || image.len() > 512 || image.chars().any(char::is_whitespace) {
        return refused(StatusCode::BAD_REQUEST, "not an image name");
    }
    relay(
        &monitor,
        &form.name,
        reqwest::Method::POST,
        "/v1/images/pull",
        Some(json!({"image": image})),
    )
    .await
}

/// `GET /v1/images/pull?image=`: how that preparation goes.
async fn image_state(State(monitor): State<Arc<Monitor>>, Json(form): Json<ImageForm>) -> Response {
    let image = form.image.trim();
    if image.is_empty() || image.len() > 512 || image.chars().any(char::is_whitespace) {
        return refused(StatusCode::BAD_REQUEST, "not an image name");
    }
    let mut url = reqwest::Url::parse("http://x/v1/images/pull").expect("a fixed URL");
    url.query_pairs_mut().append_pair("image", image);
    let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JobForm {
    name: String,
    id: String,
}

/// `GET /v1/jobs/{id}?logs=true`: the job and the last lines it printed,
/// for a quick look. Read only, so no confirmation.
async fn job_log(State(monitor): State<Arc<Monitor>>, Json(form): Json<JobForm>) -> Response {
    let id_ok = (1..=80).contains(&form.id.len())
        && form
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !id_ok {
        return refused(StatusCode::BAD_REQUEST, "not a job id");
    }
    let path = format!("/v1/jobs/{}?logs=true", form.id);
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptFetchForm {
    name: String,
    url: String,
    image: Option<String>,
}

/// `POST /v1/scripts/fetch`: a script put in the server's folder from the
/// address the person typed (any one since 0.4.1), asked once.
async fn script_fetch(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ScriptFetchForm>,
) -> Response {
    let mut ask = json!({"url": form.url});
    if let Some(image) = form.image {
        ask["image"] = image.into();
    }
    let path = "/v1/scripts/fetch";
    relay(&monitor, &form.name, reqwest::Method::POST, path, Some(ask)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptUndoForm {
    name: String,
    image: String,
}

/// `POST /v1/scripts/undo`: the version before the last download.
async fn script_undo(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ScriptUndoForm>,
) -> Response {
    let ask = json!({"image": form.image});
    let path = "/v1/scripts/undo";
    relay(&monitor, &form.name, reqwest::Method::POST, path, Some(ask)).await
}

/// `GET /v1/scripts` (0.3.16): the scripts a Windows server's own folder has,
/// when the person opens them. Running one is a push like any other.
async fn scripts(State(monitor): State<Arc<Monitor>>, Json(form): Json<NameForm>) -> Response {
    relay(
        &monitor,
        &form.name,
        reqwest::Method::GET,
        "/v1/scripts",
        None,
    )
    .await
}

/// `GET /v1/outputs` (0.4.1): the newest files of a Windows server's
/// folder of results, when the person opens the list.
async fn outputs(State(monitor): State<Arc<Monitor>>, Json(form): Json<NameForm>) -> Response {
    let path = "/v1/outputs";
    relay(&monitor, &form.name, reqwest::Method::GET, path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputForm {
    name: String,
    file: String,
}

/// The longest an app's code may take: other apps' changes wait for it.
const CODE_TIMEOUT: Duration = Duration::from_secs(300);

/// The longest one file may take through a relay.
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(3600);

/// `GET /v1/outputs/file`: one file of a server, as the page asks for it.
async fn output_file(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<OutputForm>,
) -> Response {
    monitor.output(&form.name, &form.file).await
}

impl Monitor {
    fn extra(&self) -> Option<Arc<dyn Extra>> {
        self.extra.get()?.upgrade()
    }

    /// One file of a server's folder of results, passed on as it arrives,
    /// for the page and for an agent's link (0.4.6). It is kept nowhere
    /// here; a refusal is the JSON every other call answers.
    pub(crate) async fn output(&self, name: &str, file: &str) -> Response {
        let mut url = reqwest::Url::parse("http://x/v1/outputs/file").expect("a fixed URL");
        url.query_pairs_mut().append_pair("name", file);
        let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
        // Never more than the server may give, whatever it says.
        self.take(name, &path, Some(crate::outputs::MAX_BYTES))
            .await
    }

    /// The same for any path that answers with one file: at most `most`
    /// bytes, or what the server says the file has.
    pub(crate) async fn take(&self, name: &str, path: &str, most: Option<u64>) -> Response {
        let Some(server) = self.server(name) else {
            return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
        };
        if let Some(answer) = self.stopped(&server.name) {
            return answer;
        }
        let seen = Arc::new(Mutex::new(None));
        let asked = match client(&server.url, &server.fingerprint, seen.clone()) {
            Ok(client) => {
                client
                    .get(format!("{}{path}", server.url))
                    .bearer_auth(&server.token)
                    .timeout(OUTPUT_TIMEOUT)
                    .send()
                    .await
            }
            Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
        };
        let response = match asked {
            Ok(response) if response.status() == StatusCode::OK => response,
            // Refused, or not reached: said as any other call says it.
            _ => {
                return relay_server(self, server, reqwest::Method::GET, path, None).await;
            }
        };
        let length = response.content_length();
        // A micro app's copy says how much did not go in it.
        let missed = response.headers().get(crate::zipped::MISSED).cloned();
        let left = most.or(length);
        let body =
            futures_util::stream::unfold((response, left), |(mut response, left)| async move {
                let left = left?;
                match response.chunk().await {
                    Ok(None) => None,
                    Ok(Some(chunk)) => Some(match left.checked_sub(chunk.len() as u64) {
                        Some(left) => (Ok(chunk), (response, Some(left))),
                        None => {
                            let over = std::io::Error::other("the file is over the limit");
                            (Err(over), (response, None))
                        }
                    }),
                    Err(e) => Some((Err(std::io::Error::other(e)), (response, None))),
                }
            });
        let mut answer = Response::new(axum::body::Body::from_stream(body));
        let headers = answer.headers_mut();
        for (name, value) in [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ] {
            headers.insert(name, axum::http::HeaderValue::from_static(value));
        }
        if let Some(length) = length {
            headers.insert(header::CONTENT_LENGTH, length.into());
        }
        if let Some(missed) = missed {
            headers.insert(crate::zipped::MISSED, missed);
        }
        answer
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndedForm {
    name: String,
    limit: u32,
}

/// `GET /v1/jobs?state=ended&limit=N`: more of the ended jobs than the
/// polling keeps, when the person asks for them, follows a burst or
/// downloads the CSV (up to 2000, 0.2.67).
async fn ended_jobs(State(monitor): State<Arc<Monitor>>, Json(form): Json<EndedForm>) -> Response {
    // A server before 0.2.67 answers 400 past 500: the page asks it 500.
    if !(1..=2000).contains(&form.limit) {
        return refused(StatusCode::BAD_REQUEST, "limit is 1 to 2000");
    }
    let path = format!("/v1/jobs?state=ended&limit={}", form.limit);
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

/// `POST /api/upgrade` (0.2.68): `POST /v1/upgrade` on the server, its
/// own update to the newest release, after a confirmation. The server
/// refuses while a job runs and says when it cannot update itself.
async fn upgrade_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    let Some(server) = monitor.server(&form.name) else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {:?}", form.name),
        );
    };
    let answer = relay_server(&monitor, server, reqwest::Method::POST, "/v1/upgrade", None).await;
    if answer.extensions().get::<Answered>() == Some(&Answered(202)) {
        let now = crate::status::now_unix();
        let mut observe = monitor.observe.lock().expect("observe");
        observe.update_asked(&form.name, now);
    }
    monitor.wake.notify_one();
    answer
}

/// `POST /v1/drain`: pause new jobs, or take them again. Running ones finish.
async fn set_drain(State(monitor): State<Arc<Monitor>>, Json(form): Json<DrainForm>) -> Response {
    let mut body = json!({"draining": form.draining});
    if let Some(secs) = form.for_secs {
        body["for_secs"] = json!(secs);
    }
    relay(
        &monitor,
        &form.name,
        reqwest::Method::POST,
        "/v1/drain",
        Some(body),
    )
    .await
}

// ---------------------------------------------------------------------------
// The command

pub fn usage() -> &'static str {
    "\
shutup-and-run monitor [serve] [--port N] [--background]
    a page on this PC, http://127.0.0.1:8789/, that watches your servers
    (resource_profile = server) through their API: slots, memory, disk,
    the running jobs, a button to cancel one, and a burst of jobs to push,
    from a request or a managed container of this PC. It talks to the
    servers you add on the page and, once a day, to github.com for the
    newest release (SHUTUP_AND_RUN_NO_RELEASE_CHECK=1: never). Ctrl+C stops it.

shutup-and-run monitor web [--listen ADDRESS:PORT] [--dir DIR] [--trust LIST]
shutup-and-run monitor web-credential [--dir DIR]
    the same page as a web panel behind your reverse proxy, with links that
    show a client the running jobs of one server (0.2.56; the image
    ghcr.io/nailtongomes/shutup-and-run-monitor). `monitor web --help`.

shutup-and-run monitor on
    Windows: start it now and at every logon (task shutup-and-run-monitor),
    with a shortcut on the desktop. Run it again after an update.

shutup-and-run monitor off
    Windows: stop it and remove the task and the shortcut. The list of
    servers stays in monitor.json for the next time.

The list is monitor.json in %LOCALAPPDATA%\\shutup-and-run (Windows) or
~/.config/shutup-and-run, mode 600, with the servers' tokens. The page
saves a snapshot of it (sealed with a password if you give one) and
restores it on another PC. What is in /docs of the page is the manual."
}

pub async fn cli(args: &[String]) -> ExitCode {
    let rest = args.get(1..).unwrap_or(&[]);
    let result = match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        None => serve_cli(&[]).await,
        Some("serve") => serve_cli(rest).await,
        Some("web") if rest.first().is_some_and(|a| a == "--help" || a == "-h") => {
            println!("{}", crate::webpanel::usage());
            return ExitCode::SUCCESS;
        }
        Some("web") => crate::webpanel::cli(rest, false).await,
        Some("web-credential") => crate::webpanel::cli(rest, true).await,
        Some("on") if rest.is_empty() => on(),
        Some("off") if rest.is_empty() => off(),
        Some(flag) if flag.starts_with("--") => serve_cli(args).await,
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("shutup-and-run monitor: {e}");
            for code in [FILE_INVALID, NOT_STARTED] {
                if e.starts_with(code) {
                    eprintln!("hint: {}", crate::hints::hint(code));
                }
            }
            ExitCode::from(1)
        }
    }
}

async fn serve_cli(args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &["--port"], &["--background"]).map_err(|e| e.0)?;
    let port = match flags.get("--port") {
        None => PORT,
        Some(text) => text
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("--port is a number from 1 to 65535")?,
    };
    serve(&dir(), port, flags.has("--background")).await
}

/// The monitor of `dir` for the web panel, and its log, echoed to the
/// terminal (in the image, `docker logs`).
pub(crate) fn open_for_web(dir: &Path) -> Result<(Arc<Monitor>, crate::wsl::Logger), String> {
    let log = crate::wsl::Logger::open(&dir.join(LOG_FILE), true).map_err(|e| e.0)?;
    let monitor =
        Monitor::open(dir, Some(log.clone())).map_err(|e| format!("{FILE_INVALID}: {e}"))?;
    Ok((monitor, log))
}

pub async fn serve(dir: &Path, port: u16, background: bool) -> Result<ExitCode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let log = crate::wsl::Logger::open(&dir.join(LOG_FILE), !background).map_err(|e| e.0)?;
    let monitor =
        Monitor::open(dir, Some(log.clone())).map_err(|e| format!("{FILE_INVALID}: {e}"))?;
    let listen = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("{listen}: {e} (is a monitor already running?)"))?;
    let _ = monitor.own.set(listen);
    log.raw(&format!(
        "monitor: {} on http://{listen}/, {} servers, list in {}",
        env!("CARGO_PKG_VERSION"),
        monitor.book.lock().expect("book").servers.len(),
        dir.join(FILE).display()
    ));
    match serve_screen(monitor.clone()).await {
        Ok(port) => log.raw(&format!(
            "monitor: a job's screen on http://127.0.0.1:{port}/"
        )),
        Err(e) => log.raw(&format!(
            "monitor: the screen's listener did not start: {e}"
        )),
    }
    monitor.start(&log);
    axum::serve(
        listener,
        router(monitor).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(ExitCode::SUCCESS)
}

/// The version of the monitor that answers on `port` of this PC, if one
/// does. HTTP/1.0, so the answer is the body as it is, never in chunks.
fn running_version(port: u16) -> Option<String> {
    use std::io::{Read, Write};
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(
        stream,
        "GET /api/state HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .ok()?;
    let mut answer = Vec::new();
    stream
        .take(MAX_ANSWER as u64)
        .read_to_end(&mut answer)
        .ok()?;
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n")?;
    if !head.starts_with("HTTP/1.") || !head.contains(" 200 ") {
        return None;
    }
    serde_json::from_str::<Value>(body).ok()?["version"]
        .as_str()
        .map(str::to_string)
}

fn on() -> Result<ExitCode, String> {
    if !cfg!(windows) {
        println!(
            "no logon task here: keep `shutup-and-run monitor serve` running (a terminal, or your desktop's autostart), then open http://127.0.0.1:{PORT}/"
        );
        return Ok(ExitCode::SUCCESS);
    }
    let dir = dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // A running monitor holds its .exe and its port: ended first, so this
    // version replaces it. `schtasks /End` leaves it running.
    let _ = crate::wsl::remove_named_task(TASK_NAME);
    let ended = crate::wsl::end_processes(PROCESS, false);
    if ended > 0 {
        println!("ended the monitor that was running");
    }
    let exe = crate::wsl::install_exe_copy(&dir).map_err(|e| e.0)?;
    crate::wsl::register_named_task(&exe, TASK_NAME, "monitor serve --background")
        .map_err(|e| e.0)?;
    let ours = env!("CARGO_PKG_VERSION");
    let mut answered = None;
    for _ in 0..30 {
        answered = running_version(PORT);
        if answered.as_deref() == Some(ours) {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    match answered {
        Some(version) if version == ours => {
            println!("monitor {ours} running; task {TASK_NAME} starts it at every logon")
        }
        Some(version) => {
            return Err(format!(
                "{NOT_STARTED}: version {version} still answers on 127.0.0.1:{PORT}, not {ours}"
            ))
        }
        None => {
            return Err(format!(
                "{NOT_STARTED}: nothing answers on 127.0.0.1:{PORT} 15 s after the start; its log is {}",
                dir.join(LOG_FILE).display()
            ))
        }
    }
    let shortcut = crate::wsl::desktop_dir().ok().and_then(|desktop| {
        let path = desktop.join(SHORTCUT_FILE);
        std::fs::write(
            &path,
            format!("[InternetShortcut]\r\nURL=http://127.0.0.1:{PORT}/\r\n"),
        )
        .ok()
        .map(|_| path)
    });
    println!("open http://127.0.0.1:{PORT}/");
    if let Some(path) = shortcut {
        println!("shortcut: {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn off() -> Result<ExitCode, String> {
    if !cfg!(windows) {
        println!("no logon task here: stop `shutup-and-run monitor serve` with Ctrl+C");
        return Ok(ExitCode::SUCCESS);
    }
    println!("{}", crate::wsl::remove_named_task(TASK_NAME));
    if crate::wsl::end_processes(PROCESS, false) > 0 {
        println!("ended the monitor that was running");
    }
    if let Ok(desktop) = crate::wsl::desktop_dir() {
        let _ = std::fs::remove_file(desktop.join(SHORTCUT_FILE));
    }
    println!(
        "the list of servers stays in {}",
        dir().join(FILE).display()
    );
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
pub(crate) mod tests;
