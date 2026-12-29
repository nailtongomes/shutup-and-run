use super::super::mcp::tests::{access, legacy, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use axum::extract::Request;

const DONE: &str = "00000000000000000000000000000001";
const LIVE: &str = "00000000000000000000000000000002";

struct Panel {
    web: Arc<Web>,
    dir: PathBuf,
    session: String,
    agent: String,
    key: String,
    /// When the live job ended, and whether the server answers.
    ended: Arc<Mutex<Option<i64>>>,
    up: Arc<Mutex<bool>>,
}

async fn panel(name: &str) -> Panel {
    let ended: Arc<Mutex<Option<i64>>> = Default::default();
    let up = Arc::new(Mutex::new(true));
    let (end, on) = (ended.clone(), up.clone());
    let app = Router::new().fallback(move |request: Request| {
        let (end, on) = (end.clone(), on.clone());
        async move {
            if !*on.lock().unwrap() {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            let query = request.uri().query().unwrap_or("").to_string();
            let id = request.uri().path().rsplit('/').next().unwrap().to_string();
            let ended = match id.as_str() {
                DONE => Some(200),
                LIVE => *end.lock().unwrap(),
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            let mut job = json!({"id": id, "job_key": "Acme_guia-7", "started_at": 100, "ended_at": ended,
                "exit_code": ended.map(|_| 0), "reason": ended.map(|_| "exited")});
            if query.contains("logs=all") {
                job["logs"] = json!("everything it printed");
                job["logs_from"] = json!("file");
            } else if query.contains("logs=true") {
                job["logs"] = json!("its last lines");
            }
            Json(job).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = temp_dir(name);
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": [{"name": "box", "url": format!("http://127.0.0.1:{port}"), "token": "TOKEN-ONE-0123456789"}]})
            .to_string(),
    )
    .unwrap();
    let web = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    let session = admin(&web).await;
    let form = json!({"label": "Ops", "acts": {"log_link": true}});
    let (_, _, made, _) = page(&web, Call::post("/api/web/agents", form).cookie(&session)).await;
    Panel {
        agent: made["agent"]["id"].as_str().unwrap().to_string(),
        key: made["key"].as_str().unwrap().to_string(),
        web,
        dir,
        session,
        ended,
        up,
    }
}

async fn link(p: &Panel, id: &str) -> Result<String, String> {
    let out = tool(&p.web, &p.key, "log_link", json!({"id": id})).await?;
    // The agent gets the link and never the text.
    assert!(!out.to_string().contains("printed\""), "{out}");
    let link = out["link"].as_str().unwrap();
    let path = link.strip_prefix("https://panel.example.com").unwrap();
    assert!(path.starts_with("/l/") && path.len() == 3 + 64, "{link}");
    Ok(path.to_string())
}

#[tokio::test]
async fn an_ended_jobs_log_is_shown_once() {
    let p = panel("log-once").await;
    let path = link(&p, DONE).await.unwrap();
    // A preview says nothing of it and uses nothing up.
    for _ in 0..3 {
        let (status, headers, _, text) = page(&p.web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(text.contains("/log.js") && !text.contains("printed") && !text.contains("Acme"));
    }
    // Nor does a server that does not answer.
    *p.up.lock().unwrap() = false;
    let (status, ..) = page(&p.web, Call::post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    *p.up.lock().unwrap() = true;
    let (status, _, out, _) = page(&p.web, Call::post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(out["text"], "everything it printed");
    assert_eq!(
        (&out["running"], &out["whole"]),
        (&json!(false), &json!(true))
    );
    for again in [Call::post(&path, json!({})), Call::get(&path)] {
        assert_eq!(page(&p.web, again).await.0, StatusCode::GONE);
    }
    let log = access(&p.dir);
    assert!(log.contains(&format!("mcp:log_link:box/{DONE}:")) && log.contains("log_seen"));
    assert!(!log.contains(&path[3..]) && !log.contains("printed"));

    // A run's id, as run_script gives it, says its server.
    let run = format!("{DONE}-{}", super::super::run::server_mark("box"));
    link(&p, &run).await.unwrap();
    assert!(link(&p, &format!("{DONE}-00000000")).await.is_err());
    assert!(link(&p, "00000000000000000000000000000009").await.is_err());
    assert!(link(&p, "../health").await.is_err());
}

#[tokio::test]
async fn a_running_jobs_log_is_followed_to_its_end() {
    let p = panel("log-live").await;
    let path = link(&p, LIVE).await.unwrap();
    for _ in 0..3 {
        let (status, _, out, _) = page(&p.web, Call::post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (&out["running"], &out["text"]),
            (&json!(true), &json!("its last lines"))
        );
    }
    assert_eq!(access(&p.dir).matches("log_seen").count(), 1);
    // One answer serves all who look at once, and grows old for all of them.
    let read_at = || {
        p.web.log_links.0.lock().unwrap()[0]
            .last
            .as_ref()
            .unwrap()
            .0
    };
    let before = read_at();
    page(&p.web, Call::post(&path, json!({}))).await;
    assert_eq!(read_at(), before);
    // It ends: all of it, for a while.
    *p.ended.lock().unwrap() = Some(crate::status::now_unix());
    p.web.log_links.0.lock().unwrap()[0].last = None;
    let (_, _, out, _) = page(&p.web, Call::post(&path, json!({}))).await;
    assert_eq!(
        (&out["running"], &out["text"]),
        (&json!(false), &json!("everything it printed"))
    );
    // Then it is over.
    *p.ended.lock().unwrap() = Some(crate::status::now_unix() - LINK_SECS);
    {
        let mut links = p.web.log_links.0.lock().unwrap();
        links[0].last = None;
        links[0].made -= LIVE_SECS;
    }
    for _ in 0..2 {
        let (status, ..) = page(&p.web, Call::post(&path, json!({}))).await;
        assert_eq!(status, StatusCode::GONE);
    }
}

#[tokio::test]
async fn a_log_link_ends_with_its_time_and_its_keys_tick() {
    let p = panel("log-ends").await;
    let (old, open) = (link(&p, DONE).await.unwrap(), link(&p, DONE).await.unwrap());
    p.web.log_links.0.lock().unwrap()[0].made -= LINK_SECS;
    assert_eq!(
        page(&p.web, Call::post(&old, json!({}))).await.0,
        StatusCode::GONE
    );
    let form = json!({"id": p.agent, "logs": false, "acts": {"log_link": false}});
    let (status, ..) = page(
        &p.web,
        Call::post("/api/web/agents/permissions", form).cookie(&p.session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        page(&p.web, Call::post(&open, json!({}))).await.0,
        StatusCode::GONE
    );
    let call = json!({"name": "log_link", "arguments": {"id": DONE}});
    let (_, answer) = legacy(&p.web, &p.key, "tools/call", call).await;
    assert!(answer["error"]["message"].is_string(), "{answer}");
    // The keys file of a key without the new ticks is an older panel's too.
    let kept = std::fs::read_to_string(p.dir.join("web-agents.json")).unwrap();
    for word in ["log_link", "sandbox", "hold", "clean", "beats"] {
        assert!(!kept.contains(word), "{word}");
    }
    let wrong = format!("/l/{}", "0".repeat(64));
    assert_eq!(
        page(&p.web, Call::get(&wrong)).await.0,
        StatusCode::NOT_FOUND
    );
}
