use super::*;

fn view(lang: Lang, slots: Option<(usize, usize)>, draining: bool) -> View<'static> {
    View {
        lang,
        worker: "DESK<07>",
        os: "windows",
        slots,
        draining,
        paused_until: None,
        last: None,
        polls: true,
        poll_error: None,
        warning: None,
        editable: true,
        computer: None,
        limits: None,
        waiting_for: None,
        safety: None,
        managed: None,
        last_poll: None,
        recent: &[],
        needs_secret: Vec::new(),
        screens: Default::default(),
        memory: None,
        programs: &[],
    }
}

/// Not a check. `scripts/screenshots.sh` runs it to render a state a
/// test machine does not reach by itself: a small PC waiting for its
/// owner. Writes `auth-en.html` and `auth-pt.html` into the folder named
/// by SHUTUP_AND_RUN_SHOTS_DIR, and does nothing without it.
#[test]
#[ignore]
fn render_states_for_screenshots() {
    use crate::safety::{Admission, Finding, Level, Report};
    let Ok(dir) = std::env::var("SHUTUP_AND_RUN_SHOTS_DIR") else {
        return;
    };
    let asked = Report {
        applies: true,
        level: Level::Warning,
        admission: Admission::AuthorizationRequired,
        reasons: vec![Finding {
            code: crate::safety::SMALL_MACHINE.into(),
            level: Level::Warning,
            detail: "7.6 GiB of memory, 2 processors".into(),
        }],
        needs_authorization: vec![crate::safety::SMALL_MACHINE.into()],
        ..Default::default()
    };
    for (lang, tag) in [(Lang::En, "en"), (Lang::Pt, "pt")] {
        let mut v = view(lang, Some((0, 1)), false);
        v.worker = "DESK-07";
        v.safety = Some(&asked);
        v.last_poll = Some((1_794_960_000, "nothing"));
        std::fs::write(Path::new(&dir).join(format!("auth-{tag}.html")), render(&v)).unwrap();
    }
}

#[test]
fn a_moment_is_written_on_the_pcs_clock_before_any_javascript() {
    // 2026-11-18 18:30 UTC.
    let at = 1_795_026_600;
    assert_eq!(
        when_at(at, 0),
        "<time datetime=\"2026-11-18T18:30:00Z\">2026-11-18 18:30 UTC</time>"
    );
    assert_eq!(
        when_at(at, -3 * 3600),
        "<time datetime=\"2026-11-18T18:30:00Z\">2026-11-18 15:30 UTC-03:00</time>"
    );
}

#[test]
fn the_page_says_the_state_and_whether_the_pc_can_be_turned_off() {
    let idle = render(&view(Lang::Pt, Some((0, 2)), false));
    assert!(idle.contains("RODANDO"));
    assert!(idle.contains("SIM, pode desligar"));
    assert!(idle.contains("0 / 2"));
    assert!(idle.contains("DESK&lt;07&gt; (windows)"));
    assert!(idle.contains(env!("CARGO_PKG_VERSION")));
    assert!(idle.contains("action=\"/local/pause\""));
    assert!(idle.contains("href=\"/local/config\""));

    let busy = render(&view(Lang::Pt, Some((1, 2)), true));
    assert!(busy.contains("PAUSADO"));
    assert!(busy.contains("NÃO agora"));
    assert!(busy.contains("action=\"/local/resume\""));
    assert!(busy.contains("A pausa termina quando o PC reinicia"));
    assert!(idle.contains("action=\"/local/pause?for=3h\""));
    assert!(idle.contains("pelo resto do dia"));
    let mut timed = view(Lang::Pt, Some((0, 2)), true);
    timed.paused_until = Some(now_unix() + 3600);
    let timed = render(&timed);
    assert!(timed.contains("volta a aceitar sozinho às"), "{timed}");
    assert!(!timed.contains("tarefa nova. A pausa termina quando o PC reinicia"));

    let down = render(&view(Lang::En, None, false));
    assert!(down.contains("DOCKER IS DOWN"));
    let mut refused = view(Lang::En, Some((0, 1)), false);
    refused.poll_error = Some("poll returned 403: the poll URL has not approved this machine");
    refused.warning = Some("config.json is not usable");
    refused.editable = false;
    let refused = render(&refused);
    assert!(refused.contains("has not approved this machine"));
    assert!(refused.contains("config.json is not usable"));
    assert!(!refused.contains("/local/config"));
    assert_eq!(ago(90), "90 s");
    assert_eq!(ago(600), "10 min");
    assert_eq!(ago(7200), "2 h");
}

/// One language on the screen at a time, and a link to the other.
#[test]
fn the_page_shows_the_computer_and_only_what_was_read() {
    use crate::host::Feed;
    const GIB: u64 = 1 << 30;
    let limits = Limits {
        profile: "shared-pc".into(),
        max_job_cpus: Some(1.0),
        max_job_memory_bytes: Some(3 * GIB / 2),
        min_free_memory_bytes: GIB,
        min_free_disk_bytes: 5 * GIB,
        max_job_memory_default: Some(crate::resources::MemoryDefault::Profile),
        min_free_memory_default: None,
    };
    let mut computer = Computer {
        host: Some(Feed {
            idle_secs: Some(90),
            memory_total: Some(12 * GIB),
            memory_available: Some(5 * GIB),
            cpus: Some(8),
            cpu_busy_percent: None,
            disk_available: None,
            ..Feed::default()
        }),
        cpus: Some(4),
        memory_total: Some(4 * GIB),
        memory_available: Some(3 * GIB),
        min_idle_secs: 300,
        user_active: true,
        hold: None,
        lend_hours: None,
        clock: "wed 18:30, UTC-03:00".into(),
        delivery: crate::store::Delivery {
            interrupted: 2,
            interrupted_unnotified: 1,
            pending: 1,
            failed: 3,
        },
        cleanup: Some(crate::store::Cleanup {
            at: 1_795_026_600,
            images: 2,
            freed_bytes: 1536 << 20,
        }),
    };
    let mut v = view(Lang::Pt, Some((0, 1)), false);
    v.limits = Some(&limits);
    v.waiting_for = Some("the PC is in use: idle for 90s, 300s needed");
    v.computer = Some(&computer);
    let page = render(&v);
    for text in [
            "<h2>Recursos do computador</h2>",
            "Windows (as tarefas rodam dentro do WSL2)",
            // The PC and the VM are two lines with their own numbers.
            "<td>Este PC (Windows)</td><td>8 processadores, 12.0 GiB de memória, 5.0 GiB disponível</td>",
            "<td>WSL2 (o limite dele, e o que está livre)</td><td>4 processadores, 4.0 GiB de memória, 3.0 GiB disponível</td>",
            "<td>Limite de cada tarefa</td><td>CPU: 1, memória: 1.5 GiB (padrão do perfil shared-pc)</td>",
            "<td>Uma tarefa nova precisa de livre</td><td>memória: 1.0 GiB, disco: 5.0 GiB</td>",
            "<td>Tarefas rodando / máximo</td><td>0 / 1</td>",
            "<td>PC sem uso há</td><td>90 s (uma tarefa começa depois de 5 min)</td>",
            "<td>Energia</td><td>não informado</td>",
            "<td>Empresta</td><td>a qualquer hora</td>",
            "esperando: o PC está em uso",
            "<td>Tarefas interrompidas</td><td>2 (1 sem aviso entregue)</td>",
            "<td>Entrega de callbacks</td><td>1 aguardando nova tentativa, 3 desistidos</td>",
        ] {
            assert!(page.contains(text), "{text}\n{page}");
        }
    assert!(!page.contains("Computer resources"));

    // No supervisor feed: said so, not guessed. Short of memory is its
    // own answer, and a full or paused worker comes first.
    computer.host = None;
    computer.user_active = false;
    let mut v = view(Lang::En, Some((0, 1)), false);
    v.limits = Some(&limits);
    v.computer = Some(&computer);
    v.waiting_for = Some("low on memory: 512 MiB free, 2.0 GiB needed");
    let page = render(&v);
    assert!(page.contains("<td>This PC (Windows)</td><td>not reported</td>"));
    assert!(page.contains("<td>PC without use for</td><td>not reported ("));
    assert!(page.contains("waiting, not enough resources: low on memory"));
    v.waiting_for = None;
    assert!(render(&v).contains("<td>Can a new job start?</td><td>yes</td>"));
    // On the battery above 60%: a job starts, and the page says so.
    // Outside lend_hours: the state is a wait, the row says why.
    computer.host = Some(Feed {
        on_battery: Some(true),
        battery_percent: Some(72),
        utc_offset_secs: Some(-3 * 3600),
        ..Feed::default()
    });
    computer.lend_hours = Some("mon-fri 19-07".into());
    computer.hold = Some(crate::lending::Hold {
        code: crate::lending::OUTSIDE_LEND_HOURS.into(),
        detail: "outside lend_hours mon-fri 19-07 (now wed 14:05); next window wed 19:00".into(),
        // Wednesday 22:00 UTC: 19:00 on the PC's clock.
        resumes_at: Some(1_795_039_200),
    });
    let mut v = view(Lang::En, Some((0, 1)), false);
    v.limits = Some(&limits);
    v.computer = Some(&computer);
    v.waiting_for = Some("outside lend_hours mon-fri 19-07 (now wed 14:05)");
    let page = render(&v);
    for text in [
            "<h1 class=\"state\">WAITING</h1>",
            "<h2>This PC is on its battery</h2>",
            "<td>Power</td><td>on the battery, 72% (below 60% no new job starts)</td>",
            "<td>Lends itself</td><td><code>mon-fri 19-07</code> &middot; now wed 18:30, UTC-03:00</td>",
            "waiting: Outside the hours this machine lends itself (lend_hours)",
            "New jobs start again by themselves at wed 19:00.",
            "<td>Cleanup</td><td>every day, the images no job used for 30 days &middot; last <time datetime=\"2026-11-18T18:30:00Z\">",
            "</time>: 2 removed, 1.5 GiB freed</td>",
        ] {
            assert!(page.contains(text), "{text}\n{page}");
        }
    let memory = crate::memory::View {
        need: Some(crate::memory::Need {
            place: "pc",
            to_free_bytes: 1536 << 20,
        }),
        waiting_since: Some(1_700_000_000),
        waited_today_secs: 9_600,
        waited_week_secs: 32_400,
        short_hours: Some(crate::memory::ShortHours {
            when: "mon-fri 09-18".into(),
            suggested_lend_hours: None,
        }),
    };
    let programs = [crate::memory::Program {
        name: "chrome<1>".into(),
        processes: 38,
        bytes: 3 << 30,
    }];
    let mut short = view(Lang::Pt, Some((0, 1)), false);
    short.computer = Some(&computer);
    short.limits = Some(&limits);
    short.memory = Some(&memory);
    short.programs = &programs;
    let page = render(&short);
    for text in [
        "<h2>Falta memória</h2>",
        "Para a próxima tarefa começar, libere cerca de 1.5 GiB de memória",
        "Usando mais memória: chrome&lt;1&gt; 3.0 GiB (38 processos)",
        "<td>Esperou por memória</td><td>hoje 2 h 40 min &middot; 7 dias 9 h</td>",
        "<td>Memória curta, 7 dias</td><td><code>mon-fri 09-18</code></td>",
    ] {
        assert!(page.contains(text), "{text}\n{page}");
    }
    // Tight, but a job may still start: no box, and the row says why it is there.
    let tight = crate::memory::View {
        need: None,
        ..memory.clone()
    };
    short.memory = Some(&tight);
    let page = render(&short);
    assert!(!page.contains("<h2>Falta memória</h2>"));
    assert!(page.contains("<td>Memória apertada, as tarefas ainda começam; usando mais</td>"));
    computer.hold = None;
    computer.host = None;
    computer.lend_hours = None;
    let mut v = view(Lang::En, Some((0, 1)), false);
    v.limits = Some(&limits);
    v.computer = Some(&computer);
    v.slots = Some((1, 1));
    assert!(render(&v).contains("no: busy"));
    v.draining = true;
    assert!(render(&v).contains("no: paused"));
    // A Linux machine has one line for itself and no idle row.
    let mut v = view(Lang::En, Some((0, 1)), false);
    v.os = "linux";
    v.limits = Some(&limits);
    v.computer = Some(&computer);
    let page = render(&v);
    assert!(page.contains("<td>This machine</td><td>4 processors"));
    assert!(!page.contains("WSL2") && !page.contains("without use"));
}

#[test]
fn each_page_is_in_one_language_only() {
    let english = [
        "RUNNING",
        "Turn off?",
        "Jobs now",
        "Last job",
        "Machine",
        "Pause: take no new jobs",
        "Settings",
        "This page opens only",
    ];
    let portuguese = [
        "RODANDO",
        "Pode desligar?",
        "Tarefas agora",
        "Última tarefa",
        "Máquina",
        "Pausar: não pegar",
        "Configuração",
        "Esta página só abre",
    ];
    let en = render(&view(Lang::En, Some((0, 2)), false));
    let pt = render(&view(Lang::Pt, Some((0, 2)), false));
    for text in english {
        assert!(en.contains(text), "missing in EN: {text}");
        assert!(!pt.contains(text), "English on the PT page: {text}");
    }
    for text in portuguese {
        assert!(pt.contains(text), "missing in PT: {text}");
        assert!(!en.contains(text), "Portuguese on the EN page: {text}");
    }
    assert!(en.contains("<html lang=\"en\">") && en.contains("set=pt&amp;to=/\">Português<"));
    assert!(pt.contains("<html lang=\"pt-BR\">") && pt.contains("set=en&amp;to=/\">English<"));

    // The cookie the button sets wins over the browser's language.
    let headers = |pairs: &[(&'static str, &'static str)]| {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, value.parse().unwrap());
        }
        map
    };
    assert_eq!(lang_of(&headers(&[]), "en"), Lang::En);
    // The config's `language` is the default the cookie overrides, and
    // it comes before the browser's own language.
    assert_eq!(lang_of(&headers(&[]), "pt"), Lang::Pt);
    assert_eq!(
        lang_of(&headers(&[("accept-language", "en-US")]), "pt"),
        Lang::Pt
    );
    assert_eq!(lang_of(&headers(&[("cookie", "lang=en")]), "pt"), Lang::En);
    assert_eq!(
        lang_of(&headers(&[("accept-language", "pt-BR,pt;q=0.9")]), "en"),
        Lang::Pt
    );
    assert_eq!(
        lang_of(&headers(&[("accept-language", "en-US,pt;q=0.5")]), "en"),
        Lang::En
    );
    assert_eq!(
        lang_of(
            &headers(&[("accept-language", "pt-BR"), ("cookie", "a=b; lang=en")]),
            "en"
        ),
        Lang::En
    );
    assert_eq!(lang_of(&headers(&[("cookie", "lang=pt")]), "en"), Lang::Pt);
}

#[test]
fn a_form_changes_only_the_keys_of_its_own_group() {
    let dir = std::env::temp_dir().join(format!("sar-page-form-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("config.json");
    let mut map = config::default_map();
    map.insert("poll_token".into(), serde_json::json!("p".repeat(32)));
    config::save_json(&path, &map).unwrap();
    let form = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };

    // The open form: the everyday keys. A dangerous key in it is ignored.
    save_fields(
        &path,
        OnPage::Open,
        &form(&[
            ("poll_url", "https://jobs.example/poll?user=ana"),
            ("max_slots", "2"),
            ("poll_interval_secs", ""),
            ("allowlist", "evil/image"),
            ("token", "t".repeat(32).as_str()),
        ]),
    )
    .unwrap();
    let saved = config::read_json(&path).unwrap();
    assert_eq!(saved["poll_url"], "https://jobs.example/poll?user=ana");
    assert_eq!(saved["max_slots"], 2);
    assert_eq!(saved["allowlist"], map["allowlist"]);
    assert_eq!(saved["token"], map["token"]);

    // An invalid value is refused whole and the file stays.
    let error = save_fields(&path, OnPage::Open, &form(&[("max_slots", "0")])).unwrap_err();
    assert!(error.contains("max_slots"), "{error}");
    assert_eq!(config::read_json(&path).unwrap(), saved);

    // The locked form: a blank secret keeps it, an unticked box is false.
    save_fields(
        &path,
        OnPage::Locked,
        &form(&[
            ("allowlist", "alpine\nghcr.io/o/img"),
            ("token", ""),
            ("poll_token", ""),
            ("admin_user", "boss"),
            ("admin_password", "s3cret"),
            ("default_timeout_secs", ""),
            ("max_timeout_secs", ""),
        ]),
    )
    .unwrap();
    let locked = config::read_json(&path).unwrap();
    assert_eq!(
        locked["allowlist"],
        serde_json::json!(["alpine", "ghcr.io/o/img"])
    );
    assert_eq!(locked["token"], map["token"]);
    assert_eq!(locked["poll_token"], map["poll_token"]);
    assert_eq!(locked["poll_any_image"], false);
    assert_eq!(locked["admin_user"], "boss");
    assert_eq!(locked["poll_url"], saved["poll_url"]);

    // The editor shows the file with every secret masked.
    let page = editor(&path, OnPage::Locked, Lang::En, Some("bad <value>"));
    assert!(page.contains("bad &lt;value&gt;"));
    assert!(page.contains("name=\"admin_password\""));
    for secret in ["s3cret", &"p".repeat(32), map["token"].as_str().unwrap()] {
        assert!(!page.contains(secret), "{secret} is on the page");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn status_json_has_the_fields_and_a_utc_timestamp() {
    assert_eq!(unix_to_iso(1_700_000_000), "2023-11-14T22:13:20Z");
    assert_eq!(iso_to_unix("2023-11-14T22:13:20Z"), Some(1_700_000_000));
    assert!(!is_stale("2023-11-14T22:13:20Z", 1_700_000_000 + 60));
    assert!(is_stale("2023-11-14T22:13:20Z", 1_700_000_000 + 61));
    assert!(is_stale("not-a-time", 1_700_000_000));

    let live = Live {
        slots_used: Some(1),
        slots_total: Some(2),
        draining: false,
        paused_until: None,
        job_ids: vec!["abc".into(), "def".into()],
        pulling: vec![("def".into(), 10 << 20, 300 << 20)],
        memory: Default::default(),
        last_job_at: Some(1_700_000_000),
        last_job_error: None,
        docker_error: None,
        last: None,
        poll_error: None,
        last_poll: Some((1_700_000_000, "nothing")),
        waiting_for: Some("low on memory: 512 MiB free, 2.0 GiB needed".into()),
        limits: Limits {
            profile: "shared-pc".into(),
            max_job_cpus: Some(1.0),
            max_job_memory_bytes: Some(3 << 29),
            min_free_memory_bytes: 3 << 29,
            min_free_disk_bytes: 0,
            max_job_memory_default: Some(crate::resources::MemoryDefault::Profile),
            min_free_memory_default: Some(crate::resources::MemoryDefault::Profile),
        },
        config_warning: None,
        computer: Computer::default(),
        safety: crate::safety::Report::default(),
        managed_mode: false,
        managed: Vec::new(),
    };
    let bytes = document(&live, 1_700_000_100, false, None);
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        value["waiting_for"],
        "low on memory: 512 MiB free, 2.0 GiB needed"
    );
    assert_eq!(
        value["limits"],
        serde_json::json!({
            "profile": "shared-pc",
            "max_job_cpus": 1.0,
            "max_job_memory_bytes": 1610612736u64,
            "min_free_memory_bytes": 1610612736u64,
            "min_free_disk_bytes": 0,
            "max_job_memory_default": "profile",
            "min_free_memory_default": "profile",
        })
    );
    assert_eq!(
            live.limits.line(),
            "profile shared-pc; per job: cpu 1, memory 1.5 GiB (default of the profile shared-pc); a new job needs free memory 1.5 GiB (default of the profile shared-pc), free disk not checked"
        );
    // A machine too small for the profile's figure says so; a figure the
    // config set says nothing, and status.json leaves the field out.
    let mut small = live.limits.clone();
    small.max_job_memory_bytes = Some(1 << 30);
    small.max_job_memory_default = Some(crate::resources::MemoryDefault::HalfOfMachine);
    small.min_free_memory_default = None;
    assert_eq!(
            small.line(),
            "profile shared-pc; per job: cpu 1, memory 1.0 GiB (half of this machine's memory: it has less than 3.0 GiB); a new job needs free memory 1.5 GiB, free disk not checked"
        );
    let written = serde_json::to_value(&small).unwrap();
    assert_eq!(written["max_job_memory_default"], "half_of_machine");
    assert!(written.get("min_free_memory_default").is_none());
    // A status.json of a release before these fields still reads.
    let old: Limits = serde_json::from_value(serde_json::json!({
        "profile": "shared-pc", "max_job_cpus": 1.0, "max_job_memory_bytes": 1,
        "min_free_memory_bytes": 1, "min_free_disk_bytes": 0,
    }))
    .unwrap();
    assert_eq!(old.max_job_memory_default, None);
    assert_eq!(value["state"], "active");
    assert_eq!(value["slots_total"], 2);
    assert_eq!(value["slots_used"], 1);
    assert_eq!(value["job_ids"], serde_json::json!(["abc", "def"]));
    assert_eq!(
        value["pulling"],
        serde_json::json!([{"id": "def", "done_bytes": 10485760, "total_bytes": 314572800}])
    );
    assert_eq!(value["last_job_at"], "2023-11-14T22:13:20Z");
    assert!(value["last_error"].is_null());
    // Is it asking for work? When the last poll went out and how it ended.
    assert_eq!(value["last_poll_at"], "2023-11-14T22:13:20Z");
    assert_eq!(value["last_poll_status"], "nothing");
    assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    assert!(value["pid"].is_number());
    assert_eq!(value["updated_at"], "2023-11-14T22:15:00Z");
    let line = format!("INFO shutup_and_run::status: {}", log_line(&bytes));
    let parsed: serde_json::Value =
        serde_json::from_str(status_json_from_log(&line).unwrap()).unwrap();
    assert_eq!(parsed["state"], "active");
    assert!(status_json_from_log("supervisor: restarting").is_none());

    let failed: serde_json::Value =
        serde_json::from_slice(&failed_bytes("service exited")).unwrap();
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["last_error"], "service exited");
    assert!(failed["slots_total"].is_null());
    let stopped: serde_json::Value = serde_json::from_slice(&stopped_bytes()).unwrap();
    assert_eq!(stopped["state"], "stopped");
    assert!(stopped["last_error"].is_null());
}

#[test]
fn the_status_file_is_replaced_whole() {
    let dir = std::env::temp_dir().join(format!(
        "shutup-and-run-status-{}-{}",
        std::process::id(),
        unix_to_iso(now_unix()).replace(':', "")
    ));
    let path = dir.join("status.json");
    let first = br#"{"state":"idle","slots_total":2,"slots_used":0,"job_ids":[],"last_job_at":null,"last_error":null,"version":"0","pid":1,"updated_at":"2023-11-14T22:13:20Z"}"#;
    let second = br#"{"state":"active","slots_total":2,"slots_used":1,"job_ids":["abc"],"last_job_at":"2023-11-14T22:13:20Z","last_error":null,"version":"0","pid":1,"updated_at":"2023-11-14T22:13:40Z"}"#;
    write_atomic(&path, first).unwrap();
    write_atomic(&path, second).unwrap();
    let got = std::fs::read(&path).unwrap();
    assert_eq!(got, second);
    let parsed: serde_json::Value = serde_json::from_slice(&got).unwrap();
    assert_eq!(parsed["state"], "active");
    assert_eq!(parsed["job_ids"][0], "abc");
    assert!(!path.with_extension("json.tmp").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
