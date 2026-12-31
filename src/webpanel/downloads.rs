//! A link for one file of a robot's folder (1.2.0, approved by the owner):
//! the administrator makes it on the card **Robots' files** and sends it to
//! a client. It works for some days and some downloads, and is cancelled at
//! any moment.
//!
//! `/d/SECRET` is a page with a button and says nothing of the file, where a
//! chat app's preview reads. The button gets an address of its own for two
//! minutes, which the browser downloads as any other file, whatever its
//! size. A download counts when the server gave the file; the browser may
//! ask for the same one again within those minutes, as a phone's download
//! manager does. The file is given as it is at that moment, passes through
//! and is kept nowhere here.
//!
//! Never of the shared folder, and never made by an agent.

use super::*;

const FILE: &str = "web-downloads.json";
const MAX_LINKS: usize = 200;
const MAX_DOWNLOADS: u32 = 100;
const MAX_DAYS: i64 = 30;
/// A link that is over stays on the list this long, to be asked about.
const KEPT_SECS: i64 = 7 * 86_400;
const TICKET_SECS: i64 = 120;
/// How often the address of one download gives its file.
const TICKET_USES: u32 = 3;

#[derive(Clone, Serialize, Deserialize)]
struct Link {
    id: String,
    sha256: String,
    server: String,
    /// The server's address and token: another machine under that name does
    /// not answer for it.
    bound: String,
    robot: String,
    path: String,
    made: i64,
    until: i64,
    most: u32,
    taken: u32,
    last: Option<i64>,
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

impl Web {
    /// `live`, or why it is over.
    fn download_state(&self, link: &Link, now: i64) -> &'static str {
        if link.taken >= link.most {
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
        let hash = sha256_hex(secret);
        let links = self.downloads.links.lock().expect("downloads");
        links.iter().find(|l| same_hash(&l.sha256, &hash)).cloned()
    }

    fn downloads_public(&self, now: i64) -> Vec<Value> {
        let links = self.downloads.links.lock().expect("downloads").clone();
        let row = |l: &Link| {
            json!({"id": l.id, "server": l.server, "robot": l.robot, "path": l.path,
                "made": l.made, "until": l.until, "downloads": l.most, "taken": l.taken,
                "last": l.last, "state": self.download_state(l, now)})
        };
        links.iter().rev().map(row).collect()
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
    path: String,
    downloads: u32,
    days: i64,
}

/// The link, shown this once: only its hash is kept.
pub(super) async fn make(
    State(web): State<Arc<Web>>,
    headers: HeaderMap,
    Json(form): Json<NewLink>,
) -> Response {
    let bad = |why: String| refused(StatusCode::BAD_REQUEST, why);
    if !(1..=MAX_DOWNLOADS).contains(&form.downloads) {
        return bad(format!("downloads is 1 to {MAX_DOWNLOADS}"));
    }
    if !(1..=MAX_DAYS).contains(&form.days) {
        return bad(format!("days is 1 to {MAX_DAYS}"));
    }
    let Some(bound) = web.monitor.server_identity(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "no such server");
    };
    // The server is who judges the names, when the file is asked for.
    if form.robot.is_empty() || form.path.is_empty() || form.path.len() > 4096 {
        return bad("say the robot and its file".into());
    }
    let origin = match super::actions::origin(&headers) {
        Ok(origin) => origin,
        Err(e) => return bad(e),
    };
    let (Ok(id), Ok(secret)) = (random_hex(8), random_hex(32)) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no randomness");
    };
    let now = crate::status::now_unix();
    let link = Link {
        id: id.clone(),
        sha256: sha256_hex(&secret),
        server: form.name,
        bound,
        robot: form.robot,
        path: form.path,
        made: now,
        until: now + form.days * 86_400,
        most: form.downloads,
        taken: 0,
        last: None,
    };
    let kept = web.change_downloads(|links| {
        links.retain(|l| {
            let over = match l.taken < l.most {
                true => l.until,
                false => l.last.unwrap_or(l.made),
            };
            over + KEPT_SECS > now
        });
        let room = links.len() < MAX_LINKS;
        if room {
            links.push(link);
        }
        room
    });
    match kept {
        Ok(true) => {}
        Ok(false) => return bad(format!("at most {MAX_LINKS} links: cancel one")),
        Err(e) => {
            // Not on the disk: it would not outlive a restart.
            let mut links = web.downloads.links.lock().expect("downloads");
            links.retain(|l| l.id != id);
            return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    }
    Json(
        json!({"ok": true, "id": id, "link": format!("{origin}/d/{secret}"),
        "links": web.downloads_public(now)}),
    )
    .into_response()
}

/// Cancelled: it opens nothing from now on, and leaves the list.
pub(super) async fn end(State(web): State<Arc<Web>>, Json(form): Json<JobId>) -> Response {
    let ended = web.change_downloads(|links| {
        let before = links.len();
        links.retain(|l| l.id != form.id);
        links.len() < before
    });
    match ended {
        Ok(true) => {
            let links = web.downloads_public(crate::status::now_unix());
            Json(json!({"ok": true, "links": links})).into_response()
        }
        Ok(false) => refused(StatusCode::NOT_FOUND, "no such link"),
        // Off in memory; the file has it until the next change is written.
        Err(e) => refused(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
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
                .replace("{UNTIL}", &link.until.to_string());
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

/// `POST /d/SECRET`, of that page's button: where this download is.
pub(super) async fn ask(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let Some(link) = web.download_at(&secret) else {
        return web.link_wrong(ip, &headers, now, "download");
    };
    if web.download_state(&link, now) != "live" {
        return refused(StatusCode::GONE, "over");
    }
    let Ok(ticket) = random_hex(16) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no randomness");
    };
    let mut tickets = web.downloads.tickets.lock().expect("tickets");
    tickets.retain(|t| t.until > now);
    let extra = (tickets.len() + 1).saturating_sub(MAX_LINKS);
    tickets.drain(..extra);
    tickets.push(Ticket {
        sha256: sha256_hex(&ticket),
        link: link.id,
        until: now + TICKET_SECS,
        uses: 0,
    });
    let name = link.path.rsplit('/').next().unwrap_or("file");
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
    if matches!(web.download_state(&link, now), "expired" | "moved") {
        return over();
    }
    let Some(first) = web.use_ticket(&ticket, &link.id, now) else {
        return Redirect::to(&format!("/d/{secret}")).into_response();
    };
    let mut answer = web
        .monitor
        .robot_file(&link.server, &link.robot, &link.path)
        .await;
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
    let on = format!("{} · {}", link.server, link.robot);
    web.note_on(ip, &headers, &who, what, Some(&on));
    let name = link.path.rsplit('/').next().unwrap_or("file");
    let name = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    if let Ok(value) = format!("attachment; filename*=UTF-8''{name}").parse() {
        answer
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    answer
}

#[cfg(test)]
#[path = "downloads_tests.rs"]
mod tests;
