//! Micro apps on the panel (1.5.0, asked for by the owner): one address of
//! the owner's for all of them (`apps.example.com`), a path for each
//! (`/pdf`), and a login of its own where the owner asks for one. The apps
//! run on the Linux servers (`crate::apps`); here is who may enter, and the
//! way there.
//!
//! The address is served by the panel's own port and told by the name in
//! `Host` ([`front`]), before anything of the panel sees the request: no
//! cookie, page or route of the panel is on it, and no app is on the
//! panel's name.
//!
//! What it costs: the apps share one origin in the browser, so a page of
//! one can read what another keeps there. They are the owner's own; what
//! may not sit beside the others needs a name of its own.

use super::*;
use crate::apps::proxy;
use std::collections::BTreeMap;

const FILE: &str = "web-apps.json";
/// Of PBKDF2-HMAC-SHA256: a try costs about a tenth of a second here.
pub(super) const ROUNDS: u32 = 210_000;
/// Logins found right lately: at most this many are kept, in memory only.
const MAX_KNOWN: usize = 1_000;
/// Requests of one app on their way at once (1.7.0), unless the owner says
/// another number: one app with many visitors leaves the panel to the rest.
const AT_ONCE: u32 = 64;
const MOST_AT_ONCE: u32 = 1_000;
/// How long one more waits for a place.
const WAITS: Duration = Duration::from_secs(10);

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Login {
    user: String,
    salt: String,
    hash: String,
    rounds: u32,
}

/// Where a path leads, and who may enter.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Way {
    pub(super) server: String,
    /// None: whoever has the address.
    #[serde(default)]
    pub(super) login: Option<Login>,
    /// The agent's key that made it (1.6.0); none, a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    /// The app's `created_at` where an agent made it: what tells it from
    /// another of the same name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    born: Option<i64>,
    /// Instead of [`AT_ONCE`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at_once: Option<u32>,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub(super) struct Kept {
    /// `apps.example.com`, as `Host` says it. Empty: no address yet.
    #[serde(default)]
    pub(super) host: String,
    #[serde(default)]
    pub(super) apps: BTreeMap<String, Way>,
}

impl Login {
    /// One that came in a file: a check of it costs what one of ours does.
    fn fits(&self) -> bool {
        let hex = |text: &str, least: usize| {
            (least..=128).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
        };
        (1..=64).contains(&self.user.chars().count())
            && !self.user.contains(':')
            && !self.user.chars().any(char::is_control)
            && hex(&self.salt, 16)
            && hex(&self.hash, 64)
            && (100_000..=1_000_000).contains(&self.rounds)
    }
}

impl Way {
    pub(super) fn fits(&self) -> bool {
        !self.server.is_empty()
            && self.login.as_ref().is_none_or(Login::fits)
            && self
                .at_once
                .is_none_or(|most| (1..=MOST_AT_ONCE).contains(&most))
    }
}

/// How many places an app has, and those that are free.
type Places = (u32, Arc<tokio::sync::Semaphore>);
type Tries = HashMap<IpAddr, (u32, i64)>;

pub(super) struct Apps {
    pub(super) kept: Mutex<Kept>,
    /// When each was asked for last (1.8.0): what tells a forgotten one.
    pub(super) visits: super::visits::Visits,
    /// The SHA-256 of an app's name, its login's hash and what a visitor
    /// sent, for those that were right.
    known: Mutex<std::collections::HashSet<String>>,
    /// By app, then by address: wrong tries in the window, and its start.
    wrong: Mutex<HashMap<String, Tries>>,
    /// Two passwords are checked at a time: it is work for the processor,
    /// and anyone may ask for it.
    pub(super) checks: tokio::sync::Semaphore,
    places: Mutex<HashMap<String, Places>>,
    /// Agents change their apps one at a time (`app_tools.rs`).
    pub(super) agents: tokio::sync::Mutex<()>,
}

impl Apps {
    /// One that does not read is put aside: no app has an address until it
    /// is given one again, and none is open by mistake.
    pub(super) fn open(dir: &Path) -> Apps {
        let path = dir.join(FILE);
        let kept = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("web panel: {FILE}: {e}: put aside as {FILE}.bad");
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                Kept::default()
            }),
            Err(_) => Kept::default(),
        };
        Apps {
            kept: Mutex::new(kept),
            visits: super::visits::Visits::open(dir),
            known: Mutex::default(),
            wrong: Mutex::default(),
            checks: tokio::sync::Semaphore::new(2),
            places: Mutex::default(),
            agents: tokio::sync::Mutex::default(),
        }
    }

    fn way(&self, name: &str) -> Option<Way> {
        self.kept.lock().expect("apps").apps.get(name).cloned()
    }

    pub(super) fn host(&self) -> String {
        self.kept.lock().expect("apps").host.clone()
    }

    /// The apps an agent's key made: their names and servers.
    pub(super) fn made_by(&self, agent: &str) -> Vec<(String, String)> {
        let kept = self.kept.lock().expect("apps");
        let mine = kept.apps.iter();
        let mine = mine.filter(|(_, way)| way.by.as_deref() == Some(agent));
        mine.map(|(name, way)| (name.clone(), way.server.clone()))
            .collect()
    }

    /// The server of an app this agent made, and when it was made there.
    pub(super) fn born(&self, agent: &str, name: &str) -> Option<(String, Option<i64>)> {
        let way = self.way(name)?;
        (way.by.as_deref() == Some(agent)).then_some((way.server, way.born))
    }

    /// The user an app asks for.
    pub(super) fn user_of(&self, name: &str) -> Option<String> {
        self.way(name)?.login.map(|login| login.user)
    }

    /// The places of an app. With another number they are new ones: who has
    /// one of before ends with it.
    fn places(&self, name: &str, most: u32) -> Arc<tokio::sync::Semaphore> {
        let mut all = self.places.lock().expect("places");
        let made = || (most, Arc::new(tokio::sync::Semaphore::new(most as usize)));
        let of_it = all.entry(name.to_string()).or_insert_with(made);
        if of_it.0 != most {
            *of_it = made();
        }
        of_it.1.clone()
    }

    pub(super) fn waits(&self, app: &str, ip: IpAddr, now: i64) -> Option<i64> {
        let wrong = self.wrong.lock().expect("wrong");
        let (count, since) = *wrong.get(app)?.get(&counted(ip))?;
        let left = since + FAILURE_WINDOW_SECS - now;
        (count >= MAX_FAILURES && left > 0).then_some(left)
    }

    pub(super) fn was_wrong(&self, app: &str, ip: IpAddr, now: i64) {
        let mut wrong = self.wrong.lock().expect("wrong");
        let of_it = wrong.entry(app.to_string()).or_default();
        make_room(of_it, |(_, since)| *since + FAILURE_WINDOW_SECS > now);
        let one = of_it.entry(counted(ip)).or_insert((0, now));
        if one.1 + FAILURE_WINDOW_SECS <= now {
            *one = (0, now);
        }
        one.0 += 1;
    }
}

pub(super) fn hash_of(password: &str, salt: &str, rounds: u32) -> String {
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(rounds.max(1)).expect("at least one"),
        salt.as_bytes(),
        password.as_bytes(),
        &mut out,
    );
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// The user and password of `Authorization: Basic`.
fn basic(headers: &HeaderMap) -> Option<(String, String)> {
    use base64::Engine;
    let sent = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (kind, text) = sent.split_once(' ')?;
    if !kind.eq_ignore_ascii_case("basic") {
        return None;
    }
    let text = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .ok()?;
    let text = String::from_utf8(text).ok()?;
    let (user, password) = text.split_once(':')?;
    Some((user.to_string(), password.to_string()))
}

/// `host`, or `host:port` where only the first is known.
fn same_host(asked: &str, host: &str) -> bool {
    let name = |text: &str| -> String {
        match text.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name.to_string(),
            _ => text.to_string(),
        }
    };
    asked == host || (!host.contains(':') && name(asked) == host)
}

fn plain(status: StatusCode, en: &str, pt: &str) -> Response {
    let mut answer = (status, format!("{en}\n{pt}\n")).into_response();
    let headers = answer.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    answer
}

/// The apps' address, before the panel's gate: any other name goes on.
pub(super) async fn front(State(web): State<Arc<Web>>, request: Request, next: Next) -> Response {
    let host = web.apps.host();
    if host.is_empty() || !hosts(request.headers()).any(|asked| same_host(&asked, &host)) {
        return next.run(request).await;
    }
    web.visit(&host, request).await
}

impl Web {
    async fn visit(&self, host: &str, request: Request) -> Response {
        let now = crate::status::now_unix();
        let ip = self.client_ip(peer(&request), request.headers());
        let path = request.uri().path();
        let query = request.uri().query();
        let query = query.map(|q| format!("?{q}")).unwrap_or_default();
        let first = path.split('/').nth(1).unwrap_or_default();
        let Some(way) = self.apps.way(first) else {
            // A page that asks for "/style.css" and does not know that it is
            // under a path: the app it came from says where that is.
            let from = came_from(request.headers(), host);
            return match from.filter(|name| self.apps.way(name).is_some()) {
                Some(name) if path.starts_with('/') && !path.starts_with("//") => redirect(
                    StatusCode::TEMPORARY_REDIRECT,
                    format!("/{name}{path}{query}"),
                ),
                _ => plain(StatusCode::NOT_FOUND, "Nothing here.", "Não há nada aqui."),
            };
        };
        if proxy::climbs(path) {
            return plain(
                StatusCode::BAD_REQUEST,
                "Not an address.",
                "Não é um endereço.",
            );
        }
        let name = first.to_string();
        let reads = matches!(*request.method(), Method::GET | Method::HEAD);
        if path.len() == name.len() + 1 && reads {
            return redirect(StatusCode::PERMANENT_REDIRECT, format!("/{name}/{query}"));
        }
        if let Some(login) = &way.login {
            if let Err(answer) = self.enter(&name, login, ip, request.headers(), now).await {
                return *answer;
            }
            // A browser sends the login by itself, from any page: one of
            // another site does not act here with it.
            let site = request.headers().get("sec-fetch-site");
            if !reads && site.is_some_and(|site| site == "cross-site") {
                return plain(
                    StatusCode::FORBIDDEN,
                    "Not from another site.",
                    "Não a partir de outro site.",
                );
            }
        }
        self.apps.visits.saw(&name, now);
        let rest = path[name.len() + 1..].to_string() + &query;
        self.reach(host, &name, &way, ip, &rest, request).await
    }

    /// Lets in who sent the app's user and password.
    async fn enter(
        &self,
        name: &str,
        login: &Login,
        ip: IpAddr,
        headers: &HeaderMap,
        now: i64,
    ) -> Result<(), Box<Response>> {
        let ask = || {
            let mut answer = plain(
                StatusCode::UNAUTHORIZED,
                "A user and a password are asked here.",
                "Aqui é preciso usuário e senha.",
            );
            let realm = format!("Basic realm=\"{name}\", charset=\"UTF-8\"");
            if let Ok(value) = HeaderValue::from_str(&realm) {
                answer.headers_mut().insert(header::WWW_AUTHENTICATE, value);
            }
            Box::new(answer)
        };
        let Some((user, password)) = basic(headers) else {
            return Err(ask());
        };
        let known = sha256_hex(&format!("{name}\n{}\n{user}\n{password}", login.hash));
        if self.apps.known.lock().expect("known").contains(&known) {
            return Ok(());
        }
        let wait = |left: i64| {
            let mut answer = plain(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many wrong tries: wait a few minutes.",
                "Muitas tentativas erradas: espere alguns minutos.",
            );
            answer
                .headers_mut()
                .insert(header::RETRY_AFTER, left.into());
            Box::new(answer)
        };
        if let Some(left) = self.apps.waits(name, ip, now) {
            return Err(wait(left));
        }
        let checked = {
            let _one = self.apps.checks.acquire().await;
            // Tries sent together were counted while this one waited.
            if let Some(left) = self.apps.waits(name, ip, now) {
                return Err(wait(left));
            }
            let (salt, rounds) = (login.salt.clone(), login.rounds);
            tokio::task::spawn_blocking(move || hash_of(&password, &salt, rounds)).await
        };
        let right = checked.is_ok_and(|hash| same_hash(&hash, &login.hash));
        if !right || !same_hash(&sha256_hex(&user), &sha256_hex(&login.user)) {
            self.apps.was_wrong(name, ip, now);
            self.note(ip, headers, &format!("app:{name}"), "app_refused");
            return Err(ask());
        }
        let mut all = self.apps.known.lock().expect("known");
        if all.len() >= MAX_KNOWN {
            all.clear();
        }
        all.insert(known);
        drop(all);
        self.note(ip, headers, &format!("app:{name}"), "app_opened");
        Ok(())
    }

    /// The request to the app's server, and its answer as this address
    /// shows it.
    async fn reach(
        &self,
        host: &str,
        name: &str,
        way: &Way,
        ip: IpAddr,
        rest: &str,
        mut request: Request,
    ) -> Response {
        let away = || {
            let mut answer = plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "This app is not answering now.",
                "Este app não está respondendo agora.",
            );
            answer.headers_mut().insert(header::RETRY_AFTER, 15.into());
            answer
        };
        let too_large = || {
            plain(
                StatusCode::PAYLOAD_TOO_LARGE,
                "This file is larger than the app takes.",
                "Este arquivo é maior do que o app aceita.",
            )
        };
        let places = self.apps.places(name, way.at_once.unwrap_or(AT_ONCE));
        let Ok(Ok(place)) = tokio::time::timeout(WAITS, places.acquire_owned()).await else {
            let mut answer = plain(
                StatusCode::SERVICE_UNAVAILABLE,
                "Too many people here at once: try again in a moment.",
                "Muitos acessos ao mesmo tempo: tente de novo em instantes.",
            );
            answer.headers_mut().insert(header::RETRY_AFTER, 5.into());
            return answer;
        };
        // The server refuses it too, but it closes on what is still being
        // sent, and its answer may be lost with the connection.
        let length = request.headers().get(header::CONTENT_LENGTH);
        let length = length.and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
        if let Some(length) = length.filter(|length| *length > crate::apps::LEAST_UPLOAD) {
            let path = format!("/v1/apps/{name}");
            let app = self.monitor.get_json(&way.server, &path).await;
            let most = app
                .ok()
                .and_then(|(_, app)| app["upload_max_bytes"].as_u64());
            if most.is_some_and(|most| length > most) {
                return too_large();
            }
        }
        // shortcut: one connection a request, upgrade when an app has more
        // than a few people at a time.
        let Some((stream, address, token)) = self.monitor.way_to(&way.server).await else {
            return away();
        };
        let target = format!("/v1/apps/{name}/http{rest}");
        let (Ok(target), Ok(token), Ok(address), Ok(asked), Ok(from), Ok(app)) = (
            target.parse::<axum::http::Uri>(),
            HeaderValue::from_str(&format!("Bearer {token}")),
            HeaderValue::from_str(&address),
            HeaderValue::from_str(host),
            HeaderValue::from_str(&ip.to_string()),
            HeaderValue::from_str(name),
        ) else {
            return away();
        };
        *request.uri_mut() = target;
        *request.version_mut() = axum::http::Version::HTTP_11;
        let headers = request.headers_mut();
        for ours in [proxy::AUTHORIZATION, proxy::FOR, proxy::HOST] {
            headers.remove(ours);
        }
        let theirs = headers.remove(header::AUTHORIZATION);
        // The app's own login, where this address asks for none.
        if let Some(value) = theirs.filter(|_| way.login.is_none()) {
            headers.insert(proxy::AUTHORIZATION, value);
        }
        headers.insert(header::AUTHORIZATION, token);
        headers.insert(header::HOST, address);
        headers.insert(proxy::HOST, asked);
        headers.insert(proxy::FOR, from);
        headers.insert(proxy::FROM_APP, app);
        // An answer that is still being read, or a WebSocket, has its place.
        let stream = proxy::Holding {
            stream,
            _held: place,
        };
        let mut answer = proxy::pass(stream, request).await;
        if answer.headers_mut().remove(proxy::FROM_APP).is_none() {
            // What a server of ours says of itself is not for a visitor.
            return match answer.status() {
                StatusCode::PAYLOAD_TOO_LARGE => too_large(),
                _ => away(),
            };
        }
        under(name, host, answer.headers_mut());
        answer
    }
}

/// The app a page of this address is of, by its `Referer`.
fn came_from(headers: &HeaderMap, host: &str) -> Option<String> {
    let from = headers.get(header::REFERER)?.to_str().ok()?;
    let rest = from.split_once("://")?.1;
    let (asked, path) = rest.split_once('/')?;
    let name = path.split(['/', '?', '#']).next()?;
    same_host(&asked.to_ascii_lowercase(), host).then(|| name.to_string())
}

fn redirect(status: StatusCode, to: String) -> Response {
    match HeaderValue::from_str(&to) {
        Ok(to) => (status, [(header::LOCATION, to)]).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

/// `path` of an app, with the app's own in front when it is not there.
fn below(name: &str, path: &str) -> String {
    let mine = path
        .strip_prefix('/')
        .and_then(|path| path.strip_prefix(name))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']));
    match mine {
        true => path.to_string(),
        false => format!("/{name}{path}"),
    }
}

/// What an app's answer says of its place, put under its path; and what it
/// says for the whole name, taken out: the name is of every app.
fn under(name: &str, host: &str, headers: &mut HeaderMap) {
    for whole in [
        "strict-transport-security",
        "clear-site-data",
        "service-worker-allowed",
        "alt-svc",
    ] {
        headers.remove(whole);
    }
    let to = headers
        .get(header::LOCATION)
        .and_then(|to| to.to_str().ok())
        .map(|to| {
            let own = to
                .split_once("://")
                .and_then(|(_, rest)| {
                    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                    same_host(&rest[..end].to_ascii_lowercase(), host).then(|| &rest[end..])
                })
                .map(|path| match path.starts_with('/') {
                    true => path.to_string(),
                    false => format!("/{path}"),
                });
            match own {
                Some(path) => below(name, &path),
                None if to.starts_with('/') && !to.starts_with("//") => below(name, to),
                None => to.to_string(),
            }
        });
    if let Some(to) = to.and_then(|to| HeaderValue::from_str(&to).ok()) {
        headers.insert(header::LOCATION, to);
    }
    let cookies: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|cookie| HeaderValue::from_str(&cookie_under(name, cookie.to_str().ok()?)).ok())
        .collect();
    headers.remove(header::SET_COOKIE);
    for cookie in cookies {
        headers.append(header::SET_COOKIE, cookie);
    }
}

fn cookie_under(name: &str, cookie: &str) -> String {
    let mut parts = cookie.split(';');
    let mut kept = vec![parts.next().unwrap_or_default().trim().to_string()];
    for part in parts {
        let part = part.trim();
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => {}
            "path" if value.trim().starts_with('/') => {
                let path = below(name, value.trim());
                kept.push(format!("Path={}", path.trim_end_matches('/')));
            }
            "path" => {}
            _ => kept.push(part.to_string()),
        }
    }
    if !kept.iter().any(|part| part.starts_with("Path=")) {
        kept.push(format!("Path=/{name}"));
    }
    kept.join("; ")
}

// ---------------------------------------------------------------------------
// The administrator's side: the page `/apps`

pub(super) fn routes() -> Router<Arc<Web>> {
    use axum::routing::{get, post};
    Router::new()
        .route("/apps", get(page))
        .route(
            "/apps.js",
            get(|h: HeaderMap| async move {
                monitor::static_file(&h, JS, include_str!("../monitor/web/apps.js"))
            }),
        )
        .route("/api/web/apps", get(list).post(create))
        .route("/api/web/apps/host", post(set_host))
        .route("/api/web/apps/account", post(super::code::set_account))
        .route("/api/web/apps/access", post(set_access))
        .route("/api/web/apps/change", post(change))
        .route("/api/web/apps/act", post(act))
        .route("/api/web/apps/newer", get(super::code::newer))
        .route("/api/web/apps/log", get(log))
        .route("/api/web/apps/data", get(data))
}

async fn page(headers: HeaderMap) -> Html<String> {
    let lang = match crate::hints::lang() {
        crate::hints::Lang::Pt => "pt",
        _ => lang_of(&headers),
    };
    Html(monitor::shell(
        lang,
        "ShuR monitor: micro apps",
        "/apps.js",
        include_str!("../monitor/web/apps.html"),
    ))
}

/// Who may enter: `open`, or a user and a password.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AccessForm {
    #[serde(default)]
    pub(super) open: bool,
    #[serde(default)]
    pub(super) user: String,
    /// Empty where there is one: it stays.
    #[serde(default)]
    pub(super) password: String,
    /// Requests at once; without it, as it is.
    #[serde(default)]
    pub(super) at_once: Option<u32>,
}

impl AccessForm {
    fn places(&self) -> Result<Option<u32>, Refusal> {
        match self.at_once {
            Some(most) if !(1..=MOST_AT_ONCE).contains(&most) => {
                Err(bad("at_once", "1 to 1000 requests at the same time"))
            }
            most => Ok(most),
        }
    }
}

/// A status, the page's own text of it (`e_CODE`) and the same in English.
pub(super) type Refusal = (StatusCode, &'static str, String);

fn bad(code: &'static str, why: impl Into<String>) -> Refusal {
    (StatusCode::BAD_REQUEST, code, why.into())
}

fn broke(why: impl ToString) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, "broke", why.to_string())
}

fn taken(name: &str, server: &str) -> Refusal {
    let why = format!("/{name} is taken by an app on {server}");
    (StatusCode::CONFLICT, "taken", why)
}

/// The language the page asked in, its own choice (`core.js`).
fn lang_for(headers: &HeaderMap) -> crate::hints::Lang {
    match lang_of(headers) {
        "pt" => crate::hints::Lang::Pt,
        _ => crate::hints::Lang::En,
    }
}

/// The login asked for, its hash made off the runtime's threads.
async fn login_of(form: &AccessForm, now: Option<&Login>) -> Result<Option<Login>, Refusal> {
    if form.open {
        return Ok(None);
    }
    let user = form.user.trim().to_string();
    let fine = |text: &str| !text.chars().any(char::is_control);
    if user.is_empty() || user.chars().count() > 64 || user.contains(':') || !fine(&user) {
        return Err(bad("user", "the user has 1 to 64 characters, and no \":\""));
    }
    if let (true, Some(now)) = (form.password.is_empty(), now) {
        return Ok(Some(Login {
            user,
            ..now.clone()
        }));
    }
    let password = form.password.clone();
    let length = password.chars().count();
    if !(8..=128).contains(&length) || !fine(&password) {
        return Err(bad("password", "the password has 8 to 128 characters"));
    }
    let salt = random_hex(16).map_err(broke)?;
    let with = salt.clone();
    let hash = tokio::task::spawn_blocking(move || hash_of(&password, &with, ROUNDS)).await;
    Ok(Some(Login {
        user,
        salt,
        hash: hash.map_err(broke)?,
        rounds: ROUNDS,
    }))
}

pub(super) fn no(refusal: Refusal) -> Response {
    let (status, code, why) = refusal;
    (
        status,
        Json(json!({"ok": false, "own": code, "error": why})),
    )
        .into_response()
}

/// A server's answer as the page reads every other one.
fn told(headers: &HeaderMap, answer: Result<(u16, Value), String>) -> Response {
    match answer {
        Ok((status, body)) => {
            let ok = (200..300).contains(&status);
            let code = body["code"].as_str();
            let known = code.filter(|code| crate::apps::CODES.contains(code));
            Json(json!({
                "ok": ok,
                "status": status,
                "error": (!ok).then(|| body["error"].as_str().unwrap_or("refused")),
                "code": code,
                "hint": known.map(|code| crate::hints::hint_in(code, lang_for(headers))),
                "answer": body,
            }))
            .into_response()
        }
        Err(e) => refused(StatusCode::BAD_GATEWAY, e),
    }
}

impl Web {
    /// The apps' name as it is kept. Never one the panel answers by, `own`
    /// or the screens': nobody would reach it any more.
    pub(super) fn host_for(&self, said: &str, own: &[String]) -> Result<String, Refusal> {
        let host = said.trim().trim_end_matches('/').to_ascii_lowercase();
        let host = host
            .strip_prefix("https://")
            .or_else(|| host.strip_prefix("http://"))
            .unwrap_or(&host)
            .to_string();
        let named = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
        if host.len() > 253 || !host.chars().all(named) || host.starts_with(['.', '-', ':']) {
            return Err(bad(
                "host",
                "give a name such as apps.example.com, with no path",
            ));
        }
        let screens = self.screens.as_ref().map(|s| &s.name.host);
        let mut own = own.iter().chain(screens);
        if !host.is_empty() && own.any(|own| same_host(own, &host)) {
            return Err(bad(
                "host_own",
                "this is the panel's own name, or the screens': the apps need another",
            ));
        }
        Ok(host)
    }

    pub(super) fn keep_apps(&self, change: impl FnOnce(&mut Kept)) -> Result<(), Refusal> {
        let mut kept = self.apps.kept.lock().expect("apps");
        let mut next = kept.clone();
        change(&mut next);
        let text = serde_json::to_string_pretty(&next).map_err(broke)?;
        write_private(&self.dir, FILE, &(text + "\n")).map_err(broke)?;
        *kept = next;
        // A login changed or taken away is asked again.
        self.apps.known.lock().expect("known").clear();
        Ok(())
    }

    /// `POST /v1/apps` on a server, and the path that leads there.
    pub(super) async fn create_app(
        &self,
        server: &str,
        mut app: Value,
        access: &AccessForm,
        by: Option<&str>,
    ) -> Result<(u16, Value), Refusal> {
        let name = app["name"].as_str().unwrap_or_default().to_string();
        if !crate::apps::name_ok(&name) {
            return Err(bad(
                "name",
                "the name is 1 to 32 lower case letters, digits and -, and is the app's path",
            ));
        }
        let free = || match self.apps.way(&name) {
            Some(way) => Err(taken(&name, &way.server)),
            None => Ok(()),
        };
        free()?;
        let at_once = access.places()?;
        let login = login_of(access, None).await?;
        self.with_code(server, &mut app, by.is_some()).await?;
        // An app of this name with no path here is the owner's: an agent does
        // not get to it by asking for the same name.
        if by.is_some() {
            let path = format!("/v1/apps/{name}");
            match self.monitor.get_json(server, &path).await {
                Ok((404, _)) => {}
                Ok(_) => return Err(taken(&name, server)),
                Err(e) => return Err((StatusCode::BAD_GATEWAY, "unread", e)),
            }
        }
        // Kept before it is asked for: one whose answer is lost still counts,
        // and nobody else took the path meanwhile.
        let way = Way {
            server: server.to_string(),
            login,
            by: by.map(String::from),
            born: None,
            at_once,
        };
        let mut other = None;
        self.keep_apps(|kept| match kept.apps.get(&name) {
            Some(there) => other = Some(there.server.clone()),
            None => {
                kept.apps.insert(name.clone(), way.clone());
            }
        })?;
        if let Some(there) = other {
            return Err(taken(&name, &there));
        }
        let post = reqwest::Method::POST;
        let made = match self
            .monitor
            .call_json(server, post, "/v1/apps", Some(app))
            .await
        {
            Ok(made) => made,
            // It may be there: only a look says. If not, the path stays, to
            // be freed by who removes it.
            Err(e) => match self
                .monitor
                .get_json(server, &format!("/v1/apps/{name}"))
                .await
            {
                Ok((200, app)) => (202, app),
                _ => return Err((StatusCode::BAD_GATEWAY, "unread", e)),
            },
        };
        if !(200..300).contains(&made.0) {
            self.forget_way(&name, server)?;
        } else if let (Some(_), Some(born)) = (by, made.1["created_at"].as_i64()) {
            self.keep_apps(|kept| {
                kept.apps.entry(name.clone()).or_insert(way).born = Some(born);
            })?;
        }
        Ok(made)
    }

    /// The path of an app that is gone from its server.
    pub(super) fn forget_way(&self, name: &str, server: &str) -> Result<(), Refusal> {
        match self.apps.way(name) {
            Some(way) if way.server == server => {
                self.apps.visits.forget(name);
                self.keep_apps(|kept| {
                    kept.apps.remove(name);
                })
            }
            _ => Ok(()),
        }
    }
}

/// Every app of every Linux server, with its path and who may enter.
async fn list(State(web): State<Arc<Web>>, headers: HeaderMap) -> Response {
    let state = web.monitor.alert_state();
    let all: Vec<Value> = state["servers"].as_array().cloned().unwrap_or_default();
    let linux = all.iter().filter(|s| {
        let os = s["health"]["os"].as_str();
        s["health"].is_object() && os != Some("windows")
    });
    let read = futures_util::future::join_all(linux.map(|s| {
        let web = web.clone();
        async move {
            let name = s["name"].as_str().unwrap_or_default().to_string();
            // One before 1.5.0 says nothing of apps.
            let has = s["health"]["apps"].is_object();
            let answer = match has {
                true => web.monitor.get_json(&name, "/v1/apps").await.ok(),
                false => None,
            };
            let answer = answer.filter(|(status, _)| *status == 200);
            (name, has, answer.map(|(_, body)| body))
        }
    }))
    .await;
    let mut kept = web.apps.kept.lock().expect("apps").clone();
    let app_at = |server: &str, app: &str| {
        let body = read.iter().find(|(name, ..)| name == server);
        body.and_then(|(_, _, body)| body.as_ref())
            .and_then(|body| body["apps"].as_array())
            .and_then(|apps| apps.iter().find(|a| a["name"] == app))
    };
    let there = |server: &str, app: &str| app_at(server, app).is_some();
    // A server that got another name here takes its paths with it.
    let names = web.monitor.server_names();
    let mut moved = Vec::new();
    for (app, way) in kept.apps.iter_mut() {
        if names.contains(&way.server) {
            continue;
        }
        let mut now = read.iter().filter(|(server, ..)| there(server, app));
        if let (Some((server, ..)), None) = (now.next(), now.next()) {
            way.server = server.clone();
            // An agent's goes on being its own only if it is the same app.
            let born = app_at(server, app).and_then(|app| app["created_at"].as_i64());
            if born.is_none() || way.born != born {
                way.by = None;
            }
            moved.push((app.clone(), way.clone()));
        }
    }
    if !moved.is_empty() {
        let _ = web.keep_apps(|kept| {
            for (app, way) in moved {
                if kept.apps.contains_key(&app) {
                    kept.apps.insert(app, way);
                }
            }
        });
    }
    let mut apps = Vec::new();
    for (server, _, body) in &read {
        for app in body.iter().flat_map(|b| b["apps"].as_array()).flatten() {
            let mut app = app.clone();
            let name = app["name"].as_str().unwrap_or_default();
            let way = kept.apps.get(name).filter(|way| way.server == *server);
            let visited = way.and_then(|_| web.apps.visits.last(name));
            app["visited_at"] = json!(visited);
            app["published"] = json!(way.is_some());
            app["by"] = json!(way
                .and_then(|w| w.by.as_deref())
                .map(|id| web.agent_label(id)));
            app["user"] = json!(way.and_then(|w| w.login.as_ref()).map(|l| l.user.clone()));
            app["at_once"] = json!(way.map(|w| w.at_once.unwrap_or(AT_ONCE)));
            app["server"] = json!(server);
            if let Some(code) = app["note"]["code"].as_str() {
                app["note"]["hint"] = json!(crate::hints::hint_in(code, lang_for(&headers)));
            }
            apps.push(app);
        }
    }
    // A path whose app is not where it was: gone, or its server not read.
    let lost: Vec<Value> = kept
        .apps
        .iter()
        .filter(|(app, way)| !there(&way.server, app))
        .map(|(app, way)| {
            let answered = read
                .iter()
                .any(|(name, _, body)| *name == way.server && body.is_some());
            json!({"name": app, "server": way.server,
                "gone": answered || !names.contains(&way.server)})
        })
        .collect();
    let mut removed = Vec::new();
    for (server, _, body) in &read {
        for app in body.iter().flat_map(|b| b["removed"].as_array()).flatten() {
            let mut app = app.clone();
            app["server"] = json!(server);
            removed.push(app);
        }
    }
    let servers: Vec<Value> = read
        .iter()
        .map(|(name, has, body)| {
            let body = body.clone().unwrap_or(Value::Null);
            json!({"name": name, "updated": has, "on": body["on"], "most_on": body["most_on"],
                "cpus": body["cpus"], "defaults": body["defaults"], "takes_code": body["takes_code"]})
        })
        .collect();
    Json(
        json!({"ok": true, "host": kept.host, "apps": apps, "removed": removed, "lost": lost, "servers": servers,
        "accounts": web.code.shown(), "visits_since": web.apps.visits.since()}),
    )
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostForm {
    /// Empty: the apps have no address any more.
    host: String,
}

async fn set_host(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<HostForm>,
) -> Response {
    let own: Vec<String> = hosts(&headers).collect();
    let host = match web.host_for(&form.host, &own) {
        Ok(host) => host,
        Err(refusal) => return no(refusal),
    };
    match web.keep_apps(|kept| kept.host = host.clone()) {
        Ok(()) => Json(json!({"ok": true, "host": host})).into_response(),
        Err(refusal) => no(refusal),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateForm {
    server: String,
    app: Value,
    access: AccessForm,
}

async fn create(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<CreateForm>,
) -> Response {
    match web
        .create_app(&form.server, form.app, &form.access, None)
        .await
    {
        Ok(made) => told(&headers, Ok(made)),
        Err(refusal) => no(refusal),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetAccessForm {
    server: String,
    name: String,
    access: AccessForm,
}

/// Who may enter an app; one that had no path here gets it.
async fn set_access(State(web): State<Arc<Web>>, Json(form): Json<SetAccessForm>) -> Response {
    let SetAccessForm {
        server,
        name,
        access,
    } = form;
    if !crate::apps::name_ok(&name) || !web.monitor.server_names().contains(&server) {
        return refused(StatusCode::NOT_FOUND, "no such app");
    }
    let now = web.apps.way(&name);
    if let Some(way) = now.as_ref().filter(|way| way.server != server) {
        return no(taken(&name, &way.server));
    }
    let at_once = match access.places() {
        Ok(most) => most,
        Err(refusal) => return no(refusal),
    };
    let login = login_of(&access, now.as_ref().and_then(|way| way.login.as_ref())).await;
    let kept = login.and_then(|login| {
        web.keep_apps(|kept| {
            // Whose it is stays as it is now, not as it was before the wait.
            let now = kept.apps.get(&name);
            let (by, born) = now.map_or((None, None), |way| (way.by.clone(), way.born));
            let way = Way {
                server,
                login,
                by,
                born,
                at_once: at_once.or(now.and_then(|way| way.at_once)),
            };
            kept.apps.insert(name, way);
        })
    });
    match kept {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(refusal) => no(refusal),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeForm {
    server: String,
    name: String,
    change: Value,
}

async fn change(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<ChangeForm>,
) -> Response {
    if !crate::apps::name_ok(&form.name) {
        return refused(StatusCode::NOT_FOUND, "no such app");
    }
    let mut change = form.change;
    if let Err(refusal) = web.with_code(&form.server, &mut change, false).await {
        return no(refusal);
    }
    let path = format!("/v1/apps/{}", form.name);
    let method = reqwest::Method::PATCH;
    let answer = web
        .monitor
        .call_json(&form.server, method, &path, Some(change));
    told(&headers, answer.await)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Act {
    Start,
    Stop,
    Restart,
    /// To the version before (1.8.0).
    Back,
    Remove,
    /// Only the path: the app is gone from its server.
    Forget,
    /// Of one removed in the last days (1.7.0), by its `id`: back, or gone
    /// for good.
    Restore,
    End,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActForm {
    server: String,
    name: String,
    act: Act,
    #[serde(default)]
    id: String,
}

async fn act(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<ActForm>,
) -> Response {
    let ActForm {
        server,
        name,
        act,
        id,
    } = form;
    let of_it = |rest: &str| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    let id_ok = || {
        let rest = id
            .strip_prefix(&name)
            .and_then(|rest| rest.strip_prefix('.'));
        rest.is_some_and(of_it)
    };
    if !crate::apps::name_ok(&name) || (matches!(act, Act::Restore | Act::End) && !id_ok()) {
        return refused(StatusCode::NOT_FOUND, "no such app");
    }
    use reqwest::Method as M;
    let path = |what: &str| format!("/v1/apps/{name}{what}");
    let (method, path) = match act {
        Act::Start => (M::POST, path("/start")),
        Act::Stop => (M::POST, path("/stop")),
        Act::Restart => (M::POST, path("/restart")),
        Act::Back => (M::POST, path("/back")),
        Act::Remove | Act::Forget => (M::DELETE, path("")),
        Act::Restore => (M::POST, format!("/v1/removed-apps/{id}")),
        Act::End => (M::DELETE, format!("/v1/removed-apps/{id}")),
    };
    let answer = match act {
        Act::Forget => Ok((200, Value::Null)),
        _ => web.monitor.call_json(&server, method, &path, None).await,
    };
    let ends = matches!(act, Act::Remove | Act::Forget);
    let done = matches!(answer, Ok((status, _)) if (200..300).contains(&status) || status == 404);
    if ends && done {
        if let Err(refusal) = web.forget_way(&name, &server) {
            return no(refusal);
        }
    }
    told(&headers, answer)
}

#[derive(Deserialize)]
struct Which {
    server: String,
    name: String,
}

async fn log(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Query(which): Query<Which>,
) -> Response {
    if !crate::apps::name_ok(&which.name) {
        return refused(StatusCode::NOT_FOUND, "no such app");
    }
    let path = format!("/v1/apps/{}/log", which.name);
    told(&headers, web.monitor.get_json(&which.server, &path).await)
}

async fn data(State(web): State<Arc<Web>>, Query(which): Query<Which>) -> Response {
    if !crate::apps::name_ok(&which.name) {
        return refused(StatusCode::NOT_FOUND, "no such app");
    }
    let path = format!("/v1/apps/{}/data", which.name);
    let mut answer = web.monitor.take(&which.server, &path, None).await;
    let named = format!("attachment; filename=\"{}.zip\"", which.name);
    if let (true, Ok(value)) = (
        answer.headers().contains_key(header::CONTENT_DISPOSITION),
        HeaderValue::from_str(&named),
    ) {
        answer
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    answer
}

#[cfg(test)]
#[path = "apps_tests.rs"]
mod tests;
