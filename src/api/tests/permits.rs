//! The permissions the panel changes (1.4.0), through the API.
use super::*;

async fn ask(h: &Harness, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let sent = stamp(request, [203, 0, 113, 10]);
    json_of(h.app.clone().oneshot(sent).await.unwrap()).await
}

async fn set(h: &Harness, body: Value) -> (StatusCode, Value) {
    ask(h, "PUT", "/v1/permissions", body).await
}

/// The same machine after its service starts again on `config`.
fn again(h: &Harness, config: impl FnOnce(&mut Settings)) -> Arc<Launcher> {
    let mut settings = h.launcher.settings().clone();
    config(&mut settings);
    let runtime: Arc<dyn Runtime> = h.mock.clone();
    Launcher::with_clock(settings, runtime, h.clock.clone()).unwrap()
}

#[tokio::test]
async fn an_image_is_let_in_and_out_at_once() {
    let h = server_harness(4, "pull_policy = \"missing\"");
    let push = |image: &'static str| ask(&h, "POST", "/v1/jobs", json!({"image": image}));
    let (_, before) = ask(&h, "GET", "/health", json!(null)).await;
    assert_eq!(push("ghcr.io/acme/robot:1").await.0, StatusCode::FORBIDDEN);

    let (status, now) = set(
        &h,
        json!({"add": [" ghcr.io/acme/robot ", "alpine"], "remove": ["ghcr.io/owner/selenium-worker"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{now}");
    assert_eq!(now["allowlist"], json!(["alpine", "ghcr.io/acme/robot"]));
    assert_eq!(
        now["config"]["allowlist"],
        json!(["alpine", "ghcr.io/owner/selenium-worker"])
    );
    assert_eq!(now["remote_restart"], Value::Null);
    let (_, after) = ask(&h, "GET", "/health", json!(null)).await;
    assert_eq!(after["allowlist_tag"], now["tag"]);
    assert_ne!(after["allowlist_tag"], before["allowlist_tag"]);

    assert_eq!(push("ghcr.io/acme/robot:1").await.0, StatusCode::ACCEPTED);
    // Prepared before a job asks for it, as the panel does.
    let pull = json!({"image": "ghcr.io/acme/robot:2"});
    let (status, said) = ask(&h, "POST", "/v1/images/pull", pull).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{said}");
    // The same strict match: neither a neighbour nor what left.
    for image in [
        "ghcr.io/acme/robot-evil:1",
        "ghcr.io/owner/selenium-worker:1",
    ] {
        assert_eq!(push(image).await.0, StatusCode::FORBIDDEN, "{image}");
    }

    for bad in [
        json!({"add": ["ghcr.io/acme/*"]}),
        json!({"add": ["https://ghcr.io/acme/robot"]}),
        json!({"add": ["ghcr.io/acme/"]}),
        json!({"add": [""]}),
        json!({"add": ["Acme"]}),
        json!({"remote_restart": true}),
        json!({"desktop_view": true}),
        json!({"token": "x"}),
        json!({"robot_files_dir": "/etc"}),
    ] {
        let (status, said) = set(&h, bad.clone()).await;
        assert_eq!(
            (status, &said["code"]),
            (StatusCode::BAD_REQUEST, &json!("PERMISSION_INVALID")),
            "{bad}: {said}"
        );
    }

    // It outlives the service, and a change at the machine has the last word.
    assert_eq!(
        again(&h, |_| {}).effective().allowlist,
        ["alpine", "ghcr.io/acme/robot"]
    );
    let other = again(&h, |s| s.allowlist = vec!["redis".into()]);
    assert_eq!(other.effective().allowlist, ["redis"]);
}

#[tokio::test]
async fn what_a_repeat_runs_leaves_only_when_asked_twice() {
    let h = server_harness(4, "pull_policy = \"missing\"");
    let repeat =
        json!({"image": "alpine:3", "job_key": "Acme_notas", "repeat": {"after_secs": 60}});
    let (status, made) = ask(&h, "POST", "/v1/jobs", repeat).await;
    assert!(status.is_success(), "{made}");
    let id = h.launcher.store().repeats().unwrap()[0].id.clone();
    let (status, said) = set(&h, json!({"remove": ["alpine"]})).await;
    assert_eq!(
        (status, &said["code"]),
        (StatusCode::CONFLICT, &json!("PERMISSION_IN_USE"))
    );
    assert_eq!(said["repeats"][0]["id"], json!(id), "{said}");
    assert_eq!(said["repeats"][0]["job_key"], "Acme_notas");
    // Another line still lets it run: nothing is lost.
    let (status, _) = set(&h, json!({"remove": ["alpine"], "add": ["alpine:3"]})).await;
    assert_eq!(status, StatusCode::OK);
    let all = json!({"remove": ["alpine:3", "ghcr.io/owner/selenium-worker"], "force": true});
    let (status, now) = set(&h, all).await;
    assert_eq!((status, &now["allowlist"]), (StatusCode::OK, &json!([])));
}

#[tokio::test]
async fn only_a_server_with_its_token_changes_them() {
    let pc = harness(2);
    for method in ["GET", "PUT"] {
        let (status, _) = ask(&pc, method, "/v1/permissions", json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let h = server_harness(1, "");
    let request = Request::builder()
        .method("PUT")
        .uri("/v1/permissions")
        .body(Body::from("{\"add\":[\"redis\"]}"))
        .unwrap();
    let sent = stamp(request, [203, 0, 113, 10]);
    let answer = h.app.clone().oneshot(sent).await.unwrap();
    assert_eq!(answer.status(), StatusCode::UNAUTHORIZED);
}

/// A Windows server, on the mock: what it lets be done to the machine.
#[tokio::test]
async fn a_windows_machines_restart_and_desktop() {
    let mut h = server_harness(1, "");
    let windows = |s: &mut Settings| {
        s.scripts = true;
        s.allowlist = vec!["https://scripts.example.com/rpa/".into()];
        s.remote_restart = true;
    };
    h.launcher = again(&h, windows);
    h.app = router(h.launcher.clone());
    let restart = |h: &Harness| {
        let app = h.app.clone();
        async move {
            let request = Request::builder()
                .method("POST")
                .uri("/v1/restart")
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap();
            json_of(
                app.oneshot(stamp(request, [203, 0, 113, 10]))
                    .await
                    .unwrap(),
            )
            .await
            .1["code"]
                .clone()
        }
    };
    // On, and refused by what protects the machine, not for being off.
    // A CI's Windows signs in by itself, so there it gets as far as the order,
    // which a test never gives.
    let why = if crate::ready::read().autologon == Some(true) {
        "RESTART_REFUSED"
    } else {
        "WINDOWS_NO_AUTOLOGON"
    };
    assert_eq!(restart(&h).await, why);
    let (status, now) = set(&h, json!({"remote_restart": false})).await;
    assert_eq!(
        (status, &now["remote_restart"]),
        (StatusCode::OK, &json!(false))
    );
    assert_eq!(restart(&h).await, "RESTART_OFF");
    let (_, health) = ask(&h, "GET", "/health", json!(null)).await;
    assert_eq!(
        (&health["remote_restart"], &health["desktop_prepared"]),
        (&json!(false), &json!(false))
    );

    // A folder of scripts, and never a pattern or a login.
    let (_, now) = set(&h, json!({"add": ["https://scripts.example.com/other/"]})).await;
    assert_eq!(now["allowlist"][1], "https://scripts.example.com/other/");
    for bad in [
        "https://scripts.example.com/*",
        "https://a:b@scripts.example.com/x/",
        "ghcr.io/acme/robot",
    ] {
        let (status, _) = set(&h, json!({"add": [bad]})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }

    // No VNC server was set up here: the panel cannot open one.
    let (status, said) = set(&h, json!({"desktop_view": true})).await;
    assert_eq!(
        (status, &said["code"]),
        (StatusCode::CONFLICT, &json!("DESKTOP_NOT_PREPARED"))
    );
    h.launcher = again(&h, |s| s.desktop_password = "sar-Vnc1".into());
    h.app = router(h.launcher.clone());
    let (status, now) = set(&h, json!({"desktop_view": true})).await;
    assert_eq!(
        (status, &now["desktop_view"]),
        (StatusCode::OK, &json!(true))
    );
    assert!(!now.to_string().contains("sar-Vnc1"));
    // What was set before stays: each has its own say.
    assert_eq!(now["remote_restart"], false);
    assert!(h.launcher.effective().desktop_view);
}
