use super::*;

#[test]
fn status_on_a_pc_that_lends_only_its_internet_is_the_internets() {
    let missing = Out::fail(EXIT_FAILED, "status.json is missing");
    let ok = (
        json!({"ok": true, "checks": []}),
        "connected".to_string(),
        true,
    );
    let out = with_internet(missing, true, Some(ok));
    assert_eq!(out.code, 0);
    assert_eq!(out.json["worker"], "not installed");
    assert!(out.text.ends_with("internet: connected"));
    let bad = (
        json!({"ok": false, "checks": [{"code": "INTERNET_REFUSED"}]}),
        "refused".to_string(),
        false,
    );
    let out = with_internet(Out::fail(EXIT_FAILED, "x"), true, Some(bad));
    assert_eq!(out.code, EXIT_FAILED);
    assert_eq!(out.json["code"], "INTERNET_REFUSED");
    // Beside a worker, the worker's answer stays and gains the section.
    let worker = Out::ok(json!({"state": "idle"}), "state: idle");
    let out = with_internet(
        worker,
        false,
        Some((json!({"ok": false}), "x".to_string(), false)),
    );
    assert_eq!(out.code, 0);
    assert_eq!(out.json["state"], "idle");
    assert_eq!(out.json["internet"]["ok"], false);
    assert_eq!(
        with_internet(Out::ok(json!({}), ""), false, None)
            .json
            .get("internet"),
        None
    );
}

#[test]
fn a_pause_for_a_while_takes_minutes_hours_or_days_up_to_a_week() {
    assert_eq!(pause_span("30m"), Some(1800));
    assert_eq!(pause_span("2h"), Some(7200));
    assert_eq!(pause_span("7d"), Some(7 * 86_400));
    for bad in [
        "",
        "h",
        "2",
        "0m",
        "8d",
        "2 h",
        "-1h",
        "1.5h",
        "99999999999999999999d",
    ] {
        assert_eq!(pause_span(bad), None, "{bad:?}");
    }
    // 2026-11-18 18:30 UTC is 15:30 in Brasília.
    let now = 1_795_026_600;
    let brt = -3 * 3600;
    assert_eq!(pause_secs("--for", "2h", brt, now), Some(7200));
    assert_eq!(
        pause_secs("--for", "day", brt, now),
        Some(8 * 3600 + 30 * 60)
    );
    assert_eq!(pause_secs("--until", "17:00", brt, now), Some(90 * 60));
    // A time already gone today is tomorrow's.
    assert_eq!(
        pause_secs("--until", "08:00", brt, now),
        Some(16 * 3600 + 30 * 60)
    );
    for bad in ["8", "8:00", "24:00", "07:60", "ab:cd", ""] {
        assert_eq!(pause_secs("--until", bad, brt, now), None, "{bad:?}");
    }
    assert_eq!(pause_secs("--for", "week", brt, now), None);
}

#[test]
fn the_doctor_says_how_much_memory_to_free_and_when_it_runs_short() {
    let checks = memory_checks(&json!({
        "short_of": "pc",
        "to_free_bytes": 1536u64 << 20,
        "waited_today_secs": 9_600,
        "waited_week_secs": 32_400,
        "short_hours": "mon-fri 09-18",
        "suggested_lend_hours": "mon-fri 00-09; mon-fri 18-24; sat,sun",
    }));
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].code(), "MEMORY_TO_FREE");
    assert_eq!(
            checks[0].detail,
            "free about 1.5 GiB on this PC for the next job to start; new jobs waited for memory 2 h 40 min today, 9 h in 7 days"
        );
    assert_eq!(checks[1].code(), "MEMORY_SHORT_HOURS");
    assert!(checks[1]
        .hint()
        .contains("config set lend_hours \"mon-fri 00-09; mon-fri 18-24; sat,sun\" --apply"));
    let calm = memory_checks(&json!({"waited_today_secs": 0, "waited_week_secs": 600}));
    assert_eq!(calm.len(), 1);
    assert!(calm[0].ok);
    assert!(memory_checks(&json!(null)).is_empty());

    // The programs line is shown, and kept out of the report.
    let programs =
        soft("programs", false, "secret-app 3.0 GiB").coded(crate::memory::PROGRAMS_CODE);
    let out = doctor_out("linux", &[programs], None, None, &[], &[], true);
    assert!(out.text.contains("secret-app"));
    assert!(!out.json["report"].as_str().unwrap().contains("secret-app"));
    assert!(!out.json["issue_url"]
        .as_str()
        .unwrap()
        .contains("secret-app"));
}

#[test]
fn inside_lend_hours_the_doctor_names_the_clock() {
    let ok = lending_check(&json!({
        "lend_hours": "mon-fri 19-07",
        "clock": "wed 21:00, UTC-03:00",
        "hold": null,
        "on_battery_percent": null,
    }))
    .unwrap();
    assert!(ok.ok);
    assert_eq!(
        ok.detail,
        "inside lend_hours mon-fri 19-07 (now wed 21:00, UTC-03:00)"
    );
    assert!(lending_check(&json!({"lend_hours": null, "hold": null})).is_none());
}

#[test]
fn the_doctor_says_when_unused_images_were_last_removed() {
    let done = cleanup_check(&json!({
        "at": "2026-11-19T01:00:00Z",
        "images": 2,
        "freed_bytes": 1536u64 << 20,
        "unused_days": 30,
    }));
    assert!(done.ok);
    assert_eq!(
            done.detail,
            "every day, the images no job used for 30 days are removed; last 2026-11-19T01:00:00Z: 2 removed, 1.5 GiB freed"
        );
    assert!(cleanup_check(&Value::Null).detail.ends_with("not run yet"));
}

#[test]
fn a_container_whose_log_has_no_limit_is_named_and_a_job_is_not() {
    let one = |name: &str| crate::runtime::Container {
        name: name.into(),
        log_json: true,
        ..Default::default()
    };
    let mut list: Vec<_> = ["a", "b", "c", "d", "e", "f"].map(one).into();
    let bounded = crate::runtime::Container {
        log_bounded: true,
        ..one("bounded")
    };
    let job = crate::runtime::Container {
        ours: true,
        ..one("job")
    };
    assert!(log_limit_check(&[bounded.clone(), job.clone()], None).is_none());
    list.extend([bounded, job]);
    let said = log_limit_check(&list, Some(500 << 20)).unwrap();
    assert!(!said.ok && said.soft);
    assert_eq!(said.code(), "CONTAINER_LOG_UNLIMITED");
    assert_eq!(
        said.detail,
        "no limit on the log of a, b, c, d, e and 1 more: cut past 500 MiB"
    );
    let off = log_limit_check(&list[..1], None).unwrap();
    assert!(off.detail.ends_with("never cut (container_log_limit 0)"));
}

#[test]
fn a_server_whose_cleanup_has_not_run_for_8_days_says_so() {
    let mut settings = Settings::from_toml_and_env(
            "token = \"test-token-value-ok\"\nmax_slots = 2\nresource_profile = \"server\"\nallowlist = [\"alpine\"]",
            &std::collections::HashMap::new(),
        )
        .unwrap();
    let now = 1_800_000_000;
    let ago = |days: i64| {
        Some(crate::store::Cleanup {
            at: now - days * 86_400,
            images: 0,
            freed_bytes: 0,
        })
    };
    assert!(cleanup_overdue_check(&settings, ago(7), now).is_none());
    // Never run: a new machine.
    assert!(cleanup_overdue_check(&settings, None, now).is_none());
    let late = cleanup_overdue_check(&settings, ago(9), now).unwrap();
    assert!(!late.ok && late.soft);
    assert_eq!(late.code(), "CLEANUP_OVERDUE");
    assert!(late
        .detail
        .starts_with("the last cleanup that ended well was 9 days ago"));
    assert!(
        late.detail.ends_with("cleanup_hours 01-02; 13-14"),
        "{}",
        late.detail
    );
    settings.cleanup_hours = None;
    assert!(cleanup_overdue_check(&settings, ago(9), now).is_none());
}

#[test]
fn a_wsl2_clock_the_service_could_not_set_is_a_line_of_its_own() {
    let off = clock_check(&json!({"clock_skew_secs": 35})).unwrap();
    assert!(!off.ok);
    assert_eq!(off.code(), crate::host::CLOCK_SKEW);
    assert!(off
        .detail
        .starts_with("the clock inside WSL2 is 35 s ahead of Windows"));
    let behind = clock_check(&json!({"clock_skew_secs": -8})).unwrap();
    assert!(behind.detail.contains("8 s behind Windows"));
    assert!(clock_check(&json!({"clock_skew_secs": null})).is_none());
    assert!(clock_check(&json!({})).is_none());
}

/// Nothing but a person typing the word is a yes, and a program that
/// asks gets a state it can read instead of a prompt.
#[test]
fn only_a_person_at_a_terminal_authorizes() {
    use crate::safety::{Finding, Level, Report};
    let mut report = Report {
        applies: true,
        level: Level::Warning,
        admission: crate::safety::Admission::AuthorizationRequired,
        reasons: vec![Finding {
            code: crate::safety::SMALL_MACHINE.into(),
            level: Level::Warning,
            detail: "this PC: 2 processors, 5.0 GiB of memory".into(),
        }],
        needs_authorization: vec![crate::safety::SMALL_MACHINE.into()],
        ..Report::default()
    };
    let mut out = human_required(&report);
    crate::hints::attach(&mut out.json, out.code);
    assert_eq!(out.code, EXIT_FAILED);
    assert_eq!(out.json["ok"], false);
    assert_eq!(out.json["code"], "AUTHORIZATION_REQUIRED");
    assert_eq!(out.json["reasons"][0]["code"], "SAFETY_SMALL_MACHINE");
    assert!(out.json["hint"]
        .as_str()
        .unwrap()
        .contains("safety authorize --owner-consent"));

    let ask = |typed: &str, portuguese: bool| {
        let mut shown = Vec::new();
        let yes = ask_owner(&report, portuguese, &mut typed.as_bytes(), &mut shown);
        (yes, String::from_utf8(shown).unwrap())
    };
    let (yes, shown) = ask("AUTHORIZE\n", false);
    assert!(yes);
    assert!(shown.contains("small computer") && shown.contains("5.0 GiB"));
    assert!(shown.contains("They do not remove it") && shown.contains("Type AUTHORIZE"));
    for typed in [
        "",
        "\n",
        "y\n",
        "yes\n",
        "authorize\n",
        "AUTORIZO\n",
        "--yes\n",
    ] {
        assert!(!ask(typed, false).0, "{typed:?}");
    }
    let (yes, shown) = ask("AUTORIZO\n", true);
    assert!(yes && shown.contains("Digite AUTORIZO") && !shown.contains("Type AUTHORIZE"));

    // The doctor: a warning with the code and the hint, never a failure.
    let waiting = safety_check(&report);
    assert_eq!((waiting.ok, waiting.soft), (false, true));
    assert_eq!(waiting.code(), "AUTHORIZATION_REQUIRED");
    assert!(waiting.detail.contains("SAFETY_SMALL_MACHINE"));
    report.admission = crate::safety::Admission::Blocked;
    report.reasons.push(Finding {
        code: crate::safety::MEMORY_CRITICAL.into(),
        level: Level::Blocked,
        detail: "this PC: 600 MiB of 5.0 GiB available".into(),
    });
    let blocked = safety_check(&report);
    assert_eq!(
        (blocked.soft, blocked.code().as_str()),
        (true, "SAFETY_MEMORY_CRITICAL")
    );
    assert!(blocked.hint().contains("Close programs"));
    assert!(
        safety_check(&Report {
            applies: true,
            ..Report::default()
        })
        .ok
    );
    let text = safety_text(&report, false);
    assert!(text.contains("level: warning") && text.contains("blocked (no authorization"));
    // A worker that is ready, by the doctor's own word, while it waits.
    assert_eq!(readiness(&[waiting])["worker_ready"], true);
}

/// A running worker whose poll URL answers 404: the doctor still exits 1
/// with the same code, and says in both outputs that the machine is fine.
#[test]
fn a_worker_that_runs_with_a_poll_url_that_answers_404_is_told_apart() {
    let base = vec![
        check("config", true, "/etc/shutup-and-run/config.json"),
        check("docker", true, "answers"),
        check(
            "service",
            true,
            "running (idle), listening on 127.0.0.1:8787",
        ),
    ];
    let doctor = |checks: &[Check]| doctor_out("linux x86_64", checks, None, None, &[], &[], false);

    let mut broken_poll = base.clone();
    // What the doctor builds from the service's "poll returned 404 Not Found".
    let status = http_status_in("poll returned 404 Not Found").unwrap();
    broken_poll.push(poll_answer_check(
        "https://jobs.example/poll",
        status,
        false,
    ));
    let out = doctor(&broken_poll);
    assert_eq!((out.code, &out.json["ok"]), (EXIT_FAILED, &json!(false)));
    assert_eq!(out.json["worker_ready"], true);
    assert_eq!(out.json["poll_endpoint_ok"], false);
    assert_eq!(out.json["poll_endpoint"], "error");
    assert_eq!(out.json["checks"][3]["code"], "POLL_HTTP_ERROR");
    assert!(
        out.text.contains("the worker is ready to run jobs"),
        "{}",
        out.text
    );
    assert!(!out.text.contains("something is wrong"));
    assert!(out.json["report"]
        .as_str()
        .unwrap()
        .contains("worker ready: yes\npoll endpoint: error"));

    let mut healthy = base.clone();
    healthy.push(check(
        "poll",
        true,
        "https://jobs.example/poll answers the service",
    ));
    let out = doctor(&healthy);
    assert_eq!(out.code, 0);
    assert_eq!(
        (&out.json["worker_ready"], &out.json["poll_endpoint_ok"]),
        (&json!(true), &json!(true))
    );

    // No poll URL, and a doctor that stopped before it: null, with the word for why.
    let mut unset = base.clone();
    unset.push(soft("poll", false, "no poll URL: the worker is idle").coded("POLL_URL_UNSET"));
    let out = doctor(&unset);
    assert_eq!(out.code, 0);
    assert_eq!(out.json["poll_endpoint"], "disabled");
    assert!(out.json["poll_endpoint_ok"].is_null());

    let stopped = vec![check("docker", false, "no answer").coded("DOCKER_UNAVAILABLE")];
    let out = doctor(&stopped);
    assert_eq!(out.json["worker_ready"], false);
    assert_eq!(out.json["poll_endpoint"], "not_checked");
    assert!(out.json["poll_endpoint_ok"].is_null());
    assert!(out.text.contains("something is wrong"));

    // A warning about the endpoint (not approved yet) is not a broken machine either.
    let mut waiting = base;
    waiting.push(soft("poll", false, "has not approved this machine").coded("POLL_NOT_APPROVED"));
    let out = doctor(&waiting);
    assert_eq!(
        (out.code, &out.json["poll_endpoint_ok"]),
        (0, &json!(false))
    );
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("shutup-and-run-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("config.json")
}

/// 0.3.13: `--apply` restarts a Windows server only while no script runs.
#[test]
fn a_restart_never_ends_the_scripts_of_a_windows_server() {
    let busy = json!({"state": "active", "slots_used": 2});
    let idle = json!({"state": "idle", "slots_used": 0});
    let told = may_restart(Some(&busy), true).unwrap_err();
    assert!(told.starts_with("2 script(s) running"), "{told}");
    assert!(may_restart(Some(&idle), true).is_ok());
    assert!(may_restart(None, true).is_ok());
    assert!(may_restart(Some(&busy), false).is_ok(), "Linux keeps them");
}

#[test]
fn config_set_get_and_show_work_on_the_one_file() {
    let path = temp("set-get");
    let out = config_command(
        &path,
        &["set", "poll_url", "https://jobs.example/poll?user=ana"],
        false,
    );
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(out.json["ok"], true);
    assert!(path.exists() && config::backup_path(&path).exists());

    // The query pairs the machine with a person: masked unless asked.
    let got = config_command(&path, &["get", "poll_url"], false);
    assert_eq!(got.text, "https://jobs.example/poll?user=***");
    assert_eq!(got.json["value"], "https://jobs.example/poll?user=***");
    let got = config_command(&path, &["get", "poll_url"], true);
    assert_eq!(got.text, "https://jobs.example/poll?user=ana");
    assert_eq!(got.json["value"], "https://jobs.example/poll?user=ana");

    assert_eq!(
        config_command(&path, &["set", "max_slots", "3"], false).code,
        0
    );
    assert_eq!(
        config_command(&path, &["get", "max_slots"], false).json["value"],
        3
    );
    let list = config_command(&path, &["set", "allowlist", "alpine, ghcr.io/o/img"], false);
    assert_eq!(list.code, 0);
    let on_disk = config::read_json(&path).unwrap();
    assert_eq!(on_disk["allowlist"], json!(["alpine", "ghcr.io/o/img"]));

    // The token is masked unless asked for.
    let token = on_disk["token"].as_str().unwrap().to_string();
    let shown = config_command(&path, &["show"], false);
    assert_eq!(shown.json["config"]["token"], "***");
    assert!(!shown.text.contains(&token));
    assert_eq!(shown.json["valid"], true);
    let revealed = config_command(&path, &["get", "token"], true);
    assert_eq!(revealed.text, token);

    let unset = config_command(&path, &["unset", "poll_url"], false);
    assert_eq!(unset.code, 0);
    let gone = config_command(&path, &["get", "poll_url"], false);
    assert_eq!(gone.json["set"], false);
    assert_eq!(gone.text, "");
    assert_eq!(config_command(&path, &["validate"], false).code, 0);
}

#[test]
fn an_invalid_value_is_refused_and_the_file_is_untouched() {
    let path = temp("invalid");
    assert_eq!(
        config_command(&path, &["set", "max_slots", "2"], false).code,
        0
    );
    let before = std::fs::read(&path).unwrap();

    for (key, value) in [
        ("max_slots", "0"),
        ("max_slots", "many"),
        ("poll_url", "ftp://nope"),
        ("poll_interval_secs", "0"),
        ("listen", "not-an-address"),
        ("token", "short"),
        ("allowlist", "bad image*"),
        ("admin_password", "a:b"),
    ] {
        let out = config_command(&path, &["set", key, value], false);
        assert_eq!(out.code, EXIT_INVALID, "{key}={value}");
        assert_eq!(out.json["ok"], false);
        assert!(!out.json["error"].as_str().unwrap().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before, "{key}={value}");
    }
    // Removing a required key is refused too.
    assert_eq!(
        config_command(&path, &["unset", "token"], false).code,
        EXIT_INVALID
    );
    assert_eq!(
        config_command(&path, &["set", "nope", "1"], false).code,
        EXIT_USAGE
    );
    assert_eq!(
        config_command(&path, &["frobnicate"], false).code,
        EXIT_USAGE
    );
}

#[test]
fn a_broken_file_validates_as_invalid_and_reset_repairs_it() {
    let path = temp("broken");
    assert_eq!(
        config_command(&path, &["set", "worker_name", "DESK-07"], false).code,
        0
    );
    let token = config::read_json(&path).unwrap()["token"].clone();
    std::fs::write(&path, b"{ this is not json").unwrap();
    assert_eq!(
        config_command(&path, &["validate"], false).code,
        EXIT_INVALID
    );
    assert_eq!(
        config_command(&path, &["set", "max_slots", "2"], false).code,
        EXIT_INVALID
    );

    // The service still starts: on the copy from the last save.
    let settings = Settings::load_json(&path);
    assert_eq!(settings.worker_name, "DESK-07");
    assert!(settings.config_warning.unwrap().contains("last save"));

    assert_eq!(config_command(&path, &["reset"], false).code, 0);
    let map = config::read_json(&path).unwrap();
    assert_eq!(map["token"], token, "reset keeps the machine's token");
    assert_eq!(map["worker_name"], "DESK-07");
    assert_eq!(map["max_slots"], 1);
    assert!(map.get("poll_url").is_none());
    assert!(Settings::load_json(&path).config_warning.is_none());

    // With no copy either, the built-in defaults run.
    std::fs::write(&path, b"[]").unwrap();
    std::fs::write(config::backup_path(&path), b"").unwrap();
    let settings = Settings::load_json(&path);
    assert_eq!(settings.max_slots, 1);
    assert!(settings.poll_url.is_none());
    assert!(settings
        .config_warning
        .unwrap()
        .contains("built-in defaults"));
}

#[test]
fn the_report_and_the_issue_link_carry_no_secret() {
    let path = temp("report");
    for (key, value) in [
            ("token", "api-token-0123456789abcdef"),
            ("poll_token", "poll-token-0123456789abcdef"),
            ("admin_password", "hunter2-secret"),
            // Obviously made up: a pairing query with a tax id, an e-mail and a key.
            (
                "poll_url",
                "https://jobs.example/poll?cpf=00000000000&email=nobody%40example.com&chave=FAKE-PAIRING-KEY",
            ),
        ] {
            assert_eq!(
                config_command(&path, &["set", key, value], false).code,
                0,
                "{key}"
            );
        }
    let map = config::read_json(&path).unwrap();
    let secrets = config::secret_values(&map);
    let masked = Value::Object(config::masked(&map));
    // A check that quotes a secret, or the poll URL, by accident is
    // scrubbed as well.
    let checks = vec![
        check("docker", true, "answers"),
        check(
            "poll",
            false,
            "poll-token-0123456789abcdef was refused at \
                 https://jobs.example/poll?cpf=00000000000&email=nobody@example.com",
        ),
    ];
    let out = doctor_out(
        "linux x86_64",
        &checks,
        Some(&masked),
        None,
        &secrets,
        &[],
        true,
    );
    assert_eq!(out.code, EXIT_FAILED);
    let everything = format!("{}\n{}", out.text, out.json);
    for secret in [
        "api-token-0123456789abcdef",
        "poll-token-0123456789abcdef",
        "hunter2-secret",
    ] {
        assert!(!everything.contains(secret), "{secret} leaked");
        assert!(
            !everything.contains(&percent(secret)),
            "{secret} leaked in the URL"
        );
    }
    // The poll URL is in the report, and the values of its query are not:
    // they pair the machine with a person.
    let report = out.json["report"].as_str().unwrap();
    assert!(report.contains("https://jobs.example/poll?cpf=***&email=***&chave=***"));
    for private in ["00000000000", "nobody", "example.com", "FAKE-PAIRING-KEY"] {
        assert!(!everything.contains(private), "{private} leaked");
    }
    // `config show` masks the same way, and --reveal is the way to read it.
    let shown = config_command(&path, &["show"], false);
    assert_eq!(
        shown.json["config"]["poll_url"],
        "https://jobs.example/poll?cpf=***&email=***&chave=***"
    );
    assert!(!shown.text.contains("00000000000") && !shown.text.contains("nobody"));
    let revealed = config_command(&path, &["show"], true);
    assert!(revealed.text.contains("cpf=00000000000"));
    // The service still polls the whole URL.
    assert_eq!(
            Settings::load_json(&path).poll_url.as_deref(),
            Some("https://jobs.example/poll?cpf=00000000000&email=nobody%40example.com&chave=FAKE-PAIRING-KEY")
        );
    let url = out.json["issue_url"].as_str().unwrap();
    assert!(url.starts_with(
            "https://github.com/nailtongomes/shutup-and-run/issues/new?template=worker-problem.md&title=doctor%3A%20poll%20failed&body="
        ));
    assert!(url.len() < 8000 * 3);
    assert_eq!(out.json["checks"][1]["status"], "fail");
    // One next step, under `hint` and under its old name `fix`.
    let hint = out.json["checks"][1]["hint"].as_str().unwrap();
    assert!(!hint.is_empty());
    assert_eq!(out.json["checks"][1]["fix"], hint);
    assert!(out.text.contains(&format!("hint: {hint}")) && !out.text.contains("fix:"));
    assert_eq!(checks_from_json(&out.json["checks"])[1].hint(), hint);
}

#[test]
fn status_reads_the_file_and_exits_1_when_the_worker_is_not_running() {
    let path = temp("status").with_file_name("status.json");
    assert_eq!(status_out(&path, 0).code, EXIT_FAILED);
    std::fs::write(
            &path,
            br#"{"state":"draining","slots_total":2,"slots_used":0,"updated_at":"2023-11-14T22:13:20Z","poll_error":"poll returned 403"}"#,
        )
        .unwrap();
    let fresh = status_out(&path, 1_700_000_010);
    assert_eq!(fresh.code, 0);
    assert_eq!(fresh.json["state"], "draining");
    assert_eq!(fresh.json["stale"], false);
    assert!(fresh.text.contains("poll_error: poll returned 403"));
    let stale = status_out(&path, 1_700_000_000 + 600);
    assert_eq!(stale.code, EXIT_FAILED);
    assert_eq!(stale.json["ok"], false);
    assert_eq!(stale.json["stale"], true);
}

#[test]
fn a_poll_interval_under_30_is_refused_with_exit_3_and_an_old_one_is_warned_about() {
    let path = temp("poll-min");
    let set = |words: &[&str]| config_command(&path, words, false);
    assert_eq!(set(&["set", "max_slots", "1"]).code, 0);
    // A Linux server on every platform: Windows defaults to shared-pc.
    assert_eq!(set(&["set", "worker_os", "linux"]).code, 0);
    let before = std::fs::read_to_string(&path).unwrap();
    for low in ["1", "2", "29"] {
        let out = set(&["set", "poll_interval_secs", low]);
        assert_eq!(out.code, EXIT_INVALID, "{low}");
        assert!(out.json["error"].as_str().unwrap().contains("at least 30"));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(set(&["set", "poll_interval_secs", "30"]).code, 0);

    // The default, and the limits, are visible though no key sets them.
    assert_eq!(set(&["unset", "poll_interval_secs"]).code, 0);
    let shown = set(&["show"]);
    assert_eq!(shown.json["effective"]["poll_interval_secs"], 30);
    assert_eq!(shown.json["effective"]["profile"], "none");
    assert!(shown.json["effective"]
        .get("max_job_memory_bytes")
        .is_some());
    assert!(shown.text.contains("in force, defaults filled in:"));
    assert!(shown.text.contains("poll_interval_secs 30"));
    assert!(shown.text.contains("per job: cpu"));

    // A config installed by an older release, with 2: valid, with a warning
    // and a soft check that names the fix.
    let mut old = config::read_json(&path).unwrap();
    old.insert("poll_interval_secs".into(), json!(2));
    std::fs::write(&path, config::to_text(&old)).unwrap();
    let valid = set(&["validate"]);
    assert_eq!(valid.code, 0);
    assert!(valid.json["warning"]
        .as_str()
        .unwrap()
        .contains("polls every 30 s"));
    assert_eq!(set(&["show"]).json["effective"]["poll_interval_secs"], 30);
    let warned = poll_interval_check(&Settings::load_json(&path)).unwrap();
    assert!(!warned.ok && warned.soft);
    assert_eq!(warned.code(), "POLL_INTERVAL_RAISED");
    assert!(warned
        .hint()
        .contains("config set poll_interval_secs 30 --apply"));
    assert!(report(&[warned]).1, "a warning must not fail the doctor");
    assert!(
        poll_interval_check(&Settings::from_json_map(&config::default_map()).unwrap()).is_none()
    );
}

#[test]
fn the_language_of_the_hints_is_a_config_key_and_every_failure_has_a_hint() {
    use crate::hints::{hint_in, Lang};
    let path = temp("language");
    let set = |words: &[&str]| config_command(&path, words, false);
    assert_eq!(set(&["set", "language", "pt"]).code, 0);
    assert_eq!(Settings::load_json(&path).language, "pt");
    let before = std::fs::read_to_string(&path).unwrap();
    let refused = set(&["set", "language", "fr"]);
    assert_eq!(refused.code, EXIT_INVALID);
    assert!(refused.json["error"].as_str().unwrap().contains("en or pt"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(set(&["unset", "language"]).code, 0);
    assert_eq!(Settings::load_json(&path).language, "en");

    // Each kind of CLI failure leaves with a code and a hint.
    for (mut out, code) in [
        (set(&["set", "max_slots", "0"]), "INVALID_VALUE"),
        (set(&["set", "no_such_key", "1"]), "USAGE"),
        (set(&["frobnicate"]), "USAGE"),
        (status_out(&path.with_file_name("status.json"), 0), "FAILED"),
    ] {
        assert_ne!(out.code, 0);
        crate::hints::attach(&mut out.json, out.code);
        assert_eq!(out.json["code"], code);
        assert_eq!(out.json["hint"], hint_in(code, Lang::En));
    }
    // The doctor's text carries the hint under the line that failed.
    let checks = [soft("paused", false, "the worker is paused").coded("WORKER_PAUSED")];
    assert!(report(&checks)
        .0
        .contains("hint: Run `shutup-and-run resume`."));
    assert_eq!(
        hint_in("WORKER_PAUSED", Lang::Pt),
        "Rode `shutup-and-run resume`."
    );
}

#[test]
fn the_resource_profile_is_set_and_inspected_from_the_cli() {
    let path = temp("resources");
    let set = |words: &[&str]| config_command(&path, words, false);
    assert_eq!(set(&["set", "resource_profile", "shared-pc"]).code, 0);
    assert_eq!(set(&["set", "max_job_memory", "1g"]).code, 0);
    assert_eq!(set(&["set", "max_job_cpus", "0.5"]).code, 0);
    let before = std::fs::read_to_string(&path).unwrap();
    for (key, bad) in [
        ("resource_profile", "gaming"),
        ("max_job_cpus", "lots"),
        ("max_job_memory", "1m"),
        ("min_free_disk", "five"),
    ] {
        let out = set(&["set", key, bad]);
        assert_eq!(out.code, EXIT_INVALID, "{key}={bad}");
        assert!(out.json["error"].as_str().unwrap().contains(key));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(set(&["get", "max_job_memory"]).text, "1g");
    let keys = set(&["keys"]).text;
    for key in ["resource_profile", "max_job_cpus", "min_free_memory"] {
        assert!(keys.contains(key), "{key}");
    }
    let settings = Settings::from_json_map(&config::read_json(&path).unwrap()).unwrap();
    assert_eq!(settings.max_job_memory, Some(1 << 30));
    assert_eq!(set(&["unset", "max_job_memory"]).code, 0);

    // The doctor's line: fine, short of memory, short of disk, too many slots.
    const GIB: u64 = 1 << 30;
    let mut settings = settings;
    // The shared-pc defaults, and where they came from.
    let profile = Some(crate::resources::MemoryDefault::Profile);
    settings.max_job_memory = Some(3 * GIB / 2);
    settings.min_free_memory = 3 * GIB / 2;
    settings.min_free_disk = 5 * GIB;
    settings.max_job_memory_default = profile;
    settings.min_free_memory_default = profile;
    let free = |memory, disk| crate::resources::Free {
        memory: Some(memory),
        disk: Some(disk),
    };
    let fine = resources_check(&settings, Some(8 * GIB), free(4 * GIB, 50 * GIB));
    assert!(fine.ok, "{}", fine.detail);
    assert!(fine.detail.starts_with(
            "profile shared-pc; per job: cpu 0.5, memory 1.5 GiB (default of the profile shared-pc); a new job needs free memory 1.5 GiB (default of the profile shared-pc), free disk 5.0 GiB; free now: memory 4.0 GiB, disk 50.0 GiB"
        ));
    let low = resources_check(&settings, Some(8 * GIB), free(GIB, 50 * GIB));
    assert!(!low.ok && low.soft);
    assert!(low
        .detail
        .starts_with("low on memory: 1.0 GiB free, 1.5 GiB needed"));
    assert!(low.hint().contains("min_free_memory"));
    let full = resources_check(&settings, Some(8 * GIB), free(4 * GIB, GIB));
    assert!(full.detail.starts_with("low on disk"));
    assert!(full.hint().contains("docker image prune"));
    settings.max_slots = 3;
    let many = resources_check(&settings, Some(4 * GIB), free(4 * GIB, 50 * GIB));
    assert!(!many.ok && many.soft);
    assert!(
        many.hint().contains("config set max_slots 2 --apply"),
        "{}",
        many.hint()
    );
    // A soft line never makes the doctor exit 1.
    assert!(report(&[many]).1);

    // A server: 75 slots of 1.5 GiB against 128 GiB less the 8 it keeps.
    settings.shared_pc = false;
    settings.server = true;
    settings.max_job_memory = Some(3 * GIB / 2);
    settings.min_free_memory = 8 * GIB;
    settings.max_slots = 75;
    let fits = resources_check(&settings, Some(128 * GIB), free(100 * GIB, 500 * GIB));
    assert!(fits.ok, "{}", fits.detail);
    // Under twice min_free_disk (5 GiB): still taking jobs, but near.
    let near = resources_check(&settings, Some(128 * GIB), free(100 * GIB, 9 * GIB));
    assert!(!near.ok && near.soft);
    assert_eq!(near.code(), "DISK_NEAR_MINIMUM");
    assert!(near
        .detail
        .starts_with("disk free 9.0 GiB is near min_free_disk 5.0 GiB"));
    settings.max_slots = 90;
    let over = resources_check(&settings, Some(128 * GIB), free(100 * GIB, 500 * GIB));
    assert!(!over.ok && over.soft);
    assert!(
        over.detail.contains("commits to its jobs"),
        "{}",
        over.detail
    );
    assert!(
        over.hint().contains("config set max_slots 80 --apply"),
        "{}",
        over.hint()
    );
}

#[test]
fn a_server_says_which_cgroup_version_limits_its_jobs() {
    let dir = temp("cgroup");
    let file = dir.with_file_name("cgroup.controllers");
    std::fs::write(&file, "cpuset cpu io memory pids\n").unwrap();
    assert!(cgroup_check(&file).ok);
    std::fs::write(&file, "cpuset io pids\n").unwrap();
    assert_eq!(cgroup_check(&file).code(), "CGROUP_V1");
    let gone = cgroup_check(&dir.with_file_name("not-there"));
    assert!(!gone.ok && gone.soft);
    assert_eq!(gone.code(), "CGROUP_V1");
}

#[test]
fn status_shows_the_limits_and_why_the_worker_waits() {
    let path = temp("status-limits").with_file_name("status.json");
    let now = 1_700_000_000;
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "state": "idle", "slots_total": 1, "slots_used": 0,
            "updated_at": crate::status::unix_to_iso(now),
            "waiting_for": "low on memory: 512 MiB free, 2.0 GiB needed",
            "limits": {"profile": "shared-pc", "max_job_cpus": 1.0,
                "max_job_memory_bytes": 2147483648u64,
                "min_free_memory_bytes": 2147483648u64, "min_free_disk_bytes": 0},
        }))
        .unwrap(),
    )
    .unwrap();
    let out = status_out(&path, now);
    assert_eq!(out.code, 0);
    assert!(out
        .text
        .contains("limits: profile shared-pc; per job: cpu 1, memory 2.0 GiB"));
    assert!(out.text.contains("waiting_for: low on memory"));
    assert_eq!(out.json["limits"]["max_job_cpus"], 1.0);
}

#[test]
fn status_says_in_one_screen_what_status_json_holds() {
    let more = status_more(&json!({
        "paused_until": "2026-11-19T03:00:00Z",
        "lending": {
            "lend_hours": "mon-fri 19-07",
            "clock": "wed 18:30, UTC-03:00",
            "hold": {"code": "BATTERY_LOW", "detail": "on its battery at 52%"},
            "battery_percent": 52,
            "clock_skew_secs": 35,
        },
        "memory": {"short_of": "pc", "to_free_bytes": 1610612736u64, "waited_today_secs": 720},
        "cleanup": {"at": "2026-11-19T01:00:00Z", "images": 2, "freed_bytes": 1610612736u64},
    }));
    assert_eq!(
        more,
        "paused until: 2026-11-19T03:00:00Z\n\
             lend_hours: mon-fri 19-07 (now wed 18:30, UTC-03:00)\n\
             not lending now: BATTERY_LOW (on its battery at 52%)\n\
             on the battery: 52%\n\
             clock: WSL2 is 35 s off Windows\n\
             memory: free about 1.5 GiB (pc)\n\
             waited for memory today: 12 min\n\
             last cleanup: 2026-11-19T01:00:00Z, 2 images removed, 1.5 GiB freed\n"
    );
    // Nothing to say: nothing added.
    assert_eq!(
        status_more(&json!({"lending": {}, "memory": {}, "cleanup": null})),
        ""
    );
}

#[test]
fn every_check_has_a_stable_code_and_the_old_fields_stay() {
    let checks = vec![
        check("docker", true, "answers"),
        check("docker", false, "no socket").coded("DOCKER_UNAVAILABLE"),
        soft("wsl-limits", false, "above"),
        check("service", false, "down"),
        // A code is kept only on a check that is not ok.
        check("config", true, "fine").coded("CONFIG_INVALID"),
    ];
    let json = checks_json(&checks);
    let codes: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        vec![
            "DOCKER_OK",
            "DOCKER_UNAVAILABLE",
            "WSL_LIMITS_WARNING",
            "SERVICE_FAILED",
            "CONFIG_OK"
        ]
    );
    // What a consumer written before the codes reads is unchanged.
    assert_eq!(
        json[1],
        json!({"name": "docker", "code": "DOCKER_UNAVAILABLE", "status": "fail",
                   "detail": "no socket",
                   "fix": crate::hints::hint_in("DOCKER_UNAVAILABLE", crate::hints::Lang::En),
                   "hint": crate::hints::hint_in("DOCKER_UNAVAILABLE", crate::hints::Lang::En)})
    );
    // A line that is fine has no hint; one that is not always has one.
    assert!(json[0]["hint"].is_null());
    for line in json.as_array().unwrap() {
        assert_eq!(line["hint"].is_string(), line["status"] != "ok", "{line}");
    }
    // A hint that came from another process, in its language, is kept.
    let mut inner = json.clone();
    inner[1]["hint"] = "Inicie o Docker.".into();
    assert_eq!(
        checks_json(&checks_from_json(&inner))[1]["hint"],
        "Inicie o Docker."
    );
    // The Windows doctor carries the inner doctor's codes through.
    let back = checks_from_json(&json);
    assert_eq!(back[1].code(), "DOCKER_UNAVAILABLE");
    assert_eq!(checks_json(&back), json);
    // The report names the failing codes, the build and the certificate state.
    let config = json!({"certificate_enabled": true, "token": "***"});
    let status = json!({"poll_error": "poll returned 500", "limits": {"profile": "shared-pc",
            "max_job_cpus": 1.0, "max_job_memory_bytes": 1073741824u64,
            "min_free_memory_bytes": 0, "min_free_disk_bytes": 0}});
    let text = diagnostic_report(
        "linux x86_64",
        &checks,
        Some(&config),
        Some(&status),
        &["hunter2hunter2".to_string()],
        &["WARN poll: hunter2hunter2 refused".to_string()],
    );
    assert!(text.contains("codes: DOCKER_UNAVAILABLE, WSL_LIMITS_WARNING, SERVICE_FAILED"));
    assert!(text.contains("build: ") && text.contains("api v1"));
    assert!(text.contains("limits: profile shared-pc"));
    assert!(text.contains("poll_error: poll returned 500"));
    assert!(text.contains("certificate passthrough: ON"));
    assert!(text.contains("recent warnings and errors:\nWARN poll: *** refused"));
    assert!(!text.contains("hunter2"));
}

#[test]
fn flags_are_split_from_words() {
    let args: Vec<String> = ["set", "--json", "worker_name", "--", "--odd"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let parsed = split_args(&args).unwrap();
    assert!(parsed.json && !parsed.apply);
    assert_eq!(parsed.words, ["set", "worker_name", "--odd"]);
    assert!(split_args(&["--nope".to_string()]).is_err());
    assert!(usage().contains("config set KEY VALUE"));
    assert!(usage().contains("Exit codes"));
}
