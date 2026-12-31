//! The robots' folders through the API (1.1.0), on a mock of Docker and in
//! the harness's own temporary folder.
use super::*;

fn files_harness(slots: usize) -> (Harness, std::path::PathBuf) {
    let mut settings = settings_extra(slots, "auth_failures = 30");
    let dir = settings.history_path.with_file_name("storage");
    settings.server = true;
    let storage = crate::robotfiles::Storage {
        dir: dir.clone(),
        max: crate::robotfiles::Share::Percent(20),
        days: 60,
    };
    settings.robot_files = Some(storage.clone());
    settings.robot_files_config = Some(crate::robotfiles::Config { on: true, storage });
    let mock = Arc::new(MockRuntime::new());
    let clock = Arc::new(FakeClock::new(1_700_000_000));
    let runtime: Arc<dyn Runtime> = mock.clone();
    let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
    let app = router(launcher.clone());
    let h = Harness {
        app,
        launcher,
        mock,
        clock,
    };
    (h, dir)
}

async fn ask(app: &Router, method: &str, uri: &str, body: &str) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {TOKEN}"));
    if method == "PUT" {
        request = request.header("content-length", body.len());
    }
    let request = request.body(Body::from(body.to_string())).unwrap();
    let sent = stamp(request, [203, 0, 113, 10]);
    json_of(app.clone().oneshot(sent).await.unwrap()).await
}

fn robot_job(name: &str, files: bool) -> Value {
    json!({"image": "alpine", "files": files, "env": {"COMPUTERNAME": name}})
}

async fn push(app: &Router, body: Value) -> (StatusCode, Value) {
    let sent = post(&body.to_string(), Some(TOKEN));
    json_of(app.clone().oneshot(sent).await.unwrap()).await
}

#[tokio::test]
async fn a_robots_folder_has_one_job_at_a_time() {
    let (h, dir) = files_harness(6);
    let (status, first) = push(&h.app, robot_job("ACME-1", true)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    h.launcher.settled().await;
    let spec = h.mock.specs().await.pop().unwrap();
    assert_eq!(spec.binds.len(), 2);
    assert!(spec.env.contains(&"SHUR_FILES_DIR=/files".to_string()));
    assert!(dir.join("robots/ACME-1").is_dir());

    let (status, busy) = push(&h.app, robot_job("ACME-1", true)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        (&busy["code"], &busy["reason"], &busy["job"]),
        (&json!("FILES_IN_USE"), &json!("files_in_use"), &first["id"])
    );
    // Only when both use the folder: the owner's rule.
    let (status, _) = push(&h.app, robot_job("ACME-1", false)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    h.launcher.settled().await;
    let plain = h.mock.specs().await.remove(1);
    assert!(plain.binds.is_empty());
    assert!(!plain.env.iter().any(|pair| pair.starts_with("SHUR_")));
    let (status, _) = push(&h.app, robot_job("BETA-1", true)).await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let (status, why) = push(&h.app, json!({"image": "alpine", "files": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(why["error"].as_str().unwrap().contains("COMPUTERNAME"));

    h.launcher.on_exit(first["id"].as_str().unwrap(), 0).await;
    let (status, _) = push(&h.app, robot_job("ACME-1", true)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn a_repeat_whose_robot_runs_by_another_way_holds_no_slot() {
    let (h, _) = files_harness(4);
    let mut repeat = robot_job("ACME-1", true);
    repeat["repeat"] = json!({"after_secs": 60});
    let (status, made) = push(&h.app, repeat).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{made}");
    h.launcher.settled().await;
    let row = h.launcher.store().repeats().unwrap().remove(0);
    h.launcher.on_exit(&row.last_job.unwrap(), 0).await;
    crate::repeat::pass(&h.launcher).await;
    let (status, other) = push(&h.app, robot_job("ACME-1", true)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{other}");
    h.launcher.settled().await;
    h.clock.set(crate::clock::Clock::now_unix(&*h.clock) + 100);
    crate::repeat::pass(&h.launcher).await;
    let (_, list) = ask(&h.app, "GET", "/v1/repeats", "").await;
    let row = &list["repeats"][0];
    assert_eq!(row["files"], true);
    assert_eq!(row["state"], "interval", "not `waiting`, which has a slot");
    assert!(row["note"].as_str().unwrap().contains("ACME-1 is running"));
    h.launcher.on_exit(other["id"].as_str().unwrap(), 0).await;
    h.clock.set(crate::clock::Clock::now_unix(&*h.clock) + 31);
    crate::repeat::pass(&h.launcher).await;
    h.launcher.settled().await;
    let row = h.launcher.store().repeats().unwrap().remove(0);
    assert_eq!(row.runs, 2, "{:?}", row.note);
}

#[tokio::test]
async fn the_owner_lists_sends_takes_and_deletes_files() {
    let (h, dir) = files_harness(4);
    let app = &h.app;
    let at = "/v1/files/file?robot=ACME-1&path=entrada/lista%20de%20notas.csv";
    assert_eq!(ask(app, "PUT", at, "a;b").await.0, StatusCode::OK);
    assert_eq!(
        ask(app, "GET", at, "").await,
        (StatusCode::OK, json!("a;b"))
    );
    let shared = "/v1/files/file?shared=true&path=helper.py";
    assert_eq!(ask(app, "PUT", shared, "print(1)").await.0, StatusCode::OK);
    h.launcher.watch_files(true).await;
    let (_, seen) = ask(app, "GET", "/v1/files", "").await;
    assert_eq!(seen["robots"][0]["name"], "ACME-1");
    assert_eq!(seen["robots"][0]["files"], 1);
    assert_eq!(seen["shared"]["files"], 1);
    let (_, listed) = ask(app, "GET", "/v1/files/list?robot=ACME-1&path=entrada", "").await;
    assert_eq!(listed["entries"][0]["name"], "lista de notas.csv");
    let (_, health) = ask(app, "GET", "/health", "").await;
    assert_eq!(health["robot_files"]["robots"], 1);

    for bad in [
        "/v1/files/file?robot=ACME-1&path=../../jobs.sqlite",
        "/v1/files/file?robot=..&path=jobs.sqlite",
        "/v1/files/file?robot=ACME-1&path=/etc/passwd",
        "/v1/files/file?path=x",
    ] {
        assert!(ask(app, "GET", bad, "").await.0.is_client_error(), "{bad}");
        assert!(ask(app, "PUT", bad, "x").await.0.is_client_error(), "{bad}");
    }
    let (status, _) = ask(app, "DELETE", "/v1/files?shared=true", "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the shared one stays");

    // While it runs, its files are its own; the shared ones are not.
    let (_, job) = push(app, robot_job("ACME-1", true)).await;
    h.launcher.settled().await;
    for (method, uri) in [("PUT", at), ("DELETE", "/v1/files?robot=ACME-1")] {
        let (status, why) = ask(app, method, uri, "x").await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(why["code"], "FILES_IN_USE");
    }
    assert_eq!(ask(app, "PUT", shared, "print(2)").await.0, StatusCode::OK);
    assert_eq!(ask(app, "GET", at, "").await.0, StatusCode::OK);
    h.launcher.on_exit(job["id"].as_str().unwrap(), 0).await;

    let one = "/v1/files?robot=ACME-1&path=entrada";
    assert_eq!(ask(app, "DELETE", one, "").await.0, StatusCode::OK);
    assert_eq!(ask(app, "GET", at, "").await.0, StatusCode::NOT_FOUND);
    let whole = "/v1/files?robot=ACME-1";
    assert_eq!(ask(app, "DELETE", whole, "").await.0, StatusCode::OK);
    let (_, seen) = ask(app, "GET", "/v1/files", "").await;
    assert_eq!(seen["robots"], json!([]));
    assert!(!dir.join("robots/ACME-1").exists());
    assert_eq!(ask(app, "DELETE", whole, "").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn robots_past_their_limit_start_nothing_with_files() {
    let (h, dir) = files_harness(4);
    let mut settings = h.launcher.settings().clone();
    // Under what a config or the panel may set: a test does not fill 512 MiB.
    settings.robot_files.as_mut().unwrap().max = crate::robotfiles::Share::Bytes(1);
    let runtime: Arc<dyn Runtime> = h.mock.clone();
    let launcher = Launcher::with_clock(settings, runtime, h.clock.clone()).unwrap();
    std::fs::create_dir_all(dir.join("robots/BETA-1")).unwrap();
    std::fs::write(dir.join("robots/BETA-1/big"), "x".repeat(9000)).unwrap();
    launcher.watch_files(true).await;
    let app = router(launcher.clone());
    let (status, why) = push(&app, robot_job("ACME-1", true)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(why["code"], "FILES_FULL");
    let (status, _) = push(&app, robot_job("ACME-1", false)).await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let off = harness(2);
    let (status, why) = push(&off.app, robot_job("ACME-1", true)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(why["code"], "FILES_OFF");
    let (status, _) = ask(&off.app, "GET", "/v1/files", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_panel_turns_it_on_and_off_and_sets_how_much() {
    let (h, dir) = files_harness(4);
    let at = "/v1/files/settings";
    let (status, now) = ask(&h.app, "GET", at, "").await;
    assert_eq!(status, StatusCode::OK, "{now}");
    assert_eq!(
        (&now["on"], &now["max"], &now["days"]),
        (&json!(true), &json!("20%"), &json!(60))
    );
    for bad in [
        r#"{"on":true,"max":"100m","days":60}"#,
        r#"{"on":true,"max":"95%","days":60}"#,
        r#"{"on":true,"max":"900000t","days":60}"#,
        r#"{"on":true,"max":"1g","days":4000}"#,
        r#"{"on":true,"max":"1g","days":60,"folder":"/etc"}"#,
    ] {
        let (status, why) = ask(&h.app, "PUT", at, bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(why["code"], "FILES_SETTING_INVALID", "{bad}");
    }
    let (status, now) = ask(&h.app, "PUT", at, r#"{"on":true,"max":"1024m","days":0}"#).await;
    assert_eq!(status, StatusCode::OK, "{now}");
    assert_eq!(
        (&now["max"], &now["limit_bytes"], &now["config"]["max"]),
        (&json!("1g"), &json!(1 << 30), &json!("20%"))
    );

    // Off: the files stay, no robot with files starts, and the rest does.
    let file = "/v1/files/file?robot=ACME-1&path=checkpoint";
    assert_eq!(ask(&h.app, "PUT", file, "41").await.0, StatusCode::OK);
    let (_, now) = ask(&h.app, "PUT", at, r#"{"on":false,"max":"1g","days":0}"#).await;
    assert_eq!((&now["on"], &now["max"]), (&json!(false), &json!("1g")));
    let (_, why) = push(&h.app, robot_job("ACME-1", true)).await;
    assert_eq!(why["code"], "FILES_OFF");
    let (status, _) = push(&h.app, robot_job("ACME-1", false)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(dir.join("robots/ACME-1/checkpoint").is_file());
    let (_, health) = ask(&h.app, "GET", "/health", "").await;
    assert!(health["robot_files"].is_null());

    // A restart keeps it; a later change at the machine is the last word.
    let again = |settings: crate::config::Settings| {
        let runtime: Arc<dyn Runtime> = h.mock.clone();
        Launcher::with_clock(settings, runtime, h.clock.clone()).unwrap()
    };
    let mut settings = h.launcher.settings().clone();
    assert_eq!(again(settings.clone()).effective().robot_files, None);
    let config = settings.robot_files_config.as_mut().unwrap();
    config.storage.days = 90;
    settings.robot_files = config.in_force();
    let now = again(settings).effective().robot_files.clone().unwrap();
    assert_eq!(
        (now.days, now.max),
        (90, crate::robotfiles::Share::Percent(20))
    );
}

/// 1.7.0: what does not arrive whole leaves the file that was there as it
/// was, and nothing beside it.
#[tokio::test]
async fn a_send_that_goes_wrong_leaves_the_file_before() {
    let (h, dir) = files_harness(4);
    let uri = "/v1/files/file?robot=ACME-1&path=table.csv";
    assert_eq!(ask(&h.app, "PUT", uri, "whole").await.0, StatusCode::OK);
    let send = |said: Option<u64>, body: Body| {
        let app = h.app.clone();
        async move {
            let mut request = Request::builder()
                .method("PUT")
                .uri(uri)
                .header("authorization", format!("Bearer {TOKEN}"));
            if let Some(said) = said {
                request = request.header("content-length", said);
            }
            let sent = stamp(request.body(body).unwrap(), [203, 0, 113, 10]);
            json_of(app.oneshot(sent).await.unwrap()).await
        }
    };
    let cut = futures_util::stream::iter([
        Ok(axum::body::Bytes::from("ha")),
        Err(std::io::Error::other("hung up")),
    ]);
    let most = crate::robotfiles::MAX_UPLOAD;
    for (what, said, body, status, code) in [
        (
            "cut",
            Some(9),
            Body::from_stream(cut),
            409,
            "FILES_NOT_DONE",
        ),
        ("short", Some(9), Body::from("half"), 409, "FILES_NOT_DONE"),
        ("long", Some(2), Body::from("more"), 409, "FILES_NOT_DONE"),
        ("no size", None, Body::from("x"), 411, "FILES_TOO_LARGE"),
        (
            "large",
            Some(most + 1),
            Body::empty(),
            413,
            "FILES_TOO_LARGE",
        ),
    ] {
        let (got, why) = send(said, body).await;
        assert_eq!(
            (got.as_u16(), &why["code"]),
            (status, &json!(code)),
            "{what}"
        );
        let own: Vec<_> = std::fs::read_dir(dir.join("robots/ACME-1"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(own, ["table.csv"], "{what}");
        assert_eq!(
            ask(&h.app, "GET", uri, "").await.1,
            json!("whole"),
            "{what}"
        );
    }
}

/// 1.7.0: the micro apps leave there what they remove, with the robots' files
/// off too.
#[tokio::test]
async fn what_was_deleted_goes_at_the_start_though_it_is_off() {
    let (h, dir) = files_harness(4);
    let at = "/v1/files/settings";
    let (status, _) = ask(&h.app, "PUT", at, r#"{"on":false,"max":"1g","days":0}"#).await;
    assert_eq!(status, StatusCode::OK);
    std::fs::create_dir_all(dir.join("trash/half/deep")).unwrap();
    std::fs::write(dir.join("trash/half/deep/x"), "x").unwrap();
    std::fs::write(dir.join("trash/one"), "x").unwrap();
    h.launcher.empty_trash().await;
    assert_eq!(std::fs::read_dir(dir.join("trash")).unwrap().count(), 0);
}

/// 1.8.0: a delete may be undone for some days, and ends by itself.
#[tokio::test]
async fn what_was_deleted_comes_back_within_its_days() {
    let (h, dir) = files_harness(4);
    let app = &h.app;
    let at = "/v1/files/file?robot=ACME-1&path=entrada/notas.csv";
    ask(app, "PUT", at, "a;b").await;
    let shared = "/v1/files/file?shared=true&path=helper.py";
    ask(app, "PUT", shared, "print(1)").await;
    let deleted = || async {
        let (_, seen) = ask(app, "GET", "/v1/files", "").await;
        assert_eq!(seen["undo_days"], 7);
        seen["deleted"].as_array().unwrap().clone()
    };
    let whole = "/v1/files?robot=ACME-1";
    let folder = "/v1/files?robot=ACME-1&path=entrada";
    let one = "/v1/files?shared=true&path=helper.py";
    for uri in [folder, one] {
        let (status, said) = ask(app, "DELETE", uri, "").await;
        assert_eq!((status, &said["undo_days"]), (StatusCode::OK, &json!(7)));
        assert!(said["id"].is_string());
    }
    let of = |all: &[Value], robot: Value, path: Value| {
        let found = all
            .iter()
            .find(|x| x["robot"] == robot && x["path"] == path);
        found.map(|x| x["id"].as_str().unwrap().to_string())
    };
    let all = deleted().await;
    assert_eq!(all.len(), 2);
    let entrada = of(&all, json!("ACME-1"), json!("entrada")).unwrap();
    let helper = of(&all, Value::Null, json!("helper.py")).unwrap();
    // Counted apart, a moment later.
    for turn in 0.. {
        let all = deleted().await;
        let of_it = all.iter().find(|x| x["id"] == entrada.as_str()).unwrap();
        if of_it["files"] == 1 && of_it["bytes"].as_u64() > Some(0) {
            break;
        }
        assert!(turn < 200, "{all:?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Not over another of that name, and with its folder made again.
    let back = |id: &str| format!("/v1/files/deleted/{id}");
    ask(app, "PUT", shared, "print(2)").await;
    let (status, why) = ask(app, "POST", &back(&helper), "").await;
    assert_eq!(
        (status, &why["code"]),
        (StatusCode::CONFLICT, &json!("FILES_THERE"))
    );
    assert_eq!(ask(app, "DELETE", whole, "").await.0, StatusCode::OK);
    assert!(!dir.join("robots/ACME-1").exists());
    assert_eq!(
        ask(app, "POST", &back(&entrada), "").await.0,
        StatusCode::OK
    );
    assert_eq!(
        ask(app, "GET", at, "").await,
        (StatusCode::OK, json!("a;b"))
    );
    assert_eq!(
        ask(app, "POST", &back(&entrada), "").await.0,
        StatusCode::NOT_FOUND
    );

    // Not while its robot runs.
    ask(app, "DELETE", folder, "").await;
    let entrada = of(&deleted().await, json!("ACME-1"), json!("entrada")).unwrap();
    let (_, job) = push(app, robot_job("ACME-1", true)).await;
    h.launcher.settled().await;
    let (_, why) = ask(app, "POST", &back(&entrada), "").await;
    assert_eq!(why["code"], "FILES_IN_USE");
    h.launcher.on_exit(job["id"].as_str().unwrap(), 0).await;

    for odd in ["..", "x", "what.json", "%2e%2e%2frobots"] {
        for method in ["POST", "DELETE"] {
            let (status, _) = ask(app, method, &back(odd), "").await;
            assert!(status.is_client_error(), "{method} {odd}: {status}");
        }
    }
    assert!(dir.join("robots/ACME-1").exists());

    // One ended by hand, the others when their days are over.
    assert_eq!(
        ask(app, "DELETE", &back(&helper), "").await.0,
        StatusCode::OK
    );
    let left = deleted().await.len();
    h.launcher.end_deleted().await;
    assert_eq!(deleted().await.len(), left);
    std::fs::create_dir_all(dir.join("deleted/abc123")).unwrap();
    h.clock
        .set(crate::clock::Clock::now_unix(&*h.clock) + 7 * 86_400);
    h.launcher.end_deleted().await;
    assert_eq!(std::fs::read_dir(dir.join("deleted")).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(dir.join("trash")).unwrap().count(), 0);
    let (_, health) = ask(app, "GET", "/health", "").await;
    assert_eq!(health["robot_files"]["largest"], Value::Null);
}

/// What was deleted is counted apart, with its files open: Windows moves no
/// folder like that, so what comes right after a delete waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_delete_is_undone_or_ended_right_after_it() {
    let (h, dir) = files_harness(4);
    let app = &h.app;
    let own = dir.join("robots/ACME-1");
    for folder in 0..20 {
        let folder = own.join(folder.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        for file in 0..20 {
            std::fs::write(folder.join(file.to_string()), "a;b").unwrap();
        }
    }
    let delete = || async {
        let (_, said) = ask(app, "DELETE", "/v1/files?robot=ACME-1", "").await;
        format!("/v1/files/deleted/{}", said["id"].as_str().unwrap())
    };
    for _ in 0..10 {
        let at = delete().await;
        let (status, why) = ask(app, "POST", &at, "").await;
        assert_eq!(status, StatusCode::OK, "{why}");
        assert!(own.join("19/19").exists());
    }
    let at = delete().await;
    let (status, why) = ask(app, "DELETE", &at, "").await;
    assert_eq!(status, StatusCode::OK, "{why}");
    assert_eq!(std::fs::read_dir(dir.join("deleted")).unwrap().count(), 0);
}

/// With little disk left a delete frees it at once.
#[tokio::test]
async fn with_the_disk_low_a_delete_is_for_good() {
    let (h, dir) = files_harness(4);
    let at = "/v1/files/file?robot=ACME-1&path=notas.csv";
    ask(&h.app, "PUT", at, "a;b").await;
    h.launcher.watch_files(true).await;
    let (_, health) = ask(&h.app, "GET", "/health", "").await;
    assert_eq!(health["robot_files"]["largest"]["name"], "ACME-1");
    ask(&h.app, "DELETE", "/v1/files?robot=ACME-1", "").await;
    // Counted by its own service: the one below is another.
    while ask(&h.app, "GET", "/v1/files", "").await.1["deleted"][0]["bytes"].is_null() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let mut settings = h.launcher.settings().clone();
    settings.min_free_disk = u64::MAX / 4;
    let runtime: Arc<dyn Runtime> = h.mock.clone();
    let launcher = Launcher::with_clock(settings, runtime, h.clock.clone()).unwrap();
    // What waited goes too.
    launcher.end_deleted().await;
    assert_eq!(std::fs::read_dir(dir.join("deleted")).unwrap().count(), 0);
    let app = router(launcher);
    let (_, seen) = ask(&app, "GET", "/v1/files", "").await;
    assert_eq!(
        (&seen["undo_days"], &seen["deleted"]),
        (&json!(0), &json!([]))
    );
    std::fs::create_dir_all(dir.join("robots/ACME-1")).unwrap();
    let (status, said) = ask(&app, "DELETE", "/v1/files?robot=ACME-1", "").await;
    assert_eq!(
        (status, &said["undo_days"], &said["id"]),
        (StatusCode::OK, &json!(0), &Value::Null)
    );
}

/// 1.8.0: a whole folder, or one inside it, as a zip; no link is followed.
#[tokio::test]
async fn a_robots_folder_comes_as_one_zip() {
    let (h, dir) = files_harness(4);
    for path in ["entrada/a.csv", "b.txt"] {
        let at = format!("/v1/files/file?robot=ACME-1&path={path}");
        ask(&h.app, "PUT", &at, "a;b").await;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("jobs.sqlite"), dir.join("robots/ACME-1/link")).unwrap();
    let take = |uri: &'static str| {
        let request = Request::builder()
            .uri(uri)
            .header("authorization", "Bearer test-token-value-ok")
            .body(Body::empty())
            .unwrap();
        h.app.clone().oneshot(request)
    };
    let answer = take("/v1/files/zip?robot=ACME-1").await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.headers()["content-type"], "application/zip");
    #[cfg(unix)]
    assert_eq!(answer.headers()[crate::zipped::MISSED], "1");
    let has = |zip: &[u8], name: &str| zip.windows(name.len()).any(|w| w == name.as_bytes());
    let zip = answer.into_body().collect().await.unwrap().to_bytes();
    assert!(zip.starts_with(b"PK") && has(&zip, "entrada/a.csv") && has(&zip, "b.txt"));
    let inner = take("/v1/files/zip?robot=ACME-1&path=entrada")
        .await
        .unwrap();
    let zip = inner.into_body().collect().await.unwrap().to_bytes();
    assert!(has(&zip, "a.csv") && !has(&zip, "b.txt"));
    assert_eq!(std::fs::read_dir(dir.join("trash")).unwrap().count(), 0);
    for bad in [
        "/v1/files/zip?robot=ACME-1&path=../..",
        "/v1/files/zip?robot=NONE",
        "/v1/files/zip",
    ] {
        assert!(take(bad).await.unwrap().status().is_client_error(), "{bad}");
    }
}

/// 1.9.0: what the panel shares by a link is out of the robots' reach and
/// limit, and goes by itself when its time is over.
#[tokio::test]
async fn a_file_to_share_has_a_place_and_an_end_of_its_own() {
    let (h, dir) = files_harness(4);
    let app = &h.app;
    h.launcher.watch_files(true).await;
    let now = crate::clock::Clock::now_unix(&*h.clock);
    let (id, day) = ("0123456789abcdef0123", 86_400);
    let at = format!("/v1/files/sent/{id}");
    let put =
        |id: &str, name: &str, until: u64| format!("/v1/files/sent/{id}?name={name}&until={until}");
    let good = put(id, "relat%C3%B3rio.csv", now + day);
    let (status, said) = ask(app, "PUT", &good, "a;b").await;
    assert_eq!((status, &said["bytes"]), (StatusCode::OK, &json!(3)));
    assert_eq!(
        ask(app, "GET", &at, "").await,
        (StatusCode::OK, json!("a;b"))
    );
    let (status, said) = ask(app, "PUT", &good, "other").await;
    assert_eq!(
        (status, &said["code"]),
        (StatusCode::CONFLICT, &json!("FILES_THERE"))
    );
    for bad in [
        put("..", "a", now + day),
        put("0123", "a", now + day),
        put("0123456789abcdef9999", "a/b", now + day),
        put("0123456789abcdef9999", "%20", now + day),
        put("0123456789abcdef9999", "a", now),
        put("0123456789abcdef9999", "a", now + 32 * day),
    ] {
        let (status, _) = ask(app, "PUT", &bad, "x").await;
        assert!(status.is_client_error(), "{bad}: {status}");
    }
    assert_eq!(std::fs::read_dir(dir.join("sent")).unwrap().count(), 1);

    // Counted apart: no robot has less for it.
    let (_, health) = ask(app, "GET", "/health", "").await;
    let files = &health["robot_files"];
    assert_eq!(files["sent"], json!({"files": 1, "bytes": 3}));
    assert_eq!(
        (&files["used_bytes"], &files["robots"]),
        (&json!(0), &json!(0))
    );

    let later = json!({"until": now + 3 * day}).to_string();
    let (status, said) = ask(app, "POST", &at, &later).await;
    assert_eq!(
        (status, &said["until"]),
        (StatusCode::OK, &json!(now + 3 * day))
    );
    // One its sender left half way, long ago and now.
    for (id, old) in [("aaaaaaaaaaaaaaaa", true), ("bbbbbbbbbbbbbbbb", false)] {
        let own = dir.join("sent").join(id);
        std::fs::create_dir_all(&own).unwrap();
        #[cfg(unix)]
        if old {
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 3600);
            std::fs::File::open(&own).unwrap().set_modified(at).unwrap();
        }
        let _ = old;
    }
    h.clock.set(now + 2 * day);
    h.launcher.end_sent().await;
    assert_eq!(ask(app, "GET", &at, "").await.0, StatusCode::OK);
    assert_eq!(dir.join("sent/aaaaaaaaaaaaaaaa").exists(), cfg!(windows));
    assert!(dir.join("sent/bbbbbbbbbbbbbbbb").exists());
    h.clock.set(now + 3 * day);
    assert_eq!(ask(app, "GET", &at, "").await.0, StatusCode::NOT_FOUND);
    h.launcher.end_sent().await;
    assert!(!dir.join("sent").join(id).exists());

    let again = put(id, "x", now + 4 * day);
    assert_eq!(ask(app, "PUT", &again, "x").await.0, StatusCode::OK);
    assert_eq!(ask(app, "DELETE", &at, "").await.0, StatusCode::OK);
    assert_eq!(ask(app, "DELETE", &at, "").await.0, StatusCode::NOT_FOUND);
    let (_, seen) = ask(app, "GET", "/v1/files", "").await;
    assert_eq!(seen["sent"], json!({"files": 0, "bytes": 0}));
}
