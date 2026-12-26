//! The screen of a running job: a reverse proxy, HTTP and its WebSocket, to
//! noVNC on port 6080 of that job's container. Off unless `screen_view` is
//! on (a server's default, 0.2.49).
//!
//! The destination is never chosen by whoever calls: the job id picks a job
//! of this machine's history that is running, and Docker says where its
//! container is (`Launcher::screen_address`). One port, one container,
//! while it runs. Two doors reach it:
//!
//! - The local page's links, on a listener of its own on 127.0.0.1
//!   (`serve_local`), never the page's port: noVNC's page comes from the
//!   container, and on the page's origin its script could post to the page
//!   (an authorization, a pause). Behind the page's gate (a loopback peer
//!   naming a loopback host); a WebSocket also needs that listener's own
//!   `Origin`. `View screen` opens it view only, `Control` with the mouse
//!   and the keyboard: the person at the machine runs it.
//! - `GET /v1/jobs/{id}/screen/...` with the bearer token (0.2.49), for the
//!   owner's monitor, which takes control of one job at a time from the
//!   owner's PC.

use crate::launcher::Launcher;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::get;
use axum::Router;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// How long a connection to the container may take.
const CONNECT: Duration = Duration::from_secs(3);
/// The page's link is shown when the container answers within this.
const PROBE: Duration = Duration::from_millis(300);
/// noVNC's files are a few hundred KiB; nothing bigger is passed on.
pub(crate) const MAX_FILE: usize = 8 * 1024 * 1024;
/// The upstream's answer to a WebSocket upgrade, headers only.
const MAX_HEAD: usize = 16 * 1024;

/// `GET /v1/jobs/{id}/screen` with `screen_view` off.
pub const VIEW_OFF: &str = "SCREEN_VIEW_OFF";
/// The job is not running, or nothing answers on its port 6080.
pub const NOT_AVAILABLE: &str = "SCREEN_NOT_AVAILABLE";

/// The port of the screen's own listener on 127.0.0.1, once it listens.
static LOCAL_PORT: OnceLock<u16> = OnceLock::new();

pub fn local_port() -> Option<u16> {
    LOCAL_PORT.get().copied()
}

/// The screen's own listener, on 127.0.0.1 and a port the system gives:
/// an origin apart from the page's. Its port is in the page's links.
pub async fn serve_local(launcher: Arc<Launcher>) -> std::io::Result<u16> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let _ = LOCAL_PORT.set(port);
    let app = local_router(launcher).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::warn!(error = %err, "the screen's listener stopped");
        }
    });
    Ok(port)
}

/// What the screen's listener answers: the screens, nothing else.
pub fn local_router(launcher: Arc<Launcher>) -> Router {
    Router::new()
        .route("/local/screen/{id}", get(open))
        .route("/local/screen/{id}/{*rest}", get(local_proxy))
        .layer(axum::middleware::from_fn(crate::status::local_only))
        .with_state(launcher)
}

/// The API's two routes, behind the token like the rest of it.
pub(crate) fn api_routes() -> Router<Arc<Launcher>> {
    Router::new()
        .route("/v1/jobs/{id}/screen", get(api_probe))
        .route("/v1/jobs/{id}/screen/{*rest}", get(api_proxy))
}

/// The page's link to a job's screen: on the screen's listener, view only
/// or with control. None while that listener is not up.
pub(crate) fn link(id: &str, control: bool) -> Option<String> {
    let port = local_port()?;
    let control = if control { "?control=1" } else { "" };
    Some(format!(
        "http://127.0.0.1:{port}/local/screen/{id}{control}"
    ))
}

/// Where a link goes: noVNC's own page, connected, scaled to the window,
/// view only unless asked for control. The WebSocket path is this proxy's.
/// noVNC 1.5 and later resolve `path` against the page
/// (`/local/screen/ID/`), older ones against the root; the dot segments
/// land on the same place in both.
pub(crate) fn viewer(id: &str, control: bool) -> String {
    let view_only = if control { "" } else { "&view_only=1" };
    format!(
        "/local/screen/{id}/vnc.html?path=../../../local/screen/{id}/websockify&autoconnect=1{view_only}&resize=scale"
    )
}

async fn open(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    match launcher.screen_address(&id).await {
        Some(_) => Redirect::to(&viewer(&id, query.get("control").is_some_and(|v| v == "1")))
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn local_proxy(
    State(launcher): State<Arc<Launcher>>,
    Path((id, _rest)): Path<(String, String)>,
    request: Request<Body>,
) -> Response {
    let Some(address) = launcher.screen_address(&id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if is_websocket(request.headers()) && !crate::status::same_origin(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    forward(
        address,
        &format!("/local/screen/{id}"),
        request,
        &id,
        "the local page",
    )
    .await
}

fn refusal(code: &'static str, error: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": error, "code": code})),
    )
        .into_response()
}

/// Where the API reaches a job's screen, or the code and words of its
/// refusal.
async fn api_address(
    launcher: &Launcher,
    id: &str,
) -> Result<SocketAddr, (&'static str, &'static str)> {
    if !launcher.settings().screen_view {
        return Err((VIEW_OFF, "screen view is off on this machine"));
    }
    launcher
        .screen_address(id)
        .await
        .ok_or((NOT_AVAILABLE, "no screen: the job is not running here"))
}

/// `GET /v1/jobs/{id}/screen`: whether its noVNC answers now.
async fn api_probe(State(launcher): State<Arc<Launcher>>, Path(id): Path<String>) -> Response {
    let address = match api_address(&launcher, &id).await {
        Ok(address) => address,
        Err((code, error)) => return refusal(code, error),
    };
    match tokio::time::timeout(CONNECT, TcpStream::connect(address)).await {
        Ok(Ok(_)) => Json(json!({"id": id, "screen": "ready"})).into_response(),
        _ => refusal(
            NOT_AVAILABLE,
            "no screen: nothing answers on port 6080 of the job's container",
        ),
    }
}

async fn api_proxy(
    State(launcher): State<Arc<Launcher>>,
    Path((id, _rest)): Path<(String, String)>,
    request: Request<Body>,
) -> Response {
    match api_address(&launcher, &id).await {
        Ok(address) => {
            forward(
                address,
                &format!("/v1/jobs/{id}/screen"),
                request,
                &id,
                "the API",
            )
            .await
        }
        Err((code, error)) => refusal(code, error),
    }
}

/// The request as it came, less `prefix`, to the container: a file, or the
/// WebSocket joined.
async fn forward(
    address: SocketAddr,
    prefix: &str,
    request: Request<Body>,
    id: &str,
    via: &str,
) -> Response {
    // The raw path, still percent-encoded: what follows the job's prefix
    // goes to the container as it came, and cannot hold a line break.
    let uri = request.uri();
    let path = uri.path().strip_prefix(prefix).unwrap_or("/");
    let path = if path.is_empty() { "/" } else { path };
    let target = match uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_string(),
    };
    if is_websocket(request.headers()) {
        let Ok(Ok(upstream)) = tokio::time::timeout(CONNECT, TcpStream::connect(address)).await
        else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let response = join(
            upstream,
            &address.to_string(),
            &target,
            "",
            request,
            None,
            None,
        )
        .await;
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            tracing::info!(job = %id, via, "a job's screen was opened");
        }
        return response;
    }
    file(address, &target).await
}

pub(crate) fn is_websocket(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// One file of noVNC, fetched from the container.
async fn file(address: SocketAddr, target: &str) -> Response {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT)
        .timeout(Duration::from_secs(30))
        .build()
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    match client.get(format!("http://{address}{target}")).send().await {
        Ok(answer) => passed_on(answer).await,
        Err(_) => StatusCode::BAD_GATEWAY.into_response(),
    }
}

/// An answer of the upstream as the browser gets it: its status, its type
/// and at most `MAX_FILE` of its body, never cached.
pub(crate) async fn passed_on(mut answer: reqwest::Response) -> Response {
    let mut body = Vec::new();
    loop {
        match answer.chunk().await {
            Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_FILE => {
                body.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return StatusCode::BAD_GATEWAY.into_response(),
        }
    }
    let status = StatusCode::from_u16(answer.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = (status, body).into_response();
    if let Some(kind) = answer.headers().get(reqwest::header::CONTENT_TYPE) {
        if let Ok(kind) = HeaderValue::from_bytes(kind.as_bytes()) {
            response.headers_mut().insert(header::CONTENT_TYPE, kind);
        }
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// What ends a joined screen early: the monitor took another job's, or a
/// web panel's link lost the right to it.
pub(crate) type Until = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// The upgrade is asked of `upstream` first, as `GET target` to `host`
/// with `extra` header lines (the monitor's token). When it agrees, the
/// browser gets the same 101 and the two streams are joined, byte for
/// byte, until either side closes, or `until` ends. With `view_only`, the
/// browser's half goes through it (`crate::viewonly`): pictures only.
pub(crate) async fn join<S>(
    mut upstream: S,
    host: &str,
    target: &str,
    extra: &str,
    request: Request<Body>,
    until: Option<Until>,
    view_only: Option<crate::viewonly::ViewOnly>,
) -> Response
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut head = format!(
        "GET {target} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{extra}"
    );
    for name in [
        "sec-websocket-key",
        "sec-websocket-version",
        "sec-websocket-protocol",
    ] {
        if let Some(value) = request.headers().get(name).and_then(|v| v.to_str().ok()) {
            head += &format!("{name}: {value}\r\n");
        }
    }
    head += "\r\n";
    if upstream.write_all(head.as_bytes()).await.is_err() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Ok(Some((answer, early))) =
        tokio::time::timeout(Duration::from_secs(10), read_head(&mut upstream)).await
    else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let mut lines = answer.split("\r\n");
    let switching = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .is_some_and(|code| code == "101");
    if !switching {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let mut response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade");
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            if name == "sec-websocket-accept" || name == "sec-websocket-protocol" {
                response = response.header(name, value.trim());
            }
        }
    }
    let Ok(response) = response.body(Body::empty()) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    tokio::spawn(async move {
        let Ok(upgraded) = hyper::upgrade::on(request).await else {
            return;
        };
        let mut browser = hyper_util::rt::TokioIo::new(upgraded);
        // What the upstream sent right after its 101 (a VNC server speaks
        // first) belongs to the browser.
        if !early.is_empty() && browser.write_all(&early).await.is_err() {
            return;
        }
        let joined = async move {
            let Some(mut filter) = view_only else {
                let _ = tokio::io::copy_bidirectional(&mut browser, &mut upstream).await;
                return;
            };
            let (mut from_browser, mut to_browser) = tokio::io::split(browser);
            let (mut from_upstream, mut to_upstream) = tokio::io::split(upstream);
            let down = tokio::io::copy(&mut from_upstream, &mut to_browser);
            let up = async {
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    let read = from_browser.read(&mut chunk).await?;
                    if read == 0 {
                        return Ok::<(), std::io::Error>(());
                    }
                    let Ok(pass) = filter.feed(&chunk[..read]) else {
                        return Ok(());
                    };
                    if !pass.is_empty() {
                        to_upstream.write_all(&pass).await?;
                    }
                }
            };
            tokio::select! {
                _ = down => {}
                _ = up => {}
            }
        };
        match until {
            Some(until) => {
                tokio::select! {
                    _ = joined => {}
                    _ = until => {}
                }
            }
            None => joined.await,
        }
    });
    response
}

/// The answer's head, and the bytes read past it.
pub(crate) async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> Option<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let early = buffer.split_off(end + 4);
            return Some((String::from_utf8_lossy(&buffer).into_owned(), early));
        }
        if buffer.len() > MAX_HEAD {
            return None;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

/// The jobs among `ids` whose screen the page can show now: `screen_view`
/// is on, the job runs, and its container answers on the port.
pub(crate) async fn available(launcher: &Launcher, ids: Vec<String>) -> HashSet<String> {
    if !launcher.settings().screen_view || local_port().is_none() {
        return HashSet::new();
    }
    let probes = ids.into_iter().map(|id| async move {
        let address = launcher.screen_address(&id).await?;
        let answered = tokio::time::timeout(PROBE, TcpStream::connect(address)).await;
        matches!(answered, Ok(Ok(_))).then_some(id)
    });
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .flatten()
        .collect()
}
