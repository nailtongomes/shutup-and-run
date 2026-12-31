use super::super::mcp::tests::{access, legacy, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use axum::extract::Request;

const TOKEN: &str = "TOKEN-ONE-0123456789";

/// What the stub was asked: `METHOD path` and the body.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// Two servers at one stub that takes every push, start, cancel and
/// screen, with two clients' work on them, and nobody's.
async fn fleet(name: &str) -> (Arc<Web>, PathBuf, Asked, String) {
    let asked: Asked = Default::default();
    let seen = asked.clone();
    let stub = Router::new().fallback(move |request: Request| {
        let seen = seen.clone();
        async move {
            let line = format!("{} {}", request.method(), request.uri());
            let body = axum::body::to_bytes(request.into_body(), 1 << 20)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            let mut seen = seen.lock().unwrap();
            seen.push((line.clone(), body.clone()));
            let n = seen.len();
            if line == "POST /v1/jobs" && body["image"] == "ghcr.io/example/full:1" {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({"reason": "slots_full", "error": "NEVER at 203.0.113.9"})),
                )
            } else if line == "POST /v1/jobs" {
                (
                    StatusCode::ACCEPTED,
                    Json(json!({"id": format!("new-{n}"), "status": "running", "job_key": body["job_key"]})),
                )
            } else if line == "GET /v1/jobs/sent-2" {
                (StatusCode::OK, Json(json!({"job_key": "Acme_guia-20261224-101010-2"})))
            } else if line == "GET /v1/jobs/b1/screen" {
                (StatusCode::NOT_FOUND, Json(json!({"error": "no screen"})))
            } else if line.contains("logs=true") {
                (StatusCode::OK, Json(json!({"id": "a1", "logs": "one\ntwo", "env": "NEVER"})))
            } else {
                (StatusCode::OK, Json(json!({"ok": true})))
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, stub).await });
    let dir = temp_dir(name);
    let server = |name: &str| json!({"name": name, "url": format!("http://127.0.0.1:{port}"), "token": TOKEN, "fingerprint": ""});
    let saved = |name: &str, key: &str, server: Value| {
        json!({"name": name, "server": server, "count": 1, "note": "What it is for",
            "request": {"image": "ghcr.io/example/robot:1", "job_key": key, "env": {"P": "{{kv.PASS}}"}}})
    };
    std::fs::write(
        dir.join("monitor.json"),
        json!({
            "servers": [server("s1"), server("s2")],
            "kv": {"PASS": "stored-value"},
            "templates": [
                saved("Acme again", "Acme_again", json!("s2")),
                saved("Acme nowhere", "Acme_nowhere", Value::Null),
                saved("Beta again", "Beta_again-{run}", json!("s1")),
                {"name": "Acme repeats", "server": "s1",
                 "request": {"image": "a", "job_key": "Acme_r", "repeat": {"after_secs": 60}}},
                {"name": "Full", "server": "s1", "request": {"image": "ghcr.io/example/full:1"}},
            ]
        })
        .to_string(),
    )
    .unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let screen = parse_screen_url("http://127.0.0.1:1/").unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), screen).unwrap();
    let now = crate::status::now_unix();
    web.monitor.set_reading(
        "s1",
        json!({"jobs": [
            {"id": "a1", "job_key": "Acme_guia-1", "phase": "running", "started_at": now - 600},
            {"id": "b1", "job_key": "Beta_nota-1", "phase": "running", "started_at": now - 60},
            {"id": "ra", "repeat_id": "rep-a", "phase": "running", "started_at": now - 60},
        ]}),
    );
    web.monitor.set_upcoming(
        "s1",
        json!({"slots_total": 4, "slots_used": 3, "slots_free": 1}),
        json!({"repeats": [
            {"id": "rep-a", "job_key": "Acme_runs", "state": "running", "job": "ra", "repeat": {"after_secs": 60}},
            {"id": "rep-w", "job_key": "Acme_waits", "label": "Guides", "state": "interval", "next_at": now + 900, "repeat": {"after_secs": 900}},
            {"id": "rep-b", "job_key": "Beta_waits", "label": "Guides", "state": "interval", "next_at": now + 900, "repeat": {"after_secs": 900}},
        ]}),
    );
    web.monitor.set_reading("s2", json!({"jobs": []}));
    web.monitor.set_upcoming(
        "s2",
        json!({"slots_total": 4, "slots_used": 0, "slots_free": 4, "draining": true}),
        json!({"repeats": [
            {"id": "rep-w2", "job_key": "Acme_waits", "state": "paused", "repeat": {"after_secs": 900}},
            {"id": "rep-h", "job_key": "Acme_held", "state": "interval", "repeat": {"after_secs": 900}},
        ]}),
    );
    let session = admin(&web).await;
    (web, dir, asked, session)
}

async fn posted(web: &Arc<Web>, session: &str, path: &str, form: Value) -> (StatusCode, Value) {
    let (status, _, answer, _) = page(web, Call::post(path, form).cookie(session)).await;
    (status, answer)
}

async fn key(web: &Arc<Web>, session: &str, form: Value) -> (String, String) {
    let (status, answer) = posted(web, session, "/api/web/agents", form).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    (
        answer["agent"]["id"].as_str().unwrap().to_string(),
        answer["key"].as_str().unwrap().to_string(),
    )
}

const EVERYTHING: fn() -> Value =
    || json!({"advance": true, "rerun": true, "screen": true, "cancel": true});

async fn owner(web: &Arc<Web>, session: &str) -> (String, String) {
    key(web, session, json!({"label": "Ops", "acts": EVERYTHING()})).await
}

/// A link by name with `can`, and a key of its client's agent.
async fn client(web: &Arc<Web>, session: &str, can: Value) -> (String, String, String) {
    let (status, made) = posted(
        web,
        session,
        "/api/web/shares",
        json!({"prefixes": ["Acme_"], "label": "Acme Ltd", "can": can}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let link = made["share"]["id"].as_str().unwrap().to_string();
    let (id, key) = key(web, session, json!({"label": "Acme's AI", "link": link})).await;
    (link, id, key)
}

async fn names(web: &Arc<Web>, key: &str) -> Vec<String> {
    let (_, answer) = legacy(web, key, "tools/list", json!({})).await;
    answer["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

/// The lines the stub was asked besides reads, taken.
fn writes(asked: &Asked) -> Vec<(String, Value)> {
    std::mem::take(&mut *asked.lock().unwrap())
        .into_iter()
        .filter(|(line, _)| !line.starts_with("GET "))
        .collect()
}

#[tokio::test]
async fn a_key_has_the_tools_of_its_ticks_and_no_other() {
    let (web, dir, asked, session) = fleet("acts-ticks").await;
    let reads = [
        "fleet_status",
        "server_status",
        "ended_jobs",
        "coming_up",
        "find_jobs",
    ];
    let (id, plain_key) = key(&web, &session, json!({"label": "Reads"})).await;
    // The screenshot is on by default, and changes nothing.
    assert_eq!(names(&web, &plain_key).await[..5], reads);
    assert_eq!(
        names(&web, &plain_key).await[5..],
        ["screenshot", "find_docs"]
    );
    let (_, hello) = legacy(&web, &plain_key, "initialize", json!({})).await;
    assert!(hello.to_string().contains("Nothing here can cancel"));
    for (name, arguments) in [
        ("start_early", json!({"repeat": "rep-w"})),
        ("run_again", json!({"saved": "Acme again"})),
        ("saved_requests", json!({})),
        ("job_screen", json!({"id": "a1"})),
        ("cancel_job", json!({"id": "a1"})),
        ("pause_server", json!({"server": "s1"})),
        ("resume_server", json!({"server": "s2"})),
        ("output_files", json!({"server": "s1"})),
        ("file_link", json!({"server": "s1", "file": "a.csv"})),
        // A client's alone.
        ("my_jobs", json!({})),
    ] {
        let call = json!({"name": name, "arguments": arguments});
        let (_, answer) = legacy(&web, &plain_key, "tools/call", call).await;
        assert!(answer["error"]["message"].is_string(), "{name}: {answer}");
    }
    assert!(writes(&asked).is_empty());

    // Each tick gives its own tools, from the next call.
    for (tick, tools) in [
        ("advance", &["start_early"][..]),
        ("rerun", &["saved_requests", "run_again"][..]),
        ("screen", &["job_screen"][..]),
        ("cancel", &["cancel_job"][..]),
        ("files", &["output_files", "file_link"][..]),
        ("pause", &["pause_server", "resume_server"][..]),
        ("log_link", &["log_link"][..]),
        ("hold", &["pause_repeat", "resume_repeat"][..]),
        ("clean", &["clean_server"][..]),
        ("beats", &["signs_of_life"][..]),
        (
            "sandbox",
            &["run_script", "run_servers", "run_status", "run_cancel"][..],
        ),
        ("apps", &[][..]),
    ] {
        let form = json!({"id": id, "logs": false, "acts": {tick: true, "print": false}});
        let (status, _) = posted(&web, &session, "/api/web/agents/permissions", form).await;
        assert_eq!(status, StatusCode::OK);
        let has = names(&web, &plain_key).await;
        assert_eq!(has[..5], reads);
        // Those of micro apps come after all the others.
        let after: &[&str] = match tick {
            "apps" => &super::super::app_tools::TOOLS,
            _ => &[],
        };
        let all = [tools, &["find_docs"][..], after].concat();
        assert_eq!(has[5..], all, "{tick}");
    }
    let (_, hello) = legacy(&web, &plain_key, "initialize", json!({})).await;
    assert!(hello.to_string().contains("Some tools act on real work"));
    // An act that does not exist is refused, not dropped.
    let form = json!({"id": id, "logs": false, "acts": {"everything": true}});
    let (status, _) = posted(&web, &session, "/api/web/agents/permissions", form).await;
    assert!(status.is_client_error());
    // What a tool says of itself: a client asks the person before a cancel.
    let (_, key) = owner(&web, &session).await;
    let (_, answer) = legacy(&web, &key, "tools/list", json!({})).await;
    for t in answer["result"]["tools"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        let hints = &t["annotations"];
        let acts = super::super::mcp::ACTS.contains(&name);
        assert_eq!(
            hints["readOnlyHint"],
            !acts || matches!(name, "screenshot" | "file_link" | "log_link"),
            "{name}"
        );
        assert_eq!(hints["destructiveHint"], name == "cancel_job", "{name}");
        assert_eq!(t["inputSchema"]["additionalProperties"], false, "{name}");
    }
    // On the disk, and again after a restart.
    let again = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(names(&again, &key).await.len(), 12);
}

#[tokio::test]
async fn a_repeat_starts_early_by_any_of_its_names() {
    let (web, dir, asked, session) = fleet("acts-early").await;
    let (_, key) = owner(&web, &session).await;
    let early = |what: Value| {
        let (web, key) = (web.clone(), key.clone());
        async move { tool(&web, &key, "start_early", what).await }
    };
    let out = early(json!({"repeat": "rep-w"})).await.unwrap();
    assert_eq!(out["started_early"], "Acme_waits");
    assert_eq!(out["server"], "s1");
    assert!(out["note"].as_str().unwrap().contains("next free slot"));
    early(json!({"repeat": "beta_WAITS"})).await.unwrap();
    let out = early(json!({"repeat": "Acme_held"})).await.unwrap();
    assert!(out["note"].as_str().unwrap().contains("server is paused"));
    let lines: Vec<String> = writes(&asked).into_iter().map(|(line, _)| line).collect();
    assert_eq!(
        lines,
        [
            "POST /v1/repeats/rep-w/run",
            "POST /v1/repeats/rep-b/run",
            "POST /v1/repeats/rep-h/run"
        ]
    );
    // One name of two repeats: which they are, and nothing done.
    let why = early(json!({"repeat": "Acme_waits"})).await.unwrap_err();
    assert!(
        why.contains("rep-w)") && why.contains("on s2 (rep-w2)"),
        "{why}"
    );
    let why = early(json!({"repeat": "Guides"})).await.unwrap_err();
    assert!(why.contains("\"2 repeats have"), "{why}");
    for (what, says) in [
        (json!({"repeat": "Acme_waits", "server": "s2"}), "paused"),
        (json!({"repeat": "Acme_runs"}), "running now"),
        (json!({"repeat": "Acme_"}), "no such repeat"),
        (json!({"repeat": "rep-w", "server": "s9"}), "s1, s2"),
        (json!({"repeat": "rep-w", "force": true}), "unknown field"),
    ] {
        let why = early(what).await.unwrap_err();
        assert!(why.contains(says), "{why}");
    }
    assert!(writes(&asked).is_empty());
    early(json!({"repeat": "Acme_waits", "server": "S1"}))
        .await
        .unwrap();
    // Every time, not once in a while.
    let log = access(&dir);
    assert_eq!(
        log.matches("mcp:start_early:s1/rep-w\"").count(),
        2,
        "{log}"
    );
}

#[tokio::test]
async fn a_request_runs_again_as_it_was_and_as_a_new_job() {
    let (web, dir, asked, session) = fleet("acts-again").await;
    let (_, key) = owner(&web, &session).await;
    let run = |what: Value| {
        let (web, key) = (web.clone(), key.clone());
        async move { tool(&web, &key, "run_again", what).await }
    };
    // Saved: by its name, its values put in on the way and never told.
    let list = tool(&web, &key, "saved_requests", json!({})).await.unwrap();
    let saved: Vec<&str> = list["saved_requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["saved"].as_str().unwrap())
        .collect();
    assert_eq!(saved, ["Acme again", "Acme nowhere", "Beta again", "Full"]);
    assert!(!list.to_string().contains("PASS"), "{list}");
    let out = run(json!({"saved": "acme again"})).await.unwrap();
    assert_eq!(out["server"], "s2");
    assert!(!out.to_string().contains("stored-value"));
    let sent = writes(&asked);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["env"]["P"], "stored-value");
    let first = sent[0].1["job_key"].as_str().unwrap();
    assert!(first.starts_with("Acme_again-20"), "{first}");
    assert_eq!(out["started"][0]["job_key"], first);
    // The same call twice is one run.
    let why = run(json!({"saved": "Acme again"})).await.unwrap_err();
    assert!(why.contains("not sent twice"), "{why}");
    // Its server, when it was saved for none.
    let why = run(json!({"saved": "Acme nowhere"})).await.unwrap_err();
    assert!(why.contains("which server"), "{why}");
    run(json!({"saved": "Acme nowhere", "server": "s1"}))
        .await
        .unwrap();
    // A refusal is told by its code, and may be asked again.
    for _ in 0..2 {
        let why = run(json!({"saved": "Full"})).await.unwrap_err();
        assert!(why.contains("429 slots_full"), "{why}");
        assert!(!why.contains("NEVER"), "{why}");
    }
    writes(&asked);

    // Pushed: the copy that job was, by its job_key.
    let note = |ids: &[&str], count: u32, request: Value| {
        web.monitor.note_sent_for_test("s1", ids, count, request)
    };
    note(
        &["sent-1", "sent-2"],
        2,
        json!({"image": "ghcr.io/example/robot:1", "job_key": "Acme_guia-{run}-{i}", "env": {"N": "{i}"}}),
    );
    note(
        &["sent-r"],
        1,
        json!({"image": "a", "repeat": {"after_secs": 60}}),
    );
    let out = run(json!({"id": "sent-2"})).await.unwrap();
    let sent = writes(&asked);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["env"]["N"], "2");
    let new = sent[0].1["job_key"].as_str().unwrap();
    assert!(
        new.starts_with("Acme_guia-20") && new.ends_with("-2"),
        "{new}"
    );
    assert_ne!(new, "Acme_guia-20261224-101010-2");
    // The job that made may be run again in its turn: it was pushed too.
    let id = out["started"][0]["id"].as_str().unwrap().to_string();
    run(json!({"id": id})).await.unwrap();
    writes(&asked);
    for (what, says) in [
        (json!({"id": "sent-1"}), "which one is not known"),
        (json!({"id": "sent-r"}), "start_early"),
        (json!({"id": "a1"}), "not pushed from this monitor"),
        (json!({"id": "../jobs"}), "whole id"),
        (json!({"saved": "Acme repeats"}), "no saved request"),
        (json!({}), "one of"),
        (json!({"id": "sent-2", "saved": "Full"}), "one of"),
        (json!({"saved": "Full", "request": {}}), "unknown field"),
        (json!({"saved": "Full", "env": {"A": "b"}}), "unknown field"),
    ] {
        let why = run(what).await.unwrap_err();
        assert!(why.contains(says), "{why}");
    }
    assert!(writes(&asked).is_empty());
    let log = access(&dir);
    assert!(log.contains("mcp:run_again:s2/saved Acme again"), "{log}");
    assert!(!log.contains("stored-value"));
}

#[tokio::test]
async fn a_screen_is_a_link_to_watch_that_ends_with_the_job_or_the_right() {
    let (web, dir, asked, session) = fleet("acts-screen").await;
    let (id, key) = owner(&web, &session).await;
    let out = tool(&web, &key, "job_screen", json!({"id": "a1"}))
        .await
        .unwrap();
    let link = out["watch"].as_str().unwrap().to_string();
    let secret = link.strip_prefix("https://panel.example.com/w/").unwrap();
    assert_eq!(out["to_control"], "https://panel.example.com/#server=s1");
    assert!(matches!(web.watch_at(secret), WatchAt::Running(_, job) if job == "a1"));
    let log = access(&dir);
    assert!(log.contains("mcp:job_screen:s1/a1:") && !log.contains(secret));
    // A repeat's run, which has no job_key.
    let out = tool(&web, &key, "job_screen", json!({"id": "ra"}))
        .await
        .unwrap();
    let run = out["watch"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap()
        .to_string();
    assert!(matches!(web.watch_at(&run), WatchAt::Running(w, _) if w.job_key == "Acme_runs"));
    for (id, says) in [
        ("b1", "no screen"),
        ("gone", "no such job"),
        ("a/b", "whole id"),
    ] {
        let why = tool(&web, &key, "job_screen", json!({"id": id}))
            .await
            .unwrap_err();
        assert!(why.contains(says), "{why}");
    }
    assert!(writes(&asked).is_empty());
    // The job ends: so does its link, and it stays so.
    let now = crate::status::now_unix();
    web.monitor.set_reading(
        "s1",
        json!({"jobs": [{"id": "a1", "job_key": "Acme_guia-1"}]}),
    );
    web.sweep_watches(now);
    assert!(matches!(web.watch_at(&run), WatchAt::Ended(_)));
    assert!(matches!(web.watch_at(secret), WatchAt::Running(..)));
    // The tick goes: the link it made goes with it.
    let form = json!({"id": id, "logs": true, "acts": {"advance": true}});
    posted(&web, &session, "/api/web/agents/permissions", form).await;
    assert!(matches!(web.watch_at(secret), WatchAt::Ended(_)));
    // A panel with no name for screens says so.
    let web = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    web.monitor
        .set_reading("s1", json!({"jobs": [{"id": "a1"}]}));
    let form = json!({"id": id, "logs": true, "acts": EVERYTHING()});
    let session = admin(&web).await;
    posted(&web, &session, "/api/web/agents/permissions", form).await;
    let why = tool(&web, &key, "job_screen", json!({"id": "a1"}))
        .await
        .unwrap_err();
    assert!(why.contains("MONITOR_SCREEN_URL"), "{why}");
}

#[tokio::test]
async fn a_server_is_paused_and_resumed_by_a_key_that_may() {
    let (web, dir, asked, session) = fleet("acts-pause").await;
    let form = json!({"label": "Ops", "acts": {"pause": true}});
    let (_, key) = key(&web, &session, form).await;
    let (_, hello) = legacy(&web, &key, "initialize", json!({})).await;
    assert!(hello.to_string().contains("Some tools act on real work"));
    let out = tool(&web, &key, "pause_server", json!({"server": "S1"}))
        .await
        .unwrap();
    assert_eq!(
        (&out["paused"], &out["still_running"]),
        (&json!("s1"), &json!(3))
    );
    let out = tool(&web, &key, "resume_server", json!({"server": "s2"}))
        .await
        .unwrap();
    assert_eq!(out["resumed"], "s2");
    let line = |draining: bool| ("POST /v1/drain".to_string(), json!({"draining": draining}));
    assert_eq!(writes(&asked), [line(true), line(false)]);
    let log = access(&dir);
    assert!(log.contains("mcp:pause_server:s1") && log.contains("mcp:resume_server:s2"));
    for wrong in [json!({}), json!({"server": "s9"}), json!({"server": ""})] {
        assert!(tool(&web, &key, "pause_server", wrong).await.is_err());
    }
    assert!(writes(&asked).is_empty());

    // The monitor empties it for an update: it would resume it by itself.
    let form = json!({"names": ["s1"]});
    let (status, answer) = posted(&web, &session, "/api/rollout", form).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let ask = json!({"server": "s1"});
    let why = tool(&web, &key, "pause_server", ask.clone())
        .await
        .unwrap_err();
    assert!(why.contains("updating or restarting"), "{why}");
    assert!(tool(&web, &key, "resume_server", ask).await.is_ok());
}

#[tokio::test]
async fn what_starts_next_is_told_across_the_servers() {
    let (web, _, _, session) = fleet("acts-next").await;
    let (_, key) = key(&web, &session, json!({"label": "Reads"})).await;
    let now = crate::status::now_unix();
    web.monitor.set_upcoming(
        "s2",
        json!({"slots_total": 4, "slots_used": 0, "slots_free": 4, "draining": true}),
        json!({"repeats": [
            {"id": "p", "job_key": "Acme_waits", "state": "paused", "repeat": {"after_secs": 900}},
            {"id": "soon", "job_key": "Acme_night", "state": "interval", "next_at": now + 300,
             "repeat": {"cron": "0 23 * * *"}, "note": "NEVER", "concurrency_key": "NEVER"},
            {"id": "far", "job_key": "Acme_month", "state": "interval", "next_at": now + 20 * 86_400, "repeat": {"cron": "0 8 1 * *"}},
        ]}),
    );
    let ids = |v: &Value| -> Vec<String> {
        let rows = v.as_array().unwrap().iter();
        rows.map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    };
    let out = tool(&web, &key, "coming_up", json!({})).await.unwrap();
    // The soonest first, whichever its server.
    assert_eq!(ids(&out["starting"]), ["soon", "rep-w", "rep-b"]);
    assert_eq!(ids(&out["running_now"]), ["rep-a"]);
    assert_eq!(ids(&out["paused"]), ["p"]);
    assert_eq!(out["after_that"], 1);
    assert_eq!(out["servers_paused"], json!(["s2"]));
    assert_eq!(out["servers_not_read"], json!([]));
    let first = &out["starting"][0];
    assert_eq!(first["cron"], "0 23 * * *");
    assert!(first["waits_for"].as_str().unwrap().contains("paused"));
    assert!(!out.to_string().contains("NEVER"));
    assert_eq!(out["starting"][1]["every_secs"], 900);
    assert!(out["starting"][1]["waits_for"].is_null());

    let near = json!({"hours": 1, "server": "s1", "job_key_starts": "Beta_"});
    let out = tool(&web, &key, "coming_up", near).await.unwrap();
    assert_eq!(ids(&out["starting"]), ["rep-b"]);
    assert_eq!(out["servers_paused"], json!([]));
    for wrong in [
        json!({"hours": 0}),
        json!({"hours": 169}),
        json!({"server": "s9"}),
    ] {
        assert!(tool(&web, &key, "coming_up", wrong).await.is_err());
    }
    // One whose repeats were not read is named, not left out in silence.
    web.monitor.fail_repeats("s2");
    let out = tool(&web, &key, "coming_up", json!({})).await.unwrap();
    assert_eq!(out["servers_not_read"], json!(["s2"]));
    assert_eq!(ids(&out["starting"]), ["rep-w", "rep-b"]);
}

#[tokio::test]
async fn a_key_acts_so_many_times_an_hour() {
    let (web, _, asked, session) = fleet("acts-hour").await;
    let (id, key) = owner(&web, &session).await;
    let out = tool(&web, &key, "cancel_job", json!({"id": "a1"}))
        .await
        .unwrap();
    assert_eq!(out["cancelled"], "a1");
    assert_eq!(writes(&asked)[0].0, "DELETE /v1/jobs/a1");
    // One that was refused before the server does not count.
    tool(&web, &key, "cancel_job", json!({"id": "gone"}))
        .await
        .unwrap_err();
    for _ in 1..ACTS_PER_HOUR {
        tool(&web, &key, "start_early", json!({"repeat": "rep-w"}))
            .await
            .unwrap();
    }
    writes(&asked);
    let why = tool(&web, &key, "cancel_job", json!({"id": "a1"}))
        .await
        .unwrap_err();
    assert!(why.contains("30 are allowed"), "{why}");
    assert!(writes(&asked).is_empty());
    // It still reads, and another key still acts.
    tool(&web, &key, "fleet_status", json!({})).await.unwrap();
    let (_, other) = owner(&web, &session).await;
    tool(&web, &other, "cancel_job", json!({"id": "a1"}))
        .await
        .unwrap();
    // An hour later it acts again.
    let now = crate::status::now_unix();
    assert!(web.may_act(&id, 1, now).is_err());
    assert!(web.may_act(&id, 1, now + 3601).is_ok());
}

#[tokio::test]
async fn a_clients_agent_reaches_what_its_link_does_and_nothing_else() {
    let (web, dir, asked, session) = fleet("acts-client").await;
    let all = json!({"logs": true, "screen": true, "cancel": true, "upcoming": true, "advance": true, "rerun": true});
    let (link, _, key) = client(&web, &session, all).await;
    assert_eq!(
        names(&web, &key).await,
        [
            "my_jobs",
            "start_early",
            "saved_requests",
            "run_again",
            "job_screen",
            "cancel_job",
            "job_log"
        ]
    );
    // The owner's tools are unknown to it.
    for name in ["fleet_status", "server_status", "ended_jobs"] {
        let call = json!({"name": name, "arguments": {}});
        let (_, answer) = legacy(&web, &key, "tools/call", call).await;
        assert!(answer["error"].is_object(), "{name}: {answer}");
    }
    let mine = tool(&web, &key, "my_jobs", json!({})).await.unwrap();
    assert_eq!(mine["client"], "Acme Ltd");
    assert_eq!(mine["running"].as_array().unwrap().len(), 2);
    assert_eq!(mine["repeats"].as_array().unwrap().len(), 4);
    let saved = tool(&web, &key, "saved_requests", json!({})).await.unwrap();
    assert_eq!(saved["saved_requests"], json!([{"saved": "Acme again"}]));

    // By the reference it was given, and by name.
    let waits = mine["repeats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "Guides")
        .unwrap()["repeat"]
        .clone();
    let started = tool(&web, &key, "start_early", json!({"repeat": waits}))
        .await
        .unwrap();
    let ran = tool(&web, &key, "run_again", json!({"saved": "Acme again"}))
        .await
        .unwrap();
    let screen = tool(&web, &key, "job_screen", json!({"id": "a1"}))
        .await
        .unwrap();
    let log = tool(&web, &key, "job_log", json!({"id": "a1", "lines": 1}))
        .await
        .unwrap();
    assert_eq!(log["log"], "two");
    let lines: Vec<String> = writes(&asked).into_iter().map(|(line, _)| line).collect();
    assert_eq!(lines, ["POST /v1/repeats/rep-w/run", "POST /v1/jobs"]);
    let why = tool(&web, &key, "start_early", json!({"repeat": "Acme_waits"}))
        .await
        .unwrap_err();
    for said in [&mine, &saved, &started, &ran, &screen, &log, &json!(why)] {
        for never in [
            "Beta",
            "\"s1\"",
            "\"s2\"",
            "on s1",
            "rep-w",
            "NEVER",
            "stored-value",
            "to_control",
            "127.0.0.1",
        ] {
            assert!(!said.to_string().contains(never), "{never} in {said}");
        }
    }

    // Another client's, by whatever name.
    for (name, arguments) in [
        ("start_early", json!({"repeat": "Beta_waits"})),
        ("start_early", json!({"repeat": "rep-b"})),
        (
            "start_early",
            json!({"repeat": "Acme_waits", "server": "s1"}),
        ),
        ("run_again", json!({"saved": "Beta again"})),
        ("run_again", json!({"saved": "Full"})),
        ("run_again", json!({"id": "a1"})),
        ("job_screen", json!({"id": "b1"})),
        ("cancel_job", json!({"id": "b1"})),
        ("job_log", json!({"id": "b1"})),
    ] {
        let why = tool(&web, &key, name, arguments).await.unwrap_err();
        assert!(
            !why.contains("s1") && !why.contains("Beta_"),
            "{name}: {why}"
        );
    }
    assert!(writes(&asked).is_empty());
    tool(&web, &key, "cancel_job", json!({"id": "a1"}))
        .await
        .unwrap();
    assert_eq!(writes(&asked)[0].0, "DELETE /v1/jobs/a1");

    // The link is what says: a tick off there holds at the next call, and
    // a screen it opened closes.
    let secret = screen["watch"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap();
    assert!(matches!(web.watch_at(secret), WatchAt::Running(..)));
    let form = json!({"id": link, "can": {"logs": false}});
    let (status, said) = posted(&web, &session, "/api/web/shares/permissions", form).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(names(&web, &key).await, ["my_jobs"]);
    assert!(matches!(web.watch_at(secret), WatchAt::Ended(_)));
    // Revoked: the key goes with it, from the disk too.
    posted(
        &web,
        &session,
        "/api/web/shares/revoke",
        json!({"id": link}),
    )
    .await;
    let (status, _) = legacy(&web, &key, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let kept = std::fs::read_to_string(dir.join("web-agents.json")).unwrap();
    assert!(!kept.contains(&link), "{kept}");
}

#[tokio::test]
async fn a_clients_key_says_nothing_of_its_own_and_ends_with_its_link() {
    let (web, _, _, session) = fleet("acts-link").await;
    let (link, id, key) = client(&web, &session, json!({"logs": false, "upcoming": false})).await;
    // Without what comes next, only what runs.
    let mine = tool(&web, &key, "my_jobs", json!({})).await.unwrap();
    assert!(
        mine["repeats"].is_null() && mine["running"].is_array(),
        "{mine}"
    );
    for (form, wanted) in [
        (json!({"label": "x", "link": "0000"}), StatusCode::NOT_FOUND),
        (
            json!({"label": "x", "link": link, "logs": true}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"label": "x", "link": link, "acts": {"cancel": true}}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, said) = posted(&web, &session, "/api/web/agents", form).await;
        assert_eq!(status, wanted, "{said}");
    }
    let form = json!({"id": id, "logs": true, "acts": EVERYTHING()});
    let (status, _) = posted(&web, &session, "/api/web/agents/permissions", form).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(names(&web, &key).await, ["my_jobs"]);
    // The link ran out: the key opens nothing.
    let now = crate::status::now_unix();
    web.shares.lock().unwrap()[0].expires = Some(now - 1);
    let (status, _) = legacy(&web, &key, "tools/list", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_owners_agent_asks_for_one_clients_work() {
    let (web, _, _, session) = fleet("acts-filter").await;
    let (_, key) = owner(&web, &session).await;
    let all = tool(&web, &key, "fleet_status", json!({})).await.unwrap();
    assert_eq!(all["running"].as_array().unwrap().len(), 3);
    let acme = tool(
        &web,
        &key,
        "fleet_status",
        json!({"job_key_starts": "Acme_"}),
    )
    .await
    .unwrap();
    // A repeat's run by its repeat's name, which it says.
    let mut keys: Vec<&str> = acme["running"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["job_key"].as_str().unwrap())
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["Acme_guia-1", "Acme_runs"]);
    assert!(!acme.to_string().contains("Beta_"), "{acme}");
}

#[test]
fn a_copy_of_a_burst_is_known_by_its_key() {
    let of = |key: &str, count, had: Option<&str>| copy_of(&json!({"job_key": key}), count, had);
    assert_eq!(of("x", 1, None), Some(1));
    assert_eq!(of("k-{i}", 12, Some("k-11")), Some(11));
    assert_eq!(of("k-{run}-{i}", 12, Some("k-20261224-101010-1")), Some(1));
    assert_eq!(
        of("k-{run}-{i}", 12, Some("k-20261224-101010-11")),
        Some(11)
    );
    assert_eq!(of("k-{i}", 3, Some("k-4")), None);
    assert_eq!(of("k-{i}", 3, None), None);
    assert_eq!(copy_of(&json!({}), 3, Some("k-1")), None);
    // Its key stays its client's, and is new each time.
    assert_eq!(
        renewed(json!({"job_key": "Acme_a"}))["job_key"],
        "Acme_a-{run}"
    );
    assert_eq!(renewed(json!({"job_key": "a-{run}"}))["job_key"], "a-{run}");
    assert!(renewed(json!({}))["job_key"].is_null());
}
