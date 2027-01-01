use super::*;
use crate::config::Settings;
use crate::mock::MockRuntime;
use crate::runtime::Runtime;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

fn launcher_for(
    slots: usize,
    extra: &str,
    env_pairs: &[(&str, &str)],
) -> (Arc<Launcher>, Arc<MockRuntime>) {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shutup-and-run-poll-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let toml_text = format!(
        r#"
            token = "test-token-value-ok"
            max_slots = {slots}
            allowlist = ["alpine"]
            default_timeout_secs = 30
            max_timeout_secs = 60
            history_path = '{}'
            resource_profile = "none"
            {extra}
            "#,
        dir.join("jobs.sqlite").display()
    );
    let env = env_pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect::<HashMap<_, _>>();
    let settings = Settings::from_toml_and_env(&toml_text, &env).unwrap();
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::new(settings, runtime).unwrap();
    (launcher, mock)
}

struct PollServer {
    url: String,
    base: String,
    hits: Arc<AtomicU64>,
    auth: Arc<Mutex<Option<String>>>,
    body: Arc<Mutex<Option<String>>>,
    /// Hits, auth header and body of GET /manifest.
    manifest_hits: Arc<AtomicU64>,
    manifest_auth: Arc<Mutex<Option<String>>>,
}

async fn poll_server(status: StatusCode, body: &'static str) -> PollServer {
    poll_server_with_manifest(status, body, StatusCode::OK, "").await
}

/// POST /poll answers `status` and `body`. GET /manifest answers the other pair.
async fn poll_server_with_manifest(
    status: StatusCode,
    body: &'static str,
    manifest_status: StatusCode,
    manifest: &'static str,
) -> PollServer {
    let hits = Arc::new(AtomicU64::new(0));
    let auth = Arc::new(Mutex::new(None));
    let seen = Arc::new(Mutex::new(None));
    let manifest_hits = Arc::new(AtomicU64::new(0));
    let manifest_auth = Arc::new(Mutex::new(None));
    let hits2 = hits.clone();
    let auth2 = auth.clone();
    let seen2 = seen.clone();
    let mhits2 = manifest_hits.clone();
    let mauth2 = manifest_auth.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    // `{BASE}` in the poll body becomes this server's own URL, so an answer
    // can point at its own /manifest.
    let body = body.replace("{BASE}", &base);
    let app = Router::new()
        .route(
            "/poll",
            post(move |headers: HeaderMap, body_bytes: Bytes| {
                let hits2 = hits2.clone();
                let auth2 = auth2.clone();
                let seen2 = seen2.clone();
                let body = body.clone();
                async move {
                    hits2.fetch_add(1, Ordering::Relaxed);
                    *auth2.lock().unwrap() = auth_of(&headers);
                    *seen2.lock().unwrap() =
                        Some(String::from_utf8_lossy(&body_bytes).into_owned());
                    (status, body)
                }
            }),
        )
        .route(
            "/manifest",
            axum::routing::get(move |headers: HeaderMap| {
                let mhits2 = mhits2.clone();
                let mauth2 = mauth2.clone();
                async move {
                    mhits2.fetch_add(1, Ordering::Relaxed);
                    *mauth2.lock().unwrap() = auth_of(&headers);
                    (manifest_status, manifest)
                }
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let url = format!("{base}/poll");
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    PollServer {
        url,
        base,
        hits,
        auth,
        body: seen,
        manifest_hits,
        manifest_auth,
    }
}

fn auth_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

#[tokio::test]
async fn unset_does_not_poll() {
    let (launcher, mock) = launcher_for(1, "", &[]);
    assert!(launcher.settings().poll_url.is_none());
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    assert_eq!(mock.start_count().await, 0);
}

#[tokio::test]
async fn empty_response_starts_nothing() {
    let server = poll_server(StatusCode::OK, "{}").await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    assert_eq!(mock.start_count().await, 0);
    assert!(server.hits.load(Ordering::Relaxed) >= 1);

    let quiet = poll_server(StatusCode::NO_CONTENT, "").await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", quiet.url), &[]);
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    assert_eq!(mock.start_count().await, 0);

    for body in [
        &b"null"[..],
        b"{\"task\":null}",
        b"   ",
        b"{\"manifest_url\":null}",
    ] {
        assert!(
            matches!(answer_from_body(body, true).unwrap(), Answer::Nothing),
            "{:?}",
            String::from_utf8_lossy(body)
        );
    }
}

#[tokio::test]
async fn task_started_uses_the_same_path_as_post() {
    let server = poll_server(
            StatusCode::OK,
            r#"{"image":"alpine","command":["sleep","30"],"job_key":"same-key","env":{"JOB_NAME":"example"}}"#,
        )
        .await;
    // Two slots: the running job must leave one free, or the next poll is skipped
    // and never reaches job_key idempotency.
    let (launcher, mock) = launcher_for(
        2,
        &format!("poll_url = \"{}\"", server.url),
        &[("SHUTUP_AND_RUN_POLL_TOKEN", "poll-token-value-ok")],
    );
    let http = client().unwrap();
    let outcome = poll_once(&launcher, &http).await.unwrap();
    assert_eq!(outcome, PollOutcome::Started);
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    assert_eq!(
        server.auth.lock().unwrap().as_deref(),
        Some("Bearer poll-token-value-ok")
    );
    let body: Value =
        serde_json::from_str(server.body.lock().unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(body["worker"], launcher.settings().worker_name);
    assert_eq!(body["os"], "linux");
    assert_eq!(body["free_slots"], 2);
    assert_eq!(body["max_slots"], 2);
    assert_eq!(body["arch"], std::env::consts::ARCH);
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert!(body["cpus"].as_u64().unwrap() >= 1);
    // Identity and capacity only: no config, no token, no history.
    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "arch",
            "cpus",
            "free_slots",
            "max_slots",
            "memory_bytes",
            "os",
            "version",
            "worker"
        ]
    );

    let again = poll_once(&launcher, &http).await.unwrap();
    assert_eq!(again, PollOutcome::Existing);
    assert_eq!(mock.start_count().await, 1);
    let body: Value =
        serde_json::from_str(server.body.lock().unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(body["free_slots"], 1);
}

#[tokio::test]
async fn a_machine_the_server_has_not_approved_starts_nothing_and_backs_off() {
    let server = poll_server(StatusCode::FORBIDDEN, r#"{"image":"alpine"}"#).await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    let refused = poll_once(&launcher, &client().unwrap()).await.unwrap_err();
    assert!(refused
        .to_string()
        .contains("has not approved this machine"));
    assert_eq!(mock.start_count().await, 0);
}

#[tokio::test]
async fn worker_name_and_os_from_config_travel_in_the_body() {
    let server = poll_server(StatusCode::NO_CONTENT, "").await;
    let (launcher, _) = launcher_for(
        1,
        &format!(
            "poll_url = \"{}\"\nworker_name = \"desk-07\"\nworker_os = \"windows\"",
            server.url
        ),
        &[],
    );
    poll_once(&launcher, &client().unwrap()).await.unwrap();
    let body: Value =
        serde_json::from_str(server.body.lock().unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(body["worker"], "desk-07");
    assert_eq!(body["os"], "windows");
    assert_eq!(body["free_slots"], 1);
}

#[tokio::test]
async fn manifest_url_is_fetched_and_the_token_stays_on_the_poll_origin() {
    // The poll answer points at this same server's /manifest: same origin,
    // so the manifest GET carries the poll token.
    let server = poll_server_with_manifest(
        StatusCode::OK,
        r#"{"manifest_url":"{BASE}/manifest"}"#,
        StatusCode::OK,
        r#"{"task":{"image":"alpine","command":["sleep","30"],"job_key":"m-1"}}"#,
    )
    .await;
    let (launcher, mock) = launcher_for(
        1,
        &format!("poll_url = \"{}\"", server.url),
        &[("SHUTUP_AND_RUN_POLL_TOKEN", "poll-token-value-ok")],
    );
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Started);
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    assert_eq!(server.manifest_hits.load(Ordering::Relaxed), 1);
    assert_eq!(
        server.manifest_auth.lock().unwrap().as_deref(),
        Some("Bearer poll-token-value-ok")
    );

    // A manifest on another origin (another port here) is fetched without the token.
    let storage = poll_server_with_manifest(
        StatusCode::OK,
        "",
        StatusCode::OK,
        r#"{"image":"alpine","command":["sleep","30"]}"#,
    )
    .await;
    let answer: &'static str =
        Box::leak(format!(r#"{{"manifest_url":"{}/manifest"}}"#, storage.base).into_boxed_str());
    let poller = poll_server(StatusCode::OK, answer).await;
    let (launcher, mock) = launcher_for(
        1,
        &format!("poll_url = \"{}\"", poller.url),
        &[("SHUTUP_AND_RUN_POLL_TOKEN", "poll-token-value-ok")],
    );
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Started);
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    assert_eq!(storage.manifest_hits.load(Ordering::Relaxed), 1);
    assert_eq!(storage.manifest_auth.lock().unwrap().as_deref(), None);
    assert_eq!(
        poller.auth.lock().unwrap().as_deref(),
        Some("Bearer poll-token-value-ok")
    );

    assert!(same_origin(
        "https://a.example/poll",
        "https://a.example:443/m/1.json"
    ));
    assert!(same_origin(
        "http://A.example:8080/poll",
        "http://a.example:8080/x"
    ));
    assert!(!same_origin("https://a.example/poll", "http://a.example/x"));
    assert!(!same_origin(
        "https://a.example/poll",
        "https://b.example/x"
    ));
    assert!(!same_origin(
        "https://a.example/poll",
        "https://a.example:8443/x"
    ));
}

#[tokio::test]
async fn manifest_rejections() {
    // The manifest is not a task, points at another manifest, or is not 200.
    for (status, manifest) in [
        (StatusCode::OK, r#"{"manifest_url":"http://127.0.0.1:9/x"}"#),
        (
            StatusCode::OK,
            r#"{"image":"alpine","volumes":["/:/host"]}"#,
        ),
        (StatusCode::NOT_FOUND, ""),
        (StatusCode::OK, "not json"),
    ] {
        let server = poll_server_with_manifest(
            StatusCode::OK,
            r#"{"manifest_url":"{BASE}/manifest"}"#,
            status,
            manifest,
        )
        .await;
        let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
        let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
        assert_eq!(outcome, PollOutcome::Rejected, "{manifest}");
        assert_eq!(mock.start_count().await, 0);
        assert_eq!(server.manifest_hits.load(Ordering::Relaxed), 1);
    }

    // An empty manifest is nothing to do, not an error, but it is still a rejection
    // of this poll round because the server said there was work.
    let server = poll_server_with_manifest(
        StatusCode::OK,
        r#"{"manifest_url":"{BASE}/manifest"}"#,
        StatusCode::OK,
        "{}",
    )
    .await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    assert_eq!(
        poll_once(&launcher, &client().unwrap()).await.unwrap(),
        PollOutcome::Rejected
    );
    assert_eq!(mock.start_count().await, 0);

    // Bad manifest URLs never leave the process.
    for body in [
        r#"{"manifest_url":"ftp://x/y"}"#,
        r#"{"manifest_url":"http://u:p@x/y"}"#,
        r#"{"manifest_url":"/relative"}"#,
        r#"{"manifest_url":42}"#,
        r#"{"manifest_url":"http://x/y","task":{"image":"alpine"}}"#,
    ] {
        assert!(answer_from_body(body.as_bytes(), true).is_err(), "{body}");
    }
    assert!(answer_from_body(br#"{"manifest_url":"http://x/y"}"#, false).is_err());
    assert!(matches!(
        answer_from_body(br#"{"manifest_url":"http://x/y"}"#, true).unwrap(),
        Answer::Manifest(url) if url == "http://x/y"
    ));
}

#[tokio::test]
async fn task_rejected_by_allowlist() {
    let server = poll_server(StatusCode::OK, r#"{"task":{"image":"redis:7"}}"#).await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Rejected);
    assert_eq!(mock.start_count().await, 0);
    assert_eq!(mock.pulls().await.len(), 0);
}

#[tokio::test]
async fn server_down_is_an_error_and_backoff_grows() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let (launcher, mock) = launcher_for(
        1,
        &format!("poll_url = \"http://127.0.0.1:{port}/poll\""),
        &[],
    );
    let err = poll_once(&launcher, &client().unwrap()).await.unwrap_err();
    assert!(!err.to_string().is_empty());
    assert_eq!(mock.start_count().await, 0);

    let interval = Duration::from_secs(15);
    assert_eq!(next_wait(interval, interval, false), interval);
    assert_eq!(next_wait(interval, interval, true), Duration::from_secs(30));
    assert_eq!(
        next_wait(Duration::from_secs(180), interval, true),
        BACKOFF_CAP
    );
    assert_eq!(
        next_wait(Duration::from_secs(3600), Duration::from_secs(3600), true),
        Duration::from_secs(3600)
    );
    // After a failure: the wait, plus up to a quarter, never less.
    let wait = Duration::from_secs(120);
    assert_eq!(spread(wait, 0), wait);
    assert_eq!(spread(wait, 30_000), Duration::from_secs(150));
    assert_eq!(spread(wait, 30_001), wait);
    assert!((0..1000).all(|_| {
        let pause = spread(wait, random_u64());
        pause >= wait && pause <= Duration::from_secs(150)
    }));
    assert_ne!(random_u64(), random_u64());
}

/// Re-poll: the end of a job is followed by a poll at once; an empty
/// answer is followed by the whole interval, so nothing spins; and a
/// failed poll (429 included) keeps its backoff whatever ends meanwhile.
#[tokio::test]
async fn a_job_that_ends_is_followed_by_a_poll_at_once_and_an_empty_answer_by_the_interval() {
    let server = poll_server(StatusCode::NO_CONTENT, "").await;
    let (launcher, _mock) = launcher_for(
        3,
        &format!("poll_url = \"{}\"\npoll_interval_secs = 600", server.url),
        &[],
    );
    let start = |launcher: Arc<Launcher>| async move {
        let task = launch_request_from_value(serde_json::json!({"image": "alpine"})).unwrap();
        match launcher.launch_from(task, JobSource::Push).await.unwrap() {
            LaunchOutcome::Created(job) => job.id,
            LaunchOutcome::Existing(job) => job.id,
        }
    };
    let first = start(launcher.clone()).await;
    let hits = || server.hits.load(Ordering::Relaxed);
    let reaches = |n: u64| {
        let hits = server.hits.clone();
        async move {
            for _ in 0..100 {
                if hits.load(Ordering::Relaxed) >= n {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }
    };

    spawn_poller(launcher.clone());
    assert!(reaches(1).await, "the first poll");
    // Idle: the next poll is an interval away.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(hits(), 1);

    launcher.on_exit(&first, 0).await;
    assert!(reaches(2).await, "a poll right after the job ended");
    // That poll was answered 204: back to the interval, no loop.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(hits(), 2);

    // After a failed poll the backoff is not cut short by a job ending.
    // On a launcher of its own: the poller above would take the wake-up.
    let (launcher, _mock) = launcher_for(3, "", &[]);
    let second = start(launcher.clone()).await;
    launcher.on_exit(&second, 0).await;
    let backoff = rest(&launcher, Duration::from_secs(30), true);
    assert!(tokio::time::timeout(Duration::from_millis(400), backoff)
        .await
        .is_err());
    // The same wait after a poll that was answered ends early.
    let answered = rest(&launcher, Duration::from_secs(30), false);
    assert!(tokio::time::timeout(Duration::from_secs(5), answered)
        .await
        .is_ok());

    // 429 is a failed poll: the caller backs off.
    let busy = poll_server(StatusCode::TOO_MANY_REQUESTS, "").await;
    let (launcher, _mock) = launcher_for(1, &format!("poll_url = \"{}\"", busy.url), &[]);
    let err = poll_once(&launcher, &client().unwrap()).await.unwrap_err();
    assert!(err.to_string().contains("429"));
    // status.json says when the last poll went out and how it ended.
    let asked = launcher.live_status().await.last_poll.unwrap();
    assert_eq!(asked.1, "error");
    assert!(asked.0 > 0);
    let quiet = poll_server(StatusCode::NO_CONTENT, "").await;
    let (launcher, _mock) = launcher_for(1, &format!("poll_url = \"{}\"", quiet.url), &[]);
    assert!(launcher.live_status().await.last_poll.is_none());
    poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(launcher.live_status().await.last_poll.unwrap().1, "nothing");
    // A poll that was not sent (the worker is paused) is not a poll.
    let (launcher, _mock) = launcher_for(1, &format!("poll_url = \"{}\"", quiet.url), &[]);
    launcher.set_draining(true).unwrap();
    poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert!(launcher.live_status().await.last_poll.is_none());
}

/// The query of the poll URL pairs the machine with a person. It reaches
/// the server, and it is not in the error that status.json and the log keep.
#[tokio::test]
async fn the_query_of_the_poll_url_is_sent_and_is_not_in_a_poll_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let (launcher, _mock) = launcher_for(
            1,
            &format!("poll_url = \"http://127.0.0.1:{port}/poll?cpf=00000000000&email=nobody%40example.com\""),
            &[],
        );
    let err = poll_once(&launcher, &client().unwrap()).await.unwrap_err();
    let said = err.to_string();
    assert!(!said.is_empty());
    for private in ["00000000000", "nobody", "cpf=", "/poll"] {
        assert!(!said.contains(private), "{private} in {said}");
    }
}

#[tokio::test]
async fn skips_poll_when_full_or_draining() {
    let server = poll_server(StatusCode::OK, r#"{"image":"alpine"}"#).await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    mock.seed_running("busy", 9_999_999_999).await;
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    assert_eq!(server.hits.load(Ordering::Relaxed), 0);
    assert_eq!(mock.start_count().await, 0);

    let server = poll_server(StatusCode::OK, r#"{"image":"alpine"}"#).await;
    let (launcher, mock) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    launcher.set_draining(true).unwrap();
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    assert_eq!(server.hits.load(Ordering::Relaxed), 0);
    assert_eq!(mock.start_count().await, 0);
}

/// A task is not asked for while the machine could not start it: the
/// server keeps it for a machine that can.
#[tokio::test]
async fn skips_poll_when_memory_or_disk_is_short() {
    for extra in [
        "min_free_memory = \"4000000g\"",
        "min_free_disk = \"4000000g\"",
    ] {
        // The readings come from /proc/meminfo and statvfs.
        if !cfg!(target_os = "linux") {
            continue;
        }
        let server = poll_server(StatusCode::OK, r#"{"image":"alpine"}"#).await;
        let (launcher, mock) =
            launcher_for(1, &format!("poll_url = \"{}\"\n{extra}", server.url), &[]);
        let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
        assert_eq!(outcome, PollOutcome::Idle, "{extra}");
        assert_eq!(server.hits.load(Ordering::Relaxed), 0, "{extra}");
        assert_eq!(mock.start_count().await, 0);
    }
    // A polled task above the machine's limit is refused like a push.
    let server = poll_server(StatusCode::OK, r#"{"image":"alpine","memory":"3g"}"#).await;
    let (launcher, mock) = launcher_for(
        1,
        &format!("poll_url = \"{}\"\nmax_job_memory = \"2g\"", server.url),
        &[],
    );
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Rejected);
    assert_eq!(mock.start_count().await, 0);
}

/// A machine that is blocked, or whose owner has not said yes, does not
/// ask for a task: one handed out and then refused is lost to the server.
#[tokio::test]
async fn a_machine_that_is_not_safe_or_not_authorized_does_not_poll() {
    use crate::safety::Readings;
    let server = poll_server(
        StatusCode::OK,
        r#"{"task":{"image":"alpine","command":["true"]}}"#,
    )
    .await;
    let (plain, _) = launcher_for(1, &format!("poll_url = \"{}\"", server.url), &[]);
    let mut settings = plain.settings().clone();
    settings.shared_pc = true;
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::new(settings, runtime).unwrap();

    let mut small = Readings::healthy();
    small.inner.cpus = Some(2);
    launcher.set_readings(small);
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    let mut critical = Readings::healthy();
    critical.inner.disk_free = Some(1 << 30);
    launcher.set_readings(critical);
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Idle);
    assert_eq!(server.hits.load(Ordering::Relaxed), 0);
    assert_eq!(mock.start_count().await, 0);

    // The owner agreed to the small machine: the next poll takes the task.
    launcher.set_readings(small);
    launcher.authorize("page").unwrap();
    let outcome = poll_once(&launcher, &client().unwrap()).await.unwrap();
    assert_eq!(outcome, PollOutcome::Started);
    assert_eq!(server.hits.load(Ordering::Relaxed), 1);
}
