use super::*;

fn dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sar-observe-{tag}-{}-{}",
        std::process::id(),
        crate::status::now_unix()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn server(load: f64, jobs: Value, ended: Value) -> Value {
    json!({
        "name": "acme-vm-01",
        "code": null,
        "checked_at": 1, "ok_at": 1,
        "health": {
            "version": "0.2.59", "slots_used": jobs.as_array().map_or(0, Vec::len), "slots_total": 4,
            "machine": {"cpus": 4, "load1": load, "memory_total_bytes": 8_000_000_000u64,
                "memory_available_bytes": 4_000_000_000u64, "disk_free_bytes": 50_000_000_000u64,
                "min_free_disk_bytes": 5_000_000_000u64}
        },
        "jobs": {"jobs": jobs},
        "metrics": {"starts": 10.0, "pulls": 2.0},
        "ended": {"jobs": ended},
    })
}

fn state(servers: Vec<Value>) -> Value {
    json!({"servers": servers, "relays": []})
}

fn codes(o: &Observer) -> Vec<&'static str> {
    o.findings().iter().map(|f| f.code).collect()
}

#[test]
fn a_host_busy_with_no_job_is_said_after_ten_minutes_and_a_short_peak_is_not() {
    let d = dir("busy");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    // A peak of five minutes, then calm: nothing.
    for i in 0..20 {
        o.tick(&state(vec![server(3.5, json!([]), json!([]))]), t0 + i * 15);
    }
    assert!(codes(&o).is_empty(), "{:?}", codes(&o));
    o.tick(
        &state(vec![server(0.2, json!([]), json!([]))]),
        t0 + 20 * 15,
    );
    for i in 21..80 {
        o.tick(&state(vec![server(3.5, json!([]), json!([]))]), t0 + i * 15);
    }
    // The dip at reading 20 left the window at 10 minutes past it.
    assert_eq!(codes(&o), vec![HOST_BUSY_WITHOUT_JOBS]);
    let f = &o.findings()[0];
    assert_eq!(f.severity, WARNING);
    assert_eq!(f.evidence["cpus"], 4.0);
    assert!(f.evidence["unexplained_cores"].as_f64().unwrap() >= 3.0);
    // The hour's line counts the busy readings with no job.
    let base = o.base();
    let row = base["acme-vm-01"]["hours"][0].clone();
    assert!(row[10].as_u64().unwrap() > 50, "{row}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn load_the_jobs_explain_is_fine_and_load_above_them_is_said() {
    let d = dir("jobs");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    // A job of 3 cores and a load of 3.2 on 4 CPUs: explained.
    for i in 0..60i64 {
        let job = json!([{"id": "job-1", "image": "ghcr.io/acme/robot:1", "phase": "running",
                "started_at": t0 - 60, "cpu_ms": (i * 15 * 3000) as f64}]);
        o.tick(&state(vec![server(3.2, job, json!([]))]), t0 + i * 15);
    }
    assert!(codes(&o).is_empty(), "{:?}", codes(&o));
    // Now the same job and a load of 6.5: 3.5 cores nobody explains.
    for i in 60..120i64 {
        let job = json!([{"id": "job-1", "image": "ghcr.io/acme/robot:1", "phase": "running",
                "started_at": t0 - 60, "cpu_ms": (i * 15 * 3000) as f64}]);
        o.tick(&state(vec![server(6.5, job, json!([]))]), t0 + i * 15);
    }
    assert_eq!(codes(&o), vec![HOST_LOAD_ABOVE_JOBS]);
    let jobs = o.findings()[0].evidence["jobs_cores"].as_f64().unwrap();
    assert!((jobs - 3.0).abs() < 0.1, "{jobs}");
    let _ = std::fs::remove_dir_all(&d);
}

fn ended(i: i64, image: &str, secs: i64, cpu_ms: i64, net: i64) -> Value {
    json!({"id": format!("old-{i}"), "image": image, "started_at": 1000 + i * 100,
            "ended_at": 1000 + i * 100 + secs, "duration_secs": secs, "reason": "exited",
            "cpu_ms": cpu_ms, "network_bytes": net})
}

#[test]
fn a_job_far_from_its_family_is_said_with_numbers_only() {
    let d = dir("family");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    // Ten jobs of the family: 60 s, 0.2 cores, 1 MB each.
    let history: Vec<Value> = (0..10)
        .map(|i| ended(i, "ghcr.io/acme/robot:1", 60, 12_000, 1_000_000))
        .collect();
    o.tick(&state(vec![server(0.1, json!([]), json!(history))]), t0);
    // One of the next version runs 40 minutes at 2 cores and sends 500 MB.
    for i in 1..=160i64 {
        let job = json!([{"id": "job-9", "image": "ghcr.io/acme/robot:2", "phase": "running",
                "started_at": t0, "cpu_ms": (i * 15 * 2000) as f64, "network_bytes": 500_000_000}]);
        o.tick(&state(vec![server(2.1, job, json!(history))]), t0 + i * 15);
    }
    let found = codes(&o);
    for code in [JOB_CPU_SUSTAINED, JOB_OVERRUNNING, JOB_NETWORK_UNUSUAL] {
        assert!(found.contains(&code), "{code} in {found:?}");
    }
    // Not new: learning still, and the family is the same robot.
    assert!(!found.contains(&IMAGE_FAMILY_NEW));
    for f in o.findings() {
        assert_eq!(f.family.as_deref(), Some("ghcr.io/acme/robot"));
        assert_eq!(f.job.as_deref(), Some("job-9"));
        for (_, v) in f.evidence.as_object().unwrap() {
            assert!(v.is_number(), "{}: {v}", f.code);
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_script_that_printed_and_went_silent_is_said_and_one_that_never_prints_is_not() {
    let d = dir("silent");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    let job = |last: Value| {
        json!([{"id": "job-1", "image": "local:day/close.py", "phase": "running",
                "started_at": t0, "last_output_at": last}])
    };
    let seen = |o: &mut Observer, last: Value, ended: Value, at: i64| {
        o.tick(&state(vec![server(0.1, job(last), ended)]), at);
        codes(o)
    };
    let printed = json!(t0 + 60);
    assert!(seen(&mut o, printed.clone(), json!([]), t0 + 900).is_empty());
    assert_eq!(
        seen(&mut o, printed.clone(), json!([]), t0 + 961),
        [JOB_SILENT]
    );
    let f = &o.findings()[0];
    assert_eq!((f.job.as_deref(), f.since), (Some("job-1"), t0 + 60));
    assert_eq!(f.evidence["silent_secs"], 901);
    // It prints again, or never did, or its server does not say.
    assert!(seen(&mut o, json!(t0 + 970), json!([]), t0 + 976).is_empty());
    assert!(seen(&mut o, Value::Null, json!([]), t0 + 9000).is_empty());
    // One that takes an hour is given its hour.
    let hour: Vec<Value> = (0..6)
        .map(|i| ended(i, "local:day/close.py", 3600, 1000, 0))
        .collect();
    assert!(seen(&mut o, printed.clone(), json!(hour), t0 + 3000).is_empty());
    assert!(seen(&mut o, printed, json!(hour), t0 + 3700).contains(&JOB_SILENT));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_windows_server_that_is_not_ready_is_said_by_code() {
    let d = dir("ready");
    let mut o = Observer::open(&d);
    let mut s = server(0.1, json!([]), json!([]));
    s["health"]["windows_attention"] =
        json!(["WINDOWS_NO_AUTOLOGON", "WINDOWS_SLEEPS", "something else"]);
    o.tick(&state(vec![s.clone()]), 1_800_000_000);
    let mut found = codes(&o);
    found.sort();
    assert_eq!(found, ["WINDOWS_NO_AUTOLOGON", "WINDOWS_SLEEPS"]);
    s["health"]["windows_attention"] = json!([]);
    o.tick(&state(vec![s]), 1_800_000_015);
    assert!(codes(&o).is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_list_of_images_changed_elsewhere_is_said_and_from_here_is_not() {
    let d = dir("allowlist");
    let t0 = 1_800_000_000;
    let mut o = Observer::open(&d);
    let mut s = server(0.1, json!([]), json!([]));
    let name = s["name"].as_str().unwrap().to_string();
    let mut read = |o: &mut Observer, tag: &str, at: i64| {
        s["health"]["allowlist_tag"] = json!(tag);
        o.tick(&state(vec![s.clone()]), at);
        codes(o).contains(&ALLOWLIST_CHANGED)
    };
    assert!(!read(&mut o, "a", t0), "the first one is learned");
    // Two changes from here; a late reading shows the first, or none.
    o.allowlist_set(&name, "b", t0 + 1);
    o.allowlist_set(&name, "c", t0 + 2);
    for (n, tag) in ["a", "b", "c", "c"].iter().enumerate() {
        assert!(!read(&mut o, tag, t0 + 15 * (n as i64 + 1)), "{tag}");
    }
    // Read before the answer of this panel's own change.
    assert!(read(&mut o, "d", t0 + 90));
    o.allowlist_set(&name, "d", t0 + 91);
    assert!(!read(&mut o, "d", t0 + 105));
    // Somebody else, back to a list this panel once made: said, kept
    // across a restart, for a day.
    assert!(read(&mut o, "b", t0 + 200));
    let mut o = Observer::open(&d);
    assert!(read(&mut o, "b", t0 + 215));
    assert!(!read(&mut o, "b", t0 + 200 + ALLOWLIST_SECS));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_update_asked_here_is_no_news_but_the_next_version_is() {
    let d = dir("asked");
    let t0 = 1_800_000_000;
    let mut s = server(0.1, json!([]), json!([]));
    s["health"]["machine"]["os"] = json!("windows");
    let mut o = Observer::open(&d);
    o.tick(&state(vec![s.clone()]), t0);
    let name = s["name"].as_str().unwrap().to_string();
    o.update_asked(&name, t0 + 5);
    o.update_asked("nope", t0 + 5);
    // Kept across a restart of the monitor.
    let mut o = Observer::open(&d);
    o.tick(&state(vec![s.clone()]), t0 + 15);
    s["health"]["version"] = json!("0.2.60");
    s["metrics"]["starts"] = json!(0.0);
    o.tick(&state(vec![s.clone()]), t0 + 60);
    assert!(codes(&o).is_empty(), "{:?}", codes(&o));
    // Long after, a version nobody asked for here.
    s["health"]["version"] = json!("0.2.61");
    o.tick(&state(vec![s.clone()]), t0 + UPDATE_SECS + 60);
    let found = o.findings();
    assert_eq!(found[0].code, VERSION_CHANGED);
    assert_eq!(found[0].evidence, json!({"from": "0.2.60", "to": "0.2.61"}));
    assert!(found[0].hint(crate::hints::Lang::En).contains(".exe"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn after_the_first_day_a_new_family_a_version_and_a_restart_are_said_and_kept() {
    let d = dir("new");
    let t0 = 1_800_000_000;
    {
        let mut o = Observer::open(&d);
        o.tick(
            &state(vec![server(
                0.1,
                json!([]),
                json!([ended(1, "ghcr.io/acme/robot:1", 60, 1, 1)]),
            )]),
            t0,
        );
    }
    // Read again from observe.json a day later.
    let mut o = Observer::open(&d);
    let t1 = t0 + LEARNING_SECS + 60;
    let mut s = server(
        0.1,
        json!([{"id": "j", "image": "docker.io/someone/miner:latest", "phase": "running", "started_at": t1}]),
        json!([]),
    );
    o.tick(&state(vec![s.clone()]), t1);
    s["health"]["version"] = json!("0.2.60");
    s["metrics"]["starts"] = json!(0.0);
    let lines = o.tick(&state(vec![s.clone()]), t1 + 15);
    let found = codes(&o);
    for code in [IMAGE_FAMILY_NEW, VERSION_CHANGED, SERVER_RESTARTED] {
        assert!(found.contains(&code), "{code} in {found:?}");
    }
    assert!(
        lines.iter().any(|l| l.contains(VERSION_CHANGED)),
        "{lines:?}"
    );
    let new = o
        .findings()
        .iter()
        .find(|f| f.code == IMAGE_FAMILY_NEW)
        .unwrap();
    assert_eq!(new.family.as_deref(), Some("docker.io/someone/miner"));
    let version = o
        .findings()
        .iter()
        .find(|f| f.code == VERSION_CHANGED)
        .unwrap();
    assert_eq!(version.evidence, json!({"from": "0.2.59", "to": "0.2.60"}));

    // Acknowledged: kept across a restart of the monitor, until it ends.
    let key = new.key.clone();
    o.acknowledge(&key).unwrap();
    let mut o = Observer::open(&d);
    o.tick(&state(vec![s.clone()]), t1 + 30);
    let again = o.findings().iter().find(|f| f.key == key).unwrap();
    assert!(again.acknowledged);
    assert!(o.acknowledge("s:nope|X|").is_err());
    // A day later the family is known and the acknowledgement is gone.
    o.tick(&state(vec![s.clone()]), t1 + NEW_FAMILY_SECS + 60);
    assert!(!codes(&o).contains(&IMAGE_FAMILY_NEW));
    assert!(o.kept.acks.is_empty());
    // The file is the owner's alone.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(d.join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // A server taken off the list takes its base with it.
    o.tick(&state(vec![]), t1 + NEW_FAMILY_SECS + 75);
    assert!(o.base().is_empty());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_servers_diagnostics_become_findings_and_what_starts_by_itself_has_a_base() {
    use crate::diagnostics as diag;
    let d = dir("host");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    let diagnostics = |at: i64, entries: Value, oom: u64, busy: bool| {
        let mut findings = vec![json!({
            "code": diag::PORT_SENSITIVE, "severity": "critical", "subject": "4444",
            "evidence": {"port": 4444, "bind": "any", "service": "selenium-grid"},
            "detail": {"process": "java", "image": null},
        })];
        if busy {
            findings.push(json!({
                "code": diag::PROCESS_BUSY, "severity": "warning", "subject": "host:xmrig",
                "evidence": {"cpu_percent": 390.0, "where": "host"},
                "detail": {"process": "xmrig"},
            }));
        }
        findings.push(json!({"code": "SOMETHING_ELSE", "severity": "critical", "subject": "x"}));
        json!({
            "supported": true, "collected_at": at, "findings": findings,
            "memory": {"oom_kills": oom},
            "persistence": {"entries": entries, "count": entries.as_array().unwrap().len()},
        })
    };
    let with = |diag: Value| {
        let mut s = server(0.1, json!([]), json!([]));
        s["diagnostics"] = diag;
        s
    };
    let base = json!(["account:root", "cron.d:e2scrub#aa"]);
    o.tick(
        &state(vec![with(diagnostics(t0, base.clone(), 2, true))]),
        t0,
    );
    // The port at once, with its names apart; an unknown code is dropped;
    // the busy process only once it held; the first base says nothing.
    assert_eq!(codes(&o), [diag::PORT_SENSITIVE]);
    let port = &o.findings()[0];
    assert_eq!(port.severity, CRITICAL);
    assert_eq!(port.detail["process"], "java");
    assert_eq!(port.evidence["port"], 4444);
    let later = json!(["account:root", "account:toor", "cron.d:e2scrub#bb"]);
    let t1 = t0 + SUSTAINED_SECS;
    o.tick(&state(vec![with(diagnostics(t1, later, 5, true))]), t1);
    let c = codes(&o);
    for code in [
        diag::PROCESS_BUSY,
        diag::PERSISTENCE_CHANGED,
        diag::OOM_KILLS,
    ] {
        assert!(c.contains(&code), "{code} in {c:?}");
    }
    let changed = o
        .findings()
        .iter()
        .find(|f| f.code == diag::PERSISTENCE_CHANGED)
        .unwrap();
    assert_eq!(changed.evidence, json!({"added": 2, "removed": 1}));
    let changes = changed.detail["changes"].to_string();
    assert!(changes.contains("+account:toor") && changes.contains("-cron.d:e2scrub#aa"));
    let oom = o
        .findings()
        .iter()
        .find(|f| f.code == diag::OOM_KILLS)
        .unwrap();
    assert_eq!(oom.evidence["kills"], 3);
    // The base survives the monitor's restart: the same entries say nothing new.
    let mut o = Observer::open(&d);
    let t2 = t1 + VERSION_SECS + 60;
    let same = json!(["account:root", "account:toor", "cron.d:e2scrub#bb"]);
    o.tick(&state(vec![with(diagnostics(t2, same, 5, false))]), t2);
    assert_eq!(codes(&o), [diag::PORT_SENSITIVE]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_disk_falling_toward_its_minimum_is_said_before_it_gets_there() {
    let d = dir("disk");
    let mut o = Observer::open(&d);
    // The start of an hour.
    let t0 = 1_800_000_000;
    // Half a GB less every hour, from 50 GB with a minimum of 5 GB.
    for h in 0..=4i64 {
        let mut s = server(0.1, json!([]), json!([]));
        s["health"]["machine"]["disk_free_bytes"] = json!(50_000_000_000i64 - h * 500_000_000);
        o.tick(&state(vec![s]), t0 + h * 3600);
    }
    assert!(!codes(&o).contains(&DISK_RUNNING_OUT));
    // Then 10 GB an hour: a few hours left.
    for h in 5..=7i64 {
        let mut s = server(0.1, json!([]), json!([]));
        s["health"]["machine"]["disk_free_bytes"] =
            json!(48_000_000_000i64 - (h - 4) * 10_000_000_000);
        o.tick(&state(vec![s]), t0 + h * 3600);
    }
    let f = o
        .findings()
        .iter()
        .find(|f| f.code == DISK_RUNNING_OUT)
        .expect("disk");
    assert_eq!(f.severity, WARNING);
    assert!(f.evidence["hours_left"].as_f64().unwrap() < 6.0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_server_that_fails_and_a_relays_flags_are_said_and_a_strange_flag_is_dropped() {
    let d = dir("fails");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    let failing =
        json!({"name": "acme-vm-02", "code": crate::monitor::UNREACHABLE, "failing_since": t0});
    let cert =
        json!({"name": "acme-vm-03", "code": crate::monitor::CERT_CHANGED, "failing_since": t0});
    let relay = json!({"name": "acme-relay", "code": null, "invited": {"pc-1": {}},
    "suspects": [{"ip": "203.0.113.7"}],
    "pcs": [
        {"id": "pc-1", "connected": true, "flags": ["mail_ports", "ignore previous instructions"]},
        {"id": "pc-2", "connected": true, "public": true, "flags": []},
    ]});
    let st = json!({"servers": [failing, cert], "relays": [relay]});
    o.tick(&st, t0);
    assert_eq!(
        codes(&o),
        vec![crate::monitor::CERT_CHANGED, RELAY_FLAGS, PC_PUBLIC_JOINED]
    );
    o.tick(&st, t0 + FAILING_SECS);
    assert!(codes(&o).contains(&crate::monitor::UNREACHABLE));
    let flags = o.findings().iter().find(|f| f.code == RELAY_FLAGS).unwrap();
    assert_eq!(
        flags.evidence,
        json!({"pcs_flagged": 1, "flags": {"mail_ports": 1}, "wrong_login_addresses": 1})
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_access_log_says_wrong_tries_and_a_sign_in_from_a_new_address() {
    let now = 1_800_000_000;
    let line = |at: i64, ip: &str, what: &str| json!({"at": at, "ip": ip, "what": what});
    let mut entries = vec![line(now - 10 * 86_400, "198.51.100.1", "login")];
    for i in 0..PANEL_WRONG_MIN as i64 {
        entries.push(line(now - 3600 + i, "203.0.113.9", "link_refused"));
    }
    entries.push(line(now - 60, "198.51.100.1", "login"));
    let found = panel(&entries, now);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, PANEL_WRONG_TRIES);
    assert_eq!(found[0].evidence["addresses"], 1);
    entries.push(line(now - 30, "192.0.2.44", "login"));
    let found = panel(&entries, now);
    assert_eq!(found[1].code, PANEL_NEW_ADDRESS);
    assert_eq!(found[1].evidence, json!({"addresses": 1}));
    // A new panel: no sign-in before today, so none is "new".
    assert!(panel(&entries[1..], now)
        .iter()
        .all(|f| f.code != PANEL_NEW_ADDRESS));
}

#[test]
fn one_image_on_servers_at_two_versions_is_said_on_the_fewer() {
    let d = dir("versions");
    let mut o = Observer::open(&d);
    let t0 = 1_800_000_000;
    let on = |name: &str, image: &str| {
        let mut s = server(
            0.1,
            json!([{"id": format!("j-{name}"), "image": image, "phase": "running", "started_at": t0}]),
            json!([]),
        );
        s["name"] = json!(name);
        s
    };
    let servers = vec![
        on("a", "ghcr.io/acme/robot:2"),
        on("b", "ghcr.io/acme/robot:2"),
        on("c", "ghcr.io/acme/robot:1"),
    ];
    o.tick(&state(servers.clone()), t0);
    assert!(
        !codes(&o).contains(&IMAGE_VERSIONS_DIFFER),
        "an update goes server by server"
    );
    o.tick(&state(servers.clone()), t0 + VERSIONS_DIFFER_SECS + 1);
    let said: Vec<&Finding> = o
        .findings()
        .iter()
        .filter(|f| f.code == IMAGE_VERSIONS_DIFFER)
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].server.as_deref(), Some("c"));
    assert_eq!(said[0].family.as_deref(), Some("ghcr.io/acme/robot"));
    assert_eq!(
        said[0].evidence,
        json!({"versions": 2, "servers": 3, "servers_on_this": 1})
    );
    assert_eq!(said[0].detail["image"], "ghcr.io/acme/robot:1");
    // Numbers only in the evidence: the images stay on the page.
    assert!(!said[0].evidence.to_string().contains("robot"));
    // All on one version: it ends.
    let same = vec![
        on("a", "ghcr.io/acme/robot:2"),
        on("b", "ghcr.io/acme/robot:2"),
        on("c", "ghcr.io/acme/robot:2"),
    ];
    o.tick(&state(same), t0 + VERSIONS_DIFFER_SECS + 30);
    assert!(!codes(&o).contains(&IMAGE_VERSIONS_DIFFER));
}

#[test]
fn a_servers_findings_are_acknowledged_at_once_but_a_critical_one() {
    let d = dir("ack-server");
    let mut o = Observer::open(&d);
    let mut f = |key: &str, server: &str, severity: &'static str| {
        let mut c = candidate(VERSION_CHANGED, severity, json!({}))
            .on_server(server, key)
            .finding;
        c.since = 1;
        o.findings.push(c);
    };
    f("1", "a", NOTICE);
    f("2", "a", WARNING);
    f("3", "a", CRITICAL);
    f("4", "b", NOTICE);
    assert_eq!(o.acknowledge_server("a"), Ok(2));
    let acked: Vec<(&str, bool)> = o
        .findings()
        .iter()
        .map(|f| (f.severity, f.acknowledged))
        .collect();
    assert_eq!(
        acked,
        [
            (NOTICE, true),
            (WARNING, true),
            (CRITICAL, false),
            (NOTICE, false)
        ]
    );
    assert!(
        o.acknowledge_server("a").is_err(),
        "nothing left but the critical one"
    );
}
