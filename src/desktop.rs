//! The Windows desktop of a Windows server (`src/native.rs`), for the
//! owner's web panel: a WebSocket joined to a VNC server that listens on
//! this machine's loopback. Off unless `desktop_view` is on, which this
//! machine's config sets, and the panel since 1.4.0 where the config has a VNC
//! server's password already (`src/permits.rs`).
//!
//! The VNC server (TightVNC, installed by `install.ps1` when asked) draws
//! the screen and moves the mouse; this only carries it. The destination is
//! never chosen by whoever calls: 127.0.0.1 and one port, a constant. The
//! VNC password stays here: this end answers the server's challenge with
//! `desktop_password`, and offers the browser a session with none, behind
//! the API's token. Nothing of it is a job's: the desktop is the whole
//! machine's, with every program the logged-on user has open.
//!
//! - `GET /v1/desktop`: whether the VNC server answers, takes the password
//!   and has a screen to show.
//! - `GET /v1/desktop/websockify`: noVNC's WebSocket.

use crate::launcher::Launcher;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use base64::Engine;
use des::cipher::{BlockCipherEncrypt, KeyInit};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

/// Where a VNC server listens on this machine, its usual port.
pub const PORT: u16 = 5900;
/// The longest password VNC takes: it cuts the rest.
pub const PASSWORD_MAX: usize = 8;

/// `GET /v1/desktop` with `desktop_view` off, or on a machine that is not a
/// Windows server.
pub const VIEW_OFF: &str = "DESKTOP_VIEW_OFF";
/// Nothing that speaks VNC answers on this machine's port 5900.
pub const NOT_AVAILABLE: &str = "DESKTOP_NOT_AVAILABLE";
/// The VNC server refused `desktop_password`, or asks for one and none is set.
pub const PASSWORD_REFUSED: &str = "DESKTOP_PASSWORD_REFUSED";
/// The VNC server takes the password and then has no screen: no session at
/// the console, as with somebody in by Remote Desktop (0.3.13).
pub const NO_SESSION: &str = "DESKTOP_NO_SESSION";

/// How long the VNC server may take to answer, then to show a screen: its
/// service starts a process in the session for it. Together less than the
/// 10 s the monitor waits for `GET /v1/desktop`.
const HANDSHAKE: Duration = Duration::from_secs(3);
const SCREEN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 6 });
/// How long a browser may take to begin.
const BROWSER: Duration = Duration::from_secs(10);
/// How old what `/health` says may get before the VNC server is asked again,
/// in the background. A session that ended leaves no screen, so one that was
/// ready is asked as often as one that was not (#151).
const AGAIN: Duration = Duration::from_secs(60);
/// TightVNC counts wrong passwords by address, here always 127.0.0.1, and
/// doubles the wait at each, up to an hour, for the right one too: one that
/// was refused is not tried again before this.
const REFUSED_AGAIN: Duration = Duration::from_secs(60);
/// A still screen sends nothing, and a reverse proxy cuts a silent
/// WebSocket (nginx after 60 seconds): a ping this often.
const PING: Duration = Duration::from_secs(25);
/// What a WebSocket's key is hashed with (RFC 6455).
const ACCEPT: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) fn api_routes() -> Router<Arc<Launcher>> {
    Router::new()
        .route("/v1/desktop", get(probe))
        .route("/v1/desktop/websockify", get(open))
}

/// Why the desktop does not open: its code, and words for the caller.
type Refused = (&'static str, String);

/// The VNC server's stream, and the `ServerInit` it has already sent.
pub(crate) type Vnc = (TcpStream, Vec<u8>);

/// What the VNC server last answered, for `/health`.
#[derive(Default)]
pub(crate) struct Health(Mutex<Seen>, tokio::sync::Notify);

#[derive(Default)]
struct Seen {
    last: Option<(Result<(), Refused>, Instant)>,
    asking: bool,
}

impl Health {
    /// `desktop_view` was turned on or off: what was heard before is old, and
    /// a screen that is open ends.
    pub(crate) fn changed(&self) {
        self.0.lock().expect("desktop").last = None;
        self.1.notify_waiters();
    }

    /// `ready`, a code, or `None` before the first answer. Asks again in the
    /// background when that is old, except a password refused: only a person
    /// (`GET /v1/desktop`) or a restart, which a new password needs, tries it.
    pub(crate) fn state(launcher: &Arc<Launcher>) -> Option<&'static str> {
        if !launcher.effective().desktop_view {
            return None;
        }
        let mut seen = launcher.desktop.0.lock().expect("desktop");
        let (state, due) = match &seen.last {
            None => (None, true),
            Some((Ok(()), at)) => (Some("ready"), at.elapsed() > AGAIN),
            Some((Err((code, _)), at)) => (
                Some(*code),
                *code != PASSWORD_REFUSED && at.elapsed() > AGAIN,
            ),
        };
        if due && !seen.asking {
            seen.asking = true;
            let launcher = launcher.clone();
            tokio::spawn(async move {
                let _ = ask(&launcher).await;
                launcher.desktop.0.lock().expect("desktop").asking = false;
            });
        }
        state
    }
}

/// `connect`, its answer kept for `/health`, and a password refused a
/// moment ago not tried again.
async fn ask(launcher: &Launcher) -> Result<Vnc, Refused> {
    if let Some((Err(refused), at)) = &launcher.desktop.0.lock().expect("desktop").last {
        if refused.0 == PASSWORD_REFUSED && at.elapsed() < REFUSED_AGAIN {
            return Err(refused.clone());
        }
    }
    let answer = connect(&launcher.effective()).await;
    let kept = answer.as_ref().map(|_| ()).map_err(Clone::clone);
    launcher.desktop.0.lock().expect("desktop").last = Some((kept, Instant::now()));
    answer
}

fn refusal((code, error): Refused) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": error, "code": code})),
    )
        .into_response()
}

async fn probe(State(launcher): State<Arc<Launcher>>) -> Response {
    match ask(&launcher).await {
        Ok(_) => Json(json!({"desktop": "ready"})).into_response(),
        Err(refused) => refusal(refused),
    }
}

/// The VNC server on loopback, its version agreed, the password taken and
/// its screen there: the next bytes are the client's messages. Also the
/// doctor's check.
pub(crate) async fn connect(settings: &crate::config::Settings) -> Result<Vnc, Refused> {
    if !settings.desktop_view {
        return Err((VIEW_OFF, "desktop view is off on this machine".into()));
    }
    let address = ("127.0.0.1", settings.desktop_port);
    let greeted = tokio::time::timeout(HANDSHAKE, async {
        let mut vnc = TcpStream::connect(address)
            .await
            .map_err(|_| (NOT_AVAILABLE, "no VNC server on 127.0.0.1".to_string()))?;
        let _ = vnc.set_nodelay(true);
        greet(&mut vnc, &settings.desktop_password).await?;
        Ok(vnc)
    });
    let mut vnc = greeted.await.unwrap_or_else(|_| {
        Err((
            NOT_AVAILABLE,
            format!(
                "the VNC server on 127.0.0.1 did not answer in {} s",
                HANDSHAKE.as_secs()
            ),
        ))
    })?;
    match tokio::time::timeout(SCREEN, screen_of(&mut vnc)).await {
        Ok(Some(init)) => Ok((vnc, init)),
        _ => Err((
            NO_SESSION,
            "the VNC server took the password and showed no screen: no session at this machine's console".into(),
        )),
    }
}

/// `ClientInit`, sharing the screen with whoever has it open, and the
/// `ServerInit` it is answered with: the size, the pixels and a name.
async fn screen_of<S: AsyncRead + AsyncWrite + Unpin>(vnc: &mut S) -> Option<Vec<u8>> {
    vnc.write_all(&[1]).await.ok()?;
    let mut init = vec![0u8; 24];
    vnc.read_exact(&mut init).await.ok()?;
    let name = u32::from_be_bytes([init[20], init[21], init[22], init[23]]) as usize;
    if name > 4096 {
        return None;
    }
    init.resize(24 + name, 0);
    vnc.read_exact(&mut init[24..]).await.ok()?;
    Some(init)
}

/// The client's side of RFB 3.7 and 3.8 up to the security result, with
/// VNC authentication or none.
async fn greet<S: AsyncRead + AsyncWrite + Unpin>(
    vnc: &mut S,
    password: &str,
) -> Result<(), Refused> {
    let cut = |_| {
        (
            NOT_AVAILABLE,
            "the VNC server closed the connection".to_string(),
        )
    };
    let mut version = [0u8; 12];
    vnc.read_exact(&mut version).await.map_err(cut)?;
    let minor = std::str::from_utf8(&version[8..11])
        .ok()
        .and_then(|m| m.parse::<u32>().ok());
    if !version.starts_with(b"RFB 003.") || minor.is_none_or(|m| m < 7) {
        return Err((NOT_AVAILABLE, "not a VNC server of RFB 3.7 or 3.8".into()));
    }
    let eight = minor >= Some(8);
    let answer = if eight {
        b"RFB 003.008\n"
    } else {
        b"RFB 003.007\n"
    };
    vnc.write_all(answer).await.map_err(cut)?;
    let count = vnc.read_u8().await.map_err(cut)?;
    if count == 0 {
        // Its reason follows, in words of its own: too many wrong tries.
        return Err((
            NOT_AVAILABLE,
            "the VNC server refuses connections now".into(),
        ));
    }
    let mut kinds = vec![0u8; usize::from(count)];
    vnc.read_exact(&mut kinds).await.map_err(cut)?;
    if kinds.contains(&2) && !password.is_empty() {
        vnc.write_all(&[2]).await.map_err(cut)?;
        let mut challenge = [0u8; 16];
        vnc.read_exact(&mut challenge).await.map_err(cut)?;
        vnc.write_all(&answer_to(challenge, password))
            .await
            .map_err(cut)?;
    } else if kinds.contains(&1) {
        vnc.write_all(&[1]).await.map_err(cut)?;
        if !eight {
            return Ok(());
        }
    } else if kinds.contains(&2) {
        return Err((
            PASSWORD_REFUSED,
            "the VNC server asks for a password and desktop_password is not set".into(),
        ));
    } else {
        return Err((
            NOT_AVAILABLE,
            "the VNC server offers no security type this speaks (VNC authentication, or none)"
                .into(),
        ));
    }
    match vnc.read_u32().await.map_err(cut)? {
        0 => Ok(()),
        _ => Err((
            PASSWORD_REFUSED,
            "the VNC server refused desktop_password".into(),
        )),
    }
}

/// VNC authentication: the challenge encrypted with DES, the password its
/// key, each byte's bits reversed.
fn answer_to(mut challenge: [u8; 16], password: &str) -> [u8; 16] {
    let mut key = [0u8; PASSWORD_MAX];
    for (to, from) in key.iter_mut().zip(password.bytes()) {
        *to = from.reverse_bits();
    }
    let cipher = des::Des::new(&key.into());
    for block in challenge.as_chunks_mut::<8>().0 {
        cipher.encrypt_block(block.into());
    }
    challenge
}

/// The `Sec-WebSocket-Accept` of a request that is a WebSocket's.
fn accept_of(headers: &HeaderMap) -> Option<String> {
    let key = headers.get("sec-websocket-key")?.to_str().ok()?;
    if !crate::screen::is_websocket(headers) {
        return None;
    }
    let digest = ring::digest::digest(
        &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("{}{ACCEPT}", key.trim()).as_bytes(),
    );
    Some(base64::engine::general_purpose::STANDARD.encode(digest))
}

async fn open(State(launcher): State<Arc<Launcher>>, request: Request<Body>) -> Response {
    let Some(accept) = accept_of(request.headers()) else {
        return StatusCode::UPGRADE_REQUIRED.into_response();
    };
    let vnc = match ask(&launcher).await {
        Ok(vnc) => vnc,
        Err(refused) => return refusal(refused),
    };
    let mut response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header("sec-websocket-accept", accept);
    // noVNC names none; an older one asks for `binary`.
    if request
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|p| p.trim() == "binary"))
    {
        response = response.header("sec-websocket-protocol", "binary");
    }
    let Ok(response) = response.body(Body::empty()) else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    tokio::spawn(async move {
        let Ok(upgraded) = hyper::upgrade::on(request).await else {
            return;
        };
        tracing::info!("this machine's desktop was opened through the API");
        let sent = std::sync::atomic::AtomicU64::new(0);
        let shown = async {
            tokio::select! {
                _ = join(hyper_util::rt::TokioIo::new(upgraded), vnc, &sent) => {}
                _ = launcher.desktop.1.notified() => {}
            }
        };
        crate::usage::while_open(&launcher, &sent, shown).await;
        tracing::info!("this machine's desktop was closed");
    });
    response
}

/// The browser's WebSocket and the VNC server's stream, both ways, until
/// either ends. The browser is greeted here, with no password, and given the
/// `ServerInit` that came already; from there on, the bytes are its own and
/// the server's. `sent` counts the screen's own.
async fn join<B, V>(browser: B, (vnc, init): (V, Vec<u8>), sent: &std::sync::atomic::AtomicU64)
where
    B: AsyncRead + AsyncWrite,
    V: AsyncRead + AsyncWrite,
{
    let (from_browser, mut to_browser) = tokio::io::split(browser);
    let (mut from_vnc, mut to_vnc) = tokio::io::split(vnc);
    let mut input = Input {
        from: from_browser,
        frames: Vec::new(),
        bytes: Vec::new(),
    };
    let greeting = async {
        to_browser.write_all(&frame(b"RFB 003.008\n")).await.ok()?;
        (input.take(12).await? == b"RFB 003.008\n").then_some(())?;
        // One security type: none.
        to_browser.write_all(&frame(&[1, 1])).await.ok()?;
        (input.take(1).await? == [1]).then_some(())?;
        to_browser.write_all(&frame(&[0, 0, 0, 0])).await.ok()?;
        // Its `ClientInit`; the server got one from here.
        input.take(1).await?;
        to_browser.write_all(&frame(&init)).await.ok()
    };
    if !matches!(tokio::time::timeout(BROWSER, greeting).await, Ok(Some(()))) {
        return;
    }
    let up = async {
        loop {
            let bytes = std::mem::take(&mut input.bytes);
            if !bytes.is_empty() && to_vnc.write_all(&bytes).await.is_err() {
                return;
            }
            if input.more().await.is_none() {
                return;
            }
        }
    };
    let down = async {
        let mut chunk = vec![0u8; 32 * 1024];
        loop {
            let done = match tokio::time::timeout(PING, from_vnc.read(&mut chunk)).await {
                // An empty ping; the browser answers it by itself.
                Err(_) => to_browser.write_all(&[0x89, 0]).await,
                Ok(Ok(read)) if read > 0 => {
                    sent.fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
                    to_browser.write_all(&frame(&chunk[..read])).await
                }
                Ok(_) => return,
            };
            if done.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
    // Close, normal: the page says it ended rather than an error.
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        to_browser.write_all(&[0x88, 2, 0x03, 0xe8]),
    )
    .await;
}

/// What the browser sends: WebSocket frames in, their payload out.
struct Input<R> {
    from: R,
    frames: Vec<u8>,
    bytes: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Input<R> {
    /// Reads until there is more payload; `None` when the browser is gone,
    /// closes, or sends what is not a binary frame of 1 MiB at most
    /// (`viewonly::parse_frame`). A message of many frames has no limit of
    /// its own and needs none: each frame goes on as it comes, so what is
    /// held is one frame and one read, whatever the message adds up to.
    async fn more(&mut self) -> Option<()> {
        let had = self.bytes.len();
        let mut chunk = [0u8; 8 * 1024];
        loop {
            while let Some((opcode, payload, used)) =
                crate::viewonly::parse_frame(&self.frames).ok()?
            {
                self.frames.drain(..used);
                match opcode {
                    // RFB is a stream: the frames' edges mean nothing to it.
                    0x0 | 0x2 => self.bytes.extend_from_slice(&payload),
                    // A browser never pings by itself; its pongs are ours.
                    0x9 | 0xA => {}
                    _ => return None,
                }
            }
            if self.bytes.len() > had {
                return Some(());
            }
            let read = self.from.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            self.frames.extend_from_slice(&chunk[..read]);
        }
    }

    async fn take(&mut self, count: usize) -> Option<Vec<u8>> {
        while self.bytes.len() < count {
            self.more().await?;
        }
        Some(self.bytes.drain(..count).collect())
    }
}

/// A binary frame to the browser: final, and not masked, as a server's is.
fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x82];
    match payload.len() {
        n if n < 126 => out.push(n as u8),
        n if n <= 0xffff => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out.extend_from_slice(payload);
    out
}

#[cfg(test)]
pub(crate) mod tests;
