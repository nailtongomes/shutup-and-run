//! The micro apps' address, from a visitor to a server of ours and back,
//! with the real API of a server and an app of the test's own.
use super::super::mcp::tests::tool;
use super::super::tests::{admin, call, panel, Call};
use super::*;
use crate::api::tests::{server_harness, Harness};
use crate::runtime::AppSeen;
use axum::body::Body;
use http_body_util::BodyExt;
use tower::ServiceExt;

const HOST: &str = "apps.example.com";

/// An app: what it heard, and what an app would say of its place.
async fn app() -> u16 {
    use axum::routing::{any, get};
    let app = axum::Router::new()
        .route(
            "/login",
            any(|| async {
                (
                    StatusCode::FOUND,
                    [
                        (header::LOCATION, "/home?x=1"),
                        (
                            header::SET_COOKIE,
                            "s=1; Path=/; Domain=example.com; HttpOnly",
                        ),
                        (header::STRICT_TRANSPORT_SECURITY, "max-age=1"),
                    ],
                )
            }),
        )
        .route(
            "/ws",
            get(|mut request: Request| async move {
                // Joined by hand: what comes goes back as it is.
                let joined = hyper::upgrade::on(&mut request);
                tokio::spawn(async move {
                    let socket = hyper_util::rt::TokioIo::new(joined.await.unwrap());
                    let (mut from, mut to) = tokio::io::split(socket);
                    let _ = tokio::io::copy(&mut from, &mut to).await;
                });
                (
                    StatusCode::SWITCHING_PROTOCOLS,
                    [
                        (header::CONNECTION, "Upgrade"),
                        (header::UPGRADE, "websocket"),
                        (header::SEC_WEBSOCKET_ACCEPT, "example-accept"),
                    ],
                )
            }),
        )
        .route(
            "/slow",
            get(|| async {
                // The answer began, and does not end.
                let first = futures_util::stream::iter([Ok::<_, std::io::Error>("first")]);
                Body::from_stream(futures_util::StreamExt::chain(
                    first,
                    futures_util::stream::pending(),
                ))
            }),
        )
        .fallback(|request: Request| async move {
            let (head, body) = request.into_parts();
            let size = body.collect().await.map(|b| b.to_bytes().len());
            let said = |name: &str| {
                let value = head.headers.get(name).and_then(|v| v.to_str().ok());
                json!(value)
            };
            Json(
                json!({"uri": head.uri.to_string(), "method": head.method.as_str(),
                "size": size.ok(), "authorization": said("authorization"),
                "host": said("host"), "for": said("x-forwarded-for"),
                "prefix": said("x-forwarded-prefix"), "cookie": said("cookie")}),
            )
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

struct Place {
    web: Arc<Web>,
    dir: PathBuf,
    storage: PathBuf,
    _server: Harness,
    session: String,
}

/// A panel whose `vm-1` is a real server's router, with an address set.
async fn place(name: &str) -> Place {
    let (_, dir) = panel(name);
    let storage = dir.join("storage");
    let server = server_harness(4, &format!("robot_files_dir = '{}'", storage.display()));
    server
        .mock
        .next_app(AppSeen {
            running: true,
            address: Some([127, 0, 0, 1].into()),
            ..AppSeen::default()
        })
        .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = server.app.clone();
    tokio::spawn(async move {
        let app = app.into_make_service_with_connect_info::<SocketAddr>();
        axum::serve(listener, app).await
    });
    let list = json!({"servers": [{"name": "vm-1", "url": url, "token": "test-token-value-ok",
        "labels": ["apps"]}]});
    std::fs::write(dir.join("monitor.json"), list.to_string()).unwrap();
    let monitor = Monitor::open(&dir, None).unwrap();
    let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), None).unwrap();
    let session = admin(&web).await;
    let place = Place {
        web,
        dir,
        storage,
        _server: server,
        session,
    };
    let (status, said) = place
        .admin(
            "/api/web/apps/host",
            json!({"host": format!("https://{HOST}/")}),
        )
        .await;
    assert_eq!((status, &said["host"]), (StatusCode::OK, &json!(HOST)));
    place
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Place {
    async fn admin(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, _, said, _) =
            call(&self.web, Call::post(path, body).cookie(&self.session)).await;
        (status, said)
    }

    /// One that is on its way until what it answers is dropped.
    async fn begin(&self, path: &str) -> Response {
        let request = Request::builder().uri(path).header("host", HOST);
        let mut request = request.body(Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 9))));
        router(self.web.clone()).oneshot(request).await.unwrap()
    }

    async fn publish(&self, name: &str, port: u16, access: Value) {
        let form = json!({"server": "vm-1", "access": access,
            "app": {"name": name, "image": "alpine", "port": port, "memory": "64m", "upload_max": "1m"}});
        let (_, said) = self.admin("/api/web/apps", form).await;
        assert_eq!(said["ok"], true, "{said}");
        for _ in 0..200 {
            let (_, app) = self
                .web
                .monitor
                .get_json("vm-1", &format!("/v1/apps/{name}"))
                .await
                .unwrap();
            if app["state"] == "ok" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{name} is not on");
    }

    /// A visitor of the apps' address.
    async fn visit(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Body,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut request = Request::builder().method(method).uri(path);
        if !headers.iter().any(|(name, _)| *name == "host") {
            request = request.header("host", HOST);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request.body(body).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 1], 9))));
        let answer = router(self.web.clone()).oneshot(request).await.unwrap();
        let (head, body) = answer.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        let said =
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
        (head.status, head.headers, said)
    }

    async fn get(&self, path: &str) -> (StatusCode, HeaderMap, Value) {
        self.visit("GET", path, &[], Body::empty()).await
    }
}

fn login(user: &str, password: &str) -> String {
    use base64::Engine;
    let text = format!("{user}:{password}");
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
}

#[tokio::test]
async fn an_open_app_answers_under_its_path_and_nothing_else_does() {
    let p = place("apps-open").await;
    p.publish("pdf", app().await, json!({"open": true})).await;

    let (status, _, said) = p
        .visit(
            "POST",
            "/pdf/a%20b/c?q=1",
            &[
                ("x-forwarded-for", "203.0.113.7"),
                ("authorization", "Bearer of-the-app"),
                ("x-shur-for", "1.1.1.1"),
                ("x-shur-host", "evil.example.com"),
            ],
            Body::from("12345"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["uri"], "/a%20b/c?q=1");
    assert_eq!(
        (&said["method"], &said["size"]),
        (&json!("POST"), &json!(5))
    );
    assert_eq!(
        (&said["host"], &said["for"]),
        (&json!(HOST), &json!("203.0.113.7"))
    );
    assert_eq!(said["prefix"], "/pdf");
    assert_eq!(said["authorization"], "Bearer of-the-app");

    let to = |headers: &HeaderMap| headers["location"].to_str().unwrap().to_string();
    let (status, headers, _) = p.get("/pdf?a=1").await;
    assert_eq!(
        (status, to(&headers)),
        (StatusCode::PERMANENT_REDIRECT, "/pdf/?a=1".into())
    );

    // What it says of its place is put under its path.
    let (status, headers, _) = p.get("/pdf/login").await;
    assert_eq!(
        (status, to(&headers)),
        (StatusCode::FOUND, "/pdf/home?x=1".into())
    );
    assert_eq!(headers["set-cookie"], "s=1; Path=/pdf; HttpOnly");
    assert!(!headers.contains_key("strict-transport-security"));

    // A page that asks for "/style.css" is sent to its own.
    let from = [("referer", "https://apps.example.com/pdf/page")];
    let (status, headers, _) = p.visit("GET", "/style.css?v=1", &from, Body::empty()).await;
    assert_eq!(
        (status, to(&headers)),
        (StatusCode::TEMPORARY_REDIRECT, "/pdf/style.css?v=1".into())
    );
    let other = [("referer", "https://evil.example.com/pdf/")];
    for (path, headers) in [
        ("/style.css", &other[..]),
        ("/", &[]),
        ("/other/", &[]),
        ("//evil.example.com/", &from[..]),
    ] {
        let (status, _, _) = p.visit("GET", path, headers, Body::empty()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    // Nothing of the panel is on this name, nor an app on the panel's.
    for path in ["/login", "/mcp", "/api/web/apps", "/v/x", "/beat"] {
        assert_eq!(p.get(path).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    let (status, _, _) = p
        .visit(
            "GET",
            "/pdf/",
            &[("host", "panel.example.com")],
            Body::empty(),
        )
        .await;
    assert_ne!(status, StatusCode::OK);

    // Out of the app and into the server's own routes: never sent, however
    // it is written.
    for path in [
        "/pdf/../../../jobs",
        "/pdf/%2e%2e/%2E%2E/x",
        "/pdf/a/%252e%252e%2fx",
        "/pdf/..%5cx",
        "/pdf/..;a=1/x",
        "/pdf/./x",
    ] {
        let (status, _, _) = p.visit("POST", path, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert_eq!(p.get("/pdf/a..b/...").await.0, StatusCode::OK);

    // More than it takes: said before it is sent.
    // One on its way when the server answers and closes loses the answer
    // on Windows.
    let sent = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let was = sent.clone();
    let big = Body::from_stream(futures_util::stream::once(async move {
        was.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok::<_, std::io::Error>(vec![0u8; (1 << 20) + 1])
    }));
    let (status, _, _) = p
        .visit("POST", "/pdf/up", &[("content-length", "1048577")], big)
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!sent.load(std::sync::atomic::Ordering::SeqCst));

    // Stopped, it says so and tells nothing of the server.
    let act = json!({"server": "vm-1", "name": "pdf", "act": "stop"});
    assert_eq!(p.admin("/api/web/apps/act", act).await.1["ok"], true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (status, _, said) = p.get("/pdf/").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!said.to_string().contains("vm-1") && !said.to_string().contains("APP_"));
}

#[tokio::test]
async fn a_login_is_asked_kept_from_the_app_and_held_by_tries() {
    let p = place("apps-login").await;
    let port = app().await;
    p.publish("site", port, json!({"open": true})).await;
    p.publish(
        "office",
        port,
        json!({"user": "acme", "password": "example-pass-1"}),
    )
    .await;
    let kept = std::fs::read_to_string(p.dir.join(FILE)).unwrap();
    assert!(!kept.contains("example-pass-1"));

    let (status, headers, _) = p.get("/office/").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers["www-authenticate"]
        .to_str()
        .unwrap()
        .contains("realm=\"office\""));
    let right = login("acme", "example-pass-1");
    let sent = |value: &str, ip: &'static str| {
        let value = value.to_string();
        let p = &p;
        async move {
            let headers = [("authorization", value.as_str()), ("x-forwarded-for", ip)];
            p.visit("GET", "/office/", &headers, Body::empty()).await
        }
    };
    let (status, _, said) = sent(&right, "203.0.113.7").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        said["authorization"],
        Value::Null,
        "the app is not told of it"
    );
    assert_eq!(
        sent("Bearer x", "203.0.113.7").await.0,
        StatusCode::UNAUTHORIZED
    );

    // From a page of another site, reading only.
    let cross = [
        ("authorization", right.as_str()),
        ("sec-fetch-site", "cross-site"),
    ];
    assert_eq!(
        p.visit("GET", "/office/", &cross, Body::empty()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        p.visit("POST", "/office/", &cross, Body::empty()).await.0,
        StatusCode::FORBIDDEN
    );

    // Another user's right password, and wrong ones: that address waits,
    // and only for this app.
    assert_eq!(
        sent(&login("other", "example-pass-1"), "203.0.113.8")
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let wrong = login("acme", "wrong-pass-0");
    futures_util::future::join_all((0..20).map(|_| sent(&wrong, "203.0.113.8"))).await;
    assert_eq!(
        sent(&wrong, "203.0.113.8").await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let from = [("x-forwarded-for", "203.0.113.8")];
    assert_eq!(
        p.visit("GET", "/site/", &from, Body::empty()).await.0,
        StatusCode::OK
    );
    assert_eq!(sent(&right, "203.0.113.7").await.0, StatusCode::OK);
    let log = std::fs::read_to_string(p.dir.join(ACCESS_FILE)).unwrap();
    // Two are checked at a time: one more may be in when the last is counted.
    let refused = log.matches("app_refused").count();
    assert!((10..=11).contains(&refused), "{refused}");
    assert!(!log.contains("wrong-pass") && !log.contains("example-pass"));

    // The password changed: what was right is not any more.
    let access = json!({"user": "acme", "password": "example-pass-2"});
    let form = json!({"server": "vm-1", "name": "office", "access": access});
    assert_eq!(
        p.admin("/api/web/apps/access", form).await.0,
        StatusCode::OK
    );
    assert_eq!(
        sent(&right, "203.0.113.7").await.0,
        StatusCode::UNAUTHORIZED
    );
    // Only the user changed: the password stays.
    let form = json!({"server": "vm-1", "name": "office", "access": {"user": "beta"}});
    assert_eq!(
        p.admin("/api/web/apps/access", form).await.0,
        StatusCode::OK
    );
    assert_eq!(
        sent(&login("beta", "example-pass-2"), "203.0.113.7")
            .await
            .0,
        StatusCode::OK
    );
}

/// A real listener: a WebSocket has no way through `oneshot`.
#[tokio::test]
async fn a_websocket_goes_through_both() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let p = place("apps-ws").await;
    p.publish("chat", app().await, json!({"open": true})).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = router(p.web.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
    socket
        .write_all(
            b"GET /chat/ws HTTP/1.1\r\nHost: apps.example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
              Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.unwrap());
    }
    let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 101"), "{head}");
    assert!(head.contains("sec-websocket-accept: example-accept"));
    socket.write_all(b"hi there").await.unwrap();
    let mut back = [0u8; 8];
    socket.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"hi there");
}

#[tokio::test]
async fn the_administrator_lists_changes_and_removes() {
    let p = place("apps-admin").await;
    let port = app().await;
    let form = json!({"server": "vm-1", "access": {"user": "a", "password": "short"},
        "app": {"name": "pdf", "image": "alpine", "port": port, "memory": "64m"}});
    assert_eq!(
        p.admin("/api/web/apps", form).await.0,
        StatusCode::BAD_REQUEST
    );
    // Refused by the server: no path is kept.
    let form = json!({"server": "vm-1", "access": {"open": true},
        "app": {"name": "pdf", "image": "ghcr.io/other/evil", "memory": "64m"}});
    let (_, said) = p.admin("/api/web/apps", form).await;
    assert_eq!(
        (&said["ok"], &said["code"]),
        (&json!(false), &json!("APP_IMAGE_NOT_ALLOWED"))
    );
    assert!(said["hint"].as_str().unwrap().len() > 10);
    assert!(p.web.apps.way("pdf").is_none());

    p.publish("pdf", port, json!({"open": true})).await;
    let (_, health) = p.web.monitor.get_json("vm-1", "/health").await.unwrap();
    p.web.monitor.set_reading("vm-1", json!({"jobs": []}));
    p.web
        .monitor
        .set_upcoming("vm-1", health, json!({"repeats": []}));
    let listed = || async {
        let (_, _, said, _) = call(&p.web, Call::get("/api/web/apps").cookie(&p.session)).await;
        said
    };
    let said = listed().await;
    assert_eq!(said["host"], HOST);
    assert_eq!(said["apps"][0]["name"], "pdf", "{said}");
    assert_eq!(
        (&said["apps"][0]["published"], &said["apps"][0]["user"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(said["servers"][0]["most_on"], 3);
    // The same path on another server, or again, is refused.
    let form = json!({"server": "vm-1", "access": {"open": true},
        "app": {"name": "pdf", "image": "alpine", "memory": "64m"}});
    assert_eq!(p.admin("/api/web/apps", form).await.0, StatusCode::CONFLICT);

    // Its folder, as a file with its name.
    std::fs::write(p.storage.join("apps/pdf/db.sqlite"), "example").unwrap();
    let (status, headers, _, body) = call(
        &p.web,
        Call::get("/api/web/apps/data?server=vm-1&name=pdf").cookie(&p.session),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers["content-disposition"],
        "attachment; filename=\"pdf.zip\""
    );
    assert!(body.contains("db.sqlite"));

    let act = json!({"server": "vm-1", "name": "pdf", "act": "remove"});
    assert_eq!(p.admin("/api/web/apps/act", act).await.1["ok"], true);
    assert!(p.web.apps.way("pdf").is_none());
    assert_eq!(p.get("/pdf/").await.0, StatusCode::NOT_FOUND);

    // Its names, and never without the credential.
    for own in [
        "panel.example.com",
        "https://panel.example.com",
        "a b",
        "x/y",
    ] {
        let (status, _) = p.admin("/api/web/apps/host", json!({"host": own})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{own}");
    }
    let (status, ..) = call(&p.web, Call::get("/api/web/apps")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[test]
fn a_place_is_put_under_its_app_once() {
    for (path, want) in [
        ("/", "/pdf/"),
        ("/pdf", "/pdf"),
        ("/pdf/x", "/pdf/x"),
        ("/pdfs", "/pdf/pdfs"),
        ("/pdf?x", "/pdf?x"),
    ] {
        assert_eq!(below("pdf", path), want);
    }
    for (cookie, want) in [
        ("a=1", "a=1; Path=/pdf"),
        ("a=1; path=/pdf/x; Secure", "a=1; Path=/pdf/x; Secure"),
        (
            "a=1; DOMAIN=.example.com; SameSite=Lax; Path=/",
            "a=1; SameSite=Lax; Path=/pdf",
        ),
    ] {
        assert_eq!(cookie_under("pdf", cookie), want);
    }
    let moved = |to: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert(header::LOCATION, HeaderValue::from_static(to));
        under("pdf", HOST, &mut headers);
        headers[header::LOCATION].to_str().unwrap().to_string()
    };
    assert_eq!(moved("http://apps.example.com/x"), "/pdf/x");
    assert_eq!(moved("http://apps.example.com"), "/pdf/");
    assert_eq!(
        moved("https://other.example.com/x"),
        "https://other.example.com/x"
    );
    assert_eq!(moved("//other.example.com/x"), "//other.example.com/x");
    assert_eq!(moved("next"), "next");
    assert!(same_host("apps.example.com:8789", HOST) && !same_host("xapps.example.com", HOST));
}

/// GitHub, as far as the panel asks it: `acme/pdf` for whoever has the key,
/// `acme/open` for anyone. It says what it was asked, and with what.
async fn github(p: &Place) -> Arc<Mutex<Vec<(String, String)>>> {
    let asked: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let heard = asked.clone();
    let app = axum::Router::new().fallback(move |request: Request| {
        let heard = heard.clone();
        async move {
            let path = request.uri().path().to_string();
            let key = request.headers().get(header::AUTHORIZATION);
            let key = key.map_or(String::new(), |key| key.to_str().unwrap().into());
            heard.lock().unwrap().push((path.clone(), key.clone()));
            let mine = key == "Bearer example-github-key";
            if !(path.starts_with("/repos/acme/open/")
                || (path.starts_with("/repos/acme/pdf/") && mine))
            {
                return StatusCode::NOT_FOUND.into_response();
            }
            if path.starts_with("/repos/acme/open/commits/") && path.contains("moved") {
                let to = [(header::LOCATION, "/repositories/7/commits/HEAD")];
                return (StatusCode::MOVED_PERMANENTLY, to).into_response();
            }
            // As GitHub does: what is no branch and no tag has only its own name.
            let odd = path.contains("/heads/") || path.contains("/tags/");
            if odd && !(path.ends_with("/heads/main") || path.ends_with("/tags/v1")) {
                return StatusCode::UNPROCESSABLE_ENTITY.into_response();
            }
            if path.contains("/commits/") {
                return "a".repeat(40).into_response();
            }
            use std::io::Write;
            let mut pack = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            pack.write_all(path.as_bytes()).unwrap();
            pack.finish().unwrap().into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    p.web.code.ask_at(url);
    asked
}

impl Place {
    async fn settled(&self, name: &str) -> Value {
        for _ in 0..300 {
            let path = format!("/v1/apps/{name}");
            let (_, app) = self.web.monitor.get_json("vm-1", &path).await.unwrap();
            if app["state"] != "changing" {
                return app;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{name} still changes");
    }

    async fn agent(&self, label: &str, acts: Value) -> String {
        let form = json!({"label": label, "acts": acts});
        let (_, made) = self.admin("/api/web/agents", form).await;
        made["key"].as_str().unwrap().to_string()
    }
}

/// Code goes from GitHub to the server; the account's key goes to GitHub
/// and nowhere else.
#[tokio::test]
async fn code_of_a_private_repository_runs_and_its_key_stays_here() {
    let p = place("apps-code").await;
    let asked = github(&p).await;
    p._server.mock.app_port(app().await).await;
    let form = |repo: &str| json!({"server": "vm-1", "access": {"open": true}, "app": {"name": "pdf", "repo": repo}});
    let (_, said) = p.admin("/api/web/apps", form("acme/pdf@v1")).await;
    assert_eq!(said["own"], "github_not_found", "{said}");
    let account = json!({"name": "Acme", "key": "example-github-key"});
    assert_eq!(
        p.admin("/api/web/apps/account", account).await.1["ok"],
        true
    );
    let (_, said) = p.admin("/api/web/apps", form("acme/other")).await;
    assert_eq!(said["own"], "github_not_read", "{said}");
    let (_, said) = p
        .admin("/api/web/apps", form("https://example.com/x/y"))
        .await;
    assert_eq!(said["own"], "repo", "{said}");
    let (_, said) = p
        .admin("/api/web/apps", form("github.com/acme/pdf/tree/v1/web"))
        .await;
    assert_eq!(said["ok"], true, "{said}");
    let app = p.settled("pdf").await;
    assert_eq!(app["state"], "ok", "{app}");
    assert_eq!(app["code"]["from"], "github.com/acme/pdf/tree/v1/web");
    assert_eq!(app["code"]["folder"], "web");
    assert_eq!(app["code"]["commit"], "a".repeat(40));
    assert_eq!(app["image"], crate::quick::image());
    let heard = asked.lock().unwrap().clone();
    assert_eq!(
        heard.last().unwrap().0,
        format!("/repos/acme/pdf/tarball/{}", "a".repeat(40))
    );
    assert!(heard
        .iter()
        .any(|(path, _)| path == "/repos/acme/pdf/commits/v1"));

    // Neither the page nor the server has it.
    let (_, _, listed, _) = call(&p.web, Call::get("/api/web/apps").cookie(&p.session)).await;
    assert_eq!(listed["accounts"], json!([{"name": "acme", "key": true}]));
    assert!(!listed.to_string().contains("example-github-key"));
    assert!(!app.to_string().contains("example-github-key"));
    // A name alone keeps the key that is there; taken out, it is gone.
    let kept = || std::fs::read_to_string(p.dir.join("web-code.json")).unwrap();
    p.admin("/api/web/apps/account", json!({"name": "acme"}))
        .await;
    assert!(kept().contains("example-github-key"));
    p.admin(
        "/api/web/apps/account",
        json!({"name": "acme", "remove": true}),
    )
    .await;
    assert!(!kept().contains("example-github-key"));
}

/// Its tick, the label, the accounts, its own apps and three of them: each
/// holds whatever an agent asks.
#[tokio::test]
async fn an_agent_publishes_within_what_the_owner_gave() {
    let p = place("apps-agent").await;
    github(&p).await;
    p._server.mock.app_port(app().await).await;
    p.publish("owner", app().await, json!({"open": true})).await;
    let key = p.agent("Prototypes", json!({"apps": true})).await;
    let other = p.agent("Other", json!({"apps": true})).await;
    let ask = |name: &str, repo: &str| json!({"name": name, "repo": repo});

    let no = tool(&p.web, &key, "publish_app", ask("one", "acme/open")).await;
    assert!(no.unwrap_err().contains("not one of the accounts"));
    let no = tool(
        &p.web,
        &key,
        "publish_app",
        json!({"name": "one", "image": crate::quick::image(), "env": {"SCRIPT_CODE": "1"}}),
    )
    .await;
    assert!(no.unwrap_err().contains("give a repo"));
    let command = json!({"name": "one", "repo": "acme/open", "command": ["sh"]});
    assert!(tool(&p.web, &key, "publish_app", command).await.is_err());
    p.admin("/api/web/apps/account", json!({"name": "acme"}))
        .await;

    // With no word of who enters, it asks for a login, said once.
    let made = tool(&p.web, &key, "publish_app", ask("one", "acme/open"))
        .await
        .unwrap();
    assert_eq!(made["link"], format!("https://{HOST}/one/"));
    let password = made["password"].as_str().unwrap().to_string();
    assert_eq!(p.settled("one").await["state"], "ok");
    assert_eq!(p.get("/one/").await.0, StatusCode::UNAUTHORIZED);
    let sent = login("app", &password);
    let (status, ..) = p
        .visit("GET", "/one/", &[("authorization", &sent)], Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);

    // An env goes in and is never read back.
    let change = json!({"name": "one", "env": {"API_KEY": "example-value"}});
    tool(&p.web, &key, "update_app", change).await.unwrap();
    p.settled("one").await;
    let told = tool(&p.web, &key, "app_status", json!({"name": "one"}))
        .await
        .unwrap();
    assert_eq!(told["env_names"], json!(["API_KEY"]));
    assert!(!told.to_string().contains("example-value") && !told.to_string().contains(&password));
    assert_eq!(told["repo"], "acme/open");
    // Back to how it was before that change (1.9.0), and forward again.
    assert_eq!(told["version_before"]["differs"], json!(["env"]), "{told}");
    for names in [json!([]), json!(["API_KEY"])] {
        let back = tool(&p.web, &key, "previous_version", json!({"name": "one"})).await;
        assert!(back.is_ok(), "{back:?}");
        p.settled("one").await;
        let told = tool(&p.web, &key, "app_status", json!({"name": "one"})).await;
        assert_eq!(told.unwrap()["env_names"], names);
    }
    let again = tool(&p.web, &key, "update_app", json!({"name": "one"})).await;
    assert!(again.is_ok(), "{again:?}");
    p.settled("one").await;

    // Not the owner's, nor another key's.
    for (who, name) in [(&key, "owner"), (&other, "one"), (&key, "none")] {
        for act in [
            "update_app",
            "app_status",
            "stop_app",
            "start_app",
            "previous_version",
            "remove_app",
        ] {
            let no = tool(&p.web, who, act, json!({"name": name})).await;
            assert!(no.unwrap_err().contains("made no app"), "{act} {name}");
        }
    }
    let mine = tool(&p.web, &other, "my_apps", json!({})).await.unwrap();
    assert_eq!((&mine["apps"], &mine["may_make"]), (&json!([]), &json!(3)));

    // Without the label, the server is not there for it.
    let url = p.web.monitor.book_url("vm-1");
    let label = |labels: Value| json!({"name": "vm-1", "url": url, "labels": labels});
    let path = "/api/servers";
    let (status, said) = p.admin(path, label(json!([]))).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(tool(&p.web, &key, "stop_app", json!({"name": "one"}))
        .await
        .is_err());
    assert!(tool(&p.web, &key, "publish_app", ask("two", "acme/open"))
        .await
        .is_err());
    p.admin(path, label(json!(["apps"]))).await;

    // A server that is gone is said without its address.
    let there = json!({"name": "vm-1", "url": "http://127.0.0.1:9", "labels": ["apps"]});
    p.admin(path, there).await;
    let away = tool(&p.web, &key, "stop_app", json!({"name": "one"})).await;
    let away = away.unwrap_err();
    assert!(
        away.contains("did not answer") && !away.contains("127.0.0.1"),
        "{away}"
    );
    p.admin(path, label(json!(["apps"]))).await;

    // The owner changes who enters: it is the agent's still.
    let access = json!({"server": "vm-1", "name": "one", "access": {"open": true}});
    p.admin("/api/web/apps/access", access).await;
    let gone = tool(&p.web, &key, "remove_app", json!({"name": "one"})).await;
    assert!(gone.is_ok(), "{gone:?}");
    assert_eq!(p.get("/one/").await.0, StatusCode::NOT_FOUND);
    let log = std::fs::read_to_string(p.dir.join(ACCESS_FILE)).unwrap();
    assert!(log.contains("mcp:publish_app:vm-1:one") && log.contains("mcp:remove_app:vm-1:one"));
}

/// What a review found: other ways to run what is of no named account.
#[tokio::test]
async fn an_agent_has_no_way_around_the_accounts() {
    let p = place("apps-around").await;
    let asked = github(&p).await;
    p._server.mock.app_port(app().await).await;
    p.admin("/api/web/apps/account", json!({"name": "acme"}))
        .await;
    let key = p.agent("Prototypes", json!({"apps": true})).await;
    let light = crate::quick::image();
    let bare = light.rsplit_once(':').unwrap().0;
    let digest = format!("{bare}@sha256:{}", "0".repeat(64));
    for image in [
        format!(" {light}"),
        format!("{light}\u{a0}"),
        format!("{light}@sha256:{}", "0".repeat(64)),
        digest,
        bare.to_uppercase(),
    ] {
        let form = json!({"name": "one", "image": image});
        let no = tool(&p.web, &key, "publish_app", form).await.unwrap_err();
        assert!(no.contains("space") || no.contains("give a repo"), "{no}");
    }
    for name in [
        "PYTHONWARNINGS",
        "pip_index_url",
        "PIP_EXTRA_INDEX_URL",
        "BROWSER",
        "LD_PRELOAD",
        "SHUR_CODE_FOLDER",
        "SCRIPT_CODE",
        "https_proxy",
        "NODE_OPTIONS",
    ] {
        let form = json!({"name": "one", "repo": "acme/open", "env": {name: "x"}});
        let no = tool(&p.web, &key, "publish_app", form).await.unwrap_err();
        assert!(no.contains("not for an agent to set"), "{name}: {no}");
    }
    // A stranger's fork and proposal answer under the name of the account.
    let sha = "b".repeat(40);
    for version in [&sha, "refs/pull/7/head", "pull/7/head"] {
        let form = json!({"name": "one", "repo": format!("acme/open@{version}")});
        let no = tool(&p.web, &key, "publish_app", form).await.unwrap_err();
        assert!(no.contains("no such repository or version"), "{no}");
    }
    let packs = || {
        let asked = asked.lock().unwrap();
        asked.iter().filter(|(p, _)| p.contains("tarball")).count()
    };
    assert_eq!(packs(), 0);
    // The owner says any version of it; one given to someone else, nobody.
    let form = |name: &str, repo: &str| json!({"server": "vm-1", "access": {"open": true}, "app": {"name": name, "repo": repo}});
    let moved = form("moved", "acme/open@moved");
    let (_, said) = p.admin("/api/web/apps", moved).await;
    assert_eq!(said["own"], "github_moved", "{said}");
    let heard = asked.lock().unwrap().clone();
    assert!(heard.iter().all(|(p, _)| !p.starts_with("/repositories")));
    let of_owner = form("mine", &format!("acme/open@{sha}"));
    let (_, said) = p.admin("/api/web/apps", of_owner).await;
    assert_eq!(said["ok"], true, "{said}");
    p.settled("mine").await;

    // A branch and a tag of its own are what it may say.
    for (name, version) in [("one", "main"), ("two", "v1")] {
        let form = json!({"name": name, "repo": format!("acme/open@{version}")});
        let made = tool(&p.web, &key, "publish_app", form).await;
        assert!(made.is_ok(), "{made:?}");
        p.settled(name).await;
    }
    tool(&p.web, &key, "stop_app", json!({"name": "two"}))
        .await
        .unwrap();
    p.settled("two").await;
    let off = tool(&p.web, &key, "update_app", json!({"name": "two"})).await;
    assert!(off.unwrap()["next"].as_str().unwrap().contains("start_app"));
    let change = json!({"name": "one", "env": {"PYTHONPATH": "/data"}});
    assert!(tool(&p.web, &key, "update_app", change).await.is_err());
}

/// An app counts, and its path is taken, from before it is asked for.
#[tokio::test]
async fn an_app_with_no_answer_still_counts() {
    let p = place("apps-lost").await;
    github(&p).await;
    p._server.mock.app_port(app().await).await;
    p.admin("/api/web/apps/account", json!({"name": "acme"}))
        .await;
    let key = p.agent("Prototypes", json!({"apps": true})).await;
    let left = |mine: &Value| mine["may_make"].as_u64().unwrap();
    let ask = |name: &str| json!({"name": name, "repo": "acme/open"});

    // Refused by the server, its path is free again.
    let odd = json!({"name": "one", "image": "example.com/not-allowed:1"});
    assert!(tool(&p.web, &key, "publish_app", odd).await.is_err());
    let mine = tool(&p.web, &key, "my_apps", json!({})).await.unwrap();
    assert_eq!(left(&mine), 3);
    assert!(tool(&p.web, &key, "publish_app", ask("one")).await.is_ok());
    p.settled("one").await;

    // Gone from its server by another way, it counts until it is removed.
    let gone = p.web.monitor.call_json(
        "vm-1",
        reqwest::Method::DELETE,
        "/v1/apps/one",
        None::<Value>,
    );
    assert_eq!(gone.await.unwrap().0, 202);
    for _ in 0..300 {
        let seen = p.web.monitor.get_json("vm-1", "/v1/apps/one").await;
        if matches!(seen, Ok((404, _))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mine = tool(&p.web, &key, "my_apps", json!({})).await.unwrap();
    assert_eq!(
        (&mine["apps"][0]["state"], left(&mine)),
        (&json!("gone"), 2)
    );
    let gone = tool(&p.web, &key, "remove_app", json!({"name": "one"})).await;
    let gone = gone.unwrap();
    assert_eq!(
        (&gone["removed"], &gone["kept_days"]),
        (&json!(true), &json!(7))
    );
    let mine = tool(&p.web, &key, "my_apps", json!({})).await.unwrap();
    assert_eq!(left(&mine), 3);

    // Its server is known by another name: its own app goes with it, and
    // one of the same name that is not its own does not.
    assert!(tool(&p.web, &key, "publish_app", ask("one")).await.is_ok());
    assert!(tool(&p.web, &key, "publish_app", ask("two")).await.is_ok());
    p.settled("one").await;
    p.settled("two").await;
    p.web
        .keep_apps(|kept| {
            for way in kept.apps.values_mut() {
                way.server = "before".into();
            }
            kept.apps.get_mut("two").unwrap().born = Some(1);
        })
        .unwrap();
    let (_, health) = p.web.monitor.get_json("vm-1", "/health").await.unwrap();
    p.web.monitor.set_reading("vm-1", json!({"jobs": []}));
    p.web
        .monitor
        .set_upcoming("vm-1", health, json!({"repeats": []}));
    call(&p.web, Call::get("/api/web/apps").cookie(&p.session)).await;
    let mine = tool(&p.web, &key, "my_apps", json!({})).await.unwrap();
    assert_eq!(mine["apps"].as_array().unwrap().len(), 1, "{mine}");
    assert_eq!(mine["apps"][0]["name"], "one");
}

/// The owner's app of the same name, made with no path on the panel, is out
/// of an agent's reach, whatever it asks and whenever.
#[tokio::test]
async fn an_agent_does_not_reach_the_owners_app_by_its_name() {
    let p = place("apps-same").await;
    github(&p).await;
    p._server.mock.app_port(app().await).await;
    p.admin("/api/web/apps/account", json!({"name": "acme"}))
        .await;
    let key = p.agent("Prototypes", json!({"apps": true})).await;
    let form = json!({"name": "pdf", "image": "alpine", "memory": "64m"});
    let post = reqwest::Method::POST;
    let made = p
        .web
        .monitor
        .call_json("vm-1", post, "/v1/apps", Some(form));
    assert_eq!(made.await.unwrap().0, 202);
    p.settled("pdf").await;
    let ask = |name: &str| json!({"name": name, "repo": "acme/open"});

    let publish = tool(&p.web, &key, "publish_app", ask("pdf"));
    let remove = async {
        for _ in 0..20 {
            let no = tool(&p.web, &key, "remove_app", json!({"name": "pdf"})).await;
            assert!(no.unwrap_err().contains("made no app"));
        }
    };
    let (published, ()) = tokio::join!(publish, remove);
    assert!(published.unwrap_err().contains("is taken"));
    assert_eq!(p.settled("pdf").await["state"], "ok");
    assert_eq!(p.get("/pdf/").await.0, StatusCode::NOT_FOUND);

    // A path that says it is the agent's, over an app that is not: born at
    // another time, or at one nobody knows.
    for born in [Some(1), None] {
        p.web
            .keep_apps(|kept| {
                let way = Way {
                    server: "vm-1".into(),
                    login: None,
                    by: Some(p.web.agent_of_key(&key, 0).unwrap().id),
                    born,
                    at_once: None,
                };
                kept.apps.insert("pdf".into(), way);
            })
            .unwrap();
        for act in ["update_app", "app_status", "stop_app", "remove_app"] {
            let no = tool(&p.web, &key, act, json!({"name": "pdf"})).await;
            assert!(no.unwrap_err().contains("made no app"), "{act}");
        }
        let mine = tool(&p.web, &key, "my_apps", json!({})).await.unwrap();
        assert_eq!(mine["apps"][0]["state"], "not_read");
        assert_eq!(mine["may_make"], 2);
    }
    assert_eq!(p.settled("pdf").await["state"], "ok");

    // Asked for and removed at once: one after the other, never half.
    let publish = tool(&p.web, &key, "publish_app", ask("one"));
    let remove = tool(&p.web, &key, "remove_app", json!({"name": "one"}));
    let (published, removed) = tokio::join!(publish, remove);
    assert!(published.is_ok(), "{published:?}");
    let on = p.web.monitor.get_json("vm-1", "/v1/apps/one").await;
    let kept = p.web.apps.way("one").is_some();
    assert_eq!(matches!(on, Ok((200, _))), kept, "{removed:?}");

    // Who asked hung up: it is done to its end.
    let (web, one) = (p.web.clone(), key.clone());
    let form = ask("two");
    let asked = tokio::spawn(async move { tool(&web, &one, "publish_app", form).await });
    tokio::time::sleep(Duration::from_millis(5)).await;
    asked.abort();
    for _ in 0..300 {
        if p.web.apps.way("two").is_some_and(|way| way.born.is_some()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let way = p.web.apps.way("two");
    let on = p.web.monitor.get_json("vm-1", "/v1/apps/two").await;
    assert_eq!(matches!(on, Ok((200, _))), way.is_some());
}

/// 1.7.0: an app has so many places, held to the end of each answer. One
/// that is full takes none from another, and its number changes at once.
#[tokio::test]
async fn an_app_answers_so_many_at_once() {
    let p = place("apps-places").await;
    let port = app().await;
    let none = json!({"server": "vm-1", "access": {"open": true, "at_once": 0},
        "app": {"name": "pdf", "image": "alpine", "port": port}});
    assert_ne!(p.admin("/api/web/apps", none).await.1["ok"], true);
    p.publish("pdf", port, json!({"open": true, "at_once": 2}))
        .await;
    p.publish("site", port, json!({"open": true})).await;

    let first = p.begin("/pdf/slow").await;
    let second = p.begin("/pdf/slow").await;
    assert_eq!(first.status(), StatusCode::OK);
    let (full, other) = tokio::join!(p.begin("/pdf/"), p.get("/site/"));
    assert_eq!(full.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(full.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(other.0, StatusCode::OK);
    drop(first);
    assert_eq!(p.get("/pdf/").await.0, StatusCode::OK);

    // Another number, and the address and the rest as they were.
    let third = p.begin("/pdf/slow").await;
    let access = json!({"server": "vm-1", "name": "pdf", "access": {"open": true, "at_once": 3}});
    assert_eq!(p.admin("/api/web/apps/access", access).await.1["ok"], true);
    assert_eq!(p.get("/pdf/").await.0, StatusCode::OK);
    let access = json!({"server": "vm-1", "name": "pdf", "access": {"open": true}});
    p.admin("/api/web/apps/access", access).await;
    let kept = std::fs::read_to_string(p.dir.join(FILE)).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert!(kept.to_string().contains("\"at_once\":3"), "{kept}");
    drop((second, third));
}

/// 1.7.0: what was removed comes back from the page, with no address until
/// it is said again who may enter.
#[tokio::test]
async fn a_removed_app_is_restored_from_the_panel() {
    let p = place("apps-removed").await;
    p.publish("pdf", app().await, json!({"open": true})).await;
    let (_, health) = p.web.monitor.get_json("vm-1", "/health").await.unwrap();
    p.web
        .monitor
        .set_upcoming("vm-1", health, json!({"repeats": []}));
    let act = |act: &str, id: &str| {
        let body = json!({"server": "vm-1", "name": "pdf", "act": act, "id": id});
        p.admin("/api/web/apps/act", body)
    };
    let list = || async {
        let call_ = Call::get("/api/web/apps").cookie(&p.session);
        call(&p.web, call_).await.2
    };
    assert_eq!(act("remove", "").await.1["ok"], true);
    let mut seen = list().await;
    for _ in 0..200 {
        if seen["removed"][0].is_object() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        seen = list().await;
    }
    let id = seen["removed"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(seen["removed"][0]["server"], "vm-1");
    for wrong in ["", "pdf", "pdf.", "pdf.x", "site.1", "pdf.1/../../jobs"] {
        let (status, _) = act("restore", wrong).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
    }
    assert_eq!(act("restore", &id).await.1["ok"], true);
    let seen = list().await;
    assert_eq!(seen["removed"], json!([]));
    assert_eq!(
        (&seen["apps"][0]["state"], &seen["apps"][0]["published"]),
        (&json!("off"), &json!(false)),
        "{seen}"
    );
    assert_eq!(p.get("/pdf/").await.0, StatusCode::NOT_FOUND);

    act("remove", "").await;
    for _ in 0..200 {
        if list().await["removed"][0].is_object() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let id = list().await["removed"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(act("end", &id).await.1["ok"], true);
    assert_eq!(list().await["removed"], json!([]));
}

/// 1.8.0: the card tells a forgotten one, and that there is newer code.
#[tokio::test]
async fn a_card_says_the_last_visit_and_that_there_is_newer_code() {
    let p = place("apps-seen").await;
    let asked = github(&p).await;
    let list = || async {
        call(&p.web, Call::get("/api/web/apps").cookie(&p.session))
            .await
            .2
    };
    p.publish(
        "pdf",
        app().await,
        json!({"user": "ana", "password": "example-pass-1"}),
    )
    .await;
    let (_, health) = p.web.monitor.get_json("vm-1", "/health").await.unwrap();
    p.web.monitor.set_reading("vm-1", json!({"jobs": []}));
    p.web
        .monitor
        .set_upcoming("vm-1", health, json!({"repeats": []}));
    let listed = list().await;
    assert_eq!(listed["apps"][0]["name"], "pdf", "{listed}");
    assert!(listed["visits_since"].as_i64().unwrap() > 0);
    assert_eq!(listed["apps"][0]["visited_at"], Value::Null, "{listed}");
    // Who does not get in is no visit.
    assert_eq!(p.get("/pdf/").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(list().await["apps"][0]["visited_at"], Value::Null);
    let pass = login("ana", "example-pass-1");
    let (status, ..) = p
        .visit("GET", "/pdf/", &[("authorization", &pass)], Body::empty())
        .await;
    assert_eq!(status, StatusCode::OK);
    let at = list().await["apps"][0]["visited_at"].as_i64().unwrap();
    // It outlives the panel, and goes with the path.
    p.web.apps.visits.keep(&p.dir, at, true);
    let again = super::super::visits::Visits::open(&p.dir);
    assert_eq!(again.last("pdf"), Some(at));
    assert_eq!(again.since(), p.web.apps.visits.since());

    let newer = |repos: &'static str| {
        let (web, session) = (p.web.clone(), p.session.clone());
        async move {
            let path = format!("/api/web/apps/newer?repos={repos}");
            let (_, _, said, _) = call(&web, Call::get(&path).cookie(&session)).await;
            said["commits"].clone()
        }
    };
    let open = "github.com/acme/open/tree/main";
    // Only what GitHub answered; an address of elsewhere is not asked.
    let said =
        newer("github.com/acme/open/tree/main,github.com/acme/pdf,https://example.com/x/y").await;
    assert_eq!(said, json!({open: "a".repeat(40)}));
    let heard = asked.lock().unwrap().len();
    assert!(!asked
        .lock()
        .unwrap()
        .iter()
        .any(|(path, _)| path.contains("tarball")));
    // Within the hour GitHub is not asked again, of one it refused neither.
    newer("github.com/acme/open/tree/main,github.com/acme/pdf").await;
    assert_eq!(asked.lock().unwrap().len(), heard);

    p.admin(
        "/api/web/apps/act",
        json!({"server": "vm-1", "name": "pdf", "act": "remove"}),
    )
    .await;
    assert_eq!(p.web.apps.visits.last("pdf"), None);
}

/// 1.8.0: a panel lost with its machine is made again from its snapshot.
#[tokio::test]
async fn a_snapshot_brings_the_address_the_logins_and_the_accounts() {
    let p = place("apps-snap").await;
    let port = app().await;
    let ana = json!({"user": "ana", "password": "example-pass-1"});
    p.publish("pdf", port, ana).await;
    let account = json!({"name": "acme", "key": "example-github-key"});
    p.admin("/api/web/apps/account", account).await;

    let (_, open) = p.admin("/api/export", json!({})).await;
    assert_eq!(open["micro_apps"]["host"], HOST);
    assert_eq!(
        open["micro_apps"]["accounts"],
        json!({"acme": {"key_left_out": true}})
    );
    let text = open.to_string();
    assert!(!text.contains("example-github-key") && !text.contains("example-pass-1"));
    let (_, sealed) = p
        .admin("/api/export", json!({"password": "example-snapshot"}))
        .await;
    assert!(sealed["sealed"].is_object());
    assert!(sealed.get("micro_apps").is_none());
    // The file for a client has one server, and nothing of the apps.
    let shared = json!({"password": "example-snapshot", "server": "vm-1"});
    let (_, shared) = p.admin("/api/export", shared).await;
    let look = json!({"file": shared, "password": "example-snapshot", "preview": true});
    let (_, look) = p.admin("/api/import", look).await;
    assert_eq!(
        (&look["preview"], look.get("micro_apps")),
        (&json!(true), None),
        "{look}"
    );

    // On another machine: looked at first, then restored.
    let (web, dir) = panel("apps-snap-new");
    let session = admin(&web).await;
    let send = |body: Value| {
        let call = Call::post("/api/import", body).cookie(&session);
        let web = web.clone();
        async move {
            let (status, _, said, _) = super::super::tests::call(&web, call).await;
            (status, said)
        }
    };
    let whole = |preview: bool| json!({"file": sealed, "password": "example-snapshot", "replace": true, "preview": preview});
    let (_, look) = send(whole(true)).await;
    assert_eq!(look["micro_apps"]["apps"]["add"], json!(["pdf"]), "{look}");
    assert_eq!(look["micro_apps"]["host"], HOST);
    assert_eq!(look["micro_apps"]["keys_missing"], json!([]));
    assert!(web.apps.kept.lock().unwrap().apps.is_empty());
    let (status, said) = send(whole(false)).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let kept = std::fs::read_to_string(dir.join("web-code.json")).unwrap();
    assert!(kept.contains("example-github-key"));
    // The same login opens it there.
    let there = Place {
        web: web.clone(),
        dir: dir.clone(),
        storage: dir.clone(),
        _server: server_harness(1, ""),
        session: session.clone(),
    };
    let pass = login("ana", "example-pass-1");
    let headers = [("authorization", pass.as_str())];
    let (status, ..) = there.visit("GET", "/pdf/", &headers, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(there.get("/pdf/").await.0, StatusCode::UNAUTHORIZED);

    // One in the clear has no key: the one that is here stays, and an old
    // file with nothing of the apps takes none of them away.
    let (_, look) = send(json!({"file": open, "replace": true, "preview": true})).await;
    assert_eq!(look["micro_apps"]["keys_missing"], json!([]), "{look}");
    send(json!({"file": open, "replace": true})).await;
    assert_eq!(web.code.all()["acme"], "example-github-key");
    let mut old = open.clone();
    old.as_object_mut().unwrap().remove("micro_apps");
    assert_eq!(
        send(json!({"file": old, "replace": true})).await.0,
        StatusCode::OK
    );
    assert_eq!(web.apps.kept.lock().unwrap().apps.len(), 1);

    // The panel's own name is never the apps'; what is odd is refused whole.
    let mut own = open.clone();
    own["micro_apps"]["host"] = json!("panel.example.com");
    let call_own = Call::post(
        "/api/import",
        json!({"file": own, "replace": true, "preview": true}),
    );
    let call_own = call_own.cookie(&session);
    let (_, _, look, _) = call(&web, call_own).await;
    assert_eq!(look["micro_apps"]["host_refused"], true, "{look}");
    for (key, value) in [
        ("apps", json!({"../x": {"server": "vm-1"}})),
        (
            "apps",
            json!({"x": {"server": "vm-1", "login": {"user": "a", "salt": "00", "hash": "00", "rounds": 1}}}),
        ),
        ("accounts", json!({"a/b": {}})),
        ("other", json!(1)),
    ] {
        let mut odd = open.clone();
        odd["micro_apps"][key] = value;
        let (status, said) = send(json!({"file": odd, "replace": true})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}: {said}");
    }
    assert_eq!(web.apps.kept.lock().unwrap().apps.len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}
