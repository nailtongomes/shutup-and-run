//! The monitor's tests.

#[test]
fn partial_readings_preserve_samples_but_do_not_count_stale_tasks() {
    let mut s = Seen::default();
    let answer = |valid: bool| Answer {
        health: json!({"repeats":1,"slots_total":4,"slots_used":6,"slots_free":0}),
        jobs: json!({"jobs":[]}),
        metrics: Metrics::default(),
        ended: Some(valid.then(|| json!({"jobs":[]}))),
        ended_mark: String::new(),
        repeats: valid.then(|| json!({"repeats":[{"id":"a","stats":{"consecutive_failures":3}}]})),
        diagnostics: Some(valid.then(|| json!({"supported":true}))),
    };
    s.apply(Ok(answer(true)), 10);
    s.apply(Ok(answer(false)), 25);
    assert!(s.ended_failed && s.repeats_failed && s.diagnostics_failed);
    assert_eq!(
        (s.ended_at, s.repeats_at, s.diagnostics_at),
        (Some(10), Some(10), Some(10))
    );
    assert!(s.ended.is_some() && s.repeats.is_some() && s.diagnostics.is_some());
    let report = automation::summary(&json!({"now":25,"servers":[s]}));
    assert_eq!(report["data_quality"]["repeat_lists_missing"], 1);
    assert_eq!(report["capacity"]["overcommitted_servers"], 1);
    assert_eq!(report["automations"]["failing"], 0);
    s.apply(Ok(answer(true)), 40);
    assert!(!s.ended_failed && !s.repeats_failed && !s.diagnostics_failed);
    assert_eq!(
        automation::summary(&json!({"now":40,"servers":[s]}))["automations"]["failing"],
        1
    );
}

#[test]
fn report_work_counts_what_the_fleet_lists_show() {
    let now = 10_000;
    let ended = |n: usize, at: i64, bad: bool| -> Vec<Value> {
        (0..n)
                .map(|i| json!({"id":format!("e{i}"),"job_key":format!("k{i}"),"image":"alpine","reason":"exited",
                    "exit_code": i64::from(bad && i % 2 == 0),"oom_killed":false,"ended_at":at,"env":{"A":"private-value"}}))
                .collect()
    };
    let busy = json!({"name":"busy","display_name":"Busy one","health":{},"code":null,"stale":false,
            "jobs":{"jobs":[{"id":"j1","image":"alpine","label":"Robot","started_at":now - 600,"command":["private-arg"]},
                {"id":"j2","image":"alpine","started_at":now - 60}]},
            "ended":{"jobs":ended(100, now - 300, true)}});
    let calm_ended = [
        ended(1, now - 100, true),
        ended(3, now - 4000, true),
        vec![json!({"id":"c","reason":"launcher_kill","exit_code":137,"ended_at":now - 10})],
    ]
    .concat();
    let calm = json!({"name":"calm","health":{},"code":null,"stale":false,"jobs":{"jobs":[]},
            "ended":{"jobs":calm_ended}});
    let down = json!({"name":"down","health":null,"code":"MONITOR_UNREACHABLE","jobs":{"jobs":[{"id":"x"}]}});
    let state = json!({"now":now,"servers":[busy,calm,down],"observe":{"findings":[
            {"server":"busy","job":"j2","severity":"warning","code":"OBSERVE_JOB_CPU_SUSTAINED","acknowledged":false},
            {"server":"busy","job":"j1","severity":"notice","code":"OBSERVE_JOB_OVERRUNNING","acknowledged":false}]}});
    let work = automation::work(&state);
    let mut report = automation::summary(&state);
    report["work"] = work.clone();
    crate::contract::check_value_schema("monitor-report.schema.json", &report);
    assert_eq!(
        (work["running"].clone(), work["servers_left_out"].clone()),
        (json!(2), json!(1))
    );
    // The marked first, a notice not marked, then the longest.
    assert_eq!(work["jobs"][0]["id"], "j2");
    assert_eq!(
        work["jobs"][0]["flags"],
        json!(["OBSERVE_JOB_CPU_SUSTAINED"])
    );
    assert_eq!(work["jobs"][1]["flags"], json!([]));
    assert_eq!(work["jobs"][1]["running_secs"], 600);
    // 50 of busy's 100 within the hour failed: a minimum; calm's one in the hour, not the cancel.
    assert_eq!(work["failed_last_hour"], 51);
    assert_eq!(work["failed_partial"], true);
    assert_eq!(work["servers"][0]["failed_partial"], true);
    assert_eq!(work["servers"][1]["failed_last_hour"], 1);
    assert_eq!(work["servers"][1]["failed_partial"], false);
    let text = work.to_string();
    assert!(!text.contains("private-value") && !text.contains("private-arg"));
}

use super::*;
use crate::launcher::Launcher;
use crate::mock::MockRuntime;
use crate::runtime::Runtime;
use axum::body::Body;
use http_body_util::BodyExt;
use tower::ServiceExt;

const FP: &str = "ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89:ab:cd:ef:01:23:45:67:89";
pub(crate) const TOKEN: &str = "test-token-value-ok";

pub(crate) fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "shutup-and-run-monitor-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn server(name: &str, url: &str, token: &str) -> Server {
    Server {
        name: name.to_string(),
        display_name: String::new(),
        url: url.to_string(),
        token: token.to_string(),
        fingerprint: FP.to_string(),
        labels: Vec::new(),
    }
}

#[test]
fn an_address_is_the_origin_and_plain_http_only_to_this_pc() {
    assert_eq!(
        origin("https://203.0.113.10:8787").unwrap(),
        "https://203.0.113.10:8787"
    );
    assert_eq!(
        origin(" https://203.0.113.10:8787/ ").unwrap(),
        "https://203.0.113.10:8787"
    );
    assert_eq!(
        origin("https://server.example").unwrap(),
        "https://server.example:443"
    );
    assert_eq!(
        origin("http://127.0.0.1:8787").unwrap(),
        "http://127.0.0.1:8787"
    );
    assert_eq!(origin("http://[::1]:9").unwrap(), "http://[::1]:9");
    for bad in [
        "http://203.0.113.10:8787",
        "https://203.0.113.10:8787/v1/jobs",
        "https://203.0.113.10:8787/?token=x",
        "https://user:pass@203.0.113.10:8787",
        "ftp://203.0.113.10",
        "203.0.113.10:8787",
    ] {
        assert!(origin(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_fingerprint_is_read_in_every_spelling_the_install_and_openssl_print() {
    let want = FP.to_ascii_uppercase();
    assert_eq!(normalize_fingerprint(FP).unwrap(), want);
    assert_eq!(normalize_fingerprint(&FP.replace(':', "")).unwrap(), want);
    assert_eq!(
        normalize_fingerprint(&format!("sha256 Fingerprint={want}")).unwrap(),
        want
    );
    assert!(normalize_fingerprint("AB:CD").is_none());
    assert!(normalize_fingerprint(&FP.replace('a', "z")).is_none());
    assert_eq!(
        crate::cert::fingerprint_der(b"x").len(),
        want.len(),
        "the same shape as a server's"
    );
}

#[test]
fn a_server_is_checked_and_an_error_never_repeats_the_token() {
    let ok = server(" eveo 1 ", "https://203.0.113.10:8787/", TOKEN)
        .checked()
        .unwrap();
    assert_eq!(ok.name, "eveo 1");
    assert_eq!(ok.fingerprint, FP.to_ascii_uppercase());
    let mut no_pin = server("a", "https://203.0.113.10:8787", TOKEN);
    no_pin.fingerprint.clear();
    assert!(no_pin.checked().is_err());
    let tunnel = server("t", "http://127.0.0.1:8787", TOKEN)
        .checked()
        .unwrap();
    assert_eq!(tunnel.fingerprint, "");
    let short = server("a", "https://203.0.113.10:8787", "short-secret");
    let err = short.checked().unwrap_err();
    assert!(!err.contains("short-secret"), "{err}");
    assert!(server("<script>", "https://203.0.113.10:8787", TOKEN)
        .checked()
        .is_err());
    assert!(!format!("{:?}", server("a", "https://x:1", TOKEN)).contains(TOKEN));
}

/// What `monitor on` reads after the start, to say the new version runs.
#[tokio::test]
async fn monitor_on_reads_the_version_that_answers_on_its_port() {
    let dir = temp_dir("version");
    let monitor = Monitor::open(&dir, None).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(
            listener,
            router(monitor).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let got = tokio::task::spawn_blocking(move || running_version(port))
        .await
        .unwrap();
    assert_eq!(got.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = free.local_addr().unwrap().port();
    drop(free);
    let got = tokio::task::spawn_blocking(move || running_version(nobody))
        .await
        .unwrap();
    assert_eq!(got, None);
    // Only a monitor's command line, never the worker's or this command.
    let pattern = PROCESS;
    assert!(pattern.starts_with(r"\smonitor"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_server_shared_with_its_client_carries_that_server_alone_sealed() {
    let dir = temp_dir("share");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let secret = "fictitious-value-0123456789";
    let other_token = "other-client-token-0123456789";
    monitor
        .change(|book| {
            book.servers
                .push(server("client-a", "http://127.0.0.1:9", TOKEN).checked()?);
            book.servers
                .push(server("client-b", "http://127.0.0.2:9", other_token).checked()?);
            book.kv.insert("INTERNET_B".into(), secret.into());
            for (name, on) in [("a-nightly", "client-a"), ("b-nightly", "client-b")] {
                book.templates.push(Template {
                    required_env: BTreeMap::new(),
                    name: name.into(),
                    request: json!({"image": "alpine"}),
                    count: 1,
                    server: Some(on.into()),
                    servers: vec![],
                    overlap: false,
                    note: None,
                });
            }
            Ok(())
        })
        .unwrap();
    let ask = |body: Value| local("POST", "/api/export", Some(body));
    // Always sealed, and only a server this monitor has.
    assert_eq!(
        answer(&app, ask(json!({"server": "client-a"}))).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        answer(
            &app,
            ask(json!({"server": "nobody", "password": "a long password"}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let password = "the client's password";
    let (status, file) = answer(
        &app,
        ask(json!({"server": "client-a", "password": password, "page": {"monitor.lang": "pt"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{file}");
    assert_eq!(file["share"], json!(true));
    for clear in [TOKEN, other_token, secret, "client-a", "a-nightly"] {
        assert!(
            !file.to_string().contains(clear),
            "{clear} is sealed: {file}"
        );
    }

    // The client's monitor, with a server of its own: merged, it keeps it.
    let client = Monitor::open(&temp_dir("share-client"), None).unwrap();
    client
        .change(|book| {
            book.servers
                .push(server("mine", "http://127.0.0.1:8", TOKEN).checked()?);
            Ok(())
        })
        .unwrap();
    let (status, plan) = answer(
        &router(client.clone()),
        local(
            "POST",
            "/api/import",
            Some(json!({"file": file, "password": password})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (
            plan["changes"]["servers"].clone(),
            plan["changes"]["values"]["add"].clone(),
            plan["changes"]["templates"]["add"].clone(),
            plan["page"].clone(),
        ),
        (
            json!({"add": ["client-a"], "replace": [], "remove": []}),
            json!([]),
            json!(["a-nightly"]),
            json!({}),
        )
    );
    let book = client.book.lock().unwrap().clone();
    let names: Vec<&str> = book.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["mine", "client-a"]);
    assert_eq!(book.servers[1].token, TOKEN);
    assert!(book.kv.is_empty() && book.relays.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_snapshot_sealed_with_a_password_restores_the_whole_monitor_elsewhere() {
    let dir = temp_dir("snapshot");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let secret = "fictitious-value-0123456789";
    monitor
        .change(|book| {
            book.servers
                .push(server("s1", "http://127.0.0.1:9", TOKEN).checked()?);
            book.kv.insert("API_TOKEN".into(), secret.into());
            book.templates.push(Template {
                required_env: BTreeMap::new(),
                name: "nightly".into(),
                request: json!({"image": "alpine", "job_key": "n-{i}"}),
                count: 2,
                server: Some("s1".into()),
                servers: vec![],
                overlap: false,
                note: None,
            });
            Ok(())
        })
        .unwrap();

    let password = "correct horse battery";
    let short = json!({"password": "short"});
    assert_eq!(
        answer(&app, local("POST", "/api/export", Some(short)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let ask = json!({"password": password, "page": {"monitor.lang": "pt", "evil": "x"}});
    let (status, file) = answer(&app, local("POST", "/api/export", Some(ask))).await;
    assert_eq!(status, StatusCode::OK);
    let text = file.to_string();
    for clear in [TOKEN, secret, "API_TOKEN", "nightly", "127.0.0.1"] {
        assert!(!text.contains(clear), "{clear} is sealed: {text}");
    }
    assert_eq!(file["snapshot"], SNAPSHOT);

    // A new PC with a server of its own.
    let other_dir = temp_dir("snapshot-restore");
    let other = Monitor::open(&other_dir, None).unwrap();
    let other_app = router(other.clone());
    other
        .change(|book| {
            book.servers
                .push(server("old", "http://127.0.0.1:8", TOKEN).checked()?);
            Ok(())
        })
        .unwrap();
    let restore = |password: &str, replace: bool, preview: bool| {
        local(
            "POST",
            "/api/import",
            Some(
                json!({"file": file, "password": password, "replace": replace, "preview": preview}),
            ),
        )
    };
    let (status, body) = answer(&other_app, restore("", true, true)).await;
    assert_eq!(
        (status, body["needs_password"].clone()),
        (StatusCode::BAD_REQUEST, json!(true))
    );
    let (status, body) = answer(&other_app, restore("wrong password", true, true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.to_string().contains("wrong password\""), "{body}");
    let (status, plan) = answer(&other_app, restore(password, true, true)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (
            plan["changes"]["servers"].clone(),
            plan["changes"]["values"]["add"].clone(),
            plan["page"].clone(),
            plan["sealed"].clone(),
        ),
        (
            json!({"add": ["s1"], "replace": [], "remove": ["old"]}),
            json!(["API_TOKEN"]),
            json!({"monitor.lang": "pt"}),
            json!(true),
        )
    );
    assert!(!plan.to_string().contains(secret), "never a value: {plan}");
    assert!(other.server("s1").is_none(), "a preview changes nothing");

    let (status, _) = answer(&other_app, restore(password, true, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *other.book.lock().unwrap(),
        *monitor.book.lock().unwrap(),
        "a mirror"
    );
    assert_eq!(
        read_book(&other_dir).unwrap(),
        *monitor.book.lock().unwrap()
    );

    // In the clear, merged: what is there stays.
    let (_, plain) = answer(&app, local("POST", "/api/export", None)).await;
    assert_eq!(plain["servers"][0]["token"], TOKEN);
    let third = Monitor::open(&temp_dir("snapshot-merge"), None).unwrap();
    third
        .change(|book| {
            book.servers
                .push(server("old", "http://127.0.0.1:8", TOKEN).checked()?);
            Ok(())
        })
        .unwrap();
    let merge = json!({"file": plain});
    let (status, _) = answer(
        &router(third.clone()),
        local("POST", "/api/import", Some(merge)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(third.server("old").is_some() && third.server("s1").is_some());
    // An export of 0.2.39: the list alone, no mark.
    let older =
        json!({"file": {"servers": [{"name": "s9", "url": "http://127.0.0.1:7", "token": TOKEN}]}});
    let (status, _) = answer(
        &router(third.clone()),
        local("POST", "/api/import", Some(older)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(third.server("s9").is_some());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other_dir);
}

#[tokio::test]
async fn a_pc_of_the_public_invitation_is_approved_suspended_and_suspended_again_after_a_restart() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let relay_token = "relay-token-for-a-test";
    let secret = "a-public-pc-made-this-0123";
    let agents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = agents.local_addr().unwrap().to_string();
    tokio::spawn(crate::relay::accept_agents(
        crate::relay::Relay::serving(1, Some(relay_token.to_string()), Vec::new(), true),
        agents,
    ));
    let dir = temp_dir("public");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "prod", "address": address, "token": relay_token});
    assert_eq!(
        answer(&app, local("POST", "/api/relays", Some(add)))
            .await
            .0,
        StatusCode::OK
    );

    // The public line: the relay's address only, no token.
    let (status, public) = answer(
        &app,
        local("POST", "/api/relays/public", Some(json!({"relay": "prod"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(public["join"], format!("sar://{address}"));
    assert!(!public.to_string().contains(relay_token), "{public}");
    let found = crate::internet::parse_join(public["join"].as_str().unwrap()).unwrap();
    assert_eq!((found.login, found.token), (None, None));

    // A PC joins with it: no token, its own password.
    let mut pc = tokio::net::TcpStream::connect(&address).await.unwrap();
    pc.write_all(format!("SAR2 pub-1 {secret} v=0.2.44\n").as_bytes())
        .await
        .unwrap();
    let mut ok = String::new();
    tokio::io::BufReader::new(&mut pc)
        .read_line(&mut ok)
        .await
        .unwrap();
    assert!(ok.starts_with("OK"), "{ok}");
    monitor.poll_all().await;
    let state = monitor.state(crate::hints::Lang::En);
    assert_eq!(state["relays"][0]["pcs"][0]["public"], true, "{state}");

    // Approve: its password goes to Values; the page never has it.
    let form = json!({"relay": "prod", "id": "pub-1"});
    let (status, approved) = answer(
        &app,
        local("POST", "/api/relays/approve", Some(form.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["value"], "INTERNET_PUB_1");
    assert!(!approved.to_string().contains(secret));
    {
        let book = monitor.book.lock().unwrap();
        assert_eq!(
            book.kv.get("INTERNET_PUB_1").map(String::as_str),
            Some(secret)
        );
        assert_eq!(
            book.relays[0].pcs.get("pub-1").map(String::as_str),
            Some("INTERNET_PUB_1")
        );
    }
    monitor.poll_all().await;
    assert!(!monitor
        .state(crate::hints::Lang::En)
        .to_string()
        .contains(secret));

    // Suspend: kept here and on the relay.
    let (status, done) = answer(
        &app,
        local("POST", "/api/relays/suspend", Some(form.clone())),
    )
    .await;
    assert_eq!(
        (status, done["applied"].clone()),
        (StatusCode::OK, json!(true)),
        "{done}"
    );
    monitor.poll_all().await;
    assert_eq!(
        monitor.state(crate::hints::Lang::En)["relays"][0]["pcs"][0]["suspended"],
        true
    );
    // The relay forgets it (as after a restart): the next read sends it again.
    let relay = monitor.book.lock().unwrap().relays[0].clone();
    ask_relay(&relay, reqwest::Method::POST, "/pcs/pub-1/resume")
        .await
        .unwrap();
    monitor.poll_all().await;
    let pcs = ask_relay(&relay, reqwest::Method::GET, "/pcs")
        .await
        .unwrap();
    assert_eq!(pcs["pcs"][0]["suspended"], true, "{pcs}");
    // Released here: released there, and not sent again.
    let (status, _) = answer(&app, local("POST", "/api/relays/resume", Some(form))).await;
    assert_eq!(status, StatusCode::OK);
    monitor.poll_all().await;
    assert_eq!(
        monitor.state(crate::hints::Lang::En)["relays"][0]["pcs"][0]["suspended"],
        false
    );
    assert!(monitor.book.lock().unwrap().relays[0].suspended.is_empty());
    drop(pc);
}

#[tokio::test]
async fn a_relay_of_tls_is_read_over_https_and_invites_with_sars_and_the_pcs_token() {
    let dir = temp_dir("relay-tls");
    let Some((cert, key)) = crate::tls::tests::make_cert(&dir, "relay", "relay.test", 30) else {
        return;
    };
    let server = crate::tls::Server::open(&cert, &key).unwrap();
    let pin = server.fingerprint();
    let (join, admin) = ("pcs-token-for-a-test", "operator-token-for-a-test");
    let agents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = agents.local_addr().unwrap().to_string();
    tokio::spawn(crate::relay::accept_agents(
        crate::relay::Relay::secured(
            crate::relay::Relay::serving(1, Some(join.to_string()), Vec::new(), true),
            Some(admin.to_string()),
            Some(server),
        ),
        agents,
    ));
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = |form: Value| local("POST", "/api/relays", Some(form));
    for (form, why) in [
        (
            json!({"name": "tls", "address": address, "token": admin, "tls": true}),
            "two tokens",
        ),
        (
            json!({"name": "tls", "address": address, "token": admin, "tls": true, "join_token": admin}),
            "must differ",
        ),
        (
            json!({"name": "tls", "address": address, "token": admin, "fingerprint": pin}),
            "relay of TLS",
        ),
    ] {
        let (status, body) = answer(&app, add(form)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.to_string().contains(why), "{body}");
        assert!(!body.to_string().contains(admin), "{body}");
    }
    let (status, body) = answer(
        &app,
        add(
            json!({"name": "tls", "address": address, "token": admin, "tls": true,
                       "join_token": join, "fingerprint": pin.replace(':', "")}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The private invitation: sars://, the PCs' token, the pin.
    let (status, invited) = answer(
        &app,
        local(
            "POST",
            "/api/relays/invite",
            Some(json!({"relay": "tls", "id": "vm-1"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{invited}");
    let line = invited["join"].as_str().unwrap();
    assert!(line.starts_with("sars://vm-1:"), "{line}");
    assert!(!line.contains(admin), "{line}");
    let found = crate::internet::parse_join(line).unwrap();
    assert!(found.tls);
    assert_eq!(found.pin.as_deref(), Some(pin.as_str()));
    assert_eq!(found.token.as_deref(), Some(join));
    let secret = found.login.unwrap().1;
    assert_eq!(
        invited["lines"]["container"],
        format!("EGRESS_PROXY_URL=https://vm-1:{secret}@127.0.0.1:8080")
    );
    let (_, public) = answer(
        &app,
        local("POST", "/api/relays/public", Some(json!({"relay": "tls"}))),
    )
    .await;
    let public = public["join"].as_str().unwrap();
    assert_eq!(
        public,
        format!("sars://{address}?pin={}", pin.replace(':', ""))
    );

    // A server through this relay (0.2.50): on the list at once, its
    // line with the servers' token (never the operator's or the PCs'),
    // and reached at the relay's route over the pinned certificate.
    let (status, made) = answer(
        &app,
        local(
            "POST",
            "/api/relays/server",
            Some(json!({"relay": "tls", "id": "vm-3", "allowlist": "ghcr.io/example/worker"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let linux = made["lines"]["linux"].as_str().unwrap();
    assert!(!linux.contains(admin) && !linux.contains(join), "{linux}");
    assert!(
        linux.contains("SHUTUP_AND_RUN_ALLOWLIST='ghcr.io/example/worker'"),
        "{linux}"
    );
    let reach = crate::reach::parse(made["lines"]["reach"].as_str().unwrap()).unwrap();
    assert!(linux.contains(made["lines"]["reach"].as_str().unwrap()));
    assert_eq!(reach.url(), format!("https://{address}/s/vm-3"));
    // The token of this server only (0.3.1), never the one any id takes.
    assert!(
        linux.contains(&crate::relay::server_token(admin, "vm-3")),
        "{linux}"
    );
    assert!(
        !linux.contains(&crate::relay::servers_token(admin)),
        "{linux}"
    );
    let added = monitor.book.lock().unwrap().servers[0].clone();
    assert_eq!(added.url, format!("https://{address}/s/vm-3"));
    assert_eq!(added.fingerprint, pin);
    assert!(linux.contains(&format!("SHUTUP_AND_RUN_API_TOKEN='{}'", added.token)));
    let (status, again) = answer(
        &app,
        local(
            "POST",
            "/api/relays/server",
            Some(json!({"relay": "tls", "id": "vm-3"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    // A Windows one (0.3.12): PowerShell's line, addresses of scripts in
    // its allowlist and nothing that could leave a quote.
    let windows = |id: &str, allowlist: &str, desktop: bool| {
        local(
            "POST",
            "/api/relays/server",
            Some(json!({"relay": "tls", "id": id, "allowlist": allowlist,
                            "windows": true, "desktop": desktop})),
        )
    };
    for bad in [
        "ghcr.io/example/worker",
        "https://scripts.example.com/rpa/';calc;'",
    ] {
        let (status, refused) = answer(&app, windows("win-1", bad, true)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    }
    let (status, made) = answer(
        &app,
        windows("win-1", "https://scripts.example.com/rpa/", true),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert!(made["lines"]["linux"].is_null(), "{made}");
    let line = made["lines"]["windows"].as_str().unwrap();
    let reach_of = made["lines"]["reach"].as_str().unwrap();
    for part in [
        "$env:SHUTUP_AND_RUN_PROFILE = 'server'; ",
        "$env:SHUTUP_AND_RUN_ALLOWLIST = 'https://scripts.example.com/rpa/'; ",
        "$env:SHUTUP_AND_RUN_DESKTOP = '1'; ",
        &format!("$env:SHUTUP_AND_RUN_REACH = '{reach_of}'; "),
    ] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert!(line.ends_with("/install.ps1 | iex"), "{line}");
    assert!(!line.contains(admin) && !line.contains(join), "{line}");
    // The folder of its own scripts (0.3.16), nothing that leaves the quote.
    let folder = |id: &str, scripts: &str| {
        local(
            "POST",
            "/api/relays/server",
            Some(json!({"relay": "tls", "id": id, "windows": true, "scripts": scripts})),
        )
    };
    for bad in [
        "C:/x'; calc; '",
        "C:/x\u{2019}; calc",
        "/robos",
        "C:/",
        "C:/a/../b",
    ] {
        let (status, refused) = answer(&app, folder("win-3", bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    }
    let (status, own) = answer(&app, folder("win-3", "c:/robôs/meus scripts/")).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    let line = own["lines"]["windows"].as_str().unwrap();
    let set = r"$env:SHUTUP_AND_RUN_LOCAL_SCRIPTS = 'c:\robôs\meus scripts'; ";
    assert!(line.contains(set), "{line}");
    let (_, plain) = answer(&app, windows("win-2", "", false)).await;
    let line = plain["lines"]["windows"].as_str().unwrap();
    assert!(
        !line.contains("DESKTOP") && !line.contains("ALLOWLIST") && !line.contains("LOCAL_SCRIPTS"),
        "{line}"
    );
    monitor.book.lock().unwrap().servers.truncate(1);
    let api = axum::Router::new().route("/health", axum::routing::get(|| async { "up" }));
    crate::reach::spawn(reach, api);
    let seen = Arc::new(Mutex::new(None));
    let through = client(&added.url, &added.fingerprint, seen).unwrap();
    let mut said = String::new();
    for _ in 0..100 {
        if let Ok(answer) = through.get(format!("{}/health", added.url)).send().await {
            said = answer.text().await.unwrap_or_default();
            if said == "up" {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(said, "up");
    let first = monitor.book.lock().unwrap().relays[0].clone();
    let relay_list = ask_relay(&first, reqwest::Method::GET, "/pcs")
        .await
        .unwrap();
    assert_eq!(relay_list["servers"][0]["id"], "vm-3", "{relay_list}");

    // Read over https with the operator's token: the list and the
    // certificate; the page never carries either token.
    let relay = monitor.book.lock().unwrap().relays[0].clone();
    let (pcs, _, certificate) = read_relay(&relay).await.unwrap();
    assert!(pcs.as_array().unwrap().is_empty());
    assert!(
        certificate["days_left"].as_i64().unwrap() >= 28,
        "{certificate}"
    );
    let mut wrong = relay.clone();
    wrong.fingerprint = format!("{}CD", "AB:".repeat(31));
    let (code, detail) = read_relay(&wrong).await.unwrap_err();
    assert_eq!(code, RELAY_UNREACHABLE, "{detail}");
    let mut no_pin = relay.clone();
    no_pin.fingerprint.clear();
    assert!(
        read_relay(&no_pin).await.is_err(),
        "a self-signed one is not trusted"
    );
    let mut plain = relay.clone();
    plain.tls = false;
    plain.fingerprint.clear();
    assert!(read_relay(&plain).await.is_err(), "no answer in the clear");
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let text = state.to_string();
    assert!(!text.contains(admin) && !text.contains(join), "{text}");
    assert_eq!(state["relays"][0]["tls"], true);
    assert!(
        state["relays"][0]["certificate"]["days_left"].is_number(),
        "{state}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_relay_lists_its_pcs_and_a_new_pc_gets_one_line_and_its_groups_password() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let relay_token = "relay-token-for-a-test";
    let agents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = agents.local_addr().unwrap().to_string();
    tokio::spawn(crate::relay::accept_agents(
        crate::relay::Relay::new(1, Some(relay_token.to_string())),
        agents,
    ));
    let dir = temp_dir("relays");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let (status, body) = answer(
        &app,
        local(
            "POST",
            "/api/relays",
            Some(json!({"name": "home", "address": address, "token": "short"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.to_string().contains("short"), "{body}");
    let (status, _) = answer(
        &app,
        local(
            "POST",
            "/api/relays",
            Some(json!({"name": "home", "address": address, "token": relay_token})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Two PCs of one group: one password, kept as one value.
    let invite = |id: &str| {
        local(
            "POST",
            "/api/relays/invite",
            Some(json!({"relay": "home", "id": id, "group": "casa"})),
        )
    };
    let (status, first) = answer(&app, invite("vm-1")).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["value"], "INTERNET_CASA");
    assert_eq!(first["reused"], false);
    let join = first["join"].as_str().unwrap();
    let found = crate::internet::parse_join(join).unwrap();
    assert_eq!(found.relay, address);
    assert_eq!(found.token.as_deref(), Some(relay_token));
    let (id, secret) = found.login.unwrap();
    assert_eq!(id, "vm-1");
    // A Windows VM starts at boot and does not wait for a presentation:
    // no one sits at it. A person's PC does.
    let boot = first["lines"]["windows_boot"].as_str().unwrap();
    assert!(
        boot.contains("SHUTUP_AND_RUN_AT_BOOT")
            && boot.contains("SHUTUP_AND_RUN_LEND_ON_PRESENTING")
    );
    assert!(!first["lines"]["windows"]
        .as_str()
        .unwrap()
        .contains("LEND_ON_PRESENTING"));
    // And, for a container this monitor does not push, the proxy's
    // address with that password.
    assert_eq!(
        first["lines"]["container"],
        format!("EGRESS_PROXY_URL=http://vm-1:{secret}@{RELAY_PROXY_DEFAULT}")
    );
    let (_, second) = answer(&app, invite("vm-2")).await;
    assert_eq!(second["reused"], true);
    assert!(second["join"].as_str().unwrap().contains(&secret));
    assert_eq!(
        monitor.book.lock().unwrap().kv.get("INTERNET_CASA"),
        Some(&secret)
    );

    // The env with the real password, on the person's explicit ask: for
    // an orchestrator of the owner's. Only the group's password is in it.
    let env = |ids: Value| {
        local(
            "POST",
            "/api/relays/env",
            Some(json!({"relay": "home", "ids": ids})),
        )
    };
    let (status, real) = answer(&app, env(json!(["vm-2", "vm-1"]))).await;
    assert_eq!(status, StatusCode::OK, "{real}");
    let url = format!("http://vm-2+vm-1:{secret}@{RELAY_PROXY_DEFAULT}");
    assert_eq!(real["env"]["HTTPS_PROXY"], url);
    assert_eq!(real["env"]["HTTP_PROXY"], url);
    assert_eq!(real["env"]["EGRESS_PROXY_URL"], url);
    assert_eq!(real["env"]["PROXY_STATUS_URL"], format!("{url}/status"));
    assert!(!real.to_string().contains(relay_token), "{real}");
    // A PC with no password here, a group of two passwords, nothing
    // ticked, a relay this monitor does not list: refused, by name.
    for ids in [
        json!(["vm-9"]),
        json!(["vm-1", "vm-9"]),
        json!([]),
        json!(["vm-1", "vm-1"]),
    ] {
        let (status, body) = answer(&app, env(ids.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{ids}: {body}");
        assert!(!body.to_string().contains(&secret), "{body}");
    }
    let (status, _) = answer(
        &app,
        local(
            "POST",
            "/api/relays/env",
            Some(json!({"relay": "elsewhere", "ids": ["vm-1"]})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // vm-1 connects; the relay's list says so, and the page never
    // carries the token or the password.
    let mut pc = tokio::net::TcpStream::connect(&address).await.unwrap();
    pc.write_all(format!("{} vm-1 {secret} {relay_token}\n", crate::internet::HELLO).as_bytes())
        .await
        .unwrap();
    let mut greeting = String::new();
    tokio::io::BufReader::new(&mut pc)
        .read_line(&mut greeting)
        .await
        .unwrap();
    assert!(greeting.starts_with("OK"), "{greeting}");
    monitor.poll_all().await;
    let state = monitor.state(crate::hints::Lang::En);
    let relay = &state["relays"][0];
    assert_eq!(relay["code"], Value::Null, "{relay}");
    assert_eq!(relay["pcs"][0]["id"], "vm-1");
    assert_eq!(relay["pcs"][0]["connected"], true);
    assert_eq!(relay["invited"]["vm-2"], "INTERNET_CASA");
    assert_eq!(relay["proxy"], RELAY_PROXY_DEFAULT);
    let text = state.to_string();
    assert!(!text.contains(relay_token) && !text.contains(&secret));
    // Kept in monitor.json: after a restart of the relay, which forgets
    // its PCs, vm-1 is still on the page, as down.
    let first_seen = read_book(&dir).unwrap().relays[0].seen["vm-1"];
    assert!(crate::status::now_unix() - first_seen <= 2);
    assert_eq!(state["relays"][0]["seen"]["vm-1"], first_seen);

    // It drops: when it was last seen connected is written once.
    drop(pc);
    tokio::time::sleep(Duration::from_millis(200)).await;
    monitor.poll_all().await;
    let state = monitor.state(crate::hints::Lang::En);
    assert_eq!(state["relays"][0]["pcs"][0]["connected"], false);
    assert_eq!(read_book(&dir).unwrap().relays[0].seen["vm-1"], first_seen);

    // A wrong token is said, by name.
    let (status, _) = answer(
        &app,
        local(
            "POST",
            "/api/relays",
            Some(json!({"name": "home", "address": address, "token": "not-the-relay-token"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    monitor.poll_all().await;
    let state = monitor.state(crate::hints::Lang::En);
    assert_eq!(state["relays"][0]["code"], RELAY_REFUSED);
    assert_eq!(
        monitor.book.lock().unwrap().relays[0].pcs.len(),
        2,
        "edit keeps the PCs"
    );
    assert!(monitor.book.lock().unwrap().relays[0]
        .seen
        .contains_key("vm-1"));

    // A PC seen and never invited here can be forgotten too.
    monitor
        .change(|book| {
            book.relays[0].seen.insert("by-hand".into(), first_seen);
            Ok(())
        })
        .unwrap();
    let (status, _) = answer(
        &app,
        local(
            "POST",
            "/api/relays/forget",
            Some(json!({"relay": "home", "id": "by-hand"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!read_book(&dir).unwrap().relays[0]
        .seen
        .contains_key("by-hand"));

    let (status, _) = answer(
        &app,
        local(
            "POST",
            "/api/relays/forget",
            Some(json!({"relay": "home", "id": "vm-2"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = answer(
        &app,
        local("POST", "/api/relays/remove", Some(json!({"name": "home"}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(read_book(&dir).unwrap().relays.is_empty());
    assert!(read_book(&dir).unwrap().kv.contains_key("INTERNET_CASA"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_list_is_written_mode_600_and_a_damaged_one_is_not_read_as_empty() {
    let dir = temp_dir("book");
    assert_eq!(read_book(&dir).unwrap(), Book::default());
    let book = Book {
        servers: vec![server("a", "https://203.0.113.10:8787", TOKEN)
            .checked()
            .unwrap()],
        ..Book::default()
    };
    write_book(&dir, &book).unwrap();
    assert_eq!(read_book(&dir).unwrap(), book);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::write(dir.join(FILE), "{\"servers\": [{\"name\": \"a\"}]}").unwrap();
    assert!(read_book(&dir).is_err());
    std::fs::write(dir.join(FILE), "{\"servers\": [], \"extra\": 1}").unwrap();
    assert!(read_book(&dir).is_err());
    // Whole, and not accepted: a newer version's, so it stays as it is.
    assert!(Monitor::open(&dir, None).is_err());
    assert!(dir.join(FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The snapshot's reminder (0.4.8): never on a new monitor, and gone once one
/// is saved.
#[test]
fn an_old_snapshot_is_reminded_and_a_new_monitor_is_let_be() {
    let dir = temp_dir("reminder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(FILE),
        json!({"servers": [{"name": "s1", "url": "https://203.0.113.10:8787",
            "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)}]})
        .to_string(),
    )
    .unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let now = crate::status::now_unix();
    let saved = dir.join("snapshot-saved.json");
    let due = |kept: Value| {
        std::fs::write(&saved, kept.to_string()).unwrap();
        snapshot::reminder(&monitor)["due"] == true
    };
    assert_eq!(
        snapshot::reminder(&monitor),
        json!({"at": null, "due": false})
    );
    assert!(saved.exists());
    assert!(due(json!({"since": now - 16 * 86_400})));
    assert!(due(json!({"at": now - 16 * 86_400})));
    assert!(!due(
        json!({"at": now - 86_400, "since": now - 90 * 86_400})
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A list left in pieces does not keep the monitor from opening (0.4.8).
#[test]
fn a_damaged_list_opens_from_the_newest_copy_and_says_so() {
    let dir = temp_dir("damaged");
    let one = |name: &str| {
        json!({"servers": [{"name": name, "url": "https://203.0.113.10:8787",
            "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)}]})
        .to_string()
    };
    let copies = dir.join(copies::COPIES_DIR);
    std::fs::create_dir_all(&copies).unwrap();
    std::fs::write(copies.join("100-daily.json"), one("older")).unwrap();
    std::fs::write(copies.join("200-daily.json"), one("newer")).unwrap();
    // The newest copy is damaged too: the one before it serves.
    std::fs::write(copies.join("300-daily.json"), "{\"serv").unwrap();
    std::fs::write(dir.join(FILE), "").unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    assert_eq!(monitor.server_names(), ["newer"]);
    assert_eq!(read_book(&dir).unwrap().servers[0].name, "newer");
    assert!(dir.join(format!("{FILE}.bad")).exists());
    let said = monitor.recovered();
    assert_eq!(
        (&said[0]["file"], &said[0]["copy_at"]),
        (&json!(FILE), &json!(200))
    );
    // With no copy it opens empty, and what was there is still kept.
    std::fs::remove_dir_all(&copies).unwrap();
    std::fs::write(dir.join(FILE), "{\"servers\": [{").unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    assert!(monitor.server_names().is_empty());
    assert!(monitor.recovered()[0]["copy_at"].is_null());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 0.4.7: what a person removes or writes over by mistake comes back.
#[tokio::test]
async fn a_change_that_loses_something_leaves_a_copy_that_brings_it_back() {
    let dir = temp_dir("copies");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let ask = |path: &'static str, body: Value| {
        let app = app.clone();
        async move { answer(&app, local("POST", path, Some(body))).await }
    };
    let copies = || {
        let app = app.clone();
        async move {
            let (_, out) = answer(&app, local("GET", "/api/copies", None)).await;
            out["copies"].as_array().unwrap().clone()
        }
    };
    let pin = "ab".repeat(32);
    let add = json!({"name": "s1", "url": "https://203.0.113.10:8787", "token": TOKEN, "fingerprint": pin});
    assert_eq!(ask("/api/servers", add).await.0, StatusCode::OK);
    let kv = |value: &str| json!({"name": "PORTAL", "value": value});
    assert_eq!(ask("/api/kv", kv("fake-first")).await.0, StatusCode::OK);
    assert!(copies().await.is_empty(), "adding loses nothing");
    let whole = monitor.book.lock().unwrap().clone();

    // A value written over, then the server removed: a copy before each.
    assert_eq!(ask("/api/kv", kv("fake-second")).await.0, StatusCode::OK);
    let gone = ask("/api/servers/remove", json!({"name": "s1"})).await;
    assert_eq!(gone.0, StatusCode::OK);
    let all = copies().await;
    assert_eq!(all.len(), 2, "{all:?}");
    let first = &all[1];
    assert_eq!(first["gone"], json!([{"kind": "servers", "name": "s1"}]));
    assert_eq!(
        first["changed"],
        json!([{"kind": "values", "name": "PORTAL"}])
    );
    let said = json!(all).to_string();
    assert!(!said.contains("fake-") && !said.contains(TOKEN), "{said}");
    let folder = dir.join(copies::COPIES_DIR);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        for file in std::fs::read_dir(&folder).unwrap() {
            assert_eq!(mode(&file.unwrap().path()), 0o600);
        }
    }

    // Looked at first, then back: the server with its token, the value.
    let id = first["id"].as_str().unwrap();
    let look = json!({"copy": id, "preview": true});
    let (_, plan) = ask("/api/import", look).await;
    assert_eq!(plan["changes"]["servers"]["add"], json!(["s1"]), "{plan}");
    assert!(monitor.server("s1").is_none());
    let (status, _) = ask("/api/import", json!({"copy": id})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(*monitor.book.lock().unwrap(), whole);
    // The recovery wrote over the second value: it has its own way back.
    assert_eq!(copies().await.len(), 3);

    // An id is one of the list's, never a path.
    std::fs::write(dir.join("1-x.json"), "{}").unwrap();
    for bad in ["../monitor", "../1-x", "", "0-change"] {
        let (status, _) = ask("/api/import", json!({"copy": bad})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }

    // Without a copy, no change.
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, "in the way").unwrap();
    let (status, _) = ask("/api/servers/remove", json!({"name": "s1"})).await;
    assert_ne!(status, StatusCode::OK);
    assert!(monitor.server("s1").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_daily_copy_is_kept_while_the_list_changes_and_old_ones_go() {
    let dir = temp_dir("daily");
    let monitor = Monitor::open(&dir, None).unwrap();
    let folder = dir.join(copies::COPIES_DIR);
    let names = || {
        let mut all: Vec<String> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    };
    let now = crate::status::now_unix();
    monitor.daily_copy(now);
    assert!(names().is_empty(), "nothing to copy yet");
    let put = |value: &str| {
        monitor
            .change(|book| {
                book.kv.insert("A".into(), value.into());
                Ok(())
            })
            .unwrap()
    };
    put("fake-1");
    monitor.daily_copy(now);
    monitor.daily_copy(now + 3_600);
    assert_eq!(names().len(), 1, "one a day");
    monitor.daily_copy(now + 90_000);
    assert_eq!(names().len(), 1, "the same list is not copied again");

    // The newest stays however old; an older one goes after its days.
    let day = 86_400;
    let old = format!("{}-daily.json", now - 40 * day);
    std::fs::copy(folder.join(&names()[0]), folder.join(&old)).unwrap();
    assert_eq!(names()[0], old);
    monitor.daily_copy(now + 90_000);
    assert_eq!(names().len(), 1);
    assert_ne!(names()[0], old);

    // Many changes push out older changes, never the daily copies.
    let daily = names()[0].clone();
    for i in 0..copies::MAX_COPIES + 5 {
        put(&format!("fake-{i}-x"));
    }
    let all = names();
    assert_eq!(all.len(), copies::MAX_COPIES);
    assert!(all.contains(&daily));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_metrics_the_page_shows_are_read_from_the_text() {
    let m = parse_metrics(
        "# HELP x\n\
             shutup_and_run_refusals_total{reason=\"no_slots\"} 34\n\
             shutup_and_run_refusals_total{reason=\"image_not_present\"} 1\n\
             shutup_and_run_jobs_ended{reason=\"exited\"} 12\n\
             shutup_and_run_image_prepared_timestamp_seconds{image=\"alpine:latest\"} 1700000000\n\
             shutup_and_run_image_prepare_failures_total 2\n\
             shutup_and_run_pull_seconds_sum 3.5\n\
             shutup_and_run_pull_seconds_count 2\n\
             shutup_and_run_slots_total 6\n",
    );
    assert_eq!(m.refusals["no_slots"], 34.0);
    assert_eq!(m.refusals.len(), 2);
    assert_eq!(m.ended["exited"], 12.0);
    assert_eq!(m.images["alpine:latest"], 1_700_000_000.0);
    assert_eq!(m.prepare_failures, 2.0);
    assert_eq!((m.pulls, m.pull_secs), (2.0, 3.5));
}

/// A worker's real router on a loopback port, over plain http: the one
/// way the monitor speaks http, and enough to test what it reads.
async fn worker(auth_failures: u32) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
    worker_with(auth_failures, "").await
}

pub(crate) async fn worker_with(
    auth_failures: u32,
    extra: &str,
) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
    worker_as(auth_failures, "none", extra).await
}

async fn worker_as(
    auth_failures: u32,
    profile: &str,
    extra: &str,
) -> (String, Arc<Launcher>, Arc<MockRuntime>) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = temp_dir(&format!("worker-{n}"));
    std::fs::create_dir_all(&dir).unwrap();
    let settings = crate::config::Settings::from_toml_and_env(
        &format!(
            r#"
                token = "{TOKEN}"
                max_slots = 3
                allowlist = ["alpine"]
                history_path = '{}'
                resource_profile = "{profile}"
                auth_failures = {auth_failures}
                {extra}
                "#,
            dir.join("jobs.sqlite").display()
        ),
        &HashMap::new(),
    )
    .unwrap();
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::new(settings, runtime).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = crate::api::router(launcher.clone());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    (url, launcher, mock)
}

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

pub(crate) fn local(method: &str, uri: &str, body: Option<Value>) -> axum::http::Request<Body> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:8789")
        .header("origin", "http://127.0.0.1:8789");
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let mut request = builder
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            9,
        ))));
    request
}

pub(crate) async fn answer(
    app: &Router,
    request: axum::http::Request<Body>,
) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// What a raw request to `host` gets back: the head, and the VNC
/// server's first words when it upgrades.
async fn raw(host: &str, text: &str) -> (String, Option<tokio::net::TcpStream>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    socket.write_all(text.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        seen.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&seen).to_string();
        if read == 0
            || text.contains("RFB 003.008\n")
            || (!text.contains(" 101 ") && text.contains("\r\n\r\n"))
        {
            return (text, Some(socket));
        }
    }
}

#[tokio::test]
async fn it_takes_one_jobs_screen_at_a_time_through_the_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (url, launcher, mock) = worker_with(30, "screen_view = true").await;
    let novnc = crate::api::tests::fake_novnc().await;
    let dir = temp_dir("screen");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let job: Value = http
            .post(format!("{url}/v1/jobs"))
            .bearer_auth(TOKEN)
            .json(&json!({"image": "alpine", "command": ["sleep", "30"]}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        ids.push(job["id"].as_str().unwrap().to_string());
    }
    launcher.settled().await;
    let (with, without) = (ids[0].clone(), ids[1].clone());
    mock.set_screen(&with, novnc).await;

    // Before its listener is up, nothing to open.
    let take = |id: &str| local("POST", "/api/screen", Some(json!({"name": "s1", "id": id})));
    assert_eq!(
        answer(&app, take(&with)).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let port = serve_screen(monitor.clone()).await.unwrap();
    let shost = format!("127.0.0.1:{port}");

    // A job without noVNC: the server's code and its hint.
    let (status, body) = answer(&app, take(&without)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["code"], crate::screen::NOT_AVAILABLE, "{body}");
    assert!(
        body["hint"].as_str().unwrap().contains("USE_NOVNC"),
        "{body}"
    );
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["screen"], Value::Null);
    let (status, _) = answer(&app, take("../drain")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = answer(&app, take(&with)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["url"],
        format!("http://{shost}/vnc.html?autoconnect=1&resize=scale&path=websockify")
    );
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["screen"], json!({"name": "s1", "id": with}));
    assert!(!state.to_string().contains(TOKEN));

    // noVNC's files come from the job, through the server, with the token.
    let (head, _) = raw(
        &shost,
        &format!("GET /app/ui.js?v=1 HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(
        head.starts_with("HTTP/1.1 200") && head.ends_with("novnc /app/ui.js?v=1"),
        "{head}"
    );
    // Never out of the job's screen, spelled any way.
    for path in [
        "/%2e%2e/%2e%2e/%2e%2e/v1/jobs",
        "/..%2F..%2Fv1/jobs",
        "/%2E%2E/health",
    ] {
        let (head, _) = raw(
            &shost,
            &format!("GET {path} HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 400"), "{path}: {head}");
    }
    // Not from the network's name, and a WebSocket only from its own
    // origin: the monitor's page is another.
    let (head, _) = raw(
        &shost,
        "GET /vnc.html HTTP/1.1\r\nHost: 203.0.113.9\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let upgrade = |origin: &str| {
        format!(
            "GET /websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: {origin}\r\n\
                 Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a2V5\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: binary\r\n\r\n"
        )
    };
    let (head, _) = raw(&shost, &upgrade("http://127.0.0.1:8789")).await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    let (head, socket) = raw(&shost, &upgrade(&format!("http://{shost}"))).await;
    assert!(
        head.starts_with("HTTP/1.1 101") && head.ends_with("RFB 003.008\n"),
        "{head}"
    );
    let mut socket = socket.unwrap();
    socket.write_all(b"ping").await.unwrap();
    let mut buffer = [0u8; 16];
    let read = socket.read(&mut buffer).await.unwrap();
    assert_eq!(&buffer[..read], b"ping");

    // Closed on the page: the connection ends, and nothing is shown.
    let (status, _) = answer(&app, local("POST", "/api/screen/close", None)).await;
    assert_eq!(status, StatusCode::OK);
    let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(read, 0, "the joined connection ends");
    let (head, _) = raw(
        &shost,
        &format!("GET /vnc.html HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["screen"], Value::Null);
}

#[tokio::test]
async fn it_reads_a_server_lists_its_jobs_and_cancels_one() {
    let (url, launcher, _mock) = worker(30).await;
    let dir = temp_dir("read");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let job: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{url}/v1/jobs"))
        .bearer_auth(TOKEN)
        .json(&json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "k-1"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    launcher.settled().await;
    monitor.poll_all().await;

    let (status, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(status, StatusCode::OK);
    let s = &state["servers"][0];
    assert_eq!(s["code"], Value::Null, "{s}");
    assert_eq!(s["health"]["slots_total"], 3);
    assert_eq!(s["health"]["slots_used"], 1);
    assert_eq!(s["jobs"]["jobs"][0]["job_key"], "k-1");
    assert_eq!(s["history"].as_array().unwrap().len(), 1);
    assert!(
        !state.to_string().contains(TOKEN),
        "the state never carries a token"
    );
    // Observed from the first reading: a day of learning, a base kept
    // in observe.json, mode 600, without the token.
    assert!(
        state["observe"]["learning_until"]["s1"].as_i64().unwrap() > s["ok_at"].as_i64().unwrap()
    );
    assert!(state["observe"]["findings"].as_array().unwrap().is_empty());
    let kept = std::fs::read_to_string(dir.join(crate::observe::FILE)).unwrap();
    assert!(kept.contains("\"s1\"") && kept.contains("alpine") && !kept.contains(TOKEN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(crate::observe::FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let cancel = json!({"name": "s1", "id": job["id"]});
    let (status, body) = answer(&app, local("POST", "/api/cancel", Some(cancel))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    launcher.settled().await;
    assert_eq!(launcher.slots().await.unwrap().used, 0);
    let bad = json!({"name": "s1", "id": "../drain"});
    assert_eq!(
        answer(&app, local("POST", "/api/cancel", Some(bad)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    let (status, export) = answer(&app, local("POST", "/api/export", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        export["servers"][0]["token"], TOKEN,
        "the export is the backup"
    );
    let other = Monitor::open(&temp_dir("import"), None).unwrap();
    let other_app = router(other.clone());
    let (status, body) = answer(
        &other_app,
        local("POST", "/api/import", Some(json!({"file": export}))),
    )
    .await;
    assert_eq!(
        (status, body["changes"]["servers"]["add"].clone()),
        (StatusCode::OK, json!(["s1"]))
    );
    assert_eq!(other.server("s1").unwrap().token, TOKEN);
    let _ = std::fs::remove_dir_all(&dir);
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

#[tokio::test]
async fn it_pauses_a_server_and_prepares_an_image_after_the_page_asks() {
    let (url, launcher, _mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("drain"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let (_, paused) = answer(
        &app,
        local(
            "POST",
            "/api/drain",
            Some(json!({"name": "s1", "draining": true})),
        ),
    )
    .await;
    assert_eq!(paused["ok"], true, "{paused}");
    assert!(launcher.draining().unwrap());
    let (_, resumed) = answer(
        &app,
        local(
            "POST",
            "/api/drain",
            Some(json!({"name": "s1", "draining": false})),
        ),
    )
    .await;
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert!(!launcher.draining().unwrap());

    let (_, started) = answer(
        &app,
        local(
            "POST",
            "/api/images/pull",
            Some(json!({"name": "s1", "image": "alpine:3.20"})),
        ),
    )
    .await;
    assert_eq!(started["ok"], true, "{started}");
    let (_, state) = answer(
        &app,
        local(
            "POST",
            "/api/images/state",
            Some(json!({"name": "s1", "image": "alpine:3.20"})),
        ),
    )
    .await;
    assert!(state["answer"]["state"].is_string(), "{state}");
    let (_, refused_image) = answer(
        &app,
        local(
            "POST",
            "/api/images/pull",
            Some(json!({"name": "s1", "image": "busybox"})),
        ),
    )
    .await;
    assert_eq!(
        (refused_image["ok"].clone(), refused_image["status"].clone()),
        (json!(false), json!(403)),
        "{refused_image}"
    );
    assert_eq!(
        refused_image["code"],
        Value::Null,
        "an allowlist 403 is not a ban"
    );
}

#[tokio::test]
async fn it_lists_the_jobs_that_ended_and_shows_a_jobs_log() {
    let (url, launcher, mock) = worker(30).await;
    let monitor = Monitor::open(&temp_dir("ended"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let burst =
        json!({"name": "s1", "request": {"image": "alpine", "job_key": "e-{i}"}, "count": 1});
    let (_, pushed) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    let id = pushed["jobs"][0]["id"].as_str().unwrap().to_string();
    launcher.settled().await;
    mock.set_output(&id, "line one\nfictitious output\n").await;

    let (_, live) = answer(
        &app,
        local("POST", "/api/log", Some(json!({"name": "s1", "id": id}))),
    )
    .await;
    assert_eq!(live["ok"], true, "{live}");
    assert!(
        live["answer"]["logs"]
            .as_str()
            .unwrap()
            .contains("fictitious output"),
        "{live}"
    );

    // Asked to run alone (0.4.1): refused while one runs, and not sent.
    let again = |alone: bool| {
        let burst = json!({"name": "s1", "alone": alone, "count": 1,
                           "request": {"image": "Alpine".to_lowercase(), "job_key": "a-{run}"}});
        local("POST", "/api/push", Some(burst))
    };
    let (_, busy) = answer(&app, again(true)).await;
    assert_eq!((&busy["accepted"], &busy["sent"]), (&json!(0), &json!(0)));
    assert_eq!(busy["first_problem"]["reason"], "script_running", "{busy}");
    assert_eq!(busy["first_problem"]["running"], id);
    assert_eq!(launcher.store().running_ids().unwrap().len(), 1);

    mock.stop(&id, 3).await;
    let _ = launcher.job(&id, false).await.unwrap();
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let ended = &state["servers"][0]["ended"]["jobs"];
    assert_eq!(ended[0]["id"], id, "{state}");
    assert_eq!(ended[0]["exit_code"], 3);
    let (_, after) = answer(
        &app,
        local("POST", "/api/log", Some(json!({"name": "s1", "id": id}))),
    )
    .await;
    assert!(
        after["answer"]["logs"]
            .as_str()
            .unwrap()
            .contains("fictitious output"),
        "{after}"
    );
    // A server without a folder of scripts says the next step (0.3.16).
    let (_, scripts) = answer(
        &app,
        local("POST", "/api/scripts", Some(json!({"name": "s1"}))),
    )
    .await;
    assert_eq!(scripts["ok"], false, "{scripts}");
    assert_eq!(scripts["answer"]["code"], "LOCAL_SCRIPTS_OFF");
    let hint = scripts["hint"].as_str().unwrap();
    assert!(hint.contains("config set local_scripts"), "{hint}");
    let bad = json!({"name": "s1", "id": "../metrics"});
    assert_eq!(
        answer(&app, local("POST", "/api/log", Some(bad))).await.0,
        StatusCode::BAD_REQUEST
    );
    // At rest, two asked at once are one job.
    let (one, two) = tokio::join!(answer(&app, again(true)), answer(&app, again(true)));
    let accepted = |a: &Value| a["accepted"].as_u64().unwrap();
    assert_eq!(accepted(&one.1) + accepted(&two.1), 1, "{one:?} {two:?}");
    let second = [&one.1, &two.1]
        .iter()
        .find_map(|a| a["jobs"][0]["id"].as_str().map(String::from))
        .unwrap();
    assert_eq!(launcher.store().running_ids().unwrap(), [second]);
}

#[tokio::test]
async fn a_burst_with_a_wrong_token_sends_one_and_stops_the_server() {
    let (url, launcher, _mock) = worker(2).await;
    let monitor = Monitor::open(&temp_dir("burst-token"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": "not-the-right-token"});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    let burst =
        json!({"name": "s1", "request": {"image": "alpine", "job_key": "k-{i}"}, "count": 20});
    let (_, body) = answer(&app, local("POST", "/api/push", Some(burst.clone()))).await;
    assert_eq!(body["sent"], 1, "{body}");
    assert_eq!(body["first_problem"]["code"], TOKEN_REJECTED);
    let (status, again) = answer(&app, local("POST", "/api/push", Some(burst))).await;
    assert_eq!(
        (status, again["code"].clone()),
        (StatusCode::CONFLICT, json!(TOKEN_REJECTED))
    );
    // Nor the other routes: a live log or the ended list would reach the ban.
    for (path, form) in [
        ("/api/log", json!({"name": "s1", "id": "abc"})),
        ("/api/ended", json!({"name": "s1", "limit": 20})),
        ("/api/cancel", json!({"name": "s1", "id": "abc"})),
    ] {
        assert_eq!(
            answer(&app, local("POST", path, Some(form))).await.0,
            StatusCode::CONFLICT,
            "{path}"
        );
    }
    assert_eq!(
        launcher.ban_until("127.0.0.1").unwrap(),
        None,
        "one failure, no ban"
    );
}

#[tokio::test]
async fn a_wrong_token_stops_the_polling_before_the_server_bans_this_pc() {
    let (url, launcher, _mock) = worker(2).await;
    let monitor = Monitor::open(&temp_dir("token"), None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": url, "token": "not-the-right-token"});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    for _ in 0..3 {
        monitor.poll_all().await;
    }
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let s = &state["servers"][0];
    assert_eq!(s["code"], TOKEN_REJECTED);
    assert_eq!(s["stopped"], true);
    assert!(s["hint"].as_str().unwrap().len() > 10);
    assert_eq!(
        launcher.ban_until("127.0.0.1").unwrap(),
        None,
        "one failure, no ban"
    );

    // The right token, without typing the rest again: read at once.
    let fix = json!({"name": "s1", "url": url, "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(fix)))
            .await
            .0,
        StatusCode::OK
    );
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    assert_eq!(state["servers"][0]["code"], Value::Null);
    assert_eq!(state["servers"][0]["stopped"], false);

    // The form's one Save takes the name shown too (0.4.2); a save without
    // it keeps the one there is, and none goes back to the server's own.
    for (sent, shown) in [
        (json!(" Office VM "), "Office VM"),
        (Value::Null, "Office VM"),
        (json!(""), ""),
    ] {
        let mut form = json!({"name": "s1", "url": url});
        if !sent.is_null() {
            form["display_name"] = sent;
        }
        let saved = answer(&app, local("POST", "/api/servers", Some(form))).await;
        assert_eq!(saved.0, StatusCode::OK, "{}", saved.1);
        let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
        assert_eq!(state["servers"][0]["display_name"], shown);
    }
    let long = json!({"name": "s1", "url": url, "display_name": "x".repeat(81)});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(long)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_kept_and_said() {
    let monitor = Monitor::open(&temp_dir("down"), None).unwrap();
    let app = router(monitor.clone());
    // A port that was just free.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let add = json!({"name": "down", "url": format!("http://127.0.0.1:{port}"), "token": TOKEN});
    assert_eq!(
        answer(&app, local("POST", "/api/servers", Some(add)))
            .await
            .0,
        StatusCode::OK
    );
    monitor.poll_all().await;
    let (_, state) = answer(&app, local("GET", "/api/state", None)).await;
    let s = &state["servers"][0];
    assert_eq!(s["code"], UNREACHABLE);
    assert_eq!(s["stopped"], false, "it keeps trying");
    assert!(s["failing_since"].is_i64());
}

#[tokio::test]
async fn the_page_answers_only_this_pc_and_a_post_only_from_itself() {
    let monitor = Monitor::open(&temp_dir("guard"), None).unwrap();
    let app = router(monitor);
    let (status, _) = answer(&app, local("GET", "/", None)).await;
    assert_eq!(status, StatusCode::OK);
    let response = app.clone().oneshot(local("GET", "/", None)).await.unwrap();
    let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(csp.contains("connect-src 'self'"), "{csp}");

    let mut remote = local("GET", "/api/state", None);
    remote
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [203, 0, 113, 9],
            9,
        ))));
    assert_eq!(
        app.clone().oneshot(remote).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let mut foreign = local("POST", "/api/export", None);
    foreign
        .headers_mut()
        .insert("origin", HeaderValue::from_static("https://evil.example"));
    assert_eq!(
        app.clone().oneshot(foreign).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for path in ["/docs", "/app.js"].into_iter().chain(ASSETS) {
        assert_eq!(
            answer(&app, local("GET", path, None)).await.0,
            StatusCode::OK,
            "{path}"
        );
    }
    // A file of the page is asked again and not sent again (0.2.62);
    // an answer of the API is never kept.
    for path in ["/app.js", "/secrets.js"].into_iter().chain(ASSETS) {
        let first = app.clone().oneshot(local("GET", path, None)).await.unwrap();
        assert_eq!(first.headers()[header::CACHE_CONTROL], "no-cache", "{path}");
        let tag = first.headers()[header::ETAG].clone();
        let mut again = local("GET", path, None);
        again.headers_mut().insert(header::IF_NONE_MATCH, tag);
        let again = app.clone().oneshot(again).await.unwrap();
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{path}");
    }
    let state = app
        .clone()
        .oneshot(local("GET", "/api/state", None))
        .await
        .unwrap();
    assert_eq!(state.headers()[header::CACHE_CONTROL], "no-store");
}

/// 0.3.13: compressed for who takes it, and the state is not sent again
/// while nothing changed.
#[tokio::test]
async fn answers_are_compressed_and_an_unchanged_state_is_not_sent_again() {
    use http_body_util::BodyExt;
    use std::io::Read;
    for (accepts, taken) in [
        ("gzip, deflate, br", true),
        ("br;q=1.0, gzip;q=0.5", true),
        ("gzip;q=0", false),
        ("gzip; q=0.0, br", false),
        ("br", false),
        ("", false),
    ] {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(accepts));
        assert_eq!(takes_gzip(&h), taken, "{accepts}");
    }
    assert!(!takes_gzip(&HeaderMap::new()));

    let app = router(Monitor::open(&temp_dir("gzip"), None).unwrap());
    let zipped = |path: &str| {
        let mut request = local("GET", path, None);
        request
            .headers_mut()
            .insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        request
    };
    let open = |bytes: &[u8]| {
        let mut text = String::new();
        flate2::read::GzDecoder::new(bytes)
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    let plain = app
        .clone()
        .oneshot(local("GET", "/app.js", None))
        .await
        .unwrap();
    assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
    let packed = app.clone().oneshot(zipped("/app.js")).await.unwrap();
    assert_eq!(packed.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(packed.headers()[header::VARY], "Accept-Encoding");
    assert_ne!(
        packed.headers()[header::ETAG],
        plain.headers()[header::ETAG]
    );
    let tag = packed.headers()[header::ETAG].to_str().unwrap().to_string();
    let body = packed.into_body().collect().await.unwrap().to_bytes();
    let source = include_str!("app.js");
    assert!(body.len() * 3 < source.len(), "{}", body.len());
    assert_eq!(open(&body), source);
    // As a proxy that compresses says it.
    let mut again = zipped("/app.js");
    again.headers_mut().insert(
        header::IF_NONE_MATCH,
        HeaderValue::from_str(&format!("W/{tag}")).unwrap(),
    );
    let again = app.clone().oneshot(again).await.unwrap();
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

    let whole = app
        .clone()
        .oneshot(zipped("/api/state?lang=en"))
        .await
        .unwrap();
    assert_eq!(whole.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(whole.headers()[header::CACHE_CONTROL], "no-store");
    let body = whole.into_body().collect().await.unwrap().to_bytes();
    let whole: Value = serde_json::from_str(&open(&body)).unwrap();
    let (_, plain) = answer(&app, local("GET", "/api/state?lang=en", None)).await;
    assert_eq!(whole["tag"], plain["tag"]);
    assert!(plain["now"].is_i64() && plain["servers"].is_array());
    assert!(plain["operations"]["now"].is_i64());
    // A second later nothing but the clocks changed.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let since = format!(
        "/api/state?lang=en&since={}",
        plain["tag"].as_str().unwrap()
    );
    let (_, same) = answer(&app, local("GET", &since, None)).await;
    assert_eq!(same["same"], true);
    assert!(same["now"].is_i64());
    assert_eq!(same.as_object().unwrap().len(), 3, "{same}");
    // Anything else, and it comes whole again.
    let (_, kept) = answer(
        &app,
        local("POST", "/api/kv", Some(json!({"name": "A", "value": "b"}))),
    )
    .await;
    assert_eq!(kept["ok"], true, "{kept}");
    let (_, whole) = answer(&app, local("GET", &since, None)).await;
    assert_ne!(whole["tag"], plain["tag"]);
    assert!(whole["servers"].is_array());
}

#[test]
fn only_a_server_of_0_2_61_or_later_is_asked_for_its_diagnostics() {
    assert!(has_diagnostics(&json!({"version": "0.2.61"})));
    assert!(has_diagnostics(&json!({"version": "1.0.0"})));
    assert!(!has_diagnostics(&json!({"version": "0.2.60"})));
    assert!(
        !has_diagnostics(&json!({})),
        "before 0.2.58, /health had no version"
    );
}

#[test]
fn a_snapshot_of_a_later_release_is_said_to_be_newer() {
    assert!(newer_than_this("9.9.9"));
    assert!(newer_than_this("v99.0.0"));
    assert!(!newer_than_this(env!("CARGO_PKG_VERSION")));
    assert!(!newer_than_this("0.2.0"));
    assert!(!newer_than_this("not a version"));
}

#[tokio::test]
async fn the_monitor_is_not_a_server_of_its_own() {
    let monitor = Monitor::open(&temp_dir("own"), None).unwrap();
    monitor.own.set("127.0.0.1:18889".parse().unwrap()).unwrap();
    assert!(monitor.is_own("http://127.0.0.1:18889"));
    assert!(monitor.is_own("http://localhost:18889/"));
    assert!(monitor.is_own("http://[::1]:18889"));
    assert!(!monitor.is_own("http://127.0.0.1:8787"));
    assert!(!monitor.is_own("https://203.0.113.10:18889"));
    let app = router(monitor.clone());
    let form = json!({"name": "self", "url": "http://127.0.0.1:18889", "token": TOKEN});
    let (status, refusal) = answer(&app, local("POST", "/api/servers", Some(form))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    assert!(refusal["error"].as_str().unwrap().contains("own address"));
    let file = json!({"file": {"servers": [{"name": "self", "url": "http://127.0.0.1:18889", "token": TOKEN}]}, "preview": true});
    let (status, _) = answer(&app, local("POST", "/api/import", Some(file))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The words that follow `marker` in `text`, each made of `[a-z0-9_]`.
fn words_after<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
    text.match_indices(marker)
        .filter(|(at, _)| {
            // `T.` and `C.` alone, not the end of a longer name.
            !text[..*at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        })
        .map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            let end = rest
                .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(rest.len());
            &rest[..end]
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn same_shape(path: &str, en: &Value, pt: &Value) {
    match (en, pt) {
        (Value::Object(en), Value::Object(pt)) => {
            let a: Vec<_> = en.keys().collect();
            let b: Vec<_> = pt.keys().collect();
            assert_eq!(a, b, "{path}: the same keys in en and pt");
            for (k, v) in en {
                same_shape(&format!("{path}.{k}"), v, &pt[k]);
            }
        }
        (Value::String(en), Value::String(pt)) => assert_eq!(
            en.matches("{}").count(),
            pt.matches("{}").count(),
            "{path}: the same number of {{}} in en and pt"
        ),
        _ => panic!("{path}: en and pt are not the same kind"),
    }
}

/// The secrets page: names and shapes in the list, a value only when
/// asked for by name, each one noted in the log without the value.
#[tokio::test]
async fn secrets_are_listed_by_name_and_shown_one_at_a_time() {
    let dir = temp_dir("secrets");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": "http://127.0.0.1:9", "token": "fake-token-123456789012345678901234"});
    let (status, saved) = answer(&app, local("POST", "/api/servers", Some(add))).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let kv = json!({"name": "PORTAL", "value": "fake-portal-secret \n"});
    answer(&app, local("POST", "/api/kv", Some(kv))).await;
    let (status, list) = answer(&app, local("GET", "/api/secrets", None)).await;
    assert_eq!(status, StatusCode::OK);
    let text = list.to_string();
    assert!(
        !text.contains("fake-token") && !text.contains("fake-portal"),
        "{text}"
    );
    assert_eq!(list["values"][0]["name"], "PORTAL");
    assert_eq!(list["values"][0]["edges"], true);
    assert_eq!(list["servers"][0]["url"], "http://127.0.0.1:9");
    let reveal = |kind: &str, name: &str| {
        local(
            "POST",
            "/api/secrets/reveal",
            Some(json!({"kind": kind, "name": name})),
        )
    };
    let (_, one) = answer(&app, reveal("kv", "PORTAL")).await;
    assert_eq!(one["value"], "fake-portal-secret \n");
    let (_, token) = answer(&app, reveal("server", "s1")).await;
    assert_eq!(token["value"], "fake-token-123456789012345678901234");
    let (_, all) = answer(&app, reveal("all", "")).await;
    assert_eq!(all["value"]["servers"]["s1"]["token"], token["value"]);
    assert_eq!(all["value"]["values"]["PORTAL"], one["value"]);
    // `all` needs no name (#116).
    let bare = local("POST", "/api/secrets/reveal", Some(json!({"kind": "all"})));
    let (status, bare) = answer(&app, bare).await;
    assert_eq!(status, StatusCode::OK, "{bare}");
    assert_eq!(bare["value"], all["value"]);
    assert_eq!(
        answer(&app, reveal("kv", "NOPE")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        answer(&app, reveal("relay", "x")).await.0,
        StatusCode::BAD_REQUEST
    );
    let response = app
        .clone()
        .oneshot(local("GET", "/secrets", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let page = response.into_body().collect().await.unwrap().to_bytes();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("/secrets.js") && !page.contains("fake-"));
}

/// 0.4.7: one name in the header, whichever page is open.
#[test]
fn every_page_of_the_monitor_has_the_same_name_in_its_header() {
    let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/monitor");
    let mut pages = 0;
    for folder in [own.clone(), own.join("web")] {
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|e| e != "html") {
                continue;
            }
            let html = std::fs::read_to_string(&path).unwrap();
            let Some(h1) = html.lines().find(|l| l.contains("<h1")) else {
                continue;
            };
            // A desktop's page is named after its server.
            let named = h1.contains(">ShuR") || h1.contains("id=\"name\"");
            assert!(named, "{}: {h1}", path.display());
            pages += 1;
        }
    }
    assert!(pages >= 10, "{pages}");
}

#[test]
fn every_text_a_page_names_is_in_i18n_json_in_both_languages() {
    let all: Value = serde_json::from_str(include_str!("ui/i18n.json")).unwrap();
    same_shape("", &all["en"], &all["pt"]);
    let pages: [(&str, &[&str]); 9] = [
        ("common", &[include_str!("ui/core.js")]),
        (
            "monitor",
            &[include_str!("app.js"), include_str!("page.html")],
        ),
        (
            "web",
            &[include_str!("web/web.js"), include_str!("web/web.html")],
        ),
        (
            "view",
            &[include_str!("web/view.js"), include_str!("web/view.html")],
        ),
        (
            "login",
            &[include_str!("web/login.js"), include_str!("web/login.html")],
        ),
        (
            "secrets",
            &[include_str!("secrets.js"), include_str!("secrets.html")],
        ),
        (
            "beats",
            &[include_str!("web/beats.js"), include_str!("web/beats.html")],
        ),
        (
            "apps",
            &[include_str!("web/apps.js"), include_str!("web/apps.html")],
        ),
        (
            "desktop",
            &[
                include_str!("web/desktop.js"),
                include_str!("web/desktop.html"),
            ],
        ),
    ];
    for (section, files) in pages {
        let common = all["en"]["common"].as_object().unwrap();
        let own = all["en"][section].as_object().unwrap();
        let mut named = 0;
        for text in files {
            for marker in ["T.", "C.", "data-t=\""] {
                for word in words_after(text, marker) {
                    named += 1;
                    let known =
                        common.contains_key(word) || (marker != "C." && own.contains_key(word));
                    assert!(known, "{section}: {marker}{word} is not in i18n.json");
                }
            }
        }
        assert!(named > 3, "{section}: the scan found the page's texts");
    }
}
#[tokio::test]
async fn twenty_servers_publish_fast_reads_before_a_slow_one_with_bounded_concurrency() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = temp_dir("twenty-bounded");
    let monitor = Monitor::open(&dir, None).unwrap();
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    let mut tasks = Vec::new();
    for n in 0..20 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        monitor.book.lock().unwrap().servers.push(server(
            &format!("s{n}"),
            &format!("http://{}", listener.local_addr().unwrap()),
            TOKEN,
        ));
        let (active, peak, release) = (active.clone(), peak.clone(), release.clone());
        let app = Router::new().fallback(axum::routing::any(move |uri: axum::http::Uri| {
            let (active, peak, release) = (active.clone(), peak.clone(), release.clone());
            async move {
                if uri.path() == "/health" {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    if n == 0 {
                        release.notified().await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    Json(json!({"accepting":true,"repeats":0})).into_response()
                } else if uri.path() == "/metrics" {
                    "".into_response()
                } else {
                    Json(json!({"jobs":[]})).into_response()
                }
            }
        }));
        tasks.push(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }));
    }
    let copied = monitor.clone();
    let polling = tokio::spawn(async move {
        copied.poll_all().await;
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if monitor
                .seen
                .lock()
                .unwrap()
                .values()
                .filter(|s| s.ok_at.is_some())
                .count()
                == 19
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !polling.is_finished(),
        "fast results are visible while slow server still waits"
    );
    assert!((2..=POLL_PARALLEL).contains(&peak.load(Ordering::SeqCst)));
    release.notify_one();
    polling.await.unwrap();
    assert_eq!(
        monitor
            .seen
            .lock()
            .unwrap()
            .values()
            .filter(|s| s.ok_at.is_some())
            .count(),
        20
    );
    assert!(monitor.state(crate::hints::Lang::En)["servers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["stale"] == false));
    monitor.seen.lock().unwrap().get_mut("s0").unwrap().ok_at =
        Some(crate::status::now_unix() - STALE_SECS - 1);
    assert_eq!(
        monitor.state(crate::hints::Lang::En)["servers"][0]["stale"],
        true
    );
    for task in tasks {
        task.abort();
    }
}

#[tokio::test]
async fn monitor_environment_edit_resolves_only_new_values_and_rejects_changed_target() {
    let (url, launcher, _) = worker_as(30, "server", "pull_policy = \"missing\"").await;
    let monitor = Monitor::open(&temp_dir("repeat-edit-proxy"), None).unwrap();
    monitor
        .book
        .lock()
        .unwrap()
        .servers
        .push(server("s1", &url, TOKEN));
    monitor
        .book
        .lock()
        .unwrap()
        .kv
        .insert("KEY".into(), " \r\nsecret=$=ação{i} ".into());
    monitor
        .book
        .lock()
        .unwrap()
        .kv
        .insert("STORED".into(), "kept-secret".into());
    let app = router(monitor.clone());
    let client = reqwest::Client::new();
    let made:Value=client.post(format!("{url}/v1/jobs")).bearer_auth(TOKEN).json(&json!({"image":"alpine","env":{"OLD":"old-secret","KEEP":"kept-secret"},"repeat":{"cron":"* * * * *"}})).send().await.unwrap().json().await.unwrap();
    let id = made["id"].as_str().unwrap();
    let query = json!({"name":"s1","id":id});
    let (status, meta) = answer(
        &app,
        local("POST", "/api/repeats/environment", Some(query.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{meta}");
    assert_eq!(meta["environment"]["names"], json!(["KEEP", "OLD"]));
    // 0.3.11: as it is kept, a stored value by its reference only.
    assert_eq!(
        meta["environment"]["env"],
        json!({"KEEP":"{{kv.STORED}}","OLD":"old-secret"})
    );
    assert!(!meta.to_string().contains("kept-secret"));
    let edit = json!({"name":"s1","id":id,"binding":meta["binding"],"patch":{"revision":0,"edit_id":"proxy-test","set":{"NEW":"{{kv.KEY}}","EMPTY":""},"remove":["OLD"]}});
    let before = launcher.store().repeat(id).unwrap().unwrap();
    let (status, saved) = answer(
        &app,
        local("POST", "/api/repeats/environment/save", Some(edit.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["environment"]["revision"], 1);
    assert!(!saved.to_string().contains("secret"));
    let row = launcher.store().repeat(id).unwrap().unwrap();
    let request: Value = serde_json::from_str(&row.request).unwrap();
    assert_eq!(
        request["env"],
        json!({"KEEP":"kept-secret","NEW":" \r\nsecret=$=ação{i} ","EMPTY":""})
    );
    assert_eq!(row.next_at, before.next_at);
    assert!(!monitor.dir.join(SENT_FILE).exists());
    assert_eq!(
        answer(
            &app,
            local("POST", "/api/repeats/environment/save", Some(edit.clone()))
        )
        .await
        .0,
        StatusCode::OK
    );
    monitor.book.lock().unwrap().servers[0].token = "changed-token-value".into();
    assert_eq!(
        answer(
            &app,
            local("POST", "/api/repeats/environment/save", Some(edit))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        launcher.store().repeat(id).unwrap().unwrap().env_revision,
        1
    );
}
#[tokio::test]
async fn authentication_failure_on_an_optional_read_stops_only_that_machine() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for code in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
        let hits = Arc::new(AtomicUsize::new(0));
        let copies = hits.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(axum::routing::any(move |uri: axum::http::Uri| {
            let hits = copies.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                if uri.path() == "/health" {
                    Json(json!({"repeats":1})).into_response()
                } else if uri.path() == "/metrics" {
                    "".into_response()
                } else if uri.query().is_some_and(|q| q.contains("ended")) {
                    code.into_response()
                } else {
                    Json(json!({"jobs":[]})).into_response()
                }
            }
        }));
        let serving = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let monitor = Monitor::open(&temp_dir(&format!("optional-auth-{code}")), None).unwrap();
        monitor
            .book
            .lock()
            .unwrap()
            .servers
            .push(server("expired", &url, TOKEN));
        monitor.poll_all().await;
        assert!(monitor.seen.lock().unwrap()["expired"].stopped);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "never request repeats after refused history read"
        );
        monitor.poll_all().await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "stopped machines wait for operator retry"
        );
        serving.abort();
    }
}
#[tokio::test]
async fn automation_proxy_checks_binding_validates_portable_files_and_never_launches_imports() {
    let (url, launcher, mock) = worker_as(30, "server", "pull_policy = \"missing\"").await;
    let monitor = Monitor::open(&temp_dir("automation-proxy"), None).unwrap();
    monitor
        .book
        .lock()
        .unwrap()
        .servers
        .push(server("s1", &url, TOKEN));
    let app = router(monitor.clone());
    let request =
        json!({"image":"alpine","env":{"API_KEY":"private-value"},"repeat":{"cron":"* * * * *"}});
    let made: Value = reqwest::Client::new()
        .post(format!("{url}/v1/jobs"))
        .bearer_auth(TOKEN)
        .json(&request)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    monitor.poll_all().await;
    let (status, report) = answer(&app, local("GET", "/api/automations", None)).await;
    assert_eq!(status, StatusCode::OK);
    crate::contract::check_value_schema("monitor-report.schema.json", &report);
    assert_eq!(report["automations"]["scheduled"], 1);
    assert!(!report.to_string().contains("private-value"));
    let path = "/api/automations/manage";
    let mut form = json!({"name":"s1","id":made["id"],"binding":monitor.server_identity("s1")});
    let (_, out) = answer(&app, local("POST", path, Some(form.clone()))).await;
    let mut def = out["data"]["definition"].clone();
    crate::contract::check_value_schema("automation.schema.json", &def);
    assert!(!out.to_string().contains("private-value"));
    let validate = "/api/automations/validate";
    assert_eq!(
        answer(&app, local("POST", validate, Some(def.clone())))
            .await
            .0,
        StatusCode::OK
    );
    def["required_env"] = json!(["A", "A"]);
    assert_eq!(
        answer(&app, local("POST", validate, Some(def))).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(burst_checked(
        &json!({"image":"alpine","metadata":{"client":"{{ kv.KEY }}"}}),
        1
    )
    .is_err());
    form["edit"] = json!({"paused":true,"revision":0});
    assert_eq!(
        answer(&app, local("POST", path, Some(form.clone())))
            .await
            .0,
        StatusCode::OK
    );
    form["binding"] = json!("changed");
    form["edit"] = json!({"paused":false,"revision":1});
    assert_eq!(
        answer(&app, local("POST", path, Some(form))).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        launcher.store().repeats().unwrap()[0].paused_until,
        crate::repeat::NOT_DUE
    );
    assert_eq!(mock.start_count().await, 0);
}

#[test]
fn a_saved_command_keeps_its_note_and_servers_and_an_old_template_reads_as_before() {
    let read = |v: Value| serde_json::from_value::<Template>(v).unwrap().checked();
    let old = json!({"name": "nightly", "request": {"image": "alpine"}, "server": "s1"});
    let old = serde_json::to_value(read(old).unwrap()).unwrap();
    assert!(old.get("note").is_none() && old.get("servers").is_none());
    let command = |servers: Value, note: &str| {
        read(
            json!({"name": "Close the month", "note": note, "servers": servers,
            "request": {"image": "local:finance/close.py", "command": ["--month", "01"]}}),
        )
    };
    let kept = command(json!(["vm-1", "vm-2"]), " by the 5th ").unwrap();
    assert_eq!(kept.note.as_deref(), Some("by the 5th"));
    assert_eq!(kept.servers, ["vm-1", "vm-2"]);
    assert!(command(json!(["../x\n"]), "").is_err());
    assert!(command(json!([]), &"x".repeat(301)).is_err());
}

/// 0.4.1: a file goes through whole, under its own name's encoding, and a
/// refusal is the JSON of any other call, with its next step.
#[tokio::test]
async fn a_file_of_a_server_passes_through_and_a_refusal_says_the_next_step() {
    use axum::extract::Query;
    let body: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
    let given = body.clone();
    let file = move |Query(q): Query<BTreeMap<String, String>>| {
        let given = given.clone();
        async move {
            if q["name"] == "a/ção & 1.csv" {
                return given.into_response();
            }
            let said = json!({"error": "no such file", "code": "OUTPUT_NOT_FOUND"});
            (StatusCode::NOT_FOUND, Json(said)).into_response()
        }
    };
    let app = axum::Router::new().route("/v1/outputs/file", axum::routing::get(file));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let monitor = Monitor::open(&temp_dir("outputs"), None).unwrap();
    let app = router(monitor);
    let add = json!({"name": "s1", "url": url, "token": TOKEN});
    answer(&app, local("POST", "/api/servers", Some(add))).await;
    let ask = |file: &str| {
        let body = json!({"name": "s1", "file": file});
        local("POST", "/api/outputs/file", Some(body))
    };
    let got = app.clone().oneshot(ask("a/ção & 1.csv")).await.unwrap();
    assert_eq!(got.headers()["content-type"], "application/octet-stream");
    assert_eq!(got.headers()["content-disposition"], "attachment");
    let got = axum::body::to_bytes(got.into_body(), 1 << 20)
        .await
        .unwrap();
    assert!(got == body, "{} bytes", got.len());
    let (_, refused) = answer(&app, ask("gone.csv")).await;
    assert_eq!(
        (&refused["ok"], &refused["status"]),
        (&json!(false), &json!(404))
    );
    assert!(refused["hint"].is_string(), "{refused}");
}

/// 0.4.13: readings of a server share a connection, and what changes
/// something never goes on it.
#[tokio::test]
async fn readings_share_a_connection_and_a_change_has_its_own() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                while tcp.read(&mut buffer).await.is_ok_and(|n| n > 0) {
                    let cut = buffer.starts_with(b"GET /cut ");
                    if cut
                        || tcp
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    let dir = temp_dir("kept");
    let monitor = Monitor::open(&dir, None).unwrap();
    let made = || connections.load(Ordering::SeqCst);
    let one = Server {
        fingerprint: String::new(),
        ..server("vm1", &url, TOKEN)
    };
    let ask = |method: reqwest::Method, path: &'static str| {
        let (monitor, one) = (&monitor, &one);
        async move { monitor.send_to(one, method, path, None).await.unwrap() }
    };
    for _ in 0..3 {
        assert!(ask(reqwest::Method::GET, "/health").await.is_ok());
    }
    assert_eq!(made(), 1);
    assert!(ask(reqwest::Method::POST, "/v1/drain").await.is_ok());
    assert!(ask(reqwest::Method::DELETE, "/v1/jobs/x").await.is_ok());
    assert_eq!(made(), 3);
    assert!(ask(reqwest::Method::GET, "/health").await.is_ok());
    assert_eq!(made(), 3);
    // One that failed is not tried on the same connection again, and
    // another address is another server.
    assert!(ask(reqwest::Method::GET, "/cut").await.is_err());
    assert!(monitor.readers.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
