use super::super::mcp::tests::{access, legacy, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use axum::extract::Request;

type Asked = Arc<Mutex<Vec<String>>>;

/// Two servers, one that answers and one that does not; every act the
/// first is asked for is written down.
async fn fleet(name: &str, acts: Value) -> (Arc<Web>, PathBuf, String, Asked) {
    let now = crate::status::now_unix();
    let asked: Asked = Default::default();
    let seen = asked.clone();
    let app = Router::new().fallback(move |request: Request| {
        let seen = seen.clone();
        async move {
            let (method, uri) = (request.method().clone(), request.uri().clone());
            let body = axum::body::to_bytes(request.into_body(), 1 << 16)
                .await
                .unwrap();
            let body = String::from_utf8(body.to_vec()).unwrap();
            if method == Method::POST {
                seen.lock().unwrap().push(format!("{} {body}", uri.path()));
            }
            let job = |id: &str, key: &str, ago: i64, code: i64| {
                json!({"id": id, "job_key": key, "started_at": now - ago - 30, "ended_at": now - ago,
                    "exit_code": code, "reason": "exited"})
            };
            let mut of_repeat = job("r1", "-", 600, 1);
            of_repeat["job_key"] = Value::Null;
            of_repeat["repeat_id"] = json!("rep1");
            match (method, uri.path()) {
                (Method::GET, "/v1/jobs") => Json(json!({"jobs": [
                    of_repeat,
                    job("p3", "Acme_Relatório-20261229-3", 700, 0),
                    job("p2", "Acme_Relatório-20261229-2", 800, 3),
                    job("p1", "Beta_nota-1", 900, 0),
                ]}))
                .into_response(),
                (Method::GET, "/v1/repeats/rep1/manage") => Json(json!({
                    "id": "rep1", "revision": 7, "paused": false,
                    "history": {"recent": [
                        {"id": "r1", "started_at": now - 630, "ended_at": now - 600, "exit_code": 1, "reason": "exited"},
                        {"id": "r0", "started_at": now - 90_000, "ended_at": now - 89_000, "exit_code": 0, "reason": "exited"},
                    ]},
                }))
                .into_response(),
                (Method::GET, "/v1/repeats/rep2/manage") => {
                    Json(json!({"id": "rep2", "revision": 2, "paused": true, "history": {}}))
                        .into_response()
                }
                (Method::POST, "/v1/maintenance/cleanup") => {
                    if seen.lock().unwrap().len() > 1 {
                        let busy = json!({"code": "JOBS_RUNNING", "running": 1});
                        return (StatusCode::CONFLICT, Json(busy)).into_response();
                    }
                    Json(json!({"images": 2, "errors": 0})).into_response()
                }
                _ => Json(json!({"ok": true})).into_response(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = temp_dir(name);
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": [
            {"name": "box", "url": format!("http://127.0.0.1:{port}"), "token": "TOKEN-ONE-0123456789"},
            {"name": "quiet", "url": "http://127.0.0.1:1", "token": "TOKEN-ONE-0123456789"},
        ]})
        .to_string(),
    )
    .unwrap();
    let web = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    web.monitor.set_reading(
        "box",
        json!({"jobs": [{"id": "p4", "job_key": "Acme_Relatório-20261229-4", "phase": "running",
            "started_at": now - 600, "last_output_at": now - 240}]}),
    );
    web.monitor.set_upcoming(
        "box",
        json!({"slots_total": 4}),
        json!({"repeats": [
            {"id": "rep1", "job_key": "acme-bank-daily", "label": "Acme Extração Banco", "state": "interval",
             "runs": 5, "runs_today": 1, "next_at": now + 900, "last_started_at": now - 630,
             "metadata": {"client": "Acme Ltd"}, "repeat": {"after_secs": 900}},
            {"id": "rep2", "job_key": "beta-daily", "label": "Beta", "state": "paused",
             "runs": 0, "repeat": {"after_secs": 900}},
        ]}),
    );
    let session = admin(&web).await;
    let (_, _, made, _) = page(
        &web,
        Call::post("/api/web/agents", json!({"label": "Ops", "acts": acts})).cookie(&session),
    )
    .await;
    let key = made["key"].as_str().unwrap().to_string();
    (web, dir, key, asked)
}

#[test]
fn a_name_is_found_by_any_words_and_a_run_by_its_start() {
    assert_eq!(
        words_of("  Extração, BANCO-do_brasil "),
        ["extracao", "banco", "do", "brasil"]
    );
    let words = words_of("banco acme");
    assert!(has(&words, &[&json!("Acme Extração Banco"), &Value::Null]));
    // The words may be in different fields, and all must be there.
    assert!(has(&words, &[&json!("banco"), &json!("Acme_1")]));
    assert!(!has(&words, &[&json!("Beta banco")]));
    assert_eq!(stem("Acme_guia-20261224-101010-2"), "Acme_guia");
    assert_eq!(stem("2026-12"), "2026-12");
}

#[tokio::test]
async fn did_it_run_is_answered_for_every_job_of_that_name() {
    let (web, _, key, _) = fleet("ops-find", json!({})).await;
    let find = |words: &str| {
        let (web, key, asked) = (web.clone(), key.clone(), json!({"words": words}));
        async move { tool(&web, &key, "find_jobs", asked).await }
    };
    // A repeat, by its client and a word without its accent.
    let out = find("EXTRACAO acme").await.unwrap();
    assert_eq!(out["jobs"].as_array().unwrap().len(), 1, "{out}");
    let one = &out["jobs"][0];
    assert_eq!(one["name"], "Acme Extração Banco");
    assert_eq!(one["server"], "box");
    assert!(one["next_at"].is_string());
    // The run its server's list has, and the older one its own history has.
    let runs = one["last_runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{one}");
    assert_eq!(
        (&runs[0]["id"], &runs[0]["result"]),
        (&json!("r1"), &json!("failed"))
    );
    assert_eq!(runs[0]["exit_code"], 1);
    assert_eq!(
        (&runs[1]["id"], &runs[1]["result"]),
        (&json!("r0"), &json!("ok"))
    );
    // The server that did not answer is named.
    assert_eq!(out["servers_not_read"], json!(["quiet"]));

    // Pushed jobs are one task, the running one with its quiet time.
    let out = find("relatorio").await.unwrap();
    assert_eq!(out["jobs"].as_array().unwrap().len(), 1, "{out}");
    let one = &out["jobs"][0];
    assert_eq!(one["running_now"][0]["id"], "p4");
    assert_eq!(one["running_now"][0]["quiet_minutes"], 4);
    assert_eq!(one["runs_last_24h"], 3);
    let ids: Vec<&Value> = one["last_runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["id"])
        .collect();
    assert_eq!(ids, [&json!("p3"), &json!("p2")]);

    // Several with the word: all of them.
    assert_eq!(
        find("acme").await.unwrap()["jobs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Not found is not "did not run" while a server is silent.
    let out = find("gamma").await.unwrap();
    assert!(out["note"]
        .as_str()
        .unwrap()
        .contains("Do not say that it did not run"));
    assert!(find(" - ").await.is_err());
}

#[tokio::test]
async fn a_repeat_is_held_and_a_server_cleaned_only_with_its_tick() {
    let (web, dir, key, asked) = fleet("ops-acts", json!({"hold": true, "clean": true})).await;
    let act = |name: &'static str, what: Value| {
        let (web, key) = (web.clone(), key.clone());
        async move { tool(&web, &key, name, what).await }
    };
    let out = act(
        "pause_repeat",
        json!({"repeat": "acme extração banco", "hours": 2}),
    )
    .await
    .unwrap();
    assert_eq!(out["paused"], "acme-bank-daily");
    assert!(out["until"].is_string());
    act("resume_repeat", json!({"repeat": "rep2"}))
        .await
        .unwrap();
    {
        let mut asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        assert!(asked[0].starts_with("/v1/repeats/rep1/manage {"));
        assert!(asked[0].contains(r#""revision":7"#) && asked[0].contains(r#""until":"#));
        assert!(asked[1].contains(r#""paused":false"#));
        asked.clear();
    }
    // Already so: nothing is sent.
    assert!(act("pause_repeat", json!({"repeat": "rep2"}))
        .await
        .is_err());
    assert!(act("resume_repeat", json!({"repeat": "rep1"}))
        .await
        .is_err());
    assert!(act("resume_repeat", json!({"repeat": "rep2", "hours": 2}))
        .await
        .is_err());
    assert!(act("pause_repeat", json!({"repeat": "rep1", "hours": 0}))
        .await
        .is_err());
    assert!(asked.lock().unwrap().is_empty());

    let out = act("clean_server", json!({"server": "box"})).await.unwrap();
    assert_eq!(out["images_removed"], 2);
    let why = act("clean_server", json!({"server": "box"}))
        .await
        .unwrap_err();
    assert!(why.contains("jobs running"), "{why}");
    assert!(act("clean_server", json!({"server": "quiet"}))
        .await
        .is_err());

    let log = access(&dir);
    for what in [
        "pause_repeat:box/rep1",
        "resume_repeat:box/rep2",
        "clean_server:box",
    ] {
        assert!(log.contains(&format!("mcp:{what}")), "{what}");
    }
}

#[tokio::test]
async fn an_agent_without_the_ticks_has_none_of_it() {
    let (web, _, key, asked) = fleet("ops-none", json!({})).await;
    let (_, list) = legacy(&web, &key, "tools/list", json!({})).await;
    let list = list.to_string();
    assert!(list.contains("find_jobs"));
    for (name, what) in [
        ("log_link", json!({"id": "p1"})),
        ("pause_repeat", json!({"repeat": "rep1"})),
        ("resume_repeat", json!({"repeat": "rep2"})),
        ("clean_server", json!({"server": "box"})),
        ("signs_of_life", json!({})),
        ("run_script", json!({"code": "print(1)"})),
    ] {
        assert!(!list.contains(name), "{name}");
        let call = json!({"name": name, "arguments": what});
        let (_, answer) = legacy(&web, &key, "tools/call", call).await;
        assert!(answer["error"]["message"].is_string(), "{name}: {answer}");
    }
    assert!(asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_signs_of_life_come_without_addresses() {
    let (web, _, key, _) = fleet("ops-beats", json!({"beats": true})).await;
    let sign = Call::get("/beat?script=Gamma_night&machine=far-pc");
    assert!(page(&web, sign).await.0.is_success());
    let out = tool(&web, &key, "signs_of_life", json!({})).await.unwrap();
    assert_eq!(out["scripts"][0]["script"], "Gamma_night", "{out}");
    assert!(out["scripts"][0].get("from").is_none());
}
