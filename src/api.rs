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
pub(crate) mod tests {
    use super::*;
    use crate::clock::FakeClock;
    use crate::config::Settings;
    use crate::mock::MockRuntime;
    use crate::runtime::Runtime;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::net::TcpListener;
    use tower::ServiceExt;

    mod files;
    mod permits;

    pub(crate) struct Harness {
        pub(crate) app: Router,
        pub(crate) launcher: Arc<Launcher>,
        pub(crate) mock: Arc<MockRuntime>,
        pub(crate) clock: Arc<FakeClock>,
    }

    fn settings(slots: usize) -> Settings {
        settings_extra(slots, "auth_failures = 30")
    }

    fn settings_extra(slots: usize, extra: &str) -> Settings {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shutup-and-run-api-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Settings::from_toml_and_env(
            &format!(
                r#"
                token = "test-token-value-ok"
                max_slots = {slots}
                allowlist = ["alpine", "ghcr.io/owner/selenium-worker"]
                default_timeout_secs = 30
                max_timeout_secs = 60
                history_path = '{}'
                resource_profile = "none"
                {extra}
                "#,
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::new(),
        )
        .unwrap()
    }

    fn harness(slots: usize) -> Harness {
        let mock = Arc::new(MockRuntime::new());
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let runtime: Arc<dyn Runtime> = mock.clone();
        let launcher = Launcher::with_clock(settings(slots), runtime, clock.clone()).unwrap();
        let app = router(launcher.clone());
        Harness {
            app,
            launcher,
            mock,
            clock,
        }
    }

    fn post(body: &str, token: Option<&str>) -> Request<Body> {
        post_from(body, token, [203, 0, 113, 10])
    }

    fn post_from(body: &str, token: Option<&str>, ip: [u8; 4]) -> Request<Body> {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/v1/jobs")
            .header("content-type", "application/json");
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        stamp(builder.body(Body::from(body.to_string())).unwrap(), ip)
    }

    fn get_from(uri: &str, token: Option<&str>, ip: [u8; 4]) -> Request<Body> {
        let mut builder = Request::builder().uri(uri);
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        stamp(builder.body(Body::empty()).unwrap(), ip)
    }

    fn stamp(mut request: Request<Body>, ip: [u8; 4]) -> Request<Body> {
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                ip, 9,
            ))));
        request
    }

    async fn json_of(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()))
        };
        (status, value)
    }

    const ALPINE: &str = r#"{"image":"alpine","command":["sleep","30"]}"#;
    const TOKEN: &str = "test-token-value-ok";

    #[tokio::test]
    async fn auth_allowlist_health_and_metrics() {
        let h = harness(2);

        let (status, _) = json_of(
            h.app
                .clone()
                .oneshot(get_from("/health", None, [203, 0, 113, 11]))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, body) =
            json_of(h.app.clone().oneshot(post(ALPINE, None)).await.unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "unauthorized");

        let (status, _) = json_of(
            h.app
                .clone()
                .oneshot(post(ALPINE, Some("wrong-token-value")))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let forbidden = r#"{"image":"redis:7"}"#;
        let (status, _) = json_of(
            h.app
                .clone()
                .oneshot(post(forbidden, Some("wrong-token-value")))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, body) = json_of(
            h.app
                .clone()
                .oneshot(post(forbidden, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "image is not allowlisted");
        assert!(h.mock.pulls().await.is_empty());

        let neighbor = r#"{"image":"ghcr.io/owner/selenium-worker-evil:1"}"#;
        let (status, _) = json_of(
            h.app
                .clone()
                .oneshot(post(neighbor, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let tagged = r#"{"image":"ghcr.io/owner/selenium-worker:1.2.3","env":{"JOB":"a"},"shm":"64m","memory":"512m","cpu":0.5}"#;
        let (status, body) = json_of(
            h.app
                .clone()
                .oneshot(post(tagged, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let id = body["id"].as_str().unwrap().to_string();

        let (status, got) = json_of(
            h.app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/v1/jobs/{id}"))
                        .header("authorization", format!("Bearer {TOKEN}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(got["status"], "running");
        assert!(got.get("logs").is_none());

        h.launcher.settled().await;
        let (status, with_logs) = json_of(
            h.app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/v1/jobs/{id}?logs=true"))
                        .header("authorization", format!("Bearer {TOKEN}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(with_logs["logs"].as_str().unwrap().contains("log "));

        let (status, health) = json_of(
            h.app
                .clone()
                .oneshot(get_from("/health", Some(TOKEN), [203, 0, 113, 10]))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(health["draining"], false);
        assert_eq!(health["slots_free"], 1);

        let (status, text) = json_of(
            h.app
                .clone()
                .oneshot(get_from("/metrics", Some(TOKEN), [203, 0, 113, 10]))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let text = text.as_str().unwrap();
        assert!(text.contains(&format!(
            "shutup_and_run_build_info{{version=\"{}\"}} 1",
            env!("CARGO_PKG_VERSION")
        )));
        assert!(text.contains("shutup_and_run_slots_total 2"));
        assert!(text.contains("shutup_and_run_slots_used 1"));
        assert!(text.contains("shutup_and_run_draining 0"));
        assert!(text.contains("shutup_and_run_jobs_started_total 1"));

        let too_long = r#"{"image":"alpine","timeout_secs":61}"#;
        let (status, _) = json_of(
            h.app
                .clone()
                .oneshot(post(too_long, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn concurrent_posts_cannot_pass_the_slot_limit() {
        let h = harness(2);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let app = h.app.clone();
            tasks.push(tokio::spawn(async move {
                let response = app.oneshot(post(ALPINE, Some(TOKEN))).await.unwrap();
                response.status()
            }));
        }
        let mut accepted = 0;
        let mut rejected = 0;
        for task in tasks {
            match task.await.unwrap() {
                StatusCode::ACCEPTED => accepted += 1,
                StatusCode::TOO_MANY_REQUESTS => rejected += 1,
                other => panic!("unexpected status: {other}"),
            }
        }
        assert_eq!(accepted, 2);
        assert_eq!(rejected, 6);
        h.launcher.settled().await;
        assert_eq!(h.mock.running_ids().await.len(), 2);
    }

    #[tokio::test]
    async fn idempotent_key_drain_and_callback() {
        let h = harness(2);
        let hits = Arc::new(tokio::sync::Mutex::new(None));
        let state = hits.clone();
        let hook = Router::new().route(
            "/hook",
            axum::routing::post(move |body: Bytes| {
                let state = state.clone();
                async move {
                    let value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    *state.lock().await = Some(value);
                    StatusCode::NO_CONTENT
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, hook).await.unwrap();
        });

        let body = format!(
            r#"{{"image":"alpine","command":["sleep","30"],"job_key":"same-key","callback_url":"http://127.0.0.1:{port}/hook"}}"#
        );
        let (status, first) = json_of(
            h.app
                .clone()
                .oneshot(post(&body, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let id = first["id"].as_str().unwrap().to_string();

        let (status, second) = json_of(
            h.app
                .clone()
                .oneshot(post(&body, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(second["id"], id);
        h.launcher.settled().await;
        assert_eq!(h.mock.start_count().await, 1);

        let (status, _) = json_of(
            h.app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/drain")
                        .header("authorization", format!("Bearer {TOKEN}"))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"draining":true}"#))
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, denied) = json_of(
            h.app
                .clone()
                .oneshot(post(ALPINE, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(denied["error"], "draining");
        let (status, health) = json_of(
            h.app
                .clone()
                .oneshot(get_from("/health", Some(TOKEN), [203, 0, 113, 10]))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(health["status"], "draining");
        assert_eq!(health["draining"], true);

        h.clock.set(1_700_000_000 + 30);
        h.launcher.reap_once().await.unwrap();
        let mut saw = None;
        for _ in 0..50 {
            if let Some(body) = hits.lock().await.clone() {
                saw = Some(body);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let saw = saw.expect("callback");
        assert_eq!(saw["id"], id);
        assert_eq!(saw["reason"], "timeout_kill");
        assert_eq!(saw["exit_code"], 137);
        assert!(saw["duration_secs"].as_i64().unwrap() >= 30);

        let (status, metrics) = json_of(
            h.app
                .oneshot(get_from("/metrics", Some(TOKEN), [203, 0, 113, 10]))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(metrics
            .as_str()
            .unwrap()
            .contains("shutup_and_run_jobs_timeout_total 1"));
        assert!(metrics
            .as_str()
            .unwrap()
            .contains("shutup_and_run_draining 1"));
    }

    #[tokio::test]
    async fn ban_after_three_failures_persists_and_expires() {
        let cfg = settings_extra(1, "auth_failures = 3\nban_hours = 1");
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let runtime: Arc<dyn Runtime> = Arc::new(MockRuntime::new());
        let launcher = Launcher::with_clock(cfg, runtime, clock.clone()).unwrap();
        let app = router(launcher.clone());
        let ip = [203, 0, 113, 77];
        for _ in 0..3 {
            let (status, body) = json_of(
                app.clone()
                    .oneshot(post_from(ALPINE, Some("wrong-token-value"), ip))
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert_eq!(body["error"], "unauthorized");
        }
        let (status, body) = json_of(
            app.clone()
                .oneshot(post_from(ALPINE, Some(TOKEN), ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(body.is_null(), "a ban is an empty 403");

        let mut other = get_from("/health", Some(TOKEN), [203, 0, 113, 78]);
        other
            .headers_mut()
            .insert("x-forwarded-for", "203.0.113.77".parse().unwrap());
        let (status, _) = json_of(app.clone().oneshot(other).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK);

        let runtime2: Arc<dyn Runtime> = Arc::new(MockRuntime::new());
        let restarted =
            Launcher::with_clock(launcher.settings().clone(), runtime2, clock.clone()).unwrap();
        let app2 = router(restarted);
        let (status, _) = json_of(
            app2.clone()
                .oneshot(post_from(ALPINE, Some(TOKEN), ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        clock.set(1_700_000_000 + 3600 + 1);
        let (status, body) = json_of(
            app2.oneshot(get_from("/health", Some(TOKEN), ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    fn local(
        method: &str,
        uri: &str,
        ip: [u8; 4],
        host: &str,
        origin: Option<&str>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", host);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        stamp(builder.body(Body::empty()).unwrap(), ip)
    }

    #[tokio::test]
    async fn the_local_page_lists_job_logs_and_serves_them_only_to_this_machine() {
        const LO: [u8; 4] = [127, 0, 0, 1];
        const HOST: &str = "127.0.0.1:8787";
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let cfg = settings_extra(1, "status_page = true");
        let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
        let app = router(launcher.clone());
        let id = match launcher
            .launch(crate::launcher::LaunchRequest {
                image: "alpine".into(),
                env: HashMap::new(),
                timeout_secs: None,
                cpu: None,
                memory_bytes: None,
                shm_bytes: None,
                command: None,
                job_key: None,
                callback_url: None,
                concurrency_key: None,
                files: false,
            })
            .await
            .unwrap()
        {
            crate::launcher::LaunchOutcome::Created(job)
            | crate::launcher::LaunchOutcome::Existing(job) => job.id,
        };
        launcher.settled().await;
        mock.set_output(&id, "line one\n").await;

        let get = |uri: String, ip: [u8; 4]| {
            let app = app.clone();
            async move {
                let response = app
                    .oneshot(local("GET", &uri, ip, HOST, None))
                    .await
                    .unwrap();
                let status = response.status();
                let disposition = response
                    .headers()
                    .get("content-disposition")
                    .map(|v| v.to_str().unwrap().to_string());
                let bytes = response.into_body().collect().await.unwrap().to_bytes();
                (
                    status,
                    disposition,
                    String::from_utf8_lossy(&bytes).to_string(),
                )
            }
        };
        // Running: no file yet; what it printed so far, from Docker.
        let (_, _, list) = get("/local/logs".into(), LO).await;
        assert!(
            list.contains(&format!("<a href=\"/local/logs/{id}\">so far</a>")),
            "{list}"
        );
        let (status, _, text) = get(format!("/local/logs/{id}"), LO).await;
        assert_eq!((status, text.as_str()), (StatusCode::OK, "line one\n"));
        mock.set_output(&id, "line one\nresult: 42\n").await;
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;

        let (status, _, home) = get("/".into(), LO).await;
        assert_eq!(status, StatusCode::OK);
        assert!(home.contains("/local/logs"));
        let (status, _, list) = get("/local/logs".into(), LO).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            list.contains(&format!("/local/logs/{id}?download=1")),
            "{list}"
        );
        assert!(list.contains("alpine") && list.contains("ok"));
        let (status, disposition, text) = get(format!("/local/logs/{id}"), LO).await;
        assert_eq!(
            (status, disposition.as_deref()),
            (StatusCode::OK, Some("inline"))
        );
        assert_eq!(text, "line one\nresult: 42\n");
        let (_, disposition, _) = get(format!("/local/logs/{id}?download=1"), LO).await;
        assert!(disposition.unwrap().starts_with("attachment;"));
        // Not from the network, and only a job id names a file.
        let (status, _, _) = get(format!("/local/logs/{id}"), [203, 0, 113, 9]).await;
        assert_ne!(status, StatusCode::OK);
        let (status, _, _) = get("/local/logs/..%2F..%2Fjobs.sqlite".into(), LO).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = get("/local/logs/abc123".into(), LO).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A stand-in for noVNC: any GET answers with its own path, and an
    /// upgrade on /websockify answers 101, speaks first like a VNC server,
    /// then echoes.
    pub(crate) async fn fake_novnc() -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&head).to_lowercase();
                    let path = head.split(' ').nth(1).unwrap_or("").to_string();
                    if head.contains("upgrade: websocket") {
                        assert_eq!(path, "/websockify");
                        assert!(head.contains("sec-websocket-key: a2v5"), "{head}");
                        assert!(!head.contains("origin"), "{head}");
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                                  Connection: Upgrade\r\nSec-WebSocket-Accept: fake-accept\r\n\
                                  Sec-WebSocket-Protocol: binary\r\n\r\nRFB 003.008\n",
                            )
                            .await;
                        let mut buffer = [0u8; 64];
                        while let Ok(read) = stream.read(&mut buffer).await {
                            if read == 0 || stream.write_all(&buffer[..read]).await.is_err() {
                                return;
                            }
                        }
                    } else {
                        let body = format!("novnc {path}");
                        let _ = stream
                            .write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\
                                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                                .as_bytes(),
                            )
                            .await;
                    }
                });
            }
        });
        address
    }

    async fn launched(launcher: &Arc<Launcher>) -> String {
        let id = match launcher
            .launch(crate::launcher::LaunchRequest {
                image: "alpine".into(),
                env: HashMap::new(),
                timeout_secs: None,
                cpu: None,
                memory_bytes: None,
                shm_bytes: None,
                command: None,
                job_key: None,
                callback_url: None,
                concurrency_key: None,
                files: false,
            })
            .await
            .unwrap()
        {
            crate::launcher::LaunchOutcome::Created(job)
            | crate::launcher::LaunchOutcome::Existing(job) => job.id,
        };
        launcher.settled().await;
        id
    }

    async fn served(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        host
    }

    /// An upgrade over a real socket, `extra` header lines added: the
    /// answer up to the VNC server's first words, then one echo.
    async fn upgraded(host: &str, path: &str, extra: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
        socket
            .write_all(
                format!(
                    "GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}\
                     Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a2V5\r\n\
                     Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: binary\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut seen = Vec::new();
        let mut buffer = [0u8; 256];
        while !String::from_utf8_lossy(&seen).contains("RFB 003.008\n") {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0, "{}", String::from_utf8_lossy(&seen));
            seen.extend_from_slice(&buffer[..read]);
        }
        let answer = String::from_utf8_lossy(&seen).to_lowercase();
        socket.write_all(b"ping").await.unwrap();
        let read = socket.read(&mut buffer).await.unwrap();
        assert_eq!(&buffer[..read], b"ping");
        answer
    }

    #[tokio::test]
    async fn the_page_shows_a_running_jobs_screen_only_to_this_machine() {
        const LO: [u8; 4] = [127, 0, 0, 1];
        let novnc = fake_novnc().await;
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let cfg = settings_extra(1, "status_page = true\nscreen_view = true");
        let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
        // The page's links name the screen's listener of this process.
        crate::screen::serve_local(launcher.clone()).await.unwrap();
        let page_app = router(launcher.clone());
        let screen_app = crate::screen::local_router(launcher.clone());
        let host = served(page_app.clone()).await;
        let shost = served(screen_app.clone()).await;
        let id = launched(&launcher).await;
        let call = |app: Router,
                    host: String,
                    uri: String,
                    ip: [u8; 4],
                    origin: Option<String>,
                    upgrade: bool| async move {
            let mut request = local("GET", &uri, ip, &host, origin.as_deref());
            if upgrade {
                let headers = request.headers_mut();
                headers.insert("upgrade", "websocket".parse().unwrap());
                headers.insert("connection", "Upgrade".parse().unwrap());
            }
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let location = response
                .headers()
                .get("location")
                .map(|v| v.to_str().unwrap().to_string());
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                location,
                String::from_utf8_lossy(&bytes).to_string(),
            )
        };
        let page = |uri: &str| {
            call(
                page_app.clone(),
                host.clone(),
                uri.to_string(),
                LO,
                None,
                false,
            )
        };
        let get = |uri: String, ip: [u8; 4], origin: Option<String>, upgrade: bool| {
            call(screen_app.clone(), shost.clone(), uri, ip, origin, upgrade)
        };

        // No screen yet: no link, nothing behind the route.
        let (_, _, home) = page("/").await;
        assert!(!home.contains("/local/screen/"), "{home}");
        let (status, _, _) = get(format!("/local/screen/{id}"), LO, None, false).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        mock.set_screen(&id, novnc).await;
        let port = crate::screen::local_port().unwrap();
        let (_, _, home) = page("/").await;
        assert!(
            home.contains(&format!("\"http://127.0.0.1:{port}/local/screen/{id}\""))
                && home.contains(&format!(
                    "\"http://127.0.0.1:{port}/local/screen/{id}?control=1\""
                ))
                && home.contains("View screen")
                && home.contains("Control"),
            "{home}"
        );
        let (_, _, logs) = page("/local/logs").await;
        assert!(
            logs.contains(&format!("/local/screen/{id}?control=1")),
            "{logs}"
        );
        // The page's own port no longer has the screen: its origin is the
        // page's, where noVNC's script could post to the page.
        let (status, _, _) = page(&format!("/local/screen/{id}/vnc.html")).await;
        assert_ne!(status, StatusCode::OK);
        let (status, location, _) = get(format!("/local/screen/{id}"), LO, None, false).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(
            location.unwrap(),
            format!("/local/screen/{id}/vnc.html?path=../../../local/screen/{id}/websockify&autoconnect=1&view_only=1&resize=scale")
        );
        let (_, location, _) = get(format!("/local/screen/{id}?control=1"), LO, None, false).await;
        assert_eq!(
            location.unwrap(),
            format!("/local/screen/{id}/vnc.html?path=../../../local/screen/{id}/websockify&autoconnect=1&resize=scale")
        );
        let (status, _, body) =
            get(format!("/local/screen/{id}/app/ui.js?v=1"), LO, None, false).await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, "novnc /app/ui.js?v=1")
        );

        // Not from the network, not another job, not a made-up id.
        let (status, _, _) = get(
            format!("/local/screen/{id}/vnc.html"),
            [203, 0, 113, 9],
            None,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = get("/local/screen/abcdef0123/vnc.html".into(), LO, None, false).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = get(
            "/local/screen/..%2F..%2Fetc/vnc.html".into(),
            LO,
            None,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // A WebSocket only from the screen's own origin: any site may open
        // one to 127.0.0.1, and the page's origin is another.
        let ws = format!("/local/screen/{id}/websockify");
        for origin in [
            Some("http://evil.example".to_string()),
            Some(format!("http://{host}")),
            None,
        ] {
            let (status, _, _) = get(ws.clone(), LO, origin.clone(), true).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{origin:?}");
        }

        // The real thing, over a socket: the 101, what the server says first,
        // then both ways.
        let answer = upgraded(&shost, &ws, &format!("Origin: http://{shost}\r\n")).await;
        assert!(answer.starts_with("http/1.1 101"), "{answer}");
        assert!(
            answer.contains("sec-websocket-accept: fake-accept"),
            "{answer}"
        );
        assert!(
            answer.contains("sec-websocket-protocol: binary"),
            "{answer}"
        );

        // The job ends: the route and the link go with it.
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;
        let (status, _, _) = get(format!("/local/screen/{id}/vnc.html"), LO, None, false).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (_, _, home) = page("/").await;
        assert!(!home.contains("/local/screen/"), "{home}");
    }

    #[tokio::test]
    async fn the_api_reaches_a_running_jobs_screen_with_the_token() {
        let novnc = fake_novnc().await;
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let cfg = settings_extra(1, "screen_view = true");
        let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
        let app = router(launcher.clone());
        let host = served(app.clone()).await;
        let id = launched(&launcher).await;
        let get = |uri: String, token: Option<&'static str>| {
            let app = app.clone();
            async move {
                let response = app
                    .oneshot(get_from(&uri, token, [203, 0, 113, 10]))
                    .await
                    .unwrap();
                let status = response.status();
                let bytes = response.into_body().collect().await.unwrap().to_bytes();
                (status, String::from_utf8_lossy(&bytes).to_string())
            }
        };
        const TOKEN: &str = "test-token-value-ok";

        // The token first, as every route.
        let (status, _) = get(format!("/v1/jobs/{id}/screen"), None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Running, but nothing answers on its port 6080 yet.
        let (status, body) = get(format!("/v1/jobs/{id}/screen"), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains(crate::screen::NOT_AVAILABLE), "{body}");

        mock.set_screen(&id, novnc).await;
        let (status, body) = get(format!("/v1/jobs/{id}/screen"), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("\"ready\""), "{body}");
        let (status, body) = get(format!("/v1/jobs/{id}/screen/app/ui.js?v=1"), Some(TOKEN)).await;
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, "novnc /app/ui.js?v=1")
        );
        let (status, body) = get("/v1/jobs/abcdef0123/screen/vnc.html".into(), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

        // The WebSocket with the token and no Origin: the monitor's.
        let answer = upgraded(
            &host,
            &format!("/v1/jobs/{id}/screen/websockify"),
            &format!("Authorization: Bearer {TOKEN}\r\n"),
        )
        .await;
        assert!(answer.starts_with("http/1.1 101"), "{answer}");

        // The job ends: nothing behind the route.
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;
        let (status, body) = get(format!("/v1/jobs/{id}/screen/vnc.html"), Some(TOKEN)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(body.contains(crate::screen::NOT_AVAILABLE), "{body}");

        // Off on this machine: said so, by its code.
        let off = Launcher::with_clock(
            settings_extra(1, ""),
            Arc::new(MockRuntime::new()),
            Arc::new(FakeClock::new(1_700_000_000)),
        )
        .unwrap();
        let response = router(off)
            .oneshot(get_from(
                &format!("/v1/jobs/{id}/screen"),
                Some(TOKEN),
                [203, 0, 113, 10],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&bytes).contains(crate::screen::VIEW_OFF));
    }

    #[tokio::test]
    async fn without_screen_view_a_running_jobs_screen_is_not_reachable() {
        const LO: [u8; 4] = [127, 0, 0, 1];
        const HOST: &str = "127.0.0.1:8787";
        let novnc = fake_novnc().await;
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let cfg = settings_extra(1, "status_page = true");
        let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
        let app = router(launcher.clone());
        let screen_app = crate::screen::local_router(launcher.clone());
        let id = launched(&launcher).await;
        mock.set_screen(&id, novnc).await;
        for uri in [
            format!("/local/screen/{id}"),
            format!("/local/screen/{id}/vnc.html"),
        ] {
            let response = screen_app
                .clone()
                .oneshot(local("GET", &uri, LO, HOST, None))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        }
        let response = app
            .clone()
            .oneshot(local("GET", "/", LO, HOST, None))
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert!(!String::from_utf8_lossy(&bytes).contains("/local/screen/"));
    }

    #[tokio::test]
    async fn status_page_is_off_by_default_and_local_only_when_on() {
        const LO: [u8; 4] = [127, 0, 0, 1];
        const HOST: &str = "127.0.0.1:8787";

        // Off: `/` is like any other path without a token.
        let off = harness(1);
        let response = off
            .app
            .clone()
            .oneshot(local("GET", "/", LO, HOST, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let cfg = settings_extra(1, "auth_failures = 3\nstatus_page = true");
        let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
        let app = router(launcher.clone());

        let response = app
            .clone()
            .oneshot(local("GET", "/", LO, HOST, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8_lossy(&bytes);
        assert!(html.contains("RUNNING"), "{html}");
        // A config.toml machine has nothing to edit on the page.
        assert!(!html.contains("/local/config"));
        let response = app
            .clone()
            .oneshot(local("GET", "/local/config", LO, HOST, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(html.contains("0 / 1"));
        assert!(!html.contains(TOKEN));

        // A browser asks for the icon by itself. With three failures allowed,
        // that must not be what bans this machine's own address.
        for _ in 0..5 {
            let response = app
                .clone()
                .oneshot(local("GET", "/favicon.ico", LO, HOST, None))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
        }
        assert!(launcher.list_bans().unwrap().is_empty());

        // Not from another machine, and not under a public host name.
        for request in [
            local("GET", "/", [203, 0, 113, 10], HOST, None),
            local("GET", "/", LO, "worker.example.com", None),
            local(
                "POST",
                "/local/pause",
                [203, 0, 113, 10],
                HOST,
                Some("http://127.0.0.1:8787"),
            ),
        ] {
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }

        // The button works from the page, and not from another site's form.
        for origin in [None, Some("https://evil.example")] {
            let response = app
                .clone()
                .oneshot(local("POST", "/local/pause", LO, HOST, origin))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        assert!(!launcher.draining().unwrap());
        let response = app
            .clone()
            .oneshot(local(
                "POST",
                "/local/pause",
                LO,
                HOST,
                Some("http://127.0.0.1:8787"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(launcher.draining().unwrap());
        let response = app
            .clone()
            .oneshot(local(
                "POST",
                "/local/resume",
                LO,
                HOST,
                Some("http://127.0.0.1:8787"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(!launcher.draining().unwrap());

        // A pause for a while, and only the spans the page offers.
        let pause_for = |span: &str| {
            local(
                "POST",
                &format!("/local/pause?for={span}"),
                LO,
                HOST,
                Some("http://127.0.0.1:8787"),
            )
        };
        let response = app.clone().oneshot(pause_for("forever")).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(!launcher.draining().unwrap());
        let response = app.clone().oneshot(pause_for("3h")).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert!(launcher.draining().unwrap());
        assert!(launcher.paused_until().is_some());
        launcher.set_draining(false).unwrap();
        assert_eq!(launcher.paused_until(), None);

        // The API beside it still wants the token, also from loopback, and
        // the page never counted as a failure.
        let response = app
            .clone()
            .oneshot(get_from("/health", None, LO))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = app
            .clone()
            .oneshot(get_from("/health", Some(TOKEN), LO))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// The page of a config.json machine: language, the open form, and the
    /// dangerous keys behind the admin login.
    #[tokio::test]
    async fn the_local_page_edits_config_json_and_locks_the_dangerous_keys() {
        const LO: [u8; 4] = [127, 0, 0, 1];
        const HOST: &str = "127.0.0.1:8787";
        const ORIGIN: &str = "http://127.0.0.1:8787";
        let dir = std::env::temp_dir().join(format!("shutup-and-run-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let mut map = crate::config::default_map();
        map.insert(
            "history_path".into(),
            json!(dir.join("jobs.sqlite").display().to_string()),
        );
        map.insert("admin_password".into(), json!("open-sesame"));
        // The fixture is a Linux server on every platform: on Windows the
        // default profile is shared-pc.
        map.insert("worker_os".into(), json!("linux"));
        crate::config::save_json(&path, &map).unwrap();
        let cfg = Settings::load_json(&path);
        assert_eq!(cfg.admin_user, "admin");
        let runtime: Arc<dyn Runtime> = Arc::new(MockRuntime::new());
        let launcher = Launcher::new(cfg, runtime).unwrap();
        let app = router(launcher);

        let send = |method: &'static str,
                    uri: &'static str,
                    headers: Vec<(&'static str, String)>,
                    body: &'static str| {
            let app = app.clone();
            async move {
                let mut builder = Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("host", HOST)
                    .header("content-type", "application/x-www-form-urlencoded");
                for (name, value) in headers {
                    builder = builder.header(name, value);
                }
                let request = stamp(builder.body(Body::from(body)).unwrap(), LO);
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let headers = response.headers().clone();
                let bytes = response.into_body().collect().await.unwrap().to_bytes();
                (status, headers, String::from_utf8_lossy(&bytes).to_string())
            }
        };
        let basic = |pair: &str| {
            use base64::Engine;
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(pair)
            )
        };

        // Language: English by default, the button sets a cookie that lasts,
        // and with the cookie the same page is in Portuguese only.
        let (status, _, english) = send("GET", "/", vec![], "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(english.contains("Turn off?") && !english.contains("Pode desligar?"));
        assert!(english.contains("href=\"/local/config\""));
        let (status, headers, _) =
            send("GET", "/local/lang?set=pt&to=/local/config", vec![], "").await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers["location"], "/local/config");
        let cookie = headers["set-cookie"].to_str().unwrap().to_string();
        assert!(cookie.starts_with("lang=pt;") && cookie.contains("Max-Age=315360000"));
        let (_, headers, _) = send(
            "GET",
            "/local/lang?set=pt&to=https://evil.example/",
            vec![],
            "",
        )
        .await;
        assert_eq!(headers["location"], "/");
        let (_, _, portuguese) = send("GET", "/", vec![("cookie", "lang=pt".into())], "").await;
        assert!(portuguese.contains("Pode desligar?") && !portuguese.contains("Turn off?"));

        // The open form saves an everyday key with no login.
        let (status, _, page) = send("GET", "/local/config", vec![], "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("name=\"poll_url\"") && !page.contains("name=\"allowlist\""));
        assert!(!page.contains("open-sesame"));
        let (status, _, _) = send(
            "POST",
            "/local/config",
            vec![("origin", ORIGIN.into())],
            "poll_url=https%3A%2F%2Fjobs.example%2Fpoll%3Fuser%3Dana&max_slots=2",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let saved = crate::config::read_json(&path).unwrap();
        assert_eq!(saved["poll_url"], "https://jobs.example/poll?user=ana");
        assert_eq!(saved["max_slots"], 2);
        // The page shows the URL with the values of its query masked, in the
        // form and in the table, and saving the form as shown keeps the URL.
        let (_, _, page) = send("GET", "/local/config", vec![], "").await;
        assert!(page.contains("value=\"https://jobs.example/poll?user=***\""));
        assert!(!page.contains("user=ana"));
        let (status, _, _) = send(
            "POST",
            "/local/config",
            vec![("origin", ORIGIN.into())],
            "poll_url=https%3A%2F%2Fjobs.example%2Fpoll%3Fuser%3D***&max_slots=2",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let saved = crate::config::read_json(&path).unwrap();
        assert_eq!(saved["poll_url"], "https://jobs.example/poll?user=ana");
        // An invalid value comes back as the form with the reason.
        let (status, _, page) = send(
            "POST",
            "/local/config",
            vec![("origin", ORIGIN.into())],
            "max_slots=0",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(page.contains("max_slots must be between 1 and 256"));
        // A poll interval under the minimum is refused the same way.
        let (status, _, page) = send(
            "POST",
            "/local/config",
            vec![("origin", ORIGIN.into())],
            "max_slots=2&poll_interval_secs=5",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(page.contains("poll_interval_secs must be at least 30"));
        assert!(crate::config::read_json(&path)
            .unwrap()
            .get("poll_interval_secs")
            .is_none());
        let (_, _, page) = send("GET", "/local/config", vec![], "").await;
        assert!(page.contains("name=\"poll_interval_secs\" placeholder=\"30\" min=\"30\""));
        // Not from another site's form, nor another port of this machine.
        for origin in [
            "https://evil.example",
            "https://127.0.0.1:9999",
            "https://127.0.0.1",
        ] {
            let (status, _, _) = send(
                "POST",
                "/local/config",
                vec![("origin", origin.into())],
                "max_slots=9",
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
        }
        // The same page served over TLS (a server, through an SSH tunnel).
        let (status, _, _) = send(
            "POST",
            "/local/config",
            vec![("origin", "https://127.0.0.1:8787".into())],
            "max_slots=3",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(crate::config::read_json(&path).unwrap()["max_slots"], 3);

        // A dangerous key through the open form is ignored.
        let (status, _, _) = send(
            "POST",
            "/local/config",
            vec![("origin", ORIGIN.into())],
            "max_slots=2&allowlist=evil%2Fimage&poll_any_image=on",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let saved = crate::config::read_json(&path).unwrap();
        assert_eq!(saved["allowlist"], json!(["hello-world"]));
        assert!(saved.get("poll_any_image").is_none());

        // The advanced page asks for the login: none, a wrong one, the default
        // password that was changed. Reading and saving alike.
        for auth in [None, Some(basic("admin:nope")), Some(basic("admin:admin"))] {
            for (method, body) in [("GET", ""), ("POST", "allowlist=evil%2Fimage")] {
                let mut headers = vec![("origin", ORIGIN.to_string())];
                if let Some(auth) = &auth {
                    headers.push(("authorization", auth.clone()));
                }
                let (status, headers, _) = send(method, "/local/advanced", headers, body).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {auth:?}");
                assert!(headers["www-authenticate"]
                    .to_str()
                    .unwrap()
                    .starts_with("Basic"));
            }
        }
        assert_eq!(
            crate::config::read_json(&path).unwrap()["allowlist"],
            json!(["hello-world"])
        );
        let login = vec![
            ("origin", ORIGIN.to_string()),
            ("authorization", basic("admin:open-sesame")),
        ];
        let (status, _, page) = send("GET", "/local/advanced", login.clone(), "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("name=\"allowlist\"") && page.contains("name=\"admin_password\""));
        // The resource limits are there to see and change, with what runs
        // now in grey when the file does not set them.
        for key in [
            "resource_profile",
            "max_job_cpus",
            "max_job_memory",
            "min_free_memory",
            "min_free_disk",
        ] {
            assert!(
                page.contains(&format!("name=\"{key}\" placeholder=\"")),
                "{key}"
            );
        }
        assert!(page.contains("name=\"resource_profile\" placeholder=\"none\""));
        let (status, _, _) = send(
            "POST",
            "/local/advanced",
            login.clone(),
            "allowlist=alpine%0D%0Aghcr.io%2Fo%2Fimg&token=&poll_token=&admin_user=admin&admin_password=",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let saved = crate::config::read_json(&path).unwrap();
        assert_eq!(saved["allowlist"], json!(["alpine", "ghcr.io/o/img"]));
        assert_eq!(saved["admin_password"], "open-sesame");
        assert_eq!(saved["token"], map["token"]);

        // The certificate section: behind the same login, the same origin
        // rule, and a confirmation. Off until all three are there.
        let (status, _, _) = send("GET", "/local/certificate", vec![], "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = send(
            "POST",
            "/local/certificate",
            vec![("origin", ORIGIN.into())],
            "action=forget",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = send(
            "POST",
            "/local/certificate",
            vec![
                ("origin", "https://evil.example".into()),
                ("authorization", basic("admin:open-sesame")),
            ],
            "action=forget",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, page) = send("GET", "/local/certificate", login.clone(), "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Off. No certificate."));
        assert!(page.contains("every container executed by this worker can access"));
        assert!(page.contains("name=\"confirm\"") && page.contains("value=\"sign\""));
        // No confirmation, then a confirmation with something that is no certificate.
        let (status, _, page) = send(
            "POST",
            "/local/certificate",
            login.clone(),
            "action=save&pfx_base64=AAAA&password=pw-not-shown",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(page.contains("tick the box") && !page.contains("pw-not-shown"));
        let (status, _, page) = send(
            "POST",
            "/local/certificate",
            login.clone(),
            "action=save&confirm=on&pfx_base64=AAAA&password=pw-not-shown",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!page.contains("pw-not-shown"));
        let saved = crate::config::read_json(&path).unwrap();
        assert!(saved.get("certificate_enabled").is_none());
        assert!(!crate::certificate::imported(&dir.join("certificate")));
        let _ = std::fs::remove_dir_all(&dir);

        // Not through the API, with the machine's token, from the network.
        let request = Request::builder()
            .method("POST")
            .uri("/local/certificate")
            .header("host", "203.0.113.10:8787")
            .header(
                "authorization",
                format!("Bearer {}", map["token"].as_str().unwrap()),
            )
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("action=forget"))
            .unwrap();
        let response = app
            .clone()
            .oneshot(stamp(request, [203, 0, 113, 5]))
            .await
            .unwrap();
        assert!(
            !response.status().is_success(),
            "a remote caller reached the certificate page: {}",
            response.status()
        );
    }

    /// The two answers a caller gets when the computer's owner comes first,
    /// and the page where that owner, and nobody through the API, says yes.
    #[tokio::test]
    async fn an_unsafe_or_unauthorized_machine_answers_503_and_only_the_page_authorizes() {
        use crate::safety::Readings;
        const LO: [u8; 4] = [127, 0, 0, 1];
        const HOST: &str = "127.0.0.1:8787";
        const ORIGIN: &str = "http://127.0.0.1:8787";
        let mut cfg = settings_extra(2, "status_page = true");
        cfg.shared_pc = true;
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let launcher = Launcher::new(cfg, runtime).unwrap();
        let app = router(launcher.clone());
        let mut small = Readings::healthy();
        small.inner.memory_total = Some(5 << 30);
        small.inner.memory_available = Some(3 << 30);
        small.inner.cpus = Some(2);
        launcher.set_readings(small);

        let push = || async {
            json_of(
                app.clone()
                    .oneshot(post(ALPINE, Some(TOKEN)))
                    .await
                    .unwrap(),
            )
            .await
        };
        let (status, body) = push().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], "authorization required");
        assert_eq!(body["code"], "AUTHORIZATION_REQUIRED");
        assert_eq!(body["notice_version"], crate::safety::NOTICE_VERSION);
        assert_eq!(body["reasons"][0]["code"], "SAFETY_SMALL_MACHINE");
        assert_eq!(body["reasons"][0]["level"], "warning");
        assert_eq!(mock.start_count().await, 0);
        // No field of a request, and no route with the token, says yes.
        let (status, _) = json_of(
            app.clone()
                .oneshot(post(r#"{"image":"alpine","authorize":true}"#, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let page = |method: &'static str,
                    uri: &'static str,
                    ip: [u8; 4],
                    origin: Option<&'static str>,
                    body: &'static str| {
            let app = app.clone();
            async move {
                let mut builder = Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("host", HOST)
                    .header("content-type", "application/x-www-form-urlencoded");
                if let Some(origin) = origin {
                    builder = builder.header("origin", origin);
                }
                let response = app
                    .oneshot(stamp(builder.body(Body::from(body)).unwrap(), ip))
                    .await
                    .unwrap();
                let status = response.status();
                let bytes = response.into_body().collect().await.unwrap().to_bytes();
                (status, String::from_utf8_lossy(&bytes).to_string())
            }
        };
        // The status page says why nothing runs, and links to the question.
        let (status, home) = page("GET", "/", LO, None, "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(home.contains("WAITING FOR YOUR AUTHORIZATION"), "{home}");
        assert!(home.contains("href=\"/local/safety\"") && home.contains("small computer"));
        let (status, asked) = page("GET", "/local/safety", LO, None, "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(asked.contains("These safeguards reduce the risk. They do not remove it."));
        assert!(asked.contains("by law or by contract"));
        assert!(asked.contains("name=\"confirm\" required") && asked.contains("5.0 GiB"));

        // Not from another machine, not from another site, not without the box.
        let yes = "action=authorize&confirm=on";
        let (status, _) = page("POST", "/local/safety", [203, 0, 113, 9], Some(ORIGIN), yes).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = page(
            "POST",
            "/local/safety",
            LO,
            Some("https://evil.example"),
            yes,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = page("POST", "/local/safety", LO, None, yes).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, refused) = page(
            "POST",
            "/local/safety",
            LO,
            Some(ORIGIN),
            "action=authorize",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(refused.contains("tick the box"));
        assert_eq!(push().await.0, StatusCode::SERVICE_UNAVAILABLE);

        // The owner, at the machine, ticks the box.
        let (status, done) = page("POST", "/local/safety", LO, Some(ORIGIN), yes).await;
        assert_eq!(status, StatusCode::OK);
        assert!(done.contains("Authorized.") && done.contains("Withdraw the authorization"));
        assert_eq!(push().await.0, StatusCode::ACCEPTED);
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 1);
        let (_, home) = page("GET", "/", LO, None, "").await;
        assert!(home.contains("RUNNING") && !home.contains("WAITING FOR YOUR"));

        // A critical reading: 503 with its own body, and the yes changes nothing.
        let mut critical = small;
        critical.inner.memory_available = Some(300 << 20);
        launcher.set_readings(critical);
        let (status, body) = push().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], "blocked for safety");
        assert_eq!(body["code"], "SAFETY_BLOCKED");
        assert_eq!(body["reasons"][0]["code"], "SAFETY_MEMORY_CRITICAL");
        let (_, home) = page("GET", "/", LO, None, "").await;
        assert!(home.contains("NEW JOBS BLOCKED FOR SAFETY"));
        let (_, blocked) = page("GET", "/local/safety", LO, None, "").await;
        assert!(blocked.contains("no authorization lifts it"));

        // Withdrawn on the page, in Portuguese when the page is.
        launcher.set_readings(small);
        let (status, _) = page("POST", "/local/safety", LO, Some(ORIGIN), "action=revoke").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(push().await.0, StatusCode::SERVICE_UNAVAILABLE);
        let request = stamp(
            Request::builder()
                .uri("/local/safety")
                .header("host", HOST)
                .header("cookie", "lang=pt")
                .body(Body::empty())
                .unwrap(),
            LO,
        );
        let bytes = app
            .clone()
            .oneshot(request)
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let portuguese = String::from_utf8_lossy(&bytes);
        assert!(portuguese.contains("não o eliminam") && portuguese.contains("Autorizar"));
        assert!(!portuguese.contains("Authorize"));

        // status.json carries the same, for a program.
        let live = launcher.live_status().await;
        let file: Value =
            serde_json::from_slice(&crate::status::document(&live, 1_700_000_000, false, None))
                .unwrap();
        assert_eq!(file["safety"]["admission"], "authorization_required");
        assert_eq!(file["safety"]["level"], "warning");
        assert_eq!(
            file["safety"]["needs_authorization"][0],
            "SAFETY_SMALL_MACHINE"
        );
        assert!(file["safety"]["authorization"].is_null());
        let kinds: Vec<&str> = file["safety"]["incidents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "recovered",
                "authorization_revoked",
                "blocked",
                "authorization_granted"
            ]
        );
    }

    #[tokio::test]
    async fn the_local_page_manages_containers_and_managed_mode_refuses_a_push() {
        const SECRET: &str = "tok-page-never-shown";
        const LO: [u8; 4] = [127, 0, 0, 1];
        const HOST: &str = "127.0.0.1:8787";
        const ORIGIN: &str = "http://127.0.0.1:8787";
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let cfg = settings_extra(2, "auth_failures = 30\nstatus_page = true");
        let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
        let app = router(launcher.clone());
        let send = |method: &'static str, uri: &'static str, login: bool, body: String| {
            let app = app.clone();
            async move {
                use base64::Engine;
                let mut builder = Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("host", HOST)
                    .header("origin", ORIGIN)
                    .header("content-type", "application/x-www-form-urlencoded");
                if login {
                    builder = builder.header(
                        "authorization",
                        format!(
                            "Basic {}",
                            base64::engine::general_purpose::STANDARD.encode("admin:admin")
                        ),
                    );
                }
                let response = app
                    .oneshot(stamp(builder.body(Body::from(body)).unwrap(), LO))
                    .await
                    .unwrap();
                let status = response.status();
                let bytes = response.into_body().collect().await.unwrap().to_bytes();
                (status, String::from_utf8_lossy(&bytes).to_string())
            }
        };
        let definition = |image: &str| {
            format!(
                "action=save&name=rpa&image={image}&policy=always&enabled=on&cpu=1&memory=1g\
                 &env=USE_XVFB%3D1&secrets=API_TOKEN%3D{SECRET}%0ACERT_ID"
            )
        };

        let (status, page) = send("GET", "/local/managed", false, String::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains("Managed mode is OFF"), "{page}");
        let (_, home) = send("GET", "/", false, String::new()).await;
        assert!(home.contains("href=\"/local/managed\""));

        // What a container is, and the mode, are the admin's.
        for body in [
            definition("alpine"),
            "action=mode_on".into(),
            "action=delete&name=rpa".into(),
        ] {
            assert_eq!(
                send("POST", "/local/managed", false, body).await.0,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            send("GET", "/local/managed/edit", false, String::new())
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        // A form on another site cannot press a button here.
        let cross = Request::builder()
            .method("POST")
            .uri("/local/managed")
            .header("host", HOST)
            .header("origin", "https://evil.example")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("action=start&name=rpa"))
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(stamp(cross, LO))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );

        // Invalid: nothing saved, the reason shown, the typed secret not echoed.
        let (status, page) = send("POST", "/local/managed", true, definition("evil%2Fimage")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            page.contains("allowlist") && page.contains("API_TOKEN"),
            "{page}"
        );
        assert!(!page.contains(SECRET));
        assert!(launcher.store().managed_rows().unwrap().is_empty());

        let (status, _) = send("POST", "/local/managed", true, definition("alpine")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let (status, editor) =
            send("GET", "/local/managed/edit?name=rpa", true, String::new()).await;
        assert_eq!(status, StatusCode::OK);
        assert!(editor.contains("USE_XVFB=1") && editor.contains("API_TOKEN"));
        assert!(!editor.contains(SECRET));

        // Managed mode on: a push is refused with a reason of its own.
        let (status, _) = send("POST", "/local/managed", true, "action=mode_on".into()).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let response = app
            .clone()
            .oneshot(post(r#"{"image":"alpine"}"#, Some("test-token-value-ok")))
            .await
            .unwrap();
        let (status, body) = json_of(response).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            (body["error"].as_str(), body["code"].as_str()),
            (Some("managed mode"), Some("MANAGED_MODE"))
        );
        let health = app
            .clone()
            .oneshot(get_from(
                "/health",
                Some("test-token-value-ok"),
                [203, 0, 113, 10],
            ))
            .await
            .unwrap();
        assert_eq!(json_of(health).await.1["mode"], "managed");

        // CERT_ID has no value yet, so it waits; with it, it runs.
        crate::managed::pass(&launcher).await;
        assert_eq!(mock.start_count().await, 0);
        let edit = format!("{}%3Dabc", definition("alpine"));
        assert_eq!(
            send("POST", "/local/managed", true, edit).await.0,
            StatusCode::SEE_OTHER
        );
        crate::managed::pass(&launcher).await;
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 1);
        let env = &mock.specs().await[0].env;
        assert!(
            env.contains(&format!("API_TOKEN={SECRET}")) && env.contains(&"CERT_ID=abc".into())
        );
        let (_, page) = send("GET", "/local/managed", false, String::new()).await;
        assert!(page.contains("Managed mode is ON") && page.contains("value=\"stop\""));
        assert!(!page.contains(SECRET) && !page.contains("USE_XVFB"));

        // Busy: the mode stays, and the page says what to do.
        let (status, page) = send("POST", "/local/managed", true, "action=mode_off".into()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(
            page.contains("the worker is busy") && page.contains("managed stop"),
            "{page}"
        );
        assert!(launcher.managed_mode().unwrap());

        // Stop is for the person at the PC: no login.
        let (status, _) = send(
            "POST",
            "/local/managed",
            false,
            "action=stop&name=rpa".into(),
        )
        .await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        crate::managed::pass(&launcher).await;
        assert_eq!(mock.killed().await.len(), 1);
        let (status, _) = send("POST", "/local/managed", true, "action=mode_off".into()).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(!launcher.managed_mode().unwrap());
    }

    #[tokio::test]
    async fn the_jobs_that_ended_last_are_listed_newest_first_without_env_or_callback() {
        let h = harness(4);
        const T: Option<&str> = Some("test-token-value-ok");
        let ip = [203, 0, 113, 10];
        let call = |request| h.app.clone().oneshot(request);
        let mut ids = Vec::new();
        for n in 0..3 {
            let body = format!(
                r#"{{"image":"alpine","job_key":"ended-{n}","concurrency_key":"acme-{n}","env":{{"SECRET_VALUE":"fictitious-env-value","COMPUTERNAME":" robot-{n} <b> "}},"command":["echo","fictitious-command"],"callback_url":"https://callback.example/fictitious"}}"#
            );
            let (status, job) = json_of(call(post(&body, T)).await.unwrap()).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{job}");
            ids.push(job["id"].as_str().unwrap().to_string());
        }
        h.launcher.settled().await;
        for (n, id) in ids.iter().enumerate() {
            h.clock.set(1_700_000_010 + 10 * n as u64);
            h.mock.stop(id, n as i64).await;
            let _ = h.launcher.job(id, false).await.unwrap();
        }

        let (status, listed) = json_of(
            call(get_from("/v1/jobs?state=ended&limit=2", T, ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        assert_eq!(
            (listed["state"].as_str(), listed["limit"].as_u64()),
            (Some("ended"), Some(2))
        );
        let jobs = listed["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0]["id"], ids[2], "newest first");
        assert_eq!(jobs[0]["exit_code"], 2);
        assert_eq!(jobs[0]["reason"], "exited");
        assert_eq!(jobs[0]["job_key"], "ended-2");
        assert_eq!(jobs[0]["concurrency_key"], "acme-2");
        // COMPUTERNAME of its env, cleaned, as a name for people (0.2.67).
        assert_eq!(jobs[0]["label"], "robot-2 b");
        assert!(jobs[0]["duration_secs"].is_i64() || jobs[0]["duration_secs"].is_u64());
        let text = listed.to_string();
        for never in [
            "fictitious-env-value",
            "fictitious-command",
            "callback.example",
            "SECRET_VALUE",
        ] {
            assert!(!text.contains(never), "{never} is in {text}");
        }

        let (status, all) =
            json_of(call(get_from("/v1/jobs?state=ended", T, ip)).await.unwrap()).await;
        assert_eq!(
            (
                status,
                all["limit"].as_u64(),
                all["jobs"].as_array().unwrap().len()
            ),
            (StatusCode::OK, Some(50), 3)
        );
        let (status, most) = json_of(
            call(get_from("/v1/jobs?state=ended&limit=2000", T, ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            (status, most["limit"].as_u64()),
            (StatusCode::OK, Some(2000))
        );
        for bad in ["0", "2001", "x"] {
            let (status, _) = json_of(
                call(get_from(
                    &format!("/v1/jobs?state=ended&limit={bad}"),
                    T,
                    ip,
                ))
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "limit={bad}");
        }
        let (status, _) = json_of(
            call(get_from("/v1/jobs?state=ended", None, ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // The running list is as it was.
        let (status, running) = json_of(
            call(get_from("/v1/jobs?state=running", T, ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            (status, running["jobs"].as_array().unwrap().len()),
            (StatusCode::OK, 0)
        );
    }

    #[tokio::test]
    async fn a_caller_lists_cancels_and_is_told_when_its_key_is_busy() {
        let h = harness(4);
        const T: Option<&str> = Some("test-token-value-ok");
        let ip = [203, 0, 113, 10];
        let call = |request| h.app.clone().oneshot(request);
        let push = |key: &str| {
            post(
                &format!(
                    r#"{{"image":"alpine","concurrency_key":"{key}","job_key":"case-{key}-{}"}}"#,
                    rand_suffix()
                ),
                T,
            )
        };
        let (status, first) = json_of(call(push("lawyer-0001")).await.unwrap()).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let (status, _) = json_of(call(push("lawyer-0001")).await.unwrap()).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let (status, busy) = json_of(call(push("lawyer-0001")).await.unwrap()).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            busy,
            json!({"error": "concurrency key busy", "code": "CONCURRENCY_KEY_BUSY",
                   "reason": "concurrency_key_busy",
                   "concurrency_key": "lawyer-0001", "running": 2, "limit": 2})
        );
        h.launcher.settled().await;

        // The listing: both, with their key, oldest first.
        let (status, listed) = json_of(
            call(get_from("/v1/jobs?state=running", T, ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (listed["slots_used"].as_u64(), listed["slots_free"].as_u64()),
            (Some(2), Some(2))
        );
        let jobs = listed["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0]["id"], first["id"]);
        assert_eq!(jobs[0]["concurrency_key"], "lawyer-0001");
        assert_eq!(jobs[0]["phase"], "running");
        let (status, _) = json_of(
            call(get_from("/v1/jobs?state=exited", T, ip))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = json_of(call(get_from("/v1/jobs", None, ip)).await.unwrap()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Cancel: the job ends as launcher_kill, and a second DELETE answers the same.
        let id = first["id"].as_str().unwrap().to_string();
        let delete = |id: &str| {
            let mut request = get_from(&format!("/v1/jobs/{id}"), T, ip);
            *request.method_mut() = axum::http::Method::DELETE;
            request
        };
        for _ in 0..2 {
            let (status, ended) = json_of(call(delete(&id)).await.unwrap()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                (
                    ended["status"].as_str(),
                    ended["reason"].as_str(),
                    ended["exit_code"].as_i64()
                ),
                (Some("exited"), Some("launcher_kill"), Some(137))
            );
        }
        assert!(h.mock.killed().await.contains(&id));
        let (status, _) = json_of(
            call(delete("0123456789abcdef0123456789abcdef"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // The key has room again.
        let (status, _) = json_of(call(push("lawyer-0001")).await.unwrap()).await;
        assert_eq!(status, StatusCode::ACCEPTED);

        let response = call(get_from("/metrics", T, ip)).await.unwrap();
        let text = String::from_utf8(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(text.contains("shutup_and_run_slots_used 2"), "{text}");
        assert!(
            text.contains("shutup_and_run_refusals_total{reason=\"concurrency_key_busy\"} 1"),
            "{text}"
        );
        assert!(
            text.contains("shutup_and_run_jobs_ended{reason=\"launcher_kill\"} 1"),
            "{text}"
        );
        assert!(
            text.contains("shutup_and_run_start_seconds_count"),
            "{text}"
        );
    }

    fn rand_suffix() -> u64 {
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }

    // The server's day, on the mock runtime: prepare the image, bursts of
    // pushes, the cleanup. The figures are the test's, small; the shape is
    // the one in docs/SERVER.md.

    pub(crate) const WORKER: &str = "ghcr.io/owner/selenium-worker:latest";

    pub(crate) fn server_harness(slots: usize, extra: &str) -> Harness {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shutup-and-run-server-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 100m a job, so twenty fit the test machine's committed memory.
        let settings = Settings::from_toml_and_env(
            &format!(
                r#"
                token = "test-token-value-ok"
                max_slots = {slots}
                allowlist = ["alpine", "ghcr.io/owner/selenium-worker"]
                history_path = '{}'
                resource_profile = "server"
                max_job_memory = "100m"
                auth_failures = 30
                {extra}
                "#,
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::new(),
        )
        .unwrap();
        let mock = Arc::new(MockRuntime::new());
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let runtime: Arc<dyn Runtime> = mock.clone();
        let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
        Harness {
            app: router(launcher.clone()),
            launcher,
            mock,
            clock,
        }
    }

    /// `for_secs` (0.4.8): the pause ends by itself, and `/health` says when
    /// it began and when it ends.
    #[tokio::test]
    async fn a_pause_with_an_end_is_over_by_itself() {
        let h = server_harness(1, "");
        let start = 1_700_000_000;
        let drain = |body: Value| {
            let app = h.app.clone();
            async move { send(&app, "POST", "/v1/drain", Some(&body.to_string())).await }
        };
        for bad in [
            json!({"draining": true, "for_secs": 59}),
            json!({"draining": true, "for_secs": 604_801}),
            json!({"draining": false, "for_secs": 3600}),
        ] {
            assert_eq!(drain(bad).await.0, StatusCode::BAD_REQUEST);
        }
        assert!(!h.launcher.draining().unwrap());
        let (status, body) = drain(json!({"draining": true, "for_secs": 3600})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"draining": true, "draining_until": start + 3600})
        );
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(health["draining"], true);
        assert_eq!(health["draining_until"], start + 3600);
        assert!(health["draining_since"].is_i64());
        h.clock.set(start as u64 + 3600);
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(health["draining"], false);
        assert!(health["draining_since"].is_null() && health["draining_until"].is_null());
        // Until someone resumes, as before.
        assert_eq!(
            drain(json!({"draining": true})).await.1,
            json!({"draining": true})
        );
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert!(health["draining_since"].is_i64() && health["draining_until"].is_null());
    }

    #[tokio::test]
    async fn live_slots_persist_and_only_change_future_admission() {
        let base = server_harness(8, "max_starting = 0");
        let mut settings = base.launcher.settings().clone();
        settings.remote_max_slots = Some(10);
        let launcher =
            Launcher::with_clock(settings.clone(), base.mock.clone(), base.clock.clone()).unwrap();
        let app = router(launcher.clone());
        prepared(&app, WORKER).await;
        let push = json!({"image": WORKER}).to_string();
        let mut ids = Vec::new();
        for _ in 0..6 {
            let (status, job) = send(&app, "POST", "/v1/jobs", Some(&push)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{job}");
            ids.push(job["id"].as_str().unwrap().to_owned());
        }
        let edit = json!({"max_slots":4,"revision":0,"operation_id":"a".repeat(32)});
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/edit", &edit);
        let edit = edit.to_string();
        let (status, changed) = send(&app, "PUT", "/v1/admin/slots", Some(&edit)).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(changed["change"]["previous"], 8);
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/update", &changed);
        let (_, health) = send(&app, "GET", "/health", None).await;
        assert_eq!(
            (
                health["slots_used"].as_u64(),
                health["slots_total"].as_u64(),
                health["slots_free"].as_u64()
            ),
            (Some(6), Some(4), Some(0))
        );
        let (status, refusal) = send(&app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refusal}");
        launcher.settled().await;
        for id in &ids[..3] {
            assert_eq!(
                send(&app, "DELETE", &format!("/v1/jobs/{id}"), None)
                    .await
                    .0,
                StatusCode::OK
            );
        }
        assert_eq!(
            send(&app, "POST", "/v1/jobs", Some(&push)).await.0,
            StatusCode::ACCEPTED
        );
        let restarted =
            Launcher::with_clock(settings.clone(), base.mock.clone(), base.clock.clone()).unwrap();
        assert_eq!(restarted.effective().max_slots, 4);
        assert_eq!(
            send(&app, "PUT", "/v1/admin/slots", Some(&edit)).await.1,
            changed
        );
        let second = json!({"max_slots":9,"revision":1,"operation_id":"b".repeat(32)}).to_string();
        let third = json!({"max_slots":10,"revision":1,"operation_id":"c".repeat(32)}).to_string();
        let (a, b) = tokio::join!(
            send(&app, "PUT", "/v1/admin/slots", Some(&second)),
            send(&app, "PUT", "/v1/admin/slots", Some(&third))
        );
        assert!(matches!(
            (a.0, b.0),
            (StatusCode::OK, StatusCode::CONFLICT) | (StatusCode::CONFLICT, StatusCode::OK)
        ));
        assert!(launcher.effective().max_slots >= 9);
        let (_, capacity) = send(&app, "GET", "/v1/admin/slots", None).await;
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/state", &capacity);
        let (_, checks) = send(&app, "GET", "/v1/admin/checks", None).await;
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/report", &checks);
        let (_, history) = send(&app, "GET", "/v1/admin/slots/history", None).await;
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/history", &history);
        assert_eq!(history["changes"].as_array().unwrap().len(), 2);
        let mut restricted = settings.clone();
        restricted.remote_max_slots = Some(8);
        let lower =
            Launcher::with_clock(restricted, base.mock.clone(), base.clock.clone()).unwrap();
        assert_eq!(lower.effective().max_slots, 8);
        let restored = Launcher::with_clock(settings, base.mock, base.clock).unwrap();
        assert_eq!(restored.effective().max_slots, 8);
    }

    #[tokio::test]
    async fn slot_admin_is_server_only_authenticated_and_needs_local_permission() {
        let server = server_harness(3, "");
        let missing = get_from("/v1/admin/slots", None, [203, 0, 113, 20]);
        assert_eq!(
            server.app.clone().oneshot(missing).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let edit = json!({"max_slots":2,"revision":0,"operation_id":"a".repeat(32)}).to_string();
        let (status, body) = send(&server.app, "PUT", "/v1/admin/slots", Some(&edit)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "SLOT_EDIT_DISABLED");
        let other = harness(3);
        let request = get_from("/v1/admin/slots", Some(TOKEN), [203, 0, 113, 20]);
        assert_eq!(
            other.app.oneshot(request).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }

    async fn send(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"));
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        let request = stamp(
            builder
                .body(Body::from(body.unwrap_or_default().to_string()))
                .unwrap(),
            [203, 0, 113, 10],
        );
        json_of(app.clone().oneshot(request).await.unwrap()).await
    }

    pub(crate) async fn prepared(app: &Router, image: &str) -> Value {
        let (status, body) = send(
            app,
            "POST",
            "/v1/images/pull",
            Some(&json!({ "image": image }).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["state"], "pulling");
        for _ in 0..200 {
            let (status, body) =
                send(app, "GET", &format!("/v1/images/pull?image={image}"), None).await;
            assert_eq!(status, StatusCode::OK);
            if body["state"] != "pulling" {
                return body;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{image} never left pulling");
    }

    /// 200 pushes at once, from 50 lawyers, to a server with 20 slots that
    /// starts 5 at a time.
    async fn burst(app: &Router, round: &str) -> Vec<(StatusCode, Value)> {
        let pushes = (0..200).map(|i| {
            let app = app.clone();
            let body = json!({
                "image": WORKER,
                "job_key": format!("{round}-case-{i:03}"),
                "concurrency_key": format!("lawyer-{:02}", i % 50),
                "env": {"CASE_ID": format!("fake-case-{i:03}")},
            })
            .to_string();
            tokio::spawn(async move { send(&app, "POST", "/v1/jobs", Some(&body)).await })
        });
        let all = futures_util::future::join_all(pushes);
        tokio::time::timeout(std::time::Duration::from_secs(30), all)
            .await
            .expect("a burst never hangs")
            .into_iter()
            .map(|answer| answer.unwrap())
            .collect()
    }

    async fn started(h: &Harness, n: u64) {
        for _ in 0..300 {
            if h.mock.start_count().await >= n {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{n} starts never came");
    }

    async fn repeats(h: &Harness) -> Value {
        let (status, body) = send(&h.app, "GET", "/v1/repeats", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    #[tokio::test]
    async fn reduced_slots_keep_existing_repeats_and_start_the_oldest_due() {
        let base = server_harness(8, "max_starting = 0");
        let mut settings = base.launcher.settings().clone();
        settings.remote_max_slots = Some(8);
        let launcher =
            Launcher::with_clock(settings, base.mock.clone(), base.clock.clone()).unwrap();
        let h = Harness {
            app: router(launcher.clone()),
            launcher,
            mock: base.mock,
            clock: base.clock,
        };
        prepared(&h.app, WORKER).await;
        let mut jobs = Vec::new();
        let mut definitions = Vec::new();
        for number in 0..8 {
            let request = json!({"image": WORKER, "job_key": format!("repeat-{number}"),
                "repeat": {"after_secs": if number < 4 { 120 } else { 30 }}})
            .to_string();
            let (status, job) = send(&h.app, "POST", "/v1/jobs", Some(&request)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{job}");
            jobs.push(job["id"].as_str().unwrap().to_owned());
            definitions.push(job["repeat_id"].as_str().unwrap().to_owned());
        }
        started(&h, 8).await;
        let edit = json!({"max_slots":4,"revision":0,"operation_id":"a".repeat(32)}).to_string();
        assert_eq!(
            send(&h.app, "PUT", "/v1/admin/slots", Some(&edit)).await.0,
            StatusCode::OK
        );
        for id in jobs {
            assert_eq!(
                send(&h.app, "DELETE", &format!("/v1/jobs/{id}"), None)
                    .await
                    .0,
                StatusCode::OK
            );
        }
        crate::repeat::pass(&h.launcher).await;
        h.clock.set(h.launcher.now() as u64 + 180);
        crate::repeat::pass(&h.launcher).await;
        started(&h, 12).await;
        let snapshot = repeats(&h).await;
        assert_eq!(snapshot["limit"], 4);
        let rows = snapshot["repeats"].as_array().unwrap();
        assert_eq!(rows.len(), 8);
        for (index, id) in definitions.iter().enumerate() {
            let row = rows.iter().find(|row| row["id"] == id.as_str()).unwrap();
            assert_eq!(row["runs"], if index < 4 { 1 } else { 2 }, "{row}");
        }
    }

    /// The owner's case: a worker that finds nothing to do ends in 40
    /// seconds, and comes back by itself after its wait; pushes take the
    /// 0.3.1: a repeat with `cron` starts nothing when pushed and takes
    /// no slot until its time; then it is owed the next free one, runs, and
    /// waits for the schedule's next time. A start missed while the server
    /// was not running is skipped after `repeat::MISSED_SECS`.
    #[tokio::test]
    async fn a_scheduled_repeat_takes_no_slot_until_its_time() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let cron = crate::cron::Cron::parse("*/10 * * * *").unwrap();
        let now = h.launcher.now();
        let push = json!({
            "image": WORKER,
            "env": {"PORTAL_PASSWORD": "fake-secret-not-real"},
            "job_key": "nightly",
            "repeat": {"cron": "*/10 * * * *"},
        })
        .to_string();
        let (status, made) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let first = crate::repeat::next_scheduled(&cron, now);
        assert_eq!(
            (
                made["state"].as_str(),
                made["runs"].as_i64(),
                made["next_at"].as_i64(),
                made["job"].as_str()
            ),
            (Some("interval"), Some(0), Some(first), None),
            "{made}"
        );
        assert_eq!(made["repeat"], json!({"cron": "*/10 * * * *"}));
        assert!(!made.to_string().contains("fake-secret-not-real"));
        assert!(h.mock.specs().await.is_empty(), "nothing started");
        // The same key again is that repeat.
        let (status, again) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!((status, &again["id"]), (StatusCode::OK, &made["id"]));
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            (
                health["repeats"].as_u64(),
                health["repeats_scheduled"].as_u64(),
                health["slots_free"].as_u64()
            ),
            (Some(1), Some(1), Some(2))
        );
        // Before its time both slots are the pushes'.
        for i in 0..2 {
            let body = json!({"image": WORKER, "job_key": format!("push-{i}")}).to_string();
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        }
        started(&h, 2).await;

        // Its time: no slot, so it waits and the next one is reserved.
        h.clock.set(first as u64);
        crate::repeat::pass(&h.launcher).await;
        assert_eq!(repeats(&h).await["repeats"][0]["state"], "waiting");
        let push0 = h.launcher.store().get_by_key("push-0").unwrap().unwrap().id;
        h.mock.stop(&push0, 0).await;
        h.launcher.job(&push0, false).await.unwrap();
        let late = json!({"image": WORKER, "job_key": "push-late"}).to_string();
        let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&late)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
        crate::repeat::pass(&h.launcher).await;
        started(&h, 3).await;
        let view = &repeats(&h).await["repeats"][0];
        assert_eq!(
            (view["state"].as_str(), view["runs"].as_i64()),
            (Some("running"), Some(1))
        );
        assert!(h
            .mock
            .specs()
            .await
            .pop()
            .unwrap()
            .env
            .contains(&"PORTAL_PASSWORD=fake-secret-not-real".to_string()));

        // It ends: next is the schedule's next time, no jitter.
        let run = view["job"].as_str().unwrap().to_string();
        h.clock.set(first as u64 + 30);
        h.mock.stop(&run, 0).await;
        crate::repeat::pass(&h.launcher).await;
        let view = &repeats(&h).await["repeats"][0];
        let second = crate::repeat::next_scheduled(&cron, first + 30);
        assert_eq!(second - first, 600);
        assert_eq!(
            (view["state"].as_str(), view["next_at"].as_i64()),
            (Some("interval"), Some(second))
        );

        // The server was off at its time and came back two hours later:
        // that start is skipped, the next one kept.
        let back = second + 2 * 3600;
        h.clock.set(back as u64);
        h.launcher.set_started_at(back);
        crate::repeat::pass(&h.launcher).await;
        let view = &repeats(&h).await["repeats"][0];
        assert_eq!(
            (
                view["state"].as_str(),
                view["runs"].as_i64(),
                view["next_at"].as_i64()
            ),
            (
                Some("interval"),
                Some(1),
                Some(crate::repeat::next_scheduled(&cron, back))
            ),
            "{view}"
        );
        assert!(view["note"].as_str().unwrap().contains("skipped"));
        // Within the hour, it is made up.
        let due = view["next_at"].as_i64().unwrap();
        h.clock.set(due as u64 + 600);
        h.launcher.set_started_at(due + 300);
        crate::repeat::pass(&h.launcher).await;
        assert_eq!(repeats(&h).await["repeats"][0]["state"], "running");

        // What is not a schedule is refused, and nothing is kept.
        for (plan, says) in [
            (
                json!({"cron": "0 23 * * 1-5", "after_secs": 60}),
                "not both",
            ),
            (json!({"cron": "0 25 * * *"}), "hour"),
            (
                json!({"cron": "0 23 * * *", "yield": true}),
                "go with after_secs",
            ),
            (json!({}), "after_secs or cron"),
        ] {
            let body = json!({"image": WORKER, "repeat": plan}).to_string();
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            assert!(answer["error"].as_str().unwrap().contains(says), "{answer}");
        }
        assert_eq!(repeats(&h).await["repeats"].as_array().unwrap().len(), 1);
    }

    /// Two repeats with a wait fill a server of two slots; a schedule
    /// does not count against that, and the waits' limit stays.
    #[tokio::test]
    async fn schedules_are_not_held_to_one_repeat_per_slot() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        for i in 0..3 {
            let body = json!({"image": WORKER, "job_key": format!("cron-{i}"),
                              "repeat": {"cron": "@daily"}})
            .to_string();
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            assert_eq!(status, StatusCode::CREATED, "{answer}");
        }
        for i in 0..2 {
            let body = json!({"image": WORKER, "job_key": format!("wait-{i}"),
                              "repeat": {"after_secs": 60}})
            .to_string();
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        }
        let body = json!({"image": WORKER, "repeat": {"after_secs": 60}}).to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(
            (status, answer["code"].as_str()),
            (StatusCode::CONFLICT, Some("REPEATS_FULL"))
        );
        let listed = repeats(&h).await;
        assert_eq!(
            (
                listed["scheduled"].as_u64(),
                listed["repeats"].as_array().unwrap().len()
            ),
            (Some(3), 5)
        );
    }

    #[tokio::test]
    async fn repeat_cancellation_can_finish_a_run_after_the_first_stop_failed() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let push = json!({"image": WORKER, "repeat": {"after_secs": 120}}).to_string();
        let (_, body) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        let repeat = body["repeat_id"].as_str().unwrap();
        started(&h, 1).await;
        h.mock.fail_kill(true).await;
        let path = format!("/v1/repeats/{repeat}");
        let (_, first) = send(&h.app, "DELETE", &path, None).await;
        assert_eq!(first["stopped"], true);
        assert_eq!(first["job_stopped"], false);
        assert_eq!(first["job_ended"], false);
        assert_eq!(repeats(&h).await["repeats"], json!([]));
        h.mock.fail_kill(false).await;
        let (_, second) = send(&h.app, "DELETE", &path, None).await;
        assert_eq!(second["already_removed"], true);
        assert_eq!(second["job_ended"], true);
        assert_eq!(h.mock.start_count().await, 1);
        let count = h.mock.killed().await.len();
        send(&h.app, "DELETE", &path, None).await;
        assert_eq!(h.mock.killed().await.len(), count);
    }

    #[tokio::test]
    async fn image_identity_is_recorded_and_listed_without_changing_callbacks() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let digest = format!("sha256:{}", "a".repeat(64));
        h.mock.set_image_id(&digest).await;
        let (_, body) = send(
            &h.app,
            "POST",
            "/v1/jobs",
            Some(&json!({"image": WORKER}).to_string()),
        )
        .await;
        let id = body["id"].as_str().unwrap();
        started(&h, 1).await;
        // The image inspection happens immediately after start, before settling.
        h.launcher.settled().await;
        let record = h.launcher.store().get(id).unwrap().unwrap();
        assert_eq!(record.image_id.as_deref(), Some(digest.as_str()));
        let (_, status) = send(&h.app, "GET", &format!("/v1/jobs/{id}"), None).await;
        assert_eq!(status["image_id"], digest);
        let (_, running) = send(&h.app, "GET", "/v1/jobs?state=running", None).await;
        assert_eq!(running["jobs"][0]["image_id"], digest);
        assert!(crate::launcher::callback_body(&record)
            .get("image_id")
            .is_none());
        send(&h.app, "DELETE", &format!("/v1/jobs/{id}"), None).await;
        let (_, ended) = send(&h.app, "GET", "/v1/jobs?state=ended", None).await;
        assert_eq!(ended["jobs"][0]["image_id"], digest);
    }

    /// free slots meanwhile, and wait behind it once it is due.
    #[tokio::test]
    async fn a_repeat_comes_back_after_its_wait_and_is_owed_the_next_slot() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        // `night_hours` is read on this machine's clock: the night is the
        // local hour of 1_700_004_600, so the test passes in any zone (#116).
        let local_hour =
            |at: i64| (at + crate::lending::offset_secs(None, at)).rem_euclid(86_400) / 3600;
        let hour = local_hour(1_700_004_600);
        let night = format!("{:02}-{:02}", hour, (hour + 1) % 24);
        assert_ne!(local_hour(1_700_000_040), hour);
        let push = json!({
            "image": WORKER,
            "env": {"QUEUE": "x", "PORTAL_PASSWORD": "fake-secret-not-real", "COMPUTERNAME": " robot <7> "},
            "callback_url": "https://callback.example.com/hook",
            "job_key": "queue-x",
            "repeat": {"after_secs": 120, "night_hours": night, "night_after_secs": 900},
        })
        .to_string();
        let (status, first) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{first}");
        let repeat = first["repeat_id"].as_str().unwrap().to_string();
        let run1 = first["id"].as_str().unwrap().to_string();
        assert_eq!(first["job_key"], Value::Null, "the key is the repeat's");
        assert_eq!(first["repeat"]["after_secs"], 120);
        started(&h, 1).await;
        assert!(h.mock.specs().await[0].env.contains(&"QUEUE=x".to_string()));

        // The same key again is that repeat: nothing new starts.
        let (status, again) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(
            (again["id"].as_str(), again["state"].as_str()),
            (Some(repeat.as_str()), Some("running"))
        );
        assert_eq!(h.launcher.recent_jobs(10).unwrap().len(), 1);

        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            (
                health["repeats"].as_u64(),
                health["repeats_waiting"].as_u64()
            ),
            (Some(1), Some(0))
        );
        let (_, running) = send(&h.app, "GET", "/v1/jobs?state=running", None).await;
        assert_eq!(running["jobs"][0]["repeat_id"], repeat.as_str());
        let listed = repeats(&h).await;
        assert_eq!(listed["repeats"][0]["state"], "running");
        assert_eq!(listed["repeats"][0]["job_key"], "queue-x");
        assert_eq!(listed["repeats"][0]["image"], WORKER);
        // Its name, as its run's (0.2.68): COMPUTERNAME, cleaned.
        assert_eq!(listed["repeats"][0]["label"], "robot 7");
        assert_eq!(running["jobs"][0]["label"], "robot 7");
        let text = listed.to_string();
        for never in [
            "fake-secret-not-real",
            "PORTAL_PASSWORD",
            "callback.example.com",
        ] {
            assert!(!text.contains(never), "{never} in {text}");
        }

        // Nothing to do: it ends at 40 s, an hour or more before the night.
        h.clock.set(1_700_000_040);
        h.mock.stop(&run1, 0).await;
        crate::repeat::pass(&h.launcher).await;
        let view = &repeats(&h).await["repeats"][0];
        assert_eq!(view["state"], "interval", "{view}");
        let next = view["next_at"].as_i64().unwrap();
        assert!(
            (1_700_000_160..=1_700_000_184).contains(&next),
            "120 s and up to a fifth: {next}"
        );
        assert_eq!(view["last_ended_at"], 1_700_000_040);

        // In its wait, both slots are free for pushes.
        for i in 0..2 {
            let body = json!({"image": WORKER, "job_key": format!("demand-{i}")}).to_string();
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        }
        started(&h, 3).await;

        // Due, no slot: it waits, and says why.
        h.clock.set(next as u64);
        crate::repeat::pass(&h.launcher).await;
        let view = &repeats(&h).await["repeats"][0];
        assert_eq!(view["state"], "waiting");
        assert_eq!(view["note"], "no free slot (2 of 2 in use)");
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            (
                health["slots_free"].as_u64(),
                health["repeats_waiting"].as_u64()
            ),
            (Some(0), Some(1))
        );

        // A push ends: its slot is the repeat's, not the next push's.
        let demand = h
            .launcher
            .store()
            .get_by_key("demand-0")
            .unwrap()
            .unwrap()
            .id;
        h.mock.stop(&demand, 0).await;
        h.launcher.job(&demand, false).await.unwrap();
        let late = json!({"image": WORKER, "job_key": "demand-late"}).to_string();
        let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&late)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
        assert_eq!(
            (
                refused["reason"].as_str(),
                refused["repeats_waiting"].as_u64()
            ),
            (Some("no_slots"), Some(1))
        );
        crate::repeat::pass(&h.launcher).await;
        started(&h, 4).await;
        let view = &repeats(&h).await["repeats"][0];
        assert_eq!(
            (view["state"].as_str(), view["runs"].as_i64()),
            (Some("running"), Some(2))
        );
        let run2 = view["job"].as_str().unwrap().to_string();
        assert_ne!(run2, run1);
        let spec = h.mock.specs().await.pop().unwrap();
        assert!(spec
            .env
            .contains(&"PORTAL_PASSWORD=fake-secret-not-real".to_string()));

        // Ended inside the night: the night's wait.
        h.clock.set(1_700_004_600);
        h.mock.stop(&run2, 1).await;
        crate::repeat::pass(&h.launcher).await;
        let next = repeats(&h).await["repeats"][0]["next_at"].as_i64().unwrap();
        assert!(
            (1_700_005_500..=1_700_005_680).contains(&next),
            "900 s and up to a fifth: {next}"
        );

        // Stopped: no run after this, the key is free again.
        h.clock.set(next as u64);
        crate::repeat::pass(&h.launcher).await;
        started(&h, 5).await;
        let run3 = repeats(&h).await["repeats"][0]["job"]
            .as_str()
            .unwrap()
            .to_string();
        let (status, stopped) =
            send(&h.app, "DELETE", &format!("/v1/repeats/{repeat}"), None).await;
        assert_eq!(status, StatusCode::OK, "{stopped}");
        assert_eq!(stopped["job_stopped"], true);
        assert!(h.mock.killed().await.contains(&run3));
        assert_eq!(repeats(&h).await["repeats"], json!([]));
        let (status, again) = send(&h.app, "DELETE", &format!("/v1/repeats/{repeat}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["already_removed"], true);
        assert_eq!(again["job_ended"], true);
        h.clock.set(next as u64 + 3600);
        crate::repeat::pass(&h.launcher).await;
        assert_eq!(h.mock.start_count().await, 5, "nothing after a stop");
        let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }

    /// 0.2.63, the owner's case: every slot holds a repeat that finds
    /// nothing to do. Once a push is refused for lack of a slot, the idle
    /// repeats with `yield` give their turn: pushes take it, and each gets
    /// it back when the job that took it ends. One without `yield` never
    /// gives it; one asked to run now does not wait.
    #[tokio::test]
    async fn an_idle_repeat_with_yield_lends_its_turn_to_pushes_and_gets_it_back() {
        // More starts than `max_starting` within its 20 s.
        let h = server_harness(3, "max_starting = 20");
        prepared(&h.app, WORKER).await;
        let mut ids = Vec::new();
        for (key, yields) in [("queue-a", true), ("queue-b", true), ("queue-c", false)] {
            let push = json!({
                "image": WORKER,
                "job_key": key,
                "repeat": {"after_secs": 60, "yield": yields},
            })
            .to_string();
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            assert_eq!(answer["repeat"]["yield"].as_bool(), yields.then_some(true));
            ids.push((
                answer["repeat_id"].as_str().unwrap().to_string(),
                answer["id"].as_str().unwrap().to_string(),
            ));
        }
        started(&h, 3).await;
        let (a, b, c) = (ids[0].0.clone(), ids[1].0.clone(), ids[2].0.clone());
        let state = |listed: &Value, id: &str| {
            listed["repeats"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id)
                .unwrap()
                .clone()
        };

        // Nothing to do: all three end in 40 s, and are due again by 200.
        h.clock.set(1_700_000_040);
        for (_, run) in &ids {
            h.mock.stop(run, 0).await;
        }
        crate::repeat::pass(&h.launcher).await;
        h.clock.set(1_700_000_200);

        // Without a refused push, nothing changes: the three are owed the
        // slots, and the first push is refused.
        let push =
            |i: usize| json!({"image": WORKER, "job_key": format!("demand-{i}")}).to_string();
        let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&push(0))).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
        assert_eq!(refused["repeats_waiting"], 3);

        // Now there is demand: a and b give their turn, c does not.
        let listed = repeats(&h).await;
        assert_eq!(state(&listed, &a)["state"], "yielding", "{listed}");
        assert_eq!(state(&listed, &b)["state"], "yielding");
        assert_eq!(state(&listed, &c)["state"], "waiting");
        assert_eq!(
            (listed["waiting"].as_u64(), listed["yielding"].as_u64()),
            (Some(1), Some(2))
        );
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            (
                health["slots_free"].as_u64(),
                health["repeats_waiting"].as_u64(),
                health["repeats_yielding"].as_u64()
            ),
            (Some(2), Some(1), Some(2))
        );
        let mut demand = Vec::new();
        for i in 1..=2 {
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&push(i))).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            demand.push(answer["id"].as_str().unwrap().to_string());
        }
        // c's slot stays c's.
        let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(&push(3))).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        crate::repeat::pass(&h.launcher).await;
        started(&h, 6).await;
        let listed = repeats(&h).await;
        assert_eq!(state(&listed, &c)["state"], "running");
        let (va, vb) = (state(&listed, &a), state(&listed, &b));
        assert_eq!(
            (va["state"].as_str(), vb["state"].as_str()),
            (Some("lent"), Some("lent"))
        );
        assert_eq!(listed["lent"], 2);
        // The one due first (their waits differ by the jitter) lends first.
        let (a, b) = if va["next_at"].as_i64() <= vb["next_at"].as_i64() {
            (a, b)
        } else {
            (b, a)
        };
        assert_eq!(state(&listed, &a)["lent_to"], demand[0].as_str());
        assert_eq!(state(&listed, &b)["lent_to"], demand[1].as_str());

        // The job that took a's turn ends: the slot is a's, before any push,
        // and a runs although there is still demand.
        h.mock.stop(&demand[0], 0).await;
        h.launcher.job(&demand[0], false).await.unwrap();
        let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(&push(4))).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "a's turn came back");
        crate::repeat::pass(&h.launcher).await;
        started(&h, 7).await;
        let listed = repeats(&h).await;
        let va = state(&listed, &a);
        assert_eq!(
            (va["state"].as_str(), va["runs"].as_i64()),
            (Some("running"), Some(2))
        );
        assert_eq!(state(&listed, &b)["state"], "lent");

        // A run that has not ended cannot be asked to run now.
        let (status, busy) = send(&h.app, "POST", &format!("/v1/repeats/{a}/run"), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{busy}");
        assert_eq!(busy["code"], "REPEAT_RUNNING");
        let (status, _) = send(&h.app, "POST", "/v1/repeats/unknown/run", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // a idle again: due inside the demand, it gives its turn again.
        let run_a = va["job"].as_str().unwrap().to_string();
        h.clock.set(1_700_000_230);
        h.mock.stop(&run_a, 0).await;
        crate::repeat::pass(&h.launcher).await;
        h.clock.set(1_700_000_320);
        crate::repeat::pass(&h.launcher).await;
        let va = state(&repeats(&h).await, &a);
        assert_eq!(va["state"], "yielding", "{va}");
        assert_eq!(
            va["note"],
            "gives its turn: pushes were refused for lack of a slot"
        );

        // Run now: no wait, no giving its turn; it takes the free slot.
        let (status, now) = send(&h.app, "POST", &format!("/v1/repeats/{a}/run"), None).await;
        assert_eq!(status, StatusCode::OK, "{now}");
        assert_eq!(now["state"], "waiting");
        crate::repeat::pass(&h.launcher).await;
        started(&h, 8).await;
        let va = state(&repeats(&h).await, &a);
        assert_eq!(
            (va["state"].as_str(), va["runs"].as_i64()),
            (Some("running"), Some(3))
        );

        // Five minutes with no refusal: the demand is over, and an idle
        // repeat starts when it is due, as before.
        let run_a = va["job"].as_str().unwrap().to_string();
        h.clock.set(1_700_000_330);
        h.mock.stop(&run_a, 0).await;
        crate::repeat::pass(&h.launcher).await;
        h.clock
            .set(1_700_000_200 + crate::repeat::DEMAND_SECS as u64 + 300);
        assert!(!h.launcher.demand());
        // b's job and c's run end, so the slots are free.
        h.mock.stop(&demand[1], 0).await;
        let run_c = state(&repeats(&h).await, &c)["job"]
            .as_str()
            .unwrap()
            .to_string();
        h.mock.stop(&run_c, 0).await;
        crate::repeat::pass(&h.launcher).await;
        crate::repeat::pass(&h.launcher).await;
        let listed = repeats(&h).await;
        assert_eq!(state(&listed, &a)["state"], "running", "{listed}");
        assert_eq!(state(&listed, &b)["state"], "running");
        assert_eq!(
            (listed["yielding"].as_u64(), listed["lent"].as_u64()),
            (Some(0), Some(0))
        );
    }

    /// #116: with Docker down, a push to a server is `502` `unavailable`,
    /// not `409` `IMAGE_NOT_PRESENT`, and a repeat's note says so.
    #[tokio::test]
    async fn a_docker_that_does_not_answer_is_not_an_absent_image() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let body =
            json!({"image": WORKER, "job_key": "r", "repeat": {"after_secs": 30}}).to_string();
        let (status, first) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{first}");
        started(&h, 1).await;
        let run = first["id"].as_str().unwrap().to_string();
        h.clock.set(1_700_000_010);
        h.mock.stop(&run, 0).await;
        crate::repeat::pass(&h.launcher).await;

        h.mock.fail_lists(true).await;
        h.clock.set(1_700_000_100);
        let push = json!({"image": WORKER, "job_key": "zz"}).to_string();
        let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{refused}");
        assert_eq!(
            (refused["reason"].as_str(), refused["error"].as_str()),
            (Some("unavailable"), Some("docker is unavailable"))
        );
        let (status, state) = send(
            &h.app,
            "GET",
            &format!("/v1/images/pull?image={WORKER}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{state}");
        crate::repeat::pass(&h.launcher).await;
        let view = &repeats(&h).await["repeats"][0];
        assert_eq!(view["note"], "docker is unavailable", "{view}");
        assert_ne!(view["state"], "backoff", "it is tried again at every pass");

        h.mock.fail_lists(false).await;
        crate::repeat::pass(&h.launcher).await;
        started(&h, 2).await;
    }

    #[tokio::test]
    async fn a_repeat_is_a_servers_only_one_per_slot_and_a_start_failure_backs_off() {
        let h = harness(2);
        let body = json!({"image": "alpine", "repeat": {"after_secs": 60}}).to_string();
        let (status, answer) = json_of(
            h.app
                .clone()
                .oneshot(post(&body, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            answer["error"].as_str().unwrap().contains("for a server"),
            "{answer}"
        );
        let (status, _) = send(&h.app, "GET", "/v1/repeats", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let bad = json!({"image": WORKER, "repeat": {"after_secs": 5}}).to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            answer["error"].as_str().unwrap().contains("after_secs"),
            "{answer}"
        );

        h.mock.fail_start(true).await;
        let body = json!({"image": WORKER, "repeat": {"after_secs": 300}}).to_string();
        for _ in 0..2 {
            let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        }
        let (status, full) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            (
                full["code"].as_str(),
                full["reason"].as_str(),
                full["limit"].as_u64()
            ),
            (Some("REPEATS_FULL"), Some("repeats_full"), Some(2))
        );

        // The container could not be created: the managed backoff, not the
        // 300 s, and the count says so.
        for _ in 0..300 {
            if h.launcher.unfinished().await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        crate::repeat::pass(&h.launcher).await;
        let listed = repeats(&h).await;
        for view in listed["repeats"].as_array().unwrap() {
            assert_eq!(
                (view["state"].as_str(), view["failures"].as_i64()),
                (Some("backoff"), Some(1)),
                "{view}"
            );
            assert_eq!(view["last_reason"], "start_failed");
            assert_eq!(view["next_at"], 1_700_000_030);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_burst_fills_the_free_slots_refuses_the_rest_and_a_repeat_starts_nothing_twice() {
        let h = server_harness(20, "");
        // An image that is not here yet: refused at once, nothing pulled.
        let probe = json!({"image": WORKER, "job_key": "probe"}).to_string();
        let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(&probe)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body,
            json!({"error": "image not present", "code": "IMAGE_NOT_PRESENT",
                   "reason": "image_not_present", "image": WORKER})
        );
        assert!(h.mock.pulls().await.is_empty());
        assert!(h.launcher.recent_jobs(10).unwrap().is_empty());

        // Prepared once a day, then every job finds it.
        assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");

        let first = burst(&h.app, "r1").await;
        let accepted: Vec<&Value> = first
            .iter()
            .filter(|(status, _)| *status == StatusCode::ACCEPTED)
            .map(|(_, body)| body)
            .collect();
        assert_eq!(accepted.len(), 20, "exactly the free slots");
        for (status, body) in &first {
            if *status != StatusCode::ACCEPTED {
                assert_eq!(*status, StatusCode::TOO_MANY_REQUESTS, "{body}");
                let reason = body["reason"].as_str().unwrap();
                assert!(
                    ["no_slots", "concurrency_key_busy"].contains(&reason),
                    "{body}"
                );
            }
        }
        // No lawyer over its two, no slot counted twice, every row there.
        let mut per_key: HashMap<String, usize> = HashMap::new();
        let rows = h.launcher.recent_jobs(1000).unwrap();
        assert_eq!(rows.len(), 20);
        for (row, _) in h.launcher.unfinished().await.unwrap() {
            *per_key.entry(row.concurrency_key.unwrap()).or_default() += 1;
        }
        assert_eq!(per_key.values().sum::<usize>(), 20);
        assert!(per_key.values().all(|n| *n <= 2), "{per_key:?}");
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            (health["slots_used"].as_u64(), health["slots_free"].as_u64()),
            (Some(20), Some(0))
        );
        // The ramp: five start, the fifteen others wait their turn, accepted.
        let mock = h.mock.clone();
        for _ in 0..200 {
            if mock.start_count().await == 5 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(h.mock.start_count().await, 5);
        assert_eq!(h.mock.pulls().await, [WORKER], "no pull during the burst");
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(health["slots_used"], 20);

        // Four minutes later the orchestrator sends the same 200 again: the
        // jobs it already has answer 200 with the same id, the rest are
        // refused again, and nothing new is stored or started.
        let ids: std::collections::BTreeSet<String> = accepted
            .iter()
            .map(|job| job["id"].as_str().unwrap().to_string())
            .collect();
        let again = burst(&h.app, "r1").await;
        assert!(again.iter().all(|(s, _)| *s != StatusCode::ACCEPTED));
        let same: std::collections::BTreeSet<String> = again
            .iter()
            .filter(|(s, _)| *s == StatusCode::OK)
            .map(|(_, job)| job["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(same, ids);
        assert_eq!(h.launcher.recent_jobs(1000).unwrap().len(), 20);
        assert_eq!(h.mock.start_count().await, 5);
        let (_, metrics) = send(&h.app, "GET", "/metrics", None).await;
        let metrics = metrics.as_str().unwrap().to_string();
        let refused: u64 = metrics
            .lines()
            .filter(|line| {
                line.starts_with("shutup_and_run_refusals_total{reason=\"no_slots\"}")
                    || line.starts_with(
                        "shutup_and_run_refusals_total{reason=\"concurrency_key_busy\"}",
                    )
            })
            .map(|line| line.rsplit(' ').next().unwrap().parse::<u64>().unwrap())
            .sum();
        assert_eq!(refused, 180 + 180, "{metrics}");

        // Every one canceled, started or waiting: every slot comes back.
        for id in &ids {
            let (status, _) = send(&h.app, "DELETE", &format!("/v1/jobs/{id}"), None).await;
            assert!(
                [StatusCode::OK, StatusCode::ACCEPTED].contains(&status),
                "{status}"
            );
        }
        // settled() waits for starts. A stop requested during a start can
        // still be closing the row after the runtime released the slot.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            h.launcher.settled().await;
            while !h.launcher.unfinished().await.unwrap().is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("every cancelled job closes its history row");
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(health["slots_used"], 0);
        assert!(h.launcher.unfinished().await.unwrap().is_empty());
        assert!(h
            .launcher
            .recent_jobs(1000)
            .unwrap()
            .iter()
            .all(|job| job.reason.as_deref() == Some("launcher_kill")));

        // The next round gets the slots again.
        let next = burst(&h.app, "r2").await;
        let accepted = next
            .iter()
            .filter(|(s, _)| *s == StatusCode::ACCEPTED)
            .count();
        assert_eq!(accepted, 20);
        assert_eq!(h.mock.pulls().await.len(), 1);
    }

    /// A tracing writer into memory.
    #[derive(Clone, Default)]
    struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Every log line of this test binary from the first call on. Global:
    /// a subscriber set for one thread misses events while other tests
    /// register the same call sites. Only this test reads it.
    fn captured_logs() -> Captured {
        static LOGS: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
        LOGS.get_or_init(|| {
            let logs = Captured::default();
            let writer = logs.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::set_global_default(subscriber).expect("one global subscriber");
            logs
        })
        .clone()
    }

    #[tokio::test]
    async fn env_values_reach_the_container_and_no_answer_metric_log_or_callback() {
        let logs = captured_logs();

        // Obviously fictitious values.
        const VALUE: &str = "fake-portal-password-0000";
        let h = server_harness(2, "pull_policy = \"always\"");
        let job = json!({
            "image": "alpine",
            "job_key": "case-env",
            "concurrency_key": "lawyer-00",
            "env": {"PORTAL_PASSWORD": VALUE, "CASE_ID": "fake-case-0001"},
            "callback_url": "http://127.0.0.1:9/hook",
        })
        .to_string();
        let mut seen = Vec::new();
        let (status, accepted) = send(&h.app, "POST", "/v1/jobs", Some(&job)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        seen.push(accepted.to_string());
        h.launcher.settled().await;
        let id = accepted["id"].as_str().unwrap().to_string();
        let env = &h.mock.specs().await[0].env;
        assert!(env.contains(&format!("PORTAL_PASSWORD={VALUE}")), "{env:?}");

        // Every answer about it, and the refusals that name the variable.
        for uri in [
            format!("/v1/jobs/{id}"),
            "/v1/jobs?state=running".to_string(),
            "/metrics".to_string(),
            "/health".to_string(),
        ] {
            seen.push(send(&h.app, "GET", &uri, None).await.1.to_string());
        }
        seen.push(
            send(&h.app, "POST", "/v1/jobs", Some(&job))
                .await
                .1
                .to_string(),
        );
        for bad in [
            json!({"image": "alpine", "env": {"PORTAL_PASSWORD": VALUE, "bad-name": VALUE}}),
            json!({"image": "alpine", "env": {"PORTAL_PASSWORD": format!("{VALUE}\u{0}")}}),
            json!({"image": "ghcr.io/someone/else", "env": {"PORTAL_PASSWORD": VALUE}}),
        ] {
            let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(&bad.to_string())).await;
            assert!(status.is_client_error(), "{body}");
            seen.push(body.to_string());
        }
        let (status, body) = send(
            &h.app,
            "POST",
            "/v1/jobs",
            Some(r#"{"image":"alpine","env":{"PORTAL_PASSWORD":1}}"#),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        seen.push(body.to_string());
        // Its end, and the callback it sends.
        h.mock.stop(&id, 0).await;
        let ended = h.launcher.job(&id, false).await.unwrap().unwrap();
        seen.push(crate::launcher::callback_body(&ended).to_string());
        seen.push(
            send(&h.app, "GET", &format!("/v1/jobs/{id}"), None)
                .await
                .1
                .to_string(),
        );

        for text in &seen {
            assert!(!text.contains(VALUE), "{text}");
        }
        let logged = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
        assert!(logged.contains(&format!("id={id}")), "the log was captured");
        assert!(!logged.contains(VALUE), "{logged}");
        // Should a log line ever print the request or the container's spec
        // whole, it has the names only.
        let request = crate::launcher::LaunchRequest {
            image: "alpine".into(),
            env: HashMap::from([("PORTAL_PASSWORD".to_string(), VALUE.to_string())]),
            timeout_secs: None,
            cpu: None,
            memory_bytes: None,
            shm_bytes: None,
            command: None,
            job_key: None,
            callback_url: None,
            concurrency_key: None,
            files: false,
        };
        let spec = h.mock.specs().await[0].clone();
        for debug in [format!("{request:?}"), format!("{spec:?}")] {
            assert!(debug.contains("PORTAL_PASSWORD"), "{debug}");
            assert!(!debug.contains(VALUE), "{debug}");
        }
    }

    #[tokio::test]
    async fn a_server_tells_its_disk_refuses_below_the_minimum_and_a_timeout_frees_the_slot() {
        use crate::resources::GIB;
        let h = server_harness(2, "min_free_disk = \"20g\"\npull_policy = \"always\"");
        let (status, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(status, StatusCode::OK);
        let machine = &health["machine"];
        assert_eq!(machine["profile"], "server");
        assert_eq!(machine["os"], "linux");
        assert_eq!(machine["disk_free_bytes"], 100 * GIB);
        assert_eq!(machine["min_free_disk_bytes"], 20 * GIB);
        assert_eq!(machine["memory_total_bytes"], 16 * GIB);
        assert_eq!(machine["shortage"], Value::Null);
        assert_eq!(machine["last_cleanup"], Value::Null);

        let mut low = crate::safety::Readings::healthy();
        low.inner.disk_free = Some(5 * GIB);
        h.launcher.set_readings(low);
        let job = r#"{"image":"alpine","timeout_secs":30}"#;
        let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(job)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            (body["reason"].as_str(), body["resource"].as_str()),
            (Some("low_disk"), Some("disk"))
        );
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(health["machine"]["shortage"]["resource"], "disk");
        assert!(h.launcher.recent_jobs(10).unwrap().is_empty());

        // Room again; a job over its time is killed and its slot is free.
        h.launcher.set_readings(crate::safety::Readings::healthy());
        let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(job)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        h.launcher.settled().await;
        let id = body["id"].as_str().unwrap().to_string();
        assert_eq!(
            send(&h.app, "GET", "/health", None).await.1["slots_used"],
            1
        );
        h.clock.set(1_700_000_000 + 31);
        assert_eq!(
            h.launcher.reap_once().await.unwrap(),
            std::slice::from_ref(&id)
        );
        let (_, ended) = send(&h.app, "GET", &format!("/v1/jobs/{id}"), None).await;
        assert_eq!(ended["reason"], "timeout_kill");
        assert_eq!(h.mock.killed().await, [id]);
        assert_eq!(
            send(&h.app, "GET", "/health", None).await.1["slots_used"],
            0
        );
    }

    #[tokio::test]
    async fn server_preserves_future_cron_image_and_records_maintenance() {
        let h = server_harness(4, "");
        assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");
        let body=json!({"image":WORKER,"repeat":{"cron":"0 12 1 * *"},"env":{"SECRET":"never-report-me"}}).to_string();
        let (status, task) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::CREATED, "{task}");
        h.clock.set(1_700_000_000 + 32 * 86400);
        let (_, checks) = send(&h.app, "GET", "/v1/admin/checks", None).await;
        assert!(checks["worker"]["findings"]
            .to_string()
            .contains("CLEANUP_NEVER_COMPLETED"));
        for _ in 0..31 {
            let cleaned = h.launcher.clean_now().await.unwrap();
            assert_eq!(cleaned.protected_images, 1);
        }
        assert_eq!(h.launcher.prune_once().await.unwrap(), (0, 0));
        assert!(h.mock.removed_images().await.is_empty());
        let restarted = Launcher::with_clock(
            h.launcher.settings().clone(),
            h.mock.clone(),
            h.clock.clone(),
        )
        .unwrap();
        let (_, checks) = send(&router(restarted), "GET", "/v1/admin/checks", None).await;
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/report", &checks);
        let worker = &checks["worker"];
        assert_eq!(worker["history"].as_array().unwrap().len(), 30);
        assert_eq!(worker["maintenance"]["status"], "success");
        assert_eq!(worker["week"]["decision"], "INSUFFICIENT_DATA");
        assert!(!worker.to_string().contains("never-report-me"));
        assert!(!worker.to_string().contains(WORKER));
    }

    #[tokio::test]
    async fn partial_sweep_does_not_advance_last_success_and_can_recover_while_busy() {
        let h = server_harness(2, "pull_policy = \"always\"");
        let (_, job) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
        h.launcher.settled().await;
        let id = job["id"].as_str().unwrap();
        h.mock.fail_remove(true).await;
        h.mock.stop(id, 0).await;
        h.launcher.job(id, false).await.unwrap();
        let pass = h.launcher.clean_now().await.unwrap();
        assert_eq!(pass.status, "partial");
        assert_eq!(pass.errors, 1);
        assert!(h.launcher.last_cleanup().is_none());
        let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        h.launcher.settled().await;
        h.mock.fail_remove(false).await;
        assert_eq!(h.launcher.prune_once().await.unwrap().0, 1);
        assert_eq!(h.mock.removed().await, [id]);
        assert_eq!(h.launcher.slots().await.unwrap().used, 1);
    }

    #[tokio::test]
    async fn the_cleanup_runs_beside_a_job_and_keeps_what_was_prepared() {
        let h = server_harness(2, "pull_policy = \"always\"");
        let (status, job) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        h.launcher.settled().await;
        let (status, body) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (&body["status"], &body["images"]),
            (&json!("success"), &json!(0))
        );
        assert_eq!(h.launcher.slots().await.unwrap().used, 1);
        assert!(h.mock.removed_images().await.is_empty());

        // The job ends; a container someone left stopped; a month later the
        // image of that job is unused, the one prepared today is not.
        let id = job["id"].as_str().unwrap();
        h.mock.stop(id, 0).await;
        h.launcher.job(id, false).await.unwrap();
        h.mock.seed_running("left-behind", 0).await;
        h.mock.stop_unseen("left-behind", 0).await;
        h.clock.set(1_700_000_000 + 31 * 86_400);
        assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");
        let before = h.mock.removed().await.len();

        let (status, cleaned) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
        assert_eq!(status, StatusCode::OK, "{cleaned}");
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/cleanup", &cleaned);
        assert_eq!(cleaned["containers"], 0);
        assert_eq!(cleaned["status"], "success");
        assert_eq!(cleaned["images"], 1);
        assert_eq!(
            h.mock.removed().await.len(),
            before,
            "unrecognized container stays"
        );
        assert_eq!(h.mock.removed_images().await, ["alpine"]);
        assert_eq!(h.mock.prunes().await, (0, 0));
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            health["machine"]["last_cleanup"]["at"],
            1_700_000_000 + 31 * 86_400
        );

        // A failed preparation says why; it is not a job.
        h.mock.fail_pull(true).await;
        let failed = prepared(&h.app, "alpine:3.20").await;
        assert_eq!(failed["state"], "failed");
        assert!(
            failed["error"]
                .as_str()
                .unwrap()
                .contains("manifest unknown"),
            "{failed}"
        );
        let (status, _) = send(
            &h.app,
            "POST",
            "/v1/images/pull",
            Some(r#"{"image":"ghcr.io/someone/else"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (_, absent) = send(&h.app, "GET", "/v1/images/pull?image=alpine:9", None).await;
        assert_eq!(absent["state"], "absent");

        // Only a server has the route.
        let pc = harness(1);
        let (status, _) = send(&pc.app, "POST", "/v1/maintenance/cleanup", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A Windows server's cleanup answers at once and goes on with the
    /// temporary folders apart; what it did is in the attempt.
    #[tokio::test]
    async fn the_cleanup_of_the_temporary_folders_goes_on_after_the_answer() {
        let h = server_harness(2, "");
        let dir = h.launcher.settings().history_path.with_extension("temp");
        std::fs::create_dir_all(dir.join("old")).unwrap();
        let trash = dir.join("shutup-and-run-trash-1");
        std::fs::write(&trash, b"12345").unwrap();
        let attempt = || async {
            let (_, health) = send(&h.app, "GET", "/health", None).await;
            health["machine"]["maintenance"].clone()
        };
        let (_, plain) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
        assert!(plain.get("temp").is_none(), "{plain}");
        assert!(attempt().await["temp_days"].is_null());

        h.launcher
            .also_clean(crate::temp::Places::new(vec![dir.clone()], &[]));
        let (status, cleaned) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
        assert_eq!(status, StatusCode::OK, "{cleaned}");
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/cleanup", &cleaned);
        assert_eq!(cleaned["temp"]["status"], "running");
        let mut after = attempt().await;
        for _ in 0..200 {
            if after["last_attempt"]["temp"]["status"] != "running" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            after = attempt().await;
        }
        assert_eq!(after["temp_days"], 3);
        assert_eq!(
            after["last_attempt"]["temp"],
            json!({"status": "success", "removed": 1, "freed_bytes": 5, "in_use": 0})
        );
        assert!(!trash.exists() && dir.join("old").exists(), "made today");
        let (_, checks) = send(&h.app, "GET", "/v1/admin/checks", None).await;
        crate::contract::check_value_schema("slot-admin.schema.json#/$defs/report", &checks);
        assert!(h.launcher.last_cleanup().unwrap().freed_bytes >= 5);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A remote update (0.2.68) holds admission on an idle server only,
    /// once at a time, as a pause in memory; this test machine is no
    /// systemd service of install.sh, so the route says why it cannot.
    #[tokio::test]
    async fn a_remote_update_holds_an_idle_server_and_says_when_it_cannot() {
        use crate::launcher::UpgradeHold;
        let h = server_harness(2, "pull_policy = \"always\"");
        let (status, body) = send(&h.app, "POST", "/v1/upgrade", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "UPGRADE_UNAVAILABLE");
        assert!(body["error"].as_str().unwrap().contains("at the machine"));

        let (status, job) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        h.launcher.settled().await;
        assert_eq!(
            h.launcher.hold_for_upgrade(900).await.unwrap(),
            UpgradeHold::Busy(1)
        );
        assert!(!h.launcher.upgrading());
        let id = job["id"].as_str().unwrap();
        h.mock.stop(id, 0).await;
        h.launcher.job(id, false).await.unwrap();

        assert_eq!(
            h.launcher.hold_for_upgrade(900).await.unwrap(),
            UpgradeHold::Held
        );
        assert_eq!(
            h.launcher.hold_for_upgrade(900).await.unwrap(),
            UpgradeHold::Already
        );
        let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(
            (&health["upgrading"], &health["draining"]),
            (&json!(true), &json!(true))
        );
        assert_eq!(health["upgrade_failed_at"], Value::Null);
        assert_eq!(health["upgrade_failed_why"], Value::Null);
        // Nothing kept: the pause in the history is not touched.
        assert!(!h.launcher.store().draining_at(1_700_000_000).unwrap());

        // It ended and this release still runs: jobs start again, and
        // /health says when it failed.
        h.launcher.release_upgrade("SHA256SUMS does not match");
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        assert_eq!(health["upgrading"], false);
        assert_eq!(health["upgrade_failed_at"], 1_700_000_000);
        assert_eq!(health["upgrade_failed_why"], "SHA256SUMS does not match");
        let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
        assert_eq!(status, StatusCode::ACCEPTED);

        // Its time passes: an update that hangs gives the server back.
        h.launcher.settled().await;
        let ids: Vec<String> = h
            .launcher
            .recent_jobs(10)
            .unwrap()
            .into_iter()
            .map(|j| j.id)
            .collect();
        for id in &ids {
            h.mock.stop(id, 0).await;
            h.launcher.job(id, false).await.unwrap();
        }
        assert_eq!(
            h.launcher.hold_for_upgrade(60).await.unwrap(),
            UpgradeHold::Held
        );
        h.clock.set(1_700_000_061);
        assert!(!h.launcher.upgrading());

        // Only a server has the route.
        let pc = harness(1);
        let (status, _) = send(&pc.app, "POST", "/v1/upgrade", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A push and its `Retry-After`, raw.
    async fn push_waits(app: &Router, body: &str) -> (StatusCode, Option<String>) {
        let request = stamp(
            Request::builder()
                .method("POST")
                .uri("/v1/jobs")
                .header("authorization", format!("Bearer {TOKEN}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            [203, 0, 113, 10],
        );
        let response = app.clone().oneshot(request).await.unwrap();
        let retry = response
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_string());
        (response.status(), retry)
    }

    fn metric(metrics: &str, name: &str) -> Option<String> {
        metrics
            .lines()
            .find(|line| line.starts_with(name) && line[name.len()..].starts_with(' '))
            .map(|line| line.rsplit(' ').next().unwrap().to_string())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_burst_asks_docker_once_and_a_full_machine_says_when_to_try_again() {
        let h = server_harness(1, "");
        let job = json!({"image": WORKER, "job_key": "one"}).to_string();
        // Waiting does not bring the image: no Retry-After.
        assert_eq!(push_waits(&h.app, &job).await, (StatusCode::CONFLICT, None));
        assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");

        let asked = h.mock.image_checks().await;
        let first = burst(&h.app, "r1").await;
        assert_eq!(
            first
                .iter()
                .filter(|(s, _)| *s == StatusCode::ACCEPTED)
                .count(),
            1
        );
        assert_eq!(
            h.mock.image_checks().await - asked,
            1,
            "200 pushes, one question to Docker"
        );
        let (status, retry) = push_waits(&h.app, &job).await;
        assert_eq!(
            (status, retry.as_deref()),
            (StatusCode::TOO_MANY_REQUESTS, Some("15"))
        );

        // What Prometheus alerts on: the disk and memory against their
        // minimums, and when each image was last prepared.
        let (_, metrics) = send(&h.app, "GET", "/metrics", None).await;
        let metrics = metrics.as_str().unwrap();
        assert_eq!(
            metric(
                metrics,
                &format!("shutup_and_run_image_prepared_timestamp_seconds{{image=\"{WORKER}\"}}")
            )
            .as_deref(),
            Some("1700000000")
        );
        assert_eq!(
            metric(metrics, "shutup_and_run_image_prepare_failures_total").as_deref(),
            Some("0")
        );
        assert_eq!(
            metric(metrics, "shutup_and_run_min_free_disk_bytes").as_deref(),
            Some(h.launcher.settings().min_free_disk.to_string().as_str())
        );
        assert!(metric(metrics, "shutup_and_run_disk_free_bytes").is_some());
        assert!(metric(metrics, "shutup_and_run_memory_available_bytes").is_some());
        h.mock.fail_pull(true).await;
        assert_eq!(prepared(&h.app, "alpine:3.20").await["state"], "failed");
        let (_, metrics) = send(&h.app, "GET", "/metrics", None).await;
        assert_eq!(
            metric(
                metrics.as_str().unwrap(),
                "shutup_and_run_image_prepare_failures_total"
            )
            .as_deref(),
            Some("1")
        );

        // A cleanup that removes the image forgets it at once: the next
        // push is refused, not admitted on the remembered answer.
        h.launcher.settled().await;
        let running = h.launcher.unfinished().await.unwrap();
        let id = running[0].0.job.id.clone();
        h.mock.stop(&id, 0).await;
        h.launcher.job(&id, false).await.unwrap();
        h.clock.set(1_700_000_000 + 31 * 86_400);
        let (status, cleaned) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
        assert_eq!(status, StatusCode::OK, "{cleaned}");
        assert_eq!(h.mock.removed_images().await, [WORKER]);
        let again = json!({"image": WORKER, "job_key": "two"}).to_string();
        assert_eq!(
            push_waits(&h.app, &again).await,
            (StatusCode::CONFLICT, None)
        );
    }
    #[tokio::test]
    async fn environment_edits_preserve_running_jobs_and_cron_bookkeeping() {
        for scheduled in [false, true] {
            let h = server_harness(2, "");
            prepared(&h.app, WORKER).await;
            let plan = if scheduled {
                json!({"cron":"* * * * *"})
            } else {
                json!({"after_secs":60})
            };
            let body = json!({"image":WORKER,"job_key":"same-task","command":["echo","unchanged"],"env":{"KEY":"old-value","REMOVE":"old-removed"},"repeat":plan}).to_string();
            let (_, made) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
            let id = if scheduled {
                made["id"].as_str()
            } else {
                made["repeat_id"].as_str()
            }
            .unwrap();
            h.launcher.settled().await;
            let before = h.launcher.store().repeat(id).unwrap().unwrap();
            let path = format!("/v1/repeats/{id}");
            let meta_path = format!("{path}/environment");
            let (_, meta) = send(&h.app, "GET", &meta_path, None).await;
            assert_eq!(meta["revision"], 0);
            assert_eq!(meta["names"], json!(["KEY", "REMOVE"]));
            assert!(!meta.to_string().contains("old-value"));
            // 0.3.11: the values, only to who asks for them.
            let (status, shown) =
                send(&h.app, "GET", &format!("{meta_path}?values=true"), None).await;
            assert_eq!(status, StatusCode::OK, "{shown}");
            assert_eq!(
                shown["env"],
                json!({"KEY":"old-value","REMOVE":"old-removed"})
            );
            assert_eq!(shown["names"], meta["names"]);
            assert!(
                !shown.to_string().contains("unchanged"),
                "never the command"
            );
            crate::contract::check_value_schema(
                "job-result.schema.json#/$defs/repeat-environment",
                &shown,
            );
            let (_, off) = send(&h.app, "GET", &format!("{meta_path}?values=false"), None).await;
            assert_eq!(off, meta);
            let value = " \r\n\"ação🔑\\$= ";
            let patch = json!({"revision":0,"edit_id":"edit-once","set":{"KEY":value,"EMPTY":""},"remove":["REMOVE"]}).to_string();
            let (status, edited) = send(&h.app, "PATCH", &path, Some(&patch)).await;
            assert_eq!(status, StatusCode::OK, "{edited}");
            crate::contract::check_value_schema(
                "job-result.schema.json#/$defs/repeat-environment",
                &edited,
            );
            assert_eq!(edited["revision"], 1);
            assert_eq!(edited["edit_id"], "edit-once");
            assert!(!edited.to_string().contains(value));
            let mut after = h.launcher.store().repeat(id).unwrap().unwrap();
            let request: Value = serde_json::from_str(&after.request).unwrap();
            assert_eq!(request["env"]["KEY"], value);
            assert_eq!(request["env"]["EMPTY"], "");
            assert!(request["env"].get("REMOVE").is_none());
            after.request = before.request.clone();
            after.env_revision = before.env_revision;
            after.env_edit_id = before.env_edit_id.clone();
            assert_eq!(
                after, before,
                "all scheduler fields and original request metadata stay intact"
            );
            if !scheduled {
                let spec = h.mock.specs().await.pop().unwrap();
                assert!(spec.env.contains(&"KEY=old-value".into()));
                crate::repeat::pass(&h.launcher).await;
                assert_eq!(h.mock.start_count().await, 1);
                h.clock.set(1_700_000_100);
                h.mock.stop(before.last_job.as_deref().unwrap(), 0).await;
                h.launcher.reap_once().await.unwrap();
                crate::repeat::pass(&h.launcher).await;
            }
            let next = h.launcher.store().repeat(id).unwrap().unwrap().next_at;
            h.clock.set(next as u64);
            crate::repeat::pass(&h.launcher).await;
            h.launcher.settled().await;
            let spec = h.mock.specs().await.pop().unwrap();
            assert!(spec.env.contains(&format!("KEY={value}")));
            assert!(spec.env.contains(&"EMPTY=".into()));
            assert!(!spec.env.iter().any(|v| v.starts_with("REMOVE=")));
            assert_eq!(h.launcher.store().repeat_count().unwrap(), 1);
            assert_eq!(
                h.launcher
                    .store()
                    .repeat(id)
                    .unwrap()
                    .unwrap()
                    .job_key
                    .as_deref(),
                Some("same-task")
            );
        }
    }

    #[tokio::test]
    async fn two_environment_editors_conflict_and_lost_response_replays_are_safe() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let (_, made) = send(
            &h.app,
            "POST",
            "/v1/jobs",
            Some(&json!({"image":WORKER,"repeat":{"cron":"0 23 * * *"}}).to_string()),
        )
        .await;
        let id = made["id"].as_str().unwrap();
        let path = format!("/v1/repeats/{id}");
        let a = json!({"revision":0,"edit_id":"tab-a","set":{"KEY":"a"}}).to_string();
        let b = json!({"revision":0,"edit_id":"tab-b","set":{"KEY":"b"}}).to_string();
        let (one, two) = tokio::join!(
            send(&h.app, "PATCH", &path, Some(&a)),
            send(&h.app, "PATCH", &path, Some(&b))
        );
        let winner = if one.0 == StatusCode::OK {
            assert_eq!(two.0, StatusCode::CONFLICT);
            &a
        } else {
            assert_eq!(one.0, StatusCode::CONFLICT);
            assert_eq!(two.0, StatusCode::OK);
            &b
        };
        let row = h.launcher.store().repeat(id).unwrap().unwrap();
        assert_eq!(row.env_revision, 1);
        let (status, replay) = send(&h.app, "PATCH", &path, Some(winner)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(replay["revision"], 1);
        assert_eq!(h.launcher.store().repeat(id).unwrap().unwrap(), row);
        let mut changed: Value = serde_json::from_str(winner).unwrap();
        changed["set"]["KEY"] = json!("different");
        assert_eq!(
            send(&h.app, "PATCH", &path, Some(&changed.to_string()))
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            h.mock.start_count().await,
            0,
            "editing a cron starts no job"
        );
    }

    #[tokio::test]
    async fn request_edits_apply_next_or_now_and_keep_the_repeat() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        prepared(&h.app, "alpine:3.20").await;
        let body = json!({"image":WORKER,"job_key":"fix-me","command":["echo","private-arg"],
            "env":{"KEY":"old-value"},"repeat":{"after_secs":60}})
        .to_string();
        let (status, made) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{made}");
        let id = made["repeat_id"].as_str().unwrap().to_string();
        let first = made["id"].as_str().unwrap().to_string();
        h.launcher.settled().await;
        let path = format!("/v1/repeats/{id}");
        let (_, meta) = send(&h.app, "GET", &format!("{path}/environment"), None).await;
        crate::contract::check_value_schema(
            "job-result.schema.json#/$defs/repeat-environment",
            &meta,
        );
        assert_eq!(meta["request"]["image"], WORKER);
        assert_eq!(meta["request"]["command_args"], 2);
        assert_eq!(meta["request"]["callback"], false);
        assert!(
            !meta.to_string().contains("private-arg") && !meta.to_string().contains("old-value")
        );

        // Refused as a push would be, nothing kept.
        let before = h.launcher.store().repeat(&id).unwrap().unwrap();
        for (request, code) in [
            (json!({"image":"someone/else:1"}), StatusCode::FORBIDDEN),
            (json!({"image":"alpine:3.21"}), StatusCode::CONFLICT),
            (json!({"image":null}), StatusCode::BAD_REQUEST),
            (json!({"job_key":"other"}), StatusCode::BAD_REQUEST),
            (json!({"timeout_secs":"soon"}), StatusCode::BAD_REQUEST),
            (json!({"privileged":true}), StatusCode::BAD_REQUEST),
        ] {
            let edit = json!({"revision":0,"edit_id":"refused","request":request}).to_string();
            let (status, answer) = send(&h.app, "PATCH", &path, Some(&edit)).await;
            assert_eq!(status, code, "{request} {answer}");
            assert_eq!(h.launcher.store().repeat(&id).unwrap().unwrap(), before);
        }

        // At the next run: the run going on keeps its request.
        let edit = json!({"revision":0,"edit_id":"next-1","apply":"next",
            "request":{"image":"alpine:3.20","command":null,"timeout_secs":600}})
        .to_string();
        let (status, edited) = send(&h.app, "PATCH", &path, Some(&edit)).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        crate::contract::check_value_schema(
            "job-result.schema.json#/$defs/repeat-environment",
            &edited,
        );
        assert_eq!(
            (edited["revision"].clone(), edited["run"].clone()),
            (json!(1), json!("next"))
        );
        assert_eq!(edited["request"]["command_args"], Value::Null);
        assert!(!h
            .launcher
            .store()
            .get(&first)
            .unwrap()
            .unwrap()
            .is_finished());
        assert_eq!(h.mock.start_count().await, 1);

        // Now: the run is stopped and the repeat is owed the next slot.
        let now = json!({"revision":1,"edit_id":"now-1","apply":"now","set":{"KEY":"new-value"}})
            .to_string();
        let (status, edited) = send(&h.app, "PATCH", &path, Some(&now)).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["run"], "restarted");
        let stopped = h.launcher.store().get(&first).unwrap().unwrap();
        assert_eq!(stopped.reason.as_deref(), Some(crate::REASON_LAUNCHER));
        crate::repeat::pass(&h.launcher).await;
        h.launcher.settled().await;
        assert_eq!(h.mock.start_count().await, 2);
        let spec = h.mock.specs().await.pop().unwrap();
        assert_eq!(spec.image, "alpine:3.20");
        assert!(spec.command.is_none());
        assert!(spec.env.contains(&"KEY=new-value".into()));
        let row = h.launcher.store().repeat(&id).unwrap().unwrap();
        assert_eq!(
            (row.id.as_str(), row.job_key.as_deref(), row.runs),
            (id.as_str(), Some("fix-me"), 2)
        );
        let view = send(&h.app, "GET", &path, None).await.1;
        assert_eq!(view["stats"]["consecutive_failures"], 0, "{view}");

        // A replay stops nothing again.
        let (status, replay) = send(&h.app, "PATCH", &path, Some(&now)).await;
        assert_eq!(
            (status, replay["run"].clone()),
            (StatusCode::OK, json!("unchanged"))
        );
        let running = h
            .launcher
            .store()
            .repeat(&id)
            .unwrap()
            .unwrap()
            .last_job
            .unwrap();
        assert!(!h
            .launcher
            .store()
            .get(&running)
            .unwrap()
            .unwrap()
            .is_finished());
    }

    #[tokio::test]
    async fn invalid_environment_edits_leave_no_partial_changes() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let (_, made) = send(
            &h.app,
            "POST",
            "/v1/jobs",
            Some(
                &json!({"image":WORKER,"env":{"KEEP":"original"},"repeat":{"cron":"0 23 * * *"}})
                    .to_string(),
            ),
        )
        .await;
        let id = made["id"].as_str().unwrap();
        let path = format!("/v1/repeats/{id}");
        let before = h.launcher.store().repeat(id).unwrap().unwrap();
        let edits = [
            json!({}),
            json!({"set":{"BAD-NAME":"secret-not-echoed"}}),
            json!({"set":{"NUL":"\u{0}"}}),
            json!({"set":{"LONG":"a".repeat(16*1024+1)}}),
            json!({"remove":["KEEP","KEEP"]}),
            json!({"set":{"KEEP":"new"},"remove":["KEEP"]}),
            json!({"image":"another-image","set":{"A":"b"}}),
        ];
        for mut edit in edits {
            edit["revision"] = json!(0);
            edit["edit_id"] = json!("invalid-edit");
            let (status, body) = send(&h.app, "PATCH", &path, Some(&edit.to_string())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(!body.to_string().contains("secret-not-echoed"));
            assert_eq!(h.launcher.store().repeat(id).unwrap().unwrap(), before);
        }
        assert_eq!(
            send(&h.app, "GET", "/v1/repeats/unknown/environment", None)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let request = Request::builder()
            .uri(format!("{path}/environment?values=true"))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            h.app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            harness(2)
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(&path)
                        .method("PATCH")
                        .header("authorization", format!("Bearer {TOKEN}"))
                        .body(Body::from("{}"))
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }
    #[tokio::test]
    async fn automation_pause_history_resume_and_export_are_isolated() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let body = json!({"image":WORKER,"job_key":"office","command":["echo","private-command"],"env":{"TOKEN":"private-value"},"metadata":{"client":"Alpha","tags":["daily"]},"repeat":{"after_secs":60}});
        let (status, made) = send(&h.app, "POST", "/v1/jobs", Some(&body.to_string())).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{made}");
        let path = format!("/v1/repeats/{}", made["repeat_id"].as_str().unwrap());
        let manage = format!("{path}/manage");
        h.launcher.settled().await;
        let pause = json!({"revision":0,"paused":true}).to_string();
        assert_eq!(
            send(&h.app, "POST", &manage, Some(&pause)).await.0,
            StatusCode::OK
        );
        let view = send(&h.app, "GET", &path, None).await.1;
        assert_eq!(view["state"], "paused");
        assert_eq!(view["active"], true);
        assert_eq!(view["metadata"]["client"], "Alpha");
        assert_eq!(
            send(&h.app, "POST", &manage, Some(&pause)).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            send(&h.app, "POST", &format!("{path}/run"), None).await.0,
            StatusCode::CONFLICT
        );
        h.mock.stop(made["id"].as_str().unwrap(), 0).await;
        h.launcher.reap_once().await.unwrap();
        crate::repeat::pass(&h.launcher).await;
        h.clock.set(1_700_001_000);
        crate::repeat::pass(&h.launcher).await;
        assert_eq!(
            h.launcher
                .store()
                .repeats_waiting(h.launcher.now(), false)
                .unwrap(),
            0
        );
        assert_eq!(h.mock.start_count().await, 1);
        let data = send(&h.app, "GET", &manage, None).await.1;
        assert!(!data.to_string().contains("private-"));
        assert_eq!(data["definition"]["required_env"], json!(["TOKEN"]));
        assert_eq!(data["history"]["successes_24h"], 1);
        assert_eq!(data["history"]["recent"][0]["id"], made["id"]);
        let resume=json!({"revision":1,"paused":false,"repeat":{"after_secs":90,"night_hours":"22-04","night_after_secs":600,"yield":true},"metadata":{"client":"Beta"}}).to_string();
        assert_eq!(
            send(&h.app, "POST", &manage, Some(&resume)).await.0,
            StatusCode::OK
        );
        for _ in 0..2 {
            crate::repeat::pass(&h.launcher).await;
        }
        h.launcher.settled().await;
        assert_eq!(h.mock.start_count().await, 2);
        let view = send(&h.app, "GET", &path, None).await.1;
        assert_eq!(view["repeat"]["after_secs"], 90);
        assert_eq!(view["metadata"]["client"], "Beta");
        assert_eq!(view["revision"], 2);
    }

    #[tokio::test]
    async fn automation_cron_deadline_skips_paused_ticks_and_invalid_edits_are_atomic() {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let body = json!({"image":WORKER,"repeat":{"cron":"* * * * *"}});
        let made = send(&h.app, "POST", "/v1/jobs", Some(&body.to_string()))
            .await
            .1;
        let id = made["id"].as_str().unwrap();
        let path = format!("/v1/repeats/{id}/manage");
        let original = h.launcher.store().repeat(id).unwrap().unwrap();
        for edit in [
            json!({"revision":0,"repeat":{"cron":"bad"}}),
            json!({"revision":0,"paused":true,"until":1}),
            json!({"revision":0,"metadata":{"token":"private"}}),
            json!({"revision":0,"repeat":{"after_secs":30}}),
        ] {
            assert_eq!(
                send(&h.app, "POST", &path, Some(&edit.to_string())).await.0,
                StatusCode::BAD_REQUEST
            );
            assert_eq!(h.launcher.store().repeat(id).unwrap().unwrap(), original);
        }
        let until = h.launcher.now() + 600;
        let edit =
            json!({"revision":0,"paused":true,"until":until,"repeat":{"cron":"*/2 * * * *"}});
        assert_eq!(
            send(&h.app, "POST", &path, Some(&edit.to_string())).await.0,
            StatusCode::OK
        );
        let next = h.launcher.store().repeat(id).unwrap().unwrap().next_at;
        assert!(next >= until && next < until + 121);
        h.clock.set((until - 1) as u64);
        crate::repeat::pass(&h.launcher).await;
        assert_eq!(h.mock.start_count().await, 0);
        h.clock.set(next as u64);
        for _ in 0..2 {
            crate::repeat::pass(&h.launcher).await;
        }
        h.launcher.settled().await;
        assert_eq!(h.mock.start_count().await, 1);
        send(&h.app, "DELETE", &format!("/v1/repeats/{id}"), None).await;
        assert!(h.launcher.store().repeat(id).unwrap().is_none());
    }
}
