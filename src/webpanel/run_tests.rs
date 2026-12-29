use super::super::mcp::tests::{access, legacy, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use crate::contract::{assert_valid, schema};
use axum::body::Body;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// One stub server: what it says of itself, and how it takes a push.
#[derive(Clone)]
struct Stub {
    health: Arc<Mutex<Value>>,
    /// The next pushes' answers; without one, `202` while slots are free.
    answers: Arc<Mutex<Vec<(u16, Value)>>>,
    /// `POST /v1/jobs` bodies, by the job's id when one was made.
    jobs: Arc<Mutex<Vec<(String, Value)>>>,
    refused: Arc<Mutex<Vec<Value>>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// Its jobs run until then.
    until: Arc<Mutex<Option<Instant>>>,
}

fn healthy(slots: u64, free: u64) -> Value {
    json!({
        "status": "ok", "version": "0.4.10", "draining": false, "mode": "jobs", "quick_scripts": true,
        "slots_total": slots, "slots_used": slots - free, "slots_free": free,
        "machine": {"os": "linux", "arch": "x86_64", "shortage": null, "memory_available_bytes": 8u64 << 30,
            "max_job_memory_bytes": 3u64 << 29, "memory_for_jobs_bytes": 64u64 << 30, "memory_reserved_bytes": 0},
    })
}

async fn stub(health: Value) -> (Stub, u16) {
    let s = Stub {
        health: Arc::new(Mutex::new(health)),
        answers: Default::default(),
        jobs: Default::default(),
        refused: Default::default(),
        asked: Default::default(),
        until: Default::default(),
    };
    let mine = s.clone();
    let app = Router::new().fallback(move |request: Request| {
        let s = mine.clone();
        async move {
            let line = format!("{} {}", request.method(), request.uri());
            s.asked.lock().unwrap().push(line.clone());
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            if line == "GET /health" {
                return Json(s.health.lock().unwrap().clone()).into_response();
            }
            let mut jobs = s.jobs.lock().unwrap();
            if line == "POST /v1/jobs" {
                if let Some((id, _)) = jobs.iter().find(|(_, b)| b["job_key"] == body["job_key"]) {
                    return Json(json!({"id": id, "status": "running"})).into_response();
                }
                let told = {
                    let mut answers = s.answers.lock().unwrap();
                    (!answers.is_empty()).then(|| answers.remove(0))
                };
                if let Some((status, answer)) = told {
                    // 599: it takes the job, and its answer is lost.
                    if status == 599 {
                        let id = format!("{:032x}", jobs.len() + 1);
                        jobs.push((id, body));
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    s.refused.lock().unwrap().push(body);
                    let mut out =
                        (StatusCode::from_u16(status).unwrap(), Json(answer)).into_response();
                    if matches!(status, 429 | 503) {
                        out.headers_mut()
                            .insert(header::RETRY_AFTER, HeaderValue::from_static("15"));
                    }
                    return out;
                }
                let id = format!("{:032x}", jobs.len() + 1);
                jobs.push((id.clone(), body));
                return (
                    StatusCode::ACCEPTED,
                    Json(json!({"id": id, "status": "running"})),
                )
                    .into_response();
            }
            let id = line
                .split(['/', '?'])
                .nth(3)
                .unwrap_or_default()
                .to_string();
            match jobs.iter().find(|(known, _)| *known == id) {
                Some((id, body)) => {
                    let mut job = json!({
                        "id": id, "status": "exited", "job_key": body["job_key"], "started_at": 100, "ended_at": 104,
                        "exit_code": 0, "reason": "exited", "logs": "first\n{\"found\": 3}\n", "image": "NEVER",
                    });
                    if line.ends_with("?logs=all") {
                        job["logs"] = json!("the whole of it");
                        if s.health.lock().unwrap()["version"] == "0.4.10" {
                            job.as_object_mut().unwrap().remove("logs");
                        }
                    }
                    if s.until.lock().unwrap().is_some_and(|at| Instant::now() < at) {
                        job["ended_at"] = Value::Null;
                        job["exit_code"] = Value::Null;
                    }
                    Json(job).into_response()
                }
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (s, port)
}

/// A panel with those servers, each with its labels.
async fn fleet(
    dir: &str,
    servers: &[(&str, &[&str], Value)],
) -> (Arc<Web>, PathBuf, Vec<Stub>, String) {
    let dir = temp_dir(dir);
    let mut stubs = Vec::new();
    let mut book = Vec::new();
    for (name, labels, health) in servers {
        // No health: it takes the connection and says nothing.
        let port = if health.is_null() {
            let silent = Box::leak(Box::new(
                std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            ));
            silent.local_addr().unwrap().port()
        } else {
            let (s, port) = stub(health.clone()).await;
            stubs.push(s);
            port
        };
        book.push(
            json!({"name": name, "url": format!("http://127.0.0.1:{port}"),
            "token": "TOKEN-ONE-0123456789", "labels": labels}),
        );
    }
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": book, "kv": {"PASS": "stored-value"}}).to_string(),
    )
    .unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap();
    let session = admin(&web).await;
    (web, dir, stubs, session)
}

async fn key(web: &Arc<Web>, session: &str, label: &str, run: Value) -> (String, String) {
    let form = json!({"label": label, "run": run});
    let (status, _, made, _) = page(web, Call::post("/api/web/agents", form).cookie(session)).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    (
        made["agent"]["id"].as_str().unwrap().to_string(),
        made["key"].as_str().unwrap().to_string(),
    )
}

/// As a system calls it: the key, and neither a cookie nor an origin.
async fn api(
    web: &Arc<Web>,
    key: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "panel.example.com")
        .header(header::CONTENT_TYPE, "application/json");
    if !key.is_empty() {
        request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let sent = body.clone();
    let body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(body.to_string())
    };
    let mut request = request.body(body).unwrap();
    let peer: SocketAddr = "198.51.100.9:50000".parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = router(web.clone()).oneshot(request).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    // What is published for other languages is what happens (0.4.12).
    let kind = match (method, status.as_u16()) {
        ("POST", 202) => "accepted",
        ("DELETE", 200) => "canceled",
        ("GET", 200) if path.ends_with("/servers") => "servers",
        (_, 200) => "run",
        _ => "refusal",
    };
    assert_valid(
        &schema(&format!("run-answer.schema.json#/$defs/{kind}")),
        &answer,
        path,
    );
    if method == "POST" && status.is_success() {
        assert_valid(&schema("run-request.schema.json"), &sent, "sent");
    } else if method == "POST" && answer["code"] == "BAD_REQUEST" {
        let known = schema("run-request.schema.json").is_valid(&sent);
        // Bytes, and a size's text, are not a schema's to check.
        let not_said = sent["memory"].is_string();
        assert!(!known || not_said, "the schema takes it: {sent}");
    }
    (status, headers, answer)
}

#[test]
fn the_published_examples_are_what_the_panel_takes_and_answers() {
    let text = include_str!("../../docs/schemas/examples/run-request.json");
    assert_valid(
        &schema("run-request.schema.json"),
        &serde_json::from_str(text).unwrap(),
        "run-request.json",
    );
    let asked = checked(serde_json::from_str::<Ask>(text).unwrap()).unwrap();
    assert_eq!(asked.wanted, ["br", "linux"]);
    for (kind, text) in [
        (
            "accepted",
            include_str!("../../docs/schemas/examples/run-answer.accepted.json"),
        ),
        (
            "run",
            include_str!("../../docs/schemas/examples/run-answer.already.json"),
        ),
        (
            "refusal",
            include_str!("../../docs/schemas/examples/run-answer.no-room.json"),
        ),
    ] {
        let answer = serde_json::from_str(text).unwrap();
        assert_valid(
            &schema(&format!("run-answer.schema.json#/$defs/{kind}")),
            &answer,
            kind,
        );
        assert!(schema("run-answer.schema.json").is_valid(&answer));
    }
}

const HOUR: fn() -> Value = || json!({"per_hour": 1000});

#[tokio::test]
async fn a_script_goes_to_the_labelled_server_with_most_room() {
    let mut arm = healthy(10, 10);
    arm["machine"]["arch"] = json!("aarch64");
    let (web, dir, stubs, session) = fleet(
        "run-most-room",
        &[
            ("small", &["scripts", "br"], healthy(4, 4)),
            ("board", &["scripts"], arm),
            // The most room of all, and not for scripts.
            ("robots", &["br"], healthy(40, 40)),
        ],
    )
    .await;
    let (id, key) = key(&web, &session, "Acme capture", HOUR()).await;
    let ask = json!({"script_url": "https://gist.github.com/acme/0123abcd",
        "env": {"CASE": 7, "RAW": "{{kv.PASS}}"}});
    let (status, _, answer) = api(&web, &key, "POST", "/api/run", ask).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    assert_eq!(answer["server"], "board");
    let sent = stubs[1].jobs.lock().unwrap()[0].1.clone();
    assert_eq!(sent["image"], crate::quick::image());
    assert_eq!(
        sent["env"],
        json!({"SCRIPT_URL": "https://gist.github.com/acme/0123abcd", "CASE": "7",
            "RAW": "{{kv.PASS}}", "COMPUTERNAME": "Acme capture",
            "JOB_KEY": answer["job_key"], "SCRIPT_MARK": server_mark("board")}),
        "a stored value is out of its reach"
    );
    assert_eq!(sent["timeout_secs"], 900);
    assert_eq!(sent["memory"], (512u64 << 20).to_string());
    assert!(sent["job_key"]
        .as_str()
        .unwrap()
        .starts_with(&format!("run:{id}:")));
    assert_eq!(sent.as_object().unwrap().len(), 5, "{sent}");

    // Where it is asked for: a label, a processor, a name; all of them.
    for (place, server) in [
        ("br", "small"),
        ("ARM", "board"),
        ("Board", "board"),
        ("linux, br", "small"),
    ] {
        let ask = json!({"code": "print(1)", "where": place});
        let (status, _, answer) = api(&web, &key, "POST", "/api/run", ask).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{place}: {answer}");
        assert_eq!(answer["server"], server, "{place}");
    }
    for place in ["windows", "robots", "br, arm"] {
        let ask = json!({"code": "print(1)", "where": place});
        let (status, headers, answer) = api(&web, &key, "POST", "/api/run", ask).await;
        assert_eq!(status, StatusCode::CONFLICT, "{place}: {answer}");
        assert_eq!(answer["code"], "NO_SERVER");
        assert!(!headers.contains_key(header::RETRY_AFTER));
    }
    assert!(stubs[2].asked.lock().unwrap().is_empty());
    let log = access(&dir);
    assert!(log.contains("run:board") && !log.contains("gist.github.com"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Twenty at once share one reading and never take the slot kept for the
/// robots; what finds no room is told when to ask again.
#[tokio::test]
async fn a_batch_spreads_and_leaves_one_slot() {
    let (web, dir, stubs, session) = fleet(
        "run-batch",
        &[
            ("a", &["scripts"], healthy(6, 6)),
            ("b", &["scripts"], healthy(4, 4)),
            ("one", &["scripts"], healthy(1, 1)),
        ],
    )
    .await;
    let (_, key) = key(&web, &session, "Batch", HOUR()).await;
    let answers = futures_util::future::join_all((0..20).map(|i| {
        api(
            &web,
            &key,
            "POST",
            "/api/run",
            json!({"code": "print(1)", "job_key": format!("n-{i}")}),
        )
    }))
    .await;
    let taken = answers
        .iter()
        .filter(|(s, ..)| *s == StatusCode::ACCEPTED)
        .count();
    assert_eq!(taken, 5 + 3 + 1);
    let counts: Vec<usize> = stubs.iter().map(|s| s.jobs.lock().unwrap().len()).collect();
    assert_eq!(counts, [5, 3, 1]);
    for (status, headers, answer) in &answers {
        if *status != StatusCode::ACCEPTED {
            assert_eq!(*status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
            assert_eq!(answer["code"], "NO_ROOM");
            assert!(headers.contains_key(header::RETRY_AFTER));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_refusal_goes_to_the_next_and_a_lost_answer_does_not() {
    let (web, dir, stubs, session) = fleet(
        "run-next",
        &[
            ("first", &["scripts"], healthy(9, 9)),
            ("second", &["scripts"], healthy(4, 4)),
        ],
    )
    .await;
    let (_, key) = key(&web, &session, "Next", HOUR()).await;
    stubs[0]
        .answers
        .lock()
        .unwrap()
        .push((429, json!({"reason": "slots_full"})));
    let ask = |k: &str| json!({"code": "print(1)", "job_key": k});
    let (_, _, answer) = api(&web, &key, "POST", "/api/run", ask("k1")).await;
    assert_eq!(answer["server"], "second", "{answer}");
    // Taken, and its answer lost: the same server is asked again, and says
    // it has it.
    stubs[0].answers.lock().unwrap().push((599, Value::Null));
    let (status, _, answer) = api(&web, &key, "POST", "/api/run", ask("k2")).await;
    assert!(status.is_success(), "{answer}");
    assert_eq!(answer["server"], "first");
    assert_eq!(stubs[0].jobs.lock().unwrap().len(), 1);
    assert_eq!(stubs[1].jobs.lock().unwrap().len(), 1);
    // Lost twice, then paused: never the other server, whatever its room.
    *stubs[0].answers.lock().unwrap() = vec![
        (502, Value::Null),
        (502, Value::Null),
        (503, json!({"reason": "draining"})),
    ];
    for _ in 0..2 {
        let (status, headers, answer) = api(&web, &key, "POST", "/api/run", ask("k3")).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
        assert_eq!(answer["code"], "UNCONFIRMED");
        assert_eq!(answer["job_key"], "k3");
        assert!(headers.contains_key(header::RETRY_AFTER));
    }
    assert_eq!(stubs[1].jobs.lock().unwrap().len(), 1);
    // It is back: one run, and the same answer from then on, for free.
    let (status, _, first) = api(&web, &key, "POST", "/api/run", ask("k3")).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let pushes = || {
        let asked = stubs[0].asked.lock().unwrap();
        asked.iter().filter(|l| l.starts_with("POST")).count()
    };
    let before = pushes();
    let (status, _, again) = api(&web, &key, "POST", "/api/run", ask("k3")).await;
    assert_eq!((status, &again["id"]), (StatusCode::OK, &first["id"]));
    assert_eq!(again["already"], true);
    assert_eq!(pushes(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sent twice at once, a `job_key` is one run on one server.
#[tokio::test]
async fn the_same_key_twice_at_once_is_one_run() {
    let (web, dir, stubs, session) = fleet(
        "run-twice",
        &[
            ("a", &["scripts"], healthy(4, 4)),
            ("b", &["scripts"], healthy(4, 4)),
        ],
    )
    .await;
    let (_, key) = key(&web, &session, "Twice", HOUR()).await;
    let ask = || json!({"code": "print(1)", "job_key": "k"});
    let answers =
        futures_util::future::join_all((0..8).map(|_| api(&web, &key, "POST", "/api/run", ask())))
            .await;
    for (status, headers, answer) in &answers {
        assert!(
            status.is_success() || headers.contains_key(header::RETRY_AFTER),
            "{answer}"
        );
    }
    let (status, _, again) = api(&web, &key, "POST", "/api/run", ask()).await;
    assert_eq!(status, StatusCode::OK);
    // And how that run went, with what it printed (0.4.11).
    assert_eq!(again["already"], true);
    assert_eq!(
        (&again["job_key"], &again["status"]),
        (&json!("k"), &json!("done"))
    );
    assert_eq!(again["output"], "first\n{\"found\": 3}\n");
    // Nor when the panel forgot it and the server remembers.
    web.runs.kept.lock().unwrap().all.clear();
    let (_, _, again) = api(
        &web,
        &key,
        "POST",
        "/api/run",
        json!({"code": "print(1)", "job_key": "k", "where": again["server"]}),
    )
    .await;
    assert_eq!(
        (&again["already"], &again["exit_code"]),
        (&json!(true), &json!(0)),
        "{again}"
    );
    let ran: usize = stubs.iter().map(|s| s.jobs.lock().unwrap().len()).sum();
    assert_eq!(ran, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One labelled server that says nothing holds the others' work for one
/// reading, not for one a request; and it is worth waiting for.
#[tokio::test]
async fn a_silent_server_does_not_hold_the_others() {
    let (web, dir, stubs, session) = fleet(
        "run-silent",
        &[
            ("gone", &["scripts", "far"], Value::Null),
            ("here", &["scripts"], healthy(20, 20)),
        ],
    )
    .await;
    let (_, key) = key(&web, &session, "Silent", HOUR()).await;
    let began = Instant::now();
    let answers = futures_util::future::join_all(
        (0..10).map(|_| api(&web, &key, "POST", "/api/run", json!({"code": "print(1)"}))),
    )
    .await;
    assert!(answers.iter().all(|(s, ..)| *s == StatusCode::ACCEPTED));
    assert!(began.elapsed() < ROOM_WAIT * 2, "{:?}", began.elapsed());
    assert_eq!(stubs[0].jobs.lock().unwrap().len(), 10);
    // Of any system while it says none, and of its own label.
    for place in ["windows", "far", "gone, arm"] {
        let ask = json!({"code": "print(1)", "where": place});
        let (status, headers, answer) = api(&web, &key, "POST", "/api/run", ask).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{place}: {answer}");
        assert!(headers.contains_key(header::RETRY_AFTER));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_server_that_cannot_says_why() {
    let mut old = healthy(4, 4);
    old.as_object_mut().unwrap().remove("quick_scripts");
    let mut off = healthy(4, 4);
    off["quick_scripts"] = json!(false);
    let mut paused = healthy(4, 4);
    paused["draining"] = json!(true);
    let (web, dir, stubs, session) = fleet(
        "run-cannot",
        &[
            ("old", &["scripts"], old),
            ("off", &["scripts"], off),
            ("paused", &["scripts"], paused),
        ],
    )
    .await;
    let (_, key) = key(&web, &session, "Why", HOUR()).await;
    let ask = |place: &str| json!({"code": "print(1)", "where": place});
    let (status, _, answer) = api(&web, &key, "POST", "/api/run", ask("old")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(answer["servers"].to_string().contains("0.4.10"), "{answer}");
    let (status, _, _) = api(&web, &key, "POST", "/api/run", ask("off")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // A pause ends: this one is worth waiting for.
    let (status, _, answer) = api(&web, &key, "POST", "/api/run", ask("any")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    let (_, _, all) = api(&web, &key, "GET", "/api/run/servers", Value::Null).await;
    assert_eq!(all["free"], 0);
    assert_eq!(all["servers"][2]["why"], "it is paused");
    assert!(!all.to_string().contains("127.0.0.1") && !all.to_string().contains("TOKEN"));
    assert!(stubs.iter().all(|s| s.jobs.lock().unwrap().is_empty()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The key does this and nothing else; no other key does it.
#[tokio::test]
async fn a_run_key_only_runs_and_only_sees_its_own() {
    let (web, dir, stubs, session) = fleet("run-key", &[("s1", &["scripts"], healthy(9, 9))]).await;
    let (id, mine) = key(&web, &session, "Mine", HOUR()).await;
    let (_, other) = key(&web, &session, "Other", HOUR()).await;
    let (_, _, answer) = api(&web, &mine, "POST", "/api/run", json!({"code": "print(1)"})).await;
    let run = answer["id"].as_str().unwrap().to_string();
    let path = format!("/api/run/{run}");

    let (status, _, told) = api(&web, &mine, "GET", &path, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(told["status"], "done");
    assert_eq!(told["seconds"], 4);
    assert_eq!(told["output"], "first\n{\"found\": 3}\n");
    assert!(!told.to_string().contains("NEVER") && !told.to_string().contains(&id));
    for (who, path) in [
        (&other, path.clone()),
        (&mine, "/api/run/zz-00000000".into()),
        (
            &mine,
            format!("/api/run/{}-00000000", run.split('-').next().unwrap()),
        ),
    ] {
        for method in ["GET", "DELETE"] {
            let (status, _, _) = api(&web, who, method, &path, Value::Null).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }
    assert!(!stubs[0]
        .asked
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.starts_with("DELETE")));

    // Its tools, and those of a key that reads the monitor.
    let names = |list: &Value| {
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let (_, list) = legacy(&web, &mine, "tools/list", json!({})).await;
    assert_eq!(
        names(&list),
        [
            "run_script",
            "run_servers",
            "run_status",
            "run_cancel",
            "find_docs"
        ]
    );
    for closed in [
        "fleet_status",
        "server_status",
        "job_log",
        "screenshot",
        "cancel_job",
        "ended_jobs",
    ] {
        let (_, answer) = legacy(
            &web,
            &mine,
            "tools/call",
            json!({"name": closed, "arguments": {}}),
        )
        .await;
        assert!(answer["error"].is_object(), "{closed}: {answer}");
    }
    let done = tool(&web, &mine, "run_script", json!({"code": "print(2)"}))
        .await
        .unwrap();
    assert_eq!(done["server"], "s1");
    let told = tool(&web, &mine, "run_status", json!({"id": done["id"]}))
        .await
        .unwrap();
    assert_eq!(told["status"], "done");
    let why = tool(
        &web,
        &mine,
        "run_script",
        json!({"code": "x", "where": "nowhere"}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        serde_json::from_str::<Value>(&why).unwrap()["code"],
        "NO_SERVER"
    );
    let docs = tool(&web, &mine, "find_docs", json!({"about": "scripts"}))
        .await
        .unwrap();
    assert_eq!(docs["guides"][0]["id"], "run-script");

    let form = json!({"label": "Reader", "acts": {"cancel": true, "rerun": true}});
    let (_, _, reader, _) = page(&web, Call::post("/api/web/agents", form).cookie(&session)).await;
    let reader = reader["key"].as_str().unwrap();
    let (status, _, answer) = api(
        &web,
        reader,
        "POST",
        "/api/run",
        json!({"code": "print(1)"}),
    )
    .await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("NOT_A_RUN_KEY"))
    );
    let (_, list) = legacy(&web, reader, "tools/list", json!({})).await;
    assert!(names(&list).contains(&"find_docs".into()));
    assert!(!names(&list).contains(&"run_script".into()));
    // No key, a wrong one, and the administrator's own session.
    for wrong in ["", "sara_wrong"] {
        let (status, _, _) = api(&web, wrong, "GET", "/api/run/servers", Value::Null).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let ask = Call::post("/api/run", json!({"code": "print(1)"})).cookie(&session);
    let (status, ..) = page(&web, ask).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_key_stops_at_its_hour_and_changes_only_its_limit() {
    let (web, dir, _, session) = fleet("run-hour", &[("s1", &["scripts"], healthy(50, 50))]).await;
    let (id, key) = key(&web, &session, "Few", json!({"per_hour": 2})).await;
    let run = || api(&web, &key, "POST", "/api/run", json!({"code": "print(1)"}));
    // Together too: never more than the limit.
    let together = futures_util::future::join_all((0..6).map(|_| run())).await;
    let taken = |all: &[(StatusCode, HeaderMap, Value)]| {
        all.iter()
            .filter(|(s, ..)| *s == StatusCode::ACCEPTED)
            .count()
    };
    let mut started = taken(&together);
    assert!(started <= 2);
    while started < 2 {
        started += taken(&[run().await]);
    }
    let (status, headers, answer) = run().await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer["code"], "HOURLY_LIMIT");
    assert!(headers.contains_key(header::RETRY_AFTER));
    let change = |body: Value| {
        let call = Call::post("/api/web/agents/permissions", body).cookie(&session);
        page(&web, call)
    };
    // Never a reader's rights as well.
    let (status, ..) = change(json!({"id": id, "logs": true, "acts": {"cancel": true}})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, ..) = change(json!({"id": id, "logs": false, "run": {"per_hour": 0}})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, ..) = change(json!({"id": id, "logs": false, "run": {"per_hour": 3}})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(run().await.0, StatusCode::ACCEPTED);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_request_is_checked_before_any_server_is_asked() {
    let ask = |v: Value| {
        serde_json::from_value::<Ask>(v)
            .map_err(|e| e.to_string())
            .and_then(|a| checked(a).map_err(|r| r.error))
    };
    for wrong in [
        json!({}),
        json!({"code": "  "}),
        json!({"code": "x", "script_url": "https://example.com/a.py"}),
        json!({"script_url": "file:///etc/passwd"}),
        json!({"script_url": "https://example.com/a b.py"}),
        json!({"code": "x".repeat(CODE_MAX + 1)}),
        json!({"code": "x", "timeout": 0}),
        json!({"code": "x", "timeout": 3601}),
        json!({"code": "x", "memory": "3g"}),
        json!({"code": "x", "memory": "1m"}),
        json!({"code": "x", "env": {"SCRIPT_URL": "https://example.com/b.py"}}),
        json!({"code": "x", "env": {"1A": "x"}}),
        json!({"code": "x", "env": {"A": [1]}}),
        json!({"code": "x", "job_key": "a b"}),
        json!({"code": "x", "callback_url": "ftp://example.com"}),
        json!({"code": "x", "image": "alpine"}),
    ] {
        assert!(ask(wrong.clone()).is_err(), "{wrong}");
    }
    let ok = ask(json!({"code": "x", "memory": "1g", "where": "any"})).unwrap();
    assert_eq!((ok.memory, ok.timeout), (1 << 30, 900));
    assert!(ok.wanted.is_empty() && ok.memory_named);
}

/// An operations agent's key tries scripts on the servers labelled `sandbox`
/// and on no other; a system's key never goes there (0.4.11).
#[tokio::test]
async fn an_agent_tries_scripts_only_where_the_label_says() {
    let mut windows = healthy(4, 4);
    windows["machine"]["os"] = json!("windows");
    let (web, dir, stubs, session) = fleet(
        "run-sandbox",
        &[
            ("main", &["scripts"], healthy(9, 9)),
            ("lab", &["sandbox"], windows),
        ],
    )
    .await;
    let form = json!({"label": "Ops", "acts": {"sandbox": true}});
    let (_, _, made, _) = page(&web, Call::post("/api/web/agents", form).cookie(&session)).await;
    let ops = made["key"].as_str().unwrap().to_string();
    let servers = tool(&web, &ops, "run_servers", json!({})).await.unwrap();
    assert!(servers.to_string().contains("lab") && !servers.to_string().contains("main"));
    let ask = json!({"code": "print(1)", "callback_url": "https://n8n.example.com/end"});
    let out = tool(&web, &ops, "run_script", ask).await.unwrap();
    assert_eq!(out["server"], "lab");
    let id = json!({"id": out["id"]});
    let told = tool(&web, &ops, "run_status", id).await.unwrap();
    assert_eq!(told["output"], "first\n{\"found\": 3}\n");
    {
        let jobs = stubs[1].jobs.lock().unwrap();
        // The script can tell more than how it ended.
        assert_eq!(
            jobs[0].1["env"]["CALLBACK_URL"],
            "https://n8n.example.com/end"
        );
        assert_eq!(jobs[0].1["callback_url"], "https://n8n.example.com/end");
    }
    let there = json!({"code": "print(1)", "where": "main"});
    assert!(tool(&web, &ops, "run_script", there).await.is_err());
    // Its key is for the MCP: the API is the systems'.
    let (status, _, _) = api(&web, &ops, "POST", "/api/run", json!({"code": "1"})).await;
    assert!(status.is_client_error(), "{status}");
    let (_, system) = key(&web, &session, "System", HOUR()).await;
    let there = json!({"code": "print(1)", "where": "lab"});
    let (status, _, _) = api(&web, &system, "POST", "/api/run", there).await;
    assert!(!status.is_success());
    assert_eq!(stubs[0].jobs.lock().unwrap().len(), 0);
    assert!(access(&dir).contains("mcp:run_script:lab"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A panel started again knows where each `job_key` went, and one that was
/// sent and got no answer still goes to that server only (0.4.12).
#[tokio::test]
async fn a_restart_of_the_panel_runs_nothing_twice() {
    let (web, dir, stubs, session) = fleet(
        "run-restart",
        &[
            ("first", &["scripts"], healthy(9, 9)),
            ("second", &["scripts"], healthy(4, 4)),
        ],
    )
    .await;
    let (_, key) = key(&web, &session, "Restart", HOUR()).await;
    let ask = |k: &str| json!({"code": "print('private-text')", "job_key": k, "env": {"CASE": "private-value"}});
    let (_, _, sent) = api(&web, &key, "POST", "/api/run", ask("k1")).await;
    assert_eq!(sent["server"], "first", "{sent}");
    *stubs[0].answers.lock().unwrap() = vec![(502, Value::Null), (502, Value::Null)];
    let (status, ..) = api(&web, &key, "POST", "/api/run", ask("k2")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // Refused, so it may go anywhere: forgotten in the file too.
    *stubs[0].answers.lock().unwrap() = vec![(403, Value::Null)];
    let (status, _, third) = api(&web, &key, "POST", "/api/run", ask("k3")).await;
    assert_eq!(
        (status, &third["server"]),
        (StatusCode::ACCEPTED, &json!("second"))
    );
    let text = std::fs::read_to_string(dir.join(KEPT_FILE)).unwrap();
    assert!(!text.contains("private"), "{text}");
    // The machine went down in the middle of a line.
    std::fs::write(dir.join(KEPT_FILE), format!("{text}{{\"key\":\"ru")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(KEPT_FILE))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }

    let again = || {
        let monitor = Monitor::open(&dir, None).unwrap();
        Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap()
    };
    let web = again();
    // The other server has more room now.
    *stubs[0].health.lock().unwrap() = healthy(9, 2);
    let (status, _, same) = api(&web, &key, "POST", "/api/run", ask("k1")).await;
    assert_eq!((status, &same["id"]), (StatusCode::OK, &sent["id"]));
    let (_, _, doubt) = api(&web, &key, "POST", "/api/run", ask("k2")).await;
    assert_eq!(doubt["server"], "first", "{doubt}");
    let (status, _, same) = api(&web, &key, "POST", "/api/run", ask("k3")).await;
    assert_eq!((status, &same["id"]), (StatusCode::OK, &third["id"]));
    // What is a day old is not read back, and the file is written anew.
    let old = std::fs::read_to_string(dir.join(KEPT_FILE)).unwrap();
    let late = Memory::open(&dir, crate::status::now_unix() + KEPT_SECS);
    assert!(!old.is_empty() && late.all.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join(KEPT_FILE)).unwrap(), "");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The file does not grow with every run for ever.
#[test]
fn the_memory_of_the_runs_is_written_anew() {
    let dir = temp_dir("run-memory");
    std::fs::create_dir_all(&dir).unwrap();
    let mut memory = Memory::open(&dir, 0);
    let kept = |at: i64| Kept {
        server: "one".into(),
        job: None,
        at,
    };
    for n in 0..KEPT_LINES - 1 {
        memory.put(&format!("k{n}"), kept(1));
    }
    let lines = || {
        let text = std::fs::read_to_string(dir.join(KEPT_FILE)).unwrap();
        text.lines().count()
    };
    assert_eq!(lines(), KEPT_LINES - 1);
    memory.put("new", kept(2 + KEPT_SECS));
    assert_eq!((lines(), memory.all.len()), (1, 1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 0.4.12: one question that waits for the end, and all that was printed.
#[tokio::test]
async fn a_status_waits_for_the_end_and_gives_the_whole_output() {
    let mut old = healthy(4, 4);
    old["version"] = json!("0.4.10");
    let mut new = healthy(4, 4);
    new["version"] = json!("0.4.12");
    let (web, dir, stubs, session) = fleet(
        "run-wait",
        &[("old", &["scripts"], old), ("new", &["scripts"], new)],
    )
    .await;
    let (_, key) = key(&web, &session, "Wait", HOUR()).await;
    let mut ids = Vec::new();
    for server in ["old", "new"] {
        let ask = json!({"code": "print(1)", "where": server, "job_key": "mine",
            "callback_url": "https://n8n.example.com/end"});
        let ask = if server == "old" {
            json!({"code": "print(1)", "where": server})
        } else {
            ask
        };
        let (_, _, sent) = api(&web, &key, "POST", "/api/run", ask).await;
        ids.push(sent["id"].as_str().unwrap().to_string());
    }
    {
        // What the script and the server's callback need to name the run.
        let jobs = stubs[1].jobs.lock().unwrap();
        let env = &jobs[0].1["env"];
        assert_eq!(env["JOB_KEY"], "mine");
        let mark = env[crate::quick::MARK_ENV].as_str().unwrap();
        assert!(ids[1].ends_with(&format!("-{mark}")), "{ids:?} {mark}");
    }
    let get = |path: String| {
        let (web, key) = (web.clone(), key.clone());
        async move { api(&web, &key, "GET", &path, Value::Null).await }
    };
    *stubs[1].until.lock().unwrap() = Some(Instant::now() + Duration::from_millis(1500));
    let began = Instant::now();
    let (status, _, told) = get(format!("/api/run/{}?wait=1", ids[1])).await;
    assert_eq!(
        (status, &told["status"]),
        (StatusCode::OK, &json!("running"))
    );
    let (_, _, told) = get(format!("/api/run/{}?wait=20&output=all", ids[1])).await;
    assert_eq!(
        (&told["status"], &told["output"]),
        (&json!("done"), &json!("the whole of it"))
    );
    assert!(began.elapsed() < Duration::from_secs(8));
    // A server that does not know `all` gives its last lines.
    let (_, _, told) = get(format!("/api/run/{}?output=all", ids[0])).await;
    assert_eq!(told["output"], "first\n{\"found\": 3}\n");
    let (status, ..) = get(format!("/api/run/{}?output=some", ids[0])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // The mark is the panel's to give.
    let ask = json!({"code": "print(1)", "env": {"SCRIPT_MARK": "0a1b2c3d"}});
    let (status, ..) = api(&web, &key, "POST", "/api/run", ask).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let _ = std::fs::remove_dir_all(&dir);
}
