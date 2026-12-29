//! Relays of internet sharing: what each one says, their PCs, and a one-line
//! invitation for a new one. The page shows that line once, as it is made; after
//! that only the value's name, as for every other value.

use super::*;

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

/// What a relay last said: its PCs, or why not.
#[derive(Clone, Default)]
pub(super) struct RelaySeen {
    pub(super) checked_at: Option<i64>,
    pub(super) ok_at: Option<i64>,
    pub(super) code: Option<&'static str>,
    pub(super) detail: String,
    pub(super) pcs: Value,
    /// Addresses with many wrong proxy logins in the last hour.
    pub(super) suspects: Value,
    /// The relay's certificate, with TLS: `expires`, `days_left`, `sha256`.
    pub(super) certificate: Value,
    /// The PCs connected at the last answer.
    pub(super) up: std::collections::BTreeSet<String>,
    /// The servers reached through it (`servers` of `GET /pcs`, 0.2.50).
    pub(super) servers: Value,
}

/// The PCs a relay's `GET /pcs` says are connected.
pub(super) fn connected_ids(pcs: &Value) -> std::collections::BTreeSet<String> {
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
pub(super) async fn read_relay(
    relay: &RelayServer,
) -> Result<(Value, Value, Value), (&'static str, String)> {
    read_relay_all(relay)
        .await
        .map(|(pcs, suspects, certificate, _)| (pcs, suspects, certificate))
}

/// `read_relay`, and the servers reached through it (0.2.50; `[]` from an
/// older relay).
pub(super) type RelayAnswer = Result<(Value, Value, Value, Value), (&'static str, String)>;
pub(super) async fn read_relay_owned(relay: RelayServer) -> (RelayServer, RelayAnswer) {
    let answer = read_relay_all(&relay).await;
    (relay, answer)
}

pub(super) async fn read_relay_all(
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
pub(super) async fn ask_relay(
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RelayForm {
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

pub(super) async fn save_relay(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<RelayForm>,
) -> Response {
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

pub(super) async fn remove_relay(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<Named>,
) -> Response {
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
pub(super) struct InviteForm {
    relay: String,
    /// The new PC's id on the relay: `vm-1`, `phone-home`.
    id: String,
    /// PCs of one group share a password, so one login names them all in
    /// order (`vm-1+vm-2`). Empty: the PC is a group of its own.
    #[serde(default)]
    group: String,
}

/// 48 hex digits from the system's random source.
pub(super) fn new_password() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 24];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "no random source".to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The value that holds a group's password: `INTERNET_HOME`.
pub(super) fn group_value(group: &str) -> String {
    format!(
        "INTERNET_{}",
        group.to_ascii_uppercase().replace(['-', '.'], "_")
    )
}

/// The install line of each kind of machine, from the invitation.
pub(super) fn install_lines(join: &str) -> Value {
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
pub(super) async fn invite_pc(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<InviteForm>,
) -> Response {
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
pub(super) struct NewServerForm {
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
    /// Windows: the folder of the scripts it already has (0.3.16).
    #[serde(default)]
    scripts: String,
}

/// The line of a server reached through `relay` (0.2.50): its id, a
/// password, and that id's own token (derived from the operator's,
/// `relay::server_token`, 0.3.1: it joins as this id only, so the line may
/// go to a machine that is not the operator's), with the pin of a
/// self-signed relay.
pub(super) fn reach_line(relay: &RelayServer, id: &str, secret: &str) -> String {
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
pub(super) async fn new_server(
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
    let scripts = match form.windows && !form.scripts.trim().is_empty() {
        true => match crate::local::quotable_folder(&form.scripts) {
            Ok(folder) => format!("$env:SHUTUP_AND_RUN_LOCAL_SCRIPTS = '{folder}'; "),
            Err(e) => return refused(StatusCode::BAD_REQUEST, e),
        },
        false => String::new(),
    };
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
            labels: Vec::new(),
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
                "$env:SHUTUP_AND_RUN_PROFILE = 'server'; $env:SHUTUP_AND_RUN_REACH = '{reach}'; $env:SHUTUP_AND_RUN_API_TOKEN = '{token}'; {allow}{scripts}{desktop}irm {raw}/install.ps1 | iex"
            );
            Json(json!({
                "ok": true,
                "id": id,
                "url": url,
                "lines": match form.windows {
                    // Nothing in it has a quote: words, addresses, hex, a folder.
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
pub(super) struct ForgetForm {
    relay: String,
    id: String,
}

/// Drop a PC from the relay's invited list. Its value stays: other PCs of
/// its group may use it.
pub(super) async fn forget_pc(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ForgetForm>,
) -> Response {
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
pub(super) fn relay_named(monitor: &Monitor, name: &str) -> Result<RelayServer, String> {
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
pub(super) async fn approve_pc(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ForgetForm>,
) -> Response {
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
pub(super) struct EnvForm {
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
pub(super) async fn relay_env(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<EnvForm>,
) -> Response {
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
pub(super) fn real_env(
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
pub(super) async fn suspend_pc(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ForgetForm>,
) -> Response {
    suspension(monitor, form, true).await
}

pub(super) async fn resume_pc(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ForgetForm>,
) -> Response {
    suspension(monitor, form, false).await
}

pub(super) async fn suspension(monitor: Arc<Monitor>, form: ForgetForm, suspend: bool) -> Response {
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
pub(super) struct PublicForm {
    relay: String,
}

/// The public invitation of a relay: the install lines with its address
/// only, no login and no token. A PC that runs one makes its own password
/// and shows on the list as public, for Approve; a relay without
/// `--public` refuses it.
pub(super) async fn public_invite(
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
