use crate::bytesize::ByteQty;
use crate::launcher::{metrics_text, LaunchError, LaunchOutcome, LaunchRequest, Launcher};
use crate::store::JobRecord;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

pub(crate) mod automation;
const MAX_BODY: usize = 64 * 1024;

pub fn router(launcher: Arc<Launcher>) -> Router {
    let api = api_router(launcher.clone());
    if launcher.settings().status_page {
        // Its own router: the status page has no token and its own gate.
        api.merge(crate::status::router(launcher))
    } else {
        api
    }
}

/// The API alone, with its token: also what the relay reaches (`src/reach.rs`),
/// which never gets the local page.
pub(crate) fn api_router(launcher: Arc<Launcher>) -> Router {
    let mut router = Router::new();
    // A server's own: elsewhere the cleanup runs by itself once a day, and
    // the daemon's other images and volumes are its owner's.
    if launcher.settings().server {
        router = router
            .route("/v1/maintenance/cleanup", post(cleanup))
            .route(
                "/v1/admin/slots",
                get(crate::capacity::read).put(crate::capacity::update),
            )
            .route("/v1/admin/slots/history", get(crate::capacity::history))
            .route("/v1/admin/checks", get(crate::capacity::checks))
            .route("/v1/diagnostics", get(diagnostics))
            .route("/v1/repeats", get(list_repeats))
            .route(
                "/v1/repeats/{id}/manage",
                get(automation::inspect).post(automation::manage),
            )
            .route(
                "/v1/repeats/{id}",
                get(repeat_status)
                    .delete(stop_repeat)
                    .patch(edit_repeat_env),
            )
            .route("/v1/repeats/{id}/environment", get(repeat_environment))
            .route("/v1/repeats/{id}/request", get(automation::whole))
            .route("/v1/repeats/{id}/run", post(run_repeat))
            .route("/v1/upgrade", post(upgrade));
    }
    router
        .route("/health", get(health))
        .route("/v1/images/pull", post(prepare_image).get(image_state))
        .route("/metrics", get(metrics))
        .route("/v1/jobs", post(create_job).get(list_jobs))
        .route("/v1/jobs/{id}", get(job_status).delete(cancel_job))
        .route("/v1/drain", post(set_drain))
        .merge(crate::screen::api_routes())
        .merge(crate::desktop::api_routes())
        .merge(crate::local::api_routes())
        .merge(crate::outputs::api_routes())
        .merge(crate::robotfiles::api_routes())
        .merge(crate::restart::api_routes())
        .merge(crate::permits::api_routes())
        .merge(crate::apps::api_routes())
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .layer(from_fn_with_state(launcher.clone(), require_auth))
        .layer(axum::middleware::from_fn(
            crate::request_id::correlate_worker,
        ))
        .with_state(launcher)
}

async fn require_auth(
    State(launcher): State<Arc<Launcher>>,
    request: Request<Body>,
    next: Next,
) -> Response {
    let ip = client_ip(&request, launcher.settings().trust_forwarded);
    match launcher.ban_until(&ip) {
        Ok(Some(_)) => return StatusCode::FORBIDDEN.into_response(),
        Ok(None) => {}
        Err(_) => {
            return error_body(StatusCode::BAD_GATEWAY, "job history is unavailable", None);
        }
    }
    if !authorized(request.headers(), &launcher) {
        match launcher.note_auth_failure(&ip) {
            Ok(crate::store::Strike::Banned { until }) => {
                tracing::warn!(%ip, until, "banned after repeated authentication failures");
            }
            Ok(crate::store::Strike::Failed { count }) => {
                tracing::warn!(%ip, count, "authentication failed");
            }
            Err(err) => tracing::warn!(error = %err, "could not record an authentication failure"),
        }
        return unauthorized();
    }
    if let Err(err) = launcher.clear_auth_failures(&ip) {
        tracing::warn!(error = %err, "could not clear authentication failures");
    }
    if crate::apps::proxy::strays(request.headers(), request.uri().path()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    next.run(request).await
}

fn client_ip(request: &Request<Body>, trust_forwarded: bool) -> String {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| normalize_ip(info.0.ip()))
        .unwrap_or_else(|| "0.0.0.0".into());
    if !trust_forwarded {
        return peer;
    }
    let Some(raw) = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    else {
        return peer;
    };
    let first = raw.split(',').next().unwrap_or("").trim();
    first.parse::<IpAddr>().map(normalize_ip).unwrap_or(peer)
}

fn normalize_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(|v4| v4.to_string())
            .unwrap_or_else(|| v6.to_string()),
        other => other.to_string(),
    }
}

async fn health(State(launcher): State<Arc<Launcher>>) -> Response {
    match launcher.slots().await {
        Ok(slots) => {
            let mut body = json!({
                "status": if slots.draining { "draining" } else { "ok" },
                "version": env!("CARGO_PKG_VERSION"),
                "draining": slots.draining,
                "slots_total": slots.total,
                "slots_used": slots.used,
                "slots_free": slots.free,
                "mode": if launcher.managed_mode().unwrap_or(false) { "managed" } else { "jobs" },
                "machine": launcher.machine_health(),
            });
            // A server's: how many repeats it keeps, and how many are owed
            // a slot now (`slots_free` already leaves those out).
            if launcher.settings().server {
                let store = launcher.store();
                body["capacity_admin"] = json!(true);
                // 0.4.8: when the pause began, and when it ends by itself.
                body["draining_since"] = json!(launcher.paused_since());
                body["draining_until"] = json!(launcher.paused_until());
                body["max_jobs_per_key"] = json!(launcher.settings().max_jobs_per_key);
                body["repeats"] = json!(store.repeat_count().unwrap_or(0));
                body["repeats_waiting"] = json!(slots.waiting);
                // 0.2.63: giving their turn to pushes, and lent to one.
                body["repeats_yielding"] = json!(store
                    .repeats_yielding(launcher.now(), launcher.demand())
                    .unwrap_or(0));
                body["repeats_lent"] = json!(store.repeats_lent().unwrap_or(0));
                // 0.3.1: of `repeats`, those with a schedule (`cron`), and
                // the clock it is read on: its offset from UTC now.
                body["repeats_scheduled"] = json!(store.repeats_scheduled().unwrap_or(0));
                body["utc_offset_secs"] = json!(crate::lending::offset_secs(None, launcher.now()));
                // 0.2.68: a remote update holds admission now, and when the
                // last one ended without ending this process.
                body["upgrading"] = json!(launcher.upgrading());
                body["upgrade_failed_at"] = json!(launcher.upgrade_failed_at());
                // 0.3.15: the last lines of the install script.
                body["upgrade_failed_why"] = json!(launcher.upgrade_failed_why());
                // 0.4.2: what this service itself takes from the machine.
                body["own_use"] = launcher.usage.health();
                // 0.3.12: a Windows server whose desktop the panel may open.
                // 0.3.13: how it last answered, `ready` or a `DESKTOP_*` code.
                // 0.3.16: a Windows server that runs scripts of its own folder.
                body["local_scripts"] = json!(launcher.settings().local_scripts.is_some());
                // 0.4.10: it takes the light image of small scripts, and a
                // Windows server has the Python for it.
                let settings = launcher.settings();
                body["quick_scripts"] = json!(
                    settings.quick_scripts
                        && (!settings.scripts
                            || crate::quick::python_answers(&settings.python).await)
                );
                // 1.1.0: what its robots keep, and the most they may.
                body["robot_files"] = launcher.files_health();
                // 1.5.0: its micro apps, whose slots are out of `slots_total`.
                body["apps"] = launcher.apps_health();
                // 0.4.1: what keeps it from coming back, or staying, by itself.
                if launcher.settings().scripts {
                    body["windows_attention"] = json!(crate::ready::read().codes());
                    body["local_outputs"] = json!(launcher.settings().local_outputs.is_some());
                    body["uptime_secs"] = json!(crate::restart::uptime_secs());
                }
                // 1.4.0: what the panel may change of what it lets be done.
                crate::permits::health(&launcher, &mut body);
                body["desktop_state"] = json!(crate::desktop::Health::state(&launcher));
            }
            (StatusCode::OK, Json(body)).into_response()
        }
        Err(_) => {
            let draining = launcher.draining().unwrap_or(false);
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": "docker is unavailable",
                    "draining": draining,
                })),
            )
                .into_response()
        }
    }
}

/// A server's look at its own host (`src/diagnostics.rs`): read only,
/// collected at most once a minute.
async fn diagnostics(State(launcher): State<Arc<Launcher>>) -> Response {
    let runtime = launcher.runtime().clone();
    (
        StatusCode::OK,
        Json(crate::diagnostics::read(runtime.as_ref()).await),
    )
        .into_response()
}

async fn metrics(State(launcher): State<Arc<Launcher>>) -> Response {
    let slots = match launcher.slots().await {
        Ok(slots) => slots,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "docker is unavailable\n",
            )
                .into_response();
        }
    };
    let counts = match launcher.counts() {
        Ok(counts) => counts,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "job history is unavailable\n",
            )
                .into_response();
        }
    };
    let more = launcher.metrics_more().await.unwrap_or_default();
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        format!("{}{more}", metrics_text(slots, counts)),
    )
        .into_response()
}

async fn create_job(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let mut value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(_) => {
            return error_body(
                StatusCode::BAD_REQUEST,
                "invalid JSON",
                Some(json!({"reason": "bad_request"})),
            )
        }
    };
    if let Some(message) = bad_size(&value) {
        return bad_request(&message);
    }
    if let Some(plan) = value.as_object_mut().and_then(|map| map.remove("repeat")) {
        return create_repeat(&launcher, value, plan).await;
    }
    let request = match launch_request_from_value(value) {
        Ok(request) => request,
        Err(_) => {
            return error_body(
                StatusCode::BAD_REQUEST,
                "invalid JSON",
                Some(json!({"reason": "bad_request"})),
            )
        }
    };
    match launcher.launch(request).await {
        Ok(LaunchOutcome::Created(job)) => {
            (StatusCode::ACCEPTED, Json(job_json(&job, false))).into_response()
        }
        // 0.4.11: with what it printed, so that asking again tells how the
        // last run went.
        Ok(LaunchOutcome::Existing(job)) => {
            let job = match launcher.job(&job.id, true).await {
                Ok(Some(now)) => now,
                _ => job,
            };
            (StatusCode::OK, Json(job_json(&job, true))).into_response()
        }
        Err(err) => refusal(err),
    }
}

/// The size that cannot be read, by name: "invalid JSON" sent people to look
/// for a missing comma (0.4.13). And a memory of a few bytes, which is one
/// written without its unit: with the number as it was written.
fn bad_size(request: &Value) -> Option<String> {
    let memory = match &request["memory"] {
        Value::String(text) => text.trim().replace(',', "."),
        Value::Number(number) if number.is_u64() => number.to_string(),
        _ => String::new(),
    };
    if memory.parse().is_ok_and(|n: f64| n > 0.0 && n <= 1024.0) {
        return Some(format!(
            "memory {memory} has no unit, and is bytes: did you mean \"{memory}g\"?"
        ));
    }
    ["memory", "shm"].into_iter().find_map(|field| {
        let value = request.get(field).filter(|v| !v.is_null())?;
        ByteQty::deserialize(value).err()?;
        Some(format!(
            "{field} is not a size: write \"2g\", \"1.7g\" or \"512m\", or a whole number of bytes"
        ))
    })
}

fn bad_request(message: &str) -> Response {
    error_body(
        StatusCode::BAD_REQUEST,
        message,
        Some(json!({"reason": "bad_request"})),
    )
}

/// `POST /v1/jobs` with `repeat`, on a server: the first run now, then the
/// same request again after each run ends (`src/repeat.rs`). `job_key`
/// names the repeat, not a run: sent again, it answers `200` with the
/// repeat that has it, and starts nothing.
async fn create_repeat(launcher: &Arc<Launcher>, mut value: Value, plan: Value) -> Response {
    if !launcher.settings().server {
        return bad_request(
            "repeat is for a server (resource_profile = \"server\"): this machine does not repeat jobs",
        );
    }
    let plan = match crate::repeat::Plan::parse(plan) {
        Ok(plan) => plan,
        Err(message) => return bad_request(&message),
    };
    // 0.4.14: kept, and not started until it is resumed.
    let paused = match value.as_object_mut().and_then(|map| map.remove("paused")) {
        None => false,
        Some(Value::Bool(paused)) => paused,
        Some(_) => return bad_request("paused is true or false"),
    };
    let key = match value.as_object_mut().and_then(|map| map.remove("job_key")) {
        None | Some(Value::Null) => None,
        Some(Value::String(key)) => match crate::launcher::validate_job_key(Some(key)) {
            Ok(key) => key,
            Err(err) => return refusal(err),
        },
        Some(_) => return bad_request("invalid JSON"),
    };
    if let Some(meta) = value.get("metadata") {
        if !automation::valid_metadata(meta) {
            return bad_request("invalid repeat metadata");
        }
    }
    let request = match automation::launch(value.clone()) {
        Ok(request) => request,
        Err(_) => return bad_request("invalid JSON"),
    };
    let store = launcher.store();
    if let Some(key) = &key {
        match store.repeat_by_key(key) {
            Ok(Some(row)) => {
                let mut view = crate::repeat::view(store, &row, launcher.now(), launcher.demand());
                // 0.4.11: what its last run printed, as a job's own answer.
                if let Some(last) = row.last_job.as_deref() {
                    if let Ok(Some(job)) = launcher.job(last, true).await {
                        view["logs"] = json!(job.logs.unwrap_or_default());
                    }
                }
                return (StatusCode::OK, Json(view)).into_response();
            }
            Ok(None) => {}
            Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
        }
    }
    let id = crate::launcher::random_id();
    let stored = value.to_string();
    let plan_text = serde_json::to_string(&plan).unwrap_or_default();
    // 0.3.1: a schedule starts nothing now. It is kept with its first
    // start, `201` with the repeat; when that comes it is owed a slot. A
    // paused one (0.4.14) is kept the same way, whatever its kind.
    let cron = plan.schedule();
    if paused || cron.is_some() {
        let now = launcher.now();
        let next_at = cron.map_or(now, |c| crate::repeat::next_scheduled(&c, now));
        let row = crate::store::RepeatRow {
            paused_until: if paused { crate::repeat::NOT_DUE } else { 0 },
            env_revision: 0,
            env_edit_id: None,
            id: id.clone(),
            job_key: key.clone(),
            request: stored,
            plan: plan_text,
            created_at: now,
            runs: 0,
            failures: 0,
            last_job: None,
            accounted_job: None,
            next_at,
            note: None,
            lent_to: None,
            may_yield: false,
        };
        return match launcher.schedule_repeat(request, row).await {
            Ok(row) => {
                tracing::info!(repeat = %id, next_at = row.next_at, "repeat created, nothing started");
                let view = crate::repeat::view(store, &row, now, launcher.demand());
                (StatusCode::CREATED, Json(view)).into_response()
            }
            Err(err) => refusal(err),
        };
    }
    let repeating = crate::launcher::Repeating::New {
        id: &id,
        job_key: key.as_deref(),
        request: &stored,
        plan: &plan_text,
    };
    match launcher.launch_repeating(request, repeating).await {
        Ok(job) => {
            tracing::info!(repeat = %id, id = %job.id, image = %job.image, "repeat created");
            let mut body = job_json(&job, false);
            body["repeat_id"] = json!(id);
            body["repeat"] = json!(plan);
            (StatusCode::ACCEPTED, Json(body)).into_response()
        }
        Err(err) => refusal(err),
    }
}

/// `GET /v1/repeats`: every repeat of this server, as `repeat::view` shows
/// it: never its env, command or callback.
async fn list_repeats(State(launcher): State<Arc<Launcher>>) -> Response {
    let store = launcher.store();
    let limit = launcher.job_slots();
    match store.repeats() {
        Ok(rows) => {
            let now = launcher.now();
            let demand = launcher.demand();
            let mut repeats: Vec<Value> = rows
                .iter()
                .map(|row| crate::repeat::view(store, row, now, demand))
                .collect();
            // Preserve the usual display order while ranking the waiting
            // positions by the same due time used by the scheduler.
            let mut waiting: Vec<_> = repeats
                .iter()
                .enumerate()
                .filter(|(_, row)| row["state"] == "waiting")
                .map(|(index, row)| (index, row["next_at"].as_i64()))
                .collect();
            waiting.sort_by_key(|&(_, next_at)| next_at);
            for (place, (index, _)) in waiting.into_iter().enumerate() {
                repeats[index]["waiting_place"] = json!(place + 1);
            }
            Json(json!({
                "limit": limit,
                "waiting": store.repeats_waiting(now, demand).unwrap_or(0),
                "yielding": store.repeats_yielding(now, demand).unwrap_or(0),
                "lent": store.repeats_lent().unwrap_or(0),
                "scheduled": store.repeats_scheduled().unwrap_or(0),
                "scheduled_limit": crate::repeat::MAX_SCHEDULED,
                "repeats": repeats,
            }))
            .into_response()
        }
        Err(err) => error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    }
}

async fn repeat_status(State(launcher): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    let store = launcher.store();
    match store.repeat(&id) {
        Ok(Some(row)) => Json(crate::repeat::view(
            store,
            &row,
            launcher.now(),
            launcher.demand(),
        ))
        .into_response(),
        Ok(None) => error_body(StatusCode::NOT_FOUND, "no such repeat", None),
        Err(err) => error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    }
}

fn environment_reply(row: &crate::store::RepeatRow, values: bool) -> Response {
    let body = if values {
        crate::repeat_env::with_values(row)
    } else {
        crate::repeat_env::metadata(row)
    };
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[derive(serde::Deserialize)]
struct EnvironmentQuery {
    #[serde(default)]
    values: bool,
}

/// Names and edit revision; with `?values=true` (0.3.11) the kept values
/// too, so whoever only lists names never receives a secret unasked.
async fn repeat_environment(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
    Query(query): Query<EnvironmentQuery>,
) -> Response {
    match launcher.store().repeat(&id) {
        Ok(Some(row)) => environment_reply(&row, query.values),
        Ok(None) => error_body(StatusCode::NOT_FOUND, "no such repeat", None),
        Err(_) => error_body(StatusCode::BAD_GATEWAY, "repeat history unavailable", None),
    }
}

async fn edit_repeat_env(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let patch: crate::repeat_env::Patch = match serde_json::from_slice(&body) {
        Ok(patch) => patch,
        Err(_) => return bad_request("invalid environment edit JSON"),
    };
    if let Err(e) = patch.check() {
        return bad_request(e);
    }
    // The scheduler reads the kept request under this same lock. An already
    // admitted job owns its old StartSpec, so no running process is changed.
    let _one = launcher.managed_pass.lock().await;
    let store = launcher.store();
    let row = match store.repeat(&id) {
        Ok(Some(row)) => row,
        Ok(None) => return error_body(StatusCode::NOT_FOUND, "no such repeat", None),
        Err(_) => return error_body(StatusCode::BAD_GATEWAY, "repeat history unavailable", None),
    };
    let request = match patch.updated(&row) {
        Ok(value) => value,
        Err(e) => return bad_request(&e),
    };
    // 0.3.8: a change beyond the environment is checked as a push is.
    if !patch.request.is_empty() {
        let checked = match automation::launch(request.clone()) {
            Ok(req) => launcher.check_repeat_request(req).await,
            Err(_) => return bad_request("a request field has the wrong type or form"),
        };
        if let Err(err) = checked {
            return refusal(err);
        }
    }
    let replay = row.env_edit_id.as_deref() == Some(&patch.edit_id)
        && row.env_revision == patch.revision + 1
        && serde_json::from_str::<Value>(&row.request).ok().as_ref() == Some(&request);
    if replay {
        // A replay changes nothing and stops nothing, `apply` or not.
        return edit_reply(&row, patch.apply.map(|_| "unchanged"));
    }
    if row.env_revision != patch.revision || row.env_edit_id.as_deref() == Some(&patch.edit_id) {
        return error_body(
            StatusCode::CONFLICT,
            "environment changed; reload before saving",
            Some(
                json!({"code":"REPEAT_ENV_CONFLICT", "hint":crate::hints::hint("REPEAT_ENV_CONFLICT")}),
            ),
        );
    }
    match store.edit_repeat_env(&id, patch.revision, &request.to_string(), &patch.edit_id) {
        Ok(true) => {
            let mut edited = row;
            edited.env_revision += 1;
            edited.env_edit_id = Some(patch.edit_id);
            edited.request = request.to_string();
            let fields: Vec<&str> = patch.request.keys().map(String::as_str).collect();
            tracing::info!(repeat = %id, revision = edited.env_revision, ?fields, apply = ?patch.apply, "repeat edited");
            let run = match patch.apply {
                Some(crate::repeat_env::Apply::Now) => {
                    Some(apply_now(&launcher, &edited, _one).await)
                }
                Some(crate::repeat_env::Apply::Next) => Some("next"),
                None => None,
            };
            edit_reply(&edited, run)
        }
        Ok(false) => error_body(
            StatusCode::CONFLICT,
            "environment changed; reload before saving",
            Some(
                json!({"code":"REPEAT_ENV_CONFLICT", "hint":crate::hints::hint("REPEAT_ENV_CONFLICT")}),
            ),
        ),
        Err(_) => error_body(
            StatusCode::BAD_GATEWAY,
            "repeat history unavailable; read edit state before retrying",
            None,
        ),
    }
}

/// The edit's metadata and, when `apply` was given, what became of the run
/// (0.3.8): `next`, `unchanged` (a replay), `paused`, `started` (owed the
/// next slot), `restarted` (the run that had not ended was stopped, and
/// the repeat is owed the next slot) or `not_stopped`.
fn edit_reply(row: &crate::store::RepeatRow, run: Option<&'static str>) -> Response {
    let mut body = crate::repeat_env::metadata(row);
    if let Some(run) = run {
        body["run"] = json!(run);
    }
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `"apply": "now"` once the edit is kept: the run that has not ended is
/// stopped (`launcher_kill`, not a failure in the repeat's stats) and the
/// repeat is owed the next slot, as `POST /v1/repeats/{id}/run` does; a
/// paused one keeps its pause. Its next run reads the edited request.
async fn apply_now(
    launcher: &Arc<Launcher>,
    row: &crate::store::RepeatRow,
    one: tokio::sync::MutexGuard<'_, ()>,
) -> &'static str {
    let now = launcher.now();
    if row.paused_until > now {
        return "paused";
    }
    let store = launcher.store();
    let running = match row.last_job.as_deref() {
        Some(last) => match launcher.job(last, false).await {
            Ok(Some(job)) if !job.is_finished() => Some(last.to_string()),
            Ok(_) => None,
            Err(_) => return "not_stopped",
        },
        None => None,
    };
    let mut outcome = "started";
    if let Some(job) = &running {
        // Not under the pass's lock: a stop waits for Docker.
        drop(one);
        match launcher.stop(job).await {
            Ok(_) => outcome = "restarted",
            Err(err) => {
                tracing::warn!(repeat = %row.id, job = %job, error = %err, "edited repeat: its run was not stopped");
                return "not_stopped";
            }
        }
        let _again = launcher.managed_pass.lock().await;
        // A run started meanwhile already reads the edited request.
        match store.repeat(&row.id) {
            Ok(Some(now_row)) if now_row.last_job.as_deref() == Some(job.as_str()) => {}
            _ => return outcome,
        }
        if store.repeat_run_now(&row.id, launcher.now()).is_err() {
            return "next";
        }
    } else if store.repeat_run_now(&row.id, now).is_err() {
        return "next";
    } else {
        drop(one);
    }
    launcher.managed_changed.notify_one();
    outcome
}

/// `DELETE /v1/repeats/{id}`: no run after this one, and this one ends now
/// (as `DELETE /v1/jobs/{id}` ends it). The request it kept is deleted.
async fn stop_repeat(State(launcher): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    let store = launcher.store();
    // Read under the scheduler's lock: its last run may change while waiting.
    let one = launcher.managed_pass.lock().await;
    let row = match store.repeat(&id) {
        Ok(row) => row,
        Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    };
    let job = match row
        .as_ref()
        .and_then(|r| r.last_job.clone())
        .map(|id| Ok(Some(id)))
        .unwrap_or_else(|| store.repeat_last_job(&id))
    {
        Ok(job) => job,
        Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    };
    if let Err(err) = store.delete_repeat(&id) {
        return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None);
    }
    drop(one);
    let job_stopped = match job.as_deref() {
        Some(job) => match launcher.stop(job).await {
            Ok(stopped) => stopped,
            Err(err) => {
                tracing::warn!(repeat = %id, error = %err, "repeat stopped; its run could not be");
                false
            }
        },
        None => false,
    };
    let job_ended = match job.as_deref() {
        None => Some(true),
        Some(id) => store.get(id).ok().flatten().map(|j| j.is_finished()),
    };
    tracing::info!(repeat = %id, job_stopped, "repeat stopped");
    Json(json!({"id": id, "stopped": true, "job_stopped": job_stopped, "job_ended": job_ended, "already_removed": row.is_none()})).into_response()
}

/// `POST /v1/repeats/{id}/run` (0.2.63): its wait ends now, whatever it
/// was (interval, backoff, giving or lent turn), and it is owed the next
/// slot. Nothing that runs is stopped; a repeat whose run has not ended is
/// `409` `REPEAT_RUNNING`.
async fn run_repeat(State(launcher): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    let store = launcher.store();
    // Under the pass's lock, so it does not count the last run meanwhile.
    let one = launcher.managed_pass.lock().await;
    let row = match store.repeat(&id) {
        Ok(Some(row)) => row,
        Ok(None) => return error_body(StatusCode::NOT_FOUND, "no such repeat", None),
        Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    };
    if row.paused_until > launcher.now() {
        return error_body(
            StatusCode::CONFLICT,
            "repeat paused",
            Some(json!({"code":"REPEAT_PAUSED"})),
        );
    }
    if let Some(last) = row.last_job.as_deref() {
        if launcher
            .job(last, false)
            .await
            .ok()
            .flatten()
            .is_some_and(|job| !job.is_finished())
        {
            return error_body(
                StatusCode::CONFLICT,
                "this repeat's run has not ended",
                Some(json!({"code": "REPEAT_RUNNING", "job": last})),
            );
        }
    }
    let now = launcher.now();
    if let Err(err) = store.repeat_run_now(&id, now) {
        return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None);
    }
    drop(one);
    tracing::info!(repeat = %id, "repeat asked to run now");
    launcher.managed_changed.notify_one();
    match store.repeat(&id) {
        Ok(Some(row)) => {
            Json(crate::repeat::view(store, &row, now, launcher.demand())).into_response()
        }
        Ok(None) => error_body(StatusCode::NOT_FOUND, "no such repeat", None),
        Err(err) => error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    }
}

/// A refused push: its status, its message, and `reason`, the stable word
/// of each refusal (`no_slots`, `image_not_present`, ...), the label of
/// `shutup_and_run_refusals_total`. A refusal that clears by waiting
/// (`429`, `503`) also has `Retry-After`, in seconds.
fn refusal(err: LaunchError) -> Response {
    let reason = crate::launcher::refusal_reason(&err);
    let retry = crate::launcher::retry_after_secs(&err);
    let body = |status: StatusCode, error: &str, extra: Option<Value>| {
        let mut extra = extra.unwrap_or_else(|| json!({}));
        extra["reason"] = json!(reason);
        error_body(status, error, Some(extra))
    };
    let mut response = match err {
        LaunchError::BadRequest(msg) => body(StatusCode::BAD_REQUEST, &msg, None),
        LaunchError::Forbidden => body(StatusCode::FORBIDDEN, "image is not allowlisted", None),
        LaunchError::NoSlots {
            total,
            used,
            waiting,
        } => {
            let mut extra = json!({
                "slots_total": total,
                "slots_used": used,
                "slots_free": total.saturating_sub(used + waiting),
            });
            // Only on a server whose repeats wait: the slots look free, and
            // are theirs.
            if waiting > 0 {
                extra["repeats_waiting"] = json!(waiting);
            }
            body(StatusCode::TOO_MANY_REQUESTS, "no free slots", Some(extra))
        }
        LaunchError::RepeatsFull { limit, scheduled } => body(
            StatusCode::CONFLICT,
            &LaunchError::RepeatsFull { limit, scheduled }.to_string(),
            Some(json!({"code": "REPEATS_FULL", "limit": limit})),
        ),
        LaunchError::Draining => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "draining",
            Some(json!({"draining": true})),
        ),
        LaunchError::LowResources(shortage) => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "insufficient resources",
            Some(json!({
                "resource": shortage.resource,
                "free_bytes": shortage.free_bytes,
                "needed_bytes": shortage.needed_bytes,
            })),
        ),
        LaunchError::Committed(committed) => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "memory committed",
            Some(json!({
                "code": "JOBS_MEMORY_COMMITTED",
                "committed_bytes": committed.committed_bytes,
                "quota_bytes": committed.quota_bytes,
                "needed_bytes": committed.needed_bytes,
            })),
        ),
        // Too many of this caller's own: 429 like a full machine, with the
        // key, so the caller puts this one back in its queue.
        LaunchError::KeyBusy(busy) => body(
            StatusCode::TOO_MANY_REQUESTS,
            "concurrency key busy",
            Some(json!({
                "code": "CONCURRENCY_KEY_BUSY",
                "concurrency_key": busy.concurrency_key,
                "running": busy.running,
                "limit": busy.limit,
            })),
        ),
        // One runs with that folder: later. The other two wait for a person.
        LaunchError::Files(refusal) => {
            use crate::robotfiles::{Refusal, FULL, IN_USE, OFF};
            let said = refusal.to_string();
            let (status, extra) = match refusal {
                Refusal::Off => (StatusCode::CONFLICT, json!({"code": OFF})),
                Refusal::InUse { robot, job } => (
                    StatusCode::TOO_MANY_REQUESTS,
                    json!({"code": IN_USE, "robot": robot, "job": job}),
                ),
                Refusal::Full { used, limit } => (
                    StatusCode::CONFLICT,
                    json!({"code": FULL, "used_bytes": used, "limit_bytes": limit}),
                ),
            };
            body(status, &said, Some(extra))
        }
        LaunchError::UserActive(active) => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "user active",
            Some(json!({
                "idle_secs": active.idle_secs,
                "needed_secs": active.needed_secs,
            })),
        ),
        LaunchError::NotLending(hold) => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "not lending now",
            Some(json!({"code": hold.code, "detail": hold.detail})),
        ),
        // Both are "not now, on this machine": 503, like the other waits. The
        // caller cannot lift either; the second needs a person at the machine.
        LaunchError::SafetyBlocked(reasons) => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "blocked for safety",
            Some(json!({"code": "SAFETY_BLOCKED", "reasons": reasons})),
        ),
        LaunchError::AuthorizationRequired(reasons) => body(
            StatusCode::SERVICE_UNAVAILABLE,
            "authorization required",
            Some(json!({
                "code": crate::safety::AUTHORIZATION_REQUIRED,
                "notice_version": crate::safety::NOTICE_VERSION,
                "reasons": reasons,
            })),
        ),
        // Not "later": the machine was set to run its own containers, and
        // only a person at it changes that.
        LaunchError::ManagedMode => body(
            StatusCode::CONFLICT,
            "managed mode",
            Some(json!({"code": "MANAGED_MODE"})),
        ),
        err @ (LaunchError::JobsMode | LaunchError::AlreadyRunning) => {
            body(StatusCode::BAD_GATEWAY, &err.to_string(), None)
        }
        LaunchError::Unavailable(msg) => body(StatusCode::BAD_GATEWAY, &msg, None),
        // The machine is set to run only images prepared on it, and this
        // one is not: prepare it, then send the job again.
        LaunchError::ImageNotPresent(image) => body(
            StatusCode::CONFLICT,
            "image not present",
            Some(json!({"code": "IMAGE_NOT_PRESENT", "image": image})),
        ),
    };
    if let Some(secs) = retry {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from(secs));
    }
    response
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageBody {
    image: String,
}

#[derive(Debug, Deserialize)]
struct ImageQuery {
    image: Option<String>,
}

/// `POST /v1/images/pull` `{"image": "..."}`: starts pulling an allowlisted
/// image for the jobs to come and answers at once, `202`. Asked again
/// while it pulls, it answers the same pull.
async fn prepare_image(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let Ok(ImageBody { image }) = serde_json::from_slice::<ImageBody>(&body) else {
        return error_body(StatusCode::BAD_REQUEST, "invalid JSON", None);
    };
    match launcher.prepare_image(&image).await {
        Ok(prepare) => (StatusCode::ACCEPTED, Json(json!(prepare))).into_response(),
        Err(LaunchError::Forbidden) => {
            error_body(StatusCode::FORBIDDEN, "image is not allowlisted", None)
        }
        Err(LaunchError::Draining) => refusal(LaunchError::Draining),
        Err(err) => error_body(StatusCode::BAD_REQUEST, &err.to_string(), None),
    }
}

/// `GET /v1/images/pull?image=...`: `pulling`, `ready`, `failed` (with
/// `error`) or `absent`.
async fn image_state(
    State(launcher): State<Arc<Launcher>>,
    Query(query): Query<ImageQuery>,
) -> Response {
    let Some(image) = query.image else {
        return error_body(StatusCode::BAD_REQUEST, "image is required", None);
    };
    match launcher.image_state(&image).await {
        Ok(prepare) => (StatusCode::OK, Json(json!(prepare))).into_response(),
        Err(LaunchError::Unavailable(msg)) => error_body(StatusCode::BAD_GATEWAY, &msg, None),
        Err(err) => error_body(StatusCode::BAD_REQUEST, &err.to_string(), None),
    }
}

/// `POST /v1/maintenance/cleanup` (server only): the cleanup, now. Jobs run
/// and start meanwhile (1.0.0; before it, `409` `JOBS_RUNNING`).
async fn cleanup(State(launcher): State<Arc<Launcher>>) -> Response {
    match launcher.clean_now().await {
        Ok(cleaned) => (StatusCode::OK, Json(json!(cleaned))).into_response(),
        Err(LaunchError::Draining) => error_body(
            StatusCode::CONFLICT,
            "upgrade in progress",
            Some(json!({"code": "UPGRADE_IN_PROGRESS"})),
        ),
        Err(err) => error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    }
}

/// `POST /v1/upgrade` (0.2.68, server only): this machine's own update
/// (`shutup-and-run upgrade`), asked by the token holder. On an idle
/// machine only; it holds admission (taken as a pause) while it runs, in
/// a systemd unit of its own (a scheduled task on Windows, 0.3.14), and the
/// service comes back on the new release, or on the one before when the
/// install script rolls back.
async fn upgrade(State(launcher): State<Arc<Launcher>>) -> Response {
    use crate::launcher::UpgradeHold;
    use crate::upgrade::Remote;
    let this = env!("CARGO_PKG_VERSION");
    let check = tokio::task::spawn_blocking(crate::upgrade::remote_check)
        .await
        .unwrap_or_else(|_| Remote::Unknown("the check did not end".into()));
    let newest = match check {
        Remote::Unavailable(why) => {
            return error_body(
                StatusCode::CONFLICT,
                why,
                Some(json!({"code": "UPGRADE_UNAVAILABLE"})),
            )
        }
        Remote::Unknown(e) => {
            return error_body(
                StatusCode::BAD_GATEWAY,
                &format!("could not learn the newest release: {e}"),
                Some(json!({"code": "UPGRADE_UNKNOWN"})),
            )
        }
        Remote::Current(newest) => {
            return (
                StatusCode::OK,
                Json(json!({"version": this, "latest": newest, "started": false})),
            )
                .into_response()
        }
        Remote::Newer(newest) => newest,
    };
    match launcher
        .hold_for_upgrade(crate::upgrade::REMOTE_HOLD_SECS)
        .await
    {
        Ok(UpgradeHold::Held) => {}
        Ok(UpgradeHold::Busy(running)) => {
            return error_body(
                StatusCode::CONFLICT,
                "jobs running",
                Some(json!({"code": "JOBS_RUNNING", "running": running})),
            )
        }
        Ok(UpgradeHold::Already) => {
            return error_body(
                StatusCode::CONFLICT,
                "an update is running",
                Some(json!({"code": "UPGRADE_RUNNING"})),
            )
        }
        Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    }
    let running = match crate::upgrade::Running::start() {
        Ok(running) => running,
        Err(e) => {
            launcher.release_upgrade(&e);
            return error_body(StatusCode::INTERNAL_SERVER_ERROR, &e, None);
        }
    };
    tracing::info!(from = this, to = %newest, unit = crate::upgrade::REMOTE_UNIT, "remote update started");
    let held = launcher.clone();
    tokio::spawn(async move {
        // The update restarts this service, which ends this task: getting
        // here means it failed, or found nothing to change.
        let ended = tokio::task::spawn_blocking(move || running.wait())
            .await
            .unwrap_or_else(|e| e.to_string());
        tracing::warn!(
            unit = crate::upgrade::REMOTE_UNIT,
            "remote update ended and this release still runs: {ended}"
        );
        held.release_upgrade(&ended);
    });
    (
        StatusCode::ACCEPTED,
        Json(json!({"version": this, "latest": newest, "started": true, "unit": crate::upgrade::REMOTE_UNIT})),
    )
        .into_response()
}

async fn job_status(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
    Query(query): Query<LogsQuery>,
) -> Response {
    let whole = query.logs.as_deref() == Some("all");
    let with_logs = whole
        || query
            .logs
            .as_deref()
            .is_some_and(|value| value == "true" || value == "1");
    match launcher.job(&id, with_logs).await {
        Ok(Some(job)) => {
            let mut body = job_json(&job, with_logs);
            if whole {
                let (logs, from) = launcher.whole_log(&job).await;
                body["logs"] = json!(logs);
                body["logs_from"] = json!(from);
            }
            (StatusCode::OK, Json(body)).into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({"id": id, "status": "not_found"})),
        )
            .into_response(),
        Err(LaunchError::Unavailable(msg)) => error_body(StatusCode::BAD_GATEWAY, &msg, None),
        Err(other) => error_body(StatusCode::BAD_GATEWAY, &other.to_string(), None),
    }
}

/// `DELETE /v1/jobs/{id}`: SIGTERM, SIGKILL 10 seconds later, `reason`
/// `launcher_kill` and the callback. A job that has not started yet ends
/// before it starts. A job that already ended is answered as it is.
async fn cancel_job(State(launcher): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    if !crate::launcher::valid_container_id(&id) {
        return not_found(&id);
    }
    // In managed mode every job is a managed run, stopped on the machine.
    if launcher.managed_mode().unwrap_or(false) {
        return error_body(
            StatusCode::CONFLICT,
            "managed mode",
            Some(json!({"code": "MANAGED_MODE"})),
        );
    }
    if let Err(err) = launcher.stop(&id).await {
        return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None);
    }
    match launcher.job(&id, false).await {
        Ok(Some(job)) if job.is_finished() => {
            (StatusCode::OK, Json(job_json(&job, false))).into_response()
        }
        // Stopped while it waited or pulled: it ends in a moment.
        Ok(Some(job)) => (StatusCode::ACCEPTED, Json(job_json(&job, false))).into_response(),
        Ok(None) => not_found(&id),
        Err(err) => error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    }
}

fn not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"id": id, "status": "not_found"})),
    )
        .into_response()
}

/// `GET /v1/jobs?state=running`: the jobs that have not ended, oldest
/// first, with what each used so far. `running` is the only state.
async fn list_jobs(
    State(launcher): State<Arc<Launcher>>,
    Query(query): Query<ListQuery>,
) -> Response {
    match query.state.as_deref() {
        None | Some("running") => {}
        Some("ended") => return list_ended(&launcher, query.limit.as_deref()),
        Some(_) => {
            return error_body(
                StatusCode::BAD_REQUEST,
                "state must be running or ended",
                None,
            )
        }
    }
    let slots = match launcher.slots().await {
        Ok(slots) => slots,
        Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    };
    let rows = match launcher.unfinished().await {
        Ok(rows) => rows,
        Err(err) => return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None),
    };
    let jobs: Vec<Value> = rows
        .iter()
        .map(|(row, starting)| {
            let job = &row.job;
            json!({
                "id": job.id,
                "image": job.image,
                "image_id": job.image_id,
                "job_key": job.job_key,
                "concurrency_key": row.concurrency_key,
                "repeat_id": row.repeat,
                "label": row.label,
                "phase": if *starting { "starting" } else { "running" },
                "started_at": job.started_at,
                "cpu_ms": job.cpu_ms,
                "memory_peak_bytes": job.memory_peak,
                "network_bytes": job.network_bytes,
                "last_output_at": launcher.last_output_at(&job.id),
                "pull_done_bytes": job.pull.map(|(done, _)| done),
                "pull_total_bytes": job.pull.map(|(_, total)| total),
            })
        })
        .collect();
    (
        StatusCode::OK,
        Json(json!({
            "state": "running",
            "slots_total": slots.total,
            "slots_used": slots.used,
            "slots_free": slots.free,
            "jobs": jobs,
        })),
    )
        .into_response()
}

/// The most rows one `GET /v1/jobs?state=ended` returns, and the default.
const ENDED_LIMIT_MAX: usize = 2000;
const ENDED_LIMIT_DEFAULT: usize = 50;

/// `GET /v1/jobs?state=ended&limit=N` (0.2.38): the jobs that ended last,
/// newest first, how they ended and what they used. Never env, command,
/// callback or logs: `GET /v1/jobs/{id}?logs=true` is the one for a log.
fn list_ended(launcher: &Launcher, limit: Option<&str>) -> Response {
    let limit = match limit {
        None => ENDED_LIMIT_DEFAULT,
        Some(text) => match text.parse::<usize>() {
            Ok(n) if (1..=ENDED_LIMIT_MAX).contains(&n) => n,
            _ => {
                return error_body(
                    StatusCode::BAD_REQUEST,
                    &format!("limit must be 1 to {ENDED_LIMIT_MAX}"),
                    None,
                )
            }
        },
    };
    // Written as the rows come: neither the rows nor a tree of values is
    // held, only the text to send.
    let mut out = format!(r#"{{"state":"ended","limit":{limit},"jobs":["#).into_bytes();
    let first = out.len();
    let listed = launcher.ended(limit, |row| {
        let job = &row.job;
        if out.len() > first {
            out.push(b',');
        }
        let line = EndedLine {
            id: &job.id,
            image: &job.image,
            image_id: job.image_id.as_deref(),
            job_key: job.job_key.as_deref(),
            concurrency_key: row.concurrency_key.as_deref(),
            repeat_id: row.repeat.as_deref(),
            label: row.label.as_deref(),
            started_at: job.started_at,
            ended_at: job.ended_at,
            duration_secs: job.duration_secs(),
            exit_code: job.exit_code,
            reason: job.reason.as_deref(),
            oom_killed: job.oom_killed,
            cpu_ms: job.cpu_ms,
            memory_peak_bytes: job.memory_peak,
            network_bytes: job.network_bytes,
            disk_bytes: job.disk_bytes,
        };
        serde_json::to_writer(&mut out, &line).expect("a line of plain values");
    });
    if let Err(err) = listed {
        return error_body(StatusCode::BAD_GATEWAY, &err.to_string(), None);
    }
    out.extend_from_slice(b"]}");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        out,
    )
        .into_response()
}

/// One job of `GET /v1/jobs?state=ended`.
#[derive(Serialize)]
struct EndedLine<'a> {
    id: &'a str,
    image: &'a str,
    image_id: Option<&'a str>,
    job_key: Option<&'a str>,
    concurrency_key: Option<&'a str>,
    repeat_id: Option<&'a str>,
    label: Option<&'a str>,
    started_at: i64,
    ended_at: Option<i64>,
    duration_secs: Option<i64>,
    exit_code: Option<i64>,
    reason: Option<&'a str>,
    oom_killed: bool,
    cpu_ms: Option<u64>,
    memory_peak_bytes: Option<u64>,
    network_bytes: Option<u64>,
    disk_bytes: Option<u64>,
}

async fn set_drain(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let parsed: DrainBody = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return error_body(StatusCode::BAD_REQUEST, "invalid JSON", None),
    };
    if let Some(secs) = parsed.for_secs {
        if !parsed.draining || !(60..=MAX_PAUSE_SECS).contains(&secs) {
            return error_body(
                StatusCode::BAD_REQUEST,
                "for_secs goes with draining true, from 60 to 604800",
                None,
            );
        }
        return match launcher.pause_for(secs) {
            Ok(until) => (
                StatusCode::OK,
                Json(json!({"draining": true, "draining_until": until})),
            )
                .into_response(),
            Err(other) => error_body(StatusCode::BAD_GATEWAY, &other.to_string(), None),
        };
    }
    match launcher.set_draining(parsed.draining) {
        Ok(draining) => (StatusCode::OK, Json(json!({"draining": draining}))).into_response(),
        Err(LaunchError::Unavailable(msg)) => error_body(StatusCode::BAD_GATEWAY, &msg, None),
        Err(other) => error_body(StatusCode::BAD_GATEWAY, &other.to_string(), None),
    }
}

fn job_json(job: &JobRecord, with_logs: bool) -> Value {
    let mut body = json!({
        "id": job.id,
        "status": job.status(),
        "image": job.image,
        "job_key": job.job_key,
        "started_at": job.started_at,
        "ended_at": job.ended_at,
        "exit_code": job.exit_code,
        "reason": job.reason,
        "duration_secs": job.duration_secs(),
    });
    if let Some(digest) = &job.image_id {
        body["image_id"] = json!(digest);
    }
    if job.oom_killed {
        body["oom_killed"] = Value::Bool(true);
    }
    if with_logs {
        body["logs"] = Value::String(job.logs.clone().unwrap_or_default());
    }
    body
}

fn authorized(headers: &HeaderMap, launcher: &Launcher) -> bool {
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(crate::auth::bearer_token)
        .unwrap_or("");
    launcher.token_matches(provided)
}

fn unauthorized() -> Response {
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error": "unauthorized"})),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

fn error_body(status: StatusCode, error: &str, extra: Option<Value>) -> Response {
    let mut body = json!({"error": error});
    if let Some(extra) = extra {
        if let (Some(obj), Some(more)) = (body.as_object_mut(), extra.as_object()) {
            for (key, value) in more {
                obj.insert(key.clone(), value.clone());
            }
        }
    }
    (status, Json(body)).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunBody {
    image: String,
    #[serde(default)]
    env: HashMap<String, String>,
    timeout_secs: Option<u64>,
    cpu: Option<f64>,
    memory: Option<ByteQty>,
    shm: Option<ByteQty>,
    command: Option<Vec<String>>,
    job_key: Option<String>,
    callback_url: Option<String>,
    concurrency_key: Option<String>,
    #[serde(default)]
    files: Option<bool>,
}

pub(crate) fn launch_request_from_slice(bytes: &[u8]) -> Result<LaunchRequest, serde_json::Error> {
    launch_request_from_value(serde_json::from_slice(bytes)?)
}

pub(crate) fn launch_request_from_value(value: Value) -> Result<LaunchRequest, serde_json::Error> {
    let parsed: RunBody = serde_json::from_value(value)?;
    Ok(LaunchRequest {
        image: parsed.image,
        env: parsed.env,
        timeout_secs: parsed.timeout_secs,
        cpu: parsed.cpu,
        memory_bytes: parsed.memory.map(ByteQty::get),
        shm_bytes: parsed.shm.map(ByteQty::get),
        command: parsed.command,
        job_key: parsed.job_key,
        callback_url: parsed.callback_url,
        concurrency_key: parsed.concurrency_key,
        files: parsed.files.unwrap_or(false),
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DrainBody {
    draining: bool,
    /// 0.4.8: the pause ends by itself after this many seconds.
    #[serde(default)]
    for_secs: Option<u64>,
}

/// The longest pause that ends by itself, `POST /v1/drain`.
const MAX_PAUSE_SECS: u64 = 7 * 86_400;

#[derive(Debug, Deserialize, Default)]
struct ListQuery {
    state: Option<String>,
    limit: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct LogsQuery {
    logs: Option<String>,
}

#[cfg(test)]
pub(crate) mod tests;
