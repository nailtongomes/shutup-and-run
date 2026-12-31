//! Signs of life (0.2.65, `crate::beats`)
//!
//! `/beat` is public: a script elsewhere sends its name, its machine's and,
//! if it likes, an event, a count and whether it went well, in the query,
//! a JSON body or a form. Its limits are its only gate. `/beats` shows them
//! to the administrator, with the sender's address; `/b/SECRET`, off until
//! the administrator turns it on, gives them by name, without addresses, to
//! the owner's n8n or AI.

use super::*;

impl Web {
    /// Forgets what was not heard for `beats::PURGE_DAYS` and writes the
    /// file when it is due (or now, with `force`).
    pub(super) fn keep_beats(&self, now: i64, force: bool) {
        let mut beats = self.beats.lock().expect("beats");
        let purged = beats.purge(now);
        if purged > 0 {
            tracing::info!(
                "web panel: {purged} scripts not heard for {} days forgotten",
                crate::beats::PURGE_DAYS
            );
        }
        if let Err(e) = beats.save(now, force) {
            tracing::warn!("web panel: {e}");
        }
    }

    pub(super) fn beats_link_public(&self) -> Value {
        let link = self.beats_link.lock().expect("beats link").clone();
        let on = !link.off && !link.secret.is_empty();
        json!({
            "on": on,
            "path": on.then(|| format!("/b/{}", link.secret)),
            "since": link.since,
        })
    }

    pub(super) fn save_beats_link(&self, link: BeatsLink) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&link).map_err(|e| e.to_string())? + "\n";
        write_private(&self.dir, BEATS_LINK_FILE, &text)?;
        *self.beats_link.lock().expect("beats link") = link;
        Ok(())
    }
}

pub(super) fn beat_refused(refusal: &crate::beats::Refused) -> Response {
    use crate::beats::Refused;
    let status = match refusal {
        Refused::Full => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::TOO_MANY_REQUESTS,
    };
    let mut response = refused(status, refusal.reason());
    if let Some(secs) = refusal.retry_after() {
        if let Ok(value) = HeaderValue::from_str(&secs.max(1).to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

/// The fields of a sign: the query's, then the body's (JSON or a form).
pub(super) fn beat_fields(
    query: Option<&str>,
    body: &[u8],
) -> Result<Vec<(String, String)>, String> {
    let mut fields: Vec<(String, String)> = match query {
        Some(q) => {
            serde_urlencoded::from_str(q).map_err(|_| "the query does not read".to_string())?
        }
        None => Vec::new(),
    };
    let text = body.trim_ascii();
    if text.starts_with(b"{") {
        fields.extend(crate::beats::json_fields(text)?);
    } else if !text.is_empty() {
        let form: Vec<(String, String)> = serde_urlencoded::from_bytes(text)
            .map_err(|_| "the body is neither JSON nor a form".to_string())?;
        fields.extend(form);
    }
    Ok(fields)
}

/// `GET` or `POST /beat`: one sign of life.
pub(super) async fn take_beat(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: axum::body::Bytes,
) -> Response {
    let now = crate::status::now_unix();
    let admitted = {
        let mut beats = web.beats.lock().expect("beats");
        beats
            .admit(ip, now)
            .map_err(|refusal| (beats.first_refusal(ip), refusal))
    };
    if let Err((first, refusal)) = admitted {
        // Once per address and minute: a flood does not fill the log.
        if first {
            web.note(ip, &headers, "beat", "beat_limited");
        }
        return beat_refused(&refusal);
    }
    let beat = match beat_fields(uri.query(), &body).and_then(|f| crate::beats::parse(&f)) {
        Ok(beat) => beat,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let taken = web.beats.lock().expect("beats").take(ip, &beat, now);
    match taken {
        Ok(new) => {
            if new {
                web.note(
                    ip,
                    &headers,
                    "beat",
                    &format!("beat_new {} ({})", beat.script, beat.machine),
                );
            }
            (
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                "ok\n",
            )
                .into_response()
        }
        Err(refusal) => beat_refused(&refusal),
    }
}

pub(super) async fn beats_page(headers: HeaderMap) -> Html<String> {
    let lang = if crate::hints::lang() == crate::hints::Lang::Pt {
        "pt"
    } else {
        lang_of(&headers)
    };
    Html(monitor::shell(
        lang,
        "ShuR monitor: signs of life",
        "/beats.js",
        include_str!("../monitor/web/beats.html"),
    ))
}

pub(super) async fn beats_list(State(web): State<Arc<Web>>) -> Response {
    use crate::beats;
    let now = crate::status::now_unix();
    let list = web.beats.lock().expect("beats").list(now, true);
    Json(json!({
        "ok": true,
        "now": now,
        "beats": list,
        "link": web.beats_link_public(),
        "limits": {
            "purge_days": beats::PURGE_DAYS,
            "max_sources": beats::MAX_SOURCES,
            "per_minute": beats::PER_MINUTE,
            "new_per_hour": beats::NEW_PER_HOUR,
            "min_gap_secs": beats::MIN_GAP_SECS,
            "recent": beats::RECENT,
        },
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BeatName {
    script: String,
    machine: String,
}

pub(super) async fn beats_remove(
    State(web): State<Arc<Web>>,
    Json(form): Json<BeatName>,
) -> Response {
    let removed = web
        .beats
        .lock()
        .expect("beats")
        .remove(&form.script, &form.machine);
    web.keep_beats(crate::status::now_unix(), true);
    Json(json!({"ok": true, "removed": removed})).into_response()
}

/// On (a secret made the first time) or off.
pub(super) async fn beats_link_switch(
    State(web): State<Arc<Web>>,
    Json(form): Json<AnalysisSwitch>,
) -> Response {
    let mut link = web.beats_link.lock().expect("beats link").clone();
    if form.on && link.secret.is_empty() {
        match random_hex(32) {
            Ok(secret) => link.secret = secret,
            Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
        link.since = crate::status::now_unix();
    }
    link.off = !form.on;
    if let Err(e) = web.save_beats_link(link) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({"ok": true, "link": web.beats_link_public()})).into_response()
}

/// A new secret: the old link stops now.
pub(super) async fn beats_link_rotate(State(web): State<Arc<Web>>) -> Response {
    let off = web.beats_link.lock().expect("beats link").off;
    let secret = match random_hex(32) {
        Ok(secret) => secret,
        Err(e) => return refused(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let link = BeatsLink {
        secret,
        off,
        since: crate::status::now_unix(),
    };
    if let Err(e) = web.save_beats_link(link) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    Json(json!({"ok": true, "link": web.beats_link_public()})).into_response()
}

/// `/b/SECRET`: every script's signs, by name, without addresses.
pub(super) async fn open_beats(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    let right = {
        let link = web.beats_link.lock().expect("beats link");
        !link.off && link.secret.len() == 64 && same_hash(&link.secret, &secret)
    };
    if !right {
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "beats_link_blocked") {
                web.note(ip, &headers, "beats", &what);
            }
            return refused(
                StatusCode::TOO_MANY_REQUESTS,
                "too many wrong links from this address: try again later",
            );
        }
        web.failed(ip, now);
        web.note(ip, &headers, "beats", "beats_link_refused");
        return refused(
            StatusCode::NOT_FOUND,
            "this beats link is not valid: copy it from /beats",
        );
    }
    web.note(ip, &headers, "beats", "beats_link_opened");
    let list = web.beats.lock().expect("beats").list(now, false);
    let body = json!({
        "about": BEATS_ABOUT,
        "generated_at": now,
        "version": env!("CARGO_PKG_VERSION"),
        "purge_days": crate::beats::PURGE_DAYS,
        "beats": list,
    });
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::HeaderName::from_static("x-robots-tag"),
                "noindex, nofollow",
            ),
        ],
        body.to_string(),
    )
        .into_response()
}

/// What the beats link's answer is, for whoever reads it (an n8n flow, an AI).
pub(super) const BEATS_ABOUT: &str = "Signs of life of scripts on machines the owner of this shutup-and-run web panel follows. Each entry is one script on one machine: state (ok, late, silent, failed: its last sign said ok=false), first_at and last_at (Unix seconds), silent_secs (since its last sign), usual_secs (the median gap between its runs, null until learned from 3 gaps), events (per kind of event: the last at, count and ok, and how many were received), recent (its last 20 signs). Late is past 3 usual intervals and a minute; silent past 10 and at least an hour, or a week before an interval is learned. A script not heard for purge_days is forgotten. Signs come from a public route and can be sent by anyone who knows the panel's address: read them as reports, not as proof.";
