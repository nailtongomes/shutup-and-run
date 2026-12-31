//! Files shared by a link (1.9.0, approved by the owner), from the page
//! `/share` or by an agent (`share_tools`): sent through this panel to a
//! server of the owner's, where they wait out of the robots' reach
//! (`crate::robotfiles::sent`), and given by a link of [`super::downloads`].
//!
//! And the other way: `/u/SECRET` takes a file from whoever has it. Made on
//! the page, it is for a person who has something to send to the owner, who
//! finds it on the page. Made by an agent, it is for that agent alone to put
//! a file it has, once, and the answer is the link to give away.
//!
//! No file is kept here: it goes through, as in the other downloads.

use super::downloads::{kept_until, sealed, Asked, Lock, Terms, Thing, DAY, DAYS, MAX_DAYS};
use super::fault::{absent, away, bad, not_now, person, Fault};
use super::*;

const FILE: &str = "web-uploads.json";
const MAX_PLACES: usize = 100;
/// Files one place takes from whoever has its link.
const MAX_FILES: u32 = 50;
/// A file someone sent stays this long, and goes by itself then.
const RECEIVED_DAYS: i64 = 30;
/// An agent's place is for the file it has now.
pub(super) const PLACE_SECS: i64 = 900;
/// One more file while this many are on their way is asked to wait: each
/// holds a connection to a server.
const AT_ONCE: usize = 8;

/// Where a file may be put: what `/u/SECRET` is.
#[derive(Clone, Serialize, Deserialize)]
struct Place {
    id: String,
    sha256: String,
    server: String,
    bound: String,
    /// What the owner calls it, for the owner alone.
    label: String,
    made: i64,
    until: i64,
    most: u32,
    got: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lock: Option<Lock>,
    /// An agent's: what its file is called, and the link to make of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gives: Option<Gives>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Gives {
    by: String,
    name: String,
    terms: Terms,
}

/// A file someone sent to the owner.
#[derive(Clone, Serialize, Deserialize)]
struct Got {
    id: String,
    server: String,
    bound: String,
    /// The place it came by, as it was called then.
    label: String,
    name: String,
    bytes: u64,
    at: i64,
    until: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    places: Vec<Place>,
    #[serde(default)]
    got: Vec<Got>,
}

pub(super) struct Shared {
    kept: Mutex<Kept>,
    coming: tokio::sync::Semaphore,
}

impl Shared {
    pub(super) fn open(dir: &Path) -> Self {
        if monitor::copies::aside_if_damaged(dir, FILE) {
            monitor::copies::note_recovered(dir, FILE, None);
        }
        let kept = std::fs::read(dir.join(FILE)).ok();
        let kept = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            kept: Mutex::new(kept.unwrap_or_default()),
            coming: tokio::sync::Semaphore::new(AT_ONCE),
        }
    }
}

/// A file's name as this panel takes it: no folder, nothing that is not
/// text. What a browser sends is only that; what an agent says may not be.
fn name_of(name: &str) -> Result<String, Fault> {
    let name = name.trim();
    let good = !name.is_empty()
        && name.chars().count() <= 200
        && !name.chars().any(|c| c.is_control() || "/\\".contains(c));
    match good {
        true => Ok(name.to_string()),
        false => Err(bad(
            "the file's name has 1 to 200 characters and no folder, such as report.csv",
        )),
    }
}

/// `/v1/files/sent/ID`, with what is asked of it.
fn route(id: &str, asked: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://x/v1/files/sent/").expect("a fixed URL");
    url.set_path(&format!("/v1/files/sent/{id}"));
    if !asked.is_empty() {
        url.query_pairs_mut().extend_pairs(asked);
    }
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    }
}

/// How much more a server takes, of those that share files.
fn room(health: &Value) -> Option<u64> {
    let files = &health["robot_files"];
    let has = files["sent"]["bytes"].as_u64()?;
    Some(files["limit_bytes"].as_u64()?.saturating_sub(has))
}

impl Web {
    /// The servers that share files, with their room, the most first.
    pub(super) fn sharing(&self) -> Vec<(String, u64)> {
        let names = self.monitor.server_names().into_iter();
        let mut with: Vec<(String, u64)> = names
            .filter_map(|name| {
                let seen = self.monitor.last_reading(&name)?;
                let room = room(&seen.health?).filter(|_| seen.answers)?;
                Some((name, room))
            })
            .collect();
        with.sort_by_key(|(_, room)| std::cmp::Reverse(*room));
        with
    }

    /// The server for a file of `bytes`: the one asked for, or the one with
    /// most room.
    pub(super) fn sharing_on(&self, asked: Option<&str>, bytes: u64) -> Result<String, Fault> {
        let with = self.sharing();
        let asked = asked.filter(|name| !name.trim().is_empty());
        let (name, room) = match asked {
            Some(asked) => {
                if self.monitor.server_identity(asked).is_none() {
                    return Err(absent("no such server"));
                }
                let found = with.into_iter().find(|(name, _)| name == asked);
                found.ok_or_else(|| {
                    person(format!("{asked} does not share files now: it does not answer, is older than 1.9.0, or has robots' files off"))
                })?
            }
            None => with.into_iter().next().ok_or_else(|| {
                person("no server shares files now: one that answers, of 1.9.0 or newer, with robots' files on")
            })?,
        };
        match bytes <= room {
            true => Ok(name),
            false => Err(not_now(format!(
                "{name} has no room for it: {} left for shared files",
                crate::resources::human(room)
            ))),
        }
    }

    /// Sends a file to `server`, to stay until `until`; its id there.
    async fn send_shared(
        &self,
        server: &str,
        name: &str,
        until: i64,
        length: u64,
        body: axum::body::Body,
    ) -> Result<String, Fault> {
        if length > crate::robotfiles::MAX_UPLOAD {
            return Err(Fault::new(
                crate::robotfiles::TOO_LARGE,
                format!(
                    "{} is the most a shared file may have",
                    crate::resources::human(crate::robotfiles::MAX_UPLOAD)
                ),
            ));
        }
        let Ok(_place) = self.shared.coming.try_acquire() else {
            return Err(not_now(
                "other files are on their way: ask again in a minute",
            ));
        };
        let id = random_hex(16)?;
        let path = route(&id, &[("name", name), ("until", &until.to_string())]);
        let sent = self.monitor.send_file(server, &path, length, body).await;
        let (_, said) = super::actions::told(sent).await;
        if said["ok"] == true {
            return Ok(id);
        }
        // Cut on its way, it may be whole over there.
        if said["answer"].is_null() {
            self.end_sent(server, &id).await;
        }
        Err(self.said_no(server, &said["answer"], "did not take the file"))
    }

    /// A server's own refusal, by its code and never its words, which may
    /// name a folder.
    pub(super) fn said_no(&self, server: &str, answer: &Value, what: &str) -> Fault {
        let code = answer["code"].as_str();
        let codes = crate::robotfiles::CODES;
        match code.and_then(|code| codes.into_iter().find(|known| *known == code)) {
            Some(code) => Fault::new(code, format!("{server} {what}")),
            None => away(format!("{server} {what}: it does not answer, or refused")),
        }
    }

    pub(super) async fn sent_file(&self, server: &str, id: &str) -> Response {
        self.monitor.take(server, &route(id, &[]), None).await
    }

    pub(super) async fn keep_sent(&self, server: &str, id: &str, until: i64) -> Result<(), Fault> {
        let body = json!({"until": until});
        let path = route(id, &[]);
        let asked = self
            .monitor
            .call_json(server, reqwest::Method::POST, &path, Some(body));
        match asked.await {
            Ok((200, _)) => Ok(()),
            Ok((_, said)) => Err(self.said_no(server, &said, "did not keep the file")),
            Err(_) => Err(away(format!("{server} does not answer now"))),
        }
    }

    /// Whether the file is not there any more.
    pub(super) async fn end_sent(&self, server: &str, id: &str) -> bool {
        let path = route(id, &[]);
        let asked = self
            .monitor
            .call_json(server, reqwest::Method::DELETE, &path, None);
        match asked.await {
            Ok((200, _)) => true,
            Ok((404, said)) => said["code"] == crate::robotfiles::NOT_FOUND,
            _ => false,
        }
    }

    /// A file and its link, in one go.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn share(
        &self,
        server: &str,
        name: &str,
        terms: Terms,
        by: Option<&str>,
        origin: &str,
        length: u64,
        body: axum::body::Body,
        now: i64,
    ) -> Result<Value, Fault> {
        let name = name_of(name)?;
        self.downloads_have_room()?;
        let until = kept_until(now + terms.days * DAY);
        let id = self.send_shared(server, &name, until, length, body).await?;
        let thing = Thing::Sent {
            id: id.clone(),
            name: name.clone(),
        };
        let made = self.new_download(server, thing, terms, by, origin, now);
        if made.is_err() {
            self.end_sent(server, &id).await;
        }
        let mut said = made?;
        said["server"] = json!(server);
        said["file"] = json!(name);
        said["bytes"] = json!(length);
        Ok(said)
    }

    fn change_shared<T>(&self, change: impl FnOnce(&mut Kept) -> T) -> Result<T, String> {
        let mut kept = self.shared.kept.lock().expect("shared");
        let out = change(&mut kept);
        let text = serde_json::to_string(&*kept).map_err(|e| e.to_string())?;
        write_private(&self.dir, FILE, &text)?;
        Ok(out)
    }

    fn new_place(&self, place: Place) -> Result<(), Fault> {
        let (id, now) = (place.id.clone(), place.made);
        let kept = self.change_shared(|kept| {
            // An agent's leaves at once: nobody asks about it.
            kept.places.retain(|p| {
                let days = if p.gives.is_some() { 0 } else { 7 };
                p.until + days * DAY > now
            });
            let room = kept.places.len() < MAX_PLACES;
            if room {
                kept.places.push(place);
            }
            room
        });
        match kept {
            Ok(true) => Ok(()),
            Ok(false) => Err(not_now(format!(
                "at most {MAX_PLACES} links that receive files: cancel one"
            ))),
            Err(e) => {
                let mut kept = self.shared.kept.lock().expect("shared");
                kept.places.retain(|p| p.id != id);
                Err(e.into())
            }
        }
    }

    /// Where an agent puts one file it has; what comes back is its link.
    pub(super) fn agent_place(
        &self,
        agent: &str,
        server: &str,
        name: &str,
        terms: Terms,
        origin: &str,
        now: i64,
    ) -> Result<String, Fault> {
        let bound = self.monitor.server_identity(server);
        let secret = random_hex(32)?;
        self.new_place(Place {
            id: random_hex(8)?,
            sha256: sealed(&secret, false),
            server: server.into(),
            bound: bound.ok_or_else(|| absent("no such server"))?,
            label: String::new(),
            made: now,
            until: now + PLACE_SECS,
            most: 1,
            got: 0,
            lock: None,
            gives: Some(Gives {
                by: agent.into(),
                name: name_of(name)?,
                terms,
            }),
        })?;
        Ok(format!("{origin}/u/{secret}"))
    }

    fn place_state(&self, place: &Place, now: i64) -> &'static str {
        if place.got >= place.most {
            "used"
        } else if place.until <= now {
            "expired"
        } else if self.monitor.server_identity(&place.server).as_ref() != Some(&place.bound) {
            "moved"
        } else if !self.place_allowed(place, now) {
            "ended"
        } else {
            "live"
        }
    }

    /// An agent's place ends with its key, or with what that may do.
    fn place_allowed(&self, place: &Place, now: i64) -> bool {
        let Some(gives) = &place.gives else {
            return true;
        };
        let agent = self.agent_by_id(&gives.by, now);
        let rights = agent.and_then(|agent| self.rights(&agent, now));
        rights.is_some_and(|rights| rights.acts.share && rights.owner())
    }

    fn place_at(&self, secret: &str) -> Option<Place> {
        let (open, locked) = (sealed(secret, false), sealed(secret, true));
        let kept = self.shared.kept.lock().expect("shared");
        let found = kept.places.iter().find(|p| match p.lock {
            Some(_) => same_hash(&p.sha256, &locked),
            None => same_hash(&p.sha256, &open),
        });
        found.cloned()
    }

    fn shared_public(&self, now: i64) -> Value {
        let (places, got) = {
            let kept = self.shared.kept.lock().expect("shared");
            (kept.places.clone(), kept.got.clone())
        };
        let places: Vec<Value> = places
            .iter()
            .rev()
            .filter(|p| p.gives.is_none())
            .map(|p| {
                json!({"id": p.id, "label": p.label, "server": p.server, "made": p.made,
                    "until": p.until, "files": p.most, "got": p.got,
                    "password": p.lock.is_some(), "state": self.place_state(p, now)})
            })
            .collect();
        let got: Vec<&Got> = got.iter().rev().filter(|g| g.until > now).collect();
        let servers: Vec<Value> = self
            .sharing()
            .into_iter()
            .map(|(name, room)| json!({"name": name, "room": room}))
            .collect();
        json!({
            "ok": true,
            "servers": servers,
            "links": self.downloads_public(now),
            "places": places,
            "got": got,
            "defaults": {"days": DAYS, "downloads": super::downloads::DOWNLOADS},
            "most": {"days": MAX_DAYS, "downloads": super::downloads::MAX_DOWNLOADS,
                "files": MAX_FILES, "bytes": crate::robotfiles::MAX_UPLOAD},
        })
    }
}

// ---------------------------------------------------------------------------
// The administrator's page

pub(super) fn routes() -> Router<Arc<Web>> {
    use axum::routing::{get, post};
    let js = |text: &'static str| {
        get(move |h: HeaderMap| async move { monitor::static_file(&h, JS, text) })
    };
    Router::new()
        .route("/share", get(page))
        .route("/share.js", js(include_str!("../monitor/web/share.js")))
        .route("/api/web/share", get(show))
        .route(
            "/api/web/share/put",
            post(put).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/api/web/share/place", post(place))
        .route("/api/web/share/place/end", post(end_place))
        .route("/api/web/share/got", post(take_got))
        .route("/api/web/share/got/end", post(end_got))
        .route("/upload.js", js(include_str!("../monitor/web/upload.js")))
        .route(
            "/u/{secret}",
            get(place_page)
                .put(receive)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        )
}

async fn page(headers: HeaderMap) -> Html<String> {
    let lang = match crate::hints::lang() {
        crate::hints::Lang::Pt => "pt",
        _ => lang_of(&headers),
    };
    Html(monitor::shell(
        lang,
        "ShuR monitor: shared files",
        "/share.js",
        include_str!("../monitor/web/share.html"),
    ))
}

async fn show(State(web): State<Arc<Web>>) -> Response {
    Json(web.shared_public(crate::status::now_unix())).into_response()
}

/// The size the sender says, and never a guess of it.
fn length_of(headers: &HeaderMap) -> Result<u64, Fault> {
    let length = headers.get(header::CONTENT_LENGTH);
    let length = length.and_then(|v| v.to_str().ok()?.parse().ok());
    length.ok_or_else(|| bad("say the file's size: Content-Length"))
}

/// A password in a header, whose bytes are text a header cannot carry.
fn password_in(headers: &HeaderMap) -> String {
    let sent = headers.get("x-password").and_then(|v| v.to_str().ok());
    let sent = percent_encoding::percent_decode_str(sent.unwrap_or_default());
    sent.decode_utf8_lossy().into_owned()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Put {
    server: Option<String>,
    file: String,
    days: Option<i64>,
    downloads: Option<u32>,
}

/// `POST /api/web/share/put?server=&file=&days=&downloads=`: the body is the
/// file, and the answer its link.
async fn put(
    State(web): State<Arc<Web>>,
    axum::extract::Query(form): axum::extract::Query<Put>,
    headers: HeaderMap,
    request: Request,
) -> Result<Response, Fault> {
    let length = length_of(&headers)?;
    let origin = super::actions::origin(&headers)?;
    let server = web.sharing_on(form.server.as_deref(), length)?;
    let asked = Asked {
        days: form.days,
        downloads: form.downloads,
        password: Some(password_in(&headers)),
    };
    let terms = asked.terms(MAX_DAYS).await?;
    let (body, now) = (request.into_body(), crate::status::now_unix());
    let made = web.share(&server, &form.file, terms, None, &origin, length, body, now);
    let mut said = made.await?;
    said["ok"] = json!(true);
    Ok(Json(said).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceForm {
    server: Option<String>,
    #[serde(default)]
    label: String,
    days: Option<i64>,
    /// How many files it takes.
    files: Option<u32>,
    password: Option<String>,
}

/// A link by which someone sends files to the owner.
async fn place(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<PlaceForm>,
) -> Result<Response, Fault> {
    let label = form.label.trim().to_string();
    if label.chars().count() > 80 || label.chars().any(char::is_control) {
        return Err(bad("the name has at most 80 characters"));
    }
    let most = form.files.unwrap_or(1);
    if !(1..=MAX_FILES).contains(&most) {
        return Err(bad(format!("files is 1 to {MAX_FILES}")));
    }
    let asked = Asked {
        days: form.days,
        downloads: None,
        password: form.password,
    };
    let origin = super::actions::origin(&headers)?;
    let server = web.sharing_on(form.server.as_deref(), 0)?;
    let terms = asked.terms(MAX_DAYS).await?;
    let (days, lock) = (terms.days, terms.lock());
    let (secret, now) = (random_hex(32)?, crate::status::now_unix());
    let bound = web.monitor.server_identity(&server);
    web.new_place(Place {
        id: random_hex(8)?,
        sha256: sealed(&secret, lock.is_some()),
        bound: bound.ok_or_else(|| absent("no such server"))?,
        server,
        label,
        made: now,
        until: now + days * DAY,
        most,
        got: 0,
        lock,
        gives: None,
    })?;
    let link = format!("{origin}/u/{secret}");
    Ok(Json(json!({"ok": true, "link": link, "until": now + days * DAY})).into_response())
}

async fn end_place(
    State(web): State<Arc<Web>>,
    Json(form): Json<JobId>,
) -> Result<Response, Fault> {
    let ended = web.change_shared(|kept| {
        let before = kept.places.len();
        kept.places.retain(|p| p.id != form.id);
        kept.places.len() < before
    })?;
    match ended {
        true => Ok(show(State(web)).await),
        false => Err(absent("no such link")),
    }
}

impl Web {
    fn got(&self, id: &str) -> Result<Got, Fault> {
        let kept = self.shared.kept.lock().expect("shared");
        let found = kept.got.iter().find(|g| g.id == id).cloned();
        let same = |g: &Got| self.monitor.server_identity(&g.server).as_ref() == Some(&g.bound);
        found
            .filter(same)
            .ok_or_else(|| absent("no such file, or its server is another machine now"))
    }

    /// Drops from the list what its server deleted by itself.
    pub(super) fn sweep_got(&self, now: i64) {
        let over = |g: &Got| g.until <= now;
        let any = {
            let kept = self.shared.kept.lock().expect("shared");
            kept.got.iter().any(over)
        };
        if any {
            if let Err(e) = self.change_shared(|kept| kept.got.retain(|g| !over(g))) {
                tracing::warn!("{e}");
            }
        }
    }
}

async fn take_got(State(web): State<Arc<Web>>, Json(form): Json<JobId>) -> Result<Response, Fault> {
    let got = web.got(&form.id)?;
    let mut answer = web.sent_file(&got.server, &got.id).await;
    if answer.headers().contains_key(header::CONTENT_DISPOSITION) {
        super::downloads::named(&mut answer, &got.name);
    }
    Ok(answer)
}

async fn end_got(State(web): State<Arc<Web>>, Json(form): Json<JobId>) -> Result<Response, Fault> {
    let got = web.got(&form.id)?;
    if !web.end_sent(&got.server, &got.id).await {
        return Err(away(format!("{} does not answer now", got.server)));
    }
    web.change_shared(|kept| kept.got.retain(|g| g.id != got.id))?;
    Ok(show(State(web)).await)
}

// ---------------------------------------------------------------------------
// Whoever has the link

fn place_over() -> Response {
    (
        StatusCode::GONE,
        Html(message_page(
            "This link does not take files any more. Ask for another.",
            "Este link não recebe mais arquivos. Peça outro.",
        )),
    )
        .into_response()
}

/// `GET /u/SECRET`: the form.
async fn place_page(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.place_at(&secret) {
        None => web.link_wrong(ip, &headers, now, "upload"),
        // An agent's is for a program: there is nothing to press.
        Some(place) if place.gives.is_some() => (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({"ok": false, "error": "send the file here with PUT, as its body"})),
        )
            .into_response(),
        Some(place) if web.place_state(&place, now) != "live" => place_over(),
        Some(place) => {
            let body = include_str!("../monitor/web/upload.html")
                .replace("{LEFT}", &(place.most - place.got).to_string())
                .replace("{UNTIL}", &place.until.to_string())
                .replace("{LOCKED}", &place.lock.is_some().to_string())
                .replace("{MOST}", &crate::robotfiles::MAX_UPLOAD.to_string());
            let lang = lang_of(&headers);
            Html(monitor::shell(lang, "shutup-and-run", "/upload.js", &body)).into_response()
        }
    }
}

#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    name: String,
}

/// `PUT /u/SECRET?name=`: the body is the file. An agent's place knows the
/// name already.
async fn receive(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    UrlPath(secret): UrlPath<String>,
    axum::extract::Query(named): axum::extract::Query<Named>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let now = crate::status::now_unix();
    let Some(place) = web.place_at(&secret) else {
        return web.link_wrong(ip, &headers, now, "upload");
    };
    let password = password_in(&headers);
    let opened = web.unlocks(&place.lock, &place.id, &password, ip, now);
    if let Err(no) = opened.await {
        return *no;
    }
    let took = web.receive_in(&place, &named.name, &headers, request.into_body(), now);
    match took.await {
        Ok(said) => {
            let who = match &place.gives {
                Some(gives) => format!("agent:{}", gives.by),
                None => format!("upload:{}", place.id),
            };
            web.note_on(ip, &headers, &who, "file_received", Some(&place.server));
            Json(said).into_response()
        }
        Err(fault) => fault.into_response(),
    }
}

impl Web {
    async fn receive_in(
        &self,
        place: &Place,
        name: &str,
        headers: &HeaderMap,
        body: axum::body::Body,
        now: i64,
    ) -> Result<Value, Fault> {
        let over = || not_now("this link does not take files any more");
        if self.place_state(place, now) != "live" {
            return Err(over());
        }
        let length = length_of(headers)?;
        let name = match &place.gives {
            Some(gives) => gives.name.clone(),
            None => name_of(name)?,
        };
        // Its turn is taken first: two at the last one are not both let in.
        let count = |by: i64| {
            self.change_shared(|kept| {
                let one = kept.places.iter_mut().find(|p| p.id == place.id)?;
                if by > 0 && one.got >= one.most {
                    return None;
                }
                one.got = one.got.saturating_add_signed(by as i32);
                Some(())
            })
        };
        count(1)?.ok_or_else(over)?;
        // The turn goes back when the file does not arrive, the sender
        // hanging up included.
        let turn = Turn(Some(&count));
        let said = match &place.gives {
            Some(gives) => {
                let origin = super::actions::origin(headers)?;
                let terms = gives.terms.clone();
                let by = Some(gives.by.as_str());
                let mut said = self
                    .share(&place.server, &name, terms, by, &origin, length, body, now)
                    .await?;
                said["ok"] = json!(true);
                said
            }
            None => {
                let until = now + RECEIVED_DAYS * DAY;
                let id = self
                    .send_shared(&place.server, &name, until, length, body)
                    .await?;
                let got = Got {
                    id,
                    server: place.server.clone(),
                    bound: place.bound.clone(),
                    label: place.label.clone(),
                    name,
                    bytes: length,
                    at: now,
                    until,
                };
                self.change_shared(|kept| kept.got.push(got))?;
                json!({"ok": true, "left": place.most.saturating_sub(place.got + 1)})
            }
        };
        turn.used();
        Ok(said)
    }
}

/// A turn at a place, given back unless it was [`Turn::used`].
struct Turn<'a>(Option<&'a (dyn Fn(i64) -> Result<Option<()>, String> + Sync)>);

impl Turn<'_> {
    fn used(mut self) {
        self.0 = None;
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Some(count) = self.0.take() {
            if let Err(e) = count(-1) {
                tracing::warn!("{e}");
            }
        }
    }
}

#[cfg(test)]
#[path = "shared_tests.rs"]
mod tests;
