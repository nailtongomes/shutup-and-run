//! A task of this PC as a request for a server, the values and the templates.

use super::*;

pub(super) const LOCAL_TIMEOUT: Duration = Duration::from_secs(60);

/// Asks this PC's worker through its own CLI, never its files: on Windows
/// that goes into the distribution, as at a terminal.
pub(super) async fn local_cli(args: Vec<String>) -> Result<Value, String> {
    let out = tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::wsl::run_self(&args, LOCAL_TIMEOUT)
    })
    .await
    .map_err(|e| e.to_string())??;
    let json: Value = serde_json::from_str(out.1.trim())
        .map_err(|_| "this PC's worker did not answer: is it installed here?".to_string())?;
    if json.get("ok") == Some(&Value::Bool(false)) {
        let text = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or_default();
        return Err(format!("{} {}", text("error"), text("hint"))
            .trim()
            .to_string());
    }
    Ok(json)
}

/// The managed containers of this PC, by name. Not on the web panel: the
/// machine it runs on is not the owner's PC.
pub(super) async fn local_tasks(State(monitor): State<Arc<Monitor>>) -> Response {
    if monitor.is_web() {
        return refused(
            StatusCode::NOT_FOUND,
            "the web panel has no tasks of this machine",
        );
    }
    match local_cli(vec!["managed".into(), "list".into(), "--json".into()]).await {
        Ok(json) => {
            let names: Vec<Value> = json
                .get("containers")
                .and_then(Value::as_array)
                .map(|list| list.iter().filter_map(|c| c.get("name").cloned()).collect())
                .unwrap_or_default();
            Json(json!({"ok": true, "names": names})).into_response()
        }
        Err(e) => refused(StatusCode::BAD_GATEWAY, e),
    }
}

/// One managed container's definition as a request for `POST /v1/jobs`.
/// Its secrets come by name, as `{{kv.NAME}}`: `managed show` never prints
/// a value, and the person keeps the server's in the monitor's store.
pub(super) async fn local_task(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<Named>,
) -> Response {
    if monitor.is_web() {
        return refused(
            StatusCode::NOT_FOUND,
            "the web panel has no tasks of this machine",
        );
    }
    let name_ok = (1..=64).contains(&form.name.len())
        && form
            .name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !name_ok {
        return refused(StatusCode::BAD_REQUEST, "not a managed container's name");
    }
    let args = vec![
        "managed".into(),
        "show".into(),
        form.name.clone(),
        "--json".into(),
    ];
    match local_cli(args).await {
        Ok(json) => {
            let (request, secrets) = request_of(&json["definition"]);
            let kv = monitor.book.lock().expect("book").kv.clone();
            let missing: Vec<&String> = secrets.iter().filter(|k| !kv.contains_key(*k)).collect();
            Json(json!({"ok": true, "request": request, "secrets": secrets, "missing": missing}))
                .into_response()
        }
        Err(e) => refused(StatusCode::BAD_GATEWAY, e),
    }
}

/// A managed definition without its policy, as a job: the same fields, a
/// `job_key` of its name and `{i}`, and each secret as `{{kv.NAME}}`, a
/// value of this monitor's store, never the PC's.
pub(super) fn request_of(definition: &Value) -> (Value, Vec<String>) {
    let mut env = definition
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let secrets: Vec<String> = definition
        .get("secret_env")
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    for key in &secrets {
        env.insert(key.clone(), Value::String(format!("{{{{kv.{key}}}}}")));
    }
    let name = definition
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("task");
    let mut request = serde_json::Map::new();
    request.insert(
        "image".into(),
        definition.get("image").cloned().unwrap_or_default(),
    );
    request.insert("job_key".into(), json!(format!("{name}-{{i}}")));
    for key in ["command", "cpu", "memory", "shm", "timeout_secs"] {
        if let Some(value) = definition.get(key).filter(|v| !v.is_null()) {
            request.insert(key.into(), value.clone());
        }
    }
    if !env.is_empty() {
        request.insert("env".into(), Value::Object(env));
    }
    (Value::Object(request), secrets)
}

// ---------------------------------------------------------------------------
// The store of values and the templates

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KvForm {
    pub(super) name: String,
    pub(super) value: String,
}

/// Set a value. The answer and the page never carry it back.
pub(super) async fn set_kv(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<KvForm>,
) -> Response {
    let name = form.name.trim().to_string();
    if let Err(e) = kv_checked(&name, &form.value) {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    match monitor.change(|book| {
        book.kv.insert(name.clone(), form.value);
        Ok(())
    }) {
        Ok(()) => Json(json!({"ok": true, "name": name})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

pub(super) async fn remove_kv(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<Named>,
) -> Response {
    match monitor.change(|book| {
        book.kv
            .remove(&form.name)
            .map(|_| ())
            .ok_or_else(|| format!("no value named {:?}", form.name))
    }) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

/// Save a template, or replace the one of the same name.
pub(super) async fn save_template(
    State(monitor): State<Arc<Monitor>>,
    Json(template): Json<Template>,
) -> Response {
    let template = match template.checked() {
        Ok(template) => template,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let name = template.name.clone();
    match monitor.change(|book| {
        book.templates.retain(|t| t.name != template.name);
        book.templates.push(template);
        book.templates.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }) {
        Ok(()) => Json(json!({"ok": true, "name": name})).into_response(),
        Err(e) => refused(StatusCode::BAD_REQUEST, e),
    }
}

pub(super) async fn remove_template(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<Named>,
) -> Response {
    match monitor.change(|book| {
        let before = book.templates.len();
        book.templates.retain(|t| t.name != form.name);
        if book.templates.len() == before {
            return Err(format!("no template named {:?}", form.name));
        }
        Ok(())
    }) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => refused(StatusCode::NOT_FOUND, e),
    }
}

// ---------------------------------------------------------------------------
// Preparing an image, pausing a server: one call each, after a confirmation
