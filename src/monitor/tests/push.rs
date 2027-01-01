//! What is sent: a burst, a schedule, a repeat, values and templates.

use super::*;

#[cfg(unix)]
#[tokio::test]
async fn environment_check_uses_real_python_and_the_normal_kv_path_without_disclosing_values() {
    let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
    let dir = temp_dir("env-check");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    answer(
        &app,
        local(
            "POST",
            "/api/servers",
            Some(json!({"name":"s1","url":url,"token":TOKEN})),
        ),
    )
    .await;
    let secret = " \"ação\\$=\r\n{i}{run} ";
    answer(
        &app,
        local(
            "POST",
            "/api/kv",
            Some(json!({"name":"KEY","value":secret})),
        ),
    )
    .await;
    let request = json!({"image":"alpine", "env":{"API_KEY":"{{kv.KEY}}", "EMPTY":"", "EQUALS":"a=b=c", "COPY":"{i}"}, "repeat":{"after_secs":60}, "callback_url":"https://callback.example.com/secret"});
    let (status, start) = answer(
        &app,
        local(
            "POST",
            "/api/env/check",
            Some(json!({"name":"s1","request":request})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let id = start["id"].as_str().unwrap();
    launcher.settled().await;
    let spec = mock.specs().await.pop().unwrap();
    assert!(
        spec.env.iter().any(|v| v == &format!("API_KEY={secret}")),
        "stored values are not numbered or trimmed"
    );
    assert!(spec.env.iter().any(|v| v == "COPY=1"));
    let command = spec.command.as_ref().unwrap();
    let mut child = std::process::Command::new(&command[0]);
    child.args(&command[1..]);
    for pair in &spec.env {
        let (name, value) = pair.split_once('=').unwrap();
        child.env(name, value);
    }
    let output = child.output().unwrap();
    assert!(output.status.success());
    let logs = String::from_utf8(output.stdout).unwrap();
    assert!(!logs.contains(secret));
    mock.set_output(id, &logs).await;
    mock.stop(id, 0).await;
    launcher.reap_once().await.unwrap();
    let (_, result) = answer(
        &app,
        local(
            "POST",
            "/api/env/result",
            Some(json!({"name":"s1","id":id})),
        ),
    )
    .await;
    assert_eq!(result["state"], "complete", "{result}");
    assert!(result["variables"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["state"] == "equal"));
    assert!(!result.to_string().contains(secret));
    assert_eq!(launcher.store().repeat_count().unwrap(), 0);
    assert!(launcher
        .store()
        .get(id)
        .unwrap()
        .unwrap()
        .callback_url
        .is_none());
    assert!(
        !dir.join(SENT_FILE).exists(),
        "diagnostic values are not saved as a pushed request"
    );
    let result = answer(
        &app,
        local(
            "POST",
            "/api/env/result",
            Some(json!({"name":"other","id":id})),
        ),
    )
    .await;
    assert_eq!(result.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn required_env_is_checked_on_resolved_values_before_any_job_is_sent() {
    let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
    let monitor = Monitor::open(&temp_dir("required-env"), None).unwrap();
    let app = router(monitor.clone());
    answer(
        &app,
        local(
            "POST",
            "/api/servers",
            Some(json!({"name":"s1","url":url,"token":TOKEN})),
        ),
    )
    .await;
    let mut push =
        json!({"name":"s1","required_env":{"KEY":false},"request":{"image":"alpine","env":{}}});
    for value in [
        Value::Null,
        json!(""),
        json!("{{kv.MISSING}}"),
        json!("{{ $json.missing }}"),
    ] {
        push["request"]["env"]["KEY"] = value;
        let (status, _) = answer(&app, local("POST", "/api/push", Some(push.clone()))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(mock.start_count().await, 0);
    push["required_env"]["KEY"] = json!(true);
    push["request"]["env"]["KEY"] = json!("");
    let (_, out) = answer(&app, local("POST", "/api/push", Some(push))).await;
    assert_eq!(out["accepted"], 1, "{out}");
    launcher.settled().await;
    assert!(mock.specs().await[0].env.iter().any(|v| v == "KEY="));
    let old: Template =
        serde_json::from_value(json!({"name":"old","request":{"image":"alpine"}})).unwrap();
    assert!(old.required_env.is_empty());
}

#[tokio::test]
async fn proxy_errors_are_structured_and_cancellation_readback_is_independent() {
    use axum::routing::{delete, get};
    let ids = Arc::new(Mutex::new(Vec::new()));
    let saved = ids.clone();
    let malformed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mode = malformed.clone();
    let upstream = Router::new()
        .route(
            "/v1/repeats/{id}",
            delete(move |headers: HeaderMap| {
                let saved = saved.clone();
                async move {
                    saved
                        .lock()
                        .unwrap()
                        .push(headers["x-request-id"].to_str().unwrap().to_string());
                    (
                        StatusCode::BAD_GATEWAY,
                        [("cf-ray", "test-ray"), ("retry-after", "10")],
                        "<html>Cloudflare failure</html>",
                    )
                }
            })
            .get(move || {
                let mode = mode.clone();
                async move {
                    if mode.load(std::sync::atomic::Ordering::Relaxed) {
                        (
                            StatusCode::NOT_FOUND,
                            "<html>proxy has no such route</html>",
                        )
                            .into_response()
                    } else {
                        (
                            StatusCode::NOT_FOUND,
                            Json(json!({"error":"no such repeat"})),
                        )
                            .into_response()
                    }
                }
            }),
        )
        .route("/v1/jobs", get(|| async { Json(json!({"jobs":[]})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let monitor = Monitor::open(&temp_dir("html-error"), None).unwrap();
    let app = router(monitor);
    answer(
        &app,
        local(
            "POST",
            "/api/servers",
            Some(json!({"name":"s1","url":url,"token":TOKEN})),
        ),
    )
    .await;
    let form = json!({"name":"s1","id":"a".repeat(32)});
    let (status, out) = answer(&app, local("POST", "/api/repeats/stop", Some(form.clone()))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(out["upstream_status"], 502);
    assert_eq!(out["cf_ray"], "test-ray");
    assert_eq!(out["retry_after"], 10);
    assert_eq!(out["safe_to_retry"], false);
    assert_eq!(out["outcome"], "unknown");
    assert!(!out.to_string().contains("<html>"));
    assert_eq!(out["request_id"], ids.lock().unwrap()[0]);
    let (_, check) = answer(
        &app,
        local("POST", "/api/repeats/check", Some(form.clone())),
    )
    .await;
    assert_eq!(check["repeat_removed"], true);
    assert_eq!(check["job_ended"], true);
    malformed.store(true, std::sync::atomic::Ordering::Relaxed);
    let (_, unknown) = answer(&app, local("POST", "/api/repeats/check", Some(form))).await;
    assert_eq!(
        unknown["repeat_removed"],
        Value::Null,
        "proxy HTML 404 is not a worker confirmation"
    );
    assert_eq!(
        ids.lock().unwrap().len(),
        1,
        "state reads never resend cancellation"
    );
}

#[test]
fn a_burst_numbers_every_copy_and_needs_i_in_a_shared_job_key() {
    let request = json!({"image": "alpine", "job_key": "lote-{i}", "env": {"N": "{i}"}, "command": ["echo", "{i}"], "cpu": 1});
    let third = numbered(&request, 3, "r1");
    assert_eq!(third["job_key"], "lote-3");
    assert_eq!(third["env"]["N"], "3");
    assert_eq!(third["command"][1], "3");
    assert_eq!(third["cpu"], 1);
    assert!(burst_checked(&request, 40).is_ok());
    assert!(burst_checked(&json!({"image": "alpine", "job_key": "same"}), 1).is_ok());
    let err = burst_checked(&json!({"image": "alpine", "job_key": "same"}), 2).unwrap_err();
    assert!(err.contains("{i}"), "{err}");
    assert!(
        burst_checked(&json!({"image": "alpine"}), 2).is_ok(),
        "no job_key: new jobs"
    );
    assert!(burst_checked(&json!({"job_key": "x"}), 1).is_err());
    assert!(burst_checked(&json!(["alpine"]), 1).is_err());
    assert!(burst_checked(&request, 0).is_err());
    assert!(burst_checked(&request, MAX_BURST + 1).is_err());

    let run = numbered(
        &json!({"job_key": "teste-{run}-{i}", "env": {"R": "{run}"}}),
        2,
        "20261130-142205",
    );
    assert_eq!(run["job_key"], "teste-20261130-142205-2");
    assert_eq!(run["env"]["R"], "20261130-142205");
    assert_eq!(run_id(1_700_000_000), "20231114-221320");
}

#[test]
fn a_managed_definition_becomes_a_request_with_its_secrets_as_kv_names() {
    let definition = json!({
        "name": "rpa", "image": "ghcr.io/owner/rpa:1", "command": ["python", "run.py"],
        "env": {"MODE": "prod"}, "secret_env": {"API_TOKEN": null},
        "cpu": 1.5, "memory": "2g", "shm": null, "timeout_secs": 1800,
        "policy": "interval", "interval_secs": 600, "enabled": true,
    });
    let (request, secrets) = request_of(&definition);
    assert_eq!(secrets, vec!["API_TOKEN"]);
    assert_eq!(
        request,
        json!({
            "image": "ghcr.io/owner/rpa:1", "job_key": "rpa-{i}", "command": ["python", "run.py"],
            "cpu": 1.5, "memory": "2g", "timeout_secs": 1800,
            "env": {"MODE": "prod", "API_TOKEN": "{{kv.API_TOKEN}}"},
        })
    );
}

#[tokio::test]
async fn a_burst_takes_what_fits_says_why_not_for_the_rest_and_repeats_safely() {
    let (url, _launcher, _mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("burst"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let request = json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "lote-{i}", "env": {"N": "{i}"}});
    let burst = json!({"name": "s1", "request": request, "count": 5});
    let (status, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["sent"].clone(), body["accepted"].clone()),
        (json!(5), json!(3)),
        "{body}"
    );
    assert_eq!(body["by_answer"]["429 no_slots"], 2, "{body}");
    assert_eq!(body["retry_after"], 15);
    assert_eq!(body["jobs"][0]["job_key"], "lote-1");
    assert!(body["jobs"][0]["id"].is_string());

    let (_, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(
        (again["accepted"].clone(), again["already_there"].clone()),
        (json!(0), json!(3)),
        "{again}"
    );

    // Refused for every copy: the burst stops at the first.
    let other =
        json!({"name": "s1", "request": {"image": "busybox", "job_key": "b-{i}"}, "count": 10});
    let (_, stopped) = answer(&app, local("POST", "/api/push", Some(other))).await;
    assert_eq!(
        (stopped["sent"].clone(), stopped["stopped_early"].clone()),
        (json!(1), json!(true)),
        "{stopped}"
    );
    assert_eq!(stopped["first_problem"]["status"], 403);

    let shared =
        json!({"name": "s1", "request": {"image": "alpine", "job_key": "one"}, "count": 2});
    assert_eq!(
        answer(&app, local("POST", "/api/push", Some(shared)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

/// A repeat pushed from the page: read back with the server, its
/// request reused as it was written, stopped after a confirmation.
/// The page asks a server to update itself (0.2.68): the server's
/// answer is passed on; a PC has no such route.
#[tokio::test]
async fn it_asks_a_server_to_update_itself_and_passes_its_answer_on() {
    let (url, _launcher, _mock) = worker_as(30, "server", "").await;
    let (pc_url, _pc, _pc_mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("upgrade"), None).unwrap();
    let app = router(monitor.clone());
    for (name, url) in [("s1", &url), ("pc", &pc_url)] {
        let add = json!({"name": name, "url": url, "token": TOKEN});
        answer(&app, local("POST", "/api/servers", Some(add))).await;
    }
    let (_, asked) = answer(
        &app,
        local("POST", "/api/upgrade", Some(json!({"name": "s1"}))),
    )
    .await;
    assert_eq!(
        (&asked["ok"], &asked["status"]),
        (&json!(false), &json!(409)),
        "{asked}"
    );
    assert_eq!(asked["answer"]["code"], "UPGRADE_UNAVAILABLE");
    let (_, pc) = answer(
        &app,
        local("POST", "/api/upgrade", Some(json!({"name": "pc"}))),
    )
    .await;
    assert_eq!(pc["status"], 404, "{pc}");
    let (status, _) = answer(
        &app,
        local("POST", "/api/upgrade", Some(json!({"name": "nope"}))),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// 0.3.1: a schedule pushed from the page is made (`201`), named in the
/// summary and kept for Reuse; its next starts are read by the
/// server's parser on the server's clock.
#[tokio::test]
async fn a_schedule_is_pushed_and_its_next_starts_are_shown() {
    let (url, _launcher, mock) = worker_as(
        30,
        "server",
        "pull_policy = \"missing\"\nmax_job_memory = \"100m\"",
    )
    .await;
    let dir = temp_dir("cron");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    answer(&app, local("POST", "/api/servers", Some(add))).await;
    let request = json!({
        "image": "alpine",
        "job_key": "nightly-{i}",
        "repeat": {"cron": "0 23 * * 1-5"},
    });
    let burst = json!({"name": "s1", "request": request, "count": 2});
    let (status, body) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(
        (status, body["scheduled"].clone(), body["accepted"].clone()),
        (StatusCode::OK, json!(2), json!(0)),
        "{body}"
    );
    assert!(body["jobs"][0]["repeat_id"].is_string(), "{body}");
    assert_eq!(body["jobs"][0]["id"], Value::Null, "no run yet");
    assert!(mock.specs().await.is_empty());
    let sent = monitor.sent_with("s1", body["jobs"][1]["repeat_id"].as_str().unwrap());
    assert_eq!(sent.unwrap().request["repeat"]["cron"], "0 23 * * 1-5");

    // Before a reading: this PC's clock. After: the server's.
    let ask = json!({"cron": "0 23 * * 1-5", "name": "s1"});
    let (_, before) = answer(&app, local("POST", "/api/cron", Some(ask.clone()))).await;
    assert_eq!(before["server_clock"], false, "{before}");
    monitor.poll_all().await;
    let (status, after) = answer(&app, local("POST", "/api/cron", Some(ask))).await;
    assert_eq!(
        (status, &after["server_clock"]),
        (StatusCode::OK, &json!(true))
    );
    let next = after["next"].as_array().unwrap();
    assert_eq!(next.len(), 5);
    for n in next {
        let local = n["at"].as_i64().unwrap() + n["offset_secs"].as_i64().unwrap();
        assert_eq!(local.rem_euclid(86_400), 23 * 3600, "{n}");
        let weekday = (local.div_euclid(86_400) + 3).rem_euclid(7);
        assert!(weekday < 5, "Monday to Friday: {n}");
    }
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let s1 = &state["servers"][0];
    assert_eq!(s1["health"]["repeats_scheduled"], 2, "{s1}");
    assert_eq!(s1["repeats"]["scheduled"], 2, "{s1}");
    let bad = json!({"cron": "0 25 * * *"});
    let (status, refused) = answer(&app, local("POST", "/api/cron", Some(bad))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        refused["error"].as_str().unwrap().contains("hour"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_repeat_is_shown_reused_as_written_and_stopped() {
    let (url, launcher, _mock) = worker_as(
        30,
        "server",
        "pull_policy = \"missing\"\nmax_job_memory = \"100m\"",
    )
    .await;
    let dir = temp_dir("repeat");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    answer(&app, local("POST", "/api/servers", Some(add))).await;
    let kv = json!({"name": "PORTAL", "value": "fake-portal-secret"});
    assert_eq!(
        answer(&app, local("POST", "/api/kv", Some(kv))).await.0,
        StatusCode::OK
    );
    let request = json!({
        "image": "alpine",
        "job_key": "queue-x-{i}",
        "env": {"PASSWORD": "{{kv.PORTAL}}"},
        "repeat": {"after_secs": 120, "yield": true},
    });
    let burst = json!({"name": "s1", "request": request, "count": 2});
    let (status, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
    assert_eq!(
        (status, body["accepted"].clone()),
        (StatusCode::OK, json!(2)),
        "{body}"
    );
    let repeat = body["jobs"][0]["repeat_id"].as_str().unwrap().to_string();
    let job = body["jobs"][0]["id"].as_str().unwrap().to_string();
    // Again: the same two repeats, nothing new.
    let (_, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(
        (again["accepted"].clone(), again["already_there"].clone()),
        (json!(0), json!(2)),
        "{again}"
    );
    assert_eq!(again["jobs"][0]["repeat_id"], repeat.as_str());

    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let s1 = &state["servers"][0];
    assert_eq!(s1["health"]["repeats"], 2);
    // A server's diagnostics of its host, read on the first pass.
    #[cfg(target_os = "linux")]
    assert_eq!(s1["diagnostics"]["supported"], true, "{s1}");
    // The ended jobs are asked again only when /metrics counts another
    // one, or after ENDED_AGAIN_SECS (0.2.62).
    let set_ended_at = |at: i64| {
        monitor.seen.lock().unwrap().get_mut("s1").unwrap().ended_at = Some(at);
    };
    let ended_at = || monitor.seen.lock().unwrap()["s1"].ended_at;
    let now = crate::status::now_unix();
    set_ended_at(now - 60);
    monitor.poll_all().await;
    assert_eq!(ended_at(), Some(now - 60), "nothing ended: not asked again");
    set_ended_at(now - ENDED_AGAIN_SECS - 1);
    monitor.poll_all().await;
    assert!(
        ended_at().unwrap() >= now,
        "asked again after ENDED_AGAIN_SECS"
    );
    assert_eq!(
        s1["repeats"]["repeats"].as_array().unwrap().len(),
        2,
        "{s1}"
    );
    assert_eq!(s1["repeats"]["repeats"][0]["repeat"]["yield"], true);
    // Today's runs (0.3.0): the first, started at the push.
    assert_eq!(s1["repeats"]["repeats"][0]["runs_today"], 1, "{s1}");
    // A client's link allowed to start one early (0.3.0) gets the
    // server's status: this one runs, so 409; a bad id is not sent.
    assert_eq!(monitor.run_repeat_now("s1", &repeat).await, 409);
    assert_eq!(monitor.run_repeat_now("s1", "../x").await, 400);
    assert_eq!(monitor.run_repeat_now("nope", &repeat).await, 404);
    assert_eq!(s1["repeats"]["yielding"], 0, "0.2.63 counts them");

    // Reuse gives the request as written: the value's name, not the value.
    for ids in [json!([job]), json!(["unknown", repeat])] {
        let form = json!({"name": "s1", "ids": ids});
        let (_, reused) = answer(&app, local("POST", "/api/reuse", Some(form))).await;
        assert_eq!(reused["found"], true, "{reused}");
        assert_eq!(reused["request"], request);
        assert_eq!(reused["count"], 2);
    }
    let file = std::fs::read_to_string(dir.join(SENT_FILE)).unwrap();
    assert!(file.contains("{{kv.PORTAL}}") && !file.contains("fake-portal-secret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(SENT_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let form = json!({"name": "s1", "ids": ["pushed-elsewhere"]});
    let (_, other) = answer(&app, local("POST", "/api/reuse", Some(form))).await;
    assert_eq!(other["found"], false);

    // Start now (0.2.63): its run has not ended, so the server says so.
    let run = json!({"name": "s1", "id": repeat});
    let (status, busy) = answer(&app, local("POST", "/api/repeats/run", Some(run))).await;
    assert_eq!(status, StatusCode::OK, "{busy}");
    assert_eq!(
        (busy["ok"].as_bool(), busy["status"].as_u64()),
        (Some(false), Some(409)),
        "{busy}"
    );
    assert_eq!(busy["answer"]["code"], "REPEAT_RUNNING");
    let bad = json!({"name": "s1", "id": "../jobs"});
    let (status, _) = answer(&app, local("POST", "/api/repeats/run", Some(bad))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let stop = json!({"name": "s1", "id": repeat});
    let (status, stopped) = answer(&app, local("POST", "/api/repeats/stop", Some(stop))).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["job"]["job_stopped"], true);
    assert_eq!(launcher.store().repeat_count().unwrap(), 1);
    let bad = json!({"name": "s1", "id": "../jobs"});
    let (status, _) = answer(&app, local("POST", "/api/repeats/stop", Some(bad))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 0.4.7: listed once the server's own list no longer has it, with the
    // request as it was written, and pushed again it is a repeat again.
    let stopped = |state: &Value| state["servers"][0]["stopped_repeats"].clone();
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(stopped(&state), json!([]), "still on the last list read");
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let listed = stopped(&state);
    assert_eq!(listed[0]["id"], repeat.as_str(), "{listed}");
    assert_eq!(listed[0]["whole"], true);
    let form = json!({"name": "s1", "id": repeat});
    let (_, again) = answer(
        &app,
        local("POST", "/api/repeats/stopped", Some(form.clone())),
    )
    .await;
    assert_eq!(
        (&again["request"], &again["count"], &again["edited"]),
        (&request, &json!(2), &json!(false)),
        "{again}"
    );
    let file = std::fs::read_to_string(dir.join(copies::STOPPED_FILE)).unwrap();
    assert!(file.contains("{{kv.PORTAL}}") && !file.contains("fake-portal-secret"));
    // It outlives a restart of the monitor.
    let later = router(Monitor::open(&dir, None).unwrap());
    let (status, _) = answer(&later, local("POST", "/api/repeats/stopped", Some(form))).await;
    assert_eq!(status, StatusCode::OK);
    let burst = json!({"name": "s1", "request": again["request"], "count": 2});
    let (_, body) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(
        (body["accepted"].clone(), body["already_there"].clone()),
        (json!(1), json!(1)),
        "the one stopped is made again, the other stays: {body}"
    );
    assert_eq!(launcher.store().repeat_count().unwrap(), 2);

    // One this monitor did not push: what the list said, and it says so.
    let mut foreign = json!({"id": "c0ffee", "job_key": "from-n8n", "image": "alpine",
        "repeat": {"after_secs": 60}, "note": "x", "revision": 2});
    monitor.set_upcoming("s1", json!({}), json!({"repeats": [foreign.clone()]}));
    monitor.note_stopped("s1", "c0ffee");
    let form = json!({"name": "s1", "id": "c0ffee"});
    let (_, again) = answer(&app, local("POST", "/api/repeats/stopped", Some(form))).await;
    assert_eq!(
        (&again["whole"], &again["edited"]),
        (&json!(false), &json!(true))
    );
    let known = foreign.as_object_mut().unwrap();
    for left_out in ["id", "note", "revision"] {
        known.remove(left_out);
    }
    known.insert("env".into(), json!({}));
    assert_eq!(again["request"], foreign);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_job_key_that_ran_says_so_and_run_makes_a_new_job() {
    let (url, launcher, _mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("run"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let once = json!({"name": "s1", "request": {"image": "alpine", "command": ["sleep", "30"], "job_key": "teste"}});
    let (_, first) = answer(&app, local("POST", "/api/push", Some(once.clone()))).await;
    assert_eq!(first["accepted"], 1, "{first}");
    let id = first["jobs"][0]["id"].clone();
    let cancel = json!({"name": "s1", "id": id});
    let (status, body) = answer(&app, local("POST", "/api/cancel", Some(cancel))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    launcher.settled().await;

    // The same key again: the job that ran, and how it ended.
    let (_, again) = answer(&app, local("POST", "/api/push", Some(once))).await;
    assert_eq!(
        (
            again["already_there"].clone(),
            again["already_ended"].clone()
        ),
        (json!(1), json!(1)),
        "{again}"
    );
    let job = &again["jobs"][0];
    assert_eq!(
        (job["job_status"].clone(), job["job_reason"].clone()),
        (json!("exited"), json!("launcher_kill")),
        "{job}"
    );
    assert!(job["ended_at"].is_i64(), "{job}");

    // {run}: a new job for every push.
    let fresh = json!({"name": "s1", "request": {"image": "alpine", "command": ["sleep", "30"], "job_key": "teste-{run}"}});
    let (_, new) = answer(&app, local("POST", "/api/push", Some(fresh))).await;
    assert_eq!(new["accepted"], 1, "{new}");
    let run = new["run"].as_str().unwrap();
    assert_eq!(run.len(), 15, "{run}");
    assert_eq!(new["jobs"][0]["job_key"], format!("teste-{run}"));

    // More of the ended ones, on request.
    let ended = json!({"name": "s1", "limit": 100});
    let (status, list) = answer(&app, local("POST", "/api/ended", Some(ended))).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["answer"]["limit"], 100);
    assert_eq!(list["answer"]["jobs"][0]["id"], id);
    let wrong = json!({"name": "s1", "limit": 2001});
    assert_eq!(
        answer(&app, local("POST", "/api/ended", Some(wrong)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn a_kv_name_becomes_its_value_and_a_missing_one_refuses_the_request() {
    let kv: BTreeMap<String, String> = [
        ("API_TOKEN".to_string(), "fictitious-{i}-value".to_string()),
        ("HOST".to_string(), "example.test".to_string()),
    ]
    .into();
    let request = json!({"image": "alpine", "env": {"T": "{{kv.API_TOKEN}}", "U": "https://{{ kv.HOST }}/{i}"}, "n": 1});
    let one = with_kv(&numbered(&request, 7, "r1"), &kv).unwrap();
    assert_eq!(
        one["env"]["T"], "fictitious-{i}-value",
        "a value is not numbered"
    );
    assert_eq!(one["env"]["U"], "https://example.test/7");
    assert_eq!(one["n"], 1);
    let err = with_kv(&json!({"env": {"X": "{{kv.NOPE}}"}}), &kv).unwrap_err();
    assert!(err.contains("kv.NOPE"), "{err}");
    assert!(!err.contains("fictitious"), "{err}");
    assert_eq!(
        with_kv(&json!("{{kv.open"), &kv).unwrap(),
        json!("{{kv.open")
    );
}

#[tokio::test]
async fn values_and_templates_are_kept_named_and_a_value_is_never_shown() {
    let (url, launcher, _mock) = worker(30).await;
    let dir = temp_dir("kv");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let secret = "fictitious-secret-value";
    let set = json!({"name": "API_TOKEN", "value": secret});
    assert_eq!(
        answer(&app, local("POST", "/api/kv", Some(set))).await.0,
        StatusCode::OK
    );
    let bad = json!({"name": "bad name", "value": "x"});
    assert_eq!(
        answer(&app, local("POST", "/api/kv", Some(bad))).await.0,
        StatusCode::BAD_REQUEST
    );

    let request = json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "t-{i}", "env": {"API_TOKEN": "{{kv.API_TOKEN}}"}});
    let template = json!({"name": "nightly", "request": request, "count": 2, "server": "s1"});
    assert_eq!(
        answer(&app, local("POST", "/api/templates", Some(template)))
            .await
            .0,
        StatusCode::OK
    );
    let shared =
        json!({"name": "bad", "request": {"image": "alpine", "job_key": "same"}, "count": 3});
    assert_eq!(
        answer(&app, local("POST", "/api/templates", Some(shared)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["kv"], json!(["API_TOKEN"]));
    assert_eq!(state["templates"][0]["name"], "nightly");
    assert!(
        !state.to_string().contains(secret),
        "the state never carries a value"
    );

    let burst = json!({"name": "s1", "request": request, "count": 2});
    let (_, pushed) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(pushed["accepted"], 2, "{pushed}");
    assert!(
        !pushed.to_string().contains(secret),
        "nor the answer of a push"
    );
    let rows = launcher.unfinished().await.unwrap();
    assert_eq!(rows.len(), 2);
    let missing = json!({"name": "s1", "request": {"image": "alpine", "env": {"X": "{{kv.NOPE}}"}}, "count": 1});
    let (status, refused_body) = answer(&app, local("POST", "/api/push", Some(missing))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused_body}");
    assert_eq!(
        launcher.unfinished().await.unwrap().len(),
        2,
        "nothing was sent"
    );

    let (_, export) = answer(&app, local("POST", "/api/export", None)).await;
    assert_eq!(
        export["kv"]["API_TOKEN"], secret,
        "the export is the backup"
    );
    let other = Monitor::open(&temp_dir("kv-import"), None).unwrap();
    let (_, imported) = answer(
        &router(other.clone()),
        local("POST", "/api/import", Some(json!({"file": export}))),
    )
    .await;
    assert_eq!(
        (
            imported["changes"]["values"]["add"].clone(),
            imported["changes"]["templates"]["add"].clone()
        ),
        (json!(["API_TOKEN"]), json!(["nightly"])),
        "{imported}"
    );
    assert_eq!(other.book.lock().unwrap().kv["API_TOKEN"], secret);

    let gone = json!({"name": "API_TOKEN"});
    assert_eq!(
        answer(&app, local("POST", "/api/kv/remove", Some(gone)))
            .await
            .0,
        StatusCode::OK
    );
    let gone = json!({"name": "nightly"});
    assert_eq!(
        answer(&app, local("POST", "/api/templates/remove", Some(gone)))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(read_book(&dir).unwrap().templates.len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
