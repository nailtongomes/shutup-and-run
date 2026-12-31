//! The administrator's side of the clients' links: making, changing and
//! ending them (`/api/web/shares`).

use super::*;

pub(super) async fn list_shares(State(web): State<Arc<Web>>) -> Response {
    let now = crate::status::now_unix();
    // Cloned first: the state reads the monitor's list, and the monitor
    // reads the links while it holds it (lock order: list, then links).
    let shares = web.shares.lock().expect("shares").clone();
    let seen = web.seen.lock().expect("seen").clone();
    let shares: Vec<Value> = shares
        .iter()
        .map(|s| {
            let mut public = s.public(now, web.state_of(s, now));
            if let Some((at, phone)) = seen.get(&s.id) {
                public["seen"] = json!({"at": at, "phone": phone});
            }
            public
        })
        .collect();
    Json(json!({"ok": true, "shares": shares, "servers": web.monitor.server_names(), "access_days": ACCESS_DAYS, "screen": web.screens.is_some()}))
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewShare {
    /// One server, whole; or none and `prefixes` or `client` (0.4.3).
    #[serde(default)]
    server: String,
    #[serde(default)]
    prefixes: Vec<String>,
    #[serde(default)]
    client: String,
    #[serde(default)]
    label: String,
    /// 0: until rotated or revoked.
    #[serde(default)]
    days: u32,
    #[serde(default)]
    can: Can,
}

pub(super) fn label_ok(label: &str) -> bool {
    label.chars().count() <= 60 && !label.chars().any(char::is_control)
}

pub(super) async fn new_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<NewShare>,
) -> Response {
    let names = scope::Names {
        prefixes: form.prefixes,
        client: form.client,
    };
    let (names, bound) = if !form.server.is_empty() {
        if names != scope::Names::default() {
            return refused(StatusCode::BAD_REQUEST, "a server or names, not both");
        }
        let Some(bound) = web.monitor.server_identity(&form.server) else {
            return refused(
                StatusCode::NOT_FOUND,
                format!("no server named {:?}", form.server),
            );
        };
        (names, bound)
    } else {
        match names.checked() {
            Ok(names) => (names, String::new()),
            Err(e) => return refused(StatusCode::BAD_REQUEST, e),
        }
    };
    // The client's name is what the client sees as the title: without it
    // the view would show the server's own name (0.2.58).
    let label = form.label.trim().to_string();
    if label.is_empty() || !label_ok(&label) || form.days > 3650 {
        return refused(
            StatusCode::BAD_REQUEST,
            "the client's name (1 to 60 characters), and 0 to 3650 days",
        );
    }
    let (Ok(id), Ok(secret)) = (random_hex(4), random_hex(32)) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    let now = crate::status::now_unix();
    let share = Share {
        id: id.clone(),
        server: form.server,
        prefixes: names.prefixes,
        client: names.client,
        label,
        sha256: sha256_hex(&secret),
        created: now,
        rotated: None,
        expires: (form.days > 0).then(|| now + i64::from(form.days) * 86_400),
        can: form.can.normal(),
        bound,
    };
    let mut shares = web.shares.lock().expect("shares");
    if shares.len() >= MAX_SHARES {
        return refused(
            StatusCode::BAD_REQUEST,
            format!("at most {MAX_SHARES} links"),
        );
    }
    let mut next = shares.clone();
    next.push(share.clone());
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.note(ip, &headers, "admin", &format!("link_new:{id}"));
    Json(json!({"ok": true, "share": share.public(now, "live"), "path": format!("/v/{secret}")}))
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShareId {
    id: String,
}

pub(super) async fn rotate_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ShareId>,
) -> Response {
    let Ok(secret) = random_hex(32) else {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, "no random source");
    };
    let now = crate::status::now_unix();
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id) else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    share.sha256 = sha256_hex(&secret);
    share.rotated = Some(now);
    let changed = share.clone();
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    let public = changed.public(now, web.state_of(&changed, now));
    web.screens_moved();
    web.note(ip, &headers, "admin", &format!("link_rotated:{}", form.id));
    Json(json!({"ok": true, "share": public, "path": format!("/v/{secret}")})).into_response()
}

/// `POST /api/web/shares/confirm`: a paused link is bound to the server
/// its name names now, after the administrator saw which address that is.
pub(super) async fn confirm_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ShareId>,
) -> Response {
    let now = crate::status::now_unix();
    let Some(server) = web
        .shares
        .lock()
        .expect("shares")
        .iter()
        .find(|s| s.id == form.id)
        .map(|s| s.server.clone())
    else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    let Some(identity) = web.monitor.server_identity(&server) else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {server:?} now: revoke the link, or add the server again"),
        );
    };
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id) else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    share.bound = identity;
    let changed = share.clone();
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.screens_moved();
    web.note(
        ip,
        &headers,
        "admin",
        &format!("link_confirmed:{}", form.id),
    );
    let public = changed.public(now, web.state_of(&changed, now));
    Json(json!({"ok": true, "share": public})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ServerName {
    server: String,
}

/// `POST /api/web/shares/revoke-server`: every link of one server, as when
/// its machine is replaced.
pub(super) async fn revoke_server_shares(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ServerName>,
) -> Response {
    let mut shares = web.shares.lock().expect("shares");
    let next: Vec<Share> = shares
        .iter()
        .filter(|s| s.by_name() || s.server != form.server)
        .cloned()
        .collect();
    let revoked = shares.len() - next.len();
    if revoked > 0 {
        if let Err(e) = web.save_shares(&next) {
            return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        *shares = next;
    }
    drop(shares);
    if revoked > 0 {
        web.drop_client_agents();
        web.screens_moved();
        web.note(
            ip,
            &headers,
            "admin",
            &format!("links_revoked:{}:{revoked}", form.server),
        );
    }
    Json(json!({"ok": true, "revoked": revoked})).into_response()
}

pub(super) async fn revoke_share(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<ShareId>,
) -> Response {
    let mut shares = web.shares.lock().expect("shares");
    let next: Vec<Share> = shares.iter().filter(|s| s.id != form.id).cloned().collect();
    if next.len() == shares.len() {
        return refused(StatusCode::NOT_FOUND, "no such link");
    }
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    web.drop_client_agents();
    web.screens_moved();
    web.note(ip, &headers, "admin", &format!("link_revoked:{}", form.id));
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Permissions {
    id: String,
    can: Can,
}

/// `POST /api/web/shares/permissions`: what a link allows, from the
/// client's next request; a screen it no longer allows closes.
pub(super) async fn share_permissions(
    State(web): State<Arc<Web>>,
    axum::Extension(ip): axum::Extension<IpAddr>,
    headers: HeaderMap,
    Json(form): Json<Permissions>,
) -> Response {
    let now = crate::status::now_unix();
    let mut shares = web.shares.lock().expect("shares");
    let mut next = shares.clone();
    let Some(share) = next.iter_mut().find(|s| s.id == form.id) else {
        return refused(StatusCode::NOT_FOUND, "no such link");
    };
    share.can = form.can.normal();
    let changed = share.clone();
    let can = share.can;
    if let Err(e) = web.save_shares(&next) {
        return refused(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    *shares = next;
    drop(shares);
    let public = changed.public(now, web.state_of(&changed, now));
    web.screens_moved();
    let flags: Vec<&str> = [
        ("logs", can.logs),
        ("screen", can.screen),
        ("control", can.control),
        ("cancel", can.cancel),
        ("upcoming", can.upcoming),
        ("advance", can.advance),
        ("rerun", can.rerun),
    ]
    .iter()
    .filter(|(_, on)| *on)
    .map(|(name, _)| *name)
    .collect();
    web.note(
        ip,
        &headers,
        "admin",
        &format!("link_permissions:{}:{}", form.id, flags.join("+")),
    );
    Json(json!({"ok": true, "share": public})).into_response()
}
