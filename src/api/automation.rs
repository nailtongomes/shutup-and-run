use super::*;
use crate::repeat::{next_scheduled, Plan, NOT_DUE};

pub(crate) fn launch(mut value: Value) -> Result<LaunchRequest, serde_json::Error> {
    if let Some(map) = value.as_object_mut() {
        map.remove("metadata");
    }
    launch_request_from_value(value)
}

pub(crate) fn valid_metadata(v: &Value) -> bool {
    let text = |v: &Value, n| {
        v.as_str()
            .is_some_and(|s| s.len() <= n && !s.chars().any(char::is_control))
    };
    v.as_object().is_some_and(|m| {
        m.iter().all(|(k, v)| match k.as_str() {
            "client" => text(v, 100),
            "description" => text(v, 500),
            "tags" => v
                .as_array()
                .is_some_and(|a| a.len() <= 16 && a.iter().all(|v| text(v, 50))),
            _ => false,
        })
    })
}

pub(super) async fn inspect(State(l): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    let store = l.store();
    let row = match store.repeat(&id) {
        Ok(Some(r)) => r,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
    };
    let Ok(request) = serde_json::from_str::<Value>(&row.request) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let mut definition = json!({"schema_version":1,"image":request["image"],"repeat":serde_json::from_str::<Value>(&row.plan).ok(),"required_env":crate::repeat_env::metadata(&row)["names"]});
    if let Some(key) = &row.job_key {
        definition["job_key"] = json!(key);
    }
    for key in [
        "cpu",
        "memory",
        "shm",
        "timeout_secs",
        "concurrency_key",
        "metadata",
    ] {
        if let Some(v) = request.get(key).filter(|v| !v.is_null()) {
            definition[key] = v.clone();
        }
    }
    let Ok(history) = store.automation_history(&id, l.now(), true) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    ([(header::CACHE_CONTROL,"no-store")],Json(json!({"id":id,"revision":row.env_revision,"definition":definition,"history":history,"paused":row.paused_until>l.now(),"paused_until":(row.paused_until>l.now() && row.paused_until<NOT_DUE).then_some(row.paused_until),"needs_command":!request["command"].is_null(),"needs_callback":!request["callback_url"].is_null()}))).into_response()
}

/// `GET /v1/repeats/{id}/request` (0.4.14): the repeat as a push would make
/// it again, its env, command and callback included, for whoever moves it to
/// another server. Secrets are in it: no other answer has them together, and
/// nothing here logs it.
pub(super) async fn whole(State(l): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    let row = match l.store().repeat(&id) {
        Ok(Some(row)) => row,
        Ok(None) => return error_body(StatusCode::NOT_FOUND, "no such repeat", None),
        Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
    };
    let (Ok(mut request), Ok(plan)) = (
        serde_json::from_str::<Value>(&row.request),
        serde_json::from_str::<Value>(&row.plan),
    ) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    request["repeat"] = plan;
    if let Some(key) = &row.job_key {
        request["job_key"] = json!(key);
    }
    let paused = row.paused_until > l.now();
    let until = (paused && row.paused_until < NOT_DUE).then_some(row.paused_until);
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            json!({"id": id, "revision": row.env_revision, "paused": paused,
            "paused_until": until, "request": request}),
        ),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edit {
    revision: i64,
    #[serde(rename = "repeat")]
    plan: Option<Value>,
    metadata: Option<Value>,
    paused: Option<bool>,
    until: Option<i64>,
}

pub(super) async fn manage(
    State(l): State<Arc<Launcher>>,
    Path(id): Path<String>,
    Json(edit): Json<Edit>,
) -> Response {
    let _guard = l.managed_pass.lock().await;
    let store = l.store();
    let mut row = match store.repeat(&id) {
        Ok(Some(r)) => r,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
    };
    let conflict = || {
        error_body(
            StatusCode::CONFLICT,
            "reload the automation before saving",
            Some(json!({"code":"REPEAT_CONFLICT"})),
        )
    };
    if row.env_revision != edit.revision {
        return conflict();
    }
    let now = l.now();
    if edit.paused.is_none() && edit.plan.is_none() && edit.metadata.is_none() {
        return bad_request("empty edit");
    }
    if edit
        .until
        .is_some_and(|t| edit.paused != Some(true) || t <= now || t >= NOT_DUE)
    {
        return bad_request("invalid pause deadline");
    }
    let Ok(mut plan) = serde_json::from_str::<Plan>(&row.plan) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let mut reset = edit.paused.is_some();
    if let Some(v) = edit.plan {
        let Ok(new) = Plan::parse(v) else {
            return bad_request("invalid schedule");
        };
        if new.cron.is_some() != plan.cron.is_some() {
            return bad_request("keep the same schedule type");
        }
        reset |= new != plan;
        plan = new;
        row.plan = json!(plan).to_string();
    }
    if let Some(meta) = edit.metadata {
        if !valid_metadata(&meta) {
            return bad_request("invalid metadata");
        }
        let Ok(mut req) = serde_json::from_str::<Value>(&row.request) else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        req["metadata"] = meta;
        row.request = req.to_string();
        if row.request.len() > MAX_BODY {
            return bad_request("updated request too large");
        }
    }
    if let Some(paused) = edit.paused {
        row.paused_until = if paused {
            edit.until.unwrap_or(NOT_DUE)
        } else {
            0
        };
    }
    if reset && row.next_at < NOT_DUE {
        let base = now.max(row.paused_until);
        row.next_at = if base >= NOT_DUE {
            now
        } else if let Some(cron) = plan.schedule() {
            next_scheduled(&cron, base - 1 + i64::from(base == now))
        } else if edit.paused.is_some() {
            base
        } else {
            base + plan.wait_secs(base, crate::lending::offset_secs(None, base)) as i64
        };
    }
    match store.configure_repeat(&row, reset) {
        Ok(true) => {
            l.managed_changed.notify_one();
            Json(json!({"id":id,"revision":edit.revision+1})).into_response()
        }
        Ok(false) => conflict(),
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}
