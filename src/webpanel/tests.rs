use super::*;
use axum::body::Body;
use http_body_util::BodyExt;
use tower::ServiceExt;

pub(super) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sar-web-{name}-{}-{}",
        std::process::id(),
        crate::launcher::random_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A panel over a monitor.json with two servers, nothing running.
pub(super) fn panel(name: &str) -> (Arc<Web>, PathBuf) {
    let dir = temp_dir(name);
    std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [
                {"name": "s1", "url": "https://203.0.113.10:8787", "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)},
                {"name": "s2", "url": "https://203.0.113.11:8787", "token": "TOKEN-TWO-0123456789", "fingerprint": "AA".repeat(32)}
            ]})
            .to_string(),
        )
        .unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap();
    (web, dir)
}

pub(super) struct Call<'a> {
    method: &'a str,
    path: &'a str,
    cookie: Option<String>,
    body: Option<Value>,
    pub(super) origin: bool,
    peer: &'a str,
    forwarded: Option<&'a str>,
}

impl<'a> Call<'a> {
    pub(super) fn get(path: &'a str) -> Self {
        Call {
            method: "GET",
            path,
            cookie: None,
            body: None,
            origin: false,
            peer: "198.51.100.7",
            forwarded: None,
        }
    }
    pub(super) fn post(path: &'a str, body: Value) -> Self {
        Call {
            method: "POST",
            path,
            cookie: None,
            body: Some(body),
            origin: true,
            peer: "198.51.100.7",
            forwarded: None,
        }
    }
    pub(super) fn cookie(mut self, cookie: &str) -> Self {
        self.cookie = Some(cookie.to_string());
        self
    }
}

pub(super) async fn call(web: &Arc<Web>, c: Call<'_>) -> (StatusCode, HeaderMap, Value, String) {
    let mut request = Request::builder()
        .method(c.method)
        .uri(c.path)
        .header(header::HOST, "panel.example.com")
        .header(header::USER_AGENT, "test-agent");
    if c.origin {
        request = request
            .header(header::ORIGIN, "https://panel.example.com")
            .header("sec-fetch-site", "same-origin");
    }
    if let Some(cookie) = &c.cookie {
        request = request.header(header::COOKIE, cookie);
    }
    if let Some(f) = c.forwarded {
        request = request.header("x-forwarded-for", f);
    }
    let body = match &c.body {
        Some(b) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let mut request = request.body(body).unwrap();
    let peer = SocketAddr::new(c.peer.parse().unwrap(), 50000);
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = router(web.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    (
        status,
        headers,
        serde_json::from_str(&text).unwrap_or(Value::Null),
        text,
    )
}

pub(super) fn cookie_from(headers: &HeaderMap) -> String {
    let set = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(
        set.contains("HttpOnly") && set.contains("Secure") && set.contains("SameSite=Strict"),
        "{set}"
    );
    set.split(';').next().unwrap().to_string()
}

/// A raw request to `/beat`, as a script sends it: no origin, no cookie.
async fn beat_call(
    web: &Arc<Web>,
    method: &str,
    path: &str,
    body: &str,
    peer: &str,
) -> (StatusCode, HeaderMap, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "panel.example.com")
        .header(header::USER_AGENT, "curl/8");
    if body.starts_with('{') {
        request = request.header(header::CONTENT_TYPE, "application/json");
    } else if !body.is_empty() {
        request = request.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    }
    let mut request = request.body(Body::from(body.to_string())).unwrap();
    let peer: SocketAddr = format!("{peer}:50000").parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let response = router(web.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn beats_come_to_a_public_route_and_only_the_administrator_reads_them() {
    let (web, dir) = panel("beats");
    // A GET with the query, a POST of JSON with no origin, a form.
    let (status, headers, text) = beat_call(
        &web,
        "GET",
        "/beat?script=coleta-nf&machine=PC-LOJA2&event=cadastro&count=12",
        "",
        "203.0.113.7",
    )
    .await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, "ok\n"));
    assert!(headers.get(header::SET_COOKIE).is_none());
    assert!(headers.get("access-control-allow-origin").is_none());
    let (status, _, _) = beat_call(
        &web,
        "POST",
        "/beat",
        r#"{"script":"backup-y","machine":"VM-FIN","ok":false}"#,
        "198.51.100.4",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = beat_call(
        &web,
        "POST",
        "/beat",
        "script=ps1&machine=WIN-01&event=inicio",
        "198.51.100.4",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Free text, a field it does not know, a body too big.
    let (status, _, text) = beat_call(
        &web,
        "GET",
        "/beat?script=x&machine=y&note=hello",
        "",
        "203.0.113.7",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    let big = format!(r#"{{"script":"{}"}}"#, "a".repeat(3000));
    let (status, _, _) = beat_call(&web, "POST", "/beat", &big, "203.0.113.7").await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    // The same script again at once: wait.
    let (status, headers, _) = beat_call(
        &web,
        "GET",
        "/beat?script=coleta-nf&machine=PC-LOJA2",
        "",
        "203.0.113.7",
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.get(header::RETRY_AFTER).is_some());

    // Without a session nothing is read; the page sends to /login.
    let (status, _, _, _) = call(&web, Call::get("/api/web/beats")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, headers, _, _) = call(&web, Call::get("/beats")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/login?to=/beats");

    let cookie = admin(&web).await;
    let (status, _, page, _) = call(&web, Call::get("/api/web/beats").cookie(&cookie)).await;
    assert_eq!(status, StatusCode::OK);
    let beats = page["beats"].as_array().unwrap();
    assert_eq!(beats.len(), 3);
    assert_eq!(beats[0]["state"], "failed");
    let nf = beats.iter().find(|b| b["script"] == "coleta-nf").unwrap();
    assert_eq!(nf["from"], "203.0.113.7");
    assert_eq!(nf["events"]["cadastro"]["count"], 12);
    assert_eq!(page["link"]["on"], false);
    let (status, _, html, _) = call(&web, Call::get("/beats").cookie(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{html}");

    // The Observation card names the one that failed, on the page only.
    let found = web.monitor.observation(crate::hints::Lang::En);
    let failed = found["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["code"] == crate::observe::BEAT_FAILED)
        .unwrap();
    assert_eq!(failed["detail"]["script"], "backup-y");

    // The access log: a new script, never every sign.
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert_eq!(log.matches("beat_new").count(), 3, "{log}");

    // Removed, it is gone; the file is written at once.
    let (status, _, removed, _) = call(
        &web,
        Call::post(
            "/api/web/beats/remove",
            json!({"script": "ps1", "machine": "WIN-01"}),
        )
        .cookie(&cookie),
    )
    .await;
    assert_eq!(
        (status, removed["removed"].as_bool()),
        (StatusCode::OK, Some(true))
    );
    let file = std::fs::read_to_string(dir.join(crate::beats::FILE)).unwrap();
    assert!(file.contains("backup-y") && !file.contains("WIN-01"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_beats_link_is_off_until_turned_on_and_gives_names_without_addresses() {
    let (web, dir) = panel("beats-link");
    beat_call(
        &web,
        "GET",
        "/beat?script=coleta-nf&machine=PC-LOJA2&count=3",
        "",
        "203.0.113.7",
    )
    .await;
    let wrong = format!("/b/{}", "0".repeat(64));
    let (status, _, _, _) = call(&web, Call::get(&wrong)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let cookie = admin(&web).await;
    let (status, _, on, _) = call(
        &web,
        Call::post("/api/web/beats/link", json!({"on": true})).cookie(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let path = on["link"]["path"].as_str().unwrap().to_string();
    assert!(path.starts_with("/b/") && path.len() == 3 + 64);
    let (status, headers, feed, _) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert_eq!(feed["beats"][0]["script"], "coleta-nf");
    assert_eq!(feed["beats"][0]["machine"], "PC-LOJA2");
    assert!(!feed.to_string().contains("203.0.113.7"));
    assert!(feed["about"].as_str().unwrap().contains("public route"));

    // The analysis link counts them, and never names them.
    let key = web.analysis_key().unwrap();
    let analysis = web
        .analysis(&key, 0, crate::status::now_unix(), false)
        .await;
    assert_eq!(analysis["panel"]["beats"]["total"], 1);
    let text = analysis.to_string();
    assert!(!text.contains("coleta-nf") && !text.contains("PC-LOJA2"));

    // A new secret stops the old one; off stops it all.
    let (_, _, rotated, _) = call(
        &web,
        Call::post("/api/web/beats/link/rotate", json!({})).cookie(&cookie),
    )
    .await;
    let new_path = rotated["link"]["path"].as_str().unwrap().to_string();
    assert_ne!(new_path, path);
    assert_eq!(call(&web, Call::get(&path)).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&web, Call::get(&new_path)).await.0, StatusCode::OK);
    call(
        &web,
        Call::post("/api/web/beats/link", json!({"on": false})).cookie(&cookie),
    )
    .await;
    assert_eq!(
        call(&web, Call::get(&new_path)).await.0,
        StatusCode::NOT_FOUND
    );
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(log.contains("beats_link_refused") && log.contains("beats_link_opened"));
    assert!(!log.contains(&new_path[3..]), "the secret is never logged");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn beats_from_one_address_are_held_past_the_minute_limit() {
    let (web, dir) = panel("beats-rate");
    let mut last = StatusCode::OK;
    for i in 0..=crate::beats::PER_MINUTE {
        let path = format!("/beat?script=s{}&machine=m", i % 5);
        last = beat_call(&web, "GET", &path, "", "203.0.113.9").await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    // Another address is not held.
    let (status, _, _) = beat_call(
        &web,
        "GET",
        "/beat?script=other&machine=m",
        "",
        "198.51.100.9",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert_eq!(log.matches("beat_limited").count(), 1, "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

pub(super) async fn admin(web: &Arc<Web>) -> String {
    let credential = new_credential(&web.dir).unwrap();
    let (status, headers, _, _) = call(
        web,
        Call::post("/api/web/login", json!({"credential": credential})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    cookie_from(&headers)
}

/// An update of the panel (0.4.8): the credential and who is signed in
/// stay; the file opens nothing, and a new credential still ends all.
#[tokio::test]
async fn a_session_goes_on_after_a_restart_and_ends_with_the_credential() {
    let (web, dir) = panel("sessions");
    let session = admin(&web).await;
    let kept = std::fs::read_to_string(dir.join(SESSIONS_FILE)).unwrap();
    assert!(!kept.contains(session.split('=').nth(1).unwrap()));
    let again = |dir: &Path| {
        let monitor = Monitor::open(dir, None).unwrap();
        Web::open(monitor, dir, Vec::new(), None).unwrap()
    };
    let web = again(&dir);
    let (status, ..) = call(&web, Call::get("/api/state").cookie(&session)).await;
    assert_eq!(status, StatusCode::OK);
    // Signed out stays signed out.
    let other = {
        let (_, headers, ..) = call(&web, Call::get("/web")).await;
        headers[header::LOCATION].to_str().unwrap().to_string()
    };
    assert_eq!(other, "/login?to=/web");
    call(
        &web,
        Call::post("/api/web/logout", json!({})).cookie(&session),
    )
    .await;
    let (status, ..) = call(&again(&dir), Call::get("/api/state").cookie(&session)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A new credential ends the ones that were kept, and a file in
    // pieces is nobody signed in.
    let session = admin(&web).await;
    new_credential(&dir).unwrap();
    let (status, ..) = call(&again(&dir), Call::get("/api/state").cookie(&session)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    std::fs::write(dir.join(SESSIONS_FILE), "{\"ab").unwrap();
    assert!(again(&dir).sessions.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_access_log_tells_an_action_from_a_look() {
    let line = |what: &str, target: &str| acted(&json!({"what": what, "target": target}));
    for (what, target) in [
        ("GET /", ""),
        ("GET /web", ""),
        ("POST /api/reuse", "s1"),
        ("POST /api/import", "preview"),
        ("POST /api/automations/manage", "s1 · Robot (ab)"),
        ("view", ""),
        ("mcp:fleet_status", ""),
    ] {
        assert!(!line(what, target), "{what}");
    }
    for (what, target) in [
        ("login", ""),
        ("login_refused", ""),
        ("POST /api/cancel", "s1"),
        ("POST /api/import", "replace"),
        ("POST /api/automations/manage", "s1 · Robot (ab) · edit"),
        ("POST /api/web/alerts", ""),
        ("cancel:ab", ""),
        ("mcp:pause_server:s1", ""),
    ] {
        assert!(line(what, target), "{what}");
    }
}

#[tokio::test]
async fn the_administrator_signs_in_with_the_credential_and_nothing_else() {
    let (web, dir) = panel("admin");
    // No credential yet: nobody gets in.
    let (status, _, _, _) = call(
        &web,
        Call::post("/api/web/login", json!({"credential": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, headers, _, _) = call(&web, Call::get("/")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/login");
    let (status, _, _, _) = call(&web, Call::get("/api/state")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // What the sign-in and a client's page load is open; the monitor's
    // own script is not.
    for path in monitor::ASSETS
        .into_iter()
        .chain(["/login", "/login.js", "/view.js"])
    {
        let (status, _, _, _) = call(&web, Call::get(path)).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    for path in [
        "/api/automations",
        "/api/scripts",
        "/app.js",
        "/web.js",
        "/docs",
        "/api/guides",
        "/secrets.js",
        "/api/secrets",
    ] {
        let (status, _, _, _) = call(&web, Call::get(path)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    for (path, _) in monitor::PAGE_SCRIPTS {
        let (status, _, _, _) = call(&web, Call::get(path)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let (_, headers, _, _) = call(&web, Call::get("/guides")).await;
    assert_eq!(headers[header::LOCATION], "/login?to=/guides");
    // The secrets page sends a stranger to the sign-in.
    let (status, headers, _, _) = call(&web, Call::get("/secrets")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/login?to=/secrets");

    let credential = new_credential(&dir).unwrap();
    let kept = std::fs::read_to_string(dir.join(ADMIN_FILE)).unwrap();
    assert!(!kept.contains(&credential), "only the hash is kept");
    let (status, _, _, _) = call(
        &web,
        Call::post("/api/web/login", json!({"credential": "sarw_wrong"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, headers, _, _) = call(
        &web,
        Call::post("/api/web/login", json!({"credential": credential})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let session = cookie_from(&headers);
    let (status, _, state, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["web"], true);
    assert_eq!(state["servers"].as_array().unwrap().len(), 2);
    let (status, _, page, text) = call(&web, Call::get("/").cookie(&session)).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(text.contains("id=\"web-link\""));
    // No screen from the web panel.
    let (status, _, _, _) = call(
        &web,
        Call::post("/api/screen", json!({"name": "s1", "id": "abc"})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // This machine's tasks are not the owner's PC's.
    for path in ["/api/local/tasks", "/api/local/task"] {
        let (status, ..) = call(
            &web,
            Call::post(path, json!({"name": "x"})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    // A POST from elsewhere is refused, session or not.
    let mut foreign =
        Call::post("/api/drain", json!({"name": "s1", "draining": true})).cookie(&session);
    foreign.origin = false;
    let (status, _, _, _) = call(&web, foreign).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A new credential ends the session.
    new_credential(&dir).unwrap();
    let (status, _, _, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ten_wrong_attempts_make_the_wrong_ones_wait_never_the_right_one() {
    let (web, dir) = panel("wait");
    let credential = new_credential(&dir).unwrap();
    for _ in 0..MAX_FAILURES {
        let (status, _, _, _) = call(
            &web,
            Call::post("/api/web/login", json!({"credential": "sarw_wrong"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, headers, _, _) = call(
        &web,
        Call::post("/api/web/login", json!({"credential": "sarw_wrong"})),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key(header::RETRY_AFTER));
    // The right credential is never held: nobody can lock the
    // administrator out by guessing wrong from the same address.
    let (status, ..) = call(
        &web,
        Call::post("/api/web/login", json!({"credential": credential})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Another address is not held.
    let mut other = Call::post("/api/web/login", json!({"credential": credential}));
    other.peer = "198.51.100.8";
    assert_eq!(call(&web, other).await.0, StatusCode::OK);
    // Wrong links count too.
    let mut link = Call::get("/v/0000");
    link.peer = "198.51.100.9";
    for _ in 0..MAX_FAILURES {
        let (status, ..) = call(
            &web,
            Call {
                peer: "198.51.100.9",
                ..Call::get("/v/0000")
            },
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    link.path = "/v/1111";
    assert_eq!(call(&web, link).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn an_ipv6_network_waits_as_one_address() {
    let (web, dir) = panel("wait-v6");
    let credential = new_credential(&dir).unwrap();
    let from = |peer: &'static str, credential: &str| Call {
        peer,
        ..Call::post("/api/web/login", json!({"credential": credential}))
    };
    let one = [
        "2001:db8:1:1::1",
        "2001:db8:1:1::2",
        "2001:db8:1:1:ffff::3",
        "2001:db8:1:1:a:b:c:d",
        "2001:db8:1:1:8000::",
    ];
    for i in 0..MAX_FAILURES as usize {
        let (status, ..) = call(&web, from(one[i % one.len()], "sarw_wrong")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    // A new address of the same /64 is no new start.
    let (status, ..) = call(&web, from("2001:db8:1:1:9::9", "sarw_wrong")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    // The right one still opens there, and the next network is not held.
    let (status, ..) = call(&web, from("2001:db8:1:1:9::9", &credential)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, ..) = call(&web, from("2001:db8:1:2::1", "sarw_wrong")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // The log keeps the address as it came.
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(log.contains("2001:db8:1:1:a:b:c:d"));
}

#[test]
fn what_counts_as_one_address() {
    let of = |s: &str| counted(s.parse().unwrap()).to_string();
    assert_eq!(of("203.0.113.7"), "203.0.113.7");
    assert_eq!(of("::ffff:203.0.113.7"), "203.0.113.7");
    assert_eq!(of("2001:db8:1:1:a:b:c:d"), "2001:db8:1:1::");
    assert_eq!(of("2001:db8:1:2:a:b:c:d"), "2001:db8:1:2::");
}

#[test]
fn a_flood_from_many_networks_keeps_a_short_list() {
    let (web, _) = panel("wait-many");
    for i in 0..(MAX_COUNTED as u32 * 2 + 10) {
        web.failed(IpAddr::V4(std::net::Ipv4Addr::from(i)), 1000);
        assert!(web.failures.lock().unwrap().len() <= MAX_COUNTED);
    }
}

#[tokio::test]
async fn a_client_link_shows_the_running_jobs_of_one_server_and_nothing_else() {
    let (web, dir) = panel("view");
    let session = admin(&web).await;
    web.monitor.set_reading(
            "s1",
            json!({"state": "running", "slots_total": 4, "slots_used": 1, "jobs": [{
                "id": "job-1", "image": "ghcr.io/owner/selenium-worker:1", "job_key": "k-1",
                "label": "Robot 1", "concurrency_key": "secret-ish", "phase": "running", "started_at": 1700000000,
                "cpu_ms": 1200, "memory_peak_bytes": 1048576, "network_bytes": 10,
                "pull_done_bytes": null, "pull_total_bytes": null, "env": {"PASSWORD": "never"}
            }]}),
        );
    web.monitor
        .set_reading("s2", json!({"jobs": [{"id": "other-job"}]}));
    // What comes next (0.2.68): its slots, a pause, its repeats.
    web.monitor.set_upcoming(
            "s1",
            json!({"slots_total": 4, "slots_used": 1, "repeats_waiting": 2, "draining": false, "version": "0.2.68"}),
            json!({"repeats": [
                {"id": "rep-secret-id", "job_key": "queue-a", "label": "Robot 1", "image": "ghcr.io/owner/selenium-worker:1",
                 "concurrency_key": "secret-ish", "state": "running", "runs": 41, "runs_today": 7, "failures": 0, "job": "job-1",
                 "last_exit_code": 3, "last_reason": "exited", "next_at": null, "note": "never-note",
                 "repeat": {"after_secs": 300, "night_hours": "23-04", "night_after_secs": 900}},
                {"id": "rep-2", "job_key": "queue-b", "label": null, "image": "ghcr.io/owner/selenium-worker:1",
                 "state": "waiting", "runs": 3, "failures": 0, "job": "old-job", "next_at": 1700000100,
                 "repeat": {"after_secs": 60}},
                {"id": "rep-3", "job_key": "queue-c", "state": "backoff", "runs": 2, "failures": 4,
                 "next_at": 1700000900, "repeat": {"after_secs": 60}},
                {"id": "rep-4", "job_key": "queue-d", "state": "waiting", "runs": 1, "next_at": 1700000200,
                 "repeat": {"after_secs": 60}}
            ]}),
        );
    let (status, _, made, _) = call(
        &web,
        Call::post(
            "/api/web/shares",
            json!({"server": "s1", "label": "Client A"}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let path = made["path"].as_str().unwrap().to_string();
    let secret = path.trim_start_matches("/v/").to_string();
    let kept = std::fs::read_to_string(dir.join(SHARES_FILE)).unwrap();
    assert!(!kept.contains(&secret), "only the hash is kept");

    // Not a redirect (0.2.62): a page of this site that goes on to
    // /view, so a link tapped in a chat app still sends the cookie.
    let (status, headers, _, hop) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(hop.contains("http-equiv=\"refresh\" content=\"0;url=/view\""));
    assert!(!hop.contains(&secret));
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let view = cookie_from(&headers);
    let (status, _, _, text) = call(&web, Call::get("/view").cookie(&view)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("view.js"));
    // The panel saw it opened, from what kind of browser.
    let (_, _, listed, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
    assert!(listed["shares"][0]["seen"]["at"].is_i64(), "{listed}");
    // Without a cookie, /view says how to open it, not that it is gone.
    let (status, _, _, text) = call(&web, Call::get("/view")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("Abrir no navegador"), "{text}");
    let (status, _, state, text) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(status, StatusCode::OK);
    let mut keys: Vec<&str> = state
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "answers",
            "can",
            "checked_at",
            "expires",
            "jobs",
            "known",
            "now",
            "ok_at",
            "poll_secs",
            "screen",
            "server",
            "upcoming"
        ]
    );
    assert_eq!(state["server"], "Client A");
    let up = &state["upcoming"];
    assert_eq!(
        (
            &up["slots_total"],
            &up["slots_used"],
            &up["repeats_waiting"],
            &up["draining"]
        ),
        (&json!(4), &json!(1), &json!(2), &json!(false))
    );
    let reps = up["repeats"].as_array().unwrap();
    let mut keys: Vec<&str> = reps[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "after_secs",
            "cron",
            "job",
            "job_key",
            "label",
            "next_at",
            "night_after_secs",
            "night_hours",
            "place",
            "ref",
            "runs_today",
            "state"
        ]
    );
    // Today's runs (0.3.0), never the count since it was made.
    assert_eq!(reps[0]["runs_today"], 7);
    assert_eq!(reps[0]["ref"], repeat_ref("rep-secret-id").as_str());
    assert_eq!(
        (&reps[0]["state"], &reps[0]["job"]),
        (&json!("running"), &json!("job-1"))
    );
    // Waiting: its place for the next slot; its last run is not named.
    assert_eq!(
        (&reps[1]["place"], &reps[1]["job"]),
        (&json!(1), &Value::Null)
    );
    // A start that failed is shown as its wait, never as a failure.
    assert_eq!(reps[2]["state"], "interval");
    assert_eq!(reps[3]["place"], 2);
    let job = state["jobs"][0].as_object().unwrap();
    let mut keys: Vec<&str> = job.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "cpu_ms",
            "id",
            "job_key",
            "label",
            "memory_peak_bytes",
            "phase",
            "pull_done_bytes",
            "pull_total_bytes",
            "started_at"
        ]
    );
    assert_eq!(job["label"], "Robot 1", "its name, for the client (0.2.67)");
    for never in [
        "TOKEN-ONE",
        "203.0.113",
        "s2",
        "other-job",
        "secret-ish",
        "never",
        "rep-secret-id",
        "old-job",
        "failures",
        "last_exit_code",
        "exited",
        "0.2.68",
    ] {
        assert!(!text.contains(never), "{never} in {text}");
    }
    // Starting a repeat early (0.3.0): not without the tick; then only a
    // repeat of its server that is not running.
    let advance = |key: &str| Call::post("/view/api/advance", json!({"ref": key})).cookie(&view);
    let waiting = repeat_ref("rep-2");
    assert_eq!(call(&web, advance(&waiting)).await.0, StatusCode::FORBIDDEN);
    let share_id = made["share"]["id"].as_str().unwrap();
    let (status, ..) = call(
        &web,
        Call::post(
            "/api/web/shares/permissions",
            json!({"id": share_id, "can": {"logs": true, "upcoming": false, "advance": true}}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(
        state["can"]["upcoming"], true,
        "advance shows what comes next"
    );
    assert_eq!(state["can"]["advance"], true);
    for (key, want) in [
        ("rep-2".to_string(), StatusCode::NOT_FOUND),
        (repeat_ref("rep-secret-id"), StatusCode::CONFLICT),
        (repeat_ref("rep-of-another-server"), StatusCode::NOT_FOUND),
    ] {
        let (status, _, answer, _) = call(&web, advance(&key)).await;
        assert_eq!(status, want, "{key}: {answer}");
        assert!(answer.get("paused").is_none(), "{answer}");
    }
    // Turned off on /web: nothing of what comes next.
    let (status, ..) = call(
        &web,
        Call::post(
            "/api/web/shares/permissions",
            json!({"id": share_id, "can": {"logs": true, "upcoming": false}}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert!(state.get("upcoming").is_none(), "{state}");
    assert_eq!(state["can"]["upcoming"], false);
    // The link opens nothing of the administrator's.
    for path in [
        "/api/state",
        "/",
        "/web",
        "/api/web/shares",
        "/api/web/access",
    ] {
        let (status, ..) = call(&web, Call::get(path).cookie(&view)).await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::SEE_OTHER,
            "{path}: {status}"
        );
    }
    // Only a job running on its server.
    let (status, ..) = call(&web, Call::get("/view/api/log/other-job").cookie(&view)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Rotated: the old link and its cookie stop at once.
    let id = made["share"]["id"].as_str().unwrap();
    let (status, _, rotated, _) = call(
        &web,
        Call::post("/api/web/shares/rotate", json!({"id": id})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(rotated["path"], made["path"]);
    let (status, ..) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, ..) = call(
        &web,
        Call {
            peer: "198.51.100.20",
            ..Call::get(&path)
        },
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, headers, ..) = call(&web, Call::get(rotated["path"].as_str().unwrap())).await;
    assert_eq!(status, StatusCode::OK);
    let view = cookie_from(&headers);
    // Revoked: gone.
    let (status, ..) = call(
        &web,
        Call::post("/api/web/shares/revoke", json!({"id": id})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, ..) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Every visit is in the log, never a secret or a cookie.
    let (status, _, log, text) = call(&web, Call::get("/api/web/access").cookie(&session)).await;
    assert_eq!(status, StatusCode::OK);
    let whats: Vec<&str> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["what"].as_str())
        .collect();
    for what in ["login", "link_opened", "view", "link_refused"] {
        assert!(whats.contains(&what), "{what} not in {whats:?}");
    }
    assert!(whats.iter().any(|w| w.starts_with("link_rotated:")));
    assert!(whats.iter().any(|w| w.starts_with("link_revoked:")));
    let file = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(!file.contains(&secret));
    assert!(!file.contains(session.split('=').nth(1).unwrap()));
    assert!(!text.contains(&secret));
}

/// A raw request to the screens' listener: the head and body read so
/// far, and the socket, still open after a 101.
pub(super) async fn raw(host: &str, text: &str) -> (String, tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(host).await.unwrap();
    socket.write_all(text.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        seen.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&seen).to_string();
        if read == 0
            || text.contains("RFB 003.008\n")
            || (!text.contains(" 101 ") && text.contains("\r\n\r\n") && read < buffer.len())
        {
            return (text, socket);
        }
    }
}

pub(super) fn header_of<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// What the job got through the proxy: the fake noVNC sends back every
/// byte it is given.
async fn echoed(socket: &mut tokio::net::TcpStream, want: usize) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut got = Vec::new();
    let mut buffer = [0u8; 256];
    while got.len() < want {
        let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert!(read > 0, "closed after {got:?}");
        got.extend_from_slice(&buffer[..read]);
    }
    got
}

#[tokio::test]
async fn a_link_watches_a_screen_on_its_own_name_and_never_drives_it() {
    use crate::viewonly::tests::{browser, payloads, HANDSHAKE, KEY, POINTER, UPDATE};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (url, launcher, mock) = crate::monitor::tests::worker_with(30, "screen_view = true").await;
    let novnc = crate::api::tests::fake_novnc().await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let job: Value = http
        .post(format!("{url}/v1/jobs"))
        .bearer_auth(crate::monitor::tests::TOKEN)
        .json(&json!({"image": "alpine", "command": ["sleep", "30"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let job = job["id"].as_str().unwrap().to_string();
    launcher.settled().await;
    mock.set_screen(&job, novnc).await;

    let dir = temp_dir("screen");
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": [{"name": "s1", "url": url, "token": crate::monitor::tests::TOKEN}]})
            .to_string(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shost = listener.local_addr().unwrap().to_string();
    let name = parse_screen_url(&format!("http://{shost}/")).unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), name).unwrap();
    let app = screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    web.monitor
        .set_reading("s1", json!({"jobs": [{"id": job, "image": "alpine"}]}));

    let session = admin(&web).await;
    let (status, _, state, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["web_screen"], true);
    let (status, _, made, _) = call(
        &web,
        Call::post(
            "/api/web/shares",
            json!({"server": "s1", "label": "Client A", "can": {"logs": true, "screen": true}}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(
        made["share"]["can"],
        json!({"logs": true, "screen": true, "control": false, "cancel": false, "upcoming": true, "advance": false})
    );
    let share = made["share"]["id"].as_str().unwrap().to_string();
    let (_, headers, ..) = call(&web, Call::get(made["path"].as_str().unwrap())).await;
    let view = cookie_from(&headers);
    let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(state["screen"], true);
    assert_eq!(state["can"]["control"], false);
    // Environment names and edits belong only to the administrator.
    for path in [
        "/api/automations/manage",
        "/api/automations/validate",
        "/api/repeats/environment",
        "/api/repeats/environment/save",
    ] {
        for request in [
            Call::post(path, json!({})),
            Call::post(path, json!({})).cookie(&view),
        ] {
            assert_eq!(
                call(&web, request).await.0,
                StatusCode::UNAUTHORIZED,
                "{path}"
            );
        }
    }

    // Not allowed: cancelling, and a job that is not running there.
    let (status, ..) = call(
        &web,
        Call::post("/view/api/cancel", json!({"id": job})).cookie(&view),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, ..) = call(
        &web,
        Call::post("/view/api/screen", json!({"id": "other"})).cookie(&view),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let ticket = |view: String| {
        let web = web.clone();
        let job = job.clone();
        async move {
            let (status, _, made, _) = call(
                &web,
                Call::post("/view/api/screen", json!({"id": job})).cookie(&view),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{made}");
            made["url"].as_str().unwrap().to_string()
        }
    };
    let url_of = ticket(view.clone()).await;
    let path = url_of
        .strip_prefix(&format!("http://{shost}"))
        .unwrap()
        .to_string();
    assert!(path.starts_with("/t/"), "{url_of}");
    let get = |path: &str, cookie: &str| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: {shost}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        )
    };
    // Only on the screens' name.
    let (head, _) = raw(
        &shost,
        &format!("GET {path} HTTP/1.1\r\nHost: panel.example.com\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let request = Request::builder()
        .uri("/api/state")
        .header(header::HOST, &shost)
        .header(header::COOKIE, &session)
        .body(Body::empty())
        .unwrap();
    let response = router(web.clone()).oneshot(request).await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "the panel is never on the screens' name"
    );

    // The ticket, once.
    let (head, _) = raw(&shost, &get(&path, "")).await;
    assert!(head.starts_with("HTTP/1.1 303"), "{head}");
    let set = header_of(&head, "set-cookie").unwrap().to_string();
    assert!(
        set.starts_with("__Host-sar_screen=") && set.contains("HttpOnly") && set.contains("Secure"),
        "{set}"
    );
    let screen_cookie = set.split(';').next().unwrap().to_string();
    let location = header_of(&head, "location").unwrap().to_string();
    assert!(location.contains("view_only=1"), "{location}");
    let id = location.split('/').nth(2).unwrap().to_string();
    let (head, _) = raw(&shost, &get(&path, "")).await;
    assert!(head.starts_with("HTTP/1.1 404"), "used once: {head}");

    // noVNC's files, for this browser only, never out of the job's screen.
    let file = format!("/x/{id}/app/ui.js");
    let (head, _) = raw(&shost, &get(&file, "")).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let (head, _) = raw(&shost, &get(&file, "__Host-sar_screen=00")).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let (head, _) = raw(&shost, &get(&file, &screen_cookie)).await;
    assert!(
        head.starts_with("HTTP/1.1 200") && head.ends_with("novnc /app/ui.js"),
        "{head}"
    );
    let (head, _) = raw(
        &shost,
        &get(&format!("/x/{id}/%2e%2e/%2e%2e/health"), &screen_cookie),
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 400"), "{head}");

    let upgrade = |id: &str, origin: &str| {
        format!(
            "GET /x/{id}/websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: {origin}\r\n\
                 Cookie: {screen_cookie}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13\r\n\
                 Sec-WebSocket-Protocol: binary\r\n\r\n"
        )
    };
    let (head, _) = raw(&shost, &upgrade(&id, "https://panel.example.com")).await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");
    let (head, mut socket) = raw(&shost, &upgrade(&id, &format!("http://{shost}"))).await;
    assert!(
        head.starts_with("HTTP/1.1 101") && head.ends_with("RFB 003.008\n"),
        "{head}"
    );
    // The mouse and the keyboard never reach the job.
    let mut sent = HANDSHAKE.to_vec();
    sent.extend(KEY);
    sent.extend(UPDATE);
    sent.extend(POINTER);
    socket.write_all(&browser(0x2, &sent)).await.unwrap();
    let mut want = HANDSHAKE.to_vec();
    want.extend(UPDATE);
    let got = echoed(&mut socket, 6 + want.len()).await;
    assert_eq!(payloads(&got), vec![(0x2, want)]);

    // The link no longer allows the screen: the connection ends.
    let (status, ..) = call(
        &web,
        Call::post(
            "/api/web/shares/permissions",
            json!({"id": share, "can": {"logs": true, "cancel": true}}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = [0u8; 16];
    let read = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buffer))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(read, 0, "the screen closes");
    let (head, _) = raw(&shost, &get(&file, &screen_cookie)).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    let (status, ..) = call(
        &web,
        Call::post("/view/api/screen", json!({"id": job})).cookie(&view),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // With control: what the browser sends reaches the job as it is.
    let (status, ..) = call(
        &web,
        Call::post(
            "/api/web/shares/permissions",
            json!({"id": share, "can": {"control": true, "cancel": true}}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let path = ticket(view.clone())
        .await
        .strip_prefix(&format!("http://{shost}"))
        .unwrap()
        .to_string();
    let (head, _) = raw(&shost, &get(&path, &screen_cookie)).await;
    assert!(
        header_of(&head, "set-cookie")
            .unwrap()
            .starts_with(&screen_cookie),
        "{head}"
    );
    let location = header_of(&head, "location").unwrap().to_string();
    assert!(!location.contains("view_only"), "{location}");
    let id = location.split('/').nth(2).unwrap().to_string();
    let (head, mut socket) = raw(&shost, &upgrade(&id, &format!("http://{shost}"))).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let frame = browser(0x2, &sent);
    socket.write_all(&frame).await.unwrap();
    assert_eq!(echoed(&mut socket, frame.len()).await, frame);

    // The administrator takes control too, on the same name.
    let (status, _, made, _) = call(
        &web,
        Call::post("/api/screen", json!({"name": "s1", "id": job})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert!(made["url"]
        .as_str()
        .unwrap()
        .starts_with(&format!("http://{shost}/t/")));

    // Cancel, now allowed; the administrator's words stay theirs.
    let (status, _, answer, _) = call(
        &web,
        Call::post("/view/api/cancel", json!({"id": job})).cookie(&view),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, _, log, _) = call(&web, Call::get("/api/web/access").cookie(&session)).await;
    let whats: Vec<String> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["what"].as_str().map(str::to_string))
        .collect();
    for want in [
        format!("screen:{job}"),
        format!("screen_opened:s1/{job}:watch"),
        format!("screen_opened:s1/{job}:control"),
        format!("cancel:{job}"),
        format!("link_permissions:{share}:logs+cancel+upcoming"),
        "screen_refused".to_string(),
    ] {
        assert!(whats.contains(&want), "{want} not in {whats:?}");
    }
    let file = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(!file.contains(screen_cookie.split('=').nth(1).unwrap()));
    assert!(!file.contains(path.trim_start_matches("/t/")));
    assert!(!file.contains(crate::monitor::tests::TOKEN));
}

#[tokio::test]
async fn a_watch_link_opens_its_runs_screen_only_while_it_runs() {
    let (url, launcher, mock) = crate::monitor::tests::worker_with(30, "screen_view = true").await;
    let novnc = crate::api::tests::fake_novnc().await;
    let dir = temp_dir("watch");
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": [{"name": "s1", "url": url, "token": crate::monitor::tests::TOKEN}]})
            .to_string(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let shost = listener.local_addr().unwrap().to_string();
    let name = parse_screen_url(&format!("http://{shost}/")).unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), name).unwrap();
    let app = screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let session = admin(&web).await;
    let push = |request: Value| {
        let web = web.clone();
        let session = session.clone();
        async move {
            call(
                &web,
                Call::post("/api/push", json!({"name": "s1", "request": request})).cookie(&session),
            )
            .await
        }
    };

    // Refused before anything is sent: no job_key, a repeat, the key.
    for (request, word) in [
        (
            json!({"image": "alpine", "env": {"W": "{watch}"}}),
            "job_key",
        ),
        (
            json!({"image": "alpine", "job_key": "r-{run}", "env": {"W": "{watch}"}, "repeat": {"after_secs": 60}}),
            "repeat",
        ),
        (
            json!({"image": "alpine", "job_key": "r-{watch}"}),
            "env only",
        ),
        // 0.3.0: nor in the command, which ps and docker inspect show.
        (
            json!({"image": "alpine", "job_key": "r-1", "command": ["sh", "-c", "echo {watch}"]}),
            "not in the command",
        ),
    ] {
        let (status, _, answer, _) = push(request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert!(answer["error"].as_str().unwrap().contains(word), "{answer}");
    }
    assert_eq!(mock.start_count().await, 0);

    let request = json!({"image": "alpine", "command": ["sleep", "30"], "job_key": "run-once",
            "env": {"WATCH_URL": "{watch}", "OTHER": "plain"}});
    let (status, _, pushed, _) = push(request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{pushed}");
    assert_eq!(pushed["accepted"], 1, "{pushed}");
    assert!(
        !pushed.to_string().contains("/w/"),
        "the page never gets it"
    );
    let job = pushed["jobs"][0]["id"].as_str().unwrap().to_string();
    launcher.settled().await;
    mock.set_screen(&job, novnc).await;
    let env = mock.specs().await.last().unwrap().env.clone();
    let link = env
        .iter()
        .find_map(|e| e.strip_prefix("WATCH_URL="))
        .unwrap()
        .to_string();
    let secret = link
        .strip_prefix("https://panel.example.com/w/")
        .unwrap()
        .to_string();
    assert_eq!(secret.len(), 64, "{link}");
    let path = format!("/w/{secret}");
    // Reuse keeps `{watch}`, never the link.
    let sent = std::fs::read_to_string(dir.join(crate::monitor::SENT_FILE)).unwrap();
    assert!(sent.contains("{watch}") && !sent.contains(&secret));
    let file = std::fs::read_to_string(dir.join(crate::watch::FILE)).unwrap();
    assert!(!file.contains(&secret));
    // The same job_key again is the job that ran: no second link.
    let (_, _, again, _) = push(request).await;
    assert_eq!(again["already_there"], 1, "{again}");
    let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
    assert_eq!(listed["watches"].as_array().unwrap().len(), 1, "{listed}");
    assert!(!listed.to_string().contains(&secret));

    // Not listed as running yet: it waits, and opens nothing.
    web.monitor.set_reading("s1", json!({"jobs": []}));
    let (status, _, _, text) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("not started yet"), "{text}");
    let (status, headers, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], path.as_str());

    // Running: on to its screen, to watch only.
    web.monitor.set_reading(
        "s1",
        json!({"jobs": [{"id": job, "image": "alpine", "job_key": "run-once"}]}),
    );
    web.sweep_watches(crate::status::now_unix());
    let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
    assert_eq!(listed["watches"][0]["state"], "running", "{listed}");
    let (status, _, _, text) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains(&format!("url={path}/open")), "{text}");
    let (status, headers, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let ticket = headers[header::LOCATION].to_str().unwrap().to_string();
    let ticket = ticket
        .strip_prefix(&format!("http://{shost}"))
        .unwrap()
        .to_string();
    assert!(ticket.starts_with("/t/"), "{ticket}");
    let (head, _) = raw(
        &shost,
        &format!("GET {ticket} HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 303"), "{head}");
    let location = header_of(&head, "location").unwrap().to_string();
    assert!(location.contains("view_only=1"), "{location}");
    let cookie = header_of(&head, "set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let id = location.split('/').nth(2).unwrap().to_string();
    let file = format!("/x/{id}/app/ui.js");
    let get = |cookie: &str| {
        format!(
            "GET {file} HTTP/1.1\r\nHost: {shost}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"
        )
    };
    let (head, _) = raw(&shost, &get(&cookie)).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    // Its screen open now: the list says when and how many (0.2.67).
    let upgrade = format!(
        "GET /x/{id}/websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: http://{shost}\r\n\
             Cookie: {cookie}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    let (head, mut socket) = raw(&shost, &upgrade).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
    assert_eq!(listed["watches"][0]["watching"], 1, "{listed}");
    assert!(listed["watches"][0]["opened"]["at"].is_i64(), "{listed}");
    assert_eq!(listed["watches"][0]["opened"]["phone"], false);

    // A robot opening it again and again: a few tickets at once, no more.
    let mut held = 0;
    for _ in 0..WATCH_TICKETS + 2 {
        let (status, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            held += 1;
        }
    }
    assert_eq!(held, 2, "{WATCH_TICKETS} live tickets at most");

    // The job ends: the link ends, and its screen closes.
    web.monitor.set_reading("s1", json!({"jobs": []}));
    web.sweep_watches(crate::status::now_unix());
    let (status, ..) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::GONE);
    let (status, ..) = call(&web, Call::get(&format!("{path}/open"))).await;
    assert_eq!(status, StatusCode::GONE);
    let (head, _) = raw(&shost, &get(&cookie)).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    use tokio::io::AsyncReadExt;
    let mut buffer = [0u8; 64];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::timeout_at(deadline, socket.read(&mut buffer))
        .await
        .unwrap()
        .unwrap_or(0)
        > 0
    {}
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
    assert_eq!(listed["watches"][0]["state"], "ended", "{listed}");
    assert_eq!(
        listed["watches"][0]["watching"], 0,
        "the screen closed: {listed}"
    );

    // A wrong one counts with the wrong links.
    let (status, ..) = call(&web, Call::get(&format!("/w/{}", "0".repeat(64)))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, log, _) = call(&web, Call::get("/api/web/access").cookie(&session)).await;
    let whats: Vec<String> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} {}",
                e["who"].as_str().unwrap(),
                e["what"].as_str().unwrap()
            )
        })
        .collect();
    let wid = listed["watches"][0]["id"].as_str().unwrap();
    for want in [
        format!("watch:{wid} watch_waiting"),
        format!("watch:{wid} watch_opened"),
        format!("watch:{wid} screen_opened:s1/{job}:watch"),
        format!("watch:{wid} watch_ended"),
        "watch watch_refused".to_string(),
    ] {
        assert!(whats.contains(&want), "{want} not in {whats:?}");
    }
    let access = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(!access.contains(&secret));
}

#[tokio::test]
async fn watch_is_refused_where_there_is_no_screen() {
    let (web, _dir) = panel("watch-none");
    let session = admin(&web).await;
    let (status, _, answer, _) = call(
            &web,
            Call::post(
                "/api/push",
                json!({"name": "s1", "request": {"image": "alpine", "job_key": "k-{run}", "env": {"W": "{watch}"}}}),
            )
            .cookie(&session),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("--screen-url"));
    let (_, _, listed, _) = call(&web, Call::get("/api/web/watches").cookie(&session)).await;
    assert_eq!(listed["screen"], false);
}

#[tokio::test]
async fn an_expired_link_opens_nothing() {
    let (web, _dir) = panel("expired");
    let session = admin(&web).await;
    let (_, _, made, _) = call(
        &web,
        Call::post("/api/web/shares", json!({"server": "s1", "days": 1})).cookie(&session),
    )
    .await;
    assert!(
        made["error"].as_str().unwrap().contains("client's name"),
        "{made}"
    );
    let (_, _, made, _) = call(
        &web,
        Call::post(
            "/api/web/shares",
            json!({"server": "s1", "label": "A", "days": 1}),
        )
        .cookie(&session),
    )
    .await;
    let path = made["path"].as_str().unwrap().to_string();
    let (_, headers, ..) = call(&web, Call::get(&path)).await;
    let view = cookie_from(&headers);
    web.shares.lock().unwrap()[0].expires = Some(crate::status::now_unix() - 1);
    let (status, _, _, text) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(text.contains("venceu em"), "{text}");
    // The browser that opened it before is told the same.
    let (_, _, _, text) = call(&web, Call::get("/view").cookie(&view)).await;
    assert!(text.contains("expired on"), "{text}");
    let (status, ..) = call(
        &web,
        Call::post("/api/web/shares", json!({"server": "nope"})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
fn the_address_is_the_proxys_word_only_from_a_trusted_proxy() {
    let monitor = Monitor::open(&temp_dir("ip"), None).unwrap();
    let web = Web::open(
        monitor,
        &temp_dir("ip2"),
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-for", "203.0.113.5, 10.0.0.2".parse().unwrap());
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert_eq!(web.client_ip(ip("127.0.0.1"), &headers), ip("203.0.113.5"));
    assert_eq!(
        web.client_ip(ip("::ffff:172.18.0.3"), &headers),
        ip("203.0.113.5")
    );
    // From the Internet, the header is the visitor's own word.
    assert_eq!(
        web.client_ip(ip("198.51.100.1"), &headers),
        ip("198.51.100.1")
    );
    // A forged first entry does not win over what the proxy appended.
    headers.insert("x-forwarded-for", "10.9.9.9, 198.51.100.2".parse().unwrap());
    assert_eq!(web.client_ip(ip("127.0.0.1"), &headers), ip("198.51.100.2"));
    assert!(parse_trust("10.0.0.0/33").is_err());
    assert_eq!(parse_trust("none").unwrap(), vec![]);
    assert_eq!(parse_trust("172.18.0.0/16, 10.0.0.5").unwrap().len(), 2);
}

#[test]
fn the_access_log_keeps_thirty_days() {
    let (web, dir) = panel("prune");
    let now = 1_800_000_000;
    let old = json!({"at": now - 31 * 86_400, "ip": "198.51.100.1", "who": "admin", "what": "login", "agent": ""});
    let new = json!({"at": now - 29 * 86_400, "ip": "198.51.100.1", "who": "admin", "what": "login", "agent": ""});
    std::fs::write(dir.join(ACCESS_FILE), format!("{old}\n{new}\nnot json\n")).unwrap();
    assert_eq!(web.prune_access(now), 1);
    let text = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(text.contains(&(now - 29 * 86_400).to_string()));
}

/// Issue #106: a link is bound to its server's address and token, not
/// to its name. A save, a restore or a removal that changes them pauses
/// it, says so first, and only the administrator's confirm resumes it.
#[tokio::test]
async fn a_link_pauses_when_its_server_changes_until_it_is_confirmed() {
    let (web, _dir) = panel("bound");
    let session = admin(&web).await;
    web.monitor
        .set_reading("s1", json!({"jobs": [{"id": "s1-job"}]}));
    web.monitor
        .set_reading("s2", json!({"jobs": [{"id": "s2-job"}]}));
    let (_, _, made, _) = call(
        &web,
        Call::post(
            "/api/web/shares",
            json!({"server": "s1", "label": "Client A", "can": {"logs": true, "cancel": true}}),
        )
        .cookie(&session),
    )
    .await;
    let id = made["share"]["id"].as_str().unwrap().to_string();
    assert_eq!(made["share"]["state"], "live");
    let (_, headers, _, _) = call(&web, Call::get(made["path"].as_str().unwrap())).await;
    let view = cookie_from(&headers);
    let state = |web: Arc<Web>, view: String| async move {
        call(&web, Call::get("/view/api/state").cookie(&view)).await
    };
    assert_eq!(state(web.clone(), view.clone()).await.0, StatusCode::OK);

    // A restore that points the name s1 at s2's machine: the preview
    // says which links would pause, before anything changes.
    let (_, _, plain, _) = call(&web, Call::post("/api/export", json!({})).cookie(&session)).await;
    let mut swapped = plain.clone();
    let s2_url = plain["servers"][1]["url"].clone();
    let s2_token = plain["servers"][1]["token"].clone();
    swapped["servers"][0]["url"] = s2_url;
    swapped["servers"][0]["token"] = s2_token;
    let (status, _, preview, _) = call(
        &web,
        Call::post(
            "/api/import",
            json!({"file": swapped, "replace": true, "preview": true}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["moved"], json!(["s1"]));
    assert_eq!(preview["links_paused"], json!(["Client A (s1)"]));
    let (status, _, done, _) = call(
        &web,
        Call::post("/api/import", json!({"file": swapped, "replace": true})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{done}");

    // The old client sees nothing of the new machine, and cancels nothing.
    web.monitor
        .set_reading("s1", json!({"jobs": [{"id": "s2-job"}]}));
    let (status, _, answer, _) = state(web.clone(), view.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["paused"], true);
    let (status, ..) = call(
        &web,
        Call::post("/view/api/cancel", json!({"id": "s2-job"})).cookie(&view),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, ..) = call(&web, Call::get("/view/api/log/s2-job").cookie(&view)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // The page itself still opens: it says why and waits.
    assert_eq!(
        call(&web, Call::get("/view").cookie(&view)).await.0,
        StatusCode::OK
    );
    let (_, _, list, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
    assert_eq!(list["shares"][0]["state"], "paused");

    // The administrator confirms it for the address the name has now.
    let (status, _, confirmed, _) = call(
        &web,
        Call::post("/api/web/shares/confirm", json!({"id": id})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");
    assert_eq!(confirmed["share"]["state"], "live");
    assert_eq!(state(web.clone(), view.clone()).await.0, StatusCode::OK);

    // A save with another token pauses it again, and says so.
    let (status, _, saved, _) = call(
            &web,
            Call::post(
                "/api/servers",
                json!({"name": "s1", "url": "https://203.0.113.11:8787", "token": "TOKEN-NEW-0123456789", "fingerprint": "AA".repeat(32)}),
            )
            .cookie(&session),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["links_paused"], json!(["Client A"]));
    assert_eq!(
        state(web.clone(), view.clone()).await.0,
        StatusCode::CONFLICT
    );

    // Removed: nothing to confirm it to; a new s1 does not resume it.
    let (_, _, removed, _) = call(
        &web,
        Call::post("/api/servers/remove", json!({"name": "s1"})).cookie(&session),
    )
    .await;
    assert_eq!(removed["links_paused"], json!([]), "already paused");
    // 0.4.7: the access log says on what each action was, by name.
    let log = std::fs::read_to_string(web.dir.join(ACCESS_FILE)).unwrap();
    let on: Vec<(String, String)> = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|l| l["target"].is_string())
        .map(|l| {
            let said = |k: &str| l[k].as_str().unwrap().to_string();
            (said("what"), said("target"))
        })
        .collect();
    let has = |what: &str, target: &str| on.contains(&(what.into(), target.into()));
    assert!(has("POST /api/servers", "s1"), "{on:?}");
    assert!(has("POST /api/servers/remove", "s1"), "{on:?}");
    assert!(!log.contains("TOKEN-NEW") && !log.contains("203.0.113.11"));
    let (_, _, list, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
    assert_eq!(list["shares"][0]["state"], "removed");
    let (status, ..) = call(
        &web,
        Call::post("/api/web/shares/confirm", json!({"id": id})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    call(
            &web,
            Call::post(
                "/api/servers",
                json!({"name": "s1", "url": "https://203.0.113.10:8787", "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)}),
            )
            .cookie(&session),
        )
        .await;
    let (_, _, list, _) = call(&web, Call::get("/api/web/shares").cookie(&session)).await;
    assert_eq!(list["shares"][0]["state"], "paused");

    // Every link of a server, at once.
    let (_, _, gone, _) = call(
        &web,
        Call::post("/api/web/shares/revoke-server", json!({"server": "s1"})).cookie(&session),
    )
    .await;
    assert_eq!(gone["revoked"], 1);
    assert_eq!(
        state(web.clone(), view.clone()).await.0,
        StatusCode::UNAUTHORIZED
    );
}

/// A link of 0.2.57 has no identity: it is bound to the server its
/// name names when the panel starts.
#[test]
fn a_link_of_0_2_57_is_bound_at_the_first_start() {
    let (web, dir) = panel("bound-old");
    let old = json!([
        {"id": "aaaa0001", "server": "s1", "label": "A", "sha256": "0".repeat(64), "created": 1, "can": {"logs": true, "screen": false, "control": false, "cancel": false}},
        {"id": "aaaa0002", "server": "gone", "label": "B", "sha256": "1".repeat(64), "created": 1}
    ]);
    drop(web);
    std::fs::write(dir.join(SHARES_FILE), old.to_string()).unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, Vec::new(), None).unwrap();
    let shares = web.shares.lock().unwrap().clone();
    let now = crate::status::now_unix();
    assert_eq!(web.state_of(&shares[0], now), "live");
    assert_eq!(web.state_of(&shares[1], now), "removed");
    let kept = std::fs::read_to_string(dir.join(SHARES_FILE)).unwrap();
    assert!(kept.contains("\"bound\""));
    assert!(!kept.contains("TOKEN-ONE"), "a hash, never the token");
}

/// 0.4.7: names and ids only, whatever else the body holds.
#[test]
fn an_actions_target_is_the_names_in_it_and_never_a_value() {
    let (web, dir) = panel("target");
    web.monitor.set_upcoming(
        "s1",
        json!({}),
        json!({"repeats": [{"id": "0123456789abcdef", "job_key": "acme_daily"}]}),
    );
    let on = |body: Value| target_in(&web.monitor, &body);
    for (body, said) in [
        (
            json!({"name": "s1", "id": "0123456789abcdef"}),
            "s1 · acme_daily (0123456789ab)",
        ),
        (json!({"name": "s1", "id": "ffff"}), "s1 · ffff"),
        (json!({"name": "s1", "draining": true}), "s1 · pause"),
        (
            json!({"name": "s1", "id": "ffff", "to": "s2", "test": true}),
            "s1 · ffff · → s2",
        ),
        (
            json!({"name": "s1", "id": "ffff", "act": "keep"}),
            "s1 · ffff · keep",
        ),
        (
            json!({"names": ["s1", "s2"], "restart": true}),
            "s1 · s2 · restart",
        ),
        (json!({"name": "PORTAL", "value": "fake-secret"}), "PORTAL"),
        (
            json!({"name": "s1", "robot": "ACME-1", "path": "fake-secret.pdf"}),
            "s1 · ACME-1",
        ),
        (
            json!({"name": "s1", "shared": true, "path": "x"}),
            "s1 · shared",
        ),
        (json!({"copy": "1700000000-change"}), "1700000000-change"),
        (
            json!({"copy": "1700000000-change", "preview": true}),
            "1700000000-change · preview",
        ),
        (
            json!({"name": "s1", "url": "https://203.0.113.9", "token": "fake-secret",
                    "request": {"env": {"A": "fake-secret"}}, "password": "fake-secret"}),
            "s1",
        ),
    ] {
        assert_eq!(on(body).as_deref(), Some(said));
    }
    assert_eq!(on(json!({"password": "fake-secret", "file": {}})), None);
    assert_eq!(on(json!({"name": "a\nb"})), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Issue #106: wrong tries cannot fill the disk. A blocked address
/// writes its first `429` and then the 10th, 100th...; the file keeps
/// its newest half past `ACCESS_MAX_BYTES`; the page reads its end.
#[tokio::test]
async fn wrong_links_cannot_fill_the_access_log() {
    let (web, dir) = panel("flood");
    for _ in 0..2000 {
        call(&web, Call::get(&format!("/v/{}", "f".repeat(64)))).await;
    }
    let text = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    let whats: Vec<String> = text
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["what"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        whats.iter().filter(|w| *w == "link_refused").count(),
        MAX_FAILURES as usize
    );
    let blocked: Vec<&String> = whats
        .iter()
        .filter(|w| w.starts_with("link_blocked"))
        .collect();
    assert_eq!(
        blocked,
        [
            "link_blocked",
            "link_blocked x10",
            "link_blocked x100",
            "link_blocked x1000"
        ]
    );
    let wrong = wrong_by_address(&web.access_page(false), 0);
    assert_eq!(wrong.len(), 1);
    assert_eq!(wrong[0]["refused"], MAX_FAILURES);
    assert_eq!(wrong[0]["blocked"], 1000);

    // Past the cap, the newest half stays, from a whole line.
    let line = json!({"at": crate::status::now_unix(), "ip": "198.51.100.9", "who": "link", "what": "link_refused", "agent": "x".repeat(150)}).to_string() + "\n";
    let lines = (ACCESS_MAX_BYTES as usize / line.len()) + 10;
    std::fs::write(dir.join(ACCESS_FILE), line.repeat(lines)).unwrap();
    web.note(
        "198.51.100.10".parse().unwrap(),
        &HeaderMap::new(),
        "admin",
        "login",
    );
    let len = std::fs::metadata(dir.join(ACCESS_FILE)).unwrap().len();
    assert!(len <= ACCESS_MAX_BYTES / 2 + 1024, "{len}");
    let text = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(text
        .lines()
        .all(|l| serde_json::from_str::<Value>(l).is_ok()));
    assert!(
        text.ends_with("\"login\",\"who\":\"admin\"}\n") || text.contains("\"what\":\"login\"")
    );
    // The page reads only the end: its newest line first.
    let page = web.access_page(false);
    assert_eq!(page[0]["what"], "login");
    assert!(page.len() <= ACCESS_PAGE);
    assert!(read_tail(&dir.join(ACCESS_FILE), 1000).len() <= 1000);
}

/// The compose file names the image of this release, not `latest`, as
/// the relay's does (`relay::tests`): an update is the operator's.
#[test]
fn the_compose_file_names_this_release() {
    let compose = include_str!("../../examples/monitor/compose.yml");
    let image = format!(
        "ghcr.io/nailtongomes/shutup-and-run-monitor:{}",
        env!("CARGO_PKG_VERSION")
    );
    assert!(
        compose.contains(&image),
        "examples/monitor/compose.yml: {image}"
    );
}

#[tokio::test]
async fn the_analysis_link_is_on_changes_every_day_and_names_nothing() {
    let (web, dir) = panel("analysis");
    // On from the first start, with a key of its own, mode 600.
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(ANALYSIS_FILE)).unwrap()).unwrap();
    assert_eq!(file["key"].as_str().unwrap().len(), 64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(ANALYSIS_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Only the administrator sees today's link.
    let (status, _, _, _) = call(&web, Call::get("/api/web/analysis")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let session = admin(&web).await;
    let (_, _, info, _) = call(&web, Call::get("/api/web/analysis").cookie(&session)).await;
    assert_eq!(info["on"], true);
    let path = info["path"].as_str().unwrap().to_string();
    assert_eq!(path.len(), "/a/".len() + 64);
    let now = crate::status::now_unix();
    let key = file["key"].as_str().unwrap();
    assert_eq!(
        path,
        format!(
            "/a/{}",
            crate::analysis::secret_of(key.as_bytes(), crate::analysis::day_of(now))
        )
    );

    web.monitor.set_reading(
            "s1",
            json!({"jobs": [{"id": "s1-job", "job_key": "CPF-000.000.000-00", "concurrency_key": "client-a",
                "image": "ghcr.io/acme/robot:1", "phase": "running", "started_at": now - 60}]}),
        );
    let (_, _, made, _) = call(
        &web,
        Call::post(
            "/api/web/shares",
            json!({"server": "s1", "label": "Cliente Acme", "can": {"logs": true, "cancel": true}}),
        )
        .cookie(&session),
    )
    .await;
    assert!(made["path"].is_string());

    // `?ended=0`: the page's last reading only, no call to a server.
    let today = format!("{path}?ended=0");
    let (status, headers, body, text) = call(&web, Call::get(&today)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers["x-robots-tag"], "noindex, nofollow");
    for secret in [
        "203.0.113.",
        "TOKEN-ONE",
        "TOKEN-TWO",
        "Cliente Acme",
        "CPF-",
        "client-a",
        "s1-job",
        "acme",
        "\"s1\"",
        "\"s2\"",
        key,
        &path[3..],
        "198.51.100.",
    ] {
        assert!(!text.contains(secret), "{secret} in the analysis");
    }
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    let servers = body["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert!(servers[0]["id"].as_str().unwrap().starts_with("s-"));
    assert_ne!(servers[0]["id"], servers[1]["id"]);
    assert_eq!(servers[0]["running"]["rows"].as_array().unwrap().len(), 1);
    let (status, _, small, compact_text) =
        call(&web, Call::get(&format!("{path}?compact=1"))).await;
    assert_eq!(status, StatusCode::OK);
    for report in [&small, &body] {
        crate::contract::check_value_schema("analysis-report.schema.json", report);
    }
    assert_eq!(small["summary"], body["summary"]);
    assert_eq!(small["servers"][0]["id"], servers[0]["id"]);
    assert!(!compact_text.contains("rows"));
    for secret in [
        "TOKEN-ONE",
        "Cliente Acme",
        "s1-job",
        "acme",
        "203.0.113.",
        key,
    ] {
        assert!(!compact_text.contains(secret));
    }
    assert_eq!(body["panel"]["links"]["total"], 1);
    assert_eq!(body["panel"]["links"]["by_state"]["live"], 1);
    assert_eq!(body["panel"]["links"]["allowing"]["cancel"], 1);
    assert!(body["about"].as_array().unwrap().len() > 3);
    // What the panel noticed rides along, pseudonymous like the rest.
    let observation = &body["observation"];
    assert!(observation["findings"].is_array(), "{observation}");
    assert_eq!(observation["hour_columns"][0], "hour");
    assert_eq!(observation["base_days"], crate::observe::BASE_DAYS);
    // Every visit is in the access log, as "analysis", never the secret.
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(log.contains("\"what\":\"analysis_opened\""));
    assert!(!log.contains(&path[3..]));
    // The pseudonyms hold while the key does.
    let (_, _, again, _) = call(&web, Call::get(&today)).await;
    assert_eq!(again["servers"][0]["id"], servers[0]["id"]);

    // A new key: the old link stops at once, and the pseudonyms change.
    let (_, _, rotated, _) = call(
        &web,
        Call::post("/api/web/analysis/rotate", json!({})).cookie(&session),
    )
    .await;
    let new_path = rotated["path"].as_str().unwrap().to_string();
    assert_ne!(new_path, path);
    assert_eq!(call(&web, Call::get(&today)).await.0, StatusCode::NOT_FOUND);
    let (status, _, fresh, _) = call(&web, Call::get(&format!("{new_path}?ended=0"))).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(fresh["servers"][0]["id"], servers[0]["id"]);

    // Off: refused, today's included; on again: the same link.
    let (_, _, off, _) = call(
        &web,
        Call::post("/api/web/analysis", json!({"on": false})).cookie(&session),
    )
    .await;
    assert_eq!(off["on"], false);
    assert!(off["path"].is_null());
    let fresh_path = format!("{new_path}?ended=0");
    assert_eq!(
        call(&web, Call::get(&fresh_path)).await.0,
        StatusCode::NOT_FOUND
    );
    call(
        &web,
        Call::post("/api/web/analysis", json!({"on": true})).cookie(&session),
    )
    .await;
    assert_eq!(call(&web, Call::get(&fresh_path)).await.0, StatusCode::OK);

    // Wrong ones count with the links' and the credential's: ten from
    // one address, and the next wrong one waits; a right one still opens.
    let mut wrong =
        Call::get("/a/0000000000000000000000000000000000000000000000000000000000000000");
    wrong.peer = "198.51.100.99";
    let wrong_path = wrong.path;
    for _ in 0..MAX_FAILURES - 1 {
        let mut c = Call::get(wrong_path);
        c.peer = "198.51.100.99";
        assert_eq!(call(&web, c).await.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(call(&web, wrong).await.0, StatusCode::NOT_FOUND);
    let mut c = Call::get(wrong_path);
    c.peer = "198.51.100.99";
    assert_eq!(call(&web, c).await.0, StatusCode::TOO_MANY_REQUESTS);
    let mut right = Call::get(&fresh_path);
    right.peer = "198.51.100.99";
    assert_eq!(call(&web, right).await.0, StatusCode::OK);
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(log.contains("analysis_refused") && log.contains("analysis_blocked"));
}

/// The ended jobs are asked of the server for the answer, at most once
/// a minute through the link, with the server's own token.
#[tokio::test]
async fn the_analysis_reads_ended_jobs_once_a_minute() {
    use axum::extract::RawQuery;
    let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let stub = Router::new().route(
            "/v1/jobs",
            axum::routing::get(move |headers: HeaderMap, RawQuery(q): RawQuery| {
                let seen = seen.clone();
                async move {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer TOKEN-ONE-0123456789");
                    seen.lock().unwrap().push(q.unwrap_or_default());
                    Json(json!({"state": "ended", "jobs": [
                        {"id": "job-a", "job_key": "CPF-000.000.000-00", "image": "ghcr.io/acme/robot:1",
                         "started_at": 10, "ended_at": 70, "duration_secs": 60, "exit_code": 1,
                         "reason": "exited", "oom_killed": false, "cpu_ms": 5, "memory_peak_bytes": 100,
                         "network_bytes": 1, "disk_bytes": 2}
                    ]}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, stub).await });

    let dir = temp_dir("analysis-ended");
    std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [{"name": "s1", "url": format!("http://127.0.0.1:{port}"), "token": "TOKEN-ONE-0123456789", "fingerprint": ""}]})
                .to_string(),
        )
        .unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap();
    let path = web.analysis_public(crate::status::now_unix())["path"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, _, body, text) = call(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("CPF-") && !text.contains("job-a") && !text.contains("127.0.0.1"));
    let ended = &body["servers"][0]["ended"];
    assert_eq!(ended["source"], "read now");
    assert_eq!(ended["rows"].as_array().unwrap().len(), 1);
    assert_eq!(ended["summary"]["reasons"]["exited"], 1);
    assert_eq!(
        asked.lock().unwrap().as_slice(),
        [format!(
            "state=ended&limit={}",
            crate::analysis::ENDED_DEFAULT
        )]
    );
    let (_, _, compact, _) = call(&web, Call::get(&format!("{path}?compact=1&ended=500"))).await;
    assert_eq!(compact["summary"]["ended_sample"]["jobs"], 0);
    assert_eq!(asked.lock().unwrap().len(), 1);
    // Again within the minute: the same answer, nothing asked.
    let (_, _, again, _) = call(&web, Call::get(&path)).await;
    assert_eq!(again["generated_at"], body["generated_at"]);
    assert_eq!(asked.lock().unwrap().len(), 1);
    // More than the most: the most.
    call(&web, Call::get(&format!("{path}?ended=9999"))).await;
    assert_eq!(
        asked.lock().unwrap().last().unwrap(),
        &format!("state=ended&limit={}", crate::analysis::ENDED_MAX)
    );
}
