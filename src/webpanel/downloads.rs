//! A link for one file (1.2.0, approved by the owner): of a robot's folder,
//! that folder itself as a zip, or a file sent to be shared (1.9.0,
//! `shared`). It works for some days and some downloads, may ask for a
//! password, and is cancelled at any moment.
//!
//! `/d/SECRET` is a page with a button and says nothing of the file, where a
//! chat app's preview reads. The button gets an address of its own for two
//! minutes, which the browser downloads as any other file, whatever its
//! size. A download counts when the server gave the file; the browser may
//! ask for the same one again within those minutes, as a phone's download
//! manager does. The file is given as it is at that moment, passes through
//! and is kept nowhere here.
//!
//! Never of the shared folder. An agent makes one with `Acts::share` only.

use super::fault::{absent, bad, not_now, Fault};
use super::*;

const FILE: &str = "web-downloads.json";
const MAX_LINKS: usize = 200;
pub(super) const MAX_DOWNLOADS: u32 = 100;
pub(super) const MAX_DAYS: i64 = 30;
/// With nothing said of them.
pub(super) const DOWNLOADS: u32 = 3;
pub(super) const DAYS: i64 = 7;
pub(super) const DAY: i64 = 86_400;
/// A link that is over stays on the list this long, to be asked about.
const KEPT_SECS: i64 = 7 * DAY;
pub(super) const TICKET_SECS: i64 = 120;
/// How often the address of one download gives its file.
const TICKET_USES: u32 = 3;

/// A link's password, as its hash.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Lock {
    salt: String,
    hash: String,
    rounds: u32,
}

impl Lock {
    async fn new(password: String) -> Result<Self, Fault> {
        let length = password.chars().count();
        if !(4..=128).contains(&length) || password.chars().any(char::is_control) {
            return Err(bad("the password has 4 to 128 characters"));
        }
        let (salt, rounds) = (random_hex(16)?, super::apps::ROUNDS);
        let with = salt.clone();
        let hash = tokio::task::spawn_blocking(move || {
            super::apps::hash_of(password.trim(), &with, rounds)
        });
        let hash = hash.await.map_err(|e| e.to_string())?;
        Ok(Self { salt, hash, rounds })
    }
}

/// How a link's secret is kept. One with a password is kept another way: a
/// panel of before 1.9.0 does not know of it, and must not open it without.
pub(super) fn sealed(secret: &str, locked: bool) -> String {
    match locked {
        true => sha256_hex(&format!("locked:{secret}")),
        false => sha256_hex(secret),
    }
}

/// How long, how often and with what password: all of it may be left out.
#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Asked {
    pub(super) days: Option<i64>,
    pub(super) downloads: Option<u32>,
    /// Empty is none.
    pub(super) password: Option<String>,
}

/// [`Asked`], checked.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Terms {
    pub(super) days: i64,
    downloads: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lock: Option<Lock>,
}

impl Terms {
    pub(super) fn lock(&self) -> Option<Lock> {
        self.lock.clone()
    }
}

impl Asked {
    pub(super) async fn terms(self, most_days: i64) -> Result<Terms, Fault> {
        let days = self.days.unwrap_or(DAYS);
        if !(1..=most_days).contains(&days) {
            return Err(bad(format!("days is 1 to {most_days}")));
        }
        let downloads = self.downloads.unwrap_or(DOWNLOADS);
        if !(1..=MAX_DOWNLOADS).contains(&downloads) {
            return Err(bad(format!("downloads is 1 to {MAX_DOWNLOADS}")));
        }
        let password = self.password.filter(|text| !text.trim().is_empty());
        let lock = match password {
            Some(password) => Some(Lock::new(password).await?),
            None => None,
        };
        Ok(Terms {
            days,
            downloads,
            lock,
        })
    }
}

/// What a link gives.
#[derive(Clone)]
pub(super) enum Thing {
    /// A robot's file, or with `zip` a folder of it; no path, all of it.
    Robot {
        robot: String,
        path: String,
        zip: bool,
    },
    /// A file sent to be shared: its id on the server, and its name.
    Sent { id: String, name: String },
}

#[derive(Clone, Serialize, Deserialize)]
struct Link {
    id: String,
    sha256: String,
    server: String,
    /// The server's address and token: another machine under that name does
    /// not answer for it.
    bound: String,
    /// Empty: a file sent to be shared.
    robot: String,
    path: String,
    made: i64,
    until: i64,
    most: u32,
    taken: u32,
    last: Option<i64>,
    // 1.9.0, each written only when there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    zip: bool,
    /// The file's id on its server: deleted there when the link is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lock: Option<Lock>,
    /// The agent's key that made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    /// Cancelled, with its file still on a server that did not answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    ended: bool,
    /// Its file is deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    gone: bool,
}

impl Link {
    /// What the download is called.
    fn file(&self) -> String {
        let last = self.path.rsplit('/').next().unwrap_or_default();
        let last = if last.is_empty() { &self.robot } else { last };
        match self.zip {
            true => format!("{last}.zip"),
            false => last.to_string(),
        }
    }
}

struct Ticket {
    sha256: String,
    link: String,
    until: i64,
    uses: u32,
}

#[derive(Default)]
pub(super) struct Downloads {
    links: Mutex<Vec<Link>>,
    tickets: Mutex<Vec<Ticket>>,
}

impl Downloads {
    /// Damaged, it opens with no link: none is let in by mistake.
    pub(super) fn open(dir: &Path) -> Self {
        if monitor::copies::aside_if_damaged(dir, FILE) {
            monitor::copies::note_recovered(dir, FILE, None);
        }
        let kept = std::fs::read(dir.join(FILE)).ok();
        let kept = kept.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            links: Mutex::new(kept.unwrap_or_default()),
            tickets: Mutex::default(),
        }
    }
}

/// A sent file waits this long after its link is over, for who says that it
/// ended before they could: the owner may still extend it. An hour under a
/// day, so that the longest link still fits in what a server takes, however
/// its clock is.
const WAITS_SECS: i64 = 23 * 3600;

/// For how long the server keeps a file whose link ends at `until`.
pub(super) fn kept_until(until: i64) -> i64 {
    until + WAITS_SECS
}

impl Web {
    /// `live`, or why it is over.
    fn download_state(&self, link: &Link, now: i64) -> &'static str {
        if link.gone {
            "gone"
        } else if link.taken >= link.most {
            "used"
        } else if link.until <= now {
            "expired"
        } else if self.monitor.server_identity(&link.server).as_ref() != Some(&link.bound) {
            "moved"
        } else {
            "live"
        }
    }

    fn change_downloads<T>(&self, change: impl FnOnce(&mut Vec<Link>) -> T) -> Result<T, String> {
        let mut links = self.downloads.links.lock().expect("downloads");
        let out = change(&mut links);
        let text = serde_json::to_string(&*links).map_err(|e| e.to_string())?;
        write_private(&self.dir, FILE, &text)?;
        Ok(out)
    }

    fn download_at(&self, secret: &str) -> Option<Link> {
        let (open, locked) = (sealed(secret, false), sealed(secret, true));
        let links = self.downloads.links.lock().expect("downloads");
        let mut live = links.iter().filter(|l| !l.ended);
        let found = live.find(|l| match l.lock {
            Some(_) => same_hash(&l.sha256, &locked),
            None => same_hash(&l.sha256, &open),
        });
        found.cloned()
    }

    fn download_row(&self, l: &Link, now: i64) -> Value {
        json!({"id": l.id, "server": l.server, "robot": l.robot, "path": l.path,
            "made": l.made, "until": l.until, "downloads": l.most, "taken": l.taken,
            "last": l.last, "state": self.download_state(l, now),
            "zip": l.zip, "sent": l.sent.is_some(), "password": l.lock.is_some(),
            "by": l.by.as_deref().map(|id| self.agent_label(id))})
    }

    pub(super) fn downloads_public(&self, now: i64) -> Vec<Value> {
        let links = self.downloads.links.lock().expect("downloads").clone();
        let shown = links.iter().rev().filter(|l| !l.ended);
        shown.map(|l| self.download_row(l, now)).collect()
    }

    /// Those one agent made.
    pub(super) fn downloads_of(&self, agent: &str, now: i64) -> Vec<Value> {
        let links = self.downloads.links.lock().expect("downloads").clone();
        let mine = links.iter().rev().filter(|l| !l.ended);
        mine.filter(|l| l.by.as_deref() == Some(agent))
            .map(|l| self.download_row(l, now))
            .collect()
    }

    /// Whether one more has a place, before a file is sent for it.
    pub(super) fn downloads_have_room(&self) -> Result<(), Fault> {
        let links = self.downloads.links.lock().expect("downloads");
        let now = crate::status::now_unix();
        let left = links.iter().filter(|l| !old(l, now)).count();
        match left < MAX_LINKS {
            true => Ok(()),
            false => Err(not_now(format!("at most {MAX_LINKS} links: cancel one"))),
        }
    }

    /// A new link, shown this once: only its hash is kept.
    pub(super) fn new_download(
        &self,
        server: &str,
        thing: Thing,
        terms: Terms,
        by: Option<&str>,
        origin: &str,
        now: i64,
    ) -> Result<Value, Fault> {
        let bound = self.monitor.server_identity(server);
        let bound = bound.ok_or_else(|| absent("no such server"))?;
        self.downloads_have_room()?;
        let (id, secret) = (random_hex(8)?, random_hex(32)?);
        let (robot, path, zip, sent) = match thing {
            Thing::Robot { robot, path, zip } => (robot, path, zip, None),
            Thing::Sent { id, name } => (String::new(), name, false, Some(id)),
        };
        let link = Link {
            id: id.clone(),
            sha256: sealed(&secret, terms.lock.is_some()),
            server: server.into(),
            bound,
            robot,
            path,
            made: now,
            until: now + terms.days * DAY,
            most: terms.downloads,
            taken: 0,
            last: None,
            zip,
            sent,
            lock: terms.lock,
            by: by.map(str::to_string),
            ended: false,
            gone: false,
        };
        let row = self.download_row(&link, now);
        let kept = self.change_downloads(|links| {
            links.retain(|l| !old(l, now));
            links.push(link);
        });
        if let Err(e) = kept {
            // Not on the disk: it would not outlive a restart.
            let mut links = self.downloads.links.lock().expect("downloads");
            links.retain(|l| l.id != id);
            return Err(e.into());
        }
        let mut said = json!({"id": id, "link": format!("{origin}/d/{secret}")});
        for key in ["until", "downloads", "password"] {
            said[key] = row[key].clone();
        }
        Ok(said)
    }

    /// Cancelled: it opens nothing from now on, and leaves the list. The file
    /// sent for it goes too, now or when its server answers.
    pub(super) async fn end_download(&self, id: &str, by: Option<&str>) -> Result<(), Fault> {
        let mut found = false;
        let kept = self.change_downloads(|links| {
            links.retain_mut(|l| {
                if l.id != id || l.ended || (by.is_some() && l.by.as_deref() != by) {
                    return true;
                }
                found = true;
                l.ended = true;
                l.sent.is_some() && !l.gone
            });
        });
        if !found {
            return Err(absent("no such link"));
        }
        // Off in memory; the file has it until the next change is written.
        kept?;
        self.sweep_downloads(crate::status::now_unix()).await;
        Ok(())
    }

    /// `days` more from now, and `downloads` more when said.
    pub(super) async fn extend_download(
        &self,
        id: &str,
        by: Option<&str>,
        days: i64,
        downloads: u32,
        now: i64,
    ) -> Result<Value, Fault> {
        let link = {
            let links = self.downloads.links.lock().expect("downloads");
            let mut mine = links.iter().filter(|l| !l.ended);
            let found = mine.find(|l| l.id == id && (by.is_none() || l.by.as_deref() == by));
            found.cloned().ok_or_else(|| absent("no such link"))?
        };
        let most = match downloads {
            0 => link.most,
            more => (link.taken + more).max(link.most),
        };
        if most > link.taken + MAX_DOWNLOADS {
            return Err(bad(format!("downloads is at most {MAX_DOWNLOADS}")));
        }
        match self.download_state(&link, now) {
            "gone" => return Err(not_now("its file was deleted: share it again")),
            "moved" => return Err(not_now("its server is another machine now")),
            _ if most <= link.taken => {
                return Err(bad("its downloads are used up: say how many more"))
            }
            _ => {}
        }
        let until = link.until.max(now + days * DAY);
        if let Some(sent) = &link.sent {
            self.keep_sent(&link.server, sent, kept_until(until))
                .await?;
        }
        let row = self.change_downloads(|links| {
            let link = links.iter_mut().find(|l| l.id == id && !l.ended)?;
            (link.until, link.most) = (until, most);
            Some(link.clone())
        })?;
        let row = row.ok_or_else(|| absent("no such link"))?;
        Ok(self.download_row(&row, now))
    }

    /// Deletes the files whose links are over. One whose server does not
    /// answer is tried again; that server deletes it at its time anyway.
    pub(super) async fn sweep_downloads(&self, now: i64) {
        let over: Vec<Link> = {
            let links = self.downloads.links.lock().expect("downloads");
            let over = links.iter().filter(|l| {
                let used = l.taken >= l.most && l.last.unwrap_or(l.made) + WAITS_SECS < now;
                l.sent.is_some() && !l.gone && (l.ended || used || kept_until(l.until) < now)
            });
            over.cloned().collect()
        };
        for link in over {
            let sent = link.sent.as_deref().unwrap_or_default();
            let same = self.monitor.server_identity(&link.server).as_ref() == Some(&link.bound);
            let ended = same && self.end_sent(&link.server, sent).await;
            // Past its own end its server deleted it by itself.
            if !ended && kept_until(link.until) >= now {
                continue;
            }
            let kept = self.change_downloads(|links| {
                links.retain_mut(|l| {
                    if l.id == link.id {
                        l.gone = true;
                    }
                    !(l.gone && l.ended)
                });
            });
            if let Err(e) = kept {
                tracing::warn!("{e}");
            }
        }
    }

    /// The link a ticket is for, once more; `None` when it is over.
    fn use_ticket(&self, ticket: &str, link: &str, now: i64) -> Option<bool> {
        let hash = sha256_hex(ticket);
        let mut tickets = self.downloads.tickets.lock().expect("tickets");
        let found = tickets.iter_mut().find(|t| {
            same_hash(&t.sha256, &hash) && t.link == link && t.until > now && t.uses < TICKET_USES
        })?;
        found.uses += 1;
        Some(found.uses == 1)
    }

    fn unuse_ticket(&self, ticket: &str) {
        let hash = sha256_hex(ticket);
        let mut tickets = self.downloads.tickets.lock().expect("tickets");
        if let Some(found) = tickets.iter_mut().find(|t| same_hash(&t.sha256, &hash)) {
            found.uses = found.uses.saturating_sub(1);
        }
    }

    /// Whether `password` opens a link that asks for one: some tries from
    /// one address, and the hash off the runtime's threads.
    pub(super) async fn unlocks(
        &self,
        lock: &Option<Lock>,
        id: &str,
        password: &str,
        ip: IpAddr,
        now: i64,
    ) -> Result<(), Box<Response>> {
        let Some(lock) = lock else {
            return Ok(());
        };
        let no = |status: StatusCode, code: &str| {
            let said = Json(json!({"ok": false, "code": code}));
            Err(Box::new((status, said).into_response()))
        };
        if password.is_empty() {
            return no(StatusCode::FORBIDDEN, "password");
        }
        let of = format!("link:{id}");
        let _one = self.apps.checks.acquire().await;
        if self.apps.waits(&of, ip, now).is_some() {
            return no(StatusCode::TOO_MANY_REQUESTS, "wait");
        }
        let (password, with) = (password.trim().to_string(), lock.clone());
        let hash = tokio::task::spawn_blocking(move || {
            super::apps::hash_of(&password, &with.salt, with.rounds)
        });
        if hash.await.is_ok_and(|hash| same_hash(&hash, &lock.hash)) {
            return Ok(());
        }
        self.apps.was_wrong(&of, ip, now);
        no(StatusCode::FORBIDDEN, "wrong_password")
    }
}

/// Over for so long that it leaves the list; not while its file is there.
fn old(l: &Link, now: i64) -> bool {
    let over = match l.taken < l.most {
        true => l.until,
        false => l.last.unwrap_or(l.made),
    };
    over + KEPT_SECS <= now && (l.sent.is_none() || l.gone)
}

pub(super) async fn list(State(web): State<Arc<Web>>) -> Response {
    let links = web.downloads_public(crate::status::now_unix());
    Json(json!({"ok": true, "links": links})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewLink {
    name: String,
    robot: String,
    #[serde(default)]
    path: String,
    /// A folder, as one zip; with no path, all of the robot's.
    #[serde(default)]
    zip: bool,
    downloads: Option<u32>,
    days: Option<i64>,
    password: Option<String>,
}

/// A link of a robot's file or folder, from the card **Robots' files**.
pub(super) async fn make(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<NewLink>,
) -> Result<Response, Fault> {
    let asked = Asked {
        days: form.days,
        downloads: form.downloads,
        password: form.password,
    };
    // The server is who judges the names, when the file is asked for.
    if form.robot.is_empty() || (form.path.is_empty() && !form.zip) || form.path.len() > 4096 {
        return Err(bad("say the robot and its file"));
    }
    let origin = super::actions::origin(&headers)?;
    let terms = asked.terms(MAX_DAYS).await?;
    let now = crate::status::now_unix();
    let thing = Thing::Robot {
        robot: form.robot,
        path: form.path,
        zip: form.zip,
    };
    let mut said = web.new_download(&form.name, thing, terms, None, &origin, now)?;
    said["ok"] = json!(true);
    said["links"] = json!(web.downloads_public(now));
    Ok(Json(said).into_response())
}

fn all(web: &Web) -> Response {
    let links = web.downloads_public(crate::status::now_unix());
    Json(json!({"ok": true, "links": links})).into_response()
}

pub(super) async fn end(
    State(web): State<Arc<Web>>,
    Json(form): Json<JobId>,
) -> Result<Response, Fault> {
    web.end_download(&form.id, None).await?;
    Ok(all(&web))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Extend {
    id: String,
    days: i64,
    #[serde(default)]
    downloads: u32,
}

pub(super) async fn extend(
    State(web): State<Arc<Web>>,
    Json(form): Json<Extend>,
) -> Result<Response, Fault> {
    if !(1..=MAX_DAYS).contains(&form.days) {
        return Err(bad(format!("days is 1 to {MAX_DAYS}")));
    }
    let now = crate::status::now_unix();
    web.extend_download(&form.id, None, form.days, form.downloads, now)
        .await?;
    Ok(all(&web))
}

fn over() -> Response {
    (
        StatusCode::GONE,
        Html(message_page(
            "This link is over: its days or its downloads ran out. Ask for another.",
            "Este link acabou: o prazo ou os downloads dele terminaram. Peça outro.",
        )),
    )
        .into_response()
}

/// `GET /d/SECRET`: the button. Nothing of the file is said here.
pub(super) async fn page(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.download_at(&secret) {
        None => web.link_wrong(ip, &headers, now, "download"),
        Some(link) if web.download_state(&link, now) != "live" => over(),
        Some(link) => {
            let body = include_str!("../monitor/web/download.html")
                .replace("{LEFT}", &(link.most - link.taken).to_string())
                .replace("{UNTIL}", &link.until.to_string())
                .replace("{LOCKED}", &link.lock.is_some().to_string());
            Html(monitor::shell(
                lang_of(&headers),
                "shutup-and-run",
                "/download.js",
                &body,
            ))
            .into_response()
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Press {
    password: String,
}

/// `POST /d/SECRET`, of that page's button: where this download is.
pub(super) async fn ask(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
    Json(press): Json<Press>,
) -> Response {
    let now = crate::status::now_unix();
    let Some(link) = web.download_at(&secret) else {
        return web.link_wrong(ip, &headers, now, "download");
    };
    if web.download_state(&link, now) != "live" {
        return refused(StatusCode::GONE, "over");
    }
    let opened = web.unlocks(&link.lock, &link.id, &press.password, ip, now);
    if let Err(no) = opened.await {
        if !press.password.is_empty() {
            let who = format!("download:{}", link.id);
            web.note(ip, &headers, &who, "download_password_wrong");
        }
        return *no;
    }
    let Ok(ticket) = random_hex(16) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no randomness");
    };
    let mut tickets = web.downloads.tickets.lock().expect("tickets");
    tickets.retain(|t| t.until > now);
    let extra = (tickets.len() + 1).saturating_sub(MAX_LINKS);
    tickets.drain(..extra);
    let name = link.file();
    tickets.push(Ticket {
        sha256: sha256_hex(&ticket),
        link: link.id,
        until: now + TICKET_SECS,
        uses: 0,
    });
    Json(json!({"ok": true, "name": name, "to": format!("/d/{secret}/{ticket}")})).into_response()
}

/// `GET /d/SECRET/TICKET`: the file.
pub(super) async fn take(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath((secret, ticket)): UrlPath<(String, String)>,
) -> Response {
    let now = crate::status::now_unix();
    let Some(link) = web.download_at(&secret) else {
        return web.link_wrong(ip, &headers, now, "download");
    };
    // The last download may be asked for again while its address lives.
    if matches!(web.download_state(&link, now), "expired" | "moved" | "gone") {
        return over();
    }
    let Some(first) = web.use_ticket(&ticket, &link.id, now) else {
        return Redirect::to(&format!("/d/{secret}")).into_response();
    };
    let mut answer = match &link.sent {
        Some(sent) => web.sent_file(&link.server, sent).await,
        None => {
            let (robot, path) = (&link.robot, &link.path);
            let monitor = &web.monitor;
            monitor
                .robot_file(&link.server, robot, path, link.zip)
                .await
        }
    };
    if answer.headers().get(header::CONTENT_DISPOSITION).is_none() {
        web.unuse_ticket(&ticket);
        return (
            StatusCode::BAD_GATEWAY,
            Html(message_page(
                "The server did not give the file now, and this download was not counted. Try again later, or ask for another link.",
                "O servidor não entregou o arquivo agora, e este download não foi contado. Tente mais tarde ou peça outro link.",
            )),
        )
            .into_response();
    }
    if first {
        // Two people at the last one: the first the server answered has it.
        let counted = web.change_downloads(|links| {
            let link = links.iter_mut().find(|l| l.id == link.id)?;
            (link.taken < link.most).then(|| {
                link.taken += 1;
                link.last = Some(now);
            })
        });
        match counted {
            Ok(Some(())) => {}
            Ok(None) => return over(),
            // Counted in memory: a full disk does not keep the file back.
            Err(e) => tracing::warn!("{e}"),
        }
    }
    let who = format!("download:{}", link.id);
    let what = if first {
        "download_taken"
    } else {
        "download_again"
    };
    let on = match link.robot.is_empty() {
        true => link.server.clone(),
        false => format!("{} · {}", link.server, link.robot),
    };
    web.note_on(ip, &headers, &who, what, Some(&on));
    named(&mut answer, &link.file());
    answer
}

/// Downloaded under this name, never opened in the panel's own address.
pub(super) fn named(answer: &mut Response, name: &str) {
    let name = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    if let Ok(value) = format!("attachment; filename*=UTF-8''{name}").parse() {
        answer
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
}

#[cfg(test)]
#[path = "downloads_tests.rs"]
mod tests;
