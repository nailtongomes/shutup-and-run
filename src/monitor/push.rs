//! A burst: the same request pushed N times, each once.

use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PushForm {
    #[serde(default)]
    required_env: RequiredEnv,
    name: String,
    /// A request as `POST /v1/jobs` takes it. Every `{i}` in it becomes the
    /// job's number, 1 to `count`.
    request: Value,
    #[serde(default = "one")]
    count: u32,
    /// A script that is not started while one of it runs there (0.4.1).
    #[serde(default)]
    alone: bool,
}

impl Monitor {
    /// The same push for an AI agent of the web panel (0.4.3): a request a
    /// person wrote on this monitor, pushed or saved, never the agent's own.
    /// `origin` is the panel's, for a `{watch}` in it.
    pub(crate) async fn push_again(
        self: &Arc<Self>,
        name: &str,
        request: Value,
        required_env: RequiredEnv,
        count: u32,
        alone: bool,
        origin: &str,
    ) -> Response {
        let mut headers = HeaderMap::new();
        if let Ok(origin) = origin.parse() {
            headers.insert(header::ORIGIN, origin);
        }
        let form = PushForm {
            required_env,
            name: name.to_string(),
            request,
            count,
            alone,
        };
        push(State(self.clone()), headers, Json(form)).await
    }
}

/// This monitor asks for one script of one server at a time: two clicks, or
/// two tabs, do not both find it at rest.
struct Asking<'a>(&'a Monitor, (String, String));

impl<'a> Asking<'a> {
    fn begin(monitor: &'a Monitor, server: &str, image: &str) -> Option<Self> {
        let ask = (server.to_string(), image.to_string());
        let fresh = monitor.asking.lock().expect("asking").insert(ask.clone());
        fresh.then(|| Self(monitor, ask))
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.asking.lock().expect("asking").remove(&self.1);
    }
}

/// The job of `image` that has not ended on the server, if any. `Err`: the
/// server did not say, so nothing is sent.
async fn running_one(
    monitor: &Monitor,
    server: &str,
    image: &str,
) -> Result<Option<String>, String> {
    let (status, body) = monitor.get_json(server, "/v1/jobs?state=running").await?;
    let jobs = body["jobs"]
        .as_array()
        .filter(|_| status == 200)
        .ok_or_else(|| format!("the server did not list its jobs ({status})"))?;
    Ok(jobs
        .iter()
        .find(|job| {
            job["image"]
                .as_str()
                .is_some_and(|other| other.to_lowercase() == image)
        })
        .map(|job| job["id"].as_str().unwrap_or_default().to_string()))
}

pub(super) fn one() -> u32 {
    1
}

/// Every `{i}` in every string of the request becomes `i`, and every
/// `{run}` the burst's own value: a `job_key` with it is a new job on every
/// push, where one without it answers `200` with the job that already ran.
pub(crate) fn numbered(request: &Value, i: u32, run: &str) -> Value {
    match request {
        Value::String(text) => {
            Value::String(text.replace("{i}", &i.to_string()).replace("{run}", run))
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| numbered(v, i, run)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), numbered(v, i, run)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Every `from` in every string of the request becomes `to`.
pub(super) fn replaced(request: &Value, from: &str, to: &str) -> Value {
    match request {
        Value::String(text) => Value::String(text.replace(from, to)),
        Value::Array(items) => Value::Array(items.iter().map(|v| replaced(v, from, to)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), replaced(v, from, to)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Whether some string of the request has `text`.
pub(super) fn mentions(request: &Value, text: &str) -> bool {
    match request {
        Value::String(s) => s.contains(text),
        Value::Array(items) => items.iter().any(|v| mentions(v, text)),
        Value::Object(map) => map.values().any(|v| mentions(v, text)),
        _ => false,
    }
}

/// `{watch}` (0.2.66): only on the web panel with a name for screens, in
/// a request with a `job_key` (the link finds its job by it) and no
/// `repeat` (a repeat's runs list no key of their own).
pub(super) fn watch_checked(request: &Value, on_panel: bool) -> Result<bool, String> {
    if !mentions(request, WATCH) {
        return Ok(false);
    }
    if !on_panel {
        return Err("{watch} is a link of the web panel with a name for screens (--screen-url): this monitor makes none".to_string());
    }
    if !request.get("job_key").is_some_and(Value::is_string) {
        return Err(
            "{watch} needs a job_key, such as run-{run}-{i}: the link finds its job by it"
                .to_string(),
        );
    }
    // 0.3.0: in env only. A command line shows in `ps` and `docker
    // inspect` on the server, and whoever has the link watches the screen.
    if let Some((field, _)) = request
        .as_object()
        .into_iter()
        .flatten()
        .find(|(field, value)| *field != "env" && mentions(value, WATCH))
    {
        return Err(format!(
            "{{watch}} goes in env only, not in the {field}: a command line shows in ps and docker inspect"
        ));
    }
    if request.get("repeat").is_some() {
        return Err(
            "{watch} does not go with repeat: a repeat's runs have no job_key of their own"
                .to_string(),
        );
    }
    Ok(true)
}

/// `{run}` of a burst sent at `unix`: its UTC time, `20261130-142205`, in
/// the characters a `job_key` takes.
pub(super) fn run_id(unix: i64) -> String {
    crate::status::unix_to_iso(unix)
        .trim_end_matches('Z')
        .replace(['-', ':'], "")
        .replace('T', "-")
}

/// Every `{{kv.NAME}}` in every string of the request becomes the stored
/// value; a name not in the store refuses the whole request, before
/// anything is sent. A value is put in as it is: it is not read for `{i}`
/// or for another name.
pub(super) fn with_kv(request: &Value, kv: &BTreeMap<String, String>) -> Result<Value, String> {
    Ok(match request {
        Value::String(text) => {
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some(start) = rest.find("{{") {
                let after = &rest[start + 2..];
                let Some(end) = after.find("}}") else { break };
                out.push_str(&rest[..start]);
                match after[..end].trim().strip_prefix("kv.") {
                    Some(name) => {
                        let name = name.trim();
                        let value = kv.get(name).ok_or_else(|| {
                            format!("kv.{name} is not in this monitor's store: add it under Values")
                        })?;
                        out.push_str(value);
                    }
                    // Not ours, `{{ $json.x }}` for one: left as it is.
                    None => out.push_str(&rest[start..start + 2 + end + 2]),
                }
                rest = &after[end + 2..];
            }
            out.push_str(rest);
            Value::String(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| with_kv(v, kv))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), with_kv(v, kv)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

/// What can be told before anything is sent.
pub(super) fn burst_checked(request: &Value, count: u32) -> Result<(), String> {
    if !(1..=MAX_BURST).contains(&count) {
        return Err(format!("count is 1 to {MAX_BURST}"));
    }
    let Some(map) = request.as_object() else {
        return Err("the request is a JSON object, as POST /v1/jobs takes it".to_string());
    };
    if map
        .get("metadata")
        .is_some_and(|m| m.to_string().contains("{{"))
    {
        return Err("metadata must not reference stored values".into());
    }
    if !map.get("image").is_some_and(Value::is_string) {
        return Err("the request needs \"image\"".to_string());
    }
    if count > 1 {
        if let Some(key) = map.get("job_key").and_then(Value::as_str) {
            if !key.contains("{i}") {
                return Err(format!(
                    "{count} jobs with one job_key are one job: put {{i}} in it, such as {key}-{{i}}"
                ));
            }
        }
    }
    Ok(())
}

/// One push's answer, without its body: an id, or why not.
#[derive(Clone, Debug, Serialize)]
pub(super) struct Pushed {
    i: u32,
    /// 0: no answer.
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_key: Option<String>,
    /// The repeat this push made, or the one its `job_key` names.
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// On a `200`, the job that already had this `job_key`: `running` or
    /// `exited`, and how and when it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    job_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<i64>,
    #[serde(skip)]
    code: Option<&'static str>,
    /// The watch link made for it (`{watch}`), never sent to the page.
    #[serde(skip)]
    watch: Option<String>,
}

impl Pushed {
    /// An answer every other copy would get too: the burst stops there.
    fn ends_burst(&self) -> bool {
        matches!(self.status, 0 | 400 | 401 | 403 | 404 | 409 | 413 | 422)
    }

    fn label(&self) -> String {
        match (&self.reason, self.status) {
            (_, 0) => "no answer".to_string(),
            (Some(reason), status) => format!("{status} {reason}"),
            (None, status) => status.to_string(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn push_one(
    client: &reqwest::Client,
    server: &Server,
    request: &Value,
    kv: &BTreeMap<String, String>,
    i: u32,
    run: &str,
    seen: &Mutex<Option<String>>,
    watch: Option<(&dyn WatchLinks, &str)>,
) -> Pushed {
    // Numbered first, then the watch link, then the values: a value is
    // never read for `{i}` or `{watch}`. Checked whole before the first
    // copy, so a name is never missing here.
    let mut body = numbered(request, i, run);
    let job_key = body
        .get("job_key")
        .and_then(Value::as_str)
        .map(String::from);
    let mut made = None;
    if let (Some((watch, origin)), Some(key)) = (watch, &job_key) {
        match watch.make(origin, &server.name, key) {
            Ok((id, url)) => {
                body = replaced(&body, WATCH, &url);
                made = Some(id);
            }
            Err(e) => {
                return Pushed {
                    i,
                    status: 0,
                    id: None,
                    job_key,
                    repeat_id: None,
                    reason: None,
                    retry_after: None,
                    error: Some(e),
                    job_status: None,
                    job_reason: None,
                    exit_code: None,
                    ended_at: None,
                    code: None,
                    watch: None,
                }
            }
        }
    }
    let body = with_kv(&body, kv).unwrap_or(body);
    let mut out = Pushed {
        i,
        status: 0,
        id: None,
        job_key,
        repeat_id: None,
        reason: None,
        retry_after: None,
        error: None,
        job_status: None,
        job_reason: None,
        exit_code: None,
        ended_at: None,
        code: None,
        watch: made,
    };
    match send(
        client,
        server,
        reqwest::Method::POST,
        "/v1/jobs",
        Some(&body),
        seen,
    )
    .await
    {
        Ok((status, retry_after, bytes)) => {
            let answer = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
            let text = |key: &str| answer.get(key).and_then(Value::as_str).map(String::from);
            out.status = status;
            out.retry_after = retry_after;
            out.id = text("id").filter(|_| (200..300).contains(&status));
            out.repeat_id = text("repeat_id");
            // A `200` for a repeat's job_key is the repeat itself: its id,
            // and its run, if one runs.
            // A `201` (0.3.1) is a schedule made: no run yet.
            if (status == 200 || status == 201) && answer.get("runs").is_some() {
                out.repeat_id = out.id.take();
                out.id = text("job").filter(|_| answer["state"] == "running");
            }
            // On a 200 `reason` is how that job ended, not a refusal.
            out.reason = text("reason").filter(|_| !(200..300).contains(&status));
            if status == 200 {
                out.job_status = text("status");
                out.job_reason = text("reason");
                out.exit_code = answer.get("exit_code").and_then(Value::as_i64);
                out.ended_at = answer.get("ended_at").and_then(Value::as_i64);
            }
            if !(200..300).contains(&status) {
                out.error = Some(error_text(&bytes)).filter(|e| !e.is_empty());
            }
            // A ban answers 403 with no body; the allowlist, with its error.
            out.code = match status {
                401 => Some(TOKEN_REJECTED),
                403 if bytes.is_empty() => Some(BANNED),
                _ => None,
            };
        }
        Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
            out.error = Some(detail);
            out.code = Some(code);
        }
    }
    out
}

/// The person's push from the page: the first alone, then the rest eight at
/// a time. Each is sent once: a refused one is reported with its reason and
/// `Retry-After`, not kept or sent again. Sending the same burst again is
/// safe when `job_key` has `{i}`: what the server took answers `200`.
pub(super) async fn push(
    State(monitor): State<Arc<Monitor>>,
    headers: HeaderMap,
    Json(form): Json<PushForm>,
) -> Response {
    if let Err(e) = burst_checked(&form.request, form.count) {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    // The values go into the request here and nowhere else: not the log,
    // not the answer, not a template.
    let kv = monitor.book.lock().expect("book").kv.clone();
    if let Err(e) = with_kv(&numbered(&form.request, 1, "preview"), &kv)
        .and_then(|request| require_env(&request, &form.required_env))
    {
        return refused(StatusCode::BAD_REQUEST, e);
    }
    let links = monitor.watch_links.get().map(|w| &**w);
    // The panel's own origin, which its gate checked on this POST.
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| o.starts_with("https://") || o.starts_with("http://"))
        .unwrap_or("");
    let watch = match watch_checked(&form.request, links.is_some() && !origin.is_empty()) {
        Ok(true) => links.map(|w| (w, origin)),
        Ok(false) => None,
        Err(e) => return refused(StatusCode::BAD_REQUEST, e),
    };
    let Some(server) = monitor.server(&form.name) else {
        return refused(
            StatusCode::NOT_FOUND,
            format!("no server named {:?}", form.name),
        );
    };
    if let Some(answer) = monitor.stopped(&server.name) {
        return answer;
    }
    // Held until the push is answered: the next ask sees its job there.
    let mut _asking = None;
    if form.alone {
        let image = form.request["image"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase();
        _asking = Asking::begin(&monitor, &server.name, &image);
        let running = match &_asking {
            Some(_) => running_one(&monitor, &server.name, &image).await,
            None => Ok(Some(String::new())),
        };
        match running {
            Ok(None) => {}
            Ok(Some(id)) => {
                return Json(json!({
                    "ok": true,
                    "server": server.name,
                    "asked": form.count,
                    "sent": 0,
                    "accepted": 0,
                    "jobs": [],
                    "first_problem": {
                        "status": 409,
                        "reason": "script_running",
                        "error": "it is running there already",
                        "running": id,
                    },
                }))
                .into_response()
            }
            Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
        }
    }
    let seen = Arc::new(Mutex::new(None));
    let client = match client(&server.url, &server.fingerprint, seen.clone()) {
        Ok(client) => client,
        Err(e) => return refused(StatusCode::BAD_GATEWAY, e),
    };
    let run = run_id(crate::status::now_unix());
    let first = push_one(&client, &server, &form.request, &kv, 1, &run, &seen, watch).await;
    let mut all = vec![first.clone()];
    let stopped_early = first.ends_burst() && form.count > 1;
    if !first.ends_burst() {
        use futures_util::StreamExt;
        let rest: Vec<Pushed> = futures_util::stream::iter(2..=form.count)
            .map(|i| push_one(&client, &server, &form.request, &kv, i, &run, &seen, watch))
            .buffer_unordered(BURST_PARALLEL)
            .collect()
            .await;
        all.extend(rest);
    }
    all.sort_by_key(|p| p.i);
    if let Some((watch, _)) = watch {
        // A link opens only for a job this push started: not for one its
        // job_key had started before (`200`), nor for a refused one.
        let unused: Vec<String> = all
            .iter()
            .filter(|p| p.status != 202)
            .filter_map(|p| p.watch.clone())
            .collect();
        watch.settle(&unused);
    }
    let ids: Vec<String> = all
        .iter()
        .flat_map(|p| [p.id.clone(), p.repeat_id.clone()])
        .flatten()
        .collect();
    if !ids.is_empty() {
        monitor.note_sent(Sent {
            required_env: form.required_env.clone(),
            server: server.name.clone(),
            at: crate::status::now_unix(),
            request: form.request.clone(),
            count: form.count,
            ids,
        });
    }
    if let Some(code) = all
        .iter()
        .find_map(|p| p.code.filter(|c| *c == TOKEN_REJECTED || *c == BANNED))
    {
        monitor.mark(&server.name, code, "POST /v1/jobs".to_string());
    }
    monitor.wake.notify_one();

    let mut by_answer: BTreeMap<String, u32> = BTreeMap::new();
    for p in &all {
        *by_answer.entry(p.label()).or_default() += 1;
    }
    let count = |status: u16| all.iter().filter(|p| p.status == status).count();
    let summary = by_answer
        .iter()
        .map(|(label, n)| format!("{label} x{n}"))
        .collect::<Vec<_>>()
        .join(", ");
    if let Some(log) = &monitor.log {
        log.raw(&format!(
            "monitor: {}: pushed {} of {}: {summary}",
            server.name,
            all.len(),
            form.count
        ));
    }
    let first_problem = all
        .iter()
        .find(|p| !(200..300).contains(&p.status))
        .map(|p| {
            json!({
                "status": p.status,
                "reason": p.reason,
                "error": p.error,
                "code": p.code,
                "hint": p.code.map(crate::hints::hint),
            })
        });
    Json(json!({
        "ok": true,
        "server": server.name,
        "asked": form.count,
        "sent": all.len(),
        "accepted": count(202),
        "already_there": count(200),
        // 0.3.1: schedules made (`repeat.cron`), none started yet.
        "scheduled": count(201),
        // Of those, the ones whose job had already ended: that job_key ran.
        "already_ended": all.iter().filter(|p| p.job_status.as_deref() == Some("exited")).count(),
        "run": run,
        "by_answer": by_answer,
        "retry_after": all.iter().filter_map(|p| p.retry_after).max(),
        "stopped_early": stopped_early,
        "first_problem": first_problem,
        "jobs": all,
    }))
    .into_response()
}
