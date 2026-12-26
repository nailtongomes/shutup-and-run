//! OAuth 2.1 for `/mcp` (0.4.3, approved by the owner): the way in for an
//! agent that takes no key typed by hand, ChatGPT for one.
//!
//! It adds no account and no permission. The page that opens asks for an
//! agent's key made on `/web`, the owner's or a client's, and what the app
//! gets are tokens that stand for that key: the same rights, read at each
//! call, and gone when the key is rotated, revoked or runs out.
//!
//! The panel is both servers of the specification, on one origin. An app is
//! known by a document at its own address (`client_id` is an `https` URL) or
//! registers itself, which writes nothing here: its `client_id` is what it
//! said, signed. Only public clients with PKCE; no secret, no scope.

use super::mcp::Agent;
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use reqwest::Url;
use ring::hmac;
use sha2::{Digest, Sha256};

const FILE: &str = "web-oauth.json";
/// From the press of Allow to the app's call for its tokens.
const CODE_SECS: i64 = 300;
const ACCESS_SECS: i64 = 3600;
/// Without a refresh in this long, an app connects again.
const IDLE_SECS: i64 = 90 * 86_400;
/// The refresh token of before answers again this long: the app may not
/// have got the answer. Later, someone else has it, and all of it ends.
const AGAIN_SECS: i64 = 120;
/// Of one key; the oldest goes.
const MAX_GRANTS: usize = 10;
const MAX_CODES: usize = 100;
const MAX_REDIRECTS: usize = 10;
const MAX_REDIRECT: usize = 300;
/// An app's document: its size, and how long one is kept.
const DOC_BYTES: usize = 64 * 1024;
const DOC_SECS: i64 = 3600;
const MAX_DOCS: usize = 50;
/// Documents asked for in a minute, in all and by one address: the page is
/// public, and a stranger there must not use up everybody's.
const DOCS_PER_MINUTE: usize = 40;
const DOCS_PER_ADDRESS: usize = 5;
pub(super) const MAX_BODY: usize = 16 * 1024;

/// What an app holds of one key.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    /// The agent's id, and the SHA-256 of the key it had: rotated, this
    /// opens nothing.
    agent: String,
    key: String,
    /// What the app calls itself, and where it took the person back to.
    app: String,
    host: String,
    client: String,
    made: i64,
    /// SHA-256 and end of its access tokens, newest last.
    access: Vec<(String, i64)>,
    /// SHA-256 of the refresh tokens that hold: one, or one more for each
    /// answer the app asked for again.
    refresh: Vec<String>,
    refreshed: i64,
    /// Those before them, used.
    before: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    /// Signs the `client_id` of an app that registered itself.
    sign: String,
    grants: Vec<Grant>,
}

/// Allowed, and not yet taken by the app.
struct Code {
    agent: String,
    key: String,
    app: App,
    client: String,
    redirect: String,
    challenge: String,
    until: i64,
}

#[derive(Clone, Debug, PartialEq)]
struct App {
    name: String,
    redirects: Vec<String>,
}

pub(super) struct Oauth {
    book: Mutex<Book>,
    codes: Mutex<HashMap<String, Code>>,
    docs: Mutex<HashMap<String, (i64, App)>>,
    asked: Mutex<Vec<(IpAddr, i64)>>,
}

impl Oauth {
    /// A file that does not read is put aside: the apps connect again.
    pub(super) fn open(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let mut book = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("web panel: {FILE} unreadable ({e}): apps connect again");
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                Book::default()
            }),
            Err(_) => Book::default(),
        };
        if book.sign.is_empty() {
            // Kept from the first start: an app keeps its `client_id`.
            book.sign = random_hex(32).unwrap_or_default();
            let text = serde_json::to_string(&book).unwrap_or_default();
            if let Err(e) = monitor::write_private(dir, FILE, &text) {
                tracing::warn!("web panel: {FILE} was not written: {e}");
            }
        }
        Self {
            book: Mutex::new(book),
            codes: Default::default(),
            docs: Default::default(),
            asked: Default::default(),
        }
    }

    /// Whether one more document may be fetched for `ip`, and counts it.
    fn may_ask(&self, ip: IpAddr, now: i64) -> bool {
        let ip = counted(ip);
        let mut asked = self.asked.lock().expect("asked");
        asked.retain(|(_, at)| *at + 60 > now);
        let own = asked.iter().filter(|(by, _)| *by == ip).count();
        let may = asked.len() < DOCS_PER_MINUTE && own < DOCS_PER_ADDRESS;
        if may {
            asked.push((ip, now));
        }
        may
    }
}

/// The panel's own address, as the caller reached it: what the app compares.
pub(super) fn origin(headers: &HeaderMap) -> Option<String> {
    let host = header(headers, "x-forwarded-host")
        .or_else(|| header(headers, header::HOST.as_str()))
        .unwrap_or("");
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']');
    if host.is_empty() || !host.chars().all(fits) {
        return None;
    }
    let near = |name: &str| host == name || host.starts_with(&format!("{name}:"));
    let http = near("127.0.0.1") || near("localhost") || near("[::1]");
    Some(format!("{}://{host}", if http { "http" } else { "https" }))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

/// `WWW-Authenticate` of a `401` of `/mcp`: where an app reads how to sign
/// in, and whether what it sent is what is wrong.
pub(super) fn challenge(headers: &HeaderMap, sent: bool) -> String {
    let mut out = String::from("Bearer");
    if let Some(origin) = origin(headers) {
        out += &format!(" resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\"");
        if sent {
            out += ", error=\"invalid_token\"";
        }
    }
    out
}

// ---------------------------------------------------------------------------
// What an app reads first

const NO_ORIGIN: &str = "this panel does not know its own address";

pub(super) async fn resource(headers: HeaderMap) -> Response {
    let Some(origin) = origin(&headers) else {
        return refused(StatusCode::BAD_REQUEST, NO_ORIGIN);
    };
    Json(json!({
        "resource": format!("{origin}/mcp"),
        "resource_name": "shutup-and-run",
        "authorization_servers": [origin],
        "bearer_methods_supported": ["header"],
    }))
    .into_response()
}

pub(super) async fn server(headers: HeaderMap) -> Response {
    let Some(origin) = origin(&headers) else {
        return refused(StatusCode::BAD_REQUEST, NO_ORIGIN);
    };
    Json(json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}/oauth/authorize"),
        "token_endpoint": format!("{origin}/oauth/token"),
        "registration_endpoint": format!("{origin}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

// ---------------------------------------------------------------------------
// The app

fn loopback(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}

/// Where an app may take the person back to: `https`, or this same PC.
fn redirect_url(text: &str) -> Option<Url> {
    if text.len() > MAX_REDIRECT || text.contains(char::is_control) {
        return None;
    }
    let url = Url::parse(text).ok()?;
    let fits = match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => loopback(&url),
        _ => false,
    };
    (fits && url.fragment().is_none() && url.username().is_empty() && url.password().is_none())
        .then_some(url)
}

impl App {
    /// From a document or a registration, both someone else's words.
    fn read(body: &Value) -> Result<Self, String> {
        let redirects: Vec<String> = body["redirect_uris"]
            .as_array()
            .ok_or("redirect_uris is missing")?
            .iter()
            .filter_map(|u| u.as_str().filter(|u| redirect_url(u).is_some()))
            .map(String::from)
            .collect();
        if redirects.is_empty() || redirects.len() > MAX_REDIRECTS {
            return Err(format!(
                "redirect_uris is 1 to {MAX_REDIRECTS} addresses, https or this same PC's"
            ));
        }
        let name = super::mcp::plain(body["client_name"].as_str().unwrap_or(""), 60);
        Ok(Self {
            name: name.trim().to_string(),
            redirects,
        })
    }

    /// The very address it registered; on this same PC, any port, since an
    /// app there takes the one that is free.
    fn returns_to(&self, asked: &str) -> Option<Url> {
        let url = redirect_url(asked)?;
        let same = |kept: &String| {
            kept == asked
                || (loopback(&url)
                    && redirect_url(kept).is_some_and(|mut kept| {
                        kept.scheme() == url.scheme()
                            && kept.set_port(url.port()).is_ok()
                            && kept == url
                    }))
        };
        self.redirects.iter().any(same).then_some(url)
    }
}

const SIGNED: &str = "sarc_";

fn sign(key: &str, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    B64.encode(hmac::sign(&key, body.as_bytes()).as_ref())
}

/// `POST /oauth/register` (RFC 7591): nothing is kept.
pub(super) async fn register(State(web): State<Arc<Web>>, Json(body): Json<Value>) -> Response {
    let app = match App::read(&body) {
        Ok(app) => app,
        Err(e) => return wrong("invalid_redirect_uri", &e),
    };
    let mut said = json!([app.name]);
    for uri in &app.redirects {
        said.as_array_mut().expect("a list").push(json!(uri));
    }
    let said = B64.encode(said.to_string());
    let mark = sign(&web.oauth.book.lock().expect("oauth").sign, &said);
    let answer = json!({
        "client_id": format!("{SIGNED}{said}.{mark}"),
        "client_id_issued_at": crate::status::now_unix(),
        "client_name": app.name,
        "redirect_uris": app.redirects,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    kept_nowhere((StatusCode::CREATED, Json(answer)).into_response())
}

/// The app of a `client_id` this panel signed.
fn registered(key: &str, client: &str) -> Option<App> {
    let (said, mark) = client.strip_prefix(SIGNED)?.split_once('.')?;
    if !same_hash(&sign(key, said), mark) {
        return None;
    }
    let said: Vec<String> = serde_json::from_slice(&B64.decode(said).ok()?).ok()?;
    let (name, redirects) = said.split_first()?;
    Some(App {
        name: name.clone(),
        redirects: redirects.to_vec(),
    })
}

/// An address of an app's document: `https`, a name and not a number, a
/// path, nothing hidden in it.
fn document_url(client: &str) -> Option<Url> {
    let url = Url::parse(client).ok()?;
    let plain = url.scheme() == "https"
        && client.len() <= MAX_REDIRECT
        && url.domain().is_some_and(|d| d.contains('.'))
        && url.port().is_none()
        && url.path().len() > 1
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none();
    (plain && url.as_str() == client).then_some(url)
}

/// Its document, from the Internet and from nowhere else: this panel stands
/// in the owner's network, and whoever opens the page chooses the address.
async fn document(url: &Url) -> Result<Value, String> {
    let host = url.host_str().ok_or("no host")?.to_string();
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 443))
        .await
        .map_err(|_| "its name is not found")?
        .collect();
    if found.is_empty()
        || !found
            .iter()
            .all(|at| crate::internet::is_public(at.ip().to_canonical()))
    {
        return Err("its name is not of the Internet".into());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(&host, &found)
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|_| "no client")?;
    let mut answer = client
        .get(url.clone())
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| "it does not answer")?;
    if answer.status() != reqwest::StatusCode::OK {
        return Err(format!("it answered {}", answer.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(|_| "it was cut")? {
        body.extend_from_slice(&part);
        if body.len() > DOC_BYTES {
            return Err("it is too long".into());
        }
    }
    serde_json::from_slice(&body).map_err(|_| "it is not JSON".into())
}

/// A document says it is of this very address, and what an app must.
fn app_of_document(client: &str, body: &Value) -> Result<App, String> {
    if body["client_id"] != client {
        return Err("it is of another client_id".into());
    }
    let methods = &body["token_endpoint_auth_methods_supported"];
    let only = &body["token_endpoint_auth_method"];
    let public = match methods.as_array() {
        Some(all) => all.iter().any(|m| m == "none"),
        None => only.is_null() || only == "none",
    };
    if !public {
        return Err("the app asks for a sign-in this panel does not have".into());
    }
    let app = App::read(body)?;
    if app.name.is_empty() {
        return Err("client_name is missing".into());
    }
    Ok(app)
}

impl Web {
    async fn app_of(&self, client: &str, ip: IpAddr, now: i64) -> Result<App, String> {
        if client.starts_with(SIGNED) {
            let key = self.oauth.book.lock().expect("oauth").sign.clone();
            return registered(&key, client)
                .ok_or("this app registered on another panel: connect it again".into());
        }
        let url = document_url(client).ok_or("the app's client_id is not one of this panel")?;
        if let Some((at, app)) = self.oauth.docs.lock().expect("docs").get(client) {
            if at + DOC_SECS > now {
                return Ok(app.clone());
            }
        }
        if !self.oauth.may_ask(ip, now) {
            return Err("too many apps ask at once: try again in a minute".into());
        }
        let app = match document(&url).await {
            Ok(body) => app_of_document(client, &body),
            Err(e) => Err(e),
        }
        .map_err(|e| format!("the app's document could not be read: {e}"))?;
        let mut docs = self.oauth.docs.lock().expect("docs");
        docs.retain(|_, (at, _)| *at + DOC_SECS > now);
        if docs.len() < MAX_DOCS {
            docs.insert(client.to_string(), (now, app.clone()));
        }
        Ok(app)
    }

    /// The agent of an access token, while the key it stands for is its own.
    pub(super) fn agent_of_token(&self, hash: &str, now: i64) -> Option<Agent> {
        let (agent, key) = {
            let book = self.oauth.book.lock().expect("oauth");
            let grant = book.grants.iter().find(|g| {
                g.access
                    .iter()
                    .any(|(h, until)| *until > now && same_hash(h, hash))
            })?;
            (grant.agent.clone(), grant.key.clone())
        };
        self.agent_by_id(&agent, now)
            .filter(|a| same_hash(&a.sha256, &key))
    }

    /// Whether it was a token of this panel, run out since: its app comes
    /// back with a new one, and that is no guess to count.
    pub(super) fn token_ran_out(&self, token: &str) -> bool {
        let hash = sha256_hex(token);
        let book = self.oauth.book.lock().expect("oauth");
        book.grants
            .iter()
            .any(|g| g.access.iter().any(|(h, _)| same_hash(h, &hash)))
    }

    /// The apps connected with a key, for `/web`.
    pub(super) fn apps_of(&self, agent: &Agent) -> Vec<Value> {
        let book = self.oauth.book.lock().expect("oauth");
        book.grants
            .iter()
            .filter(|g| g.agent == agent.id && same_hash(&g.key, &agent.sha256))
            .map(|g| json!({"app": g.app, "host": g.host, "made": g.made}))
            .collect()
    }

    /// Changes the grants, on the disk first; what no key stands for goes.
    fn change_grants<T>(
        &self,
        now: i64,
        change: impl FnOnce(&mut Vec<Grant>) -> Result<T, Box<Response>>,
    ) -> Result<T, Box<Response>> {
        let mut book = self.oauth.book.lock().expect("oauth");
        let mut next = book.clone();
        next.grants.retain(|g| {
            g.refreshed + IDLE_SECS > now
                && self
                    .agent_by_id(&g.agent, now)
                    .is_some_and(|a| same_hash(&a.sha256, &g.key))
        });
        let out = change(&mut next.grants);
        let text = serde_json::to_string(&next).unwrap_or_default();
        if let Err(e) = monitor::write_private(&self.dir, FILE, &text) {
            tracing::error!("web panel: {FILE} was not written: {e}");
            return Err(Box::new(token_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "server_error",
            )));
        }
        *book = next;
        out
    }
}

// ---------------------------------------------------------------------------
// The page, where a person allows it

/// What the app sent the person here with.
#[derive(Deserialize)]
struct Asked {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    state: Option<String>,
    resource: Option<String>,
}

pub(super) async fn page(headers: HeaderMap) -> Html<String> {
    Html(monitor::shell(
        lang_of(&headers),
        "shutup-and-run",
        "/oauth.js",
        include_str!("../monitor/web/oauth.html"),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ask {
    /// The page's own query, as the app wrote it.
    query: String,
    /// The agent's key: allow. `None`: only say who asks.
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    deny: bool,
}

/// `POST /api/oauth/ask`, of the page only: who asks, and the answer.
pub(super) async fn ask(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<Ask>,
) -> Response {
    let now = crate::status::now_unix();
    let bad = |why: &str| refused(StatusCode::BAD_REQUEST, why);
    let Some(origin) = origin(&headers) else {
        return bad(NO_ORIGIN);
    };
    let Ok(asked) = serde_urlencoded::from_str::<Asked>(form.query.trim_start_matches('?')) else {
        return bad("this address is not complete: start again from the app");
    };
    let app = match web.app_of(&asked.client_id, ip, now).await {
        Ok(app) => app,
        Err(e) => return bad(&e),
    };
    // Never sent anywhere the app did not say it lives.
    let Some(back) = app.returns_to(&asked.redirect_uri) else {
        return bad("the app asks to go back to an address that is not its own");
    };
    let resource = asked.resource.as_deref().map(|r| r.trim_end_matches('/'));
    if resource.is_some_and(|r| r != origin && r != format!("{origin}/mcp")) {
        return bad("the app asks for another server than this one");
    }
    let challenge = &asked.code_challenge;
    let hashed = challenge.len() == 43 && B64.decode(challenge).is_ok_and(|c| c.len() == 32);
    if asked.response_type != "code" || asked.code_challenge_method != "S256" || !hashed {
        return bad("the app does not sign in as this panel asks (code, PKCE S256)");
    }
    let host = back.host_str().unwrap_or("").to_string();
    let go = |pairs: &[(&str, &str)]| {
        let mut back = back.clone();
        {
            let mut query = back.query_pairs_mut();
            query.extend_pairs(pairs);
            if let Some(state) = &asked.state {
                query.append_pair("state", state);
            }
            query.append_pair("iss", &origin);
        }
        kept_nowhere(Json(json!({"ok": true, "go": back.as_str()})).into_response())
    };
    if form.deny {
        return go(&[("error", "access_denied")]);
    }
    let Some(key) = form.key.as_deref().map(str::trim) else {
        return Json(json!({
            "ok": true,
            "app": app.name,
            // Who says so: an address it holds, or only itself.
            "document": document_url(&asked.client_id).and_then(|u| u.host_str().map(String::from)),
            "host": host,
            "here": loopback(&back),
        }))
        .into_response();
    };
    // A token is not a key: an app does not make another one.
    let agent = web.agent_of_key(key, now);
    let Some(agent) = agent.filter(|a| web.rights(a, now).is_some()) else {
        if let Some(left) = web.waiting(ip, now) {
            if let Some(what) = web.blocked_line(ip, "oauth_blocked") {
                web.note(ip, &headers, "agent", &what);
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, left.to_string())],
                Json(json!({"ok": false, "error": "too many wrong keys from this address: wait"})),
            )
                .into_response();
        }
        web.failed(ip, now);
        web.note(ip, &headers, "agent", "oauth_refused");
        return refused(StatusCode::FORBIDDEN, "not a key of this panel");
    };
    let Ok(code) = random_hex(32) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    {
        let mut codes = web.oauth.codes.lock().expect("codes");
        codes.retain(|_, c| c.until > now);
        if codes.len() >= MAX_CODES {
            return refused(StatusCode::TOO_MANY_REQUESTS, "too many at once: wait");
        }
        codes.insert(
            sha256_hex(&code),
            Code {
                agent: agent.id.clone(),
                key: agent.sha256.clone(),
                app,
                client: asked.client_id.clone(),
                redirect: asked.redirect_uri.clone(),
                challenge: challenge.clone(),
                until: now + CODE_SECS,
            },
        );
    }
    let what = format!("oauth_allowed:{host}");
    web.note(ip, &headers, &format!("agent:{}", agent.id), &what);
    go(&[("code", &code)])
}

// ---------------------------------------------------------------------------
// The tokens

#[derive(Deserialize)]
pub(super) struct TokenForm {
    grant_type: String,
    #[serde(default)]
    client_id: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}

fn wrong(error: &str, why: &str) -> Response {
    let body = json!({"error": error, "error_description": why});
    kept_nowhere((StatusCode::BAD_REQUEST, Json(body)).into_response())
}

fn token_error(status: StatusCode, error: &str) -> Response {
    kept_nowhere((status, Json(json!({"error": error}))).into_response())
}

fn kept_nowhere(mut answer: Response) -> Response {
    let headers = answer.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    answer
}

/// New tokens on a grant, and the answer with them.
fn issue(grant: &mut Grant, now: i64) -> Result<Response, Box<Response>> {
    let none = |_| {
        Box::new(token_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
        ))
    };
    let access = format!("saro_{}", random_hex(32).map_err(none)?);
    let refresh = format!("sarr_{}", random_hex(32).map_err(none)?);
    // The one of before holds until its own end: a call may be on its way.
    grant.access.retain(|(_, until)| *until + ACCESS_SECS > now);
    let old = grant.access.len().saturating_sub(4);
    grant.access.drain(..old);
    grant.access.push((sha256_hex(&access), now + ACCESS_SECS));
    grant.refresh.push(sha256_hex(&refresh));
    grant.refreshed = now;
    let body = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_SECS,
        "refresh_token": refresh,
    });
    Ok(kept_nowhere(Json(body).into_response()))
}

/// `POST /oauth/token`.
pub(super) async fn token(
    State(web): State<Arc<Web>>,
    form: Result<axum::Form<TokenForm>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(axum::Form(form)) = form else {
        return wrong("invalid_request", "a form with grant_type and client_id");
    };
    let done = web.tokens(&form, crate::status::now_unix());
    done.unwrap_or_else(|answer| *answer)
}

impl Web {
    fn tokens(&self, form: &TokenForm, now: i64) -> Result<Response, Box<Response>> {
        let gone = |why: &str| Box::new(wrong("invalid_grant", why));
        match form.grant_type.as_str() {
            "authorization_code" => {
                let given = form.code.as_deref().unwrap_or("");
                // Taken once, right or wrong.
                let code = self
                    .oauth
                    .codes
                    .lock()
                    .expect("codes")
                    .remove(&sha256_hex(given))
                    .filter(|c| c.until > now)
                    .ok_or_else(|| gone("the code ran out or was used"))?;
                let verifier = form.code_verifier.as_deref().unwrap_or("");
                let hash = B64.encode(Sha256::digest(verifier.as_bytes()));
                if code.client != form.client_id
                    || form
                        .redirect_uri
                        .as_ref()
                        .is_some_and(|r| *r != code.redirect)
                    || !same_hash(&hash, &code.challenge)
                {
                    return Err(gone("the code is of another request"));
                }
                self.change_grants(now, |grants| {
                    let mut grant = Grant {
                        agent: code.agent.clone(),
                        key: code.key.clone(),
                        app: code.app.name.clone(),
                        host: redirect_url(&code.redirect)
                            .and_then(|u| u.host_str().map(String::from))
                            .unwrap_or_default(),
                        client: code.client.clone(),
                        made: now,
                        access: Vec::new(),
                        refresh: Vec::new(),
                        refreshed: now,
                        before: Vec::new(),
                    };
                    let answer = issue(&mut grant, now)?;
                    while grants.iter().filter(|g| g.agent == grant.agent).count() >= MAX_GRANTS {
                        let oldest = grants
                            .iter()
                            .enumerate()
                            .filter(|(_, g)| g.agent == grant.agent)
                            .min_by_key(|(_, g)| g.refreshed)
                            .map(|(at, _)| at);
                        grants.remove(oldest.unwrap_or(0));
                    }
                    grants.push(grant);
                    Ok(answer)
                })
            }
            "refresh_token" => {
                let hash = sha256_hex(form.refresh_token.as_deref().unwrap_or(""));
                let has = |list: &[String]| list.iter().any(|h| same_hash(h, &hash));
                let known = |g: &Grant| has(&g.refresh) || has(&g.before);
                // Asked first: a wrong one writes nothing.
                if !self
                    .oauth
                    .book
                    .lock()
                    .expect("oauth")
                    .grants
                    .iter()
                    .any(known)
                {
                    return Err(gone("not a token of this panel: connect again"));
                }
                self.change_grants(now, |grants| {
                    let Some(at) = grants.iter().position(known) else {
                        return Err(gone("the key was rotated or revoked: connect again"));
                    };
                    let grant = &mut grants[at];
                    if grant.client != form.client_id {
                        return Err(gone("the token is of another app"));
                    }
                    let newest = has(&grant.refresh);
                    if !newest && grant.refreshed + AGAIN_SECS <= now {
                        // Used twice: one of the two is not the app.
                        grants.remove(at);
                        return Err(gone("the token was used twice: connect again"));
                    }
                    if newest {
                        grant.before = std::mem::take(&mut grant.refresh);
                    }
                    issue(grant, now)
                })
            }
            _ => Err(Box::new(wrong(
                "unsupported_grant_type",
                "authorization_code or refresh_token",
            ))),
        }
    }
}

#[cfg(test)]
#[path = "oauth_tests.rs"]
mod tests;
