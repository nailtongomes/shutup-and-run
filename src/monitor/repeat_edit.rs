//! Admin-only proxy for a repeat's edit metadata and an explicit PATCH:
//! its environment (0.3.3) and the rest of its request, at the next run or
//! now (0.3.8). The worker keeps the values; only selected new values
//! travel to it.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditForm {
    name: String,
    id: String,
    patch: crate::repeat_env::Patch,
    binding: String,
}
#[derive(Deserialize, Serialize)]
struct Metadata {
    id: String,
    revision: i64,
    edit_id: Option<String>,
    names: Vec<String>,
    /// 0.3.8: the request's image, sizes and limits, and whether it has a
    /// command and a callback; absent from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<Value>,
    /// 0.3.8: what became of the run, when `apply` was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<String>,
}
async fn forward(
    monitor: &Monitor,
    name: &str,
    id: &str,
    patch: Option<Value>,
    binding: Option<&str>,
) -> Response {
    if !job_id_ok(id) {
        return refused(StatusCode::BAD_REQUEST, "invalid repeat id");
    }
    let Some(server) = monitor.server(name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if binding.is_some_and(|bound| bound != server.identity()) {
        return refused(
            StatusCode::CONFLICT,
            "server identity changed; reopen the environment editor",
        );
    }
    if let Some(response) = monitor.stopped(name) {
        return response;
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(c) => c,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let (method, path) = if patch.is_some() {
        (reqwest::Method::PATCH, format!("/v1/repeats/{id}"))
    } else {
        (
            reqwest::Method::GET,
            format!("/v1/repeats/{id}/environment"),
        )
    };
    let response = send(&client, &server, method, &path, patch.as_ref(), &seen).await;
    monitor.wake.notify_one();
    match response {
        Ok((200, _, body)) => match serde_json::from_slice::<Metadata>(&body) {
            Ok(meta)
                if meta.id == id
                    && meta.revision >= 0
                    && meta.names.len() <= 128
                    && meta.request.as_ref().is_none_or(Value::is_object) =>
            {
                Json(json!({"ok":true,"environment":meta,"binding":server.identity(),"server_url":server.url}))
                    .into_response()
            }
            _ => refused(
                StatusCode::BAD_GATEWAY,
                "invalid edit response; read the edit state before retrying",
            ),
        },
        Ok((status, _, body)) => {
            if status == 401 || status == 403 {
                monitor.mark(
                    name,
                    if status == 401 {
                        TOKEN_REJECTED
                    } else {
                        BANNED
                    },
                    "repeat environment".into(),
                );
            }
            let code = if status == 409 {
                "REPEAT_ENV_CONFLICT"
            } else {
                SERVER_ERROR
            };
            (StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),Json(json!({"ok":false,"error":error_text(&body),"code":code,"hint":crate::hints::hint(code)}))).into_response()
        }
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
            if code == TOKEN_REJECTED || code == BANNED {
                monitor.mark(name, code, detail);
            }
            (StatusCode::BAD_GATEWAY,Json(json!({"ok":false,"code":code,"error":"edit outcome unknown; read its state before retrying","hint":crate::hints::hint(code)}))).into_response()
        }
    }
}
pub(super) async fn metadata(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    forward(&monitor, &form.name, &form.id, None, None).await
}
pub(super) async fn save(
    State(monitor): State<Arc<Monitor>>,
    Json(mut form): Json<EditForm>,
) -> Response {
    if let Err(e) = form.patch.check() {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    let kv = monitor.book.lock().expect("book").kv.clone();
    form.patch.set = match with_kv(&json!(form.patch.set), &kv)
        .and_then(|v| serde_json::from_value(v).map_err(|_| "invalid environment values".into()))
    {
        Ok(set) => set,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    // A new command or callback may name a value too (`{{kv.NAME}}`).
    form.patch.request = match with_kv(&Value::Object(form.patch.request), &kv) {
        Ok(Value::Object(request)) => request,
        Ok(_) => return refused(StatusCode::BAD_REQUEST, "invalid request fields"),
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    forward(
        &monitor,
        &form.name,
        &form.id,
        Some(json!(form.patch)),
        Some(&form.binding),
    )
    .await
}
