//! Repeats and schedules on a server.

use super::*;

#[tokio::test]
async fn reduced_slots_keep_existing_repeats_and_start_the_oldest_due() {
    let base = server_harness(8, "max_starting = 0");
    let mut settings = base.launcher.settings().clone();
    settings.remote_max_slots = Some(8);
    let launcher = Launcher::with_clock(settings, base.mock.clone(), base.clock.clone()).unwrap();
    let h = Harness {
        app: router(launcher.clone()),
        launcher,
        mock: base.mock,
        clock: base.clock,
    };
    prepared(&h.app, WORKER).await;
    let mut jobs = Vec::new();
    let mut definitions = Vec::new();
    for number in 0..8 {
        let request = json!({"image": WORKER, "job_key": format!("repeat-{number}"),
                "repeat": {"after_secs": if number < 4 { 120 } else { 30 }}})
        .to_string();
        let (status, job) = send(&h.app, "POST", "/v1/jobs", Some(&request)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        jobs.push(job["id"].as_str().unwrap().to_owned());
        definitions.push(job["repeat_id"].as_str().unwrap().to_owned());
    }
    started(&h, 8).await;
    let edit = json!({"max_slots":4,"revision":0,"operation_id":"a".repeat(32)}).to_string();
    assert_eq!(
        send(&h.app, "PUT", "/v1/admin/slots", Some(&edit)).await.0,
        StatusCode::OK
    );
    for id in jobs {
        assert_eq!(
            send(&h.app, "DELETE", &format!("/v1/jobs/{id}"), None)
                .await
                .0,
            StatusCode::OK
        );
    }
    crate::repeat::pass(&h.launcher).await;
    h.clock.set(h.launcher.now() as u64 + 180);
    crate::repeat::pass(&h.launcher).await;
    started(&h, 12).await;
    let snapshot = repeats(&h).await;
    assert_eq!(snapshot["limit"], 4);
    let rows = snapshot["repeats"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for (index, id) in definitions.iter().enumerate() {
        let row = rows.iter().find(|row| row["id"] == id.as_str()).unwrap();
        assert_eq!(row["runs"], if index < 4 { 1 } else { 2 }, "{row}");
    }
}

/// The owner's case: a worker that finds nothing to do ends in 40
/// seconds, and comes back by itself after its wait; pushes take the
/// 0.3.1: a repeat with `cron` starts nothing when pushed and takes
/// no slot until its time; then it is owed the next free one, runs, and
/// waits for the schedule's next time. A start missed while the server
/// was not running is skipped after `repeat::MISSED_SECS`.
#[tokio::test]
async fn a_scheduled_repeat_takes_no_slot_until_its_time() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let cron = crate::cron::Cron::parse("*/10 * * * *").unwrap();
    let now = h.launcher.now();
    let push = json!({
        "image": WORKER,
        "env": {"PORTAL_PASSWORD": "fake-secret-not-real"},
        "job_key": "nightly",
        "repeat": {"cron": "*/10 * * * *"},
    })
    .to_string();
    let (status, made) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let first = crate::repeat::next_scheduled(&cron, now);
    assert_eq!(
        (
            made["state"].as_str(),
            made["runs"].as_i64(),
            made["next_at"].as_i64(),
            made["job"].as_str()
        ),
        (Some("interval"), Some(0), Some(first), None),
        "{made}"
    );
    assert_eq!(made["repeat"], json!({"cron": "*/10 * * * *"}));
    assert!(!made.to_string().contains("fake-secret-not-real"));
    assert!(h.mock.specs().await.is_empty(), "nothing started");
    // The same key again is that repeat.
    let (status, again) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
    assert_eq!((status, &again["id"]), (StatusCode::OK, &made["id"]));
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        (
            health["repeats"].as_u64(),
            health["repeats_scheduled"].as_u64(),
            health["slots_free"].as_u64()
        ),
        (Some(1), Some(1), Some(2))
    );
    // Before its time both slots are the pushes'.
    for i in 0..2 {
        let body = json!({"image": WORKER, "job_key": format!("push-{i}")}).to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    }
    started(&h, 2).await;

    // Its time: no slot, so it waits and the next one is reserved.
    h.clock.set(first as u64);
    crate::repeat::pass(&h.launcher).await;
    assert_eq!(repeats(&h).await["repeats"][0]["state"], "waiting");
    let push0 = h.launcher.store().get_by_key("push-0").unwrap().unwrap().id;
    h.mock.stop(&push0, 0).await;
    h.launcher.job(&push0, false).await.unwrap();
    let late = json!({"image": WORKER, "job_key": "push-late"}).to_string();
    let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&late)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    crate::repeat::pass(&h.launcher).await;
    started(&h, 3).await;
    let view = &repeats(&h).await["repeats"][0];
    assert_eq!(
        (view["state"].as_str(), view["runs"].as_i64()),
        (Some("running"), Some(1))
    );
    assert!(h
        .mock
        .specs()
        .await
        .pop()
        .unwrap()
        .env
        .contains(&"PORTAL_PASSWORD=fake-secret-not-real".to_string()));

    // It ends: next is the schedule's next time, no jitter.
    let run = view["job"].as_str().unwrap().to_string();
    h.clock.set(first as u64 + 30);
    h.mock.stop(&run, 0).await;
    crate::repeat::pass(&h.launcher).await;
    let view = &repeats(&h).await["repeats"][0];
    let second = crate::repeat::next_scheduled(&cron, first + 30);
    assert_eq!(second - first, 600);
    assert_eq!(
        (view["state"].as_str(), view["next_at"].as_i64()),
        (Some("interval"), Some(second))
    );

    // The server was off at its time and came back two hours later:
    // that start is skipped, the next one kept.
    let back = second + 2 * 3600;
    h.clock.set(back as u64);
    h.launcher.set_started_at(back);
    crate::repeat::pass(&h.launcher).await;
    let view = &repeats(&h).await["repeats"][0];
    assert_eq!(
        (
            view["state"].as_str(),
            view["runs"].as_i64(),
            view["next_at"].as_i64()
        ),
        (
            Some("interval"),
            Some(1),
            Some(crate::repeat::next_scheduled(&cron, back))
        ),
        "{view}"
    );
    assert!(view["note"].as_str().unwrap().contains("skipped"));
    // Within the hour, it is made up.
    let due = view["next_at"].as_i64().unwrap();
    h.clock.set(due as u64 + 600);
    h.launcher.set_started_at(due + 300);
    crate::repeat::pass(&h.launcher).await;
    assert_eq!(repeats(&h).await["repeats"][0]["state"], "running");

    // What is not a schedule is refused, and nothing is kept.
    for (plan, says) in [
        (
            json!({"cron": "0 23 * * 1-5", "after_secs": 60}),
            "not both",
        ),
        (json!({"cron": "0 25 * * *"}), "hour"),
        (
            json!({"cron": "0 23 * * *", "yield": true}),
            "go with after_secs",
        ),
        (json!({}), "after_secs or cron"),
    ] {
        let body = json!({"image": WORKER, "repeat": plan}).to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert!(answer["error"].as_str().unwrap().contains(says), "{answer}");
    }
    assert_eq!(repeats(&h).await["repeats"].as_array().unwrap().len(), 1);
}

/// Two repeats with a wait fill a server of two slots; a schedule
/// does not count against that, and the waits' limit stays.
#[tokio::test]
async fn schedules_are_not_held_to_one_repeat_per_slot() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    for i in 0..3 {
        let body = json!({"image": WORKER, "job_key": format!("cron-{i}"),
                              "repeat": {"cron": "@daily"}})
        .to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
    }
    for i in 0..2 {
        let body = json!({"image": WORKER, "job_key": format!("wait-{i}"),
                              "repeat": {"after_secs": 60}})
        .to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    }
    let body = json!({"image": WORKER, "repeat": {"after_secs": 60}}).to_string();
    let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
    assert_eq!(
        (status, answer["code"].as_str()),
        (StatusCode::CONFLICT, Some("REPEATS_FULL"))
    );
    let listed = repeats(&h).await;
    assert_eq!(
        (
            listed["scheduled"].as_u64(),
            listed["repeats"].as_array().unwrap().len()
        ),
        (Some(3), 5)
    );
}

#[tokio::test]
async fn repeat_cancellation_can_finish_a_run_after_the_first_stop_failed() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let push = json!({"image": WORKER, "repeat": {"after_secs": 120}}).to_string();
    let (_, body) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
    let repeat = body["repeat_id"].as_str().unwrap();
    started(&h, 1).await;
    h.mock.fail_kill(true).await;
    let path = format!("/v1/repeats/{repeat}");
    let (_, first) = send(&h.app, "DELETE", &path, None).await;
    assert_eq!(first["stopped"], true);
    assert_eq!(first["job_stopped"], false);
    assert_eq!(first["job_ended"], false);
    assert_eq!(repeats(&h).await["repeats"], json!([]));
    h.mock.fail_kill(false).await;
    let (_, second) = send(&h.app, "DELETE", &path, None).await;
    assert_eq!(second["already_removed"], true);
    assert_eq!(second["job_ended"], true);
    assert_eq!(h.mock.start_count().await, 1);
    let count = h.mock.killed().await.len();
    send(&h.app, "DELETE", &path, None).await;
    assert_eq!(h.mock.killed().await.len(), count);
}

/// free slots meanwhile, and wait behind it once it is due.
#[tokio::test]
async fn a_repeat_comes_back_after_its_wait_and_is_owed_the_next_slot() {
    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    // `night_hours` is read on this machine's clock: the night is the
    // local hour of 1_700_004_600, so the test passes in any zone (#116).
    let local_hour =
        |at: i64| (at + crate::lending::offset_secs(None, at)).rem_euclid(86_400) / 3600;
    let hour = local_hour(1_700_004_600);
    let night = format!("{:02}-{:02}", hour, (hour + 1) % 24);
    assert_ne!(local_hour(1_700_000_040), hour);
    let push = json!({
            "image": WORKER,
            "env": {"QUEUE": "x", "PORTAL_PASSWORD": "fake-secret-not-real", "COMPUTERNAME": " robot <7> "},
            "callback_url": "https://callback.example.com/hook",
            "job_key": "queue-x",
            "repeat": {"after_secs": 120, "night_hours": night, "night_after_secs": 900},
        })
        .to_string();
    let (status, first) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let repeat = first["repeat_id"].as_str().unwrap().to_string();
    let run1 = first["id"].as_str().unwrap().to_string();
    assert_eq!(first["job_key"], Value::Null, "the key is the repeat's");
    assert_eq!(first["repeat"]["after_secs"], 120);
    started(&h, 1).await;
    assert!(h.mock.specs().await[0].env.contains(&"QUEUE=x".to_string()));

    // The same key again is that repeat: nothing new starts.
    let (status, again) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        (again["id"].as_str(), again["state"].as_str()),
        (Some(repeat.as_str()), Some("running"))
    );
    assert_eq!(h.launcher.recent_jobs(10).unwrap().len(), 1);

    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        (
            health["repeats"].as_u64(),
            health["repeats_waiting"].as_u64()
        ),
        (Some(1), Some(0))
    );
    let (_, running) = send(&h.app, "GET", "/v1/jobs?state=running", None).await;
    assert_eq!(running["jobs"][0]["repeat_id"], repeat.as_str());
    let listed = repeats(&h).await;
    assert_eq!(listed["repeats"][0]["state"], "running");
    assert_eq!(listed["repeats"][0]["job_key"], "queue-x");
    assert_eq!(listed["repeats"][0]["image"], WORKER);
    // Its name, as its run's (0.2.68): COMPUTERNAME, cleaned.
    assert_eq!(listed["repeats"][0]["label"], "robot 7");
    assert_eq!(running["jobs"][0]["label"], "robot 7");
    let text = listed.to_string();
    for never in [
        "fake-secret-not-real",
        "PORTAL_PASSWORD",
        "callback.example.com",
    ] {
        assert!(!text.contains(never), "{never} in {text}");
    }

    // Nothing to do: it ends at 40 s, an hour or more before the night.
    h.clock.set(1_700_000_040);
    h.mock.stop(&run1, 0).await;
    crate::repeat::pass(&h.launcher).await;
    let view = &repeats(&h).await["repeats"][0];
    assert_eq!(view["state"], "interval", "{view}");
    let next = view["next_at"].as_i64().unwrap();
    assert!(
        (1_700_000_160..=1_700_000_184).contains(&next),
        "120 s and up to a fifth: {next}"
    );
    assert_eq!(view["last_ended_at"], 1_700_000_040);

    // In its wait, both slots are free for pushes.
    for i in 0..2 {
        let body = json!({"image": WORKER, "job_key": format!("demand-{i}")}).to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    }
    started(&h, 3).await;

    // Due, no slot: it waits, and says why.
    h.clock.set(next as u64);
    crate::repeat::pass(&h.launcher).await;
    let view = &repeats(&h).await["repeats"][0];
    assert_eq!(view["state"], "waiting");
    assert_eq!(view["note"], "no free slot (2 of 2 in use)");
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        (
            health["slots_free"].as_u64(),
            health["repeats_waiting"].as_u64()
        ),
        (Some(0), Some(1))
    );

    // A push ends: its slot is the repeat's, not the next push's.
    let demand = h
        .launcher
        .store()
        .get_by_key("demand-0")
        .unwrap()
        .unwrap()
        .id;
    h.mock.stop(&demand, 0).await;
    h.launcher.job(&demand, false).await.unwrap();
    let late = json!({"image": WORKER, "job_key": "demand-late"}).to_string();
    let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&late)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    assert_eq!(
        (
            refused["reason"].as_str(),
            refused["repeats_waiting"].as_u64()
        ),
        (Some("no_slots"), Some(1))
    );
    crate::repeat::pass(&h.launcher).await;
    started(&h, 4).await;
    let view = &repeats(&h).await["repeats"][0];
    assert_eq!(
        (view["state"].as_str(), view["runs"].as_i64()),
        (Some("running"), Some(2))
    );
    let run2 = view["job"].as_str().unwrap().to_string();
    assert_ne!(run2, run1);
    let spec = h.mock.specs().await.pop().unwrap();
    assert!(spec
        .env
        .contains(&"PORTAL_PASSWORD=fake-secret-not-real".to_string()));

    // Ended inside the night: the night's wait.
    h.clock.set(1_700_004_600);
    h.mock.stop(&run2, 1).await;
    crate::repeat::pass(&h.launcher).await;
    let next = repeats(&h).await["repeats"][0]["next_at"].as_i64().unwrap();
    assert!(
        (1_700_005_500..=1_700_005_680).contains(&next),
        "900 s and up to a fifth: {next}"
    );

    // Stopped: no run after this, the key is free again.
    h.clock.set(next as u64);
    crate::repeat::pass(&h.launcher).await;
    started(&h, 5).await;
    let run3 = repeats(&h).await["repeats"][0]["job"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, stopped) = send(&h.app, "DELETE", &format!("/v1/repeats/{repeat}"), None).await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert_eq!(stopped["job_stopped"], true);
    assert!(h.mock.killed().await.contains(&run3));
    assert_eq!(repeats(&h).await["repeats"], json!([]));
    let (status, again) = send(&h.app, "DELETE", &format!("/v1/repeats/{repeat}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["already_removed"], true);
    assert_eq!(again["job_ended"], true);
    h.clock.set(next as u64 + 3600);
    crate::repeat::pass(&h.launcher).await;
    assert_eq!(h.mock.start_count().await, 5, "nothing after a stop");
    let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

/// 0.2.63, the owner's case: every slot holds a repeat that finds
/// nothing to do. Once a push is refused for lack of a slot, the idle
/// repeats with `yield` give their turn: pushes take it, and each gets
/// it back when the job that took it ends. One without `yield` never
/// gives it; one asked to run now does not wait.
#[tokio::test]
async fn an_idle_repeat_with_yield_lends_its_turn_to_pushes_and_gets_it_back() {
    // More starts than `max_starting` within its 20 s.
    let h = server_harness(3, "max_starting = 20");
    prepared(&h.app, WORKER).await;
    let mut ids = Vec::new();
    for (key, yields) in [("queue-a", true), ("queue-b", true), ("queue-c", false)] {
        let push = json!({
            "image": WORKER,
            "job_key": key,
            "repeat": {"after_secs": 60, "yield": yields},
        })
        .to_string();
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&push)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["repeat"]["yield"].as_bool(), yields.then_some(true));
        ids.push((
            answer["repeat_id"].as_str().unwrap().to_string(),
            answer["id"].as_str().unwrap().to_string(),
        ));
    }
    started(&h, 3).await;
    let (a, b, c) = (ids[0].0.clone(), ids[1].0.clone(), ids[2].0.clone());
    let state = |listed: &Value, id: &str| {
        listed["repeats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone()
    };

    // Nothing to do: all three end in 40 s, and are due again by 200.
    h.clock.set(1_700_000_040);
    for (_, run) in &ids {
        h.mock.stop(run, 0).await;
    }
    crate::repeat::pass(&h.launcher).await;
    h.clock.set(1_700_000_200);

    // Without a refused push, nothing changes: the three are owed the
    // slots, and the first push is refused.
    let push = |i: usize| json!({"image": WORKER, "job_key": format!("demand-{i}")}).to_string();
    let (status, refused) = send(&h.app, "POST", "/v1/jobs", Some(&push(0))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{refused}");
    assert_eq!(refused["repeats_waiting"], 3);

    // Now there is demand: a and b give their turn, c does not.
    let listed = repeats(&h).await;
    assert_eq!(state(&listed, &a)["state"], "yielding", "{listed}");
    assert_eq!(state(&listed, &b)["state"], "yielding");
    assert_eq!(state(&listed, &c)["state"], "waiting");
    assert_eq!(
        (listed["waiting"].as_u64(), listed["yielding"].as_u64()),
        (Some(1), Some(2))
    );
    let (_, health) = send(&h.app, "GET", "/health", None).await;
    assert_eq!(
        (
            health["slots_free"].as_u64(),
            health["repeats_waiting"].as_u64(),
            health["repeats_yielding"].as_u64()
        ),
        (Some(2), Some(1), Some(2))
    );
    let mut demand = Vec::new();
    for i in 1..=2 {
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&push(i))).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        demand.push(answer["id"].as_str().unwrap().to_string());
    }
    // c's slot stays c's.
    let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(&push(3))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    crate::repeat::pass(&h.launcher).await;
    started(&h, 6).await;
    let listed = repeats(&h).await;
    assert_eq!(state(&listed, &c)["state"], "running");
    let (va, vb) = (state(&listed, &a), state(&listed, &b));
    assert_eq!(
        (va["state"].as_str(), vb["state"].as_str()),
        (Some("lent"), Some("lent"))
    );
    assert_eq!(listed["lent"], 2);
    // The one due first (their waits differ by the jitter) lends first.
    let (a, b) = if va["next_at"].as_i64() <= vb["next_at"].as_i64() {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(state(&listed, &a)["lent_to"], demand[0].as_str());
    assert_eq!(state(&listed, &b)["lent_to"], demand[1].as_str());

    // The job that took a's turn ends: the slot is a's, before any push,
    // and a runs although there is still demand.
    h.mock.stop(&demand[0], 0).await;
    h.launcher.job(&demand[0], false).await.unwrap();
    let (status, _) = send(&h.app, "POST", "/v1/jobs", Some(&push(4))).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "a's turn came back");
    crate::repeat::pass(&h.launcher).await;
    started(&h, 7).await;
    let listed = repeats(&h).await;
    let va = state(&listed, &a);
    assert_eq!(
        (va["state"].as_str(), va["runs"].as_i64()),
        (Some("running"), Some(2))
    );
    assert_eq!(state(&listed, &b)["state"], "lent");

    // A run that has not ended cannot be asked to run now.
    let (status, busy) = send(&h.app, "POST", &format!("/v1/repeats/{a}/run"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert_eq!(busy["code"], "REPEAT_RUNNING");
    let (status, _) = send(&h.app, "POST", "/v1/repeats/unknown/run", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // a idle again: due inside the demand, it gives its turn again.
    let run_a = va["job"].as_str().unwrap().to_string();
    h.clock.set(1_700_000_230);
    h.mock.stop(&run_a, 0).await;
    crate::repeat::pass(&h.launcher).await;
    h.clock.set(1_700_000_320);
    crate::repeat::pass(&h.launcher).await;
    let va = state(&repeats(&h).await, &a);
    assert_eq!(va["state"], "yielding", "{va}");
    assert_eq!(
        va["note"],
        "gives its turn: pushes were refused for lack of a slot"
    );

    // Run now: no wait, no giving its turn; it takes the free slot.
    let (status, now) = send(&h.app, "POST", &format!("/v1/repeats/{a}/run"), None).await;
    assert_eq!(status, StatusCode::OK, "{now}");
    assert_eq!(now["state"], "waiting");
    crate::repeat::pass(&h.launcher).await;
    started(&h, 8).await;
    let va = state(&repeats(&h).await, &a);
    assert_eq!(
        (va["state"].as_str(), va["runs"].as_i64()),
        (Some("running"), Some(3))
    );

    // Five minutes with no refusal: the demand is over, and an idle
    // repeat starts when it is due, as before.
    let run_a = va["job"].as_str().unwrap().to_string();
    h.clock.set(1_700_000_330);
    h.mock.stop(&run_a, 0).await;
    crate::repeat::pass(&h.launcher).await;
    h.clock
        .set(1_700_000_200 + crate::repeat::DEMAND_SECS as u64 + 300);
    assert!(!h.launcher.demand());
    // b's job and c's run end, so the slots are free.
    h.mock.stop(&demand[1], 0).await;
    let run_c = state(&repeats(&h).await, &c)["job"]
        .as_str()
        .unwrap()
        .to_string();
    h.mock.stop(&run_c, 0).await;
    crate::repeat::pass(&h.launcher).await;
    crate::repeat::pass(&h.launcher).await;
    let listed = repeats(&h).await;
    assert_eq!(state(&listed, &a)["state"], "running", "{listed}");
    assert_eq!(state(&listed, &b)["state"], "running");
    assert_eq!(
        (listed["yielding"].as_u64(), listed["lent"].as_u64()),
        (Some(0), Some(0))
    );
}

#[tokio::test]
async fn a_repeat_is_a_servers_only_one_per_slot_and_a_start_failure_backs_off() {
    let h = harness(2);
    let body = json!({"image": "alpine", "repeat": {"after_secs": 60}}).to_string();
    let (status, answer) = json_of(
        h.app
            .clone()
            .oneshot(post(&body, Some(TOKEN)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        answer["error"].as_str().unwrap().contains("for a server"),
        "{answer}"
    );
    let (status, _) = send(&h.app, "GET", "/v1/repeats", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let h = server_harness(2, "");
    prepared(&h.app, WORKER).await;
    let bad = json!({"image": WORKER, "repeat": {"after_secs": 5}}).to_string();
    let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&bad)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        answer["error"].as_str().unwrap().contains("after_secs"),
        "{answer}"
    );

    h.mock.fail_start(true).await;
    let body = json!({"image": WORKER, "repeat": {"after_secs": 300}}).to_string();
    for _ in 0..2 {
        let (status, answer) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    }
    let (status, full) = send(&h.app, "POST", "/v1/jobs", Some(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        (
            full["code"].as_str(),
            full["reason"].as_str(),
            full["limit"].as_u64()
        ),
        (Some("REPEATS_FULL"), Some("repeats_full"), Some(2))
    );

    // The container could not be created: the managed backoff, not the
    // 300 s, and the count says so.
    for _ in 0..300 {
        if h.launcher.unfinished().await.unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    crate::repeat::pass(&h.launcher).await;
    let listed = repeats(&h).await;
    for view in listed["repeats"].as_array().unwrap() {
        assert_eq!(
            (view["state"].as_str(), view["failures"].as_i64()),
            (Some("backoff"), Some(1)),
            "{view}"
        );
        assert_eq!(view["last_reason"], "start_failed");
        assert_eq!(view["next_at"], 1_700_000_030);
    }
}
