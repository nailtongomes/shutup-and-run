use super::super::mcp::tests::{access, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::super::{ACCESS_FILE, MAX_FAILURES};
use super::*;
use axum::body::Body;
use axum::extract::ConnectInfo;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// What the stub server keeps: by id, the name, the end and the bytes.
type Files = Arc<Mutex<HashMap<String, (String, i64, Vec<u8>)>>>;

struct Panel {
    web: Arc<Web>,
    dir: PathBuf,
    session: String,
    files: Files,
    /// The server answers nothing useful while this is on.
    away: Arc<std::sync::atomic::AtomicBool>,
}

fn open(dir: &Path) -> Arc<Web> {
    let monitor = Monitor::open(dir, None).unwrap();
    let web = Web::open(monitor, dir, parse_trust("private").unwrap(), None).unwrap();
    // `old` is of before 1.9.0: it says nothing of shared files.
    for (name, files) in [
        (
            "vm-1",
            json!({"limit_bytes": 200u64 << 20, "sent": {"files": 0, "bytes": 0}}),
        ),
        ("old", json!({"limit_bytes": 1u64 << 40})),
    ] {
        web.monitor.set_reading(name, json!({"jobs": []}));
        let health = json!({"slots_total": 2, "robot_files": files});
        web.monitor
            .set_upcoming(name, health, json!({"repeats": []}));
    }
    web
}

async fn panel(name: &str) -> Panel {
    let files = Files::default();
    let away = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (kept, off) = (files.clone(), away.clone());
    let app = Router::new().fallback(move |request: Request| {
        let (kept, off) = (kept.clone(), off.clone());
        async move {
            let (path, method) = (request.uri().path().to_string(), request.method().clone());
            let query = request.uri().query().unwrap_or_default().to_string();
            let asked: HashMap<String, String> =
                reqwest::Url::parse(&format!("http://x/?{query}"))
                    .unwrap()
                    .query_pairs()
                    .into_owned()
                    .collect();
            if off.load(std::sync::atomic::Ordering::SeqCst) {
                return (StatusCode::BAD_GATEWAY, "NEVER 203.0.113.9").into_response();
            }
            let body = request.into_body().collect().await;
            let missing = || {
                let said = json!({"code": "FILES_NOT_FOUND", "error": "NEVER /srv/shur"});
                (StatusCode::NOT_FOUND, Json(said)).into_response()
            };
            if path == "/v1/files" {
                return Json(json!({"robots": [{"name": "ACME-1", "files": 2, "bytes": 12}]}))
                    .into_response();
            }
            if path == "/v1/files/list" && asked["robot"] == "ACME-1" {
                let top = json!({"name": "out", "folder": true, "bytes": null});
                let file = json!({"name": "a.pdf", "folder": false, "bytes": 5, "modified_at": 1_798_000_000});
                let below = asked.get("path").is_some_and(|path| path == "out");
                let entries = if below { json!([file]) } else { json!([top]) };
                return Json(json!({"entries": entries, "truncated": false})).into_response();
            }
            if path == "/v1/files/zip" && asked["robot"] == "ACME-1" {
                return b"PK zip".to_vec().into_response();
            }
            let Some(id) = path.strip_prefix("/v1/files/sent/") else {
                return missing();
            };
            let mut kept = kept.lock().unwrap();
            if method == Method::PUT {
                // Cut on its way: nothing is kept.
                let Ok(body) = body else { return missing() };
                let file = (
                    asked["name"].clone(),
                    asked["until"].parse().unwrap(),
                    body.to_bytes().to_vec(),
                );
                kept.insert(id.into(), file);
                return Json(json!({"ok": true})).into_response();
            }
            let Some(file) = kept.get_mut(id) else {
                return missing();
            };
            match method {
                Method::GET => file.2.clone().into_response(),
                Method::POST => {
                    let body = body.unwrap().to_bytes();
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    file.1 = body["until"].as_i64().unwrap();
                    Json(json!({"ok": true})).into_response()
                }
                _ => {
                    kept.remove(id);
                    Json(json!({"ok": true})).into_response()
                }
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = temp_dir(name);
    let server = |name: &str| json!({"name": name, "url": url, "token": "TOKEN-ONE-0123456789"});
    let servers = json!({"servers": [server("vm-1"), server("old")]});
    std::fs::write(dir.join("monitor.json"), servers.to_string()).unwrap();
    let web = open(&dir);
    let session = admin(&web).await;
    Panel {
        web,
        dir,
        session,
        files,
        away,
    }
}

/// A request with a file as its body.
async fn send(
    p: &Panel,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "panel.example.com")
        .header(header::CONTENT_LENGTH, body.len());
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut request = request.body(Body::from(body.to_vec())).unwrap();
    let peer: SocketAddr = "198.51.100.9:50000".parse().unwrap();
    request.extensions_mut().insert(ConnectInfo(peer));
    let answer = router(p.web.clone()).oneshot(request).await.unwrap();
    let status = answer.status();
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// As the administrator's page sends one.
async fn share(p: &Panel, asked: &str, password: &str) -> (StatusCode, Value) {
    let path = format!("/api/web/share/put?{asked}");
    let mut headers = vec![
        ("cookie", p.session.as_str()),
        ("origin", "https://panel.example.com"),
        ("sec-fetch-site", "same-origin"),
    ];
    if !password.is_empty() {
        headers.push(("x-password", password));
    }
    send(p, "POST", &path, &headers, b"the report!").await
}

async fn ask(p: &Panel, path: &str, form: Value) -> (StatusCode, Value) {
    let call = Call::post(path, form).cookie(&p.session);
    let (status, _, said, _) = page(&p.web, call).await;
    (status, said)
}

fn path_of(link: &Value) -> String {
    let link = link.as_str().unwrap();
    let path = link.strip_prefix("https://panel.example.com").unwrap();
    path.to_string()
}

async fn press(p: &Panel, path: &str, form: Value) -> (StatusCode, Value) {
    let (status, _, said, _) = page(&p.web, Call::post(path, form)).await;
    (status, said)
}

/// The rows of the page's own list.
async fn shown(p: &Panel) -> Value {
    let call = Call::get("/api/web/share").cookie(&p.session);
    page(&p.web, call).await.2
}

#[tokio::test]
async fn a_file_is_sent_shared_and_gone_when_its_link_is_over() {
    let p = panel("share").await;
    // Only the administrator, and only from the panel's page.
    let (status, _) = send(&p, "POST", "/api/web/share/put?file=a", &[], b"x").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for asked in [
        "file=a%2Fb.pdf",
        "file=",
        "file=a&days=31",
        "file=a&downloads=0",
        "file=a&server=old",
        "file=a&server=none",
    ] {
        let (status, said) = share(&p, asked, "").await;
        assert!(status.is_client_error(), "{asked}: {said}");
    }
    assert!(p.files.lock().unwrap().is_empty());

    // Nothing said of days, downloads, password or server: the usual.
    let (status, made) = share(&p, "file=relat%C3%B3rio.html", "").await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["server"], "vm-1");
    let row = shown(&p).await["links"][0].clone();
    let days = (row["until"].as_i64().unwrap() - row["made"].as_i64().unwrap()) / DAY;
    assert_eq!((&row["downloads"], days), (&json!(3), DAYS));
    assert_eq!(
        (&row["sent"], &row["password"]),
        (&json!(true), &json!(false))
    );

    // A page of someone's is downloaded, never opened here.
    let link = path_of(&made["link"]);
    let (_, to) = press(&p, &link, json!({})).await;
    let to = to["to"].as_str().unwrap().to_string();
    let (status, headers, _, text) = page(&p.web, Call::get(&to)).await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, "the report!"));
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let how = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert_eq!(how, "attachment; filename*=UTF-8''relat%C3%B3rio%2Ehtml");

    // Over: its file goes, a day later.
    let now = crate::status::now_unix();
    let used = json!({"id": row["id"], "days": 1, "downloads": 1});
    let (_, said) = ask(&p, "/api/web/downloads/extend", used.clone()).await;
    assert_eq!(said["links"][0]["downloads"], 3, "never fewer: {said}");
    p.web.sweep_downloads(now + 60).await;
    assert_eq!(p.files.lock().unwrap().len(), 1, "it works still");
    // For a day after it was over, there is still something to extend.
    p.web.sweep_downloads(now + 7 * DAY + 60).await;
    assert_eq!(p.files.lock().unwrap().len(), 1);
    p.web.sweep_downloads(now + 8 * DAY).await;
    assert!(p.files.lock().unwrap().is_empty());
    let row = shown(&p).await["links"][0].clone();
    assert_eq!(row["state"], "gone");
    let (status, _) = ask(&p, "/api/web/downloads/extend", used).await;
    assert_eq!(status, StatusCode::CONFLICT, "there is nothing to extend");
    assert_eq!(press(&p, &link, json!({})).await.0, StatusCode::GONE);

    let log = std::fs::read_to_string(p.dir.join(ACCESS_FILE)).unwrap();
    assert!(!log.contains("relat") && !log.contains(&link[3..]), "{log}");
}

#[tokio::test]
async fn a_link_is_extended_and_cancelled_with_its_file() {
    let p = panel("share-extend").await;
    let (_, made) = share(&p, "file=a.pdf&days=1&downloads=1", "").await;
    let link = path_of(&made["link"]);
    let until = |p: &Panel| p.files.lock().unwrap().values().next().unwrap().1;
    let first = until(&p);
    let (_, to) = press(&p, &link, json!({})).await;
    let to = to["to"].as_str().unwrap().to_string();
    assert_eq!(page(&p.web, Call::get(&to)).await.0, StatusCode::OK);
    assert_eq!(press(&p, &link, json!({})).await.0, StatusCode::GONE);

    // More days open nothing when it was the downloads that ended.
    let id = made["id"].clone();
    let form = |downloads: u32| json!({"id": id, "days": 5, "downloads": downloads});
    let (status, _) = ask(&p, "/api/web/downloads/extend", form(0)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A server that does not answer would delete it at the old time.
    p.away.store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, said) = ask(&p, "/api/web/downloads/extend", form(2)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{said}");
    assert!(!said.to_string().contains("NEVER"));
    p.away.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, said) = ask(&p, "/api/web/downloads/extend", form(2)).await;
    assert_eq!(
        (status, &said["links"][0]["state"]),
        (StatusCode::OK, &json!("live"))
    );
    assert_eq!(said["links"][0]["downloads"], 3);
    assert!(until(&p) >= first + 3 * DAY, "its server knows");
    assert_eq!(press(&p, &link, json!({})).await.0, StatusCode::OK);

    // Cancelled while its server is away: it opens nothing, leaves the
    // list, and the file goes when the server is back, a restart between.
    p.away.store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, said) = ask(&p, "/api/web/downloads/end", json!({"id": id})).await;
    assert_eq!((status, &said["links"]), (StatusCode::OK, &json!([])));
    assert_eq!(press(&p, &link, json!({})).await.0, StatusCode::NOT_FOUND);
    p.away.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(p.files.lock().unwrap().len(), 1);
    let web = open(&p.dir);
    web.sweep_downloads(crate::status::now_unix()).await;
    assert!(p.files.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_password_is_asked_for_and_guessed_a_few_times_only() {
    let p = panel("share-password").await;
    assert_eq!(
        share(&p, "file=a.pdf", "abc").await.0,
        StatusCode::BAD_REQUEST
    );
    let (_, made) = share(&p, "file=a.pdf", "se%C3%A7%C3%A3o").await;
    let link = path_of(&made["link"]);
    let kept = std::fs::read_to_string(p.dir.join("web-downloads.json")).unwrap();
    assert!(!kept.contains("seção") && !kept.contains(&link[3..]));
    // A panel of before 1.9.0 looks for the plain hash, and finds none.
    assert!(!kept.contains(&sha256_hex(&link[3..])));
    let text = page(&p.web, Call::get(&link)).await.3;
    assert!(text.contains("data-locked=\"true\""), "{text}");

    let (status, said) = press(&p, &link, json!({})).await;
    assert_eq!(
        (status, &said["code"]),
        (StatusCode::FORBIDDEN, &json!("password"))
    );
    let (status, said) = press(&p, &link, json!({"password": "seção"})).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let mut codes = Vec::new();
    for _ in 0..MAX_FAILURES + 3 {
        let (_, said) = press(&p, &link, json!({"password": "wrong"})).await;
        codes.push(said["code"].as_str().unwrap().to_string());
    }
    assert_eq!(codes[0], "wrong_password");
    assert_eq!(codes.last().unwrap(), "wait", "{codes:?}");
    let (status, _) = press(&p, &link, json!({"password": "seção"})).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "nor the right one");
}

#[tokio::test]
async fn someone_sends_files_by_a_link_and_the_owner_takes_them() {
    let p = panel("share-receive").await;
    let form = json!({"label": "Invoices", "days": 2, "files": 2, "password": "open sesame"});
    let (status, made) = ask(&p, "/api/web/share/place", form).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let link = path_of(&made["link"]);
    assert!(link.starts_with("/u/") && link.len() == 3 + 64);
    let text = page(&p.web, Call::get(&link)).await.3;
    assert!(text.contains("data-left=\"2\"") && text.contains("data-locked=\"true\""));
    assert!(
        !text.contains("Invoices") && !text.contains("vm-1"),
        "{text}"
    );

    let put = |name: &str| format!("{link}?name={name}");
    let (status, said) = send(&p, "PUT", &put("a.pdf"), &[], b"one").await;
    assert_eq!(
        (status, &said["code"]),
        (StatusCode::FORBIDDEN, &json!("password"))
    );
    let right = [("x-password", "open%20sesame")];
    // What did not arrive does not use the link up.
    p.away.store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, said) = send(&p, "PUT", &put("a.pdf"), &right, b"one").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!said.to_string().contains("NEVER"));
    p.away.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        send(&p, "PUT", &put("..%2Fa"), &right, b"one").await.0,
        StatusCode::BAD_REQUEST
    );
    let (status, said) = send(&p, "PUT", &put("a.pdf"), &right, b"one").await;
    assert_eq!(
        (status, &said["left"]),
        (StatusCode::OK, &json!(1)),
        "{said}"
    );
    let (_, said) = send(&p, "PUT", &put("b.pdf"), &right, b"two").await;
    assert_eq!(said["left"], 0);
    let (status, _) = send(&p, "PUT", &put("c.pdf"), &right, b"three").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(page(&p.web, Call::get(&link)).await.0, StatusCode::GONE);

    let now = shown(&p).await;
    assert_eq!(now["places"][0]["state"], "used");
    assert_eq!(now["got"].as_array().unwrap().len(), 2);
    assert_eq!(
        (&now["got"][1]["name"], &now["got"][1]["label"]),
        (&json!("a.pdf"), &json!("Invoices"))
    );
    let id = json!({"id": now["got"][1]["id"]});
    let call = Call::post("/api/web/share/got", id.clone()).cookie(&p.session);
    let (status, headers, _, text) = page(&p.web, call).await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, "one"));
    assert!(headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .starts_with("attachment"));
    let (_, said) = ask(&p, "/api/web/share/got/end", id).await;
    assert_eq!(said["got"].as_array().unwrap().len(), 1);
    assert_eq!(p.files.lock().unwrap().len(), 1);
    let end = json!({"id": now["places"][0]["id"]});
    let (_, said) = ask(&p, "/api/web/share/place/end", end).await;
    assert_eq!(said["places"], json!([]));
    assert_eq!(
        page(&p.web, Call::get(&link)).await.0,
        StatusCode::NOT_FOUND
    );
    // The one still there leaves the list when its server deletes it.
    p.web.sweep_got(crate::status::now_unix() + 31 * DAY);
    assert_eq!(shown(&p).await["got"], json!([]));
    let log = access(&p.dir);
    assert!(
        log.contains("file_received") && !log.contains("a.pdf"),
        "{log}"
    );
}

async fn agent(p: &Panel, label: &str, share: bool) -> (String, String) {
    let form = json!({"label": label, "acts": {"share": share}});
    let (_, made) = ask(p, "/api/web/agents", form).await;
    let text = |v: &Value| v.as_str().unwrap().to_string();
    (text(&made["agent"]["id"]), text(&made["key"]))
}

#[tokio::test]
async fn an_agent_shares_what_it_wrote_what_it_has_and_what_a_robot_left() {
    let p = panel("share-agent").await;
    let (id, key) = agent(&p, "Helper", true).await;
    let (_, other) = agent(&p, "Other", true).await;
    let (_, none) = agent(&p, "None", false).await;
    let web = &p.web;
    // Off unless the owner ticks it, and then as unknown as any other.
    let list = |key: String| async move {
        super::super::mcp::tests::legacy(web, &key, "tools/list", json!({}))
            .await
            .1
            .to_string()
    };
    assert!(!list(none).await.contains("share_text"));
    assert!(list(key.clone()).await.contains("share_text"));

    // A long text goes whole; one over the limit says what to use.
    let text = "número;valor\n".repeat(70_000);
    let form = json!({"name": "report.csv", "text": text});
    let made = tool(web, &key, "share_text", form).await.unwrap();
    assert_eq!(
        (&made["file"], &made["downloads"]),
        (&json!("report.csv"), &json!(3))
    );
    assert_eq!(
        p.files.lock().unwrap().values().next().unwrap().2,
        text.as_bytes()
    );
    let long = json!({"name": "a.txt", "text": "x".repeat(TEXT + 1)});
    let why = tool(web, &key, "share_text", long).await.unwrap_err();
    assert!(
        why.contains("share_upload") && why.contains("AGENT_ARGUMENTS"),
        "{why}"
    );
    for form in [
        json!({"name": "a", "text": "x", "days": 8}),
        json!({"name": "a/b", "text": "x"}),
        json!({"name": "a", "text": "x", "password": "abc"}),
        json!({"name": "a", "text": "x", "server": "old"}),
    ] {
        assert!(
            tool(web, &key, "share_text", form.clone()).await.is_err(),
            "{form}"
        );
    }

    // A file it has: one address, one time, and the link comes back.
    let form = json!({"name": "a.pdf", "downloads": 1, "password": "open sesame"});
    let to = tool(web, &key, "share_upload", form).await.unwrap();
    let to = path_of(&to["send_to"]);
    assert_eq!(
        page(web, Call::get(&to)).await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
    let (status, sent) = send(&p, "PUT", &to, &[], b"%PDF").await;
    assert_eq!(
        (status, &sent["file"]),
        (StatusCode::OK, &json!("a.pdf")),
        "{sent}"
    );
    assert_eq!(
        send(&p, "PUT", &to, &[], b"%PDF").await.0,
        StatusCode::CONFLICT
    );
    let link = path_of(&sent["link"]);
    let (status, _) = press(&p, &link, json!({"password": "open sesame"})).await;
    assert_eq!(status, StatusCode::OK);
    // Nor does it work for a key that lost the tick meanwhile.
    let form = json!({"name": "b.pdf"});
    let to = tool(web, &key, "share_upload", form).await.unwrap();
    let to = path_of(&to["send_to"]);
    let rights = json!({"id": id, "logs": false, "acts": {"share": false}});
    ask(&p, "/api/web/agents/permissions", rights).await;
    assert_eq!(
        send(&p, "PUT", &to, &[], b"%PDF").await.0,
        StatusCode::CONFLICT
    );
    let rights = json!({"id": id, "logs": false, "acts": {"share": true}});
    ask(&p, "/api/web/agents/permissions", rights).await;

    // What a robot left: a file by its path, a folder as a zip.
    let robots = tool(web, &key, "robot_files", json!({"server": "vm-1"}))
        .await
        .unwrap();
    assert_eq!(robots["robots"][0]["name"], "ACME-1", "{robots}");
    let form = json!({"server": "vm-1", "robot": "ACME-1", "folder": "out"});
    let inside = tool(web, &key, "robot_files", form).await.unwrap();
    assert_eq!(inside["in_folder"][0]["name"], "a.pdf", "{inside}");
    let of = |path: &str, zip: bool| json!({"server": "vm-1", "robot": "ACME-1", "path": path, "as_zip": zip});
    for (path, zip, code) in [
        ("out/none.pdf", false, "AGENT_NOT_FOUND"),
        ("out", false, "as_zip"),
        ("out/a.pdf", true, "as_zip"),
        ("", false, "AGENT_ARGUMENTS"),
    ] {
        let why = tool(web, &key, "share_robot_file", of(path, zip))
            .await
            .unwrap_err();
        assert!(why.contains(code), "{path}: {why}");
    }
    let zipped = tool(web, &key, "share_robot_file", of("out", true))
        .await
        .unwrap();
    let (_, to) = press(&p, &path_of(&zipped["link"]), json!({})).await;
    assert_eq!(to["name"], "out.zip");
    let to = to["to"].as_str().unwrap().to_string();
    assert_eq!(page(web, Call::get(&to)).await.3, "PK zip");

    // Its own links, and no one else's.
    let mine = tool(web, &key, "my_links", json!({})).await.unwrap();
    assert_eq!(mine["links"].as_array().unwrap().len(), 3, "{mine}");
    assert_eq!(mine["servers"][0]["server"], "vm-1");
    let theirs = tool(web, &other, "my_links", json!({})).await.unwrap();
    assert_eq!(theirs["links"], json!([]));
    let one = json!({"id": made["id"]});
    for what in ["extend_link", "cancel_link"] {
        let why = tool(web, &other, what, one.clone()).await.unwrap_err();
        assert!(why.contains("AGENT_NOT_FOUND"), "{why}");
    }
    let more = json!({"id": made["id"], "days": 7, "more_downloads": 5});
    let extended = tool(web, &key, "extend_link", more).await.unwrap();
    assert_eq!(extended["downloads"], 5);
    tool(web, &key, "cancel_link", one).await.unwrap();
    let left: Vec<String> = p
        .files
        .lock()
        .unwrap()
        .values()
        .map(|f| f.0.clone())
        .collect();
    assert_eq!(left, ["a.pdf"], "its file went with it");

    let rows = shown(&p).await["links"].clone();
    assert_eq!(rows[0]["by"], "Helper", "the owner sees whose: {rows}");
    let log = access(&p.dir);
    assert!(log.contains("mcp:share_text:vm-1") && log.contains("mcp:cancel_link"));
    assert!(
        !log.contains("report.csv") && !log.contains("a.pdf"),
        "{log}"
    );
    // So many an hour.
    let mut why = String::new();
    for _ in 0..40 {
        if let Err(no) = tool(web, &key, "share_robot_file", of("out", true)).await {
            why = no;
            break;
        }
    }
    assert!(why.contains("AGENT_LIMIT"), "{why}");
}

const TEXT: usize = 1024 * 1024;

#[tokio::test]
async fn a_long_message_is_read_only_from_a_key_that_shares() {
    let p = panel("share-long").await;
    let (_, sharing) = agent(&p, "Helper", true).await;
    let (_, none) = agent(&p, "None", false).await;
    let ping =
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"x": "y".repeat(200_000)}});
    let ping = ping.to_string();
    for (key, status) in [
        (sharing.as_str(), StatusCode::OK),
        (&none, StatusCode::PAYLOAD_TOO_LARGE),
        ("nobody", StatusCode::UNAUTHORIZED),
    ] {
        let key = format!("Bearer {key}");
        let headers = [("authorization", key.as_str())];
        let said = send(&p, "POST", "/mcp", &headers, ping.as_bytes()).await;
        assert_eq!(said.0, status, "{key}");
    }
}
