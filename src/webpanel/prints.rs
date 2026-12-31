//! A screenshot for the person who asks their AI agent for one (0.4.5,
//! approved by the owner): what a job's screen, or a Windows server's
//! desktop, shows now, to see the window that stopped a robot.
//!
//! The agent gets a link, never the picture. The link (`/p/SECRET`) opens a
//! page with a button, and the button shows the picture once: a chat app
//! that fetches the link for a preview does not use it up. The picture is in
//! memory only, `PRINT_SECS` at most, and gone when it was seen, when the
//! panel stops, or when the key loses the tick.
//!
//! The owner's keys only (`Acts::print`, on by default); never a client's.
//! It only looks: `crate::rfb` writes no key and no click.

use super::actions::{Rights, Told};
use super::fault::{bad, person};
use super::mcp::{time, Agent};
use super::*;

/// How long a picture waits to be seen.
const PRINT_SECS: i64 = 600;
/// Links remembered, the seen ones too: they say so instead of "not valid".
const KEPT: usize = 100;
/// Of the pictures that wait, together; the oldest goes first.
const MAX_BYTES: usize = 48 << 20;
/// For the whole of it: the agent waits for the answer.
const LIMIT: Duration = Duration::from_secs(25);

struct Print {
    id: String,
    sha256: String,
    /// The agent's key that asked.
    by: String,
    taken: i64,
    server: String,
    /// The job's name or id; `None`: the desktop.
    job: Option<String>,
    /// `None` once it was seen, or ran out.
    png: Option<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct Prints {
    list: Mutex<Vec<Print>>,
    /// One at a time: a picture of a 4K screen is 25 MB before it is packed.
    turn: tokio::sync::Mutex<()>,
}

impl Prints {
    /// Forgets the pictures nobody came for.
    pub(super) fn sweep(&self, now: i64) {
        for print in self.list.lock().expect("prints").iter_mut() {
            if print.taken + PRINT_SECS <= now {
                print.png = None;
            }
        }
    }

    fn keep(&self, print: Print) {
        let mut list = self.list.lock().expect("prints");
        list.push(print);
        let extra = list.len().saturating_sub(KEPT);
        list.drain(..extra);
        let size = |p: &Print| p.png.as_ref().map_or(0, Vec::len);
        let mut total: usize = list.iter().map(size).sum();
        let last = list.len() - 1;
        for print in &mut list[..last] {
            if total <= MAX_BYTES {
                break;
            }
            total -= size(print);
            print.png = None;
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrintArgs {
    id: Option<String>,
    server: Option<String>,
}

impl Web {
    /// Whether a server is a Windows one, whose jobs show on its desktop.
    fn has_desktop(&self, server: &str) -> bool {
        self.monitor
            .last_reading(server)
            .and_then(|r| r.health)
            .is_some_and(|h| h["desktop"].is_boolean())
    }

    /// `screenshot`: the picture is taken now, and the answer is its link.
    pub(super) async fn screenshot(
        &self,
        agent: &Agent,
        rights: &Rights,
        headers: &HeaderMap,
        asked: PrintArgs,
        now: i64,
    ) -> Told {
        let (server, job) = match (asked.id, asked.server) {
            (Some(id), None) => (self.agent_job(rights, &id)?, Some(id)),
            (None, Some(name)) => {
                let server = self
                    .asked_server(rights, Some(&name))?
                    .ok_or(bad("which server?"))?;
                if !self.has_desktop(&server) {
                    return Err(person("only a Windows server has a desktop to show: for this one, give the id of a running job"));
                }
                (server, None)
            }
            _ => return Err(bad(
                "give `id` (a running job) or `server` (a Windows server's desktop), one of them",
            )),
        };
        let origin = super::actions::origin(headers)?;
        let shown = match &job {
            Some(id) if !self.has_desktop(&server) => Shown::Job(id.clone()),
            _ => Shown::Desktop,
        };
        if let Err(answer) = self.monitor.probe_screen(&server, &shown).await {
            let (_, body) = super::actions::told(*answer).await;
            // The code and the project's own words, never the server's.
            return Err(match (body["code"].as_str(), body["hint"].as_str()) {
                (Some(code), Some(hint)) => format!("no screen to show now: {code}. {hint}").into(),
                _ => "no screen to show now".into(),
            });
        }
        // Counted apart from the actions: looking does not use up a cancel.
        self.may_act(&format!("print:{}", agent.id), 1, now)?;
        let took = tokio::time::timeout(LIMIT, async {
            let _turn = self.prints.turn.lock().await;
            let picture = self.monitor.picture(&server, &shown).await?;
            let size = format!("{}x{}", picture.width, picture.height);
            let png = tokio::task::spawn_blocking(move || picture.png())
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or("the picture could not be written")?;
            Ok::<_, &'static str>((size, png))
        })
        .await;
        let (size, png) = took
            .unwrap_or(Err("the screen took too long to send its picture"))
            .map_err(|why| format!("no screenshot: {why}"))?;
        if png.len() > MAX_BYTES {
            return Err("no screenshot: the picture is too big to keep".into());
        }
        let taken = crate::status::now_unix();
        let (id, secret) = (random_hex(8)?, random_hex(32)?);
        self.prints.keep(Print {
            id: id.clone(),
            sha256: sha256_hex(&secret),
            by: agent.id.clone(),
            taken,
            server: server.clone(),
            job: job
                .as_ref()
                .map(|job| self.key_of(&server, job).unwrap_or_else(|| job.clone())),
            png: Some(png),
        });
        let desktop = shown == Shown::Desktop;
        Ok((
            json!({
                "link": format!("{origin}/p/{secret}"),
                "note": "Give this link to the person as it is. It shows the picture once, after they press the button. You do not see the picture: ask the person what it shows.",
                "expires_at": time(&json!(taken + PRINT_SECS)),
                "taken_at": time(&json!(taken)),
                "server": server,
                "shows": if desktop { "the server's whole desktop" } else { "the job's screen" },
                "size": size,
            }),
            format!(
                "screenshot:{server}/{}:{id}",
                job.as_deref().unwrap_or("desktop")
            ),
        ))
    }

    /// What a secret opens: `None` for no such link, and nothing to show
    /// when it was seen, ran out or its key may no longer ask. `take`: seen.
    fn print_at(&self, secret: &str, now: i64, take: bool) -> Option<(String, Option<Value>)> {
        self.prints.sweep(now);
        let hash = sha256_hex(secret);
        let by = {
            let list = self.prints.list.lock().expect("prints");
            list.iter()
                .find(|p| same_hash(&p.sha256, &hash))?
                .by
                .clone()
        };
        let may = self
            .agent_by_id(&by, now)
            .and_then(|agent| self.rights(&agent, now))
            .is_some_and(|rights| rights.acts.print);
        let mut list = self.prints.list.lock().expect("prints");
        let print = list.iter_mut().find(|p| same_hash(&p.sha256, &hash))?;
        if !may {
            print.png = None;
        }
        let png = if take {
            print.png.take()
        } else {
            print.png.as_ref().map(|_| Vec::new())
        };
        let answer = png.map(|png| {
            use base64::Engine;
            json!({
                "ok": true,
                "taken_at": print.taken,
                "server": print.server,
                "job": print.job,
                "png": base64::engine::general_purpose::STANDARD.encode(png),
            })
        });
        Some((print.id.clone(), answer))
    }
}

/// `GET /p/SECRET`: the button, or that there is nothing any more. Nothing
/// of the picture is said here, where a chat app's preview reads.
pub(super) async fn page(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.print_at(&secret, now, false) {
        None => web.link_wrong(ip, &headers, now, "print"),
        Some((_, None)) => (
            StatusCode::GONE,
            Html(message_page(
                "This screenshot was already seen, or its 10 minutes are over. Ask for another.",
                "Este print já foi visto, ou os 10 minutos dele acabaram. Peça outro.",
            )),
        )
            .into_response(),
        Some((_, Some(_))) => Html(monitor::shell(
            lang_of(&headers),
            "shutup-and-run",
            "/print.js",
            include_str!("../monitor/web/print.html"),
        ))
        .into_response(),
    }
}

/// `POST /p/SECRET`, of that page's button: the picture, once.
pub(super) async fn show(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.print_at(&secret, now, true) {
        None => web.link_wrong(ip, &headers, now, "print"),
        Some((_, None)) => refused(StatusCode::GONE, "already seen, or over"),
        Some((id, Some(answer))) => {
            web.note(ip, &headers, &format!("print:{id}"), "print_seen");
            Json(answer).into_response()
        }
    }
}

#[cfg(test)]
#[path = "prints_tests.rs"]
mod tests;
