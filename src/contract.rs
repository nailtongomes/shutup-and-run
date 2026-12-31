//! Contract tests. `docs/INTEGRATION-CONTRACT.md` and `docs/schemas` are what
//! an orchestrator is written against, so every documented example goes
//! through the real router, the real poll parser and the real callback, and
//! what the runner emits is checked against the published schemas. A change
//! that breaks one of these is a change to the public contract.

use crate::api::router;
use crate::clock::FakeClock;
use crate::config::Settings;
use crate::launcher::{callback_body, Launcher};
use crate::mock::MockRuntime;
use crate::poll::{answer_from_body, client, poll_body, poll_once, Answer, PollOutcome};
use crate::runtime::Runtime;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const TOKEN: &str = "test-token-value-ok";
const BASE: &str =
    "https://raw.githubusercontent.com/nailtongomes/shutup-and-run/main/docs/schemas/";

const SCHEMAS: &[(&str, &str)] = &[
    (
        "monitor-report.schema.json",
        include_str!("../docs/schemas/monitor-report.schema.json"),
    ),
    (
        "analysis-report.schema.json",
        include_str!("../docs/schemas/analysis-report.schema.json"),
    ),
    (
        "slot-admin.schema.json",
        include_str!("../docs/schemas/slot-admin.schema.json"),
    ),
    (
        "job-request.schema.json",
        include_str!("../docs/schemas/job-request.schema.json"),
    ),
    (
        "worker-poll-request.schema.json",
        include_str!("../docs/schemas/worker-poll-request.schema.json"),
    ),
    (
        "worker-poll-response.schema.json",
        include_str!("../docs/schemas/worker-poll-response.schema.json"),
    ),
    (
        "internet-discovery-request.schema.json",
        include_str!("../docs/schemas/internet-discovery-request.schema.json"),
    ),
    (
        "internet-discovery-response.schema.json",
        include_str!("../docs/schemas/internet-discovery-response.schema.json"),
    ),
    (
        "manifest.schema.json",
        include_str!("../docs/schemas/manifest.schema.json"),
    ),
    (
        "job-result.schema.json",
        include_str!("../docs/schemas/job-result.schema.json"),
    ),
    (
        "diagnostics.schema.json",
        include_str!("../docs/schemas/diagnostics.schema.json"),
    ),
    (
        "micro-app.schema.json",
        include_str!("../docs/schemas/micro-app.schema.json"),
    ),
    (
        "run-request.schema.json",
        include_str!("../docs/schemas/run-request.schema.json"),
    ),
    (
        "run-answer.schema.json",
        include_str!("../docs/schemas/run-answer.schema.json"),
    ),
    (
        "worker-config.schema.json",
        include_str!("../docs/schemas/worker-config.schema.json"),
    ),
];

macro_rules! example {
    ($name:literal) => {
        (
            $name,
            include_str!(concat!("../docs/schemas/examples/", $name)),
        )
    };
}

const JOB_EXAMPLES: &[(&str, &str)] = &[
    example!("job-request.minimal.json"),
    example!("job-request.full.json"),
    example!("job-request.files.json"),
];
/// A job of a Windows server (0.2.51): its image is a script's address.
const SCRIPT_EXAMPLE: (&str, &str) = example!("job-request.script.json");
const LOCAL_EXAMPLE: (&str, &str) = example!("job-request.local-script.json");
/// A job a server starts again by itself (0.2.60).
const REPEAT_EXAMPLE: (&str, &str) = example!("job-request.repeat.json");
/// A job a server starts at set times (0.3.1).
const CRON_EXAMPLE: (&str, &str) = example!("job-request.cron.json");
/// A repeat made paused, and one read whole to be made elsewhere (0.4.14).
const PAUSED_EXAMPLE: (&str, &str) = example!("job-request.paused.json");
const WHOLE_EXAMPLE: (&str, &str) = example!("repeat-request.json");
const POLL_ANSWER_EXAMPLES: &[(&str, &str)] = &[
    example!("poll-response.task.json"),
    example!("poll-response.bare-task.json"),
    example!("poll-response.manifest.json"),
];
const MANIFEST_EXAMPLE: (&str, &str) = example!("manifest.json");
const POLL_REQUEST_EXAMPLE: (&str, &str) = example!("poll-request.json");
const RESULT_EXAMPLE: (&str, &str) = example!("job-result.accepted.json");
const CALLBACK_EXAMPLES: &[(&str, &str)] = &[
    example!("callback.exited.json"),
    example!("callback.timeout.json"),
    example!("callback.start-failed.json"),
    example!("callback.interrupted.json"),
    example!("callback.oom.json"),
    example!("callback.canceled.json"),
    example!("callback.run.json"),
];

/// A Draft 2020-12 validator for one published schema, or for a `$defs`
/// entry of it (`job-result.schema.json#/$defs/callback`). The other files
/// are registered under their `$id`, so a `$ref` between them resolves
/// without the network.
pub(crate) fn schema(reference: &str) -> jsonschema::Validator {
    let mut registry = jsonschema::Registry::new();
    // A portable file has its own format version, separate from wire requests.
    let portable = (
        "automation.schema.json",
        include_str!("../docs/schemas/automation.schema.json"),
    );
    for (name, text) in SCHEMAS.iter().chain(std::iter::once(&portable)) {
        let value: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            value["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{name}"
        );
        assert_eq!(value["$id"], format!("{BASE}{name}"), "{name}");
        registry = registry
            .add(format!("{BASE}{name}"), value)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
    let registry = registry.prepare().expect("schemas");
    jsonschema::options()
        .with_registry(&registry)
        .build(&json!({ "$ref": format!("{BASE}{reference}") }))
        .unwrap_or_else(|e| panic!("{reference}: {e}"))
}

pub(crate) fn assert_valid(validator: &jsonschema::Validator, value: &Value, what: &str) {
    let errors: Vec<String> = validator
        .iter_errors(value)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:?}\n{value}");
}

fn parse(text: &str, what: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{what}: {e}"))
}

struct Machine {
    app: Router,
    launcher: Arc<Launcher>,
    mock: Arc<MockRuntime>,
    clock: Arc<FakeClock>,
}

/// A runner with the example images on its allowlist. `extra` is more TOML.
fn machine(slots: usize, extra: &str, env: &[(&str, &str)]) -> Machine {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("sar-contract-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let toml_text = format!(
        r#"
        token = "{TOKEN}"
        max_slots = {slots}
        allowlist = ["alpine", "ghcr.io/you/worker", "ghcr.io/nailtongomes/shutup-and-run-smoke"]
        auth_failures = 30
        history_path = '{}'
        resource_profile = "none"
        {extra}
        "#,
        dir.join("jobs.sqlite").display()
    );
    let env: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    let settings = Settings::from_toml_and_env(&toml_text, &env).unwrap();
    let mock = Arc::new(MockRuntime::new());
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
    Machine {
        app: router(launcher.clone()),
        launcher,
        mock,
        clock,
    }
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let mut request = builder.body(Body::from(body)).unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [203, 0, 113, 10],
            9,
        ))));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()))
    };
    (status, value)
}

async fn push(app: &Router, body: &str) -> (StatusCode, Value) {
    call(
        app,
        "POST",
        "/v1/jobs",
        Some(TOKEN),
        body.as_bytes().to_vec(),
    )
    .await
}

/// An orchestrator: `/poll` gives each queued answer once and then 204,
/// `/manifest` serves one body, `/callback` keeps what it receives.
struct Orchestrator {
    base: String,
    callbacks: Arc<Mutex<Vec<Value>>>,
    poll_bodies: Arc<Mutex<Vec<Value>>>,
}

async fn orchestrator(answers: Vec<String>, manifest: &'static str) -> Orchestrator {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let callbacks = Arc::new(Mutex::new(Vec::new()));
    let poll_bodies = Arc::new(Mutex::new(Vec::new()));
    let queue = Arc::new(Mutex::new(
        answers
            .into_iter()
            .map(|a| a.replace("{BASE}", &base))
            .collect::<std::collections::VecDeque<_>>(),
    ));
    let (seen, bodies) = (callbacks.clone(), poll_bodies.clone());
    let app = Router::new()
        .route(
            "/poll",
            axum::routing::post(move |body: Bytes| {
                let (queue, bodies) = (queue.clone(), bodies.clone());
                async move {
                    bodies
                        .lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                    match queue.lock().unwrap().pop_front() {
                        Some(answer) => (StatusCode::OK, answer),
                        None => (StatusCode::NO_CONTENT, String::new()),
                    }
                }
            }),
        )
        .route(
            "/manifest",
            axum::routing::get(move || async move { manifest }),
        )
        .route(
            "/callback",
            axum::routing::post(move |body: Bytes| {
                let seen = seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                    StatusCode::NO_CONTENT
                }
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Orchestrator {
        base,
        callbacks,
        poll_bodies,
    }
}

async fn callbacks(orchestrator: &Orchestrator, count: usize) -> Vec<Value> {
    for _ in 0..200 {
        if orchestrator.callbacks.lock().unwrap().len() >= count {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let seen = orchestrator.callbacks.lock().unwrap().clone();
    assert_eq!(seen.len(), count, "{seen:?}");
    seen
}

// 1. Valid documented push payloads are accepted.
#[tokio::test]
async fn documented_job_requests_are_accepted_by_a_push() {
    let request = schema("job-request.schema.json");
    let result = schema("job-result.schema.json");
    assert_valid(
        &result,
        &parse(RESULT_EXAMPLE.1, RESULT_EXAMPLE.0),
        RESULT_EXAMPLE.0,
    );
    let plain = machine(4, "", &[]);
    // Only a server that set `robot_files` takes `files`.
    let storage = std::env::temp_dir().join(format!("sar-contract-files-{}", std::process::id()));
    let on = format!(
        "robot_files = true\nrobot_files_dir = '{}'\nmin_free_disk = \"0\"\nmin_free_memory = \"0\"\npull_policy = \"always\"",
        storage.display()
    );
    let server = machine(4, &on, &[("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server")]);
    for (name, text) in JOB_EXAMPLES {
        let body = parse(text, name);
        assert_valid(&request, &body, name);
        let m = if body["files"] == true {
            &server
        } else {
            &plain
        };

        let (status, job) = push(&m.app, text).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{name}: {job}");
        assert_valid(&result, &job, name);
        assert_eq!(job["status"], "running");
        assert_eq!(job["image"], body["image"]);
        assert_eq!(
            job["job_key"],
            body.get("job_key").cloned().unwrap_or(Value::Null)
        );
        assert_eq!(job["started_at"], 1_700_000_000);

        // The job can be read back, with and without its log lines.
        m.launcher.settled().await;
        let id = job["id"].as_str().unwrap();
        for uri in [
            format!("/v1/jobs/{id}"),
            format!("/v1/jobs/{id}?logs=true"),
            format!("/v1/jobs/{id}?logs=all"),
        ] {
            let (status, read) = call(&m.app, "GET", &uri, Some(TOKEN), Vec::new()).await;
            assert_eq!(status, StatusCode::OK);
            assert_valid(&result, &read, &uri);
            assert_eq!(read.get("logs").is_some(), uri.contains("logs="));
            assert_eq!(read.get("logs_from").is_some(), uri.ends_with("all"));
        }

        // The same job_key again: 200, the same job, nothing new starts.
        if body.get("job_key").is_some() {
            let starts = m.mock.start_count().await;
            let (status, again) = push(&m.app, text).await;
            assert_eq!(status, StatusCode::OK, "{name}");
            assert_eq!(again["id"], job["id"]);
            // With what it printed (0.4.11).
            assert!(again["logs"].is_string(), "{again}");
            assert_valid(&result, &again, name);
            assert_eq!(m.mock.start_count().await, starts);
        }
    }
    let started = plain.mock.start_count().await + server.mock.start_count().await;
    assert_eq!(started, JOB_EXAMPLES.len() as u64);

    // null is the same as absent for every optional field but env.
    let nulls = r#"{"image":"alpine","job_key":null,"command":null,"timeout_secs":null,"cpu":null,"memory":null,"shm":null,"callback_url":null}"#;
    assert_valid(&request, &parse(nulls, "nulls"), "nulls");
    assert_eq!(push(&plain.app, nulls).await.0, StatusCode::ACCEPTED);
    let _ = std::fs::remove_dir_all(storage);
}

// 1a. A server repeats a job that has `repeat`: the answers, the list and
// the refusals are the documented ones; anywhere else it is refused.
#[tokio::test]
async fn a_server_repeats_the_example_and_shows_the_repeat_as_documented() {
    let request = schema("job-request.schema.json");
    let result = schema("job-result.schema.json");
    let view = schema("job-result.schema.json#/$defs/repeat");
    let (name, text) = REPEAT_EXAMPLE;
    let body = parse(text, name);
    assert_valid(&request, &body, name);

    let elsewhere = machine(2, "", &[]);
    let (status, refused) = push(&elsewhere.app, text).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

    let m = machine(
        2,
        "pull_policy = \"missing\"",
        &[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_MAX_JOB_MEMORY", "1g"),
            ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
            ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        ],
    );
    let (status, job) = push(&m.app, text).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_valid(&result, &job, name);
    assert_eq!(job["repeat"], body["repeat"]);
    let (status, again) = push(&m.app, text).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_valid(&view, &again, "the repeat of a job_key");
    assert!(again["logs"].is_string(), "{again}");
    assert_eq!(again["id"], job["repeat_id"]);
    let (status, list) = call(&m.app, "GET", "/v1/repeats", Some(TOKEN), Vec::new()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["limit"], 2);
    for item in list["repeats"].as_array().unwrap() {
        assert_valid(&view, item, "GET /v1/repeats");
    }
    assert!(!list.to_string().contains("REPLACE_WITH_QUEUE_TOKEN"));

    for (plan, says) in [
        (json!({"after_secs": 5}), "after_secs"),
        (
            json!({"after_secs": 60, "night_hours": "23-04"}),
            "go together",
        ),
    ] {
        let mut bad = body.clone();
        bad["repeat"] = plan;
        bad["job_key"] = json!("another");
        assert!(!request.is_valid(&bad), "the schema refuses it too: {bad}");
        let (status, refused) = push(&m.app, &bad.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(says),
            "{refused}"
        );
    }
    let mut second = body.clone();
    second["job_key"] = json!("queue-x-copy-2");
    assert_eq!(
        push(&m.app, &second.to_string()).await.0,
        StatusCode::ACCEPTED
    );
    second["job_key"] = json!("queue-x-copy-3");
    let (status, full) = push(&m.app, &second.to_string()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        full,
        json!({"error": "this server already has 2 repeats, one per slot: stop one first",
               "code": "REPEATS_FULL", "reason": "repeats_full", "limit": 2})
    );
    let id = job["repeat_id"].as_str().unwrap();
    // 0.2.63: run now, refused while its run has not ended.
    let (status, busy) = call(
        &m.app,
        "POST",
        &format!("/v1/repeats/{id}/run"),
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert_eq!(busy["code"], "REPEAT_RUNNING");
    let (status, stopped) = call(
        &m.app,
        "DELETE",
        &format!("/v1/repeats/{id}"),
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stopped["stopped"], true);
}

// 1b. A schedule (`repeat.cron`, 0.3.1): the push makes it with no run,
// `201` with the repeat as documented, and the schema and the server
// refuse the same mixtures.
#[tokio::test]
async fn a_server_schedules_the_example_as_documented() {
    let request = schema("job-request.schema.json");
    let view = schema("job-result.schema.json#/$defs/repeat");
    let (name, text) = CRON_EXAMPLE;
    let body = parse(text, name);
    assert_valid(&request, &body, name);
    let m = machine(
        2,
        "pull_policy = \"missing\"",
        &[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_MAX_JOB_MEMORY", "1g"),
            ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
            ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        ],
    );
    let (status, made) = push(&m.app, text).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_valid(&view, &made, name);
    assert_eq!(made["repeat"], body["repeat"]);
    assert_eq!(
        (made["runs"].as_i64(), made["job"].as_str()),
        (Some(0), None)
    );
    assert!(!made.to_string().contains("REPLACE_WITH_QUEUE_TOKEN"));
    let (status, again) = push(&m.app, text).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_valid(&view, &again, "the schedule of a job_key");
    let (_, health) = call(&m.app, "GET", "/health", Some(TOKEN), Vec::new()).await;
    assert_eq!(health["repeats_scheduled"], 1, "{health}");
    assert!(health["utc_offset_secs"].is_i64(), "{health}");

    for (plan, says) in [
        (
            json!({"cron": "0 22 * * 1-5", "after_secs": 60}),
            "not both",
        ),
        (
            json!({"cron": "0 22 * * 1-5", "yield": true}),
            "go with after_secs",
        ),
        (
            json!({"cron": "0 22 * * 1-5", "night_hours": "23-04", "night_after_secs": 600}),
            "go with after_secs",
        ),
        (json!({}), "after_secs or cron"),
    ] {
        let mut bad = body.clone();
        bad["repeat"] = plan;
        bad["job_key"] = json!("another");
        assert!(!request.is_valid(&bad), "the schema refuses it too: {bad}");
        let (status, refused) = push(&m.app, &bad.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert!(
            refused["error"].as_str().unwrap().contains(says),
            "{refused}"
        );
    }
    // A wrong expression: the schema takes any text, the server says why.
    let mut bad = body.clone();
    bad["repeat"] = json!({"cron": "0 22 * *"});
    let (status, refused) = push(&m.app, &bad.to_string()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("five fields"));
}

// 1b2. A repeat made paused starts nothing, and is read whole as the push
// that would make it again (0.4.14); one with no repeat is refused.
#[tokio::test]
async fn a_repeat_is_made_paused_and_read_whole_as_documented() {
    let request = schema("job-request.schema.json");
    let whole = schema("job-result.schema.json#/$defs/repeat-request");
    let example = parse(WHOLE_EXAMPLE.1, WHOLE_EXAMPLE.0);
    assert_valid(&whole, &example, WHOLE_EXAMPLE.0);
    assert_valid(&request, &example["request"], "its request");
    let (name, text) = PAUSED_EXAMPLE;
    let body = parse(text, name);
    assert_valid(&request, &body, name);
    let m = machine(
        2,
        "pull_policy = \"missing\"",
        &[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_MAX_JOB_MEMORY", "1g"),
            ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
            ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        ],
    );
    let get = |path: String| {
        let app = m.app.clone();
        async move { call(&app, "GET", &path, Some(TOKEN), Vec::new()).await }
    };
    for (key, plan) in [
        ("cron", json!({"cron": "0 22 * * 1-5"})),
        ("wait", json!({"after_secs": 120})),
        ("wait-2", json!({"after_secs": 120})),
    ] {
        let mut one = body.clone();
        one["job_key"] = json!(key);
        one["repeat"] = plan;
        let (status, made) = push(&m.app, &one.to_string()).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let view = schema("job-result.schema.json#/$defs/repeat");
        assert_valid(&view, &made, key);
        assert_eq!(
            (&made["state"], &made["runs"]),
            (&json!("paused"), &json!(0))
        );
        let path = format!("/v1/repeats/{}/request", made["id"].as_str().unwrap());
        let (status, read) = get(path).await;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_valid(&whole, &read, "GET /v1/repeats/{id}/request");
        assert_eq!(
            (&read["paused"], &read["paused_until"]),
            (&json!(true), &Value::Null)
        );
        // The push that made it, less the pause.
        one.as_object_mut().unwrap().remove("paused");
        assert_eq!(read["request"], one);
    }
    let (_, running) = get("/v1/jobs?state=running".into()).await;
    assert_eq!(running["jobs"], json!([]), "nothing started");
    let (status, _) = get("/v1/repeats/unknown/request".into()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The limit of one with a wait per slot holds for a paused one too.
    let mut third = body.clone();
    third["job_key"] = json!("wait-3");
    third["repeat"] = json!({"after_secs": 120});
    let (status, refused) = push(&m.app, &third.to_string()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "REPEATS_FULL");
    for bad in [
        json!({"image": "alpine", "paused": true}),
        json!({"image": "alpine", "paused": "yes", "repeat": {"after_secs": 60}}),
    ] {
        assert!(!request.is_valid(&bad), "{bad}");
        let (status, _) = push(&m.app, &bad.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

// 1c. A server's diagnostics of its host answer as documented; a machine
// that is not a server has no such route.
#[tokio::test]
async fn a_servers_diagnostics_answer_as_documented() {
    let view = schema("diagnostics.schema.json");
    let elsewhere = machine(2, "", &[]);
    let (status, _) = call(
        &elsewhere.app,
        "GET",
        "/v1/diagnostics",
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let m = machine(2, "", &[("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server")]);
    let (status, _) = call(&m.app, "GET", "/v1/diagnostics", None, Vec::new()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = call(&m.app, "GET", "/v1/diagnostics", Some(TOKEN), Vec::new()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_valid(&view, &body, "GET /v1/diagnostics");
    assert_eq!(body["supported"], cfg!(target_os = "linux"));
    assert!(!body.to_string().contains(TOKEN));
}

// 1b. A Windows server takes the address of a script on its allowlist as the
// image; it refuses a container image, and a Linux machine the address.
#[tokio::test]
async fn a_windows_server_takes_a_scripts_address_as_the_image() {
    let request = schema("job-request.schema.json");
    let result = schema("job-result.schema.json");
    let (name, text) = SCRIPT_EXAMPLE;
    let body = parse(text, name);
    assert_valid(&request, &body, name);
    let m = machine(
        2,
        "",
        &[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_WORKER_OS", "windows"),
            (
                "SHUTUP_AND_RUN_ALLOWLIST",
                "https://scripts.example.com/rpa/",
            ),
            ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
            ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
            (crate::config::TEST_WINDOWS_EXE, ""),
        ],
    );
    assert!(m.launcher.settings().scripts);
    let (status, job) = push(&m.app, text).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    assert_valid(&result, &job, name);
    assert_eq!(job["image"], body["image"]);
    m.launcher.settled().await;
    assert_eq!(
        m.mock.specs().await[0].command,
        Some(vec!["--day".to_string(), "2026-01-31".to_string()])
    );

    let (status, refused) = push(&m.app, r#"{"image":"alpine"}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let elsewhere = r#"{"image":"https://scripts.example.com/other/x.py"}"#;
    assert_valid(&request, &parse(elsewhere, "elsewhere"), "elsewhere");
    assert_eq!(push(&m.app, elsewhere).await.0, StatusCode::FORBIDDEN);
    let linux = machine(2, "", &[]);
    assert_eq!(push(&linux.app, text).await.0, StatusCode::BAD_REQUEST);
}

// 1c. A Windows server that named a folder of its own takes `local:NAME` too
// (0.3.16); without the key, or on any other machine, nothing does.
#[tokio::test]
async fn a_windows_server_runs_a_script_of_the_folder_it_named() {
    let request = schema("job-request.schema.json");
    let (name, text) = LOCAL_EXAMPLE;
    let body = parse(text, name);
    assert_valid(&request, &body, name);
    let dir = std::env::temp_dir().join(format!("sar-own-scripts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("finance")).unwrap();
    std::fs::write(dir.join("finance/close month.py"), "print(1)").unwrap();
    let env = [
        ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
        ("SHUTUP_AND_RUN_WORKER_OS", "windows"),
        (
            "SHUTUP_AND_RUN_ALLOWLIST",
            "https://scripts.example.com/rpa/",
        ),
        ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
        ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        (crate::config::TEST_WINDOWS_EXE, ""),
    ];
    let off = machine(2, "", &env);
    let (status, refused) = push(&off.app, text).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, answer) = call(&off.app, "GET", "/v1/scripts", Some(TOKEN), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(answer["code"], "LOCAL_SCRIPTS_OFF");
    let ask = json!({"url": "https://scripts.example.com/rpa/x.py"}).to_string();
    let (status, answer) = call(
        &off.app,
        "POST",
        "/v1/scripts/fetch",
        Some(TOKEN),
        ask.into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(answer["code"], "LOCAL_SCRIPTS_OFF");
    let (_, health) = call(&off.app, "GET", "/health", Some(TOKEN), vec![]).await;
    assert_eq!(health["local_scripts"], false);

    let folder = dir.display().to_string();
    let mut with = env.to_vec();
    with.push(("SHUTUP_AND_RUN_LOCAL_SCRIPTS", &folder));
    let m = machine(2, "", &with);
    let (_, health) = call(&m.app, "GET", "/health", Some(TOKEN), vec![]).await;
    assert_eq!(health["local_scripts"], true);
    let (status, _) = call(&m.app, "GET", "/v1/scripts", None, vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, list) = call(&m.app, "GET", "/v1/scripts", Some(TOKEN), vec![]).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["scripts"][0]["image"], body["image"]);
    assert_eq!(list["scripts"][0]["bytes"], 8);
    assert_eq!(list["truncated"], false);

    // Its presence is asked at admission, whatever the pull policy.
    let (status, refused) = push(&m.app, text).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "IMAGE_NOT_PRESENT");
    for bad in ["local:../secret.py", "local:C:/x.py", "local:x.txt"] {
        let text = json!({"image": bad}).to_string();
        assert_eq!(
            push(&m.app, &text).await.0,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    let linux = machine(2, "", &[]);
    assert_eq!(push(&linux.app, text).await.0, StatusCode::BAD_REQUEST);
    std::fs::remove_dir_all(&dir).unwrap();
    let (status, gone) = call(&m.app, "GET", "/v1/scripts", Some(TOKEN), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(gone["code"], "LOCAL_SCRIPTS_MISSING");
}

// 1d. A script put in that folder from an address, any one (0.4.1), and put
// back: never under a job that runs it.
#[tokio::test]
async fn a_script_is_fetched_to_the_folder_and_undone() {
    let version = Arc::new(AtomicU64::new(1));
    let served = version.clone();
    let files = Router::new()
        .route(
            "/rpa/report.py",
            axum::routing::get(move || {
                let n = served.load(Ordering::Relaxed);
                async move { format!("print({n})") }
            }),
        )
        .route(
            "/other/report.py",
            axum::routing::get(|| async { "print(0)" }),
        )
        .route(
            "/blob/report.py",
            axum::routing::get(|| async { "\n<!DOCTYPE html><title>report.py</title>" }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let from = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, files).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("sar-fetched-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("day")).unwrap();
    let (folder, allowed) = (dir.display().to_string(), format!("{from}/rpa/"));
    let env = [
        ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
        ("SHUTUP_AND_RUN_WORKER_OS", "windows"),
        ("SHUTUP_AND_RUN_ALLOWLIST", allowed.as_str()),
        ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
        ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        ("SHUTUP_AND_RUN_LOCAL_SCRIPTS", folder.as_str()),
        (crate::config::TEST_WINDOWS_EXE, ""),
    ];
    let m = machine(2, "", &env);
    let ask = |path: &'static str, body: Value| {
        let app = m.app.clone();
        async move {
            let body = body.to_string().into_bytes();
            call(&app, "POST", path, Some(TOKEN), body).await
        }
    };
    const FETCH: &str = "/v1/scripts/fetch";
    const UNDO: &str = "/v1/scripts/undo";
    let image = "local:day/report.py";
    let url = format!("{from}/rpa/report.py");
    let read = || std::fs::read_to_string(dir.join("day/report.py")).unwrap();

    let (status, done) = ask(FETCH, json!({"url": url, "image": image})).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(
        (&done["image"], &done["changed"]),
        (&json!(image), &json!(true))
    );
    assert_eq!(done["sha256"].as_str().unwrap().len(), 64);
    let (status, none) = ask(UNDO, json!({"image": image})).await;
    assert_eq!(
        (status, &none["code"]),
        (StatusCode::NOT_FOUND, &json!("SCRIPT_NO_PREVIOUS"))
    );
    version.store(2, Ordering::Relaxed);
    assert!(done.get("kept").is_none(), "{done}");
    let (_, over) = ask(FETCH, json!({"url": url, "image": image})).await;
    assert_eq!(over["kept"], "report.py.bak", "{over}");
    assert_eq!(read(), "print(2)");
    let (_, same) = ask(FETCH, json!({"url": url, "image": image})).await;
    assert_eq!(same["changed"], false);
    let (status, _) = ask(UNDO, json!({"image": image})).await;
    assert_eq!((status, read().as_str()), (StatusCode::OK, "print(1)"));
    // Without a name, the address's own.
    let (_, named) = ask(FETCH, json!({"url": url})).await;
    assert_eq!(named["image"], "local:report.py");
    // From off the allowlist, with a query, under a name of its own: the
    // list of addresses is the jobs', not the person's.
    let signed = format!("{from}/other/report.py?sig=a%2Fb");
    let (status, other) = ask(FETCH, json!({"url": signed, "image": "local:Other.py"})).await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(
        std::fs::read_to_string(dir.join("Other.py")).unwrap(),
        "print(0)"
    );

    // Refused, with nothing written.
    let pinned = format!("{url}#sha256={}", "0".repeat(64));
    for (body, status, code) in [
        (
            json!({"url": format!("{from}/blob/report.py")}),
            502,
            "SCRIPT_FETCH_FAILED",
        ),
        (
            json!({"url": format!("{from}/rpa/gone.py")}),
            502,
            "SCRIPT_FETCH_FAILED",
        ),
        (
            json!({"url": pinned, "image": image}),
            502,
            "SCRIPT_FETCH_FAILED",
        ),
        (
            json!({"url": url, "image": "local:none/report.py"}),
            409,
            "SCRIPT_NOT_WRITTEN",
        ),
    ] {
        let (got, refused) = ask(FETCH, body).await;
        assert_eq!(got.as_u16(), status, "{refused}");
        assert_eq!(refused["code"], code);
    }
    for body in [
        json!({"url": url, "image": "local:../report.py"}),
        json!({"url": url, "image": "local:day/report.bat"}),
        json!({"url": url, "image": "day/report.py"}),
        json!({"url": "https://a.example/x?token=1"}),
        json!({"url": "ftp://a.example/x.py"}),
        json!({"url": "https://me:pass@a.example/x.py"}),
        json!({"url": "C:/robos/x.py"}),
        json!({"url": url, "folder": "C:/"}),
        json!({}),
    ] {
        assert_eq!(
            ask(FETCH, body.clone()).await.0,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
    assert_eq!(read(), "print(1)");

    // A job runs it: neither replaced nor put back until it ends.
    m.mock.pull(image, &|_, _| {}).await.unwrap();
    let (status, job) = push(&m.app, &json!({"image": image}).to_string()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{job}");
    m.launcher.settled().await;
    // The list says its newest job, whatever the case of the name.
    let (_, list) = call(&m.app, "GET", "/v1/scripts", Some(TOKEN), vec![]).await;
    let row = |name: &str| {
        let rows = list["scripts"].as_array().unwrap();
        rows.iter().find(|s| s["name"] == name).unwrap().clone()
    };
    assert_eq!(row("day/report.py")["last"]["id"], job["id"], "{list}");
    assert!(row("day/report.py")["last"]["ended_at"].is_null());
    assert!(row("Other.py").get("last").is_none());
    for (path, body) in [
        (FETCH, json!({"url": url, "image": "local:day/REPORT.py"})),
        (UNDO, json!({"image": image})),
    ] {
        let (status, busy) = ask(path, body).await;
        assert_eq!(
            (status, &busy["code"]),
            (StatusCode::CONFLICT, &json!("SCRIPT_IN_USE"))
        );
    }
    assert_eq!(read(), "print(1)");
    let _ = std::fs::remove_dir_all(&dir);
}

// 1e. The files scripts leave, and the machine's restart (0.4.1): both off
// until the machine's own config says otherwise.
#[tokio::test]
async fn a_windows_servers_files_wait_for_its_folder_and_its_restart_can_be_off() {
    let base = std::env::temp_dir().join(format!("sar-outputs-api-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("out");
    std::fs::create_dir_all(dir.join("fiscal")).unwrap();
    let big = vec![b'n'; 200_000];
    std::fs::write(dir.join("fiscal/notas março.csv"), &big).unwrap();
    std::fs::write(base.join("secret.txt"), "no").unwrap();
    let env = [
        ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
        ("SHUTUP_AND_RUN_WORKER_OS", "windows"),
        (
            "SHUTUP_AND_RUN_ALLOWLIST",
            "https://scripts.example.com/rpa/",
        ),
        ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
        ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        (crate::config::TEST_WINDOWS_EXE, ""),
    ];
    const FILE: &str = "/v1/outputs/file?name=fiscal/notas%20mar%C3%A7o.csv";
    let off = machine(2, "remote_restart = false", &env);
    for path in ["/v1/outputs", FILE] {
        let (status, said) = call(&off.app, "GET", path, Some(TOKEN), vec![]).await;
        assert_eq!(
            (status, &said["code"]),
            (StatusCode::NOT_FOUND, &json!("LOCAL_OUTPUTS_OFF"))
        );
    }
    let restart = |app: Router| async move {
        let (status, said) = call(&app, "POST", "/v1/restart", Some(TOKEN), vec![]).await;
        (
            status,
            said["code"].as_str().unwrap_or_default().to_string(),
        )
    };
    assert_eq!(
        restart(off.app.clone()).await,
        (StatusCode::CONFLICT, "RESTART_OFF".into())
    );
    let (_, health) = call(&off.app, "GET", "/health", Some(TOKEN), vec![]).await;
    assert_eq!(
        (&health["local_outputs"], &health["remote_restart"]),
        (&json!(false), &json!(false))
    );

    // On by itself since 1.4.0.
    let text = format!("local_outputs = '{}'", dir.display());
    let on = machine(2, &text, &env);
    for path in ["/v1/outputs", FILE] {
        let (status, _) = call(&on.app, "GET", path, None, vec![]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (_, found) = call(&on.app, "GET", "/v1/outputs", Some(TOKEN), vec![]).await;
    assert_eq!(
        found["files"][0]["name"], "fiscal/notas março.csv",
        "{found}"
    );
    assert_eq!(found["files"][0]["bytes"], big.len());
    let request = axum::http::Request::builder()
        .uri(FILE)
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let given = tower::ServiceExt::oneshot(on.app.clone(), request)
        .await
        .unwrap();
    assert_eq!(given.headers()["content-disposition"], "attachment");
    assert_eq!(given.headers()["x-content-type-options"], "nosniff");
    let got = axum::body::to_bytes(given.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(got == big, "{} bytes", got.len());
    for name in [
        "../secret.txt",
        "..%2Fsecret.txt",
        "fiscal",
        "none.csv",
        "C:/x",
    ] {
        let path = format!("/v1/outputs/file?name={name}");
        let (status, said) = call(&on.app, "GET", &path, Some(TOKEN), vec![]).await;
        assert_eq!(
            (status, &said["code"]),
            (StatusCode::NOT_FOUND, &json!("OUTPUT_NOT_FOUND")),
            "{name}"
        );
    }
    // A machine that would wait for a person to sign in is not restarted,
    // nor one that does not say (this one is not Windows).
    if crate::ready::read().autologon != Some(true) {
        assert_eq!(
            restart(on.app.clone()).await,
            (StatusCode::CONFLICT, "WINDOWS_NO_AUTOLOGON".into())
        );
    }
    std::fs::remove_dir_all(&base).unwrap();
}

// 2. Invalid payloads are rejected, with the documented body.
#[tokio::test]
async fn invalid_job_requests_are_rejected() {
    let request = schema("job-request.schema.json");
    let m = machine(4, "max_timeout_secs = 3600", &[]);
    let long = format!(
        r#"{{"image":"alpine","command":[{}]}}"#,
        vec![r#""a""#; 33].join(",")
    );
    let not_a_size =
        r#"memory is not a size: write "2g", "1.7g" or "512m", or a whole number of bytes"#;
    let shm_not_a_size = &not_a_size.replace("memory", "shm");
    // (body, the error the runner answers with)
    let cases: Vec<(&str, &str)> = vec![
        (r#"{}"#, "invalid JSON"),
        (r#"[]"#, "invalid JSON"),
        (r#""alpine""#, "invalid JSON"),
        (r#"{"image":42}"#, "invalid JSON"),
        // Fields that do not exist, and never will: the request cannot widen
        // what the container may touch.
        (
            r#"{"image":"alpine","volumes":["/:/host"]}"#,
            "invalid JSON",
        ),
        (r#"{"image":"alpine","mounts":[]}"#, "invalid JSON"),
        (r#"{"image":"alpine","ports":["80:80"]}"#, "invalid JSON"),
        (r#"{"image":"alpine","privileged":true}"#, "invalid JSON"),
        (
            r#"{"image":"alpine","cap_add":["SYS_ADMIN"]}"#,
            "invalid JSON",
        ),
        (
            r#"{"image":"alpine","network_mode":"host"}"#,
            "invalid JSON",
        ),
        (r#"{"image":"alpine","schema_version":1}"#, "invalid JSON"),
        (
            r#"{"image":"alpine","manifest_url":"https://example.com/m.json"}"#,
            "invalid JSON",
        ),
        (
            r#"{"image":"alpine","task":{"image":"alpine"}}"#,
            "invalid JSON",
        ),
        (r#"{"image":"alpine","env":null}"#, "invalid JSON"),
        (r#"{"image":"alpine","env":{"A":1}}"#, "invalid JSON"),
        (r#"{"image":"alpine","env":["A=1"]}"#, "invalid JSON"),
        (r#"{"image":"alpine","timeout_secs":"60"}"#, "invalid JSON"),
        (r#"{"image":"alpine","timeout_secs":-1}"#, "invalid JSON"),
        (r#"{"image":"alpine","timeout_secs":1.5}"#, "invalid JSON"),
        (r#"{"image":"alpine","command":"sleep 1"}"#, "invalid JSON"),
        (r#"{"image":"alpine","cpu":"2"}"#, "invalid JSON"),
        (r#"{"image":"alpine","memory":0}"#, not_a_size),
        (r#"{"image":"alpine","memory":1.5}"#, not_a_size),
        (r#"{"image":"alpine","memory":"lots"}"#, not_a_size),
        (r#"{"image":"alpine","shm":"-1m"}"#, shm_not_a_size),
        (r#"{"image":"alpine","job_key":7}"#, "invalid JSON"),
        (r#"{"image":""}"#, "invalid image name"),
        (r#"{"image":"Alpine"}"#, "invalid image name"),
        (r#"{"image":"alpine latest"}"#, "invalid image name"),
        (r#"{"image":"ghcr.io/you/../worker"}"#, "invalid image name"),
        (r#"{"image":"-alpine"}"#, "invalid image name"),
        (r#"{"image":"alpine:"}"#, "invalid image name"),
        (
            r#"{"image":"alpine","timeout_secs":0}"#,
            "timeout_secs must be greater than zero",
        ),
        (
            r#"{"image":"alpine","env":{"1A":"x"}}"#,
            "invalid environment variable: 1A",
        ),
        (
            r#"{"image":"alpine","env":{"A-B":"x"}}"#,
            "invalid environment variable: A-B",
        ),
        (
            r#"{"image":"alpine","command":[""]}"#,
            "invalid command argument",
        ),
        (long.as_str(), "command accepts at most 32 arguments"),
        (
            r#"{"image":"alpine","job_key":"has space"}"#,
            "job_key must be 1-200 characters of letters, digits, '.', '_', ':' or '-'",
        ),
        (
            r#"{"image":"alpine","job_key":""}"#,
            "job_key must be 1-200 characters of letters, digits, '.', '_', ':' or '-'",
        ),
        (
            r#"{"image":"alpine","callback_url":"ftp://example.com/x"}"#,
            "callback_url must be http or https",
        ),
        (
            r#"{"image":"alpine","callback_url":"/webhook/done"}"#,
            "callback_url is invalid",
        ),
        (
            r#"{"image":"alpine","cpu":0}"#,
            "cpu must be a number between 0 and 128",
        ),
        (
            r#"{"image":"alpine","cpu":129}"#,
            "cpu must be a number between 0 and 128",
        ),
    ];
    for (body, error) in &cases {
        let (status, answer) = push(&m.app, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            answer,
            json!({ "error": error, "reason": "bad_request" }),
            "{body}"
        );
        assert!(
            !request.is_valid(&parse(body, body)),
            "the schema accepts {body}"
        );
    }
    let (status, answer) = push(&m.app, "not json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        json!({"error": "invalid JSON", "reason": "bad_request"})
    );

    // Valid by the schema, and too little to start anything (0.4.13).
    for (memory, meant) in [
        (r#""2""#, r#"did you mean "2g"?"#),
        ("2", r#"did you mean "2g"?"#),
        (r#""1,7""#, r#"did you mean "1.7g"?"#),
        // 6 MiB, Docker's least; 1 MiB on a Windows server.
        (r#""512k""#, "MiB a job needs. A size"),
    ] {
        let body = format!(r#"{{"image":"alpine","memory":{memory}}}"#);
        assert!(request.is_valid(&parse(&body, &body)), "{body}");
        let (status, answer) = push(&m.app, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            answer["error"].as_str().unwrap().contains(meant),
            "{answer}"
        );
    }

    // Valid by the schema, refused by this machine: limits that are its config.
    let above = r#"{"image":"alpine","timeout_secs":3601}"#;
    assert!(request.is_valid(&parse(above, above)));
    let (status, answer) = push(&m.app, above).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer,
        json!({"error": "timeout_secs 3601 is above the maximum 3600", "reason": "bad_request"})
    );
    let other = r#"{"image":"ghcr.io/someone/else"}"#;
    assert!(request.is_valid(&parse(other, other)));
    let (status, answer) = push(&m.app, other).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        answer,
        json!({"error": "image is not allowlisted", "reason": "not_allowlisted"})
    );

    assert_eq!(m.mock.start_count().await, 0);
    assert!(m.mock.pulls().await.is_empty());
}

// The other answers of POST /v1/jobs, with the bodies the document prints.
#[tokio::test]
async fn push_refusals_have_the_documented_status_and_body() {
    const JOB: &str = r#"{"image":"alpine","command":["sleep","30"]}"#;
    let m = machine(1, "", &[]);

    for token in [None, Some("wrong-token-value")] {
        let (status, body) = call(&m.app, "POST", "/v1/jobs", token, JOB.into()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, json!({"error": "unauthorized"}));
    }

    // Over 64 KiB is refused before it is parsed.
    let big = format!(
        r#"{{"image":"alpine","env":{{"A":"{}"}}}}"#,
        "x".repeat(70_000)
    );
    let (status, _) = push(&m.app, &big).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    assert_eq!(push(&m.app, JOB).await.0, StatusCode::ACCEPTED);
    let (status, body) = push(&m.app, JOB).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body,
        json!({"error": "no free slots", "reason": "no_slots", "slots_total": 1, "slots_used": 1, "slots_free": 0})
    );
    m.launcher.settled().await;

    let (status, body) = call(
        &m.app,
        "POST",
        "/v1/drain",
        Some(TOKEN),
        br#"{"draining":true}"#.to_vec(),
    )
    .await;
    assert_eq!((status, body), (StatusCode::OK, json!({"draining": true})));
    let (status, body) = push(&m.app, JOB).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error": "draining", "reason": "draining", "draining": true})
    );
    // Drain is checked before job_key: a draining machine answers 503 even
    // for a key it already holds. Documented as a limit, pinned here.
    let held = r#"{"image":"alpine","job_key":"held"}"#;
    let (status, _) = push(&m.app, held).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    call(
        &m.app,
        "POST",
        "/v1/drain",
        Some(TOKEN),
        br#"{"draining":false}"#.to_vec(),
    )
    .await;
    m.launcher
        .on_exit(&m.launcher.last_job().unwrap().unwrap().id, 0)
        .await;
    assert_eq!(push(&m.app, held).await.0, StatusCode::ACCEPTED);
    m.launcher.settled().await;

    // A machine short of memory or disk: 503, nothing stored, safe elsewhere.
    for (resource, extra) in [
        ("memory", "min_free_memory = \"4000000g\""),
        ("disk", "min_free_disk = \"4000000g\""),
    ] {
        // The readings come from /proc/meminfo and statvfs.
        if !cfg!(target_os = "linux") {
            continue;
        }
        let m = machine(1, extra, &[]);
        let (status, body) = push(&m.app, held).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], "insufficient resources");
        assert_eq!(body["resource"], resource);
        assert_eq!(body["needed_bytes"], 4_000_000u64 << 30);
        assert!(body["free_bytes"].as_u64().unwrap() < 4_000_000u64 << 30);
        assert_eq!(body["reason"], format!("low_{resource}"));
        assert_eq!(body.as_object().unwrap().len(), 5);
        assert_eq!(m.launcher.counts().unwrap().started, 0);
    }

    // A job that asks for more than the machine gives one job: 400, with the limit.
    let limited = machine(1, "max_job_cpus = \"1\"\nmax_job_memory = \"2g\"", &[]);
    let (status, body) = push(&limited.app, r#"{"image":"alpine","cpu":2}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "cpu 2 is above this machine's limit of 1 per job", "reason": "bad_request"})
    );
    let (status, body) = push(&limited.app, r#"{"image":"alpine","memory":"3g"}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "memory 3221225472 is above this machine's limit of 2147483648 bytes per job", "reason": "bad_request"})
    );
    // The full example asks for less than that and still starts.
    let (name, text) = example!("job-request.full.json");
    let _ = name;
    assert_eq!(push(&limited.app, text).await.0, StatusCode::ACCEPTED);
    limited.launcher.settled().await;
    call(
        &m.app,
        "POST",
        "/v1/drain",
        Some(TOKEN),
        br#"{"draining":true}"#.to_vec(),
    )
    .await;
    assert_eq!(push(&m.app, held).await.0, StatusCode::SERVICE_UNAVAILABLE);
    call(
        &m.app,
        "POST",
        "/v1/drain",
        Some(TOKEN),
        br#"{"draining":false}"#.to_vec(),
    )
    .await;
    assert_eq!(push(&m.app, held).await.0, StatusCode::OK);
    m.launcher
        .on_exit(&m.launcher.last_job().unwrap().unwrap().id, 0)
        .await;

    m.mock.fail_lists(true).await;
    let (status, body) = push(&m.app, JOB).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        body,
        json!({"error": "docker is unavailable", "reason": "unavailable"})
    );
    m.mock.fail_lists(false).await;

    let (status, body) = call(
        &m.app,
        "GET",
        "/v1/jobs/00000000000000000000000000000000",
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"id": "00000000000000000000000000000000", "status": "not_found"})
    );
}

// 3 and 4. Poll answers: every documented form, and every empty one.
#[test]
fn poll_answers_parse_as_documented() {
    let answer = schema("worker-poll-response.schema.json");
    #[derive(Debug, PartialEq)]
    enum Kind {
        Nothing,
        Task,
        Manifest,
        Rejected,
    }
    let kind = |body: &str| match answer_from_body(body.as_bytes(), true) {
        Ok(Answer::Nothing) => Kind::Nothing,
        Ok(Answer::Task(_)) => Kind::Task,
        Ok(Answer::Manifest(_)) => Kind::Manifest,
        Err(_) => Kind::Rejected,
    };

    // A 200 with no body, or only whitespace, is nothing to do. So is a 204,
    // which never reaches the parser.
    for body in ["", " ", "\n", " \r\n\t "] {
        assert_eq!(kind(body), Kind::Nothing, "{body:?}");
    }

    let job = JOB_EXAMPLES[1].1;
    let wrapped = format!(r#"{{"task":{job}}}"#);
    let cases: Vec<(&str, Kind)> = vec![
        ("null", Kind::Nothing),
        ("{}", Kind::Nothing),
        (r#"{"task":null}"#, Kind::Nothing),
        (r#"{"manifest_url":null}"#, Kind::Nothing),
        (POLL_ANSWER_EXAMPLES[0].1, Kind::Task),
        (POLL_ANSWER_EXAMPLES[1].1, Kind::Task),
        (POLL_ANSWER_EXAMPLES[2].1, Kind::Manifest),
        (job, Kind::Task),
        (wrapped.as_str(), Kind::Task),
        (
            r#"{"manifest_url":"http://127.0.0.1:8080/m/1.json?sig=a@b"}"#,
            Kind::Manifest,
        ),
        // Everything else is dropped by the worker.
        ("[]", Kind::Rejected),
        ("false", Kind::Rejected),
        ("0", Kind::Rejected),
        (r#""ghcr.io/you/worker""#, Kind::Rejected),
        (r#"{"task":[]}"#, Kind::Rejected),
        (r#"{"task":{}}"#, Kind::Rejected),
        (r#"{"tasks":[{"image":"alpine"}]}"#, Kind::Rejected),
        (
            r#"{"task":{"image":"alpine"},"lease":"abc"}"#,
            Kind::Rejected,
        ),
        (
            r#"{"task":{"image":"alpine","volumes":["/:/host"]}}"#,
            Kind::Rejected,
        ),
        (r#"{"image":"alpine","privileged":true}"#, Kind::Rejected),
        (
            r#"{"manifest_url":"https://example.com/m.json","task":{"image":"alpine"}}"#,
            Kind::Rejected,
        ),
        (
            r#"{"manifest_url":"https://example.com/m.json","sha256":"00"}"#,
            Kind::Rejected,
        ),
        (
            r#"{"manifest_url":"ftp://example.com/m.json"}"#,
            Kind::Rejected,
        ),
        (
            r#"{"manifest_url":"https://user:secret@example.com/m.json"}"#,
            Kind::Rejected,
        ),
        (r#"{"manifest_url":"/manifests/1.json"}"#, Kind::Rejected),
        (r#"{"manifest_url":42}"#, Kind::Rejected),
        (
            r#"{"manifest_url":["https://example.com/m.json"]}"#,
            Kind::Rejected,
        ),
    ];
    for (body, expected) in &cases {
        assert_eq!(kind(body), *expected, "{body}");
        assert_eq!(
            answer.is_valid(&parse(body, body)),
            *expected != Kind::Rejected,
            "schema and runner disagree on {body}"
        );
    }
    assert_eq!(kind("not json"), Kind::Rejected);

    // The task inside an answer is the JobRequest of a push, field for field.
    let Ok(Answer::Task(task)) = answer_from_body(wrapped.as_bytes(), true) else {
        panic!("task");
    };
    let pushed = crate::api::launch_request_from_slice(job.as_bytes()).unwrap();
    assert_eq!(task.env, pushed.env);
    assert_eq!(
        (
            &task.image,
            &task.job_key,
            &task.command,
            &task.callback_url
        ),
        (
            &pushed.image,
            &pushed.job_key,
            &pushed.command,
            &pushed.callback_url
        )
    );
    assert_eq!(
        (
            task.timeout_secs,
            task.cpu,
            task.memory_bytes,
            task.shm_bytes
        ),
        (
            pushed.timeout_secs,
            pushed.cpu,
            pushed.memory_bytes,
            pushed.shm_bytes
        )
    );
    assert_eq!(task.memory_bytes, Some(2 * 1024 * 1024 * 1024));
    assert_eq!(
        task.env["SCRIPT_URL"],
        "https://scripts.example.com/protocolar.py"
    );
}

// `internet on --discover`: what the PC sends and what it takes are what
// the schemas say.
#[test]
fn the_internet_discovery_matches_its_schemas() {
    let request = schema("internet-discovery-request.schema.json");
    let example = example!("internet-discovery-request.json");
    assert_valid(&request, &parse(example.1, example.0), example.0);
    let body = crate::internet::discovery_body();
    assert_valid(&request, &body, "discovery body");
    assert_eq!(body["lend"], "internet");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));

    let response = schema("internet-discovery-response.schema.json");
    let example = example!("internet-discovery-response.json");
    assert_valid(&response, &parse(example.1, example.0), example.0);
    let found = crate::internet::parse_discovery(example.1.as_bytes()).expect(example.0);
    assert_eq!(found.relay, "relay.example.com:7000");
    assert!(found.tls);
    assert_eq!(found.pin, None);
    assert_eq!(found.token.as_deref(), Some("example-relay-token-123"));
    assert_eq!(
        found.login,
        Some((
            "pc-desk-07".to_string(),
            "example-password-0123".to_string()
        ))
    );
    // The relay alone is enough; what the schema refuses, the PC refuses.
    let pinned = json!({"relay": "relay.example.com:7000", "tls": true, "pin": "AB".repeat(32)});
    assert_valid(&response, &pinned, "a pinned relay");
    assert!(crate::internet::parse_discovery(pinned.to_string().as_bytes()).is_ok());
    let bare = json!({"relay": "relay.example.com:7000"});
    assert_valid(&response, &bare, "relay only");
    assert!(crate::internet::parse_discovery(bare.to_string().as_bytes()).is_ok());
    for bad in [
        json!({}),
        json!({"relay": "no-port"}),
        json!({"relay": "r.example.com:7000", "token": "short"}),
        json!({"relay": "r.example.com:7000", "login": "pc:short-password"}),
        json!({"relay": "r.example.com:7000", "pin": "AB".repeat(32)}),
        json!({"relay": "r.example.com:7000", "tls": true, "pin": "AB"}),
        json!({"relay": "r.example.com:7000", "tls": "yes"}),
    ] {
        assert!(!response.is_valid(&bad), "{bad}");
        let e = crate::internet::parse_discovery(bad.to_string().as_bytes()).unwrap_err();
        assert!(!e.contains("short-password"), "{e}");
    }
}

// The poll request: what the worker sends is what the schema says.
#[test]
fn the_poll_request_matches_its_schema() {
    let request = schema("worker-poll-request.schema.json");
    assert_valid(
        &request,
        &parse(POLL_REQUEST_EXAMPLE.1, POLL_REQUEST_EXAMPLE.0),
        POLL_REQUEST_EXAMPLE.0,
    );
    let linux = machine(3, "", &[]);
    let windows = machine(
        1,
        "worker_name = \"DESK-07\"\nworker_os = \"windows\"\npoll_url = \"https://n8n.example.com/webhook/n3-worker-poll\"",
        &[],
    );
    for (m, free) in [(&linux, 3), (&linux, 1), (&windows, 1)] {
        let body = poll_body(m.launcher.settings(), free);
        assert_valid(&request, &body, "poll body");
        assert_eq!(body["free_slots"], free);
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    }
    let body = poll_body(windows.launcher.settings(), 1);
    assert_eq!(
        (&body["worker"], &body["os"]),
        (&json!("DESK-07"), &json!("windows"))
    );
    // Not in the body, by decision: an address, a token, the config, the history.
    for key in [
        "ip",
        "address",
        "token",
        "poll_token",
        "allowlist",
        "jobs",
        "job_keys",
    ] {
        let mut more = body.clone();
        more[key] = json!("x");
        assert!(!request.is_valid(&more), "{key}");
    }
}

// 5 and 6. A manifest is one JobRequest, and never another manifest.
#[tokio::test]
async fn a_manifest_is_a_job_request_and_cannot_nest() {
    let manifest = schema("manifest.schema.json");
    let (name, text) = MANIFEST_EXAMPLE;
    assert_valid(&manifest, &parse(text, name), name);
    let wrapped = format!(r#"{{"task":{text}}}"#);
    for body in [text, wrapped.as_str(), JOB_EXAMPLES[0].1, JOB_EXAMPLES[1].1] {
        assert!(manifest.is_valid(&parse(body, body)), "{body}");
        assert!(
            matches!(
                answer_from_body(body.as_bytes(), false),
                Ok(Answer::Task(_))
            ),
            "{body}"
        );
    }
    // Nested, and the forms that mean "nothing" in a poll answer: no task.
    for body in [
        r#"{"manifest_url":"https://example.com/manifests/next.json"}"#,
        r#"{"manifest_url":null}"#,
        r#"{"task":{"manifest_url":"https://example.com/manifests/next.json"}}"#,
        r#"{"task":null}"#,
        "{}",
        "null",
        r#"[{"image":"alpine"}]"#,
        r#"{"image":"alpine","volumes":["/:/host"]}"#,
    ] {
        assert!(
            !manifest.is_valid(&parse(body, body)),
            "the schema accepts {body}"
        );
        assert!(
            !matches!(
                answer_from_body(body.as_bytes(), false),
                Ok(Answer::Task(_))
            ),
            "{body}"
        );
    }
    assert_eq!(
        answer_from_body(
            br#"{"manifest_url":"https://example.com/next.json"}"#,
            false
        )
        .unwrap_err(),
        "a manifest cannot point at another manifest"
    );

    // Over HTTP: the documented manifest starts a job; a nested one starts nothing.
    let good = orchestrator(
        vec![r#"{"manifest_url":"{BASE}/manifest"}"#.into()],
        MANIFEST_EXAMPLE.1,
    )
    .await;
    let m = machine(1, &format!("poll_url = \"{}/poll\"", good.base), &[]);
    assert_eq!(
        poll_once(&m.launcher, &client().unwrap()).await.unwrap(),
        PollOutcome::Started
    );
    m.launcher.settled().await;
    assert_eq!(
        m.mock.pulls().await,
        ["ghcr.io/nailtongomes/shutup-and-run-smoke"]
    );

    let nested = orchestrator(
        vec![r#"{"manifest_url":"{BASE}/manifest"}"#.into()],
        r#"{"manifest_url":"https://example.com/manifests/next.json"}"#,
    )
    .await;
    let m = machine(1, &format!("poll_url = \"{}/poll\"", nested.base), &[]);
    assert_eq!(
        poll_once(&m.launcher, &client().unwrap()).await.unwrap(),
        PollOutcome::Rejected
    );
    assert!(m.mock.pulls().await.is_empty());
    assert!(m.launcher.last_job().unwrap().is_none());
}

// 7. Callbacks conform to the schema, whichever way the job ended.
#[tokio::test]
async fn callbacks_match_the_schema_for_every_way_a_job_ends() {
    let callback = schema("job-result.schema.json#/$defs/callback");
    let result = schema("job-result.schema.json");
    for (name, text) in CALLBACK_EXAMPLES {
        assert_valid(&callback, &parse(text, name), name);
    }
    // A job that is still running is a JobResult and not a callback.
    let running = parse(RESULT_EXAMPLE.1, RESULT_EXAMPLE.0);
    assert!(result.is_valid(&running) && !callback.is_valid(&running));

    // The whole pull cycle: poll, task, container, end, callback.
    let task = |key: &str, timeout: u64| {
        format!(
            r#"{{"task":{{"image":"alpine","job_key":"{key}","timeout_secs":{timeout},"callback_url":"{{BASE}}/callback"}}}}"#
        )
    };
    let o = orchestrator(
        vec![task("ends-0", 60), task("hangs", 60), task("no-image", 60)],
        "",
    )
    .await;
    let m = machine(1, &format!("poll_url = \"{}/poll\"", o.base), &[]);
    let http = client().unwrap();

    // Exits by itself.
    assert_eq!(
        poll_once(&m.launcher, &http).await.unwrap(),
        PollOutcome::Started
    );
    m.launcher.settled().await;
    let id = m.launcher.last_job().unwrap().unwrap().id;
    m.clock.set(1_700_000_005);
    m.launcher.on_exit(&id, 0).await;
    // Killed at its timeout.
    assert_eq!(
        poll_once(&m.launcher, &http).await.unwrap(),
        PollOutcome::Started
    );
    m.launcher.settled().await;
    m.clock.set(1_700_000_005 + 60);
    assert_eq!(m.launcher.reap_once().await.unwrap().len(), 1);
    // Never started.
    m.mock.fail_start(true).await;
    assert_eq!(
        poll_once(&m.launcher, &http).await.unwrap(),
        PollOutcome::Started
    );
    m.launcher.settled().await;

    let seen = callbacks(&o, 3).await;
    let by_key = |key: &str| seen.iter().find(|c| c["job_key"] == key).unwrap().clone();
    for body in &seen {
        assert_valid(&callback, body, "callback");
        assert_valid(&result, body, "callback as a JobResult");
        assert_eq!(body["image"], "alpine");
    }
    let ended = by_key("ends-0");
    assert_eq!(ended["id"], id.as_str());
    assert_eq!(
        (&ended["reason"], &ended["exit_code"]),
        (&json!("exited"), &json!(0))
    );
    assert_eq!(ended["duration_secs"], 5);
    let killed = by_key("hangs");
    assert_eq!(
        (&killed["reason"], &killed["exit_code"]),
        (&json!("timeout_kill"), &json!(137))
    );
    let failed = by_key("no-image");
    assert_eq!(
        (&failed["reason"], &failed["exit_code"]),
        (&json!("start_failed"), &Value::Null)
    );

    // What is sent is the stored job, and the stored job reads back the same.
    let (status, read) = call(
        &m.app,
        "GET",
        &format!("/v1/jobs/{id}"),
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read, ended);
    assert_eq!(
        callback_body(&m.launcher.job(&id, false).await.unwrap().unwrap()),
        ended
    );

    // Every poll that was sent matches the request schema.
    let request = schema("worker-poll-request.schema.json");
    let polls = o.poll_bodies.lock().unwrap().clone();
    assert_eq!(polls.len(), 3);
    for body in &polls {
        assert_valid(&request, body, "poll body over HTTP");
    }
}

// 8. What an orchestrator written against an earlier release relies on.
#[tokio::test]
async fn the_existing_surface_did_not_move() {
    let m = machine(2, "", &[]);

    // No version field was added to a request, and none is accepted.
    for (_, text) in SCHEMAS {
        assert!(!text.contains("schema_version"));
    }

    // job_key: local, kept after a failed start, and the first request wins.
    m.mock.fail_start(true).await;
    let first = r#"{"image":"alpine","job_key":"attempt-1"}"#;
    let (status, job) = push(&m.app, first).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    m.launcher.settled().await;
    m.mock.fail_start(false).await;
    let (status, again) = push(
        &m.app,
        r#"{"image":"ghcr.io/you/worker","job_key":"attempt-1","timeout_secs":5}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["id"], job["id"]);
    assert_eq!(
        (&again["image"], &again["reason"]),
        (&json!("alpine"), &json!("start_failed"))
    );
    assert_eq!(m.mock.start_count().await, 0);
    // A new attempt is a new key.
    let (status, retry) = push(&m.app, r#"{"image":"alpine","job_key":"attempt-2"}"#).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_ne!(retry["id"], job["id"]);
    m.launcher.settled().await;
    // Another machine has never heard of the key.
    let other = machine(1, "", &[]);
    assert_eq!(push(&other.app, first).await.0, StatusCode::ACCEPTED);
    other.launcher.settled().await;

    // The key is free again only when the row has left the history.
    m.clock.set(1_700_000_000 + 31 * 86_400);
    m.launcher.purge_once().unwrap();
    assert_eq!(push(&m.app, first).await.0, StatusCode::ACCEPTED);
    m.launcher.settled().await;

    // The routes, and the keys of what they answer.
    let (status, health) = call(&m.app, "GET", "/health", Some(TOKEN), Vec::new()).await;
    assert_eq!(status, StatusCode::OK);
    let mut keys: Vec<&str> = health
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "draining",
            "machine",
            "mode",
            "slots_free",
            "slots_total",
            "slots_used",
            "status",
            "version"
        ]
    );
    let mut keys: Vec<&str> = job
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "duration_secs",
            "ended_at",
            "exit_code",
            "id",
            "image",
            "job_key",
            "reason",
            "started_at",
            "status"
        ]
    );
    // `GET /v1/jobs` and `DELETE /v1/jobs/{id}` exist since 0.2.34.
    for (method, uri) in [
        ("PATCH", "/v1/jobs/abc"),
        ("DELETE", "/v1/jobs"),
        ("PUT", "/v1/jobs"),
    ] {
        let (status, _) = call(&m.app, method, uri, Some(TOKEN), Vec::new()).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {uri}");
    }
    for uri in ["/v1/register", "/v1/workers", "/v2/jobs"] {
        let (status, _) = call(&m.app, "POST", uri, Some(TOKEN), b"{}".to_vec()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

/// `job validate` and a push give the same verdict on every documented
/// request and on the bodies the API refuses, and validating stores nothing.
#[tokio::test]
async fn job_validate_agrees_with_a_push_and_changes_nothing() {
    use crate::launcher::JobSource;
    let mut bodies: Vec<String> = vec![
        example!("job-request.minimal.json").1.to_string(),
        example!("job-request.full.json").1.to_string(),
    ];
    for bad in [
        r#"{"image":"alpine","volumes":["/:/host"]}"#,
        r#"{"image":"alpine","privileged":true}"#,
        r#"{"image":"alpine","binds":["/etc:/etc"]}"#,
        r#"{"env":{}}"#,
        r#"{"image":"docker.io/evil/image"}"#,
        r#"{"image":"alpine","timeout_secs":0}"#,
        r#"{"image":"alpine","timeout_secs":999999999}"#,
        r#"{"image":"alpine","cpu":2}"#,
        r#"{"image":"alpine","memory":"64g"}"#,
        r#"{"image":"alpine","job_key":"has space"}"#,
        r#"{"image":"alpine","callback_url":"ftp://x"}"#,
        r#"{"image":"alpine","env":{"1BAD":"x"}}"#,
        "not json",
        r#"{"image":"alpine","cpu":0.5,"memory":"256m","job_key":"ok-1"}"#,
    ] {
        bodies.push(bad.to_string());
    }
    for body in bodies {
        // A fresh machine each time, so a job_key or a full slot does not decide.
        let m = machine(1, "max_job_cpus = \"1\"\nmax_job_memory = \"2g\"", &[]);
        let verdict =
            crate::devx::job_validate(body.as_bytes(), m.launcher.settings(), JobSource::Push);
        assert_eq!(m.launcher.counts().unwrap().started, 0, "{body}");
        assert_eq!(m.mock.pulls().await.len(), 0, "{body}");
        assert_eq!(m.launcher.slots().await.unwrap().used, 0, "{body}");
        let (status, answer) = push(&m.app, &body).await;
        m.launcher.settled().await;
        assert_eq!(
            verdict.code == 0,
            status == StatusCode::ACCEPTED,
            "{body}: validate says {} and the API says {status}",
            verdict.json
        );
        match status {
            StatusCode::ACCEPTED => {
                assert_eq!(verdict.json["code"], "JOB_VALID");
                assert_eq!(verdict.json["runtime"]["checked"], false);
            }
            StatusCode::FORBIDDEN => assert_eq!(verdict.json["code"], "JOB_IMAGE_NOT_ALLOWED"),
            _ => {
                assert_eq!(verdict.code, crate::cli::EXIT_INVALID);
                // The same words the API uses.
                assert_eq!(verdict.json["error"], answer["error"], "{body}");
            }
        }
    }
    // A polled task is held to what a polled task is held to.
    let m = machine(
        1,
        "poll_url = \"http://127.0.0.1:9/p\"\npoll_any_image = true",
        &[],
    );
    let other = br#"{"image":"docker.io/other/image"}"#;
    assert_eq!(
        crate::devx::job_validate(other, m.launcher.settings(), JobSource::Poll).code,
        0
    );
    assert_ne!(
        crate::devx::job_validate(other, m.launcher.settings(), JobSource::Push).code,
        0
    );
}

/// config.json: the schema lists exactly the keys the service knows, and
/// what the service writes and accepts validates against it.
#[test]
fn the_config_schema_matches_the_keys_and_the_validation() {
    use crate::config::{self, Settings};
    let validator = schema("worker-config.schema.json");
    let (name, text) = SCHEMAS.last().unwrap();
    let published = parse(text, name);
    let mut in_schema: Vec<&str> = published["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut in_code: Vec<&str> = config::KEYS.iter().map(|k| k.name).collect();
    in_schema.sort_unstable();
    in_code.sort_unstable();
    assert_eq!(in_schema, in_code);

    let (name, text) = example!("worker-config.json");
    let example = parse(text, name);
    assert_valid(&validator, &example, name);
    Settings::from_json_map(example.as_object().unwrap()).unwrap();

    let defaults = Value::Object(config::default_map());
    assert_valid(&validator, &defaults, "the factory defaults");

    // Refused by the schema and by the service alike.
    for (key, bad) in [
        ("max_slots", json!(0)),
        ("max_slots", json!("2")),
        ("poll_interval_secs", json!(0)),
        ("token", json!("short")),
        ("allowlist", json!("alpine")),
        ("no_such_key", json!(true)),
        ("certificate_enabled", json!("yes")),
        ("certificate_enabled", json!(true)),
        ("certificate_name", json!(7)),
        ("resource_profile", json!("gaming-pc")),
        ("max_job_cpus", json!(1)),
        ("max_job_cpus", json!("many")),
        ("max_job_memory", json!("lots")),
        ("min_free_memory", json!(2)),
        ("min_free_disk", json!("5 apples")),
        ("min_idle_secs", json!(90_000)),
        ("min_idle_secs", json!("300")),
    ] {
        let mut map = config::default_map();
        map.insert(key.to_string(), bad.clone());
        assert!(
            !validator.is_valid(&Value::Object(map.clone())),
            "schema accepts {key}={bad}"
        );
        let refused = Settings::from_json_map(&map).unwrap_err().to_string();
        assert!(!refused.is_empty(), "{key}={bad}");
    }
    // Required keys.
    for key in ["token", "max_slots"] {
        let mut map = config::default_map();
        map.remove(key);
        assert!(!validator.is_valid(&Value::Object(map.clone())), "{key}");
        assert!(Settings::from_json_map(&map).is_err(), "{key}");
    }
}

/// A small script of the web panel (0.4.12): its callback says the id and the
/// `job_key` the panel's caller knows, and no other job's does.
#[tokio::test]
async fn the_callback_of_a_panels_script_names_the_run_its_caller_knows() {
    let callback = schema("job-result.schema.json#/$defs/callback");
    let m = machine(
        4,
        "",
        &[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_PULL_POLICY", "missing"),
            ("SHUTUP_AND_RUN_MIN_FREE_MEMORY", "0"),
            ("SHUTUP_AND_RUN_MIN_FREE_DISK", "0"),
        ],
    );
    let o = orchestrator(Vec::new(), "{}").await;
    let hook = format!("{}/callback", o.base);
    let light = crate::quick::image();
    let start = crate::quick::key_start("0a1b2c3d4e5f");
    for (image, key, mark) in [
        (light.as_str(), format!("{start}case:1"), "1a2b3c4d"),
        ("alpine", format!("{start}case:2"), "1a2b3c4d"),
        (&light, "case-3".into(), "1a2b3c4d"),
        (&light, format!("{start}case:4"), "not-hexa"),
    ] {
        let body = json!({"image": image, "job_key": key, "callback_url": hook,
            "env": {"SCRIPT_CODE": "print(1)", "SCRIPT_MARK": mark}});
        let (status, answer) = push(&m.app, &body.to_string()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert!(answer.get("run").is_none());
    }
    m.launcher.settled().await;
    for id in m.mock.running_ids().await {
        m.launcher.on_exit(&id, 0).await;
    }
    let seen = callbacks(&o, 4).await;
    for body in &seen {
        assert_valid(&callback, body, "a script's callback");
        let id = body["id"].as_str().unwrap();
        if body["job_key"] == format!("{start}case:1") {
            let run = json!({"id": format!("{id}-1a2b3c4d"), "job_key": "case:1"});
            assert_eq!(body["run"], run);
        } else {
            assert!(body.get("run").is_none(), "{body}");
        }
    }
}

/// A job Docker says was killed for memory: the callback and the JobResult
/// gain `oom_killed`, and both are still what the schema describes. A plain
/// kill with the same exit code does not carry the key.
#[tokio::test]
async fn a_job_killed_for_memory_says_so_and_matches_the_schema() {
    let callback = schema("job-result.schema.json#/$defs/callback");
    let m = machine(2, "", &[]);
    m.mock.oom_on_start(true).await;
    let (status, accepted) = push(&m.app, r#"{"image":"alpine","job_key":"oom-1"}"#).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
    m.launcher.settled().await;
    let id = accepted["id"].as_str().unwrap();
    let job = m.launcher.job(id, false).await.unwrap().unwrap();
    let body = crate::launcher::callback_body(&job);
    assert_eq!(body["oom_killed"], true);
    assert_eq!(
        (&body["reason"], &body["exit_code"]),
        (&json!("exited"), &json!(137))
    );
    assert_valid(&callback, &body, "oom callback");

    m.mock.oom_on_start(false).await;
    let killed = m.launcher.launch(crate::launcher::LaunchRequest {
        image: "alpine".into(),
        env: Default::default(),
        timeout_secs: None,
        cpu: None,
        memory_bytes: None,
        shm_bytes: None,
        command: None,
        job_key: None,
        callback_url: None,
        concurrency_key: None,
        files: false,
    });
    let id = match killed.await.unwrap() {
        crate::launcher::LaunchOutcome::Created(job) => job.id,
        other => panic!("{other:?}"),
    };
    m.launcher.settled().await;
    m.mock.stop(&id, 137).await;
    m.launcher.on_exit(&id, 137).await;
    let job = m.launcher.job(&id, false).await.unwrap().unwrap();
    let body = crate::launcher::callback_body(&job);
    assert!(body.get("oom_killed").is_none());
    assert_valid(&callback, &body, "plain kill callback");
    assert!(!callback.is_valid(&json!({"oom_killed": false})));
}

#[tokio::test]
async fn a_canceled_job_and_a_busy_concurrency_key_match_the_contract() {
    let callback = schema("job-result.schema.json#/$defs/callback");
    let request = schema("job-request.schema.json");
    let m = machine(3, "max_jobs_per_key = 1", &[]);
    let body = r#"{"image":"alpine","concurrency_key":"account-0001"}"#;
    assert_valid(&request, &parse(body, "keyed request"), "keyed request");
    let (status, accepted) = push(&m.app, body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
    let (status, busy) = push(&m.app, body).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        busy,
        json!({"error": "concurrency key busy", "code": "CONCURRENCY_KEY_BUSY",
               "reason": "concurrency_key_busy",
               "concurrency_key": "account-0001", "running": 1, "limit": 1})
    );
    m.launcher.settled().await;
    let id = accepted["id"].as_str().unwrap();
    let (status, ended) = call(
        &m.app,
        "DELETE",
        &format!("/v1/jobs/{id}"),
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ended["reason"], "launcher_kill");
    let job = m.launcher.job(id, false).await.unwrap().unwrap();
    let body = crate::launcher::callback_body(&job);
    assert_eq!(body, ended);
    assert_valid(&callback, &body, "canceled callback");
    let (status, listed) = call(
        &m.app,
        "GET",
        "/v1/jobs?state=running",
        Some(TOKEN),
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["jobs"], json!([]));
}

#[test]
fn image_identity_and_repeat_stop_examples_match_the_additive_contract() {
    let result = schema("job-result.schema.json");
    let job: Value = serde_json::from_str(include_str!(
        "../docs/schemas/examples/job-result.image-id.json"
    ))
    .unwrap();
    assert_valid(&result, &job, "actual image identity");
    let stop: Value =
        serde_json::from_str(include_str!("../docs/schemas/examples/repeat-stop.json")).unwrap();
    assert_valid(
        &schema("job-result.schema.json#/$defs/repeat-stop"),
        &stop,
        "repeat stop",
    );
}

pub(crate) fn check_value_schema(reference: &str, value: &Value) {
    assert_valid(&schema(reference), value, reference);
}
#[test]
fn environment_edit_examples_are_private_and_match_the_contract() {
    let patch: Value = serde_json::from_str(include_str!(
        "../docs/schemas/examples/repeat-env-patch.json"
    ))
    .unwrap();
    check_value_schema("job-result.schema.json#/$defs/repeat-env-patch", &patch);
    // 0.3.8: the rest of the request, applied now.
    let now: Value = serde_json::from_str(include_str!(
        "../docs/schemas/examples/repeat-edit-now.json"
    ))
    .unwrap();
    check_value_schema("job-result.schema.json#/$defs/repeat-env-patch", &now);
    let parsed: crate::repeat_env::Patch = serde_json::from_value(now.clone()).unwrap();
    parsed.check().unwrap();
    let mut job_key = now.clone();
    job_key["request"]["job_key"] = json!("other");
    assert!(!schema("job-result.schema.json#/$defs/repeat-env-patch").is_valid(&job_key));
    let mut meta: Value = serde_json::from_str(include_str!(
        "../docs/schemas/examples/repeat-environment.json"
    ))
    .unwrap();
    check_value_schema("job-result.schema.json#/$defs/repeat-environment", &meta);
    let mut command = meta.clone();
    command["request"]["command"] = json!(["private"]);
    assert!(!schema("job-result.schema.json#/$defs/repeat-environment").is_valid(&command));
    // 0.3.11: the values under `env`, of `?values=true` only; texts.
    let mut shown = meta.clone();
    shown["env"] = json!({"API_KEY":"demo-value","OPTIONAL_NOTE":""});
    check_value_schema("job-result.schema.json#/$defs/repeat-environment", &shown);
    shown["env"]["API_KEY"] = json!(1);
    assert!(!schema("job-result.schema.json#/$defs/repeat-environment").is_valid(&shown));
    meta["values"] = json!({"API_KEY":"must-never-be-returned"});
    assert!(!schema("job-result.schema.json#/$defs/repeat-environment").is_valid(&meta));
}

#[test]
fn automation_definition_excludes_credentials_and_commands() {
    let mut example: Value =
        serde_json::from_str(include_str!("../docs/schemas/examples/automation.json")).unwrap();
    let validator = schema("automation.schema.json");
    assert_valid(&validator, &example, "automation");
    for key in ["command", "env", "callback_url", "token"] {
        example[key] = json!("private");
        assert!(!validator.is_valid(&example));
        example.as_object_mut().unwrap().remove(key);
    }
}

/// 1.5.0: a micro app is made and changed by the documented bodies, and what
/// the server answers is the documented app. With no field the form lacks.
#[tokio::test]
async fn micro_app_examples_are_taken_and_answered_as_documented() {
    let form = schema("micro-app.schema.json#/$defs/request");
    let change = schema("micro-app.schema.json#/$defs/change");
    let app = schema("micro-app.schema.json#/$defs/app");
    let (name, text) = example!("micro-app-request.json");
    let body = parse(text, name);
    assert_valid(&form, &body, name);
    let elsewhere = machine(4, "", &[]);
    let post = |app: Router, body: Value| async move {
        call(
            &app,
            "POST",
            "/v1/apps",
            Some(TOKEN),
            body.to_string().into(),
        )
        .await
    };
    let (status, refused) = post(elsewhere.app.clone(), body.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    assert_eq!(refused["code"], "APPS_NOT_HERE");
    if !cfg!(target_os = "linux") {
        return;
    }

    let storage = std::env::temp_dir().join(format!("sar-contract-apps-{}", std::process::id()));
    let on = format!(
        "robot_files_dir = '{}'\nmin_free_disk = \"0\"\nmin_free_memory = \"0\"",
        storage.display()
    );
    let m = machine(4, &on, &[("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server")]);
    for wrong in ["mounts", "ports", "privileged", "network"] {
        let mut more = body.clone();
        more[wrong] = json!(true);
        assert!(!form.is_valid(&more));
        let (status, refused) = post(m.app.clone(), more).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}: {refused}");
    }
    let (status, made) = post(m.app.clone(), body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{made}");
    assert_valid(&app, &made, "202");
    assert_eq!(made["state"], "changing");
    let (_, all) = call(&m.app, "GET", "/v1/apps", Some(TOKEN), Vec::new()).await;
    assert_valid(&schema("micro-app.schema.json"), &all, "the list");

    let (name, text) = example!("micro-app-change.json");
    assert_valid(&change, &parse(text, name), name);
    let uri = "/v1/apps/pdf";
    let (status, busy) = call(&m.app, "PATCH", uri, Some(TOKEN), text.into()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert_eq!(busy["code"], "APP_BUSY");

    // Code instead of an image: sent first, and named by what was answered.
    let mut pack = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut pack, b"any").unwrap();
    let pack = pack.finish().unwrap();
    let (status, sent) = call(&m.app, "POST", "/v1/app-code", Some(TOKEN), pack).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let code = |id: Value| json!({"name": "notes", "code": {"id": id, "from": "acme/notes"}});
    let body = code(sent["id"].clone());
    assert_valid(&form, &body, "code");
    assert!(!form.is_valid(&json!({"name": "notes"})));
    let (status, made) = post(m.app.clone(), body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{made}");
    assert_valid(&app, &made, "202 of code");
    assert_eq!(made["code"]["from"], "acme/notes");
    let (status, refused) = post(m.app.clone(), {
        let mut other = code(json!("0".repeat(64)));
        other["name"] = json!("other");
        other
    })
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "APP_CODE_NOT_FOUND");
    for folder in ["..", "a/../../b", "/etc"] {
        let mut out = code(sent["id"].clone());
        out["code"]["folder"] = json!(folder);
        let (status, refused) = post(m.app.clone(), out).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{folder}: {refused}");
    }
    let _ = std::fs::remove_dir_all(storage);
}
