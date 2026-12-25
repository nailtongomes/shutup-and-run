use super::super::tests::{admin, call, cookie_from, panel, Call};
use super::*;

fn names(prefixes: &[&str], client: &str) -> Names {
    Names {
        prefixes: prefixes.iter().map(|p| p.to_string()).collect(),
        client: client.into(),
    }
}

/// Two clients' jobs and repeats spread over two servers, and nobody's.
fn fleet(web: &Arc<Web>) {
    web.monitor.set_reading(
        "s1",
        json!({"jobs": [
            {"id": "a1", "job_key": "Acme_guias-1", "label": "Robot A1", "phase": "running", "started_at": 100, "image": "ghcr.io/owner/w:1"},
            {"id": "b1", "job_key": "Beta_notas-1", "label": "Robot B1", "phase": "running", "started_at": 200},
            {"id": "ra", "job_key": null, "repeat_id": "rep-a", "label": "Robot RA", "phase": "running", "started_at": 300},
            {"id": "rb", "job_key": null, "repeat_id": "rep-b", "label": "Robot RB", "phase": "running", "started_at": 400},
            {"id": "x1", "job_key": null, "label": "Acme_only-a-label", "phase": "running", "started_at": 500}
        ]}),
    );
    web.monitor.set_upcoming(
        "s1",
        json!({"slots_total": 7, "slots_used": 5, "repeats_waiting": 9, "draining": false}),
        json!({"repeats": [
            {"id": "rep-a", "job_key": "Acme_repeat", "state": "running", "job": "ra", "runs_today": 3, "repeat": {"after_secs": 60}},
            {"id": "rep-b", "job_key": "Beta_repeat", "state": "running", "job": "rb", "repeat": {"after_secs": 60}},
            {"id": "rep-w", "job_key": "Beta_first", "state": "waiting", "waiting_place": 1, "repeat": {"after_secs": 60}},
            {"id": "rep-c", "job_key": "Acme_waits", "state": "waiting", "waiting_place": 2, "next_at": 900, "repeat": {"after_secs": 60}}
        ]}),
    );
    web.monitor.set_reading(
        "s2",
        json!({"jobs": [
            {"id": "a2", "job_key": "Acme_guias-2", "phase": "running", "started_at": 600},
            {"id": "c2", "job_key": "acme_lowercase", "phase": "running", "started_at": 700}
        ]}),
    );
    web.monitor.set_upcoming(
        "s2",
        json!({"slots_total": 3, "slots_used": 2, "draining": true}),
        json!({"repeats": [
            {"id": "rep-a", "job_key": "Acme_clone", "state": "interval", "next_at": 950, "repeat": {"cron": "0 8 * * *"}},
            {"id": "rep-m", "job_key": "office", "state": "interval", "next_at": 960, "metadata": {"client": "Acme"}, "repeat": {"after_secs": 60}}
        ]}),
    );
}

async fn link(web: &Arc<Web>, session: &str, form: Value) -> (Value, String) {
    let (status, _, made, _) = call(web, Call::post("/api/web/shares", form).cookie(session)).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let (_, headers, ..) = call(web, Call::get(made["path"].as_str().unwrap())).await;
    (made["share"].clone(), cookie_from(&headers))
}

fn keys(list: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|j| j["job_key"].as_str())
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn names_are_checked_before_they_are_kept() {
    let kept = names(&[" Acme_ ", "Acme_", "", "Acme-"], " Acme ").checked();
    assert_eq!(kept, Ok(names(&["Acme_", "Acme-"], "Acme")));
    assert!(names(&[], "Acme").checked().is_ok());
    let many: Vec<String> = (0..=MAX_PREFIXES).map(|n| format!("c{n:03}_")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for bad in [
        names(&[], ""),
        names(&["", "  "], ""),
        names(&["A"], ""),
        names(&["*"], ""),
        names(&["Acme %"], ""),
        names(&["Açaí_"], ""),
        names(&many, ""),
        names(&["Acme_"], "a\nb"),
    ] {
        assert!(bad.clone().checked().is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn a_link_by_name_shows_its_client_on_every_server_and_nobody_else() {
    let (web, dir) = panel("scope");
    let session = admin(&web).await;
    fleet(&web);
    let (share, view) = link(
        &web,
        &session,
        json!({"prefixes": ["Acme_"], "client": "Acme", "label": "Acme Ltd",
               "can": {"logs": true, "screen": true, "cancel": true, "advance": true}}),
    )
    .await;
    assert_eq!(share["state"], "live");
    assert_eq!(share["prefixes"], json!(["Acme_"]));
    let (status, _, state, text) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(status, StatusCode::OK);
    // A repeat's run by its repeat; newest first; exactly as written.
    let ids: Vec<&str> = state["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["a2", "ra", "a1"]);
    assert_eq!(state["jobs"][1]["job_key"], "Acme_repeat");
    let up = &state["upcoming"];
    assert_eq!(
        keys(&up["repeats"]),
        ["Acme_clone", "Acme_repeat", "Acme_waits", "office"]
    );
    // Nothing of a server: no slot, no place in line, no name, no pause but
    // the repeat's own.
    assert_eq!(up.as_object().unwrap().len(), 2, "{up}");
    assert_eq!(up["repeats_waiting"], 1);
    for r in up["repeats"].as_array().unwrap() {
        assert!(r["place"].is_null());
        let held = matches!(r["job_key"].as_str(), Some("Acme_clone" | "office"));
        assert_eq!(r["state"] == "paused", held, "{r}");
    }
    for never in [
        "Beta",
        "Robot B",
        "acme_lowercase",
        "only-a-label",
        "\"s1\"",
        "\"s2\"",
        "rep-",
        "TOKEN",
        "203.0.113",
        "slots",
        "ghcr.io",
    ] {
        assert!(!text.contains(never), "{never} in {text}");
    }
    // Two machines with the same repeat id (a clone) are two references.
    let refs: std::collections::HashSet<&str> = up["repeats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["ref"].as_str().unwrap())
        .collect();
    assert_eq!(refs.len(), 4);

    // Every other door asks the same: 404 for what is not the client's,
    // by its real id, on whichever server.
    for id in ["b1", "rb", "x1", "c2", "nope"] {
        let (status, ..) = call(
            &web,
            Call::get(&format!("/view/api/log/{id}")).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "log {id}");
        for path in ["/view/api/cancel", "/view/api/screen"] {
            let (status, ..) = call(&web, Call::post(path, json!({"id": id})).cookie(&view)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path} {id}");
        }
    }
    let share = web.shares.lock().unwrap()[0].clone();
    assert_eq!(web.job_of(&share, "a1").as_deref(), Some("s1"));
    assert_eq!(web.job_of(&share, "ra").as_deref(), Some("s1"));
    assert_eq!(web.job_of(&share, "a2").as_deref(), Some("s2"));
    // The other client's repeat, by the reference its own link would have,
    // by the plain one, and by its id.
    for key in [
        repeat_ref("s1\nrep-b"),
        repeat_ref("rep-b"),
        repeat_ref("rep-a"),
        "rep-c".to_string(),
    ] {
        let (status, ..) = call(
            &web,
            Call::post("/view/api/advance", json!({"ref": key})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (server, clone) = web.repeat_of(&share, &repeat_ref("s2\nrep-a")).unwrap();
    assert_eq!(
        (server.as_str(), &clone["job_key"]),
        ("s2", &json!("Acme_clone"))
    );

    // An open screen stays only while its job is the client's.
    let grant = |job: &str, server: &str| Grant {
        who: Who::Link(share.id.clone()),
        server: server.into(),
        shown: Shown::Job(job.into()),
        identity: String::new(),
        control: false,
    };
    assert!(web.grant_ok(&grant("a1", "s1"), 0));
    assert!(web.grant_ok(&grant("ra", "s1"), 0));
    assert!(!web.grant_ok(&grant("a1", "s2"), 0));
    assert!(!web.grant_ok(&grant("b1", "s1"), 0));
    let desktop = Grant {
        shown: Shown::Desktop,
        ..grant("a1", "s1")
    };
    assert!(!web.grant_ok(&desktop, 0));

    // Changed names hold at the next request; the link stays the same.
    let (status, _, answer, _) = call(
        &web,
        Call::post(
            "/api/web/shares/names",
            json!({"id": share.id, "prefixes": ["Beta_"]}),
        )
        .cookie(&session),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(keys(&state["jobs"]), ["Beta_notas-1", "Beta_repeat"]);
    assert!(!web.grant_ok(&grant("a1", "s1"), 0));
    // And a client's link reaches none of it.
    for path in ["/api/web/shares/names", "/api/web/shares/preview"] {
        let (status, ..) = call(
            &web,
            Call::post(path, json!({"id": share.id, "prefixes": ["Acme_"]})).cookie(&view),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let kept = read_shares(&dir).unwrap();
    assert_eq!(kept[0].prefixes, ["Beta_"]);
}

#[tokio::test]
async fn a_link_by_name_follows_its_names_and_not_a_machine() {
    let (web, _dir) = panel("scope-follow");
    let session = admin(&web).await;
    fleet(&web);
    let (share, view) = link(
        &web,
        &session,
        json!({"prefixes": ["Acme_"], "label": "Acme"}),
    )
    .await;
    // Revoking the links of a server, or of none, leaves it.
    for server in ["s1", ""] {
        let (_, _, answer, _) = call(
            &web,
            Call::post("/api/web/shares/revoke-server", json!({"server": server})).cookie(&session),
        )
        .await;
        assert_eq!(answer["revoked"], 0, "{server:?}");
    }
    // A list of repeats that failed to read keeps the run its client's.
    web.monitor.fail_repeats("s1");
    let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&view)).await;
    assert_eq!(
        keys(&state["jobs"]),
        ["Acme_guias-1", "Acme_guias-2", "Acme_repeat"]
    );
    assert_eq!(keys(&state["upcoming"]["repeats"]), ["Acme_clone"]);
    // A link of one server still shows it whole, slots and all.
    let (_, whole) = link(&web, &session, json!({"server": "s1", "label": "B"})).await;
    let (_, _, state, _) = call(&web, Call::get("/view/api/state").cookie(&whole)).await;
    assert_eq!(state["jobs"].as_array().unwrap().len(), 5);
    assert_eq!(state["upcoming"]["slots_total"], 7);
    // A server or names, never both nor neither; and names only on theirs.
    let id = web.shares.lock().unwrap()[1].id.clone();
    for (path, form) in [
        ("/api/web/shares", json!({"label": "x"})),
        ("/api/web/shares", json!({"label": "x", "prefixes": ["A"]})),
        (
            "/api/web/shares",
            json!({"label": "x", "server": "s1", "prefixes": ["Acme_"]}),
        ),
        (
            "/api/web/shares",
            json!({"label": "", "prefixes": ["Acme_"]}),
        ),
        (
            "/api/web/shares/names",
            json!({"id": id, "prefixes": ["Acme_"]}),
        ),
        (
            "/api/web/shares/names",
            json!({"id": share["id"], "prefixes": []}),
        ),
    ] {
        let (status, ..) = call(&web, Call::post(path, form.clone()).cookie(&session)).await;
        assert!(status.is_client_error(), "{path} {form}: {status}");
    }
}

#[tokio::test]
async fn the_preview_says_what_a_link_would_show_and_what_to_look_at() {
    let (web, _dir) = panel("scope-preview");
    let session = admin(&web).await;
    fleet(&web);
    let (beta, _) = link(
        &web,
        &session,
        json!({"prefixes": ["Beta_"], "label": "Beta"}),
    )
    .await;
    let ask = |form: Value| Call::post("/api/web/shares/preview", form).cookie(&session);
    let (status, _, seen, _) = call(&web, ask(json!({"prefixes": ["Acme_"]}))).await;
    assert_eq!(status, StatusCode::OK, "{seen}");
    assert_eq!(
        keys(&seen["shown"]),
        [
            "Acme_clone",
            "Acme_guias-1",
            "Acme_guias-2",
            "Acme_repeat",
            "Acme_waits"
        ]
    );
    assert_eq!(seen["count"], 5);
    // The same start in another case, and in the visible name only.
    let close = seen["close"].as_array().unwrap();
    assert_eq!(close.len(), 2, "{close:?}");
    // What no link by name shows, the client's of another left out.
    assert_eq!(keys(&seen["nobody"]), ["office"]);
    assert_eq!(seen["clashes"], json!([]));
    assert_eq!(seen["open"], json!([]));
    assert_eq!(seen["silent"], json!([]));
    // One start inside another's, and one with no separator.
    let (_, _, seen, _) = call(&web, ask(json!({"prefixes": ["Bet"]}))).await;
    assert_eq!(seen["clashes"][0]["label"], "Beta");
    assert_eq!(seen["open"], json!(["Bet"]));
    // Not with itself.
    let (_, _, seen, _) = call(&web, ask(json!({"id": beta["id"], "prefixes": ["Beta_"]}))).await;
    assert_eq!(seen["clashes"], json!([]));
    let (status, ..) = call(&web, ask(json!({"prefixes": []}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
