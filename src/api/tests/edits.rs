//! A repeat edited while it runs, and the automations.

use super::*;

#[tokio::test]
async fn environment_edits_preserve_running_jobs_and_cron_bookkeeping() {
    for scheduled in [false, true] {
        let h = server_harness(2, "");
        prepared(&h.app, WORKER).await;
        let plan = if scheduled {
            json!({"cron":"* * * * *"})
        } else {
            json!({"after_secs":60})
        };
        let body = json!({"image":WORKER,"job_key":"same-task","command":["echo","unchanged"],"env":{"KEY":"old-value","REMOVE":"old-removed"},"repeat":plan}).to_string();
        let (_, made) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        let id = if scheduled {
            made["id"].as_str()
        } else {
            made["repeat_id"].as_str()
        }
        .unwrap();
        h.launcher.settled().await;
        let before = h.launcher.store().repeat(id).unwrap().unwrap();
        let path = format!("/v1/repeats/{id}");
        let meta_path = format!("{path}/environment");
        let (_, meta) = send(&h.app, "GET", &meta_path, None).await;
        assert_eq!(meta["revision"], 0);
        assert_eq!(meta["names"], json!(["KEY", "REMOVE"]));
        assert!(!meta.to_string().contains("old-value"));
        // 0.3.11: the values, only to who asks for them.
        let (status, shown) = send(&h.app, "GET", &format!("{meta_path}?values=true"), None).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(
            shown["env"],
            json!({"KEY":"old-value","REMOVE":"old-removed"})
        );
        assert_eq!(shown["names"], meta["names"]);
        assert!(
            !shown.to_string().contains("unchanged"),
            "never the command"
        );
        crate::contract::check_value_schema(
            "job-result.schema.json#/$defs/repeat-environment",
            &shown,
        );
        let (_, off) = send(&h.app, "GET", &format!("{meta_path}?values=false"), None).await;
        assert_eq!(off, meta);
        let value = " \r\n\"ação🔑\\$= ";
        let patch = json!({"revision":0,"edit_id":"edit-once","set":{"KEY":value,"EMPTY":""},"remove":["REMOVE"]}).to_string();
        let (status, edited) = send(&h.app, "PATCH", &path, Some(&patch)).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        crate::contract::check_value_schema(
            "job-result.schema.json#/$defs/repeat-environment",
            &edited,
        );
        assert_eq!(edited["revision"], 1);
        assert_eq!(edited["edit_id"], "edit-once");
        assert!(!edited.to_string().contains(value));
        let mut after = h.launcher.store().repeat(id).unwrap().unwrap();
        let request: Value = serde_json::from_str(&after.request).unwrap();
        assert_eq!(request["env"]["KEY"], value);
        assert_eq!(request["env"]["EMPTY"], "");
        assert!(request["env"].get("REMOVE").is_none());
        after.request = before.request.clone();
        after.env_revision = before.env_revision;
        after.env_edit_id = before.env_edit_id.clone();
        assert_eq!(
            after, before,
            "all scheduler fields and original request metadata stay intact"
        );
        if !scheduled {
            let spec = h.mock.specs().await.pop().unwrap();
            assert!(spec.env.contains(&"KEY=old-value".into()));
            crate::repeat::pass(&h.launcher).await;
            assert_eq!(h.mock.start_count().await, 1);
            h.clock.set(1_700_000_100);
            h.mock.stop(before.last_job.as_deref().unwrap(), 0).await;
            h.launcher.reap_once().await.unwrap();
            crate::repeat::pass(&h.launcher).await;
        }
        let next = h.launcher.store().repeat(id).unwrap().unwrap().next_at;
        h.clock.set(next as u64);
        crate::repeat::pass(&h.launcher).await;
        h.launcher.settled().await;
        let spec = h.mock.specs().await.pop().unwrap();
        assert!(spec.env.contains(&format!("KEY={value}")));
        assert!(spec.env.contains(&"EMPTY=".into()));
        assert!(!spec.env.iter().any(|v| v.starts_with("REMOVE=")));
        assert_eq!(h.launcher.store().repeat_count().unwrap(), 1);
        assert_eq!(
            h.launcher
                .store()
                .repeat(id)
                .unwrap()
                .unwrap()
                .job_key
                .as_deref(),
            Some("same-task")
        );
    }
}

#[tokio::test]
async fn two_environment_editors_conflict_and_lost_response_replays_are_safe() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let (_, made) = send(
        &h.app,
        "POST",
        "/v1/jobs",
        Some(&json!({"image":WORKER,"repeat":{"cron":"0 23 * * *"}}).to_string()),
    )
    .await;
    let id = made["id"].as_str().unwrap();
    let path = format!("/v1/repeats/{id}");
    let a = json!({"revision":0,"edit_id":"tab-a","set":{"KEY":"a"}}).to_string();
    let b = json!({"revision":0,"edit_id":"tab-b","set":{"KEY":"b"}}).to_string();
    let (one, two) = tokio::join!(
        send(&h.app, "PATCH", &path, Some(&a)),
        send(&h.app, "PATCH", &path, Some(&b))
    );
    let winner = if one.0 == StatusCode::OK {
        assert_eq!(two.0, StatusCode::CONFLICT);
        &a
    } else {
        assert_eq!(one.0, StatusCode::CONFLICT);
        assert_eq!(two.0, StatusCode::OK);
        &b
    };
    let row = h.launcher.store().repeat(id).unwrap().unwrap();
    assert_eq!(row.env_revision, 1);
    let (status, replay) = send(&h.app, "PATCH", &path, Some(winner)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["revision"], 1);
    assert_eq!(h.launcher.store().repeat(id).unwrap().unwrap(), row);
    let mut changed: Value = serde_json::from_str(winner).unwrap();
    changed["set"]["KEY"] = json!("different");
    assert_eq!(
        send(&h.app, "PATCH", &path, Some(&changed.to_string()))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        h.mock.start_count().await,
        0,
        "editing a cron starts no job"
    );
}

#[tokio::test]
async fn request_edits_apply_next_or_now_and_keep_the_repeat() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    prepared(&h.app, "alpine:3.20").await;
    let body = json!({"image":WORKER,"job_key":"fix-me","command":["echo","private-arg"],
            "env":{"KEY":"old-value"},"repeat":{"after_secs":60}})
    .to_string();
    let (status, made) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{made}");
    let id = made["repeat_id"].as_str().unwrap().to_string();
    let first = made["id"].as_str().unwrap().to_string();
    h.launcher.settled().await;
    let path = format!("/v1/repeats/{id}");
    let (_, meta) = send(&h.app, "GET", &format!("{path}/environment"), None).await;
    crate::contract::check_value_schema("job-result.schema.json#/$defs/repeat-environment", &meta);
    assert_eq!(meta["request"]["image"], WORKER);
    assert_eq!(meta["request"]["command_args"], 2);
    assert_eq!(meta["request"]["callback"], false);
    assert!(!meta.to_string().contains("private-arg") && !meta.to_string().contains("old-value"));

    // Refused as a push would be, nothing kept.
    let before = h.launcher.store().repeat(&id).unwrap().unwrap();
    for (request, code) in [
        (json!({"image":"someone/else:1"}), StatusCode::FORBIDDEN),
        (json!({"image":"alpine:3.21"}), StatusCode::CONFLICT),
        (json!({"image":null}), StatusCode::BAD_REQUEST),
        (json!({"job_key":"other"}), StatusCode::BAD_REQUEST),
        (json!({"timeout_secs":"soon"}), StatusCode::BAD_REQUEST),
        (json!({"privileged":true}), StatusCode::BAD_REQUEST),
    ] {
        let edit = json!({"revision":0,"edit_id":"refused","request":request}).to_string();
        let (status, answer) = send(&h.app, "PATCH", &path, Some(&edit)).await;
        assert_eq!(status, code, "{request} {answer}");
        assert_eq!(h.launcher.store().repeat(&id).unwrap().unwrap(), before);
    }

    // At the next run: the run going on keeps its request.
    let edit = json!({"revision":0,"edit_id":"next-1","apply":"next",
            "request":{"image":"alpine:3.20","command":null,"timeout_secs":600}})
    .to_string();
    let (status, edited) = send(&h.app, "PATCH", &path, Some(&edit)).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    crate::contract::check_value_schema(
        "job-result.schema.json#/$defs/repeat-environment",
        &edited,
    );
    assert_eq!(
        (edited["revision"].clone(), edited["run"].clone()),
        (json!(1), json!("next"))
    );
    assert_eq!(edited["request"]["command_args"], Value::Null);
    assert!(!h
        .launcher
        .store()
        .get(&first)
        .unwrap()
        .unwrap()
        .is_finished());
    assert_eq!(h.mock.start_count().await, 1);

    // Now: the run is stopped and the repeat is owed the next slot.
    let now =
        json!({"revision":1,"edit_id":"now-1","apply":"now","set":{"KEY":"new-value"}}).to_string();
    let (status, edited) = send(&h.app, "PATCH", &path, Some(&now)).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["run"], "restarted");
    let stopped = h.launcher.store().get(&first).unwrap().unwrap();
    assert_eq!(stopped.reason.as_deref(), Some(crate::REASON_LAUNCHER));
    crate::repeat::pass(&h.launcher).await;
    h.launcher.settled().await;
    assert_eq!(h.mock.start_count().await, 2);
    let spec = h.mock.specs().await.pop().unwrap();
    assert_eq!(spec.image, "alpine:3.20");
    assert!(spec.command.is_none());
    assert!(spec.env.contains(&"KEY=new-value".into()));
    let row = h.launcher.store().repeat(&id).unwrap().unwrap();
    assert_eq!(
        (row.id.as_str(), row.job_key.as_deref(), row.runs),
        (id.as_str(), Some("fix-me"), 2)
    );
    let view = send(&h.app, "GET", &path, None).await.1;
    assert_eq!(view["stats"]["consecutive_failures"], 0, "{view}");

    // A replay stops nothing again.
    let (status, replay) = send(&h.app, "PATCH", &path, Some(&now)).await;
    assert_eq!(
        (status, replay["run"].clone()),
        (StatusCode::OK, json!("unchanged"))
    );
    let running = h
        .launcher
        .store()
        .repeat(&id)
        .unwrap()
        .unwrap()
        .last_job
        .unwrap();
    assert!(!h
        .launcher
        .store()
        .get(&running)
        .unwrap()
        .unwrap()
        .is_finished());
}

#[tokio::test]
async fn invalid_environment_edits_leave_no_partial_changes() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let (_, made) = send(
        &h.app,
        "POST",
        "/v1/jobs",
        Some(
            &json!({"image":WORKER,"env":{"KEEP":"original"},"repeat":{"cron":"0 23 * * *"}})
                .to_string(),
        ),
    )
    .await;
    let id = made["id"].as_str().unwrap();
    let path = format!("/v1/repeats/{id}");
    let before = h.launcher.store().repeat(id).unwrap().unwrap();
    let edits = [
        json!({}),
        json!({"set":{"BAD-NAME":"secret-not-echoed"}}),
        json!({"set":{"NUL":"\u{0}"}}),
        json!({"set":{"LONG":"a".repeat(16*1024+1)}}),
        json!({"remove":["KEEP","KEEP"]}),
        json!({"set":{"KEEP":"new"},"remove":["KEEP"]}),
        json!({"image":"another-image","set":{"A":"b"}}),
    ];
    for mut edit in edits {
        edit["revision"] = json!(0);
        edit["edit_id"] = json!("invalid-edit");
        let (status, body) = send(&h.app, "PATCH", &path, Some(&edit.to_string())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!body.to_string().contains("secret-not-echoed"));
        assert_eq!(h.launcher.store().repeat(id).unwrap().unwrap(), before);
    }
    assert_eq!(
        send(&h.app, "GET", "/v1/repeats/unknown/environment", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let request = Request::builder()
        .uri(format!("{path}/environment?values=true"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        h.app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        harness(2)
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&path)
                    .method("PATCH")
                    .header("authorization", format!("Bearer {TOKEN}"))
                    .body(Body::from("{}"))
                    .unwrap()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn automation_pause_history_resume_and_export_are_isolated() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let body = json!({"image":WORKER,"job_key":"office","command":["echo","private-command"],"env":{"TOKEN":"private-value"},"metadata":{"client":"Alpha","tags":["daily"]},"repeat":{"after_secs":60}});
    let (status, made) = send(&h.app, "POST", "/v1/jobs", Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{made}");
    let path = format!("/v1/repeats/{}", made["repeat_id"].as_str().unwrap());
    let manage = format!("{path}/manage");
    h.launcher.settled().await;
    let pause = json!({"revision":0,"paused":true}).to_string();
    assert_eq!(
        send(&h.app, "POST", &manage, Some(&pause)).await.0,
        StatusCode::OK
    );
    let view = send(&h.app, "GET", &path, None).await.1;
    assert_eq!(view["state"], "paused");
    assert_eq!(view["active"], true);
    assert_eq!(view["metadata"]["client"], "Alpha");
    assert_eq!(
        send(&h.app, "POST", &manage, Some(&pause)).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&h.app, "POST", &format!("{path}/run"), None).await.0,
        StatusCode::CONFLICT
    );
    h.mock.stop(made["id"].as_str().unwrap(), 0).await;
    h.launcher.reap_once().await.unwrap();
    crate::repeat::pass(&h.launcher).await;
    h.clock.set(1_700_001_000);
    crate::repeat::pass(&h.launcher).await;
    assert_eq!(
        h.launcher
            .store()
            .repeats_waiting(h.launcher.now(), false)
            .unwrap(),
        0
    );
    assert_eq!(h.mock.start_count().await, 1);
    let data = send(&h.app, "GET", &manage, None).await.1;
    assert!(!data.to_string().contains("private-"));
    assert_eq!(data["definition"]["required_env"], json!(["TOKEN"]));
    assert_eq!(data["history"]["successes_24h"], 1);
    assert_eq!(data["history"]["recent"][0]["id"], made["id"]);
    let resume=json!({"revision":1,"paused":false,"repeat":{"after_secs":90,"night_hours":"22-04","night_after_secs":600,"yield":true},"metadata":{"client":"Beta"}}).to_string();
    assert_eq!(
        send(&h.app, "POST", &manage, Some(&resume)).await.0,
        StatusCode::OK
    );
    for _ in 0..2 {
        crate::repeat::pass(&h.launcher).await;
    }
    h.launcher.settled().await;
    assert_eq!(h.mock.start_count().await, 2);
    let view = send(&h.app, "GET", &path, None).await.1;
    assert_eq!(view["repeat"]["after_secs"], 90);
    assert_eq!(view["metadata"]["client"], "Beta");
    assert_eq!(view["revision"], 2);
}

#[tokio::test]
async fn automation_cron_deadline_skips_paused_ticks_and_invalid_edits_are_atomic() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let body = json!({"image":WORKER,"repeat":{"cron":"* * * * *"}});
    let made = send(&h.app, "POST", "/v1/jobs", Some(&body.to_string()))
        .await
        .1;
    let id = made["id"].as_str().unwrap();
    let path = format!("/v1/repeats/{id}/manage");
    let original = h.launcher.store().repeat(id).unwrap().unwrap();
    for edit in [
        json!({"revision":0,"repeat":{"cron":"bad"}}),
        json!({"revision":0,"paused":true,"until":1}),
        json!({"revision":0,"metadata":{"token":"private"}}),
        json!({"revision":0,"repeat":{"after_secs":30}}),
    ] {
        assert_eq!(
            send(&h.app, "POST", &path, Some(&edit.to_string())).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(h.launcher.store().repeat(id).unwrap().unwrap(), original);
    }
    let until = h.launcher.now() + 600;
    let edit = json!({"revision":0,"paused":true,"until":until,"repeat":{"cron":"*/2 * * * *"}});
    assert_eq!(
        send(&h.app, "POST", &path, Some(&edit.to_string())).await.0,
        StatusCode::OK
    );
    let next = h.launcher.store().repeat(id).unwrap().unwrap().next_at;
    assert!(next >= until && next < until + 121);
    h.clock.set((until - 1) as u64);
    crate::repeat::pass(&h.launcher).await;
    assert_eq!(h.mock.start_count().await, 0);
    h.clock.set(next as u64);
    for _ in 0..2 {
        crate::repeat::pass(&h.launcher).await;
    }
    h.launcher.settled().await;
    assert_eq!(h.mock.start_count().await, 1);
    send(&h.app, "DELETE", &format!("/v1/repeats/{id}"), None).await;
    assert!(h.launcher.store().repeat(id).unwrap().is_none());
}
