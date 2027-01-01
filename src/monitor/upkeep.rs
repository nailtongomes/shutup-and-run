//! What one server is asked to do: an image, a pause, its maintenance, its
//! scripts, its logs, its update. One call each, after a confirmation.

use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImageForm {
    pub(super) name: String,
    pub(super) image: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DrainForm {
    pub(super) name: String,
    pub(super) draining: bool,
    /// 0.4.8: the server resumes by itself after this many seconds.
    #[serde(default)]
    pub(super) for_secs: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NameForm {
    pub(super) name: String,
}

/// One call to a server on the person's behalf, its answer passed on: the
/// status and the body, which for these routes holds no secret.
pub(super) async fn relay(
    monitor: &Monitor,
    name: &str,
    method: reqwest::Method,
    path: &str,
    json: Option<Value>,
) -> Response {
    let Some(server) = monitor.server(name) else {
        return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
    };
    let answer = relay_server(monitor, server, method, path, json).await;
    monitor.wake.notify_one();
    answer
}

/// The status the server itself answered, for who asked through
/// `relay_server`: the page's answer is always `200`.
#[derive(Clone, PartialEq)]
pub(super) struct Answered(u16);

pub(super) async fn relay_server(
    monitor: &Monitor,
    server: Server,
    method: reqwest::Method,
    path: &str,
    json: Option<Value>,
) -> Response {
    if let Some(answer) = monitor.stopped(&server.name) {
        return answer;
    }
    let answer = match monitor.send_to(&server, method, path, json.as_ref()).await {
        Ok(answer) => answer,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    match answer {
        Ok((status, _, body)) => {
            let body = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            let code = match status {
                401 => Some(TOKEN_REJECTED),
                403 if body.is_null() => Some(BANNED),
                _ => None,
            };
            if let Some(code) = code {
                monitor.mark(&server.name, code, path.to_string());
            }
            if (200..300).contains(&status) {
                permits::noted(monitor, &server.name, path, &body);
            }
            // What the folder of a server's own scripts answers has a next step.
            let own = body["code"]
                .as_str()
                .filter(|code| {
                    crate::local::CODES.contains(code)
                        || crate::outputs::CODES.contains(code)
                        || crate::robotfiles::CODES.contains(code)
                        || crate::permits::CODES.contains(code)
                });
            let hint = code.or(own).map(crate::hints::hint);
            let mut answer = Json(json!({
                "ok": (200..300).contains(&status),
                "status": status,
                "answer": body,
                "error": (!(200..300).contains(&status)).then(|| error_text(&serde_json::to_vec(&body).unwrap_or_default())),
                "code": code,
                "hint": hint,
            }))
            .into_response();
            answer.extensions_mut().insert(Answered(status));
            answer
        }
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"ok": false, "code": code, "hint": crate::hints::hint(code), "error": detail})),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum AdminAction {
    Checks,
    History {
        operation_id: Option<String>,
    },
    Slots {
        max_slots: usize,
        /// 0.4.9; left out for a server before it, which knows neither.
        max_job_memory_bytes: Option<u64>,
        min_free_memory_bytes: Option<u64>,
        revision: i64,
        operation_id: String,
    },
    Cleanup,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AdminForm {
    pub(super) name: String,
    pub(super) binding: String,
    pub(super) command: AdminAction,
}

pub(super) async fn server_admin(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<AdminForm>,
) -> Response {
    use reqwest::Method;
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "unknown server");
    };
    if server.identity() != form.binding {
        return refused(StatusCode::CONFLICT, "server identity changed");
    }
    let (method, path, body) = match form.command {
        AdminAction::Checks => (Method::GET, "/v1/admin/checks".to_owned(), None),
        AdminAction::History { operation_id } => {
            let mut path = "/v1/admin/slots/history".to_owned();
            if let Some(id) = operation_id {
                if !crate::capacity::operation_ok(&id) {
                    return refused(StatusCode::BAD_REQUEST, "invalid operation id");
                }
                path.push_str("?operation_id=");
                path.push_str(&id);
            }
            (Method::GET, path, None)
        }
        AdminAction::Slots {
            max_slots,
            max_job_memory_bytes,
            min_free_memory_bytes,
            revision,
            operation_id,
        } => {
            let mut edit = json!({ "max_slots": max_slots, "revision": revision, "operation_id": operation_id });
            for (key, value) in [
                ("max_job_memory_bytes", max_job_memory_bytes),
                ("min_free_memory_bytes", min_free_memory_bytes),
            ] {
                if let Some(value) = value {
                    edit[key] = json!(value);
                }
            }
            (Method::PUT, "/v1/admin/slots".to_owned(), Some(edit))
        }
        AdminAction::Cleanup => (Method::POST, "/v1/maintenance/cleanup".to_owned(), None),
    };
    let changed = method != Method::GET;
    let answer = relay_server(&monitor, server, method, &path, body).await;
    if changed {
        monitor.wake.notify_one();
    }
    answer
}

/// `POST /v1/images/pull`: the server starts the pull and answers at once.
pub(super) async fn prepare_image(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ImageForm>,
) -> Response {
    let image = form.image.trim().to_string();
    if image.is_empty() || image.len() > 512 || image.chars().any(char::is_whitespace) {
        return refused(StatusCode::BAD_REQUEST, "not an image name");
    }
    relay(
        &monitor,
        &form.name,
        reqwest::Method::POST,
        "/v1/images/pull",
        Some(json!({"image": image})),
    )
    .await
}

/// `GET /v1/images/pull?image=`: how that preparation goes.
pub(super) async fn image_state(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ImageForm>,
) -> Response {
    let image = form.image.trim();
    if image.is_empty() || image.len() > 512 || image.chars().any(char::is_whitespace) {
        return refused(StatusCode::BAD_REQUEST, "not an image name");
    }
    let mut url = reqwest::Url::parse("http://x/v1/images/pull").expect("a fixed URL");
    url.query_pairs_mut().append_pair("image", image);
    let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JobForm {
    pub(super) name: String,
    pub(super) id: String,
}

/// `GET /v1/jobs/{id}?logs=true`: the job and the last lines it printed,
/// for a quick look. Read only, so no confirmation.
pub(super) async fn job_log(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<JobForm>,
) -> Response {
    let id_ok = (1..=80).contains(&form.id.len())
        && form
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !id_ok {
        return refused(StatusCode::BAD_REQUEST, "not a job id");
    }
    let path = format!("/v1/jobs/{}?logs=true", form.id);
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScriptFetchForm {
    pub(super) name: String,
    pub(super) url: String,
    pub(super) image: Option<String>,
}

/// `POST /v1/scripts/fetch`: a script put in the server's folder from the
/// address the person typed (any one since 0.4.1), asked once.
pub(super) async fn script_fetch(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ScriptFetchForm>,
) -> Response {
    let mut ask = json!({"url": form.url});
    if let Some(image) = form.image {
        ask["image"] = image.into();
    }
    let path = "/v1/scripts/fetch";
    relay(&monitor, &form.name, reqwest::Method::POST, path, Some(ask)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScriptUndoForm {
    pub(super) name: String,
    pub(super) image: String,
}

/// `POST /v1/scripts/undo`: the version before the last download.
pub(super) async fn script_undo(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<ScriptUndoForm>,
) -> Response {
    let ask = json!({"image": form.image});
    let path = "/v1/scripts/undo";
    relay(&monitor, &form.name, reqwest::Method::POST, path, Some(ask)).await
}

/// `GET /v1/scripts` (0.3.16): the scripts a Windows server's own folder has,
/// when the person opens them. Running one is a push like any other.
pub(super) async fn scripts(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    relay(
        &monitor,
        &form.name,
        reqwest::Method::GET,
        "/v1/scripts",
        None,
    )
    .await
}

/// `GET /v1/outputs` (0.4.1): the newest files of a Windows server's
/// folder of results, when the person opens the list.
pub(super) async fn outputs(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    let path = "/v1/outputs";
    relay(&monitor, &form.name, reqwest::Method::GET, path, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OutputForm {
    pub(super) name: String,
    pub(super) file: String,
}

/// The longest an app's code may take: other apps' changes wait for it.
pub(super) const CODE_TIMEOUT: Duration = Duration::from_secs(300);

/// The longest one file may take through a relay.
pub(super) const OUTPUT_TIMEOUT: Duration = Duration::from_secs(3600);

/// `GET /v1/outputs/file`: one file of a server, as the page asks for it.
pub(super) async fn output_file(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<OutputForm>,
) -> Response {
    monitor.output(&form.name, &form.file).await
}

impl Monitor {
    pub(super) fn extra(&self) -> Option<Arc<dyn Extra>> {
        self.extra.get()?.upgrade()
    }

    /// One file of a server's folder of results, passed on as it arrives,
    /// for the page and for an agent's link (0.4.6). It is kept nowhere
    /// here; a refusal is the JSON every other call answers.
    pub(crate) async fn output(&self, name: &str, file: &str) -> Response {
        let mut url = reqwest::Url::parse("http://x/v1/outputs/file").expect("a fixed URL");
        url.query_pairs_mut().append_pair("name", file);
        let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
        // Never more than the server may give, whatever it says.
        self.take(name, &path, Some(crate::outputs::MAX_BYTES))
            .await
    }

    /// The same for any path that answers with one file: at most `most`
    /// bytes, or what the server says the file has.
    pub(crate) async fn take(&self, name: &str, path: &str, most: Option<u64>) -> Response {
        let Some(server) = self.server(name) else {
            return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
        };
        if let Some(answer) = self.stopped(&server.name) {
            return answer;
        }
        let seen = Arc::new(Mutex::new(None));
        let asked = match client(&server.url, &server.fingerprint, seen.clone()) {
            Ok(client) => {
                client
                    .get(format!("{}{path}", server.url))
                    .bearer_auth(&server.token)
                    .timeout(OUTPUT_TIMEOUT)
                    .send()
                    .await
            }
            Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
        };
        let response = match asked {
            Ok(response) if response.status() == StatusCode::OK => response,
            // Refused, or not reached: said as any other call says it.
            _ => {
                return relay_server(self, server, reqwest::Method::GET, path, None).await;
            }
        };
        let length = response.content_length();
        // A micro app's copy says how much did not go in it.
        let missed = response.headers().get(crate::zipped::MISSED).cloned();
        let left = most.or(length);
        let body =
            futures_util::stream::unfold((response, left), |(mut response, left)| async move {
                let left = left?;
                match response.chunk().await {
                    Ok(None) => None,
                    Ok(Some(chunk)) => Some(match left.checked_sub(chunk.len() as u64) {
                        Some(left) => (Ok(chunk), (response, Some(left))),
                        None => {
                            let over = std::io::Error::other("the file is over the limit");
                            (Err(over), (response, None))
                        }
                    }),
                    Err(e) => Some((Err(std::io::Error::other(e)), (response, None))),
                }
            });
        let mut answer = Response::new(axum::body::Body::from_stream(body));
        let headers = answer.headers_mut();
        for (name, value) in [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
        ] {
            headers.insert(name, axum::http::HeaderValue::from_static(value));
        }
        if let Some(length) = length {
            headers.insert(header::CONTENT_LENGTH, length.into());
        }
        if let Some(missed) = missed {
            headers.insert(crate::zipped::MISSED, missed);
        }
        answer
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EndedForm {
    pub(super) name: String,
    pub(super) limit: u32,
}

/// `GET /v1/jobs?state=ended&limit=N`: more of the ended jobs than the
/// polling keeps, when the person asks for them, follows a burst or
/// downloads the CSV (up to 2000, 0.2.67).
pub(super) async fn ended_jobs(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<EndedForm>,
) -> Response {
    // A server before 0.2.67 answers 400 past 500: the page asks it 500.
    if !(1..=2000).contains(&form.limit) {
        return refused(StatusCode::BAD_REQUEST, "limit is 1 to 2000");
    }
    let path = format!("/v1/jobs?state=ended&limit={}", form.limit);
    relay(&monitor, &form.name, reqwest::Method::GET, &path, None).await
}

/// `POST /api/upgrade` (0.2.68): `POST /v1/upgrade` on the server, its
/// own update to the newest release, after a confirmation. The server
/// refuses while a job runs and says when it cannot update itself.
pub(super) async fn upgrade_server(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<NameForm>,
) -> Response {
    let Some(server) = monitor.server(&form.name) else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {:?}", form.name),
        );
    };
    let answer = relay_server(&monitor, server, reqwest::Method::POST, "/v1/upgrade", None).await;
    if answer.extensions().get::<Answered>() == Some(&Answered(202)) {
        let now = crate::status::now_unix();
        let mut observe = monitor.observe.lock().expect("observe");
        observe.update_asked(&form.name, now);
    }
    monitor.wake.notify_one();
    answer
}

/// `POST /v1/drain`: pause new jobs, or take them again. Running ones finish.
pub(super) async fn set_drain(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<DrainForm>,
) -> Response {
    let mut body = json!({"draining": form.draining});
    if let Some(secs) = form.for_secs {
        body["for_secs"] = json!(secs);
    }
    relay(
        &monitor,
        &form.name,
        reqwest::Method::POST,
        "/v1/drain",
        Some(body),
    )
    .await
}

// ---------------------------------------------------------------------------
// The command
