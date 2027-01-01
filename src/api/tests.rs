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

mod edits;
mod files;
mod local_page;
mod permits;
mod repeats;
mod server_day;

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
    let dir = std::env::temp_dir().join(format!("shutup-and-run-api-{n}-{}", std::process::id()));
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

    let (status, body) = json_of(h.app.clone().oneshot(post(ALPINE, None)).await.unwrap()).await;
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

fn local(method: &str, uri: &str, ip: [u8; 4], host: &str, origin: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host);
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    stamp(builder.body(Body::empty()).unwrap(), ip)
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

    let (status, all) = json_of(call(get_from("/v1/jobs?state=ended", T, ip)).await.unwrap()).await;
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
    let lower = Launcher::with_clock(restricted, base.mock.clone(), base.clock.clone()).unwrap();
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

async fn send(app: &Router, method: &str, uri: &str, body: Option<&str>) -> (StatusCode, Value) {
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

/// #116: with Docker down, a push to a server is `502` `unavailable`,
/// not `409` `IMAGE_NOT_PRESENT`, and a repeat's note says so.
#[tokio::test]
async fn a_docker_that_does_not_answer_is_not_an_absent_image() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let body = json!({"image": WORKER, "job_key": "r", "repeat": {"after_secs": 30}}).to_string();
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
