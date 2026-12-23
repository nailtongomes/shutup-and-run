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
#[path = "monitor/env_check.rs"]
mod env_check;
#[path = "monitor/repeat_edit.rs"]
mod repeat_edit;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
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
}

/// How a relay's containers reach its proxy when the person does not say:
/// Docker's bridge on the relay's own server.
pub const RELAY_PROXY_DEFAULT: &str = "172.17.0.1:8080";
pub const MAX_RELAYS: usize = 16;

/// A relay of internet sharing (docs/INTERNET.md): where its PCs dial in,
/// which is where `GET /pcs` is read, its token, and where the containers
/// reach its proxy.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayServer {
    pub name: String,
    /// `host:7000`: the PCs' port, which also answers `GET /pcs`.
    pub address: String,
    /// The bearer of `GET /pcs` and below: the operator's token. On a
    /// relay with one token (before TLS), also what every PC sends.
    pub token: String,
    /// `172.17.0.1:8080`: the proxy as the containers reach it.
    pub proxy: String,
    /// The relay speaks TLS (0.2.46): read over https, invitations are
    /// sars://, the proxy is https://.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tls: bool,
    /// The SHA-256 of its certificate, or of its private authority, for
    /// one the authorities Mozilla trusts did not sign. Only with `tls`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    /// What every PC sends, when the relay has two tokens (always with
    /// TLS): the private invitations carry it, never `token`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub join_token: String,
    /// The PCs this monitor invited, each with the name of the value
    /// (`{{kv.NAME}}`) that holds its password. PCs of one group share it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pcs: BTreeMap<String, String>,
    /// Every PC this monitor saw connected on the relay, invited here or
    /// not, with when it was last seen so (unix seconds; written when it
    /// connects and when it drops, not at every read). The relay forgets its
    /// PCs when it restarts; a PC that was off then would vanish from the
    /// list instead of showing as down.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<String, i64>,
    /// PCs the person suspended here: the relay keeps them in memory only,
    /// so the monitor sends them again when the relay's list says one is
    /// not suspended (after a restart).
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub suspended: std::collections::BTreeSet<String>,
}

impl std::fmt::Debug for RelayServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayServer")
            .field("name", &self.name)
            .field("address", &self.address)
            .field("token", &"***")
            .field("join_token", &"***")
            .field("proxy", &self.proxy)
            .field("tls", &self.tls)
            .field("fingerprint", &self.fingerprint)
            .field("pcs", &self.pcs)
            .field("seen", &self.seen)
            .field("suspended", &self.suspended)
            .finish()
    }
}

/// 1 to `max` letters, digits, spaces, '-', '_' or '.'.
fn plain_name(name: &str, max: usize) -> bool {
    (1..=max).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
}

impl RelayServer {
    /// The same relay in one spelling, or why not. An error never repeats
    /// the token.
    pub fn checked(mut self) -> Result<RelayServer, String> {
        use crate::internet::{valid_target, valid_word};
        self.name = self.name.trim().to_string();
        if !plain_name(&self.name, 40) {
            return Err(format!(
                "relay name {:?}: 1 to 40 letters, digits, spaces, '-', '_' or '.'",
                self.name
            ));
        }
        self.address = self.address.trim().to_string();
        if !valid_target(&self.address) || self.address.contains(['/', '@', '?']) {
            return Err(format!(
                "relay address {:?}: HOST:PORT where its PCs dial in, such as 203.0.113.10:7000",
                self.address
            ));
        }
        self.token = self.token.trim().to_string();
        if !valid_word(&self.token, 8..=256) {
            return Err(
                "the relay's token is 8 to 256 letters, digits, '-', '_' or '.', as in /etc/shutup-and-run/relay_token"
                    .to_string(),
            );
        }
        self.join_token = self.join_token.trim().to_string();
        if !self.join_token.is_empty() && !valid_word(&self.join_token, 8..=256) {
            return Err(
                "the PCs' token is 8 to 256 letters, digits, '-', '_' or '.', as in /etc/shutup-and-run/relay_token"
                    .to_string(),
            );
        }
        if self.join_token == self.token {
            return Err(
                "the PCs' token and the operator's must differ: give the operator's (RELAY_ADMIN_TOKEN) as the relay token"
                    .to_string(),
            );
        }
        if self.tls && self.join_token.is_empty() {
            return Err(
                "a relay of TLS has two tokens: give the PCs' one (RELAY_TOKEN) too".to_string(),
            );
        }
        self.fingerprint = match self.fingerprint.trim() {
            "" => String::new(),
            _ if !self.tls => {
                return Err("a certificate's fingerprint is for a relay of TLS".to_string())
            }
            raw => normalize_fingerprint(raw).ok_or(
                "the certificate's fingerprint is 64 hex digits (openssl x509 -fingerprint -sha256)",
            )?,
        };
        // With TLS the proxy is reached by the certificate's name.
        self.proxy = match self.proxy.trim() {
            "" if self.tls => format!("{}:8080", crate::tls::host_of(&self.address)),
            "" => RELAY_PROXY_DEFAULT.to_string(),
            proxy => proxy.to_string(),
        };
        if !valid_target(&self.proxy) || self.proxy.contains(['/', '@', '?']) {
            return Err(format!(
                "proxy {:?}: HOST:PORT where the containers reach it, such as {RELAY_PROXY_DEFAULT}",
                self.proxy
            ));
        }
        for (id, kv) in &self.pcs {
            if !valid_word(id, 1..=64) || !valid_kv_name(kv) {
                return Err(format!("relay {}: PC {id:?} is not a PC's id", self.name));
            }
        }
        Ok(self)
    }

    /// `https://HOST:7000` or `http://HOST:7000`, where it answers `/pcs`.
    fn base(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}", self.address)
    }

    /// The scheme of the proxy for containers.
    pub(crate) fn proxy_scheme(&self) -> &'static str {
        if self.tls {
            "https"
        } else {
            "http"
        }
    }

    /// The one-line invitation: `sars://` with TLS (and the pin when there
    /// is one), `sar://` without; with a login, the PCs' token too.
    pub(crate) fn invitation(&self, login: Option<(&str, &str)>) -> String {
        let scheme = if self.tls { "sars" } else { "sar" };
        let mut query = Vec::new();
        let at = match login {
            Some((id, secret)) => {
                let token = if self.join_token.is_empty() {
                    &self.token
                } else {
                    &self.join_token
                };
                query.push(format!("token={token}"));
                format!("{id}:{secret}@")
            }
            None => String::new(),
        };
        if !self.fingerprint.is_empty() {
            query.push(format!("pin={}", self.fingerprint.replace(':', "")));
        }
        let query = match query.is_empty() {
            true => String::new(),
            false => format!("?{}", query.join("&")),
        };
        format!("{scheme}://{at}{}{query}", self.address)
    }

    /// Straight to the relay, with its certificate checked when it has TLS.
    fn client(&self) -> Result<reqwest::Client, String> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(concat!(
                "shutup-and-run-monitor/",
                env!("CARGO_PKG_VERSION")
            ));
        if self.tls {
            let pin = (!self.fingerprint.is_empty()).then_some(self.fingerprint.as_str());
            let config = crate::tls::client_config(pin)?;
            builder = builder.use_preconfigured_tls((*config).clone());
        }
        builder.build().map_err(|e| e.to_string())
    }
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

/// Straight to the server: no proxy from the environment, no redirect.
fn client(
    url: &str,
    fingerprint: &str,
    seen: Arc<Mutex<Option<String>>>,
) -> Result<reqwest::Client, String> {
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
    builder.build().map_err(|e| e.to_string())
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

async fn read(server: &Server, diagnose: bool, before: Before, now: i64) -> Result<Answer, Fail> {
    let seen = Arc::new(Mutex::new(None));
    let client = client(&server.url, &server.fingerprint, seen.clone())
        .map_err(|e| Fail::Keep(UNREACHABLE, e))?;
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
    /// client's link, `webpanel::client_upcoming`).
    pub health: Option<Value>,
    pub repeats: Option<Value>,
}

pub struct Monitor {
    dir: PathBuf,
    // Lock order: `book`, then `seen`.
    book: Mutex<Book>,
    seen: Mutex<HashMap<String, Seen>>,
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
    /// The web panel's links of a server (0.2.58).
    pub(crate) links: std::sync::OnceLock<LinksOf>,
    /// Where this page itself listens: a server at that address would be
    /// the monitor reading itself.
    pub(crate) own: std::sync::OnceLock<SocketAddr>,
    /// What it notices in what it reads (`src/observe.rs`, 0.2.59).
    observe: Mutex<crate::observe::Observer>,
    /// The bursts this monitor sent, newest last (`SENT_FILE`).
    sent: Mutex<Vec<Sent>>,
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

/// What a relay last said: its PCs, or why not.
#[derive(Clone, Default)]
struct RelaySeen {
    checked_at: Option<i64>,
    ok_at: Option<i64>,
    code: Option<&'static str>,
    detail: String,
    pcs: Value,
    /// Addresses with many wrong proxy logins in the last hour.
    suspects: Value,
    /// The relay's certificate, with TLS: `expires`, `days_left`, `sha256`.
    certificate: Value,
    /// The PCs connected at the last answer.
    up: std::collections::BTreeSet<String>,
    /// The servers reached through it (`servers` of `GET /pcs`, 0.2.50).
    servers: Value,
}

/// The PCs a relay's `GET /pcs` says are connected.
fn connected_ids(pcs: &Value) -> std::collections::BTreeSet<String> {
    pcs.as_array()
        .into_iter()
        .flatten()
        .filter(|pc| pc["connected"] == true)
        .filter_map(|pc| pc["id"].as_str().map(str::to_string))
        .collect()
}

/// `GET /pcs` on the relay's port for PCs, with its operator token: the
/// PCs, the suspects and, with TLS, the certificate.
#[cfg(test)]
async fn read_relay(relay: &RelayServer) -> Result<(Value, Value, Value), (&'static str, String)> {
    read_relay_all(relay)
        .await
        .map(|(pcs, suspects, certificate, _)| (pcs, suspects, certificate))
}

/// `read_relay`, and the servers reached through it (0.2.50; `[]` from an
/// older relay).
type RelayAnswer = Result<(Value, Value, Value, Value), (&'static str, String)>;
async fn read_relay_owned(relay: RelayServer) -> (RelayServer, RelayAnswer) {
    let answer = read_relay_all(&relay).await;
    (relay, answer)
}

async fn read_relay_all(
    relay: &RelayServer,
) -> Result<(Value, Value, Value, Value), (&'static str, String)> {
    let client = relay.client().map_err(|e| (RELAY_UNREACHABLE, e))?;
    let response = client
        .get(format!("{}/pcs", relay.base()))
        .bearer_auth(&relay.token)
        .send()
        .await
        .map_err(|e| {
            let why = chain(&e);
            if e.is_connect() || e.is_timeout() {
                (RELAY_UNREACHABLE, why)
            } else {
                // A relay before 0.2.41 takes the request for a PC's greeting.
                (
                    RELAY_UNREACHABLE,
                    format!("{why} (a relay before 0.2.41 does not answer /pcs on this port)"),
                )
            }
        })?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| (RELAY_UNREACHABLE, chain(&e)))?;
    if bytes.len() > MAX_ANSWER {
        return Err((
            RELAY_REFUSED,
            "the answer is too long for a list".to_string(),
        ));
    }
    match status.as_u16() {
        200 => serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| {
                let pcs = v.get("pcs").filter(|p| p.is_array()).cloned()?;
                Some((
                    pcs,
                    v.get("suspects").cloned().unwrap_or(json!([])),
                    v.get("certificate").cloned().unwrap_or(Value::Null),
                    v.get("servers").cloned().unwrap_or(json!([])),
                ))
            })
            .ok_or((RELAY_REFUSED, "the answer is not a list of PCs".to_string())),
        401 => Err((RELAY_REFUSED, "the relay refused this token".to_string())),
        404 => Err((
            RELAY_REFUSED,
            "this relay runs without a token, so it gives no list".to_string(),
        )),
        _ => Err((RELAY_REFUSED, format!("{status}: {}", error_text(&bytes)))),
    }
}

/// What the person asks a relay from the page, with its token:
/// `GET /pcs/ID/secret` (Approve), `POST /pcs/ID/suspend` and `/resume`.
/// Once, never again by itself, but for a suspension the relay forgot.
async fn ask_relay(
    relay: &RelayServer,
    method: reqwest::Method,
    path: &str,
) -> Result<Value, String> {
    let client = relay.client()?;
    let response = client
        .request(method, format!("{}{path}", relay.base()))
        .bearer_auth(&relay.token)
        .header("content-length", "0")
        .send()
        .await
        .map_err(|e| format!("relay {}: {}", relay.name, chain(&e)))?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|e| chain(&e))?;
    if bytes.len() > MAX_ANSWER {
        return Err(format!("relay {}: the answer is too long", relay.name));
    }
    if !status.is_success() {
        let why = match status.as_u16() {
            404 if path.ends_with("/secret") => {
                "the relay does not know this PC now: it must be connected".to_string()
            }
            404 => "this relay does not answer that (it needs 0.2.44)".to_string(),
            _ => format!("{status}: {}", error_text(&bytes)),
        };
        return Err(format!("relay {}: {why}", relay.name));
    }
    serde_json::from_slice(&bytes).map_err(|_| format!("relay {}: not a JSON answer", relay.name))
}

impl Monitor {
    pub(crate) fn open(
        dir: &Path,
        log: Option<crate::wsl::Logger>,
    ) -> Result<Arc<Monitor>, String> {
        Ok(Arc::new(Monitor {
            dir: dir.to_path_buf(),
            book: Mutex::new(read_book(dir)?),
            seen: Mutex::new(HashMap::new()),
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
            links: std::sync::OnceLock::new(),
            own: std::sync::OnceLock::new(),
            observe: Mutex::new(crate::observe::Observer::open(dir)),
            sent: Mutex::new(read_sent(dir)),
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
                let result = tokio::time::timeout(
                    Duration::from_secs(POLL_SECS),
                    read(&server, due, before, started),
                )
                .await
                .unwrap_or_else(|_| {
                    Err(Fail::Keep(
                        UNREACHABLE,
                        "server read exceeded its time budget".into(),
                    ))
                });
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

    pub async fn run(self: Arc<Self>) {
        loop {
            self.poll_all().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(POLL_SECS)) => {}
                _ = self.wake.notified() => {}
            }
        }
    }

    fn state(&self, lang: crate::hints::Lang) -> Value {
        let mut state = self.state_core(lang);
        state["observe"] = self.observation(lang);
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
        })
    }

    /// What the page's state holds, for the web panel's analysis link
    /// (`crate::analysis`, which takes from it field by field).
    pub(crate) fn analysis_state(&self) -> Value {
        self.state_core(crate::hints::Lang::En)
    }

    pub(crate) fn is_web(&self) -> bool {
        self.web.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The names of the servers on the list.
    pub(crate) fn server_names(&self) -> Vec<String> {
        let book = self.book.lock().expect("book");
        book.servers.iter().map(|s| s.name.clone()).collect()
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
            repeats: if s.repeats_failed { None } else { s.repeats },
        })
    }

    /// One GET to a server, with its token, its pin and the same stop on a
    /// `401` or `403` as the page's calls: the status and the JSON body.
    pub(crate) async fn get_json(&self, name: &str, path: &str) -> Result<(u16, Value), String> {
        let server = self
            .server(name)
            .ok_or_else(|| format!("no server named {name:?}"))?;
        if self.stopped(&server.name).is_some() {
            return Err("this server is not read until its token is fixed".to_string());
        }
        let seen = Arc::new(Mutex::new(None));
        let client = client(&server.url, &server.fingerprint, seen.clone())?;
        match send(&client, &server, reqwest::Method::GET, path, None, &seen).await {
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
        .route("/api/servers/display-name", post(save_display_name))
        .route("/api/servers/remove", post(remove_server))
        .route("/api/servers/retry", post(retry_server))
        .route("/api/fingerprint", post(read_fingerprint))
        .route("/api/cancel", post(cancel))
        .route("/api/repeats/stop", post(stop_repeat))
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
        .route("/api/server-admin", post(server_admin))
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
        r#"<a id="web-link" href="/web"></a> <a id="beats-link" href="/beats"></a>"#
    } else {
        ""
    };
    Html(shell(
        lang,
        "shutup-and-run monitor",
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
        "shutup-and-run monitor: docs",
        "/ui/core.js",
        &body
            .replace("{{SOURCE}}", SOURCE_URL)
            .replace("{{PORT}}", &PORT.to_string()),
    ))
}

// ---------------------------------------------------------------------------
// The secrets page (0.2.61): the Values and the servers' tokens, for the
// person who saved them, one at a time and only when asked

async fn secrets_page() -> Html<String> {
    let lang = if pt() { "pt" } else { "en" };
    Html(shell(
        lang,
        "shutup-and-run monitor: secrets",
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
struct DisplayName {
    name: String,
    display_name: String,
}

async fn save_display_name(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<DisplayName>,
) -> Response {
    let display_name = match checked_display_name(&form.display_name) {
        Ok(value) => value,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let result = monitor.change(|book| {
        let server = book
            .servers
            .iter_mut()
            .find(|server| server.name == form.name)
            .ok_or_else(|| "unknown server".to_owned())?;
        server.display_name = display_name;
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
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
            display_name: old
                .map(|i| book.servers[i].display_name.clone())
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
        let all = self.sent.lock().expect("sent");
        all.iter()
            .rev()
            .find(|s| s.server == server && s.ids.iter().any(|x| x == id))
            .cloned()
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
        let path = format!("/v1/repeats/{id}/run");
        let answer = send(&client, &server, reqwest::Method::POST, &path, None, &seen).await;
        self.wake.notify_one();
        match answer {
            Ok((status, _, body)) => {
                let code = match status {
                    401 => Some(TOKEN_REJECTED),
                    403 if serde_json::from_slice::<Value>(&body).is_err() => Some(BANNED),
                    _ => None,
                };
                if let Some(code) = code {
                    self.mark(&server.name, code, path);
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
// A job's screen, one at a time, with the mouse and the keyboard

/// What a screen shows: a running job's, or a Windows server's own desktop
/// (`src/desktop.rs`, 0.3.12).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shown {
    Job(String),
    Desktop,
}

impl Shown {
    /// Its route on the server; `None` for what is not a job's id.
    fn route(&self) -> Option<String> {
        match self {
            Shown::Job(id) => job_id_ok(id).then(|| format!("/v1/jobs/{id}/screen")),
            Shown::Desktop => Some("/v1/desktop".to_string()),
        }
    }
}

impl Monitor {
    /// Whether the job's screen answers now (`GET /v1/jobs/{id}/screen`,
    /// 0.2.49), or the desktop (`GET /v1/desktop`), or the answer for the
    /// page: the server's code and its hint.
    pub(crate) async fn probe_screen(
        &self,
        name: &str,
        shown: &Shown,
    ) -> Result<(), Box<Response>> {
        let Some(path) = shown.route() else {
            return Err(Box::new(refused(StatusCode::BAD_REQUEST, "not a job id")));
        };
        let Some(server) = self.server(name) else {
            return Err(Box::new(refused(
                StatusCode::NOT_FOUND,
                format!("no server named {name:?}"),
            )));
        };
        if let Some(answer) = self.stopped(&server.name) {
            return Err(Box::new(answer));
        }
        let seen = Arc::new(Mutex::new(None));
        let client = match client(&server.url, &server.fingerprint, seen.clone()) {
            Ok(client) => client,
            Err(e) => return Err(Box::new(refused(StatusCode::BAD_GATEWAY, e))),
        };
        let failed = |code: &'static str, detail: String| {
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
        };
        let (status, _, body) =
            match send(&client, &server, reqwest::Method::GET, &path, None, &seen).await {
                Ok(answer) => answer,
                Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
                    return Err(Box::new(failed(code, detail)))
                }
            };
        match status {
            200 => Ok(()),
            401 | 403 => {
                let code = if status == 401 {
                    TOKEN_REJECTED
                } else {
                    BANNED
                };
                self.mark(&server.name, code, format!("{path}: {status}"));
                Err(Box::new(failed(code, format!("{path}: {status}"))))
            }
            _ => {
                let answer = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                let known: &[&'static str] = match shown {
                    Shown::Job(_) => &[crate::screen::VIEW_OFF, crate::screen::NOT_AVAILABLE],
                    Shown::Desktop => &[
                        crate::desktop::VIEW_OFF,
                        crate::desktop::PASSWORD_REFUSED,
                        crate::desktop::NOT_AVAILABLE,
                    ],
                };
                let code = known
                    .iter()
                    .find(|c| answer["code"].as_str() == Some(c))
                    .unwrap_or(&known[known.len() - 1]);
                let detail = match answer["error"].as_str() {
                    Some(error) => error.to_string(),
                    // No code: a server before 0.2.49, without the route.
                    None => format!("{path}: {status}"),
                };
                Err(Box::new(failed(code, detail)))
            }
        }
    }

    /// One request of a job's screen, `path` and its query being that path
    /// of `/v1/jobs/{id}/screen` (or of `/v1/desktop`, whose only one is its
    /// WebSocket) on the server named `name`, with the token,
    /// over the pinned certificate: a file of noVNC, or its WebSocket
    /// joined until `until` ends, through `view_only` when given. Whoever
    /// calls has checked who may, and the WebSocket's `Origin`.
    pub(crate) async fn screen_request(
        &self,
        name: &str,
        shown: &Shown,
        path: &str,
        request: Request,
        until: Option<crate::screen::Until>,
        view_only: Option<crate::viewonly::ViewOnly>,
    ) -> Response {
        let Some(server) = self.server(name) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let route = shown.route();
        let (None, Some(route)) = (self.stopped(&server.name), route) else {
            return StatusCode::FORBIDDEN.into_response();
        };
        // The URL library resolves `..` and `%2e%2e`: a script of the job's
        // own page could climb out of `/v1/jobs/{id}/screen` to the
        // server's other routes, with this monitor's token.
        let lower = path.to_ascii_lowercase();
        if ["..", "%2e", "\\", "%5c"]
            .iter()
            .any(|bad| lower.contains(bad))
            || !path.starts_with('/')
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let target = match request.uri().query() {
            Some(query) => format!("{route}{path}?{query}"),
            None => format!("{route}{path}"),
        };
        if crate::screen::is_websocket(request.headers()) {
            let address = address_of(&server.url).to_string();
            // Through a relay, the server's route comes first.
            let target = format!("{}{target}", route_of(&server.url).unwrap_or_default());
            let pin = (!server.fingerprint.is_empty()).then_some(server.fingerprint.as_str());
            let Ok(Ok(tcp)) =
                tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(&address))
                    .await
            else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            let stream: crate::tls::Stream = if server.url.starts_with("https://") {
                match crate::tls::connect(tcp, &address, pin).await {
                    Ok(stream) => stream,
                    Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
                }
            } else {
                Box::new(tcp)
            };
            let token = format!("Authorization: Bearer {}\r\n", server.token);
            return crate::screen::join(
                stream, &address, &target, &token, request, until, view_only,
            )
            .await;
        }
        let seen = Arc::new(Mutex::new(None));
        let Ok(client) = client(&server.url, &server.fingerprint, seen) else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let answer = client
            .get(format!("{}{target}", server.url))
            .bearer_auth(&server.token)
            .send()
            .await;
        match answer {
            Ok(answer) if matches!(answer.status().as_u16(), 401 | 403) => {
                let status = answer.status().as_u16();
                let code = if status == 401 {
                    TOKEN_REJECTED
                } else {
                    BANNED
                };
                self.mark(&server.name, code, format!("{target}: {status}"));
                StatusCode::FORBIDDEN.into_response()
            }
            Ok(answer) => crate::screen::passed_on(answer).await,
            Err(_) => StatusCode::BAD_GATEWAY.into_response(),
        }
    }
}

/// `POST /api/screen`: asks the server whether the job's screen answers
/// (`GET /v1/jobs/{id}/screen`, 0.2.49) and, when it does, makes it the
/// one the screen's listener shows. The page opens the address it answers.
async fn take_screen(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if monitor.is_web() {
        // The web panel answers `/api/screen` itself, with a screen on a
        // name of its own (`webpanel::admin_screen`); this is never reached
        // there.
        return refused(
            StatusCode::NOT_FOUND,
            "the web panel shows a screen on its own name",
        );
    }
    let Some(port) = monitor.screen_port.get().copied() else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "the screen's listener of this monitor is not up",
        );
    };
    if let Err(answer) = monitor
        .probe_screen(&form.name, &Shown::Job(form.id.clone()))
        .await
    {
        return *answer;
    }
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "no such server");
    };
    *monitor.screen.lock().expect("screen") = Some((server.name.clone(), form.id.clone()));
    monitor.screen_turn.send_modify(|turn| *turn += 1);
    if let Some(log) = &monitor.log {
        log.raw(&format!(
            "monitor: took the screen of job {} on {}",
            form.id, server.name
        ));
    }
    Json(json!({
        "ok": true,
        "url": format!("http://127.0.0.1:{port}/vnc.html?autoconnect=1&resize=scale&path=websockify"),
    }))
    .into_response()
}

/// `POST /api/screen/close`: nothing is shown any more, and the joined
/// WebSocket ends.
async fn close_screen(State(monitor): State<Arc<Monitor>>) -> Response {
    let had = monitor.screen.lock().expect("screen").take();
    monitor.screen_turn.send_modify(|turn| *turn += 1);
    if let (Some((name, id)), Some(log)) = (had, &monitor.log) {
        log.raw(&format!("monitor: closed the screen of job {id} on {name}"));
    }
    Json(json!({"ok": true})).into_response()
}

pub(crate) fn job_id_ok(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The screen's own listener, on 127.0.0.1 and a port the system gives: an
/// origin apart from the page's, since noVNC's page comes from the job's
/// container and, on the page's origin, its script could call `/api/*`.
pub async fn serve_screen(monitor: Arc<Monitor>) -> std::io::Result<u16> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let _ = monitor.screen_port.set(port);
    let app = screen_router(monitor).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(port)
}

fn screen_router(monitor: Arc<Monitor>) -> Router {
    Router::new()
        .fallback(screen_proxy)
        .layer(axum::middleware::from_fn(crate::status::local_only))
        .with_state(monitor)
}

/// Every path of the screen's listener is that path of the job's screen on
/// its server, `GET /v1/jobs/{id}/screen/...`, with the token, over the
/// pinned certificate. Nothing but the job taken last.
async fn screen_proxy(State(monitor): State<Arc<Monitor>>, request: Request) -> Response {
    let nothing = || {
        let text = if pt() {
            "Nenhuma tela aberta: escolha Assumir controle numa tarefa na página do monitor."
        } else {
            "No screen is open: choose Take control on a job on the monitor's page."
        };
        (StatusCode::NOT_FOUND, text).into_response()
    };
    if request.method() != axum::http::Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some((name, id)) = monitor.screen.lock().expect("screen").clone() else {
        return nothing();
    };
    if monitor.server(&name).is_none() {
        return nothing();
    }
    if crate::screen::is_websocket(request.headers())
        && !crate::status::same_origin(request.headers())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = request.uri().path().to_string();
    let mut turn = monitor.screen_turn.subscribe();
    let until: crate::screen::Until = Box::pin(async move {
        let _ = turn.changed().await;
    });
    monitor
        .screen_request(&name, &Shown::Job(id), &path, request, Some(until), None)
        .await
}

// ---------------------------------------------------------------------------
// A burst: the same request pushed N times, each once

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PushForm {
    #[serde(default)]
    required_env: RequiredEnv,
    name: String,
    /// A request as `POST /v1/jobs` takes it. Every `{i}` in it becomes the
    /// job's number, 1 to `count`.
    request: Value,
    #[serde(default = "one")]
    count: u32,
}

fn one() -> u32 {
    1
}

/// Every `{i}` in every string of the request becomes `i`, and every
/// `{run}` the burst's own value: a `job_key` with it is a new job on every
/// push, where one without it answers `200` with the job that already ran.
fn numbered(request: &Value, i: u32, run: &str) -> Value {
    match request {
        Value::String(text) => {
            Value::String(text.replace("{i}", &i.to_string()).replace("{run}", run))
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| numbered(v, i, run)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), numbered(v, i, run)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Every `from` in every string of the request becomes `to`.
fn replaced(request: &Value, from: &str, to: &str) -> Value {
    match request {
        Value::String(text) => Value::String(text.replace(from, to)),
        Value::Array(items) => Value::Array(items.iter().map(|v| replaced(v, from, to)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), replaced(v, from, to)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Whether some string of the request has `text`.
fn mentions(request: &Value, text: &str) -> bool {
    match request {
        Value::String(s) => s.contains(text),
        Value::Array(items) => items.iter().any(|v| mentions(v, text)),
        Value::Object(map) => map.values().any(|v| mentions(v, text)),
        _ => false,
    }
}

/// `{watch}` (0.2.66): only on the web panel with a name for screens, in
/// a request with a `job_key` (the link finds its job by it) and no
/// `repeat` (a repeat's runs list no key of their own).
fn watch_checked(request: &Value, on_panel: bool) -> Result<bool, String> {
    if !mentions(request, WATCH) {
        return Ok(false);
    }
    if !on_panel {
        return Err("{watch} is a link of the web panel with a name for screens (--screen-url): this monitor makes none".to_string());
    }
    if !request.get("job_key").is_some_and(Value::is_string) {
        return Err(
            "{watch} needs a job_key, such as run-{run}-{i}: the link finds its job by it"
                .to_string(),
        );
    }
    // 0.3.0: in env only. A command line shows in `ps` and `docker
    // inspect` on the server, and whoever has the link watches the screen.
    if let Some((field, _)) = request
        .as_object()
        .into_iter()
        .flatten()
        .find(|(field, value)| *field != "env" && mentions(value, WATCH))
    {
        return Err(format!(
            "{{watch}} goes in env only, not in the {field}: a command line shows in ps and docker inspect"
        ));
    }
    if request.get("repeat").is_some() {
        return Err(
            "{watch} does not go with repeat: a repeat's runs have no job_key of their own"
                .to_string(),
        );
    }
    Ok(true)
}

/// `{run}` of a burst sent at `unix`: its UTC time, `20261130-142205`, in
/// the characters a `job_key` takes.
fn run_id(unix: i64) -> String {
    crate::status::unix_to_iso(unix)
        .trim_end_matches('Z')
        .replace(['-', ':'], "")
        .replace('T', "-")
}

/// Every `{{kv.NAME}}` in every string of the request becomes the stored
/// value; a name not in the store refuses the whole request, before
/// anything is sent. A value is put in as it is: it is not read for `{i}`
/// or for another name.
fn with_kv(request: &Value, kv: &BTreeMap<String, String>) -> Result<Value, String> {
    Ok(match request {
        Value::String(text) => {
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some(start) = rest.find("{{") {
                let after = &rest[start + 2..];
                let Some(end) = after.find("}}") else { break };
                out.push_str(&rest[..start]);
                match after[..end].trim().strip_prefix("kv.") {
                    Some(name) => {
                        let name = name.trim();
                        let value = kv.get(name).ok_or_else(|| {
                            format!("kv.{name} is not in this monitor's store: add it under Values")
                        })?;
                        out.push_str(value);
                    }
                    // Not ours, `{{ $json.x }}` for one: left as it is.
                    None => out.push_str(&rest[start..start + 2 + end + 2]),
                }
                rest = &after[end + 2..];
            }
            out.push_str(rest);
            Value::String(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| with_kv(v, kv))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), with_kv(v, kv)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// What can be told before anything is sent.
fn burst_checked(request: &Value, count: u32) -> Result<(), String> {
    if !(1..=MAX_BURST).contains(&count) {
        return Err(format!("count is 1 to {MAX_BURST}"));
    }
    let Some(map) = request.as_object() else {
        return Err("the request is a JSON object, as POST /v1/jobs takes it".to_string());
    };
    if map
        .get("metadata")
        .is_some_and(|m| m.to_string().contains("{{"))
    {
        return Err("metadata must not reference stored values".into());
    }
    if !map.get("image").is_some_and(Value::is_string) {
        return Err("the request needs \"image\"".to_string());
    }
    if count > 1 {
        if let Some(key) = map.get("job_key").and_then(Value::as_str) {
            if !key.contains("{i}") {
                return Err(format!(
                    "{count} jobs with one job_key are one job: put {{i}} in it, such as {key}-{{i}}"
                ));
            }
        }
    }
    Ok(())
}

/// One push's answer, without its body: an id, or why not.
#[derive(Clone, Debug, Serialize)]
struct Pushed {
    i: u32,
    /// 0: no answer.
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_key: Option<String>,
    /// The repeat this push made, or the one its `job_key` names.
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// On a `200`, the job that already had this `job_key`: `running` or
    /// `exited`, and how and when it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    job_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<i64>,
    #[serde(skip)]
    code: Option<&'static str>,
    /// The watch link made for it (`{watch}`), never sent to the page.
    #[serde(skip)]
    watch: Option<String>,
}

impl Pushed {
    /// An answer every other copy would get too: the burst stops there.
    fn ends_burst(&self) -> bool {
        matches!(self.status, 0 | 400 | 401 | 403 | 404 | 409 | 413 | 422)
    }

    fn label(&self) -> String {
        match (&self.reason, self.status) {
            (_, 0) => "no answer".to_string(),
            (Some(reason), status) => format!("{status} {reason}"),
            (None, status) => status.to_string(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn push_one(
    client: &reqwest::Client,
    server: &Server,
    request: &Value,
    kv: &BTreeMap<String, String>,
    i: u32,
    run: &str,
    seen: &Mutex<Option<String>>,
    watch: Option<(&dyn WatchLinks, &str)>,
) -> Pushed {
    // Numbered first, then the watch link, then the values: a value is
    // never read for `{i}` or `{watch}`. Checked whole before the first
    // copy, so a name is never missing here.
    let mut body = numbered(request, i, run);
    let job_key = body
        .get("job_key")
        .and_then(Value::as_str)
        .map(String::from);
    let mut made = None;
    if let (Some((watch, origin)), Some(key)) = (watch, &job_key) {
        match watch.make(origin, &server.name, key) {
            Ok((id, url)) => {
                body = replaced(&body, WATCH, &url);
                made = Some(id);
            }
            Err(e) => {
                return Pushed {
                    i,
                    status: 0,
                    id: None,
                    job_key,
                    repeat_id: None,
                    reason: None,
                    retry_after: None,
                    error: Some(e),
                    job_status: None,
                    job_reason: None,
                    exit_code: None,
                    ended_at: None,
                    code: None,
                    watch: None,
                }
            }
        }
    }
    let body = with_kv(&body, kv).unwrap_or(body);
    let mut out = Pushed {
        i,
        status: 0,
        id: None,
        job_key,
        repeat_id: None,
        reason: None,
        retry_after: None,
        error: None,
        job_status: None,
        job_reason: None,
        exit_code: None,
        ended_at: None,
        code: None,
        watch: made,
    };
    match send(
        client,
        server,
        reqwest::Method::POST,
        "/v1/jobs",
        Some(&body),
        seen,
    )
    .await
    {
        Ok((status, retry_after, bytes)) => {
            let answer = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
            let text = |key: &str| answer.get(key).and_then(Value::as_str).map(String::from);
            out.status = status;
            out.retry_after = retry_after;
            out.id = text("id").filter(|_| (200..300).contains(&status));
            out.repeat_id = text("repeat_id");
            // A `200` for a repeat's job_key is the repeat itself: its id,
            // and its run, if one runs.
            // A `201` (0.3.1) is a schedule made: no run yet.
            if (status == 200 || status == 201) && answer.get("runs").is_some() {
                out.repeat_id = out.id.take();
                out.id = text("job").filter(|_| answer["state"] == "running");
            }
            // On a 200 `reason` is how that job ended, not a refusal.
            out.reason = text("reason").filter(|_| !(200..300).contains(&status));
            if status == 200 {
                out.job_status = text("status");
                out.job_reason = text("reason");
                out.exit_code = answer.get("exit_code").and_then(Value::as_i64);
                out.ended_at = answer.get("ended_at").and_then(Value::as_i64);
            }
            if !(200..300).contains(&status) {
                out.error = Some(error_text(&bytes)).filter(|e| !e.is_empty());
            }
            // A ban answers 403 with no body; the allowlist, with its error.
            out.code = match status {
                401 => Some(TOKEN_REJECTED),
                403 if bytes.is_empty() => Some(BANNED),
                _ => None,
            };
        }
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
            out.error = Some(detail);
            out.code = Some(code);
        }
    }
    out
}

/// The person's push from the page: the first alone, then the rest eight at
/// a time. Each is sent once: a refused one is reported with its reason and
/// `Retry-After`, not kept or sent again. Sending the same burst again is
/// safe when `job_key` has `{i}`: what the server took answers `200`.
async fn push(
    State(monitor): State<Arc<Monitor>>,
    headers: HeaderMap,
    Json(form): Json<PushForm>,
) -> Response {
    if let Err(e) = burst_checked(&form.request, form.count) {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    // The values go into the request here and nowhere else: not the log,
    // not the answer, not a template.
    let kv = monitor.book.lock().expect("book").kv.clone();
    if let Err(e) = with_kv(&numbered(&form.request, 1, "preview"), &kv)
        .and_then(|request| require_env(&request, &form.required_env))
    {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    let links = monitor.watch_links.get().map(|w| &**w);
    // The panel's own origin, which its gate checked on this POST.
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| o.starts_with("https://") || o.starts_with("http://"))
        .unwrap_or("");
    let watch = match watch_checked(&form.request, links.is_some() && !origin.is_empty()) {
        Ok(true) => links.map(|w| (w, origin)),
        Ok(false) => None,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let Some(server) = monitor.server(&form.name) else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {:?}", form.name),
        );
    };
    if let Some(answer) = monitor.stopped(&server.name) {
        return answer;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let run = run_id(crate::status::now_unix());
    let first = push_one(&client, &server, &form.request, &kv, 1, &run, &seen, watch).await;
    let mut all = vec![first.clone()];
    let stopped_early = first.ends_burst() && form.count > 1;
    if !first.ends_burst() {
        use futures_util::StreamExt;
        let rest: Vec<Pushed> = futures_util::stream::iter(2..=form.count)
            .map(|i| push_one(&client, &server, &form.request, &kv, i, &run, &seen, watch))
            .buffer_unordered(BURST_PARALLEL)
            .collect()
            .await;
        all.extend(rest);
    }
    all.sort_by_key(|p| p.i);
    if let Some((watch, _)) = watch {
        // A link opens only for a job this push started: not for one its
        // job_key had started before (`200`), nor for a refused one.
        let unused: Vec<String> = all
            .iter()
            .filter(|p| p.status != 202)
            .filter_map(|p| p.watch.clone())
            .collect();
        watch.settle(&unused);
    }
    let ids: Vec<String> = all
        .iter()
        .flat_map(|p| [p.id.clone(), p.repeat_id.clone()])
        .flatten()
        .collect();
    if !ids.is_empty() {
        monitor.note_sent(Sent {
            required_env: form.required_env.clone(),
            server: server.name.clone(),
            at: crate::status::now_unix(),
            request: form.request.clone(),
            count: form.count,
            ids,
        });
    }
    if let Some(code) = all
        .iter()
        .find_map(|p| p.code.filter(|c| *c == TOKEN_REJECTED || *c == BANNED))
    {
        monitor.mark(&server.name, code, "POST /v1/jobs".to_string());
    }
    monitor.wake.notify_one();

    let mut by_answer: BTreeMap<String, u32> = BTreeMap::new();
    for p in &all {
        *by_answer.entry(p.label()).or_default() += 1;
    }
    let count = |status: u16| all.iter().filter(|p| p.status == status).count();
    let summary = by_answer
        .iter()
        .map(|(label, n)| format!("{label} x{n}"))
        .collect::<Vec<_>>()
        .join(", ");
    if let Some(log) = &monitor.log {
        log.raw(&format!(
            "monitor: {}: pushed {} of {}: {summary}",
            server.name,
            all.len(),
            form.count
        ));
    }
    let first_problem = all
        .iter()
        .find(|p| !(200..300).contains(&p.status))
        .map(|p| {
            json!({
                "status": p.status,
                "reason": p.reason,
                "error": p.error,
                "code": p.code,
                "hint": p.code.map(crate::hints::hint),
            })
        });
    Json(json!({
        "ok": true,
        "server": server.name,
        "asked": form.count,
        "sent": all.len(),
        "accepted": count(202),
        "already_there": count(200),
        // 0.3.1: schedules made (`repeat.cron`), none started yet.
        "scheduled": count(201),
        // Of those, the ones whose job had already ended: that job_key ran.
        "already_ended": all.iter().filter(|p| p.job_status.as_deref() == Some("exited")).count(),
        "run": run,
        "by_answer": by_answer,
        "retry_after": all.iter().filter_map(|p| p.retry_after).max(),
        "stopped_early": stopped_early,
        "first_problem": first_problem,
        "jobs": all,
    }))
    .into_response()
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
// The snapshot: this monitor whole, to set it up again on another PC

/// What a snapshot file says it is. An export of 0.2.38 and 0.2.39 (the
/// list alone, without it) is read too.
const SNAPSHOT: &str = "shutup-and-run monitor snapshot";
/// PBKDF2-HMAC-SHA256 rounds for a new snapshot; a file may ask for more,
/// up to the maximum, never fewer than the minimum.
const SNAPSHOT_ROUNDS: u32 = 600_000;
const SNAPSHOT_MIN_ROUNDS: u32 = 100_000;
const SNAPSHOT_MAX_ROUNDS: u32 = 10_000_000;
const SNAPSHOT_MIN_PASSWORD: usize = 8;
/// A snapshot is the list plus a little: 200 values of 64 KiB is 13 MiB.
const SNAPSHOT_MAX_BYTES: usize = 24 * 1024 * 1024;
/// The page's own preferences, kept in the browser, that a snapshot carries.
const PAGE_KEYS: [&str; 8] = [
    "monitor.lang",
    "monitor.theme",
    "monitor.selected",
    "monitor.ended.failed",
    "monitor.ended.limit",
    "monitor.ended.open",
    "monitor.ended.short",
    "monitor.notify",
];

fn page_checked(page: BTreeMap<String, String>) -> BTreeMap<String, String> {
    page.into_iter()
        .filter(|(k, v)| PAGE_KEYS.contains(&k.as_str()) && v.len() <= 100)
        .collect()
}

/// AES-256-GCM under a key from the password (PBKDF2-HMAC-SHA256, a random
/// salt): the servers, their tokens, the values and the templates, sealed.
fn seal(plain: &[u8], password: &str) -> Result<Value, String> {
    use base64::Engine as _;
    use ring::rand::SecureRandom as _;
    let random = ring::rand::SystemRandom::new();
    let (mut salt, mut nonce) = ([0u8; 16], [0u8; 12]);
    random
        .fill(&mut salt)
        .and_then(|()| random.fill(&mut nonce))
        .map_err(|_| "no random numbers on this PC")?;
    let key = snapshot_key(password, &salt, SNAPSHOT_ROUNDS);
    let mut data = plain.to_vec();
    key.seal_in_place_append_tag(
        ring::aead::Nonce::assume_unique_for_key(nonce),
        ring::aead::Aad::from(SNAPSHOT.as_bytes()),
        &mut data,
    )
    .map_err(|_| "the snapshot could not be sealed")?;
    let b64 = base64::engine::general_purpose::STANDARD;
    Ok(json!({
        "cipher": "AES-256-GCM",
        "kdf": "PBKDF2-HMAC-SHA256",
        "rounds": SNAPSHOT_ROUNDS,
        "salt": b64.encode(salt),
        "nonce": b64.encode(nonce),
        "data": b64.encode(data),
    }))
}

fn snapshot_key(password: &str, salt: &[u8], rounds: u32) -> ring::aead::LessSafeKey {
    let mut key = [0u8; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(rounds.max(1)).expect("not zero"),
        salt,
        password.as_bytes(),
        &mut key,
    );
    ring::aead::LessSafeKey::new(
        ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key).expect("a 32-byte key"),
    )
}

/// The sealed part opened, or why not. An error never repeats the password.
fn unseal(sealed: &Value, password: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD;
    let text = |key: &str| sealed.get(key).and_then(Value::as_str).unwrap_or_default();
    if text("cipher") != "AES-256-GCM" || text("kdf") != "PBKDF2-HMAC-SHA256" {
        return Err("sealed with something this version does not know".into());
    }
    let rounds = sealed.get("rounds").and_then(Value::as_u64).unwrap_or(0);
    if !(SNAPSHOT_MIN_ROUNDS as u64..=SNAPSHOT_MAX_ROUNDS as u64).contains(&rounds) {
        return Err("the sealed part is damaged (rounds)".into());
    }
    let decode = |key: &str| b64.decode(text(key)).ok();
    let (Some(salt), Some(nonce), Some(mut data)) =
        (decode("salt"), decode("nonce"), decode("data"))
    else {
        return Err("the sealed part is damaged".into());
    };
    let nonce: [u8; 12] = nonce
        .try_into()
        .map_err(|_| "the sealed part is damaged (nonce)")?;
    let key = snapshot_key(password, &salt, rounds as u32);
    let plain = key
        .open_in_place(
            ring::aead::Nonce::assume_unique_for_key(nonce),
            ring::aead::Aad::from(SNAPSHOT.as_bytes()),
            &mut data,
        )
        .map_err(|_| "wrong password, or the file was changed")?;
    Ok(plain.to_vec())
}

/// The file as written: the list and the page's preferences, in the clear
/// or sealed with the password.
fn snapshot(book: &Book, page: BTreeMap<String, String>, password: &str) -> Result<Value, String> {
    let mut body = serde_json::to_value(book).map_err(|e| e.to_string())?;
    if !page.is_empty() {
        body["page"] = json!(page);
    }
    let mut file = json!({
        "snapshot": SNAPSHOT,
        "version": env!("CARGO_PKG_VERSION"),
        "saved_at": crate::status::unix_to_iso(crate::status::now_unix()),
    });
    if password.is_empty() {
        for (key, value) in body.as_object().cloned().unwrap_or_default() {
            file[key] = value;
        }
    } else {
        let plain = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        file["sealed"] = seal(&plain, password)?;
    }
    Ok(file)
}

struct Opened {
    book: Book,
    page: BTreeMap<String, String>,
    sealed: bool,
    saved_at: Option<String>,
    version: Option<String>,
}

enum NotOpened {
    NeedsPassword,
    Bad(String),
}

/// A snapshot, or an export of 0.2.38 or 0.2.39, read and checked.
fn open_snapshot(file: Value, password: &str) -> Result<Opened, NotOpened> {
    let bad = |e: &str| NotOpened::Bad(e.to_string());
    let Value::Object(mut map) = file else {
        return Err(bad("not a JSON object"));
    };
    match map.remove("snapshot") {
        None => {}
        Some(Value::String(s)) if s == SNAPSHOT => {}
        Some(_) => return Err(bad("not a monitor snapshot")),
    }
    let text = |v: Option<Value>| v.and_then(|v| v.as_str().map(str::to_string));
    let saved_at = text(map.remove("saved_at"));
    let version = text(map.remove("version"));
    // A server shared with its client says so in the clear, to restore by
    // merging; what it carries is sealed like the rest.
    map.remove("share");
    let sealed = map.remove("sealed");
    let is_sealed = sealed.is_some();
    if let Some(sealed) = sealed {
        if !map.is_empty() {
            return Err(bad("a sealed snapshot carries nothing in the clear"));
        }
        if password.is_empty() {
            return Err(NotOpened::NeedsPassword);
        }
        let plain = unseal(&sealed, password).map_err(NotOpened::Bad)?;
        map = serde_json::from_slice(&plain).map_err(|e| NotOpened::Bad(e.to_string()))?;
    }
    let page = match map.remove("page") {
        Some(page) => serde_json::from_value::<BTreeMap<String, String>>(page)
            .map_err(|e| NotOpened::Bad(format!("page: {e}")))?,
        None => BTreeMap::new(),
    };
    let book = serde_json::from_value::<Book>(Value::Object(map))
        .map_err(|e| NotOpened::Bad(e.to_string()))
        .and_then(|b| b.checked().map_err(NotOpened::Bad))?;
    Ok(Opened {
        book,
        page: page_checked(page),
        sealed: is_sealed,
        saved_at,
        version,
    })
}

/// `0.2.61` as `[0, 2, 61]`; `v` and a suffix after `-` are left out.
fn version_of(v: &str) -> Option<Vec<u64>> {
    v.trim()
        .trim_start_matches('v')
        .split(['.', '-'])
        .take(3)
        .map(|p| p.parse().ok())
        .collect()
}

/// Whether a snapshot's `version` is of a release after this binary's.
fn newer_than_this(version: &str) -> bool {
    match (version_of(version), version_of(env!("CARGO_PKG_VERSION"))) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Whether a server's `/health` names a release that answers
/// `/v1/diagnostics` (0.2.61): an older one is not asked (0.2.62), so it
/// gets no request that can only be a 404.
fn has_diagnostics(health: &Value) -> bool {
    health["version"]
        .as_str()
        .and_then(version_of)
        .is_some_and(|v| v >= vec![0, 2, 61])
}

/// What says the ended jobs changed: the count of ended jobs by reason in
/// `/metrics`, which the monitor reads anyway.
fn ended_mark(metrics: &Metrics) -> String {
    metrics
        .ended
        .iter()
        .map(|(reason, n)| format!("{reason}={n}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// What a restore does to one list: by name, never a value.
fn changes<'a>(
    now: impl Iterator<Item = &'a String> + Clone,
    incoming: impl Iterator<Item = &'a String> + Clone,
    replace: bool,
) -> Value {
    let now: Vec<&String> = now.collect();
    let incoming: Vec<&String> = incoming.collect();
    json!({
        "add": incoming.iter().filter(|n| !now.contains(n)).collect::<Vec<_>>(),
        "replace": incoming.iter().filter(|n| now.contains(n)).collect::<Vec<_>>(),
        "remove": if replace { now.iter().filter(|n| !incoming.contains(n)).collect::<Vec<_>>() } else { Vec::new() },
    })
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ExportForm {
    /// Empty: the file is in the clear, tokens and values readable.
    #[serde(default)]
    password: String,
    #[serde(default)]
    page: BTreeMap<String, String>,
    /// One server to hand to its client (0.2.52): that server, its token and
    /// the templates bound to it, sealed, nothing else of this monitor.
    #[serde(default)]
    server: String,
}

/// What a client's monitor gets of one server: the server and the
/// templates bound to it. Not the Values (other clients' secrets among
/// them), not the relays, not this page's preferences.
fn shared_book(book: &Book, name: &str) -> Option<Book> {
    let server = book.servers.iter().find(|s| s.name == name)?.clone();
    Some(Book {
        servers: vec![server],
        templates: book
            .templates
            .iter()
            .filter(|t| t.server.as_deref() == Some(name))
            .cloned()
            .collect(),
        ..Book::default()
    })
}

/// The snapshot to keep and to restore on another PC: the servers, their
/// tokens, the values, the templates and the page's preferences. The one
/// way a token leaves `monitor.json`.
async fn export(State(monitor): State<Arc<Monitor>>, form: Option<Json<ExportForm>>) -> Response {
    let form = form.map(|Json(f)| f).unwrap_or_default();
    if !form.password.is_empty() && form.password.chars().count() < SNAPSHOT_MIN_PASSWORD {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("the password is at least {SNAPSHOT_MIN_PASSWORD} characters"),
        );
    }
    let share = form.server.trim().to_string();
    let (book, page) = if share.is_empty() {
        let book = monitor.book.lock().expect("book").clone();
        (book, page_checked(form.page))
    } else {
        // A file that travels to someone else is always sealed.
        if form.password.is_empty() {
            return refused(
                StatusCode::BAD_REQUEST,
                "a server shared with its client is sealed: give a password",
            );
        }
        let shared = shared_book(&monitor.book.lock().expect("book"), &share);
        match shared {
            Some(book) => (book, BTreeMap::new()),
            None => return refused(StatusCode::NOT_FOUND, format!("no server named {share}")),
        }
    };
    let shared = !share.is_empty();
    let file = tokio::task::spawn_blocking(move || {
        snapshot(&book, page, &form.password).map(|mut file| {
            if shared {
                file["share"] = json!(true);
            }
            file
        })
    })
    .await;
    let file = match file {
        Ok(Ok(file)) => file,
        Ok(Err(e)) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let name = format!(
        "attachment; filename=\"shutup-and-run-{}-{}.json\"",
        if share.is_empty() {
            "monitor".to_string()
        } else {
            let safe: String = share
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || "._-".contains(c) {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            format!("server-{safe}")
        },
        run_id(crate::status::now_unix())
    );
    (
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::CONTENT_DISPOSITION, name),
        ],
        serde_json::to_string_pretty(&file).unwrap_or_default() + "\n",
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportForm {
    file: Value,
    #[serde(default)]
    password: String,
    /// The monitor becomes the snapshot: what is not in it goes. Otherwise
    /// each server, value and template is added or replaces its namesake.
    #[serde(default)]
    replace: bool,
    /// Say what it would do, change nothing.
    #[serde(default)]
    preview: bool,
}

/// A snapshot from this or another PC: all of it or none.
async fn import(State(monitor): State<Arc<Monitor>>, Json(form): Json<ImportForm>) -> Response {
    let ImportForm {
        file,
        password,
        replace,
        preview,
    } = form;
    let opened = tokio::task::spawn_blocking(move || open_snapshot(file, &password)).await;
    let opened = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(NotOpened::NeedsPassword)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "needs_password": true,
                    "error": "this snapshot is sealed with a password",
                })),
            )
                .into_response()
        }
        Ok(Err(NotOpened::Bad(e))) => return refused(StatusCode::BAD_REQUEST, e),
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Opened {
        book: incoming,
        page,
        sealed,
        saved_at,
        version,
    } = opened;
    if let Some(own) = incoming.servers.iter().find(|s| monitor.is_own(&s.url)) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!(
                "{:?} is this monitor's own address: give a server's",
                own.name
            ),
        );
    }
    // What changes under each name a client link may be bound to: an
    // address that moves, and the links that would pause.
    let (moved, paused) = {
        let book = monitor.book.lock().expect("book");
        let mut moved = Vec::new();
        let mut paused = Vec::new();
        for old in &book.servers {
            let next = incoming.servers.iter().find(|s| s.name == old.name);
            if next.is_some_and(|n| n.url != old.url) {
                moved.push(old.name.clone());
            }
            let next = match next {
                Some(n) => Some(n.identity()),
                None if replace => None,
                None => Some(old.identity()),
            };
            for label in monitor.pausing(&old.name, Some(&old.identity()), next.as_deref()) {
                paused.push(format!("{} ({})", label, old.name));
            }
        }
        (moved, paused)
    };
    let newer = version.as_deref().is_some_and(newer_than_this);
    let plan = {
        let book = monitor.book.lock().expect("book");
        json!({
            "servers": changes(
                book.servers.iter().map(|s| &s.name),
                incoming.servers.iter().map(|s| &s.name),
                replace,
            ),
            "values": changes(book.kv.keys(), incoming.kv.keys(), replace),
            "templates": changes(
                book.templates.iter().map(|t| &t.name),
                incoming.templates.iter().map(|t| &t.name),
                replace,
            ),
            "relays": changes(
                book.relays.iter().map(|r| &r.name),
                incoming.relays.iter().map(|r| &r.name),
                replace,
            ),
        })
    };
    let mut answer = json!({
        "ok": true,
        "preview": preview,
        "replace": replace,
        "sealed": sealed,
        "saved_at": saved_at,
        "version": version,
        "newer": newer,
        "moved": moved,
        "links_paused": paused,
        "page": page,
        "changes": plan,
    });
    if preview {
        return Json(answer).into_response();
    }
    let before: Vec<String> = monitor
        .book
        .lock()
        .expect("book")
        .servers
        .iter()
        .map(|s| s.name.clone())
        .collect();
    let names: Vec<String> = incoming.servers.iter().map(|s| s.name.clone()).collect();
    let result = monitor.change(|book| {
        if replace {
            *book = incoming;
            return Ok(());
        }
        for server in incoming.servers {
            match book.servers.iter_mut().find(|s| s.name == server.name) {
                Some(old) => *old = server,
                None => book.servers.push(server),
            }
        }
        book.kv.extend(incoming.kv);
        for template in incoming.templates {
            book.templates.retain(|t| t.name != template.name);
            book.templates.push(template);
        }
        for relay in incoming.relays {
            match book.relays.iter_mut().find(|r| r.name == relay.name) {
                Some(old) => *old = relay,
                None => book.relays.push(relay),
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    for name in names.iter().chain(before.iter().filter(|_| replace)) {
        monitor.forget(name, true);
    }
    monitor.relays_seen.lock().expect("relays").clear();
    answer["preview"] = json!(false);
    Json(answer).into_response()
}

// ---------------------------------------------------------------------------
// Relays of internet sharing: their PCs, and a one-line invitation for a new
// one. The page shows that line once, as it is made; after that only the
// value's name, as for every other value.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelayForm {
    name: String,
    address: String,
    /// Empty when an existing relay keeps its token.
    #[serde(default)]
    token: String,
    #[serde(default)]
    proxy: String,
    #[serde(default)]
    tls: bool,
    #[serde(default)]
    fingerprint: String,
    /// Empty when an existing relay keeps its PCs' token.
    #[serde(default)]
    join_token: String,
}

async fn save_relay(State(monitor): State<Arc<Monitor>>, Json(form): Json<RelayForm>) -> Response {
    let name = form.name.trim().to_string();
    let result = monitor.change(|book| {
        let old = book.relays.iter().position(|r| r.name == name);
        let token = match (form.token.trim(), old) {
            ("", Some(i)) => book.relays[i].token.clone(),
            ("", None) => return Err("the relay's token is missing".to_string()),
            (token, _) => token.to_string(),
        };
        let join_token = match (form.join_token.trim(), old) {
            ("", Some(i)) => book.relays[i].join_token.clone(),
            (join, _) => join.to_string(),
        };
        let relay = RelayServer {
            name: name.clone(),
            address: form.address,
            token,
            proxy: form.proxy,
            tls: form.tls,
            fingerprint: form.fingerprint,
            join_token,
            pcs: old.map(|i| book.relays[i].pcs.clone()).unwrap_or_default(),
            seen: old.map(|i| book.relays[i].seen.clone()).unwrap_or_default(),
            suspended: old
                .map(|i| book.relays[i].suspended.clone())
                .unwrap_or_default(),
        }
        .checked()?;
        match old {
            Some(i) => book.relays[i] = relay,
            None => book.relays.push(relay),
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            monitor.relays_seen.lock().expect("relays").remove(&name);
            monitor.wake.notify_one();
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

async fn remove_relay(State(monitor): State<Arc<Monitor>>, Json(form): Json<Named>) -> Response {
    let result = monitor.change(|book| {
        let before = book.relays.len();
        book.relays.retain(|r| r.name != form.name);
        if book.relays.len() == before {
            return Err(format!("no relay named {:?}", form.name));
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            monitor
                .relays_seen
                .lock()
                .expect("relays")
                .remove(&form.name);
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InviteForm {
    relay: String,
    /// The new PC's id on the relay: `vm-1`, `phone-home`.
    id: String,
    /// PCs of one group share a password, so one login names them all in
    /// order (`vm-1+vm-2`). Empty: the PC is a group of its own.
    #[serde(default)]
    group: String,
}

/// 48 hex digits from the system's random source.
fn new_password() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 24];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "no random source".to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The value that holds a group's password: `INTERNET_HOME`.
fn group_value(group: &str) -> String {
    format!(
        "INTERNET_{}",
        group.to_ascii_uppercase().replace(['-', '.'], "_")
    )
}

/// The install line of each kind of machine, from the invitation.
fn install_lines(join: &str) -> Value {
    let raw = "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts";
    json!({
        "windows": format!("$env:SHUTUP_AND_RUN_JOIN = \"{join}\"; irm {raw}/install.ps1 | iex"),
        "windows_boot": format!(
            "$env:SHUTUP_AND_RUN_JOIN = \"{join}\"; $env:SHUTUP_AND_RUN_AT_BOOT = \"1\"; $env:SHUTUP_AND_RUN_LEND_ON_PRESENTING = \"1\"; irm {raw}/install.ps1 | iex"
        ),
        "android": format!("curl -fsSL {raw}/install-termux.sh | SHUTUP_AND_RUN_JOIN='{join}' bash"),
        "linux": format!("curl -fsSL {raw}/install.sh | sudo SHUTUP_AND_RUN_JOIN='{join}' bash"),
    })
}

/// A new PC for a relay: its password (the group's, when the group has
/// one already) kept as a value, and the one line that installs it. The
/// answer carries the password inside that line; the page shows it once.
async fn invite_pc(State(monitor): State<Arc<Monitor>>, Json(form): Json<InviteForm>) -> Response {
    use crate::internet::valid_word;
    let id = form.id.trim().to_string();
    if !valid_word(&id, 1..=64) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("PC {id:?}: 1 to 64 letters, digits, '-', '_' or '.'"),
        );
    }
    let group = match form.group.trim() {
        "" => id.clone(),
        group => group.to_string(),
    };
    if !valid_word(&group, 1..=40) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("group {group:?}: 1 to 40 letters, digits, '-', '_' or '.'"),
        );
    }
    let value = group_value(&group);
    let result = monitor.change(|book| {
        let index = book
            .relays
            .iter()
            .position(|r| r.name == form.relay)
            .ok_or_else(|| format!("no relay named {:?}", form.relay))?;
        let reused = book
            .kv
            .get(&value)
            .filter(|secret| valid_word(secret, 16..=128))
            .cloned();
        if book.kv.contains_key(&value) && reused.is_none() {
            return Err(format!(
                "the value {value} is not a PC's password (16 to 128 letters, digits, '-', '_' or '.'): rename it, or use another group"
            ));
        }
        let secret = match reused.clone() {
            Some(secret) => secret,
            None => new_password()?,
        };
        book.kv.insert(value.clone(), secret.clone());
        let relay = &mut book.relays[index];
        relay.pcs.insert(id.clone(), value.clone());
        Ok((
            relay.invitation(Some((&id, &secret))),
            reused.is_some(),
            format!(
                "EGRESS_PROXY_URL={}://{id}:{secret}@{}",
                relay.proxy_scheme(),
                relay.proxy
            ),
        ))
    });
    match result {
        Ok((join, reused, container)) => {
            let mut lines = install_lines(&join);
            // A container this monitor does not push (another cloud's
            // orchestrator): the proxy's address with this PC's password,
            // shown with the install line, once.
            lines["container"] = json!(container);
            Json(json!({
                "ok": true,
                "id": id,
                "group": group,
                "value": value,
                "reused": reused,
                "join": join,
                "lines": lines,
            }))
            .into_response()
        }
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewServerForm {
    relay: String,
    /// The server's id on the relay, and its name here: `vm-3`, `win-1`.
    id: String,
    /// The images it may run, comma separated. Empty: the install's
    /// placeholder, set later on the server.
    #[serde(default)]
    allowlist: String,
    /// A Windows server of scripts (0.2.51): the allowlist is addresses, and
    /// the line is PowerShell's.
    #[serde(default)]
    windows: bool,
    /// Windows: its desktop on the web panel too (0.3.12).
    #[serde(default)]
    desktop: bool,
}

/// The line of a server reached through `relay` (0.2.50): its id, a
/// password, and that id's own token (derived from the operator's,
/// `relay::server_token`, 0.3.1: it joins as this id only, so the line may
/// go to a machine that is not the operator's), with the pin of a
/// self-signed relay.
fn reach_line(relay: &RelayServer, id: &str, secret: &str) -> String {
    let scheme = if relay.tls { "sars" } else { "sar" };
    let mut line = format!(
        "{scheme}://{id}:{secret}@{}?token={}",
        relay.address,
        crate::relay::server_token(&relay.token, id)
    );
    if !relay.fingerprint.is_empty() {
        line.push_str(&format!("&pin={}", relay.fingerprint.replace(':', "")));
    }
    line
}

/// A new server reached through a relay: it goes on this monitor's list at
/// once (its URL the relay's route, its token made here), and the answer
/// carries the one line that installs it, with that token and its reach
/// line inside. The page shows it once; nothing else ever shows it.
async fn new_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NewServerForm>,
) -> Response {
    let id = form.id.trim().to_string();
    if !crate::internet::valid_word(&id, 1..=40) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("server {id:?}: 1 to 40 letters, digits, '-', '_' or '.'"),
        );
    }
    let mut images = Vec::new();
    for image in form
        .allowlist
        .split([',', ' ', '\n'])
        .filter(|i| !i.is_empty())
    {
        if form.windows {
            if let Err(e) = crate::native::validate_entry(image) {
                return refused(StatusCode::BAD_REQUEST, format!("{image:?}: {e}"));
            }
        }
        let ok = form.windows
            || image
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._:/@-".contains(c));
        if !ok {
            return refused(
                StatusCode::BAD_REQUEST,
                format!("image {image:?}: lowercase letters, digits and ._:/@- only"),
            );
        }
        images.push(image.to_string());
    }
    let result = monitor.change(|book| {
        let relay = book
            .relays
            .iter()
            .find(|r| r.name == form.relay)
            .cloned()
            .ok_or_else(|| format!("no relay named {:?}", form.relay))?;
        if book.servers.iter().any(|s| s.name == id) {
            return Err(format!("a server named {id:?} is on this monitor already"));
        }
        let secret = new_password()?;
        let token = new_password()?;
        let server = Server {
            name: id.clone(),
            display_name: String::new(),
            url: format!("{}/s/{id}", relay.base()),
            token: token.clone(),
            fingerprint: relay.fingerprint.clone(),
        }
        .checked()?;
        let url = server.url.clone();
        book.servers.push(server);
        Ok((reach_line(&relay, &id, &secret), token, url))
    });
    match result {
        Ok((reach, token, url)) => {
            monitor.wake.notify_one();
            let raw = "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/scripts";
            let allow = match images.is_empty() {
                true => String::new(),
                false => format!(" SHUTUP_AND_RUN_ALLOWLIST='{}'", images.join(",")),
            };
            let linux = format!(
                "curl -fsSL {raw}/install.sh | sudo SHUTUP_AND_RUN_PROFILE=server SHUTUP_AND_RUN_REACH='{reach}' SHUTUP_AND_RUN_API_TOKEN='{token}'{allow} bash"
            );
            let allow = match images.is_empty() {
                true => String::new(),
                false => format!("$env:SHUTUP_AND_RUN_ALLOWLIST = '{}'; ", images.join(",")),
            };
            let desktop = match form.desktop {
                true => "$env:SHUTUP_AND_RUN_DESKTOP = '1'; ",
                false => "",
            };
            let windows = format!(
                "$env:SHUTUP_AND_RUN_PROFILE = 'server'; $env:SHUTUP_AND_RUN_REACH = '{reach}'; $env:SHUTUP_AND_RUN_API_TOKEN = '{token}'; {allow}{desktop}irm {raw}/install.ps1 | iex"
            );
            Json(json!({
                "ok": true,
                "id": id,
                "url": url,
                "lines": match form.windows {
                    // Nothing in it has a quote: words, addresses, hex.
                    true => json!({"windows": windows, "reach": reach}),
                    false => json!({"linux": linux, "reach": reach}),
                },
            }))
            .into_response()
        }
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgetForm {
    relay: String,
    id: String,
}

/// Drop a PC from the relay's invited list. Its value stays: other PCs of
/// its group may use it.
async fn forget_pc(State(monitor): State<Arc<Monitor>>, Json(form): Json<ForgetForm>) -> Response {
    let result = monitor.change(|book| {
        let relay = book
            .relays
            .iter_mut()
            .find(|r| r.name == form.relay)
            .ok_or_else(|| format!("no relay named {:?}", form.relay))?;
        let invited = relay.pcs.remove(&form.id).is_some();
        let seen = relay.seen.remove(&form.id).is_some();
        if invited || seen {
            Ok(())
        } else {
            Err(format!("PC {:?} is not on this monitor's list", form.id))
        }
    });
    match result {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

/// A relay of this monitor, by name.
fn relay_named(monitor: &Monitor, name: &str) -> Result<RelayServer, String> {
    monitor
        .book
        .lock()
        .expect("book")
        .relays
        .iter()
        .find(|r| r.name == name)
        .cloned()
        .ok_or_else(|| format!("no relay named {name:?}"))
}

/// Approve a PC that joined from the public invitation: its password,
/// taken from the relay, is kept as a value `INTERNET_<ID>`, and it is
/// on this monitor's list like an invited one. The page never sees it.
async fn approve_pc(State(monitor): State<Arc<Monitor>>, Json(form): Json<ForgetForm>) -> Response {
    let relay = match relay_named(&monitor, &form.relay) {
        Ok(relay) => relay,
        Err(e) => return refused(StatusCode::NOT_FOUND, e),
    };
    if !crate::internet::valid_word(&form.id, 1..=64) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("PC {:?}: not a PC's id", form.id),
        );
    }
    let answer = match ask_relay(
        &relay,
        reqwest::Method::GET,
        &format!("/pcs/{}/secret", form.id),
    )
    .await
    {
        Ok(answer) => answer,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let Some(secret) = answer["secret"]
        .as_str()
        .filter(|s| crate::internet::valid_word(s, 16..=128))
        .map(str::to_string)
    else {
        return refused(
            StatusCode::BAD_GATEWAY,
            "the relay gave no password".to_string(),
        );
    };
    let value = group_value(&form.id);
    let result = monitor.change(|book| {
        if book.kv.get(&value).is_some_and(|v| v != &secret) {
            return Err(format!(
                "the value {value} holds another password: remove it in Values first, or forget the PC it belongs to"
            ));
        }
        book.kv.insert(value.clone(), secret);
        let relay = book
            .relays
            .iter_mut()
            .find(|r| r.name == form.relay)
            .ok_or_else(|| format!("no relay named {:?}", form.relay))?;
        relay.pcs.insert(form.id.clone(), value.clone());
        Ok(())
    });
    match result {
        Ok(()) => Json(json!({"ok": true, "value": value})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvForm {
    relay: String,
    /// The PCs in the order a new connection tries them.
    ids: Vec<String>,
}

/// The env for containers with the real password, for an orchestrator
/// outside this monitor (Kestra, n8n, a program of the owner's) that keeps
/// it as its own secret. Only on the person's explicit ask on the page,
/// after a confirmation; the page's default is `{{kv.NAME}}`. The one
/// answer of the monitor with a value in it: the password of the PCs
/// named, never a token or another value.
async fn relay_env(State(monitor): State<Arc<Monitor>>, Json(form): Json<EnvForm>) -> Response {
    let relay = match relay_named(&monitor, &form.relay) {
        Ok(relay) => relay,
        Err(e) => return refused(StatusCode::NOT_FOUND, e),
    };
    match real_env(&monitor.book.lock().expect("book"), &relay, &form.ids) {
        Ok(env) => Json(json!({"ok": true, "env": env})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

/// `HTTPS_PROXY`, `HTTP_PROXY`, `PROXY_STATUS_URL` and `EGRESS_PROXY_URL`
/// through the PCs `ids`, in that order, with the password of their group.
fn real_env(
    book: &Book,
    relay: &RelayServer,
    ids: &[String],
) -> Result<BTreeMap<&'static str, String>, String> {
    use crate::internet::valid_word;
    if ids.is_empty() || ids.len() > crate::relay::GROUP_MAX {
        return Err(format!("tick 1 to {} PCs", crate::relay::GROUP_MAX));
    }
    let mut value: Option<String> = None;
    for (i, id) in ids.iter().enumerate() {
        if !valid_word(id, 1..=64) || ids[..i].contains(id) {
            return Err(format!("PC {id:?}: not a PC's id, or named twice"));
        }
        let named = relay
            .pcs
            .get(id)
            .cloned()
            .unwrap_or_else(|| group_value(id));
        match &value {
            Some(first) if first != &named => {
                return Err(format!(
                    "these PCs have different passwords ({first}, {named}): a login of several needs one"
                ))
            }
            _ => value = Some(named),
        }
    }
    let value = value.expect("one PC at least");
    let secret = book
        .kv
        .get(&value)
        .filter(|secret| valid_word(secret, 16..=128))
        .ok_or_else(|| format!("no password in Values as {value}"))?;
    let scheme = if relay.tls { "https" } else { "http" };
    let url = format!("{scheme}://{}:{secret}@{}", ids.join("+"), relay.proxy);
    Ok(BTreeMap::from([
        ("HTTPS_PROXY", url.clone()),
        ("HTTP_PROXY", url.clone()),
        ("PROXY_STATUS_URL", format!("{url}/status")),
        ("EGRESS_PROXY_URL", url),
    ]))
}

/// Suspend a PC: the relay sends no stream through it until it is resumed
/// here. Kept in monitor.json, and sent again after the relay restarts.
async fn suspend_pc(State(monitor): State<Arc<Monitor>>, Json(form): Json<ForgetForm>) -> Response {
    suspension(monitor, form, true).await
}

async fn resume_pc(State(monitor): State<Arc<Monitor>>, Json(form): Json<ForgetForm>) -> Response {
    suspension(monitor, form, false).await
}

async fn suspension(monitor: Arc<Monitor>, form: ForgetForm, suspend: bool) -> Response {
    if !crate::internet::valid_word(&form.id, 1..=64) {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("PC {:?}: not a PC's id", form.id),
        );
    }
    let kept = monitor.change(|book| {
        let relay = book
            .relays
            .iter_mut()
            .find(|r| r.name == form.relay)
            .ok_or_else(|| format!("no relay named {:?}", form.relay))?;
        if suspend {
            relay.suspended.insert(form.id.clone());
        } else {
            relay.suspended.remove(&form.id);
        }
        Ok(relay.clone())
    });
    let relay = match kept {
        Ok(relay) => relay,
        Err(e) => return refused(StatusCode::NOT_FOUND, e),
    };
    let action = if suspend { "suspend" } else { "resume" };
    match ask_relay(
        &relay,
        reqwest::Method::POST,
        &format!("/pcs/{}/{action}", form.id),
    )
    .await
    {
        Ok(_) => {
            monitor.wake.notify_one();
            Json(json!({"ok": true, "applied": true})).into_response()
        }
        // Kept here: a suspension is sent again at the next read.
        Err(e) => Json(json!({"ok": true, "applied": false, "error": e})).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicForm {
    relay: String,
}

/// The public invitation of a relay: the install lines with its address
/// only, no login and no token. A PC that runs one makes its own password
/// and shows on the list as public, for Approve; a relay without
/// `--public` refuses it.
async fn public_invite(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<PublicForm>,
) -> Response {
    match relay_named(&monitor, &form.relay) {
        Ok(relay) => {
            let join = relay.invitation(None);
            Json(json!({"ok": true, "join": join, "lines": install_lines(&join)})).into_response()
        }
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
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
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let answer = send(&client, &server, method, path, json.as_ref(), &seen).await;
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
            Json(json!({
                "ok": (200..300).contains(&status),
                "status": status,
                "answer": body,
                "error": (!(200..300).contains(&status)).then(|| error_text(&serde_json::to_vec(&body).unwrap_or_default())),
                "code": code,
                "hint": code.map(crate::hints::hint),
            }))
            .into_response()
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
            revision,
            operation_id,
        } => (
            Method::PUT,
            "/v1/admin/slots".to_owned(),
            Some(
                json!({ "max_slots": max_slots, "revision": revision, "operation_id": operation_id }),
            ),
        ),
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

/// `POST /v1/drain`: pause new jobs, or take them again. Running ones finish.
/// `POST /api/upgrade` (0.2.68): `POST /v1/upgrade` on the server, its
/// own update to the newest release, after a confirmation. The server
/// refuses while a job runs and says when it cannot update itself.
async fn upgrade_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    relay(
        &monitor,
        &form.name,
        reqwest::Method::POST,
        "/v1/upgrade",
        None,
    )
    .await
}

async fn set_drain(State(monitor): State<Arc<Monitor>>, Json(form): Json<DrainForm>) -> Response {
    relay(
        &monitor,
        &form.name,
        reqwest::Method::POST,
        "/v1/drain",
        Some(json!({"draining": form.draining})),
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
    servers you add on the page and to nothing else. Ctrl+C stops it.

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
    tokio::spawn(monitor.clone().run());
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
pub(crate) mod tests {
    #[test]
    fn partial_readings_preserve_samples_but_do_not_count_stale_tasks() {
        let mut s = Seen::default();
        let answer = |valid: bool| Answer {
            health: json!({"repeats":1,"slots_total":4,"slots_used":6,"slots_free":0}),
            jobs: json!({"jobs":[]}),
            metrics: Metrics::default(),
            ended: Some(valid.then(|| json!({"jobs":[]}))),
            ended_mark: String::new(),
            repeats: valid
                .then(|| json!({"repeats":[{"id":"a","stats":{"consecutive_failures":3}}]})),
            diagnostics: Some(valid.then(|| json!({"supported":true}))),
        };
        s.apply(Ok(answer(true)), 10);
        s.apply(Ok(answer(false)), 25);
        assert!(s.ended_failed && s.repeats_failed && s.diagnostics_failed);
        assert_eq!(
            (s.ended_at, s.repeats_at, s.diagnostics_at),
            (Some(10), Some(10), Some(10))
        );
        assert!(s.ended.is_some() && s.repeats.is_some() && s.diagnostics.is_some());
        let report = automation::summary(&json!({"now":25,"servers":[s]}));
        assert_eq!(report["data_quality"]["repeat_lists_missing"], 1);
        assert_eq!(report["capacity"]["overcommitted_servers"], 1);
        assert_eq!(report["automations"]["failing"], 0);
        s.apply(Ok(answer(true)), 40);
        assert!(!s.ended_failed && !s.repeats_failed && !s.diagnostics_failed);
        assert_eq!(
            automation::summary(&json!({"now":40,"servers":[s]}))["automations"]["failing"],
            1
        );
    }

    #[test]
    fn report_work_counts_what_the_fleet_lists_show() {
        let now = 10_000;
        let ended = |n: usize, at: i64, bad: bool| -> Vec<Value> {
            (0..n)
                .map(|i| json!({"id":format!("e{i}"),"job_key":format!("k{i}"),"image":"alpine","reason":"exited",
                    "exit_code": i64::from(bad && i % 2 == 0),"oom_killed":false,"ended_at":at,"env":{"A":"private-value"}}))
                .collect()
        };
        let busy = json!({"name":"busy","display_name":"Busy one","health":{},"code":null,"stale":false,
            "jobs":{"jobs":[{"id":"j1","image":"alpine","label":"Robot","started_at":now - 600,"command":["private-arg"]},
                {"id":"j2","image":"alpine","started_at":now - 60}]},
            "ended":{"jobs":ended(100, now - 300, true)}});
        let calm_ended = [
            ended(1, now - 100, true),
            ended(3, now - 4000, true),
            vec![json!({"id":"c","reason":"launcher_kill","exit_code":137,"ended_at":now - 10})],
        ]
        .concat();
        let calm = json!({"name":"calm","health":{},"code":null,"stale":false,"jobs":{"jobs":[]},
            "ended":{"jobs":calm_ended}});
        let down = json!({"name":"down","health":null,"code":"MONITOR_UNREACHABLE","jobs":{"jobs":[{"id":"x"}]}});
        let state = json!({"now":now,"servers":[busy,calm,down],"observe":{"findings":[
            {"server":"busy","job":"j2","severity":"warning","code":"OBSERVE_JOB_CPU_SUSTAINED","acknowledged":false},
            {"server":"busy","job":"j1","severity":"notice","code":"OBSERVE_JOB_OVERRUNNING","acknowledged":false}]}});
        let work = automation::work(&state);
        let mut report = automation::summary(&state);
        report["work"] = work.clone();
        crate::contract::check_value_schema("monitor-report.schema.json", &report);
        assert_eq!(
            (work["running"].clone(), work["servers_left_out"].clone()),
            (json!(2), json!(1))
        );
        // The marked first, a notice not marked, then the longest.
        assert_eq!(work["jobs"][0]["id"], "j2");
        assert_eq!(
            work["jobs"][0]["flags"],
            json!(["OBSERVE_JOB_CPU_SUSTAINED"])
        );
        assert_eq!(work["jobs"][1]["flags"], json!([]));
        assert_eq!(work["jobs"][1]["running_secs"], 600);
        // 50 of busy's 100 within the hour failed: a minimum; calm's one in the hour, not the cancel.
        assert_eq!(work["failed_last_hour"], 51);
        assert_eq!(work["failed_partial"], true);
        assert_eq!(work["servers"][0]["failed_partial"], true);
        assert_eq!(work["servers"][1]["failed_last_hour"], 1);
        assert_eq!(work["servers"][1]["failed_partial"], false);
        let text = work.to_string();
        assert!(!text.contains("private-value") && !text.contains("private-arg"));
    }

    use super::*;
    use crate::launcher::Launcher;
    use crate::mock::MockRuntime;
    use crate::runtime::Runtime;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const FP: &str = "ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89";
    pub(crate) const TOKEN: &str = "test-token-value-ok";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shutup-and-run-monitor-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn server(name: &str, url: &str, token: &str) -> Server {
        Server {
            name: name.to_string(),
            display_name: String::new(),
            url: url.to_string(),
            token: token.to_string(),
            fingerprint: FP.to_string(),
        }
    }

    #[test]
    fn an_address_is_the_origin_and_plain_http_only_to_this_pc() {
        assert_eq!(
            origin("https://203.0.113.10:8787").unwrap(),
            "https://203.0.113.10:8787"
        );
        assert_eq!(
            origin(" https://203.0.113.10:8787/ ").unwrap(),
            "https://203.0.113.10:8787"
        );
        assert_eq!(
            origin("https://server.example").unwrap(),
            "https://server.example:443"
        );
        assert_eq!(
            origin("http://127.0.0.1:8787").unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(origin("http://[::1]:9").unwrap(), "http://[::1]:9");
        for bad in [
            "http://203.0.113.10:8787",
            "https://203.0.113.10:8787/v1/jobs",
            "https://203.0.113.10:8787/?token=x",
            "https://user:pass@203.0.113.10:8787",
            "ftp://203.0.113.10",
            "203.0.113.10:8787",
        ] {
            assert!(origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_fingerprint_is_read_in_every_spelling_the_install_and_openssl_print() {
        let want = FP.to_ascii_uppercase();
        assert_eq!(normalize_fingerprint(FP).unwrap(), want);
        assert_eq!(normalize_fingerprint(&FP.replace(':', "")).unwrap(), want);
        assert_eq!(
            normalize_fingerprint(&format!("sha256 Fingerprint={want}")).unwrap(),
            want
        );
        assert!(normalize_fingerprint("AB:CD").is_none());
        assert!(normalize_fingerprint(&FP.replace('a', "z")).is_none());
        assert_eq!(
            crate::cert::fingerprint_der(b"x").len(),
            want.len(),
            "the same shape as a server's"
        );
    }

    #[test]
    fn a_server_is_checked_and_an_error_never_repeats_the_token() {
        let ok = server(" eveo 1 ", "https://203.0.113.10:8787/", TOKEN)
            .checked()
            .unwrap();
        assert_eq!(ok.name, "eveo 1");
        assert_eq!(ok.fingerprint, FP.to_ascii_uppercase());
        let mut no_pin = server("a", "https://203.0.113.10:8787", TOKEN);
        no_pin.fingerprint.clear();
        assert!(no_pin.checked().is_err());
        let tunnel = server("t", "http://127.0.0.1:8787", TOKEN)
            .checked()
            .unwrap();
        assert_eq!(tunnel.fingerprint, "");
        let short = server("a", "https://203.0.113.10:8787", "short-secret");
        let err = short.checked().unwrap_err();
        assert!(!err.contains("short-secret"), "{err}");
        assert!(server("<script>", "https://203.0.113.10:8787", TOKEN)
            .checked()
            .is_err());
        assert!(!format!("{:?}", server("a", "https://x:1", TOKEN)).contains(TOKEN));
    }

    /// What `monitor on` reads after the start, to say the new version runs.
    #[tokio::test]
    async fn monitor_on_reads_the_version_that_answers_on_its_port() {
        let dir = temp_dir("version");
        let monitor = Monitor::open(&dir, None).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(
                listener,
                router(monitor).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        let got = tokio::task::spawn_blocking(move || running_version(port))
            .await
            .unwrap();
        assert_eq!(got.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = free.local_addr().unwrap().port();
        drop(free);
        let got = tokio::task::spawn_blocking(move || running_version(nobody))
            .await
            .unwrap();
        assert_eq!(got, None);
        // Only a monitor's command line, never the worker's or this command.
        let pattern = PROCESS;
        assert!(pattern.starts_with(r"\smonitor"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_server_shared_with_its_client_carries_that_server_alone_sealed() {
        let dir = temp_dir("share");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let secret = "fictitious-value-0123456789";
        let other_token = "other-client-token-0123456789";
        monitor
            .change(|book| {
                book.servers
                    .push(server("client-a", "http://127.0.0.1:9", TOKEN).checked()?);
                book.servers
                    .push(server("client-b", "http://127.0.0.2:9", other_token).checked()?);
                book.kv.insert("INTERNET_B".into(), secret.into());
                for (name, on) in [("a-nightly", "client-a"), ("b-nightly", "client-b")] {
                    book.templates.push(Template {
                        required_env: BTreeMap::new(),
                        name: name.into(),
                        request: json!({"image": "alpine"}),
                        count: 1,
                        server: Some(on.into()),
                    });
                }
                Ok(())
            })
            .unwrap();
        let ask = |body: Value| local("POST", "/api/export", Some(body));
        // Always sealed, and only a server this monitor has.
        assert_eq!(
            answer(&app, ask(json!({"server": "client-a"}))).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            answer(
                &app,
                ask(json!({"server": "nobody", "password": "a long password"}))
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        let password = "the client's password";
        let (status, file) = answer(
            &app,
            ask(
                json!({"server": "client-a", "password": password, "page": {"monitor.lang": "pt"}}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{file}");
        assert_eq!(file["share"], json!(true));
        for clear in [TOKEN, other_token, secret, "client-a", "a-nightly"] {
            assert!(
                !file.to_string().contains(clear),
                "{clear} is sealed: {file}"
            );
        }

        // The client's monitor, with a server of its own: merged, it keeps it.
        let client = Monitor::open(&temp_dir("share-client"), None).unwrap();
        client
            .change(|book| {
                book.servers
                    .push(server("mine", "http://127.0.0.1:8", TOKEN).checked()?);
                Ok(())
            })
            .unwrap();
        let (status, plan) = answer(
            &router(client.clone()),
            local(
                "POST",
                "/api/import",
                Some(json!({"file": file, "password": password})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        assert_eq!(
            (
                plan["changes"]["servers"].clone(),
                plan["changes"]["values"]["add"].clone(),
                plan["changes"]["templates"]["add"].clone(),
                plan["page"].clone(),
            ),
            (
                json!({"add": ["client-a"], "replace": [], "remove": []}),
                json!([]),
                json!(["a-nightly"]),
                json!({}),
            )
        );
        let book = client.book.lock().unwrap().clone();
        let names: Vec<&str> = book.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["mine", "client-a"]);
        assert_eq!(book.servers[1].token, TOKEN);
        assert!(book.kv.is_empty() && book.relays.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_snapshot_sealed_with_a_password_restores_the_whole_monitor_elsewhere() {
        let dir = temp_dir("snapshot");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let secret = "fictitious-value-0123456789";
        monitor
            .change(|book| {
                book.servers
                    .push(server("s1", "http://127.0.0.1:9", TOKEN).checked()?);
                book.kv.insert("API_TOKEN".into(), secret.into());
                book.templates.push(Template {
                    required_env: BTreeMap::new(),
                    name: "nightly".into(),
                    request: json!({"image": "alpine", "job_key": "n-{i}"}),
                    count: 2,
                    server: Some("s1".into()),
                });
                Ok(())
            })
            .unwrap();

        let password = "correct horse battery";
        let short = json!({"password": "short"});
        assert_eq!(
            answer(&app, local("POST", "/api/export", Some(short)))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        let ask = json!({"password": password, "page": {"monitor.lang": "pt", "evil": "x"}});
        let (status, file) = answer(&app, local("POST", "/api/export", Some(ask))).await;
        assert_eq!(status, StatusCode::OK);
        let text = file.to_string();
        for clear in [TOKEN, secret, "API_TOKEN", "nightly", "127.0.0.1"] {
            assert!(!text.contains(clear), "{clear} is sealed: {text}");
        }
        assert_eq!(file["snapshot"], SNAPSHOT);

        // A new PC with a server of its own.
        let other_dir = temp_dir("snapshot-restore");
        let other = Monitor::open(&other_dir, None).unwrap();
        let other_app = router(other.clone());
        other
            .change(|book| {
                book.servers
                    .push(server("old", "http://127.0.0.1:8", TOKEN).checked()?);
                Ok(())
            })
            .unwrap();
        let restore = |password: &str, replace: bool, preview: bool| {
            local(
                "POST",
                "/api/import",
                Some(
                    json!({"file": file, "password": password, "replace": replace, "preview": preview}),
                ),
            )
        };
        let (status, body) = answer(&other_app, restore("", true, true)).await;
        assert_eq!(
            (status, body["needs_password"].clone()),
            (StatusCode::BAD_REQUEST, json!(true))
        );
        let (status, body) = answer(&other_app, restore("wrong password", true, true)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("wrong password\""), "{body}");
        let (status, plan) = answer(&other_app, restore(password, true, true)).await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        assert_eq!(
            (
                plan["changes"]["servers"].clone(),
                plan["changes"]["values"]["add"].clone(),
                plan["page"].clone(),
                plan["sealed"].clone(),
            ),
            (
                json!({"add": ["s1"], "replace": [], "remove": ["old"]}),
                json!(["API_TOKEN"]),
                json!({"monitor.lang": "pt"}),
                json!(true),
            )
        );
        assert!(!plan.to_string().contains(secret), "never a value: {plan}");
        assert!(other.server("s1").is_none(), "a preview changes nothing");

        let (status, _) = answer(&other_app, restore(password, true, false)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            *other.book.lock().unwrap(),
            *monitor.book.lock().unwrap(),
            "a mirror"
        );
        assert_eq!(
            read_book(&other_dir).unwrap(),
            *monitor.book.lock().unwrap()
        );

        // In the clear, merged: what is there stays.
        let (_, plain) = answer(&app, local("POST", "/api/export", None)).await;
        assert_eq!(plain["servers"][0]["token"], TOKEN);
        let third = Monitor::open(&temp_dir("snapshot-merge"), None).unwrap();
        third
            .change(|book| {
                book.servers
                    .push(server("old", "http://127.0.0.1:8", TOKEN).checked()?);
                Ok(())
            })
            .unwrap();
        let merge = json!({"file": plain});
        let (status, _) = answer(
            &router(third.clone()),
            local("POST", "/api/import", Some(merge)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(third.server("old").is_some() && third.server("s1").is_some());
        // An export of 0.2.39: the list alone, no mark.
        let older = json!({"file": {"servers": [{"name": "s9", "url": "http://127.0.0.1:7", "token": TOKEN}]}});
        let (status, _) = answer(
            &router(third.clone()),
            local("POST", "/api/import", Some(older)),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(third.server("s9").is_some());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other_dir);
    }

    #[tokio::test]
    async fn a_pc_of_the_public_invitation_is_approved_suspended_and_suspended_again_after_a_restart(
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let relay_token = "relay-token-for-a-test";
        let secret = "a-public-pc-made-this-0123";
        let agents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = agents.local_addr().unwrap().to_string();
        tokio::spawn(crate::relay::accept_agents(
            crate::relay::Relay::serving(1, Some(relay_token.to_string()), Vec::new(), true),
            agents,
        ));
        let dir = temp_dir("public");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "prod", "address": address, "token": relay_token});
        assert_eq!(
            answer(&app, local("POST", "/api/relays", Some(add)))
                .await
                .0,
            StatusCode::OK
        );

        // The public line: the relay's address only, no token.
        let (status, public) = answer(
            &app,
            local("POST", "/api/relays/public", Some(json!({"relay": "prod"}))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(public["join"], format!("sar://{address}"));
        assert!(!public.to_string().contains(relay_token), "{public}");
        let found = crate::internet::parse_join(public["join"].as_str().unwrap()).unwrap();
        assert_eq!((found.login, found.token), (None, None));

        // A PC joins with it: no token, its own password.
        let mut pc = tokio::net::TcpStream::connect(&address).await.unwrap();
        pc.write_all(format!("SAR2 pub-1 {secret} v=0.2.44\n").as_bytes())
            .await
            .unwrap();
        let mut ok = String::new();
        tokio::io::BufReader::new(&mut pc)
            .read_line(&mut ok)
            .await
            .unwrap();
        assert!(ok.starts_with("OK"), "{ok}");
        monitor.poll_all().await;
        let state = monitor.state(crate::hints::Lang::En);
        assert_eq!(state["relays"][0]["pcs"][0]["public"], true, "{state}");

        // Approve: its password goes to Values; the page never has it.
        let form = json!({"relay": "prod", "id": "pub-1"});
        let (status, approved) = answer(
            &app,
            local("POST", "/api/relays/approve", Some(form.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["value"], "INTERNET_PUB_1");
        assert!(!approved.to_string().contains(secret));
        {
            let book = monitor.book.lock().unwrap();
            assert_eq!(
                book.kv.get("INTERNET_PUB_1").map(String::as_str),
                Some(secret)
            );
            assert_eq!(
                book.relays[0].pcs.get("pub-1").map(String::as_str),
                Some("INTERNET_PUB_1")
            );
        }
        monitor.poll_all().await;
        assert!(!monitor
            .state(crate::hints::Lang::En)
            .to_string()
            .contains(secret));

        // Suspend: kept here and on the relay.
        let (status, done) = answer(
            &app,
            local("POST", "/api/relays/suspend", Some(form.clone())),
        )
        .await;
        assert_eq!(
            (status, done["applied"].clone()),
            (StatusCode::OK, json!(true)),
            "{done}"
        );
        monitor.poll_all().await;
        assert_eq!(
            monitor.state(crate::hints::Lang::En)["relays"][0]["pcs"][0]["suspended"],
            true
        );
        // The relay forgets it (as after a restart): the next read sends it again.
        let relay = monitor.book.lock().unwrap().relays[0].clone();
        ask_relay(&relay, reqwest::Method::POST, "/pcs/pub-1/resume")
            .await
            .unwrap();
        monitor.poll_all().await;
        let pcs = ask_relay(&relay, reqwest::Method::GET, "/pcs")
            .await
            .unwrap();
        assert_eq!(pcs["pcs"][0]["suspended"], true, "{pcs}");
        // Released here: released there, and not sent again.
        let (status, _) = answer(&app, local("POST", "/api/relays/resume", Some(form))).await;
        assert_eq!(status, StatusCode::OK);
        monitor.poll_all().await;
        assert_eq!(
            monitor.state(crate::hints::Lang::En)["relays"][0]["pcs"][0]["suspended"],
            false
        );
        assert!(monitor.book.lock().unwrap().relays[0].suspended.is_empty());
        drop(pc);
    }

    #[tokio::test]
    async fn a_relay_of_tls_is_read_over_https_and_invites_with_sars_and_the_pcs_token() {
        let dir = temp_dir("relay-tls");
        let Some((cert, key)) = crate::tls::tests::make_cert(&dir, "relay", "relay.test", 30)
        else {
            return;
        };
        let server = crate::tls::Server::open(&cert, &key).unwrap();
        let pin = server.fingerprint();
        let (join, admin) = ("pcs-token-for-a-test", "operator-token-for-a-test");
        let agents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = agents.local_addr().unwrap().to_string();
        tokio::spawn(crate::relay::accept_agents(
            crate::relay::Relay::secured(
                crate::relay::Relay::serving(1, Some(join.to_string()), Vec::new(), true),
                Some(admin.to_string()),
                Some(server),
            ),
            agents,
        ));
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = |form: Value| local("POST", "/api/relays", Some(form));
        for (form, why) in [
            (
                json!({"name": "tls", "address": address, "token": admin, "tls": true}),
                "two tokens",
            ),
            (
                json!({"name": "tls", "address": address, "token": admin, "tls": true, "join_token": admin}),
                "must differ",
            ),
            (
                json!({"name": "tls", "address": address, "token": admin, "fingerprint": pin}),
                "relay of TLS",
            ),
        ] {
            let (status, body) = answer(&app, add(form)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(body.to_string().contains(why), "{body}");
            assert!(!body.to_string().contains(admin), "{body}");
        }
        let (status, body) = answer(
            &app,
            add(
                json!({"name": "tls", "address": address, "token": admin, "tls": true,
                       "join_token": join, "fingerprint": pin.replace(':', "")}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // The private invitation: sars://, the PCs' token, the pin.
        let (status, invited) = answer(
            &app,
            local(
                "POST",
                "/api/relays/invite",
                Some(json!({"relay": "tls", "id": "vm-1"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{invited}");
        let line = invited["join"].as_str().unwrap();
        assert!(line.starts_with("sars://vm-1:"), "{line}");
        assert!(!line.contains(admin), "{line}");
        let found = crate::internet::parse_join(line).unwrap();
        assert!(found.tls);
        assert_eq!(found.pin.as_deref(), Some(pin.as_str()));
        assert_eq!(found.token.as_deref(), Some(join));
        let secret = found.login.unwrap().1;
        assert_eq!(
            invited["lines"]["container"],
            format!("EGRESS_PROXY_URL=https://vm-1:{secret}@127.0.0.1:8080")
        );
        let (_, public) = answer(
            &app,
            local("POST", "/api/relays/public", Some(json!({"relay": "tls"}))),
        )
        .await;
        let public = public["join"].as_str().unwrap();
        assert_eq!(
            public,
            format!("sars://{address}?pin={}", pin.replace(':', ""))
        );

        // A server through this relay (0.2.50): on the list at once, its
        // line with the servers' token (never the operator's or the PCs'),
        // and reached at the relay's route over the pinned certificate.
        let (status, made) = answer(
            &app,
            local(
                "POST",
                "/api/relays/server",
                Some(json!({"relay": "tls", "id": "vm-3", "allowlist": "ghcr.io/example/worker"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        let linux = made["lines"]["linux"].as_str().unwrap();
        assert!(!linux.contains(admin) && !linux.contains(join), "{linux}");
        assert!(
            linux.contains("SHUTUP_AND_RUN_ALLOWLIST='ghcr.io/example/worker'"),
            "{linux}"
        );
        let reach = crate::reach::parse(made["lines"]["reach"].as_str().unwrap()).unwrap();
        assert!(linux.contains(made["lines"]["reach"].as_str().unwrap()));
        assert_eq!(reach.url(), format!("https://{address}/s/vm-3"));
        // The token of this server only (0.3.1), never the one any id takes.
        assert!(
            linux.contains(&crate::relay::server_token(admin, "vm-3")),
            "{linux}"
        );
        assert!(
            !linux.contains(&crate::relay::servers_token(admin)),
            "{linux}"
        );
        let added = monitor.book.lock().unwrap().servers[0].clone();
        assert_eq!(added.url, format!("https://{address}/s/vm-3"));
        assert_eq!(added.fingerprint, pin);
        assert!(linux.contains(&format!("SHUTUP_AND_RUN_API_TOKEN='{}'", added.token)));
        let (status, again) = answer(
            &app,
            local(
                "POST",
                "/api/relays/server",
                Some(json!({"relay": "tls", "id": "vm-3"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
        // A Windows one (0.3.12): PowerShell's line, addresses of scripts in
        // its allowlist and nothing that could leave a quote.
        let windows = |id: &str, allowlist: &str, desktop: bool| {
            local(
                "POST",
                "/api/relays/server",
                Some(json!({"relay": "tls", "id": id, "allowlist": allowlist,
                            "windows": true, "desktop": desktop})),
            )
        };
        for bad in [
            "ghcr.io/example/worker",
            "https://scripts.example.com/rpa/';calc;'",
        ] {
            let (status, refused) = answer(&app, windows("win-1", bad, true)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        }
        let (status, made) = answer(
            &app,
            windows("win-1", "https://scripts.example.com/rpa/", true),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        assert!(made["lines"]["linux"].is_null(), "{made}");
        let line = made["lines"]["windows"].as_str().unwrap();
        let reach_of = made["lines"]["reach"].as_str().unwrap();
        for part in [
            "$env:SHUTUP_AND_RUN_PROFILE = 'server'; ",
            "$env:SHUTUP_AND_RUN_ALLOWLIST = 'https://scripts.example.com/rpa/'; ",
            "$env:SHUTUP_AND_RUN_DESKTOP = '1'; ",
            &format!("$env:SHUTUP_AND_RUN_REACH = '{reach_of}'; "),
        ] {
            assert!(line.contains(part), "{part}: {line}");
        }
        assert!(line.ends_with("/install.ps1 | iex"), "{line}");
        assert!(!line.contains(admin) && !line.contains(join), "{line}");
        let (_, plain) = answer(&app, windows("win-2", "", false)).await;
        let line = plain["lines"]["windows"].as_str().unwrap();
        assert!(
            !line.contains("DESKTOP") && !line.contains("ALLOWLIST"),
            "{line}"
        );
        monitor.book.lock().unwrap().servers.truncate(1);
        let api = axum::Router::new().route("/health", axum::routing::get(|| async { "up" }));
        crate::reach::spawn(reach, api);
        let seen = Arc::new(Mutex::new(None));
        let through = client(&added.url, &added.fingerprint, seen).unwrap();
        let mut said = String::new();
        for _ in 0..100 {
            if let Ok(answer) = through.get(format!("{}/health", added.url)).send().await {
                said = answer.text().await.unwrap_or_default();
                if said == "up" {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(said, "up");
        let first = monitor.book.lock().unwrap().relays[0].clone();
        let relay_list = ask_relay(&first, reqwest::Method::GET, "/pcs")
            .await
            .unwrap();
        assert_eq!(relay_list["servers"][0]["id"], "vm-3", "{relay_list}");

        // Read over https with the operator's token: the list and the
        // certificate; the page never carries either token.
        let relay = monitor.book.lock().unwrap().relays[0].clone();
        let (pcs, _, certificate) = read_relay(&relay).await.unwrap();
        assert!(pcs.as_array().unwrap().is_empty());
        assert!(
            certificate["days_left"].as_i64().unwrap() >= 28,
            "{certificate}"
        );
        let mut wrong = relay.clone();
        wrong.fingerprint = format!("{}CD", "AB:".repeat(31));
        let (code, detail) = read_relay(&wrong).await.unwrap_err();
        assert_eq!(code, RELAY_UNREACHABLE, "{detail}");
        let mut no_pin = relay.clone();
        no_pin.fingerprint.clear();
        assert!(
            read_relay(&no_pin).await.is_err(),
            "a self-signed one is not trusted"
        );
        let mut plain = relay.clone();
        plain.tls = false;
        plain.fingerprint.clear();
        assert!(read_relay(&plain).await.is_err(), "no answer in the clear");
        monitor.poll_all().await;
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        let text = state.to_string();
        assert!(!text.contains(admin) && !text.contains(join), "{text}");
        assert_eq!(state["relays"][0]["tls"], true);
        assert!(
            state["relays"][0]["certificate"]["days_left"].is_number(),
            "{state}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_relay_lists_its_pcs_and_a_new_pc_gets_one_line_and_its_groups_password() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let relay_token = "relay-token-for-a-test";
        let agents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = agents.local_addr().unwrap().to_string();
        tokio::spawn(crate::relay::accept_agents(
            crate::relay::Relay::new(1, Some(relay_token.to_string())),
            agents,
        ));
        let dir = temp_dir("relays");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let (status, body) = answer(
            &app,
            local(
                "POST",
                "/api/relays",
                Some(json!({"name": "home", "address": address, "token": "short"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("short"), "{body}");
        let (status, _) = answer(
            &app,
            local(
                "POST",
                "/api/relays",
                Some(json!({"name": "home", "address": address, "token": relay_token})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // Two PCs of one group: one password, kept as one value.
        let invite = |id: &str| {
            local(
                "POST",
                "/api/relays/invite",
                Some(json!({"relay": "home", "id": id, "group": "casa"})),
            )
        };
        let (status, first) = answer(&app, invite("vm-1")).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        assert_eq!(first["value"], "INTERNET_CASA");
        assert_eq!(first["reused"], false);
        let join = first["join"].as_str().unwrap();
        let found = crate::internet::parse_join(join).unwrap();
        assert_eq!(found.relay, address);
        assert_eq!(found.token.as_deref(), Some(relay_token));
        let (id, secret) = found.login.unwrap();
        assert_eq!(id, "vm-1");
        // A Windows VM starts at boot and does not wait for a presentation:
        // no one sits at it. A person's PC does.
        let boot = first["lines"]["windows_boot"].as_str().unwrap();
        assert!(
            boot.contains("SHUTUP_AND_RUN_AT_BOOT")
                && boot.contains("SHUTUP_AND_RUN_LEND_ON_PRESENTING")
        );
        assert!(!first["lines"]["windows"]
            .as_str()
            .unwrap()
            .contains("LEND_ON_PRESENTING"));
        // And, for a container this monitor does not push, the proxy's
        // address with that password.
        assert_eq!(
            first["lines"]["container"],
            format!("EGRESS_PROXY_URL=http://vm-1:{secret}@{RELAY_PROXY_DEFAULT}")
        );
        let (_, second) = answer(&app, invite("vm-2")).await;
        assert_eq!(second["reused"], true);
        assert!(second["join"].as_str().unwrap().contains(&secret));
        assert_eq!(
            monitor.book.lock().unwrap().kv.get("INTERNET_CASA"),
            Some(&secret)
        );

        // The env with the real password, on the person's explicit ask: for
        // an orchestrator of the owner's. Only the group's password is in it.
        let env = |ids: Value| {
            local(
                "POST",
                "/api/relays/env",
                Some(json!({"relay": "home", "ids": ids})),
            )
        };
        let (status, real) = answer(&app, env(json!(["vm-2", "vm-1"]))).await;
        assert_eq!(status, StatusCode::OK, "{real}");
        let url = format!("http://vm-2+vm-1:{secret}@{RELAY_PROXY_DEFAULT}");
        assert_eq!(real["env"]["HTTPS_PROXY"], url);
        assert_eq!(real["env"]["HTTP_PROXY"], url);
        assert_eq!(real["env"]["EGRESS_PROXY_URL"], url);
        assert_eq!(real["env"]["PROXY_STATUS_URL"], format!("{url}/status"));
        assert!(!real.to_string().contains(relay_token), "{real}");
        // A PC with no password here, a group of two passwords, nothing
        // ticked, a relay this monitor does not list: refused, by name.
        for ids in [
            json!(["vm-9"]),
            json!(["vm-1", "vm-9"]),
            json!([]),
            json!(["vm-1", "vm-1"]),
        ] {
            let (status, body) = answer(&app, env(ids.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{ids}: {body}");
            assert!(!body.to_string().contains(&secret), "{body}");
        }
        let (status, _) = answer(
            &app,
            local(
                "POST",
                "/api/relays/env",
                Some(json!({"relay": "elsewhere", "ids": ["vm-1"]})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // vm-1 connects; the relay's list says so, and the page never
        // carries the token or the password.
        let mut pc = tokio::net::TcpStream::connect(&address).await.unwrap();
        pc.write_all(
            format!("{} vm-1 {secret} {relay_token}\n", crate::internet::HELLO).as_bytes(),
        )
        .await
        .unwrap();
        let mut greeting = String::new();
        tokio::io::BufReader::new(&mut pc)
            .read_line(&mut greeting)
            .await
            .unwrap();
        assert!(greeting.starts_with("OK"), "{greeting}");
        monitor.poll_all().await;
        let state = monitor.state(crate::hints::Lang::En);
        let relay = &state["relays"][0];
        assert_eq!(relay["code"], Value::Null, "{relay}");
        assert_eq!(relay["pcs"][0]["id"], "vm-1");
        assert_eq!(relay["pcs"][0]["connected"], true);
        assert_eq!(relay["invited"]["vm-2"], "INTERNET_CASA");
        assert_eq!(relay["proxy"], RELAY_PROXY_DEFAULT);
        let text = state.to_string();
        assert!(!text.contains(relay_token) && !text.contains(&secret));
        // Kept in monitor.json: after a restart of the relay, which forgets
        // its PCs, vm-1 is still on the page, as down.
        let first_seen = read_book(&dir).unwrap().relays[0].seen["vm-1"];
        assert!(crate::status::now_unix() - first_seen <= 2);
        assert_eq!(state["relays"][0]["seen"]["vm-1"], first_seen);

        // It drops: when it was last seen connected is written once.
        drop(pc);
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor.poll_all().await;
        let state = monitor.state(crate::hints::Lang::En);
        assert_eq!(state["relays"][0]["pcs"][0]["connected"], false);
        assert_eq!(read_book(&dir).unwrap().relays[0].seen["vm-1"], first_seen);

        // A wrong token is said, by name.
        let (status, _) = answer(
            &app,
            local(
                "POST",
                "/api/relays",
                Some(json!({"name": "home", "address": address, "token": "not-the-relay-token"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        monitor.poll_all().await;
        let state = monitor.state(crate::hints::Lang::En);
        assert_eq!(state["relays"][0]["code"], RELAY_REFUSED);
        assert_eq!(
            monitor.book.lock().unwrap().relays[0].pcs.len(),
            2,
            "edit keeps the PCs"
        );
        assert!(monitor.book.lock().unwrap().relays[0]
            .seen
            .contains_key("vm-1"));

        // A PC seen and never invited here can be forgotten too.
        monitor
            .change(|book| {
                book.relays[0].seen.insert("by-hand".into(), first_seen);
                Ok(())
            })
            .unwrap();
        let (status, _) = answer(
            &app,
            local(
                "POST",
                "/api/relays/forget",
                Some(json!({"relay": "home", "id": "by-hand"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!read_book(&dir).unwrap().relays[0]
            .seen
            .contains_key("by-hand"));

        let (status, _) = answer(
            &app,
            local(
                "POST",
                "/api/relays/forget",
                Some(json!({"relay": "home", "id": "vm-2"})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = answer(
            &app,
            local("POST", "/api/relays/remove", Some(json!({"name": "home"}))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(read_book(&dir).unwrap().relays.is_empty());
        assert!(read_book(&dir).unwrap().kv.contains_key("INTERNET_CASA"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_list_is_written_mode_600_and_a_damaged_one_is_not_read_as_empty() {
        let dir = temp_dir("book");
        assert_eq!(read_book(&dir).unwrap(), Book::default());
        let book = Book {
            servers: vec![server("a", "https://203.0.113.10:8787", TOKEN)
                .checked()
                .unwrap()],
            ..Book::default()
        };
        write_book(&dir, &book).unwrap();
        assert_eq!(read_book(&dir).unwrap(), book);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::write(dir.join(FILE), "{\"servers\": [{\"name\": \"a\"}]}").unwrap();
        assert!(read_book(&dir).is_err());
        std::fs::write(dir.join(FILE), "{\"servers\": [], \"extra\": 1}").unwrap();
        assert!(read_book(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_metrics_the_page_shows_are_read_from_the_text() {
        let m = parse_metrics(
            "# HELP x\n\
             shutup_and_run_refusals_total{reason=\"no_slots\"} 34\n\
             shutup_and_run_refusals_total{reason=\"image_not_present\"} 1\n\
             shutup_and_run_jobs_ended{reason=\"exited\"} 12\n\
             shutup_and_run_image_prepared_timestamp_seconds{image=\"alpine:latest\"} 1700000000\n\
             shutup_and_run_image_prepare_failures_total 2\n\
             shutup_and_run_pull_seconds_sum 3.5\n\
             shutup_and_run_pull_seconds_count 2\n\
             shutup_and_run_slots_total 6\n",
        );
        assert_eq!(m.refusals["no_slots"], 34.0);
        assert_eq!(m.refusals.len(), 2);
        assert_eq!(m.ended["exited"], 12.0);
        assert_eq!(m.images["alpine:latest"], 1_700_000_000.0);
        assert_eq!(m.prepare_failures, 2.0);
        assert_eq!((m.pulls, m.pull_secs), (2.0, 3.5));
    }

    /// A worker's real router on a loopback port, over plain http: the one
    /// way the monitor speaks http, and enough to test what it reads.
    async fn worker(auth_failures: u32) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
        worker_with(auth_failures, "").await
    }

    pub(crate) async fn worker_with(
        auth_failures: u32,
        extra: &str,
    ) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
        worker_as(auth_failures, "none", extra).await
    }

    async fn worker_as(
        auth_failures: u32,
        profile: &str,
        extra: &str,
    ) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = temp_dir(&format!("worker-{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = crate::config::Settings::from_toml_and_env(
            &format!(
                r#"
                token = "{TOKEN}"
                max_slots = 3
                allowlist = ["alpine"]
                history_path = '{}'
                resource_profile = "{profile}"
                auth_failures = {auth_failures}
                {extra}
                "#,
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::new(),
        )
        .unwrap();
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let launcher = Launcher::new(settings, runtime).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::api::router(launcher.clone());
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        (url, launcher, mock)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn environment_check_uses_real_python_and_the_normal_kv_path_without_disclosing_values() {
        let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
        let dir = temp_dir("env-check");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        answer(
            &app,
            local(
                "POST",
                "/api/servers",
                Some(json!({"name":"s1","url":url,"token":TOKEN})),
            ),
        )
        .await;
        let secret = " \"ação\\$=\r\n{i}{run} ";
        answer(
            &app,
            local(
                "POST",
                "/api/kv",
                Some(json!({"name":"KEY","value":secret})),
            ),
        )
        .await;
        let request = json!({"image":"alpine", "env":{"API_KEY":"{{kv.KEY}}", "EMPTY":"", "EQUALS":"a=b=c", "COPY":"{i}"}, "repeat":{"after_secs":60}, "callback_url":"https://callback.example.com/secret"});
        let (status, start) = answer(
            &app,
            local(
                "POST",
                "/api/env/check",
                Some(json!({"name":"s1","request":request})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{start}");
        let id = start["id"].as_str().unwrap();
        launcher.settled().await;
        let spec = mock.specs().await.pop().unwrap();
        assert!(
            spec.env.iter().any(|v| v == &format!("API_KEY={secret}")),
            "stored values are not numbered or trimmed"
        );
        assert!(spec.env.iter().any(|v| v == "COPY=1"));
        let command = spec.command.as_ref().unwrap();
        let mut child = std::process::Command::new(&command[0]);
        child.args(&command[1..]);
        for pair in &spec.env {
            let (name, value) = pair.split_once('=').unwrap();
            child.env(name, value);
        }
        let output = child.output().unwrap();
        assert!(output.status.success());
        let logs = String::from_utf8(output.stdout).unwrap();
        assert!(!logs.contains(secret));
        mock.set_output(id, &logs).await;
        mock.stop(id, 0).await;
        launcher.reap_once().await.unwrap();
        let (_, result) = answer(
            &app,
            local(
                "POST",
                "/api/env/result",
                Some(json!({"name":"s1","id":id})),
            ),
        )
        .await;
        assert_eq!(result["state"], "complete", "{result}");
        assert!(result["variables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["state"] == "equal"));
        assert!(!result.to_string().contains(secret));
        assert_eq!(launcher.store().repeat_count().unwrap(), 0);
        assert!(launcher
            .store()
            .get(id)
            .unwrap()
            .unwrap()
            .callback_url
            .is_none());
        assert!(
            !dir.join(SENT_FILE).exists(),
            "diagnostic values are not saved as a pushed request"
        );
        let result = answer(
            &app,
            local(
                "POST",
                "/api/env/result",
                Some(json!({"name":"other","id":id})),
            ),
        )
        .await;
        assert_eq!(result.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn required_env_is_checked_on_resolved_values_before_any_job_is_sent() {
        let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
        let monitor = Monitor::open(&temp_dir("required-env"), None).unwrap();
        let app = router(monitor.clone());
        answer(
            &app,
            local(
                "POST",
                "/api/servers",
                Some(json!({"name":"s1","url":url,"token":TOKEN})),
            ),
        )
        .await;
        let mut push =
            json!({"name":"s1","required_env":{"KEY":false},"request":{"image":"alpine","env":{}}});
        for value in [
            Value::Null,
            json!(""),
            json!("{{kv.MISSING}}"),
            json!("{{ $json.missing }}"),
        ] {
            push["request"]["env"]["KEY"] = value;
            let (status, _) = answer(&app, local("POST", "/api/push", Some(push.clone()))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        assert_eq!(mock.start_count().await, 0);
        push["required_env"]["KEY"] = json!(true);
        push["request"]["env"]["KEY"] = json!("");
        let (_, out) = answer(&app, local("POST", "/api/push", Some(push))).await;
        assert_eq!(out["accepted"], 1, "{out}");
        launcher.settled().await;
        assert!(mock.specs().await[0].env.iter().any(|v| v == "KEY="));
        let old: Template =
            serde_json::from_value(json!({"name":"old","request":{"image":"alpine"}})).unwrap();
        assert!(old.required_env.is_empty());
    }

    #[tokio::test]
    async fn proxy_errors_are_structured_and_cancellation_readback_is_independent() {
        use axum::routing::{delete, get};
        let ids = Arc::new(Mutex::new(Vec::new()));
        let saved = ids.clone();
        let malformed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mode = malformed.clone();
        let upstream = Router::new()
            .route(
                "/v1/repeats/{id}",
                delete(move |headers: HeaderMap| {
                    let saved = saved.clone();
                    async move {
                        saved
                            .lock()
                            .unwrap()
                            .push(headers["x-request-id"].to_str().unwrap().to_string());
                        (
                            StatusCode::BAD_GATEWAY,
                            [("cf-ray", "test-ray"), ("retry-after", "10")],
                            "<html>Cloudflare failure</html>",
                        )
                    }
                })
                .get(move || {
                    let mode = mode.clone();
                    async move {
                        if mode.load(std::sync::atomic::Ordering::Relaxed) {
                            (
                                StatusCode::NOT_FOUND,
                                "<html>proxy has no such route</html>",
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::NOT_FOUND,
                                Json(json!({"error":"no such repeat"})),
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route("/v1/jobs", get(|| async { Json(json!({"jobs":[]})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let monitor = Monitor::open(&temp_dir("html-error"), None).unwrap();
        let app = router(monitor);
        answer(
            &app,
            local(
                "POST",
                "/api/servers",
                Some(json!({"name":"s1","url":url,"token":TOKEN})),
            ),
        )
        .await;
        let form = json!({"name":"s1","id":"a".repeat(32)});
        let (status, out) =
            answer(&app, local("POST", "/api/repeats/stop", Some(form.clone()))).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(out["upstream_status"], 502);
        assert_eq!(out["cf_ray"], "test-ray");
        assert_eq!(out["retry_after"], 10);
        assert_eq!(out["safe_to_retry"], false);
        assert_eq!(out["outcome"], "unknown");
        assert!(!out.to_string().contains("<html>"));
        assert_eq!(out["request_id"], ids.lock().unwrap()[0]);
        let (_, check) = answer(
            &app,
            local("POST", "/api/repeats/check", Some(form.clone())),
        )
        .await;
        assert_eq!(check["repeat_removed"], true);
        assert_eq!(check["job_ended"], true);
        malformed.store(true, std::sync::atomic::Ordering::Relaxed);
        let (_, unknown) = answer(&app, local("POST", "/api/repeats/check", Some(form))).await;
        assert_eq!(
            unknown["repeat_removed"],
            Value::Null,
            "proxy HTML 404 is not a worker confirmation"
        );
        assert_eq!(
            ids.lock().unwrap().len(),
            1,
            "state reads never resend cancellation"
        );
    }

    fn local(method: &str, uri: &str, body: Option<Value>) -> axum::http::Request<Body> {
        let mut builder = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "127.0.0.1:8789")
            .header("origin", "http://127.0.0.1:8789");
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        let mut request = builder
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                9,
            ))));
        request
    }

    async fn answer(app: &Router, request: axum::http::Request<Body>) -> (StatusCode, Value) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// What a raw request to `host` gets back: the head, and the VNC
    /// server's first words when it upgrades.
    async fn raw(host: &str, text: &str) -> (String, Option<tokio::net::TcpStream>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
        socket.write_all(text.as_bytes()).await.unwrap();
        let mut seen = Vec::new();
        let mut buffer = [0u8; 512];
        loop {
            let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            seen.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&seen).to_string();
            if read == 0
                || text.contains("RFB 003.008\n")
                || (!text.contains(" 101 ") && text.contains("\r\n\r\n"))
            {
                return (text, Some(socket));
            }
        }
    }

    #[tokio::test]
    async fn it_takes_one_jobs_screen_at_a_time_through_the_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (url, launcher, mock) = worker_with(30, "screen_view = true").await;
        let novnc = crate::api::tests::fake_novnc().await;
        let dir = temp_dir("screen");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let job: Value = http
                .post(format!("{url}/v1/jobs"))
                .bearer_auth(TOKEN)
                .json(&json!({"image": "alpine", "command": ["sleep", "30"]}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            ids.push(job["id"].as_str().unwrap().to_string());
        }
        launcher.settled().await;
        let (with, without) = (ids[0].clone(), ids[1].clone());
        mock.set_screen(&with, novnc).await;

        // Before its listener is up, nothing to open.
        let take = |id: &str| local("POST", "/api/screen", Some(json!({"name": "s1", "id": id})));
        assert_eq!(
            answer(&app, take(&with)).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let port = serve_screen(monitor.clone()).await.unwrap();
        let shost = format!("127.0.0.1:{port}");

        // A job without noVNC: the server's code and its hint.
        let (status, body) = answer(&app, take(&without)).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["code"], crate::screen::NOT_AVAILABLE, "{body}");
        assert!(
            body["hint"].as_str().unwrap().contains("USE_NOVNC"),
            "{body}"
        );
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["screen"], Value::Null);
        let (status, _) = answer(&app, take("../drain")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, body) = answer(&app, take(&with)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["url"],
            format!("http://{shost}/vnc.html?autoconnect=1&resize=scale&path=websockify")
        );
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["screen"], json!({"name": "s1", "id": with}));
        assert!(!state.to_string().contains(TOKEN));

        // noVNC's files come from the job, through the server, with the token.
        let (head, _) = raw(
            &shost,
            &format!("GET /app/ui.js?v=1 HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(
            head.starts_with("HTTP/1.1 200") && head.ends_with("novnc /app/ui.js?v=1"),
            "{head}"
        );
        // Never out of the job's screen, spelled any way.
        for path in [
            "/%2e%2e/%2e%2e/%2e%2e/v1/jobs",
            "/..%2F..%2Fv1/jobs",
            "/%2E%2E/health",
        ] {
            let (head, _) = raw(
                &shost,
                &format!("GET {path} HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
            )
            .await;
            assert!(head.starts_with("HTTP/1.1 400"), "{path}: {head}");
        }
        // Not from the network's name, and a WebSocket only from its own
        // origin: the monitor's page is another.
        let (head, _) = raw(
            &shost,
            "GET /vnc.html HTTP/1.1\r\nHost: 203.0.113.9\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let upgrade = |origin: &str| {
            format!(
                "GET /websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: {origin}\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a2V5\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: binary\r\n\r\n"
            )
        };
        let (head, _) = raw(&shost, &upgrade("http://127.0.0.1:8789")).await;
        assert!(head.starts_with("HTTP/1.1 403"), "{head}");
        let (head, socket) = raw(&shost, &upgrade(&format!("http://{shost}"))).await;
        assert!(
            head.starts_with("HTTP/1.1 101") && head.ends_with("RFB 003.008\n"),
            "{head}"
        );
        let mut socket = socket.unwrap();
        socket.write_all(b"ping").await.unwrap();
        let mut buffer = [0u8; 16];
        let read = socket.read(&mut buffer).await.unwrap();
        assert_eq!(&buffer[..read], b"ping");

        // Closed on the page: the connection ends, and nothing is shown.
        let (status, _) = answer(&app, local("POST", "/api/screen/close", None)).await;
        assert_eq!(status, StatusCode::OK);
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap_or(0);
        assert_eq!(read, 0, "the joined connection ends");
        let (head, _) = raw(
            &shost,
            &format!("GET /vnc.html HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["screen"], Value::Null);
    }

    #[tokio::test]
    async fn it_reads_a_server_lists_its_jobs_and_cancels_one() {
        let (url, launcher, _mock) = worker(30).await;
        let dir = temp_dir("read");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let job: Value = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{url}/v1/jobs"))
            .bearer_auth(TOKEN)
            .json(&json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "k-1"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        launcher.settled().await;
        monitor.poll_all().await;

        let (status, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(status, StatusCode::OK);
        let s = &state["servers"][0];
        assert_eq!(s["code"], Value::Null, "{s}");
        assert_eq!(s["health"]["slots_total"], 3);
        assert_eq!(s["health"]["slots_used"], 1);
        assert_eq!(s["jobs"]["jobs"][0]["job_key"], "k-1");
        assert_eq!(s["history"].as_array().unwrap().len(), 1);
        assert!(
            !state.to_string().contains(TOKEN),
            "the state never carries a token"
        );
        // Observed from the first reading: a day of learning, a base kept
        // in observe.json, mode 600, without the token.
        assert!(
            state["observe"]["learning_until"]["s1"].as_i64().unwrap()
                > s["ok_at"].as_i64().unwrap()
        );
        assert!(state["observe"]["findings"].as_array().unwrap().is_empty());
        let kept = std::fs::read_to_string(dir.join(crate::observe::FILE)).unwrap();
        assert!(kept.contains("\"s1\"") && kept.contains("alpine") && !kept.contains(TOKEN));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(crate::observe::FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let cancel = json!({"name": "s1", "id": job["id"]});
        let (status, body) = answer(&app, local("POST", "/api/cancel", Some(cancel))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        launcher.settled().await;
        assert_eq!(launcher.slots().await.unwrap().used, 0);
        let bad = json!({"name": "s1", "id": "../drain"});
        assert_eq!(
            answer(&app, local("POST", "/api/cancel", Some(bad)))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );

        let (status, export) = answer(&app, local("POST", "/api/export", None)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            export["servers"][0]["token"], TOKEN,
            "the export is the backup"
        );
        let other = Monitor::open(&temp_dir("import"), None).unwrap();
        let other_app = router(other.clone());
        let (status, body) = answer(
            &other_app,
            local("POST", "/api/import", Some(json!({"file": export}))),
        )
        .await;
        assert_eq!(
            (status, body["changes"]["servers"]["add"].clone()),
            (StatusCode::OK, json!(["s1"]))
        );
        assert_eq!(other.server("s1").unwrap().token, TOKEN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_burst_numbers_every_copy_and_needs_i_in_a_shared_job_key() {
        let request = json!({"image": "alpine", "job_key": "lote-{i}", "env": {"N": "{i}"}, "command": ["echo", "{i}"], "cpu": 1});
        let third = numbered(&request, 3, "r1");
        assert_eq!(third["job_key"], "lote-3");
        assert_eq!(third["env"]["N"], "3");
        assert_eq!(third["command"][1], "3");
        assert_eq!(third["cpu"], 1);
        assert!(burst_checked(&request, 40).is_ok());
        assert!(burst_checked(&json!({"image": "alpine", "job_key": "same"}), 1).is_ok());
        let err = burst_checked(&json!({"image": "alpine", "job_key": "same"}), 2).unwrap_err();
        assert!(err.contains("{i}"), "{err}");
        assert!(
            burst_checked(&json!({"image": "alpine"}), 2).is_ok(),
            "no job_key: new jobs"
        );
        assert!(burst_checked(&json!({"job_key": "x"}), 1).is_err());
        assert!(burst_checked(&json!(["alpine"]), 1).is_err());
        assert!(burst_checked(&request, 0).is_err());
        assert!(burst_checked(&request, MAX_BURST + 1).is_err());

        let run = numbered(
            &json!({"job_key": "teste-{run}-{i}", "env": {"R": "{run}"}}),
            2,
            "20261130-142205",
        );
        assert_eq!(run["job_key"], "teste-20261130-142205-2");
        assert_eq!(run["env"]["R"], "20261130-142205");
        assert_eq!(run_id(1_700_000_000), "20231114-221320");
    }

    #[test]
    fn a_managed_definition_becomes_a_request_with_its_secrets_as_kv_names() {
        let definition = json!({
            "name": "rpa", "image": "ghcr.io/owner/rpa:1", "command": ["python", "run.py"],
            "env": {"MODE": "prod"}, "secret_env": {"API_TOKEN": null},
            "cpu": 1.5, "memory": "2g", "shm": null, "timeout_secs": 1800,
            "policy": "interval", "interval_secs": 600, "enabled": true,
        });
        let (request, secrets) = request_of(&definition);
        assert_eq!(secrets, vec!["API_TOKEN"]);
        assert_eq!(
            request,
            json!({
                "image": "ghcr.io/owner/rpa:1", "job_key": "rpa-{i}", "command": ["python", "run.py"],
                "cpu": 1.5, "memory": "2g", "timeout_secs": 1800,
                "env": {"MODE": "prod", "API_TOKEN": "{{kv.API_TOKEN}}"},
            })
        );
    }

    #[tokio::test]
    async fn a_burst_takes_what_fits_says_why_not_for_the_rest_and_repeats_safely() {
        let (url, _launcher, _mock) = worker(30).await;
        let monitor = Monitor::open(&temp_dir("burst"), None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let request = json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "lote-{i}", "env": {"N": "{i}"}});
        let burst = json!({"name": "s1", "request": request, "count": 5});
        let (status, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["sent"].clone(), body["accepted"].clone()),
            (json!(5), json!(3)),
            "{body}"
        );
        assert_eq!(body["by_answer"]["429 no_slots"], 2, "{body}");
        assert_eq!(body["retry_after"], 15);
        assert_eq!(body["jobs"][0]["job_key"], "lote-1");
        assert!(body["jobs"][0]["id"].is_string());

        let (_, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
        assert_eq!(
            (again["accepted"].clone(), again["already_there"].clone()),
            (json!(0), json!(3)),
            "{again}"
        );

        // Refused for every copy: the burst stops at the first.
        let other =
            json!({"name": "s1", "request": {"image": "busybox", "job_key": "b-{i}"}, "count": 10});
        let (_, stopped) = answer(&app, local("POST", "/api/push", Some(other))).await;
        assert_eq!(
            (stopped["sent"].clone(), stopped["stopped_early"].clone()),
            (json!(1), json!(true)),
            "{stopped}"
        );
        assert_eq!(stopped["first_problem"]["status"], 403);

        let shared =
            json!({"name": "s1", "request": {"image": "alpine", "job_key": "one"}, "count": 2});
        assert_eq!(
            answer(&app, local("POST", "/api/push", Some(shared)))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }

    /// A repeat pushed from the page: read back with the server, its
    /// request reused as it was written, stopped after a confirmation.
    /// The page asks a server to update itself (0.2.68): the server's
    /// answer is passed on; a PC has no such route.
    #[tokio::test]
    async fn it_asks_a_server_to_update_itself_and_passes_its_answer_on() {
        let (url, _launcher, _mock) = worker_as(30, "server", "").await;
        let (pc_url, _pc, _pc_mock) = worker(30).await;
        let monitor = Monitor::open(&temp_dir("upgrade"), None).unwrap();
        let app = router(monitor.clone());
        for (name, url) in [("s1", &url), ("pc", &pc_url)] {
            let add = json!({"name": name, "url": url, "token": TOKEN});
            answer(&app, local("POST", "/api/servers", Some(add))).await;
        }
        let (_, asked) = answer(
            &app,
            local("POST", "/api/upgrade", Some(json!({"name": "s1"}))),
        )
        .await;
        assert_eq!(
            (&asked["ok"], &asked["status"]),
            (&json!(false), &json!(409)),
            "{asked}"
        );
        assert_eq!(asked["answer"]["code"], "UPGRADE_UNAVAILABLE");
        let (_, pc) = answer(
            &app,
            local("POST", "/api/upgrade", Some(json!({"name": "pc"}))),
        )
        .await;
        assert_eq!(pc["status"], 404, "{pc}");
        let (status, _) = answer(
            &app,
            local("POST", "/api/upgrade", Some(json!({"name": "nope"}))),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// 0.3.1: a schedule pushed from the page is made (`201`), named in the
    /// summary and kept for Reuse; its next starts are read by the
    /// server's parser on the server's clock.
    #[tokio::test]
    async fn a_schedule_is_pushed_and_its_next_starts_are_shown() {
        let (url, _launcher, mock) = worker_as(
            30,
            "server",
            "pull_policy = \"missing\"\nmax_job_memory = \"100m\"",
        )
        .await;
        let dir = temp_dir("cron");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        answer(&app, local("POST", "/api/servers", Some(add))).await;
        let request = json!({
            "image": "alpine",
            "job_key": "nightly-{i}",
            "repeat": {"cron": "0 23 * * 1-5"},
        });
        let burst = json!({"name": "s1", "request": request, "count": 2});
        let (status, body) = answer(&app, local("POST", "/api/push", Some(burst))).await;
        assert_eq!(
            (status, body["scheduled"].clone(), body["accepted"].clone()),
            (StatusCode::OK, json!(2), json!(0)),
            "{body}"
        );
        assert!(body["jobs"][0]["repeat_id"].is_string(), "{body}");
        assert_eq!(body["jobs"][0]["id"], Value::Null, "no run yet");
        assert!(mock.specs().await.is_empty());
        let sent = monitor.sent_with("s1", body["jobs"][1]["repeat_id"].as_str().unwrap());
        assert_eq!(sent.unwrap().request["repeat"]["cron"], "0 23 * * 1-5");

        // Before a reading: this PC's clock. After: the server's.
        let ask = json!({"cron": "0 23 * * 1-5", "name": "s1"});
        let (_, before) = answer(&app, local("POST", "/api/cron", Some(ask.clone()))).await;
        assert_eq!(before["server_clock"], false, "{before}");
        monitor.poll_all().await;
        let (status, after) = answer(&app, local("POST", "/api/cron", Some(ask))).await;
        assert_eq!(
            (status, &after["server_clock"]),
            (StatusCode::OK, &json!(true))
        );
        let next = after["next"].as_array().unwrap();
        assert_eq!(next.len(), 5);
        for n in next {
            let local = n["at"].as_i64().unwrap() + n["offset_secs"].as_i64().unwrap();
            assert_eq!(local.rem_euclid(86_400), 23 * 3600, "{n}");
            let weekday = (local.div_euclid(86_400) + 3).rem_euclid(7);
            assert!(weekday < 5, "Monday to Friday: {n}");
        }
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        let s1 = &state["servers"][0];
        assert_eq!(s1["health"]["repeats_scheduled"], 2, "{s1}");
        assert_eq!(s1["repeats"]["scheduled"], 2, "{s1}");
        let bad = json!({"cron": "0 25 * * *"});
        let (status, refused) = answer(&app, local("POST", "/api/cron", Some(bad))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            refused["error"].as_str().unwrap().contains("hour"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn a_repeat_is_shown_reused_as_written_and_stopped() {
        let (url, launcher, _mock) = worker_as(
            30,
            "server",
            "pull_policy = \"missing\"\nmax_job_memory = \"100m\"",
        )
        .await;
        let dir = temp_dir("repeat");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        answer(&app, local("POST", "/api/servers", Some(add))).await;
        let kv = json!({"name": "PORTAL", "value": "fake-portal-secret"});
        assert_eq!(
            answer(&app, local("POST", "/api/kv", Some(kv))).await.0,
            StatusCode::OK
        );
        let request = json!({
            "image": "alpine",
            "job_key": "queue-x-{i}",
            "env": {"PASSWORD": "{{kv.PORTAL}}"},
            "repeat": {"after_secs": 120, "yield": true},
        });
        let burst = json!({"name": "s1", "request": request, "count": 2});
        let (status, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
        assert_eq!(
            (status, body["accepted"].clone()),
            (StatusCode::OK, json!(2)),
            "{body}"
        );
        let repeat = body["jobs"][0]["repeat_id"].as_str().unwrap().to_string();
        let job = body["jobs"][0]["id"].as_str().unwrap().to_string();
        // Again: the same two repeats, nothing new.
        let (_, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
        assert_eq!(
            (again["accepted"].clone(), again["already_there"].clone()),
            (json!(0), json!(2)),
            "{again}"
        );
        assert_eq!(again["jobs"][0]["repeat_id"], repeat.as_str());

        monitor.poll_all().await;
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        let s1 = &state["servers"][0];
        assert_eq!(s1["health"]["repeats"], 2);
        // A server's diagnostics of its host, read on the first pass.
        #[cfg(target_os = "linux")]
        assert_eq!(s1["diagnostics"]["supported"], true, "{s1}");
        // The ended jobs are asked again only when /metrics counts another
        // one, or after ENDED_AGAIN_SECS (0.2.62).
        let set_ended_at = |at: i64| {
            monitor.seen.lock().unwrap().get_mut("s1").unwrap().ended_at = Some(at);
        };
        let ended_at = || monitor.seen.lock().unwrap()["s1"].ended_at;
        let now = crate::status::now_unix();
        set_ended_at(now - 60);
        monitor.poll_all().await;
        assert_eq!(ended_at(), Some(now - 60), "nothing ended: not asked again");
        set_ended_at(now - ENDED_AGAIN_SECS - 1);
        monitor.poll_all().await;
        assert!(
            ended_at().unwrap() >= now,
            "asked again after ENDED_AGAIN_SECS"
        );
        assert_eq!(
            s1["repeats"]["repeats"].as_array().unwrap().len(),
            2,
            "{s1}"
        );
        assert_eq!(s1["repeats"]["repeats"][0]["repeat"]["yield"], true);
        // Today's runs (0.3.0): the first, started at the push.
        assert_eq!(s1["repeats"]["repeats"][0]["runs_today"], 1, "{s1}");
        // A client's link allowed to start one early (0.3.0) gets the
        // server's status: this one runs, so 409; a bad id is not sent.
        assert_eq!(monitor.run_repeat_now("s1", &repeat).await, 409);
        assert_eq!(monitor.run_repeat_now("s1", "../x").await, 400);
        assert_eq!(monitor.run_repeat_now("nope", &repeat).await, 404);
        assert_eq!(s1["repeats"]["yielding"], 0, "0.2.63 counts them");

        // Reuse gives the request as written: the value's name, not the value.
        for ids in [json!([job]), json!(["unknown", repeat])] {
            let form = json!({"name": "s1", "ids": ids});
            let (_, reused) = answer(&app, local("POST", "/api/reuse", Some(form))).await;
            assert_eq!(reused["found"], true, "{reused}");
            assert_eq!(reused["request"], request);
            assert_eq!(reused["count"], 2);
        }
        let file = std::fs::read_to_string(dir.join(SENT_FILE)).unwrap();
        assert!(file.contains("{{kv.PORTAL}}") && !file.contains("fake-portal-secret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(SENT_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let form = json!({"name": "s1", "ids": ["pushed-elsewhere"]});
        let (_, other) = answer(&app, local("POST", "/api/reuse", Some(form))).await;
        assert_eq!(other["found"], false);

        // Start now (0.2.63): its run has not ended, so the server says so.
        let run = json!({"name": "s1", "id": repeat});
        let (status, busy) = answer(&app, local("POST", "/api/repeats/run", Some(run))).await;
        assert_eq!(status, StatusCode::OK, "{busy}");
        assert_eq!(
            (busy["ok"].as_bool(), busy["status"].as_u64()),
            (Some(false), Some(409)),
            "{busy}"
        );
        assert_eq!(busy["answer"]["code"], "REPEAT_RUNNING");
        let bad = json!({"name": "s1", "id": "../jobs"});
        let (status, _) = answer(&app, local("POST", "/api/repeats/run", Some(bad))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let stop = json!({"name": "s1", "id": repeat});
        let (status, stopped) = answer(&app, local("POST", "/api/repeats/stop", Some(stop))).await;
        assert_eq!(status, StatusCode::OK, "{stopped}");
        assert_eq!(stopped["job"]["job_stopped"], true);
        assert_eq!(launcher.store().repeat_count().unwrap(), 1);
        let bad = json!({"name": "s1", "id": "../jobs"});
        let (status, _) = answer(&app, local("POST", "/api/repeats/stop", Some(bad))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_job_key_that_ran_says_so_and_run_makes_a_new_job() {
        let (url, launcher, _mock) = worker(30).await;
        let monitor = Monitor::open(&temp_dir("run"), None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let once = json!({"name": "s1", "request": {"image": "alpine", "command": ["sleep", "30"], "job_key": "teste"}});
        let (_, first) = answer(&app, local("POST", "/api/push", Some(once.clone()))).await;
        assert_eq!(first["accepted"], 1, "{first}");
        let id = first["jobs"][0]["id"].clone();
        let cancel = json!({"name": "s1", "id": id});
        let (status, body) = answer(&app, local("POST", "/api/cancel", Some(cancel))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        launcher.settled().await;

        // The same key again: the job that ran, and how it ended.
        let (_, again) = answer(&app, local("POST", "/api/push", Some(once))).await;
        assert_eq!(
            (
                again["already_there"].clone(),
                again["already_ended"].clone()
            ),
            (json!(1), json!(1)),
            "{again}"
        );
        let job = &again["jobs"][0];
        assert_eq!(
            (job["job_status"].clone(), job["job_reason"].clone()),
            (json!("exited"), json!("launcher_kill")),
            "{job}"
        );
        assert!(job["ended_at"].is_i64(), "{job}");

        // {run}: a new job for every push.
        let fresh = json!({"name": "s1", "request": {"image": "alpine", "command": ["sleep", "30"], "job_key": "teste-{run}"}});
        let (_, new) = answer(&app, local("POST", "/api/push", Some(fresh))).await;
        assert_eq!(new["accepted"], 1, "{new}");
        let run = new["run"].as_str().unwrap();
        assert_eq!(run.len(), 15, "{run}");
        assert_eq!(new["jobs"][0]["job_key"], format!("teste-{run}"));

        // More of the ended ones, on request.
        let ended = json!({"name": "s1", "limit": 100});
        let (status, list) = answer(&app, local("POST", "/api/ended", Some(ended))).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["answer"]["limit"], 100);
        assert_eq!(list["answer"]["jobs"][0]["id"], id);
        let wrong = json!({"name": "s1", "limit": 2001});
        assert_eq!(
            answer(&app, local("POST", "/api/ended", Some(wrong)))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn a_kv_name_becomes_its_value_and_a_missing_one_refuses_the_request() {
        let kv: BTreeMap<String, String> = [
            ("API_TOKEN".to_string(), "fictitious-{i}-value".to_string()),
            ("HOST".to_string(), "example.test".to_string()),
        ]
        .into();
        let request = json!({"image": "alpine", "env": {"T": "{{kv.API_TOKEN}}", "U": "https://{{ kv.HOST }}/{i}"}, "n": 1});
        let one = with_kv(&numbered(&request, 7, "r1"), &kv).unwrap();
        assert_eq!(
            one["env"]["T"], "fictitious-{i}-value",
            "a value is not numbered"
        );
        assert_eq!(one["env"]["U"], "https://example.test/7");
        assert_eq!(one["n"], 1);
        let err = with_kv(&json!({"env": {"X": "{{kv.NOPE}}"}}), &kv).unwrap_err();
        assert!(err.contains("kv.NOPE"), "{err}");
        assert!(!err.contains("fictitious"), "{err}");
        assert_eq!(
            with_kv(&json!("{{kv.open"), &kv).unwrap(),
            json!("{{kv.open")
        );
    }

    #[tokio::test]
    async fn values_and_templates_are_kept_named_and_a_value_is_never_shown() {
        let (url, launcher, _mock) = worker(30).await;
        let dir = temp_dir("kv");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let secret = "fictitious-secret-value";
        let set = json!({"name": "API_TOKEN", "value": secret});
        assert_eq!(
            answer(&app, local("POST", "/api/kv", Some(set))).await.0,
            StatusCode::OK
        );
        let bad = json!({"name": "bad name", "value": "x"});
        assert_eq!(
            answer(&app, local("POST", "/api/kv", Some(bad))).await.0,
            StatusCode::BAD_REQUEST
        );

        let request = json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "t-{i}", "env": {"API_TOKEN": "{{kv.API_TOKEN}}"}});
        let template = json!({"name": "nightly", "request": request, "count": 2, "server": "s1"});
        assert_eq!(
            answer(&app, local("POST", "/api/templates", Some(template)))
                .await
                .0,
            StatusCode::OK
        );
        let shared =
            json!({"name": "bad", "request": {"image": "alpine", "job_key": "same"}, "count": 3});
        assert_eq!(
            answer(&app, local("POST", "/api/templates", Some(shared)))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );

        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["kv"], json!(["API_TOKEN"]));
        assert_eq!(state["templates"][0]["name"], "nightly");
        assert!(
            !state.to_string().contains(secret),
            "the state never carries a value"
        );

        let burst = json!({"name": "s1", "request": request, "count": 2});
        let (_, pushed) = answer(&app, local("POST", "/api/push", Some(burst))).await;
        assert_eq!(pushed["accepted"], 2, "{pushed}");
        assert!(
            !pushed.to_string().contains(secret),
            "nor the answer of a push"
        );
        let rows = launcher.unfinished().await.unwrap();
        assert_eq!(rows.len(), 2);
        let missing = json!({"name": "s1", "request": {"image": "alpine", "env": {"X": "{{kv.NOPE}}"}}, "count": 1});
        let (status, refused_body) = answer(&app, local("POST", "/api/push", Some(missing))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused_body}");
        assert_eq!(
            launcher.unfinished().await.unwrap().len(),
            2,
            "nothing was sent"
        );

        let (_, export) = answer(&app, local("POST", "/api/export", None)).await;
        assert_eq!(
            export["kv"]["API_TOKEN"], secret,
            "the export is the backup"
        );
        let other = Monitor::open(&temp_dir("kv-import"), None).unwrap();
        let (_, imported) = answer(
            &router(other.clone()),
            local("POST", "/api/import", Some(json!({"file": export}))),
        )
        .await;
        assert_eq!(
            (
                imported["changes"]["values"]["add"].clone(),
                imported["changes"]["templates"]["add"].clone()
            ),
            (json!(["API_TOKEN"]), json!(["nightly"])),
            "{imported}"
        );
        assert_eq!(other.book.lock().unwrap().kv["API_TOKEN"], secret);

        let gone = json!({"name": "API_TOKEN"});
        assert_eq!(
            answer(&app, local("POST", "/api/kv/remove", Some(gone)))
                .await
                .0,
            StatusCode::OK
        );
        let gone = json!({"name": "nightly"});
        assert_eq!(
            answer(&app, local("POST", "/api/templates/remove", Some(gone)))
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(read_book(&dir).unwrap().templates.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn it_pauses_a_server_and_prepares_an_image_after_the_page_asks() {
        let (url, launcher, _mock) = worker(30).await;
        let monitor = Monitor::open(&temp_dir("drain"), None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let (_, paused) = answer(
            &app,
            local(
                "POST",
                "/api/drain",
                Some(json!({"name": "s1", "draining": true})),
            ),
        )
        .await;
        assert_eq!(paused["ok"], true, "{paused}");
        assert!(launcher.draining().unwrap());
        let (_, resumed) = answer(
            &app,
            local(
                "POST",
                "/api/drain",
                Some(json!({"name": "s1", "draining": false})),
            ),
        )
        .await;
        assert_eq!(resumed["ok"], true, "{resumed}");
        assert!(!launcher.draining().unwrap());

        let (_, started) = answer(
            &app,
            local(
                "POST",
                "/api/images/pull",
                Some(json!({"name": "s1", "image": "alpine:3.20"})),
            ),
        )
        .await;
        assert_eq!(started["ok"], true, "{started}");
        let (_, state) = answer(
            &app,
            local(
                "POST",
                "/api/images/state",
                Some(json!({"name": "s1", "image": "alpine:3.20"})),
            ),
        )
        .await;
        assert!(state["answer"]["state"].is_string(), "{state}");
        let (_, refused_image) = answer(
            &app,
            local(
                "POST",
                "/api/images/pull",
                Some(json!({"name": "s1", "image": "busybox"})),
            ),
        )
        .await;
        assert_eq!(
            (refused_image["ok"].clone(), refused_image["status"].clone()),
            (json!(false), json!(403)),
            "{refused_image}"
        );
        assert_eq!(
            refused_image["code"],
            Value::Null,
            "an allowlist 403 is not a ban"
        );
    }

    #[tokio::test]
    async fn it_lists_the_jobs_that_ended_and_shows_a_jobs_log() {
        let (url, launcher, mock) = worker(30).await;
        let monitor = Monitor::open(&temp_dir("ended"), None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let burst =
            json!({"name": "s1", "request": {"image": "alpine", "job_key": "e-{i}"}, "count": 1});
        let (_, pushed) = answer(&app, local("POST", "/api/push", Some(burst))).await;
        let id = pushed["jobs"][0]["id"].as_str().unwrap().to_string();
        launcher.settled().await;
        mock.set_output(&id, "line one\nfictitious output\n").await;

        let (_, live) = answer(
            &app,
            local("POST", "/api/log", Some(json!({"name": "s1", "id": id}))),
        )
        .await;
        assert_eq!(live["ok"], true, "{live}");
        assert!(
            live["answer"]["logs"]
                .as_str()
                .unwrap()
                .contains("fictitious output"),
            "{live}"
        );

        mock.stop(&id, 3).await;
        let _ = launcher.job(&id, false).await.unwrap();
        monitor.poll_all().await;
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        let ended = &state["servers"][0]["ended"]["jobs"];
        assert_eq!(ended[0]["id"], id, "{state}");
        assert_eq!(ended[0]["exit_code"], 3);
        let (_, after) = answer(
            &app,
            local("POST", "/api/log", Some(json!({"name": "s1", "id": id}))),
        )
        .await;
        assert!(
            after["answer"]["logs"]
                .as_str()
                .unwrap()
                .contains("fictitious output"),
            "{after}"
        );
        let bad = json!({"name": "s1", "id": "../metrics"});
        assert_eq!(
            answer(&app, local("POST", "/api/log", Some(bad))).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn a_burst_with_a_wrong_token_sends_one_and_stops_the_server() {
        let (url, launcher, _mock) = worker(2).await;
        let monitor = Monitor::open(&temp_dir("burst-token"), None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": "not-the-right-token"});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        let burst =
            json!({"name": "s1", "request": {"image": "alpine", "job_key": "k-{i}"}, "count": 20});
        let (_, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
        assert_eq!(body["sent"], 1, "{body}");
        assert_eq!(body["first_problem"]["code"], TOKEN_REJECTED);
        let (status, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
        assert_eq!(
            (status, again["code"].clone()),
            (StatusCode::CONFLICT, json!(TOKEN_REJECTED))
        );
        // Nor the other routes: a live log or the ended list would reach the ban.
        for (path, form) in [
            ("/api/log", json!({"name": "s1", "id": "abc"})),
            ("/api/ended", json!({"name": "s1", "limit": 20})),
            ("/api/cancel", json!({"name": "s1", "id": "abc"})),
        ] {
            assert_eq!(
                answer(&app, local("POST", path, Some(form))).await.0,
                StatusCode::CONFLICT,
                "{path}"
            );
        }
        assert_eq!(
            launcher.ban_until("127.0.0.1").unwrap(),
            None,
            "one failure, no ban"
        );
    }

    #[tokio::test]
    async fn a_wrong_token_stops_the_polling_before_the_server_bans_this_pc() {
        let (url, launcher, _mock) = worker(2).await;
        let monitor = Monitor::open(&temp_dir("token"), None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": url, "token": "not-the-right-token"});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        for _ in 0..3 {
            monitor.poll_all().await;
        }
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        let s = &state["servers"][0];
        assert_eq!(s["code"], TOKEN_REJECTED);
        assert_eq!(s["stopped"], true);
        assert!(s["hint"].as_str().unwrap().len() > 10);
        assert_eq!(
            launcher.ban_until("127.0.0.1").unwrap(),
            None,
            "one failure, no ban"
        );

        // The right token, without typing the rest again: read at once.
        let fix = json!({"name": "s1", "url": url, "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(fix)))
                .await
                .0,
            StatusCode::OK
        );
        monitor.poll_all().await;
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["servers"][0]["code"], Value::Null);
        assert_eq!(state["servers"][0]["stopped"], false);
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_is_kept_and_said() {
        let monitor = Monitor::open(&temp_dir("down"), None).unwrap();
        let app = router(monitor.clone());
        // A port that was just free.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let add =
            json!({"name": "down", "url": format!("http://127.0.0.1:{port}"), "token": TOKEN});
        assert_eq!(
            answer(&app, local("POST", "/api/servers", Some(add)))
                .await
                .0,
            StatusCode::OK
        );
        monitor.poll_all().await;
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        let s = &state["servers"][0];
        assert_eq!(s["code"], UNREACHABLE);
        assert_eq!(s["stopped"], false, "it keeps trying");
        assert!(s["failing_since"].is_i64());
    }

    #[tokio::test]
    async fn the_page_answers_only_this_pc_and_a_post_only_from_itself() {
        let monitor = Monitor::open(&temp_dir("guard"), None).unwrap();
        let app = router(monitor);
        let (status, _) = answer(&app, local("GET", "/", None)).await;
        assert_eq!(status, StatusCode::OK);
        let response = app.clone().oneshot(local("GET", "/", None)).await.unwrap();
        let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(csp.contains("connect-src 'self'"), "{csp}");

        let mut remote = local("GET", "/api/state", None);
        remote
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [203, 0, 113, 9],
                9,
            ))));
        assert_eq!(
            app.clone().oneshot(remote).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );

        let mut foreign = local("POST", "/api/export", None);
        foreign
            .headers_mut()
            .insert("origin", HeaderValue::from_static("https://evil.example"));
        assert_eq!(
            app.clone().oneshot(foreign).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        for path in ["/docs", "/app.js"].into_iter().chain(ASSETS) {
            assert_eq!(
                answer(&app, local("GET", path, None)).await.0,
                StatusCode::OK,
                "{path}"
            );
        }
        // A file of the page is asked again and not sent again (0.2.62);
        // an answer of the API is never kept.
        for path in ["/app.js", "/secrets.js"].into_iter().chain(ASSETS) {
            let first = app.clone().oneshot(local("GET", path, None)).await.unwrap();
            assert_eq!(first.headers()[header::CACHE_CONTROL], "no-cache", "{path}");
            let tag = first.headers()[header::ETAG].clone();
            let mut again = local("GET", path, None);
            again.headers_mut().insert(header::IF_NONE_MATCH, tag);
            let again = app.clone().oneshot(again).await.unwrap();
            assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{path}");
        }
        let state = app
            .clone()
            .oneshot(local("GET", "/api/state", None))
            .await
            .unwrap();
        assert_eq!(state.headers()[header::CACHE_CONTROL], "no-store");
    }

    /// 0.3.13: compressed for who takes it, and the state is not sent again
    /// while nothing changed.
    #[tokio::test]
    async fn answers_are_compressed_and_an_unchanged_state_is_not_sent_again() {
        use http_body_util::BodyExt;
        use std::io::Read;
        for (accepts, taken) in [
            ("gzip, deflate, br", true),
            ("br;q=1.0, gzip;q=0.5", true),
            ("gzip;q=0", false),
            ("gzip; q=0.0, br", false),
            ("br", false),
            ("", false),
        ] {
            let mut h = HeaderMap::new();
            h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(accepts));
            assert_eq!(takes_gzip(&h), taken, "{accepts}");
        }
        assert!(!takes_gzip(&HeaderMap::new()));

        let app = router(Monitor::open(&temp_dir("gzip"), None).unwrap());
        let zipped = |path: &str| {
            let mut request = local("GET", path, None);
            request
                .headers_mut()
                .insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
            request
        };
        let open = |bytes: &[u8]| {
            let mut text = String::new();
            flate2::read::GzDecoder::new(bytes)
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        let plain = app
            .clone()
            .oneshot(local("GET", "/app.js", None))
            .await
            .unwrap();
        assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
        let packed = app.clone().oneshot(zipped("/app.js")).await.unwrap();
        assert_eq!(packed.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(packed.headers()[header::VARY], "Accept-Encoding");
        assert_ne!(
            packed.headers()[header::ETAG],
            plain.headers()[header::ETAG]
        );
        let tag = packed.headers()[header::ETAG].to_str().unwrap().to_string();
        let body = packed.into_body().collect().await.unwrap().to_bytes();
        let source = include_str!("monitor/app.js");
        assert!(body.len() * 3 < source.len(), "{}", body.len());
        assert_eq!(open(&body), source);
        // As a proxy that compresses says it.
        let mut again = zipped("/app.js");
        again.headers_mut().insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("W/{tag}")).unwrap(),
        );
        let again = app.clone().oneshot(again).await.unwrap();
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

        let whole = app
            .clone()
            .oneshot(zipped("/api/state?lang=en"))
            .await
            .unwrap();
        assert_eq!(whole.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(whole.headers()[header::CACHE_CONTROL], "no-store");
        let body = whole.into_body().collect().await.unwrap().to_bytes();
        let whole: Value = serde_json::from_str(&open(&body)).unwrap();
        let (_, plain) = answer(&app, local("GET", "/api/state?lang=en", None)).await;
        assert_eq!(whole["tag"], plain["tag"]);
        assert!(plain["now"].is_i64() && plain["servers"].is_array());
        assert!(plain["operations"]["now"].is_i64());
        // A second later nothing but the clocks changed.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let since = format!(
            "/api/state?lang=en&since={}",
            plain["tag"].as_str().unwrap()
        );
        let (_, same) = answer(&app, local("GET", &since, None)).await;
        assert_eq!(same["same"], true);
        assert!(same["now"].is_i64());
        assert_eq!(same.as_object().unwrap().len(), 3, "{same}");
        // Anything else, and it comes whole again.
        let (_, kept) = answer(
            &app,
            local("POST", "/api/kv", Some(json!({"name": "A", "value": "b"}))),
        )
        .await;
        assert_eq!(kept["ok"], true, "{kept}");
        let (_, whole) = answer(&app, local("GET", &since, None)).await;
        assert_ne!(whole["tag"], plain["tag"]);
        assert!(whole["servers"].is_array());
    }

    #[test]
    fn only_a_server_of_0_2_61_or_later_is_asked_for_its_diagnostics() {
        assert!(has_diagnostics(&json!({"version": "0.2.61"})));
        assert!(has_diagnostics(&json!({"version": "1.0.0"})));
        assert!(!has_diagnostics(&json!({"version": "0.2.60"})));
        assert!(
            !has_diagnostics(&json!({})),
            "before 0.2.58, /health had no version"
        );
    }

    #[test]
    fn a_snapshot_of_a_later_release_is_said_to_be_newer() {
        assert!(newer_than_this("9.9.9"));
        assert!(newer_than_this("v99.0.0"));
        assert!(!newer_than_this(env!("CARGO_PKG_VERSION")));
        assert!(!newer_than_this("0.2.0"));
        assert!(!newer_than_this("not a version"));
    }

    #[tokio::test]
    async fn the_monitor_is_not_a_server_of_its_own() {
        let monitor = Monitor::open(&temp_dir("own"), None).unwrap();
        monitor.own.set("127.0.0.1:18889".parse().unwrap()).unwrap();
        assert!(monitor.is_own("http://127.0.0.1:18889"));
        assert!(monitor.is_own("http://localhost:18889/"));
        assert!(monitor.is_own("http://[::1]:18889"));
        assert!(!monitor.is_own("http://127.0.0.1:8787"));
        assert!(!monitor.is_own("https://203.0.113.10:18889"));
        let app = router(monitor.clone());
        let form = json!({"name": "self", "url": "http://127.0.0.1:18889", "token": TOKEN});
        let (status, refusal) = answer(&app, local("POST", "/api/servers", Some(form))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
        assert!(refusal["error"].as_str().unwrap().contains("own address"));
        let file = json!({"file": {"servers": [{"name": "self", "url": "http://127.0.0.1:18889", "token": TOKEN}]}, "preview": true});
        let (status, _) = answer(&app, local("POST", "/api/import", Some(file))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// The words that follow `marker` in `text`, each made of `[a-z0-9_]`.
    fn words_after<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
        text.match_indices(marker)
            .filter(|(at, _)| {
                // `T.` and `C.` alone, not the end of a longer name.
                !text[..*at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            })
            .map(|(at, _)| {
                let rest = &text[at + marker.len()..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                    .unwrap_or(rest.len());
                &rest[..end]
            })
            .filter(|w| !w.is_empty())
            .collect()
    }

    fn same_shape(path: &str, en: &Value, pt: &Value) {
        match (en, pt) {
            (Value::Object(en), Value::Object(pt)) => {
                let a: Vec<_> = en.keys().collect();
                let b: Vec<_> = pt.keys().collect();
                assert_eq!(a, b, "{path}: the same keys in en and pt");
                for (k, v) in en {
                    same_shape(&format!("{path}.{k}"), v, &pt[k]);
                }
            }
            (Value::String(en), Value::String(pt)) => assert_eq!(
                en.matches("{}").count(),
                pt.matches("{}").count(),
                "{path}: the same number of {{}} in en and pt"
            ),
            _ => panic!("{path}: en and pt are not the same kind"),
        }
    }

    /// The secrets page: names and shapes in the list, a value only when
    /// asked for by name, each one noted in the log without the value.
    #[tokio::test]
    async fn secrets_are_listed_by_name_and_shown_one_at_a_time() {
        let dir = temp_dir("secrets");
        let monitor = Monitor::open(&dir, None).unwrap();
        let app = router(monitor.clone());
        let add = json!({"name": "s1", "url": "http://127.0.0.1:9", "token": "fake-token-123456789012345678901234"});
        let (status, saved) = answer(&app, local("POST", "/api/servers", Some(add))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let kv = json!({"name": "PORTAL", "value": "fake-portal-secret \n"});
        answer(&app, local("POST", "/api/kv", Some(kv))).await;
        let (status, list) = answer(&app, local("GET", "/api/secrets", None)).await;
        assert_eq!(status, StatusCode::OK);
        let text = list.to_string();
        assert!(
            !text.contains("fake-token") && !text.contains("fake-portal"),
            "{text}"
        );
        assert_eq!(list["values"][0]["name"], "PORTAL");
        assert_eq!(list["values"][0]["edges"], true);
        assert_eq!(list["servers"][0]["url"], "http://127.0.0.1:9");
        let reveal = |kind: &str, name: &str| {
            local(
                "POST",
                "/api/secrets/reveal",
                Some(json!({"kind": kind, "name": name})),
            )
        };
        let (_, one) = answer(&app, reveal("kv", "PORTAL")).await;
        assert_eq!(one["value"], "fake-portal-secret \n");
        let (_, token) = answer(&app, reveal("server", "s1")).await;
        assert_eq!(token["value"], "fake-token-123456789012345678901234");
        let (_, all) = answer(&app, reveal("all", "")).await;
        assert_eq!(all["value"]["servers"]["s1"]["token"], token["value"]);
        assert_eq!(all["value"]["values"]["PORTAL"], one["value"]);
        // `all` needs no name (#116).
        let bare = local("POST", "/api/secrets/reveal", Some(json!({"kind": "all"})));
        let (status, bare) = answer(&app, bare).await;
        assert_eq!(status, StatusCode::OK, "{bare}");
        assert_eq!(bare["value"], all["value"]);
        assert_eq!(
            answer(&app, reveal("kv", "NOPE")).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            answer(&app, reveal("relay", "x")).await.0,
            StatusCode::BAD_REQUEST
        );
        let response = app
            .clone()
            .oneshot(local("GET", "/secrets", None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let page = response.into_body().collect().await.unwrap().to_bytes();
        let page = String::from_utf8_lossy(&page);
        assert!(page.contains("/secrets.js") && !page.contains("fake-"));
    }

    #[test]
    fn every_text_a_page_names_is_in_i18n_json_in_both_languages() {
        let all: Value = serde_json::from_str(include_str!("monitor/ui/i18n.json")).unwrap();
        same_shape("", &all["en"], &all["pt"]);
        let pages: [(&str, &[&str]); 8] = [
            ("common", &[include_str!("monitor/ui/core.js")]),
            (
                "monitor",
                &[
                    include_str!("monitor/app.js"),
                    include_str!("monitor/page.html"),
                ],
            ),
            (
                "web",
                &[
                    include_str!("monitor/web/web.js"),
                    include_str!("monitor/web/web.html"),
                ],
            ),
            (
                "view",
                &[
                    include_str!("monitor/web/view.js"),
                    include_str!("monitor/web/view.html"),
                ],
            ),
            (
                "login",
                &[
                    include_str!("monitor/web/login.js"),
                    include_str!("monitor/web/login.html"),
                ],
            ),
            (
                "secrets",
                &[
                    include_str!("monitor/secrets.js"),
                    include_str!("monitor/secrets.html"),
                ],
            ),
            (
                "beats",
                &[
                    include_str!("monitor/web/beats.js"),
                    include_str!("monitor/web/beats.html"),
                ],
            ),
            (
                "desktop",
                &[
                    include_str!("monitor/web/desktop.js"),
                    include_str!("monitor/web/desktop.html"),
                ],
            ),
        ];
        for (section, files) in pages {
            let common = all["en"]["common"].as_object().unwrap();
            let own = all["en"][section].as_object().unwrap();
            let mut named = 0;
            for text in files {
                for marker in ["T.", "C.", "data-t=\""] {
                    for word in words_after(text, marker) {
                        named += 1;
                        let known =
                            common.contains_key(word) || (marker != "C." && own.contains_key(word));
                        assert!(known, "{section}: {marker}{word} is not in i18n.json");
                    }
                }
            }
            assert!(named > 3, "{section}: the scan found the page's texts");
        }
    }
    #[tokio::test]
    async fn twenty_servers_publish_fast_reads_before_a_slow_one_with_bounded_concurrency() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = temp_dir("twenty-bounded");
        let monitor = Monitor::open(&dir, None).unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        let mut tasks = Vec::new();
        for n in 0..20 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            monitor.book.lock().unwrap().servers.push(server(
                &format!("s{n}"),
                &format!("http://{}", listener.local_addr().unwrap()),
                TOKEN,
            ));
            let (active, peak, release) = (active.clone(), peak.clone(), release.clone());
            let app = Router::new().fallback(axum::routing::any(move |uri: axum::http::Uri| {
                let (active, peak, release) = (active.clone(), peak.clone(), release.clone());
                async move {
                    if uri.path() == "/health" {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        if n == 0 {
                            release.notified().await;
                        } else {
                            tokio::time::sleep(Duration::from_millis(15)).await;
                        }
                        active.fetch_sub(1, Ordering::SeqCst);
                        Json(json!({"accepting":true,"repeats":0})).into_response()
                    } else if uri.path() == "/metrics" {
                        "".into_response()
                    } else {
                        Json(json!({"jobs":[]})).into_response()
                    }
                }
            }));
            tasks.push(tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            }));
        }
        let copied = monitor.clone();
        let polling = tokio::spawn(async move {
            copied.poll_all().await;
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if monitor
                    .seen
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|s| s.ok_at.is_some())
                    .count()
                    == 19
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            !polling.is_finished(),
            "fast results are visible while slow server still waits"
        );
        assert!((2..=POLL_PARALLEL).contains(&peak.load(Ordering::SeqCst)));
        release.notify_one();
        polling.await.unwrap();
        assert_eq!(
            monitor
                .seen
                .lock()
                .unwrap()
                .values()
                .filter(|s| s.ok_at.is_some())
                .count(),
            20
        );
        assert!(monitor.state(crate::hints::Lang::En)["servers"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["stale"] == false));
        monitor.seen.lock().unwrap().get_mut("s0").unwrap().ok_at =
            Some(crate::status::now_unix() - STALE_SECS - 1);
        assert_eq!(
            monitor.state(crate::hints::Lang::En)["servers"][0]["stale"],
            true
        );
        for task in tasks {
            task.abort();
        }
    }

    #[tokio::test]
    async fn monitor_environment_edit_resolves_only_new_values_and_rejects_changed_target() {
        let (url, launcher, _) = worker_as(30, "server", "pull_policy = \"missing\"").await;
        let monitor = Monitor::open(&temp_dir("repeat-edit-proxy"), None).unwrap();
        monitor
            .book
            .lock()
            .unwrap()
            .servers
            .push(server("s1", &url, TOKEN));
        monitor
            .book
            .lock()
            .unwrap()
            .kv
            .insert("KEY".into(), " \r\nsecret=$=ação{i} ".into());
        monitor
            .book
            .lock()
            .unwrap()
            .kv
            .insert("STORED".into(), "kept-secret".into());
        let app = router(monitor.clone());
        let client = reqwest::Client::new();
        let made:Value=client.post(format!("{url}/v1/jobs")).bearer_auth(TOKEN).json(&json!({"image":"alpine","env":{"OLD":"old-secret","KEEP":"kept-secret"},"repeat":{"cron":"* * * * *"}})).send().await.unwrap().json().await.unwrap();
        let id = made["id"].as_str().unwrap();
        let query = json!({"name":"s1","id":id});
        let (status, meta) = answer(
            &app,
            local("POST", "/api/repeats/environment", Some(query.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{meta}");
        assert_eq!(meta["environment"]["names"], json!(["KEEP", "OLD"]));
        // 0.3.11: as it is kept, a stored value by its reference only.
        assert_eq!(
            meta["environment"]["env"],
            json!({"KEEP":"{{kv.STORED}}","OLD":"old-secret"})
        );
        assert!(!meta.to_string().contains("kept-secret"));
        let edit = json!({"name":"s1","id":id,"binding":meta["binding"],"patch":{"revision":0,"edit_id":"proxy-test","set":{"NEW":"{{kv.KEY}}","EMPTY":""},"remove":["OLD"]}});
        let before = launcher.store().repeat(id).unwrap().unwrap();
        let (status, saved) = answer(
            &app,
            local("POST", "/api/repeats/environment/save", Some(edit.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["environment"]["revision"], 1);
        assert!(!saved.to_string().contains("secret"));
        let row = launcher.store().repeat(id).unwrap().unwrap();
        let request: Value = serde_json::from_str(&row.request).unwrap();
        assert_eq!(
            request["env"],
            json!({"KEEP":"kept-secret","NEW":" \r\nsecret=$=ação{i} ","EMPTY":""})
        );
        assert_eq!(row.next_at, before.next_at);
        assert!(!monitor.dir.join(SENT_FILE).exists());
        assert_eq!(
            answer(
                &app,
                local("POST", "/api/repeats/environment/save", Some(edit.clone()))
            )
            .await
            .0,
            StatusCode::OK
        );
        monitor.book.lock().unwrap().servers[0].token = "changed-token-value".into();
        assert_eq!(
            answer(
                &app,
                local("POST", "/api/repeats/environment/save", Some(edit))
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            launcher.store().repeat(id).unwrap().unwrap().env_revision,
            1
        );
    }
    #[tokio::test]
    async fn authentication_failure_on_an_optional_read_stops_only_that_machine() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        for code in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let hits = Arc::new(AtomicUsize::new(0));
            let copies = hits.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let app = Router::new().fallback(axum::routing::any(move |uri: axum::http::Uri| {
                let hits = copies.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if uri.path() == "/health" {
                        Json(json!({"repeats":1})).into_response()
                    } else if uri.path() == "/metrics" {
                        "".into_response()
                    } else if uri.query().is_some_and(|q| q.contains("ended")) {
                        code.into_response()
                    } else {
                        Json(json!({"jobs":[]})).into_response()
                    }
                }
            }));
            let serving = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let monitor = Monitor::open(&temp_dir(&format!("optional-auth-{code}")), None).unwrap();
            monitor
                .book
                .lock()
                .unwrap()
                .servers
                .push(server("expired", &url, TOKEN));
            monitor.poll_all().await;
            assert!(monitor.seen.lock().unwrap()["expired"].stopped);
            assert_eq!(
                hits.load(Ordering::SeqCst),
                4,
                "never request repeats after refused history read"
            );
            monitor.poll_all().await;
            assert_eq!(
                hits.load(Ordering::SeqCst),
                4,
                "stopped machines wait for operator retry"
            );
            serving.abort();
        }
    }
    #[tokio::test]
    async fn automation_proxy_checks_binding_validates_portable_files_and_never_launches_imports() {
        let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
        let monitor = Monitor::open(&temp_dir("automation-proxy"), None).unwrap();
        monitor
            .book
            .lock()
            .unwrap()
            .servers
            .push(server("s1", &url, TOKEN));
        let app = router(monitor.clone());
        let request = json!({"image":"alpine","env":{"API_KEY":"private-value"},"repeat":{"cron":"* * * * *"}});
        let made: Value = reqwest::Client::new()
            .post(format!("{url}/v1/jobs"))
            .bearer_auth(TOKEN)
            .json(&request)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        monitor.poll_all().await;
        let (status, report) = answer(&app, local("GET", "/api/automations", None)).await;
        assert_eq!(status, StatusCode::OK);
        crate::contract::check_value_schema("monitor-report.schema.json", &report);
        assert_eq!(report["automations"]["scheduled"], 1);
        assert!(!report.to_string().contains("private-value"));
        let path = "/api/automations/manage";
        let mut form = json!({"name":"s1","id":made["id"],"binding":monitor.server_identity("s1")});
        let (_, out) = answer(&app, local("POST", path, Some(form.clone()))).await;
        let mut def = out["data"]["definition"].clone();
        crate::contract::check_value_schema("automation.schema.json", &def);
        assert!(!out.to_string().contains("private-value"));
        let validate = "/api/automations/validate";
        assert_eq!(
            answer(&app, local("POST", validate, Some(def.clone())))
                .await
                .0,
            StatusCode::OK
        );
        def["required_env"] = json!(["A", "A"]);
        assert_eq!(
            answer(&app, local("POST", validate, Some(def))).await.0,
            StatusCode::BAD_REQUEST
        );
        assert!(burst_checked(
            &json!({"image":"alpine","metadata":{"client":"{{ kv.KEY }}"}}),
            1
        )
        .is_err());
        form["edit"] = json!({"paused":true,"revision":0});
        assert_eq!(
            answer(&app, local("POST", path, Some(form.clone())))
                .await
                .0,
            StatusCode::OK
        );
        form["binding"] = json!("changed");
        form["edit"] = json!({"paused":false,"revision":1});
        assert_eq!(
            answer(&app, local("POST", path, Some(form))).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            launcher.store().repeats().unwrap()[0].paused_until,
            crate::repeat::NOT_DUE
        );
        assert_eq!(mock.start_count().await, 0);
    }
}
