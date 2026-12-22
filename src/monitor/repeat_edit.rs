//! Admin-only proxy for a repeat's edit metadata and an explicit PATCH:
//! its environment (0.3.3) and the rest of its request, at the next run or
//! now (0.3.8). The editor shows the environment as it is (0.3.11), with
//! each value of this monitor's store by its reference (`{{kv.NAME}}`), so
//! a stored value stays off the page; only what the person changed travels
//! back to the worker.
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
    /// 0.3.11: the kept values, from a server that answers them; on the way
    /// to the page, a stored value is its reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    env: Option<BTreeMap<String, String>>,
    /// 0.3.8: the request's image, sizes and limits, and whether it has a
    /// command and a callback; absent from an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<Value>,
    /// 0.3.8: what became of the run, when `apply` was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run: Option<String>,
}
/// Below these, a stored value (`1`, `true`, `prod`) is in a text by chance:
/// the text is shown as it is, unless the variable has the value's name.
const REFERENCE_WHOLE: usize = 6;
const REFERENCE_PART: usize = 8;

/// `value` with what this monitor's store holds put back as `{{kv.NAME}}`:
/// what a person typed when they made the request, as a rule. One the store
/// no longer holds (changed since, or typed as it is) stays as it is, which
/// is how a repeat left with an old password shows. Always a text that
/// `with_kv` turns into `value` again, else `value` itself.
pub(super) fn as_reference(name: &str, value: &str, kv: &BTreeMap<String, String>) -> String {
    if value.is_empty() {
        return String::new();
    }
    let named = kv.get(name).filter(|v| *v == value).map(|_| name);
    let whole = named.or_else(|| {
        kv.iter()
            .find(|(_, v)| *v == value && v.len() >= REFERENCE_WHOLE)
            .map(|(n, _)| n.as_str())
    });
    if let Some(found) = whole {
        return format!("{{{{kv.{found}}}}}");
    }
    let mut parts: Vec<(&String, &String)> = kv
        .iter()
        .filter(|(_, v)| v.len() >= REFERENCE_PART && value.contains(v.as_str()))
        .collect();
    parts.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    let mut out = String::new();
    let mut rest = value;
    while let Some(c) = rest.chars().next() {
        match parts.iter().find(|(_, v)| rest.starts_with(v.as_str())) {
            Some((n, v)) => {
                out.push_str(&format!("{{{{kv.{n}}}}}"));
                rest = &rest[v.len()..];
            }
            None => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    match with_kv(&json!(out), kv) {
        Ok(Value::String(back)) if back == value => out,
        _ => value.to_string(),
    }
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
            // A server before 0.3.11 ignores the parameter: names only.
            format!("/v1/repeats/{id}/environment?values=true"),
        )
    };
    let response = send(&client, &server, method, &path, patch.as_ref(), &seen).await;
    monitor.wake.notify_one();
    match response {
        Ok((200, _, body)) => match serde_json::from_slice::<Metadata>(&body) {
            Ok(mut meta)
                if meta.id == id
                    && meta.revision >= 0
                    && meta.names.len() <= 128
                    && meta.request.as_ref().is_none_or(Value::is_object) =>
            {
                if let Some(env) = &mut meta.env {
                    let kv = monitor.book.lock().expect("book").kv.clone();
                    for (name, value) in env.iter_mut() {
                        *value = as_reference(name, value, &kv);
                    }
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_stored_value_is_shown_by_its_reference_and_reads_back_the_same() {
        let kv = kv(&[
            ("PORTAL_PASSWORD", "demo-password-1"),
            ("PORTAL_LONG", "demo-password-1-longer"),
            ("SHORT", "1"),
            ("PIN", "4321"),
            ("SAME", "demo-password-1"),
            ("EMPTY", ""),
            ("ODD", "{{kv.NOWHERE}}"),
        ]);
        for (name, value, shown) in [
            ("ANY", "demo-password-1", "{{kv.PORTAL_PASSWORD}}"),
            // Two names for one value: the variable's own name first.
            ("SAME", "demo-password-1", "{{kv.SAME}}"),
            // The longest first, and more than one in a text.
            ("ANY", "demo-password-1-longer", "{{kv.PORTAL_LONG}}"),
            (
                "URL",
                "http://u:demo-password-1@host.example/?k=demo-password-1-longer",
                "http://u:{{kv.PORTAL_PASSWORD}}@host.example/?k={{kv.PORTAL_LONG}}",
            ),
            // A short value is there by chance, unless the name says so.
            ("RETRIES", "1", "1"),
            ("SHORT", "1", "{{kv.SHORT}}"),
            ("YEAR", "4321", "4321"),
            // Changed since in the store, or typed as it is.
            ("ANY", "demo-password-0", "demo-password-0"),
            ("EMPTY", "", ""),
            ("TEXT", " ação\r\n🔑 ", " ação\r\n🔑 "),
        ] {
            let got = as_reference(name, value, &kv);
            assert_eq!(got, shown, "{name}");
            assert_eq!(with_kv(&json!(got), &kv).unwrap(), json!(value), "{name}");
        }
        // A text that already has a reference's form is not put together
        // with one of ours: it would not read back.
        let both = "{{kv.GONE}} demo-password-1";
        assert_eq!(as_reference("ANY", both, &kv), both);
    }
}
