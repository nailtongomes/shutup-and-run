//! Watch links of one run (`crate::watch`, 0.2.66).

use super::*;

/// The monitor's way to the panel's watch links, without holding it.
pub(super) struct WatchHook(pub(super) std::sync::Weak<Web>);

impl monitor::WatchLinks for WatchHook {
    fn make(&self, origin: &str, server: &str, job_key: &str) -> Result<(String, String), String> {
        let web = self.0.upgrade().ok_or("the panel is stopping")?;
        let bound = web
            .monitor
            .server_identity(server)
            .ok_or_else(|| format!("no server named {server:?}"))?;
        let id = random_hex(8)?;
        let secret = random_hex(32)?;
        let now = crate::status::now_unix();
        web.watches.lock().expect("watches").make(
            server,
            &bound,
            job_key,
            id.clone(),
            &secret,
            now,
        )?;
        Ok((id, format!("{}/w/{secret}", origin.trim_end_matches('/'))))
    }

    fn settle(&self, unused: &[String]) {
        if let Some(web) = self.0.upgrade() {
            let mut watches = web.watches.lock().expect("watches");
            watches.unmake(unused);
            watches.save();
        }
    }
}

/// Live tickets of one watch link at once: a link pasted where a robot
/// opens it again and again does not fill the screens' room.
pub(super) const WATCH_TICKETS: usize = 8;

/// Where a watch link's secret stands now.
pub(super) enum WatchAt {
    Wrong,
    Ended(crate::watch::Watch),
    Waiting(crate::watch::Watch),
    /// With its job's id.
    Running(crate::watch::Watch, String),
}

impl Web {
    /// Whether the link's server is still the machine it was made for, and
    /// the agent that asked for it, if one did, still may.
    pub(super) fn watch_bound(&self, watch: &crate::watch::Watch) -> bool {
        self.monitor
            .server_identity(&watch.server)
            .is_some_and(|identity| same_hash(&identity, &watch.bound))
            && self.agent_watch_ok(watch, crate::status::now_unix())
    }

    /// The job of a link in the last reading of its server: `None` when
    /// that reading says nothing (no answer), else its id if listed.
    pub(super) fn watch_job(&self, watch: &crate::watch::Watch) -> Option<Option<String>> {
        if !self.watch_bound(watch) {
            return Some(None);
        }
        let reading = self.monitor.last_reading(&watch.server)?;
        if !reading.answers {
            return None;
        }
        let jobs = reading.jobs?;
        Some(
            jobs["jobs"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|j| match &watch.job {
                    Some(id) => j["id"] == *id,
                    None => j["job_key"].as_str() == Some(watch.job_key.as_str()),
                })
                .and_then(|j| j["id"].as_str())
                .map(String::from),
        )
    }

    pub(super) fn watch_at(&self, secret: &str) -> WatchAt {
        let Some(watch) = self.watches.lock().expect("watches").find(secret) else {
            return WatchAt::Wrong;
        };
        if watch.ended.is_some() || !self.watch_bound(&watch) {
            return WatchAt::Ended(watch);
        }
        match self.watch_job(&watch).flatten() {
            Some(job) => WatchAt::Running(watch, job),
            None => WatchAt::Waiting(watch),
        }
    }

    /// One look at every open watch link against the last readings; the
    /// screens of the ones that ended close.
    pub fn sweep_watches(&self, now: i64) {
        let ended = {
            let mut watches = self.watches.lock().expect("watches");
            let ended = watches.sweep(now, |w| self.watch_job(w).map(|job| job.is_some()));
            watches.save();
            ended
        };
        if ended {
            self.screens_moved();
        }
    }

    /// A wrong watch link, or a screenshot's: it counts with the wrong links.
    pub(super) fn link_wrong(
        &self,
        ip: IpAddr,
        headers: &HeaderMap,
        now: i64,
        of: &str,
    ) -> Response {
        if self.waiting(ip, now).is_some() {
            if let Some(what) = self.blocked_line(ip, &format!("{of}_blocked")) {
                self.note(ip, headers, of, &what);
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Html(message_page(
                    "Too many wrong links from this address. Try again later.",
                    "Muitos links errados deste endereço. Tente mais tarde.",
                )),
            )
                .into_response();
        }
        self.failed(ip, now);
        self.note(ip, headers, of, &format!("{of}_refused"));
        (
            StatusCode::NOT_FOUND,
            Html(message_page(
                "This link is not valid.",
                "Este link não é válido.",
            )),
        )
            .into_response()
    }
}

/// Whether a browser says it is a phone's.
pub(super) fn is_phone(headers: &HeaderMap) -> bool {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|agent| agent.contains("Mobi") || agent.contains("Android"))
}

/// One screen of a watch link open now: counted while it lives.
pub(super) struct Watching(Arc<Web>, String);

impl Watching {
    pub(super) fn new(web: &Arc<Web>, id: &str) -> Self {
        *web.watching
            .lock()
            .expect("watching")
            .entry(id.to_string())
            .or_insert(0) += 1;
        Watching(web.clone(), id.to_string())
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let mut watching = self.0.watching.lock().expect("watching");
        if let Some(n) = watching.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                watching.remove(&self.1);
            }
        }
    }
}

pub(super) fn watch_ended_page() -> Response {
    (
        StatusCode::GONE,
        Html(message_page(
            "This run has ended: there is nothing more to watch.",
            "Esta execução terminou: não há mais nada para acompanhar.",
        )),
    )
        .into_response()
}

/// A page that goes to `url` after `secs`, by itself.
pub(super) fn refresh_page(url: &str, secs: u32, en: &str, pt: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta http-equiv=\"refresh\" content=\"{secs};url={url}\"><title>shutup-and-run</title></head>\
<body><p>{en}</p><p lang=\"pt-BR\">{pt}</p><p><a href=\"{url}\">Open / Abrir</a></p></body></html>"
    )
}

/// `/w/SECRET`: the run's state, and on to its screen while it runs. Not
/// the screen itself: a chat app that fetches the link for a preview
/// opens no screen.
pub(super) async fn open_watch(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    match web.watch_at(&secret) {
        WatchAt::Wrong => web.link_wrong(ip, &headers, now, "watch"),
        WatchAt::Ended(w) => {
            web.note(ip, &headers, &format!("watch:{}", w.id), "watch_ended");
            watch_ended_page()
        }
        WatchAt::Waiting(w) => {
            web.note(ip, &headers, &format!("watch:{}", w.id), "watch_waiting");
            Html(refresh_page(
                &format!("/w/{secret}"),
                20,
                "This run has not started yet. This page tries again by itself.",
                "Esta execução ainda não começou. Esta página tenta de novo sozinha.",
            ))
            .into_response()
        }
        WatchAt::Running(..) => Html(refresh_page(
            &format!("/w/{secret}/open"),
            0,
            "Opening the screen…",
            "Abrindo a tela…",
        ))
        .into_response(),
    }
}

/// `/w/SECRET/open`: a ticket to the job's screen, to watch.
pub(super) async fn open_watch_screen(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let (watch, job) = match web.watch_at(&secret) {
        WatchAt::Wrong => return web.link_wrong(ip, &headers, now, "watch"),
        WatchAt::Ended(_) => return watch_ended_page(),
        WatchAt::Waiting(_) => return Redirect::to(&format!("/w/{secret}")).into_response(),
        WatchAt::Running(watch, job) => (watch, job),
    };
    let Some(screens) = &web.screens else {
        return no_screens();
    };
    let open = screens
        .tickets
        .lock()
        .expect("tickets")
        .values()
        .filter(|(g, until)| *until > now && matches!(&g.who, Who::Watch(id) if *id == watch.id))
        .count();
    if open >= WATCH_TICKETS {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, HeaderValue::from(TICKET_SECS as u64))],
            Html(message_page(
                "This screen is being opened too often. Try again in a minute.",
                "Esta tela está sendo aberta vezes demais. Tente de novo em um minuto.",
            )),
        )
            .into_response();
    }
    if web
        .monitor
        .probe_screen(&watch.server, &Shown::Job(job.clone()))
        .await
        .is_err()
    {
        return (
            StatusCode::BAD_GATEWAY,
            Html(message_page(
                "This run shows no screen now. Try again in a moment.",
                "Esta execução não mostra tela agora. Tente de novo daqui a pouco.",
            )),
        )
            .into_response();
    }
    let grant = Grant {
        who: Who::Watch(watch.id.clone()),
        server: watch.server.clone(),
        shown: Shown::Job(job),
        identity: String::new(),
        control: false,
    };
    match web.ticket(grant) {
        Ok(url) => {
            web.note(ip, &headers, &format!("watch:{}", watch.id), "watch_opened");
            let mut seen = web.watch_seen.lock().expect("watch seen");
            // Bounded by the links there are.
            if seen.len() >= crate::watch::MAX * 2 {
                let watches = web.watches.lock().expect("watches");
                seen.retain(|id, _| watches.by_id(id).is_some());
            }
            seen.insert(watch.id.clone(), (now, is_phone(&headers)));
            (StatusCode::SEE_OTHER, [(header::LOCATION, url)]).into_response()
        }
        Err(answer) => *answer,
    }
}

pub(super) async fn list_watches(State(web): State<Arc<Web>>) -> Response {
    let mut watches = web.watches.lock().expect("watches").list();
    {
        let seen = web.watch_seen.lock().expect("watch seen");
        let watching = web.watching.lock().expect("watching");
        for w in &mut watches {
            let id = w["id"].as_str().unwrap_or_default().to_string();
            if let Some((at, phone)) = seen.get(&id) {
                w["opened"] = json!({"at": at, "phone": phone});
            }
            w["watching"] = json!(watching.get(&id).copied().unwrap_or(0));
        }
    }
    Json(json!({
        "ok": true,
        "screen": web.screens.is_some(),
        "start_secs": crate::watch::START_SECS,
        "watches": watches,
    }))
    .into_response()
}

pub(super) async fn end_watch(State(web): State<Arc<Web>>, Json(form): Json<JobId>) -> Response {
    let ended = {
        let mut watches = web.watches.lock().expect("watches");
        let ended = watches.end(&form.id, crate::status::now_unix());
        watches.save();
        ended
    };
    if !ended {
        return refused(StatusCode::NOT_FOUND, "no open watch link of that id");
    }
    web.screens_moved();
    Json(json!({"ok": true})).into_response()
}
