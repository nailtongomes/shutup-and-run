//! Jobs and repeats: the request a job was sent with, used again; a cancel, a
//! stop, a run now.

use super::*;

/// `pushed.json` (mode 600, next to `monitor.json`): the last `MAX_SENT`
/// bursts this monitor sent, as the person wrote them (`{{kv.NAME}}`,
/// `{i}` and `{run}` unfilled, never a value of the store), with the ids
/// the servers gave: what **Reuse** puts back in the push form.
pub const SENT_FILE: &str = "pushed.json";
pub const MAX_SENT: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sent {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub required_env: RequiredEnv,
    pub server: String,
    pub at: i64,
    pub request: Value,
    pub count: u32,
    /// The jobs it started and the repeats it made.
    pub ids: Vec<String>,
}

pub(super) fn read_sent(dir: &Path) -> Vec<Sent> {
    std::fs::read_to_string(dir.join(SENT_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

impl Monitor {
    pub(super) fn note_sent(&self, sent: Sent) {
        let servers: Vec<String> = {
            let book = self.book.lock().expect("book");
            book.servers.iter().map(|s| s.name.clone()).collect()
        };
        let mut all = self.sent.lock().expect("sent");
        // A server taken off the list takes its bursts with it.
        all.retain(|s| servers.contains(&s.server));
        all.push(sent);
        let over = all.len().saturating_sub(MAX_SENT);
        all.drain(..over);
        let text = serde_json::to_string(&*all).unwrap_or_default();
        drop(all);
        if let Err(e) = write_private(&self.dir, SENT_FILE, &text) {
            tracing::warn!(error = %e, "monitor: could not keep the burst for Reuse");
        }
    }

    /// The request of the newest burst that started job or repeat `id` on
    /// `server`.
    pub(super) fn sent_with(&self, server: &str, id: &str) -> Option<Sent> {
        self.sent_as(Some(server), id)
    }

    /// The same, on any server for `None`.
    pub(crate) fn sent_as(&self, server: Option<&str>, id: &str) -> Option<Sent> {
        let all = self.sent.lock().expect("sent");
        all.iter()
            .rev()
            .find(|s| server.is_none_or(|n| s.server == n) && s.ids.iter().any(|x| x == id))
            .cloned()
    }

    /// The requests saved by name.
    pub(crate) fn templates(&self) -> Vec<Template> {
        self.book.lock().expect("book").templates.clone()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReuseForm {
    pub(super) name: String,
    /// A job's id or a repeat's.
    pub(super) ids: Vec<String>,
}

/// `POST /api/reuse`: the request a job (or its repeat) was pushed with
/// from here. `found: false` when another caller pushed it: the page then
/// fills what the server's lists show.
pub(super) async fn reuse(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ReuseForm>,
) -> Response {
    let found = form
        .ids
        .iter()
        .take(4)
        .find_map(|id| monitor.sent_with(&form.name, id));
    match found {
        Some(sent) => Json(json!({
            "ok": true,
            "found": true,
            "at": sent.at,
            "request": sent.request,
            "count": sent.count,
            "required_env": sent.required_env,
        }))
        .into_response(),
        None => Json(json!({"ok": true, "found": false})).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CancelForm {
    pub(super) name: String,
    pub(super) id: String,
}

/// The one change the monitor asks of a server: `DELETE /v1/jobs/{id}`.
pub(super) async fn cancel(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    monitor.cancel_job(&form.name, &form.id).await
}

impl Monitor {
    /// `DELETE /v1/jobs/{id}` on the server named `name`: the page's
    /// Cancel, and a web panel's link allowed to cancel.
    pub(crate) async fn cancel_job(&self, name: &str, id: &str) -> Response {
        cancel_on(self, name, id).await
    }

    /// `POST /v1/repeats/{id}/run` on the server named `name` for a web
    /// panel's link allowed to start a repeat early (0.3.0): the server's
    /// status only, its words are the administrator's. A `401` or `403`
    /// stops that server's calls, as any of the monitor's.
    pub(crate) async fn run_repeat_now(&self, name: &str, id: &str) -> u16 {
        if !job_id_ok(id) {
            return 400;
        }
        self.post_for(name, &format!("/v1/repeats/{id}/run"), None)
            .await
    }

    /// `POST /v1/drain` on the server named `name` for an agent's key that
    /// may pause (0.4.6), the page's Pause and Resume: its status only.
    pub(crate) async fn drain(&self, name: &str, draining: bool) -> u16 {
        let body = json!({"draining": draining});
        self.post_for(name, "/v1/drain", Some(&body)).await
    }

    /// `POST /v1/repeats/{id}/manage` for an agent's key that may hold a
    /// repeat (0.4.11): its status only.
    pub(crate) async fn manage_repeat(&self, name: &str, id: &str, edit: &Value) -> u16 {
        if !job_id_ok(id) {
            return 400;
        }
        self.post_for(name, &format!("/v1/repeats/{id}/manage"), Some(edit))
            .await
    }

    /// The page's Clean of one server, for an agent's key (0.4.11).
    pub(crate) async fn clean(&self, name: &str) -> Response {
        let Some(server) = self.server(name) else {
            return refused(StatusCode::NOT_FOUND, "unknown server");
        };
        let path = "/v1/maintenance/cleanup";
        let answer = relay_server(self, server, reqwest::Method::POST, path, None).await;
        self.wake.notify_one();
        answer
    }

    pub(super) async fn post_for(&self, name: &str, path: &str, body: Option<&Value>) -> u16 {
        let Some(server) = self.server(name) else {
            return 404;
        };
        if self.stopped(&server.name).is_some() {
            return 503;
        }
        let seen = Arc::new(Mutex::new(None));
        let Ok(client) = client(&server.url, &server.fingerprint, seen.clone()) else {
            return 502;
        };
        let answer = send(&client, &server, reqwest::Method::POST, path, body, &seen).await;
        self.wake.notify_one();
        match answer {
            Ok((status, _, body)) => {
                let code = match status {
                    401 => Some(TOKEN_REJECTED),
                    403 if serde_json::from_slice::<Value>(&body).is_err() => Some(BANNED),
                    _ => None,
                };
                if let Some(code) = code {
                    self.mark(&server.name, code, path.to_string());
                }
                status
            }
            Err(_) => 502,
        }
    }
}

/// Read authoritative state after an uncertain cancellation; never resend DELETE.
pub(super) async fn check_repeat(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if let Some(response) = monitor.stopped(&form.name) {
        return response;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(c) => c,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let answer = send(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/v1/repeats/{}", form.id),
        None,
        &seen,
    )
    .await;
    let removed = match answer {
        Ok((404, _, body))
            if serde_json::from_slice::<Value>(&body)
                .ok()
                .is_some_and(|v| v["error"] == "no such repeat") =>
        {
            Some(true)
        }
        Ok((200, _, body))
            if serde_json::from_slice::<Value>(&body)
                .ok()
                .is_some_and(|v| v["id"] == form.id) =>
        {
            Some(false)
        }
        Ok((status @ (401 | 403), _, _)) => {
            monitor.mark(
                &form.name,
                if status == 401 {
                    TOKEN_REJECTED
                } else {
                    BANNED
                },
                "repeat state".into(),
            );
            return refused(
                StatusCode::BAD_GATEWAY,
                "authentication stopped; cancellation outcome unknown",
            );
        }
        _ => None,
    };
    let jobs = call(
        &client,
        &server,
        reqwest::Method::GET,
        "/v1/jobs?state=running",
        &seen,
    )
    .await;
    let job_ended = match jobs {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
            v["jobs"]
                .as_array()
                .map(|rows| !rows.iter().any(|r| r["repeat_id"] == form.id))
        }),
        Err(Fail::Stop(code, detail)) => {
            monitor.mark(&form.name, code, detail);
            None
        }
        _ => None,
    };
    Json(json!({"ok":true, "repeat_removed":removed, "job_ended":job_ended})).into_response()
}

/// `POST /api/repeats/stop`: `DELETE /v1/repeats/{id}` on the server
/// named `name`, after the page's confirmation: no run after this one,
/// and this one ends now.
pub(super) async fn stop_repeat(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    monitor.note_stopped(&form.name, &form.id);
    delete_on(&monitor, &form.name, &format!("/v1/repeats/{}", form.id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CronForm {
    pub(super) cron: String,
    #[serde(default)]
    pub(super) name: Option<String>,
}

/// `POST /api/cron` (0.3.1): a schedule read by the server's own parser
/// (`src/cron.rs`), and its next five starts, on the clock of the server
/// named when its last `/health` says it (`utc_offset_secs`), else on this
/// PC's. Asks nothing of the server.
pub(super) async fn cron_preview(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CronForm>,
) -> Response {
    let cron = match crate::cron::Cron::parse(&form.cron) {
        Ok(cron) => cron,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let server = form
        .name
        .as_deref()
        .and_then(|name| monitor.last_reading(name))
        .and_then(|r| r.health)
        .and_then(|h| h["utc_offset_secs"].as_i64());
    let offset = |at: i64| server.unwrap_or_else(|| crate::lending::offset_secs(None, at));
    let mut at = crate::status::now_unix();
    let mut next = Vec::new();
    while next.len() < 5 {
        match cron.next_after(at, offset) {
            Some(t) => {
                next.push(json!({"at": t, "offset_secs": offset(t)}));
                at = t;
            }
            None => break,
        }
    }
    Json(json!({"ok": true, "next": next, "server_clock": server.is_some()})).into_response()
}

/// `POST /api/repeats/run` (0.2.63): `POST /v1/repeats/{id}/run` on the
/// server named `name`, after the page's confirmation: its wait ends and
/// it is owed the next slot. Nothing that runs is stopped.
pub(super) async fn run_repeat(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if !job_id_ok(&form.id) {
        return refused(StatusCode::BAD_REQUEST, "not a repeat id");
    }
    let path = format!("/v1/repeats/{}/run", form.id);
    relay(&monitor, &form.name, reqwest::Method::POST, &path, None).await
}

pub(super) async fn cancel_on(monitor: &Monitor, name: &str, id: &str) -> Response {
    if !job_id_ok(id) {
        return refused(StatusCode::BAD_REQUEST, "not a job id");
    }
    delete_on(monitor, name, &format!("/v1/jobs/{id}")).await
}

pub(super) async fn delete_on(monitor: &Monitor, name: &str, path: &str) -> Response {
    let Some(server) = monitor.server(name) else {
        return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
    };
    if let Some(answer) = monitor.stopped(&server.name) {
        return answer;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let answer = call(&client, &server, reqwest::Method::DELETE, path, &seen).await;
    monitor.wake.notify_one();
    match answer {
        Ok(body) => Json(json!({
            "ok": true,
            "job": serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
        }))
        .into_response(),
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
            if code == TOKEN_REJECTED || code == BANNED {
                monitor.mark(&server.name, code, detail.clone());
            }
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "code": code,
                    "hint": crate::hints::hint(code),
                    "error": detail,
                })),
            )
                .into_response()
        }
    }
}

// ---------------------------------------------------------------------------
// A task of this PC, as a request for a server
