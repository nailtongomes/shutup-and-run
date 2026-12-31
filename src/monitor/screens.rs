//! A job's screen, one at a time, with the mouse and the keyboard.

use super::*;

/// What a screen shows: a running job's, or a Windows server's own desktop
/// (`src/desktop.rs`, 0.3.12).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shown {
    Job(String),
    Desktop,
}

impl Shown {
    /// Its route on the server; `None` for what is not a job's id.
    fn route(&self) -> Option<String> {
        match self {
            Shown::Job(id) => job_id_ok(id).then(|| format!("/v1/jobs/{id}/screen")),
            Shown::Desktop => Some("/v1/desktop".to_string()),
        }
    }
}

/// A desktop's WebSocket open now, for the page to list and to close.
#[derive(Clone, Serialize)]
pub(crate) struct OpenDesktop {
    /// Its number, in memory only: never the screen's own id.
    pub id: u64,
    pub server: String,
    pub control: bool,
    pub since: i64,
}

/// Why a desktop does not open, of `/health`'s `desktop_state`: one of the
/// codes this knows, never another text of a server's.
pub(crate) fn desktop_code(state: &Value) -> Option<&'static str> {
    [
        crate::desktop::NOT_AVAILABLE,
        crate::desktop::PASSWORD_REFUSED,
        crate::desktop::NO_SESSION,
    ]
    .into_iter()
    .find(|code| state.as_str() == Some(code))
}

impl Monitor {
    /// Whether the job's screen answers now (`GET /v1/jobs/{id}/screen`,
    /// 0.2.49), or the desktop (`GET /v1/desktop`), or the answer for the
    /// page: the server's code and its hint.
    pub(crate) async fn probe_screen(
        &self,
        name: &str,
        shown: &Shown,
    ) -> Result<(), Box<Response>> {
        let Some(path) = shown.route() else {
            return Err(Box::new(refused(StatusCode::BAD_REQUEST, "not a job id")));
        };
        let Some(server) = self.server(name) else {
            return Err(Box::new(refused(
                StatusCode::NOT_FOUND,
                format!("no server named {name:?}"),
            )));
        };
        if let Some(answer) = self.stopped(&server.name) {
            return Err(Box::new(answer));
        }
        let seen = Arc::new(Mutex::new(None));
        let client = match client(&server.url, &server.fingerprint, seen.clone()) {
            Ok(client) => client,
            Err(e) => return Err(Box::new(refused(StatusCode::BAD_GATEWAY, e))),
        };
        let failed = |code: &'static str, detail: String| {
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "code": code,
                    "hint": crate::hints::hint(code),
                    "error": detail,
                })),
            )
                .into_response()
        };
        let (status, _, body) =
            match send(&client, &server, reqwest::Method::GET, &path, None, &seen).await {
                Ok(answer) => answer,
                Err(Fail::Stop(code, detail)) | Err(Fail::Keep(code, detail)) => {
                    return Err(Box::new(failed(code, detail)))
                }
            };
        match status {
            200 => Ok(()),
            401 | 403 => {
                let code = if status == 401 {
                    TOKEN_REJECTED
                } else {
                    BANNED
                };
                self.mark(&server.name, code, format!("{path}: {status}"));
                Err(Box::new(failed(code, format!("{path}: {status}"))))
            }
            _ => {
                let answer = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                let known: &[&'static str] = match shown {
                    Shown::Job(_) => &[crate::screen::VIEW_OFF, crate::screen::NOT_AVAILABLE],
                    Shown::Desktop => &[
                        crate::desktop::VIEW_OFF,
                        crate::desktop::PASSWORD_REFUSED,
                        crate::desktop::NO_SESSION,
                        crate::desktop::NOT_AVAILABLE,
                    ],
                };
                let code = known
                    .iter()
                    .find(|c| answer["code"].as_str() == Some(c))
                    .unwrap_or(&known[known.len() - 1]);
                let detail = match answer["error"].as_str() {
                    Some(error) => error.to_string(),
                    // No code: a server before 0.2.49, without the route.
                    None => format!("{path}: {status}"),
                };
                Err(Box::new(failed(code, detail)))
            }
        }
    }

    /// One request of a job's screen, `path` and its query being that path
    /// of `/v1/jobs/{id}/screen` (or of `/v1/desktop`, whose only one is its
    /// WebSocket) on the server named `name`, with the token,
    /// over the pinned certificate: a file of noVNC, or its WebSocket
    /// joined until `until` ends, through `view_only` when given. Whoever
    /// calls has checked who may, and the WebSocket's `Origin`.
    pub(crate) async fn screen_request(
        &self,
        name: &str,
        shown: &Shown,
        path: &str,
        request: Request,
        until: Option<crate::screen::Until>,
        view_only: Option<crate::viewonly::ViewOnly>,
    ) -> Response {
        let Some(server) = self.server(name) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let route = shown.route();
        let (None, Some(route)) = (self.stopped(&server.name), route) else {
            return StatusCode::FORBIDDEN.into_response();
        };
        // The URL library resolves `..` and `%2e%2e`: a script of the job's
        // own page could climb out of `/v1/jobs/{id}/screen` to the
        // server's other routes, with this monitor's token.
        let lower = path.to_ascii_lowercase();
        if ["..", "%2e", "\\", "%5c"]
            .iter()
            .any(|bad| lower.contains(bad))
            || !path.starts_with('/')
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        let target = match request.uri().query() {
            Some(query) => format!("{route}{path}?{query}"),
            None => format!("{route}{path}"),
        };
        if crate::screen::is_websocket(request.headers()) {
            let Some((stream, address)) = dial(&server).await else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            // Through a relay, the server's route comes first.
            let target = format!("{}{target}", route_of(&server.url).unwrap_or_default());
            let token = format!("Authorization: Bearer {}\r\n", server.token);
            return crate::screen::join(
                stream, &address, &target, &token, request, until, view_only,
            )
            .await;
        }
        let seen = Arc::new(Mutex::new(None));
        let Ok(client) = client(&server.url, &server.fingerprint, seen) else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let answer = client
            .get(format!("{}{target}", server.url))
            .bearer_auth(&server.token)
            .send()
            .await;
        match answer {
            Ok(answer) if matches!(answer.status().as_u16(), 401 | 403) => {
                let status = answer.status().as_u16();
                let code = if status == 401 {
                    TOKEN_REJECTED
                } else {
                    BANNED
                };
                self.mark(&server.name, code, format!("{target}: {status}"));
                StatusCode::FORBIDDEN.into_response()
            }
            Ok(answer) => crate::screen::passed_on(answer).await,
            Err(_) => StatusCode::BAD_GATEWAY.into_response(),
        }
    }

    /// What a screen shows now, once (0.4.5, `crate::rfb`): whoever calls
    /// has checked who may, and that it answers (`probe_screen`).
    pub(crate) async fn picture(
        &self,
        name: &str,
        shown: &Shown,
    ) -> Result<crate::rfb::Picture, &'static str> {
        let (Some(server), Some(route)) = (self.server(name), shown.route()) else {
            return Err("the server is gone");
        };
        if self.stopped(&server.name).is_some() {
            return Err("the monitor stopped asking this server");
        }
        let (stream, address) = dial(&server).await.ok_or("the server does not answer")?;
        let target = format!(
            "{}{route}/websockify",
            route_of(&server.url).unwrap_or_default()
        );
        let token = format!("Authorization: Bearer {}\r\n", server.token);
        crate::rfb::picture(stream, &address, &target, &token).await
    }
}

impl Monitor {
    /// A connection to the server of that name, for a request written here,
    /// with its address and its token (a micro app's visitor, 1.5.0). None:
    /// it is not on the list, not reached, or not read until its token is
    /// fixed.
    pub(crate) async fn way_to(&self, name: &str) -> Option<(crate::tls::Stream, String, String)> {
        let server = self.server(name)?;
        if self.stopped(&server.name).is_some() {
            return None;
        }
        let (stream, address) = dial(&server).await?;
        Some((stream, address, server.token))
    }
}

/// A connection to a server, over its pinned certificate when it has one,
/// and the address it went to.
async fn dial(server: &Server) -> Option<(crate::tls::Stream, String)> {
    let address = address_of(&server.url).to_string();
    let pin = (!server.fingerprint.is_empty()).then_some(server.fingerprint.as_str());
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(&address))
        .await
        .ok()?
        .ok()?;
    let stream: crate::tls::Stream = if server.url.starts_with("https://") {
        crate::tls::connect(tcp, &address, pin).await.ok()?
    } else {
        Box::new(tcp)
    };
    Some((stream, address))
}

/// `POST /api/screen`: asks the server whether the job's screen answers
/// (`GET /v1/jobs/{id}/screen`, 0.2.49) and, when it does, makes it the
/// one the screen's listener shows. The page opens the address it answers.
pub(super) async fn take_screen(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<CancelForm>,
) -> Response {
    if monitor.is_web() {
        // The web panel answers `/api/screen` itself, with a screen on a
        // name of its own (`webpanel::admin_screen`); this is never reached
        // there.
        return refused(
            StatusCode::NOT_FOUND,
            "the web panel shows a screen on its own name",
        );
    }
    let Some(port) = monitor.screen_port.get().copied() else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "the screen's listener of this monitor is not up",
        );
    };
    if let Err(answer) = monitor
        .probe_screen(&form.name, &Shown::Job(form.id.clone()))
        .await
    {
        return *answer;
    }
    let Some(server) = monitor.server(&form.name) else {
        return refused(StatusCode::NOT_FOUND, "no such server");
    };
    *monitor.screen.lock().expect("screen") = Some((server.name.clone(), form.id.clone()));
    monitor.screen_turn.send_modify(|turn| *turn += 1);
    if let Some(log) = &monitor.log {
        log.raw(&format!(
            "monitor: took the screen of job {} on {}",
            form.id, server.name
        ));
    }
    Json(json!({
        "ok": true,
        "url": format!("http://127.0.0.1:{port}/vnc.html?autoconnect=1&resize=scale&path=websockify"),
    }))
    .into_response()
}

/// `POST /api/screen/close`: nothing is shown any more, and the joined
/// WebSocket ends.
pub(super) async fn close_screen(State(monitor): State<Arc<Monitor>>) -> Response {
    let had = monitor.screen.lock().expect("screen").take();
    monitor.screen_turn.send_modify(|turn| *turn += 1);
    if let (Some((name, id)), Some(log)) = (had, &monitor.log) {
        log.raw(&format!("monitor: closed the screen of job {id} on {name}"));
    }
    Json(json!({"ok": true})).into_response()
}

pub(crate) fn job_id_ok(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The screen's own listener, on 127.0.0.1 and a port the system gives: an
/// origin apart from the page's, since noVNC's page comes from the job's
/// container and, on the page's origin, its script could call `/api/*`.
pub async fn serve_screen(monitor: Arc<Monitor>) -> std::io::Result<u16> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let _ = monitor.screen_port.set(port);
    let app = screen_router(monitor).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(port)
}

pub(super) fn screen_router(monitor: Arc<Monitor>) -> Router {
    Router::new()
        .fallback(screen_proxy)
        .layer(axum::middleware::from_fn(crate::status::local_only))
        .with_state(monitor)
}

/// Every path of the screen's listener is that path of the job's screen on
/// its server, `GET /v1/jobs/{id}/screen/...`, with the token, over the
/// pinned certificate. Nothing but the job taken last.
pub(super) async fn screen_proxy(
    State(monitor): State<Arc<Monitor>>,
    request: Request,
) -> Response {
    let nothing = || {
        let text = if pt() {
            "Nenhuma tela aberta: escolha Assumir controle numa tarefa na página do monitor."
        } else {
            "No screen is open: choose Take control on a job on the monitor's page."
        };
        (StatusCode::NOT_FOUND, text).into_response()
    };
    if request.method() != axum::http::Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some((name, id)) = monitor.screen.lock().expect("screen").clone() else {
        return nothing();
    };
    if monitor.server(&name).is_none() {
        return nothing();
    }
    if crate::screen::is_websocket(request.headers())
        && !crate::status::same_origin(request.headers())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = request.uri().path().to_string();
    let mut turn = monitor.screen_turn.subscribe();
    let until: crate::screen::Until = Box::pin(async move {
        let _ = turn.changed().await;
    });
    monitor
        .screen_request(&name, &Shown::Job(id), &path, request, Some(until), None)
        .await
}
