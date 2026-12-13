//! Live slot settings and typed operational checks for servers.
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::launcher::{LaunchError, Launcher};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub max_slots: usize,
    pub revision: i64,
    pub operation_id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub revision: i64,
    pub operation_id: String,
    pub at: i64,
    pub previous: usize,
    pub max_slots: usize,
}

pub(crate) fn operation_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": code, "code": code}))).into_response()
}

pub(crate) async fn read(State(launcher): State<Arc<Launcher>>) -> Response {
    if let Ok(state) = snapshot(&launcher).await {
        Json(state).into_response()
    } else {
        error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE")
    }
}

async fn snapshot(launcher: &Launcher) -> Result<serde_json::Value, LaunchError> {
    let settings = launcher.settings();
    let slots = launcher.slots().await.ok();
    let (revision, current) = launcher
        .store()
        .slot_state()
        .map_err(|_| LaunchError::Unavailable("slot history unavailable".into()))?;
    let effective = current
        .filter(|&value| {
            settings
                .remote_max_slots
                .is_some_and(|ceiling| value <= ceiling)
        })
        .unwrap_or(settings.max_slots);
    let slots = slots.filter(|slots| slots.total == effective);
    Ok(json!({
        "configured_max_slots": settings.max_slots,
        "effective_max_slots": effective,
        "local_max_slots": settings.remote_max_slots,
        "revision": revision,
        "used": slots.as_ref().map(|slots| slots.used),
        "free": slots.as_ref().map(|slots| slots.free),
        "repeats_waiting": slots.as_ref().map(|slots| slots.waiting),
        "draining": launcher.draining()?,
        "max_starting": settings.max_starting,
        "max_jobs_per_key": settings.max_jobs_per_key,
        "max_job_memory_bytes": settings.max_job_memory,
        "max_job_cpus": settings.max_job_cpus,
    }))
}

pub(crate) async fn update(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let Ok(edit) = serde_json::from_slice::<Edit>(&body) else {
        return error(StatusCode::BAD_REQUEST, "SLOT_EDIT_INVALID");
    };
    if !(1..=256).contains(&edit.max_slots)
        || edit.revision < 0
        || !operation_ok(&edit.operation_id)
    {
        return error(StatusCode::BAD_REQUEST, "SLOT_EDIT_INVALID");
    }
    match launcher.change_slots(&edit).await {
        Ok(Some(change)) => Json(json!({"change": change})).into_response(),
        Ok(None) => error(StatusCode::CONFLICT, "SLOT_REVISION_CONFLICT"),
        Err(LaunchError::Draining) => error(StatusCode::CONFLICT, "SLOT_UPGRADE_IN_PROGRESS"),
        Err(LaunchError::Forbidden) => error(StatusCode::CONFLICT, "SLOT_EDIT_DISABLED"),
        Err(LaunchError::BadRequest(_)) => error(StatusCode::BAD_REQUEST, "SLOT_LOCAL_LIMIT"),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE"),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HistoryQuery {
    limit: Option<usize>,
    operation_id: Option<String>,
}

pub(crate) async fn history(
    State(launcher): State<Arc<Launcher>>,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(20);
    if !(1..=100).contains(&limit)
        || query
            .operation_id
            .as_deref()
            .is_some_and(|id| !operation_ok(id))
    {
        return error(StatusCode::BAD_REQUEST, "SLOT_HISTORY_INVALID");
    }
    match launcher
        .store()
        .slot_history(limit, query.operation_id.as_deref())
    {
        Ok(changes) => Json(json!({"changes": changes})).into_response(),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE"),
    }
}

pub(crate) async fn checks(State(launcher): State<Arc<Launcher>>) -> Response {
    let Ok(capacity) = snapshot(&launcher).await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE");
    };
    let machine = launcher.machine_health();
    let settings = launcher.settings();
    let Ok(rows) = launcher.store().recent(crate::jobs::DEFAULT_LIMIT) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE");
    };
    let usage = crate::jobs::summary(&rows);
    let effective = capacity["effective_max_slots"].as_u64().unwrap_or(1);
    let docker_available = capacity["used"].is_number();
    let suggested = match (
        machine["memory_total_bytes"].as_u64(),
        settings.max_job_memory.filter(|limit| *limit > 0),
        usage.memory_peak_max,
    ) {
        (Some(total), Some(per_job), Some(peak))
            if docker_available
                && usage.measured >= crate::jobs::MIN_MEASURED
                && peak <= per_job
                && machine["shortage"].is_null() =>
        {
            let budget = total.saturating_sub(settings.min_free_memory);
            let cpu_limit = match (machine["cpus"].as_u64(), settings.max_job_cpus) {
                (Some(cpus), Some(per_job)) if per_job > 0.0 => {
                    (cpus as f64 / per_job).floor() as u64
                }
                _ => 256,
            };
            let fit = (budget / per_job)
                .min(cpu_limit)
                .min(settings.remote_max_slots.unwrap_or(256) as u64);
            (fit > effective).then_some(fit)
        }
        _ => None,
    };
    Json(json!({
        "capacity": capacity,
        "worker":launcher.worker_report(&capacity,&machine),
        "checks": {
            "docker_available": docker_available,
            "managed_mode": launcher.managed_mode().ok(),
            "shortage": machine["shortage"]["resource"],
            "memory_available_bytes": machine["memory_available_bytes"],
            "disk_free_bytes": machine["disk_free_bytes"],
            "load1": machine["load1"],
            "cpus": machine["cpus"],
        },
        "recommendation": {
            "sample_size": usage.measured,
            "memory_peak_bytes": usage.memory_peak_max,
            "suggested_max_slots": suggested,
        }
    }))
    .into_response()
}
