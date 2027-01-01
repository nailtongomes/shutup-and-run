//! The list on the disk: its checks, its copies and the snapshot.

use super::*;

#[test]
fn an_address_is_the_origin_and_plain_http_only_to_this_pc() {
    assert_eq!(
        origin("https://203.0.113.10:8787").unwrap(),
        "https://203.0.113.10:8787"
    );
    assert_eq!(
        origin(" https://203.0.113.10:8787/ ").unwrap(),
        "https://203.0.113.10:8787"
    );
    assert_eq!(
        origin("https://server.example").unwrap(),
        "https://server.example:443"
    );
    assert_eq!(
        origin("http://127.0.0.1:8787").unwrap(),
        "http://127.0.0.1:8787"
    );
    assert_eq!(origin("http://[::1]:9").unwrap(), "http://[::1]:9");
    for bad in [
        "http://203.0.113.10:8787",
        "https://203.0.113.10:8787/v1/jobs",
        "https://203.0.113.10:8787/?token=x",
        "https://user:pass@203.0.113.10:8787",
        "ftp://203.0.113.10",
        "203.0.113.10:8787",
    ] {
        assert!(origin(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_fingerprint_is_read_in_every_spelling_the_install_and_openssl_print() {
    let want = FP.to_ascii_uppercase();
    assert_eq!(normalize_fingerprint(FP).unwrap(), want);
    assert_eq!(normalize_fingerprint(&FP.replace(':', "")).unwrap(), want);
    assert_eq!(
        normalize_fingerprint(&format!("sha256 Fingerprint={want}")).unwrap(),
        want
    );
    assert!(normalize_fingerprint("AB:CD").is_none());
    assert!(normalize_fingerprint(&FP.replace('a', "z")).is_none());
    assert_eq!(
        crate::cert::fingerprint_der(b"x").len(),
        want.len(),
        "the same shape as a server's"
    );
}

#[test]
fn a_server_is_checked_and_an_error_never_repeats_the_token() {
    let ok = server(" eveo 1 ", "https://203.0.113.10:8787/", TOKEN)
        .checked()
        .unwrap();
    assert_eq!(ok.name, "eveo 1");
    assert_eq!(ok.fingerprint, FP.to_ascii_uppercase());
    let mut no_pin = server("a", "https://203.0.113.10:8787", TOKEN);
    no_pin.fingerprint.clear();
    assert!(no_pin.checked().is_err());
    let tunnel = server("t", "http://127.0.0.1:8787", TOKEN)
        .checked()
        .unwrap();
    assert_eq!(tunnel.fingerprint, "");
    let short = server("a", "https://203.0.113.10:8787", "short-secret");
    let err = short.checked().unwrap_err();
    assert!(!err.contains("short-secret"), "{err}");
    assert!(server("<script>", "https://203.0.113.10:8787", TOKEN)
        .checked()
        .is_err());
    assert!(!format!("{:?}", server("a", "https://x:1", TOKEN)).contains(TOKEN));
}

#[tokio::test]
async fn a_server_shared_with_its_client_carries_that_server_alone_sealed() {
    let dir = temp_dir("share");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let secret = "fictitious-value-0123456789";
    let other_token = "other-client-token-0123456789";
    monitor
        .change(|book| {
            book.servers
                .push(server("client-a", "http://127.0.0.1:9", TOKEN).checked()?);
            book.servers
                .push(server("client-b", "http://127.0.0.2:9", other_token).checked()?);
            book.kv.insert("INTERNET_B".into(), secret.into());
            for (name, on) in [("a-nightly", "client-a"), ("b-nightly", "client-b")] {
                book.templates.push(Template {
                    required_env: BTreeMap::new(),
                    name: name.into(),
                    request: json!({"image": "alpine"}),
                    count: 1,
                    server: Some(on.into()),
                    servers: vec![],
                    overlap: false,
                    note: None,
                });
            }
            Ok(())
        })
        .unwrap();
    let ask = |body: Value| local("POST", "/api/export", Some(body));
    // Always sealed, and only a server this monitor has.
    assert_eq!(
        answer(&app, ask(json!({"server": "client-a"}))).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        answer(
            &app,
            ask(json!({"server": "nobody", "password": "a long password"}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let password = "the client's password";
    let (status, file) = answer(
        &app,
        ask(json!({"server": "client-a", "password": password, "page": {"monitor.lang": "pt"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{file}");
    assert_eq!(file["share"], json!(true));
    for clear in [TOKEN, other_token, secret, "client-a", "a-nightly"] {
        assert!(
            !file.to_string().contains(clear),
            "{clear} is sealed: {file}"
        );
    }

    // The client's monitor, with a server of its own: merged, it keeps it.
    let client = Monitor::open(&temp_dir("share-client"), None).unwrap();
    client
        .change(|book| {
            book.servers
                .push(server("mine", "http://127.0.0.1:8", TOKEN).checked()?);
            Ok(())
        })
        .unwrap();
    let (status, plan) = answer(
        &router(client.clone()),
        local(
            "POST",
            "/api/import",
            Some(json!({"file": file, "password": password})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (
            plan["changes"]["servers"].clone(),
            plan["changes"]["values"]["add"].clone(),
            plan["changes"]["templates"]["add"].clone(),
            plan["page"].clone(),
        ),
        (
            json!({"add": ["client-a"], "replace": [], "remove": []}),
            json!([]),
            json!(["a-nightly"]),
            json!({}),
        )
    );
    let book = client.book.lock().unwrap().clone();
    let names: Vec<&str> = book.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["mine", "client-a"]);
    assert_eq!(book.servers[1].token, TOKEN);
    assert!(book.kv.is_empty() && book.relays.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_snapshot_sealed_with_a_password_restores_the_whole_monitor_elsewhere() {
    let dir = temp_dir("snapshot");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let secret = "fictitious-value-0123456789";
    monitor
        .change(|book| {
            book.servers
                .push(server("s1", "http://127.0.0.1:9", TOKEN).checked()?);
            book.kv.insert("API_TOKEN".into(), secret.into());
            book.templates.push(Template {
                required_env: BTreeMap::new(),
                name: "nightly".into(),
                request: json!({"image": "alpine", "job_key": "n-{i}"}),
                count: 2,
                server: Some("s1".into()),
                servers: vec![],
                overlap: false,
                note: None,
            });
            Ok(())
        })
        .unwrap();

    let password = "correct horse battery";
    let short = json!({"password": "short"});
    assert_eq!(
        answer(&app, local("POST", "/api/export", Some(short)))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let ask = json!({"password": password, "page": {"monitor.lang": "pt", "evil": "x"}});
    let (status, file) = answer(&app, local("POST", "/api/export", Some(ask))).await;
    assert_eq!(status, StatusCode::OK);
    let text = file.to_string();
    for clear in [TOKEN, secret, "API_TOKEN", "nightly", "127.0.0.1"] {
        assert!(!text.contains(clear), "{clear} is sealed: {text}");
    }
    assert_eq!(file["snapshot"], SNAPSHOT);

    // A new PC with a server of its own.
    let other_dir = temp_dir("snapshot-restore");
    let other = Monitor::open(&other_dir, None).unwrap();
    let other_app = router(other.clone());
    other
        .change(|book| {
            book.servers
                .push(server("old", "http://127.0.0.1:8", TOKEN).checked()?);
            Ok(())
        })
        .unwrap();
    let restore = |password: &str, replace: bool, preview: bool| {
        local(
            "POST",
            "/api/import",
            Some(
                json!({"file": file, "password": password, "replace": replace, "preview": preview}),
            ),
        )
    };
    let (status, body) = answer(&other_app, restore("", true, true)).await;
    assert_eq!(
        (status, body["needs_password"].clone()),
        (StatusCode::BAD_REQUEST, json!(true))
    );
    let (status, body) = answer(&other_app, restore("wrong password", true, true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.to_string().contains("wrong password\""), "{body}");
    let (status, plan) = answer(&other_app, restore(password, true, true)).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (
            plan["changes"]["servers"].clone(),
            plan["changes"]["values"]["add"].clone(),
            plan["page"].clone(),
            plan["sealed"].clone(),
        ),
        (
            json!({"add": ["s1"], "replace": [], "remove": ["old"]}),
            json!(["API_TOKEN"]),
            json!({"monitor.lang": "pt"}),
            json!(true),
        )
    );
    assert!(!plan.to_string().contains(secret), "never a value: {plan}");
    assert!(other.server("s1").is_none(), "a preview changes nothing");

    let (status, _) = answer(&other_app, restore(password, true, false)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        *other.book.lock().unwrap(),
        *monitor.book.lock().unwrap(),
        "a mirror"
    );
    assert_eq!(
        read_book(&other_dir).unwrap(),
        *monitor.book.lock().unwrap()
    );

    // In the clear, merged: what is there stays.
    let (_, plain) = answer(&app, local("POST", "/api/export", None)).await;
    assert_eq!(plain["servers"][0]["token"], TOKEN);
    let third = Monitor::open(&temp_dir("snapshot-merge"), None).unwrap();
    third
        .change(|book| {
            book.servers
                .push(server("old", "http://127.0.0.1:8", TOKEN).checked()?);
            Ok(())
        })
        .unwrap();
    let merge = json!({"file": plain});
    let (status, _) = answer(
        &router(third.clone()),
        local("POST", "/api/import", Some(merge)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(third.server("old").is_some() && third.server("s1").is_some());
    // An export of 0.2.39: the list alone, no mark.
    let older =
        json!({"file": {"servers": [{"name": "s9", "url": "http://127.0.0.1:7", "token": TOKEN}]}});
    let (status, _) = answer(
        &router(third.clone()),
        local("POST", "/api/import", Some(older)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(third.server("s9").is_some());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other_dir);
}

#[test]
fn the_list_is_written_mode_600_and_a_damaged_one_is_not_read_as_empty() {
    let dir = temp_dir("book");
    assert_eq!(read_book(&dir).unwrap(), Book::default());
    let book = Book {
        servers: vec![server("a", "https://203.0.113.10:8787", TOKEN)
            .checked()
            .unwrap()],
        ..Book::default()
    };
    write_book(&dir, &book).unwrap();
    assert_eq!(read_book(&dir).unwrap(), book);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::write(dir.join(FILE), "{\"servers\": [{\"name\": \"a\"}]}").unwrap();
    assert!(read_book(&dir).is_err());
    std::fs::write(dir.join(FILE), "{\"servers\": [], \"extra\": 1}").unwrap();
    assert!(read_book(&dir).is_err());
    // Whole, and not accepted: a newer version's, so it stays as it is.
    assert!(Monitor::open(&dir, None).is_err());
    assert!(dir.join(FILE).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The snapshot's reminder (0.4.8): never on a new monitor, and gone once one
/// is saved.
#[test]
fn an_old_snapshot_is_reminded_and_a_new_monitor_is_let_be() {
    let dir = temp_dir("reminder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(FILE),
        json!({"servers": [{"name": "s1", "url": "https://203.0.113.10:8787",
            "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)}]})
        .to_string(),
    )
    .unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let now = crate::status::now_unix();
    let saved = dir.join("snapshot-saved.json");
    let due = |kept: Value| {
        std::fs::write(&saved, kept.to_string()).unwrap();
        snapshot::reminder(&monitor)["due"] == true
    };
    assert_eq!(
        snapshot::reminder(&monitor),
        json!({"at": null, "due": false})
    );
    assert!(saved.exists());
    assert!(due(json!({"since": now - 16 * 86_400})));
    assert!(due(json!({"at": now - 16 * 86_400})));
    assert!(!due(
        json!({"at": now - 86_400, "since": now - 90 * 86_400})
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A list left in pieces does not keep the monitor from opening (0.4.8).
#[test]
fn a_damaged_list_opens_from_the_newest_copy_and_says_so() {
    let dir = temp_dir("damaged");
    let one = |name: &str| {
        json!({"servers": [{"name": name, "url": "https://203.0.113.10:8787",
            "token": "TOKEN-ONE-0123456789", "fingerprint": "AA".repeat(32)}]})
        .to_string()
    };
    let copies = dir.join(copies::COPIES_DIR);
    std::fs::create_dir_all(&copies).unwrap();
    std::fs::write(copies.join("100-daily.json"), one("older")).unwrap();
    std::fs::write(copies.join("200-daily.json"), one("newer")).unwrap();
    // The newest copy is damaged too: the one before it serves.
    std::fs::write(copies.join("300-daily.json"), "{\"serv").unwrap();
    std::fs::write(dir.join(FILE), "").unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    assert_eq!(monitor.server_names(), ["newer"]);
    assert_eq!(read_book(&dir).unwrap().servers[0].name, "newer");
    assert!(dir.join(format!("{FILE}.bad")).exists());
    let said = monitor.recovered();
    assert_eq!(
        (&said[0]["file"], &said[0]["copy_at"]),
        (&json!(FILE), &json!(200))
    );
    // With no copy it opens empty, and what was there is still kept.
    std::fs::remove_dir_all(&copies).unwrap();
    std::fs::write(dir.join(FILE), "{\"servers\": [{").unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    assert!(monitor.server_names().is_empty());
    assert!(monitor.recovered()[0]["copy_at"].is_null());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 0.4.7: what a person removes or writes over by mistake comes back.
#[tokio::test]
async fn a_change_that_loses_something_leaves_a_copy_that_brings_it_back() {
    let dir = temp_dir("copies");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let ask = |path: &'static str, body: Value| {
        let app = app.clone();
        async move { answer(&app, local("POST", path, Some(body))).await }
    };
    let copies = || {
        let app = app.clone();
        async move {
            let (_, out) = answer(&app, local("GET", "/api/copies", None)).await;
            out["copies"].as_array().unwrap().clone()
        }
    };
    let pin = "ab".repeat(32);
    let add = json!({"name": "s1", "url": "https://203.0.113.10:8787", "token": TOKEN, "fingerprint": pin});
    assert_eq!(ask("/api/servers", add).await.0, StatusCode::OK);
    let kv = |value: &str| json!({"name": "PORTAL", "value": value});
    assert_eq!(ask("/api/kv", kv("fake-first")).await.0, StatusCode::OK);
    assert!(copies().await.is_empty(), "adding loses nothing");
    let whole = monitor.book.lock().unwrap().clone();

    // A value written over, then the server removed: a copy before each.
    assert_eq!(ask("/api/kv", kv("fake-second")).await.0, StatusCode::OK);
    let gone = ask("/api/servers/remove", json!({"name": "s1"})).await;
    assert_eq!(gone.0, StatusCode::OK);
    let all = copies().await;
    assert_eq!(all.len(), 2, "{all:?}");
    let first = &all[1];
    assert_eq!(first["gone"], json!([{"kind": "servers", "name": "s1"}]));
    assert_eq!(
        first["changed"],
        json!([{"kind": "values", "name": "PORTAL"}])
    );
    let said = json!(all).to_string();
    assert!(!said.contains("fake-") && !said.contains(TOKEN), "{said}");
    let folder = dir.join(copies::COPIES_DIR);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        for file in std::fs::read_dir(&folder).unwrap() {
            assert_eq!(mode(&file.unwrap().path()), 0o600);
        }
    }

    // Looked at first, then back: the server with its token, the value.
    let id = first["id"].as_str().unwrap();
    let look = json!({"copy": id, "preview": true});
    let (_, plan) = ask("/api/import", look).await;
    assert_eq!(plan["changes"]["servers"]["add"], json!(["s1"]), "{plan}");
    assert!(monitor.server("s1").is_none());
    let (status, _) = ask("/api/import", json!({"copy": id})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(*monitor.book.lock().unwrap(), whole);
    // The recovery wrote over the second value: it has its own way back.
    assert_eq!(copies().await.len(), 3);

    // An id is one of the list's, never a path.
    std::fs::write(dir.join("1-x.json"), "{}").unwrap();
    for bad in ["../monitor", "../1-x", "", "0-change"] {
        let (status, _) = ask("/api/import", json!({"copy": bad})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }

    // Without a copy, no change.
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::write(&folder, "in the way").unwrap();
    let (status, _) = ask("/api/servers/remove", json!({"name": "s1"})).await;
    assert_ne!(status, StatusCode::OK);
    assert!(monitor.server("s1").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_daily_copy_is_kept_while_the_list_changes_and_old_ones_go() {
    let dir = temp_dir("daily");
    let monitor = Monitor::open(&dir, None).unwrap();
    let folder = dir.join(copies::COPIES_DIR);
    let names = || {
        let mut all: Vec<String> = std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    };
    let now = crate::status::now_unix();
    monitor.daily_copy(now);
    assert!(names().is_empty(), "nothing to copy yet");
    let put = |value: &str| {
        monitor
            .change(|book| {
                book.kv.insert("A".into(), value.into());
                Ok(())
            })
            .unwrap()
    };
    put("fake-1");
    monitor.daily_copy(now);
    monitor.daily_copy(now + 3_600);
    assert_eq!(names().len(), 1, "one a day");
    monitor.daily_copy(now + 90_000);
    assert_eq!(names().len(), 1, "the same list is not copied again");

    // The newest stays however old; an older one goes after its days.
    let day = 86_400;
    let old = format!("{}-daily.json", now - 40 * day);
    std::fs::copy(folder.join(&names()[0]), folder.join(&old)).unwrap();
    assert_eq!(names()[0], old);
    monitor.daily_copy(now + 90_000);
    assert_eq!(names().len(), 1);
    assert_ne!(names()[0], old);

    // Many changes push out older changes, never the daily copies.
    let daily = names()[0].clone();
    for i in 0..copies::MAX_COPIES + 5 {
        put(&format!("fake-{i}-x"));
    }
    let all = names();
    assert_eq!(all.len(), copies::MAX_COPIES);
    assert!(all.contains(&daily));
    let _ = std::fs::remove_dir_all(&dir);
}
