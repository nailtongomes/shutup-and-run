//! The relays and their PCs.

use super::*;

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
