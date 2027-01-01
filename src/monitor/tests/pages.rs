//! The pages: who may open them, how they are sent, and their texts.

use super::*;

#[tokio::test]
async fn the_page_answers_only_this_pc_and_a_post_only_from_itself() {
    let monitor = Monitor::open(&temp_dir("guard"), None).unwrap();
    let app = router(monitor);
    let (status, _) = answer(&app, local("GET", "/", None)).await;
    assert_eq!(status, StatusCode::OK);
    let response = app.clone().oneshot(local("GET", "/", None)).await.unwrap();
    let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .unwrap();
    assert!(csp.contains("connect-src 'self'"), "{csp}");

    let mut remote = local("GET", "/api/state", None);
    remote
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [203, 0, 113, 9],
            9,
        ))));
    assert_eq!(
        app.clone().oneshot(remote).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let mut foreign = local("POST", "/api/export", None);
    foreign
        .headers_mut()
        .insert("origin", HeaderValue::from_static("https://evil.example"));
    assert_eq!(
        app.clone().oneshot(foreign).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let parts = || PAGE_SCRIPTS.into_iter().map(|(path, _)| path);
    for path in ["/docs", "/app.js"]
        .into_iter()
        .chain(ASSETS)
        .chain(parts())
    {
        assert_eq!(
            answer(&app, local("GET", path, None)).await.0,
            StatusCode::OK,
            "{path}"
        );
    }
    // A file of the page is asked again and not sent again (0.2.62);
    // an answer of the API is never kept.
    for path in ["/app.js", "/secrets.js"]
        .into_iter()
        .chain(ASSETS)
        .chain(parts())
    {
        let first = app.clone().oneshot(local("GET", path, None)).await.unwrap();
        assert_eq!(first.headers()[header::CACHE_CONTROL], "no-cache", "{path}");
        let tag = first.headers()[header::ETAG].clone();
        let mut again = local("GET", path, None);
        again.headers_mut().insert(header::IF_NONE_MATCH, tag);
        let again = app.clone().oneshot(again).await.unwrap();
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{path}");
    }
    let state = app
        .clone()
        .oneshot(local("GET", "/api/state", None))
        .await
        .unwrap();
    assert_eq!(state.headers()[header::CACHE_CONTROL], "no-store");
}

/// 0.3.13: compressed for who takes it, and the state is not sent again
/// while nothing changed.
#[tokio::test]
async fn answers_are_compressed_and_an_unchanged_state_is_not_sent_again() {
    use http_body_util::BodyExt;
    use std::io::Read;
    for (accepts, taken) in [
        ("gzip, deflate, br", true),
        ("br;q=1.0, gzip;q=0.5", true),
        ("gzip;q=0", false),
        ("gzip; q=0.0, br", false),
        ("br", false),
        ("", false),
    ] {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static(accepts));
        assert_eq!(takes_gzip(&h), taken, "{accepts}");
    }
    assert!(!takes_gzip(&HeaderMap::new()));

    let app = router(Monitor::open(&temp_dir("gzip"), None).unwrap());
    let zipped = |path: &str| {
        let mut request = local("GET", path, None);
        request
            .headers_mut()
            .insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip"));
        request
    };
    let open = |bytes: &[u8]| {
        let mut text = String::new();
        flate2::read::GzDecoder::new(bytes)
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    let plain = app
        .clone()
        .oneshot(local("GET", "/page/fleet.js", None))
        .await
        .unwrap();
    assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
    let packed = app.clone().oneshot(zipped("/page/fleet.js")).await.unwrap();
    assert_eq!(packed.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(packed.headers()[header::VARY], "Accept-Encoding");
    assert_ne!(
        packed.headers()[header::ETAG],
        plain.headers()[header::ETAG]
    );
    let tag = packed.headers()[header::ETAG].to_str().unwrap().to_string();
    let body = packed.into_body().collect().await.unwrap().to_bytes();
    let source = include_str!("../page/fleet.js");
    assert!(body.len() * 3 < source.len(), "{}", body.len());
    assert_eq!(open(&body), source);
    // As a proxy that compresses says it.
    let mut again = zipped("/page/fleet.js");
    again.headers_mut().insert(
        header::IF_NONE_MATCH,
        HeaderValue::from_str(&format!("W/{tag}")).unwrap(),
    );
    let again = app.clone().oneshot(again).await.unwrap();
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

    let whole = app
        .clone()
        .oneshot(zipped("/api/state?lang=en"))
        .await
        .unwrap();
    assert_eq!(whole.headers()[header::CONTENT_ENCODING], "gzip");
    assert_eq!(whole.headers()[header::CACHE_CONTROL], "no-store");
    let body = whole.into_body().collect().await.unwrap().to_bytes();
    let whole: Value = serde_json::from_str(&open(&body)).unwrap();
    let (_, plain) = answer(&app, local("GET", "/api/state?lang=en", None)).await;
    assert_eq!(whole["tag"], plain["tag"]);
    assert!(plain["now"].is_i64() && plain["servers"].is_array());
    assert!(plain["operations"]["now"].is_i64());
    // A second later nothing but the clocks changed.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let since = format!(
        "/api/state?lang=en&since={}",
        plain["tag"].as_str().unwrap()
    );
    let (_, same) = answer(&app, local("GET", &since, None)).await;
    assert_eq!(same["same"], true);
    assert!(same["now"].is_i64());
    assert_eq!(same.as_object().unwrap().len(), 3, "{same}");
    // Anything else, and it comes whole again.
    let (_, kept) = answer(
        &app,
        local("POST", "/api/kv", Some(json!({"name": "A", "value": "b"}))),
    )
    .await;
    assert_eq!(kept["ok"], true, "{kept}");
    let (_, whole) = answer(&app, local("GET", &since, None)).await;
    assert_ne!(whole["tag"], plain["tag"]);
    assert!(whole["servers"].is_array());
}

/// The secrets page: names and shapes in the list, a value only when
/// asked for by name, each one noted in the log without the value.
#[tokio::test]
async fn secrets_are_listed_by_name_and_shown_one_at_a_time() {
    let dir = temp_dir("secrets");
    let monitor = Monitor::open(&dir, None).unwrap();
    let app = router(monitor.clone());
    let add = json!({"name": "s1", "url": "http://127.0.0.1:9", "token": "fake-token-123456789012345678901234"});
    let (status, saved) = answer(&app, local("POST", "/api/servers", Some(add))).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let kv = json!({"name": "PORTAL", "value": "fake-portal-secret \n"});
    answer(&app, local("POST", "/api/kv", Some(kv))).await;
    let (status, list) = answer(&app, local("GET", "/api/secrets", None)).await;
    assert_eq!(status, StatusCode::OK);
    let text = list.to_string();
    assert!(
        !text.contains("fake-token") && !text.contains("fake-portal"),
        "{text}"
    );
    assert_eq!(list["values"][0]["name"], "PORTAL");
    assert_eq!(list["values"][0]["edges"], true);
    assert_eq!(list["servers"][0]["url"], "http://127.0.0.1:9");
    let reveal = |kind: &str, name: &str| {
        local(
            "POST",
            "/api/secrets/reveal",
            Some(json!({"kind": kind, "name": name})),
        )
    };
    let (_, one) = answer(&app, reveal("kv", "PORTAL")).await;
    assert_eq!(one["value"], "fake-portal-secret \n");
    let (_, token) = answer(&app, reveal("server", "s1")).await;
    assert_eq!(token["value"], "fake-token-123456789012345678901234");
    let (_, all) = answer(&app, reveal("all", "")).await;
    assert_eq!(all["value"]["servers"]["s1"]["token"], token["value"]);
    assert_eq!(all["value"]["values"]["PORTAL"], one["value"]);
    // `all` needs no name (#116).
    let bare = local("POST", "/api/secrets/reveal", Some(json!({"kind": "all"})));
    let (status, bare) = answer(&app, bare).await;
    assert_eq!(status, StatusCode::OK, "{bare}");
    assert_eq!(bare["value"], all["value"]);
    assert_eq!(
        answer(&app, reveal("kv", "NOPE")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        answer(&app, reveal("relay", "x")).await.0,
        StatusCode::BAD_REQUEST
    );
    let response = app
        .clone()
        .oneshot(local("GET", "/secrets", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let page = response.into_body().collect().await.unwrap().to_bytes();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("/secrets.js") && !page.contains("fake-"));
}

/// 0.4.7: one name in the header, whichever page is open.
#[test]
fn every_page_of_the_monitor_has_the_same_name_in_its_header() {
    let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/monitor");
    let mut pages = 0;
    for folder in [own.clone(), own.join("web")] {
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|e| e != "html") {
                continue;
            }
            let html = std::fs::read_to_string(&path).unwrap();
            let Some(h1) = html.lines().find(|l| l.contains("<h1")) else {
                continue;
            };
            // A desktop's page is named after its server.
            let named = h1.contains(">ShuR") || h1.contains("id=\"name\"");
            assert!(named, "{}: {h1}", path.display());
            pages += 1;
        }
    }
    assert!(pages >= 10, "{pages}");
}

#[test]
fn every_text_a_page_names_is_in_i18n_json_in_both_languages() {
    let all: Value = serde_json::from_str(include_str!("../ui/i18n.json")).unwrap();
    same_shape("", &all["en"], &all["pt"]);
    let monitor: Vec<&str> = [include_str!("../app.js"), include_str!("../page.html")]
        .into_iter()
        .chain(PAGE_SCRIPTS.into_iter().map(|(_, text)| text))
        .collect();
    let pages: [(&str, &[&str]); 9] = [
        ("common", &[include_str!("../ui/core.js")]),
        ("monitor", &monitor),
        (
            "web",
            &[
                include_str!("../web/web.js"),
                include_str!("../web/web.html"),
            ],
        ),
        (
            "view",
            &[
                include_str!("../web/view.js"),
                include_str!("../web/view.html"),
            ],
        ),
        (
            "login",
            &[
                include_str!("../web/login.js"),
                include_str!("../web/login.html"),
            ],
        ),
        (
            "secrets",
            &[
                include_str!("../secrets.js"),
                include_str!("../secrets.html"),
            ],
        ),
        (
            "beats",
            &[
                include_str!("../web/beats.js"),
                include_str!("../web/beats.html"),
            ],
        ),
        (
            "apps",
            &[
                include_str!("../web/apps.js"),
                include_str!("../web/apps.html"),
            ],
        ),
        (
            "desktop",
            &[
                include_str!("../web/desktop.js"),
                include_str!("../web/desktop.html"),
            ],
        ),
    ];
    for (section, files) in pages {
        let common = all["en"]["common"].as_object().unwrap();
        let own = all["en"][section].as_object().unwrap();
        let mut named = 0;
        for text in files {
            for marker in ["T.", "C.", "data-t=\""] {
                for word in words_after(text, marker) {
                    named += 1;
                    let known =
                        common.contains_key(word) || (marker != "C." && own.contains_key(word));
                    assert!(known, "{section}: {marker}{word} is not in i18n.json");
                }
            }
        }
        assert!(named > 3, "{section}: the scan found the page's texts");
    }
}
