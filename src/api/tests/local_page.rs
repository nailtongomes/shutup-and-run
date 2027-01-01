//! The local page: its logs, its screens, its config and its containers.

use super::*;

#[tokio::test]
async fn the_local_page_lists_job_logs_and_serves_them_only_to_this_machine() {
    const LO: [u8; 4] = [127, 0, 0, 1];
    const HOST: &str = "127.0.0.1:8787";
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let cfg = settings_extra(1, "status_page = true");
    let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
    let app = router(launcher.clone());
    let id = match launcher
        .launch(crate::launcher::LaunchRequest {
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
        })
        .await
        .unwrap()
    {
        crate::launcher::LaunchOutcome::Created(job)
        | crate::launcher::LaunchOutcome::Existing(job) => job.id,
    };
    launcher.settled().await;
    mock.set_output(&id, "line one\n").await;

    let get = |uri: String, ip: [u8; 4]| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(local("GET", &uri, ip, HOST, None))
                .await
                .unwrap();
            let status = response.status();
            let disposition = response
                .headers()
                .get("content-disposition")
                .map(|v| v.to_str().unwrap().to_string());
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (
                status,
                disposition,
                String::from_utf8_lossy(&bytes).to_string(),
            )
        }
    };
    // Running: no file yet; what it printed so far, from Docker.
    let (_, _, list) = get("/local/logs".into(), LO).await;
    assert!(
        list.contains(&format!("<a href=\"/local/logs/{id}\">so far</a>")),
        "{list}"
    );
    let (status, _, text) = get(format!("/local/logs/{id}"), LO).await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, "line one\n"));
    mock.set_output(&id, "line one\nresult: 42\n").await;
    mock.stop(&id, 0).await;
    launcher.on_exit(&id, 0).await;

    let (status, _, home) = get("/".into(), LO).await;
    assert_eq!(status, StatusCode::OK);
    assert!(home.contains("/local/logs"));
    let (status, _, list) = get("/local/logs".into(), LO).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        list.contains(&format!("/local/logs/{id}?download=1")),
        "{list}"
    );
    assert!(list.contains("alpine") && list.contains("ok"));
    let (status, disposition, text) = get(format!("/local/logs/{id}"), LO).await;
    assert_eq!(
        (status, disposition.as_deref()),
        (StatusCode::OK, Some("inline"))
    );
    assert_eq!(text, "line one\nresult: 42\n");
    let (_, disposition, _) = get(format!("/local/logs/{id}?download=1"), LO).await;
    assert!(disposition.unwrap().starts_with("attachment;"));
    // Not from the network, and only a job id names a file.
    let (status, _, _) = get(format!("/local/logs/{id}"), [203, 0, 113, 9]).await;
    assert_ne!(status, StatusCode::OK);
    let (status, _, _) = get("/local/logs/..%2F..%2Fjobs.sqlite".into(), LO).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = get("/local/logs/abc123".into(), LO).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_page_shows_a_running_jobs_screen_only_to_this_machine() {
    const LO: [u8; 4] = [127, 0, 0, 1];
    let novnc = fake_novnc().await;
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let cfg = settings_extra(1, "status_page = true\nscreen_view = true");
    let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
    // The page's links name the screen's listener of this process.
    crate::screen::serve_local(launcher.clone()).await.unwrap();
    let page_app = router(launcher.clone());
    let screen_app = crate::screen::local_router(launcher.clone());
    let host = served(page_app.clone()).await;
    let shost = served(screen_app.clone()).await;
    let id = launched(&launcher).await;
    let call = |app: Router,
                host: String,
                uri: String,
                ip: [u8; 4],
                origin: Option<String>,
                upgrade: bool| async move {
        let mut request = local("GET", &uri, ip, &host, origin.as_deref());
        if upgrade {
            let headers = request.headers_mut();
            headers.insert("upgrade", "websocket".parse().unwrap());
            headers.insert("connection", "Upgrade".parse().unwrap());
        }
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let location = response
            .headers()
            .get("location")
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            location,
            String::from_utf8_lossy(&bytes).to_string(),
        )
    };
    let page = |uri: &str| {
        call(
            page_app.clone(),
            host.clone(),
            uri.to_string(),
            LO,
            None,
            false,
        )
    };
    let get = |uri: String, ip: [u8; 4], origin: Option<String>, upgrade: bool| {
        call(screen_app.clone(), shost.clone(), uri, ip, origin, upgrade)
    };

    // No screen yet: no link, nothing behind the route.
    let (_, _, home) = page("/").await;
    assert!(!home.contains("/local/screen/"), "{home}");
    let (status, _, _) = get(format!("/local/screen/{id}"), LO, None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    mock.set_screen(&id, novnc).await;
    let port = crate::screen::local_port().unwrap();
    let (_, _, home) = page("/").await;
    assert!(
        home.contains(&format!("\"http://127.0.0.1:{port}/local/screen/{id}\""))
            && home.contains(&format!(
                "\"http://127.0.0.1:{port}/local/screen/{id}?control=1\""
            ))
            && home.contains("View screen")
            && home.contains("Control"),
        "{home}"
    );
    let (_, _, logs) = page("/local/logs").await;
    assert!(
        logs.contains(&format!("/local/screen/{id}?control=1")),
        "{logs}"
    );
    // The page's own port no longer has the screen: its origin is the
    // page's, where noVNC's script could post to the page.
    let (status, _, _) = page(&format!("/local/screen/{id}/vnc.html")).await;
    assert_ne!(status, StatusCode::OK);
    let (status, location, _) = get(format!("/local/screen/{id}"), LO, None, false).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(
            location.unwrap(),
            format!("/local/screen/{id}/vnc.html?path=../../../local/screen/{id}/websockify&autoconnect=1&view_only=1&resize=scale")
        );
    let (_, location, _) = get(format!("/local/screen/{id}?control=1"), LO, None, false).await;
    assert_eq!(
            location.unwrap(),
            format!("/local/screen/{id}/vnc.html?path=../../../local/screen/{id}/websockify&autoconnect=1&resize=scale")
        );
    let (status, _, body) = get(format!("/local/screen/{id}/app/ui.js?v=1"), LO, None, false).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "novnc /app/ui.js?v=1")
    );

    // Not from the network, not another job, not a made-up id.
    let (status, _, _) = get(
        format!("/local/screen/{id}/vnc.html"),
        [203, 0, 113, 9],
        None,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = get("/local/screen/abcdef0123/vnc.html".into(), LO, None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = get(
        "/local/screen/..%2F..%2Fetc/vnc.html".into(),
        LO,
        None,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A WebSocket only from the screen's own origin: any site may open
    // one to 127.0.0.1, and the page's origin is another.
    let ws = format!("/local/screen/{id}/websockify");
    for origin in [
        Some("http://evil.example".to_string()),
        Some(format!("http://{host}")),
        None,
    ] {
        let (status, _, _) = get(ws.clone(), LO, origin.clone(), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin:?}");
    }

    // The real thing, over a socket: the 101, what the server says first,
    // then both ways.
    let answer = upgraded(&shost, &ws, &format!("Origin: http://{shost}\r\n")).await;
    assert!(answer.starts_with("http/1.1 101"), "{answer}");
    assert!(
        answer.contains("sec-websocket-accept: fake-accept"),
        "{answer}"
    );
    assert!(
        answer.contains("sec-websocket-protocol: binary"),
        "{answer}"
    );

    // The job ends: the route and the link go with it.
    mock.stop(&id, 0).await;
    launcher.on_exit(&id, 0).await;
    let (status, _, _) = get(format!("/local/screen/{id}/vnc.html"), LO, None, false).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, home) = page("/").await;
    assert!(!home.contains("/local/screen/"), "{home}");
}

#[tokio::test]
async fn the_api_reaches_a_running_jobs_screen_with_the_token() {
    let novnc = fake_novnc().await;
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let cfg = settings_extra(1, "screen_view = true");
    let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
    let app = router(launcher.clone());
    let host = served(app.clone()).await;
    let id = launched(&launcher).await;
    let get = |uri: String, token: Option<&'static str>| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(get_from(&uri, token, [203, 0, 113, 10]))
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&bytes).to_string())
        }
    };
    const TOKEN: &str = "test-token-value-ok";

    // The token first, as every route.
    let (status, _) = get(format!("/v1/jobs/{id}/screen"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Running, but nothing answers on its port 6080 yet.
    let (status, body) = get(format!("/v1/jobs/{id}/screen"), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains(crate::screen::NOT_AVAILABLE), "{body}");

    mock.set_screen(&id, novnc).await;
    let (status, body) = get(format!("/v1/jobs/{id}/screen"), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"ready\""), "{body}");
    let (status, body) = get(format!("/v1/jobs/{id}/screen/app/ui.js?v=1"), Some(TOKEN)).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "novnc /app/ui.js?v=1")
    );
    let (status, body) = get("/v1/jobs/abcdef0123/screen/vnc.html".into(), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The WebSocket with the token and no Origin: the monitor's.
    let answer = upgraded(
        &host,
        &format!("/v1/jobs/{id}/screen/websockify"),
        &format!("Authorization: Bearer {TOKEN}\r\n"),
    )
    .await;
    assert!(answer.starts_with("http/1.1 101"), "{answer}");

    // The job ends: nothing behind the route.
    mock.stop(&id, 0).await;
    launcher.on_exit(&id, 0).await;
    let (status, body) = get(format!("/v1/jobs/{id}/screen/vnc.html"), Some(TOKEN)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains(crate::screen::NOT_AVAILABLE), "{body}");

    // Off on this machine: said so, by its code.
    let off = Launcher::with_clock(
        settings_extra(1, ""),
        Arc::new(MockRuntime::new()),
        Arc::new(FakeClock::new(1_700_000_000)),
    )
    .unwrap();
    let response = router(off)
        .oneshot(get_from(
            &format!("/v1/jobs/{id}/screen"),
            Some(TOKEN),
            [203, 0, 113, 10],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&bytes).contains(crate::screen::VIEW_OFF));
}

#[tokio::test]
async fn without_screen_view_a_running_jobs_screen_is_not_reachable() {
    const LO: [u8; 4] = [127, 0, 0, 1];
    const HOST: &str = "127.0.0.1:8787";
    let novnc = fake_novnc().await;
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let cfg = settings_extra(1, "status_page = true");
    let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
    let app = router(launcher.clone());
    let screen_app = crate::screen::local_router(launcher.clone());
    let id = launched(&launcher).await;
    mock.set_screen(&id, novnc).await;
    for uri in [
        format!("/local/screen/{id}"),
        format!("/local/screen/{id}/vnc.html"),
    ] {
        let response = screen_app
            .clone()
            .oneshot(local("GET", &uri, LO, HOST, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    let response = app
        .clone()
        .oneshot(local("GET", "/", LO, HOST, None))
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert!(!String::from_utf8_lossy(&bytes).contains("/local/screen/"));
}

#[tokio::test]
async fn status_page_is_off_by_default_and_local_only_when_on() {
    const LO: [u8; 4] = [127, 0, 0, 1];
    const HOST: &str = "127.0.0.1:8787";

    // Off: `/` is like any other path without a token.
    let off = harness(1);
    let response = off
        .app
        .clone()
        .oneshot(local("GET", "/", LO, HOST, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let cfg = settings_extra(1, "auth_failures = 3\nstatus_page = true");
    let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
    let app = router(launcher.clone());

    let response = app
        .clone()
        .oneshot(local("GET", "/", LO, HOST, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&bytes);
    assert!(html.contains("RUNNING"), "{html}");
    // A config.toml machine has nothing to edit on the page.
    assert!(!html.contains("/local/config"));
    let response = app
        .clone()
        .oneshot(local("GET", "/local/config", LO, HOST, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(html.contains("0 / 1"));
    assert!(!html.contains(TOKEN));

    // A browser asks for the icon by itself. With three failures allowed,
    // that must not be what bans this machine's own address.
    for _ in 0..5 {
        let response = app
            .clone()
            .oneshot(local("GET", "/favicon.ico", LO, HOST, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    assert!(launcher.list_bans().unwrap().is_empty());

    // Not from another machine, and not under a public host name.
    for request in [
        local("GET", "/", [203, 0, 113, 10], HOST, None),
        local("GET", "/", LO, "worker.example.com", None),
        local(
            "POST",
            "/local/pause",
            [203, 0, 113, 10],
            HOST,
            Some("http://127.0.0.1:8787"),
        ),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // The button works from the page, and not from another site's form.
    for origin in [None, Some("https://evil.example")] {
        let response = app
            .clone()
            .oneshot(local("POST", "/local/pause", LO, HOST, origin))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert!(!launcher.draining().unwrap());
    let response = app
        .clone()
        .oneshot(local(
            "POST",
            "/local/pause",
            LO,
            HOST,
            Some("http://127.0.0.1:8787"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(launcher.draining().unwrap());
    let response = app
        .clone()
        .oneshot(local(
            "POST",
            "/local/resume",
            LO,
            HOST,
            Some("http://127.0.0.1:8787"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!launcher.draining().unwrap());

    // A pause for a while, and only the spans the page offers.
    let pause_for = |span: &str| {
        local(
            "POST",
            &format!("/local/pause?for={span}"),
            LO,
            HOST,
            Some("http://127.0.0.1:8787"),
        )
    };
    let response = app.clone().oneshot(pause_for("forever")).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(!launcher.draining().unwrap());
    let response = app.clone().oneshot(pause_for("3h")).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(launcher.draining().unwrap());
    assert!(launcher.paused_until().is_some());
    launcher.set_draining(false).unwrap();
    assert_eq!(launcher.paused_until(), None);

    // The API beside it still wants the token, also from loopback, and
    // the page never counted as a failure.
    let response = app
        .clone()
        .oneshot(get_from("/health", None, LO))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = app
        .clone()
        .oneshot(get_from("/health", Some(TOKEN), LO))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// The page of a config.json machine: language, the open form, and the
/// dangerous keys behind the admin login.
#[tokio::test]
async fn the_local_page_edits_config_json_and_locks_the_dangerous_keys() {
    const LO: [u8; 4] = [127, 0, 0, 1];
    const HOST: &str = "127.0.0.1:8787";
    const ORIGIN: &str = "http://127.0.0.1:8787";
    let dir = std::env::temp_dir().join(format!("shutup-and-run-page-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("config.json");
    let mut map = crate::config::default_map();
    map.insert(
        "history_path".into(),
        json!(dir.join("jobs.sqlite").display().to_string()),
    );
    map.insert("admin_password".into(), json!("open-sesame"));
    // The fixture is a Linux server on every platform: on Windows the
    // default profile is shared-pc.
    map.insert("worker_os".into(), json!("linux"));
    crate::config::save_json(&path, &map).unwrap();
    let cfg = Settings::load_json(&path);
    assert_eq!(cfg.admin_user, "admin");
    let runtime: Arc<dyn Runtime> = Arc::new(MockRuntime::new());
    let launcher = Launcher::new(cfg, runtime).unwrap();
    let app = router(launcher);

    let send = |method: &'static str,
                uri: &'static str,
                headers: Vec<(&'static str, String)>,
                body: &'static str| {
        let app = app.clone();
        async move {
            let mut builder = Request::builder()
                .method(method)
                .uri(uri)
                .header("host", HOST)
                .header("content-type", "application/x-www-form-urlencoded");
            for (name, value) in headers {
                builder = builder.header(name, value);
            }
            let request = stamp(builder.body(Body::from(body)).unwrap(), LO);
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, headers, String::from_utf8_lossy(&bytes).to_string())
        }
    };
    let basic = |pair: &str| {
        use base64::Engine;
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(pair)
        )
    };

    // Language: English by default, the button sets a cookie that lasts,
    // and with the cookie the same page is in Portuguese only.
    let (status, _, english) = send("GET", "/", vec![], "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(english.contains("Turn off?") && !english.contains("Pode desligar?"));
    assert!(english.contains("href=\"/local/config\""));
    let (status, headers, _) = send("GET", "/local/lang?set=pt&to=/local/config", vec![], "").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/local/config");
    let cookie = headers["set-cookie"].to_str().unwrap().to_string();
    assert!(cookie.starts_with("lang=pt;") && cookie.contains("Max-Age=315360000"));
    let (_, headers, _) = send(
        "GET",
        "/local/lang?set=pt&to=https://evil.example/",
        vec![],
        "",
    )
    .await;
    assert_eq!(headers["location"], "/");
    let (_, _, portuguese) = send("GET", "/", vec![("cookie", "lang=pt".into())], "").await;
    assert!(portuguese.contains("Pode desligar?") && !portuguese.contains("Turn off?"));

    // The open form saves an everyday key with no login.
    let (status, _, page) = send("GET", "/local/config", vec![], "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("name=\"poll_url\"") && !page.contains("name=\"allowlist\""));
    assert!(!page.contains("open-sesame"));
    let (status, _, _) = send(
        "POST",
        "/local/config",
        vec![("origin", ORIGIN.into())],
        "poll_url=https%3A%2F%2Fjobs.example%2Fpoll%3Fuser%3Dana&max_slots=2",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let saved = crate::config::read_json(&path).unwrap();
    assert_eq!(saved["poll_url"], "https://jobs.example/poll?user=ana");
    assert_eq!(saved["max_slots"], 2);
    // The page shows the URL with the values of its query masked, in the
    // form and in the table, and saving the form as shown keeps the URL.
    let (_, _, page) = send("GET", "/local/config", vec![], "").await;
    assert!(page.contains("value=\"https://jobs.example/poll?user=***\""));
    assert!(!page.contains("user=ana"));
    let (status, _, _) = send(
        "POST",
        "/local/config",
        vec![("origin", ORIGIN.into())],
        "poll_url=https%3A%2F%2Fjobs.example%2Fpoll%3Fuser%3D***&max_slots=2",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let saved = crate::config::read_json(&path).unwrap();
    assert_eq!(saved["poll_url"], "https://jobs.example/poll?user=ana");
    // An invalid value comes back as the form with the reason.
    let (status, _, page) = send(
        "POST",
        "/local/config",
        vec![("origin", ORIGIN.into())],
        "max_slots=0",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("max_slots must be between 1 and 256"));
    // A poll interval under the minimum is refused the same way.
    let (status, _, page) = send(
        "POST",
        "/local/config",
        vec![("origin", ORIGIN.into())],
        "max_slots=2&poll_interval_secs=5",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("poll_interval_secs must be at least 30"));
    assert!(crate::config::read_json(&path)
        .unwrap()
        .get("poll_interval_secs")
        .is_none());
    let (_, _, page) = send("GET", "/local/config", vec![], "").await;
    assert!(page.contains("name=\"poll_interval_secs\" placeholder=\"30\" min=\"30\""));
    // Not from another site's form, nor another port of this machine.
    for origin in [
        "https://evil.example",
        "https://127.0.0.1:9999",
        "https://127.0.0.1",
    ] {
        let (status, _, _) = send(
            "POST",
            "/local/config",
            vec![("origin", origin.into())],
            "max_slots=9",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
    }
    // The same page served over TLS (a server, through an SSH tunnel).
    let (status, _, _) = send(
        "POST",
        "/local/config",
        vec![("origin", "https://127.0.0.1:8787".into())],
        "max_slots=3",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(crate::config::read_json(&path).unwrap()["max_slots"], 3);

    // A dangerous key through the open form is ignored.
    let (status, _, _) = send(
        "POST",
        "/local/config",
        vec![("origin", ORIGIN.into())],
        "max_slots=2&allowlist=evil%2Fimage&poll_any_image=on",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let saved = crate::config::read_json(&path).unwrap();
    assert_eq!(saved["allowlist"], json!(["hello-world"]));
    assert!(saved.get("poll_any_image").is_none());

    // The advanced page asks for the login: none, a wrong one, the default
    // password that was changed. Reading and saving alike.
    for auth in [None, Some(basic("admin:nope")), Some(basic("admin:admin"))] {
        for (method, body) in [("GET", ""), ("POST", "allowlist=evil%2Fimage")] {
            let mut headers = vec![("origin", ORIGIN.to_string())];
            if let Some(auth) = &auth {
                headers.push(("authorization", auth.clone()));
            }
            let (status, headers, _) = send(method, "/local/advanced", headers, body).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {auth:?}");
            assert!(headers["www-authenticate"]
                .to_str()
                .unwrap()
                .starts_with("Basic"));
        }
    }
    assert_eq!(
        crate::config::read_json(&path).unwrap()["allowlist"],
        json!(["hello-world"])
    );
    let login = vec![
        ("origin", ORIGIN.to_string()),
        ("authorization", basic("admin:open-sesame")),
    ];
    let (status, _, page) = send("GET", "/local/advanced", login.clone(), "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("name=\"allowlist\"") && page.contains("name=\"admin_password\""));
    // The resource limits are there to see and change, with what runs
    // now in grey when the file does not set them.
    for key in [
        "resource_profile",
        "max_job_cpus",
        "max_job_memory",
        "min_free_memory",
        "min_free_disk",
    ] {
        assert!(
            page.contains(&format!("name=\"{key}\" placeholder=\"")),
            "{key}"
        );
    }
    assert!(page.contains("name=\"resource_profile\" placeholder=\"none\""));
    let (status, _, _) = send(
            "POST",
            "/local/advanced",
            login.clone(),
            "allowlist=alpine%0D%0Aghcr.io%2Fo%2Fimg&token=&poll_token=&admin_user=admin&admin_password=",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let saved = crate::config::read_json(&path).unwrap();
    assert_eq!(saved["allowlist"], json!(["alpine", "ghcr.io/o/img"]));
    assert_eq!(saved["admin_password"], "open-sesame");
    assert_eq!(saved["token"], map["token"]);

    // The certificate section: behind the same login, the same origin
    // rule, and a confirmation. Off until all three are there.
    let (status, _, _) = send("GET", "/local/certificate", vec![], "").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(
        "POST",
        "/local/certificate",
        vec![("origin", ORIGIN.into())],
        "action=forget",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(
        "POST",
        "/local/certificate",
        vec![
            ("origin", "https://evil.example".into()),
            ("authorization", basic("admin:open-sesame")),
        ],
        "action=forget",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, page) = send("GET", "/local/certificate", login.clone(), "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Off. No certificate."));
    assert!(page.contains("every container executed by this worker can access"));
    assert!(page.contains("name=\"confirm\"") && page.contains("value=\"sign\""));
    // No confirmation, then a confirmation with something that is no certificate.
    let (status, _, page) = send(
        "POST",
        "/local/certificate",
        login.clone(),
        "action=save&pfx_base64=AAAA&password=pw-not-shown",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("tick the box") && !page.contains("pw-not-shown"));
    let (status, _, page) = send(
        "POST",
        "/local/certificate",
        login.clone(),
        "action=save&confirm=on&pfx_base64=AAAA&password=pw-not-shown",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!page.contains("pw-not-shown"));
    let saved = crate::config::read_json(&path).unwrap();
    assert!(saved.get("certificate_enabled").is_none());
    assert!(!crate::certificate::imported(&dir.join("certificate")));
    let _ = std::fs::remove_dir_all(&dir);

    // Not through the API, with the machine's token, from the network.
    let request = Request::builder()
        .method("POST")
        .uri("/local/certificate")
        .header("host", "203.0.113.10:8787")
        .header(
            "authorization",
            format!("Bearer {}", map["token"].as_str().unwrap()),
        )
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("action=forget"))
        .unwrap();
    let response = app
        .clone()
        .oneshot(stamp(request, [203, 0, 113, 5]))
        .await
        .unwrap();
    assert!(
        !response.status().is_success(),
        "a remote caller reached the certificate page: {}",
        response.status()
    );
}

/// The two answers a caller gets when the computer's owner comes first,
/// and the page where that owner, and nobody through the API, says yes.
#[tokio::test]
async fn an_unsafe_or_unauthorized_machine_answers_503_and_only_the_page_authorizes() {
    use crate::safety::Readings;
    const LO: [u8; 4] = [127, 0, 0, 1];
    const HOST: &str = "127.0.0.1:8787";
    const ORIGIN: &str = "http://127.0.0.1:8787";
    let mut cfg = settings_extra(2, "status_page = true");
    cfg.shared_pc = true;
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::new(cfg, runtime).unwrap();
    let app = router(launcher.clone());
    let mut small = Readings::healthy();
    small.inner.memory_total = Some(5 << 30);
    small.inner.memory_available = Some(3 << 30);
    small.inner.cpus = Some(2);
    launcher.set_readings(small);

    let push = || async {
        json_of(
            app.clone()
                .oneshot(post(ALPINE, Some(TOKEN)))
                .await
                .unwrap(),
        )
        .await
    };
    let (status, body) = push().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "authorization required");
    assert_eq!(body["code"], "AUTHORIZATION_REQUIRED");
    assert_eq!(body["notice_version"], crate::safety::NOTICE_VERSION);
    assert_eq!(body["reasons"][0]["code"], "SAFETY_SMALL_MACHINE");
    assert_eq!(body["reasons"][0]["level"], "warning");
    assert_eq!(mock.start_count().await, 0);
    // No field of a request, and no route with the token, says yes.
    let (status, _) = json_of(
        app.clone()
            .oneshot(post(r#"{"image":"alpine","authorize":true}"#, Some(TOKEN)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let page = |method: &'static str,
                uri: &'static str,
                ip: [u8; 4],
                origin: Option<&'static str>,
                body: &'static str| {
        let app = app.clone();
        async move {
            let mut builder = Request::builder()
                .method(method)
                .uri(uri)
                .header("host", HOST)
                .header("content-type", "application/x-www-form-urlencoded");
            if let Some(origin) = origin {
                builder = builder.header("origin", origin);
            }
            let response = app
                .oneshot(stamp(builder.body(Body::from(body)).unwrap(), ip))
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&bytes).to_string())
        }
    };
    // The status page says why nothing runs, and links to the question.
    let (status, home) = page("GET", "/", LO, None, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(home.contains("WAITING FOR YOUR AUTHORIZATION"), "{home}");
    assert!(home.contains("href=\"/local/safety\"") && home.contains("small computer"));
    let (status, asked) = page("GET", "/local/safety", LO, None, "").await;
    assert_eq!(status, StatusCode::OK);
    assert!(asked.contains("These safeguards reduce the risk. They do not remove it."));
    assert!(asked.contains("by law or by contract"));
    assert!(asked.contains("name=\"confirm\" required") && asked.contains("5.0 GiB"));

    // Not from another machine, not from another site, not without the box.
    let yes = "action=authorize&confirm=on";
    let (status, _) = page("POST", "/local/safety", [203, 0, 113, 9], Some(ORIGIN), yes).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = page(
        "POST",
        "/local/safety",
        LO,
        Some("https://evil.example"),
        yes,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = page("POST", "/local/safety", LO, None, yes).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, refused) = page(
        "POST",
        "/local/safety",
        LO,
        Some(ORIGIN),
        "action=authorize",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refused.contains("tick the box"));
    assert_eq!(push().await.0, StatusCode::SERVICE_UNAVAILABLE);

    // The owner, at the machine, ticks the box.
    let (status, done) = page("POST", "/local/safety", LO, Some(ORIGIN), yes).await;
    assert_eq!(status, StatusCode::OK);
    assert!(done.contains("Authorized.") && done.contains("Withdraw the authorization"));
    assert_eq!(push().await.0, StatusCode::ACCEPTED);
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    let (_, home) = page("GET", "/", LO, None, "").await;
    assert!(home.contains("RUNNING") && !home.contains("WAITING FOR YOUR"));

    // A critical reading: 503 with its own body, and the yes changes nothing.
    let mut critical = small;
    critical.inner.memory_available = Some(300 << 20);
    launcher.set_readings(critical);
    let (status, body) = push().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "blocked for safety");
    assert_eq!(body["code"], "SAFETY_BLOCKED");
    assert_eq!(body["reasons"][0]["code"], "SAFETY_MEMORY_CRITICAL");
    let (_, home) = page("GET", "/", LO, None, "").await;
    assert!(home.contains("NEW JOBS BLOCKED FOR SAFETY"));
    let (_, blocked) = page("GET", "/local/safety", LO, None, "").await;
    assert!(blocked.contains("no authorization lifts it"));

    // Withdrawn on the page, in Portuguese when the page is.
    launcher.set_readings(small);
    let (status, _) = page("POST", "/local/safety", LO, Some(ORIGIN), "action=revoke").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(push().await.0, StatusCode::SERVICE_UNAVAILABLE);
    let request = stamp(
        Request::builder()
            .uri("/local/safety")
            .header("host", HOST)
            .header("cookie", "lang=pt")
            .body(Body::empty())
            .unwrap(),
        LO,
    );
    let bytes = app
        .clone()
        .oneshot(request)
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let portuguese = String::from_utf8_lossy(&bytes);
    assert!(portuguese.contains("não o eliminam") && portuguese.contains("Autorizar"));
    assert!(!portuguese.contains("Authorize"));

    // status.json carries the same, for a program.
    let live = launcher.live_status().await;
    let file: Value =
        serde_json::from_slice(&crate::status::document(&live, 1_700_000_000, false, None))
            .unwrap();
    assert_eq!(file["safety"]["admission"], "authorization_required");
    assert_eq!(file["safety"]["level"], "warning");
    assert_eq!(
        file["safety"]["needs_authorization"][0],
        "SAFETY_SMALL_MACHINE"
    );
    assert!(file["safety"]["authorization"].is_null());
    let kinds: Vec<&str> = file["safety"]["incidents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "recovered",
            "authorization_revoked",
            "blocked",
            "authorization_granted"
        ]
    );
}

#[tokio::test]
async fn the_local_page_manages_containers_and_managed_mode_refuses_a_push() {
    const SECRET: &str = "tok-page-never-shown";
    const LO: [u8; 4] = [127, 0, 0, 1];
    const HOST: &str = "127.0.0.1:8787";
    const ORIGIN: &str = "http://127.0.0.1:8787";
    let mock = Arc::new(MockRuntime::new());
    let runtime: Arc<dyn Runtime> = mock.clone();
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let cfg = settings_extra(2, "auth_failures = 30\nstatus_page = true");
    let launcher = Launcher::with_clock(cfg, runtime, clock).unwrap();
    let app = router(launcher.clone());
    let send = |method: &'static str, uri: &'static str, login: bool, body: String| {
        let app = app.clone();
        async move {
            use base64::Engine;
            let mut builder = Request::builder()
                .method(method)
                .uri(uri)
                .header("host", HOST)
                .header("origin", ORIGIN)
                .header("content-type", "application/x-www-form-urlencoded");
            if login {
                builder = builder.header(
                    "authorization",
                    format!(
                        "Basic {}",
                        base64::engine::general_purpose::STANDARD.encode("admin:admin")
                    ),
                );
            }
            let response = app
                .oneshot(stamp(builder.body(Body::from(body)).unwrap(), LO))
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&bytes).to_string())
        }
    };
    let definition = |image: &str| {
        format!(
            "action=save&name=rpa&image={image}&policy=always&enabled=on&cpu=1&memory=1g\
                 &env=USE_XVFB%3D1&secrets=API_TOKEN%3D{SECRET}%0ACERT_ID"
        )
    };

    let (status, page) = send("GET", "/local/managed", false, String::new()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Managed mode is OFF"), "{page}");
    let (_, home) = send("GET", "/", false, String::new()).await;
    assert!(home.contains("href=\"/local/managed\""));

    // What a container is, and the mode, are the admin's.
    for body in [
        definition("alpine"),
        "action=mode_on".into(),
        "action=delete&name=rpa".into(),
    ] {
        assert_eq!(
            send("POST", "/local/managed", false, body).await.0,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        send("GET", "/local/managed/edit", false, String::new())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    // A form on another site cannot press a button here.
    let cross = Request::builder()
        .method("POST")
        .uri("/local/managed")
        .header("host", HOST)
        .header("origin", "https://evil.example")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("action=start&name=rpa"))
        .unwrap();
    assert_eq!(
        app.clone()
            .oneshot(stamp(cross, LO))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    // Invalid: nothing saved, the reason shown, the typed secret not echoed.
    let (status, page) = send("POST", "/local/managed", true, definition("evil%2Fimage")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        page.contains("allowlist") && page.contains("API_TOKEN"),
        "{page}"
    );
    assert!(!page.contains(SECRET));
    assert!(launcher.store().managed_rows().unwrap().is_empty());

    let (status, _) = send("POST", "/local/managed", true, definition("alpine")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, editor) = send("GET", "/local/managed/edit?name=rpa", true, String::new()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(editor.contains("USE_XVFB=1") && editor.contains("API_TOKEN"));
    assert!(!editor.contains(SECRET));

    // Managed mode on: a push is refused with a reason of its own.
    let (status, _) = send("POST", "/local/managed", true, "action=mode_on".into()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let response = app
        .clone()
        .oneshot(post(r#"{"image":"alpine"}"#, Some("test-token-value-ok")))
        .await
        .unwrap();
    let (status, body) = json_of(response).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        (body["error"].as_str(), body["code"].as_str()),
        (Some("managed mode"), Some("MANAGED_MODE"))
    );
    let health = app
        .clone()
        .oneshot(get_from(
            "/health",
            Some("test-token-value-ok"),
            [203, 0, 113, 10],
        ))
        .await
        .unwrap();
    assert_eq!(json_of(health).await.1["mode"], "managed");

    // CERT_ID has no value yet, so it waits; with it, it runs.
    crate::managed::pass(&launcher).await;
    assert_eq!(mock.start_count().await, 0);
    let edit = format!("{}%3Dabc", definition("alpine"));
    assert_eq!(
        send("POST", "/local/managed", true, edit).await.0,
        StatusCode::SEE_OTHER
    );
    crate::managed::pass(&launcher).await;
    launcher.settled().await;
    assert_eq!(mock.start_count().await, 1);
    let env = &mock.specs().await[0].env;
    assert!(env.contains(&format!("API_TOKEN={SECRET}")) && env.contains(&"CERT_ID=abc".into()));
    let (_, page) = send("GET", "/local/managed", false, String::new()).await;
    assert!(page.contains("Managed mode is ON") && page.contains("value=\"stop\""));
    assert!(!page.contains(SECRET) && !page.contains("USE_XVFB"));

    // Busy: the mode stays, and the page says what to do.
    let (status, page) = send("POST", "/local/managed", true, "action=mode_off".into()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        page.contains("the worker is busy") && page.contains("managed stop"),
        "{page}"
    );
    assert!(launcher.managed_mode().unwrap());

    // Stop is for the person at the PC: no login.
    let (status, _) = send(
        "POST",
        "/local/managed",
        false,
        "action=stop&name=rpa".into(),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    crate::managed::pass(&launcher).await;
    assert_eq!(mock.killed().await.len(), 1);
    let (status, _) = send("POST", "/local/managed", true, "action=mode_off".into()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(!launcher.managed_mode().unwrap());
}
