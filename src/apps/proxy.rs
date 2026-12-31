//! The way to a micro app: what is asked under `/v1/apps/{name}/http/` goes
//! to its container, HTTP and WebSocket, and its answer back as it comes.
//! The web panel is who asks, for a visitor of the shared address; what the
//! app must know of the visitor comes in headers of our own, since the
//! request's `Authorization` is this server's token, and it stays here.

use super::{conflict, find, Failed, NOT_RUNNING, TOO_LARGE};
use crate::launcher::Launcher;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use hyper_util::rt::TokioIo;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

/// What the visitor sent as `Authorization`, when it is the app's to read.
pub(crate) const AUTHORIZATION: &str = "x-shur-authorization";
/// The visitor's address.
pub(crate) const FOR: &str = "x-shur-for";
/// The name the visitor asked for.
pub(crate) const HOST: &str = "x-shur-host";

/// On what the app itself said, so that who asks tells it from a refusal of
/// this server. On a request of the panel's, the app it is for ([`strays`]).
pub(crate) const FROM_APP: &str = "x-shur-app";

/// Whether a visitor's path has a segment that climbs (`..`), written as it
/// is or percent-encoded, any number of times. The path goes after one of
/// ours, with a server's token: a proxy on the way that resolves `..`
/// (Cloudflare does) would turn it into another route of the server.
pub(crate) fn climbs(path: &str) -> bool {
    let mut now = path.to_string();
    for _ in 0..8 {
        let climbing = |part: &str| matches!(part.split(';').next(), Some("." | ".."));
        if now.split(['/', '\\']).any(climbing) {
            return true;
        }
        let next = percent_encoding::percent_decode_str(&now)
            .decode_utf8_lossy()
            .into_owned();
        if next == now {
            return false;
        }
        now = next;
    }
    // Encoded this many times it is nobody's file name.
    true
}

/// Whether what the panel sent for an app came to another route: something
/// on the way changed its path. Refused whatever it asks ([`climbs`]).
pub(crate) fn strays(headers: &axum::http::HeaderMap, path: &str) -> bool {
    let Some(name) = headers.get(FROM_APP) else {
        return false;
    };
    let rest = name.to_str().ok().and_then(|name| {
        let path = path.strip_prefix("/v1/apps/")?;
        path.strip_prefix(name)?.strip_prefix("/http")
    });
    !rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

const CONNECT: Duration = Duration::from_secs(3);
/// A conversion takes its time; Cloudflare gives up before this.
pub(crate) const ANSWER: Duration = Duration::from_secs(300);

pub(super) async fn connect(address: SocketAddr) -> Option<TcpStream> {
    let stream = tokio::time::timeout(CONNECT, TcpStream::connect(address));
    stream.await.ok()?.ok()
}

/// Whether HTTP is spoken there: any answer will do.
pub(super) async fn answers(address: SocketAddr) -> bool {
    let Some(stream) = connect(address).await else {
        return false;
    };
    let request = Request::builder()
        .uri("/")
        .header(header::HOST, address.to_string())
        .header(header::CONNECTION, "close")
        // Its log may show it: who asks each few minutes has a name there.
        .header(header::USER_AGENT, "shutup-and-run")
        .body(Body::empty())
        .expect("a fixed request");
    let asked = send(stream, request, Duration::from_secs(10));
    asked.await.is_ok()
}

/// By app, what was asked of it and is not over: since when each.
pub(super) type Asked = Arc<Mutex<HashMap<String, HashMap<u64, i64>>>>;

/// One of [`Asked`], for as long as its connection lasts.
struct Asking {
    asked: Asked,
    name: String,
    id: u64,
}

impl Asking {
    fn new(asked: &Asked, name: &str, now: i64) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut all = asked.lock().expect("apps");
        all.entry(name.to_string()).or_default().insert(id, now);
        Self {
            asked: asked.clone(),
            name: name.to_string(),
            id,
        }
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        let mut all = self.asked.lock().expect("apps");
        if let Some(of_it) = all.get_mut(&self.name) {
            of_it.remove(&self.id);
            if of_it.is_empty() {
                all.remove(&self.name);
            }
        }
    }
}

/// On an answer that is this service's: the app gave none.
#[derive(Clone)]
struct Unheard(StatusCode);

/// A connection, and what is held for as long as anything goes through it:
/// an answer that is still being read included.
pub(crate) struct Holding<S, T> {
    pub(crate) stream: S,
    pub(crate) _held: T,
}

impl<S: AsyncRead + Unpin, T: Unpin> AsyncRead for Holding<S, T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        to: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, to)
    }
}

impl<S: AsyncWrite + Unpin, T: Unpin> AsyncWrite for Holding<S, T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        from: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, from)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Headers that are of one connection, never passed on.
fn of_the_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse().ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

/// Sends one request on a connection of its own and joins the two sides
/// when it becomes a WebSocket. The headers of the hop are not passed on.
pub(crate) async fn pass<S>(stream: S, mut request: Request) -> Response
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let upgrade = crate::screen::is_websocket(request.headers());
    of_the_hop(request.headers_mut());
    let mut visitor = None;
    if upgrade {
        let headers = request.headers_mut();
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        visitor = Some(hyper::upgrade::on(&mut request));
    }
    let mut answer = match send(stream, request, ANSWER).await {
        Ok(answer) => answer,
        Err(status) => {
            let mut answer = status.into_response();
            answer.extensions_mut().insert(Unheard(status));
            return answer;
        }
    };
    let joined = answer.status() == StatusCode::SWITCHING_PROTOCOLS;
    of_the_hop(answer.headers_mut());
    if let (true, Some(visitor)) = (joined, visitor) {
        let app = hyper::upgrade::on(&mut answer);
        let headers = answer.headers_mut();
        headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        tokio::spawn(async move {
            if let (Ok(visitor), Ok(app)) = (visitor.await, app.await) {
                let (mut visitor, mut app) = (TokioIo::new(visitor), TokioIo::new(app));
                let _ = tokio::io::copy_bidirectional(&mut visitor, &mut app).await;
            }
        });
    }
    answer
}

/// The answer's head within `limit`; its body comes as it is read.
async fn send<S>(stream: S, request: Request, limit: Duration) -> Result<Response, StatusCode>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let asked = async {
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        sender.send_request(request).await
    };
    match tokio::time::timeout(limit, asked).await {
        Ok(Ok(answer)) => Ok(answer.map(Body::new)),
        Ok(Err(_)) => Err(StatusCode::BAD_GATEWAY),
        Err(_) => Err(StatusCode::GATEWAY_TIMEOUT),
    }
}

/// The request as the app gets it: its own path, and who asks.
fn for_app(name: &str, address: SocketAddr, request: &mut Request) -> Result<(), Failed> {
    let prefix = format!("/v1/apps/{name}/http");
    let uri = request.uri();
    let path = uri.path().strip_prefix(&prefix).unwrap_or("/");
    let path = if path.is_empty() { "/" } else { path };
    let target = match uri.query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_string(),
    };
    *request.uri_mut() = target
        .parse()
        .map_err(|_| super::invalid("not an address of an app"))?;
    let headers = request.headers_mut();
    // This server's token, first of all.
    headers.remove(header::AUTHORIZATION);
    let theirs = headers.remove(AUTHORIZATION);
    let from = headers.remove(FOR);
    let host = headers.remove(HOST);
    headers.remove(FROM_APP);
    for forged in [
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-forwarded-prefix",
        "x-real-ip",
        "forwarded",
        "x-request-id",
    ] {
        headers.remove(forged);
    }
    if let Some(value) = theirs {
        headers.insert(header::AUTHORIZATION, value);
    }
    if let Some(from) = from {
        headers.insert("x-forwarded-for", from);
    }
    if let Some(host) = host {
        // Whoever has a name for it has TLS in front: the panel's rule.
        headers.insert(header::HOST, host.clone());
        headers.insert("x-forwarded-host", host);
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        if let Ok(prefix) = HeaderValue::from_str(&format!("/{name}")) {
            headers.insert("x-forwarded-prefix", prefix);
        }
    } else if let Ok(host) = HeaderValue::from_str(&address.to_string()) {
        headers.insert(header::HOST, host);
    }
    Ok(())
}

pub(super) async fn serve(
    State(launcher): State<Arc<Launcher>>,
    request: Request,
) -> Result<Response, Failed> {
    // The raw path: a name has nothing to decode.
    let name = request
        .uri()
        .path()
        .split('/')
        .nth(3)
        .unwrap_or_default()
        .to_string();
    let app = find(&launcher, &name)?;
    let gone = || conflict(NOT_RUNNING, format!("{name} does not answer now"));
    if !app.on {
        return Err(gone());
    }
    let most = app.spec.upload_max_bytes;
    let length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    if length.is_some_and(|length| length > most) {
        return Err(Failed(
            StatusCode::PAYLOAD_TOO_LARGE,
            TOO_LARGE,
            format!("{} is the most sent to it", crate::resources::human(most)),
        ));
    }
    let mut address = launcher.app_address(&app).await.ok_or_else(gone)?;
    let stream = match connect(address).await {
        Some(stream) => stream,
        // Started again meanwhile, at another address.
        None => {
            launcher.look_at(&app).await;
            address = launcher.apps.look(&name).address.ok_or_else(gone)?;
            connect(address).await.ok_or_else(gone)?
        }
    };
    let mut request = request;
    for_app(&name, address, &mut request)?;
    let socket = crate::screen::is_websocket(request.headers());
    if length.is_none() && !socket {
        let limited = |body| Body::new(http_body_util::Limited::new(body, most as usize));
        request = request.map(limited);
    }
    // A WebSocket stays open when its app hangs: it says nothing of it.
    let held = (!socket).then(|| Asking::new(&launcher.apps.asked, &name, launcher.now()));
    let stream = Holding {
        stream,
        _held: held,
    };
    let mut answer = pass(stream, request).await;
    match answer.extensions().get::<Unheard>() {
        None => launcher.apps.heard(&name, true, launcher.now()),
        Some(Unheard(StatusCode::GATEWAY_TIMEOUT)) => {
            launcher.apps.heard(&name, false, launcher.now());
        }
        // It closed on this one: it is not hung.
        Some(_) => {}
    }
    answer
        .headers_mut()
        .insert(FROM_APP, HeaderValue::from_static("1"));
    Ok(answer)
}
