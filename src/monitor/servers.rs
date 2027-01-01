//! The state the page reads, and the list of servers: added, edited,
//! removed.

use super::*;

/// The hints in the page's language, which its EN/PT button may have changed.
///
/// `since` is the `tag` of the state the page holds (0.3.13): with nothing
/// changed the answer is `same` and the time, not the whole fleet again. The
/// page asks every few seconds and a server is read every `POLL_SECS`.
/// Compressed: it names servers and jobs, and carries no token or value.
pub(super) async fn state(
    State(monitor): State<Arc<Monitor>>,
    axum::extract::Query(query): axum::extract::Query<StateQuery>,
    headers: HeaderMap,
) -> Response {
    use std::hash::{Hash, Hasher};
    let lang = match query.lang.as_deref() {
        Some("pt") => crate::hints::Lang::Pt,
        Some("en") => crate::hints::Lang::En,
        _ => crate::hints::lang(),
    };
    let mut state = monitor.state(lang);
    // Both clocks out of the tag: they change every second.
    let now = state["now"].take();
    let report_now = state["operations"]["now"].take();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    state.to_string().hash(&mut hasher);
    let tag = format!("{:016x}", hasher.finish());
    if query.since.as_deref() == Some(&tag) {
        return Json(json!({"same": true, "tag": tag, "now": now})).into_response();
    }
    state["now"] = now;
    state["operations"]["now"] = report_now;
    state["tag"] = json!(tag);
    if !takes_gzip(&headers) {
        return Json(state).into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CONTENT_ENCODING, "gzip"),
            (header::VARY, "Accept-Encoding"),
        ],
        gzipped(state.to_string().as_bytes(), 4),
    )
        .into_response()
}

#[derive(Deserialize)]
pub(super) struct StateQuery {
    pub(super) lang: Option<String>,
    pub(super) since: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckForm {
    pub(super) key: String,
}

/// The person says a finding is known (`Observer::acknowledge`).
pub(super) async fn acknowledge(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<AckForm>,
) -> Response {
    let done = monitor
        .observe
        .lock()
        .expect("observe")
        .acknowledge(&form.key);
    match done {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AckServerForm {
    pub(super) server: String,
}

/// Every open finding of one server but a critical one, after the page's
/// confirmation (0.3.0, `Observer::acknowledge_server`).
pub(super) async fn acknowledge_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<AckServerForm>,
) -> Response {
    let done = monitor
        .observe
        .lock()
        .expect("observe")
        .acknowledge_server(&form.server);
    match done {
        Ok(n) => Json(json!({"ok": true, "acknowledged": n})).into_response(),
        Err(e) => refused(StatusCode::CONFLICT, e),
    }
}

pub(super) fn refused(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({"ok": false, "error": error.into()}))).into_response()
}

pub(super) fn checked_display_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("display name must be at most 80 printable characters".into());
    }
    Ok(name.to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ServerForm {
    pub(super) name: String,
    pub(super) url: String,
    /// Empty when an existing server keeps its token.
    #[serde(default)]
    pub(super) token: String,
    #[serde(default)]
    pub(super) fingerprint: String,
    /// The name the page shows; without it, the one kept stays.
    pub(super) display_name: Option<String>,
    /// The same (0.4.10).
    pub(super) labels: Option<Vec<String>>,
}

pub(super) async fn save_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ServerForm>,
) -> Response {
    let name = form.name.trim().to_string();
    if monitor.is_own(form.url.trim()) {
        return refused(
            StatusCode::BAD_REQUEST,
            "that is this monitor's own address: give a server's",
        );
    }
    let before = monitor.server_identity(&name);
    let result = monitor.change(|book| {
        let old = book.servers.iter().position(|s| s.name == name);
        let token = match (form.token.trim(), old) {
            ("", Some(i)) => book.servers[i].token.clone(),
            ("", None) => return Err("the token is missing".to_string()),
            (token, _) => token.to_string(),
        };
        let server = Server {
            name: name.clone(),
            display_name: form
                .display_name
                .or_else(|| old.map(|i| book.servers[i].display_name.clone()))
                .unwrap_or_default(),
            labels: form
                .labels
                .or_else(|| old.map(|i| book.servers[i].labels.clone()))
                .unwrap_or_default(),
            url: form.url,
            token,
            fingerprint: form.fingerprint,
        }
        .checked()?;
        let moved = match old {
            Some(i) => {
                let moved = book.servers[i].url != server.url;
                book.servers[i] = server;
                moved
            }
            None => {
                book.servers.push(server);
                true
            }
        };
        Ok(moved)
    });
    match result {
        Ok(moved) => {
            monitor.forget(&name, moved);
            let after = monitor.server_identity(&name);
            let paused = monitor.pausing(&name, before.as_deref(), after.as_deref());
            Json(json!({"ok": true, "links_paused": paused})).into_response()
        }
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Named {
    pub(super) name: String,
}

pub(super) async fn remove_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<Named>,
) -> Response {
    let before = monitor.server_identity(&form.name);
    let result = monitor.change(|book| {
        let before = book.servers.len();
        book.servers.retain(|s| s.name != form.name);
        if book.servers.len() == before {
            return Err(format!("no server named {:?}", form.name));
        }
        Ok(())
    });
    match result {
        Ok(()) => {
            monitor.forget(&form.name, true);
            let paused = monitor.pausing(&form.name, before.as_deref(), None);
            Json(json!({"ok": true, "links_paused": paused})).into_response()
        }
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

/// After a 401 or a 403 the person asks again by hand, knowing that each
/// wrong try counts toward the server's ban.
pub(super) async fn retry_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<Named>,
) -> Response {
    if monitor.server(&form.name).is_none() {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {:?}", form.name),
        );
    }
    monitor.forget(&form.name, false);
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UrlForm {
    pub(super) url: String,
}

/// The fingerprint a server presents, read with a handshake that is always
/// refused: nothing reaches its HTTP side, no token included. The page
/// asks the person to compare it with what the install printed.
pub(super) async fn read_fingerprint(Json(form): Json<UrlForm>) -> Response {
    // Of the address only: through a relay, the relay's certificate.
    let url = match origin(&form.url) {
        Ok(url) if url.starts_with("https://") => format!("https://{}", address_of(&url)),
        Ok(_) => return refused(StatusCode::BAD_REQUEST, "plain http has no certificate"),
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&url, "", seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let sent = client.get(format!("{url}/health")).send().await;
    let got = seen.lock().expect("seen").clone();
    match (got, sent) {
        (Some(fingerprint), _) => {
            Json(json!({"ok": true, "fingerprint": fingerprint})).into_response()
        }
        (None, Err(e)) => refused(StatusCode::BAD_GATEWAY, chain(&e)),
        (None, Ok(_)) => refused(StatusCode::BAD_GATEWAY, "no certificate was presented"),
    }
}

// ---------------------------------------------------------------------------
// Reuse: the request a job was pushed with, from this monitor
