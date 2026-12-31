//! A job's log for the person who asks their AI agent for it (0.4.11,
//! approved by the owner): "send me the last log of Robot 3".
//!
//! The agent gets a link, never the text. The link (`/l/SECRET`) opens a page
//! with a button. Of a job that ended, the button shows the log once, with a
//! way to save it. Of one that runs, the page follows what it prints until it
//! ends, and stays good for a while after: the person and the agent watch the
//! same script. A chat app that fetches the link for a preview gets nothing
//! and uses nothing up.
//!
//! The owner's keys only (`Acts::log_link`, off by default); never a
//! client's. Nothing is kept here but who asked for which job.

use super::actions::{Rights, Told};
use super::fault::{absent, away, bad, Fault};
use super::mcp::{time, word, Agent};
use super::*;

/// A log of a job that ended: how long its link waits to be used.
const LINK_SECS: i64 = 600;
/// A link made while the job ran: this long from the start, and at least
/// `LINK_SECS` after the end, but never more than a day.
const LIVE_SECS: i64 = 3_600;
const LIVE_MOST: i64 = 86_400;
/// Links remembered, the used ones too: they say so instead of "not valid".
const KEPT: usize = 100;
/// One reading of the server serves whoever has the page open.
const FRESH: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct Link {
    id: String,
    sha256: String,
    /// The agent's key that asked.
    by: String,
    made: i64,
    server: String,
    /// The server's address and token: another machine under that name does
    /// not answer for it.
    bound: String,
    job: String,
    /// What people call it.
    name: String,
    /// It ran when the link was made.
    live: bool,
    used: bool,
    last: Option<(Instant, Value)>,
}

#[derive(Default)]
pub(super) struct Logs(Mutex<Vec<Link>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogArgs {
    id: String,
    server: Option<String>,
}

impl Web {
    /// The server of a job, running or ended, and the job.
    async fn job_anywhere(
        &self,
        rights: &Rights,
        a: &LogArgs,
    ) -> Result<(String, String, Value), Fault> {
        let asked = a.id.trim();
        // A small script's id says its server at its end.
        let (job, mark) = match asked.split_once('-') {
            Some((job, mark)) => (job, Some(mark)),
            None => (asked, None),
        };
        if !monitor::job_id_ok(job) {
            return Err(bad("id is a job's whole id, as the other tools give it"));
        }
        let names = match (self.asked_server(rights, a.server.as_deref())?, mark) {
            (Some(one), _) => vec![one],
            (None, Some(mark)) => self
                .monitor
                .server_names()
                .into_iter()
                .filter(|name| super::run::server_mark(name) == mark)
                .collect(),
            (None, None) => self.monitor.server_names(),
        };
        let path = format!("/v1/jobs/{job}");
        let reads = futures_util::future::join_all(
            names.iter().map(|name| self.monitor.get_json(name, &path)),
        )
        .await;
        let mut silent = Vec::new();
        for (name, read) in names.into_iter().zip(reads) {
            match read {
                Ok((200, body)) => return Ok((name, job.to_string(), body)),
                Ok((404, _)) => {}
                _ => silent.push(name),
            }
        }
        Err(match silent.is_empty() {
            true => absent("no such job: it may be older than its server's history"),
            false => away(format!(
                "no such job on the servers that answered; not read now: {}",
                silent.join(", ")
            )),
        })
    }

    /// `log_link`.
    pub(super) async fn log_link(
        &self,
        agent: &Agent,
        rights: &Rights,
        headers: &HeaderMap,
        a: LogArgs,
        now: i64,
    ) -> Told {
        let (server, job, found) = self.job_anywhere(rights, &a).await?;
        let origin = super::actions::origin(headers)?;
        let bound = self
            .monitor
            .server_identity(&server)
            .ok_or(absent("the server is gone"))?;
        // Counted apart from the actions, as a screenshot is.
        self.may_act(&format!("log:{}", agent.id), 1, now)?;
        let live = found["ended_at"].is_null();
        let name = self
            .key_of(&server, &job)
            .or_else(|| found["job_key"].as_str().map(String::from))
            .unwrap_or_else(|| job.clone());
        let (id, secret) = (random_hex(8)?, random_hex(32)?);
        {
            let mut links = self.log_links.0.lock().expect("logs");
            links.push(Link {
                id: id.clone(),
                sha256: sha256_hex(&secret),
                by: agent.id.clone(),
                made: now,
                server: server.clone(),
                bound,
                job: job.clone(),
                name,
                live,
                used: false,
                last: None,
            });
            let extra = links.len().saturating_sub(KEPT);
            links.drain(..extra);
        }
        Ok((
            json!({
                "link": format!("{origin}/l/{secret}"),
                "note": if live {
                    "Give this link to the person as it is. It follows what the job prints until it ends, and for an hour at least; then it saves the whole log. You do not get what is in it."
                } else {
                    "Give this link to the person as it is. It shows the log once, within 10 minutes, after they press the button, and saves it. You do not get what is in it."
                },
                "running": live,
                "server": server,
                "job": word(&found["job_key"]),
                "ended_at": time(&found["ended_at"]),
            }),
            format!("log_link:{server}/{job}:{id}"),
        ))
    }

    /// What a secret opens: `None` for no such link, and nothing when it was
    /// used, ran out or its key may no longer ask.
    fn log_at(&self, secret: &str, now: i64) -> Option<Option<Link>> {
        let hash = sha256_hex(secret);
        let link = {
            let links = self.log_links.0.lock().expect("logs");
            links.iter().find(|l| same_hash(&l.sha256, &hash))?.clone()
        };
        let most = if link.live { LIVE_MOST } else { LINK_SECS };
        let may = !link.used
            && link.made + most > now
            && self.monitor.server_identity(&link.server).as_ref() == Some(&link.bound)
            && self
                .agent_by_id(&link.by, now)
                .and_then(|agent| self.rights(&agent, now))
                .is_some_and(|rights| super::actions::allowed(&rights, "log_link"));
        Some(may.then_some(link))
    }

    fn change_log<T>(&self, id: &str, change: impl FnOnce(&mut Link) -> T) -> Option<T> {
        let mut links = self.log_links.0.lock().expect("logs");
        links.iter_mut().find(|l| l.id == id).map(change)
    }

    /// The job and what it printed: all that is kept once it ended, its last
    /// lines while it runs. `None` when its server did not give it.
    async fn log_now(&self, link: &Link) -> Option<Value> {
        let read = |logs: &'static str| {
            let path = format!("/v1/jobs/{}?logs={logs}", link.job);
            async move {
                match self.monitor.get_json(&link.server, &path).await {
                    Ok((200, body)) => Some(body),
                    _ => None,
                }
            }
        };
        let mut job = read(if link.live { "true" } else { "all" }).await?;
        if link.live && !job["ended_at"].is_null() {
            job = read("all").await?;
        }
        // A server before 0.4.11 gives its last lines only.
        if job["logs"].is_null() {
            job = read("true").await?;
        }
        let running = job["ended_at"].is_null();
        Some(json!({
            "ok": true,
            "server": link.server,
            "job": link.name,
            "running": running,
            "started_at": job["started_at"],
            "ended_at": job["ended_at"],
            "exit_code": job["exit_code"],
            "reason": job["reason"],
            "text": job["logs"].as_str().unwrap_or(""),
            // The whole of what is kept, or its last lines.
            "whole": !running && job["logs_from"] == "file",
        }))
    }
}

/// `GET /l/SECRET`: the button, or that there is nothing any more. Nothing of
/// the log is said here, where a chat app's preview reads.
pub(super) async fn page(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.log_at(&secret, now) {
        None => web.link_wrong(ip, &headers, now, "log"),
        Some(None) => (
            StatusCode::GONE,
            Html(message_page(
                "This log was already seen, or the link's time is over. Ask for another.",
                "Este log já foi visto, ou o prazo do link acabou. Peça outro.",
            )),
        )
            .into_response(),
        Some(Some(_)) => Html(monitor::shell(
            lang_of(&headers),
            "shutup-and-run",
            "/log.js",
            include_str!("../monitor/web/log.html"),
        ))
        .into_response(),
    }
}

/// `POST /l/SECRET`, of that page: the log, once; or, of a job that ran when
/// the link was made, as it is now.
pub(super) async fn show(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let gone = || refused(StatusCode::GONE, "already seen, or over");
    let link = match web.log_at(&secret, now) {
        None => return web.link_wrong(ip, &headers, now, "log"),
        Some(None) => return gone(),
        Some(Some(link)) => link,
    };
    let fresh = link.last.as_ref().filter(|(at, _)| at.elapsed() < FRESH);
    let read = fresh.is_none();
    let answer = match fresh {
        Some((_, answer)) => answer.clone(),
        None => match web.log_now(&link).await {
            Some(answer) => answer,
            // Not given: the link stays for another try.
            None => {
                return refused(StatusCode::BAD_GATEWAY, "its server did not give it now");
            }
        },
    };
    let who = format!("log:{}", link.id);
    if link.live {
        let over = answer["ended_at"]
            .as_i64()
            .is_some_and(|at| (at + LINK_SECS).max(link.made + LIVE_SECS) <= now);
        if over {
            web.change_log(&link.id, |l| l.used = true);
            return gone();
        }
        if link.last.is_none() {
            web.note(ip, &headers, &who, "log_seen");
        }
        // Of the server's word only: one kept would never grow old.
        if read {
            web.change_log(&link.id, |l| {
                l.last = Some((Instant::now(), answer.clone()));
            });
        }
    } else {
        // Two taps at once: the first the server answered has it.
        let first = web.change_log(&link.id, |l| !std::mem::replace(&mut l.used, true));
        if first != Some(true) {
            return gone();
        }
        web.note(ip, &headers, &who, "log_seen");
    }
    Json(answer).into_response()
}

#[cfg(test)]
#[path = "logs_tests.rs"]
mod tests;
