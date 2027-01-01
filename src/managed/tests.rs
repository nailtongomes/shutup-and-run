use super::*;
use crate::clock::FakeClock;
use crate::launcher::LaunchOutcome;
use crate::mock::MockRuntime;
use crate::runtime::Runtime;
use crate::safety::Readings;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

const T0: u64 = 1_700_000_000;
const IMAGE: &str = "ghcr.io/nailtongomes/rpa-worker-selenium:latest";
const SECRET: &str = "tok-5f1c-never-shown";
const GIB: u64 = 1024 * 1024 * 1024;

struct Machine {
    launcher: Arc<Launcher>,
    mock: Arc<MockRuntime>,
    clock: Arc<FakeClock>,
    settings: Settings,
}

impl Machine {
    fn store(&self) -> &Store {
        self.launcher.store()
    }

    /// One pass, and every start it made has become a container.
    async fn pass(&self) {
        pass(&self.launcher).await;
        self.launcher.settled().await;
    }

    fn advance(&self, secs: u64) {
        self.clock
            .set(crate::clock::Clock::now_unix(&*self.clock) + secs);
    }

    async fn running(&self, name: &str) -> Option<String> {
        self.store().managed_running(name).unwrap()
    }

    /// The container ends and Docker says so.
    async fn end(&self, name: &str, code: i64) {
        let id = self.running(name).await.expect("a run to end");
        self.mock.stop(&id, code).await;
        self.launcher.on_exit(&id, code).await;
    }

    fn view(&self, name: &str) -> View {
        let (_, all) = views(self.store(), self.launcher.now()).unwrap();
        all.into_iter()
            .find(|v| v.definition.name == name)
            .expect("the definition")
    }

    /// The same history and the same Docker, a new process.
    async fn restarted(&self) -> Machine {
        let runtime: Arc<dyn Runtime> = self.mock.clone();
        let launcher =
            Launcher::with_clock(self.settings.clone(), runtime, self.clock.clone()).unwrap();
        launcher.reconcile().await;
        Machine {
            launcher,
            mock: self.mock.clone(),
            clock: self.clock.clone(),
            settings: self.settings.clone(),
        }
    }
}

fn settings(slots: usize, extra: &str) -> Settings {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("shutup-and-run-managed-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Settings::from_toml_and_env(
        &format!(
            r#"
                token = "test-token-value-ok"
                max_slots = {slots}
                allowlist = ["alpine", "ghcr.io/nailtongomes/rpa-worker-selenium"]
                default_timeout_secs = 600
                max_timeout_secs = 86400
                history_path = '{}'
                history_days = 30
                resource_profile = "none"
                {extra}
                "#,
            dir.join("jobs.sqlite").display()
        ),
        &HashMap::new(),
    )
    .unwrap()
}

fn machine_with(slots: usize, extra: &str, change: impl FnOnce(&mut Settings)) -> Machine {
    let mut settings = settings(slots, extra);
    change(&mut settings);
    let mock = Arc::new(MockRuntime::new());
    let clock = Arc::new(FakeClock::new(T0));
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::with_clock(settings.clone(), runtime, clock.clone()).unwrap();
    Machine {
        launcher,
        mock,
        clock,
        settings,
    }
}

/// A machine already in managed mode.
fn machine(slots: usize) -> Machine {
    let m = machine_with(slots, "", |_| {});
    assert!(m.store().set_managed_mode(true).unwrap());
    m
}

fn input(value: Value) -> Input {
    serde_json::from_value(value).unwrap()
}

fn selenium(name: &str, policy: &str) -> Value {
    let mut value = json!({
        "name": name,
        "image": IMAGE,
        "env": {"SCRIPT_URL": "https://www.example.com/files/my_script.py", "USE_XVFB": "1", "DISPLAY": ":99"},
        "secret_env": {"API_TOKEN": SECRET},
        "cpu": 1,
        "memory": "2g",
        "shm": "2g",
        "timeout_secs": 3600,
        "policy": policy,
        "enabled": true,
    });
    if policy == "interval" {
        value["interval_secs"] = json!(300);
    }
    value
}

fn add(m: &Machine, value: Value) {
    save(m.store(), &m.settings, input(value)).unwrap();
}

fn push() -> LaunchRequest {
    LaunchRequest {
        image: "alpine".into(),
        env: HashMap::new(),
        timeout_secs: None,
        cpu: None,
        memory_bytes: None,
        shm_bytes: None,
        command: None,
        job_key: None,
        callback_url: None,
        concurrency_key: None,
        files: false,
    }
}

#[test]
fn a_definition_is_checked_like_a_job_before_it_is_saved() {
    let m = machine_with(1, "", |s| s.max_job_memory = Some(4 * GIB));
    let refused = |change: &dyn Fn(&mut Value)| {
        let mut value = selenium("rpa", "interval");
        change(&mut value);
        let parsed: Result<Input, _> = serde_json::from_value(value);
        match parsed {
            Err(err) => err.to_string(),
            Ok(input) => {
                let failure = save(m.store(), &m.settings, input).unwrap_err();
                assert_eq!(failure.code, "MANAGED_INVALID");
                failure.message
            }
        }
    };
    assert!(refused(&|v| v["name"] = json!("Has Spaces")).contains("name must be"));
    assert!(refused(&|v| v["image"] = json!("docker.io/someone/else")).contains("allowlist"));
    assert!(refused(&|v| v["interval_secs"] = json!(5)).contains("between 60"));
    assert!(refused(&|v| {
        v.as_object_mut().unwrap().remove("interval_secs");
    })
    .contains("needs interval_secs"));
    assert!(refused(&|v| v["policy"] = json!("always")).contains("only for policy interval"));
    assert!(refused(&|v| v["policy"] = json!("hourly")).contains("unknown variant"));
    assert!(refused(&|v| v["memory"] = json!("lots")).contains("memory"));
    // Above the machine's limit per job: refused, never cut down.
    assert!(refused(&|v| v["memory"] = json!("8g")).contains("above this machine's limit"));
    assert!(refused(&|v| v["timeout_secs"] = json!(999_999_999)).contains("above the maximum"));
    assert!(refused(&|v| v["env"]["BAD NAME"] = json!("1")).contains("invalid environment"));
    assert!(refused(&|v| v["env"]["API_TOKEN"] = json!("x")).contains("both env and secret_env"));
    // What a job may not set, a managed container may not either.
    for field in ["mounts", "ports", "privileged", "network", "volumes"] {
        assert!(
            refused(&|v| v[field] = json!(true)).contains("unknown field"),
            "{field}"
        );
    }
    // Nothing of all that reached the history.
    assert!(m.store().managed_rows().unwrap().is_empty());
    add(&m, selenium("rpa", "interval"));
    assert_eq!(m.store().managed_rows().unwrap().len(), 1);
}

#[tokio::test]
async fn definitions_and_secrets_survive_a_restart_and_a_secret_is_shown_nowhere() {
    let m = machine(2);
    add(&m, selenium("rpa", "always"));
    let again = m.restarted().await;
    let row = again.store().managed_row("rpa").unwrap().unwrap();
    assert!(row.enabled);
    assert!(again.store().managed_mode().unwrap(), "the mode is kept");
    again.pass().await;

    // The container got the secret, with the rest of the request.
    let spec = &again.mock.specs().await[0];
    assert!(spec.env.contains(&format!("API_TOKEN={SECRET}")));
    assert!(spec.env.contains(&"USE_XVFB=1".to_string()));
    assert_eq!(spec.image, IMAGE);
    assert_eq!(spec.nano_cpus, Some(1_000_000_000));
    assert_eq!(spec.memory_bytes, Some(2 * GIB as i64));
    assert_eq!(spec.shm_bytes, Some(2 * GIB as i64));
    assert_eq!(spec.deadline_unix, T0 + 3600);
    assert!(spec.binds.is_empty());

    // Nothing a person or a file can read has it.
    let (mode, all) = views(again.store(), again.launcher.now()).unwrap();
    let live = again.launcher.live_status().await;
    let fields = crate::status::managed_editor_for_test(&all[0].definition);
    let mut shown = vec![
        row.spec.clone(),
        all.iter().map(|v| view_json(v).to_string()).collect(),
        definition_json(&all[0].definition, true).to_string(),
        list_text(mode, &all, T0 as i64),
        String::from_utf8(crate::status::document(&live, T0 as i64, false, None)).unwrap(),
        crate::status::managed_view(
            mode,
            &all,
            &Default::default(),
            T0 as i64,
            crate::status::Lang::Pt,
            None,
        ),
        fields,
    ];
    for words in [vec!["list"], vec!["show", "rpa"]] {
        let out = run(
            again.store(),
            &again.settings,
            &words,
            &mut std::io::empty(),
            T0 as i64,
        );
        shown.push(out.text);
        shown.push(out.json.to_string());
    }
    for text in &shown {
        assert!(!text.contains(SECRET), "the secret is in: {text}");
    }
    // The name of the secret is there, and the plain env is for the admin.
    assert!(shown[2].contains("\"API_TOKEN\":null"));

    // An edit that names the secret without a value keeps the stored one.
    let mut edit = selenium("rpa", "always");
    edit["secret_env"] = json!({"API_TOKEN": null});
    edit["env"]["USE_VNC"] = json!("0");
    add(&again, edit);
    let kept: Secrets =
        serde_json::from_str(&again.store().managed_row("rpa").unwrap().unwrap().secrets).unwrap();
    assert_eq!(kept["API_TOKEN"], SECRET);
}

#[tokio::test]
async fn a_secret_with_no_value_holds_the_start_until_it_is_set() {
    let m = machine(1);
    let mut value = selenium("rpa", "always");
    value["secret_env"] = json!({"API_TOKEN": null, "CERT_ID": "abc"});
    add(&m, value);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 0);
    let view = m.view("rpa");
    assert_eq!(view.secrets_missing, ["API_TOKEN"]);
    assert_eq!(view.state, "needs_secret");

    let out = run(
        m.store(),
        &m.settings,
        &["secret", "rpa", "API_TOKEN"],
        &mut format!("{SECRET}\n").as_bytes(),
        T0 as i64,
    );
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(!out.text.contains(SECRET) && !out.json.to_string().contains(SECRET));
    m.pass().await;
    let env = &m.mock.specs().await[0].env;
    assert!(
        env.contains(&format!("API_TOKEN={SECRET}")) && env.contains(&"CERT_ID=abc".to_string())
    );
    // A secret the definition does not name is refused.
    let out = run(
        m.store(),
        &m.settings,
        &["secret", "rpa", "OTHER"],
        &mut "v".as_bytes(),
        0,
    );
    assert_eq!(
        (out.code, out.json["code"].as_str()),
        (EXIT_INVALID, Some("MANAGED_INVALID"))
    );
}

#[tokio::test]
async fn the_two_modes_never_mix_and_change_only_while_the_worker_is_idle() {
    let m = machine_with(2, "", |s| {
        s.poll_url = Some("http://127.0.0.1:9/poll".into());
    });
    add(&m, selenium("rpa", "always"));

    // Jobs mode, the default: a push runs, and no managed container does.
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 0);
    assert_eq!(m.view("rpa").state, "off");
    let Ok(LaunchOutcome::Created(job)) = m.launcher.launch(push()).await else {
        panic!("a push in jobs mode");
    };
    m.launcher.settled().await;
    assert_eq!(
        start(m.store(), "rpa").unwrap_err().code,
        "MANAGED_MODE_OFF"
    );

    // Busy: the mode does not change, from the service or from the CLI.
    assert!(!m.launcher.set_managed_mode(true).await.unwrap());
    let out = run(
        m.store(),
        &m.settings,
        &["mode", "on"],
        &mut std::io::empty(),
        0,
    );
    assert_eq!(
        (out.code, out.json["code"].as_str()),
        (EXIT_FAILED, Some("MANAGED_BUSY"))
    );
    assert!(out.text.contains("1 container(s)"), "{}", out.text);
    assert!(!m.store().managed_mode().unwrap());

    // Idle: it does.
    m.mock.stop(&job.id, 0).await;
    m.launcher.on_exit(&job.id, 0).await;
    assert!(m.launcher.set_managed_mode(true).await.unwrap());

    // Managed mode: nothing from outside is admitted, by any path.
    assert!(matches!(
        m.launcher.launch(push()).await,
        Err(LaunchError::ManagedMode)
    ));
    assert!(matches!(
        m.launcher.launch_from(push(), JobSource::Poll).await,
        Err(LaunchError::ManagedMode)
    ));
    // The poller does not even ask: this URL would be an error.
    let client = crate::poll::client().unwrap();
    assert_eq!(
        crate::poll::poll_once(&m.launcher, &client).await.unwrap(),
        crate::poll::PollOutcome::Idle
    );
    // The store refuses the row itself, whoever writes it.
    let outside = crate::store::NewJob {
        id: "ab12".into(),
        image: "alpine".into(),
        job_key: None,
        started_at: 0,
        callback_url: None,
        managed: None,
        memory_limit: None,
        memory_reserved: None,
        memory_named: false,
        concurrency_key: None,
        repeat: None,
        label: None,
        run_mark: None,
        files: None,
    };
    assert!(matches!(
        m.store().insert_running(&outside),
        Err(crate::store::StoreError::Mode)
    ));
    assert_eq!(m.store().running_ids().unwrap().len(), 0);

    // And the managed container runs.
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);
    assert_eq!(m.view("rpa").state, "running");

    // Back to jobs only when it has stopped. A restart keeps the mode.
    assert!(!m.launcher.set_managed_mode(false).await.unwrap());
    let again = m.restarted().await;
    assert!(again.launcher.managed_mode().unwrap());
    stop(again.store(), "rpa").unwrap();
    again.pass().await;
    assert!(again.launcher.set_managed_mode(false).await.unwrap());
    again.pass().await;
    assert!(again.launcher.launch(push()).await.is_ok());
    again.launcher.settled().await;
    // A managed run cannot be written outside managed mode either.
    assert!(matches!(
        again.launcher.launch_managed("rpa", push()).await,
        Err(LaunchError::JobsMode)
    ));
}

#[tokio::test]
async fn an_interval_container_runs_start_to_start_and_never_twice_at_once() {
    let m = machine(4);
    add(&m, selenium("rpa", "interval"));
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 1, "the first run is at once");

    // Still running when the next is due, and long after: no second one.
    for _ in 0..5 {
        m.advance(200);
        m.pass().await;
    }
    assert_eq!(m.mock.start_count().await, 1);
    assert_eq!(m.mock.running_ids().await.len(), 1);

    // It ends late: the next follows at once, and only one.
    m.end("rpa", 0).await;
    m.pass().await;
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);

    // It ends early: the next waits for the interval, counted from the start.
    m.advance(10);
    m.end("rpa", 0).await;
    m.pass().await;
    assert_eq!(m.view("rpa").state, "scheduled");
    m.advance(289);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);
    m.advance(1);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 3);

    // A run that fails is not tried again early, and is counted.
    m.advance(5);
    m.end("rpa", 2).await;
    m.pass().await;
    m.advance(200);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 3);
    assert_eq!(m.view("rpa").failures, 1);
    m.advance(100);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 4);
    m.end("rpa", 0).await;
    m.pass().await;
    assert_eq!(m.view("rpa").failures, 0);

    // The service was down for ten intervals: one run, not ten.
    m.advance(3000);
    let again = m.restarted().await;
    for _ in 0..3 {
        again.pass().await;
    }
    assert_eq!(again.mock.start_count().await, 5);
}

#[tokio::test]
async fn a_restart_finds_the_running_container_and_starts_no_second_one() {
    let m = machine(4);
    add(&m, selenium("keep", "always"));
    add(&m, selenium("often", "interval"));
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);
    m.advance(4000);
    let again = m.restarted().await;
    again.pass().await;
    again.pass().await;
    assert_eq!(again.mock.start_count().await, 2);
    assert_eq!(again.mock.running_ids().await.len(), 2);

    // The worker died between writing the job and noting it on the
    // definition: the job row alone is enough to know it runs.
    let m = machine(4);
    add(&m, selenium("rpa", "always"));
    m.store()
        .insert_running(&crate::store::NewJob {
            id: "feed01".into(),
            image: IMAGE.into(),
            job_key: None,
            started_at: T0 as i64,
            callback_url: None,
            managed: Some("rpa".into()),
            memory_limit: None,
            memory_reserved: None,
            memory_named: false,
            concurrency_key: None,
            repeat: None,
            label: None,
            run_mark: None,
            files: None,
        })
        .unwrap();
    m.mock.seed_running("feed01", T0 + 3600).await;
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 0);
    assert_eq!(m.view("rpa").state, "running");
}

#[tokio::test]
async fn an_always_container_that_keeps_crashing_is_restarted_ever_more_slowly() {
    let m = machine(2);
    add(&m, selenium("rpa", "always"));
    m.mock.exit_on_start(Some(1)).await;
    // One simulated hour, a pass every second.
    let mut starts_at = Vec::new();
    for second in 0..3600u64 {
        let before = m.mock.start_count().await;
        m.pass().await;
        if m.mock.start_count().await > before {
            starts_at.push(second);
        }
        m.advance(1);
    }
    // 30, 60, 120, 240, 480, then 900 at most: nine starts, not 3600.
    assert!((6..=9).contains(&starts_at.len()), "{starts_at:?}");
    let gaps: Vec<u64> = starts_at.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.windows(2).all(|w| w[1] >= w[0]), "{gaps:?}");
    assert!(gaps[0] >= 30 && *gaps.last().unwrap() <= 902, "{gaps:?}");
    assert_eq!(m.mock.running_ids().await.len(), 0);
    let view = m.view("rpa");
    assert_eq!(view.failures as usize, starts_at.len());
    assert_eq!(view.state, "backoff");
    assert_eq!(backoff_secs(1), 30);
    assert_eq!(backoff_secs(5), 480);
    assert_eq!(backoff_secs(6), 900);
    assert_eq!(backoff_secs(i64::MAX), 900);

    // It is fixed: the next try stays up, and a run that lasted clears the count.
    m.mock.exit_on_start(None).await;
    m.advance(900);
    m.pass().await;
    assert_eq!(m.view("rpa").state, "running");
    m.advance(600);
    m.end("rpa", 1).await;
    m.pass().await;
    assert_eq!(m.view("rpa").failures, 0);
    let count = m.mock.start_count().await;
    m.advance(29);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, count, "never sooner than 30 s");
    m.advance(1);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, count + 1);

    // An image that exits 0 at once is a loop all the same.
    m.end("rpa", 0).await;
    m.pass().await;
    assert_eq!(m.view("rpa").failures, 1);
}

#[tokio::test]
async fn a_start_that_fails_is_counted_and_a_machine_that_refuses_is_only_waited_for() {
    // The container cannot be created: each try is a failure, with backoff.
    let m = machine(2);
    add(&m, selenium("rpa", "always"));
    m.mock.fail_start(true).await;
    for _ in 0..200 {
        m.pass().await;
        m.advance(1);
    }
    assert_eq!(m.mock.start_count().await, 0);
    let tries = m.store().counts().unwrap().started;
    assert!((3..=4).contains(&tries), "{tries} tries in 200 s");
    assert_eq!(m.view("rpa").failures as u64, tries);
    assert_eq!(
        m.view("rpa").last.unwrap().reason.as_deref(),
        Some(REASON_START_FAILED)
    );

    // Docker does not answer: nothing is written, nothing is counted.
    let m = machine(2);
    add(&m, selenium("rpa", "always"));
    m.mock.fail_lists(true).await;
    for _ in 0..100 {
        m.pass().await;
        m.advance(1);
    }
    assert_eq!(m.store().counts().unwrap().started, 0);
    let view = m.view("rpa");
    assert_eq!((view.failures, view.state), (0, "waiting"));
    assert_eq!(view.note.as_deref(), Some("docker is unavailable"));
    m.mock.fail_lists(false).await;
    m.advance(DEFER_SECS as u64);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 1);
    assert_eq!(m.view("rpa").state, "running");

    // Docker goes away under a running container: the pass leaves it be.
    m.mock.fail_lists(true).await;
    m.advance(100);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 1);
}

#[tokio::test]
async fn pressure_a_pause_and_full_slots_defer_a_start_and_never_force_it() {
    let m = machine_with(1, "", |s| s.min_free_memory = 2 * GIB);
    assert!(m.store().set_managed_mode(true).unwrap());
    add(&m, selenium("first", "interval"));
    add(&m, selenium("second", "always"));
    let mut low = Readings::healthy();
    low.inner.memory_available = Some(GIB / 2);
    m.launcher.set_readings(low);
    m.pass().await;
    assert_eq!(m.store().counts().unwrap().started, 0);
    let view = m.view("first");
    assert_eq!(view.state, "waiting");
    assert!(
        view.note.as_deref().unwrap().starts_with("low on memory"),
        "{:?}",
        view.note
    );

    // Memory is back, but the worker is paused.
    m.launcher.set_readings(Readings::healthy());
    m.launcher.set_draining(true).unwrap();
    m.advance(DEFER_SECS as u64);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 0);
    assert_eq!(
        m.view("second").note.as_deref(),
        Some("the worker is paused")
    );

    // Resumed: one slot, so one of the two runs and the other waits for it.
    m.launcher.set_draining(false).unwrap();
    m.advance(DEFER_SECS as u64);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 1);
    assert_eq!(m.view("first").state, "running");
    assert!(m.view("second").note.unwrap().starts_with("no free slot"));
    m.advance(DEFER_SECS as u64);
    m.end("first", 0).await;
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);
    assert_eq!(m.view("second").state, "running");
    // None of the waiting was a failure of either container.
    assert_eq!(
        (m.view("first").failures, m.view("second").failures),
        (0, 0)
    );
}

#[tokio::test]
async fn the_safety_of_the_computers_owner_stands_before_a_managed_start() {
    let m = machine_with(2, "", |s| s.shared_pc = true);
    assert!(m.store().set_managed_mode(true).unwrap());
    add(&m, selenium("rpa", "always"));
    let mut critical = Readings::healthy();
    critical.inner.memory_available = Some(GIB / 8);
    m.launcher.set_readings(critical);
    m.pass().await;
    assert_eq!(m.store().counts().unwrap().started, 0);
    let note = m.view("rpa").note.unwrap();
    assert!(note.contains("SAFETY_MEMORY_CRITICAL"), "{note}");
    m.launcher.set_readings(Readings::healthy());
    m.advance(DEFER_SECS as u64);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 1);
}

#[tokio::test]
async fn an_interrupted_run_is_seen_and_followed_by_one_new_run() {
    let m = machine(2);
    add(&m, selenium("rpa", "always"));
    m.pass().await;
    let id = m.running("rpa").await.unwrap();
    // The container is gone and no event said so (Docker restarted).
    m.advance(500);
    m.mock.vanish(&id).await;
    m.pass().await;
    let last = m.view("rpa").last.unwrap();
    assert_eq!(last.reason.as_deref(), Some(crate::REASON_INTERRUPTED));
    assert_eq!(m.mock.start_count().await, 1);
    m.advance(BACKOFF_BASE_SECS as u64);
    m.pass().await;
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);
    assert_eq!(m.mock.running_ids().await.len(), 1);
}

#[tokio::test]
async fn once_runs_only_when_asked_and_stop_holds_until_a_person_starts_again() {
    let m = machine(3);
    add(&m, selenium("report", "once"));
    add(&m, selenium("keep", "always"));
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 1, "only the always one");
    assert_eq!(m.view("report").state, "idle");

    assert!(start(m.store(), "report").unwrap());
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);
    assert!(!start(m.store(), "report").unwrap(), "already running");
    m.end("report", 0).await;
    m.advance(5000);
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2, "once is once");

    // Stop: killed now, recorded as stopped by the worker, not a failure,
    // and not started again however long it stays that way.
    let id = m.running("keep").await.unwrap();
    assert!(stop(m.store(), "keep").unwrap());
    m.pass().await;
    assert_eq!(m.mock.killed().await, vec![id.clone()]);
    let job = m.store().get(&id).unwrap().unwrap();
    assert_eq!(job.reason.as_deref(), Some(REASON_LAUNCHER));
    for _ in 0..5 {
        m.advance(1000);
        m.pass().await;
    }
    let view = m.view("keep");
    assert_eq!((view.state, view.failures), ("stopped", 0));
    assert_eq!(m.mock.start_count().await, 2);
    // Still held after a restart.
    let again = m.restarted().await;
    again.pass().await;
    assert_eq!(again.mock.start_count().await, 2);
    // Start lifts it.
    assert!(start(again.store(), "keep").unwrap());
    again.pass().await;
    assert_eq!(again.mock.start_count().await, 3);

    assert_eq!(
        start(again.store(), "nobody").unwrap_err().code,
        "MANAGED_NOT_FOUND"
    );
    assert_eq!(
        remove(again.store(), "keep").unwrap_err().code,
        "MANAGED_RUNNING"
    );
    remove(again.store(), "report").unwrap();
    assert!(again.store().managed_row("report").unwrap().is_none());
}

#[tokio::test]
async fn disabling_starts_nothing_new_and_lets_the_run_in_progress_finish() {
    let m = machine(2);
    add(&m, selenium("rpa", "interval"));
    m.pass().await;
    set_enabled(m.store(), "rpa", false).unwrap();
    m.pass().await;
    assert!(m.mock.killed().await.is_empty(), "disable does not kill");
    assert_eq!(m.view("rpa").state, "running");
    m.end("rpa", 0).await;
    for _ in 0..5 {
        m.advance(1000);
        m.pass().await;
    }
    assert_eq!(m.mock.start_count().await, 1);
    assert_eq!(m.view("rpa").state, "disabled");
    assert_eq!(
        start(m.store(), "rpa").unwrap_err().code,
        "MANAGED_DISABLED"
    );
    set_enabled(m.store(), "rpa", true).unwrap();
    m.pass().await;
    assert_eq!(m.mock.start_count().await, 2);

    // The allowlist is edited under a saved definition: it stops starting.
    m.end("rpa", 0).await;
    let mut strict = m.settings.clone();
    strict.allowlist = vec!["alpine".into()];
    let runtime: Arc<dyn Runtime> = m.mock.clone();
    let strict = Machine {
        launcher: Launcher::with_clock(strict.clone(), runtime, m.clock.clone()).unwrap(),
        mock: m.mock.clone(),
        clock: m.clock.clone(),
        settings: strict,
    };
    strict.advance(1000);
    strict.pass().await;
    assert_eq!(strict.mock.start_count().await, 2);
    assert_eq!(
        strict.view("rpa").note.as_deref(),
        Some("image is not allowlisted")
    );
}

#[test]
fn the_cli_applies_a_file_and_keeps_its_exit_codes() {
    let m = machine(1);
    let go = |words: &[&str], stdin: &str| {
        run(
            m.store(),
            &m.settings,
            words,
            &mut stdin.as_bytes(),
            T0 as i64,
        )
    };
    let file = include_str!("../../examples/managed/rpa-selenium.json");
    // It fits a shared PC's job as it comes: 1.5 GiB at most.
    let example: Value = serde_json::from_str(file).unwrap();
    let memory = crate::bytesize::parse_qty(example["memory"].as_str().unwrap()).unwrap();
    assert!(
        memory as u64 <= crate::resources::SHARED_PC_MEMORY,
        "{memory}"
    );
    let out = go(&["apply", "-"], file);
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(out.json["name"], "rpa-selenium");
    // The example names its secrets and holds no value for them.
    assert_eq!(
        out.json["secrets_missing"],
        json!(["API_TOKEN", "CERTIFICATE_ID"])
    );
    assert!(out.text.contains("managed secret rpa-selenium"));

    // `show` is what `apply` takes.
    let shown = go(&["show", "rpa-selenium"], "");
    assert_eq!(
        go(&["apply", "-"], &shown.json["definition"].to_string()).code,
        0
    );
    let list = go(&["list"], "");
    assert_eq!(list.json["mode"], "managed");
    assert_eq!(list.json["containers"][0]["state"], "needs_secret");
    assert_eq!(list.json["containers"][0]["policy"], "interval");

    assert_eq!(go(&["apply", "-"], "{not json").code, EXIT_INVALID);
    assert_eq!(go(&["frobnicate"], "").code, EXIT_USAGE);
    let missing = go(&["enable", "nobody"], "");
    assert_eq!(
        (missing.code, missing.json["code"].as_str()),
        (EXIT_FAILED, Some("MANAGED_NOT_FOUND"))
    );
    assert_eq!(go(&["disable", "rpa-selenium"], "").json["enabled"], false);
    assert_eq!(go(&["mode", "off"], "").json["mode"], "jobs");
    assert_eq!(go(&["mode"], "").json["mode"], "jobs");
    assert_eq!(go(&["remove", "rpa-selenium"], "").code, 0);
}
