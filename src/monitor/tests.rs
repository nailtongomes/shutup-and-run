//! The monitor's tests.

#[test]
fn partial_readings_preserve_samples_but_do_not_count_stale_tasks() {
    let mut s = Seen::default();
    let answer = |valid: bool| Answer {
        health: json!({"repeats":1,"slots_total":4,"slots_used":6,"slots_free":0}),
        jobs: json!({"jobs":[]}),
        metrics: Metrics::default(),
        ended: Some(valid.then(|| json!({"jobs":[]}))),
        ended_mark: String::new(),
        repeats: valid.then(|| json!({"repeats":[{"id":"a","stats":{"consecutive_failures":3}}]})),
        diagnostics: Some(valid.then(|| json!({"supported":true}))),
    };
    s.apply(Ok(answer(true)), 10);
    s.apply(Ok(answer(false)), 25);
    assert!(s.ended_failed && s.repeats_failed && s.diagnostics_failed);
    assert_eq!(
        (s.ended_at, s.repeats_at, s.diagnostics_at),
        (Some(10), Some(10), Some(10))
    );
    assert!(s.ended.is_some() && s.repeats.is_some() && s.diagnostics.is_some());
    let report = automation::summary(&json!({"now":25,"servers":[s]}));
    assert_eq!(report["data_quality"]["repeat_lists_missing"], 1);
    assert_eq!(report["capacity"]["overcommitted_servers"], 1);
    assert_eq!(report["automations"]["failing"], 0);
    s.apply(Ok(answer(true)), 40);
    assert!(!s.ended_failed && !s.repeats_failed && !s.diagnostics_failed);
    assert_eq!(
        automation::summary(&json!({"now":40,"servers":[s]}))["automations"]["failing"],
        1
    );
}

#[test]
fn report_work_counts_what_the_fleet_lists_show() {
    let now = 10_000;
    let ended = |n: usize, at: i64, bad: bool| -> Vec<Value> {
        (0..n)
                .map(|i| json!({"id":format!("e{i}"),"job_key":format!("k{i}"),"image":"alpine","reason":"exited",
                    "exit_code": i64::from(bad && i % 2 == 0),"oom_killed":false,"ended_at":at,"env":{"A":"private-value"}}))
                .collect()
    };
    let busy = json!({"name":"busy","display_name":"Busy one","health":{},"code":null,"stale":false,
            "jobs":{"jobs":[{"id":"j1","image":"alpine","label":"Robot","started_at":now - 600,"command":["private-arg"]},
                {"id":"j2","image":"alpine","started_at":now - 60}]},
            "ended":{"jobs":ended(100, now - 300, true)}});
    let calm_ended = [
        ended(1, now - 100, true),
        ended(3, now - 4000, true),
        vec![json!({"id":"c","reason":"launcher_kill","exit_code":137,"ended_at":now - 10})],
    ]
    .concat();
    let calm = json!({"name":"calm","health":{},"code":null,"stale":false,"jobs":{"jobs":[]},
            "ended":{"jobs":calm_ended}});
    let down = json!({"name":"down","health":null,"code":"MONITOR_UNREACHABLE","jobs":{"jobs":[{"id":"x"}]}});
    let state = json!({"now":now,"servers":[busy,calm,down],"observe":{"findings":[
            {"server":"busy","job":"j2","severity":"warning","code":"OBSERVE_JOB_CPU_SUSTAINED","acknowledged":false},
            {"server":"busy","job":"j1","severity":"notice","code":"OBSERVE_JOB_OVERRUNNING","acknowledged":false}]}});
    let work = automation::work(&state);
    let mut report = automation::summary(&state);
    report["work"] = work.clone();
    crate::contract::check_value_schema("monitor-report.schema.json", &report);
    assert_eq!(
        (work["running"].clone(), work["servers_left_out"].clone()),
        (json!(2), json!(1))
    );
    // The marked first, a notice not marked, then the longest.
    assert_eq!(work["jobs"][0]["id"], "j2");
    assert_eq!(
        work["jobs"][0]["flags"],
        json!(["OBSERVE_JOB_CPU_SUSTAINED"])
    );
    assert_eq!(work["jobs"][1]["flags"], json!([]));
    assert_eq!(work["jobs"][1]["running_secs"], 600);
    // 50 of busy's 100 within the hour failed: a minimum; calm's one in the hour, not the cancel.
    assert_eq!(work["failed_last_hour"], 51);
    assert_eq!(work["failed_partial"], true);
    assert_eq!(work["servers"][0]["failed_partial"], true);
    assert_eq!(work["servers"][1]["failed_last_hour"], 1);
    assert_eq!(work["servers"][1]["failed_partial"], false);
    let text = work.to_string();
    assert!(!text.contains("private-value") && !text.contains("private-arg"));
}

use super::*;
use crate::launcher::Launcher;
use crate::mock::MockRuntime;
use crate::runtime::Runtime;
use axum::body::Body;
use http_body_util::BodyExt;
use tower::ServiceExt;

mod kept;
mod pages;
mod push;
mod relays;

const FP: &str = "ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89";
pub(crate) const TOKEN: &str = "test-token-value-ok";

pub(crate) fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "shutup-and-run-monitor-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn server(name: &str, url: &str, token: &str) -> Server {
    Server {
        name: name.to_string(),
        display_name: String::new(),
        url: url.to_string(),
        token: token.to_string(),
        fingerprint: FP.to_string(),
        labels: Vec::new(),
    }
}

/// What `monitor on` reads after the start, to say the new version runs.
#[tokio::test]
async fn monitor_on_reads_the_version_that_answers_on_its_port() {
    let dir = temp_dir("version");
    let monitor = Monitor::open(&dir, None).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router(monitor).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let got = tokio::task::spawn_blocking(move || running_version(port))
        .await
        .unwrap();
    assert_eq!(got.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = free.local_addr().unwrap().port();
    drop(free);
    let got = tokio::task::spawn_blocking(move || running_version(nobody))
        .await
        .unwrap();
    assert_eq!(got, None);
    // Only a monitor's command line, never the worker's or this command.
    let pattern = PROCESS;
    assert!(pattern.starts_with(r"\smonitor"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_metrics_the_page_shows_are_read_from_the_text() {
    let m = parse_metrics(
        "# HELP x\n\
             shutup_and_run_refusals_total{reason=\"no_slots\"} 34\n\
             shutup_and_run_refusals_total{reason=\"image_not_present\"} 1\n\
             shutup_and_run_jobs_ended{reason=\"exited\"} 12\n\
             shutup_and_run_image_prepared_timestamp_seconds{image=\"alpine:latest\"} 1700000000\n\
             shutup_and_run_image_prepare_failures_total 2\n\
             shutup_and_run_pull_seconds_sum 3.5\n\
             shutup_and_run_pull_seconds_count 2\n\
             shutup_and_run_slots_total 6\n",
    );
    assert_eq!(m.refusals["no_slots"], 34.0);
    assert_eq!(m.refusals.len(), 2);
    assert_eq!(m.ended["exited"], 12.0);
    assert_eq!(m.images["alpine:latest"], 1_700_000_000.0);
    assert_eq!(m.prepare_failures, 2.0);
    assert_eq!((m.pulls, m.pull_secs), (2.0, 3.5));
}

/// A worker's real router on a loopback port, over plain http: the one
/// way the monitor speaks http, and enough to test what it reads.
async fn worker(auth_failures: u32) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
    worker_with(auth_failures, "").await
}

pub(crate) async fn worker_with(
    auth_failures: u32,
    extra: &str,
) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
    worker_as(auth_failures, "none", extra).await
}

async fn worker_as(
    auth_failures: u32,
    profile: &str,
    extra: &str,
) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = temp_dir(&format!("worker-{n}"));
    std::fs::create_dir_all(&dir).unwrap();
    let settings = crate::config::Settings::from_toml_and_env(
        &format!(
            r#"
                token = "{TOKEN}"
                max_slots = 3
                allowlist = ["alpine"]
                history_path = '{}'
                resource_profile = "{profile}"
                auth_failures = {auth_failures}
                {extra}
                "#,
            dir.join("jobs.sqlite").display()
        ),
        &HashMap::new(),
    )
    .unwrap();
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::new(settings, runtime).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = crate::api::router(launcher.clone());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    (url, launcher, mock)
}

pub(crate) fn local(method: &str, uri: &str, body: Option<Value>) -> axum::http::Request<Body> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:8789")
        .header("origin", "http://127.0.0.1:8789");
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let mut request = builder
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            9,
        ))));
    request
}

pub(crate) async fn answer(
    app: &Router,
    request: axum::http::Request<Body>,
) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// What a raw request to `host` gets back: the head, and the VNC
/// server's first words when it upgrades.
async fn raw(host: &str, text: &str) -> (String, Option<tokio::net::TcpStream>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    socket.write_all(text.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        seen.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&seen).to_string();
        if read == 0
            || text.contains("RFB 003.008\n")
            || (!text.contains(" 101 ") && text.contains("\r\n\r\n"))
        {
            return (text, Some(socket));
        }
    }
}

#[tokio::test]
async fn it_takes_one_jobs_screen_at_a_time_through_the_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (url, launcher, mock) = worker_with(30, "screen_view = true").await;
    let novnc = crate::api::tests::fake_novnc().await;
    let dir = temp_dir("screen");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let job: Value = http
            .post(format!("{url}/v1/jobs"))
            .bearer_auth(TOKEN)
            .json(&json!({"image": "alpine", "command": ["sleep", "30"]}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        ids.push(job["id"].as_str().unwrap().to_string());
    }
    launcher.settled().await;
    let (with, without) = (ids[0].clone(), ids[1].clone());
    mock.set_screen(&with, novnc).await;

    // Before its listener is up, nothing to open.
    let take = |id: &str| local("POST", "/api/screen", Some(json!({"name": "s1", "id": id})));
    assert_eq!(
        answer(&app, take(&with)).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let port = serve_screen(monitor.clone()).await.unwrap();
    let shost = format!("127.0.0.1:{port}");

    // A job without noVNC: the server's code and its hint.
    let (status, body) = answer(&app, take(&without)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["code"], crate::screen::NOT_AVAILABLE, "{body}");
    assert!(
        body["hint"].as_str().unwrap().contains("USE_NOVNC"),
        "{body}"
    );
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["screen"], Value::Null);
    let (status, _) = answer(&app, take("../drain")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = answer(&app, take(&with)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["url"],
        format!("http://{shost}/vnc.html?autoconnect=1&resize=scale&path=websockify")
    );
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["screen"], json!({"name": "s1", "id": with}));
    assert!(!state.to_string().contains(TOKEN));

    // noVNC's files come from the job, through the server, with the token.
    let (head, _) = raw(
        &shost,
        &format!("GET /app/ui.js?v=1 HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(
        head.starts_with("HTTP/1.1 200") && head.ends_with("novnc /app/ui.js?v=1"),
        "{head}"
    );
    // Never out of the job's screen, spelled any way.
    for path in [
        "/%2e%2e/%2e%2e/%2e%2e/v1/jobs",
        "/..%2F..%2Fv1/jobs",
        "/%2E%2E/health",
    ] {
        let (head, _) = raw(
            &shost,
            &format!("GET {path} HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 400"), "{path}: {head}");
    }
    // Not from the network's name, and a WebSocket only from its own
    // origin: the monitor's page is another.
    let (head, _) = raw(
        &shost,
        "GET /vnc.html HTTP/1.1\r\nHost: 203.0.113.9\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let upgrade = |origin: &str| {
        format!(
            "GET /websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: {origin}\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a2V5\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: binary\r\n\r\n"
        )
    };
    let (head, _) = raw(&shost, &upgrade("http://127.0.0.1:8789")).await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    let (head, socket) = raw(&shost, &upgrade(&format!("http://{shost}"))).await;
    assert!(
        head.starts_with("HTTP/1.1 101") && head.ends_with("RFB 003.008\n"),
        "{head}"
    );
    let mut socket = socket.unwrap();
    socket.write_all(b"ping").await.unwrap();
    let mut buffer = [0u8; 16];
    let read = socket.read(&mut buffer).await.unwrap();
    assert_eq!(&buffer[..read], b"ping");

    // Closed on the page: the connection ends, and nothing is shown.
    let (status, _) = answer(&app, local("POST", "/api/screen/close", None)).await;
    assert_eq!(status, StatusCode::OK);
    let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(read, 0, "the joined connection ends");
    let (head, _) = raw(
        &shost,
        &format!("GET /vnc.html HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["screen"], Value::Null);
}

#[tokio::test]
async fn it_reads_a_server_lists_its_jobs_and_cancels_one() {
    let (url, launcher, _mock) = worker(30).await;
    let dir = temp_dir("read");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let job: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{url}/v1/jobs"))
        .bearer_auth(TOKEN)
        .json(&json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "k-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    launcher.settled().await;
    monitor.poll_all().await;

    let (status, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(status, StatusCode::OK);
    let s = &state["servers"][0];
    assert_eq!(s["code"], Value::Null, "{s}");
    assert_eq!(s["health"]["slots_total"], 3);
    assert_eq!(s["health"]["slots_used"], 1);
    assert_eq!(s["jobs"]["jobs"][0]["job_key"], "k-1");
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert!(
        !state.to_string().contains(TOKEN),
        "the state never carries a token"
    );
    // Observed from the first reading: a day of learning, a base kept
    // in observe.json, mode 600, without the token.
    assert!(
        state["observe"]["learning_until"]["s1"].as_i64().unwrap() > s["ok_at"].as_i64().unwrap()
    );
    assert!(state["observe"]["findings"].as_array().unwrap().is_empty());
    let kept = std::fs::read_to_string(dir.join(crate::observe::FILE)).unwrap();
    assert!(kept.contains("\"s1\"") && kept.contains("alpine") && !kept.contains(TOKEN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(crate::observe::FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let cancel = json!({"name": "s1", "id": job["id"]});
    let (status, body) = answer(&app, local("POST", "/api/cancel", Some(cancel))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    launcher.settled().await;
    assert_eq!(launcher.slots().await.unwrap().used, 0);
    let bad = json!({"name": "s1", "id": "../drain"});
    assert_eq!(
        answer(&app, local("POST", "/api/cancel", Some(bad)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    let (status, export) = answer(&app, local("POST", "/api/export", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        export["servers"][0]["token"], TOKEN,
        "the export is the backup"
    );
    let other = Monitor::open(&temp_dir("import"), None).unwrap();
    let other_app = router(other.clone());
    let (status, body) = answer(
        &other_app,
        local("POST", "/api/import", Some(json!({"file": export}))),
    )
    .await;
    assert_eq!(
        (status, body["changes"]["servers"]["add"].clone()),
        (StatusCode::OK, json!(["s1"]))
    );
    assert_eq!(other.server("s1").unwrap().token, TOKEN);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn it_pauses_a_server_and_prepares_an_image_after_the_page_asks() {
    let (url, launcher, _mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("drain"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let (_, paused) = answer(
        &app,
        local(
            "POST",
            "/api/drain",
            Some(json!({"name": "s1", "draining": true})),
        ),
    )
    .await;
    assert_eq!(paused["ok"], true, "{paused}");
    assert!(launcher.draining().unwrap());
    let (_, resumed) = answer(
        &app,
        local(
            "POST",
            "/api/drain",
            Some(json!({"name": "s1", "draining": false})),
        ),
    )
    .await;
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert!(!launcher.draining().unwrap());

    let (_, started) = answer(
        &app,
        local(
            "POST",
            "/api/images/pull",
            Some(json!({"name": "s1", "image": "alpine:3.20"})),
        ),
    )
    .await;
    assert_eq!(started["ok"], true, "{started}");
    let (_, state) = answer(
        &app,
        local(
            "POST",
            "/api/images/state",
            Some(json!({"name": "s1", "image": "alpine:3.20"})),
        ),
    )
    .await;
    assert!(state["answer"]["state"].is_string(), "{state}");
    let (_, refused_image) = answer(
        &app,
        local(
            "POST",
            "/api/images/pull",
            Some(json!({"name": "s1", "image": "busybox"})),
        ),
    )
    .await;
    assert_eq!(
        (refused_image["ok"].clone(), refused_image["status"].clone()),
        (json!(false), json!(403)),
        "{refused_image}"
    );
    assert_eq!(
        refused_image["code"],
        Value::Null,
        "an allowlist 403 is not a ban"
    );
}

#[tokio::test]
async fn it_lists_the_jobs_that_ended_and_shows_a_jobs_log() {
    let (url, launcher, mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("ended"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let burst =
        json!({"name": "s1", "request": {"image": "alpine", "job_key": "e-{i}"}, "count": 1});
    let (_, pushed) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    let id = pushed["jobs"][0]["id"].as_str().unwrap().to_string();
    launcher.settled().await;
    mock.set_output(&id, "line one\nfictitious output\n").await;

    let (_, live) = answer(
        &app,
        local("POST", "/api/log", Some(json!({"name": "s1", "id": id}))),
    )
    .await;
    assert_eq!(live["ok"], true, "{live}");
    assert!(
        live["answer"]["logs"]
            .as_str()
            .unwrap()
            .contains("fictitious output"),
        "{live}"
    );

    // Asked to run alone (0.4.1): refused while one runs, and not sent.
    let again = |alone: bool| {
        let burst = json!({"name": "s1", "alone": alone, "count": 1,
                           "request": {"image": "Alpine".to_lowercase(), "job_key": "a-{run}"}});
        local("POST", "/api/push", Some(burst))
    };
    let (_, busy) = answer(&app, again(true)).await;
    assert_eq!((&busy["accepted"], &busy["sent"]), (&json!(0), &json!(0)));
    assert_eq!(busy["first_problem"]["reason"], "script_running", "{busy}");
    assert_eq!(busy["first_problem"]["running"], id);
    assert_eq!(launcher.store().running_ids().unwrap().len(), 1);

    mock.stop(&id, 3).await;
    let _ = launcher.job(&id, false).await.unwrap();
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let ended = &state["servers"][0]["ended"]["jobs"];
    assert_eq!(ended[0]["id"], id, "{state}");
    assert_eq!(ended[0]["exit_code"], 3);
    let (_, after) = answer(
        &app,
        local("POST", "/api/log", Some(json!({"name": "s1", "id": id}))),
    )
    .await;
    assert!(
        after["answer"]["logs"]
            .as_str()
            .unwrap()
            .contains("fictitious output"),
        "{after}"
    );
    // A server without a folder of scripts says the next step (0.3.16).
    let (_, scripts) = answer(
        &app,
        local("POST", "/api/scripts", Some(json!({"name": "s1"}))),
    )
    .await;
    assert_eq!(scripts["ok"], false, "{scripts}");
    assert_eq!(scripts["answer"]["code"], "LOCAL_SCRIPTS_OFF");
    let hint = scripts["hint"].as_str().unwrap();
    assert!(hint.contains("config set local_scripts"), "{hint}");
    let bad = json!({"name": "s1", "id": "../metrics"});
    assert_eq!(
        answer(&app, local("POST", "/api/log", Some(bad))).await.0,
        StatusCode::BAD_REQUEST
    );
    // At rest, two asked at once are one job.
    let (one, two) = tokio::join!(answer(&app, again(true)), answer(&app, again(true)));
    let accepted = |a: &Value| a["accepted"].as_u64().unwrap();
    assert_eq!(accepted(&one.1) + accepted(&two.1), 1, "{one:?} {two:?}");
    let second = [&one.1, &two.1]
        .iter()
        .find_map(|a| a["jobs"][0]["id"].as_str().map(String::from))
        .unwrap();
    assert_eq!(launcher.store().running_ids().unwrap(), [second]);
}

#[tokio::test]
async fn a_burst_with_a_wrong_token_sends_one_and_stops_the_server() {
    let (url, launcher, _mock) = worker(2).await;
    let monitor = Monitor::open(&temp_dir("burst-token"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": "not-the-right-token"});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let burst =
        json!({"name": "s1", "request": {"image": "alpine", "job_key": "k-{i}"}, "count": 20});
    let (_, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
    assert_eq!(body["sent"], 1, "{body}");
    assert_eq!(body["first_problem"]["code"], TOKEN_REJECTED);
    let (status, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(
        (status, again["code"].clone()),
        (StatusCode::CONFLICT, json!(TOKEN_REJECTED))
    );
    // Nor the other routes: a live log or the ended list would reach the ban.
    for (path, form) in [
        ("/api/log", json!({"name": "s1", "id": "abc"})),
        ("/api/ended", json!({"name": "s1", "limit": 20})),
        ("/api/cancel", json!({"name": "s1", "id": "abc"})),
    ] {
        assert_eq!(
            answer(&app, local("POST", path, Some(form))).await.0,
            StatusCode::CONFLICT,
            "{path}"
        );
    }
    assert_eq!(
        launcher.ban_until("127.0.0.1").unwrap(),
        None,
        "one failure, no ban"
    );
}

#[tokio::test]
async fn a_wrong_token_stops_the_polling_before_the_server_bans_this_pc() {
    let (url, launcher, _mock) = worker(2).await;
    let monitor = Monitor::open(&temp_dir("token"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": "not-the-right-token"});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    for _ in 0..3 {
        monitor.poll_all().await;
    }
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let s = &state["servers"][0];
    assert_eq!(s["code"], TOKEN_REJECTED);
    assert_eq!(s["stopped"], true);
    assert!(s["hint"].as_str().unwrap().len() > 10);
    assert_eq!(
        launcher.ban_until("127.0.0.1").unwrap(),
        None,
        "one failure, no ban"
    );

    // The right token, without typing the rest again: read at once.
    let fix = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(fix)))
            .await
            .0,
        StatusCode::OK
    );
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["servers"][0]["code"], Value::Null);
    assert_eq!(state["servers"][0]["stopped"], false);

    // The form's one Save takes the name shown too (0.4.2); a save without
    // it keeps the one there is, and none goes back to the server's own.
    for (sent, shown) in [
        (json!(" Office VM "), "Office VM"),
        (Value::Null, "Office VM"),
        (json!(""), ""),
    ] {
        let mut form = json!({"name": "s1", "url": url});
        if !sent.is_null() {
            form["display_name"] = sent;
        }
        let saved = answer(&app, local("POST", "/api/servers", Some(form))).await;
        assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["servers"][0]["display_name"], shown);
    }
    let long = json!({"name": "s1", "url": url, "display_name": "x".repeat(81)});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(long)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_kept_and_said() {
    let monitor = Monitor::open(&temp_dir("down"), None).unwrap();
    let app = router(monitor.clone());
    // A port that was just free.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let add = json!({"name": "down", "url": format!("http://127.0.0.1:{port}"), "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let s = &state["servers"][0];
    assert_eq!(s["code"], UNREACHABLE);
    assert_eq!(s["stopped"], false, "it keeps trying");
    assert!(s["failing_since"].is_i64());
}

#[test]
fn only_a_server_of_0_2_61_or_later_is_asked_for_its_diagnostics() {
    assert!(has_diagnostics(&json!({"version": "0.2.61"})));
    assert!(has_diagnostics(&json!({"version": "1.0.0"})));
    assert!(!has_diagnostics(&json!({"version": "0.2.60"})));
    assert!(
        !has_diagnostics(&json!({})),
        "before 0.2.58, /health had no version"
    );
}

#[test]
fn a_snapshot_of_a_later_release_is_said_to_be_newer() {
    assert!(newer_than_this("9.9.9"));
    assert!(newer_than_this("v99.0.0"));
    assert!(!newer_than_this(env!("CARGO_PKG_VERSION")));
    assert!(!newer_than_this("0.2.0"));
    assert!(!newer_than_this("not a version"));
}

#[tokio::test]
async fn the_monitor_is_not_a_server_of_its_own() {
    let monitor = Monitor::open(&temp_dir("own"), None).unwrap();
    monitor.own.set("127.0.0.1:18889".parse().unwrap()).unwrap();
    assert!(monitor.is_own("http://127.0.0.1:18889"));
    assert!(monitor.is_own("http://localhost:18889/"));
    assert!(monitor.is_own("http://[::1]:18889"));
    assert!(!monitor.is_own("http://127.0.0.1:8787"));
    assert!(!monitor.is_own("https://203.0.113.10:18889"));
    let app = router(monitor.clone());
    let form = json!({"name": "self", "url": "http://127.0.0.1:18889", "token": TOKEN});
    let (status, refusal) = answer(&app, local("POST", "/api/servers", Some(form))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert!(refusal["error"].as_str().unwrap().contains("own address"));
    let file = json!({"file": {"servers": [{"name": "self", "url": "http://127.0.0.1:18889", "token": TOKEN}]}, "preview": true});
    let (status, _) = answer(&app, local("POST", "/api/import", Some(file))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The words that follow `marker` in `text`, each made of `[a-z0-9_]`.
fn words_after<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
    text.match_indices(marker)
        .filter(|(at, _)| {
            // `T.` and `C.` alone, not the end of a longer name.
            !text[..*at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        })
        .map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            let end = rest
                .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(rest.len());
            &rest[..end]
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn same_shape(path: &str, en: &Value, pt: &Value) {
    match (en, pt) {
        (Value::Object(en), Value::Object(pt)) => {
            let a: Vec<_> = en.keys().collect();
            let b: Vec<_> = pt.keys().collect();
            assert_eq!(a, b, "{path}: the same keys in en and pt");
            for (k, v) in en {
                same_shape(&format!("{path}.{k}"), v, &pt[k]);
            }
        }
        (Value::String(en), Value::String(pt)) => assert_eq!(
            en.matches("{}").count(),
            pt.matches("{}").count(),
            "{path}: the same number of {{}} in en and pt"
        ),
        _ => panic!("{path}: en and pt are not the same kind"),
    }
}

#[tokio::test]
async fn twenty_servers_publish_fast_reads_before_a_slow_one_with_bounded_concurrency() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = temp_dir("twenty-bounded");
    let monitor = Monitor::open(&dir, None).unwrap();
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    let mut tasks = Vec::new();
    for n in 0..20 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        monitor.book.lock().unwrap().servers.push(server(
            &format!("s{n}"),
            &format!("http://{}", listener.local_addr().unwrap()),
            TOKEN,
        ));
        let (active, peak, release) = (active.clone(), peak.clone(), release.clone());
        let app = Router::new().fallback(axum::routing::any(move |uri: axum::http::Uri| {
            let (active, peak, release) = (active.clone(), peak.clone(), release.clone());
            async move {
                if uri.path() == "/health" {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    if n == 0 {
                        release.notified().await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    Json(json!({"accepting":true,"repeats":0})).into_response()
                } else if uri.path() == "/metrics" {
                    "".into_response()
                } else {
                    Json(json!({"jobs":[]})).into_response()
                }
            }
        }));
        tasks.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }));
    }
    let copied = monitor.clone();
    let polling = tokio::spawn(async move {
        copied.poll_all().await;
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if monitor
                .seen
                .lock()
                .unwrap()
                .values()
                .filter(|s| s.ok_at.is_some())
                .count()
                == 19
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !polling.is_finished(),
        "fast results are visible while slow server still waits"
    );
    assert!((2..=POLL_PARALLEL).contains(&peak.load(Ordering::SeqCst)));
    release.notify_one();
    polling.await.unwrap();
    assert_eq!(
        monitor
            .seen
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.ok_at.is_some())
            .count(),
        20
    );
    assert!(monitor.state(crate::hints::Lang::En)["servers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["stale"] == false));
    monitor.seen.lock().unwrap().get_mut("s0").unwrap().ok_at =
        Some(crate::status::now_unix() - STALE_SECS - 1);
    assert_eq!(
        monitor.state(crate::hints::Lang::En)["servers"][0]["stale"],
        true
    );
    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn monitor_environment_edit_resolves_only_new_values_and_rejects_changed_target() {
    let (url, launcher, _) = worker_as(30, "server", "pull_policy = \"missing\"").await;
    let monitor = Monitor::open(&temp_dir("repeat-edit-proxy"), None).unwrap();
    monitor
        .book
        .lock()
        .unwrap()
        .servers
        .push(server("s1", &url, TOKEN));
    monitor
        .book
        .lock()
        .unwrap()
        .kv
        .insert("KEY".into(), " \r\nsecret=$=ação{i} ".into());
    monitor
        .book
        .lock()
        .unwrap()
        .kv
        .insert("STORED".into(), "kept-secret".into());
    let app = router(monitor.clone());
    let client = reqwest::Client::new();
    let made:Value=client.post(format!("{url}/v1/jobs")).bearer_auth(TOKEN).json(&json!({"image":"alpine","env":{"OLD":"old-secret","KEEP":"kept-secret"},"repeat":{"cron":"* * * * *"}})).send().await.unwrap().json().await.unwrap();
    let id = made["id"].as_str().unwrap();
    let query = json!({"name":"s1","id":id});
    let (status, meta) = answer(
        &app,
        local("POST", "/api/repeats/environment", Some(query.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{meta}");
    assert_eq!(meta["environment"]["names"], json!(["KEEP", "OLD"]));
    // 0.3.11: as it is kept, a stored value by its reference only.
    assert_eq!(
        meta["environment"]["env"],
        json!({"KEEP":"{{kv.STORED}}","OLD":"old-secret"})
    );
    assert!(!meta.to_string().contains("kept-secret"));
    let edit = json!({"name":"s1","id":id,"binding":meta["binding"],"patch":{"revision":0,"edit_id":"proxy-test","set":{"NEW":"{{kv.KEY}}","EMPTY":""},"remove":["OLD"]}});
    let before = launcher.store().repeat(id).unwrap().unwrap();
    let (status, saved) = answer(
        &app,
        local("POST", "/api/repeats/environment/save", Some(edit.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["environment"]["revision"], 1);
    assert!(!saved.to_string().contains("secret"));
    let row = launcher.store().repeat(id).unwrap().unwrap();
    let request: Value = serde_json::from_str(&row.request).unwrap();
    assert_eq!(
        request["env"],
        json!({"KEEP":"kept-secret","NEW":" \r\nsecret=$=ação{i} ","EMPTY":""})
    );
    assert_eq!(row.next_at, before.next_at);
    assert!(!monitor.dir.join(SENT_FILE).exists());
    assert_eq!(
        answer(
            &app,
            local("POST", "/api/repeats/environment/save", Some(edit.clone()))
        )
        .await
        .0,
        StatusCode::OK
    );
    monitor.book.lock().unwrap().servers[0].token = "changed-token-value".into();
    assert_eq!(
        answer(
            &app,
            local("POST", "/api/repeats/environment/save", Some(edit))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        launcher.store().repeat(id).unwrap().unwrap().env_revision,
        1
    );
}
#[tokio::test]
async fn authentication_failure_on_an_optional_read_stops_only_that_machine() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for code in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
        let hits = Arc::new(AtomicUsize::new(0));
        let copies = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(axum::routing::any(move |uri: axum::http::Uri| {
            let hits = copies.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                if uri.path() == "/health" {
                    Json(json!({"repeats":1})).into_response()
                } else if uri.path() == "/metrics" {
                    "".into_response()
                } else if uri.query().is_some_and(|q| q.contains("ended")) {
                    code.into_response()
                } else {
                    Json(json!({"jobs":[]})).into_response()
                }
            }
        }));
        let serving = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let monitor = Monitor::open(&temp_dir(&format!("optional-auth-{code}")), None).unwrap();
        monitor
            .book
            .lock()
            .unwrap()
            .servers
            .push(server("expired", &url, TOKEN));
        monitor.poll_all().await;
        assert!(monitor.seen.lock().unwrap()["expired"].stopped);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "never request repeats after refused history read"
        );
        monitor.poll_all().await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "stopped machines wait for operator retry"
        );
        serving.abort();
    }
}
#[tokio::test]
async fn automation_proxy_checks_binding_validates_portable_files_and_never_launches_imports() {
    let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
    let monitor = Monitor::open(&temp_dir("automation-proxy"), None).unwrap();
    monitor
        .book
        .lock()
        .unwrap()
        .servers
        .push(server("s1", &url, TOKEN));
    let app = router(monitor.clone());
    let request =
        json!({"image":"alpine","env":{"API_KEY":"private-value"},"repeat":{"cron":"* * * * *"}});
    let made: Value = reqwest::Client::new()
        .post(format!("{url}/v1/jobs"))
        .bearer_auth(TOKEN)
        .json(&request)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    monitor.poll_all().await;
    let (status, report) = answer(&app, local("GET", "/api/automations", None)).await;
    assert_eq!(status, StatusCode::OK);
    crate::contract::check_value_schema("monitor-report.schema.json", &report);
    assert_eq!(report["automations"]["scheduled"], 1);
    assert!(!report.to_string().contains("private-value"));
    let path = "/api/automations/manage";
    let mut form = json!({"name":"s1","id":made["id"],"binding":monitor.server_identity("s1")});
    let (_, out) = answer(&app, local("POST", path, Some(form.clone()))).await;
    let mut def = out["data"]["definition"].clone();
    crate::contract::check_value_schema("automation.schema.json", &def);
    assert!(!out.to_string().contains("private-value"));
    let validate = "/api/automations/validate";
    assert_eq!(
        answer(&app, local("POST", validate, Some(def.clone())))
            .await
            .0,
        StatusCode::OK
    );
    def["required_env"] = json!(["A", "A"]);
    assert_eq!(
        answer(&app, local("POST", validate, Some(def))).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(burst_checked(
        &json!({"image":"alpine","metadata":{"client":"{{ kv.KEY }}"}}),
        1
    )
    .is_err());
    form["edit"] = json!({"paused":true,"revision":0});
    assert_eq!(
        answer(&app, local("POST", path, Some(form.clone())))
            .await
            .0,
        StatusCode::OK
    );
    form["binding"] = json!("changed");
    form["edit"] = json!({"paused":false,"revision":1});
    assert_eq!(
        answer(&app, local("POST", path, Some(form))).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        launcher.store().repeats().unwrap()[0].paused_until,
        crate::repeat::NOT_DUE
    );
    assert_eq!(mock.start_count().await, 0);
}

#[test]
fn a_saved_command_keeps_its_note_and_servers_and_an_old_template_reads_as_before() {
    let read = |v: Value| serde_json::from_value::<Template>(v).unwrap().checked();
    let old = json!({"name": "nightly", "request": {"image": "alpine"}, "server": "s1"});
    let old = serde_json::to_value(read(old).unwrap()).unwrap();
    assert!(old.get("note").is_none() && old.get("servers").is_none());
    let command = |servers: Value, note: &str| {
        read(
            json!({"name": "Close the month", "note": note, "servers": servers,
            "request": {"image": "local:finance/close.py", "command": ["--month", "01"]}}),
        )
    };
    let kept = command(json!(["vm-1", "vm-2"]), " by the 5th ").unwrap();
    assert_eq!(kept.note.as_deref(), Some("by the 5th"));
    assert_eq!(kept.servers, ["vm-1", "vm-2"]);
    assert!(command(json!(["../x\n"]), "").is_err());
    assert!(command(json!([]), &"x".repeat(301)).is_err());
}

/// 0.4.1: a file goes through whole, under its own name's encoding, and a
/// refusal is the JSON of any other call, with its next step.
#[tokio::test]
async fn a_file_of_a_server_passes_through_and_a_refusal_says_the_next_step() {
    use axum::extract::Query;
    let body: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
    let given = body.clone();
    let file = move |Query(q): Query<BTreeMap<String, String>>| {
        let given = given.clone();
        async move {
            if q["name"] == "a/ção & 1.csv" {
                return given.into_response();
            }
            let said = json!({"error": "no such file", "code": "OUTPUT_NOT_FOUND"});
            (StatusCode::NOT_FOUND, Json(said)).into_response()
        }
    };
    let app = axum::Router::new().route("/v1/outputs/file", axum::routing::get(file));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let monitor = Monitor::open(&temp_dir("outputs"), None).unwrap();
    let app = router(monitor);
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    answer(&app, local("POST", "/api/servers", Some(add))).await;
    let ask = |file: &str| {
        let body = json!({"name": "s1", "file": file});
        local("POST", "/api/outputs/file", Some(body))
    };
    let got = app.clone().oneshot(ask("a/ção & 1.csv")).await.unwrap();
    assert_eq!(got.headers()["content-type"], "application/octet-stream");
    assert_eq!(got.headers()["content-disposition"], "attachment");
    let got = axum::body::to_bytes(got.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(got == body, "{} bytes", got.len());
    let (_, refused) = answer(&app, ask("gone.csv")).await;
    assert_eq!(
        (&refused["ok"], &refused["status"]),
        (&json!(false), &json!(404))
    );
    assert!(refused["hint"].is_string(), "{refused}");
}

/// 0.4.13: readings of a server share a connection, and what changes
/// something never goes on it.
#[tokio::test]
async fn readings_share_a_connection_and_a_change_has_its_own() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                while tcp.read(&mut buffer).await.is_ok_and(|n| n > 0) {
                    let cut = buffer.starts_with(b"GET /cut ");
                    if cut
                        || tcp
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    let dir = temp_dir("kept");
    let monitor = Monitor::open(&dir, None).unwrap();
    let made = || connections.load(Ordering::SeqCst);
    let one = Server {
        fingerprint: String::new(),
        ..server("vm1", &url, TOKEN)
    };
    let ask = |method: reqwest::Method, path: &'static str| {
        let (monitor, one) = (&monitor, &one);
        async move { monitor.send_to(one, method, path, None).await.unwrap() }
    };
    for _ in 0..3 {
        assert!(ask(reqwest::Method::GET, "/health").await.is_ok());
    }
    assert_eq!(made(), 1);
    assert!(ask(reqwest::Method::POST, "/v1/drain").await.is_ok());
    assert!(ask(reqwest::Method::DELETE, "/v1/jobs/x").await.is_ok());
    assert_eq!(made(), 3);
    assert!(ask(reqwest::Method::GET, "/health").await.is_ok());
    assert_eq!(made(), 3);
    // One that failed is not tried on the same connection again, and
    // another address is another server.
    assert!(ask(reqwest::Method::GET, "/cut").await.is_err());
    assert!(monitor.readers.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
