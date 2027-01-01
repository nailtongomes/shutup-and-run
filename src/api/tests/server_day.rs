//! A server's day: bursts, its disk, its cleanup and its update.

use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_fills_the_free_slots_refuses_the_rest_and_a_repeat_starts_nothing_twice() {
    let h = server_harness(20, "");
    // An image that is not here yet: refused at once, nothing pulled.
    let probe = json!({"image": WORKER, "job_key": "probe"}).to_string();
    let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(&probe)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "image not present", "code": "IMAGE_NOT_PRESENT",
                   "reason": "image_not_present", "image": WORKER})
    );
    assert!(h.mock.pulls().await.is_empty());
    assert!(h.launcher.recent_jobs(10).unwrap().is_empty());

    // Prepared once a day, then every job finds it.
    assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");

    let first = burst(&h.app, "r1").await;
    let accepted: Vec<&Value> = first
        .iter()
        .filter(|(status, _)| *status == StatusCode::ACCEPTED)
        .map(|(_, body)| body)
        .collect();
    assert_eq!(accepted.len(), 20, "exactly the free slots");
    for (status, body) in &first {
        if *status != StatusCode::ACCEPTED {
            assert_eq!(*status, StatusCode::TOO_MANY_REQUESTS, "{body}");
            let reason = body["reason"].as_str().unwrap();
            assert!(
                ["no_slots", "concurrency_key_busy"].contains(&reason),
                "{body}"
            );
        }
    }
    // No lawyer over its two, no slot counted twice, every row there.
    let mut per_key: HashMap<String, usize> = HashMap::new();
    let rows = h.launcher.recent_jobs(1000).unwrap();
    assert_eq!(rows.len(), 20);
    for (row, _) in h.launcher.unfinished().await.unwrap() {
        *per_key.entry(row.concurrency_key.unwrap()).or_default() += 1;
    }
    assert_eq!(per_key.values().sum::<usize>(), 20);
    assert!(per_key.values().all(|n| *n <= 2), "{per_key:?}");
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        (health["slots_used"].as_u64(), health["slots_free"].as_u64()),
        (Some(20), Some(0))
    );
    // The ramp: five start, the fifteen others wait their turn, accepted.
    let mock = h.mock.clone();
    for _ in 0..200 {
        if mock.start_count().await == 5 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(h.mock.start_count().await, 5);
    assert_eq!(h.mock.pulls().await, [WORKER], "no pull during the burst");
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(health["slots_used"], 20);

    // Four minutes later the orchestrator sends the same 200 again: the
    // jobs it already has answer 200 with the same id, the rest are
    // refused again, and nothing new is stored or started.
    let ids: std::collections::BTreeSet<String> = accepted
        .iter()
        .map(|job| job["id"].as_str().unwrap().to_string())
        .collect();
    let again = burst(&h.app, "r1").await;
    assert!(again.iter().all(|(s, _)| *s != StatusCode::ACCEPTED));
    let same: std::collections::BTreeSet<String> = again
        .iter()
        .filter(|(s, _)| *s == StatusCode::OK)
        .map(|(_, job)| job["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(same, ids);
    assert_eq!(h.launcher.recent_jobs(1000).unwrap().len(), 20);
    assert_eq!(h.mock.start_count().await, 5);
    let (_, metrics) = send(&h.app, "GET", "/metrics", None).await;
    let metrics = metrics.as_str().unwrap().to_string();
    let refused: u64 = metrics
        .lines()
        .filter(|line| {
            line.starts_with("shutup_and_run_refusals_total{reason=\"no_slots\"}")
                || line
                    .starts_with("shutup_and_run_refusals_total{reason=\"concurrency_key_busy\"}")
        })
        .map(|line| line.rsplit(' ').next().unwrap().parse::<u64>().unwrap())
        .sum();
    assert_eq!(refused, 180 + 180, "{metrics}");

    // Every one canceled, started or waiting: every slot comes back.
    for id in &ids {
        let (status, _) = send(&h.app, "DELETE", &format!("/v1/jobs/{id}"), None).await;
        assert!(
            [StatusCode::OK, StatusCode::ACCEPTED].contains(&status),
            "{status}"
        );
    }
    // settled() waits for starts. A stop requested during a start can
    // still be closing the row after the runtime released the slot.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        h.launcher.settled().await;
        while !h.launcher.unfinished().await.unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("every cancelled job closes its history row");
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(health["slots_used"], 0);
    assert!(h.launcher.unfinished().await.unwrap().is_empty());
    assert!(h
        .launcher
        .recent_jobs(1000)
        .unwrap()
        .iter()
        .all(|job| job.reason.as_deref() == Some("launcher_kill")));

    // The next round gets the slots again.
    let next = burst(&h.app, "r2").await;
    let accepted = next
        .iter()
        .filter(|(s, _)| *s == StatusCode::ACCEPTED)
        .count();
    assert_eq!(accepted, 20);
    assert_eq!(h.mock.pulls().await.len(), 1);
}

#[tokio::test]
async fn env_values_reach_the_container_and_no_answer_metric_log_or_callback() {
    let logs = captured_logs();

    // Obviously fictitious values.
    const VALUE: &str = "fake-portal-password-0000";
    let h = server_harness(2, "pull_policy = \"always\"");
    let job = json!({
        "image": "alpine",
        "job_key": "case-env",
        "concurrency_key": "lawyer-00",
        "env": {"PORTAL_PASSWORD": VALUE, "CASE_ID": "fake-case-0001"},
        "callback_url": "http://127.0.0.1:9/hook",
    })
    .to_string();
    let mut seen = Vec::new();
    let (status, accepted) = send(&h.app, "POST", "/v1/jobs", Some(&job)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    seen.push(accepted.to_string());
    h.launcher.settled().await;
    let id = accepted["id"].as_str().unwrap().to_string();
    let env = &h.mock.specs().await[0].env;
    assert!(env.contains(&format!("PORTAL_PASSWORD={VALUE}")), "{env:?}");

    // Every answer about it, and the refusals that name the variable.
    for uri in [
        format!("/v1/jobs/{id}"),
        "/v1/jobs?state=running".to_string(),
        "/metrics".to_string(),
        "/health".to_string(),
    ] {
        seen.push(send(&h.app, "GET", &uri, None).await.1.to_string());
    }
    seen.push(
        send(&h.app, "POST", "/v1/jobs", Some(&job))
            .await
            .1
            .to_string(),
    );
    for bad in [
        json!({"image": "alpine", "env": {"PORTAL_PASSWORD": VALUE, "bad-name": VALUE}}),
        json!({"image": "alpine", "env": {"PORTAL_PASSWORD": format!("{VALUE}\u{0}")}}),
        json!({"image": "ghcr.io/someone/else", "env": {"PORTAL_PASSWORD": VALUE}}),
    ] {
        let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(&bad.to_string())).await;
        assert!(status.is_client_error(), "{body}");
        seen.push(body.to_string());
    }
    let (status, body) = send(
        &h.app,
        "POST",
        "/v1/jobs",
        Some(r#"{"image":"alpine","env":{"PORTAL_PASSWORD":1}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    seen.push(body.to_string());
    // Its end, and the callback it sends.
    h.mock.stop(&id, 0).await;
    let ended = h.launcher.job(&id, false).await.unwrap().unwrap();
    seen.push(crate::launcher::callback_body(&ended).to_string());
    seen.push(
        send(&h.app, "GET", &format!("/v1/jobs/{id}"), None)
            .await
            .1
            .to_string(),
    );

    for text in &seen {
        assert!(!text.contains(VALUE), "{text}");
    }
    let logged = String::from_utf8_lossy(&logs.0.lock().unwrap()).into_owned();
    assert!(logged.contains(&format!("id={id}")), "the log was captured");
    assert!(!logged.contains(VALUE), "{logged}");
    // Should a log line ever print the request or the container's spec
    // whole, it has the names only.
    let request = crate::launcher::LaunchRequest {
        image: "alpine".into(),
        env: HashMap::from([("PORTAL_PASSWORD".to_string(), VALUE.to_string())]),
        timeout_secs: None,
        cpu: None,
        memory_bytes: None,
        shm_bytes: None,
        command: None,
        job_key: None,
        callback_url: None,
        concurrency_key: None,
        files: false,
    };
    let spec = h.mock.specs().await[0].clone();
    for debug in [format!("{request:?}"), format!("{spec:?}")] {
        assert!(debug.contains("PORTAL_PASSWORD"), "{debug}");
        assert!(!debug.contains(VALUE), "{debug}");
    }
}

#[tokio::test]
async fn a_server_tells_its_disk_refuses_below_the_minimum_and_a_timeout_frees_the_slot() {
    use crate::resources::GIB;
    let h = server_harness(2, "min_free_disk = \"20g\"\npull_policy = \"always\"");
    let (status, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    let machine = &health["machine"];
    assert_eq!(machine["profile"], "server");
    assert_eq!(machine["os"], "linux");
    assert_eq!(machine["disk_free_bytes"], 100 * GIB);
    assert_eq!(machine["min_free_disk_bytes"], 20 * GIB);
    assert_eq!(machine["memory_total_bytes"], 16 * GIB);
    assert_eq!(machine["shortage"], Value::Null);
    assert_eq!(machine["last_cleanup"], Value::Null);

    let mut low = crate::safety::Readings::healthy();
    low.inner.disk_free = Some(5 * GIB);
    h.launcher.set_readings(low);
    let job = r#"{"image":"alpine","timeout_secs":30}"#;
    let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(job)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        (body["reason"].as_str(), body["resource"].as_str()),
        (Some("low_disk"), Some("disk"))
    );
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(health["machine"]["shortage"]["resource"], "disk");
    assert!(h.launcher.recent_jobs(10).unwrap().is_empty());

    // Room again; a job over its time is killed and its slot is free.
    h.launcher.set_readings(crate::safety::Readings::healthy());
    let (status, body) = send(&h.app, "POST", "/v1/jobs", Some(job)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    h.launcher.settled().await;
    let id = body["id"].as_str().unwrap().to_string();
    assert_eq!(
        send(&h.app, "GET", "/health", None).await.1["slots_used"],
        1
    );
    h.clock.set(1_700_000_000 + 31);
    assert_eq!(
        h.launcher.reap_once().await.unwrap(),
        std::slice::from_ref(&id)
    );
    let (_, ended) = send(&h.app, "GET", &format!("/v1/jobs/{id}"), None).await;
    assert_eq!(ended["reason"], "timeout_kill");
    assert_eq!(h.mock.killed().await, [id]);
    assert_eq!(
        send(&h.app, "GET", "/health", None).await.1["slots_used"],
        0
    );
}

#[tokio::test]
async fn server_preserves_future_cron_image_and_records_maintenance() {
    let h = server_harness(4, "");
    assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");
    let body =
        json!({"image":WORKER,"repeat":{"cron":"0 12 1 * *"},"env":{"SECRET":"never-report-me"}})
            .to_string();
    let (status, task) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
    assert_eq!(status, StatusCode::CREATED, "{task}");
    h.clock.set(1_700_000_000 + 32 * 86400);
    let (_, checks) = send(&h.app, "GET", "/v1/admin/checks", None).await;
    assert!(checks["worker"]["findings"]
        .to_string()
        .contains("CLEANUP_NEVER_COMPLETED"));
    for _ in 0..31 {
        let cleaned = h.launcher.clean_now().await.unwrap();
        assert_eq!(cleaned.protected_images, 1);
    }
    assert_eq!(h.launcher.prune_once().await.unwrap(), (0, 0));
    assert!(h.mock.removed_images().await.is_empty());
    let restarted = Launcher::with_clock(
        h.launcher.settings().clone(),
        h.mock.clone(),
        h.clock.clone(),
    )
    .unwrap();
    let (_, checks) = send(&router(restarted), "GET", "/v1/admin/checks", None).await;
    crate::contract::check_value_schema("slot-admin.schema.json#/$defs/report", &checks);
    let worker = &checks["worker"];
    assert_eq!(worker["history"].as_array().unwrap().len(), 30);
    assert_eq!(worker["maintenance"]["status"], "success");
    assert_eq!(worker["week"]["decision"], "INSUFFICIENT_DATA");
    assert!(!worker.to_string().contains("never-report-me"));
    assert!(!worker.to_string().contains(WORKER));
}

#[tokio::test]
async fn partial_sweep_does_not_advance_last_success_and_can_recover_while_busy() {
    let h = server_harness(2, "pull_policy = \"always\"");
    let (_, job) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
    h.launcher.settled().await;
    let id = job["id"].as_str().unwrap();
    h.mock.fail_remove(true).await;
    h.mock.stop(id, 0).await;
    h.launcher.job(id, false).await.unwrap();
    let pass = h.launcher.clean_now().await.unwrap();
    assert_eq!(pass.status, "partial");
    assert_eq!(pass.errors, 1);
    assert!(h.launcher.last_cleanup().is_none());
    let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    h.launcher.settled().await;
    h.mock.fail_remove(false).await;
    assert_eq!(h.launcher.prune_once().await.unwrap().0, 1);
    assert_eq!(h.mock.removed().await, [id]);
    assert_eq!(h.launcher.slots().await.unwrap().used, 1);
}

#[tokio::test]
async fn the_cleanup_runs_beside_a_job_and_keeps_what_was_prepared() {
    let h = server_harness(2, "pull_policy = \"always\"");
    let (status, job) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    h.launcher.settled().await;
    let (status, body) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (&body["status"], &body["images"]),
        (&json!("success"), &json!(0))
    );
    assert_eq!(h.launcher.slots().await.unwrap().used, 1);
    assert!(h.mock.removed_images().await.is_empty());

    // The job ends; a container someone left stopped; a month later the
    // image of that job is unused, the one prepared today is not.
    let id = job["id"].as_str().unwrap();
    h.mock.stop(id, 0).await;
    h.launcher.job(id, false).await.unwrap();
    h.mock.seed_running("left-behind", 0).await;
    h.mock.stop_unseen("left-behind", 0).await;
    h.clock.set(1_700_000_000 + 31 * 86_400);
    assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");
    let before = h.mock.removed().await.len();

    let (status, cleaned) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
    assert_eq!(status, StatusCode::OK, "{cleaned}");
    crate::contract::check_value_schema("slot-admin.schema.json#/$defs/cleanup", &cleaned);
    assert_eq!(cleaned["containers"], 0);
    assert_eq!(cleaned["status"], "success");
    assert_eq!(cleaned["images"], 1);
    assert_eq!(
        h.mock.removed().await.len(),
        before,
        "unrecognized container stays"
    );
    assert_eq!(h.mock.removed_images().await, ["alpine"]);
    assert_eq!(h.mock.prunes().await, (0, 0));
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        health["machine"]["last_cleanup"]["at"],
        1_700_000_000 + 31 * 86_400
    );

    // A failed preparation says why; it is not a job.
    h.mock.fail_pull(true).await;
    let failed = prepared(&h.app, "alpine:3.20").await;
    assert_eq!(failed["state"], "failed");
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("manifest unknown"),
        "{failed}"
    );
    let (status, _) = send(
        &h.app,
        "POST",
        "/v1/images/pull",
        Some(r#"{"image":"ghcr.io/someone/else"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, absent) = send(&h.app, "GET", "/v1/images/pull?image=alpine:9", None).await;
    assert_eq!(absent["state"], "absent");

    // Only a server has the route.
    let pc = harness(1);
    let (status, _) = send(&pc.app, "POST", "/v1/maintenance/cleanup", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A Windows server's cleanup answers at once and goes on with the
/// temporary folders apart; what it did is in the attempt.
#[tokio::test]
async fn the_cleanup_of_the_temporary_folders_goes_on_after_the_answer() {
    let h = server_harness(2, "");
    let dir = h.launcher.settings().history_path.with_extension("temp");
    std::fs::create_dir_all(dir.join("old")).unwrap();
    let trash = dir.join("shutup-and-run-trash-1");
    std::fs::write(&trash, b"12345").unwrap();
    let attempt = || async {
        let (_, health) = send(&h.app, "GET", "/health", None).await;
        health["machine"]["maintenance"].clone()
    };
    let (_, plain) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
    assert!(plain.get("temp").is_none(), "{plain}");
    assert!(attempt().await["temp_days"].is_null());

    h.launcher
        .also_clean(crate::temp::Places::new(vec![dir.clone()], &[]));
    let (status, cleaned) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
    assert_eq!(status, StatusCode::OK, "{cleaned}");
    crate::contract::check_value_schema("slot-admin.schema.json#/$defs/cleanup", &cleaned);
    assert_eq!(cleaned["temp"]["status"], "running");
    let mut after = attempt().await;
    for _ in 0..200 {
        if after["last_attempt"]["temp"]["status"] != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        after = attempt().await;
    }
    assert_eq!(after["temp_days"], 3);
    assert_eq!(
        after["last_attempt"]["temp"],
        json!({"status": "success", "removed": 1, "freed_bytes": 5, "in_use": 0})
    );
    assert!(!trash.exists() && dir.join("old").exists(), "made today");
    let (_, checks) = send(&h.app, "GET", "/v1/admin/checks", None).await;
    crate::contract::check_value_schema("slot-admin.schema.json#/$defs/report", &checks);
    assert!(h.launcher.last_cleanup().unwrap().freed_bytes >= 5);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A remote update (0.2.68) holds admission on an idle server only,
/// once at a time, as a pause in memory; this test machine is no
/// systemd service of install.sh, so the route says why it cannot.
#[tokio::test]
async fn a_remote_update_holds_an_idle_server_and_says_when_it_cannot() {
    use crate::launcher::UpgradeHold;
    let h = server_harness(2, "pull_policy = \"always\"");
    let (status, body) = send(&h.app, "POST", "/v1/upgrade", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "UPGRADE_UNAVAILABLE");
    assert!(body["error"].as_str().unwrap().contains("at the machine"));

    let (status, job) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    h.launcher.settled().await;
    assert_eq!(
        h.launcher.hold_for_upgrade(900).await.unwrap(),
        UpgradeHold::Busy(1)
    );
    assert!(!h.launcher.upgrading());
    let id = job["id"].as_str().unwrap();
    h.mock.stop(id, 0).await;
    h.launcher.job(id, false).await.unwrap();

    assert_eq!(
        h.launcher.hold_for_upgrade(900).await.unwrap(),
        UpgradeHold::Held
    );
    assert_eq!(
        h.launcher.hold_for_upgrade(900).await.unwrap(),
        UpgradeHold::Already
    );
    let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        (&health["upgrading"], &health["draining"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(health["upgrade_failed_at"], Value::Null);
    assert_eq!(health["upgrade_failed_why"], Value::Null);
    // Nothing kept: the pause in the history is not touched.
    assert!(!h.launcher.store().draining_at(1_700_000_000).unwrap());

    // It ended and this release still runs: jobs start again, and
    // /health says when it failed.
    h.launcher.release_upgrade("SHA256SUMS does not match");
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(health["upgrading"], false);
    assert_eq!(health["upgrade_failed_at"], 1_700_000_000);
    assert_eq!(health["upgrade_failed_why"], "SHA256SUMS does not match");
    let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(ALPINE)).await;
    assert_eq!(status, StatusCode::ACCEPTED);

    // Its time passes: an update that hangs gives the server back.
    h.launcher.settled().await;
    let ids: Vec<String> = h
        .launcher
        .recent_jobs(10)
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    for id in &ids {
        h.mock.stop(id, 0).await;
        h.launcher.job(id, false).await.unwrap();
    }
    assert_eq!(
        h.launcher.hold_for_upgrade(60).await.unwrap(),
        UpgradeHold::Held
    );
    h.clock.set(1_700_000_061);
    assert!(!h.launcher.upgrading());

    // Only a server has the route.
    let pc = harness(1);
    let (status, _) = send(&pc.app, "POST", "/v1/upgrade", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_asks_docker_once_and_a_full_machine_says_when_to_try_again() {
    let h = server_harness(1, "");
    let job = json!({"image": WORKER, "job_key": "one"}).to_string();
    // Waiting does not bring the image: no Retry-After.
    assert_eq!(push_waits(&h.app, &job).await, (StatusCode::CONFLICT, None));
    assert_eq!(prepared(&h.app, WORKER).await["state"], "ready");

    let asked = h.mock.image_checks().await;
    let first = burst(&h.app, "r1").await;
    assert_eq!(
        first
            .iter()
            .filter(|(s, _)| *s == StatusCode::ACCEPTED)
            .count(),
        1
    );
    assert_eq!(
        h.mock.image_checks().await - asked,
        1,
        "200 pushes, one question to Docker"
    );
    let (status, retry) = push_waits(&h.app, &job).await;
    assert_eq!(
        (status, retry.as_deref()),
        (StatusCode::TOO_MANY_REQUESTS, Some("15"))
    );

    // What Prometheus alerts on: the disk and memory against their
    // minimums, and when each image was last prepared.
    let (_, metrics) = send(&h.app, "GET", "/metrics", None).await;
    let metrics = metrics.as_str().unwrap();
    assert_eq!(
        metric(
            metrics,
            &format!("shutup_and_run_image_prepared_timestamp_seconds{{image=\"{WORKER}\"}}")
        )
        .as_deref(),
        Some("1700000000")
    );
    assert_eq!(
        metric(metrics, "shutup_and_run_image_prepare_failures_total").as_deref(),
        Some("0")
    );
    assert_eq!(
        metric(metrics, "shutup_and_run_min_free_disk_bytes").as_deref(),
        Some(h.launcher.settings().min_free_disk.to_string().as_str())
    );
    assert!(metric(metrics, "shutup_and_run_disk_free_bytes").is_some());
    assert!(metric(metrics, "shutup_and_run_memory_available_bytes").is_some());
    h.mock.fail_pull(true).await;
    assert_eq!(prepared(&h.app, "alpine:3.20").await["state"], "failed");
    let (_, metrics) = send(&h.app, "GET", "/metrics", None).await;
    assert_eq!(
        metric(
            metrics.as_str().unwrap(),
            "shutup_and_run_image_prepare_failures_total"
        )
        .as_deref(),
        Some("1")
    );

    // A cleanup that removes the image forgets it at once: the next
    // push is refused, not admitted on the remembered answer.
    h.launcher.settled().await;
    let running = h.launcher.unfinished().await.unwrap();
    let id = running[0].0.job.id.clone();
    h.mock.stop(&id, 0).await;
    h.launcher.job(&id, false).await.unwrap();
    h.clock.set(1_700_000_000 + 31 * 86_400);
    let (status, cleaned) = send(&h.app, "POST", "/v1/maintenance/cleanup", None).await;
    assert_eq!(status, StatusCode::OK, "{cleaned}");
    assert_eq!(h.mock.removed_images().await, [WORKER]);
    let again = json!({"image": WORKER, "job_key": "two"}).to_string();
    assert_eq!(
        push_waits(&h.app, &again).await,
        (StatusCode::CONFLICT, None)
    );
}
