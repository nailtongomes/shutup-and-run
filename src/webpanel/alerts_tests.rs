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
    assert_eq!(web.monitor.alert_state()["no_alerts"], true);
    let (status, _, view, _) = call(
        &web,
        Call::post("/api/web/alerts", json!({"url": url, "pt": true})).cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Where, never the whole address: it is a secret.
    assert_eq!(view["host"], "127.0.0.1");
    assert_eq!(web.monitor.alert_state()["no_alerts"], false);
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

/// 1.5.0: a micro app that does not answer is said after a while, and its
/// return; one that a person stopped is not "back".
#[tokio::test]
async fn an_app_that_fell_is_said_and_one_stopped_is_not() {
    let (web, dir) = panel("alerts-apps");
    let (url, got, _) = receiver().await;
    *web.alerts.0.lock().unwrap() = Kept {
        url,
        pt: true,
        ..Default::default()
    };
    let now = crate::status::now_unix();
    let look = |state: &str, since: i64, full: bool, at: i64| {
        let app = json!({"name": "pdf", "state": state, "since": since, "nearly_full": full});
        healthy(&web, json!({"apps": {"on": 1, "list": [app]}}), json!([]));
        let web = web.clone();
        async move { web.look_for_alerts(at).await }
    };
    look("silent", now, false, now).await;
    assert!(events(&got).is_empty(), "it has just started");
    look("restarting", now - 200, false, now).await;
    assert_eq!(
        got.lock().unwrap()[0]["text"],
        "O micro app pdf (s1) não está respondendo há 3 min"
    );
    assert_eq!(events(&got), pair("problem", "app_down"));
    look("changing", now, false, now + 1).await;
    assert!(events(&got).is_empty());
    look("ok", now, false, now + 2).await;
    assert_eq!(events(&got), pair("resolved", "app_down"));
    look("ok", now, true, now + 3).await;
    assert_eq!(events(&got), pair("problem", "app_nearly_full"));
    look("full", now, true, now + 4).await;
    assert!(events(&got).contains(&pair("problem", "app_full")[0]));
    look("off", now, false, now + 5).await;
    assert!(events(&got).is_empty(), "stopped by a person");

    // 1.7.0: what it writes outside its folder has a limit of its own.
    let disk = |state: &str, at: i64| {
        let app = json!({"name": "pdf", "state": state, "since": now,
            "disk_nearly_full": state == "ok", "full_by": "APP_DISK_FULL"});
        healthy(&web, json!({"apps": {"on": 1, "list": [app]}}), json!([]));
        let web = web.clone();
        async move { web.look_for_alerts(at).await }
    };
    for (state, said) in [("ok", "está gravando muito"), ("full", "parou: gravou")] {
        disk(state, now + 6).await;
        let all = got.lock().unwrap().clone();
        let one = all.iter().find(|one| one["event"] == "problem").unwrap();
        assert_eq!(one["code"], "APP_DISK_FULL");
        assert!(one["text"].as_str().unwrap().contains(said), "{one}");
        events(&got);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 1.4.0: a list of images that became another, and not from this panel.
#[tokio::test]
async fn a_list_changed_elsewhere_is_said_once() {
    let (web, dir) = panel("alerts-allowlist");
    let (url, got, _) = receiver().await;
    *web.alerts.0.lock().unwrap() = Kept {
        url,
        ..Default::default()
    };
    let since = crate::status::now_unix();
    let state = json!({"observe": {"findings": [
        {"code": "OBSERVE_ALLOWLIST_CHANGED", "server": "s1", "since": since},
        {"code": "OBSERVE_DISK_RUNNING_OUT", "server": "s1", "since": since}]}});
    let found = changed(&state);
    assert_eq!(found.len(), 1);
    let said = message("changed", &found["allowlist s1"], since, true);
    assert_eq!(
        said["text"],
        "A lista de imagens permitidas de s1 mudou, e não foi por este painel"
    );
    // The whole way: a reading with another tag, twice looked at.
    healthy(&web, json!({"allowlist_tag": "aa"}), json!([]));
    web.monitor.observe_now(since);
    healthy(&web, json!({"allowlist_tag": "bb"}), json!([]));
    web.monitor.observe_now(since);
    web.look_for_alerts(since).await;
    web.look_for_alerts(since + 15).await;
    assert_eq!(events(&got), pair("changed", "allowlist_changed"));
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

#[tokio::test]
async fn a_disk_a_server_frees_by_itself_is_said_as_solved_and_one_it_cannot_needs_a_person() {
    let (web, dir) = panel("alerts-solved");
    let (url, got, refuse) = receiver().await;
    let now = crate::status::now_unix();
    *web.alerts.0.lock().unwrap() = Kept {
        url,
        ..Default::default()
    };
    let gib = 1u64 << 30;
    let machine = |free: u64, trigger: &str, at: i64, cut: Value| {
        json!({"machine": {"min_free_disk_bytes": 10 * gib, "disk_free_bytes": free * gib,
            "shortage": if free < 10 { json!({"resource": "disk"}) } else { Value::Null },
            "maintenance": {"log_limit_bytes": 500 << 20, "last_cut": cut, "last_attempt":
                {"at": at, "trigger": trigger, "untagged": 0, "freed_bytes": 12 * gib}}}})
    };
    let cut = |at: i64| json!({"at": at, "container": "Acme_gateway", "freed_bytes": 3 * gib});
    let look = |health: Value, at: i64| {
        healthy(&web, health, json!([]));
        web.look_for_alerts(at)
    };
    // Every look is within a reading's life (`STALE_SECS`).
    // What it did last week is not news, nor is the pass of every day.
    look(
        machine(80, "low_disk", now - 90_000, cut(now - 90_000)),
        now,
    )
    .await;
    look(machine(80, "automatic", now, Value::Null), now).await;
    assert!(events(&got).is_empty());
    // Low: its own cleanup is on the way, then it is done.
    look(machine(15, "automatic", now, Value::Null), now + 1).await;
    assert!(events(&got).is_empty());
    refuse.store(true, Ordering::Relaxed);
    look(machine(27, "low_disk", now + 2, cut(now + 2)), now + 3).await;
    refuse.store(false, Ordering::Relaxed);
    web.alerts.0.lock().unwrap().last_failed = None;
    look(machine(27, "low_disk", now + 2, cut(now + 2)), now + 4).await;
    let sent = got.lock().unwrap().clone();
    assert_eq!(
        sent[0]["text"],
        "s1 was low on disk and solved it by itself: 12.0 GiB freed"
    );
    assert_eq!(
        sent[1]["text"],
        "The log of container Acme_gateway (s1) went past the limit and was cut: 3.0 GiB freed"
    );
    assert_eq!(sent[1]["freed_bytes"], 3 * gib);
    let both = [pair("solved", "cleaned"), pair("solved", "log_cut")].concat();
    assert_eq!(events(&got), both);
    // Once, a restart of the panel included.
    let kept = Alerts::open(&dir).0.lock().unwrap().clone();
    assert_eq!(kept.done.len(), 2);
    look(machine(27, "low_disk", now + 2, cut(now + 2)), now + 13).await;
    assert!(events(&got).is_empty());

    // Low again, and the pass was not enough.
    look(machine(15, "low_disk", now + 2, Value::Null), now + 5).await;
    assert!(events(&got).is_empty());
    look(machine(16, "low_disk", now + 6, Value::Null), now + 7).await;
    assert_eq!(events(&got), pair("problem", "disk_low"));
    // Full: said at once, and over only with some room.
    look(machine(9, "low_disk", now + 6, Value::Null), now + 8).await;
    let text = got.lock().unwrap()[0]["text"].clone();
    assert_eq!(text, "s1 needs you: its disk is full and it refuses jobs");
    assert_eq!(events(&got), pair("problem", "disk_full"));
    look(machine(10, "low_disk", now + 6, Value::Null), now + 9).await;
    assert!(events(&got).is_empty());
    look(machine(12, "low_disk", now + 6, Value::Null), now + 10).await;
    let text = got.lock().unwrap()[0]["text"].clone();
    assert_eq!(text, "s1 takes jobs again");
    assert_eq!(events(&got), pair("resolved", "disk_full"));
    look(machine(60, "low_disk", now + 6, Value::Null), now + 11).await;
    assert_eq!(events(&got).len(), 2, "back to normal, and what it freed");
    // A cleanup that does not come does not keep it quiet.
    look(machine(15, "automatic", now, Value::Null), now + 12).await;
    assert!(events(&got).is_empty());
    let since = now + 12 - CLEANING_SECS;
    web.alerts.0.lock().unwrap().low.insert("s1".into(), since);
    look(machine(15, "automatic", since - 1, Value::Null), now + 12).await;
    assert_eq!(events(&got), pair("problem", "disk_low"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn robots_files_near_their_limit_are_said_once_and_over_with_some_room() {
    let state = |used: u64| {
        json!({"servers": [{"name": "s1", "ok_at": 100, "health":
            {"robot_files": {"used_bytes": used, "limit_bytes": 1000, "robots": 2, "days": 60}}}]})
    };
    let look = |used: u64, told: &BTreeMap<String, Told>| {
        problems(&state(used), told, &mut BTreeMap::new(), 100).0
    };
    let none = BTreeMap::new();
    assert!(look(890, &none).is_empty());
    let told = look(900, &none);
    let one = &told["files s1"];
    assert_eq!(
        (one.kind.as_str(), one.code.as_str()),
        ("files_full", "FILES_FULL")
    );
    assert!(message("problem", one, 100, true)["text"]
        .as_str()
        .unwrap()
        .contains("arquivos dos robôs"));
    assert_eq!(look(850, &told).len(), 1);
    assert!(look(790, &told).is_empty());
    // A server with it off, or before it, says nothing.
    let off = json!({"servers": [{"name": "s1", "ok_at": 100, "health": {"robot_files": null}}]});
    assert!(problems(&off, &none, &mut BTreeMap::new(), 100)
        .0
        .is_empty());
}

/// 1.8.0: one robot alone may stop the others.
#[test]
fn a_robot_with_more_than_half_of_the_limit_is_named() {
    let look = |robot: &str, bytes: u64, told: &BTreeMap<String, Told>| {
        let files = json!({"used_bytes": bytes, "limit_bytes": 1000, "robots": 2, "days": 60,
            "largest": {"name": robot, "bytes": bytes}});
        let state = json!({"servers": [{"name": "s1", "ok_at": 100,
            "health": {"robot_files": files}}]});
        problems(&state, told, &mut BTreeMap::new(), 100).0
    };
    let none = BTreeMap::new();
    assert!(look("ACME-1", 500, &none).is_empty());
    let told = look("ACME-1", 510, &none);
    let one = &told["files-most s1 ACME-1"];
    let text = message("problem", one, 100, true)["text"].to_string();
    assert!(
        text.contains("ACME-1 (s1)") && text.contains("metade"),
        "{text}"
    );
    // Over with some room; and another is another notice.
    assert_eq!(look("ACME-1", 460, &told).len(), 1);
    assert!(look("ACME-1", 440, &told).is_empty());
    assert!(look("BETA-1", 460, &told).is_empty());
    assert_eq!(look("BETA-1", 510, &told).len(), 1);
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
