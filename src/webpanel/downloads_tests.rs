use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use axum::extract::Request;

/// A server with one file, `março.xlsx` of `ACME-1`; any other is refused
/// with words of its own.
async fn panel(name: &str) -> (Arc<Web>, PathBuf, String) {
    let app = Router::new().fallback(|request: Request| async move {
        let query = request.uri().query().unwrap_or("").to_string();
        if request.uri().path() == "/v1/files/file"
            && query == "robot=ACME-1&path=out%2Fmar%C3%A7o.xlsx"
        {
            return b"the report!".to_vec().into_response();
        }
        let said = json!({"code": "FILES_NOT_FOUND", "error": "NEVER /srv/shur-storage"});
        (StatusCode::NOT_FOUND, Json(said)).into_response()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = temp_dir(name);
    let servers =
        json!({"servers": [{"name": "vm-1", "url": url, "token": "TOKEN-ONE-0123456789"}]});
    std::fs::write(dir.join("monitor.json"), servers.to_string()).unwrap();
    let web = open(&dir);
    let session = admin(&web).await;
    (web, dir, session)
}

fn open(dir: &Path) -> Arc<Web> {
    let monitor = Monitor::open(dir, None).unwrap();
    Web::open(monitor, dir, parse_trust("private").unwrap(), None).unwrap()
}

async fn make(web: &Arc<Web>, session: &str, file: &str, downloads: u32, days: i64) -> Value {
    let form = json!({"name": "vm-1", "robot": "ACME-1", "path": file,
        "downloads": downloads, "days": days});
    let call = Call::post("/api/web/downloads", form).cookie(session);
    page(web, call).await.2
}

fn path_of(made: &Value) -> String {
    let link = made["link"].as_str().unwrap();
    let path = link.strip_prefix("https://panel.example.com").unwrap();
    assert!(path.starts_with("/d/") && path.len() == 3 + 64, "{link}");
    path.to_string()
}

/// The button, and the address it gets.
async fn press(web: &Arc<Web>, path: &str) -> Result<String, StatusCode> {
    let (status, _, said, _) = page(web, Call::post(path, json!({}))).await;
    match status {
        StatusCode::OK => Ok(said["to"].as_str().unwrap().to_string()),
        status => Err(status),
    }
}

#[tokio::test]
async fn a_client_downloads_a_file_as_many_times_as_the_link_says() {
    let (web, dir, session) = panel("downloads").await;
    // Only the administrator makes one.
    let form = json!({"name": "vm-1", "robot": "ACME-1", "path": "x", "downloads": 1, "days": 1});
    let (status, ..) = page(&web, Call::post("/api/web/downloads", form)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for (downloads, days) in [(0, 7), (101, 7), (3, 0), (3, 31)] {
        let said = make(&web, &session, "x", downloads, days).await;
        assert_eq!(said["ok"], false, "{said}");
    }
    let made = make(&web, &session, "out/março.xlsx", 2, 7).await;
    let link = path_of(&made);
    // The file on the disk opens nothing, and a restart keeps the link.
    let kept = std::fs::read_to_string(dir.join(FILE)).unwrap();
    assert!(!kept.contains(&link[3..]));
    let web = open(&dir);

    let (status, _, _, text) = page(&web, Call::get(&link)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("data-left=\"2\""));
    for word in ["março", "ACME", "vm-1"] {
        assert!(!text.contains(word), "a preview reads {word}");
    }
    let first = press(&web, &link).await.unwrap();
    // The phone's download manager asks for the same one again.
    for _ in 0..TICKET_USES {
        let (status, headers, _, text) = page(&web, Call::get(&first)).await;
        assert_eq!((status, text.as_str()), (StatusCode::OK, "the report!"));
        let name = headers[header::CONTENT_DISPOSITION].to_str().unwrap();
        assert_eq!(name, "attachment; filename*=UTF-8''mar%C3%A7o%2Exlsx");
    }
    let (status, headers, ..) = page(&web, Call::get(&first)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], link.as_str());
    let now = crate::status::now_unix();
    assert_eq!(web.downloads_public(now)[0]["taken"], 1, "counted once");

    // Two at the last one: the first that is answered has it.
    let (a, b) = (
        press(&web, &link).await.unwrap(),
        press(&web, &link).await.unwrap(),
    );
    assert_eq!(page(&web, Call::get(&a)).await.0, StatusCode::OK);
    assert_eq!(page(&web, Call::get(&b)).await.0, StatusCode::GONE);
    assert_eq!(
        page(&web, Call::get(&a)).await.0,
        StatusCode::OK,
        "the same one"
    );
    assert_eq!(press(&web, &link).await, Err(StatusCode::GONE));
    assert_eq!(page(&web, Call::get(&link)).await.0, StatusCode::GONE);
    let row = web.downloads_public(now)[0].clone();
    assert_eq!((&row["taken"], &row["state"]), (&json!(2), &json!("used")));

    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert_eq!(log.matches("download_taken").count(), 2, "{log}");
    assert!(log.contains("vm-1 · ACME-1"));
    assert!(!log.contains("março") && !log.contains(&link[3..]), "{log}");
}

#[tokio::test]
async fn a_link_ends_when_cancelled_expired_or_its_server_changed() {
    let (web, _, session) = panel("downloads-end").await;
    let made = make(&web, &session, "out/março.xlsx", 3, 7).await;
    let link = path_of(&made);
    let ticket = press(&web, &link).await.unwrap();
    // Another link's address does not open this one's.
    let other = path_of(&make(&web, &session, "gone.xlsx", 3, 7).await);
    let mixed = ticket.replace(&link, &other);
    assert_eq!(page(&web, Call::get(&mixed)).await.0, StatusCode::SEE_OTHER);
    // A file that is not there is not counted, and its words stay here.
    let missing = press(&web, &other).await.unwrap();
    let (status, _, _, text) = page(&web, Call::get(&missing)).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!text.contains("NEVER"));
    let now = crate::status::now_unix();
    assert_eq!(web.downloads_public(now)[0]["taken"], 0);

    let end = json!({"id": made["id"]});
    let call = Call::post("/api/web/downloads/end", end).cookie(&session);
    let (status, _, said, _) = page(&web, call).await;
    assert_eq!(
        (status, said["links"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    for path in [&link, &ticket] {
        let (status, ..) = page(&web, Call::get(path)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "cancelled");
    }
    let change = |change: fn(&mut Link)| {
        change(&mut web.downloads.links.lock().unwrap()[0]);
    };
    let ticket = press(&web, &other).await.unwrap();
    change(|l| l.bound = "another machine".into());
    assert_eq!(web.downloads_public(now)[0]["state"], "moved");
    assert_eq!(page(&web, Call::get(&ticket)).await.0, StatusCode::GONE);
    change(|l| l.until = 1);
    assert_eq!(web.downloads_public(now)[0]["state"], "expired");
    assert_eq!(press(&web, &other).await, Err(StatusCode::GONE));
    // One over for a week leaves the list with the next one made.
    let made = make(&web, &session, "x", 1, 1).await;
    assert_eq!(made["links"].as_array().unwrap().len(), 1, "{made}");
}
