//! Talking to a server: one request, its certificate, and what its answers
//! say.

use super::*;

/// How long a reading's connection waits for the next one. Less than the 10
/// seconds after which a server closes one that says nothing
/// (`HEADER_READ_TIMEOUT` in `src/main.rs`): a request sent on a connection
/// that is being closed fails.
pub(super) const KEPT_IDLE: Duration = Duration::from_secs(6);

/// What reads one server again and again (0.4.13): the same client, so that
/// a page's calls share a connection and a later reading resumes the TLS
/// session, which costs the server a third of a new one, through a relay
/// (one request per connection) too. Never for what starts or changes
/// something: that goes on a connection of its own, as ever.
pub(super) struct Reader {
    pub(super) url: String,
    pub(super) fingerprint: String,
    pub(super) client: reqwest::Client,
    pub(super) seen: Arc<Mutex<Option<String>>>,
}

/// A client, and where it notes the certificate a server showed.
pub(super) type Asking = (reqwest::Client, Arc<Mutex<Option<String>>>);

/// Straight to the server: no proxy from the environment, no redirect.
pub(super) fn client(
    url: &str,
    fingerprint: &str,
    seen: Arc<Mutex<Option<String>>>,
) -> Result<reqwest::Client, String> {
    client_builder(url, fingerprint, seen)?
        .build()
        .map_err(|e| e.to_string())
}

pub(super) fn client_builder(
    url: &str,
    fingerprint: &str,
    seen: Arc<Mutex<Option<String>>>,
) -> Result<reqwest::ClientBuilder, String> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!(
            "shutup-and-run-monitor/",
            env!("CARGO_PKG_VERSION")
        ));
    if url.starts_with("https://") && fingerprint.is_empty() && route_of(url).is_some() {
        // Through a relay with a certificate of a public authority.
        let config = crate::tls::client_config(None)?;
        builder = builder.use_preconfigured_tls((*config).clone());
    } else if url.starts_with("https://") {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(crate::tls::Pinned::new(fingerprint, seen)))
            .with_no_client_auth();
        builder = builder.use_preconfigured_tls(config);
    }
    Ok(builder)
}

/// Where GitHub sends `upgrade::LATEST_URL`. Not through `client`, whose
/// certificates are the servers': public authorities, and the proxy of the
/// environment, when there is one.
pub(super) async fn newest_release() -> Option<String> {
    let config = crate::tls::client_config(None).ok()?;
    let answer = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .user_agent("shutup-and-run")
        .use_preconfigured_tls((*config).clone())
        .build()
        .ok()?
        .head(crate::upgrade::LATEST_URL)
        .send()
        .await
        .ok()?;
    let location = answer.headers().get(header::LOCATION)?;
    location.to_str().ok().map(str::to_string)
}

/// Why a read failed, and whether to keep reading.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Fail {
    Stop(&'static str, String),
    Keep(&'static str, String),
}

pub(super) struct Answer {
    pub(super) health: Value,
    pub(super) jobs: Value,
    pub(super) metrics: Metrics,
    /// `GET /v1/jobs?state=ended`, 0.2.38: None when not asked this time
    /// (`/metrics` counts no other ended job, 0.2.62); Some(None) from a
    /// server before 0.2.38.
    pub(super) ended: Option<Option<Value>>,
    pub(super) ended_mark: String,
    /// `GET /v1/repeats`, 0.2.60: read only when `/health` says the server
    /// has some.
    pub(super) repeats: Option<Value>,
    /// `GET /v1/diagnostics`, 0.2.61: None when not asked this time;
    /// Some(None) when asked and a server before 0.2.61 had none.
    pub(super) diagnostics: Option<Option<Value>>,
}

/// One request with the token, its answer read up to `MAX_ANSWER`: the
/// status, `Retry-After` and the body.
pub(super) async fn send(
    client: &reqwest::Client,
    server: &Server,
    method: reqwest::Method,
    path: &str,
    json: Option<&Value>,
    seen: &Mutex<Option<String>>,
) -> Result<(u16, Option<u64>, Vec<u8>), Fail> {
    let mut request = client
        .request(method, format!("{}{path}", server.url))
        .bearer_auth(&server.token)
        .header("x-request-id", crate::request_id::current());
    if let Some(json) = json {
        request = request.json(json);
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| send_failed(&e, server, seen))?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if status >= 400 {
        crate::request_id::upstream(
            status,
            retry_after,
            response
                .headers()
                .get("cf-ray")
                .and_then(|v| v.to_str().ok()),
        );
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| send_failed(&e, server, seen))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_ANSWER {
            return Err(Fail::Keep(
                SERVER_ERROR,
                format!("{path}: an answer over {MAX_ANSWER} bytes"),
            ));
        }
    }
    Ok((status, retry_after, body))
}

pub(super) async fn call(
    client: &reqwest::Client,
    server: &Server,
    method: reqwest::Method,
    path: &str,
    seen: &Mutex<Option<String>>,
) -> Result<Vec<u8>, Fail> {
    let (status, _, body) = send(client, server, method, path, None, seen).await?;
    match status {
        200..=299 => Ok(body),
        401 => Err(Fail::Stop(TOKEN_REJECTED, format!("{path}: 401"))),
        403 => Err(Fail::Stop(BANNED, format!("{path}: 403"))),
        _ => Err(Fail::Keep(
            SERVER_ERROR,
            format!("{path}: {status} {}", error_text(&body)),
        )),
    }
}

pub(super) fn send_failed(
    e: &reqwest::Error,
    server: &Server,
    seen: &Mutex<Option<String>>,
) -> Fail {
    if let Some(got) = seen.lock().expect("seen").clone() {
        if got != server.fingerprint {
            return Fail::Keep(
                CERT_CHANGED,
                format!(
                    "the server presents {got}; this monitor has {}",
                    server.fingerprint
                ),
            );
        }
    }
    Fail::Keep(UNREACHABLE, chain(e))
}

/// The error and its causes on one line: "connection refused" is in there.
pub(super) fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        let line = cause.to_string();
        if !text.contains(&line) {
            text.push_str(": ");
            text.push_str(&line);
        }
        source = cause.source();
    }
    text.chars().take(300).collect()
}

/// A refusal's `error`, else the start of the body.
pub(super) fn error_text(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(String::from))
        .filter(|text| !text.contains('<'))
        .unwrap_or_else(|| {
            "upstream returned an invalid response; check the task state before retrying".into()
        })
        .chars()
        .take(200)
        .collect()
}

// Older workers may lack optional routes. Authentication failures still stop
// this machine immediately, including when its token expires during a cycle.
pub(super) async fn optional_json(
    client: &reqwest::Client,
    server: &Server,
    path: &str,
    seen: &Mutex<Option<String>>,
) -> Result<Option<Value>, Fail> {
    match call(client, server, reqwest::Method::GET, path, seen).await {
        Ok(body) => Ok(serde_json::from_slice(&body).ok()),
        Err(fail @ Fail::Stop(..)) => Err(fail),
        Err(Fail::Keep(..)) => Ok(None),
    }
}

/// The last ended jobs are asked again only when `/metrics` counts another
/// one, or after this many seconds (0.2.62): one request less per server
/// every 15 seconds, and a query less on the server.
pub(super) const ENDED_AGAIN_SECS: i64 = 120;

/// What the last reading of one server already holds: the mark of its
/// ended jobs and when they were read.
#[derive(Clone, Default)]
pub(super) struct Before {
    pub(super) ended_mark: Option<String>,
    pub(super) ended_at: Option<i64>,
}

pub(super) async fn read(
    (client, seen): Asking,
    server: &Server,
    diagnose: bool,
    before: Before,
    now: i64,
) -> Result<Answer, Fail> {
    let json = |bytes: Vec<u8>, path: &str| {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| Fail::Keep(SERVER_ERROR, format!("{path}: not JSON: {e}")))
    };
    let get = reqwest::Method::GET;
    let health = json(
        call(&client, server, get.clone(), "/health", &seen).await?,
        "/health",
    )?;
    let jobs_path = "/v1/jobs?state=running";
    let jobs = json(
        call(&client, server, get.clone(), jobs_path, &seen).await?,
        jobs_path,
    )?;
    let metrics = parse_metrics(&String::from_utf8_lossy(
        &call(&client, server, get.clone(), "/metrics", &seen).await?,
    ));
    let mark = ended_mark(&metrics);
    let same = before.ended_mark.as_deref() == Some(mark.as_str())
        && before
            .ended_at
            .is_some_and(|at| now - at < ENDED_AGAIN_SECS);
    // A server before 0.2.38 answers 400 here: the rest still stands.
    let ended = if same {
        None
    } else {
        Some(optional_json(&client, server, ENDED_PATH, &seen).await?)
    };
    let diagnose = diagnose && has_diagnostics(&health);
    let repeats = if health["repeats"].as_u64().unwrap_or(0) > 0 {
        optional_json(&client, server, "/v1/repeats", &seen).await?
    } else {
        None
    };
    let diagnostics = if diagnose {
        Some(
            optional_json(&client, server, "/v1/diagnostics", &seen)
                .await?
                .filter(Value::is_object),
        )
    } else {
        None
    };
    Ok(Answer {
        health,
        jobs,
        metrics,
        ended,
        ended_mark: mark,
        repeats,
        diagnostics,
    })
}

/// The last jobs that ended, for the page's table (its first 20) and the
/// failures of the last hour (0.3.8: 100, so that a busy server's hour is
/// covered; the page says when it is not, `hourPartial` in page/state.js).
pub(super) const ENDED_PATH: &str = "/v1/jobs?state=ended&limit=100";

/// The few lines of `/metrics` the page shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Metrics {
    /// Refusals since the server's process started, by reason.
    pub refusals: BTreeMap<String, f64>,
    /// Jobs in the server's history that have ended, by reason.
    pub ended: BTreeMap<String, f64>,
    /// When each image was last prepared, since the process started.
    pub images: BTreeMap<String, f64>,
    pub prepare_failures: f64,
    pub pulls: f64,
    pub pull_secs: f64,
    pub starts: f64,
    pub start_secs: f64,
}

pub fn parse_metrics(text: &str) -> Metrics {
    let mut m = Metrics::default();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((left, value)) = line.rsplit_once(' ') else {
            continue;
        };
        let Ok(value) = value.parse::<f64>() else {
            continue;
        };
        let (name, labels) = left.split_once('{').map_or((left, ""), |(name, rest)| {
            (name, rest.trim_end_matches('}'))
        });
        let label = |key: &str| -> Option<String> {
            let start = labels.find(&format!("{key}=\""))? + key.len() + 2;
            let end = labels[start..].find('"')? + start;
            Some(labels[start..end].to_string())
        };
        match name {
            "shutup_and_run_refusals_total" => {
                if let Some(reason) = label("reason") {
                    m.refusals.insert(reason, value);
                }
            }
            "shutup_and_run_jobs_ended" => {
                if let Some(reason) = label("reason") {
                    m.ended.insert(reason, value);
                }
            }
            "shutup_and_run_image_prepared_timestamp_seconds" => {
                if let Some(image) = label("image") {
                    m.images.insert(image, value);
                }
            }
            "shutup_and_run_image_prepare_failures_total" => m.prepare_failures = value,
            "shutup_and_run_pull_seconds_count" => m.pulls = value,
            "shutup_and_run_pull_seconds_sum" => m.pull_secs = value,
            "shutup_and_run_start_seconds_count" => m.starts = value,
            "shutup_and_run_start_seconds_sum" => m.start_secs = value,
            _ => {}
        }
    }
    m
}

// ---------------------------------------------------------------------------
// What the monitor has seen
