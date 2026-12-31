use super::*;

#[test]
fn a_label_is_computername_cleaned_and_short() {
    let env = |v: &str| HashMap::from([("COMPUTERNAME".to_string(), v.to_string())]);
    assert_eq!(job_label(&HashMap::new()), None);
    assert_eq!(job_label(&env("  ")), None);
    assert_eq!(job_label(&env("<>")), None);
    assert_eq!(
        job_label(&env(" Robô 7 (ACME)\n")).as_deref(),
        Some("Robô 7 (ACME)")
    );
    assert_eq!(job_label(&env("a<script>b")).as_deref(), Some("ascriptb"));
    assert_eq!(
        job_label(&env(&"x".repeat(100))).map(|l| l.len()),
        Some(LABEL_MAX)
    );
}
use crate::clock::FakeClock;
use crate::config::Settings;
use crate::mock::MockRuntime;
use std::sync::atomic::{AtomicU64, Ordering};

fn settings(slots: usize) -> Settings {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("shutup-and-run-launch-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Settings::from_toml_and_env(
        &format!(
            r#"
                token = "test-token-value-ok"
                max_slots = {slots}
                allowlist = ["alpine", "ghcr.io/owner/selenium-worker"]
                default_timeout_secs = 30
                max_timeout_secs = 120
                history_path = '{}'
                history_days = 30
                resource_profile = "none"
                "#,
            dir.join("jobs.sqlite").display()
        ),
        &HashMap::new(),
    )
    .unwrap()
}

fn harness(slots: usize) -> (Arc<Launcher>, Arc<MockRuntime>, Arc<FakeClock>) {
    let mock = Arc::new(MockRuntime::new());
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::with_clock(settings(slots), runtime, clock.clone()).unwrap();
    (launcher, mock, clock)
}

fn job(image: &str, timeout: Option<u64>) -> LaunchRequest {
    LaunchRequest {
        image: image.into(),
        env: HashMap::new(),
        timeout_secs: timeout,
        cpu: None,
        memory_bytes: None,
        shm_bytes: None,
        command: Some(vec!["sleep".into(), "30".into()]),
        job_key: None,
        callback_url: None,
        concurrency_key: None,
        files: false,
    }
}

fn harness_with(
    slots: usize,
    change: impl FnOnce(&mut Settings),
) -> (Arc<Launcher>, Arc<MockRuntime>) {
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut settings = settings(slots);
    change(&mut settings);
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    (
        Launcher::with_clock(settings, runtime, clock).unwrap(),
        mock,
    )
}

const MIB: u64 = 1024 * 1024;

#[tokio::test]
async fn every_job_gets_the_machines_limits_and_none_gets_more() {
    let limited = |s: &mut Settings| {
        s.max_job_cpus = Some(1.0);
        s.max_job_memory = Some(1024 * MIB);
        s.poll_url = Some("http://127.0.0.1:9/poll".into());
        s.poll_any_image = true;
    };
    let (launcher, mock) = harness_with(4, limited);
    // No limits asked: the machine's. A push and a polled task alike.
    launcher.launch(job("alpine", None)).await.unwrap();
    launcher
        .launch_from(job("some/other-image", None), JobSource::Poll)
        .await
        .unwrap();
    // Less than the machine's: what was asked.
    let mut small = job("alpine", None);
    small.cpu = Some(0.5);
    small.memory_bytes = Some((256 * MIB) as i64);
    launcher.launch(small).await.unwrap();
    // Exactly the machine's is allowed.
    let mut exact = job("alpine", None);
    exact.cpu = Some(1.0);
    exact.memory_bytes = Some((1024 * MIB) as i64);
    launcher.launch(exact).await.unwrap();
    launcher.settled().await;
    let mut given: Vec<(Option<i64>, Option<i64>)> = mock
        .specs()
        .await
        .iter()
        .map(|spec| (spec.nano_cpus, spec.memory_bytes))
        .collect();
    given.sort();
    let full = (Some(1_000_000_000), Some((1024 * MIB) as i64));
    assert_eq!(
        given,
        vec![
            (Some(500_000_000), Some((256 * MIB) as i64)),
            full,
            full,
            full
        ]
    );

    // More than the machine's is refused, with the limit, from either source.
    let (launcher, mock) = harness_with(4, limited);
    for source in [JobSource::Push, JobSource::Poll] {
        let mut greedy = job("alpine", None);
        greedy.cpu = Some(2.0);
        match launcher.launch_from(greedy, source).await {
            Err(LaunchError::BadRequest(msg)) => {
                assert_eq!(msg, "cpu 2 is above this machine's limit of 1 per job")
            }
            other => panic!("{other:?}"),
        }
        let mut greedy = job("alpine", None);
        greedy.memory_bytes = Some((2048 * MIB) as i64);
        match launcher.launch_from(greedy, source).await {
            Err(LaunchError::BadRequest(msg)) => assert!(
                msg.starts_with("memory 2147483648 is above this machine's limit of"),
                "{msg}"
            ),
            other => panic!("{other:?}"),
        }
        let mut invalid = job("alpine", None);
        invalid.cpu = Some(0.0);
        assert!(matches!(
            launcher.launch_from(invalid, source).await,
            Err(LaunchError::BadRequest(_))
        ));
    }
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 0);
    assert_eq!(launcher.counts().unwrap().started, 0);

    // Without the profile nothing is added and nothing is refused.
    let (launcher, mock) = harness_with(1, |_| {});
    let mut big = job("alpine", None);
    big.cpu = Some(8.0);
    launcher.launch(big).await.unwrap();
    launcher.settled().await;
    let spec = &mock.specs().await[0];
    assert_eq!(
        (spec.nano_cpus, spec.memory_bytes),
        (Some(8_000_000_000), None)
    );
}

/// Linux only: the readings come from /proc/meminfo and statvfs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_machine_short_of_memory_or_disk_takes_no_job() {
    // More than any machine has free, so the real reading is always short.
    const NEVER: u64 = u64::MAX / 2;
    for (resource, change) in [
        (
            "memory",
            (|s| s.min_free_memory = NEVER) as fn(&mut Settings),
        ),
        ("disk", |s| s.min_free_disk = NEVER),
    ] {
        let (launcher, mock) = harness_with(2, change);
        let mut keyed = job("alpine", None);
        keyed.job_key = Some("k1".into());
        match launcher.launch(keyed).await {
            Err(LaunchError::LowResources(short)) => {
                assert_eq!(short.resource, resource);
                assert_eq!(short.needed_bytes, NEVER);
            }
            other => panic!("{resource}: {other:?}"),
        }
        launcher.settled().await;
        // Nothing was stored, the job_key included, and no slot is held.
        assert_eq!(mock.start_count().await, 0);
        assert_eq!(launcher.counts().unwrap().started, 0);
        assert_eq!(launcher.slots().await.unwrap().free, 2);
        let live = launcher.live_status().await;
        assert!(live
            .waiting_for
            .unwrap()
            .starts_with(&format!("low on {resource}")));
    }
    // A bar the machine clears lets the job in.
    let (launcher, mock) = harness_with(1, |s| {
        s.min_free_memory = 1;
        s.min_free_disk = 1;
    });
    launcher.launch(job("alpine", None)).await.unwrap();
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    assert!(launcher.live_status().await.waiting_for.is_none());
}

async fn started(launcher: &Arc<Launcher>, request: LaunchRequest) -> String {
    let id = match launcher.launch(request).await.unwrap() {
        LaunchOutcome::Created(job) | LaunchOutcome::Existing(job) => job.id,
    };
    launcher.settled().await;
    id
}

#[tokio::test]
async fn every_job_that_ran_leaves_its_output_in_a_log_file_and_the_doctor_names_it() {
    let (launcher, mock, _clock) = harness(3);
    let history = launcher.settings().history_path.clone();
    let no_docker = |_: &str| -> Result<Vec<u8>, String> { Err("no docker here".into()) };

    // Running: what it printed so far, from Docker, and no file yet.
    let running = started(&launcher, job("alpine", None)).await;
    let live = |id: &str| -> Result<Vec<u8>, String> {
        assert_eq!(id, running);
        Ok(b"step 1\nstep 2\n".to_vec())
    };
    let out = crate::jobs::logs_out(&history, Some(&running), Some(1), &live);
    assert_eq!(out.code, 0, "{}", out.json);
    assert_eq!(
        (out.json["live"].clone(), out.json["status"].clone()),
        (json!(true), json!("running"))
    );
    assert_eq!(out.text, "step 2");
    let out = crate::jobs::logs_out(&history, Some(&running), None, &no_docker);
    assert_eq!(out.json["code"], "JOB_LOG_MISSING");
    assert!(out.text.contains("no docker here"), "{}", out.text);
    assert!(launcher.stop(&running).await.unwrap());

    let ok = started(&launcher, job("alpine", None)).await;
    mock.set_output(&ok, "hello from the job\n").await;
    mock.stop(&ok, 0).await;
    launcher.on_exit(&ok, 0).await;
    let saved = crate::joblogs::path(&history, &ok);
    assert_eq!(
        std::fs::read_to_string(&saved).unwrap(),
        "hello from the job\n"
    );
    assert!(crate::cli::last_job_check(&history).is_none());

    let bad = started(&launcher, job("alpine", None)).await;
    mock.set_output(&bad, "step 1\nTraceback: boom\n").await;
    mock.stop(&bad, 3).await;
    launcher.on_exit(&bad, 3).await;
    // By the start of its id, and --last, with --tail.
    let out = crate::jobs::logs_out(&history, Some(&bad[..8]), None, &no_docker);
    assert_eq!(out.code, 0, "{}", out.json);
    assert_eq!(out.json["status"], "failed");
    assert_eq!(out.json["exit_code"], 3);
    assert!(out.text.contains("Traceback: boom"));
    let last = crate::jobs::logs_out(&history, None, Some(1), &no_docker);
    assert_eq!(last.json["id"], bad.as_str());
    assert_eq!(last.text, "Traceback: boom");
    // `jobs --json` says where, and the doctor which command reads it.
    let listed = crate::jobs::jobs_out(&history, 5);
    assert_eq!(
        listed.json["jobs"][0]["log"]["command"],
        format!("shutup-and-run jobs logs {bad}")
    );
    assert!(listed
        .text
        .contains(&format!("log: shutup-and-run jobs logs {bad}")));
    let check = crate::cli::last_job_check(&history).unwrap();
    assert!(check.soft && !check.ok);
    assert_eq!(check.code(), "LAST_JOB_FAILED");
    assert_eq!(
        check.hint(),
        format!("Read what it printed: `shutup-and-run jobs logs {bad}`.")
    );

    // A person's stop and a timeout keep theirs too.
    let stopped = started(&launcher, job("alpine", None)).await;
    assert!(launcher.stop(&stopped).await.unwrap());
    assert!(crate::joblogs::info(&history, &stopped).is_some());

    // Not there: an unknown id, a job that never started a container.
    let unknown = crate::jobs::logs_out(&history, Some("nope"), None, &no_docker);
    assert_eq!(
        (unknown.code, unknown.json["code"].as_str()),
        (1, Some("JOB_NOT_FOUND"))
    );
    mock.fail_start(true).await;
    let never = started(&launcher, job("alpine", None)).await;
    mock.fail_start(false).await;
    let missing = crate::jobs::logs_out(&history, Some(&never), None, &no_docker);
    assert_eq!(missing.json["code"], "JOB_LOG_MISSING");
    assert!(missing.text.contains("never started"));
    assert_eq!(
        crate::cli::last_job_check(&history).unwrap().code(),
        "LAST_JOB_FAILED_NO_LOG"
    );

    // A log that cannot be written is a warning, not a failed worker.
    std::fs::remove_dir_all(crate::joblogs::dir(&history)).unwrap();
    std::fs::write(crate::joblogs::dir(&history), b"in the way").unwrap();
    let unlucky = started(&launcher, job("alpine", None)).await;
    mock.stop(&unlucky, 0).await;
    launcher.on_exit(&unlucky, 0).await;
    assert_eq!(
        ended(&launcher, &unlucky).await,
        (Some(crate::REASON_EXITED.into()), Some(0))
    );
    started(&launcher, job("alpine", None)).await;
}

async fn ended(launcher: &Launcher, id: &str) -> (Option<String>, Option<i64>) {
    let job = launcher.job(id, false).await.unwrap().unwrap();
    (job.reason, job.exit_code)
}

#[tokio::test]
async fn a_job_that_ended_while_nobody_watched_is_interrupted() {
    let (launcher, mock, _) = harness(4);
    let mut ids = Vec::new();
    for _ in 0..4 {
        ids.push(started(&launcher, job("alpine", None)).await);
    }
    // The worker comes back after the PC was shut down under three jobs.
    mock.vanish(&ids[0]).await;
    mock.stop_unseen(&ids[1], 255).await;
    mock.stop_unseen(&ids[2], 0).await;
    launcher.reconcile().await;
    let interrupted = Some(REASON_INTERRUPTED.to_string());
    let exited = Some(REASON_EXITED.to_string());
    assert_eq!(ended(&launcher, &ids[0]).await, (interrupted.clone(), None));
    assert_eq!(ended(&launcher, &ids[1]).await, (interrupted, Some(255)));
    // It finished well while the worker was away: that is what it is.
    assert_eq!(ended(&launcher, &ids[2]).await, (exited.clone(), Some(0)));
    // The fourth still runs, and nothing was started again.
    assert_eq!(ended(&launcher, &ids[3]).await, (None, None));
    assert_eq!(mock.start_count().await, 4);
    // A non-zero exit the worker saw is a job that failed, as before.
    launcher.on_exit(&ids[3], 255).await;
    assert_eq!(ended(&launcher, &ids[3]).await, (exited, Some(255)));
    // A second pass finds nothing to end twice.
    launcher.reconcile().await;
    assert_eq!(launcher.delivery().interrupted, 2);
    assert_eq!(launcher.counts().unwrap().finished, 4);
}

#[tokio::test]
async fn an_interruption_reaches_the_callback_and_a_refused_callback_is_tried_again() {
    use std::sync::Mutex as StdMutex;
    // A receiver that is down for the first three requests.
    let seen: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
    let hits = seen.clone();
    let app = axum::Router::new().route(
        "/callback",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let hits = hits.clone();
            async move {
                let mut hits = hits.lock().unwrap();
                hits.push(body);
                if hits.len() <= 3 {
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                } else {
                    axum::http::StatusCode::NO_CONTENT
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/callback", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let wait_for = |count: usize| {
        let seen = seen.clone();
        async move {
            for _ in 0..500 {
                if seen.lock().unwrap().len() >= count {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("{count} callbacks never came");
        }
    };

    let (launcher, mock, clock) = harness(2);
    let mut request = job("alpine", None);
    request.job_key = Some("case-0001".into());
    request.callback_url = Some(url);
    let id = started(&launcher, request).await;
    mock.vanish(&id).await;
    clock.set(1_700_000_100);
    launcher.reconcile().await;
    wait_for(3).await;
    let body = seen.lock().unwrap()[0].clone();
    assert_eq!(body["id"], id.as_str());
    assert_eq!(body["job_key"], "case-0001");
    assert_eq!(body["status"], "exited");
    assert_eq!(body["reason"], "interrupted");
    assert!(body["exit_code"].is_null());
    // Nobody answered, and the page says so.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let waiting = launcher.delivery();
    assert_eq!(
        (
            waiting.interrupted,
            waiting.interrupted_unnotified,
            waiting.pending,
            waiting.failed
        ),
        (1, 1, 1, 0)
    );
    // Not while the first tries may still be running.
    assert_eq!(launcher.retry_callbacks().await.unwrap(), 0);
    clock.set(1_700_000_100 + 31);
    assert_eq!(launcher.retry_callbacks().await.unwrap(), 1);
    assert_eq!(seen.lock().unwrap().len(), 4);
    assert_eq!(seen.lock().unwrap()[3], body);
    let done = launcher.delivery();
    assert_eq!(
        (done.interrupted, done.interrupted_unnotified, done.pending),
        (1, 0, 0)
    );
    // Answered once, it is not sent again, and the job was not run again.
    assert_eq!(launcher.retry_callbacks().await.unwrap(), 0);
    assert_eq!(seen.lock().unwrap().len(), 4);
    assert_eq!(mock.start_count().await, 1);

    // A receiver that never answers: an hour of tries, then given up.
    let mut request = job("alpine", None);
    request.callback_url = Some("http://127.0.0.1:9/nobody".into());
    let lost = started(&launcher, request).await;
    launcher.on_exit(&lost, 0).await;
    clock.set(1_700_000_131 + CALLBACK_RETRY_SECS as u64 + 1);
    assert_eq!(launcher.retry_callbacks().await.unwrap(), 0);
    let gave_up = launcher.delivery();
    assert_eq!((gave_up.pending, gave_up.failed), (0, 1));
    // A job without a callback URL is only recorded.
    let quiet = started(&launcher, job("alpine", None)).await;
    mock.vanish(&quiet).await;
    launcher.reconcile().await;
    let last = launcher.delivery();
    assert_eq!(
        (last.interrupted, last.interrupted_unnotified, last.pending),
        (2, 0, 0)
    );
}

#[tokio::test]
async fn a_pc_in_use_makes_a_new_job_wait_and_an_unknown_idle_time_does_not() {
    use crate::host::Feed;
    let idle = |secs| {
        Some(Feed {
            idle_secs: Some(secs),
            ..Feed::default()
        })
    };
    assert_eq!(user_active(0, idle(0)), None);
    assert_eq!(user_active(300, None), None);
    assert_eq!(user_active(300, Some(Feed::default())), None);
    assert_eq!(user_active(300, idle(300)), None);
    assert_eq!(
        user_active(300, idle(299)),
        Some(UserActive {
            idle_secs: 299,
            needed_secs: 300
        })
    );

    // The only test that sets the feed and a launcher that reads it.
    let (launcher, mock) = harness_with(2, |s| s.min_idle_secs = 300);
    crate::host::note(idle(1000).unwrap());
    let first = started(&launcher, job("alpine", None)).await;
    // The person comes back: the running job stays, a new one waits.
    crate::host::note(idle(2).unwrap());
    match launcher.launch(job("alpine", None)).await {
        Err(LaunchError::UserActive(active)) => assert_eq!(active.idle_secs, 2),
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.start_count().await, 1);
    assert_eq!(mock.killed().await, Vec::<String>::new());
    assert_eq!(ended(&launcher, &first).await, (None, None));
    let live = launcher.live_status().await;
    assert_eq!(
        live.waiting_for.as_deref(),
        Some("the PC is in use: idle for 2s, 300s needed")
    );
    assert!(live.computer.user_active);
    crate::host::note(idle(300).unwrap());
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 2);
}

fn with_certificate(s: &mut Settings) {
    let base = s.history_path.parent().unwrap().to_path_buf();
    s.certificate_dir = base.join("certificate");
    s.secrets_dir = base.join("secrets");
    crate::certificate::import(&s.certificate_dir, b"not-a-real-pfx", "the-password").unwrap();
    s.certificate_enabled = true;
}

#[tokio::test]
async fn a_job_knows_its_callback_url_unless_it_has_its_own() {
    let (launcher, mock) = harness_with(3, |_| {});
    let url = "https://n8n.example.com/end?run=1";
    let asked = |mine: Option<&str>, url: Option<&str>| {
        let mut req = job("alpine", None);
        req.callback_url = url.map(String::from);
        if let Some(mine) = mine {
            req.env.insert("CALLBACK_URL".into(), mine.into());
        }
        req
    };
    for req in [
        asked(None, Some(url)),
        asked(Some("mine"), Some(url)),
        asked(None, None),
    ] {
        launcher.launch(req).await.unwrap();
    }
    launcher.settled().await;
    let mut envs: Vec<Vec<String>> = mock.specs().await.into_iter().map(|s| s.env).collect();
    envs.sort();
    assert_eq!(
        envs,
        [
            vec![],
            vec![format!("CALLBACK_URL={url}")],
            vec!["CALLBACK_URL=mine".to_string()],
        ]
    );
}

#[tokio::test]
async fn every_container_gets_the_certificate_when_passthrough_is_on_and_none_when_off() {
    // Off, the default: nothing is mounted and a job's env is its own.
    let (launcher, mock) = harness_with(1, |_| {});
    assert!(!launcher.settings().certificate_enabled);
    let mut plain = job("alpine", None);
    plain
        .env
        .insert("SHUTUP_AND_RUN_CERT_PATH".into(), "/mine".into());
    launcher.launch(plain).await.unwrap();
    launcher.settled().await;
    let spec = &mock.specs().await[0];
    assert!(spec.binds.is_empty());
    assert_eq!(spec.env, vec!["SHUTUP_AND_RUN_CERT_PATH=/mine"]);

    // On: two jobs at once, each with its own read-only copies.
    let (launcher, mock) = harness_with(2, with_certificate);
    let secrets = launcher.settings().secrets_dir.clone();
    let mut sneaky = job("alpine", None);
    sneaky
        .env
        .insert("SHUTUP_AND_RUN_CERT_PATH".into(), "/etc/shadow".into());
    sneaky
        .env
        .insert("SHUTUP_AND_RUN_CERT_PASSWORD_FILE".into(), "/x".into());
    sneaky.env.insert("JOB".into(), "a".into());
    let first = match launcher.launch(sneaky).await.unwrap() {
        LaunchOutcome::Created(job) => job.id,
        other => panic!("{other:?}"),
    };
    let second = match launcher.launch(job("alpine", None)).await.unwrap() {
        LaunchOutcome::Created(job) => job.id,
        other => panic!("{other:?}"),
    };
    launcher.settled().await;
    for spec in mock.specs().await {
        assert_eq!(spec.binds.len(), 2);
        assert!(spec.binds[0].ends_with(":/run/shutup-and-run/certificate/client.pfx:ro"));
        assert!(spec.binds[1].ends_with(":/run/shutup-and-run/secrets/certificate-password:ro"));
        // The paths are the machine's, whatever the job said. The password is in no variable.
        assert!(spec.env.contains(
            &"SHUTUP_AND_RUN_CERT_PATH=/run/shutup-and-run/certificate/client.pfx".to_string()
        ));
        assert!(spec.env.contains(
            &"SHUTUP_AND_RUN_CERT_PASSWORD_FILE=/run/shutup-and-run/secrets/certificate-password"
                .to_string()
        ));
        assert!(!spec
            .env
            .iter()
            .any(|e| e.contains("/etc/shadow") || e.ends_with("=/x")));
        assert!(!spec.env.iter().any(|e| e.contains("the-password")));
    }
    for id in [&first, &second] {
        assert_eq!(
            std::fs::read_to_string(secrets.join(id).join("certificate-password")).unwrap(),
            "the-password"
        );
    }
    // A job that ends, here by its timeout, takes its copies with it.
    // The other job's stay, and the stored job never held the password.
    launcher.on_exit(&first, 0).await;
    assert!(!secrets.join(&first).exists());
    assert!(secrets.join(&second).exists());
    let stored = format!("{:?}", launcher.job(&first, true).await.unwrap().unwrap());
    assert!(!stored.contains("the-password") && !stored.contains("certificate"));
    assert!(
        !callback_body(&launcher.job(&first, false).await.unwrap().unwrap())
            .to_string()
            .contains("password")
    );
    // After a restart, copies of jobs that are gone are swept.
    std::fs::create_dir_all(secrets.join("0123456789abcdef0123456789abcdef")).unwrap();
    launcher.reconcile().await;
    assert!(!secrets.join("0123456789abcdef0123456789abcdef").exists());
    assert!(secrets.join(&second).exists());

    // A start that fails leaves nothing behind either.
    let (launcher, mock) = harness_with(1, with_certificate);
    mock.fail_start(true).await;
    launcher.launch(job("alpine", None)).await.unwrap();
    launcher.settled().await;
    assert_eq!(
        std::fs::read_dir(&launcher.settings().secrets_dir)
            .unwrap()
            .count(),
        0
    );

    // On, but the certificate is gone: the job fails rather than run without it.
    let (launcher, mock) = harness_with(1, |s| {
        with_certificate(s);
        crate::certificate::forget(&s.certificate_dir).unwrap();
    });
    launcher.launch(job("alpine", None)).await.unwrap();
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 0);
    let failed = launcher.last_job().unwrap().unwrap();
    assert_eq!(failed.reason.as_deref(), Some(REASON_START_FAILED));
}

#[tokio::test]
async fn only_a_poll_task_skips_the_allowlist_and_only_when_configured() {
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut settings = settings(2);
    settings.poll_url = Some("http://127.0.0.1:9/poll".into());

    // Default: the allowlist applies to both sources.
    let launcher = Launcher::new(settings.clone(), runtime.clone()).unwrap();
    for source in [JobSource::Push, JobSource::Poll] {
        let err = launcher
            .launch_from(job("redis:7", None), source)
            .await
            .unwrap_err();
        assert!(matches!(err, LaunchError::Forbidden), "{source:?}: {err}");
    }

    // poll_any_image: the poll task runs, the pushed job is still refused,
    // and the image name is still checked.
    settings.poll_any_image = true;
    let launcher = Launcher::new(settings, runtime).unwrap();
    let err = launcher
        .launch_from(job("redis:7", None), JobSource::Push)
        .await
        .unwrap_err();
    assert!(matches!(err, LaunchError::Forbidden));
    let err = launcher
        .launch_from(job("Bad Image", None), JobSource::Poll)
        .await
        .unwrap_err();
    assert!(matches!(err, LaunchError::BadRequest(_)));
    assert!(matches!(
        launcher
            .launch_from(job("redis:7", None), JobSource::Poll)
            .await
            .unwrap(),
        LaunchOutcome::Created(_)
    ));
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
}

#[tokio::test]
async fn preseeded_containers_count_as_slots() {
    let (launcher, mock, _) = harness(2);
    mock.seed_running("aa11", 1_700_000_100).await;
    mock.seed_running("bb22", 1_700_000_100).await;
    let err = launcher.launch(job("alpine", None)).await.unwrap_err();
    assert!(matches!(
        err,
        LaunchError::NoSlots {
            used: 2,
            total: 2,
            ..
        }
    ));
    assert_eq!(mock.start_count().await, 0);
}

#[tokio::test]
async fn a_job_that_answers_sigterm_during_the_grace_still_reads_as_killed() {
    let (launcher, mock, _clock) = harness(2);
    // Its time ran out: the reaper marked it and sent SIGTERM, and the
    // job exited 0 by itself before SIGKILL; the die event comes first.
    let late = started(&launcher, job("alpine", Some(10))).await;
    launcher.timeouts.lock().await.insert(late.clone());
    mock.stop(&late, 0).await;
    launcher.on_exit(&late, 0).await;
    let row = launcher.job(&late, false).await.unwrap().unwrap();
    assert_eq!(
        (row.reason.as_deref(), row.exit_code),
        (Some(REASON_TIMEOUT), Some(137))
    );
    // Stopped on a person's word, it answered SIGTERM with 143.
    let asked = started(&launcher, job("alpine", None)).await;
    launcher.stops.lock().await.insert(asked.clone());
    mock.stop(&asked, 143).await;
    launcher.on_exit(&asked, 143).await;
    let row = launcher.job(&asked, false).await.unwrap().unwrap();
    assert_eq!(
        (row.reason.as_deref(), row.exit_code),
        (Some(REASON_LAUNCHER), Some(137))
    );
}

#[tokio::test]
async fn timeout_kills_and_history_survives_a_new_process() {
    let (launcher, mock, clock) = harness(1);
    let LaunchOutcome::Created(created) = launcher.launch(job("alpine", Some(10))).await.unwrap()
    else {
        panic!("expected a new job");
    };
    launcher.settled().await;
    let id = created.id;
    clock.set(1_700_000_009);
    assert!(launcher.reap_once().await.unwrap().is_empty());
    let running = launcher.job(&id, false).await.unwrap().unwrap();
    assert_eq!(running.status(), "running");

    clock.set(1_700_000_010);
    assert_eq!(launcher.reap_once().await.unwrap(), vec![id.clone()]);
    assert_eq!(mock.killed().await, vec![id.clone()]);
    let finished = launcher.job(&id, true).await.unwrap().unwrap();
    assert_eq!(finished.reason.as_deref(), Some(REASON_TIMEOUT));
    assert_eq!(finished.exit_code, Some(137));
    assert!(finished.logs.unwrap().contains("log "));

    let path = launcher.settings().history_path.clone();
    let clock2 = Arc::new(FakeClock::new(1_700_000_011));
    let empty = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = empty.clone();
    let mut settings = settings(1);
    settings.history_path = path;
    settings.token = launcher.settings().token.clone();
    let restarted = Launcher::with_clock(settings, runtime, clock2).unwrap();
    let again = restarted.job(&id, true).await.unwrap().unwrap();
    assert_eq!(again.reason.as_deref(), Some(REASON_TIMEOUT));
    assert_eq!(again.exit_code, Some(137));
}

#[tokio::test]
async fn a_running_job_is_visible_from_a_new_process() {
    let (launcher, mock, clock) = harness(1);
    let LaunchOutcome::Created(created) = launcher.launch(job("alpine", None)).await.unwrap()
    else {
        panic!("created");
    };
    launcher.settled().await;
    let path = launcher.settings().history_path.clone();
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut restarted_settings = settings(1);
    restarted_settings.history_path = path;
    let restarted = Launcher::with_clock(restarted_settings, runtime, clock).unwrap();
    let view = restarted.job(&created.id, false).await.unwrap().unwrap();
    assert_eq!(view.status(), "running");
    assert_eq!(view.id, created.id);
}

#[tokio::test]
async fn start_failure_is_recorded_and_the_key_is_not_retried() {
    let (launcher, mock, _) = harness(1);
    mock.fail_start(true).await;
    let mut req = job("alpine", None);
    req.job_key = Some("once".into());
    // The answer is still 202. The failure shows on the job afterwards.
    let LaunchOutcome::Created(created) = launcher.launch(req.clone()).await.unwrap() else {
        panic!("expected a new job");
    };
    let id = created.id;
    launcher.settled().await;
    assert_eq!(launcher.slots().await.unwrap().used, 0);
    let LaunchOutcome::Existing(existing) = launcher.launch(req).await.unwrap() else {
        panic!("retry should see the failed row");
    };
    assert_eq!(existing.logs.as_deref(), Some("failed to start container"));
    assert_eq!(existing.id, id);
    assert_eq!(existing.reason.as_deref(), Some(REASON_START_FAILED));
    assert_eq!(mock.start_count().await, 0);
}

#[tokio::test]
async fn a_job_holds_its_slot_while_the_image_is_pulled() {
    let (launcher, mock, _) = harness(1);
    let LaunchOutcome::Created(created) = launcher.launch(job("alpine", None)).await.unwrap()
    else {
        panic!("created");
    };
    // Nothing has started yet, and the slot is already taken.
    assert_eq!(mock.start_count().await, 0);
    assert_eq!(launcher.slots().await.unwrap().used, 1);
    let err = launcher.launch(job("alpine", None)).await.unwrap_err();
    assert!(matches!(
        err,
        LaunchError::NoSlots {
            used: 1,
            total: 1,
            ..
        }
    ));
    let view = launcher.job(&created.id, true).await.unwrap().unwrap();
    assert_eq!(view.status(), "running");
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    assert_eq!(launcher.slots().await.unwrap().used, 1);
    assert_eq!(mock.running_ids().await, vec![created.id]);
}

#[tokio::test]
async fn same_job_key_does_not_start_twice() {
    let (launcher, mock, _) = harness(2);
    let mut first = job("alpine", None);
    first.job_key = Some("run-1".into());
    let second = first.clone();
    let LaunchOutcome::Created(created) = launcher.launch(first).await.unwrap() else {
        panic!("created");
    };
    launcher.settled().await;
    let LaunchOutcome::Existing(existing) = launcher.launch(second).await.unwrap() else {
        panic!("existing");
    };
    assert_eq!(created.id, existing.id);
    assert_eq!(mock.start_count().await, 1);
}

#[tokio::test]
async fn drain_rejects_before_a_container_starts() {
    let (launcher, mock, _) = harness(1);
    launcher.set_draining(true).unwrap();
    let err = launcher.launch(job("alpine", None)).await.unwrap_err();
    assert!(matches!(err, LaunchError::Draining));
    assert_eq!(mock.start_count().await, 0);
    assert!(launcher.slots().await.unwrap().draining);
    launcher.set_draining(false).unwrap();
    assert!(launcher.launch(job("alpine", None)).await.is_ok());
    launcher.settled().await;
}

#[tokio::test]
async fn a_pause_for_a_while_ends_by_itself() {
    let (launcher, _, clock) = harness(1);
    let until = launcher.pause_for(3600).unwrap();
    assert_eq!(until, 1_700_000_000 + 3600);
    assert!(launcher.draining().unwrap());
    assert_eq!(launcher.paused_until(), Some(until));
    let err = launcher.launch(job("alpine", None)).await.unwrap_err();
    assert!(matches!(err, LaunchError::Draining));
    clock.set(1_700_000_000 + 3600);
    assert!(!launcher.draining().unwrap());
    assert_eq!(launcher.paused_until(), None);
    assert!(launcher.launch(job("alpine", None)).await.is_ok());
    launcher.settled().await;
    // A pause until someone resumes has no end.
    launcher.set_draining(true).unwrap();
    assert!(launcher.draining().unwrap());
    assert_eq!(launcher.paused_until(), None);
}

#[tokio::test]
async fn purge_uses_the_configured_window() {
    let (launcher, _, clock) = harness(1);
    let LaunchOutcome::Created(created) = launcher.launch(job("alpine", Some(10))).await.unwrap()
    else {
        panic!("created");
    };
    launcher.settled().await;
    clock.set(1_700_000_000 + 10);
    launcher.reap_once().await.unwrap();
    clock.set(1_700_000_000 + 10 + 31 * 86_400);
    assert_eq!(launcher.purge_once().unwrap(), 1);
    assert!(launcher.job(&created.id, false).await.unwrap().is_none());
}

// ----- safety of the computer's owner (shared-pc profile) -----

use crate::safety::{Admission, Level, Readings};

const GIB: u64 = 1024 * MIB;
const T0: u64 = 1_700_000_000;

/// A shared PC, with the memory and disk waits off unless a test sets them.
fn shared(slots: usize) -> (Arc<Launcher>, Arc<MockRuntime>, Arc<FakeClock>) {
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut settings = settings(slots);
    settings.shared_pc = true;
    let clock = Arc::new(FakeClock::new(T0));
    let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
    (launcher, mock, clock)
}

#[tokio::test]
async fn memory_says_what_to_free_counts_the_wait_and_remembers_the_hour() {
    let (launcher, _, clock) = shared(2);
    launcher.set_readings(with_memory(GIB));
    let live = launcher.live_status().await;
    let need = live.memory.need.unwrap();
    assert_eq!(need.place, "machine");
    assert_eq!(need.to_free_bytes, 16 * GIB / 100 * 15 - GIB);
    assert_eq!(live.memory.waiting_since, Some(T0 as i64));
    assert_eq!(live.memory.waited_today_secs, 0);
    clock.set(T0 + 90);
    let live = launcher.live_status().await;
    assert_eq!(live.memory.waited_today_secs, 90);
    assert_eq!(live.memory.waited_week_secs, 90);
    // The hour ran short and is said; with one hour read, no lend_hours
    // is offered yet (`memory::MIN_SAMPLED_HOURS`).
    let hours = live.memory.short_hours.unwrap();
    assert_eq!(hours.suggested_lend_hours, None);

    launcher.set_readings(Readings::healthy());
    clock.set(T0 + 100);
    let live = launcher.live_status().await;
    assert_eq!(live.memory.need, None);
    assert_eq!(live.memory.waiting_since, None);
    assert_eq!(live.memory.waited_today_secs, 100);
    // Counted once, however often the status is read.
    assert_eq!(launcher.live_status().await.memory.waited_today_secs, 100);

    // A paused worker is not waiting for memory.
    launcher.set_readings(with_memory(GIB));
    launcher.set_draining(true).unwrap();
    clock.set(T0 + 200);
    assert_eq!(launcher.live_status().await.memory.waiting_since, None);
}

fn with_memory(available: u64) -> Readings {
    let mut readings = Readings::healthy();
    readings.inner.memory_available = Some(available);
    readings
}

/// The 2 vCPU, 5 GB Windows PC of the manual test, with room left.
fn small_windows_pc() -> Readings {
    Readings {
        windows: true,
        inner: crate::safety::Inner {
            cpus: Some(2),
            memory_total: Some(2 * GIB),
            memory_available: Some(GIB + GIB / 2),
            disk_free: Some(50 * GIB),
            load1: Some(0.1),
        },
        host: Some(crate::host::Feed {
            idle_secs: Some(900),
            memory_total: Some(5 * GIB),
            memory_available: Some(2 * GIB),
            cpus: Some(2),
            cpu_busy_percent: Some(8),
            disk_available: Some(40 * GIB),
            ..Default::default()
        }),
    }
}

async fn refused(launcher: &Arc<Launcher>, source: JobSource) -> LaunchError {
    let err = launcher
        .launch_from(job("alpine", None), source)
        .await
        .unwrap_err();
    launcher.settled().await;
    err
}

#[tokio::test]
async fn a_healthy_shared_pc_starts_jobs_and_asks_nobody() {
    let (launcher, mock, _) = shared(2);
    let report = launcher.safety();
    assert!(report.applies);
    assert_eq!(
        (report.level, report.admission),
        (Level::Healthy, Admission::Open)
    );
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 1);
    let live = launcher.live_status().await;
    assert!(live.waiting_for.is_none());
    assert!(live.safety.incidents.is_empty());
}

#[tokio::test]
async fn a_dedicated_server_is_not_assessed_whatever_its_readings() {
    let (launcher, mock, _) = harness(1);
    launcher.set_readings(Readings::default());
    assert!(!launcher.safety().applies);
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 1);
}

#[tokio::test]
async fn critical_memory_blocks_every_path_stores_nothing_and_recovers_past_the_line() {
    let (launcher, mock, _) = shared(2);
    launcher.set_readings(with_memory(GIB));
    for source in [JobSource::Push, JobSource::Poll] {
        match refused(&launcher, source).await {
            LaunchError::SafetyBlocked(found) => {
                assert_eq!(found[0].code, crate::safety::MEMORY_CRITICAL)
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(mock.start_count().await, 0);
    assert_eq!(launcher.counts().unwrap().started, 0);
    assert_eq!(launcher.slots().await.unwrap().free, 2);
    let live = launcher.live_status().await;
    assert!(live
        .waiting_for
        .as_deref()
        .unwrap()
        .starts_with("blocked to protect this computer: SAFETY_MEMORY_CRITICAL"));
    // Seen once by the status loop: one incident, however often it looks.
    launcher.live_status().await;
    let kinds = |live: &crate::status::Live| -> Vec<String> {
        live.safety
            .incidents
            .iter()
            .map(|i| i.kind.clone())
            .collect()
    };
    assert_eq!(kinds(&launcher.live_status().await), vec!["blocked"]);

    // Better, and not yet past the recovery line (2.4 GiB of 16): held.
    launcher.set_readings(with_memory(2 * GIB));
    assert!(matches!(
        refused(&launcher, JobSource::Push).await,
        LaunchError::SafetyBlocked(_)
    ));
    launcher.set_readings(with_memory(8 * GIB));
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 1);
    assert_eq!(
        kinds(&launcher.live_status().await),
        vec!["recovered", "blocked"]
    );
}

#[tokio::test]
async fn saturated_cpu_a_full_disk_and_missing_readings_each_block() {
    type Break = fn(&mut Readings);
    let cases: Vec<(&str, Break)> = vec![
        (crate::safety::CPU_CRITICAL, |r| r.inner.load1 = Some(40.0)),
        (crate::safety::DISK_CRITICAL, |r| {
            r.inner.disk_free = Some(GIB)
        }),
        (crate::safety::TELEMETRY_MISSING, |r| {
            r.inner.memory_available = None
        }),
        (crate::safety::TELEMETRY_MISSING, |r| r.inner.load1 = None),
        (crate::safety::TELEMETRY_MISSING, |r| {
            r.inner.disk_free = None
        }),
    ];
    for (code, change) in cases {
        let (launcher, mock, _) = shared(1);
        let mut readings = Readings::healthy();
        change(&mut readings);
        launcher.set_readings(readings);
        match refused(&launcher, JobSource::Push).await {
            LaunchError::SafetyBlocked(found) => assert_eq!(found[0].code, code),
            other => panic!("{code}: {other:?}"),
        }
        assert_eq!(mock.start_count().await, 0, "{code}");
        // The same machine, fine again, takes the job.
        launcher.set_readings(Readings::healthy());
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1, "{code}");
    }
}

#[tokio::test]
async fn a_job_needs_its_own_memory_free_not_only_the_usual() {
    let (launcher, mock, _) = shared(2);
    // The usual need is 1 GiB; 3 GiB are free of 16.
    let mut readings = with_memory(3 * GIB + 300 * MIB);
    readings.inner.memory_total = Some(16 * GIB);
    launcher.set_readings(readings);
    let mut big = job("alpine", None);
    big.memory_bytes = Some((4 * GIB) as i64);
    // With the wait off nothing is compared.
    started(&launcher, big.clone()).await;
    assert_eq!(mock.start_count().await, 1);

    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut cfg = settings(2);
    cfg.shared_pc = true;
    cfg.min_free_memory = GIB;
    let launcher = Launcher::with_clock(cfg, runtime, Arc::new(FakeClock::new(T0))).unwrap();
    // 20% of 16 GiB is 3.2: above the warning line, under the job's 4 GiB.
    let mut readings = with_memory(3 * GIB + 300 * MIB);
    readings.inner.memory_total = Some(16 * GIB);
    launcher.set_readings(readings);
    match launcher.launch(big).await {
        Err(LaunchError::LowResources(short)) => {
            assert_eq!((short.resource, short.needed_bytes), ("memory", 4 * GIB))
        }
        other => panic!("{other:?}"),
    }
    // A job of the usual size still fits.
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 1);
}

/// A shared PC of 8 GiB (on Windows, the WSL2 VM), 1 GiB kept for its
/// owner: its jobs may commit 7 GiB together.
fn eight_gib(max_job_memory: Option<u64>) -> (Arc<Launcher>, Arc<MockRuntime>) {
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut cfg = settings(3);
    cfg.shared_pc = true;
    cfg.min_free_memory = GIB;
    cfg.max_job_memory = max_job_memory;
    let launcher = Launcher::with_clock(cfg, runtime, Arc::new(FakeClock::new(T0))).unwrap();
    launcher.set_readings(eight_gib_free(7 * GIB + GIB / 2));
    (launcher, mock)
}

fn eight_gib_free(available: u64) -> Readings {
    let mut readings = with_memory(available);
    readings.inner.memory_total = Some(8 * GIB);
    readings
}

fn asking(memory: u64) -> LaunchRequest {
    let mut request = job("alpine", None);
    request.memory_bytes = Some(memory as i64);
    request
}

#[tokio::test]
async fn two_jobs_that_each_fit_the_machine_wait_when_their_limits_together_do_not() {
    let (launcher, mock) = eight_gib(Some(4 * GIB));
    let first = started(&launcher, asking(4 * GIB)).await;
    // The first has not used its memory yet: 7.3 GiB are free, more
    // than the second's 4. What it may come to use is counted, not that.
    launcher.set_readings(eight_gib_free(7 * GIB + 300 * MIB));
    for source in [JobSource::Push, JobSource::Poll] {
        match launcher.launch_from(asking(4 * GIB), source).await {
            Err(LaunchError::Committed(c)) => assert_eq!(
                (c.committed_bytes, c.quota_bytes, c.needed_bytes),
                (4 * GIB, 7 * GIB, 4 * GIB)
            ),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(mock.start_count().await, 1);
    // A pull worker does not ask for a task of the machine's size, and
    // the status says why.
    assert_eq!(
        launcher.live_status().await.waiting_for.as_deref(),
        Some("memory committed to jobs: 4.0 GiB of 7.0 GiB, 4.0 GiB more asked")
    );
    // One that fits beside it starts: 7 of 7.
    let second = started(&launcher, asking(3 * GIB)).await;
    assert_eq!(mock.start_count().await, 2);

    // When one ends, its limit is no longer counted.
    mock.stop(&first, 0).await;
    launcher.job(&first, false).await.unwrap();
    let third = started(&launcher, asking(4 * GIB)).await;
    assert_eq!(mock.start_count().await, 3);
    for id in [&second, &third] {
        mock.stop(id, 0).await;
        launcher.job(id, false).await.unwrap();
    }
    assert!(launcher.live_status().await.waiting_for.is_none());
}

#[tokio::test]
async fn the_memory_free_now_and_the_memory_committed_are_two_waits() {
    // Within what the jobs may commit (3 of 7), but the person at the PC
    // uses the memory: the physical wait, not the committed one.
    let (launcher, mock) = eight_gib(None);
    launcher.set_readings(eight_gib_free(2 * GIB));
    match launcher.launch(asking(3 * GIB)).await {
        Err(LaunchError::LowResources(short)) => {
            assert_eq!((short.resource, short.needed_bytes), ("memory", 3 * GIB))
        }
        other => panic!("{other:?}"),
    }
    // A job whose limit alone is more than the 7 GiB would wait forever:
    // refused, never cut down, even with nothing running.
    launcher.set_readings(eight_gib_free(7 * GIB + GIB / 2));
    match launcher.launch(asking(7 * GIB + GIB / 2)).await {
        Err(LaunchError::BadRequest(msg)) => assert_eq!(
            msg,
            "memory 8053063680 is above the 7516192768 bytes this machine commits to all its jobs"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.start_count().await, 0);

    // Not a shared PC: no limit is given or counted.
    let (launcher, mock, _) = harness(2);
    launcher.set_readings(eight_gib_free(7 * GIB));
    started(&launcher, asking(4 * GIB)).await;
    started(&launcher, asking(4 * GIB)).await;
    assert_eq!(mock.start_count().await, 2);
}

#[tokio::test]
async fn a_small_pc_waits_for_its_owner_and_the_yes_is_kept_until_the_risk_changes() {
    let (launcher, mock, clock) = shared(4);
    launcher.set_readings(small_windows_pc());
    // Push, poll: no path starts a job, and nothing is stored.
    for source in [JobSource::Push, JobSource::Poll] {
        match refused(&launcher, source).await {
            LaunchError::AuthorizationRequired(found) => {
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].code, crate::safety::SMALL_MACHINE);
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(mock.start_count().await, 0);
    assert_eq!(launcher.counts().unwrap().started, 0);
    let live = launcher.live_status().await;
    assert_eq!(live.safety.admission, Admission::AuthorizationRequired);
    assert!(live
        .waiting_for
        .unwrap()
        .starts_with("the owner of this computer has to authorize: SAFETY_SMALL_MACHINE"));

    // The owner says yes on the page: recorded, and jobs start, one after
    // the other, with no further question.
    let consent = launcher.authorize("page").unwrap();
    assert_eq!(consent.codes, vec![crate::safety::SMALL_MACHINE]);
    assert_eq!((consent.channel.as_str(), consent.at), ("page", T0 as i64));
    assert_eq!(consent.notice_version, crate::safety::NOTICE_VERSION);
    started(&launcher, job("alpine", None)).await;
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 2);
    let report = launcher.live_status().await.safety;
    assert_eq!(
        (report.level, report.admission),
        (Level::Warning, Admission::Open)
    );
    assert_eq!(report.incidents[0].kind, "authorization_granted");
    assert!(report.incidents[0]
        .detail
        .contains("notice v1, on the page"));
    // A second yes with nothing new to agree to is refused as such.
    assert_eq!(
        launcher.authorize("page"),
        Err(crate::safety::GrantError::NothingToAuthorize)
    );

    // A risk the owner was not shown: asked again, for that one only.
    let mut busier = small_windows_pc();
    busier.host.as_mut().unwrap().cpu_busy_percent = Some(80);
    launcher.set_readings(busier);
    match refused(&launcher, JobSource::Push).await {
        LaunchError::AuthorizationRequired(found) => {
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].code, crate::safety::CPU_BUSY)
        }
        other => panic!("{other:?}"),
    }
    clock.set(T0 + 60);
    let consent = launcher.authorize("page").unwrap();
    assert_eq!(
        consent.codes,
        vec![crate::safety::CPU_BUSY, crate::safety::SMALL_MACHINE]
    );
    started(&launcher, job("alpine", None)).await;

    // The yes never lifts a block: the same PC with 600 MiB left.
    let mut critical = small_windows_pc();
    critical.host.as_mut().unwrap().memory_available = Some(600 * MIB);
    launcher.set_readings(critical);
    assert!(matches!(
        refused(&launcher, JobSource::Push).await,
        LaunchError::SafetyBlocked(_)
    ));

    // Withdrawn: the question is back.
    launcher.set_readings(small_windows_pc());
    assert!(launcher.revoke_authorization("page").unwrap());
    assert!(matches!(
        refused(&launcher, JobSource::Poll).await,
        LaunchError::AuthorizationRequired(_)
    ));
    assert_eq!(mock.start_count().await, 3);
    assert_eq!(
        launcher.live_status().await.safety.incidents[0].kind,
        "authorization_revoked"
    );
}

#[tokio::test]
async fn the_yes_survives_a_restart_and_a_stale_host_feed_asks_again() {
    let (launcher, _, _) = shared(2);
    launcher.set_readings(small_windows_pc());
    launcher.authorize("terminal").unwrap();
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let restarted = Launcher::with_clock(
        launcher.settings().clone(),
        runtime,
        Arc::new(FakeClock::new(T0 + 5)),
    )
    .unwrap();
    restarted.set_readings(small_windows_pc());
    started(&restarted, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 1);

    // The supervisor went quiet: the PC is not known to be fine.
    let mut silent = small_windows_pc();
    silent.host = None;
    restarted.set_readings(silent);
    match refused(&restarted, JobSource::Push).await {
        LaunchError::AuthorizationRequired(found) => {
            assert_eq!(found[0].code, crate::safety::HOST_UNKNOWN)
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_confirmed_oom_is_told_from_a_plain_kill_and_three_pause_new_jobs() {
    let (launcher, mock, clock) = shared(4);
    // Killed from outside, exit 137, and Docker does not say OOM.
    let plain = started(&launcher, job("alpine", None)).await;
    mock.stop(&plain, 137).await;
    launcher.on_exit(&plain, 137).await;
    let killed = launcher.job(&plain, false).await.unwrap().unwrap();
    assert!(!killed.oom_killed);
    assert!(callback_body(&killed).get("oom_killed").is_none());
    assert!(launcher.live_status().await.safety.incidents.is_empty());

    mock.oom_on_start(true).await;
    for n in 0..2u64 {
        clock.set(T0 + n * 60);
        let id = started(&launcher, job("alpine", None)).await;
        let job = launcher.job(&id, false).await.unwrap().unwrap();
        assert!(job.oom_killed);
        assert_eq!(
            (job.reason.as_deref(), job.exit_code),
            (Some(REASON_EXITED), Some(137))
        );
        assert_eq!(callback_body(&job)["oom_killed"], true);
        assert!(crate::jobs::failure_of(&job)
            .unwrap()
            .contains("ran out of memory"));
    }
    // The die event and a status request racing for the same job: once.
    let raced = launcher.last_job().unwrap().unwrap().id;
    tokio::join!(launcher.on_exit(&raced, 137), launcher.on_exit(&raced, 137));
    let ooms = |live: crate::status::Live| {
        live.safety
            .incidents
            .iter()
            .filter(|i| i.kind == "oom")
            .count()
    };
    assert_eq!(ooms(launcher.live_status().await), 2);
    // Two are not a pattern yet.
    assert_eq!(launcher.safety().admission, Admission::Open);
    clock.set(T0 + 120);
    let third = started(&launcher, job("alpine", None)).await;
    launcher.job(&third, false).await.unwrap();
    let starts = mock.start_count().await;

    // Three inside half an hour: nothing new starts, on any path.
    match refused(&launcher, JobSource::Poll).await {
        LaunchError::SafetyBlocked(found) => {
            assert_eq!(found[0].code, crate::safety::OOM_BREAKER)
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.start_count().await, starts);
    let live = launcher.live_status().await;
    assert_eq!(live.safety.admission, Admission::Blocked);
    assert_eq!(
        live.safety
            .incidents
            .iter()
            .filter(|i| i.kind == "oom")
            .count(),
        3
    );
    // The pause is bounded: fifteen minutes after the last one it is over.
    clock.set(T0 + 120 + 899);
    assert_eq!(launcher.safety().admission, Admission::Blocked);
    clock.set(T0 + 120 + 900);
    mock.oom_on_start(false).await;
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, starts + 1);
}

#[tokio::test]
async fn a_job_held_at_its_cpu_limit_most_of_the_time_is_recorded() {
    use crate::runtime::Throttling;
    let (launcher, mock, _) = shared(2);
    let busy = started(&launcher, job("alpine", None)).await;
    mock.throttle(Some(Throttling {
        periods: 600,
        throttled_periods: 540,
    }))
    .await;
    launcher.sample_throttling().await;
    mock.stop(&busy, 0).await;
    launcher.on_exit(&busy, 0).await;
    let incidents = launcher.live_status().await.safety.incidents;
    assert_eq!(incidents[0].kind, "cpu_throttled");
    assert!(incidents[0].detail.contains("90% of its time"));
    // The job itself ended well: throttling is the limit doing its work.
    assert_eq!(
        ended(&launcher, &busy).await,
        (Some(REASON_EXITED.into()), Some(0))
    );

    // A short burst, or a job never sampled, records nothing.
    let calm = started(&launcher, job("alpine", None)).await;
    mock.throttle(Some(Throttling {
        periods: 100,
        throttled_periods: 90,
    }))
    .await;
    launcher.sample_throttling().await;
    mock.stop(&calm, 0).await;
    launcher.on_exit(&calm, 0).await;
    assert_eq!(launcher.live_status().await.safety.incidents.len(), 1);
    assert!(!Throttling {
        periods: 1000,
        throttled_periods: 400
    }
    .significant());
}

#[tokio::test]
async fn images_no_job_used_for_30_days_are_removed_once_a_day() {
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(T0));
    let launcher = Launcher::with_clock(settings(2), runtime, clock.clone()).unwrap();
    let old = started(&launcher, job("alpine", None)).await;
    mock.stop(&old, 0).await;
    launcher.on_exit(&old, 0).await;
    // 29 days later another image is used; alpine is not yet 30 days old.
    clock.set(T0 + 29 * 86_400);
    let recent = started(&launcher, job("ghcr.io/owner/selenium-worker", None)).await;
    mock.stop(&recent, 0).await;
    launcher.on_exit(&recent, 0).await;
    let first = launcher.clean_unused().await.unwrap().unwrap();
    assert_eq!(first.images, 0);
    assert!(mock.removed_images().await.is_empty());
    // Already looked at today.
    clock.set(T0 + 29 * 86_400 + 3600);
    assert_eq!(launcher.clean_unused().await.unwrap(), None);
    // Two days later: alpine goes, the image used two days ago stays.
    clock.set(T0 + 31 * 86_400);
    let next = launcher.clean_unused().await.unwrap().unwrap();
    assert_eq!(next.images, 1);
    assert_eq!(mock.removed_images().await, vec!["alpine".to_string()]);
    assert_eq!(launcher.last_cleanup(), Some(next));
    // Forgotten once removed: not tried again.
    clock.set(T0 + 33 * 86_400 + CLEANUP_EVERY_SECS as u64);
    assert_eq!(launcher.clean_unused().await.unwrap().unwrap().images, 0);
    assert_eq!(mock.removed_images().await.len(), 1);
}

#[tokio::test]
async fn a_download_in_progress_is_on_the_job_row_until_it_ends() {
    let (launcher, mock) = harness_with(2, |_| {});
    mock.hold_pull(120 << 20, 450 << 20).await;
    let id = match launcher.launch(job("alpine", None)).await.unwrap() {
        LaunchOutcome::Created(job) | LaunchOutcome::Existing(job) => job.id,
    };
    let mut row = launcher.store.get(&id).unwrap().unwrap();
    for _ in 0..200 {
        if row.pull.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        row = launcher.store.get(&id).unwrap().unwrap();
    }
    assert_eq!(
        crate::jobs::pull_text(&row, false).as_deref(),
        Some("downloading the image: 120 MiB of 450 MiB")
    );
    assert_eq!(
        crate::jobs::pull_text(&row, true).as_deref(),
        Some("baixando a imagem: 120 MiB de 450 MiB")
    );
    assert_eq!(
        launcher.live_status().await.pulling,
        vec![(id.clone(), 120 << 20, 450 << 20)]
    );
    mock.release_pull().await;
    launcher.settled().await;
    let row = launcher.store.get(&id).unwrap().unwrap();
    assert_eq!(row.pull, None);
    assert!(launcher.live_status().await.pulling.is_empty());
}

/// 0.4.2: a job that ends before the first reading of every job.
#[tokio::test]
async fn a_short_job_is_measured_by_its_early_readings() {
    use crate::runtime::Stats;
    let (launcher, mock) = harness_with(2, |_| {});
    let read = |cpu_ns| Stats {
        cpu_ns: Some(cpu_ns),
        memory_bytes: Some(200 << 20),
        ..Stats::default()
    };
    let id = started(&launcher, job("alpine", None)).await;
    mock.set_stats(Some(read(2_000_000_000))).await;
    launcher.sample_one(&id).await;
    mock.stop(&id, 0).await;
    launcher.on_exit(&id, 0).await;
    let row = launcher.store.get(&id).unwrap().unwrap();
    assert_eq!(
        (row.cpu_ms, row.memory_peak),
        (Some(2_000), Some(200 << 20))
    );
    // One that ended while Docker answered leaves nothing behind.
    launcher.sample_one(&id).await;
    assert!(launcher.samples.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_job_records_its_cpu_time_its_memory_peak_its_network_and_its_disk() {
    use crate::runtime::Stats;
    let (launcher, mock) = harness_with(2, |_| {});
    let id = started(&launcher, job("alpine", None)).await;
    let read = |cpu_ns, memory| Stats {
        cpu_ns: Some(cpu_ns),
        memory_bytes: Some(memory),
        network_bytes: Some(cpu_ns / 100),
        ..Stats::default()
    };
    mock.set_stats(Some(read(2_000_000_000, 300 << 20))).await;
    launcher.sample_throttling().await;
    // Already in the row while it runs, for the page and `jobs`.
    let row = launcher.store.get(&id).unwrap().unwrap();
    assert_eq!(
        (row.cpu_ms, row.memory_peak),
        (Some(2_000), Some(300 << 20))
    );
    assert_eq!(
        crate::jobs::usage_text(&row).as_deref(),
        Some("cpu 2.0 s, memory peak 300 MiB, network 19 MiB so far")
    );
    // The peak is the most any reading saw; the CPU time, the last.
    mock.set_stats(Some(read(5_500_000_000, 120 << 20))).await;
    launcher.sample_throttling().await;
    // What it wrote to its disk is read once, as its container goes.
    mock.set_disk(Some(700 << 20)).await;
    mock.stop(&id, 0).await;
    launcher.on_exit(&id, 0).await;
    let row = launcher.store.get(&id).unwrap().unwrap();
    assert_eq!(
        (
            row.cpu_ms,
            row.memory_peak,
            row.network_bytes,
            row.disk_bytes
        ),
        (
            Some(5_500),
            Some(300 << 20),
            Some(55_000_000),
            Some(700 << 20)
        )
    );
    assert_eq!(
        crate::jobs::usage_text(&row).as_deref(),
        Some("cpu 5.5 s, memory peak 300 MiB, network 52 MiB, disk 700 MiB")
    );
    // Never read: nothing is made up.
    mock.set_stats(None).await;
    mock.set_disk(None).await;
    let quick = started(&launcher, job("alpine", None)).await;
    mock.stop(&quick, 0).await;
    launcher.on_exit(&quick, 0).await;
    let row = launcher.store.get(&quick).unwrap().unwrap();
    assert_eq!(
        (
            row.cpu_ms,
            row.memory_peak,
            row.network_bytes,
            row.disk_bytes
        ),
        (None, None, None, None)
    );
}

#[tokio::test]
async fn outside_lend_hours_a_job_waits_and_nothing_is_stored() {
    // The test clock's day and hour are not one minute of Monday.
    let (launcher, mock) = harness_with(2, |s| {
        s.lend_hours = Some(crate::lending::LendHours::parse("mon 00:00-00:01").unwrap())
    });
    let keyed = LaunchRequest {
        job_key: Some("k-1".into()),
        ..job("alpine", None)
    };
    match launcher.launch(keyed).await {
        Err(LaunchError::NotLending(hold)) => {
            assert_eq!(hold.code, crate::lending::OUTSIDE_LEND_HOURS);
            assert!(hold
                .detail
                .starts_with("outside lend_hours mon 00:00-00:01 (now "));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.start_count().await, 0);
    assert!(launcher.store.get_by_key("k-1").unwrap().is_none());
    let live = launcher.live_status().await;
    assert!(live.waiting_for.unwrap().starts_with("outside lend_hours"));
    assert_eq!(
        live.computer.hold.map(|h| h.code).as_deref(),
        Some(crate::lending::OUTSIDE_LEND_HOURS)
    );
}

#[tokio::test]
async fn docker_failing_under_a_shared_pc_fails_the_request_and_not_the_worker() {
    let (launcher, mock, _) = shared(1);
    mock.fail_lists(true).await;
    assert!(matches!(
        refused(&launcher, JobSource::Push).await,
        LaunchError::Unavailable(_)
    ));
    let live = launcher.live_status().await;
    assert!(live.docker_error.is_some());
    mock.fail_lists(false).await;
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.start_count().await, 1);
}

/// Waits, up to two seconds, for something the background start does.
async fn eventually(
    what: &str,
    mut done: impl FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>,
) {
    for _ in 0..200 {
        if done().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

/// A server of 8 GiB that keeps 1 GiB: two jobs of 4 GiB each fit what
/// is free now, not what they may come to use together.
#[tokio::test]
async fn a_server_refuses_a_job_whose_memory_the_running_ones_already_committed() {
    let (launcher, mock) = harness_with(4, |s| {
        s.server = true;
        s.min_free_memory = GIB;
        s.max_job_memory = Some(4 * GIB);
    });
    launcher.set_readings(eight_gib_free(7 * GIB + GIB / 2));
    started(&launcher, asking(4 * GIB)).await;
    match launcher.launch(asking(4 * GIB)).await {
        Err(LaunchError::Committed(c)) => {
            assert_eq!((c.committed_bytes, c.quota_bytes), (4 * GIB, 7 * GIB))
        }
        other => panic!("{other:?}"),
    }
    // No safety assessment and no owner's consent: nobody uses a server.
    assert!(!launcher.safety().applies);
    assert_eq!(mock.start_count().await, 1);
    let metrics = launcher.metrics_more().await.unwrap();
    assert!(
        metrics.contains("shutup_and_run_refusals_total{reason=\"memory_committed\"} 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("shutup_and_run_start_seconds_count 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("shutup_and_run_jobs{state=\"running\"} 1"),
        "{metrics}"
    );
}

fn edit(slots: usize, job: Option<u64>, free: Option<u64>, revision: i64) -> crate::capacity::Edit {
    crate::capacity::Edit {
        max_slots: slots,
        max_job_memory_bytes: job,
        min_free_memory_bytes: free,
        revision,
        operation_id: format!("{:032x}", revision + 1),
    }
}

/// 0.4.9: the owner's server had 4 slots and room for two, since a task
/// that used 1 GiB held the whole limit.
#[tokio::test]
async fn a_known_task_holds_what_it_uses_and_not_its_whole_limit() {
    let (launcher, mock) = harness_with(4, |s| {
        s.server = true;
        s.remote_max_slots = Some(256);
        s.min_free_memory = GIB;
        s.max_job_memory = Some(2 * GIB);
    });
    launcher.set_readings(eight_gib_free(7 * GIB));
    let named = |who: &str| {
        let mut req = job("alpine", None);
        req.env.insert("COMPUTERNAME".into(), who.into());
        req
    };
    let held = |launcher: &Arc<Launcher>| launcher.store.committed_memory().unwrap();
    let run = |who: &'static str, peak: u64, oom: bool| {
        let (launcher, mock) = (launcher.clone(), mock.clone());
        async move {
            let id = started(&launcher, named(who)).await;
            launcher
                .store
                .set_usage(&id, None, Some(peak), None)
                .unwrap();
            if oom {
                launcher.store.mark_oom(&id).unwrap();
            }
            mock.stop(&id, 0).await;
            launcher.on_exit(&id, 0).await;
        }
    };
    for _ in 0..3 {
        run("light", GIB, false).await;
    }
    run("heavy", 2 * GIB - 1, false).await;
    // Another task of the same image is not known by the light one's.
    let heavy = started(&launcher, named("heavy")).await;
    assert_eq!(held(&launcher), 2 * GIB);
    let light = started(&launcher, named("light")).await;
    assert_eq!(held(&launcher), 2 * GIB + 5 * GIB / 4);
    // The container keeps its whole limit: what it holds is a count.
    let specs = mock.specs().await;
    assert_eq!(specs.last().unwrap().memory_bytes, Some(2 * GIB as i64));
    // One that uses more than was kept for it counts as what it uses.
    launcher
        .store
        .set_usage(&light, None, Some(3 * GIB / 2), None)
        .unwrap();
    assert_eq!(held(&launcher), 2 * GIB + 3 * GIB / 2);
    // A request that names its memory holds that.
    let mut asked = named("light");
    asked.memory_bytes = Some(GIB as i64 / 2);
    let small = started(&launcher, asked).await;
    assert_eq!(held(&launcher), 4 * GIB);
    for id in [heavy, light, small] {
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;
    }
    // One run out of memory: the whole limit again.
    run("light", GIB, true).await;
    started(&launcher, named("light")).await;
    assert_eq!(held(&launcher), 2 * GIB);
}

#[tokio::test]
async fn the_memory_set_from_the_panel_is_in_force_at_once_and_the_last_word_wins() {
    use crate::capacity::Refused;
    let (launcher, mock) = harness_with(4, |s| {
        s.server = true;
        s.remote_max_slots = Some(256);
        s.min_free_memory = 2 * GIB;
        s.max_job_memory = Some(4 * GIB);
    });
    launcher.set_readings(eight_gib_free(7 * GIB));
    let config = launcher.settings().clone();
    let running = started(&launcher, job("alpine", None)).await;
    assert!(launcher.launch(job("alpine", None)).await.is_err());
    for (bad, why) in [
        (edit(4, Some(1 << 20), None, 0), Refused::Memory),
        (edit(4, None, Some(1 << 20), 0), Refused::Memory),
        // 7 GiB for a job and 2 for the machine, of 8.
        (edit(4, Some(7 * GIB), None, 0), Refused::Memory),
        (edit(257, None, None, 0), Refused::Ceiling),
    ] {
        assert_eq!(launcher.change_capacity(&bad).await.unwrap_err(), why);
    }
    let first = edit(4, Some(2 * GIB), Some(GIB), 0);
    let change = launcher.change_capacity(&first).await.unwrap().unwrap();
    assert_eq!(change.previous_max_job_memory_bytes, Some(4 * GIB));
    assert_eq!(change.min_free_memory_bytes, Some(GIB));
    // Sent twice, done once; and an older page changes nothing.
    let again = launcher.change_capacity(&first).await.unwrap().unwrap();
    assert_eq!(again.revision, 1);
    let mut stale = edit(4, Some(GIB), None, 0);
    stale.operation_id = "f".repeat(32);
    assert!(launcher.change_capacity(&stale).await.unwrap().is_none());
    // The one running keeps what it was given; the next has the new limit.
    let next = started(&launcher, job("alpine", None)).await;
    assert_eq!(launcher.store.committed_memory().unwrap(), 6 * GIB);
    let health = launcher.machine_health();
    assert_eq!(health["memory_for_jobs_bytes"], 7 * GIB);
    assert_eq!(health["memory_reserved_bytes"], 6 * GIB);
    assert_eq!(health["jobs_fit"], json!({"min": 3, "max": 3}));
    for id in [running, next] {
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;
    }
    let start = |settings: Settings| {
        let it = Launcher::new(settings, mock.clone()).unwrap();
        let now = crate::capacity::Values::of(&it.effective());
        (now.job_memory.unwrap() / GIB, now.free_memory / GIB)
    };
    assert_eq!(start(config.clone()), (2, 1), "it outlives a restart");
    // The machine's config changed one of them since: that one is its.
    let mut local = config.clone();
    local.max_job_memory = Some(3 * GIB);
    assert_eq!(start(local.clone()), (3, 1));
    assert_eq!(start(local.clone()), (3, 1));
    // Remote edits turned off at the machine: all of them are its.
    local.remote_max_slots = None;
    assert_eq!(start(local), (3, 2));
}

#[tokio::test]
async fn the_panel_does_not_set_a_limit_under_what_a_repeat_asks() {
    let (launcher, _) = harness_with(4, |s| {
        s.server = true;
        s.remote_max_slots = Some(256);
        s.max_job_memory = Some(4 * GIB);
    });
    let row = crate::store::RepeatRow {
        paused_until: 0,
        env_revision: 0,
        env_edit_id: None,
        id: "night".into(),
        job_key: None,
        request: json!({"image": "alpine", "memory": "3g"}).to_string(),
        plan: json!({"after_secs": 60}).to_string(),
        created_at: 0,
        runs: 0,
        failures: 0,
        last_job: None,
        accounted_job: None,
        next_at: crate::repeat::NOT_DUE,
        note: None,
        lent_to: None,
        may_yield: false,
    };
    launcher.store.insert_repeat(&row).unwrap();
    assert_eq!(
        launcher
            .change_capacity(&edit(4, Some(2 * GIB), None, 0))
            .await
            .unwrap_err(),
        crate::capacity::Refused::Repeat
    );
    let change = launcher
        .change_capacity(&edit(4, Some(3 * GIB), None, 0))
        .await;
    assert!(change.unwrap().is_some());
}

#[tokio::test]
async fn no_more_than_max_starting_jobs_start_at_once_and_the_rest_wait_their_turn() {
    let (launcher, mock) = harness_with(5, |s| s.max_starting = Some(2));
    mock.hold_pull(1, 2).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        // Accepted at once, each with its slot.
        match launcher.launch(job("alpine", None)).await.unwrap() {
            LaunchOutcome::Created(job) => ids.push(job.id),
            other => panic!("{other:?}"),
        }
    }
    let m = mock.clone();
    eventually("two pulls", move || {
        let m = m.clone();
        Box::pin(async move { m.pulls().await.len() == 2 })
    })
    .await;
    assert!(launcher.starts_full());
    assert_eq!(launcher.slots().await.unwrap().used, 3);
    let listed = launcher.unfinished().await.unwrap();
    assert_eq!(listed.len(), 3);
    assert!(listed.iter().all(|(_, starting)| *starting));

    // The two start; each keeps its turn for its first seconds, so the
    // third still waits and has not even pulled.
    mock.release_pull().await;
    mock.release_pull().await;
    let m = mock.clone();
    eventually("two starts", move || {
        let m = m.clone();
        Box::pin(async move { m.start_count().await == 2 })
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(mock.pulls().await.len(), 2);
    assert_eq!(mock.start_count().await, 2);

    // Canceled while it waits: it ends without pulling or starting.
    assert!(launcher.stop(&ids[2]).await.unwrap());
    launcher.settled().await;
    let third = launcher.job(&ids[2], false).await.unwrap().unwrap();
    assert_eq!(third.reason.as_deref(), Some(REASON_LAUNCHER));
    assert_eq!(mock.pulls().await.len(), 2);

    // One of the two ends in its first seconds: its turn goes to the
    // next job at once.
    assert!(launcher.starts_full());
    launcher.on_exit(&ids[0], 0).await;
    assert!(!launcher.starts_full());
    launcher.launch(job("alpine", None)).await.unwrap();
    let m = mock.clone();
    eventually("a third pull", move || {
        let m = m.clone();
        Box::pin(async move { m.pulls().await.len() == 3 })
    })
    .await;

    // Without the setting nothing waits.
    let (launcher, mock) = harness_with(5, |_| {});
    assert!(!launcher.starts_full());
    for _ in 0..3 {
        started(&launcher, job("alpine", None)).await;
    }
    assert_eq!(mock.start_count().await, 3);
}

#[tokio::test]
async fn two_jobs_of_one_concurrency_key_run_and_a_third_is_refused_until_one_ends() {
    let (launcher, mock, _) = harness(6);
    let of = |key: &str| {
        let mut request = job("alpine", None);
        request.concurrency_key = Some(key.into());
        request
    };
    let first = started(&launcher, of("lawyer-0001")).await;
    started(&launcher, of("lawyer-0001")).await;
    for source in [JobSource::Push, JobSource::Poll] {
        match launcher.launch_from(of("lawyer-0001"), source).await {
            Err(LaunchError::KeyBusy(busy)) => assert_eq!(
                (busy.concurrency_key.as_str(), busy.running, busy.limit),
                ("lawyer-0001", 2, 2)
            ),
            other => panic!("{other:?}"),
        }
    }
    // Another key, and a job with none, are not counted against it.
    started(&launcher, of("lawyer-0002")).await;
    started(&launcher, job("alpine", None)).await;
    let listed = launcher.unfinished().await.unwrap();
    let keys: Vec<Option<&str>> = listed
        .iter()
        .map(|(row, _)| row.concurrency_key.as_deref())
        .collect();
    assert_eq!(
        keys,
        [
            Some("lawyer-0001"),
            Some("lawyer-0001"),
            Some("lawyer-0002"),
            None
        ]
    );
    // One ends: the key has room again.
    mock.stop(&first, 0).await;
    launcher.job(&first, false).await.unwrap();
    started(&launcher, of("lawyer-0001")).await;
    assert_eq!(mock.start_count().await, 5);
    let metrics = launcher.metrics_more().await.unwrap();
    assert!(
        metrics.contains("shutup_and_run_refusals_total{reason=\"concurrency_key_busy\"} 2"),
        "{metrics}"
    );
    // The key has the shape of a job_key, never more.
    match launcher.launch(of("a key with spaces")).await {
        Err(LaunchError::BadRequest(msg)) => {
            assert!(msg.starts_with("concurrency_key must be"))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn pull_policy_missing_pulls_an_image_once_and_default_shm_fills_a_job_that_names_none() {
    let (launcher, mock) = harness_with(3, |s| {
        s.pull_policy = crate::config::PullPolicy::Missing;
        s.default_job_shm = Some(GIB);
    });
    started(&launcher, job("alpine", None)).await;
    let mut own = job("alpine", None);
    own.shm_bytes = Some(2 * GIB as i64);
    started(&launcher, own).await;
    assert_eq!(mock.pulls().await, ["alpine"]);
    let shm: Vec<Option<i64>> = mock.specs().await.iter().map(|s| s.shm_bytes).collect();
    assert_eq!(shm, [Some(GIB as i64), Some(2 * GIB as i64)]);
    let metrics = launcher.metrics_more().await.unwrap();
    assert!(
        metrics.contains("shutup_and_run_pulls_skipped_total 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("shutup_and_run_pull_seconds_count 1"),
        "{metrics}"
    );

    // The default: every job asks the registry.
    let (launcher, mock, _) = harness(3);
    started(&launcher, job("alpine", None)).await;
    started(&launcher, job("alpine", None)).await;
    assert_eq!(mock.pulls().await.len(), 2);
    assert_eq!(mock.specs().await[0].shm_bytes, None);
}

/// A server on a clock of the test's, with a history of its own.
fn tidy_server(
    now: u64,
    tweak: impl Fn(&mut Settings),
) -> (Arc<Launcher>, Arc<MockRuntime>, Arc<FakeClock>) {
    let mock = Arc::new(MockRuntime::new());
    let clock = Arc::new(FakeClock::new(now));
    let runtime: Arc<dyn Runtime> = mock.clone();
    let mut settings = settings(2);
    settings.server = true;
    let hours = crate::config::DEFAULT_CLEANUP_HOURS;
    settings.cleanup_hours = Some(crate::lending::LendHours::parse(hours).unwrap());
    tweak(&mut settings);
    let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
    (launcher, mock, clock)
}

/// The Unix second of `hour` on this machine's clock, some day of 2023.
fn at_hour(hour: u64) -> u64 {
    const MIDNIGHT: i64 = 1_700_006_400;
    (MIDNIGHT - crate::lending::offset_secs(None, MIDNIGHT)) as u64 + hour * 3600
}

#[tokio::test]
async fn a_server_cleans_up_every_12_hours_with_jobs_running_and_makes_up_a_missed_time() {
    // Installed or updated at 10: the time that passed is not owed.
    let (launcher, mock, clock) = tidy_server(at_hour(10), |_| {});
    let id = started(&launcher, job("alpine", None)).await;
    assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
    clock.set(at_hour(13) - 1);
    assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
    // At 13, with a job running, once.
    clock.set(at_hour(13) + 60);
    let cleaned = launcher.cleanup_if_due().await.unwrap().unwrap();
    assert_eq!((cleaned.trigger, cleaned.status), ("automatic", "success"));
    assert_eq!(launcher.slots().await.unwrap().used, 1);
    for later in [120, 1800, 3600, 11 * 3600] {
        clock.set(at_hour(13) + later);
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None, "{later}");
    }
    clock.set(at_hour(25));
    assert!(launcher.cleanup_if_due().await.unwrap().is_some());
    // The server was off at 13 of the next day, and came back at 20.
    clock.set(at_hour(24 + 20));
    assert!(launcher.cleanup_if_due().await.unwrap().is_some());
    assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
    assert_eq!(mock.running_ids().await, [id]);
    assert_eq!(mock.prunes().await, (0, 0));

    // A window that never closes: once in 12 hours.
    let (launcher, _, clock) = tidy_server(at_hour(10), |s| {
        s.cleanup_hours = Some(crate::lending::LendHours::parse("mon-sun").unwrap());
    });
    assert!(launcher.cleanup_if_due().await.unwrap().is_some());
    clock.set(at_hour(21));
    assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
    clock.set(at_hour(22));
    assert!(launcher.cleanup_if_due().await.unwrap().is_some());
}

#[tokio::test]
async fn a_disk_near_its_minimum_is_cleaned_at_once_and_of_younger_images() {
    const DAY: u64 = 86_400;
    let reading = |disk| crate::safety::Readings {
        inner: crate::safety::Inner {
            disk_free: Some(disk),
            ..Default::default()
        },
        ..Default::default()
    };
    let (launcher, mock, clock) = tidy_server(at_hour(3), |s| s.min_free_disk = 10 * GIB);
    launcher.set_readings(reading(50 * GIB));
    assert!(launcher.cleanup_if_due().await.unwrap().is_none());
    let id = started(&launcher, job("alpine", None)).await;
    mock.stop(&id, 0).await;
    launcher.job(&id, false).await.unwrap();
    clock.set(at_hour(3) + 8 * DAY);
    // The time missed is made up; 8 days are not enough with room.
    assert_eq!(launcher.cleanup_if_due().await.unwrap().unwrap().images, 0);
    assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
    // At once, and not hours after the pass that found room.
    launcher.set_readings(reading(19 * GIB));
    let cleaned = launcher.cleanup_if_due().await.unwrap().unwrap();
    assert_eq!((cleaned.trigger, cleaned.images), ("low_disk", 1));
    assert_eq!(mock.removed_images().await, ["alpine"]);
    // It stays low: not again at every look.
    clock.set(at_hour(8) + 8 * DAY);
    assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
    clock.set(at_hour(9) + 8 * DAY);
    let again = launcher.cleanup_if_due().await.unwrap().unwrap();
    assert_eq!(again.trigger, "low_disk");
}

#[tokio::test]
async fn an_image_with_no_tag_goes_after_a_week_so_and_one_named_by_digest_stays() {
    const DAY: u64 = 86_400;
    let (launcher, mock, clock) = tidy_server(at_hour(3), |_| {});
    let pinned = format!("alpine@sha256:{}", "a".repeat(64));
    launcher
        .store
        .touch_image(&pinned, at_hour(3) as i64)
        .unwrap();
    mock.set_untagged(&["sha256:old", &pinned, "sha256:back"])
        .await;
    assert_eq!(launcher.clean_now().await.unwrap().untagged, 0);
    clock.set(at_hour(3) + 6 * DAY);
    // One had a tag or a container again for a while: its week starts over.
    mock.set_untagged(&["sha256:old", &pinned]).await;
    assert_eq!(launcher.clean_now().await.unwrap().untagged, 0);
    mock.set_untagged(&["sha256:old", &pinned, "sha256:back"])
        .await;
    clock.set(at_hour(3) + 7 * DAY);
    let cleaned = launcher.clean_now().await.unwrap();
    assert_eq!((cleaned.untagged, cleaned.errors), (1, 0));
    assert_eq!(cleaned.protected_images, 1);
    assert_eq!(mock.removed_images().await, ["sha256:old"]);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_log_nothing_bounds_is_cut_and_said_and_the_others_are_left() {
    use crate::cutlogs::tests::docker_log;
    const LIMIT: u64 = crate::cutlogs::MIN_LIMIT;
    let logs: Vec<_> = ["wild", "bounded", "driver", "small"]
        .map(|name| {
            let bytes = if name == "small" { LIMIT } else { LIMIT + 9 };
            (name, docker_log(name, bytes))
        })
        .into();
    let home = logs[0].1 .0.clone();
    let (launcher, mock, _) = tidy_server(at_hour(3), |s| {
        s.history_path = home.join("jobs.db");
        s.container_log_limit = Some(LIMIT);
    });
    let list = logs
        .iter()
        .map(|(name, (_, id, path))| crate::runtime::Container {
            id: id.clone(),
            running: true,
            name: name.to_string(),
            image: "registry.example.com/tool:1".into(),
            log_path: Some(path.display().to_string()),
            log_bounded: *name == "bounded",
            log_json: *name != "driver",
            ..Default::default()
        });
    mock.set_containers(list.collect()).await;
    assert_eq!(launcher.cut_logs().await.unwrap(), 1);
    assert_eq!(launcher.cut_logs().await.unwrap(), 0, "nothing left to cut");
    let size = |i: usize| {
        let meta = std::fs::metadata(&logs[i].1 .2).unwrap();
        crate::cutlogs::on_disk(&meta)
    };
    assert_eq!([size(1), size(2), size(3)], [LIMIT + 9, LIMIT + 9, LIMIT]);
    assert!(size(0) < LIMIT / 4);
    let machine = launcher.machine_health();
    assert_eq!(
        machine["maintenance"]["last_cut"],
        json!({"at": at_hour(3), "container": "wild",
                "image": "registry.example.com/tool:1",
                "before_bytes": LIMIT + 9, "freed_bytes": LIMIT + 9 - size(0), "kept": true})
    );
    assert_eq!(machine["maintenance"]["log_limit_bytes"], LIMIT);

    // Turned off, nothing is looked at.
    let (off, mock, _) = tidy_server(at_hour(3), |_| {});
    mock.set_containers(vec![crate::runtime::Container {
        id: logs[1].1 .1.clone(),
        log_path: Some(logs[1].1 .2.display().to_string()),
        log_json: true,
        ..Default::default()
    }])
    .await;
    assert_eq!(off.cut_logs().await.unwrap(), 0);
    assert_eq!(size(1), LIMIT + 9);
    for (_, (root, ..)) in &logs {
        std::fs::remove_dir_all(root).unwrap();
    }
}
