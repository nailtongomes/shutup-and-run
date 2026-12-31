//! What a client's link opens: the view of its jobs, their logs and
//! screens, and what the link lets the client do.

use super::*;

/// `/v/SECRET`: the link becomes a cookie, and the address bar loses it.
pub(super) async fn open_link(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(secret): UrlPath<String>,
) -> Response {
    let now = crate::status::now_unix();
    // A link that ran out says when (0.2.62): it is not a guess.
    if let Some(at) = web.expired_at(&secret, now) {
        web.note(ip, &headers, "link", "link_expired");
        return (StatusCode::NOT_FOUND, Html(no_view_page(Some(Some(at))))).into_response();
    }
    let Some(share) = web.share_of(&secret, now) else {
        // A valid link opens even while its address waits, as the
        // credential does: only the wrong ones wait.
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "link_blocked") {
                web.note(ip, &headers, "link", &what);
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
        web.failed(ip, now);
        web.note(ip, &headers, "link", "link_refused");
        return (
            StatusCode::NOT_FOUND,
            Html(message_page(
                "This link is no longer valid. Ask for a new one.",
                "Este link não vale mais. Peça um novo.",
            )),
        )
            .into_response();
    };
    // A paused link still opens its page, which says so: the log says it
    // too, so the owner knows the client came (0.2.58).
    let what = match web.state_of(&share, now) {
        "paused" => "link_opened_paused",
        _ => "link_opened",
    };
    web.note(ip, &headers, &format!("link:{}", share.id), what);
    let max_age = share.expires.map_or(400 * 86_400, |at| (at - now).max(0));
    // Not a redirect (0.2.62): a link tapped in a chat app starts on
    // another site, and a browser sends no `SameSite=Strict` cookie on any
    // step of a redirect that started there, so `/view` saw no cookie and
    // said the link was no longer valid. This page goes on to `/view` by
    // itself, a navigation of this site, and the cookie goes with it.
    (
        StatusCode::OK,
        [
            (
                header::SET_COOKIE,
                set_cookie(VIEW_COOKIE, &secret, max_age),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Html(HOP_PAGE),
    )
        .into_response()
}

/// The step from `/v/SECRET` to `/view`, a navigation of this site. Its
/// link is for a browser that does not follow the refresh.
pub(super) const HOP_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta http-equiv=\"refresh\" content=\"0;url=/view\"><title>shutup-and-run</title></head>\
<body><p><a href=\"/view\">Open / Abrir</a></p></body></html>";

/// `/view` with no valid link: no cookie at all (another browser, an app's
/// own browser, `/view` typed), or the cookie of a link that ran out, or
/// one that was revoked or replaced.
pub(super) fn no_view_page(link: Option<Option<i64>>) -> String {
    match link {
        None => message_page(
            "This page opens from the link you received, in this same browser. Tap that link again. \
             If it opened inside an app (WhatsApp, Telegram, Instagram, e-mail), use its menu, \
             Open in browser, and tap the link again there.",
            "Esta página abre pelo link que você recebeu, neste mesmo navegador. Toque nele de novo. \
             Se abriu dentro de um app (WhatsApp, Telegram, Instagram, e-mail), use o menu dele, \
             Abrir no navegador, e toque no link de novo lá.",
        ),
        Some(Some(at)) => {
            let day = crate::analysis::date_of(crate::analysis::day_of(at));
            message_page(
                &format!("This link expired on {day} (UTC). Ask for a new one."),
                &format!("Este link venceu em {day} (UTC). Peça um novo."),
            )
        }
        Some(None) => message_page(
            "This link was revoked or replaced. Ask for a new one.",
            "Este link foi revogado ou trocado. Peça um novo.",
        ),
    }
}

pub(super) async fn view_state(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
) -> Response {
    match visitor {
        Visitor::Client(share) => Json(web.client_state(&share)).into_response(),
        Visitor::Admin(_) => refused(StatusCode::UNAUTHORIZED, "a client's link only"),
    }
}

pub(super) async fn view_log(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    UrlPath(id): UrlPath<String>,
) -> Response {
    let Visitor::Client(share) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "a client's link only");
    };
    if !share.can.logs {
        return refused(StatusCode::FORBIDDEN, "this link does not show logs");
    }
    if !job_id_ok(&id) {
        return refused(StatusCode::BAD_REQUEST, "not a job id");
    }
    match web.client_log(&share, &id).await {
        Ok(value) => Json(value).into_response(),
        Err((status, error)) => refused(status, error),
    }
}

pub(super) fn job_id_ok(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JobId {
    pub(super) id: String,
}

/// A client's own job, running now, that its link may `act` on: the link
/// and the job's server; or the refusal.
pub(super) fn client_job_of(
    web: &Web,
    visitor: Visitor,
    id: &str,
    allowed: impl Fn(&Can) -> bool,
    act: &str,
) -> Result<(Share, String), Box<Response>> {
    let Visitor::Client(share) = visitor else {
        return Err(Box::new(refused(
            StatusCode::UNAUTHORIZED,
            "a client's link only",
        )));
    };
    if !allowed(&share.can) {
        return Err(Box::new(refused(
            StatusCode::FORBIDDEN,
            format!("this link does not allow {act}"),
        )));
    }
    if !job_id_ok(id) {
        return Err(Box::new(refused(StatusCode::BAD_REQUEST, "not a job id")));
    }
    match web.job_of(&share, id) {
        Some(server) => Ok((share, server)),
        None => Err(Box::new(refused(
            StatusCode::NOT_FOUND,
            "this job is not running now",
        ))),
    }
}

/// `POST /view/api/screen`: a ticket to the job's screen, watched or with
/// control as the link allows.
pub(super) async fn view_screen(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    headers: HeaderMap,
    Json(form): Json<JobId>,
) -> Response {
    let (share, server) = match client_job_of(&web, visitor, &form.id, |c| c.screen, "the screen") {
        Ok(found) => found,
        Err(answer) => return *answer,
    };
    if web.screens.is_none() {
        return no_screens();
    }
    if let Err(answer) = web
        .monitor
        .probe_screen(&server, &Shown::Job(form.id.clone()))
        .await
    {
        return *answer;
    }
    let grant = Grant {
        who: Who::Link(share.id.clone()),
        server,
        shown: Shown::Job(form.id.clone()),
        identity: String::new(),
        control: share.can.control,
    };
    match web.ticket(grant) {
        Ok(url) => {
            web.note(
                ip,
                &headers,
                &format!("link:{}", share.id),
                &format!("screen:{}", form.id),
            );
            Json(json!({"ok": true, "url": url, "control": share.can.control})).into_response()
        }
        Err(answer) => *answer,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RepeatRef {
    #[serde(rename = "ref")]
    key: String,
}

/// `POST /view/api/advance` (0.3.0): `POST /v1/repeats/{id}/run` when
/// the link allows it, for a repeat the last reading lists, the link shows
/// and that is not running: its wait ends and it is owed the
/// next slot. Nothing that runs is stopped.
pub(super) async fn view_advance(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    headers: HeaderMap,
    Json(form): Json<RepeatRef>,
) -> Response {
    let Visitor::Client(share) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "a client's link only");
    };
    if !share.can.advance {
        return refused(
            StatusCode::FORBIDDEN,
            "this link does not allow starting a repeat early",
        );
    }
    let Some((server, repeat)) = web.repeat_of(&share, &form.key) else {
        return refused(StatusCode::NOT_FOUND, "no such repeat");
    };
    if matches!(repeat["state"].as_str(), Some("running" | "ended")) {
        return refused(StatusCode::CONFLICT, "it is running now");
    }
    let id = repeat["id"].as_str().unwrap_or_default();
    web.note(
        ip,
        &headers,
        &format!("link:{}", share.id),
        &format!("advance:{}", form.key),
    );
    let status = web.monitor.run_repeat_now(&server, id).await;
    if (200..300).contains(&status) {
        Json(json!({"ok": true})).into_response()
    } else {
        // The server's words are the administrator's: the client gets the
        // status only.
        refused(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            "the server did not start it early",
        )
    }
}

/// `POST /view/api/cancel`: `DELETE /v1/jobs/{id}` on the link's server,
/// when the link allows it.
pub(super) async fn view_cancel(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    headers: HeaderMap,
    Json(form): Json<JobId>,
) -> Response {
    let (share, server) = match client_job_of(&web, visitor, &form.id, |c| c.cancel, "cancelling") {
        Ok(found) => found,
        Err(answer) => return *answer,
    };
    web.note(
        ip,
        &headers,
        &format!("link:{}", share.id),
        &format!("cancel:{}", form.id),
    );
    let answer = web.monitor.cancel_job(&server, &form.id).await;
    if answer.status().is_success() {
        Json(json!({"ok": true})).into_response()
    } else {
        // The server's words are the administrator's: the client gets the
        // status only.
        refused(answer.status(), "the server did not cancel the job")
    }
}
