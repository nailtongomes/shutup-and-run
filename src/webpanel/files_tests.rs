use super::super::mcp::tests::{access, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use axum::extract::Request;

const REPORT: &str = "acme/relatório março.xlsx";

/// A Windows server that shares a folder, one that does not, and one whose
/// folder is gone; a file that is open there is refused with its path.
async fn panel(name: &str, acts: Value) -> (Arc<Web>, PathBuf, String, String) {
    let app = Router::new().fallback(move |request: Request| async move {
        let path = request.uri().path().to_string();
        let query = request.uri().query().unwrap_or("").to_string();
        let query = percent_encoding::percent_decode_str(&query.replace('+', " "))
            .decode_utf8_lossy()
            .into_owned();
        let bad = |status: StatusCode, code: &str| {
            let said = json!({"code": code, "error": "NEVER C:/robots/out at 203.0.113.9"});
            (status, Json(said)).into_response()
        };
        match (path.as_str(), query.as_str()) {
            ("/s/gone/v1/outputs", _) => bad(StatusCode::NOT_FOUND, "LOCAL_OUTPUTS_MISSING"),
            ("/s/win/v1/outputs", _) => Json(json!({
                "folder": "C:/NEVER/out", "skipped": 0, "truncated": true,
                "files": [
                    {"name": REPORT, "bytes": 11, "modified_at": 1_798_000_000},
                    {"name": "acme/total.csv", "bytes": 5, "modified_at": 1_797_000_000},
                    {"name": "beta/total.csv", "bytes": 5, "modified_at": 1_797_000_000},
                    {"name": "open.csv", "bytes": 5, "modified_at": 1_797_000_000},
                    {"name": "big.zip", "bytes": 200u64 << 20, "modified_at": 1_797_000_000},
                ]
            }))
            .into_response(),
            ("/s/win/v1/outputs/file", q) if q == format!("name={REPORT}") => {
                b"the report!".to_vec().into_response()
            }
            ("/s/win/v1/outputs/file", _) => bad(StatusCode::CONFLICT, "OUTPUT_NOT_READ"),
            _ => Json(json!({})).into_response(),
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = temp_dir(name);
    let server = |name: &str| json!({"name": name, "url": format!("http://127.0.0.1:{port}/s/{name}"), "token": "TOKEN-ONE-0123456789"});
    let servers = ["win", "box", "gone"].map(server);
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": servers}).to_string(),
    )
    .unwrap();
    let web = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    for (name, shares) in [
        ("win", json!(true)),
        ("gone", json!(true)),
        ("box", Value::Null),
    ] {
        web.monitor.set_reading(name, json!({"jobs": []}));
        web.monitor.set_upcoming(
            name,
            json!({"slots_total": 4, "local_outputs": shares}),
            json!({"repeats": []}),
        );
    }
    let session = admin(&web).await;
    let (_, _, made, _) = page(
        &web,
        Call::post("/api/web/agents", json!({"label": "Ops", "acts": acts})).cookie(&session),
    )
    .await;
    let key = made["key"].as_str().unwrap().to_string();
    (web, dir, session, key)
}

async fn link(web: &Arc<Web>, key: &str, file: &str) -> Result<String, String> {
    let asked = json!({"server": "win", "file": file});
    let out = tool(web, key, "file_link", asked).await?;
    let link = out["link"].as_str().unwrap();
    let path = link.strip_prefix("https://panel.example.com").unwrap();
    assert!(path.starts_with("/f/") && path.len() == 3 + 64, "{link}");
    Ok(path.to_string())
}

#[tokio::test]
async fn a_file_is_found_by_name_and_downloaded_once() {
    let (web, dir, _, key) = panel("files-once", json!({"files": true})).await;
    let out = tool(&web, &key, "output_files", json!({"server": "win"}))
        .await
        .unwrap();
    assert_eq!(out["files"].as_array().unwrap().len(), 5);
    assert_eq!(out["folder_has_more"], true);
    // The folder's path is the machine's own.
    assert!(!out.to_string().contains("NEVER"), "{out}");
    let some = json!({"server": "win", "name_has": "RELATÓRIO"});
    let out = tool(&web, &key, "output_files", some).await.unwrap();
    assert_eq!(out["files"][0]["file"], REPORT);
    assert_eq!(out["files"].as_array().unwrap().len(), 1);

    // By the name without its folder; a preview does not use it up, nor
    // reads whose it is.
    let path = link(&web, &key, "Relatório Março.xlsx").await.unwrap();
    for _ in 0..3 {
        let (status, headers, _, text) = page(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(text.contains("/file.js"));
        assert!(!text.contains("win\"") && !text.contains("relat"));
    }
    let (status, headers, _, body) = page(&web, Call::post(&path, json!({}))).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "the report!"));
    assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename*=UTF-8''relat%C3%B3rio%20mar%C3%A7o%2Exlsx"
    );
    let (status, _, _, text) = page(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::GONE);
    assert!(text.contains("já foi baixado"));
    let (status, ..) = page(&web, Call::post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::GONE);
    // What was done, without the file's name or the secret.
    let log = access(&dir);
    assert!(log.contains("mcp:file_link:win:") && log.contains("file_taken"));
    assert!(!log.contains("relat") && !log.contains(&path[3..]));
}

#[tokio::test]
async fn a_file_not_given_says_why_and_keeps_its_link() {
    let (web, _, _, key) = panel("files-why", json!({"files": true})).await;
    let path = link(&web, &key, "open.csv").await.unwrap();
    for _ in 0..2 {
        let (status, _, said, text) = page(&web, Call::post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(said["code"], "OUTPUT_NOT_READ");
        assert!(said["hint"].is_string());
        assert!(!text.contains("NEVER"), "{text}");
    }
    assert_eq!(page(&web, Call::get(&path)).await.0, StatusCode::OK);
    for (file, says) in [
        ("total.csv", "2 files have that name"),
        ("nothing.csv", "no such file"),
        ("../server/config.json", "no such file"),
        ("", "no such file"),
        ("big.zip", "at most 100"),
    ] {
        let why = link(&web, &key, file).await.unwrap_err();
        assert!(why.contains(says), "{file}: {why}");
    }
    assert!(link(&web, &key, "BETA\\total.csv").await.is_ok());
    for (server, says) in [
        ("box", "These do: win, gone"),
        ("gone", "LOCAL_OUTPUTS_MISSING"),
        ("nowhere", "no server of that name"),
    ] {
        let asked = json!({"server": server});
        let why = tool(&web, &key, "output_files", asked).await.unwrap_err();
        assert!(why.contains(says) && !why.contains("NEVER"), "{why}");
    }
}

#[tokio::test]
async fn a_files_link_ends_with_the_time_the_tick_the_key_or_the_machine() {
    let (web, _, session, key) = panel("files-right", json!({"files": true})).await;
    let post = |path: &'static str, form: Value| {
        let (web, session) = (web.clone(), session.clone());
        async move { page(&web, Call::post(path, form).cookie(&session)).await }
    };
    let id = page(&web, Call::get("/api/web/agents").cookie(&session))
        .await
        .2["agents"][0]["id"]
        .clone();
    let path = link(&web, &key, REPORT).await.unwrap();
    let now = crate::status::now_unix();
    let open = |at: i64| web.file_at(&path[3..], at).unwrap().1.is_some();
    assert!(open(now + LINK_SECS - 5) && !open(now + LINK_SECS + 5));

    let may = |files: bool| json!({"id": id, "logs": false, "acts": {"files": files}});
    post("/api/web/agents/permissions", may(false)).await;
    assert_eq!(page(&web, Call::get(&path)).await.0, StatusCode::GONE);
    let (status, ..) = page(&web, Call::post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::GONE);
    post("/api/web/agents/permissions", may(true)).await;
    assert!(open(now));

    // Another machine under that name does not answer for it.
    let moved = json!({"name": "win", "url": "https://203.0.113.9:8787", "token": "TOKEN-TWO-0123456789", "fingerprint": "AA".repeat(32)});
    let (status, _, said, _) = post("/api/servers", moved).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(!open(now));

    let (status, ..) = page(&web, Call::get(&format!("/f/{}", "0".repeat(64)))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_clients_key_never_takes_a_file_nor_pauses_a_server() {
    let (web, _, session, _) = panel("files-client", json!({})).await;
    let post = |path: &'static str, form: Value| {
        let (web, session) = (web.clone(), session.clone());
        async move { page(&web, Call::post(path, form).cookie(&session)).await.2 }
    };
    let can = json!({"logs": true, "screen": true, "control": true, "cancel": true, "advance": true, "rerun": true});
    let form = json!({"server": "win", "label": "Acme Ltd", "can": can});
    let made = post("/api/web/shares", form).await;
    let link = made["share"]["id"].clone();
    let made = post("/api/web/agents", json!({"label": "Theirs", "link": link})).await;
    let key = made["key"].as_str().unwrap();
    for name in [
        "output_files",
        "file_link",
        "pause_server",
        "resume_server",
        "coming_up",
    ] {
        let call = json!({"name": name, "arguments": {"server": "win", "file": REPORT}});
        let (_, answer) = super::super::mcp::tests::legacy(&web, key, "tools/call", call).await;
        assert_eq!(answer["error"]["message"], format!("Unknown tool: {name}"));
    }
    // Nor may their link be given one of these ticks.
    let can = json!({"files": true});
    let form = json!({"server": "win", "label": "Beta Ltd", "can": can});
    assert!(post("/api/web/shares", form).await["share"].is_null());
}
