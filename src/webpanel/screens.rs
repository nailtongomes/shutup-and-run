//! The screens' name (0.2.57)
//!
//! A second listener, behind a second name of the proxy (`--screen-url`):
//! noVNC's page comes from the job's container, so it never shares the
//! panel's origin, where its script could call the panel's routes with the
//! visitor's cookie. The panel's page asks for a ticket (`/api/screen`,
//! `/view/api/screen`) and opens `SCREEN_URL/t/TICKET`; the ticket, used
//! once within a minute, becomes a screen of its own (`/x/ID/...`) bound to
//! that browser by the screens' cookie. Every request of a screen asks
//! again whether its session or its link still allows it and its job still
//! runs; an open WebSocket asks on every change of links and sessions and
//! every five seconds, and ends when not. A screen opened to watch goes
//! through `crate::viewonly`: the job never gets its mouse or keyboard.

use super::*;

pub fn screen_router(web: Arc<Web>) -> Router {
    use axum::routing::get;
    Router::new()
        .route("/t/{ticket}", get(redeem))
        .route("/x/{id}/{*rest}", get(screen_pass))
        // The stylesheet and the texts of the desktop's page: no secret, and
        // no answer of the panel.
        .merge(monitor::assets())
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn_with_state(
            web.clone(),
            screen_gate,
        ))
        .with_state(web)
}

pub(super) async fn screen_gate(
    State(web): State<Arc<Web>>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(screens) = &web.screens else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !hosts(request.headers()).any(|h| h == screens.name.host) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if request.method() != Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let ip = web.client_ip(peer(&request), request.headers());
    request.extensions_mut().insert(ip);
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

/// noVNC's page for screen `id`, connected, scaled to the window; view
/// only unless it may control (the page's word; the proxy's is
/// `crate::viewonly`). The WebSocket's path lands on `/x/ID/websockify`
/// whether noVNC resolves it against the page or the root.
pub(super) fn screen_viewer(id: &str, grant: &Grant) -> String {
    if grant.shown == Shown::Desktop {
        return desktop::viewer(id, &grant.server, grant.control);
    }
    let view_only = if grant.control { "" } else { "&view_only=1" };
    format!("/x/{id}/vnc.html?path=../../x/{id}/websockify&autoconnect=1&reconnect=1&resize=scale{view_only}")
}

/// `/t/TICKET`: the ticket, once, becomes a screen of this browser.
pub(super) async fn redeem(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    UrlPath(ticket): UrlPath<String>,
) -> Response {
    let Some(screens) = &web.screens else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = crate::status::now_unix();
    let grant = (ticket.len() <= 128)
        .then(|| {
            screens
                .tickets
                .lock()
                .expect("tickets")
                .remove(&sha256_hex(&ticket))
        })
        .flatten()
        .filter(|(_, until)| *until > now)
        .map(|(grant, _)| grant)
        .filter(|grant| web.grant_ok(grant, now));
    let Some(grant) = grant else {
        if web.waiting(ip, now).is_some() {
            if let Some(what) = web.blocked_line(ip, "screen_blocked") {
                web.note(ip, &headers, "screen", &what);
            }
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
        web.failed(ip, now);
        web.note(ip, &headers, "screen", "screen_refused");
        return (
            StatusCode::NOT_FOUND,
            Html(message_page(
                "This screen's address was used already or is no longer valid. Open the screen again from the page.",
                "Este endereço de tela já foi usado ou não vale mais. Abra a tela de novo pela página.",
            )),
        )
            .into_response();
    };
    // The browser's screens' cookie, kept when it has one: `__Host-` means
    // only this name set it.
    let browser = match cookie(&headers, SCREEN_COOKIE)
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        Some(value) => value.to_string(),
        None => match random_hex(32) {
            Ok(value) => value,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
    };
    let Ok(id) = random_hex(16) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    {
        let mut sessions = screens.sessions.lock().expect("screens");
        sessions.retain(|_, s| s.until > now);
        if sessions.len() >= MAX_SCREENS {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, s)| s.until)
                .map(|(k, _)| k.clone())
            {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            id.clone(),
            ScreenSession {
                grant: grant.clone(),
                browser: sha256_hex(&browser),
                until: now + SCREEN_SECS,
            },
        );
    }
    let how = if grant.control { "control" } else { "watch" };
    web.note(
        ip,
        &headers,
        &grant.label(),
        &format!("screen_opened:{}/{}:{how}", grant.server, grant.what()),
    );
    let cookie = HeaderValue::from_str(&format!(
        "{SCREEN_COOKIE}={browser}; Path=/; Max-Age={SCREEN_SECS}; HttpOnly; Secure; SameSite=Lax"
    ))
    .expect("cookie");
    let Ok(location) = HeaderValue::from_str(&screen_viewer(&id, &grant)) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response()
}

/// `/x/ID/...`: that path of the job's screen, while it may stay open.
pub(super) async fn screen_pass(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    UrlPath((id, rest)): UrlPath<(String, String)>,
    request: Request,
) -> Response {
    let Some(screens) = &web.screens else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let now = crate::status::now_unix();
    let browser = cookie(request.headers(), SCREEN_COOKIE).map(sha256_hex);
    let grant = screens
        .sessions
        .lock()
        .expect("screens")
        .get(&id)
        .filter(|s| s.until > now && browser.as_deref().is_some_and(|b| same_hash(b, &s.browser)))
        .map(|s| (s.grant.clone(), s.until));
    let Some((grant, until)) = grant.filter(|(g, _)| web.grant_ok(g, now)) else {
        return (
            StatusCode::NOT_FOUND,
            "This screen is closed: open it again from the page.",
        )
            .into_response();
    };
    let websocket = crate::screen::is_websocket(request.headers());
    if grant.shown == Shown::Desktop && !websocket {
        return desktop::file(request.headers(), &rest);
    }
    if websocket {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase);
        if origin.as_deref() != Some(screens.name.origin.as_str()) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    // The raw path, still percent-encoded, less `/x/ID`.
    let prefix = format!("/x/{id}");
    let path = request
        .uri()
        .path()
        .strip_prefix(&prefix)
        .unwrap_or("/")
        .to_string();
    if crate::apps::proxy::climbs(&path) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let close: Option<crate::screen::Until> = websocket.then(|| {
        // A watch link's screen is counted while its WebSocket lives.
        let counted = match &grant.who {
            Who::Watch(id) => Some(Watching::new(&web, id)),
            _ => None,
        };
        let asked = (grant.shown == Shown::Desktop).then(|| desktop::Asked {
            web: web.clone(),
            screen: id.clone(),
            server: grant.server.clone(),
            control: grant.control,
            ip,
            headers: request.headers().clone(),
            who: grant.label(),
        });
        let web = web.clone();
        let grant = grant.clone();
        let mut turn = web.screens.as_ref().map(|s| s.turn.subscribe());
        let stop: crate::screen::Until = Box::pin(async move {
            let _counted = counted;
            // First polled when the server has answered: a desktop is on
            // the page's list from then on, and the page may close it.
            let listed = asked.map(desktop::Asked::enter);
            loop {
                match turn.as_mut() {
                    Some(turn) => {
                        tokio::select! {
                            _ = turn.changed() => {}
                            _ = tokio::time::sleep(SCREEN_CHECK) => {}
                        }
                    }
                    None => tokio::time::sleep(SCREEN_CHECK).await,
                }
                let now = crate::status::now_unix();
                let closed = listed.as_ref().is_some_and(|l| !l.open());
                if now >= until || closed || !web.grant_ok(&grant, now) {
                    return;
                }
            }
        });
        stop
    });
    let view_only = (!grant.control).then(crate::viewonly::ViewOnly::new);
    web.monitor
        .screen_request(
            &grant.server,
            &grant.shown,
            &path,
            request,
            close,
            view_only,
        )
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScreenForm {
    name: String,
    id: String,
}

/// `POST /api/screen` on the panel: the administrator's Take control, on
/// the screens' name, with the mouse and the keyboard.
pub(super) async fn admin_screen(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    Json(form): Json<ScreenForm>,
) -> Response {
    let Visitor::Admin(key) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "the administrator only");
    };
    if web.screens.is_none() {
        return no_screens();
    }
    if let Err(answer) = web
        .monitor
        .probe_screen(&form.name, &Shown::Job(form.id.clone()))
        .await
    {
        return *answer;
    }
    let grant = Grant {
        who: Who::Admin(key),
        server: form.name,
        shown: Shown::Job(form.id),
        identity: String::new(),
        control: true,
    };
    match web.ticket(grant) {
        Ok(url) => Json(json!({"ok": true, "url": url})).into_response(),
        Err(answer) => *answer,
    }
}
