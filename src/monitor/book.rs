//! What the monitor keeps: its servers, values and templates, in one file.

use super::*;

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

pub(super) const MAX_LABELS: usize = 12;

/// Lowercase, one of each: letters, digits, `-` and `_`.
pub(super) fn labels_checked(labels: &[String]) -> Result<Vec<String>, String> {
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
pub(super) fn required_env_checked(required: &RequiredEnv) -> Result<(), String> {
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
pub(super) fn require_env(request: &Value, required: &RequiredEnv) -> Result<(), String> {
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
pub(super) fn plain_name(name: &str, max: usize) -> bool {
    (1..=max).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
}

pub const MAX_KV: usize = 200;
pub const MAX_TEMPLATES: usize = 200;
pub(super) const MAX_KV_VALUE: usize = 64 * 1024;

/// `API_TOKEN`, `cliente.acme`: what `{{kv.NAME}}` can name.
pub(super) fn valid_kv_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub(super) fn kv_checked(name: &str, value: &str) -> Result<(), String> {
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
    pub(super) fn checked(mut self) -> Result<Template, String> {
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
    pub(super) fn checked(self) -> Result<Book, String> {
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
pub(super) fn write_book(dir: &Path, book: &Book) -> Result<(), String> {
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
pub(super) fn origin(raw: &str) -> Result<String, String> {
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
pub(super) fn route_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.find('/').map(|i| &rest[i..])
}

/// `host:port` of a URL that `origin` gave.
pub(super) fn address_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

pub(super) fn is_loopback(host: &str) -> bool {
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
