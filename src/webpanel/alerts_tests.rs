use super::super::tests::{admin, call, panel, Call};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// An address that keeps what it is sent, and can refuse it.
async fn receiver() -> (String, Arc<Mutex<Vec<Value>>>, Arc<AtomicBool>) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let refuse = Arc::new(AtomicBool::new(false));
    let (kept, no) = (got.clone(), refuse.clone());
    let app = axum::Router::new().route(
        "/hook/SECRET-PATH",
        axum::routing::post(move |Json(body): Json<Value>| async move {
            if no.load(Ordering::Relaxed) {
                return StatusCode::BAD_GATEWAY;
            }
            kept.lock().unwrap().push(body);
            StatusCode::OK
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook/SECRET-PATH", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, got, refuse)
}

fn healthy(web: &Web, health: Value, repeats: Value) {
    web.monitor.set_reading("s1", json!({"jobs": []}));
    web.monitor
        .set_upcoming("s1", health, json!({"repeats": repeats}));
}

fn events(got: &Mutex<Vec<Value>>) -> Vec<(String, String)> {
    let taken = std::mem::take(&mut *got.lock().unwrap());
    let word = |v: &Value| v.as_str().unwrap().to_string();
    taken
        .iter()
        .map(|m| (word(&m["event"]), word(&m["kind"])))
        .collect()
}

fn pair(event: &str, kind: &str) -> Vec<(String, String)> {
    vec![(event.into(), kind.into())]
}

#[tokio::test]
async fn a_server_down_is_said_once_and_so_is_its_return() {
    let (web, dir) = panel("alerts-down");
    let (url, got, refuse) = receiver().await;
    let session = admin(&web).await;
    let (status, _, view, _) = call(
        &web,
        Call::post("/api/web/alerts", json!({"url": url, "pt": true})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Where, never the whole address: it is a secret.
    assert_eq!(view["host"], "127.0.0.1");
    assert!(!view.to_string().contains("SECRET-PATH"));
    let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
    assert!(!log.contains("SECRET-PATH"));

    let now = crate::status::now_unix();
    healthy(&web, json!({}), json!([]));
    web.look_for_alerts(now).await;
    // A bad moment is not said; three minutes are.
    web.monitor.set_down("s1", now - 60);
    web.look_for_alerts(now).await;
    assert!(events(&got).is_empty());
    web.monitor.set_down("s1", now - 200);
    // The address refuses it: said later, not lost, and not at once.
    refuse.store(true, Ordering::Relaxed);
    web.look_for_alerts(now).await;
    refuse.store(false, Ordering::Relaxed);
    web.look_for_alerts(now + 15).await;
    assert!(events(&got).is_empty());
    web.look_for_alerts(now + AGAIN_SECS).await;
    let sent = got.lock().unwrap().clone();
    assert_eq!(sent[0]["text"], "s1 não responde há 4 min");
    assert_eq!(sent[0]["server"], "s1");
    let all = sent[0].to_string();
    assert!(!all.contains("TOKEN") && !all.contains("203.0.113"));
    assert_eq!(events(&got), pair("problem", "server_down"));
    web.look_for_alerts(now + 90).await;
    // A restart of the panel does not say it again.
    let kept = Alerts::open(&dir);
    assert_eq!(kept.0.lock().unwrap().told.len(), 1);
    healthy(&web, json!({}), json!([]));
    web.look_for_alerts(now + 20).await;
    web.look_for_alerts(now + 35).await;
    assert_eq!(events(&got), pair("resolved", "server_down"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_failing_repeat_a_full_disk_and_a_forgotten_pause_are_said() {
    let (web, dir) = panel("alerts-rest");
    let (url, got, _) = receiver().await;
    let now = crate::status::now_unix();
    *web.alerts.0.lock().unwrap() = Kept {
        url,
        ..Default::default()
    };
    let bad = json!([{"id": "rep-a", "job_key": "Acme_notas", "label": "Robot A", "state": "interval",
        "stats": {"consecutive_failures": 3}}]);
    healthy(&web, json!({}), bad.clone());
    web.look_for_alerts(now).await;
    let text = got.lock().unwrap()[0]["text"].clone();
    assert_eq!(text, "Robot A (s1) keeps failing");
    assert_eq!(events(&got), pair("problem", "repeat_failing"));
    // Its server goes quiet: nothing says the repeat is well.
    web.monitor.set_down("s1", now);
    web.look_for_alerts(now + 1).await;
    assert!(events(&got).is_empty());
    let good = json!([{"id": "rep-a", "job_key": "Acme_notas", "state": "interval",
        "stats": {"consecutive_failures": 0}}]);
    healthy(&web, json!({}), good);
    web.look_for_alerts(now + 2).await;
    assert_eq!(events(&got), pair("resolved", "repeat_failing"));
    // Stopped by a person while it failed: gone, not back to normal.
    healthy(&web, json!({}), bad);
    web.look_for_alerts(now + 3).await;
    events(&got);
    healthy(&web, json!({}), json!([]));
    web.look_for_alerts(now + 4).await;
    assert!(events(&got).is_empty());

    let disk =
        |free: u64| json!({"machine": {"min_free_disk_bytes": 100, "disk_free_bytes": free}});
    healthy(&web, disk(150), json!([]));
    web.look_for_alerts(now + 5).await;
    assert_eq!(events(&got), pair("problem", "disk_low"));
    // On the edge it neither ends nor begins again.
    healthy(&web, disk(205), json!([]));
    web.look_for_alerts(now + 6).await;
    assert!(events(&got).is_empty());
    healthy(&web, disk(500), json!([]));
    web.look_for_alerts(now + 7).await;
    assert_eq!(events(&got), pair("resolved", "disk_low"));

    // A pause that ends by itself is nobody's to remember.
    let since = now - PAUSED_SECS - 60;
    let paused =
        |until: Value| json!({"draining": true, "draining_since": since, "draining_until": until});
    healthy(&web, paused(json!(now + 600)), json!([]));
    web.look_for_alerts(now + 8).await;
    assert!(events(&got).is_empty());
    healthy(&web, paused(Value::Null), json!([]));
    web.look_for_alerts(now + 9).await;
    assert_eq!(events(&got), pair("problem", "paused"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_address_is_https_or_near() {
    for ok in [
        "https://n8n.example.com/webhook/abc",
        "http://n8n:5678/webhook/abc",
        "http://127.0.0.1:5678/webhook/abc",
        "http://10.0.0.5/webhook",
        "http://[::1]:5678/x",
    ] {
        assert!(address(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://n8n.example.com/webhook/abc",
        "http://1.1.1.1/webhook",
        "ftp://n8n/x",
        "n8n.example.com",
        "",
    ] {
        assert!(address(bad).is_err(), "{bad}");
    }
}
