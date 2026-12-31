//! The micro apps' address, from a visitor to a server of ours and back,
//! with the real API of a server and an app of the test's own.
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
    let list = json!({"servers": [{"name": "vm-1", "url": url, "token": "test-token-value-ok"}]});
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
