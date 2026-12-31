//! Micro apps through the API, on a mock of Docker, with a server of the
//! test's own in the place of the container's.
use super::*;
use crate::api::tests::{server_harness, Harness};
use axum::body::Body;
use axum::extract::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// What an app hears, said back; `/big` is more than one packet, `/moved`
/// leads elsewhere.
async fn echo() -> u16 {
    let app = Router::new().fallback(|request: Request| async move {
        let (head, body) = request.into_parts();
        let body = body
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        let headers: BTreeMap<String, String> = head
            .headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("?").to_string()))
            .collect();
        Json(
            json!({"method": head.method.as_str(), "uri": head.uri.to_string(),
            "headers": headers, "body": String::from_utf8_lossy(&body)}),
        )
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

fn harness(slots: usize) -> (Harness, std::path::PathBuf) {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("sar-apps-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let extra = format!("robot_files_dir = '{}'", dir.display());
    let mut h = server_harness(slots, &extra);
    // As `serve` sets it: the panel may change the slots.
    let mut settings = h.launcher.settings().clone();
    settings.remote_max_slots = Some(16);
    settings.history_path = dir.with_extension("sqlite");
    let runtime: Arc<dyn crate::runtime::Runtime> = h.mock.clone();
    h.launcher = Launcher::with_clock(settings, runtime, h.clock.clone()).unwrap();
    h.app = crate::api::router(h.launcher.clone());
    h.launcher.apps.patience.store(2, Ordering::Relaxed);
    (h, dir)
}

fn up() -> AppSeen {
    AppSeen {
        running: true,
        address: Some([127, 0, 0, 1].into()),
        ..AppSeen::default()
    }
}

async fn ask(h: &Harness, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let text = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "Bearer test-token-value-ok")
        .header("x-shur-for", "203.0.113.9")
        .header("x-shur-host", "apps.example.com")
        .header("x-shur-authorization", "Bearer of-the-app")
        .header("x-forwarded-for", "198.51.100.1")
        .body(Body::from(text))
        .unwrap();
    let answer = h.app.clone().oneshot(request).await.unwrap();
    let status = answer.status();
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn settled(h: &Harness, name: &str) -> Value {
    for _ in 0..400 {
        let (_, app) = ask(h, "GET", &format!("/v1/apps/{name}"), Value::Null).await;
        if app["state"] != "changing" {
            // One that was removed answers why it is not there.
            if app["code"].is_null() {
                crate::contract::check_value_schema("micro-app.schema.json#/$defs/app", &app);
            }
            return app;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{name} is still changing");
}

async fn made(h: &Harness, name: &str, port: u16) -> Value {
    let form = json!({"name": name, "image": "alpine", "port": port, "memory": "64m",
        "env": {"KEY": "example-value"}});
    let (status, body) = ask(h, "POST", "/v1/apps", form).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    settled(h, name).await
}

#[tokio::test]
async fn an_app_takes_a_slot_and_what_is_asked_of_it_reaches_it() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    let port = echo().await;
    let app = made(&h, "pdf", port).await;
    assert_eq!(
        (&app["state"], &app["on"]),
        (&json!("ok"), &json!(true)),
        "{app}"
    );
    // Of its env the names only.
    assert_eq!(app["env"], json!(["KEY"]));
    assert!(!app.to_string().contains("example-value"));
    let (_, spec) = h.mock.apps().await["app-pdf"].clone();
    for has in [
        "SHUR_APP_PATH=/pdf",
        "SHUR_DATA_DIR=/data",
        "KEY=example-value",
    ] {
        assert!(spec.env.contains(&has.to_string()), "{:?}", spec.env);
    }
    assert!(spec.env.contains(&format!("PORT={port}")));
    assert_eq!(spec.data, dir.join("apps/pdf"));
    assert!(spec.data.is_dir());

    let (_, health) = ask(&h, "GET", "/health", Value::Null).await;
    assert_eq!(health["slots_total"], 2);
    assert_eq!(health["apps"]["on"], 1);
    assert_eq!(health["apps"]["list"][0]["state"], "ok");

    let (status, heard) = ask(&h, "POST", "/v1/apps/pdf/http/a%2Fb?x=1", json!({"n": 1})).await;
    assert_eq!(status, StatusCode::OK, "{heard}");
    assert_eq!(heard["uri"], "/a%2Fb?x=1");
    assert_eq!(heard["body"], "{\"n\":1}");
    let headers = &heard["headers"];
    // This server's token stays here.
    assert_eq!(headers["authorization"], "Bearer of-the-app");
    assert!(!heard.to_string().contains("test-token-value-ok"));
    assert_eq!(headers["x-forwarded-for"], "203.0.113.9");
    assert_eq!(headers["host"], "apps.example.com");
    assert_eq!(headers["x-forwarded-prefix"], "/pdf");
    assert!(headers.get("x-shur-for").is_none());
    for root in ["/v1/apps/pdf/http", "/v1/apps/pdf/http/"] {
        assert_eq!(ask(&h, "GET", root, Value::Null).await.1["uri"], "/");
    }

    // One slot is the jobs', whatever is asked.
    made(&h, "site", port).await;
    let form = json!({"name": "third", "image": "alpine", "memory": "64m"});
    let (status, body) = ask(&h, "POST", "/v1/apps", form).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!(NO_SLOT))
    );
    assert_eq!(h.launcher.job_slots(), 1);
    // Another cannot be made with a name that is taken.
    let form = json!({"name": "pdf", "image": "alpine", "memory": "64m"});
    assert_eq!(ask(&h, "POST", "/v1/apps", form).await.1["code"], EXISTS);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn what_an_app_may_not_be_is_refused() {
    let (h, dir) = harness(4);
    let base = json!({"name": "ok", "image": "alpine", "memory": "64m"});
    for (field, value) in [
        ("name", json!("../x")),
        ("name", json!("Up")),
        ("name", json!("a.before")),
        ("name", json!("-a")),
        ("name", json!("")),
        ("port", json!(0)),
        ("memory", json!("1m")),
        ("memory", json!("lots")),
        ("cpu", json!(0)),
        ("data_max", json!("1m")),
        ("upload_max", json!("99999g")),
        ("env", json!({"A=B": "x"})),
        ("binds", json!(["/:/host"])),
        ("privileged", json!(true)),
    ] {
        let mut form = base.clone();
        form[field] = value.clone();
        let (status, body) = ask(&h, "POST", "/v1/apps", form).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field} {value}: {body}");
        assert_eq!(body["code"], INVALID);
    }
    let mut form = base.clone();
    form["image"] = json!("ghcr.io/other/evil");
    assert_eq!(
        ask(&h, "POST", "/v1/apps", form).await.1["code"],
        NOT_ALLOWED
    );
    let mut form = base.clone();
    form["memory"] = json!("60g");
    assert_eq!(ask(&h, "POST", "/v1/apps", form).await.1["code"], NO_MEMORY);
    assert_eq!(h.launcher.apps.on(), 0);
    assert!(h.mock.apps().await.is_empty());
    let (status, body) = ask(&h, "GET", "/v1/apps/none/http/", Value::Null).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::NOT_FOUND, &json!(NOT_FOUND))
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_new_version_that_does_not_answer_gives_way_to_the_one_before() {
    let (h, dir) = harness(4);
    h.mock.next_app(up()).await;
    let port = echo().await;
    made(&h, "pdf", port).await;

    let bad = json!({"image": "alpine:2", "port": 1});
    let (status, _) = ask(&h, "PATCH", "/v1/apps/pdf", bad).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let app = settled(&h, "pdf").await;
    assert_eq!(app["image"], "alpine");
    assert_eq!(app["state"], "ok", "{app}");
    assert_eq!(app["note"]["code"], NO_ANSWER);
    assert_eq!(app["note"]["kept"], true);
    let there = h.mock.apps().await;
    assert_eq!(there.keys().collect::<Vec<_>>(), ["app-pdf"]);
    assert_eq!(there["app-pdf"].1.image, "alpine");

    let good = json!({"image": "alpine:3", "port": port, "env": {"NEW": "1"},
        "env_remove": ["KEY"]});
    ask(&h, "PATCH", "/v1/apps/pdf", good).await;
    let app = settled(&h, "pdf").await;
    assert_eq!(
        (&app["image"], &app["note"]),
        (&json!("alpine:3"), &Value::Null)
    );
    assert_eq!(app["env"], json!(["NEW"]));
    assert_eq!(h.mock.apps().await.len(), 1);

    // Only what this service keeps: the container is not touched.
    let killed = h.mock.killed().await.len();
    let (status, app) = ask(&h, "PATCH", "/v1/apps/pdf", json!({"data_max": "1g"})).await;
    assert_eq!(
        (status, &app["data_max_bytes"]),
        (StatusCode::OK, &json!(1u64 << 30))
    );
    assert_eq!(h.mock.killed().await.len(), killed);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_first_start_that_fails_frees_its_slot() {
    let (h, dir) = harness(3);
    h.mock
        .next_app(AppSeen {
            restarting: true,
            restarts: 0,
            exit_code: 3,
            ..AppSeen::default()
        })
        .await;
    let app = made(&h, "pdf", 1).await;
    assert_eq!((&app["on"], &app["state"]), (&json!(false), &json!("off")));
    assert_eq!(app["note"]["code"], NO_ANSWER);
    assert_eq!(h.launcher.job_slots(), 3);
    // Asked again, with what was wrong put right.
    h.mock.next_app(up()).await;
    let port = echo().await;
    let (status, _) = ask(&h, "PATCH", "/v1/apps/pdf", json!({"port": port})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = ask(&h, "POST", "/v1/apps/pdf/start", Value::Null).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(settled(&h, "pdf").await["state"], "ok");

    let (status, _) = ask(&h, "POST", "/v1/apps/pdf/stop", Value::Null).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let app = settled(&h, "pdf").await;
    assert_eq!((&app["on"], &app["state"]), (&json!(false), &json!("off")));
    assert_eq!(h.launcher.job_slots(), 3);
    let (status, body) = ask(&h, "GET", "/v1/apps/pdf/http/", Value::Null).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!(NOT_RUNNING))
    );

    std::fs::write(dir.join("apps/pdf/db.sqlite"), "x").unwrap();
    let (status, _) = ask(&h, "DELETE", "/v1/apps/pdf", Value::Null).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(settled(&h, "pdf").await["code"], NOT_FOUND);
    assert!(!dir.join("apps/pdf").exists());
    assert!(h.mock.apps().await.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_watch_makes_again_what_is_gone_and_stops_what_is_full() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    let port = echo().await;
    made(&h, "pdf", port).await;

    h.mock.set_app("app-pdf", None).await;
    h.launcher.watch_once(false).await;
    assert_eq!(settled(&h, "pdf").await["state"], "ok");
    assert!(h.mock.apps().await.contains_key("app-pdf"));

    // It falls in a loop: said as such though it answers at this moment.
    let mut falls = up();
    falls.restarts = 3;
    h.mock.set_app("app-pdf", Some(falls)).await;
    h.launcher.watch_once(false).await;
    let (_, health) = ask(&h, "GET", "/health", Value::Null).await;
    assert_eq!(health["apps"]["list"][0]["state"], "restarting");

    std::fs::write(dir.join("apps/pdf/big"), vec![0u8; 17 << 20]).unwrap();
    ask(&h, "PATCH", "/v1/apps/pdf", json!({"data_max": "16m"})).await;
    h.launcher.watch_once(true).await;
    let (_, app) = ask(&h, "GET", "/v1/apps/pdf", Value::Null).await;
    assert_eq!(
        (&app["on"], &app["state"]),
        (&json!(false), &json!("full")),
        "{app}"
    );
    let (_, body) = ask(&h, "POST", "/v1/apps/pdf/start", Value::Null).await;
    assert_eq!(body["code"], DATA_FULL);
    ask(&h, "PATCH", "/v1/apps/pdf", json!({"data_max": "64m"})).await;
    let (status, _) = ask(&h, "POST", "/v1/apps/pdf/start", Value::Null).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(settled(&h, "pdf").await["state"], "ok");
    let _ = std::fs::remove_dir_all(dir);
}

/// A change this service ended in the middle of.
#[tokio::test]
async fn a_change_cut_short_leaves_the_version_before() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    made(&h, "pdf", echo().await).await;
    let runtime = h.launcher.runtime();
    let (_, mut spec) = h.mock.apps().await["app-pdf"].clone();
    runtime
        .app_rename("app-pdf", "app-pdf.before")
        .await
        .unwrap();
    spec.image = "alpine:half".into();
    runtime.app_create("app-pdf", &spec).await.unwrap();
    h.launcher.recover_apps().await;
    let there = h.mock.apps().await;
    assert_eq!(there.len(), 1);
    assert_eq!(there["app-pdf"].1.image, "alpine");
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[tokio::test]
async fn its_folder_comes_as_a_zip_with_no_link_followed() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    made(&h, "pdf", echo().await).await;
    let data = dir.join("apps/pdf");
    std::fs::create_dir_all(data.join("in/deep")).unwrap();
    std::fs::write(data.join("in/deep/ação.txt"), "inside").unwrap();
    std::fs::write(data.join("db.sqlite"), vec![7u8; 300_000]).unwrap();
    std::fs::write(dir.join("secret"), "outside").unwrap();
    std::os::unix::fs::symlink(dir.join("secret"), data.join("link")).unwrap();
    std::os::unix::fs::symlink(&dir, data.join("up")).unwrap();
    use std::os::unix::ffi::OsStrExt;
    std::fs::write(data.join(std::ffi::OsStr::from_bytes(b"bad-\xff")), "x").unwrap();
    let request = Request::builder()
        .uri("/v1/apps/pdf/data")
        .header("authorization", "Bearer test-token-value-ok")
        .body(Body::empty())
        .unwrap();
    let answer = h.app.clone().oneshot(request).await.unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    // 1.7.0: what did not go is counted, and named in the copy.
    assert_eq!(answer.headers()[crate::zipped::MISSED], "3");
    let zip = answer.into_body().collect().await.unwrap().to_bytes();
    let has = |what: &[u8]| zip.windows(what.len()).any(|part| part == what);
    assert!(has("in/deep/ação.txt".as_bytes()) && has(b"inside"));
    assert!(!has(b"outside"));
    for missed in ["link\n", "up\n", "bad-\u{fffd}\n"] {
        assert!(has(missed.as_bytes()), "{missed}");
    }
    // Two files, as another program reads it.
    let path = dir.join("out.zip");
    std::fs::write(&path, &zip).unwrap();
    let read = std::process::Command::new("python3")
        .args(["-c", "import sys,zipfile;z=zipfile.ZipFile(sys.argv[1]);print(z.testzip(),sorted((i.filename,i.file_size) for i in z.infolist() if i.filename!='NOT-IN-THIS-COPY.txt'))"])
        .arg(&path)
        .output();
    if let Ok(read) = read {
        let said = String::from_utf8_lossy(&read.stdout).into_owned();
        assert_eq!(
            said.trim(),
            "None [('db.sqlite', 300000), ('in/deep/ação.txt', 6)]"
        );
    }

    // One with holes takes nothing of the disk, and would not fit whole.
    let large = std::fs::File::create(data.join("holes")).unwrap();
    large.set_len(5_000_000_000).unwrap();
    let (status, why) = ask(&h, "GET", "/v1/apps/pdf/data", Value::Null).await;
    assert_eq!(
        (status, &why["code"]),
        (StatusCode::CONFLICT, &json!(DATA_NOT_READ))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// The list and the slots cannot leave an app without what it stands on.
#[tokio::test]
async fn an_app_holds_its_image_and_its_slot() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    made(&h, "pdf", echo().await).await;
    let list = json!({"remove": ["alpine"]});
    let (status, body) = ask(&h, "PUT", "/v1/permissions", list).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["apps"][0]["name"], "pdf");
    assert_eq!(h.launcher.apps.memory(), 64 << 20);
    let few =
        json!({"max_slots": 1, "revision": 0, "operation_id": "0123456789abcdef0123456789abcdef"});
    let (_, body) = ask(&h, "PUT", "/v1/admin/slots", few).await;
    assert_eq!(body["code"], "CAPACITY_BELOW_APPS");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_images_port_is_known_only_when_it_is_one() {
    assert_eq!(only_port(&json!({"8080/tcp": {}})), Some(8080));
    assert_eq!(only_port(&json!(["80/tcp", "53/udp"])), Some(80));
    assert_eq!(only_port(&json!({"80/tcp": {}, "443/tcp": {}})), None);
    assert_eq!(only_port(&Value::Null), None);
}

/// A proxy between the panel and a server resolved the path into another
/// route: the server does none of it, right token or not.
#[tokio::test]
async fn what_was_for_an_app_does_not_reach_another_route() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    let port = echo().await;
    made(&h, "pdf", port).await;
    let sent = |uri: &str| {
        let mut request = Request::builder()
            .method("POST")
            .uri(uri)
            .header("authorization", "Bearer test-token-value-ok")
            .header(proxy::FROM_APP, "pdf")
            .body(Body::from(r#"{"image":"alpine"}"#))
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [203, 0, 113, 10],
                9,
            ))));
        h.app.clone().oneshot(request)
    };
    for uri in [
        "/v1/jobs",
        "/v1/apps/pdf/stop",
        "/v1/apps/other/http/",
        "/v1/apps/pdf/httpx",
    ] {
        let status = sent(uri).await.unwrap().status();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
    }
    for uri in ["/v1/apps/pdf/http", "/v1/apps/pdf/http/x"] {
        assert_eq!(sent(uri).await.unwrap().status(), StatusCode::OK, "{uri}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 1.7.0: outside its folder too, a program that writes without end does not
/// take the disk of the jobs.
#[tokio::test]
async fn what_an_app_writes_outside_its_folder_has_a_limit() {
    let (h, dir) = harness(3);
    h.mock.next_app(up()).await;
    let app = made(&h, "pdf", echo().await).await;
    assert_eq!(app["disk_max_bytes"], 2 * GIB);
    let on_health = || async { ask(&h, "GET", "/health", Value::Null).await.1 };

    h.mock.set_app_disk(2 * GIB - MIB).await;
    h.launcher.watch_once(true).await;
    let seen = on_health().await["apps"]["list"][0].clone();
    assert_eq!(
        (&seen["state"], &seen["disk_nearly_full"]),
        (&json!("ok"), &json!(true))
    );

    // One made before 1.7.0 is said to be over, and goes on.
    h.mock.set_app_disk(3 * GIB).await;
    let mut old = h.launcher.apps.get("pdf").unwrap();
    old.spec.disk_max_bytes = None;
    h.launcher.keep_app(&old).unwrap();
    h.launcher.watch_once(true).await;
    let seen = on_health().await["apps"]["list"][0].clone();
    assert_eq!(
        (&seen["state"], &seen["disk_nearly_full"]),
        (&json!("ok"), &json!(true))
    );

    ask(&h, "PATCH", "/v1/apps/pdf", json!({"disk_max": "1g"})).await;
    h.launcher.watch_once(true).await;
    let (_, app) = ask(&h, "GET", "/v1/apps/pdf", Value::Null).await;
    assert_eq!(
        (&app["on"], &app["state"], &app["note"]["code"]),
        (&json!(false), &json!("full"), &json!(DISK_FULL)),
        "{app}"
    );
    let seen = on_health().await["apps"]["list"][0].clone();
    assert_eq!(seen["full_by"], DISK_FULL);
    assert!(h.mock.apps().await.is_empty(), "what it wrote went with it");

    h.mock.set_app_disk(0).await;
    ask(&h, "POST", "/v1/apps/pdf/start", Value::Null).await;
    assert_eq!(settled(&h, "pdf").await["state"], "ok");
    h.launcher.watch_once(true).await;
    let (_, app) = ask(&h, "GET", "/v1/apps/pdf", Value::Null).await;
    assert_eq!(
        (&app["state"], &app["disk_bytes"]),
        (&json!("ok"), &json!(0))
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// 1.7.0: a removal is undone for seven days, by its folder and what it was
/// made of, and never over another app.
#[tokio::test]
async fn an_app_removed_comes_back_within_its_days() {
    let (h, dir) = harness(4);
    h.mock.next_app(up()).await;
    let port = echo().await;
    let gone = |name: &'static str| {
        let h = &h;
        async move {
            let at = format!("/v1/apps/{name}");
            assert_eq!(
                ask(h, "DELETE", &at, Value::Null).await.0,
                StatusCode::ACCEPTED
            );
            assert_eq!(settled(h, name).await["code"], NOT_FOUND);
        }
    };
    let listed = || async {
        let (_, all) = ask(&h, "GET", "/v1/apps", Value::Null).await;
        crate::contract::check_value_schema("micro-app.schema.json", &all);
        all["removed"].as_array().unwrap().clone()
    };
    made(&h, "pdf", port).await;
    std::fs::create_dir_all(dir.join("apps/pdf")).unwrap();
    std::fs::write(dir.join("apps/pdf/db"), "kept").unwrap();
    gone("pdf").await;
    assert!(!dir.join("apps/pdf").exists());
    assert_eq!(h.launcher.apps.on(), 0);
    let removed = listed().await;
    assert_eq!(removed.len(), 1);
    assert_eq!(
        (&removed[0]["name"], &removed[0]["was_on"]),
        (&json!("pdf"), &json!(true))
    );
    assert!(!removed[0].to_string().contains("example-value"));
    let id = removed[0]["id"].as_str().unwrap().to_string();
    let at = format!("/v1/removed-apps/{id}");

    // Another of its name, meanwhile, is not written over.
    made(&h, "pdf", port).await;
    let (status, why) = ask(&h, "POST", &at, Value::Null).await;
    assert_eq!(
        (status, &why["code"]),
        (StatusCode::CONFLICT, &json!(EXISTS))
    );
    let now = h.launcher.now() as u64 + 5;
    h.clock.set(now);
    gone("pdf").await;
    assert_eq!(listed().await.len(), 2);

    // A server before 1.7.0 reads none of them as an app that is on.
    for row in h.launcher.store().apps().unwrap() {
        assert!(serde_json::from_str::<App>(&row).is_err(), "{row}");
    }

    // The service starts again, and it is still there.
    let settings = h.launcher.settings().clone();
    let runtime: Arc<dyn crate::runtime::Runtime> = h.mock.clone();
    let launcher = Launcher::with_clock(settings, runtime, h.clock.clone()).unwrap();
    let app = crate::api::router(launcher.clone());
    let h = Harness { app, launcher, ..h };
    let (status, back) = ask(&h, "POST", &at, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{back}");
    assert_eq!(
        (&back["state"], &back["env"]),
        (&json!("off"), &json!(["KEY"]))
    );
    let kept = std::fs::read_to_string(dir.join("apps/pdf/db")).unwrap();
    assert_eq!(kept, "kept");
    assert_eq!(
        ask(&h, "POST", &at, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );

    // The other one: past its days it is gone for good, and not before.
    let left = || h.launcher.removed_apps().len();
    h.clock.set(now + kept::DAYS as u64 * 86_400 - 1);
    h.launcher.end_removed().await;
    assert_eq!(left(), 1);
    h.clock.set(now + kept::DAYS as u64 * 86_400);
    h.launcher.end_removed().await;
    assert_eq!(left(), 0);
    let folders = std::fs::read_dir(dir.join("apps-removed")).unwrap();
    assert_eq!(folders.count(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_app_goes_back_to_the_version_it_left_and_forward_again() {
    let (h, dir) = harness(4);
    h.mock.next_app(up()).await;
    h.mock.app_digest("aa").await;
    let port = echo().await;
    let app = made(&h, "pdf", port).await;
    assert_eq!(app["before"], Value::Null);
    let (status, body) = ask(&h, "POST", "/v1/apps/pdf/back", Value::Null).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::CONFLICT, &json!(NO_BEFORE))
    );

    // One that does not answer is not a version to come back from.
    let bad = json!({"image": "alpine:2", "port": 1});
    ask(&h, "PATCH", "/v1/apps/pdf", bad).await;
    assert_eq!(settled(&h, "pdf").await["before"], Value::Null);

    // The same tag with nothing newer in it, and a limit, are no version.
    ask(
        &h,
        "PATCH",
        "/v1/apps/pdf",
        json!({"image": "alpine", "port": port}),
    )
    .await;
    assert_eq!(settled(&h, "pdf").await["before"], Value::Null);
    ask(&h, "PATCH", "/v1/apps/pdf", json!({"data_max": "1g"})).await;
    assert_eq!(settled(&h, "pdf").await["before"], Value::Null);

    let new = json!({"image": "alpine:3", "port": port, "env_remove": ["KEY"], "memory": "80m"});
    ask(&h, "PATCH", "/v1/apps/pdf", new).await;
    let app = settled(&h, "pdf").await;
    assert_eq!(app["before"]["image"], "alpine");
    assert_eq!(app["before"]["image_exact"], "alpine@sha256:aa");
    assert_eq!(app["before"]["differs"], json!(["image", "env", "memory"]));
    assert!(!app.to_string().contains("example-value"));

    let (status, _) = ask(&h, "POST", "/v1/apps/pdf/back", Value::Null).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let app = settled(&h, "pdf").await;
    assert_eq!(app["image"], "alpine");
    assert_eq!(app["image_exact"], "alpine@sha256:aa");
    assert_eq!(app["env"], json!(["KEY"]));
    // The limits are the app's, whatever its version.
    assert_eq!(app["data_max_bytes"], 1u64 << 30);
    assert_eq!(app["before"]["image"], "alpine:3");
    let made_of = h.mock.apps().await["app-pdf"].1.clone();
    assert_eq!(made_of.image, "alpine@sha256:aa");
    assert!(made_of.env.contains(&"KEY=example-value".to_string()));
    assert_eq!(h.launcher.apps.exact_images(), ["alpine@sha256:aa"]);

    // Undone, and kept over a restart of the service.
    ask(&h, "POST", "/v1/apps/pdf/back", Value::Null).await;
    assert_eq!(settled(&h, "pdf").await["image"], "alpine:3");
    let again = Apps::load(h.launcher.store(), true);
    assert!(again.get("pdf").unwrap().before.is_some());

    // Off: a version that never ran is not kept over the one that did.
    ask(&h, "POST", "/v1/apps/pdf/stop", Value::Null).await;
    settled(&h, "pdf").await;
    for image in ["alpine:4", "alpine:5"] {
        ask(&h, "PATCH", "/v1/apps/pdf", json!({"image": image})).await;
        let app = settled(&h, "pdf").await;
        assert_eq!((&app["image"], &app["on"]), (&json!(image), &json!(false)));
        assert_eq!(app["before"]["image"], "alpine:3");
    }
    let (status, app) = ask(&h, "POST", "/v1/apps/pdf/back", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&app["image"], &app["before"]),
        (&json!("alpine:3"), &Value::Null)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_same_tag_with_another_image_goes_back_to_the_one_it_was() {
    let (h, dir) = harness(4);
    h.mock.next_app(up()).await;
    h.mock.app_digest("aa").await;
    let port = echo().await;
    made(&h, "pdf", port).await;
    let left = h
        .launcher
        .exact_of(&h.launcher.apps.get("pdf").unwrap())
        .await;
    h.mock.app_digest("bb").await;
    let app = h.launcher.apps.get("pdf").unwrap();
    assert!(!h.launcher.same_version(&app, &left, &app.spec).await);
    assert!(h.launcher.same_version(&app, &None, &app.spec).await);
    let _ = std::fs::remove_dir_all(dir);
}

/// Takes connections and says nothing, until told.
async fn hangs() -> (u16, Arc<AtomicBool>) {
    let hung = Arc::new(AtomicBool::new(false));
    let now = hung.clone();
    let app = Router::new().fallback(move || {
        let now = now.clone();
        async move {
            while now.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            "ok"
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    (port, hung)
}

#[tokio::test]
async fn an_app_that_hangs_is_started_again_a_few_times_an_hour() {
    let (h, dir) = harness(4);
    h.mock.next_app(up()).await;
    let (port, hung) = hangs().await;
    made(&h, "pdf", port).await;
    let start = h.launcher.now() as u64;
    let state = || h.launcher.apps.look("pdf").state;

    // Well, it is asked once in a while only.
    hung.store(true, Ordering::Release);
    h.clock.set(start + 60);
    h.launcher.watch_once(true).await;
    assert_eq!(state(), "ok");
    let asked = start + ASK_SECS as u64 + 1;
    h.clock.set(asked);
    h.launcher.watch_once(true).await;
    assert_eq!(state(), "silent");
    assert!(h.mock.killed().await.is_empty());

    // What was asked before it went silent may be work of its.
    let older = Arc::new(Mutex::new(HashMap::from([(1u64, start as i64)])));
    let of_it = older.lock().unwrap().clone();
    h.launcher
        .apps
        .asked
        .lock()
        .unwrap()
        .insert("pdf".into(), of_it);
    h.clock.set(asked + 301);
    h.launcher.watch_once(false).await;
    settled(&h, "pdf").await;
    assert!(h.mock.killed().await.is_empty());
    h.launcher.apps.asked.lock().unwrap().clear();

    for turn in 1..=5u64 {
        h.clock.set(asked + 301 * turn);
        h.launcher.watch_once(false).await;
        let app = settled(&h, "pdf").await;
        assert_eq!(
            (&app["on"], &app["state"]),
            (&json!(true), &json!("silent"))
        );
        assert_eq!(h.mock.killed().await.len(), turn.min(3) as usize);
    }
    // The hour of the first is over.
    h.clock.set(asked + 301 + 3600);
    h.launcher.watch_once(false).await;
    settled(&h, "pdf").await;
    assert_eq!(h.mock.killed().await.len(), 4);

    hung.store(false, Ordering::Release);
    h.launcher.watch_once(true).await;
    let app = settled(&h, "pdf").await;
    assert_eq!(app["state"], "ok");
    assert!(app["revived_at"].as_i64().is_some());
    let _ = std::fs::remove_dir_all(dir);
}
