use super::*;
use crate::monitor::tests::{answer, local, temp_dir};
use axum::routing::{get, post};
use axum::Router;

const TOKEN: &str = "server-token-0123456789";

/// A server as `/health`, `/v1/drain` and `/v1/upgrade` show it.
#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Value>>, Arc<Mutex<Vec<String>>>);

impl Fake {
    fn set(&self, key: &str, value: Value) {
        self.0.lock().unwrap()[key] = value;
    }
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.1.lock().unwrap())
    }
    async fn serve(version: &str, slots_used: u32) -> (Fake, String) {
        let fake = Fake::default();
        *fake.0.lock().unwrap() = json!({"status": "ok", "version": version, "draining": false,
                "slots_total": 3, "slots_used": slots_used, "slots_free": 3 - slots_used, "mode": "jobs",
                "machine": {"profile": "server"}, "upgrading": false, "upgrade_failed_at": null});
        let app = Router::new()
            .route(
                "/health",
                get(|State(f): State<Fake>| async move { Json(f.0.lock().unwrap().clone()) }),
            )
            .route("/v1/jobs", get(|| async { Json(json!({"jobs": []})) }))
            .route("/metrics", get(|| async { "" }))
            .route(
                "/v1/drain",
                post(
                    |State(f): State<Fake>, Json(body): Json<Value>| async move {
                        f.1.lock()
                            .unwrap()
                            .push(format!("drain {}", body["draining"]));
                        f.set("draining", body["draining"].clone());
                        Json(body)
                    },
                ),
            )
            .route(
                "/v1/upgrade",
                post(|State(f): State<Fake>| async move {
                    f.1.lock().unwrap().push("upgrade".into());
                    let mut s = f.0.lock().unwrap();
                    if s["unavailable"] == true {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({"code": "UPGRADE_UNAVAILABLE", "error": "not here"})),
                        );
                    }
                    if s["version"] == "0.3.15" {
                        return (
                            StatusCode::OK,
                            Json(json!({"started": false, "latest": "0.3.15"})),
                        );
                    }
                    if s["slots_used"] != 0 {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({"code": "JOBS_RUNNING", "running": 1})),
                        );
                    }
                    s["upgrading"] = json!(true);
                    (
                        StatusCode::ACCEPTED,
                        Json(json!({"started": true, "latest": "0.3.15"})),
                    )
                }),
            )
            .route(
                "/v1/restart",
                post(|State(f): State<Fake>| async move {
                    f.1.lock().unwrap().push("restart".into());
                    let s = f.0.lock().unwrap();
                    let code = if let Some(code) = s["refuses"].as_str() {
                        code
                    } else if s["slots_used"] != 0 {
                        "JOBS_RUNNING"
                    } else {
                        return (StatusCode::ACCEPTED, Json(json!({"restarting": true})));
                    };
                    (StatusCode::CONFLICT, Json(json!({"code": code})))
                }),
            )
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (fake, url)
    }
}

async fn monitor_of(name: &str, servers: &[(&str, &str)]) -> (PathBuf, Arc<Monitor>, Router) {
    let dir = temp_dir(name);
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    for (name, url) in servers {
        let add = json!({"name": name, "url": url, "token": TOKEN});
        let (status, said) = answer(&app, local("POST", "/api/servers", Some(add))).await;
        assert_eq!(status, StatusCode::OK, "{said}");
    }
    monitor.poll_all().await;
    (dir, monitor, app)
}

fn phases(monitor: &Monitor) -> Vec<String> {
    let view = monitor.rollout_view();
    let steps = view.as_array().unwrap().iter();
    steps
        .map(|s| s["phase"].as_str().unwrap().to_string())
        .collect()
}

/// A reading a second later, then a look: a phase waits for a reading
/// made after it began.
async fn next(monitor: &Monitor) {
    tokio::time::sleep(Duration::from_millis(1100)).await;
    monitor.poll_all().await;
    monitor.rollout_tick(crate::status::now_unix()).await;
}

async fn ask(app: &Router, path: &str, names: &[&str]) -> (StatusCode, Value) {
    let body = if path.ends_with("stop") {
        None
    } else {
        Some(json!({"names": names}))
    };
    answer(app, local("POST", path, body)).await
}

#[tokio::test]
async fn a_busy_server_is_paused_updated_and_resumed_across_a_restart() {
    let (one, url) = Fake::serve("0.3.14", 1).await;
    let (dir, monitor, app) = monitor_of("rollout-one", &[("s1", &url)]).await;
    assert_eq!(
        ask(&app, "/api/rollout", &["nope"]).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ask(&app, "/api/rollout", &[]).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(ask(&app, "/api/rollout", &["s1"]).await.0, StatusCode::OK);
    next(&monitor).await;
    assert_eq!(one.asked(), ["upgrade", "drain true"]);
    assert_eq!(phases(&monitor), ["emptying"]);
    // Its job still runs: nothing more is asked of it.
    next(&monitor).await;
    assert!(one.asked().is_empty());
    // The monitor restarts, and goes on.
    drop((monitor, app));
    let monitor = Monitor::open(&dir, None).unwrap();
    one.set("slots_used", json!(0));
    next(&monitor).await;
    assert_eq!(one.asked(), ["upgrade"]);
    assert_eq!(phases(&monitor), ["updating"]);
    next(&monitor).await;
    assert_eq!(phases(&monitor), ["updating"]);
    one.set("version", json!("0.3.15"));
    one.set("upgrading", json!(false));
    next(&monitor).await;
    assert_eq!(phases(&monitor), ["done"]);
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert_eq!(one.asked(), ["drain false"]);
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert!(one.asked().is_empty());
    // The list ended: the page clears it.
    let app = router(monitor.clone());
    ask(&app, "/api/rollout/stop", &[]).await;
    assert!(phases(&monitor).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_machine_is_restarted_once_when_it_empties_and_is_back_by_its_uptime() {
    let (one, url) = Fake::serve("0.4.1", 1).await;
    one.set("uptime_secs", json!(900_000));
    let (off, other) = Fake::serve("0.4.1", 0).await;
    off.set("refuses", json!("RESTART_OFF"));
    let (dir, monitor, app) = monitor_of("restart", &[("s1", &url), ("s2", &other)]).await;
    let body = json!({"names": ["s1", "s2"], "restart": true});
    let (status, said) = answer(&app, local("POST", "/api/rollout", Some(body))).await;
    assert_eq!(
        (status, &said["updates"][0]["restart"]),
        (StatusCode::OK, &json!(true))
    );
    next(&monitor).await;
    assert_eq!(one.asked(), ["restart", "drain true"]);
    one.set("slots_used", json!(0));
    next(&monitor).await;
    assert_eq!(one.asked(), ["restart"]);
    assert_eq!(phases(&monitor), ["updating", "queued"]);
    // Still up for the seconds Windows waits: not back yet, not asked again.
    next(&monitor).await;
    assert_eq!(phases(&monitor), ["updating", "queued"]);
    assert!(one.asked().is_empty());
    one.set("uptime_secs", json!(0));
    next(&monitor).await;
    assert_eq!(phases(&monitor), ["done", "queued"]);
    next(&monitor).await;
    assert_eq!(
        one.asked(),
        ["drain false"],
        "resumed, for it was paused here"
    );
    assert_eq!(phases(&monitor), ["done", "failed"]);
    let view = monitor.rollout_view();
    assert_eq!(view[1]["why"], "RESTART_OFF");
    assert!(view[1]["hint"].as_str().unwrap().contains("remote_restart"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn all_go_one_at_a_time_and_stop_at_the_first_failure() {
    let (cannot, a) = Fake::serve("0.3.10", 0).await;
    cannot.set("unavailable", json!(true));
    let (_new, b) = Fake::serve("0.3.15", 0).await;
    let (fails, c) = Fake::serve("0.3.14", 0).await;
    let (last, d) = Fake::serve("0.3.14", 0).await;
    let (dir, monitor, app) =
        monitor_of("rollout-all", &[("a", &a), ("b", &b), ("c", &c), ("d", &d)]).await;
    ask(&app, "/api/rollout", &["a", "b", "c", "d"]).await;
    for _ in 0..3 {
        monitor.rollout_tick(crate::status::now_unix()).await;
    }
    assert_eq!(
        phases(&monitor),
        ["skipped", "current", "updating", "queued"]
    );
    fails.set("upgrading", json!(false));
    fails.set("upgrade_failed_at", json!(5));
    fails.set("upgrade_failed_why", json!("no space left"));
    next(&monitor).await;
    assert_eq!(phases(&monitor), ["skipped", "current", "failed", "left"]);
    let view = monitor.rollout_view();
    assert_eq!(
        (&view[0]["why"], &view[2]["why"]),
        (&json!("not here"), &json!("no space left"))
    );
    next(&monitor).await;
    // An idle one was never paused, and the last was never asked.
    assert_eq!(fails.asked(), ["upgrade"]);
    assert!(last.asked().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stopping_or_resuming_by_hand_leaves_no_server_paused() {
    let (one, url) = Fake::serve("0.3.14", 1).await;
    let (dir, monitor, app) = monitor_of("rollout-stop", &[("s1", &url)]).await;
    ask(&app, "/api/rollout", &["s1"]).await;
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert_eq!(phases(&monitor), ["emptying"]);
    ask(&app, "/api/rollout/stop", &[]).await;
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert_eq!(phases(&monitor), ["cancelled"]);
    assert_eq!(one.asked(), ["upgrade", "drain true", "drain false"]);
    // Resumed on the server's card while it waits: the person's word.
    ask(&app, "/api/rollout", &["s1"]).await;
    monitor.rollout_tick(crate::status::now_unix()).await;
    one.set("draining", json!(false));
    next(&monitor).await;
    assert_eq!(monitor.rollout_view()[0]["why"], "RESUMED");
    // One paused by the person before stays paused after.
    one.asked();
    one.set("draining", json!(true));
    monitor.rollout_tick(crate::status::now_unix()).await;
    one.set("draining", json!(true));
    one.asked();
    next(&monitor).await;
    ask(&app, "/api/rollout", &["s1"]).await;
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert_eq!(monitor.rollout_view()[0]["paused"], false);
    ask(&app, "/api/rollout/stop", &[]).await;
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert_eq!(one.asked(), ["upgrade"]);
    // One that never empties is given back.
    ask(&app, "/api/rollout", &["s1"]).await;
    one.set("draining", json!(false));
    next(&monitor).await;
    monitor
        .rollout_tick(crate::status::now_unix() + EMPTY_SECS + 5)
        .await;
    assert_eq!(phases(&monitor), ["failed"]);
    assert_eq!(monitor.rollout_view()[0]["why"], "NOT_EMPTY");
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert_eq!(one.asked().last().unwrap(), "drain false");
    // Another machine under that name is not touched.
    ask(&app, "/api/rollout", &["s1"]).await;
    let (other, there) = Fake::serve("0.3.14", 0).await;
    let edit = json!({"name": "s1", "url": there, "token": TOKEN});
    answer(&app, local("POST", "/api/servers", Some(edit))).await;
    monitor.rollout_tick(crate::status::now_unix()).await;
    assert!(other.asked().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
