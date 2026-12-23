//! A Windows server's desktop (0.3.12): the administrator's button, and the
//! page that shows it on the screens' name. The page and noVNC are this
//! binary's own, not the server's; the server (`crate::desktop`) gives the
//! WebSocket only. A screen of it is a `Grant` like a job's: one ticket, one
//! browser, asked again every few seconds. Never a client's or a watch
//! link's (`Web::grant_ok`).

use super::*;

const JS: &str = "text/javascript; charset=utf-8";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DesktopForm {
    name: String,
    /// With the mouse and the keyboard; without it, to watch.
    #[serde(default)]
    control: bool,
}

/// `POST /api/desktop`: a ticket to the desktop of the server named, once
/// its VNC server answered.
pub(super) async fn open(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    Json(form): Json<DesktopForm>,
) -> Response {
    let Visitor::Admin(key) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "the administrator only");
    };
    if web.screens.is_none() {
        return no_screens();
    }
    // Before the server is asked: what answers then is the one that opens.
    let Some(identity) = web.monitor.server_identity(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "no such server");
    };
    if let Err(answer) = web.monitor.probe_screen(&form.name, &Shown::Desktop).await {
        return *answer;
    }
    let grant = Grant {
        who: Who::Admin(key),
        server: form.name,
        shown: Shown::Desktop,
        identity,
        control: form.control,
    };
    match web.ticket(grant) {
        Ok(url) => Json(json!({"ok": true, "url": url})).into_response(),
        Err(answer) => *answer,
    }
}

/// A desktop's WebSocket that the server has not answered: who asks, for
/// what.
pub(super) struct Asked {
    pub(super) web: Arc<Web>,
    /// The id of its screen, which the page never sees.
    pub(super) screen: String,
    pub(super) server: String,
    pub(super) control: bool,
    pub(super) ip: IpAddr,
    pub(super) headers: HeaderMap,
    pub(super) who: String,
}

impl Asked {
    /// Open: on the page's list, by a number of its own.
    pub(super) fn enter(self) -> Listed {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.web
            .desktop_screens
            .lock()
            .expect("desktop screens")
            .insert(number, self.screen.clone());
        self.web.desktops().push(monitor::OpenDesktop {
            id: number,
            server: self.server.clone(),
            control: self.control,
            since: crate::status::now_unix(),
        });
        Listed { of: self, number }
    }
}

/// One desktop's WebSocket that is open: on the page's list while it lives,
/// and in the access log when it ends.
pub(super) struct Listed {
    of: Asked,
    number: u64,
}

impl Listed {
    /// Whether the person has not closed it on the page.
    pub(super) fn open(&self) -> bool {
        self.of.web.desktops().iter().any(|d| d.id == self.number)
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        let of = &self.of;
        of.web.desktops().retain(|d| d.id != self.number);
        of.web
            .desktop_screens
            .lock()
            .expect("desktop screens")
            .remove(&self.number);
        let how = if of.control { "control" } else { "watch" };
        let what = format!("screen_closed:{}/desktop:{how}", of.server);
        of.web.note(of.ip, &of.headers, &of.who, &what);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CloseForm {
    id: u64,
}

/// `POST /api/desktop/close`: ends a desktop open on the panel, by its
/// number on the list; its page cannot open it again.
pub(super) async fn close(
    State(web): State<Arc<Web>>,
    axum::Extension(visitor): axum::Extension<Visitor>,
    Json(form): Json<CloseForm>,
) -> Response {
    let Visitor::Admin(_) = visitor else {
        return refused(StatusCode::UNAUTHORIZED, "the administrator only");
    };
    let screen = web
        .desktop_screens
        .lock()
        .expect("desktop screens")
        .get(&form.id)
        .cloned();
    let (Some(screen), Some(screens)) = (screen, &web.screens) else {
        return refused(StatusCode::NOT_FOUND, "that desktop is closed already");
    };
    screens.sessions.lock().expect("screens").remove(&screen);
    // Every WebSocket of that screen, a second tab's too.
    let same: Vec<u64> = web
        .desktop_screens
        .lock()
        .expect("desktop screens")
        .iter()
        .filter(|(_, s)| **s == screen)
        .map(|(number, _)| *number)
        .collect();
    web.desktops().retain(|d| !same.contains(&d.id));
    web.screens_moved();
    Json(json!({"ok": true})).into_response()
}

/// The page of screen `id`; to watch, it says so itself, and the proxy
/// drops what would drive (`crate::viewonly`).
pub(super) fn viewer(id: &str, server: &str, control: bool) -> String {
    let mut query = vec![("name", server)];
    if !control {
        query.push(("view_only", "1"));
    }
    let query = serde_urlencoded::to_string(query).unwrap_or_default();
    format!("/x/{id}/desktop.html?{query}")
}

/// A file of the page, by its path under the screen's.
pub(super) fn file(headers: &HeaderMap, path: &str) -> Response {
    let mut response = match path {
        "desktop.html" => {
            let lang = match crate::hints::lang() {
                crate::hints::Lang::Pt => "pt",
                crate::hints::Lang::En => lang_of(headers),
            };
            Html(monitor::shell(
                lang,
                "shutup-and-run",
                "desktop.js",
                include_str!("../monitor/web/desktop.html"),
            ))
            .into_response()
        }
        "desktop.js" => {
            monitor::static_file(headers, JS, include_str!("../monitor/web/desktop.js"))
        }
        _ => match path.strip_prefix("novnc/").and_then(|name| {
            novnc::FILES
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, body)| *body)
        }) {
            Some(body) => monitor::static_file(headers, JS, body),
            None => StatusCode::NOT_FOUND.into_response(),
        },
    };
    monitor::lock_down(response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::super::tests::{admin, call, cookie_from, header_of, raw, temp_dir, Call};
    use super::*;
    use crate::desktop::tests::{fake_vnc, token, windows_server, PASSWORD};
    use crate::viewonly::tests::{browser, KEY, UPDATE};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A frame of the server's to the browser, whole.
    fn from_server(payload: &[u8]) -> Vec<u8> {
        [&[0x82, payload.len() as u8], payload].concat()
    }

    #[tokio::test]
    async fn the_administrator_opens_a_windows_servers_desktop_and_no_one_else() {
        let vnc = fake_vnc(b"RFB 003.008\n", &[2]).await;
        let url = windows_server(
            &format!("desktop_view = true\ndesktop_password = \"{PASSWORD}\""),
            vnc,
        )
        .await;
        let off = windows_server("", vnc).await;
        let dir = temp_dir("desktop");
        std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [{"name": "win 1", "url": url, "token": token()},
                               {"name": "off", "url": off, "token": token()}]})
            .to_string(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let shost = listener.local_addr().unwrap().to_string();
        let name = parse_screen_url(&format!("http://{shost}/")).unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), name).unwrap();
        let app = screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let session = admin(&web).await;

        // A client's link, with every permission, and no session: never.
        let can = json!({"logs": true, "screen": true, "control": true, "cancel": true});
        let (_, _, made, _) = call(
            &web,
            Call::post(
                "/api/web/shares",
                json!({"server": "win 1", "label": "Client A", "can": can}),
            )
            .cookie(&session),
        )
        .await;
        let share = made["share"]["id"].as_str().unwrap().to_string();
        let (_, headers, ..) = call(&web, Call::get(made["path"].as_str().unwrap())).await;
        let view = cookie_from(&headers);
        let form = json!({"name": "win 1", "control": true});
        for request in [
            Call::post("/api/desktop", form.clone()),
            Call::post("/api/desktop", form.clone()).cookie(&view),
        ] {
            assert_eq!(call(&web, request).await.0, StatusCode::UNAUTHORIZED);
        }
        let grant = |who| Grant {
            who,
            server: "win 1".into(),
            shown: Shown::Desktop,
            identity: web.monitor.server_identity("win 1").unwrap(),
            control: false,
        };
        let now = crate::status::now_unix();
        assert!(!web.grant_ok(&grant(Who::Link(share)), now));
        assert!(!web.grant_ok(&grant(Who::Watch("any".into())), now));

        // One that is off says so, with the next step.
        let (status, _, answer, _) = call(
            &web,
            Call::post("/api/desktop", json!({"name": "off"})).cookie(&session),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(answer["code"], crate::desktop::VIEW_OFF, "{answer}");
        assert!(answer["hint"].as_str().unwrap().contains("DESKTOP"));

        let open = |control: bool| {
            let (web, session, shost) = (web.clone(), session.clone(), shost.clone());
            async move {
                let (status, _, made, _) = call(
                    &web,
                    Call::post("/api/desktop", json!({"name": "win 1", "control": control}))
                        .cookie(&session),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{made}");
                let url = made["url"].as_str().unwrap().to_string();
                let path = url.strip_prefix(&format!("http://{shost}")).unwrap();
                let (head, _) = raw(
                    &shost,
                    &format!("GET {path} HTTP/1.1\r\nHost: {shost}\r\nConnection: close\r\n\r\n"),
                )
                .await;
                assert!(head.starts_with("HTTP/1.1 303"), "{head}");
                let cookie = header_of(&head, "set-cookie").unwrap();
                let cookie = cookie.split(';').next().unwrap().to_string();
                (header_of(&head, "location").unwrap().to_string(), cookie)
            }
        };
        let (page, cookie) = open(false).await;
        assert!(
            page.ends_with("/desktop.html?name=win+1&view_only=1"),
            "{page}"
        );
        let id = page.split('/').nth(2).unwrap().to_string();
        let get = |path: String, cookie: String| {
            let shost = shost.clone();
            async move {
                raw(
                    &shost,
                    &format!("GET {path} HTTP/1.1\r\nHost: {shost}\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n"),
                )
                .await
                .0
            }
        };
        // Our page and noVNC's files, for this browser only; nothing else.
        for (path, want) in [
            (page.clone(), "200"),
            (format!("/x/{id}/desktop.js"), "200"),
            (format!("/x/{id}/novnc/core/rfb.js"), "200"),
            (format!("/x/{id}/novnc/LICENSE.txt"), "404"),
            (format!("/x/{id}/vnc.html"), "404"),
            ("/ui/core.js".to_string(), "200"),
            ("/api/state".to_string(), "404"),
        ] {
            let head = get(path.clone(), cookie.clone()).await;
            assert!(
                head.starts_with(&format!("HTTP/1.1 {want}")),
                "{path}: {head}"
            );
            if path.starts_with("/x/") && want == "200" {
                let policy = header_of(&head, "content-security-policy").unwrap();
                assert!(policy.contains("script-src 'self'"), "{policy}");
                let other = get(path, "__Host-sar_screen=00".into()).await;
                assert!(other.starts_with("HTTP/1.1 404"), "{other}");
            }
        }

        let upgrade = |id: &str, cookie: &str| {
            format!(
                "GET /x/{id}/websockify HTTP/1.1\r\nHost: {shost}\r\nOrigin: http://{shost}\r\n\
                 Cookie: {cookie}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Key: a2V5\r\nSec-WebSocket-Version: 13\r\n\r\n"
            )
        };
        // Watching: the keyboard never reaches the machine. Its VNC server
        // sends back what it got.
        let sent = |parts: &[&[u8]]| {
            let mut out = browser(0x2, b"RFB 003.008\n");
            out.extend(browser(0x2, &[1]));
            out.extend(browser(0x2, &parts.concat()));
            out
        };
        let greeting = [
            from_server(&[1, 1]),
            from_server(&[0; 4]),
            from_server(crate::desktop::tests::INIT),
        ]
        .concat();
        // `ClientInit`, a key, a request for pictures.
        let parts: [&[u8]; 3] = [&[1], &KEY, &UPDATE];
        let got_back = |mut socket: tokio::net::TcpStream, want: Vec<u8>| {
            let greeting = greeting.clone();
            async move {
                let mut first = vec![0; greeting.len()];
                socket.read_exact(&mut first).await.unwrap();
                assert_eq!(first, greeting);
                let mut back = Vec::new();
                while back.len() < want.len() {
                    let mut head = [0u8; 2];
                    socket.read_exact(&mut head).await.unwrap();
                    let mut payload = vec![0; usize::from(head[1])];
                    socket.read_exact(&mut payload).await.unwrap();
                    back.extend(payload);
                }
                assert_eq!(back, want);
                socket
            }
        };
        let (head, mut socket) = raw(&shost, &upgrade(&id, &cookie)).await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        socket.write_all(&sent(&parts)).await.unwrap();
        let mut socket = got_back(socket, UPDATE.to_vec()).await;
        // On the page's list while it is open; closed there, it ends and its
        // page is gone. The administrator's only.
        let (_, _, state, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
        let listed = &state["desktops"][0];
        assert_eq!(listed["server"], "win 1");
        assert_eq!(listed["control"], false);
        assert!(!state["desktops"].to_string().contains(&id));
        let form = json!({"id": listed["id"]});
        for (cookie, want) in [
            (&view, StatusCode::UNAUTHORIZED),
            (&session, StatusCode::OK),
            (&session, StatusCode::NOT_FOUND),
        ] {
            let close = Call::post("/api/desktop/close", form.clone()).cookie(cookie);
            assert_eq!(call(&web, close).await.0, want);
            if want == StatusCode::OK {
                let mut end = Vec::new();
                tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut end))
                    .await
                    .unwrap()
                    .ok();
            }
        }
        assert!(get(page, cookie).await.starts_with("HTTP/1.1 404"));
        let (_, _, state, _) = call(&web, Call::get("/api/state").cookie(&session)).await;
        assert_eq!(state["desktops"], json!([]));

        // In control, it does.
        let (page, cookie) = open(true).await;
        assert!(!page.contains("view_only"), "{page}");
        let id = page.split('/').nth(2).unwrap().to_string();
        let (head, mut socket) = raw(&shost, &upgrade(&id, &cookie)).await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        socket.write_all(&sent(&parts)).await.unwrap();
        let mut socket = got_back(socket, parts[1..].concat()).await;

        // Signed out, it closes, and its page is gone.
        let (status, ..) = call(
            &web,
            Call::post("/api/web/logout", json!({})).cookie(&session),
        )
        .await;
        assert!(status.is_success() || status.is_redirection(), "{status}");
        let mut end = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut end))
            .await
            .unwrap()
            .ok();
        assert!(get(page, cookie).await.starts_with("HTTP/1.1 404"));

        let log = std::fs::read_to_string(dir.join(ACCESS_FILE)).unwrap();
        assert!(log.contains("screen_opened:win 1/desktop:watch"), "{log}");
        assert!(log.contains("screen_opened:win 1/desktop:control"), "{log}");
        assert!(log.contains("screen_closed:win 1/desktop:watch"), "{log}");
        assert!(log.contains("screen_closed:win 1/desktop:control"), "{log}");
        assert!(!log.contains(PASSWORD) && !log.contains(token()));
    }

    #[tokio::test]
    async fn another_server_under_the_same_name_closes_its_desktop() {
        let dir = temp_dir("desktop-bound");
        std::fs::write(
            dir.join("monitor.json"),
            json!({"servers": [{"name": "win", "url": "http://127.0.0.1:1", "token": token()}]})
                .to_string(),
        )
        .unwrap();
        let name = parse_screen_url("https://screen.example.com").unwrap();
        let monitor = Monitor::open(&dir, None).unwrap();
        let web = Web::open(monitor, &dir, parse_trust("private").unwrap(), name).unwrap();
        let session = admin(&web).await;
        let key = sha256_hex(session.split_once('=').unwrap().1);
        let grant = Grant {
            who: Who::Admin(key),
            server: "win".into(),
            shown: Shown::Desktop,
            identity: web.monitor.server_identity("win").unwrap(),
            control: true,
        };
        let now = crate::status::now_unix();
        assert!(web.grant_ok(&grant, now));
        let other = Grant {
            identity: "another server's".into(),
            ..grant.clone()
        };
        assert!(!web.grant_ok(&other, now));
        let gone = Grant {
            server: "gone".into(),
            ..grant
        };
        assert!(!web.grant_ok(&gone, now));
    }
}
